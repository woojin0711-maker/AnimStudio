use std::collections::BTreeMap;
use std::path::Path;

use glam::{Mat3, Mat4, Quat, Vec2, Vec3};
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
    let rest_world = skeleton.compute_world_matrices(&skeleton.rest_pose());
    // Each foot bone's ground point, and how far it is above its place in the rest pose.
    let mut feet: Vec<(Vec3, f32)> = Vec::new();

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

        // Unreal's `ik_foot_*` helpers stay behind when a clip does not move them.
        let is_foot = n.contains("foot") || n.contains("ball") || n.contains("toe") || n.contains("ankle");
        if is_foot && !n.starts_with("ik_") {
            feet.push((Vec3::new(pos.x, 0.0, pos.z), pos.y - rest_world[i].w_axis.y));
        }
    }
    // Only what is down carries weight: as low as the lowest foot bone, give or take 5 cm.
    let lowest = feet.iter().map(|f| f.1).fold(f32::INFINITY, f32::min);
    let support_points: Vec<Vec3> = feet.iter().filter(|f| f.1 <= lowest + 0.05).map(|f| f.0).collect();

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
    lock_rotation: bool,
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
    let lock_rot = start_world[end_bone].to_scale_rotation_translation().1;

    let fps = stack.fps().max(1.0) as f64;
    let span = (t1 - t0).max(0.0);
    let steps = ((span * fps).round() as usize).max(1);
    let blend = blend_time.max(0.0);
    let mut keyed = 0;

    let times: Vec<f64> = (0..=steps).map(|i| t0 + span * (i as f64 / steps as f64)).collect();
    // Sample everything before writing: each written key changes how the next frame interpolates.
    let source: Vec<Vec<Transform>> = times.iter().map(|&t| stack.evaluate(skeleton, t)).collect();
    for (&t, cur_pose) in times.iter().zip(&source) {
        let w = if blend > 1e-5 && span > 2e-5 {
            let w_in = ((t - t0) / blend).clamp(0.0, 1.0);
            let w_out = ((t1 - t) / blend).clamp(0.0, 1.0);
            w_in.min(w_out) as f32
        } else {
            1.0
        };

        let mut solved = solve_two_bone_ik(
            skeleton,
            cur_pose,
            root_b,
            mid_b,
            end_bone,
            target_world,
            None,
            apply_limits,
        );
        if lock_rotation {
            set_world_rotation(skeleton, &mut solved, end_bone, lock_rot);
        }

        let keyed_bones: &[usize] = if lock_rotation { &[root_b, mid_b, end_bone] } else { &[root_b, mid_b] };
        for &b in keyed_bones {
            let desired = blend_transform(cur_pose[b], solved[b], w);
            stack.set_bone_pose_at(skeleton, t, b, desired, 1e-3);
        }
        keyed += 1;
    }

    Ok(keyed)
}

/// Turns `bone` in `pose` so its world rotation becomes `world_rot`.
pub fn set_world_rotation(skeleton: &Skeleton, pose: &mut [Transform], bone: usize, world_rot: Quat) {
    let parent_rot = skeleton.bones[bone]
        .parent
        .map(|p| skeleton.compute_world_matrices(pose)[p].to_scale_rotation_translation().1)
        .unwrap_or(Quat::IDENTITY);
    pose[bone].rotation = (parent_rot.inverse() * world_rot).normalize();
}

fn is_toe_or_ball_name(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    !n.contains("eye") && (n.contains("toe") || n.contains("ball"))
}

fn is_foot_or_ankle_name(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    (n.contains("foot") || n.contains("ankle")) && !is_toe_or_ball_name(name)
}

fn is_leg_segment_name(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    n.contains("calf")
        || n.contains("shin")
        || n.contains("knee")
        || n.contains("thigh")
        || n.contains("upperleg")
        || n.contains("upleg")
        || n.contains("lowerleg")
        || n.contains("lowleg")
}

fn bone_depth_from(skeleton: &Skeleton, mut idx: usize, ancestor: usize) -> Option<usize> {
    let mut depth = 0;
    let max_hops = skeleton.bones.len();
    loop {
        if idx == ancestor {
            return Some(depth);
        }
        depth += 1;
        if depth > max_hops {
            return None;
        }
        idx = skeleton.bones.get(idx)?.parent?;
    }
}

fn resolve_leg_foot_chain(skeleton: &Skeleton, bone_index: usize) -> Option<(usize, usize, usize)> {
    let bone = skeleton.bones.get(bone_index)?;
    let foot_b = if is_foot_or_ankle_name(&bone.name) {
        Some(bone_index)
    } else if is_toe_or_ball_name(&bone.name) {
        let mut cur = bone.parent;
        let mut hops = 0;
        let mut found = None;
        while let Some(p) = cur {
            if hops > skeleton.bones.len() {
                break;
            }
            if let Some(pb) = skeleton.bones.get(p) {
                if is_foot_or_ankle_name(&pb.name) {
                    found = Some(p);
                    break;
                }
                cur = pb.parent;
            } else {
                break;
            }
            hops += 1;
        }
        found
    } else if is_leg_segment_name(&bone.name) {
        let mut best: Option<(usize, usize)> = None;
        for d in 0..skeleton.bones.len() {
            if d == bone_index || !is_foot_or_ankle_name(&skeleton.bones[d].name) {
                continue;
            }
            if let Some(depth) = bone_depth_from(skeleton, d, bone_index) {
                if best.map_or(true, |(_, bd)| depth < bd) {
                    best = Some((d, depth));
                }
            }
        }
        best.map(|(d, _)| d)
    } else {
        None
    }?;

    auto_detect_two_bone_chain(skeleton, foot_b)
}

fn find_all_foot_chains(skeleton: &Skeleton) -> Vec<(usize, usize, usize)> {
    let mut chains = Vec::new();
    for i in 0..skeleton.bones.len() {
        if !is_foot_or_ankle_name(&skeleton.bones[i].name) {
            continue;
        }
        // Skip nested foot helper bones if an ancestor is already a foot/ankle.
        let mut cur = skeleton.bones[i].parent;
        let mut has_foot_ancestor = false;
        let mut hops = 0;
        while let Some(p) = cur {
            if hops > skeleton.bones.len() {
                break;
            }
            if let Some(pb) = skeleton.bones.get(p) {
                if is_foot_or_ankle_name(&pb.name) {
                    has_foot_ancestor = true;
                    break;
                }
                cur = pb.parent;
            } else {
                break;
            }
            hops += 1;
        }
        if has_foot_ancestor {
            continue;
        }
        if let Some(chain) = auto_detect_two_bone_chain(skeleton, i) {
            if !chains.iter().any(|&(_, _, fb)| fb == chain.2) {
                chains.push(chain);
            }
        }
    }
    chains
}

fn translate_bone_world(
    skeleton: &Skeleton,
    pose: &mut [Transform],
    world: &[Mat4],
    bone_idx: usize,
    delta_world: Vec3,
) {
    if bone_idx >= pose.len() || delta_world.length_squared() <= 1e-12 {
        return;
    }
    let parent_w = skeleton.bones[bone_idx]
        .parent
        .filter(|&pi| pi < world.len())
        .map(|pi| world[pi])
        .unwrap_or(Mat4::IDENTITY);
    let inv_pw = if parent_w.determinant().abs() > 1e-8 {
        parent_w.inverse()
    } else {
        Mat4::IDENTITY
    };
    let delta_local = inv_pw.transform_vector3(delta_world);
    if delta_local.is_finite() {
        pose[bone_idx].translation += delta_local;
    }
}

fn subtree_min_y(subtree: &[usize], world: &[Mat4], bone_hulls: Option<&[Vec<Vec3>]>) -> Option<f32> {
    let mut min_y = f32::INFINITY;
    for &b in subtree {
        if let Some(&wm) = world.get(b) {
            let lp = bone_lowest_world_point(b, wm, bone_hulls);
            if lp.y.is_finite() {
                min_y = min_y.min(lp.y);
            }
        }
    }
    min_y.is_finite().then_some(min_y)
}

