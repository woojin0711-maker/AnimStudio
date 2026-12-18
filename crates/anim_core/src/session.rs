use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use glam::{EulerRot, Quat, Vec3};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::anatomy::{bake_body_limits_to_layer, check_body, sample_stack, BodyLimits};
use crate::bone_edit::{apply_bone_edits, BoneEdit};
use crate::cleanup::{
    check_loop_continuity, extract_root_motion, fix_rotation_flips, insert_clip_range, make_in_place,
    make_seamless_loop, reduce_keys, retime_clip_segments, smooth_bone_range, trim_clip, RetimeSegment,
};
use crate::clip::{Clip, Interpolation, KeyKind};
use crate::compose::{compose, Guard, Solids, Weapon};
use crate::history::EditHistory;
use crate::ik::{
    auto_detect_chain, auto_detect_two_bone_chain, classify_bone_part, solve_fabrik,
    solve_full_body_limb_pull, solve_two_bone_ik, solve_viewport_translate_drag, BodyPartGroup,
    KinematicMode, PartKinematicConfig,
};
use crate::io::{export_fbx, export_glb, load_clips_for_skeleton, load_model, FbxPreset};
use crate::layer::{LayerMode, LayerStack};
use crate::mesh::Model;
use crate::motion_ops::{
    BuiltinPropKind, PropSource,
    auto_map_skeletons, bake_detected_foot_plants, cut_clip_for_stitch, detect_foot_plants,
    load_and_retarget_clips, pick_weapon, retarget_clip, stitch_clips_crossfade, AutoFootLockConfig,
    CrossfadeConfig, RetargetConfig,
};
use crate::physics::{
    auto_generate_colliders, bake_spring_chains_to_layer, BodyCollider, PhysicsRangeConfig,
    SpringChainConfig,
};
use crate::pose_tools::{
    align_bone_with_parent, apply_world_pin_to_range, character_forward, mirror_pose,
    plant_feet_to_floor, set_world_rotation, PoseLibrary,
};
use crate::presets::PresetStore;
use crate::quality::{motion_from_stack, reference, score_motion};
use crate::refine::{refine, Goals, Hit};
use crate::project::{load_project, save_project, AnimProject, SavedProp, PROJECT_VERSION};
use crate::skeleton::Transform;

