//! How a motion moves, in numbers: how fast the striking part goes, whether the hips lead it, how
//! far the body travels and sinks, how long the follow-through holds and how sparse the keys are.
//! Speeds and distances are also given in standing hip heights (`_h`, `_hs`), so characters of
//! different sizes compare.

use glam::{Quat, Vec3};
use serde::Serialize;

use crate::clip::sample_track_quat;
use crate::constraints::ConstraintKind;
use crate::curve::unwrap_angle_deg;
use crate::ik::find_non_twist_parent;
use crate::layer::LayerStack;
use crate::limbs::read_body;
use crate::motion_ops::bone_for_role;
use crate::pose_tools::{character_forward, collect_subtree_bones, find_pelvis_or_root_bone};
use crate::skeleton::{Skeleton, Transform};
use crate::twist::{detect_twist_bindings, signed_twist};

/// One frame where a bone jumps away and straight back.
#[derive(Debug, Clone, Serialize)]
pub struct Spike {
    pub bone: String,
    pub frame: usize,
    /// `position` or `rotation`.
    pub kind: &'static str,
}

/// A jump away and straight back that takes half a frame, so a look at whole frames can miss it.
#[derive(Debug, Clone, Serialize)]
pub struct SubframeSpike {
    pub bone: String,
    pub frame_f32: f32,
    /// `position` (then `value` is in cm) or `rotation` (in degrees).
    pub kind: &'static str,
    /// The larger of the two half-frame steps.
    pub value: f32,
}

/// A bone that is suddenly somewhere else and stays there, like a foot whose hold lets go.
#[derive(Debug, Clone, Serialize)]
pub struct OneWaySnap {
    pub bone: String,
    /// The first frame at the new place.
    pub frame: usize,
    pub step_cm: f32,
    /// The steps one frame before and after.
    pub prev_cm: f32,
    pub next_cm: f32,
}

/// The striking part slows down where it should still be speeding up.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SpeedDip {
    pub frame: usize,
    pub prev_ms: f32,
    pub curr_ms: f32,
}

/// A hand turned about the forearm further or faster than a wrist does.
#[derive(Debug, Clone, Serialize)]
pub struct WristRollWarning {
    pub bone: String,
    /// `excessive_roll` (`deg` is the largest angle from rest), `large_roll_span` (from the lowest to
    /// the highest angle of the clip, reached on `frame`) or `fast_roll_step` (into `frame`).
    pub kind: &'static str,
    pub frame: usize,
    pub deg: f32,
    pub distributed: bool,
}

/// Rotation tangents that swing a bone off the way between its two keys.
#[derive(Debug, Clone, Serialize)]
pub struct EulerFlipWarning {
    pub bone: String,
    /// Where it is furthest off, of the frames between two keys.
    pub frame_f32: f32,
    pub deviation_deg: f32,
}

/// A forearm twist bone that wrings the forearm instead of spreading the hand's roll over it.
#[derive(Debug, Clone, Serialize)]
pub struct TwistOrderWarning {
    pub bone: String,
    pub frame: usize,
    pub twist_deg: f32,
    pub driver_deg: f32,
    /// `opposite_sign` (turns against the hand) or `inverted_order` (more than the one nearer the hand).
    pub reason: &'static str,
}

/// `None` where the rig has no such bone or the clip has no such moment.
#[derive(Debug, Clone, Default, Serialize)]
pub struct DynamicsReport {
    pub frames: usize,
    pub fps: f32,
    pub standing_pelvis_h: Option<f32>,
    /// Top speed of the striking part seen from the hips, in hip heights per second.
    pub strike_rel_peak_hs: Option<f32>,
    pub strike_world_peak_hs: Option<f32>,
    pub strike_peak_frame: Option<usize>,
    /// The largest speed-up from one 1/30 second to the next in the 0.1 second up to the peak.
    pub accel_1f_ratio: Option<f32>,
    pub pelvis_peak_frame: Option<usize>,
    /// Positive when the hips peak before the striking part. Told in 30 fps frames whatever the clip has.
    pub pelvis_lead_frames: Option<i64>,
    /// How far the hips have gone forward from frame 0 to the strike.
    pub pelvis_advance_h: Option<f32>,
    pub pelvis_drop_pct: Option<f32>,
    pub stance_width_hit_h: Option<f32>,
    /// In 30 fps frames, like `pelvis_lead_frames`.
    pub follow_hold_frames: Option<usize>,
    pub ball_min_y_m: Option<f32>,
    /// The furthest a foot tip slides over the floor from one frame to the next, told for a 1/30 second frame.
    pub ball_ground_slip_cm: Option<f32>,
    pub pre_hit_speed_dips: Vec<SpeedDip>,
    /// Of the base clip only. `layer_keys_max` and `constraint_target_keys_max` show the keys it does not.
    pub body_keys_median: Option<usize>,
    pub body_key_density_pct: Option<f32>,
    pub layer_keys_max: usize,
    pub constraint_target_keys_max: usize,
    pub isolated_spikes_count: usize,
    pub isolated_spikes_hard: usize,
    pub subframe_spikes_hard: usize,
    /// The first eight.
    pub isolated_spikes: Vec<Spike>,
    /// Every bone, sampled twice per frame.
    pub subframe_spikes_count: usize,
    /// The eight worst.
    pub subframe_spikes: Vec<SubframeSpike>,
    /// Without the striking bone and what hangs from it: a hit is meant to be sudden.
    pub one_way_snaps_count: usize,
    /// The eight worst.
    pub one_way_snaps: Vec<OneWaySnap>,
    /// Up to eight examples per channel. Mild roll is advisory.
    pub wrist_roll_warnings: Vec<WristRollWarning>,
    pub euler_flip_warnings: Vec<EulerFlipWarning>,
    pub twist_order_warnings: Vec<TwistOrderWarning>,
}

