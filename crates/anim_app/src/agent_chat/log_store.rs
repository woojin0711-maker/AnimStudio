use super::*;
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};
#[cfg(windows)]
fn now() -> String {
    let mut d = windows_sys::Win32::Foundation::SYSTEMTIME::default();
    // SAFETY: GetSystemTime fills the provided SYSTEMTIME.
    unsafe { windows_sys::Win32::System::SystemInformation::GetSystemTime(&mut d) };
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
        d.wYear, d.wMonth, d.wDay, d.wHour, d.wMinute, d.wSecond, d.wMilliseconds
    )
}
#[cfg(not(windows))]
fn now() -> String {
    "0001-01-01T00:00:00.000Z".into()
}

pub(super) fn contains_key_prefix(lower: &str) -> bool {
    lower.match_indices("sk-").any(|(i, _)| {
        // Check the boundary in bytes: only ASCII letters or digits can
        // continue a word. A Korean character may directly precede a key.
        let standalone = i == 0 || !lower.as_bytes()[i - 1].is_ascii_alphanumeric();
        standalone
            && lower[i + 3..]
                .bytes()
                .take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
                .take(8)
                .count()
                == 8
    })
}
fn scrub(v: &mut Value, keys: &[String]) {
    match v {
        Value::Object(o) => {
            o.retain(|k, _| {
                let mut s = json!(k);
                scrub(&mut s, keys);
                s == k.as_str() && !k.contains(['/', '\\'])
            });
            for x in o.values_mut() {
                scrub(x, keys)
            }
        }
        Value::Array(a) => {
            for x in a {
                scrub(x, keys)
            }
        }
        Value::String(s) => {
            let lower = s.to_ascii_lowercase();
            if [
                "authorization",
                "bearer ",
                "api-key",
                "api key",
                "api키",
                "api 키",
                "token=",
                "token:",
                "cookie:",
                "api_key",
                "apikey",
                "access_token",
                "chat_token",
                "password",
                "secret",
                "aiza",
                "agent_chat",
                "dpapi",
            ]
            .iter()
            .any(|k| lower.contains(k))
                || contains_key_prefix(&lower)
                || lower
                    .split(|c: char| !c.is_ascii_hexdigit())
                    .any(|part| part.len() >= 64)
                || keys.iter().any(|k| !k.is_empty() && s.contains(k))
            {
                *s = "[masked]".into()
            }
        }
        _ => {}
    }
}
pub(super) fn folder() -> Option<PathBuf> {
    #[cfg(test)]
    return None;
    #[cfg(not(test))]
    {
        let dir = secrets::root()?.join("logs");
        if dir.ancestors().any(|p| p.exists() && paths::link(p)) {
            return None;
        }
        fs::create_dir_all(&dir).ok()?;
        (!dir.ancestors().any(paths::link)).then_some(dir)
    }
}
fn prune(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut files = entries
        .flatten()
        .filter_map(|item| {
            let n = item.file_name().into_string().ok()?;
            let id = n.strip_prefix("chat_")?.strip_suffix(".jsonl")?;
            let mut parts = id.split('_');
            for len in [8, 6, 16] {
                let v = parts.next()?;
                if v.len() != len
                    || !v.bytes().all(|b| {
                        if len == 16 {
                            b.is_ascii_hexdigit()
                        } else {
                            b.is_ascii_digit()
                        }
                    })
                {
                    return None;
                }
            }
            if parts.next().is_some() || paths::link(&item.path()) {
                return None;
            }
            Some((item.metadata().ok()?.modified().ok()?, item.path()))
        })
        .collect::<Vec<_>>();
    files.sort_unstable();
    for (_, file) in files.iter().rev().skip(50) {
        let _ = fs::remove_file(file);
    }
}
#[derive(Default)]
pub(super) struct Store {
    file: Option<fs::File>,
}
impl Store {
    fn append(&mut self, dir: &Path, event: &Value) -> Option<()> {
        if self.file.is_none() {
            let stamp = event["time"]
                .as_str()?
                .get(..19)?
                .replace(['-', ':'], "")
                .replace('T', "_");
            let id = secrets::token()?;
            let file = dir.join(format!("chat_{stamp}_{}.jsonl", &id[..16]));
            self.file = Some(
                fs::OpenOptions::new()
                    .create_new(true)
                    .write(true)
                    .open(file)
                    .ok()?,
            );
            prune(dir)
        }
        let f = self.file.as_mut()?;
        if f.metadata().ok()?.len() > 16 * 1024 * 1024 {
            return None;
        }
        writeln!(f, "{event}").ok()
    }
}
impl Chat {
    pub fn masked(&self, mut v: Value) -> Value {
        let mut keys: Vec<_> = self.profiles.iter().map(|p| p.key.clone()).collect();
        keys.extend(
            [
                "OPENAI_API_KEY",
                "ANTHROPIC_API_KEY",
                "GEMINI_API_KEY",
                "ANIMSTUDIO_CHAT_TOKEN",
            ]
            .into_iter()
            .filter_map(|k| std::env::var(k).ok()),
        );
        scrub(&mut v, &keys);
        // Preserve multiple paragraphs after a redacted local path.
        if let Value::String(text) = &v {
            if text.contains('\n') {
                return json!(text
                    .split('\n')
                    .map(|line| paths::sanitize(json!(line))
                        .as_str()
                        .unwrap_or("")
                        .to_string())
                    .collect::<Vec<_>>()
                    .join("\n"));
            }
        }
        paths::sanitize(v)
    }
    pub fn record(&mut self, kind: &str, tool: &str, args: &Value, detail: &str, ms: u128) {
        let status = match kind {
            "tool_blocked" => "blocked",
            "tool_proposed" => "pending",
            _ => "",
        };
        self.record_event(kind, status, tool, args, detail, ms);
    }
    pub fn record_result(
        &mut self,
        status: &str,
        tool: &str,
        args: &Value,
        detail: &str,
        ms: u128,
    ) {
        debug_assert!(matches!(status, "ok" | "failed" | "rejected"));
        self.record_event("tool_result", status, tool, args, detail, ms);
    }
    fn record_event(
        &mut self,
        kind: &str,
        status: &str,
        tool: &str,
        args: &Value,
        detail: &str,
        ms: u128,
    ) {
        let safe_args = self.masked(args.clone());
        let desc = if tool.is_empty() {
            ""
        } else {
            describe::label(tool)
        };
        let mut item = json!({"time":now(),"event":kind,"provider":self.provider.title(),"model":self.profiles[self.provider as usize].model,"permission":"AllowAll","effort":self.used_effort.map(ReasoningEffort::key),"tool":tool,"description":desc,"args":safe_args,"summary":detail,"elapsed_ms":ms});
        if !status.is_empty() {
            item["status"] = json!(status);
        }
        for k in ["tool", "summary", "model"] {
            item[k] = self.masked(item[k].take())
        }
        if self.autosave
            && !cfg!(test)
            && folder()
                .and_then(|d| self.store.append(&d, &item))
                .is_none()
        {
            self.error = t(
                "로그를 저장하지 못했습니다. 폴더와 용량을 확인하세요.",
                "Check the log folder and size.",
            )
            .into()
        }
        if kind == "tool_approval" || (kind == "status" && detail != t("중지했습니다.", "Stopped."))
        {
            return;
        }
        if kind == "tool_result" || (kind == "tool_blocked" && !args.is_null()) {
            if let Some(i) = self
                .log
                .iter()
                .rposition(|x| x["event"] == "tool_proposed" && x["tool"] == item["tool"])
            {
                self.log.remove(i);
            }
        }
        self.log.push(item);
        if self.log.len() > 160 {
            self.log.remove(0);
        }
    }
    pub fn message(&mut self, kind: &str, s: &str) {
        self.record(kind, "", &Value::Null, s, 0)
    }
}
#[cfg(all(test, windows))]
#[test]
fn masked_log_round_trip_and_retention() {
    let mut c = Chat::new();
    c.used_effort = Some(ReasoningEffort::XHigh);
    c.custom_instructions = "instruction-canary".into();
    c.profiles[0].key = "key-canary".into();
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../target")
        .join(secrets::token().unwrap());
    fs::create_dir(&dir).unwrap();
    for _ in 0..52 {
        c.record_result("failed","new_clip",&json!({"nested":{"Authorization":"auth-canary","path":"folder-canary","key":"key-canary","note":"ANIMSTUDIO_CHAT_TOKEN=token-canary","other":r"C:\private-canary\foo"}}),"Bearer header-canary",1);
        Store::default()
            .append(&dir, c.log.last().unwrap())
            .unwrap();
    }
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 50);
    for entry in fs::read_dir(&dir).unwrap() {
        let line = fs::read_to_string(entry.unwrap().path()).unwrap();
        assert!(!line.contains("canary"));
        assert_eq!(
            serde_json::from_str::<Value>(&line).unwrap()["effort"],
            "xhigh"
        );
        assert_eq!(
            serde_json::from_str::<Value>(&line).unwrap()["event"],
            "tool_result"
        );
    }
    fs::remove_dir_all(dir).unwrap()
}

