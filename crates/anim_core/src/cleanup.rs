use glam::{Quat, Vec3};

use crate::clip::{sample_pose, sample_quat, sample_vec3, Clip, Track};
use crate::skeleton::Skeleton;

#[derive(Debug, Clone, Copy)]
pub struct RetimeSegment {
    pub start: f64,
    pub end: f64,
    pub speed: f64,
}

#[derive(Debug, Clone)]
pub struct LoopReport {
    pub max_pos_diff_m: f32,
    pub max_rot_diff_deg: f32,
    pub worst_bone: Option<String>,
}

/// Aligns consecutive quaternion signs (`dot >= 0`) across every track in `clip`.
pub fn fix_rotation_flips(clip: &mut Clip) -> usize {
    let mut fixed = 0;
    for track in &mut clip.tracks {
        for i in 1..track.rotations.len() {
            let prev = track.rotations[i - 1].1.normalize();
            let mut cur = track.rotations[i].1.normalize();
            if prev.dot(cur) < 0.0 {
                cur = -cur;
                fixed += 1;
            }
            track.rotations[i].1 = cur;
        }
    }
    fixed
}

/// Smooths a bone's keys inside `[t_start, t_end]` without touching keys outside.
/// Rotations are smoothed in local rotation-vector (tangent) space, never by averaging 4D floats.
pub fn smooth_bone_range(
    clip: &mut Clip,
    bone_index: usize,
    t_start: f64,
    t_end: f64,
    radius_frames: usize,
    strength: f32,
) -> bool {
    let Some(track) = clip.tracks.iter_mut().find(|tr| tr.bone_index == bone_index) else {
        return false;
    };
    let (ts, te) = if t_start <= t_end {
        (t_start, t_end)
    } else {
        (t_end, t_start)
    };
    let s = strength.clamp(0.0, 1.0);
    if radius_frames == 0 || s <= 0.0 {
        return false;
    }

    // Translations
    if track.translations.len() >= 3 {
        let orig = track.translations.clone();
        for (i, (t, val)) in track.translations.iter_mut().enumerate() {
            if *t < ts || *t > te {
                continue;
            }
            let lo = i.saturating_sub(radius_frames);
            let hi = (i + radius_frames).min(orig.len() - 1);
            let mut sum = Vec3::ZERO;
            let mut w_sum = 0.0_f32;
            for (j, &(_, vj)) in orig.iter().enumerate().take(hi + 1).skip(lo) {
                let d = (j as f32 - i as f32) / (radius_frames as f32 + 0.5);
                let w = (-d * d * 2.0).exp();
                sum += vj * w;
                w_sum += w;
            }
            if w_sum > 1e-6 {
                *val = val.lerp(sum / w_sum, s);
            }
        }
    }

    // Rotations in tangent space around each key's reference quaternion
    if track.rotations.len() >= 3 {
        let orig = track.rotations.clone();
        for (i, (t, val)) in track.rotations.iter_mut().enumerate() {
            if *t < ts || *t > te {
                continue;
            }
            let q_ref = orig[i].1.normalize();
            let lo = i.saturating_sub(radius_frames);
            let hi = (i + radius_frames).min(orig.len() - 1);
            let mut vec_sum = Vec3::ZERO;
            let mut w_sum = 0.0_f32;
            for (j, &(_, qj_raw)) in orig.iter().enumerate().take(hi + 1).skip(lo) {
                let qj = qj_raw.normalize();
                let mut dq = (q_ref.inverse() * qj).normalize();
                if dq.w < 0.0 {
                    dq = -dq;
                }
                let (axis, angle) = dq.to_axis_angle();
                let rot_vec = axis * angle;
                let d = (j as f32 - i as f32) / (radius_frames as f32 + 0.5);
                let w = (-d * d * 2.0).exp();
                vec_sum += rot_vec * w;
                w_sum += w;
            }
            if w_sum > 1e-6 {
                let avg_vec = (vec_sum / w_sum) * s;
                *val = (q_ref * Quat::from_scaled_axis(avg_vec)).normalize();
            }
        }
    }

    true
}