pub const KEY_EPS: f64 = 1e-3;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RpcRequest {
    pub id: u64,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RpcResponse {
    pub id: u64,
    pub ok: bool,
    pub result: Value,
    pub error: Option<String>,
}

pub struct AnimSession {
    pub model: Option<Model>,
    pub model_path: Option<PathBuf>,
    pub project_path: Option<PathBuf>,
    pub stacks: Vec<LayerStack>,
    pub active_stack: Option<usize>,
    pub working_pose: Vec<Transform>,
    pub selected_bone: Option<usize>,
    pub selected_bones: Vec<usize>,
    pub play_time: f64,
    pub ik_limits: bool,
    pub history: EditHistory<LayerStack>,
    pub pose_library: PoseLibrary,
    /// Carried through untouched so saving a project from the MCP session keeps them.
    pub colliders: Option<Vec<BodyCollider>>,
    pub props: Vec<SavedProp>,
    pub bone_edits: Vec<BoneEdit>,
}

impl Default for AnimSession {
    fn default() -> Self {
        Self {
            model: None,
            model_path: None,
            project_path: None,
            stacks: Vec::new(),
            active_stack: None,
            working_pose: Vec::new(),
            selected_bone: None,
            selected_bones: Vec::new(),
            play_time: 0.0,
            ik_limits: true,
            history: EditHistory::new(64),
            pose_library: PoseLibrary::default(),
            colliders: None,
            props: Vec::new(),
            bone_edits: Vec::new(),
        }
    }
}

/// A score without the measures that are already fine (90 and up): most of them, and nothing to do about them.
fn to_work_on(mut quality: Value) -> Value {
    if let Some(m) = quality["metrics"].as_array_mut() {
        let all = m.len();
        m.retain(|x| x["score"].as_f64().is_none_or(|s| s < 90.0));
        let fine = all - m.len();
        quality["metrics_fine"] = json!(fine);
    }
    quality
}

impl AnimSession {
    pub fn current_stack(&self) -> Option<&LayerStack> {
        self.active_stack.and_then(|i| self.stacks.get(i))
    }

    pub fn current_stack_mut(&mut self) -> Option<&mut LayerStack> {
        self.active_stack.and_then(|i| self.stacks.get_mut(i))
    }

    pub fn ensure_active_stack(&mut self) -> Option<usize> {
        self.model.as_ref()?;
        if let Some(idx) = self.active_stack {
            if idx < self.stacks.len() {
                return Some(idx);
            }
        }
        let name = format!("Clip_{}", self.stacks.len() + 1);
        self.stacks
            .push(LayerStack::from_base(Clip::new_empty(name, 2.0, 30.0)));
        let idx = self.stacks.len() - 1;
        self.active_stack = Some(idx);
        self.play_time = 0.0;
        Some(idx)
    }

    pub fn sync_working_pose(&mut self) {
        let Some(model) = &self.model else {
            self.working_pose.clear();
            return;
        };
        self.working_pose = match self.active_stack.and_then(|i| self.stacks.get(i)) {
            Some(stack) => stack.evaluate(&model.skeleton, self.play_time),
            None => model.skeleton.rest_pose(),
        };
    }

    pub fn record_history(&mut self, label: impl Into<String>) {
        if let Some(st) = self.current_stack().cloned() {
            self.history.record(label, st);
        }
    }

    pub fn key_bone_at_current_time(&mut self, bone_index: usize, desired_local: Transform) {
        let Some(stack_idx) = self.ensure_active_stack() else {
            return;
        };
        let Some(model) = &self.model else {
            return;
        };
        self.stacks[stack_idx].set_bone_pose_at(
            &model.skeleton,
            self.play_time,
            bone_index,
            desired_local,
            KEY_EPS,
        );
    }

    pub fn apply_pose_diff_and_key(&mut self, next: &[Transform], key_all_diff: bool) {
        let Some(skel) = self.model.as_ref().map(|m| m.skeleton.clone()) else {
            return;
        };
        let prev = self.working_pose.clone();
        self.working_pose = next.to_vec();
        if key_all_diff {
            for (bi, &tf) in next.iter().enumerate() {
                if bi < skel.bones.len() && prev.get(bi).copied() != Some(tf) {
                    self.key_bone_at_current_time(bi, tf);
                }
            }
        }
    }

    pub fn load_model_path(&mut self, path: &Path) -> Result<(), String> {
        let model = load_model(path).map_err(|e| e.to_string())?;
        crate::ik::set_joint_limit_overrides(Default::default());
        self.stacks = model
            .clips
            .iter()
            .cloned()
            .map(LayerStack::from_base)
            .collect();
        self.active_stack = if self.stacks.is_empty() {
            None
        } else {
            Some(0)
        };
        self.play_time = 0.0;
        self.selected_bone = None;
        self.selected_bones.clear();
        self.history.clear();
        self.model_path = Some(path.to_path_buf());
        self.project_path = None;
        self.colliders = None;
        self.props.clear();
        self.bone_edits.clear();
        self.model = Some(model);
        self.sync_working_pose();
        Ok(())
    }

    pub fn load_anim_path(&mut self, path: &Path) -> Result<usize, String> {
        let model = self
            .model
            .as_ref()
            .ok_or_else(|| "먼저 모델을 불러오세요.".to_string())?;
        let new_clips = load_clips_for_skeleton(path, &model.skeleton).map_err(|e| e.to_string())?;
        if new_clips.is_empty() {
            return Err("일치하는 본 트랙이 있는 클립이 없습니다.".to_string());
        }
        // Hardly any bone has a key: either a clip for a few bones, or a file that names its bones
        // another way and shares one by chance ("head"). Only the second is useless.
        let bones = &model.skeleton.bones;
        let keyed: std::collections::HashSet<usize> = new_clips.iter().flat_map(|c| &c.tracks).map(|t| t.bone_index).collect();
        if keyed.len() * 10 < bones.len() {
            let theirs = load_model(path).map_err(|e| e.to_string())?.skeleton.bones;
            let shared = theirs.iter().filter(|b| model.skeleton.find_bone_by_name(&b.name).is_some()).count();
            if shared * 10 < theirs.len() {
                return Err(format!(
                    "그 파일의 본 {}개 중 {shared}개만 이름이 맞아 클립을 넣지 않았습니다. 본 이름 체계가 다른 파일이니 retarget_anim을 쓰세요.",
                    theirs.len()
                ));
            }
        }
        let first_new = self.stacks.len();
        let count = new_clips.len();
        self.stacks
            .extend(new_clips.into_iter().map(LayerStack::from_base));
        self.active_stack = Some(first_new);
        self.play_time = 0.0;
        self.history.clear();
        self.sync_working_pose();
        Ok(count)
    }

    pub fn open_project_path(&mut self, path: &Path) -> Result<(), String> {
        let proj = load_project(path).map_err(|e| e.to_string())?;
        let mut mpath = PathBuf::from(&proj.model_path);
        if mpath.is_relative() {
            if let Some(dir) = path.parent() {
                mpath = dir.join(&mpath);
            }
        }
        let mut model = load_model(&mpath).map_err(|e| e.to_string())?;
        apply_bone_edits(&mut model, &proj.bone_edits)?;
        self.bone_edits = proj.bone_edits;
        self.stacks = proj.stacks;
        self.active_stack = proj
            .active_stack
            .filter(|&i| i < self.stacks.len())
            .or_else(|| {
                if self.stacks.is_empty() {
                    None
                } else {
                    Some(0)
                }
            });
        self.play_time = 0.0;
        self.selected_bone = None;
        self.selected_bones.clear();
        self.history.clear();
        self.model_path = Some(mpath);
        self.project_path = Some(path.to_path_buf());
        self.pose_library = proj.pose_library;
        self.colliders = proj.colliders;
        self.props = proj.props;
        crate::ik::set_joint_limit_overrides(proj.joint_limits);
        self.model = Some(model);
        self.sync_working_pose();
        Ok(())
    }

    pub fn to_project(&self) -> Result<AnimProject, String> {
        let model_path = self
            .model_path
            .as_ref()
            .ok_or_else(|| "로드된 모델이 없습니다.".to_string())?;
        Ok(AnimProject {
            version: PROJECT_VERSION,
            model_path: model_path.display().to_string(),
            active_stack: self.active_stack,
            stacks: self.stacks.clone(),
            pose_library: self.pose_library.clone(),
            colliders: self.colliders.clone(),
            props: self.props.clone(),
            source_project: None,
            bone_edits: self.bone_edits.clone(),
            joint_limits: crate::ik::joint_limit_overrides(),
        })
    }

    pub fn save_project_path(&mut self, path: &Path) -> Result<(), String> {
        let proj = self.to_project()?;
        save_project(path, &proj).map_err(|e| e.to_string())?;
        self.project_path = Some(path.to_path_buf());
        Ok(())
    }

    pub fn undo(&mut self) -> Option<String> {
        let idx = self.active_stack?;
        let cur = self.stacks.get(idx)?.clone();
        let (label, prev) = self.history.undo(cur)?;
        self.stacks[idx] = prev;
        self.sync_working_pose();
        Some(label)
    }

    pub fn redo(&mut self) -> Option<String> {
        let idx = self.active_stack?;
        let cur = self.stacks.get(idx)?.clone();
        let (label, next) = self.history.redo(cur)?;
        self.stacks[idx] = next;
        self.sync_working_pose();
        Some(label)
    }

    pub fn resolve_bone(&self, val: &Value) -> Result<usize, String> {
        let model = self
            .model
            .as_ref()
            .ok_or_else(|| "로드된 모델이 없습니다.".to_string())?;
        if let Some(i) = val.as_u64() {
            let idx = i as usize;
            if idx < model.skeleton.bones.len() {
                return Ok(idx);
            }
            return Err(format!("범위를 벗어난 본 인덱스: {idx}"));
        }
        if let Some(s) = val.as_str() {
            return model
                .skeleton
                .find_bone_by_name(s)
                .ok_or_else(|| format!("본을 찾을 수 없습니다: {s}"));
        }
        self.selected_bone
            .ok_or_else(|| "본 이름/인덱스가 없고 선택된 본도 없습니다.".to_string())
    }

    /// The prop that counts as the weapon (see `pick_weapon`).
    fn weapon(&self) -> Result<Option<Weapon>, String> {
        let pick = self
            .model
            .as_ref()
            .and_then(|m| pick_weapon(&m.skeleton, self.props.iter().map(|p| (p.socket_bone, p.visible))));
        pick.map(|i| saved_prop_weapon(&self.props[i])).transpose()
    }

    /// `(socket bone, tip, butt)` of the weapon.
    fn weapon_ends(&self) -> Result<Option<(usize, Vec3, Vec3)>, String> {
        Ok(self.weapon()?.map(|w| (w.bone, w.tip, w.butt)))
    }

    /// The clips in short, so that a call that changes them need not be followed by `get_scene_info`.
    fn clip_list(&self) -> Vec<Value> {
        self.stacks.iter().enumerate().map(|(i, s)| json!({ "index": i, "name": s.base.name, "duration": s.duration() })).collect()
    }

    /// The clips an export call asks for in `clips` (index or name; all when absent), and what they are.
    fn clips_to_export(&self, params: &Value) -> Result<(Vec<LayerStack>, Vec<Value>), String> {
        let chosen: Vec<usize> = match params["clips"].as_array() {
            None => (0..self.stacks.len()).collect(),
            Some(list) => list
                .iter()
                .map(|v| {
                    let i = match v.as_str() {
                        Some(name) => self.stacks.iter().position(|s| s.base.name == name),
                        None => v.as_u64().map(|i| i as usize).filter(|&i| i < self.stacks.len()),
                    };
                    i.ok_or_else(|| format!("clips: 없는 클립입니다: {v}. 있는 클립: {}", json!(self.clip_list())))
                })
                .collect::<Result<_, _>>()?,
        };
        if chosen.is_empty() && !self.stacks.is_empty() {
            return Err("clips가 비어 있습니다. 내보낼 클립의 번호나 이름을 하나 이상 주세요.".to_string());
        }
        let all = self.clip_list();
        Ok((chosen.iter().map(|&i| self.stacks[i].clone()).collect(), chosen.iter().map(|&i| all[i].clone()).collect()))
    }

    /// Adds the new length to `out` when a key went past the clip's end: usually a mistyped time.
    fn note_longer_clip(&self, before: Option<f64>, mut out: Value) -> Value {
        if let (Some(a), Some(b)) = (before, self.current_stack().map(|s| s.duration())) {
            if b > a + KEY_EPS {
                out["clip_extended"] = json!(format!("키가 클립 끝을 넘어가 길이가 {a:.2}초에서 {b:.2}초로 늘었습니다. 실수라면 undo 하세요."));
            }
        }
        out
    }

    fn props_info(&self) -> Vec<Value> {
        let name = |b: usize| self.model.as_ref().and_then(|m| m.skeleton.bones.get(b)).map(|b| b.name.as_str());
        self.props
            .iter()
            .enumerate()
            .map(|(i, p)| json!({ "index": i, "source": p.source, "bone": name(p.socket_bone), "visible": p.visible }))
            .collect()
    }

    /// Makes a composed clip the active one. The same name again replaces the last attempt.
    fn place_composed(&mut self, base: usize, clip: Clip) -> (usize, f64) {
        let duration = clip.duration;
        let same = (0..self.stacks.len()).find(|&i| i != base && self.stacks[i].base.name == clip.name);
        let new = LayerStack::from_base(clip);
        let idx = match same {
            Some(i) => {
                self.stacks[i] = new;
                i
            }
            None => {
                self.stacks.push(new);
                self.stacks.len() - 1
            }
        };
        self.active_stack = Some(idx);
        self.play_time = 0.0;
        self.history.clear();
        self.sync_working_pose();
        (idx, duration)
    }

    fn read_goals(&self, params: &Value) -> Result<Goals, String> {
        let list = |v: &Value| v.as_array().map(|a| a.iter().filter_map(|x| x.as_f64().map(|x| x as f32)).collect::<Vec<_>>());
        let mut goals = Goals::default();
        for h in params["hits"].as_array().into_iter().flatten() {
            let time = |k: &str| h[k].as_f64().ok_or_else(|| format!("hits: {k}(초)가 필요합니다."));
            let (from, until) = (time("from")?, time("until")?);
            if until <= from {
                return Err("hits: until은 from보다 커야 합니다.".to_string());
            }
            goals.hits.push(Hit {
                from,
                until,
                angles: list(&h["angles"]).unwrap_or_else(|| vec![0.0]),
                distances: list(&h["distances"]).ok_or("hits: distances(m) 배열이 필요합니다.")?,
                part: h["part"].as_f64().unwrap_or(0.35).clamp(0.02, 1.0) as f32,
                radius: h["radius"].as_f64().unwrap_or(0.1) as f32,
                thrust: h["thrust"].as_bool().unwrap_or(false),
                height: list(&h["height"]).filter(|v| v.len() == 2).map(|v| [v[0], v[1]]),
            });
        }
        Ok(goals)
    }

    /// What a capture of the active clip draws over the pose (`trail`, `ghosts`, `target`).
    pub fn capture_overlay(&self, params: &Value) -> Result<crate::overlay::CaptureOverlay, String> {
        let (Some(model), Some(stack)) = (self.model.as_ref(), self.current_stack()) else {
            return Ok(Default::default());
        };
        crate::overlay::capture_overlay(&model.skeleton, stack, self.weapon_ends()?, params)
    }

    /// The character's own thickness and whatever `keep_clear` lists, for the overlap check.
    fn read_solids(&self, params: &Value) -> Result<Solids, String> {
        let mut solids = self.model.as_ref().map(Solids::from_model).unwrap_or_default();
        for g in params["keep_clear"].as_array().into_iter().flatten() {
            let path = g["path"].as_str().ok_or("keep_clear: path(방패 등 모델 파일)가 필요합니다.")?;
            let (min, max) = load_model(Path::new(path)).map_err(|e| e.to_string())?.compute_bounds();
            solids.held.push(Guard { bone: self.resolve_bone(&g["bone"])?, local: prop_offset(g).to_mat4(), min, max });
        }
        Ok(solids)
    }

    /// Says that attached props are not in an exported file; `None` when there are none.
    fn props_left_out(&self) -> Option<String> {
        (!self.props.is_empty()).then(|| {
            format!("붙여 둔 소품 {}개는 파일에 들어가지 않습니다. 게임에서 같은 본에 무기를 붙이세요. 자리는 get_scene_info의 props에 있습니다.", self.props.len())
        })
    }

    /// A plan that says where the enemy is gets read back against it at once.
    fn read_back(&mut self, plan: &Value) -> Option<Value> {
        let target = plan.get("target").filter(|t| !t.is_null())?;
        self.execute_rpc("review_intent", &json!({ "target": target, "weapon_end": plan["weapon_end"] })).ok()
    }

    /// Scores the active clip as a melee attack against the professional reference.
    fn score_active(&self, params: &Value) -> Result<Value, String> {
        let model = self
            .model
            .as_ref()
            .ok_or_else(|| "로드된 모델이 없습니다.".to_string())?;
        let stack = self
            .current_stack()
            .ok_or_else(|| "활성 클립이 없습니다.".to_string())?;
        let butt = params["weapon_end"].as_str() == Some("butt");
        let weapon = self.weapon_ends()?.map(|(b, tip, end)| (b, if butt { end } else { tip }));
        let motion = motion_from_stack(&model.skeleton, stack, weapon)?;
        let frame = |k: &str| params[k].as_f64().map(|t| (t * crate::quality::FPS).round() as usize);
        let hit = frame("hit_start").zip(frame("hit_end"));
        let report = score_motion(&motion, hit, &reference()).ok_or_else(|| {
            "공격 동작으로 읽을 수 없습니다. 타격 앞에 0.2초, 뒤에 0.15초 이상이 필요합니다.".to_string()
        })?;
        serde_json::to_value(report).map_err(|e| e.to_string())
    }

    /// `limits`, the attached weapon and `start_time`/`end_time` as the body-limit calls take them.
    fn body_limit_params(&self, params: &Value) -> Result<(BodyLimits, Option<Weapon>, Option<(f64, f64)>), String> {
        let weapon = self.weapon()?;
        let dur = self.current_stack().map_or(0.0, |s| s.duration());
        let range = (params["start_time"].is_number() || params["end_time"].is_number())
            .then(|| (params["start_time"].as_f64().unwrap_or(0.0), params["end_time"].as_f64().unwrap_or(dur)));
        Ok((BodyLimits::with_overrides(&params["limits"])?, weapon, range))
    }

    fn check_body_active(&self, params: &Value) -> Result<Value, String> {
        let (lim, weapon, range) = self.body_limit_params(params)?;
        let model = self
            .model
            .as_ref()
            .ok_or_else(|| "로드된 모델이 없습니다.".to_string())?;
        let stack = self
            .current_stack()
            .ok_or_else(|| "활성 클립이 없습니다.".to_string())?;
        let (times, poses) = sample_stack(&model.skeleton, stack, range);
        let mut out = serde_json::to_value(check_body(&model.skeleton, &times, &poses, &lim, weapon)?).map_err(|e| e.to_string())?;
        // Real motion capture breaks the "rig" readings too: `counts` says how many there are.
        if params["show_rig"].as_bool() != Some(true) {
            if let Some(findings) = out["findings"].as_array_mut() {
                findings.retain(|f| f["kind"] != "rig");
            }
        }
        if params["show_limits"].as_bool() == Some(true) {
            out["limits"] = serde_json::to_value(&lim).map_err(|e| e.to_string())?;
        }
        Ok(out)
    }

    pub fn execute_rpc(&mut self, method: &str, params: &Value) -> Result<Value, String> {
        match method {
            "get_scene_info" => {
                let with_bones = params["bones"].as_bool() != Some(false);
                let model_info = self.model.as_ref().map(|m| {
                    let bones: Vec<Value> = m
                        .skeleton
                        .bones
                        .iter()
                        .enumerate()
                        .map(|(i, b)| {
                            json!({
                                "index": i,
                                "name": b.name,
                                "parent": b.parent,
                            })
                        })
                        .collect();
                    let mut info = json!({
                        "name": m.name,
                        "bone_count": m.skeleton.bones.len(),
                        "vertices": m.total_vertices(),
                        "triangles": m.total_triangles(),
                    });
                    if with_bones {
                        info["bones"] = json!(bones);
                    }
                    info
                });
                let clips: Vec<Value> = self
                    .stacks
                    .iter()
                    .enumerate()
                    .map(|(i, s)| {
                        json!({
                            "index": i,
                            "name": s.base.name,
                            "duration": s.duration(),
                            "fps": s.fps(),
                            "interpolation": s.base.interpolation.as_str(),
                            "looping": s.base.looping,
                            "layers": s.layers.iter().enumerate().map(|(li, l)| json!({
                                "index": li,
                                "name": l.name,
                                "mode": format!("{:?}", l.mode),
                                "enabled": l.enabled,
                                "weight": l.weight,
                                "interpolation": l.clip.interpolation.as_str(),
                                "looping": l.clip.looping,
                            })).collect::<Vec<_>>(),
                            "active_layer": s.active_layer,
                        })
                    })
                    .collect();
                Ok(json!({
                    "model": model_info,
                    "model_path": self.model_path.as_ref().map(|p| p.display().to_string()),
                    "project_path": self.project_path.as_ref().map(|p| p.display().to_string()),
                    "active_stack": self.active_stack,
                    "play_time": self.play_time,
                    "selected_bone": self.selected_bone,
                    "selected_bones": self.selected_bones,
                    "character_forward": self.model.as_ref().map(|m| character_forward(&m.skeleton, &self.working_pose).to_array()),
                    "clips": clips,
                    "props": self.props_info(),
                }))
            }
            "load_model" => {
                let p = params["path"]
                    .as_str()
                    .ok_or_else(|| "path 파라미터가 필요합니다.".to_string())?;
                self.load_model_path(Path::new(p))?;
                Ok(json!({ "loaded": p, "clips": self.clip_list() }))
            }
            "load_anim" => {
                let p = params["path"]
                    .as_str()
                    .ok_or_else(|| "path 파라미터가 필요합니다.".to_string())?;
                let first_new = self.stacks.len();
                let count = self.load_anim_path(Path::new(p))?;
                let skel = &self.model.as_ref().unwrap().skeleton;
                let mut matched = vec![false; skel.bones.len()];
                for st in &self.stacks[first_new..] {
                    for tr in &st.base.tracks {
                        if let Some(m) = matched.get_mut(tr.bone_index) {
                            *m = true;
                        }
                    }
                }
                let matched_count = matched.iter().filter(|&&m| m).count();
                let missing: Vec<&str> = skel
                    .bones
                    .iter()
                    .zip(&matched)
                    .filter(|(_, &m)| !m)
                    .map(|(b, _)| b.name.as_str())
                    .take(30)
                    .collect();
                let mut out = json!({
                    "loaded_clips": count,
                    "active_stack": self.active_stack,
                    "matched_bones": matched_count,
                    "skeleton_bones": skel.bones.len(),
                    "unmatched_bones_sample": missing,
                    "clips": self.clip_list(),
                });
                // Bones are matched by name only; a different naming scheme silently drops most tracks.
                if matched_count * 2 < skel.bones.len() {
                    out["warning"] = json!(format!(
                        "본 {}개 중 {}개만 이름이 맞았습니다. 다른 뼈 이름 체계라면 retarget_anim을 쓰세요.",
                        skel.bones.len(),
                        matched_count
                    ));
                }
                Ok(out)
            }
            "open_project" => {
                let p = params["path"]
                    .as_str()
                    .ok_or_else(|| "path 파라미터가 필요합니다.".to_string())?;
                let ext = Path::new(p).extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
                if matches!(ext.as_str(), "fbx" | "glb" | "gltf") {
                    return Err("프로젝트(.animproj.json)가 아니라 모델 파일입니다. load_model로 여세요.".to_string());
                }
                self.open_project_path(Path::new(p))?;
                Ok(json!({ "opened": p, "clips": self.clip_list() }))
            }
            "save_project" => {
                let p = params["path"]
                    .as_str()
                    .ok_or_else(|| "path 파라미터가 필요합니다.".to_string())?;
                self.save_project_path(Path::new(p))?;
                Ok(json!({ "saved": p }))
            }
            "set_time" => {
                let t = params["time"]
                    .as_f64()
                    .ok_or_else(|| "time 파라미터가 필요합니다.".to_string())?;
                self.play_time = t.max(0.0);
                self.sync_working_pose();
                Ok(json!({ "time": self.play_time }))
            }
            "select_bone" => {
                if let Some(arr) = params["bones"].as_array() {
                    let mut list = Vec::new();
                    for v in arr {
                        let bi = self.resolve_bone(v)?;
                        if !list.contains(&bi) {
                            list.push(bi);
                        }
                    }
                    self.selected_bone = list.last().copied();
                    self.selected_bones = list;
                    Ok(json!({
                        "selected_bone": self.selected_bone,
                        "selected_bones": self.selected_bones,
                    }))
                } else {
                    let bi = self.resolve_bone(&params["bone"])?;
                    if params["add"].as_bool() == Some(true) {
                        if !self.selected_bones.contains(&bi) {
                            self.selected_bones.push(bi);
                        }
                    } else {
                        self.selected_bones = vec![bi];
                    }
                    self.selected_bone = Some(bi);
                    Ok(json!({
                        "selected_bone": self.selected_bone,
                        "selected_bones": self.selected_bones,
                    }))
                }
            }
            "get_bone_pose" => {
                let bi = self.resolve_bone(&params["bone"])?;
                let model = self
                    .model
                    .as_ref()
                    .ok_or_else(|| "로드된 모델이 없습니다.".to_string())?;
                let tf = self
                    .working_pose
                    .get(bi)
                    .copied()
                    .unwrap_or_else(|| model.skeleton.bones[bi].rest_local);
                let world = model.skeleton.compute_world_matrices(&self.working_pose);
                let wpos = world.get(bi).map(|m| m.transform_point3(Vec3::ZERO)).unwrap_or(Vec3::ZERO);
                let wrot = world.get(bi).map(|m| m.to_scale_rotation_translation().1).unwrap_or(Quat::IDENTITY);
                let (rx, ry, rz) = tf.rotation.to_euler(EulerRot::XYZ);
                Ok(json!({
                    "bone_index": bi,
                    "name": model.skeleton.bones[bi].name,
                    "translation": tf.translation.to_array(),
                    "rotation_quat": tf.rotation.to_array(),
                    "rotation_deg": [rx.to_degrees(), ry.to_degrees(), rz.to_degrees()],
                    "scale": tf.scale.to_array(),
                    "world_position": wpos.to_array(),
                    "world_rotation_quat": wrot.to_array(),
                }))
            }
            "set_bone_pose" => {
                let bi = self.resolve_bone(&params["bone"])?;
                let length = self.current_stack().map(|s| s.duration());
                if let Some(t) = params["time"].as_f64() {
                    self.play_time = t.max(0.0);
                    self.sync_working_pose();
                }
                self.ensure_active_stack();
                self.record_history("MCP Set Bone Pose");
                let mut tf = self
                    .working_pose
                    .get(bi)
                    .copied()
                    .ok_or_else(|| "유효하지 않은 본 인덱스".to_string())?;
                if let Some(arr) = params["translation"].as_array() {
                    if arr.len() == 3 {
                        tf.translation = Vec3::new(
                            arr[0].as_f64().unwrap_or(0.0) as f32,
                            arr[1].as_f64().unwrap_or(0.0) as f32,
                            arr[2].as_f64().unwrap_or(0.0) as f32,
                        );
                    }
                }
                if let Some(a) = params["move_by_world"].as_array().filter(|a| a.len() == 3) {
                    let d = |i: usize| a[i].as_f64().unwrap_or(0.0) as f32;
                    let skel = &self.model.as_ref().unwrap().skeleton;
                    let parent = skel.bones[bi]
                        .parent
                        .map(|p| skel.compute_world_matrices(&self.working_pose)[p])
                        .unwrap_or(glam::Mat4::IDENTITY);
                    tf.translation += parent.inverse().transform_vector3(Vec3::new(d(0), d(1), d(2)));
                }
                if let Some(arr) = params["rotate_by_deg"].as_array().filter(|a| a.len() == 3) {
                    let d = |i: usize| (arr[i].as_f64().unwrap_or(0.0) as f32).to_radians();
                    let delta = Quat::from_euler(EulerRot::XYZ, d(0), d(1), d(2));
                    let model = self.model.as_ref().unwrap();
                    let skel = &model.skeleton;
                    let parent_rot = skel.bones[bi]
                        .parent
                        .map(|p| skel.compute_world_matrices(&self.working_pose)[p].to_scale_rotation_translation().1)
                        .unwrap_or(Quat::IDENTITY);
                    let space = params["space"].as_str().unwrap_or("local");
                    let world_delta = match space {
                        "local" => None,
                        "world" => Some(delta),
                        "character" => {
                            // Right-handed (left, up, forward): +x leans forward, +y turns left,
                            // +z tilts toward the character's right.
                            let f = character_forward(skel, &self.working_pose);
                            let basis = Quat::from_mat3(&glam::Mat3::from_cols(Vec3::Y.cross(f), Vec3::Y, f));
                            Some(basis * delta * basis.inverse())
                        }
                        other => return Err(format!("space는 local, world, character 중 하나입니다: {other}")),
                    };
                    tf.rotation = match world_delta {
                        None => tf.rotation * delta,
                        Some(wd) => parent_rot.inverse() * wd * parent_rot * tf.rotation,
                    }
                    .normalize();
                } else if let Some(arr) = params["rotation_deg"].as_array() {
                    if arr.len() == 3 {
                        tf.rotation = Quat::from_euler(
                            EulerRot::XYZ,
                            (arr[0].as_f64().unwrap_or(0.0) as f32).to_radians(),
                            (arr[1].as_f64().unwrap_or(0.0) as f32).to_radians(),
                            (arr[2].as_f64().unwrap_or(0.0) as f32).to_radians(),
                        )
                        .normalize();
                    }
                } else if let Some(arr) = params["rotation_quat"].as_array() {
                    if arr.len() == 4 {
                        tf.rotation = Quat::from_xyzw(
                            arr[0].as_f64().unwrap_or(0.0) as f32,
                            arr[1].as_f64().unwrap_or(0.0) as f32,
                            arr[2].as_f64().unwrap_or(0.0) as f32,
                            arr[3].as_f64().unwrap_or(1.0) as f32,
                        )
                        .normalize();
                    }
                }
                if let Some(arr) = params["scale"].as_array() {
                    if arr.len() == 3 {
                        tf.scale = Vec3::new(
                            arr[0].as_f64().unwrap_or(1.0) as f32,
                            arr[1].as_f64().unwrap_or(1.0) as f32,
                            arr[2].as_f64().unwrap_or(1.0) as f32,
                        );
                    }
                }
                if let Some(slot) = self.working_pose.get_mut(bi) {
                    *slot = tf;
                }
                self.key_bone_at_current_time(bi, tf);
                self.sync_working_pose();
                Ok(self.note_longer_clip(length, json!({ "bone_index": bi, "time": self.play_time })))
            }
            "solve_ik" => {
                let bi = self.resolve_bone(&params["end_bone"])?;
                let length = self.current_stack().map(|s| s.duration());
                if let Some(t) = params["time"].as_f64() {
                    self.play_time = t.max(0.0);
                    self.sync_working_pose();
                }
                let arr = params["target_world"]
                    .as_array()
                    .filter(|a| a.len() == 3)
                    .ok_or_else(|| "target_world [x, y, z]가 필요합니다.".to_string())?;
                let target = Vec3::new(
                    arr[0].as_f64().unwrap_or(0.0) as f32,
                    arr[1].as_f64().unwrap_or(0.0) as f32,
                    arr[2].as_f64().unwrap_or(0.0) as f32,
                );
                let pole = params["pole_world"].as_array().and_then(|a| {
                    (a.len() == 3).then(|| {
                        Vec3::new(
                            a[0].as_f64().unwrap_or(0.0) as f32,
                            a[1].as_f64().unwrap_or(0.0) as f32,
                            a[2].as_f64().unwrap_or(0.0) as f32,
                        )
                    })
                });
                let limits = params["apply_limits"].as_bool().unwrap_or(self.ik_limits);
                let full_body_pull = params["full_body_pull"].as_bool().unwrap_or(false);
                let body_pull_strength = params["body_pull_strength"]
                    .as_f64()
                    .map(|v| (v as f32).clamp(0.0, 1.0))
                    .unwrap_or(1.0);
                let aim_dir = match params["aim_prop_dir"].as_array() {
                    Some(a) if a.len() == 3 => {
                        let d = |i: usize| a[i].as_f64().unwrap_or(0.0) as f32;
                        let dir = Vec3::new(d(0), d(1), d(2))
                            .try_normalize()
                            .ok_or_else(|| "aim_prop_dir의 길이가 0입니다.".to_string())?;
                        let held = self
                            .props
                            .iter()
                            .filter(|p| p.socket_bone == bi)
                            .min_by_key(|p| !p.visible)
                            .ok_or_else(|| "aim_prop_dir에는 end_bone에 붙은 소품이 필요합니다. attach_prop을 먼저 쓰세요.".to_string())?;
                        let Weapon { tip, butt, .. } = saved_prop_weapon(held)?;
                        Some((dir, (tip - butt).normalize_or(Vec3::Y)))
                    }
                    _ => None,
                };
                let keep_rotation = params["keep_rotation"].as_bool().unwrap_or(false);
                let world_rot = params["world_rotation_quat"].as_array().filter(|a| a.len() == 4).map(|a| {
                    let d = |i: usize| a[i].as_f64().unwrap_or(0.0) as f32;
                    Quat::from_xyzw(d(0), d(1), d(2), d(3)).normalize()
                });
                self.ensure_active_stack();
                self.record_history("MCP Solve IK");
                let skel = self
                    .model
                    .as_ref()
                    .ok_or_else(|| "로드된 모델이 없습니다.".to_string())?
                    .skeleton
                    .clone();
                let mut cfg = PartKinematicConfig::default();
                cfg.set_all(KinematicMode::Ik);
                cfg.apply_limits = limits;
                cfg.full_body_pull = full_body_pull;
                cfg.body_pull_strength = body_pull_strength;
                let part = classify_bone_part(&skel, bi);
                let rot_before = skel.compute_world_matrices(&self.working_pose)[bi]
                    .to_scale_rotation_translation()
                    .1;
                let mut solved = if part == BodyPartGroup::Torso {
                    let base_world = skel.compute_world_matrices(&self.working_pose);
                    let cur_pos = base_world
                        .get(bi)
                        .map(|m| m.transform_point3(Vec3::ZERO))
                        .unwrap_or(Vec3::ZERO);
                    let delta_world = target - cur_pos;
                    solve_viewport_translate_drag(
                        &skel,
                        &self.working_pose,
                        &base_world,
                        &[bi],
                        bi,
                        delta_world,
                        &cfg,
                        None,
                    )
                } else if full_body_pull {
                    solve_full_body_limb_pull(&skel, &self.working_pose, bi, target, pole, &cfg)
                } else if let Some((rb, mb, eb)) = auto_detect_two_bone_chain(&skel, bi) {
                    solve_two_bone_ik(&skel, &self.working_pose, rb, mb, eb, target, pole, limits)
                } else {
                    let chain = auto_detect_chain(&skel, bi, 4);
                    solve_fabrik(&skel, &self.working_pose, &chain, target, 16, 1e-4, limits)
                };
                if let Some((dir, local_axis)) = aim_dir {
                    // The smallest turn that points the prop the right way keeps the grip's roll.
                    let now = skel.compute_world_matrices(&solved)[bi].to_scale_rotation_translation().1;
                    let swing = Quat::from_rotation_arc(now * local_axis, dir);
                    set_world_rotation(&skel, &mut solved, bi, swing * now);
                } else if let Some(rot) = world_rot.or(keep_rotation.then_some(rot_before)) {
                    set_world_rotation(&skel, &mut solved, bi, rot);
                }
                self.apply_pose_diff_and_key(&solved, true);
                let world = skel.compute_world_matrices(&self.working_pose);
                let end_pos = world[bi].transform_point3(Vec3::ZERO);
                let bend = skel.bones[bi]
                    .rest_local
                    .rotation
                    .angle_between(self.working_pose[bi].rotation)
                    .to_degrees();
                let out = json!({
                    "end_bone": bi,
                    "end_world": end_pos.to_array(),
                    "miss_distance": (end_pos - target).length(),
                    // How far the wrist/ankle is turned from its rest pose: large values look broken.
                    "end_bend_deg": bend,
                });
                Ok(self.note_longer_clip(length, out))
            }
            "add_layer" => {
                self.ensure_active_stack()
                    .ok_or_else(|| "로드된 모델이 없습니다.".to_string())?;
                self.record_history("MCP Add Layer");
                let name = params["name"].as_str().unwrap_or("Layer").to_string();
                let mode = match params["mode"].as_str().unwrap_or("additive").to_ascii_lowercase().as_str() {
                    "override" => LayerMode::Override,
                    _ => LayerMode::Additive,
                };
                let idx = self
                    .current_stack_mut()
                    .unwrap()
                    .add_layer(name, mode);
                self.sync_working_pose();
                Ok(json!({ "layer_index": idx }))
            }
            "set_layer_weight" => {
                let li = params["layer_index"]
                    .as_u64()
                    .ok_or_else(|| "layer_index가 필요합니다.".to_string())? as usize;
                self.record_history("MCP Set Layer Weight");
                let st = self
                    .current_stack_mut()
                    .ok_or_else(|| "활성 클립이 없습니다.".to_string())?;
                let layer = st
                    .layers
                    .get_mut(li)
                    .ok_or_else(|| format!("레이어 인덱스 범위 초과: {li}"))?;
                if let Some(w) = params["weight"].as_f64() {
                    layer.weight = (w as f32).clamp(0.0, 1.0);
                }
                if let Some(en) = params["enabled"].as_bool() {
                    layer.enabled = en;
                }
                self.sync_working_pose();
                Ok(json!({ "layer_index": li }))
            }
            "delete_layer" => {
                let li = params["layer_index"].as_u64().ok_or("layer_index가 필요합니다.")? as usize;
                if li >= self.current_stack().ok_or("활성 클립이 없습니다.")?.layers.len() {
                    return Err(format!("레이어 인덱스 범위 초과: {li}"));
                }
                self.record_history("MCP Delete Layer");
                let st = self.current_stack_mut().ok_or("활성 클립이 없습니다.")?;
                st.remove_layer(li);
                let out = json!({ "layers": st.layers.iter().map(|l| &l.name).collect::<Vec<_>>(), "active_layer": st.active_layer });
                self.sync_working_pose();
                Ok(out)
            }
            "delete_keys" => {
                let (s, e) = match &params["time"] {
                    Value::Null => time_span(params)?,
                    t => t.as_f64().map(|t| (t, t)).ok_or("time은 숫자(초)여야 합니다.")?,
                };
                let bones = params["bones"].as_array().into_iter().flatten().map(|b| self.resolve_bone(b)).collect::<Result<Vec<_>, _>>()?;
                self.record_history("MCP Delete Keys");
                let clip = self.current_stack_mut().ok_or("활성 클립이 없습니다.")?.active_clip_mut();
                let keep = |t: f64| t < s - KEY_EPS || t > e + KEY_EPS;
                let mut removed = 0;
                for tr in clip.tracks.iter_mut().filter(|t| bones.is_empty() || bones.contains(&t.bone_index)) {
                    let before = tr.translations.len() + tr.rotations.len() + tr.scales.len();
                    tr.translations.retain(|k| keep(k.0));
                    tr.rotations.retain(|k| keep(k.0));
                    tr.scales.retain(|k| keep(k.0));
                    tr.prune_key_kinds(1e-4);
                    removed += before - (tr.translations.len() + tr.rotations.len() + tr.scales.len());
                }
                clip.tracks.retain(|t| !t.is_empty());
                self.sync_working_pose();
                Ok(json!({ "removed_keys": removed }))
            }
            "reduce_keys" => {
                let bones = params["bones"].as_array().into_iter().flatten().map(|b| self.resolve_bone(b)).collect::<Result<Vec<_>, _>>()?;
                let pos = params["position_tolerance"].as_f64().unwrap_or(0.001).max(0.0) as f32;
                let rot = params["rotation_tolerance_deg"].as_f64().unwrap_or(0.5).max(0.0) as f32;
                self.record_history("MCP Reduce Keys");
                let clip = self.current_stack_mut().ok_or("활성 클립이 없습니다.")?.active_clip_mut();
                let (before, after) = reduce_keys(clip, &bones, pos, rot);
                self.sync_working_pose();
                Ok(json!({ "keys_before": before, "keys_after": after }))
            }
            "extract_root_motion" => {
                let skel = self.model.as_ref().ok_or("로드된 모델이 없습니다.")?.skeleton.clone();
                self.record_history("MCP Extract Root Motion");
                let clip = self.current_stack_mut().ok_or("활성 클립이 없습니다.")?.active_clip_mut();
                let (root, hips) = extract_root_motion(&skel, clip)?;
                self.sync_working_pose();
                Ok(json!({ "root": skel.bones[root].name, "hips": skel.bones[hips].name }))
            }
            "bake_layers" => {
                let skel = self
                    .model
                    .as_ref()
                    .ok_or_else(|| "로드된 모델이 없습니다.".to_string())?
                    .skeleton
                    .clone();
                self.record_history("MCP Bake Layers");
                self.current_stack_mut()
                    .ok_or_else(|| "활성 클립이 없습니다.".to_string())?
                    .bake_to_base(&skel);
                self.sync_working_pose();
                Ok(json!({ "baked": true }))
            }
            "pin_bone_range" => {
                let bi = self.resolve_bone(&params["bone"])?;
                let s = params["start_time"].as_f64().unwrap_or(0.0);
                let e = params["end_time"].as_f64().unwrap_or(0.5);
                let b = params["blend_time"].as_f64().unwrap_or(0.05);
                let lock_rotation = params["lock_rotation"].as_bool().unwrap_or(false);
                self.ensure_active_stack();
                self.record_history("MCP Pin Range");
                let skel = self.model.as_ref().unwrap().skeleton.clone();
                let lim = self.ik_limits;
                let st = self.current_stack_mut().unwrap();
                let n = apply_world_pin_to_range(&skel, st, bi, s, e, b, lim, lock_rotation)?;
                self.sync_working_pose();
                Ok(json!({ "keyed_frames": n }))
            }
            "snap_to_floor" => {
                let bi = self.resolve_bone(&params["bone"])?;
                let floor_y = params["floor_y"].as_f64().unwrap_or(0.0) as f32;
                self.ensure_active_stack();
                self.record_history("MCP Snap Floor");
                let model = self
                    .model
                    .as_ref()
                    .ok_or_else(|| "로드된 모델이 없습니다.".to_string())?;
                let skel = model.skeleton.clone();
                let hulls = model.compute_bone_local_hulls();
                let next = plant_feet_to_floor(
                    &skel,
                    &self.working_pose,
                    Some(&hulls),
                    &[bi],
                    floor_y,
                    self.ik_limits,
                    true,
                );
                self.apply_pose_diff_and_key(&next, true);
                Ok(json!({ "snapped_bone": bi }))
            }
            "align_bone" => {
                let bi = self.resolve_bone(&params["bone"])?;
                self.ensure_active_stack();
                self.record_history("MCP Align Bone");
                let skel = self.model.as_ref().unwrap().skeleton.clone();
                let next = align_bone_with_parent(&skel, &self.working_pose, bi);
                self.apply_pose_diff_and_key(&next, true);
                Ok(json!({ "aligned_bone": bi }))
            }
            "mirror_pose" => {
                let skel = self
                    .model
                    .as_ref()
                    .ok_or_else(|| "로드된 모델이 없습니다.".to_string())?
                    .skeleton
                    .clone();
                self.ensure_active_stack();
                self.record_history("MCP Mirror Pose");
                let next = mirror_pose(&skel, &self.working_pose);
                self.apply_pose_diff_and_key(&next, true);
                Ok(json!({ "mirrored": true }))
            }
            "smooth_range" => {
                let bi = self.resolve_bone(&params["bone"])?;
                let s = params["start_time"].as_f64().unwrap_or(0.0);
                let e = params["end_time"].as_f64().unwrap_or(1.0);
                let r = params["radius_frames"].as_u64().unwrap_or(2) as usize;
                let str_v = params["strength"].as_f64().unwrap_or(0.7) as f32;
                self.record_history("MCP Smooth Range");
                let st = self
                    .current_stack_mut()
                    .ok_or_else(|| "활성 클립이 없습니다.".to_string())?;
                let ok = smooth_bone_range(st.active_clip_mut(), bi, s, e, r, str_v);
                self.sync_working_pose();
                Ok(json!({ "smoothed": ok }))
            }
            "fix_flips" => {
                self.record_history("MCP Fix Flips");
                let st = self
                    .current_stack_mut()
                    .ok_or_else(|| "활성 클립이 없습니다.".to_string())?;
                let n = fix_rotation_flips(st.active_clip_mut());
                self.sync_working_pose();
                Ok(json!({ "fixed": n }))
            }
            "trim_clip" => {
                let (s, e) = time_span(params)?;
                self.record_history("MCP Trim Clip");
                let st = self
                    .current_stack_mut()
                    .ok_or_else(|| "활성 클립이 없습니다.".to_string())?;
                trim_clip(st.active_clip_mut(), s, e);
                self.play_time = 0.0;
                self.sync_working_pose();
                Ok(json!({ "duration": self.current_stack().unwrap().duration() }))
            }
            "set_interpolation" => {
                let mode = match params["mode"].as_str() {
                    Some(raw) => Some(Interpolation::parse(raw).ok_or_else(|| {
                        format!("알 수 없는 보간 '{raw}'. smooth, linear, step 중 하나를 쓰세요.")
                    })?),
                    None => None,
                };
                let looping = params["looping"].as_bool();
                if mode.is_none() && looping.is_none() {
                    return Err("mode(smooth, linear, step)나 looping(true/false) 중 하나는 필요합니다.".to_string());
                }
                if self.current_stack().is_none() {
                    return Err("활성 클립이 없습니다.".to_string());
                }
                self.record_history("MCP Set Interpolation");
                let st = self
                    .current_stack_mut()
                    .ok_or_else(|| "활성 클립이 없습니다.".to_string())?;
                let target = match st.active_layer {
                    Some(i) if i < st.layers.len() => format!("layer {i}"),
                    _ => "base".to_string(),
                };
                let clip = st.active_clip_mut();
                if let Some(mode) = mode {
                    clip.interpolation = mode;
                }
                if let Some(looping) = looping {
                    clip.looping = looping;
                }
                let (mode, looping) = (clip.interpolation, clip.looping);
                self.sync_working_pose();
                Ok(json!({ "interpolation": mode.as_str(), "looping": looping, "clip": target }))
            }
            "list_keys" => {
                let model = self
                    .model
                    .as_ref()
                    .ok_or_else(|| "로드된 모델이 없습니다.".to_string())?;
                let st = self
                    .current_stack()
                    .ok_or_else(|| "활성 클립이 없습니다.".to_string())?;
                let mut only = Vec::new();
                if let Some(arr) = params["bones"].as_array() {
                    for v in arr {
                        only.push(self.resolve_bone(v)?);
                    }
                }
                let clip = st.active_clip();
                let mut bones = serde_json::Map::new();
                for tr in &clip.tracks {
                    if !only.is_empty() && !only.contains(&tr.bone_index) {
                        continue;
                    }
                    let Some(bone) = model.skeleton.bones.get(tr.bone_index) else {
                        continue;
                    };
                    let keys: Vec<Value> = tr
                        .key_times()
                        .into_iter()
                        .map(|t| {
                            let kind = tr.key_kind_at(t, 1e-4).unwrap_or_default();
                            json!({ "time": t, "kind": kind.as_str() })
                        })
                        .collect();
                    // Two bones can share a name; the second one is listed as "name#index".
                    let mut name = bone.name.clone();
                    if bones.contains_key(&name) {
                        name = format!("{}#{}", bone.name, tr.bone_index);
                    }
                    bones.insert(name, Value::Array(keys));
                }
                Ok(json!({ "duration": clip.duration, "bones": bones }))
            }
            "set_key_kind" => {
                let raw = params["kind"]
                    .as_str()
                    .ok_or_else(|| "kind가 필요합니다 (key, breakdown, extreme).".to_string())?;
                let kind = KeyKind::parse(raw).ok_or_else(|| {
                    format!("알 수 없는 키 종류 '{raw}'. key, breakdown, extreme 중 하나를 쓰세요.")
                })?;
                let time = params["time"]
                    .as_f64()
                    .ok_or_else(|| "time(초)이 필요합니다.".to_string())?;
                let mut bones = Vec::new();
                if let Some(arr) = params["bones"].as_array() {
                    for v in arr {
                        bones.push(self.resolve_bone(v)?);
                    }
                }
                let st = self
                    .current_stack()
                    .ok_or_else(|| "활성 클립이 없습니다.".to_string())?;
                let eps = 0.5 / st.fps().max(1.0) as f64;
                let targets: Vec<usize> = st
                    .active_clip()
                    .tracks
                    .iter()
                    .filter(|tr| bones.is_empty() || bones.contains(&tr.bone_index))
                    .filter(|tr| tr.has_key_at(time, eps))
                    .map(|tr| tr.bone_index)
                    .collect();
                if targets.is_empty() {
                    return Err(format!("{time:.3}초에 키가 없습니다. list_keys로 키 시간을 확인하세요."));
                }
                self.record_history("MCP Set Key Kind");
                let st = self
                    .current_stack_mut()
                    .ok_or_else(|| "활성 클립이 없습니다.".to_string())?;
                let clip = st.active_clip_mut();
                let mut marked = 0;
                for bi in targets {
                    // Mark the key nearest `time`, so a time a little off the frame still lands.
                    let Some(tr) = clip.tracks.iter_mut().find(|tr| tr.bone_index == bi) else {
                        continue;
                    };
                    let nearest = tr
                        .key_times()
                        .into_iter()
                        .min_by(|a, b| (a - time).abs().total_cmp(&(b - time).abs()));
                    if let Some(kt) = nearest {
                        if tr.set_key_kind(kt, kind, 1e-4) {
                            marked += 1;
                        }
                    }
                }
                Ok(json!({ "kind": kind.as_str(), "time": time, "keys_marked": marked }))
            }
            "retime_segments" => {
                let arr = params["segments"]
                    .as_array()
                    .ok_or_else(|| "segments 배열이 필요합니다.".to_string())?;
                let segs: Vec<RetimeSegment> = arr
                    .iter()
                    .filter_map(|v| {
                        Some(RetimeSegment {
                            start: v["start"].as_f64()?,
                            end: v["end"].as_f64()?,
                            speed: v["speed"].as_f64()?,
                        })
                    })
                    .collect();
                if segs.len() != arr.len() {
                    return Err("segments의 각 항목에는 숫자 start, end, speed가 필요합니다.".to_string());
                }
                if segs.iter().any(|g| g.end <= g.start || g.speed <= 0.0) {
                    return Err("segments: end는 start보다, speed는 0보다 커야 합니다.".to_string());
                }
                self.record_history("MCP Retime");
                let st = self
                    .current_stack_mut()
                    .ok_or_else(|| "활성 클립이 없습니다.".to_string())?;
                retime_clip_segments(st.active_clip_mut(), &segs);
                self.sync_working_pose();
                Ok(json!({ "duration": self.current_stack().unwrap().duration() }))
            }
            "check_loop" => {
                let model = self
                    .model
                    .as_ref()
                    .ok_or_else(|| "로드된 모델이 없습니다.".to_string())?;
                let st = self
                    .current_stack()
                    .ok_or_else(|| "활성 클립이 없습니다.".to_string())?;
                // What plays is every layer together, not the one being edited.
                let mut whole = st.clone();
                if !whole.layers.is_empty() {
                    whole.bake_to_base(&model.skeleton);
                }
                let rep = check_loop_continuity(&model.skeleton, &whole.base);
                Ok(json!({
                    "max_pos_diff_m": rep.max_pos_diff_m,
                    "max_rot_diff_deg": rep.max_rot_diff_deg,
                    "worst_bone": rep.worst_bone,
                }))
            }
            "make_seamless_loop" => {
                let blend = params["blend_time"].as_f64().unwrap_or(0.15);
                let skel = self
                    .model
                    .as_ref()
                    .ok_or_else(|| "로드된 모델이 없습니다.".to_string())?
                    .skeleton
                    .clone();
                self.record_history("MCP Make Seamless Loop");
                let st = self
                    .current_stack_mut()
                    .ok_or_else(|| "활성 클립이 없습니다.".to_string())?;
                let n = make_seamless_loop(&skel, st.active_clip_mut(), blend);
                let looping = st.active_clip().looping;
                self.sync_working_pose();
                Ok(json!({ "adjusted_bones": n, "looping": looping }))
            }
            "make_in_place" => {
                let lock_y = params["lock_y"].as_bool().unwrap_or(false);
                let skel = self
                    .model
                    .as_ref()
                    .ok_or_else(|| "로드된 모델이 없습니다.".to_string())?
                    .skeleton
                    .clone();
                let keep_sway = params["keep_sway"].as_bool().unwrap_or(false);
                self.record_history("MCP Make In-Place");
                let st = self
                    .current_stack_mut()
                    .ok_or_else(|| "활성 클립이 없습니다.".to_string())?;
                let dur = st.duration();
                let hips = |st: &LayerStack, t: f64| {
                    let b = crate::pose_tools::find_pelvis_or_root_bone(&skel)?;
                    Some(skel.compute_world_matrices(&st.evaluate(&skel, t))[b].w_axis.truncate())
                };
                let before = hips(st, 0.0).zip(hips(st, dur));
                let locked = make_in_place(&skel, st.active_clip_mut(), lock_y, keep_sway);
                // The game has to move the character by what was taken out.
                let removed = before.map(|(a, b)| [b.x - a.x, b.z - a.z]);
                let speed = removed.map(|[x, z]| x.hypot(z) / (dur as f32).max(1e-3));
                self.sync_working_pose();
                Ok(json!({ "locked_bone": locked, "removed_xz_m": removed, "removed_speed_m_s": speed }))
            }
            "undo" => {
                let label = self.undo().ok_or_else(|| "실행 취소할 내역이 없습니다.".to_string())?;
                Ok(json!({ "undone": label }))
            }
            "redo" => {
                let label = self.redo().ok_or_else(|| "다시 실행할 내역이 없습니다.".to_string())?;
                Ok(json!({ "redone": label }))
            }
            "export_glb" => {
                let p = params["path"]
                    .as_str()
                    .ok_or_else(|| "path 파라미터가 필요합니다.".to_string())?;
                let model = self
                    .model
                    .as_ref()
                    .ok_or_else(|| "로드된 모델이 없습니다.".to_string())?;
                let (stacks, clips) = self.clips_to_export(params)?;
                export_glb(Path::new(p), model, &stacks).map_err(|e| e.to_string())?;
                Ok(json!({ "exported": p, "clips": clips, "left_out": self.props_left_out() }))
            }
            "export_fbx" => {
                let p = params["path"]
                    .as_str()
                    .ok_or_else(|| "path 파라미터가 필요합니다.".to_string())?;
                let model = self
                    .model
                    .as_ref()
                    .ok_or_else(|| "로드된 모델이 없습니다.".to_string())?;
                let preset = match params["preset"].as_str().unwrap_or("unreal").to_ascii_lowercase().as_str() {
                    "unity" => FbxPreset::Unity,
                    _ => FbxPreset::Unreal,
                };
                let (stacks, clips) = self.clips_to_export(params)?;
                export_fbx(Path::new(p), model, &stacks, preset).map_err(|e| e.to_string())?;
                Ok(json!({ "exported": p, "preset": format!("{preset:?}"), "clips": clips, "left_out": self.props_left_out() }))
            }
            "list_presets" => {
                let mut store = PresetStore::new(PresetStore::default_root_dir());
                store.refresh_index()?;
                let meshes: Vec<Value> = store
                    .meshes
                    .iter()
                    .map(|m| {
                        json!({
                            "id": m.id,
                            "name": m.name,
                            "vertex_count": m.vertex_count,
                            "triangle_count": m.triangle_count,
                            "bone_count": m.bone_count,
                            "has_thumbnail_png": m.has_thumbnail_png,
                        })
                    })
                    .collect();
                let anims: Vec<Value> = store
                    .anims
                    .iter()
                    .map(|a| {
                        json!({
                            "id": a.id,
                            "name": a.name,
                            "duration": a.duration,
                            "fps": a.fps,
                            "bone_count": a.bone_count,
                            "track_count": a.track_count,
                        })
                    })
                    .collect();
                Ok(json!({ "meshes": meshes, "anims": anims }))
            }
            "save_mesh_preset" => {
                let model = self
                    .model
                    .as_ref()
                    .ok_or_else(|| "로드된 모델이 없습니다.".to_string())?;
                let name = params["name"].as_str().unwrap_or(&model.name);
                let mut store = PresetStore::new(PresetStore::default_root_dir());
                let summary = store.save_mesh_preset(name, model, None)?;
                Ok(json!({
                    "id": summary.id,
                    "name": summary.name,
                    "vertex_count": summary.vertex_count,
                    "triangle_count": summary.triangle_count,
                    "bone_count": summary.bone_count,
                }))
            }
            "save_anim_preset" => {
                let model = self
                    .model
                    .as_ref()
                    .ok_or_else(|| "로드된 모델이 없습니다.".to_string())?;
                let mut tmp = self
                    .current_stack()
                    .cloned()
                    .ok_or_else(|| "활성 클립이 없습니다.".to_string())?;
                tmp.bake_to_base(&model.skeleton);
                let name = params["name"].as_str().unwrap_or(&tmp.base.name);
                let mut store = PresetStore::new(PresetStore::default_root_dir());
                let summary = store.save_anim_preset(name, &model.skeleton, &tmp.base)?;
                Ok(json!({
                    "id": summary.id,
                    "name": summary.name,
                    "duration": summary.duration,
                    "fps": summary.fps,
                    "bone_count": summary.bone_count,
                }))
            }
            "apply_anim_preset" => {
                let id = params["id"]
                    .as_str()
                    .ok_or_else(|| "id 파라미터가 필요합니다.".to_string())?;
                let skel = self
                    .model
                    .as_ref()
                    .ok_or_else(|| "로드된 모델이 없습니다.".to_string())?
                    .skeleton
                    .clone();
                let store = PresetStore::new(PresetStore::default_root_dir());
                let payload = store.load_anim_preset(id)?;
                let same_skel = payload.source_skeleton.bones.len() == skel.bones.len()
                    && payload
                        .source_skeleton
                        .bones
                        .iter()
                        .zip(skel.bones.iter())
                        .all(|(a, b)| a.name == b.name);
                let clip = if same_skel {
                    payload.clip
                } else {
                    let mapping = auto_map_skeletons(&payload.source_skeleton, &skel);
                    if mapping.is_empty() {
                        return Err("프리셋 스켈레톤과 현재 캐릭터 스켈레톤이 호환되지 않습니다.".to_string());
                    }
                    retarget_clip(
                        &payload.source_skeleton,
                        &payload.clip,
                        &skel,
                        &mapping,
                        &RetargetConfig::default(),
                    )
                };

                let stitch = params["stitch"].as_bool().unwrap_or(false)
                    || params["stitch_at_time"].is_number();
                if stitch && self.current_stack().is_some() {
                    self.record_history("MCP Stitch Anim Preset");
                    let mut cur = self.current_stack().unwrap().clone();
                    cur.bake_to_base(&skel);
                    let cfg = CrossfadeConfig {
                        crossfade_sec: params["crossfade_sec"].as_f64().unwrap_or(0.20),
                        align_root_xz: params["align_root_xz"].as_bool().unwrap_or(true),
                        align_root_yaw: params["align_root_yaw"].as_bool().unwrap_or(true),
                    };
                    let stitched = {
                        let mut a = cur.base;
                        cut_clip_for_stitch(&mut a, params["stitch_at_time"].as_f64(), cfg.crossfade_sec);
                        stitch_clips_crossfade(&skel, &a, &clip, &cfg)
                    };
                    let dur = stitched.duration;
                    if let Some(st) = self.current_stack_mut() {
                        *st = LayerStack::from_base(stitched);
                    }
                    self.sync_working_pose();
                    Ok(json!({ "applied": id, "stitched": true, "duration": dur, "retargeted": !same_skel }))
                } else {
                    let dur = clip.duration;
                    self.stacks.push(LayerStack::from_base(clip));
                    self.active_stack = Some(self.stacks.len() - 1);
                    self.play_time = 0.0;
                    self.history.clear();
                    self.sync_working_pose();
                    Ok(json!({ "applied": id, "stitched": false, "clip_index": self.active_stack, "duration": dur, "retargeted": !same_skel }))
                }
            }
            "auto_foot_lock" => {
                let skel = self
                    .model
                    .as_ref()
                    .ok_or_else(|| "로드된 모델이 없습니다.".to_string())?
                    .skeleton
                    .clone();
                let cfg = AutoFootLockConfig {
                    floor_y: params["floor_y"].as_f64().unwrap_or(0.0) as f32,
                    height_threshold: params["height_threshold"].as_f64().unwrap_or(0.06) as f32,
                    speed_threshold: params["speed_threshold"].as_f64().unwrap_or(0.18) as f32,
                    min_duration: params["min_duration"].as_f64().unwrap_or(0.08),
                    blend_time: params["blend_time"].as_f64().unwrap_or(0.05),
                };
                let plants = {
                    let st = self
                        .current_stack()
                        .ok_or_else(|| "활성 클립이 없습니다.".to_string())?;
                    detect_foot_plants(&skel, st, &cfg)
                };
                let plant_count = plants.len();
                if plant_count == 0 {
                    return Ok(json!({ "detected_plants": 0, "keyed_frames": 0 }));
                }
                self.record_history("MCP Auto Foot-Lock");
                let lim = self.ik_limits;
                let st = self.current_stack_mut().unwrap();
                let keyed = bake_detected_foot_plants(&skel, st, &plants, cfg.blend_time, lim)?;
                self.sync_working_pose();
                Ok(json!({ "detected_plants": plant_count, "keyed_frames": keyed }))
            }
            "retarget_anim" => {
                let p = params["path"]
                    .as_str()
                    .ok_or_else(|| "path 파라미터가 필요합니다.".to_string())?;
                let skel = self
                    .model
                    .as_ref()
                    .ok_or_else(|| "로드된 모델이 없습니다.".to_string())?
                    .skeleton
                    .clone();
                let cfg = RetargetConfig {
                    scale_root_translation: params["scale_root_translation"].as_bool().unwrap_or(true),
                    preserve_target_bone_lengths: params["preserve_target_bone_lengths"]
                        .as_bool()
                        .unwrap_or(true),
                    root_scale_override: params["root_scale_override"].as_f64().map(|v| v as f32),
                    flat_feet: params["flat_feet"].as_bool().unwrap_or(false),
                };
                let (clips, mapping, heels) = load_and_retarget_clips(Path::new(p), &skel, &cfg)?;
                let first_new = self.stacks.len();
                let count = clips.len();
                self.stacks.extend(clips.into_iter().map(LayerStack::from_base));
                self.active_stack = Some(first_new);
                self.play_time = 0.0;
                self.history.clear();
                self.sync_working_pose();
                let mapped: std::collections::HashSet<usize> = mapping.iter().map(|m| m.dst_bone).collect();
                let left: Vec<&str> = skel.bones.iter().enumerate().filter(|(i, _)| !mapped.contains(i)).map(|(_, b)| b.name.as_str()).take(30).collect();
                let mut out = json!({
                    "loaded_clips": count,
                    "mapped_bones": mapping.len(),
                    "unmapped_bones_sample": left,
                    "active_stack": self.active_stack,
                    "clips": self.clip_list(),
                });
                if heels > 12.0 && !cfg.flat_feet {
                    out["warning"] = json!(format!(
                        "원본이 발뒤꿈치를 {heels:.0}도 든 채(굽 높은 신발처럼) 서 있어 이 캐릭터도 까치발로 섭니다. 발바닥을 붙이려면 이 클립을 delete_clip으로 지우고 flat_feet:true로 다시 부르세요."
                    ));
                }
                Ok(out)
            }
            "stitch_clips" => {
                let skel = self
                    .model
                    .as_ref()
                    .ok_or_else(|| "로드된 모델이 없습니다.".to_string())?
                    .skeleton
                    .clone();
                let a = params["clip_a"]
                    .as_u64()
                    .ok_or_else(|| "clip_a 인덱스가 필요합니다.".to_string())? as usize;
                let b = params["clip_b"]
                    .as_u64()
                    .ok_or_else(|| "clip_b 인덱스가 필요합니다.".to_string())? as usize;
                let mut stack_a = self
                    .stacks
                    .get(a)
                    .cloned()
                    .ok_or_else(|| format!("clip_a 인덱스 범위 초과: {a}"))?;
                let mut stack_b = self
                    .stacks
                    .get(b)
                    .cloned()
                    .ok_or_else(|| format!("clip_b 인덱스 범위 초과: {b}"))?;
                stack_a.bake_to_base(&skel);
                stack_b.bake_to_base(&skel);
                let cfg = CrossfadeConfig {
                    crossfade_sec: params["crossfade_sec"].as_f64().unwrap_or(0.20),
                    align_root_xz: params["align_root_xz"].as_bool().unwrap_or(true),
                    align_root_yaw: params["align_root_yaw"].as_bool().unwrap_or(true),
                };
                let stitched = stitch_clips_crossfade(&skel, &stack_a.base, &stack_b.base, &cfg);
                let dur = stitched.duration;
                self.stacks.push(LayerStack::from_base(stitched));
                self.active_stack = Some(self.stacks.len() - 1);
                self.play_time = 0.0;
                self.history.clear();
                self.sync_working_pose();
                Ok(json!({ "clip_index": self.active_stack, "duration": dur }))
            }
            "bake_spring_physics" => {
                let model = self
                    .model
                    .as_ref()
                    .ok_or_else(|| "로드된 모델이 없습니다.".to_string())?;
                let skel = model.skeleton.clone();
                let hulls = model.compute_bone_local_hulls();
                // The colliders edited in the Physics tab (or saved in the project) win over fresh ones.
                let colliders = self
                    .colliders
                    .clone()
                    .filter(|c| !c.is_empty())
                    .unwrap_or_else(|| auto_generate_colliders(&skel, &hulls));
                let bones: Vec<usize> = if let Some(arr) = params["bones"].as_array() {
                    let mut list = Vec::new();
                    for v in arr {
                        let bi = self.resolve_bone(v)?;
                        if !list.contains(&bi) {
                            list.push(bi);
                        }
                    }
                    list
                } else if !self.selected_bones.is_empty() {
                    self.selected_bones.clone()
                } else if let Some(bi) = self.selected_bone {
                    vec![bi]
                } else {
                    return Err("bones 파라미터 또는 선택된 본이 필요합니다.".to_string());
                };
                let mut cfg = SpringChainConfig::default();
                if let Some(v) = params["stiffness"].as_f64() {
                    cfg.stiffness = v as f32;
                }
                if let Some(v) = params["damping"].as_f64() {
                    cfg.damping = v as f32;
                }
                if let Some(v) = params["gravity_y"].as_f64() {
                    cfg.gravity_y = v as f32;
                }
                if let Some(v) = params["wind_strength"].as_f64() {
                    cfg.wind_strength = v as f32;
                }
                let use_subrange = params["start_time"].is_number() || params["end_time"].is_number();
                let range = PhysicsRangeConfig {
                    use_subrange,
                    start_time: params["start_time"].as_f64().unwrap_or(0.0),
                    end_time: params["end_time"]
                        .as_f64()
                        .unwrap_or_else(|| self.current_stack().map(|s| s.duration()).unwrap_or(1.0)),
                    blend_sec: params["blend_sec"].as_f64().unwrap_or(0.08),
                };
                self.record_history("MCP Bake Spring Physics");
                let st = self
                    .current_stack_mut()
                    .ok_or_else(|| "활성 클립이 없습니다.".to_string())?;
                let (layer_idx, frames) =
                    bake_spring_chains_to_layer(&skel, st, &bones, &cfg, &colliders, &range)?;
                self.sync_working_pose();
                Ok(json!({ "layer_index": layer_idx, "keyed_frames": frames }))
            }
            "select_clip" => {
                let i = params["index"]
                    .as_u64()
                    .ok_or_else(|| "index가 필요합니다.".to_string())? as usize;
                if i >= self.stacks.len() {
                    return Err(format!("클립 인덱스 범위 초과: {i}"));
                }
                self.active_stack = Some(i);
                self.play_time = 0.0;
                self.history.clear();
                self.sync_working_pose();
                Ok(json!({ "active_stack": i, "name": self.stacks[i].base.name, "duration": self.stacks[i].duration() }))
            }
            "delete_clip" => {
                let i = params["index"].as_u64().ok_or("index가 필요합니다.")? as usize;
                if i >= self.stacks.len() {
                    return Err(format!("클립 인덱스 범위 초과: {i}"));
                }
                let name = self.stacks.remove(i).base.name;
                self.active_stack = match self.active_stack {
                    _ if self.stacks.is_empty() => None,
                    Some(a) if a > i => Some(a - 1),
                    Some(a) => Some(a.min(self.stacks.len() - 1)),
                    None => None,
                };
                self.play_time = 0.0;
                self.history.clear();
                self.sync_working_pose();
                Ok(json!({ "deleted": name, "active_stack": self.active_stack, "clips": self.clip_list() }))
            }
            "duplicate_clip" => {
                let i = match params["index"].as_u64() {
                    Some(v) => v as usize,
                    None => self.active_stack.ok_or_else(|| "활성 클립이 없습니다.".to_string())?,
                };
                let mut st = self
                    .stacks
                    .get(i)
                    .cloned()
                    .ok_or_else(|| format!("클립 인덱스 범위 초과: {i}"))?;
                st.base.name = params["name"]
                    .as_str()
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("{}_copy", st.base.name));
                self.stacks.push(st);
                let idx = self.stacks.len() - 1;
                self.active_stack = Some(idx);
                self.play_time = 0.0;
                self.history.clear();
                self.sync_working_pose();
                Ok(json!({ "clip_index": idx, "name": self.stacks[idx].base.name }))
            }
            "rename_clip" => {
                let name = params["name"]
                    .as_str()
                    .filter(|n| !n.trim().is_empty())
                    .ok_or_else(|| "name이 필요합니다.".to_string())?;
                let i = match params["index"].as_u64() {
                    Some(v) => v as usize,
                    None => self.active_stack.ok_or_else(|| "활성 클립이 없습니다.".to_string())?,
                };
                let st = self
                    .stacks
                    .get_mut(i)
                    .ok_or_else(|| format!("클립 인덱스 범위 초과: {i}"))?;
                st.base.name = name.to_string();
                Ok(json!({ "clip_index": i, "name": name }))
            }
            "sample_bone_curve" => {
                let model = self
                    .model
                    .as_ref()
                    .ok_or_else(|| "로드된 모델이 없습니다.".to_string())?;
                let st = self
                    .current_stack()
                    .ok_or_else(|| "활성 클립이 없습니다.".to_string())?;
                let mut bones = Vec::new();
                if let Some(arr) = params["bones"].as_array() {
                    for v in arr {
                        bones.push(self.resolve_bone(v)?);
                    }
                } else {
                    bones.push(self.resolve_bone(&params["bone"])?);
                }
                let dur = st.duration();
                let start = params["start_time"].as_f64().unwrap_or(0.0).clamp(0.0, dur);
                let end = params["end_time"].as_f64().unwrap_or(dur).clamp(start, dur);
                let step = params["step"]
                    .as_f64()
                    .unwrap_or(1.0 / st.fps().max(1.0) as f64)
                    .max(1.0 / 240.0);
                // A clip of 2.3 s is stored a hair short of it, which must not cost the last frame.
                let count = (((end - start) / step + 1e-3).floor() as usize + 1).min(5000);
                const PARTS: [&str; 3] = ["world_position", "world_rotation_quat", "local_rotation_deg"];
                let include: Vec<&str> = match params["include"].as_array() {
                    Some(a) => a.iter().filter_map(Value::as_str).collect(),
                    None => PARTS.to_vec(),
                };
                if let Some(x) = include.iter().find(|x| !PARTS.contains(x)) {
                    return Err(format!("include에 모르는 값이 있습니다: {x}. 쓸 수 있는 값: {}", PARTS.join(", ")));
                }
                let skel = &model.skeleton;
                let mut times = Vec::with_capacity(count);
                let mut pos: Vec<Vec<[f32; 3]>> = vec![Vec::with_capacity(count); bones.len()];
                let mut rot: Vec<Vec<[f32; 3]>> = vec![Vec::with_capacity(count); bones.len()];
                let mut wrot: Vec<Vec<[f32; 4]>> = vec![Vec::with_capacity(count); bones.len()];
                let mut fwd = Vec::with_capacity(count);
                let prop = self.weapon_ends()?;
                let mut tips: Vec<[f32; 3]> = Vec::new();
                let mut butts: Vec<[f32; 3]> = Vec::new();
                for k in 0..count {
                    let t = (start + k as f64 * step).min(end);
                    let pose = st.evaluate(skel, t);
                    let world = skel.compute_world_matrices(&pose);
                    for (j, &bi) in bones.iter().enumerate() {
                        pos[j].push(world[bi].w_axis.truncate().to_array());
                        wrot[j].push(world[bi].to_scale_rotation_translation().1.to_array());
                        let (rx, ry, rz) = pose[bi].rotation.to_euler(EulerRot::XYZ);
                        rot[j].push([rx.to_degrees(), ry.to_degrees(), rz.to_degrees()]);
                    }
                    if let Some((socket, tip, butt)) = prop {
                        tips.push(world[socket].transform_point3(tip).to_array());
                        butts.push(world[socket].transform_point3(butt).to_array());
                    }
                    fwd.push(character_forward(skel, &pose).to_array());
                    times.push(t);
                }
                let per_bone: serde_json::Map<String, Value> = bones
                    .iter()
                    .enumerate()
                    .map(|(j, &bi)| {
                        let mut one = json!({
                            "world_position": pos[j],
                            "world_rotation_quat": wrot[j],
                            "local_rotation_deg": rot[j],
                        });
                        if let Some(o) = one.as_object_mut() {
                            o.retain(|k, _| include.contains(&k.as_str()));
                        }
                        (skel.bones[bi].name.clone(), one)
                    })
                    .collect();
                let mut out = json!({ "times": times, "character_forward": fwd, "bones": per_bone });
                if prop.is_some() {
                    out["prop"] = json!({ "tip": tips, "butt": butts });
                }
                Ok(out)
            }
            "copy_range" => {
                let (s, e) = time_span(params)?;
                let at = params["insert_at"]
                    .as_f64()
                    .ok_or_else(|| "insert_at이 필요합니다.".to_string())?;
                let blend = params["blend_sec"].as_f64().unwrap_or(0.1);
                self.record_history("MCP Copy Range");
                let st = self
                    .current_stack_mut()
                    .ok_or_else(|| "활성 클립이 없습니다.".to_string())?;
                let dur = insert_clip_range(st.active_clip_mut(), s, e, at, blend);
                self.sync_working_pose();
                Ok(json!({ "duration": dur }))
            }
            "compose_motion" => {
                let base = match params["base_clip"].as_u64() {
                    Some(i) => i as usize,
                    None => self.active_stack.ok_or_else(|| "활성 클립이 없습니다.".to_string())?,
                };
                let weapon = self.weapon()?;
                let solids = self.read_solids(params)?;
                let model = self
                    .model
                    .as_ref()
                    .ok_or_else(|| "로드된 모델이 없습니다.".to_string())?;
                let stack = self
                    .stacks
                    .get(base)
                    .ok_or_else(|| format!("클립 인덱스 범위 초과: {base}"))?;
                let plan = &params["plan"];
                let start = stack.evaluate(&model.skeleton, plan["start_time"].as_f64().unwrap_or(0.0));
                let (clip, report) = compose(&model.skeleton, &start, weapon, &solids, plan)?;
                let (idx, duration) = self.place_composed(base, clip);
                let quality = self.score_active(&json!({ "weapon_end": plan["weapon_end"] })).ok().map(to_work_on);
                let intent = self.read_back(plan);
                Ok(json!({ "clip_index": idx, "base_clip": base, "duration": duration, "report": report, "quality": quality, "intent": intent }))
            }
            "refine_motion" => {
                let base = match params["base_clip"].as_u64() {
                    Some(i) => i as usize,
                    None => self.active_stack.ok_or_else(|| "활성 클립이 없습니다.".to_string())?,
                };
                let weapon = self.weapon()?;
                let solids = self.read_solids(params)?;
                let mut goals = self.read_goals(params)?;
                if goals.hits.is_empty() {
                    goals.hits.extend(crate::refine::hit_from_plan(&params["plan"])?);
                }
                let model = self
                    .model
                    .as_ref()
                    .ok_or_else(|| "로드된 모델이 없습니다.".to_string())?;
                let stack = self
                    .stacks
                    .get(base)
                    .ok_or_else(|| format!("클립 인덱스 범위 초과: {base}"))?;
                let plan = &params["plan"];
                let start = stack.evaluate(&model.skeleton, plan["start_time"].as_f64().unwrap_or(0.0));
                // The app waits 30 s for an answer, so a search has to stay well under that.
                let seconds = params["seconds"].as_f64().unwrap_or(12.0).clamp(0.5, 20.0);
                let r = refine(
                    &model.skeleton,
                    &start,
                    weapon,
                    &solids,
                    plan,
                    &goals,
                    &reference(),
                    std::time::Duration::from_secs_f64(seconds),
                    params["keep"].as_f64().unwrap_or(1.0).clamp(0.0, 10.0),
                    params["seed"].as_u64().unwrap_or(1),
                )?;
                let (idx, duration) = self.place_composed(base, r.clip);
                let round = |x: f64| (x * 10.0).round() / 10.0;
                let quality = serde_json::to_value(r.quality).ok().filter(|q| !q.is_null()).map(to_work_on);
                let intent = self.read_back(&r.plan);
                Ok(json!({
                    "clip_index": idx, "base_clip": base, "duration": duration, "tries": r.tries,
                    "cost_before": round(r.cost_before), "cost": round(r.cost),
                    "hit_coverage": r.coverage, "guard_gap": r.guard_gap,
                    "report": r.report, "quality": quality, "intent": intent, "plan": r.plan,
                }))
            }
            "score_motion" => self.score_active(params),
            "review_intent" => {
                let (model, st) = (self.model.as_ref().ok_or("로드된 모델이 없습니다.")?, self.current_stack().ok_or("활성 클립이 없습니다.")?);
                let weapon = self.weapon()?;
                let (times, poses) = sample_stack(&model.skeleton, st, None);
                let target = crate::overlay::Target::read(&params["target"])?;
                crate::intent::review(&model.skeleton, &times, &poses, weapon, params["weapon_end"] == "butt", target)
            }
            "read_pose_as_plan" => {
                let (model, st) = (self.model.as_ref().ok_or("로드된 모델이 없습니다.")?, self.current_stack().ok_or("활성 클립이 없습니다.")?);
                let skel = &model.skeleton;
                let weapon = self.weapon()?;
                let at = params["time"].as_f64().unwrap_or(self.play_time).clamp(0.0, st.duration());
                // Turns are counted on from the start of the clip, frame by frame, so 190 stays 190.
                let read = |st: &LayerStack, last: Option<&[Transform]>| -> Result<crate::intent::Reading, String> {
                    let reader = crate::intent::PoseReader::bind(skel, &st.evaluate(skel, 0.0), weapon, params["weapon_end"] == "butt")?;
                    let fps = f64::from(st.fps().max(1.0));
                    let mut r = reader.read(&st.evaluate(skel, 0.0));
                    for f in 1..=(at * fps).floor() as usize {
                        let mut next = reader.read(&st.evaluate(skel, f as f64 / fps));
                        next.follow(&r);
                        r = next;
                    }
                    let mut end = reader.read(last.unwrap_or(&st.evaluate(skel, at)));
                    end.follow(&r);
                    Ok(end)
                };
                // Without a time it is the pose on screen, keyed or not.
                let on_screen = params["time"].is_null() && self.working_pose.len() == skel.bones.len();
                let pose = read(st, on_screen.then_some(&self.working_pose[..]))?;
                let mut out = json!({
                    "clip": st.base.name, "time": at, "pose": pose.to_json(),
                    "how": "시작 자세(이 클립의 0초) 기준 값이며 plan의 키와 같은 단위입니다. pelvis [오른쪽, 위, 앞] m, hips·chest [회전, 숙임, 옆기울임] 도, look [회전, 올려봄] 도, hand·offhand 어깨에서 [오른쪽, 위, 앞] m(가슴 기준), weapon [방위, 올림] 도(가슴 기준). aim이 front인 계획은 hand_from_front·weapon_from_front를 쓰세요. 엔진이 관성과 지연을 더하므로 키에 그대로 넣지 말고, compare_clip을 주어 나온 delta를 그 시각의 키에 더하세요.",
                });
                if let Some(i) = params["compare_clip"].as_u64() {
                    let other = self.stacks.get(i as usize).ok_or_else(|| format!("클립 인덱스 범위 초과: {i}"))?;
                    out["compared_with"] = json!(other.base.name);
                    out["delta"] = pose.less(&read(other, None)?);
                }
                Ok(out)
            }
            "list_markers" => {
                let st = self.current_stack().ok_or("활성 클립이 없습니다.")?;
                Ok(json!({ "clip": st.base.name, "duration": st.duration(), "markers": st.markers }))
            }
            "add_marker" => {
                let one = [params.clone()];
                let list = params["markers"].as_array().map_or(&one[..], Vec::as_slice);
                let mut add = Vec::new();
                for m in list {
                    let name = m["name"].as_str().filter(|n| !n.trim().is_empty()).ok_or("마커마다 name이 필요합니다.")?;
                    add.push((m["time"].as_f64().ok_or("마커마다 time(초)이 필요합니다.")?, name.to_string()));
                }
                self.record_history("MCP Add Marker");
                let st = self.current_stack_mut().ok_or("활성 클립이 없습니다.")?;
                let dur = st.duration();
                for (time, name) in add {
                    // A marker of the same name moves instead of doubling, so a re-run stays tidy.
                    st.markers.retain(|m| m.name != name);
                    st.add_marker(time.clamp(0.0, dur), name);
                }
                Ok(json!({ "markers": st.markers }))
            }
            "check_body_limits" => self.check_body_active(params),
            "apply_body_limits" => {
                let (lim, weapon, range) = self.body_limit_params(params)?;
                let skel = self
                    .model
                    .as_ref()
                    .ok_or_else(|| "로드된 모델이 없습니다.".to_string())?
                    .skeleton
                    .clone();
                self.record_history("MCP Body Limits");
                let st = self
                    .current_stack_mut()
                    .ok_or_else(|| "활성 클립이 없습니다.".to_string())?;
                let baked = bake_body_limits_to_layer(&skel, st, &lim, weapon, range)?;
                self.sync_working_pose();
                Ok(json!({ "baked": baked, "report": self.check_body_active(params)? }))
            }
            "curl_fingers" => {
                let skel = &self.model.as_ref().ok_or_else(|| "로드된 모델이 없습니다.".to_string())?.skeleton;
                let sides: &[&str] = match params["hand"].as_str().unwrap_or("right") {
                    "left" => &["Hand_L"],
                    "both" => &["Hand_L", "Hand_R"],
                    _ => &["Hand_R"],
                };
                let amount = params["amount"].as_f64().unwrap_or(1.0).clamp(0.0, 1.2) as f32;
                let curl: Vec<(usize, glam::Quat)> = sides
                    .iter()
                    .filter_map(|s| crate::motion_ops::bone_for_role(skel, s))
                    .flat_map(|hand| crate::motion_ops::finger_curl(skel, hand, amount))
                    .collect();
                if curl.is_empty() {
                    return Err("손가락 본을 찾지 못했습니다.".to_string());
                }
                self.record_history("MCP Curl Fingers");
                // On the base clip, so that it holds for the whole clip and for what is composed from it.
                let clip = &mut self.current_stack_mut().ok_or_else(|| "활성 클립이 없습니다.".to_string())?.base;
                for &(bone, rotation) in &curl {
                    match clip.tracks.iter_mut().find(|t| t.bone_index == bone) {
                        Some(tr) => tr.rotations = vec![(0.0, rotation)],
                        None => clip.set_bone_key_channels(bone, 0.0, None, Some(rotation), None, 1e-6),
                    }
                }
                self.sync_working_pose();
                Ok(json!({ "bones": curl.len(), "amount": amount }))
            }
            "attach_prop" => {
                let bone = self.resolve_bone(&params["bone"])?;
                let source = if let Some(p) = params["path"].as_str() {
                    let abs = std::path::absolute(p).unwrap_or_else(|_| PathBuf::from(p));
                    PropSource::File(abs.display().to_string())
                } else {
                    match params["builtin"].as_str().unwrap_or("sword").to_ascii_lowercase().as_str() {
                        "greatsword" => PropSource::Builtin(BuiltinPropKind::GreatSword),
                        "staff" => PropSource::Builtin(BuiltinPropKind::Staff),
                        "sword" => PropSource::Builtin(BuiltinPropKind::Sword),
                        "shield" => PropSource::Builtin(BuiltinPropKind::Shield),
                        "gun" => PropSource::Builtin(BuiltinPropKind::Gun),
                        other => return Err(format!("builtin은 sword, greatsword, staff, shield, gun 중 하나입니다: {other}")),
                    }
                };
                // Without a place of its own, a built-in goes into the fist the way it is held.
                let placed = ["offset_translation", "offset_rotation_deg", "offset_scale"].iter().any(|k| !params[*k].is_null());
                let grip = match (&source, placed, &self.model) {
                    (PropSource::Builtin(kind), false, Some(m)) => crate::motion_ops::fist_grip(&m.skeleton, bone, *kind),
                    _ => None,
                };
                let saved = crate::project::SavedProp {
                    source,
                    socket_bone: bone,
                    local_offset: grip.unwrap_or_else(|| prop_offset(params)),
                    grip_local_pos: Vec3::new(0.0, -0.15, 0.0),
                    visible: params["visible"].as_bool().unwrap_or(true),
                };
                // Fail now rather than at the next capture or project load.
                let prop = saved.rebuild(&PresetStore::new(PresetStore::default_root_dir()))?;
                // The same thing on the same bone again only moves it, so its offset can be tried out.
                let same = self.props.iter().position(|p| p.source == saved.source && p.socket_bone == bone);
                let index = same.unwrap_or(self.props.len());
                match same {
                    Some(i) => self.props[i] = saved,
                    None => self.props.push(saved),
                }
                Ok(json!({ "attached": prop.name, "socket_bone": bone, "index": index, "props": self.props_info() }))
            }
            "detach_prop" => {
                let before = self.props.len();
                match &params["index"] {
                    Value::Null => self.props.clear(),
                    i => {
                        let i = i.as_u64().map(|i| i as usize).filter(|&i| i < before);
                        self.props.remove(i.ok_or_else(|| format!("index는 붙어 있는 소품의 번호여야 합니다(소품 {before}개)."))?);
                    }
                }
                Ok(json!({ "detached": self.props.len() < before, "props": self.props_info() }))
            }
            _ => Err(format!("알 수 없는 RPC 메서드입니다: {method}")),
        }
    }
}

