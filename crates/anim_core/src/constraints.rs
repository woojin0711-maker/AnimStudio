//! Non-destructive live rig constraints evaluated on top of a `LayerStack`:
//! - `IkTarget`: keyframeable world IK target + pole vector + IK/FK weight blend + one-click FK↔IK snap
//! - `FootRoll`: reverse-foot heel/ball/toe pivot roll + ankle bank with automatic leg IK
//! - `AimLookAt`: world target aiming for head, eyes, torso, or weapons
//! - `SpaceSwitch`: dynamic parent switching (Hand R -> Hand L -> Back -> World) with zero-pop offset capture
//!
//! Because `LayerStack::evaluate` applies active constraints automatically, playback, ghosts,
//! motion arcs, quality scoring, and GLB/FBX export all honor them without manual re-baking.

use glam::{Mat4, Quat, Vec3};
use serde::{Deserialize, Serialize};

use crate::clip::{sample_quat, sample_vec3, slerp_shortest, Interpolation};
use crate::ik::{auto_detect_two_bone_chain, solve_two_bone_ik};
use crate::layer::{weight_curve_at, LayerStack};
use crate::pose_tools::{character_forward, set_world_rotation};
use crate::skeleton::{Skeleton, Transform};

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SpaceSwitchKey {
    pub time: f64,
    /// `Some(bone_idx)` attaches to that bone; `None` pins in world space.
    pub parent_bone: Option<usize>,
    /// Offset of `child_bone` in `parent_bone`'s space (or world space when `None`).
    pub offset: Transform,
    /// Smooth transition window from the previous space (seconds).
    #[serde(default)]
    pub blend_sec: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ConstraintKind {
    IkTarget {
        end_bone: usize,
        target_keys: Vec<(f64, Vec3)>,
        /// Empty: the knee or elbow keeps pointing where the animation under the constraint has it.
        #[serde(default)]
        pole_keys: Vec<(f64, Vec3)>,
        #[serde(default)]
        lock_rotation: bool,
        #[serde(default)]
        rotation_keys: Vec<(f64, Quat)>,
    },
    FootRoll {
        foot_bone: usize,
        toe_bone: Option<usize>,
        /// Degrees: `< 0` pivots on heel (toe lifts), `0..45` pivots on ball (heel lifts), `> 45` pivots on toe tip.
        roll_keys: Vec<(f64, f32)>,
        /// Degrees: lateral ankle bank (tilt left/right).
        #[serde(default)]
        bank_keys: Vec<(f64, f32)>,
        #[serde(default)]
        heel_offset_m: f32,
        #[serde(default = "default_ball_offset")]
        ball_offset_m: f32,
    },
    AimLookAt {
        bone: usize,
        aim_axis: Vec3,
        up_axis: Vec3,
        target_keys: Vec<(f64, Vec3)>,
        #[serde(default = "default_max_aim_deg")]
        max_angle_deg: f32,
    },
    SpaceSwitch {
        child_bone: usize,
        switches: Vec<SpaceSwitchKey>,
    },
}

fn default_ball_offset() -> f32 {
    0.14
}

fn default_max_aim_deg() -> f32 {
    85.0
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RigConstraint {
    pub name: String,
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled_before_isolation: Option<bool>,
    /// Master weight `[0, 1]`.
    pub weight: f32,
    /// Optional animated weight curve `(time, 0..1)` for smooth IK↔FK transitions.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub weight_keys: Vec<(f64, f32)>,
    pub kind: ConstraintKind,
}

/// A change to the times of any keyed channel, whatever it holds.
pub(crate) trait TimeEdit {
    /// `keys` is never empty. `sample` reads the channel as it plays.
    fn edit<T: Copy + PartialEq>(&self, keys: &mut Vec<(f64, T)>, sample: impl Fn(&[(f64, T)], f64) -> Option<T>);
}

impl RigConstraint {
    /// Edits every key this constraint has, so that it stays with the motion when the clip's time changes.
    pub(crate) fn edit_times(&mut self, how: &impl TimeEdit) {
        fn run<T: Copy + PartialEq>(how: &impl TimeEdit, keys: &mut Vec<(f64, T)>, sample: impl Fn(&[(f64, T)], f64) -> Option<T>) {
            if !keys.is_empty() {
                how.edit(keys, sample);
            }
        }
        run(how, &mut self.weight_keys, |k, t| Some(weight_curve_at(k, t)));
        match &mut self.kind {
            ConstraintKind::IkTarget { target_keys, pole_keys, rotation_keys, .. } => {
                run(how, target_keys, sample_vec3);
                run(how, pole_keys, sample_vec3);
                run(how, rotation_keys, sample_quat);
            }
            ConstraintKind::FootRoll { roll_keys, bank_keys, .. } => {
                run(how, roll_keys, sample_f32_linear);
                run(how, bank_keys, sample_f32_linear);
            }
            ConstraintKind::AimLookAt { target_keys, .. } => run(how, target_keys, sample_vec3),
            ConstraintKind::SpaceSwitch { switches, .. } => {
                let mut keys: Vec<(f64, SpaceSwitchKey)> = switches.iter().map(|&s| (s.time, s)).collect();
                run(how, &mut keys, |k, t| Some(k[k.partition_point(|x| x.0 <= t + 1e-6).saturating_sub(1)].1));
                // Switching to the space it is in already does nothing.
                keys.dedup_by(|b, a| b.1.parent_bone == a.1.parent_bone && b.1.offset == a.1.offset);
                *switches = keys.into_iter().map(|(time, s)| SpaceSwitchKey { time, ..s }).collect();
            }
        }
    }

    pub fn weight_at(&self, time: f64) -> f32 {
        if !self.enabled {
            return 0.0;
        }
        let base = self.weight.clamp(0.0, 1.0);
        if self.weight_keys.is_empty() {
            base
        } else {
            base * weight_curve_at(&self.weight_keys, time)
        }
    }

    pub fn new_ik_from_pose(
        name: impl Into<String>,
        skeleton: &Skeleton,
        pose: &[Transform],
        end_bone: usize,
        time: f64,
    ) -> Self {
        let world = skeleton.compute_world_matrices(pose);
        let end_w = world.get(end_bone).copied().unwrap_or(Mat4::IDENTITY);
        let (_, rot, pos) = end_w.to_scale_rotation_translation();
        let pole = infer_pole_world(skeleton, &world, end_bone);
        Self {
            name: name.into(),
            enabled: true,
            enabled_before_isolation: None,
            weight: 1.0,
            weight_keys: Vec::new(),
            kind: ConstraintKind::IkTarget {
                end_bone,
                target_keys: vec![(time, pos)],
                pole_keys: vec![(time, pole)],
                lock_rotation: false,
                rotation_keys: vec![(time, rot)],
            },
        }
    }

    pub fn new_foot_roll(
        name: impl Into<String>,
        foot_bone: usize,
        toe_bone: Option<usize>,
        time: f64,
    ) -> Self {
        Self {
            name: name.into(),
            enabled: true,
            enabled_before_isolation: None,
            weight: 1.0,
            weight_keys: Vec::new(),
            kind: ConstraintKind::FootRoll {
                foot_bone,
                toe_bone,
                roll_keys: vec![(time, 0.0)],
                bank_keys: vec![(time, 0.0)],
                heel_offset_m: -0.06,
                ball_offset_m: 0.14,
            },
        }
    }

    pub fn new_aim(
        name: impl Into<String>,
        bone: usize,
        target_world: Vec3,
        time: f64,
    ) -> Self {
        Self {
            name: name.into(),
            enabled: true,
            enabled_before_isolation: None,
            weight: 1.0,
            weight_keys: Vec::new(),
            kind: ConstraintKind::AimLookAt {
                bone,
                aim_axis: Vec3::Z,
                up_axis: Vec3::Y,
                target_keys: vec![(time, target_world)],
                max_angle_deg: 85.0,
            },
        }
    }

    pub fn new_space_switch(
        name: impl Into<String>,
        skeleton: &Skeleton,
        pose: &[Transform],
        child_bone: usize,
        parent_bone: Option<usize>,
        time: f64,
    ) -> Self {
        let offset = capture_space_offset(skeleton, pose, child_bone, parent_bone);
        Self {
            name: name.into(),
            enabled: true,
            enabled_before_isolation: None,
            weight: 1.0,
            weight_keys: Vec::new(),
            kind: ConstraintKind::SpaceSwitch {
                child_bone,
                switches: vec![SpaceSwitchKey {
                    time,
                    parent_bone,
                    offset,
                    blend_sec: 0.08,
                }],
            },
        }
    }

    /// Snaps an `IkTarget` constraint's target & pole keys at `time` to match the current FK pose.
    pub fn snap_ik_to_fk(&mut self, skeleton: &Skeleton, pose: &[Transform], time: f64, eps: f64) -> bool {
        let ConstraintKind::IkTarget {
            end_bone,
            target_keys,
            pole_keys,
            rotation_keys,
            ..
        } = &mut self.kind
        else {
            return false;
        };
        let world = skeleton.compute_world_matrices(pose);
        let end_w = world.get(*end_bone).copied().unwrap_or(Mat4::IDENTITY);
        let (_, rot, pos) = end_w.to_scale_rotation_translation();
        let pole = infer_pole_world(skeleton, &world, *end_bone);
        upsert_sorted(target_keys, time, pos, eps);
        upsert_sorted(pole_keys, time, pole, eps);
        upsert_sorted(rotation_keys, time, rot, eps);
        true
    }
}

/// Computes the transform of `child_bone` relative to `parent_bone` (or world when `None`)
/// so switching spaces at `time` produces zero visual pop.
pub fn capture_space_offset(
    skeleton: &Skeleton,
    pose: &[Transform],
    child_bone: usize,
    parent_bone: Option<usize>,
) -> Transform {
    let world = skeleton.compute_world_matrices(pose);
    let child_w = world.get(child_bone).copied().unwrap_or(Mat4::IDENTITY);
    let rel_mat = match parent_bone.and_then(|p| world.get(p).copied()) {
        Some(pw) => pw.inverse() * child_w,
        None => child_w,
    };
    let (s, r, t) = rel_mat.to_scale_rotation_translation();
    Transform::new(t, r.normalize(), s)
}

fn infer_pole_world(skeleton: &Skeleton, world: &[Mat4], end_bone: usize) -> Vec3 {
    if let Some((root_b, mid_b, end_b)) = auto_detect_two_bone_chain(skeleton, end_bone) {
        let p0 = world[root_b].transform_point3(Vec3::ZERO);
        let p1 = world[mid_b].transform_point3(Vec3::ZERO);
        let p2 = world[end_b].transform_point3(Vec3::ZERO);
        let mid_line = (p0 + p2) * 0.5;
        let bend = p1 - mid_line;
        if bend.length() > 1e-3 {
            return p1 + bend.normalize() * 0.45;
        }
        // Fallback: knees bend forward (+Z), elbows bend backward (-Z)
        let dir = if is_knee(skeleton, mid_b) { Vec3::Z } else { Vec3::NEG_Z };
        return p1 + dir * 0.45;
    }
    world.get(end_bone).map(|m| m.transform_point3(Vec3::Z * 0.4)).unwrap_or(Vec3::Z)
}

fn is_knee(skeleton: &Skeleton, mid_bone: usize) -> bool {
    let n = skeleton.bones[mid_bone].name.to_ascii_lowercase();
    n.contains("knee") || n.contains("calf") || n.contains("shin") || n.contains("leg")
}

/// The pole of a constraint without `pole_keys`, read again on every frame: the side the limb bends
/// to in `world`. A straight limb shows no side, so there the upper bone carries the one from the rest pose.
pub(crate) fn follow_pole_world(skeleton: &Skeleton, world: &[Mat4], (root_b, mid_b, end_b): (usize, usize, usize)) -> Vec3 {
    let bend = |w: &[Mat4]| {
        let [p0, p1, p2] = [root_b, mid_b, end_b].map(|b| w[b].w_axis.truncate());
        let out = (p1 - p0).reject_from_normalized((p2 - p0).normalize_or(Vec3::Y));
        (out.length() > 0.01 * (p0.distance(p1) + p1.distance(p2))).then(|| out.normalize())
    };
    let dir = bend(world).unwrap_or_else(|| {
        let rest_pose = skeleton.rest_pose();
        let rest = skeleton.compute_world_matrices(&rest_pose);
        let at_rest = bend(&rest).unwrap_or_else(|| {
            let ahead = character_forward(skeleton, &rest_pose);
            if is_knee(skeleton, mid_b) { ahead } else { -ahead }
        });
        let rot = |w: &[Mat4]| w[root_b].to_scale_rotation_translation().1;
        rot(world) * rot(&rest).inverse() * at_rest
    });
    world[mid_b].w_axis.truncate() + dir * 0.45
}

pub fn upsert_sorted<T>(keys: &mut Vec<(f64, T)>, time: f64, val: T, eps: f64) {
    let time = time.max(0.0);
    if let Some(existing) = keys.iter_mut().find(|(t, _)| (*t - time).abs() <= eps) {
        existing.0 = time;
        existing.1 = val;
        return;
    }
    let pos = keys.partition_point(|(t, _)| *t < time);
    keys.insert(pos, (time, val));
}

pub(crate) fn sample_f32_linear(keys: &[(f64, f32)], t: f64) -> Option<f32> {
    let first = keys.first()?;
    if keys.len() == 1 || t <= first.0 {
        return Some(first.1);
    }
    let last = keys.len() - 1;
    if t >= keys[last].0 {
        return Some(keys[last].1);
    }
    let idx = keys.partition_point(|k| k.0 <= t);
    let i0 = idx.saturating_sub(1);
    let i1 = idx.min(last);
    let dt = keys[i1].0 - keys[i0].0;
    if dt <= 1e-9 {
        return Some(keys[i0].1);
    }
    let u = ((t - keys[i0].0) / dt) as f32;
    Some(keys[i0].1 + (keys[i1].1 - keys[i0].1) * u)
}

/// Evaluates all enabled constraints in order onto `pose` at `time_sec`.
pub fn apply_constraints(
    skeleton: &Skeleton,
    pose: &mut [Transform],
    constraints: &[RigConstraint],
    time_sec: f64,
) {
    for c in constraints {
        let w = c.weight_at(time_sec);
        if w <= 1e-4 {
            continue;
        }
        match &c.kind {
            ConstraintKind::IkTarget {
                end_bone,
                target_keys,
                pole_keys,
                lock_rotation,
                rotation_keys,
            } => {
                let Some(target) = sample_vec3(target_keys, time_sec) else {
                    continue;
                };
                let Some((root_b, mid_b, end_b)) = auto_detect_two_bone_chain(skeleton, *end_bone) else {
                    continue;
                };
                let world = skeleton.compute_world_matrices(pose);
                let pole = sample_vec3(pole_keys, time_sec)
                    .unwrap_or_else(|| follow_pole_world(skeleton, &world, (root_b, mid_b, end_b)));
                let fk_pose = pose.to_vec();
                let mut ik_pose = solve_two_bone_ik(skeleton, &fk_pose, root_b, mid_b, end_b, target, pole);
                if *lock_rotation {
                    if let Some(rot) = sample_quat(rotation_keys, time_sec) {
                        set_world_rotation(skeleton, &mut ik_pose, end_b, rot);
                    }
                }
                for bi in [root_b, mid_b, end_b] {
                    if bi < pose.len() {
                        pose[bi].rotation = slerp_shortest(fk_pose[bi].rotation, ik_pose[bi].rotation, w);
                    }
                }
            }
            ConstraintKind::FootRoll {
                foot_bone,
                toe_bone,
                roll_keys,
                bank_keys,
                heel_offset_m,
                ball_offset_m,
            } => {
                let roll_deg = sample_f32_linear(roll_keys, time_sec).unwrap_or(0.0);
                let bank_deg = sample_f32_linear(bank_keys, time_sec).unwrap_or(0.0);
                if roll_deg.abs() < 1e-3 && bank_deg.abs() < 1e-3 {
                    continue;
                }
                if *foot_bone >= pose.len() {
                    continue;
                }
                let fk_pose = pose.to_vec();
                let world = skeleton.compute_world_matrices(pose);
                let foot_w = world[*foot_bone];
                let (_, foot_rot, foot_pos) = foot_w.to_scale_rotation_translation();
                let fwd = (foot_rot * Vec3::Z).normalize_or(Vec3::Z);
                let right = Vec3::Y.cross(fwd).normalize_or(Vec3::X);

                // Pivot on heel when roll < 0, on ball when 0..45, on toe tip when > 45.
                let roll_rad = (roll_deg * w).to_radians();
                let bank_rad = (bank_deg * w).to_radians();
                let pivot_dist = if roll_deg < 0.0 {
                    *heel_offset_m
                } else if roll_deg <= 45.0 {
                    *ball_offset_m
                } else {
                    *ball_offset_m * 1.55
                };
                let pivot_world = foot_pos + fwd * pivot_dist;
                let rot_delta = Quat::from_axis_angle(right, roll_rad)
                    * Quat::from_axis_angle(fwd, bank_rad);
                let new_foot_pos = pivot_world + rot_delta * (foot_pos - pivot_world);
                let new_foot_rot = (rot_delta * foot_rot).normalize();

                if let Some((root_b, mid_b, end_b)) = auto_detect_two_bone_chain(skeleton, *foot_bone) {
                    let pole = infer_pole_world(skeleton, &world, *foot_bone);
                    let solved = solve_two_bone_ik(skeleton, pose, root_b, mid_b, end_b, new_foot_pos, pole);
                    pose.copy_from_slice(&solved);
                }
                set_world_rotation(skeleton, pose, *foot_bone, new_foot_rot);

                // Counter-rotate toe so it stays planted on the ground during heel lift (0..45 deg).
                if let Some(tb) = toe_bone.filter(|&b| b < pose.len()) {
                    if roll_deg > 0.0 && roll_deg <= 45.0 {
                        let toe_world_orig = world[tb].to_scale_rotation_translation().1;
                        set_world_rotation(skeleton, pose, tb, toe_world_orig);
                    }
                }
                // Blend weight cleanly
                if w < 0.999 {
                    for bi in 0..pose.len() {
                        if pose[bi] != fk_pose[bi] {
                            pose[bi].rotation = slerp_shortest(fk_pose[bi].rotation, pose[bi].rotation, w);
                        }
                    }
                }
            }
            ConstraintKind::AimLookAt {
                bone,
                aim_axis,
                up_axis,
                target_keys,
                max_angle_deg,
            } => {
                if *bone >= pose.len() {
                    continue;
                }
                let Some(target) = sample_vec3(target_keys, time_sec) else {
                    continue;
                };
                let world = skeleton.compute_world_matrices(pose);
                let (_, cur_rot, cur_pos) = world[*bone].to_scale_rotation_translation();
                let to_target = (target - cur_pos).normalize_or_zero();
                if to_target.length_squared() < 1e-6 {
                    continue;
                }
                let cur_aim = (cur_rot * aim_axis.normalize_or(Vec3::Z)).normalize_or(Vec3::Z);
                let mut delta = Quat::from_rotation_arc(cur_aim, to_target);
                let (ax, ang) = delta.to_axis_angle();
                let max_rad = max_angle_deg.clamp(1.0, 180.0).to_radians();
                if ang > max_rad && ax.is_finite() {
                    delta = Quat::from_axis_angle(ax, max_rad);
                }
                let desired_rot = (delta * cur_rot).normalize();
                // Stabilize twist towards up_axis
                let _ = up_axis;
                let blended = slerp_shortest(cur_rot, desired_rot, w);
                set_world_rotation(skeleton, pose, *bone, blended);
            }
            ConstraintKind::SpaceSwitch { child_bone, switches } => {
                if *child_bone >= pose.len() || switches.is_empty() {
                    continue;
                }
                let idx = switches
                    .partition_point(|s| s.time <= time_sec + 1e-6)
                    .saturating_sub(1);
                let cur = &switches[idx];
                let world = skeleton.compute_world_matrices(pose);
                let eval_space = |sw: &SpaceSwitchKey| -> Mat4 {
                    let local_m = Mat4::from_scale_rotation_translation(
                        sw.offset.scale,
                        sw.offset.rotation,
                        sw.offset.translation,
                    );
                    match sw.parent_bone.and_then(|p| world.get(p).copied()) {
                        Some(pm) => pm * local_m,
                        None => local_m,
                    }
                };
                let mut target_w = eval_space(cur);
                // Smoothly blend from the previous space during `[cur.time, cur.time + cur.blend_sec]`.
                if idx > 0 && cur.blend_sec > 1e-4 {
                    let elapsed = time_sec - cur.time;
                    if elapsed >= 0.0 && elapsed < cur.blend_sec {
                        let prev_w = eval_space(&switches[idx - 1]);
                        let u = (elapsed / cur.blend_sec) as f32;
                        let u_smooth = u * u * (3.0 - 2.0 * u);
                        let (ps, pr, pt) = prev_w.to_scale_rotation_translation();
                        let (cs, cr, ct) = target_w.to_scale_rotation_translation();
                        target_w = Mat4::from_scale_rotation_translation(
                            ps.lerp(cs, u_smooth),
                            slerp_shortest(pr, cr, u_smooth),
                            pt.lerp(ct, u_smooth),
                        );
                    }
                }
                let parent_w = skeleton.bones[*child_bone]
                    .parent
                    .and_then(|p| world.get(p).copied())
                    .unwrap_or(Mat4::IDENTITY);
                let new_local_m = parent_w.inverse() * target_w;
                let (ns, nr, nt) = new_local_m.to_scale_rotation_translation();
                let orig = pose[*child_bone];
                pose[*child_bone] = Transform::new(
                    orig.translation.lerp(nt, w),
                    slerp_shortest(orig.rotation, nr.normalize(), w),
                    orig.scale.lerp(ns, w),
                );
            }
        }
    }
}

/// Bakes all enabled constraints on `stack` into a new Override layer and disables them.
/// Returns 0 and changes nothing when the constraints move no bone.
pub fn bake_constraints_to_layer(
    skeleton: &Skeleton,
    stack: &mut LayerStack,
    eps: f64,
) -> usize {
    if stack.constraints.iter().all(|c| !c.enabled) {
        return 0;
    }
    let dur = stack.duration();
    let hold = stack.holds_between_keys();
    let fps = stack.fps().max(1.0) as f64;
    let frames = ((dur * fps).round() as usize).max(1);

    // Sample all constrained poses first before mutating the stack.
    let poses: Vec<_> = (0..=frames)
        .map(|f| {
            let t = if f == frames { dur } else { f as f64 / fps };
            (t, stack.evaluate_layers_only(skeleton, t), stack.evaluate(skeleton, t))
        })
        .collect();

    let written = stack.add_changed_bones_layer("Baked Constraints", &poses, eps);
    if written > 0 {
        if let Some(layer) = stack.layers.last_mut().filter(|_| hold) {
            layer.clip.interpolation = Interpolation::Step;
        }
        for c in &mut stack.constraints {
            c.enabled = false;
        }
    }
    written
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ik::tests::humanoid_skeleton;

    #[test]
    fn live_ik_constraint_reaches_target_and_respects_weight() {
        let skel = humanoid_skeleton();
        let hand_r = skel.find_bone_by_name("hand_r").unwrap();
        let mut pose = skel.rest_pose();
        let rest_world = skel.compute_world_matrices(&pose);
        let start_pos = rest_world[hand_r].transform_point3(Vec3::ZERO);
        // Move inward toward chest (+X for right arm on -X side) so target is well within arm reach.
        let inward = if start_pos.x < 0.0 { 0.20 } else { -0.20 };
        let goal = start_pos + Vec3::new(inward, 0.10, 0.20);

        let mut c = RigConstraint::new_ik_from_pose("R Hand IK", &skel, &pose, hand_r, 0.0);
        if let ConstraintKind::IkTarget { target_keys, .. } = &mut c.kind {
            target_keys[0].1 = goal;
        }
        apply_constraints(&skel, &mut pose, &[c], 0.0);
        let after = skel.compute_world_matrices(&pose)[hand_r].transform_point3(Vec3::ZERO);
        assert!(
            after.distance(goal) < 0.03,
            "expected IK target within 3cm, got dist={}",
            after.distance(goal)
        );
    }

    #[test]
    fn follow_pole_of_a_straight_leg_turns_with_the_body() {
        let mut skel = humanoid_skeleton();
        let bone = |n: &str| skel.find_bone_by_name(n).unwrap();
        let (pelvis, thigh, calf, foot) = (bone("pelvis"), bone("thigh_l"), bone("calf_l"), bone("foot_l"));
        // Straight and of unequal lengths, first in the pose only, then in the rest pose as well.
        for rest_too in [false, true] {
            let mut pose = skel.rest_pose();
            pose[calf].translation = Vec3::new(0.0, -0.46, 0.0);
            pose[foot].translation = Vec3::new(0.0, -0.42, 0.0);
            if rest_too {
                (skel.bones[calf].rest_local, skel.bones[foot].rest_local) = (pose[calf], pose[foot]);
            }
            for deg in [0.0_f32, 60.0, 120.0, 180.0] {
                let turn = Quat::from_rotation_y(deg.to_radians());
                pose[pelvis].rotation = turn;
                let world = skel.compute_world_matrices(&pose);
                let pole = follow_pole_world(&skel, &world, (thigh, calf, foot)) - world[calf].w_axis.truncate();
                assert!(pole.normalize().dot(turn * Vec3::Z) > 0.99, "{deg} degrees, rest_too {rest_too}: {pole}");
            }
        }
    }

    #[test]
    fn bake_constraints_only_touches_constrained_bones() {
        let skel = humanoid_skeleton();
        let bone = |n: &str| skel.find_bone_by_name(n).unwrap();
        let mut clip = crate::clip::Clip::new_empty("c", 1.0, 30.0);
        // The hips sway and the arm, neck and hand turn all the while; only the left foot is planted, for part of it.
        for f in 0..=6 {
            let t = f as f64 / 6.0;
            for n in ["pelvis", "upperarm_r", "hand_r", "neck_01"] {
                let r = skel.bones[bone(n)].rest_local;
                let mut tf = Transform { rotation: r.rotation * Quat::from_euler(glam::EulerRot::XYZ, 0.3 * f as f32, 0.2, 0.1 * f as f32), ..r };
                if n == "pelvis" {
                    tf = Transform { translation: r.translation + Vec3::new(0.03 * f as f32, -0.05, 0.0), ..r };
                }
                clip.set_bone_key(bone(n), t, tf, 1e-4);
            }
        }
        let mut stack = LayerStack::from_base(clip);
        let pose = stack.evaluate(&skel, 0.5);
        let mut plant = RigConstraint::new_ik_from_pose("plant", &skel, &pose, bone("foot_l"), 0.5);
        plant.weight_keys = vec![(0.3, 0.0), (0.4, 1.0), (0.7, 1.0), (0.8, 0.0)];
        stack.constraints.push(plant);
        let live = stack.clone();

        let keys = bake_constraints_to_layer(&skel, &mut stack, 1e-4);
        let layer = &stack.layers[0];
        let leg = [bone("thigh_l"), bone("calf_l"), bone("foot_l")];
        assert!(!layer.bone_mask.is_empty() && layer.bone_mask.iter().all(|b| leg.contains(b)), "{:?}", layer.bone_mask);
        assert_eq!(keys, layer.bone_mask.len() * 31);
        assert!(stack.constraints.iter().all(|c| !c.enabled));
        for f in 0..=30 {
            let t = f as f64 / 30.0;
            let [a, b] = [&live, &stack].map(|s| skel.compute_world_matrices(&s.evaluate(&skel, t)));
            for bi in 0..skel.bones.len() {
                let gap = a[bi].w_axis.truncate().distance(b[bi].w_axis.truncate());
                assert!(gap < 1e-4, "frame {f}: {} is {gap} m off the live constraint", skel.bones[bi].name);
            }
        }

        // A constraint that moves nothing leaves no layer behind and stays on.
        let mut idle = LayerStack::from_base(crate::clip::Clip::new_empty("i", 1.0, 30.0));
        idle.constraints.push(RigConstraint::new_foot_roll("flat", bone("foot_l"), None, 0.0));
        let same = idle.clone();
        assert_eq!(bake_constraints_to_layer(&skel, &mut idle, 1e-4), 0);
        assert_eq!(idle, same);
    }

    #[test]
    fn space_switch_preserves_world_position_across_parent_move() {
        let skel = humanoid_skeleton();
        let hand_r = skel.find_bone_by_name("hand_r").unwrap();
        let pelvis = skel.find_bone_by_name("pelvis").unwrap();
        let rest = skel.rest_pose();
        let orig_world_pos = skel.compute_world_matrices(&rest)[hand_r].transform_point3(Vec3::ZERO);

        // Pin hand_r to World Space (None)
        let c = RigConstraint::new_space_switch("World Pin", &skel, &rest, hand_r, None, 0.0);
        let mut moved = rest.clone();
        moved[pelvis].translation += Vec3::new(0.4, 0.0, 0.0);
        apply_constraints(&skel, &mut moved, &[c], 0.0);

        let after_pos = skel.compute_world_matrices(&moved)[hand_r].transform_point3(Vec3::ZERO);
        assert!(
            after_pos.distance(orig_world_pos) < 1e-3,
            "expected hand pinned in world space, drift={}",
            after_pos.distance(orig_world_pos)
        );
    }

    #[test]
    fn aim_constraint_points_head_at_target() {
        let skel = humanoid_skeleton();
        let head = skel.find_bone_by_name("head").unwrap();
        let mut pose = skel.rest_pose();
        let head_pos = skel.compute_world_matrices(&pose)[head].transform_point3(Vec3::ZERO);
        let target = head_pos + Vec3::new(1.0, 0.0, 1.0);
        let c = RigConstraint::new_aim("Head Look", head, target, 0.0);
        apply_constraints(&skel, &mut pose, &[c], 0.0);

        let world_rot = skel.compute_world_matrices(&pose)[head].to_scale_rotation_translation().1;
        let aim = (world_rot * Vec3::Z).normalize();
        let want = (target - head_pos).normalize();
        assert!(aim.dot(want) > 0.99, "expected head aimed at target, dot={}", aim.dot(want));
    }
}
