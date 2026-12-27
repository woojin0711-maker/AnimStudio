//! Animator workflow assist tools:
//! - Push & Pull (exaggerate or relax a pose against a reference/default pose)
//! - Overlap / Offset Keys (cascade timing offsets down a bone hierarchy for follow-through)
//! - One-click Impact Hitstop (insert freeze frames + decaying micro-shake + volume-preserving squash & stretch)
//! - Frame-accurate 3D Motion Arc sampling with per-frame velocity and editable keyframe points.

use glam::{Quat, Vec3};

use crate::cleanup::HoldKeys;
use crate::clip::{slerp_extrapolate, Clip, KeyKind};
use crate::layer::LayerStack;
use crate::skeleton::{Skeleton, Transform};

/// Pushes (`factor > 1.0`) or pulls (`factor < 1.0`) `current` relative to `reference`.
/// `factor = 0.0` returns `reference`, `factor = 1.0` returns `current`, `factor = 1.3` exaggerates by 30%.
/// Works as "Blend to Default" when `reference` is `skeleton.rest_pose()`, or "Exaggerate/Relax"
/// when `reference` is a neighbor keyframe pose.
pub fn push_pull_pose(
    current: &[Transform],
    reference: &[Transform],
    factor: f32,
    bones: Option<&[usize]>,
) -> Vec<Transform> {
    let mut out = current.to_vec();
    let n = current.len().min(reference.len());
    let factor = factor.clamp(-1.0, 2.5);
    for i in 0..n {
        if let Some(filter) = bones {
            if !filter.is_empty() && !filter.contains(&i) {
                continue;
            }
        }
        let r = reference[i];
        let c = current[i];
        out[i] = Transform {
            translation: r.translation + (c.translation - r.translation) * factor,
            rotation: slerp_extrapolate(r.rotation, c.rotation, factor),
            scale: (r.scale + (c.scale - r.scale) * factor).clamp(Vec3::splat(0.05), Vec3::splat(10.0)),
        };
    }
    out
}

/// Orders `bones` from shallowest parent depth to deepest child depth using `skeleton`.
pub fn sort_bones_by_hierarchy_depth(skeleton: &Skeleton, bones: &[usize]) -> Vec<(usize, usize)> {
    let depth_of = |mut b: usize| -> usize {
        let mut d = 0usize;
        let mut guard = 0usize;
        while let Some(p) = skeleton.bones.get(b).and_then(|bone| bone.parent) {
            d += 1;
            b = p;
            guard += 1;
            if guard > skeleton.bones.len() {
                break;
            }
        }
        d
    };
    let mut pairs: Vec<(usize, usize)> = bones.iter().copied().map(|b| (b, depth_of(b))).collect();
    pairs.sort_by_key(|&(b, d)| (d, b));
    pairs.dedup_by_key(|p| p.0);
    pairs
}

/// Shifts keys along a bone chain by `frames_per_bone` more for each of `bones` further down
/// (creating natural follow-through / overlapping action). Bones between two of them that were not
/// picked do not count, and bones side by side at one depth (fingers, skirt strips) move together.
/// Returns the number of keys shifted.
pub fn offset_chain_keys(
    clip: &mut Clip,
    skeleton: &Skeleton,
    bones: &[usize],
    frames_per_bone: f64,
    range: Option<(f64, f64)>,
    eps: f64,
) -> usize {
    offset_bone_keys(clip, &chain_offsets(skeleton, bones, frames_per_bone), range, eps)
}

/// How many frames [`offset_chain_keys`] moves each bone.
pub fn chain_offsets(skeleton: &Skeleton, bones: &[usize], frames_per_bone: f64) -> Vec<(usize, f64)> {
    let ordered = sort_bones_by_hierarchy_depth(skeleton, bones);
    let mut step = 0usize;
    let mut offsets = Vec::with_capacity(ordered.len());
    for (i, &(bi, depth)) in ordered.iter().enumerate() {
        if i > 0 && ordered[i - 1].1 != depth {
            step += 1;
        }
        offsets.push((bi, step as f64 * frames_per_bone));
    }
    offsets
}

/// Shifts the keys of each `(bone, frames)`: later for positive frames, earlier for negative ones.
/// Returns the number of keys shifted.
pub fn offset_bone_keys(clip: &mut Clip, offsets: &[(usize, f64)], range: Option<(f64, f64)>, eps: f64) -> usize {
    let fps = clip.fps.max(1.0) as f64;
    let mut total_shifted = 0usize;

    for &(bi, frames) in offsets {
        if frames.abs() < 1e-6 {
            continue;
        }
        let dt = frames / fps;
        let Some(tr) = clip.tracks.iter().find(|t| t.bone_index == bi) else {
            continue;
        };
        let keys: Vec<(usize, f64)> = tr
            .key_times()
            .into_iter()
            .filter(|&t| match range {
                Some((a, b)) => t >= a.min(b) - eps && t <= a.max(b) + eps,
                None => true,
            })
            .map(|t| (bi, t))
            .collect();
        if !keys.is_empty() {
            total_shifted += clip.batch_transform_keys(&keys, dt, false, eps);
        }
    }
    total_shifted
}

