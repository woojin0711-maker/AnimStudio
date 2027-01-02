//! Window/session RPC conversion, history synchronization and viewport capture.
use super::*;

impl AnimApp {
    /// Runs one of the session's read-only calls on what is open, as the MCP bridge does.
    pub(super) fn read_rpc(&mut self, method: &str, params: &serde_json::Value) -> Result<serde_json::Value, String> {
        let mut sess = AnimSession {
            model: self.model.take(),
            model_path: self.model_path.take(),
            project_path: self.project_path.take(),
            stacks: std::mem::take(&mut self.stacks),
            active_stack: self.active_stack,
            working_pose: std::mem::take(&mut self.working_pose),
            selected_bone: self.render_opts.selected_bone,
            selected_bones: self.render_opts.selected_bones.clone(),
            play_time: self.play_time,
            ik_limits: self.kinematics.apply_limits,
            history: EditHistory::new(1),
            pose_library: std::mem::take(&mut self.pose_library),
            colliders: Some(self.physics_ui.colliders.clone()),
            props: self.saved_props(),
            bone_edits: std::mem::take(&mut self.bone_edits),
            main_joint_overrides: std::mem::take(&mut self.main_joint_overrides),
            joint_limits: anim_core::joint_limit_overrides(),
            anatomical_joint_limits: anim_core::anatomical_limit_overrides(),
            room_name: self.room_name.clone(),
            project_version: self.project_version,
            project_extra_fields: self.project_extra_fields.clone(),
            project_lost_unknown_fields: self.project_lost_unknown_fields.clone(),
            project_lost_unknown_source: self.project_lost_unknown_source.clone(),
        };
        let res = sess.execute_rpc(method, params);
        self.model = sess.model;
        self.model_path = sess.model_path;
        self.project_path = sess.project_path;
        self.stacks = sess.stacks;
        self.working_pose = sess.working_pose;
        self.pose_library = sess.pose_library;
        self.bone_edits = sess.bone_edits;
        self.main_joint_overrides = sess.main_joint_overrides;
        res
    }