pub fn trim_clip(clip: &mut Clip, t_start: f64, t_end: f64) {
    let ts = t_start.clamp(0.0, clip.duration);
    let te = t_end.clamp(ts + 0.05, clip.duration.max(ts + 0.05));
    let new_dur = (te - ts).max(0.05);

    for track in &mut clip.tracks {
        track.translations = trim_vec3_channel(&track.translations, ts, te);
        track.rotations = trim_quat_channel(&track.rotations, ts, te);
        track.scales = trim_vec3_channel(&track.scales, ts, te);
    }
    clip.tracks.retain(|tr| !Track::is_empty(tr));
    clip.duration = new_dur;
}

fn trim_vec3_channel(keys: &[(f64, Vec3)], ts: f64, te: f64) -> Vec<(f64, Vec3)> {
    if keys.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    if let Some(v0) = sample_vec3(keys, ts) {
        out.push((0.0, v0));
    }
    for &(t, v) in keys {
        if t > ts + 1e-4 && t < te - 1e-4 {
            out.push((t - ts, v));
        }
    }
    if let Some(v1) = sample_vec3(keys, te) {
        out.push((te - ts, v1));
    }
    out
}

fn trim_quat_channel(keys: &[(f64, Quat)], ts: f64, te: f64) -> Vec<(f64, Quat)> {
    if keys.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    if let Some(q0) = sample_quat(keys, ts) {
        out.push((0.0, q0));
    }
    for &(t, q) in keys {
        if t > ts + 1e-4 && t < te - 1e-4 {
            out.push((t - ts, q));
        }
    }
    if let Some(q1) = sample_quat(keys, te) {
        out.push((te - ts, q1));
    }
    out
}

pub fn retime_clip_segments(clip: &mut Clip, segments: &[RetimeSegment]) {
    if segments.is_empty() || clip.duration <= 0.0 {
        return;
    }
    let mut segs: Vec<RetimeSegment> = segments
        .iter()
        .filter(|s| s.end > s.start && s.speed > 0.01)
        .copied()
        .collect();
    segs.sort_by(|a, b| a.start.total_cmp(&b.start));
    if segs.is_empty() {
        return;
    }

    // Build piecewise time mapping: (orig_start, orig_end, new_start, speed)
    let mut pieces: Vec<(f64, f64, f64, f64)> = Vec::new();
    let mut orig_cursor = 0.0_f64;
    let mut new_cursor = 0.0_f64;

    for seg in segs {
        let s = seg.start.clamp(orig_cursor, clip.duration);
        let e = seg.end.clamp(s, clip.duration);
        if s > orig_cursor {
            let len = s - orig_cursor;
            pieces.push((orig_cursor, s, new_cursor, 1.0));
            new_cursor += len;
        }
        if e > s {
            let len = (e - s) / seg.speed;
            pieces.push((s, e, new_cursor, seg.speed));
            new_cursor += len;
        }
        orig_cursor = e;
    }
    if orig_cursor < clip.duration {
        let len = clip.duration - orig_cursor;
        pieces.push((orig_cursor, clip.duration, new_cursor, 1.0));
        new_cursor += len;
    }

    let map_t = |t: f64| -> f64 {
        for &(os, oe, ns, spd) in &pieces {
            if t <= oe || (oe - clip.duration).abs() < 1e-6 {
                let clamped = t.clamp(os, oe);
                return ns + (clamped - os) / spd;
            }
        }
        new_cursor
    };

    for track in &mut clip.tracks {
        for (t, _) in &mut track.translations {
            *t = map_t(*t);
        }
        for (t, _) in &mut track.rotations {
            *t = map_t(*t);
        }
        for (t, _) in &mut track.scales {
            *t = map_t(*t);
        }
    }
    clip.duration = new_cursor.max(0.05);
}

