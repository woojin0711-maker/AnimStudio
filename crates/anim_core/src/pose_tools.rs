use std::collections::BTreeMap;
use std::path::Path;

use glam::{Mat3, Mat4, Quat, Vec2, Vec3};
use serde::{Deserialize, Serialize};

use crate::ik::{ik_joints, is_pelvis_or_root_bone, solve_limb_ik, BodyPartGroup};
use crate::io::LoadError;
use crate::layer::LayerStack;
use crate::limbs::read_body;
use crate::physics::char_scale;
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
    let body = read_body(skeleton);
    let scale = char_scale(skeleton);
    let n = skeleton.bones.len().min(world_mats.len());
    // Bones above the pelvis stay at the origin and weigh nothing.
    let weighs = |i: usize| body.hub.is_none_or(|h| is_in_subtree(skeleton, i, h));
    let mut members = [0.0_f32; BodyPartGroup::ALL.len()];
    for i in (0..n).filter(|&i| weighs(i)) {
        members[body.parts[i] as usize] += 1.0;
    }
    for i in (0..n).filter(|&i| weighs(i)) {
        // Percent of the body a part weighs, shared by its bones: thirty finger bones weigh no more than one hand.
        let part = body.parts[i];
        let share = match part {
            BodyPartGroup::Torso => 48.0,
            BodyPartGroup::Head => 8.0,
            BodyPartGroup::LeftArm | BodyPartGroup::RightArm if !body.four_legged => 5.0,
            BodyPartGroup::LeftArm | BodyPartGroup::RightArm => 8.0,
            BodyPartGroup::LeftLeg | BodyPartGroup::RightLeg => 16.0,
            BodyPartGroup::LeftWing | BodyPartGroup::RightWing => 4.0,
            BodyPartGroup::Tail => 4.0,
            BodyPartGroup::Fingers | BodyPartGroup::Other => 1.0,
        };
        let w = share / members[part as usize];
        weighted_sum += world_mats[i].w_axis.truncate() * w;
        total_w += w;
    }
    // Each foot bone's ground point, and how far it is above its place in the rest pose.
    let mut feet: Vec<(Vec3, f32)> = Vec::new();
    let legs: Vec<_> = body.feet().collect();
    for i in 0..n {
        let part = body.parts[i];
        let in_foot = if legs.is_empty() {
            matches!(part, BodyPartGroup::LeftLeg | BodyPartGroup::RightLeg) // legs too short to have a knee
        } else {
            legs.iter().any(|l| l.part == part && is_in_subtree(skeleton, i, l.end()))
        };
        if in_foot {
            let pos = world_mats[i].w_axis.truncate();
            feet.push((Vec3::new(pos.x, 0.0, pos.z), pos.y - rest_world[i].w_axis.y));
        }
    }
    // Only what is down carries weight: as low as the lowest foot bone, give or take 5 cm on a person.
    let lowest = feet.iter().map(|f| f.1).fold(f32::INFINITY, f32::min);
    let support_points: Vec<Vec3> = feet.iter().filter(|f| f.1 <= lowest + 0.05 * scale).map(|f| f.0).collect();

    let com_world = if total_w > 1e-5 {
        weighted_sum / total_w
    } else {
        Vec3::new(0.0, 0.9, 0.0)
    };
    let com_ground = Vec3::new(com_world.x, 0.0, com_world.z);

    let is_balanced = if support_points.is_empty() {
        true
    } else if support_points.len() == 1 {
        com_ground.distance(support_points[0]) <= 0.18 * scale
    } else {
        // Compute distance to bounding box + margin (0.14m foot width/length on a person)
        let mut smin = Vec3::splat(f32::INFINITY);
        let mut smax = Vec3::splat(f32::NEG_INFINITY);
        for &sp in &support_points {
            smin = smin.min(sp);
            smax = smax.max(sp);
        }
        let margin = 0.14 * scale;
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

/// How a pin went.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct PinResult {
    pub frames: usize,
    /// The furthest (m) the limb stayed away from where it was to hold, on the frames it held in full.
    pub miss: f32,
}

