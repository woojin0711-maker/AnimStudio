//! Normal mode's automatic fixes: what is plainly wrong (flipped turns, the body through the floor,
//! sliding feet, limbs through the body) is fixed on one `자동 보정` override layer on top of the stack.
//! The user's keys are never touched, and turning it off gives back the motion exactly.

use std::time::Instant;

use serde::{Deserialize, Serialize};

use crate::cleanup::{fix_rotation_flips, reduce_keys};
use crate::clip::Clip;
use crate::constraints::ConstraintKind;
use crate::layer::{AnimLayer, LayerMode, LayerStack};
use crate::limbs::read_body;
use crate::motion_ops::{bake_detected_foot_plants, detect_foot_plants, AutoFootLockConfig, DetectedFootPlant};
use crate::physics::{
    char_scale, CollisionSolver, BodyCollider, PhysicsRangeConfig,
    SelfCollisionConfig,
};
use crate::pose_tools::bake_floor_collision_to_stack;
use crate::skeleton::{Skeleton, Transform};

pub const AUTO_FIX_LAYER_NAME: &str = "자동 보정";

/// Saved with each clip. Off by default, so clips made over MCP and older projects stay as they are.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AutoFixConfig {
    pub enabled: bool,
    /// Only an explicit MCP opt-in runs after edits in the expert UI.
    pub expert_enabled: bool,
    pub fix_flips: bool,
    pub fix_floor: bool,
    pub fix_foot_slide: bool,
    pub fix_self_collision: bool,
    pub floor_y: f32,
}

impl Default for AutoFixConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            expert_enabled: false,
            fix_flips: true,
            fix_floor: true,
            fix_foot_slide: true,
            fix_self_collision: false,
            floor_y: 0.0,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AutoFixReport {
    pub flips_fixed: usize,
    pub floor_frames_fixed: usize,
    pub foot_plants_fixed: usize,
    pub self_collision_frames_fixed: usize,
    /// Fixes that could not run on this character, said in words for the user.
    pub skipped: Vec<String>,
    pub changed_bones: usize,
    pub layer_present: bool,
    pub elapsed_ms: u64,
}

impl AutoFixReport {
    /// What was fixed, one item each, e.g. `"발 미끄러짐 2곳"`.
    pub fn items_ko(&self) -> Vec<String> {
        [
            (self.flips_fixed, "회전 튐", "곳"),
            (self.floor_frames_fixed, "바닥 뚫림", "프레임"),
            (self.foot_plants_fixed, "발 미끄러짐", "곳"),
            (self.self_collision_frames_fixed, "몸 뚫림", "프레임"),
        ]
        .into_iter()
        .filter(|&(n, _, _)| n > 0)
        .map(|(n, what, unit)| format!("{what} {n}{unit}"))
        .collect()
    }

    pub fn summary_ko(&self) -> String {
        let mut items = self.items_ko();
        if !self.skipped.is_empty() {
            items.push(format!("보정 건너뜀 {}곳", self.skipped.len()));
        }
        if items.is_empty() {
            "고칠 문제 없음".to_string()
        } else {
            items.join(", ")
        }
    }
}

/// Every frame of `stack`, the last one on its end.
fn frame_times(stack: &LayerStack) -> Vec<f64> {
    let (dur, fps) = (stack.duration(), stack.fps().max(1.0) as f64);
    let steps = ((dur * fps).round() as usize).max(1);
    (0..=steps).map(|i| if i == steps { dur } else { (i as f64 / fps).min(dur) }).collect()
}

fn sample(skel: &Skeleton, stack: &LayerStack, times: &[f64]) -> Vec<Vec<Transform>> {
    times.iter().map(|&t| stack.evaluate(skel, t)).collect()
}

/// `poses` of `stack` as one base clip keyed on every frame, so the fixes below key a plain clip
/// that no layer hides. Constraints are already in the sampled poses.
fn flatten(stack: &LayerStack, times: &[f64], poses: &[Vec<Transform>]) -> LayerStack {
    let mut base = Clip::new_empty(stack.base.name.clone(), stack.duration(), stack.fps());
    for (&t, pose) in times.iter().zip(poses) {
        for (b, &tf) in pose.iter().enumerate() {
            base.set_bone_key(b, t, tf, 1e-6);
        }
    }
    LayerStack::from_base(base)
}

