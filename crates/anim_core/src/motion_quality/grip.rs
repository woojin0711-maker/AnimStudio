//! W03: Unified Weapon Inertia + Dual-Hand Grip Restoration & Grip Switching (T041~T043, T047~T048, T054).
//!
//! Combines primary-hand weapon inertia, per-frame weapon world transform update (including animated
//! prop tracks), integer-frame-safe windowed secondary-hand IK (supporting sliding/switching grip
//! points and free release windows), and full post-write diagnostics (primary/secondary grip, true
//! tip speed, blade-edge flip, pair-level torso collisions, and plane-crossing first-contact shift).

use std::collections::BTreeSet;
use std::sync::Arc;

use glam::{Mat4, Quat, Vec3};
use serde::{Deserialize, Serialize};

use crate::anatomy::{physical_metres_per_unit, Limiter};
use crate::ik::{ik_joints, knee_reach, solve_limb_with_limits};
use crate::layer::{LayerMode, LayerStack, QualityReplayCache, QualityReplayState};
use crate::motion_ops::{blade_edge, find_hand_pair, pick_weapon, AttachedProp};
use crate::physics::{
    auto_generate_colliders, bake_weapon_inertia_to_layer, BodyCollider, PhysicsRangeConfig,
    WeaponInertiaConfig,
};
use crate::pose_tools::set_world_rotation;
use crate::skeleton::{Skeleton, Transform};

use super::metrics::{
    measure_grip_error_in_clip, prop_local_ends, prop_world_matrix_at, MetricRecord, MetricVerdict,
};
use super::{frame_times, stack_for_op_input, write_quality_layer, QualityOp};

pub const GRIP_LAYER: &str = "Quality: Weapon Grip";

/// One secondary-hand grip segment on the weapon (supports grip switching when `prop_local_start != prop_local_end`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GripWindow {
    pub start_s: f64,
    pub end_s: f64,
    /// Optional local grip point on the prop at `start_s`; if None, inferred from base pose at `start_s`.
    pub prop_local_start: Option<[f32; 3]>,
    /// Optional local grip point on the prop at `end_s` (enables sliding/switching grip).
    pub prop_local_end: Option<[f32; 3]>,
    /// Smooth blend time (s) entering/leaving this grip window.
    pub blend_s: f64,
}

