//! Render the pose, then process the overlays, controls, selection and camera in that order.
use super::*;
use super::viewport_math::{self as math, Projection};

struct ViewportFrame {
    world_mats: Vec<Mat4>,
    skin_mats: Vec<Mat4>,
    projection: Projection,
    response: egui::Response,
    painter: egui::Painter,
    owns_pointer: bool,
}

/// Controls have first refusal on a press, but an unmoved ring click may select a bone.
struct ControlHit {
    gizmo_busy: bool,
    ring_click: bool,
    rig_mode: bool,
    prop_hit: Option<(usize, Option<usize>)>,
}

impl AnimApp {
    pub(super) fn draw_viewport_panel(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        frame: &mut eframe::Frame,
    ) {
        if let (Some(render_state), Some(tex_id)) = (
            frame.wgpu_render_state(), self.window.as_ref().map(|w| w.tex_id),
        ) {
            let scene = self.render_viewport(ui, ctx, render_state, tex_id);
            let busy = self.viewport_overlays(ui, ctx, render_state, &scene);
            let hit = self.viewport_controls(ctx, &scene, busy);
            self.viewport_selection(ctx, &scene, hit);
        }
    }

    fn render_viewport(
        &mut self, ui: &mut egui::Ui, ctx: &egui::Context,
        render_state: &egui_wgpu::RenderState, tex_id: egui::TextureId,
    ) -> ViewportFrame {
        let avail = ui.available_size();
        let ppp = ctx.pixels_per_point();
        let px_w = ((avail.x * ppp).round() as u32).max(1);
        let px_h = ((avail.y * ppp).round() as u32).max(1);

        if self.window.as_mut().unwrap().renderer.resize(&render_state.device, px_w, px_h) {
            render_state
                .renderer
                .write()
                .update_egui_texture_from_wgpu_texture(
                    &render_state.device,
                    self.window.as_mut().unwrap().renderer.color_view(),
                    egui_wgpu::wgpu::FilterMode::Linear,
                    tex_id,
                );
        }

        // Joints are rest positions, so they are placed on the rest shape.
        let (world_mats, skin_mats) = match (&self.rig_ui.draft, &self.model) {
            (Some(_), Some(m)) => {
                let rest = m.skeleton.rest_pose();
                (
                    m.skeleton.compute_world_matrices(&rest),
                    m.skeleton.compute_skin_matrices(&rest),
                )
            }
            (_, Some(m)) if self.stage_preview.is_some() => {
                let pose = self.stage_preview.as_ref().unwrap();
                (m.skeleton.compute_world_matrices(pose), m.skeleton.compute_skin_matrices(pose))
            }
            _ => self.current_pose_matrices(),
        };
        if std::mem::take(&mut self.model_upload) {
            if let Some(m) = &self.model {
                self.window.as_mut().unwrap().renderer.upload_model(&render_state.device, &render_state.queue, m);
            } else {
                self.window.as_mut().unwrap().renderer.clear_model();
            }
        }
        if std::mem::take(&mut self.props_upload) {
            self.window.as_mut().unwrap().renderer.upload_props(&render_state.device, &render_state.queue, &self.attached_props);
        }
        if self.rig_ui.needs_upload {
            if let Some(m) = &self.model {
                self.window.as_mut().unwrap().renderer.update_vertices(&render_state.queue, m);
            }
            self.rig_ui.needs_upload = false;
        }
        self.render_opts.weight_bone = if self.rig_ui.paint && self.rig_ui.draft.is_none() {
            self.render_opts.selected_bone
        } else {
            None
        };
        self.prepare_ghosts_and_trails();
        self.apply_review_overlay();
        if !self.terrain_blocks.is_empty() {
            let col = [0.35, 0.85, 0.72, 0.85];
            for blk in &self.terrain_blocks {
                for (a, b) in blk.wireframe_edges() {
                    self.render_opts.overlay_lines.push(crate::renderer::LineVertex {
                        position: a.to_array(),
                        color: col,
                    });
                    self.render_opts.overlay_lines.push(crate::renderer::LineVertex {
                        position: b.to_array(),
                        color: col,
                    });
                }
            }
        }
        self.render_opts.floor_y = self.floor_y;
        self.render_opts.visible_bones = self.visible_bones_for_viewport();
        self.render_opts.prop_skins = prop_skins(&world_mats, &self.attached_props, self.active_stack, self.play_time);
        let aspect = (px_w as f32) / (px_h as f32).max(1.0);
        let view_proj = self.camera.view_proj(aspect);

        if let Some(model) = &self.model {
            let stack = self.active_stack.and_then(|i| self.stacks.get(i));
            self.window.as_mut().unwrap().renderer.show_morphs(&render_state.queue, model, stack, self.play_time);
        }

        self.window.as_mut().unwrap().renderer.render(
            &render_state.device,
            &render_state.queue,
            view_proj,
            self.camera.eye(),
            self.model.as_ref(),
            &world_mats,
            &skin_mats,
            &self.render_opts,
        );

        let response = ui.add(
            egui::Image::from_texture(egui::load::SizedTexture::new(tex_id, avail))
                .sense(egui::Sense::click_and_drag()),
        );
        let rect = response.rect;
        self.last_viewport_rect = Some(rect);
        let vp_painter = ui.painter_at(rect);
        let owns_pointer = (response.hovered() || response.is_pointer_button_down_on())
            && ctx.pointer_interact_pos().is_some_and(|p| rect.contains(p) && ctx.layer_id_at(p) == Some(response.layer_id));
        let projection = Projection {
            origin: Vec2::new(rect.min.x, rect.min.y),
            size: Vec2::new(rect.width(), rect.height()),
            view_proj,
        };
        ViewportFrame { world_mats, skin_mats, projection, response, painter: vp_painter, owns_pointer }
    }

