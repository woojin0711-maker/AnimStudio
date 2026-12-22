//! In-app updates from GitHub Releases.
//!
//! Publishing: bump `version` in the workspace Cargo.toml, push it to main, and run
//! `scripts/release.ps1`, which pushes the matching `vX.Y.Z` tag and uploads `AnimStudio.exe` and
//! `anim_mcp.exe`. Running apps see the new tag on their next start and offer an update button.
//!
//! Uses the system `curl` (built into Windows 10+) so the app needs no HTTP/TLS dependency.

use std::ffi::OsString;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{channel, Receiver};

use eframe::egui;

pub const REPO: &str = "woojin0711-maker/AnimStudio";
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
const APP_ASSET: &str = "AnimStudio.exe";
const MCP_ASSET: &str = "anim_mcp.exe";

#[derive(Debug, Clone)]
pub struct Release {
    pub version: String,
    pub notes: String,
    pub app_url: String,
    pub mcp_url: Option<String>,
}

/// Checks the latest release in the background; `Ok(None)` means already up to date.
pub fn spawn_check(ctx: egui::Context) -> Receiver<Result<Option<Release>, String>> {
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        let _ = tx.send(fetch_latest());
        ctx.request_repaint();
    });
    rx
}

/// Downloads and swaps in the new executables in the background.
pub fn spawn_install(rel: Release, ctx: egui::Context) -> Receiver<Result<(), String>> {
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        let res = std::env::current_exe()
            .map_err(|e| e.to_string())
            .and_then(|exe| {
                let mcp = exe.with_file_name(MCP_ASSET);
                match &rel.mcp_url {
                    Some(url) if mcp.exists() => {
                        let app_new = download_asset(&rel.app_url,&exe)?;
                        let mcp_new = download_asset(url,&mcp).inspect_err(|_| { let _ = std::fs::remove_file(&app_new); })?;
                        install_pair(&exe,&app_new,&mcp,&mcp_new)
                    }
                    _ => install_asset(&rel.app_url,&exe),
                }
            });
        let _ = tx.send(res);
        ctx.request_repaint();
    });
    rx
}

/// Starts the (now replaced) executable again. Called on exit after an install.
pub fn relaunch() {
    if let Ok(exe) = std::env::current_exe() {
        let _ = Command::new(exe).spawn();
    }
}

/// Deletes the `.old` files a previous update left behind (they were still running then).
/// Retries for a few seconds in the background: right after "update and restart" the old
/// process may not have exited yet.
pub fn cleanup_old() {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    std::thread::spawn(move || {
        let targets = [exe.clone(), exe.with_file_name(MCP_ASSET)];
        for _ in 0..20 {
            let mut left = false;
            for t in &targets {
                for p in old_slots(t) {
                    if p.exists() && std::fs::remove_file(&p).is_err() {
                        left = true;
                    }
                }
            }
            if !left {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(500));
        }
    });
}

/// `<name>.old`, then numbered spares used when an older copy is still running and locked.
fn old_slots(target: &Path) -> Vec<PathBuf> {
    std::iter::once(with_suffix(target, "old"))
        .chain((1..10).map(|n| with_suffix(target, &format!("old{n}"))))
        .collect()
}

/// A free place to move the running exe to. An MCP client keeps `anim_mcp.exe.old` running
/// after one update, so the next update cannot delete or overwrite it and needs a spare.
fn free_old_slot(target: &Path) -> PathBuf {
    let slots = old_slots(target);
    slots
        .iter()
        .find(|p| !p.exists() || std::fs::remove_file(p).is_ok())
        .cloned()
        .unwrap_or_else(|| slots[0].clone())
}

