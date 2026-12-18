use std::collections::BTreeMap;
use std::sync::RwLock;

use glam::{EulerRot, Mat3, Mat4, Quat, Vec3};
use serde::{Deserialize, Serialize};

use crate::skeleton::{Skeleton, Transform};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum KinematicMode {
    Fk,
    Ik,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum BodyPartGroup {
    Torso,
    LeftArm,
    RightArm,
    LeftLeg,
    RightLeg,
    Head,
    Other,
}

impl BodyPartGroup {
    pub const ALL_MAIN: [BodyPartGroup; 6] = [
        BodyPartGroup::Torso,
        BodyPartGroup::LeftArm,
        BodyPartGroup::RightArm,
        BodyPartGroup::LeftLeg,
        BodyPartGroup::RightLeg,
        BodyPartGroup::Head,
    ];

    pub fn label_ko(self) -> &'static str {
        match self {
            BodyPartGroup::Torso => "몸통(Torso)",
            BodyPartGroup::LeftArm => "왼팔(L.Arm)",
            BodyPartGroup::RightArm => "오른팔(R.Arm)",
            BodyPartGroup::LeftLeg => "왼다리(L.Leg)",
            BodyPartGroup::RightLeg => "오른다리(R.Leg)",
            BodyPartGroup::Head => "머리/목(Head)",
            BodyPartGroup::Other => "기타(Other)",
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            BodyPartGroup::Torso => "몸통",
            BodyPartGroup::LeftArm => "왼팔",
            BodyPartGroup::RightArm => "오른팔",
            BodyPartGroup::LeftLeg => "왼다리",
            BodyPartGroup::RightLeg => "오른다리",
            BodyPartGroup::Head => "머리",
            BodyPartGroup::Other => "기타",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PartKinematicConfig {
    pub torso: KinematicMode,
    pub left_arm: KinematicMode,
    pub right_arm: KinematicMode,
    pub left_leg: KinematicMode,
    pub right_leg: KinematicMode,
    pub head: KinematicMode,
    pub other: KinematicMode,
    pub bone_overrides: BTreeMap<usize, KinematicMode>,
    pub pin_left_hand: bool,
    pub pin_right_hand: bool,
    pub pin_left_foot: bool,
    pub pin_right_foot: bool,
    pub full_body_pull: bool,
    pub body_pull_strength: f32,
    pub apply_limits: bool,
    /// Move drags translate the grabbed bones themselves, ignoring FK/IK. Any FK/IK switch turns it off.
    #[serde(default)]
    pub free_move: bool,
}

impl Default for PartKinematicConfig {
    fn default() -> Self {
        Self {
            torso: KinematicMode::Fk,
            left_arm: KinematicMode::Fk,
            right_arm: KinematicMode::Fk,
            left_leg: KinematicMode::Fk,
            right_leg: KinematicMode::Fk,
            head: KinematicMode::Fk,
            other: KinematicMode::Fk,
            bone_overrides: BTreeMap::new(),
            pin_left_hand: false,
            pin_right_hand: false,
            pin_left_foot: false,
            pin_right_foot: false,
            full_body_pull: true,
            body_pull_strength: 1.0,
            apply_limits: true,
            free_move: false,
        }
    }
}

impl PartKinematicConfig {
    pub fn set_all(&mut self, mode: KinematicMode) {
        self.free_move = false;
        self.torso = mode;
        self.left_arm = mode;
        self.right_arm = mode;
        self.left_leg = mode;
        self.right_leg = mode;
        self.head = mode;
        self.other = mode;
        self.bone_overrides.clear();
    }

    pub fn mode_for_group(&self, group: BodyPartGroup) -> KinematicMode {
        match group {
            BodyPartGroup::Torso => self.torso,
            BodyPartGroup::LeftArm => self.left_arm,
            BodyPartGroup::RightArm => self.right_arm,
            BodyPartGroup::LeftLeg => self.left_leg,
            BodyPartGroup::RightLeg => self.right_leg,
            BodyPartGroup::Head => self.head,
            BodyPartGroup::Other => self.other,
        }
    }

    pub fn set_group_mode(&mut self, group: BodyPartGroup, mode: KinematicMode) {
        self.free_move = false;
        match group {
            BodyPartGroup::Torso => self.torso = mode,
            BodyPartGroup::LeftArm => self.left_arm = mode,
            BodyPartGroup::RightArm => self.right_arm = mode,
            BodyPartGroup::LeftLeg => self.left_leg = mode,
            BodyPartGroup::RightLeg => self.right_leg = mode,
            BodyPartGroup::Head => self.head = mode,
            BodyPartGroup::Other => self.other = mode,
        }
    }

    pub fn toggle_group_mode(&mut self, group: BodyPartGroup) -> KinematicMode {
        let next = match self.mode_for_group(group) {
            KinematicMode::Fk => KinematicMode::Ik,
            KinematicMode::Ik => KinematicMode::Fk,
        };
        self.set_group_mode(group, next);
        next
    }

    pub fn mode_for_bone(&self, skeleton: &Skeleton, bone_index: usize) -> KinematicMode {
        if let Some(&mode) = self.bone_overrides.get(&bone_index) {
            return mode;
        }
        self.mode_for_group(classify_bone_part(skeleton, bone_index))
    }

    pub fn any_ik_enabled(&self) -> bool {
        self.torso == KinematicMode::Ik
            || self.left_arm == KinematicMode::Ik
            || self.right_arm == KinematicMode::Ik
            || self.left_leg == KinematicMode::Ik
            || self.right_leg == KinematicMode::Ik
            || self.head == KinematicMode::Ik
            || self.other == KinematicMode::Ik
            || self.bone_overrides.values().any(|&m| m == KinematicMode::Ik)
    }

    pub fn all_ik_enabled(&self) -> bool {
        BodyPartGroup::ALL_MAIN
            .iter()
            .all(|&g| self.mode_for_group(g) == KinematicMode::Ik)
    }

    pub fn all_fk_enabled(&self) -> bool {
        BodyPartGroup::ALL_MAIN
            .iter()
            .all(|&g| self.mode_for_group(g) == KinematicMode::Fk)
            && self
                .bone_overrides
                .values()
                .all(|&m| m == KinematicMode::Fk)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LimbChain {
    pub clavicle: Option<usize>,
    pub upper: usize,
    pub lower: usize,
    pub end: usize,
    pub tip: Option<usize>,
}

#[derive(Debug, Clone, Default)]
pub struct HumanoidRigChains {
    pub pelvis: Option<usize>,
    pub spine_chain: Vec<usize>,
    pub neck_head_chain: Vec<usize>,
    pub left_arm: Option<LimbChain>,
    pub right_arm: Option<LimbChain>,
    pub left_leg: Option<LimbChain>,
    pub right_leg: Option<LimbChain>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct JointLimit {
    pub min_deg: Vec3,
    pub max_deg: Vec3,
}

pub fn infer_joint_limit(bone_name: &str) -> Option<JointLimit> {
    let n = bone_name.to_ascii_lowercase();
    if n.contains("knee") || n.contains("calf") || n.contains("shin") {
        // Both cross axes, as for the elbow: UE-style legs fold about the bone's Z, not its X.
        Some(JointLimit {
            min_deg: Vec3::new(-150.0, -15.0, -150.0),
            max_deg: Vec3::new(150.0, 15.0, 150.0),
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
            min_deg: Vec3::new(-135.0, -85.0, -135.0),
            max_deg: Vec3::new(135.0, 85.0, 135.0),
        })
    } else {
        None
    }
}

/// Per-bone joint limits the user set by hand, keyed by bone name. They replace the
/// name-based guess from [`infer_joint_limit`] everywhere a limit is applied (IK, ragdoll).
static JOINT_LIMIT_OVERRIDES: RwLock<BTreeMap<String, JointLimit>> = RwLock::new(BTreeMap::new());

/// Replaces every user override at once (used when a project is loaded).
pub fn set_joint_limit_overrides(overrides: BTreeMap<String, JointLimit>) {
    if let Ok(mut map) = JOINT_LIMIT_OVERRIDES.write() {
        *map = overrides;
    }
}

/// A copy of the current user overrides (used when a project is saved).
pub fn joint_limit_overrides() -> BTreeMap<String, JointLimit> {
    JOINT_LIMIT_OVERRIDES.read().map(|m| m.clone()).unwrap_or_default()
}

/// Sets (`Some`) or removes (`None`) the override for one bone.
pub fn set_joint_limit_override(bone_name: &str, limit: Option<JointLimit>) {
    if let Ok(mut map) = JOINT_LIMIT_OVERRIDES.write() {
        match limit {
            Some(lim) => {
                map.insert(bone_name.to_string(), lim);
            }
            None => {
                map.remove(bone_name);
            }
        }
    }
}

/// The limit to apply to a bone: the user's override when there is one, otherwise the guess
/// from its name.
pub fn joint_limit_for(bone_name: &str) -> Option<JointLimit> {
    if let Ok(map) = JOINT_LIMIT_OVERRIDES.read() {
        if let Some(lim) = map.get(bone_name) {
            return Some(*lim);
        }
    }
    infer_joint_limit(bone_name)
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

    // Knees only fold forward. With limits on and no explicit pole, keep the knee in front of
    // the hip-ankle line (the old fallback picked a sideways or backward bend for straight legs).
    let knee_forward = if apply_limits && pole_world.is_none() {
        knee_forward_hint(skeleton, &world0, root_b, mid_b, end_b)
    } else {
        None
    };

    let pole_hint = match pole_world {
        Some(pw) => pw - p0,
        None => {
            let cur_mid = p1 - p0;
            let ortho = cur_mid - dir_t * cur_mid.dot(dir_t);
            if ortho.length_squared() > 1e-6 {
                ortho
            } else if let Some(fwd) = knee_forward {
                fwd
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
    if let Some(fwd) = knee_forward {
        let f = fwd - dir_t * fwd.dot(dir_t);
        if f.length_squared() > 0.06 {
            let f = f.normalize();
            let along = perp.dot(f);
            if along < 0.0 {
                // Mirror the bend plane through the forward axis: same sideways splay, knee in front.
                perp = (perp - f * (2.0 * along)).normalize_or(f);
            }
        }
    }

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
        if let Some(lim) = joint_limit_for(&skeleton.bones[root_b].name) {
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
        if let Some(lim) = joint_limit_for(&skeleton.bones[mid_b].name) {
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
        // A perfectly straight chain whose target lies on its own line (in front of or behind
        // the root) never bends: every FABRIK pass projects the joints back onto that line.
        // Bend the inner joints a little first so the solver has a direction to fold in.
        let tgt_dir = (target_world - origin).normalize_or(Vec3::Y);
        if chain_is_collinear_with(&pts, tgt_dir, total_len) {
            let perp = fabrik_bend_hint(tgt_dir);
            let nudge = (total_len * 0.02).max(1e-3);
            for p in pts.iter_mut().take(chain.len() - 1).skip(1) {
                *p += perp * nudge;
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
        // A zero-length bone (helper sitting on its child) has no direction to aim:
        // leave its rotation alone instead of swinging it toward +Y.
        let cur_vec = next_p - cur_p;
        let goal_vec = pts[i + 1] - cur_p;
        if cur_vec.length_squared() < 1e-10 || goal_vec.length_squared() < 1e-10 {
            continue;
        }
        let cur_dir = cur_vec.normalize();
        let goal_dir = goal_vec.normalize();
        let dq = Quat::from_rotation_arc(cur_dir, goal_dir);
        let p_rot = parent_world_rot(skeleton, &world_now, cur_b);
        let mut new_rot = (p_rot.inverse() * dq * p_rot * pose[cur_b].rotation).normalize();
        if apply_limits {
            if let Some(lim) = joint_limit_for(&skeleton.bones[cur_b].name) {
                new_rot = clamp_local_rotation(new_rot, skeleton.bones[cur_b].rest_local.rotation, &lim);
            }
        }
        pose[cur_b].rotation = new_rot;
    }

    pose
}

/// Which way a leg's knee should point, for a two-bone leg chain: the rest-pose foot-to-toe
/// direction (flattened), turned with the hip's parent (usually the pelvis) since rest.
fn knee_forward_hint(
    skeleton: &Skeleton,
    world_now: &[Mat4],
    root_b: usize,
    mid_b: usize,
    end_b: usize,
) -> Option<Vec3> {
    let part = classify_bone_part(skeleton, mid_b);
    if !matches!(part, BodyPartGroup::LeftLeg | BodyPartGroup::RightLeg) {
        return None;
    }
    let toe = skeleton.bones.iter().position(|b| b.parent == Some(end_b))?;
    let rest_world = skeleton.compute_world_matrices(&skeleton.rest_pose());
    let mut rest_fwd = world_pos(&rest_world, toe) - world_pos(&rest_world, end_b);
    rest_fwd.y = 0.0;
    if rest_fwd.length_squared() < 1e-6 {
        return None;
    }
    let rest_fwd = rest_fwd.normalize();
    let parent_rest = parent_world_rot(skeleton, &rest_world, root_b);
    let parent_now = parent_world_rot(skeleton, world_now, root_b);
    let fwd = (parent_now * parent_rest.inverse()) * rest_fwd;
    fwd.is_finite().then(|| fwd.normalize_or(rest_fwd))
}

/// True when every joint of `pts` lies on the line through `pts[0]` along `dir`.
fn chain_is_collinear_with(pts: &[Vec3], dir: Vec3, total_len: f32) -> bool {
    if pts.len() < 3 {
        return false;
    }
    let tol = (total_len * 1e-3).max(1e-5);
    let origin = pts[0];
    pts.iter().skip(1).all(|&p| {
        let v = p - origin;
        (v - dir * v.dot(dir)).length() <= tol
    })
}

/// Direction to fold a straight chain toward: the character's front (+Z) where it is not along
/// the chain, otherwise +X.
fn fabrik_bend_hint(dir: Vec3) -> Vec3 {
    for hint in [Vec3::Z, Vec3::X, Vec3::Y] {
        let perp = hint - dir * hint.dot(dir);
        if perp.length_squared() > 1e-4 {
            return perp.normalize();
        }
    }
    Vec3::X
}

fn mat4_rot(m: Mat4) -> Quat {
    let c0 = m.x_axis.truncate().normalize_or(Vec3::X);
    let c1 = m.y_axis.truncate().normalize_or(Vec3::Y);
    let c2 = m.z_axis.truncate().normalize_or(Vec3::Z);
    Quat::from_mat3(&Mat3::from_cols(c0, c1, c2)).normalize()
}

fn world_pos(world_mats: &[Mat4], bone_idx: usize) -> Vec3 {
    world_mats
        .get(bone_idx)
        .copied()
        .unwrap_or(Mat4::IDENTITY)
        .transform_point3(Vec3::ZERO)
}

fn world_rot(world_mats: &[Mat4], bone_idx: usize) -> Quat {
    mat4_rot(world_mats.get(bone_idx).copied().unwrap_or(Mat4::IDENTITY))
}

fn parent_world_rot(skeleton: &Skeleton, world_mats: &[Mat4], bone_idx: usize) -> Quat {
    let Some(parent_idx) = skeleton.bones.get(bone_idx).and_then(|b| b.parent) else {
        return Quat::IDENTITY;
    };
    world_rot(world_mats, parent_idx)
}

fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    if (edge1 - edge0).abs() < 1e-6 {
        return if x >= edge1 { 1.0 } else { 0.0 };
    }
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

pub(crate) fn translate_bone_world(
    skeleton: &Skeleton,
    pose: &mut [Transform],
    bone_idx: usize,
    delta_world: Vec3,
) {
    if bone_idx >= pose.len() || delta_world.length_squared() < 1e-14 {
        return;
    }
    let delta_local = match skeleton.bones.get(bone_idx).and_then(|b| b.parent) {
        Some(parent_idx) => {
            let world = skeleton.compute_world_matrices(pose);
            let parent_mat = world.get(parent_idx).copied().unwrap_or(Mat4::IDENTITY);
            let inv = parent_mat.inverse();
            if inv.is_finite() {
                inv.transform_vector3(delta_world)
            } else {
                delta_world
            }
        }
        None => delta_world,
    };
    pose[bone_idx].translation += delta_local;
}

pub(crate) fn apply_world_rotation_delta(
    skeleton: &Skeleton,
    pose: &mut [Transform],
    bone_idx: usize,
    dq_world: Quat,
    apply_limits: bool,
) {
    if bone_idx >= pose.len() || !dq_world.is_finite() {
        return;
    }
    let world = skeleton.compute_world_matrices(pose);
    let p_rot = parent_world_rot(skeleton, &world, bone_idx);
    let mut new_rot = (p_rot.inverse() * dq_world.normalize() * p_rot * pose[bone_idx].rotation).normalize();
    if apply_limits {
        if let Some(lim) = joint_limit_for(&skeleton.bones[bone_idx].name) {
            new_rot = clamp_local_rotation(new_rot, skeleton.bones[bone_idx].rest_local.rotation, &lim);
        }
    }
    pose[bone_idx].rotation = new_rot;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BoneSide {
    Left,
    Right,
}

fn tokenize_bone_name(name: &str) -> Vec<String> {
    let mut raw_tokens = Vec::new();
    for chunk in name.split(|c: char| matches!(c, '_' | '-' | '.' | ':' | '|' | '/' | ' ' | '\t')) {
        if chunk.is_empty() {
            continue;
        }
        let chars: Vec<char> = chunk.chars().collect();
        let mut start = 0;
        for i in 1..chars.len() {
            let prev = chars[i - 1];
            let cur = chars[i];
            let next = chars.get(i + 1).copied();
            let boundary = (prev.is_ascii_lowercase() && cur.is_ascii_uppercase())
                || (prev.is_ascii_uppercase()
                    && cur.is_ascii_uppercase()
                    && next.is_some_and(|n| n.is_ascii_lowercase()))
                || (prev.is_ascii_alphabetic() && cur.is_ascii_digit())
                || (prev.is_ascii_digit() && cur.is_ascii_alphabetic());
            if boundary {
                let tok: String = chars[start..i].iter().collect();
                raw_tokens.push(tok.to_ascii_lowercase());
                start = i;
            }
        }
        let tok: String = chars[start..].iter().collect();
        if !tok.is_empty() {
            raw_tokens.push(tok.to_ascii_lowercase());
        }
    }

    // Strip leading rig prefixes while keeping at least one token.
    let mut idx = 0;
    while idx + 1 < raw_tokens.len() {
        let tok = raw_tokens[idx].as_str();
        if matches!(tok, "mixamorig" | "bip01" | "bip" | "def" | "cc" | "base" | "sk" | "b" | "j") {
            idx += 1;
            // Also skip trailing numeric suffix directly attached to rig prefix (e.g. Bip01 -> bip + 01).
            if matches!(tok, "mixamorig" | "bip")
                && idx + 1 < raw_tokens.len()
                && raw_tokens[idx].chars().all(|c| c.is_ascii_digit())
            {
                idx += 1;
            }
        } else {
            break;
        }
    }

    raw_tokens[idx..].to_vec()
}

fn detect_side_from_tokens(tokens: &[String]) -> Option<BoneSide> {
    let mut side = None;
    for tok in tokens {
        match tok.as_str() {
            "left" | "l" | "lf" => side = Some(BoneSide::Left),
            "right" | "r" | "rt" => side = Some(BoneSide::Right),
            _ => {}
        }
    }
    side
}

fn has_any_token(tokens: &[String], needles: &[&str]) -> bool {
    tokens.iter().any(|t| needles.iter().any(|&n| t == n))
}

fn is_finger_or_attachment(tokens: &[String]) -> bool {
    const FINGER_TOKENS: &[&str] = &[
        "thumb",
        "index",
        "middle",
        "ring",
        "pinky",
        "little",
        "finger",
        "metacarpal",
    ];
    const ATTACHMENT_TOKENS: &[&str] = &[
        "cape", "cloak", "skirt", "cloth", "hair", "weapon", "sword", "shield", "prop", "socket",
    ];
    has_any_token(tokens, FINGER_TOKENS) || has_any_token(tokens, ATTACHMENT_TOKENS)
}

fn is_arm_tokens(tokens: &[String]) -> bool {
    const ARM_TOKENS: &[&str] = &[
        "clavicle",
        "collar",
        "shoulder",
        "upperarm",
        "forearm",
        "lowerarm",
        "arm",
        "elbow",
        "hand",
        "wrist",
        "palm",
    ];
    has_any_token(tokens, ARM_TOKENS)
}

fn is_leg_tokens(tokens: &[String], side: Option<BoneSide>) -> bool {
    const LEG_TOKENS: &[&str] = &[
        "thigh",
        "upleg",
        "upperleg",
        "calf",
        "shin",
        "lowerleg",
        "leg",
        "knee",
        "foot",
        "ankle",
        "toe",
        "toes",
        "ball",
        "heel",
    ];
    has_any_token(tokens, LEG_TOKENS) || (side.is_some() && has_any_token(tokens, &["hip"]))
}

fn is_head_tokens(tokens: &[String]) -> bool {
    const HEAD_TOKENS: &[&str] = &["neck", "head", "jaw", "eye", "eyes"];
    has_any_token(tokens, HEAD_TOKENS)
}

fn is_torso_tokens(tokens: &[String], side: Option<BoneSide>) -> bool {
    const TORSO_TOKENS: &[&str] = &[
        "armature",
        "root",
        "pelvis",
        "hips",
        "cog",
        "spine",
        "chest",
        "upperchest",
        "torso",
        "waist",
        "abdomen",
    ];
    has_any_token(tokens, TORSO_TOKENS) || (side.is_none() && has_any_token(tokens, &["hip"]))
}

pub fn classify_bone_part(skeleton: &Skeleton, bone_index: usize) -> BodyPartGroup {
    let Some(bone) = skeleton.bones.get(bone_index) else {
        return BodyPartGroup::Other;
    };
    let tokens = tokenize_bone_name(&bone.name);
    if has_any_token(&tokens, &["twist"]) || bone.name.to_ascii_lowercase().contains("twist") {
        if let Some(parent_idx) = find_non_twist_parent(skeleton, bone_index) {
            return classify_bone_part(skeleton, parent_idx);
        }
    }
    if is_finger_or_attachment(&tokens) {
        return BodyPartGroup::Other;
    }

    let side = detect_side_from_tokens(&tokens);
    if is_arm_tokens(&tokens) {
        return match side {
            Some(BoneSide::Left) => BodyPartGroup::LeftArm,
            Some(BoneSide::Right) => BodyPartGroup::RightArm,
            None => BodyPartGroup::Other,
        };
    }
    if is_leg_tokens(&tokens, side) {
        return match side {
            Some(BoneSide::Left) => BodyPartGroup::LeftLeg,
            Some(BoneSide::Right) => BodyPartGroup::RightLeg,
            None => BodyPartGroup::Other,
        };
    }
    if is_head_tokens(&tokens) {
        return BodyPartGroup::Head;
    }
    if is_torso_tokens(&tokens, side) {
        return BodyPartGroup::Torso;
    }
    BodyPartGroup::Other
}

fn is_strict_descendant(skeleton: &Skeleton, candidate: usize, ancestor: usize) -> bool {
    let mut cur = skeleton.bones.get(candidate).and_then(|b| b.parent);
    while let Some(p) = cur {
        if p == ancestor {
            return true;
        }
        cur = skeleton.bones.get(p).and_then(|b| b.parent);
    }
    false
}

fn is_ancestor_or_eq(skeleton: &Skeleton, ancestor: usize, node: usize) -> bool {
    ancestor == node || is_strict_descendant(skeleton, node, ancestor)
}

fn is_pelvis_or_root_bone(skeleton: &Skeleton, chains: &HumanoidRigChains, bone_idx: usize) -> bool {
    let Some(bone) = skeleton.bones.get(bone_idx) else {
        return false;
    };
    if bone.parent.is_none() {
        return true;
    }
    if let Some(pelvis) = chains.pelvis {
        if is_ancestor_or_eq(skeleton, bone_idx, pelvis) {
            return true;
        }
    }
    let tokens = tokenize_bone_name(&bone.name);
    has_any_token(&tokens, &["armature", "root", "pelvis", "hips", "cog"])
}

fn bone_depth(skeleton: &Skeleton, mut idx: usize) -> usize {
    let mut d = 0;
    while let Some(p) = skeleton.bones.get(idx).and_then(|b| b.parent) {
        d += 1;
        idx = p;
    }
    d
}

fn is_spine_token_bone(tokens: &[String]) -> bool {
    if has_any_token(tokens, &["twist", "pelvis", "hips", "root", "armature", "cog"]) {
        return false;
    }
    has_any_token(tokens, &["spine", "chest", "upperchest", "torso", "waist", "abdomen"])
}

fn is_neck_head_token_bone(tokens: &[String]) -> bool {
    if has_any_token(tokens, &["twist", "jaw", "eye", "eyes"]) || is_finger_or_attachment(tokens) {
        return false;
    }
    has_any_token(tokens, &["neck", "head"])
}

fn detect_arm_chain(skeleton: &Skeleton, side: BoneSide) -> Option<LimbChain> {
    let mut candidates = Vec::new();
    for (idx, bone) in skeleton.bones.iter().enumerate() {
        let tokens = tokenize_bone_name(&bone.name);
        if is_finger_or_attachment(&tokens) || has_any_token(&tokens, &["twist"]) {
            continue;
        }
        if detect_side_from_tokens(&tokens) != Some(side) {
            continue;
        }
        if has_any_token(&tokens, &["hand", "wrist"]) {
            let is_ik_helper = has_any_token(&tokens, &["ik"]);
            candidates.push((is_ik_helper, idx));
        }
    }
    // Prefer non-IK deform hand/wrist bones over UE5 `ik_hand_l` helpers.
    candidates.sort_by_key(|&(is_ik, idx)| (is_ik, idx));
    let (_, end) = candidates.into_iter().next()?;
    let (upper, lower, end) = auto_detect_two_bone_chain(skeleton, end)?;
    let clavicle = find_non_twist_parent(skeleton, upper).filter(|&p| {
        let tokens = tokenize_bone_name(&skeleton.bones[p].name);
        has_any_token(&tokens, &["clavicle", "shoulder", "collar"])
    });
    Some(LimbChain {
        clavicle,
        upper,
        lower,
        end,
        tip: None,
    })
}

fn detect_leg_chain(skeleton: &Skeleton, side: BoneSide) -> Option<LimbChain> {
    let mut candidates = Vec::new();
    for (idx, bone) in skeleton.bones.iter().enumerate() {
        let tokens = tokenize_bone_name(&bone.name);
        if is_finger_or_attachment(&tokens)
            || has_any_token(&tokens, &["twist", "toe", "toes", "ball", "heel"])
        {
            continue;
        }
        if detect_side_from_tokens(&tokens) != Some(side) {
            continue;
        }
        if has_any_token(&tokens, &["foot", "ankle"]) {
            let is_ik_helper = has_any_token(&tokens, &["ik"]);
            candidates.push((is_ik_helper, idx));
        }
    }
    candidates.sort_by_key(|&(is_ik, idx)| (is_ik, idx));
    let (_, end) = candidates.into_iter().next()?;
    let (upper, lower, end) = auto_detect_two_bone_chain(skeleton, end)?;
    let tip = skeleton.bones.iter().enumerate().find_map(|(idx, bone)| {
        if find_non_twist_parent(skeleton, idx) != Some(end) {
            return None;
        }
        let tokens = tokenize_bone_name(&bone.name);
        if has_any_token(&tokens, &["toe", "toes", "ball"]) {
            Some(idx)
        } else {
            None
        }
    });
    Some(LimbChain {
        clavicle: None,
        upper,
        lower,
        end,
        tip,
    })
}

pub fn detect_humanoid_chains(skeleton: &Skeleton) -> HumanoidRigChains {
    let mut chains = HumanoidRigChains::default();
    if skeleton.bones.is_empty() {
        return chains;
    }

    // 1. Pelvis: match pelvis/hips/cog/center-hip first; fallback to root only if none exist.
    let pelvis_exact = skeleton.bones.iter().enumerate().find_map(|(idx, bone)| {
        let tokens = tokenize_bone_name(&bone.name);
        if has_any_token(&tokens, &["twist"]) || is_finger_or_attachment(&tokens) {
            return None;
        }
        let side = detect_side_from_tokens(&tokens);
        if has_any_token(&tokens, &["pelvis", "hips", "cog"])
            || (side.is_none() && has_any_token(&tokens, &["hip"]))
        {
            Some(idx)
        } else {
            None
        }
    });
    chains.pelvis = pelvis_exact.or_else(|| {
        skeleton
            .bones
            .iter()
            .position(|b| b.parent.is_none())
            .or(Some(0))
    });

    // 2. Spine chain: top-down spine/chest bones strictly below pelvis (never pelvis/root/Armature).
    let deepest_spine = skeleton
        .bones
        .iter()
        .enumerate()
        .filter(|&(idx, bone)| {
            if chains.pelvis == Some(idx) {
                return false;
            }
            if let Some(pelvis) = chains.pelvis {
                if !is_strict_descendant(skeleton, idx, pelvis) {
                    return false;
                }
            }
            let tokens = tokenize_bone_name(&bone.name);
            is_spine_token_bone(&tokens)
        })
        .max_by_key(|&(idx, _)| bone_depth(skeleton, idx))
        .map(|(idx, _)| idx);

    if let Some(top_spine) = deepest_spine {
        let mut rev = vec![top_spine];
        let mut cur = top_spine;
        while let Some(p) = find_non_twist_parent(skeleton, cur) {
            if chains.pelvis == Some(p) {
                break;
            }
            let tokens = tokenize_bone_name(&skeleton.bones[p].name);
            if !is_spine_token_bone(&tokens) {
                break;
            }
            rev.push(p);
            cur = p;
        }
        rev.reverse();
        chains.spine_chain = rev;
    }

    // 3. Neck/Head chain: top-down neck/head bones above spine_chain.
    let spine_top = chains.spine_chain.last().copied().or(chains.pelvis);
    let deepest_head = skeleton
        .bones
        .iter()
        .enumerate()
        .filter(|&(idx, bone)| {
            if let Some(anchor) = spine_top {
                if !is_strict_descendant(skeleton, idx, anchor) {
                    return false;
                }
            }
            let tokens = tokenize_bone_name(&bone.name);
            is_neck_head_token_bone(&tokens)
        })
        .max_by_key(|&(idx, bone)| {
            let tokens = tokenize_bone_name(&bone.name);
            let is_head = has_any_token(&tokens, &["head"]);
            (is_head, bone_depth(skeleton, idx))
        })
        .map(|(idx, _)| idx);

    if let Some(top_head) = deepest_head {
        let mut rev = vec![top_head];
        let mut cur = top_head;
        while let Some(p) = find_non_twist_parent(skeleton, cur) {
            if Some(p) == spine_top || chains.pelvis == Some(p) {
                break;
            }
            let tokens = tokenize_bone_name(&skeleton.bones[p].name);
            if !is_neck_head_token_bone(&tokens) {
                break;
            }
            rev.push(p);
            cur = p;
        }
        rev.reverse();
        chains.neck_head_chain = rev;
    }

    // 4. Arms & Legs
    chains.left_arm = detect_arm_chain(skeleton, BoneSide::Left);
    chains.right_arm = detect_arm_chain(skeleton, BoneSide::Right);
    chains.left_leg = detect_leg_chain(skeleton, BoneSide::Left);
    chains.right_leg = detect_leg_chain(skeleton, BoneSide::Right);

    chains
}

fn apply_pinned_limbs_ik_except(
    skeleton: &Skeleton,
    reference_pose: &[Transform],
    current_pose: &[Transform],
    cfg: &PartKinematicConfig,
    excluded_end: Option<usize>,
) -> Vec<Transform> {
    let mut pose = current_pose.to_vec();
    if !(cfg.pin_left_hand || cfg.pin_right_hand || cfg.pin_left_foot || cfg.pin_right_foot) {
        return pose;
    }
    let chains = detect_humanoid_chains(skeleton);
    let ref_world = skeleton.compute_world_matrices(reference_pose);

    let pinned_limbs = [
        (cfg.pin_left_hand, chains.left_arm),
        (cfg.pin_right_hand, chains.right_arm),
        (cfg.pin_left_foot, chains.left_leg),
        (cfg.pin_right_foot, chains.right_leg),
    ];

    for (is_pinned, limb_opt) in pinned_limbs {
        if !is_pinned {
            continue;
        }
        let Some(limb) = limb_opt else {
            continue;
        };
        if excluded_end == Some(limb.end) {
            continue;
        }
        let target_pos = world_pos(&ref_world, limb.end);
        // Derive pole direction from ref_world[limb.lower] relative to the reference limb chord
        // so lateral pelvis translation does not tilt the knee/elbow bend plane sideways.
        // A straight limb has no bend plane to keep: the solver bends its knee or elbow the natural way.
        let p0_ref = world_pos(&ref_world, limb.upper);
        let p1_ref = world_pos(&ref_world, limb.lower);
        let p2_ref = world_pos(&ref_world, limb.end);
        let cur_world_pre = skeleton.compute_world_matrices(&pose);
        let p0_cur = world_pos(&cur_world_pre, limb.upper);
        let ref_chord = (p2_ref - p0_ref).normalize_or(Vec3::NEG_Y);
        let ref_mid = p1_ref - p0_ref;
        let ref_bend = ref_mid - ref_chord * ref_mid.dot(ref_chord);
        let pole_pos = (ref_bend.length_squared() > 1e-6)
            .then(|| 0.5 * (p0_cur + target_pos) + ref_bend.normalize() * 0.5);
        pose = solve_two_bone_ik(
            skeleton,
            &pose,
            limb.upper,
            limb.lower,
            limb.end,
            target_pos,
            pole_pos,
            cfg.apply_limits,
        );
        // Restore world rotation of limb.end so pinned feet stay flat and hands keep grip orientation.
        let cur_world = skeleton.compute_world_matrices(&pose);
        let ref_end_rot = world_rot(&ref_world, limb.end);
        let end_parent_rot = parent_world_rot(skeleton, &cur_world, limb.end);
        pose[limb.end].rotation = (end_parent_rot.inverse() * ref_end_rot).normalize();
    }

    pose
}

pub fn apply_pinned_limbs_ik(
    skeleton: &Skeleton,
    reference_pose: &[Transform],
    current_pose: &[Transform],
    cfg: &PartKinematicConfig,
) -> Vec<Transform> {
    apply_pinned_limbs_ik_except(skeleton, reference_pose, current_pose, cfg, None)
}

pub fn solve_fk_drag_swing(
    skeleton: &Skeleton,
    base_pose: &[Transform],
    bone_index: usize,
    delta_world: Vec3,
) -> Vec<Transform> {
    let mut pose = base_pose.to_vec();
    if bone_index >= pose.len() || delta_world.length_squared() < 1e-12 {
        return pose;
    }
    let chains = detect_humanoid_chains(skeleton);
    if is_pelvis_or_root_bone(skeleton, &chains, bone_index) {
        translate_bone_world(skeleton, &mut pose, bone_index, delta_world);
        return pose;
    }

    let world = skeleton.compute_world_matrices(&pose);
    let cur_pos = world_pos(&world, bone_index);
    let parent_idx = skeleton.bones[bone_index]
        .parent
        .filter(|&p| (cur_pos - world_pos(&world, p)).length_squared() > 1e-8)
        .or_else(|| find_non_twist_parent(skeleton, bone_index));

    let Some(parent_idx) = parent_idx else {
        translate_bone_world(skeleton, &mut pose, bone_index, delta_world);
        return pose;
    };

    let parent_pos = world_pos(&world, parent_idx);
    let v0 = cur_pos - parent_pos;
    let v1 = cur_pos + delta_world - parent_pos;
    if v0.length_squared() > 1e-8 && v1.length_squared() > 1e-8 {
        let dq = Quat::from_rotation_arc(v0.normalize(), v1.normalize());
        apply_world_rotation_delta(skeleton, &mut pose, parent_idx, dq, false);
    }
    pose
}

fn fallback_ik_solve(
    skeleton: &Skeleton,
    base_pose: &[Transform],
    end_bone: usize,
    target_world: Vec3,
    pole_world: Option<Vec3>,
    apply_limits: bool,
) -> Vec<Transform> {
    if let Some((r, m, e)) = auto_detect_two_bone_chain(skeleton, end_bone) {
        solve_two_bone_ik(skeleton, base_pose, r, m, e, target_world, pole_world, apply_limits)
    } else {
        let chain = auto_detect_chain(skeleton, end_bone, 4);
        solve_fabrik(skeleton, base_pose, &chain, target_world, 16, 1e-4, apply_limits)
    }
}

pub fn solve_full_body_limb_pull(
    skeleton: &Skeleton,
    base_pose: &[Transform],
    end_bone: usize,
    target_world: Vec3,
    pole_world: Option<Vec3>,
    cfg: &PartKinematicConfig,
) -> Vec<Transform> {
    if end_bone >= base_pose.len() {
        return base_pose.to_vec();
    }
    let chains = detect_humanoid_chains(skeleton);
    let base_world = skeleton.compute_world_matrices(base_pose);

    let arm_match = [chains.left_arm, chains.right_arm]
        .into_iter()
        .flatten()
        .find(|limb| limb.end == end_bone);
    let leg_match = [chains.left_leg, chains.right_leg]
        .into_iter()
        .flatten()
        .find(|limb| limb.end == end_bone || limb.tip == Some(end_bone));

    let strength = cfg.body_pull_strength.clamp(0.0, 1.0);
    if !cfg.full_body_pull || strength <= 1e-4 {
        if let Some(limb) = arm_match {
            return solve_two_bone_ik(
                skeleton,
                base_pose,
                limb.upper,
                limb.lower,
                limb.end,
                target_world,
                pole_world,
                cfg.apply_limits,
            );
        }
        if let Some(limb) = leg_match {
            let end_target = if limb.tip == Some(end_bone) {
                target_world - (world_pos(&base_world, end_bone) - world_pos(&base_world, limb.end))
            } else {
                target_world
            };
            return solve_two_bone_ik(
                skeleton,
                base_pose,
                limb.upper,
                limb.lower,
                limb.end,
                end_target,
                pole_world,
                cfg.apply_limits,
            );
        }
        return fallback_ik_solve(
            skeleton,
            base_pose,
            end_bone,
            target_world,
            pole_world,
            cfg.apply_limits,
        );
    }

    if let Some(limb) = arm_match {
        let p_upper0 = world_pos(&base_world, limb.upper);
        let p_lower0 = world_pos(&base_world, limb.lower);
        let p_end0 = world_pos(&base_world, limb.end);
        let l_arm = (p_lower0 - p_upper0).length() + (p_end0 - p_lower0).length();
        if l_arm < 1e-4 {
            return base_pose.to_vec();
        }
        let pull_dist = (target_world - p_end0).length();
        if pull_dist < 1e-5 {
            return base_pose.to_vec();
        }
        let pull_fade = smoothstep(0.0, 0.015 * l_arm, pull_dist);

        let mut pose = base_pose.to_vec();

        // Stage 1: Clavicle protraction (smoothstep 0.82..1.05 * L_arm, capped 22 deg)
        let d0 = (target_world - p_upper0).length();
        let t1 = smoothstep(0.82 * l_arm, 1.05 * l_arm, d0) * pull_fade;
        if let Some(clav) = limb.clavicle {
            if t1 > 1e-5 {
                let p_clav = world_pos(&base_world, clav);
                let cur_dir = (p_upper0 - p_clav).normalize_or(Vec3::X);
                let goal_dir = (target_world - p_clav).normalize_or(cur_dir);
                let (axis, angle) = Quat::from_rotation_arc(cur_dir, goal_dir).to_axis_angle();
                let clamped_angle = (angle * t1 * strength).min(22.0_f32.to_radians() * strength);
                if clamped_angle > 1e-5 && axis.is_finite() {
                    let dq = Quat::from_axis_angle(axis, clamped_angle);
                    apply_world_rotation_delta(skeleton, &mut pose, clav, dq, cfg.apply_limits);
                }
            }
        }

        // Stage 2: Torso axial yaw twist (max 32 deg * strength) + spine bend/lean (max 38 deg * strength)
        let world1 = skeleton.compute_world_matrices(&pose);
        let p_upper1 = world_pos(&world1, limb.upper);
        let d1 = (target_world - p_upper1).length();
        if d1 > 0.93 * l_arm && !chains.spine_chain.is_empty() {
            let t2 = smoothstep(0.93 * l_arm, 1.30 * l_arm, d1) * pull_fade;
            if t2 > 1e-5 {
                let spine_base_pos = world_pos(&world1, chains.spine_chain[0]);
                let spine_top_pos = world_pos(&world1, *chains.spine_chain.last().unwrap());
                let spine_up = if chains.spine_chain.len() >= 2 {
                    (spine_top_pos - spine_base_pos).normalize_or(Vec3::Y)
                } else {
                    Vec3::Y
                };

                // Axial yaw twist around spine_up
                let sh_rel = p_upper1 - spine_top_pos;
                let tg_rel = target_world - spine_top_pos;
                let sh_horiz = sh_rel - spine_up * sh_rel.dot(spine_up);
                let tg_horiz = tg_rel - spine_up * tg_rel.dot(spine_up);
                let yaw_angle = if sh_horiz.length_squared() > 1e-6 && tg_horiz.length_squared() > 1e-6 {
                    let sh_n = sh_horiz.normalize();
                    let tg_n = tg_horiz.normalize();
                    let raw_yaw = spine_up.dot(sh_n.cross(tg_n)).atan2(sh_n.dot(tg_n).clamp(-1.0, 1.0));
                    let max_yaw = 32.0_f32.to_radians() * strength;
                    (raw_yaw * t2 * strength).clamp(-max_yaw, max_yaw)
                } else {
                    0.0
                };

                // Spine bend/lean from spine base toward target
                let cur_v = (p_upper1 - spine_base_pos).normalize_or(spine_up);
                let goal_v = (target_world - spine_base_pos).normalize_or(cur_v);
                let (bend_axis, bend_raw) = Quat::from_rotation_arc(cur_v, goal_v).to_axis_angle();
                let bend_angle = (bend_raw * t2 * strength).min(38.0_f32.to_radians() * strength);

                let n = chains.spine_chain.len() as f32;
                let w = 1.0 / n;
                for &sb in &chains.spine_chain {
                    let q_yaw = if yaw_angle.abs() > 1e-5 {
                        Quat::from_axis_angle(spine_up, yaw_angle * w)
                    } else {
                        Quat::IDENTITY
                    };
                    let q_bend = if bend_angle > 1e-5 && bend_axis.is_finite() {
                        Quat::from_axis_angle(bend_axis, bend_angle * w)
                    } else {
                        Quat::IDENTITY
                    };
                    let dq = (q_bend * q_yaw).normalize();
                    apply_world_rotation_delta(skeleton, &mut pose, sb, dq, cfg.apply_limits);
                }
            }
        }

        // Stage 3: Pelvis world translation when d2 > 0.996 * L_arm
        let world2 = skeleton.compute_world_matrices(&pose);
        let p_upper2 = world_pos(&world2, limb.upper);
        let to_target2 = target_world - p_upper2;
        let d2 = to_target2.length();
        if d2 > 0.996 * l_arm {
            if let Some(pelvis) = chains.pelvis {
                let dir = to_target2 / d2;
                let pelvis_delta = dir * (d2 - 0.996 * l_arm) * strength;
                translate_bone_world(skeleton, &mut pose, pelvis, pelvis_delta);
            }
        }

        // Stage 4: Exact 2-bone arm IK + other pinned limbs
        pose = solve_two_bone_ik(
            skeleton,
            &pose,
            limb.upper,
            limb.lower,
            limb.end,
            target_world,
            pole_world,
            cfg.apply_limits,
        );
        pose = apply_pinned_limbs_ik_except(skeleton, base_pose, &pose, cfg, Some(limb.end));
        return pose;
    }

    if let Some(limb) = leg_match {
        let p_thigh0 = world_pos(&base_world, limb.upper);
        let p_calf0 = world_pos(&base_world, limb.lower);
        let p_foot0 = world_pos(&base_world, limb.end);
        let l_leg = (p_calf0 - p_thigh0).length() + (p_foot0 - p_calf0).length();
        if l_leg < 1e-4 {
            return base_pose.to_vec();
        }
        let end_target = if limb.tip == Some(end_bone) {
            target_world - (world_pos(&base_world, end_bone) - p_foot0)
        } else {
            target_world
        };
        if (end_target - p_foot0).length() < 1e-5 {
            return base_pose.to_vec();
        }

        let mut pose = base_pose.to_vec();
        let d0 = (end_target - p_thigh0).length();
        if d0 > 0.995 * l_leg {
            if let Some(pelvis) = chains.pelvis {
                // Gentle pelvis tilt (max 14 deg * strength)
                let p_pelvis = world_pos(&base_world, pelvis);
                let thigh_rel = p_thigh0 - p_pelvis;
                if thigh_rel.length_squared() > 1e-6 {
                    let cur_v = thigh_rel.normalize();
                    let goal_v = (end_target - p_pelvis).normalize_or(cur_v);
                    let (axis, angle) = Quat::from_rotation_arc(cur_v, goal_v).to_axis_angle();
                    let tilt_t = smoothstep(0.995 * l_leg, 1.35 * l_leg, d0);
                    let clamped = (angle * tilt_t * strength).min(14.0_f32.to_radians() * strength);
                    if clamped > 1e-5 && axis.is_finite() {
                        let dq = Quat::from_axis_angle(axis, clamped);
                        apply_world_rotation_delta(skeleton, &mut pose, pelvis, dq, false);
                    }
                }
                // Pelvis translation by remaining deficit
                let world1 = skeleton.compute_world_matrices(&pose);
                let p_thigh1 = world_pos(&world1, limb.upper);
                let to_target1 = end_target - p_thigh1;
                let d1 = to_target1.length();
                if d1 > 0.995 * l_leg {
                    let pelvis_delta = (to_target1 / d1) * (d1 - 0.995 * l_leg) * strength;
                    translate_bone_world(skeleton, &mut pose, pelvis, pelvis_delta);
                }
            }
        }

        pose = solve_two_bone_ik(
            skeleton,
            &pose,
            limb.upper,
            limb.lower,
            limb.end,
            end_target,
            pole_world,
            cfg.apply_limits,
        );
        pose = apply_pinned_limbs_ik_except(skeleton, base_pose, &pose, cfg, Some(limb.end));
        return pose;
    }

    fallback_ik_solve(
        skeleton,
        base_pose,
        end_bone,
        target_world,
        pole_world,
        cfg.apply_limits,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn solve_viewport_translate_drag(
    skeleton: &Skeleton,
    base_pose: &[Transform],
    base_world: &[Mat4],
    target_bones: &[usize],
    active_bone: usize,
    delta_world: Vec3,
    cfg: &PartKinematicConfig,
    floor_clamp_y: Option<f32>,
) -> Vec<Transform> {
    if base_pose.is_empty() || active_bone >= base_pose.len() || delta_world.length_squared() < 1e-12 {
        return base_pose.to_vec();
    }

    // Free routing: move the grabbed bones themselves (joints may separate), no FK swing or IK solve.
    if cfg.free_move {
        let targets: &[usize] = if target_bones.len() > 1 {
            target_bones
        } else {
            std::slice::from_ref(&active_bone)
        };
        let mut pose = base_pose.to_vec();
        for &b in targets {
            // A moved ancestor already carries this bone along.
            let carried = targets
                .iter()
                .any(|&a| a != b && is_strict_descendant(skeleton, b, a));
            if b < pose.len() && !carried {
                translate_bone_world(skeleton, &mut pose, b, delta_world);
            }
        }
        return apply_pinned_limbs_ik_except(skeleton, base_pose, &pose, cfg, Some(active_bone));
    }

    let chains = detect_humanoid_chains(skeleton);
    let mode = cfg.mode_for_bone(skeleton, active_bone);

    // FK routing
    if mode == KinematicMode::Fk {
        if is_pelvis_or_root_bone(skeleton, &chains, active_bone) {
            let mut pose = base_pose.to_vec();
            translate_bone_world(skeleton, &mut pose, active_bone, delta_world);
            return apply_pinned_limbs_ik(skeleton, base_pose, &pose, cfg);
        }
        if target_bones.len() > 1 {
            let mut pose = base_pose.to_vec();
            let mut moved_root = false;
            for &b in target_bones {
                if b >= pose.len() {
                    continue;
                }
                if is_pelvis_or_root_bone(skeleton, &chains, b) {
                    translate_bone_world(skeleton, &mut pose, b, delta_world);
                    moved_root = true;
                } else {
                    pose = solve_fk_drag_swing(skeleton, &pose, b, delta_world);
                }
            }
            if moved_root {
                pose = apply_pinned_limbs_ik(skeleton, base_pose, &pose, cfg);
            }
            return pose;
        }
        return solve_fk_drag_swing(skeleton, base_pose, active_bone, delta_world);
    }

    // IK Route 1: Pelvis / Root / Armature direct world translation + pinned limbs
    if is_pelvis_or_root_bone(skeleton, &chains, active_bone) {
        let mut pose = base_pose.to_vec();
        translate_bone_world(skeleton, &mut pose, active_bone, delta_world);
        return apply_pinned_limbs_ik(skeleton, base_pose, &pose, cfg);
    }

    // IK Route 2: Spine / Chest FABRIK strictly within spine_chain (never pelvis/root/Armature)
    if let Some(pos_in_spine) = chains.spine_chain.iter().position(|&b| b == active_bone) {
        let target_world = world_pos(base_world, active_bone) + delta_world;
        if pos_in_spine == 0 {
            // spine_01 single-bone swing + optional pelvis follow when full_body_pull
            let mut pose = base_pose.to_vec();
            let spine_pos = world_pos(base_world, active_bone);
            let child_ref = chains
                .spine_chain
                .get(1)
                .copied()
                .map(|c| world_pos(base_world, c))
                .unwrap_or(spine_pos + Vec3::Y * 0.2);
            let v0 = child_ref - spine_pos;
            let v1 = child_ref + delta_world - spine_pos;
            if v0.length_squared() > 1e-8 && v1.length_squared() > 1e-8 {
                let dq = Quat::from_rotation_arc(v0.normalize(), v1.normalize());
                apply_world_rotation_delta(skeleton, &mut pose, active_bone, dq, cfg.apply_limits);
            }
            if cfg.full_body_pull && cfg.body_pull_strength > 1e-4 {
                if let Some(pelvis) = chains.pelvis {
                    let follow = delta_world * (0.35 * cfg.body_pull_strength.clamp(0.0, 1.0));
                    translate_bone_world(skeleton, &mut pose, pelvis, follow);
                }
            }
            return apply_pinned_limbs_ik(skeleton, base_pose, &pose, cfg);
        }

        let sub_chain = &chains.spine_chain[..=pos_in_spine];
        let mut pose = solve_fabrik(skeleton, base_pose, sub_chain, target_world, 16, 1e-4, cfg.apply_limits);
        if cfg.full_body_pull && cfg.body_pull_strength > 1e-4 {
            let solved_world = skeleton.compute_world_matrices(&pose);
            let residual = target_world - world_pos(&solved_world, active_bone);
            if residual.length() > 0.01 {
                if let Some(pelvis) = chains.pelvis {
                    let strength = cfg.body_pull_strength.clamp(0.0, 1.0);
                    translate_bone_world(skeleton, &mut pose, pelvis, residual * strength);
                }
            }
        }
        return apply_pinned_limbs_ik(skeleton, base_pose, &pose, cfg);
    }

    // IK Route 3: Neck / Head chain
    if let Some(pos_in_head) = chains.neck_head_chain.iter().position(|&b| b == active_bone) {
        let target_world = world_pos(base_world, active_bone) + delta_world;
        let mut chain: Vec<usize> = chains.neck_head_chain[..=pos_in_head].to_vec();
        if chain.len() < 2 {
            if let Some(p) = find_non_twist_parent(skeleton, active_bone) {
                if !is_pelvis_or_root_bone(skeleton, &chains, p) {
                    chain.insert(0, p);
                }
            }
        }
        if chain.len() >= 2 {
            return solve_fabrik(skeleton, base_pose, &chain, target_world, 16, 1e-4, cfg.apply_limits);
        }
        return solve_fk_drag_swing(skeleton, base_pose, active_bone, delta_world);
    }

    // IK Route 4: Arms & Legs
    let all_limbs = [
        chains.left_arm,
        chains.right_arm,
        chains.left_leg,
        chains.right_leg,
    ];
    for limb in all_limbs.into_iter().flatten() {
        if limb.end == active_bone || limb.tip == Some(active_bone) {
            let mut target_world = world_pos(base_world, active_bone) + delta_world;
            if let Some(floor_y) = floor_clamp_y {
                target_world.y = target_world.y.max(floor_y);
            }
            return solve_full_body_limb_pull(skeleton, base_pose, active_bone, target_world, None, cfg);
        }
        if limb.lower == active_bone {
            // Mid-joint drag: rotate upper limb toward dragged mid-joint target.
            let target_world = world_pos(base_world, active_bone) + delta_world;
            let mut pose = solve_fabrik(
                skeleton,
                base_pose,
                &[limb.upper, limb.lower],
                target_world,
                8,
                1e-4,
                cfg.apply_limits,
            );
            pose = apply_pinned_limbs_ik(skeleton, base_pose, &pose, cfg);
            return pose;
        }
        if limb.upper == active_bone || limb.clavicle == Some(active_bone) {
            let mut pose = solve_fk_drag_swing(skeleton, base_pose, active_bone, delta_world);
            pose = apply_pinned_limbs_ik(skeleton, base_pose, &pose, cfg);
            return pose;
        }
    }

    // IK Route 5: Other IK-overridden bones via bounded chain strictly below pelvis
    let mut rev = vec![active_bone];
    let mut cur = active_bone;
    while rev.len() <= 3 {
        let Some(p) = find_non_twist_parent(skeleton, cur) else {
            break;
        };
        if is_pelvis_or_root_bone(skeleton, &chains, p) {
            break;
        }
        rev.push(p);
        cur = p;
    }
    rev.reverse();
    if rev.len() >= 2 {
        let target_world = world_pos(base_world, active_bone) + delta_world;
        solve_fabrik(skeleton, base_pose, &rev, target_world, 16, 1e-4, cfg.apply_limits)
    } else {
        solve_fk_drag_swing(skeleton, base_pose, active_bone, delta_world)
    }
}

#[cfg(test)]
pub(crate) mod tests {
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

    /// A UE-style knee folds about the bone's Z. With the limits on, a foot sent to where it already
    /// is must stay there.
    #[test]
    fn joint_limits_let_a_knee_fold_about_either_cross_axis() {
        for turn in [0.0, std::f32::consts::FRAC_PI_2] {
            let bone = |name: &str, parent, y: f32, rotation| crate::Bone {
                name: name.to_string(),
                parent,
                rest_local: Transform::new(Vec3::new(0.0, y, 0.0), rotation, Vec3::ONE),
                inverse_bind: glam::Mat4::IDENTITY,
            };
            let rest = Quat::from_rotation_y(turn);
            let skel = Skeleton {
                bones: vec![bone("thigh_l", None, 1.0, Quat::IDENTITY), bone("calf_l", Some(0), -0.45, rest), bone("foot_l", Some(1), -0.45, Quat::IDENTITY)],
            };
            let mut pose = skel.rest_pose();
            pose[1].rotation = Quat::from_rotation_x(1.0) * rest;
            let foot = |p: &[Transform]| skel.compute_world_matrices(p)[2].transform_point3(Vec3::ZERO);
            let at = foot(&pose);
            let solved = solve_two_bone_ik(&skel, &pose, 0, 1, 2, at, None, true);
            assert!(foot(&solved).distance(at) < 1e-3, "{turn}: {} {at}", foot(&solved));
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

    fn make_bone(name: &str, parent: Option<usize>, translation: Vec3) -> Bone {
        Bone {
            name: name.into(),
            parent,
            rest_local: Transform::new(translation, Quat::IDENTITY, Vec3::ONE),
            inverse_bind: Mat4::IDENTITY,
        }
    }

    fn make_bone_rot(name: &str, parent: Option<usize>, translation: Vec3, rotation: Quat) -> Bone {
        Bone {
            name: name.into(),
            parent,
            rest_local: Transform::new(translation, rotation, Vec3::ONE),
            inverse_bind: Mat4::IDENTITY,
        }
    }

    pub(crate) fn humanoid_skeleton() -> Skeleton {
        // Y-up humanoid with Armature -> root -> pelvis -> spine/head/arms/legs.
        // Arms orient local +Y along the limb (matching standard Blender/Mixamo rigs and infer_joint_limit).
        let rot_l_arm = Quat::from_rotation_z(-std::f32::consts::FRAC_PI_2);
        let rot_r_arm = Quat::from_rotation_z(std::f32::consts::FRAC_PI_2);
        Skeleton {
            bones: vec![
                make_bone("Armature", None, Vec3::ZERO),                               // 0
                make_bone("root", Some(0), Vec3::ZERO),                                // 1
                make_bone("pelvis", Some(1), Vec3::new(0.0, 0.95, 0.0)),               // 2
                make_bone("spine_01", Some(2), Vec3::new(0.0, 0.14, 0.0)),             // 3
                make_bone("spine_02", Some(3), Vec3::new(0.0, 0.16, 0.0)),             // 4
                make_bone("spine_03", Some(4), Vec3::new(0.0, 0.16, 0.0)),             // 5
                make_bone("neck_01", Some(5), Vec3::new(0.0, 0.12, 0.0)),              // 6
                make_bone("head", Some(6), Vec3::new(0.0, 0.12, 0.0)),                 // 7
                // Left arm (local +Y points along world +X)
                make_bone("clavicle_l", Some(5), Vec3::new(0.05, 0.08, 0.0)),          // 8
                make_bone_rot("upperarm_l", Some(8), Vec3::new(0.13, 0.0, 0.0), rot_l_arm), // 9
                make_bone("lowerarm_l", Some(9), Vec3::new(0.05, 0.28, -0.04)),        // 10
                make_bone("hand_l", Some(10), Vec3::new(0.04, 0.22, 0.12)),            // 11
                // Right arm (local +Y points along world -X)
                make_bone("clavicle_r", Some(5), Vec3::new(-0.05, 0.08, 0.0)),         // 12
                make_bone_rot("upperarm_r", Some(12), Vec3::new(-0.13, 0.0, 0.0), rot_r_arm), // 13
                make_bone("lowerarm_r", Some(13), Vec3::new(-0.05, 0.28, -0.04)),      // 14
                make_bone("hand_r", Some(14), Vec3::new(-0.04, 0.22, 0.12)),           // 15
                // Left leg (slight forward knee bend)
                make_bone("thigh_l", Some(2), Vec3::new(0.10, -0.05, 0.0)),            // 16
                make_bone("calf_l", Some(16), Vec3::new(0.0, -0.45, 0.04)),            // 17
                make_bone("foot_l", Some(17), Vec3::new(0.0, -0.45, -0.04)),           // 18
                make_bone("ball_l", Some(18), Vec3::new(0.0, 0.0, 0.14)),              // 19
                // Right leg
                make_bone("thigh_r", Some(2), Vec3::new(-0.10, -0.05, 0.0)),           // 20
                make_bone("calf_r", Some(20), Vec3::new(0.0, -0.45, 0.04)),            // 21
                make_bone("foot_r", Some(21), Vec3::new(0.0, -0.45, -0.04)),           // 22
                make_bone("ball_r", Some(22), Vec3::new(0.0, 0.0, 0.14)),              // 23
            ],
        }
    }

    #[test]
    fn pelvis_translates_in_ik_mode_even_with_zero_length_armature_root() {
        let skel = Skeleton {
            bones: vec![
                make_bone("Armature", None, Vec3::ZERO),
                make_bone("root", Some(0), Vec3::ZERO),
                make_bone("pelvis", Some(1), Vec3::new(0.0, 0.12, 1.50)),
                make_bone("spine_01", Some(2), Vec3::new(0.0, 0.15, 0.0)),
            ],
        };
        let rest = skel.rest_pose();
        let base_world = skel.compute_world_matrices(&rest);
        let mut cfg = PartKinematicConfig::default();
        cfg.set_all(KinematicMode::Ik);

        let delta = Vec3::new(0.25, -0.18, 0.30);
        let solved = solve_viewport_translate_drag(
            &skel,
            &rest,
            &base_world,
            &[2],
            2,
            delta,
            &cfg,
            None,
        );
        let world = skel.compute_world_matrices(&solved);
        let pelvis_before = base_world[2].transform_point3(Vec3::ZERO);
        let pelvis_after = world[2].transform_point3(Vec3::ZERO);
        assert!(
            ((pelvis_after - pelvis_before) - delta).length() < 1e-4,
            "pelvis moved {:?}, expected {:?}",
            pelvis_after - pelvis_before,
            delta
        );
        assert!(solved[0].rotation.angle_between(rest[0].rotation) < 1e-5);
        assert!(solved[1].rotation.angle_between(rest[1].rotation) < 1e-5);
    }

    #[test]
    fn pinned_straight_leg_bends_its_knee_forward_when_the_hips_move_back() {
        let mut skel = humanoid_skeleton();
        // Perfectly straight legs, as many rigs have in their bind pose.
        for b in [17, 18, 21, 22] {
            skel.bones[b].rest_local.translation.z = 0.0;
        }
        let rest = skel.rest_pose();
        let world = skel.compute_world_matrices(&rest);
        let cfg = PartKinematicConfig { pin_left_foot: true, ..PartKinematicConfig::default() };
        let solved =
            solve_viewport_translate_drag(&skel, &rest, &world, &[2], 2, Vec3::new(0.0, -0.15, -0.15), &cfg, None);
        let w = skel.compute_world_matrices(&solved);
        let (hip, knee, foot) = (world_pos(&w, 16), world_pos(&w, 17), world_pos(&w, 18));
        assert!((foot - world_pos(&world, 18)).length() < 1e-2, "foot slipped");
        let mid = (hip + foot) * 0.5;
        assert!(knee.z > mid.z, "knee bends backward: knee {knee:?}, hip-ankle middle {mid:?}");
    }

    #[test]
    fn free_move_translates_grabbed_bone_only_once_and_rotates_nothing() {
        let skel = humanoid_skeleton();
        let rest = skel.rest_pose();
        let base_world = skel.compute_world_matrices(&rest);
        let (lowerarm_l, hand_l) = (10, 11);
        let pos = |w: &[Mat4], b: usize| w[b].transform_point3(Vec3::ZERO);
        let mut cfg = PartKinematicConfig::default();
        cfg.free_move = true;
        let delta = Vec3::new(0.1, -0.05, 0.2);

        // Hand alone: the hand moves by delta, the forearm and every rotation stay put.
        let solved = solve_viewport_translate_drag(
            &skel, &rest, &base_world, &[hand_l], hand_l, delta, &cfg, None,
        );
        let w = skel.compute_world_matrices(&solved);
        assert!(((pos(&w, hand_l) - pos(&base_world, hand_l)) - delta).length() < 1e-5);
        assert!((pos(&w, lowerarm_l) - pos(&base_world, lowerarm_l)).length() < 1e-6);
        for (a, b) in solved.iter().zip(&rest) {
            assert!(a.rotation.angle_between(b.rotation) < 1e-6);
        }

        // Forearm and hand together: the hand rides along with the forearm, not moved twice.
        let solved = solve_viewport_translate_drag(
            &skel, &rest, &base_world, &[lowerarm_l, hand_l], hand_l, delta, &cfg, None,
        );
        let w = skel.compute_world_matrices(&solved);
        assert!(((pos(&w, hand_l) - pos(&base_world, hand_l)) - delta).length() < 1e-5);
        assert!(((pos(&w, lowerarm_l) - pos(&base_world, lowerarm_l)) - delta).length() < 1e-5);

        // Picking FK or IK leaves Free mode.
        cfg.set_all(KinematicMode::Ik);
        assert!(!cfg.free_move);
        cfg.free_move = true;
        cfg.set_group_mode(BodyPartGroup::LeftArm, KinematicMode::Fk);
        assert!(!cfg.free_move);
    }

    #[test]
    fn pelvis_translate_keeps_pinned_feet_locked_and_flat() {
        let skel = humanoid_skeleton();
        let rest = skel.rest_pose();
        let base_world = skel.compute_world_matrices(&rest);
        let mut cfg = PartKinematicConfig::default();
        cfg.set_all(KinematicMode::Ik);
        cfg.pin_left_foot = true;
        cfg.pin_right_foot = true;

        let pelvis_idx = 2;
        let foot_l = 18;
        let foot_r = 22;

        let delta = Vec3::new(0.04, -0.14, 0.03);
        let solved = solve_viewport_translate_drag(
            &skel,
            &rest,
            &base_world,
            &[pelvis_idx],
            pelvis_idx,
            delta,
            &cfg,
            None,
        );
        let world = skel.compute_world_matrices(&solved);

        // Pelvis translated cleanly
        let pelvis_moved = world_pos(&world, pelvis_idx) - world_pos(&base_world, pelvis_idx);
        assert!((pelvis_moved - delta).length() < 1e-4);

        // Both pinned feet stay locked in position and flat in world rotation
        for foot in [foot_l, foot_r] {
            let pos_err = (world_pos(&world, foot) - world_pos(&base_world, foot)).length();
            let rot_err = world_rot(&world, foot).angle_between(world_rot(&base_world, foot));
            assert!(pos_err < 2e-3, "foot {foot} drifted by {pos_err}m");
            assert!(rot_err < 1e-3, "foot {foot} tilted by {rot_err} rad");
        }
    }

    #[test]
    fn spine_ik_bends_torso_without_rotating_root_or_pelvis() {
        let skel = humanoid_skeleton();
        let rest = skel.rest_pose();
        let base_world = skel.compute_world_matrices(&rest);
        let mut cfg = PartKinematicConfig::default();
        cfg.torso = KinematicMode::Ik;

        let spine_03 = 5;
        let delta = Vec3::new(0.08, -0.02, 0.12);
        let solved = solve_viewport_translate_drag(
            &skel,
            &rest,
            &base_world,
            &[spine_03],
            spine_03,
            delta,
            &cfg,
            None,
        );
        let world = skel.compute_world_matrices(&solved);

        // Armature (0), root (1), and pelvis (2) rotations must stay untouched
        for ancestor in [0, 1, 2] {
            let rot_diff = solved[ancestor].rotation.angle_between(rest[ancestor].rotation);
            assert!(
                rot_diff < 1e-5,
                "ancestor {ancestor} rotated by {rot_diff} rad during spine IK"
            );
        }

        // Spine bent and spine_03 moved toward target
        let target = world_pos(&base_world, spine_03) + delta;
        let before_dist = (world_pos(&base_world, spine_03) - target).length();
        let after_dist = (world_pos(&world, spine_03) - target).length();
        assert!(
            after_dist < before_dist * 0.35,
            "spine_03 did not bend toward target: before={before_dist}, after={after_dist}"
        );
        let spine01_rot = solved[3].rotation.angle_between(rest[3].rotation);
        let spine02_rot = solved[4].rotation.angle_between(rest[4].rotation);
        assert!(spine01_rot > 1e-3 || spine02_rot > 1e-3);
    }

    #[test]
    fn per_part_ik_fk_routes_ik_arm_and_fk_swing_arm_independently() {
        let skel = humanoid_skeleton();
        let rest = skel.rest_pose();
        let base_world = skel.compute_world_matrices(&rest);
        let mut cfg = PartKinematicConfig::default();
        cfg.left_arm = KinematicMode::Ik;
        cfg.right_arm = KinematicMode::Fk;
        cfg.full_body_pull = false;

        // 1. Drag IK left hand -> both upperarm_l and lowerarm_l rotate, right arm untouched
        let hand_l = 11;
        let delta_l = Vec3::new(-0.08, 0.10, 0.06);
        let solved_l = solve_viewport_translate_drag(
            &skel,
            &rest,
            &base_world,
            &[hand_l],
            hand_l,
            delta_l,
            &cfg,
            None,
        );
        let world_l = skel.compute_world_matrices(&solved_l);
        let target_l = world_pos(&base_world, hand_l) + delta_l;
        assert!(
            (world_pos(&world_l, hand_l) - target_l).length() < 2e-3,
            "IK left hand did not reach target"
        );
        assert!(solved_l[9].rotation.angle_between(rest[9].rotation) > 1e-3);
        assert!(solved_l[10].rotation.angle_between(rest[10].rotation) > 1e-3);
        // Right arm completely unchanged
        for r_bone in [12, 13, 14, 15] {
            assert!(solved_l[r_bone].rotation.angle_between(rest[r_bone].rotation) < 1e-6);
        }

        // 2. Drag FK right hand -> only parent lowerarm_r swings, upperarm_r untouched, forearm length preserved
        let hand_r = 15;
        let lowerarm_r = 14;
        let upperarm_r = 13;
        let delta_r = Vec3::new(0.0, 0.15, 0.05);
        let solved_r = solve_viewport_translate_drag(
            &skel,
            &rest,
            &base_world,
            &[hand_r],
            hand_r,
            delta_r,
            &cfg,
            None,
        );
        let world_r = skel.compute_world_matrices(&solved_r);
        let len_before = (world_pos(&base_world, hand_r) - world_pos(&base_world, lowerarm_r)).length();
        let len_after = (world_pos(&world_r, hand_r) - world_pos(&world_r, lowerarm_r)).length();
        assert!((len_after - len_before).abs() < 1e-4, "FK swing changed bone length");
        assert!(
            solved_r[lowerarm_r].rotation.angle_between(rest[lowerarm_r].rotation) > 1e-3,
            "FK swing did not rotate parent lowerarm_r"
        );
        assert!(
            solved_r[upperarm_r].rotation.angle_between(rest[upperarm_r].rotation) < 1e-6,
            "FK swing should not rotate grandparent upperarm_r"
        );
        // Left arm completely unchanged
        for l_bone in [8, 9, 10, 11] {
            assert!(solved_r[l_bone].rotation.angle_between(rest[l_bone].rotation) < 1e-6);
        }
    }

    #[test]
    fn full_body_hand_pull_progressively_engages_clavicle_spine_and_pelvis() {
        let skel = humanoid_skeleton();
        let rest = skel.rest_pose();
        let base_world = skel.compute_world_matrices(&rest);
        let mut cfg = PartKinematicConfig::default();
        cfg.set_all(KinematicMode::Ik);
        cfg.full_body_pull = true;
        cfg.body_pull_strength = 1.0;
        cfg.apply_limits = true;

        let pelvis = 2;
        let spine_01 = 3;
        let spine_02 = 4;
        let spine_03 = 5;
        let clavicle_r = 12;
        let upperarm_r = 13;
        let lowerarm_r = 14;
        let hand_r = 15;

        let p_pelvis0 = world_pos(&base_world, pelvis);
        let p_upper0 = world_pos(&base_world, upperarm_r);
        let p_lower0 = world_pos(&base_world, lowerarm_r);
        let p_hand0 = world_pos(&base_world, hand_r);
        let l_arm = (p_lower0 - p_upper0).length() + (p_hand0 - p_lower0).length();

        // 1. Short pull (well inside 0.82 * L_arm): pelvis, clavicle, spine all static
        let short_target = p_upper0 + Vec3::new(-0.32, -0.05, 0.20);
        assert!((short_target - p_upper0).length() < 0.80 * l_arm);
        let short_pose = solve_full_body_limb_pull(&skel, &rest, hand_r, short_target, None, &cfg);
        let short_w = skel.compute_world_matrices(&short_pose);
        assert!((world_pos(&short_w, pelvis) - p_pelvis0).length() < 1e-5);
        assert!(short_pose[clavicle_r].rotation.angle_between(rest[clavicle_r].rotation) < 1e-5);
        assert!(short_pose[spine_02].rotation.angle_between(rest[spine_02].rotation) < 1e-5);
        assert!((world_pos(&short_w, hand_r) - short_target).length() < 2e-3);

        // 2. Medium pull (around 1.02 * L_arm): clavicle + spine rotate, pelvis stays static
        let med_dir = Vec3::new(-0.75, 0.05, 0.65).normalize();
        let med_target = p_upper0 + med_dir * (1.03 * l_arm);
        let med_pose = solve_full_body_limb_pull(&skel, &rest, hand_r, med_target, None, &cfg);
        let med_w = skel.compute_world_matrices(&med_pose);
        let clav_rot = med_pose[clavicle_r].rotation.angle_between(rest[clavicle_r].rotation);
        let spine_rot = med_pose[spine_01].rotation.angle_between(rest[spine_01].rotation)
            + med_pose[spine_02].rotation.angle_between(rest[spine_02].rotation)
            + med_pose[spine_03].rotation.angle_between(rest[spine_03].rotation);
        assert!(clav_rot > 1e-3, "clavicle did not engage on medium pull: {clav_rot}");
        assert!(spine_rot > 1e-3, "spine did not engage on medium pull: {spine_rot}");
        assert!(
            (world_pos(&med_w, pelvis) - p_pelvis0).length() < 1e-4,
            "pelvis should remain static on medium pull, moved {}",
            (world_pos(&med_w, pelvis) - p_pelvis0).length()
        );

        // 3. Far over-reach: pelvis translates and hand reaches target within 5mm
        let far_target = p_upper0 + Vec3::new(-0.70, 0.05, 0.70).normalize() * (1.65 * l_arm);
        let far_pose = solve_full_body_limb_pull(&skel, &rest, hand_r, far_target, None, &cfg);
        let far_w = skel.compute_world_matrices(&far_pose);
        let pelvis_shift = (world_pos(&far_w, pelvis) - p_pelvis0).length();
        let hand_err = (world_pos(&far_w, hand_r) - far_target).length();
        assert!(pelvis_shift > 0.05, "pelvis did not translate on far over-reach: {pelvis_shift}");
        assert!(
            hand_err < 0.005,
            "hand did not reach far target within 5mm: err={hand_err}m"
        );

        // 4. Returning to start pose restores cleanly
        let back_pose = solve_full_body_limb_pull(&skel, &rest, hand_r, p_hand0, None, &cfg);
        let back_w = skel.compute_world_matrices(&back_pose);
        assert!((world_pos(&back_w, pelvis) - p_pelvis0).length() < 1e-4);
        assert!((world_pos(&back_w, hand_r) - p_hand0).length() < 1e-4);
        assert!(back_pose[clavicle_r].rotation.angle_between(rest[clavicle_r].rotation) < 1e-4);
        assert!(back_pose[spine_02].rotation.angle_between(rest[spine_02].rotation) < 1e-4);
    }

    fn chain_points(skel: &Skeleton, pose: &[Transform], chain: &[usize]) -> Vec<Vec3> {
        let w = skel.compute_world_matrices(pose);
        chain.iter().map(|&b| world_pos(&w, b)).collect()
    }

    #[test]
    fn fabrik_bends_a_straight_chain_toward_a_target_on_its_own_line() {
        // Straight vertical spine/neck-like chain; target pulled toward the root along the same line.
        let skel = Skeleton {
            bones: vec![
                make_bone("chain_a", None, Vec3::new(0.0, 1.0, 0.0)),
                make_bone("chain_b", Some(0), Vec3::new(0.0, 0.15, 0.0)),
                make_bone("chain_c", Some(1), Vec3::new(0.0, 0.15, 0.0)),
                make_bone("chain_d", Some(2), Vec3::new(0.0, 0.15, 0.0)),
            ],
        };
        let rest = skel.rest_pose();
        let target = Vec3::new(0.0, 1.30, 0.0); // 0.15 short of the straight tip at 1.45
        let solved = solve_fabrik(&skel, &rest, &[0, 1, 2, 3], target, 30, 1e-4, false);
        let pts = chain_points(&skel, &solved, &[0, 1, 2, 3]);
        for w in pts.windows(2) {
            assert!(((w[1] - w[0]).length() - 0.15).abs() < 1e-3, "bone length changed: {pts:?}");
        }
        assert!((pts[3] - target).length() < 2e-3, "tip {:?} did not reach {target:?}", pts[3]);
    }

    #[test]
    fn fabrik_leaves_zero_length_bones_unrotated() {
        // A helper bone sitting exactly on its child has no direction; it must not swing to +Y.
        let skel = Skeleton {
            bones: vec![
                make_bone("upperarm_l", None, Vec3::new(0.0, 1.5, 0.0)),
                make_bone("helper_l", Some(0), Vec3::new(0.3, 0.0, 0.0)),
                make_bone("lowerarm_l", Some(1), Vec3::ZERO),
                make_bone("hand_l", Some(2), Vec3::new(0.3, 0.0, 0.0)),
            ],
        };
        let rest = skel.rest_pose();
        let target = Vec3::new(0.3, 1.8, 0.2);
        let solved = solve_fabrik(&skel, &rest, &[0, 1, 2, 3], target, 30, 1e-4, false);
        assert!(solved.iter().all(|t| t.rotation.is_finite()));
        let pts = chain_points(&skel, &solved, &[0, 1, 2, 3]);
        assert!((pts[3] - target).length() < 5e-3, "tip {:?} vs {target:?}", pts[3]);
    }

    fn straight_leg_skeleton() -> Skeleton {
        Skeleton {
            bones: vec![
                make_bone("pelvis", None, Vec3::new(0.0, 0.95, 0.0)),        // 0
                make_bone("thigh_l", Some(0), Vec3::new(0.1, -0.05, 0.0)),   // 1
                make_bone("calf_l", Some(1), Vec3::new(0.0, -0.45, 0.0)),    // 2
                make_bone("foot_l", Some(2), Vec3::new(0.0, -0.45, 0.0)),    // 3
                make_bone("ball_l", Some(3), Vec3::new(0.0, 0.0, 0.14)),     // 4 (toes point +Z)
            ],
        }
    }

    fn knee_offset_forward(skel: &Skeleton, pose: &[Transform]) -> f32 {
        let w = skel.compute_world_matrices(pose);
        let hip = world_pos(&w, 1);
        let knee = world_pos(&w, 2);
        let ankle = world_pos(&w, 3);
        let line = (ankle - hip).normalize();
        let off = (knee - hip) - line * (knee - hip).dot(line);
        off.dot(Vec3::Z)
    }

    #[test]
    fn two_bone_ik_bends_a_straight_knee_forward() {
        let skel = straight_leg_skeleton();
        let rest = skel.rest_pose();
        // Lift the foot 0.25 up and a bit forward: the leg must fold, and the knee must go to the front.
        let target = Vec3::new(0.1, 0.25, 0.05);
        let solved = solve_two_bone_ik(&skel, &rest, 1, 2, 3, target, None, true);
        let fwd = knee_offset_forward(&skel, &solved);
        assert!(fwd > 0.05, "knee should bend forward, offset along +Z = {fwd}");
    }

    #[test]
    fn two_bone_ik_flips_a_backward_knee_to_the_front() {
        let skel = straight_leg_skeleton();
        let mut pose = skel.rest_pose();
        // Start from a pose where the knee already points backward.
        pose[1].rotation = Quat::from_rotation_x(0.5);
        pose[2].rotation = Quat::from_rotation_x(-1.0);
        assert!(knee_offset_forward(&skel, &pose) < -0.05);
        let target = Vec3::new(0.1, 0.2, 0.0);
        let solved = solve_two_bone_ik(&skel, &pose, 1, 2, 3, target, None, true);
        assert!(knee_offset_forward(&skel, &solved) > 0.05);
        // Without limits the solver keeps the current bend (an explicit request for the raw solve).
        let raw = solve_two_bone_ik(&skel, &pose, 1, 2, 3, target, None, false);
        assert!(knee_offset_forward(&skel, &raw) < 0.0);
    }

    #[test]
    fn joint_limit_override_replaces_the_name_guess() {
        let name = "test_override_only_bone_calf";
        assert!(joint_limit_for(name).is_some());
        let lim = JointLimit { min_deg: Vec3::splat(-5.0), max_deg: Vec3::splat(5.0) };
        set_joint_limit_override(name, Some(lim));
        assert_eq!(joint_limit_for(name), Some(lim));
        assert_eq!(joint_limit_overrides().get(name), Some(&lim));
        set_joint_limit_override(name, None);
        assert_eq!(joint_limit_for(name), infer_joint_limit(name));
    }
}
