//! Unified Motion Quality Polish Engine (W00~W03 + 10 bone-based procedural auto-corrections).
//!
//! Guarantees:
//! - Existing skeleton (bone names, hierarchy, bind pose, weights, mesh, sockets) is untouched.
//! - Original base keys and locked bones are never overwritten; each operation writes to its own
//!   dedicated `"Quality: ..."` Override layer (idempotent re-apply, 1-click global toggle-off).
//! - Child bones never receive spurious local translation or scale keys.
//! - Preview/Apply contract enforces SHA-256 `input_version` matching (ignoring playback time)
//!   so stale previews cannot overwrite newer edits.

pub mod grip;
pub mod metrics;
pub mod procedural;
pub mod stride;
pub mod transition;

use std::collections::{BTreeMap, BTreeSet};

use glam::Vec3;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::clip::Clip;
use crate::hash::sha256;
use crate::ik::{AnatomicalJointLimit, JointLimit};
use crate::io::FbxPreset;
use crate::layer::{AnimLayer, LayerMode, LayerStack};
use crate::mesh::Model;
use crate::motion_ops::AttachedProp;
use crate::physics::BodyCollider;
use crate::pose_tools::find_pelvis_or_root_bone;
use crate::skeleton::{Skeleton, Transform};

pub use grip::{run_weapon_grip, GripWindow, WeaponGripConfig, WeaponGripOutcome, GRIP_LAYER};
pub use metrics::{
    compare_stacks_delivery, measure_balance_excursion, measure_foot_slide, measure_grip_error,
    measure_grip_error_in_clip, measure_transition_angular_velocity, prop_local_ends,
    prop_world_matrix_at, quat_angle_deg, quat_shortest_rotvec, reference_leg_length_m,
    support_polygon_excursion, verify_fbx_roundtrip, verify_fbx_roundtrip_with_stack,
    verify_full_project_roundtrip, verify_project_roundtrip, DeliveryReport, FootContactWindow,
    FootMetricsBundle, MetricRecord, MetricVerdict,
};
pub use procedural::{
    run_active_ragdoll, run_balance, run_breathing, run_hit_reaction, run_look_at,
    run_motion_filter, run_motion_warp, run_procedural_lean, ActiveRagdollConfig,
    ActiveRagdollOutcome, BalanceConfig, BalanceOutcome, BreathingConfig, BreathingOutcome,
    HitReactionConfig, HitReactionOutcome, LookAtConfig, LookAtOutcome, MotionFilterConfig,
    MotionFilterOutcome, MotionWarpConfig, MotionWarpOutcome, ProceduralLeanConfig,
    ProceduralLeanOutcome, ACTIVE_RAGDOLL_LAYER, BALANCE_LAYER, BREATHING_LAYER,
    HIT_REACTION_LAYER, LEAN_LAYER, LOOK_AT_LAYER, MOTION_FILTER_LAYER, MOTION_WARP_LAYER,
};
pub use stride::{
    detect_contacts_hysteresis, run_orientation_warp, run_slope_warp, run_stride_warp,
    ContactDetectConfig, OrientationWarpConfig, OrientationWarpOutcome, SlopeWarpConfig,
    SlopeWarpOutcome, StrideConfig, StrideOutcome, ORIENTATION_LAYER, SLOPE_LAYER, STRIDE_LAYER,
};
pub use transition::{run_transition, TransitionConfig, TransitionOutcome, TRANSITION_LAYER};

/// Prefix shared by every quality-polish layer so global toggle-off touches only quality layers.
pub const QUALITY_LAYER_PREFIX: &str = "Quality: ";

/// Every frame timestamp in `stack`, ending exactly on `duration`.
pub(crate) fn frame_times(stack: &LayerStack) -> Vec<f64> {
    let dur = stack.duration().max(1e-4);
    let fps = stack.fps().max(1.0) as f64;
    let steps = ((dur * fps).round() as usize).max(1);
    (0..=steps)
        .map(|i| if i == steps { dur } else { (i as f64 / fps).min(dur) })
        .collect()
}

pub(crate) fn is_root_or_pelvis(skeleton: &Skeleton, bone: usize, pelvis: Option<usize>) -> bool {
    if Some(bone) == pelvis || skeleton.bones.get(bone).is_some_and(|b| b.parent.is_none()) {
        return true;
    }
    skeleton.bones.get(bone).is_some_and(|b| {
        let n = b.name.to_ascii_lowercase();
        n == "root" || n == "pelvis" || n == "hips" || n == "hip"
    })
}

/// Returns true ONLY for layers owned by the motion quality engine (never user layers).
pub fn is_managed_quality_layer(layer: &AnimLayer) -> bool {
    layer.managed_quality.is_some()
}

pub(crate) fn layer_pipeline_order(layer: &AnimLayer) -> Option<usize> {
    layer
        .managed_quality
        .as_deref()
        .and_then(|s| QualityOp::parse(s).ok())
        .map(QualityOp::pipeline_order)
}

/// Returns a copy of `stack` containing all user layers, `자동 보정`, and managed quality layers
/// strictly upstream of `op` (`pipeline_order < op.pipeline_order()`), removing `op` itself and
/// downstream managed quality layers via reverse `remove_layer` so order dependencies cannot leak.
pub(crate) fn stack_for_op_input(stack: &LayerStack, op: QualityOp) -> LayerStack {
    let mut clean = stack.clone();
    let cutoff = op.pipeline_order();
    let drop_indices: Vec<usize> = clean
        .layers
        .iter()
        .enumerate()
        .filter(|(_, l)| layer_pipeline_order(l).is_some_and(|ord| ord >= cutoff))
        .map(|(i, _)| i)
        .collect();
    for i in drop_indices.into_iter().rev() {
        clean.remove_layer(i);
    }
    clean
}

/// Writes only bones whose pose changed into a dedicated managed quality Override layer at `op`'s
/// canonical pipeline slot. Never touches user layers (even with matching names), preserves the
/// user's `active_layer` selection, respects `locked_bones`, and never writes spurious child
/// translation or scale keys.
#[allow(clippy::too_many_arguments)]
pub(crate) fn write_quality_layer(
    skeleton: &Skeleton,
    stack: &mut LayerStack,
    op: QualityOp,
    mode: LayerMode,
    times: &[f64],
    before: &[Vec<Transform>],
    after: &[Vec<Transform>],
    allow_root_translation: bool,
    locked_bones: &[usize],
    params_snapshot: Option<Value>,
) -> Vec<usize> {
    let prev_active_was_none = stack.active_layer.is_none();
    let old_indices: Vec<usize> = stack
        .layers
        .iter()
        .enumerate()
        .filter(|(_, l)| l.managed_quality.as_deref() == Some(op.as_str()))
        .map(|(i, _)| i)
        .collect();
    let prev_first_idx = old_indices.first().copied();
    let prev_iso = prev_first_idx.and_then(|i| stack.layers[i].enabled_before_isolation);
    let prev_active_was_this = prev_first_idx.is_some() && stack.active_layer == prev_first_idx;
    for i in old_indices.into_iter().rev() {
        stack.remove_layer(i);
    }
    if prev_active_was_none {
        stack.active_layer = None;
    }

    let locked: BTreeSet<usize> = locked_bones.iter().copied().collect();
    let n_bones = skeleton.bones.len();
    let pelvis = find_pelvis_or_root_bone(skeleton);
    let mut changed = BTreeSet::new();
    let mut pos_changed = BTreeSet::new();

    for (b_pose, a_pose) in before.iter().zip(after) {
        for bi in 0..n_bones.min(b_pose.len()).min(a_pose.len()) {
            if locked.contains(&bi) {
                continue;
            }
            let rot_diff = 1.0 - b_pose[bi].rotation.normalize().dot(a_pose[bi].rotation.normalize()).abs();
            let pos_diff = b_pose[bi].translation.distance(a_pose[bi].translation);
            if rot_diff > 1e-7 {
                changed.insert(bi);
            }
            if allow_root_translation && is_root_or_pelvis(skeleton, bi, pelvis) && pos_diff > 1e-5 {
                changed.insert(bi);
                pos_changed.insert(bi);
            }
        }
    }

    if changed.is_empty() {
        return Vec::new();
    }

    let dur = stack.duration();
    let fps = stack.fps();
    let mut clip = Clip::new_empty("layer", dur, fps);
    for (&t, (b_pose, a_pose)) in times.iter().zip(before.iter().zip(after)) {
        for &bi in &changed {
            let tf = a_pose[bi];
            match mode {
                LayerMode::Override => {
                    // Enforce zero spurious local translation/scale on child bones!
                    let t_opt = pos_changed.contains(&bi).then_some(tf.translation);
                    clip.set_bone_key_channels(bi, t, t_opt, Some(tf.rotation.normalize()), None, 1e-6);
                }
                LayerMode::Additive => {
                    let mut dr = (b_pose[bi].rotation.normalize().conjugate()
                        * tf.rotation.normalize())
                    .normalize();
                    if dr.w < 0.0 {
                        dr = -dr;
                    }
                    let t_opt = pos_changed
                        .contains(&bi)
                        .then_some(tf.translation - b_pose[bi].translation);
                    clip.set_bone_key_channels(bi, t, t_opt, Some(dr), None, 1e-6);
                }
            }
        }
    }

    let layer = AnimLayer {
        name: op.layer_name().to_string(),
        mode,
        enabled: true,
        enabled_before_isolation: prev_iso,
        weight: 1.0,
        clip,
        bone_mask: changed.iter().copied().collect(),
        active_range: None,
        weight_keys: Vec::new(),
        is_auto_fix: false,
        managed_quality: Some(op.as_str().to_string()),
        managed_quality_params: params_snapshot,
        managed_replay_cache: None,
        extra_fields: Default::default(),
    };

    let canonical_upper = stack
        .layers
        .iter()
        .position(|l| {
            let check = if prev_first_idx.is_some() { l.enabled } else { true };
            check && layer_pipeline_order(l).is_some_and(|ord| ord > op.pipeline_order())
        })
        .unwrap_or(stack.layers.len());
    let canonical_lower = stack
        .layers
        .iter()
        .rposition(|l| {
            let check = if prev_first_idx.is_some() { l.enabled } else { true };
            check && layer_pipeline_order(l).is_some_and(|ord| ord < op.pipeline_order())
        })
        .map_or(0, |i| i + 1);
    let insert_idx = if let Some(prev_i) = prev_first_idx {
        let clamped = prev_i.min(stack.layers.len());
        if clamped >= canonical_lower && clamped <= canonical_upper {
            clamped
        } else {
            canonical_upper
        }
    } else {
        canonical_upper
    };
    stack.layers.insert(insert_idx, layer);
    if prev_active_was_this {
        stack.active_layer = Some(insert_idx);
    } else if !prev_active_was_none {
        if let Some(a) = stack.active_layer {
            if a >= insert_idx {
                stack.active_layer = Some(a + 1);
            }
        }
    }

    changed.into_iter().collect()
}

/// Mutes ONLY managed quality layers (`enabled = false`) without touching user layers or `"자동 보정"`.
/// Returns how many managed quality layers exist and how many changed state.
pub fn mute_quality_layers(stack: &mut LayerStack) -> (usize, usize) {
    let mut total = 0usize;
    let mut toggled = 0usize;
    for l in &mut stack.layers {
        if is_managed_quality_layer(l) {
            total += 1;
            if l.enabled {
                l.enabled = false;
                toggled += 1;
            }
        }
    }
    (total, toggled)
}

/// Safely enables or disables all managed quality layers without touching user layers or `"자동 보정"`.
/// Disabling (`enabled == false`) mutes layers directly; enabling (`enabled == true`) replays and
/// re-validates every reactivated layer against the current skeleton, props, and colliders, failing
/// closed (leaving `stack` unchanged) if any gate fails.
#[allow(clippy::too_many_arguments)]
pub fn set_quality_layers_enabled(
    skeleton: &Skeleton,
    stack: &mut LayerStack,
    props: &[AttachedProp],
    colliders: &[BodyCollider],
    default_apply_limits: bool,
    clip_index: Option<usize>,
    enabled: bool,
) -> Result<(usize, usize), String> {
    if enabled {
        reactivate_managed_quality_layers(
            skeleton,
            stack,
            props,
            colliders,
            default_apply_limits,
            clip_index,
            None,
        )
    } else {
        Ok(mute_quality_layers(stack))
    }
}

/// Re-enables muted managed quality layers (all muted managed layers when `target_indices` is
/// `None`, or the specified layer indices) by replaying them in canonical pipeline order against
/// the current clip, props, and colliders. Fails closed (leaving `stack` unchanged) if any
/// replayed layer lacks saved params or fails its quality gate.
#[allow(clippy::too_many_arguments)]
pub fn reactivate_managed_quality_layers(
    skeleton: &Skeleton,
    stack: &mut LayerStack,
    props: &[AttachedProp],
    colliders: &[BodyCollider],
    default_apply_limits: bool,
    clip_index: Option<usize>,
    target_indices: Option<&[usize]>,
) -> Result<(usize, usize), String> {
    let total = stack.layers.iter().filter(|l| is_managed_quality_layer(l)).count();
    let mut to_enable: Vec<(usize, QualityOp, Value)> = Vec::new();
    for (li, l) in stack.layers.iter().enumerate() {
        if let Some(targets) = target_indices {
            if !targets.contains(&li) {
                continue;
            }
        }
        if !l.enabled {
            if let Some(dop) = l.managed_quality.as_deref().and_then(|s| QualityOp::parse(s).ok()) {
                let dparams = l.managed_quality_params.clone().ok_or_else(|| {
                    format!(
                        "보정 레이어 '{}'의 재계산 설정이 비어 있어 안전하게 다시 켤 수 없습니다.",
                        l.name
                    )
                })?;
                to_enable.push((dop.pipeline_order(), dop, dparams));
            }
        }
    }
    if to_enable.is_empty() {
        return Ok((total, 0));
    }
    to_enable.sort_by_key(|(ord, ..)| *ord);
    let toggled = to_enable.len();
    let mut working = stack.clone();
    for (_, dop, dparams) in to_enable {
        let (mut next_stack, rep) = execute_quality_from_json_in_clip(
            skeleton,
            &working,
            props,
            colliders,
            dop,
            &dparams,
            default_apply_limits,
            clip_index,
        )?;
        if rep.get("passed").and_then(Value::as_bool) == Some(false) {
            let reasons: Vec<&str> = rep
                .get("failure_reasons")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            let detail = if reasons.is_empty() {
                "품질 기준 미달".to_string()
            } else {
                reasons.join("; ")
            };
            return Err(format!(
                "보정 레이어 '{}' 재활성화 차단(현재 동작·장비에서 재계산 실패): {detail}",
                dop.layer_name()
            ));
        }
        if rep.get("noop").and_then(Value::as_bool) == Some(true) {
            // Current clip needs no offset from this op: clear any stale cached keys and enable cleanly.
            if let Some(l) = next_stack
                .layers
                .iter_mut()
                .find(|l| l.managed_quality.as_deref() == Some(dop.as_str()))
            {
                l.clip.tracks.clear();
                l.bone_mask.clear();
                l.enabled = true;
            }
        }
        working = next_stack;
    }
    *stack = working;
    Ok((total, toggled))
}

