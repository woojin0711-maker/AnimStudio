use crate::agent_chat::Bus;
use anim_core::tools::bridge::{self, Frame, Reply};
use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum State {
    Starting,
    Bound(SocketAddr),
    Failed,
}
struct Lease {
    token: Option<String>,
    bus: Bus,
}
type Access = Arc<Mutex<Option<Lease>>>;
use std::sync::mpsc::{self, Receiver, Sender};

use anim_core::{RpcRequest, RpcResponse};
use eframe::egui;

pub const DEFAULT_RPC_PORT: u16 = 18745;

pub fn rpc_port() -> u16 {
    std::env::var("ANIMSTUDIO_RPC_PORT")
        .ok()
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(DEFAULT_RPC_PORT)
}

pub struct PendingRpc {
    pub received: std::time::Instant,
    pub req: RpcRequest,
    pub reply: Sender<RpcResponse>,
}

impl PendingRpc {
    pub fn expiry(&self) -> Option<RpcResponse> {
        let budget = Duration::from_millis(self.req.patience_ms?);
        (self.received.elapsed() >= budget).then(|| RpcResponse {
            id: self.req.id,
            ok: false,
            result: serde_json::Value::Null,
            error: Some("대기 시간이 지나 요청을 실행하지 않았습니다.".into()),
        })
    }
}

pub struct RpcBridge {
    rx: Receiver<PendingRpc>,
    state: Arc<Mutex<State>>,
    lease: Access,
}

impl RpcBridge {
    pub fn state(&self) -> State {
        *self.state.lock().unwrap()
    }
    pub fn busy(&self) -> bool {
        self.lease.lock().unwrap().is_some()
    }
    pub fn authenticated(&self) -> bool {
        self.lease
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|session| session.token.is_none())
    }
    pub fn begin(&self, token: String, bus: Bus) -> Option<u16> {
        let State::Bound(addr) = self.state() else {
            return None;
        };
        let mut slot = self.lease.lock().unwrap();
        if slot.is_some() || addr.port() <= 1 || !bridge::valid_token(&token) {
            return None;
        }
        *slot = Some(Lease {
            token: Some(token),
            bus,
        });
        Some(addr.port())
    }
    pub fn end(&self) {
        self.lease.lock().unwrap().take();
    }
    pub fn start(ctx: egui::Context) -> Self {
        Self::bind(ctx, rpc_port())
    }
    fn bind(ctx: egui::Context, port: u16) -> Self {
        let state = Arc::new(Mutex::new(State::Starting));
        let lease: Access = Arc::default();
        let status = state.clone();
        let access = lease.clone();
        let (tx, rx) = mpsc::channel::<PendingRpc>();

        std::thread::spawn(move || {
            let addr = format!("127.0.0.1:{port}");
            // After "update and restart" the old process still holds the port for a moment;
            // giving up at once left the new app without MCP until a manual restart.
            let mut listener = TcpListener::bind(&addr);
            for _ in 0..100 {
                if listener.is_ok() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
                listener = TcpListener::bind(&addr);
            }
            let Ok(listener) = listener else {
                *status.lock().unwrap() = State::Failed;
                ctx.request_repaint();
                return;
            };
            *status.lock().unwrap() = listener
                .local_addr()
                .map(State::Bound)
                .unwrap_or(State::Failed);
            ctx.request_repaint();
            for stream in listener.incoming().flatten() {
                let tx_conn = tx.clone();
                let gate = access.clone();
                let ctx_conn = ctx.clone();
                std::thread::spawn(move || {
                    let Ok(reader_stream) = stream.try_clone() else {
                        return;
                    };
                    let mut reader = BufReader::new(reader_stream);
                    let mut writer = stream;
                    let mut line = String::new();

                    // Limit the handshake independently of the legacy RPC payload.
                    while std::io::Read::take(&mut reader, 16 * 1024 * 1024)
                        .read_line(&mut line)
                        .unwrap_or(0)
                        > 0
                    {
                        if !line.ends_with('\n') {
                            return;
                        }
                        if let Some(hello) = line.strip_prefix(bridge::PREFIX) {
                            if let Err(e) = serve_chat(hello, reader, writer, &gate) {
                                eprintln!("Chat RPC connection closed: {:?}", e.kind());
                            }
                            return;
                        }
                        let received = std::time::Instant::now();
                        let trimmed = line.trim();
                        if !trimmed.is_empty() {
                            let resp = match serde_json::from_str::<RpcRequest>(trimmed) {
                                Ok(req) => {
                                    let req_id = req.id;
                                    let (rtx, rrx) = mpsc::channel();
                                    if gate.lock().unwrap().is_some() {
                                        busy_response(req_id)
                                    } else if tx_conn.send(PendingRpc { received, req, reply: rtx }).is_ok() {
                                        ctx_conn.request_repaint();
                                        rrx.recv().unwrap_or(RpcResponse {
                                            id: req_id,
                                            ok: false,
                                            result: serde_json::Value::Null,
                                            error: Some("GUI 응답 채널이 닫혔습니다.".to_string()),
                                        })
                                    } else {
                                        RpcResponse {
                                            id: req_id,
                                            ok: false,
                                            result: serde_json::Value::Null,
                                            error: Some("GUI 스레드가 종료되었습니다.".to_string()),
                                        }
                                    }
                                }
                                Err(e) => RpcResponse {
                                    id: 0,
                                    ok: false,
                                    result: serde_json::Value::Null,
                                    error: Some(format!("잘못된 JSON 요청: {e}")),
                                },
                            };
                            if let Ok(json_line) = serde_json::to_string(&resp) {
                                let _ = writeln!(writer, "{json_line}");
                                let _ = writer.flush();
                            }
                        }
                        line.clear();
                    }
                });
            }
        });

        Self { rx, state, lease }
    }

    pub fn try_recv(&self) -> Option<PendingRpc> {
        self.rx.try_recv().ok()
    }
}

