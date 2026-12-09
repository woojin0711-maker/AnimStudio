use glam::{EulerRot, Mat3, Mat4, Quat, Vec3};

use crate::skeleton::{Skeleton, Transform};

#[derive(Debug, Clone, Copy)]
pub struct JointLimit {
    pub min_deg: Vec3,
    pub max_deg: Vec3,
}

pub fn infer_joint_limit(bone_name: &str) -> Option<JointLimit> {
    let n = bone_name.to_ascii_lowercase();
    if n.contains("knee") || n.contains("calf") || n.contains("shin") {
        Some(JointLimit {
            min_deg: Vec3::new(-150.0, -15.0, -15.0),
            max_deg: Vec3::new(150.0, 15.0, 15.0),
        })
    } else if n.contains("elbow") || n.contains("lowerarm") || n.contains("forearm") {
        Some(JointLimit {
            min_deg: Vec3::new(-155.0, -25.0, -155.0),
            max_deg: Vec3::new(155.0, 25.0, 155.0),
        })
    } else if n.contains("wrist") || n.contains("hand") {
        Some(JointLimit {
            min_deg: Vec3::new(-75.0, -45.0, -75.0),
            max_deg: Vec3::new(75.0, 45.0, 75.0),
        })
    } else if n.contains("ankle") || n.contains("foot") {
        Some(JointLimit {
            min_deg: Vec3::new(-60.0, -35.0, -35.0),
            max_deg: Vec3::new(60.0, 35.0, 35.0),
        })
    } else if n.contains("neck") || n.contains("head") {
        Some(JointLimit {
            min_deg: Vec3::new(-50.0, -70.0, -40.0),
            max_deg: Vec3::new(50.0, 70.0, 40.0),
        })
    } else if n.contains("spine") || n.contains("chest") {
        Some(JointLimit {
            min_deg: Vec3::new(-45.0, -45.0, -35.0),
            max_deg: Vec3::new(45.0, 45.0, 35.0),
        })
    } else if n.contains("thigh") || n.contains("upperleg") || n.contains("upperarm") {
        Some(JointLimit {
            min_deg: Vec3::new(-135.0, -90.0, -135.0),
            max_deg: Vec3::new(135.0, 90.0, 135.0),
        })
    } else {
        None
    }
}

pub fn clamp_local_rotation(rot: Quat, rest_rot: Quat, limit: &JointLimit) -> Quat {
    let delta = (rest_rot.normalize().inverse() * rot.normalize()).normalize();
    let (rx, ry, rz) = delta.to_euler(EulerRot::XYZ);
    let cx = rx.to_degrees().clamp(limit.min_deg.x, limit.max_deg.x).to_radians();
    let cy = ry.to_degrees().clamp(limit.min_deg.y, limit.max_deg.y).to_radians();
    let cz = rz.to_degrees().clamp(limit.min_deg.z, limit.max_deg.z).to_radians();
    (rest_rot.normalize() * Quat::from_euler(EulerRot::XYZ, cx, cy, cz)).normalize()
}

/// Finds `(root_b, mid_b, end_b)` skipping twist helpers if present.
pub fn auto_detect_two_bone_chain(
    skeleton: &Skeleton,
    end_bone: usize,
) -> Option<(usize, usize, usize)> {
    let mid = find_non_twist_parent(skeleton, end_bone)?;
    let root = find_non_twist_parent(skeleton, mid)?;
    Some((root, mid, end_bone))
}

fn find_non_twist_parent(skeleton: &Skeleton, mut bone_idx: usize) -> Option<usize> {
    loop {
        let p = skeleton.bones.get(bone_idx)?.parent?;
        let name_l = skeleton.bones.get(p)?.name.to_ascii_lowercase();
        if !name_l.contains("twist") {
            return Some(p);
        }
        bone_idx = p;
    }
}

pub fn auto_detect_chain(skeleton: &Skeleton, end_bone: usize, max_links: usize) -> Vec<usize> {
    let mut rev = vec![end_bone];
    let mut cur = end_bone;
    while rev.len() <= max_links {
        let Some(p) = find_non_twist_parent(skeleton, cur) else {
            break;
        };
        rev.push(p);
        cur = p;
    }
    rev.reverse();
    rev
}

