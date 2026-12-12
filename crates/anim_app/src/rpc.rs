use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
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
}

impl RpcBridge {
    pub fn start(ctx: egui::Context) -> Self {
        let (tx, rx) = mpsc::channel::<PendingRpc>();
        let port = rpc_port();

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
                return;
            };
            for stream in listener.incoming().flatten() {
                let tx_conn = tx.clone();
                let ctx_conn = ctx.clone();
                std::thread::spawn(move || {
                    let Ok(reader_stream) = stream.try_clone() else {
                        return;
                    };
                    let mut reader = BufReader::new(reader_stream);
                    let mut writer = stream;
                    let mut line = String::new();

                    while reader.read_line(&mut line).unwrap_or(0) > 0 {
                        let trimmed = line.trim();
                        if !trimmed.is_empty() {
                            let resp = match serde_json::from_str::<RpcRequest>(trimmed) {
                                Ok(req) => {
                                    let req_id = req.id;
                                    let (rtx, rrx) = mpsc::channel();
                                    if tx_conn.send(PendingRpc { req, reply: rtx }).is_ok() {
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

        Self { rx }
    }

    pub fn try_recv(&self) -> Option<PendingRpc> {
        self.rx.try_recv().ok()
    }
}
