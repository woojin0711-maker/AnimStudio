//! The active editor owns the single window. Parked editors have no renderer or listener.
//! RPCs run directly on the named editor, never by switching tabs.
use super::*;
use crate::rpc::PendingRpc;
use anim_core::session::{is_room_tool, room_name, stand_only_with_tracks, ClipMerge, RoomStore, RoomView};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::sync::{mpsc, Arc, Mutex};

#[derive(Default)]
pub(super) struct ViewOverrides {
    speed: bool,
    ghosts: bool,
    grid: bool,
}

pub(super) struct MergeDialog {
    from: String,
    to: String,
    clips: Vec<(String, bool)>,
    overwrite: bool,
}

pub(super) struct Window {
    pub renderer: ViewportRenderer,
    pub tex_id: egui::TextureId,
    pub rpc: RpcBridge,
    pub parked: BTreeMap<String, Box<AnimApp>>,
    pub running: BTreeMap<String, Running>,
    pub waiting: VecDeque<PendingRpc>,
}

/// The window retains ownership even if the worker exits without sending a result.
/// Only the worker locks the editor while running. The UI reads the summary until
/// completion and never waits on a live worker during a frame.
pub(super) struct Running {
    summary: Value,
    editor: Arc<Mutex<Option<Box<AnimApp>>>>,
    work_id: Option<u64>,
    may_stash: bool,
    finished: Receiver<()>,
    reply: mpsc::Sender<RpcResponse>,
    id: u64,
}

fn worker_failure(id: u64, name: &str) -> RpcResponse {
    RpcResponse {
        id,
        ok: false,
        result: Value::Null,
        error: Some(format!(
            "작업실 {name} 명령이 비정상 종료되어 실행 전 상태를 복구했습니다."
        )),
    }
}

impl AnimApp {
    pub(super) fn collect_rooms(&mut self, shutdown: bool) {
        let w = self.window.as_mut().unwrap();
        w.running.retain(|name, job| {
            let completed = if shutdown {
                job.finished.recv().is_ok()
            } else {
                match job.finished.try_recv() {
                    Ok(()) => true,
                    Err(mpsc::TryRecvError::Empty) => return true,
                    Err(mpsc::TryRecvError::Disconnected) => false,
                }
            };
            let editor = job.editor.lock().unwrap_or_else(|e| e.into_inner()).take().unwrap();
            w.parked.insert(name.clone(), editor);
            if !completed {
                let failure = worker_failure(job.id, name);
                self.status_error = failure.error.clone();
                let _ = job.reply.send(failure);
            }
            false
        });
    }

    /// editor_rpc temporarily moves the model and clips into an AnimSession. Catching
    /// a panic alone would leave the editor empty. Save its project, history and
    /// editing state on the worker thread before that move. Textures are Arc-backed.
    fn protected_rpc(&mut self, req: &RpcRequest, rs: Option<&egui_wgpu::RenderState>) -> RpcResponse {
        use std::panic::{catch_unwind, AssertUnwindSafe};
        macro_rules! rollback {
            ($($field:ident $(.$sub:ident)?),+ $(,)?) => {{
                let before = ($(self.$field$(.$sub)?.clone(),)+);
                match catch_unwind(AssertUnwindSafe(|| self.in_background(|r| r.editor_rpc(req, rs)))) {
                    Ok(response) => response,
                    Err(_) => {
                        ($(self.$field$(.$sub)?,)+) = before;
                        worker_failure(req.id, &self.room_name)
                    }
                }
            }};
        }
        rollback!(
            model,
            model_path,
            project_path,
            project_version,
            project_extra_fields,
            project_lost_unknown_fields,
            project_lost_unknown_source,
            project_time,
            mesh_identity,
            bone_hulls,
            stacks,
            active_stack,
            working_pose,
            play_time,
            camera,
            kinematics,
            room_limits,
            render_opts.selected_bone,
            render_opts.selected_bones,
            all_bones_selected,
            selected_keys,
            work_start,
            work_end,
            tl_view_start,
            tl_view_end,
            history,
            history_checked,
            side_seen,
            edit_run,
            pose_library,
            attached_props,
            prop_extra_fields,
            physics_ui.colliders,
            bone_edits,
            main_joint_overrides,
            rig_ui.draft,
            rig_ui.unsaved,
            rig_ui.rev,
            rig_ui.chain_mode,
            rig_ui.needs_upload,
            stage_tools.nla,
            stage_tools.blend_space,
            review.compare,
            ui_mode,
            simple.expert,
            simple.manual,
            simple.edit,
            simple.muted,
            saved_hash,
            checked_key,
            work_id,
            last_autosave,
            model_upload,
            props_upload,
        )
    }