#[allow(clippy::too_many_arguments)]
pub fn solve_two_bone_ik(
    skeleton: &Skeleton,
    local_pose: &[Transform],
    root_b: usize,
    mid_b: usize,
    end_b: usize,
    target_world: Vec3,
    pole_world: Option<Vec3>,
    apply_limits: bool,
) -> Vec<Transform> {
    let mut pose = local_pose.to_vec();
    if root_b >= pose.len() || mid_b >= pose.len() || end_b >= pose.len() {
        return pose;
    }

    let world0 = skeleton.compute_world_matrices(&pose);
    let p0 = world0[root_b].transform_point3(Vec3::ZERO);
    let p1 = world0[mid_b].transform_point3(Vec3::ZERO);
    let p2 = world0[end_b].transform_point3(Vec3::ZERO);

    let l1 = (p1 - p0).length();
    let l2 = (p2 - p1).length();
    if l1 < 1e-4 || l2 < 1e-4 {
        return pose;
    }

    let min_d = (l1 - l2).abs() + 1e-4;
    let max_d = (l1 + l2 - 1e-4).max(min_d);
    let to_target = target_world - p0;
    let raw_d = to_target.length();
    let dir_t = if raw_d > 1e-5 {
        to_target / raw_d
    } else {
        (p2 - p0).normalize_or(Vec3::Y)
    };
    let d = raw_d.clamp(min_d, max_d);

    let pole_hint = match pole_world {
        Some(pw) => pw - p0,
        None => {
            let cur_mid = p1 - p0;
            let ortho = cur_mid - dir_t * cur_mid.dot(dir_t);
            if ortho.length_squared() > 1e-6 {
                ortho
            } else {
                // Fallback bend direction perpendicular to dir_t
                let helper = if dir_t.z.abs() < 0.9 { Vec3::Z } else { Vec3::X };
                dir_t.cross(helper)
            }
        }
    };

    let mut perp = pole_hint - dir_t * pole_hint.dot(dir_t);
    if perp.length_squared() < 1e-8 {
        let helper = if dir_t.y.abs() < 0.9 { Vec3::Y } else { Vec3::X };
        perp = dir_t.cross(helper);
    }
    perp = perp.normalize_or(Vec3::Z);

    let cos_a = ((l1 * l1 + d * d - l2 * l2) / (2.0 * l1 * d)).clamp(-1.0, 1.0);
    let sin_a = (1.0 - cos_a * cos_a).max(0.0).sqrt();
    let p1_goal = p0 + (dir_t * cos_a + perp * sin_a) * l1;
    let p2_goal = p0 + dir_t * d;

    // 1. Rotate root_b
    let cur_u = (p1 - p0).normalize_or(Vec3::Y);
    let goal_u = (p1_goal - p0).normalize_or(Vec3::Y);
    let dq_root = Quat::from_rotation_arc(cur_u, goal_u);
    let root_parent_rot = parent_world_rot(skeleton, &world0, root_b);
    let mut new_root_rot =
        (root_parent_rot.inverse() * dq_root * root_parent_rot * pose[root_b].rotation).normalize();
    if apply_limits {
        if let Some(lim) = infer_joint_limit(&skeleton.bones[root_b].name) {
            new_root_rot = clamp_local_rotation(new_root_rot, skeleton.bones[root_b].rest_local.rotation, &lim);
        }
    }
    pose[root_b].rotation = new_root_rot;

    // 2. Recompute world and rotate mid_b
    let world1 = skeleton.compute_world_matrices(&pose);
    let p1_after = world1[mid_b].transform_point3(Vec3::ZERO);
    let p2_after = world1[end_b].transform_point3(Vec3::ZERO);
    let cur_v = (p2_after - p1_after).normalize_or(Vec3::Y);
    let goal_v = (p2_goal - p1_after).normalize_or(Vec3::Y);
    let dq_mid = Quat::from_rotation_arc(cur_v, goal_v);
    let mid_parent_rot = parent_world_rot(skeleton, &world1, mid_b);
    let mut new_mid_rot =
        (mid_parent_rot.inverse() * dq_mid * mid_parent_rot * pose[mid_b].rotation).normalize();
    if apply_limits {
        if let Some(lim) = infer_joint_limit(&skeleton.bones[mid_b].name) {
            new_mid_rot = clamp_local_rotation(new_mid_rot, skeleton.bones[mid_b].rest_local.rotation, &lim);
        }
    }
    pose[mid_b].rotation = new_mid_rot;
    pose
}

