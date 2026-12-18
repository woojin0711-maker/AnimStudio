#![recursion_limit = "256"]
use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::PathBuf;
use std::process::Command;
use std::sync::Mutex;
use std::time::{Duration, Instant};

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
    /// The app took the request but gave no answer. Running it headless as well would act on an
    /// empty session (or export twice), so this is reported instead.
    Failed(String),
}

fn try_forward_to_gui(req: &RpcRequest) -> GuiForward {
    let Ok(addr) = format!("127.0.0.1:{}", rpc_port()).parse::<SocketAddr>() else {
        return GuiForward::NotRunning;
    };
    // Windows takes the whole timeout to report a closed port, which dominated headless work.
    // A "not running" answer is trusted for a second, so a freshly opened window is still found.
    static LAST_MISS: Mutex<Option<Instant>> = Mutex::new(None);
    let mut last_miss = LAST_MISS.lock().unwrap_or_else(|e| e.into_inner());
    if last_miss.is_some_and(|t| t.elapsed() < Duration::from_secs(1)) {
        return GuiForward::NotRunning;
    }
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(120)) else {
        *last_miss = Some(Instant::now());
        return GuiForward::NotRunning;
    };
    *last_miss = None;
    drop(last_miss);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    let failed = |why: &str| {
        GuiForward::Failed(format!(
            "AnimStudio 창이 요청에 응답하지 않았습니다({why}). 창이 최소화되었거나 파일 대화상자가 열려 있으면 닫고 다시 시도하세요."
        ))
    };
    let Ok(payload) = serde_json::to_string(req) else {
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
        Err(_) => failed("30초 안에 응답 없음"),
    }
}

fn capture_headless(session: &AnimSession, params: &Value) -> Result<Value, String> {
    let mut proj = session.to_project()?;
    // The temporary project is written to %TEMP%, where a relative model path would not resolve.
    if let Ok(abs) = std::path::absolute(&proj.model_path) {
        proj.model_path = abs.display().to_string();
    }
    let out_path = params["path"]
        .as_str()
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("animstudio_mcp_capture.png"));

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
        .arg(format!("{:.6}", session.play_time))
        .arg("--snapshot")
        .arg(&out_path);
    let times: Vec<f64> = params["times"]
        .as_array()
        .map(|a| a.iter().filter_map(|v| v.as_f64()).collect())
        .unwrap_or_default();
    if !times.is_empty() {
        let list: Vec<String> = times.iter().map(|t| format!("{t:.6}")).collect();
        cmd.arg("--times").arg(list.join(","));
    }
    if let Some(v) = params["view"].as_str() {
        cmd.arg("--view").arg(v);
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
    let overlay = session.capture_overlay(params)?;
    let tmp_overlay = std::env::temp_dir().join(format!("animstudio_mcp_{}.overlay.json", std::process::id()));
    if !overlay.is_empty() {
        std::fs::write(&tmp_overlay, serde_json::to_vec(&overlay).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
        cmd.arg("--overlay").arg(&tmp_overlay);
    }

    let output = cmd
        .output()
        .map_err(|e| format!("anim_app 스냅샷 실행 실패({}): {e}", exe.display()))?;
    let _ = std::fs::remove_file(&tmp_proj);
    let _ = std::fs::remove_file(&tmp_overlay);

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("스냅샷 캡처 실패: {stderr}"));
    }
    let times = if times.is_empty() { vec![session.play_time] } else { times };
    Ok(json!({ "path": out_path.display().to_string(), "times": times, "legend": overlay.legend }))
}

/// How to make an attack from its intent, for any client to read before it plans one.
const GUIDE: &str = include_str!("../../../docs/공격동작_제작_가이드.md");