    pub(super) fn drain_rpc_requests(&mut self, ctx: &egui::Context, rs: Option<&egui_wgpu::RenderState>) {
        self.collect_rooms(false);
        let w = self.window.as_mut().unwrap();
        while let Some(pending) = w.rpc.try_recv() {
            w.waiting.push_back(pending);
        }
        let mut pending = std::mem::take(&mut w.waiting);
        let mut blocked = std::collections::BTreeSet::<String>::new();
        while let Some(call) = pending.pop_front() {
            if let Some(expired) = call.expiry() {
                let _ = call.reply.send(expired);
                continue;
            }
            let req = &call.req;
            if self.window.as_ref().unwrap().rpc.busy(){
                let _=call.reply.send(crate::rpc::busy_response(req.id));continue;
            }
            let target = req
                .scene
                .as_deref()
                .and_then(|s| room_name(s).ok())
                .unwrap_or(&self.room_name);
            let param = |key: &str| req.params[key].as_str().and_then(|s| room_name(s).ok());
            let touches = match req.method.as_str() {
                "list_rooms" => [None, None],
                "create_room" => [param("name"), param("clone_from")],
                "close_room" => [
                    param("name"),
                    (param("name") == Some(&self.room_name)).then_some(MAIN_ROOM),
                ],
                "merge_room_clips" => [param("from_room"), Some(param("to_room").unwrap_or(MAIN_ROOM))],
                _ => [Some(target), None],
            };
            let w = self.window.as_ref().unwrap();
            if touches
                .iter()
                .flatten()
                .any(|n| w.running.contains_key(*n) || blocked.contains(*n))
            {
                blocked.extend(touches.into_iter().flatten().map(str::to_owned));
                self.window.as_mut().unwrap().waiting.push_back(call);
                continue;
            }
            if !is_room_tool(&req.method) && target != self.room_name {
                let name = target.to_owned();
                if self.room(&name).is_none() {
                    self.create(&name, None, false);
                }
                let summary = self.view(&name).unwrap().info(&name, false);
                let w = self.window.as_mut().unwrap();
                let room = w.parked.remove(&name).unwrap();
                let work_id = room.work_id;
                let may_stash = matches!(req.method.as_str(), "load_model" | "open_project");
                let editor = Arc::new(Mutex::new(Some(room)));
                let (tx, finished) = mpsc::channel();
                w.running.insert(
                    name,
                    Running {
                        summary,
                        work_id,
                        may_stash,
                        finished,
                        editor: editor.clone(),
                        id: req.id,
                        reply: call.reply.clone(),
                    },
                );
                let wake = ctx.clone();
                let rs = rs.cloned();
                let started = std::thread::Builder::new().spawn(move || {
                    // Also wake the collector if setup (including snapshot allocation)
                    // unwinds before protected_rpc enters its rollback guard.
                    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        let mut guard = editor.lock().unwrap();
                        let room = guard.as_mut().unwrap();
                        // The thread may have waited to be scheduled after leaving the queue.
                        if let Some(expired) = call.expiry() {
                            return expired;
                        }
                        room.room_activity = true;
                        room.protected_rpc(&call.req, rs.as_ref())
                    }));
                    if let Ok(response) = result {
                        let _ = tx.send(());
                        let _ = call.reply.send(response);
                    }
                    drop(tx);
                    wake.request_repaint();
                });
                if started.is_err() {
                    // Dropping the unstarted closure disconnects the channel. Collect
                    // immediately so the caller receives an error even when minimized.
                    self.collect_rooms(false);
                }
            } else {
                let _ = call.reply.send(call.expiry().unwrap_or_else(|| self.route_rpc(req, rs)));
            }
        }
    }
}

#[derive(Default, Clone)]
pub(super) struct Limits {
    joints: BTreeMap<String, anim_core::JointLimit>,
    anatomical: BTreeMap<String, anim_core::AnatomicalJointLimit>,
}

impl Limits {
    fn current() -> Self {
        Self {
            joints: anim_core::joint_limit_overrides(),
            anatomical: anim_core::anatomical_limit_overrides(),
        }
    }

    fn install(self) {
        anim_core::set_joint_limit_overrides(self.joints);
        anim_core::set_anatomical_limit_overrides(self.anatomical);
    }
}

pub(super) fn autosave_path(id: u64) -> PathBuf {
    ui_prefs_path().with_file_name(format!("autosave_room_{id}.animproj.json"))
}

pub(super) fn room_autosaves() -> impl Iterator<Item = PathBuf> {
    let dir = ui_prefs_path().parent().unwrap().to_owned();
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            let id = path
                .file_name()?
                .to_str()?
                .strip_prefix("autosave_room_")?
                .strip_suffix(".animproj.json")?
                .parse::<u64>()
                .ok()?;
            (path == autosave_path(id)).then_some(path)
        })
}

impl AnimApp {
    pub(super) fn room(&self, name: &str) -> Option<&Self> {
        if name == self.room_name {
            Some(self)
        } else {
            self.window.as_ref()?.parked.get(name).map(Box::as_ref)
        }
    }

    // The IK solver reads thread-local overrides. Scope them around *all* parked operations,
    // including save, side-history tracking and undo. No active editor fields are borrowed.
    pub(super) fn in_background<T>(&mut self, operation: impl FnOnce(&mut Self) -> T) -> T {
        debug_assert!(self.window.is_none());
        let visible_limits = Limits::current();
        self.room_limits.clone().install();
        let result = operation(self);
        self.room_limits = Limits::current();
        visible_limits.install();
        result
    }