fn compute_knee_pole_world(
    skeleton: &Skeleton,
    cur_world: &[Mat4],
    rest_world: &[Mat4],
    thigh_b: usize,
    calf_b: usize,
    foot_b: usize,
    foot_subtree: &[usize],
) -> Vec3 {
    let p0 = cur_world[thigh_b].transform_point3(Vec3::ZERO);
    let p1 = cur_world[calf_b].transform_point3(Vec3::ZERO);
    let p2 = cur_world[foot_b].transform_point3(Vec3::ZERO);
    let leg_len = ((p1 - p0).length() + (p2 - p1).length()).max(0.5);

    // 1. Current knee bend if clearly non-collinear
    let cur_leg_dir = (p2 - p0).normalize_or(Vec3::NEG_Y);
    let cur_v = p1 - p0;
    let cur_ortho = cur_v - cur_leg_dir * cur_v.dot(cur_leg_dir);
    if cur_ortho.length() > leg_len * 0.02 {
        return p0 + cur_ortho.normalize() * leg_len;
    }

    // Rotation delta of thigh's parent (pelvis) from rest to current pose
    let parent_delta = skeleton.bones[thigh_b]
        .parent
        .filter(|&p| p < cur_world.len() && p < rest_world.len())
        .map(|p| mat4_orthonormal_rot(cur_world[p]) * mat4_orthonormal_rot(rest_world[p]).transpose())
        .unwrap_or(Mat3::IDENTITY);

    // 2. Rest-pose knee bend rotated into current body frame
    let r0 = rest_world[thigh_b].transform_point3(Vec3::ZERO);
    let r1 = rest_world[calf_b].transform_point3(Vec3::ZERO);
    let r2 = rest_world[foot_b].transform_point3(Vec3::ZERO);
    let r_leg_dir = (r2 - r0).normalize_or(Vec3::NEG_Y);
    let r_v = r1 - r0;
    let r_ortho = r_v - r_leg_dir * r_v.dot(r_leg_dir);
    if r_ortho.length() > leg_len * 0.01 {
        let dir = (parent_delta * r_ortho.normalize()).normalize_or(Vec3::Z);
        return p0 + dir * leg_len;
    }

    // 3. Rest-pose foot -> toe horizontal forward direction rotated into current body frame
    let toe_b = foot_subtree
        .iter()
        .copied()
        .find(|&b| b != foot_b && is_toe_or_ball_name(&skeleton.bones[b].name))
        .or_else(|| foot_subtree.iter().copied().find(|&b| b != foot_b));
    if let Some(tb) = toe_b {
        if tb < rest_world.len() {
            let rest_fwd = rest_world[tb].transform_point3(Vec3::ZERO)
                - rest_world[foot_b].transform_point3(Vec3::ZERO);
            let fwd_horiz = Vec3::new(rest_fwd.x, 0.0, rest_fwd.z);
            if fwd_horiz.length() > 1e-4 {
                let dir = (parent_delta * fwd_horiz.normalize()).normalize_or(Vec3::Z);
                return p0 + dir * leg_len;
            }
        }
    }

    // 4. Fallback: character forward (+Z in rest space) rotated by pelvis
    let dir = (parent_delta * Vec3::Z).normalize_or(Vec3::Z);
    p0 + dir * leg_len
}

fn level_foot_sole_and_reset_toes(
    skeleton: &Skeleton,
    pose: &mut [Transform],
    rest_world: &[Mat4],
    foot_b: usize,
    foot_subtree: &[usize],
) {
    let world_ik = skeleton.compute_world_matrices(pose);
    if foot_b >= world_ik.len() || foot_b >= rest_world.len() || foot_b >= pose.len() {
        return;
    }

    let r_rest_foot = mat4_orthonormal_rot(rest_world[foot_b]);
    let local_sole_up = r_rest_foot.transpose() * Vec3::Y;

    let r_cur_foot = mat4_orthonormal_rot(world_ik[foot_b]);
    let cur_sole_up_world = (r_cur_foot * local_sole_up).normalize_or(Vec3::Y);
    let dq_level = Quat::from_rotation_arc(cur_sole_up_world, Vec3::Y);

    let q_cur_foot = Quat::from_mat3(&r_cur_foot).normalize();
    let q_target_world = (dq_level * q_cur_foot).normalize();
    let q_parent_world = skeleton.bones[foot_b]
        .parent
        .filter(|&p| p < world_ik.len())
        .map(|p| Quat::from_mat3(&mat4_orthonormal_rot(world_ik[p])).normalize())
        .unwrap_or(Quat::IDENTITY);
    pose[foot_b].rotation = (q_parent_world.inverse() * q_target_world).normalize();

    for &b in foot_subtree {
        if b != foot_b && b < pose.len() {
            pose[b].rotation = skeleton.bones[b].rest_local.rotation;
        }
    }
}

fn snap_non_leg_bone_to_floor(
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
        translate_bone_world(skeleton, &mut out, &world, bone_index, Vec3::Y * (floor_y - pos.y));
        out
    }
}

struct FootPlantTarget {
    thigh_b: usize,
    calf_b: usize,
    foot_b: usize,
    foot_subtree: Vec<usize>,
    ankle_target: Vec3,
    max_reach: f32,
    hip_pos: Vec3,
    dxz: f32,
    needed_drop: f32,
}

fn plant_leg_chains_to_floor(
    skeleton: &Skeleton,
    local_pose: &[Transform],
    bone_hulls: Option<&[Vec<Vec3>]>,
    chains: &[(usize, usize, usize)],
    floor_y: f32,
    apply_limits: bool,
    allow_pelvis_drop: bool,
) -> Vec<Transform> {
    let mut out = local_pose.to_vec();
    let n = skeleton.bones.len().min(out.len());
    if n == 0 || chains.is_empty() {
        return out;
    }

    let rest_pose = skeleton.rest_pose();
    let rest_world = skeleton.compute_world_matrices(&rest_pose);
    let cur_world = skeleton.compute_world_matrices(&out);

    let mut targets: Vec<FootPlantTarget> = Vec::with_capacity(chains.len());
    for &(thigh_b, calf_b, foot_b) in chains {
        if thigh_b >= n || calf_b >= n || foot_b >= n {
            continue;
        }
        let foot_subtree = collect_subtree_bones(skeleton, foot_b);
        let rest_ankle_y = rest_world[foot_b].transform_point3(Vec3::ZERO).y;
        let rest_sole_min_y = subtree_min_y(&foot_subtree, &rest_world, bone_hulls).unwrap_or(rest_ankle_y);
        let sole_clearance = (rest_ankle_y - rest_sole_min_y).clamp(0.0, 0.35);

        let cur_ankle = cur_world[foot_b].transform_point3(Vec3::ZERO);
        let ankle_target = Vec3::new(cur_ankle.x, floor_y + sole_clearance, cur_ankle.z);

        let hip_pos = cur_world[thigh_b].transform_point3(Vec3::ZERO);
        let knee_pos = cur_world[calf_b].transform_point3(Vec3::ZERO);
        let l1 = (knee_pos - hip_pos).length();
        let l2 = (cur_ankle - knee_pos).length();
        let max_reach = (l1 + l2) * 0.992;
        let dxz = Vec2::new(ankle_target.x - hip_pos.x, ankle_target.z - hip_pos.z).length();
        let max_hip_y = if dxz < max_reach {
            ankle_target.y + (max_reach * max_reach - dxz * dxz).sqrt()
        } else {
            ankle_target.y
        };
        let needed_drop = (hip_pos.y - max_hip_y).max(0.0);

        targets.push(FootPlantTarget {
            thigh_b,
            calf_b,
            foot_b,
            foot_subtree,
            ankle_target,
            max_reach,
            hip_pos,
            dxz,
            needed_drop,
        });
    }

    if targets.is_empty() {
        return out;
    }

    let pelvis_idx = find_pelvis_or_root_bone(skeleton).filter(|&p| p < n);

    if allow_pelvis_drop {
        if let Some(pelvis) = pelvis_idx {
            let max_drop = targets
                .iter()
                .map(|t| t.needed_drop)
                .fold(0.0_f32, f32::max);
            let mut shift_world = Vec3::NEG_Y * max_drop;

            if targets.len() == 1 {
                let t = &targets[0];
                if t.dxz >= t.max_reach && t.max_reach > 1e-4 {
                    let new_hip_y = t.hip_pos.y - max_drop;
                    let dy = new_hip_y - t.ankle_target.y;
                    let allowed_dxz = (t.max_reach * t.max_reach - dy * dy).max(0.0).sqrt();
                    let horiz = Vec3::new(
                        t.ankle_target.x - t.hip_pos.x,
                        0.0,
                        t.ankle_target.z - t.hip_pos.z,
                    );
                    let need_horiz = (t.dxz - allowed_dxz).max(0.0);
                    if need_horiz > 1e-5 {
                        shift_world += horiz.normalize_or_zero() * need_horiz;
                    }
                }
            }

            if shift_world.length_squared() > 1e-10 {
                translate_bone_world(skeleton, &mut out, &cur_world, pelvis, shift_world);
            }
        }
    }

    // Pass 1: 2-bone leg IK + sole leveling + toe flatten
    for t in &targets {
        let world_now = skeleton.compute_world_matrices(&out);
        let pole_world = compute_knee_pole_world(
            skeleton,
            &world_now,
            &rest_world,
            t.thigh_b,
            t.calf_b,
            t.foot_b,
            &t.foot_subtree,
        );
        out = solve_two_bone_ik(
            skeleton,
            &out,
            t.thigh_b,
            t.calf_b,
            t.foot_b,
            t.ankle_target,
            Some(pole_world),
            apply_limits,
        );
        level_foot_sole_and_reset_toes(skeleton, &mut out, &rest_world, t.foot_b, &t.foot_subtree);
    }

    // Pass 2: Exact sole contact refinement pass (< 1mm target)
    let world_after_p1 = skeleton.compute_world_matrices(&out);
    let mut needs_refine = vec![false; targets.len()];
    let mut extra_drop = 0.0_f32;
    let mut any_refine = false;

    for (idx, t) in targets.iter_mut().enumerate() {
        if let Some(actual_min_y) = subtree_min_y(&t.foot_subtree, &world_after_p1, bone_hulls) {
            let err_y = floor_y - actual_min_y;
            if err_y.abs() > 2e-4 && err_y.abs() < 0.25 {
                t.ankle_target.y += err_y;
                needs_refine[idx] = true;
                any_refine = true;
                if allow_pelvis_drop {
                    let hip_now = world_after_p1[t.thigh_b].transform_point3(Vec3::ZERO);
                    let dxz = Vec2::new(t.ankle_target.x - hip_now.x, t.ankle_target.z - hip_now.z).length();
                    let max_hip_y = if dxz < t.max_reach {
                        t.ankle_target.y + (t.max_reach * t.max_reach - dxz * dxz).sqrt()
                    } else {
                        t.ankle_target.y
                    };
                    extra_drop = extra_drop.max((hip_now.y - max_hip_y).max(0.0));
                }
            }
        }
    }

    if any_refine {
        if allow_pelvis_drop && extra_drop > 1e-5 {
            if let Some(pelvis) = pelvis_idx {
                translate_bone_world(
                    skeleton,
                    &mut out,
                    &world_after_p1,
                    pelvis,
                    Vec3::NEG_Y * extra_drop,
                );
            }
        }
        let pelvis_moved = allow_pelvis_drop && extra_drop > 1e-5;
        for (idx, t) in targets.iter().enumerate() {
            if !needs_refine[idx] && !pelvis_moved {
                continue;
            }
            let world_now = skeleton.compute_world_matrices(&out);
            let pole_world = compute_knee_pole_world(
                skeleton,
                &world_now,
                &rest_world,
                t.thigh_b,
                t.calf_b,
                t.foot_b,
                &t.foot_subtree,
            );
            out = solve_two_bone_ik(
                skeleton,
                &out,
                t.thigh_b,
                t.calf_b,
                t.foot_b,
                t.ankle_target,
                Some(pole_world),
                apply_limits,
            );
            level_foot_sole_and_reset_toes(skeleton, &mut out, &rest_world, t.foot_b, &t.foot_subtree);
        }
    }

    out
}