/// `start_time` and `end_time` of a call that works on a stretch of the clip.
fn time_span(params: &Value) -> Result<(f64, f64), String> {
    let at = |k: &str| params[k].as_f64().ok_or_else(|| format!("{k}(초)이 필요합니다."));
    let (start, end) = (at("start_time")?, at("end_time")?);
    if end <= start {
        return Err(format!("end_time({end})은 start_time({start})보다 커야 합니다."));
    }
    Ok((start, end))
}

/// A prop as a weapon, its points in the socket bone's space.
fn saved_prop_weapon(saved: &SavedProp) -> Result<Weapon, String> {
    // Reading the mesh takes far longer than posing with it, and refining a motion asks often.
    static KNOWN: std::sync::Mutex<BTreeMap<String, (Vec3, Vec3, Option<Vec3>)>> = std::sync::Mutex::new(BTreeMap::new());
    let changed = match &saved.source {
        PropSource::File(p) => std::fs::metadata(p).and_then(|m| m.modified()).ok(),
        _ => None,
    };
    let key = format!("{:?} {:?} {changed:?}", saved.source, saved.local_offset);
    let mut known = KNOWN.lock().unwrap_or_else(|e| e.into_inner());
    let (tip, butt, edge) = match known.get(&key) {
        Some(ends) => *ends,
        None => {
            let prop = saved.rebuild(&PresetStore::new(PresetStore::default_root_dir()))?;
            let (tip, butt) = crate::motion_ops::prop_ends(&prop);
            *known.entry(key).or_insert((tip, butt, crate::motion_ops::blade_edge(&prop)))
        }
    };
    Ok(Weapon { bone: saved.socket_bone, tip, butt, edge })
}