impl PinResult {
    /// What to tell the user when the limb was too short for some of the frames.
    pub fn warning(&self) -> Option<String> {
        (self.miss > 0.01).then(|| {
            format!("몸이 너무 멀어 최대 {:.0}cm 못 미친 프레임이 있습니다. 그 구간에서 골반을 가까이 옮기거나 구간을 줄이세요.", self.miss * 100.0)
        })
    }
}

/// The frames from `t0` to `t1` with both ends, and every key `bones` have on the way: a key left out would keep its
/// old pose between the new ones.
pub(crate) fn bake_times(stack: &LayerStack, bones: &[usize], t0: f64, t1: f64) -> Vec<f64> {
    let fps = stack.fps().max(1.0) as f64;
    let frames = (t0 * fps).ceil() as i64..=(t1 * fps).floor() as i64;
    let keys = bones.iter().flat_map(|&b| stack.active_clip().bone_key_times(b)).filter(|t| (t0..=t1).contains(t));
    let mut times: Vec<f64> = [t0, t1].into_iter().chain(frames.map(|f| f as f64 / fps)).chain(keys).collect();
    crate::clip::dedup_sorted_times(&mut times, 1e-3);
    times
}

/// Takes the end of a limb where `goal` wants it on every frame from `t0` to `t1`, easing in and out over
/// `blend_time`, and keys the limb. `goal` sees the world pose of the frame. With a turn it holds that turn too.
pub(crate) fn bake_limb_goal(
    skeleton: &Skeleton,
    stack: &mut LayerStack,
    joints: &[usize],
    (t0, t1): (f64, f64),
    blend_time: f64,
    apply_limits: bool,
    grip: Option<usize>,
    goal: impl Fn(&[Mat4]) -> (Vec3, Option<Quat>),
) -> PinResult {
    let limiter = apply_limits.then(|| crate::anatomy::Limiter::with_grip(skeleton, grip));
    let end_bone = joints[joints.len() - 1];
    let span = (t1 - t0).max(0.0);
    let times = bake_times(stack, joints, t0, t1);
    // Sample everything before writing: each written key changes how the next frame interpolates.
    let source: Vec<Vec<Transform>> = times.iter().map(|&t| stack.evaluate(skeleton, t)).collect();
    let mut miss = 0.0_f32;
    for (&t, cur) in times.iter().zip(&source) {
        let w = if blend_time > 1e-5 && span > 2e-5 {
            let x = ((t - t0).min(t1 - t) / blend_time).clamp(0.0, 1.0) as f32;
            x * x * (3.0 - 2.0 * x)
        } else {
            1.0
        };
        let (place, turn) = goal(&skeleton.compute_world_matrices(cur));
        let mut solved = crate::ik::solve_limb_with_limits(skeleton, cur, joints, place, None, None, limiter.as_ref());
        if let Some(turn) = turn {
            set_world_rotation(skeleton, &mut solved, end_bone, turn);
        }
        for &b in joints {
            solved[b] = blend_transform(cur[b], solved[b], w);
        }
        if let Some(l) = &limiter {
            l.clamp(skeleton, cur, &mut solved, joints);
        }
        if w >= 1.0 {
            miss = miss.max(skeleton.compute_world_matrices(&solved)[end_bone].w_axis.truncate().distance(place));
        }
        let keyed = if turn.is_some() || solved[end_bone] != cur[end_bone] { joints } else { &joints[..joints.len() - 1] };
        for &b in keyed {
            stack.set_bone_pose_at(skeleton, t, b, solved[b], 1e-3);
        }
    }
    PinResult { frames: times.len(), miss }
}

/// Holds `end_bone` where it is in the world at `start_time` across `[start_time, end_time]`, easing in and out over
/// `blend_time`, and writes to the active layer. Its turn stays as the clip has it, or holds too with `lock_rotation`.
pub fn apply_world_pin_to_range(
    skeleton: &Skeleton,
    stack: &mut LayerStack,
    end_bone: usize,
    start_time: f64,
    end_time: f64,
    blend_time: f64,
    apply_limits: bool,
    lock_rotation: bool,
) -> Result<PinResult, String> {
    apply_world_pin_with_grip(skeleton, stack, end_bone, start_time, end_time, blend_time, apply_limits, lock_rotation, None)
}

