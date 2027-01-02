//! A room owns its writer even while parked. The editor never hands mutable
//! document state or the thread-local joint limit settings to the writer.
use super::*;
use anim_core::project::{validate_no_asset_collision, CompressedProject};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

type Writer = JoinHandle<Result<Option<Written>, String>>;

#[derive(Default)]
pub(super) struct State {
    epoch: Arc<Mutex<u64>>,
    job: Option<(u64, Writer)>,
    last: Option<Written>,
    #[cfg(test)]
    pause: Option<std::sync::mpsc::Receiver<()>>,
    #[cfg(test)]
    pub(super) ticks: usize,
}

/// Only the revision and state outside history are needed to reject idle ticks.
/// Keep typed values so there is no JSON pass over props, poses or animation keys
/// on the UI thread. A clone of a checkpoint (e.g. RPC rollback) shares this data.
#[derive(Debug, Default, PartialEq)]
pub(super) struct EditKey {
    revision: u64,
    names: Vec<(String, Vec<String>, Vec<String>)>,
    poses: PoseLibrary,
    colliders: Vec<BodyCollider>,
    props: Vec<SavedProp>,
    bone_edits: Vec<BoneEdit>,
    model_path: Option<PathBuf>,
    rig_rev: u64,
    joints: BTreeMap<String, anim_core::JointLimit>,
    limits: BTreeMap<String, anim_core::AnatomicalJointLimit>,
    overrides: BTreeMap<String, bool>,
}

impl AnimApp {
    pub(super) fn edit_key(&self) -> Arc<EditKey> {
        Arc::new(EditKey {
            revision: self.history.revision(),
            names: stack_names(self.committed_stacks())
                .into_iter()
                .map(|(clip, layers, markers)| {
                    (
                        clip.to_owned(),
                        layers.into_iter().map(str::to_owned).collect(),
                        markers.into_iter().map(str::to_owned).collect(),
                    )
                })
                .collect(),
            poses: self.pose_library.clone(),
            colliders: self.physics_ui.colliders.clone(),
            props: self.saved_props(),
            bone_edits: self.bone_edits.clone(),
            model_path: self.model_path.clone(),
            rig_rev: self.rig_ui.rev,
            joints: anim_core::joint_limit_overrides(),
            limits: anim_core::anatomical_limit_overrides(),
            overrides: self.main_joint_overrides.clone(),
        })
    }
}

#[derive(Clone)]
struct Written {
    key: Arc<EditKey>,
    digest: u64,
    rig_rev: u64,
    slot: PathBuf,
    modified: Option<SystemTime>,
}

pub(super) struct Snapshot {
    pub slot: PathBuf,
    pub rig: PathBuf,
    pub stage: bool,
    pub proj: AnimProject,
    pub id: u64,
    pub about: String,
    pub model_path: Option<PathBuf>,
    pub bake: Option<Model>,
    pub rig_rev: u64,
}