pub fn check_loop_continuity(skeleton: &Skeleton, clip: &Clip) -> LoopReport {
    let p0 = sample_pose(skeleton, clip, 0.0);
    let p1 = sample_pose(skeleton, clip, clip.duration);
    let mut max_pos = 0.0_f32;
    let mut max_rot = 0.0_f32;
    let mut worst_bone = None;

    for (i, bone) in skeleton.bones.iter().enumerate() {
        let (Some(&a), Some(&b)) = (p0.get(i), p1.get(i)) else {
            continue;
        };
        let pd = (a.translation - b.translation).length();
        let dot = a.rotation.normalize().dot(b.rotation.normalize()).abs().clamp(0.0, 1.0);
        let rd = (2.0 * dot.acos()).to_degrees();
        if pd > max_pos || rd > max_rot {
            max_pos = max_pos.max(pd);
            if rd > max_rot {
                max_rot = rd;
                worst_bone = Some(bone.name.clone());
            } else if worst_bone.is_none() {
                worst_bone = Some(bone.name.clone());
            }
        }
    }

    LoopReport {
        max_pos_diff_m: max_pos,
        max_rot_diff_deg: max_rot,
        worst_bone,
    }
}

/// Smoothly closes the end of `clip` onto its start pose over `blend_time` seconds
/// using smoothstep pose-difference decay so velocity is preserved and loop error becomes zero.
pub fn make_seamless_loop(skeleton: &Skeleton, clip: &mut Clip, blend_time: f64) -> usize {
    if clip.duration <= 0.05 || clip.tracks.is_empty() {
        return 0;
    }
    let dur = clip.duration;
    let fps = clip.fps.max(1.0) as f64;
    let win = blend_time.clamp(1.0 / fps, dur * 0.5);
    let t_start = (dur - win).max(0.0);

    let pose_start = sample_pose(skeleton, clip, 0.0);
    let pose_end = sample_pose(skeleton, clip, dur);
    let track_bones: Vec<usize> = clip.tracks.iter().map(|t| t.bone_index).collect();

    let steps = ((win * fps).round() as usize).max(2);
    let mut sampled_times = Vec::with_capacity(steps + 1);
    let mut sampled_poses = Vec::with_capacity(steps + 1);
    for i in 0..=steps {
        let t = if i == steps {
            dur
        } else {
            (t_start + win * (i as f64 / steps as f64)).min(dur)
        };
        sampled_times.push(t);
        sampled_poses.push(sample_pose(skeleton, clip, t));
    }

    // Remove existing keys inside (t_start, dur] for animated tracks so smoothstep curve is clean
    for track in &mut clip.tracks {
        track.translations.retain(|(t, _)| *t <= t_start + 1e-4);
        track.rotations.retain(|(t, _)| *t <= t_start + 1e-4);
        track.scales.retain(|(t, _)| *t <= t_start + 1e-4);
    }

    let mut adjusted_bones = 0;
    for bi in track_bones {
        let (Some(&p0), Some(&p1)) = (pose_start.get(bi), pose_end.get(bi)) else {
            continue;
        };
        let dt = p0.translation - p1.translation;
        let mut dq = (p1.rotation.normalize().inverse() * p0.rotation.normalize()).normalize();
        if dq.w < 0.0 {
            dq = -dq;
        }
        let ds = Vec3::new(
            if p1.scale.x.abs() > 1e-4 { p0.scale.x / p1.scale.x } else { 1.0 },
            if p1.scale.y.abs() > 1e-4 { p0.scale.y / p1.scale.y } else { 1.0 },
            if p1.scale.z.abs() > 1e-4 { p0.scale.z / p1.scale.z } else { 1.0 },
        );

        for (step_idx, (&t, pose_t)) in sampled_times.iter().zip(sampled_poses.iter()).enumerate() {
            let tf = if step_idx == steps {
                p0
            } else {
                let s = ((t - t_start) / win).clamp(0.0, 1.0) as f32;
                let u = s * s * (3.0 - 2.0 * s);
                let cur = pose_t[bi];
                let t_new = cur.translation + dt * u;
                let r_new =
                    (cur.rotation.normalize() * crate::clip::slerp_shortest(Quat::IDENTITY, dq, u))
                        .normalize();
                let s_new = cur.scale * Vec3::ONE.lerp(ds, u);
                crate::skeleton::Transform::new(t_new, r_new, s_new)
            };
            clip.set_bone_key(bi, t, tf, 1e-5);
        }
        adjusted_bones += 1;
    }

    fix_rotation_flips(clip);
    adjusted_bones
}