// Each sample contains the angular path since the previous sample, in degrees.
// Clip the boundary intervals instead of assuming a fixed number of frames.
pub(crate) fn timing_defects(samples: &[(f32, f32)], at: f32, hold: Option<(f32, f32)>) -> Option<serde_json::Value> {
    if samples.first()?.0 > at - 0.2 + 1e-5 || samples.last()?.0 < at + 0.1 - 1e-5 {
        return None;
    }
    let measure = |a: f32, b: f32| {
        let mut sum = 0.;
        let mut peak = 0f32;
        for pair in samples.windows(2) {
            let l = pair[0].0;
            let (r, angle) = pair[1];
            let overlap = r.min(b) - l.max(a);
            if overlap > 1e-6 {
                let speed = angle / (r - l);
                sum += speed * overlap;
                peak = peak.max(speed);
            }
        }
        (sum, peak)
    };
    let (drive, peak) = measure(at - 0.2, at);
    let before = measure(at - 0.1, at).0;
    let (start, release) = hold.unwrap_or((at, at));
    let after = measure(at, start).0 + measure(release, release + 0.1).0;
    let windup = measure(at - 0.3, at - 0.1).0;
    if drive < 1. || before < 1. {
        return None;
    }
    let ratio = peak * 0.2 / drive;
    let defects = [ratio < 1.5, after < before * 0.12, windup < before * 0.12];
    (defects.iter().filter(|&&x|x).count()>=2).then(||serde_json::json!({"contact_s":at,"follow_through_s":release,"peak_over_mean":ratio,"windup_deg":windup,"before_deg":before,"after_deg":after,"defects":defects,"limit":[1.5,0.12,0.12]}))
}

/// Index of the first largest value, `None` when nothing moves.
fn peak(speeds: &[f32]) -> Option<usize> {
    let mut best = None;
    let mut top = 1e-3;
    for (i, &s) in speeds.iter().enumerate() {
        if s > top {
            (best, top) = (Some(i), s);
        }
    }
    best
}

fn flat(v: Vec3) -> Vec3 {
    Vec3::new(v.x, 0.0, v.z)
}

