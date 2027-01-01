//! W00 reference metrics and FBX/project round-trip delivery verification.
//!
//! All metrics follow the definitions in `docs/동작품질_작업명세서.md` §3:
//! - Transition angular velocity discontinuity (`deg/s`), antipodal-safe (`q` vs `-q` = 0).
//! - Tangential foot slide (`mm` + `% leg length`) and floor penetration (`mm`), supporting
//!   in-place virtual ground velocity, toe/heel pivots, and multi-leg rigs.
//! - World grip error (`mm`) between designated hand grip point and prop local grip point.
//! - Support-polygon CoM balance excursion (`mm`), excluding airborne frames.
//! - FBX / project round-trip world delivery error (`mm`, `deg`) on every frame plus
//!   quarter-frame sub-samples within ±2 frames of contacts, hits, and transition boundaries.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use glam::{Mat4, Quat, Vec2, Vec3};
use serde::{Deserialize, Serialize};

use serde_json::Value;

use crate::anatomy::physical_metres_per_unit;
use crate::io::{anim_only_model, export_fbx, load_clips_for_skeleton, FbxPreset};
use crate::layer::LayerStack;
use crate::limbs::read_body;
use crate::mesh::Model;
use crate::motion_ops::{
    bone_for_role, detect_foot_plants, AttachedProp, AutoFootLockConfig, DetectedFootPlant,
};
use crate::pose_tools::compute_com_and_support;
use crate::skeleton::{Skeleton, Transform};

/// Shared ground reference plane (flat by default, or inclined when an active `Quality: Slope Warp`
/// layer is present on the stack) so `SlopeWarp`, `Stride`, and W00/W02 foot metrics agree identically.
#[derive(Debug, Clone, Copy)]
pub(crate) struct GroundPlane {
    pub floor_y: f32,
    pub slope_deg: f32,
    pub slope_dir_deg: f32,
    pub pelvis_bone: Option<usize>,
}

impl GroundPlane {
    pub fn flat(floor_y: f32) -> Self {
        Self {
            floor_y,
            slope_deg: 0.0,
            slope_dir_deg: 0.0,
            pelvis_bone: None,
        }
    }

    pub fn from_stack(skeleton: &Skeleton, stack: &LayerStack, fallback_floor_y: f32) -> Self {
        let slope_layer = stack.layers.iter().find(|l| {
            l.enabled
                && l.managed_quality.as_deref() == Some(super::QualityOp::SlopeWarp.as_str())
        });
        if let Some(params) = slope_layer.and_then(|l| l.managed_quality_params.as_ref()) {
            let slope_deg = params
                .get("slope_deg")
                .and_then(Value::as_f64)
                .unwrap_or(0.0) as f32;
            let slope_dir_deg = params
                .get("slope_dir_deg")
                .and_then(Value::as_f64)
                .unwrap_or(0.0) as f32;
            let floor_y = params
                .get("floor_y")
                .and_then(Value::as_f64)
                .map_or(fallback_floor_y, |v| v as f32);
            if slope_deg.is_finite()
                && slope_dir_deg.is_finite()
                && floor_y.is_finite()
                && slope_deg.abs() > 1e-4
            {
                return Self {
                    floor_y,
                    slope_deg,
                    slope_dir_deg,
                    pelvis_bone: super::find_pelvis_or_root_bone(skeleton),
                };
            }
        }
        Self::flat(fallback_floor_y)
    }

    pub fn is_inclined(&self) -> bool {
        self.slope_deg.abs() > 1e-4
    }

    pub fn uphill_xz(&self) -> Vec2 {
        let dir_rad = self.slope_dir_deg.to_radians();
        Vec2::new(dir_rad.sin(), dir_rad.cos()).normalize_or(Vec2::Y)
    }

    /// Ground height at world `(x, z)` matching `run_slope_warp`'s pelvis-referenced inclined plane.
    pub fn surface_y_at(&self, wm: &[Mat4], x: f32, z: f32) -> f32 {
        if !self.is_inclined() {
            return self.floor_y;
        }
        let ref_xz = self
            .pelvis_bone
            .and_then(|p| wm.get(p))
            .map_or(Vec2::ZERO, |m| Vec2::new(m.w_axis.x, m.w_axis.z));
        let along = Vec2::new(x - ref_xz.x, z - ref_xz.y).dot(self.uphill_xz());
        self.floor_y + along * self.slope_deg.to_radians().tan()
    }

    /// Unit surface normal of the ground plane (`Vec3::Y` when flat).
    pub fn normal(&self) -> Vec3 {
        if !self.is_inclined() {
            return Vec3::Y;
        }
        let u = self.uphill_xz();
        let s = self.slope_deg.to_radians();
        Vec3::new(-u.x * s.sin(), s.cos(), -u.y * s.sin()).normalize()
    }

    /// Vertical ankle-to-sole offset for `foot_bone` in rest pose.
    /// When flat, preserves `(rest_y - floor_y)` directly; when inclined, accounts for `SlopeWarp`
    /// having already aligned rest ground height to `floor_y`.
    pub fn sole_offset_for(
        &self,
        skeleton: &Skeleton,
        rest_w: &[Mat4],
        foot_bone: usize,
    ) -> f32 {
        if self.is_inclined() {
            if let Some(tb) = find_toe_child_bone(skeleton, foot_bone) {
                (rest_w[foot_bone].w_axis.y - rest_w[tb].w_axis.y).clamp(0.0, 0.25)
            } else {
                0.0
            }
        } else {
            (rest_w[foot_bone].w_axis.y - self.floor_y).clamp(0.0, 0.25)
        }
    }
}

/// Evaluates `prop`'s world matrix at `(clip_index, time_sec)`, honoring animated `prop.tracks`.
/// When `clip_index` is `None`, falls back to the first root prop track (if any) or static `local_offset`.
pub fn prop_world_matrix_at(
    bone_world_mats: &[Mat4],
    prop: &AttachedProp,
    clip_index: Option<usize>,
    time_sec: f64,
) -> Mat4 {
    let socket_w = bone_world_mats
        .get(prop.socket_bone)
        .copied()
        .unwrap_or(Mat4::IDENTITY);
    let offset = prop
        .tracks
        .iter()
        .find(|tr| tr.bone.is_none() && clip_index.map_or(true, |ci| tr.clip == ci))
        .and_then(|tr| crate::motion_ops::PropTrack::sample_keys(&tr.keys, time_sec))
        .unwrap_or(prop.local_offset);
    socket_w * offset.to_mat4()
}