    fn prepare_ghosts_and_trails(&mut self) {
        let mut ghosts = Vec::new();
        let mut ghost_meshes = Vec::new();
        let mut ghost_props = Vec::new();
        let mut ghost_bone_filter = None;
        let mut trail = Vec::new();
        if let (Some(model), Some(st)) =
            (&self.model, self.active_stack.and_then(|i| self.stacks.get(i)))
        {
            if self.show_ghosts {
                let gs = &self.ghost_settings;
                if gs.selected_subtree_only && !self.all_bones_selected && !self.render_opts.selected_bones.is_empty() {
                    let filter = self.collect_selected_subtrees(&model.skeleton);
                    if !filter.is_empty() {
                        ghost_bone_filter = Some(filter);
                    }
                }
                let (before_times, after_times) = math::ghost_times(
                    gs, st, self.play_time, &self.attached_props, self.active_stack,
                );

                let mut push_ghost = |t: f64, idx: usize, total: usize, rgb: [f32; 3]| {
                    let falloff = 1.0 - (idx as f32 / (total as f32 + 1.0));
                    let alpha = (gs.opacity * falloff).clamp(0.06, 0.9);
                    let col = [rgb[0], rgb[1], rgb[2], alpha];
                    let mut p = st.evaluate(&model.skeleton, t);
                    if self.preview_floor() {
                        let hulls =
                            (!self.bone_hulls.is_empty()).then_some(self.bone_hulls.as_slice());
                        p = enforce_floor_collision(
                            &model.skeleton,
                            &p,
                            hulls,
                            self.floor_y,
                            self.floor_limb_slide,
                            false,
                        );
                    }
                    let need_world = gs.show_bones || (gs.show_mesh && !self.attached_props.is_empty());
                    let world_m = need_world.then(|| model.skeleton.compute_world_matrices(&p));
                    if gs.show_bones {
                        if let Some(wm) = world_m.clone() {
                            ghosts.push((wm, col));
                        }
                    }
                    if gs.show_mesh {
                        ghost_meshes.push((model.skeleton.compute_skin_matrices(&p), col));
                        if let Some(wm) = &world_m {
                            if !self.attached_props.is_empty() {
                                ghost_props.push((
                                    prop_skins(wm, &self.attached_props, self.active_stack, t),
                                    col,
                                ));
                            }
                        }
                    }
                };

                for (i, &t) in before_times.iter().enumerate() {
                    push_ghost(t, i, before_times.len().max(1), gs.before_color);
                }
                for (i, &t) in after_times.iter().enumerate() {
                    push_ghost(t, i, after_times.len().max(1), gs.after_color);
                }
            }
            if self.show_trail {
                let trail_bones = math::trail_targets(
                    &self.render_opts.selected_bones, self.render_opts.selected_bone,
                );
                if !trail_bones.is_empty() {
                    trail = trail_bones
                        .iter()
                        .map(|&bi| {
                            sample_bone_motion_arc(st, &model.skeleton, bi, 180)
                                .into_iter()
                                .map(|s| s.world_pos)
                                .collect()
                        })
                        .collect();
                }
            }
        }
        self.render_opts.ghost_poses = ghosts;
        self.render_opts.ghost_meshes = ghost_meshes;
        self.render_opts.ghost_props = ghost_props;
        self.render_opts.ghost_bone_filter = ghost_bone_filter;
        self.render_opts.motion_trail = trail;
    }