pub fn apply_world_pin_with_grip(
    skeleton: &Skeleton,
    stack: &mut LayerStack,
    end_bone: usize,
    start_time: f64,
    end_time: f64,
    blend_time: f64,
    apply_limits: bool,
    lock_rotation: bool,
    grip: Option<usize>,
) -> Result<PinResult, String> {
    let (t0, t1) = if start_time <= end_time {
        (start_time.max(0.0), end_time.max(0.0))
    } else {
        (end_time.max(0.0), start_time.max(0.0))
    };
    let joints = ik_joints(skeleton, end_bone)
        .ok_or_else(|| "이 본은 몸통에 바로 붙어 있어 고정할 수 없습니다. 손이나 발처럼 더 끝쪽 본을 고르세요.".to_string())?;

    let start_pose = stack.evaluate(skeleton, t0);
    let start_world = skeleton.compute_world_matrices(&start_pose);
    let target_world = start_world
        .get(end_bone)
        .map(|m| m.transform_point3(Vec3::ZERO))
        .ok_or_else(|| "유효하지 않은 본 인덱스입니다.".to_string())?;
    let turn_of = |world: &[Mat4]| world[end_bone].to_scale_rotation_translation().1;
    let lock_rot = lock_rotation.then(|| turn_of(&start_world));
    Ok(bake_limb_goal(skeleton, stack, &joints, (t0, t1), blend_time, apply_limits, grip, |world| {
        (target_world, lock_rot.or_else(|| Some(turn_of(world))))
    }))
}

/// Turns `bone` in `pose` so its world rotation becomes `world_rot`.
pub fn set_world_rotation(skeleton: &Skeleton, pose: &mut [Transform], bone: usize, world_rot: Quat) {
    let parent_rot = skeleton.bones[bone]
        .parent
        .map(|p| skeleton.compute_world_matrices(pose)[p].to_scale_rotation_translation().1)
        .unwrap_or(Quat::IDENTITY);
    pose[bone].rotation = (parent_rot.inverse() * world_rot).normalize();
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
    let lowest = |&b: &usize| Some(bone_lowest_world_point(b, *world.get(b)?, bone_hulls)?.y);
    subtree.iter().filter_map(lowest).filter(|y| y.is_finite()).min_by(f32::total_cmp)
}

/// `bone` and what grows from it, without the cloth and straps that hang there.
pub(crate) fn solid_subtree(skeleton: &Skeleton, bone: usize) -> Vec<usize> {
    let body = read_body(skeleton);
    collect_subtree_bones(skeleton, bone).into_iter().filter(|&b| b == bone || !body.hangs[b]).collect()
}