fn tool_definitions() -> Value {
    json!([
        {
            "name": "get_scene_info",
            "description": "현재 열린 모델, 본 목록, 클립/레이어 상태, 재생 시간을 조회합니다.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "load_model",
            "description": "GLB 또는 FBX 캐릭터 모델을 불러옵니다.",
            "inputSchema": {
                "type": "object",
                "properties": { "path": { "type": "string" } },
                "required": ["path"]
            }
        },
        {
            "name": "load_anim",
            "description": "현재 모델 스켈레톤에 외부 FBX/GLB 애니메이션 클립을 추가합니다. 본은 이름으로만 맞추므로 결과의 matched_bones와 warning을 확인하고, 적게 맞았으면 retarget_anim을 쓰세요.",
            "inputSchema": {
                "type": "object",
                "properties": { "path": { "type": "string" } },
                "required": ["path"]
            }
        },
        {
            "name": "open_project",
            "description": ".animproj.json 프로젝트를 불러옵니다.",
            "inputSchema": {
                "type": "object",
                "properties": { "path": { "type": "string" } },
                "required": ["path"]
            }
        },
        {
            "name": "save_project",
            "description": "현재 레이어·클립 상태를 .animproj.json 프로젝트로 저장합니다.",
            "inputSchema": {
                "type": "object",
                "properties": { "path": { "type": "string" } },
                "required": ["path"]
            }
        },
        {
            "name": "set_time",
            "description": "현재 재생/편집 시간을 초 단위로 이동합니다.",
            "inputSchema": {
                "type": "object",
                "properties": { "time": { "type": "number" } },
                "required": ["time"]
            }
        },
        {
            "name": "select_bone",
            "description": "이름 또는 인덱스로 하나 이상의 본을 선택합니다(bone 단일, bones 배열 다중, add 추가).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "bone": {},
                    "bones": { "type": "array" },
                    "add": { "type": "boolean" }
                }
            }
        },
        {
            "name": "get_bone_pose",
            "description": "본의 로컬 T/R/S와 월드 좌표를 조회합니다.",
            "inputSchema": { "type": "object", "properties": { "bone": {} } }
        },
        {
            "name": "set_bone_pose",
            "description": "현재 활성 레이어에 본의 로컬 위치·회전(deg 또는 quat)·스케일 키를 찍습니다. rotate_by_deg는 지금 회전에 더하는 상대 회전이며, space가 character면 캐릭터가 보는 방향 기준으로 x+ 앞으로 숙임, y+ 왼쪽으로 돎, z+ 오른쪽으로 기욺입니다(world, local도 가능). move_by_world는 지금 위치에서 월드 기준으로 옮길 거리(m)입니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "bone": {},
                    "time": { "type": "number" },
                    "translation": { "type": "array", "items": { "type": "number" } },
                    "rotation_deg": { "type": "array", "items": { "type": "number" } },
                    "rotation_quat": { "type": "array", "items": { "type": "number" } },
                    "rotate_by_deg": { "type": "array", "items": { "type": "number" } },
                    "space": { "type": "string", "enum": ["local", "world", "character"] },
                    "move_by_world": { "type": "array", "items": { "type": "number" } },
                    "scale": { "type": "array", "items": { "type": "number" } }
                },
                "required": ["bone"]
            }
        },
        {
            "name": "solve_ik",
            "description": "2-Bone 또는 FABRIK IK로 끝점 본을 목표 월드 좌표로 맞추고 키를 찍습니다. aim_prop_dir를 주면 그 본에 붙은 무기의 끝(자루→끝)이 그 월드 방향을 향하게 손목을 돌리고, keep_rotation은 손·발의 월드 방향을 풀기 전 그대로 두며, world_rotation_quat은 그 월드 방향을 직접 정합니다. 결과의 miss_distance(못 닿은 거리)와 end_bend_deg(손목·발목 꺾임)를 확인하세요.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "end_bone": {},
                    "target_world": { "type": "array", "items": { "type": "number" } },
                    "pole_world": { "type": "array", "items": { "type": "number" } },
                    "aim_prop_dir": { "type": "array", "items": { "type": "number" } },
                    "keep_rotation": { "type": "boolean" },
                    "world_rotation_quat": { "type": "array", "items": { "type": "number" } },
                    "apply_limits": { "type": "boolean" },
                    "time": { "type": "number" }
                },
                "required": ["end_bone", "target_world"]
            }
        },
        {
            "name": "add_layer",
            "description": "비파괴 보정 레이어(additive 또는 override)를 추가하고 활성화합니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": { "type": "string" },
                    "mode": { "type": "string", "enum": ["additive", "override"] }
                }
            }
        },
        {
            "name": "set_layer_weight",
            "description": "레이어 가중치(0..1) 및 활성화 여부를 설정합니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "layer_index": { "type": "integer" },
                    "weight": { "type": "number" },
                    "enabled": { "type": "boolean" }
                },
                "required": ["layer_index"]
            }
        },
        {
            "name": "bake_layers",
            "description": "레이어 스택을 Base 클립으로 베이크합니다.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "pin_bone_range",
            "description": "지정 시간 구간 동안 손·발 본의 월드 좌표를 IK로 고정(Pin)해 미끄러짐을 없앱니다. lock_rotation은 방향까지 고정합니다(몸을 돌려도 발바닥이 따라 돌지 않게).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "bone": {},
                    "start_time": { "type": "number" },
                    "end_time": { "type": "number" },
                    "blend_time": { "type": "number" },
                    "lock_rotation": { "type": "boolean" }
                },
                "required": ["bone", "start_time", "end_time"]
            }
        },
        {
            "name": "snap_to_floor",
            "description": "선택 본을 바닥 높이(기본 y=0)로 스냅합니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "bone": {},
                    "floor_y": { "type": "number" }
                },
                "required": ["bone"]
            }
        },
        {
            "name": "align_bone",
            "description": "손목 등 자식 본의 축을 부모 방향과 일직선으로 정렬합니다.",
            "inputSchema": {
                "type": "object",
                "properties": { "bone": {} },
                "required": ["bone"]
            }
        },
        {
            "name": "mirror_pose",
            "description": "현재 포즈를 좌우 반전합니다.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "smooth_range",
            "description": "지정 구간의 본 회전·위치를 회전 벡터 공간에서 스무딩합니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "bone": {},
                    "start_time": { "type": "number" },
                    "end_time": { "type": "number" },
                    "radius_frames": { "type": "integer" },
                    "strength": { "type": "number" }
                },
                "required": ["bone", "start_time", "end_time"]
            }
        },
        {
            "name": "fix_flips",
            "description": "쿼터니언 부호 플립을 자동 정리합니다.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "trim_clip",
            "description": "활성 클립을 [start_time, end_time] 구간으로 자릅니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "start_time": { "type": "number" },
                    "end_time": { "type": "number" }
                },
                "required": ["start_time", "end_time"]
            }
        },
        {
            "name": "set_interpolation",
            "description": "활성 클립(활성 레이어가 있으면 그 레이어)의 키 사이 보간을 정합니다. 재생과 glTF/FBX 내보내기에 반영되고 프로젝트에 저장됩니다. smooth: 처음·끝·방향이 바뀌는 키에서 감속하는 부드러운 곡선(넘침 없음), linear: 일정 속도 직선, step: 다음 키까지 값 유지(블로킹). 현재 값은 get_scene_info의 clips[].interpolation에 있습니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "mode": { "type": "string", "enum": ["smooth", "linear", "step"] }
                },
                "required": ["mode"]
            }
        },
        {
            "name": "list_keys",
            "description": "활성 클립(활성 레이어가 있으면 그 레이어)의 본별 키 시간과 키 종류(key, breakdown, extreme)를 돌려줍니다. bones로 본 이름이나 본 인덱스 목록을 주면 그 본만 봅니다. 이름이 같은 본이 둘 있으면 뒤의 본은 \"이름#인덱스\"로 나오니, 그 본만 보려면 인덱스를 주세요. 키 종류는 재생에 영향이 없고, 동작의 주 포즈(key), 사이 포즈(breakdown), 가장 멀리 간 지점(extreme)을 구분해 읽기 쉽게 합니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "bones": { "type": "array", "items": { "type": ["string", "integer"] } }
                }
            }
        },
        {
            "name": "set_key_kind",
            "description": "time(초)에 있는 키의 종류를 정합니다. bones를 생략하면 그 시간에 키가 있는 모든 본에 적용합니다. key: 보통 키, breakdown: 두 주 포즈 사이 모양을 잡는 사이 키, extreme: 점프 꼭대기나 휘두름 끝처럼 가장 멀리 간 지점. 재생과 내보내기는 바뀌지 않고, 타임라인 색과 list_keys에 보이며 프로젝트에 저장됩니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "time": { "type": "number" },
                    "kind": { "type": "string", "enum": ["key", "breakdown", "extreme"] },
                    "bones": { "type": "array", "items": { "type": "string" } }
                },
                "required": ["time", "kind"]
            }
        },
        {
            "name": "retime_segments",
            "description": "구간별 배속(start, end, speed)을 적용합니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "segments": { "type": "array", "items": { "type": "object" } }
                },
                "required": ["segments"]
            }
        },
        {
            "name": "check_loop",
            "description": "클립 시작과 끝 포즈의 연속성(위치/회전 오차)을 검사합니다.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "make_seamless_loop",
            "description": "클립 마지막 구간을 시작 포즈로 부드럽게 블렌딩해 루프 오차를 제거합니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "blend_time": { "type": "number" }
                }
            }
        },
        {
            "name": "make_in_place",
            "description": "골반/루트의 수평 이동(X/Z, 선택 시 Y)을 첫 프레임 위치로 고정해 제자리 모션으로 만듭니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "lock_y": { "type": "boolean" }
                }
            }
        },
        {
            "name": "undo",
            "description": "마지막 편집 작업을 실행 취소합니다.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "redo",
            "description": "취소한 편집 작업을 다시 실행합니다.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "capture_viewport",
            "description": "현재 포즈와 뷰포트를 PNG 스크린샷으로 저장합니다. times를 주면 그 시간들을 한 장의 비교 시트(왼쪽 위부터 행 순서)로 찍습니다. view는 캐릭터가 보는 방향 기준 카메라이며 yaw보다 우선합니다. 정지 그림 한 장으로 움직임을 읽으려면: trail에 본 이름이나 \"tip\"·\"butt\"(쥔 무기의 양 끝)를 주면 그 점이 지나는 길이 그려지고 프레임마다 눈금이 찍힙니다(눈금 간격이 넓으면 빠른 구간, 긴 눈금은 5프레임마다, 흐린 쪽이 시작). trail_range [시작, 끝]으로 구간을 좁힙니다. ghosts에 시각들을 주면 그 순간의 뼈대와 무기가 옅게 겹쳐 그려집니다. target {distance, angle, height:[최저,최고], radius}는 적이 서 있는 자리를 빨간 기둥으로 세웁니다(시작 위치에서 m, 오른쪽 +도, 뒤는 180). 결과의 legend가 색의 뜻입니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "times": { "type": "array", "items": { "type": "number" } },
                    "view": { "type": "string", "enum": ["front", "back", "left", "right", "three_quarter"] },
                    "yaw": { "type": "number" },
                    "pitch": { "type": "number" },
                    "bones": { "type": "boolean" },
                    "silhouette": { "type": "boolean" },
                    "trail": { "type": "array", "items": { "type": "string" } },
                    "trail_range": { "type": "array", "items": { "type": "number" } },
                    "ghosts": { "type": "array", "items": { "type": "number" } },
                    "target": { "type": "object" },
                    "width": { "type": "integer" },
                    "height": { "type": "integer" }
                },
                "required": ["path"]
            }
        },
        {
            "name": "export_glb",
            "description": "현재 모델과 베이크된 애니메이션을 GLB 파일로 내보냅니다.",
            "inputSchema": {
                "type": "object",
                "properties": { "path": { "type": "string" } },
                "required": ["path"]
            }
        },
        {
            "name": "export_fbx",
            "description": "Blender 5.2 CLI를 통해 UE/Unity 프리셋 FBX 파일로 내보냅니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "preset": { "type": "string", "enum": ["unreal", "unity"] }
                },
                "required": ["path"]
            }
        },
        {
            "name": "list_presets",
            "description": "내부 프리셋 라이브러리에 저장된 메시·애니메이션 프리셋 목록을 조회합니다.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "save_mesh_preset",
            "description": "현재 캐릭터 메시(애니메이션 제외)를 내부 프리셋 라이브러리에 저장합니다.",
            "inputSchema": {
                "type": "object",
                "properties": { "name": { "type": "string" } }
            }
        },
        {
            "name": "save_anim_preset",
            "description": "현재 활성 애니메이션 클립(메시 제외)을 내부 프리셋 라이브러리에 저장합니다.",
            "inputSchema": {
                "type": "object",
                "properties": { "name": { "type": "string" } }
            }
        },
        {
            "name": "apply_anim_preset",
            "description": "저장된 애니메이션 프리셋을 현재 캐릭터에 적용합니다(스켈레톤이 다르면 자동 리타게팅, stitch=true 시 크로스페이드 이어붙이기).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": { "type": "string" },
                    "stitch": { "type": "boolean" },
                    "crossfade_sec": { "type": "number" },
                    "align_root_xz": { "type": "boolean" },
                    "align_root_yaw": { "type": "boolean" }
                },
                "required": ["id"]
            }
        },
        {
            "name": "auto_foot_lock",
            "description": "활성 클립의 발 접지 구간을 자동 탐지하고 2-Bone IK로 일괄 고정(Foot-Lock)합니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "floor_y": { "type": "number" },
                    "height_threshold": { "type": "number" },
                    "speed_threshold": { "type": "number" },
                    "min_duration": { "type": "number" },
                    "blend_time": { "type": "number" }
                }
            }
        },
        {
            "name": "retarget_anim",
            "description": "외부 FBX/GLB 애니메이션을 불러와 현재 캐릭터 스켈레톤에 자동 매핑·리타게팅합니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "scale_root_translation": { "type": "boolean" },
                    "preserve_target_bone_lengths": { "type": "boolean" },
                    "root_scale_override": { "type": "number" }
                },
                "required": ["path"]
            }
        },
        {
            "name": "select_clip",
            "description": "활성 클립을 인덱스로 바꿉니다. 편집·내보내기 대상이 바뀝니다.",
            "inputSchema": {
                "type": "object",
                "properties": { "index": { "type": "integer" } },
                "required": ["index"]
            }
        },
        {
            "name": "duplicate_clip",
            "description": "클립(기본: 활성 클립)을 복제해 새 활성 클립으로 만듭니다.",
            "inputSchema": {
                "type": "object",
                "properties": { "index": { "type": "integer" }, "name": { "type": "string" } }
            }
        },
        {
            "name": "rename_clip",
            "description": "클립(기본: 활성 클립) 이름을 바꿉니다. 내보낸 파일의 애니메이션 이름이 됩니다.",
            "inputSchema": {
                "type": "object",
                "properties": { "index": { "type": "integer" }, "name": { "type": "string" } },
                "required": ["name"]
            }
        },
        {
            "name": "sample_bone_curve",
            "description": "활성 클립에서 본(들)의 월드 위치와 로컬 회전을 구간 동안 한 번에 뽑습니다. step 기본값은 1프레임입니다. 소품이 붙어 있으면 무기 끝(tip)과 자루 끝(butt)의 월드 궤적도 prop에 담습니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "bone": {},
                    "bones": { "type": "array" },
                    "start_time": { "type": "number" },
                    "end_time": { "type": "number" },
                    "step": { "type": "number" }
                }
            }
        },
        {
            "name": "copy_range",
            "description": "활성 클립의 start_time~end_time 구간을 복사해 insert_at 시간에 끼워 넣고, 뒤쪽을 그만큼 밉니다. blend_sec 동안 이어 붙입니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "start_time": { "type": "number" },
                    "end_time": { "type": "number" },
                    "insert_at": { "type": "number" },
                    "blend_sec": { "type": "number" }
                },
                "required": ["start_time", "end_time", "insert_at"]
            }
        },
        {
            "name": "compose_motion",
            "description": "계획(plan)으로 전신 공격 동작을 만듭니다. 자세·발 디딤·타이밍만 정하면 곡선, 부위별 시간차, 관성, 발 접지, 착지 충격은 계산됩니다. 활성 클립의 start_time 자세에서 출발하고, 같은 name으로 다시 부르면 그 클립을 바꿉니다. 좌표는 시작 자세 기준 오른쪽/위/앞(m), 회전은 도(오른쪽으로 돌 때 +). 키는 [시간, 값...] 또는 [시간, \"start\"](시작 자세 값), [시간, \"end\"](끝 자세 값). 항목: duration, pelvis[t,오른쪽,위,앞] 추가 이동, weight[t,w] 체중(0 왼발~1 오른발), hips[t,회전,앞숙임,오른기울기], chest(같은 형식, 월드 기준), look[t,방위,고도], hand·offhand[t,오른쪽,위,앞] 어깨 기준 가슴 방향 좌표, weapon[t,방위,고도] 가슴 기준 방위, weapon_end(tip/butt) 때리는 쪽, steps[{foot,lift,plant,to:[오른쪽,앞],turn,height,via:[오른쪽,앞]}] to는 그 발의 시작 위치 기준이거나 \"end\"(끝 자세 자리), via는 거쳐 갈 곳, pivots[{foot,from,until,turn}] 발 회전은 모두 시작 자세 기준 절대값, end{turn,move:[오른쪽,앞]} 끝날 때 몸이 돌아선 각도와 옮겨 간 거리(root_motion을 켜면 루트가 따라감), heft(무기 무게감 1=보통, 끌려오다 뻗어 나가는 정도), aim(\"chest\" 기본, \"front\"는 hand와 weapon을 시작 정면 기준으로 읽어 가슴이 돌아도 찌르는 선이 곧음), root_motion, overlap(겹침 1=보통), life(잔움직임 1=보통), body_limits(true 또는 check_body_limits의 limits와 같은 덮어쓰기. 켜면 허리가 감기는 만큼만 골반이 앞서고 나머지는 골반이 가슴을 따라 돌며, 발목이 꺾이는 만큼만 발바닥이 붙고 뒤꿈치가 들리며, 골반이 확 튀어 옮겨 가는 구간은 완만하게 펴지고, 고개는 목 한계까지만 돕니다. 가슴·손·무기의 키와 박자는 그대로입니다. 엔진이 못 푼 자세는 warnings로, 남은 수치는 report.body의 out_of_range, too_sudden(확 튀는 구간 수, 0이 정상), sideways_drive_g로 돌아옵니다. 근력과 가속은 사람 기준이 아니라 넉넉한 기준(strength 8, friction 4)으로 봅니다), target(적이 서 있는 자리 {distance(시작 위치에서 m), angle(오른쪽 +도, 뒤는 180), height:[최저,최고], radius}. 주면 look에 [시간, \"target\"] 키를 쓸 수 있어 고개가 그쪽을 보고(그 시각에 가슴이 향한 쪽에서 가까운 어깨 너머로 돌아봄. 목이 도는 만큼만 돌므로 뒤쪽이면 chest·hips도 돌려야 보이고, 처음에 고개와 가슴이 보는 방향은 report.start_pose의 head_facing·chest_facing), 결과의 intent로 review_intent의 의도 되읽기가 함께 오고, report.strike로 무기의 때리는 끝이 빠르게 지나며 적에게 가장 가까웠던 시각 time, 모자란 거리 gap(0이면 닿음), 그때 속도 end_speed와 높이 height가 돌아옵니다), strike(맞히려는 시각(초) 또는 {time, window}. 그 시각 ±window(기본 0.1초) 안에 닿지 않으면 경고하고, refine_motion이 hits 없이도 이것을 판정으로 씁니다). 처음이면 animation_guide를 먼저 읽고, 만든 뒤에는 review_intent로 의도가 보이는지 확인하세요. 결과의 report.warnings와 quality.metrics의 advice를 보고 계획을 고쳐 다시 부르세요. 요령: 타격 전 두 걸음, 마지막 발은 타격 0~5프레임 뒤 착지, 준비 중 멈추지 않기, 타격 때 상체 40~50도 숙임, 골반을 15~30% 낮춤, 휘두르기는 무기를 뒤에 끌다가 타격 때 팔을 다 펴고 끝나면 팔꿈치를 접어 거두기, 몸 회전은 타격 직전부터 늦춰서 무기가 손목 한계까지 바깥으로 뻗으며 닿게 하기(계속 빨라지면 무기가 팔과 직각인 채 지나가 닿는 거리가 짧음), 뒤를 치면 end.turn으로 뒤를 본 채 끝내기, 찌르기는 물러나지 않고 체중을 뒷발에서 앞발로 쏟기. keep_clear는 몸과 겹치면 안 되는 물건(refine_motion과 같은 형식, 예: 방패)이며 몸, 무기, 팔다리의 겹침은 항상 검사해 경고로 알려 줍니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "base_clip": { "type": "integer" },
                    "plan": { "type": "object" },
                    "keep_clear": { "type": "array", "items": { "type": "object" } }
                },
                "required": ["plan"]
            }
        },
        {
            "name": "refine_motion",
            "description": "compose_motion의 계획 수치를 조금씩 바꿔 보며 자동으로 다듬습니다(키 개수와 순서는 그대로, 원래 값에서 멀어지면 감점). 품질 점수와 경고에 더해 목표를 줄 수 있습니다. hits: 판정마다 {from, until(초), distances(시작 위치에서 m), angles(오른쪽 +도, 기본 0), part(때리는 끝에서부터 무기의 몇 할이 판정인지), radius, thrust(찌르기면 true), height:[최저,최고]}. keep_clear: 무기가 닿으면 안 되는 물건 {bone, path, offset_translation, offset_rotation_deg, offset_scale}(예: 방패). seconds(기본 12, 최대 20), keep(의도 유지 강도, 기본 1), seed. hits를 주지 않았고 plan에 target과 strike가 있으면 그것이 판정이 됩니다. hits를 직접 줄 때는 시간과 거리를 compose_motion의 report.strike나 무기 궤적(sample_bone_curve의 prop)에서 읽어 맞추세요. 틀린 목표를 주면 점수는 올라도 동작이 망가집니다. 다듬은 plan과 hit_coverage, guard_gap을 돌려주니, 포즈를 capture_viewport로 확인하고 이상하면 계획을 고쳐 다시 부르세요.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "base_clip": { "type": "integer" },
                    "plan": { "type": "object" },
                    "hits": { "type": "array", "items": { "type": "object" } },
                    "keep_clear": { "type": "array", "items": { "type": "object" } },
                    "seconds": { "type": "number" },
                    "keep": { "type": "number" },
                    "seed": { "type": "integer" }
                },
                "required": ["plan"]
            }
        },
        {
            "name": "score_motion",
            "description": "활성 클립을 근접 공격 동작으로 보고 0~100점으로 채점합니다. 기준은 상용 액션 게임의 사람형 공격 905개 분포(중앙값 93점, 하위 10%가 76점)입니다. size(크기), weight(체중 이동), flow(흐름), tempo(박자), contact(접지) 묶음 점수와, 기준을 벗어난 지표마다 고칠 방법을 돌려줍니다. weapon_end는 때리는 쪽, hit_start/hit_end(초)는 판정 구간(없으면 무기가 가장 빠른 순간)입니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "weapon_end": { "type": "string", "enum": ["tip", "butt"] },
                    "hit_start": { "type": "number" },
                    "hit_end": { "type": "number" }
                }
            }
        },
        {
            "name": "animation_guide",
            "description": "공격 동작을 만들기 전에 먼저 읽는 안내서입니다. 의도에서 출발해 동작을 짜는 순서(왜 치는가 → 장면 나누기 → 계획 → 그림과 수치로 되읽기), 부위별로 따져야 할 것(시선, 준비와 타격의 박자, 무게 싣기, 힘의 순서, 뻗기, 타격 뒤)과 각각을 plan의 어느 항목으로 만드는지, 어느 도구로 확인하는지를 돌려줍니다. 처음 동작을 만들 때, 그리고 review_intent가 약하다고 한 항목을 고칠 때 읽으세요.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "review_intent",
            "description": "활성 클립을 공격으로 읽어, 의도가 보이는지 항목별로 돌려줍니다(읽기 전용). target {distance, angle, height:[최저,최고], radius}는 적이 서 있는 자리(시작 위치에서 m, 오른쪽 +도, 뒤는 180)이고, 없으면 무기 끝이 가장 빠른 곳을 적의 자리로 봅니다. 보는 것: 시선(치기 전에 고개가 적을 찾는가), 함께 움직임(고개만 먼저 돌고 몸이 멈춰 있지 않은가, 준비 동안 팔·가슴·골반이 겹쳐 움직이는가), 준비와 타격의 박자(준비는 길고 느리게, 타격은 짧고 빠르게, 반대로 감았다가 치는가), 무게 싣기(무게중심이 적 쪽으로 넘어가며 치는가), 힘의 순서(골반 → 가슴 → 손 → 무기 끝), 뻗기와 닿기(맞는 순간 팔이 펴지고 무기가 적에게 닿는가), 타격 뒤(지나쳐 흐르는가, 친 뒤에도 보는가), 끝 자세. 결과: summary, checks[{about, verdict(좋음·약함·없음·참고), found(잰 값), fix(plan에서 고칠 곳)}], beats[{time, name}](준비 시작, 가장 깊이 감김, 타격 시작, 타격, 회복 끝 등. add_marker의 markers에 그대로 넘기면 타임라인에 찍힘), numbers. 기준값은 경험칙이라, 약함이 나오면 capture_viewport(trail·ghosts·target)로 그 시각을 직접 보고 판단하세요. weapon_end는 때리는 쪽(tip 또는 butt).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "target": { "type": "object" },
                    "weapon_end": { "type": "string", "enum": ["tip", "butt"] }
                }
            }
        },
        {
            "name": "read_pose_as_plan",
            "description": "자세 하나를 compose_motion 계획의 숫자로 읽습니다(읽기 전용). 사람이 앱에서 손으로 고친 자세를 계획에 옮길 때 씁니다. time을 주면 활성 클립의 그 시각, 안 주면 지금 화면의 자세입니다. 기준은 그 클립의 0초 자세입니다. pose: pelvis, weight, hips, chest, look, hand, offhand, weapon, hand_from_front, weapon_from_front(aim이 front인 계획용), 두 발의 to·turn·height. compare_clip(클립 인덱스)을 주면 그 클립의 같은 시각과의 차이 delta도 돌려줍니다. 엔진은 키에 관성과 지연을 더하므로, 고친 클립을 읽고 compare_clip에 고치기 전 클립(같은 계획으로 다시 만든 것)을 주어 나온 delta를 그 시각의 키에 더하는 것이 정확합니다. 회전은 0초부터 이어서 세므로 190도가 -170도로 읽히지 않습니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "time": { "type": "number" },
                    "compare_clip": { "type": "integer" },
                    "weapon_end": { "type": "string", "enum": ["tip", "butt"] }
                }
            }
        },
        {
            "name": "list_markers",
            "description": "활성 클립의 타임라인 마커(시각과 이름)를 읽습니다(읽기 전용). 사람이 앱에서 '0.8초 손목 이상함'처럼 고칠 곳을 마커 이름으로 적어 두면 여기서 읽을 수 있습니다.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "add_marker",
            "description": "활성 클립의 타임라인에 마커를 찍습니다. time과 name 하나, 또는 markers: [{time, name}] 여러 개. 같은 이름의 마커가 있으면 옮깁니다. review_intent의 beats를 markers로 넘기면 준비·타격·회복 구간이 앱의 타임라인에 보입니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "time": { "type": "number" },
                    "name": { "type": "string" },
                    "markers": { "type": "array", "items": { "type": "object" } }
                }
            }
        },
        {
            "name": "check_body_limits",
            "description": "활성 클립이 사람 몸으로 할 수 있는 동작인지 검사합니다. 관절 가동범위(굽힘·벌림·비틀림, 무릎이 펴지면 고관절이 덜 올라가는 것처럼 근육으로 묶인 범위 포함), 관절 속도, 필요한 근력(팔·허리, 무기 무게 포함), 몸 전체 가속(발 마찰), 뼈 길이를 봅니다. findings는 심한 순서이고(kind: range 가동범위, speed, strength, body, bone, 그리고 rig), peaks는 관절별 최댓값입니다(lean: 앞·바깥·뒤·안쪽 도, twist: 안·바깥 도, speed: 꺾기·비틀기 도/초, torque: 굽히기·비틀기 N·m). kind가 rig인 항목(쇄골, 팔꿈치·무릎이 꺾이는 방향, 팔·다리 뼈 자체의 비틀림, 발끝 안팎)은 리그가 뼈를 어떻게 굴리느냐에 달려 실제 모션 캡처도 넘는 참고값이니, 그 부위 메시가 꼬여 보일 때만 보세요. 붙어 있는 소품은 그 손이 쥔 무기로 봅니다. limits로 기본값을 일부만 바꿀 수 있고(예: {\"wrist_grip\":[30,20,30,27], \"strength\":1, \"weapon_kg\":3, \"body_kg\":90, \"slack_deg\":5, \"knee\":{\"swing\":[0,10,150,10]}}), show_limits로 쓰인 값 전체를 봅니다. 가동범위 기본값은 건강한 젊은 성인입니다. 힘 쪽은 일부러 넉넉합니다: strength 기본 8(관절 속도·근력 한계를 사람의 8배로), friction 기본 4(발이 바닥을 미는 힘을 4배로). 게임 공격은 사람보다 몇 배 세게 만드는 것이 보통이라, 확 튀는 구간만 speed·strength·body로 잡습니다. 사람 기준으로 보려면 limits에 {\"strength\":1, \"friction\":1}을 주세요.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "limits": { "type": "object" },
                    "show_limits": { "type": "boolean" },
                    "start_time": { "type": "number" },
                    "end_time": { "type": "number" }
                }
            }
        },
        {
            "name": "apply_body_limits",
            "description": "가동범위를 벗어난 관절을 한계 안으로 되돌리고 늘어난 뼈를 원래 길이로 맞춰 새 Override 레이어(Body Limits)에 굽습니다. 속도와 근력은 고치지 않습니다(박자를 바꿔야 하는 문제). rig 항목도 건드리지 않습니다. 관절만 돌려놓으므로 손·발 위치가 움직이며, 얼마나 움직였는지 baked.moved(m)로 알려 줍니다. 몇 cm면 그대로 써도 되지만, 수십 cm 이상이면 동작의 뜻(무기 궤적, 디딘 발)이 바뀐 것이니 굽지 말고 동작을 다시 짜세요(허리 대신 골반과 발로 돌기 등). 고칠 곳이 없으면 baked는 null입니다. 인자는 check_body_limits와 같습니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "limits": { "type": "object" },
                    "start_time": { "type": "number" },
                    "end_time": { "type": "number" }
                }
            }
        },
        {
            "name": "attach_prop",
            "description": "무기·소품을 본에 붙입니다. path(GLB/FBX) 또는 builtin(sword, greatsword, staff). 캡처에 보이고 프로젝트에 저장됩니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "bone": {},
                    "path": { "type": "string" },
                    "builtin": { "type": "string", "enum": ["sword", "greatsword", "staff"] },
                    "offset_translation": { "type": "array", "items": { "type": "number" } },
                    "offset_rotation_deg": { "type": "array", "items": { "type": "number" } },
                    "offset_scale": { "type": "array", "items": { "type": "number" } }
                },
                "required": ["bone"]
            }
        },
        {
            "name": "detach_prop",
            "description": "붙어 있는 소품을 뗍니다.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "stitch_clips",
            "description": "두 클립(clip_a -> clip_b)을 크로스페이드와 루트 XZ/Yaw 정렬로 이어 새 클립을 생성합니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "clip_a": { "type": "integer" },
                    "clip_b": { "type": "integer" },
                    "crossfade_sec": { "type": "number" },
                    "align_root_xz": { "type": "boolean" },
                    "align_root_yaw": { "type": "boolean" }
                },
                "required": ["clip_a", "clip_b"]
            }
        },
        {
            "name": "bake_spring_physics",
            "description": "선택한 본 체인에 스프링 물리 시뮬레이션을 계산해 비파괴 Override 레이어로 베이크합니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "bones": { "type": "array" },
                    "stiffness": { "type": "number" },
                    "damping": { "type": "number" },
                    "gravity_y": { "type": "number" },
                    "wind_strength": { "type": "number" },
                    "start_time": { "type": "number" },
                    "end_time": { "type": "number" },
                    "blend_sec": { "type": "number" }
                }
            }
        }
    ])
}