    /// A recovery may read another tab's file, but must never claim its cleanup rights.
    pub(super) fn recovered_work_id(&self, id: u64) -> u64 {
        let window = self.window.as_ref().unwrap();
        let claimed = |candidate| {
            window.parked.values().any(|r| r.work_id == Some(candidate))
                || window.running.values().any(|job| job.work_id == Some(candidate))
        };
        // A model replacement can allocate a first ID inside the worker. If the
        // caller picked that file before the worker returned, fork it too.
        let allocating = window
            .running
            .values()
            .any(|job| job.may_stash && job.work_id.is_none());
        if !claimed(id) && !allocating {
            return id;
        }
        loop {
            let fresh = Self::new_work_id();
            if fresh != id && !claimed(fresh) && !autosave_path(fresh).exists() {
                return fresh;
            }
        }
    }

    pub(super) fn tick_room_autosaves(&mut self, ctx: &egui::Context) {
        #[cfg(test)]
        { self.autosave.ticks += 1; }
        self.tick_autosave(ctx);
        for room in self.window.as_mut().unwrap().parked.values_mut() {
            room.collect_autosave(false);
            if !self.prefs.autosave_enabled || room.model.is_none() {
                continue;
            }
            let minutes = self.prefs.autosave_minutes;
            let interval = Duration::from_secs(minutes.max(1) * 60);
            let elapsed = room.last_autosave.elapsed();
            if elapsed < interval {
                ctx.request_repaint_after(interval - elapsed);
                continue;
            }
            room.prefs.autosave_enabled = true;
            room.prefs.autosave_minutes = minutes;
            room.in_background(|r| r.tick_autosave(ctx));
        }
    }

    pub(super) fn stash_parked_rooms(&mut self) {
        self.collect_rooms(true);
        for room in self.window.as_mut().unwrap().parked.values_mut() {
            room.collect_autosave(true);
            room.in_background(|r| r.stash_unsaved_work(None));
        }
    }

    pub(super) fn route_rpc(&mut self, req: &RpcRequest, rs: Option<&egui_wgpu::RenderState>) -> RpcResponse {
        let response = |result: Result<Value, String>| match result {
            Ok(result) => RpcResponse {
                id: req.id,
                ok: true,
                result,
                error: None,
            },
            Err(e) => RpcResponse {
                id: req.id,
                ok: false,
                result: Value::Null,
                error: Some(e),
            },
        };
        if is_room_tool(&req.method) {
            let mut result = self.room_tool(&req.method, &req.params);
            if req.method == "list_rooms" {
                if let Ok(v) = &mut result {
                    let rooms = v["rooms"].as_array_mut().unwrap();
                    rooms.extend(
                        self.window
                            .as_ref()
                            .unwrap()
                            .running
                            .values()
                            .map(|j| j.summary.clone()),
                    );
                    rooms.sort_by(|a, b| {
                        b["is_main"]
                            .as_bool()
                            .cmp(&a["is_main"].as_bool())
                            .then_with(|| a["name"].as_str().cmp(&b["name"].as_str()))
                    });
                }
            }
            return response(result);
        }
        if let Some(name) = req.scene.as_deref() {
            if let Err(e) = room_name(name) {
                return response(Err(e));
            }
        }
        self.editor_rpc(req, rs)
    }

    pub(super) fn cycle_room(&mut self, forward: bool) {
        if self.window.is_none() { return; }
        // Use the tab order, skipping rooms with a command still in flight.
        let mut names = self.names();
        names.sort_by_key(|&n| (n != MAIN_ROOM, n));
        if names.len() < 2 { return; }
        let i = names.iter().position(|n| *n == self.room_name).unwrap();
        let offset = if forward { 1 } else { names.len() - 1 };
        let next = names[(i + offset) % names.len()].to_owned();
        self.switch_room(&next);
    }

    pub(super) fn switch_room(&mut self, name: &str) {
        let Some(mut next) = self.window.as_mut().unwrap().parked.remove(name) else {
            return;
        };
        self.chat.clear();
        self.stop_playing();
        self.abandon_clip_edits(self.active_stack);
        self.finish_weight_stroke();
        self.track_side_edits();
        self.sync_working_pose();
        self.room_limits = Limits::current();
        next.room_limits.clone().install();

        // A fresh identity is assigned on load and on any rig/vertex mutation. Clones share
        // the identity, never the editable CPU mesh. Multiple switches may precede a draw.
        let same_mesh = !self.model_upload
            && !self.rig_ui.needs_upload
            && self.model_path == next.model_path
            && std::sync::Arc::ptr_eq(&self.mesh_identity, &next.mesh_identity);
        next.model_upload = !same_mesh;
        next.props_upload = true;
        next.room_activity = false;
        next.last_frame = Instant::now();
        // These belong to the OS window, not to any project.
        macro_rules! keep {
            ($($field:ident),*) => { $(std::mem::swap(&mut self.$field, &mut next.$field);)* };
        }
        keep!(
            chat,
            window,
            merge_dialog,
            prefs,
            window_title,
            recovery_prompt,
            close_confirmed,
            close_prompt,
            update_check,
            update_available,
            show_update_window,
            update_install,
            update_error,
            restart_after_exit,
            update_check_manual,
            async_export_rx,
            async_export_label,
            help_ui,
            show_shortcut_editor,
            shortcut_capture
        );
        next.inherit_view();
        if next.prefs.sync_room_view {
            next.camera = self.camera.clone();
            next.play_time = self.play_time.clamp(0.0, next.current_stack().map_or(0.0, |s| s.duration()));
            next.sync_working_pose();
        }
        std::mem::swap(self, &mut next);
        self.window
            .as_mut()
            .unwrap()
            .parked
            .insert(next.room_name.clone(), next);
    }

