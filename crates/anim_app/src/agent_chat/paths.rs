use super::secrets;
use serde_json::Value;
use std::path::{Path, PathBuf};
pub fn link(p: &Path) -> bool {
    let Ok(meta) = p.symlink_metadata() else {
        return true;
    };
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return true;
        }
    }
    meta.is_symlink()
}
fn folded(p: &Path) -> PathBuf {
    PathBuf::from(p.to_string_lossy().to_lowercase())
}
pub fn safe(p: &Path) -> bool {
    let s = p.to_string_lossy();
    if !p.is_absolute()
        || s.starts_with(['\\', '/']) && cfg!(windows)
        || s.starts_with("//")
        || s.starts_with("\\\\")
        || s.chars()
            .any(|c| c.is_control() || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
    {
        return false;
    }
    for (i, part) in s.split(['\\', '/']).enumerate() {
        if cfg!(windows) && i == 0 && part.len() == 2 && part.ends_with(':') {
            continue;
        }
        if part.ends_with(['.', ' ']) || part.contains([':', '*', '?', '<', '>', '|', '"', '~']) {
            return false;
        }
        let stem = part
            .split('.')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_uppercase();
        if matches!(
            stem.as_str(),
            "CON" | "AUX" | "PRN" | "NUL" | "CONIN$" | "CONOUT$"
        ) || (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.chars().count() == 4
            && stem.ends_with(|c: char| c.is_numeric())
        {
            return false;
        }
    }
    if let Some(secret) = secrets::root() {
        if folded(p).starts_with(folded(&secret)) {
            return false;
        }
    }
    for dir in p.ancestors() {
        match dir.symlink_metadata() {
            Ok(_) if link(dir) => return false,
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return false,
            _ => {}
        }
    }
    true
}
pub fn targets(args: &Value) -> Result<Vec<PathBuf>, String> {
    let mut paths = Vec::new();
    for key in ["path", "out_dir", "wav_path"] {
        if let Some(v) = args.get(key) {
            paths.push(PathBuf::from(v.as_str().ok_or("file path")?));
        }
    }
    if let Some(obstacles) = args.get("keep_clear") {
        for item in obstacles.as_array().ok_or("keep_clear")? {
            let path = PathBuf::from(item["path"].as_str().ok_or("keep_clear.path")?);
            if !obstacle_type(&path) {
                return Err("keep_clear file type".into());
            }
            paths.push(path);
        }
    }
    Ok(paths)
}
fn obstacle_type(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|v| v.to_str())
            .unwrap_or("")
            .to_ascii_lowercase()
            .as_str(),
        "glb" | "fbx" | "bvh" | "gltf"
    )
}
pub fn granted(p: &Path, grants: &[PathBuf]) -> bool {
    grants
        .iter()
        .any(|g| safe(g) && (p == g || g.is_dir() && p.starts_with(g)))
}
/// Only a complete local path in the current user message grants that exact target.
/// Directory-wide grants require the folder picker.
pub fn explicit(path: &Path, question: &str) -> bool {
    explicit_match(path, question, false)
}
pub fn quoted_directory(path: &Path, question: &str, grants: &[PathBuf]) -> bool {
    grants
        .iter()
        .any(|g| g.is_dir() && safe(g) && path.starts_with(g))
        || explicit_match(path, question, true)
}
fn explicit_match(path: &Path, question: &str, quoted: bool) -> bool {
    let boundary =
        |c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '`' | '(' | ')' | ',' | '“' | '”');
    let text = question.replace('\\', "/");
    let target = path.to_string_lossy().replace('\\', "/");
    !target.is_empty()
        && safe(path)
        && text.match_indices(&target).any(|(i, _)| {
            let before = text[..i].chars().next_back();
            let after = text[i + target.len()..].chars().next();
            match before {
                Some('“') => after == Some('”'),
                Some('"' | '\'' | '`') => before == after,
                _ => !quoted && before.is_none_or(boundary) && after.is_none_or(boundary),
            }
        })
}

