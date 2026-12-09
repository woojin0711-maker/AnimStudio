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

fn try_forward_to_gui(req: &RpcRequest) -> Option<RpcResponse> {
    let addr: SocketAddr = format!("127.0.0.1:{}", rpc_port()).parse().ok()?;
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_millis(120)).ok()?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
    let payload = serde_json::to_string(req).ok()?;
    writeln!(stream, "{payload}").ok()?;
    stream.flush().ok()?;

    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line).ok()?;
    serde_json::from_str::<RpcResponse>(line.trim()).ok()
}

fn capture_headless(session: &AnimSession, params: &Value) -> Result<Value, String> {
    let proj = session.to_project()?;
    let out_path = params["path"]
        .as_str()
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("animstudio_mcp_capture.png"));

    let tmp_proj = std::env::temp_dir().join(format!(
        "animstudio_mcp_{}.animproj.json",
        std::process::id()
    ));
    save_project(&tmp_proj, &proj).map_err(|e| e.to_string())?;

    let exe = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("anim_app.exe")))
        .filter(|p| p.exists())
        .unwrap_or_else(|| PathBuf::from("anim_app.exe"));

    let mut cmd = Command::new(&exe);
    cmd.arg("--project")
        .arg(&tmp_proj)
        .arg("--time")
        .arg(format!("{:.6}", session.play_time))
        .arg("--snapshot")
        .arg(&out_path);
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
    Ok(json!({ "path": out_path.display().to_string() }))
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
            "description": "현재 모델 스켈레톤에 외부 FBX/GLB 애니메이션 클립을 추가합니다.",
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
            "description": "이름 또는 인덱스로 본을 선택합니다.",
            "inputSchema": {
                "type": "object",
                "properties": { "bone": {} },
                "required": ["bone"]
            }
        },
        {
            "name": "get_bone_pose",
            "description": "본의 로컬 T/R/S와 월드 좌표를 조회합니다.",
            "inputSchema": { "type": "object", "properties": { "bone": {} } }
        },
        {
            "name": "set_bone_pose",
            "description": "현재 활성 레이어에 본의 로컬 위치·회전(deg 또는 quat)·스케일 키를 찍습니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "bone": {},
                    "time": { "type": "number" },
                    "translation": { "type": "array", "items": { "type": "number" } },
                    "rotation_deg": { "type": "array", "items": { "type": "number" } },
                    "rotation_quat": { "type": "array", "items": { "type": "number" } },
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
            "description": "현재 포즈와 뷰포트를 PNG 스크린샷으로 저장합니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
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
                "serverInfo": { "name": "animstudio-mcp", "version": "0.1.0" }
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

            let call_res = if let Some(gui_resp) = try_forward_to_gui(&rpc_req) {
                if gui_resp.ok {
                    Ok(gui_resp.result)
                } else {
                    Err(gui_resp.error.unwrap_or_else(|| "GUI RPC 오류".to_string()))
                }
            } else if tool_name == "capture_viewport" {
                capture_headless(session, &args)
            } else {
                session.execute_rpc(&tool_name, &args)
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
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn mcp_jsonrpc_workflow_headless() {
        let mut session = AnimSession::default();
        let mut next_id = 0;

        let init = handle_jsonrpc_message(
            &mut session,
            &json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {} }),
            &mut next_id,
        )
        .unwrap();
        assert_eq!(init["result"]["serverInfo"]["name"], "animstudio-mcp");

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