fn moved(a: &Transform, b: &Transform, pos: f32, rot_rad: f32) -> bool {
    a.translation.distance(b.translation) > pos || a.rotation.normalize().angle_between(b.rotation.normalize()) > rot_rad
}

/// How far (m) the foot of `plant` moves sideways while it stands.
fn slide(skel: &Skeleton, stack: &LayerStack, plant: &DetectedFootPlant) -> f32 {
    let frames = (((plant.end_time - plant.start_time) * stack.fps() as f64).round() as usize).max(1);
    let at = |i: usize| {
        let t = plant.start_time + (plant.end_time - plant.start_time) * i as f64 / frames as f64;
        let p = skel.compute_world_matrices(&stack.evaluate(skel, t))[plant.bone_index].w_axis;
        glam::Vec2::new(p.x, p.z)
    };
    let first = at(0);
    (1..=frames).map(|i| at(i).distance(first)).fold(0.0, f32::max)
}

/// Pins the feet that stand but slide more than 5 mm. Returns how many standing spans it held.
fn pin_sliding_feet(skel: &Skeleton, work: &mut LayerStack, hulls: Option<&[Vec<glam::Vec3>]>, floor_y: f32, skipped: &mut Vec<String>) -> usize {
    let mut cfg = AutoFootLockConfig::for_size(char_scale(skel));
    cfg.floor_y = floor_y;
    let plants: Vec<DetectedFootPlant> = detect_foot_plants(skel, work, hulls, &cfg)
        .into_iter()
        .filter(|p| slide(skel, work, p) > 0.005)
        .collect();
    if plants.is_empty() {
        return 0;
    }
    pin_reachable(skel, work, &plants, cfg.blend_time, skipped)
}

// Keep explicit user foot locking atomic. Automatic correction may skip spans,
// but must solve every retained span together against the same original pose.
fn pin_reachable(skel: &Skeleton, work: &mut LayerStack, plants: &[DetectedFootPlant], blend: f64, skipped: &mut Vec<String>) -> usize {
    let solve = |batch: &[DetectedFootPlant]| {
        let mut next = work.clone();
        bake_detected_foot_plants(skel, &mut next, batch, blend, true).map(|_| next)
    };
    if let Ok(next) = solve(plants) {
        *work = next;
        return plants.len();
    }
    let mut kept = Vec::new();
    let mut best = None;
    for plant in plants {
        kept.push(plant.clone());
        match solve(&kept) {
            Ok(next) => best = Some(next),
            Err(reason) => {
                kept.pop();
                let msg = format!("{} {:.3}~{:.3}초 발 고정을 건너뛰었습니다. {reason}",
                    plant.bone_name, plant.start_time, plant.end_time);
                if !skipped.contains(&msg) { skipped.push(msg); }
            }
        }
    }
    if let Some(next) = best { *work = next; }
    kept.len()
}