pub fn production_diagnostic(value: Value, cli: bool) -> String {
    format!(
        "production: {}",
        super::result::bounded(sanitize(value), super::result::limit(cli) - 12)
    )
}
pub fn diagnostic(kind: &str, value: Value) -> String {
    let value = sanitize(value);
    // JSON-escaped newlines look like Windows paths when logs mask the summary again.
    let mut text = match value {
        Value::String(reason) => format!("{kind}: {reason}"),
        other => format!("{kind}: {other}"),
    };
    if text.len() > 4096 {
        let mut end = 4093;
        while !text.is_char_boundary(end) {
            end -= 1
        }
        text.truncate(end);
        text.push_str("...");
    }
    text
}
fn local_path_start(s: &str) -> Option<usize> {
    let mut scanned = 0;
    let mut start = 0;
    for (i, c) in s.match_indices(['\\', '/']) {
        let before = &s[..i];
        let after = &s[i + 1..];
        // Backslashes, drive paths and URLs can occur inside a token.
        if c == "\\" || before.ends_with(':') || after.starts_with('/') {
            return Some(
                before
                    .trim_end_matches(|ch: char| !ch.is_whitespace())
                    .len(),
            );
        }
        // Scan each segment once, even for long model output with thousands of fractions.
        if let Some((at, ch)) = s[scanned..i]
            .char_indices()
            .rev()
            .find(|(_, ch)| ch.is_whitespace() || "([{\"'\x60=<>".contains(*ch))
        {
            start = scanned + at + ch.len_utf8();
        }
        scanned = i + 1;
        let token = &before[start..];
        if token == "."
            || token == ".."
            || token.eq_ignore_ascii_case("agent_chat")
            || after
                .get(..11)
                .is_some_and(|v| v.eq_ignore_ascii_case("agent_chat/"))
        {
            return Some(i - token.len());
        }
        let known_root = [
            "Users/", "home/", "tmp/", "var/", "etc/", "opt/", "root/", "mnt/", "Volumes/",
            "private/", "usr/", "srv/", "media/",
        ]
        .iter()
        .any(|root| after.starts_with(root));
        let delimiter = before
            .chars()
            .next_back()
            .is_none_or(|ch| ch.is_whitespace() || "([{\"'\x60=<>|,;“‘".contains(ch));
        if (delimiter || known_root) && after.chars().next().is_some_and(|ch| !ch.is_whitespace()) {
            return Some(if token.chars().all(|ch| ch == '-') {
                i - token.len()
            } else {
                i
            });
        }
    }
    None
}
pub fn sanitize(mut v: Value) -> Value {
    fn redact(v: &mut Value) {
        match v {
            Value::Object(o) => {
                o.retain(|k, _| {
                    !["path", "file", "dir", "token", "secret", "api_key"]
                        .iter()
                        .any(|x| k.to_ascii_lowercase().contains(x))
                });
                for x in o.values_mut() {
                    redact(x)
                }
            }
            Value::Array(a) => {
                for x in a {
                    redact(x)
                }
            }
            Value::String(s) => {
                // Keep the reason preceding a local path. Do not retain its
                // tail: paths may contain whitespace, quotes and line breaks.
                if let Some(start) = local_path_start(s) {
                    s.truncate(start);
                    s.push_str("[local]");
                }
            }
            _ => {}
        }
    }
    redact(&mut v);
    v
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn production_reasons_survive_diagnostic_and_log_masking() {
        for reason in [
            "피격 시각 또는 이동 속도 조건 충돌 / Invalid hit time or ground velocity.",
            "공격 강도와 최소 속도 충돌 / Power and speed conflict",
            "제작 의도를 받지 않았습니다.\n- hits 1번: 오른손의 접촉 속도 기준(min_speed_mps)은 2 m/s 이상으로 정하세요.\n- Walk_Left/Right는 style.action을 side_step으로 제출하세요.",
            "공격(1타)/회복 (좌)/우 mode(smooth)/step [좌]/우",
            "시각/속도: 1/60, 0/5, 피격/이동, m/s, deg/s, a/b, foo: bar",
        ] {
            let message = diagnostic("editor", Value::from(reason));
            assert_eq!(message, format!("editor: {reason}"));
            let summary = format!("실패 · {message}");
            assert_eq!(sanitize(Value::from(summary.clone())), summary);
        }
    }
    #[test]
    fn absolute_paths_stay_private_in_prose_and_nested_fields() {
        assert_eq!(
            sanitize(Value::from("경로는/Users/jin/secret.glb")),
            "경로는[local]"
        );
        for path in [
            r"C:\secret\a.glb",
            "D:/proj/a.fbx",
            r"\\server\share\a",
            "agent_chat/secrets.dpapi",
            "AnimStudio/agent_chat/0.dpapi",
            "./agent_chat/secrets.dpapi",
            "../agent_chat/0.dpapi",
            "../../Users/jin/secret.glb",
            "-/Users/jin/secret.glb",
            "--/etc/passwd",
            "/home/user/a.glb",
            "/Users/private",
            "/tmp/file",
            "/var/log/private",
            "/custom/folder a/test",
            "//server/share/a",
            "https://example.com/a",
        ] {
            assert_eq!(sanitize(Value::from(path)), "[local]");
            let text = format!("속도 2 m/s / Error: ('{path}')");
            let masked =
                sanitize(serde_json::json!({"items":[text],"wav_path":path,"out_dir":path}));
            assert_eq!(masked.as_object().unwrap().len(), 1);
            let value = masked["items"][0].as_str().unwrap();
            assert!(
                value.starts_with("속도 2 m/s / Error:") && value.ends_with("[local]"),
                "{value}"
            );
            assert!(!value.contains(path));
        }
    }
    #[test]
    fn unsafe_targets() {
        for bad in [
            r"\\server\share\a",
            r"\\?\C:\a",
            r"\\.\C:",
            r"C:\ok\..\secret",
            r"C:\ok\NUL.txt",
            r"C:\test:stream",
            "relative",
        ] {
            assert!(!safe(Path::new(bad)), "{bad}")
        }
        if let Some(root) = secrets::root() {
            assert!(!safe(&root.join("0.dpapi")))
        }
        assert_eq!(
            sanitize(serde_json::json!({"nested":[{"api_key":"test","model_path":"bad"}]})),
            serde_json::json!({"nested":[{}]})
        )
    }
}

