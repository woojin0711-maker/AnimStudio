//! Humanize: loosen pose-to-pose animation so it stops looking mechanical.
//!
//! Everything is baked into one Override layer, so the original keys stay untouched and the
//! layer weight works as an intensity slider. Running it again replaces that layer.

use std::collections::BTreeSet;
use std::f64::consts::TAU;

use glam::{EulerRot, Quat, Vec3};

use crate::clip::{slerp_shortest, Track};
use crate::curve::{eval_curve, CurveKey, TangentMode};
use crate::ik::{
    apply_pinned_limbs_ik, apply_world_rotation_delta, detect_humanoid_chains, translate_bone_world,
    BodyPartGroup, PartKinematicConfig,
};
use crate::layer::{LayerMode, LayerStack};
use crate::limbs::read_body;
use crate::physics::char_scale;
use crate::skeleton::{Skeleton, Transform};

pub const HUMANIZE_LAYER: &str = "Humanize";

#[derive(Debug, Clone)]
pub struct HumanizeConfig {
    /// Ease through the key poses on a curve instead of moving at constant speed between them.
    pub smooth_spacing: bool,
    /// Upper-body children lag behind their parents by `overlap_frames` per joint.
    pub overlap: bool,
    pub overlap_frames: f32,
    /// Breathing, weight shift and slow sway so held poses never freeze. 1.0 = subtle default.
    pub life: bool,
    pub life_strength: f32,
    /// The right arm runs `detwin_frames` behind the left so the sides do not move in lockstep.
    pub detwin: bool,
    pub detwin_frames: f32,
    /// Changes the sway pattern, so several characters can share one clip without matching.
    pub seed: u32,
    /// Wrap delays and fit sway cycles to the clip length so a looping clip stays seamless.
    pub seamless_loop: bool,
}

impl Default for HumanizeConfig {
    fn default() -> Self {
        Self {
            smooth_spacing: true,
            overlap: true,
            overlap_frames: 0.5,
            life: true,
            life_strength: 1.0,
            detwin: true,
            detwin_frames: 2.0,
            seed: 1,
            seamless_loop: false,
        }
    }
}

/// Bakes the humanized motion of the active stack into a fresh "Humanize" Override layer.
/// Returns (layer index, keyed frame count).
pub fn bake_humanize_to_layer(
    skeleton: &Skeleton,
    target: &mut LayerStack,
    cfg: &HumanizeConfig,
) -> Result<(usize, usize), String> {
    let n = skeleton.bones.len();
    if n == 0 {
        return Err("스켈레톤이 비어 있습니다.".to_string());
    }
    // Work from the motion without any earlier result, so running twice does not stack up.
    // A copy, so a failed run leaves the stack untouched.
    let mut work = target.clone();
    while let Some(i) = work.layers.iter().position(|l| l.name == HUMANIZE_LAYER) {
        work.remove_layer(i);
    }
    let stack = &mut work;

    let dur = stack.duration();
    let fps = stack.fps() as f64;
    let steps = ((dur * fps).round() as usize).max(1);
    let times: Vec<f64> = (0..=steps)
        .map(|i| if i == steps { dur } else { i as f64 / fps })
        .collect();

    let key_times = bone_key_times(stack, n);
    let animated: Vec<usize> = (0..n).filter(|&b| !key_times[b].is_empty()).collect();

    // 1. Spacing: one pose per frame, eased through the key poses.
    let mut frames = if cfg.smooth_spacing {
        smooth_spacing_frames(skeleton, stack, &times, &key_times)
    } else {
        times.iter().map(|&t| stack.evaluate(skeleton, t)).collect()
    };
    let mut affected: BTreeSet<usize> = animated.iter().copied().collect();

    // 2 + 4. Overlap and de-twin: delay each animated bone's own rotation.
    let delays = bone_delays(skeleton, cfg, fps);
    if animated.iter().any(|&b| delays[b] > 0.0) {
        let src = frames.clone();
        for (fi, &t) in times.iter().enumerate() {
            for &b in &animated {
                if delays[b] <= 0.0 {
                    continue;
                }
                let mut ts = t - delays[b];
                if ts < 0.0 {
                    ts = if cfg.seamless_loop { ts + dur } else { 0.0 };
                }
                frames[fi][b].rotation = sample_rotation(&times, &src, b, ts);
            }
        }
    }

    // 3. Life: breathing, weight shift and sway on top.
    if cfg.life && cfg.life_strength > 0.0 {
        affected.extend(apply_life(skeleton, &mut frames, &times, dur, cfg));
    }

    if affected.is_empty() {
        return Err("움직이는 본이 없습니다. 키를 찍거나 Life를 켜세요.".to_string());
    }

    let li = stack.add_layer(HUMANIZE_LAYER, LayerMode::Override);
    let clip = &mut stack.layers[li].clip;
    clip.duration = dur;
    for (fi, &t) in times.iter().enumerate() {
        for &b in &affected {
            clip.set_bone_key(b, t, frames[fi][b], 1e-6);
        }
    }
    *target = work;
    Ok((li, times.len()))
}