pub fn busy_response(id: u64) -> RpcResponse {
    RpcResponse {
        id,
        ok: false,
        result: serde_json::Value::Null,
        error: Some("AnimStudio chat busy".into()),
    }
}

fn serve_chat(
    hello: &str,
    mut reader: BufReader<TcpStream>,
    mut writer: TcpStream,
    access: &Access,
) -> std::io::Result<()> {
    if hello.len() > 512 {
        return Ok(());
    }
    let Frame::Hello { token, version } = serde_json::from_str(hello)? else {
        return Ok(());
    };
    if !bridge::valid_token(&token) || version != env!("CARGO_PKG_VERSION") {
        return Ok(());
    }
    let bus = {
        let mut lock = access.lock().unwrap();
        let Some(session) = lock.as_mut() else {
            return Ok(());
        };
        if session.token.as_ref() != Some(&token) || session.bus.stopped() {
            return Ok(());
        }
        session.token.take();
        session.bus.clone()
    };
    reader
        .get_ref()
        .set_read_timeout(Some(Duration::from_millis(200)))?;
    writer.set_write_timeout(Some(Duration::from_secs(30)))?;
    writeln!(
        writer,
        "{}",
        serde_json::to_string(&Reply {
            seq: 0,
            ok: true,
            value: serde_json::Value::Null
        })?
    )?;
    writer.flush()?;
    let alive = Arc::new(AtomicBool::new(true));
    let connected = alive.clone();
    let (tx, rx) = mpsc::sync_channel(64);
    let input_bus = bus.clone();
    let input = std::thread::spawn(move || {
        use std::io::{ErrorKind, Read};
        let mut live = std::collections::HashMap::new();
        let mut bytes = Vec::new();
        let mut last = 0u64;
        while !input_bus.stopped() && connected.load(Ordering::Acquire) {
            // Preserve even a split UTF-8 sequence across idle timeouts.
            let remaining = bridge::LIMIT + 1 - bytes.len();
            match (&mut reader)
                .take(remaining as u64)
                .read_until(b'\n', &mut bytes)
            {
                Err(e) if matches!(e.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock) => {
                    continue
                }
                Err(_) | Ok(0) => break,
                Ok(_) if bytes.len() > bridge::LIMIT || !bytes.ends_with(b"\n") => break,
                Ok(_) => {}
            }
            let frame = bridge::unique_json(&bytes).and_then(serde_json::from_value);
            bytes.clear();
            match frame {
                Ok(Frame::Call { seq, name, args }) => {
                    if last.checked_add(1) != Some(seq) {
                        break;
                    }
                    last = seq;
                    let flag = Arc::new(AtomicBool::new(true));
                    live.retain(|_, weak: &mut std::sync::Weak<AtomicBool>| {
                        weak.strong_count() != 0
                    });
                    live.insert(seq, Arc::downgrade(&flag));
                    if tx.try_send((seq, name, args, flag)).is_err() {
                        break;
                    }
                }
                Ok(Frame::CancelCall { seq }) => {
                    if let Some(flag) = live.remove(&seq).and_then(|w| w.upgrade()) {
                        flag.store(false, Ordering::Release);
                        input_bus.ctx.request_repaint();
                    }
                }
                Ok(Frame::Cancel) => break,
                Ok(Frame::Hello { .. }) => {
                    eprintln!("Chat RPC: unexpected second Hello");
                    break;
                }
                Err(e) => {
                    // Never print untrusted payloads (including unknown field names).
                    eprintln!("Chat RPC: invalid JSON or frame ({:?})", e.classify());
                    break;
                }
            }
        }
        for flag in live.values().filter_map(|w| w.upgrade()) {
            flag.store(false, Ordering::Release);
        }
        connected.store(false, Ordering::Release);
        input_bus.ctx.request_repaint();
    });
    let result = reply_to_calls(&mut writer, &bus, &alive, rx);
    // Wake an idle reader on turn stop, sequence violation or failed write.
    alive.store(false, Ordering::Release);
    let _ = writer.shutdown(std::net::Shutdown::Both);
    input.join().map_err(|_| std::io::ErrorKind::Other)?;
    result
}

