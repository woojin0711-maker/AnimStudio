use super::*;
use crate::agent_chat::{paths, Event, Intent, TargetStamp};
use anim_core::tools::{self, ToolRisk};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicU64, Ordering};
pub(super) fn room_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}
impl AnimApp {
    pub(super) fn undo_chat(&mut self, undo: bool, label: String, steps: Vec<(String, UndoStep)>) {
        let mut reverse = Vec::new();
        for (name, change) in steps.into_iter().rev() {
            self.prepare_simple_history(&change, &name, undo);
            let back = self.apply_step(change);
            if let UndoStep::Clips {
                at,
                remove: 1,
                ref insert,
                ..
            } = back
            {
                if let ([prev], Some(now)) = (insert.as_slice(), self.stacks.get_mut(at)) {
                    now.retain_lock_history(prev, &name, undo, true);
                }
            }
            reverse.push((name, back));
        }
        self.history
            .put_back(undo, label, EditorStep::Chat(reverse));
        self.side_seen = Some(self.side());
        self.edit_run = None;
        self.stop_playing();
        self.reset_clip_view();
        self.selected_keys.clear();
        self.sync_working_pose();
    }
    fn stamp(&self) -> TargetStamp {
        TargetStamp {
            room: self.chat_room,
            project: self.chat_generation,
            revision: self.history.revision(),
            clip: self.active_stack,
            layer: self.current_stack().and_then(|s| s.active_layer),
            time: self.play_time,
            bones: self.render_opts.selected_bones.iter().copied().collect(),
            primary: self.render_opts.selected_bone,
            options: [self.basic(), self.symmetry, self.kinematics.apply_limits],
        }
    }
    fn summary(&self) -> Value {
        let clip = self.current_stack();
        let model = self.model.as_ref();
        let bone = self
            .render_opts
            .selected_bone
            .and_then(|i| model?.skeleton.bones.get(i))
            .map(|b| &b.name);
        paths::sanitize(
            json!({"room":self.room_name,"model":model.map(|m|&m.name),"bones":model.map(|m|m.skeleton.bones.len()),"selected":bone,
     "clip":clip.map(|s|&s.base.name),"index":self.active_stack,"layer":clip.and_then(|s|s.active_layer),"seconds":self.play_time,
     "fps":clip.map(|s|s.base.fps),"props":self.attached_props.iter().map(|p|p.socket_bone).collect::<Vec<_>>(),"symmetry":self.symmetry,"limits":self.kinematics.apply_limits,"simple":self.basic()}),
        )
    }
    pub(super) fn chat_panel(&mut self, ui: &mut egui::Ui) -> Option<bool> {
        if !self.shown(Feature::AgentChat) {
            return None;
        }
        if !self.prefs.chat_open {
            if self.chat.run.is_some() {
                egui::Panel::top("agent_status").show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        if ui
                            .button(t("채팅 열기 · 요청 진행 중", "Open active chat"))
                            .on_hover_text(t(
                                "대화와 승인할 내용을 확인합니다.",
                                "Review the conversation and pending request.",
                            ))
                            .clicked()
                        {
                            self.prefs.chat_open = true
                        }
                        if ui
                            .button(t("중지", "Stop"))
                            .on_hover_text(t(
                                "진행 중인 질문과 승인을 취소합니다.",
                                "Cancel pending chat calls.",
                            ))
                            .clicked()
                        {
                            self.chat.cancel()
                        }
                    });
                });
            }
            return None;
        }
        let width = ui.available_width();
        let left = self.prefs.chat_left;
        let panel = if left {
            egui::Panel::left("chat_left")
        } else {
            egui::Panel::right("chat_right")
        };
        let summary = self.summary().to_string();
        let stamp = self.stamp();
        self.chat.sync(&stamp);
        let action = panel
            .resizable(true)
            .default_size(420.)
            .min_size(300.)
            .max_size((width - 400.).clamp(300., 640.))
            .show(ui, |ui| {
                ui.set_max_width(ui.available_width());
                self.chat.draw(ui, &summary)
            })
            .inner;
        if self.prefs.chat_no_log == self.chat.autosave
            || self.prefs.chat_review_secs != self.chat.approval_secs as u16
        {
            self.prefs.chat_no_log = !self.chat.autosave;
            self.prefs.chat_review_secs = self.chat.approval_secs as u16;
            self.persist_ui_prefs();
        }
        match action {
            Intent::Flip | Intent::Collapse => {
                if matches!(action, Intent::Flip) {
                    self.prefs.chat_left = !left
                } else {
                    self.prefs.chat_open = false
                }
                self.persist_ui_prefs();
            }
            Intent::Submit => {
                let summary = self.summary();
                if let Some(w) = &self.window {
                    if self.chat.provider.cli() && (!w.running.is_empty() || !w.waiting.is_empty())
                    {
                        self.chat.error = t(
                            "다른 작업실 요청이 끝나면 다시 보내세요.",
                            "Wait for other room requests.",
                        )
                        .into()
                    } else if let Err(e) = self.chat.start(ui.ctx(), stamp, summary, &w.rpc) {
                        self.chat.error = e;
                        self.chat.settings = true;
                    }
                }
            }
            Intent::None => {}
        }
        (width < 1190.).then_some(left)
    }
}