/// Recomputes and validates all currently-enabled managed quality layers on `candidate` whose
/// effective upstream input changed relative to `before` (including newly-enabled managed layers
/// AND already-enabled managed layers whose upstream user or managed layer changed `enabled` or
/// `weight`). Returns `Ok(true)` if any managed quality layer was replayed, `Ok(false)` if none
/// was affected, or `Err(reason)` when a gate or missing config blocks the change.
#[allow(clippy::too_many_arguments)]
pub fn sync_affected_quality_layers(
    skeleton: Option<&Skeleton>,
    before: &LayerStack,
    candidate: &mut LayerStack,
    props: &[AttachedProp],
    colliders: &[BodyCollider],
    default_apply_limits: bool,
    clip_index: Option<usize>,
) -> Result<bool, String> {
    let mut min_affected_ord: Option<usize> = None;
    let mut bump = |ord: usize| {
        min_affected_ord = Some(min_affected_ord.map_or(ord, |cur| cur.min(ord)));
    };
    let n = before.layers.len().max(candidate.layers.len());
    for i in 0..n {
        let bl = before.layers.get(i);
        let cl = candidate.layers.get(i);
        let changed = match (bl, cl) {
            (Some(b), Some(c)) => {
                b.enabled != c.enabled
                    || ((b.enabled || c.enabled)
                        && (b.weight.to_bits() != c.weight.to_bits()
                            || b.mode != c.mode
                            || b.bone_mask != c.bone_mask
                            || b.active_range != c.active_range
                            || b.weight_keys != c.weight_keys
                            || b.managed_quality != c.managed_quality
                            || b.clip != c.clip))
            }
            (Some(b), None) => b.enabled,
            (None, Some(c)) => c.enabled,
            (None, None) => false,
        };
        if !changed {
            continue;
        }
        let ord_b = bl.and_then(layer_pipeline_order);
        let ord_c = cl.and_then(layer_pipeline_order);
        match (ord_b, ord_c) {
            (Some(ob), Some(oc)) => bump(ob.min(oc)),
            (Some(ob), None) if cl.is_none() => bump(ob),
            (None, Some(oc)) if bl.is_none() => bump(oc),
            _ => bump(0),
        }
    }
    let Some(cutoff) = min_affected_ord else {
        return Ok(false);
    };

    let mut to_replay: Vec<(usize, QualityOp, Value)> = Vec::new();
    for l in &candidate.layers {
        if !l.enabled {
            continue;
        }
        let Some(dop) = l.managed_quality.as_deref().and_then(|s| QualityOp::parse(s).ok()) else {
            continue;
        };
        if dop.pipeline_order() >= cutoff {
            let dparams = l.managed_quality_params.clone().ok_or_else(|| {
                format!(
                    "보정 레이어 '{}'의 재계산 설정이 비어 있어 안전하게 재계산할 수 없습니다.",
                    l.name
                )
            })?;
            to_replay.push((dop.pipeline_order(), dop, dparams));
        }
    }
    if to_replay.is_empty() {
        return Ok(false);
    }
    to_replay.sort_by_key(|(ord, ..)| *ord);
    let skel = skeleton.ok_or_else(|| "로드된 모델이 없습니다.".to_string())?;

    let mut working = candidate.clone();
    for (_, dop, dparams) in to_replay {
        let (mut next_stack, rep) = execute_quality_from_json_in_clip(
            skel,
            &working,
            props,
            colliders,
            dop,
            &dparams,
            default_apply_limits,
            clip_index,
        )?;
        if rep.get("passed").and_then(Value::as_bool) == Some(false) {
            let reasons: Vec<&str> = rep
                .get("failure_reasons")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            let detail = if reasons.is_empty() {
                "품질 기준 미달".to_string()
            } else {
                reasons.join("; ")
            };
            return Err(format!(
                "보정 레이어 '{}' 재계산 차단(현재 레이어 조합에서 품질 기준 미달): {detail}",
                dop.layer_name()
            ));
        }
        if rep.get("noop").and_then(Value::as_bool) == Some(true) {
            if let Some(l) = next_stack
                .layers
                .iter_mut()
                .find(|l| l.managed_quality.as_deref() == Some(dop.as_str()))
            {
                l.clip.tracks.clear();
                l.bone_mask.clear();
                l.enabled = true;
            }
            working = next_stack;
            continue;
        }
        working = next_stack;
        // Non-noop `execute_quality_from_json_in_clip` already replayed all enabled downstream layers.
        break;
    }
    *candidate = working;
    Ok(true)
}

/// Applies `LayerStack::isolate(false, action)` on a copy of `stack`, replaying and validating
/// all currently-enabled managed quality layers whose effective input changed (newly enabled OR
/// already enabled downstream of a toggled user/managed layer). Returns `Ok(Some((next, replayed)))`
/// if isolation changed and passed all gates, `Ok(None)` if `isolate` made no change, or `Err(reason)`
/// leaving caller's `stack` untouched.
#[allow(clippy::too_many_arguments)]
pub fn isolate_layers_checked(
    skeleton: Option<&Skeleton>,
    stack: &LayerStack,
    props: &[AttachedProp],
    colliders: &[BodyCollider],
    default_apply_limits: bool,
    clip_index: Option<usize>,
    action: crate::layer::Isolation,
) -> Result<Option<(LayerStack, bool)>, String> {
    let mut candidate = stack.clone();
    if !candidate.isolate(false, action) {
        return Ok(None);
    }
    let replayed = sync_affected_quality_layers(
        skeleton,
        stack,
        &mut candidate,
        props,
        colliders,
        default_apply_limits,
        clip_index,
    )?;
    Ok(Some((candidate, replayed)))
}

/// Lists all managed quality layers in `stack` as `(name, enabled, weight)`.
pub fn quality_layers_summary(stack: &LayerStack) -> Vec<(String, bool, f32)> {
    stack
        .layers
        .iter()
        .filter(|l| is_managed_quality_layer(l))
        .map(|l| (l.name.clone(), l.enabled, l.weight))
        .collect()
}

/// Removes ONLY managed quality layers from `stack` in reverse index order via `remove_layer`,
/// preserving user layers and keeping `active_layer` valid on the user's active layer.
pub fn clear_quality_layers(stack: &mut LayerStack) -> usize {
    let indices: Vec<usize> = stack
        .layers
        .iter()
        .enumerate()
        .filter(|(_, l)| is_managed_quality_layer(l))
        .map(|(i, _)| i)
        .collect();
    let count = indices.len();
    for i in indices.into_iter().rev() {
        stack.remove_layer(i);
    }
    count
}

/// Full normalized inputs fingerprinted for preview/apply `input_version` matching (excludes `play_time`).
pub struct QualityVersionInput<'a> {
    pub room_name: &'a str,
    pub clip_index: usize,
    pub skeleton: &'a Skeleton,
    pub stack: &'a LayerStack,
    pub props: &'a [AttachedProp],
    pub colliders: &'a [BodyCollider],
    pub ik_limits: bool,
    pub joint_limits: &'a BTreeMap<String, JointLimit>,
    pub anatomical_joint_limits: &'a BTreeMap<String, AnatomicalJointLimit>,
    pub operation: &'a str,
    pub params: &'a Value,
}

/// Computes a deterministic SHA-256 fingerprint of the full editing state (excluding `play_time`).
/// Covers room ID, clip index, skeleton rest/bind transforms, full layer stack, full prop
/// transforms/grips/blade/tip/tracks, colliders, joint-limit settings, and normalized operation params.
pub fn compute_input_version(input: &QualityVersionInput<'_>) -> String {
    let skel_summary: Vec<Value> = input
        .skeleton
        .bones
        .iter()
        .map(|b| {
            json!({
                "name": b.name,
                "parent": b.parent,
                "rest_t": b.rest_local.translation.to_array(),
                "rest_r": b.rest_local.rotation.to_array(),
                "rest_s": b.rest_local.scale.to_array(),
                "inv_bind": b.inverse_bind.to_cols_array(),
            })
        })
        .collect();
    let prop_summary: Vec<Value> = input
        .props
        .iter()
        .map(|p| {
            let (bounds_lo, bounds_hi) = p.model.compute_bounds();
            let (tip_local, butt_local) = prop_local_ends(p);
            let blade_spec = crate::motion_ops::blade_edge_spec(p)
                .map(|(dir, dbl)| (dir.to_array(), dbl));
            let mut geom_hash: u64 = 0xcbf29ce484222325;
            let mut vert_count: usize = 0;
            let mut idx_count: usize = 0;
            let mut prim_bounds: Vec<([f32; 3], [f32; 3])> = Vec::with_capacity(p.model.primitives.len());
            for prim in &p.model.primitives {
                vert_count += prim.vertices.len();
                idx_count += prim.indices.len();
                let mut plo = Vec3::splat(f32::INFINITY);
                let mut phi = Vec3::splat(f32::NEG_INFINITY);
                for v in &prim.vertices {
                    let vp = Vec3::from_array(v.position);
                    plo = plo.min(vp);
                    phi = phi.max(vp);
                    for c in v.position {
                        geom_hash ^= c.to_bits() as u64;
                        geom_hash = geom_hash.wrapping_mul(0x100000001b3);
                    }
                }
                for &ix in &prim.indices {
                    geom_hash ^= ix as u64;
                    geom_hash = geom_hash.wrapping_mul(0x100000001b3);
                }
                if plo.x.is_finite() {
                    prim_bounds.push((plo.to_array(), phi.to_array()));
                }
            }
            json!({
                "name": p.name,
                "source": p.source,
                "socket_bone": p.socket_bone,
                "visible": p.visible,
                "offset_t": p.local_offset.translation.to_array(),
                "offset_r": p.local_offset.rotation.to_array(),
                "offset_s": p.local_offset.scale.to_array(),
                "grip_local_pos": p.grip_local_pos.to_array(),
                "blade_edge_local": p.blade_edge_local.map(|v| v.to_array()),
                "double_edged": p.double_edged,
                "tip_end": p.tip_end.map(|v| v.to_array()),
                "grip_range": p.grip_range,
                "bone_poses": p.bone_poses,
                "tracks": p.tracks,
                "bounds_lo": bounds_lo.to_array(),
                "bounds_hi": bounds_hi.to_array(),
                "prim_bounds": prim_bounds,
                "tip_local": tip_local.to_array(),
                "butt_local": butt_local.to_array(),
                "blade_spec": blade_spec,
                "prim_count": p.model.primitives.len(),
                "vert_count": vert_count,
                "idx_count": idx_count,
                "geom_hash": geom_hash,
            })
        })
        .collect();
    // Strip mode, expected_version, and scene from params so preview and apply share identical fingerprints.
    let mut norm_params = input.params.clone();
    if let Some(obj) = norm_params.as_object_mut() {
        obj.remove("mode");
        obj.remove("expected_version");
        obj.remove("scene");
    }
    let payload = json!({
        "room": input.room_name,
        "clip_index": input.clip_index,
        "skeleton": skel_summary,
        "stack": input.stack,
        "props": prop_summary,
        "colliders": input.colliders,
        "ik_limits": input.ik_limits,
        "joint_limits": input.joint_limits,
        "anatomical_joint_limits": input.anatomical_joint_limits,
        "operation": input.operation,
        "params": norm_params,
    });
    let bytes = serde_json::to_vec(&payload).unwrap_or_default();
    sha256(&bytes)
}

/// Supported operation identifiers for the unified `motion_quality` contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QualityOp {
    Transition,
    Stride,
    Grip,
    MotionWarp,
    OrientationWarp,
    SlopeWarp,
    Leaning,
    HitReaction,
    ActiveRagdoll,
    LookAt,
    MotionFilter,
    Balance,
    Breathing,
}

impl QualityOp {
    pub fn parse(s: &str) -> Result<Self, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "transition" | "inertialization" => Ok(Self::Transition),
            "stride" | "stride_warp" => Ok(Self::Stride),
            "grip" | "weapon_grip" => Ok(Self::Grip),
            "motion_warp" => Ok(Self::MotionWarp),
            "orientation_warp" => Ok(Self::OrientationWarp),
            "slope_warp" => Ok(Self::SlopeWarp),
            "leaning" | "lean" => Ok(Self::Leaning),
            "hit_reaction" => Ok(Self::HitReaction),
            "active_ragdoll" => Ok(Self::ActiveRagdoll),
            "look_at" | "aim_offset" => Ok(Self::LookAt),
            "motion_filter" | "one_euro" => Ok(Self::MotionFilter),
            "balance" | "com_balance" => Ok(Self::Balance),
            "breathing" => Ok(Self::Breathing),
            other => Err(format!("알 수 없는 동작 품질 작업입니다: '{other}'")),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Transition => "transition",
            Self::Stride => "stride",
            Self::Grip => "grip",
            Self::MotionWarp => "motion_warp",
            Self::OrientationWarp => "orientation_warp",
            Self::SlopeWarp => "slope_warp",
            Self::Leaning => "leaning",
            Self::HitReaction => "hit_reaction",
            Self::ActiveRagdoll => "active_ragdoll",
            Self::LookAt => "look_at",
            Self::MotionFilter => "motion_filter",
            Self::Balance => "balance",
            Self::Breathing => "breathing",
        }
    }

    pub fn tool_name(self) -> &'static str {
        match self {
            Self::Transition => "inertialize_transition",
            Self::Stride => "warp_stride",
            Self::Grip => "bake_weapon_grip_inertia",
            Self::MotionWarp => "warp_motion_target",
            Self::OrientationWarp => "warp_orientation",
            Self::SlopeWarp => "warp_slope",
            Self::Leaning => "apply_procedural_lean",
            Self::HitReaction => "generate_hit_reaction",
            Self::ActiveRagdoll => "bake_active_ragdoll",
            Self::LookAt => "apply_look_at",
            Self::MotionFilter => "filter_motion_noise",
            Self::Balance => "balance_center_of_mass",
            Self::Breathing => "apply_breathing_layer",
        }
    }

    pub fn from_tool_name(name: &str) -> Option<Self> {
        match name {
            "inertialize_transition" => Some(Self::Transition),
            "warp_stride" => Some(Self::Stride),
            "bake_weapon_grip_inertia" => Some(Self::Grip),
            "warp_motion_target" => Some(Self::MotionWarp),
            "warp_orientation" => Some(Self::OrientationWarp),
            "warp_slope" => Some(Self::SlopeWarp),
            "apply_procedural_lean" => Some(Self::Leaning),
            "generate_hit_reaction" => Some(Self::HitReaction),
            "bake_active_ragdoll" => Some(Self::ActiveRagdoll),
            "apply_look_at" => Some(Self::LookAt),
            "filter_motion_noise" => Some(Self::MotionFilter),
            "balance_center_of_mass" => Some(Self::Balance),
            "apply_breathing_layer" => Some(Self::Breathing),
            _ => None,
        }
    }

    pub fn layer_name(self) -> &'static str {
        match self {
            Self::Transition => TRANSITION_LAYER,
            Self::Stride => STRIDE_LAYER,
            Self::Grip => GRIP_LAYER,
            Self::MotionWarp => MOTION_WARP_LAYER,
            Self::OrientationWarp => ORIENTATION_LAYER,
            Self::SlopeWarp => SLOPE_LAYER,
            Self::Leaning => LEAN_LAYER,
            Self::HitReaction => HIT_REACTION_LAYER,
            Self::ActiveRagdoll => ACTIVE_RAGDOLL_LAYER,
            Self::LookAt => LOOK_AT_LAYER,
            Self::MotionFilter => MOTION_FILTER_LAYER,
            Self::Balance => BALANCE_LAYER,
            Self::Breathing => BREATHING_LAYER,
        }
    }

    /// Canonical execution & stacking order so upstream edits automatically replay contact-locking
    /// layers (`Stride`, `Grip`) and applying operations in any order converges identically.
    pub fn pipeline_order(self) -> usize {
        match self {
            Self::Transition => 0,
            Self::MotionWarp => 1,
            Self::OrientationWarp => 2,
            Self::SlopeWarp => 3,
            Self::Leaning => 4,
            Self::HitReaction => 5,
            Self::ActiveRagdoll => 6,
            Self::LookAt => 7,
            Self::MotionFilter => 8,
            Self::Balance => 9,
            Self::Breathing => 10,
            Self::Stride => 11,
            Self::Grip => 12,
        }
    }

    pub fn label_ko(self) -> &'static str {
        match self {
            Self::Transition => "전환 관성 (Inertialization)",
            Self::Stride => "접촉 유지 보폭 조절",
            Self::Grip => "무기 관성 + 양손 파지 복원",
            Self::MotionWarp => "목표 위치 맞춤 (Motion Warping)",
            Self::OrientationWarp => "이동 방향 하체 회전 (Orientation)",
            Self::SlopeWarp => "경사면 다리 맞춤 (Slope)",
            Self::Leaning => "가감속·회전 몸 기울기 (Leaning)",
            Self::HitReaction => "피격 반동 자동 생성 (Hit Reaction)",
            Self::ActiveRagdoll => "물리 자세 버티기 (Active Ragdoll)",
            Self::LookAt => "시선·조준 맞추기 (Look At / Aim)",
            Self::MotionFilter => "속도 맞춤 떨림 제거 (One-Euro)",
            Self::Balance => "무게중심 균형 맞추기 (Balance)",
            Self::Breathing => "독립 호흡·미세 흔들림 (Breathing)",
        }
    }

    pub fn label_en(self) -> &'static str {
        match self {
            Self::Transition => "Inertialization",
            Self::Stride => "Stride Warping",
            Self::Grip => "Weapon Inertia & Grip",
            Self::MotionWarp => "Motion Warping",
            Self::OrientationWarp => "Orientation Warping",
            Self::SlopeWarp => "Slope Warping",
            Self::Leaning => "Procedural Leaning",
            Self::HitReaction => "Procedural Hit Reaction",
            Self::ActiveRagdoll => "Active Ragdoll (PD)",
            Self::LookAt => "Look At / Aim Offset",
            Self::MotionFilter => "One-Euro Motion Filter",
            Self::Balance => "CoM Balance",
            Self::Breathing => "Procedural Breathing",
        }
    }
}

