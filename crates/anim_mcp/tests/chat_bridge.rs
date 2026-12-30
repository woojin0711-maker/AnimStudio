use anim_core::tools::bridge::{self, Frame, Reply};
use serde_json::{json, Value};
use std::{
    io::{BufReader, Write},
    net::TcpListener,
    process::{Command, Stdio},
    time::Duration,
};

#[test]
fn standalone_bridge_round_trip_and_cancel() {
    let socket = TcpListener::bind("127.0.0.1:0").unwrap();
    let token = "ab".repeat(32);
    let mut child = Command::new(env!("CARGO_BIN_EXE_anim_mcp"))
        .arg("--chat-bridge")
        .env("ANIMSTUDIO_CHAT_TOKEN", &token)
        .env(
            "ANIMSTUDIO_RPC_PORT",
            socket.local_addr().unwrap().port().to_string(),
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap());
    let (mut peer, _) = socket.accept().unwrap();
    peer.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut reader = BufReader::new(peer.try_clone().unwrap());
    let hello = bridge::line(&mut reader, 1024).unwrap();
    assert!(
        matches!(serde_json::from_str::<Frame>(hello.strip_prefix(bridge::PREFIX).unwrap()).unwrap(),Frame::Hello{token:t,..} if t==token)
    );
    writeln!(
        peer,
        "{}",
        serde_json::to_string(&Reply {
            seq: 0,
            ok: true,
            value: Value::Null
        })
        .unwrap()
    )
    .unwrap();
    for (i, m) in ["initialize", "tools/list", "tools/call"]
        .iter()
        .enumerate()
    {
        writeln!(input,"{}",json!({"jsonrpc":"2.0","id":i,"method":m,"params":{"name":"get_scene_info","arguments":{}}})).unwrap();
        if i == 2 {
            assert!(matches!(
                serde_json::from_str::<Frame>(&bridge::line(&mut reader, 1024).unwrap()).unwrap(),
                Frame::Call { seq: 1, .. }
            ));
            writeln!(
                peer,
                "{}",
                serde_json::to_string(&Reply {
                    seq: 1,
                    ok: true,
                    value: json!({"room":"fixture","issues":["x".repeat(500*1024)]})
                })
                .unwrap()
            )
            .unwrap();
        }
        let v: Value =
            serde_json::from_str(&bridge::line(&mut output, 1024 * 1024).unwrap()).unwrap();
        assert_eq!(v["id"], i);
        if i == 1 {
            let catalog = v["result"]["tools"].as_array().unwrap();
            assert_eq!(catalog.len(), 130);
            assert!(catalog
                .iter()
                .filter(|t| !anim_core::session::is_room_tool(t["name"].as_str().unwrap()))
                .all(|t| t["inputSchema"]["properties"]["scene"]["type"] == "string"));
        }
        if i == 2 {
            let text = v["result"]["content"][0]["text"].as_str().unwrap();
            let report: Value = serde_json::from_str(text).unwrap();
            assert_eq!(report["room"], "fixture");
            assert_eq!(report["issues"][0].as_str().unwrap().len(), 500 * 1024);
        }
    }
    writeln!(input, "{}", json!({"method":"notifications/cancelled"})).unwrap();
    assert!(matches!(
        serde_json::from_str::<Frame>(&bridge::line(&mut reader, 1024).unwrap()).unwrap(),
        Frame::Cancel
    ));
    assert!(child.wait().unwrap().success());
}
#[test]
fn bridge_cannot_fall_back_or_mix_contract() {
    for (flags, code) in [
        (vec!["--chat-bridge"], 1),
        (vec!["--chat-bridge", "--verify"], 2),
    ] {
        let status = Command::new(env!("CARGO_BIN_EXE_anim_mcp"))
            .args(flags)
            .env_remove("ANIMSTUDIO_CHAT_TOKEN")
            .env("ANIMSTUDIO_RPC_PORT", "1")
            .output()
            .unwrap();
        assert_eq!(status.status.code(), Some(code));
        assert!(status.stdout.is_empty());
    }
}
