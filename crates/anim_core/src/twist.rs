//! Automatic Twist / Roll Bone distribution.
//!
//! When an animator rotates a wrist (`hand_l`/`hand_r`), shoulder (`upperarm_*`), or hip (`thigh_*`),
//! anatomical twist bones (`lowerarm_twist_*`, `upperarm_twist_*`, `LeftForeArmRoll`, etc.) should
//! absorb a smooth fraction of the longitudinal roll around the limb axis so the mesh twists cleanly
//! instead of pinching at the joint.

use glam::{Quat, Vec3};

use crate::clip::Clip;
use crate::skeleton::{Skeleton, Transform};

/// One detected twist relationship between a driver bone and a twist helper bone.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TwistBinding {
    pub twist_bone: usize,
    pub driver_bone: usize,
    /// Fraction of the driver's longitudinal roll applied to `twist_bone` (typically 0.45..0.55,
    /// or negative for counter-twist on upperarm/thigh).
    pub weight: f32,
    /// Local unit axis along the limb segment in `twist_bone`'s local space.
    pub local_axis: Vec3,
}

/// Decomposes quaternion `q` into `(swing, twist)` around unit `axis`, such that `q == swing * twist`.
pub fn swing_twist_decompose(q: Quat, axis: Vec3) -> (Quat, Quat) {
    let q = q.normalize();
    let axis = axis.normalize_or(Vec3::Y);
    let r = Vec3::new(q.x, q.y, q.z);
    let proj = axis * r.dot(axis);
    let mut twist = Quat::from_xyzw(proj.x, proj.y, proj.z, q.w);
    if twist.length_squared() < 1e-10 {
        twist = Quat::IDENTITY;
    } else {
        twist = twist.normalize();
    }
    let swing = (q * twist.conjugate()).normalize();
    (swing, twist)
}

fn is_twist_bone_name(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    low.contains("twist")
        || low.contains("roll")
        || low.contains("supinat")
        || low.contains("pronat")
}

/// Detects twist/roll bones in `skeleton` and infers their driver bone and roll fraction.
pub fn detect_twist_bindings(skeleton: &Skeleton) -> Vec<TwistBinding> {
    let mut bindings = Vec::new();
    let rest_world = skeleton.compute_world_matrices(&skeleton.rest_pose());

    for (bi, bone) in skeleton.bones.iter().enumerate() {
        if !is_twist_bone_name(&bone.name) {
            continue;
        }
        let Some(parent) = bone.parent else {
            continue;
        };
        let low = bone.name.to_ascii_lowercase();

        // Find sibling non-twist child of `parent` (e.g., `lowerarm_l` has children `hand_l` and `lowerarm_twist_01_l`)
        let distal_sibling = skeleton
            .bones
            .iter()
            .enumerate()
            .find(|&(ci, cb)| ci != bi && cb.parent == Some(parent) && !is_twist_bone_name(&cb.name))
            .map(|(ci, _)| ci);

        // Determine driver & roll fraction:
        // - Lower arm / calf twist: driven by distal child (hand / foot) with +0.5 roll
        // - Upper arm / thigh twist: counter-driven by parent itself with -0.5 roll (cancels proximal pinch)
        let is_proximal = low.contains("upperarm") || low.contains("thigh") || low.contains("upper_arm");
        let (driver_bone, weight) = if is_proximal {
            (parent, -0.5_f32)
        } else if let Some(sib) = distal_sibling {
            // Multiple twist bones (twist_01, twist_02) scale progressively
            let w = if low.contains("02") || low.contains("_2") {
                0.75
            } else {
                0.5
            };
            (sib, w)
        } else {
            continue;
        };

        // Infer longitudinal bone axis in `twist_bone`'s local space from parent -> distal_sibling vector.
        let p_world = rest_world[parent].transform_point3(Vec3::ZERO);
        let target_world = distal_sibling
            .map(|s| rest_world[s].transform_point3(Vec3::ZERO))
            .unwrap_or_else(|| rest_world[bi].transform_point3(Vec3::ZERO));
        let world_dir = (target_world - p_world).normalize_or(Vec3::Y);
        let local_axis = rest_world[bi]
            .inverse()
            .transform_vector3(world_dir)
            .normalize_or(Vec3::Y);

        bindings.push(TwistBinding {
            twist_bone: bi,
            driver_bone,
            weight,
            local_axis,
        });
    }
    bindings
}