/// Resolves an array of bone names or indices from JSON into validated bone indices.
pub fn parse_bone_list(skeleton: &Skeleton, val: Option<&Value>, field: &str) -> Result<Vec<usize>, String> {
    let Some(v) = val else { return Ok(Vec::new()) };
    if v.is_null() {
        return Ok(Vec::new());
    }
    let arr = v
        .as_array()
        .ok_or_else(|| format!("{field}은(는) 본 이름 또는 번호 배열이어야 합니다."))?;
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        if let Some(idx) = item.as_u64() {
            let i = idx as usize;
            if i >= skeleton.bones.len() {
                return Err(format!("{field}: 존재하지 않는 본 인덱스 {i}"));
            }
            out.push(i);
        } else if let Some(name) = item.as_str() {
            let i = skeleton
                .find_bone_by_name(name)
                .ok_or_else(|| format!("{field}: 존재하지 않는 본 이름 '{name}'"))?;
            out.push(i);
        } else {
            return Err(format!("{field}: 본 이름(문자열) 또는 인덱스(정수)가 필요합니다."));
        }
    }
    Ok(out)
}

pub fn parse_optional_bone(skeleton: &Skeleton, val: Option<&Value>, field: &str) -> Result<Option<usize>, String> {
    let Some(v) = val else { return Ok(None) };
    if v.is_null() {
        return Ok(None);
    }
    if let Some(idx) = v.as_u64() {
        let i = idx as usize;
        if i >= skeleton.bones.len() {
            return Err(format!("{field}: 존재하지 않는 본 인덱스 {i}"));
        }
        return Ok(Some(i));
    }
    if let Some(name) = v.as_str() {
        if name.trim().is_empty() {
            return Ok(None);
        }
        let i = skeleton
            .find_bone_by_name(name)
            .ok_or_else(|| format!("{field}: 존재하지 않는 본 이름 '{name}'"))?;
        return Ok(Some(i));
    }
    Err(format!("{field}: 본 이름 또는 인덱스가 필요합니다."))
}

fn parse_vec3(val: Option<&Value>, default: [f32; 3], field: &str) -> Result<[f32; 3], String> {
    let Some(v) = val else { return Ok(default) };
    if v.is_null() {
        return Ok(default);
    }
    let a = v
        .as_array()
        .filter(|a| a.len() == 3)
        .ok_or_else(|| format!("{field}은(는) [x, y, z] 3원소 배열이어야 합니다."))?;
    let mut out = [0.0_f32; 3];
    for i in 0..3 {
        let n = a[i]
            .as_f64()
            .ok_or_else(|| format!("{field}[{i}]은(는) 숫자여야 합니다."))?;
        if !n.is_finite() {
            return Err(format!("{field}[{i}]은(는) 유한한 숫자여야 합니다."));
        }
        out[i] = n as f32;
    }
    Ok(out)
}

fn parse_ranges(val: Option<&Value>, field: &str) -> Result<Vec<(f64, f64)>, String> {
    let Some(v) = val else { return Ok(Vec::new()) };
    if v.is_null() {
        return Ok(Vec::new());
    }
    let arr = v
        .as_array()
        .ok_or_else(|| format!("{field}은(는) [[start, end], ...] 배열이어야 합니다."))?;
    let mut out = Vec::with_capacity(arr.len());
    for pair in arr {
        let p = pair
            .as_array()
            .filter(|a| a.len() == 2)
            .ok_or_else(|| format!("{field}의 각 항목은 [start, end] 2원소여야 합니다."))?;
        let s = p[0].as_f64().ok_or_else(|| format!("{field}: 시작 시각이 숫자가 아닙니다."))?;
        let e = p[1].as_f64().ok_or_else(|| format!("{field}: 끝 시각이 숫자가 아닙니다."))?;
        if !s.is_finite() || !e.is_finite() || e <= s {
            return Err(format!("{field}: 구간 [{s}, {e}]가 올바르지 않습니다."));
        }
        out.push((s, e));
    }
    Ok(out)
}

fn opt_f64(p: &Value, key: &str) -> Result<Option<f64>, String> {
    match p.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => {
            let n = v
                .as_f64()
                .ok_or_else(|| format!("{key}은(는) 숫자여야 합니다."))?;
            if !n.is_finite() {
                return Err(format!("{key}은(는) 유한한 숫자여야 합니다."));
            }
            Ok(Some(n))
        }
    }
}

fn opt_f32(p: &Value, key: &str, default: f32) -> Result<f32, String> {
    Ok(opt_f64(p, key)?.map_or(default, |v| v as f32))
}

fn opt_bool(p: &Value, key: &str, default: bool) -> Result<bool, String> {
    match p.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(v) => v
            .as_bool()
            .ok_or_else(|| format!("{key}은(는) 불리언(true/false)이어야 합니다.")),
    }
}

fn opt_usize(p: &Value, key: &str) -> Result<Option<usize>, String> {
    match p.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_u64()
            .map(|n| Some(n as usize))
            .ok_or_else(|| format!("{key}은(는) 0 이상의 정수여야 합니다.")),
    }
}

fn opt_str<'a>(p: &'a Value, key: &str) -> Result<Option<&'a str>, String> {
    match p.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_str()
            .map(Some)
            .ok_or_else(|| format!("{key}은(는) 문자열이어야 합니다.")),
    }
}

fn opt_array<'a>(p: &'a Value, key: &str) -> Result<Option<&'a Vec<Value>>, String> {
    match p.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_array()
            .map(Some)
            .ok_or_else(|| format!("{key}은(는) 배열이어야 합니다.")),
    }
}

fn opt_object<'a>(p: &'a Value, key: &str) -> Result<Option<&'a Value>, String> {
    match p.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) if v.is_object() => Ok(Some(v)),
        Some(_) => Err(format!("{key}은(는) JSON 객체여야 합니다.")),
    }
}

fn parse_prop_selector_params(params: &Value) -> Result<(Option<usize>, Option<String>), String> {
    let has_pi = params.get("prop_index").is_some_and(|v| !v.is_null());
    let has_pn = params.get("prop_name").is_some_and(|v| !v.is_null());
    let has_pid = params.get("prop_id").is_some_and(|v| !v.is_null());
    if usize::from(has_pi) + usize::from(has_pn) + usize::from(has_pid) > 1 {
        return Err("prop_index, prop_name, prop_id 중 하나만 지정할 수 있습니다.".to_string());
    }
    if has_pi {
        return Ok((opt_usize(params, "prop_index")?, None));
    }
    if has_pn {
        let name = opt_str(params, "prop_name")?
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| "prop_name은 비어 있지 않은 문자열이어야 합니다.".to_string())?;
        return Ok((None, Some(name.to_string())));
    }
    if let Some(pid) = params.get("prop_id").filter(|v| !v.is_null()) {
        if let Some(idx) = pid.as_u64() {
            return Ok((Some(idx as usize), None));
        }
        if let Some(name) = pid.as_str().filter(|s| !s.trim().is_empty()) {
            return Ok((None, Some(name.to_string())));
        }
        return Err(format!("prop_id는 0 이상의 정수 또는 비어 있지 않은 문자열이어야 합니다: {pid}"));
    }
    Ok((None, None))
}

fn validate_raw_grip_windows(params: &Value, clip_dur: f64) -> Result<Option<&Vec<Value>>, String> {
    let Some(arr) = opt_array(params, "grip_windows")? else {
        return Ok(None);
    };
    for (wi, w) in arr.iter().enumerate() {
        if !w.is_object() {
            return Err(format!("grip_windows[{wi}]은(는) JSON 객체여야 합니다."));
        }
        let s = opt_f64(w, "start_s")?
            .ok_or_else(|| format!("grip_windows[{wi}] 항목에 start_s가 필요합니다."))?;
        let e = opt_f64(w, "end_s")?
            .ok_or_else(|| format!("grip_windows[{wi}] 항목에 end_s가 필요합니다."))?;
        if !s.is_finite() || !e.is_finite() || s < 0.0 || e <= s || e > clip_dur + 1e-5 {
            return Err(format!(
                "grip_windows[{wi}]: 파지 구간 [{s}, {e}]가 클립 길이(0~{clip_dur:.3}s)를 벗어나거나 올바르지 않습니다."
            ));
        }
        if let Some(blend) = opt_f64(w, "blend_s")? {
            if blend < 0.0 {
                return Err(format!("grip_windows[{wi}].blend_s는 0 이상이어야 합니다."));
            }
        }
        if w.get("prop_local_start").is_some_and(|x| !x.is_null()) {
            let _ = parse_vec3(w.get("prop_local_start"), [0.0; 3], "prop_local_start")?;
        }
        if w.get("prop_local_end").is_some_and(|x| !x.is_null()) {
            let _ = parse_vec3(w.get("prop_local_end"), [0.0; 3], "prop_local_end")?;
        }
    }
    Ok(Some(arr))
}

fn strip_locked_from_managed_layer(
    skeleton: &Skeleton,
    stack: &mut LayerStack,
    op: QualityOp,
    locked_bones: &[usize],
    report: &mut Value,
) {
    if locked_bones.is_empty() {
        return;
    }
    let locked: BTreeSet<usize> = locked_bones.iter().copied().collect();
    if let Some(li) = stack
        .layers
        .iter()
        .position(|l| l.managed_quality.as_deref() == Some(op.as_str()))
    {
        stack.layers[li].bone_mask.retain(|b| !locked.contains(b));
        stack.layers[li].clip.tracks.retain(|tr| !locked.contains(&tr.bone_index));
        if stack.layers[li].clip.tracks.is_empty() {
            stack.remove_layer(li);
        }
    }
    let locked_names: BTreeSet<&str> = locked_bones
        .iter()
        .filter_map(|&b| skeleton.bones.get(b).map(|bone| bone.name.as_str()))
        .collect();
    if let Some(arr) = report.get_mut("changed_bones").and_then(Value::as_array_mut) {
        arr.retain(|v| v.as_str().is_none_or(|n| !locked_names.contains(n)));
    }
}

fn store_managed_params(stack: &mut LayerStack, op: QualityOp, params: &Value) {
    let mut clean_p = params.clone();
    if let Some(obj) = clean_p.as_object_mut() {
        obj.remove("mode");
        obj.remove("expected_version");
        obj.remove("scene");
    }
    if let Some(layer) = stack
        .layers
        .iter_mut()
        .find(|l| l.managed_quality.as_deref() == Some(op.as_str()))
    {
        layer.managed_quality_params = Some(clean_p);
    }
}