impl Default for GripWindow {
    fn default() -> Self {
        Self {
            start_s: 0.0,
            end_s: 1.0,
            prop_local_start: None,
            prop_local_end: None,
            blend_s: 0.06,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WeaponGripConfig {
    /// Target prop index in `props` (defaults to `pick_weapon` when both index & name are None).
    pub prop_index: Option<usize>,
    /// Optional prop name substring filter when `prop_index` is None.
    pub prop_name: Option<String>,
    /// Primary hand/weapon bone (defaults to `prop.socket_bone`).
    pub primary_hand: Option<usize>,
    /// Optional secondary hand bone. None leaves 1-handed weapons untouched unless windows are given.
    pub secondary_hand: Option<usize>,
    /// Optional local grip point on primary hand bone (m). `None` distinguishes omitted from `[0,0,0]`.
    pub primary_hand_local: Option<[f32; 3]>,
    /// Optional local grip point on secondary hand bone (m).
    pub secondary_hand_local: Option<[f32; 3]>,
    /// Optional local grip point on prop for primary hand (m). `None` uses saved `prop.grip_local_pos` when aligned.
    pub prop_primary_local: Option<[f32; 3]>,
    /// Active windows where secondary hand holds the weapon. Outside these, off-hand is free.
    pub grip_windows: Vec<GripWindow>,
    /// Weapon inertia parameters.
    pub inertia: WeaponInertiaConfig,
    /// Apply weapon inertia pass before grip restoration.
    pub enable_inertia: bool,
    /// Hit timestamps (s) whose first-contact plane crossing & peak tip velocity must be preserved.
    pub hit_times_s: Vec<f64>,
    /// Locked bones that must never be modified.
    pub locked_bones: Vec<usize>,
    /// Optional clip index for evaluating animated `prop.tracks`.
    pub clip_index: Option<usize>,
    /// Check torso self-collision regression for the off-hand arm and weapon shaft/tip.
    pub check_torso_collision: bool,
    /// Enforce anatomical joint limits.
    pub apply_limits: bool,
}

impl Default for WeaponGripConfig {
    fn default() -> Self {
        Self {
            prop_index: None,
            prop_name: None,
            primary_hand: None,
            secondary_hand: None,
            primary_hand_local: None,
            secondary_hand_local: None,
            prop_primary_local: None,
            grip_windows: Vec::new(),
            inertia: WeaponInertiaConfig::default(),
            enable_inertia: true,
            hit_times_s: Vec::new(),
            locked_bones: Vec::new(),
            clip_index: None,
            check_torso_collision: true,
            apply_limits: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WeaponGripOutcome {
    pub layer_name: String,
    pub prop_name: String,
    pub resolved_prop_index: usize,
    pub primary_hand: String,
    pub secondary_hand: Option<String>,
    pub resolved_grip_windows: Vec<GripWindow>,
    pub primary_grip_before: MetricRecord,
    pub primary_grip_after: MetricRecord,
    pub secondary_grip_before: MetricRecord,
    pub secondary_grip_after: MetricRecord,
    pub peak_tip_speed_before_mps: f64,
    pub peak_tip_speed_after_mps: f64,
    pub peak_speed_ratio: f64,
    pub blade_flipped_frames: usize,
    pub new_torso_collisions: usize,
    /// First-contact plane crossing shift in frames (`None` when no hit time/marker exists).
    pub hit_timing_shift_frames: Option<f64>,
    pub unreachable_frames: Vec<(f64, f64)>,
    pub changed_bones: Vec<String>,
    pub passed: bool,
    pub failure_reasons: Vec<String>,
    pub warnings: Vec<String>,
}

fn smoothstep(u: f32) -> f32 {
    let x = u.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

pub(crate) fn select_prop_for_skeleton<'a>(
    skeleton: &Skeleton,
    props: &'a [AttachedProp],
    prop_index: Option<usize>,
    prop_name: Option<&str>,
) -> Result<(usize, &'a AttachedProp), String> {
    if props.is_empty() {
        return Err("부착된 무기/소품이 없습니다. 먼저 소품을 붙이세요.".to_string());
    }
    if prop_index.is_some() && prop_name.is_some() {
        return Err("prop_index와 prop_name을 함께 지정할 수 없습니다. 하나만 지정하세요.".to_string());
    }
    if let Some(idx) = prop_index {
        let p = props
            .get(idx)
            .ok_or_else(|| format!("소품 인덱스 {idx}가 범위를 벗어났습니다(총 {}개).", props.len()))?;
        return Ok((idx, p));
    }
    if let Some(name) = prop_name {
        let q = name.to_ascii_lowercase();
        if let Some((idx, p)) = props
            .iter()
            .enumerate()
            .find(|(_, p)| p.name.to_ascii_lowercase().contains(&q))
        {
            return Ok((idx, p));
        }
        return Err(format!("이름에 '{name}'이 포함된 소품을 찾지 못했습니다."));
    }
    let idx = pick_weapon(skeleton, props.iter().map(|p| (p.socket_bone, p.visible))).unwrap_or(0);
    Ok((idx, &props[idx]))
}

/// Resolves intended `(primary_hand_local, prop_primary_local)` while distinguishing omitted
/// coordinates from explicit `[0, 0, 0]`, honoring saved `prop.grip_local_pos` strictly without
/// silently falling back to `[0, 0, 0]` when a non-zero saved grip disagrees with the socket offset.
pub(crate) fn resolve_primary_grip_points(
    skeleton: &Skeleton,
    stack: &LayerStack,
    prop: &AttachedProp,
    clip_index: Option<usize>,
    primary: usize,
    primary_hand_local: Option<[f32; 3]>,
    prop_primary_local: Option<[f32; 3]>,
) -> Option<(Vec3, Vec3)> {
    match (primary_hand_local, prop_primary_local) {
        (Some(h), Some(p)) => Some((Vec3::from_array(h), Vec3::from_array(p))),
        (None, Some(p)) => Some((Vec3::ZERO, Vec3::from_array(p))),
        (Some(h), None) => Some((Vec3::from_array(h), prop.grip_local_pos)),
        (None, None) => {
            let mpu = physical_metres_per_unit(skeleton);
            let p0 = stack.evaluate(skeleton, 0.0);
            let wm = skeleton.compute_world_matrices(&p0);
            let pw = prop_world_matrix_at(&wm, prop, clip_index, 0.0);
            let hand_origin = wm[primary].w_axis.truncate();
            let candidate = if prop.grip_local_pos.length_squared() > 1e-8 {
                prop.grip_local_pos
            } else {
                Vec3::ZERO
            };
            let dist_m = hand_origin.distance(pw.transform_point3(candidate)) * mpu;
            if dist_m <= 0.005 {
                Some((Vec3::ZERO, candidate))
            } else {
                None
            }
        }
    }
}

fn tip_world_at(
    skeleton: &Skeleton,
    stack: &LayerStack,
    prop: &AttachedProp,
    clip_index: Option<usize>,
    tip_prop_local: Vec3,
    t: f64,
) -> Vec3 {
    let wm = skeleton.compute_world_matrices(&stack.evaluate(skeleton, t));
    let pw = prop_world_matrix_at(&wm, prop, clip_index, t);
    pw.transform_point3(tip_prop_local)
}

fn peak_tip_speed_mps(
    skeleton: &Skeleton,
    stack: &LayerStack,
    prop: &AttachedProp,
    clip_index: Option<usize>,
    times: &[f64],
) -> f64 {
    if times.len() < 2 {
        return 0.0;
    }
    let mpu = physical_metres_per_unit(skeleton) as f64;
    let (tip_local, _) = prop_local_ends(prop);
    let mut prev: Option<(f64, Vec3)> = None;
    let mut peak = 0.0_f64;
    for &t in times {
        let tip = tip_world_at(skeleton, stack, prop, clip_index, tip_local, t);
        if let Some((pt, pp)) = prev {
            let dt = (t - pt).max(1e-5);
            let spd = tip.distance(pp) as f64 * mpu / dt;
            if spd > peak {
                peak = spd;
            }
        }
        prev = Some((t, tip));
    }
    peak
}

/// Measures actual first-contact plane-crossing timing shift (in frames) at each hit timestamp.
/// Defines the target plane at the original weapon tip position and velocity direction at `ht`,
/// then scans `after_stack` at 1/64-frame steps + 16-step bisection to find exact first crossing.
/// Returns `(max_shift_frames, missed_crossing)`.
fn measure_first_contact_shift_frames(
    skeleton: &Skeleton,
    before_stack: &LayerStack,
    after_stack: &LayerStack,
    prop: &AttachedProp,
    clip_index: Option<usize>,
    hit_times: &[f64],
    dt: f64,
    dur: f64,
) -> (Option<f64>, bool) {
    if hit_times.is_empty() {
        return (None, false);
    }
    let (tip_local, _) = prop_local_ends(prop);
    let mut max_shift: Option<f64> = None;
    let mut missed = false;

    for &ht_raw in hit_times {
        let ht = ht_raw.clamp(0.0, dur);
        let p_hit = tip_world_at(skeleton, before_stack, prop, clip_index, tip_local, ht);
        let t_a = (ht - 0.1 * dt).max(0.0);
        let t_b = (ht + 0.1 * dt).min(dur);
        let v_raw = tip_world_at(skeleton, before_stack, prop, clip_index, tip_local, t_b)
            - tip_world_at(skeleton, before_stack, prop, clip_index, tip_local, t_a);
        let Some(normal) = v_raw.try_normalize().or_else(|| {
            let t0 = (ht - dt).max(0.0);
            (p_hit - tip_world_at(skeleton, before_stack, prop, clip_index, tip_local, t0))
                .try_normalize()
        }) else {
            // Static tip at hit timestamp: check tip displacement directly.
            let p_after = tip_world_at(skeleton, after_stack, prop, clip_index, tip_local, ht);
            let mpu = physical_metres_per_unit(skeleton) as f64;
            if p_after.distance(p_hit) as f64 * mpu * 1000.0 > 1.0 {
                missed = true;
            } else {
                max_shift = Some(max_shift.map_or(0.0, |m| m.max(0.0)));
            }
            continue;
        };

        let signed_after = |t: f64| -> f32 {
            (tip_world_at(skeleton, after_stack, prop, clip_index, tip_local, t) - p_hit).dot(normal)
        };
        let signed_before = |t: f64| -> f32 {
            (tip_world_at(skeleton, before_stack, prop, clip_index, tip_local, t) - p_hit).dot(normal)
        };

        let lo = (ht - 12.0 * dt).max(0.0);
        let hi = (ht + 12.0 * dt).min(dur);
        let step = dt / 64.0;
        let steps = (((hi - lo) / step).ceil() as usize).max(1);

        // Find where the original tip began its final approach (`signed_before < 0`) so we match the same swing.
        let mut approach_start = lo;
        let mut scan_t = ht - step;
        while scan_t >= lo {
            if signed_before(scan_t) >= 0.0 {
                approach_start = (scan_t + step).min(ht);
                break;
            }
            scan_t -= step;
        }
        let search_lo = (approach_start - 2.0 * dt).max(lo);
        let search_steps = (((hi - search_lo) / step).ceil() as usize).max(1);

        let mut crossing: Option<f64> = None;
        let mut prev_t = search_lo;
        let mut prev_d = signed_after(prev_t);
        if prev_d.abs() < 1e-6 && (prev_t - ht).abs() < 0.25 * dt {
            crossing = Some(prev_t);
        } else {
            for i in 1..=search_steps {
                let cur_t = if i == search_steps {
                    hi
                } else {
                    (search_lo + i as f64 * step).min(hi)
                };
                let cur_d = signed_after(cur_t);
                if prev_d < 0.0 && cur_d >= 0.0 {
                    // Refine crossing with 16 iterations of bisection.
                    let mut a = prev_t;
                    let mut b = cur_t;
                    for _ in 0..16 {
                        let m = 0.5 * (a + b);
                        if signed_after(m) < 0.0 {
                            a = m;
                        } else {
                            b = m;
                        }
                    }
                    let cand = 0.5 * (a + b);
                    crossing = match crossing {
                        Some(prev_c) if (prev_c - ht).abs() <= (cand - ht).abs() => Some(prev_c),
                        _ => Some(cand),
                    };
                    if cand >= ht - 0.5 * dt {
                        break;
                    }
                }
                prev_t = cur_t;
                prev_d = cur_d;
            }
        }
        let _ = steps;

        if let Some(t_cross) = crossing {
            let shift_f = (t_cross - ht).abs() / dt;
            max_shift = Some(max_shift.map_or(shift_f, |m| m.max(shift_f)));
        } else {
            missed = true;
        }
    }

    (max_shift, missed)
}

/// Per-frame `(part_id, collider_idx)` torso collision sets checking both arm bones and weapon
/// shaft/tip samples so pre-existing collisions on one part/collider never mask new collisions.
fn frame_torso_collision_pairs(
    skeleton: &Skeleton,
    poses: &[Vec<Transform>],
    times: &[f64],
    check_bones: &[usize],
    prop: &AttachedProp,
    clip_index: Option<usize>,
    colliders: &[BodyCollider],
) -> Vec<BTreeSet<(usize, usize)>> {
    let torso_cols: Vec<&BodyCollider> = colliders
        .iter()
        .filter(|c| {
            c.enabled
                && skeleton.bones.get(c.bone_index).is_some_and(|b| {
                    let n = b.name.to_ascii_lowercase();
                    n.contains("spine")
                        || n.contains("chest")
                        || n.contains("pelvis")
                        || n.contains("hips")
                })
        })
        .collect();
    if torso_cols.is_empty() {
        return vec![BTreeSet::new(); poses.len()];
    }
    let (tip_local, butt_local) = prop_local_ends(prop);
    let mut hits = Vec::with_capacity(poses.len());
    for (fi, pose) in poses.iter().enumerate() {
        let wm = skeleton.compute_world_matrices(pose);
        let pw = prop_world_matrix_at(&wm, prop, clip_index, times[fi]);
        let mut points: Vec<Vec3> = check_bones
            .iter()
            .map(|&b| wm[b].w_axis.truncate())
            .collect();
        for frac in [0.5_f32, 0.75, 1.0] {
            points.push(pw.transform_point3(butt_local.lerp(tip_local, frac)));
        }
        let mut frame_set = BTreeSet::new();
        for (part_id, p) in points.into_iter().enumerate() {
            for (col_idx, col) in torso_cols.iter().enumerate() {
                let cm = wm[col.bone_index];
                let a = cm.transform_point3(col.offset);
                let c = cm.transform_point3(col.end_offset);
                let ab = c - a;
                let t = if ab.length_squared() > 1e-8 {
                    ((p - a).dot(ab) / ab.length_squared()).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let closest = a + ab * t;
                if p.distance(closest) < col.radius * 0.85 {
                    frame_set.insert((part_id, col_idx));
                }
            }
        }
        hits.push(frame_set);
    }
    hits
}

/// Evaluates secondary grip error across moving `(prop_local_start -> prop_local_end)` windows,
/// including exact window start/end, quarter-frame boundary checks, and active layer discontinuity
/// boundaries (`active_range`, `weight_keys`, `Step` keys), honoring animated `prop.tracks`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn measure_moving_grip_error(
    skeleton: &Skeleton,
    stack: &LayerStack,
    prop: &AttachedProp,
    clip_index: Option<usize>,
    hand_bone: usize,
    hand_local_pt: Vec3,
    resolved_windows: &[(f64, f64, Vec3, Vec3, f64)],
    case_id: &str,
    stage: &str,
    label: &str,
) -> MetricRecord {
    measure_moving_grip_error_with_centers(
        skeleton,
        stack,
        prop,
        clip_index,
        hand_bone,
        hand_local_pt,
        resolved_windows,
        &[],
        case_id,
        stage,
        label,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn measure_moving_grip_error_with_centers(
    skeleton: &Skeleton,
    stack: &LayerStack,
    prop: &AttachedProp,
    clip_index: Option<usize>,
    hand_bone: usize,
    hand_local_pt: Vec3,
    resolved_windows: &[(f64, f64, Vec3, Vec3, f64)],
    extra_centers: &[f64],
    case_id: &str,
    stage: &str,
    label: &str,
) -> MetricRecord {
    let clip_name = stack.base.name.as_str();
    let fps = stack.fps().max(1.0);
    let dt = 1.0 / fps as f64;
    let mpu = physical_metres_per_unit(skeleton) as f64;
    let metric = format!("grip_error_{label}");
    let mut all_centers = super::metrics::layer_discontinuity_centers(stack);
    all_centers.extend_from_slice(extra_centers);
    all_centers.sort_by(f64::total_cmp);
    all_centers.dedup_by(|a, b| (*a - *b).abs() < 1e-6);
    let mut samples = Vec::new();
    for &(s, e, p_s, p_e, _) in resolved_windows {
        if e <= s + 1e-6 {
            continue;
        }
        let steps = (((e - s) / dt).round() as usize).max(1);
        let mut ts = Vec::with_capacity(steps + 24);
        for i in 0..=steps {
            let t = if i == steps { e } else { (s + i as f64 * dt).min(e) };
            ts.push(t);
        }
        for q in 1..=3 {
            let t_in = s + q as f64 * 0.25 * dt;
            if t_in < e {
                ts.push(t_in);
            }
            let t_out = e - q as f64 * 0.25 * dt;
            if t_out > s {
                ts.push(t_out);
            }
        }
        ts.extend(super::metrics::expand_discontinuity_samples(&all_centers, dt, s, e));
        ts.sort_by(f64::total_cmp);
        ts.dedup_by(|a, b| (*a - *b).abs() < 1e-6);
        for t in ts {
            let frac = ((t - s) / (e - s)).clamp(0.0, 1.0) as f32;
            let local_pt = p_s.lerp(p_e, frac);
            let wm = skeleton.compute_world_matrices(&stack.evaluate(skeleton, t));
            let pw = prop_world_matrix_at(&wm, prop, clip_index, t);
            let hand_pt = wm[hand_bone].transform_point3(hand_local_pt);
            let prop_pt = pw.transform_point3(local_pt);
            samples.push((t, hand_pt.distance(prop_pt) as f64 * mpu * 1000.0));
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

/// Runs W03 Weapon Inertia + Dual-Hand Grip Restoration & Switching on a copy of `stack`.
pub fn run_weapon_grip(
    skeleton: &Skeleton,
    stack: &LayerStack,
    props: &[AttachedProp],
    colliders: &[BodyCollider],
    cfg: &WeaponGripConfig,
) -> Result<(LayerStack, WeaponGripOutcome), String> {
    if skeleton.bones.is_empty() {
        return Err("스켈레톤이 비어 있습니다.".to_string());
    }
    let (prop_idx, prop) =
        select_prop_for_skeleton(skeleton, props, cfg.prop_index, cfg.prop_name.as_deref())?;
    let primary = cfg.primary_hand.unwrap_or(prop.socket_bone);
    if primary >= skeleton.bones.len() {
        return Err(format!("주손 본 인덱스가 범위를 벗어났습니다: {primary}"));
    }

    // Never force a secondary hand on a 1-handed weapon unless explicitly requested or windows exist.
    let secondary = if let Some(sh) = cfg.secondary_hand {
        if sh >= skeleton.bones.len() {
            return Err(format!("보조 손 본 인덱스가 범위를 벗어났습니다: {sh}"));
        }
        if sh == primary {
            return Err("주손과 보조 손에 같은 본을 지정할 수 없습니다.".to_string());
        }
        Some(sh)
    } else if !cfg.grip_windows.is_empty() {
        match find_hand_pair(skeleton).map(|(l, r)| if primary == r { l } else { r }) {
            Some(sh) if sh != primary => Some(sh),
            _ => {
                return Err(
                    "grip_windows가 지정되었지만 유효한 보조 손 본을 자동으로 찾지 못했습니다. 비인간형·커스텀 리그는 secondary_hand를 명시해 주세요."
                        .to_string(),
                );
            }
        }
    } else {
        None
    };

    let eval_clean = stack_for_op_input(stack, QualityOp::Grip);
    let dur = eval_clean.duration();
    let fps = eval_clean.fps().max(1.0) as f64;
    let dt = 1.0 / fps;
    let clip_idx = cfg.clip_index;

    for (wi, w) in cfg.grip_windows.iter().enumerate() {
        if !w.start_s.is_finite()
            || !w.end_s.is_finite()
            || !w.blend_s.is_finite()
            || w.blend_s < 0.0
            || w.start_s < 0.0
            || w.end_s <= w.start_s
            || w.end_s > dur + 1e-5
        {
            return Err(format!(
                "grip_windows[{wi}]: 파지 구간 [{}, {}]가 클립 길이(0~{dur:.3}s)를 벗어나거나 올바르지 않습니다.",
                w.start_s, w.end_s
            ));
        }
    }

    // Auto-collect hit markers if caller didn't specify explicit hit times.
    let mut hit_times = cfg.hit_times_s.clone();
    if hit_times.is_empty() {
        for m in &eval_clean.markers {
            let n = m.name.to_ascii_lowercase();
            if n.contains("hit")
                || n.contains("impact")
                || n.contains("strike")
                || n.contains("타격")
                || n.contains("접촉")
            {
                hit_times.push(m.time);
            }
        }
    }

    let full_window = vec![(0.0, dur)];
    let secondary_hand_pt = cfg.secondary_hand_local.map(Vec3::from_array).unwrap_or(Vec3::ZERO);

    let inferred_sec_local = |t_ref: f64| -> Vec3 {
        let Some(sh) = secondary else { return Vec3::ZERO };
        let p = eval_clean.evaluate_layers_only(skeleton, t_ref.clamp(0.0, dur));
        let wm = skeleton.compute_world_matrices(&p);
        let pw = prop_world_matrix_at(&wm, prop, clip_idx, t_ref.clamp(0.0, dur));
        let sh_world = wm[sh].transform_point3(secondary_hand_pt);
        pw.inverse().transform_point3(sh_world)
    };

    // Build concrete grip segments for the off-hand.
    let resolved_windows: Vec<(f64, f64, Vec3, Vec3, f64)> = if secondary.is_some() {
        if cfg.grip_windows.is_empty() {
            let pt = inferred_sec_local(0.0);
            vec![(0.0, dur, pt, pt, 0.0)]
        } else {
            cfg.grip_windows
                .iter()
                .map(|w| {
                    let s = w.start_s.clamp(0.0, dur);
                    let e = w.end_s.clamp(0.0, dur);
                    let p_s = w
                        .prop_local_start
                        .map(Vec3::from_array)
                        .unwrap_or_else(|| inferred_sec_local(s));
                    let p_e = w.prop_local_end.map(Vec3::from_array).unwrap_or(p_s);
                    (s, e, p_s, p_e, w.blend_s.max(0.0))
                })
                .collect()
        }
    } else {
        Vec::new()
    };

    let resolved_grip_windows: Vec<GripWindow> = resolved_windows
        .iter()
        .map(|&(s, e, p_s, p_e, blend)| GripWindow {
            start_s: s,
            end_s: e,
            prop_local_start: Some(p_s.to_array()),
            prop_local_end: Some(p_e.to_array()),
            blend_s: blend,
        })
        .collect();

    // Use uniform integer grid timestamps so uniform-sampled FBX export (30fps & 60fps)
    // preserves full-lock plateaus identically with zero half-frame interpolation drop-off!
    let solve_times = frame_times(&eval_clean);

    let base_poses: Vec<Vec<Transform>> = solve_times
        .iter()
        .map(|&t| eval_clean.evaluate_layers_only(skeleton, t))
        .collect();
    let eval_before_poses: Vec<Vec<Transform>> = solve_times
        .iter()
        .map(|&t| eval_clean.evaluate(skeleton, t))
        .collect();
    let eval_before_worlds: Vec<Vec<Mat4>> = eval_before_poses
        .iter()
        .map(|p| skeleton.compute_world_matrices(p))
        .collect();

    let mut warnings = Vec::new();
    let primary_pts = resolve_primary_grip_points(
        skeleton,
        &eval_clean,
        prop,
        clip_idx,
        primary,
        cfg.primary_hand_local,
        cfg.prop_primary_local,
    );
    let primary_grip_before = if let Some((ph, pp)) = primary_pts {
        measure_grip_error_in_clip(
            skeleton,
            &eval_clean,
            prop,
            clip_idx,
            primary,
            ph,
            pp,
            &full_window,
            "w03",
            "before",
            "primary",
        )
    } else {
        warnings.push(
            "주손 접점(primary_hand_local / prop_primary_local)이 미지정이고 소품 오프셋과 저장 파지점이 일치하지 않습니다."
                .to_string(),
        );
        MetricRecord::skipped(
            "w03",
            &eval_clean.base.name,
            eval_clean.fps(),
            "before",
            "grip_error_primary",
            "mm",
            "주손 접점 미지정(primary_hand_local / prop_primary_local 필요)",
        )
    };
    let secondary_grip_before = if let Some(sh) = secondary {
        measure_moving_grip_error(
            skeleton,
            &eval_clean,
            prop,
            clip_idx,
            sh,
            secondary_hand_pt,
            &resolved_windows,
            "w03",
            "before",
            "secondary",
        )
    } else {
        MetricRecord::skipped(
            "w03",
            &eval_clean.base.name,
            eval_clean.fps(),
            "before",
            "grip_error_secondary",
            "mm",
            "한손 무기(보조 손 미지정)",
        )
    };

    let peak_before = peak_tip_speed_mps(skeleton, &eval_clean, prop, clip_idx, &solve_times);
    let locked_set: BTreeSet<usize> = cfg.locked_bones.iter().copied().collect();

    // Step 1: Weapon inertia pass on a constraint-free working copy (protecting hit first-contact timing).
    let mut after_inertia_poses = base_poses.clone();
    if cfg.enable_inertia && !locked_set.contains(&primary) {
        let mut inertia_stack = eval_clean.clone();
        inertia_stack.constraints.clear();
        let range = PhysicsRangeConfig {
            use_subrange: false,
            start_time: 0.0,
            end_time: dur,
            blend_sec: 0.06,
        };
        let _ = bake_weapon_inertia_to_layer(
            skeleton,
            &mut inertia_stack,
            &[primary],
            &cfg.inertia,
            &range,
        )?;
        let raw_inertia: Vec<Vec<Transform>> = solve_times
            .iter()
            .map(|&t| inertia_stack.evaluate_layers_only(skeleton, t))
            .collect();

        // Pin inertia smoothly to 0 across [ht - dt, ht + dt] around every hit timestamp so
        // both integer-frame and sub-frame first-contact plane crossings stay within <= 0.25F.
        let pin_half_s = dt * 1.05;
        let ramp_half_s = (3.0 * dt).max(0.05);
        for (fi, &t) in solve_times.iter().enumerate() {
            let mut weight = 1.0_f32;
            for &ht in &hit_times {
                let d = (t - ht).abs();
                if d <= pin_half_s {
                    weight = 0.0;
                    break;
                } else if d < ramp_half_s {
                    let frac = ((d - pin_half_s) / (ramp_half_s - pin_half_s)).clamp(0.0, 1.0) as f32;
                    weight = weight.min(smoothstep(frac));
                }
            }
            if weight < 0.999 {
                let mut blended = base_poses[fi].clone();
                for (b, tf) in blended.iter_mut().enumerate() {
                    if !locked_set.contains(&b) {
                        tf.rotation = tf.rotation.slerp(raw_inertia[fi][b].rotation, weight).normalize();
                    }
                }
                after_inertia_poses[fi] = blended;
            } else {
                let mut p = raw_inertia[fi].clone();
                for &lb in &locked_set {
                    if lb < p.len() {
                        p[lb] = base_poses[fi][lb];
                    }
                }
                after_inertia_poses[fi] = p;
            }
        }
    }

    // Step 2: Re-solve secondary hand IK onto the updated weapon grip across every grip window.
    // Snap each full-lock plateau outward to enclosing integer frames [lock_s, lock_e] so
    // half-frame start/end (e.g. 0.15s = 4.5F at 30fps) stays locked even after integer-frame FBX export!
    let mut out_poses = after_inertia_poses.clone();
    let limiter = cfg.apply_limits.then(|| Limiter::new(skeleton));
    let mut unreachable_frames: Vec<(f64, f64)> = Vec::new();
    let mpu = physical_metres_per_unit(skeleton) as f64;

    if let Some(sh) = secondary {
        let Some(chain) = ik_joints(skeleton, sh).filter(|c| c.len() >= 3) else {
            return Err(format!(
                "보조 손({})의 3관절 팔 체인을 찾지 못했습니다.",
                skeleton.bones[sh].name
            ));
        };
        let arm = [chain[chain.len() - 3], chain[chain.len() - 2], chain[chain.len() - 1]];

        let win_rel_rots: Vec<Quat> = resolved_windows
            .iter()
            .map(|&(s, ..)| {
                let p = eval_clean.evaluate_layers_only(skeleton, s);
                let wm = skeleton.compute_world_matrices(&p);
                let pw = prop_world_matrix_at(&wm, prop, clip_idx, s);
                let prop_rot = pw.to_scale_rotation_translation().1;
                let hand_rot = wm[sh].to_scale_rotation_translation().1;
                (prop_rot.conjugate() * hand_rot).normalize()
            })
            .collect();

        let snapped_windows: Vec<(f64, f64, f64, f64, Vec3, Vec3, f64)> = resolved_windows
            .iter()
            .map(|&(s, e, p_s, p_e, blend)| {
                let lock_s = ((s * fps).floor() / fps).clamp(0.0, dur);
                let lock_e = ((e * fps).ceil() / fps).clamp(lock_s, dur);
                (s, e, lock_s, lock_e, p_s, p_e, blend)
            })
            .collect();

        for (fi, &t) in solve_times.iter().enumerate() {
            let mut active: Option<(usize, f32, Vec3)> = None;
            for (wi, &(s, e, lock_s, lock_e, p_s, p_e, blend)) in snapped_windows.iter().enumerate() {
                if t >= lock_s - 1e-6 && t <= lock_e + 1e-6 {
                    let frac = if e > s + 1e-6 {
                        ((t - s) / (e - s)).clamp(0.0, 1.0) as f32
                    } else {
                        0.0
                    };
                    active = Some((wi, 1.0, p_s.lerp(p_e, frac)));
                    break;
                } else if blend > 1e-5 {
                    let dist = (lock_s - t).max(t - lock_e);
                    if dist < blend {
                        let w = smoothstep((1.0 - dist / blend) as f32);
                        let local_pt = if t < lock_s { p_s } else { p_e };
                        if active.is_none_or(|(_, prev_w, _)| w > prev_w) {
                            active = Some((wi, w, local_pt));
                        }
                    }
                }
            }
            let Some((wi, weight, local_pt)) = active else {
                continue;
            };

            let mut pose = out_poses[fi].clone();
            let wm = skeleton.compute_world_matrices(&pose);
            let pw = prop_world_matrix_at(&wm, prop, clip_idx, t);
            let prop_rot = pw.to_scale_rotation_translation().1;
            let desired_hand_rot = (prop_rot * win_rel_rots[wi]).normalize();
            let cur_hand_rot = wm[sh].to_scale_rotation_translation().1;
            let blended_hand_rot = cur_hand_rot.slerp(desired_hand_rot, weight).normalize();

            let grip_world = pw.transform_point3(local_pt);
            let desired_wrist = grip_world - blended_hand_rot * secondary_hand_pt;
            let cur_wrist = wm[sh].w_axis.truncate();
            let target_wrist = cur_wrist.lerp(desired_wrist, weight);

            let shoulder = wm[arm[0]].w_axis.truncate();
            let elbow = wm[arm[1]].w_axis.truncate();
            let l1 = shoulder.distance(elbow);
            let l2 = elbow.distance(cur_wrist);
            let safe_reach = knee_reach(l1, l2);
            let req_dist = shoulder.distance(target_wrist);
            if weight > 0.99 && req_dist > safe_reach + 0.005 / mpu as f32 {
                let miss_mm = (req_dist - safe_reach) as f64 * mpu * 1000.0;
                unreachable_frames.push((t, (miss_mm * 100.0).round() / 100.0));
            }

            let safe_target = shoulder + (target_wrist - shoulder).clamp_length_max(safe_reach);
            pose = solve_limb_with_limits(
                skeleton,
                &pose,
                &arm,
                safe_target,
                None,
                None,
                limiter.as_ref(),
            );
            set_world_rotation(skeleton, &mut pose, sh, blended_hand_rot);
            if let Some(lim) = &limiter {
                lim.clamp(skeleton, &after_inertia_poses[fi], &mut pose, &[sh]);
            }
            for &lb in &locked_set {
                if lb < pose.len() {
                    pose[lb] = base_poses[fi][lb];
                }
            }
            out_poses[fi] = pose;
        }
    }

    // Snapshot resolved config for canonical replay and W00 consistency.
    let mut resolved_cfg = cfg.clone();
    resolved_cfg.prop_index = Some(prop_idx);
    resolved_cfg.prop_name = None;
    resolved_cfg.primary_hand = Some(primary);
    resolved_cfg.secondary_hand = secondary;
    if let Some((ph, pp)) = primary_pts {
        resolved_cfg.primary_hand_local = Some(ph.to_array());
        resolved_cfg.prop_primary_local = Some(pp.to_array());
    }
    resolved_cfg.secondary_hand_local = Some(secondary_hand_pt.to_array());
    resolved_cfg.grip_windows = resolved_grip_windows.clone();
    resolved_cfg.hit_times_s = hit_times.clone();
    let params_snap = serde_json::to_value(&resolved_cfg).ok();
    let replay_cache = QualityReplayCache(Arc::new(QualityReplayState {
        props: props.to_vec(),
        colliders: colliders.to_vec(),
        locked_bones: cfg.locked_bones.clone(),
    }));

    // Write dedicated managed Override layer respecting locked_bones BEFORE measuring final metrics!
    let mut result_stack = stack.clone();
    let changed_indices = write_quality_layer(
        skeleton,
        &mut result_stack,
        QualityOp::Grip,
        LayerMode::Override,
        &solve_times,
        &base_poses,
        &out_poses,
        false,
        &cfg.locked_bones,
        params_snap,
    );
    if let Some(layer) = result_stack
        .layers
        .iter_mut()
        .find(|l| l.managed_quality.as_deref() == Some(QualityOp::Grip.as_str()))
    {
        layer.managed_replay_cache = Some(replay_cache);
    }

    // Final evaluated diagnostics directly on the EXACT returned `result_stack` (preserving its
    // real layer ordering, constraints, and props so report, W00, saved project, and FBX never diverge).
    let primary_grip_after = if let Some((ph, pp)) = primary_pts {
        measure_grip_error_in_clip(
            skeleton,
            &result_stack,
            prop,
            clip_idx,
            primary,
            ph,
            pp,
            &full_window,
            "w03",
            "after",
            "primary",
        )
    } else {
        MetricRecord::skipped(
            "w03",
            &eval_clean.base.name,
            eval_clean.fps(),
            "after",
            "grip_error_primary",
            "mm",
            "주손 접점 미지정(primary_hand_local / prop_primary_local 필요)",
        )
    };
    let secondary_grip_after = if let Some(sh) = secondary {
        measure_moving_grip_error(
            skeleton,
            &result_stack,
            prop,
            clip_idx,
            sh,
            secondary_hand_pt,
            &resolved_windows,
            "w03",
            "after",
            "secondary",
        )
    } else {
        MetricRecord::skipped(
            "w03",
            &eval_clean.base.name,
            eval_clean.fps(),
            "after",
            "grip_error_secondary",
            "mm",
            "한손 무기(보조 손 미지정)",
        )
    };

    let peak_after = peak_tip_speed_mps(skeleton, &result_stack, prop, clip_idx, &solve_times);
    let peak_speed_ratio = if peak_before > 1e-4 {
        peak_after / peak_before
    } else {
        1.0
    };

    // Check blade-edge orientation flip using prop-local edge (applying offset once).
    let mut blade_flipped_frames = 0usize;
    if let Some(edge_socket) = blade_edge(prop) {
        let edge_prop_local = prop.local_offset.rotation.conjugate() * edge_socket;
        for (fi, &t) in solve_times.iter().enumerate() {
            let pw_before = prop_world_matrix_at(&eval_before_worlds[fi], prop, clip_idx, t);
            let wm_after = skeleton.compute_world_matrices(&result_stack.evaluate(skeleton, t));
            let pw_after = prop_world_matrix_at(&wm_after, prop, clip_idx, t);
            let eb = pw_before.transform_vector3(edge_prop_local).normalize_or_zero();
            let ea = pw_after.transform_vector3(edge_prop_local).normalize_or_zero();
            if eb.length_squared() > 0.5 && ea.length_squared() > 0.5 && eb.dot(ea) < 0.0 {
                blade_flipped_frames += 1;
            }
        }
    }

    // Per-frame `(part_id, collider_idx)` new torso collisions (secondary arm + weapon).
    let new_torso_collisions = if cfg.check_torso_collision {
        let cols = if colliders.is_empty() {
            auto_generate_colliders(skeleton, &[])
        } else {
            colliders.to_vec()
        };
        let check_bones = secondary
            .and_then(|sh| ik_joints(skeleton, sh).or_else(|| Some(vec![sh])))
            .unwrap_or_default();
        let eval_after_poses: Vec<Vec<Transform>> = solve_times
            .iter()
            .map(|&t| result_stack.evaluate(skeleton, t))
            .collect();
        let before_pairs = frame_torso_collision_pairs(
            skeleton,
            &eval_before_poses,
            &solve_times,
            &check_bones,
            prop,
            clip_idx,
            &cols,
        );
        let after_pairs = frame_torso_collision_pairs(
            skeleton,
            &eval_after_poses,
            &solve_times,
            &check_bones,
            prop,
            clip_idx,
            &cols,
        );
        before_pairs
            .iter()
            .zip(&after_pairs)
            .map(|(b, a)| a.difference(b).count())
            .sum()
    } else {
        0
    };

    // Measure actual first-contact plane-crossing timing shift (no peak-speed skip loophole).
    let (hit_timing_shift_raw, missed_contact) = measure_first_contact_shift_frames(
        skeleton,
        &eval_clean,
        &result_stack,
        prop,
        clip_idx,
        &hit_times,
        dt,
        dur,
    );
    let hit_timing_shift_frames = hit_timing_shift_raw.map(|v| (v * 10000.0).round() / 10000.0);

    // Build fail-closed gate verdict (`passed == false` allows preview diagnostics but blocks apply).
    let mut failure_reasons = Vec::new();
    if primary_pts.is_none() {
        failure_reasons.push(
            "주손 파지 접점을 확정할 수 없어(소품 오프셋·저장 파지점 불일치) 적용을 차단했습니다."
                .to_string(),
        );
    }
    if !unreachable_frames.is_empty() {
        let (worst_t, worst_mm) = unreachable_frames
            .iter()
            .copied()
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .unwrap();
        failure_reasons.push(format!(
            "보조 손이 무기 손잡이에 닿지 않는 구간이 {}프레임 있습니다(최악 {worst_t:.3}s, 부족 {worst_mm:.1}mm).",
            unreachable_frames.len()
        ));
    }
    if primary_grip_after.verdict == MetricVerdict::Fail {
        let wt = primary_grip_after
            .worst_time_s
            .map(|t| format!(", 최악 시각 {t:.4}s"))
            .unwrap_or_default();
        failure_reasons.push(format!(
            "주손 파지 오차가 기준(p95 5mm / max 10mm)을 초과했습니다(p95 {:?}mm, max {:?}mm{wt}).",
            primary_grip_after.p95, primary_grip_after.max
        ));
    }
    if secondary.is_some()
        && (secondary_grip_after.verdict == MetricVerdict::Skipped
            || secondary_grip_after.sample_count == 0)
    {
        failure_reasons.push(
            "보조 손 파지 구간에 유효한 측정 표본이 없어 적용을 차단했습니다.".to_string(),
        );
    } else if secondary_grip_after.verdict == MetricVerdict::Fail {
        let wt = secondary_grip_after
            .worst_time_s
            .map(|t| format!(", 최악 시각 {t:.4}s"))
            .unwrap_or_default();
        failure_reasons.push(format!(
            "보조 손 파지 오차가 기준(p95 5mm / max 10mm)을 초과했습니다(p95 {:?}mm, max {:?}mm{wt}).",
            secondary_grip_after.p95, secondary_grip_after.max
        ));
    }
    if peak_before > 1e-3 && peak_speed_ratio < 0.95 {
        failure_reasons.push(format!(
            "무기 최고 속도가 원본의 {:.1}%로 줄었습니다(기준 95% 이상).",
            peak_speed_ratio * 100.0
        ));
    }
    if blade_flipped_frames > 0 {
        failure_reasons.push(format!(
            "무기 날 방향이 반전된 프레임이 {blade_flipped_frames}개 있습니다."
        ));
    }
    if new_torso_collisions > 0 {
        failure_reasons.push(format!(
            "보정 후 몸통 충돌이 {new_torso_collisions}건 새로 생겼습니다."
        ));
    }
    if missed_contact {
        failure_reasons.push(
            "타격 첫 접촉 평면 통과를 확인하지 못해 적용을 차단했습니다.".to_string(),
        );
    } else if let Some(shift) = hit_timing_shift_frames {
        if shift > 0.25 + 1e-4 {
            failure_reasons.push(format!(
                "타격 첫 접촉 시각이 {shift:.3}프레임 밀렸습니다(기준 0.25프레임 이내)."
            ));
        }
    }
    for r in &failure_reasons {
        warnings.push(r.clone());
    }
    let passed = failure_reasons.is_empty();

    let changed_bones: Vec<String> = changed_indices
        .into_iter()
        .filter_map(|b| skeleton.bones.get(b).map(|bone| bone.name.clone()))
        .collect();

    Ok((
        result_stack,
        WeaponGripOutcome {
            layer_name: GRIP_LAYER.to_string(),
            prop_name: prop.name.clone(),
            resolved_prop_index: prop_idx,
            primary_hand: skeleton.bones[primary].name.clone(),
            secondary_hand: secondary.map(|b| skeleton.bones[b].name.clone()),
            resolved_grip_windows,
            primary_grip_before,
            primary_grip_after,
            secondary_grip_before,
            secondary_grip_after,
            peak_tip_speed_before_mps: (peak_before * 1000.0).round() / 1000.0,
            peak_tip_speed_after_mps: (peak_after * 1000.0).round() / 1000.0,
            peak_speed_ratio: (peak_speed_ratio * 10000.0).round() / 10000.0,
            blade_flipped_frames,
            new_torso_collisions,
            hit_timing_shift_frames,
            unreachable_frames,
            changed_bones,
            passed,
            failure_reasons,
            warnings,
        },
    ))
}

/// Independently re-verifies ALL 7 W03 quality gates (primary grip, secondary grip, tip speed
/// >= 95%, blade-edge flip == 0, pair-level torso collisions == 0, first-contact <= 0.25F) on
/// a final post-restore stack compared against `before_without_grip`.
pub(crate) fn verify_grip_gates_on_stack(
    skeleton: &Skeleton,
    before_without_grip: &LayerStack,
    after_stack: &LayerStack,
    props: &[AttachedProp],
    colliders: &[BodyCollider],
    cfg: &WeaponGripConfig,
) -> Result<(bool, Vec<String>), String> {
    let (_, prop) =
        select_prop_for_skeleton(skeleton, props, cfg.prop_index, cfg.prop_name.as_deref())?;
    let primary = cfg.primary_hand.unwrap_or(prop.socket_bone);
    let dur = after_stack.duration();
    let fps = after_stack.fps().max(1.0) as f64;
    let dt = 1.0 / fps;
    let clip_idx = cfg.clip_index;
    let solve_times = frame_times(after_stack);
    let mut failure_reasons = Vec::new();

    let primary_pts = resolve_primary_grip_points(
        skeleton,
        after_stack,
        prop,
        clip_idx,
        primary,
        cfg.primary_hand_local,
        cfg.prop_primary_local,
    );
    if let Some((ph, pp)) = primary_pts {
        let pm = measure_grip_error_in_clip(
            skeleton,
            after_stack,
            prop,
            clip_idx,
            primary,
            ph,
            pp,
            &[(0.0, dur)],
            "replay_check",
            "after",
            "primary",
        );
        if pm.verdict == MetricVerdict::Fail {
            failure_reasons.push(format!(
                "[재계산 후 주손 파지 이탈] p95={:?}mm max={:?}mm",
                pm.p95, pm.max
            ));
        }
    } else {
        failure_reasons.push("[재계산 후 주손 접점 미확정]".to_string());
    }

    if let Some(sh) = cfg.secondary_hand {
        let sh_pt = cfg.secondary_hand_local.map(Vec3::from_array).unwrap_or(Vec3::ZERO);
        let rwins: Vec<(f64, f64, Vec3, Vec3, f64)> = cfg
            .grip_windows
            .iter()
            .filter_map(|w| {
                let ps = Vec3::from_array(w.prop_local_start?);
                let pe = Vec3::from_array(w.prop_local_end.unwrap_or(w.prop_local_start?));
                Some((w.start_s, w.end_s, ps, pe, w.blend_s))
            })
            .collect();
        let sm = measure_moving_grip_error(
            skeleton,
            after_stack,
            prop,
            clip_idx,
            sh,
            sh_pt,
            &rwins,
            "replay_check",
            "after",
            "secondary",
        );
        if sm.verdict == MetricVerdict::Skipped || sm.sample_count == 0 {
            failure_reasons.push("[재계산 후 보조 손 표본 없음]".to_string());
        } else if sm.verdict == MetricVerdict::Fail {
            failure_reasons.push(format!(
                "[재계산 후 보조 손 파지 이탈] p95={:?}mm max={:?}mm",
                sm.p95, sm.max
            ));
        }
    }

    let peak_before = peak_tip_speed_mps(skeleton, before_without_grip, prop, clip_idx, &solve_times);
    let peak_after = peak_tip_speed_mps(skeleton, after_stack, prop, clip_idx, &solve_times);
    if peak_before > 1e-3 && (peak_after / peak_before) < 0.95 {
        failure_reasons.push(format!(
            "[재계산 후 무기 최고 속도 저하] 원본의 {:.1}% (기준 95% 이상)",
            (peak_after / peak_before) * 100.0
        ));
    }

    if let Some(edge_socket) = blade_edge(prop) {
        let edge_prop_local = prop.local_offset.rotation.conjugate() * edge_socket;
        let mut flipped = 0usize;
        for &t in &solve_times {
            let wm_b = skeleton.compute_world_matrices(&before_without_grip.evaluate(skeleton, t));
            let wm_a = skeleton.compute_world_matrices(&after_stack.evaluate(skeleton, t));
            let eb = prop_world_matrix_at(&wm_b, prop, clip_idx, t)
                .transform_vector3(edge_prop_local)
                .normalize_or_zero();
            let ea = prop_world_matrix_at(&wm_a, prop, clip_idx, t)
                .transform_vector3(edge_prop_local)
                .normalize_or_zero();
            if eb.length_squared() > 0.5 && ea.length_squared() > 0.5 && eb.dot(ea) < 0.0 {
                flipped += 1;
            }
        }
        if flipped > 0 {
            failure_reasons.push(format!("[재계산 후 무기 날 반전] {flipped}프레임"));
        }
    }

    if cfg.check_torso_collision {
        let cols = if colliders.is_empty() {
            auto_generate_colliders(skeleton, &[])
        } else {
            colliders.to_vec()
        };
        let check_bones = cfg
            .secondary_hand
            .and_then(|sh| ik_joints(skeleton, sh).or_else(|| Some(vec![sh])))
            .unwrap_or_default();
        let before_poses: Vec<Vec<Transform>> = solve_times
            .iter()
            .map(|&t| before_without_grip.evaluate(skeleton, t))
            .collect();
        let after_poses: Vec<Vec<Transform>> = solve_times
            .iter()
            .map(|&t| after_stack.evaluate(skeleton, t))
            .collect();
        let bp = frame_torso_collision_pairs(
            skeleton, &before_poses, &solve_times, &check_bones, prop, clip_idx, &cols,
        );
        let ap = frame_torso_collision_pairs(
            skeleton, &after_poses, &solve_times, &check_bones, prop, clip_idx, &cols,
        );
        let new_cols: usize = bp.iter().zip(&ap).map(|(b, a)| a.difference(b).count()).sum();
        if new_cols > 0 {
            failure_reasons.push(format!("[재계산 후 신규 몸통 충돌] {new_cols}건"));
        }
    }

    let mut hit_times = cfg.hit_times_s.clone();
    if hit_times.is_empty() {
        for m in &before_without_grip.markers {
            let n = m.name.to_ascii_lowercase();
            if n.contains("hit") || n.contains("impact") || n.contains("strike") || n.contains("타격") || n.contains("접촉") {
                hit_times.push(m.time);
            }
        }
    }
    let (shift, missed) = measure_first_contact_shift_frames(
        skeleton, before_without_grip, after_stack, prop, clip_idx, &hit_times, dt, dur,
    );
    if missed {
        failure_reasons.push("[재계산 후 타격 첫 접촉 미통과]".to_string());
    } else if let Some(sf) = shift {
        if sf > 0.25 + 1e-4 {
            failure_reasons.push(format!(
                "[재계산 후 타격 첫 접촉 이탈] {sf:.3}프레임 (기준 0.25프레임 이내)"
            ));
        }
    }

    Ok((failure_reasons.is_empty(), failure_reasons))
}
