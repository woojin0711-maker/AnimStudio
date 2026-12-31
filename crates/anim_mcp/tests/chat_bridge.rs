use anim_core::tools::bridge::{self, Frame, Reply};
use serde_json::{json, Value};
use std::{
    io::{BufReader, Write},
    net::{TcpListener, TcpStream},
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    time::Duration,
};

fn start() -> (
    Child,
    ChildStdin,
    BufReader<ChildStdout>,
    TcpStream,
    BufReader<TcpStream>,
) {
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
    let input = child.stdin.take().unwrap();
    let output = BufReader::new(child.stdout.take().unwrap());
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
    (child, input, output, peer, reader)
}

#[test]
fn standalone_bridge_round_trip_and_cancel() {
    let (mut child, mut input, mut output, mut peer, mut reader) = start();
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
    drop(input);
    assert!(matches!(
        serde_json::from_str::<Frame>(&bridge::line(&mut reader, 1024).unwrap()).unwrap(),
        Frame::Cancel
    ));
    assert!(child.wait().unwrap().success());
}

fn call(input: &mut ChildStdin, id: Value) {
    writeln!(input, "{}", json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":"attack_profile","arguments":{"request":id}}})).unwrap();
}

fn next_call(reader: &mut BufReader<TcpStream>, expected: u64, id: Value) {
    let frame = bridge::line(reader, 1024).unwrap();
    assert!(matches!(serde_json::from_str::<Frame>(&frame).unwrap(),
        Frame::Call {seq, args, ..} if seq == expected && args["request"] == id));
}

fn answer(peer: &mut TcpStream, seq: u64) {
    writeln!(peer, "{}", json!({"seq":seq,"ok":true,"value":"done"})).unwrap();
}

fn check_output(output: &mut BufReader<ChildStdout>, id: u64) {
    let response: Value = serde_json::from_str(&bridge::line(output, 1024).unwrap()).unwrap();
    assert_eq!(response["id"], id);
    assert_eq!(response["result"]["isError"], false);
    assert_eq!(response["result"]["content"][0]["text"], "\"done\"");
}

#[test]
fn first_tool_reply_after_5500ms_survives_handshake_timeout() {
    let (mut child, mut input, mut output, mut peer, mut reader) = start();
    call(&mut input, json!(1));
    next_call(&mut reader, 1, json!(1));
    std::thread::sleep(Duration::from_millis(5500));
    answer(&mut peer, 1);
    check_output(&mut output, 1);
    drop(input);
    assert!(child.wait().unwrap().success());
}

#[test]
fn blank_lines_and_pipelined_calls_survive_backpressure() {
    let (mut child, mut input, mut output, mut peer, mut reader) = start();
    writeln!(input, "\n \t").unwrap();
    for id in 1..=64 {
        call(&mut input, json!(id));
    }
    for id in 1..=64 {
        next_call(&mut reader, id, json!(id));
        answer(&mut peer, id);
        check_output(&mut output, id);
    }
    drop(input);
    assert!(child.wait().unwrap().success());
}

#[test]
fn cancellation_is_scoped_to_pending_and_running_ids() {
    let (mut child, mut input, mut output, mut peer, mut reader) = start();
    call(&mut input, json!(1));
    next_call(&mut reader, 1, json!(1));
    call(&mut input, json!("queued"));
    call(&mut input, json!("queued"));
    call(&mut input, json!(1));
    call(&mut input, json!(3));
    for id in [json!("queued"), json!(1), json!(4)] {
        writeln!(
            input,
            "{}",
            json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":id}})
        )
        .unwrap();
    }
    writeln!(input, "{}", json!({"method":"notifications/cancelled"})).unwrap();
    call(&mut input, json!(4));
    // The parse error confirms stdin has processed all cancellations before
    // the mock server releases the in-flight call.
    writeln!(input, "{{").unwrap();
    let error: Value = serde_json::from_str(&bridge::line(&mut output, 1024).unwrap()).unwrap();
    assert_eq!(error["error"]["code"], -32700);
    assert!(matches!(
        serde_json::from_str::<Frame>(&bridge::line(&mut reader, 1024).unwrap()).unwrap(),
        Frame::CancelCall { seq: 1 }
    ));
    answer(&mut peer, 1);
    for id in 3..=4 {
        next_call(&mut reader, id - 1, json!(id));
        answer(&mut peer, id - 1);
        check_output(&mut output, id);
    }
    drop(input);
    assert!(child.wait().unwrap().success());
}
#[test]
fn stdin_eof_cancels_in_flight_call() {
    let (mut child, mut input, _output, _peer, mut reader) = start();
    call(&mut input, json!(1));
    next_call(&mut reader, 1, json!(1));
    drop(input);
    assert!(matches!(
        serde_json::from_str::<Frame>(&bridge::line(&mut reader, 1024).unwrap()).unwrap(),
        Frame::Cancel
    ));
    for _ in 0..150 {
        if let Some(status) = child.try_wait().unwrap() {
            assert!(status.success());
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    child.kill().unwrap();
    child.wait().unwrap();
    panic!("bridge stayed blocked on the pending reply after EOF");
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

#[test]
fn broken_stdin_and_full_queue_do_not_wait_for_peer() {
    for tail in [
        b"partial".to_vec(),
        vec![255, 10],
        vec![b'a'; bridge::LIMIT + 1],
        vec![],
    ] {
        let (mut child, mut input, mut output, _peer, mut reader) = start();
        call(&mut input, json!(1));
        next_call(&mut reader, 1, json!(1));
        let at = std::time::Instant::now();
        if tail.is_empty() {
            for id in 2..=69 {
                call(&mut input, json!(id));
            }
            for id in 66..=69 {
                let err: Value =
                    serde_json::from_str(&bridge::line(&mut output, 1024).unwrap()).unwrap();
                assert_eq!(err["id"], id);
                assert_eq!(err["error"]["message"], "busy");
            }
        } else {
            input.write_all(&tail).unwrap();
        }
        drop(input);
        reader
            .get_ref()
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        assert!(matches!(
            serde_json::from_str::<Frame>(&bridge::line(&mut reader, 1024).unwrap()).unwrap(),
            Frame::Cancel
        ));
        while child.try_wait().unwrap().is_none() {
            if at.elapsed() >= Duration::from_secs(3) {
                let _ = child.kill();
                panic!("blocked on peer");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(at.elapsed() < Duration::from_secs(3));
    }
}

#[test]
fn cancel_running_then_dispatch_second_and_flush_unknown_method() {
    let (mut child, mut input, mut output, mut peer, mut reader) = start();
    call(&mut input, json!(1));
    next_call(&mut reader, 1, json!(1));
    writeln!(
        input,
        "{}",
        json!({"method":"notifications/cancelled","params":{"requestId":1}})
    )
    .unwrap();
    call(&mut input, json!(2));
    assert!(matches!(
        serde_json::from_str::<Frame>(&bridge::line(&mut reader, 1024).unwrap()).unwrap(),
        Frame::CancelCall { seq: 1 }
    ));
    writeln!(peer, "{}", json!({"seq":1,"ok":false,"value":"cancelled"})).unwrap();
    next_call(&mut reader, 2, json!(2));
    answer(&mut peer, 2);
    check_output(&mut output, 2);
    writeln!(input, "{}", json!({"method":"unknown","id":3})).unwrap();
    let response: Value = serde_json::from_str(&bridge::line(&mut output, 1024).unwrap()).unwrap();
    assert_eq!(response["id"], 3);
    assert_eq!(response["error"]["code"], -32601);
    drop(input);
    assert!(child.wait().unwrap().success());
}
