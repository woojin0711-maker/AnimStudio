//! W02: Contact-Preserving Stride Warping, Speed Planting (Hysteresis Contact Detection),
//! Orientation Warping, and Slope Warping (T027~T033, T036~T040).
//!
//! Works for biped and quadruped/multi-leg skeletons alike, preserves root travel and clip
//! duration, respects anatomical joint limits (no backward knee bending), and writes results
//! cleanly into dedicated Override layers.

use glam::{Mat4, Quat, Vec2, Vec3};
use serde::{Deserialize, Serialize};

use crate::anatomy::{physical_metres_per_unit, Limiter};
use crate::ik::{knee_reach, solve_limb_with_limits};
use crate::layer::{LayerMode, LayerStack};
use crate::limbs::{read_body, Limb};
use crate::motion_ops::bone_for_role;
use crate::pose_tools::{find_pelvis_or_root_bone, set_world_rotation};
use crate::skeleton::{Skeleton, Transform};

use super::metrics::{measure_foot_slide, reference_leg_length_m, FootContactWindow, FootMetricsBundle};
use super::{frame_times, stack_for_op_input, write_quality_layer, QualityOp};

pub const STRIDE_LAYER: &str = "Quality: Stride Warp";
pub const ORIENTATION_LAYER: &str = "Quality: Orientation Warp";
pub const SLOPE_LAYER: &str = "Quality: Slope Warp";

/// Hysteresis contact detection settings (Speed Planting).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ContactDetectConfig {
    pub floor_y: f32,
    /// Virtual ground velocity (m/s, world XZ) for in-place locomotion clips.
    pub virtual_ground_vel_mps: [f32; 3],
    /// Height above rest sole height to ENTER stance (m).
    pub enter_height_m: f32,
    /// Height above rest sole height to EXIT stance (m, must be >= enter_height_m).
    pub exit_height_m: f32,
    /// Horizontal foot speed to ENTER stance (m/s).
    pub enter_speed_mps: f32,
    /// Horizontal foot speed to EXIT stance (m/s, must be >= enter_speed_mps).
    pub exit_speed_mps: f32,
    /// Minimum stance duration in seconds.
    pub min_stance_s: f64,
    /// Optional explicit foot bone indices; empty auto-detects all legs (biped/quadruped).
    pub foot_bones: Vec<usize>,
    /// Manual contact overrides; takes priority over automatic detection when non-empty.
    pub manual_contacts: Vec<FootContactWindow>,
}