/// Key times per bone, from every enabled clip that drives it.
fn bone_key_times(stack: &LayerStack, n: usize) -> Vec<Vec<f64>> {
    let mut out = vec![Vec::new(); n];
    let mut push = |tr: &Track| {
        if let Some(v) = out.get_mut(tr.bone_index) {
            v.extend(tr.translations.iter().map(|k| k.0));
            v.extend(tr.rotations.iter().map(|k| k.0));
            v.extend(tr.scales.iter().map(|k| k.0));
        }
    };
    stack.base.tracks.iter().for_each(&mut push);
    for layer in stack.layers.iter().filter(|l| l.enabled && l.weight > 0.0) {
        for tr in &layer.clip.tracks {
            if layer.bone_mask.is_empty() || layer.bone_mask.contains(&tr.bone_index) {
                push(tr);
            }
        }
    }
    for v in &mut out {
        v.sort_by(f64::total_cmp);
        v.dedup_by(|a, b| (*a - *b).abs() < 1e-6);
    }
    out
}

/// Per-frame poses where every bone follows a smooth curve through its key poses
/// (the same Auto curve the Graph Editor draws) instead of straight lines.
fn smooth_spacing_frames(
    skeleton: &Skeleton,
    stack: &LayerStack,
    times: &[f64],
    key_times: &[Vec<f64>],
) -> Vec<Vec<Transform>> {
    let mut out: Vec<Vec<Transform>> = times.iter().map(|&t| stack.evaluate(skeleton, t)).collect();

    // Evaluate the full stack once per distinct key time.
    let mut all: Vec<f64> = key_times.concat();
    all.sort_by(f64::total_cmp);
    all.dedup_by(|a, b| (*a - *b).abs() < 1e-6);
    let poses: Vec<Vec<Transform>> = all.iter().map(|&t| stack.evaluate(skeleton, t)).collect();
    let pose_at = |t: f64| &poses[all.partition_point(|&x| x < t - 1e-6).min(all.len() - 1)];

    for (b, kt) in key_times.iter().enumerate() {
        // With two keys a curve is the same straight line.
        if kt.len() < 3 {
            continue;
        }
        // Translation xyz, rotation xyzw (signs aligned so it takes the short way), scale xyz.
        let mut curves: [Vec<CurveKey>; 10] = Default::default();
        let mut prev_q: Option<Quat> = None;
        for &t in kt {
            let tf = pose_at(t)[b];
            let mut q = tf.rotation;
            if prev_q.is_some_and(|p| p.dot(q) < 0.0) {
                q = -q;
            }
            prev_q = Some(q);
            let vals = [
                tf.translation.x,
                tf.translation.y,
                tf.translation.z,
                q.x,
                q.y,
                q.z,
                q.w,
                tf.scale.x,
                tf.scale.y,
                tf.scale.z,
            ];
            for (c, v) in curves.iter_mut().zip(vals) {
                c.push(CurveKey::new(t, v, TangentMode::Auto));
            }
        }
        let (first, last) = (kt[0], kt[kt.len() - 1]);
        for (fi, &t) in times.iter().enumerate() {
            if t <= first || t >= last {
                continue;
            }
            let v: Vec<f32> = curves.iter().map(|c| eval_curve(c, t, true).unwrap_or(0.0)).collect();
            out[fi][b] = Transform::new(
                Vec3::new(v[0], v[1], v[2]),
                Quat::from_xyzw(v[3], v[4], v[5], v[6]).normalize(),
                Vec3::new(v[7], v[8], v[9]),
            );
        }
    }
    out
}

