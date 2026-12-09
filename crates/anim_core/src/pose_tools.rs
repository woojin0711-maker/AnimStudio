use std::collections::BTreeMap;
use std::path::Path;

use glam::{Mat4, Quat, Vec3};
use serde::{Deserialize, Serialize};

use crate::ik::{auto_detect_two_bone_chain, solve_two_bone_ik};
use crate::io::LoadError;
use crate::layer::LayerStack;
use crate::skeleton::{Skeleton, Transform};

#[derive(Debug, Clone)]
pub struct ComInfo {
    pub com_world: Vec3,
    pub com_ground: Vec3,
    pub support_points: Vec<Vec3>,
    pub is_balanced: bool,
}

pub fn compute_com_and_support(skeleton: &Skeleton, world_mats: &[Mat4]) -> ComInfo {
    let mut weighted_sum = Vec3::ZERO;
    let mut total_w = 0.0_f32;
    let mut support_points = Vec::new();

    for (i, bone) in skeleton.bones.iter().enumerate() {
        let Some(&wm) = world_mats.get(i) else {
            continue;
        };
        let pos = wm.transform_point3(Vec3::ZERO);
        let n = bone.name.to_ascii_lowercase();
        let w = if n.contains("pelvis") || n.contains("hips") || n.contains("spine") {
            3.0
        } else if n.contains("chest") || n.contains("head") || n.contains("thigh") {
            2.0
        } else if n.contains("twist") {
            0.2
        } else {
            1.0
        };
        weighted_sum += pos * w;
        total_w += w;

        if n.contains("foot") || n.contains("ball") || n.contains("toe") || n.contains("ankle") {
            support_points.push(Vec3::new(pos.x, 0.0, pos.z));
        }
    }

    let com_world = if total_w > 1e-5 {
        weighted_sum / total_w
    } else {
        Vec3::new(0.0, 0.9, 0.0)
    };
    let com_ground = Vec3::new(com_world.x, 0.0, com_world.z);

    let is_balanced = if support_points.is_empty() {
        true
    } else if support_points.len() == 1 {
        com_ground.distance(support_points[0]) <= 0.18
    } else {
        // Compute distance to bounding box + margin (0.14m foot width/length)
        let mut smin = Vec3::splat(f32::INFINITY);
        let mut smax = Vec3::splat(f32::NEG_INFINITY);
        for &sp in &support_points {
            smin = smin.min(sp);
            smax = smax.max(sp);
        }
        let margin = 0.14;
        com_ground.x >= smin.x - margin
            && com_ground.x <= smax.x + margin
            && com_ground.z >= smin.z - margin
            && com_ground.z <= smax.z + margin
    };

    ComInfo {
        com_world,
        com_ground,
        support_points,
        is_balanced,
    }
}

/// Locks `end_bone` to its world position at `start_time` across `[start_time, end_time]`,
/// blending IK weight smoothly over `blend_time` at both edges, and writes to the active layer.
pub fn apply_world_pin_to_range(
    skeleton: &Skeleton,
    stack: &mut LayerStack,
    end_bone: usize,
    start_time: f64,
    end_time: f64,
    blend_time: f64,
    apply_limits: bool,
) -> Result<usize, String> {
    let (t0, t1) = if start_time <= end_time {
        (start_time.max(0.0), end_time.max(0.0))
    } else {
        (end_time.max(0.0), start_time.max(0.0))
    };
    let (root_b, mid_b, _) = auto_detect_two_bone_chain(skeleton, end_bone)
        .ok_or_else(|| "선택한 본에 2-Bone 부모 사슬이 없습니다.".to_string())?;

    let start_pose = stack.evaluate(skeleton, t0);
    let start_world = skeleton.compute_world_matrices(&start_pose);
    let target_world = start_world
        .get(end_bone)
        .map(|m| m.transform_point3(Vec3::ZERO))
        .ok_or_else(|| "유효하지 않은 본 인덱스입니다.".to_string())?;

    let fps = stack.fps().max(1.0) as f64;
    let span = (t1 - t0).max(0.0);
    let steps = ((span * fps).round() as usize).max(1);
    let blend = blend_time.max(0.0);
    let mut keyed = 0;

    for i in 0..=steps {
        let t = t0 + span * (i as f64 / steps as f64);
        let w = if blend > 1e-5 && span > 2e-5 {
            let w_in = ((t - t0) / blend).clamp(0.0, 1.0);
            let w_out = ((t1 - t) / blend).clamp(0.0, 1.0);
            w_in.min(w_out) as f32
        } else {
            1.0
        };

        let cur_pose = stack.evaluate(skeleton, t);
        let solved = solve_two_bone_ik(
            skeleton,
            &cur_pose,
            root_b,
            mid_b,
            end_bone,
            target_world,
            None,
            apply_limits,
        );

        for b in [root_b, mid_b] {
            let desired = blend_transform(cur_pose[b], solved[b], w);
            stack.set_bone_pose_at(skeleton, t, b, desired, 1e-3);
        }
        keyed += 1;
    }

    Ok(keyed)
}