/// Locks horizontal world-space locomotion (X/Z, and optionally Y) of the hips/root bone to frame 0,
/// preserving vertical bounce and working accurately regardless of FBX/glTF root axis rotation.
pub fn make_in_place(skeleton: &Skeleton, clip: &mut Clip, lock_y: bool) -> Option<usize> {
    if clip.duration <= 0.0 || skeleton.bones.is_empty() {
        return None;
    }
    let dur = clip.duration;
    let fps = clip.fps.max(1.0) as f64;
    let steps = ((dur * fps).round() as usize).max(1);

    let hip_idx = crate::pose_tools::find_pelvis_or_root_bone(skeleton)?;

    let p0 = sample_pose(skeleton, clip, 0.0);
    let w0 = skeleton.compute_world_matrices(&p0);
    let anchor_w = w0.get(hip_idx)?.transform_point3(Vec3::ZERO);

    // Collect ancestors of hip_idx that have translation animation
    let mut ancestors = Vec::new();
    let mut cur_p = skeleton.bones[hip_idx].parent;
    while let Some(pi) = cur_p {
        ancestors.push(pi);
        cur_p = skeleton.bones[pi].parent;
    }
    ancestors.reverse();

    let mut new_hip_keys: Vec<(f64, Vec3)> = Vec::with_capacity(steps + 1);
    let mut ancestor_anchors: Vec<(usize, Vec3)> = Vec::new();
    for &ai in &ancestors {
        if clip
            .tracks
            .iter()
            .any(|tr| tr.bone_index == ai && !tr.translations.is_empty())
        {
            ancestor_anchors.push((ai, p0[ai].translation));
        }
    }

    // Lock animated ancestors first to frame-0 translation so hip_idx locking is exact
    for &(ai, a_t0) in &ancestor_anchors {
        if let Some(tr) = clip.tracks.iter_mut().find(|t| t.bone_index == ai) {
            for (_, v) in &mut tr.translations {
                *v = a_t0;
            }
        }
    }

    for i in 0..=steps {
        let t = if i == steps {
            dur
        } else {
            (i as f64 / fps).min(dur)
        };
        let pt = sample_pose(skeleton, clip, t);
        let wt = skeleton.compute_world_matrices(&pt);
        let cur_w = wt[hip_idx].transform_point3(Vec3::ZERO);
        let desired_w = Vec3::new(
            anchor_w.x,
            if lock_y { anchor_w.y } else { cur_w.y },
            anchor_w.z,
        );
        let parent_w = skeleton.bones[hip_idx]
            .parent
            .and_then(|pi| wt.get(pi).copied())
            .unwrap_or(glam::Mat4::IDENTITY);
        let inv_pw = if parent_w.determinant().abs() > 1e-8 {
            parent_w.inverse()
        } else {
            glam::Mat4::IDENTITY
        };
        let local_t = inv_pw.transform_point3(desired_w);
        if local_t.is_finite() {
            new_hip_keys.push((t, local_t));
        }
    }

    if let Some(tr) = clip.tracks.iter_mut().find(|t| t.bone_index == hip_idx) {
        tr.translations = new_hip_keys;
    } else {
        for (t, v) in new_hip_keys {
            clip.set_bone_key_channels(hip_idx, t, Some(v), None, None, 1e-5);
        }
    }

    Some(hip_idx)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skeleton::{Bone, Transform};
    use glam::Mat4;

    #[test]
    fn fix_rotation_flips_aligns_hemispheres() {
        let mut clip = Clip::new_empty("test", 1.0, 30.0);
        let q0 = Quat::from_rotation_y(0.1);
        let q1 = -Quat::from_rotation_y(0.2);
        clip.tracks.push(Track {
            bone_index: 0,
            translations: vec![],
            rotations: vec![(0.0, q0), (0.5, q1)],
            scales: vec![],
        });
        let fixed = fix_rotation_flips(&mut clip);
        assert_eq!(fixed, 1);
        assert!(clip.tracks[0].rotations[0].1.dot(clip.tracks[0].rotations[1].1) > 0.0);
    }

    #[test]
    fn smooth_bone_range_reduces_jitter_and_preserves_outside() {
        let mut clip = Clip::new_empty("jitter", 1.0, 30.0);
        let mut rots = Vec::new();
        for i in 0..=10 {
            let t = i as f64 * 0.1;
            let ang = if i <= 5 {
                if i % 2 == 0 { 0.1 } else { -0.1 }
            } else if i == 8 {
                1.5 // impact keyframe outside [0.0, 0.5]
            } else {
                0.0
            };
            rots.push((t, Quat::from_rotation_z(ang)));
        }
        clip.tracks.push(Track {
            bone_index: 0,
            translations: vec![],
            rotations: rots,
            scales: vec![],
        });

        smooth_bone_range(&mut clip, 0, 0.0, 0.5, 2, 1.0);
        // Key inside [0.0, 0.5] got smoothed closer to 0
        let (_, mid_q) = clip.tracks[0].rotations[3];
        let (_, mid_ang) = mid_q.to_axis_angle();
        assert!(mid_ang.abs() < 0.08, "expected smoothing, got {mid_ang}");

        // Key outside [0.0, 0.5] (i == 8, t=0.8) stayed exact
        let (_, impact_q) = clip.tracks[0].rotations[8];
        assert!(impact_q.dot(Quat::from_rotation_z(1.5)).abs() > 0.9999);
    }

    #[test]
    fn trim_and_retime_segments_exact_duration_and_boundaries() {
        let mut clip = Clip::new_empty("atk", 2.0, 30.0);
        clip.set_bone_key(0, 0.0, Transform::new(Vec3::ZERO, Quat::IDENTITY, Vec3::ONE), 1e-4);
        clip.set_bone_key(0, 1.0, Transform::new(Vec3::new(1.0, 0.0, 0.0), Quat::IDENTITY, Vec3::ONE), 1e-4);
        clip.set_bone_key(0, 2.0, Transform::new(Vec3::new(2.0, 0.0, 0.0), Quat::IDENTITY, Vec3::ONE), 1e-4);

        trim_clip(&mut clip, 0.5, 1.5);
        assert!((clip.duration - 1.0).abs() < 1e-5);
        let skel = Skeleton {
            bones: vec![Bone {
                name: "root".into(),
                parent: None,
                rest_local: Transform::IDENTITY,
                inverse_bind: Mat4::IDENTITY,
            }],
        };
        assert!((sample_pose(&skel, &clip, 0.0)[0].translation.x - 0.5).abs() < 1e-4);
        assert!((sample_pose(&skel, &clip, 1.0)[0].translation.x - 1.5).abs() < 1e-4);

        // Retime first half (0.0..0.5) at 2.0x speed -> 0.25s + 0.5s = 0.75s total
        retime_clip_segments(&mut clip, &[RetimeSegment { start: 0.0, end: 0.5, speed: 2.0 }]);
        assert!((clip.duration - 0.75).abs() < 1e-4, "dur={}", clip.duration);
    }

    #[test]
    fn loop_continuity_detects_mismatch_and_zero_on_loop() {
        let skel = Skeleton {
            bones: vec![Bone {
                name: "root".into(),
                parent: None,
                rest_local: Transform::IDENTITY,
                inverse_bind: Mat4::IDENTITY,
            }],
        };
        let mut clip = Clip::new_empty("loop", 1.0, 30.0);
        clip.set_bone_key(0, 0.0, Transform::new(Vec3::ZERO, Quat::IDENTITY, Vec3::ONE), 1e-4);
        clip.set_bone_key(0, 1.0, Transform::new(Vec3::ZERO, Quat::from_rotation_y(0.5), Vec3::ONE), 1e-4);
        let rep = check_loop_continuity(&skel, &clip);
        assert!(rep.max_rot_diff_deg > 25.0);

        clip.set_bone_key(0, 1.0, Transform::new(Vec3::ZERO, Quat::IDENTITY, Vec3::ONE), 1e-4);
        let rep_ok = check_loop_continuity(&skel, &clip);
        assert!(rep_ok.max_rot_diff_deg < 0.01);
    }

    #[test]
    fn make_seamless_loop_closes_gap_to_zero() {
        let skel = Skeleton {
            bones: vec![Bone {
                name: "pelvis".into(),
                parent: None,
                rest_local: Transform::IDENTITY,
                inverse_bind: Mat4::IDENTITY,
            }],
        };
        let mut clip = Clip::new_empty("walk", 1.0, 30.0);
        clip.set_bone_key(
            0,
            0.0,
            Transform::new(Vec3::new(0.0, 0.9, 0.0), Quat::from_rotation_y(0.0), Vec3::ONE),
            1e-4,
        );
        clip.set_bone_key(
            0,
            0.5,
            Transform::new(Vec3::new(0.0, 1.0, 0.2), Quat::from_rotation_y(0.4), Vec3::ONE),
            1e-4,
        );
        clip.set_bone_key(
            0,
            1.0,
            Transform::new(Vec3::new(0.1, 0.92, 0.4), Quat::from_rotation_y(0.6), Vec3::ONE),
            1e-4,
        );
        let n = make_seamless_loop(&skel, &mut clip, 0.2);
        assert_eq!(n, 1);
        let rep = check_loop_continuity(&skel, &clip);
        assert!(rep.max_pos_diff_m < 1e-4, "pos diff {}", rep.max_pos_diff_m);
        assert!(rep.max_rot_diff_deg < 0.02, "rot diff {}", rep.max_rot_diff_deg);
    }

    #[test]
    fn make_in_place_locks_world_xz_under_rotated_fbx_root() {
        // Armature rotated -90 deg X so Hips local Y is world +Z and local Z is world +Y
        let skel = Skeleton {
            bones: vec![
                Bone {
                    name: "Armature".into(),
                    parent: None,
                    rest_local: Transform::new(
                        Vec3::ZERO,
                        Quat::from_rotation_x(-std::f32::consts::FRAC_PI_2),
                        Vec3::ONE,
                    ),
                    inverse_bind: Mat4::IDENTITY,
                },
                Bone {
                    name: "Hips".into(),
                    parent: Some(0),
                    rest_local: Transform::new(Vec3::new(0.0, 0.0, 0.9), Quat::IDENTITY, Vec3::ONE),
                    inverse_bind: Mat4::IDENTITY,
                },
            ],
        };
        let mut clip = Clip::new_empty("run", 1.0, 30.0);
        // Move forward in world +Z (local -Y under -90 deg X) and bounce in world +Y (local +Z)
        clip.set_bone_key(1, 0.0, Transform::new(Vec3::new(0.0, 0.0, 0.9), Quat::IDENTITY, Vec3::ONE), 1e-4);
        clip.set_bone_key(1, 0.5, Transform::new(Vec3::new(0.2, -1.0, 1.05), Quat::IDENTITY, Vec3::ONE), 1e-4);
        clip.set_bone_key(1, 1.0, Transform::new(Vec3::new(0.4, -2.0, 0.9), Quat::IDENTITY, Vec3::ONE), 1e-4);

        let locked = make_in_place(&skel, &mut clip, false);
        assert_eq!(locked, Some(1));

        let mid = sample_pose(&skel, &clip, 0.5);
        let wm = skel.compute_world_matrices(&mid);
        let pos = wm[1].transform_point3(Vec3::ZERO);
        assert!(pos.x.abs() < 1e-3, "expected x~0, got {}", pos.x);
        assert!(pos.z.abs() < 1e-3, "expected z~0, got {}", pos.z);
        assert!((pos.y - 1.05).abs() < 0.02, "vertical bounce lost: y={}", pos.y);
    }
}