/// Returns `(tip_prop_local, butt_prop_local)` in the prop's own mesh-local space (before
/// `prop.local_offset` / `prop.tracks`), so multiplying by `prop_world_matrix_at` applies the
/// socket transform exactly once.
pub fn prop_local_ends(prop: &AttachedProp) -> (Vec3, Vec3) {
    let (lo, hi) = prop.model.compute_bounds();
    let size = prop.tip_end.map_or(hi - lo, Vec3::abs);
    let axis = if size.x >= size.y && size.x >= size.z {
        Vec3::X
    } else if size.y >= size.z {
        Vec3::Y
    } else {
        Vec3::Z
    };
    let mid = (lo + hi) * 0.5;
    let flat = mid - axis * mid.dot(axis);
    let (a, b) = (hi.dot(axis), lo.dot(axis));
    let (tip, butt) = if prop.tip_end.map_or(a.abs() >= b.abs(), |d| d.dot(axis) > 0.) {
        (a, b)
    } else {
        (b, a)
    };
    (flat + axis * tip, flat + axis * butt)
}

/// Uniform verdict for W00 metric records.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MetricVerdict {
    Pass,
    Warn,
    Fail,
    Skipped,
}

/// Standard metric row matching `동작품질_작업명세서.md` §3.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MetricRecord {
    pub case_id: String,
    pub clip: String,
    pub fps: f32,
    pub stage: String,
    pub metric: String,
    pub unit: String,
    pub sample_count: usize,
    pub mean: Option<f64>,
    pub p95: Option<f64>,
    pub max: Option<f64>,
    pub worst_time_s: Option<f64>,
    pub skipped_reason: Option<String>,
    pub verdict: MetricVerdict,
}

impl MetricRecord {
    pub fn skipped(
        case_id: impl Into<String>,
        clip: impl Into<String>,
        fps: f32,
        stage: impl Into<String>,
        metric: impl Into<String>,
        unit: impl Into<String>,
        reason: impl Into<String>,
    ) -> Self {
        Self {
            case_id: case_id.into(),
            clip: clip.into(),
            fps,
            stage: stage.into(),
            metric: metric.into(),
            unit: unit.into(),
            sample_count: 0,
            mean: None,
            p95: None,
            max: None,
            worst_time_s: None,
            skipped_reason: Some(reason.into()),
            verdict: MetricVerdict::Skipped,
        }
    }

    pub fn from_samples(
        case_id: impl Into<String>,
        clip: impl Into<String>,
        fps: f32,
        stage: impl Into<String>,
        metric: impl Into<String>,
        unit: impl Into<String>,
        samples: &[(f64, f64)],
        pass_p95: Option<f64>,
        pass_max: Option<f64>,
    ) -> Self {
        if samples.is_empty() {
            return Self::skipped(
                case_id,
                clip,
                fps,
                stage,
                metric,
                unit,
                "측정 가능한 샘플이 없습니다.",
            );
        }
        let mut vals: Vec<f64> = samples.iter().map(|&(_, v)| v).collect();
        vals.sort_by(f64::total_cmp);
        let n = vals.len();
        let mean = vals.iter().sum::<f64>() / n as f64;
        let p95_idx = (((n as f64 - 1.0) * 0.95).ceil() as usize).min(n - 1);
        let p95 = vals[p95_idx];
        let (worst_time_s, max) = samples
            .iter()
            .copied()
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .unwrap();
        let mut verdict = MetricVerdict::Pass;
        if let Some(lim) = pass_p95 {
            if p95 > lim {
                verdict = MetricVerdict::Fail;
            }
        }
        if let Some(lim) = pass_max {
            if max > lim {
                verdict = MetricVerdict::Fail;
            }
        }
        Self {
            case_id: case_id.into(),
            clip: clip.into(),
            fps,
            stage: stage.into(),
            metric: metric.into(),
            unit: unit.into(),
            sample_count: n,
            mean: Some(round4(mean)),
            p95: Some(round4(p95)),
            max: Some(round4(max)),
            worst_time_s: Some(round4(worst_time_s)),
            skipped_reason: None,
            verdict,
        }
    }
}

fn round4(v: f64) -> f64 {
    if v.is_finite() {
        (v * 10000.0).round() / 10000.0
    } else {
        0.0
    }
}

/// Shortest-arc rotation vector (axis * angle_rad) turning `from` into `to`.
/// Antipodal quaternions (`q` and `-q`) represent the same rotation and return `Vec3::ZERO`.
pub fn quat_shortest_rotvec(from: Quat, to: Quat) -> Vec3 {
    let a = from.normalize();
    let mut b = to.normalize();
    if a.dot(b) < 0.0 {
        b = -b;
    }
    let delta = (a.conjugate() * b).normalize();
    let mut w = delta.w;
    let mut v = Vec3::new(delta.x, delta.y, delta.z);
    if w < 0.0 {
        w = -w;
        v = -v;
    }
    let v_len = v.length();
    if v_len < 1e-7 {
        return Vec3::ZERO;
    }
    let angle = 2.0 * v_len.atan2(w.clamp(0.0, 1.0));
    (v / v_len) * angle
}

/// Shortest-arc quaternion angle in degrees (`q` vs `-q` = 0°), computed in `f64` via `atan2`
/// to avoid the `~0.04°` `f32` `acos(1 - ulp)` precision floor near identical rotations.
pub fn quat_angle_deg(a: Quat, b: Quat) -> f64 {
    let a = a.normalize();
    let b = b.normalize();
    let (ax, ay, az, aw) = (a.x as f64, a.y as f64, a.z as f64, a.w as f64);
    let (bx, by, bz, bw) = (b.x as f64, b.y as f64, b.z as f64, b.w as f64);
    let w = aw * bw + ax * bx + ay * by + az * bz;
    let dx = aw * bx - ax * bw - ay * bz + az * by;
    let dy = aw * by + ax * bz - ay * bw - az * bx;
    let dz = aw * bz - ax * by + ay * bx - az * bw;
    let v_len = (dx * dx + dy * dy + dz * dz).sqrt();
    (2.0 * v_len.atan2(w.abs())).to_degrees()
}

