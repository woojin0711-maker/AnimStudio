//! The embedded client must never fall back to an empty headless session.
use anim_core::tools::{bridge::*, tools};
use serde_json::{json, Value};
use std::{
    collections::VecDeque,
    io::{self, BufRead, BufReader, Write},
    net::{Shutdown, TcpStream},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Mutex,
    },
    time::Duration,
};

fn output(id: Value, result: Value) -> io::Result<()> {
    let mut out = io::stdout().lock();
    writeln!(out, "{}", json!({"jsonrpc":"2.0","id":id,"result":result}))?;
    out.flush()
}
fn send(s: &mut TcpStream, msg: Frame) -> io::Result<()> {
    writeln!(s, "{}", serde_json::to_string(&msg)?)?;
    s.flush()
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
    let mut reader = BufReader::new(writer.try_clone()?);
    reader
        .get_ref()
        .set_read_timeout(Some(Duration::from_secs(5)))?;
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
    // Set the timeout on the handle that actually reads, including on Windows.
    reader
        .get_ref()
        .set_read_timeout(Some(Duration::from_secs(690)))?;
    writer.set_read_timeout(Some(Duration::from_secs(690)))?;
    writer.set_write_timeout(Some(Duration::from_secs(1)))?;
    let writer = Arc::new(Mutex::new(writer));
    let stop = writer.clone();
    // Windows shutdown need not interrupt a read already in progress. Wait
    // for either the reply or stdin EOF, even if the peer never closes.
    // Start each timed read only after sending a call, never during idle time.
    let (read, requests) = mpsc::sync_channel(1);
    let (done, replies) = mpsc::channel();
    let received = done.clone();
    std::thread::spawn(move || {
        while requests.recv().is_ok() {
            let reply = line(&mut reader, 4 * 1024 * 1024);
            if received.send(Some(reply)).is_err() {
                break;
            }
        }
    });
    let (tx, rx) = mpsc::sync_channel(64);
    // Only live tool IDs can be cancelled. The front stays registered until
    // its reply has been drained so the next call keeps its sequence number.
    let pending = Arc::new(Mutex::new(VecDeque::<(Value, bool, Option<u64>)>::new()));
    let calls = pending.clone();
    let ended = Arc::new(AtomicBool::new(false));
    let eof = ended.clone();
    let input_thread = std::thread::spawn(move || -> io::Result<()> {
        let status = (|| -> io::Result<()> {
            let mut input = io::stdin().lock();
            loop {
                if input.fill_buf()?.is_empty() {
                    break;
                }
                let l = line(&mut input, LIMIT)?;
                if l.trim().is_empty() {
                    continue;
                }
                let Ok(msg) = unique_json(l.as_bytes()) else {
                    let mut out = io::stdout().lock();
                    writeln!(
                        out,
                        "{}",
                        json!({"jsonrpc":"2.0","id":null,"error":{"code":-32700,"message":"Parse error"}})
                    )?;
                    out.flush()?;
                    continue;
                };
                if msg["method"] == "notifications/cancelled" {
                    if let Some(id) = msg["params"].get("requestId") {
                        for (key, cancelled, seq) in calls.lock().unwrap().iter_mut() {
                            if key == id && !*cancelled {
                                *cancelled = true;
                                if let Some(seq) = *seq {
                                    send(&mut stop.lock().unwrap(), Frame::CancelCall { seq })?;
                                }
                            }
                        }
                    }
                    continue;
                }
                let Some(id) = msg.get("id") else { continue };
                let id = id.clone();
                let tool = msg["method"] == "tools/call";
                // Publish the ID and message atomically with respect to dispatch.
                let mut queue = calls.lock().unwrap();
                if tool {
                    queue.push_back((id.clone(), false, None));
                }
                if let Err(err) = tx.try_send(msg) {
                    if tool {
                        queue.pop_back();
                    }
                    drop(queue);
                    if matches!(err, mpsc::TrySendError::Disconnected(_)) {
                        break;
                    }
                    let mut out = io::stdout().lock();
                    writeln!(
                        out,
                        "{}",
                        json!({"jsonrpc":"2.0","id":id,"error":{"code":-32000,"message":"busy"}})
                    )?;
                    out.flush()?;
                }
            }
            Ok(())
        })();
        eof.store(true, Ordering::Release);
        let mut stop = stop.lock().unwrap();
        let _ = send(&mut stop, Frame::Cancel);
        let _ = stop.shutdown(Shutdown::Both);
        let _ = done.send(None);
        status
    });
    let mut seq = 0;
    for msg in rx {
        if ended.load(Ordering::Acquire) {
            break;
        }
        let id = msg["id"].clone();
        let result = match msg["method"].as_str() {
            Some("initialize") => {
                json!({"protocolVersion":"2024-11-05","capabilities":{"tools":{}},"serverInfo":{"name":"animstudio-chat","version":env!("CARGO_PKG_VERSION")},"instructions":"All 145 AnimStudio tools are available via GUI permissions even with a read-only shell. Edit existing clips directly, then validate. Use scene only for existing rooms. Submit production intent before creating new motion and pass production checks before export."})
            }
            Some("ping") => json!({}),
            Some("tools/list") => json!({"tools":tools()}),
            Some("tools/call") => {
                let mut queue = pending.lock().unwrap();
                if queue.front().is_some_and(|(_, cancelled, _)| *cancelled) {
                    queue.pop_front();
                    continue;
                }
                let params = &msg["params"];
                seq += 1;
                send(
                    &mut writer.lock().unwrap(),
                    Frame::Call {
                        seq,
                        name: params["name"].as_str().unwrap_or("").to_owned(),
                        args: params.get("arguments").cloned().unwrap_or(json!({})),
                    },
                )?;
                queue.front_mut().unwrap().2 = Some(seq);
                drop(queue);
                read.send(()).map_err(|_| io::ErrorKind::BrokenPipe)?;
                let Some(reply) = replies.recv().map_err(|_| io::ErrorKind::BrokenPipe)? else {
                    break;
                };
                if ended.load(Ordering::Acquire) {
                    break;
                }
                let answer: Reply = serde_json::from_str(&reply?)?;
                if answer.seq != seq {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                if pending
                    .lock()
                    .unwrap()
                    .pop_front()
                    .is_some_and(|(_, cancelled, _)| cancelled)
                {
                    continue;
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
                let mut out = io::stdout().lock();
                writeln!(
                    out,
                    "{}",
                    json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"Method not found"}})
                )?;
                out.flush()?;
                continue;
            }
        };
        output(id, result)?;
    }
    input_thread.join().map_err(|_| io::ErrorKind::Other)?
}