    fn viewport_overlays(
        &mut self, ui: &mut egui::Ui, ctx: &egui::Context,
        render_state: &egui_wgpu::RenderState, scene: &ViewportFrame,
    ) -> bool {
        let world_mats = &scene.world_mats;
        let skin_mats = &scene.skin_mats;
        let vp_painter = &scene.painter;
        let rect = scene.response.rect;
        let owns_pointer = scene.owns_pointer;
        let Projection { origin: rmin, size: rsize, view_proj } = scene.projection;

        // 3D Physics Collider wireframe overlay
        let mut capsule_busy = false;
        if self.physics_ui.show_colliders {
            if let Some(model) = &self.model {
                let sel_bones = self.effective_selected_bones();
                draw_colliders_3d_overlay(
                    vp_painter,
                    &model.skeleton,
                    world_mats,
                    &self.physics_ui.colliders,
                    &sel_bones,
                    view_proj,
                    rect,
                );
                let rigging = self.rig_ui.draft.is_some() || self.rig_ui.paint;
                if !rigging && !self.gizmo.is_dragging() && !ctx.input(|i| i.modifiers.alt) {
                    let eye = self.camera.eye();
                    capsule_busy =
                        collider_handles(ui, &mut self.physics_ui, world_mats, &sel_bones, view_proj, eye, rect);
                }
            }
        }

        // CoM & support points overlay
        if self.show_com {
            if let Some(model) = &self.model {
                let com = compute_com_and_support(&model.skeleton, world_mats);
                if let (Some((cw, _)), Some((cg, _))) = (
                    project_point(com.com_world, view_proj, rmin, rsize),
                    project_point(com.com_ground, view_proj, rmin, rsize),
                ) {
                    let cw_p = egui::pos2(cw.x, cw.y);
                    let cg_p = egui::pos2(cg.x, cg.y);
                    let col = if com.is_balanced {
                        egui::Color32::from_rgb(80, 220, 120)
                    } else {
                        egui::Color32::from_rgb(240, 75, 75)
                    };
                    vp_painter.line_segment([cw_p, cg_p], egui::Stroke::new(1.5, col));
                    vp_painter.circle_filled(cg_p, 6.0, col);
                    vp_painter.circle_stroke(cg_p, 6.5, egui::Stroke::new(1.2, egui::Color32::WHITE));
                }
                for &sp in &com.support_points {
                    if let Some((ps, _)) = project_point(sp, view_proj, rmin, rsize) {
                        vp_painter.circle_filled(
                            egui::pos2(ps.x, ps.y),
                            3.5,
                            egui::Color32::from_rgba_unmultiplied(120, 200, 255, 190),
                        );
                    }
                }
            }
        }

        // Editable 3D Motion Arc: frame spacing dots (speed heat) + draggable keyframe diamonds
        let mut arc_busy = self.arc_drag_key.is_some();
        if let Some((bone, ..)) = self.arc_drag_key {
            if !self.show_trail || self.render_opts.selected_bone != Some(bone)
                || self.rig_ui.draft.is_some() || self.rig_ui.paint || ctx.input(|i| i.key_pressed(egui::Key::Escape) || i.pointer.secondary_pressed()) {
                self.finish_arc(true);
            } else if !ctx.input(|i| i.pointer.primary_down()) {
                self.finish_arc(false);
            }
        }
        if self.show_trail && self.rig_ui.draft.is_none() && !self.rig_ui.paint {
            if let (Some(bi), Some(skel), Some(st)) = (
                self.render_opts.selected_bone,
                self.model.as_ref().map(|m| m.skeleton.clone()),
                self.current_stack().cloned(),
            ) {
                let samples = sample_bone_motion_arc(&st, &skel, bi, 180);
                let max_spd = samples.iter().map(|s| s.speed).fold(0.5_f32, f32::max);
                let pointer = ctx.input(|i| i.pointer.hover_pos());
                let primary_pressed = ctx.input(|i| i.pointer.primary_pressed());
                let primary_down = ctx.input(|i| i.pointer.primary_down());
                let alt_down = ctx.input(|i| i.modifiers.alt);

                let mut hovered_arc_key = None;
                let mut closest = 9.0;
                for s in &samples {
                    let Some((sp, _)) = project_point(s.world_pos, view_proj, rmin, rsize) else {
                        continue;
                    };
                    let p2 = egui::pos2(sp.x, sp.y);
                    if s.is_keyframe {
                        let d = pointer.map_or(999.0, |mp| mp.distance(p2));
                        if d <= closest && !self.stage_tools.grease_enabled && owns_pointer && !self.gizmo.is_dragging() && !capsule_busy && !alt_down {
                            closest = d;
                            hovered_arc_key = Some((s.time, s.world_pos, p2));
                        }
                        let is_active = self.arc_drag_key.is_some_and(|(db, dt, ..)| db == bi && (dt - s.time).abs() <= KEY_EPS);
                        let r = if is_active || d <= 9.0 { 5.5 } else { 4.2 };
                        let pts = vec![
                            egui::pos2(p2.x, p2.y - r),
                            egui::pos2(p2.x + r, p2.y),
                            egui::pos2(p2.x, p2.y + r),
                            egui::pos2(p2.x - r, p2.y),
                        ];
                        vp_painter.add(egui::Shape::convex_polygon(
                            pts,
                            if is_active {
                                egui::Color32::WHITE
                            } else {
                                egui::Color32::from_rgb(255, 200, 50)
                            },
                            egui::Stroke::new(1.0, egui::Color32::BLACK),
                        ));
                    } else {
                        // Speed-colored spacing tick (blue=slow -> yellow -> red=fast)
                        let u = (s.speed / max_spd).clamp(0.0, 1.0);
                        let col = egui::Color32::from_rgba_unmultiplied(
                            (60.0 + 195.0 * u) as u8,
                            (160.0 + 70.0 * (1.0 - (u - 0.5).abs() * 2.0)) as u8,
                            (240.0 * (1.0 - u)) as u8,
                            200,
                        );
                        vp_painter.circle_filled(p2, 2.2, col);
                    }
                }

                if self.arc_drag_key.is_none() && primary_pressed {
                    if let (Some((kt, wp, center)), Some(press)) = (hovered_arc_key, pointer) {
                        self.arc_drag_key = Some((bi, kt, wp, press, center - press));
                        arc_busy = true;
                    }
                }

                if let (Some((db, kt, plane_pt, press, offset)), Some(mp)) = (self.arc_drag_key, pointer) {
                    if primary_down && (self.arc_base.is_some() || mp.distance(press) >= 4.) {
                        let mp = mp + offset;
                        let normal = (plane_pt - self.camera.eye()).normalize_or(Vec3::NEG_Z);
                        if let Some((ro, rd)) = screen_ray(Vec2::new(mp.x, mp.y), rmin, rsize, view_proj) {
                            let denom = rd.dot(normal);
                            let hit = (plane_pt - ro).dot(normal) / denom;
                            if denom.abs() > 1e-5 && hit > 0. {
                                if self.arc_base.is_none() {
                                    self.stop_playing();
                                    self.arc_base = Some((st, self.working_pose.clone(), self.play_time));
                                }
                                let mut stack = self.arc_base.as_ref().unwrap().0.clone();
                                let base = stack.evaluate(&skel, kt);
                                let world = skel.compute_world_matrices(&base);
                                let mut cfg = self.kinematics.clone();
                                cfg.grip_bone = self.held_weapon().map(|w| w.0);
                                cfg.set_all(KinematicMode::Ik);
                                let next = solve_viewport_translate_drag(
                                    &skel,
                                    &base,
                                    &world,
                                    &[db],
                                    db,
                                    ro + rd * hit - plane_pt,
                                    &cfg,
                                    None,
                                );
                                let mut next = self.with_symmetry(&skel, &base, next, &[db], db);
                                if cfg.apply_limits {
                                    anim_core::anatomy::clamp_edit(&skel, &base, &mut next, self.held_weapon().map(|w| w.0));
                                }
                                for (cb, (&old, &new)) in base.iter().zip(&next).enumerate() {
                                    if !old.same_pose(new) {
                                        if self.prefs.fence_additive_to_range
                                            && self.use_work_range
                                            && self.work_end > self.work_start + KEY_EPS
                                        {
                                            stack.fence_additive_key(cb, kt, self.work_start, self.work_end, KEY_EPS);
                                        }
                                        stack.set_bone_pose_at(&skel, kt, cb, new, KEY_EPS);
                                    }
                                }
                                if let Some(slot) = self.current_stack_mut() {
                                    *slot = stack;
                                }
                                self.play_time = kt;
                                self.sync_working_pose();
                            }
                        }
                    }
                }
            }
        }

        // Live 3D Constraint Handles (IK Targets, Pole Vectors, Aim Targets)
        let mut constraint_busy = self.constraints_ui.is_dragging();
        if !ctx.input(|i| i.pointer.primary_down()) || self.rig_ui.draft.is_some() || self.rig_ui.paint
            || self.current_stack().is_none_or(|s| s.constraints.is_empty()) {
            self.constraints_ui.cancel_drag();
        }
        if self.rig_ui.draft.is_none() && !self.rig_ui.paint {
            if let Some(si) = self.active_stack.filter(|&i| i < self.stacks.len()) {
                if !self.stacks[si].constraints.is_empty() {
                    let allow = owns_pointer && !self.stage_tools.grease_enabled && !self.gizmo.is_dragging()
                        && !capsule_busy
                        && !arc_busy
                        && !ctx.input(|i| i.modifiers.alt);
                    let mut st_copy = self.stacks[si].clone();
                    let (busy, edited) = self.constraints_ui.draw_and_interact_3d(
                        ctx,
                        vp_painter,
                        &mut st_copy,
                        self.stopped_time(),
                        view_proj,
                        self.camera.eye(),
                        rect,
                        allow,
                    );
                    if edited {
                        self.stop_playing();
                        self.record_run("constraint_3d", "3D 목표 손잡이 이동");
                        self.stacks[si] = st_copy;
                        self.sync_working_pose();
                    }
                    constraint_busy |= busy;
                }
            }
        }

        let cur_f = (self.play_time * self.current_stack().map(|s| s.fps()).unwrap_or(60.0) as f64).round() as i64;
        let grease_busy = self.stage_tools.draw_grease_pencil(ctx, vp_painter, rect, cur_f, owns_pointer && !arc_busy && !constraint_busy && !capsule_busy);
        self.stage_tools.draw_reference_overlay(ctx, rect);
        self.stage_tools.draw_game_cam_pip(
            ctx,
            render_state,
            rect,
            self.model.as_ref(),
            &self.mesh_identity,
            &self.attached_props,
            self.active_stack.and_then(|i| self.stacks.get(i)),
            world_mats,
            skin_mats,
            &self.render_opts,
            &self.camera,
            self.play_time,
        );
        capsule_busy || arc_busy || constraint_busy || grease_busy
    }

