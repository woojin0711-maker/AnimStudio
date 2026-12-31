//! Additional bone-based procedural auto-corrections (100% existing-skeleton & FBX compatible):
//! - Motion Warping (T035): C2 minimum-jerk root translation/yaw warping to hit target position/facing.
//! - Procedural Leaning (T037): acceleration & centripetal turn lean with double-lean avoidance.
//! - Procedural Hit Reaction (T050/T053): body-part impulse recoil cascade + damped recovery.
//! - Active Ragdoll / Physical Animation (T049): PD-spring target-pose tracking under external force.
//! - Look At / Aim Offset (T074/T055): distributed spine/neck/head/eye aiming with rear-flip taper.
//! - One-Euro Motion Filtering (T017): speed-adaptive low-pass jitter filter preserving strike peaks.
//! - Support Polygon Balance (T043/T052): CoM stabilization inside planted-feet support polygon.
//! - Independent Procedural Breathing (T073): loop-exact phase-staggered chest/shoulder breathing.

use std::collections::BTreeSet;
use std::f32::consts::TAU;

use glam::{Mat4, Quat, Vec2, Vec3};
use serde::{Deserialize, Serialize};

use crate::anatomy::{physical_metres_per_unit, Limiter};
use crate::ik::{knee_reach, solve_limb_with_limits};
use crate::layer::{LayerMode, LayerStack};
use crate::limbs::read_body;
use crate::motion_ops::bone_for_role;
use crate::pose_tools::{
    character_forward, compute_com_and_support, find_pelvis_or_root_bone, set_world_rotation,
};
use crate::skeleton::{Skeleton, Transform};

use super::metrics::{
    measure_balance_excursion, quat_shortest_rotvec, support_polygon_excursion, MetricRecord,
};
use super::{frame_times, is_root_or_pelvis, stack_for_op_input, write_quality_layer, QualityOp};

pub const MOTION_WARP_LAYER: &str = "Quality: Motion Warp";
pub const LEAN_LAYER: &str = "Quality: Lean";
pub const HIT_REACTION_LAYER: &str = "Quality: Hit Reaction";
pub const ACTIVE_RAGDOLL_LAYER: &str = "Quality: Active Ragdoll";
pub const LOOK_AT_LAYER: &str = "Quality: Look At";
pub const MOTION_FILTER_LAYER: &str = "Quality: Motion Filter";
pub const BALANCE_LAYER: &str = "Quality: Balance";
pub const BREATHING_LAYER: &str = "Quality: Breathing";

fn min_jerk(u: f32) -> f32 {
    let x = u.clamp(0.0, 1.0);
    x * x * x * (10.0 + x * (-15.0 + 6.0 * x))
}

fn smoothstep(u: f32) -> f32 {
    let x = u.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

fn world_pos(wm: &[Mat4], b: usize) -> Vec3 {
    wm[b].w_axis.truncate()
}

fn apply_world_delta_rot(skeleton: &Skeleton, pose: &mut [Transform], bone: usize, delta_world: Quat) {
    let wm = skeleton.compute_world_matrices(pose);
    let cur = wm[bone].to_scale_rotation_translation().1;
    set_world_rotation(skeleton, pose, bone, (delta_world * cur).normalize());
}

fn collect_bones_matching(skeleton: &Skeleton, needles: &[&str]) -> Vec<usize> {
    let mut out: Vec<usize> = skeleton
        .bones
        .iter()
        .enumerate()
        .filter(|(_, b)| {
            let n = b.name.to_ascii_lowercase();
            needles.iter().any(|needle| n.contains(needle))
        })
        .map(|(i, _)| i)
        .collect();
    let depth = |mut b: usize| -> usize {
        let mut d = 0;
        while let Some(p) = skeleton.bones[b].parent {
            d += 1;
            b = p;
            if d > skeleton.bones.len() {
                break;
            }
        }
        d
    };
    out.sort_by_key(|&b| depth(b));
    out
}

fn resolve_window(stack: &LayerStack, start_s: Option<f64>, end_s: Option<f64>) -> Result<(f64, f64), String> {
    let dur = stack.duration();
    let t0 = start_s.unwrap_or(0.0);
    let t1 = end_s.unwrap_or(dur);
    if !t0.is_finite() || !t1.is_finite() || t0 < 0.0 || t1 <= t0 || t1 > dur + 1e-5 {
        return Err(format!(
            "시간 구간 [{t0}, {t1}]가 클립 길이(0~{dur:.3}s)를 벗어나거나 올바르지 않습니다."
        ));
    }
    Ok((t0.min(dur), t1.min(dur)))
}

// ---------------------------------------------------------------------------
// 1. Motion Warping (T035)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MotionWarpConfig {
    /// Start of warp window (s). Defaults to 0.0.
    pub start_s: Option<f64>,
    /// End of warp window (s), i.e., target arrival/strike time. Defaults to clip duration.
    pub end_s: Option<f64>,
    /// Target world XZ (and optional Y) position at `end_s` (m).
    pub target_pos: [f32; 3],
    /// Warp horizontal X/Z translation.
    pub warp_translation: bool,
    /// Also warp vertical Y translation.
    pub warp_y: bool,
    /// Optional target facing yaw in degrees (0 = +Z, 90 = +X).
    pub target_yaw_deg: Option<f32>,
    /// Hold the accumulated offset after `end_s` (true for forward-advancing attacks).
    pub preserve_post_offset: bool,
    /// Optional specific mover bone; defaults to root/pelvis.
    pub mover_bone: Option<usize>,
}