/// Delay in seconds per bone: overlap grows one step per joint above the pelvis (legs excluded
/// so the feet stay planted), and the right arm gets the de-twin offset on top.
fn bone_delays(skeleton: &Skeleton, cfg: &HumanizeConfig, fps: f64) -> Vec<f64> {
    let n = skeleton.bones.len();
    let mut delays = vec![0.0; n];
    let Some(pelvis) = detect_humanoid_chains(skeleton).pelvis else {
        return delays;
    };
    let body = read_body(skeleton);
    let leg_roots: Vec<usize> = body.feet().map(|l| l.joints[0]).collect();
    let right_arm_root = body
        .limbs
        .iter()
        .find(|l| l.part == BodyPartGroup::RightArm && !l.stands)
        .map(|a| a.carrier.unwrap_or(a.joints[0]));

    for (b, delay) in delays.iter_mut().enumerate() {
        let (mut depth, mut under_pelvis, mut in_leg, mut in_right_arm) = (0usize, false, false, false);
        let mut cur = b;
        loop {
            if cur == pelvis {
                under_pelvis = true;
                break;
            }
            in_leg |= leg_roots.contains(&cur);
            in_right_arm |= Some(cur) == right_arm_root;
            depth += 1;
            match skeleton.bones[cur].parent {
                Some(p) => cur = p,
                None => break,
            }
        }
        let mut frames = 0.0;
        if cfg.overlap && under_pelvis && !in_leg {
            frames += cfg.overlap_frames.max(0.0) as f64 * depth.min(6) as f64;
        }
        if cfg.detwin && in_right_arm {
            frames += cfg.detwin_frames.max(0.0) as f64;
        }
        *delay = frames / fps.max(1.0);
    }
    delays
}

fn sample_rotation(times: &[f64], frames: &[Vec<Transform>], bone: usize, t: f64) -> Quat {
    let i1 = times.partition_point(|&x| x < t).min(times.len() - 1);
    let i0 = i1.saturating_sub(1);
    let span = times[i1] - times[i0];
    let a = if span > 1e-9 { ((t - times[i0]) / span).clamp(0.0, 1.0) } else { 1.0 };
    slerp_shortest(frames[i0][bone].rotation, frames[i1][bone].rotation, a as f32)
}