fn children(args: &Value) -> impl Iterator<Item = (&str, Value)> {
    args["calls"].as_array().into_iter().flatten().map(|v| {
        (
            v["name"].as_str().unwrap_or(""),
            v.get("arguments").cloned().unwrap_or(json!({})),
        )
    })
}
fn classify(name: &str) -> Option<ToolRisk> {
    if name == "discover_tools" {
        Some(ToolRisk::ReadOnly)
    } else {
        tools::risk(name)
    }
}
fn motion_edit(n: &str) -> bool {
    matches!(
        n,
        "set_bone_pose"
            | "pose_upper_body"
            | "polish_upper_body"
            | "solve_ik"
            | "delete_keys"
            | "reduce_keys"
            | "extract_root_motion"
            | "bake_layers"
            | "pin_bone_range"
            | "snap_to_floor"
            | "align_bone"
            | "mirror_pose"
            | "smooth_range"
            | "fix_flips"
            | "trim_clip"
            | "edit_curves"
            | "set_interpolation"
            | "set_key_kind"
            | "retime_segments"
            | "make_seamless_loop"
            | "make_in_place"
            | "apply_anim_preset"
            | "auto_foot_lock"
            | "copy_range"
            | "compose_motion"
            | "refine_motion"
            | "apply_body_limits"
            | "set_prop_bone_pose"
            | "curl_fingers"
            | "stitch_clips"
            | "bake_spring_physics"
            | "keep_above_floor"
            | "make_gait"
            | "hold_with_both_hands"
            | "set_key_ease"
            | "set_key_tangent"
            | "fit_speed_bezier"
            | "apply_hitstop"
            | "offset_chain_keys"
            | "push_pull_pose"
            | "bake_auto_twist"
            | "bake_constraints"
            | "set_morph"
            | "auto_blink"
            | "auto_lipsync"
            | "apply_finger_grip"
            | "apply_chain_curve"
            | "bake_auto_physics"
            | "apply_style_transfer"
            | "smart_inbetween"
    )
}
impl AnimApp {
    fn chat_files(&self, n: &str, a: &Value) -> Result<Vec<paths::FileStamp>, String> {
        if n == "batch" {
            let mut files = Vec::new();
            for (name, args) in children(a) {
                files.extend(self.chat_files(name, &args)?)
            }
            return Ok(files);
        }
        let mut files = paths::targets(a)?;
        if n == "save_project" {
            let path = files.first().ok_or("project path")?;
            let source = self.model_path.as_deref().ok_or("model")?;
            let (rig, stage) = self.snapshot_rig(path, source, false);
            if stage {
                files.push(rig);
                if !self.rig_ui.unsaved {
                    files.push(source.to_path_buf());
                }
            }
        }
        if n == "batch_export" {
            let model = self.model.as_ref().ok_or("model")?;
            // Match production's clip selection and template expansion without copying the model.
            let names: Vec<_> = self.stacks.iter().map(|s| s.base.name.as_str()).collect();
            let clips: Vec<_> = if let Some(list) = a["clips"].as_array() {
                list.iter()
                    .map(|v| {
                        if let Some(i) = v.as_u64() {
                            names.get(i as usize).copied()
                        } else {
                            names.iter().copied().find(|s| v == s)
                        }
                    })
                    .collect::<Option<_>>()
                    .ok_or("clip")?
            } else {
                names
            };
            let cfg = anim_core::session::batch_config(a)?;
            files.extend(
                anim_core::io::batch_files(
                    std::path::Path::new(a["out_dir"].as_str().ok_or("folder")?),
                    &model.name,
                    clips.into_iter(),
                    &cfg,
                )
                .map_err(|_| "batch files")?,
            );
        }
        files.into_iter().map(paths::FileStamp::read).collect()
    }
    fn preflight(&self, n: &str, a: &Value) -> Result<bool, String> {
        tools::validate(n, a)?;
        let mut ask = self
            .chat
            .permission
            .needs_approval(tools::invocation_risk(n, a));
        if matches!(n, "close_room" | "merge_room_clips")
            || (n == "create_room" && a.get("clone_from").is_some_and(|r| r != &self.room_name))
        {
            return Err("chat cannot access another room".into());
        }
        if n == "apply_anim_preset" && !a["id"].as_str().is_some_and(paths::safe_id) {
            return Err("preset id".into());
        }
        if n == "batch" {
            for (name, args) in children(a) {
                if matches!(
                    name,
                    "load_model"
                        | "open_project"
                        | "close_room"
                        | "merge_room_clips"
                        | "undo"
                        | "redo"
                        | "save_project"
                        | "batch_export"
                        | "capture_viewport"
                ) {
                    return Err("send separately".into());
                }
                ask |= self.preflight(name, &args)?;
            }
        }
        for p in paths::targets(a)? {
            if !paths::safe(&p) {
                return Err("blocked path".into());
            }
            let covered = paths::granted(&p, &self.chat.grants);
            ask |= !covered || self.chat.permission != tools::Permission::AllowAll;
            let ext = p
                .extension()
                .and_then(|x| x.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            let ok = match n {
                "save_project" | "open_project" => p
                    .to_string_lossy()
                    .to_lowercase()
                    .ends_with(".animproj.json"),
                "capture_viewport" => matches!(ext.as_str(), "png" | "gif"),
                "batch_export" => !p.exists() || p.is_dir(),
                "export_notifies" => matches!(ext.as_str(), "json" | "csv"),
                "export_glb" | "export_fbx" | "export_bvh" | "export_usda" => {
                    n.strip_prefix("export_") == Some(&ext)
                }
                "auto_lipsync" => ext == "wav",
                _ => matches!(ext.as_str(), "glb" | "fbx" | "bvh" | "obj" | "gltf" | "vrm"),
            };
            if !ok {
                return Err("file type".into());
            }
        }
        if n == "capture_viewport" {
            let pixels = a["width"].as_u64().unwrap_or(1280).clamp(64, 4096)
                * a["height"].as_u64().unwrap_or(720).clamp(64, 4096);
            if pixels * a["times"].as_array().map_or(1, |x| x.len() as u64) > 64 * 1024 * 1024
                && !a["path"]
                    .as_str()
                    .is_some_and(|x| x.to_ascii_lowercase().ends_with(".gif"))
            {
                return Err("캡처 크기 또는 장수를 줄이세요".into());
            }
        }
        if n == "save_project" || n == "batch_export" {
            ask |= self.files_need_review(&self.chat_files(n, a)?);
        }
        Ok(ask)
    }
    fn files_need_review(&self, files: &[paths::FileStamp]) -> bool {
        let mut ask = false;
        for file in files {
            let covered = paths::granted(&file.path, &self.chat.grants);
            ask |= !covered || self.chat.permission != tools::Permission::AllowAll;
        }
        ask
    }
    fn review_project_refs(&self, p: &mut crate::agent_chat::Proposal) -> Result<bool, String> {
        let mut files = self.chat_files(&p.name, &p.args)?;
        if p.name == "open_project" {
            let project = files.first().ok_or("project path")?;
            if p.files.first() != Some(project) {
                return Err("project changed".into());
            }
            for path in paths::project_refs(&project.path)? {
                files.push(paths::FileStamp::read(path)?);
            }
            if p.files.len() == 1 {
                let review = self.files_need_review(&files[1..]);
                p.files = files;
                return Ok(review);
            }
        }
        if files != p.files {
            return Err("target changed".into());
        }
        Ok(false)
    }
    pub(super) fn chat_logic(&mut self, ctx: &egui::Context, rs: Option<&egui_wgpu::RenderState>) {
        let Some(mut run) = self.chat.run.take() else {
            return;
        };
        let now = Instant::now();
        let mut stamp = self.stamp();
        if self.playing {
            stamp.time = run.stamp.time;
        }
        if !self.shown(Feature::AgentChat)
            || run.stamp != stamp
            || run.started.elapsed() > Duration::from_secs(900)
        {
            run.bus.cancel()
        }
        let mut end = None;
        while let Ok(e) = run.events.try_recv() {
            if run.bus.stopped() && !matches!(&e, Event::End(_)) {
                if let Event::Call(p) = e {
                    p.reject()
                }
                continue;
            }
            match e {
                Event::Status(s) => {
                    run.status = s;
                    self.chat.message("status", s)
                }
                Event::Assistant(s) => self.chat.message("assistant_message", &s),
                Event::Blocked(n, args, s) => self.chat.record("tool_blocked", &n, &args, &s, 0),
                Event::End(result) => {
                    end = Some(result);
                    break;
                }
                Event::Call(mut p) => {
                    if run.pending.is_some() || run.bus.stopped() {
                        p.reject();
                        continue;
                    }
                    p.expires =
                        Instant::now() + Duration::from_secs(self.chat.approval_secs as u64);
                    self.chat.tool_start = Some(Instant::now());
                    self.chat
                        .record("tool_proposed", &p.name, &p.args, "진행 중", 0);
                    match self.preflight(&p.name, &p.args).and_then(|ask| {
                        p.files = self.chat_files(&p.name, &p.args)?;
                        Ok(ask)
                    }) {
                        Ok(ask) => {
                            run.approved = !ask;
                            run.status = if ask {
                                t("승인 대기", "Waiting for approval")
                            } else {
                                t("실행 중", "Running")
                            };
                            if ask {
                                self.prefs.chat_open = true;
                            }
                            run.pending = Some(p)
                        }
                        Err(e) => {
                            let msg = crate::agent_chat::describe::blocked(&p.name, &e);
                            self.chat.record("tool_blocked", &p.name, &p.args, &msg, 0);
                            let _ = p.reply.try_send(Err(msg));
                        }
                    }
                }
            }
        }
        if let Some(mut p) = run.pending.take() {
            if end.is_some()
                || run.bus.stopped()
                || !p.alive.load(Ordering::Acquire)
                || now >= p.expires
            {
                self.chat
                    .record("tool_approval", &p.name, &p.args, "만료 또는 중지", 0);
                self.chat
                    .record("tool_result", &p.name, &p.args, "거절 · 만료 또는 중지", 0);
                p.reject()
            } else if !run.approved {
                run.pending = Some(p)
            } else {
                self.chat
                    .record("tool_approval", &p.name, &p.args, "허용", 0);
                let result = match self.review_project_refs(&mut p) {
                    Err(e) => Err(e),
                    Ok(true) => {
                        run.approved = false;
                        p.expires =
                            Instant::now() + Duration::from_secs(self.chat.approval_secs as u64);
                        run.status = t("참조 파일 승인 대기", "Review referenced files");
                        run.pending = Some(p);
                        self.prefs.chat_open = true;
                        self.chat.run = Some(run);
                        ctx.request_repaint();
                        return;
                    }
                    Ok(false)
                        if run.stamp.time != self.play_time
                            && classify(&p.name) != Some(ToolRisk::ReadOnly) =>
                    {
                        Err("pause playback first".into())
                    }
                    Ok(false) => {
                        self.run_chat_tool(&p.name, &p.args, rs, &mut run.grouped, &p.files)
                    }
                };
                let detail = match &result {
                    Ok(v) if v["png_base64"].is_string() => "완료 · PNG".into(),
                    Ok(v) => format!(
                        "완료 · {}",
                        crate::agent_chat::describe::summarize_tool_result(&p.name, v)
                    ),
                    Err(e) => format!("실패 · {e}"),
                };
                self.chat.record(
                    "tool_result",
                    &p.name,
                    &p.args,
                    &detail,
                    self.chat
                        .tool_start
                        .map_or(0, |at| at.elapsed().as_millis()),
                );
                run.stamp = self.stamp();
                let _ = p.reply.try_send(result);
            }
        }
        if let Some(mut result) = end {
            if run.cli {
                if let Some(w) = &self.window {
                    if result.is_ok() && !w.rpc.authenticated() {
                        result = Err(t(
                            "CLI가 이 창의 도구에 연결되지 않았습니다.",
                            "The CLI did not connect to this window.",
                        )
                        .into());
                    }
                    w.rpc.end()
                }
            }
            self.chat.run = Some(run);
            self.chat.finish(result)
        } else {
            self.chat.run = Some(run);
            ctx.request_repaint_after(Duration::from_millis(100));
        }
    }
    fn run_chat_tool(
        &mut self,
        n: &str,
        args: &Value,
        rs: Option<&egui_wgpu::RenderState>,
        grouped: &mut bool,
        approved: &[paths::FileStamp],
    ) -> Result<Value, String> {
        self.preflight(n, args)?;
        if n == "discover_tools" {
            return Ok(tools::search(args));
        }
        if n == "animation_guide" {
            return Ok(tools::guide(args));
        }
        let reads = classify(n) == Some(ToolRisk::ReadOnly);
        if !reads && self.playing {
            return Err("pause playback first".into());
        }
        if n == "batch" {
            let mut stage = anim_core::io::staged::Staged::default();
            let mut out = vec![];
            for (name, mut a) in children(args) {
                if let Some(k) = anim_core::session::export_target(name, &a) {
                    a[k] = json!(stage
                        .place(a[k].as_str().unwrap())
                        .map_err(|_| "output path")?);
                }
                let mut v = self.run_chat_tool(name, &a, rs, grouped, approved)?;
                stage.restore(&mut v);
                out.push(v);
            }
            stage.commit().map_err(|_| "commit failed")?;
            return Ok(Value::Array(out));
        }
        if !reads
            && (self.timeline_key_action.is_some()
                || self.gizmo_drag_snapshot.is_some()
                || self.prop_drag.is_some()
                || self.arc_base.is_some()
                || self.arc_drag_key.is_some()
                || self.constraints_ui.is_dragging()
                || self.pose_run_base.is_some()
                || self.picker_studio_ui.active_blend.is_some()
                || self.rig_ui.stroke_before.is_some()
                || self.rig_ui.draft.is_some()
                || self.close_prompt
                || self.overwrite_prompt)
        {
            return Err("busy".into());
        }
        paths::check_source(n, args, approved)?;
        if self.kinematics.apply_limits && args["apply_limits"] == false {
            return Err("joint limits enabled".into());
        }
        let symmetric = self.symmetry && matches!(n, "set_bone_pose" | "solve_ik");
        if self.symmetry
            && matches!(
                n,
                "pose_upper_body"
                    | "align_bone"
                    | "pin_bone_range"
                    | "push_pull_pose"
                    | "apply_chain_curve"
                    | "apply_finger_grip"
                    | "curl_fingers"
            )
        {
            return Err("unsupported symmetric edit".into());
        }
        if motion_edit(n) && !self.current_stack().is_some_and(|st| st.has_chat_intent()) {
            return Err("submit_production_intent on an empty baseline before editing".into());
        }
        let mut params = tools::normalize(args);
        if self.symmetry && n == "set_main_joint" {
            params["mirror"] = json!(true)
        }
        let before = symmetric
            .then(|| {
                let time = args["time"].as_f64().unwrap_or(self.play_time);
                let skel = self.model.as_ref()?.skeleton.clone();
                let pose = self.current_stack()?.evaluate(&skel, time);
                Some((skel, pose))
            })
            .flatten();
        if symmetric && before.is_none() {
            return Err("no skeleton".into());
        }
        let req = RpcRequest {
            scene: Some(self.room_name.clone()),
            id: 0,
            method: n.into(),
            params,
        };
        let group = !reads
            && !matches!(
                n,
                "undo"
                    | "redo"
                    | "open_project"
                    | "load_model"
                    | "save_project"
                    | "close_room"
                    | "merge_room_clips"
                    | "create_room"
            );
        if group {
            self.track_side_edits();
            self.edit_run = None;
            self.chat_records = Some(Vec::new());
        } else if !reads {
            *grouped = false
        }
        let inline = n == "capture_viewport" && args.get("path").is_none();
        let response = if inline {
            self.capture_rpc(req.id, &req.params, rs, true)
        } else {
            self.route_rpc(&req, rs)
        };
        if let Some((skel, pose)) = before.filter(|_| response.ok) {
            let next = self.working_pose.clone();
            let changed: Vec<_> = pose
                .iter()
                .zip(&next)
                .enumerate()
                .filter_map(|(i, (a, b))| (a != b).then_some(i))
                .collect();
            if let Some(&bi) = changed.first() {
                let mut mirrored = self.with_symmetry(&skel, &pose, next.clone(), &changed, bi);
                self.hold_joint_limits(&skel, &mut mirrored);
                for (i, tf) in mirrored.into_iter().enumerate() {
                    if next[i] != tf {
                        self.key_bone_at_current_time(i, tf)
                    }
                }
                self.sync_working_pose();
            }
        }
        if group {
            self.track_side_edits();
            let steps = self.chat_records.take().unwrap();
            if !steps.is_empty() {
                let mut all = Vec::new();
                if *grouped && matches!(self.history.last(), Some(EditorStep::Chat(_))) {
                    if let Some((_, EditorStep::Chat(rows))) = self.history.take(true) {
                        all = rows
                    }
                }
                all.extend(steps);
                self.history
                    .record(t("에이전트 채팅", "Agent chat"), EditorStep::Chat(all));
                *grouped = true;
            }
        }
        if !response.ok {
            return Err(paths::diagnostic(
                "editor",
                json!(response.error.as_deref().unwrap_or("tool failed")),
            ));
        }
        if tools::completion_rejected(n, &response.result) {
            return Err(paths::diagnostic("production", response.result));
        }
        if inline {
            return Ok(response.result);
        }
        let result = paths::sanitize(response.result);
        if result.to_string().len() > 32768 {
            if n == "get_scene_info" {
                return Ok(
                    json!({"truncated":true,"note":"narrow the query","model":result.get("model").filter(|v|!v.is_null()).map(|m|json!({"name":m["name"],"bone_count":m["bone_count"]})),"clip_count":result["clips"].as_array().map_or(0,Vec::len),"play_time":result["play_time"]}),
                );
            }
            return Ok(json!({"truncated":true,"note":"narrow the query"}));
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_chat::{Bus, Run};
    use std::sync::{atomic::AtomicBool, mpsc, Arc};
    fn setup(app: &mut AnimApp) -> Bus {
        let (tx, events) = mpsc::sync_channel(8);
        let bus = Bus {
            stop: Arc::new(AtomicBool::new(false)),
            tx,
            ctx: egui::Context::default(),
        };
        app.chat.run = Some(Run {
            bus: bus.clone(),
            events,
            stamp: app.stamp(),
            cli: false,
            pending: None,
            approved: false,
            grouped: false,
            status: "",
            started: Instant::now(),
        });
        bus
    }
    #[test]
    fn three_pathless_captures_reach_review() {
        let _lock = super::super::tests::TEST_DEVICE
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut app = super::super::tests::regression_app();
        let bus = setup(&mut app);
        for view in ["front", "left", "right"] {
            let rx = bus
                .propose(
                    "capture_viewport".into(),
                    json!({"view":view,"scene":null,"path":null}),
                    Arc::new(AtomicBool::new(true)),
                )
                .unwrap();
            app.chat_logic(&bus.ctx, None);
            let p = app.chat.run.as_mut().unwrap().pending.take().unwrap();
            assert!(p.expires.duration_since(Instant::now()).as_secs() > 175);
            p.reject();
            assert!(rx.recv().unwrap().is_err());
        }
        let rx = bus
            .propose(
                "capture_viewport".into(),
                json!({"path":"bad.png"}),
                Arc::new(AtomicBool::new(true)),
            )
            .unwrap();
        app.chat_logic(&bus.ctx, None);
        let msg = rx.recv().unwrap().unwrap_err();
        assert!(msg.contains("경로") && msg.contains("capture_viewport"));
        assert_eq!(app.chat.log.last().unwrap()["summary"], msg);
    }
    #[test]
    fn approval_expiry_stale_and_grouped_undo() {
        let _lock = super::super::tests::TEST_DEVICE
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut app = super::super::tests::regression_app();
        app.playing = false;
        let bus = setup(&mut app);
        for time in [0.5, 0.75] {
            let rx = bus
                .propose(
                    "add_marker".into(),
                    json!({"time":time,"name":"step"}),
                    Arc::new(AtomicBool::new(true)),
                )
                .unwrap();
            app.chat_logic(&bus.ctx, None);
            assert!(rx.try_recv().unwrap().is_ok())
        }
        assert_eq!(app.stacks[0].markers.len(), 2);
        app.step_history(true).unwrap();
        assert!(app.stacks[0].markers.is_empty());
        app.step_history(false).unwrap();
        assert_eq!(app.stacks[0].markers.len(), 2);
        app.chat.permission = tools::Permission::Manual;
        let bus = setup(&mut app);
        let query = || {
            bus.propose(
                "get_scene_info".into(),
                json!({}),
                Arc::new(AtomicBool::new(true)),
            )
            .unwrap()
        };
        let rx = query();
        app.chat_logic(&bus.ctx, None);
        assert!(rx.try_recv().is_err());
        app.chat.run.as_mut().unwrap().approved = true;
        app.chat_logic(&bus.ctx, None);
        assert!(rx.try_recv().unwrap().is_ok());
        let rx = query();
        app.chat_logic(&bus.ctx, None);
        app.chat
            .run
            .as_mut()
            .unwrap()
            .pending
            .as_mut()
            .unwrap()
            .expires = Instant::now();
        app.chat_logic(&bus.ctx, None);
        assert!(rx.try_recv().unwrap().is_err());
        let rx = query();
        app.chat_logic(&bus.ctx, None);
        app.chat_generation += 1;
        app.chat_logic(&bus.ctx, None);
        assert!(rx.try_recv().unwrap().is_err());
        assert!(bus.stopped());
        assert!(app
            .run_chat_tool(
                "set_bone_pose",
                &json!({"bone":"root","translation":[1,0,0]}),
                None,
                &mut false,
                &[]
            )
            .is_err());
    }
    fn fixture_file(tag: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("target")
            .join(format!("chat-{}-{}-{tag}", std::process::id(), room_id()))
    }
    #[test]
    fn obstacles_require_safe_approved_embedded_assets() {
        let mut app = AnimApp::empty_editor("main".into(), UiPrefs::default());
        let asset = fixture_file("external.gltf");
        std::fs::write(&asset, br#"{"buffers":[{"uri":"outside.bin"}]}"#).unwrap();
        let arg = |p: &Path| json!({"plan":{"duration":1.0},"keep_clear":[{"bone":0,"path":p}]});
        for name in ["preview_attack", "compose_motion", "refine_motion"] {
            for mode in [
                tools::Permission::Auto,
                tools::Permission::Manual,
                tools::Permission::AllowAll,
            ] {
                app.chat.permission = mode;
                app.chat.grants.clear();
                for bad in [
                    r"\\server\share\a.glb",
                    r"C:\model\..\outside.glb",
                    r"C:\model\a.exe",
                ] {
                    assert!(app.preflight(name, &arg(Path::new(bad))).is_err())
                }
                for bad in [json!(true), json!([{}]), json!([{"path":12}])] {
                    let invalid = json!({"plan":{"duration":1.0},"keep_clear":bad});
                    assert!(paths::targets(&invalid).is_err());
                    assert!(app.preflight(name, &invalid).is_err())
                }
                let v = arg(&asset);
                assert!(app.preflight(name, &v).unwrap());
                let files = app.chat_files(name, &v).unwrap();
                assert_eq!(files.len(), 1);
                assert_eq!(files[0].path, asset);
                app.chat.grants.push(asset.clone());
                assert_eq!(
                    app.preflight(name, &v).unwrap(),
                    mode != tools::Permission::AllowAll
                );
                assert_eq!(
                    app.run_chat_tool(name, &v, None, &mut false, &files)
                        .unwrap_err(),
                    "use embedded assets"
                );
                let grouped = json!({"calls":[{"name":name,"arguments":v}]});
                assert_eq!(app.chat_files("batch", &grouped).unwrap()[0].path, asset);
                assert!(app.preflight("batch",&json!({"calls":[{"name":name,"arguments":arg(Path::new(r"\\server\share\a.glb"))}]})).is_err());
            }
        }
        std::fs::remove_file(asset).unwrap();
    }

    #[test]
    fn actual_editor_errors_and_rejected_checks_keep_diagnostics() {
        let _lock = super::super::tests::TEST_DEVICE
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut app = super::super::tests::regression_app();
        app.playing = false;
        let reason = app
            .run_chat_tool(
                "get_bone_pose",
                &json!({"bone":"absent_bone_901"}),
                None,
                &mut false,
                &[],
            )
            .unwrap_err();
        assert!(
            reason.starts_with("editor:") && reason.len() > 12,
            "{reason}"
        );
        let report = app
            .run_chat_tool("run_production_checks", &json!({}), None, &mut false, &[])
            .unwrap_err();
        assert!(
            report.starts_with("production:") && report.contains("failed") && report.len() <= 4096,
            "{report}"
        );
    }
    #[test]
    fn room_and_joint_permissions() {
        let mut app = AnimApp::empty_editor("main".into(), UiPrefs::default());
        app.kinematics.apply_limits = true;
        for mode in ["free", "edit", "reset"] {
            assert!(app
                .preflight("set_joint_limit", &json!({"mode":mode,"bone":0}))
                .unwrap())
        }
        for mode in [
            tools::Permission::Auto,
            tools::Permission::AllowAll,
            tools::Permission::Manual,
        ] {
            app.chat.permission = mode;
            assert!(app
                .preflight("close_room", &json!({"name":"other"}))
                .is_err());
            assert!(app
                .preflight("create_room", &json!({"name":"new","clone_from":"other"}))
                .is_err());
            assert!(app
                .preflight("create_room", &json!({"name":"new","clone_from":"main"}))
                .is_ok());
            assert!(app
                .preflight(
                    "merge_room_clips",
                    &json!({"from_room":"other","to_room":"main"})
                )
                .is_err());
        }
    }

    #[test]
    fn snapshot_companion_and_two_stage_project_review() {
        let mut app = AnimApp::empty_editor("main".into(), UiPrefs::default());
        let path = fixture_file("hero.animproj.json");
        let model = fixture_file("hero.gltf");
        let prop = fixture_file("prop.gltf");
        let rig = rig_glb_path(&path);
        app.model_path = Some(model.clone());
        app.rig_ui.unsaved = true;
        let a = json!({"path":path});
        app.chat.permission = tools::Permission::AllowAll;
        app.chat.grants.push(path.clone());
        assert!(app.preflight("save_project", &a).unwrap());
        assert_eq!(app.chat_files("save_project", &a).unwrap()[1].path, rig);
        app.chat.grants.push(rig.clone());
        assert!(!app.preflight("save_project", &a).unwrap());
        app.rig_ui.unsaved = false;
        assert_eq!(app.chat_files("save_project", &a).unwrap().len(), 1);
        let project = json!({"version":2,"model_path":model,"stacks":[],"active_stack":null,
            "props":[{"source":anim_core::motion_ops::PropSource::File(prop.to_str().unwrap().into()),
            "local_offset":Transform::IDENTITY,"socket_bone":0,"grip_local_pos":Vec3::ZERO,"visible":true}]});
        std::fs::write(&path, project.to_string()).unwrap();
        std::fs::write(&model, "{}").unwrap();
        std::fs::write(&prop, r#"{"images":[{"uri":"secret.png"}]}"#).unwrap();
        let bus = setup(&mut app);
        let rx = bus
            .propose(
                "open_project".into(),
                a.clone(),
                Arc::new(AtomicBool::new(true)),
            )
            .unwrap();
        app.chat_logic(&bus.ctx, None);
        let run = app.chat.run.as_mut().unwrap();
        assert!(!run.approved);
        let files = &run.pending.as_ref().unwrap().files;
        assert_eq!(files.len(), 3);
        assert_eq!(files[1].path, model);
        assert_eq!(files[2].path, prop);
        assert!(rx.try_recv().is_err());
        run.approved = true;
        app.chat_logic(&bus.ctx, None);
        assert_eq!(rx.try_recv().unwrap().unwrap_err(), "use embedded assets");
        app.chat.permission = tools::Permission::Auto;
        let _rx = bus
            .propose("open_project".into(), a, Arc::new(AtomicBool::new(true)))
            .unwrap();
        app.chat_logic(&bus.ctx, None);
        let run = app.chat.run.as_mut().unwrap();
        assert_eq!(run.pending.as_ref().unwrap().files.len(), 1);
        run.approved = true;
        app.chat_logic(&bus.ctx, None);
        assert_eq!(
            app.chat
                .run
                .as_ref()
                .unwrap()
                .pending
                .as_ref()
                .unwrap()
                .files
                .len(),
            3
        );
        app.chat.cancel();
        for file in [path, model, prop] {
            std::fs::remove_file(file).unwrap()
        }
    }

    #[test]
    fn playback_drags_and_symmetric_upper_body_block_edits() {
        let _lock = super::super::tests::TEST_DEVICE
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut app = super::super::tests::regression_app();
        let edit = |app: &mut AnimApp| {
            app.run_chat_tool(
                "add_marker",
                &json!({"name":"a","time":0.0}),
                None,
                &mut false,
                &[],
            )
            .unwrap_err()
        };
        app.playing = true;
        assert_eq!(edit(&mut app), "pause playback first");
        app.playing = false;
        app.arc_drag_key = Some((0, 0., Vec3::ZERO, egui::Pos2::ZERO, egui::Vec2::ZERO));
        assert_eq!(edit(&mut app), "busy");
        app.arc_drag_key = None;
        app.arc_base = Some((app.stacks[0].clone(), vec![], 0.));
        assert_eq!(edit(&mut app), "busy");
        app.arc_base = None;
        app.pose_run_base = Some((app.stacks[0].clone(), vec![]));
        assert_eq!(edit(&mut app), "busy");
        app.pose_run_base = None;
        app.rig_ui.stroke_before = Some(vec![]);
        assert_eq!(edit(&mut app), "busy");
        app.rig_ui.stroke_before = None;
        app.picker_studio_ui.active_blend = Some((0, 0.5));
        assert_eq!(edit(&mut app), "busy");
        app.picker_studio_ui.active_blend = None;
        app.symmetry = true;
        assert_eq!(
            app.run_chat_tool("pose_upper_body", &json!({}), None, &mut false, &[])
                .unwrap_err(),
            "unsupported symmetric edit"
        );
        assert!(app.stacks[0].markers.is_empty());
    }

    #[test]
    fn simple_chat_history_reschedules_corrections() {
        let _lock = super::super::tests::TEST_DEVICE
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut app = super::super::tests::regression_app();
        app.playing = false;
        app.ui_mode = UiMode::Simple;
        app.stacks[0].auto_fix.enabled = true;
        app.run_chat_tool(
            "add_marker",
            &json!({"name":"a","time":0.0}),
            None,
            &mut false,
            &[],
        )
        .unwrap();
        for undo in [true, false] {
            app.simple.edit = Some(0);
            app.simple.manual = true;
            let clip = app.simple.clips.entry(0).or_default();
            clip.check_only = true;
            clip.opted_out = true;
            clip.due = None;
            clip.findings = Some(3);
            app.step_history(undo).unwrap();
            let clip = &app.simple.clips[&0];
            assert!(!app.simple.manual && app.simple.edit.is_none());
            assert!(
                clip.due.is_some()
                    && !clip.opted_out
                    && !clip.check_only
                    && clip.findings.is_none()
            );
        }
    }
    #[test]
    fn preferences_feature_and_shortcut() {
        let prefs: UiPrefs = serde_json::from_str("{}").unwrap();
        assert!(!prefs.chat_open && !prefs.chat_left);
        for m in [UiMode::Simple, UiMode::Expert] {
            assert!(is_feature_shown(m, &[], Feature::AgentChat));
            assert!(!is_feature_shown(
                m,
                &[Feature::AgentChat],
                Feature::AgentChat
            ));
        }
        assert_eq!(
            prefs.shortcuts.text(Action::ToggleAgentChat),
            "Ctrl+Shift+J"
        );
        assert!(!serde_json::to_string(&prefs).unwrap().contains("api_key"));
    }
}