/// Measures angular velocity discontinuity (`deg/s`) across `boundary_s` for the given `bones`.
/// Compares the 1-frame pre-boundary angular velocity vector against the 1-frame post-boundary
/// angular velocity vector in the same local bone frame.
pub fn measure_transition_angular_velocity(
    skeleton: &Skeleton,
    stack: &LayerStack,
    boundary_s: f64,
    bones: &[usize],
    case_id: &str,
    stage: &str,
) -> MetricRecord {
    let clip_name = stack.base.name.as_str();
    let fps = stack.fps().max(1.0);
    let dur = stack.duration();
    let dt = 1.0 / fps as f64;
    if skeleton.bones.is_empty() || bones.is_empty() {
        return MetricRecord::skipped(
            case_id,
            clip_name,
            fps,
            stage,
            "transition_ang_vel_diff",
            "deg/s",
            "검사할 대상 본이 없습니다.",
        );
    }
    if boundary_s < dt * 0.5 || boundary_s > dur - dt * 0.5 {
        return MetricRecord::skipped(
            case_id,
            clip_name,
            fps,
            stage,
            "transition_ang_vel_diff",
            "deg/s",
            "경계 시각이 클립 양끝에서 한 프레임 이내여서 앞뒤 속도를 잴 수 없습니다.",
        );
    }

    let t_prev = (boundary_s - dt).max(0.0);
    let t_next = (boundary_s + dt).min(dur);
    let dt_pre = (boundary_s - t_prev).max(1e-6);
    let dt_post = (t_next - boundary_s).max(1e-6);
    let p_prev = stack.evaluate(skeleton, t_prev);
    let p_mid = stack.evaluate(skeleton, boundary_s);
    let p_next = stack.evaluate(skeleton, t_next);

    let mut samples = Vec::new();
    for &b in bones {
        if b >= skeleton.bones.len() {
            continue;
        }
        let w_pre = quat_shortest_rotvec(p_prev[b].rotation, p_mid[b].rotation) / dt_pre as f32;
        let w_post = quat_shortest_rotvec(p_mid[b].rotation, p_next[b].rotation) / dt_post as f32;
        let diff_deg_s = (w_post - w_pre).length().to_degrees() as f64;
        samples.push((boundary_s, diff_deg_s));
    }

    MetricRecord::from_samples(
        case_id,
        clip_name,
        fps,
        stage,
        "transition_ang_vel_diff",
        "deg/s",
        &samples,
        None,
        None,
    )
}

/// Optional pivot specification for foot slide measurement.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FootContactWindow {
    pub bone_index: usize,
    pub start_time: f64,
    pub end_time: f64,
    /// Optional pivot bone (e.g. toe/ball) whose position anchors pivot rotation segments.
    #[serde(default)]
    pub pivot_bone: Option<usize>,
}

/// Output of foot contact & floor penetration measurement.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FootMetricsBundle {
    pub slide_mm: MetricRecord,
    pub slide_pct_leg: MetricRecord,
    pub floor_penetration_mm: MetricRecord,
    pub leg_length_m: Option<f64>,
    pub detected_contacts: usize,
}

impl FootMetricsBundle {
    pub fn skipped(
        case_id: &str,
        clip_name: &str,
        fps: f32,
        stage: &str,
        leg_length_m: Option<f64>,
        reason: &str,
    ) -> Self {
        Self {
            slide_mm: MetricRecord::skipped(case_id, clip_name, fps, stage, "foot_slide", "mm", reason),
            slide_pct_leg: MetricRecord::skipped(
                case_id,
                clip_name,
                fps,
                stage,
                "foot_slide_leg_pct",
                "%",
                reason,
            ),
            floor_penetration_mm: MetricRecord::skipped(
                case_id,
                clip_name,
                fps,
                stage,
                "floor_penetration",
                "mm",
                reason,
            ),
            leg_length_m,
            detected_contacts: 0,
        }
    }
}

fn find_toe_child_bone(skeleton: &Skeleton, foot: usize) -> Option<usize> {
    skeleton
        .bones
        .iter()
        .enumerate()
        .find(|(_, b)| {
            b.parent == Some(foot) && {
                let n = b.name.to_ascii_lowercase();
                n.contains("toe") || n.contains("ball") || n.contains("paw")
            }
        })
        .map(|(i, _)| i)
}

/// Estimates reference leg length (m) from detected leg chains in rest pose.
pub fn reference_leg_length_m(skeleton: &Skeleton) -> Option<f64> {
    let body = read_body(skeleton);
    let rest_w = skeleton.compute_world_matrices(&skeleton.rest_pose());
    let mpu = physical_metres_per_unit(skeleton) as f64;
    let mut sum = 0.0;
    let mut count = 0usize;
    for leg in body.feet() {
        if leg.joints.len() >= 2 {
            let mut len = 0.0;
            for pair in leg.joints.windows(2) {
                let a = rest_w[pair[0]].w_axis.truncate();
                let b = rest_w[pair[1]].w_axis.truncate();
                len += a.distance(b) as f64 * mpu;
            }
            if len > 0.05 {
                sum += len;
                count += 1;
            }
        }
    }
    (count > 0).then(|| sum / count as f64)
}

