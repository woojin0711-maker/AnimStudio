use anim_core::{project_point, screen_ray, Skeleton, Transform};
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
    pub start_ray_param: f32,
    pub dirty: bool,
}

#[derive(Debug, Clone, Copy)]
pub enum GizmoOutcome {
    Idle,
    DragStarted,
    Dragging { bone_index: usize, new_local: Transform },
    DragEnded { changed: bool },
}

pub struct GizmoState {
    pub mode: GizmoMode,
    pub space: GizmoSpace,
    pub active_drag: Option<ActiveDrag>,
}

impl Default for GizmoState {
    fn default() -> Self {
        Self {
            mode: GizmoMode::Rotate,
            space: GizmoSpace::Local,
            active_drag: None,
        }
    }
}

impl GizmoState {
    pub fn is_dragging(&self) -> bool {
        self.active_drag.is_some()
    }
}

pub fn draw_control_points(
    painter: &egui::Painter,
    skeleton: &Skeleton,
    world_mats: &[Mat4],
    view_proj: Mat4,
    viewport_rect: egui::Rect,
    selected_bone: Option<usize>,
) {
    let rmin = Vec2::new(viewport_rect.min.x, viewport_rect.min.y);
    let rsize = Vec2::new(viewport_rect.width(), viewport_rect.height());

    for (i, bone) in skeleton.bones.iter().enumerate() {
        let Some(wm) = world_mats.get(i) else {
            continue;
        };
        let pos = wm.transform_point3(Vec3::ZERO);
        let Some((sp, _)) = project_point(pos, view_proj, rmin, rsize) else {
            continue;
        };
        let center = egui::pos2(sp.x, sp.y);
        if !viewport_rect.contains(center) {
            continue;
        }
        let is_sel = selected_bone == Some(i);
        let major = is_major_bone(&bone.name);
        if is_sel {
            painter.circle_filled(center, 7.0, egui::Color32::from_rgb(255, 168, 38));
            painter.circle_stroke(
                center,
                7.5,
                egui::Stroke::new(1.5, egui::Color32::WHITE),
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

fn is_major_bone(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    n.contains("pelvis")
        || n.contains("hips")
        || n.contains("spine")
        || n.contains("chest")
        || n.contains("head")
        || n.contains("hand")
        || n.contains("foot")
        || n.contains("wrist")
        || n.contains("ankle")
        || n.contains("clavicle")
        || n.contains("shoulder")
        || n == "root"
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

    let axes: [(GizmoAxis, Vec3); 3] = match state.space {
        GizmoSpace::World => [
            (GizmoAxis::X, Vec3::X),
            (GizmoAxis::Y, Vec3::Y),
            (GizmoAxis::Z, Vec3::Z),
        ],
        GizmoSpace::Local => [
            (GizmoAxis::X, bone_world.x_axis.truncate().normalize_or(Vec3::X)),
            (GizmoAxis::Y, bone_world.y_axis.truncate().normalize_or(Vec3::Y)),
            (GizmoAxis::Z, bone_world.z_axis.truncate().normalize_or(Vec3::Z)),
        ],
    };

    let gizmo_scale = ((cam_eye - pivot_world).length() * 0.14).clamp(0.06, 0.8);
    let pointer_pos = ctx.input(|i| i.pointer.interact_pos());
    let primary_pressed = ctx.input(|i| i.pointer.primary_pressed());
    let primary_down = ctx.input(|i| i.pointer.primary_down());

    // Continue active drag if one is in progress
    if let Some(drag) = &mut state.active_drag {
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
            view_proj,
            rmin,
            rsize,
        );

        let mut new_local = drag.start_local;
        match state.mode {
            GizmoMode::Rotate => {
                if let Some((piv_s, _)) = project_point(drag.pivot_world, view_proj, rmin, rsize) {
                    let cur_ang = (mpos.y - piv_s.y).atan2(mpos.x - piv_s.x);
                    let mut d_ang = cur_ang - drag.start_angle;
                    while d_ang > std::f32::consts::PI {
                        d_ang -= std::f32::consts::TAU;
                    }
                    while d_ang < -std::f32::consts::PI {
                        d_ang += std::f32::consts::TAU;
                    }
                    let sign = if drag.axis_world.dot(cam_forward) < 0.0 {
                        -1.0
                    } else {
                        1.0
                    };
                    let world_delta = Quat::from_axis_angle(drag.axis_world, d_ang * sign);
                    let parent_rot = mat4_rotation_quat(drag.parent_world);
                    new_local.rotation =
                        (parent_rot.inverse() * world_delta * parent_rot * drag.start_local.rotation)
                            .normalize();
                }
            }
            GizmoMode::Translate => {
                let cursor_v = Vec2::new(mpos.x, mpos.y);
                if let Some((ro, rd)) = screen_ray(cursor_v, rmin, rsize, view_proj) {
                    if let Some(t) =
                        closest_param_on_axis(drag.pivot_world, drag.axis_world, ro, rd)
                    {
                        let delta_w = drag.axis_world * (t - drag.start_ray_param);
                        let delta_local = drag.parent_world.inverse().transform_vector3(delta_w);
                        if delta_local.is_finite() {
                            new_local.translation = drag.start_local.translation + delta_local;
                        }
                    }
                }
            }
            GizmoMode::Scale => {
                if let (Some((p0, _)), Some((p1, _))) = (
                    project_point(drag.pivot_world, view_proj, rmin, rsize),
                    project_point(drag.pivot_world + drag.axis_world * gizmo_scale, view_proj, rmin, rsize),
                ) {
                    let axis_s = (p1 - p0).normalize_or(Vec2::X);
                    let delta_px =
                        Vec2::new(mpos.x - drag.start_mouse.x, mpos.y - drag.start_mouse.y)
                            .dot(axis_s);
                    let factor = (1.0 + delta_px * 0.008).clamp(0.05, 10.0);
                    let mut sc = drag.start_local.scale;
                    match drag.axis {
                        GizmoAxis::X => sc.x = (sc.x * factor).clamp(0.05, 10.0),
                        GizmoAxis::Y => sc.y = (sc.y * factor).clamp(0.05, 10.0),
                        GizmoAxis::Z => sc.z = (sc.z * factor).clamp(0.05, 10.0),
                    }
                    new_local.scale = sc;
                }
            }
        }

        if (mpos - drag.start_mouse).length() > 0.5 {
            drag.dirty = true;
        }
        return GizmoOutcome::Dragging {
            bone_index: bone_idx,
            new_local,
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
        view_proj,
        rmin,
        rsize,
    );

    if primary_pressed {
        if let (Some(axis), Some(mpos)) = (hovered_axis, pointer_pos) {
            let axis_world = axes[axis.index()].1;
            let start_angle = project_point(pivot_world, view_proj, rmin, rsize)
                .map(|(ps, _)| (mpos.y - ps.y).atan2(mpos.x - ps.x))
                .unwrap_or(0.0);
            let start_ray_param = screen_ray(Vec2::new(mpos.x, mpos.y), rmin, rsize, view_proj)
                .and_then(|(ro, rd)| closest_param_on_axis(pivot_world, axis_world, ro, rd))
                .unwrap_or(0.0);

            state.active_drag = Some(ActiveDrag {
                bone_index: bone_idx,
                axis,
                axis_world,
                pivot_world,
                parent_world,
                start_local: cur_local,
                start_mouse: mpos,
                start_angle,
                start_ray_param,
                dirty: false,
            });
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
    view_proj: Mat4,
    rmin: Vec2,
    rsize: Vec2,
) {
    match mode {
        GizmoMode::Rotate => {
            const SEGMENTS: usize = 48;
            for &(axis, dir) in axes {
                let is_active = active_axis == Some(axis);
                let col = axis.base_color(is_active);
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
    if denom.abs() < 1e-4 {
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