#[test]
fn windows_paths_and_urls_redact_only_their_own_line() {
    let mut c = Chat::new();
    for (kind, input, expected) in [
        (
            "user_message",
            "C:\\private\\hero.glb\n2. 60fps 걷기 확인",
            "[local]\n2. 60fps 걷기 확인",
        ),
        (
            "assistant_message",
            "https://example.com/a\n둘째 줄",
            "[local]\n둘째 줄",
        ),
        (
            "assistant_message",
            "첫 문단\n\nC:\\private\\hero.glb\n마지막\n",
            "첫 문단\n\n[local]\n마지막\n",
        ),
    ] {
        c.message(kind, input);
        assert_eq!(c.log.last().unwrap()["summary"], expected);
    }
}
#[test]
fn key_prefix_respects_bone_names_and_masks_credentials() {
    for name in ["mask-1", "SK-01", "mask-1234567890", "왼손 SK-01: mask-1"] {
        let mut value = json!(name);
        scrub(&mut value, &[]);
        assert_eq!(value, name);
    }
    for key in [
        "sk-aB1234567890",
        "키sk-proj-abcdef_0123456789",
        "(SK-ant-api03-abcdef0123)",
    ] {
        let mut value = json!(key);
        scrub(&mut value, &[]);
        assert_eq!(value, "[masked]");
    }
    let mut short = json!("이름 SK-01");
    scrub(&mut short, &["SK-01".into()]);
    assert_eq!(short, "[masked]");
}

#[test]
fn masked_summary_keeps_tool_status() {
    let mut c = Chat::new();
    for code in ["ok", "failed", "rejected", "blocked"] {
        let text = "Bearer hidden-canary";
        if code == "blocked" {
            c.record("tool_blocked", "new_clip", &json!({}), text, 1);
        } else {
            c.record_result(code, "new_clip", &json!({}), text, 1);
        }
        let row = c.log.last().unwrap();
        assert_eq!(row["summary"], "[masked]");
        assert_eq!(row["status"], code);
    }
}