    pub(super) fn editor_rpc(&mut self, req: &RpcRequest, render_state: Option<&egui_wgpu::RenderState>) -> RpcResponse {
        let req_id = req.id;
        // What an agent saves under another name is a copy: the window stays on its own project.
        let saves_to = req.params["path"].as_str().map(PathBuf::from).filter(|_| req.method == "save_project");
        let legacy_copy = req.method == "save_project" && req.params["legacy_compatible"].as_bool() == Some(true);
        let copy = legacy_copy || saves_to.as_ref().zip(self.project_path.as_ref()).is_some_and(|(to, open)| !same_file_path(to, open));
        let resp = if let Some(path) = saves_to {
            if legacy_copy {
                let abs_path = anim_core::project::resolve_stored_path(&path);
                let result = if self.project_path.as_deref().is_some_and(|open| anim_core::project::same_file_path(&abs_path, open)) {
                    Err("구버전 호환 사본(legacy_compatible)은 현재 열린 원본 프로젝트에 덮어쓸 수 없습니다. 별도 파일 경로를 지정하세요.".to_string())
                } else {
                    self.build_project()
                        .ok_or_else(|| "저장할 모델이 없습니다.".to_string())
                        .and_then(|proj| {
                            let (legacy, mut dropped) = proj.into_legacy_compatible_copy();
                            dropped.extend_from_slice(&self.project_lost_unknown_fields);
                            self.write_snapshot(&abs_path, legacy, Some(SnapshotKind::Project { copy_save: true })).map(|_| dropped)
                        })
                };
                match result {
                    Ok(dropped) => {
                        let mut value = serde_json::json!({
                            "saved": path,
                            "legacy_compatible": true,
                            "dropped_metadata": dropped,
                        });
                        if !dropped.is_empty() {
                            value["warning"] = serde_json::json!(format!(
                                "구버전 호환 사본 저장 완료: 관리/확장 정보 {}건이 제거되었습니다. 원본 프로젝트는 유지됩니다.",
                                dropped.len()
                            ));
                        }
                        RpcResponse { id: req_id, ok: true, result: value, error: None }
                    }
                    Err(e) => RpcResponse { id: req_id, ok: false, result: serde_json::Value::Null, error: Some(e) },
                }
            } else {
                let result = if !copy && self.project_changed_outside() {
                    Err("다른 프로그램이 이 프로젝트 파일을 바꿔서 덮어쓰지 않았습니다. 다른 이름으로 저장하세요.".to_string())
                } else {
                    self.commit_project(&path, copy)
                };
                let mut value = serde_json::json!({ "saved": path });
                if let Some(open) = self.project_path.as_ref().filter(|_| copy) {
                    value["note"] = serde_json::json!(format!("사본으로 저장했습니다. 창에서 저장하면 계속 {}에 들어갑니다.", open.display()));
                }
                if let Ok(Some(w)) = &result {
                    value["compatibility_warning"] = serde_json::json!(w);
                }
                RpcResponse {id: req_id, ok: result.is_ok(), result: if result.is_ok() {value} else {serde_json::Value::Null}, error: result.err()}
            }
        } else if matches!(req.method.as_str(), "load_model" | "open_project") && !self.stash_unsaved_work(None) {
            RpcResponse {id: req_id, ok: false, result: serde_json::Value::Null, error: Some(self.status_msg.clone())}
        } else if req.method == "capture_viewport" {
            self.handle_capture_viewport_rpc(req_id, &req.params, render_state)
        } else if matches!(req.method.as_str(), "undo" | "redo") {
            // Use the app history, which also records viewport and panel edits.
            let undo = req.method == "undo";
            self.stop_playing();
            match self.step_history_from(undo, true) {
                Some(label) => RpcResponse {
                    id: req_id,
                    ok: true,
                    result: if undo { serde_json::json!({ "undone": label }) } else { serde_json::json!({ "redone": label }) },
                    error: None,
                },
                None => RpcResponse {
                    id: req_id,
                    ok: false,
                    result: serde_json::Value::Null,
                    error: Some(if undo { "실행 취소할 내역이 없습니다." } else { "다시 실행할 내역이 없습니다." }.to_string()),
                },
            }
        } else {
            // Read-only calls leave a drag in progress and the playback alone.
            let only_reads = matches!(
                req.method.as_str(),
                "get_scene_info"
                    | "get_key_tangent" | "analyze_dynamics"
                    | "get_auto_fix"
                    | "get_main_joints"
                    | "get_joint_limit"
                    | "get_prop_bones"
                    | "get_bone_pose"
                    | "list_presets"
                    | "check_loop"
                    | "sample_bone_curve"
                    | "score_motion"
                    | "score_genre"
                    | "check_body_limits"
                    | "analyze_upper_body"
                    | "list_motion_styles" | "preview_motion_style" | "analyze_manifold" | "validate_motion" | "finalize_motion"
                    | "review_intent" | "validate_slash" | "finalize_slash"
                    | "run_production_checks" | "get_production_status"
                    | "attack_profile" | "preview_attack" | "review_attack" | "review_motion"
                    | "read_pose_as_plan"
                    | "list_markers"
                    | "list_keys"
                    | "list_constraints"
                    | "list_morphs"
                    | "evaluate_motion_quality"
            ) || (req.method == "motion_quality"
                && req
                    .params
                    .get("mode")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("preview")
                    .eq_ignore_ascii_case("preview"))
                || (anim_core::motion_quality::QualityOp::from_tool_name(&req.method).is_some()
                    && req
                        .params
                        .get("mode")
                        .and_then(serde_json::Value::as_str)
                        .is_some_and(|m| m.eq_ignore_ascii_case("preview")))
                || (req.method=="rename_clip" && self.chat_records.is_none()) || (req.method == "export_notifies" && (req.params["path"].is_null() || req.params["auto_draft"] == true) && req.params["apply_to_clip"] != true);
            if req.method == "set_joint_limit" {
                self.track_side_edits();
            }
            if !only_reads {
                self.stop_playing();
                self.abandon_clip_edits(self.active_stack);
            }
            let prev_active = self.active_stack;
            let prev_dur = self.current_stack().map(|s| s.duration());
            let prev_layer = self.current_stack().and_then(|s| s.active_layer);
            let mut sess = AnimSession {
                model: self.model.take(),
                model_path: self.model_path.take(),
                project_path: self.project_path.take(),
                stacks: std::mem::take(&mut self.stacks),
                active_stack: self.active_stack,
                working_pose: std::mem::take(&mut self.working_pose),
                selected_bone: self.render_opts.selected_bone,
                selected_bones: self.render_opts.selected_bones.clone(),
                play_time: self.play_time,
                ik_limits: self.kinematics.apply_limits,
                // Empty, so what it holds afterwards is what this call did.
                history: EditHistory::new(64),
                pose_library: std::mem::take(&mut self.pose_library),
                colliders: Some(self.physics_ui.colliders.clone()),
                props: self.saved_props(),
                bone_edits: std::mem::take(&mut self.bone_edits),
                main_joint_overrides: std::mem::take(&mut self.main_joint_overrides),
                joint_limits: anim_core::joint_limit_overrides(),
                anatomical_joint_limits: anim_core::anatomical_limit_overrides(),
                room_name: self.room_name.clone(),
                project_version: self.project_version,
                project_extra_fields: self.project_extra_fields.clone(),
                project_lost_unknown_fields: self.project_lost_unknown_fields.clone(),
                project_lost_unknown_source: self.project_lost_unknown_source.clone(),
            };

            #[cfg(test)]
            if req.method == "__test_panic_after_session_take" {
                panic!("simulated failure after moving model and clips");
            }
            let method = req.method.as_str();
            let rpc_res = sess.execute_rpc_in_mode(&req.method, &req.params, !self.basic());
            if req.method == "run_production_checks" {
                self.review.production.forget();
            }
            let new_props = sess.props.clone();
            let reload_gpu = rpc_res.is_ok()
                && matches!(req.method.as_str(), "load_model" | "open_project");
            let sel_changed = sess.selected_bone != self.render_opts.selected_bone
                || sess.selected_bones != self.render_opts.selected_bones;

            self.model = sess.model.take();
            self.model_path = sess.model_path.take();
            self.project_path = sess.project_path.take();
            self.stacks = sess.stacks;
            self.active_stack = sess.active_stack;
            self.working_pose = sess.working_pose;
            if reload_gpu || sel_changed {
                self.set_selected_bones(sess.selected_bones, sess.selected_bone);
            }
            self.play_time = sess.play_time;
            self.kinematics.apply_limits = sess.ik_limits;
            let steps = sess.history.into_steps();
            self.pose_library = sess.pose_library;
            self.bone_edits = sess.bone_edits;
            self.main_joint_overrides = sess.main_joint_overrides;
            self.project_version = sess.project_version;
            self.project_extra_fields = sess.project_extra_fields;
            self.project_lost_unknown_fields = sess.project_lost_unknown_fields;
            self.project_lost_unknown_source = sess.project_lost_unknown_source;

            if rpc_res.is_ok() && !reload_gpu {
                // Main-joint marks are recorded by `track_side_edits`; only the clip is taken here.
                if method == "set_joint_limit" && !steps.is_empty() {
                    self.edit_run = None;
                    self.track_side_edits();
                    self.edit_run = None;
                }
                if method == "set_auto_fix" && !steps.is_empty() {
                    self.simple.manual = true;
                }
                for (label, snap) in steps {
                    if let Some(change) = snap.merge {
                        let step = UndoStep::session_slots(change, snap.clip_index, self.stacks.len(), || self.stage_layout());
                        if let UndoStep::Clips { at, remove, ref insert, .. } = step {
                            self.clips_moved(at, insert.len(), remove);
                            if insert.len() != remove {
                                for (p, saved) in self.attached_props.iter_mut().zip(&new_props) {
                                    p.tracks.clone_from(&saved.tracks);
                                }
                                self.sync_prop_tracks_to_side();
                            }
                        }
                        self.record_project(label, step);
                    } else if let Some(clip) = snap.stack {
                        let target_idx = snap.clip_index.or(self.active_stack);
                        if method == "rename_clip" {
                            if let Some(at) = target_idx {
                                self.record_project(label, UndoStep::Clips {
                                    at, remove: 1, insert: vec![clip], active: None, layout: None,
                                });
                            }
                        } else if matches!(method, "trim_clip" | "retime_segments") {
                            let at = target_idx.expect("a time edit has an active clip");
                            let layout = self.stage_layout();
                            for (p, saved) in self.attached_props.iter_mut().zip(&new_props) {
                                p.tracks.clone_from(&saved.tracks);
                            }
                            self.record_time_edit(label, at, clip, layout);
                        } else if let Some(at) = target_idx {
                            let pending = self.simple.edit;
                            let is_quality_rpc = method == "motion_quality"
                                || matches!(method, "isolate_items" | "set_layer_weight")
                                || anim_core::motion_quality::QualityOp::from_tool_name(method).is_some();
                            if Some(at) == self.active_stack {
                                if is_quality_rpc {
                                    self.record_quality_clip(label, clip);
                                } else {
                                    self.record_clip(label, clip);
                                }
                            } else {
                                self.record_project(
                                    label,
                                    UndoStep::Clips {
                                        at,
                                        remove: 1,
                                        insert: vec![clip],
                                        active: None,
                                        layout: None,
                                    },
                                );
                                if is_quality_rpc {
                                    let rev = self.history.revision();
                                    self.quality_revs.insert(rev);
                                    self.history_checked = rev;
                                }
                            }
                            if method == "export_notifies" {
                                // Timing annotations never request a pose correction.
                                self.simple.edit = pending;
                            }
                        }
                    }
                }
            }
            if reload_gpu {
                self.forget_history();
                self.mesh_identity = Default::default();
                self.model_upload = true;
                self.bone_hulls = self.model.as_ref().map(Model::compute_bone_local_hulls).unwrap_or_default();
                self.frame_model();
                self.init_model_helpers();
                self.rig_ui.reset_for_new_model();
                self.reset_bone_indexed_state();
                if let Some(cols) = sess.colliders.filter(|_| method == "open_project") {
                    self.physics_ui.colliders = cols;
                }
            }
            // A parked editor owns CPU props only. Upload on the next visible frame.
            if reload_gpu || (rpc_res.is_ok() && matches!(method, "attach_prop" | "detach_prop" | "set_prop_transform" | "set_prop_bone_pose")) {
                self.clear_prop_target();
                if reload_gpu || !matches!(method, "set_prop_transform" | "set_prop_bone_pose")
                    || !self.update_prop_poses(&new_props)
                {
                    if let Some(w) = self.set_props(&new_props) {
                        self.status_msg = w;
                    }
                    self.props_upload = true;
                }
            }
            if rpc_res.is_ok()
                && !copy
                && matches!(req.method.as_str(), "load_model" | "open_project" | "save_project")
            {
                self.project_time = self.project_path.as_deref().and_then(modified);
                self.mark_saved();
                if reload_gpu {
                    self.work_id = None;
                } else {
                    self.remove_own_autosaves();
                }
            }
            if rpc_res.is_ok()
                && (reload_gpu
                    || self.active_stack != prev_active
                    || self.current_stack().map(|s| s.duration()) != prev_dur)
            {
                self.reset_clip_view();
            } else if self.current_stack().and_then(|s| s.active_layer) != prev_layer {
                // The picked keys are the other layer's.
                self.selected_keys.clear();
            }
            if rpc_res.is_ok()
                && self.preset_drawer.expanded
                && matches!(req.method.as_str(), "save_mesh_preset" | "save_anim_preset")
            {
                let _ = self.preset_drawer.store.refresh_index();
            }

            match rpc_res {
                Ok(result) => {
                    self.status_msg = format!("MCP 실행: {}", req.method);
                    RpcResponse {
                        id: req_id,
                        ok: true,
                        result,
                        error: None,
                    }
                }
                Err(e) => RpcResponse {
                    id: req_id,
                    ok: false,
                    result: serde_json::Value::Null,
                    error: Some(e),
                },
            }
        };
        self.edit_run = None;
        self.track_side_edits();
        resp
    }

