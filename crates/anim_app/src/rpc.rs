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
    pub req: RpcRequest,
    pub reply: Sender<RpcResponse>,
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
                            let _ = serve_chat(hello, reader, writer, &gate);
                            return;
                        }
                        let trimmed = line.trim();
                        if !trimmed.is_empty() {
                            let resp = match serde_json::from_str::<RpcRequest>(trimmed) {
                                Ok(req) => {
                                    let req_id = req.id;
                                    let (rtx, rrx) = mpsc::channel();
                                    if gate.lock().unwrap().is_some() {
                                        busy_response(req_id)
                                    } else if tx_conn.send(PendingRpc { req, reply: rtx }).is_ok() {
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
    writer.set_write_timeout(Some(Duration::from_secs(5)))?;
    writer.set_read_timeout(Some(Duration::from_secs(900)))?;
    writeln!(
        writer,
        "{}",
        serde_json::to_string(&Reply {
            seq: 0,
            ok: true,
            value: serde_json::Value::Null
        })?
    )?;
    let alive = Arc::new(AtomicBool::new(true));
    let connected = alive.clone();
    let (tx, rx) = mpsc::sync_channel(1);
    let ctx = bus.ctx.clone();
    std::thread::spawn(move || {
        while let Ok(s) = bridge::line(&mut reader, bridge::LIMIT) {
            let Ok(Frame::Call { seq, name, args }) =
                bridge::unique_json(s.as_bytes()).and_then(serde_json::from_value)
            else {
                break;
            };
            if tx.try_send((seq, name, args)).is_err() {
                break;
            }
        }
        connected.store(false, Ordering::Release);
        ctx.request_repaint();
    });
    let mut last = 0;
    while let Ok((seq, name, args)) = rx.recv() {
        if seq != last + 1 || bus.stopped() || !alive.load(Ordering::Acquire) {
            break;
        }
        last = seq;
        let result = match bus.propose(name, args, alive.clone()) {
            Ok(answer) => answer
                .recv_timeout(Duration::from_secs(665))
                .unwrap_or_else(|_| {
                    alive.store(false, Ordering::Release);
                    Err("expired".into())
                }),
            Err(e) => Err(e),
        };
        let reply = Reply {
            seq,
            ok: result.is_ok(),
            value: result.unwrap_or_else(serde_json::Value::String),
        };
        writeln!(writer, "{}", serde_json::to_string(&reply)?)?;
    }
    Ok(())
}

#[cfg(test)]
mod chat_tests {
    use super::*;
    use crate::agent_chat::Event;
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
        assert!(!handshake(token).2);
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
        rpc.end();
        writeln!(regular, "{msg}").unwrap();
        assert_eq!(
            rpc.rx.recv_timeout(Duration::from_secs(2)).unwrap().req.id,
            5
        );
    }
}