impl Default for MotionWarpConfig {
    fn default() -> Self {
        Self {
            start_s: None,
            end_s: None,
            target_pos: [0.0, 0.0, 1.5],
            warp_translation: true,
            warp_y: false,
            target_yaw_deg: None,
            preserve_post_offset: true,
            mover_bone: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MotionWarpOutcome {
    pub layer_name: String,
    pub mover_bone: String,
    pub window_s: (f64, f64),
    pub delta_pos_m: [f32; 3],
    pub delta_yaw_deg: f32,
    pub arrival_error_mm: f64,
    pub changed_bones: Vec<String>,
    pub warnings: Vec<String>,
}

pub fn run_motion_warp(
    skeleton: &Skeleton,
    stack: &LayerStack,
    cfg: &MotionWarpConfig,
) -> Result<(LayerStack, MotionWarpOutcome), String> {
    if skeleton.bones.is_empty() {
        return Err("스켈레톤이 비어 있습니다.".to_string());
    }
    if cfg.target_pos.iter().any(|v| !v.is_finite()) {
        return Err("target_pos에 유한하지 않은 값이 있습니다.".to_string());
    }
    if let Some(y) = cfg.target_yaw_deg {
        if !y.is_finite() || y.abs() > 360.0 {
            return Err("target_yaw_deg는 -360~360도 사이의 유한한 값이어야 합니다.".to_string());
        }
    }
    let (t0, t1) = resolve_window(stack, cfg.start_s, cfg.end_s)?;
    let mover = cfg
        .mover_bone
        .or_else(|| {
            skeleton
                .bones
                .iter()
                .position(|b| b.name.eq_ignore_ascii_case("root"))
        })
        .or_else(|| find_pelvis_or_root_bone(skeleton))
        .ok_or_else(|| "이동시킬 루트/골반 본을 찾지 못했습니다.".to_string())?;
    if mover >= skeleton.bones.len() {
        return Err(format!("존재하지 않는 본 인덱스입니다: {mover}"));
    }

    let eval_clean = stack_for_op_input(stack, QualityOp::MotionWarp);

    let times = frame_times(&eval_clean);
    let base_poses: Vec<Vec<Transform>> = times
        .iter()
        .map(|&t| eval_clean.evaluate_layers_only(skeleton, t))
        .collect();
    let end_pose = eval_clean.evaluate_layers_only(skeleton, t1);
    let end_w = skeleton.compute_world_matrices(&end_pose);
    let cur_end_pos = world_pos(&end_w, mover);
    let mpu = physical_metres_per_unit(skeleton);

    let mut delta_world = if cfg.warp_translation {
        let target = Vec3::from_array(cfg.target_pos) / mpu.max(1e-5);
        let mut d = target - cur_end_pos;
        if !cfg.warp_y {
            d.y = 0.0;
        }
        d
    } else {
        Vec3::ZERO
    };
    if !delta_world.is_finite() {
        delta_world = Vec3::ZERO;
    }

    let delta_yaw_rad = if let Some(target_deg) = cfg.target_yaw_deg {
        let fwd = character_forward(skeleton, &end_pose);
        let cur_yaw = fwd.x.atan2(fwd.z);
        (target_deg.to_radians() - cur_yaw + std::f32::consts::PI).rem_euclid(TAU)
            - std::f32::consts::PI
    } else {
        0.0
    };

    let mut out_poses = base_poses.clone();
    let span = (t1 - t0).max(1e-6);
    for (fi, &t) in times.iter().enumerate() {
        let w = if t <= t0 {
            0.0
        } else if t < t1 {
            min_jerk(((t - t0) / span) as f32)
        } else if cfg.preserve_post_offset {
            1.0
        } else {
            let tail = (eval_clean.duration() - t1).max(0.15);
            1.0 - min_jerk(((t - t1) / tail) as f32)
        };
        if w <= 1e-6 {
            continue;
        }
        let mut pose = base_poses[fi].clone();
        let wm = skeleton.compute_world_matrices(&pose);
        let parent_w = skeleton.bones[mover]
            .parent
            .map_or(Mat4::IDENTITY, |p| wm[p]);
        let inv_parent = parent_w.inverse();
        if delta_world.length_squared() > 1e-10 {
            pose[mover].translation += inv_parent.transform_vector3(delta_world * w);
        }
        if delta_yaw_rad.abs() > 1e-6 {
            apply_world_delta_rot(skeleton, &mut pose, mover, Quat::from_rotation_y(delta_yaw_rad * w));
        }
        out_poses[fi] = pose;
    }

    let mut result = stack.clone();
    let changed = write_quality_layer(
        skeleton,
        &mut result,
        QualityOp::MotionWarp,
        LayerMode::Override,
        &times,
        &base_poses,
        &out_poses,
        true,
        &[],
        serde_json::to_value(cfg).ok(),
    );
    super::replay_downstream_after_direct(skeleton, &mut result, QualityOp::MotionWarp, &[])?;

    let mut after_eval = eval_clean.clone();
    write_quality_layer(
        skeleton,
        &mut after_eval,
        QualityOp::MotionWarp,
        LayerMode::Override,
        &times,
        &base_poses,
        &out_poses,
        true,
        &[],
        None,
    );
    let after_end_w = skeleton.compute_world_matrices(&after_eval.evaluate_layers_only(skeleton, t1));
    let after_end_pos = world_pos(&after_end_w, mover);
    let expected_end = cur_end_pos + delta_world;
    let arrival_error_mm = (after_end_pos.distance(expected_end) * mpu * 1000.0) as f64;
    let delta_m = delta_world * mpu;

    let mut warnings = Vec::new();
    if delta_m.length() > 3.0 {
        warnings.push(format!(
            "목표 보정 거리({:.2}m)가 큽니다. 발 미끄러짐이 눈에 띌 수 있으니 보폭 보정을 함께 검토하세요.",
            delta_m.length()
        ));
    }

    let changed_bones = changed
        .into_iter()
        .filter_map(|b| skeleton.bones.get(b).map(|bone| bone.name.clone()))
        .collect();

    Ok((
        result,
        MotionWarpOutcome {
            layer_name: MOTION_WARP_LAYER.to_string(),
            mover_bone: skeleton.bones[mover].name.clone(),
            window_s: (t0, t1),
            delta_pos_m: [delta_m.x, delta_m.y, delta_m.z],
            delta_yaw_deg: (delta_yaw_rad.to_degrees() * 100.0).round() / 100.0,
            arrival_error_mm: (arrival_error_mm * 1000.0).round() / 1000.0,
            changed_bones,
            warnings,
        },
    ))
}

// ---------------------------------------------------------------------------
// 2. Procedural Leaning (T037)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProceduralLeanConfig {
    /// Forward/backward lean degrees per 1g (9.81 m/s²) linear horizontal acceleration.
    pub accel_lean_deg: f32,
    /// Bank/roll lean degrees per 1g centripetal turn acceleration.
    pub turn_lean_deg: f32,
    /// Maximum total lean angle in degrees.
    pub max_lean_deg: f32,
    /// Smoothing window in seconds for acceleration differentiation.
    pub smooth_s: f32,
    /// Subtract already-present spine lean so pre-leaned mocap is not double-leaned.
    pub avoid_double_lean: bool,
    /// Enforce anatomical joint limits.
    pub apply_limits: bool,
}

impl Default for ProceduralLeanConfig {
    fn default() -> Self {
        Self {
            accel_lean_deg: 18.0,
            turn_lean_deg: 22.0,
            max_lean_deg: 25.0,
            smooth_s: 0.12,
            avoid_double_lean: true,
            apply_limits: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProceduralLeanOutcome {
    pub layer_name: String,
    pub peak_pitch_deg: f64,
    pub peak_bank_deg: f64,
    pub changed_bones: Vec<String>,
    pub warnings: Vec<String>,
}

fn gaussian_smooth_vec3(src: &[Vec3], radius: usize) -> Vec<Vec3> {
    if radius == 0 || src.len() < 3 {
        return src.to_vec();
    }
    let sigma = (radius as f32 * 0.5).max(0.5);
    let mut out = Vec::with_capacity(src.len());
    for i in 0..src.len() {
        let mut acc = Vec3::ZERO;
        let mut wsum = 0.0_f32;
        let lo = i.saturating_sub(radius);
        let hi = (i + radius).min(src.len() - 1);
        for (j, &v) in src.iter().enumerate().take(hi + 1).skip(lo) {
            let d = (j as f32 - i as f32) / sigma;
            let w = (-0.5 * d * d).exp();
            acc += v * w;
            wsum += w;
        }
        out.push(if wsum > 1e-6 { acc / wsum } else { src[i] });
    }
    out
}

pub fn run_procedural_lean(
    skeleton: &Skeleton,
    stack: &LayerStack,
    cfg: &ProceduralLeanConfig,
) -> Result<(LayerStack, ProceduralLeanOutcome), String> {
    if skeleton.bones.is_empty() {
        return Err("스켈레톤이 비어 있습니다.".to_string());
    }
    if !cfg.accel_lean_deg.is_finite()
        || !cfg.turn_lean_deg.is_finite()
        || !cfg.max_lean_deg.is_finite()
        || !cfg.smooth_s.is_finite()
        || cfg.max_lean_deg < 0.0
        || cfg.max_lean_deg > 60.0
    {
        return Err("기울기 설정 값이 허용 범위(0~60°)를 벗어났습니다.".to_string());
    }
    let pelvis = find_pelvis_or_root_bone(skeleton)
        .ok_or_else(|| "골반/루트 본을 찾지 못했습니다.".to_string())?;
    let spine_chain = collect_bones_matching(skeleton, &["spine", "chest", "torso", "waist"]);
    let lean_bones: Vec<usize> = if spine_chain.is_empty() {
        vec![pelvis]
    } else {
        spine_chain
    };

    let eval_clean = stack_for_op_input(stack, QualityOp::Leaning);

    let times = frame_times(&eval_clean);
    let n = times.len();
    let base_poses: Vec<Vec<Transform>> = times
        .iter()
        .map(|&t| eval_clean.evaluate_layers_only(skeleton, t))
        .collect();
    if n < 3 {
        return Ok((
            stack.clone(),
            ProceduralLeanOutcome {
                layer_name: LEAN_LAYER.to_string(),
                peak_pitch_deg: 0.0,
                peak_bank_deg: 0.0,
                changed_bones: Vec::new(),
                warnings: vec!["프레임이 3개 미만이어서 가속도 기울기를 계산할 수 없습니다.".to_string()],
            },
        ));
    }

    let fps = eval_clean.fps().max(1.0);
    let dt = 1.0 / fps;
    let mpu = physical_metres_per_unit(skeleton);
    let positions: Vec<Vec3> = base_poses
        .iter()
        .map(|p| {
            let wm = skeleton.compute_world_matrices(p);
            world_pos(&wm, pelvis) * mpu
        })
        .collect();

    let radius = ((cfg.smooth_s.clamp(0.0, 0.5) * fps).round() as usize).min(n / 2);
    let smooth_pos = gaussian_smooth_vec3(&positions, radius);

    let mut vel = vec![Vec3::ZERO; n];
    for i in 0..n {
        vel[i] = if i == 0 {
            (smooth_pos[1] - smooth_pos[0]) / dt
        } else if i == n - 1 {
            (smooth_pos[n - 1] - smooth_pos[n - 2]) / dt
        } else {
            (smooth_pos[i + 1] - smooth_pos[i - 1]) / (2.0 * dt)
        };
        vel[i].y = 0.0;
    }
    let smooth_vel = gaussian_smooth_vec3(&vel, radius);

    let mut accel = vec![Vec3::ZERO; n];
    for i in 0..n {
        accel[i] = if i == 0 {
            (smooth_vel[1] - smooth_vel[0]) / dt
        } else if i == n - 1 {
            (smooth_vel[n - 1] - smooth_vel[n - 2]) / dt
        } else {
            (smooth_vel[i + 1] - smooth_vel[i - 1]) / (2.0 * dt)
        };
        accel[i].y = 0.0;
    }

    let rest_w = skeleton.compute_world_matrices(&skeleton.rest_pose());
    let head_or_top = *lean_bones.last().unwrap();
    let rest_up = (world_pos(&rest_w, head_or_top) - world_pos(&rest_w, pelvis))
        .normalize_or(Vec3::Y);

    let limiter = cfg.apply_limits.then(|| Limiter::new(skeleton));
    let mut out_poses = base_poses.clone();
    let mut peak_pitch = 0.0_f64;
    let mut peak_bank = 0.0_f64;

    for i in 0..n {
        let mut pose = base_poses[i].clone();
        let fwd = character_forward(skeleton, &pose).with_y(0.0).normalize_or(Vec3::Z);
        let right = Vec3::Y.cross(fwd).normalize_or(Vec3::X);

        let a_fwd = accel[i].dot(fwd) / 9.81;
        let a_right = accel[i].dot(right) / 9.81;

        let mut pitch_deg = (a_fwd * cfg.accel_lean_deg).clamp(-cfg.max_lean_deg, cfg.max_lean_deg);
        let mut bank_deg = (a_right * cfg.turn_lean_deg).clamp(-cfg.max_lean_deg, cfg.max_lean_deg);

        // Avoid double-leaning when the original clip already tilts the spine in the same direction.
        if cfg.avoid_double_lean && head_or_top != pelvis {
            let wm = skeleton.compute_world_matrices(&pose);
            let cur_up = (world_pos(&wm, head_or_top) - world_pos(&wm, pelvis)).normalize_or(rest_up);
            let existing_fwd_deg = cur_up.dot(fwd).clamp(-1.0, 1.0).asin().to_degrees();
            let existing_right_deg = cur_up.dot(right).clamp(-1.0, 1.0).asin().to_degrees();
            if pitch_deg.signum() == existing_fwd_deg.signum() {
                let rem = (pitch_deg.abs() - existing_fwd_deg.abs()).max(0.0);
                pitch_deg = rem * pitch_deg.signum();
            }
            if bank_deg.signum() == existing_right_deg.signum() {
                let rem = (bank_deg.abs() - existing_right_deg.abs()).max(0.0);
                bank_deg = rem * bank_deg.signum();
            }
        }

        peak_pitch = peak_pitch.max(pitch_deg.abs() as f64);
        peak_bank = peak_bank.max(bank_deg.abs() as f64);

        if pitch_deg.abs() < 0.05 && bank_deg.abs() < 0.05 {
            continue;
        }
        let per_pitch = pitch_deg.to_radians() / lean_bones.len() as f32;
        let per_bank = bank_deg.to_radians() / lean_bones.len() as f32;
        let delta_q =
            (Quat::from_axis_angle(right, per_pitch) * Quat::from_axis_angle(fwd, -per_bank)).normalize();
        for &b in &lean_bones {
            apply_world_delta_rot(skeleton, &mut pose, b, delta_q);
        }
        if let Some(lim) = &limiter {
            lim.clamp(skeleton, &base_poses[i], &mut pose, &lean_bones);
        }
        out_poses[i] = pose;
    }

    let mut result = stack.clone();
    let changed = write_quality_layer(
        skeleton,
        &mut result,
        QualityOp::Leaning,
        LayerMode::Override,
        &times,
        &base_poses,
        &out_poses,
        false,
        &[],
        serde_json::to_value(cfg).ok(),
    );
    super::replay_downstream_after_direct(skeleton, &mut result, QualityOp::Leaning, &[])?;
    let mut warnings = Vec::new();
    if peak_pitch < 0.1 && peak_bank < 0.1 {
        warnings.push("루트 가속·회전 변화가 작아 기울기가 적용되지 않았습니다(제자리 클립은 루트 이동이 있어야 자동 계산됩니다).".to_string());
    }
    let changed_bones = changed
        .into_iter()
        .filter_map(|b| skeleton.bones.get(b).map(|bone| bone.name.clone()))
        .collect();
    Ok((
        result,
        ProceduralLeanOutcome {
            layer_name: LEAN_LAYER.to_string(),
            peak_pitch_deg: (peak_pitch * 100.0).round() / 100.0,
            peak_bank_deg: (peak_bank * 100.0).round() / 100.0,
            changed_bones,
            warnings,
        },
    ))
}

// ---------------------------------------------------------------------------
// 3. Procedural Hit Reaction (T050 / T053)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HitReactionConfig {
    /// Body region ("chest", "head", "shoulder_l", "shoulder_r", "pelvis", "arm_l", "arm_r")
    /// or exact bone name.
    pub hit_region: String,
    /// Optional explicit bone index overriding `hit_region`.
    pub hit_bone: Option<usize>,
    /// World direction of incoming hit force (normalized automatically; e.g. [0, 0, -1] hits from front).
    pub direction_world: [f32; 3],
    /// Impact timestamp in seconds.
    pub hit_time_s: f64,
    /// Recoil strength (0.1..2.0; 1.0 = medium staggered hit).
    pub strength: f32,
    /// Peak recoil rise time (s, default 0.08s).
    pub rise_s: f64,
    /// Damped recovery time back to animated pose (s, default 0.38s).
    pub recovery_s: f64,
    /// Cascade propagation delay per bone down the torso/head chain (s, default 0.02s).
    pub cascade_delay_s: f64,
    /// Push pelvis slightly in hit direction to sell weight transfer.
    pub shift_pelvis: bool,
    /// Enforce anatomical joint limits.
    pub apply_limits: bool,
}

impl Default for HitReactionConfig {
    fn default() -> Self {
        Self {
            hit_region: "shoulder_r".to_string(),
            hit_bone: None,
            direction_world: [0.0, 0.0, -1.0],
            hit_time_s: 0.2,
            strength: 1.0,
            rise_s: 0.08,
            recovery_s: 0.38,
            cascade_delay_s: 0.02,
            shift_pelvis: true,
            apply_limits: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HitReactionOutcome {
    pub layer_name: String,
    pub hit_bone: String,
    pub hit_time_s: f64,
    pub recovery_end_s: f64,
    pub peak_recoil_deg: f64,
    pub changed_bones: Vec<String>,
    pub warnings: Vec<String>,
}

fn resolve_hit_bone(skeleton: &Skeleton, cfg: &HitReactionConfig) -> Result<usize, String> {
    if let Some(b) = cfg.hit_bone {
        if b < skeleton.bones.len() {
            return Ok(b);
        }
        return Err(format!("존재하지 않는 피격 본 인덱스입니다: {b}"));
    }
    let region = cfg.hit_region.trim().to_ascii_lowercase();
    if let Some(i) = skeleton
        .bones
        .iter()
        .position(|b| b.name.eq_ignore_ascii_case(&region))
    {
        return Ok(i);
    }
    let role_opt = match region.as_str() {
        "head" | "머리" => bone_for_role(skeleton, "Head"),
        "chest" | "torso" | "가슴" | "몸통" => bone_for_role(skeleton, "Chest").or_else(|| bone_for_role(skeleton, "Spine")),
        "shoulder_l" | "arm_l" | "왼어깨" => bone_for_role(skeleton, "UpperArm_L").or_else(|| bone_for_role(skeleton, "Shoulder_L")),
        "shoulder_r" | "arm_r" | "오른어깨" => bone_for_role(skeleton, "UpperArm_R").or_else(|| bone_for_role(skeleton, "Shoulder_R")),
        "pelvis" | "hips" | "골반" => find_pelvis_or_root_bone(skeleton),
        "leg_l" | "왼다리" => bone_for_role(skeleton, "Thigh_L"),
        "leg_r" | "오른다리" => bone_for_role(skeleton, "Thigh_R"),
        _ => skeleton
            .bones
            .iter()
            .position(|b| b.name.to_ascii_lowercase().contains(&region)),
    };
    role_opt
        .or_else(|| bone_for_role(skeleton, "Chest"))
        .or_else(|| bone_for_role(skeleton, "Spine"))
        .or_else(|| find_pelvis_or_root_bone(skeleton))
        .ok_or_else(|| format!("피격 부위 '{}'에 맞는 본을 찾지 못했습니다.", cfg.hit_region))
}

/// Critically-damped impulse envelope peaking cleanly at `rise_s` and returning to 0 by `rise_s + recovery_s`.
fn hit_envelope(u: f64, rise_s: f64, recovery_s: f64) -> f32 {
    if u <= 0.0 {
        return 0.0;
    }
    let total = rise_s + recovery_s;
    if u >= total {
        return 0.0;
    }
    if u < rise_s {
        // Fast attack curve (ease-out quadratic).
        let x = (u / rise_s).clamp(0.0, 1.0) as f32;
        1.0 - (1.0 - x) * (1.0 - x)
    } else {
        // Smooth damped return with exact zero value & zero slope at `total`.
        let x = ((u - rise_s) / recovery_s).clamp(0.0, 1.0) as f32;
        let inv = 1.0 - x;
        inv * inv * (1.0 + 2.0 * x)
    }
}

pub fn run_hit_reaction(
    skeleton: &Skeleton,
    stack: &LayerStack,
    cfg: &HitReactionConfig,
) -> Result<(LayerStack, HitReactionOutcome), String> {
    if skeleton.bones.is_empty() {
        return Err("스켈레톤이 비어 있습니다.".to_string());
    }
    if !cfg.hit_time_s.is_finite()
        || !cfg.strength.is_finite()
        || !cfg.rise_s.is_finite()
        || !cfg.recovery_s.is_finite()
        || cfg.direction_world.iter().any(|v| !v.is_finite())
    {
        return Err("피격 반응 파라미터에 유한하지 않은 값이 있습니다.".to_string());
    }
    if cfg.strength <= 0.0 || cfg.strength > 3.0 {
        return Err("strength는 0보다 크고 3.0 이하이어야 합니다.".to_string());
    }
    if cfg.rise_s <= 0.005 || cfg.recovery_s <= 0.02 {
        return Err("rise_s(>0.005s)와 recovery_s(>0.02s)를 올바르게 지정하세요.".to_string());
    }
    let dir = Vec3::from_array(cfg.direction_world).normalize_or_zero();
    if dir.length_squared() < 0.5 {
        return Err("direction_world 벡터의 길이가 0입니다.".to_string());
    }

    let hit_bone = resolve_hit_bone(skeleton, cfg)?;
    let pelvis = find_pelvis_or_root_bone(skeleton);

    let eval_clean = stack_for_op_input(stack, QualityOp::HitReaction);

    let times = frame_times(&eval_clean);
    let base_poses: Vec<Vec<Transform>> = times
        .iter()
        .map(|&t| eval_clean.evaluate_layers_only(skeleton, t))
        .collect();
    let hit_pose = eval_clean.evaluate_layers_only(skeleton, cfg.hit_time_s.clamp(0.0, eval_clean.duration()));
    let hit_w = skeleton.compute_world_matrices(&hit_pose);
    let hit_pos = world_pos(&hit_w, hit_bone);

    // Build affected chain: ancestors up to pelvis (propagating torque) plus direct head/neck reaction.
    let mut chain: Vec<(usize, f32, f64)> = Vec::new(); // (bone, weight, delay_s)
    let mut cur = Some(hit_bone);
    let mut step = 0usize;
    while let Some(b) = cur {
        let w = (1.0 / (1.0 + step as f32 * 0.45)).max(0.2);
        let delay = step as f64 * cfg.cascade_delay_s.max(0.0);
        chain.push((b, w, delay));
        if Some(b) == pelvis || step >= 4 {
            break;
        }
        cur = skeleton.bones[b].parent;
        step += 1;
    }
    // Add head follow-through if hit was below head.
    if let Some(head) = bone_for_role(skeleton, "Head") {
        if chain.iter().all(|&(b, ..)| b != head) {
            chain.push((head, 0.55, cfg.cascade_delay_s.max(0.0) * 1.5));
        }
    }

    let limiter = cfg.apply_limits.then(|| Limiter::new(skeleton));
    let mpu = physical_metres_per_unit(skeleton);
    let base_angle_rad = (28.0_f32 * cfg.strength).min(55.0).to_radians();
    let mut out_poses = base_poses.clone();
    let mut peak_recoil_deg = 0.0_f64;

    for (fi, &t) in times.iter().enumerate() {
        let u_root = t - cfg.hit_time_s;
        if u_root <= 0.0 || u_root >= cfg.rise_s + cfg.recovery_s + cfg.cascade_delay_s.max(0.0) * 5.0 {
            continue;
        }
        let mut pose = base_poses[fi].clone();
        let wm = skeleton.compute_world_matrices(&pose);
        let mut touched = Vec::new();

        for &(b, weight, delay) in &chain {
            let env = hit_envelope(u_root - delay, cfg.rise_s, cfg.recovery_s);
            if env <= 1e-5 {
                continue;
            }
            // Compute kinematic torque axis: lever_arm (joint -> hit_point) x impulse_dir.
            let joint_pos = world_pos(&wm, b);
            let lever = hit_pos - joint_pos;
            let axis = if lever.length() > 0.03 / mpu {
                lever.cross(dir).normalize_or_zero()
            } else {
                Vec3::Y.cross(dir).normalize_or_zero()
            };
            let axis = if axis.length_squared() < 0.25 {
                Vec3::Y.cross(dir).normalize_or(Vec3::X)
            } else {
                axis
            };
            let angle = base_angle_rad * weight * env;
            peak_recoil_deg = peak_recoil_deg.max(angle.to_degrees() as f64);
            apply_world_delta_rot(skeleton, &mut pose, b, Quat::from_axis_angle(axis, angle));
            touched.push(b);
        }

        if cfg.shift_pelvis {
            if let Some(hub) = pelvis {
                let env = hit_envelope(u_root, cfg.rise_s * 1.1, cfg.recovery_s);
                if env > 1e-5 {
                    let shift_world = dir.with_y(0.0).normalize_or_zero() * (0.08 * cfg.strength * env / mpu);
                    let p_mat = skeleton.bones[hub]
                        .parent
                        .map_or(Mat4::IDENTITY, |p| wm[p]);
                    pose[hub].translation += p_mat.inverse().transform_vector3(shift_world);
                    touched.push(hub);
                }
            }
        }

        if let Some(lim) = &limiter {
            lim.clamp(skeleton, &base_poses[fi], &mut pose, &touched);
        }
        out_poses[fi] = pose;
    }

    let mut result = stack.clone();
    let changed = write_quality_layer(
        skeleton,
        &mut result,
        QualityOp::HitReaction,
        LayerMode::Override,
        &times,
        &base_poses,
        &out_poses,
        cfg.shift_pelvis,
        &[],
        serde_json::to_value(cfg).ok(),
    );
    super::replay_downstream_after_direct(skeleton, &mut result, QualityOp::HitReaction, &[])?;
    let mut warnings = Vec::new();
    let rec_end = cfg.hit_time_s + cfg.rise_s + cfg.recovery_s;
    if rec_end > eval_clean.duration() {
        warnings.push(format!(
            "회복 종료 시각({rec_end:.2}s)이 클립 길이({:.2}s)를 넘어 끝에서 잘렸습니다.",
            eval_clean.duration()
        ));
    }

    let changed_bones = changed
        .into_iter()
        .filter_map(|b| skeleton.bones.get(b).map(|bone| bone.name.clone()))
        .collect();
    Ok((
        result,
        HitReactionOutcome {
            layer_name: HIT_REACTION_LAYER.to_string(),
            hit_bone: skeleton.bones[hit_bone].name.clone(),
            hit_time_s: cfg.hit_time_s,
            recovery_end_s: rec_end.min(eval_clean.duration()),
            peak_recoil_deg: (peak_recoil_deg * 100.0).round() / 100.0,
            changed_bones,
            warnings,
        },
    ))
}

// ---------------------------------------------------------------------------
// 4. Active Ragdoll / Physical Animation (T049)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ActiveRagdollConfig {
    /// Simulated bones; empty = upper body (spine + arms + head).
    pub bones: Vec<usize>,
    pub start_s: Option<f64>,
    pub end_s: Option<f64>,
    /// PD proportional muscle stiffness chasing target animated pose (5..300).
    pub stiffness: f32,
    /// PD derivative angular damping ratio (0.1..3.0; 1.0 = critically damped).
    pub damping_ratio: f32,
    /// Overall muscle strength blending active tracking vs limp physics (0..1).
    pub muscle_strength: f32,
    /// Gravity pull scale (0..2).
    pub gravity_scale: f32,
    /// Optional external world impulse velocity kick (m/s) applied at `impulse_time_s`.
    pub impulse_world: [f32; 3],
    pub impulse_time_s: Option<f64>,
    /// Smooth blend in/out at window edges (s).
    pub blend_s: f64,
    pub apply_limits: bool,
}

impl Default for ActiveRagdollConfig {
    fn default() -> Self {
        Self {
            bones: Vec::new(),
            start_s: None,
            end_s: None,
            stiffness: 65.0,
            damping_ratio: 0.85,
            muscle_strength: 0.75,
            gravity_scale: 0.35,
            impulse_world: [0.0, 0.0, 0.0],
            impulse_time_s: None,
            blend_s: 0.08,
            apply_limits: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActiveRagdollOutcome {
    pub layer_name: String,
    pub simulated_bones: usize,
    pub max_deviation_deg: f64,
    pub changed_bones: Vec<String>,
    pub warnings: Vec<String>,
}

/// PD-driven Active Ragdoll: integrates angular state `(q, omega)` per bone in local-delta
/// space toward the animated target pose under PD spring-damper torque + gravity + impulse.
pub fn run_active_ragdoll(
    skeleton: &Skeleton,
    stack: &LayerStack,
    cfg: &ActiveRagdollConfig,
) -> Result<(LayerStack, ActiveRagdollOutcome), String> {
    if skeleton.bones.is_empty() {
        return Err("스켈레톤이 비어 있습니다.".to_string());
    }
    if !cfg.stiffness.is_finite()
        || !cfg.damping_ratio.is_finite()
        || !cfg.muscle_strength.is_finite()
        || !cfg.gravity_scale.is_finite()
        || cfg.impulse_world.iter().any(|v| !v.is_finite())
    {
        return Err("액티브 래그돌 파라미터에 유한하지 않은 값이 있습니다.".to_string());
    }
    for &b in &cfg.bones {
        if b >= skeleton.bones.len() {
            return Err(format!("존재하지 않는 본 인덱스입니다: {b}"));
        }
    }
    let (t0, t1) = resolve_window(stack, cfg.start_s, cfg.end_s)?;

    let targets: Vec<usize> = if !cfg.bones.is_empty() {
        cfg.bones.iter().copied().collect::<BTreeSet<_>>().into_iter().collect()
    } else {
        let upper = collect_bones_matching(
            skeleton,
            &["spine", "chest", "neck", "head", "clavicle", "shoulder", "upperarm", "lowerarm", "arm", "hand"],
        );
        if !upper.is_empty() {
            upper
        } else {
            (0..skeleton.bones.len()).skip(1).collect()
        }
    };
    if targets.is_empty() {
        return Err("시뮬레이션할 본을 찾지 못했습니다.".to_string());
    }

    let eval_clean = stack_for_op_input(stack, QualityOp::ActiveRagdoll);

    let times = frame_times(&eval_clean);
    let base_poses: Vec<Vec<Transform>> = times
        .iter()
        .map(|&t| eval_clean.evaluate_layers_only(skeleton, t))
        .collect();
    let fps = eval_clean.fps().max(1.0) as f64;
    let dt_frame = (1.0 / fps) as f32;
    let substeps = 4usize;
    let h = dt_frame / substeps as f32;

    let k_eff = cfg.stiffness.clamp(2.0, 400.0) * cfg.muscle_strength.clamp(0.05, 1.0);
    let c_eff = 2.0 * cfg.damping_ratio.clamp(0.1, 3.0) * k_eff.sqrt();
    let imp_world = Vec3::from_array(cfg.impulse_world);
    let imp_t = cfg.impulse_time_s.unwrap_or(t0);
    let limiter = cfg.apply_limits.then(|| Limiter::new(skeleton));

    // Per-target rotational offset (rad vector) and angular velocity (rad/s) relative to target pose.
    let mut offset: Vec<Vec3> = vec![Vec3::ZERO; targets.len()];
    let mut omega: Vec<Vec3> = vec![Vec3::ZERO; targets.len()];
    let mut impulse_applied = false;
    let mut out_poses = base_poses.clone();
    let mut max_dev_rad = 0.0_f32;

    for (fi, &t) in times.iter().enumerate() {
        if t < t0 - 1e-6 || t > t1 + 1e-6 {
            continue;
        }
        let target_pose = &base_poses[fi];
        let prev_pose = if fi > 0 { &base_poses[fi - 1] } else { target_pose };
        let wm = skeleton.compute_world_matrices(target_pose);

        let trigger_imp = !impulse_applied && imp_world.length() > 1e-4 && t >= imp_t - 0.5 * (1.0 / fps);
        if trigger_imp {
            impulse_applied = true;
        }

        let mut pose = target_pose.clone();
        for (ti, &b) in targets.iter().enumerate() {
            // Inertial acceleration from target bone's own animation angular acceleration.
            let target_vel = quat_shortest_rotvec(prev_pose[b].rotation, target_pose[b].rotation) / dt_frame;
            let parent_rot = skeleton.bones[b]
                .parent
                .map_or(Quat::IDENTITY, |p| wm[p].to_scale_rotation_translation().1);
            let inv_p = parent_rot.conjugate();

            // Gravity torque approximates downward droop perpendicular to bone's local child axis.
            let child_dir_local = skeleton
                .bones
                .iter()
                .find(|c| c.parent == Some(b))
                .map(|c| c.rest_local.translation.normalize_or(Vec3::Y))
                .unwrap_or(Vec3::Y);
            let grav_local = inv_p * (Vec3::NEG_Y * 9.81 * cfg.gravity_scale.clamp(0.0, 2.5));
            let grav_torque = child_dir_local.cross(grav_local) * (1.0 - cfg.muscle_strength.clamp(0.0, 0.95));

            if trigger_imp {
                let imp_local = inv_p * imp_world;
                let imp_kick = child_dir_local.cross(imp_local) * 2.2;
                omega[ti] += imp_kick;
            }

            // Substepped semi-implicit Euler integration of damped spring around target animation.
            for _ in 0..substeps {
                let acc = -k_eff * offset[ti] - c_eff * omega[ti] + grav_torque - target_vel * 0.15;
                omega[ti] = (omega[ti] + acc * h).clamp_length_max(25.0);
                offset[ti] = (offset[ti] + omega[ti] * h).clamp_length_max(1.25);
            }

            // Smooth window edge blend.
            let mut w = 1.0_f32;
            if cfg.blend_s > 1e-5 {
                let d_in = (t - t0).max(0.0);
                let d_out = (t1 - t).max(0.0);
                if d_in < cfg.blend_s {
                    w = w.min(smoothstep((d_in / cfg.blend_s) as f32));
                }
                if d_out < cfg.blend_s {
                    w = w.min(smoothstep((d_out / cfg.blend_s) as f32));
                }
            }
            let applied = offset[ti] * w;
            let ang = applied.length();
            max_dev_rad = max_dev_rad.max(ang);
            if ang > 1e-5 {
                let dq = Quat::from_axis_angle(applied / ang, ang);
                pose[b].rotation = (pose[b].rotation * dq).normalize();
            }
        }

        if let Some(lim) = &limiter {
            lim.clamp(skeleton, target_pose, &mut pose, &targets);
        }
        out_poses[fi] = pose;
    }

    let mut result = stack.clone();
    let changed = write_quality_layer(
        skeleton,
        &mut result,
        QualityOp::ActiveRagdoll,
        LayerMode::Override,
        &times,
        &base_poses,
        &out_poses,
        false,
        &[],
        serde_json::to_value(cfg).ok(),
    );
    super::replay_downstream_after_direct(skeleton, &mut result, QualityOp::ActiveRagdoll, &[])?;
    let changed_bones = changed
        .into_iter()
        .filter_map(|b| skeleton.bones.get(b).map(|bone| bone.name.clone()))
        .collect();
    Ok((
        result,
        ActiveRagdollOutcome {
            layer_name: ACTIVE_RAGDOLL_LAYER.to_string(),
            simulated_bones: targets.len(),
            max_deviation_deg: (max_dev_rad.to_degrees() as f64 * 100.0).round() / 100.0,
            changed_bones,
            warnings: Vec::new(),
        },
    ))
}

// ---------------------------------------------------------------------------
// 5. Look At / Aim Offset (T074 / T055)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LookAtConfig {
    /// Optional 3D world point to look at (m). If None, uses Aim Offset (`aim_yaw_deg`, `aim_pitch_deg`).
    pub target_world: Option<[f32; 3]>,
    /// Aim offset yaw in degrees (-90..90; positive turns left/CCW around +Y).
    pub aim_yaw_deg: f32,
    /// Aim offset pitch in degrees (-60..60; positive looks up).
    pub aim_pitch_deg: f32,
    pub start_s: Option<f64>,
    pub end_s: Option<f64>,
    /// Smooth fade-in/out at window edges (s).
    pub blend_s: f64,
    /// Distribution weights across spine, neck, head, eyes.
    pub spine_weight: f32,
    pub neck_weight: f32,
    pub head_weight: f32,
    pub eye_weight: f32,
    /// Maximum yaw before smoothly tapering off (prevents rear-target 180° snaps).
    pub max_yaw_deg: f32,
    pub max_pitch_deg: f32,
    pub apply_limits: bool,
}

impl Default for LookAtConfig {
    fn default() -> Self {
        Self {
            target_world: None,
            aim_yaw_deg: 25.0,
            aim_pitch_deg: 0.0,
            start_s: None,
            end_s: None,
            blend_s: 0.12,
            spine_weight: 0.30,
            neck_weight: 0.25,
            head_weight: 0.45,
            eye_weight: 0.60,
            max_yaw_deg: 85.0,
            max_pitch_deg: 45.0,
            apply_limits: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LookAtOutcome {
    pub layer_name: String,
    pub mode: String,
    pub max_yaw_applied_deg: f64,
    pub max_pitch_applied_deg: f64,
    pub rear_tapered_frames: usize,
    pub changed_bones: Vec<String>,
    pub warnings: Vec<String>,
}

pub fn run_look_at(
    skeleton: &Skeleton,
    stack: &LayerStack,
    cfg: &LookAtConfig,
) -> Result<(LayerStack, LookAtOutcome), String> {
    if skeleton.bones.is_empty() {
        return Err("스켈레톤이 비어 있습니다.".to_string());
    }
    if !cfg.aim_yaw_deg.is_finite()
        || !cfg.aim_pitch_deg.is_finite()
        || !cfg.max_yaw_deg.is_finite()
        || !cfg.max_pitch_deg.is_finite()
        || cfg.target_world.is_some_and(|t| t.iter().any(|v| !v.is_finite()))
    {
        return Err("시선/조준 파라미터에 유한하지 않은 값이 있습니다.".to_string());
    }
    let (t0, t1) = resolve_window(stack, cfg.start_s, cfg.end_s)?;

    let spine = collect_bones_matching(skeleton, &["spine", "chest"]);
    let neck = collect_bones_matching(skeleton, &["neck"]);
    let head = collect_bones_matching(skeleton, &["head"]);
    let eyes = collect_bones_matching(skeleton, &["eye_l", "eye_r", "lefteye", "righteye", "eye."]);

    let Some(ref_head) = head
        .first()
        .or_else(|| neck.first())
        .or_else(|| spine.last())
        .copied()
    else {
        return Err("시선 기준 본(머리·목·척추)이 없어 시선/조준 보정을 적용할 수 없습니다.".to_string());
    };

    let eval_clean = stack_for_op_input(stack, QualityOp::LookAt);

    let times = frame_times(&eval_clean);
    let base_poses: Vec<Vec<Transform>> = times
        .iter()
        .map(|&t| eval_clean.evaluate_layers_only(skeleton, t))
        .collect();
    let mpu = physical_metres_per_unit(skeleton);
    let limiter = cfg.apply_limits.then(|| Limiter::new(skeleton));

    let mut out_poses = base_poses.clone();
    let mut max_yaw_applied = 0.0_f64;
    let mut max_pitch_applied = 0.0_f64;
    let mut rear_tapered_frames = 0usize;

    let max_yaw = cfg.max_yaw_deg.clamp(10.0, 130.0);
    let max_pitch = cfg.max_pitch_deg.clamp(5.0, 80.0);

    for (fi, &t) in times.iter().enumerate() {
        if t < t0 - 1e-6 || t > t1 + 1e-6 {
            continue;
        }
        let mut w = 1.0_f32;
        if cfg.blend_s > 1e-5 {
            let d_in = (t - t0).max(0.0);
            let d_out = (t1 - t).max(0.0);
            if d_in < cfg.blend_s {
                w = w.min(smoothstep((d_in / cfg.blend_s) as f32));
            }
            if d_out < cfg.blend_s {
                w = w.min(smoothstep((d_out / cfg.blend_s) as f32));
            }
        }
        if w <= 1e-5 {
            continue;
        }

        let mut pose = base_poses[fi].clone();
        let wm = skeleton.compute_world_matrices(&pose);
        let fwd = character_forward(skeleton, &pose).with_y(0.0).normalize_or(Vec3::Z);
        let right = Vec3::Y.cross(fwd).normalize_or(Vec3::X);

        let (raw_yaw_deg, raw_pitch_deg) = if let Some(target_m) = cfg.target_world {
            let target = Vec3::from_array(target_m) / mpu.max(1e-5);
            let origin = world_pos(&wm, ref_head);
            let to = (target - origin).normalize_or(fwd);
            let horiz = to.with_y(0.0);
            let hlen = horiz.length().max(1e-5);
            let yaw = horiz.dot(right).atan2(horiz.dot(fwd)).to_degrees();
            let pitch = to.y.atan2(hlen).to_degrees();
            (yaw, pitch)
        } else {
            (cfg.aim_yaw_deg, cfg.aim_pitch_deg)
        };

        // Smooth rear-target falloff past `max_yaw` so characters never violently snap 180°.
        let rear_factor = if raw_yaw_deg.abs() > max_yaw {
            rear_tapered_frames += 1;
            let excess = ((raw_yaw_deg.abs() - max_yaw) / (180.0 - max_yaw).max(15.0)).clamp(0.0, 1.0);
            1.0 - smoothstep(excess)
        } else {
            1.0
        };
        let eff_yaw = raw_yaw_deg.clamp(-max_yaw, max_yaw) * w * rear_factor;
        let eff_pitch = raw_pitch_deg.clamp(-max_pitch, max_pitch) * w * rear_factor;
        max_yaw_applied = max_yaw_applied.max(eff_yaw.abs() as f64);
        max_pitch_applied = max_pitch_applied.max(eff_pitch.abs() as f64);

        let body_sum = (if spine.is_empty() { 0.0 } else { cfg.spine_weight.max(0.0) }
            + if neck.is_empty() { 0.0 } else { cfg.neck_weight.max(0.0) }
            + if head.is_empty() { 0.0 } else { cfg.head_weight.max(0.0) })
        .max(1e-5);

        let mut touched = Vec::new();
        let mut distribute = |bones: &[usize], group_w: f32| {
            if bones.is_empty() || group_w <= 1e-5 {
                return;
            }
            let frac = (group_w / body_sum) / bones.len() as f32;
            let dq = (Quat::from_rotation_y(eff_yaw.to_radians() * frac)
                * Quat::from_axis_angle(right, -eff_pitch.to_radians() * frac))
            .normalize();
            for &b in bones {
                apply_world_delta_rot(skeleton, &mut pose, b, dq);
                touched.push(b);
            }
        };
        distribute(&spine, cfg.spine_weight.max(0.0));
        distribute(&neck, cfg.neck_weight.max(0.0));
        distribute(&head, cfg.head_weight.max(0.0));

        // Eyes absorb additional fine gaze rotation cleanly without exceeding eye limit.
        if !eyes.is_empty() && cfg.eye_weight > 1e-4 {
            let ey = (eff_yaw * cfg.eye_weight).clamp(-25.0, 25.0).to_radians();
            let ep = (eff_pitch * cfg.eye_weight).clamp(-18.0, 18.0).to_radians();
            let dq = (Quat::from_rotation_y(ey) * Quat::from_axis_angle(right, -ep)).normalize();
            for &eb in &eyes {
                apply_world_delta_rot(skeleton, &mut pose, eb, dq);
                touched.push(eb);
            }
        }

        if let Some(lim) = &limiter {
            lim.clamp(skeleton, &base_poses[fi], &mut pose, &touched);
        }
        out_poses[fi] = pose;
    }

    let mut result = stack.clone();
    let changed = write_quality_layer(
        skeleton,
        &mut result,
        QualityOp::LookAt,
        LayerMode::Override,
        &times,
        &base_poses,
        &out_poses,
        false,
        &[],
        serde_json::to_value(cfg).ok(),
    );
    super::replay_downstream_after_direct(skeleton, &mut result, QualityOp::LookAt, &[])?;
    let mut warnings = Vec::new();
    if rear_tapered_frames > 0 {
        warnings.push(format!(
            "목표가 시야각(±{max_yaw:.0}°) 뒤편에 있어 {rear_tapered_frames}프레임에서 시선을 자연스럽게 줄였습니다."
        ));
    }
    let changed_bones = changed
        .into_iter()
        .filter_map(|b| skeleton.bones.get(b).map(|bone| bone.name.clone()))
        .collect();
    Ok((
        result,
        LookAtOutcome {
            layer_name: LOOK_AT_LAYER.to_string(),
            mode: if cfg.target_world.is_some() {
                "look_at".to_string()
            } else {
                "aim_offset".to_string()
            },
            max_yaw_applied_deg: (max_yaw_applied * 100.0).round() / 100.0,
            max_pitch_applied_deg: (max_pitch_applied * 100.0).round() / 100.0,
            rear_tapered_frames,
            changed_bones,
            warnings,
        },
    ))
}

// ---------------------------------------------------------------------------
// 6. One-Euro Speed-Adaptive Motion Filter (T017)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MotionFilterConfig {
    /// Minimum low-speed cutoff frequency (Hz). Lower = stronger jitter removal on still poses.
    pub min_cutoff_hz: f32,
    /// Speed coefficient (`beta`). Higher = preserves fast strikes/swings with near-zero lag.
    pub beta: f32,
    /// Derivative low-pass cutoff (Hz, default 1.0).
    pub d_cutoff_hz: f32,
    /// Optional target bones; empty filters all animated bones.
    pub bones: Vec<usize>,
    pub start_s: Option<f64>,
    pub end_s: Option<f64>,
    /// Also filter root/pelvis rotation (default false to protect root orientation).
    pub filter_root: bool,
    /// Also filter root/pelvis translation.
    pub filter_root_translation: bool,
    /// Zero-phase bidirectional pass (forward + backward average) to eliminate phase lag.
    pub zero_phase: bool,
    /// Enforce anatomical/individual joint limits against newly created exceedance.
    pub apply_limits: bool,
}

impl Default for MotionFilterConfig {
    fn default() -> Self {
        Self {
            min_cutoff_hz: 2.5,
            beta: 0.35,
            d_cutoff_hz: 1.0,
            bones: Vec::new(),
            start_s: None,
            end_s: None,
            filter_root: false,
            filter_root_translation: false,
            zero_phase: true,
            apply_limits: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MotionFilterOutcome {
    pub layer_name: String,
    pub jitter_before_deg_s2: f64,
    pub jitter_after_deg_s2: f64,
    pub peak_speed_retention_pct: f64,
    pub changed_bones: Vec<String>,
    pub warnings: Vec<String>,
}

fn one_euro_alpha(cutoff_hz: f32, dt: f32) -> f32 {
    let tau = 1.0 / (TAU * cutoff_hz.max(1e-3));
    (1.0 / (1.0 + tau / dt.max(1e-5))).clamp(0.0, 1.0)
}

fn one_euro_quat_pass(seq: &[Quat], dt: f32, min_cutoff: f32, beta: f32, d_cutoff: f32) -> Vec<Quat> {
    if seq.len() < 2 {
        return seq.to_vec();
    }
    let mut out = Vec::with_capacity(seq.len());
    let mut prev_q = seq[0].normalize();
    let mut ed_speed = 0.0_f32;
    let d_alpha = one_euro_alpha(d_cutoff, dt);
    out.push(prev_q);
    for &raw in &seq[1..] {
        let mut q = raw.normalize();
        if prev_q.dot(q) < 0.0 {
            q = -q;
        }
        let speed = quat_shortest_rotvec(prev_q, q).length() / dt.max(1e-5);
        ed_speed = ed_speed + d_alpha * (speed - ed_speed);
        let cutoff = min_cutoff + beta * ed_speed.abs();
        let a = one_euro_alpha(cutoff, dt);
        prev_q = prev_q.slerp(q, a).normalize();
        out.push(prev_q);
    }
    out
}

fn one_euro_vec3_pass(seq: &[Vec3], dt: f32, min_cutoff: f32, beta: f32, d_cutoff: f32) -> Vec<Vec3> {
    if seq.len() < 2 {
        return seq.to_vec();
    }
    let mut out = Vec::with_capacity(seq.len());
    let mut prev = seq[0];
    let mut ed_speed = 0.0_f32;
    let d_alpha = one_euro_alpha(d_cutoff, dt);
    out.push(prev);
    for &raw in &seq[1..] {
        let speed = (raw - prev).length() / dt.max(1e-5);
        ed_speed = ed_speed + d_alpha * (speed - ed_speed);
        let cutoff = min_cutoff + beta * ed_speed.abs();
        let a = one_euro_alpha(cutoff, dt);
        prev = prev.lerp(raw, a);
        out.push(prev);
    }
    out
}

fn measure_jitter_and_peak(poses: &[Vec<Transform>], bones: &[usize], dt: f32) -> (f64, f64) {
    if poses.len() < 3 || bones.is_empty() {
        return (0.0, 0.0);
    }
    let mut jerk_sum = 0.0_f64;
    let mut count = 0usize;
    let mut peak_vel = 0.0_f64;
    for &b in bones {
        for i in 1..poses.len() - 1 {
            let w0 = quat_shortest_rotvec(poses[i - 1][b].rotation, poses[i][b].rotation) / dt;
            let w1 = quat_shortest_rotvec(poses[i][b].rotation, poses[i + 1][b].rotation) / dt;
            peak_vel = peak_vel.max(w0.length().to_degrees() as f64).max(w1.length().to_degrees() as f64);
            jerk_sum += (w1 - w0).length().to_degrees() as f64 / dt as f64;
            count += 1;
        }
    }
    let mean_acc = if count > 0 { jerk_sum / count as f64 } else { 0.0 };
    (mean_acc, peak_vel)
}

pub fn run_motion_filter(
    skeleton: &Skeleton,
    stack: &LayerStack,
    cfg: &MotionFilterConfig,
) -> Result<(LayerStack, MotionFilterOutcome), String> {
    if skeleton.bones.is_empty() {
        return Err("스켈레톤이 비어 있습니다.".to_string());
    }
    if !cfg.min_cutoff_hz.is_finite()
        || !cfg.beta.is_finite()
        || !cfg.d_cutoff_hz.is_finite()
        || cfg.min_cutoff_hz <= 0.05
        || cfg.beta < 0.0
        || cfg.d_cutoff_hz <= 0.05
    {
        return Err("One-Euro 필터 파라미터(min_cutoff_hz>0.05, beta>=0, d_cutoff_hz>0.05)를 확인하세요.".to_string());
    }
    for &b in &cfg.bones {
        if b >= skeleton.bones.len() {
            return Err(format!("존재하지 않는 본 인덱스입니다: {b}"));
        }
    }
    let (t0, t1) = resolve_window(stack, cfg.start_s, cfg.end_s)?;

    let eval_clean = stack_for_op_input(stack, QualityOp::MotionFilter);

    let times = frame_times(&eval_clean);
    let dt = (1.0 / eval_clean.fps().max(1.0)) as f32;
    let base_poses: Vec<Vec<Transform>> = times
        .iter()
        .map(|&t| eval_clean.evaluate_layers_only(skeleton, t))
        .collect();
    let root_or_pelvis = find_pelvis_or_root_bone(skeleton);
    let mut warnings = Vec::new();
    let targets: Vec<usize> = if !cfg.bones.is_empty() {
        let mut out = BTreeSet::new();
        let mut skipped_root = false;
        for &b in &cfg.bones {
            if !cfg.filter_root && !cfg.filter_root_translation && is_root_or_pelvis(skeleton, b, root_or_pelvis) {
                skipped_root = true;
                continue;
            }
            out.insert(b);
        }
        if skipped_root {
            warnings.push("filter_root=false 설정에 따라 루트/골반 본 회전을 필터 대상에서 제외했습니다.".to_string());
        }
        out.into_iter().collect()
    } else {
        (0..skeleton.bones.len())
            .filter(|&b| cfg.filter_root || cfg.filter_root_translation || !is_root_or_pelvis(skeleton, b, root_or_pelvis))
            .collect()
    };

    let idx_start = times.partition_point(|&t| t < t0 - 1e-6);
    let idx_end = times.partition_point(|&t| t <= t1 + 1e-6);
    if idx_end <= idx_start + 2 || targets.is_empty() {
        warnings.push("필터링할 대상 프레임 또는 본이 부족해 변경하지 않았습니다.".to_string());
        return Ok((
            stack.clone(),
            MotionFilterOutcome {
                layer_name: MOTION_FILTER_LAYER.to_string(),
                jitter_before_deg_s2: 0.0,
                jitter_after_deg_s2: 0.0,
                peak_speed_retention_pct: 100.0,
                changed_bones: Vec::new(),
                warnings,
            },
        ));
    }

    let rot_targets: Vec<usize> = targets
        .iter()
        .copied()
        .filter(|&b| cfg.filter_root || !is_root_or_pelvis(skeleton, b, root_or_pelvis))
        .collect();
    let (jitter_before, peak_before) =
        measure_jitter_and_peak(&base_poses[idx_start..idx_end], &rot_targets, dt);

    let mut out_poses = base_poses.clone();

    for &b in &targets {
        if cfg.filter_root || !is_root_or_pelvis(skeleton, b, root_or_pelvis) {
            let q_seq: Vec<Quat> = (idx_start..idx_end)
                .map(|i| base_poses[i][b].rotation.normalize())
                .collect();
            let fwd = one_euro_quat_pass(&q_seq, dt, cfg.min_cutoff_hz, cfg.beta, cfg.d_cutoff_hz);
            let filtered_q: Vec<Quat> = if cfg.zero_phase {
                let rev_in: Vec<Quat> = q_seq.iter().copied().rev().collect();
                let mut bwd = one_euro_quat_pass(&rev_in, dt, cfg.min_cutoff_hz, cfg.beta, cfg.d_cutoff_hz);
                bwd.reverse();
                fwd.into_iter()
                    .zip(bwd)
                    .map(|(a, mut c)| {
                        if a.dot(c) < 0.0 {
                            c = -c;
                        }
                        a.slerp(c, 0.5).normalize()
                    })
                    .collect()
            } else {
                fwd
            };
            for (k, q) in filtered_q.into_iter().enumerate() {
                out_poses[idx_start + k][b].rotation = q;
            }
        }

        if cfg.filter_root_translation && is_root_or_pelvis(skeleton, b, root_or_pelvis) {
            let p_seq: Vec<Vec3> = (idx_start..idx_end)
                .map(|i| base_poses[i][b].translation)
                .collect();
            let fwd_p = one_euro_vec3_pass(&p_seq, dt, cfg.min_cutoff_hz, cfg.beta, cfg.d_cutoff_hz);
            let filtered_p: Vec<Vec3> = if cfg.zero_phase {
                let rev_in: Vec<Vec3> = p_seq.iter().copied().rev().collect();
                let mut bwd_p = one_euro_vec3_pass(&rev_in, dt, cfg.min_cutoff_hz, cfg.beta, cfg.d_cutoff_hz);
                bwd_p.reverse();
                fwd_p.into_iter().zip(bwd_p).map(|(a, c)| a.lerp(c, 0.5)).collect()
            } else {
                fwd_p
            };
            for (k, p) in filtered_p.into_iter().enumerate() {
                out_poses[idx_start + k][b].translation = p;
            }
        }
    }

    if cfg.apply_limits && !rot_targets.is_empty() {
        let limiter = Limiter::new(skeleton);
        for i in idx_start..idx_end {
            // Preserve pre-existing imported limit violations, while clamping any NEW exceedance
            // introduced by smoothing onto originally valid frames.
            let mut base_clamped = base_poses[i].clone();
            limiter.clamp(skeleton, &base_poses[i], &mut base_clamped, &rot_targets);
            let mut filt_clamped = out_poses[i].clone();
            limiter.clamp(skeleton, &base_poses[i], &mut filt_clamped, &rot_targets);
            for &b in &rot_targets {
                let base_excess =
                    super::metrics::quat_angle_deg(base_poses[i][b].rotation, base_clamped[b].rotation);
                let filt_excess =
                    super::metrics::quat_angle_deg(out_poses[i][b].rotation, filt_clamped[b].rotation);
                if base_excess <= 0.05 {
                    out_poses[i][b].rotation = filt_clamped[b].rotation;
                } else if filt_excess > base_excess + 1e-4 {
                    let frac = (base_excess / filt_excess).clamp(0.0, 1.0) as f32;
                    out_poses[i][b].rotation = filt_clamped[b]
                        .rotation
                        .slerp(out_poses[i][b].rotation, frac)
                        .normalize();
                }
            }
        }
    }

    let (jitter_after, peak_after) =
        measure_jitter_and_peak(&out_poses[idx_start..idx_end], &rot_targets, dt);
    let peak_ret = if peak_before > 1e-3 {
        (peak_after / peak_before) * 100.0
    } else {
        100.0
    };

    let mut result = stack.clone();
    let changed = write_quality_layer(
        skeleton,
        &mut result,
        QualityOp::MotionFilter,
        LayerMode::Override,
        &times,
        &base_poses,
        &out_poses,
        cfg.filter_root_translation,
        &[],
        serde_json::to_value(cfg).ok(),
    );
    super::replay_downstream_after_direct(skeleton, &mut result, QualityOp::MotionFilter, &[])?;
    let changed_bones = changed
        .into_iter()
        .filter_map(|b| skeleton.bones.get(b).map(|bone| bone.name.clone()))
        .collect();
    Ok((
        result,
        MotionFilterOutcome {
            layer_name: MOTION_FILTER_LAYER.to_string(),
            jitter_before_deg_s2: (jitter_before * 10.0).round() / 10.0,
            jitter_after_deg_s2: (jitter_after * 10.0).round() / 10.0,
            peak_speed_retention_pct: (peak_ret * 10.0).round() / 10.0,
            changed_bones,
            warnings,
        },
    ))
}

// ---------------------------------------------------------------------------
// 7. Support Polygon CoM Balance (T043 / T052)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BalanceConfig {
    /// Correction strength pulling CoM toward planted-feet support polygon (0..1).
    pub strength: f32,
    pub floor_y: f32,
    /// Optional held weapon mass (kg) shifting effective CoM.
    pub weapon_mass_kg: f32,
    /// Keep planted feet locked with 2-bone IK after shifting pelvis.
    pub lock_feet: bool,
    /// Maximum horizontal pelvis shift per frame (m).
    pub max_shift_m: f32,
    pub apply_limits: bool,
}

impl Default for BalanceConfig {
    fn default() -> Self {
        Self {
            strength: 0.65,
            floor_y: 0.0,
            weapon_mass_kg: 0.0,
            lock_feet: true,
            max_shift_m: 0.18,
            apply_limits: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BalanceOutcome {
    pub layer_name: String,
    pub before: MetricRecord,
    pub after: MetricRecord,
    pub corrected_frames: usize,
    pub changed_bones: Vec<String>,
    pub warnings: Vec<String>,
}

pub fn run_balance(
    skeleton: &Skeleton,
    stack: &LayerStack,
    cfg: &BalanceConfig,
) -> Result<(LayerStack, BalanceOutcome), String> {
    if skeleton.bones.is_empty() {
        return Err("스켈레톤이 비어 있습니다.".to_string());
    }
    if !cfg.strength.is_finite()
        || !cfg.floor_y.is_finite()
        || !cfg.weapon_mass_kg.is_finite()
        || !cfg.max_shift_m.is_finite()
        || cfg.strength < 0.0
        || cfg.strength > 1.0
        || cfg.max_shift_m <= 0.0
    {
        return Err("균형 보정 파라미터가 허용 범위를 벗어났습니다.".to_string());
    }
    let pelvis = find_pelvis_or_root_bone(skeleton)
        .ok_or_else(|| "골반/루트 본을 찾지 못했습니다.".to_string())?;
    let body = read_body(skeleton);
    let legs: Vec<_> = body.feet().cloned().collect();
    if legs.is_empty() {
        return Err("발 본이 없어 지지 다각형 균형 보정을 계산할 수 없습니다.".to_string());
    }

    let eval_clean = stack_for_op_input(stack, QualityOp::Balance);

    let before = measure_balance_excursion(
        skeleton,
        &eval_clean,
        cfg.floor_y,
        cfg.weapon_mass_kg,
        "balance",
        "before",
    );

    let times = frame_times(&eval_clean);
    let base_poses: Vec<Vec<Transform>> = times
        .iter()
        .map(|&t| eval_clean.evaluate_layers_only(skeleton, t))
        .collect();
    let rest_w = skeleton.compute_world_matrices(&skeleton.rest_pose());
    let rest_foot_y = legs
        .iter()
        .map(|l| rest_w[l.end()].w_axis.y)
        .fold(f32::INFINITY, f32::min);
    let ground_thresh = (rest_foot_y - cfg.floor_y).clamp(0.02, 0.35) + 0.07;
    let mpu = physical_metres_per_unit(skeleton);
    let foot_radius = (0.08 / mpu).clamp(0.02, 15.0);
    let max_shift_u = cfg.max_shift_m / mpu.max(1e-5);
    let hand_r = bone_for_role(skeleton, "Hand_R");
    let limiter = cfg.apply_limits.then(|| Limiter::new(skeleton));

    let mut out_poses = base_poses.clone();
    let mut corrected_frames = 0usize;

    for (fi, base) in base_poses.iter().enumerate() {
        let base_w = skeleton.compute_world_matrices(base);
        let planted: Vec<(usize, Vec3)> = legs
            .iter()
            .filter_map(|l| {
                let p = world_pos(&base_w, l.end());
                (p.y - cfg.floor_y <= ground_thresh).then_some((l.end(), p))
            })
            .collect();
        if planted.is_empty() {
            continue; // airborne frame: do not disturb ballistic trajectory
        }
        let planted_xz: Vec<Vec2> = planted.iter().map(|(_, p)| Vec2::new(p.x, p.z)).collect();
        let mut com = compute_com_and_support(skeleton, &base_w).com_world;
        if cfg.weapon_mass_kg > 0.05 {
            if let Some(hr) = hand_r {
                let wp = base_w[hr].transform_point3(Vec3::Y * 0.45);
                com = (com * 70.0 + wp * cfg.weapon_mass_kg) / (70.0 + cfg.weapon_mass_kg);
            }
        }
        let com_xz = Vec2::new(com.x, com.z);
        let exc = support_polygon_excursion(com_xz, &planted_xz, foot_radius);
        if exc <= 1e-4 {
            continue;
        }
        let support_center = planted_xz.iter().copied().sum::<Vec2>() / planted_xz.len() as f32;
        let to_center = (support_center - com_xz).normalize_or_zero();
        let shift_len = (exc * cfg.strength).min(max_shift_u);
        let shift_world = Vec3::new(to_center.x * shift_len, 0.0, to_center.y * shift_len);

        let mut pose = base.clone();
        let p_mat = skeleton.bones[pelvis]
            .parent
            .map_or(Mat4::IDENTITY, |p| base_w[p]);
        pose[pelvis].translation += p_mat.inverse().transform_vector3(shift_world);

        if cfg.lock_feet {
            let cur_w = skeleton.compute_world_matrices(&pose);
            for leg in &legs {
                let foot_b = leg.end();
                if let Some((_, orig_pos)) = planted.iter().find(|(b, _)| *b == foot_b) {
                    let hip = world_pos(&cur_w, leg.joints[0]);
                    let knee = world_pos(&cur_w, leg.joints[1]);
                    let reach = knee_reach(hip.distance(knee), knee.distance(world_pos(&cur_w, foot_b)));
                    let safe = hip + (*orig_pos - hip).clamp_length_max(reach);
                    pose = solve_limb_with_limits(
                        skeleton,
                        &pose,
                        &leg.joints,
                        safe,
                        None,
                        None,
                        limiter.as_ref(),
                    );
                    let orig_rot = base_w[foot_b].to_scale_rotation_translation().1;
                    set_world_rotation(skeleton, &mut pose, foot_b, orig_rot);
                }
            }
        }
        if let Some(lim) = &limiter {
            let all: Vec<usize> = (0..skeleton.bones.len()).collect();
            lim.clamp(skeleton, base, &mut pose, &all);
        }
        out_poses[fi] = pose;
        corrected_frames += 1;
    }

    let mut result = stack.clone();
    let changed = write_quality_layer(
        skeleton,
        &mut result,
        QualityOp::Balance,
        LayerMode::Override,
        &times,
        &base_poses,
        &out_poses,
        true,
        &[],
        serde_json::to_value(cfg).ok(),
    );
    super::replay_downstream_after_direct(skeleton, &mut result, QualityOp::Balance, &[])?;
    let mut after_eval = eval_clean.clone();
    write_quality_layer(
        skeleton,
        &mut after_eval,
        QualityOp::Balance,
        LayerMode::Override,
        &times,
        &base_poses,
        &out_poses,
        true,
        &[],
        None,
    );
    let after = measure_balance_excursion(
        skeleton,
        &after_eval,
        cfg.floor_y,
        cfg.weapon_mass_kg,
        "balance",
        "after",
    );
    let changed_bones = changed
        .into_iter()
        .filter_map(|b| skeleton.bones.get(b).map(|bone| bone.name.clone()))
        .collect();
    Ok((
        result,
        BalanceOutcome {
            layer_name: BALANCE_LAYER.to_string(),
            before,
            after,
            corrected_frames,
            changed_bones,
            warnings: Vec::new(),
        },
    ))
}

// ---------------------------------------------------------------------------
// 8. Independent Procedural Breathing & Idle Sway (T073)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BreathingConfig {
    /// Breaths per minute (default 15.0 = 4.0s per cycle; quantized to integer cycles when looping).
    pub breaths_per_min: f32,
    /// Chest expansion pitch amplitude in degrees (0.5..10.0, default 2.8°).
    pub chest_deg: f32,
    /// Shoulder/clavicle rise amplitude in degrees (0..8.0, default 1.8°).
    pub shoulder_deg: f32,
    /// Subtle pelvis weight sway in metres (0..0.05, default 0.008m).
    pub sway_m: f32,
    /// Starting phase offset in radians (0..TAU) to differentiate multiple characters.
    pub phase_offset: f32,
    /// Quantize cycle count to integer cycles so start and end poses match seamlessly.
    pub seamless_loop: bool,
    /// Pin feet via IK during pelvis sway.
    pub lock_feet: bool,
    /// Pin hands via IK so two-handed grip or resting hands do not drift.
    pub lock_hands: bool,
    pub apply_limits: bool,
}

impl Default for BreathingConfig {
    fn default() -> Self {
        Self {
            breaths_per_min: 15.0,
            chest_deg: 2.8,
            shoulder_deg: 1.8,
            sway_m: 0.008,
            phase_offset: 0.0,
            seamless_loop: true,
            lock_feet: true,
            lock_hands: false,
            apply_limits: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BreathingOutcome {
    pub layer_name: String,
    pub effective_cycles: f64,
    pub loop_seam_deg: f64,
    pub changed_bones: Vec<String>,
    pub warnings: Vec<String>,
}

pub fn run_breathing(
    skeleton: &Skeleton,
    stack: &LayerStack,
    cfg: &BreathingConfig,
) -> Result<(LayerStack, BreathingOutcome), String> {
    if skeleton.bones.is_empty() {
        return Err("스켈레톤이 비어 있습니다.".to_string());
    }
    if !cfg.breaths_per_min.is_finite()
        || !cfg.chest_deg.is_finite()
        || !cfg.shoulder_deg.is_finite()
        || !cfg.sway_m.is_finite()
        || !cfg.phase_offset.is_finite()
        || cfg.breaths_per_min <= 1.0
        || cfg.breaths_per_min > 120.0
    {
        return Err("호흡 파라미터(breaths_per_min 1~120)가 올바르지 않습니다.".to_string());
    }

    let spine = collect_bones_matching(skeleton, &["spine", "chest", "torso"]);
    let clavicles = collect_bones_matching(skeleton, &["clavicle", "shoulder"]);
    let pelvis = find_pelvis_or_root_bone(skeleton);
    if spine.is_empty() && clavicles.is_empty() && pelvis.is_none() {
        return Err("호흡을 적용할 척추·어깨·골반 본을 찾지 못했습니다.".to_string());
    }

    let eval_clean = stack_for_op_input(stack, QualityOp::Breathing);

    let dur = eval_clean.duration().max(1e-3);
    let times = frame_times(&eval_clean);
    let base_poses: Vec<Vec<Transform>> = times
        .iter()
        .map(|&t| eval_clean.evaluate_layers_only(skeleton, t))
        .collect();
    let raw_cycles = (dur as f32) * (cfg.breaths_per_min / 60.0);
    let cycles = if cfg.seamless_loop {
        raw_cycles.round().max(1.0)
    } else {
        raw_cycles
    };
    let sway_cycles = if cfg.seamless_loop {
        (cycles * 0.5).round().max(1.0)
    } else {
        cycles * 0.5
    };

    let body = read_body(skeleton);
    let legs: Vec<_> = body.feet().cloned().collect();
    let arms: Vec<_> = body.limbs.iter().filter(|l| !l.stands).cloned().collect();
    let mpu = physical_metres_per_unit(skeleton);
    let limiter = cfg.apply_limits.then(|| Limiter::new(skeleton));
    let mut out_poses = base_poses.clone();

    for (fi, &t) in times.iter().enumerate() {
        let frac = (t / dur) as f32;
        let phase = TAU * cycles * frac + cfg.phase_offset;
        // Asymmetric human breath wave: inhale slightly brisker than exhale.
        let breath = (phase.sin() + 0.22 * (2.0 * phase - 0.5).sin()) / 1.15;
        let shoulder_breath = ((phase - 0.35).sin() + 0.18 * (2.0 * (phase - 0.35)).sin()) / 1.1;
        let sway = (TAU * sway_cycles * frac + cfg.phase_offset * 0.7).sin();

        let mut pose = base_poses[fi].clone();
        let base_w = skeleton.compute_world_matrices(&pose);
        let fwd = character_forward(skeleton, &pose).with_y(0.0).normalize_or(Vec3::Z);
        let right = Vec3::Y.cross(fwd).normalize_or(Vec3::X);

        let mut touched = Vec::new();
        if let Some(hub) = pelvis {
            if cfg.sway_m.abs() > 1e-5 {
                let shift = right * (cfg.sway_m * sway / mpu.max(1e-5))
                    + Vec3::Y * (cfg.sway_m * 0.25 * breath / mpu.max(1e-5));
                let p_mat = skeleton.bones[hub]
                    .parent
                    .map_or(Mat4::IDENTITY, |p| base_w[p]);
                pose[hub].translation += p_mat.inverse().transform_vector3(shift);
                touched.push(hub);
            }
        }

        if !spine.is_empty() && cfg.chest_deg.abs() > 1e-4 {
            let per = (cfg.chest_deg * breath).to_radians() / spine.len() as f32;
            let dq = Quat::from_axis_angle(right, -per);
            for &sb in &spine {
                apply_world_delta_rot(skeleton, &mut pose, sb, dq);
                touched.push(sb);
            }
        }

        if !clavicles.is_empty() && cfg.shoulder_deg.abs() > 1e-4 {
            let amp = (cfg.shoulder_deg * shoulder_breath).to_radians();
            for &cb in &clavicles {
                let n = skeleton.bones[cb].name.to_ascii_lowercase();
                let side_sign = if n.contains("_l") || n.contains("left") || n.ends_with(".l") {
                    -1.0
                } else {
                    1.0
                };
                let dq = Quat::from_axis_angle(fwd, side_sign * amp);
                apply_world_delta_rot(skeleton, &mut pose, cb, dq);
                touched.push(cb);
            }
        }

        if cfg.lock_feet && !legs.is_empty() {
            let cur_w = skeleton.compute_world_matrices(&pose);
            for leg in &legs {
                let fb = leg.end();
                let target = world_pos(&base_w, fb);
                let hip = world_pos(&cur_w, leg.joints[0]);
                let knee = world_pos(&cur_w, leg.joints[1]);
                let reach = knee_reach(hip.distance(knee), knee.distance(world_pos(&cur_w, fb)));
                let safe = hip + (target - hip).clamp_length_max(reach);
                pose = solve_limb_with_limits(
                    skeleton,
                    &pose,
                    &leg.joints,
                    safe,
                    None,
                    None,
                    limiter.as_ref(),
                );
                let orig_rot = base_w[fb].to_scale_rotation_translation().1;
                set_world_rotation(skeleton, &mut pose, fb, orig_rot);
                touched.extend(&leg.joints);
            }
        }

        if cfg.lock_hands && !arms.is_empty() {
            let cur_w = skeleton.compute_world_matrices(&pose);
            for arm in &arms {
                let hb = arm.end();
                let target = world_pos(&base_w, hb);
                let sh = world_pos(&cur_w, arm.joints[0]);
                let el = world_pos(&cur_w, arm.joints[1]);
                let reach = knee_reach(sh.distance(el), el.distance(world_pos(&cur_w, hb)));
                let safe = sh + (target - sh).clamp_length_max(reach);
                pose = solve_limb_with_limits(
                    skeleton,
                    &pose,
                    &arm.joints,
                    safe,
                    None,
                    None,
                    limiter.as_ref(),
                );
                let orig_rot = base_w[hb].to_scale_rotation_translation().1;
                set_world_rotation(skeleton, &mut pose, hb, orig_rot);
                touched.extend(&arm.joints);
            }
        }

        if let Some(lim) = &limiter {
            lim.clamp(skeleton, &base_poses[fi], &mut pose, &touched);
        }
        out_poses[fi] = pose;
    }

    let mut result = stack.clone();
    let changed = write_quality_layer(
        skeleton,
        &mut result,
        QualityOp::Breathing,
        LayerMode::Override,
        &times,
        &base_poses,
        &out_poses,
        cfg.sway_m.abs() > 1e-5,
        &[],
        serde_json::to_value(cfg).ok(),
    );
    super::replay_downstream_after_direct(skeleton, &mut result, QualityOp::Breathing, &[])?;

    // Verify start vs end seam delta for the added breathing offset.
    let mut after_eval = eval_clean.clone();
    write_quality_layer(
        skeleton,
        &mut after_eval,
        QualityOp::Breathing,
        LayerMode::Override,
        &times,
        &base_poses,
        &out_poses,
        cfg.sway_m.abs() > 1e-5,
        &[],
        None,
    );
    let p_start = after_eval.evaluate(skeleton, 0.0);
    let p_end = after_eval.evaluate(skeleton, dur);
    let b_start = eval_clean.evaluate(skeleton, 0.0);
    let b_end = eval_clean.evaluate(skeleton, dur);
    let mut seam_deg = 0.0_f64;
    for &b in &changed {
        let d0 = quat_shortest_rotvec(b_start[b].rotation, p_start[b].rotation);
        let d1 = quat_shortest_rotvec(b_end[b].rotation, p_end[b].rotation);
        seam_deg = seam_deg.max((d1 - d0).length().to_degrees() as f64);
    }

    let changed_bones = changed
        .into_iter()
        .filter_map(|b| skeleton.bones.get(b).map(|bone| bone.name.clone()))
        .collect();
    Ok((
        result,
        BreathingOutcome {
            layer_name: BREATHING_LAYER.to_string(),
            effective_cycles: cycles as f64,
            loop_seam_deg: (seam_deg * 10000.0).round() / 10000.0,
            changed_bones,
            warnings: Vec::new(),
        },
    ))
}