/// Where a prop sits on its bone: `offset_translation`, `offset_rotation_deg` and `offset_scale`.
fn prop_offset(params: &Value) -> Transform {
    let v3 = |k: &str, d: f32| -> Vec3 {
        let at = |a: &Vec<Value>, i: usize| a[i].as_f64().unwrap_or(d as f64) as f32;
        params[k]
            .as_array()
            .filter(|a| a.len() == 3)
            .map_or(Vec3::splat(d), |a| Vec3::new(at(a, 0), at(a, 1), at(a, 2)))
    };
    let r = v3("offset_rotation_deg", 0.0);
    Transform::new(
        v3("offset_translation", 0.0),
        Quat::from_euler(EulerRot::XYZ, r.x.to_radians(), r.y.to_radians(), r.z.to_radians()),
        v3("offset_scale", 1.0),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ik::tests::humanoid_skeleton;

    fn session() -> AnimSession {
        let skel = humanoid_skeleton();
        let mut clip = Clip::new_empty("Take", 2.0, 30.0);
        // pelvis walks +Z one metre over two seconds.
        for (t, z) in [(0.0, 0.0), (2.0, 1.0)] {
            let mut tf = skel.bones[2].rest_local;
            tf.translation.z = z;
            clip.set_bone_key(2, t, tf, 1e-4);
        }
        let model = Model {
            name: "t".into(),
            skeleton: skel,
            primitives: vec![],
            materials: vec![],
            clips: vec![],
            bounds_min: Vec3::ZERO,
            bounds_max: Vec3::ONE,
        };
        let mut s = AnimSession {
            model: Some(model),
            model_path: Some(PathBuf::from("t.glb")),
            stacks: vec![LayerStack::from_base(clip)],
            active_stack: Some(0),
            ..Default::default()
        };
        s.sync_working_pose();
        s
    }

    #[test]
    fn body_limits_are_checked_and_applied_on_a_layer() {
        let mut s = session();
        // The neck thrown 120 degrees back, held for the whole clip.
        let pose = s.execute_rpc("get_bone_pose", &json!({ "bone": "neck_01" })).unwrap();
        assert!(pose.is_object());
        let neck = s.model.as_ref().unwrap().skeleton.find_bone_by_name("neck_01").unwrap();
        let mut tf = s.model.as_ref().unwrap().skeleton.bones[neck].rest_local;
        tf.rotation = Quat::from_rotation_x(-120.0_f32.to_radians());
        s.stacks[0].base.set_bone_key(neck, 0.0, tf, 1e-4);
        s.stacks[0].base.set_bone_key(neck, 2.0, tf, 1e-4);

        let r = s.execute_rpc("check_body_limits", &json!({ "show_limits": true })).unwrap();
        assert_eq!(r["counts"]["range"], 1, "{r}");
        assert_eq!(r["findings"][0]["joint"], "목");
        assert_eq!(r["limits"]["neck"]["swing"][2], 70.0);
        // A wider neck in the request passes it.
        let wide = s.execute_rpc("check_body_limits", &json!({ "limits": { "neck": { "swing": [50, 45, 130, 45] } } })).unwrap();
        assert!(wide["counts"]["range"].is_null(), "{wide}");
        assert!(s.execute_rpc("check_body_limits", &json!({ "limits": { "nek": {} } })).is_err());

        let a = s.execute_rpc("apply_body_limits", &json!({})).unwrap();
        assert_eq!(a["baked"]["layer_index"], 0, "{a}");
        assert!(a["report"]["counts"]["range"].is_null(), "{a}");
        assert_eq!(s.stacks[0].layers.len(), 1);
        // Nothing left to fix: no second layer.
        let again = s.execute_rpc("apply_body_limits", &json!({})).unwrap();
        assert!(again["baked"].is_null());
        assert_eq!(s.stacks[0].layers.len(), 1);
        s.execute_rpc("undo", &json!({})).unwrap();
        s.execute_rpc("undo", &json!({})).unwrap();
        assert!(s.stacks[0].layers.is_empty());
    }

    #[test]
    fn clips_can_be_selected_duplicated_and_renamed() {
        let mut s = session();
        let r = s.execute_rpc("duplicate_clip", &json!({ "name": "Copy" })).unwrap();
        assert_eq!(r["clip_index"], 1);
        assert_eq!(s.active_stack, Some(1));
        s.execute_rpc("rename_clip", &json!({ "index": 0, "name": "Atk" })).unwrap();
        s.execute_rpc("select_clip", &json!({ "index": 0 })).unwrap();
        assert_eq!(s.active_stack, Some(0));
        assert_eq!(s.stacks[0].base.name, "Atk");
        assert_eq!(s.stacks[1].base.name, "Copy");
        assert!(s.execute_rpc("select_clip", &json!({ "index": 5 })).is_err());
    }

    #[test]
    fn clips_layers_and_keys_can_be_deleted() {
        let mut s = session();
        s.execute_rpc("duplicate_clip", &json!({ "name": "B" })).unwrap();
        s.execute_rpc("duplicate_clip", &json!({ "name": "C" })).unwrap();
        // The active clip stays the active one when an earlier clip goes.
        let r = s.execute_rpc("delete_clip", &json!({ "index": 0 })).unwrap();
        assert_eq!((r["deleted"].as_str(), r["clips"][1]["name"].as_str(), s.active_stack), (Some("Take"), Some("C"), Some(1)));
        s.execute_rpc("delete_clip", &json!({ "index": 1 })).unwrap();
        assert_eq!(s.stacks[s.active_stack.unwrap()].base.name, "B");
        assert!(s.execute_rpc("delete_clip", &json!({ "index": 1 })).is_err());

        assert_eq!(s.execute_rpc("delete_keys", &json!({ "bones": ["head"], "start_time": 0.0, "end_time": 2.0 })).unwrap()["removed_keys"], 0);
        // A key takes its kind with it, so a key made there later starts plain.
        assert!(s.execute_rpc("set_key_kind", &json!({ "time": 2.0, "kind": "extreme" })).unwrap()["keys_marked"].as_u64().unwrap() > 0);
        assert!(s.execute_rpc("list_keys", &json!({})).unwrap().to_string().contains("extreme"));
        assert!(s.execute_rpc("delete_keys", &json!({ "time": 2.0 })).unwrap()["removed_keys"].as_u64().unwrap() > 0);
        assert!(s.stacks[0].base.tracks.iter().all(|tr| tr.key_kinds.is_empty()));
        assert!(s.stacks[0].base.all_key_times().iter().all(|&t| t < 1.0));

        s.execute_rpc("add_layer", &json!({ "name": "L" })).unwrap();
        assert!(s.execute_rpc("delete_layer", &json!({ "layer_index": 1 })).is_err());
        s.execute_rpc("delete_layer", &json!({ "layer_index": 0 })).unwrap();
        assert!(s.stacks[0].layers.is_empty());
        s.execute_rpc("undo", &json!({})).unwrap();
        assert_eq!(s.stacks[0].layers.len(), 1);

        s.execute_rpc("delete_clip", &json!({ "index": 0 })).unwrap();
        assert!(s.active_stack.is_none() && s.stacks.is_empty());
    }

    #[test]
    fn backwards_ranges_are_refused_and_a_key_past_the_end_is_told() {
        let mut s = session();
        assert!(s.execute_rpc("trim_clip", &json!({ "start_time": 1.0, "end_time": 0.5 })).is_err());
        assert!(s.execute_rpc("copy_range", &json!({ "start_time": 1.0, "end_time": 0.5, "insert_at": 0.0 })).is_err());
        assert!(s.execute_rpc("retime_segments", &json!({ "segments": [{ "start": 0.0, "end": 1.0, "speed": 0.0 }] })).is_err());
        assert_eq!(s.stacks[0].duration(), 2.0);
        let inside = s.execute_rpc("set_bone_pose", &json!({ "bone": "head", "time": 1.0, "rotate_by_deg": [5, 0, 0] })).unwrap();
        assert!(inside["clip_extended"].is_null());
        let past = s.execute_rpc("set_bone_pose", &json!({ "bone": "head", "time": 9.0, "rotate_by_deg": [5, 0, 0] })).unwrap();
        assert!(past["clip_extended"].as_str().unwrap().contains("9.00"), "{past}");
    }

    #[test]
    fn an_export_takes_the_clips_it_is_asked_for() {
        let mut s = session();
        s.execute_rpc("duplicate_clip", &json!({ "name": "B" })).unwrap();
        let (all, _) = s.clips_to_export(&json!({})).unwrap();
        assert_eq!(all.len(), 2);
        let (some, told) = s.clips_to_export(&json!({ "clips": ["B", 0] })).unwrap();
        assert_eq!(some.iter().map(|c| c.base.name.as_str()).collect::<Vec<_>>(), ["B", "Take"]);
        assert_eq!(told[0]["name"], "B");
        assert!(s.clips_to_export(&json!({ "clips": ["nope"] })).is_err());
        assert!(s.clips_to_export(&json!({ "clips": [] })).is_err());
    }

    /// The same swing with a round staff and with a sword: only the sword has an edge to lead with.
    #[test]
    fn a_composed_swing_cuts_with_the_edge_of_the_blade() {
        let plan = json!({
            "name": "cut", "duration": 2.0, "life": 0.0,
            "hips": [[0.0, 0, 0, 0], [0.7, 30, 0, 0], [1.0, -30, 0, 0], [2.0, 0, 0, 0]],
            "chest": [[0.0, 0, 0, 0], [0.7, 70, 0, 0], [1.0, -60, 0, 0], [2.0, 0, 0, 0]]
        });
        let mut s = session();
        steady(&mut s);
        s.execute_rpc("attach_prop", &json!({ "bone": "hand_r", "builtin": "staff" })).unwrap();
        assert!(s.execute_rpc("compose_motion", &json!({ "plan": plan })).unwrap()["report"]["edge_off_deg"].is_null());
        s.execute_rpc("detach_prop", &json!({})).unwrap();
        // However the sword is turned in the fist, the wrist rolls the edge into the swing.
        for turn in [0.0, 90.0] {
            let grip = json!({ "bone": "hand_r", "builtin": "sword", "offset_rotation_deg": [0.0, turn, 0.0] });
            s.execute_rpc("attach_prop", &grip).unwrap();
            let r = s.execute_rpc("compose_motion", &json!({ "base_clip": 0, "plan": plan })).unwrap();
            let off = r["report"]["edge_off_deg"].as_f64().unwrap();
            assert!(off <= 30.0, "{turn}: {off}");
            let seen = s.execute_rpc("review_intent", &json!({})).unwrap();
            assert!(seen["checks"].as_array().unwrap().iter().any(|c| c["about"] == "칼날" && c["verdict"] == "좋음"), "{seen}");
        }
    }

    #[test]
    fn bone_curve_samples_world_positions_over_a_range() {
        let mut s = session();
        let r = s
            .execute_rpc("sample_bone_curve", &json!({ "bone": "pelvis", "start_time": 0.0, "end_time": 2.0, "step": 0.5 }))
            .unwrap();
        assert_eq!(r["times"].as_array().unwrap().len(), 5);
        let z: Vec<f64> = r["bones"]["pelvis"]["world_position"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p[2].as_f64().unwrap())
            .collect();
        assert!((z[2] - 0.5).abs() < 1e-3 && (z[4] - 1.0).abs() < 1e-3, "{z:?}");
        // Forward of this rig is +Z.
        assert!((r["character_forward"][0][2].as_f64().unwrap() - 1.0).abs() < 1e-3);
        let only = s.execute_rpc("sample_bone_curve", &json!({ "bone": "pelvis", "include": ["world_position"] })).unwrap();
        assert_eq!(only["bones"]["pelvis"].as_object().unwrap().len(), 1);
        assert!(s.execute_rpc("sample_bone_curve", &json!({ "bone": "pelvis", "include": ["pos"] })).is_err());
    }

    #[test]
    fn character_space_rotation_pitches_about_the_character_right_axis() {
        let mut s = session();
        // Lean the spine forward 30 degrees: the head should move toward +Z (forward) and down.
        let before = s.model.as_ref().unwrap().skeleton.compute_world_matrices(&s.working_pose)[7].w_axis;
        s.execute_rpc(
            "set_bone_pose",
            &json!({ "bone": "spine_01", "time": 0.0, "rotate_by_deg": [30.0, 0.0, 0.0], "space": "character" }),
        )
        .unwrap();
        let after = s.model.as_ref().unwrap().skeleton.compute_world_matrices(&s.working_pose)[7].w_axis;
        assert!(after.z > before.z + 0.2, "head z {} -> {}", before.z, after.z);
        assert!(after.y < before.y);
    }

    #[test]
    fn copy_range_inserts_and_lengthens_the_clip() {
        let mut s = session();
        let r = s
            .execute_rpc("copy_range", &json!({ "start_time": 0.0, "end_time": 1.0, "insert_at": 2.0, "blend_sec": 0.0 }))
            .unwrap();
        assert!((r["duration"].as_f64().unwrap() - 3.0).abs() < 1e-6);
        // After the end the copy replays 0..1: pelvis z back at 0 then 0.5.
        let st = s.current_stack().unwrap();
        let skel = &s.model.as_ref().unwrap().skeleton;
        let z = |t: f64| st.evaluate(skel, t)[2].translation.z;
        assert!((z(1.0) - 0.5).abs() < 1e-3);
        assert!((z(2.0 + 1e-3) - 0.0).abs() < 1e-2);
        assert!((z(3.0) - 0.5).abs() < 1e-3);
    }

    #[test]
    fn ik_can_aim_the_prop_and_the_curve_reports_its_ends() {
        let mut s = session();
        s.execute_rpc("attach_prop", &json!({ "bone": "hand_r", "builtin": "staff" })).unwrap();
        let r = s
            .execute_rpc(
                "solve_ik",
                &json!({ "end_bone": "hand_r", "target_world": [-0.35, 1.2, 0.3], "aim_prop_dir": [0.0, 0.0, 2.0], "time": 0.0 }),
            )
            .unwrap();
        assert!(r["miss_distance"].as_f64().unwrap() < 0.01, "{r}");
        let c = s.execute_rpc("sample_bone_curve", &json!({ "bone": "hand_r", "end_time": 0.0 })).unwrap();
        let p = |k: &str| {
            let a = &c["prop"][k][0];
            Vec3::new(a[0].as_f64().unwrap() as f32, a[1].as_f64().unwrap() as f32, a[2].as_f64().unwrap() as f32)
        };
        let dir = (p("tip") - p("butt")).normalize();
        assert!(dir.dot(Vec3::Z) > 0.999, "{dir}");
        // Not attached to this bone, so there is nothing to aim.
        assert!(s
            .execute_rpc("solve_ik", &json!({ "end_bone": "hand_l", "target_world": [0.3, 1.2, 0.3], "aim_prop_dir": [0, 0, 1] }))
            .is_err());
    }

    #[test]
    fn a_limb_can_be_put_at_a_world_position_and_rotation() {
        let mut s = session();
        s.execute_rpc("set_bone_pose", &json!({ "bone": "pelvis", "time": 0.0, "rotate_by_deg": [0.0, -50.0, 0.0], "space": "world", "move_by_world": [0.0, -0.1, 0.0] }))
            .unwrap();
        let y = s.execute_rpc("get_bone_pose", &json!({ "bone": "pelvis" })).unwrap()["world_position"][1].as_f64().unwrap();
        assert!((y - 0.85).abs() < 1e-4, "{y}");
        let want = Quat::from_rotation_y(0.3);
        s.execute_rpc(
            "solve_ik",
            &json!({ "end_bone": "foot_l", "target_world": [0.12, 0.1, 0.05], "world_rotation_quat": want.to_array(), "time": 0.0 }),
        )
        .unwrap();
        let p = s.execute_rpc("get_bone_pose", &json!({ "bone": "foot_l" })).unwrap();
        let q = &p["world_rotation_quat"];
        let got = Quat::from_xyzw(
            q[0].as_f64().unwrap() as f32,
            q[1].as_f64().unwrap() as f32,
            q[2].as_f64().unwrap() as f32,
            q[3].as_f64().unwrap() as f32,
        );
        assert!(got.angle_between(want).to_degrees() < 0.2, "{got}");
        assert!((p["world_position"][0].as_f64().unwrap() - 0.12).abs() < 0.01);
    }

    fn steady(s: &mut AnimSession) {
        s.stacks[0].base.tracks.clear();
        s.sync_working_pose();
        s.execute_rpc("attach_prop", &json!({ "bone": "hand_r", "builtin": "staff" })).unwrap();
    }

    #[test]
    fn an_empty_plan_stands_in_the_start_pose() {
        let mut s = session();
        steady(&mut s);
        let want = s.working_pose.clone();
        let skel = s.model.as_ref().unwrap().skeleton.clone();
        s.execute_rpc("compose_motion", &json!({ "plan": { "name": "still", "duration": 1.0, "life": 0.0 } }))
            .unwrap();
        let a = skel.compute_world_matrices(&want);
        for t in [0.0, 0.5, 1.0] {
            let b = skel.compute_world_matrices(&s.current_stack().unwrap().evaluate(&skel, t));
            for (i, (x, y)) in a.iter().zip(&b).enumerate() {
                assert!((x.w_axis - y.w_axis).length() < 0.004, "{} at {t}", skel.bones[i].name);
            }
        }
    }

    #[test]
    fn composed_steps_land_where_planned_and_do_not_slide() {
        let mut s = session();
        steady(&mut s);
        let plan = json!({
            "name": "step", "duration": 2.0,
            "steps": [
                { "foot": "left", "lift": 0.3, "plant": 0.6, "to": [0.0, 0.4] },
                { "foot": "left", "lift": 1.2, "plant": 1.5, "to": [0.0, 0.0] }
            ],
            "weight": [[0.0, "start"], [0.2, 0.9], [0.7, 0.4], [1.1, 0.9], [2.0, "start"]],
            "chest": [[0.0, 0, 0, 0], [0.5, -40, 5, 0], [0.8, 60, 25, 0], [2.0, 0, 0, 0]]
        });
        s.execute_rpc("compose_motion", &json!({ "plan": plan })).unwrap();
        let skel = s.model.as_ref().unwrap().skeleton.clone();
        let at = |t: f64, b: &str| {
            let w = skel.compute_world_matrices(&s.current_stack().unwrap().evaluate(&skel, t));
            w[skel.find_bone_by_name(b).unwrap()].w_axis.truncate()
        };
        let (a, b, c) = (at(0.0, "ball_l"), at(0.8, "ball_l"), at(1.1, "ball_l"));
        assert!((b.z - a.z - 0.4).abs() < 0.02, "{a} {b}");
        assert!((b - c).length() < 0.01, "slides: {b} {c}");
        assert!(at(0.45, "ball_l").y > a.y + 0.06, "foot is lifted");
        assert!((at(0.0, "ball_r") - at(0.8, "ball_r")).length() < 0.02, "the other foot stays");
        // Turning right carries the left shoulder (world +X) forward.
        assert!(at(0.8, "upperarm_l").z > at(0.8, "upperarm_r").z + 0.1);
        assert!((at(2.0, "head") - at(0.0, "head")).length() < 0.01, "ends where it began");
    }

    #[test]
    fn a_pose_reads_back_in_the_numbers_of_the_plan_that_made_it() {
        let mut s = session();
        steady(&mut s);
        // Held from 0.6 to 1.2, so what the engine adds in passing has died away by 1.0.
        let plan = json!({
            "name": "held", "duration": 2.0, "life": 0.0, "overlap": 0.0, "heft": 0.0,
            "hips": [[0.0, 0, 0, 0], [0.6, 20, 0, 0], [1.2, 20, 0, 0], [2.0, 0, 0, 0]],
            "chest": [[0.0, 0, 0, 0], [0.6, 50, 12, 0], [1.2, 50, 12, 0], [2.0, 0, 0, 0]],
            "look": [[0.0, 0, 0], [0.6, 70, 0], [1.2, 70, 0], [2.0, 0, 0]],
            "steps": [{ "foot": "right", "lift": 0.15, "plant": 0.45, "to": [0.1, 0.2], "turn": 20 }]
        });
        let made = s.execute_rpc("compose_motion", &json!({ "plan": plan })).unwrap();
        let r = s.execute_rpc("read_pose_as_plan", &json!({ "time": 1.0 })).unwrap();
        let near = |name: &str, want: &[f64], by: f64| {
            let got: Vec<f64> = r["pose"][name].as_array().map_or_else(|| vec![r["pose"][name].as_f64().unwrap()], |a| a.iter().map(|x| x.as_f64().unwrap()).collect());
            assert!(got.iter().zip(want).all(|(g, w)| (g - w).abs() <= by), "{name}: {got:?} {want:?}");
        };
        near("hips", &[20.0, 0.0, 0.0], 2.0);
        near("chest", &[50.0, 12.0, 0.0], 2.0);
        near("look", &[70.0, 0.0], 4.0);
        near("right_foot_to", &[0.1, 0.2], 0.02);
        near("right_foot_turn", &[20.0], 2.0);
        near("left_foot_to", &[0.0, 0.0], 0.02);
        // The hand was not planned, so it rides on the chest where it was at the start.
        let start = &made["report"]["start_pose"]["hand"];
        near("hand", &[start[0].as_f64().unwrap(), start[1].as_f64().unwrap(), start[2].as_f64().unwrap()], 0.05);
        // Against itself there is nothing to add, and the pose on screen is read when no time is given.
        let same = s.execute_rpc("read_pose_as_plan", &json!({ "time": 1.0, "compare_clip": made["clip_index"] })).unwrap();
        assert!(same["delta"]["chest"].as_array().unwrap().iter().all(|x| x.as_f64().unwrap().abs() < 0.01), "{same}");
        s.execute_rpc("set_time", &json!({ "time": 1.0 })).unwrap();
        assert_eq!(s.execute_rpc("read_pose_as_plan", &json!({})).unwrap()["pose"], r["pose"]);
    }

    #[test]
    fn an_enemy_behind_is_struck_blind_until_the_head_is_sent_there_first() {
        // A quarter turn to the left to wind up, then round to the right: the staff sweeps the back.
        let plan = |look: Value| {
            let mut p = json!({
                "name": "back", "duration": 2.0, "life": 0.0,
                "target": { "distance": 1.2, "angle": 180, "height": [0.4, 1.6] }, "strike": 1.0,
                "hips": [[0.0, 0, 0, 0], [0.7, -30, 0, 0], [0.9, 60, 0, 0], [1.1, 150, 0, 0], [2.0, 180, 0, 0]],
                "chest": [[0.0, 0, 0, 0], [0.7, -70, 0, 0], [0.9, 60, 0, 0], [1.1, 170, 0, 0], [2.0, 180, 0, 0]]
            });
            if !look.is_null() {
                p["look"] = look;
            }
            p
        };
        let run = |look: Value| {
            let mut s = session();
            steady(&mut s);
            let r = s.execute_rpc("compose_motion", &json!({ "plan": plan(look) })).unwrap();
            (r, s)
        };
        let gaze = |r: &Value| r["intent"]["checks"].as_array().unwrap().iter().find(|c| c["about"] == "시선").unwrap().clone();
        let (blind, _) = run(Value::Null);
        assert_eq!(gaze(&blind)["verdict"], "없음", "{}", blind["intent"]);
        assert!(blind["report"]["strike"]["time"].is_number() && blind["report"]["strike"]["planned"] == 1.0, "{}", blind["report"]);

        // The same swing with the head sent to the enemy over the near shoulder, then round with the body.
        let (seen, mut s) = run(json!([[0.0, 0, 0], [0.45, "target"], [0.7, "target"], [0.95, "target"], [1.3, "target"], [2.0, 180, 0]]));
        assert_ne!(gaze(&seen)["verdict"], "없음", "{}", seen["intent"]);
        let off = |r: &Value| r["intent"]["numbers"]["head_off_target_at_hit"].as_f64().unwrap();
        assert!(off(&seen) + 40.0 < off(&blind), "{} {}", off(&seen), off(&blind));

        // The beats go on the timeline as markers, and a second run moves them instead of doubling them.
        let beats = seen["intent"]["beats"].clone();
        s.execute_rpc("add_marker", &json!({ "markers": beats })).unwrap();
        s.execute_rpc("add_marker", &json!({ "markers": beats })).unwrap();
        s.execute_rpc("add_marker", &json!({ "time": 0.8, "name": "손목 이상함" })).unwrap();
        let listed = s.execute_rpc("list_markers", &json!({})).unwrap();
        let names: Vec<&str> = listed["markers"].as_array().unwrap().iter().map(|m| m["name"].as_str().unwrap()).collect();
        assert_eq!(names.len(), beats.as_array().unwrap().len() + 1, "{names:?}");
        assert!(names.contains(&"손목 이상함") && names.contains(&"타격(맞는 순간)"));

        // Without an enemy in the plan there is nothing for a look to be keyed at.
        let mut s = session();
        steady(&mut s);
        let err = s.execute_rpc("compose_motion", &json!({ "plan": { "duration": 1.0, "look": [[0.5, "target"]] } })).unwrap_err();
        assert!(err.contains("target"), "{err}");
        // A search given no hits takes the plan's own.
        let hit = crate::refine::hit_from_plan(&plan(Value::Null)).unwrap().unwrap();
        assert!((hit.from - 0.9).abs() < 1e-6 && (hit.until - 1.1).abs() < 1e-6 && hit.angles == [180.0] && hit.distances == [1.2]);
        assert!(crate::refine::hit_from_plan(&json!({ "duration": 1.0 })).unwrap().is_none());
    }

    #[test]
    fn a_plan_held_to_body_limits_turns_the_hips_with_the_chest() {
        // The chest wound 130 degrees on hips that stay, and the body thrown forward and back in a blink.
        let plan = |on: bool| {
            json!({
                "name": "wind", "duration": 2.0, "life": 0.0, "body_limits": on,
                "chest": [[0.0, 0, 0, 0], [0.8, 130, 0, 0], [1.2, 130, 0, 0], [2.0, 0, 0, 0]],
                "pelvis": [[0.0, 0, 0, 0], [0.85, 0, 0, 0], [1.0, 0, 0, 0.7], [1.15, 0, 0, 0], [2.0, 0, 0, 0]]
            })
        };
        let run = |on: bool| {
            let mut s = session();
            steady(&mut s);
            let r = s.execute_rpc("compose_motion", &json!({ "plan": plan(on) })).unwrap();
            let check = s.execute_rpc("check_body_limits", &json!({})).unwrap();
            let skel = s.model.as_ref().unwrap().skeleton.clone();
            let w = skel.compute_world_matrices(&s.current_stack().unwrap().evaluate(&skel, 1.0));
            let at = |b: &str| w[skel.find_bone_by_name(b).unwrap()].w_axis.truncate();
            (r, check, at("upperarm_l") - at("upperarm_r"), at("ball_l"))
        };
        let waist = |check: &Value| check["findings"].as_array().unwrap().iter().any(|f| f["kind"] == "range" && f["joint"] == "허리");
        let (free, free_check, free_chest, free_foot) = run(false);
        let (held, held_check, held_chest, held_foot) = run(true);
        assert!(free["report"]["body"].is_null() && waist(&free_check), "{free_check}");
        assert!(!waist(&held_check), "{held_check}");
        // Only the jump is taken out: what is left is still several times what a person pushes off with.
        let drive = |check: &Value| check["body_drive_g"].as_f64().unwrap();
        assert!(drive(&free_check) > 1.3 * drive(&held_check) && drive(&held_check) > 2.0, "{} {}", drive(&free_check), drive(&held_check));
        assert_eq!(held["report"]["body"]["sideways_drive_g"], held_check["body_drive_g"]);
        // The chest still faces where the plan sent it, and the feet stay where they stood.
        assert!(free_chest.angle_between(held_chest).to_degrees() < 5.0, "{free_chest} {held_chest}");
        assert!((free_foot - held_foot).length() < 0.02, "{free_foot} {held_foot}");
        let mut s = session();
        steady(&mut s);
        assert!(s.execute_rpc("compose_motion", &json!({ "plan": { "duration": 1.0, "body_limits": { "spin": {} } } })).is_err());
    }

    /// Where the staff points at `t`, in the world.
    fn shaft(s: &mut AnimSession, t: f64) -> Vec3 {
        let c = s.execute_rpc("sample_bone_curve", &json!({ "bone": "hand_r", "start_time": t, "end_time": t })).unwrap();
        let p = |k: &str| Vec3::from_array(std::array::from_fn(|i| c["prop"][k][0][i].as_f64().unwrap() as f32));
        (p("tip") - p("butt")).normalize()
    }

    #[test]
    fn a_rear_attack_ends_facing_the_rear_and_a_heavy_weapon_drags() {
        let mut s = session();
        steady(&mut s);
        let swing = |heft: f32| {
            json!({
                "name": "rear", "duration": 2.0, "life": 0.0, "overlap": 0.0, "heft": heft, "root_motion": true,
                "end": { "turn": 180, "move": [0.0, 0.0] },
                "steps": [
                    { "foot": "left", "lift": 0.3, "plant": 0.7, "to": "end" },
                    { "foot": "right", "lift": 0.8, "plant": 1.2, "to": "end" }
                ],
                "hips": [[0.0, "start"], [0.4, 0, 0, 0], [1.0, 180, 0, 0], [2.0, "end"]],
                "chest": [[0.0, "start"], [0.4, 0, 0, 0], [0.9, 180, 0, 0], [2.0, "end"]],
                "hand": [[0.0, "start"], [0.4, 0.4, -0.1, 0.2], [0.9, 0.4, -0.1, 0.2], [2.0, "end"]],
                "weapon": [[0.0, "start"], [0.4, 60, 0], [0.9, 60, 0], [2.0, "end"]]
            })
        };
        s.execute_rpc("compose_motion", &json!({ "plan": swing(0.0) })).unwrap();
        let light = shaft(&mut s, 0.6);
        s.execute_rpc("compose_motion", &json!({ "plan": swing(1.5) })).unwrap();
        let heavy = shaft(&mut s, 0.6);
        // Turning right goes from +Z to -X; seen from above the heavy one is still behind.
        assert!(light.cross(heavy).y > 0.1, "{light} {heavy}");

        let skel = s.model.as_ref().unwrap().skeleton.clone();
        let at = |t: f64, b: &str| {
            let w = skel.compute_world_matrices(&s.current_stack().unwrap().evaluate(&skel, t));
            w[skel.find_bone_by_name(b).unwrap()].w_axis.truncate()
        };
        let side = |t: f64| (at(t, "upperarm_l") - at(t, "upperarm_r")).normalize();
        assert!(side(0.0).dot(side(2.0)) < -0.99, "{} {}", side(0.0), side(2.0));
        // The same stance, turned round: the way to each foot is mirrored through the pelvis.
        for f in ["ball_l", "ball_r"] {
            let (a, b) = (at(0.0, f) - at(0.0, "pelvis"), at(2.0, f) - at(2.0, "pelvis"));
            assert!((a * Vec3::new(-1.0, 1.0, -1.0) - b).length() < 0.02, "{f}: {a} {b}");
        }
    }

    #[test]
    fn aiming_from_the_front_ignores_the_chest() {
        let mut s = session();
        steady(&mut s);
        let plan = |aim: &str, az: f32| {
            json!({
                "name": "aim", "duration": 1.6, "life": 0.0, "heft": 0.0, "aim": aim,
                "chest": [[0.0, "start"], [0.5, 60, 0, 0], [1.1, 60, 0, 0], [1.6, "start"]],
                "hand": [[0.0, "start"], [0.5, 0.3, -0.3, 0.3], [1.1, 0.3, -0.3, 0.3], [1.6, "start"]],
                "weapon": [[0.0, "start"], [0.5, az, 0], [1.1, az, 0], [1.6, "start"]]
            })
        };
        s.execute_rpc("compose_motion", &json!({ "plan": plan("front", 0.0) })).unwrap();
        assert!(shaft(&mut s, 0.9).dot(Vec3::Z) > 0.99, "{}", shaft(&mut s, 0.9));
        s.execute_rpc("compose_motion", &json!({ "plan": plan("chest", 0.0) })).unwrap();
        assert!(shaft(&mut s, 0.9).dot(Vec3::Z) < 0.7, "{}", shaft(&mut s, 0.9));
        assert!(s.execute_rpc("compose_motion", &json!({ "plan": plan("nose", 0.0) })).is_err());
    }

    #[test]
    fn the_wrist_gives_only_so_far_and_the_report_says_so() {
        let mut s = session();
        steady(&mut s);
        let skel = s.model.as_ref().unwrap().skeleton.clone();
        let fore = |s: &AnimSession, t: f64| {
            let w = skel.compute_world_matrices(&s.current_stack().unwrap().evaluate(&skel, t));
            let p = |b: &str| w[skel.find_bone_by_name(b).unwrap()].w_axis.truncate();
            (p("hand_r") - p("lowerarm_r")).normalize()
        };
        let grip = shaft(&mut s, 0.0).angle_between(fore(&s, 0.0));
        let mut warned = false;
        // Three square directions: the fist cannot reach them all.
        for (az, el) in [(0, 0), (90, 0), (0, 90)] {
            let plan = json!({
                "name": "aim", "duration": 1.0, "life": 0.0, "heft": 0.0, "aim": "front",
                "weapon": [[0.0, "start"], [0.5, az, el], [1.0, "start"]]
            });
            let r = s.execute_rpc("compose_motion", &json!({ "plan": plan })).unwrap();
            let off = (shaft(&mut s, 0.5).angle_between(fore(&s, 0.5)) - grip).abs().to_degrees();
            assert!(off < 31.0, "{az} {el}: {off}");
            warned |= r["report"]["warnings"].as_array().unwrap().iter().any(|w| w.as_str().unwrap().contains("버티는"));
        }
        assert!(warned);
    }

    #[test]
    fn a_weapon_passing_through_a_leg_is_reported() {
        let mut s = session();
        steady(&mut s);
        let skel = s.model.as_ref().unwrap().skeleton.clone();
        let world = skel.compute_world_matrices(&s.working_pose);
        let (thigh, calf) = (skel.find_bone_by_name("thigh_l").unwrap(), skel.find_bone_by_name("calf_l").unwrap());
        let (a, b) = (world[thigh].w_axis.truncate(), world[calf].w_axis.truncate());
        let vertices = (0..60)
            .map(|i| {
                let turn = i as f32 * 0.9;
                let at = a.lerp(b, i as f32 / 59.0) + Vec3::new(turn.cos(), 0.0, turn.sin()) * 0.09;
                let bind = (skel.bones[thigh].inverse_bind.inverse() * world[thigh].inverse()).transform_point3(at);
                crate::mesh::SkinnedVertex {
                    position: bind.to_array(),
                    normal: [0.0; 3],
                    uv: [0.0; 2],
                    joints: [thigh as u32, 0, 0, 0],
                    weights: [1.0, 0.0, 0.0, 0.0],
                }
            })
            .collect();
        s.model.as_mut().unwrap().primitives.push(crate::mesh::MeshPrimitive { name: "leg".into(), vertices, indices: vec![], material_index: None });
        let mut warnings = |up: f32, az: f32, el: f32| {
            let plan = json!({
                "name": "cut", "duration": 1.6, "life": 0.0, "heft": 0.0, "aim": "front",
                "hand": [[0.0, "start"], [0.5, 0.25, up, 0.05], [1.1, 0.25, up, 0.05], [1.6, "start"]],
                "weapon": [[0.0, "start"], [0.5, az, el], [1.1, az, el], [1.6, "start"]]
            });
            s.execute_rpc("compose_motion", &json!({ "plan": plan })).unwrap()["report"]["warnings"].to_string()
        };
        assert!(warnings(-0.48, -95.0, -30.0).contains("왼다리"), "{}", warnings(-0.48, -95.0, -30.0));
        assert!(!warnings(-0.48, 0.0, 20.0).contains("왼다리"), "{}", warnings(-0.48, 0.0, 20.0));
    }

    #[test]
    fn refining_lowers_the_cost_and_keeps_the_plan_shape() {
        let mut s = session();
        steady(&mut s);
        let plan = json!({
            "name": "jab", "duration": 1.8,
            "steps": [
                { "foot": "left", "lift": 0.2, "plant": 0.45, "to": [0.0, 0.2] },
                { "foot": "right", "lift": 0.6, "plant": 0.85, "to": [0.0, 0.3] }
            ],
            "chest": [[0.0, 0, 0, 0], [0.55, 45, -4, 0], [0.8, -40, 25, 0], [1.8, 0, 0, 0]],
            "hand": [[0.0, "start"], [0.55, 0.3, -0.2, 0.1], [0.8, 0.0, -0.1, 0.4], [1.8, "start"]],
            "weapon": [[0.0, "start"], [0.55, -45, 0], [0.8, 40, 0], [1.8, "start"]]
        });
        let r = s
            .execute_rpc(
                "refine_motion",
                &json!({ "plan": plan, "seconds": 1.0, "hits": [{ "from": 0.65, "until": 0.85, "distances": [1.2, 1.6] }] }),
            )
            .unwrap();
        assert!(r["cost"].as_f64().unwrap() < r["cost_before"].as_f64().unwrap(), "{r}");
        assert_eq!(r["plan"]["steps"][1]["to"], plan["steps"][1]["to"], "the end stance is fixed");
        assert_eq!(r["plan"]["chest"].as_array().unwrap().len(), 4);
        assert_eq!(r["hit_coverage"].as_array().unwrap().len(), 1);
        // The plan it returns is the clip it made.
        let again = s.execute_rpc("compose_motion", &json!({ "base_clip": 0, "plan": r["plan"] })).unwrap();
        assert_eq!(again["report"]["warnings"], r["report"]["warnings"]);
    }

    #[test]
    fn a_plan_with_a_typo_is_refused() {
        let mut s = session();
        let e = s.execute_rpc("compose_motion", &json!({ "plan": { "duration": 1.0, "hip": [] } })).unwrap_err();
        assert!(e.contains("hip"), "{e}");
        assert!(s
            .execute_rpc("compose_motion", &json!({ "plan": { "duration": 1.0, "hips": [[0.5, 1.0]] } }))
            .is_err());
    }

    #[test]
    fn pin_with_lock_rotation_keeps_the_foot_facing_while_the_body_turns() {
        let mut s = session();
        // Undo the walk so only the turn moves the foot.
        s.stacks[0].base.tracks.clear();
        s.sync_working_pose();
        for (t, yaw) in [(0.0, 0.0), (1.0, 40.0)] {
            s.execute_rpc("set_bone_pose", &json!({ "bone": "pelvis", "time": t, "rotate_by_deg": [0.0, yaw, 0.0], "space": "world" }))
                .unwrap();
        }
        s.execute_rpc(
            "pin_bone_range",
            &json!({ "bone": "foot_l", "start_time": 0.0, "end_time": 1.0, "blend_time": 0.0, "lock_rotation": true }),
        )
        .unwrap();
        let skel = &s.model.as_ref().unwrap().skeleton;
        let at = |t: f64| {
            let w = skel.compute_world_matrices(&s.stacks[0].evaluate(skel, t))[18];
            (w.w_axis.truncate(), w.to_scale_rotation_translation().1)
        };
        let (p0, r0) = at(0.0);
        let (p1, r1) = at(1.0);
        assert!((p0 - p1).length() < 0.01, "{p0} {p1}");
        assert!(r0.angle_between(r1).to_degrees() < 0.5);
    }

    #[test]
    fn builtin_prop_attaches_and_detaches() {
        let mut s = session();
        s.execute_rpc("attach_prop", &json!({ "bone": "hand_r", "builtin": "staff" })).unwrap();
        assert_eq!(s.props[0].socket_bone, 15);
        assert_eq!(s.to_project().unwrap().props[0].socket_bone, 15);
        assert!(s.execute_rpc("attach_prop", &json!({ "bone": "hand_r", "builtin": "axe" })).is_err());
        s.execute_rpc("detach_prop", &json!({})).unwrap();
        assert!(s.props.is_empty());
    }

    #[test]
    fn several_props_hang_together_and_the_right_hand_holds_the_weapon() {
        let mut s = session();
        let left = s.resolve_bone(&json!("hand_l")).unwrap();
        s.execute_rpc("attach_prop", &json!({ "bone": "hand_l", "builtin": "shield" })).unwrap();
        s.execute_rpc("attach_prop", &json!({ "bone": "pelvis", "builtin": "gun" })).unwrap();
        s.execute_rpc("attach_prop", &json!({ "bone": "hand_r", "builtin": "sword" })).unwrap();
        assert_eq!(s.props.iter().map(|p| p.socket_bone).collect::<Vec<_>>(), [left, 2, 15]);
        assert_eq!(s.weapon_ends().unwrap().unwrap().0, 15);

        // Again with another offset: moved, not doubled.
        let r = s
            .execute_rpc("attach_prop", &json!({ "bone": "hand_l", "builtin": "shield", "offset_translation": [0.0, 0.0, 0.1] }))
            .unwrap();
        assert_eq!((r["index"].as_u64(), s.props.len()), (Some(0), 3));
        assert_eq!(s.props[0].local_offset.translation.z, 0.1);
        assert_eq!(s.execute_rpc("get_scene_info", &json!({})).unwrap()["props"][2]["bone"], "hand_r");

        // Each hand aims what it holds itself.
        let aim = json!({ "end_bone": "hand_l", "target_world": [0.3, 1.2, 0.3], "aim_prop_dir": [0.0, 1.0, 0.0] });
        s.execute_rpc("solve_ik", &aim).unwrap();

        assert!(s.execute_rpc("detach_prop", &json!({ "index": 3 })).is_err());
        s.execute_rpc("detach_prop", &json!({ "index": 1 })).unwrap();
        assert_eq!(s.props.iter().map(|p| p.socket_bone).collect::<Vec<_>>(), [left, 15]);
        s.execute_rpc("detach_prop", &json!({})).unwrap();
        assert!(s.props.is_empty());
    }
}
