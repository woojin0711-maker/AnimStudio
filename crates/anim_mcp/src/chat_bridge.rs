//! The embedded client must never fall back to an empty headless session.
use anim_core::tools::{bridge::*, tools};
use serde_json::{json, Value};
use std::{
    io::{self, BufReader, Write},
    net::{Shutdown, TcpStream},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    time::Duration,
};

fn output(id: Value, result: Value) -> io::Result<()> {
    let mut out = io::stdout().lock();
    writeln!(out, "{}", json!({"jsonrpc":"2.0","id":id,"result":result}))?;
    out.flush()
}
fn send(s: &mut TcpStream, msg: Frame) -> io::Result<()> {
    writeln!(s, "{}", serde_json::to_string(&msg)?)
}
pub fn run() -> io::Result<()> {
    let token = std::env::var("ANIMSTUDIO_CHAT_TOKEN").unwrap_or_default();
    let port: u16 = std::env::var("ANIMSTUDIO_RPC_PORT")
        .ok()
        .and_then(|x| x.parse().ok())
        .filter(|&x| x > 1)
        .ok_or(io::ErrorKind::InvalidInput)?;
    if !valid_token(&token) {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let mut writer =
        TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), Duration::from_secs(3))?;
    writer.set_write_timeout(Some(Duration::from_secs(5)))?;
    writer.set_read_timeout(Some(Duration::from_secs(5)))?;
    let mut reader = BufReader::new(writer.try_clone()?);
    write!(writer, "{PREFIX}")?;
    send(
        &mut writer,
        Frame::Hello {
            token,
            version: env!("CARGO_PKG_VERSION").into(),
        },
    )?;
    let hello: Reply = serde_json::from_str(&line(&mut reader, 1024)?)?;
    if hello.seq != 0 || !hello.ok {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    writer.set_read_timeout(Some(Duration::from_secs(690)))?;
    let mut stop = writer.try_clone()?;
    let (tx, rx) = mpsc::sync_channel(16);
    let ended = Arc::new(AtomicBool::new(false));
    let eof = ended.clone();
    std::thread::spawn(move || {
        let mut input = io::stdin().lock();
        while let Ok(l) = line(&mut input, LIMIT) {
            let Ok(msg) = unique_json(l.as_bytes()) else {
                break;
            };
            if msg["method"] == "notifications/cancelled" || tx.try_send(msg).is_err() {
                break;
            }
        }
        eof.store(true, Ordering::Release);
        let _ = send(&mut stop, Frame::Cancel);
        let _ = stop.shutdown(Shutdown::Both);
    });
    let mut seq = 0;
    for msg in rx {
        if ended.load(Ordering::Acquire) {
            break;
        }
        let Some(id) = msg.get("id").cloned() else {
            continue;
        };
        let result = match msg["method"].as_str() {
            Some("initialize") => {
                json!({"protocolVersion":"2024-11-05","capabilities":{"tools":{}},"serverInfo":{"name":"animstudio-chat","version":env!("CARGO_PKG_VERSION")},"instructions":"All 130 AnimStudio tools are available via GUI permissions even with a read-only shell. Edit existing clips directly, then validate. Use scene only for existing rooms. Submit production intent before creating new motion and pass production checks before export."})
            }
            Some("ping") => json!({}),
            Some("tools/list") => json!({"tools":tools()}),
            Some("tools/call") => {
                let params = &msg["params"];
                seq += 1;
                send(
                    &mut writer,
                    Frame::Call {
                        seq,
                        name: params["name"].as_str().unwrap_or("").to_owned(),
                        args: params.get("arguments").cloned().unwrap_or(json!({})),
                    },
                )?;
                let answer: Reply = serde_json::from_str(&line(&mut reader, 4 * 1024 * 1024)?)?;
                if answer.seq != seq {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                if answer.ok
                    && params["name"] == "capture_viewport"
                    && answer.value["png_base64"].is_string()
                {
                    json!({"content":[{"type":"image","mimeType":"image/png","data":answer.value["png_base64"]}],"isError":false})
                } else {
                    json!({"content":[{"type":"text","text":answer.value.to_string()}],"isError":!answer.ok})
                }
            }
            _ => {
                println!(
                    "{}",
                    json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"Method not found"}})
                );
                continue;
            }
        };
        output(id, result)?;
    }
    Ok(())
}
