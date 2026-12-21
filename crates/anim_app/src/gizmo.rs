use std::collections::BTreeMap;

use anim_core::{filter_top_selected_bones, is_main_joint_effective, project_point, read_body, screen_ray, Skeleton, Transform};
use eframe::egui;
use glam::{Mat3, Mat4, Quat, Vec2, Vec3};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GizmoMode {
    Rotate,
    Translate,
    Scale,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GizmoSpace {
    Local,
    World,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GizmoAxis {
    X,
    Y,
    Z,
}

impl GizmoAxis {
    fn index(self) -> usize {
        match self {
            Self::X => 0,
            Self::Y => 1,
            Self::Z => 2,
        }
    }

    fn base_color(self, active: bool) -> egui::Color32 {
        if active {
            return egui::Color32::from_rgb(255, 215, 64);
        }
        match self {
            Self::X => egui::Color32::from_rgb(235, 78, 78),
            Self::Y => egui::Color32::from_rgb(92, 214, 92),
            Self::Z => egui::Color32::from_rgb(80, 148, 250),
        }
    }
}

#[derive(Debug, Clone)]
pub struct ActiveDrag {
    pub bone_index: usize,
    pub axis: GizmoAxis,
    pub axis_world: Vec3,
    pub pivot_world: Vec3,
    pub parent_world: Mat4,
    pub start_local: Transform,
    pub start_mouse: egui::Pos2,
    pub start_angle: f32,
    /// `None` while the axis pointed at the camera when the drag began; set on the first usable frame.
    pub start_ray_param: Option<f32>,
    /// Last good move, kept for frames where the axis lines up with the view ray.
    pub last_delta_world: Vec3,
    /// Ring seen edge-on: drag along this screen direction (unit, radius in px) instead of around the pivot.
    pub edge_on: Option<(Vec2, f32)>,
    pub dirty: bool,
}

#[derive(Debug, Clone, Copy)]
pub enum GizmoDragDelta {
    Rotate {
        axis: GizmoAxis,
        axis_world: Vec3,
        signed_angle: f32,
        space: GizmoSpace,
    },
    Translate {
        delta_world: Vec3,
    },
    Scale {
        axis: GizmoAxis,
        factor: f32,
    },
}

#[derive(Debug, Clone, Copy)]
pub enum GizmoOutcome {
    Idle,
    DragStarted,
    Dragging {
        bone_index: usize,
        new_local: Transform,
        delta: GizmoDragDelta,
    },
    DragEnded { changed: bool },
    DragCancelled { bone_index: usize, restore_local: Transform },
}

pub struct GizmoState {
    pub mode: GizmoMode,
    pub space: GizmoSpace,
    pub active_drag: Option<ActiveDrag>,
    /// A joint limit stopped the turn on the last frame of this drag: the rings show red.
    pub limit_hit: bool,
}

impl Default for GizmoState {
    fn default() -> Self {
        Self {
            mode: GizmoMode::Rotate,
            space: GizmoSpace::Local,
            active_drag: None,
            limit_hit: false,
        }
    }
}

const DRAG_THRESHOLD_PX: f32 = 4.0;

impl GizmoState {
    // Check before sampling the drag pose: stopping playback can snap to a different frame.
    pub fn starts_drag(&self, ctx: &egui::Context, selected: Option<usize>) -> bool {
        self.active_drag.as_ref().is_some_and(|d| {
            !d.dirty && Some(d.bone_index) == selected && ctx.input(|i| {
                i.pointer.primary_down() && !i.pointer.secondary_pressed()
                    && !i.key_pressed(egui::Key::Escape)
                    && i.pointer.interact_pos().is_some_and(|p| p.distance(d.start_mouse) > DRAG_THRESHOLD_PX)
            })
        })
    }

    pub fn is_dragging(&self) -> bool {
        self.active_drag.is_some()
    }
}

#[allow(clippy::too_many_arguments)]
pub fn draw_control_points(
    painter: &egui::Painter,
    skeleton: &Skeleton,
    world_mats: &[Mat4],
    view_proj: Mat4,
    viewport_rect: egui::Rect,
    active_bone: Option<usize>,
    selected_bones: &[usize],
    all_selected: bool,
    marquee_rect: Option<egui::Rect>,
    visible: &[bool],
    main_overrides: &BTreeMap<String, bool>,
) {
    let rmin = Vec2::new(viewport_rect.min.x, viewport_rect.min.y);
    let rsize = Vec2::new(viewport_rect.width(), viewport_rect.height());
    let body = read_body(skeleton);

    for (i, wm) in world_mats.iter().enumerate().take(skeleton.bones.len()) {
        if !visible.get(i).copied().unwrap_or(true) {
            continue;
        }
        let pos = wm.transform_point3(Vec3::ZERO);
        let Some((sp, _)) = project_point(pos, view_proj, rmin, rsize) else {
            continue;
        };
        let center = egui::pos2(sp.x, sp.y);
        if !viewport_rect.contains(center) {
            continue;
        }
        let is_active = active_bone == Some(i);
        let is_sel = !is_active && selected_bones.contains(&i);
        let in_marquee = marquee_rect.is_some_and(|r| r.contains(center));
        let major = is_main_joint_effective(skeleton, &body, i, main_overrides);
        if is_active {
            painter.circle_filled(center, 7.0, egui::Color32::from_rgb(255, 168, 38));
            painter.circle_stroke(
                center,
                7.5,
                egui::Stroke::new(1.6, egui::Color32::WHITE),
            );
        } else if is_sel {
            painter.circle_filled(center, 5.8, egui::Color32::from_rgb(255, 196, 62));
            painter.circle_stroke(
                center,
                6.3,
                egui::Stroke::new(1.2, egui::Color32::from_rgb(255, 240, 185)),
            );
        } else if in_marquee {
            painter.circle_filled(center, 5.2, egui::Color32::from_rgb(105, 195, 255));
            painter.circle_stroke(
                center,
                5.7,
                egui::Stroke::new(1.1, egui::Color32::WHITE),
            );
        } else if all_selected {
            let r = if major { 4.8 } else { 3.3 };
            painter.circle_filled(
                center,
                r,
                egui::Color32::from_rgba_unmultiplied(255, 195, 70, 215),
            );
        } else if major {
            painter.circle_filled(
                center,
                5.0,
                egui::Color32::from_rgba_unmultiplied(70, 210, 245, 200),
            );
            painter.circle_stroke(
                center,
                5.5,
                egui::Stroke::new(1.0, egui::Color32::from_rgba_unmultiplied(15, 35, 45, 210)),
            );
        } else {
            painter.circle_filled(
                center,
                3.0,
                egui::Color32::from_rgba_unmultiplied(150, 215, 235, 150),
            );
        }
    }
}

pub fn draw_pinned_bone_markers(
    painter: &egui::Painter,
    world_mats: &[Mat4],
    view_proj: Mat4,
    viewport_rect: egui::Rect,
    pinned_bones: &[usize],
) {
    let rmin = Vec2::new(viewport_rect.min.x, viewport_rect.min.y);
    let rsize = Vec2::new(viewport_rect.width(), viewport_rect.height());
    let outer_col = egui::Color32::from_rgb(48, 240, 196);
    let inner_col = egui::Color32::from_rgba_unmultiplied(180, 255, 232, 230);

    for &bi in pinned_bones {
        let Some(wm) = world_mats.get(bi) else {
            continue;
        };
        let pos = wm.transform_point3(Vec3::ZERO);
        let Some((sp, _)) = project_point(pos, view_proj, rmin, rsize) else {
            continue;
        };
        let c = egui::pos2(sp.x, sp.y);
        if !viewport_rect.contains(c) {
            continue;
        }
        let r = 11.5_f32;
        let diamond = vec![
            egui::pos2(c.x, c.y - r),
            egui::pos2(c.x + r, c.y),
            egui::pos2(c.x, c.y + r),
            egui::pos2(c.x - r, c.y),
        ];
        painter.add(egui::Shape::closed_line(
            diamond,
            egui::Stroke::new(2.0, outer_col),
        ));
        painter.circle_stroke(c, 8.2, egui::Stroke::new(1.2, inner_col));
    }
}

#[allow(clippy::too_many_arguments)]
pub fn draw_and_interact_gizmo(
    ctx: &egui::Context,
    painter: &egui::Painter,
    state: &mut GizmoState,
    skeleton: &Skeleton,
    local_pose: &[Transform],
    world_mats: &[Mat4],
    view_proj: Mat4,
    cam_eye: Vec3,
    cam_target: Vec3,
    viewport_rect: egui::Rect,
    selected_bone: Option<usize>,
) -> GizmoOutcome {
    let Some(bone_idx) = selected_bone else {
        state.active_drag = None;
        return GizmoOutcome::Idle;
    };
    let (Some(bone), Some(&bone_world), Some(&cur_local)) = (
        skeleton.bones.get(bone_idx),
        world_mats.get(bone_idx),
        local_pose.get(bone_idx),
    ) else {
        state.active_drag = None;
        return GizmoOutcome::Idle;
    };

    let parent_world = bone
        .parent
        .and_then(|p| world_mats.get(p).copied())
        .unwrap_or(Mat4::IDENTITY);
    let pivot_world = bone_world.transform_point3(Vec3::ZERO);

    let rmin = Vec2::new(viewport_rect.min.x, viewport_rect.min.y);
    let rsize = Vec2::new(viewport_rect.width(), viewport_rect.height());
    let cam_forward = (cam_target - cam_eye).normalize_or(Vec3::NEG_Z);

    // Scale edits the bone's own x/y/z, so its handles always follow the bone axes.
    let axes: [(GizmoAxis, Vec3); 3] = match (state.space, state.mode) {
        (GizmoSpace::World, GizmoMode::Rotate | GizmoMode::Translate) => [
            (GizmoAxis::X, Vec3::X),
            (GizmoAxis::Y, Vec3::Y),
            (GizmoAxis::Z, Vec3::Z),
        ],
        _ => [
            (GizmoAxis::X, bone_world.x_axis.truncate().normalize_or(Vec3::X)),
            (GizmoAxis::Y, bone_world.y_axis.truncate().normalize_or(Vec3::Y)),
            (GizmoAxis::Z, bone_world.z_axis.truncate().normalize_or(Vec3::Z)),
        ],
    };

    let gizmo_scale = ((cam_eye - pivot_world).length() * 0.14).clamp(0.06, 0.8);
    let pointer_pos = ctx.input(|i| i.pointer.interact_pos());
    let primary_pressed = ctx.input(|i| i.pointer.primary_pressed());
    let primary_down = ctx.input(|i| i.pointer.primary_down());

    let starts_drag = state.starts_drag(ctx, selected_bone);
    let anchor = |axis: GizmoAxis, mpos: egui::Pos2, dirty: bool| {
        let axis_world = axes[axis.index()].1;
        let start_angle = project_point(pivot_world, view_proj, rmin, rsize)
            .map(|(ps, _)| (mpos.y - ps.y).atan2(mpos.x - ps.x))
            .unwrap_or(0.0);
        let start_ray_param = screen_ray(Vec2::new(mpos.x, mpos.y), rmin, rsize, view_proj)
            .and_then(|(ro, rd)| closest_param_on_axis(pivot_world, axis_world, ro, rd));
        // A ring whose axis is nearly perpendicular to the view shows as a line through the
        // pivot, where the angle around the pivot is stuck at 0 or 180 degrees.
        let view = view_to(cam_eye, pivot_world, cam_forward);
        let edge_on = (state.mode == GizmoMode::Rotate && axis_world.dot(view).abs() < 0.2)
            .then(|| {
                let side = axis_world.cross(view).normalize_or_zero();
                let a = project_point(pivot_world, view_proj, rmin, rsize)?.0;
                let b = project_point(pivot_world + side * gizmo_scale, view_proj, rmin, rsize)?.0;
                let v = b - a;
                (v.length() > 1.0).then(|| (v.normalize(), v.length()))
            })
            .flatten();

        ActiveDrag {
            bone_index: bone_idx,
            axis,
            axis_world,
            pivot_world,
            parent_world,
            start_local: cur_local,
            start_mouse: mpos,
            start_angle,
            start_ray_param,
            last_delta_world: Vec3::ZERO,
            edge_on,
            dirty,
        }
    };

    // Continue active drag if one is in progress
    if let Some(drag) = &mut state.active_drag {
        let cancelled =
            ctx.input(|i| i.pointer.secondary_pressed() || i.key_pressed(egui::Key::Escape));
        if cancelled {
            let outcome = GizmoOutcome::DragCancelled {
                bone_index: drag.bone_index,
                restore_local: if drag.dirty { drag.start_local } else { cur_local },
            };
            state.active_drag = None;
            draw_gizmo_visuals(
                painter,
                state.mode,
                pivot_world,
                gizmo_scale,
                &axes,
                None,
                false,
                view_proj,
                rmin,
                rsize,
            );
            return outcome;
        }
        if drag.bone_index != bone_idx || !primary_down {
            let ended = GizmoOutcome::DragEnded { changed: drag.dirty };
            state.active_drag = None;
            draw_gizmo_visuals(
                painter,
                state.mode,
                pivot_world,
                gizmo_scale,
                &axes,
                None,
                false,
                view_proj,
                rmin,
                rsize,
            );
            return ended;
        }

        let Some(mpos) = pointer_pos else {
            return GizmoOutcome::Idle;
        };

        draw_gizmo_visuals(
            painter,
            state.mode,
            pivot_world,
            gizmo_scale,
            &axes,
            Some(drag.axis),
            state.limit_hit,
            view_proj,
            rmin,
            rsize,
        );

        if !drag.dirty {
            if !starts_drag {
                return GizmoOutcome::Idle;
            }
            // Keep the press point, but measure the entire gesture against the current pose.
            *drag = anchor(drag.axis, drag.start_mouse, true);
        }
        let mut new_local = drag.start_local;
        let delta = match state.mode {
            GizmoMode::Rotate => {
                let mut signed_angle = 0.0_f32;
                if let Some((dir, radius_px)) = drag.edge_on {
                    // Rotating by +a moves the ring's near side along -dir on screen.
                    let moved = Vec2::new(mpos.x - drag.start_mouse.x, mpos.y - drag.start_mouse.y);
                    signed_angle = -moved.dot(dir) / radius_px.max(1.0);
                } else if let Some((piv_s, _)) = project_point(drag.pivot_world, view_proj, rmin, rsize) {
                    let cur_ang = (mpos.y - piv_s.y).atan2(mpos.x - piv_s.x);
                    let mut d_ang = cur_ang - drag.start_angle;
                    while d_ang > std::f32::consts::PI {
                        d_ang -= std::f32::consts::TAU;
                    }
                    while d_ang < -std::f32::consts::PI {
                        d_ang += std::f32::consts::TAU;
                    }
                    let view = view_to(cam_eye, drag.pivot_world, cam_forward);
                    signed_angle = d_ang * turn_sign(drag.axis_world, view);
                }
                if signed_angle != 0.0 {
                    let world_delta = Quat::from_axis_angle(drag.axis_world, signed_angle);
                    let parent_rot = mat4_rotation_quat(drag.parent_world);
                    new_local.rotation =
                        (parent_rot.inverse() * world_delta * parent_rot * drag.start_local.rotation)
                            .normalize();
                }
                GizmoDragDelta::Rotate {
                    axis: drag.axis,
                    axis_world: drag.axis_world,
                    signed_angle,
                    space: state.space,
                }
            }
            GizmoMode::Translate => {
                // Frames where the axis lines up with the view ray keep the last move instead of
                // snapping back to the start.
                let mut delta_world = drag.last_delta_world;
                let cursor_v = Vec2::new(mpos.x, mpos.y);
                if let Some((ro, rd)) = screen_ray(cursor_v, rmin, rsize, view_proj) {
                    if let Some(t) =
                        closest_param_on_axis(drag.pivot_world, drag.axis_world, ro, rd)
                    {
                        let start = *drag.start_ray_param.get_or_insert(t);
                        // Near the edge-on limit the hit runs off fast; cap it to a sane reach.
                        let reach = (cam_eye - drag.pivot_world).length().max(1.0) * 4.0;
                        let delta_w = drag.axis_world * (t - start).clamp(-reach, reach);
                        if drag.parent_world.inverse().transform_vector3(delta_w).is_finite() {
                            delta_world = delta_w;
                            drag.last_delta_world = delta_w;
                        }
                    }
                }
                let delta_local = drag.parent_world.inverse().transform_vector3(delta_world);
                if delta_local.is_finite() {
                    new_local.translation = drag.start_local.translation + delta_local;
                }
                GizmoDragDelta::Translate { delta_world }
            }
            GizmoMode::Scale => {
                let mut factor = 1.0_f32;
                if let (Some((p0, _)), Some((p1, _))) = (
                    project_point(drag.pivot_world, view_proj, rmin, rsize),
                    project_point(drag.pivot_world + drag.axis_world * gizmo_scale, view_proj, rmin, rsize),
                ) {
                    let axis_s = (p1 - p0).normalize_or(Vec2::X);
                    let delta_px =
                        Vec2::new(mpos.x - drag.start_mouse.x, mpos.y - drag.start_mouse.y)
                            .dot(axis_s);
                    factor = (1.0 + delta_px * 0.008).clamp(0.05, 10.0);
                    let mut sc = drag.start_local.scale;
                    match drag.axis {
                        GizmoAxis::X => sc.x = (sc.x * factor).clamp(0.05, 10.0),
                        GizmoAxis::Y => sc.y = (sc.y * factor).clamp(0.05, 10.0),
                        GizmoAxis::Z => sc.z = (sc.z * factor).clamp(0.05, 10.0),
                    }
                    new_local.scale = sc;
                }
                GizmoDragDelta::Scale {
                    axis: drag.axis,
                    factor,
                }
            }
        };

        return GizmoOutcome::Dragging {
            bone_index: bone_idx,
            new_local,
            delta,
        };
    }

    // Hover / start drag hit-test
    let hovered_axis = pointer_pos.and_then(|mpos| {
        if !viewport_rect.contains(mpos) {
            return None;
        }
        hit_test_gizmo(
            Vec2::new(mpos.x, mpos.y),
            state.mode,
            pivot_world,
            gizmo_scale,
            &axes,
            view_proj,
            rmin,
            rsize,
        )
    });

    draw_gizmo_visuals(
        painter,
        state.mode,
        pivot_world,
        gizmo_scale,
        &axes,
        hovered_axis,
        false,
        view_proj,
        rmin,
        rsize,
    );

    let alt_down = ctx.input(|i| i.modifiers.alt);
    if primary_pressed && !alt_down {
        if let (Some(axis), Some(mpos)) = (hovered_axis, pointer_pos) {
            state.active_drag = Some(anchor(axis, mpos, false));
            return GizmoOutcome::DragStarted;
        }
    }

    GizmoOutcome::Idle
}

#[allow(clippy::too_many_arguments)]
fn draw_gizmo_visuals(
    painter: &egui::Painter,
    mode: GizmoMode,
    pivot: Vec3,
    scale: f32,
    axes: &[(GizmoAxis, Vec3); 3],
    active_axis: Option<GizmoAxis>,
    limit_hit: bool,
    view_proj: Mat4,
    rmin: Vec2,
    rsize: Vec2,
) {
    match mode {
        GizmoMode::Rotate => {
            const SEGMENTS: usize = 48;
            for &(axis, dir) in axes {
                let is_active = active_axis == Some(axis);
                let col = if limit_hit { egui::Color32::from_rgb(255, 40, 40) } else { axis.base_color(is_active) };
                let stroke = egui::Stroke::new(if is_active { 3.2 } else { 2.0 }, col);
                let (u, v) = ortho_basis(dir);
                let mut prev: Option<egui::Pos2> = None;
                for s in 0..=SEGMENTS {
                    let ang = (s as f32 / SEGMENTS as f32) * std::f32::consts::TAU;
                    let pt = pivot + (u * ang.cos() + v * ang.sin()) * scale;
                    let cur = project_point(pt, view_proj, rmin, rsize)
                        .map(|(p, _)| egui::pos2(p.x, p.y));
                    if let (Some(a), Some(b)) = (prev, cur) {
                        painter.line_segment([a, b], stroke);
                    }
                    prev = cur;
                }
            }
        }
        GizmoMode::Translate | GizmoMode::Scale => {
            let Some((piv_s, _)) = project_point(pivot, view_proj, rmin, rsize) else {
                return;
            };
            let piv_p = egui::pos2(piv_s.x, piv_s.y);
            for &(axis, dir) in axes {
                let is_active = active_axis == Some(axis);
                let col = axis.base_color(is_active);
                let stroke = egui::Stroke::new(if is_active { 3.5 } else { 2.3 }, col);
                let end_w = pivot + dir * scale;
                if let Some((end_s, _)) = project_point(end_w, view_proj, rmin, rsize) {
                    let end_p = egui::pos2(end_s.x, end_s.y);
                    painter.line_segment([piv_p, end_p], stroke);
                    match mode {
                        GizmoMode::Translate => {
                            painter.circle_filled(end_p, if is_active { 5.5 } else { 4.2 }, col);
                        }
                        GizmoMode::Scale => {
                            let half = if is_active { 5.0 } else { 3.8 };
                            painter.rect_filled(
                                egui::Rect::from_center_size(end_p, egui::vec2(half * 2.0, half * 2.0)),
                                1.0,
                                col,
                            );
                        }
                        GizmoMode::Rotate => {}
                    }
                }
            }
            painter.circle_filled(piv_p, 4.0, egui::Color32::WHITE);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn hit_test_gizmo(
    cursor: Vec2,
    mode: GizmoMode,
    pivot: Vec3,
    scale: f32,
    axes: &[(GizmoAxis, Vec3); 3],
    view_proj: Mat4,
    rmin: Vec2,
    rsize: Vec2,
) -> Option<GizmoAxis> {
    const THRESHOLD_PX: f32 = 10.0;
    let mut best: Option<(GizmoAxis, f32)> = None;

    match mode {
        GizmoMode::Rotate => {
            const SEGMENTS: usize = 48;
            for &(axis, dir) in axes {
                let (u, v) = ortho_basis(dir);
                let mut prev: Option<Vec2> = None;
                for s in 0..=SEGMENTS {
                    let ang = (s as f32 / SEGMENTS as f32) * std::f32::consts::TAU;
                    let pt = pivot + (u * ang.cos() + v * ang.sin()) * scale;
                    let cur = project_point(pt, view_proj, rmin, rsize).map(|(p, _)| p);
                    if let (Some(a), Some(b)) = (prev, cur) {
                        let d = dist_point_to_segment(cursor, a, b);
                        if d <= THRESHOLD_PX && best.is_none_or(|(_, bd)| d < bd) {
                            best = Some((axis, d));
                        }
                    }
                    prev = cur;
                }
            }
        }
        GizmoMode::Translate | GizmoMode::Scale => {
            let (piv_s, _) = project_point(pivot, view_proj, rmin, rsize)?;
            for &(axis, dir) in axes {
                let end_w = pivot + dir * scale;
                if let Some((end_s, _)) = project_point(end_w, view_proj, rmin, rsize) {
                    let d = dist_point_to_segment(cursor, piv_s, end_s);
                    if d <= THRESHOLD_PX && best.is_none_or(|(_, bd)| d < bd) {
                        best = Some((axis, d));
                    }
                }
            }
        }
    }
    best.map(|b| b.0)
}

/// The line of sight to the gizmo. Away from the middle of the picture it differs from the way the
/// camera faces, enough to see a ring from its other side.
fn view_to(eye: Vec3, pivot: Vec3, cam_forward: Vec3) -> Vec3 {
    (pivot - eye).normalize_or(cam_forward)
}

/// +1 when turning by a positive angle about `axis` runs clockwise on screen, -1 the other way.
fn turn_sign(axis: Vec3, view: Vec3) -> f32 {
    if axis.dot(view) < 0.0 {
        -1.0
    } else {
        1.0
    }
}

fn ortho_basis(axis: Vec3) -> (Vec3, Vec3) {
    let n = axis.normalize_or(Vec3::Y);
    let helper = if n.y.abs() < 0.9 { Vec3::Y } else { Vec3::X };
    let u = n.cross(helper).normalize();
    let v = n.cross(u).normalize();
    (u, v)
}

fn dist_point_to_segment(p: Vec2, a: Vec2, b: Vec2) -> f32 {
    let ab = b - a;
    let len_sq = ab.length_squared();
    if len_sq < 1e-6 {
        return p.distance(a);
    }
    let t = ((p - a).dot(ab) / len_sq).clamp(0.0, 1.0);
    p.distance(a + ab * t)
}

fn closest_param_on_axis(
    axis_origin: Vec3,
    axis_dir: Vec3,
    ray_origin: Vec3,
    ray_dir: Vec3,
) -> Option<f32> {
    let d1 = axis_dir.normalize_or_zero();
    let d2 = ray_dir.normalize_or_zero();
    let b = d1.dot(d2);
    let denom = 1.0 - b * b;
    // sin^2 of the angle: below ~6 degrees the closest point jumps metres per pixel.
    if denom.abs() < 0.01 {
        return None;
    }
    let r = axis_origin - ray_origin;
    let t = (b * d2.dot(r) - d1.dot(r)) / denom;
    Some(t)
}

fn mat4_rotation_quat(m: Mat4) -> Quat {
    let c0 = m.x_axis.truncate().normalize_or(Vec3::X);
    let c1 = m.y_axis.truncate().normalize_or(Vec3::Y);
    let c2 = m.z_axis.truncate().normalize_or(Vec3::Z);
    Quat::from_mat3(&Mat3::from_cols(c0, c1, c2)).normalize()
}

pub fn apply_gizmo_delta_to_pose(
    skeleton: &Skeleton,
    start_pose: &[Transform],
    start_world_mats: &[Mat4],
    target_bones: &[usize],
    active_bone: usize,
    active_new_local: Transform,
    delta: GizmoDragDelta,
) -> Vec<Transform> {
    let mut out = start_pose.to_vec();
    if target_bones.len() <= 1 {
        if let Some(slot) = out.get_mut(active_bone) {
            *slot = active_new_local;
        }
        return out;
    }

    match delta {
        GizmoDragDelta::Rotate {
            axis,
            axis_world,
            signed_angle,
            space,
        } => match space {
            GizmoSpace::Local => {
                let unit = match axis {
                    GizmoAxis::X => Vec3::X,
                    GizmoAxis::Y => Vec3::Y,
                    GizmoAxis::Z => Vec3::Z,
                };
                let dq_local = Quat::from_axis_angle(unit, signed_angle);
                for &bi in target_bones {
                    if let (Some(slot), Some(&base_tf)) = (out.get_mut(bi), start_pose.get(bi)) {
                        slot.rotation = if bi == active_bone {
                            active_new_local.rotation
                        } else {
                            (base_tf.rotation * dq_local).normalize()
                        };
                    }
                }
            }
            GizmoSpace::World => {
                let world_delta = Quat::from_axis_angle(axis_world, signed_angle);
                for &bi in target_bones {
                    if let (Some(slot), Some(&base_tf)) = (out.get_mut(bi), start_pose.get(bi)) {
                        let p_world = skeleton
                            .bones
                            .get(bi)
                            .and_then(|b| b.parent)
                            .and_then(|p| start_world_mats.get(p).copied())
                            .unwrap_or(Mat4::IDENTITY);
                        let p_rot = mat4_rotation_quat(p_world);
                        slot.rotation =
                            (p_rot.inverse() * world_delta * p_rot * base_tf.rotation).normalize();
                    }
                }
            }
        },
        GizmoDragDelta::Translate { delta_world } => {
            let top = filter_top_selected_bones(skeleton, target_bones);
            for bi in top {
                if let (Some(slot), Some(&base_tf)) = (out.get_mut(bi), start_pose.get(bi)) {
                    let p_world = skeleton
                        .bones
                        .get(bi)
                        .and_then(|b| b.parent)
                        .and_then(|p| start_world_mats.get(p).copied())
                        .unwrap_or(Mat4::IDENTITY);
                    let delta_local = p_world.inverse().transform_vector3(delta_world);
                    if delta_local.is_finite() {
                        slot.translation = base_tf.translation + delta_local;
                    }
                }
            }
        }
        GizmoDragDelta::Scale { axis, factor } => {
            let top = filter_top_selected_bones(skeleton, target_bones);
            for bi in top {
                if let (Some(slot), Some(&base_tf)) = (out.get_mut(bi), start_pose.get(bi)) {
                    let mut sc = base_tf.scale;
                    match axis {
                        GizmoAxis::X => sc.x = (sc.x * factor).clamp(0.05, 10.0),
                        GizmoAxis::Y => sc.y = (sc.y * factor).clamp(0.05, 10.0),
                        GizmoAxis::Z => sc.z = (sc.z * factor).clamp(0.05, 10.0),
                    }
                    slot.scale = sc;
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use anim_core::Bone;

    fn three_bone_chain() -> Skeleton {
        Skeleton {
            bones: vec![
                Bone {
                    name: "spine_01".into(),
                    parent: None,
                    rest_local: Transform::new(Vec3::new(0.0, 1.0, 0.0), Quat::from_rotation_y(0.3), Vec3::ONE),
                    inverse_bind: Mat4::IDENTITY,
                },
                Bone {
                    name: "spine_02".into(),
                    parent: Some(0),
                    rest_local: Transform::new(Vec3::new(0.0, 0.25, 0.0), Quat::IDENTITY, Vec3::ONE),
                    inverse_bind: Mat4::IDENTITY,
                },
                Bone {
                    name: "spine_03".into(),
                    parent: Some(1),
                    rest_local: Transform::new(Vec3::new(0.0, 0.25, 0.0), Quat::IDENTITY, Vec3::ONE),
                    inverse_bind: Mat4::IDENTITY,
                },
            ],
        }
    }

    fn gesture(mode: GizmoMode, distance: f32, advance_pose: bool) -> Vec<GizmoOutcome> {
        let ctx = egui::Context::default();
        let mut state = GizmoState { mode, space: GizmoSpace::World, ..Default::default() };
        let skeleton = three_bone_chain();
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 800.0));
        let mut pose = skeleton.rest_pose();
        pose[0] = Transform::new(Vec3::Z * 0.5, Quat::IDENTITY, Vec3::ONE);
        pose[1].translation = Vec3::ZERO;
        // Radius = 0.14 * 2 world units, or 112 pixels. Hit the face-on ring at 45 degrees.
        let p = rect.center() + if mode == GizmoMode::Rotate {
            egui::vec2(79.2, 79.2)
        } else {
            egui::vec2(50.0, 0.0)
        };
        let q = p + egui::vec2(distance, 0.0);
        let mut outcomes = Vec::new();
        for (pos, button) in [(p, Some(true)), (q, None), (q, Some(false))] {
            if advance_pose && button.is_none() {
                pose[0].translation.y = 0.2;
                pose[1].translation.x = 0.1;
            }
            let world = skeleton.compute_world_matrices(&pose);
            let mut events = vec![egui::Event::PointerMoved(pos)];
            if let Some(pressed) = button {
                events.push(egui::Event::PointerButton {
                    pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default(),
                });
            }
            let mut output = ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| {
                outcomes.push(draw_and_interact_gizmo(
                    &ctx, ui.painter(), &mut state, &skeleton, &pose, &world, Mat4::IDENTITY,
                    Vec3::Z * 2.5, Vec3::ZERO, rect, Some(1),
                ));
            });
            output.textures_delta.clear();
            if advance_pose && button.is_none() {
                let drag = state.active_drag.as_ref().unwrap();
                assert_eq!(drag.parent_world, world[0]);
                assert_eq!(drag.pivot_world, world[1].transform_point3(Vec3::ZERO));
                assert_eq!(drag.start_local.translation, pose[1].translation);
                let angle = (p.y - 320.0).atan2(p.x - 440.0);
                assert!((drag.start_angle - angle).abs() < 1e-5);
            }
        }
        outcomes
    }

    #[test]
    fn gizmo_arrow_and_ring_distinguish_clicks_from_drags() {
        use GizmoOutcome::*;
        for mode in [GizmoMode::Translate, GizmoMode::Rotate] {
            for d in [2.5, 4.0] {
                let events = gesture(mode, d, false);
                assert!(matches!(events.as_slice(), [DragStarted, Idle, DragEnded { changed: false }]), "{events:?}");
            }
            let events = gesture(mode, 8.0, false);
            assert!(matches!(events.as_slice(), [DragStarted, Dragging { .. }, DragEnded { changed: true }]), "{events:?}");
        }
    }

    #[test]
    fn gizmo_drag_uses_pose_at_threshold_after_playback_advances() {
        let events = gesture(GizmoMode::Translate, 8.0, true);
        let GizmoOutcome::Dragging { new_local, .. } = events[1] else { panic!("{events:?}") };
        // 8 pixels add 0.02 to the new 0.1 position, without undoing playback.
        assert!((new_local.translation.x - 0.12).abs() < 1e-5, "{events:?}");
        let events = gesture(GizmoMode::Rotate, 8.0, true);
        assert!(matches!(events[1], GizmoOutcome::Dragging { .. }));
    }

    #[test]
    fn a_ring_at_the_edge_of_the_view_turns_with_the_mouse() {
        let cam = anim_core::OrbitCamera { yaw: 0.0, pitch: 0.0, ..Default::default() };
        let (eye, size) = (cam.eye(), Vec2::new(1600.0, 900.0));
        let vp = cam.view_proj(size.x / size.y);
        let forward = (cam.target - eye).normalize();
        for side in [-1.2_f32, 0.0, 1.2] {
            let pivot = cam.target + Vec3::X * side;
            for deg in (0..360).step_by(5) {
                let axis = Quat::from_rotation_y((deg as f32).to_radians()) * Vec3::Z;
                let view = view_to(eye, pivot, forward);
                if axis.dot((pivot - eye).normalize()).abs() < 0.2 {
                    continue; // edge-on: dragged along a line instead
                }
                let c = project_point(pivot, vp, Vec2::ZERO, size).unwrap().0;
                let (u, _) = ortho_basis(axis);
                let on_screen = |a: f32| {
                    project_point(pivot + Quat::from_axis_angle(axis, a) * u * 0.1, vp, Vec2::ZERO, size).unwrap().0 - c
                };
                let moved = on_screen(0.0).perp_dot(on_screen(0.05));
                assert_eq!(moved.signum(), turn_sign(axis, view), "pivot {side} m to the side, axis at {deg} degrees");
            }
        }
    }

    #[test]
    fn local_rotate_curls_multi_bone_chain_and_matches_active() {
        let skel = three_bone_chain();
        let start = skel.rest_pose();
        let start_w = skel.compute_world_matrices(&start);
        let angle = 0.25_f32;
        let axis_w = start_w[0].x_axis.truncate().normalize();
        let p_rot = Quat::IDENTITY;
        let world_delta = Quat::from_axis_angle(axis_w, angle);
        let mut active_new = start[0];
        active_new.rotation = (p_rot.inverse() * world_delta * p_rot * start[0].rotation).normalize();

        // Confirm local post-multiply matches world-conjugated active rotation
        let expected_local = (start[0].rotation * Quat::from_axis_angle(Vec3::X, angle)).normalize();
        assert!(active_new.rotation.dot(expected_local).abs() > 0.99999);

        let next = apply_gizmo_delta_to_pose(
            &skel,
            &start,
            &start_w,
            &[0, 1, 2],
            0,
            active_new,
            GizmoDragDelta::Rotate {
                axis: GizmoAxis::X,
                axis_world: axis_w,
                signed_angle: angle,
                space: GizmoSpace::Local,
            },
        );
        for bi in 0..3 {
            let exp = (start[bi].rotation * Quat::from_axis_angle(Vec3::X, angle)).normalize();
            assert!(next[bi].rotation.dot(exp).abs() > 0.99999);
        }
    }

    #[test]
    fn multi_bone_translate_moves_chain_without_double_offset() {
        let skel = three_bone_chain();
        let start = skel.rest_pose();
        let start_w = skel.compute_world_matrices(&start);
        let delta_w = Vec3::new(0.3, 0.2, -0.1);
        let mut active_new = start[0];
        active_new.translation += delta_w;

        let next = apply_gizmo_delta_to_pose(
            &skel,
            &start,
            &start_w,
            &[0, 1, 2],
            0,
            active_new,
            GizmoDragDelta::Translate {
                delta_world: delta_w,
            },
        );
        let next_w = skel.compute_world_matrices(&next);
        for bi in 0..3 {
            let before = start_w[bi].transform_point3(Vec3::ZERO);
            let after = next_w[bi].transform_point3(Vec3::ZERO);
            assert!(
                ((after - before) - delta_w).length() < 1e-4,
                "bone {bi} shifted by {:?}, expected {:?}",
                after - before,
                delta_w
            );
        }
    }
}