    fn viewport_controls(
        &mut self, ctx: &egui::Context, scene: &ViewportFrame, mut gizmo_busy: bool,
    ) -> ControlHit {
        let world_mats = &scene.world_mats;
        let view_proj = scene.projection.view_proj;
        let rect = scene.response.rect;
        let vp_painter = &scene.painter;
        let owns_pointer = scene.owns_pointer;

        // Draw control points + interactive 3D gizmo
        let effective_bone = self.effective_gizmo_bone();
        let vp_marquee_rect = match (self.vp_box_select_start, self.vp_box_select_cur) {
            (Some(a), Some(b)) => Some(egui::Rect::from_two_pos(a, b)),
            _ => None,
        };
        // A ring was pressed and let go without moving: a click on the joint under it, if there is one.
        let mut ring_click = false;
        // Placing joints or painting weights owns the left mouse button.
        let rig_mode = self.rig_ui.draft.is_some() || self.rig_ui.paint;
        let mut prop_hit = None;
        if self.prop_target.is_some() && !rig_mode && self.show_controls {
            if let Some(model) = &self.model {
                draw_control_points(
                    vp_painter, &model.skeleton, world_mats, view_proj, rect, None, &[], false,
                    vp_marquee_rect, self.render_opts.visible_bones.as_deref().unwrap_or(&[]),
                    &self.main_joint_overrides,
                );
            }
            let can_start = !gizmo_busy && owns_pointer && !ctx.input(|i| i.modifiers.alt);
            let (busy, click, hit) = self.prop_viewport(ctx, vp_painter, rect, view_proj, world_mats, can_start);
            gizmo_busy |= busy;
            ring_click = click;
            prop_hit = hit;
        } else if self.show_controls && !rig_mode {
            if let Some(model) = &self.model {
                let skel_clone = model.skeleton.clone();
                draw_control_points(
                    vp_painter,
                    &skel_clone,
                    world_mats,
                    view_proj,
                    rect,
                    effective_bone,
                    &self.render_opts.selected_bones,
                    self.all_bones_selected,
                    vp_marquee_rect,
                    self.render_opts.visible_bones.as_deref().unwrap_or(&[]),
                    &self.main_joint_overrides,
                );

                self.kinematics.grip_bone = self.held_weapon().map(|w| w.0);
                if !self.kinematics.pinned.is_empty() {
                    let pinned: Vec<usize> = self.kinematics.pinned.iter().copied().collect();
                    draw_pinned_bone_markers(vp_painter, world_mats, view_proj, rect, &pinned);
                }

                let selected = effective_bone.filter(|_| self.gizmo.is_dragging() || (!gizmo_busy && (owns_pointer || !ctx.input(|i| i.pointer.primary_pressed()))));
                // Commit only when the pending press crosses the threshold. Snap and sample
                // the source pose before the gizmo computes its first delta.
                let gizmo_world = if self.gizmo.starts_drag(ctx, selected) {
                    let was_playing = self.playing;
                    let had_preview = self.motion_quality_ui.has_preview();
                    if had_preview {
                        self.motion_quality_ui.clear_preview();
                        self.sync_working_pose();
                    }
                    self.stop_playing();
                    self.ensure_active_stack();
                    self.gizmo_drag_snapshot = self.current_stack().cloned();
                    self.ik_drag_start_pose = Some(self.working_pose.clone());
                    self.mute_drag();
                    let base = math::gizmo_origin(
                        &skel_clone, &self.working_pose, world_mats,
                        was_playing || had_preview || self.simple.muted.is_some(),
                    );
                    self.gizmo_drag_start_world.insert(base).as_slice()
                } else {
                    world_mats.as_slice()
                };
                let outcome = draw_and_interact_gizmo(
                    ctx,
                    vp_painter,
                    &mut self.gizmo,
                    &skel_clone,
                    &self.working_pose,
                    gizmo_world,
                    view_proj,
                    self.camera.eye(),
                    self.camera.target,
                    rect,
                    selected,
                );
                ring_click = matches!(outcome, GizmoOutcome::DragEnded { changed: false })
                    && ctx.input(|i| i.pointer.primary_released());
                gizmo_busy |= self.gizmo.is_dragging() || (!matches!(outcome, GizmoOutcome::Idle) && !ring_click);

                match outcome {
                    GizmoOutcome::Idle => {}
                    GizmoOutcome::DragStarted => {
                        self.gizmo.limit_hit = false;
                    }
                    GizmoOutcome::Dragging {
                        bone_index,
                        new_local,
                        delta,
                    } => {
                        let mut targets = self.gizmo_target_bones();
                        let base_pose = self
                            .ik_drag_start_pose
                            .clone()
                            .unwrap_or_else(|| self.working_pose.clone());
                        let base_world = self
                            .gizmo_drag_start_world
                            .clone()
                            .unwrap_or_else(|| world_mats.clone());
                        if self.gizmo.mode == GizmoMode::Translate {
                            let delta_w = match delta {
                                GizmoDragDelta::Translate { delta_world } => delta_world,
                                _ => Vec3::ZERO,
                            };
                            let solved = solve_viewport_translate_drag(
                                &skel_clone,
                                &base_pose,
                                &base_world,
                                &targets,
                                bone_index,
                                delta_w,
                                &self.kinematics,
                                self.floor_collision_enabled.then_some(self.floor_y),
                            );
                            let mut solved = self.with_symmetry(&skel_clone, &base_pose, solved, &targets, bone_index);
                            self.gizmo.limit_hit = self.hold_joint_limits(&skel_clone, &mut solved);
                            self.apply_pose_diff_to_working_and_key(&skel_clone, &solved);
                            self.apply_floor_to_working_pose(Some(bone_index));
                        } else {
                            let world_scale = matches!(delta, GizmoDragDelta::Scale { world_axis: Some(_), .. });
                            if world_scale {
                                self.world_scale_targets(&skel_clone, &mut targets);
                            }
                            let mut next_pose = apply_gizmo_delta_to_pose(
                                &skel_clone,
                                &base_pose,
                                &base_world,
                                &targets,
                                bone_index,
                                new_local,
                                delta,
                            );
                            next_pose =
                                apply_pinned_limbs_ik(&skel_clone, &base_pose, &next_pose, &self.kinematics);
                            if !world_scale {
                                next_pose = self.with_symmetry(&skel_clone, &base_pose, next_pose, &targets, bone_index);
                            }
                            self.gizmo.limit_hit = self.hold_joint_limits(&skel_clone, &mut next_pose);
                            self.apply_pose_diff_to_working_and_key(&skel_clone, &next_pose);
                            self.apply_floor_to_working_pose(Some(bone_index));
                        }
                    }
                    GizmoOutcome::DragEnded { changed } => {
                        self.gizmo.limit_hit = false;
                        self.ik_drag_start_pose = None;
                        self.gizmo_drag_start_world = None;
                        if changed {
                            if let Some(snap) = self.gizmo_drag_snapshot.take() {
                                self.record_clip("포즈 편집", snap);
                            }
                        } else {
                            self.gizmo_drag_snapshot = None;
                        }
                    }
                    GizmoOutcome::DragCancelled { bone_index, restore_local } => {
                        self.gizmo.limit_hit = false;
                        self.gizmo_drag_start_world = None;
                        self.gizmo_cancelled_frame = true;
                        self.rmb_cancel = true;
                        self.restore_gizmo(bone_index,restore_local);
                        self.status_msg = "기즈모 조작 취소됨".to_string();
                    }
                }
            }
        }
        ControlHit { gizmo_busy, ring_click, rig_mode, prop_hit }
    }