/// `strike` is the striking part: a bone and a point in its space (a weapon tip, or zero).
/// `standing` is the pose whose hip height everything is measured by. `body` are the bones a pose
/// is made with; fingers and cloth would drown the key counts and the spikes.
pub fn analyze_dynamics(
    skel: &Skeleton,
    stack: &LayerStack,
    strike: Option<(usize, Vec3)>,
    standing: &[Transform],
    body: &[usize],
) -> DynamicsReport {
    let fps = stack.fps();
    let times = stack.sample_times();
    let n = times.len();
    let rate = |i| crate::layer::sample_rate(&times, i) as f32;
    // Windows and thresholds below were set on 30 fps clips.
    let k = fps / 30.0;
    let frames30 = |f: f32| (f * k).round() as usize;
    // A saved weapon can hang from a bone this skeleton does not have.
    let strike = strike.filter(|&(b, _)| b < skel.bones.len());

    let feet = [bone_for_role(skel, "Foot_L"), bone_for_role(skel, "Foot_R")];
    let balls: Vec<usize> = read_body(skel).feet().map(|l| l.tip.unwrap_or(l.end())).collect();
    let mut out = DynamicsReport { frames: n, fps, ..Default::default() };
    let Some(pelvis) = find_pelvis_or_root_bone(skel) else { return out };

    let mut hips = Vec::with_capacity(n);
    let mut hits = Vec::with_capacity(n);
    let mut stance = Vec::with_capacity(n);
    let mut ball_path: Vec<Vec<Vec3>> = vec![Vec::with_capacity(n); balls.len()];
    // Every bone, twice per frame.
    let mut halves: Vec<Vec<(Vec3, Quat)>> = vec![Vec::with_capacity(2 * n); skel.bones.len()];
    let half_times: Vec<_> = times.windows(2)
        .flat_map(|w| [w[0], (w[0] + w[1]) * 0.5])
        .chain(std::iter::once(times[n - 1])).collect();
    let mut sample = stack.sampler(skel);
    for (half, &time) in half_times.iter().enumerate() {
        let pose = sample(time);
        let world = skel.compute_world_matrices(&pose);
        for (list, m) in halves.iter_mut().zip(&world) {
            list.push((m.w_axis.truncate(), m.to_scale_rotation_translation().1));
        }
        if half % 2 == 1 {
            continue;
        }
        let at = |b: usize| world[b].w_axis.truncate();
        hips.push(at(pelvis));
        hits.extend(strike.map(|(b, p)| world[b].transform_point3(p)));
        if let [Some(l), Some(r)] = feet {
            stance.push(flat(at(l) - at(r)).length());
        }
        for (path, &b) in ball_path.iter_mut().zip(&balls) {
            path.push(at(b));
            out.ball_min_y_m = Some(out.ball_min_y_m.map_or(at(b).y, |y| y.min(at(b).y)));
        }
    }

    let stand = skel.compute_world_matrices(standing);
    let grounded = 0.01 + balls.iter().map(|&b| stand[b].w_axis.y).fold(f32::INFINITY, f32::min);
    out.ball_ground_slip_cm = ball_path
        .iter()
        .flat_map(|p| p.windows(2).enumerate())
        .filter(|(_, w)| w[0].y <= grounded && w[1].y <= grounded)
        .map(|(i, w)| flat(w[1] - w[0]).length() * 100.0 * (rate(i + 1) / 30.))
        .reduce(f32::max);

    let height = stand[pelvis].w_axis.y;
    let height = (height > 1e-3).then_some(height);
    out.standing_pelvis_h = height;
    let in_h = |m: f32| height.map(|h| m / h);
    out.pelvis_drop_pct = in_h(hips.iter().map(|p| p.y).fold(f32::INFINITY, f32::min)).map(|low| (1.0 - low) * 100.0);

    // Speed `i` is from frame `i` to `i + 1`, and is told as frame `i + 1`.
    let speeds = |points: &[Vec3]| -> Vec<f32> { points.windows(2).enumerate().map(|(i, w)| w[1].distance(w[0]) * rate(i + 1)).collect() };
    let hip_speed = speeds(&hips);
    let world_speed = speeds(&hits);
    let rel: Vec<Vec3> = hits.iter().zip(&hips).map(|(s, p)| *s - *p).collect();
    let rel_speed = speeds(&rel);
    out.strike_rel_peak_hs = peak(&rel_speed).and_then(|i| in_h(rel_speed[i]));

    let struck = peak(&world_speed);
    // The step-in belongs to the strike; the first frames settle from the last clip and the walk
    // back comes long after.
    let from = struck.map_or(0, |i| i.min(frames30(4.0)));
    let to = struck.map_or(hip_speed.len(), |i| (i + 1 + frames30(8.0)).min(hip_speed.len()));
    out.pelvis_peak_frame = peak(&hip_speed[from..to]).map(|i| from + i + 1);

    if let Some(i) = struck {
        let hit = i + 1;
        out.strike_peak_frame = Some(hit);
        out.strike_world_peak_hs = in_h(world_speed[i]);
        // The speed over 1/30 second, which is one frame of the clips this number was judged by.
        let step = frames30(1.0).max(1);
        let speed_to = |j: usize| world_speed[j + 1 - step..=j].iter().sum::<f32>() / step as f32;
        out.accel_1f_ratio = (0..3)
            .filter_map(|back| i.checked_sub(back * step).filter(|&j| j + 1 >= 2 * step))
            .map(|j| speed_to(j) / speed_to(j - step).max(0.2))
            .reduce(f32::max);
        // Below 0.2 m/s it is still, and a wobble there is no hesitation.
        let held = 0.75_f32.powf(1.0 / k);
        out.pre_hit_speed_dips = (hit.saturating_sub(frames30(3.0)).max(2)..hit)
            .map(|frame| SpeedDip { frame, prev_ms: world_speed[frame - 2], curr_ms: world_speed[frame - 1] })
            .filter(|d| d.prev_ms > 0.2 && d.curr_ms < held * d.prev_ms)
            .collect();
        out.pelvis_lead_frames = out.pelvis_peak_frame.map(|p| ((hit as f32 - p as f32) / k).round() as i64);
        let forward = character_forward(skel, &stack.evaluate(skel, 0.0));
        out.pelvis_advance_h = in_h((hips[hit] - hips[0]).dot(forward));
        out.stance_width_hit_h = stance.get(hit).and_then(|&w| in_h(w));

        // Held from the furthest reach until a quarter of the way back.
        let reach = |j: usize| rel[j].distance(rel[0]);
        let window: Vec<f32> = (hit..(hit + 1 + frames30(6.0)).min(n)).map(reach).collect();
        if let Some(far) = peak(&window).map(|j| hit + j) {
            let back = (far + 1..n).find(|&j| rel[j].distance(rel[far]) >= 0.25 * reach(far));
            out.follow_hold_frames = Some(((back.unwrap_or(n - 1) - far) as f32 / k).round() as usize);
        }
    }

    let count = |clip: &crate::clip::Clip| -> Vec<usize> {
        let mut keys: Vec<usize> =
            clip.tracks.iter().filter(|t| !t.is_empty() && body.contains(&t.bone_index)).map(|t| t.key_times().len()).collect();
        keys.sort_unstable();
        keys
    };
    let mut keys = count(&stack.base);
    if keys.is_empty() {
        keys = count(stack.active_clip());
    }
    out.body_keys_median = keys.get(keys.len() / 2).copied();
    out.body_key_density_pct = out.body_keys_median.map(|m| m as f32 / n as f32 * 100.0);

    out.layer_keys_max =
        stack.layers.iter().flat_map(|l| &l.clip.tracks).map(|t| t.key_times().len()).max().unwrap_or(0);
    out.constraint_target_keys_max = stack
        .constraints
        .iter()
        .map(|c| match &c.kind {
            ConstraintKind::IkTarget { target_keys, .. } | ConstraintKind::AimLookAt { target_keys, .. } => target_keys.len(),
            _ => 0,
        })
        .max()
        .unwrap_or(0);

    // 12 cm in one frame on a rig whose hips stand at 1.27 m.
    let far = height.map_or(0.12, |h| 0.095 * h) / k;
    let turn = 35.0_f32.to_radians() / k;
    let jumps = |a: f32, b: f32, across: f32, least: f32| a > least && b > least && across < 0.45 * (a + b);
    // Inherited world speed on a long blade or limb is not a local snap.
    // Compare both legs of the return in the moving parent's coordinates.
    let local_snap = |b: usize, first: usize, stride: usize| {
        let [a, b1, c] = [0, 1, 2].map(|j| {
            let i = first + j * stride;
            let (p, q) = halves[b][i];
            skel.bones[b].parent.map_or((p, q), |parent| {
                let (origin, rot) = halves[parent][i];
                (rot.inverse() * (p - origin), rot.inverse() * q)
            })
        });
        // Several sub-threshold rotations can fold the full spine
        // and return it in one frame even when each local key looks safe.
        let [qa, qb, qc] = [0, 1, 2].map(|j| halves[b][first + j * stride].1);
        let chain_snap = jumps(qa.angle_between(qb), qb.angle_between(qc), qa.angle_between(qc),
            (70. * stride as f32 / 2. / k).max(35.).to_radians());
        let distance = height.map_or(0.08, |h| h * 0.065) * stride as f32 / 2. / k;
        let angle = (45. * stride as f32 / 2. / k).max(15.).to_radians();
        chain_snap || jumps(a.0.distance(b1.0), b1.0.distance(c.0), a.0.distance(c.0), distance)
            || jumps(a.1.angle_between(b1.1), b1.1.angle_between(c.1), a.1.angle_between(c.1), angle)
    };
    for &b in body {
        let frames: Vec<(Vec3, Quat)> = halves[b].iter().step_by(2).copied().collect();
        for (i, w) in frames.windows(3).enumerate() {
            let [(p0, q0), (p1, q1), (p2, q2)] = [w[0], w[1], w[2]];
            for (kind, jumped) in [
                ("position", jumps(p0.distance(p1), p1.distance(p2), p0.distance(p2), far)),
                ("rotation", jumps(q0.angle_between(q1), q1.angle_between(q2), q0.angle_between(q2), turn)),
            ] {
                if jumped {
                    out.isolated_spikes_count += 1;
                    out.isolated_spikes_hard += usize::from(local_snap(b, 2 * i, 2));
                    if out.isolated_spikes.len() < 8 {
                        out.isolated_spikes.push(Spike { bone: skel.bones[b].name.clone(), frame: i + 1, kind });
                    }
                }
            }
        }
    }

    // About 10 cm in one frame on the same rig, among far smaller steps.
    let far = height.map_or(0.10, |h| 0.08 * h) / k;
    let striking = strike.map_or(Vec::new(), |(b, _)| collect_subtree_bones(skel, b));
    for &b in body.iter().filter(|b| !striking.contains(b)) {
        let points: Vec<Vec3> = halves[b].iter().step_by(2).map(|h| h.0).collect();
        // A split step must have two significant, aligned legs and
        // quiet outer neighbors. Exclude smooth accelerations and returns.
        for (i, w) in points.windows(5).enumerate() {
            let [prev, a, b2, next] = [0,1,2,3].map(|j| w[j+1]-w[j]);
            let step = (a+b2).length();
            let quiet = prev.length().max(next.length());
            if step > 2.5*far && a.length().min(b2.length()) > (step*0.3).max(3.5*quiet)
                && a.dot(b2) > 0.9*a.length()*b2.length() {
                out.one_way_snaps.push(OneWaySnap { bone: skel.bones[b].name.clone(), frame: i+2,
                    step_cm: step*100., prev_cm: prev.length()*100., next_cm: next.length()*100. });
            }
        }
        for (i, w) in points.windows(4).enumerate() {
            let [prev, step, next] = [0, 1, 2].map(|j| w[j].distance(w[j + 1]));
            if step > far && step >= 3.5 * prev.max(next) {
                let bone = skel.bones[b].name.clone();
                let [step_cm, prev_cm, next_cm] = [step, prev, next].map(|m| m * 100.0);
                out.one_way_snaps.push(OneWaySnap { bone, frame: i + 2, step_cm, prev_cm, next_cm });
            }
        }
    }
    out.one_way_snaps_count = out.one_way_snaps.len();
    out.one_way_snaps.sort_by(|a, b| b.step_cm.total_cmp(&a.step_cm));
    out.one_way_snaps.truncate(8);

    // About 4 cm in half a frame on the same rig.
    let far = height.map_or(0.04, |h| 0.032 * h) / k;
    let turn = 18.0_f32.to_radians() / k;
    let mut spikes: Vec<(f32, SubframeSpike)> = Vec::new();
    for (b, list) in halves.iter().enumerate() {
        for (i, w) in list.windows(3).enumerate() {
            let [(p0, q0), (p1, q1), (p2, q2)] = [w[0], w[1], w[2]];
            let (go, back) = (p0.distance(p1), p1.distance(p2));
            let (spin, unspin) = (q0.angle_between(q1), q1.angle_between(q2));
            for (kind, jumped, size, value) in [
                ("position", jumps(go, back, p0.distance(p2), far), go.max(back) / far, go.max(back) * 100.0),
                ("rotation", jumps(spin, unspin, q0.angle_between(q2), turn), spin.max(unspin) / turn, spin.max(unspin).to_degrees()),
            ] {
                if jumped {
                    let bone = skel.bones[b].name.clone();
                    out.subframe_spikes_hard += usize::from(local_snap(b, i, 1));
                    spikes.push((size, SubframeSpike { bone, frame_f32: (i + 1) as f32 / 2.0, kind, value }));
                }
            }
        }
    }
    out.subframe_spikes_count = spikes.len();
    spikes.sort_by(|a, b| b.0.total_cmp(&a.0));
    out.subframe_spikes = spikes.into_iter().take(8).map(|s| s.1).collect();

    warn_forearm_roll(skel, &halves, k, &mut out);
    out.euler_flip_warnings = euler_flips(skel, stack, &half_times);
    out
}

