//! Non-Linear Animation Sequencer (NLA), 2D Game Blend Space, and Keyframeable Scene Camera Track.

use std::collections::{BTreeMap, BTreeSet};

use glam::Vec3;
use serde::{Deserialize, Serialize};

use crate::audio::{sample_morph_track, thin_morph_keys};
use crate::clip::{slerp_shortest, Clip};
use crate::layer::LayerStack;
use crate::skeleton::{Skeleton, Transform};

/// One non-destructive clip block on an NLA track.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NlaStrip {
    pub clip_index: usize,
    pub start_time: f64,
    pub speed: f64,
    pub repeats: f32,
    pub blend_in: f64,
    pub blend_out: f64,
    pub weight: f32,
    #[serde(default)]
    pub bone_mask: Vec<usize>,
}

impl NlaStrip {
    pub fn duration_in_nla(&self, stacks: &[LayerStack]) -> f64 {
        let base = stacks
            .get(self.clip_index)
            .map(|s| s.duration().max(0.05))
            .unwrap_or(1.0);
        (base * (self.repeats.max(0.1) as f64)) / self.speed.clamp(0.1, 10.0)
    }

    pub fn end_time(&self, stacks: &[LayerStack]) -> f64 {
        self.start_time + self.duration_in_nla(stacks)
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct NlaTimeline {
    pub strips: Vec<NlaStrip>,
}

impl NlaTimeline {
    pub fn duration(&self, stacks: &[LayerStack]) -> f64 {
        self.strips
            .iter()
            .map(|s| s.end_time(stacks))
            .fold(0.1_f64, f64::max)
    }

    /// The strips that play at `time`: each with its clip, the time inside that clip and its weight.
    fn playing<'a>(&'a self, stacks: &'a [LayerStack], time: f64) -> Vec<(&'a NlaStrip, &'a LayerStack, f64, f32)> {
        let mut out = Vec::new();
        for strip in &self.strips {
            let Some(st) = stacks.get(strip.clip_index) else {
                continue;
            };
            let len = strip.duration_in_nla(stacks);
            if time < strip.start_time || time > strip.start_time + len {
                continue;
            }
            let local_elapsed = time - strip.start_time;
            let mut w = strip.weight.clamp(0.0, 1.0);
            if strip.blend_in > 1e-4 && local_elapsed < strip.blend_in {
                let u = (local_elapsed / strip.blend_in) as f32;
                w *= u * u * (3.0 - 2.0 * u);
            }
            if strip.blend_out > 1e-4 && (len - local_elapsed) < strip.blend_out {
                let u = ((len - local_elapsed) / strip.blend_out) as f32;
                w *= u * u * (3.0 - 2.0 * u);
            }
            if w <= 1e-4 {
                continue;
            }
            let clip_dur = st.duration().max(1e-4);
            let mut clip_t = (local_elapsed * strip.speed.clamp(0.1, 10.0)) % clip_dur;
            // A strip that ends together with its clip ends on the last pose, not on the first one again.
            if local_elapsed >= len - 1e-6 && clip_t < 1e-5 {
                clip_t = clip_dur;
            }
            out.push((strip, st, clip_t, w));
        }
        out
    }

    /// Evaluates all overlapping NLA strips with smooth ease-in/ease-out crossfades and bone masks.
    pub fn evaluate(&self, skeleton: &Skeleton, stacks: &[LayerStack], time: f64) -> Vec<Transform> {
        let mut pose = skeleton.rest_pose();
        for (strip, st, clip_t, w) in self.playing(stacks, time) {
            let sample = st.evaluate(skeleton, clip_t);
            for (bi, &tf) in sample.iter().enumerate() {
                if bi >= pose.len() {
                    break;
                }
                if !strip.bone_mask.is_empty() && !strip.bone_mask.contains(&bi) {
                    continue;
                }
                pose[bi] = Transform::new(
                    pose[bi].translation.lerp(tf.translation, w),
                    slerp_shortest(pose[bi].rotation, tf.rotation, w),
                    pose[bi].scale.lerp(tf.scale, w),
                );
            }
        }
        pose
    }

    /// The face at `time`, mixed like the pose: a strip without a morph the others move fades it out. A strip
    /// limited to some bones leaves the face alone.
    fn evaluate_face<'a>(&self, stacks: &[LayerStack], names: &BTreeSet<&'a str>, time: f64) -> BTreeMap<&'a str, f32> {
        let mut face: BTreeMap<&str, f32> = names.iter().map(|&n| (n, 0.0)).collect();
        for (_, st, clip_t, w) in self.playing(stacks, time).into_iter().filter(|p| p.0.bone_mask.is_empty()) {
            for (name, v) in &mut face {
                let to = st.morph_tracks.get(*name).filter(|k| !k.is_empty()).map_or(0.0, |k| sample_morph_track(k, clip_t));
                *v += (to - *v) * w;
            }
        }
        face
    }

    /// Bakes the entire NLA composition into a single new `Clip` at `fps`.
    pub fn bake_to_clip(
        &self,
        name: impl Into<String>,
        skeleton: &Skeleton,
        stacks: &[LayerStack],
        fps: f32,
    ) -> Clip {
        let dur = self.duration(stacks);
        let fps = fps.max(1.0);
        let mut clip = Clip::new_empty(name, dur, fps);
        let frames = ((dur * fps as f64).round() as usize).max(1);
        let used = self.strips.iter().filter_map(|s| stacks.get(s.clip_index));
        let names: BTreeSet<&str> = used.flat_map(|s| s.morph_tracks.keys()).map(String::as_str).collect();
        let mut faces: BTreeMap<&str, Vec<(f64, f32)>> = BTreeMap::new();
        for f in 0..=frames {
            let t = if f == frames { dur } else { f as f64 / fps as f64 };
            for (name, v) in self.evaluate_face(stacks, &names, t) {
                faces.entry(name).or_default().push((t, v));
            }
            let pose = self.evaluate(skeleton, stacks, t);
            for (bi, &tf) in pose.iter().enumerate() {
                clip.set_bone_key(bi, t, tf, 1e-4);
            }
        }
        faces.retain(|_, keys| keys.iter().any(|k| k.1 > 1e-4));
        clip.morph_tracks = faces.into_iter().map(|(name, keys)| (name.to_string(), thin_morph_keys(&keys))).collect();
        clip
    }
}