/// Adds breathing, weight shift and sway; returns every bone it touched.
fn apply_life(
    skeleton: &Skeleton,
    frames: &mut [Vec<Transform>],
    times: &[f64],
    dur: f64,
    cfg: &HumanizeConfig,
) -> Vec<usize> {
    let chains = detect_humanoid_chains(skeleton);
    let body = read_body(skeleton);
    let s = cfg.life_strength;
    let rest_world = skeleton.compute_world_matrices(&skeleton.rest_pose());
    let wpos = |b: usize| rest_world[b].transform_point3(Vec3::ZERO);

    // The character's left-right axis from the hips; world X if there are no legs.
    let hip = |part| body.limbs.iter().find(|l| l.part == part).map(|l| l.joints[0]);
    let lateral = match (hip(BodyPartGroup::LeftLeg), hip(BodyPartGroup::RightLeg)) {
        (Some(l), Some(r)) => {
            let v = wpos(r) - wpos(l);
            Vec3::new(v.x, 0.0, v.z).try_normalize().unwrap_or(Vec3::X)
        }
        _ => Vec3::X,
    };
    let forward = Vec3::Y.cross(lateral).try_normalize().unwrap_or(Vec3::Z);
    let fit = |f: f64| {
        if cfg.seamless_loop && dur > 1e-3 {
            (f * dur).round().max(1.0) / dur
        } else {
            f
        }
    };
    let breath_f = fit(1.0 / 3.6);
    let shift_f = fit(1.0 / 5.5);
    let shift_phase = TAU * unit(hash(cfg.seed, 0, 999));

    // Clavicles rotate about the forward axis; pick the sign that lifts each shoulder.
    let arms = || body.limbs.iter().filter(|l| !l.stands);
    let clavicles: Vec<(usize, f32)> = arms()
        .filter_map(|a| {
            let c = a.carrier?;
            let lift = forward.cross(wpos(a.joints[0]) - wpos(c)).y;
            (lift.abs() > 1e-6).then_some((c, lift.signum()))
        })
        .collect();

    // Sway amplitude in degrees per bone.
    let mut sway: Vec<(usize, f32)> = Vec::new();
    sway.extend(chains.spine_chain.iter().map(|&b| (b, 0.35)));
    sway.extend(chains.neck_head_chain.iter().map(|&b| (b, 0.7)));
    sway.extend((0..skeleton.bones.len()).filter(|&b| body.parts[b] == BodyPartGroup::Tail).map(|b| (b, 0.7)));
    for a in arms() {
        sway.extend(a.carrier.map(|c| (c, 0.3)));
        sway.push((a.joints[0], 0.5));
        sway.extend(a.joints[1..a.joints.len() - 1].iter().map(|&b| (b, 0.4)));
    }

    // Hip sway needs legs on both sides so the feet can be held in place.
    let pelvis = chains.pelvis.filter(|_| body.feet().count() >= 2);
    let size = char_scale(skeleton);
    // No joint limits: they would pull knees the original motion already bends past them.
    let feet_pins = PartKinematicConfig {
        pinned: body.feet().map(|l| l.end()).collect(),
        apply_limits: false,
        ..Default::default()
    };

    for (pose, &t) in frames.iter_mut().zip(times) {
        let reference = pose.clone();
        let breath = (TAU * breath_f * t).sin() as f32 * s;
        if !chains.spine_chain.is_empty() {
            let per_bone = 1.0f32.to_radians() * breath / chains.spine_chain.len() as f32;
            for &b in &chains.spine_chain {
                apply_world_rotation_delta(skeleton, pose, b, Quat::from_axis_angle(lateral, per_bone), false);
            }
        }
        for &(c, sign) in &clavicles {
            let lift = Quat::from_axis_angle(forward, sign * 0.6f32.to_radians() * breath);
            apply_world_rotation_delta(skeleton, pose, c, lift, false);
        }
        if let Some(p) = pelvis {
            let shift = (TAU * shift_f * t + shift_phase).sin() as f32 * 0.006 * size * s;
            translate_bone_world(skeleton, pose, p, lateral * shift);
        }
        for &(b, amp) in &sway {
            let a = amp.to_radians() * s;
            let n = |axis: u32| noise(cfg.seed, b, axis, t, &fit) as f32 * a;
            pose[b].rotation = (pose[b].rotation * Quat::from_euler(EulerRot::XYZ, n(0), n(1), n(2))).normalize();
        }
        if pelvis.is_some() {
            *pose = apply_pinned_limbs_ik(skeleton, &reference, pose, &feet_pins);
        }
    }

    let mut touched: Vec<usize> = sway.iter().map(|&(b, _)| b).collect();
    touched.extend(clavicles.iter().map(|&(c, _)| c));
    if let Some(p) = pelvis {
        touched.push(p);
        for l in body.feet() {
            touched.extend(l.joints.iter().chain(&l.tip));
        }
    }
    touched
}

/// Smooth noise in [-1, 1]: three slow sine waves (0.15 to 0.6 Hz) with seeded rates and phases.
fn noise(seed: u32, bone: usize, axis: u32, t: f64, fit: &impl Fn(f64) -> f64) -> f64 {
    (0..3u32)
        .map(|k| {
            let f = fit(0.15 + 0.45 * unit(hash(seed, bone as u32, axis * 3 + k)));
            let phase = TAU * unit(hash(seed, bone as u32, 100 + axis * 3 + k));
            (TAU * f * t + phase).sin()
        })
        .sum::<f64>()
        / 3.0
}

fn hash(a: u32, b: u32, c: u32) -> u32 {
    // splitmix64 finalizer
    let mut x = ((a as u64) << 42) ^ ((b as u64) << 21) ^ c as u64;
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    (x ^ (x >> 31)) as u32
}