pub fn solve_fabrik(
    skeleton: &Skeleton,
    local_pose: &[Transform],
    chain: &[usize],
    target_world: Vec3,
    iterations: usize,
    tol: f32,
    apply_limits: bool,
) -> Vec<Transform> {
    let mut pose = local_pose.to_vec();
    if chain.len() < 2 || chain.iter().any(|&b| b >= pose.len()) {
        return pose;
    }

    let world0 = skeleton.compute_world_matrices(&pose);
    let mut pts: Vec<Vec3> = chain
        .iter()
        .map(|&b| world0[b].transform_point3(Vec3::ZERO))
        .collect();
    let origin = pts[0];

    let mut lens = Vec::with_capacity(chain.len() - 1);
    let mut total_len = 0.0_f32;
    for i in 0..(chain.len() - 1) {
        let len = (pts[i + 1] - pts[i]).length().max(1e-4);
        lens.push(len);
        total_len += len;
    }

    if (target_world - origin).length() >= total_len {
        let dir = (target_world - origin).normalize_or(Vec3::Y);
        for i in 0..(chain.len() - 1) {
            pts[i + 1] = pts[i] + dir * lens[i];
        }
    } else {
        // Nudge slightly if collinear with target on opposite side
        let end_dir = (pts[pts.len() - 1] - origin).normalize_or(Vec3::Y);
        let tgt_dir = (target_world - origin).normalize_or(Vec3::Y);
        if end_dir.dot(tgt_dir) < -0.999 {
            let helper = if tgt_dir.z.abs() < 0.9 { Vec3::Z } else { Vec3::X };
            let perp = tgt_dir.cross(helper).normalize();
            for i in 1..(pts.len() - 1) {
                pts[i] += perp * 1e-3;
            }
        }

        for _ in 0..iterations.max(1) {
            if (*pts.last().unwrap() - target_world).length() <= tol {
                break;
            }
            // Backward
            *pts.last_mut().unwrap() = target_world;
            for i in (0..(pts.len() - 1)).rev() {
                let d = (pts[i] - pts[i + 1]).normalize_or(Vec3::Y);
                pts[i] = pts[i + 1] + d * lens[i];
            }
            // Forward
            pts[0] = origin;
            for i in 0..(pts.len() - 1) {
                let d = (pts[i + 1] - pts[i]).normalize_or(Vec3::Y);
                pts[i + 1] = pts[i] + d * lens[i];
            }
        }
    }

    // Reconstruct local rotations top-down
    for i in 0..(chain.len() - 1) {
        let cur_b = chain[i];
        let next_b = chain[i + 1];
        let world_now = skeleton.compute_world_matrices(&pose);
        let cur_p = world_now[cur_b].transform_point3(Vec3::ZERO);
        let next_p = world_now[next_b].transform_point3(Vec3::ZERO);
        let cur_dir = (next_p - cur_p).normalize_or(Vec3::Y);
        let goal_dir = (pts[i + 1] - cur_p).normalize_or(Vec3::Y);
        let dq = Quat::from_rotation_arc(cur_dir, goal_dir);
        let p_rot = parent_world_rot(skeleton, &world_now, cur_b);
        let mut new_rot = (p_rot.inverse() * dq * p_rot * pose[cur_b].rotation).normalize();
        if apply_limits {
            if let Some(lim) = infer_joint_limit(&skeleton.bones[cur_b].name) {
                new_rot = clamp_local_rotation(new_rot, skeleton.bones[cur_b].rest_local.rotation, &lim);
            }
        }
        pose[cur_b].rotation = new_rot;
    }

    pose
}