/// One clip sample placed at `(x, y)` in a 2D game Blend Space (e.g. X=Strafe, Y=Speed).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BlendSpaceNode {
    pub clip_index: usize,
    pub x: f32,
    pub y: f32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BlendSpace2D {
    pub nodes: Vec<BlendSpaceNode>,
}

impl BlendSpace2D {
    /// Evaluates inverse-distance-weighted normalized-phase pose blend at cursor `(x, y)` and phase `u` in `[0, 1]`.
    pub fn evaluate(
        &self,
        skeleton: &Skeleton,
        stacks: &[LayerStack],
        x: f32,
        y: f32,
        phase_u: f64,
    ) -> Vec<Transform> {
        let valid: Vec<(&BlendSpaceNode, f32)> = self
            .nodes
            .iter()
            .filter(|n| n.clip_index < stacks.len())
            .map(|n| {
                let d2 = (n.x - x).powi(2) + (n.y - y).powi(2);
                let w = if d2 < 1e-5 { 1e6 } else { 1.0 / (d2 + 0.02) };
                (n, w)
            })
            .collect();
        if valid.is_empty() {
            return skeleton.rest_pose();
        }
        let w_sum: f32 = valid.iter().map(|&(_, w)| w).sum();
        let n_bones = skeleton.bones.len();
        let mut t_acc = vec![Vec3::ZERO; n_bones];
        let mut s_acc = vec![Vec3::ZERO; n_bones];
        let mut r_acc: Vec<Option<glam::Quat>> = vec![None; n_bones];
        let mut r_w_acc = vec![0.0_f32; n_bones];

        for (node, raw_w) in valid {
            let wn = raw_w / w_sum.max(1e-6);
            if wn < 1e-4 {
                continue;
            }
            let st = &stacks[node.clip_index];
            let t = (phase_u.rem_euclid(1.0)) * st.duration().max(1e-4);
            let pose = st.evaluate(skeleton, t);
            for bi in 0..n_bones.min(pose.len()) {
                t_acc[bi] += pose[bi].translation * wn;
                s_acc[bi] += pose[bi].scale * wn;
                r_acc[bi] = Some(match r_acc[bi] {
                    None => {
                        r_w_acc[bi] = wn;
                        pose[bi].rotation
                    }
                    Some(prev) => {
                        let next_w = r_w_acc[bi] + wn;
                        let frac = wn / next_w.max(1e-6);
                        r_w_acc[bi] = next_w;
                        slerp_shortest(prev, pose[bi].rotation, frac)
                    }
                });
            }
        }

        (0..n_bones)
            .map(|bi| {
                Transform::new(
                    t_acc[bi],
                    r_acc[bi].unwrap_or(skeleton.bones[bi].rest_local.rotation),
                    s_acc[bi],
                )
            })
            .collect()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum GameCameraPreset {
    #[default]
    ThirdPersonShoulder,
    Isometric,
    TopDown,
    SideScroller,
    CineTrack,
}

impl GameCameraPreset {
    pub const ALL: [Self; 5] = [
        Self::ThirdPersonShoulder,
        Self::Isometric,
        Self::TopDown,
        Self::SideScroller,
        Self::CineTrack,
    ];

    pub fn label(&self) -> &'static str {
        match self {
            Self::ThirdPersonShoulder => "3인칭 어깨 시점",
            Self::Isometric => "쿼터뷰",
            Self::TopDown => "위에서 보기",
            Self::SideScroller => "옆에서 보기",
            Self::CineTrack => "지정 카메라",
        }
    }

    pub fn label_en(&self) -> &'static str {
        match self {
            Self::ThirdPersonShoulder => "3rd-Person Shoulder",
            Self::Isometric => "Isometric",
            Self::TopDown => "Top-Down",
            Self::SideScroller => "Side-Scroll",
            Self::CineTrack => "Keyframe Camera",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CameraKeyframe {
    pub time: f64,
    pub yaw: f32,
    pub pitch: f32,
    pub distance: f32,
    pub target: Vec3,
    pub fov_deg: f32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CameraTrack {
    pub keys: Vec<CameraKeyframe>,
}

impl CameraTrack {
    pub fn upsert(&mut self, key: CameraKeyframe, eps: f64) {
        if let Some(k) = self.keys.iter_mut().find(|k| (k.time - key.time).abs() <= eps) {
            *k = key;
            return;
        }
        let pos = self.keys.partition_point(|k| k.time < key.time);
        self.keys.insert(pos, key);
    }

    pub fn sample(&self, t: f64) -> Option<CameraKeyframe> {
        let first = self.keys.first()?;
        if self.keys.len() == 1 || t <= first.time {
            return Some(*first);
        }
        let last = self.keys.len() - 1;
        if t >= self.keys[last].time {
            return Some(self.keys[last]);
        }
        let idx = self.keys.partition_point(|k| k.time <= t);
        let a = self.keys[idx.saturating_sub(1)];
        let b = self.keys[idx.min(last)];
        let dt = (b.time - a.time).max(1e-6);
        let u = ((t - a.time) / dt).clamp(0.0, 1.0) as f32;
        let s = u * u * (3.0 - 2.0 * u); // smoothstep camera ease
        Some(CameraKeyframe {
            time: t,
            yaw: a.yaw + (b.yaw - a.yaw) * s,
            pitch: a.pitch + (b.pitch - a.pitch) * s,
            distance: a.distance + (b.distance - a.distance) * s,
            target: a.target.lerp(b.target, s),
            fov_deg: a.fov_deg + (b.fov_deg - a.fov_deg) * s,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ik::tests::humanoid_skeleton;

    #[test]
    fn nla_crossfades_and_bakes_cleanly() {
        let skel = humanoid_skeleton();
        let mut c1 = Clip::new_empty("A", 1.0, 30.0);
        c1.set_bone_key(0, 0.0, Transform::IDENTITY, 1e-4);
        let mut c2 = Clip::new_empty("B", 1.0, 30.0);
        c2.set_bone_key(0, 0.0, Transform { translation: Vec3::new(2.0, 0.0, 0.0), ..Transform::IDENTITY }, 1e-4);
        let stacks = vec![LayerStack::from_base(c1), LayerStack::from_base(c2)];
        let nla = NlaTimeline {
            strips: vec![
                NlaStrip { clip_index: 0, start_time: 0.0, speed: 1.0, repeats: 1.0, blend_in: 0.0, blend_out: 0.0, weight: 1.0, bone_mask: vec![] },
                NlaStrip { clip_index: 1, start_time: 0.5, speed: 1.0, repeats: 1.0, blend_in: 0.5, blend_out: 0.0, weight: 1.0, bone_mask: vec![] },
            ],
        };
        let mid = nla.evaluate(&skel, &stacks, 0.75);
        assert!((mid[0].translation.x - 1.0).abs() < 0.05);
        let baked = nla.bake_to_clip("Combo", &skel, &stacks, 30.0);
        assert!((baked.duration - 1.5).abs() < 1e-4);
    }

    #[test]
    fn blend_space_2d_interpolates_between_nodes() {
        let skel = humanoid_skeleton();
        let mut idle = Clip::new_empty("Idle", 1.0, 30.0);
        idle.set_bone_key(0, 0.0, Transform::IDENTITY, 1e-4);
        let mut run = Clip::new_empty("Run", 1.0, 30.0);
        run.set_bone_key(0, 0.0, Transform { translation: Vec3::new(0.0, 1.0, 0.0), ..Transform::IDENTITY }, 1e-4);
        let stacks = vec![LayerStack::from_base(idle), LayerStack::from_base(run)];
        let bs = BlendSpace2D {
            nodes: vec![
                BlendSpaceNode { clip_index: 0, x: 0.0, y: 0.0 },
                BlendSpaceNode { clip_index: 1, x: 0.0, y: 1.0 },
            ],
        };
        let mid = bs.evaluate(&skel, &stacks, 0.0, 0.5, 0.0);
        assert!((mid[0].translation.y - 0.5).abs() < 0.05);
    }
}