fn reply_to_calls(
    writer: &mut TcpStream,
    bus: &Bus,
    alive: &Arc<AtomicBool>,
    rx: Receiver<(u64, String, serde_json::Value, Arc<AtomicBool>)>,
) -> std::io::Result<()> {
    let active = || !bus.stopped() && alive.load(Ordering::Acquire);
    let poll = Duration::from_millis(200);
    while active() {
        let (seq, name, args, flag) = match rx.recv_timeout(poll) {
            Ok(call) => call,
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        };
        if !active() {
            break;
        }
        let result = if !flag.load(Ordering::Acquire) {
            Err("cancelled".into())
        } else {
            match bus.propose(name, args, flag.clone()) {
                Ok(answer) => {
                    let deadline = std::time::Instant::now() + Duration::from_secs(665);
                    loop {
                        if !active() {
                            return Ok(());
                        }
                        if !flag.load(Ordering::Acquire) {
                            break Err("cancelled".into());
                        }
                        match answer.recv_timeout(poll) {
                            Ok(result) => break result,
                            Err(mpsc::RecvTimeoutError::Timeout)
                                if std::time::Instant::now() < deadline =>
                            {
                                continue
                            }
                            Err(_) => {
                                alive.store(false, Ordering::Release);
                                break Err("expired".into());
                            }
                        }
                    }
                }
                Err(e) => Err(e),
            }
        };
        let reply = Reply {
            seq,
            ok: result.is_ok(),
            value: result.unwrap_or_else(serde_json::Value::String),
        };
        writeln!(writer, "{}", serde_json::to_string(&reply)?)?;
        writer.flush()?;
    }
    Ok(())
}

#[cfg(test)]
mod chat_tests {
    use super::*;
    use crate::agent_chat::Event;

