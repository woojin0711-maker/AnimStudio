use super::*;
use crate::gizmo::{mat4_rotation_quat, scaled_components, world_rotation, world_scale_weights};
use crate::lang::name_tail;
use anim_core::{Bone, Skeleton};

type Target = (usize, Option<usize>);

pub(super) struct PropDrag {
    index: usize,
    saved: SavedProp,
    start_pose: Vec<Transform>,
    prop_rotation: Quat,
}

impl AnimApp {
    pub(super) fn committed_prop(&self, index: usize) -> Option<&SavedProp> {
        self.prop_drag.as_ref().filter(|drag| drag.index == index).map(|drag| &drag.saved)
    }

    pub(super) fn clear_prop_target(&mut self) {
        if self.prop_target.take().is_some() {
            self.cancel_prop_drag();
            self.gizmo.active_drag = None;
            self.gizmo.limit_hit = false;
        }
    }

    pub(super) fn cancel_prop_drag(&mut self) {
        if let Some(PropDrag { index, saved, .. }) = self.prop_drag.take() {
            if let Some(p) = self
                .attached_props
                .get_mut(index)
                .filter(|p| p.source == saved.source)
            {
                saved.apply_to(p);
            }
        }
    }

    pub(super) fn select_prop(&mut self, target: Target) {
        self.select_single_bone(None);
        self.prop_target = Some(target);
        self.show_controls = true;
    }

    pub(super) fn prop_panel(&mut self, ui: &mut egui::Ui) {
        if self.attached_props.is_empty() {
            return;
        }
        ui.strong(t("편집 대상 · 소품", "Edit target · Prop"));
        let mut pick = None;
        for (i, p) in self.attached_props.iter().enumerate() {
            let selected = self.prop_target == Some((i, None));
            let label = format!("{}. {}", i + 1, name_tail(&p.name, 23));
            if ui.selectable_label(selected, label)
                .on_hover_text(format!("{}\n{}", p.name, t("소품 전체를 옮기거나 돌릴 때 고르세요. 캐릭터 본을 누르면 소품 선택이 풀립니다.", "Select the whole prop to move, rotate or resize it. Click a character joint to leave.")))
                .clicked() { pick = Some((i,None)); }
        }
        if let Some(target) = pick {
            self.select_prop(target);
        }
        let Some((i, bone)) = self.prop_target else {
            ui.separator();
            return;
        };
        let Some(p) = self.attached_props.get(i) else {
            self.clear_prop_target();
            return;
        };
        if !p.visible {
            ui.label(t(
                "소품을 표시하면 화면에서 조작할 수 있습니다.",
                "Show this prop to edit it in the viewport.",
            ));
        }
        let bones = &p.model.skeleton.bones;
        ui.label(t("부착물 본", "Prop bones"));
        egui::ScrollArea::vertical()
            .id_salt(("prop-bones", i))
            .max_height(170.)
            .show(ui, |ui| {
                let mut depths = vec![0usize; bones.len()];
                for (j, b) in bones.iter().enumerate() {
                    depths[j] = b.parent.map_or(0, |k| (depths[k] + 1).min(8));
                    let label = format!(
                        "{}{}",
                        "  ".repeat(depths[j]),
                        name_tail(&b.name, 21 - depths[j])
                    );
                    if ui
                        .selectable_label(bone == Some(j), label)
                        .on_hover_text(format!(
                            "{}\n{}",
                            b.name,
                            t(
                                "이 본과 아래에 연결된 부분만 움직일 때 고르세요.",
                                "Select this joint to move it and its children."
                            )
                        ))
                        .clicked()
                    {
                        pick = Some((i, Some(j)));
                    }
                }
            });
        if let Some(target) = pick {
            self.select_prop(target);
        }
        let Some((i, bone)) = self.prop_target else {
            return;
        };
        let p = &self.attached_props[i];
        let name = bone.map(|j| p.model.skeleton.bones[j].name.as_str());
        let track = p
            .tracks
            .iter()
            .position(|tr| Some(tr.clip) == self.active_stack && tr.bone.as_deref() == name);
        if let Some(j) = track {
            ui.label(format!(
                "{} {}",
                t("현재 클립의 키 수", "Keys in this clip"),
                p.tracks[j].keys.len()
            ));
            if ui
                .button(t("이 대상의 키 지우기", "Clear target keys"))
                .on_hover_text(t(
                    "이 클립에서 선택한 부분의 키를 모두 지우고 기본값으로 돌아갑니다.",
                    "Delete this target’s keys in the active clip and show its static pose.",
                ))
                .clicked()
            {
                self.attached_props[i].tracks.remove(j);
            }
        }
        if ui.button(t("원래 자세로 초기화", "Reset pose"))
            .on_hover_text(t("선택한 본은 처음 자세로, 소품 전체는 붙인 본의 원점으로 돌립니다. 자동 키가 켜져 있거나 이미 키가 있으면 지금 시각에 기록합니다.", "Restore the selected joint to rest or align the prop with its socket. Auto-key or an existing track records this at the current time."))
            .clicked() {
            self.stop_playing();
            let value = bone.map_or(Transform::IDENTITY, |b| self.attached_props[i].model.skeleton.bones[b].rest_local);
            self.edit_prop((i,bone), value, None);
        }
        ui.separator();
    }