/// Applies automatic twist distribution onto `pose` in place using detected bindings.
pub fn apply_auto_twist_bones(skeleton: &Skeleton, pose: &mut [Transform]) -> usize {
    let bindings = detect_twist_bindings(skeleton);
    apply_twist_bindings(skeleton, pose, &bindings)
}

pub fn apply_twist_bindings(
    skeleton: &Skeleton,
    pose: &mut [Transform],
    bindings: &[TwistBinding],
) -> usize {
    let mut updated = 0usize;
    for b in bindings {
        if b.twist_bone >= pose.len() || b.driver_bone >= pose.len() {
            continue;
        }
        let driver_rest = skeleton.bones[b.driver_bone].rest_local.rotation;
        let driver_delta = (driver_rest.conjugate() * pose[b.driver_bone].rotation).normalize();
        let (_, twist_q) = swing_twist_decompose(driver_delta, b.local_axis);
        let (ax, ang) = twist_q.to_axis_angle();
        if !ax.is_finite() || ang.abs() < 1e-5 {
            continue;
        }
        // Shortest signed angle in [-pi, pi]
        let signed = if ang > std::f32::consts::PI {
            ang - std::f32::consts::TAU
        } else {
            ang
        };
        let half = Quat::from_axis_angle(ax, signed * b.weight);
        let twist_rest = skeleton.bones[b.twist_bone].rest_local.rotation;
        pose[b.twist_bone].rotation = (twist_rest * half).normalize();
        updated += 1;
    }
    updated
}

/// Bakes automatic twist bone keys into `clip` at every existing driver keyframe time.
pub fn bake_auto_twist_to_clip(skeleton: &Skeleton, clip: &mut Clip, eps: f64) -> usize {
    let bindings = detect_twist_bindings(skeleton);
    if bindings.is_empty() {
        return 0;
    }
    let times = clip.all_key_times();
    let mut written = 0usize;
    for t in times {
        let mut pose = crate::clip::sample_pose(skeleton, clip, t);
        if apply_twist_bindings(skeleton, &mut pose, &bindings) > 0 {
            for b in &bindings {
                clip.set_bone_key(b.twist_bone, t, pose[b.twist_bone], eps);
                written += 1;
            }
        }
    }
    written
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skeleton::Bone;
    use glam::Mat4;

    fn arm_with_twist_skeleton() -> Skeleton {
        Skeleton {
            bones: vec![
                Bone {
                    name: "lowerarm_l".into(),
                    parent: None,
                    rest_local: Transform::IDENTITY,
                    inverse_bind: Mat4::IDENTITY,
                },
                Bone {
                    name: "hand_l".into(),
                    parent: Some(0),
                    rest_local: Transform {
                        translation: Vec3::new(0.0, 0.3, 0.0),
                        ..Transform::IDENTITY
                    },
                    inverse_bind: Mat4::IDENTITY,
                },
                Bone {
                    name: "lowerarm_twist_01_l".into(),
                    parent: Some(0),
                    rest_local: Transform {
                        translation: Vec3::new(0.0, 0.15, 0.0),
                        ..Transform::IDENTITY
                    },
                    inverse_bind: Mat4::IDENTITY,
                },
            ],
        }
    }

    #[test]
    fn swing_twist_separates_longitudinal_roll() {
        let twist_in = Quat::from_rotation_y(1.2);
        let swing_in = Quat::from_rotation_x(0.4);
        let combined = (swing_in * twist_in).normalize();
        let (sw, tw) = swing_twist_decompose(combined, Vec3::Y);
        assert!(tw.angle_between(twist_in) < 1e-4);
        assert!(sw.angle_between(swing_in) < 1e-4);
    }

    #[test]
    fn forearm_twist_receives_half_of_hand_roll() {
        let skel = arm_with_twist_skeleton();
        let bindings = detect_twist_bindings(&skel);
        assert_eq!(bindings.len(), 1);
        assert_eq!(bindings[0].twist_bone, 2);
        assert_eq!(bindings[0].driver_bone, 1);

        let mut pose = skel.rest_pose();
        pose[1].rotation = Quat::from_rotation_y(90.0_f32.to_radians());
        apply_auto_twist_bones(&skel, &mut pose);
        let (_, ang) = pose[2].rotation.to_axis_angle();
        assert!(
            (ang.to_degrees() - 45.0).abs() < 0.5,
            "expected ~45 deg forearm twist, got {}",
            ang.to_degrees()
        );
    }
}