/// Approval is for the exact set of files shown to the user. Do not silently
/// overwrite a new file that appeared while the card was open.
#[derive(Clone, PartialEq)]
pub struct FileStamp {
    pub path: PathBuf,
    pub existed: bool,
    mtime: Option<std::time::SystemTime>,
    len: u64,
}
impl FileStamp {
    pub fn read(path: PathBuf) -> Result<Self, String> {
        if !safe(&path) {
            return Err("unsafe path".into());
        }
        let meta = path.symlink_metadata().ok();
        Ok(Self {
            existed: meta.is_some(),
            mtime: meta.as_ref().and_then(|m| m.modified().ok()),
            len: meta.map_or(0, |m| m.len()),
            path,
        })
    }
}
pub fn safe_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_'))
}
/// Parse only the approved JSON. Do not call load_project here: it follows
/// missing paths into ancestor directories. The assets need separate approval.
pub fn project_refs(path: &Path) -> Result<Vec<PathBuf>, String> {
    use std::io::Read;
    let fail = "project references must be local";
    if !safe(path) {
        return Err(fail.into());
    }
    let f = std::fs::File::open(path).map_err(|_| fail)?;
    if f.metadata().map_err(|_| fail)?.len() > 128 * 1024 * 1024 {
        return Err(fail.into());
    }
    let project: anim_core::project::AnimProject =
        serde_json::from_reader(f.take(128 * 1024 * 1024)).map_err(|_| fail)?;
    let mut refs = vec![project.model_path];
    for prop in project.props {
        use anim_core::motion_ops::PropSource;
        match prop.source {
            PropSource::File(p) => refs.push(p),
            PropSource::MeshPreset(id) if !safe_id(&id) => return Err(fail.into()),
            _ => {}
        }
    }
    refs.into_iter()
        .map(|rel| {
            let p = path.parent().ok_or(fail)?.join(rel);
            if !safe(&p) || !p.is_file() || !obstacle_type(&p) {
                return Err(fail.into());
            }
            Ok(p)
        })
        .collect()
}
/// Read asset contents only after the user approved every referenced path.
pub fn check_source(name: &str, args: &Value, approved: &[FileStamp]) -> Result<(), String> {
    if name == "open_project" {
        let path = Path::new(args["path"].as_str().ok_or("project")?);
        let refs = project_refs(path)?;
        if approved.len() != refs.len() + 1 || approved[0] != FileStamp::read(path.to_owned())? {
            return Err("project changed".into());
        }
        for (p, stamp) in refs.into_iter().zip(&approved[1..]) {
            if FileStamp::read(p.clone())? != *stamp {
                return Err("asset changed".into());
            }
            check_asset(&p)?;
        }
    } else if matches!(
        name,
        "preview_attack"
            | "compose_motion"
            | "refine_motion"
            | "load_anim"
            | "load_model"
            | "retarget_anim"
            | "attach_prop"
    ) {
        for p in targets(args)? {
            if !safe(&p) {
                return Err("unsafe asset".into());
            }
            check_asset(&p)?;
        }
    }
    Ok(())
}
fn check_asset(path: &Path) -> Result<(), String> {
    use std::io::Read;
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let fail = "use embedded assets";
    if matches!(ext.as_str(), "glb" | "gltf") {
        let mut f = std::fs::File::open(path).map_err(|_| fail)?;
        let size = if ext == "glb" {
            let mut header = [0; 20];
            f.read_exact(&mut header).map_err(|_| fail)?;
            if &header[..4] != b"glTF" || &header[16..] != b"JSON" {
                return Err(fail.into());
            }
            u32::from_le_bytes(header[12..16].try_into().unwrap()) as u64
        } else {
            f.metadata().map_err(|_| fail)?.len()
        };
        if size > 64 * 1024 * 1024 {
            return Err(fail.into());
        }
        let root: Value = serde_json::from_reader(f.take(size)).map_err(|_| fail)?;
        for key in ["buffers", "images"] {
            for item in root[key].as_array().into_iter().flatten() {
                if item["uri"]
                    .as_str()
                    .is_some_and(|u| !u.starts_with("data:"))
                {
                    return Err(fail.into());
                }
            }
        }
    }
    Ok(())
}

#[test]
fn batch_rejected_check_uses_transport_budget() {
    for cli in [false, true] {
        let v = serde_json::json!({"passed":false,"checks":[{"message":"a".repeat(600*1024)}],"path":"private-canary"});
        let text = production_diagnostic(v, cli);
        let bound = if cli { 512 * 1024 } else { 64 * 1024 };
        assert!(text.len() <= bound && text.len() > bound - 256);
        assert!(!text.contains("private-canary"));
        assert!(text.contains("truncated"));
    }
}