    fn chat_pair() -> (
        Bus,
        Receiver<Event>,
        TcpStream,
        BufReader<TcpStream>,
        TcpStream,
        std::thread::JoinHandle<std::io::Result<()>>,
    ) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let mut out = BufReader::new(client.try_clone().unwrap());
        out.get_ref()
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let (server, _) = listener.accept().unwrap();
        let reader = BufReader::new(server.try_clone().unwrap());
        reader
            .get_ref()
            .set_read_timeout(Some(Duration::from_millis(50)))
            .unwrap();
        let (tx, events) = mpsc::sync_channel(8);
        let bus = Bus {
            stop: Arc::default(),
            tx,
            ctx: egui::Context::default(),
        };
        let token = "ab".repeat(32);
        let lease = Arc::new(Mutex::new(Some(Lease {
            token: Some(token.clone()),
            bus: bus.clone(),
        })));
        let control = server.try_clone().unwrap();
        let handle = std::thread::spawn(move || {
            let hello = serde_json::to_string(&Frame::Hello {
                token,
                version: env!("CARGO_PKG_VERSION").into(),
            })
            .unwrap();
            serve_chat(&hello, reader, server, &lease)
        });
        let hello: Reply = serde_json::from_str(&bridge::line(&mut out, 1024).unwrap()).unwrap();
        assert!(hello.ok && hello.seq == 0);
        (bus, events, client, out, control, handle)
    }

    #[test]
    fn idle_reader_and_pipelined_calls_survive_until_bus_stop() {
        let (bus, events, mut stream, mut out, _, _) = chat_pair();
        std::thread::sleep(Duration::from_millis(250));
        for seq in 1..=40 {
            writeln!(
                stream,
                "{}",
                serde_json::json!({"kind":"Call","seq":seq,"name":"get_scene_info","args":{}})
            )
            .unwrap();
        }
        for seq in 1..=40 {
            let Event::Call(call) = events.recv_timeout(Duration::from_secs(2)).unwrap() else {
                panic!()
            };
            assert!(call.alive.load(Ordering::Acquire));
            call.reject();
            let reply: Reply =
                serde_json::from_str(&bridge::line(&mut out, 1024).unwrap()).unwrap();
            assert_eq!(reply.seq, seq);
        }
        bus.cancel();
        assert_eq!(out.read_line(&mut String::new()).unwrap(), 0);
    }

    #[test]
    fn cancel_and_invalid_frames_end_pending_call() {
        for frame in [r#"{"kind":"Cancel"}"#, r#"{"kind":"Unknown"}"#, "{"] {
            let (_bus, events, mut stream, mut out, _, _) = chat_pair();
            writeln!(
                stream,
                "{}",
                serde_json::json!({"kind":"Call","seq":1,"name":"get_scene_info","args":{}})
            )
            .unwrap();
            let Event::Call(call) = events.recv_timeout(Duration::from_secs(2)).unwrap() else {
                panic!()
            };
            writeln!(stream, "{frame}").unwrap();
            assert_eq!(out.read_line(&mut String::new()).unwrap(), 0);
            assert!(!call.alive.load(Ordering::Acquire));
        }
    }

    #[test]
    fn reader_joins_with_client_held_open() {
        for reason in 0..3 {
            let (bus, events, mut stream, _out, control, handle) = chat_pair();
            std::thread::sleep(Duration::from_millis(60));
            let start = std::time::Instant::now();
            match reason {
                0 => bus.cancel(),
                1 => writeln!(
                    stream,
                    "{}",
                    serde_json::json!({"kind":"Call","seq":2,"name":"get_scene_info","args":{}})
                )
                .unwrap(),
                _ => {
                    writeln!(
                        stream,
                        "{}",
                        serde_json::json!({"kind":"Call","seq":1,"name":"get_scene_info","args":{}})
                    )
                    .unwrap();
                    let Event::Call(p) = events.recv_timeout(Duration::from_millis(500)).unwrap()
                    else {
                        panic!()
                    };
                    control.shutdown(std::net::Shutdown::Write).unwrap();
                    p.reject();
                }
            }
            while !handle.is_finished() {
                assert!(start.elapsed() < Duration::from_secs(1));
                std::thread::sleep(Duration::from_millis(10));
            }
            assert_eq!(handle.join().unwrap().is_err(), reason == 2);
        }
    }
    #[test]
    fn split_utf8_cancel_call_releases_only_one_proposal() {
        let (_bus, events, mut stream, mut out, _, _) = chat_pair();
        let frame = serde_json::json!({"kind":"Call","seq":1,"name":"get_scene_info","args":{"scene":"한"}}).to_string();
        let i = frame.find('한').unwrap() + 1;
        stream.write_all(&frame.as_bytes()[..i]).unwrap();
        std::thread::sleep(Duration::from_millis(450));
        stream.write_all(&frame.as_bytes()[i..]).unwrap();
        writeln!(stream).unwrap();
        let Event::Call(first) = events.recv_timeout(Duration::from_secs(1)).unwrap() else {
            panic!()
        };
        writeln!(
            stream,
            "{}",
            serde_json::json!({"kind":"CancelCall","seq":1})
        )
        .unwrap();
        let reply: Reply = serde_json::from_str(&bridge::line(&mut out, 1024).unwrap()).unwrap();
        assert!(!first.alive.load(Ordering::Acquire) && !reply.ok && reply.seq == 1);
        writeln!(
            stream,
            "{}",
            serde_json::json!({"kind":"Call","seq":2,"name":"get_scene_info","args":{}})
        )
        .unwrap();
        let Event::Call(next) = events.recv_timeout(Duration::from_secs(1)).unwrap() else {
            panic!()
        };
        assert!(next.alive.load(Ordering::Acquire));
        next.reply.try_send(Ok(serde_json::json!(2))).unwrap();
        let reply: Reply = serde_json::from_str(&bridge::line(&mut out, 1024).unwrap()).unwrap();
        assert!(reply.ok && reply.seq == 2);
    }

    #[test]
    fn lease_is_single_use_and_busy_releases() {
        let ctx = egui::Context::default();
        let rpc = RpcBridge::bind(ctx.clone(), 0);
        let start = std::time::Instant::now();
        while matches!(rpc.state(), State::Starting) && start.elapsed() < Duration::from_secs(3) {
            std::thread::sleep(Duration::from_millis(10));
        }
        let State::Bound(addr) = rpc.state() else {
            panic!("loopback unavailable")
        };
        let (tx, events) = mpsc::sync_channel(8);
        let bus = Bus {
            stop: Arc::new(AtomicBool::new(false)),
            tx,
            ctx,
        };
        let token = "cd".repeat(32);
        assert_eq!(rpc.begin(token.clone(), bus), Some(addr.port()));
        let connect = || {
            let s = TcpStream::connect(addr).unwrap();
            s.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
            let out = BufReader::new(s.try_clone().unwrap());
            (s, out)
        };
        let handshake = |token: String| {
            let (mut s, mut out) = connect();
            writeln!(
                s,
                "{}{}",
                bridge::PREFIX,
                serde_json::to_string(&Frame::Hello {
                    token,
                    version: env!("CARGO_PKG_VERSION").into()
                })
                .unwrap()
            )
            .unwrap();
            let ok = bridge::line(&mut out, 1024).is_ok();
            (s, out, ok)
        };
        assert!(!handshake("ef".repeat(32)).2);
        assert!(!rpc.authenticated());
        let (mut stream, mut out, ok) = handshake(token.clone());
        assert!(ok);
        assert!(!handshake(token.clone()).2);
        assert!(rpc.authenticated());
        let (mut regular, mut reader) = connect();
        let msg = r#"{"id":5,"method":"get_scene_info","params":{}}"#;
        writeln!(regular, "{msg}").unwrap();
        assert!(bridge::line(&mut reader, 1024).unwrap().contains("busy"));
        assert!(rpc.try_recv().is_none());
        writeln!(
            stream,
            "{}",
            serde_json::to_string(&Frame::Call {
                seq: 1,
                name: "get_scene_info".into(),
                args: serde_json::json!({})
            })
            .unwrap()
        )
        .unwrap();
        let Event::Call(call) = events.recv_timeout(Duration::from_secs(2)).unwrap() else {
            panic!()
        };
        call.reject();
        let result: Reply = serde_json::from_str(&bridge::line(&mut out, 1024).unwrap()).unwrap();
        assert!(!result.ok);
        writeln!(
            stream,
            "{}",
            serde_json::to_string(&Frame::Call {
                seq: 2,
                name: "get_scene_info".into(),
                args: serde_json::json!({})
            })
            .unwrap()
        )
        .unwrap();
        let Event::Call(pending) = events.recv_timeout(Duration::from_secs(2)).unwrap() else {
            panic!()
        };
        stream.shutdown(std::net::Shutdown::Both).unwrap();
        for _ in 0..100 {
            if !pending.alive.load(Ordering::Acquire) {
                break;
            }
            std::thread::sleep(Duration::from_millis(10))
        }
        assert!(!pending.alive.load(Ordering::Acquire));
        pending.reject();
        assert!(!handshake(token.clone()).2);
        rpc.end();
        assert!(!handshake(token).2);
        writeln!(regular, "{msg}").unwrap();
        assert_eq!(
            rpc.rx.recv_timeout(Duration::from_secs(2)).unwrap().req.id,
            5
        );
    }
}
