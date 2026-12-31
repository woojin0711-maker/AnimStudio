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
    fn chat_handle(&mut self, ctx: &egui::Context, bounds: egui::Rect) {
        let left = self.prefs.chat_left;
        let open = self.prefs.chat_open;
        let edge = if left == open {
            bounds.right()
        } else {
            bounds.left()
        };
        let size = egui::vec2(20., 54.);
        let pos = egui::pos2(
            if left { edge } else { edge - size.x },
            bounds.center().y - size.y * 0.5,
        );
        let label = if open {
            t("에이전트 채팅 접기", "Collapse agent chat")
        } else {
            t("에이전트 채팅 펼치기", "Expand agent chat")
        };
        let key = self.prefs.shortcuts.text(Action::ToggleAgentChat);
        let tip = if key.is_empty() {
            label.to_owned()
        } else {
            format!("{label} ({key})")
        };
        let clicked = egui::Area::new(egui::Id::unique("chat_edge_handle"))
            .order(egui::Order::Foreground)
            .fixed_pos(pos)
            .default_size(size)
            .movable(false)
            .show(ctx, |ui| {
                let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
                response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
                let visual = ui.style().interact(&response);
                let radius = if left {
                    egui::CornerRadius {
                        ne: 10,
                        se: 10,
                        ..Default::default()
                    }
                } else {
                    egui::CornerRadius {
                        nw: 10,
                        sw: 10,
                        ..Default::default()
                    }
                };
                let painter = ui.painter();
                painter.rect(
                    rect,
                    radius,
                    if response.hovered() {
                        ui.visuals().selection.bg_fill
                    } else {
                        visual.bg_fill
                    },
                    visual.bg_stroke,
                    egui::StrokeKind::Inside,
                );
                let c = rect.center();
                let d = if left == open { -1. } else { 1. };
                painter.add(egui::Shape::convex_polygon(
                    vec![
                        c + egui::vec2(4. * d, 0.),
                        c + egui::vec2(-3. * d, -6.),
                        c + egui::vec2(-3. * d, 6.),
                    ],
                    visual.fg_stroke.color,
                    egui::Stroke::NONE,
                ));
                if !open {
                    if let Some(run) = &self.chat.run {
                        painter.circle_filled(
                            c - egui::vec2(0., 15.),
                            3.,
                            if run.pending.is_some() {
                                ui.visuals().warn_fg_color
                            } else {
                                egui::Color32::LIGHT_GREEN
                            },
                        );
                    }
                }
                response
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_hover_text(&tip)
                    .clicked()
            })
            .inner;
        if clicked {
            self.prefs.chat_open = !open;
            self.persist_ui_prefs();
            ctx.request_repaint();
        }
    }
    pub(super) fn chat_panel(&mut self, ui: &mut egui::Ui) -> Option<bool> {
        if !self.shown(Feature::AgentChat) {
            return None;
        }
        if !self.prefs.chat_open {
            self.chat_handle(ui.ctx(), ui.ctx().content_rect());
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
        let panel = panel
            .resizable(true)
            .default_size(420.)
            .min_size(300.)
            .max_size((width - 400.).clamp(300., 640.))
            .show(ui, |ui| {
                ui.set_max_width(ui.available_width());
                self.chat.draw(ui, &summary)
            });
        let action = panel.inner;
        self.chat_handle(ui.ctx(), panel.response.rect);
        // Keep the last safe version when a paste includes a key. Also clear
        // an older value if a key was only recognized after loading a profile.
        let saved = &mut self.prefs.agent_chat_custom_instructions;
        let custom = &self.chat.custom_instructions;
        let mut dirty = false;
        if self.chat.settings || saved != custom {
            if self.chat.instructions_safe(custom) {
                if saved != custom {
                    saved.clone_from(custom);
                    dirty = true;
                }
            } else if !self.chat.instructions_safe(saved) {
                saved.clear();
                dirty = true;
            }
        }
        if dirty
            || self.prefs.chat_effort != self.chat.effort
            || self.prefs.chat_no_log == self.chat.autosave
            || self.prefs.chat_review_secs != self.chat.approval_secs as u16
        {
            self.prefs.chat_effort = self.chat.effort;
            self.prefs.chat_no_log = !self.chat.autosave;
            self.prefs.chat_review_secs = self.chat.approval_secs as u16;
            self.persist_ui_prefs();
        }
        match action {
            Intent::Flip => {
                self.prefs.chat_left = !left;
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
fn chat_read_only(name: &str, args: &Value) -> bool {
    match name {
        "list_presets" => true,
        "export_notifies" => args["path"].is_null() && args["apply_to_clip"] != true,
        "batch" => children(args).all(|(name, args)| chat_read_only(name, &args)),
        _ => classify(name) == Some(ToolRisk::ReadOnly),
    }
}
fn classify(name: &str) -> Option<ToolRisk> {
    if name == "discover_tools" {
        Some(ToolRisk::ReadOnly)
    } else {
        tools::risk(name)
    }
}
impl AnimApp {
    fn chat_target(&self, args: &Value) -> Result<&Self, String> {
        match args["scene"].as_str() {
            None => Ok(self),
            Some(name) => self
                .room(anim_core::session::room_name(name)?)
                .ok_or_else(|| "unknown room".into()),
        }
    }
    // Bind approval to participating editors even when a room is recreated under the same name.
    fn approval_rooms(&self, name: &str, args: &Value) -> Vec<(String, TargetStamp)> {
        let keys: &[&str] = match name {
            "create_room" => &["clone_from"],
            "close_room" => &["name"],
            "merge_room_clips" => &["from_room", "to_room"],
            _ => &["scene"],
        };
        keys.iter()
            .filter_map(|&key| {
                let name = args[key]
                    .as_str()
                    .or_else(|| (key == "to_room").then_some(MAIN_ROOM))?;
                let room = self.room(anim_core::session::room_name(name).ok()?)?;
                (room.chat_room != self.chat_room).then(|| (room.room_name.clone(), room.stamp()))
            })
            .collect()
    }
    fn covered(&self, path: &std::path::Path) -> bool {
        paths::granted(path, &self.chat.grants)
            || paths::explicit(path, &self.chat.current_question)
    }
    fn chat_files(&self, n: &str, a: &Value) -> Result<Vec<paths::FileStamp>, String> {
        if n == "batch" {
            let mut files = Vec::new();
            for (name, args) in children(a) {
                files.extend(self.chat_files(name, &args)?)
            }
            return Ok(files);
        }
        let target = self.chat_target(a)?;
        let mut files = paths::targets(a)?;
        if n == "save_project" {
            let path = files.first().ok_or("project path")?;
            let source = target.model_path.as_deref().ok_or("model")?;
            let (rig, stage) = target.snapshot_rig(path, source, false);
            if stage {
                files.push(rig);
                if !target.rig_ui.unsaved {
                    files.push(source.to_path_buf());
                }
            }
        }
        if n == "batch_export" {
            let model = target.model.as_ref().ok_or("model")?;
            // Match production's clip selection and template expansion without copying the model.
            let names: Vec<_> = target.stacks.iter().map(|s| s.base.name.as_str()).collect();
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
        self.chat_target(a)?;
        let mut ask = false;
        let existing = |key: &str| -> Result<&str, String> {
            let name = anim_core::session::room_name(a[key].as_str().unwrap_or(MAIN_ROOM))?;
            self.room(name).ok_or("unknown room")?;
            Ok(name)
        };
        match n {
            "create_room" => {
                let name = anim_core::session::room_name(a["name"].as_str().ok_or("name")?)?;
                if self
                    .window
                    .as_ref()
                    .is_some_and(|w| w.running.contains_key(name))
                {
                    return Err("busy".into());
                }
                if a.get("clone_from").is_some() {
                    existing("clone_from")?;
                }
            }
            "close_room" => {
                let name = existing("name")?;
                if name == MAIN_ROOM {
                    return Err("main room".into());
                }
                if name == self.room_name {
                    return Err("active room".into());
                }
            }
            "merge_room_clips" => {
                existing("from_room")?;
                existing("to_room")?;
            }
            _ => {}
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
                        | "create_room"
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
            ask |= if n == "batch_export" {
                !paths::quoted_directory(&p, &self.chat.current_question, &self.chat.grants)
            } else {
                !self.covered(&p)
            };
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
            let files = self.chat_files(n, a)?;
            // A named batch directory authorizes only the outputs computed for this call.
            // FileStamp has already checked each expanded path, including existing links.
            let batch_outputs = n == "batch_export"
                && files.first().is_some_and(|dir| {
                    paths::quoted_directory(
                        &dir.path,
                        &self.chat.current_question,
                        &self.chat.grants,
                    ) && files[1..]
                        .iter()
                        .all(|f| f.path.parent() == Some(&dir.path))
                });
            if !batch_outputs {
                ask |= self.files_need_review(&files);
            }
        }
        Ok(ask)
    }
    fn files_need_review(&self, files: &[paths::FileStamp]) -> bool {
        files.iter().any(|f| !self.covered(&f.path))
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
        let stamp = self.stamp();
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
                Event::EffortUnsupported => {
                    self.chat.used_effort = None;
                    self.chat.message("status",t("서버가 추론 설정을 거부해 모델 기본값으로 다시 요청합니다.","Retrying with the model default after the server rejected reasoning settings."));
                }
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
                    if run
                        .pending
                        .as_ref()
                        .is_some_and(|old| !old.alive.load(Ordering::Acquire))
                    {
                        let old = run.pending.take().unwrap();
                        self.chat
                            .record_result("rejected", &old.name, &old.args, "거절 · 중지", 0);
                        old.reject();
                        run.approved = false;
                    }
                    if !p.alive.load(Ordering::Acquire)
                        || run.pending.is_some()
                        || run.bus.stopped()
                    {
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
                        p.rooms = self.approval_rooms(&p.name, &p.args);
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
                || p.rooms != self.approval_rooms(&p.name, &p.args)
            {
                self.chat
                    .record("tool_approval", &p.name, &p.args, "만료 또는 중지", 0);
                self.chat
                    .record_result("rejected", &p.name, &p.args, "거절 · 만료 또는 중지", 0);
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
                    Ok(false) if !p.alive.load(Ordering::Acquire) => Err("cancelled".into()),
                    Ok(false) => self.run_chat_tool(
                        &p.name,
                        &p.args,
                        rs,
                        &mut run.grouped,
                        &p.files,
                        run.cli,
                    ),
                };
                use crate::agent_chat::{
                    describe::summarize_tool_result,
                    result::{bounded, limit},
                };
                let budget = limit(run.cli);
                let (detail, result) = match result {
                    Ok(v) if p.name == "capture_viewport" && v["png_base64"].is_string() => {
                        ("완료 · PNG".into(), Ok(v))
                    }
                    Ok(v) if tools::completion_rejected(&p.name, &v) => {
                        let detail = format!("실패 · {}", summarize_tool_result(&p.name, &v));
                        (detail, Err(paths::production_diagnostic(v, run.cli)))
                    }
                    Ok(v) => (
                        format!("완료 · {}", summarize_tool_result(&p.name, &v)),
                        Ok(bounded(v, budget)),
                    ),
                    Err(e) if p.name == "batch" && e.starts_with("production: ") => {
                        let summary = serde_json::from_str::<Value>(&e["production: ".len()..])
                            .ok()
                            .filter(|v| v["clips"].is_array())
                            .map(|v| summarize_tool_result("run_production_checks", &v))
                            .unwrap_or_else(|| "제작 검사 미통과".into());
                        (format!("실패 · {summary}"), Err(e))
                    }
                    Err(e) => (format!("실패 · {e}"), Err(e)),
                };
                self.chat.record_result(
                    if result.is_ok() { "ok" } else { "failed" },
                    &p.name,
                    &p.args,
                    &detail,
                    self.chat
                        .tool_start
                        .map_or(0, |at| at.elapsed().as_millis()),
                );
                run.stamp = self.stamp();
                if result.is_ok() && matches!(p.name.as_str(), "open_project" | "load_model") {
                    self.chat.adopt_opened_project(&run.stamp);
                }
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
        grouped: &mut Option<u64>,
        approved: &[paths::FileStamp],
        cli: bool,
    ) -> Result<Value, String> {
        self.preflight(n, args)?;
        if n == "discover_tools" {
            return Ok(tools::search(args));
        }
        if n == "animation_guide" {
            return Ok(tools::guide(args));
        }
        let reads = chat_read_only(n, args);
        if !reads {
            self.prepare_chat_edit()?;
        }
        if n == "batch" {
            let mut stage = anim_core::io::staged::Staged::default();
            let mut out = vec![];
            for (name, mut a) in children(args) {
                if let Some(scene) = args.get("scene") {
                    if !anim_core::session::is_room_tool(name) {
                        a["scene"] = scene.clone();
                    }
                }
                if let Some(k) = anim_core::session::export_target(name, &a) {
                    a[k] = json!(stage
                        .place(a[k].as_str().unwrap())
                        .map_err(|_| "output path")?);
                }
                let mut v = self.run_chat_tool(name, &a, rs, grouped, approved, cli)?;
                if tools::completion_rejected(name, &v) {
                    return Err(paths::production_diagnostic(v, cli));
                }
                stage.restore(&mut v);
                out.push(v);
            }
            stage.commit().map_err(|_| "commit failed")?;
            return Ok(Value::Array(out));
        }
        let target = self.chat_target(args)?;
        if target.chat_room != self.chat_room {
            let name = target.room_name.clone();
            let room = self.window.as_mut().unwrap().parked.get_mut(&name).unwrap();
            return room.in_background(|room| {
                if !reads {
                    room.prepare_chat_edit()?;
                    room.room_activity = true;
                }
                room.run_local_chat_tool(n, args, rs, grouped, approved)
            });
        }
        self.run_local_chat_tool(n, args, rs, grouped, approved)
    }

    fn prepare_chat_edit(&mut self) -> Result<(), String> {
        if self.timeline_key_action.is_some()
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
            || self.overwrite_prompt
        {
            return Err("busy".into());
        }
        if self.playing {
            self.stop_playing();
        }
        Ok(())
    }

    fn protect_chat_close(&mut self, name: &str) -> Result<(), String> {
        #[cfg(test)]
        let root = self.chat.recovery_root.clone();
        #[cfg(not(test))]
        let root = std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .map(|p| p.join("AnimStudio").join("recovery"));
        let room = self
            .window
            .as_mut()
            .and_then(|w| w.parked.get_mut(name))
            .ok_or("unknown room")?;
        room.in_background(|room| {
            if !room.has_unsaved_work() {
                return Ok(());
            }
            let fail = "복구본을 저장할 수 없어 작업실을 닫지 않았습니다.";
            let root = root.ok_or(fail)?;
            std::fs::create_dir_all(&root).map_err(|_| fail)?;
            let mut project = room.build_project().ok_or(fail)?;
            project.model_path = std::path::absolute(&project.model_path)
                .map_err(|_| fail)?
                .display()
                .to_string();
            project.source_project = room.project_path.as_ref().map(|p| p.display().to_string());
            // Reserve both destinations exclusively before writing the pair.
            let (slot, reservation) =
                anim_core::project::create_sibling(&root.join("room"), "animproj.json")
                    .map_err(|_| fail)?;
            drop(reservation);
            let rig = rig_glb_path(&slot);
            let stage = room
                .snapshot_rig(&slot, Path::new(&project.model_path), false)
                .1;
            if stage && std::fs::File::create_new(&rig).is_err() {
                let _ = std::fs::remove_file(&slot);
                return Err(fail.into());
            }
            if room.write_snapshot(&slot, project, None).is_err() {
                let _ = std::fs::remove_file(&slot);
                if stage {
                    let _ = std::fs::remove_file(rig);
                }
                return Err(fail.into());
            }
            Ok(())
        })
    }

    fn run_local_chat_tool(
        &mut self,
        n: &str,
        args: &Value,
        rs: Option<&egui_wgpu::RenderState>,
        grouped: &mut Option<u64>,
        approved: &[paths::FileStamp],
    ) -> Result<Value, String> {
        let reads = chat_read_only(n, args);
        paths::check_source(n, args, approved)?;
        if n == "close_room" {
            self.protect_chat_close(anim_core::session::room_name(
                args["name"].as_str().ok_or("name")?,
            )?)?;
        }
        if self.kinematics.apply_limits && args["apply_limits"] == false {
            return Err("joint limits enabled".into());
        }
        let symmetric = self.symmetry && matches!(n, "set_bone_pose" | "solve_ik");
        let mut params = tools::normalize_for_tool(n, args);
        // scene is routing metadata, not a core argument (production forms are strict).
        if let Some(o) = params.as_object_mut() {
            o.remove("scene");
        }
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
            *grouped = None
        }
        let inline = n == "capture_viewport" && args.get("path").is_none();
        let response = if inline {
            self.capture_rpc(req.id, &req.params, rs, true)
        } else {
            anim_core::io::fbx_loader::with_embedded_textures_only(|| self.route_rpc(&req, rs))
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
                if *grouped == Some(self.chat_room)
                    && matches!(self.history.last(), Some(EditorStep::Chat(_)))
                {
                    if let Some((_, EditorStep::Chat(rows))) = self.history.take(true) {
                        all = rows
                    }
                }
                all.extend(steps);
                self.history
                    .record(t("에이전트 채팅", "Agent chat"), EditorStep::Chat(all));
                *grouped = Some(self.chat_room);
            }
        }
        if !response.ok {
            return Err(paths::diagnostic(
                "editor",
                json!(response.error.as_deref().unwrap_or("tool failed")),
            ));
        }
        if inline {
            return Ok(response.result);
        }
        Ok(paths::sanitize(response.result))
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
            grouped: None,
            status: "",
            started: Instant::now(),
        });
        bus
    }
    #[test]
    fn three_pathless_captures_execute_without_review() {
        let _lock = super::super::tests::TEST_DEVICE
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut app = super::super::tests::regression_app();
        let bus = setup(&mut app);
        for view in ["front", "left", "right"] {
            let rx = bus
                .propose(
                    "capture_viewport".into(),
                    json!({"width":64,"height":64,"view":view,"scene":null,"path":null}),
                    Arc::new(AtomicBool::new(true)),
                )
                .unwrap();
            let rs = super::super::tests::shared_test_render_state();
            app.chat_logic(&bus.ctx, Some(&rs));
            assert!(app.chat.run.as_ref().unwrap().pending.is_none());
            assert!(rx.try_recv().unwrap().unwrap()["png_base64"].is_string());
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
        let bus = setup(&mut app);
        let query = || {
            bus.propose(
                "capture_viewport".into(),
                json!({"path":fixture_file("unselected.png")}),
                Arc::new(AtomicBool::new(true)),
            )
            .unwrap()
        };
        let rx = query();
        app.chat_logic(&bus.ctx, None);
        assert!(rx.try_recv().is_err());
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
                &mut None,
                &[],
                false
            )
            .is_ok());
        assert_eq!(app.working_pose[0].translation.x, 1.);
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
            assert!(!app.preflight(name, &v).unwrap());
            assert_eq!(
                app.run_chat_tool(name, &v, None, &mut None, &files, false)
                    .unwrap_err(),
                "use embedded assets"
            );
            let grouped = json!({"calls":[{"name":name,"arguments":v}]});
            assert_eq!(app.chat_files("batch", &grouped).unwrap()[0].path, asset);
            assert!(app.preflight("batch",&json!({"calls":[{"name":name,"arguments":arg(Path::new(r"\\server\share\a.glb"))}]})).is_err());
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
                &mut None,
                &[],
                false,
            )
            .unwrap_err();
        assert!(
            reason.starts_with("editor:") && reason.len() > 12,
            "{reason}"
        );
        let bus = setup(&mut app);
        let rx = bus
            .propose(
                "run_production_checks".into(),
                json!({}),
                Arc::new(AtomicBool::new(true)),
            )
            .unwrap();
        app.chat_logic(&bus.ctx, None);
        let report = rx.try_recv().unwrap().unwrap_err();
        assert!(
            report.starts_with("production:") && report.contains("failed") && report.len() <= 65536,
            "{report}"
        );
        assert!(app.chat.log.last().unwrap()["summary"]
            .as_str()
            .unwrap()
            .contains("통과 0/1"));
        let rx = bus
            .propose(
                "batch".into(),
                json!({"calls":[{"name":"run_production_checks","arguments":{}}]}),
                Arc::new(AtomicBool::new(true)),
            )
            .unwrap();
        app.chat_logic(&bus.ctx, None);
        assert!(rx
            .try_recv()
            .unwrap()
            .unwrap_err()
            .starts_with("production:"));
        let row = app.chat.log.last().unwrap();
        assert_eq!(row["status"], "failed");
        let summary = row["summary"].as_str().unwrap();
        assert!(
            summary.contains("통과 0/1") && !summary.contains("[local]"),
            "{summary}"
        );
    }
    #[test]
    fn room_and_joint_permissions() {
        let mut app = AnimApp::empty_editor("main".into(), UiPrefs::default());
        app.kinematics.apply_limits = true;
        for mode in ["free", "edit", "reset"] {
            assert!(!app
                .preflight("set_joint_limit", &json!({"mode":mode,"bone":0}))
                .unwrap())
        }
        {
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
        app.chat.grants.clear();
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
    fn cancelled_approval_does_not_block_next_query() {
        let _lock = super::super::tests::TEST_DEVICE
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut app = super::super::tests::regression_app();
        let bus = setup(&mut app);
        let flag = Arc::new(AtomicBool::new(true));
        let target = fixture_file("cancel.png");
        let old = bus
            .propose(
                "capture_viewport".into(),
                json!({"path":target}),
                flag.clone(),
            )
            .unwrap();
        app.chat_logic(&bus.ctx, None);
        assert!(app.chat.run.as_ref().unwrap().pending.is_some());
        flag.store(false, Ordering::Release);
        let next = bus
            .propose(
                "get_scene_info".into(),
                json!({}),
                Arc::new(AtomicBool::new(true)),
            )
            .unwrap();
        app.chat_logic(&bus.ctx, None);
        assert!(old.try_recv().unwrap().is_err() && !target.exists());
        assert!(next.try_recv().unwrap().is_ok() && !bus.stopped());
    }

    #[test]
    fn approved_open_survives_panel_sync_manual_change_cancels() {
        let _lock = super::super::tests::TEST_DEVICE
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut app = super::super::tests::rig_fixture();
        let path = fixture_file("open.animproj.json");
        app.commit_project(&path, false).unwrap();
        let model = rig_glb_path(&path);
        for state in 0..3 {
            for (name, file) in [("load_model", &model), ("open_project", &path)] {
                app.prefs.chat_open = state != 1;
                app.chat.sync(&app.stamp());
                app.chat.grants = vec![model.clone(), path.clone()];
                let bus = setup(&mut app);
                let generation = app.chat_generation;
                let rx = bus
                    .propose(
                        name.into(),
                        json!({"path":file}),
                        Arc::new(AtomicBool::new(true)),
                    )
                    .unwrap();
                app.chat_logic(&bus.ctx, None);
                rx.try_recv().unwrap().unwrap();
                assert_ne!(generation, app.chat_generation);
                if state == 0 {
                    app.chat.sync(&app.stamp());
                }
                let rx = bus
                    .propose(
                        "get_scene_info".into(),
                        json!({}),
                        Arc::new(AtomicBool::new(true)),
                    )
                    .unwrap();
                app.chat_logic(&bus.ctx, None);
                rx.try_recv().unwrap().unwrap();
                app.chat.sync(&app.stamp());
                assert!(!bus.stopped());
                app.forget_history();
                app.chat_logic(&bus.ctx, None);
                assert!(bus.stopped());
                app.chat.run = None;
            }
        }
        for p in [path, model] {
            std::fs::remove_file(p).unwrap();
        }
    }

    #[test]
    fn read_only_batch_presets_and_notifies_keep_playing() {
        let _lock = super::super::tests::TEST_DEVICE
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut app = super::super::tests::regression_app();
        app.playing = true;
        for (n, args) in [
            ("list_presets", json!({})),
            ("export_notifies", json!({})),
            (
                "export_notifies",
                json!({"auto_draft":true,"apply_to_clip":false}),
            ),
            (
                "batch",
                json!({"calls":[{"name":"get_scene_info"},{"name":"list_presets"}]}),
            ),
        ] {
            app.run_chat_tool(n, &args, None, &mut None, &[], false)
                .unwrap();
            assert!(app.playing, "{n}");
        }
        assert!(chat_read_only(
            "export_notifies",
            &json!({"auto_draft":true,"apply_to_clip":false})
        ));
        assert!(!chat_read_only(
            "export_notifies",
            &json!({"auto_draft":true,"apply_to_clip":true})
        ));
        assert!(!chat_read_only(
            "export_notifies",
            &json!({"path":"notes.json"})
        ));
    }

    #[test]
    fn drags_still_protect_playing_editor() {
        let _lock = super::super::tests::TEST_DEVICE
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut app = super::super::tests::regression_app();
        let edit = |app: &mut AnimApp| {
            app.run_chat_tool(
                "add_marker",
                &json!({"name":"a","time":0.0}),
                None,
                &mut None,
                &[],
                false,
            )
            .unwrap_err()
        };
        app.playing = true;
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
        assert!(app.playing);
        assert!(app.stacks[0].markers.is_empty());
    }

    #[test]
    fn external_capture_approval_click_survives_time_and_pauses_for_edit() {
        let _lock = super::super::tests::TEST_DEVICE
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut app = super::super::tests::regression_app();
        app.playing = true;
        let bus = setup(&mut app);
        let path = fixture_file("unselected.png");
        let rx = bus
            .propose(
                "capture_viewport".into(),
                json!({"path":path,"width":64,"height":64}),
                Arc::new(AtomicBool::new(true)),
            )
            .unwrap();
        app.chat_logic(&bus.ctx, None);
        let expiry = app
            .chat
            .run
            .as_ref()
            .unwrap()
            .pending
            .as_ref()
            .unwrap()
            .expires;
        for frame in 1..=300 {
            app.play_time = (frame % 120) as f64 / 60.;
            app.chat_logic(&bus.ctx, None);
        }
        assert!(app.playing && app.stacks[0].markers.is_empty() && !bus.stopped());
        assert_eq!(
            app.chat
                .run
                .as_ref()
                .unwrap()
                .pending
                .as_ref()
                .unwrap()
                .expires,
            expiry
        );
        crate::agent_chat::click_approval(&mut app.chat, &bus.ctx);
        let rs = super::super::tests::shared_test_render_state();
        app.chat_logic(&bus.ctx, Some(&rs));
        rx.try_recv().unwrap().unwrap();
        assert!(!app.playing);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn playing_allow_all_duplicate_seek_capture_and_submit() {
        let _lock = super::super::tests::TEST_DEVICE
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut app = super::super::tests::regression_app();
        let rs = super::super::tests::shared_test_render_state();
        let bus = setup(&mut app);
        for (name, args) in [
            ("get_scene_info", json!({})),
            ("duplicate_clip", json!({"name":"Idle"})),
            ("set_time", json!({"time":0.5})),
            ("capture_viewport", json!({"width":64,"height":64})),
            (
                "submit_production_intent",
                json!({"purpose":"적이 없는 동안 숨을 고르며 주위를 살피는 대기 동작","attack_type":"none","loop":true,
                "style":{"preset":"beast","action":"idle","rig":"nonhuman","weapon":"none"}}),
            ),
        ] {
            app.playing = true;
            let rx = bus
                .propose(name.into(), args, Arc::new(AtomicBool::new(true)))
                .unwrap();
            app.chat_logic(&bus.ctx, Some(&rs));
            let v = rx
                .try_recv()
                .unwrap()
                .unwrap_or_else(|e| panic!("{name}: {e}"));
            assert_eq!(app.playing, name == "get_scene_info", "{name}");
            match name {
                "duplicate_clip" => assert_eq!(app.stacks.len(), 2),
                "set_time" => assert_eq!(app.play_time, 0.5),
                "capture_viewport" => {
                    assert!(v["png_base64"].as_str().unwrap().starts_with("iVBOR"))
                }
                "submit_production_intent" => assert_eq!(v["status"], "submitted"),
                _ => {}
            }
        }
    }

    #[test]
    fn existing_clip_edit_preserves_core_export_gate() {
        let _lock = super::super::tests::TEST_DEVICE
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut app = super::super::tests::regression_app();
        app.run_chat_tool(
            "set_bone_pose",
            &json!({"bone":"root","translation":[1,0,0]}),
            None,
            &mut None,
            &[],
            false,
        )
        .unwrap();
        assert_eq!(app.working_pose[0].translation.x, 1.);
        let dir = fixture_file("batch_output");
        for question in [
            dir.display().to_string(),
            format!("{} suffix", dir.display()),
            format!("\"{} suffix\"", dir.display()),
        ] {
            app.chat.current_question = question;
            assert!(app
                .preflight("batch_export", &json!({"out_dir":dir}))
                .unwrap());
        }
        app.chat.grants.push(dir.parent().unwrap().to_owned());
        assert!(!app
            .preflight("batch_export", &json!({"out_dir":dir}))
            .unwrap());
        app.chat.grants.clear();
        app.chat.current_question = format!("\"{}\"", dir.display());
        assert!(!app
            .preflight("batch_export", &json!({"out_dir":dir}))
            .unwrap());
        for ext in ["fbx", "glb", "bvh", "usda", "batch"] {
            let path = fixture_file(ext).with_extension(ext);
            let (name, args) = if ext == "batch" {
                ("batch_export".into(), json!({"out_dir":path}))
            } else {
                (format!("export_{ext}"), json!({"path":path}))
            };
            let e = app
                .run_chat_tool(&name, &args, None, &mut None, &[], false)
                .unwrap_err();
            assert!(
                e.contains("submit_production_intent") && !path.exists(),
                "{name}: {e}"
            );
        }
    }

    fn required_example(schema: &Value) -> Value {
        if let Some(first) = schema["enum"].get(0) {
            return first.clone();
        }
        if let Some(first) = schema["oneOf"].get(0) {
            return required_example(first);
        }
        match schema["type"]
            .as_str()
            .or_else(|| schema["type"][0].as_str())
        {
            Some("object") => {
                let mut args = json!({});
                for key in schema["required"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                {
                    args[key] = required_example(&schema["properties"][key]);
                }
                args
            }
            Some("array") => Value::Array(vec![
                required_example(&schema["items"]);
                schema["minItems"].as_u64().unwrap_or(1) as usize
            ]),
            Some("number" | "integer") => schema.get("minimum").cloned().unwrap_or(json!(1)),
            Some("boolean") => json!(true),
            _ => json!("root"),
        }
    }

    #[test]
    fn all_130_tools_only_request_file_review_and_symmetric_tools_dispatch() {
        let _lock = super::super::tests::TEST_DEVICE
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut app = super::super::tests::regression_app();
        app.symmetry = true;
        app.run_chat_tool(
            "create_room",
            &json!({"name":"other","clone_from":"main"}),
            None,
            &mut None,
            &[],
            false,
        )
        .unwrap();
        let folder = fixture_file("tools");
        app.model_path = Some(folder.join("test.glb"));
        let bus = setup(&mut app);
        let mut reached = std::collections::BTreeSet::new();
        for tool in tools::tools() {
            let name = tool["name"].as_str().unwrap();
            let mut args = required_example(&tool["inputSchema"]);
            match name {
                "batch" => args = json!({"calls":[{"name":"get_scene_info"}]}),
                "motion_quality" => args = json!({"operation":"breathing","mode":"preview"}),
                "batch_export" => args["out_dir"] = json!(folder),
                "auto_lipsync" => args["wav_path"] = json!(folder.join("voice.wav")),
                "merge_room_clips" => args["from_room"] = json!("other"),
                "close_room" => args["name"] = json!("other"),
                "create_room" => args["name"] = json!("fresh"),
                _ if args.get("path").is_some() => {
                    let ext = match name {
                        "save_project" | "open_project" => "animproj.json",
                        _ => name.strip_prefix("export_").unwrap_or("glb"),
                    };
                    args["path"] = json!(folder.join(format!("test.{ext}")));
                }
                _ => {}
            }
            let _rx = bus
                .propose(name.into(), args.clone(), Arc::new(AtomicBool::new(true)))
                .unwrap_or_else(|e| panic!("{name} {args}: {e}"));
            let Event::Call(pending) = app.chat.run.as_ref().unwrap().events.try_recv().unwrap()
            else {
                panic!("{name}")
            };
            assert_eq!(pending.name, name);
            let files = app
                .chat_files(name, &pending.args)
                .unwrap_or_else(|e| panic!("{name} {args}: {e}"));
            assert_eq!(
                app.preflight(name, &pending.args),
                Ok(!files.is_empty()),
                "{name} {args}"
            );
            pending.reject();
            assert!(reached.insert(name));
            if matches!(
                name,
                "pose_upper_body"
                    | "align_bone"
                    | "pin_bone_range"
                    | "push_pull_pose"
                    | "apply_chain_curve"
                    | "apply_finger_grip"
                    | "curl_fingers"
            ) {
                // The one-bone fixture has no fingers or arms. Missing anatomy must be reported by core.
                if let Err(e) = app.run_chat_tool(name, &args, None, &mut None, &[], false) {
                    assert!(e.starts_with("editor:"), "{name}: {e}");
                }
                app.chat.run.as_mut().unwrap().stamp = app.stamp();
            }
        }
        assert_eq!(reached.len(), 145);
    }

    #[test]
    fn room_tools_route_approved_edits_and_keep_room_history() {
        let _lock = super::super::tests::TEST_DEVICE
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut app = super::super::tests::regression_app();
        let bus = setup(&mut app);
        let call = |app: &mut AnimApp, name: &str, args: Value| {
            let rx = bus
                .propose(name.into(), args, Arc::new(AtomicBool::new(true)))
                .unwrap();
            app.chat_logic(&bus.ctx, None);
            rx.try_recv()
                .unwrap()
                .unwrap_or_else(|e| panic!("{name}: {e}"))
        };
        call(&mut app, "create_room", json!({"name":"empty"}));
        call(
            &mut app,
            "create_room",
            json!({"name":"A","clone_from":"main"}),
        );
        call(
            &mut app,
            "create_room",
            json!({"name":"B","clone_from":"A"}),
        );
        let edit = json!({"scene":"B","name":"mark","time":0.5});
        call(&mut app, "add_marker", edit);
        assert!(app.stacks[0].markers.is_empty());
        assert_eq!(app.room("B").unwrap().stacks[0].markers.len(), 1);
        call(
            &mut app,
            "add_marker",
            json!({"scene":"B","name":"another","time":0.75}),
        );
        assert_eq!(app.room("B").unwrap().stacks[0].markers.len(), 2);
        call(&mut app, "undo", json!({"scene":"B"}));
        assert!(app.room("B").unwrap().stacks[0].markers.is_empty());
        call(&mut app, "redo", json!({"scene":"B"}));
        call(
            &mut app,
            "merge_room_clips",
            json!({"from_room":"B","to_room":"main"}),
        );
        assert_eq!(app.stacks[1].markers.len(), 2);
        let rx = bus
            .propose(
                "capture_viewport".into(),
                json!({"scene":"B","path":fixture_file("check.png")}),
                Arc::new(AtomicBool::new(true)),
            )
            .unwrap();
        app.chat_logic(&bus.ctx, None);
        app.window
            .as_mut()
            .unwrap()
            .parked
            .get_mut("B")
            .unwrap()
            .chat_generation += 1;
        app.chat_logic(&bus.ctx, None);
        assert!(rx.try_recv().unwrap().is_err() && app.room("B").is_some());
        let root = fixture_file("recovery");
        app.chat.recovery_root = Some(root.clone());
        std::fs::write(&root, b"cannot create directory").unwrap();
        let close = json!({"name":"B"});
        assert!(app
            .run_chat_tool("close_room", &close, None, &mut None, &[], false)
            .is_err());
        assert_eq!(app.room("B").unwrap().stacks[0].markers.len(), 2);
        std::fs::remove_file(&root).unwrap();
        call(&mut app, "close_room", close);
        let saved = std::fs::read_dir(&root)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        assert_eq!(load_project(&saved).unwrap().stacks[0].markers.len(), 2);
        std::fs::remove_dir_all(root).unwrap();
        assert!(app
            .preflight("get_scene_info", &json!({"scene":"B"}))
            .is_err());
        assert!(app.room("B").is_none());
        assert!(app
            .preflight("close_room", &json!({"name":"main"}))
            .is_err());
        assert_eq!(app.room_name, "main");
        app.switch_room("A");
        assert_eq!(app.room_name, "A");
        assert_eq!(
            app.preflight("close_room", &json!({"name":"main"})),
            Err("main room".into())
        );
        assert!(
            crate::agent_chat::describe::blocked("close_room", "main room").contains("기본 작업실")
        );
    }

    #[test]
    fn explicit_local_path_only_skips_allow_all_review_for_exact_target() {
        let mut app = AnimApp::empty_editor("main".into(), UiPrefs::default());
        let file = fixture_file("한 글.png");
        let args = json!({"path":file});
        app.chat.current_question = format!("저장 \"{}\"", file.display());
        assert!(!app.preflight("capture_viewport", &args).unwrap());
        app.chat.current_question = format!("저장 \"{} extra.png\"", file.display());
        assert!(app.preflight("capture_viewport", &args).unwrap());
        app.chat.current_question = format!("{}.bak", file.display());
        assert!(app.preflight("capture_viewport", &args).unwrap());
        app.chat.grants.push(file);
        assert!(!app.preflight("capture_viewport", &args).unwrap());
        let unsafe_path = r"C:\ok\..\secret.png";
        app.chat.current_question = unsafe_path.into();
        assert!(app
            .preflight("capture_viewport", &json!({"path":unsafe_path}))
            .is_err());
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
            &mut None,
            &[],
            false,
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
    fn edge_handle_flips_each_dock_without_click_through_and_respects_hidden_feature() {
        let path = fixture_file("prefs.json");
        TEST_PREFS_PATH.set(Some(path.clone()));
        for left in [false, true] {
            for open in [false, true] {
                for hidden in [false, true] {
                    let ctx = egui::Context::default();
                    let mut app = AnimApp::empty_editor("main".into(), UiPrefs::default());
                    app.prefs.chat_open = open;
                    app.prefs.chat_left = left;
                    if hidden {
                        app.prefs.hidden_features.push(Feature::AgentChat);
                    }
                    let screen =
                        egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400., 800.));
                    let mut point = egui::pos2(0., 400.);
                    let mut behind = false;
                    for frame in 0..4 {
                        let events = if frame < 2 {
                            vec![]
                        } else {
                            vec![
                                egui::Event::PointerMoved(point),
                                egui::Event::PointerButton {
                                    pos: point,
                                    button: egui::PointerButton::Primary,
                                    pressed: frame == 2,
                                    modifiers: Default::default(),
                                },
                            ]
                        };
                        let mut output = ctx.run_ui(
                            egui::RawInput {
                                screen_rect: Some(screen),
                                events,
                                ..Default::default()
                            },
                            |ui| {
                                let full = ui.available_rect_before_wrap();
                                app.chat_panel(ui);
                                let rest = ui.available_rect_before_wrap();
                                if !open || hidden {
                                    assert_eq!(full, rest)
                                }
                                if frame < 2 {
                                    point.x = if left {
                                        rest.left() + 10.
                                    } else {
                                        rest.right() - 10.
                                    };
                                }
                                behind |= ui
                                    .interact(
                                        rest,
                                        egui::Id::unique("behind"),
                                        egui::Sense::click(),
                                    )
                                    .clicked();
                            },
                        );
                        output.textures_delta.clear();
                    }
                    assert_eq!(
                        app.prefs.chat_open,
                        open == hidden,
                        "left={left} open={open} hidden={hidden} pos={point:?}"
                    );
                    assert_eq!(behind, hidden);
                }
            }
        }
        TEST_PREFS_PATH.set(None);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn custom_instructions_autosave_preserves_last_safe_value_and_limits_reload() {
        let path = fixture_file("instructions.json");
        let old = TEST_PREFS_PATH.replace(Some(path.clone()));
        let mut app = AnimApp::empty_editor("main".into(), UiPrefs::default());
        app.prefs.chat_open = true;
        app.chat.settings = true;
        let ctx = egui::Context::default();
        for (edit, saved) in [
            ("걷기\n30프레임", "걷기\n30프레임"),
            ("sk-fixture123456", "걷기\n30프레임"),
            ("", ""),
        ] {
            app.chat.custom_instructions = edit.into();
            let mut frame = ctx.run_ui(egui::RawInput::default(), |ui| {
                app.chat_panel(ui);
            });
            frame.textures_delta.clear();
            assert_eq!(load_ui_prefs().0.agent_chat_custom_instructions, saved);
            assert!(!std::fs::read_to_string(&path)
                .unwrap()
                .contains("sk-fixture"));
        }
        app.prefs.agent_chat_custom_instructions = "한".repeat(4001);
        app.persist_ui_prefs();
        assert_eq!(
            load_ui_prefs().0.agent_chat_custom_instructions,
            "한".repeat(4000)
        );
        TEST_PREFS_PATH.set(old);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn preferences_feature_and_shortcut() {
        use crate::agent_chat::ReasoningEffort;
        let mut prefs: UiPrefs =
            serde_json::from_str(r#"{"permission":"Manual","chat_open":false}"#).unwrap();
        assert_eq!(prefs.chat_effort, ReasoningEffort::Low);
        assert!(prefs.agent_chat_custom_instructions.is_empty());
        prefs.agent_chat_custom_instructions = "걷기 60프레임\n팔은 자연스럽게".into();
        prefs.chat_effort = ReasoningEffort::Ultra;
        let v = serde_json::to_value(&prefs).unwrap();
        assert!(v.get("permission").is_none());
        let saved = serde_json::from_value::<UiPrefs>(v).unwrap();
        assert_eq!(saved.chat_effort, ReasoningEffort::Ultra);
        let editor = AnimApp::empty_editor(MAIN_ROOM.into(), saved);
        assert_eq!(
            editor.chat.custom_instructions,
            prefs.agent_chat_custom_instructions
        );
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
    #[test]
    fn chat_model_load_skips_unapproved_neighbor_png() {
        use anim_core::mesh::{Material, TextureData};
        let _lock = super::super::tests::TEST_DEVICE
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut app = super::super::tests::rig_fixture();
        let dir = fixture_file("textures");
        let path = dir.join("body.fbx");
        let model = app.model.as_mut().unwrap();
        let mut mat = Material::pbr("Skin", [1.; 4], 0., 0.5);
        let picture = TextureData {
            width: 1,
            height: 1,
            rgba: vec![1, 2, 3, 255].into(),
        };
        let png = picture.to_png().unwrap();
        mat.base_color_texture = Some(picture);
        model.materials.push(mat);
        model.primitives[0].material_index = Some(0);
        export_fbx(&path, model, &[], anim_core::io::FbxPreset::Unity).unwrap();
        app.mark_saved();
        app.chat.grants.push(path.clone());
        let bus = setup(&mut app);
        let open = |app: &mut AnimApp| {
            let rx = bus
                .propose(
                    "load_model".into(),
                    json!({"path":path}),
                    Arc::new(AtomicBool::new(true)),
                )
                .unwrap();
            app.chat_logic(&bus.ctx, None);
            rx.try_recv().unwrap().unwrap();
            app.model.as_ref().unwrap().materials[0]
                .base_color_texture
                .is_some()
        };
        assert!(open(&mut app));
        let mut data = std::fs::read(&path).unwrap();
        let pos = data.windows(7).position(|s| s == b"Content").unwrap();
        data[pos] = b'X';
        std::fs::write(&path, data).unwrap();
        std::fs::write(dir.join("tex_0_Skin.png"), png).unwrap();
        assert!(!open(&mut app));
        assert!(load_model(&path).unwrap().materials[0]
            .base_color_texture
            .is_some());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