/// How high the lowest skin of each foot is, for the legs of `bones` or for every leg.
pub fn sole_heights(
    skeleton: &Skeleton,
    pose: &[Transform],
    bone_hulls: Option<&[Vec<Vec3>]>,
    bones: &[usize],
) -> Vec<(usize, f32)> {
    let body = read_body(skeleton);
    let world = skeleton.compute_world_matrices(pose);
    let mut feet: Vec<usize> =
        bones.iter().filter_map(|&b| body.limb_with(skeleton, b)).filter(|l| l.stands).map(|l| l.end()).collect();
    if feet.is_empty() {
        feet = body.feet().map(|l| l.end()).collect();
    }
    feet.sort_unstable();
    feet.dedup();
    feet.into_iter().filter_map(|f| Some((f, subtree_min_y(&solid_subtree(skeleton, f), &world, bone_hulls)?))).collect()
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

/// Lowers or lifts a hand, a head or any other bone until its skin touches the floor.
fn snap_non_leg_bone_to_floor(
    skeleton: &Skeleton,
    local_pose: &[Transform],
    bone_hulls: Option<&[Vec<Vec3>]>,
    bone_index: usize,
    floor_y: f32,
    apply_limits: bool,
) -> Vec<Transform> {
    let mut out = local_pose.to_vec();
    let touching = solid_subtree(skeleton, bone_index);
    let joints = ik_joints(skeleton, bone_index);
    // The hand tilts with the forearm, so its lowest skin is another one after each step.
    for _ in 0..4 {
        let world = skeleton.compute_world_matrices(&out);
        let Some(wm) = world.get(bone_index) else { return out };
        let pos = wm.transform_point3(Vec3::ZERO);
        let gap = Vec3::Y * (floor_y - subtree_min_y(&touching, &world, bone_hulls).unwrap_or(pos.y));
        if gap.y.abs() < 5e-4 {
            break;
        }
        match &joints {
            Some(joints) => out = solve_limb_ik(skeleton, &out, joints, pos + gap, None, None, apply_limits),
            None => translate_bone_world(skeleton, &mut out, &world, bone_index, gap),
        }
    }
    out
}

struct FootPlantTarget {
    joints: Vec<usize>,
    foot_b: usize,
    foot_subtree: Vec<usize>,
    ankle_target: Vec3,
    max_reach: f32,
    hip_pos: Vec3,
    dxz: f32,
    needed_drop: f32,
}

/// Puts the feet of `legs` (the joints of each, hip to foot) on the floor.
fn plant_legs_to_floor(
    skeleton: &Skeleton,
    local_pose: &[Transform],
    bone_hulls: Option<&[Vec<Vec3>]>,
    legs: &[Vec<usize>],
    floor_y: f32,
    apply_limits: bool,
    allow_pelvis_drop: bool,
) -> Vec<Transform> {
    let mut out = local_pose.to_vec();
    let n = skeleton.bones.len().min(out.len());
    if n == 0 || legs.is_empty() {
        return out;
    }
    let scale = char_scale(skeleton);

    let rest_pose = skeleton.rest_pose();
    let rest_world = skeleton.compute_world_matrices(&rest_pose);
    let cur_world = skeleton.compute_world_matrices(&out);

    let mut targets: Vec<FootPlantTarget> = Vec::with_capacity(legs.len());
    for joints in legs {
        let foot_b = joints[joints.len() - 1];
        let foot_subtree = solid_subtree(skeleton, foot_b);
        let rest_ankle_y = rest_world[foot_b].transform_point3(Vec3::ZERO).y;
        let rest_sole_min_y = subtree_min_y(&foot_subtree, &rest_world, bone_hulls).unwrap_or(rest_ankle_y);
        let sole_clearance = (rest_ankle_y - rest_sole_min_y).clamp(0.0, 0.35 * scale);

        let cur_ankle = cur_world[foot_b].transform_point3(Vec3::ZERO);
        let ankle_target = Vec3::new(cur_ankle.x, floor_y + sole_clearance, cur_ankle.z);

        let at = |b: usize| cur_world[b].transform_point3(Vec3::ZERO);
        let hip_pos = at(joints[0]);
        let max_reach = joints.windows(2).map(|w| at(w[0]).distance(at(w[1]))).sum::<f32>() * 0.992;
        let dxz = Vec2::new(ankle_target.x - hip_pos.x, ankle_target.z - hip_pos.z).length();
        let max_hip_y = if dxz < max_reach {
            ankle_target.y + (max_reach * max_reach - dxz * dxz).sqrt()
        } else {
            ankle_target.y
        };
        let needed_drop = (hip_pos.y - max_hip_y).max(0.0);

        targets.push(FootPlantTarget {
            joints: joints.clone(),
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

    let limiter = apply_limits.then(|| crate::anatomy::Limiter::new(skeleton));
    let plant = |pose: Vec<Transform>, t: &FootPlantTarget| {
        let mut out = crate::ik::solve_limb_with_limits(skeleton, &pose, &t.joints, t.ankle_target, None, None, limiter.as_ref());
        level_foot_sole_and_reset_toes(skeleton, &mut out, &rest_world, t.foot_b, &t.foot_subtree);
        if let Some(l) = &limiter {
            let changed: Vec<_> = pose.iter().zip(&out).enumerate()
                .filter_map(|(i, (a, b))| (a != b).then_some(i)).collect();
            l.clamp(skeleton, &pose, &mut out, &changed);
        }
        out
    };
    // Pass 1: leg IK + sole leveling + toe flatten
    for t in &targets {
        out = plant(out, t);
    }

    // Pass 2: Exact sole contact refinement pass (< 1mm target)
    let world_after_p1 = skeleton.compute_world_matrices(&out);
    let mut needs_refine = vec![false; targets.len()];
    let mut extra_drop = 0.0_f32;
    let mut any_refine = false;

    for (idx, t) in targets.iter_mut().enumerate() {
        if let Some(actual_min_y) = subtree_min_y(&t.foot_subtree, &world_after_p1, bone_hulls) {
            let err_y = floor_y - actual_min_y;
            if err_y.abs() > 2e-4 && err_y.abs() < 0.25 * scale {
                t.ankle_target.y += err_y;
                needs_refine[idx] = true;
                any_refine = true;
                if allow_pelvis_drop {
                    let hip_now = world_after_p1[t.joints[0]].transform_point3(Vec3::ZERO);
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
            out = plant(out, t);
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
    if let Some(leg) = read_body(skeleton).limb_with(skeleton, bone_index).filter(|l| l.stands) {
        let legs = [leg.joints.clone()];
        plant_legs_to_floor(skeleton, local_pose, bone_hulls, &legs, floor_y, apply_limits, allow_pelvis_drop)
    } else if is_pelvis_or_root_bone(skeleton, bone_index) {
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
        snap_non_leg_bone_to_floor(skeleton, local_pose, bone_hulls, bone_index, floor_y, apply_limits)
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
    let body = read_body(skeleton);
    let mut legs: Vec<Vec<usize>> = Vec::new();
    for leg in selected_bones.iter().filter_map(|&b| body.limb_with(skeleton, b)).filter(|l| l.stands) {
        if !legs.contains(&leg.joints) {
            legs.push(leg.joints.clone());
        }
    }
    let whole_body = selected_bones.is_empty() || selected_bones.iter().any(|&b| is_pelvis_or_root_bone(skeleton, b));
    if legs.is_empty() && whole_body {
        legs = body.feet().map(|l| l.joints.clone()).collect();
        if legs.is_empty() {
            return drop_body_to_floor(skeleton, local_pose, bone_hulls, floor_y);
        }
    }
    if !legs.is_empty() {
        return plant_legs_to_floor(skeleton, local_pose, bone_hulls, &legs, floor_y, apply_limits, allow_pelvis_drop);
    }

    let mut out = local_pose.to_vec();
    for b in filter_leaf_selected_bones(skeleton, selected_bones) {
        out = snap_non_leg_bone_to_floor(skeleton, &out, bone_hulls, b, floor_y, apply_limits);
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
    if let Some(lowest) = subtree_min_y(&solid_subtree(skeleton, hip), &world, bone_hulls) {
        translate_bone_world(skeleton, &mut out, &world, hip, Vec3::Y * (floor_y - lowest));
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
    if read_body(skeleton).limb_with(skeleton, bone_index).is_some_and(|l| l.stands) {
        plant_foot_to_floor(skeleton, local_pose, None, bone_index, floor_y, apply_limits, true)
    } else {
        snap_non_leg_bone_to_floor(skeleton, local_pose, None, bone_index, floor_y, apply_limits)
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

    let mut children: Vec<usize> = (0..skeleton.bones.len())
        .filter(|&i| skeleton.bones[i].parent == Some(bone_index))
        .collect();
    // A cape on the spine or a sword in the hand says nothing about where the bone points.
    let body = read_body(skeleton);
    if children.iter().any(|&c| body.parts[c] != BodyPartGroup::Other) {
        children.retain(|&c| body.parts[c] != BodyPartGroup::Other);
    }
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

/// The bone in the same place on the other side of the body.
pub fn find_mirror_bone(skeleton: &Skeleton, bone_index: usize) -> Option<usize> {
    read_body(skeleton).mirror.get(bone_index).copied().flatten()
}

fn mat4_orthonormal_rot(m: Mat4) -> Mat3 {
    let (_, q, _) = m.to_scale_rotation_translation();
    Mat3::from_quat(q.normalize())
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
    let body = read_body(skeleton);
    let m3 = Mat3::from_diagonal(Vec3::ONE - 2.0 * body.across);

    let mut out = local_pose.to_vec();
    let mut new_world: Vec<Mat4> = Vec::with_capacity(n_bones);

    for i in 0..n_bones {
        let src = body.mirror[i].filter(|&m| m < n_bones).unwrap_or(i);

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
    let body = read_body(skeleton);
    let partner = |b: usize| body.mirror.get(b).copied().flatten().filter(|&m| m < n);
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
    let normal = body.across;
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

/// The bone that carries the whole body: the pelvis, where the legs meet, or the root.
pub fn find_pelvis_or_root_bone(skeleton: &Skeleton) -> Option<usize> {
    read_body(skeleton)
        .hub
        .or_else(|| skeleton.bones.iter().position(|b| b.parent.is_none()))
        .or_else(|| (!skeleton.bones.is_empty()).then_some(0))
}

/// Moves `bone` by `shift` metres in the world, whatever way its parent is turned or scaled.
pub(crate) fn shift_bone_world(skeleton: &Skeleton, pose: &mut [Transform], bone: usize, shift: Vec3) {
    let local = match skeleton.bones[bone].parent {
        Some(p) => skeleton.compute_world_matrices(pose)[p].inverse().transform_vector3(shift),
        None => shift,
    };
    pose[bone].translation += local;
}

/// The lowest skin of a bone, `None` when it has none. Without a mesh its joint stands in.
fn bone_lowest_world_point(bi: usize, wm: Mat4, bone_hulls: Option<&[Vec<Vec3>]>) -> Option<Vec3> {
    let Some(hulls) = bone_hulls.filter(|h| !h.is_empty()) else {
        return Some(wm.transform_point3(Vec3::ZERO));
    };
    hulls.get(bi)?.iter().map(|&p| wm.transform_point3(p)).min_by(|a, b| a.y.total_cmp(&b.y))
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
    let protected = floor_protected_bones(skeleton, limb_slide && !skip_limb_swing);
    resolve_floor(skeleton, local_pose, bone_hulls, floor_y, &protected)
}

// Pelvis/root classification depends only on the rig, not the sampled pose.
fn floor_protected_bones(skeleton: &Skeleton, slide: bool) -> Vec<bool> {
    if !slide {
        return Vec::new();
    }
    // A hand below the floor may swing its arm, not the entire spine above it.
    let body = read_body(skeleton);
    (0..skeleton.bones.len())
        .map(|p| is_pelvis_or_root_bone(skeleton, p) || body.carries(skeleton, p))
        .collect()
}

fn resolve_floor(
    skeleton: &Skeleton,
    local_pose: &[Transform],
    bone_hulls: Option<&[Vec<Vec3>]>,
    floor_y: f32,
    protected: &[bool],
) -> Vec<Transform> {
    let mut out = local_pose.to_vec();
    let n = skeleton.bones.len().min(out.len());
    if n == 0 {
        return out;
    }

    let body = read_body(skeleton);
    let mut world = skeleton.compute_world_matrices(&out);
    if !protected.is_empty() {
        for (p, &skip) in protected.iter().take(n).enumerate() {
            if skip {
                continue;
            }
            let piv = world[p].transform_point3(Vec3::ZERO);
            if piv.y <= floor_y + 0.005 {
                continue;
            }

            // Cloth lifts itself off the floor, not the bone it hangs from.
            let lowest = (p..n)
                .filter(|&d| is_in_subtree(skeleton, d, p) && (body.hangs[p] || !body.hangs[d]))
                .filter_map(|d| bone_lowest_world_point(d, world[d], bone_hulls))
                .min_by(|a, b| a.y.total_cmp(&b.y));
            if let Some(lowest) = lowest.filter(|l| l.y < floor_y - 1e-4) {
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
                    world = skeleton.compute_world_matrices(&out);
                }
            }
        }
    }

    // The lift moves only the hip's subtree: a root bone resting at y=0 must not add to it.
    if let Some(hip) = find_pelvis_or_root_bone(skeleton).filter(|&h| h < n) {
        let lowest = subtree_min_y(&solid_subtree(skeleton, hip), &world, bone_hulls);
        if let Some(y) = lowest.filter(|&y| y < floor_y - 1e-4) {
            translate_bone_world(skeleton, &mut out, &world, hip, Vec3::Y * (floor_y - y));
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
    let all: Vec<usize> = (0..skeleton.bones.len()).collect();
    let times = bake_times(stack, &all, 0.0, stack.duration());

    let protected = floor_protected_bones(skeleton, limb_slide);
    // Sample all frames first: keys written at one frame change how later frames interpolate.
    let frames: Vec<(Vec<Transform>, Vec<Transform>)> = times
        .iter()
        .map(|&t| {
            let cur = stack.evaluate(skeleton, t);
            let fixed = resolve_floor(skeleton, &cur, bone_hulls, floor_y, &protected);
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
            fbx_frames: false,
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
    fn a_pin_says_how_far_the_limb_fell_short() {
        let skel = leg_skeleton();
        let mut clip = Clip::new_empty("jump", 1.0, 30.0);
        for (t, y) in [(0.0, 0.9), (0.5, 1.4), (1.0, 0.9)] {
            clip.set_bone_key(0, t, Transform::new(Vec3::new(0.0, y, 0.0), Quat::IDENTITY, Vec3::ONE), 1e-4);
        }
        let mut stack = LayerStack::from_base(clip);
        let pin = apply_world_pin_to_range(&skel, &mut stack, 3, 0.0, 1.0, 0.0, true, false).unwrap();
        assert!((0.45..0.55).contains(&pin.miss) && pin.warning().is_some(), "{pin:?}");
    }

    /// A dog's hip joint can lie by the floor and a strap below it. Neither is something the body stands on.
    #[test]
    fn only_skin_of_the_body_meets_the_floor() {
        let skel = chain(&[
            ("root", None, Vec3::ZERO),
            ("pelvis", Some(0), Vec3::new(0.0, -0.02, 0.0)),
            ("spine_01", Some(1), Vec3::new(0.0, 0.6, 0.1)),
            ("head", Some(2), Vec3::new(0.0, 0.2, 0.3)),
            ("jess_l_01", Some(2), Vec3::new(0.0, -0.5, 0.0)),
        ]);
        let skin = |y: f32| vec![Vec3::new(0.0, y, 0.0)];
        let hulls = vec![Vec::new(), Vec::new(), skin(-0.55), skin(-0.1), skin(-0.3)];
        let rest = skel.rest_pose();
        let lift = |p: &[Transform]| (p[1].translation - rest[1].translation).y;
        assert!(lift(&enforce_floor_collision(&skel, &rest, Some(&hulls), 0.0, false, false)).abs() < 1e-5);
        assert!((lift(&drop_body_to_floor(&skel, &rest, Some(&hulls), 0.0)) + 0.03).abs() < 1e-4);
        // The strap lies down on the floor by itself.
        let laid = enforce_floor_collision(&skel, &rest, Some(&hulls), 0.0, true, false);
        assert!(laid[4].rotation.angle_between(rest[4].rotation) > 0.1 && laid[3].rotation == rest[3].rotation);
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
    fn a_cape_does_not_say_where_the_spine_points() {
        let skel = chain(&[
            ("pelvis", None, Vec3::Y),
            ("spine_01", Some(0), Vec3::Y * 0.2),
            ("spine_02", Some(1), Vec3::Y * 0.2),
            ("cape_01", Some(1), Vec3::new(0.0, 0.1, -0.3)),
            ("cape_02", Some(3), Vec3::Y * -0.4),
        ]);
        let rest = skel.rest_pose();
        let out = align_bone_with_parent(&skel, &rest, 1);
        assert!(out[1].rotation.angle_between(rest[1].rotation) < 1e-3, "a straight back was turned to {}", out[1].rotation);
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
            fbx_frames: false,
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
        assert!(keyed.frames >= 10 && keyed.warning().is_none());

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
            fbx_frames: false,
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
    fn floor_contact_at_the_hand_does_not_turn_the_spine() {
        let skel = crate::ik::tests::humanoid_skeleton();
        let rest = skel.rest_pose();
        let mut hulls = vec![Vec::new(); rest.len()];
        hulls[15].push(Vec3::new(-1.6, 0.0, 0.0));
        let fixed = enforce_floor_collision(&skel, &rest, Some(&hulls), 0.0, true, false);
        assert_eq!(&fixed[3..=7], &rest[3..=7]);
        assert_ne!(&fixed[13..=15], &rest[13..=15]);
    }

    #[test]
    fn floor_collision_clamps_limb_and_lifts_prone_body() {
        let skel = Skeleton {
            fbx_frames: false,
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
            fbx_frames: false,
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
            fbx_frames: false,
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
            fbx_frames: false,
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
            min_y = bone_lowest_world_point(i, world_after[i], Some(&hulls)).map_or(min_y, |p| min_y.min(p.y));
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
                bone_lowest_world_point(i, world_lifted[i], Some(&hulls)).map_or(lifted_min_y, |p| lifted_min_y.min(p.y));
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
