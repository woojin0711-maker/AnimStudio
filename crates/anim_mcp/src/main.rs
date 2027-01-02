#![recursion_limit = "512"]
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::PathBuf;
use std::process::Command;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use anim_core::session::contract::{Contract, Failure, REQUEST};
use anim_core::session::{is_room_tool, room_name, stand_only_with_tracks, ClipMerge, RoomStore, RoomView, MAIN_ROOM};
use anim_core::{save_project, AnimSession, RpcRequest, RpcResponse};
use serde_json::{json, Value};

fn rpc_port() -> u16 {
    std::env::var("ANIMSTUDIO_RPC_PORT")
        .ok()
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(18745)
}

/// What happened when the request was offered to a running AnimStudio window.
enum GuiForward {
    /// Nothing listens on the port: work headless.
    NotRunning,
    Replied(RpcResponse),
    /// A window opened while work was going on without one. The request was not sent.
    Appeared,
    /// The app took the request but gave no answer. Running it headless as well would act on an
    /// empty session (or export twice), so this is reported instead.
    Failed(String),
}

fn try_forward_to_gui(mut req: RpcRequest, working_without: bool) -> GuiForward {
    // Port 1 is the headless test sentinel. Another test process may
    // already be listening there. The forwarding test uses its own port.
    #[cfg(test)]
    if rpc_port() == 1 {
        return GuiForward::NotRunning;
    }
    let Ok(addr) = format!("127.0.0.1:{}", rpc_port()).parse::<SocketAddr>() else {
        return GuiForward::NotRunning;
    };
    // Windows takes the whole timeout to report a closed port, which dominated headless work.
    // A "not running" answer is trusted for a second, so a freshly opened window is still found.
    static LAST_MISS: Mutex<Option<(u16, Instant)>> = Mutex::new(None);
    let port = rpc_port();
    let mut last_miss = LAST_MISS.lock().unwrap_or_else(|e| e.into_inner());
    if last_miss.is_some_and(|(p, t)| p == port && t.elapsed() < Duration::from_secs(1)) {
        return GuiForward::NotRunning;
    }
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(120)) else {
        *last_miss = Some((port, Instant::now()));
        return GuiForward::NotRunning;
    };
    *last_miss = None;
    drop(last_miss);
    if working_without {
        return GuiForward::Appeared;
    }
    // An export of many clips can take long, and the window finishes it whether or not anyone waits.
    let patience = if req.method.starts_with("export_") || matches!(req.method.as_str(), "batch_export" | "run_production_checks") { 600 }
        else if matches!(req.method.as_str(), "validate_motion" | "finalize_motion" | "make_gait" | "compose_motion" | "refine_motion") { 120 }
        else { 30 };
    req.patience_ms = Some(patience * 1000);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(patience)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    let failed = |why: &str| {
        GuiForward::Failed(format!(
            "AnimStudio 창이 요청에 응답하지 않았습니다({why}). 이미 반영됐을 수 있으니 get_scene_info로 확인한 뒤 다시 보내세요."
        ))
    };
    let Ok(payload) = serde_json::to_string(&req) else {
        return failed("요청 직렬화 실패");
    };
    if writeln!(stream, "{payload}").and_then(|_| stream.flush()).is_err() {
        return failed("전송 실패");
    }

    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    match reader.read_line(&mut line) {
        Ok(0) => failed("앱이 연결을 닫음"),
        Ok(_) => match serde_json::from_str::<RpcResponse>(line.trim()) {
            Ok(resp) => GuiForward::Replied(resp),
            Err(_) => failed("응답 해석 실패"),
        },
        Err(_) => failed(&format!("{patience}초 안에 응답 없음")),
    }
}

fn capture_headless(session: &AnimSession, params: &Value) -> Result<Value, String> {
    let clip = anim_core::overlay::capture_clip(params, session.active_stack, &session.stacks)?;
    let stack = clip.and_then(|i| session.stacks.get(i));
    let overlay = session.capture_overlay(params)?;
    let focus = (!params["focus"].is_null()).then(|| session.resolve_bone(&params["focus"])).transpose()?;
    let mut proj = session.to_project()?;
    proj.active_stack = clip;
    // The temporary project is written to %TEMP%, where a relative model path would not resolve.
    if let Ok(abs) = std::path::absolute(&proj.model_path) {
        proj.model_path = abs.display().to_string();
    }
    let out_path = params["path"]
        .as_str()
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("animstudio_mcp_capture.png"));
    let gif = out_path.extension().is_some_and(|e| e.eq_ignore_ascii_case("gif"));
    let times = anim_core::overlay::capture_times(params, gif, stack, session.play_time)?;

    let tmp_proj = std::env::temp_dir().join(format!(
        "animstudio_mcp_{}.animproj.json",
        std::process::id()
    ));
    save_project(&tmp_proj, &proj).map_err(|e| e.to_string())?;

    // Releases ship the app as AnimStudio.exe; local builds name it anim_app.exe.
    let exe = std::env::current_exe()
        .ok()
        .and_then(|p| {
            let dir = p.parent()?.to_path_buf();
            ["AnimStudio.exe", "anim_app.exe"]
                .iter()
                .map(|n| dir.join(n))
                .find(|p| p.exists())
        })
        .unwrap_or_else(|| PathBuf::from("anim_app.exe"));

    let mut cmd = Command::new(&exe);
    cmd.arg("--project")
        .arg(&tmp_proj)
        .arg("--time")
        .arg(format!("{:.6}", times[0]))
        .arg("--snapshot")
        .arg(&out_path);
    if times.len() > 1 {
        let list: Vec<String> = times.iter().map(|t| format!("{t:.6}")).collect();
        cmd.arg("--times").arg(list.join(","));
    }
    if let Some(v) = params["view"].as_str() {
        cmd.arg("--view").arg(v);
    }
    if params["fixed_view"].as_bool().unwrap_or(false) {
        cmd.arg("--fixed-view");
    }
    if params["bones"].as_bool().unwrap_or(true) {
        cmd.arg("--bones");
    }
    if params["silhouette"].as_bool().unwrap_or(false) {
        cmd.arg("--silhouette");
    }
    if let Some(yaw) = params["yaw"].as_f64() {
        cmd.arg("--yaw").arg(format!("{yaw}"));
    }
    if let Some(pitch) = params["pitch"].as_f64() {
        cmd.arg("--pitch").arg(format!("{pitch}"));
    }
    if let (Some(w), Some(h)) = (params["width"].as_u64(), params["height"].as_u64()) {
        cmd.arg("--size").arg(format!("{w}x{h}"));
    }
    if let Some(focus) = focus {
        cmd.arg("--focus").arg(focus.to_string());
        if let Some(r) = params["focus_radius"].as_f64() {
            cmd.arg("--focus-radius").arg(format!("{r}"));
        }
    }
    let tmp_overlay = std::env::temp_dir().join(format!("animstudio_mcp_{}.overlay.json", std::process::id()));
    if !overlay.is_empty() {
        std::fs::write(&tmp_overlay, serde_json::to_vec(&overlay).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
        cmd.arg("--overlay").arg(&tmp_overlay);
    }

    let output = cmd.output();
    let _ = std::fs::remove_file(&tmp_proj);
    let _ = std::fs::remove_file(&tmp_overlay);
    let output = output.map_err(|e| format!("anim_app 스냅샷 실행 실패({}): {e}", exe.display()))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("스냅샷 캡처 실패: {stderr}"));
    }
    if gif {
        // The times of a moving picture are many and say nothing the count does not.
        return Ok(json!({ "path": out_path.display().to_string(), "frames": times.len(), "from": times.first(), "to": times.last() }));
    }
    Ok(json!({ "path": out_path.display().to_string(), "times": times, "legend": overlay.legend }))
}

use anim_core::tools::{check_args,with_scene,completion_rejected,tool_definitions};

/// What a client that knows nothing of the program needs before its first call.
const INSTRUCTIONS: &str = "AnimStudio는 게임 캐릭터 애니메이션을 만들고 고치는 프로그램입니다. 좌표는 m, Y가 위, 시간은 초입니다.\n\
제작 전 animation_guide {\"topic\": \"intent\"}를 읽고 정책 13의 31축 317값을 list_motion_styles로 조회하세요. preview_motion_style로 3계층(segments의 body_mask, windows·contacts, 타격 시점)과 59/60 센서의 목표·관측창을 확인하세요. 필수 검사(local_required)가 미확인이면 내보내지 마세요. load_model 뒤 새 기준 클립(new_clip)에 submit_production_intent로 제작 의도를 먼저 제출하세요(스타일도 함께 잠깁니다). make_gait/compose_motion/refine_motion 뒤 motion_validation과 validate_motion을 확인하세요. 조건을 낮추지 말고 애니메이션을 고친 뒤 finalize_motion이 finalized일 때만 완성입니다. 점수만 보고 통과시키지 마세요.\n\
내보내기 전에 run_production_checks를 실행하세요. 의도가 없거나, 검사를 통과하지 못했거나, 통과한 뒤 바뀐 클립은 어떤 형식으로도 내보낼 수 없고 건너뛰는 옵션도 없습니다. 실패하면 알려 준 원인을 고쳐 다시 만드세요.\n\
순서: load_model → load_anim(같은 뼈 이름) 또는 retarget_anim(다른 뼈 이름) → animation_guide(공격은 topic attack, 새 체형과 무기 시안은 combat, 일반은 general, 상체는 upper_body, 시안 비교와 손의 호는 review, 동작 품질 자동 보정 15도구와 W00 평가·복구표는 quality) → pose_upper_body로 자세 설정 → analyze_upper_body로 진단 → 필요 시 polish_upper_body와 motion_quality/전용 품질 도구(preview→apply)로 비파괴 보정 → evaluate_motion_quality·capture_viewport로 확인 → run_production_checks → export_fbx 또는 export_glb(clips로 시킨 클립만).\n\
아끼는 법: 앞의 답이 필요 없는 호출은 batch로 묶고, get_scene_info는 두 번째부터 bones:false, 그림은 times로 한 장에, sample_bone_curve는 include와 step으로 필요한 만큼만 받으세요. 시안은 base_clip을 고정하고 plan.name을 달리하세요. review_motion으로 같은 구간을 비교한 뒤 capture_times를 capture_viewport의 times로 넘기고 clip 번호만 바꿔 의도한 움직임인지 확인하세요.\n\
내보내기 답의 clips로 파일에 시킨 클립만 들었는지 확인하고 끝내세요.\n\
같은 창이나 서버를 함께 쓰면 모든 호출에 scene 이름을 넣어 작업실을 나누세요. batch는 바깥에 한 번만 넣습니다.";

/// Numbers to four decimals: a tenth of a millimetre. The digits beyond are noise from 32-bit floats,
/// and made up more than half of what an AI had to read. Quaternions keep six: at four, the angle
/// between two equal ones comes out as much as 2 degrees.
fn round_numbers(v: &mut Value) {
    round_to(v, 1e4);
}

fn round_to(v: &mut Value, unit: f64) {
    // Keep exact advisory times and contributions, including inside a batch.
    if v.get("schema").and_then(Value::as_str) == Some("manifold-advisory/1")
        || v.get("format").and_then(Value::as_str) == Some("AnimNotifyDraft_v1") { return; }
    match v {
        Value::Array(a) => a.iter_mut().for_each(|x| round_to(x, unit)),
        Value::Object(o) => {
            // These seconds and sample rates are inputs to the next call, including
            // in nested batch results. Rounding 2/60 to 0.0333 invalidates a window.
            // Do not exempt every "_s" suffix: speed_m_s and speed_deg_s are rates.
            let boundary = o.contains_key("advisory_s") || o.contains_key("required_s");
            for (key, value) in o {
                let seconds = matches!(key.as_str(),
                    "start_s" | "end_s" | "time_s" | "event_s" | "cancel_s" | "duration_s"
                    | "cycle_s" | "boundary_margin_s" | "hitstop_s" | "source_fps"
                    | "advisory_s" | "required_s" | "minimum_segment_s" | "minimum_window_s"
                    | "protected_margin_s" | "end_pose_s" | "peak_time" | "fast_seconds"
                    | "first_s" | "contact_s" | "intended_s" | "peak_s" | "peak_time_s"
                    | "response_s" | "response_delay_s" | "outside_s" | "fast_s"
                    | "positive_s" | "negative_s"
                ) || (boundary && key == "t");
                let window = matches!(key.as_str(), "hit_window" | "grip_window" | "required_window")
                    && value.as_array().is_some_and(|a| a.iter().all(Value::is_number));
                if !(seconds && value.is_number() || window) {
                    round_to(value, if key.contains("quat") { 1e6 } else { unit });
                }
            }
        }
        Value::Number(n) if n.is_f64() => {
            if let Some(x) = n.as_f64() {
                *v = json!((x * unit).round() / unit + 0.0);
            }
        }
        _ => {}
    }
}

/// Where work done before any scene was named is kept.
const UNNAMED: &str = "default";

// Raw validation must never see the scene field that the server strips before dispatch.
// The chat catalog (anim_core::tools::tools) has a different scene policy for room tools.
fn raw_tools() -> &'static Value {
    static RAW: OnceLock<Value> = OnceLock::new();
    RAW.get_or_init(tool_definitions)
}

fn raw_definition(name: &str) -> Option<&'static Value> {
    static INDEX: OnceLock<HashMap<&str, &Value>> = OnceLock::new();
    INDEX.get_or_init(|| {
        raw_tools().as_array().unwrap().iter()
            .map(|tool| (tool["name"].as_str().unwrap(), tool))
            .collect()
    }).get(name).copied()
}

fn listed_tools(contract: bool) -> &'static Value {
    static PUBLIC: OnceLock<Value> = OnceLock::new();
    static CONTRACT: OnceLock<Value> = OnceLock::new();
    if contract {
        CONTRACT.get_or_init(|| {
            Value::Array(raw_tools().as_array().unwrap().iter()
                .filter(|tool| !forbidden(tool["name"].as_str().unwrap()))
                .cloned()
                .collect())
        })
    } else {
        PUBLIC.get_or_init(|| with_scene(raw_tools().clone()))
    }
}

fn forbidden(name: &str) -> bool {
    name.starts_with("export_") || matches!(name,
        "submit_production_intent" | "lock_motion_style" | "lock_slash" | "batch_export"
        | "new_clip" | "rename_clip" | "delete_clip" | "duplicate_clip" | "trim_clip"
        | "save_anim_preset" | "save_mesh_preset"
        | "stitch_clips" | "apply_anim_preset" | "retime_segments" | "copy_range"
        | "load_model" | "open_project" | "create_room" | "merge_room_clips" | "close_room"
        | "attach_prop" | "detach_prop" | "set_prop_transform" | "set_joint_limit" | "set_main_joint"
        | "add_marker" | "load_anim" | "retarget_anim")
}

/// The server's side of one client's work.
#[derive(Default)]
struct Server {
    contract: Option<Contract>,
    session: AnimSession,
    /// The scene `session` holds, once a worker has named one.
    scene: Option<String>,
    /// The other workers' scenes, by name.
    parked: HashMap<String, AnimSession>,
    next_rpc_id: u64,
    /// Whether the last call ran in a window; `None` before the first.
    in_window: Option<bool>,
}

impl RoomStore for Server {
    fn active_name(&self) -> &str {
        self.scene.as_deref().unwrap_or(MAIN_ROOM)
    }

