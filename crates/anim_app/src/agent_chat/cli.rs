use super::*;
use std::{
    io::{BufReader, Read, Write},
    path::PathBuf,
    process::{Command, Stdio},
};
#[cfg(windows)]
mod win {
    use std::{
        mem::size_of,
        os::windows::{io::AsRawHandle, process::CommandExt},
        process::{Child, Command},
    };
    use windows_sys::Win32::{
        Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE},
        System::{Diagnostics::ToolHelp::*, JobObjects::*, Threading::*},
    };
    pub struct Job(HANDLE);
    impl Drop for Job {
        fn drop(&mut self) {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
    // Start suspended: no child can escape during the interval before AssignProcessToJobObject.
    pub fn spawn(cmd: &mut Command) -> Option<(Child, Job)> {
        // SAFETY: each owned handle is closed once. Only resume the primary thread of our suspended child.
        unsafe {
            let raw = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if raw.is_null() {
                return None;
            }
            let job = Job(raw);
            let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            if SetInformationJobObject(
                raw,
                JobObjectExtendedLimitInformation,
                (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            ) == 0
            {
                return None;
            }
            let mut child = cmd
                .creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED)
                .spawn()
                .ok()?;
            let mut resumed = false;
            if AssignProcessToJobObject(raw, child.as_raw_handle()) != 0 {
                let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
                if snapshot != INVALID_HANDLE_VALUE {
                    let mut item = THREADENTRY32 {
                        dwSize: size_of::<THREADENTRY32>() as u32,
                        ..Default::default()
                    };
                    let mut found = Thread32First(snapshot, &mut item);
                    while found != 0 {
                        if item.th32OwnerProcessID == child.id() {
                            let thread = OpenThread(THREAD_SUSPEND_RESUME, 0, item.th32ThreadID);
                            if !thread.is_null() {
                                resumed = ResumeThread(thread) == 1;
                                CloseHandle(thread);
                            }
                            break;
                        }
                        found = Thread32Next(snapshot, &mut item)
                    }
                    CloseHandle(snapshot);
                }
            }
            if !resumed {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
            Some((child, job))
        }
    }
}
#[cfg(not(windows))]
mod win {
    pub fn spawn(_: &mut std::process::Command) -> Option<(std::process::Child, ())> {
        None
    }
}
fn executable(p: Provider) -> Option<PathBuf> {
    let home = std::env::var_os("USERPROFILE").map(PathBuf::from);
    let name = if p == Provider::Codex {
        "codex.exe"
    } else {
        "claude.exe"
    };
    let mut candidates = Vec::new();
    if let Some(home) = home {
        candidates.extend([
            home.join(".local/bin").join(name),
            home.join("scoop/shims").join(name),
        ]);
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        candidates.push(
            PathBuf::from(local)
                .join("Microsoft/WinGet/Links")
                .join(name),
        );
    }
    for root in ["ProgramFiles", "ProgramFiles(x86)"]
        .into_iter()
        .filter_map(std::env::var_os)
    {
        let sub = if p == Provider::Codex {
            "Codex"
        } else {
            "Claude"
        };
        candidates.push(PathBuf::from(root).join(sub).join(name));
    }
    if let (Provider::Codex, Some(appdata)) = (p, std::env::var_os("APPDATA")) {
        let npm=PathBuf::from(appdata).join("npm/node_modules/@openai/codex/node_modules/@openai/codex-win32-x64/vendor/x86_64-pc-windows-msvc");
        candidates.extend([npm.join("bin/codex.exe"), npm.join("codex/codex.exe")]);
    }
    if let Some(path) = std::env::var_os("PATH") {
        candidates.extend(std::env::split_paths(&path).map(|d| d.join(name)));
    }
    let cwd = std::env::current_dir().ok()?.canonicalize().ok()?;
    candidates.into_iter().find(|f| eligible(f, &cwd))
}
fn eligible(f: &std::path::Path, cwd: &std::path::Path) -> bool {
    if !f.is_absolute() || f.to_string_lossy().starts_with(['\\', '/']) && cfg!(windows) {
        return false;
    }
    // Check both the directory and the final target (winget links can point elsewhere).
    let outside = |p: &std::path::Path| {
        p.canonicalize().is_ok_and(|p| {
            let lower = |p: &std::path::Path| PathBuf::from(p.to_string_lossy().to_lowercase());
            !lower(&p).starts_with(lower(cwd))
        })
    };
    f.parent().is_some_and(outside) && f.is_file() && outside(f)
}
fn clean(cmd: &mut Command) {
    cmd.env_clear();
    for name in [
        "PATH",
        "PATHEXT",
        "SYSTEMROOT",
        "WINDIR",
        "COMSPEC",
        "TEMP",
        "TMP",
        "USERPROFILE",
        "HOME",
        "APPDATA",
        "LOCALAPPDATA",
        "PROGRAMFILES",
        "PROGRAMFILES(X86)",
        "PROGRAMDATA",
        "CODEX_HOME",
        "CLAUDE_CONFIG_DIR",
        "HOMEDRIVE",
        "HOMEPATH",
        "USERNAME",
    ] {
        if let Some(v) = std::env::var_os(name) {
            cmd.env(name, v);
        }
    }
}
pub fn probe() -> Receiver<String> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut lines = vec![];
        for p in [Provider::Codex, Provider::Claude] {
            let version = (|| {
                let path = executable(p)?;
                let mut cmd = Command::new(&path);
                clean(&mut cmd);
                cmd.arg("--version")
                    .stdin(Stdio::null())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null());
                let (mut child, _job) = win::spawn(&mut cmd)?;
                let start = Instant::now();
                while start.elapsed() < Duration::from_secs(6) {
                    if let Some(exit) = child.try_wait().ok()? {
                        if !exit.success() {
                            return None;
                        }
                        let mut s = String::new();
                        child.stdout.take()?.take(256).read_to_string(&mut s).ok()?;
                        let ver = s.split_whitespace().find(|x| {
                            x.contains('.') && x.chars().all(|c| c.is_ascii_digit() || c == '.')
                        })?;
                        return Some(format!("{ver}\n{}", path.display()));
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
                None
            })();
            lines.push(format!(
                "{}  {}",
                p.title(),
                version.unwrap_or_else(|| t(
                    "찾지 못했거나 실행할 수 없습니다.",
                    "Not found or not executable."
                )
                .into())
            ));
        }
        let _ = tx.send(lines.join("\n"));
    });
    rx
}
fn configure(
    cmd: &mut Command,
    req: &Request,
    mcp: &std::path::Path,
    dir: &std::path::Path,
    port: u16,
    token: &str,
) -> Option<()> {
    clean(cmd);
    cmd.current_dir(dir)
        .env("ANIMSTUDIO_RPC_PORT", port.to_string())
        .env("ANIMSTUDIO_CHAT_TOKEN", token);
    let path = mcp.to_str()?;
    if req.provider == Provider::Codex {
        cmd.args([
            "exec",
            "--json",
            "--ephemeral",
            "--no-subagents",
            "--ignore-user-config",
            "--ignore-rules",
            "--sandbox",
            "read-only",
            "--skip-git-repo-check",
        ]);
        for setting in [
            "approval_policy=\"never\"",
            "web_search=\"disabled\"",
            "features.shell_tool=false",
            "features.unified_exec=false",
            "features.computer_use=false",
            "mcp_servers.animstudio.required=true",
            "mcp_servers.animstudio.args=[\"--chat-bridge\"]",
            "mcp_servers.animstudio.env_vars=[\"ANIMSTUDIO_RPC_PORT\",\"ANIMSTUDIO_CHAT_TOKEN\"]",
            "mcp_servers.animstudio.default_tools_approval_mode=\"approve\"",
            "mcp_servers.animstudio.tool_timeout_sec=720",
        ] {
            cmd.arg("-c").arg(setting);
        }
        cmd.arg("-c")
            .arg(format!("mcp_servers.animstudio.command={}", json!(path)));
        if !req.model.is_empty() {
            cmd.arg("--model").arg(&req.model);
        }
        cmd.arg("-");
    } else {
        let config = json!({"mcpServers":{"animstudio":{"type":"stdio","command":path,"args":["--chat-bridge"],"env":{"ANIMSTUDIO_RPC_PORT":port.to_string()}}}});
        cmd.args([
            "-p",
            "--verbose",
            "--input-format",
            "text",
            "--output-format",
            "stream-json",
            "--no-session-persistence",
            "--restricted",
            "--tools",
            "",
            "--strict-mcp-config",
            "--mcp-config",
        ])
        .arg(config.to_string())
        .args([
            "--allowedTools",
            "mcp__animstudio__*",
            "--permission-mode",
            "dontAsk",
            "--permission-prompts",
            "none",
        ]);
        if !req.model.is_empty() {
            cmd.arg("--model").arg(&req.model);
        }
    }
    Some(())
}
#[derive(Default)]
struct Stream {
    answer: String,
    done: bool,
}
impl Stream {
    fn event(&mut self, v: &Value) -> bool {
        match v["type"].as_str() {
            Some("item.completed") if v["item"]["type"] == "agent_message" => {
                self.answer = v["item"]["text"].as_str().unwrap_or("").into()
            }
            Some("turn.completed") => self.done = true,
            Some("turn.failed" | "error") => return false,
            Some("result") => {
                if v["is_error"] == true || v["subtype"] != "success" {
                    return false;
                }
                self.answer = v["result"].as_str().unwrap_or("").into();
                self.done = true
            }
            _ => {}
        }
        true
    }
}
fn process(cmd: &mut Command, prompt: String, bus: &Bus) -> Result<String, String> {
    let fail = t(
        "CLI 연결이나 로그인을 확인하세요.",
        "Check the CLI connection and sign-in.",
    );
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let (mut child, job) = win::spawn(cmd).ok_or(fail)?;
    let mut stdin = child.stdin.take().ok_or(fail)?;
    let stdout = child.stdout.take().ok_or(fail)?;
    let mut stderr = child.stderr.take().ok_or(fail)?;
    std::thread::spawn(move || {
        let _ = stdin.write_all(prompt.as_bytes());
    });
    std::thread::spawn(move || {
        let _ = std::io::copy(&mut stderr, &mut std::io::sink());
    });
    let (tx, rx) = mpsc::sync_channel(16);
    std::thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        let mut n = 0;
        while let Ok(s) = anim_core::tools::bridge::line(&mut reader, 1024 * 1024) {
            n += s.len();
            if n > 8 * 1024 * 1024 {
                let _ = tx.send(None);
                break;
            }
            let Ok(v) = serde_json::from_str::<Value>(s.trim_start_matches('\u{feff}')) else {
                continue;
            };
            if !v["type"].is_string() {
                continue;
            }
            if tx.send(Some(v)).is_err() {
                break;
            }
        }
    });
    let start = Instant::now();
    let mut state = Stream::default();
    let result = loop {
        if bus.stopped() || start.elapsed() > Duration::from_secs(900) {
            break Err(fail.into());
        }
        match rx.recv_timeout(Duration::from_millis(40)) {
            Ok(Some(v)) if state.event(&v) => {}
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                if let Some(status) = child.try_wait().map_err(|_| fail)? {
                    if status.success() && state.done && !state.answer.trim().is_empty() {
                        break Ok(state.answer);
                    }
                    break Err(fail.into());
                }
                std::thread::sleep(Duration::from_millis(20))
            }
            _ => break Err(fail.into()),
        }
    };
    drop(job);
    let _ = child.wait();
    result
}
// Only a directory we just created with a random non-user-controlled name
// is owned. Re-check the parent and reject replacement junctions at cleanup.
struct WorkingDir {
    path: PathBuf,
    root: PathBuf,
    name: String,
}
impl WorkingDir {
    fn root() -> Option<PathBuf> {
        #[cfg(not(test))]
        let base = std::env::temp_dir();
        #[cfg(test)]
        let base = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target");
        base.canonicalize().ok()
    }
    fn create() -> Option<Self> {
        let root = Self::root()?;
        let name = format!("AnimStudio-{}", secrets::token()?);
        let path = root.join(&name);
        std::fs::create_dir(&path).ok()?;
        Some(Self { path, root, name })
    }
}
impl Drop for WorkingDir {
    fn drop(&mut self) {
        if self
            .name
            .strip_prefix("AnimStudio-")
            .is_some_and(anim_core::tools::bridge::valid_token)
            && self.path == self.root.join(&self.name)
            && self.path.parent() == Some(self.root.as_path())
            && !paths::link(&self.path)
            && self.path.canonicalize().as_ref().ok() == Some(&self.path)
            && Self::root().as_ref() == Some(&self.root)
        {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }
}
pub fn run(req: &Request, bus: &Bus) -> Result<String, String> {
    let fail = t(
        "CLI와 같은 빌드의 anim_mcp.exe가 필요합니다.",
        "Check the CLI and matching anim_mcp.exe.",
    );
    let (port, token) = req.cli_config.as_ref().ok_or(fail)?;
    let mcp = std::env::current_exe()
        .map_err(|_| fail)?
        .with_file_name("anim_mcp.exe");
    if !mcp.is_file() {
        return Err(fail.into());
    }
    let mut cmd = Command::new(executable(req.provider).ok_or(fail)?);
    let dir = WorkingDir::create().ok_or(fail)?;
    configure(&mut cmd, req, &mcp, &dir.path, *port, token)
        .ok_or_else(|| fail.to_owned())
        .and_then(|_| process(&mut cmd, req.prompt.clone(), bus))
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    #[test]
    fn absolute_install_allowed_cwd_rejected_and_owned_dir_cleaned() {
        let work = WorkingDir::create().unwrap();
        let dir = work.path.clone();
        let nested = dir.join("Program Files");
        std::fs::create_dir(&nested).unwrap();
        std::fs::write(nested.join("cli.exe"), "mock").unwrap();
        let raw = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target")
            .join(&work.name)
            .join("Program Files/cli.exe");
        let unrelated = std::env::temp_dir().canonicalize().unwrap();
        assert!(eligible(&raw, &unrelated));
        assert!(!eligible(&raw, &dir));
        assert!(!eligible(std::path::Path::new("cli.exe"), &dir));
        drop(work);
        assert!(!dir.exists());
    }
    #[test]
    fn mock_cli_child_and_no_key_forwarding() {
        let (tx, _rx) = mpsc::sync_channel(4);
        let bus = Bus {
            tx,
            stop: Arc::new(AtomicBool::new(false)),
            ctx: egui::Context::default(),
        };
        for provider in [Provider::Codex, Provider::Claude] {
            let req = Request {
                provider,
                key: "secret-canary".into(),
                base: String::new(),
                model: String::new(),
                timeout: 5,
                prompt: "test".into(),
                cli_config: None,
            };
            let mut cmd = Command::new("fixture.exe");
            configure(
                &mut cmd,
                &req,
                std::path::Path::new(r"C:\작업 폴더\anim_mcp.exe"),
                std::path::Path::new("C:\\"),
                12345,
                "bridge-canary",
            )
            .unwrap();
            let args = format!("{:?}", cmd.get_args().collect::<Vec<_>>());
            assert!(
                args.contains("--chat-bridge")
                    && !args.contains("bridge-canary")
                    && !args.contains("secret-canary")
            );
            if provider == Provider::Codex {
                for blocked in ["shell_tool", "unified_exec", "computer_use"] {
                    assert!(args.contains(&format!("features.{blocked}=false")));
                }
            }
            assert!(!cmd
                .get_envs()
                .any(|(k, v)| k.to_string_lossy().contains("API_KEY")
                    || v.is_some_and(|x| x == "secret-canary")));
            let mut mock = Command::new("powershell.exe");
            clean(&mut mock);
            mock.args(["-NoProfile","-NonInteractive","-Command",if provider==Provider::Codex{
                r#"'';'diagnostic banner';'{"type":"item.completed","item":{"type":"agent_message","text":"ok"}}';'{"type":"turn.completed"}'"#
            }else{r#"'startup log';'';'{"type":"result","subtype":"success","result":"ok"}'"#}]);
            assert_eq!(process(&mut mock, "fixture".into(), &bus).unwrap(), "ok");
        }
    }
}

#[cfg(all(test, windows))]
#[test]
fn cancel_mock_process_with_descendant() {
    let (tx, _rx) = mpsc::sync_channel(4);
    let bus = Bus {
        tx,
        stop: Arc::new(AtomicBool::new(false)),
        ctx: egui::Context::default(),
    };
    let stop = bus.clone();
    let mut mock = Command::new("powershell.exe");
    clean(&mut mock);
    mock.args([
        "-NoProfile",
        "-NonInteractive",
        "-Command",
        "powershell.exe -NoProfile -NonInteractive -Command 'Start-Sleep -Seconds 30'",
    ]);
    let start = Instant::now();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(1200));
        stop.cancel()
    });
    assert!(process(&mut mock, "fixture".into(), &bus).is_err());
    assert!(bus.stopped() && start.elapsed() < Duration::from_secs(10));
}