/// Measures tangential foot slide (`mm` & `% leg length`) and floor penetration (`mm`).
/// Supports virtual ground velocity for in-place locomotion clips (`virtual_ground_vel_mps`, world XZ).
pub fn measure_foot_slide(
    skeleton: &Skeleton,
    stack: &LayerStack,
    floor_y: f32,
    virtual_ground_vel_mps: Vec3,
    contacts: Option<&[FootContactWindow]>,
    case_id: &str,
    stage: &str,
) -> FootMetricsBundle {
    let clip_name = stack.base.name.as_str();
    let fps = stack.fps().max(1.0);
    let mpu = physical_metres_per_unit(skeleton) as f64;
    let leg_len = reference_leg_length_m(skeleton);

    let windows: Vec<FootContactWindow> = if let Some(explicit) = contacts {
        explicit.to_vec()
    } else {
        let cfg = AutoFootLockConfig {
            floor_y,
            ..Default::default()
        };
        let detected: Vec<DetectedFootPlant> = detect_foot_plants(skeleton, stack, None, &cfg);
        detected
            .into_iter()
            .map(|p| FootContactWindow {
                bone_index: p.bone_index,
                start_time: p.start_time,
                end_time: p.end_time,
                pivot_bone: None,
            })
            .collect()
    };

    if windows.is_empty() {
        return FootMetricsBundle::skipped(
            case_id,
            clip_name,
            fps,
            stage,
            leg_len,
            "측정할 발 접지 구간이 없습니다(공중 동작이거나 발 본 누락).",
        );
    }

    let dt = 1.0 / fps as f64;
    let ground = GroundPlane::from_stack(skeleton, stack, floor_y);
    let ground_n = ground.normal();
    let rest_w = skeleton.compute_world_matrices(&skeleton.rest_pose());
    let mut slide_mm_samples = Vec::new();
    let mut slide_pct_samples = Vec::new();
    let mut pen_mm_samples = Vec::new();

    for w in &windows {
        if w.bone_index >= skeleton.bones.len() || w.end_time <= w.start_time + 1e-6 {
            continue;
        }
        let track_bone = w
            .pivot_bone
            .filter(|&b| b < skeleton.bones.len())
            .unwrap_or(w.bone_index);
        let steps = (((w.end_time - w.start_time) / dt).round() as usize).max(1);
        let p0 = stack.evaluate(skeleton, w.start_time);
        let w0 = skeleton.compute_world_matrices(&p0);
        let anchor = w0[track_bone].w_axis.truncate();
        let sole_offset = ground.sole_offset_for(skeleton, &rest_w, w.bone_index);
        let toe_child = find_toe_child_bone(skeleton, w.bone_index);

        for i in 0..=steps {
            let t = if i == steps {
                w.end_time
            } else {
                (w.start_time + i as f64 * dt).min(w.end_time)
            };
            let pose = stack.evaluate(skeleton, t);
            let wm = skeleton.compute_world_matrices(&pose);
            let pos = wm[track_bone].w_axis.truncate();
            let elapsed = (t - w.start_time) as f32;
            // Virtual ground displacement: in-place locomotion slides foot backward by -v * dt.
            let compensated = pos + virtual_ground_vel_mps * elapsed;
            let tang_m = if ground.is_inclined() {
                let d = compensated - anchor;
                (d - ground_n * d.dot(ground_n)).length() as f64 * mpu
            } else {
                Vec2::new(compensated.x - anchor.x, compensated.z - anchor.z).length() as f64 * mpu
            };
            let slide_mm = tang_m * 1000.0;
            slide_mm_samples.push((t, slide_mm));
            if let Some(ll) = leg_len {
                slide_pct_samples.push((t, (tang_m / ll) * 100.0));
            }
            // Measure actual penetration below the shared ground plane across ankle sole, pivot, and toe.
            let foot_p = wm[w.bone_index].w_axis.truncate();
            let foot_surf = ground.surface_y_at(&wm, foot_p.x, foot_p.z);
            let mut max_pen = (foot_surf - (foot_p.y - sole_offset)).max(0.0);
            if let Some(pb) = w.pivot_bone.filter(|&b| b < skeleton.bones.len() && b != w.bone_index) {
                let pp = wm[pb].w_axis.truncate();
                let psurf = ground.surface_y_at(&wm, pp.x, pp.z);
                max_pen = max_pen.max((psurf - pp.y).max(0.0));
            }
            if let Some(tb) = toe_child.filter(|&b| b != w.bone_index) {
                let tp = wm[tb].w_axis.truncate();
                let tsurf = ground.surface_y_at(&wm, tp.x, tp.z);
                max_pen = max_pen.max((tsurf - tp.y).max(0.0));
            }
            let pen_mm = (max_pen as f64) * mpu * 1000.0;
            pen_mm_samples.push((t, pen_mm));
        }
    }

    let slide_mm = MetricRecord::from_samples(
        case_id,
        clip_name,
        fps,
        stage,
        "foot_slide",
        "mm",
        &slide_mm_samples,
        Some(10.0),
        None,
    );
    let slide_pct_leg = if leg_len.is_some() {
        MetricRecord::from_samples(
            case_id,
            clip_name,
            fps,
            stage,
            "foot_slide_leg_pct",
            "%",
            &slide_pct_samples,
            Some(1.0),
            None,
        )
    } else {
        MetricRecord::skipped(
            case_id,
            clip_name,
            fps,
            stage,
            "foot_slide_leg_pct",
            "%",
            "다리 길이를 잴 수 없습니다.",
        )
    };
    let floor_penetration_mm = MetricRecord::from_samples(
        case_id,
        clip_name,
        fps,
        stage,
        "floor_penetration",
        "mm",
        &pen_mm_samples,
        None,
        Some(5.0),
    );

    FootMetricsBundle {
        slide_mm,
        slide_pct_leg,
        floor_penetration_mm,
        leg_length_m: leg_len,
        detected_contacts: windows.len(),
    }
}

/// Measures world grip error (`mm`) between a hand's local contact point and a prop's local grip point.
pub fn measure_grip_error(
    skeleton: &Skeleton,
    stack: &LayerStack,
    prop: &AttachedProp,
    hand_bone: usize,
    hand_local_point: Vec3,
    prop_local_grip: Vec3,
    windows: &[(f64, f64)],
    case_id: &str,
    stage: &str,
    label: &str,
) -> MetricRecord {
    measure_grip_error_in_clip(
        skeleton,
        stack,
        prop,
        None,
        hand_bone,
        hand_local_point,
        prop_local_grip,
        windows,
        case_id,
        stage,
        label,
    )
}

