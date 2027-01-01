//! Files that appear together or not at all.
//!
//! Everything is written into a hidden folder beside its destination and moved into place at the end. A failure on
//! the way, or in the middle of the moving, leaves what was there before.
use serde_json::{json, Value};
use std::io::{Error, ErrorKind, Result};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

struct Item {
    /// The hidden folder. What it holds goes under `home`.
    dir: PathBuf,
    home: PathBuf,
    /// `home` the way the caller wrote it, for the answer.
    given: PathBuf,
}

#[derive(Default)]
pub struct Staged(Vec<Item>);

impl Staged {
    /// Where to write what is meant for `target`, a file or a folder. The name stays: some formats write it inside.
    pub fn place(&mut self, target: &str) -> Result<PathBuf> {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        if target.trim().is_empty() {
            return Err(Error::new(ErrorKind::InvalidInput, "저장할 경로가 비어 있습니다."));
        }
        let full = std::path::absolute(target)?;
        let given = Path::new(target);
        // A drive has no name of its own: its contents go straight into it.
        let (home, name, given) = match full.file_name() {
            Some(name) => (full.parent().unwrap_or(&full).to_path_buf(), Some(name), given.parent().unwrap_or(given)),
            None => (full.clone(), None, given),
        };
        let near = home.ancestors().find(|p| p.is_dir()).ok_or_else(|| Error::new(ErrorKind::NotFound, format!("없는 드라이브입니다: {}", full.display())))?;
        let dir = near.join(format!(".animstudio_{}_{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        std::fs::create_dir(&dir)?;
        let staged = name.map_or_else(|| dir.clone(), |n| dir.join(n));
        self.0.push(Item { dir, home, given: given.to_path_buf() });
        Ok(staged)
    }

    /// Is `path` really inside one of the hidden folders? Whatever is written elsewhere could not be taken back.
    pub fn holds(&self, path: &Path) -> bool {
        !path.components().any(|c| c == Component::ParentDir) && self.0.iter().any(|i| path.starts_with(&i.dir))
    }

    /// Puts the caller's own paths back into an answer.
    pub fn restore(&self, answer: &mut Value) {
        match answer {
            Value::String(s) => {
                let own = self.0.iter().find_map(|i| Some(i.given.join(Path::new(s.as_str()).strip_prefix(&i.dir).ok()?)));
                if let Some(p) = own {
                    *answer = json!(p);
                }
            }
            Value::Array(a) => a.iter_mut().for_each(|v| self.restore(v)),
            Value::Object(o) => o.values_mut().for_each(|v| self.restore(v)),
            _ => {}
        }
    }

    /// Moves everything into place, in the order it was asked for. On an error all of it is taken back.
    /// If restoring an overwritten file also fails, its backup file is preserved and reported in the error.
    pub fn commit(self) -> Result<()> {
        self.commit_inner(|_| {})
    }

    fn commit_inner(mut self, before_rollback: impl FnOnce(&[(PathBuf, Option<PathBuf>)])) -> Result<()> {
        // What to undo, newest last: `(file put in place, what stood there before)`, and folders made on the way.
        let mut moved: Vec<(PathBuf, Option<PathBuf>)> = Vec::new();
        let mut made: Vec<PathBuf> = Vec::new();
        let done = self.0.iter().try_for_each(|item| {
            let mut files = Vec::new();
            list(&item.dir, &mut files)?;
            for file in files {
                let to = item.home.join(file.strip_prefix(&item.dir).map_err(Error::other)?);
                let parent = to.parent().unwrap_or(&item.home);
                made.extend(parent.ancestors().take_while(|p| !p.exists()).map(Path::to_path_buf).collect::<Vec<_>>().into_iter().rev());
                std::fs::create_dir_all(parent)?;
                if to.is_dir() {
                    return Err(Error::new(ErrorKind::AlreadyExists, format!("같은 이름의 폴더가 있습니다: {}", to.display())));
                }
                let old = if to.exists() {
                    let keep = item.dir.join(format!("{}.before", moved.len()));
                    std::fs::rename(&to, &keep)?;
                    Some(keep)
                } else {
                    None
                };
                // Noted first, so that the old file returns even when the new one cannot take its place.
                moved.push((to.clone(), old));
                std::fs::rename(&file, &to)?;
            }
            Ok(())
        });
        if let Err(err) = done {
            before_rollback(&moved);
            let mut kept_backups: Vec<PathBuf> = Vec::new();
            let mut rollback_notes: Vec<String> = Vec::new();
            for (to, old) in moved.iter().rev() {
                if let Err(remove_err) = std::fs::remove_file(to) {
                    if old.is_none() && remove_err.kind() != std::io::ErrorKind::NotFound {
                        rollback_notes.push(format!("새 파일 삭제 실패: {} ({remove_err})", to.display()));
                    }
                }
                if let Some(old) = old {
                    if let Err(restore_err) = std::fs::rename(old, to) {
                        kept_backups.push(old.clone());
                        rollback_notes.push(format!(
                            "복원 실패(원본 백업 보존): {} -> {} ({restore_err})",
                            old.display(),
                            to.display()
                        ));
                    }
                }
            }
            for dir in made.iter().rev() {
                let _ = std::fs::remove_dir(dir);
            }
            if !rollback_notes.is_empty() {
                // Keep staging directories that hold un-restored backups so Drop never deletes them.
                self.0.retain(|item| !kept_backups.iter().any(|b| b.starts_with(&item.dir)));
                return Err(Error::new(
                    err.kind(),
                    format!("{err}; {}", rollback_notes.join("; ")),
                ));
            }
            return Err(err);
        }
        Ok(())
    }
}

impl Drop for Staged {
    fn drop(&mut self) {
        for item in &self.0 {
            let _ = std::fs::remove_dir_all(&item.dir);
        }
    }
}

fn list(dir: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() { list(&path, out)? } else { out.push(path) }
    }
    out.sort();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_move_leaves_everything_as_it_was() {
        let root = std::env::temp_dir().join(format!("animstudio_staged_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("taken.fbx")).unwrap();
        std::fs::write(root.join("old.fbx"), "old").unwrap();
        let write = |last: &str| {
            let mut s = Staged::default();
            for name in ["old.fbx", "new/deep/b.fbx", last] {
                std::fs::write(s.place(root.join(name).to_str().unwrap()).unwrap(), "new").unwrap();
            }
            s
        };
        let names = || {
            let mut v: Vec<_> = std::fs::read_dir(&root).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
            v.sort();
            v
        };
        // A folder stands where the last file should go.
        write("taken.fbx").commit().unwrap_err();
        assert_eq!(names(), ["old.fbx", "taken.fbx"]);
        assert_eq!(std::fs::read(root.join("old.fbx")).unwrap(), b"old");
        // Never committed: nothing is left either.
        drop(write("c.fbx"));
        assert!(!names().iter().any(|n| n.starts_with('.') || n == "c.fbx"));
        write("c.fbx").commit().unwrap();
        assert_eq!(names(), ["c.fbx", "new", "old.fbx", "taken.fbx"]);
        assert_eq!(std::fs::read(root.join("old.fbx")).unwrap(), b"new");
        assert!(root.join("new/deep/b.fbx").exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn answers_name_the_callers_paths() {
        let root = std::env::temp_dir().join(format!("animstudio_staged_names_{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let mut s = Staged::default();
        let target = root.join("set");
        let dir = s.place(target.to_str().unwrap()).unwrap();
        let mut v = json!({"files":[dir.join("a.fbx")],"n":1,"exported":dir});
        s.restore(&mut v);
        assert_eq!(v, json!({"files":[target.join("a.fbx")],"n":1,"exported":target}));
        assert!(s.place(" ").is_err());
        assert!(s.holds(&dir) && s.holds(&dir.join("a.fbx")));
        assert!(!s.holds(&root.join("a.fbx")) && !s.holds(&dir.join("../../a.fbx")) && !s.holds(&dir.join(root.join("a.fbx"))));
        drop(s);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn rollback_reports_new_file_removal_failure() {
        let root = std::env::temp_dir().join(format!(
            "animstudio_staged_remove_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let new = root.join("new.fbx");
        let taken = root.join("taken.fbx");
        std::fs::create_dir_all(&taken).unwrap();
        let mut staged = Staged::default();
        for dest in [&new, &taken] {
            std::fs::write(staged.place(dest.to_str().unwrap()).unwrap(), b"new").unwrap();
        }
        let err = staged
            .commit_inner(|moved| {
                assert_eq!(moved[0], (new.clone(), None));
                std::fs::remove_file(&new).unwrap();
                std::fs::create_dir(&new).unwrap();
            })
            .unwrap_err()
            .to_string();
        std::fs::remove_dir_all(&root).unwrap();
        assert!(
            err.contains("새 파일 삭제 실패") && err.contains(&new.display().to_string()),
            "{err}"
        );
    }

    #[test]
    fn rollback_failure_preserves_backup_and_reports_path() {
        let root = std::env::temp_dir().join(format!(
            "animstudio_staged_double_fail_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        std::fs::create_dir_all(root.join("taken.fbx")).unwrap();
        let old_target = root.join("old.fbx");
        std::fs::write(&old_target, b"old-precious-data").unwrap();

        let mut s = Staged::default();
        std::fs::write(s.place(old_target.to_str().unwrap()).unwrap(), b"new-1").unwrap();
        std::fs::write(s.place(root.join("taken.fbx").to_str().unwrap()).unwrap(), b"new-2").unwrap();

        let mut backup_path: Option<PathBuf> = None;
        let err = s
            .commit_inner(|moved| {
                // Replace the first committed file with a directory so rollback cannot restore over it.
                let (to, old) = &moved[0];
                backup_path = old.clone();
                std::fs::remove_file(to).unwrap();
                std::fs::create_dir(to).unwrap();
            })
            .unwrap_err();

        let backup = backup_path.expect("backup path should have been created");
        assert!(
            backup.is_file(),
            "backup file must survive Drop when rollback fails: {}",
            backup.display()
        );
        assert_eq!(std::fs::read(&backup).unwrap(), b"old-precious-data");
        let msg = err.to_string();
        assert!(
            msg.contains(&backup.display().to_string()),
            "error must report preserved backup path: {msg}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(windows)]
    #[test]
    fn windows_locked_file_rollback_failure_preserves_backup() {
        use std::os::windows::fs::OpenOptionsExt;

        let root = std::env::temp_dir().join(format!(
            "animstudio_staged_winlock_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        std::fs::create_dir_all(root.join("taken.fbx")).unwrap();
        let old_target = root.join("old.fbx");
        std::fs::write(&old_target, b"old-windows-data").unwrap();

        let mut s = Staged::default();
        std::fs::write(s.place(old_target.to_str().unwrap()).unwrap(), b"new-1").unwrap();
        std::fs::write(s.place(root.join("taken.fbx").to_str().unwrap()).unwrap(), b"new-2").unwrap();

        let mut backup_path: Option<PathBuf> = None;
        let mut lock_handle: Option<std::fs::File> = None;
        let err = s
            .commit_inner(|moved| {
                // Hold an exclusive Windows handle on the newly committed target so rollback cannot replace it.
                let (to, old) = &moved[0];
                backup_path = old.clone();
                let handle = std::fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .share_mode(0)
                    .open(to)
                    .unwrap();
                lock_handle = Some(handle);
            })
            .unwrap_err();
        drop(lock_handle);

        let backup = backup_path.expect("backup path should have been created");
        assert!(
            backup.is_file(),
            "backup file must survive Drop under Windows file lock: {}",
            backup.display()
        );
        assert_eq!(std::fs::read(&backup).unwrap(), b"old-windows-data");
        assert!(
            err.to_string().contains(&backup.display().to_string()),
            "error must report preserved backup path: {err}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