/// Replays ALL enabled downstream managed layers (`pipeline_order > op`) after a direct Rust call
/// (e.g. `run_transition` or `run_hit_reaction` called on a stack with `Quality: Weapon Grip`) so
/// direct Rust calls share canonical order invariance and fail-closed gates. Returns `Err` if a
/// downstream managed layer cannot be replayed (missing config or prop context after reload) or fails its gate.
pub(crate) fn replay_downstream_after_direct(
    skeleton: &Skeleton,
    stack: &mut LayerStack,
    op: QualityOp,
    caller_locked_bones: &[usize],
) -> Result<(), String> {
    let mut downstream: Vec<(usize, QualityOp, Value, Option<crate::layer::QualityReplayCache>, AnimLayer)> =
        Vec::new();
    for l in &stack.layers {
        if !l.enabled {
            continue;
        }
        let Some(dop) = l.managed_quality.as_deref().and_then(|s| QualityOp::parse(s).ok()) else {
            continue;
        };
        if dop.pipeline_order() > op.pipeline_order() {
            let params = l.managed_quality_params.clone().ok_or_else(|| {
                format!(
                    "하위 보정 레이어 '{}'의 재계산 설정이 없어 직접 호출을 중단했습니다.",
                    l.name
                )
            })?;
            downstream.push((
                dop.pipeline_order(),
                dop,
                params,
                l.managed_replay_cache.clone(),
                l.clone(),
            ));
        }
    }
    if downstream.is_empty() {
        return Ok(());
    }
    downstream.sort_by_key(|(ord, ..)| *ord);
    let locked_set: BTreeSet<usize> = caller_locked_bones.iter().copied().collect();

    // Strip downstream layers temporarily from a working stack so replayed ops don't recurse infinitely.
    let mut working = stack.clone();
    let cutoff = op.pipeline_order();
    let drop_idx: Vec<usize> = working
        .layers
        .iter()
        .enumerate()
        .filter(|(_, l)| layer_pipeline_order(l).is_some_and(|ord| ord > cutoff))
        .map(|(i, _)| i)
        .collect();
    for i in drop_idx.into_iter().rev() {
        working.remove_layer(i);
    }
    // Keep disabled downstream layers intact.
    for l in &stack.layers {
        if !l.enabled && layer_pipeline_order(l).is_some_and(|ord| ord > cutoff) {
            working.layers.push(l.clone());
        }
    }

    for (_, dop, mut params, cache, pre_layer) in downstream {
        if !caller_locked_bones.is_empty() {
            if let Some(obj) = params.as_object_mut() {
                let mut merged = parse_bone_list(skeleton, obj.get("locked_bones"), "locked_bones")
                    .unwrap_or_default();
                for &b in caller_locked_bones {
                    if !merged.contains(&b) {
                        merged.push(b);
                    }
                }
                obj.insert("locked_bones".into(), json!(merged));
            }
        }
        let before_this = working.clone();
        if dop == QualityOp::Grip {
            let rc = cache.ok_or_else(|| {
                "저장 후 다시 불러온 Quality: Weapon Grip 레이어는 장비 문맥이 없어 직접 Rust 호출로 재계산할 수 없습니다. execute_quality_from_json 또는 세션 RPC를 사용하세요."
                    .to_string()
            })?;
            let (mut next, rep) = execute_single_quality_from_json(
                skeleton,
                &working,
                &rc.0.props,
                &rc.0.colliders,
                QualityOp::Grip,
                &params,
                true,
                None,
            )?;
            restore_locked_tracks_from_pre_layer(&mut next, dop, &pre_layer, &locked_set);
            if let Some(layer) = next
                .layers
                .iter_mut()
                .find(|l| l.managed_quality.as_deref() == Some(QualityOp::Grip.as_str()))
            {
                if layer.managed_replay_cache.is_none() {
                    layer.managed_replay_cache = Some(rc.clone());
                }
            }
            if !caller_locked_bones.is_empty() {
                let gcfg: WeaponGripConfig = serde_json::from_value(params.clone())
                    .map_err(|e| format!("Grip 재검증 설정 파싱 실패: {e}"))?;
                let (ok, reasons) = grip::verify_grip_gates_on_stack(
                    skeleton,
                    &before_this,
                    &next,
                    &rc.0.props,
                    &rc.0.colliders,
                    &gcfg,
                )?;
                if !ok {
                    return Err(format!(
                        "하위 보정 grip 재계산 실패: {}",
                        reasons.join(" / ")
                    ));
                }
            } else if rep.get("passed").and_then(Value::as_bool) == Some(false) {
                let reasons: Vec<&str> = rep["failure_reasons"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .collect();
                return Err(format!(
                    "하위 보정 grip 재계산 실패: {}",
                    reasons.join(" / ")
                ));
            }
            working = next;
        } else {
            let (mut next, rep) = execute_single_quality_from_json(
                skeleton,
                &working,
                &[],
                &[],
                dop,
                &params,
                true,
                None,
            )?;
            restore_locked_tracks_from_pre_layer(&mut next, dop, &pre_layer, &locked_set);
            if rep.get("passed").and_then(Value::as_bool) == Some(false) {
                let reasons: Vec<&str> = rep["failure_reasons"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .collect();
                return Err(format!(
                    "하위 보정 {} 재계산 실패: {}",
                    dop.as_str(),
                    reasons.join(" / ")
                ));
            }
            working = next;
        }
    }
    *stack = working;
    Ok(())
}

/// Preserves pre-existing managed layer tracks for any bone in `locked_set` so downstream replay
/// cannot drift or drop a caller-locked bone (even when every bone in the downstream layer was locked).
fn restore_locked_tracks_from_pre_layer(
    stack: &mut LayerStack,
    dop: QualityOp,
    pre_layer: &AnimLayer,
    locked_set: &BTreeSet<usize>,
) {
    if locked_set.is_empty() {
        return;
    }
    let pre_tracks: Vec<_> = pre_layer
        .clip
        .tracks
        .iter()
        .filter(|tr| locked_set.contains(&tr.bone_index))
        .cloned()
        .collect();
    if pre_tracks.is_empty() {
        return;
    }
    if let Some(layer) = stack
        .layers
        .iter_mut()
        .find(|l| l.managed_quality.as_deref() == Some(dop.as_str()))
    {
        for tr in pre_tracks {
            let bi = tr.bone_index;
            layer.clip.tracks.retain(|t| t.bone_index != bi);
            layer.clip.tracks.push(tr);
            if !layer.bone_mask.is_empty() && !layer.bone_mask.contains(&bi) {
                layer.bone_mask.push(bi);
            }
        }
    } else {
        let mut restored = pre_layer.clone();
        restored.clip.tracks = pre_tracks;
        restored.bone_mask = restored.clip.tracks.iter().map(|t| t.bone_index).collect();
        let insert_idx = stack
            .layers
            .iter()
            .position(|l| layer_pipeline_order(l).is_some_and(|ord| ord > dop.pipeline_order()))
            .unwrap_or(stack.layers.len());
        stack.layers.insert(insert_idx, restored);
    }
}

/// Runs a single quality operation from JSON params (without downstream pipeline replay).
#[allow(clippy::too_many_arguments)]
fn execute_single_quality_from_json(
    skeleton: &Skeleton,
    stack: &LayerStack,
    props: &[AttachedProp],
    colliders: &[BodyCollider],
    op: QualityOp,
    params: &Value,
    default_apply_limits: bool,
    clip_index: Option<usize>,
) -> Result<(LayerStack, Value), String> {
    if !params.is_object() {
        return Err("params는 JSON 객체({})여야 합니다.".to_string());
    }
    let apply_limits = opt_bool(params, "apply_limits", default_apply_limits)?;
    let locked_bones = parse_bone_list(skeleton, params.get("locked_bones"), "locked_bones")?;

    let (mut out_stack, mut report) = match op {
        QualityOp::Transition => {
            let mut cfg = TransitionConfig {
                apply_limits,
                ..Default::default()
            };
            if let Some(b) = opt_f64(params, "boundary_s")? {
                cfg.boundary_s = b;
            }
            if let Some(arr) = opt_array(params, "boundaries_s")? {
                for item in arr {
                    let v = item
                        .as_f64()
                        .ok_or_else(|| "boundaries_s 항목은 숫자여야 합니다.".to_string())?;
                    cfg.boundaries_s.push(v);
                }
            }
            if let Some(d) = opt_f64(params, "decay_s")? {
                cfg.decay_s = d;
            }
            cfg.bones = parse_bone_list(skeleton, params.get("bones"), "bones")?;
            cfg.locked_bones = locked_bones.clone();
            cfg.protected_ranges_s =
                parse_ranges(params.get("protected_ranges_s"), "protected_ranges_s")?;
            cfg.include_root = opt_bool(params, "include_root", cfg.include_root)?;
            cfg.velocity_match = opt_bool(params, "velocity_match", cfg.velocity_match)?;
            cfg.no_overshoot = opt_bool(params, "no_overshoot", cfg.no_overshoot)?;
            cfg.preserve_contacts = opt_bool(params, "preserve_contacts", cfg.preserve_contacts)?;
            cfg.floor_y = opt_f32(params, "floor_y", cfg.floor_y)?;
            let (out, report) = run_transition(skeleton, stack, &cfg)?;
            (out, serde_json::to_value(report).unwrap_or(Value::Null))
        }
        QualityOp::Stride => {
            let mut cfg = StrideConfig {
                apply_limits,
                ..Default::default()
            };
            // Support replaying serialized `StrideConfig` (nested `contact` object) as well as flat RPC params.
            if let Some(cobj) = opt_object(params, "contact")? {
                cfg.contact = serde_json::from_value::<ContactDetectConfig>(cobj.clone())
                    .map_err(|e| format!("contact 설정이 올바르지 않습니다: {e}"))?;
            }
            cfg.stride_ratio = opt_f32(params, "stride_ratio", cfg.stride_ratio)?;
            if let Some(b) = opt_f64(params, "blend_s")? {
                cfg.blend_s = b;
            }
            cfg.in_place = opt_bool(params, "in_place", cfg.in_place)?;
            cfg.contact.floor_y = opt_f32(params, "floor_y", cfg.contact.floor_y)?;
            cfg.contact.virtual_ground_vel_mps = parse_vec3(
                params.get("virtual_ground_vel_mps"),
                cfg.contact.virtual_ground_vel_mps,
                "virtual_ground_vel_mps",
            )?;
            cfg.contact.enter_height_m =
                opt_f32(params, "enter_height_m", cfg.contact.enter_height_m)?;
            cfg.contact.exit_height_m =
                opt_f32(params, "exit_height_m", cfg.contact.exit_height_m)?;
            cfg.contact.enter_speed_mps =
                opt_f32(params, "enter_speed_mps", cfg.contact.enter_speed_mps)?;
            cfg.contact.exit_speed_mps =
                opt_f32(params, "exit_speed_mps", cfg.contact.exit_speed_mps)?;
            if let Some(ms) = opt_f64(params, "min_stance_s")? {
                cfg.contact.min_stance_s = ms;
            }
            if params.get("foot_bones").is_some() {
                cfg.contact.foot_bones =
                    parse_bone_list(skeleton, params.get("foot_bones"), "foot_bones")?;
            }
            cfg.locked_bones = locked_bones.clone();
            if let Some(arr) = opt_array(params, "manual_contacts")? {
                cfg.contact.manual_contacts.clear();
                for (mi, item) in arr.iter().enumerate() {
                    if !item.is_object() {
                        return Err(format!("manual_contacts[{mi}]은(는) JSON 객체여야 합니다."));
                    }
                    let bone_index = parse_optional_bone(
                        skeleton,
                        item.get("bone_index"),
                        &format!("manual_contacts[{mi}].bone_index"),
                    )?
                    .ok_or_else(|| format!("manual_contacts[{mi}]에 bone_index가 필요합니다."))?;
                    let start_time = opt_f64(item, "start_time")?
                        .ok_or_else(|| format!("manual_contacts[{mi}]에 start_time이 필요합니다."))?;
                    let end_time = opt_f64(item, "end_time")?
                        .ok_or_else(|| format!("manual_contacts[{mi}]에 end_time이 필요합니다."))?;
                    let pivot_bone = parse_optional_bone(
                        skeleton,
                        item.get("pivot_bone"),
                        &format!("manual_contacts[{mi}].pivot_bone"),
                    )?;
                    cfg.contact.manual_contacts.push(FootContactWindow {
                        bone_index,
                        start_time,
                        end_time,
                        pivot_bone,
                    });
                }
            }
            let (out, report) = run_stride_warp(skeleton, stack, &cfg)?;
            (out, serde_json::to_value(report).unwrap_or(Value::Null))
        }
        QualityOp::Grip => {
            let mut cfg = WeaponGripConfig {
                apply_limits,
                locked_bones: locked_bones.clone(),
                clip_index,
                ..Default::default()
            };
            // Strictly validate prop selector type & reject any combination of 2+ selectors before parsing.
            let (sel_pi, sel_pn) = parse_prop_selector_params(params)?;
            cfg.prop_index = sel_pi;
            cfg.prop_name = sel_pn;
            cfg.primary_hand =
                parse_optional_bone(skeleton, params.get("primary_hand"), "primary_hand")?;
            cfg.secondary_hand =
                parse_optional_bone(skeleton, params.get("secondary_hand"), "secondary_hand")?;
            if params.get("primary_hand_local").is_some_and(|v| !v.is_null()) {
                cfg.primary_hand_local = Some(parse_vec3(
                    params.get("primary_hand_local"),
                    [0.0; 3],
                    "primary_hand_local",
                )?);
            }
            if params.get("secondary_hand_local").is_some_and(|v| !v.is_null()) {
                cfg.secondary_hand_local = Some(parse_vec3(
                    params.get("secondary_hand_local"),
                    [0.0; 3],
                    "secondary_hand_local",
                )?);
            }
            if params.get("prop_primary_local").is_some_and(|v| !v.is_null()) {
                cfg.prop_primary_local = Some(parse_vec3(
                    params.get("prop_primary_local"),
                    [0.0; 3],
                    "prop_primary_local",
                )?);
            }
            cfg.enable_inertia = opt_bool(params, "enable_inertia", cfg.enable_inertia)?;
            cfg.check_torso_collision =
                opt_bool(params, "check_torso_collision", cfg.check_torso_collision)?;
            // Restore nested `inertia` object (full or partial) when replaying serialized `WeaponGripConfig`, then apply flat overrides.
            if let Some(iobj) = opt_object(params, "inertia")? {
                cfg.inertia.mass_kg = opt_f32(iobj, "mass_kg", cfg.inertia.mass_kg)?;
                cfg.inertia.weapon_length_m =
                    opt_f32(iobj, "weapon_length_m", cfg.inertia.weapon_length_m)?;
                cfg.inertia.stiffness = opt_f32(iobj, "stiffness", cfg.inertia.stiffness)?;
                cfg.inertia.damping_ratio =
                    opt_f32(iobj, "damping_ratio", cfg.inertia.damping_ratio)?;
                cfg.inertia.max_lag_deg = opt_f32(iobj, "max_lag_deg", cfg.inertia.max_lag_deg)?;
            }
            cfg.inertia.mass_kg = opt_f32(params, "mass_kg", cfg.inertia.mass_kg)?;
            cfg.inertia.weapon_length_m =
                opt_f32(params, "weapon_length_m", cfg.inertia.weapon_length_m)?;
            cfg.inertia.stiffness = opt_f32(params, "stiffness", cfg.inertia.stiffness)?;
            cfg.inertia.damping_ratio =
                opt_f32(params, "damping_ratio", cfg.inertia.damping_ratio)?;
            cfg.inertia.max_lag_deg = opt_f32(params, "max_lag_deg", cfg.inertia.max_lag_deg)?;
            if let Some(arr) = opt_array(params, "hit_times_s")? {
                for item in arr {
                    let v = item
                        .as_f64()
                        .ok_or_else(|| "hit_times_s 항목은 숫자여야 합니다.".to_string())?;
                    if !v.is_finite() {
                        return Err("hit_times_s에 유한하지 않은 값이 있습니다.".to_string());
                    }
                    cfg.hit_times_s.push(v);
                }
            }
            if let Some(arr) = opt_array(params, "grip_windows")? {
                for (wi, w) in arr.iter().enumerate() {
                    if !w.is_object() {
                        return Err(format!("grip_windows[{wi}]은(는) JSON 객체여야 합니다."));
                    }
                    let start_s = opt_f64(w, "start_s")?
                        .ok_or_else(|| format!("grip_windows[{wi}] 항목에 start_s가 필요합니다."))?;
                    let end_s = opt_f64(w, "end_s")?
                        .ok_or_else(|| format!("grip_windows[{wi}] 항목에 end_s가 필요합니다."))?;
                    let blend_s = opt_f64(w, "blend_s")?.unwrap_or(0.06);
                    let prop_local_start = if w.get("prop_local_start").is_some_and(|x| !x.is_null()) {
                        Some(parse_vec3(w.get("prop_local_start"), [0.0; 3], "prop_local_start")?)
                    } else {
                        None
                    };
                    let prop_local_end = if w.get("prop_local_end").is_some_and(|x| !x.is_null()) {
                        Some(parse_vec3(w.get("prop_local_end"), [0.0; 3], "prop_local_end")?)
                    } else {
                        None
                    };
                    cfg.grip_windows.push(GripWindow {
                        start_s,
                        end_s,
                        prop_local_start,
                        prop_local_end,
                        blend_s,
                    });
                }
            }
            let (out, report) = run_weapon_grip(skeleton, stack, props, colliders, &cfg)?;
            (out, serde_json::to_value(report).unwrap_or(Value::Null))
        }
        QualityOp::MotionWarp => {
            let mut cfg = MotionWarpConfig::default();
            cfg.start_s = opt_f64(params, "start_s")?;
            cfg.end_s = opt_f64(params, "end_s")?;
            cfg.target_pos = parse_vec3(params.get("target_pos"), cfg.target_pos, "target_pos")?;
            cfg.warp_translation = opt_bool(params, "warp_translation", cfg.warp_translation)?;
            cfg.warp_y = opt_bool(params, "warp_y", cfg.warp_y)?;
            cfg.target_yaw_deg = opt_f64(params, "target_yaw_deg")?.map(|v| v as f32);
            cfg.preserve_post_offset =
                opt_bool(params, "preserve_post_offset", cfg.preserve_post_offset)?;
            cfg.mover_bone = parse_optional_bone(skeleton, params.get("mover_bone"), "mover_bone")?;
            let (out, report) = run_motion_warp(skeleton, stack, &cfg)?;
            (out, serde_json::to_value(report).unwrap_or(Value::Null))
        }
        QualityOp::OrientationWarp => {
            let mut cfg = OrientationWarpConfig {
                apply_limits,
                ..Default::default()
            };
            cfg.yaw_deg = opt_f32(params, "yaw_deg", cfg.yaw_deg)?;
            cfg.pelvis_weight = opt_f32(params, "pelvis_weight", cfg.pelvis_weight)?;
            cfg.spine_counter_weight =
                opt_f32(params, "spine_counter_weight", cfg.spine_counter_weight)?;
            cfg.head_counter_weight =
                opt_f32(params, "head_counter_weight", cfg.head_counter_weight)?;
            cfg.lock_feet = opt_bool(params, "lock_feet", cfg.lock_feet)?;
            cfg.floor_y = opt_f32(params, "floor_y", cfg.floor_y)?;
            let (out, report) = run_orientation_warp(skeleton, stack, &cfg)?;
            (out, serde_json::to_value(report).unwrap_or(Value::Null))
        }
        QualityOp::SlopeWarp => {
            let mut cfg = SlopeWarpConfig {
                apply_limits,
                ..Default::default()
            };
            cfg.slope_deg = opt_f32(params, "slope_deg", cfg.slope_deg)?;
            cfg.slope_dir_deg = opt_f32(params, "slope_dir_deg", cfg.slope_dir_deg)?;
            cfg.pelvis_adapt = opt_f32(params, "pelvis_adapt", cfg.pelvis_adapt)?;
            cfg.ankle_align = opt_f32(params, "ankle_align", cfg.ankle_align)?;
            cfg.floor_y = opt_f32(params, "floor_y", cfg.floor_y)?;
            let (out, report) = run_slope_warp(skeleton, stack, &cfg)?;
            (out, serde_json::to_value(report).unwrap_or(Value::Null))
        }
        QualityOp::Leaning => {
            let mut cfg = ProceduralLeanConfig {
                apply_limits,
                ..Default::default()
            };
            cfg.accel_lean_deg = opt_f32(params, "accel_lean_deg", cfg.accel_lean_deg)?;
            cfg.turn_lean_deg = opt_f32(params, "turn_lean_deg", cfg.turn_lean_deg)?;
            cfg.max_lean_deg = opt_f32(params, "max_lean_deg", cfg.max_lean_deg)?;
            cfg.smooth_s = opt_f32(params, "smooth_s", cfg.smooth_s)?;
            cfg.avoid_double_lean = opt_bool(params, "avoid_double_lean", cfg.avoid_double_lean)?;
            let (out, report) = run_procedural_lean(skeleton, stack, &cfg)?;
            (out, serde_json::to_value(report).unwrap_or(Value::Null))
        }
        QualityOp::HitReaction => {
            let mut cfg = HitReactionConfig {
                apply_limits,
                ..Default::default()
            };
            if let Some(r) = opt_str(params, "hit_region")? {
                cfg.hit_region = r.to_string();
            }
            cfg.hit_bone = parse_optional_bone(skeleton, params.get("hit_bone"), "hit_bone")?;
            cfg.direction_world = parse_vec3(
                params.get("direction_world"),
                cfg.direction_world,
                "direction_world",
            )?;
            if let Some(t) = opt_f64(params, "hit_time_s")? {
                cfg.hit_time_s = t;
            }
            cfg.strength = opt_f32(params, "strength", cfg.strength)?;
            if let Some(r) = opt_f64(params, "rise_s")? {
                cfg.rise_s = r;
            }
            if let Some(r) = opt_f64(params, "recovery_s")? {
                cfg.recovery_s = r;
            }
            if let Some(d) = opt_f64(params, "cascade_delay_s")? {
                cfg.cascade_delay_s = d;
            }
            cfg.shift_pelvis = opt_bool(params, "shift_pelvis", cfg.shift_pelvis)?;
            let (out, report) = run_hit_reaction(skeleton, stack, &cfg)?;
            (out, serde_json::to_value(report).unwrap_or(Value::Null))
        }
        QualityOp::ActiveRagdoll => {
            let mut cfg = ActiveRagdollConfig {
                apply_limits,
                ..Default::default()
            };
            cfg.bones = parse_bone_list(skeleton, params.get("bones"), "bones")?;
            cfg.start_s = opt_f64(params, "start_s")?;
            cfg.end_s = opt_f64(params, "end_s")?;
            cfg.stiffness = opt_f32(params, "stiffness", cfg.stiffness)?;
            cfg.damping_ratio = opt_f32(params, "damping_ratio", cfg.damping_ratio)?;
            cfg.muscle_strength = opt_f32(params, "muscle_strength", cfg.muscle_strength)?;
            cfg.gravity_scale = opt_f32(params, "gravity_scale", cfg.gravity_scale)?;
            cfg.impulse_world =
                parse_vec3(params.get("impulse_world"), cfg.impulse_world, "impulse_world")?;
            cfg.impulse_time_s = opt_f64(params, "impulse_time_s")?;
            if let Some(b) = opt_f64(params, "blend_s")? {
                cfg.blend_s = b;
            }
            let (out, report) = run_active_ragdoll(skeleton, stack, &cfg)?;
            (out, serde_json::to_value(report).unwrap_or(Value::Null))
        }
        QualityOp::LookAt => {
            let mut cfg = LookAtConfig {
                apply_limits,
                ..Default::default()
            };
            if params.get("target_world").is_some_and(|v| !v.is_null()) {
                cfg.target_world =
                    Some(parse_vec3(params.get("target_world"), [0.0; 3], "target_world")?);
            }
            cfg.aim_yaw_deg = opt_f32(params, "aim_yaw_deg", cfg.aim_yaw_deg)?;
            cfg.aim_pitch_deg = opt_f32(params, "aim_pitch_deg", cfg.aim_pitch_deg)?;
            cfg.start_s = opt_f64(params, "start_s")?;
            cfg.end_s = opt_f64(params, "end_s")?;
            if let Some(b) = opt_f64(params, "blend_s")? {
                cfg.blend_s = b;
            }
            cfg.spine_weight = opt_f32(params, "spine_weight", cfg.spine_weight)?;
            cfg.neck_weight = opt_f32(params, "neck_weight", cfg.neck_weight)?;
            cfg.head_weight = opt_f32(params, "head_weight", cfg.head_weight)?;
            cfg.eye_weight = opt_f32(params, "eye_weight", cfg.eye_weight)?;
            cfg.max_yaw_deg = opt_f32(params, "max_yaw_deg", cfg.max_yaw_deg)?;
            cfg.max_pitch_deg = opt_f32(params, "max_pitch_deg", cfg.max_pitch_deg)?;
            let (out, report) = run_look_at(skeleton, stack, &cfg)?;
            (out, serde_json::to_value(report).unwrap_or(Value::Null))
        }
        QualityOp::MotionFilter => {
            let mut cfg = MotionFilterConfig::default();
            cfg.min_cutoff_hz = opt_f32(params, "min_cutoff_hz", cfg.min_cutoff_hz)?;
            cfg.beta = opt_f32(params, "beta", cfg.beta)?;
            cfg.d_cutoff_hz = opt_f32(params, "d_cutoff_hz", cfg.d_cutoff_hz)?;
            cfg.bones = parse_bone_list(skeleton, params.get("bones"), "bones")?;
            cfg.start_s = opt_f64(params, "start_s")?;
            cfg.end_s = opt_f64(params, "end_s")?;
            cfg.filter_root = opt_bool(params, "filter_root", cfg.filter_root)?;
            cfg.filter_root_translation =
                opt_bool(params, "filter_root_translation", cfg.filter_root_translation)?;
            cfg.zero_phase = opt_bool(params, "zero_phase", cfg.zero_phase)?;
            cfg.apply_limits = apply_limits;
            let (out, report) = run_motion_filter(skeleton, stack, &cfg)?;
            (out, serde_json::to_value(report).unwrap_or(Value::Null))
        }
        QualityOp::Balance => {
            let mut cfg = BalanceConfig {
                apply_limits,
                ..Default::default()
            };
            cfg.strength = opt_f32(params, "strength", cfg.strength)?;
            cfg.floor_y = opt_f32(params, "floor_y", cfg.floor_y)?;
            cfg.weapon_mass_kg = opt_f32(params, "weapon_mass_kg", cfg.weapon_mass_kg)?;
            cfg.lock_feet = opt_bool(params, "lock_feet", cfg.lock_feet)?;
            cfg.max_shift_m = opt_f32(params, "max_shift_m", cfg.max_shift_m)?;
            let (out, report) = run_balance(skeleton, stack, &cfg)?;
            (out, serde_json::to_value(report).unwrap_or(Value::Null))
        }
        QualityOp::Breathing => {
            let mut cfg = BreathingConfig {
                apply_limits,
                ..Default::default()
            };
            cfg.breaths_per_min = opt_f32(params, "breaths_per_min", cfg.breaths_per_min)?;
            cfg.chest_deg = opt_f32(params, "chest_deg", cfg.chest_deg)?;
            cfg.shoulder_deg = opt_f32(params, "shoulder_deg", cfg.shoulder_deg)?;
            cfg.sway_m = opt_f32(params, "sway_m", cfg.sway_m)?;
            cfg.phase_offset = opt_f32(params, "phase_offset", cfg.phase_offset)?;
            cfg.seamless_loop = opt_bool(params, "seamless_loop", cfg.seamless_loop)?;
            cfg.lock_feet = opt_bool(params, "lock_feet", cfg.lock_feet)?;
            cfg.lock_hands = opt_bool(params, "lock_hands", cfg.lock_hands)?;
            let (out, report) = run_breathing(skeleton, stack, &cfg)?;
            (out, serde_json::to_value(report).unwrap_or(Value::Null))
        }
    };

    // True no-op bypass: do not touch existing managed layers, params, or locked tracks.
    if report.get("noop").and_then(Value::as_bool) == Some(true) {
        return Ok((stack.clone(), report));
    }

    strip_locked_from_managed_layer(skeleton, &mut out_stack, op, &locked_bones, &mut report);
    // Preserve Grip's resolved grip parameters (with concrete prop_index & grip_windows) for W00 & replay.
    if op != QualityOp::Grip {
        store_managed_params(&mut out_stack, op, params);
    }
    Ok((out_stack, report))
}

/// Runs any quality operation from JSON params on a copy of `stack`, enforcing global `locked_bones`
/// and canonical pipeline replay (`Transition -> ... -> Stride -> Grip`) so applying ops in any
/// order produces identical final poses and never violates locked bones or contact constraints.
pub fn execute_quality_from_json(
    skeleton: &Skeleton,
    stack: &LayerStack,
    props: &[AttachedProp],
    colliders: &[BodyCollider],
    op: QualityOp,
    params: &Value,
    default_apply_limits: bool,
) -> Result<(LayerStack, Value), String> {
    execute_quality_from_json_in_clip(
        skeleton,
        stack,
        props,
        colliders,
        op,
        params,
        default_apply_limits,
        None,
    )
}

/// Clip-aware variant of `execute_quality_from_json` that evaluates animated `prop.tracks` for `clip_index`.
#[allow(clippy::too_many_arguments)]
pub fn execute_quality_from_json_in_clip(
    skeleton: &Skeleton,
    stack: &LayerStack,
    props: &[AttachedProp],
    colliders: &[BodyCollider],
    op: QualityOp,
    params: &Value,
    default_apply_limits: bool,
    clip_index: Option<usize>,
) -> Result<(LayerStack, Value), String> {
    if !params.is_object() {
        return Err("params는 JSON 객체({})여야 합니다.".to_string());
    }
    let caller_locked = parse_bone_list(skeleton, params.get("locked_bones"), "locked_bones")?;
    let caller_locked_set: BTreeSet<usize> = caller_locked.iter().copied().collect();
    enum ActiveLayerRef {
        Managed(String),
        NonManagedRank(usize),
    }
    let orig_active_ref = stack.active_layer.and_then(|ai| {
        let l = stack.layers.get(ai)?;
        if let Some(mq) = &l.managed_quality {
            Some(ActiveLayerRef::Managed(mq.clone()))
        } else {
            let rank = stack.layers[..ai]
                .iter()
                .filter(|x| !is_managed_quality_layer(x))
                .count();
            Some(ActiveLayerRef::NonManagedRank(rank))
        }
    });

    // Capture ALL enabled downstream managed layers before stripping; fail-closed if any lacks replay params.
    let mut downstream: Vec<(usize, QualityOp, Value, AnimLayer)> = Vec::new();
    for l in &stack.layers {
        if !l.enabled {
            continue;
        }
        let Some(dop) = l.managed_quality.as_deref().and_then(|s| QualityOp::parse(s).ok()) else {
            continue;
        };
        if dop.pipeline_order() > op.pipeline_order() {
            let dparams = l.managed_quality_params.clone().ok_or_else(|| {
                format!(
                    "하위 보정 레이어 '{}'의 재계산 설정이 비어 있어 안전하게 재계산할 수 없습니다.",
                    l.name
                )
            })?;
            downstream.push((dop.pipeline_order(), dop, dparams, l.clone()));
        }
    }
    downstream.sort_by_key(|(ord, ..)| *ord);

    // Strip ONLY enabled downstream layers on `working` so direct Rust functions don't double-replay them;
    // disabled downstream layers stay in place (ignored by `evaluate_up_to` & `replay_downstream_after_direct`).
    let mut working = stack.clone();
    let cutoff = op.pipeline_order();
    let drop_downstream: Vec<usize> = working
        .layers
        .iter()
        .enumerate()
        .filter(|(_, l)| l.enabled && layer_pipeline_order(l).is_some_and(|ord| ord > cutoff))
        .map(|(i, _)| i)
        .collect();
    for i in drop_downstream.into_iter().rev() {
        working.remove_layer(i);
    }

    let (mut out_stack, mut report) = execute_single_quality_from_json(
        skeleton,
        &working,
        props,
        colliders,
        op,
        params,
        default_apply_limits,
        clip_index,
    )?;

    // True no-op: return original `stack` untouched (never replay or mutate existing downstream layers).
    if report.get("noop").and_then(Value::as_bool) == Some(true) {
        return Ok((stack.clone(), report));
    }

    // Replay enabled downstream managed quality layers in canonical order, forwarding caller_locked_bones.
    let mut replayed_grip_with_lock: Option<(LayerStack, Value)> = None;
    for (_, dop, mut dparams, pre_layer) in downstream {
        if !caller_locked.is_empty() {
            if let Some(obj) = dparams.as_object_mut() {
                let mut merged_locked: Vec<usize> =
                    parse_bone_list(skeleton, obj.get("locked_bones"), "locked_bones")
                        .unwrap_or_default();
                for &b in &caller_locked {
                    if !merged_locked.contains(&b) {
                        merged_locked.push(b);
                    }
                }
                obj.insert("locked_bones".into(), json!(merged_locked));
            }
        }
        let before_this_replay = out_stack.clone();
        match execute_single_quality_from_json(
            skeleton,
            &out_stack,
            props,
            colliders,
            dop,
            &dparams,
            default_apply_limits,
            clip_index,
        ) {
            Ok((mut next_stack, drep)) => {
                restore_locked_tracks_from_pre_layer(&mut next_stack, dop, &pre_layer, &caller_locked_set);
                if let Some(replayed_l) = next_stack
                    .layers
                    .iter_mut()
                    .find(|l| l.managed_quality.as_deref() == Some(dop.as_str()))
                {
                    replayed_l.enabled_before_isolation = pre_layer.enabled_before_isolation;
                }
                out_stack = next_stack;
                if dop == QualityOp::Grip && !caller_locked.is_empty() {
                    replayed_grip_with_lock = Some((before_this_replay, dparams.clone()));
                } else if drep.get("passed").and_then(Value::as_bool) == Some(false) {
                    report["passed"] = json!(false);
                    let reasons = drep["failure_reasons"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .map(|s| format!("[하위 보정 {} 재계산 실패] {s}", dop.as_str()))
                        .collect::<Vec<_>>();
                    push_failure_reasons(&mut report, reasons);
                }
            }
            Err(e) => {
                report["passed"] = json!(false);
                push_failure_reasons(
                    &mut report,
                    vec![format!("[하위 보정 {} 재계산 오류] {e}", dop.as_str())],
                );
            }
        }
    }

    // If Grip was replayed with preserved locked bones, re-verify ALL 7 W03 quality gates on the
    // exact final post-restore stack (primary, secondary, >=95% tip speed, blade flip, collisions, first-contact).
    if let Some((before_grip_stack, gparams)) = replayed_grip_with_lock {
        match serde_json::from_value::<WeaponGripConfig>(gparams) {
            Ok(mut gcfg) => {
                gcfg.clip_index = clip_index;
                match grip::verify_grip_gates_on_stack(
                    skeleton,
                    &before_grip_stack,
                    &out_stack,
                    props,
                    colliders,
                    &gcfg,
                ) {
                    Ok((true, _)) => {}
                    Ok((false, reasons)) => {
                        report["passed"] = json!(false);
                        push_failure_reasons(&mut report, reasons);
                    }
                    Err(e) => {
                        report["passed"] = json!(false);
                        push_failure_reasons(&mut report, vec![format!("[재계산 후 파지 재검증 오류] {e}")]);
                    }
                }
            }
            Err(e) => {
                report["passed"] = json!(false);
                push_failure_reasons(&mut report, vec![format!("[재계산 후 파지 설정 파싱 오류] {e}")]);
            }
        }
    }

    // Final quarter-frame invariant verification: no bone in `caller_locked` may deviate from input `stack`.
    if !caller_locked.is_empty() {
        let dur = out_stack.duration();
        let dt = 1.0 / out_stack.fps().max(1.0) as f64;
        let qsteps = (((dur / (0.25 * dt)).round()) as usize).max(1);
        let mpu = crate::anatomy::physical_metres_per_unit(skeleton) as f64;
        let mut worst_rot_deg = 0.0_f64;
        let mut worst_pos_mm = 0.0_f64;
        let mut worst_bone = None;
        for i in 0..=qsteps {
            let t = if i == qsteps { dur } else { (i as f64 * 0.25 * dt).min(dur) };
            let orig_l = stack.evaluate_layers_only(skeleton, t);
            let next_l = out_stack.evaluate_layers_only(skeleton, t);
            for &b in &caller_locked {
                if b >= orig_l.len() || b >= next_l.len() {
                    continue;
                }
                let r_deg = quat_angle_deg(orig_l[b].rotation, next_l[b].rotation);
                let p_mm = orig_l[b].translation.distance(next_l[b].translation) as f64 * mpu * 1000.0;
                if r_deg > worst_rot_deg {
                    worst_rot_deg = r_deg;
                    worst_bone = Some(b);
                }
                if p_mm > worst_pos_mm {
                    worst_pos_mm = p_mm;
                    if worst_bone.is_none() {
                        worst_bone = Some(b);
                    }
                }
            }
        }
        if worst_rot_deg > 1e-3 || worst_pos_mm > 1e-3 {
            report["passed"] = json!(false);
            let bname = worst_bone
                .and_then(|b| skeleton.bones.get(b))
                .map_or("?", |b| b.name.as_str());
            push_failure_reasons(
                &mut report,
                vec![format!(
                    "잠금 본({bname})이 보정 또는 하위 재계산 중 변경되었습니다(회전 {worst_rot_deg:.4}°, 이동 {worst_pos_mm:.4}mm)."
                )],
            );
        }
    }

    if let Some(aref) = orig_active_ref {
        out_stack.active_layer = match aref {
            ActiveLayerRef::Managed(mq) => out_stack
                .layers
                .iter()
                .position(|l| l.managed_quality.as_deref() == Some(mq.as_str())),
            ActiveLayerRef::NonManagedRank(rank) => out_stack
                .layers
                .iter()
                .enumerate()
                .filter(|(_, l)| !is_managed_quality_layer(l))
                .nth(rank)
                .map(|(i, _)| i),
        };
    }

    Ok((out_stack, report))
}

fn push_failure_reasons(report: &mut Value, reasons: Vec<String>) {
    if reasons.is_empty() {
        return;
    }
    if let Some(arr) = report.get_mut("failure_reasons").and_then(Value::as_array_mut) {
        for r in &reasons {
            arr.push(json!(r));
        }
    } else {
        report["failure_reasons"] = json!(reasons);
    }
    if let Some(warr) = report.get_mut("warnings").and_then(Value::as_array_mut) {
        for r in reasons {
            warr.push(json!(r));
        }
    }
}

/// W00 comprehensive quality evaluation report over an active clip.
pub fn evaluate_clip_quality(
    model: &Model,
    stack: &LayerStack,
    props: &[AttachedProp],
    params: &Value,
) -> Result<Value, String> {
    evaluate_clip_quality_with_project(model, stack, props, None, None, params)
}

/// Full-project W00 evaluation report that serializes/deserializes the real live `AnimProject`,
/// inherits active `Quality: Weapon Grip` resolved parameters when omitted, evaluates animated
/// `prop.tracks` for `clip_index`, and re-checks dual-hand grip accuracy on re-imported FBX clips.
pub fn evaluate_clip_quality_with_project(
    model: &Model,
    stack: &LayerStack,
    props: &[AttachedProp],
    project: Option<&crate::project::AnimProject>,
    clip_index: Option<usize>,
    params: &Value,
) -> Result<Value, String> {
    if !params.is_object() {
        return Err("params는 JSON 객체({})여야 합니다.".to_string());
    }
    let skeleton = &model.skeleton;
    let clip_dur = stack.duration();
    let floor_y = opt_f32(params, "floor_y", 0.0)?;
    let virt = Vec3::from_array(parse_vec3(
        params.get("virtual_ground_vel_mps"),
        [0.0; 3],
        "virtual_ground_vel_mps",
    )?);
    let weapon_mass_kg = opt_f32(params, "weapon_mass_kg", 0.0)?;
    let check_project_rt = opt_bool(params, "check_project_roundtrip", true)?;
    let fbx_preset = opt_str(params, "fbx_roundtrip")?;
    let fbx_anim_only = opt_bool(params, "fbx_anim_only", false)?;
    // Always validate explicit prop selectors, hand pairs, and grip_windows BEFORE checking `props.is_empty()`!
    let (explicit_pi, explicit_pn) = parse_prop_selector_params(params)?;
    let explicit_primary_hand =
        parse_optional_bone(skeleton, params.get("primary_hand"), "primary_hand")?;
    let explicit_secondary_hand =
        parse_optional_bone(skeleton, params.get("secondary_hand"), "secondary_hand")?;
    if let (Some(ph), Some(sh)) = (explicit_primary_hand, explicit_secondary_hand) {
        if ph == sh {
            return Err("주손과 보조 손에 같은 본을 지정할 수 없습니다.".to_string());
        }
    }
    let explicit_grip_windows = validate_raw_grip_windows(params, clip_dur)?;

    let mut focus_times: Vec<f64> = Vec::new();
    for m in &stack.markers {
        focus_times.push(m.time);
        if let Some(end_t) = m.end_time {
            focus_times.push(end_t);
        }
    }
    if let Some(tb) = opt_f64(params, "boundary_s")? {
        focus_times.push(tb);
    }

    let transition_metric = if let Some(tb) = opt_f64(params, "boundary_s")? {
        let bones = parse_bone_list(skeleton, params.get("bones"), "bones")?;
        let target: Vec<usize> = if bones.is_empty() {
            (0..skeleton.bones.len()).collect()
        } else {
            bones
        };
        Some(measure_transition_angular_velocity(
            skeleton,
            stack,
            tb,
            &target,
            "eval",
            "current",
        ))
    } else {
        None
    };

    let (contacts, mut contact_warnings) = detect_contacts_hysteresis(
        skeleton,
        stack,
        &ContactDetectConfig {
            floor_y,
            virtual_ground_vel_mps: virt.to_array(),
            ..Default::default()
        },
    );
    for c in &contacts {
        focus_times.push(c.start_time);
        focus_times.push(c.end_time);
    }
    let foot = measure_foot_slide(
        skeleton,
        stack,
        floor_y,
        virt,
        Some(&contacts),
        "eval",
        "current",
    );
    let balance = measure_balance_excursion(
        skeleton,
        stack,
        floor_y,
        weapon_mass_kg,
        "eval",
        "current",
    );

    // Inherit resolved parameters from an active `Quality: Weapon Grip` layer when caller omits them
    // so W00 and W03 measure the exact same weapon, hands, and moving grip windows.
    let active_grip_params = stack
        .layers
        .iter()
        .find(|l| l.enabled && l.managed_quality.as_deref() == Some(QualityOp::Grip.as_str()))
        .and_then(|l| l.managed_quality_params.as_ref());

    let mut grip = None;
    let mut grip_secondary = None;
    let mut selected_prop_name = None;
    let mut fbx_grip_ctx: Option<(
        usize,
        usize,
        Option<(Vec3, Vec3)>,
        Option<usize>,
        Vec3,
        Vec<(f64, f64, Vec3, Vec3, f64)>,
    )> = None;

    if !props.is_empty() {
        let prop_index = explicit_pi.or_else(|| {
            if explicit_pn.is_some() {
                None
            } else {
                active_grip_params
                    .and_then(|g| g.get("prop_index"))
                    .and_then(Value::as_u64)
                    .map(|i| i as usize)
            }
        });
        let prop_name = explicit_pn.as_deref();
        let (prop_idx, prop) = grip::select_prop_for_skeleton(skeleton, props, prop_index, prop_name)?;
        selected_prop_name = Some(prop.name.clone());
        // Gate ALL inherited Grip layer parameters strictly by matching `prop_idx` (never leak another prop's grip!).
        let matching_grip_params = active_grip_params.filter(|g| {
            g.get("prop_index")
                .and_then(Value::as_u64)
                .map(|i| i as usize)
                == Some(prop_idx)
        });
        let primary = explicit_primary_hand
            .or_else(|| {
                matching_grip_params
                    .and_then(|g| g.get("primary_hand"))
                    .and_then(|v| parse_optional_bone(skeleton, Some(v), "primary_hand").ok().flatten())
            })
            .unwrap_or(prop.socket_bone);
        let p_hand_opt = if params.get("primary_hand_local").is_some_and(|v| !v.is_null()) {
            Some(parse_vec3(params.get("primary_hand_local"), [0.0; 3], "primary_hand_local")?)
        } else {
            matching_grip_params
                .and_then(|g| g.get("primary_hand_local"))
                .filter(|v| !v.is_null())
                .and_then(|v| parse_vec3(Some(v), [0.0; 3], "primary_hand_local").ok())
        };
        let p_prop_opt = if params.get("prop_primary_local").is_some_and(|v| !v.is_null()) {
            Some(parse_vec3(params.get("prop_primary_local"), [0.0; 3], "prop_primary_local")?)
        } else {
            matching_grip_params
                .and_then(|g| g.get("prop_primary_local"))
                .filter(|v| !v.is_null())
                .and_then(|v| parse_vec3(Some(v), [0.0; 3], "prop_primary_local").ok())
        };
        let resolved_primary_pts = grip::resolve_primary_grip_points(
            skeleton,
            stack,
            prop,
            clip_index,
            primary,
            p_hand_opt,
            p_prop_opt,
        );
        grip = if let Some((ph, pp)) = resolved_primary_pts {
            Some(measure_grip_error_in_clip(
                skeleton,
                stack,
                prop,
                clip_index,
                primary,
                ph,
                pp,
                &[(0.0, stack.duration())],
                "eval",
                "current",
                "primary",
            ))
        } else {
            contact_warnings.push(
                "주손 접점(primary_hand_local / prop_primary_local)이 미지정이어서 주손 파지 오차 측정을 건너뛰었습니다."
                    .to_string(),
            );
            Some(MetricRecord::skipped(
                "eval",
                &stack.base.name,
                stack.fps(),
                "current",
                "grip_error_primary",
                "mm",
                "주손 접점 미지정(primary_hand_local / prop_primary_local 필요)",
            ))
        };

        let secondary_opt = explicit_secondary_hand.or_else(|| {
            matching_grip_params
                .and_then(|g| g.get("secondary_hand"))
                .and_then(|v| parse_optional_bone(skeleton, Some(v), "secondary_hand").ok().flatten())
        });
        if let Some(sh) = secondary_opt {
            if sh == primary {
                return Err("주손과 보조 손에 같은 본을 지정할 수 없습니다.".to_string());
            }
        }
        let sec_hand_pt = if params.get("secondary_hand_local").is_some_and(|v| !v.is_null()) {
            Vec3::from_array(parse_vec3(
                params.get("secondary_hand_local"),
                [0.0; 3],
                "secondary_hand_local",
            )?)
        } else if let Some(v) = matching_grip_params
            .and_then(|g| g.get("secondary_hand_local"))
            .filter(|v| !v.is_null())
        {
            Vec3::from_array(parse_vec3(Some(v), [0.0; 3], "secondary_hand_local")?)
        } else {
            Vec3::ZERO
        };

        let stored_windows = matching_grip_params
            .filter(|g| {
                let stored_sh = g
                    .get("secondary_hand")
                    .and_then(|v| parse_optional_bone(skeleton, Some(v), "secondary_hand").ok().flatten());
                secondary_opt.is_none() || stored_sh == secondary_opt
            })
            .and_then(|g| g.get("grip_windows"))
            .and_then(Value::as_array);

        let raw_windows = explicit_grip_windows.or(stored_windows);

        let sec_bone_for_infer = secondary_opt.or_else(|| {
            raw_windows.is_some_and(|a| !a.is_empty()).then(|| {
                crate::motion_ops::find_hand_pair(skeleton)
                    .map(|(l, r)| if primary == r { l } else { r })
                    .filter(|&sh| sh != primary)
            })?
        });
        if explicit_grip_windows.is_some_and(|a| !a.is_empty()) && sec_bone_for_infer.is_none() {
            return Err(
                "grip_windows가 지정되었지만 유효한 보조 손 본을 찾지 못했습니다. secondary_hand를 명시해 주세요."
                    .to_string(),
            );
        }
        let infer_sec_at = |t_ref: f64| -> Vec3 {
            let Some(sh) = sec_bone_for_infer else {
                return prop.grip_local_pos;
            };
            let t_clamped = t_ref.clamp(0.0, stack.duration());
            let p = stack.evaluate(skeleton, t_clamped);
            let wm = skeleton.compute_world_matrices(&p);
            let pw = prop_world_matrix_at(&wm, prop, clip_index, t_clamped);
            let sh_world = wm[sh].transform_point3(sec_hand_pt);
            pw.inverse().transform_point3(sh_world)
        };

        let mut sec_windows = Vec::new();
        if let Some(arr) = raw_windows {
            for (wi, w) in arr.iter().enumerate() {
                let s = opt_f64(w, "start_s")?
                    .ok_or_else(|| format!("grip_windows[{wi}] 항목에 start_s가 필요합니다."))?;
                let e = opt_f64(w, "end_s")?
                    .ok_or_else(|| format!("grip_windows[{wi}] 항목에 end_s가 필요합니다."))?;
                if !s.is_finite() || !e.is_finite() || s < 0.0 || e <= s || e > clip_dur + 1e-5 {
                    return Err(format!(
                        "grip_windows[{wi}]: 파지 구간 [{s}, {e}]가 클립 길이(0~{clip_dur:.3}s)를 벗어나거나 올바르지 않습니다."
                    ));
                }
                // If caller passed a window without explicit local grip coordinates, inherit the
                // matching active Grip layer's resolved off-hand coordinates (never substitute primary grip!).
                let matched_stored = stored_windows.and_then(|sws| {
                    sws.iter().find(|sw| {
                        sw.get("start_s").and_then(Value::as_f64).is_some_and(|ss| (ss - s).abs() < 1e-4)
                            && sw.get("end_s").and_then(Value::as_f64).is_some_and(|se| (se - e).abs() < 1e-4)
                    })
                });
                let ps = if w.get("prop_local_start").is_some_and(|x| !x.is_null()) {
                    Vec3::from_array(parse_vec3(w.get("prop_local_start"), [0.0; 3], "prop_local_start")?)
                } else if let Some(sp) = matched_stored
                    .and_then(|sw| sw.get("prop_local_start"))
                    .filter(|x| !x.is_null())
                {
                    Vec3::from_array(parse_vec3(Some(sp), [0.0; 3], "prop_local_start")?)
                } else {
                    infer_sec_at(s)
                };
                let pe = if w.get("prop_local_end").is_some_and(|x| !x.is_null()) {
                    Vec3::from_array(parse_vec3(w.get("prop_local_end"), [0.0; 3], "prop_local_end")?)
                } else if let Some(ep) = matched_stored
                    .and_then(|sw| sw.get("prop_local_end"))
                    .filter(|x| !x.is_null())
                {
                    Vec3::from_array(parse_vec3(Some(ep), [0.0; 3], "prop_local_end")?)
                } else {
                    ps
                };
                focus_times.push(s);
                focus_times.push(e);
                sec_windows.push((s.clamp(0.0, clip_dur), e.clamp(0.0, clip_dur), ps, pe, 0.0));
            }
        }
        let sec_bone = sec_bone_for_infer;
        if let Some(sh) = sec_bone {
            if sec_windows.is_empty() {
                let pt = infer_sec_at(0.0);
                sec_windows.push((0.0, clip_dur, pt, pt, 0.0));
            }
            grip_secondary = Some(grip::measure_moving_grip_error(
                skeleton,
                stack,
                prop,
                clip_index,
                sh,
                sec_hand_pt,
                &sec_windows,
                "eval",
                "current",
                "secondary",
            ));
        }
        fbx_grip_ctx = Some((prop_idx, primary, resolved_primary_pts, sec_bone, sec_hand_pt, sec_windows));
    }

    let disc_centers = metrics::layer_discontinuity_centers(stack);
    for &t in &disc_centers {
        if t >= 0.0 && t <= clip_dur {
            focus_times.push(t);
        }
    }

    let project_rt = if check_project_rt {
        if let Some(proj) = project {
            let ci = clip_index.unwrap_or(0);
            Some(verify_full_project_roundtrip(skeleton, proj, ci, &focus_times, "eval")?)
        } else {
            Some(verify_project_roundtrip(skeleton, stack, &focus_times, "eval")?)
        }
    } else {
        None
    };

    let measure_fbx_grip = |reimported: &LayerStack, tag: &str| -> Value {
        let Some((prop_idx, primary, p_pts, sec_bone, sec_hand_pt, ref sec_wins)) = fbx_grip_ctx else {
            return Value::Null;
        };
        let prop = &props[prop_idx];
        let p_rec = p_pts.map(|(ph, pp)| {
            metrics::measure_grip_error_in_clip_with_centers(
                skeleton,
                reimported,
                prop,
                clip_index,
                primary,
                ph,
                pp,
                &[(0.0, reimported.duration())],
                &disc_centers,
                "eval",
                tag,
                "primary",
            )
        });
        let s_rec = sec_bone.map(|sh| {
            grip::measure_moving_grip_error_with_centers(
                skeleton,
                reimported,
                prop,
                clip_index,
                sh,
                sec_hand_pt,
                sec_wins,
                &disc_centers,
                "eval",
                tag,
                "secondary",
            )
        });
        json!({
            "primary": p_rec,
            "secondary": s_rec,
        })
    };

    let fbx_rt = match fbx_preset.map(|s| s.to_ascii_lowercase()).as_deref() {
        Some("unreal") => {
            let (rep, reimported) = verify_fbx_roundtrip_with_stack(
                model,
                stack,
                FbxPreset::Unreal,
                fbx_anim_only,
                &focus_times,
                "eval",
            )?;
            let mut v = serde_json::to_value(rep).unwrap_or(Value::Null);
            let g = measure_fbx_grip(&reimported, "fbx_unreal");
            if !g.is_null() {
                v["grip_after_reimport"] = g;
            }
            Some(v)
        }
        Some("unity") => {
            let (rep, reimported) = verify_fbx_roundtrip_with_stack(
                model,
                stack,
                FbxPreset::Unity,
                fbx_anim_only,
                &focus_times,
                "eval",
            )?;
            let mut v = serde_json::to_value(rep).unwrap_or(Value::Null);
            let g = measure_fbx_grip(&reimported, "fbx_unity");
            if !g.is_null() {
                v["grip_after_reimport"] = g;
            }
            Some(v)
        }
        Some("both") => {
            let (u, u_stack) = verify_fbx_roundtrip_with_stack(model, stack, FbxPreset::Unreal, fbx_anim_only, &focus_times, "eval")?;
            let (n, n_stack) = verify_fbx_roundtrip_with_stack(model, stack, FbxPreset::Unity, fbx_anim_only, &focus_times, "eval")?;
            let mut uv = serde_json::to_value(u).unwrap_or(Value::Null);
            let mut nv = serde_json::to_value(n).unwrap_or(Value::Null);
            let ug = measure_fbx_grip(&u_stack, "fbx_unreal");
            let ng = measure_fbx_grip(&n_stack, "fbx_unity");
            if !ug.is_null() {
                uv["grip_after_reimport"] = ug;
            }
            if !ng.is_null() {
                nv["grip_after_reimport"] = ng;
            }
            return Ok(json!({
                "clip": stack.base.name,
                "fps": stack.fps(),
                "duration_s": stack.duration(),
                "prop_name": selected_prop_name,
                "quality_layers": quality_layers_summary(stack),
                "transition": transition_metric,
                "foot": foot,
                "balance": balance,
                "grip": grip,
                "grip_secondary": grip_secondary,
                "project_roundtrip": project_rt,
                "fbx_roundtrip": { "unreal": uv, "unity": nv },
                "warnings": contact_warnings,
            }));
        }
        Some(other) => return Err(format!("지원하지 않는 fbx_roundtrip 프리셋입니다: '{other}' (unreal, unity, both 중 선택)")),
        None => None,
    };

    Ok(json!({
        "clip": stack.base.name,
        "fps": stack.fps(),
        "duration_s": stack.duration(),
        "prop_name": selected_prop_name,
        "quality_layers": quality_layers_summary(stack),
        "transition": transition_metric,
        "foot": foot,
        "balance": balance,
        "grip": grip,
        "grip_secondary": grip_secondary,
        "project_roundtrip": project_rt,
        "fbx_roundtrip": fbx_rt,
        "warnings": contact_warnings,
    }))
}

/// Ensures synthetic test clips keep valid empty base initialization helper.
#[allow(dead_code)]
fn empty_clip(name: &str, duration: f64, fps: f32) -> Clip {
    Clip::new_empty(name.to_string(), duration, fps)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mesh::{MeshPrimitive, SkinnedVertex};
    use crate::motion_ops::{create_builtin_weapon_prop, BuiltinPropKind};
    use crate::skeleton::Bone;
    use glam::{Mat4, Quat, Vec3};

    /// Builds a clean synthetic biped skeleton (root -> pelvis -> spine/chest/neck/head, arms, legs).
    fn test_biped_model(arm_scale: f32, leg_scale: f32) -> Model {
        let mut bones = Vec::new();
        let mut add = |name: &str, parent: Option<usize>, t: Vec3| -> usize {
            let idx = bones.len();
            bones.push(Bone {
                name: name.to_string(),
                parent,
                rest_local: Transform::new(t, Quat::IDENTITY, Vec3::ONE),
                inverse_bind: Mat4::IDENTITY,
            });
            idx
        };
        let root = add("root", None, Vec3::ZERO);
        let pelvis = add("pelvis", Some(root), Vec3::new(0.0, 0.95 * leg_scale, 0.0));
        let spine = add("spine_01", Some(pelvis), Vec3::new(0.0, 0.16, 0.0));
        let chest = add("chest", Some(spine), Vec3::new(0.0, 0.22, 0.0));
        let neck = add("neck", Some(chest), Vec3::new(0.0, 0.18, 0.0));
        let _head = add("head", Some(neck), Vec3::new(0.0, 0.12, 0.0));

        let clav_l = add("clavicle_l", Some(chest), Vec3::new(0.10, 0.14, 0.0));
        let ua_l = add("upperarm_l", Some(clav_l), Vec3::new(0.08, 0.0, 0.0));
        let la_l = add("lowerarm_l", Some(ua_l), Vec3::new(0.28 * arm_scale, 0.0, 0.0));
        let _hand_l = add("hand_l", Some(la_l), Vec3::new(0.26 * arm_scale, 0.0, 0.0));

        let clav_r = add("clavicle_r", Some(chest), Vec3::new(-0.10, 0.14, 0.0));
        let ua_r = add("upperarm_r", Some(clav_r), Vec3::new(-0.08, 0.0, 0.0));
        let la_r = add("lowerarm_r", Some(ua_r), Vec3::new(-0.28 * arm_scale, 0.0, 0.0));
        let _hand_r = add("hand_r", Some(la_r), Vec3::new(-0.26 * arm_scale, 0.0, 0.0));

        let thigh_l = add("thigh_l", Some(pelvis), Vec3::new(0.10, -0.05, 0.0));
        let calf_l = add("calf_l", Some(thigh_l), Vec3::new(0.0, -0.44 * leg_scale, 0.0));
        let foot_l = add("foot_l", Some(calf_l), Vec3::new(0.0, -0.44 * leg_scale, 0.0));
        let _toe_l = add("toe_l", Some(foot_l), Vec3::new(0.0, -0.02, 0.14));

        let thigh_r = add("thigh_r", Some(pelvis), Vec3::new(-0.10, -0.05, 0.0));
        let calf_r = add("calf_r", Some(thigh_r), Vec3::new(0.0, -0.44 * leg_scale, 0.0));
        let foot_r = add("foot_r", Some(calf_r), Vec3::new(0.0, -0.44 * leg_scale, 0.0));
        let _toe_r = add("toe_r", Some(foot_r), Vec3::new(0.0, -0.02, 0.14));

        let mut skeleton = Skeleton {
            bones,
            fbx_frames: false,
        };
        let rest_w = skeleton.compute_world_matrices(&skeleton.rest_pose());
        for (b, m) in skeleton.bones.iter_mut().zip(&rest_w) {
            b.inverse_bind = m.inverse();
        }

        let prim = MeshPrimitive {
            name: "body".to_string(),
            vertices: vec![
                SkinnedVertex {
                    position: [0.0, 0.9, 0.0],
                    normal: [0.0, 0.0, 1.0],
                    uv: [0.0, 0.0],
                    joints: [pelvis as u32, 0, 0, 0],
                    weights: [1.0, 0.0, 0.0, 0.0],
                },
                SkinnedVertex {
                    position: [0.1, 0.9, 0.0],
                    normal: [0.0, 0.0, 1.0],
                    uv: [1.0, 0.0],
                    joints: [pelvis as u32, 0, 0, 0],
                    weights: [1.0, 0.0, 0.0, 0.0],
                },
                SkinnedVertex {
                    position: [0.0, 1.1, 0.0],
                    normal: [0.0, 0.0, 1.0],
                    uv: [0.0, 1.0],
                    joints: [chest as u32, 0, 0, 0],
                    weights: [1.0, 0.0, 0.0, 0.0],
                },
            ],
            indices: vec![0, 1, 2],
            material_index: None,
            morph_targets: Vec::new(),
        };

        Model {
            name: "TestBiped".to_string(),
            skeleton,
            primitives: vec![prim],
            materials: Vec::new(),
            clips: Vec::new(),
            bounds_min: Vec3::new(-0.5, 0.0, -0.5),
            bounds_max: Vec3::new(0.5, 1.8, 0.5),
        }
    }

    #[test]
    fn w00_antipodal_quaternion_has_zero_velocity_diff() {
        let model = test_biped_model(1.0, 1.0);
        let skel = &model.skeleton;
        let arm = skel.find_bone_by_name("upperarm_r").unwrap();
        let mut clip = Clip::new_empty("sign_flip", 1.0, 60.0);
        let q = Quat::from_rotation_x(0.5);
        for f in 0..=60 {
            let t = f as f64 / 60.0;
            let tf = Transform::new(
                skel.bones[arm].rest_local.translation,
                if f < 30 { q } else { -q },
                Vec3::ONE,
            );
            clip.set_bone_key(arm, t, tf, 1e-6);
        }
        let stack = LayerStack::from_base(clip);
        let m = measure_transition_angular_velocity(skel, &stack, 0.5, &[arm], "A_antipodal", "before");
        assert!(m.max.unwrap() < 1e-3, "antipodal sign flip must read 0 deg/s, got {:?}", m.max);
    }

    #[test]
    fn w01_inertialization_reduces_discontinuity_and_respects_protected_hit() {
        let model = test_biped_model(1.0, 1.0);
        let skel = &model.skeleton;
        let arm = skel.find_bone_by_name("upperarm_r").unwrap();
        let mut clip = Clip::new_empty("walk_to_stop", 1.0, 60.0);
        // Constant angular speed of 180 deg/s up to 0.50s, then sudden stop after 0.50s.
        for f in 0..=60 {
            let t = f as f64 / 60.0;
            let angle = if t <= 0.5 {
                (t as f32 * 180.0).to_radians()
            } else {
                90.0_f32.to_radians()
            };
            clip.set_bone_key(
                arm,
                t,
                Transform::new(
                    skel.bones[arm].rest_local.translation,
                    Quat::from_rotation_z(angle),
                    Vec3::ONE,
                ),
                1e-6,
            );
        }
        let stack = LayerStack::from_base(clip);

        // decay_s == 0.0 -> exact no-op.
        let cfg0 = TransitionConfig {
            boundary_s: 0.5,
            decay_s: 0.0,
            bones: vec![arm],
            ..Default::default()
        };
        let (out0, _) = run_transition(skel, &stack, &cfg0).unwrap();
        assert_eq!(out0.layers.len(), 0);

        // Active decay 0.15s with protected hit at 0.75..0.85s.
        let cfg = TransitionConfig {
            boundary_s: 0.5,
            decay_s: 0.15,
            bones: vec![arm],
            protected_ranges_s: vec![(0.75, 0.85)],
            ..Default::default()
        };
        let (out, rep) = run_transition(skel, &stack, &cfg).unwrap();
        let b_p95 = rep.before[0].p95.unwrap();
        let a_p95 = rep.after[0].p95.unwrap();
        assert!(
            a_p95 <= b_p95 * 0.70,
            "expected >=30% reduction: before={b_p95} after={a_p95}"
        );
        assert!(
            rep.end_residual_max_deg <= 0.1,
            "end residual {} deg > 0.1 deg",
            rep.end_residual_max_deg
        );
        // Protected range unchanged (0 frame shift).
        let p_orig = stack.evaluate(skel, 0.80);
        let p_new = out.evaluate(skel, 0.80);
        assert!(quat_angle_deg(p_orig[arm].rotation, p_new[arm].rotation) < 1e-4);

        // Idempotent re-apply: running again on `out` produces identical result (no stacking).
        let (out2, _) = run_transition(skel, &out, &cfg).unwrap();
        assert_eq!(out2.layers.len(), 1);
        for f in 0..=60 {
            let t = f as f64 / 60.0;
            let pa = out.evaluate(skel, t);
            let pb = out2.evaluate(skel, t);
            assert!(quat_angle_deg(pa[arm].rotation, pb[arm].rotation) < 1e-4);
        }

        // Intentional sudden stop inside protected range is skipped.
        let cfg_prot = TransitionConfig {
            boundary_s: 0.5,
            decay_s: 0.15,
            bones: vec![arm],
            protected_ranges_s: vec![(0.48, 0.52)],
            ..Default::default()
        };
        let (_, rep_prot) = run_transition(skel, &stack, &cfg_prot).unwrap();
        assert!(rep_prot.applied_boundaries_s.is_empty());
        assert_eq!(rep_prot.skipped_boundaries.len(), 1);
    }

    #[test]
    fn w02_stride_warp_locks_sliding_foot_and_handles_edge_cases() {
        let model = test_biped_model(1.0, 1.0);
        let skel = &model.skeleton;
        let pelvis = skel.find_bone_by_name("pelvis").unwrap();
        let foot_l = skel.find_bone_by_name("foot_l").unwrap();
        let mut clip = Clip::new_empty("walk_slide", 1.0, 60.0);
        // Pelvis moves forward 0.30m over 1.0s without counter-moving legs -> foot_l slides 300mm!
        for f in 0..=60 {
            let t = f as f64 / 60.0;
            let mut tf = skel.bones[pelvis].rest_local;
            tf.translation.z += (t as f32) * 0.20;
            tf.translation.y -= 0.05; // slight knee bend for clean IK reach
            clip.set_bone_key(pelvis, t, tf, 1e-6);
        }
        let stack = LayerStack::from_base(clip);

        let cfg = StrideConfig {
            stride_ratio: 1.05,
            contact: ContactDetectConfig {
                floor_y: 0.0,
                manual_contacts: vec![FootContactWindow {
                    bone_index: foot_l,
                    start_time: 0.1,
                    end_time: 0.5,
                    pivot_bone: None,
                }],
                ..Default::default()
            },
            ..Default::default()
        };
        let (_out, rep) = run_stride_warp(skel, &stack, &cfg).unwrap();
        let before_slide = rep.before.slide_mm.p95.unwrap();
        let after_slide = rep.after.slide_mm.p95.unwrap();
        assert!(before_slide > 50.0, "expected sliding baseline, got {before_slide}mm");
        assert!(
            after_slide <= 10.0,
            "expected planted foot slide <= 10mm, got {after_slide}mm"
        );
        assert!(
            rep.after.floor_penetration_mm.max.unwrap_or(0.0) <= 5.0,
            "floor penetration > 5mm"
        );
        assert_eq!(rep.worsened_contacts, 0);

        // In-place without virtual velocity must skip cleanly instead of faking a pass.
        let cfg_ip = StrideConfig {
            in_place: true,
            ..Default::default()
        };
        let (_, rep_ip) = run_stride_warp(skel, &stack, &cfg_ip).unwrap();
        assert!(rep_ip.skipped_reason.is_some());
    }

    #[test]
    fn w03_weapon_inertia_and_two_hand_grip_restores_offhand() {
        let model = test_biped_model(1.0, 1.0);
        let skel = &model.skeleton;
        let hand_r = skel.find_bone_by_name("hand_r").unwrap();
        let hand_l = skel.find_bone_by_name("hand_l").unwrap();
        let ua_r = skel.find_bone_by_name("upperarm_r").unwrap();
        let la_r = skel.find_bone_by_name("lowerarm_r").unwrap();
        let ua_l = skel.find_bone_by_name("upperarm_l").unwrap();

        let mut prop = create_builtin_weapon_prop(BuiltinPropKind::GreatSword, hand_r);
        prop.local_offset = Transform::new(Vec3::new(0.0, 0.0, 0.05), Quat::IDENTITY, Vec3::ONE);

        // Hold weapon centered in front of the chest with bent right elbow so left hand reaches comfortably.
        let mut clip = Clip::new_empty("slash", 1.0, 60.0);
        for f in 0..=60 {
            let t = f as f64 / 60.0;
            let swing = ((t as f32) * std::f32::consts::PI).sin() * 0.20;
            clip.set_bone_key(
                ua_r,
                t,
                Transform::new(
                    skel.bones[ua_r].rest_local.translation,
                    Quat::from_euler(glam::EulerRot::XYZ, 0.0, 1.35 + swing, 0.10),
                    Vec3::ONE,
                ),
                1e-6,
            );
            clip.set_bone_key(
                la_r,
                t,
                Transform::new(
                    skel.bones[la_r].rest_local.translation,
                    Quat::from_euler(glam::EulerRot::XYZ, 0.0, 0.95, 0.0),
                    Vec3::ONE,
                ),
                1e-6,
            );
            clip.set_bone_key(
                ua_l,
                t,
                Transform::new(
                    skel.bones[ua_l].rest_local.translation,
                    Quat::from_euler(glam::EulerRot::XYZ, 0.0, -1.25, -0.10),
                    Vec3::ONE,
                ),
                1e-6,
            );
        }
        let stack = LayerStack::from_base(clip);

        // 1-handed call must NOT touch secondary hand.
        let cfg_1h = WeaponGripConfig {
            enable_inertia: true,
            ..Default::default()
        };
        let (_, rep_1h) = run_weapon_grip(skel, &stack, &[prop.clone()], &[], &cfg_1h).unwrap();
        assert!(rep_1h.secondary_hand.is_none());

        // 2-handed call with grip window restores secondary hand within <= 5mm p95.
        let cfg_2h = WeaponGripConfig {
            secondary_hand: Some(hand_l),
            enable_inertia: true,
            grip_windows: vec![GripWindow {
                start_s: 0.1,
                end_s: 0.8,
                prop_local_start: Some([0.0, -0.05, 0.0]),
                prop_local_end: Some([0.0, -0.05, 0.0]),
                blend_s: 0.05,
            }],
            ..Default::default()
        };
        let (_out, rep_2h) = run_weapon_grip(skel, &stack, &[prop.clone()], &[], &cfg_2h).unwrap();
        assert_eq!(rep_2h.secondary_hand.as_deref(), Some("hand_l"));
        let err_p95 = rep_2h.secondary_grip_after.p95.unwrap();
        assert!(err_p95 <= 5.0, "secondary grip error p95 {err_p95}mm > 5mm");
        assert_eq!(rep_2h.blade_flipped_frames, 0);

        // Unreachable grip point must fail diagnostics (`passed == false`) instead of passing silently.
        let cfg_far = WeaponGripConfig {
            secondary_hand: Some(hand_l),
            enable_inertia: false,
            grip_windows: vec![GripWindow {
                start_s: 0.1,
                end_s: 0.4,
                prop_local_start: Some([0.0, 2.5, 0.0]),
                prop_local_end: Some([0.0, 2.5, 0.0]),
                blend_s: 0.05,
            }],
            ..Default::default()
        };
        let (_, rep_far) = run_weapon_grip(skel, &stack, &[prop], &[], &cfg_far).unwrap();
        assert!(!rep_far.passed);
        assert!(!rep_far.unreachable_frames.is_empty());
        assert!(!rep_far.failure_reasons.is_empty());
    }

    #[test]
    fn procedural_ops_and_fbx_roundtrip_all_pass_and_preserve_child_translations() {
        let model = test_biped_model(1.0, 1.0);
        let skel = &model.skeleton;
        let pelvis = skel.find_bone_by_name("pelvis").unwrap();
        let spine = skel.find_bone_by_name("spine_01").unwrap();
        let arm_r = skel.find_bone_by_name("upperarm_r").unwrap();

        let mut clip = Clip::new_empty("move_jitter", 1.0, 60.0);
        for f in 0..=60 {
            let t = f as f64 / 60.0;
            let mut ptf = skel.bones[pelvis].rest_local;
            // Accelerating forward curve for leaning & motion warping.
            ptf.translation.z += (t as f32) * (t as f32) * 1.2;
            ptf.translation.x += ((t as f32) * std::f32::consts::PI).sin() * 0.25;
            clip.set_bone_key(pelvis, t, ptf, 1e-6);

            // Add high-frequency jitter on upperarm_r for One-Euro filter check.
            let jitter = if f % 2 == 0 { 0.06 } else { -0.06 };
            let swing = ((t as f32) * std::f32::consts::PI).sin() * 0.8 + jitter;
            clip.set_bone_key(
                arm_r,
                t,
                Transform::new(
                    skel.bones[arm_r].rest_local.translation,
                    Quat::from_rotation_x(swing),
                    Vec3::ONE,
                ),
                1e-6,
            );
        }
        let stack = LayerStack::from_base(clip);

        // Motion Warp arrives at target Z = 2.0m within < 1mm.
        let (s_mw, r_mw) = run_motion_warp(
            skel,
            &stack,
            &MotionWarpConfig {
                target_pos: [0.0, 0.0, 2.0],
                target_yaw_deg: Some(20.0),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(r_mw.arrival_error_mm < 1.0);
        // No child bone translation tracks created!
        assert!(s_mw.layers[0].clip.tracks.iter().all(|tr| tr.bone_index == 0 || tr.bone_index == pelvis || tr.translations.is_empty()));

        // Orientation Warp & Slope Warp.
        let (s_ow, _) = run_orientation_warp(skel, &stack, &OrientationWarpConfig::default()).unwrap();
        assert!(s_ow.layers.iter().any(|l| l.name == ORIENTATION_LAYER));
        let (s_sw, r_sw) = run_slope_warp(skel, &stack, &SlopeWarpConfig::default()).unwrap();
        assert!(r_sw.max_pelvis_shift_mm >= 0.0);
        assert!(s_sw.layers.iter().any(|l| l.name == SLOPE_LAYER));

        // Procedural Leaning produces real pitch/bank lean on accelerating curve.
        let (s_ln, r_ln) = run_procedural_lean(skel, &stack, &ProceduralLeanConfig::default()).unwrap();
        assert!(r_ln.peak_pitch_deg > 0.5 || r_ln.peak_bank_deg > 0.5);
        assert!(s_ln.layers.iter().any(|l| l.name == LEAN_LAYER));

        // Hit Reaction recoils and returns smoothly to 0 by end.
        let (s_hr, r_hr) = run_hit_reaction(skel, &stack, &HitReactionConfig::default()).unwrap();
        assert!(r_hr.peak_recoil_deg > 5.0);
        assert!(s_hr.layers.iter().any(|l| l.name == HIT_REACTION_LAYER));

        // Active Ragdoll deviates under external impulse.
        let (s_ar, r_ar) = run_active_ragdoll(
            skel,
            &stack,
            &ActiveRagdollConfig {
                impulse_world: [0.0, 0.0, -4.0],
                ..Default::default()
            },
        )
        .unwrap();
        assert!(r_ar.max_deviation_deg > 0.5);
        assert!(s_ar.layers.iter().any(|l| l.name == ACTIVE_RAGDOLL_LAYER));

        // Look At / Aim Offset with rear-target protection.
        let (s_la, r_la) = run_look_at(
            skel,
            &stack,
            &LookAtConfig {
                target_world: Some([0.0, 1.5, -2.0]), // directly behind!
                ..Default::default()
            },
        )
        .unwrap();
        assert!(r_la.rear_tapered_frames > 0);
        assert!(s_la.layers.iter().any(|l| l.name == LOOK_AT_LAYER) || r_la.max_yaw_applied_deg < 1.0);

        // One-Euro Motion Filter reduces jitter significantly.
        let (s_mf, r_mf) = run_motion_filter(
            skel,
            &stack,
            &MotionFilterConfig {
                bones: vec![arm_r],
                ..Default::default()
            },
        )
        .unwrap();
        assert!(
            r_mf.jitter_after_deg_s2 < r_mf.jitter_before_deg_s2 * 0.5,
            "expected >=50% jitter reduction: before={} after={}",
            r_mf.jitter_before_deg_s2,
            r_mf.jitter_after_deg_s2
        );
        assert!(s_mf.layers.iter().any(|l| l.name == MOTION_FILTER_LAYER));

        // Balance & Breathing (loop seam < 0.05 deg).
        let (_, _r_bal) = run_balance(skel, &stack, &BalanceConfig::default()).unwrap();
        let (mut s_br, r_br) = run_breathing(skel, &stack, &BreathingConfig::default()).unwrap();
        assert!(r_br.loop_seam_deg < 0.05, "breathing seam {} deg", r_br.loop_seam_deg);
        assert!(s_br.layers.iter().any(|l| l.name == BREATHING_LAYER));

        // Global toggle off/on touches only quality layers & restores exact original pose.
        let (total, toggled) = mute_quality_layers(&mut s_br);
        assert_eq!((total, toggled), (1, 1));
        assert!(quat_angle_deg(
            stack.evaluate(skel, 0.3)[spine].rotation,
            s_br.evaluate(skel, 0.3)[spine].rotation
        ) < 1e-4);

        // W00 Project & FBX round-trip checks (Unreal + Unity).
        let proj = verify_project_roundtrip(skel, &s_mf, &[0.5], "test_proj").unwrap();
        assert!(proj.frame_pos_mm.max.unwrap() < 0.01);
        assert!(proj.frame_rot_deg.max.unwrap() < 0.001);

        let fbx_ue = verify_fbx_roundtrip(&model, &s_mf, FbxPreset::Unreal, false, &[0.5], "test_ue").unwrap();
        assert!(fbx_ue.hierarchy_preserved);
        assert!(
            fbx_ue.frame_pos_mm.max.unwrap() < 1.0,
            "UE FBX pos err {}mm",
            fbx_ue.frame_pos_mm.max.unwrap()
        );
        assert!(
            fbx_ue.frame_rot_deg.max.unwrap() < 0.1,
            "UE FBX rot err {}deg",
            fbx_ue.frame_rot_deg.max.unwrap()
        );

        let fbx_unity = verify_fbx_roundtrip(&model, &s_mf, FbxPreset::Unity, true, &[0.5], "test_unity").unwrap();
        assert!(fbx_unity.hierarchy_preserved);
        assert!(fbx_unity.frame_pos_mm.max.unwrap() < 1.0);
        assert!(fbx_unity.frame_rot_deg.max.unwrap() < 0.1);

        // Set E holdout: long-arm / short-leg proportion works cleanly too.
        let holdout = test_biped_model(1.45, 0.75);
        let h_clip = Clip::new_empty("holdout", 1.0, 30.0);
        let h_stack = LayerStack::from_base(h_clip);
        let (_, h_br) = run_breathing(&holdout.skeleton, &h_stack, &BreathingConfig::default()).unwrap();
        assert!(h_br.loop_seam_deg < 0.05);
    }

    #[test]
    fn input_version_ignores_play_time_and_detects_edits() {
        let model = test_biped_model(1.0, 1.0);
        let stack = LayerStack::from_base(Clip::new_empty("c", 1.0, 60.0));
        let p_preview = json!({"mode": "preview", "boundary_s": 0.5, "decay_s": 0.15});
        let p_apply = json!({"mode": "apply", "boundary_s": 0.5, "decay_s": 0.15, "expected_version": "abc"});
        let empty_jl = BTreeMap::new();
        let empty_al = BTreeMap::new();
        let v1 = compute_input_version(&QualityVersionInput {
            room_name: "main",
            clip_index: 0,
            skeleton: &model.skeleton,
            stack: &stack,
            props: &[],
            colliders: &[],
            ik_limits: true,
            joint_limits: &empty_jl,
            anatomical_joint_limits: &empty_al,
            operation: "transition",
            params: &p_preview,
        });
        let v2 = compute_input_version(&QualityVersionInput {
            room_name: "main",
            clip_index: 0,
            skeleton: &model.skeleton,
            stack: &stack,
            props: &[],
            colliders: &[],
            ik_limits: true,
            joint_limits: &empty_jl,
            anatomical_joint_limits: &empty_al,
            operation: "transition",
            params: &p_apply,
        });
        assert_eq!(v1, v2, "preview and apply with same inputs must match version");

        let mut stack2 = stack.clone();
        stack2.base.duration = 1.2;
        let v3 = compute_input_version(&QualityVersionInput {
            room_name: "main",
            clip_index: 0,
            skeleton: &model.skeleton,
            stack: &stack2,
            props: &[],
            colliders: &[],
            ik_limits: true,
            joint_limits: &empty_jl,
            anatomical_joint_limits: &empty_al,
            operation: "transition",
            params: &p_apply,
        });
        assert_ne!(v1, v3, "clip edit must invalidate preview version");

        let v_room = compute_input_version(&QualityVersionInput {
            room_name: "roomB",
            clip_index: 0,
            skeleton: &model.skeleton,
            stack: &stack,
            props: &[],
            colliders: &[],
            ik_limits: true,
            joint_limits: &empty_jl,
            anatomical_joint_limits: &empty_al,
            operation: "transition",
            params: &p_apply,
        });
        assert_ne!(v1, v_room, "different room must produce different version");
    }
}