    fn viewport_selection(&mut self, ctx: &egui::Context, scene: &ViewportFrame, hit: ControlHit) {
        let ControlHit { gizmo_busy, ring_click, rig_mode, prop_hit } = hit;
        let response = &scene.response;
        let rect = response.rect;
        let vp_painter = &scene.painter;
        let projection = scene.projection;
        let pick = |pos: egui::Pos2, visible: Option<&[bool]>| {
            projection.pick(Vec2::new(pos.x, pos.y), &scene.world_mats, visible)
        };

        // Viewport Marquee Box-Drag Multi-Selection & Left-Click Bone Picking
        let (shift, ctrl, alt) = ctx.input(|i| {
            (
                i.modifiers.shift,
                i.modifiers.ctrl || i.modifiers.command,
                i.modifiers.alt,
            )
        });
        let mut vp_box_finished_this_frame = false;
        if gizmo_busy || self.gizmo.is_dragging() || alt || rig_mode {
            self.vp_box_select_start = None;
            self.vp_box_select_cur = None;
        } else {
            if !ring_click && self.vp_box_select_start.is_none()
                && response.drag_started_by(egui::PointerButton::Primary)
            {
                let origin = ctx
                    .input(|i| i.pointer.press_origin())
                    .or_else(|| response.interact_pointer_pos());
                if let Some(p0) = origin {
                    if rect.contains(p0) {
                        let start_clamped = rect.clamp(p0);
                        self.vp_box_select_start = Some(start_clamped);
                        self.vp_box_select_cur = response
                            .interact_pointer_pos()
                            .map(|p| rect.clamp(p))
                            .or(Some(start_clamped));
                    }
                }
            }

            if let Some(p0) = self.vp_box_select_start {
                let cancel_box = ctx.input(|i| {
                    i.key_pressed(egui::Key::Escape) || i.pointer.secondary_pressed()
                });
                let primary_down = ctx.input(|i| i.pointer.primary_down());
                if cancel_box {
                    self.rmb_cancel = true;
                    self.vp_box_select_start = None;
                    self.vp_box_select_cur = None;
                    vp_box_finished_this_frame = true;
                } else if primary_down {
                    if let Some(pos) =
                        ctx.input(|i| i.pointer.interact_pos().or(i.pointer.latest_pos()))
                    {
                        self.vp_box_select_cur = Some(rect.clamp(pos));
                    }
                } else {
                    vp_box_finished_this_frame = true;
                    if let Some(p1) = self.vp_box_select_cur.take() {
                        let sel_r = egui::Rect::from_two_pos(p0, p1);
                        if sel_r.width() > 3.0 || sel_r.height() > 3.0 {
                            let picked = projection.box_pick(
                                Vec2::new(sel_r.min.x, sel_r.min.y),
                                Vec2::new(sel_r.max.x, sel_r.max.y),
                                &scene.world_mats, self.render_opts.visible_bones.as_deref(),
                            );
                            if ctrl {
                                self.remove_bones_from_selection(&picked);
                            } else if shift {
                                self.add_bones_to_selection(&picked, picked.first().copied());
                            } else {
                                self.set_selected_bones(
                                    picked.clone(),
                                    picked.first().copied(),
                                );
                            }
                            let n = self.render_opts.selected_bones.len();
                            self.status_msg = if n == 0 {
                                "본 선택 해제".to_string()
                            } else if n == 1 {
                                let bname = self
                                    .model
                                    .as_ref()
                                    .and_then(|m| {
                                        m.skeleton.bones.get(self.render_opts.selected_bones[0])
                                    })
                                    .map(|b| b.name.clone())
                                    .unwrap_or_else(|| "Bone".to_string());
                                format!("본 선택: {bname}")
                            } else {
                                format!(
                                    "본 {n}개 선택됨 (화면 손잡이로 함께 조작 · Shift 드래그 추가 · Ctrl 드래그 제외)"
                                )
                            };
                        }
                    }
                    self.vp_box_select_start = None;
                }
            }

            if let (Some(p0), Some(p1)) = (self.vp_box_select_start, self.vp_box_select_cur) {
                let sel_r = egui::Rect::from_two_pos(p0, p1);
                vp_painter.rect_filled(
                    sel_r,
                    1.0,
                    egui::Color32::from_rgba_unmultiplied(80, 165, 255, 45),
                );
                vp_painter.rect_stroke(
                    sel_r,
                    1.0,
                    egui::Stroke::new(1.2, egui::Color32::from_rgb(110, 190, 255)),
                    egui::StrokeKind::Inside,
                );
            }
        }

        if !gizmo_busy
            && !self.gizmo.is_dragging()
            && !vp_box_finished_this_frame
            && !alt
            && !rig_mode
            && (ring_click || response.clicked_by(egui::PointerButton::Primary))
        {
            if let Some(pos) = response.interact_pointer_pos()
                .or_else(|| ctx.input(|i| i.pointer.latest_pos()))
                .filter(|p| rect.contains(*p))
            {
                if let Some(target) = prop_hit {
                    self.select_prop(target);
                } else if let Some(picked) =
                    pick(pos, self.render_opts.visible_bones.as_deref())
                {
                    if shift || ctrl {
                        self.toggle_bone_selection(picked);
                        let n = self.render_opts.selected_bones.len();
                        self.status_msg = if n == 0 {
                            "본 선택 해제".to_string()
                        } else {
                            format!("본 {n}개 선택됨")
                        };
                    } else {
                        self.select_single_bone(Some(picked));
                    }
                } else if !shift && !ctrl && !ring_click && (self.has_any_bone_selected() || self.prop_target.is_some()) {
                    self.select_single_bone(None);
                    self.status_msg = "본 선택 해제".to_string();
                }
            }
        }

        // A right-click that is not a drag opens the menu of the bone under the cursor.
        if !rig_mode && !self.rmb_cancel {
            if response.secondary_clicked() {
                let picked = response.interact_pointer_pos().and_then(|pos| {
                    pick(pos, self.render_opts.visible_bones.as_deref())
                });
                if let Some(b) = picked.filter(|b| !self.is_bone_selected(*b)) {
                    self.select_single_bone(Some(b));
                }
            }
            let mut menu_action = None;
            let (main_mark, mut main_pick) = (self.main_joint_mark(), None);
            response.context_menu(|ui| {
                if self.has_any_bone_selected() {
                    menu_action = bone_menu(ui, &self.prefs.shortcuts, main_mark, &mut main_pick);
                    ui.separator();
                    if ui
                        .add(egui::Button::new(t("선택 풀기", "Deselect")).shortcut_text(self.prefs.shortcuts.text(Action::Deselect)))
                        .clicked()
                    {
                        menu_action = Some(Action::Deselect);
                    }
                }
                for (label, tip, action) in [
                    (t("전체 본 고르기", "Select All Bones"), "모델의 모든 본을 한 번에 선택합니다.", Action::SelectAll),
                    (t("전체 본에 키 찍기", "Key All Bones"), "지금 시각에 온몸의 모든 본 자세를 키로 저장합니다.", Action::KeyAll),
                    (t("모델 전체가 보이게", "Frame the Model"), "캐릭터 전체가 화면에 알맞게 들어오도록 카메라를 맞춥니다.", Action::FrameAll),
                ] {
                    if ui
                        .add_enabled(self.model.is_some(), egui::Button::new(label).shortcut_text(self.prefs.shortcuts.text(action)))
                        .on_hover_text(tip)
                        .on_disabled_hover_text(format!("{tip} 먼저 모델을 불러오세요."))
                        .clicked()
                    {
                        menu_action = Some(action);
                    }
                }
            });
            if let Some(action) = menu_action {
                self.run_action(action, ctx);
            }
            if let Some(value) = main_pick {
                self.set_main_joint_choice(value);
            }
        }

        if rig_mode && !self.basic() {
            self.rig_viewport_input(ctx, response, rect, projection.view_proj, vp_painter, &scene.skin_mats);
        }
        self.viewport_camera_input(ctx, scene, shift, ctrl, alt);
    }

