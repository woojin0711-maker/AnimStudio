#![recursion_limit = "256"]
use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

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
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(120)) else {
        return GuiForward::NotRunning;
    };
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

    let output = cmd
        .output()
        .map_err(|e| format!("anim_app 스냅샷 실행 실패({}): {e}", exe.display()))?;
    let _ = std::fs::remove_file(&tmp_proj);

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("스냅샷 캡처 실패: {stderr}"));
    }
    let times = if times.is_empty() { vec![session.play_time] } else { times };
    Ok(json!({ "path": out_path.display().to_string(), "times": times }))
}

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
            "description": "현재 활성 레이어에 본의 로컬 위치·회전(deg 또는 quat)·스케일 키를 찍습니다. rotate_by_deg는 지금 회전에 더하는 상대 회전이며, space가 character면 캐릭터가 보는 방향 기준으로 x+ 앞으로 숙임, y+ 왼쪽으로 돎, z+ 오른쪽으로 기욺입니다(world, local도 가능).",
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
                    "scale": { "type": "array", "items": { "type": "number" } }
                },
                "required": ["bone"]
            }
        },
        {
            "name": "solve_ik",
            "description": "2-Bone 또는 FABRIK IK로 끝점 본을 목표 월드 좌표로 맞추고 키를 찍습니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "end_bone": {},
                    "target_world": { "type": "array", "items": { "type": "number" } },
                    "pole_world": { "type": "array", "items": { "type": "number" } },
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
            "description": "지정 시간 구간 동안 손·발 본의 월드 좌표를 IK로 고정(Pin)해 미끄러짐을 없앱니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "bone": {},
                    "start_time": { "type": "number" },
                    "end_time": { "type": "number" },
                    "blend_time": { "type": "number" }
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
            "description": "현재 포즈와 뷰포트를 PNG 스크린샷으로 저장합니다. times를 주면 그 시간들을 한 장의 비교 시트(왼쪽 위부터 행 순서)로 찍습니다. view는 캐릭터가 보는 방향 기준 카메라이며 yaw보다 우선합니다.",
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
            "description": "활성 클립에서 본(들)의 월드 위치와 로컬 회전을 구간 동안 한 번에 뽑습니다. step 기본값은 1프레임입니다.",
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
