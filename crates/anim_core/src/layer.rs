use std::collections::BTreeSet;

use glam::{Quat, Vec3};
use serde::{Deserialize, Serialize};

use crate::clip::{sample_pose, slerp_shortest, Clip};
use crate::skeleton::{Skeleton, Transform};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LayerMode {
    Override,
    Additive,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnimLayer {
    pub name: String,
    pub mode: LayerMode,
    pub enabled: bool,
    pub weight: f32,
    pub clip: Clip,
    #[serde(default)]
    pub bone_mask: Vec<usize>,
}

/// A named point in time on the timeline ("foot down", "hit"), kept sorted by time.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Marker {
    pub time: f64,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LayerStack {
    pub base: Clip,
    pub layers: Vec<AnimLayer>,
    pub active_layer: Option<usize>,
    #[serde(default)]
    pub markers: Vec<Marker>,
}

impl LayerStack {
    pub fn from_base(base: Clip) -> Self {
        Self {
            base,
            layers: Vec::new(),
            active_layer: None,
            markers: Vec::new(),
        }
    }

    /// Inserts a marker keeping time order and returns its index.
    pub fn add_marker(&mut self, time: f64, name: impl Into<String>) -> usize {
        let pos = self.markers.partition_point(|m| m.time <= time);
        self.markers.insert(
            pos,
            Marker {
                time: time.max(0.0),
                name: name.into(),
            },
        );
        pos
    }

    pub fn duration(&self) -> f64 {
        let mut dur = self.base.duration;
        for layer in &self.layers {
            if layer.enabled && layer.clip.duration > dur {
                dur = layer.clip.duration;
            }
        }
        dur.max(0.1)
    }

    pub fn fps(&self) -> f32 {
        self.base.fps.max(1.0)
    }

    pub fn add_layer(&mut self, name: impl Into<String>, mode: LayerMode) -> usize {
        let layer = AnimLayer {
            name: name.into(),
            mode,
            enabled: true,
            weight: 1.0,
            clip: Clip::new_empty("layer", self.base.duration, self.base.fps),
            bone_mask: Vec::new(),
        };
        self.layers.push(layer);
        let idx = self.layers.len() - 1;
        self.active_layer = Some(idx);
        idx
    }

    pub fn remove_layer(&mut self, idx: usize) {
        if idx >= self.layers.len() {
            return;
        }
        self.layers.remove(idx);
        self.active_layer = match self.active_layer {
            Some(a) if a == idx => {
                if self.layers.is_empty() {
                    None
                } else {
                    Some(idx.min(self.layers.len() - 1))
                }
            }
            Some(a) if a > idx => Some(a - 1),
            other => other,
        };
    }

    pub fn active_clip(&self) -> &Clip {
        match self.active_layer.and_then(|i| self.layers.get(i)) {
            Some(l) => &l.clip,
            None => &self.base,
        }
    }

    pub fn active_clip_mut(&mut self) -> &mut Clip {
        match self.active_layer {
            Some(i) if i < self.layers.len() => &mut self.layers[i].clip,
            _ => &mut self.base,
        }
    }

    pub fn evaluate_up_to(
        &self,
        skeleton: &Skeleton,
        time_sec: f64,
        max_layer_exclusive: usize,
    ) -> Vec<Transform> {
        let mut pose = sample_pose(skeleton, &self.base, time_sec);
        let limit = max_layer_exclusive.min(self.layers.len());

        for layer in &self.layers[..limit] {
            if !layer.enabled || layer.weight <= 0.0 {
                continue;
            }
            let w = layer.weight.clamp(0.0, 1.0);
            for track in &layer.clip.tracks {
                let b = track.bone_index;
                if !layer.bone_mask.is_empty() && !layer.bone_mask.contains(&b) {
                    continue;
                }
                let Some(bone_pose) = pose.get_mut(b) else {
                    continue;
                };
                let Some((ot, or, os)) = layer.clip.sample_track_transform(b, time_sec) else {
                    continue;
                };
                match layer.mode {
                    LayerMode::Override => {
                        if let Some(t) = ot {
                            bone_pose.translation = bone_pose.translation.lerp(t, w);
                        }
                        if let Some(r) = or {
                            bone_pose.rotation = slerp_shortest(bone_pose.rotation, r, w);
                        }
                        if let Some(s) = os {
                            bone_pose.scale = bone_pose.scale.lerp(s, w);
                        }
                    }
                    LayerMode::Additive => {
                        if let Some(dt) = ot {
                            bone_pose.translation += dt * w;
                        }
                        if let Some(dr) = or {
                            let weighted_delta = slerp_shortest(Quat::IDENTITY, dr, w);
                            bone_pose.rotation = (bone_pose.rotation * weighted_delta).normalize();
                        }
                        if let Some(ds) = os {
                            let target_s = bone_pose.scale * ds;
                            bone_pose.scale = bone_pose.scale.lerp(target_s, w);
                        }
                    }
                }
            }
        }
        pose
    }

    pub fn evaluate(&self, skeleton: &Skeleton, time_sec: f64) -> Vec<Transform> {
        self.evaluate_up_to(skeleton, time_sec, self.layers.len())
    }

    pub fn set_bone_pose_at(
        &mut self,
        skeleton: &Skeleton,
        time_sec: f64,
        bone_index: usize,
        desired_local: Transform,
        eps: f64,
    ) {
        let time_sec = time_sec.max(0.0);
        match self.active_layer {
            None => {
                self.base.set_bone_key(bone_index, time_sec, desired_local, eps);
            }
            Some(li) if li < self.layers.len() => {
                let mode = self.layers[li].mode;
                match mode {
                    LayerMode::Override => {
                        self.layers[li]
                            .clip
                            .set_bone_key(bone_index, time_sec, desired_local, eps);
                    }
                    LayerMode::Additive => {
                        let under = self
                            .evaluate_up_to(skeleton, time_sec, li)
                            .get(bone_index)
                            .copied()
                            .unwrap_or_else(|| {
                                skeleton
                                    .bones
                                    .get(bone_index)
                                    .map(|b| b.rest_local)
                                    .unwrap_or(Transform::IDENTITY)
                            });
                        let delta_t = desired_local.translation - under.translation;
                        let delta_r = (under.rotation.normalize().inverse()
                            * desired_local.rotation.normalize())
                        .normalize();
                        let delta_s = Vec3::new(
                            safe_div(desired_local.scale.x, under.scale.x),
                            safe_div(desired_local.scale.y, under.scale.y),
                            safe_div(desired_local.scale.z, under.scale.z),
                        );
                        self.layers[li].clip.set_bone_key(
                            bone_index,
                            time_sec,
                            Transform::new(delta_t, delta_r, delta_s),
                            eps,
                        );
                    }
                }
            }
            _ => {
                self.base.set_bone_key(bone_index, time_sec, desired_local, eps);
            }
        }
    }

    pub fn bake_to_base(&mut self, skeleton: &Skeleton) {
        let dur = self.duration();
        let fps = self.fps() as f64;
        let mut animated_bones = BTreeSet::new();
        for tr in &self.base.tracks {
            animated_bones.insert(tr.bone_index);
        }
        for layer in &self.layers {
            if layer.enabled && layer.weight > 0.0 {
                for tr in &layer.clip.tracks {
                    animated_bones.insert(tr.bone_index);
                }
            }
        }

        let num_frames = ((dur * fps).round() as usize).max(1) + 1;
        let mut baked = Clip::new_empty(self.base.name.clone(), dur, self.fps());
        for f in 0..num_frames {
            let t = if f + 1 == num_frames {
                dur
            } else {
                (f as f64) / fps
            };
            let pose = self.evaluate(skeleton, t);
            for &bi in &animated_bones {
                if let Some(&tf) = pose.get(bi) {
                    baked.set_bone_key(bi, t, tf, 1e-6);
                }
            }
        }

        self.base = baked;
        self.layers.clear();
        self.active_layer = None;
    }
}

fn safe_div(a: f32, b: f32) -> f32 {
    if b.abs() > 1e-5 {
        a / b
    } else {
        1.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skeleton::Bone;
    use glam::Mat4;

    fn test_skeleton() -> Skeleton {
        Skeleton {
            bones: vec![
                Bone {
                    name: "root".into(),
                    parent: None,
                    rest_local: Transform::IDENTITY,
                    inverse_bind: Mat4::IDENTITY,
                },
                Bone {
                    name: "arm".into(),
                    parent: Some(0),
                    rest_local: Transform::new(Vec3::new(0.0, 1.0, 0.0), Quat::IDENTITY, Vec3::ONE),
                    inverse_bind: Mat4::IDENTITY,
                },
            ],
        }
    }

    #[test]
    fn layer_override_and_additive_compose() {
        let skel = test_skeleton();
        let mut base = Clip::new_empty("base", 1.0, 30.0);
        base.set_bone_key(
            1,
            0.0,
            Transform::new(Vec3::new(0.0, 1.0, 0.0), Quat::from_rotation_z(0.5), Vec3::ONE),
            1e-4,
        );

        let mut stack = LayerStack::from_base(base);
        let ovr_idx = stack.add_layer("ovr", LayerMode::Override);
        stack.layers[ovr_idx].weight = 0.5;
        stack.layers[ovr_idx].clip.set_bone_key(
            1,
            0.0,
            Transform::new(Vec3::new(0.0, 1.0, 0.0), Quat::from_rotation_z(1.5), Vec3::ONE),
            1e-4,
        );
        let pose_ovr = stack.evaluate(&skel, 0.0);
        assert!(pose_ovr[1].rotation.dot(Quat::from_rotation_z(1.0)).abs() > 0.9999);

        let add_idx = stack.add_layer("add", LayerMode::Additive);
        stack.layers[add_idx].clip.set_bone_key(
            1,
            0.0,
            Transform::new(Vec3::new(0.2, 0.0, 0.0), Quat::from_rotation_z(0.25), Vec3::ONE),
            1e-4,
        );
        let pose_add = stack.evaluate(&skel, 0.0);
        assert!((pose_add[1].translation.x - 0.2).abs() < 1e-4);
        assert!(pose_add[1].rotation.dot(Quat::from_rotation_z(1.25)).abs() > 0.9999);
    }

    #[test]
    fn layer_set_desired_pose_roundtrip() {
        let skel = test_skeleton();
        let mut base = Clip::new_empty("base", 1.0, 30.0);
        base.set_bone_key(
            1,
            0.5,
            Transform::new(Vec3::new(0.0, 1.0, 0.0), Quat::from_rotation_y(0.4), Vec3::ONE),
            1e-4,
        );
        let mut stack = LayerStack::from_base(base);
        stack.add_layer("fix", LayerMode::Additive);

        let desired = Transform::new(
            Vec3::new(0.1, 1.2, 0.0),
            Quat::from_rotation_y(0.9) * Quat::from_rotation_x(0.3),
            Vec3::new(1.0, 1.5, 1.0),
        );
        stack.set_bone_pose_at(&skel, 0.5, 1, desired, 1e-4);
        let evaluated = stack.evaluate(&skel, 0.5)[1];
        assert!((evaluated.translation - desired.translation).length() < 1e-4);
        assert!(evaluated.rotation.dot(desired.rotation).abs() > 0.9999);
        assert!((evaluated.scale - desired.scale).length() < 1e-4);
    }

    #[test]
    fn layer_bake_matches_evaluated_poses() {
        let skel = test_skeleton();
        let mut base = Clip::new_empty("base", 1.0, 30.0);
        base.set_bone_key(
            1,
            0.0,
            Transform::new(Vec3::new(0.0, 1.0, 0.0), Quat::IDENTITY, Vec3::ONE),
            1e-4,
        );
        base.set_bone_key(
            1,
            1.0,
            Transform::new(Vec3::new(0.0, 1.0, 0.0), Quat::from_rotation_z(1.0), Vec3::ONE),
            1e-4,
        );
        let mut stack = LayerStack::from_base(base);
        stack.add_layer("add", LayerMode::Additive);
        stack.set_bone_pose_at(
            &skel,
            0.5,
            1,
            Transform::new(Vec3::new(0.0, 1.0, 0.0), Quat::from_rotation_z(1.2), Vec3::ONE),
            1e-4,
        );

        let before_mid = stack.evaluate(&skel, 0.5)[1];
        stack.bake_to_base(&skel);
        assert!(stack.layers.is_empty());
        assert!(stack.active_layer.is_none());
        let after_mid = stack.evaluate(&skel, 0.5)[1];
        assert!(before_mid.rotation.dot(after_mid.rotation).abs() > 0.999);
    }
}