    fn names(&self) -> Vec<&str> {
        std::iter::once(self.active_name())
            .chain(self.parked.keys().map(String::as_str))
            .collect()
    }

    fn view(&self, name: &str) -> Option<RoomView<'_>> {
        let s = self.room(name)?;
        Some(RoomView {
            model: s.model.as_ref(),
            stacks: s.stacks.iter().collect(),
            play_time: s.play_time,
        })
    }

    fn create(&mut self, name: &str, source: Option<&str>, clips: bool) {
        let mut room = AnimSession { room_name: name.to_owned(), ..Default::default() };
        if let Some(src) = source.and_then(|n| self.room(n)) {
            room.model = src.model.clone();
            room.model_path = src.model_path.clone();
            room.project_version = src.project_version;
            room.project_extra_fields = src.project_extra_fields.clone();
            room.project_lost_unknown_fields = src.project_lost_unknown_fields.clone();
            room.project_lost_unknown_source = src.project_lost_unknown_source.clone();
            room.pose_library = src.pose_library.clone();
            room.colliders = src.colliders.clone();
            room.props = src.props.clone();
            room.bone_edits = src.bone_edits.clone();
            room.main_joint_overrides = src.main_joint_overrides.clone();
            room.joint_limits = src.joint_limits.clone();
            room.anatomical_joint_limits = src.anatomical_joint_limits.clone();
            room.ik_limits = src.ik_limits;
            if clips {
                room.stacks = src.stacks.clone();
                room.active_stack = src.active_stack;
                room.play_time = src.play_time;
                room.working_pose = src.working_pose.clone();
            } else {
                room.stacks = stand_only_with_tracks(
                    &src.stacks, src.model.is_some(),
                    room.props.iter_mut().map(|p| &mut p.tracks),
                );
                room.active_stack = (!room.stacks.is_empty()).then_some(0);
                room.sync_working_pose();
            }
        }
        self.parked.insert(name.to_owned(), room);
    }

    fn close(&mut self, name: &str) {
        if self.active_name() == name {
            self.session = self.parked.remove(MAIN_ROOM).expect("main is always present");
            self.session.room_name = MAIN_ROOM.to_owned();
            self.scene = Some(MAIN_ROOM.into());
        } else {
            self.parked.remove(name);
        }
    }

    fn merge(&mut self, target: &str, change: ClipMerge) {
        let dst = if target == self.active_name() {
            &mut self.session
        } else {
            self.parked.get_mut(target).unwrap()
        };
        dst.merge_room(change);
    }
}


impl Server {
    fn room(&self, name: &str) -> Option<&AnimSession> {
        if name == self.active_name() { Some(&self.session) } else { self.parked.get(name) }
    }

    fn enter_scene(&mut self, asked: Option<&str>) -> Result<(), String> {
        let Some(to) = asked else {
            // A call without a name would land in whichever scene the last worker used.
            return if self.scene.is_none() {
                Ok(())
            } else {
                Err(format!(
                    "이 서버는 여러 작업자가 scene으로 장면을 나눠 쓰고 있습니다. 모든 호출에 자기 scene 이름을 넣으세요(batch는 바깥에 한 번). 예: \"scene\":\"hound\". scene 없이 하던 작업은 \"scene\":\"{UNNAMED}\"에 그대로 있습니다."
                ))
            };
        };
        let to = room_name(to)?.to_owned();
        if self.active_name() != to {
            let from = self.active_name().to_owned();
            let mut mine = self.parked.remove(&to).unwrap_or_default();
            mine.room_name = to.clone();
            self.parked.insert(from, std::mem::replace(&mut self.session, mine));
        }
        self.session.room_name = to.clone();
        self.scene = Some(to);
        Ok(())
    }

    /// A window and this process do not share state. Keep every populated room
    /// independently, even when the last worker selected an empty scene.
    fn preserve_headless_rooms(&mut self) -> String {
        let active = self.active_name().to_owned();
        let rooms = std::iter::once((active, &mut self.session))
            .chain(self.parked.iter_mut().map(|(name, room)| (name.clone(), room)));
        let mut notes = vec![
            "AnimStudio 창이 열려 이 명령은 실행하지 않았습니다. 저장된 작업실은 해당 scene에서 open_project로 여세요."
                .to_owned(),
        ];
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        for (i, (name, room)) in rooms.enumerate() {
            if room.model.is_none() {
                continue;
            }
            // Never build a filesystem path from a caller-supplied room name.
            let path = std::env::temp_dir().join(format!(
                "animstudio_mcp_kept_{}_{stamp}_{i}.animproj.json",
                std::process::id()
            ));
            let saved = room.to_project().and_then(|mut project| {
                project.model_path = std::path::absolute(&project.model_path)
                    .map_err(|e| e.to_string())?
                    .display()
                    .to_string();
                save_project(&path, &project).map_err(|e| e.to_string())
            });
            match saved {
                Ok(()) => {
                    notes.push(format!("[{name}] {}", path.display()));
                    *room = AnimSession::default();
                }
                Err(e) => {
                    // Keep the unsaved session available and retry before forwarding.
                    self.in_window = Some(false);
                    notes.push(format!("[{name}] 저장 실패, 서버 메모리에 유지했습니다: {e}"));
                }
            }
        }
        notes.join("\n")
    }

    /// Runs one tool in the window if one is open, else here.
    fn call_tool(&mut self, name: &str, args: &Value, scene: Option<&str>) -> Result<Value, String> {
        if self.contract.is_some() && forbidden(name) {
            return Err(format!("계약 모드에서 사용할 수 없는 도구입니다({name}). {REQUEST}."));
        }
        let tool = raw_definition(name).ok_or_else(|| format!("없는 도구입니다: {name}"))?;
        check_args(&tool["inputSchema"], args).map_err(|e| format!("{name}: {e}"))?;
        match name {
            "animation_guide" => return Ok(anim_core::tools::guide(args)),
            "batch" => return self.batch(args, scene),
            _ => {}
        }
        let args = anim_core::tools::normalize_for_tool(name, args);
        if let Some(contract) = &self.contract {
            if scene.is_some() { return Err("계약 모드에는 장면이 하나뿐입니다. scene을 빼세요.".into()); }
            if name == "capture_viewport" { return capture_headless(&self.session, &args); }
            if name == "list_rooms" { return self.room_tool(name, &args); }
            let mut value = self.session.edit_contract(name, &args)?;
            if matches!(name, "get_production_status" | "get_scene_info") {
                if let (Some(o), Some(meta)) = (value.as_object_mut(), contract.metadata.as_object()) {
                    o.extend(meta.clone());
                }
            }
            return Ok(value);
        }
        self.next_rpc_id += 1;
        let req = RpcRequest { patience_ms: None, scene: scene.map(str::to_owned), id: self.next_rpc_id, method: name.to_string(), params: args.clone() };
        let was = self.in_window;
        let working_without = was == Some(false)
            && (self.session.model.is_some() || self.parked.values().any(|s| s.model.is_some()));
        let forwarded = try_forward_to_gui(req, working_without);
        self.in_window = Some(!matches!(forwarded, GuiForward::NotRunning));
        match forwarded {
            GuiForward::Replied(r) if r.ok => Ok(r.result),
            GuiForward::Replied(r) => Err(r.error.unwrap_or_else(|| "GUI RPC 오류".to_string())),
            GuiForward::Failed(e) => Err(e),
            // The two sides know nothing of each other's work, so a switch is told instead of made quietly.
            GuiForward::Appeared => Err(self.preserve_headless_rooms()),
            GuiForward::NotRunning if was == Some(true) => Err(
                "AnimStudio 창이 닫혀서 이제부터 명령은 창 없이 실행됩니다. 이 명령은 실행하지 않았습니다. 창에서 하던 작업은 여기 없으니, 저장해 둔 프로젝트를 open_project로 열거나 load_model부터 다시 하세요.".to_string(),
            ),
            GuiForward::NotRunning if is_room_tool(name) => self.room_tool(name, &args),
            GuiForward::NotRunning => {
                self.enter_scene(scene)?;
                if name == "capture_viewport" { capture_headless(&self.session, &args) }
                else { self.session.execute_rpc(name, &args) }
            }
        }
    }

    fn batch(&mut self, args: &Value, scene: Option<&str>) -> Result<Value, String> {
        let calls = args["calls"].as_array().cloned().unwrap_or_default();
        let quiet = args["quiet"] == true;
        let mut results = Vec::new();
        // Exported files wait beside their places until every call is through, so a batch never leaves half a set.
        let mut staged = anim_core::io::staged::Staged::default();
        for (i, c) in calls.iter().enumerate() {
            let name = c["name"].as_str().unwrap_or("");
            let mut given = match c.get("arguments") {
                None => json!({}),
                Some(Value::Null) if anim_core::tools::is_motion_quality_tool(name) => Value::Null,
                Some(Value::Null) => json!({}),
                Some(v) => v.clone(),
            };
            if self.contract.is_some() && forbidden(name) {
                return Err(format!("{}번째 호출({name})은 계약 모드에서 사용할 수 없습니다. {REQUEST}.", i + 1));
            }
            if let Some(key) = anim_core::session::export_target(name, &given) {
                let place = staged.place(given[key].as_str().unwrap_or_default())
                    .map_err(|e| format!("{}번째 호출({name})의 저장 자리를 준비하지 못했습니다. 파일은 하나도 만들지 않았습니다: {e}", i + 1))?;
                given[key] = json!(place);
            }
            let done = if name == "batch" { Err("batch 안에 batch는 넣을 수 없습니다.".to_string()) } else { self.call_tool(name, &given, scene) };
            let done = match done {
                Ok(mut r) if completion_rejected(name, &r) => {
                    // A quiet batch must not discard a failed completion or run later edits.
                    round_numbers(&mut r);
                    Err(r.to_string())
                }
                other => other,
            };
            match done {
                Ok(mut r) if !quiet || i + 1 == calls.len() => {
                    staged.restore(&mut r);
                    results.push(json!({ "name": name, "result": r }));
                }
                Ok(_) => {}
                Err(e) => {
                    let mut before = json!(results);
                    round_numbers(&mut before);
                    return Err(format!("{}번째 호출({name})에서 멈췄습니다. 앞의 {i}개는 실행됐지만 내보내기는 하나도 파일로 남기지 않았습니다. {e}\n앞의 결과: {before}", i + 1));
                }
            }
        }
        staged.commit().map_err(|e| format!("호출은 모두 끝났지만 파일을 제자리에 놓지 못해 내보내기를 모두 되돌렸습니다: {e}"))?;
        Ok(json!({ "ran": calls.len(), "results": results }))
    }

    fn handle(&mut self, msg: &Value) -> Option<Value> {
        // Notifications without `id` do not expect a JSON-RPC response
        let id = msg.get("id").cloned()?;
        let params = &msg["params"];
        let result = match msg["method"].as_str().unwrap_or("") {
            "initialize" => json!({
                "protocolVersion": "2024-11-05",
                "capabilities": { "tools": {} },
                "serverInfo": { "name": "animstudio-mcp", "version": env!("CARGO_PKG_VERSION") },
                "instructions": if self.contract.is_some() {
                    "계약 모드입니다. get_scene_info에서 고정된 클립을 확인하고 select_clip으로 고르세요. 키를 편집하고 run_production_checks로 확인한 뒤 save_project로 저장하세요. 출고는 지휘자가 --verify로 진행합니다. 계약 변경을 지휘자(기획자)에게 요청하세요."
                } else { INSTRUCTIONS }
            }),
            "ping" => json!({}),
            "tools/list" => {
                // Build the owned response once, without copying the catalog into an intermediate result.
                return Some(json!({
                    "jsonrpc":"2.0", "id":id, "result":{"tools":listed_tools(self.contract.is_some())}
                }));
            }
            "tools/call" => {
                let name = params["name"].as_str().unwrap_or("");
                let args = match params.get("arguments") {
                    None => json!({}),
                    Some(Value::Null) if anim_core::tools::is_motion_quality_tool(name) => Value::Null,
                    Some(Value::Null) => json!({}),
                    Some(v) => v.clone(),
                };
                self.answer(name, args)
            }
            other => {
                return Some(json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": { "code": -32601, "message": format!("Method not found: {other}") }
                }))
            }
        };
        Some(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
    }

    /// A tool call's answer as MCP content.
    fn answer(&mut self, name: &str, mut args: Value) -> Value {
        let scene = match args.as_object_mut().and_then(|o| o.remove("scene")) {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) if !s.trim().is_empty() => Some(s),
            _ => return json!({ "content": [{ "type": "text", "text": "scene은 비어 있지 않은 글자여야 합니다." }], "isError": true }),
        };
        // Without a path the picture itself is the answer, which saves the client opening a file.
        let inline = (name == "capture_viewport" && args.is_object() && args["path"].is_null())
            .then(|| std::env::temp_dir().join(format!("animstudio_mcp_view_{}.png", std::process::id())));
        if let Some(p) = &inline {
            args["path"] = json!(p.display().to_string());
        }
        let mut done = self.call_tool(name, &args, scene.as_deref());
        let mut picture = None;
        if let (Some(p), true) = (&inline, done.is_ok()) {
            match std::fs::read(p) {
                Ok(png) => picture = Some(json!({ "type": "image", "mimeType": "image/png", "data": base64(&png) })),
                Err(e) => done = Err(format!("찍은 그림을 읽지 못했습니다: {e}")),
            }
            if let Some(o) = done.as_mut().ok().and_then(Value::as_object_mut) {
                o.remove("path");
            }
            let _ = std::fs::remove_file(p);
        }
        let failed = done.as_ref().map_or(true, |v| completion_rejected(name, v));
        let text = match done {
            Ok(Value::String(s)) | Err(s) => s,
            Ok(mut val) => {
                round_numbers(&mut val);
                val.to_string()
            }
        };
        let content: Vec<Value> = std::iter::once(json!({ "type": "text", "text": text })).chain(picture).collect();
        json!({ "content": content, "isError": failed })
    }
}

fn base64(bytes: &[u8]) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for c in bytes.chunks(3) {
        let at = |i: usize| u32::from(*c.get(i).unwrap_or(&0));
        let n = at(0) << 16 | at(1) << 8 | at(2);
        for i in 0..4 {
            out.push(if i <= c.len() { ABC[(n >> (18 - 6 * i)) as usize & 63] as char } else { '=' });
        }
    }
    out
}

