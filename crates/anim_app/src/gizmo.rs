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

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum GizmoSpace {
    #[default]
    Local,
    World,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct GizmoSpaces {
    rotate: GizmoSpace,
    translate: GizmoSpace,
    scale: GizmoSpace,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum SnapPreset {
    Small,
    #[default]
    Medium,
    Large,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct SnapSetting {
    pub enabled: bool,
    pub preset: SnapPreset,
}

#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct GizmoSettings {
    pub gizmo_scale_mul: f32,
    pub fine_mul: f32,
    pub rotate: SnapSetting,
    pub translate: SnapSetting,
    pub scale: SnapSetting,
}

impl Default for GizmoSettings {
    fn default() -> Self {
        Self {
            gizmo_scale_mul: 1.0,
            fine_mul: 0.2,
            rotate: SnapSetting::default(),
            translate: SnapSetting::default(),
            scale: SnapSetting::default(),
        }
    }
}

impl GizmoMode {
    // Display units: degrees, centimetres and change in scale factor.
    pub fn snap_values(self) -> [f32; 3] {
        match self {
            Self::Rotate => [5.0, 15.0, 45.0],
            Self::Translate => [1.0, 5.0, 10.0],
            Self::Scale => [0.05, 0.1, 0.25],
        }
    }
}

impl GizmoSettings {
    pub fn set_all_snaps(&mut self, enabled: bool) {
        self.rotate.enabled = enabled;
        self.translate.enabled = enabled;
        self.scale.enabled = enabled;
    }

    fn snap_step(self, mode: GizmoMode, keys: egui::Modifiers) -> Option<f32> {
        let snap = match mode {
            GizmoMode::Rotate => self.rotate,
            GizmoMode::Translate => self.translate,
            GizmoMode::Scale => self.scale,
        };
        if keys.shift || snap.enabled == keys.ctrl {
            return None;
        }
        let step = mode.snap_values()[snap.preset as usize];
        Some(match mode {
            GizmoMode::Rotate => step.to_radians(),
            GizmoMode::Translate => step / 100.0,
            GizmoMode::Scale => step,
        })
    }
}

// All handles supply a scalar in radians, metres, or change in scale factor.
// Keep unsnapped travel between frames, but start a new grid at the displayed
// value when switching precision or snap. A modifier alone never moves a bone.
#[derive(Debug, Clone, Default)]
struct DragMotion {
    last_sample: f32,
    origin: f32,
    travel: f32,
    applied: f32,
    step: Option<f32>,
}

impl DragMotion {
    fn advance(&mut self, sample: f32, circular: bool, speed: f32, step: Option<f32>, bounds: (f32, f32)) -> f32 {
        if !sample.is_finite() {
            return self.applied;
        }
        let mut delta = sample - self.last_sample;
        self.last_sample = sample;
        if circular && delta.abs() > std::f32::consts::PI {
            delta -= delta.signum() * std::f32::consts::TAU;
        }
        if self.step != step {
            self.origin = self.applied;
            self.travel = 0.0;
            self.step = step;
        }
        self.travel += delta * speed;
        let offset = step.map_or(self.travel, |s| (self.travel / s).round() * s);
        let value = self.origin + offset;
        self.applied = value.clamp(bounds.0, bounds.1);
        if self.applied != value {
            self.origin = self.applied;
            self.travel = 0.0;
        }
        self.applied
    }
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
    // Frozen at drag start so changes in the preview cannot change the projection.
    scale_weights: Option<Vec3>,
    pub start_mouse: egui::Pos2,
    pub start_angle: f32,
    /// `None` while the axis pointed at the camera when the drag began; set on the first usable frame.
    pub start_ray_param: Option<f32>,
    motion: DragMotion,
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
        /// None scales only the named local component.
        world_axis: Option<Vec3>,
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
    pub spaces: GizmoSpaces,
    pub settings: GizmoSettings,
    pub active_drag: Option<ActiveDrag>,
    /// A joint limit stopped the turn on the last frame of this drag: the rings show red.
    pub limit_hit: bool,
}

impl Default for GizmoState {
    fn default() -> Self {
        Self {
            mode: GizmoMode::Rotate,
            spaces: GizmoSpaces::default(),
            settings: GizmoSettings::default(),
            active_drag: None,
            limit_hit: false,
        }
    }
}

const DRAG_THRESHOLD_PX: f32 = 4.0;

impl GizmoState {
    pub fn space_for(&self, mode: GizmoMode) -> GizmoSpace {
        match mode {
            GizmoMode::Rotate => self.spaces.rotate,
            GizmoMode::Translate => self.spaces.translate,
            GizmoMode::Scale => self.spaces.scale,
        }
    }

    pub fn active_space(&self) -> GizmoSpace {
        self.space_for(self.mode)
    }

    pub fn set_space_for(&mut self, mode: GizmoMode, space: GizmoSpace) {
        match mode {
            GizmoMode::Rotate => self.spaces.rotate = space,
            GizmoMode::Translate => self.spaces.translate = space,
            GizmoMode::Scale => self.spaces.scale = space,
        }
    }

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

    let space = state.active_space();
    let axes: [(GizmoAxis, Vec3); 3] = match space {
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

    let gizmo_scale = ((cam_eye - pivot_world).length() * 0.14).clamp(0.06, 0.8)
        * state.settings.gizmo_scale_mul.clamp(0.5, 2.0);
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
            scale_weights: (state.mode == GizmoMode::Scale && space == GizmoSpace::World)
                .then(|| world_scale_weights(skeleton, local_pose, bone_idx, axis_world)),
            start_mouse: mpos,
            start_angle,
            start_ray_param,
            motion: DragMotion::default(),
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
        let keys = ctx.input(|i| i.modifiers);
        let speed = if keys.shift { state.settings.fine_mul.clamp(0.05, 0.95) } else { 1.0 };
        let step = state.settings.snap_step(state.mode, keys);
        let mut new_local = drag.start_local;
        let delta = match state.mode {
            GizmoMode::Rotate => {
                let mut sample = drag.motion.last_sample;
                if let Some((dir, radius_px)) = drag.edge_on {
                    // Rotating by +a moves the ring's near side along -dir on screen.
                    let moved = Vec2::new(mpos.x - drag.start_mouse.x, mpos.y - drag.start_mouse.y);
                    sample = -moved.dot(dir) / radius_px.max(1.0);
                } else if let Some((piv_s, _)) = project_point(drag.pivot_world, view_proj, rmin, rsize) {
                    let cur_ang = (mpos.y - piv_s.y).atan2(mpos.x - piv_s.x);
                    let view = view_to(cam_eye, drag.pivot_world, cam_forward);
                    sample = (cur_ang - drag.start_angle) * turn_sign(drag.axis_world, view);
                }
                let signed_angle = drag.motion.advance(
                    sample, drag.edge_on.is_none(), speed, step, (f32::MIN, f32::MAX),
                );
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
                    space,
                }
            }
            GizmoMode::Translate => {
                // Frames where the axis lines up with the view ray keep the last move instead of
                // snapping back to the start.
                let mut sample = drag.motion.last_sample;
                let cursor_v = Vec2::new(mpos.x, mpos.y);
                if let Some((ro, rd)) = screen_ray(cursor_v, rmin, rsize, view_proj) {
                    if let Some(t) = closest_param_on_axis(drag.pivot_world, drag.axis_world, ro, rd) {
                        let start = *drag.start_ray_param.get_or_insert(t);
                        sample = t - start;
                    }
                }
                let reach = (cam_eye - drag.pivot_world).length().max(1.0) * 4.0;
                let distance = drag.motion.advance(sample, false, speed, step, (-reach, reach));
                let mut delta_world = drag.axis_world * distance;
                let delta_local = drag.parent_world.inverse().transform_vector3(delta_world);
                if delta_local.is_finite() {
                    new_local.translation = drag.start_local.translation + delta_local;
                } else {
                    delta_world = Vec3::ZERO;
                }
                GizmoDragDelta::Translate { delta_world }
            }
            GizmoMode::Scale => {
                let mut sample = drag.motion.last_sample;
                if let (Some((p0, _)), Some((p1, _))) = (
                    project_point(drag.pivot_world, view_proj, rmin, rsize),
                    project_point(drag.pivot_world + drag.axis_world * gizmo_scale, view_proj, rmin, rsize),
                ) {
                    let axis_s = (p1 - p0).normalize_or(Vec2::X);
                    let delta_px =
                        Vec2::new(mpos.x - drag.start_mouse.x, mpos.y - drag.start_mouse.y)
                            .dot(axis_s);
                    sample = delta_px * 0.008;
                }
                let factor = 1.0 + drag.motion.advance(sample, false, speed, step, (-0.95, 9.0));
                new_local.scale = scaled_components(drag.start_local.scale, drag.axis, drag.scale_weights, factor);
                GizmoDragDelta::Scale {
                    axis: drag.axis,
                    world_axis: drag.scale_weights.map(|_| drag.axis_world),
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

pub(super) fn mat4_rotation_quat(m: Mat4) -> Quat {
    let c0 = m.x_axis.truncate().normalize_or(Vec3::X);
    let c1 = m.y_axis.truncate().normalize_or(Vec3::Y);
    let c2 = m.z_axis.truncate().normalize_or(Vec3::Z);
    Quat::from_mat3(&Mat3::from_cols(c0, c1, c2)).normalize()
}

// Compose rotations only: non-uniform parent scales can shear the world matrix.
pub(super) fn world_rotation(skeleton: &Skeleton, pose: &[Transform], mut bi: usize) -> Quat {
    let mut rotation = Quat::IDENTITY;
    while let Some(bone) = skeleton.bones.get(bi) {
        rotation = pose.get(bi).unwrap_or(&bone.rest_local).rotation * rotation;
        let Some(parent) = bone.parent.filter(|&p| p < bi) else { break };
        bi = parent;
    }
    rotation
}

// Inverse rotation gives the three dot products with the bone's world axes.
pub(super) fn world_scale_weights(skeleton: &Skeleton, pose: &[Transform], bi: usize, axis_world: Vec3) -> Vec3 {
    let rotation = world_rotation(skeleton, pose, bi);
    let norm = rotation.length();
    if !norm.is_finite() || norm <= f32::EPSILON {
        return Vec3::ZERO;
    }
    let projection = (rotation / norm).conjugate() * axis_world.normalize_or_zero();
    let weights = projection * projection;
    let sum = weights.element_sum();
    if sum.is_finite() && sum > f32::EPSILON { weights / sum } else { Vec3::ZERO }
}

pub(super) fn scaled_components(mut start: Vec3, axis: GizmoAxis, weights: Option<Vec3>, factor: f32) -> Vec3 {
    if !factor.is_finite() || factor <= 0.0 || factor == 1.0 {
        return start;
    }
    let weights = weights.unwrap_or_else(|| {
        let mut local = Vec3::ZERO;
        local[axis.index()] = 1.0;
        local
    });
    for i in 0..3 {
        if weights[i] <= f32::EPSILON || start[i] == 0.0 {
            continue;
        }
        let scaled = start[i] * factor.powf(weights[i]);
        if scaled != start[i] {
            start[i] = scaled.abs().clamp(0.05, 10.0).copysign(start[i]);
        }
    }
    start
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
        GizmoDragDelta::Scale { axis, world_axis, factor } => {
            let top = filter_top_selected_bones(skeleton, target_bones);
            for bi in top {
                if let (Some(slot), Some(&base_tf)) = (out.get_mut(bi), start_pose.get(bi)) {
                    let weights = world_axis.map(|a| world_scale_weights(skeleton, start_pose, bi, a));
                    slot.scale = scaled_components(base_tf.scale, axis, weights, factor);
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
            fbx_frames: false,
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
        drag_x(mode, GizmoSpace::World, Quat::IDENTITY, egui::Vec2::X, distance, advance_pose)
    }

    fn drag_x(mode: GizmoMode, space: GizmoSpace, rotation: Quat, direction: egui::Vec2,
              distance: f32, advance_pose: bool) -> Vec<GizmoOutcome> {
        let mut state = GizmoState { mode, ..Default::default() };
        state.set_space_for(mode, space);
        // Radius = 0.14 * 2 world units, or 112 pixels. Hit the face-on ring at 45 degrees.
        let p = egui::pos2(400.0, 400.0) + if mode == GizmoMode::Rotate {
            egui::vec2(79.2, 79.2)
        } else {
            direction * 50.0
        };
        drag_frames(state, rotation, p, &[(p + direction * distance, Default::default())], advance_pose)
    }

    fn drag_frames(mut state: GizmoState, rotation: Quat, p: egui::Pos2,
                   moves: &[(egui::Pos2, egui::Modifiers)], advance_pose: bool) -> Vec<GizmoOutcome> {
        let ctx = egui::Context::default();
        let skeleton = three_bone_chain();
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 800.0));
        let mut pose = skeleton.rest_pose();
        pose[0] = Transform::new(Vec3::Z * 0.5, Quat::IDENTITY, Vec3::ONE);
        pose[1].translation = Vec3::ZERO;
        pose[1].rotation = rotation;
        let mut outcomes = Vec::new();
        let press = std::iter::once((p, moves[0].1, Some(true)));
        let release = std::iter::once((moves.last().unwrap().0, moves.last().unwrap().1, Some(false)));
        for (pos, modifiers, button) in press.chain(moves.iter().map(|&(pos, mods)| (pos, mods, None))).chain(release) {
            if advance_pose && button.is_none() {
                pose[0].translation.y = 0.2;
                pose[1].translation.x = 0.1;
            }
            let world = skeleton.compute_world_matrices(&pose);
            let mut events = vec![egui::Event::ModifiersChanged(modifiers), egui::Event::PointerMoved(pos)];
            if let Some(pressed) = button {
                events.push(egui::Event::PointerButton {
                    pos, button: egui::PointerButton::Primary, pressed, modifiers,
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

    // Exercise real hit testing and successive pointer events, in units of the middle preset.
    fn check_drag_steps(mode: GizmoMode, snap: bool, frames: &[(f32, egui::Modifiers, f32)]) {
        let mut state = GizmoState { mode, ..Default::default() };
        state.settings.set_all_snaps(snap);
        let position = |steps: f32| {
            let center = egui::pos2(400.0, 400.0);
            match mode {
                GizmoMode::Rotate => {
                    let angle = (45.0 - 15.0 * steps).to_radians();
                    center + egui::vec2(angle.cos(), angle.sin()) * 112.0
                }
                GizmoMode::Translate => center + egui::vec2(50.0 + 20.0 * steps, 0.0),
                GizmoMode::Scale => center + egui::vec2(50.0 + 12.5 * steps, 0.0),
            }
        };
        let moves: Vec<_> = frames.iter().map(|&(s, keys, _)| (position(s), keys)).collect();
        let results = drag_frames(state, Quat::IDENTITY, position(0.0), &moves, false);
        let mut last = None;
        for (i, &(s, _, expected)) in frames.iter().enumerate() {
            let GizmoOutcome::Dragging { delta, .. } = results[i + 1] else { panic!("{results:?}") };
            let actual = match delta {
                GizmoDragDelta::Rotate { signed_angle, .. } => signed_angle.to_degrees() / 15.0,
                GizmoDragDelta::Translate { delta_world } => delta_world.x / 0.05,
                GizmoDragDelta::Scale { factor, .. } => (factor - 1.0) / 0.1,
            };
            assert!((actual - expected).abs() < 1e-5, "{mode:?} frame {i}: {actual} vs {expected}");
            if i > 0 && frames[i - 1].0 == s {
                assert_eq!(last, Some(actual), "modifier jump in {mode:?}");
            }
            last = Some(actual);
        }
    }

    #[test]
    fn shift_scales_only_subsequent_motion_in_every_tool() {
        use egui::Modifiers as M;
        for mode in [GizmoMode::Rotate, GizmoMode::Translate, GizmoMode::Scale] {
            check_drag_steps(mode, false, &[(1.0, M::SHIFT, 0.2)]);
            check_drag_steps(mode, false, &[
                (1.0, M::NONE, 1.0), (1.0, M::SHIFT, 1.0), (2.0, M::SHIFT, 1.2),
                (2.0, M::NONE, 1.2), (3.0, M::NONE, 2.2),
            ]);
        }
    }

    #[test]
    fn snap_inverts_with_ctrl_and_shift_always_bypasses_it() {
        use egui::Modifiers as M;
        for mode in [GizmoMode::Rotate, GizmoMode::Translate, GizmoMode::Scale] {
            check_drag_steps(mode, true, &[
                (0.7, M::NONE, 1.0), (0.7, M::SHIFT, 1.0), (1.7, M::SHIFT, 1.2),
                (1.7, M::NONE, 1.2), (2.4, M::NONE, 2.2), (2.4, M::CTRL, 2.2),
                (2.6, M::CTRL, 2.4), (2.6, M::NONE, 2.4), (3.3, M::NONE, 3.4),
            ]);
            check_drag_steps(mode, false, &[
                (-0.7, M::CTRL, -1.0), (-0.7, M::CTRL | M::SHIFT, -1.0),
                (-1.7, M::CTRL | M::SHIFT, -1.2), (-1.7, M::NONE, -1.2),
            ]);
        }
    }

    #[test]
    fn handle_size_also_changes_the_hit_area() {
        for (size, hit) in [(0.5, false), (1.0, false), (2.0, true)] {
            let mut state = GizmoState { mode: GizmoMode::Translate, ..Default::default() };
            state.settings.gizmo_scale_mul = size;
            let events = drag_frames(state, Quat::IDENTITY, egui::pos2(560.0, 400.0),
                                     &[(egui::pos2(580.0, 400.0), Default::default())], false);
            assert_eq!(matches!(events[0], GizmoOutcome::DragStarted), hit);
        }
    }

    #[test]
    fn gizmo_spaces_survive_tool_switches() {
        use GizmoMode::*;
        use GizmoSpace::*;
        let mut state = GizmoState::default();
        state.set_space_for(Rotate, Local);
        state.set_space_for(Translate, World);
        state.set_space_for(Scale, World);
        for mode in [Scale, Rotate, Translate, Rotate, Scale] {
            state.mode = mode;
            assert_eq!(state.active_space(), if mode == Rotate { Local } else { World });
        }
        state.set_space_for(Scale, Local);
        assert_eq!(state.space_for(Translate), World);
    }

    #[test]
    fn rotated_bone_scale_drag_uses_world_or_local_x_handle() {
        let rotation = Quat::from_rotation_z(std::f32::consts::FRAC_PI_2);
        for (space, direction, expected) in [
            (GizmoSpace::World, egui::Vec2::X, Vec3::new(1.0, 2.0, 1.0)),
            (GizmoSpace::Local, -egui::Vec2::Y, Vec3::new(2.0, 1.0, 1.0)),
        ] {
            let events = drag_x(GizmoMode::Scale, space, rotation, direction, 125.0, false);
            let GizmoOutcome::Dragging { new_local, delta: GizmoDragDelta::Scale { axis: GizmoAxis::X, .. }, .. }
                = events[1] else { panic!("{events:?}") };
            assert!(new_local.scale.abs_diff_eq(expected, 1e-6), "{events:?}");
        }
    }

    #[test]
    fn world_scale_distributes_over_rotated_axes_and_reverses() {
        let skel = three_bone_chain();
        let mut pose = skel.rest_pose();
        pose[0].rotation = Quat::from_rotation_z(std::f32::consts::FRAC_PI_4);
        pose[0].scale = Vec3::new(2.0, 1.0, 3.0);
        let weights = world_scale_weights(&skel, &pose, 1, Vec3::X);
        assert!(weights.abs_diff_eq(Vec3::new(0.5, 0.5, 0.0), 1e-6));
        let apply = |s, f| scaled_components(s, GizmoAxis::X, Some(weights), f);
        let scaled = apply(Vec3::ONE, 4.0);
        assert!(scaled.abs_diff_eq(Vec3::new(2.0, 2.0, 1.0), 1e-6));
        assert!(apply(scaled, 0.25).abs_diff_eq(Vec3::ONE, 1e-6));
        assert_eq!(apply(Vec3::new(9.0, 9.0, 0.01), 4.0), Vec3::new(10.0, 10.0, 0.01));
        for axis in [Vec3::ZERO, Vec3::NAN] {
            assert_eq!(world_scale_weights(&skel, &pose, 1, axis), Vec3::ZERO);
        }
        assert_eq!(apply(Vec3::ONE, f32::NAN), Vec3::ONE);
    }

    #[test]
    fn scaling_preserves_mirrored_sign_and_untouched_components() {
        let start = Vec3::new(-8.0, 0.001, -12.0);
        let w = Some(Vec3::new(1.0, 1e-12, 0.0));
        assert_eq!(scaled_components(start, GizmoAxis::X, w, 1.0), start);
        assert_eq!(scaled_components(start, GizmoAxis::X, w, 2.0), Vec3::new(-10.0, 0.001, -12.0));
        assert_eq!(scaled_components(start, GizmoAxis::X, None, 0.5), Vec3::new(-4.0, 0.001, -12.0));
        assert_eq!(scaled_components(-Vec3::X * 0.06, GizmoAxis::X, w, 0.5).x, -0.05);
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