impl Snapshot {
    fn write(
        mut self,
        epoch: &Mutex<u64>,
        expected: u64,
        key: Arc<EditKey>,
        previous: Option<Written>,
        #[cfg(test)] pause: Option<std::sync::mpsc::Receiver<()>>,
    ) -> Result<Option<Written>, String> {
        let source = PathBuf::from(&self.proj.model_path);
        let mut protected = vec![source.as_path(), self.rig.as_path()];
        protected.extend(self.model_path.as_deref());
        validate_no_asset_collision(&self.slot, &self.proj, &protected)
            .map_err(|e| e.to_string())?;
        if self.stage {
            self.proj.model_path = std::path::absolute(&self.rig)
                .map_err(|e| e.to_string())?
                .display()
                .to_string();
            if self.bake.is_some() {
                self.proj.bone_edits.clear();
            }
        }
        let image = CompressedProject::prepare(&self.slot, &self.proj, (self.id, &self.about))
            .map_err(|e| e.to_string())?;
        let digest = image.json_hash;
        // Undo may bump the revision yet return to the last verified recovery image.
        // Never reuse a slot that rotated away or lost a companion file.
        if let Some(last) = previous.filter(|last| {
            !self.stage
                && last.digest == digest
                && last.rig_rev == self.rig_rev
                && last.modified.is_some()
                && last.modified == modified(&last.slot)
                && autosave_work(&last.slot).is_some_and(|(id, _)| id == self.id)
        }) {
            // This revision is already on disk. Preserve the verified slot and
            // its mtime; the collector still checks the epoch before accepting it.
            return Ok(Some(Written { key, ..last }));
        }
        let glb = self
            .bake
            .as_ref()
            .map(|model| anim_core::io::glb_exporter::glb_bytes(model, &[]))
            .transpose()
            .map_err(|e| e.to_string())?;
        #[cfg(test)]
        if let Some(rx) = pause {
            let _ = rx.recv();
        }

        // Checking an atomic flag before rename alone races cleanup. Hold the
        // same lock through BOTH renames (or the existing pair rollback).
        let current = epoch.lock().unwrap_or_else(|e| e.into_inner());
        if *current != expected {
            return Ok(None);
        }
        let commit = || image.commit().map_err(|e| e.to_string());
        if self.stage {
            save_pair(
                &self.slot,
                &self.rig,
                |tmp| {
                    use std::io::Write;
                    if let Some(bytes) = glb {
                        tmp.write_all(&bytes).map_err(|e| e.to_string())
                    } else {
                        std::fs::File::open(&source)
                            .and_then(|mut f| std::io::copy(&mut f, tmp))
                            .map(drop)
                            .map_err(|e| e.to_string())
                    }
                },
                commit,
            )?;
        } else {
            commit()?;
            if !same_file_path(&source, &self.rig) {
                let _ = std::fs::remove_file(&self.rig);
            }
        }
        Ok(Some(Written {
            key,
            digest,
            rig_rev: self.rig_rev,
            modified: modified(&self.slot),
            slot: self.slot,
        }))
    }
}

impl State {
    pub(super) fn invalidate(&mut self) {
        let mut epoch = self.epoch.lock().unwrap_or_else(|e| e.into_inner());
        *epoch = epoch.wrapping_add(1);
        self.last = None;
    }

    pub(super) fn running(&self) -> bool {
        self.job.is_some()
    }

    pub(super) fn start(
        &mut self,
        snapshot: Snapshot,
        key: Arc<EditKey>,
        ctx: egui::Context,
    ) -> Result<(), String> {
        if self.running() {
            return Ok(());
        }
        let epoch = self.epoch.clone();
        let expected = *epoch.lock().unwrap_or_else(|e| e.into_inner());
        let last = self.last.clone();
        #[cfg(test)]
        let pause = self.pause.take();
        let writer = std::thread::Builder::new()
            .name("animstudio-autosave".into())
            .spawn(move || {
                let result = snapshot.write(
                    &epoch,
                    expected,
                    key,
                    last,
                    #[cfg(test)]
                    pause,
                );
                ctx.request_repaint();
                result
            })
            .map_err(|e| e.to_string())?;
        self.job = Some((expected, writer));
        Ok(())
    }
}