/// Recomputes the `자동 보정` layer of `stack` from everything under it. Always starts from the stack
/// without that layer, so calling it again gives the same result. `hulls` is
/// `Model::compute_bone_local_hulls`. With nothing to fix, or with `stack.auto_fix.enabled` off, the layer goes away.
pub fn refresh_auto_fix(
    skel: &Skeleton,
    stack: &mut LayerStack,
    hulls: Option<&[Vec<glam::Vec3>]>,
    colliders: &[BodyCollider],
) -> AutoFixReport {
    let started = Instant::now();
    let mut report = AutoFixReport::default();
    // A model without skin has no points to test: fall back to the joints, as the floor tools do.
    let hulls = hulls.filter(|h| h.iter().any(|p| !p.is_empty()));
    // The layer is computed, never edited by hand.
    if let Some(i) = stack.auto_fix_layer_index() {
        if stack.active_layer == Some(i) {
            stack.active_layer = None;
        }
    }
    let remove_old = |stack: &mut LayerStack| {
        while let Some(i) = stack.auto_fix_layer_index() {
            stack.remove_layer(i);
        }
    };
    let cfg = stack.auto_fix.clone();
    if !cfg.enabled {
        remove_old(stack);
        return report;
    }

    let mut work = stack.clone();
    remove_old(&mut work);
    // A foot roll turns the foot further from wherever it is, and it stays live above this layer: taken in here
    // it would act twice.
    work.constraints.retain(|c| !matches!(c.kind, ConstraintKind::FootRoll { .. }));
    let times = frame_times(&work);
    let orig = sample(skel, &work, &times);

    if cfg.fix_flips {
        report.flips_fixed = fix_rotation_flips(&mut work.base)
            + work.layers.iter_mut().filter(|l| l.enabled).map(|l| fix_rotation_flips(&mut l.clip)).sum::<usize>();
    }
    let flipped = sample(skel, &work, &times);
    // Playback already turns the short way between most keys; a flip it hides fixed nothing.
    let rot_tol = 0.25_f32.to_radians();
    let shows = |a: &[Vec<Transform>], b: &[Vec<Transform>]| {
        a.iter().zip(b).any(|(x, y)| x.iter().zip(y).any(|(p, q)| moved(p, q, 1e-3, rot_tol)))
    };
    if !shows(&orig, &flipped) {
        report.flips_fixed = 0;
    }
    let mut work = flatten(&work, &times, &flipped);

    if cfg.fix_floor {
        // A no-op when nothing is below the floor.
        report.floor_frames_fixed = bake_floor_collision_to_stack(skel, &mut work, hulls, cfg.floor_y, true).0;
    }
    let has_feet = read_body(skel).feet().next().is_some();
    if cfg.fix_foot_slide {
        if has_feet {
            report.foot_plants_fixed = pin_sliding_feet(skel, &mut work, hulls, cfg.floor_y, &mut report.skipped);
        } else {
            report.skipped.push("발을 찾지 못해 발 미끄러짐 보정을 건너뛰었습니다.".to_string());
        }
    }
    if cfg.fix_self_collision && !colliders.is_empty() {
        let col_cfg = SelfCollisionConfig::default();
        let solver = CollisionSolver::new(skel, &[], colliders, &col_cfg, skel.bones.len());
        let detected: Vec<_> = times.iter().map(|&t| {
            let pose = work.evaluate(skel, t);
            let pushed = solver.resolve(&pose);
            (pose, pushed)
        }).collect();
        let hits = detected.iter()
            .filter(|(pose, pushed)| pose.iter().zip(pushed).any(|(a, b)| moved(a, b, 1e-4, 1e-4)))
            .count();
        if hits > 0 {
            match solver.bake(&mut work, &PhysicsRangeConfig::default(), detected) {
                Ok(_) => {
                    report.self_collision_frames_fixed = hits;
                    // Pushing a leg out of the body can drag its foot again.
                    if cfg.fix_foot_slide && has_feet {
                        work = flatten(&work, &times, &sample(skel, &work, &times));
                        report.foot_plants_fixed += pin_sliding_feet(skel, &mut work, hulls, cfg.floor_y, &mut report.skipped);
                    }
                }
                Err(e) => report.skipped.push(format!("몸 뚫림 보정을 건너뛰었습니다: {e}")),
            }
        }
    }

    let fixed = sample(skel, &work, &times);
    let changed: Vec<usize> = (0..skel.bones.len())
        .filter(|&b| orig.iter().zip(&fixed).any(|(o, f)| matches!((o.get(b), f.get(b)), (Some(x), Some(y)) if moved(x, y, 1e-3, rot_tol))))
        .collect();

    remove_old(stack);
    report.changed_bones = changed.len();
    if !changed.is_empty() {
        let mut clip = Clip::new_empty(AUTO_FIX_LAYER_NAME, work.duration(), stack.fps());
        for (&t, pose) in times.iter().zip(&fixed) {
            for &b in &changed {
                clip.set_bone_key(b, t, pose[b], 1e-6);
            }
        }
        reduce_keys(&mut clip, &[], 0.0008, 0.2);
        // On top, so nothing the user added later blends over the fixed poses.
        stack.layers.push(AnimLayer {
            name: AUTO_FIX_LAYER_NAME.to_string(),
            mode: LayerMode::Override,
            enabled: true,
            enabled_before_isolation: None,
            weight: 1.0,
            clip,
            bone_mask: changed,
            active_range: None,
            weight_keys: Vec::new(),
            is_auto_fix: true,
            managed_quality: None,
            managed_quality_params: None,
            managed_replay_cache: None,
            extra_fields: Default::default(),
        });
        report.layer_present = true;
    }
    report.elapsed_ms = started.elapsed().as_millis() as u64;
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ik::tests::humanoid_skeleton;
    use glam::{Quat, Vec3};

    #[test]
    fn failed_plant_does_not_discard_a_reachable_span() {
        let (skel, mut stack) = sinking_slide();
        let mut tf = skel.bones[2].rest_local;
        tf.translation.z = 4.;
        stack.base.set_bone_key(2,0.75,tf,1e-5);
        let make = |start_time,end_time| DetectedFootPlant {
            bone_index:18,bone_name:"foot_l".into(),start_time,end_time,enabled:true
        };
        let plants = [make(0.6,0.9), make(0.,0.3)];
        let mut report = AutoFixReport::default();
        stack.base.set_bone_key(2,0.4,skel.bones[2].rest_local,1e-5);
        assert_eq!(pin_reachable(&skel,&mut stack,&plants,0.,&mut report.skipped),1);
        assert_eq!(report.skipped.len(),1);
        assert!(report.skipped[0].contains("foot_l 0.600~0.900"));
        assert!(report.summary_ko().contains("건너뜀"));
        assert!(slide(&skel,&stack,&plants[1]) < 0.001);
    }

    #[test]
    fn overlap_requires_explicit_opt_in() {
        assert!(!AutoFixConfig::default().fix_self_collision);
        let legacy: AutoFixConfig = serde_json::from_str(r#"{"enabled":true}"#).unwrap();
        assert!(!legacy.fix_self_collision);
    }

    fn frames(skel: &Skeleton, stack: &LayerStack) -> Vec<Vec<Transform>> {
        frame_times(stack).iter().map(|&t| stack.evaluate(skel, t)).collect()
    }

    fn max_diff(a: &[Vec<Transform>], b: &[Vec<Transform>]) -> f32 {
        a.iter()
            .zip(b)
            .flat_map(|(x, y)| x.iter().zip(y))
            // Quaternion components, either sign: angle_between reads 7e-4 rad for equal ones.
            .map(|(p, q)| p.translation.distance(q.translation).max((p.rotation - q.rotation).length().min((p.rotation + q.rotation).length())))
            .fold(0.0, f32::max)
    }

    /// Hips 5 cm too low (feet 5 cm under the floor) while the body glides 15 cm forward over the
    /// legs, so both feet slide while they stand.
    fn sinking_slide() -> (Skeleton, LayerStack) {
        let skel = humanoid_skeleton();
        let mut clip = Clip::new_empty("slide", 1.0, 30.0);
        for (t, z) in [(0.0, 0.0), (1.0, 0.15)] {
            let mut tf = skel.bones[2].rest_local;
            tf.translation += Vec3::new(0.0, -0.05, z);
            clip.set_bone_key(2, t, tf, 1e-4);
        }
        let mut stack = LayerStack::from_base(clip);
        stack.auto_fix.enabled = true;
        (skel, stack)
    }

    /// Lowest foot height over the clip, and how far the left foot travels sideways from 0.1 s to
    /// 0.9 s. The pin eases in and out over its first and last 0.05 s, which here are the clip's ends.
    fn floor_and_slide(skel: &Skeleton, stack: &LayerStack) -> (f32, f32) {
        let times = frame_times(stack);
        let feet: Vec<(f64, Vec3, f32)> = times
            .iter()
            .map(|&t| {
                let w = skel.compute_world_matrices(&stack.evaluate(skel, t));
                let low = [18, 19, 22, 23].iter().map(|&b| w[b].w_axis.y).fold(f32::INFINITY, f32::min);
                (t, w[18].w_axis.truncate(), low)
            })
            .collect();
        let low = feet.iter().map(|f| f.2).fold(f32::INFINITY, f32::min);
        let held: Vec<glam::Vec2> =
            feet.iter().filter(|f| (0.1..=0.9).contains(&f.0)).map(|f| glam::Vec2::new(f.1.x, f.1.z)).collect();
        let slide = held.iter().map(|p| p.distance(held[0])).fold(0.0, f32::max);
        (low, slide)
    }

    #[test]
    fn turned_off_gives_back_the_motion_exactly() {
        let (skel, mut stack) = sinking_slide();
        let original = frames(&skel, &LayerStack { auto_fix: AutoFixConfig::default(), ..stack.clone() });
        refresh_auto_fix(&skel, &mut stack, None, &[]);
        assert!(stack.auto_fix_layer_index().is_some());
        stack.auto_fix.enabled = false;
        let report = refresh_auto_fix(&skel, &mut stack, None, &[]);
        let d = max_diff(&original, &frames(&skel, &stack));
        eprintln!("off vs original: max diff {d:e}");
        assert!(d < 1e-5 && !report.layer_present && stack.layers.is_empty());
    }

    #[test]
    fn a_second_refresh_changes_nothing() {
        let (skel, mut stack) = sinking_slide();
        refresh_auto_fix(&skel, &mut stack, None, &[]);
        let (once, first) = (stack.clone(), frames(&skel, &stack));
        refresh_auto_fix(&skel, &mut stack, None, &[]);
        let d = max_diff(&first, &frames(&skel, &stack));
        eprintln!("first vs second refresh: max diff {d:e}");
        assert_eq!(once, stack);
    }

    #[test]
    fn floor_and_foot_slide_both_get_smaller() {
        let (skel, mut stack) = sinking_slide();
        let (low0, slide0) = floor_and_slide(&skel, &stack);
        let report = refresh_auto_fix(&skel, &mut stack, None, &[]);
        let (low1, slide1) = floor_and_slide(&skel, &stack);
        eprintln!(
            "lowest foot {low0:.4} -> {low1:.4} m, left foot slide {slide0:.4} -> {slide1:.4} m; {} ({report:?})",
            report.summary_ko()
        );
        assert!(report.floor_frames_fixed > 0 && report.foot_plants_fixed > 0, "{report:?}");
        assert!(low1 > low0 + 0.03 && low1 > -0.005, "floor {low0} -> {low1}");
        assert!(slide1 < slide0 * 0.3, "slide {slide0} -> {slide1}");
        assert_eq!(stack.layers[0].name, AUTO_FIX_LAYER_NAME);
        assert!(report.summary_ko().contains("바닥 뚫림") && report.summary_ko().contains("발 미끄러짐"));
    }

    #[test]
    fn a_clean_clip_gets_no_layer() {
        let skel = humanoid_skeleton();
        let mut clip = Clip::new_empty("wave", 1.0, 30.0);
        for (t, a) in [(0.0, 0.0), (0.5, 0.6), (1.0, 0.0)] {
            let mut tf = skel.bones[9].rest_local;
            tf.rotation = (tf.rotation * Quat::from_rotation_x(a)).normalize();
            clip.set_bone_key(9, t, tf, 1e-4);
        }
        let mut stack = LayerStack::from_base(clip);
        stack.auto_fix.enabled = true;
        let report = refresh_auto_fix(&skel, &mut stack, None, &[]);
        eprintln!("clean clip: {} ({report:?})", report.summary_ko());
        assert!(stack.auto_fix_layer_index().is_none() && !report.layer_present);
        assert_eq!(report.summary_ko(), "고칠 문제 없음");
    }

    #[test]
    fn a_flip_playback_hides_is_not_reported_and_the_user_layer_stays_active() {
        let skel = humanoid_skeleton();
        let mut clip = Clip::new_empty("flip", 1.0, 30.0);
        let tf = |q: Quat| Transform::new(skel.bones[3].rest_local.translation, q, Vec3::ONE);
        clip.set_bone_key(3, 0.0, tf(Quat::IDENTITY), 1e-4);
        clip.set_bone_key(3, 1.0, tf(-Quat::from_rotation_y(0.2)), 1e-4);
        let mut stack = LayerStack::from_base(clip.clone());
        let user = stack.add_layer("mine", LayerMode::Additive);
        stack.auto_fix.enabled = true;
        let report = refresh_auto_fix(&skel, &mut stack, None, &[]);
        assert_eq!(report.flips_fixed, 0, "{report:?}");
        assert!(stack.auto_fix_layer_index().is_none());
        assert_eq!(stack.active_layer, Some(user));
        assert_eq!(stack.base, clip, "the user's keys were changed");
    }

    #[test]
    fn a_hand_through_the_chest_is_pushed_out() {
        let skel = humanoid_skeleton();
        let mut clip = Clip::new_empty("reach", 1.0, 30.0);
        for (t, a) in [(0.0, 0.0), (0.5, -0.9), (1.0, 0.0)] {
            let mut tf = skel.bones[13].rest_local;
            tf.rotation = (tf.rotation * Quat::from_rotation_x(a)).normalize();
            clip.set_bone_key(13, t, tf, 1e-4);
        }
        let mut stack = LayerStack::from_base(clip);
        // A ball on the chest right where the hand is half way: it reaches into the body there only.
        let w = skel.compute_world_matrices(&stack.evaluate(&skel, 0.5));
        let ball = w[15].w_axis.truncate();
        let col = BodyCollider { bone_index: 5, offset: ball - w[5].w_axis.truncate(), end_offset: ball - w[5].w_axis.truncate(), radius: 0.07, enabled: true };
        let gap = |stack: &LayerStack| skel.compute_world_matrices(&stack.evaluate(&skel, 0.5))[15].w_axis.truncate().distance(ball);
        let gap0 = gap(&stack);
        stack.auto_fix.enabled = true;
        let off = refresh_auto_fix(&skel, &mut stack, None, std::slice::from_ref(&col));
        assert_eq!(off.self_collision_frames_fixed, 0);
        assert!((gap(&stack) - gap0).abs() < 1e-5);
        stack.auto_fix.fix_self_collision = true;
        let report = refresh_auto_fix(&skel, &mut stack, None, &[col]);
        let gap1 = gap(&stack);
        eprintln!("hand to ball centre {gap0:.3} -> {gap1:.3} m; {} ({report:?})", report.summary_ko());
        assert!(report.self_collision_frames_fixed > 0 && gap1 > gap0 + 0.03, "{report:?}");
        assert!(report.summary_ko().contains("몸 뚫림"));
    }

    #[test]
    fn a_body_without_feet_says_it_skipped_the_feet() {
        let skel = crate::motion_ops::rigid_prop_skeleton();
        let mut stack = LayerStack::from_base(Clip::new_empty("t", 0.5, 30.0));
        stack.auto_fix.enabled = true;
        let report = refresh_auto_fix(&skel, &mut stack, None, &[]);
        assert_eq!(report.skipped, ["발을 찾지 못해 발 미끄러짐 보정을 건너뛰었습니다."]);
    }

    /// The body sinks 3 cm into the floor and glides 10 cm forward over its legs.
    fn quadruped_runs(skel: &Skeleton, root: usize) {
        let in_body = |b: usize| std::iter::successors(Some(b), |&x| skel.bones[x].parent).any(|x| x == root);
        let low = |p: &[Transform]| {
            let w = skel.compute_world_matrices(p);
            (0..w.len()).filter(|&b| in_body(b)).map(|b| w[b].w_axis.y).fold(f32::INFINITY, f32::min)
        };
        let sink = low(&skel.rest_pose()) + 0.03;
        let mut clip = Clip::new_empty("trot", 1.0, 30.0);
        for (t, z) in [(0.0, 0.0), (1.0, 0.1)] {
            let mut tf = skel.bones[root].rest_local;
            tf.translation += Vec3::new(0.0, -sink, z);
            clip.set_bone_key(root, t, tf, 1e-4);
        }
        let mut stack = LayerStack::from_base(clip);
        stack.auto_fix.enabled = true;
        let low0 = frames(skel, &stack).iter().map(|p| low(p)).fold(f32::INFINITY, f32::min);
        let report = refresh_auto_fix(skel, &mut stack, None, &[]);
        let low1 = frames(skel, &stack).iter().map(|p| low(p)).fold(f32::INFINITY, f32::min);
        eprintln!("quadruped ({} bones): lowest bone {low0:.3} -> {low1:.3} m; {} ({report:?})", skel.bones.len(), report.summary_ko());
        assert!(report.floor_frames_fixed > 0 && low1 > low0 + 0.02, "{report:?}");
        let again = stack.clone();
        refresh_auto_fix(skel, &mut stack, None, &[]);
        assert_eq!(again, stack);
        assert!(frames(skel, &stack).iter().flatten().all(|t| t.translation.is_finite() && t.rotation.is_finite()));
    }

    #[test]
    fn a_quadruped_runs_without_errors() {
        let skel = crate::limbs::tests::rig(crate::limbs::tests::HOUND);
        let root = crate::pose_tools::find_pelvis_or_root_bone(&skel).unwrap();
        quadruped_runs(&skel, root);

        let path = r"C:\Users\jin\Documents\DoM_SourceArt\Monster\D1_Hound_v2\out\SK_DOM_HoundV2.fbx";
        if !std::path::Path::new(path).exists() {
            eprintln!("skipped: {path} is not on this machine");
            return;
        }
        let model = crate::io::load_model(std::path::Path::new(path)).unwrap();
        let root = crate::pose_tools::find_pelvis_or_root_bone(&model.skeleton).unwrap();
        quadruped_runs(&model.skeleton, root);
        let mut stack = LayerStack::from_base(Clip::new_empty("t", 0.5, 30.0));
        stack.auto_fix.enabled = true;
        refresh_auto_fix(&model.skeleton, &mut stack, Some(&model.compute_bone_local_hulls()), &[]);
    }
}
