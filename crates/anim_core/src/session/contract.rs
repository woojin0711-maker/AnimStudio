//! The planner owns the scene. A saved project supplies animation channels only.
use super::*;
use crate::hash::{md5, sha256};
use crate::io::staged::Staged;
use std::collections::HashSet;
use std::fs;
use std::io::Read;

pub type Failure = (i32, Value);
fn error(code: i32, why: impl std::fmt::Display) -> Failure {
    (
        code,
        json!({"status":"error","code":code,"error":why.to_string()}),
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Asset {
    path: PathBuf,
    sha256: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Prop {
    args: Value,
    sha256: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Speed {
    monster: String,
    slot: String,
    confidence: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Mark {
    name: String,
    time: f64,
    end_time: Option<f64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Take {
    name: String,
    fbx: String,
    fps: f32,
    frames: u32,
    markers: Vec<Mark>,
    speed_source: Option<Speed>,
    speed_override_reason: Option<String>,
    form: Value,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Plan {
    schema: String,
    contract_id: String,
    revision: u64,
    change_reason: Option<String>,
    model: Asset,
    props: Vec<Prop>,
    #[serde(default)]
    sources: Vec<Asset>,
    clips: Vec<Take>,
}

impl Take {
    fn duration(&self) -> f64 {
        f64::from(self.frames) / f64::from(self.fps)
    }
    fn validate(&self, speeds: &Value) -> Result<(), String> {
        let name = &self.fbx;
        let stem = Path::new(name)
            .file_stem()
            .and_then(|v| v.to_str())
            .unwrap_or_default();
        if self.name.trim().is_empty()
            || self.name.trim() != self.name
            || stem.trim().is_empty()
            || !name.to_lowercase().ends_with(".fbx")
            || name.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|'])
            || name.chars().any(char::is_control)
        {
            return Err("name과 폴더 없는 FBX 파일 이름을 확인하세요.".into());
        }
        let end = self.duration();
        if !(1.0..=120.).contains(&self.fps)
            || self.frames == 0
            || end > 7200.
            || self.form["style"]["duration_s"]
                .as_f64()
                .is_some_and(|d| (d - end).abs() > 1e-5)
        {
            return Err(
                "fps(1~120), frames(1 이상), duration_s(최대 7200초)가 맞지 않습니다.".into(),
            );
        }
        let mut form=crate::motion_style::policy::prepare_form(&self.form)?;
        crate::motion_style::policy::bind(&mut form["style"],end,self.fps)?;
        crate::motion_style::policy::validate(&form["style"],&form,f64::from(self.fps))?;
        for m in &self.markers {
            if m.name.trim().is_empty()
                || !(0.0..=end).contains(&m.time)
                || m.end_time.is_some_and(|t| t <= m.time + 1e-4 || t > end)
            {
                return Err(format!("마커 이름 또는 시간 범위 오류: {}", m.name));
            }
        }
        if let Some(source) = &self.speed_source {
            let row = &speeds["monsters"][&source.monster]["clips"][&source.slot];
            let expected = row["ground_speed_mps"]
                .as_f64()
                .filter(|v| *v >= 0.)
                .ok_or_else(|| {
                    format!(
                        "bp_speeds.json: {}.{} 속도가 없습니다.",
                        source.monster, source.slot
                    )
                })?;
            if source
                .confidence
                .as_ref()
                .is_some_and(|v| row["confidence"] != *v)
            {
                return Err("speed_source.confidence 불일치".into());
            }
            let actual = self.form["style"]["ground_speed_mps"]
                .as_f64()
                .ok_or("ground_speed_mps가 필요합니다.")?;
            if (actual - expected).abs() > expected * 0.01 + 1e-12
                && self
                    .speed_override_reason
                    .as_deref()
                    .is_none_or(|s| s.trim().is_empty())
            {
                return Err(format!("ground_speed_mps {actual}은 원본 {expected}에서 1% 넘게 벗어납니다. speed_override_reason이 필요합니다."));
            }
        }
        Ok(())
    }
}

// Keep file-backed inputs open through the final commit. On Windows exclude concurrent writes and renames.
fn pin(
    path: &Path,
    expected: Option<&str>,
    handles: &mut Vec<fs::File>,
) -> Result<Vec<u8>, Failure> {
    let mut options = fs::File::options();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(1);
    }
    let fail = |e| {
        error(
            if expected.is_some() { 3 } else { 2 },
            format!("{}: {e}", path.display()),
        )
    };
    let mut file = options.open(path).map_err(fail)?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).map_err(fail)?;
    if expected.is_some_and(|hex| !hex.eq_ignore_ascii_case(&sha256(&bytes))) {
        return Err(error(3, format!("SHA-256 불일치: {}", path.display())));
    }
    handles.push(file);
    Ok(bytes)
}

pub struct Contract {
    pub session: AnimSession,
    pub metadata: Value,
    plan: Plan,
    selected: Vec<usize>,
    project_hash: Option<String>,
    _pins: Vec<fs::File>,
}

impl Contract {
    pub fn load(
        path: &Path,
        expected: Option<&str>,
        project: Option<&Path>,
        only: Option<&str>,
        check_prop: impl Fn(&Value) -> Result<(), String>,
    ) -> Result<Self, Failure> {
        let mut pins = Vec::new();
        let bytes = pin(path, None, &mut pins)?;
        let digest = sha256(&bytes);
        if expected.is_some_and(|s| !digest.eq_ignore_ascii_case(s)) {
            return Err(error(3, "계약 SHA-256 불일치"));
        }
        let mut plan: Plan = serde_json::from_slice(&bytes).map_err(|e| error(2, e))?;
        if plan.schema != "anim-contract/1"
            || plan.contract_id.trim().is_empty()
            || plan.revision == 0
            || plan.clips.is_empty()
        {
            return Err(error(
                2,
                "schema, contract_id, revision, clips를 확인하세요.",
            ));
        }
        if plan.revision > 1
            && plan
                .change_reason
                .as_deref()
                .is_none_or(|s| s.trim().is_empty())
        {
            return Err(error(
                2,
                "revision 2부터는 change_reason에 개정 이유를 적어야 합니다.",
            ));
        }
        let root = path.parent().unwrap_or(Path::new("."));
        let mut speeds = Value::Null;
        // A .gltf digest does not cover the external buffers loaded alongside it.
        let asset_path = |path: &Path| {
            if path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("gltf"))
            {
                return Err(error(
                    2,
                    format!(
                        "계약 모델·소품은 .gltf 대신 단일 파일 .glb를 사용하세요. {}",
                        path.display()
                    ),
                ));
            }
            Ok(root.join(path))
        };
        plan.model.path = asset_path(&plan.model.path)?;
        pin(&plan.model.path, Some(&plan.model.sha256), &mut pins)?;
        for prop in &mut plan.props {
            check_prop(&prop.args).map_err(|e| error(2, e))?;
            let path = prop.args["path"]
                .as_str()
                .ok_or_else(|| error(2, "소품 파일 path가 필요합니다."))?;
            let file = asset_path(Path::new(path))?;
            pin(&file, Some(&prop.sha256), &mut pins)?;
            prop.args["path"] = json!(file);
        }
        for source in &plan.sources {
            let data = pin(&root.join(&source.path), Some(&source.sha256), &mut pins)?;
            if source
                .path
                .file_name()
                .is_some_and(|f| f.eq_ignore_ascii_case("bp_speeds.json"))
            {
                if !speeds.is_null() {
                    return Err(error(2, "bp_speeds.json 중복"));
                }
                speeds = serde_json::from_slice(&data).map_err(|e| error(2, e))?;
            }
        }
        let mut session = AnimSession::default();
        session
            .load_model_path(&plan.model.path)
            .map_err(|e| error(2, e))?;
        session.stacks.clear();
        session.active_stack = None;
        for (i, prop) in plan.props.iter().enumerate() {
            session
                .execute_rpc("attach_prop", &prop.args)
                .map_err(|e| error(2, e))?;
            if session.props.len() != i + 1 {
                return Err(error(2, "같은 본에 소품 중복"));
            }
        }
        let mut names = HashSet::new();
        let mut files = HashSet::new();
        let mut selected = Vec::new();
        let mut submitted = Vec::new();
        for (i, c) in plan.clips.iter().enumerate() {
            let fail = |e: String| error(2, format!("{}: {e}", c.name));
            c.validate(&speeds).map_err(fail)?;
            if !names.insert(&c.name) || !files.insert(c.fbx.to_lowercase()) {
                return Err(fail("클립 또는 파일 이름 중복".into()));
            }
            if crate::motion_style::policy::prepare_form(&c.form).map_err(fail)?["attack_type"] == "none"
                && session.contract_attack_name(&c.fbx[..c.fbx.len() - 4])
            {
                return Err(fail("공격 파일 이름과 의도가 다릅니다.".into()));
            }
            session
                .execute_rpc(
                    "new_clip",
                    &json!({"name":c.name,"duration":c.duration(),"rest":true,"fps":c.fps}),
                )
                .map_err(fail)?;
            // new_clip normally floors short durations at 1/60 s.
            session.stacks[i].base.duration = c.duration();
            session
                .execute_rpc("add_marker", &json!({"markers":c.markers}))
                .map_err(fail)?;
            if session.stacks[i].markers.len() != c.markers.len() {
                return Err(fail("같은 시각의 마커 중복".into()));
            }
            let intent = session.submit_production_intent(&c.form).map_err(fail)?;
            submitted.push(
                json!({"clip":c.name,"intent_id":intent["intent"]["id"],"status":"submitted"}),
            );
            if only.is_none_or(|n| n == c.name) {
                selected.push(i);
            }
        }
        if selected.is_empty() {
            return Err(error(6, "계약에 없는 클립입니다."));
        }
        let project_hash = if let Some(file) = project {
            let data = fs::read(file).map_err(|e| error(6, e))?;
            let keys: Channels = serde_json::from_slice(&data).map_err(|e| error(6, e))?;
            keys.apply(&mut session, &selected)
                .map_err(|e| error(6, e))?;
            session.project_path = Some(file.to_owned());
            Some(sha256(&data))
        } else {
            None
        };
        session.active_stack = Some(selected[0]);
        session.sync_working_pose();
        session.history.clear();
        let metadata = json!({"contract_mode":true,"contract_id":plan.contract_id,"revision":plan.revision,
            "contract_sha256":digest,"change_reason":plan.change_reason,"submissions":submitted});
        Ok(Self {
            plan,
            session,
            metadata,
            selected,
            project_hash,
            _pins: pins,
        })
    }

    pub fn verify(mut self, out: &Path) -> Result<Value, Failure> {
        let project_hash = self
            .project_hash
            .ok_or_else(|| error(6, "--project가 필요합니다."))?;
        let mut report = self
            .session
            .run_production_checks(&json!({"clips":self.selected}))
            .map_err(|e| error(5, e))?;
        guidance(&mut report);
        let results = report["clips"]
            .as_array()
            .ok_or_else(|| error(5, "검사 결과 누락"))?;
        if results.len() != self.selected.len()
            || results.iter().any(|r| {
                r["status"] == "unverified"
                    || r["checks"].as_array().is_none_or(|rows| {
                        rows.is_empty()
                            || rows.iter().any(|v| {
                                v["status"] == "unverified"
                                    || v["problems"]
                                        .as_array()
                                        .into_iter()
                                        .flatten()
                                        .any(|p| p["severity"] == "UNVERIFIED")
                            })
                    })
            })
        {
            report["status"] = json!("unverified");
            return Err((5, report));
        }
        if report["status"] != "passed" || results.iter().any(|r| r["status"] != "passed") {
            return Err((4, report));
        }
        let io_error = |e| error(5, e);
        let exe = std::env::current_exe()
            .and_then(fs::read)
            .map_err(io_error)?;
        let binary = sha256(&exe);
        let at = utc(std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|e| error(5, e))?
            .as_secs());
        let mut stage = Staged::default();
        let mut files = Vec::new();
        for (&i, r) in self.selected.iter().zip(results) {
            let c = &self.plan.clips[i];
            let target = out.join(&c.fbx);
            let path = stage
                .place(target.to_str().ok_or_else(|| error(5, "잘못된 경로"))?)
                .map_err(io_error)?;
            self.session
                .production_export("export_fbx", &json!({"path":path,"clips":[i]}))
                .map_err(|e| error(5, e))?
                .ok_or_else(|| error(5, "FBX 출력 누락"))?;
            let fbx = fs::read(&path).map_err(io_error)?;
            let receipt = json!({"schema":"anim-receipt/1","clip":c.name,"contract_id":self.plan.contract_id,
                "revision":self.plan.revision,"contract_sha256":self.metadata["contract_sha256"],"project_sha256":project_hash,
                "model_sha256":self.plan.model.sha256.to_ascii_lowercase(),"binary_sha256":binary,"policy":production::POLICY,
                "clip_fingerprint":r["fingerprint"],"fbx":c.fbx,"fbx_sha256":sha256(&fbx),"fbx_md5":md5(&fbx),
                "status":"passed","checks":r["checks"],"verified_at":at});
            fs::write(
                path.with_file_name(format!("{}.receipt.json", c.fbx)),
                serde_json::to_vec_pretty(&receipt).map_err(|e| error(5, e))?,
            )
            .map_err(io_error)?;
            files.push(target);
        }
        stage.commit().map_err(io_error)?;
        Ok(
            json!({"status":"passed","contract_sha256":self.metadata["contract_sha256"],"files":files}),
        )
    }
}

fn utc(seconds: u64) -> String {
    let mut days = seconds / 86400;
    let mut year = 1970;
    let leap = |y: i32| u64::from(y % 4 == 0 && (y % 100 != 0 || y % 400 == 0));
    while days >= 365 + leap(year) {
        days -= 365 + leap(year);
        year += 1;
    }
    let mut month = 1;
    for n in [31, 28 + leap(year), 31, 30, 31, 30, 31, 31, 30, 31, 30, 31] {
        if days < n {
            break;
        }
        days -= n;
        month += 1;
    }
    format!(
        "{year:04}-{month:02}-{:02}T{:02}:{:02}:{:02}Z",
        days + 1,
        seconds / 3600 % 24,
        seconds / 60 % 60,
        seconds % 60
    )
}

// Intentionally partial project views. Serde skips all other fields (even if they have invalid types).
#[derive(Deserialize)]
struct Channels {
    stacks: Vec<StackKeys>,
    #[serde(default)]
    props: Vec<PropKeys>,
}
#[derive(Deserialize)]
struct PropKeys {
    #[serde(default)]
    tracks: Vec<crate::motion_ops::PropTrack>,
}
#[derive(Deserialize)]
struct BaseKeys {
    name: String,
    fps: f32,
    duration: f64,
    tracks: Vec<crate::clip::Track>,
    #[serde(default)]
    interpolation: Interpolation,
}
#[derive(Deserialize)]
struct StackKeys {
    base: BaseKeys,
    layers: Vec<crate::layer::AnimLayer>,
    #[serde(default)]
    morph_tracks: BTreeMap<String, Vec<(f64, f32)>>,
}

fn valid_keys<T>(keys: &[(f64, T)], end: f64) -> bool {
    keys.iter().all(|(t, _)| *t >= 0. && *t <= end + 1e-6)
        && keys.windows(2).all(|pair| pair[0].0 < pair[1].0)
}

fn valid_tracks(tracks: &[crate::clip::Track], end: f64, bones: usize) -> bool {
    let mut seen = HashSet::new();
    tracks.iter().all(|tr| {
        tr.bone_index < bones
            && seen.insert(tr.bone_index)
            && valid_keys(&tr.rotations, end)
            && valid_keys(&tr.translations, end)
            && valid_keys(&tr.scales, end)
            && tr.rotations.iter().all(|(_, q)| q.is_normalized())
            && tr.translations.iter().all(|(_, v)| v.is_finite())
            && tr.scales.iter().all(|(_, v)| {
                v.to_array()
                    .into_iter()
                    .all(|s| (1.0 - 1e-4..=1.0 + 1e-4).contains(&s))
            })
    })
}

impl Channels {
    fn apply(mut self, s: &mut AnimSession, selected: &[usize]) -> Result<(), String> {
        let bones = s.model.as_ref().ok_or("모델 누락")?.skeleton.bones.len();
        for &i in selected {
            let target = &mut s.stacks[i];
            let name = &target.base.name;
            let mut found = self
                .stacks
                .iter_mut()
                .enumerate()
                .filter(|(_, k)| k.base.name == *name);
            let (old, k) = found.next().ok_or_else(|| format!("{name}: 클립 누락"))?;
            if found.next().is_some() {
                return Err(format!("{name}: 클립 중복"));
            }
            let end = target.base.duration;
            if k.base.fps != target.base.fps
                || (k.base.duration - end).abs() > 1e-6
                || k.layers
                    .iter()
                    .any(|l| l.clip.duration > end + 1e-6 || l.clip.duration < 0.)
            {
                return Err(format!("{name}: fps 또는 frames 불일치"));
            }
            if !valid_tracks(&k.base.tracks, end, bones)
                || k.layers.iter().any(|l| {
                    !valid_tracks(&l.clip.tracks, end, bones)
                        || !l.weight.is_finite()
                        || !valid_keys(&l.weight_keys, end)
                        || l.bone_mask.iter().any(|&b| b >= bones)
                })
                || k.morph_tracks
                    .values()
                    .any(|v| !valid_keys(v, end) || v.iter().any(|(_, w)| !w.is_finite()))
            {
                return Err(format!("{name}: 키 범위, 순서, 회전, 본 또는 크기 오류입니다. 몸 본의 크기는 각 축이 1±0.0001이어야 합니다."));
            }
            target.base.tracks = std::mem::take(&mut k.base.tracks);
            target.base.interpolation = k.base.interpolation;
            target.layers = std::mem::take(&mut k.layers);
            target.morph_tracks = std::mem::take(&mut k.morph_tracks);
            for (prop, keys) in s.props.iter_mut().zip(&self.props) {
                let mut seen = HashSet::new();
                for track in keys.tracks.iter().filter(|t| t.clip == old) {
                    if track.bone.is_none() {
                        return Err(format!("{name}: 계약에 고정된 소품 전체의 위치·회전·크기는 키로 바꿀 수 없습니다."));
                    }
                    if !seen.insert(&track.bone)
                        || !valid_keys(&track.keys, end)
                        || track.keys.iter().any(|(_, t)| {
                            !t.rotation.is_normalized()
                                || !t.translation.is_finite()
                                || !t.scale.is_finite()
                        })
                    {
                        return Err(format!("{name}: 소품 키 오류"));
                    }
                    let mut copy = track.clone();
                    copy.clip = i;
                    prop.tracks.push(copy);
                }
            }
        }
        Ok(())
    }
}

// Adjust only diagnostic fields. Never rewrite the submitted form, identifiers or measurements.
fn guidance(value: &mut Value) {
    match value {
        Value::Array(rows) => rows.iter_mut().for_each(guidance),
        Value::Object(map) => {
            for (k, v) in map.iter_mut() {
                if matches!(k.as_str(), "intent" | "form" | "plan" | "data") {
                    continue;
                }
                if matches!(k.as_str(), "fix" | "message" | "next")
                    && v.as_str().is_some_and(|s| {
                        s.contains("새 클립에서")
                            || s.contains("다시 제출")
                            || s.contains("종류로 제출")
                    })
                {
                    *v = json!(REQUEST);
                } else {
                    guidance(v);
                }
            }
        }
        _ => {}
    }
}

pub const REQUEST: &str = "계약 변경을 지휘자(기획자)에게 요청하세요";

impl AnimSession {
    // The ordinary generator may append a take or inherit the base clip's locks.
    // Here the named destination alone owns the brief, receipt, timing and markers.
    pub(super) fn place_generated(
        &mut self,
        base: usize,
        clip: Clip,
        method: &str,
        contracted: bool,
    ) -> Result<(usize, f64), String> {
        if !contracted {
            return Ok(self.place_composed(Some(base), clip, method));
        }
        let i = self
            .stacks
            .iter()
            .position(|st| st.base.name == clip.name)
            .ok_or_else(|| format!("계약에 없는 클립입니다. {REQUEST}"))?;
        let target = &self.stacks[i];
        let end = target.base.duration;
        if clip.fps != target.base.fps || (clip.duration - end).abs() > 1e-6 {
            return Err(format!(
                "{}: 계약의 fps {}와 길이 {end}초를 사용하세요. {REQUEST}",
                clip.name, target.base.fps
            ));
        }
        let mut next = target.clone();
        next.base.tracks = clip.tracks;
        next.base.interpolation = clip.interpolation;
        next.layers.clear();
        next.active_layer = None;
        next.constraints.clear();
        next.morph_tracks = clip.morph_tracks;
        let mut change = ClipMerge {
            replaced: vec![(i, next)],
            tail: Vec::new(),
            keep: self.stacks.len(),
            active: Some(i),
            prop_tracks: None,
        };
        change.apply(&mut self.stacks, &mut self.active_stack);
        self.history.record(
            format!("MCP {method}"),
            HistorySnapshot {
                merge: Some(change),
                clip_index: None,
                stack: None,
                props: None,
                limits: None,
                main_joint_overrides: BTreeMap::new(),
            },
        );
        self.play_time = 0.;
        self.sync_working_pose();
        Ok((i, end))
    }

    pub fn edit_contract(&mut self, method: &str, params: &Value) -> Result<Value, String> {
        if method == "set_prop_bone_pose"
            && params["time"].is_null()
            && params["clear_keys"] != true
        {
            return Err("계약 소품은 time을 지정해 키로 편집하세요.".into());
        }
        let mut args = params.clone();
        if matches!(method, "compose_motion" | "refine_motion" | "make_gait") {
            let plan = &mut args["plan"];
            if !plan.is_object() {
                return Err("plan이 필요합니다.".into());
            }
            let name = plan["name"]
                .as_str()
                .or_else(|| self.current_stack().map(|st| st.base.name.as_str()));
            let target = self
                .stacks
                .iter()
                .find(|st| Some(st.base.name.as_str()) == name)
                .ok_or_else(|| format!("계약에 없는 클립입니다. {REQUEST}"))?;
            plan["name"] = json!(target.base.name);
            if plan["fps"]
                .as_f64()
                .is_some_and(|f| f as f32 != target.base.fps)
            {
                return Err(format!("계약 fps는 {}입니다. {REQUEST}", target.base.fps));
            }
            if plan["fps"].is_null() {
                plan["fps"] = json!(target.base.fps);
            }
            let duration = if method == "make_gait" {
                "period"
            } else {
                "duration"
            };
            if plan[duration]
                .as_f64()
                .is_some_and(|d| (d - target.base.duration).abs() > 1e-6)
            {
                return Err(format!(
                    "계약 길이는 {}초입니다. {REQUEST}",
                    target.base.duration
                ));
            }
            if plan[duration].is_null() {
                plan[duration] = json!(target.base.duration);
            }
        }
        // Even a single key can implicitly lengthen a clip. Keep both history stacks
        // outside the tentative edit until its contract invariants have passed.
        let original = (!matches!(method, "undo" | "redo")).then(|| self.history.begin_edit());
        let result = self.execute_inner(method, &args, false, true);
        if let Some(original) = original {
            if let (Some(before), Some(now)) = (
                self.history.last().and_then(|h| h.stack.as_ref()),
                self.current_stack(),
            ) {
                if before.base.duration != now.base.duration
                    || before.duration() != now.duration()
                    || before.base.looping != now.base.looping
                    || before.base.fps != now.base.fps
                    || before.markers != now.markers
                    || before.production_intent != now.production_intent
                    || before.motion_style != now.motion_style
                    || before.slash_intent != now.slash_intent
                    || before.receipt != now.receipt
                {
                    self.undo();
                    self.history = original;
                    return Err(format!(
                        "고정된 길이, 반복, 마커, 의도는 바꿀 수 없습니다. {REQUEST}"
                    ));
                }
            }
            if let Some((label, step)) = self.history.end_edit(original) {
                self.history.record(label, step);
            }
        }
        match result {
            Ok(mut value) => {
                if matches!(
                    method,
                    "get_production_status"
                        | "run_production_checks"
                        | "validate_motion"
                        | "finalize_motion"
                        | "validate_slash"
                        | "finalize_slash"
                ) {
                    guidance(&mut value);
                }
                Ok(value)
            }
            Err(e) if e.contains("새 클립에서") || e.contains("다시 제출") => {
                Err(REQUEST.into())
            }
            Err(e) => Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn utc_leap_day() {
        assert_eq!(super::utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(super::utc(951782400), "2000-02-29T00:00:00Z");
    }
}