    pub(super) fn handle_capture_viewport_rpc(
        &self,
        id: u64,
        params: &serde_json::Value,
        render_state: Option<&egui_wgpu::RenderState>,
    ) -> RpcResponse {
        self.capture_rpc(id,params,render_state,false)
    }
    pub(super) fn capture_rpc(&self,id:u64,params:&serde_json::Value,render_state:Option<&egui_wgpu::RenderState>,inline:bool)->RpcResponse {
        let Some(rs) = render_state else {
            return RpcResponse {
                id,
                ok: false,
                result: serde_json::Value::Null,
                error: Some("wgpu render_state가 없습니다.".to_string()),
            };
        };
        let out_path = params["path"]
            .as_str()
            .map(PathBuf::from)
            .unwrap_or_else(|| std::env::temp_dir().join("animstudio_capture.png"));
        let fail = |error| RpcResponse { id, ok: false, result: serde_json::Value::Null, error: Some(error) };
        let clip = match anim_core::overlay::capture_clip(params, self.active_stack, &self.stacks) {
            Ok(clip) => clip,
            Err(e) => return fail(e),
        };
        let stack = clip.and_then(|i| self.stacks.get(i));
        let gif = out_path.extension().is_some_and(|e| e.eq_ignore_ascii_case("gif"));
        let times = match anim_core::overlay::capture_times(params, gif, stack, self.play_time) {
            Ok(times) => times,
            Err(e) => return fail(e),
        };
        let w = params["width"].as_u64().unwrap_or(1280).clamp(64, 4096) as u32;
        let h = params["height"].as_u64().unwrap_or(720).clamp(64, 4096) as u32;

        let mut temp_renderer = ViewportRenderer::new(&rs.device, &rs.queue, w, h);
        if let Some(model) = &self.model {
            temp_renderer.upload_model(&rs.device, &rs.queue, model);
        }
        temp_renderer.upload_props(&rs.device, &rs.queue, &self.attached_props);
        let mut opts = RenderOptions {
            show_mesh: self.render_opts.show_mesh,
            show_bones: params["bones"].as_bool().unwrap_or(self.render_opts.show_bones),
            show_grid: self.render_opts.show_grid,
            silhouette: params["silhouette"].as_bool().unwrap_or(self.render_opts.silhouette),
            selected_bone: self.render_opts.selected_bone,
            selected_bones: self.render_opts.selected_bones.clone(),
            all_bones_selected: self.render_opts.all_bones_selected,
            // What the viewport shows: weapon, weight colours, onion skins and trail.
            ghost_poses: self.render_opts.ghost_poses.clone(),
            ghost_meshes: self.render_opts.ghost_meshes.clone(),
            ghost_props: self.render_opts.ghost_props.clone(),
            ghost_bone_filter: self.render_opts.ghost_bone_filter.clone(),
            motion_trail: self.render_opts.motion_trail.clone(),
            overlay_lines: Vec::new(),
            prop_skins: Vec::new(),
            weight_bone: self.render_opts.weight_bone,
            shading_mode: self.render_opts.shading_mode,
            show_floor_shadow: self.render_opts.show_floor_shadow,
            show_wireframe: self.render_opts.show_wireframe,
            use_dqs: self.render_opts.use_dqs,
            floor_y: self.floor_y,
            // The AI checks fingers and twist bones in the picture, so a capture draws every bone.
            visible_bones: None,
        };
        let mut legend = Vec::new();
        if !params["clip"].is_null() {
            // Faint poses and trails from the open clip do not belong to the requested take.
            opts.ghost_poses.clear();
            opts.ghost_meshes.clear();
            opts.ghost_props.clear();
            opts.motion_trail.clear();
        }
        if let (Some(m), Some(st)) = (&self.model, stack) {
            match anim_core::capture_overlay(&m.skeleton, st, self.held_weapon(), params) {
                Ok(overlay) => {
                    crate::renderer::apply_capture_overlay(&mut opts, &overlay, &m.skeleton, Some(st), &self.attached_props, clip);
                    legend = overlay.legend;
                }
                Err(e) => return RpcResponse { id, ok: false, result: serde_json::Value::Null, error: Some(e) },
            }
        }
        let aspect = (w as f32) / (h as f32).max(1.0);
        let wanted = &params["focus"];
        let focus = self.model.as_ref().and_then(|m| match wanted.as_str() {
            Some(name) => m.skeleton.find_bone_by_name(name),
            None => wanted.as_u64().map(|i| i as usize).filter(|&i| i < m.skeleton.bones.len()),
        });
        if focus.is_none() && !wanted.is_null() {
            return RpcResponse { id, ok: false, result: serde_json::Value::Null, error: Some(format!("본을 찾을 수 없습니다: {wanted}")) };
        }
        let focus_radius = params["focus_radius"].as_f64().unwrap_or(0.3) as f32;
        let frames = times.iter().map(|&t| {
            // Only a plain shot of the open clip uses the unkeyed working pose.
            let (world_mats, skin_mats, pose) = match (&self.model, stack) {
                (Some(m), Some(st)) if gif || !params["clip"].is_null() || params["times"].is_array() => {
                    let pose = st.evaluate(&m.skeleton, t);
                    (
                        m.skeleton.compute_world_matrices(&pose),
                        m.skeleton.compute_skin_matrices(&pose),
                        pose,
                    )
                }
                _ => {
                    let (wm, sm) = self.current_pose_matrices();
                    (wm, sm, self.working_pose.clone())
                }
            };
            let mut cam = self.camera.clone();
            let view_y = params["view"].as_str().and_then(|v| {
                let m = self.model.as_ref()?;
                let first = stack.filter(|_| params["fixed_view"] == true).map(|st| st.evaluate(&m.skeleton, 0.0));
                let pose = first.as_ref().unwrap_or(&pose);
                (pose.len() == m.skeleton.bones.len())
                    .then(|| view_yaw(v, character_forward(&m.skeleton, pose)))
                    .flatten()
            });
            if let Some(y) = view_y.or(params["yaw"].as_f64().map(|y| y as f32)) {
                cam.yaw = y;
            }
            let top = (params["view"] == "top").then_some(anim_core::TOP_PITCH);
            if let Some(p) = params["pitch"].as_f64().map(|p| p as f32).or(top) {
                cam.pitch = p;
            }
            if let Some(m) = focus.and_then(|b| world_mats.get(b)) {
                cam.look_closely(m.w_axis.truncate(), focus_radius);
            }
            opts.prop_skins = prop_skins(&world_mats, &self.attached_props, clip, t);
            if let Some(m) = &self.model {
                temp_renderer.show_morphs(&rs.queue, m, stack, t);
            }
            temp_renderer.render(
                &rs.device,
                &rs.queue,
                cam.view_proj(aspect),
                cam.eye(),
                self.model.as_ref(),
                &world_mats,
                &skin_mats,
                &opts,
            );
            temp_renderer.readback_rgba(&rs.device, &rs.queue)
        });
        if gif {
            if let Err(e) = crate::playblast::write_capture_gif(&out_path, frames, w as u16, h as u16, &times) {
                return fail(e);
            }
            return RpcResponse {
                id, ok: true, error: None,
                result: serde_json::json!({ "path": out_path.display().to_string(), "frames": times.len(), "from": times.first(), "to": times.last() }),
            };
        }
        let frames: Vec<_> = frames.collect();
        let cols = sheet_cols(frames.len());
        let rows = (frames.len() as u32).div_ceil(cols);
        let rgba = contact_sheet(&frames, w, h, cols);
        let (w, h) = (w * cols, h * rows);
        if inline {
            use base64::Engine;
            use image::ImageEncoder;
            let mut png=Vec::new();
            if let Err(e)=image::codecs::png::PngEncoder::new(&mut png).write_image(&rgba,w,h,image::ExtendedColorType::Rgba8){
                return fail(e.to_string());
            }
            if png.len()>2*1024*1024{return fail("PNG가 2MB를 넘습니다. 크기나 장수를 줄이세요.".into())}
            return RpcResponse{id,ok:true,error:None,result:serde_json::json!({"png_base64":base64::engine::general_purpose::STANDARD.encode(png),"times":times,"columns":cols,"legend":legend})}
        }
        if let Some(parent) = out_path.parent() {
            if !parent.as_os_str().is_empty() {
                let _ = std::fs::create_dir_all(parent);
            }
        }
        match image::RgbaImage::from_raw(w, h, rgba)
            .ok_or_else(|| "이미지 버퍼 크기 불일치".to_string())
            .and_then(|img| img.save(&out_path).map_err(|e| e.to_string()))
        {
            Ok(()) => RpcResponse {
                id,
                ok: true,
                result: serde_json::json!({ "path": out_path.display().to_string(), "times": times, "columns": cols, "legend": legend }),
                error: None,
            },
            Err(e) => RpcResponse {
                id,
                ok: false,
                result: serde_json::Value::Null,
                error: Some(e),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::tests::{regression_app, TEST_DEVICE};
    use serde_json::json;

    #[test]
    fn reading_another_clip_and_room_preserves_playback_and_selection() {
        let _device = TEST_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
        let mut app = regression_app();
        app.stacks.push(LayerStack::from_base(Clip::new_empty("second", 1.0, 30.0)));
        let mut req = RpcRequest {
            patience_ms: None,
            id: 41, scene: None, method: "create_room".into(),
            params: json!({"name":"preview","clone_from":"main"}),
        };
        assert!(app.route_rpc(&req, None).ok);
        app.playing = true;
        app.play_time = 0.375;
        app.selected_keys = vec![(0, 0.25)];
        let original = app.stacks.clone();
        let revision = app.history.revision();
        req.method = "list_markers".into();
        req.params = json!({"clip":1});
        for scene in [None, Some("preview".into())] {
            req.scene = scene;
            let reply = app.route_rpc(&req, None);
            assert!(reply.ok, "{:?}", reply.error);
            assert_eq!(reply.id, 41);
            assert!(app.playing);
            assert_eq!(app.play_time, 0.375);
            assert_eq!(app.selected_keys, [(0, 0.25)]);
            assert_eq!(app.active_stack, Some(0));
            assert_eq!(app.stacks, original);
            assert_eq!(app.history.revision(), revision);
        }
        let failed = app.handle_capture_viewport_rpc(42, &json!({}), None);
        assert!(!failed.ok);
        assert_eq!(failed.id, 42);
        assert!(app.playing);
    }
}