impl AnimApp {
    pub(super) fn collect_autosave(&mut self, wait: bool) {
        let state = &mut self.autosave;
        if !wait && state.job.as_ref().is_none_or(|(_, job)| !job.is_finished()) {
            return;
        }
        let Some((expected, writer)) = state.job.take() else {
            return;
        };
        let result = writer
            .join()
            .unwrap_or_else(|_| Err("자동 저장 스레드가 중단되었습니다.".into()));
        if *state.epoch.lock().unwrap_or_else(|e| e.into_inner()) != expected {
            return;
        }
        match result {
            Ok(Some(written)) => {
                self.checked_key = written.key.clone();
                state.last = Some(written);
            }
            Ok(None) => {}
            Err(e) => self.status_msg = format!("자동 저장 실패: {e}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{regression_app, rig_fixture, TEST_DEVICE};
    use super::*;

    struct Scratch(PathBuf, Option<PathBuf>);
    impl Scratch {
        fn new() -> Self {
            let dir = bundle_directory().unwrap();
            let prev = TEST_PREFS_PATH.replace(Some(dir.join("ui_prefs.json")));
            Self(dir, prev)
        }
    }
    impl Drop for Scratch {
        fn drop(&mut self) {
            TEST_PREFS_PATH.set(self.1.take());
            std::fs::remove_dir_all(&self.0).unwrap();
        }
    }

    fn due(app: &mut AnimApp) {
        app.prefs.autosave_enabled = true;
        app.prefs.autosave_minutes = 1;
        app.last_autosave = Instant::now() - Duration::from_secs(61);
    }

    #[test]
    fn audit_minimized_logic_saves_committed_snapshot_once_and_reads_back() {
        let _device = TEST_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
        let _dir = Scratch::new();
        let mut app = regression_app();
        let mut frame = eframe::Frame::_new_kittest();
        let ctx = egui::Context::default();
        let mut input = egui::RawInput::default();
        input
            .viewports
            .get_mut(&egui::ViewportId::ROOT)
            .unwrap()
            .minimized = Some(true);
        app.stacks[0].base.name = "committed".into();
        app.gizmo_drag_snapshot = Some(app.stacks[0].clone());
        app.stacks[0].base.name = "preview".into();
        due(&mut app);
        ctx.run_ui(input, |_| eframe::App::logic(&mut app, &ctx, &mut frame))
            .textures_delta
            .clear();
        assert_eq!(app.autosave.ticks, 1);
        assert!(app.autosave.running());
        app.collect_autosave(true);
        let slot = &autosave_slots()[0];
        assert!(slot.is_file(), "{}", app.status_msg);
        let restored = load_project(slot).unwrap();
        assert_eq!(restored.stacks[0].base.name, "committed");
        app.stacks[0] = app.gizmo_drag_snapshot.take().unwrap();
        assert_eq!(app.checked_key, app.edit_key());
        assert_eq!(autosave_work(slot).unwrap().0, app.work_id.unwrap());
        let checkpoint = app.checked_key.clone();
        app.stacks[0].base.name = "invalid".into();
        app.stacks[0].base.duration = f64::NAN;
        due(&mut app);
        app.tick_autosave(&ctx);
        app.collect_autosave(true);
        assert_eq!(app.checked_key, checkpoint);
        assert!(
            app.status_msg.contains("자동 저장 실패"),
            "{}",
            app.status_msg
        );
        assert_eq!(existing_autosaves().len(), 1);
    }

    #[test]
    fn audit_time_undo_reuses_verified_slot_and_skips_next_idle_tick() {
        let _device = TEST_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
        let _dir = Scratch::new();
        let mut app = regression_app();
        let ctx = egui::Context::default();
        due(&mut app);
        app.tick_autosave(&ctx);
        app.collect_autosave(true);
        let original = app.autosave.last.clone().unwrap();

        let before = app.stacks[0].clone();
        app.stacks[0].base.name = "temporary".into();
        app.record_clip("rename", before);
        app.step_history(true).unwrap();
        assert_ne!(app.edit_key(), original.key);
        assert_eq!(app.stacks[0].base.name, "base");

        due(&mut app);
        app.tick_autosave(&ctx);
        app.collect_autosave(true);
        let saved = app.autosave.last.as_ref().unwrap();
        assert_eq!(app.checked_key, app.edit_key());
        assert_eq!(saved.slot, original.slot);
        assert_eq!(saved.modified, original.modified);
        assert_eq!(existing_autosaves().len(), 1);

        due(&mut app);
        app.tick_autosave(&ctx);
        assert!(!app.autosave.running());
        app.step_history(false).unwrap();
        due(&mut app);
        app.tick_autosave(&ctx);
        assert!(app.autosave.running());
        app.collect_autosave(true);
        assert_eq!(existing_autosaves().len(), 2);
    }

    #[test]
    fn audit_manual_save_cancels_pending_rig_pair_and_does_not_resurrect_it() {
        let _device = TEST_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
        let dir = Scratch::new();
        let mut app = rig_fixture();
        let ctx = egui::Context::default();
        let (resume, paused) = std::sync::mpsc::channel();
        app.autosave.pause = Some(paused);
        due(&mut app);
        app.tick_autosave(&ctx);
        let thread = app.autosave.job.as_ref().unwrap().1.thread().id();
        let checkpoint = app.checked_key.clone();
        due(&mut app);
        app.tick_autosave(&ctx);
        assert_eq!(app.autosave.job.as_ref().unwrap().1.thread().id(), thread);
        assert_eq!(app.checked_key, checkpoint);
        let path = dir.0.join("manual.animproj.json");
        app.commit_project(&path, false).unwrap();
        let manual_key = app.checked_key.clone();
        resume.send(()).unwrap();
        app.collect_autosave(true);
        assert!(existing_autosaves().is_empty());
        assert!(!autosave_rig_path(&autosave_slots()[0]).exists());
        assert!(load_project(&path).is_ok() && rig_glb_path(&path).is_file());
        assert_eq!(app.checked_key, manual_key);
        assert!(!app.autosave.running());
    }

    #[test]
    fn audit_parked_room_can_save_while_another_room_is_open() {
        use anim_core::session::RoomStore;
        let _device = TEST_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
        let _dir = Scratch::new();
        let mut app = regression_app();
        app.create("parked", Some("main"), true);
        let ctx = egui::Context::default();
        due(&mut app);
        let room = app
            .window
            .as_mut()
            .unwrap()
            .parked
            .get_mut("parked")
            .unwrap();
        room.stacks[0].base.name = "parked edit".into();
        due(room);
        app.tick_room_autosaves(&ctx);
        app.collect_autosave(true);
        let room = app
            .window
            .as_mut()
            .unwrap()
            .parked
            .get_mut("parked")
            .unwrap();
        room.collect_autosave(true);
        let slot = rooms::autosave_path(room.work_id.unwrap());
        assert_eq!(
            load_project(&slot).unwrap().stacks[0].base.name,
            "parked edit"
        );
        assert_eq!(
            load_project(&autosave_slots()[0]).unwrap().stacks[0]
                .base
                .name,
            "base"
        );
        room.stacks[0].base.name = "cancel on close".into();
        due(room);
        let (resume, pause) = std::sync::mpsc::channel();
        room.autosave.pause = Some(pause);
        app.tick_room_autosaves(&ctx);
        let room = app.window.as_ref().unwrap().parked.get("parked").unwrap();
        let epoch = room.autosave.epoch.clone();
        let before = *epoch.lock().unwrap();
        let unblock = std::thread::spawn(move || {
            let until = Instant::now() + Duration::from_secs(5);
            while *epoch.lock().unwrap() == before && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(1));
            }
            let _ = resume.send(());
        });
        app.close("parked");
        unblock.join().unwrap();
        assert_eq!(
            load_project(&slot).unwrap().stacks[0].base.name,
            "parked edit"
        );
    }

    #[test]
    fn audit_exit_joins_a_pending_rig_autosave() {
        let _device = TEST_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
        let _dir = Scratch::new();
        let mut app = rig_fixture();
        due(&mut app);
        app.tick_autosave(&egui::Context::default());
        app.close_confirmed = true;
        eframe::App::on_exit(&mut app);
        assert!(!app.autosave.running());
        let slot = &autosave_slots()[0];
        let mut restored = load_project(slot).unwrap();
        assert!(restored.load_model(&rig_glb_path(slot)).is_ok());
    }
}