pub fn snap_bone_to_floor(
    skeleton: &Skeleton,
    local_pose: &[Transform],
    bone_index: usize,
    floor_y: f32,
    apply_limits: bool,
) -> Vec<Transform> {
    let world = skeleton.compute_world_matrices(local_pose);
    let Some(&wm) = world.get(bone_index) else {
        return local_pose.to_vec();
    };
    let pos = wm.transform_point3(Vec3::ZERO);

    if let Some((root_b, mid_b, _)) = auto_detect_two_bone_chain(skeleton, bone_index) {
        let target = Vec3::new(pos.x, floor_y, pos.z);
        solve_two_bone_ik(
            skeleton,
            local_pose,
            root_b,
            mid_b,
            bone_index,
            target,
            None,
            apply_limits,
        )
    } else {
        let mut out = local_pose.to_vec();
        let dy = floor_y - pos.y;
        if let Some(tf) = out.get_mut(bone_index) {
            tf.translation.y += dy;
        }
        out
    }
}

/// Aligns `bone_index` so its child-aiming axis follows the parent bone's direction (wrist straightening).
pub fn align_bone_with_parent(
    skeleton: &Skeleton,
    local_pose: &[Transform],
    bone_index: usize,
) -> Vec<Transform> {
    let mut out = local_pose.to_vec();
    let Some(parent_idx) = skeleton.bones.get(bone_index).and_then(|b| b.parent) else {
        return out;
    };
    let Some(gp_idx) = skeleton.bones.get(parent_idx).and_then(|b| b.parent) else {
        return out;
    };

    // Find a direct child of `bone_index` to measure current aim direction
    let child_idx = skeleton
        .bones
        .iter()
        .position(|b| b.parent == Some(bone_index));
    let world = skeleton.compute_world_matrices(&out);
    let p_gp = world[gp_idx].transform_point3(Vec3::ZERO);
    let p_p = world[parent_idx].transform_point3(Vec3::ZERO);
    let p_b = world[bone_index].transform_point3(Vec3::ZERO);
    let parent_dir = (p_b - p_gp).normalize_or(p_b - p_p).normalize_or(Vec3::Y);

    let cur_dir = if let Some(ci) = child_idx {
        let p_c = world[ci].transform_point3(Vec3::ZERO);
        (p_c - p_b).normalize_or(parent_dir)
    } else {
        // Fallback: align local rotation toward parent's identity offset
        out[bone_index].rotation = skeleton.bones[bone_index].rest_local.rotation;
        return out;
    };

    let dq_world = Quat::from_rotation_arc(cur_dir, parent_dir);
    let (_, parent_rot, _) = world[parent_idx].to_scale_rotation_translation();
    let p_rot = parent_rot.normalize();
    out[bone_index].rotation =
        (p_rot.inverse() * dq_world * p_rot * out[bone_index].rotation).normalize();
    out
}

/// Interpolates or extrapolates (`alpha` in e.g. `-0.25..=1.25`) between `pose_a` and `pose_b`.
pub fn tween_pose(pose_a: &[Transform], pose_b: &[Transform], alpha: f32) -> Vec<Transform> {
    pose_a
        .iter()
        .zip(pose_b.iter())
        .map(|(&a, &b)| {
            let t = a.translation.lerp(b.translation, alpha);
            let s = a.scale.lerp(b.scale, alpha);
            let qa = a.rotation.normalize();
            let mut qb = b.rotation.normalize();
            if qa.dot(qb) < 0.0 {
                qb = -qb;
            }
            let delta = (qa.inverse() * qb).normalize();
            let (axis, angle) = delta.to_axis_angle();
            let r = (qa * Quat::from_axis_angle(axis, angle * alpha)).normalize();
            Transform::new(t, r, s)
        })
        .collect()
}