fn handle_jsonrpc_message(session: &mut AnimSession, msg: &Value, next_rpc_id: &mut u64) -> Option<Value> {
    let id = msg.get("id").cloned();
    let method = msg.get("method").and_then(|v| v.as_str()).unwrap_or("");
    let params = msg.get("params").cloned().unwrap_or_else(|| json!({}));

    // Notifications without `id` do not expect a JSON-RPC response
    let id = id?;

    match method {
        "initialize" => Some(json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "protocolVersion": "2024-11-05",
                "capabilities": { "tools": {} },
                "serverInfo": { "name": "animstudio-mcp", "version": env!("CARGO_PKG_VERSION") }
            }
        })),
        "ping" => Some(json!({ "jsonrpc": "2.0", "id": id, "result": {} })),
        "tools/list" => Some(json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": { "tools": tool_definitions() }
        })),
        "tools/call" => {
            let tool_name = params
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let args = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));

            *next_rpc_id += 1;
            let rpc_req = RpcRequest {
                id: *next_rpc_id,
                method: tool_name.clone(),
                params: args.clone(),
            };

            if tool_name == "animation_guide" {
                return Some(json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": { "content": [{ "type": "text", "text": GUIDE }], "isError": false }
                }));
            }
            let call_res = match try_forward_to_gui(&rpc_req) {
                GuiForward::Replied(gui_resp) if gui_resp.ok => Ok(gui_resp.result),
                GuiForward::Replied(gui_resp) => {
                    Err(gui_resp.error.unwrap_or_else(|| "GUI RPC 오류".to_string()))
                }
                GuiForward::Failed(e) => Err(e),
                GuiForward::NotRunning if tool_name == "capture_viewport" => {
                    capture_headless(session, &args)
                }
                GuiForward::NotRunning => session.execute_rpc(&tool_name, &args),
            };

            let payload = match call_res {
                Ok(val) => json!({
                    "content": [{ "type": "text", "text": serde_json::to_string_pretty(&val).unwrap_or_default() }],
                    "isError": false
                }),
                Err(err) => json!({
                    "content": [{ "type": "text", "text": err }],
                    "isError": true
                }),
            };

            Some(json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": payload
            }))
        }
        _ => Some(json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": -32601, "message": format!("Method not found: {method}") }
        })),
    }
}