#[derive(Debug, Clone, Copy)]
pub struct HitstopConfig {
    /// Number of freeze frames inserted at `impact_time` (0 = shake/squash only without extending clip).
    pub hold_frames: u32,
    /// Decaying micro-shake amplitude in metres (e.g. 0.015).
    pub shake_amplitude: f32,
    /// Volume-preserving squash & stretch ratio (e.g. 0.12 = 12% squash on Y, ~6% expand on X/Z).
    pub squash_amount: f32,
}

impl Default for HitstopConfig {
    fn default() -> Self {
        Self {
            hold_frames: 3,
            shake_amplitude: 0.015,
            squash_amount: 0.12,
        }
    }
}

/// Inserts an impact hitstop (hold frames + decaying micro-shake + volume-preserving squash & stretch)
/// at `impact_time` on `stack`'s active clip, shifting later keys, constraints & markers cleanly.
pub fn apply_hitstop_impact(
    stack: &mut LayerStack,
    skeleton: &Skeleton,
    impact_time: f64,
    cfg: &HitstopConfig,
    affected_bones: &[usize],
    eps: f64,
) -> Result<usize, String> {
    let fps = stack.fps().max(1.0) as f64;
    let impact_time = impact_time.clamp(0.0, stack.duration());
    let hold_sec = (cfg.hold_frames as f64) / fps;

    // 1. Sample exact pose at impact_time before shifting anything. The constraints stay live on top of it.
    let impact_pose = stack.evaluate_layers_only(skeleton, impact_time);
    // The bones that receive the hitstop pose, shake, and squash.
    let target_bones: Vec<usize> = if affected_bones.is_empty() {
        (0..skeleton.bones.len()).collect()
    } else {
        affected_bones.to_vec()
    };
    let hold_times: Vec<f64> = (0..=cfg.hold_frames.max(1)).map(|f| impact_time + f as f64 / fps).collect();

    // 2. Shift keys after impact_time forward by hold_sec (across base, layers, and markers).
    if hold_sec > 1e-6 {
        let shift_clip = |c: &mut Clip| {
            let moving = c.tracks.iter().filter(|tr| target_bones.contains(&tr.bone_index) && tr.key_times().len() > 1);
            let still: Vec<_> =
                moving.filter_map(|tr| Some((tr.bone_index, c.sample_track_transform(tr.bone_index, impact_time)?))).collect();
            let orig_dur = c.duration;
            let tail: Vec<(usize, f64)> = c
                .tracks
                .iter()
                .flat_map(|tr| {
                    tr.key_times()
                        .into_iter()
                        .filter(|&t| t > impact_time + eps)
                        .map(move |t| (tr.bone_index, t))
                })
                .collect();
            if !tail.is_empty() {
                c.batch_transform_keys(&tail, hold_sec, false, eps);
            }
            c.duration = (orig_dur + hold_sec).max(c.duration);
            // Every clip stands still, not only the one being edited: another layer would go on moving through the stop.
            for (bi, (t, r, s)) in still {
                for &at in &hold_times {
                    c.set_bone_key_channels(bi, at, t, r, s, eps);
                }
            }
        };
        shift_clip(&mut stack.base);
        for layer in &mut stack.layers {
            shift_clip(&mut layer.clip);
            if let Some((a, b)) = layer.active_range {
                let na = if a > impact_time + eps { a + hold_sec } else { a };
                let nb = if b > impact_time + eps { b + hold_sec } else { b };
                layer.active_range = Some((na, nb));
            }
            for (t, _) in &mut layer.weight_keys {
                if *t > impact_time + eps {
                    *t += hold_sec;
                }
            }
        }
        for (t, _) in stack.morph_tracks.values_mut().flatten() {
            if *t > impact_time + eps {
                *t += hold_sec;
            }
        }
        let hold = HoldKeys { at: impact_time, hold: hold_sec };
        stack.constraints.iter_mut().for_each(|c| c.edit_times(&hold));
        for m in &mut stack.markers {
            for t in std::iter::once(&mut m.time).chain(&mut m.end_time) {
                if *t > impact_time + eps {
                    *t += hold_sec;
                }
            }
        }
    }

    // 3. Write the pose with its shake and squash.
    let pelvis = crate::pose_tools::find_pelvis_or_root_bone(skeleton).unwrap_or(0);

    let frames = cfg.hold_frames.max(1);
    let mut written = 0usize;

    for f in 0..=frames {
        let t = hold_times[f as usize];
        let u = (f as f32) / (frames as f32);
        let decay = (1.0 - u).max(0.0);
        // To and fro 15 times a second, whatever the clip's frame rate.
        let sign = if (f as f64 * 30.0 / fps).round() as u32 % 2 == 0 { 1.0 } else { -1.0 };
        let shake_off = if f == 0 || f == frames {
            Vec3::ZERO
        } else {
            Vec3::new(sign * cfg.shake_amplitude * decay, -cfg.shake_amplitude * 0.4 * decay, sign * cfg.shake_amplitude * 0.5 * decay)
        };
        // Peak squash in the middle of the hitstop, returning to 1.0 at the end.
        let squash_env = (std::f32::consts::PI * u).sin();
        let sy = (1.0 - cfg.squash_amount.clamp(-0.5, 0.5) * squash_env).clamp(0.4, 2.0);
        let sxz = (1.0 / sy).sqrt();

        for &bi in &target_bones {
            let Some(&base_tf) = impact_pose.get(bi) else {
                continue;
            };
            let mut tf = base_tf;
            if bi == pelvis {
                tf.translation += shake_off;
                if cfg.squash_amount.abs() > 1e-4 {
                    tf.scale = Vec3::new(tf.scale.x * sxz, tf.scale.y * sy, tf.scale.z * sxz);
                }
            } else if affected_bones.contains(&bi) && cfg.shake_amplitude > 1e-5 && f > 0 && f < frames {
                // Subtle angular jitter on explicitly selected strike bones (e.g., hand/weapon).
                let jitter_rad = (cfg.shake_amplitude * 2.5 * decay).min(0.18) * sign;
                tf.rotation = (tf.rotation * Quat::from_rotation_z(jitter_rad)).normalize();
            }
            stack.set_bone_pose_at(skeleton, t, bi, tf, eps);
            let kind = if f == 0 || f == frames { KeyKind::Extreme } else { KeyKind::Breakdown };
            stack.active_clip_mut().set_key_kind(bi, t, kind, eps);
            written += 1;
        }
    }

    Ok(written)
}