fn start(server: &mut Server, args: Vec<String>) -> Result<Option<Value>, Failure> {
    let fail = |code, message: &str| (code, json!({"status":"error","code":code,"error":message}));
    let mut flags = HashMap::new();
    let mut iter = args.iter().map(String::as_str);
    while let Some(k) = iter.next() {
        if !matches!(k, "--verify" | "--contract" | "--contract-sha256" | "--project" | "--out" | "--clip") || flags.contains_key(k) {
            return Err(fail(2, &format!("알 수 없거나 중복된 옵션: {k}")));
        }
        let v = if k == "--verify" { "" } else {
            iter.next().filter(|v| !v.is_empty() && !v.starts_with("--"))
                .ok_or_else(||fail(if k == "--contract-sha256" {3} else {2}, &format!("{k} 값 누락")))?
        };
        flags.insert(k, v);
    }
    let get = |k: &str| flags.get(k).copied();
    let path = get("--contract").ok_or_else(||fail(2, "--contract가 필요합니다."))?;
    let verify = get("--verify").is_some();
    let project = get("--project").map(std::path::Path::new);
    let out = get("--out").map(std::path::Path::new);
    let expected = get("--contract-sha256");
    let preflight = verify && project.is_none() && out.is_none() && get("--clip").is_none();
    if !preflight && expected.is_none() { return Err(fail(3, "--contract-sha256이 필요합니다.")); }
    if !preflight && verify && project.is_none() { return Err(fail(6, "--project가 필요합니다.")); }
    if (!preflight && verify && out.is_none()) || (!verify && (out.is_some() || get("--clip").is_some())) {
        return Err(fail(2, "출고에는 --verify --project 파일 --out 폴더 [--clip 이름]을 함께 쓰세요."));
    }
    let schema = &raw_definition("attach_prop").unwrap()["inputSchema"];
    let mut contract = Contract::load(path.as_ref(), expected, project, get("--clip"), |args| {
        check_args(schema, args)?;
        if args.as_object().unwrap().keys().any(|k| schema["properties"].get(k).is_none()) || !args["builtin"].is_null() {
            return Err("해시가 있는 파일 소품의 attach_prop 인자만 허용합니다.".into());
        }
        Ok(())
    })?;
    if preflight {
        contract.metadata["status"] = json!("passed");
        return Ok(Some(contract.metadata));
    }
    if let Some(out) = out { return contract.verify(out).map(Some); }
    server.session = std::mem::take(&mut contract.session);
    server.contract = Some(contract);
    Ok(None)
}