fn main() {
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    let mut session = AnimSession::default();
    let mut next_rpc_id = 0_u64;

    for line in stdin.lock().lines() {
        let Ok(line) = line else {
            break;
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Ok(msg) = serde_json::from_str::<Value>(trimmed) {
            if let Some(resp) = handle_jsonrpc_message(&mut session, &msg, &mut next_rpc_id) {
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

    #[test]
    fn mcp_jsonrpc_workflow_headless() {
        // Never reach a real AnimStudio window: it would load the test model over the user's work.
        std::env::set_var("ANIMSTUDIO_RPC_PORT", "1");
        let mut session = AnimSession::default();
        let mut next_id = 0;

        let init = handle_jsonrpc_message(
            &mut session,
            &json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {} }),
            &mut next_id,
        )
        .unwrap();
        assert_eq!(init["result"]["serverInfo"]["name"], "animstudio-mcp");
        assert_eq!(init["result"]["serverInfo"]["version"], env!("CARGO_PKG_VERSION"));

        let tools = handle_jsonrpc_message(
            &mut session,
            &json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
            &mut next_id,
        )
        .unwrap();
        assert!(tools["result"]["tools"].as_array().unwrap().len() >= 20);

        // The guide is answered here, with no model loaded and no app running.
        let guide = handle_jsonrpc_message(
            &mut session,
            &json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": { "name": "animation_guide", "arguments": {} } }),
            &mut next_id,
        )
        .unwrap();
        assert!(guide["result"]["content"][0]["text"].as_str().unwrap().contains("review_intent"));

        let glb = Path::new(r"D:\3dmaking\outputs\heavenly_demon_motion\HeavenlyDemon_motions.glb");
        if !glb.exists() {
            return;
        }

        let load_res = handle_jsonrpc_message(
            &mut session,
            &json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": { "name": "load_model", "arguments": { "path": glb.to_string_lossy() } }
            }),
            &mut next_id,
        )
        .unwrap();
        assert_eq!(load_res["result"]["isError"], false);

        let layer_res = handle_jsonrpc_message(
            &mut session,
            &json!({
                "jsonrpc": "2.0",
                "id": 4,
                "method": "tools/call",
                "params": { "name": "add_layer", "arguments": { "name": "mcp_fix", "mode": "additive" } }
            }),
            &mut next_id,
        )
        .unwrap();
        assert_eq!(layer_res["result"]["isError"], false);

        let ik_res = handle_jsonrpc_message(
            &mut session,
            &json!({
                "jsonrpc": "2.0",
                "id": 5,
                "method": "tools/call",
                "params": {
                    "name": "solve_ik",
                    "arguments": { "end_bone": "hand_l", "target_world": [0.35, 1.35, 0.25] }
                }
            }),
            &mut next_id,
        )
        .unwrap();
        assert_eq!(ik_res["result"]["isError"], false);

        let undo_res = handle_jsonrpc_message(
            &mut session,
            &json!({
                "jsonrpc": "2.0",
                "id": 6,
                "method": "tools/call",
                "params": { "name": "undo", "arguments": {} }
            }),
            &mut next_id,
        )
        .unwrap();
        assert_eq!(undo_res["result"]["isError"], false);
    }
}