/// One frame sample along a bone's 3D motion arc.
#[derive(Debug, Clone, Copy)]
pub struct ArcSample {
    pub time: f64,
    pub world_pos: Vec3,
    /// Instantaneous speed in m/s (for spacing heat coloring).
    pub speed: f32,
    pub is_keyframe: bool,
}

/// Frame-accurate 3D motion arc for a bone, including speed and keyframe flags.
pub fn sample_bone_motion_arc(
    stack: &LayerStack,
    skeleton: &Skeleton,
    bone_index: usize,
    max_samples: usize,
) -> Vec<ArcSample> {
    let dur = stack.duration().max(1e-4);
    let fps = stack.fps().max(1.0) as f64;
    let total_frames = ((dur * fps).round() as usize).clamp(2, max_samples.max(2));
    let key_times = stack.active_clip().bone_key_times(bone_index);
    let mut times: Vec<_> = (0..=total_frames).map(|i| (dur * i as f64 / total_frames as f64, false)).collect();
    times.extend(key_times.into_iter().map(|t| (t,true)));
    times.sort_by(|a,b| a.0.total_cmp(&b.0).then(b.1.cmp(&a.1)));
    times.dedup_by(|a,b| a.0 == b.0);
    let mut samples = Vec::with_capacity(times.len());
    for (t,is_key) in times {
        let pose = stack.evaluate(skeleton, t);
        let world = skeleton.compute_world_matrices(&pose);
        let pos = world
            .get(bone_index)
            .map(|m| m.transform_point3(Vec3::ZERO))
            .unwrap_or(Vec3::ZERO);
        samples.push(ArcSample {
            time: t,
            world_pos: pos,
            speed: 0.0,
            is_keyframe: is_key,
        });
    }
    let dt = (dur / total_frames as f64) as f32;
    if dt > 1e-6 && samples.len() >= 2 {
        for i in 0..samples.len() {
            let p_prev = samples[i.saturating_sub(1)].world_pos;
            let p_next = samples[(i + 1).min(samples.len() - 1)].world_pos;
            let span = (samples[(i+1).min(samples.len()-1)].time - samples[i.saturating_sub(1)].time).max(1e-9) as f32;
            samples[i].speed = (p_next - p_prev).length() / span;
        }
    }
    samples
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skeleton::Bone;

    fn chain_skeleton() -> Skeleton {
        Skeleton {
            fbx_frames: false,
            bones: vec![
                Bone {
                    name: "pelvis".into(),
                    parent: None,
                    rest_local: Transform::IDENTITY,
                    inverse_bind: glam::Mat4::IDENTITY,
                },
                Bone {
                    name: "spine".into(),
                    parent: Some(0),
                    rest_local: Transform { translation: Vec3::Y * 0.3, ..Transform::IDENTITY },
                    inverse_bind: glam::Mat4::IDENTITY,
                },
                Bone {
                    name: "chest".into(),
                    parent: Some(1),
                    rest_local: Transform { translation: Vec3::Y * 0.3, ..Transform::IDENTITY },
                    inverse_bind: glam::Mat4::IDENTITY,
                },
            ],
        }
    }

    #[test]
    fn push_pull_exaggerates_and_relaxes_pose() {
        let rest = vec![Transform::IDENTITY];
        let posed = vec![Transform {
            translation: Vec3::new(0.0, 1.0, 0.0),
            rotation: Quat::from_rotation_z(0.5),
            scale: Vec3::ONE,
        }];
        let pushed = push_pull_pose(&posed, &rest, 1.5, None);
        assert!((pushed[0].translation.y - 1.5).abs() < 1e-4);
        let (_, ang) = pushed[0].rotation.to_axis_angle();
        assert!((ang - 0.75).abs() < 1e-3);

        let pulled = push_pull_pose(&posed, &rest, 0.5, None);
        assert!((pulled[0].translation.y - 0.5).abs() < 1e-4);
    }

    #[test]
    fn offset_chain_keys_staggers_children_by_depth() {
        let skel = chain_skeleton();
        let mut clip = Clip::new_empty("wave", 2.0, 30.0);
        for b in 0..3 {
            clip.set_bone_key(b, 0.5, Transform::IDENTITY, 1e-3);
        }
        let moved = offset_chain_keys(&mut clip, &skel, &[0, 1, 2], 3.0, None, 1e-3);
        assert_eq!(moved, 2);
        assert!((clip.bone_key_times(0)[0] - 0.5).abs() < 1e-4);
        assert!((clip.bone_key_times(1)[0] - 0.6).abs() < 1e-4);
        assert!((clip.bone_key_times(2)[0] - 0.7).abs() < 1e-4);
    }

    #[test]
    fn offset_chain_keys_uses_list_order() {
        // pelvis > spine > chest > clavicle > two hands side by side. The clavicle and spine are not picked.
        let mut skel = chain_skeleton();
        for (name, parent) in [("clavicle", 2), ("hand_a", 3), ("hand_b", 3)] {
            skel.bones.push(Bone { name: name.into(), parent: Some(parent), rest_local: Transform::IDENTITY, inverse_bind: glam::Mat4::IDENTITY });
        }
        let mut clip = Clip::new_empty("wave", 2.0, 30.0);
        for b in 0..6 {
            clip.set_bone_key(b, 0.5, Transform::IDENTITY, 1e-3);
        }
        assert_eq!(offset_chain_keys(&mut clip, &skel, &[5, 0, 4, 2], 3.0, None, 1e-3), 3);
        for (b, t) in [(0, 0.5), (1, 0.5), (2, 0.6), (3, 0.5), (4, 0.7), (5, 0.7)] {
            assert!((clip.bone_key_times(b)[0] - t).abs() < 1e-4, "bone {b} at {}", clip.bone_key_times(b)[0]);
        }
    }

    #[test]
    fn hitstop_extends_clip_and_preserves_volume_squash() {
        let skel = chain_skeleton();
        let mut clip = Clip::new_empty("hit", 1.0, 30.0);
        clip.set_bone_key(0, 0.0, Transform::IDENTITY, 1e-3);
        clip.set_bone_key(0, 0.5, Transform { translation: Vec3::X, ..Transform::IDENTITY }, 1e-3);
        clip.set_bone_key(0, 1.0, Transform::IDENTITY, 1e-3);
        let mut stack = LayerStack::from_base(clip);
        stack.add_marker(0.8, "recover");

        let cfg = HitstopConfig { hold_frames: 3, shake_amplitude: 0.02, squash_amount: 0.15 };
        let written = apply_hitstop_impact(&mut stack, &skel, 0.5, &cfg, &[], 1e-3).unwrap();
        assert!(written > 0);
        assert!((stack.base.duration - 1.1).abs() < 1e-4);
        // Marker after impact shifted by +0.1s
        assert!((stack.markers[0].time - 0.9).abs() < 1e-4);
        // Mid-hitstop pelvis scale preserves volume: sx * sy * sz ~= 1.0
        let mid_pose = stack.evaluate(&skel, 0.55);
        let vol = mid_pose[0].scale.x * mid_pose[0].scale.y * mid_pose[0].scale.z;
        assert!((vol - 1.0).abs() < 1e-3, "expected volume preservation ~1.0, got {vol}");
    }
}