fn unit(h: u32) -> f64 {
    h as f64 / u32::MAX as f64
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clip::Clip;
    use crate::ik::tests::humanoid_skeleton;

    fn only(f: impl FnOnce(&mut HumanizeConfig)) -> HumanizeConfig {
        let mut cfg = HumanizeConfig {
            smooth_spacing: false,
            overlap: false,
            life: false,
            detwin: false,
            ..Default::default()
        };
        f(&mut cfg);
        cfg
    }

    fn angle_deg(q: Quat) -> f32 {
        q.angle_between(Quat::IDENTITY).to_degrees()
    }

    fn ramp_stack(bones: &[usize]) -> LayerStack {
        let skel = humanoid_skeleton();
        let mut base = Clip::new_empty("ramp", 1.0, 30.0);
        for &b in bones {
            let rest = skel.bones[b].rest_local;
            base.set_bone_key(b, 0.0, Transform::new(rest.translation, Quat::IDENTITY, rest.scale), 1e-6);
            let turned = Transform::new(rest.translation, Quat::from_rotation_x(60f32.to_radians()), rest.scale);
            base.set_bone_key(b, 1.0, turned, 1e-6);
        }
        LayerStack::from_base(base)
    }

    #[test]
    fn smooth_spacing_eases_out_of_and_into_held_keys() {
        let skel = humanoid_skeleton();
        let spine = 3;
        let rest = skel.bones[spine].rest_local;
        let at = |deg: f32| Transform::new(rest.translation, Quat::from_rotation_x(deg.to_radians()), rest.scale);
        let mut base = Clip::new_empty("hold", 0.9, 30.0);
        for (t, deg) in [(0.0, 0.0), (0.3, 0.0), (0.6, 90.0), (0.9, 90.0)] {
            base.set_bone_key(spine, t, at(deg), 1e-6);
        }
        let mut stack = LayerStack::from_base(base);
        let linear = angle_deg(stack.evaluate(&skel, 0.4)[spine].rotation);

        bake_humanize_to_layer(&skel, &mut stack, &only(|c| c.smooth_spacing = true)).unwrap();
        let eased = angle_deg(stack.evaluate(&skel, 0.4)[spine].rotation);
        assert!((linear - 30.0).abs() < 0.5, "linear {linear}");
        // A third of the way out of a hold, the eased curve (same Auto curve as the Graph Editor) lags constant speed.
        assert!(eased > 23.0 && eased < 28.5, "eased {eased}");
        // The hold stays a hold: no dip before the move starts.
        assert!(angle_deg(stack.evaluate(&skel, 0.15)[spine].rotation) < 0.5);
        // Key poses are kept exactly.
        assert!((angle_deg(stack.evaluate(&skel, 0.6)[spine].rotation) - 90.0).abs() < 0.1);
    }

    #[test]
    fn overlap_and_detwin_delay_upper_body_but_not_legs() {
        let skel = humanoid_skeleton();
        let (spine_01, head, upperarm_l, upperarm_r, thigh_l) = (3, 7, 9, 13, 16);
        let mut stack = ramp_stack(&[spine_01, head, upperarm_l, upperarm_r, thigh_l]);
        let cfg = only(|c| {
            c.overlap = true;
            c.overlap_frames = 1.0;
            c.detwin = true;
            c.detwin_frames = 2.0;
        });
        bake_humanize_to_layer(&skel, &mut stack, &cfg).unwrap();
        let pose = stack.evaluate(&skel, 0.5);
        // 60 degrees over 1 s; each joint above the pelvis adds one frame (1/30 s) of lag.
        let expect = |frames: f32| 60.0 * (0.5 - frames / 30.0);
        assert!((angle_deg(pose[spine_01].rotation) - expect(1.0)).abs() < 0.3);
        assert!((angle_deg(pose[head].rotation) - expect(5.0)).abs() < 0.3);
        assert!((angle_deg(pose[upperarm_l].rotation) - expect(5.0)).abs() < 0.3);
        assert!((angle_deg(pose[upperarm_r].rotation) - expect(7.0)).abs() < 0.3);
        assert!((angle_deg(pose[thigh_l].rotation) - expect(0.0)).abs() < 0.3);
    }

    #[test]
    fn life_moves_a_held_pose_subtly_and_keeps_feet_planted() {
        let skel = humanoid_skeleton();
        let (pelvis, head, foot_l, foot_r) = (2, 7, 18, 22);
        let mut base = Clip::new_empty("stand", 4.0, 30.0);
        base.set_bone_key(pelvis, 0.0, skel.bones[pelvis].rest_local, 1e-6);
        let mut stack = LayerStack::from_base(base);
        bake_humanize_to_layer(&skel, &mut stack, &only(|c| c.life = true)).unwrap();

        let rest = skel.rest_pose();
        let rest_w = skel.compute_world_matrices(&rest);
        let pos = |w: &[glam::Mat4], b: usize| w[b].transform_point3(Vec3::ZERO);
        let (mut max_head, mut max_hip) = (0.0f32, 0.0f32);
        for f in 0..=120 {
            let pose = stack.evaluate(&skel, f as f64 / 30.0);
            let w = skel.compute_world_matrices(&pose);
            for foot in [foot_l, foot_r] {
                assert!((pos(&w, foot) - pos(&rest_w, foot)).length() < 1e-3, "foot moved at frame {f}");
            }
            max_head = max_head.max(pose[head].rotation.angle_between(rest[head].rotation).to_degrees());
            max_hip = max_hip.max((pos(&w, pelvis) - pos(&rest_w, pelvis)).length());
        }
        assert!(max_head > 0.1 && max_head < 4.0, "head sway {max_head}");
        assert!(max_hip > 0.001 && max_hip < 0.02, "hip shift {max_hip}");
    }

    #[test]
    fn running_twice_replaces_the_layer_instead_of_stacking() {
        let skel = humanoid_skeleton();
        let mut stack = ramp_stack(&[3, 7]);
        let cfg = HumanizeConfig::default();
        bake_humanize_to_layer(&skel, &mut stack, &cfg).unwrap();
        let first = stack.evaluate(&skel, 0.5);
        bake_humanize_to_layer(&skel, &mut stack, &cfg).unwrap();
        assert_eq!(stack.layers.iter().filter(|l| l.name == HUMANIZE_LAYER).count(), 1);
        let second = stack.evaluate(&skel, 0.5);
        for (a, b) in first.iter().zip(&second) {
            assert!(a.rotation.abs_diff_eq(b.rotation, 1e-5));
        }
    }

    #[test]
    fn real_glb_stays_close_to_the_original_and_keeps_feet() {
        let glb = std::path::Path::new(r"D:\3dmaking\outputs\heavenly_demon_motion\HeavenlyDemon_motions.glb");
        if !glb.exists() {
            return;
        }
        let model = crate::io::load_model(glb).expect("load glb");
        let skel = &model.skeleton;
        let chains = detect_humanoid_chains(skel);
        let feet = [chains.left_leg.unwrap().end, chains.right_leg.unwrap().end];
        let head = *chains.neck_head_chain.last().unwrap();
        for clip in model.clips.iter().take(3) {
            let original = LayerStack::from_base(clip.clone());
            let mut stack = original.clone();
            bake_humanize_to_layer(skel, &mut stack, &HumanizeConfig::default()).unwrap();
            let (mut max_foot, mut max_head) = (0.0f32, 0.0f32);
            let frames = (clip.duration * clip.fps as f64).round() as usize;
            for f in 0..=frames {
                let t = (f as f64 / clip.fps as f64).min(clip.duration);
                let a = original.evaluate(skel, t);
                let b = stack.evaluate(skel, t);
                assert!(b.iter().all(|tf| tf.rotation.is_finite() && tf.translation.is_finite()));
                let (wa, wb) = (skel.compute_world_matrices(&a), skel.compute_world_matrices(&b));
                for &foot in &feet {
                    let d = wa[foot].transform_point3(Vec3::ZERO) - wb[foot].transform_point3(Vec3::ZERO);
                    max_foot = max_foot.max(d.length());
                }
                max_head = max_head.max(a[head].rotation.angle_between(b[head].rotation).to_degrees());
            }
            eprintln!("{}: foot drift {max_foot:.4} m, head change {max_head:.2} deg", clip.name);
            // Feet stay planted; the head moves (overlap on these fast moves reaches about 23 degrees).
            assert!(max_foot < 0.005, "{}: foot drift {max_foot}", clip.name);
            assert!(max_head > 0.1, "{}: head change {max_head}", clip.name);
        }
    }
}