    pub(super) fn apply_room_merge(&mut self, change: &mut ClipMerge) {
        let old_len = self.stacks.len();
        change.apply_with_props(&mut self.stacks, &mut self.active_stack,
            self.attached_props.iter_mut().map(|p| &mut p.tracks));
        self.sync_prop_tracks_to_side();
        for (i, _) in &change.replaced {
            self.simple.clips.remove(i);
        }
        if old_len > self.stacks.len() {
            self.clips_moved(self.stacks.len(), old_len - self.stacks.len(), 0);
        }
        self.stage_preview = None;
        self.physics_preview = None;
        self.measured_clip = (None, 0);
    }

    fn merge_here(&mut self, mut change: ClipMerge) {
        self.stop_playing();
        self.abandon_clip_edits(self.active_stack);
        self.track_side_edits();
        self.apply_room_merge(&mut change);
        self.record_project(
            t("작업실 클립 가져오기", "Import room clips"),
            UndoStep::RoomMerge(change),
        );
        self.play_time = 0.0;
        self.reset_clip_view();
        self.sync_working_pose();
    }
}

impl RoomStore for AnimApp {
    fn active_name(&self) -> &str {
        &self.room_name
    }

    fn names(&self) -> Vec<&str> {
        std::iter::once(self.room_name.as_str())
            .chain(self.window.as_ref().unwrap().parked.keys().map(String::as_str))
            .collect()
    }

    fn view(&self, name: &str) -> Option<RoomView<'_>> {
        let r = self.room(name)?;
        Some(RoomView {
            model: r.model.as_ref(),
            stacks: r.committed_stacks(),
            play_time: r.play_time,
        })
    }

    fn create(&mut self, name: &str, source: Option<&str>, clips: bool) {
        let mut r = Box::new(Self::empty_editor(name.into(), self.prefs.clone()));
        let mut mode = self.ui_mode;
        if let Some(src) = source.and_then(|n| self.room(n)) {
            mode = src.ui_mode;
            r.model = src.model.clone();
            r.model_path = src.model_path.clone();
            r.project_version = src.project_version;
            r.project_extra_fields = src.project_extra_fields.clone();
            r.project_lost_unknown_fields = src.project_lost_unknown_fields.clone();
            r.project_lost_unknown_source = src.project_lost_unknown_source.clone();
            r.mesh_identity = src.mesh_identity.clone();
            r.bone_hulls = src.bone_hulls.clone();
            r.rig_ui.unsaved = src.rig_ui.unsaved;
            r.bone_edits = src.bone_edits.clone();
            r.main_joint_overrides = src.main_joint_overrides.clone();
            r.room_limits = if src.window.is_some() {
                Limits::current()
            } else {
                src.room_limits.clone()
            };
            r.kinematics = src.kinematics.clone();
            r.floor_y = src.floor_y;
            r.floor_collision_enabled = src.floor_collision_enabled;
            r.auto_twist = src.auto_twist;
            r.auto_key = src.auto_key;
            if let Some((key, kinematics, floor, twist)) = &src.simple.expert {
                r.auto_key = *key;
                r.kinematics = kinematics.clone();
                r.floor_collision_enabled = *floor;
                r.auto_twist = *twist;
            }
            r.pose_library = src.pose_library.clone();
            r.attached_props = src.attached_props.clone();
            r.prop_extra_fields = src.prop_extra_fields.clone();
            for (i, prop) in r.attached_props.iter_mut().enumerate() {
                if let Some(saved) = src.committed_prop(i) {
                    saved.apply_to(prop);
                }
            }
            r.init_model_helpers();
            r.physics_ui.colliders = src.physics_ui.colliders.clone();
            r.camera = src.camera.clone();
            if clips {
                r.stacks = src.committed_stacks().into_iter().cloned().collect();
                r.active_stack = src.active_stack;
                r.play_time = src.play_time;
            } else {
                r.stacks = stand_only_with_tracks(
                    src.committed_stacks(), src.model.is_some(),
                    r.attached_props.iter_mut().map(|p| &mut p.tracks),
                );
                r.active_stack = (!r.stacks.is_empty()).then_some(0);
            }
        }
        r.in_background(|r| {
            r.change_mode(mode);
            r.sync_working_pose();
            r.reset_clip_view();
            r.side_seen = Some(r.side());
        });
        self.window.as_mut().unwrap().parked.insert(name.to_owned(), r);
    }

    fn close(&mut self, name: &str) {
        if name == self.room_name {
            self.switch_room(MAIN_ROOM);
        }
        if let Some(mut room) = self.window.as_mut().unwrap().parked.remove(name) {
            room.autosave.invalidate();
            room.collect_autosave(true);
        }
    }

    fn merge(&mut self, target: &str, change: ClipMerge) {
        if target == self.room_name {
            self.merge_here(change);
        } else {
            let r = self.window.as_mut().unwrap().parked.get_mut(target).unwrap();
            r.room_activity = true;
            r.in_background(|r| r.merge_here(change));
        }
    }
}