impl Default for ContactDetectConfig {
    fn default() -> Self {
        Self {
            floor_y: 0.0,
            virtual_ground_vel_mps: [0.0, 0.0, 0.0],
            enter_height_m: 0.045,
            exit_height_m: 0.085,
            enter_speed_mps: 0.28,
            exit_speed_mps: 0.50,
            min_stance_s: 0.06,
            foot_bones: Vec::new(),
            manual_contacts: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct StrideConfig {
    /// Target stride ratio (e.g. 0.9, 1.0, 1.1; clamped to physical reach if incompatible).
    pub stride_ratio: f32,
    /// Smooth blend time (s) at stance/swing edges.
    pub blend_s: f64,
    /// Contact detection & floor configuration.
    pub contact: ContactDetectConfig,
    /// Whether this clip is played in-place (root stationary while feet move backward).
    pub in_place: bool,
    /// Locked bones that must never be modified.
    pub locked_bones: Vec<usize>,
    /// Enforce anatomical joint limits.
    pub apply_limits: bool,
}

impl Default for StrideConfig {
    fn default() -> Self {
        Self {
            stride_ratio: 1.0,
            blend_s: 0.05,
            contact: ContactDetectConfig::default(),
            in_place: false,
            locked_bones: Vec::new(),
            apply_limits: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StrideOutcome {
    pub layer_name: String,
    pub requested_ratio: f32,
    pub effective_ratio: f32,
    pub contacts: Vec<FootContactWindow>,
    pub changed_bones: Vec<String>,
    pub before: FootMetricsBundle,
    pub after: FootMetricsBundle,
    pub worsened_contacts: usize,
    pub max_worsening_mm: f64,
    pub warnings: Vec<String>,
    pub skipped_reason: Option<String>,
    pub skipped_code: Option<String>,
    pub noop: bool,
    pub passed: bool,
    pub failure_reasons: Vec<String>,
}

fn smoothstep(u: f32) -> f32 {
    let x = u.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

fn world_pos(wm: &[Mat4], b: usize) -> Vec3 {
    wm[b].w_axis.truncate()
}

fn find_toe_child(skeleton: &Skeleton, foot: usize) -> Option<usize> {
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

fn collect_legs(skeleton: &Skeleton, explicit_feet: &[usize]) -> Vec<Limb> {
    let body = read_body(skeleton);
    let mut legs: Vec<Limb> = body.feet().cloned().collect();
    if !explicit_feet.is_empty() {
        let mut custom = Vec::new();
        for &foot in explicit_feet {
            if let Some(found) = legs.iter().find(|l| l.end() == foot) {
                custom.push(found.clone());
            } else if let Some(joints) = crate::ik::ik_joints(skeleton, foot) {
                if joints.len() >= 3 {
                    let n = joints.len();
                    custom.push(Limb {
                        part: crate::ik::BodyPartGroup::Other,
                        carrier: None,
                        joints: vec![joints[n - 3], joints[n - 2], joints[n - 1]],
                        tip: find_toe_child(skeleton, foot),
                        stands: true,
                        folds: Vec::new(),
                    });
                }
            }
        }
        return custom;
    }
    // Sort deterministically by foot bone index.
    legs.sort_by_key(|l| l.end());
    legs
}

/// Detects foot contact windows using manual markers first, then height+speed hysteresis.
pub fn detect_contacts_hysteresis(
    skeleton: &Skeleton,
    stack: &LayerStack,
    cfg: &ContactDetectConfig,
) -> (Vec<FootContactWindow>, Vec<String>) {
    let mut warnings = Vec::new();
    if !cfg.manual_contacts.is_empty() {
        let dur = stack.duration();
        let valid: Vec<FootContactWindow> = cfg
            .manual_contacts
            .iter()
            .filter(|w| {
                w.bone_index < skeleton.bones.len()
                    && w.pivot_bone.is_none_or(|pb| pb < skeleton.bones.len())
                    && w.start_time.is_finite()
                    && w.end_time.is_finite()
                    && w.start_time >= 0.0
                    && w.end_time > w.start_time + 1e-5
                    && w.end_time <= dur + 1e-5
            })
            .cloned()
            .collect();
        return (valid, warnings);
    }

    let legs = collect_legs(skeleton, &cfg.foot_bones);
    if legs.is_empty() {
        warnings.push("발 본(다리 체인)을 찾지 못했습니다.".to_string());
        return (Vec::new(), warnings);
    }

    // Check timeline markers for manual foot contact ranges first.
    // Marked feet use manual markers; unmarked feet still receive automatic hysteresis detection.
    let mut marker_contacts = Vec::new();
    let mut marked_feet = std::collections::BTreeSet::new();
    for m in &stack.markers {
        let Some(end_t) = m.end_time else { continue };
        if end_t <= m.time + 1e-4 {
            continue;
        }
        let lower = m.name.to_ascii_lowercase();
        let is_plant_marker = lower.contains("plant")
            || lower.contains("contact")
            || lower.contains("stance")
            || lower.contains("접지");
        if !is_plant_marker {
            continue;
        }
        for leg in &legs {
            let foot = leg.end();
            let bname = skeleton.bones[foot].name.to_ascii_lowercase();
            let matches_side = lower.contains(&bname)
                || (matches!(leg.part, crate::ik::BodyPartGroup::LeftLeg | crate::ik::BodyPartGroup::LeftArm)
                    && (lower.contains("_l") || lower.contains("left") || lower.contains("왼")))
                || (matches!(leg.part, crate::ik::BodyPartGroup::RightLeg | crate::ik::BodyPartGroup::RightArm)
                    && (lower.contains("_r") || lower.contains("right") || lower.contains("오른")));
            if matches_side {
                marked_feet.insert(foot);
                marker_contacts.push(FootContactWindow {
                    bone_index: foot,
                    start_time: m.time,
                    end_time: end_t,
                    pivot_bone: find_toe_child(skeleton, foot),
                });
            }
        }
    }
    if marked_feet.len() == legs.len() && !marker_contacts.is_empty() {
        return (marker_contacts, warnings);
    }

    let times = frame_times(stack);
    if times.len() < 2 {
        return (marker_contacts, warnings);
    }
    let mpu = physical_metres_per_unit(skeleton);
    let virt = Vec3::from_array(cfg.virtual_ground_vel_mps);
    let enter_h = cfg.enter_height_m.max(0.005);
    let exit_h = cfg.exit_height_m.max(enter_h);
    let enter_v = cfg.enter_speed_mps.max(0.01);
    let exit_v = cfg.exit_speed_mps.max(enter_v);

    let rest_w = skeleton.compute_world_matrices(&skeleton.rest_pose());
    let ground = super::metrics::GroundPlane::from_stack(skeleton, stack, cfg.floor_y);
    let worlds: Vec<Vec<Mat4>> = times
        .iter()
        .map(|&t| skeleton.compute_world_matrices(&stack.evaluate(skeleton, t)))
        .collect();

    let mut out = marker_contacts;
    for leg in &legs {
        let foot = leg.end();
        if marked_feet.contains(&foot) {
            continue;
        }
        let toe = find_toe_child(skeleton, foot);
        let rest_y = rest_w[foot].w_axis.y;
        let sole_offset = ground.sole_offset_for(skeleton, &rest_w, foot);
        let min_y = worlds
            .iter()
            .map(|w| {
                let p = world_pos(w, foot);
                if ground.is_inclined() {
                    p.y - ground.surface_y_at(w, p.x, p.z)
                } else {
                    p.y
                }
            })
            .fold(f32::INFINITY, f32::min);
        let base_y = if ground.is_inclined() {
            sole_offset
        } else if (0.0..=0.35).contains(&((rest_y - cfg.floor_y) * mpu)) {
            rest_y
        } else {
            min_y
        };

        let mut planted = vec![false; times.len()];
        let mut forced_airborne = vec![false; times.len()];
        let mut active = false;
        for i in 0..times.len() {
            let p = world_pos(&worlds[i], foot);
            let rel_y = if ground.is_inclined() {
                p.y - ground.surface_y_at(&worlds[i], p.x, p.z)
            } else {
                p.y
            };
            let h_m = ((rel_y - base_y).max(0.0)) * mpu;
            let spd_m = if i > 0 {
                let dt = (times[i] - times[i - 1]).max(1e-5) as f32;
                let prev = world_pos(&worlds[i - 1], foot);
                let delta = p - prev + virt * dt;
                Vec2::new(delta.x, delta.z).length() * mpu / dt
            } else if times.len() > 1 {
                let dt = (times[1] - times[0]).max(1e-5) as f32;
                let next = world_pos(&worlds[1], foot);
                let delta = next - p + virt * dt;
                Vec2::new(delta.x, delta.z).length() * mpu / dt
            } else {
                0.0
            };

            // Also check toe speed so toe-pivot rotation does not drop contact falsely.
            let toe_spd_m = toe.map(|tb| {
                if i > 0 {
                    let dt = (times[i] - times[i - 1]).max(1e-5) as f32;
                    let delta = world_pos(&worlds[i], tb) - world_pos(&worlds[i - 1], tb) + virt * dt;
                    Vec2::new(delta.x, delta.z).length() * mpu / dt
                } else {
                    spd_m
                }
            });
            let eff_spd = toe_spd_m.map_or(spd_m, |ts| spd_m.min(ts));

            // Never lock airborne feet (strict ceiling on height above floor).
            if h_m > exit_h {
                active = false;
                forced_airborne[i] = true;
            } else if !active {
                if h_m <= enter_h && eff_spd <= enter_v {
                    active = true;
                }
            } else if eff_spd > exit_v {
                active = false;
            }
            planted[i] = active;
        }

        // Convert boolean mask to windows, merging 1-frame speed flickers only when foot stayed below exit height.
        for i in 1..times.len().saturating_sub(1) {
            if !planted[i] && !forced_airborne[i] && planted[i - 1] && planted[i + 1] {
                planted[i] = true;
            }
        }
        let mut start: Option<usize> = None;
        for i in 0..=times.len() {
            let on = i < times.len() && planted[i];
            match (start, on) {
                (None, true) => start = Some(i),
                (Some(s), false) => {
                    let e = i - 1;
                    if times[e] - times[s] >= cfg.min_stance_s - 1e-5 {
                        // Determine if toe moved significantly less than ankle -> toe pivot.
                        let pivot = toe.filter(|&tb| {
                            let ankle_d = world_pos(&worlds[s], foot).distance(world_pos(&worlds[e], foot));
                            let toe_d = world_pos(&worlds[s], tb).distance(world_pos(&worlds[e], tb));
                            ankle_d > 0.02 / mpu && toe_d < ankle_d * 0.5
                        });
                        out.push(FootContactWindow {
                            bone_index: foot,
                            start_time: times[s],
                            end_time: times[e],
                            pivot_bone: pivot,
                        });
                    }
                    start = None;
                }
                _ => {}
            }
        }
    }

    (out, warnings)
}

/// Runs W02 Contact-Preserving Stride Warping + Speed Planting on a copy of `stack`.
pub fn run_stride_warp(
    skeleton: &Skeleton,
    stack: &LayerStack,
    cfg: &StrideConfig,
) -> Result<(LayerStack, StrideOutcome), String> {
    if skeleton.bones.is_empty() {
        return Err("스켈레톤이 비어 있습니다.".to_string());
    }
    if !cfg.stride_ratio.is_finite() || !(0.3..=2.0).contains(&cfg.stride_ratio) {
        return Err("stride_ratio는 0.3~2.0 사이의 유한한 값이어야 합니다.".to_string());
    }
    if !cfg.blend_s.is_finite() || cfg.blend_s < 0.0 || cfg.blend_s > 1.0 {
        return Err("blend_s는 0~1초 사이의 유한한 값이어야 합니다.".to_string());
    }
    if !cfg.contact.floor_y.is_finite()
        || cfg.contact.virtual_ground_vel_mps.iter().any(|v| !v.is_finite())
    {
        return Err("floor_y와 virtual_ground_vel_mps는 유한한 값이어야 합니다.".to_string());
    }
    let clip_dur = stack.duration();
    for (ci, c) in cfg.contact.manual_contacts.iter().enumerate() {
        if c.bone_index >= skeleton.bones.len() {
            return Err(format!(
                "manual_contacts[{ci}]: 존재하지 않는 발 본 인덱스 {}",
                c.bone_index
            ));
        }
        if let Some(pb) = c.pivot_bone {
            if pb >= skeleton.bones.len() {
                return Err(format!(
                    "manual_contacts[{ci}]: 존재하지 않는 피벗 본 인덱스 {pb}"
                ));
            }
        }
        if !c.start_time.is_finite()
            || !c.end_time.is_finite()
            || c.start_time < 0.0
            || c.end_time <= c.start_time
            || c.end_time > clip_dur + 1e-5
        {
            return Err(format!(
                "manual_contacts[{ci}]: 접지 구간 [{}, {}]가 클립 길이(0~{clip_dur:.3}s)를 벗어나거나 올바르지 않습니다.",
                c.start_time, c.end_time
            ));
        }
    }

    let eval_clean = stack_for_op_input(stack, QualityOp::Stride);

    let legs = collect_legs(skeleton, &cfg.contact.foot_bones);
    let virt = Vec3::from_array(cfg.contact.virtual_ground_vel_mps);
    let leg_len = reference_leg_length_m(skeleton);
    if legs.is_empty() {
        let reason = "발 본이 없어 보폭 보정을 건너뛰었습니다.";
        let before = FootMetricsBundle::skipped("stride", &eval_clean.base.name, eval_clean.fps(), "before", leg_len, reason);
        let after = FootMetricsBundle::skipped("stride", &eval_clean.base.name, eval_clean.fps(), "after", leg_len, reason);
        return Ok((
            stack.clone(),
            StrideOutcome {
                layer_name: STRIDE_LAYER.to_string(),
                requested_ratio: cfg.stride_ratio,
                effective_ratio: 1.0,
                contacts: Vec::new(),
                changed_bones: Vec::new(),
                before,
                after,
                worsened_contacts: 0,
                max_worsening_mm: 0.0,
                warnings: vec![reason.to_string()],
                skipped_reason: Some("발 본 누락".to_string()),
                skipped_code: Some("no_feet".to_string()),
                noop: true,
                passed: true,
                failure_reasons: Vec::new(),
            },
        ));
    }

    if cfg.in_place && virt.length() < 1e-4 {
        let reason = "제자리 보행 가상 지면 속도 미지정";
        let before = FootMetricsBundle::skipped("stride", &eval_clean.base.name, eval_clean.fps(), "before", leg_len, reason);
        let after = FootMetricsBundle::skipped("stride", &eval_clean.base.name, eval_clean.fps(), "after", leg_len, reason);
        return Ok((
            stack.clone(),
            StrideOutcome {
                layer_name: STRIDE_LAYER.to_string(),
                requested_ratio: cfg.stride_ratio,
                effective_ratio: 1.0,
                contacts: Vec::new(),
                changed_bones: Vec::new(),
                before,
                after,
                worsened_contacts: 0,
                max_worsening_mm: 0.0,
                warnings: vec![
                    "제자리 보행(in_place)에는 가상 지면 속도(virtual_ground_vel_mps)를 지정해야 정확히 검증할 수 있습니다."
                        .to_string(),
                ],
                skipped_reason: Some(reason.to_string()),
                skipped_code: Some("missing_virtual_ground_vel".to_string()),
                noop: true,
                passed: true,
                failure_reasons: Vec::new(),
            },
        ));
    }

    let (contacts, mut warnings) = detect_contacts_hysteresis(skeleton, &eval_clean, &cfg.contact);
    let before = measure_foot_slide(
        skeleton,
        &eval_clean,
        cfg.contact.floor_y,
        virt,
        Some(&contacts),
        "stride",
        "before",
    );

    if contacts.is_empty() {
        let mut after = before.clone();
        after.slide_mm.stage = "after".into();
        after.slide_pct_leg.stage = "after".into();
        after.floor_penetration_mm.stage = "after".into();
        return Ok((
            stack.clone(),
            StrideOutcome {
                layer_name: STRIDE_LAYER.to_string(),
                requested_ratio: cfg.stride_ratio,
                effective_ratio: 1.0,
                contacts,
                changed_bones: Vec::new(),
                before,
                after,
                worsened_contacts: 0,
                max_worsening_mm: 0.0,
                warnings,
                skipped_reason: Some("접지 구간이 검출되지 않았습니다(공중 구간 또는 임계값 밖).".to_string()),
                skipped_code: Some("no_contacts".to_string()),
                noop: true,
                passed: true,
                failure_reasons: Vec::new(),
            },
        ));
    }

    let times = frame_times(&eval_clean);
    let base_poses: Vec<Vec<Transform>> = times
        .iter()
        .map(|&t| eval_clean.evaluate_layers_only(skeleton, t))
        .collect();
    let base_worlds: Vec<Vec<Mat4>> = base_poses
        .iter()
        .map(|p| skeleton.compute_world_matrices(p))
        .collect();
    let rest_w = skeleton.compute_world_matrices(&skeleton.rest_pose());
    let pelvis = find_pelvis_or_root_bone(skeleton);

    // Precompute safe max stride ratio ONLY when expanding stride (> 1.0) so <= 1.0 never panics or shrinks needlessly.
    let mut effective_ratio = cfg.stride_ratio;
    if effective_ratio > 1.0 {
        let mut max_safe_ratio = effective_ratio;
        for leg in &legs {
            let hip_b = leg.joints[0];
            let knee_b = leg.joints[1];
            let foot_b = leg.end();
            let l1 = world_pos(&rest_w, hip_b).distance(world_pos(&rest_w, knee_b));
            let l2 = world_pos(&rest_w, knee_b).distance(world_pos(&rest_w, foot_b));
            let reach = knee_reach(l1, l2) * 0.985;
            for (fi, w) in base_worlds.iter().enumerate() {
                let t = times[fi];
                let in_stance = contacts
                    .iter()
                    .any(|c| c.bone_index == foot_b && t >= c.start_time - 1e-6 && t <= c.end_time + 1e-6);
                if in_stance {
                    continue;
                }
                let hip = world_pos(w, hip_b);
                let foot = world_pos(w, foot_b);
                let dy = (foot.y - hip.y).abs();
                let cur_horiz = Vec2::new(foot.x - hip.x, foot.z - hip.z).length();
                if cur_horiz <= 0.04 {
                    continue;
                }
                let cap = if dy >= reach {
                    1.0
                } else {
                    let max_horiz = (reach * reach - dy * dy).sqrt();
                    (max_horiz / cur_horiz).max(1.0)
                };
                if cap < max_safe_ratio {
                    max_safe_ratio = cap;
                }
            }
        }
        if effective_ratio > max_safe_ratio && (effective_ratio - max_safe_ratio) > 0.01 {
            let clamped = max_safe_ratio.clamp(1.0, effective_ratio);
            warnings.push(format!(
                "요청 보폭({:.2}x)이 다리 도달 한계를 넘어 {:.2}x로 제한했습니다.",
                cfg.stride_ratio, clamped
            ));
            effective_ratio = clamped;
        }
    }

    // Share the active inclined ground plane when `SlopeWarp` is active on `eval_clean`.
    let ground = super::metrics::GroundPlane::from_stack(skeleton, &eval_clean, cfg.contact.floor_y);

    // Build per-leg per-frame foot targets:
    // - Inside stance: lock to ground anchor (plus virtual ground drift if in-place) & clamp above shared ground plane.
    // - Outside stance (swing): scale horizontal offset from hip by `effective_ratio`, blended cleanly at boundaries.
    let limiter = cfg.apply_limits.then(|| Limiter::new(skeleton));
    let mut out_poses = base_poses.clone();

    // Compute per-contact anchor at contact start on the shared ground plane.
    struct AnchorInfo<'a> {
        win: &'a FootContactWindow,
        anchor_world: Vec3,
        anchor_clearance_y: f32,
        sole_offset: f32,
    }
    let anchors: Vec<AnchorInfo<'_>> = contacts
        .iter()
        .map(|w| {
            let p0 = eval_clean.evaluate_layers_only(skeleton, w.start_time);
            let w0 = skeleton.compute_world_matrices(&p0);
            let track = w.pivot_bone.unwrap_or(w.bone_index);
            let mut anchor = world_pos(&w0, track);
            let sole_offset = ground.sole_offset_for(skeleton, &rest_w, w.bone_index);
            let surf0 = ground.surface_y_at(&w0, anchor.x, anchor.z);
            let min_clearance = if w.pivot_bone.is_some() { 0.0 } else { sole_offset };
            let min_y = surf0 + min_clearance;
            if anchor.y < min_y {
                anchor.y = min_y;
            }
            AnchorInfo {
                win: w,
                anchor_world: anchor,
                anchor_clearance_y: anchor.y - surf0,
                sole_offset,
            }
        })
        .collect();

    let mpu = physical_metres_per_unit(skeleton);
    let exit_h = cfg.contact.exit_height_m.max(cfg.contact.enter_height_m).max(0.005);
    // Compute strict airborne mask per leg/frame so adjacent contact edge blends NEVER pull a lifted foot down.
    let forced_airborne: Vec<Vec<bool>> = legs
        .iter()
        .map(|leg| {
            let foot = leg.end();
            let rest_y = rest_w[foot].w_axis.y;
            let sole_offset = ground.sole_offset_for(skeleton, &rest_w, foot);
            let min_y = base_worlds
                .iter()
                .map(|w| {
                    let p = world_pos(w, foot);
                    if ground.is_inclined() {
                        p.y - ground.surface_y_at(w, p.x, p.z)
                    } else {
                        p.y
                    }
                })
                .fold(f32::INFINITY, f32::min);
            let base_y = if ground.is_inclined() {
                sole_offset
            } else if (0.0..=0.35).contains(&((rest_y - cfg.contact.floor_y) * mpu)) {
                rest_y
            } else {
                min_y
            };
            base_worlds
                .iter()
                .map(|w| {
                    let p = world_pos(w, foot);
                    let rel_y = if ground.is_inclined() {
                        p.y - ground.surface_y_at(w, p.x, p.z)
                    } else {
                        p.y
                    };
                    ((rel_y - base_y).max(0.0)) * mpu > exit_h
                })
                .collect()
        })
        .collect();

    for (fi, &t) in times.iter().enumerate() {
        let w = &base_worlds[fi];
        let mut pose = base_poses[fi].clone();

        // Check if pelvis needs a slight drop so locked feet stay reachable.
        let mut required_drop = 0.0_f32;
        let mut leg_targets: Vec<(usize, Vec3, bool, Quat)> = Vec::new();

        for (li, leg) in legs.iter().enumerate() {
            let hip_b = leg.joints[0];
            let knee_b = leg.joints[1];
            let foot_b = leg.end();
            let hip = world_pos(w, hip_b);
            let orig_foot = world_pos(w, foot_b);
            let orig_rot = w[foot_b].to_scale_rotation_translation().1;
            let sole_offset = ground.sole_offset_for(skeleton, &rest_w, foot_b);

            // Find closest contact window for this foot.
            let closest = anchors
                .iter()
                .filter(|a| a.win.bone_index == foot_b)
                .min_by(|a, b| {
                    let da = (a.win.start_time - t).max(t - a.win.end_time);
                    let db = (b.win.start_time - t).max(t - b.win.end_time);
                    da.total_cmp(&db)
                });

            let mut target = orig_foot;
            let mut is_stance = false;

            if let Some(anc) = closest {
                let outside = (anc.win.start_time - t).max(t - anc.win.end_time);
                let elapsed = (t - anc.win.start_time).max(0.0) as f32;
                let mut locked_pos = if let Some(piv) = anc.win.pivot_bone {
                    let piv_now = world_pos(w, piv);
                    let offset = orig_foot - piv_now;
                    anc.anchor_world - virt * elapsed + offset
                } else {
                    anc.anchor_world - virt * elapsed
                };
                if ground.is_inclined() {
                    let surf_t = ground.surface_y_at(w, locked_pos.x, locked_pos.z);
                    let foot_offset_y = if let Some(piv) = anc.win.pivot_bone {
                        orig_foot.y - world_pos(w, piv).y
                    } else {
                        0.0
                    };
                    locked_pos.y = surf_t + anc.anchor_clearance_y + foot_offset_y;
                }
                if outside <= 1e-6 {
                    target = locked_pos;
                    let surf_t = ground.surface_y_at(w, target.x, target.z);
                    target.y = target.y.max(surf_t + anc.sole_offset);
                    // Ensure toe child never dips below the shared ground plane during pitched stance.
                    if let Some(tb) = find_toe_child(skeleton, foot_b) {
                        let toe_off = world_pos(w, tb) - orig_foot;
                        let toe_pos = target + toe_off;
                        let toe_surf = ground.surface_y_at(w, toe_pos.x, toe_pos.z);
                        if toe_pos.y < toe_surf {
                            target.y += toe_surf - toe_pos.y;
                        }
                    }
                    is_stance = true;
                } else if !forced_airborne[li][fi] && cfg.blend_s > 1e-5 && outside < cfg.blend_s {
                    let alpha = smoothstep((1.0 - outside / cfg.blend_s) as f32);
                    let sx = hip.x + (orig_foot.x - hip.x) * effective_ratio;
                    let sz = hip.z + (orig_foot.z - hip.z) * effective_ratio;
                    let swing_surf = ground.surface_y_at(w, sx, sz);
                    let warped_swing = Vec3::new(sx, orig_foot.y.max(swing_surf + sole_offset), sz);
                    target = warped_swing.lerp(locked_pos, alpha);
                    let blend_surf = ground.surface_y_at(w, target.x, target.z);
                    target.y = target.y.max(blend_surf + sole_offset);
                } else {
                    // Pure swing phase: apply stride warp around hip horizontally.
                    let sx = hip.x + (orig_foot.x - hip.x) * effective_ratio;
                    let sz = hip.z + (orig_foot.z - hip.z) * effective_ratio;
                    let swing_surf = ground.surface_y_at(w, sx, sz);
                    target = Vec3::new(sx, orig_foot.y.max(swing_surf + sole_offset), sz);
                }
            } else {
                // Leg has no stance contacts at all -> warp swing only if ratio != 1.0.
                if (effective_ratio - 1.0).abs() > 1e-4 {
                    let sx = hip.x + (orig_foot.x - hip.x) * effective_ratio;
                    let sz = hip.z + (orig_foot.z - hip.z) * effective_ratio;
                    let swing_surf = ground.surface_y_at(w, sx, sz);
                    target = Vec3::new(sx, orig_foot.y.max(swing_surf + sole_offset), sz);
                }
            }

            let l1 = world_pos(w, hip_b).distance(world_pos(w, knee_b));
            let l2 = world_pos(w, knee_b).distance(orig_foot);
            let reach = knee_reach(l1, l2);
            let off = hip - target;
            let vert2 = reach * reach - off.with_y(0.0).length_squared();
            if vert2 > 0.0 {
                let needed = off.y - vert2.sqrt();
                if needed > 0.0 {
                    required_drop = required_drop.max(needed.min(0.15));
                }
            }
            leg_targets.push((li, target, is_stance, orig_rot));
        }

        if required_drop > 1e-4 {
            if let Some(hub) = pelvis {
                let p_mat = skeleton.bones[hub]
                    .parent
                    .map_or(Mat4::IDENTITY, |p| w[p]);
                pose[hub].translation -= p_mat.inverse().transform_vector3(Vec3::Y * required_drop);
            }
        }

        let cur_w = skeleton.compute_world_matrices(&pose);
        for (li, target, _is_stance, orig_rot) in leg_targets {
            let leg = &legs[li];
            let hip = world_pos(&cur_w, leg.joints[0]);
            let knee = world_pos(&cur_w, leg.joints[1]);
            let foot_b = leg.end();
            let reach = knee_reach(
                hip.distance(knee),
                knee.distance(world_pos(&cur_w, foot_b)),
            );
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
            set_world_rotation(skeleton, &mut pose, foot_b, orig_rot);
            if let Some(lim) = &limiter {
                lim.clamp(skeleton, &base_poses[fi], &mut pose, &[foot_b]);
            }
        }
        out_poses[fi] = pose;
    }

    let mut result_stack = stack.clone();
    let changed_indices = write_quality_layer(
        skeleton,
        &mut result_stack,
        QualityOp::Stride,
        LayerMode::Override,
        &times,
        &base_poses,
        &out_poses,
        true,
        &cfg.locked_bones,
        serde_json::to_value(cfg).ok(),
    );

    let mut after_eval = eval_clean.clone();
    write_quality_layer(
        skeleton,
        &mut after_eval,
        QualityOp::Stride,
        LayerMode::Override,
        &times,
        &base_poses,
        &out_poses,
        true,
        &cfg.locked_bones,
        None,
    );
    let after = measure_foot_slide(
        skeleton,
        &after_eval,
        cfg.contact.floor_y,
        virt,
        Some(&contacts),
        "stride",
        "after",
    );

    // Check per-contact whether any single stance segment worsened relative to original (>1e-4 mm).
    let mut worsened_contacts = 0usize;
    let mut max_worsening_mm = 0.0_f64;
    for win in &contacts {
        let b_one = measure_foot_slide(
            skeleton,
            &eval_clean,
            cfg.contact.floor_y,
            virt,
            std::slice::from_ref(win).into(),
            "seg",
            "before",
        );
        let a_one = measure_foot_slide(
            skeleton,
            &after_eval,
            cfg.contact.floor_y,
            virt,
            std::slice::from_ref(win).into(),
            "seg",
            "after",
        );
        if let (Some(bv), Some(av)) = (b_one.slide_mm.p95, a_one.slide_mm.p95) {
            let delta = av - bv;
            if delta > 1e-4 {
                worsened_contacts += 1;
                max_worsening_mm = max_worsening_mm.max(delta);
            }
        }
    }

    let mut failure_reasons = Vec::new();
    if after.slide_mm.verdict == super::metrics::MetricVerdict::Fail {
        failure_reasons.push(format!(
            "발 밀림 p95가 기준(10mm)을 초과했습니다({:?}mm).",
            after.slide_mm.p95
        ));
    }
    if after.floor_penetration_mm.verdict == super::metrics::MetricVerdict::Fail {
        failure_reasons.push(format!(
            "발 바닥 관통이 기준(5mm)을 초과했습니다(최대 {:?}mm).",
            after.floor_penetration_mm.max
        ));
    }
    if worsened_contacts > 0 {
        let msg = format!(
            "원본보다 밀림이 늘어난 접지 구간이 {worsened_contacts}곳 있습니다(최대 +{max_worsening_mm:.4}mm)."
        );
        failure_reasons.push(msg);
    }
    for r in &failure_reasons {
        warnings.push(r.clone());
    }
    let passed = failure_reasons.is_empty();

    if passed {
        super::replay_downstream_after_direct(
            skeleton,
            &mut result_stack,
            QualityOp::Stride,
            &cfg.locked_bones,
        )?;
    }

    let changed_bones: Vec<String> = changed_indices
        .into_iter()
        .filter_map(|b| skeleton.bones.get(b).map(|bone| bone.name.clone()))
        .collect();

    Ok((
        result_stack,
        StrideOutcome {
            layer_name: STRIDE_LAYER.to_string(),
            requested_ratio: cfg.stride_ratio,
            effective_ratio,
            contacts,
            changed_bones,
            before,
            after,
            worsened_contacts,
            max_worsening_mm: (max_worsening_mm * 10000.0).round() / 10000.0,
            warnings,
            skipped_reason: None,
            skipped_code: None,
            noop: false,
            passed,
            failure_reasons,
        },
    ))
}

/// Orientation Warping config (T032): rotates lower body toward movement direction while
/// counter-rotating upper spine & head to keep forward aim/gaze.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct OrientationWarpConfig {
    /// Target lower-body yaw offset in degrees (-60..60; e.g. 25° for natural strafe).
    pub yaw_deg: f32,
    /// Fraction of yaw applied to pelvis (0..1).
    pub pelvis_weight: f32,
    /// Fraction of yaw counter-rotated back across spine/chest (0..1).
    pub spine_counter_weight: f32,
    /// Fraction of remaining yaw counter-rotated on neck/head (0..1).
    pub head_counter_weight: f32,
    /// Re-solve leg IK to keep feet planted on the floor after rotating pelvis.
    pub lock_feet: bool,
    pub floor_y: f32,
    pub apply_limits: bool,
}

impl Default for OrientationWarpConfig {
    fn default() -> Self {
        Self {
            yaw_deg: 25.0,
            pelvis_weight: 1.0,
            spine_counter_weight: 0.75,
            head_counter_weight: 1.0,
            lock_feet: true,
            floor_y: 0.0,
            apply_limits: true,
        }
    }
}

/// Collects spine chain bones above pelvis up to chest, and neck/head bones above chest.
fn spine_and_head_chains(skeleton: &Skeleton, pelvis: usize) -> (Vec<usize>, Vec<usize>) {
    let mut spine = Vec::new();
    let mut head = Vec::new();
    for (i, b) in skeleton.bones.iter().enumerate() {
        if i == pelvis {
            continue;
        }
        let n = b.name.to_ascii_lowercase();
        if n.contains("spine") || n.contains("chest") || n.contains("waist") || n.contains("torso") {
            spine.push(i);
        } else if n.contains("neck") || n.contains("head") {
            head.push(i);
        }
    }
    // Order by hierarchy depth so parents come before children.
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
    spine.sort_by_key(|&b| depth(b));
    head.sort_by_key(|&b| depth(b));
    (spine, head)
}

fn apply_world_yaw(skeleton: &Skeleton, pose: &mut [Transform], bone: usize, yaw_rad: f32) {
    if yaw_rad.abs() < 1e-6 {
        return;
    }
    let wm = skeleton.compute_world_matrices(pose);
    let cur_rot = wm[bone].to_scale_rotation_translation().1;
    let delta = Quat::from_rotation_y(yaw_rad);
    set_world_rotation(skeleton, pose, bone, (delta * cur_rot).normalize());
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OrientationWarpOutcome {
    pub layer_name: String,
    pub yaw_deg: f32,
    pub changed_bones: Vec<String>,
    pub warnings: Vec<String>,
}

/// Runs Orientation Warping into `"Quality: Orientation Warp"`.
pub fn run_orientation_warp(
    skeleton: &Skeleton,
    stack: &LayerStack,
    cfg: &OrientationWarpConfig,
) -> Result<(LayerStack, OrientationWarpOutcome), String> {
    if skeleton.bones.is_empty() {
        return Err("스켈레톤이 비어 있습니다.".to_string());
    }
    if !cfg.yaw_deg.is_finite() || cfg.yaw_deg.abs() > 75.0 {
        return Err("yaw_deg는 -75~75도 사이여야 합니다.".to_string());
    }
    let pelvis = find_pelvis_or_root_bone(skeleton)
        .ok_or_else(|| "골반/루트 본을 찾지 못했습니다.".to_string())?;
    let eval_clean = stack_for_op_input(stack, QualityOp::OrientationWarp);

    let times = frame_times(&eval_clean);
    let base_poses: Vec<Vec<Transform>> = times
        .iter()
        .map(|&t| eval_clean.evaluate_layers_only(skeleton, t))
        .collect();
    if cfg.yaw_deg.abs() < 1e-4 {
        return Ok((
            stack.clone(),
            OrientationWarpOutcome {
                layer_name: ORIENTATION_LAYER.to_string(),
                yaw_deg: 0.0,
                changed_bones: Vec::new(),
                warnings: Vec::new(),
            },
        ));
    }

    let (spine, head) = spine_and_head_chains(skeleton, pelvis);
    let legs = collect_legs(skeleton, &[]);
    let limiter = cfg.apply_limits.then(|| Limiter::new(skeleton));
    let yaw_rad = cfg.yaw_deg.to_radians() * cfg.pelvis_weight.clamp(0.0, 1.0);
    let spine_counter = -yaw_rad * cfg.spine_counter_weight.clamp(0.0, 1.0);
    let head_counter = -(yaw_rad + spine_counter) * cfg.head_counter_weight.clamp(0.0, 1.0);

    let mut out_poses = base_poses.clone();
    for (fi, base) in base_poses.iter().enumerate() {
        let base_w = skeleton.compute_world_matrices(base);
        let mut pose = base.clone();

        // 1. Rotate pelvis in world Y.
        apply_world_yaw(skeleton, &mut pose, pelvis, yaw_rad);

        // 2. Counter-rotate spine chain to preserve upper-body forward facing.
        if !spine.is_empty() && spine_counter.abs() > 1e-5 {
            let per = spine_counter / spine.len() as f32;
            for &sb in &spine {
                apply_world_yaw(skeleton, &mut pose, sb, per);
            }
        }
        // 3. Counter-rotate neck/head to keep gaze locked on target.
        if !head.is_empty() && head_counter.abs() > 1e-5 {
            let per = head_counter / head.len() as f32;
            for &hb in &head {
                apply_world_yaw(skeleton, &mut pose, hb, per);
            }
        }

        // 4. Keep feet anchored at original ground positions (rotated slightly around hip pivot if needed).
        if cfg.lock_feet {
            let cur_w = skeleton.compute_world_matrices(&pose);
            for leg in &legs {
                let foot_b = leg.end();
                let orig_foot = world_pos(&base_w, foot_b);
                let orig_rot = base_w[foot_b].to_scale_rotation_translation().1;
                let hip = world_pos(&cur_w, leg.joints[0]);
                let knee = world_pos(&cur_w, leg.joints[1]);
                let reach = knee_reach(hip.distance(knee), knee.distance(world_pos(&cur_w, foot_b)));
                let safe = hip + (orig_foot - hip).clamp_length_max(reach);
                pose = solve_limb_with_limits(
                    skeleton,
                    &pose,
                    &leg.joints,
                    safe,
                    None,
                    None,
                    limiter.as_ref(),
                );
                let target_rot = (Quat::from_rotation_y(yaw_rad) * orig_rot).normalize();
                set_world_rotation(skeleton, &mut pose, foot_b, target_rot);
            }
        }
        if let Some(lim) = &limiter {
            let all: Vec<usize> = (0..skeleton.bones.len()).collect();
            lim.clamp(skeleton, base, &mut pose, &all);
        }
        out_poses[fi] = pose;
    }

    let mut result = stack.clone();
    let changed = write_quality_layer(
        skeleton,
        &mut result,
        QualityOp::OrientationWarp,
        LayerMode::Override,
        &times,
        &base_poses,
        &out_poses,
        false,
        &[],
        serde_json::to_value(cfg).ok(),
    );
    super::replay_downstream_after_direct(skeleton, &mut result, QualityOp::OrientationWarp, &[])?;
    let mut warnings = Vec::new();
    if spine.is_empty() {
        warnings.push("척추 본이 감지되지 않아 상체 역회전을 건너뛰었습니다.".to_string());
    }
    let changed_bones = changed
        .into_iter()
        .filter_map(|b| skeleton.bones.get(b).map(|bone| bone.name.clone()))
        .collect();
    Ok((
        result,
        OrientationWarpOutcome {
            layer_name: ORIENTATION_LAYER.to_string(),
            yaw_deg: cfg.yaw_deg,
            changed_bones,
            warnings,
        },
    ))
}

/// Slope Warping config (T033): adapts pelvis height, leg IK, and ankle pitch to inclined ground.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SlopeWarpConfig {
    /// Ground inclination in degrees (-45..45; positive = uphill along `slope_dir_deg`).
    pub slope_deg: f32,
    /// Direction of uphill slope in world XZ degrees (0 = +Z forward, 90 = +X).
    pub slope_dir_deg: f32,
    /// Fraction of pelvis height adaptation (0..1).
    pub pelvis_adapt: f32,
    /// Fraction of ankle pitch alignment to the slope normal (0..1).
    pub ankle_align: f32,
    pub floor_y: f32,
    pub apply_limits: bool,
}

impl Default for SlopeWarpConfig {
    fn default() -> Self {
        Self {
            slope_deg: 15.0,
            slope_dir_deg: 0.0,
            pelvis_adapt: 0.85,
            ankle_align: 0.80,
            floor_y: 0.0,
            apply_limits: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SlopeWarpOutcome {
    pub layer_name: String,
    pub slope_deg: f32,
    pub max_pelvis_shift_mm: f64,
    pub changed_bones: Vec<String>,
    pub warnings: Vec<String>,
}

/// Runs Slope Warping into `"Quality: Slope Warp"`.
pub fn run_slope_warp(
    skeleton: &Skeleton,
    stack: &LayerStack,
    cfg: &SlopeWarpConfig,
) -> Result<(LayerStack, SlopeWarpOutcome), String> {
    if skeleton.bones.is_empty() {
        return Err("스켈레톤이 비어 있습니다.".to_string());
    }
    if !cfg.slope_deg.is_finite() || cfg.slope_deg.abs() > 45.0 {
        return Err("slope_deg는 -45~45도 사이여야 합니다.".to_string());
    }
    if !cfg.slope_dir_deg.is_finite() || !cfg.floor_y.is_finite() {
        return Err("경사 방향과 바닥 높이는 유한한 값이어야 합니다.".to_string());
    }
    let pelvis = find_pelvis_or_root_bone(skeleton)
        .ok_or_else(|| "골반/루트 본을 찾지 못했습니다.".to_string())?;
    let legs = collect_legs(skeleton, &[]);
    if legs.is_empty() {
        return Err("발 본을 찾지 못해 경사면 보정을 적용할 수 없습니다.".to_string());
    }

    let eval_clean = stack_for_op_input(stack, QualityOp::SlopeWarp);

    let times = frame_times(&eval_clean);
    let base_poses: Vec<Vec<Transform>> = times
        .iter()
        .map(|&t| eval_clean.evaluate_layers_only(skeleton, t))
        .collect();
    if cfg.slope_deg.abs() < 1e-4 && cfg.floor_y.abs() < 1e-4 {
        return Ok((
            stack.clone(),
            SlopeWarpOutcome {
                layer_name: SLOPE_LAYER.to_string(),
                slope_deg: 0.0,
                max_pelvis_shift_mm: 0.0,
                changed_bones: Vec::new(),
                warnings: Vec::new(),
            },
        ));
    }

    let dir_rad = cfg.slope_dir_deg.to_radians();
    let uphill_xz = Vec2::new(dir_rad.sin(), dir_rad.cos()).normalize_or(Vec2::Y);
    let slope_rad = cfg.slope_deg.to_radians();
    let tan_slope = slope_rad.tan();
    let slope_normal = Vec3::new(-uphill_xz.x * slope_rad.sin(), slope_rad.cos(), -uphill_xz.y * slope_rad.sin()).normalize();
    let align_q = Quat::from_rotation_arc(Vec3::Y, slope_normal);
    let ankle_q = Quat::IDENTITY.slerp(align_q, cfg.ankle_align.clamp(0.0, 1.0));

    let rest_w = skeleton.compute_world_matrices(&skeleton.rest_pose());
    let rest_ground_y = legs
        .iter()
        .map(|l| {
            find_toe_child(skeleton, l.end())
                .map_or(rest_w[l.end()].w_axis.y, |tb| rest_w[tb].w_axis.y)
        })
        .fold(f32::INFINITY, f32::min);
    let rest_ground_y = if rest_ground_y.is_finite() { rest_ground_y } else { 0.0 };
    let floor_shift = cfg.floor_y - rest_ground_y;

    let limiter = cfg.apply_limits.then(|| Limiter::new(skeleton));
    let mpu = physical_metres_per_unit(skeleton) as f64;
    let mut out_poses = base_poses.clone();
    let mut max_pelvis_shift_m = 0.0_f64;

    for (fi, base) in base_poses.iter().enumerate() {
        let base_w = skeleton.compute_world_matrices(base);
        let pelvis_pos = world_pos(&base_w, pelvis);
        let ref_xz = Vec2::new(pelvis_pos.x, pelvis_pos.z);

        // Height offset of each foot on the inclined plane passing through (ref_xz, cfg.floor_y).
        let mut foot_offsets = Vec::with_capacity(legs.len());
        let mut min_slope_dy = f32::INFINITY;
        for leg in &legs {
            let fpos = world_pos(&base_w, leg.end());
            let along = Vec2::new(fpos.x - ref_xz.x, fpos.z - ref_xz.y).dot(uphill_xz);
            let slope_dy = along * tan_slope;
            min_slope_dy = min_slope_dy.min(slope_dy);
            foot_offsets.push((fpos, floor_shift + slope_dy));
        }

        let mut pose = base.clone();
        // Shift pelvis onto the inclined floor height so the downhill leg never overextends.
        let pelvis_dy = floor_shift + min_slope_dy * cfg.pelvis_adapt.clamp(0.0, 1.0);
        max_pelvis_shift_m = max_pelvis_shift_m.max((pelvis_dy.abs() as f64) * mpu);
        let parent_w = skeleton.bones[pelvis]
            .parent
            .map_or(Mat4::IDENTITY, |p| base_w[p]);
        pose[pelvis].translation += parent_w.inverse().transform_vector3(Vec3::Y * pelvis_dy);

        // Apply subtle uphill spine lean BEFORE leg IK so quadruped front legs (children of spine) also land accurately.
        if let Some(spine_b) = bone_for_role(skeleton, "Spine") {
            let spine_w = skeleton.compute_world_matrices(&pose);
            let cur_rot = spine_w[spine_b].to_scale_rotation_translation().1;
            let lean_q = Quat::IDENTITY.slerp(align_q.inverse(), 0.25);
            set_world_rotation(skeleton, &mut pose, spine_b, (lean_q * cur_rot).normalize());
            if let Some(lim) = &limiter {
                lim.clamp(skeleton, base, &mut pose, &[spine_b]);
            }
        }
        let cur_w = skeleton.compute_world_matrices(&pose);
        for (leg, (orig_foot, dy)) in legs.iter().zip(&foot_offsets) {
            let foot_b = leg.end();
            let target = Vec3::new(orig_foot.x, orig_foot.y + *dy, orig_foot.z);
            let hip = world_pos(&cur_w, leg.joints[0]);
            let knee = world_pos(&cur_w, leg.joints[1]);
            let reach = knee_reach(hip.distance(knee), knee.distance(world_pos(&cur_w, foot_b)));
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
            let orig_rot = base_w[foot_b].to_scale_rotation_translation().1;
            set_world_rotation(skeleton, &mut pose, foot_b, (ankle_q * orig_rot).normalize());
            if let Some(lim) = &limiter {
                lim.clamp(skeleton, base, &mut pose, &leg.joints);
            }
        }
        out_poses[fi] = pose;
    }

    let mut result = stack.clone();
    let changed = write_quality_layer(
        skeleton,
        &mut result,
        QualityOp::SlopeWarp,
        LayerMode::Override,
        &times,
        &base_poses,
        &out_poses,
        true,
        &[],
        serde_json::to_value(cfg).ok(),
    );
    super::replay_downstream_after_direct(skeleton, &mut result, QualityOp::SlopeWarp, &[])?;
    let changed_bones = changed
        .into_iter()
        .filter_map(|b| skeleton.bones.get(b).map(|bone| bone.name.clone()))
        .collect();
    Ok((
        result,
        SlopeWarpOutcome {
            layer_name: SLOPE_LAYER.to_string(),
            slope_deg: cfg.slope_deg,
            max_pelvis_shift_mm: (max_pelvis_shift_m * 1000.0 * 100.0).round() / 100.0,
            changed_bones,
            warnings: Vec::new(),
        },
    ))
}