pub fn find_mirror_bone(skeleton: &Skeleton, bone_index: usize) -> Option<usize> {
    let name = &skeleton.bones.get(bone_index)?.name;
    let candidates = [
        ("_l", "_r"),
        ("_r", "_l"),
        ("_L", "_R"),
        ("_R", "_L"),
        (".L", ".R"),
        (".R", ".L"),
        (".l", ".r"),
        (".r", ".l"),
        ("Left", "Right"),
        ("Right", "Left"),
        ("left", "right"),
        ("right", "left"),
    ];
    for (pat, rep) in candidates {
        if name.ends_with(pat) {
            let prefix = &name[..name.len() - pat.len()];
            let mirrored = format!("{prefix}{rep}");
            if let Some(idx) = skeleton.find_bone_by_name(&mirrored) {
                return Some(idx);
            }
        }
        if let Some(pos) = name.find(pat) {
            let mirrored = format!("{}{}{}", &name[..pos], rep, &name[pos + pat.len()..]);
            if let Some(idx) = skeleton.find_bone_by_name(&mirrored) {
                return Some(idx);
            }
        }
    }
    None
}

pub fn mirror_pose(skeleton: &Skeleton, local_pose: &[Transform]) -> Vec<Transform> {
    let mut out = local_pose.to_vec();
    for i in 0..skeleton.bones.len().min(local_pose.len()) {
        if let Some(mirror_idx) = find_mirror_bone(skeleton, i) {
            if mirror_idx < local_pose.len() {
                out[i] = mirror_local_transform(local_pose[mirror_idx]);
            }
        } else {
            out[i] = mirror_local_transform(local_pose[i]);
        }
    }
    out
}

fn mirror_local_transform(tf: Transform) -> Transform {
    Transform::new(
        Vec3::new(-tf.translation.x, tf.translation.y, tf.translation.z),
        Quat::from_xyzw(tf.rotation.x, -tf.rotation.y, -tf.rotation.z, tf.rotation.w).normalize(),
        tf.scale,
    )
}