    fn edit_prop(&mut self, (index, bone): Target, value: Transform, drag: Option<GizmoDragDelta>) {
        let p = &mut self.attached_props[index];
        let clip = self.active_stack;
        let time = self.play_time;
        let mut edits = vec![(bone, value)];
        if let (Some(b), Some(delta)) = (bone, drag) {
            let skel = &p.model.skeleton;
            let (_, before) = p.evaluated(clip, time);
            let mut next = before.clone();
            next[b] = value;
            if self.symmetry {
                if let GizmoDragDelta::Scale { axis, world_axis: Some(direction), factor } = delta {
                    // The opposite joint may have a different roll. Project the same world
                    // axis into its own starting frame, never multiply the last preview.
                    if let (Some(start), Some(other)) = (&self.prop_drag, find_mirror_bone(skel, b)) {
                        let prop_axis = start.prop_rotation.inverse() * direction;
                        let weights = world_scale_weights(skel, &start.start_pose, other, prop_axis);
                        next[other].scale = scaled_components(start.start_pose[other].scale, axis, Some(weights), factor);
                    }
                } else {
                    next = mirror_edit(skel, &before, &next, &[b], b);
                }
            }
            let changed: Vec<_> = (0..next.len()).filter(|&i| before[i] != next[i]).collect();
            self.gizmo.limit_hit = self.kinematics.apply_limits
                && !anim_core::clamp_pose_to_joint_limits(skel, &before, &mut next, &changed)
                    .is_empty();
            edits = changed.into_iter().map(|i| (Some(i), next[i])).collect();
        }
        for (target, tf) in edits {
            let name = target.map(|i| p.model.skeleton.bones[i].name.as_str());
            let animated = p
                .tracks
                .iter()
                .any(|tr| Some(tr.clip) == clip && tr.bone.as_deref() == name);
            p.set_local(
                target,
                tf,
                clip.filter(|_| self.auto_key || animated)
                    .map(|i| (i, time)),
            );
        }
    }