pub(crate) const WRIST_STOP: f32 = 125.;

/// A forearm can turn through almost a half-circle without concentrating
/// that twist at the hand. Require actual monotone intermediate rotations
/// in elbow-to-hand order, not just the existence of named helper bones.
pub(crate) fn distributed_roll(deg: f32, helpers: impl Iterator<Item = (f32, f32)>) -> bool {
    if !(WRIST_STOP..180.0).contains(&deg.abs()) { return false; }
    let mut samples: Vec<_> = helpers.collect();
    samples.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut last = 0.;
    for (_, angle) in samples {
        let step = angle * deg.signum() - last;
        if !(-5.0..=95.0).contains(&step) { return false; }
        last += step;
    }
    (-5.0..=95.0).contains(&(deg.abs() - last))
}

#[test]
fn roll_needs_real_ordered_intermediate_rotations() {
    let check = |v: &[(f32, f32)]| distributed_roll(-169., v.iter().copied());
    assert!(check(&[(0.6, -169.), (0.3, -85.)]));
    assert!(!check(&[]) && !check(&[(0.5, 0.)]));
    assert!(!check(&[(0.3, -169.), (0.6, -85.)]));
    assert!(!check(&[(0.3, 85.), (0.6, -169.)]));
}

/// Fills the wrist and twist bone warnings. `halves` holds every bone's world place twice per frame.
fn warn_forearm_roll(skel: &Skeleton, halves: &[Vec<(Vec3, Quat)>], k: f32, out: &mut DynamicsReport) {
    let rest = skel.compute_world_matrices(&skel.rest_pose());
    let rest_turn = |b: usize| rest[b].to_scale_rotation_translation().1;
    // Degrees `b` has rolled about `axis` (in its own space) seen from `parent`, per frame, with no jump at 180.
    let roll = |b: usize, parent: usize, axis: Vec3| -> Vec<f32> {
        let still = rest_turn(b).inverse() * rest_turn(parent);
        let mut list: Vec<f32> = Vec::with_capacity(out.frames);
        for (p, q) in halves[parent].iter().zip(&halves[b]).step_by(2) {
            let deg = signed_twist(still * p.1.inverse() * q.1, axis).to_degrees();
            list.push(list.last().map_or(deg, |&prev| unwrap_angle_deg(prev, deg)));
        }
        list
    };
    let mut steps = Vec::new();
    let mut wrung: Vec<(f32, TwistOrderWarning)> = Vec::new();
    let bindings = detect_twist_bindings(skel);
    for hand in ["Hand_L", "Hand_R"].iter().filter_map(|r| bone_for_role(skel, r)) {
        let Some(forearm) = find_non_twist_parent(skel, hand) else { continue };
        let along = (rest[hand].w_axis - rest[forearm].w_axis).truncate();
        let hand_roll = roll(hand, forearm, rest[hand].inverse().transform_vector3(along).normalize_or(Vec3::Y));
        let twists: Vec<_> = bindings
            .iter()
            .filter(|b| b.driver_bone == hand)
            .map(|b| (b, roll(b.twist_bone, forearm, b.twist_local_axis)))
            .collect();
        let warn = |kind, frame: usize, deg| WristRollWarning {
            bone: skel.bones[hand].name.clone(), kind, frame, deg,
            distributed: kind == "excessive_roll" && distributed_roll(deg,
                twists.iter().map(|(b, r)| (b.weight, unwrap_angle_deg(0., r[frame])))),
        };

        let from_rest = |f: usize| unwrap_angle_deg(0.0, hand_roll[f]);
        let by_roll = |a: &usize, b: &usize| hand_roll[*a].total_cmp(&hand_roll[*b]);
        let frames = 0..hand_roll.len();
        let Some(far) = frames.clone().max_by(|&a, &b| from_rest(a).abs().total_cmp(&from_rest(b).abs())) else { continue };
        if from_rest(far).abs() > 75.0 {
            out.wrist_roll_warnings.push(warn("excessive_roll", far, from_rest(far)));
        }
        if let (Some(low), Some(high)) = (frames.clone().min_by(by_roll), frames.max_by(by_roll)) {
            let span = hand_roll[high] - hand_roll[low];
            if span > 110.0 {
                out.wrist_roll_warnings.push(warn("large_roll_span", low.max(high), span));
            }
        }
        for (f, w) in hand_roll.windows(2).enumerate() {
            if (w[1] - w[0]).abs() > 28.0 / k {
                steps.push(warn("fast_roll_step", f + 1, w[1] - w[0]));
            }
        }

        for (b, turns) in &twists {
            // Within 5 degrees a helper is as good as still.
            let against = |f: usize| if hand_roll[f].abs() > 20.0 && hand_roll[f] * turns[f] < 0.0 { turns[f].abs() - 5.0 } else { 0.0 };
            let past = |f: usize| {
                let nearer = twists.iter().filter(|(o, _)| o.weight > b.weight + 0.01);
                nearer.map(|(_, o)| turns[f].abs() - o[f].abs() - 10.0).fold(0.0, f32::max)
            };
            let worst = |by: &dyn Fn(usize) -> f32| (0..turns.len()).map(|f| (by(f), f)).max_by(|x, y| x.0.total_cmp(&y.0));
            for (reason, found) in [("opposite_sign", worst(&against)), ("inverted_order", worst(&past))] {
                if let Some((by, frame)) = found.filter(|w| w.0 > 0.0) {
                    let bone = skel.bones[b.twist_bone].name.clone();
                    wrung.push((by, TwistOrderWarning { bone, frame, twist_deg: turns[frame], driver_deg: hand_roll[frame], reason }));
                }
            }
        }
    }
    steps.sort_by(|a, b| b.deg.abs().total_cmp(&a.deg.abs()));
    out.wrist_roll_warnings.extend(steps);
    out.wrist_roll_warnings.truncate(8);
    wrung.sort_by(|a, b| b.0.total_cmp(&a.0));
    out.twist_order_warnings = wrung.into_iter().take(8).map(|w| w.1).collect();
}