pub fn plant_foot_to_floor(
    skeleton: &Skeleton,
    local_pose: &[Transform],
    bone_hulls: Option<&[Vec<Vec3>]>,
    bone_index: usize,
    floor_y: f32,
    apply_limits: bool,
    allow_pelvis_drop: bool,
) -> Vec<Transform> {
    if let Some(chain) = resolve_leg_foot_chain(skeleton, bone_index) {
        plant_leg_chains_to_floor(
            skeleton,
            local_pose,
            bone_hulls,
            &[chain],
            floor_y,
            apply_limits,
            allow_pelvis_drop,
        )
    } else if is_root_or_pelvis_bone(skeleton, bone_index) {
        plant_feet_to_floor(
            skeleton,
            local_pose,
            bone_hulls,
            &[bone_index],
            floor_y,
            apply_limits,
            allow_pelvis_drop,
        )
    } else {
        snap_non_leg_bone_to_floor(skeleton, local_pose, bone_index, floor_y, apply_limits)
    }
}

pub fn plant_feet_to_floor(
    skeleton: &Skeleton,
    local_pose: &[Transform],
    bone_hulls: Option<&[Vec<Vec3>]>,
    selected_bones: &[usize],
    floor_y: f32,
    apply_limits: bool,
    allow_pelvis_drop: bool,
) -> Vec<Transform> {
    let mut chains: Vec<(usize, usize, usize)> = Vec::new();
    for &b in selected_bones {
        if let Some(chain) = resolve_leg_foot_chain(skeleton, b) {
            if !chains.iter().any(|&(_, _, fb)| fb == chain.2) {
                chains.push(chain);
            }
        }
    }

    if chains.is_empty() {
        chains = find_all_foot_chains(skeleton);
    }

    if !chains.is_empty() {
        return plant_leg_chains_to_floor(
            skeleton,
            local_pose,
            bone_hulls,
            &chains,
            floor_y,
            apply_limits,
            allow_pelvis_drop,
        );
    }

    if selected_bones.is_empty()
        || selected_bones
            .iter()
            .any(|&b| is_root_or_pelvis_bone(skeleton, b))
    {
        return drop_body_to_floor(skeleton, local_pose, bone_hulls, floor_y);
    }

    let mut out = local_pose.to_vec();
    for b in filter_leaf_selected_bones(skeleton, selected_bones) {
        out = snap_non_leg_bone_to_floor(skeleton, &out, b, floor_y, apply_limits);
    }
    out
}

pub fn drop_body_to_floor(
    skeleton: &Skeleton,
    local_pose: &[Transform],
    bone_hulls: Option<&[Vec<Vec3>]>,
    floor_y: f32,
) -> Vec<Transform> {
    let mut out = local_pose.to_vec();
    let n = skeleton.bones.len().min(out.len());
    if n == 0 {
        return out;
    }
    let Some(hip) = find_pelvis_or_root_bone(skeleton).filter(|&h| h < n) else {
        return out;
    };

    let world = skeleton.compute_world_matrices(&out);
    let mut global_min_y = f32::INFINITY;
    for i in 0..n {
        if !is_in_subtree(skeleton, i, hip) {
            continue;
        }
        let lp = bone_lowest_world_point(i, world[i], bone_hulls);
        if lp.y.is_finite() {
            global_min_y = global_min_y.min(lp.y);
        }
    }
    if !global_min_y.is_finite() {
        return out;
    }

    let delta_y = floor_y - global_min_y;
    if delta_y.abs() > 1e-6 {
        translate_bone_world(skeleton, &mut out, &world, hip, Vec3::Y * delta_y);
    }
    out
}