    pub(super) fn prop_viewport(
        &mut self,
        ctx: &egui::Context,
        painter: &egui::Painter,
        rect: egui::Rect,
        vp: Mat4,
        sockets: &[Mat4],
        can_start: bool,
    ) -> (bool, bool, Option<Target>) {
        let Some(target @ (index, bone)) = self.prop_target else {
            return (false, false, None);
        };
        let starts = self.gizmo.starts_drag(ctx, Some(1));
        let mut snapped = None;
        if starts {
            self.track_side_edits();
            self.stop_playing();
            snapped = Some(self.current_pose_matrices().0);
        }
        let Some(p) = self
            .attached_props
            .get(index)
            .filter(|p| p.visible && bone.is_none_or(|i| i < p.bone_poses.len()))
        else {
            self.clear_prop_target();
            return (false, false, None);
        };
        let (offset, pose) = p.evaluated(self.active_stack, self.play_time);
        let socket = snapped
            .as_deref()
            .unwrap_or(sockets)
            .get(p.socket_bone)
            .copied()
            .unwrap_or(Mat4::IDENTITY);
        let world = socket * offset.to_mat4();
        let socket_rotation = mat4_rotation_quat(socket);
        let prop_rotation = (socket_rotation * offset.rotation).normalize();
        if starts {
            self.prop_drag = Some(PropDrag {
                index, saved: SavedProp::from(p), start_pose: pose.clone(), prop_rotation,
            });
        }
        let skel = &p.model.skeleton;
        let joints: Vec<_> = skel
            .compute_world_matrices(&pose)
            .into_iter()
            .map(|m| world * m)
            .collect();
        let screen = |m: Mat4| {
            project_point(
                m.w_axis.truncate(),
                vp,
                Vec2::new(rect.left(), rect.top()),
                Vec2::new(rect.width(), rect.height()),
            )
            .map(|(v, _)| egui::pos2(v.x, v.y))
        };
        let mut hit = None;
        let mut nearest = 9.;
        let pointer = ctx.input(|i| i.pointer.latest_pos());
        let mut point = |pos: egui::Pos2, id: Option<usize>, color| {
            painter.circle_filled(
                pos,
                if id == bone { 6. } else { 4. },
                if id == bone {
                    egui::Color32::YELLOW
                } else {
                    color
                },
            );
            if let Some(d) = pointer
                .map(|cursor| cursor.distance(pos))
                .filter(|d| *d < nearest)
            {
                nearest = d;
                hit = Some((index, id));
            }
        };
        let cyan = egui::Color32::from_rgb(40, 225, 215);
        for (j, m) in joints.iter().enumerate() {
            let Some(pos) = screen(*m) else {
                continue;
            };
            if let Some(parent) = skel.bones[j].parent.and_then(|k| screen(joints[k])) {
                painter.line_segment([parent, pos], egui::Stroke::new(2., cyan));
            }
            point(pos, Some(j), cyan);
        }
        if let Some(pos) = screen(world) {
            point(pos, None, egui::Color32::from_rgb(255, 150, 45));
        }

        // A two-joint view lets the common gizmo use the actual socket/parent matrix,
        // including scale, even when editing the root of a prop.
        let (parent, parent_rotation, local) = match bone {
            None => (socket, socket_rotation, offset),
            Some(i) => match skel.bones[i].parent {
                Some(j) => (joints[j], prop_rotation * world_rotation(skel, &pose, j), pose[i]),
                None => (world, prop_rotation, pose[i]),
            },
        };
        // Drawing and translation use the full matrix. The shared world-scale
        // projection composes local rotations, so the bridge needs this basis too.
        let parent_pose = Transform { rotation: parent_rotation, ..Transform::IDENTITY };
        let bridge = Skeleton {
            fbx_frames: false,
            bones: [None, Some(0)]
                .map(|parent| Bone {
                    name: String::new(),
                    parent,
                    rest_local: Transform::IDENTITY,
                    inverse_bind: Mat4::IDENTITY,
                })
                .to_vec(),
        };
        let selected =
            (self.gizmo.is_dragging() || can_start || !ctx.input(|i| i.pointer.primary_pressed()))
                .then_some(1);
        let outcome = draw_and_interact_gizmo(
            ctx,
            painter,
            &mut self.gizmo,
            &bridge,
            &[parent_pose, local],
            &[parent, parent * local.to_mat4()],
            vp,
            self.camera.eye(),
            self.camera.target,
            rect,
            selected,
        );
        let click = matches!(outcome, GizmoOutcome::DragEnded { changed: false });
        match outcome {
            GizmoOutcome::Dragging { new_local, delta, .. } => {
                self.edit_prop(target, new_local, Some(delta));
                ctx.request_repaint();
            }
            GizmoOutcome::DragCancelled { .. } => {
                self.cancel_prop_drag();
                self.gizmo_cancelled_frame = true;
                self.rmb_cancel = true;
                self.gizmo.limit_hit = false;
            }
            GizmoOutcome::DragEnded { .. } => {
                self.prop_drag = None;
                self.gizmo.limit_hit = false;
                self.edit_run = None;
            }
            _ => {}
        }
        (
            self.gizmo.is_dragging() || (!matches!(outcome, GizmoOutcome::Idle) && !click),
            click,
            hit,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{regression_app, TEST_DEVICE};
    use super::*;

    #[test]
    fn save_and_room_clone_during_prop_drag_use_the_committed_pose() {
        use anim_core::session::RoomStore;
        let _device = TEST_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
        let mut app = regression_app();
        let mut p = create_builtin_weapon_prop(anim_core::BuiltinPropKind::Sword, 0);
        p.set_local(None, Transform::IDENTITY, Some((0, 0.)));
        let saved = SavedProp::from(&p);
        app.prop_drag = Some(PropDrag {
            index: 0, saved: saved.clone(), start_pose: p.bone_poses.clone(), prop_rotation: Quat::IDENTITY,
        });
        p.local_offset.translation = Vec3::X;
        p.set_local(Some(0), Transform::IDENTITY, Some((0, 0.25)));
        app.attached_props.push(p);
        assert_eq!(app.build_project().unwrap().props, [saved.clone()]);
        app.create("copy", Some(MAIN_ROOM), true);
        assert_eq!(app.room("copy").unwrap().saved_props(), [saved]);
        assert_eq!(app.attached_props[0].tracks.len(), 2);
        assert!(app.prop_drag.is_some());
    }

    #[test]
    fn prop_and_joint_use_room_size_world_axes_snap_and_fine_drag() {
        use egui::Modifiers as M;
        let _device = TEST_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
        let mut app = regression_app();
        app.auto_key = false;
        app.camera = OrbitCamera {
            target: Vec3::Z * 0.5, yaw: 0., pitch: 0., distance: 2., ..Default::default()
        };
        app.prefs.gizmo_settings.gizmo_scale_mul = 0.5;
        app.prefs.gizmo_settings.set_all_snaps(true);
        app.prefs.room_gizmo_sizes.insert(app.room_name.clone(), 2.0);
        app.gizmo.settings = app.prefs.gizmo_for_room(&app.room_name);
        let quarter = Quat::from_rotation_z(std::f32::consts::FRAC_PI_2);
        for bone in [None, Some(1)] {
            let mut prop = create_builtin_weapon_prop(anim_core::BuiltinPropKind::Sword, 0);
            // Rotate the socket for the whole prop, or a joint's parent for the internal bone.
            let socket = Transform::new(Vec3::Z * 0.5, if bone.is_none() { quarter } else { Quat::IDENTITY }, Vec3::ONE);
            app.model.as_mut().unwrap().skeleton.bones[0].rest_local = socket;
            app.working_pose[0] = socket;
            if bone.is_some() {
                prop.bone_poses[0].rotation = quarter;
                prop.model.skeleton.bones.push(Bone {
                    name: "lid".into(), parent: Some(0), rest_local: Transform::IDENTITY,
                    inverse_bind: Mat4::IDENTITY,
                });
                prop.bone_poses.push(Transform::IDENTITY);
            }
            app.attached_props = vec![prop];
            app.select_prop((0, bone));
            app.gizmo.set_space_for(GizmoMode::Scale, GizmoSpace::World);
            app.gizmo.mode = GizmoMode::Rotate;
            assert_eq!(app.gizmo.active_space(), GizmoSpace::Local);
            app.gizmo.mode = GizmoMode::Scale;
            let ctx = egui::Context::default();
            let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800., 800.));
            // At 160 px only the room's double-size handle can be hit.
            let frame = |app: &mut AnimApp, dx: f32, modifiers, button: Option<bool>| {
                let pos = rect.center() + egui::vec2(160. + dx, 0.);
                let mut events = vec![egui::Event::ModifiersChanged(modifiers), egui::Event::PointerMoved(pos)];
                if let Some(pressed) = button {
                    events.push(egui::Event::PointerButton {
                        pos, pressed, modifiers, button: egui::PointerButton::Primary,
                    });
                }
                ctx.run_ui(egui::RawInput { events, screen_rect: Some(rect), ..Default::default() }, |ui| {
                    app.prop_viewport(&ctx, ui.painter(), rect, Mat4::IDENTITY, &[socket.to_mat4()], true);
                }).textures_delta.clear();
                let p = &app.attached_props[0];
                bone.map_or(p.local_offset, |j| p.bone_poses[j]).scale
            };
            frame(&mut app, 0., M::NONE, Some(true));
            assert!(app.gizmo.is_dragging());
            let snapped = frame(&mut app, 19., M::NONE, None);
            assert!(snapped.abs_diff_eq(Vec3::new(1., 1.2, 1.), 1e-5), "{bone:?}: {snapped:?}");
            assert_eq!(frame(&mut app, 19., M::SHIFT, None), snapped);
            let fine = frame(&mut app, 44., M::SHIFT, None);
            assert!(fine.abs_diff_eq(Vec3::new(1., 1.24, 1.), 1e-5));
            assert_eq!(frame(&mut app, 44., M::NONE, None), fine);
            let free = frame(&mut app, 54., M::CTRL, None);
            assert!(free.abs_diff_eq(Vec3::new(1., 1.32, 1.), 1e-5));
            assert_eq!(frame(&mut app, 54., M::NONE, Some(false)), free);
        }
    }