/// Clip-aware variant of `measure_grip_error` that evaluates animated `prop.tracks` for `clip_index`.
#[allow(clippy::too_many_arguments)]
/// Collects discontinuity center times from `stack`'s base clip and enabled layers:
/// - enabled layers' `active_range` `(start, end)` endpoints
/// - enabled layers' `weight_keys` timestamps
/// - Step-interpolated intervals on the base clip and enabled layers: for each channel
///   (`translations`, `rotations`, `scales`), whenever key `i` uses Step interpolation
///   (clip-wide `Interpolation::Step`, per-key `interpolation == Some(Step)`, or that
///   channel's per-axis `TangentMode::Step`), collects BOTH `keys[i].0` AND the next key
///   `keys[i + 1].0` where the held value jumps.
pub(crate) fn layer_discontinuity_centers(stack: &LayerStack) -> Vec<f64> {
    let mut centers = Vec::new();
    let collect_channel_steps =
        |clip_step: bool, tr: &crate::clip::Track, channel: usize, times: &[f64], out: &mut Vec<f64>| {
            for (i, &t) in times.iter().enumerate() {
                let is_step = if clip_step {
                    true
                } else if let Some(kt) = tr.key_tangent_at(t, 1e-3) {
                    let axis_step = match channel {
                        0 => kt.t.iter().flatten().any(|c| c.mode == crate::curve::TangentMode::Step),
                        1 => kt.r.iter().flatten().any(|c| c.mode == crate::curve::TangentMode::Step),
                        _ => kt.s.iter().flatten().any(|c| c.mode == crate::curve::TangentMode::Step),
                    };
                    kt.interpolation == Some(crate::clip::Interpolation::Step) || axis_step
                } else {
                    false
                };
                if is_step {
                    out.push(t);
                    if let Some(&next_t) = times.get(i + 1) {
                        out.push(next_t);
                    }
                }
            }
        };
    let collect_clip_steps = |clip: &crate::clip::Clip, out: &mut Vec<f64>| {
        let clip_step = clip.interpolation == crate::clip::Interpolation::Step;
        for tr in &clip.tracks {
            let t_times: Vec<f64> = tr.translations.iter().map(|&(t, _)| t).collect();
            let r_times: Vec<f64> = tr.rotations.iter().map(|&(t, _)| t).collect();
            let s_times: Vec<f64> = tr.scales.iter().map(|&(t, _)| t).collect();
            collect_channel_steps(clip_step, tr, 0, &t_times, out);
            collect_channel_steps(clip_step, tr, 1, &r_times, out);
            collect_channel_steps(clip_step, tr, 2, &s_times, out);
            // Also keep explicit Step tangent timestamps even if a channel key sits slightly shifted.
            for (t, kt) in &tr.key_tangents {
                let has_step = kt.interpolation == Some(crate::clip::Interpolation::Step)
                    || kt.t.iter().flatten().any(|c| c.mode == crate::curve::TangentMode::Step)
                    || kt.r.iter().flatten().any(|c| c.mode == crate::curve::TangentMode::Step)
                    || kt.s.iter().flatten().any(|c| c.mode == crate::curve::TangentMode::Step);
                if has_step {
                    out.push(*t);
                }
            }
        }
    };
    collect_clip_steps(&stack.base, &mut centers);
    for l in &stack.layers {
        if !l.enabled {
            continue;
        }
        if let Some((a, b)) = l.active_range {
            if a.is_finite() {
                centers.push(a);
            }
            if b.is_finite() {
                centers.push(b);
            }
        }
        for &(t, _) in &l.weight_keys {
            if t.is_finite() {
                centers.push(t);
            }
        }
        collect_clip_steps(&l.clip, &mut centers);
    }
    centers.retain(|t| t.is_finite());
    centers.sort_by(f64::total_cmp);
    centers.dedup_by(|a, b| (*a - *b).abs() < 1e-6);
    centers
}

/// Expands discontinuity centers near `[lo, hi]` into ±2-frame quarter-frame samples plus
/// immediate pre/post step brackets (`d ± 1e-4s`), clamped to `[lo, hi]`.
pub(crate) fn expand_discontinuity_samples(
    centers: &[f64],
    dt: f64,
    lo: f64,
    hi: f64,
) -> Vec<f64> {
    let margin = 2.0 * dt + 1e-4;
    let mut out = Vec::new();
    for &c in centers {
        if c < lo - margin || c > hi + margin {
            continue;
        }
        for k in -8..=8 {
            let t = c + k as f64 * 0.25 * dt;
            if t >= lo - 1e-9 && t <= hi + 1e-9 {
                out.push(t.clamp(lo, hi));
            }
        }
        for eps in [-1e-4_f64, 1e-4_f64] {
            let t = c + eps;
            if t >= lo - 1e-9 && t <= hi + 1e-9 {
                out.push(t.clamp(lo, hi));
            }
        }
    }
    out
}