    fn viewport_camera_input(
        &mut self, ctx: &egui::Context, scene: &ViewportFrame, shift: bool, ctrl: bool, alt: bool,
    ) {
        let response = &scene.response;
        let Projection { origin: rmin, size: rsize, .. } = scene.projection;
        // Selectable Camera Navigation: BlenderCursorZoom / BlenderClassic / Unreal
        match self.camera_nav_mode {
            CameraNavMode::BlenderCursorZoom | CameraNavMode::BlenderClassic => {
                let cursor_zoom = self.camera_nav_mode == CameraNavMode::BlenderCursorZoom;
                let mmb_drag = response.dragged_by(egui::PointerButton::Middle);
                let alt_lmb_drag = alt && response.dragged_by(egui::PointerButton::Primary);
                if mmb_drag || alt_lmb_drag {
                    let delta = response.drag_delta();
                    if shift {
                        self.zoom_drag_anchor = None;
                        self.camera.pan(delta.x, delta.y);
                    } else if ctrl {
                        let anchor = *self.zoom_drag_anchor.get_or_insert_with(|| {
                            response
                                .interact_pointer_pos()
                                .map(|p| Vec2::new(p.x, p.y))
                                .unwrap_or_else(|| rmin + rsize * 0.5)
                        });
                        if cursor_zoom {
                            self.camera.zoom_at_cursor(-delta.y * 2.0, anchor, rmin, rsize);
                        } else {
                            self.camera.zoom(-delta.y * 2.0);
                        }
                    } else {
                        self.zoom_drag_anchor = None;
                        self.camera.orbit(delta.x, delta.y);
                    }
                } else {
                    self.zoom_drag_anchor = None;
                }

                if response.hovered() {
                    let scroll = ctx.input(|i| i.smooth_scroll_delta.y);
                    if scroll.abs() > 0.01 {
                        if cursor_zoom {
                            let cursor = ctx
                                .input(|i| i.pointer.hover_pos())
                                .map(|p| Vec2::new(p.x, p.y))
                                .unwrap_or_else(|| rmin + rsize * 0.5);
                            self.camera.zoom_at_cursor(scroll * 1.5, cursor, rmin, rsize);
                        } else {
                            self.camera.zoom(scroll * 1.5);
                        }
                    }
                }
            }
            CameraNavMode::Unreal => {
                let rmb_down = response.dragged_by(egui::PointerButton::Secondary)
                    || (response.hovered() && ctx.input(|i| i.pointer.secondary_down()));
                if response.dragged_by(egui::PointerButton::Secondary) {
                    let delta = response.drag_delta();
                    if alt {
                        self.camera.zoom(-delta.y * 2.0 + delta.x * 0.5);
                    } else if shift {
                        self.camera.pan(delta.x, delta.y);
                    } else {
                        self.camera.freelook(delta.x, delta.y);
                    }
                } else if response.dragged_by(egui::PointerButton::Middle) {
                    let delta = response.drag_delta();
                    self.camera.pan(delta.x, delta.y);
                } else if alt && response.dragged_by(egui::PointerButton::Primary) {
                    let delta = response.drag_delta();
                    self.camera.orbit(delta.x, delta.y);
                }

                // Unreal WASD/QE flying while holding RMB (without Alt)
                if rmb_down && !alt && !ctx.egui_wants_keyboard_input() {
                    let (w, s, a, d, e, q) = ctx.input(|i| {
                        (
                            i.key_down(egui::Key::W),
                            i.key_down(egui::Key::S),
                            i.key_down(egui::Key::A),
                            i.key_down(egui::Key::D),
                            i.key_down(egui::Key::E),
                            i.key_down(egui::Key::Q),
                        )
                    });
                    let fwd = (w as i32 - s as i32) as f32;
                    let rgt = (d as i32 - a as i32) as f32;
                    let up = (e as i32 - q as i32) as f32;
                    if fwd != 0.0 || rgt != 0.0 || up != 0.0 {
                        let boost = if shift { 2.5 } else { 1.0 };
                        let step = self.fly_speed * boost * (1.0 / self.fps_smooth.max(20.0));
                        self.camera.fly(fwd * step, rgt * step, up * step);
                        ctx.request_repaint();
                    }
                }

                if response.hovered() {
                    let scroll = ctx.input(|i| i.smooth_scroll_delta.y);
                    if scroll.abs() > 0.01 {
                        if rmb_down && !alt {
                            let factor = (1.0 + scroll * 0.002).clamp(0.7, 1.4);
                            self.fly_speed = (self.fly_speed * factor).clamp(0.3, 20.0);
                            self.status_msg = format!("비행 속도: {:.1} m/s", self.fly_speed);
                        } else {
                            self.camera.zoom(scroll * 1.5);
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{regression_app, TEST_DEVICE};
    use super::*;

    #[test]
    fn sampled_gizmo_origin_and_mirrored_rotation_obey_user_limits() {
        let _device = TEST_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
        let mut app = regression_app();
        let bone = |name: &str, x| anim_core::Bone {
            name: name.into(),
            parent: None,
            inverse_bind: Mat4::IDENTITY,
            rest_local: Transform::new(Vec3::X * x, Quat::IDENTITY, Vec3::ONE),
        };
        let skel = anim_core::Skeleton {
            fbx_frames: false,
            bones: vec![bone("hand_r", -0.3), bone("hand_l", 0.3)],
        };
        let rest = skel.rest_pose();
        app.working_pose = rest.clone();
        app.model.as_mut().unwrap().skeleton = skel.clone();
        let displayed = [Mat4::IDENTITY; 2];
        assert_eq!(
            math::gizmo_origin(&skel, &rest, &displayed, false),
            displayed
        );
        assert_eq!(
            math::gizmo_origin(&skel, &rest, &displayed, true),
            skel.compute_world_matrices(&rest)
        );
        let mut edit = rest.clone();
        edit[0].rotation = Quat::from_rotation_x(0.6);
        app.symmetry = false;
        assert_eq!(app.with_symmetry(&skel, &rest, edit.clone(), &[0], 0), edit);
        app.symmetry = true;
        let mut next = app.with_symmetry(&skel, &rest, edit, &[0], 0);
        assert!(next[1].rotation.angle_between(Quat::IDENTITY) > 0.5);
        let previous = anim_core::joint_limit_overrides();
        let limits = skel
            .bones
            .iter()
            .map(|b| {
                (
                    b.name.clone(),
                    anim_core::JointLimit {
                        min_deg: -Vec3::splat(10.),
                        max_deg: Vec3::splat(10.),
                    },
                )
            })
            .collect();
        anim_core::set_joint_limit_overrides(limits);
        app.kinematics.apply_limits = false;
        let disabled = app.hold_joint_limits(&skel, &mut next);
        app.kinematics.apply_limits = true;
        let hit = app.hold_joint_limits(&skel, &mut next);
        anim_core::set_joint_limit_overrides(previous);
        assert!(!disabled && hit);
        for t in next {
            assert!((t.rotation.angle_between(Quat::IDENTITY).to_degrees() - 10.).abs() < 0.01);
        }
    }
}