    #[test]
    fn prop_gizmo_pointer_drags_are_single_undo_steps() {
        let _device = TEST_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
        let mut app = regression_app();
        app.camera = OrbitCamera {
            target: Vec3::ZERO,
            yaw: 0.,
            pitch: 0.,
            distance: 3.,
            fov_y_rad: std::f32::consts::FRAC_PI_2,
            ..Default::default()
        };
        app.attached_props.push(create_builtin_weapon_prop(
            anim_core::BuiltinPropKind::Sword,
            0,
        ));
        app.select_prop((0, None));
        app.auto_key = false;
        let ctx = egui::Context::default();
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800., 800.));
        let frame = |app: &mut AnimApp, events| {
            ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(rect),
                    events,
                    ..Default::default()
                },
                |ui| {
                    app.prop_viewport(
                        &ctx,
                        ui.painter(),
                        rect,
                        app.camera.view_proj(1.),
                        &[Mat4::IDENTITY],
                        true,
                    );
                    app.track_side_edits();
                },
            )
            .textures_delta
            .clear();
        };
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            pressed,
            button: egui::PointerButton::Primary,
            modifiers: Default::default(),
        };
        frame(&mut app, vec![]);
        for mode in [GizmoMode::Translate, GizmoMode::Rotate, GizmoMode::Scale] {
            app.gizmo.set_space_for(mode, GizmoSpace::World);
            app.gizmo.mode = mode;
            let press = rect.center()
                + if mode == GizmoMode::Rotate {
                    egui::vec2(40., 40.)
                } else {
                    egui::vec2(38., 0.)
                };
            let end = press + egui::vec2(29., 0.);
            frame(
                &mut app,
                vec![egui::Event::PointerMoved(press), button(press, true)],
            );
            assert!(app.gizmo.is_dragging(), "{mode:?}");
            frame(
                &mut app,
                vec![egui::Event::PointerMoved(press + egui::vec2(11., 0.))],
            );
            frame(&mut app, vec![egui::Event::PointerMoved(end)]);
            frame(&mut app, vec![button(end, false)]);
            let changed = app.attached_props[0].local_offset;
            match mode {
                GizmoMode::Translate => assert!(changed.translation.x > 0.1),
                GizmoMode::Rotate => assert!(changed.rotation.z.abs() > 0.01),
                GizmoMode::Scale => assert!(changed.scale.x > 1.1),
            }
            assert!(app.step_history(true).is_some());
            assert_eq!(app.attached_props[0].local_offset, Transform::IDENTITY);
            assert!(app.step_history(true).is_none());
            assert!(app.step_history(false).is_some());
            assert_eq!(app.attached_props[0].local_offset, changed);
            app.step_history(true).unwrap();
        }
        // A secondary press cancels the whole drag, including the newly inserted key.
        app.auto_key = true;
        app.playing = true;
        let press = rect.center() + egui::vec2(38., 0.);
        frame(
            &mut app,
            vec![egui::Event::PointerMoved(press), button(press, true)],
        );
        frame(
            &mut app,
            vec![egui::Event::PointerMoved(press + egui::vec2(2., 0.))],
        );
        assert!(app.playing && app.attached_props[0].tracks.is_empty());
        let end = press + egui::vec2(30., 0.);
        frame(&mut app, vec![egui::Event::PointerMoved(end)]);
        assert!(!app.playing && app.attached_props[0].tracks.len() == 1);
        assert!(app.build_project().unwrap().props[0].tracks.is_empty());
        let secondary = |pressed| egui::Event::PointerButton {
            pos: end,
            pressed,
            button: egui::PointerButton::Secondary,
            modifiers: Default::default(),
        };
        frame(&mut app, vec![secondary(true)]);
        frame(&mut app, vec![secondary(false), button(end, false)]);
        assert!(app.attached_props[0].tracks.is_empty());
        assert!(app.step_history(true).is_none());
        app.select_prop((0, Some(0)));
        app.auto_key = true;
        let press = rect.center() + egui::vec2(38., 0.);
        let end = press + egui::vec2(30., 0.);
        frame(
            &mut app,
            vec![egui::Event::PointerMoved(press), button(press, true)],
        );
        frame(&mut app, vec![egui::Event::PointerMoved(end)]);
        frame(&mut app, vec![button(end, false)]);
        assert!(app.attached_props[0].evaluated(Some(0), 0.).1[0].scale.x > 1.1);
        app.step_history(true).unwrap();
        assert!(app.attached_props[0].tracks.is_empty());
        app.step_history(false).unwrap();
        assert_eq!(app.attached_props[0].tracks.len(), 1);
        app.select_single_bone(Some(0));
        assert_eq!(app.prop_target, None);
    }
}