pub fn measure_grip_error_in_clip(
    skeleton: &Skeleton,
    stack: &LayerStack,
    prop: &AttachedProp,
    clip_index: Option<usize>,
    hand_bone: usize,
    hand_local_point: Vec3,
    prop_local_grip: Vec3,
    windows: &[(f64, f64)],
    case_id: &str,
    stage: &str,
    label: &str,
) -> MetricRecord {
    let centers = layer_discontinuity_centers(stack);
    measure_grip_error_in_clip_with_centers(
        skeleton,
        stack,
        prop,
        clip_index,
        hand_bone,
        hand_local_point,
        prop_local_grip,
        windows,
        &centers,
        case_id,
        stage,
        label,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn measure_grip_error_in_clip_with_centers(
    skeleton: &Skeleton,
    stack: &LayerStack,
    prop: &AttachedProp,
    clip_index: Option<usize>,
    hand_bone: usize,
    hand_local_point: Vec3,
    prop_local_grip: Vec3,
    windows: &[(f64, f64)],
    extra_centers: &[f64],
    case_id: &str,
    stage: &str,
    label: &str,
) -> MetricRecord {
    let clip_name = stack.base.name.as_str();
    let fps = stack.fps().max(1.0);
    let mpu = physical_metres_per_unit(skeleton) as f64;
    let metric = format!("grip_error_{label}");

    if hand_bone >= skeleton.bones.len() || prop.socket_bone >= skeleton.bones.len() {
        return MetricRecord::skipped(
            case_id,
            clip_name,
            fps,
            stage,
            metric,
            "mm",
            "손 또는 무기 소켓 본 인덱스가 유효하지 않습니다.",
        );
    }
    if windows.is_empty() {
        return MetricRecord::skipped(
            case_id,
            clip_name,
            fps,
            stage,
            metric,
            "mm",
            "파지 검사 구간이 비어 있습니다.",
        );
    }

    let dur = stack.duration();
    let dt = 1.0 / fps as f64;
    let mut all_centers = layer_discontinuity_centers(stack);
    all_centers.extend_from_slice(extra_centers);
    all_centers.sort_by(f64::total_cmp);
    all_centers.dedup_by(|a, b| (*a - *b).abs() < 1e-6);
    let mut samples = Vec::new();
    for &(s, e) in windows {
        let t0 = s.clamp(0.0, dur);
        let t1 = e.clamp(0.0, dur);
        if t1 <= t0 + 1e-6 {
            continue;
        }
        let steps = (((t1 - t0) / dt).round() as usize).max(1);
        let mut ts = Vec::with_capacity(steps + 16);
        for i in 0..=steps {
            let t = if i == steps { t1 } else { (t0 + i as f64 * dt).min(t1) };
            ts.push(t);
        }
        ts.extend(expand_discontinuity_samples(&all_centers, dt, t0, t1));
        ts.sort_by(f64::total_cmp);
        ts.dedup_by(|a, b| (*a - *b).abs() < 1e-6);
        for t in ts {
            let pose = stack.evaluate(skeleton, t);
            let wm = skeleton.compute_world_matrices(&pose);
            let prop_w = prop_world_matrix_at(&wm, prop, clip_index, t);
            let hand_pt = wm[hand_bone].transform_point3(hand_local_point);
            let prop_pt = prop_w.transform_point3(prop_local_grip);
            let err_mm = hand_pt.distance(prop_pt) as f64 * mpu * 1000.0;
            samples.push((t, err_mm));
        }
    }

    MetricRecord::from_samples(
        case_id,
        clip_name,
        fps,
        stage,
        metric,
        "mm",
        &samples,
        Some(5.0),
        Some(10.0),
    )
}

/// 2D point distance to the convex hull (support polygon) of planted feet on the XZ plane.
/// Returns `0.0` when `p` lies inside or on the support polygon.
pub fn support_polygon_excursion(p: Vec2, feet_xz: &[Vec2], foot_radius: f32) -> f32 {
    if feet_xz.is_empty() {
        return 0.0;
    }
    if feet_xz.len() == 1 {
        return (p.distance(feet_xz[0]) - foot_radius).max(0.0);
    }
    if feet_xz.len() == 2 {
        let dist = dist_point_to_segment(p, feet_xz[0], feet_xz[1]);
        return (dist - foot_radius).max(0.0);
    }
    let hull = convex_hull_2d(feet_xz);
    if hull.len() == 1 {
        return (p.distance(hull[0]) - foot_radius).max(0.0);
    }
    if hull.len() == 2 {
        return (dist_point_to_segment(p, hull[0], hull[1]) - foot_radius).max(0.0);
    }
    if point_in_ccw_convex(p, &hull) {
        return 0.0;
    }
    let mut best = f32::INFINITY;
    for i in 0..hull.len() {
        let a = hull[i];
        let b = hull[(i + 1) % hull.len()];
        best = best.min(dist_point_to_segment(p, a, b));
    }
    (best - foot_radius).max(0.0)
}

fn dist_point_to_segment(p: Vec2, a: Vec2, b: Vec2) -> f32 {
    let ab = b - a;
    let len2 = ab.length_squared();
    if len2 < 1e-10 {
        return p.distance(a);
    }
    let t = ((p - a).dot(ab) / len2).clamp(0.0, 1.0);
    p.distance(a + ab * t)
}

fn cross2(o: Vec2, a: Vec2, b: Vec2) -> f32 {
    (a.x - o.x) * (b.y - o.y) - (a.y - o.y) * (b.x - o.x)
}

fn convex_hull_2d(pts: &[Vec2]) -> Vec<Vec2> {
    let mut p = pts.to_vec();
    p.sort_by(|a, b| a.x.total_cmp(&b.x).then(a.y.total_cmp(&b.y)));
    p.dedup_by(|a, b| a.distance_squared(*b) < 1e-10);
    if p.len() <= 2 {
        return p;
    }
    let mut lower = Vec::new();
    for &pt in &p {
        while lower.len() >= 2 && cross2(lower[lower.len() - 2], lower[lower.len() - 1], pt) <= 0.0
        {
            lower.pop();
        }
        lower.push(pt);
    }
    let mut upper = Vec::new();
    for &pt in p.iter().rev() {
        while upper.len() >= 2 && cross2(upper[upper.len() - 2], upper[upper.len() - 1], pt) <= 0.0
        {
            upper.pop();
        }
        upper.push(pt);
    }
    lower.pop();
    upper.pop();
    lower.extend(upper);
    lower
}

fn point_in_ccw_convex(p: Vec2, hull: &[Vec2]) -> bool {
    for i in 0..hull.len() {
        if cross2(hull[i], hull[(i + 1) % hull.len()], p) < -1e-6 {
            return false;
        }
    }
    true
}

/// Measures CoM excursion outside the planted-feet support polygon (`mm`), skipping airborne frames.
pub fn measure_balance_excursion(
    skeleton: &Skeleton,
    stack: &LayerStack,
    floor_y: f32,
    weapon_mass_kg: f32,
    case_id: &str,
    stage: &str,
) -> MetricRecord {
    let clip_name = stack.base.name.as_str();
    let fps = stack.fps().max(1.0);
    let body = read_body(skeleton);
    let feet: Vec<usize> = body.feet().map(|l| l.end()).collect();
    if feet.is_empty() {
        return MetricRecord::skipped(
            case_id,
            clip_name,
            fps,
            stage,
            "com_support_excursion",
            "mm",
            "발 본을 찾지 못해 지지 다각형을 계산할 수 없습니다.",
        );
    }
    let hand_r = bone_for_role(skeleton, "Hand_R");
    let rest_w = skeleton.compute_world_matrices(&skeleton.rest_pose());
    let rest_foot_y = feet
        .iter()
        .map(|&b| rest_w[b].w_axis.y)
        .fold(f32::INFINITY, f32::min);
    let thresh = (rest_foot_y - floor_y).clamp(0.02, 0.35) + 0.07;
    let mpu = physical_metres_per_unit(skeleton) as f64;
    let foot_radius = (0.08 / mpu as f32).clamp(0.02, 15.0);

    let dur = stack.duration();
    let steps = ((dur * fps as f64).round() as usize).max(1);
    let mut samples = Vec::new();
    for i in 0..=steps {
        let t = if i == steps { dur } else { (i as f64 / fps as f64).min(dur) };
        let pose = stack.evaluate(skeleton, t);
        let wm = skeleton.compute_world_matrices(&pose);
        let planted: Vec<Vec2> = feet
            .iter()
            .filter_map(|&b| {
                let p = wm[b].w_axis.truncate();
                (p.y - floor_y <= thresh).then_some(Vec2::new(p.x, p.z))
            })
            .collect();
        if planted.is_empty() {
            continue; // airborne frame: do not evaluate static support polygon
        }
        let mut com = compute_com_and_support(skeleton, &wm).com_world;
        if weapon_mass_kg > 0.05 {
            if let Some(hr) = hand_r {
                let wp = wm[hr].transform_point3(Vec3::Y * 0.45);
                com = (com * 70.0 + wp * weapon_mass_kg) / (70.0 + weapon_mass_kg);
            }
        }
        let exc = support_polygon_excursion(Vec2::new(com.x, com.z), &planted, foot_radius);
        samples.push((t, exc as f64 * mpu * 1000.0));
    }

    MetricRecord::from_samples(
        case_id,
        clip_name,
        fps,
        stage,
        "com_support_excursion",
        "mm",
        &samples,
        None,
        None,
    )
}

/// Output of FBX or project round-trip delivery verification.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeliveryReport {
    pub preset: String,
    pub anim_only: bool,
    pub hierarchy_preserved: bool,
    pub frame_pos_mm: MetricRecord,
    pub frame_rot_deg: MetricRecord,
    pub subframe_pos_mm: MetricRecord,
    pub subframe_rot_deg: MetricRecord,
}

struct TempFileGuard(PathBuf);
impl Drop for TempFileGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

static TEMP_SEQ: AtomicU64 = AtomicU64::new(1);

fn temp_fbx_path(tag: &str) -> PathBuf {
    let n = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    std::env::temp_dir().join(format!("animstudio_w00_{tag}_{pid}_{n}.fbx"))
}

/// Compares two stacks evaluated on `skeleton` at every frame and ¼-frame around `focus_times_s`.
pub fn compare_stacks_delivery(
    skeleton: &Skeleton,
    expected: &LayerStack,
    actual: &LayerStack,
    focus_times_s: &[f64],
    case_id: &str,
    stage: &str,
    preset_label: &str,
    anim_only: bool,
    hierarchy_preserved: bool,
) -> DeliveryReport {
    let clip_name = expected.base.name.as_str();
    let fps = expected.fps().max(1.0);
    let dur = expected.duration();
    let dt = 1.0 / fps as f64;
    let steps = ((dur * fps as f64).round() as usize).max(1);
    let mpu = physical_metres_per_unit(skeleton) as f64;

    let mut frame_pos = Vec::new();
    let mut frame_rot = Vec::new();
    let eval_err = |t: f64| -> (f64, f64) {
        let pa = expected.evaluate(skeleton, t);
        let pb = actual.evaluate(skeleton, t);
        let wa = skeleton.compute_world_matrices(&pa);
        let wb = skeleton.compute_world_matrices(&pb);
        let mut max_p = 0.0_f64;
        let mut max_r = 0.0_f64;
        for (ma, mb) in wa.iter().zip(&wb) {
            let pos_mm = ma.w_axis.truncate().distance(mb.w_axis.truncate()) as f64 * mpu * 1000.0;
            let qa = Quat::from_mat4(ma);
            let qb = Quat::from_mat4(mb);
            let rot_deg = quat_angle_deg(qa, qb);
            max_p = max_p.max(pos_mm);
            max_r = max_r.max(rot_deg);
        }
        (max_p, max_r)
    };

    let mut checked_frames = Vec::with_capacity(steps + 1);
    for i in 0..=steps {
        let t = if i == steps { dur } else { (i as f64 * dt).min(dur) };
        checked_frames.push(t);
        let (p, r) = eval_err(t);
        frame_pos.push((t, p));
        frame_rot.push((t, r));
    }

    let mut all_focus = focus_times_s.to_vec();
    all_focus.extend(layer_discontinuity_centers(expected));
    all_focus.extend(layer_discontinuity_centers(actual));
    all_focus.sort_by(f64::total_cmp);
    all_focus.dedup_by(|x, y| (*x - *y).abs() < 1e-6);
    let mut sub_times = Vec::new();
    for &center in &all_focus {
        for q in -8..=8 {
            let t = center + (q as f64) * 0.25 * dt;
            if t >= 0.0
                && t <= dur
                && !checked_frames.iter().any(|&ft| (ft - t).abs() < 1e-6)
            {
                sub_times.push(t);
            }
        }
        for eps in [-1e-4_f64, 1e-4_f64] {
            let t = center + eps;
            if t >= 0.0
                && t <= dur
                && !checked_frames.iter().any(|&ft| (ft - t).abs() < 1e-6)
            {
                sub_times.push(t);
            }
        }
    }
    sub_times.sort_by(f64::total_cmp);
    sub_times.dedup_by(|a, b| (*a - *b).abs() < 1e-6);

    let mut sub_pos = Vec::new();
    let mut sub_rot = Vec::new();
    for t in sub_times {
        let (p, r) = eval_err(t);
        sub_pos.push((t, p));
        sub_rot.push((t, r));
    }

    let frame_pos_mm = MetricRecord::from_samples(
        case_id,
        clip_name,
        fps,
        stage,
        "delivery_frame_pos",
        "mm",
        &frame_pos,
        None,
        Some(1.0),
    );
    let frame_rot_deg = MetricRecord::from_samples(
        case_id,
        clip_name,
        fps,
        stage,
        "delivery_frame_rot",
        "deg",
        &frame_rot,
        None,
        Some(0.1),
    );
    let subframe_pos_mm = if sub_pos.is_empty() {
        MetricRecord::skipped(
            case_id,
            clip_name,
            fps,
            stage,
            "delivery_subframe_pos",
            "mm",
            "지정된 접촉/타격/경계 시각이 없어 1/4프레임 검사를 건너뛰었습니다.",
        )
    } else {
        MetricRecord::from_samples(
            case_id,
            clip_name,
            fps,
            stage,
            "delivery_subframe_pos",
            "mm",
            &sub_pos,
            None,
            Some(1.0),
        )
    };
    let subframe_rot_deg = if sub_rot.is_empty() {
        MetricRecord::skipped(
            case_id,
            clip_name,
            fps,
            stage,
            "delivery_subframe_rot",
            "deg",
            "지정된 접촉/타격/경계 시각이 없어 1/4프레임 검사를 건너뛰었습니다.",
        )
    } else {
        MetricRecord::from_samples(
            case_id,
            clip_name,
            fps,
            stage,
            "delivery_subframe_rot",
            "deg",
            &sub_rot,
            None,
            Some(0.1),
        )
    };

    DeliveryReport {
        preset: preset_label.to_string(),
        anim_only,
        hierarchy_preserved,
        frame_pos_mm,
        frame_rot_deg,
        subframe_pos_mm,
        subframe_rot_deg,
    }
}

/// Runs a real FBX export + re-import round-trip check on an isolated temp file (cleaned up on drop).
pub fn verify_fbx_roundtrip(
    model: &Model,
    stack: &LayerStack,
    preset: FbxPreset,
    anim_only: bool,
    focus_times_s: &[f64],
    case_id: &str,
) -> Result<DeliveryReport, String> {
    verify_fbx_roundtrip_with_stack(model, stack, preset, anim_only, focus_times_s, case_id)
        .map(|(rep, _)| rep)
}

/// Same as `verify_fbx_roundtrip`, also returning the re-imported `LayerStack` so callers (W00)
/// can inspect post-FBX dual-hand grip or foot contact errors on the exact delivered clip.
pub fn verify_fbx_roundtrip_with_stack(
    model: &Model,
    stack: &LayerStack,
    preset: FbxPreset,
    anim_only: bool,
    focus_times_s: &[f64],
    case_id: &str,
) -> Result<(DeliveryReport, LayerStack), String> {
    let export_model = if anim_only {
        anim_only_model(model, std::slice::from_ref(stack))
    } else {
        model.clone()
    };
    let preset_label = match preset {
        FbxPreset::Unreal => "unreal",
        FbxPreset::Unity => "unity",
    };
    let stage = if anim_only {
        format!("fbx_{preset_label}_anim_only")
    } else {
        format!("fbx_{preset_label}")
    };
    let path = temp_fbx_path(&stage);
    let _guard = TempFileGuard(path.clone());
    export_fbx(&path, &export_model, std::slice::from_ref(stack), preset)
        .map_err(|e| format!("FBX 내보내기 실패: {e}"))?;

    let reimported_model = crate::io::load_model(&path)
        .map_err(|e| format!("FBX 재수입 모델 로드 실패: {e}"))?;
    let hierarchy_preserved = check_hierarchy_preserved(&model.skeleton, &reimported_model.skeleton);

    let clips = load_clips_for_skeleton(&path, &model.skeleton)
        .map_err(|e| format!("FBX 재수입 클립 로드 실패: {e}"))?;
    let reimported_clip = clips
        .into_iter()
        .next()
        .ok_or_else(|| "재수입된 FBX에 애니메이션 클립이 없습니다.".to_string())?;
    let reimported_stack = LayerStack::from_base(reimported_clip);

    let report = compare_stacks_delivery(
        &model.skeleton,
        stack,
        &reimported_stack,
        focus_times_s,
        case_id,
        &stage,
        preset_label,
        anim_only,
        hierarchy_preserved,
    );
    Ok((report, reimported_stack))
}

/// Checks that bone names and parent links match (ignoring optional Unreal armature wrapper above `root`).
fn check_hierarchy_preserved(orig: &Skeleton, reloaded: &Skeleton) -> bool {
    let orig_root = orig
        .bones
        .iter()
        .position(|b| b.name.eq_ignore_ascii_case("root"));
    let orig_expected: Vec<(String, Option<String>)> = orig
        .bones
        .iter()
        .enumerate()
        .filter(|&(i, _)| {
            // If Unreal stripped an empty wrapper above `root`, exclude ancestors of `root`.
            if let Some(r) = orig_root {
                let mut cur = orig.bones[r].parent;
                while let Some(p) = cur {
                    if p == i {
                        return false;
                    }
                    cur = orig.bones[p].parent;
                }
            }
            true
        })
        .map(|(_, b)| {
            let parent_name = b.parent.and_then(|p| {
                let name = &orig.bones[p].name;
                if orig_root.is_some()
                    && reloaded.bones.iter().all(|rb| !rb.name.eq_ignore_ascii_case(name))
                {
                    None
                } else {
                    Some(name.clone())
                }
            });
            (b.name.clone(), parent_name)
        })
        .collect();

    if orig_expected.len() != reloaded.bones.len() {
        return false;
    }
    for (name, expected_parent) in &orig_expected {
        let Some(rb) = reloaded.bones.iter().find(|b| b.name == *name) else {
            return false;
        };
        let actual_parent = rb.parent.map(|p| reloaded.bones[p].name.clone());
        if &actual_parent != expected_parent {
            return false;
        }
    }
    true
}

/// Checks full `AnimProject` JSON round-trip pose fidelity (serialize -> deserialize).
pub fn verify_project_roundtrip(
    skeleton: &Skeleton,
    stack: &LayerStack,
    focus_times_s: &[f64],
    case_id: &str,
) -> Result<DeliveryReport, String> {
    let proj = crate::project::AnimProject {
        version: crate::project::PROJECT_VERSION,
        model_path: String::new(),
        active_stack: Some(0),
        stacks: vec![stack.clone()],
        pose_library: Default::default(),
        colliders: None,
        props: Vec::new(),
        source_project: None,
        bone_edits: Vec::new(),
        joint_limits: Default::default(),
        anatomical_joint_limits: Default::default(),
        main_joint_overrides: Default::default(),
        extra_fields: Default::default(),
    };
    verify_full_project_roundtrip(skeleton, &proj, 0, focus_times_s, case_id)
}

/// Serializes and deserializes the REAL full `AnimProject` (all clips, props, colliders,
/// joint/anatomical limits, pose library, bone edits) via JSON and verifies both metadata
/// preservation and target-clip pose fidelity.
pub fn verify_full_project_roundtrip(
    skeleton: &Skeleton,
    project: &crate::project::AnimProject,
    clip_index: usize,
    focus_times_s: &[f64],
    case_id: &str,
) -> Result<DeliveryReport, String> {
    let stack = project
        .stacks
        .get(clip_index)
        .ok_or_else(|| format!("프로젝트에 클립 인덱스 {clip_index}가 없습니다."))?;
    let json = serde_json::to_string(project).map_err(|e| format!("프로젝트 직렬화 실패: {e}"))?;
    let reloaded: crate::project::AnimProject =
        serde_json::from_str(&json).map_err(|e| format!("프로젝트 역직렬화 실패: {e}"))?;
    let reloaded_stack = reloaded
        .stacks
        .get(clip_index)
        .ok_or_else(|| "역직렬화된 프로젝트에 대상 클립이 없습니다.".to_string())?;
    let metadata_ok = reloaded.stacks.len() == project.stacks.len()
        && reloaded.active_stack == project.active_stack
        && reloaded.props.len() == project.props.len()
        && reloaded.colliders.as_ref().map(Vec::len) == project.colliders.as_ref().map(Vec::len)
        && reloaded.joint_limits.len() == project.joint_limits.len()
        && reloaded.anatomical_joint_limits.len() == project.anatomical_joint_limits.len()
        && reloaded.bone_edits.len() == project.bone_edits.len()
        && reloaded.pose_library.poses.len() == project.pose_library.poses.len()
        && reloaded_stack.active_layer == stack.active_layer
        && reloaded_stack.markers.len() == stack.markers.len();
    Ok(compare_stacks_delivery(
        skeleton,
        stack,
        reloaded_stack,
        focus_times_s,
        case_id,
        "project_reload",
        "anim_project_json",
        false,
        metadata_ok,
    ))
}

/// Helper: computes world transform of every bone at `t`, respecting constraints and layers.
pub fn evaluated_world_pose(skeleton: &Skeleton, stack: &LayerStack, t: f64) -> (Vec<Transform>, Vec<Mat4>) {
    let pose = stack.evaluate(skeleton, t);
    let world = skeleton.compute_world_matrices(&pose);
    (pose, world)
}