fn fetch_latest() -> Result<Option<Release>, String> {
    // Release assets are Windows executables only.
    if !cfg!(windows) {
        return Ok(None);
    }
    let url = format!("https://api.github.com/repos/{REPO}/releases/latest");
    let out = curl(30)
        .args(["-fsSL", "-H", "Accept: application/vnd.github+json"])
        .args(["-H", "User-Agent: AnimStudio-updater", &url])
        .output()
        .map_err(|e| format!("curl 실행 실패: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "릴리스 조회 실패: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let json: serde_json::Value =
        serde_json::from_slice(&out.stdout).map_err(|e| format!("릴리스 정보 해석 실패: {e}"))?;
    let tag = json["tag_name"].as_str().unwrap_or_default();
    if !is_newer(tag, CURRENT_VERSION) {
        return Ok(None);
    }
    let asset_url = |name: &str| {
        json["assets"].as_array().and_then(|assets| {
            assets
                .iter()
                .find(|a| a["name"].as_str() == Some(name))
                .and_then(|a| a["browser_download_url"].as_str())
                .map(str::to_string)
        })
    };
    let Some(app_url) = asset_url(APP_ASSET) else {
        return Err(format!("릴리스 {tag}에 {APP_ASSET} 파일이 없습니다."));
    };
    Ok(Some(Release {
        version: tag.trim_start_matches('v').to_string(),
        notes: json["body"].as_str().unwrap_or_default().to_string(),
        app_url,
        mcp_url: asset_url(MCP_ASSET),
    }))
}

/// Downloads `url` next to `target`, then swaps it in. A running exe can be renamed on Windows
/// but not overwritten, so the current one moves to `<name>.old` and is deleted on the next start.
fn install_asset(url: &str, target: &Path) -> Result<(), String> {
    let new = download_asset(url,target)?;
    swap_asset(target,&new).map(drop)
}

fn download_asset(url: &str, target: &Path) -> Result<PathBuf,String> {
    let new = with_suffix(target, "new");
    let status = curl(600)
        .args(["-fsSL", "--retry", "2", "-o"])
        .arg(&new)
        .arg(url)
        .status()
        .map_err(|e| format!("curl 실행 실패: {e}"))?;
    if !status.success() {
        let _ = std::fs::remove_file(&new);
        return Err(format!("다운로드 실패: {url}"));
    }
    if !looks_like_exe(&new) {
        let _ = std::fs::remove_file(&new);
        return Err("내려받은 파일이 실행 파일이 아닙니다.".to_string());
    }
    Ok(new)
}

fn install_pair(app: &Path, new: &Path, mcp: &Path, mcp_new: &Path) -> Result<(), String> {
    let old = swap_asset(app, new).inspect_err(|_| {
        let _ = std::fs::remove_file(mcp_new);
    })?;
    if let Err(e) = swap_asset(mcp, mcp_new) {
        std::fs::rename(&old, app).map_err(|r| format!("{e}, 앱 복원 실패 {r} ({})", old.display()))?;
        return Err(e);
    }
    Ok(())
}

fn swap_asset(target: &Path, new: &Path) -> Result<PathBuf, String> {
    let old = free_old_slot(target);
    std::fs::rename(target, &old).map_err(|e| {
        let _ = std::fs::remove_file(&new);
        format!("기존 파일을 옮기지 못했습니다 (설치 폴더에 쓰기 권한이 있는지 확인하세요): {e}")
    })?;
    if let Err(e) = std::fs::rename(&new, target) {
        let _ = std::fs::remove_file(new);
        std::fs::rename(&old, target).map_err(|r| format!("{e}, 복원 실패 {r} ({})", old.display()))?;
        return Err(format!("새 파일로 교체하지 못했습니다: {e}"));
    }
    Ok(old)
}

fn looks_like_exe(path: &Path) -> bool {
    let mut head = [0u8; 2];
    let big_enough = std::fs::metadata(path).is_ok_and(|m| m.len() > 1024);
    big_enough
        && std::fs::File::open(path)
            .and_then(|mut f| f.read_exact(&mut head))
            .is_ok()
        && &head == b"MZ"
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut s = OsString::from(path.as_os_str());
    s.push(".");
    s.push(suffix);
    PathBuf::from(s)
}

/// `vX.Y.Z` tag vs `X.Y.Z`, numerically. Anything unparsable is never "newer".
fn is_newer(tag: &str, current: &str) -> bool {
    let parse = |v: &str| -> Option<Vec<u64>> {
        v.trim_start_matches('v').split('.').map(|p| p.parse().ok()).collect()
    };
    matches!((parse(tag), parse(current)), (Some(t), Some(c)) if t > c)
}

/// Gives up after `max_secs`: a connection that hangs would keep the window waiting for good.
fn curl(max_secs: u32) -> Command {
    let mut cmd = Command::new("curl");
    cmd.args(["--connect-timeout", "10", "--max-time", &max_secs.to_string()]);
    cmd.stdin(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gui_45_second_swap_failure_restores_pair() {
        let dir = std::env::temp_dir().join(format!("anim_update_pair_{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let app = dir.join("app.exe");
        let mcp = dir.join("mcp.exe");
        let new = dir.join("app.new");
        for file in [&app, &mcp] {
            std::fs::write(file, b"old").unwrap();
        }
        std::fs::write(&new, b"new").unwrap();
        assert!(install_pair(&app, &new, &mcp, &dir.join("missing")).is_err());
        for file in [&app, &mcp] {
            assert_eq!(std::fs::read(file).unwrap(), b"old");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn version_compare() {
        assert!(is_newer("v0.2.0", "0.1.9"));
        assert!(is_newer("v0.10.0", "0.9.0"));
        assert!(!is_newer("v0.1.0", "0.1.0"));
        assert!(!is_newer("v0.0.9", "0.1.0"));
        assert!(!is_newer("v1.0.0-beta", "0.1.0"));
        assert!(!is_newer("", "0.1.0"));
    }

    #[cfg(windows)]
    #[test]
    fn install_swaps_file_and_keeps_old_copy() {
        let dir = std::env::temp_dir().join(format!("animstudio_update_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("app.exe");
        let source = dir.join("release.exe");
        let fake_exe = |tag: u8| [b"MZ".as_slice(), &[tag; 2048]].concat();
        std::fs::write(&target, fake_exe(1)).unwrap();
        std::fs::write(&source, fake_exe(2)).unwrap();
        let url = format!("file:///{}", source.display().to_string().replace('\\', "/"));

        install_asset(&url, &target).expect("install");
        assert_eq!(std::fs::read(&target).unwrap(), fake_exe(2));
        assert_eq!(std::fs::read(with_suffix(&target, "old")).unwrap(), fake_exe(1));

        // `.old` still running (an MCP client keeps the old anim_mcp.exe open): use a spare slot.
        {
            use std::os::windows::fs::OpenOptionsExt;
            let _lock = std::fs::OpenOptions::new()
                .read(true)
                .share_mode(0)
                .open(with_suffix(&target, "old"))
                .unwrap();
            std::fs::write(&source, fake_exe(3)).unwrap();
            install_asset(&url, &target).expect("install while .old is locked");
            assert_eq!(std::fs::read(&target).unwrap(), fake_exe(3));
            assert_eq!(std::fs::read(with_suffix(&target, "old1")).unwrap(), fake_exe(2));
        }

        // A download that is not an executable must leave the current file alone.
        std::fs::write(&source, vec![b'x'; 4096]).unwrap();
        assert!(install_asset(&url, &target).is_err());
        assert_eq!(std::fs::read(&target).unwrap(), fake_exe(3));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Hits the real GitHub API: `cargo test -p anim_app -- --ignored live_`.
    #[test]
    #[ignore]
    fn live_release_lookup() {
        let res = fetch_latest();
        println!("{res:?}");
        assert!(res.is_ok());
    }
}