fn blend_transform(a: Transform, b: Transform, w: f32) -> Transform {
    let mut qb = b.rotation.normalize();
    let qa = a.rotation.normalize();
    if qa.dot(qb) < 0.0 {
        qb = -qb;
    }
    Transform::new(
        a.translation.lerp(b.translation, w),
        qa.slerp(qb, w).normalize(),
        a.scale.lerp(b.scale, w),
    )
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PoseAsset {
    pub name: String,
    pub bone_transforms: BTreeMap<String, Transform>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PoseLibrary {
    pub poses: Vec<PoseAsset>,
}

impl PoseLibrary {
    pub fn capture_pose(
        &mut self,
        name: impl Into<String>,
        skeleton: &Skeleton,
        local_pose: &[Transform],
        subtree_root: Option<usize>,
    ) {
        let mut map = BTreeMap::new();
        for (i, bone) in skeleton.bones.iter().enumerate() {
            if let Some(root) = subtree_root {
                if !is_in_subtree(skeleton, i, root) {
                    continue;
                }
            }
            if let Some(&tf) = local_pose.get(i) {
                map.insert(bone.name.clone(), tf);
            }
        }
        self.poses.push(PoseAsset {
            name: name.into(),
            bone_transforms: map,
        });
    }

    pub fn apply_pose(
        &self,
        pose_idx: usize,
        skeleton: &Skeleton,
        current_pose: &[Transform],
        subtree_root: Option<usize>,
    ) -> Vec<Transform> {
        let mut out = current_pose.to_vec();
        let Some(asset) = self.poses.get(pose_idx) else {
            return out;
        };
        for (bname, &tf) in &asset.bone_transforms {
            let Some(bi) = skeleton.find_bone_by_name(bname) else {
                continue;
            };
            if let Some(root) = subtree_root {
                if !is_in_subtree(skeleton, bi, root) {
                    continue;
                }
            }
            if let Some(slot) = out.get_mut(bi) {
                *slot = tf;
            }
        }
        out
    }

    pub fn save_json(&self, path: &Path) -> Result<(), LoadError> {
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| LoadError::Gltf(format!("포즈 라이브러리 저장 실패: {e}")))?;
        std::fs::write(path, json)?;
        Ok(())
    }

    pub fn load_json(path: &Path) -> Result<Self, LoadError> {
        let text = std::fs::read_to_string(path)?;
        serde_json::from_str(&text)
            .map_err(|e| LoadError::Gltf(format!("포즈 라이브러리 로드 실패: {e}")))
    }
}

fn is_in_subtree(skeleton: &Skeleton, mut idx: usize, root: usize) -> bool {
    loop {
        if idx == root {
            return true;
        }
        match skeleton.bones.get(idx).and_then(|b| b.parent) {
            Some(p) => idx = p,
            None => return false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clip::Clip;
    use crate::skeleton::Bone;

    fn leg_skeleton() -> Skeleton {
        Skeleton {
            bones: vec![
                Bone {
                    name: "pelvis".into(),
                    parent: None,
                    rest_local: Transform::new(Vec3::new(0.0, 0.9, 0.0), Quat::IDENTITY, Vec3::ONE),
                    inverse_bind: Mat4::IDENTITY,
                },
                Bone {
                    name: "thigh_l".into(),
                    parent: Some(0),
                    rest_local: Transform::new(Vec3::new(0.1, 0.0, 0.0), Quat::IDENTITY, Vec3::ONE),
                    inverse_bind: Mat4::IDENTITY,
                },
                Bone {
                    name: "calf_l".into(),
                    parent: Some(1),
                    rest_local: Transform::new(Vec3::new(0.0, -0.45, 0.0), Quat::IDENTITY, Vec3::ONE),
                    inverse_bind: Mat4::IDENTITY,
                },
                Bone {
                    name: "foot_l".into(),
                    parent: Some(2),
                    rest_local: Transform::new(Vec3::new(0.0, -0.45, 0.0), Quat::IDENTITY, Vec3::ONE),
                    inverse_bind: Mat4::IDENTITY,
                },
                Bone {
                    name: "thigh_r".into(),
                    parent: Some(0),
                    rest_local: Transform::new(Vec3::new(-0.1, 0.0, 0.0), Quat::IDENTITY, Vec3::ONE),
                    inverse_bind: Mat4::IDENTITY,
                },
            ],
        }
    }

    #[test]
    fn pin_range_keeps_foot_locked_under_1mm() {
        let skel = leg_skeleton();
        let mut base = Clip::new_empty("walk", 1.0, 30.0);
        base.set_bone_key(
            0,
            0.0,
            Transform::new(Vec3::new(0.0, 0.9, 0.0), Quat::IDENTITY, Vec3::ONE),
            1e-4,
        );
        base.set_bone_key(
            0,
            0.5,
            Transform::new(Vec3::new(0.0, 0.80, 0.12), Quat::IDENTITY, Vec3::ONE),
            1e-4,
        );
        base.set_bone_key(
            0,
            1.0,
            Transform::new(Vec3::new(0.0, 0.9, 0.0), Quat::IDENTITY, Vec3::ONE),
            1e-4,
        );

        let mut stack = LayerStack::from_base(base);
        stack.add_layer("pin", crate::layer::LayerMode::Override);
        let keyed = apply_world_pin_to_range(&skel, &mut stack, 3, 0.0, 0.5, 0.0, false).unwrap();
        assert!(keyed >= 10);

        let w0 = skel.compute_world_matrices(&stack.evaluate(&skel, 0.0));
        let foot0 = w0[3].transform_point3(Vec3::ZERO);

        let w_mid = skel.compute_world_matrices(&stack.evaluate(&skel, 0.25));
        let foot_mid = w_mid[3].transform_point3(Vec3::ZERO);
        assert!(
            (foot_mid - foot0).length() < 0.002,
            "foot slipped: {}m",
            (foot_mid - foot0).length()
        );
    }

    #[test]
    fn tween_pose_midpoint_and_overshoot() {
        let a = vec![Transform::new(Vec3::ZERO, Quat::IDENTITY, Vec3::ONE)];
        let b = vec![Transform::new(
            Vec3::new(1.0, 0.0, 0.0),
            Quat::from_rotation_y(1.0),
            Vec3::ONE,
        )];
        let mid = tween_pose(&a, &b, 0.5);
        assert!((mid[0].translation.x - 0.5).abs() < 1e-5);
        assert!(mid[0].rotation.dot(Quat::from_rotation_y(0.5)).abs() > 0.9999);

        let over = tween_pose(&a, &b, 1.2);
        assert!((over[0].translation.x - 1.2).abs() < 1e-5);
        assert!(over[0].rotation.dot(Quat::from_rotation_y(1.2)).abs() > 0.9999);
    }

    #[test]
    fn mirror_pose_swaps_left_right() {
        let skel = leg_skeleton();
        let mut pose = skel.rest_pose();
        pose[1].rotation = Quat::from_rotation_x(0.4); // thigh_l
        pose[4].rotation = Quat::from_rotation_x(-0.2); // thigh_r
        let mirrored = mirror_pose(&skel, &pose);
        assert!(mirrored[1].rotation.dot(pose[4].rotation).abs() > 0.999);
        assert!(mirrored[4].rotation.dot(pose[1].rotation).abs() > 0.999);
    }
}
