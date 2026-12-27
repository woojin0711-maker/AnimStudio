use std::collections::{BTreeMap, BTreeSet};
use std::cell::RefCell;

use glam::{EulerRot, Mat3, Mat4, Quat, Vec3};
use serde::{Deserialize, Serialize};

use crate::limbs::read_body;
use crate::pose_tools::set_world_rotation;
use crate::skeleton::{Skeleton, Transform};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum KinematicMode {
    Fk,
    Ik,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum BodyPartGroup {
    Torso,
    Head,
    LeftArm,
    RightArm,
    Fingers,
    LeftLeg,
    RightLeg,
    LeftWing,
    RightWing,
    Tail,
    Other,
}

impl BodyPartGroup {
    /// Every part, in the order lists show them.
    pub const ALL: [BodyPartGroup; 11] = [
        BodyPartGroup::Torso,
        BodyPartGroup::Head,
        BodyPartGroup::LeftArm,
        BodyPartGroup::RightArm,
        BodyPartGroup::Fingers,
        BodyPartGroup::LeftLeg,
        BodyPartGroup::RightLeg,
        BodyPartGroup::LeftWing,
        BodyPartGroup::RightWing,
        BodyPartGroup::Tail,
        BodyPartGroup::Other,
    ];

    /// Korean and English name. On a four-legged body the arm parts are the front legs.
    pub fn labels(self, four_legged: bool) -> (&'static str, &'static str) {
        match (self, four_legged) {
            (BodyPartGroup::Torso, _) => ("몸통", "Torso"),
            (BodyPartGroup::Head, _) => ("머리", "Head"),
            (BodyPartGroup::LeftArm, false) => ("왼팔", "L Arm"),
            (BodyPartGroup::RightArm, false) => ("오른팔", "R Arm"),
            (BodyPartGroup::LeftLeg, false) => ("왼다리", "L Leg"),
            (BodyPartGroup::RightLeg, false) => ("오른다리", "R Leg"),
            (BodyPartGroup::LeftArm, true) => ("왼앞다리", "L Foreleg"),
            (BodyPartGroup::RightArm, true) => ("오른앞다리", "R Foreleg"),
            (BodyPartGroup::LeftLeg, true) => ("왼뒷다리", "L Hind Leg"),
            (BodyPartGroup::RightLeg, true) => ("오른뒷다리", "R Hind Leg"),
            (BodyPartGroup::Fingers, _) => ("손가락", "Fingers"),
            (BodyPartGroup::LeftWing, _) => ("왼날개", "L Wing"),
            (BodyPartGroup::RightWing, _) => ("오른날개", "R Wing"),
            (BodyPartGroup::Tail, _) => ("꼬리", "Tail"),
            (BodyPartGroup::Other, _) => ("기타", "Other"),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PartKinematicConfig {
    /// Parts dragged by IK. The others swing by FK.
    pub ik_parts: BTreeSet<BodyPartGroup>,
    pub bone_overrides: BTreeMap<usize, KinematicMode>,
    /// Last joints of the limbs that stay where they are while other bones move.
    pub pinned: BTreeSet<usize>,
    pub full_body_pull: bool,
    pub body_pull_strength: f32,
    pub apply_limits: bool,
    /// Runtime model index. Always derived from the current attachment.
    #[serde(skip)]
    pub grip_bone: Option<usize>,
    /// Move drags translate the grabbed bones themselves, ignoring FK/IK. Any FK/IK switch turns it off.
    #[serde(default)]
    pub free_move: bool,
}

impl Default for PartKinematicConfig {
    fn default() -> Self {
        Self {
            ik_parts: BTreeSet::new(),
            bone_overrides: BTreeMap::new(),
            pinned: BTreeSet::new(),
            full_body_pull: true,
            body_pull_strength: 1.0,
            apply_limits: true,
            grip_bone: None,
            free_move: false,
        }
    }
}

impl PartKinematicConfig {
    pub fn set_all(&mut self, mode: KinematicMode) {
        for part in BodyPartGroup::ALL {
            self.set_group_mode(part, mode);
        }
        self.bone_overrides.clear();
    }

    pub fn mode_for_group(&self, group: BodyPartGroup) -> KinematicMode {
        if self.ik_parts.contains(&group) { KinematicMode::Ik } else { KinematicMode::Fk }
    }

    pub fn set_group_mode(&mut self, group: BodyPartGroup, mode: KinematicMode) {
        self.free_move = false;
        match mode {
            KinematicMode::Ik => self.ik_parts.insert(group),
            KinematicMode::Fk => self.ik_parts.remove(&group),
        };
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
        !self.ik_parts.is_empty() || self.bone_overrides.values().any(|&m| m == KinematicMode::Ik)
    }

    /// True when every one of `parts` and every single-bone setting is in `mode`.
    pub fn all_in(&self, parts: &[BodyPartGroup], mode: KinematicMode) -> bool {
        parts.iter().all(|&g| self.mode_for_group(g) == mode) && self.bone_overrides.values().all(|&m| m == mode)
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
    if is_attachment(&tokenize_bone_name(bone_name)) {
        return None; // a neckcloth is no neck
    }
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
    } else if n.contains("clavicle") || n.contains("collar") || n.contains("shoulder") {
        Some(JointLimit {
            min_deg: Vec3::splat(-55.),
            max_deg: Vec3::splat(55.),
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

thread_local! {
    /// Per-bone joint limits the user set by hand, keyed by bone name. They replace the
    /// name-based guess from [`infer_joint_limit`] everywhere a limit is applied (IK, ragdoll).
    /// They belong to the character this thread works on: `AnimSession::execute_rpc` puts its own in before each
    /// call, and work sent to another thread has to take them along.
    static JOINT_LIMIT_OVERRIDES: RefCell<BTreeMap<String, JointLimit>> = const { RefCell::new(BTreeMap::new()) };
    /// Per-bone body-way ranges the user set, keyed by bone name. They come before [`JOINT_LIMIT_OVERRIDES`].
    static ANATOMICAL_LIMIT_OVERRIDES: RefCell<BTreeMap<String, AnatomicalJointLimit>> = const { RefCell::new(BTreeMap::new()) };
}

/// Replaces every user override at once (used when a project is loaded).
pub fn set_joint_limit_overrides(overrides: BTreeMap<String, JointLimit>) {
    JOINT_LIMIT_OVERRIDES.set(overrides);
}

/// A copy of the current user overrides (used when a project is saved).
pub fn joint_limit_overrides() -> BTreeMap<String, JointLimit> {
    JOINT_LIMIT_OVERRIDES.with_borrow(BTreeMap::clone)
}

/// Sets (`Some`) or removes (`None`) the override for one bone.
pub fn set_joint_limit_override(bone_name: &str, limit: Option<JointLimit>) {
    JOINT_LIMIT_OVERRIDES.with_borrow_mut(|map| match limit {
        Some(lim) => map.insert(bone_name.to_string(), lim),
        None => map.remove(bone_name),
    });
}

/// A user's range for one joint read the body's way: degrees it bends its own way, the wrong way,
/// to the side and in twist. 180 or more on all four means the user freed it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct AnatomicalJointLimit {
    pub bend_deg: f32,
    pub reverse_deg: f32,
    pub swing_deg: f32,
    pub twist_deg: f32,
    #[serde(default)]
    pub inside_deg: Option<f32>,
    #[serde(default)]
    pub reverse_twist_deg: Option<f32>,
    /// Bits in a partial edit that still follow the dynamic body defaults.
    #[serde(default)]
    pub inherited: u8,
    /// Keep older project X/Y/Z directions when editing a single field.
    #[serde(default)]
    pub local_axes: bool,
}

impl AnatomicalJointLimit {
    pub fn values(self) -> [f32; 6] {
        [self.bend_deg, self.swing_deg, self.reverse_deg, self.inside_deg.unwrap_or(self.swing_deg),
         self.twist_deg, self.reverse_twist_deg.unwrap_or(self.twist_deg)]
    }

    pub fn from_values([bend_deg, swing_deg, reverse_deg, inside, twist_deg, reverse_twist]: [f32; 6], inherited: u8) -> Self {
        Self {
            bend_deg,
            swing_deg,
            reverse_deg,
            inside_deg: Some(inside),
            twist_deg,
            reverse_twist_deg: Some(reverse_twist),
            inherited,
            local_axes: false,
        }
    }

    pub fn resolve(self, defaults: [f32; 6]) -> [f32; 6] {
        let a = self.values();
        std::array::from_fn(|i| if self.inherited & (1 << i) != 0 { defaults[i] } else { a[i].clamp(0., 180.) })
    }

    pub fn is_free(&self) -> bool {
        self.inherited == 0 && self.values().iter().all(|&d| d >= 180.0)
    }
}

pub fn anatomical_limit_overrides() -> BTreeMap<String, AnatomicalJointLimit> {
    ANATOMICAL_LIMIT_OVERRIDES.with_borrow(BTreeMap::clone)
}

pub fn set_anatomical_limit_overrides(overrides: BTreeMap<String, AnatomicalJointLimit>) {
    ANATOMICAL_LIMIT_OVERRIDES.set(overrides);
}

pub fn clear_anatomical_limit_overrides() {
    set_anatomical_limit_overrides(BTreeMap::new());
}

/// Sets (`Some`) or removes (`None`) the body-way range of one bone.
pub fn set_anatomical_limit_override(bone_name: &str, limit: Option<AnatomicalJointLimit>) {
    ANATOMICAL_LIMIT_OVERRIDES.with_borrow_mut(|map| match limit {
        Some(l) => map.insert(bone_name.to_string(), l),
        None => map.remove(bone_name),
    });
}

/// The limit to apply to a bone: the user's override when there is one, otherwise the guess
/// from its name.
pub fn joint_limit_for(bone_name: &str) -> Option<JointLimit> {
    if ANATOMICAL_LIMIT_OVERRIDES.with_borrow(|map| map.contains_key(bone_name)) {
        return None;
    }
    JOINT_LIMIT_OVERRIDES
        .with_borrow(|map| map.get(bone_name).copied())
        .or_else(|| infer_joint_limit(bone_name))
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

pub(crate) fn find_non_twist_parent(skeleton: &Skeleton, mut bone_idx: usize) -> Option<usize> {
    loop {
        let p = skeleton.bones.get(bone_idx)?.parent?;
        if !is_twist_name(&skeleton.bones.get(p)?.name) {
            return Some(p);
        }
        bone_idx = p;
    }
}

/// A bone that only spreads the twist of the one above it (`lowerarm_twist_01_l`, `LeftForeArmRoll`).
pub(crate) fn is_twist_name(name: &str) -> bool {
    name.to_ascii_lowercase().contains("twist") || has_any_token(&tokenize_bone_name(name), &["roll"])
}

/// The joints that bring `end_bone` somewhere: its whole limb's, or up to two above it. Never one that carries the
/// body or a limb, because turning the hips to move the root of a tail turns everything. `None` when none is left.
pub fn ik_joints(skeleton: &Skeleton, end_bone: usize) -> Option<Vec<usize>> {
    let body = read_body(skeleton);
    if let Some(limb) = body.limbs.iter().find(|l| l.end() == end_bone) {
        return Some(limb.joints.clone());
    }
    let mut joints = vec![end_bone];
    while let Some(p) = find_non_twist_parent(skeleton, joints[0]).filter(|&p| joints.len() < 3 && !body.carries(skeleton, p)) {
        joints.insert(0, p);
    }
    (joints.len() > 1).then_some(joints)
}

/// Brings `end_b` to `target_world` with the middle joint on the side of `pole_world`.
pub fn solve_two_bone_ik(
    skeleton: &Skeleton,
    local_pose: &[Transform],
    root_b: usize,
    mid_b: usize,
    end_b: usize,
    target_world: Vec3,
    pole_world: Vec3,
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

    let pole_hint = pole_world - p0;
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

    let chain = [root_b, mid_b, end_b];
    aim_chain(skeleton, &mut pose, &chain, &[p0, p1_goal, p2_goal], false);
    let body = read_body(skeleton);
    if !body.four_legged && body.limb_ending_at(end_b).is_some_and(|l| !l.stands && l.joints == chain) {
        crate::anatomy::align_elbow_plane(skeleton, &world0, &mut pose, root_b, mid_b);
    }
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

    aim_chain(skeleton, &mut pose, chain, &pts, apply_limits);
    pose
}

/// Turns the bones of `chain` top-down so each joint comes to its point in `pts`.
fn aim_chain(skeleton: &Skeleton, pose: &mut [Transform], chain: &[usize], pts: &[Vec3], apply_limits: bool) {
    for i in 0..(chain.len() - 1) {
        let cur_b = chain[i];
        let next_b = chain[i + 1];
        let world_now = skeleton.compute_world_matrices(pose);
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
        let before = apply_limits.then(|| pose.to_vec());
        pose[cur_b].rotation = (p_rot.inverse() * dq * p_rot * pose[cur_b].rotation).normalize();
        if let Some(before) = before {
            // Let the common policy choose anatomical, legacy or fallback axes once.
            crate::anatomy::clamp_pose_to_joint_limits(skeleton, &before, pose, &[cur_b]);
        }
    }
}

/// Automatic foot placement only. Reserve ten degrees of knee flexion without
/// changing the end point of a manual IK drag.
pub(crate) fn knee_reach(a: f32, b: f32) -> f32 {
    (a*a + b*b + 2.*a*b*10f32.to_radians().cos()).sqrt()
}

/// Puts the last of `joints` at `target_world`. Every joint between turns about its own hinge, all by the same
/// share, so a dog's leg stays a zigzag and an elbow keeps its side. Then the whole limb swings over to the target,
/// and with a `pole_world` it rolls until its bend points there. The limb starts out as the world pose `bend_of`
/// holds it, or as it is. With limits on, a knee bent backwards comes round to its own side.
/// The same anatomical and user limits as in FK apply before and after re-aiming.
pub fn solve_limb_ik(
    skeleton: &Skeleton,
    local_pose: &[Transform],
    joints: &[usize],
    target_world: Vec3,
    pole_world: Option<Vec3>,
    bend_of: Option<&[Mat4]>,
    apply_limits: bool,
) -> Vec<Transform> {
    let limiter = apply_limits.then(|| crate::anatomy::Limiter::new(skeleton));
    solve_limb_with_limits(skeleton, local_pose, joints, target_world, pole_world, bend_of, limiter.as_ref())
}

pub(crate) fn solve_limb_with_limits(
    skeleton: &Skeleton,
    local_pose: &[Transform],
    joints: &[usize],
    target_world: Vec3,
    pole_world: Option<Vec3>,
    bend_of: Option<&[Mat4]>,
    limiter: Option<&crate::anatomy::Limiter>,
) -> Vec<Transform> {
    let apply_limits = limiter.is_some();
    let mut pose = local_pose.to_vec();
    if joints.len() < 2 || joints.iter().any(|&b| b >= pose.len()) || !target_world.is_finite() {
        return pose;
    }
    let now = skeleton.compute_world_matrices(&pose);
    let origin = world_pos(&now, joints[0]);
    let target = target_world - origin;
    let mut turns: Vec<Quat> = joints.iter().map(|&b| world_rot(bend_of.unwrap_or(&now), b)).collect();
    // The way from each joint to the next.
    let mut bones: Vec<Vec3> = joints
        .windows(2)
        .zip(&turns)
        .map(|(w, &turn)| turn * (world_rot(&now, w[0]).inverse() * (world_pos(&now, w[1]) - world_pos(&now, w[0]))))
        .collect();
    let body = read_body(skeleton);
    let nature: Vec<Vec3> = match body.limbs.iter().find(|l| l.joints == joints) {
        Some(limb) => limb.folds.iter().zip(&turns).map(|(&fold, &turn)| turn * fold).collect(),
        None => vec![Vec3::ZERO; bones.len() - 1],
    };

    let mut folds = folds_between(&bones);
    // A custom hinge (including a free one) must reach the final policy
    // before the solver guesses which way it is allowed to fold.
    let automatic = apply_limits && !ANATOMICAL_LIMIT_OVERRIDES.with_borrow(|map| {
        joints[1..joints.len() - 1].iter().any(|&b| map.contains_key(&skeleton.bones[b].name))
    });
    if let ([fold], [own_side]) = (&mut folds[..], &nature[..]) {
        if automatic && own_side.length() >= SURE_FOLD && fold.dot(*own_side) < 0.0 {
            let hinge = own_side.normalize();
            let back = hinge.dot(bones[0].cross(bones[1])).atan2(bones[0].reject_from_normalized(hinge).dot(bones[1]));
            let over = Quat::from_axis_angle(hinge, -2.0 * back);
            bones[1] = over * bones[1];
            turns[1] = over * turns[1];
            *fold = folds_between(&bones)[0];
        }
    }
    // A limb that is nearly straight folds the way it does by nature, a bent one goes on as it is bent.
    let sharpest = folds.iter().map(|f| f.length()).fold(0.0, f32::max);
    let own = smoothstep(0.09, 0.35, sharpest);
    let mut hinges: Vec<Vec3> = folds.iter().zip(&nature).map(|(&f, &n)| f * own + n * (1.0 - own)).collect();
    if hinges.iter().all(|h| h.length() < 1e-3) {
        if let Some(h) = hinges.first_mut() {
            *h = bones[0].cross(Vec3::Y).normalize_or(Vec3::X);
        }
    }
    let quickest = hinges.iter().map(|h| h.length()).fold(1e-6, f32::max);
    let deepest: f32 = if automatic { 2.7 } else { 3.05 };
    // Share -1 is the limb stretched straight, 0 as it is, 1 with its quickest joint folded all the way.
    let shape = |share: f32| {
        let (mut turn, mut end) = (Quat::IDENTITY, bones[0]);
        let mut at = vec![turn];
        for (i, &fold) in folds.iter().enumerate() {
            let more = if share < 0.0 {
                fold * share
            } else {
                (hinges[i] * (share * deepest / quickest)).clamp_length_max((deepest - fold.length()).max(0.0))
            };
            turn *= Quat::from_scaled_axis(more);
            end += turn * bones[i + 1];
            at.push(turn);
        }
        (at, end)
    };
    let want = target.length();
    let length = |share: f32| shape(share).1.length();
    let between = |mut long: f32, mut short: f32| {
        for _ in 0..24 {
            let mid = 0.5 * (long + short);
            if length(mid) > want { long = mid } else { short = mid }
        }
        0.5 * (long + short)
    };
    let share = if want >= length(-1.0) {
        -1.0
    } else if want >= length(0.0) {
        between(-1.0, 0.0)
    } else {
        // The first fold that is short enough. A target nearer than the limb can fold gets the closest there is.
        let steps = || (0..=120).map(|k| k as f32 / 30.0);
        match steps().find(|&s| length(s) <= want) {
            Some(s) => between(s - 1.0 / 30.0, s),
            None => steps().min_by(|&a, &b| length(a).total_cmp(&length(b))).unwrap_or(0.0),
        }
    };

    let (at, end) = shape(share);
    let line = target.normalize_or(end.normalize_or(Vec3::NEG_Y));
    let mut aim = Quat::from_rotation_arc(end.normalize_or(line), line);
    if let Some(pole) = pole_world {
        let mut joint = Vec3::ZERO;
        let off_line = at.iter().zip(&bones).map(|(&turn, &bone)| {
            joint += aim * (turn * bone);
            joint.reject_from_normalized(line)
        });
        let widest = off_line.max_by(|a, b| a.length_squared().total_cmp(&b.length_squared())).unwrap_or_default();
        let to_pole = (pole - origin).reject_from_normalized(line);
        aim = Quat::from_axis_angle(line, line.dot(widest.cross(to_pole)).atan2(widest.dot(to_pole))) * aim;
    }
    let moving = &joints[..joints.len() - 1];
    for (i, &b) in moving.iter().enumerate() {
        set_world_rotation(skeleton, &mut pose, b, aim * at[i] * turns[i]);
    }
    let Some(limiter) = limiter else { return pose };
    let pending = joints.last().copied();
    if !limiter.clamp_impl(skeleton, local_pose, &mut pose, moving, pending).is_empty() {
        // One had to give: at least point what is left at the target.
        let now = skeleton.compute_world_matrices(&pose);
        let end = (world_pos(&now, joints[joints.len() - 1]) - origin).normalize_or(line);
        apply_world_rotation_delta(skeleton, &mut pose, joints[0], Quat::from_rotation_arc(end, line), false);
        limiter.clamp_impl(skeleton, local_pose, &mut pose, moving, pending);
    }
    pose
}

/// From this angle on (about 11 degrees) the rest pose shows for sure which way a joint folds.
pub(crate) const SURE_FOLD: f32 = 0.2;

/// How each bone is turned against the one before it: axis times angle.
pub(crate) fn folds_between(bones: &[Vec3]) -> Vec<Vec3> {
    let mut dir = Vec3::NEG_Y;
    let dirs: Vec<Vec3> = bones
        .iter()
        .map(|b| {
            // A helper joint that sits on the next one has no direction of its own.
            dir = b.try_normalize().filter(|_| b.length() > 1e-4).unwrap_or(dir);
            dir
        })
        .collect();
    dirs.windows(2).map(|w| Quat::from_rotation_arc(w[0], w[1]).to_scaled_axis()).collect()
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
    let before = apply_limits.then(|| pose.to_vec());
    pose[bone_idx].rotation = (p_rot.inverse() * dq_world.normalize() * p_rot * pose[bone_idx].rotation).normalize();
    if let Some(before) = before {
        crate::anatomy::clamp_pose_to_joint_limits(skeleton, &before, pose, &[bone_idx]);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BoneSide {
    Left,
    Right,
}

pub(crate) fn tokenize_bone_name(name: &str) -> Vec<String> {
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

/// The side a name gives, also when it is joined with front or back (`leg_fl`, `RR_Hoof`).
pub(crate) fn detect_side_from_tokens(tokens: &[String]) -> Option<BoneSide> {
    let mut side = None;
    for tok in tokens {
        match tok.as_str() {
            "left" | "l" | "lf" | "fl" | "bl" | "rl" | "hl" | "lb" | "lh" => side = Some(BoneSide::Left),
            "right" | "r" | "rt" | "fr" | "br" | "rr" | "hr" | "rf" | "rb" | "rh" => side = Some(BoneSide::Right),
            _ => {}
        }
    }
    side
}

pub(crate) fn has_any_token(tokens: &[String], needles: &[&str]) -> bool {
    tokens.iter().any(|t| needles.iter().any(|&n| t == n))
}

pub(crate) fn is_finger(tokens: &[String]) -> bool {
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
    has_any_token(tokens, FINGER_TOKENS)
}

/// Cloth, hair and props: they hang from the body and are no part of it.
/// Cloth, hair and straps: they hang from the body and never hold it up.
pub(crate) fn is_cloth(tokens: &[String]) -> bool {
    const CLOTH_TOKENS: &[&str] = &[
        "cape", "cloak", "skirt", "cloth", "hair", "phys", "strap", "jess", "scarf", "ribbon", "robe", "coat", "mantle",
        "tassel", "dress", "veil",
    ];
    has_any_token(tokens, CLOTH_TOKENS)
}

pub(crate) fn is_attachment(tokens: &[String]) -> bool {
    is_cloth(tokens) || has_any_token(tokens, &["weapon", "sword", "shield", "prop", "socket"])
}

fn is_finger_or_attachment(tokens: &[String]) -> bool {
    is_finger(tokens) || is_attachment(tokens)
}

pub(crate) fn is_arm_tokens(tokens: &[String]) -> bool {
    const ARM_TOKENS: &[&str] = &[
        "clavicle",
        "collar",
        "shoulder",
        "scapula",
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

pub(crate) fn is_leg_tokens(tokens: &[String], side: Option<BoneSide>) -> bool {
    const LEG_TOKENS: &[&str] = &[
        "thigh",
        "upleg",
        "upperleg",
        "calf",
        "shin",
        "lowerleg",
        "leg",
        "foreleg",
        "frontleg",
        "hindleg",
        "backleg",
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

pub(crate) fn is_head_tokens(tokens: &[String]) -> bool {
    const HEAD_TOKENS: &[&str] = &["neck", "head", "jaw", "eye", "eyes"];
    has_any_token(tokens, HEAD_TOKENS)
}

pub(crate) fn is_torso_tokens(tokens: &[String], side: Option<BoneSide>) -> bool {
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
    read_body(skeleton).parts.get(bone_index).copied().unwrap_or(BodyPartGroup::Other)
}

pub(crate) fn is_strict_descendant(skeleton: &Skeleton, candidate: usize, ancestor: usize) -> bool {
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

/// True for the bone that carries the whole body and for those above it.
pub(crate) fn is_pelvis_or_root_bone(skeleton: &Skeleton, bone_idx: usize) -> bool {
    let Some(bone) = skeleton.bones.get(bone_idx) else {
        return false;
    };
    let hub = read_body(skeleton).hub;
    bone.parent.is_none()
        || hub.is_some_and(|h| is_ancestor_or_eq(skeleton, bone_idx, h))
        || !hub.is_some_and(|h| is_strict_descendant(skeleton, bone_idx, h))
            && has_any_token(&tokenize_bone_name(&bone.name), &["armature", "root", "pelvis", "hips", "cog"])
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

    // 1. Pelvis, or the root when nothing carries the body.
    chains.pelvis =
        read_body(skeleton).hub.or_else(|| skeleton.bones.iter().position(|b| b.parent.is_none())).or(Some(0));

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

/// Puts the pinned limbs back where they end in `reference_pose`. The limb `grabbed` is the end of goes free;
/// a knee or elbow being dragged keeps the bend the drag gives it.
fn apply_pinned_limbs_ik_except(
    skeleton: &Skeleton,
    reference_pose: &[Transform],
    current_pose: &[Transform],
    cfg: &PartKinematicConfig,
    grabbed: Option<usize>,
) -> Vec<Transform> {
    let mut pose = current_pose.to_vec();
    if cfg.pinned.is_empty() {
        return pose;
    }
    let body = read_body(skeleton);
    let ref_world = skeleton.compute_world_matrices(reference_pose);

    let limiter = cfg.apply_limits.then(|| crate::anatomy::Limiter::with_grip(skeleton, cfg.grip_bone));
    for limb in body.limbs.iter().filter(|l| cfg.pinned.contains(&l.end())) {
        if grabbed.is_some_and(|g| limb.is_end(g)) {
            continue;
        }
        let end = limb.end();
        let (target, rot) = (world_pos(&ref_world, end), world_rot(&ref_world, end));
        let now = skeleton.compute_world_matrices(&pose);
        if world_pos(&now, end).distance(target) < 1e-6 && world_rot(&now, end).angle_between(rot) < 1e-4 {
            continue; // nothing moved it: leave its keys alone
        }
        // The bend comes from the reference pose, so moving the pelvis sideways does not tilt the knee.
        let bend_of = (!grabbed.is_some_and(|g| limb.joints.contains(&g))).then_some(&ref_world[..]);
        pose = solve_limb_with_limits(skeleton, &pose, &limb.joints, target, None, bend_of, limiter.as_ref());
        // Pinned feet stay flat and hands keep their grip.
        set_world_rotation(skeleton, &mut pose, end, rot);
        if let Some(l) = &limiter {
            l.clamp(skeleton, current_pose, &mut pose, &limb.joints);
        }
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
    apply_limits: bool,
) -> Vec<Transform> {
    let mut pose = base_pose.to_vec();
    if bone_index >= pose.len() || delta_world.length_squared() < 1e-12 {
        return pose;
    }
    if is_pelvis_or_root_bone(skeleton, bone_index) {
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
        apply_world_rotation_delta(skeleton, &mut pose, parent_idx, dq, apply_limits);
    }
    pose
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
    let body = read_body(skeleton);
    let Some(limb) = body.limb_ending_at(end_bone) else {
        return match ik_joints(skeleton, end_bone) {
            Some(joints) => solve_limb_ik(skeleton, base_pose, &joints, target_world, pole_world, None, cfg.apply_limits),
            None => base_pose.to_vec(),
        };
    };
    let base_world = skeleton.compute_world_matrices(base_pose);
    let p_end0 = world_pos(&base_world, limb.end());
    // Dragging the toe moves the ankle by as much.
    let target_world = target_world - (world_pos(&base_world, end_bone) - p_end0);
    let solve_limb = |pose: &[Transform]| {
        solve_limb_ik(skeleton, pose, &limb.joints, target_world, pole_world, None, cfg.apply_limits)
    };

    let strength = cfg.body_pull_strength.clamp(0.0, 1.0);
    if !cfg.full_body_pull || strength <= 1e-4 {
        return solve_limb(base_pose);
    }
    let chains = detect_humanoid_chains(skeleton);
    let root = limb.joints[0];
    let p_root0 = world_pos(&base_world, root);
    let reach: f32 =
        limb.joints.windows(2).map(|w| world_pos(&base_world, w[0]).distance(world_pos(&base_world, w[1]))).sum();
    let pull_dist = (target_world - p_end0).length();
    if reach < 1e-4 || pull_dist < 1e-5 {
        return base_pose.to_vec();
    }

    if !limb.stands {
        let pull_fade = smoothstep(0.0, 0.015 * reach, pull_dist);

        let mut pose = base_pose.to_vec();

        // Stage 1: Clavicle protraction (smoothstep 0.82..1.05 * reach, capped 22 deg)
        let d0 = (target_world - p_root0).length();
        let t1 = smoothstep(0.82 * reach, 1.05 * reach, d0) * pull_fade;
        if let Some(clav) = limb.carrier {
            if t1 > 1e-5 {
                let p_clav = world_pos(&base_world, clav);
                let cur_dir = (p_root0 - p_clav).normalize_or(Vec3::X);
                let goal_dir = (target_world - p_clav).normalize_or(cur_dir);
                // At an opposite target the rotation axis flips. Fade the turn there.
                let axis = cur_dir.cross(goal_dir);
                let angle = axis.length().min(1.0).asin();
                let axis = axis.normalize_or_zero();
                let clamped_angle = (angle * t1 * strength).min(22.0_f32.to_radians() * strength);
                if clamped_angle > 1e-5 && axis.is_finite() {
                    let dq = Quat::from_axis_angle(axis, clamped_angle);
                    apply_world_rotation_delta(skeleton, &mut pose, clav, dq, cfg.apply_limits);
                }
            }
        }

        // Stage 2: Torso axial yaw twist (max 32 deg * strength) + spine bend/lean (max 38 deg * strength)
        let world1 = skeleton.compute_world_matrices(&pose);
        let p_upper1 = world_pos(&world1, root);
        let d1 = (target_world - p_upper1).length();
        if d1 > 0.93 * reach && !chains.spine_chain.is_empty() {
            let t2 = smoothstep(0.93 * reach, 1.30 * reach, d1) * pull_fade;
            if t2 > 1e-5 {
                let spine_base_pos = world_pos(&world1, chains.spine_chain[0]);
                let spine_top_pos = world_pos(&world1, *chains.spine_chain.last().unwrap());
                let spine_up = if chains.spine_chain.len() >= 2 {
                    (spine_top_pos - spine_base_pos).normalize_or(Vec3::Y)
                } else {
                    Vec3::Y
                };

                // A signed angle jumps from +pi to -pi across the body. The signed
                // lateral component instead fades at both the opposite and overhead axes.
                // Use the original shoulder so clavicle movement cannot flip the yaw.
                let sh_rel = p_root0 - spine_top_pos;
                let shoulder = (sh_rel - spine_up * sh_rel.dot(spine_up)).normalize_or_zero();
                let direction = (target_world - spine_top_pos).normalize_or_zero();
                let lateral = spine_up.dot(shoulder.cross(direction));
                let max_yaw = 32.0_f32.to_radians() * strength;
                let yaw_angle = (lateral * t2 * strength).clamp(-max_yaw, max_yaw);

                // Lean the spine itself toward the target. The shoulder's lateral offset
                // belongs to the yaw calculation, not the spine's neutral axis.
                let goal_v = (target_world - spine_base_pos).normalize_or(spine_up);
                let bend = spine_up.cross(goal_v);
                let bend_axis = bend.normalize_or_zero();
                let bend_raw = bend.length().min(1.0).asin();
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

        // Stage 3: Pelvis world translation when d2 > 0.996 * reach
        let world2 = skeleton.compute_world_matrices(&pose);
        let p_upper2 = world_pos(&world2, root);
        let to_target2 = target_world - p_upper2;
        let d2 = to_target2.length();
        if d2 > 0.996 * reach {
            if let Some(pelvis) = chains.pelvis {
                let dir = to_target2 / d2;
                let pelvis_delta = dir * (d2 - 0.996 * reach) * strength;
                translate_bone_world(skeleton, &mut pose, pelvis, pelvis_delta);
            }
        }

        // Stage 4: Exact limb IK + other pinned limbs
        pose = solve_limb(&pose);
        return apply_pinned_limbs_ik_except(skeleton, base_pose, &pose, cfg, Some(end_bone));
    }

    // A limb that carries the body: the body leans a little and follows what the leg cannot reach.
    let mut pose = base_pose.to_vec();
    let d0 = (target_world - p_root0).length();
    if d0 > 0.995 * reach {
        if let Some(pelvis) = chains.pelvis {
            // Gentle pelvis tilt (max 14 deg * strength)
            let p_pelvis = world_pos(&base_world, pelvis);
            let hip_rel = p_root0 - p_pelvis;
            if hip_rel.length_squared() > 1e-6 {
                let cur_v = hip_rel.normalize();
                let goal_v = (target_world - p_pelvis).normalize_or(cur_v);
                let (axis, angle) = Quat::from_rotation_arc(cur_v, goal_v).to_axis_angle();
                let tilt_t = smoothstep(0.995 * reach, 1.35 * reach, d0);
                let clamped = (angle * tilt_t * strength).min(14.0_f32.to_radians() * strength);
                if clamped > 1e-5 && axis.is_finite() {
                    let dq = Quat::from_axis_angle(axis, clamped);
                    apply_world_rotation_delta(skeleton, &mut pose, pelvis, dq, false);
                }
            }
            // Pelvis translation by remaining deficit
            let world1 = skeleton.compute_world_matrices(&pose);
            let to_target1 = target_world - world_pos(&world1, root);
            let d1 = to_target1.length();
            if d1 > 0.995 * reach {
                let pelvis_delta = (to_target1 / d1) * (d1 - 0.995 * reach) * strength;
                translate_bone_world(skeleton, &mut pose, pelvis, pelvis_delta);
            }
        }
    }

    pose = solve_limb(&pose);
    apply_pinned_limbs_ik_except(skeleton, base_pose, &pose, cfg, Some(end_bone))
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
        if is_pelvis_or_root_bone(skeleton, active_bone) {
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
                if is_pelvis_or_root_bone(skeleton, b) {
                    translate_bone_world(skeleton, &mut pose, b, delta_world);
                    moved_root = true;
                } else {
                    pose = solve_fk_drag_swing(skeleton, &pose, b, delta_world, cfg.apply_limits);
                }
            }
            if moved_root {
                pose = apply_pinned_limbs_ik(skeleton, base_pose, &pose, cfg);
            }
            return pose;
        }
        return solve_fk_drag_swing(skeleton, base_pose, active_bone, delta_world, cfg.apply_limits);
    }

    // Each independent effector has its own original world target.
    if target_bones.len() > 1 {
        let mut pose = base_pose.to_vec();
        for &b in target_bones {
            if b >= pose.len() || target_bones.iter().any(|&other| other < pose.len() && other != b && is_strict_descendant(skeleton, other, b)) {
                continue;
            }
            let world = skeleton.compute_world_matrices(&pose);
            let delta = world_pos(base_world,b) + delta_world - world_pos(&world,b);
            pose = solve_viewport_translate_drag(skeleton,&pose,&world,&[b],b,delta,cfg,floor_clamp_y);
        }
        return pose;
    }

    // IK Route 1: Pelvis / Root / Armature direct world translation + pinned limbs
    if is_pelvis_or_root_bone(skeleton, active_bone) {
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
                if !is_pelvis_or_root_bone(skeleton, p) {
                    chain.insert(0, p);
                }
            }
        }
        if chain.len() >= 2 {
            return solve_fabrik(skeleton, base_pose, &chain, target_world, 16, 1e-4, cfg.apply_limits);
        }
        return solve_fk_drag_swing(skeleton, base_pose, active_bone, delta_world, cfg.apply_limits);
    }

    // IK Route 4: Arms & Legs
    let body = read_body(skeleton);
    let mut target_world = world_pos(base_world, active_bone) + delta_world;
    if let Some(limb) = body.limb_of(active_bone) {
        if limb.is_end(active_bone) {
            if let Some(floor_y) = floor_clamp_y {
                target_world.y = target_world.y.max(floor_y);
            }
            return solve_full_body_limb_pull(skeleton, base_pose, active_bone, target_world, None, cfg);
        }
        // An inner joint is swung by the joints above it, the top one and the shoulder by what carries them.
        let pose = match limb.joints.iter().position(|&b| b == active_bone) {
            Some(i) if i > 0 => {
                solve_fabrik(skeleton, base_pose, &limb.joints[..=i], target_world, 8, 1e-4, cfg.apply_limits)
            }
            _ => solve_fk_drag_swing(skeleton, base_pose, active_bone, delta_world, cfg.apply_limits),
        };
        return apply_pinned_limbs_ik_except(skeleton, base_pose, &pose, cfg, Some(active_bone));
    }

    // IK Route 5: anything else bends along its own chain strictly below the pelvis: three bones,
    // or a tail, wing or second neck over its whole length.
    let branches = |b: usize| skeleton.bones.iter().filter(|c| c.parent == Some(b)).count() > 1;
    let mut rev = vec![active_bone];
    while let Some(p) = find_non_twist_parent(skeleton, rev[rev.len() - 1]) {
        let leaves = rev.get(1).is_some_and(|&first| body.parts[p] != body.parts[first]);
        if is_pelvis_or_root_bone(skeleton, p)
            || leaves
            || rev.len() > 3 && (branches(p) || body.limb_of(p).is_some())
        {
            break;
        }
        rev.push(p);
    }
    rev.reverse();
    if rev.len() >= 2 {
        solve_fabrik(skeleton, base_pose, &rev, target_world, 16, 1e-4, cfg.apply_limits)
    } else {
        solve_fk_drag_swing(skeleton, base_pose, active_bone, delta_world, cfg.apply_limits)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::skeleton::Bone;

    /// Held by tests that set or clear the shared per-bone limit maps, so they do not wipe each other's.
    pub(crate) static LIMIT_MAPS: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn arm_skeleton() -> Skeleton {
        let b0 = Transform::new(Vec3::new(0.0, 1.5, 0.0), Quat::IDENTITY, Vec3::ONE);
        let b1 = Transform::new(Vec3::new(0.3, 0.0, 0.0), Quat::IDENTITY, Vec3::ONE);
        let b2 = Transform::new(Vec3::new(0.3, 0.0, 0.0), Quat::IDENTITY, Vec3::ONE);
        Skeleton {
            fbx_frames: false,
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
                fbx_frames: false,
                bones: vec![bone("thigh_l", None, 1.0, Quat::IDENTITY), bone("calf_l", Some(0), -0.45, rest), bone("foot_l", Some(1), -0.45, Quat::IDENTITY)],
            };
            let mut pose = skel.rest_pose();
            pose[1].rotation = Quat::from_rotation_x(1.0) * rest;
            let foot = |p: &[Transform]| skel.compute_world_matrices(p)[2].transform_point3(Vec3::ZERO);
            let at = foot(&pose);
            let solved = solve_limb_ik(&skel, &pose, &[0, 1, 2], at, None, None, true);
            assert!(foot(&solved).distance(at) < 1e-3, "{turn}: {} {at}", foot(&solved));
        }
    }

    #[test]
    fn two_bone_ik_reaches_target_and_preserves_length() {
        let skel = arm_skeleton();
        let rest = skel.rest_pose();
        let target = Vec3::new(0.35, 1.80, 0.15);
        let solved = solve_two_bone_ik(&skel, &rest, 0, 1, 2, target, Vec3::new(0.1, 1.6, -0.5));
        let world = skel.compute_world_matrices(&solved);
        let p0 = world[0].transform_point3(Vec3::ZERO);
        let p1 = world[1].transform_point3(Vec3::ZERO);
        let p2 = world[2].transform_point3(Vec3::ZERO);
        assert!(((p1 - p0).length() - 0.3).abs() < 1e-4);
        assert!(((p2 - p1).length() - 0.3).abs() < 1e-4);
        assert!((p2 - target).length() < 1e-3, "end pos {p2:?} vs {target:?}");

        // Out-of-reach target clamps cleanly to max reach (0.6m)
        let far = Vec3::new(2.0, 1.5, 0.0);
        let solved_far = solve_limb_ik(&skel, &rest, &[0, 1, 2], far, None, None, false);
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

    #[test]
    fn high_reach_leans_toward_the_grabbed_side_or_stays_centered() {
        let skel = humanoid_skeleton();
        let rest = skel.rest_pose();
        let w = skel.compute_world_matrices(&rest);
        let cfg = PartKinematicConfig::default();
        for (upper, hand, sign) in [(13, 15, -1.0), (9, 11, 1.0)] {
            for x in [0.0, world_pos(&w, upper).x] {
                let target = Vec3::new(x, 2.5, 0.0);
                let pose = solve_full_body_limb_pull(&skel, &rest, hand, target, None, &cfg);
                let out = skel.compute_world_matrices(&pose);
                let lean = world_pos(&out, 7).x - world_pos(&out, 3).x;
                if x == 0.0 {
                    assert!(lean.abs() < 1e-4, "{lean}");
                } else {
                    assert!(sign * lean > 0.01, "{lean}");
                }
            }
        }
    }

    #[test]
    fn cross_body_pull_is_continuous_across_the_shoulder_axis() {
        let skel = humanoid_skeleton();
        let rest = skel.rest_pose();
        let reach = |z| {
            let target = Vec3::new(0.65, 1.49, z);
            let pose = solve_full_body_limb_pull(&skel, &rest, 15, target, None, &PartKinematicConfig::default());
            skel.compute_world_matrices(&pose)
        };
        let (a, b) = (reach(-0.001), reach(0.001));
        for bone in [5, 12] {
            let turn = world_rot(&a, bone).angle_between(world_rot(&b, bone)).to_degrees();
            assert!(turn < 1.0, "2 mm caused a {turn} degree turn at {bone}");
        }
    }

    pub(crate) fn humanoid_skeleton() -> Skeleton {
        // Y-up humanoid with Armature -> root -> pelvis -> spine/head/arms/legs.
        // Arms orient local +Y along the limb (matching standard Blender/Mixamo rigs and infer_joint_limit).
        let rot_l_arm = Quat::from_rotation_z(-std::f32::consts::FRAC_PI_2);
        let rot_r_arm = Quat::from_rotation_z(std::f32::consts::FRAC_PI_2);
        Skeleton {
            fbx_frames: false,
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
            fbx_frames: false,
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
        let cfg = PartKinematicConfig { pinned: [18].into(), ..PartKinematicConfig::default() };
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
        cfg.pinned = [18, 22].into();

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
        cfg.set_group_mode(BodyPartGroup::Torso, KinematicMode::Ik);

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
        cfg.set_group_mode(BodyPartGroup::LeftArm, KinematicMode::Ik);
        cfg.set_group_mode(BodyPartGroup::RightArm, KinematicMode::Fk);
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
            fbx_frames: false,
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
            fbx_frames: false,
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
            fbx_frames: false,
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
    fn limb_ik_bends_a_straight_knee_forward() {
        let skel = straight_leg_skeleton();
        let rest = skel.rest_pose();
        // Lift the foot 0.25 up and a bit forward: the leg must fold, and the knee must go to the front.
        let target = Vec3::new(0.1, 0.25, 0.05);
        let solved = solve_limb_ik(&skel, &rest, &[1, 2, 3], target, None, None, true);
        let fwd = knee_offset_forward(&skel, &solved);
        assert!(fwd > 0.05, "knee should bend forward, offset along +Z = {fwd}");
    }

    #[test]
    fn limb_ik_flips_a_backward_knee_to_the_front() {
        let skel = straight_leg_skeleton();
        let mut pose = skel.rest_pose();
        // Start from a pose where the knee already points backward.
        pose[1].rotation = Quat::from_rotation_x(0.5);
        pose[2].rotation = Quat::from_rotation_x(-1.0);
        assert!(knee_offset_forward(&skel, &pose) < -0.05);
        let target = Vec3::new(0.1, 0.2, 0.0);
        let solved = solve_limb_ik(&skel, &pose, &[1, 2, 3], target, None, None, true);
        assert!(knee_offset_forward(&skel, &solved) > 0.05);
        // Without limits the solver keeps the current bend (an explicit request for the raw solve).
        let raw = solve_limb_ik(&skel, &pose, &[1, 2, 3], target, None, None, false);
        assert!(knee_offset_forward(&skel, &raw) < 0.0);
    }

    /// The axis joint `j` of the limb folds about, seen from the bone above it, and how far it is folded.
    fn fold_seen_from_above(skel: &Skeleton, pose: &[Transform], joints: &[usize], j: usize) -> Vec3 {
        let w = skel.compute_world_matrices(pose);
        let bones: Vec<Vec3> = joints.windows(2).map(|p| world_pos(&w, p[1]) - world_pos(&w, p[0])).collect();
        world_rot(&w, joints[j - 1]).inverse() * folds_between(&bones)[j - 1]
    }

    /// An elbow or knee is a hinge: wherever the hand goes, it bends about the same axis to the same side,
    /// and the hand gets there.
    #[test]
    fn limb_ik_keeps_every_joint_on_its_own_hinge() {
        let arm = Skeleton {
            fbx_frames: false,
            bones: vec![
                make_bone("upperarm_l", None, Vec3::new(0.2, 1.4, 0.0)),
                make_bone("lowerarm_l", Some(0), Vec3::new(0.2, -0.2, -0.05)),
                make_bone("hand_l", Some(1), Vec3::new(0.18, -0.18, 0.12)),
            ],
        };
        let dog_leg = Skeleton {
            fbx_frames: false,
            bones: vec![
                make_bone("leg_back_l_01", None, Vec3::new(0.1, 0.57, -0.4)),
                make_bone("leg_back_l_02", Some(0), Vec3::new(0.0, -0.2, 0.12)),
                make_bone("leg_back_l_03", Some(1), Vec3::new(0.0, -0.2, -0.2)),
                make_bone("leg_back_l_04", Some(2), Vec3::new(0.0, -0.13, 0.05)),
            ],
        };
        for (skel, reach) in [(arm, 0.55), (dog_leg, 0.65)] {
            let joints: Vec<usize> = (0..skel.bones.len()).collect();
            let mut pose = skel.rest_pose();
            pose[0].rotation = Quat::from_euler(EulerRot::XYZ, 0.4, 0.3, -0.5);
            let end = joints[joints.len() - 1];
            let at = |p: &[Transform], b: usize| world_pos(&skel.compute_world_matrices(p), b);
            let (root, from) = (at(&pose, 0), at(&pose, end));
            for i in 0..125 {
                let step = Vec3::new((i % 5) as f32 - 2.0, (i / 5 % 5) as f32 - 2.0, (i / 25) as f32 - 2.0);
                let target = from + step * 0.12;
                let far = target.distance(root);
                if far > 0.9 * reach || far < 0.45 * reach {
                    continue;
                }
                let solved = solve_limb_ik(&skel, &pose, &joints, target, None, None, true);
                assert!(at(&solved, end).distance(target) < 1e-3, "{} misses {target}", skel.bones[end].name);
                for j in 1..joints.len() - 1 {
                    let was = fold_seen_from_above(&skel, &pose, &joints, j).normalize();
                    let now = fold_seen_from_above(&skel, &solved, &joints, j);
                    assert!(now.length() < 0.05 || now.normalize().dot(was) > 0.99, "{} turned from {was} to {now}", skel.bones[j].name);
                }
            }
            // Pulled right up to the hip, the limb folds as far as it can and never jumps on the way.
            let mut last = pose.clone();
            for k in 0..100 {
                let solved = solve_limb_ik(&skel, &pose, &joints, from.lerp(root, k as f32 / 100.0), None, None, true);
                for &b in &joints {
                    let turn = last[b].rotation.angle_between(solved[b].rotation).to_degrees();
                    assert!(turn < 25.0, "{} jumps {turn} degrees at {k} %", skel.bones[b].name);
                }
                last = solved;
            }
        }
    }

    #[test]
    fn limb_ik_stays_within_the_angle_the_user_set() {
        let mut skel = straight_leg_skeleton();
        skel.bones[2].name = "calf_l_with_a_user_limit".into();
        let target = Vec3::new(0.1, 0.5, 0.0);
        let fold = |pose: &[Transform]| fold_seen_from_above(&skel, pose, &[1, 2, 3], 1).length().to_degrees();
        let free = solve_limb_ik(&skel, &skel.rest_pose(), &[1, 2, 3], target, None, None, true);
        assert!(fold(&free) > 90.0);
        set_joint_limit_override(&skel.bones[2].name, Some(JointLimit { min_deg: Vec3::splat(-40.0), max_deg: Vec3::splat(40.0) }));
        let held = solve_limb_ik(&skel, &skel.rest_pose(), &[1, 2, 3], target, None, None, true);
        set_joint_limit_override(&skel.bones[2].name, None);
        assert!((39.0..41.0).contains(&fold(&held)), "{}", fold(&held));
        assert!(knee_offset_forward(&skel, &held) > 0.05);
    }

    #[test]
    fn ik_never_turns_the_body_to_move_a_tail_or_a_head() {
        let skel = crate::limbs::tests::rig(crate::limbs::tests::HOUND);
        let names = |end: &str| -> Option<Vec<&str>> {
            let joints = ik_joints(&skel, skel.find_bone_by_name(end).unwrap())?;
            Some(joints.iter().map(|&b| skel.bones[b].name.as_str()).collect())
        };
        assert_eq!(names("tail_01"), None);
        assert_eq!(names("tail_02"), Some(vec!["tail_01", "tail_02"]));
        assert_eq!(names("head"), Some(vec!["neck_01", "head"]));
        assert_eq!(names("leg_back_l_02"), Some(vec!["leg_back_l_01", "leg_back_l_02"]));
        assert_eq!(names("leg_front_r_04").map(|j| j.len()), Some(4));
    }

    #[test]
    fn fabrik_honors_free_and_custom_ranges_before_legacy_xyz() {
        let skel = arm_skeleton();
        let name = &skel.bones[0].name;
        let aim = || {
            let pose = solve_fabrik(&skel, &skel.rest_pose(), &[0, 1], Vec3::new(0., 2., 0.), 16, 1e-4, true);
            pose[0].rotation.to_scaled_axis().z.to_degrees()
        };
        set_joint_limit_override(name, Some(JointLimit { min_deg: Vec3::splat(-5.), max_deg: Vec3::splat(5.) }));
        let legacy = aim();
        set_anatomical_limit_override(name, Some(AnatomicalJointLimit::from_values([180.; 6], 0)));
        let free = aim();
        set_anatomical_limit_override(name, Some(AnatomicalJointLimit::from_values([30.; 6], 0)));
        let custom = aim();
        set_anatomical_limit_override(name, None);
        set_joint_limit_override(name, None);
        assert!((legacy - 5.).abs() < 0.01 && (free - 90.).abs() < 0.01 && (custom - 30.).abs() < 0.01, "{legacy}, {free}, {custom}");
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
