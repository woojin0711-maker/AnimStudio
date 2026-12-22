//! The active editor owns the single window. Parked editors have no renderer or listener.
//! RPCs run directly on the named editor, never by switching tabs.
use super::*;
use crate::rpc::PendingRpc;
use anim_core::session::{is_room_tool, room_name, stand_only, ClipMerge, RoomStore, RoomView};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::sync::{mpsc, Arc, Mutex};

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
            let req = &call.req;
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
                let _ = call.reply.send(self.route_rpc(req, rs));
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
    fn in_background<T>(&mut self, operation: impl FnOnce(&mut Self) -> T) -> T {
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
        self.tick_autosave(ctx);
        if !self.prefs.autosave_enabled {
            return;
        }
        for room in self.window.as_mut().unwrap().parked.values_mut() {
            if room.model.is_none() {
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
            room.in_background(|r| r.stash_unsaved_work(None));
        }
    }

    fn route_rpc(&mut self, req: &RpcRequest, rs: Option<&egui_wgpu::RenderState>) -> RpcResponse {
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

    pub(super) fn switch_room(&mut self, name: &str) {
        let Some(mut next) = self.window.as_mut().unwrap().parked.remove(name) else {
            return;
        };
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
            window,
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
        std::mem::swap(self, &mut next);
        self.window
            .as_mut()
            .unwrap()
            .parked
            .insert(next.room_name.clone(), next);
    }

    pub(super) fn apply_room_merge(&mut self, change: &mut ClipMerge) {
        let old_len = self.stacks.len();
        change.apply(&mut self.stacks, &mut self.active_stack);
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
        self.history.record(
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
            r.init_model_helpers();
            r.physics_ui.colliders = src.physics_ui.colliders.clone();
            r.camera = src.camera.clone();
            if clips {
                r.stacks = src.committed_stacks().into_iter().cloned().collect();
                r.active_stack = src.active_stack;
                r.play_time = src.play_time;
            } else {
                r.stacks = stand_only(src.committed_stacks(), src.model.is_some());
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
        self.window.as_mut().unwrap().parked.remove(name);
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
    pub(super) fn room_tabs(&mut self, ui: &mut egui::Ui) {
        let mut names = self.names();
        let running = &self.window.as_ref().unwrap().running;
        names.extend(running.keys().map(String::as_str));
        let main_busy = running.contains_key(MAIN_ROOM);
        names.sort_by_key(|&n| (n != MAIN_ROOM, n));
        let mut switch = None;
        let mut action = None;
        ui.horizontal_wrapped(|ui| {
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
                    if name != MAIN_ROOM {
                        if ui.add_enabled(!main_busy && !room.stacks.is_empty(), egui::Button::new(t("메인으로 클립 가져오기", "Import clips into Main")))
                            .on_hover_text(t("이 작업실의 클립을 모두 메인에 복사합니다. 이름이 같으면 뒤에 글자를 붙여 둘 다 남깁니다.", "Copy all clips to Main, keeping both versions of matching names."))
                            .on_disabled_hover_text(if main_busy { t("메인 작업실에서 명령이 끝나면 가져올 수 있습니다.", "Wait for Main to finish its command.") } else { t("가져올 클립이 없습니다. 먼저 클립을 만드세요.", "Create a clip in this room first.") }).clicked() {
                            action = Some(("merge_room_clips", name.to_owned()));
                            ui.close();
                        }
                        if ui.add_enabled(!active || !main_busy, egui::Button::new(t("작업실 닫기", "Close room")))
                            .on_disabled_hover_text(t("메인 작업실의 명령이 끝나면 이 탭을 닫고 메인으로 돌아갈 수 있습니다.", "Wait for Main to finish before returning there."))
                            .on_hover_text(t("작업이 끝난 탭을 닫습니다. 되돌릴 수 없으니 먼저 저장하거나 메인으로 가져오세요.", "Close this tab permanently. Save or import the clips first.")).clicked() {
                            action = Some(("close_room", name.to_owned()));
                            ui.close();
                        }
                    }
                });
            }
            if ui.button("+").on_hover_text(t("다른 모델로 처음부터 작업할 빈 작업실을 엽니다. 같은 모델로 시작하려면 탭을 마우스 오른쪽 단추로 눌러 복제하세요.", "Open an empty room. Right-click a tab to duplicate it instead.")).clicked() {
                action = Some(("create_room", String::new()));
            }
        });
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
                "merge_room_clips" => json!({"from_room": name}),
                _ => json!({"name": name}),
            };
            match self.room_tool(method, &params) {
                Err(e) => self.status_msg = e,
                Ok(v) if method == "create_room" => self.switch_room(v["name"].as_str().unwrap()),
                Ok(v) if method == "merge_room_clips" => {
                    self.status_msg = format!(
                        "{} {}",
                        t("메인으로 가져온 클립 수", "Clips imported into Main"),
                        v["merged"]
                    );
                }
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{regression_app, TEST_DEVICE};
    use super::*;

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