/// The worst half frame between each two keys whose rotation tangents take the bone more than 20
/// degrees off the shortest way from one to the other.
fn euler_flips(skel: &Skeleton, stack: &LayerStack, halves: &[f64]) -> Vec<EulerFlipWarning> {
    let mut found = Vec::new();
    for clip in std::iter::once(&stack.base).chain(stack.layers.iter().filter(|l| l.enabled).map(|l| &l.clip)) {
        for tr in &clip.tracks {
            let shaped = |t: f64| tr.key_tangent_at(t, 1e-3).is_some_and(|s| s.r.iter().any(Option::is_some));
            let Some(bone) = skel.bones.get(tr.bone_index) else { continue };
            for w in tr.rotations.windows(2).filter(|w| shaped(w[0].0) || shaped(w[1].0)) {
                let [(t0, q0), (t1, q1)] = [w[0], w[1]];
                let off = |t: f64| {
                    let q = sample_track_quat(tr, t, clip.interpolation, clip.loop_span())?;
                    (0..=32).map(|i| q.angle_between(crate::clip::slerp_shortest(q0, q1, i as f32 / 32.0)).to_degrees()).reduce(f32::min)
                };
                let worst = halves.iter().map(|&time| (time as f32 * stack.fps(), time))
                    .filter(|&(_, t)| t > t0 && t < t1)
                    .filter_map(|(f, t)| off(t).map(|deg| (f, deg)))
                    .max_by(|a, b| a.1.total_cmp(&b.1));
                if let Some((frame_f32, deviation_deg)) = worst.filter(|w| w.1 > 20.0) {
                    found.push(EulerFlipWarning { bone: bone.name.clone(), frame_f32, deviation_deg });
                }
            }
        }
    }
    found.sort_by(|a, b| b.deviation_deg.total_cmp(&a.deviation_deg));
    found.truncate(8);
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clip::Clip;
    use crate::constraints::RigConstraint;
    use crate::ik::tests::humanoid_skeleton;
    use crate::layer::LayerMode;
    use crate::skeleton::Bone;
    use glam::Mat4;

    #[test]
    fn one_frame_arm_flip_is_still_a_hard_spike() {
        let s = humanoid_skeleton();
        let b = s.find_bone_by_name("lowerarm_l").unwrap();
        for fps in [30., 60.] {
            let mut c = Clip::new_empty("snap", 0.2, fps);
            for (i, angle) in [0., 0., 1.8, 0., 0.].into_iter().enumerate() {
                let mut p = s.bones[b].rest_local;
                p.rotation *= Quat::from_rotation_x(angle);
                c.set_bone_key(b, i as f64 / fps as f64, p, 1e-5);
            }
            let r = analyze_dynamics(&s, &LayerStack::from_base(c), None, &s.rest_pose(), &[b]);
            assert!(r.isolated_spikes_hard > 0 && r.subframe_spikes_hard > 0, "{r:?}");
        }
    }

    #[test]
    fn chain_and_two_frame_jumps_are_not_smoothed_out() {
        let s = humanoid_skeleton();
        for fps in [30.,60.] {
            for spine in [true,false] {
                let mut clip = Clip::new_empty("jump",0.2,fps);
                for i in 0..6 {
                    for b in 2..=5 {
                        let mut p = s.bones[b].rest_local;
                        if spine && b>=3 && i==2 { p.rotation *= Quat::from_rotation_x(28f32.to_radians()); }
                        if !spine && b==2 { p.translation.z += (i-1i32).clamp(0,2) as f32*0.18; }
                        clip.set_bone_key(b,i as f64/fps as f64,p,1e-5);
                    }
                }
                let r=analyze_dynamics(&s,&LayerStack::from_base(clip),None,&s.rest_pose(),&[2,3,4,5]);
                assert!(if spine {r.isolated_spikes_hard>0} else {r.one_way_snaps_count>0}, "{r:?}");
            }
        }
    }

    #[test]
    fn analyze_dynamics_catches_one_way_snap() {
        let skel = humanoid_skeleton();
        let body: Vec<usize> = (0..skel.bones.len()).collect();
        let bone = |n: &str| skel.find_bone_by_name(n).unwrap();
        // `bone` goes this far, in cm, into frames 1, 2, 3...
        let look = |name: &str, steps: &[f32], strike: Option<&str>| {
            let b = bone(name);
            let mut clip = Clip::new_empty("c", steps.len() as f64 / 30.0, 30.0);
            let mut at = skel.bones[b].rest_local;
            clip.set_bone_key(b, 0.0, at, 1e-5);
            for (i, cm) in steps.iter().enumerate() {
                at.translation.z += cm / 100.0;
                clip.set_bone_key(b, (i + 1) as f64 / 30.0, at, 1e-5);
            }
            let strike = strike.map(|s| (bone(s), Vec3::ZERO));
            analyze_dynamics(&skel, &LayerStack::from_base(clip), strike, &skel.rest_pose(), &body)
        };

        // The ankle leaves its hold in one frame and stays there; the ball of the foot goes along.
        let d = look("foot_r", &[0.0, 1.0, 16.6, 0.5, 0.0, 0.0], Some("hand_r"));
        assert_eq!((d.one_way_snaps_count, d.isolated_spikes_count, d.subframe_spikes_count), (2, 0, 0), "{d:?}");
        let ankle = d.one_way_snaps.iter().find(|s| s.bone == "foot_r").unwrap();
        assert!(ankle.frame == 3 && (ankle.step_cm - 16.6).abs() < 0.01, "{ankle:?}");
        assert!((ankle.prev_cm - 1.0).abs() < 0.01 && (ankle.next_cm - 0.5).abs() < 0.01, "{ankle:?}");

        for (steps, why) in [
            (&[0.0, 1.0, 16.6, -16.6, 0.0, 0.0][..], "there and back is a spike, not a snap"),
            (&[2.0, 6.0, 14.0, 16.0, 6.0, 1.0], "a fast step speeds up and slows down"),
            (&[0.0, 0.0, 6.0, 0.0, 0.0, 0.0], "too short to see"),
        ] {
            assert_eq!(look("foot_r", steps, None).one_way_snaps_count, 0, "{why}");
        }
        // The striking hand and what it holds may snap; the same move counts when nothing strikes.
        let hit = [0.0, 1.0, 20.0, 0.5, 0.0, 0.0];
        assert_eq!(look("hand_r", &hit, Some("hand_r")).one_way_snaps_count, 0);
        assert_eq!(look("hand_r", &hit, None).one_way_snaps_count, 1);
        // The whole body jumps: every bone counts, eight are told.
        let d = look("pelvis", &hit, None);
        assert!(d.one_way_snaps.len() == 8 && d.one_way_snaps_count > 8, "{}", d.one_way_snaps_count);
    }

    #[test]
    fn analyze_dynamics_catches_wrist_roll_euler_flip_and_twist_order() {
        use crate::curve::{ChannelTangent, KeyTangentSet, TangentMode};
        let at = |name: &str, parent: Option<usize>, x: f32| Bone {
            name: name.to_string(),
            parent,
            rest_local: Transform::new(Vec3::new(x, 0.0, 0.0), Quat::IDENTITY, Vec3::ONE),
            inverse_bind: Mat4::IDENTITY,
        };
        // UE5's order: `twist_01` is the one next to the hand.
        let skel = Skeleton {
            fbx_frames: false,
            bones: vec![
                at("pelvis", None, 0.0),
                at("lowerarm_l", Some(0), 0.2),
                at("lowerarm_twist_02_l", Some(1), 0.1),
                at("lowerarm_twist_01_l", Some(1), 0.2),
                at("hand_l", Some(1), 0.3),
            ],
        };
        // Per bone, degrees of roll about the forearm on frames 0, 10, 20, 30.
        let look = |rolls: &[(usize, [f32; 4])]| {
            let mut clip = Clip::new_empty("c", 1.0, 30.0);
            for (b, degs) in rolls {
                for (i, d) in degs.iter().enumerate() {
                    let tf = Transform { rotation: Quat::from_rotation_x(d.to_radians()), ..skel.bones[*b].rest_local };
                    clip.set_bone_key(*b, i as f64 / 3.0, tf, 1e-5);
                }
            }
            analyze_dynamics(&skel, &LayerStack::from_base(clip), None, &skel.rest_pose(), &[0, 1, 4])
        };
        let kinds = |d: &DynamicsReport| d.wrist_roll_warnings.iter().map(|w| (w.kind, w.frame)).collect::<Vec<_>>();

        let d = look(&[(2, [0.0, 20.0, 0.0, -13.0]), (3, [0.0, 40.0, 0.0, -27.0]), (4, [0.0, 60.0, 0.0, -40.0])]);
        assert!(d.wrist_roll_warnings.is_empty() && d.twist_order_warnings.is_empty() && d.euler_flip_warnings.is_empty(), "{d:?}");

        // Half a turn over the clip: too far at the start, and too much from end to end.
        let d = look(&[(4, [102.0, -51.0, -51.0, -51.0])]);
        assert_eq!(kinds(&d), [("excessive_roll", 0), ("large_roll_span", 10)]);
        assert!((d.wrist_roll_warnings[0].deg - 102.0).abs() < 0.1 && (d.wrist_roll_warnings[1].deg - 153.0).abs() < 0.1, "{d:?}");
        assert_eq!(d.wrist_roll_warnings[0].bone, "hand_l");
        // Past half a turn the angle goes on instead of jumping to the other side.
        let d = look(&[(4, [170.0, 200.0, 170.0, 170.0])]);
        assert!(matches!(kinds(&d)[..], [("excessive_roll", _)]), "{d:?}");
        // 30 degrees in one frame, none of them far from rest.
        let mut clip = Clip::new_empty("c", 1.0, 30.0);
        for (f, deg) in [(0, -15.0_f32), (10, -15.0), (11, 15.0), (30, 15.0)] {
            clip.set_bone_key(4, f as f64 / 30.0, Transform { rotation: Quat::from_rotation_x(deg.to_radians()), ..skel.bones[4].rest_local }, 1e-5);
        }
        let d = analyze_dynamics(&skel, &LayerStack::from_base(clip), None, &skel.rest_pose(), &[0, 1, 4]);
        assert_eq!(kinds(&d), [("fast_roll_step", 11)]);

        // The elbow side turns more than the hand side; then the hand side turns against the hand.
        let d = look(&[(2, [0.0, 45.0, 0.0, 0.0]), (3, [0.0, 30.0, 0.0, 0.0]), (4, [0.0, 60.0, 0.0, 0.0])]);
        let told: Vec<_> = d.twist_order_warnings.iter().map(|w| (w.bone.as_str(), w.reason, w.frame)).collect();
        assert_eq!(told, [("lowerarm_twist_02_l", "inverted_order", 10)]);
        let d = look(&[(2, [0.0; 4]), (3, [0.0, -30.0, 0.0, 0.0]), (4, [0.0, 60.0, 0.0, 0.0])]);
        let told: Vec<_> = d.twist_order_warnings.iter().map(|w| (w.bone.as_str(), w.reason, w.frame)).collect();
        assert_eq!(told, [("lowerarm_twist_01_l", "opposite_sign", 10)]);

        // Two keys 40 degrees apart. Flat tangents keep to the way between them, a steep one throws the bone off it.
        for (slope, flips) in [(0.0, 0), (900.0, 1)] {
            let mut clip = Clip::new_empty("c", 1.0, 30.0);
            for (t, deg) in [(0.0, 0.0_f32), (1.0, 40.0)] {
                clip.set_bone_key(4, t, Transform { rotation: Quat::from_rotation_y(deg.to_radians()), ..skel.bones[4].rest_local }, 1e-5);
            }
            let bend = ChannelTangent { mode: TangentMode::Free, out_tangent: slope, ..Default::default() };
            let mut ts = KeyTangentSet::default();
            ts.r[2] = Some(bend);
            clip.tracks[0].set_key_tangent(0.0, ts, 1e-3);
            let d = analyze_dynamics(&skel, &LayerStack::from_base(clip), None, &skel.rest_pose(), &[0, 1, 4]);
            assert_eq!(d.euler_flip_warnings.len(), flips, "{:?}", d.euler_flip_warnings);
            if let Some(w) = d.euler_flip_warnings.first() {
                assert!(w.bone == "hand_l" && w.deviation_deg > 60.0 && (2.0..20.0).contains(&w.frame_f32), "{w:?}");
            }
        }
    }

    #[test]
    fn analyze_dynamics_catches_subframe_spike_and_hidden_keys() {
        let bone = |name: &str, parent: Option<usize>, x: f32, y: f32| Bone {
            name: name.to_string(),
            parent,
            rest_local: Transform::new(Vec3::new(x, y, 0.0), Quat::IDENTITY, Vec3::ONE),
            inverse_bind: Mat4::IDENTITY,
        };
        let skel = Skeleton {
            fbx_frames: false,
            bones: vec![
                bone("pelvis", None, 0.0, 1.0),
                bone("spine_01", Some(0), 0.0, 0.2),
                bone("hand_l", Some(1), 0.4, 0.2),
                bone("thigh_l", Some(0), 0.1, -0.05),
                bone("calf_l", Some(3), 0.0, -0.42),
                bone("foot_l", Some(4), 0.0, -0.42),
                bone("ball_l", Some(5), 0.0, -0.08),
            ],
        };
        // Speeds in cm per frame into frames 1, 2, 3...: a wind-up that stalls on frame 6, a hit on 7.
        let moved = |b: usize, z: f32| Transform { translation: skel.bones[b].rest_local.translation + Vec3::Z * z, ..skel.bones[b].rest_local };
        let hand = |steps: &[f32]| {
            let mut clip = Clip::new_empty("Atk", 10.0 / 30.0, 30.0);
            let mut z = 0.0;
            clip.set_bone_key(2, 0.0, moved(2, z), 1e-5);
            for (i, cm) in steps.iter().enumerate() {
                z += cm / 100.0;
                clip.set_bone_key(2, (i + 1) as f64 / 30.0, moved(2, z), 1e-5);
            }
            clip
        };
        let look = |stack: &LayerStack| analyze_dynamics(&skel, stack, Some((2, Vec3::ZERO)), &skel.rest_pose(), &[0, 1, 2]);

        let clean = LayerStack::from_base(hand(&[2.0, 4.0, 8.0, 12.0, 20.0, 25.0, 40.0, 10.0, 2.0, 0.0]));
        let d = look(&clean);
        assert_eq!(d.strike_peak_frame, Some(7));
        assert_eq!((d.subframe_spikes_count, d.pre_hit_speed_dips.len(), d.layer_keys_max, d.constraint_target_keys_max), (0, 0, 0, 0));
        assert!(d.ball_ground_slip_cm.unwrap() < 1e-3);

        let mut base = hand(&[2.0, 4.0, 8.0, 12.0, 20.0, 9.0, 40.0, 10.0, 2.0, 0.0]);
        // The spine leaves frame 3 and is back by frame 4, and turns 30 degrees and back between 8 and 9.
        for (half, z, deg) in [(6, 0.0, 0.0), (7, 0.1, 0.0), (8, 0.0, 0.0), (16, 0.0, 0.0), (17, 0.0, 30.0_f32), (18, 0.0, 0.0)] {
            let tf = Transform { rotation: Quat::from_rotation_y(deg.to_radians()), ..moved(1, z) };
            base.set_bone_key(1, half as f64 / 60.0, tf, 1e-5);
        }
        // The toe slides 3 cm on the floor, then 20 cm in the air.
        let air = |z: f32| Transform { translation: moved(6, z).translation + Vec3::Y * 0.1, ..moved(6, z) };
        for (f, tf) in [(0, moved(6, 0.0)), (1, moved(6, 0.0)), (2, moved(6, 0.03)), (3, air(0.03)), (4, air(0.23))] {
            base.set_bone_key(6, f as f64 / 30.0, tf, 1e-5);
        }
        let mut stack = LayerStack::from_base(base);
        let li = stack.add_layer("dense", LayerMode::Additive);
        for f in 0..=10 {
            stack.layers[li].clip.set_bone_key(3, f as f64 / 30.0, Transform::IDENTITY, 1e-5);
        }
        let mut aim = RigConstraint::new_aim("look", 1, Vec3::Z, 0.0);
        aim.enabled = false;
        if let ConstraintKind::AimLookAt { target_keys, .. } = &mut aim.kind {
            *target_keys = (0..9).map(|f| (f as f64 / 30.0, Vec3::Z)).collect();
        }
        stack.constraints.push(aim);

        let d = look(&stack);
        assert_eq!(d.isolated_spikes_count, 0, "whole frames show nothing: {:?}", d.isolated_spikes);
        // The hand hangs from the spine and jumps with it, further than the spine when it turns.
        let spine: Vec<_> = d.subframe_spikes.iter().filter(|s| s.bone == "spine_01").collect();
        let found = |kind: &str, frame: f32, value: f32| {
            spine.iter().any(|s| s.kind == kind && s.frame_f32 == frame && (s.value - value).abs() < 0.1)
        };
        assert!(spine.len() == 2 && found("position", 3.5, 10.0) && found("rotation", 8.5, 30.0), "{:?}", d.subframe_spikes);
        assert!(d.subframe_spikes_count >= d.subframe_spikes.len());
        assert_eq!(d.pre_hit_speed_dips.len(), 1, "{:?}", d.pre_hit_speed_dips);
        let dip = &d.pre_hit_speed_dips[0];
        assert!(dip.frame == 6 && (dip.prev_ms - 6.0).abs() < 0.01 && (dip.curr_ms - 2.7).abs() < 0.01, "{dip:?}");
        assert!((d.ball_ground_slip_cm.unwrap() - 3.0).abs() < 0.01, "{:?}", d.ball_ground_slip_cm);
        assert_eq!((d.layer_keys_max, d.constraint_target_keys_max), (11, 9));
    }
}