fn parent_world_rot(skeleton: &Skeleton, world_mats: &[Mat4], bone_idx: usize) -> Quat {
    let Some(parent_idx) = skeleton.bones.get(bone_idx).and_then(|b| b.parent) else {
        return Quat::IDENTITY;
    };
    let m = world_mats.get(parent_idx).copied().unwrap_or(Mat4::IDENTITY);
    let c0 = m.x_axis.truncate().normalize_or(Vec3::X);
    let c1 = m.y_axis.truncate().normalize_or(Vec3::Y);
    let c2 = m.z_axis.truncate().normalize_or(Vec3::Z);
    Quat::from_mat3(&Mat3::from_cols(c0, c1, c2)).normalize()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skeleton::Bone;

    fn arm_skeleton() -> Skeleton {
        let b0 = Transform::new(Vec3::new(0.0, 1.5, 0.0), Quat::IDENTITY, Vec3::ONE);
        let b1 = Transform::new(Vec3::new(0.3, 0.0, 0.0), Quat::IDENTITY, Vec3::ONE);
        let b2 = Transform::new(Vec3::new(0.3, 0.0, 0.0), Quat::IDENTITY, Vec3::ONE);
        Skeleton {
            bones: vec![
                Bone {
                    name: "upperarm_l".into(),
                    parent: None,
                    rest_local: b0,
                    inverse_bind: Mat4::IDENTITY,
                },
                Bone {
                    name: "lowerarm_l".into(),
                    parent: Some(0),
                    rest_local: b1,
                    inverse_bind: Mat4::IDENTITY,
                },
                Bone {
                    name: "hand_l".into(),
                    parent: Some(1),
                    rest_local: b2,
                    inverse_bind: Mat4::IDENTITY,
                },
            ],
        }
    }

    #[test]
    fn two_bone_ik_reaches_target_and_preserves_length() {
        let skel = arm_skeleton();
        let rest = skel.rest_pose();
        let target = Vec3::new(0.35, 1.80, 0.15);
        let solved = solve_two_bone_ik(&skel, &rest, 0, 1, 2, target, Some(Vec3::new(0.1, 1.6, -0.5)), false);
        let world = skel.compute_world_matrices(&solved);
        let p0 = world[0].transform_point3(Vec3::ZERO);
        let p1 = world[1].transform_point3(Vec3::ZERO);
        let p2 = world[2].transform_point3(Vec3::ZERO);
        assert!(((p1 - p0).length() - 0.3).abs() < 1e-4);
        assert!(((p2 - p1).length() - 0.3).abs() < 1e-4);
        assert!((p2 - target).length() < 1e-3, "end pos {p2:?} vs {target:?}");

        // Out-of-reach target clamps cleanly to max reach (0.6m)
        let far = Vec3::new(2.0, 1.5, 0.0);
        let solved_far = solve_two_bone_ik(&skel, &rest, 0, 1, 2, far, None, false);
        let w_far = skel.compute_world_matrices(&solved_far);
        let p0f = w_far[0].transform_point3(Vec3::ZERO);
        let p1f = w_far[1].transform_point3(Vec3::ZERO);
        let p2f = w_far[2].transform_point3(Vec3::ZERO);
        assert!(((p1f - p0f).length() - 0.3).abs() < 1e-4);
        assert!(((p2f - p1f).length() - 0.3).abs() < 1e-4);
        assert!(((p2f - p0f).length() - 0.6).abs() < 1e-3);
    }

    #[test]
    fn fabrik_reaches_target_and_handles_collinear_singularity() {
        let skel = arm_skeleton();
        let rest = skel.rest_pose();
        let target = Vec3::new(-0.2, 1.5, 0.0); // collinear opposite side
        let solved = solve_fabrik(&skel, &rest, &[0, 1, 2], target, 20, 1e-4, false);
        let world = skel.compute_world_matrices(&solved);
        let p0 = world[0].transform_point3(Vec3::ZERO);
        let p1 = world[1].transform_point3(Vec3::ZERO);
        let p2 = world[2].transform_point3(Vec3::ZERO);
        assert!(((p1 - p0).length() - 0.3).abs() < 1e-4);
        assert!(((p2 - p1).length() - 0.3).abs() < 1e-4);
        assert!((p2 - target).length() < 2e-3, "fabrik end {p2:?} vs {target:?}");
    }
}