pub fn snap_bone_to_floor(
    skeleton: &Skeleton,
    local_pose: &[Transform],
    bone_index: usize,
    floor_y: f32,
    apply_limits: bool,
) -> Vec<Transform> {
    if resolve_leg_foot_chain(skeleton, bone_index).is_some() {
        plant_foot_to_floor(skeleton, local_pose, None, bone_index, floor_y, apply_limits, true)
    } else {
        snap_non_leg_bone_to_floor(skeleton, local_pose, bone_index, floor_y, apply_limits)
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

    let children: Vec<usize> = (0..skeleton.bones.len())
        .filter(|&i| skeleton.bones[i].parent == Some(bone_index))
        .collect();
    let world = skeleton.compute_world_matrices(&out);
    let p_p = world[parent_idx].transform_point3(Vec3::ZERO);
    let p_b = world[bone_index].transform_point3(Vec3::ZERO);
    // The parent bone runs from its joint to this one (the forearm for a wrist), not from the grandparent.
    let gp_dir = skeleton.bones[parent_idx]
        .parent
        .map(|gp| p_b - world[gp].transform_point3(Vec3::ZERO))
        .unwrap_or(Vec3::Y);
    let parent_dir = (p_b - p_p).normalize_or(gp_dir.normalize_or(Vec3::Y));

    let cur_dir = if !children.is_empty() {
        // The mean of the children (all finger roots for a hand), not just the first one (the thumb).
        let p_c = children.iter().map(|&c| world[c].transform_point3(Vec3::ZERO)).sum::<Vec3>()
            / children.len() as f32;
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
    let full_name = &skeleton.bones.get(bone_index)?.name;
    let (ns_prefix, base_name) = split_bone_namespace(full_name);

    let try_candidate = |mirrored_base: String| -> Option<usize> {
        let with_ns = if ns_prefix.is_empty() {
            mirrored_base.clone()
        } else {
            format!("{ns_prefix}{mirrored_base}")
        };
        skeleton
            .find_bone_by_name(&with_ns)
            .or_else(|| skeleton.find_bone_by_name(&mirrored_base))
            .filter(|&idx| idx != bone_index)
    };

    // 1. Word tokens (safe anywhere in name)
    let word_pairs = [
        ("Left", "Right"),
        ("Right", "Left"),
        ("LEFT", "RIGHT"),
        ("RIGHT", "LEFT"),
        ("left", "right"),
        ("right", "left"),
    ];
    for (pat, rep) in word_pairs {
        if let Some(pos) = base_name.find(pat) {
            let cand = format!("{}{}{}", &base_name[..pos], rep, &base_name[pos + pat.len()..]);
            if let Some(idx) = try_candidate(cand) {
                return Some(idx);
            }
        }
    }

    // 2. Suffix tokens
    let suffix_pairs = [
        ("_L", "_R"),
        ("_R", "_L"),
        ("_l", "_r"),
        ("_r", "_l"),
        (".L", ".R"),
        (".R", ".L"),
        (".l", ".r"),
        (".r", ".l"),
        ("-L", "-R"),
        ("-R", "-L"),
        ("-l", "-r"),
        ("-r", "-l"),
        (" L", " R"),
        (" R", " L"),
    ];
    for (pat, rep) in suffix_pairs {
        if let Some(stem) = base_name.strip_suffix(pat) {
            if let Some(idx) = try_candidate(format!("{stem}{rep}")) {
                return Some(idx);
            }
        }
    }

    // 3. Prefix tokens
    let prefix_pairs = [
        ("L_", "R_"),
        ("R_", "L_"),
        ("l_", "r_"),
        ("r_", "l_"),
        ("L.", "R."),
        ("R.", "L."),
        ("l.", "r."),
        ("r.", "l."),
        ("L-", "R-"),
        ("R-", "L-"),
        ("l-", "r-"),
        ("r-", "l-"),
        ("L ", "R "),
        ("R ", "L "),
    ];
    for (pat, rep) in prefix_pairs {
        if let Some(rest) = base_name.strip_prefix(pat) {
            if let Some(idx) = try_candidate(format!("{rep}{rest}")) {
                return Some(idx);
            }
        }
    }

    // 4. Bounded infix tokens (never matches bare 'l'/'r' inside words like pelvis/lowerarm)
    let infix_pairs = [
        ("_L_", "_R_"),
        ("_R_", "_L_"),
        ("_l_", "_r_"),
        ("_r_", "_l_"),
        (".L.", ".R."),
        (".R.", ".L."),
        (".l.", ".r."),
        (".r.", ".l."),
        ("-L-", "-R-"),
        ("-R-", "-L-"),
        ("-l-", "-r-"),
        ("-r-", "-l-"),
        (" L ", " R "),
        (" R ", " L "),
        ("_L.", "_R."),
        ("_R.", "_L."),
        (".L_", ".R_"),
        (".R_", ".L_"),
    ];
    for (pat, rep) in infix_pairs {
        if let Some(pos) = base_name.find(pat) {
            let cand = format!("{}{}{}", &base_name[..pos], rep, &base_name[pos + pat.len()..]);
            if let Some(idx) = try_candidate(cand) {
                return Some(idx);
            }
        }
    }

    None
}

fn split_bone_namespace(name: &str) -> (&str, &str) {
    let sep_pos = name.rfind(':').into_iter().chain(name.rfind('|')).max();
    match sep_pos {
        Some(pos) => (&name[..=pos], &name[pos + 1..]),
        None => ("", name),
    }
}

fn mat4_orthonormal_rot(m: Mat4) -> Mat3 {
    let (_, q, _) = m.to_scale_rotation_translation();
    Mat3::from_quat(q.normalize())
}

fn detect_symmetry_normal(skeleton: &Skeleton, rest_world: &[Mat4]) -> Vec3 {
    let mut diff_sum = Vec3::ZERO;
    for i in 0..skeleton.bones.len().min(rest_world.len()) {
        if let Some(m) = find_mirror_bone(skeleton, i) {
            if m < rest_world.len() && m != i {
                let pi = rest_world[i].transform_point3(Vec3::ZERO);
                let pm = rest_world[m].transform_point3(Vec3::ZERO);
                diff_sum += (pi - pm).abs();
            }
        }
    }
    let max_c = diff_sum.x.max(diff_sum.y).max(diff_sum.z);
    if max_c < 1e-3 {
        return Vec3::X;
    }
    if diff_sum.x >= diff_sum.z && diff_sum.x >= diff_sum.y {
        Vec3::X
    } else if diff_sum.z >= diff_sum.y {
        Vec3::Z
    } else {
        Vec3::Y
    }
}

/// Rig-agnostic world-space pose mirror across the skeleton's symmetry plane.
/// Preserves bind bone rolls, parent offsets, and asymmetric right-side rest axes.
pub fn mirror_pose(skeleton: &Skeleton, local_pose: &[Transform]) -> Vec<Transform> {
    let n_bones = skeleton.bones.len().min(local_pose.len());
    if n_bones == 0 {
        return Vec::new();
    }

    let rest_pose = skeleton.rest_pose();
    let rest_world = skeleton.compute_world_matrices(&rest_pose);
    let cur_world = skeleton.compute_world_matrices(local_pose);
    let sym_normal = detect_symmetry_normal(skeleton, &rest_world);
    let m3 = Mat3::from_diagonal(Vec3::ONE - 2.0 * sym_normal);

    let mut out = local_pose.to_vec();
    let mut new_world: Vec<Mat4> = Vec::with_capacity(n_bones);

    for i in 0..n_bones {
        let src = find_mirror_bone(skeleton, i)
            .filter(|&m| m < n_bones)
            .unwrap_or(i);

        let r_rest_src = mat4_orthonormal_rot(rest_world[src]);
        let r_cur_src = mat4_orthonormal_rot(cur_world[src]);
        let r_rest_dst = mat4_orthonormal_rot(rest_world[i]);

        let delta_world_src = r_cur_src * r_rest_src.transpose();
        let delta_world_dst = m3 * delta_world_src * m3;
        let r_new_world_dst = delta_world_dst * r_rest_dst;

        let parent_new_w = skeleton.bones[i]
            .parent
            .filter(|&p| p < i)
            .map(|p| new_world[p])
            .unwrap_or(Mat4::IDENTITY);
        let r_parent_new = mat4_orthonormal_rot(parent_new_w);
        let r_new_local = Quat::from_mat3(&(r_parent_new.transpose() * r_new_world_dst)).normalize();

        let dt_local_src = local_pose[src].translation - skeleton.bones[src].rest_local.translation;
        let t_new_local = if dt_local_src.length_squared() <= 1e-12 {
            skeleton.bones[i].rest_local.translation
        } else {
            let src_parent_w = skeleton.bones[src]
                .parent
                .filter(|&p| p < cur_world.len())
                .map(|p| cur_world[p])
                .unwrap_or(Mat4::IDENTITY);
            let dt_world = m3 * src_parent_w.transform_vector3(dt_local_src);
            let inv_parent = if parent_new_w.determinant().abs() > 1e-8 {
                parent_new_w.inverse()
            } else {
                Mat4::IDENTITY
            };
            let mapped = inv_parent.transform_vector3(dt_world);
            if mapped.is_finite() {
                skeleton.bones[i].rest_local.translation + mapped
            } else {
                skeleton.bones[i].rest_local.translation
            }
        };

        let s_new_local = local_pose[src].scale;
        let tf = Transform::new(t_new_local, r_new_local, s_new_local);
        out[i] = tf;
        new_world.push(parent_new_w * tf.to_mat4());
    }
    out
}

/// Symmetric editing: carries the edit `before` -> `after` of the `dragged` bones over to the bones on
/// the other side. Only the change is mirrored, so a pose that already differs left to right keeps the
/// difference, and an even pose stays even. When both sides were edited, the side of `active` wins.
/// Bones without a partner and bones the edit moved elsewhere (a braced leg) are left as they are.
pub fn mirror_edit(
    skeleton: &Skeleton,
    before: &[Transform],
    after: &[Transform],
    dragged: &[usize],
    active: usize,
) -> Vec<Transform> {
    let mut out = after.to_vec();
    let n = skeleton.bones.len().min(before.len()).min(after.len());
    let partner = |b: usize| find_mirror_bone(skeleton, b).filter(|&m| m < n);
    let handles: Vec<usize> = dragged.iter().copied().filter(|&d| d < n && partner(d).is_some()).collect();
    if handles.is_empty() {
        return out;
    }
    let edited = |b: usize| {
        let (p, q) = (&before[b], &after[b]);
        !(p.translation.abs_diff_eq(q.translation, 1e-6)
            && p.rotation.abs_diff_eq(q.rotation, 1e-6)
            && p.scale.abs_diff_eq(q.scale, 1e-6))
            && handles.iter().any(|&d| is_in_subtree(skeleton, b, d) || is_in_subtree(skeleton, d, b))
    };

    let rest_world = skeleton.compute_world_matrices(&skeleton.rest_pose());
    let normal = detect_symmetry_normal(skeleton, &rest_world);
    let m3 = Mat3::from_diagonal(Vec3::ONE - 2.0 * normal);
    let side = |b: usize, m: usize| {
        (rest_world[b].transform_point3(Vec3::ZERO) - rest_world[m].transform_point3(Vec3::ZERO)).dot(normal) > 0.0
    };
    let active_side = partner(active).map(|m| side(active, m));
    let parent_rot = |b: usize| {
        skeleton.bones[b].parent.map_or(Mat3::IDENTITY, |p| mat4_orthonormal_rot(rest_world[p]))
    };

    for b in 0..n {
        let Some(m) = partner(b).filter(|_| edited(b)) else { continue };
        if edited(m) && active_side != Some(side(b, m)) {
            continue;
        }
        // Parent space of `b` -> rest world -> mirrored -> parent space of `m`.
        let map = parent_rot(m).transpose() * m3 * parent_rot(b);
        let turn = Mat3::from_quat((after[b].rotation * before[b].rotation.inverse()).normalize());
        let turn = Quat::from_mat3(&(map * turn * map.transpose()));
        out[m] = Transform::new(
            before[m].translation + map * (after[b].translation - before[b].translation),
            (turn * before[m].rotation).normalize(),
            before[m].scale * after[b].scale / before[b].scale.max(Vec3::splat(1e-6)),
        );
    }
    out
}

pub fn collect_subtree_bones(skeleton: &Skeleton, root: usize) -> Vec<usize> {
    (0..skeleton.bones.len())
        .filter(|&i| is_in_subtree(skeleton, i, root))
        .collect()
}

pub fn paste_copied_pose(
    skeleton: &Skeleton,
    current_pose: &[Transform],
    copied_pose: &[Transform],
    copied_bones: &[usize],
    mirrored: bool,
) -> Vec<Transform> {
    let mut out = current_pose.to_vec();
    let n = skeleton.bones.len().min(out.len()).min(copied_pose.len());
    if n == 0 || copied_bones.is_empty() {
        return out;
    }

    if !mirrored {
        for &bi in copied_bones {
            if bi < n {
                out[bi] = copied_pose[bi];
            }
        }
        return out;
    }

    if copied_bones.len() >= n {
        return mirror_pose(skeleton, copied_pose);
    }

    // For subtree mirror paste, place copied subtree onto neutral rest ancestors so
    // the mirrored limb orientation is body-relative rather than fighting torso yaw.
    let mut scratch = skeleton.rest_pose();
    for &bi in copied_bones {
        if bi < n {
            scratch[bi] = copied_pose[bi];
        }
    }
    let mir = mirror_pose(skeleton, &scratch);
    for &bi in copied_bones {
        if bi < n {
            let dst = find_mirror_bone(skeleton, bi).filter(|&d| d < n).unwrap_or(bi);
            out[dst] = mir[dst];
        }
    }
    out
}

pub fn find_pelvis_or_root_bone(skeleton: &Skeleton) -> Option<usize> {
    if let Some(idx) = skeleton.bones.iter().position(|b| {
        let n = b.name.to_ascii_lowercase();
        n.contains("pelvis") || n.contains("hips")
    }) {
        return Some(idx);
    }
    skeleton
        .bones
        .iter()
        .position(|b| b.parent.is_none())
        .or_else(|| (!skeleton.bones.is_empty()).then_some(0))
}

fn is_root_or_pelvis_bone(skeleton: &Skeleton, bi: usize) -> bool {
    let Some(bone) = skeleton.bones.get(bi) else {
        return false;
    };
    if bone.parent.is_none() {
        return true;
    }
    let n = bone.name.to_ascii_lowercase();
    n.contains("pelvis") || n.contains("hips") || n == "root" || n.contains("armature")
}

fn bone_lowest_world_point(bi: usize, wm: Mat4, bone_hulls: Option<&[Vec<Vec3>]>) -> Vec3 {
    if let Some(pts) = bone_hulls.and_then(|h| h.get(bi)).filter(|v| !v.is_empty()) {
        let mut best = wm.transform_point3(pts[0]);
        for &p in &pts[1..] {
            let wp = wm.transform_point3(p);
            if wp.y < best.y {
                best = wp;
            }
        }
        best
    } else {
        wm.transform_point3(Vec3::ZERO)
    }
}

/// Prevents any body part (head, torso, limbs, hands, feet, mesh hulls) from passing below `floor_y`.
/// Pass 1 swings non-pelvis limbs upward so limbs slide along the floor without levitating standing feet.
/// Pass 2 lifts the pelvis/root in world +Y if any body part still penetrates `floor_y`.
pub fn enforce_floor_collision(
    skeleton: &Skeleton,
    local_pose: &[Transform],
    bone_hulls: Option<&[Vec<Vec3>]>,
    floor_y: f32,
    limb_slide: bool,
    skip_limb_swing: bool,
) -> Vec<Transform> {
    let mut out = local_pose.to_vec();
    let n = skeleton.bones.len().min(out.len());
    if n == 0 {
        return out;
    }

    if limb_slide && !skip_limb_swing {
        for p in 0..n {
            if is_root_or_pelvis_bone(skeleton, p) {
                continue;
            }
            let world = skeleton.compute_world_matrices(&out);
            let piv = world[p].transform_point3(Vec3::ZERO);
            if piv.y <= floor_y + 0.005 {
                continue;
            }

            let mut lowest = bone_lowest_world_point(p, world[p], bone_hulls);
            for d in (p + 1)..n {
                if is_in_subtree(skeleton, d, p) {
                    let cand = bone_lowest_world_point(d, world[d], bone_hulls);
                    if cand.y < lowest.y {
                        lowest = cand;
                    }
                }
            }

            if lowest.y < floor_y - 1e-4 {
                let v = lowest - piv;
                let r = v.length();
                let vy_req = floor_y - piv.y;
                if r > 1e-4 && vy_req.abs() <= r * 0.995 {
                    let h = (v.x * v.x + v.z * v.z).sqrt();
                    let h_new = (r * r - vy_req * vy_req).max(0.0).sqrt();
                    let v_new = if h > 1e-5 {
                        Vec3::new(v.x * (h_new / h), vy_req, v.z * (h_new / h))
                    } else {
                        Vec3::new(h_new, vy_req, 0.0)
                    };
                    let dq_w = Quat::from_rotation_arc(v.normalize(), v_new.normalize());
                    let parent_rot = skeleton.bones[p]
                        .parent
                        .filter(|&pi| pi < world.len())
                        .map(|pi| {
                            let (_, qr, _) = world[pi].to_scale_rotation_translation();
                            qr.normalize()
                        })
                        .unwrap_or(Quat::IDENTITY);
                    out[p].rotation =
                        (parent_rot.inverse() * dq_w * parent_rot * out[p].rotation).normalize();
                }
            }
        }
    }

    let world = skeleton.compute_world_matrices(&out);
    let hip = find_pelvis_or_root_bone(skeleton);
    let mut global_min_y = f32::INFINITY;
    for i in 0..n {
        // The lift moves only the hip's subtree: a root bone resting at y=0 must not add to it.
        if !hip.is_some_and(|h| is_in_subtree(skeleton, i, h)) {
            continue;
        }
        let lp = bone_lowest_world_point(i, world[i], bone_hulls);
        if lp.y.is_finite() {
            global_min_y = global_min_y.min(lp.y);
        }
    }

    if global_min_y < floor_y - 1e-4 {
        let lift = floor_y - global_min_y;
        if let Some(hip) = hip {
            if hip < n {
                let parent_w = skeleton.bones[hip]
                    .parent
                    .filter(|&pi| pi < world.len())
                    .map(|pi| world[pi])
                    .unwrap_or(Mat4::IDENTITY);
                let inv_pw = if parent_w.determinant().abs() > 1e-8 {
                    parent_w.inverse()
                } else {
                    Mat4::IDENTITY
                };
                let delta_local = inv_pw.transform_vector3(Vec3::Y * lift);
                if delta_local.is_finite() {
                    out[hip].translation += delta_local;
                }
            }
        }
    }

    out
}

/// Returns how many frames needed a correction and which bones were keyed.
pub fn bake_floor_collision_to_stack(
    skeleton: &Skeleton,
    stack: &mut LayerStack,
    bone_hulls: Option<&[Vec<Vec3>]>,
    floor_y: f32,
    limb_slide: bool,
) -> (usize, Vec<usize>) {
    let dur = stack.duration();
    let fps = stack.fps().max(1.0) as f64;
    let steps = ((dur * fps).round() as usize).max(1);
    let times: Vec<f64> = (0..=steps)
        .map(|i| if i == steps { dur } else { (i as f64 / fps).min(dur) })
        .collect();

    // Sample all frames first: keys written at one frame change how later frames interpolate.
    let frames: Vec<(Vec<Transform>, Vec<Transform>)> = times
        .iter()
        .map(|&t| {
            let cur = stack.evaluate(skeleton, t);
            let fixed = enforce_floor_collision(skeleton, &cur, bone_hulls, floor_y, limb_slide, false);
            (cur, fixed)
        })
        .collect();
    let differs = |a: &Transform, b: &Transform| {
        (a.translation - b.translation).length() > 1e-4
            || 1.0 - a.rotation.normalize().dot(b.rotation.normalize()).abs() > 1e-5
    };
    let n = skeleton.bones.len();
    let changed: Vec<usize> = (0..n)
        .filter(|&bi| frames.iter().any(|(c, f)| matches!((c.get(bi), f.get(bi)), (Some(a), Some(b)) if differs(a, b))))
        .collect();

    // A corrected bone gets a key on every frame: sparse keys would bend the motion between them,
    // and in a layer they would hold the last correction past the contact.
    let mut keyed = 0;
    for (&t, (cur, fixed)) in times.iter().zip(&frames) {
        for &bi in &changed {
            stack.set_bone_pose_at(skeleton, t, bi, fixed[bi], 1e-3);
        }
        if changed.iter().any(|&bi| differs(&cur[bi], &fixed[bi])) {
            keyed += 1;
        }
    }
    (keyed, changed)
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PoseAsset {
    pub name: String,
    pub bone_transforms: BTreeMap<String, Transform>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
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

/// Returns selected bones that have no selected ancestor (prevents hierarchical double translation/scale).
pub fn filter_top_selected_bones(skeleton: &Skeleton, selected: &[usize]) -> Vec<usize> {
    let n = skeleton.bones.len();
    let mut unique = Vec::new();
    for &b in selected {
        if b < n && !unique.contains(&b) {
            unique.push(b);
        }
    }
    unique
        .iter()
        .copied()
        .filter(|&b| {
            let mut cur = skeleton.bones[b].parent;
            let mut hops = 0;
            while let Some(p) = cur {
                if unique.contains(&p) {
                    return false;
                }
                hops += 1;
                if hops > n {
                    break;
                }
                cur = skeleton.bones.get(p).and_then(|bn| bn.parent);
            }
            true
        })
        .collect()
}

/// Returns selected bones that have no selected descendant (selects IK end-effectors).
pub fn filter_leaf_selected_bones(skeleton: &Skeleton, selected: &[usize]) -> Vec<usize> {
    let n = skeleton.bones.len();
    let mut unique = Vec::new();
    for &b in selected {
        if b < n && !unique.contains(&b) {
            unique.push(b);
        }
    }
    unique
        .iter()
        .copied()
        .filter(|&b| {
            !unique.iter().any(|&other| {
                if other == b {
                    return false;
                }
                let mut cur = skeleton.bones[other].parent;
                let mut hops = 0;
                while let Some(p) = cur {
                    if p == b {
                        return true;
                    }
                    hops += 1;
                    if hops > n {
                        break;
                    }
                    cur = skeleton.bones.get(p).and_then(|bn| bn.parent);
                }
                false
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clip::Clip;
    use crate::skeleton::Bone;

    fn chain(names: &[(&str, Option<usize>, Vec3)]) -> Skeleton {
        Skeleton {
            bones: names
                .iter()
                .map(|&(n, p, t)| Bone {
                    name: n.into(),
                    parent: p,
                    rest_local: Transform::new(t, Quat::IDENTITY, Vec3::ONE),
                    inverse_bind: Mat4::IDENTITY,
                })
                .collect(),
        }
    }

    #[test]
    fn a_lifted_foot_does_not_hold_the_body_up() {
        let skel = chain(&[
            ("root", None, Vec3::ZERO),
            ("pelvis", Some(0), Vec3::Y),
            ("foot_l", Some(1), Vec3::new(0.4, -0.9, 0.0)),
            ("ball_l", Some(2), Vec3::new(0.0, -0.1, 0.1)),
            ("foot_r", Some(1), Vec3::new(-0.4, -0.9, 0.0)),
            ("ball_r", Some(4), Vec3::new(0.0, -0.1, 0.1)),
            // Unreal's helper bones stay on the floor when a clip does not move them.
            ("ik_foot_root", Some(0), Vec3::ZERO),
            ("ik_foot_l", Some(6), Vec3::new(0.4, 0.1, 0.0)),
        ]);
        let mut pose = skel.rest_pose();
        let info = |p: &[Transform]| compute_com_and_support(&skel, &skel.compute_world_matrices(p));
        assert!(info(&pose).is_balanced, "standing on both feet");
        assert_eq!(info(&pose).support_points.len(), 4);
        // On the toes: the heel is up, the balls still carry.
        pose[2].translation.y += 0.1;
        pose[3].translation.y -= 0.1;
        assert!(info(&pose).support_points.iter().any(|p| p.x > 0.0 && p.z > 0.0), "{:?}", info(&pose));
        pose = skel.rest_pose();
        pose[2].translation.y += 0.3;
        let lifted = info(&pose);
        assert!(lifted.support_points.iter().all(|p| p.x < 0.0), "{lifted:?}");
        assert!(!lifted.is_balanced, "the body hangs 40 cm beside its only foot");
    }

    #[test]
    fn floor_snap_goes_straight_down_under_a_turned_parent() {
        // A Blender armature: turned from Z-up to Y-up.
        let mut skel = chain(&[("Armature", None, Vec3::ZERO), ("prop", Some(0), Vec3::new(0.3, 0.0, 1.0))]);
        skel.bones[0].rest_local.rotation = Quat::from_rotation_x(-std::f32::consts::FRAC_PI_2);
        let at = |p: &[Transform]| skel.compute_world_matrices(p)[1].w_axis.truncate();
        let before = at(&skel.rest_pose());
        let after = at(&snap_bone_to_floor(&skel, &skel.rest_pose(), 1, 0.0, false));
        assert!(after.distance(Vec3::new(before.x, 0.0, before.z)) < 1e-4, "{before} went to {after}");
    }

    #[test]
    fn align_wrist_follows_the_forearm_not_the_shoulder_to_wrist_line() {
        // Shoulder at the origin, elbow bent 90 degrees, then the hand with two fingers.
        let skel = chain(&[
            ("upperarm", None, Vec3::ZERO),
            ("lowerarm", Some(0), Vec3::X),
            ("hand", Some(1), Vec3::X),
            ("thumb", Some(2), Vec3::new(0.1, 0.1, 0.0)),
            ("middle", Some(2), Vec3::new(0.1, -0.1, 0.0)),
        ]);
        let mut pose = skel.rest_pose();
        pose[1].rotation = Quat::from_rotation_z(std::f32::consts::FRAC_PI_2);
        pose[2].rotation = Quat::from_rotation_z(0.6);
        let out = align_bone_with_parent(&skel, &pose, 2);
        let w = skel.compute_world_matrices(&out);
        let p = |i: usize| w[i].transform_point3(Vec3::ZERO);
        let forearm = (p(2) - p(1)).normalize();
        let fingers = ((p(3) + p(4)) * 0.5 - p(2)).normalize();
        assert!(forearm.dot(fingers) > 0.999, "hand {fingers} vs forearm {forearm}");
    }

    #[test]
    fn baking_the_floor_keeps_the_motion_outside_the_contact() {
        let skel = chain(&[("pelvis", None, Vec3::ZERO), ("foot", Some(0), Vec3::new(0.0, -0.5, 0.0))]);
        let mut base = Clip::new_empty("fall", 1.0, 30.0);
        base.set_bone_key_channels(0, 0.0, Some(Vec3::new(0.0, 1.0, 0.0)), None, None, 1e-4);
        base.set_bone_key_channels(0, 1.0, Some(Vec3::new(0.0, -1.0, 0.0)), None, None, 1e-4);
        let mut stack = LayerStack::from_base(base);
        let (_, bones) = bake_floor_collision_to_stack(&skel, &mut stack, None, 0.0, false);
        assert_eq!(bones, [0], "only the lifted pelvis is keyed");
        // Frame 3 never touched the floor: it must stay on the original line, not bend toward
        // the first corrected key.
        let y = |t: f64| stack.evaluate(&skel, t)[0].translation.y;
        assert!((y(3.0 / 30.0) - 0.8).abs() < 1e-4, "frame 3 moved to {}", y(3.0 / 30.0));
        for f in 0..=30 {
            let foot = skel.compute_world_matrices(&stack.evaluate(&skel, f as f64 / 30.0))[1];
            assert!(foot.transform_point3(Vec3::ZERO).y > -1e-3, "foot under the floor at frame {f}");
        }

        // The automatic clean-up afterwards: a straight fall and a flat rest need very few keys.
        let (before, after) = crate::cleanup::reduce_keys(stack.active_clip_mut(), &bones, 0.001, 0.25);
        assert!(after * 4 < before, "{before} -> {after}");
        for f in 0..=30 {
            let foot = skel.compute_world_matrices(&stack.evaluate(&skel, f as f64 / 30.0))[1];
            assert!(foot.transform_point3(Vec3::ZERO).y > -2.1e-3, "reduced keys sink at frame {f}");
        }
    }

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
        let keyed = apply_world_pin_to_range(&skel, &mut stack, 3, 0.0, 0.5, 0.0, false, false).unwrap();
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

    /// FBX-like root (-90 deg X), rolled spine (+90 deg Z), and 180-deg flipped right arm
    fn rolled_arms() -> Skeleton {
        Skeleton {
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
                    rest_local: Transform::new(
                        Vec3::new(0.0, 0.0, 0.9),
                        Quat::from_rotation_x(std::f32::consts::FRAC_PI_2),
                        Vec3::ONE,
                    ),
                    inverse_bind: Mat4::IDENTITY,
                },
                Bone {
                    name: "Spine".into(),
                    parent: Some(1),
                    rest_local: Transform::new(
                        Vec3::new(0.0, 0.2, 0.0),
                        Quat::from_rotation_z(std::f32::consts::FRAC_PI_2),
                        Vec3::ONE,
                    ),
                    inverse_bind: Mat4::IDENTITY,
                },
                Bone {
                    name: "L_UpperArm".into(),
                    parent: Some(2),
                    rest_local: Transform::new(
                        Vec3::new(0.15, 0.2, 0.0),
                        Quat::from_rotation_y(0.3),
                        Vec3::ONE,
                    ),
                    inverse_bind: Mat4::IDENTITY,
                },
                Bone {
                    name: "R_UpperArm".into(),
                    parent: Some(2),
                    rest_local: Transform::new(
                        Vec3::new(0.15, -0.2, 0.0),
                        Quat::from_rotation_z(std::f32::consts::PI) * Quat::from_rotation_y(-0.3),
                        Vec3::ONE,
                    ),
                    inverse_bind: Mat4::IDENTITY,
                },
            ],
        }
    }

    #[test]
    fn mirror_pose_preserves_rotated_bind_rigs_and_is_involution() {
        let skel = rolled_arms();

        assert_eq!(find_mirror_bone(&skel, 3), Some(4));
        assert_eq!(find_mirror_bone(&skel, 4), Some(3));
        assert_eq!(find_mirror_bone(&skel, 2), None);

        // Rest pose mirrored must remain exact rest pose (no twisting or collapsing)
        let rest = skel.rest_pose();
        let mir_rest = mirror_pose(&skel, &rest);
        for (a, b) in rest.iter().zip(mir_rest.iter()) {
            assert!((a.translation - b.translation).length() < 1e-4);
            assert!(a.rotation.dot(b.rotation).abs() > 0.9999);
        }

        // Non-trivial posed state mirrored twice must return original pose
        let mut posed = rest.clone();
        posed[1].translation += Vec3::new(0.12, 0.05, 0.03);
        posed[2].rotation = (posed[2].rotation * Quat::from_rotation_y(0.35)).normalize();
        posed[3].rotation = (posed[3].rotation * Quat::from_rotation_x(0.6)).normalize();
        let once = mirror_pose(&skel, &posed);
        let twice = mirror_pose(&skel, &once);
        for (a, b) in posed.iter().zip(twice.iter()) {
            assert!((a.translation - b.translation).length() < 1e-4);
            assert!(a.rotation.dot(b.rotation).abs() > 0.9995);
        }
    }

    #[test]
    fn mirror_edit_moves_the_other_side_by_the_same_amount() {
        let skel = rolled_arms();
        let even = |p: &[Transform]| {
            p.iter().zip(mirror_pose(&skel, p)).all(|(a, b)| {
                a.translation.abs_diff_eq(b.translation, 1e-4) && a.rotation.dot(b.rotation).abs() > 0.9999
            })
        };
        let rest = skel.rest_pose();
        let edit = |p: &[Transform], b: usize| {
            let mut q = p.to_vec();
            q[b].rotation = (Quat::from_rotation_x(0.6) * Quat::from_rotation_z(0.3) * q[b].rotation).normalize();
            q[b].translation += Vec3::new(0.02, 0.01, -0.03);
            q
        };
        // An even pose stays even, whichever side is dragged and however often.
        let once = mirror_edit(&skel, &rest, &edit(&rest, 3), &[3], 3);
        assert!(!once[4].rotation.abs_diff_eq(rest[4].rotation, 0.1) && even(&once));
        assert!(even(&mirror_edit(&skel, &once, &edit(&once, 4), &[4], 4)));
        // With both arms dragged the same way, the active one leads.
        let both = edit(&edit(&rest, 3), 4);
        let led = mirror_edit(&skel, &rest, &both, &[3, 4], 4);
        assert!(even(&led) && led[4] == both[4]);
        // A pose that differs left to right keeps its difference: the change alone is carried over.
        let uneven = edit(&rest, 4);
        let back = mirror_edit(&skel, &uneven, &edit(&uneven, 3), &[3], 3);
        assert!(!even(&back) && !back[4].rotation.abs_diff_eq(uneven[4].rotation, 0.1));
        // No partner, or a partner that only moved along with another bone: nothing is carried over.
        assert_eq!(mirror_edit(&skel, &rest, &edit(&rest, 2), &[2], 2), edit(&rest, 2));
        assert_eq!(mirror_edit(&skel, &rest, &edit(&rest, 3), &[2], 2), edit(&rest, 3));
    }

    #[test]
    fn mirror_pose_real_glb_preserves_height() {
        let glb = Path::new(r"D:\3dmaking\outputs\heavenly_demon_motion\HeavenlyDemon_motions.glb");
        if !glb.exists() {
            return;
        }
        let model = crate::io::load_model(glb).expect("load glb");
        let rest = model.skeleton.rest_pose();
        let mir = mirror_pose(&model.skeleton, &rest);
        let (rmin, rmax) = model.compute_posed_bounds(&model.skeleton.compute_skin_matrices(&rest));
        let (mmin, mmax) = model.compute_posed_bounds(&model.skeleton.compute_skin_matrices(&mir));
        assert!(((rmax.y - rmin.y) - (mmax.y - mmin.y)).abs() < 0.02);
    }

    #[test]
    fn floor_collision_clamps_limb_and_lifts_prone_body() {
        let skel = Skeleton {
            bones: vec![
                Bone {
                    name: "pelvis".into(),
                    parent: None,
                    rest_local: Transform::new(Vec3::new(0.0, 0.4, 0.0), Quat::IDENTITY, Vec3::ONE),
                    inverse_bind: Mat4::IDENTITY,
                },
                Bone {
                    name: "head".into(),
                    parent: Some(0),
                    rest_local: Transform::new(Vec3::new(0.0, 0.6, 0.0), Quat::IDENTITY, Vec3::ONE),
                    inverse_bind: Mat4::IDENTITY,
                },
                Bone {
                    name: "upperarm_l".into(),
                    parent: Some(0),
                    rest_local: Transform::new(Vec3::new(0.2, 0.1, 0.0), Quat::IDENTITY, Vec3::ONE),
                    inverse_bind: Mat4::IDENTITY,
                },
                Bone {
                    name: "hand_l".into(),
                    parent: Some(2),
                    rest_local: Transform::new(Vec3::new(0.0, -0.7, 0.0), Quat::IDENTITY, Vec3::ONE),
                    inverse_bind: Mat4::IDENTITY,
                },
            ],
        };

        // Case 1: Arm lowered below y=0 (hand at y=-0.2) -> limb slides up, pelvis stays at 0.4
        let pose1 = skel.rest_pose();
        let fixed1 = enforce_floor_collision(&skel, &pose1, None, 0.0, true, false);
        let w1 = skel.compute_world_matrices(&fixed1);
        assert!(w1[3].transform_point3(Vec3::ZERO).y >= -0.005);
        assert!((fixed1[0].translation.y - 0.4).abs() < 0.01);

        // Case 2: Pelvis pitched forward so head dips below y=0 -> pelvis lifts cleanly
        let mut pose2 = skel.rest_pose();
        pose2[0].rotation = Quat::from_rotation_x(2.2);
        let fixed2 = enforce_floor_collision(&skel, &pose2, None, 0.0, true, true);
        let w2 = skel.compute_world_matrices(&fixed2);
        for wm in &w2 {
            assert!(wm.transform_point3(Vec3::ZERO).y >= -0.002);
        }
    }

    #[test]
    fn raised_floor_ignores_the_root_bone_the_lift_cannot_move() {
        let bone = |name: &str, parent, y| Bone {
            name: name.into(),
            parent,
            rest_local: Transform::new(Vec3::new(0.0, y, 0.0), Quat::IDENTITY, Vec3::ONE),
            inverse_bind: Mat4::IDENTITY,
        };
        let skel = Skeleton {
            bones: vec![bone("root", None, 0.0), bone("pelvis", Some(0), 1.0), bone("foot_l", Some(1), -0.9)],
        };
        let foot_y = |floor: f32| {
            let fixed = enforce_floor_collision(&skel, &skel.rest_pose(), None, floor, false, false);
            skel.compute_world_matrices(&fixed)[2].transform_point3(Vec3::ZERO).y
        };
        assert!((foot_y(0.2) - 0.2).abs() < 1e-4, "the foot lands on the floor: {}", foot_y(0.2));
        assert!((foot_y(0.05) - 0.1).abs() < 1e-4, "a foot above the floor stays: {}", foot_y(0.05));
    }

    #[test]
    fn filter_top_and_leaf_selected_bones_hierarchy() {
        let skel = Skeleton {
            bones: vec![
                Bone {
                    name: "root".into(),
                    parent: None,
                    rest_local: Transform::IDENTITY,
                    inverse_bind: Mat4::IDENTITY,
                },
                Bone {
                    name: "a1".into(),
                    parent: Some(0),
                    rest_local: Transform::IDENTITY,
                    inverse_bind: Mat4::IDENTITY,
                },
                Bone {
                    name: "a2".into(),
                    parent: Some(1),
                    rest_local: Transform::IDENTITY,
                    inverse_bind: Mat4::IDENTITY,
                },
                Bone {
                    name: "b1".into(),
                    parent: Some(0),
                    rest_local: Transform::IDENTITY,
                    inverse_bind: Mat4::IDENTITY,
                },
                Bone {
                    name: "b2".into(),
                    parent: Some(3),
                    rest_local: Transform::IDENTITY,
                    inverse_bind: Mat4::IDENTITY,
                },
            ],
        };
        assert_eq!(filter_top_selected_bones(&skel, &[1, 2, 4]), vec![1, 4]);
        assert_eq!(filter_leaf_selected_bones(&skel, &[1, 2, 4]), vec![2, 4]);
        assert_eq!(filter_top_selected_bones(&skel, &[0, 1, 2, 3, 4]), vec![0]);
        assert_eq!(filter_leaf_selected_bones(&skel, &[0, 1, 2, 3, 4]), vec![2, 4]);
    }

    fn biped_leg_skeleton() -> Skeleton {
        // Rest standing biped facing +Z:
        // pelvis(0) at y=0.99 -> thighs at y=0.99 -> calves at y=0.54 -> feet at y=0.09 -> toes at (x, 0.04, 0.14)
        Skeleton {
            bones: vec![
                Bone {
                    name: "pelvis".into(),
                    parent: None,
                    rest_local: Transform::new(Vec3::new(0.0, 0.99, 0.0), Quat::IDENTITY, Vec3::ONE),
                    inverse_bind: Mat4::IDENTITY,
                },
                Bone {
                    name: "thigh_l".into(),
                    parent: Some(0),
                    rest_local: Transform::new(Vec3::new(0.10, 0.0, 0.0), Quat::IDENTITY, Vec3::ONE),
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
                    name: "toe_l".into(),
                    parent: Some(3),
                    rest_local: Transform::new(Vec3::new(0.0, -0.05, 0.14), Quat::IDENTITY, Vec3::ONE),
                    inverse_bind: Mat4::IDENTITY,
                },
                Bone {
                    name: "thigh_r".into(),
                    parent: Some(0),
                    rest_local: Transform::new(Vec3::new(-0.10, 0.0, 0.0), Quat::IDENTITY, Vec3::ONE),
                    inverse_bind: Mat4::IDENTITY,
                },
                Bone {
                    name: "calf_r".into(),
                    parent: Some(5),
                    rest_local: Transform::new(Vec3::new(0.0, -0.45, 0.0), Quat::IDENTITY, Vec3::ONE),
                    inverse_bind: Mat4::IDENTITY,
                },
                Bone {
                    name: "foot_r".into(),
                    parent: Some(6),
                    rest_local: Transform::new(Vec3::new(0.0, -0.45, 0.0), Quat::IDENTITY, Vec3::ONE),
                    inverse_bind: Mat4::IDENTITY,
                },
                Bone {
                    name: "toe_r".into(),
                    parent: Some(7),
                    rest_local: Transform::new(Vec3::new(0.0, -0.05, 0.14), Quat::IDENTITY, Vec3::ONE),
                    inverse_bind: Mat4::IDENTITY,
                },
            ],
        }
    }

    fn biped_foot_hulls(skel: &Skeleton) -> Vec<Vec<Vec3>> {
        let mut hulls = vec![Vec::new(); skel.bones.len()];
        // Sole vertices 0.09m below ankle (heel + forefoot) and 0.04m below toe (y=-0.09m in foot frame)
        for &foot_b in &[3usize, 7usize] {
            hulls[foot_b] = vec![
                Vec3::new(0.0, -0.09, -0.04),
                Vec3::new(0.0, -0.09, 0.10),
            ];
        }
        for &toe_b in &[4usize, 8usize] {
            hulls[toe_b] = vec![
                Vec3::new(0.0, -0.04, 0.0),
                Vec3::new(0.0, -0.04, 0.06),
            ];
        }
        hulls
    }

    #[test]
    fn plant_foot_lowers_floating_character_and_flattens_sole_with_hulls() {
        let skel = biped_leg_skeleton();
        let hulls = biped_foot_hulls(&skel);
        let mut pose = skel.rest_pose();

        // Floating character at pelvis.y = 1.50m, foot yawed 25 deg + tilted pitch/roll, toe curled
        pose[0].translation.y = 1.50;
        let yaw = 25.0_f32.to_radians();
        pose[3].rotation = (Quat::from_rotation_y(yaw)
            * Quat::from_rotation_x(0.42)
            * Quat::from_rotation_z(-0.28))
        .normalize();
        pose[4].rotation = Quat::from_rotation_x(-0.55);

        let world_before = skel.compute_world_matrices(&pose);
        let fwd_before = mat4_orthonormal_rot(world_before[3]) * Vec3::Z;
        let yaw_before = fwd_before.x.atan2(fwd_before.z);

        let planted = plant_foot_to_floor(&skel, &pose, Some(&hulls), 3, 0.0, true, true);
        let world_after = skel.compute_world_matrices(&planted);

        // 1. Pelvis dropped significantly from 1.50m
        assert!(
            planted[0].translation.y < 1.05,
            "expected pelvis to drop from 1.50m, got {}",
            planted[0].translation.y
        );

        // 2. Knee bent forward (+Z)
        let hip_z = world_after[1].transform_point3(Vec3::ZERO).z;
        let knee_z = world_after[2].transform_point3(Vec3::ZERO).z;
        assert!(
            knee_z > hip_z + 0.01,
            "expected knee to bend forward (+Z), hip_z={hip_z}, knee_z={knee_z}"
        );

        // 3. Foot sole leveled flat (local +Y maps to world +Y) preserving yaw
        let r_foot = mat4_orthonormal_rot(world_after[3]);
        let sole_up = r_foot * Vec3::Y;
        assert!(
            sole_up.dot(Vec3::Y) > 0.999,
            "foot sole not flat: sole_up={sole_up:?}"
        );
        let fwd_after = r_foot * Vec3::Z;
        let yaw_after = fwd_after.x.atan2(fwd_after.z);
        assert!(
            (yaw_after - yaw_before).abs() < 0.15,
            "foot yaw drifted too much: before={yaw_before}, after={yaw_after}"
        );

        // 4. Toe flattened back to rest local rotation
        assert!(
            planted[4]
                .rotation
                .dot(skel.bones[4].rest_local.rotation)
                .abs()
                > 0.9999
        );

        // 5. Lowest hull point on foot subtree within 1mm of floor_y = 0.0
        let subtree = collect_subtree_bones(&skel, 3);
        let min_y = subtree_min_y(&subtree, &world_after, Some(&hulls)).unwrap();
        assert!(
            min_y.abs() < 0.001,
            "lowest foot hull point expected within 1mm of 0.0, got {min_y}"
        );
    }

    #[test]
    fn plant_foot_from_selected_toe_does_not_bend_ankle_into_ground() {
        let skel = biped_leg_skeleton();
        let hulls = biped_foot_hulls(&skel);
        let mut pose = skel.rest_pose();
        pose[0].translation.y = 1.35;
        pose[3].rotation = Quat::from_rotation_x(0.35);
        pose[4].rotation = Quat::from_rotation_x(-0.4);

        // Select toe_l (index 4) instead of foot_l (index 3)
        let planted = plant_foot_to_floor(&skel, &pose, Some(&hulls), 4, 0.0, false, true);
        let world_after = skel.compute_world_matrices(&planted);

        // Ankle must stay ~0.09m above floor (sole clearance), NOT jammed to y=0
        let ankle_y = world_after[3].transform_point3(Vec3::ZERO).y;
        assert!(
            (ankle_y - 0.09).abs() < 0.005,
            "ankle should remain at sole clearance (~0.09m), got {ankle_y}"
        );

        // Sole flat and toe reset to rest
        let sole_up = mat4_orthonormal_rot(world_after[3]) * Vec3::Y;
        assert!(sole_up.dot(Vec3::Y) > 0.999);
        assert!(
            planted[4]
                .rotation
                .dot(skel.bones[4].rest_local.rotation)
                .abs()
                > 0.9999
        );

        let subtree = collect_subtree_bones(&skel, 3);
        let min_y = subtree_min_y(&subtree, &world_after, Some(&hulls)).unwrap();
        assert!(
            min_y.abs() < 0.001,
            "lowest foot hull point expected within 1mm of 0.0, got {min_y}"
        );
    }

    #[test]
    fn plant_both_feet_from_pelvis_selection_grounds_both_soles_evenly() {
        let skel = biped_leg_skeleton();
        let hulls = biped_foot_hulls(&skel);
        let mut pose = skel.rest_pose();
        pose[0].translation.y = 1.45;
        // Asymmetric leg/foot tilts
        pose[1].rotation = Quat::from_rotation_x(-0.2);
        pose[2].rotation = Quat::from_rotation_x(0.35);
        pose[3].rotation = Quat::from_rotation_x(0.25);
        pose[7].rotation = Quat::from_rotation_z(0.30);

        // Selecting pelvis (0) should auto-detect and plant both feet
        let planted = plant_feet_to_floor(&skel, &pose, Some(&hulls), &[0], 0.0, false, true);
        let world_after = skel.compute_world_matrices(&planted);

        for foot_b in [3usize, 7usize] {
            let sole_up = mat4_orthonormal_rot(world_after[foot_b]) * Vec3::Y;
            assert!(
                sole_up.dot(Vec3::Y) > 0.999,
                "foot {foot_b} sole not flat: {sole_up:?}"
            );
            let subtree = collect_subtree_bones(&skel, foot_b);
            let min_y = subtree_min_y(&subtree, &world_after, Some(&hulls)).unwrap();
            assert!(
                min_y.abs() < 0.001,
                "foot {foot_b} lowest hull point expected within 1mm of 0.0, got {min_y}"
            );
        }
    }

    #[test]
    fn drop_body_to_floor_lowers_floating_pose_without_changing_rotations() {
        let skel = biped_leg_skeleton();
        let hulls = biped_foot_hulls(&skel);
        let mut pose = skel.rest_pose();
        pose[0].translation.y = 1.65;
        pose[0].rotation = Quat::from_rotation_y(0.3);
        pose[1].rotation = Quat::from_rotation_x(-0.25);
        pose[2].rotation = Quat::from_rotation_x(0.40);
        pose[3].rotation = Quat::from_rotation_x(-0.15);

        let dropped = drop_body_to_floor(&skel, &pose, Some(&hulls), 0.0);
        let world_after = skel.compute_world_matrices(&dropped);

        let mut min_y = f32::INFINITY;
        for i in 0..skel.bones.len() {
            min_y = min_y.min(bone_lowest_world_point(i, world_after[i], Some(&hulls)).y);
        }
        assert!(
            min_y.abs() < 1e-4,
            "dropped body min_y expected ~0.0, got {min_y}"
        );
        assert!(dropped[0].translation.y < pose[0].translation.y - 0.5);

        for (before, after) in pose.iter().zip(dropped.iter()) {
            assert!(
                before.rotation.dot(after.rotation).abs() > 0.999999,
                "drop_body_to_floor must not alter joint rotations"
            );
        }

        // Also verify upward lift when sunken below floor_y
        let mut sunken = pose.clone();
        sunken[0].translation.y = 0.25;
        let lifted = drop_body_to_floor(&skel, &sunken, Some(&hulls), 0.0);
        let world_lifted = skel.compute_world_matrices(&lifted);
        let mut lifted_min_y = f32::INFINITY;
        for i in 0..skel.bones.len() {
            lifted_min_y =
                lifted_min_y.min(bone_lowest_world_point(i, world_lifted[i], Some(&hulls)).y);
        }
        assert!(
            lifted_min_y.abs() < 1e-4,
            "lifted body min_y expected ~0.0, got {lifted_min_y}"
        );
    }
}

/// Horizontal forward of the character in `pose`: the rest-pose facing (from the hands, or +Z),
/// turned by how far the pelvis/root has rotated from rest.
pub fn character_forward(skeleton: &Skeleton, pose: &[Transform]) -> Vec3 {
    let rest_world = skeleton.compute_world_matrices(&skeleton.rest_pose());
    let rest_fwd = crate::motion_ops::find_hand_pair(skeleton)
        .map(|(r, l)| {
            let right = rest_world[r].w_axis.truncate() - rest_world[l].w_axis.truncate();
            Vec3::Y.cross(right)
        })
        .map(|f| Vec3::new(f.x, 0.0, f.z))
        .filter(|f| f.length_squared() > 1e-8)
        .unwrap_or(Vec3::Z)
        .normalize();
    let Some(root) = find_pelvis_or_root_bone(skeleton) else {
        return rest_fwd;
    };
    let world = skeleton.compute_world_matrices(pose);
    let (_, r_now, _) = world[root].to_scale_rotation_translation();
    let (_, r_rest, _) = rest_world[root].to_scale_rotation_translation();
    let f = (r_now * r_rest.inverse()) * rest_fwd;
    Vec3::new(f.x, 0.0, f.z).normalize_or(rest_fwd)
}