mod chat_bridge;
fn main() {
    let flags:Vec<_>=std::env::args_os().skip(1).collect();
    if flags.iter().any(|v|v=="--chat-bridge"){
        if flags.len()!=1 {std::process::exit(2)}
        if chat_bridge::run().is_err(){eprintln!("AnimStudio chat connection closed");std::process::exit(1)}
        return;
    }
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    let mut server = Server::default();
    let args: Vec<_> = std::env::args().skip(1).collect();
    if !args.is_empty() {
        match start(&mut server, args) {
            Ok(None) => {}
            Ok(Some(result)) => { println!("{result}"); return; }
            Err((code, result)) => {
                println!("{result}");
                std::process::exit(code);
            }
        }
    }

    for line in stdin.lock().lines() {
        let Ok(line) = line else {
            break;
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Ok(msg) = serde_json::from_str::<Value>(trimmed) {
            if let Some(resp) = server.handle(&msg) {
                if let Ok(s) = serde_json::to_string(&resp) {
                    let _ = writeln!(out, "{s}");
                    let _ = out.flush();
                }
            }
        } else {
            // JSON-RPC: unreadable input still gets an answer, or the client waits forever.
            let resp = json!({
                "jsonrpc": "2.0",
                "id": null,
                "error": { "code": -32700, "message": "Parse error" }
            });
            let _ = writeln!(out, "{resp}");
            let _ = out.flush();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    // Recorded from the unmodified 24cc216 catalog, risk table, chat policy and forbidden().
    #[test]
    fn mcp_catalog_matches_24cc216() {
        use anim_core::tools::{definition, risk, tools, RISKS};

        let fixture = include_str!("../tests/fixtures/catalog_24cc216.jsonl");
        let raw = tool_definitions();
        let raw = raw.as_array().unwrap();
        let mut server = Server::default();
        let request = json!({"jsonrpc":"2.0","id":1,"method":"tools/list"});
        let response = server.handle(&request).unwrap();
        let listed = response["result"]["tools"].as_array().unwrap();
        let mut names = std::collections::HashSet::new();
        for count in [fixture.lines().count(), raw.len(), RISKS.len(), tools().len(), listed.len()] {
            assert_eq!(count, 145);
        }
        for (i, line) in fixture.lines().enumerate() {
            let row: Value = serde_json::from_str(line).unwrap();
            let tool = &row["tool"];
            let name = tool["name"].as_str().unwrap();
            assert!(names.insert(name.to_owned()), "{name}");
            assert_eq!(&raw[i], tool, "{name}");
            assert_eq!(raw_definition(name), Some(tool), "{name}");
            assert_eq!(format!("{:?}", risk(name).unwrap()), row["risk"], "{name}");
            assert_eq!(forbidden(name), row["forbidden"].as_bool().unwrap(), "{name}");
            assert_eq!(!is_room_tool(name), row["chat_scene"].as_bool().unwrap(), "{name}");

            let mut chat = tool.clone();
            if row["chat_scene"] == true {
                chat["inputSchema"]["properties"]["scene"] = json!({
                    "type":"string", "description":"기존 작업실 이름. 생략하면 현재 작업실에서 실행합니다."
                });
            }
            assert_eq!(tools()[i], chat, "{name}");
            assert_eq!(definition(name), Some(&chat), "{name}");

            let mut public = tool.clone();
            public["inputSchema"]["properties"]["scene"] = json!({
                "type":"string", "description":"여러 작업자가 이 서버를 함께 쓸 때 자기 장면의 이름. 이름마다 모델·클립이 따로 있습니다. 쓰기 시작하면 모든 호출에 같은 이름을 넣으세요. 창이 열려 있으면 해당 이름의 작업실(Room)에서 격리 실행됩니다."
            });
            assert_eq!(listed[i], public, "{name}");
        }
    }

    #[test]
    fn chat_scene_and_camera_normalization_stay_separate_from_raw_validation() {
        use anim_core::tools::{chat_args, normalize_for_tool};

        let args = json!({"scene":"other"});
        assert_eq!(chat_args("get_scene_info", args.clone()).unwrap(), args);
        assert!(chat_args("list_rooms", args.clone()).is_err());
        let raw = raw_definition("get_scene_info").unwrap();
        assert!(check_args(&raw["inputSchema"], &args).is_err());
        let mut server = Server::default();
        assert!(server.call_tool("get_scene_info", &args, None).unwrap_err().contains("scene"));
        let angles = json!({"yaw_deg":90, "pitch_deg":100});
        assert_eq!(normalize_for_tool("apply_chain_curve", &angles), angles);
        let camera = normalize_for_tool("capture_viewport", &angles);
        assert_eq!(camera["yaw"], std::f64::consts::FRAC_PI_2);
        assert_eq!(camera["pitch"], 1.55);
    }

    static TEST_RPC_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn numbers_are_shortened_and_pictures_encoded() {
        let mut v = json!({ "a": [0.30000001192092896, -0.00001, 3], "b": { "c": 1.0 }, "world_rotation_quat": [[0.12345678]] });
        round_numbers(&mut v);
        assert_eq!(v.to_string(), r#"{"a":[0.3,0.0,3],"b":{"c":1.0},"world_rotation_quat":[[0.123457]]}"#);
        assert_eq!(["", "f", "fo", "foo", "foob"].map(|s| base64(s.as_bytes())), ["", "Zg==", "Zm8=", "Zm9v", "Zm9vYg=="]);
    }

    #[test]
    fn policy13_times_survive_nested_results_without_changing_other_rounding() {
        let time = 0.713456789;
        let mut fields = json!({
            "start_s": time, "end_s": 2.0/60.0, "time_s": time, "event_s": time, "cancel_s": time,
            "duration_s": time, "cycle_s": time, "boundary_margin_s": time, "hitstop_s": time,
            "source_fps": 59.94005994, "grip_window": [time, 1.0], "hit_window": [0., time],
            "required_window": [0., time], "peak_time":time, "fast_seconds":time,
            "timeline": {"boundaries":[{"t":time, "advisory_s":time, "required_s":time}],
                "minimum_segment_s":time, "minimum_window_s":2.0/60.0, "protected_margin_s":time, "end_pose_s":time}
        });
        let exact = fields.clone();
        fields["target"] = json!({"position":[time], "angle":time, "score":time,
            "speed_m_s":time, "speed_deg_s":time, "t":time, "quat":[time]});
        let mut v = json!({"results":[{"result":{"intent":{"motion_style":{"request":fields}}}}]});
        round_numbers(&mut v);
        let req = &mut v["results"][0]["result"]["intent"]["motion_style"]["request"];
        let target = req.as_object_mut().unwrap().remove("target").unwrap();
        assert_eq!(*req, exact);
        assert_eq!(target, json!({"position":[0.7135], "angle":0.7135, "score":0.7135,
            "speed_m_s":0.7135, "speed_deg_s":0.7135, "t":0.7135, "quat":[0.713457]}));
    }

    #[test]
    fn policy13_failed_batch_keeps_replayable_earlier_results() {
        let _guard = TEST_RPC_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        std::env::set_var("ANIMSTUDIO_RPC_PORT", "1");
        let mut server = Server::default();
        let span = 2.0 / 60.0;
        let r = server.answer("batch", json!({"calls":[
            {"name":"preview_motion_style","arguments":{
                "preset":"knight","action":"idle","source_fps":60,"duration_s":2.0,
                "windows":[{"kind":"parry","start_s":0.0,"end_s":span}]}},
            {"name":"preview_motion_style","arguments":{"action":"invalid"}}
        ]}));
        assert_eq!(r["isError"], true);
        let text = r["content"][0]["text"].as_str().unwrap();
        let (_, partial) = text.rsplit_once("앞의 결과: ").unwrap();
        let earlier: Value = serde_json::from_str(partial).unwrap();
        let request = &earlier[0]["result"]["request"];
        assert_eq!(request["windows"][0]["end_s"], span, "{text}");
        assert_eq!(server.answer("preview_motion_style", request.clone())["isError"], false);
    }

    #[test]
    fn style_tools_work_before_a_model_and_batch_stops_before_edits() {
        let _guard = TEST_RPC_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        std::env::set_var("ANIMSTUDIO_RPC_PORT","1");
        let mut server=Server::default();
        let req=json!({"preset":"noble","action":"walk"});
        assert_eq!(server.answer("list_motion_styles",json!({}))["isError"],false);
        assert_eq!(server.answer("preview_motion_style",req.clone())["isError"],false);
        server.session.stacks.push(anim_core::LayerStack::from_base(anim_core::Clip::new_empty("style",1.,60.)));
        server.session.active_stack=Some(0);
        let v=server.answer("batch",json!({"quiet":true,"calls":[{"name":"finalize_motion"},{"name":"lock_motion_style","arguments":req}]}));
        assert_eq!(v["isError"],true);
        assert!(server.session.stacks[0].motion_style.is_none());
        assert_eq!(server.answer("lock_motion_style",req)["isError"],false);
        assert_eq!(server.answer("finalize_motion",json!({}))["isError"],true);
    }

    #[test]
    fn batch_stops_on_rejected_slash_even_in_quiet_mode() {
        let _guard = TEST_RPC_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        std::env::set_var("ANIMSTUDIO_RPC_PORT", "1");
        for quiet in [true, false] {
            let mut server = Server::default();
            server.session.stacks.push(anim_core::LayerStack::from_base(anim_core::Clip::new_empty("slash", 1.0, 60.0)));
            server.session.active_stack = Some(0);
            let r = server.answer("batch", json!({"quiet":quiet, "calls":[
                {"name":"validate_slash"},
                {"name":"finalize_slash"},
                {"name":"lock_slash","arguments":{"target":{"distance":1.5}}}
            ]}));
            assert_eq!(r["isError"], true);
            let text = r["content"][0]["text"].as_str().unwrap();
            assert!(text.contains("2번째 호출(finalize_slash)") && text.contains("unverified"), "{text}");
            assert!(server.session.stacks[0].slash_intent.is_none());
        }
        assert!(completion_rejected("finalize_slash", &json!({"status":"blocked"})));
        assert!(!completion_rejected("finalize_slash", &json!({"status":"finalized"})));
    }

    #[test]
    fn slash_tools_reject_an_unverified_completion() {
        let _guard = TEST_RPC_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        std::env::set_var("ANIMSTUDIO_RPC_PORT", "1");
        let mut server = Server::default();
        server.session.stacks.push(anim_core::LayerStack::from_base(anim_core::Clip::new_empty("slash", 1.0, 60.0)));
        server.session.active_stack = Some(0);
        let mut call = |name: &str, args: Value| {
            server.handle(&json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":args}})).unwrap()["result"].clone()
        };
        let locked = call("lock_slash",json!({"target":{"distance":1.5}}));
        assert_eq!(locked["isError"],false,"{locked}");
        let checked = call("validate_slash",json!({}));
        assert_eq!(checked["isError"],false,"{checked}");
        let blocked = call("finalize_slash",json!({}));
        assert_eq!(blocked["isError"],true);
        assert!(blocked["content"][0]["text"].as_str().unwrap().contains("unverified"));
    }

    #[test]
    fn scenes_keep_two_workers_apart() {
        let _guard = TEST_RPC_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        std::env::set_var("ANIMSTUDIO_RPC_PORT", "1");
        let mut server = Server::default();
        let mut call = |name: &str, args: Value| {
            let r = server.handle(&json!({ "jsonrpc": "2.0", "id": 9, "method": "tools/call", "params": { "name": name, "arguments": args } })).unwrap();
            (r["result"]["isError"] == false, r["result"]["content"][0]["text"].as_str().unwrap().to_string())
        };
        // Work begun without a name stays reachable as "default" once names are in use.
        assert!(call("set_time", json!({ "time": 0.25 })).0);
        assert!(call("set_time", json!({ "time": 1.5, "scene": "a" })).0);
        assert!(call("batch", json!({ "scene": "b", "calls": [{ "name": "set_time", "arguments": { "time": 2.5 } }] })).0);
        for (scene, time) in [("a", 1.5), ("b", 2.5), (UNNAMED, 0.25)] {
            let (ok, text) = call("get_scene_info", json!({ "scene": scene, "bones": false }));
            let info: Value = serde_json::from_str(&text).unwrap();
            assert!(ok && info["play_time"] == json!(time), "{scene}: {text}");
        }
        let (ok, text) = call("get_scene_info", json!({}));
        assert!(!ok && text.contains("scene"), "{text}");
        assert!(call("animation_guide", json!({})).0);
        assert!(!call("set_time", json!({ "time": 1, "scene": "" })).0);
        // The name goes on the batch, not inside it.
        assert!(!call("batch", json!({ "scene": "a", "calls": [{ "name": "set_time", "arguments": { "time": 1, "scene": "b" } }] })).0);
        let listed = with_scene(tool_definitions());
        assert!(listed.as_array().unwrap().iter().all(|t| t["inputSchema"]["type"] == "object" && t["inputSchema"]["properties"]["scene"]["type"] == "string"));
    }

    #[test]
    fn animation_guides_expose_timing_and_production_checks() {
        let mut server = Server::default();
        for (topic, words) in [
            ("attack", &["launch_sync", "plant_sync", "kinetic_chain", "support_balance", "plan_check", "reduce_keys", "isolated_spikes_count", "fix_self_collision", "cut_edge_used", "back_spine", "79f/71f", "8~17%"][..]),
            ("general", &["make_gait", "ik_target", "Additive", "cloth_width_m", "reduce_keys", "141°", "14%", "0.60~0.65"]),
            ("upper_body", &["60~90°", "hand_launch", "offhand", "focus_radius", "grip_edge_side", "cut_edge"]),
            ("intent", &["31축", "body_mask", "local_required", "submit_production_intent", "59/60"]),
            ("combat", &["attack_profile", "preview_attack", "review_attack", "rhythm", "suggested_grip"]),
            ("review", &["hand_arc", "offhand_arc", "review_motion", "compare_clip", "capture_times", "Guardian_Sweep"]),
        ] {
            let guide = server.call_tool("animation_guide", &json!({"topic": topic}), None).unwrap();
            let text = guide.as_str().unwrap();
            for word in words {
                assert!(text.contains(word), "{topic}: {word}");
            }
            assert!(!text.contains("## 기준표 다시 만들기"));
            assert!(!text.contains("0~5프레임 뒤"));
        }
    }

    #[test]
    fn mcp_jsonrpc_workflow_headless() {
        let _guard = TEST_RPC_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        // Never reach a real AnimStudio window: it would load the test model over the user's work.
        std::env::set_var("ANIMSTUDIO_RPC_PORT", "1");
        let mut server = Server::default();

        let init = server.handle(&json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {} }))
        .unwrap();
        assert_eq!(init["result"]["serverInfo"]["name"], "animstudio-mcp");
        assert_eq!(init["result"]["serverInfo"]["version"], env!("CARGO_PKG_VERSION"));

        let tools = server.handle(&json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }))
        .unwrap();
        assert!(tools["result"]["tools"].as_array().unwrap().len() >= 20);

        // The guide is answered here, with no model loaded and no app running.
        let guide = server.handle(&json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": { "name": "animation_guide", "arguments": {} } }))
        .unwrap();
        assert!(guide["result"]["content"][0]["text"].as_str().unwrap().contains("review_intent"));

        assert!(init["result"]["instructions"].as_str().unwrap().contains("batch"));

        // A misspelt argument, a wrong shape and an unknown choice are refused instead of ignored.
        let mut call = |name: &str, args: Value| {
            let r = server.handle(&json!({ "jsonrpc": "2.0", "id": 9, "method": "tools/call", "params": { "name": name, "arguments": args } })).unwrap();
            (r["result"]["isError"] == false, r["result"]["content"][0]["text"].as_str().unwrap().to_string())
        };
        for (name, args, says) in [
            ("set_time", json!({ "tme": 1 }), "time"),
            ("set_time", json!({ "time": 1, "sec": 1 }), "sec"),
            ("set_bone_pose", json!({ "bone": "head", "rotate_by_deg": [1, 2] }), "3개"),
            ("export_fbx", json!({ "path": "x.fbx", "preset": "godot" }), "unity"),
            ("select_clip", json!({ "index": -1 }), "integer"),
            ("batch", json!({ "calls": [{ "name": "set_time", "arguments": { "time": 0.5 } }, { "name": "nope" }] }), "2번째"),
        ] {
            let (ok, text) = call(name, args);
            assert!(!ok && text.contains(says), "{name}: {text}");
        }
        assert!(call("animation_guide", json!({ "topic": "general" })).1.contains("retarget_anim"));
        assert!(call("animation_guide", json!({"topic":"upper_body"})).1.contains("pose_upper_body"));
        for topic in ["attack", "general"] {
            let guide = call("animation_guide", json!({ "topic": topic })).1;
            for word in ["fit_speed_bezier", "set_key_tangent", "bone_offsets", "blend_frames", "analyze_dynamics", "subframe_spikes", "one_way_snaps", "select_layer", "wrist_roll_warnings", "euler_flip_warnings", "twist_order_warnings"] {
                assert!(guide.contains(word), "{topic} guide does not tell about {word}");
            }
        }
        let two = json!({ "quiet": true, "calls": [{ "name": "set_time", "arguments": { "time": 0.5 } }, { "name": "get_scene_info" }] });
        assert!(call("batch", two).1.contains("\"ran\":2"));

        let glb = Path::new(r"D:\3dmaking\outputs\heavenly_demon_motion\HeavenlyDemon_motions.glb");
        if glb.exists() {
            check_layer_ik_undo(&mut server, glb);
        }
    }

    #[test]
    fn synthetic_glb_layer_ik_undo_headless() {
        let _guard = TEST_RPC_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        std::env::set_var("ANIMSTUDIO_RPC_PORT", "1");
        // JSON-only GLB with a shoulder, elbow and hand. No external files or exporter required.
        let mut chunk = serde_json::to_vec(&json!({
            "asset": {"version": "2.0"}, "scene": 0, "scenes": [{"nodes": [0]}],
            "nodes": [
                {"name":"Root", "children":[1]},
                {"name":"upperarm_l", "children":[2], "translation":[0.1,1.4,0.0]},
                {"name":"lowerarm_l", "children":[3], "translation":[0.3,0.0,-0.05]},
                {"name":"hand_l", "translation":[0.25,0.0,0.05]}
            ],
            "skins": [{"joints":[0,1,2,3]}]
        })).unwrap();
        chunk.resize(chunk.len().next_multiple_of(4), b' ');
        let len = chunk.len() as u32;
        let mut bytes = b"glTF".to_vec();
        for word in [2, len + 20, len] {
            bytes.extend(word.to_le_bytes());
        }
        bytes.extend(b"JSON");
        bytes.extend(chunk);
        let path = std::env::temp_dir().join(format!("animstudio-ik-{}.glb", std::process::id()));
        {
            use std::io::Write;
            std::fs::File::create_new(&path).unwrap().write_all(&bytes).unwrap();
        }
        check_layer_ik_undo(&mut Server::default(), &path);
        std::fs::remove_file(path).unwrap();
    }

    fn check_layer_ik_undo(server: &mut Server, glb: &Path) {
        let load_res = server.handle(&json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": { "name": "load_model", "arguments": { "path": glb.to_string_lossy() } }
            }))
        .unwrap();
        assert_eq!(load_res["result"]["isError"], false, "{load_res}");

        let layer_res = server.handle(&json!({
                "jsonrpc": "2.0",
                "id": 4,
                "method": "tools/call",
                "params": { "name": "add_layer", "arguments": { "name": "mcp_fix", "mode": "additive" } }
            }))
        .unwrap();
        assert_eq!(layer_res["result"]["isError"], false, "{layer_res}");
        let index = server.session.active_stack.unwrap();
        let before = server.session.stacks[index].clone();

        let ik_res = server.handle(&json!({
                "jsonrpc": "2.0",
                "id": 5,
                "method": "tools/call",
                "params": {
                    "name": "solve_ik",
                    "arguments": { "end_bone": "hand_l", "target_world": [0.35, 1.35, 0.25] }
                }
            }))
        .unwrap();
        assert_eq!(ik_res["result"]["isError"], false, "{ik_res}");
        assert_ne!(server.session.stacks[index], before);

        let undo_res = server.handle(&json!({
                "jsonrpc": "2.0",
                "id": 6,
                "method": "tools/call",
                "params": { "name": "undo", "arguments": {} }
            }))
        .unwrap();
        assert_eq!(undo_res["result"]["isError"], false, "{undo_res}");
        assert_eq!(server.session.stacks[index], before);
    }

    #[test]
    fn mcp_all_new_v1_tools_end_to_end() {
        let _guard = TEST_RPC_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        std::env::set_var("ANIMSTUDIO_RPC_PORT", "1");
        let mut server = Server::default();

        // Build a synthetic humanoid model with fingers, twist bone, jaw bone, and morph targets.
        use anim_core::{Bone, Clip, LayerStack, MeshPrimitive, Model, MorphTarget, Skeleton, SkinnedVertex, Transform};
        use glam::{Quat, Vec3};

        let bone = |name: &str, parent: Option<usize>, y: f32, x: f32| Bone {
            name: name.to_string(),
            parent,
            rest_local: Transform::new(Vec3::new(x, y, 0.0), Quat::IDENTITY, Vec3::ONE),
            inverse_bind: glam::Mat4::IDENTITY,
        };
        let skel = Skeleton {
            fbx_frames: false,
            bones: vec![
                bone("Hips", None, 1.0, 0.0),            // 0
                bone("Spine", Some(0), 0.2, 0.0),        // 1
                bone("Chest", Some(1), 0.25, 0.0),       // 2
                bone("Head", Some(2), 0.25, 0.0),        // 3
                bone("Jaw", Some(3), -0.05, 0.0),        // 4
                bone("UpperArm_R", Some(2), 0.1, 0.2),   // 5
                bone("Forearm_R", Some(5), 0.0, 0.28),   // 6
                bone("Forearm_Twist_R", Some(6), 0.0, 0.14), // 7
                bone("Hand_R", Some(6), 0.0, 0.26),      // 8
                bone("index_metacarpal_r", Some(8), 0.0, 0.03), // 9
                bone("thumb_01_r", Some(8), -0.02, 0.04), // 10
                bone("UpperLeg_L", Some(0), -0.1, -0.1), // 11
                bone("LowerLeg_L", Some(11), -0.45, 0.0),// 12
                bone("Foot_L", Some(12), -0.45, 0.0),    // 13
                bone("Toe_L", Some(13), 0.0, 0.0),       // 14
                bone("UpperLeg_R", Some(0), -0.1, 0.1),  // 15
                bone("LowerLeg_R", Some(15), -0.45, 0.0),// 16
                bone("Foot_R", Some(16), -0.45, 0.0),    // 17
                bone("index_01_r", Some(9), 0.03, 0.05), // 18
                bone("index_02_r", Some(18), 0.0, 0.03), // 19
                bone("pinky_01_r", Some(8), -0.03, 0.07), // 20
                bone("pinky_02_r", Some(20), 0.0, 0.025), // 21
                bone("thumb_02_r", Some(10), -0.01, 0.03), // 22
            ],
        };

        let verts = vec![
            SkinnedVertex { position: [0.0, 0.0, 0.0], normal: [0.0, 1.0, 0.0], uv: [0.0, 0.0], joints: [0, 0, 0, 0], weights: [1.0, 0.0, 0.0, 0.0] },
            SkinnedVertex { position: [0.2, 0.0, 0.0], normal: [0.0, 1.0, 0.0], uv: [1.0, 0.0], joints: [0, 0, 0, 0], weights: [1.0, 0.0, 0.0, 0.0] },
            SkinnedVertex { position: [0.0, 0.2, 0.0], normal: [0.0, 1.0, 0.0], uv: [0.0, 1.0], joints: [0, 0, 0, 0], weights: [1.0, 0.0, 0.0, 0.0] },
        ];
        let prim = MeshPrimitive {
            name: "Body".to_string(),
            vertices: verts,
            indices: vec![0, 1, 2],
            material_index: None,
            morph_targets: vec![
                MorphTarget { name: "eyeBlinkLeft".to_string(), position_deltas: vec![[0.0, -0.01, 0.0]; 3], normal_deltas: vec![] },
                MorphTarget { name: "jawOpen".to_string(), position_deltas: vec![[0.0, -0.02, 0.0]; 3], normal_deltas: vec![] },
            ],
        };
        let mut clip = Clip::new_empty("v1_test_clip", 1.2, 30.0);
        for (t, ang) in [(0.0, 0.0_f32), (0.6, 0.7_f32), (1.2, 0.0_f32)] {
            clip.set_bone_key(0, t, Transform::new(Vec3::new(0.0, 1.0 + 0.05 * ang, t as f32 * 0.5), Quat::IDENTITY, Vec3::ONE), 1e-4);
            clip.set_bone_key(5, t, Transform { translation: Vec3::new(0.2, 0.1, 0.0), rotation: Quat::from_rotation_z(ang), scale: Vec3::ONE }, 1e-4);
            clip.set_bone_key(6, t, Transform { translation: Vec3::new(0.28, 0.0, 0.0), rotation: Quat::from_rotation_y(ang * 0.8), scale: Vec3::ONE }, 1e-4);
            clip.set_bone_key(8, t, Transform { translation: Vec3::new(0.26, 0.0, 0.0), rotation: Quat::from_rotation_x(ang * 0.9), scale: Vec3::ONE }, 1e-4);
        }
        let model = Model {
            name: "V1Hero".to_string(),
            skeleton: skel.clone(),
            primitives: vec![prim],
            materials: vec![],
            clips: vec![clip.clone()],
            bounds_min: Vec3::new(-0.5, 0.0, -0.5),
            bounds_max: Vec3::new(0.5, 1.8, 0.5),
        };
        server.session.model = Some(model);
        server.session.stacks = vec![LayerStack::from_base(clip)];
        server.session.active_stack = Some(0);
        server.session.working_pose = skel.rest_pose();

        // Verify tool count >= 85
        let list = server.handle(&json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" })).unwrap();
        assert!(list["result"]["tools"].as_array().unwrap().len() >= 85);

        let mut call_ok = |name: &str, args: Value| -> Value {
            let resp = server
                .handle(&json!({
                    "jsonrpc": "2.0",
                    "id": 100,
                    "method": "tools/call",
                    "params": { "name": name, "arguments": args }
                }))
                .unwrap();
            let text = resp["result"]["content"][0]["text"].as_str().unwrap_or("");
            assert_eq!(resp["result"]["isError"], false, "{name} failed: {text}");
            serde_json::from_str(text).unwrap_or_else(|_| json!(text))
        };

        // Exercise upper-body tools through the JSON-RPC schema, including
        // a partial rig with one arm and no clavicle.
        let pose = call_ok("pose_upper_body", json!({"time":0.25,"spine":{"turn_deg":12},"head":{"stabilize":1}}));
        assert!(!pose["changed_bones"].as_array().unwrap().is_empty());
        assert!(call_ok("analyze_upper_body", json!({"time":0.25}))["upper_body_score"].is_number());
        call_ok("undo", json!({}));
        let polish = call_ok("polish_upper_body", json!({"start_time":0,"end_time":0.25}));
        assert!(polish["after_score"].is_number());
        if polish["layer_index"].is_number() { call_ok("undo", json!({})); }

        // Verify scene info includes morph_targets
        let info = call_ok("get_scene_info", json!({ "bones": false }));
        assert_eq!(info["model"]["morph_targets"].as_array().unwrap().len(), 2);

        // M1: Ease preset, custom Bezier, hitstop, chain offset, push/pull
        assert!(call_ok("set_key_ease", json!({ "bones": ["UpperArm_R"], "preset": "snappy_strike" }))["updated_keys"].as_u64().unwrap() >= 1);
        assert!(call_ok("set_key_ease", json!({ "bones": ["Forearm_R"], "time": 0.0, "bezier": [0.2, 0.9, 0.3, 1.0] }))["updated_keys"].as_u64().unwrap() >= 1);
        assert!(call_ok("offset_chain_keys", json!({ "bones": ["UpperArm_R", "Forearm_R", "Hand_R"], "frames_per_bone": 1.5 }))["shifted_keys"].as_u64().unwrap() >= 1);
        assert!(call_ok("push_pull_pose", json!({ "time": 0.6, "factor": 1.3, "bones": ["UpperArm_R"] }))["keyed_bones"].as_u64().unwrap() >= 1);
        let hs = call_ok("apply_hitstop", json!({ "time": 0.6, "hold_frames": 2, "shake_amplitude": 0.01, "squash_amount": 0.1 }));
        assert!(hs["duration"].as_f64().unwrap() > 1.2);

        // M2: Auto twist bake
        let all = call_ok("bake_auto_twist", json!({}))["written_keys"].as_u64().unwrap();
        assert!(all > 0);
        assert_eq!(call_ok("bake_auto_twist", json!({ "bones": ["Forearm_Twist_R"] }))["written_keys"], all, "the only twist bone here");

        // M3: Live constraints add/list/bake/remove
        call_ok("add_constraint", json!({ "kind": "ik_target", "bone": "Hand_R", "target_world": [0.4, 1.4, 0.2] }));
        call_ok("add_constraint", json!({ "kind": "foot_roll", "bone": "Foot_L", "toe_bone": "Toe_L", "roll_deg": 20.0 }));
        call_ok("add_constraint", json!({ "kind": "aim", "bone": "Head", "target_world": [0.0, 1.7, 2.0] }));
        call_ok("add_constraint", json!({ "kind": "space_switch", "bone": "Hand_R", "parent_bone": "Hips" }));
        assert_eq!(call_ok("list_constraints", json!({}))["constraints"].as_array().unwrap().len(), 4);
        assert!(call_ok("bake_constraints", json!({ "disable_after_bake": true }))["written_keys"].as_u64().unwrap() > 0);
        assert_eq!(call_ok("remove_constraint", json!({ "index": 3 }))["remaining"].as_u64().unwrap(), 3);

        // M5: Morph targets, auto blink, WAV auto lipsync
        call_ok("set_morph", json!({ "time": 0.2, "morph": "jawOpen", "weight": 0.75 }));
        call_ok("set_morph", json!({ "time": 0.5, "weights": { "jawOpen": 0.2, "eyeBlinkLeft": 0.8 } }));
        let morphs = call_ok("list_morphs", json!({ "time": 0.2 }));
        assert!((morphs["weights"]["jawOpen"].as_f64().unwrap() - 0.75).abs() < 0.01);
        assert!(call_ok("auto_blink", json!({ "interval_sec": 1.0 }))["written_keys"].as_u64().unwrap() >= 3);

        // Write a tiny valid 16kHz PCM mono WAV for auto_lipsync test
        let tmp_dir = std::env::temp_dir().join(format!("animstudio_mcp_v1_test_{}", std::process::id()));
        std::fs::create_dir_all(&tmp_dir).unwrap();
        let wav_path = tmp_dir.join("speech.wav");
        {
            let sr = 16000u32;
            let n = 8000usize;
            let data_bytes = (n * 2) as u32;
            let mut wav = Vec::with_capacity(44 + data_bytes as usize);
            wav.extend_from_slice(b"RIFF");
            wav.extend_from_slice(&(36 + data_bytes).to_le_bytes());
            wav.extend_from_slice(b"WAVEfmt ");
            wav.extend_from_slice(&16u32.to_le_bytes());
            wav.extend_from_slice(&1u16.to_le_bytes());
            wav.extend_from_slice(&1u16.to_le_bytes());
            wav.extend_from_slice(&sr.to_le_bytes());
            wav.extend_from_slice(&(sr * 2).to_le_bytes());
            wav.extend_from_slice(&2u16.to_le_bytes());
            wav.extend_from_slice(&16u16.to_le_bytes());
            wav.extend_from_slice(b"data");
            wav.extend_from_slice(&data_bytes.to_le_bytes());
            for i in 0..n {
                let s = ((i as f32 / sr as f32) * 220.0 * std::f32::consts::TAU).sin();
                wav.extend_from_slice(&((s * 20000.0) as i16).to_le_bytes());
            }
            std::fs::write(&wav_path, wav).unwrap();
        }
        assert!(call_ok("auto_lipsync", json!({ "wav_path": wav_path.display().to_string() }))["written_keys"].as_u64().unwrap() > 0);

        // M6: Finger grip & chain curve
        let grip_bones = ["index_metacarpal_r", "index_01_r", "index_02_r", "pinky_01_r", "thumb_01_r"];
        call_ok("set_time", json!({ "time": 0.1 }));
        let before: Vec<Value> = grip_bones.iter().map(|b| call_ok("get_bone_pose", json!({ "bone": b }))["rotation_quat"].clone()).collect();
        let grip = call_ok("apply_finger_grip", json!({ "hand": "right", "preset": "sword", "time": 0.1 }));
        assert!(grip["keyed_bones"].as_u64().unwrap() >= 5, "{grip}");
        let after: Vec<Value> = grip_bones.iter().map(|b| call_ok("get_bone_pose", json!({ "bone": b }))["rotation_quat"].clone()).collect();
        let quat = |v: &Value| -> Vec<f64> { v.as_array().unwrap().iter().map(|x| x.as_f64().unwrap()).collect() };
        let turned = |i: usize| quat(&before[i]).iter().zip(quat(&after[i])).map(|(a, b)| (a - b).abs()).fold(0.0, f64::max) > 1e-3;
        assert!(!turned(0), "the metacarpal must stay: {:?} -> {:?}", before[0], after[0]);
        for (i, bone) in grip_bones.iter().enumerate().skip(1) {
            assert!(turned(i), "{bone} did not curl");
        }

        // Main joints shown by hand: a finger joins, comes back to auto, and is saved with the project.
        let set = call_ok("set_main_joint", json!({ "bones": ["pinky_01_r"], "mode": "main" }));
        assert_eq!(set["changed"], json!(["pinky_01_r"]));
        let read = call_ok("get_main_joints", json!({ "all": true }));
        assert!(read["main_bones"].as_array().unwrap().contains(&json!("pinky_01_r")), "{read}");
        assert!(!read["main_bones"].as_array().unwrap().contains(&json!("index_01_r")), "{read}");
        assert_eq!(read["overrides"]["pinky_01_r"], true);
        call_ok("set_main_joint", json!({ "bone": "pinky_01_r", "mode": "auto" }));
        assert_eq!(call_ok("get_main_joints", json!({}))["overrides"], json!({}));
        call_ok("set_main_joint", json!({ "bone": "Forearm_Twist_R", "mode": "aux" }));
        assert!(call_ok("apply_chain_curve", json!({ "bones": ["Spine", "Chest", "Head"], "pitch_deg": 18.0, "s_curve_deg": 10.0, "time": 0.3 }))["keyed_bones"].as_u64().unwrap() == 3);

        // M7: Range marker & engine notifies JSON
        call_ok("add_marker", json!({ "time": 0.2, "end_time": 0.55, "name": "HitWindow" }));
        let notifies = call_ok("export_notifies", json!({}));
        assert_eq!(notifies["clips"][0]["notifies"][0]["kind"], "NotifyState");

        // M9 & M10: AutoPhysics, Genre Scorer, Style Transfer, Smart In-Between
        assert!(call_ok("bake_auto_physics", json!({ "blend": 0.6, "weapon_mass_kg": 2.5 }))["written_keys"].as_u64().unwrap() > 0);
        for g in ["locomotion", "idle_acting", "hit_reaction", "quadruped"] {
            let rep = call_ok("score_genre", json!({ "genre": g }));
            assert!(rep["total_score"].as_f64().unwrap() >= 0.0);
        }
        assert!(call_ok("apply_style_transfer", json!({ "heavy": 0.7, "exaggeration": 1.2 }))["written_keys"].as_u64().unwrap() > 0);
        assert!(call_ok("smart_inbetween", json!({ "anticipation": 0.15, "overshoot": 0.12 }))["written_keys"].as_u64().unwrap() > 0);

        // M4: BVH, USDA, Batch Export, and BVH roundtrip via retarget_anim(ik_blend)
        let bvh_path = tmp_dir.join("out.bvh");
        let usda_path = tmp_dir.join("out.usda");
        let batch_dir = tmp_dir.join("batch");
        let notifies_path = tmp_dir.join("notifies.json");
        // This clip was thrown together above and states no intent, so none of its exports may leave.
        for (name, args) in [
            ("export_bvh", json!({ "path": bvh_path.display().to_string() })),
            ("export_usda", json!({ "path": usda_path.display().to_string(), "anim_only": true })),
            ("export_notifies", json!({ "path": notifies_path.display().to_string() })),
            ("batch_export", json!({ "out_dir": batch_dir.display().to_string(), "format": "glb", "anim_only": true })),
        ] {
            assert!(tool(&mut server, name, args).unwrap_err().contains("v1_test_clip"), "{name}");
        }
        assert!(!bvh_path.exists() && !usda_path.exists() && !notifies_path.exists() && !batch_dir.exists());

        server.session = production_fixture::made(production_fixture::human(), "Idle", 120, production_fixture::IDLE, production_fixture::idle_form("human", "none"));
        let mut call_ok = |name: &str, args: Value| tool(&mut server, name, args).unwrap_or_else(|e| panic!("{name} failed: {e}"));
        call_ok("run_production_checks", json!({}));
        call_ok("export_bvh", json!({ "path": bvh_path.display().to_string() }));
        call_ok("export_usda", json!({ "path": usda_path.display().to_string(), "anim_only": true }));
        call_ok("export_notifies", json!({ "path": notifies_path.display().to_string() }));
        let batch = call_ok("batch_export", json!({ "out_dir": batch_dir.display().to_string(), "format": "glb", "anim_only": true }));
        assert_eq!(batch["exported_count"].as_u64().unwrap(), 1);
        assert!(bvh_path.exists() && usda_path.exists() && notifies_path.exists());

        // The file really holds the clip that was made after its intent: read back, the head still turns.
        let bones = json!(["head", "spine_02"]);
        let read = |v: &Value| -> Vec<glam::DQuat> { ["head", "spine_02"].iter().flat_map(|b| v["bones"][b]["world_rotation_quat"].as_array().unwrap().iter()
            .map(|q| { let x = |i: usize| q[i].as_f64().unwrap(); glam::DQuat::from_xyzw(x(0), x(1), x(2), x(3)).normalize() })).collect() };
        // `q` and `-q` are one turn; a turn the other way is not.
        let apart = |a: &glam::DQuat, b: &glam::DQuat| (2. * a.dot(*b).abs().min(1.).acos()).to_degrees();
        assert!(apart(&glam::DQuat::from_rotation_x(0.05), &glam::DQuat::from_rotation_x(-0.05)) > 5.);
        let ask = json!({ "bones": bones, "step": 0.5, "include": ["world_rotation_quat"] });
        let sent = read(&call_ok("sample_bone_curve", ask.clone()));
        call_ok("load_anim", json!({ "path": bvh_path.display().to_string() }));
        let back = read(&call_ok("sample_bone_curve", ask));
        // Two bones at 0, 0.5, 1, 1.5 and 2 seconds.
        assert_eq!((sent.len(), back.len()), (10, 10));
        assert!(sent.iter().zip(&back).all(|(a, b)| apart(a, b) < 0.5), "{sent:?} {back:?}");
        assert!(apart(&sent[0], &sent[2]) > 1.);
        // What came back from a file is another clip and has no pass of its own.
        assert!(tool(&mut server, "export_bvh", json!({ "path": bvh_path.display().to_string() })).unwrap_err().contains("제작 의도를 제출하지 않았습니다"));
        let mut call_ok = |name: &str, args: Value| tool(&mut server, name, args).unwrap_or_else(|e| panic!("{name} failed: {e}"));

        // Test retarget_anim with ik_blend from the exported BVH
        let rt = call_ok("retarget_anim", json!({ "path": bvh_path.display().to_string(), "ik_blend": 0.5 }));
        assert_eq!(rt["loaded_clips"].as_u64().unwrap(), 1);

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[path = "../../../anim_core/tests/common/production_fixture.rs"]
    #[allow(dead_code)]
    mod production_fixture;

    /// One tools/call as a client sees it: the parsed answer, or the text of an error.
    fn tool(server: &mut Server, name: &str, args: Value) -> Result<Value, String> {
        let resp = server.handle(&json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":args}})).unwrap();
        let text = resp["result"]["content"][0]["text"].as_str().unwrap_or_default().to_string();
        if resp["result"]["isError"] == false { Ok(serde_json::from_str(&text).unwrap_or(json!(text))) } else { Err(text) }
    }

    #[test]
    fn mcp_exports_only_what_passed_its_production_checks() {
        use production_fixture::*;
        let _guard = TEST_RPC_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        std::env::set_var("ANIMSTUDIO_RPC_PORT", "1");
        let dir = Scratch::new("mcp");
        let mut server = Server { session: session(human(), "Atk_Punch", 90, PUNCH), ..Default::default() };
        let blocked = |server: &mut Server, why: &str| {
            for (name, args, out) in exports(&dir.0) {
                let e = tool(server, name, args.clone()).expect_err(name);
                assert!(e.contains(why), "{name}: {e}");
                // A batch goes through the same gate for each of its calls.
                let batch = tool(server, "batch", json!({"calls":[{"name":name,"arguments":args.clone()}]}));
                assert!(batch.map_or_else(|e| e, |v| v.to_string()).contains("내보내지 않았습니다"), "batch {name}");
                for key in ["force", "skip_checks", "allow_unverified"] {
                    let mut args = args.clone();
                    args[key] = json!(true);
                    assert!(tool(server, name, args).is_err(), "{name} {key}");
                }
                assert!(!out.exists(), "{name}");
            }
            assert!(dir.empty());
        };
        blocked(&mut server, "제작 의도를 제출하지 않았습니다");
        // Schema: the two forms an agent is told to use.
        let mut dodge = punch_form();
        dodge["attack_type"] = json!("none");
        dodge["style"] = json!({"preset":"knight","action":"dodge","rig":"human","weapon":"none"});
        dodge.as_object_mut().unwrap().remove("hits");
        assert!(tool(&mut server, "submit_production_intent", dodge).unwrap_err().contains("Atk_Punch"));
        // The finished punch from above gets no pass for an intent handed in afterwards.
        tool(&mut server, "submit_production_intent", punch_form()).unwrap();
        assert!(tool(&mut server, "run_production_checks", json!({})).unwrap_err().contains("submission"));
        blocked(&mut server, "접수한 뒤로 동작이 바뀌지 않았습니다");
        server.session = session(human(), "Atk_Punch", 90, &[]);
        tool(&mut server, "submit_production_intent", punch_form()).unwrap();
        mark(&mut server.session, 0.47);
        key(&mut server.session, PUNCH);
        blocked(&mut server, "run_production_checks");
        let report = tool(&mut server, "run_production_checks", json!({})).unwrap();
        assert_eq!(report["status"], "passed");
        let good = server.session.stacks[0].clone();
        key(&mut server.session, &[("head", 60, [0., 1., 0.])]);
        blocked(&mut server, "바뀌었습니다");
        // A punch that no longer arrives fails, says so as an error, and stays inside.
        key(&mut server.session, &[("upperarm_r", 30, [20., 0., 0.]), ("upperarm_r", 36, [20., 0., 0.])]);
        assert!(tool(&mut server, "run_production_checks", json!({})).unwrap_err().contains("hit_contact"));
        blocked(&mut server, "hit_contact");
        server.session.stacks[0] = good;
        for (name, args, out) in exports(&dir.0) {
            tool(&mut server, name, args).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert!(out.exists(), "{name}");
        }
    }

    #[test]
    fn the_intent_form_tells_of_every_field_the_gate_reads() {
        use production_fixture::*;
        let tools = json!(tool_definitions());
        let props = |name: &str| tools.as_array().unwrap().iter().find(|t| t["name"] == name).unwrap()["inputSchema"]["properties"].clone();
        let form = props("submit_production_intent");
        for key in ["static_pose", "accessory_only", "additive", "target_bones", "min_turn_deg"] {
            assert!(form[key]["description"].is_string(), "{key}");
        }
        for key in ["simultaneous_both", "other_bone", "other_target"] {
            assert!(form["hits"]["items"]["properties"][key]["description"].is_string(), "{key}");
        }
        assert!(form["style"].to_string().contains("nonhuman"));
        assert_eq!(props("add_marker")["replace"]["type"], "boolean");
        // Two blows of the same name stay two, unless the caller asks to move them.
        let _guard = TEST_RPC_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        std::env::set_var("ANIMSTUDIO_RPC_PORT", "1");
        let mut server = Server { session: session(human(), "Atk_Punch", 90, &[]), ..Default::default() };
        tool(&mut server, "add_marker", json!({"markers":[{"time":0.3,"name":"WeaponTrace"},{"time":0.9,"name":"WeaponTrace"}]})).unwrap();
        assert_eq!(server.session.stacks[0].markers.len(), 2);
        tool(&mut server, "add_marker", json!({"time":0.5,"name":"WeaponTrace","replace":true})).unwrap();
        assert_eq!(server.session.stacks[0].markers.len(), 1);
    }

    #[test]
    fn a_batch_leaves_every_file_or_none() {
        use production_fixture::*;
        let _guard = TEST_RPC_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        std::env::set_var("ANIMSTUDIO_RPC_PORT", "1");
        let dir = Scratch::new("batch");
        let mut server = Server { session: made(human(), "Idle", 120, IDLE, idle_form("human", "none")), ..Default::default() };
        tool(&mut server, "run_production_checks", json!({})).unwrap();
        server.session.stacks.push(session(human(), "Atk_Punch", 90, PUNCH).stacks.remove(0));
        let at = |n: &str| dir.0.join(n);
        std::fs::write(at("a.fbx"), b"delivered").unwrap();
        let untouched = || {
            let left: Vec<_> = std::fs::read_dir(&dir.0).unwrap().map(|e| e.unwrap().file_name()).collect();
            assert_eq!(left, ["a.fbx"]);
            assert_eq!(std::fs::read(at("a.fbx")).unwrap(), b"delivered");
        };
        let run = |server: &mut Server, calls: Value| tool(server, "batch", json!({"calls":calls}));
        let good = [json!({"name":"export_fbx","arguments":{"path":at("a.fbx"),"clips":["Idle"]}}), json!({"name":"batch_export","arguments":{"out_dir":at("all"),"clips":["Idle"],"format":"glb"}})];
        // The clip that fails comes last, after two that are fine. So does a call that has nothing to do with files.
        for last in [json!({"name":"export_glb","arguments":{"path":at("b.glb"),"clips":["Atk_Punch"]}}), json!({"name":"select_clip","arguments":{"index":99}}),
            json!({"name":"export_glb","arguments":{"path":"","clips":["Idle"]}})] {
            let e = run(&mut server, json!([good[0], good[1], last])).unwrap_err();
            assert!(e.contains("하나도"), "{e}");
            untouched();
        }
        // A template that is really a path would write past the hidden folder, where nothing can be taken back.
        for template in [at("a").display().to_string(), "../a".into(), "sub/a".into(), "sub\\a".into(), "C:a".into(), "..".into()] {
            let away = json!({"name":"batch_export","arguments":{"out_dir":at("all"),"clips":["Idle"],"format":"fbx_unreal","template":template}});
            for calls in [json!([away]), json!([away, {"name":"export_glb","arguments":{"path":at("b.glb"),"clips":["Atk_Punch"]}}])] {
                assert!(run(&mut server, calls).unwrap_err().contains("template"), "{template}");
                untouched();
            }
            assert!(tool(&mut server, "batch_export", away["arguments"].clone()).unwrap_err().contains("template"), "{template}");
            untouched();
        }
        // Every call succeeds and the last file cannot take its place.
        std::fs::create_dir(at("c.glb")).unwrap();
        let e = run(&mut server, json!([good[0], good[1], {"name":"export_glb","arguments":{"path":at("c.glb"),"clips":["Idle"]}}])).unwrap_err();
        assert!(e.contains("되돌렸습니다"), "{e}");
        std::fs::remove_dir(at("c.glb")).unwrap();
        untouched();
        let v = run(&mut server, json!([good[0], good[1]])).unwrap();
        assert_eq!(v["results"][0]["result"]["exported"], json!(at("a.fbx")));
        assert_eq!(v["results"][1]["result"]["files"], json!([at("all").join("Hero_Idle.glb")]));
        assert!(std::fs::read(at("a.fbx")).unwrap() != b"delivered" && at("all").join("Hero_Idle.glb").exists());
        assert_eq!(std::fs::read_dir(&dir.0).unwrap().count(), 2);
    }

    /// Drives the sparse-key workflow the way an agent does: a few golden keys, speeds, a planted foot, a check.
    #[test]
    fn mcp_sparse_workflow_roundtrip() {
        use anim_core::{Bone, Clip, LayerStack, Model, Skeleton, Transform};
        use glam::{Quat, Vec3};
        let _guard = TEST_RPC_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        std::env::set_var("ANIMSTUDIO_RPC_PORT", "1");
        let mut server = Server::default();
        let bone = |name: &str, parent: Option<usize>, x: f32, y: f32| Bone {
            name: name.to_string(),
            parent,
            rest_local: Transform::new(Vec3::new(x, y, 0.0), Quat::IDENTITY, Vec3::ONE),
            inverse_bind: glam::Mat4::IDENTITY,
        };
        let mut skel = Skeleton {
            fbx_frames: false,
            bones: vec![
                bone("pelvis", None, 0.0, 1.0),
                bone("spine_01", Some(0), 0.0, 0.2),
                bone("upperarm_l", Some(1), 0.2, 0.3),
                bone("lowerarm_l", Some(2), 0.3, 0.0),
                bone("hand_l", Some(3), 0.3, 0.0),
                bone("thigh_l", Some(0), 0.1, -0.05),
                bone("calf_l", Some(5), 0.0, -0.42),
                bone("foot_l", Some(6), 0.0, -0.42),
            ],
        };
        // Knees bent, so the planted foot stays in reach.
        skel.bones[5].rest_local.rotation = Quat::from_rotation_x(-0.7);
        skel.bones[6].rest_local.rotation = Quat::from_rotation_x(1.4);
        let mut clip = Clip::new_empty("Atk", 1.0, 30.0);
        for (f, z, turn) in [(0.0, 0.0, 0.0), (12.0, -0.05, 0.6), (18.0, 0.2, -1.0), (30.0, 0.1, 0.0)] {
            let t = f / 30.0;
            let at = |b: usize| skel.bones[b].rest_local;
            clip.set_bone_key(0, t, Transform { translation: Vec3::new(0.0, 0.95, z), ..at(0) }, 1e-4);
            clip.set_bone_key(2, t, Transform { rotation: Quat::from_rotation_y(turn), ..at(2) }, 1e-4);
            clip.set_bone_key(3, t, Transform { rotation: Quat::from_rotation_y(turn), ..at(3) }, 1e-4);
        }
        server.session.model = Some(Model {
            name: "Sparse".to_string(),
            skeleton: skel.clone(),
            primitives: vec![],
            materials: vec![],
            clips: vec![],
            bounds_min: Vec3::ZERO,
            bounds_max: Vec3::ONE,
        });
        let mut stand = Clip::new_empty("Stand", 1.0, 30.0);
        stand.set_bone_key(0, 0.0, skel.bones[0].rest_local, 1e-4);
        server.session.stacks = vec![LayerStack::from_base(clip), LayerStack::from_base(stand)];
        server.session.active_stack = Some(0);
        server.session.sync_working_pose();

        let mut call = |name: &str, args: Value| -> Result<Value, String> {
            let resp = server
                .handle(&json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": name, "arguments": args } }))
                .unwrap();
            let text = resp["result"]["content"][0]["text"].as_str().unwrap_or("").to_string();
            if resp["result"]["isError"] == true { Err(text) } else { Ok(serde_json::from_str(&text).unwrap_or(json!(text))) }
        };
        call("set_interpolation", json!({ "mode": "smooth" })).unwrap();

        // An ease goes on, comes off, and undo brings it back.
        call("set_key_ease", json!({ "bones": ["pelvis"], "time": 0.0, "preset": "ease_in" })).unwrap();
        let key = |v: Value| v["bones"]["pelvis"][0].clone();
        let ask = json!({ "bone": "pelvis", "time": 0.0 });
        assert_eq!(key(call("get_key_tangent", ask.clone()).unwrap())["ease"], "ease_in");
        assert_eq!(call("set_key_ease", json!({ "clear": true })).unwrap()["updated_keys"], 1);
        assert_eq!(key(call("get_key_tangent", ask.clone()).unwrap())["ease"], Value::Null);
        call("undo", json!({})).unwrap();
        assert_eq!(key(call("get_key_tangent", ask.clone()).unwrap())["ease"], "ease_in");
        call("set_key_ease", json!({ "clear": true })).unwrap();
        assert!(call("set_key_ease", json!({ "clear": true, "preset": "linear" })).is_err());
        assert!(call("set_key_ease", json!({})).is_err());

        // Slopes: one axis, both sides apart, then played, undone and cleared.
        let t12 = 0.4;
        let z_at = |v: Value| v["bones"]["pelvis"]["world_position"][0][2].as_f64().unwrap();
        let just_after = json!({ "bone": "pelvis", "start_time": 0.42, "end_time": 0.42, "include": ["world_position"] });
        let before = z_at(call("sample_bone_curve", just_after.clone()).unwrap());
        let set = call("set_key_tangent", json!({ "bone": "pelvis", "time": t12, "channels": ["tz"], "in_tangent": 0.0, "out_tangent": 2.0 })).unwrap();
        assert_eq!((&set["updated_keys"], &set["warning"]), (&json!(1), &Value::Null));
        let got = key(call("get_key_tangent", json!({ "bone": "pelvis", "time": t12 })).unwrap());
        assert_eq!(got["channels"].as_object().unwrap().len(), 1);
        assert_eq!((&got["mode"], &got["channels"]["tz"]["out_tangent"]), (&json!("free"), &json!(2.0)));
        assert!(z_at(call("sample_bone_curve", just_after.clone()).unwrap()) > before + 0.01, "the hips leave the key faster");
        call("undo", json!({})).unwrap();
        assert!((z_at(call("sample_bone_curve", just_after).unwrap()) - before).abs() < 1e-3);
        call("set_key_tangent", json!({ "bones": ["pelvis", "upperarm_l"], "mode": "flat" })).unwrap();
        assert!(call("fit_speed_bezier", json!({ "bone": "hand_l", "target_bones": ["pelvis"], "points": [{ "time": 0.0, "speed": 0 }, { "time": 0.4, "speed": 1 }] })).is_err());
        call("set_key_tangent", json!({ "mode": "auto" })).unwrap();
        assert_eq!(call("get_key_tangent", json!({})).unwrap()["bones"], json!({}));
        assert!(call("set_key_tangent", json!({ "mode": "flat", "in_tangent": 1.0 })).is_err());
        assert!(call("set_key_tangent", json!({ "mode": "aligned", "in_tangent": 1.0, "out_tangent": 2.0 })).is_err());
        assert!(call("set_key_tangent", json!({ "bone": "pelvis", "time": 0.77, "mode": "flat" })).is_err(), "no key there");

        // The hand passes each golden key at the speed the reply names, near the one asked for.
        let fit = call("fit_speed_bezier", json!({ "bone": "hand_l", "points": [
            { "time": 0.0, "speed": 0.0 }, { "time": 0.4, "speed": 0.5 }, { "time": 0.6, "speed": 6.0 }, { "time": 1.0, "speed": 0.0 }
        ] })).unwrap();
        assert_eq!((&fit["updated_keys"], fit["segments"].as_array().unwrap().len(), &fit["skipped"]), (&json!(9), 3, &json!([])));
        for s in fit["segments"].as_array().unwrap() {
            assert_eq!(s["capped"], false, "{s}");
        }
        for (seg, side, from, want) in [(0, "end_speed", 0.4, 0.5), (1, "start_speed", 0.4, 0.5), (1, "end_speed", 0.6, 6.0), (2, "start_speed", 0.6, 6.0)] {
            let start = if side == "end_speed" { from - 0.02 } else { from };
            let c = call("sample_bone_curve", json!({ "bone": "hand_l", "start_time": start, "end_time": start + 0.02, "step": 0.01, "include": ["world_position"] })).unwrap();
            let mut p: Vec<Vec3> = c["bones"]["hand_l"]["world_position"].as_array().unwrap().iter().map(|p| Vec3::from_array([0, 1, 2].map(|i| p[i].as_f64().unwrap() as f32))).collect();
            if side == "end_speed" { p.reverse(); }
            let played = ((p[1] * 4.0 - p[0] * 3.0 - p[2]) / 0.02).length();
            let said = fit["segments"][seg][side].as_f64().unwrap() as f32;
            assert!((played - said).abs() < 0.05 * said + 0.1, "{seg} {side}: said {said}, played {played}");
            // The arm swings on an arc, faster in the middle than next to a key.
            assert!((said - want).abs() < 0.25 * want, "{seg} {side}: said {said}, asked {want}");
        }
        // Too fast for the distance: held to the steepest slope, and said so.
        let hot = call("fit_speed_bezier", json!({ "bone": "hand_l", "points": [{ "time": 0.0, "speed": 0 }, { "time": 0.4, "speed": 90 }] })).unwrap();
        assert_eq!((&hot["segments"][0]["capped"], &hot["segments"][0]["bezier"][3]), (&json!(true), &json!(0.0)));
        assert!(call("fit_speed_bezier", json!({ "bone": "prop_tip", "points": [{ "time": 0.0, "speed": 0 }, { "time": 0.4, "speed": 1 }] })).unwrap_err().contains("attach_prop"));

        // Hips lead, the hand stays: one call.
        assert_eq!(call("offset_chain_keys", json!({ "bone_offsets": { "pelvis": -1.0, "upperarm_l": -0.5 }, "start_time": 0.4, "end_time": 0.6 })).unwrap()["shifted_keys"], 4);
        let keys = call("list_keys", json!({ "bones": ["pelvis", "lowerarm_l"] })).unwrap();
        assert!((keys["bones"]["pelvis"][2]["time"].as_f64().unwrap() - 17.0 / 30.0).abs() < 1e-3);
        assert!((keys["bones"]["lowerarm_l"][2]["time"].as_f64().unwrap() - 0.6).abs() < 1e-3);
        assert!(call("offset_chain_keys", json!({ "bones": ["pelvis", "hand_l"] })).is_err());

        // A foot planted for part of the clip: held inside, free outside. The playhead does not matter.
        let foot = |v: Value| -> Vec<f64> { v["bones"]["foot_l"]["world_position"].as_array().unwrap().iter().map(|p| p[2].as_f64().unwrap()).collect() };
        let curve = json!({ "bone": "foot_l", "include": ["world_position"] });
        let free = foot(call("sample_bone_curve", curve.clone()).unwrap());
        call("set_time", json!({ "time": 0.9 })).unwrap();
        let added = call("add_constraint", json!({ "kind": "ik_target", "bone": "foot_l", "start_time": 0.4, "end_time": 0.6, "lock_rotation": true })).unwrap();
        assert_eq!(added["weight_keys"].as_array().unwrap().len(), 4, "{added}");
        let held = foot(call("sample_bone_curve", curve).unwrap());
        for f in 0..=30 {
            let want = if (12..=18).contains(&f) { free[12] } else { free[f] };
            assert!((held[f] - want).abs() < 2e-3, "frame {f}: {} instead of {want}", held[f]);
        }
        // From the very start or to the very end there is no fade to be caught in.
        let whole = call("add_constraint", json!({ "kind": "ik_target", "bone": "foot_l", "start_time": 0.0, "end_time": 5.0 })).unwrap();
        assert_eq!(whole["weight_keys"], json!([[0.0, 1.0], [1.0, 1.0]]));
        assert!(call("add_constraint", json!({ "kind": "ik_target", "bone": "foot_l", "start_time": 0.6, "end_time": 0.4 })).is_err());

        let d = call("analyze_dynamics", json!({ "strike_bone": "hand_l", "reference_clip": "Stand" })).unwrap();
        assert!((d["standing_pelvis_h"].as_f64().unwrap() - 1.0).abs() < 1e-3, "{d}");
        assert!((d["pelvis_drop_pct"].as_f64().unwrap() - 5.0).abs() < 0.1, "{d}");
        assert!((12..=18).contains(&d["strike_peak_frame"].as_u64().unwrap()), "the swing runs from frame 12 to 18: {d}");
        assert_eq!((&d["body_keys_median"], &d["stance_width_hit_h"], &d["isolated_spikes_count"]), (&json!(4), &Value::Null, &json!(0)), "{d}");
        assert!(d["strike_world_peak_hs"].as_f64().unwrap() > 4.0, "{d}");
        assert_eq!((&d["subframe_spikes_count"], &d["layer_keys_max"], &d["constraint_target_keys_max"]), (&json!(0), &json!(0), &json!(1)), "{d}");
        assert!(d["pre_hit_speed_dips"].is_array() && d["ball_ground_slip_cm"].is_number(), "{d}");
        for list in ["wrist_roll_warnings", "euler_flip_warnings", "twist_order_warnings"] {
            assert_eq!(d[list], json!([]), "{d}");
        }
        assert!(call("bake_auto_twist", json!({ "bones": ["hand_l"] })).is_err(), "not a twist bone");
        assert!(d["one_way_snaps"].is_array() && d["one_way_snaps_count"].is_number(), "{d}");

        // Baking leaves the new layer picked; `base` brings the real keys back.
        call("bake_constraints", json!({})).unwrap();
        let shown = |v: Value| v["bones"].as_object().map_or(0, |b| usize::from(b.contains_key("pelvis")));
        assert_eq!(shown(call("list_keys", json!({})).unwrap()), 0);
        assert_eq!(call("select_layer", json!({ "layer": "base" })).unwrap(), json!({ "active_layer": null, "layer_name": "base" }));
        assert_eq!(shown(call("list_keys", json!({})).unwrap()), 1);
        assert!(call("analyze_dynamics", json!({ "reference_clip": "Nope" })).unwrap_err().contains("Stand"));
        assert_eq!(call("analyze_dynamics", json!({})).unwrap()["strike_peak_frame"], Value::Null);
    }

    /// Every spring setting reaches the solver, and leaving them all out bakes what it always did.
    #[test]
    fn mcp_spring_bake_takes_every_setting() {
        use anim_core::{BodyCollider, Bone, Clip, LayerStack, Model, Skeleton, Transform};
        use glam::{Mat4, Quat, Vec3};
        let _guard = TEST_RPC_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        std::env::set_var("ANIMSTUDIO_RPC_PORT", "1");
        let mut server = Server::default();
        let bone = |name: &str, parent: Option<usize>, at: [f32; 3]| Bone {
            name: name.to_string(),
            parent,
            rest_local: Transform::new(Vec3::from_array(at), Quat::IDENTITY, Vec3::ONE),
            inverse_bind: Mat4::IDENTITY,
        };
        // The angled hem can swing down below its authored height as the pelvis moves.
        let skel = Skeleton {
            fbx_frames: false,
            bones: vec![
                bone("pelvis", None, [0.0, 0.5, 0.0]),
                bone("leg_l", Some(0), [0.15, 0.0, 0.0]),
                bone("apron_01", Some(0), [0.0, 0.0, 0.12]),
                bone("apron_02", Some(2), [0.0, -0.2, 0.0]),
                bone("apron_03", Some(3), [-0.10, -0.2, 0.0]),
            ],
        };
        let mut clip = Clip::new_empty("Kick", 1.0, 30.0);
        for (t, x, kick) in [(0.0, 0.0, 0.0), (0.25, 0.1, 0.0), (0.5, 0.0, -1.2), (0.75, -0.1, 0.0), (1.0, 0.0, 0.0)] {
            clip.set_bone_key(0, t, Transform { translation: Vec3::new(x, 0.5, 0.0), ..skel.bones[0].rest_local }, 1e-4);
            clip.set_bone_key(1, t, Transform { rotation: Quat::from_rotation_x(kick), ..skel.bones[1].rest_local }, 1e-4);
        }
        server.session.working_pose = skel.rest_pose();
        server.session.model = Some(Model {
            name: "Apron".into(),
            skeleton: skel.clone(),
            primitives: vec![],
            materials: vec![],
            clips: vec![],
            bounds_min: Vec3::ZERO,
            bounds_max: Vec3::ONE,
        });
        server.session.stacks = vec![LayerStack::from_base(clip)];
        server.session.active_stack = Some(0);
        server.session.colliders = Some(vec![BodyCollider {
            bone_index: 1,
            offset: Vec3::ZERO,
            end_offset: Vec3::new(0.0, -0.4, 0.0),
            radius: 0.1,
            enabled: true,
        }]);

        let mut call = |name: &str, args: Value| -> Result<Value, String> {
            let r = server.handle(&json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": name, "arguments": args } })).unwrap();
            let text = r["result"]["content"][0]["text"].as_str().unwrap().to_string();
            if r["result"]["isError"] == false { Ok(serde_json::from_str(&text).unwrap()) } else { Err(text) }
        };
        // Bakes with `extra`, reads where the hem goes, and takes the bake back.
        let mut bake = |extra: Value| -> (Value, Vec<Vec3>) {
            let mut args = json!({ "bones": ["apron_01", "apron_02", "apron_03"] });
            args.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            let said = call("bake_spring_physics", args).unwrap_or_else(|e| panic!("{extra}: {e}"));
            let c = call("sample_bone_curve", json!({ "bone": "apron_03", "include": ["world_position"] })).unwrap();
            let hem = c["bones"]["apron_03"]["world_position"].as_array().unwrap().iter().map(|p| Vec3::from_array([0, 1, 2].map(|i| p[i].as_f64().unwrap() as f32))).collect();
            call("undo", json!({})).unwrap();
            (said, hem)
        };
        let apart = |a: &[Vec3], b: &[Vec3]| a.iter().zip(b).map(|(a, b)| a.distance(*b)).fold(0.0, f32::max);

        let (said, plain) = bake(json!({}));
        assert_eq!((&said["layer_name"], &said["keyed_frames"], plain.len()), (&json!("Physics: Spring Chain"), &json!(31), 31));
        let (_, spelled_out) = bake(json!({
            "use_colliders": true, "tip_stiffness_scale": 1.0, "gravity_scale": 1.0, "cloth_width_m": 0.0, "loop_warmup_passes": 1,
            "seamless_loop": true, "floor_y": 0.0, "wind_dir": [1, 0, 0], "wind_strength": 0.0, "wind_turbulence": 0.35
        }));
        assert_eq!(plain, spelled_out, "the documented defaults are the real ones");
        for extra in [
            json!({ "tip_stiffness_scale": 0.3 }),
            json!({ "gravity_scale": 3.0, "floor_y": null }),
            json!({ "loop_warmup_passes": 0 }),
            json!({ "seamless_loop": false, "loop_warmup_passes": 0 }),
            json!({ "floor_y": 0.2 }),
            json!({ "wind_strength": 8.0, "wind_dir": [0, 0, 1] }),
            json!({ "cloth_width_m": 0.3 }),
        ] {
            assert!(apart(&plain, &bake(extra.clone()).1) > 1e-3, "{extra} changes nothing");
        }
        let hem_low = |v: &[Vec3]| v.iter().map(|p| p.y).fold(f32::MAX, f32::min);
        assert!(hem_low(&bake(json!({ "floor_y": null })).1) < hem_low(&bake(json!({ "floor_y": 0.2 })).1));
        let mut wind = |dir: Value, rough: f64| bake(json!({ "wind_strength": 8.0, "wind_dir": dir, "wind_turbulence": rough })).1;
        assert!(wind(json!([0, 0, 1]), 0.0)[15].z > wind(json!([0, 0, -1]), 0.0)[15].z + 0.01);
        assert!(apart(&wind(json!([0, 0, 1]), 0.0), &wind(json!([0, 0, 1]), 5.0)) > 1e-3);
        // The width only counts while the colliders do.
        let off = bake(json!({ "use_colliders": false })).1;
        assert_eq!(off, bake(json!({ "use_colliders": false, "cloth_width_m": 0.3 })).1);
        assert!(bake(json!({ "cloth_width_m": 0.3 })).1[15].z > off[15].z + 0.05, "the kick lifts the apron");

        let (said, part) = bake(json!({ "start_time": 0.3, "end_time": 0.7, "blend_sec": 0.1, "cloth_width_m": 0.3, "layer_name": " Physics: Apron " }));
        assert_eq!(said["layer_name"], "Physics: Apron");
        let rest = |t: usize| (part[t] - Vec3::new(plain[t].x, 0.1, 0.12)).with_x(0.0).length();
        assert!(rest(0) < 1e-3 && rest(30) < 1e-3 && rest(15) > 0.05, "only the given span moves");
        assert!(rest(6) < 1e-3, "end_time or start_time alone is a span too");
        assert_eq!(bake(json!({ "start_time": 0.5 })).0["keyed_frames"], 16);
        assert_eq!(bake(json!({ "end_time": 0.5 })).0["keyed_frames"], 16);

        for (bad, says) in [
            (json!({ "cloth_width": 0.3 }), "cloth_width_m"),
            (json!({ "cloth_width_m": -0.1 }), "cloth_width_m"),
            (json!({ "floor_y": "off" }), "floor_y"),
            (json!({ "wind_dir": [1, 0] }), "3개"),
            (json!({ "loop_warmup_passes": 1.5 }), "integer"),
            (json!({ "layer_name": "  " }), "layer_name"),
        ] {
            let mut args = bad.clone();
            args["bones"] = json!(["apron_01"]);
            let e = call("bake_spring_physics", args).expect_err(&bad.to_string());
            assert!(e.contains(says), "{bad}: {e}");
        }
    }

    #[test]
    fn headless_curve_and_isolation_tools_undo_as_one_step() {
        let _guard = TEST_RPC_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        std::env::set_var("ANIMSTUDIO_RPC_PORT", "1");
        let mut server = Server::default();
        let mut clip = anim_core::Clip::new_empty("tail", 1., 60.);
        clip.set_bone_key(0, 0., anim_core::Transform::IDENTITY, 0.001);
        let mut stack = anim_core::LayerStack::from_base(clip.clone());
        let i = stack.add_layer("tail", anim_core::LayerMode::Override);
        stack.layers[i].clip = clip;
        server.session.active_stack = Some(0);
        server.session.stacks.push(stack.clone());
        for (kind, mode) in [("interpolation", "step"), ("tangent", "flat"), ("ease", "ease_in")] {
            let result = server.call_tool("edit_curves", &json!({"all_layers":true, "kind":kind, "mode":mode}), None).unwrap();
            assert_eq!(result["updated"], true);
            let edited = &server.session.stacks[0];
            assert_ne!(edited.base, stack.base);
            assert_eq!(edited.base, edited.layers[i].clip);
            server.call_tool("undo", &json!({}), None).unwrap();
            assert_eq!(server.session.stacks[0], stack);
        }
        for action in ["bypass", "solo", "restore"] {
            server.call_tool("isolate_items", &json!({"group":"layers", "action":action, "index":0}), None).unwrap();
            assert_eq!(server.session.stacks[0].layers[0].enabled, action != "bypass");
        }
        assert_eq!(server.session.stacks[0], stack);
    }

    #[test]
    fn headless_room_without_clips_keeps_only_remapped_stand_prop_keys() {
        let mut server = Server::default();
        let mut prop = anim_core::create_builtin_weapon_prop(anim_core::BuiltinPropKind::Sword, 0);
        server.session.model = Some(prop.model.clone());
        for (i, name) in ["Walk", "stand", "Jump"].into_iter().enumerate() {
            server.session.stacks.push(anim_core::LayerStack::from_base(anim_core::Clip::new_empty(name, 1., 60.)));
            prop.set_local(None, anim_core::Transform::IDENTITY, Some((i, i as f64 * 0.25)));
        }
        server.session.props.push(anim_core::SavedProp::from(&prop));
        server.room_tool("create_room", &json!({"name":"copy","clone_from":"main","copy_clips":false})).unwrap();
        let tracks = &server.room("copy").unwrap().props[0].tracks;
        assert_eq!(tracks.len(), 1);
        assert_eq!((tracks[0].clip, tracks[0].keys[0].0), (0, 0.25));
        assert_eq!(server.session.props[0].tracks.len(), 3);
    }

    #[test]
    fn headless_room_overwrite_drops_stale_prop_keys_until_undo() {
        let mut server = Server::default();
        let mut prop = anim_core::create_builtin_weapon_prop(anim_core::BuiltinPropKind::Sword, 0);
        server.session.model = Some(prop.model.clone());
        server.session.stacks.push(anim_core::LayerStack::from_base(anim_core::Clip::new_empty("Walk", 1., 60.)));
        server.session.active_stack = Some(0);
        server.room_tool("create_room", &json!({"name":"source","clone_from":"main"})).unwrap();
        server.session.stacks[0].base.duration = 2.;
        prop.set_local(Some(0), anim_core::Transform::IDENTITY, Some((0, 1.5)));
        server.session.props.push(anim_core::SavedProp::from(&prop));
        server.room_tool("merge_room_clips", &json!({"from_room":"source","overwrite":true})).unwrap();
        assert_eq!(server.session.stacks[0].duration(), 1.);
        assert!(server.session.props[0].tracks.is_empty());
        server.session.undo().unwrap();
        assert_eq!(server.session.stacks[0].duration(), 2.);
        assert_eq!(server.session.props[0].tracks, prop.tracks);
        assert!(server.session.undo().is_none());
        server.session.redo().unwrap();
        assert!(server.session.props[0].tracks.is_empty());
    }

    #[test]
    fn r2_f_headless_cloned_room_keeps_source_guard() {
        let mut server = Server::default();
        let (path, handle) =
            anim_core::project::create_sibling(&std::env::temp_dir().join("r2-clone"), "json").unwrap();
        drop(handle);
        let original = b"preserve this file";
        std::fs::write(&path, original).unwrap();
        server.session.model_path = Some(path.with_extension("glb"));
        server.session.project_path = Some(path.clone());
        server.session.project_lost_unknown_source = Some(path.clone());
        server
            .session
            .project_lost_unknown_fields
            .push("stacks[0].base.x_future".into());
        server
            .room_tool("create_room", &json!({"name":"r1","clone_from":"main"}))
            .unwrap();
        let room = server.parked.get_mut("r1").unwrap();
        let result = room.save_project_path(&path);
        let contents = std::fs::read(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        assert!(result.unwrap_err().contains("stacks[0].base.x_future"));
        assert_eq!(contents, original);
    }

    #[test]
    fn headless_rooms_clone_merge_undo_and_close() {
        let _guard = TEST_RPC_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        std::env::set_var("ANIMSTUDIO_RPC_PORT", "1");
        let mut server = Server::default();
        server.session.model = Some(anim_core::Model {
            name: "test".into(),
            skeleton: anim_core::Skeleton { fbx_frames: false, bones: vec![] },
            primitives: vec![],
            materials: vec![],
            clips: vec![],
            bounds_min: Default::default(),
            bounds_max: Default::default(),
        });
        let mut call = |name: &str, args: Value| -> Result<Value, String> {
            let r = server.answer(name, args);
            let text = r["content"][0]["text"].as_str().unwrap();
            if r["isError"] == true {
                Err(text.into())
            } else {
                Ok(serde_json::from_str(text).unwrap())
            }
        };
        call("new_clip", json!({"name":"base"})).unwrap();
        call("create_room", json!({"name":"a","clone_from":"default"})).unwrap();
        assert!(call("create_room", json!({"name":"a"})).is_err());
        let b = call("create_room", json!({"name":"b","clone_from":"a","copy_clips":false})).unwrap();
        assert_eq!(b["clip_names"], json!(["Stand"]));
        call("new_clip", json!({"scene":"a","name":"step"})).unwrap();
        let p = json!({"from_room":"a","clips":[0,"step"]});
        let merged = call("merge_room_clips", p.clone()).unwrap();
        assert_eq!(merged["clip_names"], json!(["base_room", "step"]));
        assert!(call("merge_room_clips", json!({"from_room":"a","clips":[0,99]})).is_err());
        call("undo", json!({"scene":"main"})).unwrap();
        assert_eq!(
            call("list_rooms", json!({})).unwrap()["rooms"][0]["clip_names"],
            json!(["base"])
        );
        call("redo", json!({"scene":"default"})).unwrap();
        let list = call("list_rooms", json!({})).unwrap();
        assert_eq!(list["rooms"][0]["clip_names"], json!(["base", "base_room", "step"]));
        assert_eq!(list["rooms"][0]["is_active_tab"], true);
        assert_eq!(
            call("merge_room_clips", p).unwrap()["clip_names"],
            json!(["base_room2", "step_room"])
        );
        call(
            "merge_room_clips",
            json!({"from_room":"a","to_room":"b","overwrite":true}),
        )
        .unwrap();
        call("set_time", json!({"scene":"b","time":0.1})).unwrap();
        call("close_room", json!({"name":"b"})).unwrap();
        assert!(call("close_room", json!({"name":"default"})).is_err());
        assert!(call("close_room", json!({"name":"main"})).is_err());
        let list = call("list_rooms", json!({})).unwrap();
        assert_eq!(list["rooms"].as_array().unwrap().len(), 2);
        assert_eq!(list["rooms"][0]["is_active_tab"], true);
    }

    #[test]
    fn appearing_gui_preserves_parked_models_when_active_room_is_empty() {
        let _guard = TEST_RPC_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut server = Server { in_window: Some(false), ..Default::default() };
        server.enter_scene(Some("empty")).unwrap();
        for name in ["main", "worker_b"] {
            let room = server.parked.entry(name.to_owned()).or_default();
            room.model = Some(anim_core::Model {
                name: name.into(),
                skeleton: anim_core::Skeleton { fbx_frames: false, bones: vec![] },
                primitives: vec![],
                materials: vec![],
                clips: vec![],
                bounds_min: Default::default(),
                bounds_max: Default::default(),
            });
            room.model_path = Some(format!("{name}.glb").into());
            room.execute_rpc("new_clip", &json!({"name":name})).unwrap();
        }
        assert!(server.session.model.is_none());
        // A private listener takes the connection but must receive no command.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let prev = std::env::var("ANIMSTUDIO_RPC_PORT").unwrap_or_else(|_| "1".into());
        std::env::set_var("ANIMSTUDIO_RPC_PORT", port.to_string());
        let mock = std::thread::spawn(move || {
            let (socket, _) = listener.accept().unwrap();
            let mut line = String::new();
            BufReader::new(socket).read_line(&mut line).unwrap();
            line
        });
        let result = server.call_tool("list_rooms", &json!({}), None);
        std::env::set_var("ANIMSTUDIO_RPC_PORT", prev);
        assert!(mock.join().unwrap().is_empty());
        let warning = result.unwrap_err();
        assert!(warning.contains("명령은 실행하지 않았습니다"));
        for name in ["main", "worker_b"] {
            let path = warning
                .lines()
                .find_map(|line| line.strip_prefix(&format!("[{name}] ")))
                .unwrap();
            let project = anim_core::load_project(Path::new(path)).unwrap();
            std::fs::remove_file(path).unwrap();
            assert_eq!(project.stacks[0].base.name, name);
            assert!(Path::new(&project.model_path).is_absolute());
            assert!(server.room(name).unwrap().model.is_none());
        }
        assert_eq!(server.in_window, Some(true));
    }

    #[test]
    fn failed_preservation_keeps_unsaved_room_for_retry() {
        let mut server = Server::default();
        let room = server.parked.entry("unsaved".to_owned()).or_default();
        room.model = Some(anim_core::Model {
            name: "unsaved".into(),
            skeleton: anim_core::Skeleton { fbx_frames: false, bones: vec![] },
            primitives: vec![],
            materials: vec![],
            clips: vec![],
            bounds_min: Default::default(),
            bounds_max: Default::default(),
        });
        server.in_window = Some(true);
        let warning = server.preserve_headless_rooms();
        assert!(warning.contains("[unsaved] 저장 실패"));
        assert!(server.parked["unsaved"].model.is_some());
        assert_eq!(server.in_window, Some(false));
    }

    #[test]
    fn audit_batch_preserves_readers_and_detaches_each_edited_clip_with_undo() {
        let _guard = TEST_RPC_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut server = Server::default();
        let mut session = production_fixture::session(production_fixture::plant(), "one", 60, &[]);
        let st = &mut session.stacks[0];
        let li = st.add_layer("managed", anim_core::LayerMode::Override);
        let layer = &mut st.layers[li];
        layer.managed_quality = Some("weapon_grip".into());
        layer.clip.set_bone_key(1, 0., anim_core::Transform::IDENTITY, 1e-4);
        let mut second = st.clone();
        second.base.name = "two".into();
        session.stacks.push(second);
        server.session = session;
        let before = server.session.stacks.clone();
        let revision = server.session.history.revision();
        let result = server.batch(&json!({"calls":[
            {"name":"get_bone_pose","arguments":{"bone":"pot"}},
            {"name":"get_scene_info"},
            {"name":"sample_bone_curve","arguments":{"bone":"pot"}},
            {"name":"list_keys"}, {"name":"get_production_status"}
        ]}), None).unwrap();
        assert_eq!(result["ran"], 5);
        assert_eq!(server.session.stacks, before);
        assert_eq!(server.session.history.revision(), revision);
        let owners = |s: &Server| s.session.stacks.iter()
            .map(|st| st.layers[0].managed_quality.is_some()).collect::<Vec<_>>();
        server.batch(&json!({"calls":[
            {"name":"edit_curves","arguments":{"kind":"interpolation","mode":"step","all_layers":true}},
            {"name":"select_clip","arguments":{"index":1}},
            {"name":"edit_curves","arguments":{"kind":"interpolation","mode":"step","all_layers":true}}
        ]}), None).unwrap();
        assert_eq!(owners(&server), [false, false]);
        server.session.undo().unwrap();
        assert_eq!(owners(&server), [false, true]);
        server.session.undo().unwrap();
        assert_eq!(server.session.stacks, before);
        server.session.redo().unwrap();
        server.session.redo().unwrap();
        assert_eq!(owners(&server), [false, false]);
    }

    #[test]
    fn mcp_gui_tcp_forwarding_roundtrip() {
        let _guard = TEST_RPC_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let handle = std::thread::spawn(move || {
            for expected in [Some("worker_a"), Some("worker_a"), None] {
                let (mut stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                let req: RpcRequest = serde_json::from_str(line.trim()).unwrap();
                assert_eq!(req.scene.as_deref(), expected);
                assert_eq!(req.patience_ms, Some(30_000));
                assert!(req.params.get("scene").is_none());
                let resp = RpcResponse {
                    id: req.id,
                    ok: true,
                    result: json!({ "echo_method": req.method, "time": req.params["time"] }),
                    error: None,
                };
                writeln!(stream, "{}", serde_json::to_string(&resp).unwrap()).unwrap();
                stream.flush().unwrap();
            }
        });

        let prev = std::env::var("ANIMSTUDIO_RPC_PORT").ok();
        std::env::set_var("ANIMSTUDIO_RPC_PORT", port.to_string());
        let mut server = Server::default();
        let legacy: RpcRequest = serde_json::from_value(json!({"method":"get_scene_info","id":42})).unwrap();
        assert!(legacy.scene.is_none());
        let batched = server.answer("batch", json!({"scene":"worker_a","calls":[
            {"name":"set_time","arguments":{"time":0.3}}, {"name":"get_scene_info"}
        ]}));
        assert_eq!(batched["isError"], false);
        let out = server
            .handle(&json!({
                "jsonrpc": "2.0",
                "id": 7,
                "method": "tools/call",
                "params": { "name": "set_time", "arguments": { "time": 0.42 } }
            }))
            .unwrap();
        match prev {
            Some(p) => std::env::set_var("ANIMSTUDIO_RPC_PORT", p),
            None => std::env::set_var("ANIMSTUDIO_RPC_PORT", "1"),
        }
        handle.join().unwrap();
        assert_eq!(out["result"]["isError"], false);
        let text = out["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("\"echo_method\":\"set_time\""), "{text}");
    }

    #[test]
    fn prop_rig_tools_round_trip_through_json_rpc() {
        let _guard = TEST_RPC_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        std::env::set_var("ANIMSTUDIO_RPC_PORT", "1");
        let mut server = Server::default();
        let mut model = anim_core::create_builtin_weapon_prop(anim_core::BuiltinPropKind::Sword, 0).model;
        let mut child = model.skeleton.bones[0].clone();
        child.name = "lid".into();
        child.parent = Some(0);
        model.skeleton.bones.push(child);
        model.primitives[0].vertices[0].joints[0] = 1;
        let path = std::env::temp_dir().join(format!("prop_rpc_{}.glb", std::process::id()));
        anim_core::export_glb(&path, &model, &[]).unwrap();
        server.session.model = Some(model);
        server.session.stacks.push(anim_core::LayerStack::from_base(anim_core::Clip::new_empty("test", 2., 60.)));
        server.session.active_stack = Some(0);
        let mut call = |name: &str, args: Value| -> Value {
            let resp = server.handle(&json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
                "params":{"name":name,"arguments":args}})).unwrap();
            let text = resp["result"]["content"][0]["text"].as_str().unwrap();
            assert_eq!(resp["result"]["isError"], false, "{name}: {text}");
            serde_json::from_str(text).unwrap()
        };
        call("attach_prop", json!({"bone":0,"path":path}));
        call("set_prop_transform", json!({"index":0,"translation":[1,2,3],"scale":[1,2,1]}));
        call("set_prop_bone_pose", json!({"index":0,"bone":"lid","rotation_deg":[0,0,90],"translation":[0,1,0]}));
        let pose = call("get_prop_bones", json!({"index":0}));
        assert_eq!(pose["local_offset"]["translation"][1].as_f64(), Some(2.));
        let lid = pose["bones"].as_array().unwrap().iter().position(|b| b["name"]=="lid").unwrap();
        assert_eq!(pose["bones"][lid]["local"]["translation"][1].as_f64(), Some(1.));
        call("set_prop_bone_pose", json!({"index":0,"bone":lid,"time":0,"scale":[2,2,2]}));
        call("undo", json!({}));
        assert_eq!(call("get_prop_bones", json!({"index":0})), pose);
        call("redo", json!({}));
        assert_eq!(call("get_prop_bones", json!({"index":0,"time":0}))["bones"][lid]["local"]["scale"][0].as_f64(), Some(2.));
        assert_eq!(call("set_prop_bone_pose", json!({"index":0,"bone":lid,"clear_keys":true}))["cleared"], true);
        assert_eq!(call("get_prop_bones", json!({"index":0})), pose);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn every_declared_mcp_tool_is_wired() {
        let mut session = AnimSession::default();
        let tools = tool_definitions();
        let arr = tools.as_array().unwrap();
        assert_eq!(arr.len(), 145, "unexpected MCP tool count: {}", arr.len());
        let names: std::collections::BTreeSet<_> = arr.iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert_eq!(names.len(), arr.len(), "duplicate MCP tool name");
        assert!(names.contains("preview_attack"));
        for tool in ["lock_slash", "validate_slash", "finalize_slash", "list_motion_styles", "preview_motion_style", "lock_motion_style", "analyze_manifold", "validate_motion", "finalize_motion"] { assert!(names.contains(tool)); }
        for t in arr {
            let name = t["name"].as_str().unwrap();
            assert!(!t["description"].as_str().unwrap().contains("??"), "corrupt description for {name}");
            if matches!(name, "animation_guide" | "batch" | "capture_viewport") {
                continue;
            }
            let result = if is_room_tool(name) {
                Server::default().room_tool(name, &json!({}))
            } else {
                session.execute_rpc(name, &json!({}))
            };
            if let Err(err) = result {
                assert!(
                    !err.contains("알 수 없는"),
                    "MCP tool `{name}` is declared in tool_definitions() but not handled by the headless server"
                );
            }
        }
    }

    #[test]
    fn quality_tools_reject_explicit_null_and_guide_exposes_quality_topic() {
        let mut server = Server::default();
        let init = server
            .handle(&json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {} }))
            .unwrap();
        let inst = init["result"]["instructions"].as_str().unwrap();
        assert!(inst.contains("quality"), "MCP initialize instructions must advertise quality topic");
        assert!(inst.contains("evaluate_motion_quality"));

        // `animation_guide { "topic": "quality" }` returns the dedicated AI playbook with all 15 tools.
        let guide_resp = server
            .handle(&json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": { "name": "animation_guide", "arguments": { "topic": "quality" } }
            }))
            .unwrap();
        assert_eq!(guide_resp["result"]["isError"], false);
        let text = guide_resp["result"]["content"][0]["text"].as_str().unwrap();
        for needle in [
            "evaluate_motion_quality",
            "motion_quality",
            "inertialize_transition",
            "warp_stride",
            "bake_weapon_grip_inertia",
            "warp_motion_target",
            "warp_orientation",
            "warp_slope",
            "apply_procedural_lean",
            "generate_hit_reaction",
            "bake_active_ragdoll",
            "apply_look_at",
            "filter_motion_noise",
            "balance_center_of_mass",
            "apply_breathing_layer",
            "expected_version",
            "virtual_ground_vel_mps",
            "grip_windows",
            "protected_ranges_s",
        ] {
            assert!(text.contains(needle), "quality AI guide missing '{needle}'");
        }

        // P1-03: explicit `"arguments": null` (single & batch) and `"params": null` MUST fail cleanly!
        for (id, msg) in [
            (
                10,
                json!({ "jsonrpc": "2.0", "id": 10, "method": "tools/call", "params": { "name": "bake_weapon_grip_inertia", "arguments": null } }),
            ),
            (
                11,
                json!({ "jsonrpc": "2.0", "id": 11, "method": "tools/call", "params": { "name": "evaluate_motion_quality", "arguments": null } }),
            ),
            (
                12,
                json!({ "jsonrpc": "2.0", "id": 12, "method": "tools/call", "params": { "name": "batch", "arguments": { "calls": [{ "name": "bake_weapon_grip_inertia", "arguments": null }] } } }),
            ),
            (
                13,
                json!({ "jsonrpc": "2.0", "id": 13, "method": "tools/call", "params": { "name": "motion_quality", "arguments": { "operation": "grip", "mode": "apply", "params": null } } }),
            ),
        ] {
            let resp = server.handle(&msg).unwrap();
            assert_eq!(resp["result"]["isError"], true, "id={id} must reject explicit null: {resp}");
        }
    }
}