impl AnimApp {
    fn inherit_view(&mut self) {
        // A parked room keeps its own gizmo, while axis and snap preferences belong to the window.
        self.gizmo.spaces = self.prefs.gizmo_spaces;
        self.gizmo.settings = self.prefs.gizmo_for_room(&self.room_name);
        if !self.room_overrides.speed { self.playback_speed = self.prefs.play_speed; }
        if !self.room_overrides.grid { self.render_opts.show_grid = self.prefs.show_grid; }
        if !self.room_overrides.ghosts {
            self.show_ghosts = self.prefs.show_ghosts;
            self.ghost_settings = self.prefs.ghost_settings.clone();
        }
    }

    pub(super) fn save_view_defaults(&mut self) {
        if !self.room_overrides.speed { self.prefs.play_speed = self.playback_speed; }
        if !self.room_overrides.grid { self.prefs.show_grid = self.render_opts.show_grid; }
        if !self.room_overrides.ghosts {
            self.prefs.show_ghosts = self.show_ghosts;
            self.prefs.ghost_settings = self.ghost_settings.clone();
        }
        self.persist_ui_prefs();
    }

    fn view_scope_ui(&mut self, ui: &mut egui::Ui) {
        if ui.checkbox(&mut self.prefs.sync_room_view, t("시점·시간 동기화", "Sync view & time"))
            .on_hover_text(t("탭을 옮길 때 이전 카메라와 재생 시각을 가져와 두 동작을 비교합니다.", "Copy the camera and time on tab switches to compare poses.")).changed() {
            self.persist_ui_prefs();
        }
        let local = self.room_overrides.speed || self.room_overrides.ghosts || self.room_overrides.grid;
        sticky_menu(ui, if local { t("이 작업실 설정 ● ▼", "Room overrides ● ▼") } else { t("이 작업실 설정 ▼", "Room overrides ▼") }, |ui| {
            ui.label(t("체크한 항목만 이 작업실에서 따로 변경", "Checked settings change only in this room"))
                .on_hover_text(t("체크하지 않으면 다른 작업실에도 쓸 기본값이 바뀝니다.", "Unchecked controls edit the shared defaults."));
            let o = &mut self.room_overrides;
            for (flag, label) in [
                (&mut o.speed, t("재생 배속", "Playback speed")),
                (&mut o.ghosts, t("잔상 표시와 설정", "Ghosts and settings")),
                (&mut o.grid, t("바닥 격자", "Grid")),
            ] {
                ui.checkbox(flag, label).on_hover_text(t("체크한 뒤 기존 조작부에서 바꾸세요. 해제하면 전역 기본값으로 돌아갑니다.", "Check before editing the usual controls. Uncheck to restore the global default."));
            }
            if (o.speed || o.ghosts || o.grid) && ui.button(t("전역 기본값으로 되돌리기", "Reset to global defaults"))
                .on_hover_text(t("이 작업실의 배속, 잔상, 격자를 모두 전역 설정과 다시 맞춥니다.", "Use global speed, ghosts and grid again in this room.")).clicked() {
                *o = Default::default();
            }
            self.inherit_view();
        }).on_hover_text(t("배속, 잔상, 격자를 이 작업실에서만 다르게 쓰려면 여세요.", "Choose which preview settings belong to this room only."));
    }

    fn merge_ui(&mut self, ctx: &egui::Context) {
        let Some(mut dialog) = self.merge_dialog.take() else { return };
        let mut open = true;
        let mut apply = false;
        egui::Window::new(t("작업실 클립 가져오기", "Import room clips")).open(&mut open)
            .collapsible(false).show(ctx, |ui| {
                let d = &mut dialog;
                ui.label(format!("{} {}", t("보내는 작업실", "From"), crate::lang::name_tail(&d.from, 24)))
                    .on_hover_text(format!("{} {}", t("이 작업실에서 선택한 클립을 복사합니다.", "Copy clips from this room."), d.from));
                let valid = self.room(&d.from).is_some_and(|src| src.committed_stacks().iter().map(|s| &s.base.name).eq(d.clips.iter().map(|(n, _)| n)));
                ui.horizontal_wrapped(|ui| {
                    ui.label(t("받는 작업실", "Destination")).on_hover_text(t("이 작업실에서 한 번에 되돌릴 수 있습니다.", "Undo once in the destination to revert the import."));
                    crate::lang::sticky_combo("merge_target", crate::lang::name_tail(&d.to, 20), 150.0).show_ui(ui, |ui| {
                        for name in self.names().into_iter().filter(|n| *n != d.from) {
                            ui.selectable_value(&mut d.to, name.to_owned(), crate::lang::name_tail(name, 24)).on_hover_text(format!("{} {name}", t("이곳으로 복사합니다.", "Copy into")));
                        }
                    }).response.on_hover_text(t("명령 실행 중인 작업실은 끝나면 나타납니다.", "Busy rooms appear after their command finishes."));
                });
                ui.horizontal_wrapped(|ui| {
                    for (value, label) in [(true, t("전체 선택", "Select all")), (false, t("전체 해제", "Clear all"))] {
                        if ui.button(label).on_hover_text(t("아래 모든 클립의 체크 표시를 한 번에 바꿉니다.", "Change all clip checkboxes at once.")).clicked() {
                            for (_, checked) in &mut d.clips { *checked = value; }
                        }
                    }
                });
                egui::ScrollArea::vertical().max_height(270.0).show(ui, |ui| {
                    for (i, (name, checked)) in d.clips.iter_mut().enumerate() {
                        ui.checkbox(checked, format!("{i} · {}", crate::lang::name_tail(name, 32)))
                            .on_hover_text(format!("{} {name}", t("체크하면 이 클립을 복사합니다.", "Check to copy this clip.")));
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    ui.radio_value(&mut d.overwrite, false, t("사본 추가", "Add copy")).on_hover_text(t("이름이 같으면 새 이름으로 둘 다 남깁니다.", "Rename conflicts and keep both clips."));
                    ui.radio_value(&mut d.overwrite, true, t("덮어쓰기", "Overwrite")).on_hover_text(t("받는 작업실의 같은 이름 클립을 교체합니다.", "Replace matching clips in the destination."));
                });
                let ready = valid && self.room(&d.to).is_some() && d.clips.iter().any(|(_, v)| *v);
                apply = ui.add_enabled(ready, egui::Button::new(t("가져오기", "Import")))
                    .on_hover_text(t("체크한 클립을 한 번에 복사합니다. 원본은 남습니다.", "Copy checked clips together and keep the originals."))
                    .on_disabled_hover_text(if valid { t("클립과 사용 가능한 대상 작업실을 고르세요.", "Select clips and an available destination.") } else { t("원본이 바뀌었거나 사용 중입니다. 명령이 끝나면 다시 여세요.", "Source changed or busy. Reopen when ready.") }).clicked();
            });
        if apply {
            match self.room_tool("merge_room_clips", &dialog.params()) {
                Ok(v) => {
                    self.status_msg = format!("{} {} → {}", t("가져온 클립 수", "Imported clips"), v["merged"], dialog.to);
                    return;
                }
                Err(e) => self.status_msg = e,
            }
        }
        if open { self.merge_dialog = Some(dialog); }
    }

    pub(super) fn room_tabs(&mut self, ui: &mut egui::Ui) {
        let mut switch = None;
        let mut action = None;
        ui.horizontal_wrapped(|ui| {
            let mut names = self.names();
            let running = &self.window.as_ref().unwrap().running;
            names.extend(running.keys().map(String::as_str));
            let main_busy = running.contains_key(MAIN_ROOM);
            names.sort_by_key(|&n| (n != MAIN_ROOM, n));
            for name in names {
                if let Some(job) = running.get(name) {
                    let label = if name == MAIN_ROOM { t("메인", "Main").into() } else { crate::lang::name_tail(name, 16) };
                    ui.add_enabled(false, egui::Button::new(format!("{label} ({}) ●", job.summary["clip_count"])))
                        .on_disabled_hover_text(format!("{}\n{}", name, t("이 작업실에서 명령을 실행하고 있습니다. 끝나면 탭을 열 수 있습니다.", "A command is running. Open this room when it finishes.")));
                    continue;
                }
                let room = self.room(name).unwrap();
                let active = name == self.room_name;
                let label = if name == MAIN_ROOM { t("메인", "Main").into() } else { crate::lang::name_tail(name, 16) };
                let badge = if room.room_activity { " ●" } else { "" };
                let tab = ui.selectable_label(active, format!("{label} ({}){badge}", room.stacks.len()))
                    .on_hover_text(format!("{}\n{}", name, t("누르면 이 작업실로 이동합니다. 숫자는 클립 수이고 ●는 다른 탭을 보는 동안 명령이 도착했다는 뜻입니다. 마우스 오른쪽 단추로 복제하거나 클립을 가져옵니다.", "Open this room. The count shows clips and ● marks background activity. Right-click for room actions.")));
                if tab.clicked() { switch = Some(name.to_owned()); }
                tab.context_menu(|ui| {
                    if ui.button(t("현재 작업실 복제", "Duplicate room")).on_hover_text(t("이 탭의 모델과 모든 클립을 새 작업실에 복사해 따로 편집합니다.", "Copy this model and its clips to a new room.")).clicked() {
                        action = Some(("create_room", name.to_owned()));
                        ui.close();
                    }
                    if ui.add_enabled(!room.stacks.is_empty() && self.names().len() > 1, egui::Button::new(t("클립 골라 가져오기…", "Import selected clips…")))
                        .on_hover_text(t("보낼 클립과 받을 작업실을 고르고 같은 이름을 처리할 방법을 정합니다.", "Choose clips, destination and how to handle duplicate names."))
                        .on_disabled_hover_text(t("클립과 다른 작업실이 필요합니다. 실행 중인 명령이 끝날 때까지 기다리세요.", "Requires clips and another available room. Wait for pending commands.")).clicked() {
                        action = Some(("merge_room_clips", name.to_owned()));
                        ui.close();
                    }
                    if name != MAIN_ROOM
                        && ui.add_enabled(!active || !main_busy, egui::Button::new(t("작업실 닫기", "Close room")))
                            .on_disabled_hover_text(t("메인 작업실의 명령이 끝나면 이 탭을 닫고 메인으로 돌아갈 수 있습니다.", "Wait for Main to finish before returning there."))
                            .on_hover_text(t("작업이 끝난 탭을 닫습니다. 되돌릴 수 없으니 먼저 저장하거나 메인으로 가져오세요.", "Close this tab permanently. Save or import the clips first.")).clicked() {
                            action = Some(("close_room", name.to_owned()));
                            ui.close();
                        }
                });
            }
            if ui.button("+").on_hover_text(t("다른 모델로 처음부터 작업할 빈 작업실을 엽니다. 같은 모델로 시작하려면 탭을 마우스 오른쪽 단추로 눌러 복제하세요.", "Open an empty room. Right-click a tab to duplicate it instead.")).clicked() {
                action = Some(("create_room", String::new()));
            }
            self.view_scope_ui(ui);
        });
        self.merge_ui(ui.ctx());
        if let Some(name) = switch {
            self.switch_room(&name);
        }
        if let Some((method, name)) = action {
            let params = match method {
                "create_room" => {
                    let next = (1..)
                        .map(|i| format!("room_{i}"))
                        .find(|n| self.room(n).is_none() && !self.window.as_ref().unwrap().running.contains_key(n))
                        .unwrap();
                    json!({"name": next, "clone_from": (!name.is_empty()).then_some(name)})
                }
                "merge_room_clips" => {
                    let to = self.names().into_iter().filter(|&n| n != name).min_by_key(|&n| n != MAIN_ROOM).unwrap();
                    self.merge_dialog = Some(MergeDialog {
                        clips: self.room(&name).unwrap().committed_stacks().iter().map(|s| (s.base.name.clone(), true)).collect(),
                        to: to.to_owned(), from: name, overwrite: false,
                    });
                    return;
                }
                _ => json!({"name": name}),
            };
            match self.room_tool(method, &params) {
                Err(e) => self.status_msg = e,
                Ok(v) if method == "create_room" => self.switch_room(v["name"].as_str().unwrap()),
                _ => {}
            }
        }
    }
}

impl MergeDialog {
    fn params(&self) -> Value {
        let clips: Vec<_> = self.clips.iter().enumerate().filter_map(|(i, (_, checked))| checked.then_some(i)).collect();
        json!({"from_room": self.from, "to_room": self.to, "clips": clips, "overwrite": self.overwrite})
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{regression_app, TEST_DEVICE};
    use super::*;

    #[test]
    fn overwrite_removes_only_replaced_prop_keys_in_one_undo_step() {
        let _device = TEST_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
        let mut app = regression_app();
        app.create("source", Some(MAIN_ROOM), true);
        app.stacks.push(LayerStack::from_base(Clip::new_empty("other", 1., 60.)));
        let mut p = create_builtin_weapon_prop(anim_core::BuiltinPropKind::Sword, 0);
        p.set_local(None, Transform::IDENTITY, Some((0, 0.)));
        p.set_local(Some(0), Transform::IDENTITY, Some((1, 0.)));
        let before = p.tracks.clone();
        app.attached_props.push(p);
        app.side_seen = Some(app.side());
        app.room_tool("merge_room_clips", &json!({"from_room":"source","overwrite":true})).unwrap();
        assert_eq!(app.attached_props[0].tracks, before[1..]);
        app.step_history(true).unwrap();
        assert_eq!(app.attached_props[0].tracks, before);
        assert!(!app.history.can_undo());
        app.step_history(false).unwrap();
        assert_eq!(app.attached_props[0].tracks, before[1..]);
    }

    #[test]
    fn merge_selected_into_other_room_overwrites_and_undoes_once() {
        let _device = TEST_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
        let mut app = regression_app();
        app.create("dst", Some(MAIN_ROOM), true);
        app.stacks[0].base.duration = 3.0;
        for name in ["skip", "take"] {
            app.stacks.push(LayerStack::from_base(Clip::new_empty(name, 1., 60.)));
        }
        let mut d = MergeDialog {
            from: MAIN_ROOM.into(), to: "dst".into(), overwrite: true,
            clips: vec![("base".into(), true), ("skip".into(), false), ("take".into(), true)],
        };
        assert_eq!(app.room_tool("merge_room_clips", &d.params()).unwrap()["merged"], 2);
        app.switch_room("dst");
        assert_eq!(app.stacks.len(), 2);
        assert_eq!(app.stacks[0].duration(), 3.0);
        assert_eq!(app.stacks[1].base.name, "take");
        app.step_history(true).unwrap();
        assert_eq!(app.stacks.len(), 1);
        assert_eq!(app.stacks[0].duration(), 2.);
        app.step_history(false).unwrap();
        assert_eq!(app.stacks.len(), 2);
        d.overwrite = false;
        assert_eq!(app.room_tool("merge_room_clips", &d.params()).unwrap()["clip_names"], json!(["base_room", "take_room"]));
    }

    #[test]
    fn sync_is_opt_in_and_clamps_to_destination() {
        let _device = TEST_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
        let mut app = regression_app();
        app.prefs.sync_room_view = false;
        app.camera.yaw = 0.2;
        app.create("other", Some(MAIN_ROOM), true);
        app.camera.yaw = 1.2;
        app.play_time = 1.5;
        app.switch_room("other");
        assert_eq!((app.camera.yaw, app.play_time), (0.2, 0.));
        app.stacks[0].base.duration = 0.5;
        app.switch_room(MAIN_ROOM);
        assert_eq!((app.camera.yaw, app.play_time), (1.2, 1.5));
        app.prefs.sync_room_view = true;
        app.switch_room("other");
        assert_eq!((app.camera.yaw, app.play_time), (1.2, 0.5));
        app.play_time = 0.25;
        app.switch_room(MAIN_ROOM);
        assert_eq!(app.play_time, 0.25);
    }

    #[test]
    fn room_without_clips_remaps_only_stand_prop_keys() {
        let _device = TEST_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
        let mut app = regression_app();
        let mut prop = create_builtin_weapon_prop(anim_core::BuiltinPropKind::Sword, 0);
        prop.local_offset.translation = Vec3::Z;
        prop.set_local(None, Transform::IDENTITY, Some((0, 0.)));
        app.attached_props.push(prop);
        app.create("fresh", Some(MAIN_ROOM), false);
        let fresh = app.room("fresh").unwrap();
        assert_eq!(fresh.stacks[0].base.name, "Stand");
        assert!(fresh.attached_props[0].tracks.is_empty());
        assert_eq!(fresh.attached_props[0].local_offset.translation, Vec3::Z);

        app.stacks.push(LayerStack::from_base(Clip::new_empty("Stand", 1., 60.)));
        let key = Transform::new(Vec3::X, Quat::IDENTITY, Vec3::splat(2.));
        app.attached_props[0].set_local(Some(0), key, Some((1, 0.25)));
        app.create("stand", Some(MAIN_ROOM), false);
        let cloned = &app.room("stand").unwrap().attached_props[0];
        assert_eq!(cloned.tracks.len(), 1);
        assert_eq!(cloned.tracks[0].clip, 0);
        assert_eq!(cloned.evaluated(Some(0), 0.25).1[0], key);
        app.create("all", Some(MAIN_ROOM), true);
        assert_eq!(app.attached_props[0].tracks.len(), 2);
        assert_eq!(app.attached_props[0].tracks[1].clip, 1);
        assert_eq!(app.room("all").unwrap().attached_props[0].tracks, app.attached_props[0].tracks);
    }

    #[test]
    fn view_overrides_are_room_local_and_reset_to_latest_persisted_defaults() {
        let _device = TEST_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
        let dir = bundle_directory().unwrap();
        TEST_PREFS_PATH.set(Some(dir.join("ui_prefs.json")));
        let mut app = regression_app();
        let old: UiPrefs = serde_json::from_str("{}").unwrap();
        assert!(!old.sync_room_view && old.show_grid && !old.show_ghosts);
        assert_eq!(old.play_speed, 1.);
        app.create("other", Some(MAIN_ROOM), true);
        app.set_gizmo_space(Some(GizmoMode::Scale), GizmoSpace::World);
        let mut settings = GizmoSettings { gizmo_scale_mul: 1.5, ..Default::default() };
        settings.scale.enabled = true;
        app.save_gizmo_settings(settings, Some(0.75));
        app.room_overrides = ViewOverrides { speed: true, ghosts: true, grid: false };
        app.playback_speed = 0.25;
        app.show_ghosts = true;
        app.ghost_settings.before_count = 7;
        app.render_opts.show_grid = false;
        app.save_view_defaults();
        app.switch_room("other");
        assert_eq!(app.gizmo.space_for(GizmoMode::Scale), GizmoSpace::World);
        assert_eq!(app.gizmo.settings, settings);
        assert!(!app.render_opts.show_grid && !app.show_ghosts);
        assert_eq!(app.playback_speed, 1.);
        app.playback_speed = 2.;
        app.ghost_settings.before_count = 1;
        app.render_opts.show_grid = true;
        app.prefs.sync_room_view = true;
        app.save_view_defaults();
        app.switch_room(MAIN_ROOM);
        assert_eq!(app.gizmo.settings, GizmoSettings { gizmo_scale_mul: 0.75, ..settings });
        assert!(app.render_opts.show_grid && app.show_ghosts);
        assert_eq!((app.playback_speed, app.ghost_settings.before_count), (0.25, 7));
        app.room_overrides = Default::default();
        app.inherit_view();
        assert_eq!((app.playback_speed, app.ghost_settings.before_count), (2., 1));
        assert!(!app.show_ghosts);
        let prefs = load_ui_prefs().0;
        assert!(prefs.sync_room_view && prefs.show_grid && !prefs.show_ghosts);
        assert_eq!(prefs.play_speed, 2.);
        TEST_PREFS_PATH.set(None);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn disconnected_worker_keeps_editor_and_reserves_its_autosave() {
        let _device = TEST_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
        let mut app = regression_app();
        app.create("other", Some(MAIN_ROOM), true);
        let mut other = app.window.as_mut().unwrap().parked.remove("other").unwrap();
        other.work_id = Some(123);
        other.stacks[0].base.name = "keep".into();
        let (tx, finished) = mpsc::channel();
        let (reply, rx) = mpsc::channel();
        app.window.as_mut().unwrap().running.insert(
            "other".into(),
            Running {
                editor: Arc::new(Mutex::new(Some(other))),
                work_id: Some(123),
                may_stash: false,
                summary: Value::Null,
                finished,
                reply,
                id: 88,
            },
        );
        assert_ne!(app.recovered_work_id(123), 123);
        assert_eq!(app.recovered_work_id(456), 456);
        drop(tx);
        app.collect_rooms(false);
        let response = rx.try_recv().unwrap();
        assert!(!response.ok && response.id == 88 && response.error.is_some());
        assert_eq!(app.room("other").unwrap().stacks[0].base.name, "keep");
        assert_eq!(app.room("other").unwrap().work_id, Some(123));
    }
}
