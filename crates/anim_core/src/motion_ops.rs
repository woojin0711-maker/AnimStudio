mod plant;
use plant::plant_pair;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;

use glam::{Mat3, Mat4, Quat, Vec3};
use serde::{Deserialize, Serialize};

use crate::audio::sample_morph_track;
use crate::clip::{sample_pose, slerp_shortest, Clip};
use crate::ik::{ik_joints, is_strict_descendant, BodyPartGroup};
use crate::layer::LayerStack;
use crate::limbs::{read_body, Body, Limb};
use crate::mesh::{Material, MeshPrimitive, Model, SkinnedVertex};
use crate::pose_tools::{bake_limb_goal, character_forward, find_pelvis_or_root_bone, solid_subtree, PinResult};
use crate::skeleton::{Bone, Skeleton, Transform};

// ============================================================================
// 1. Skeleton Retargeting
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BoneMapEntry {
    pub src_bone: usize,
    pub dst_bone: usize,
    pub role_label: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RetargetConfig {
    pub scale_root_translation: bool,
    pub preserve_target_bone_lengths: bool,
    pub root_scale_override: Option<f32>,
    /// Puts the feet down flat when the source was made standing on raised heels.
    #[serde(default)]
    pub flat_feet: bool,
}

impl Default for RetargetConfig {
    fn default() -> Self {
        Self {
            scale_root_translation: true,
            preserve_target_bone_lengths: true,
            root_scale_override: None,
            flat_feet: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Side {
    Center,
    Left,
    Right,
}

fn strip_namespace(name: &str) -> &str {
    let after_colon = name.rsplit(':').next().unwrap_or(name);
    after_colon.rsplit('|').next().unwrap_or(after_colon)
}

/// Splits a bone name into lowercase alphanumeric tokens across separators and camelCase boundaries.
fn tokenize_bone_name(raw: &str) -> Vec<String> {
    let base = strip_namespace(raw);
    let mut tokens: Vec<String> = Vec::new();
    let mut cur = String::new();
    let chars: Vec<char> = base.chars().collect();

    for i in 0..chars.len() {
        let ch = chars[i];
        if !ch.is_ascii_alphanumeric() {
            if !cur.is_empty() {
                tokens.push(std::mem::take(&mut cur));
            }
            continue;
        }
        if !cur.is_empty() {
            let prev = chars[i - 1];
            let next_is_lower = chars.get(i + 1).is_some_and(|c| c.is_ascii_lowercase());
            let boundary = (prev.is_ascii_lowercase() && ch.is_ascii_uppercase())
                || (prev.is_ascii_alphabetic() && ch.is_ascii_digit())
                || (prev.is_ascii_digit() && ch.is_ascii_alphabetic())
                || (prev.is_ascii_uppercase() && ch.is_ascii_uppercase() && next_is_lower);
            if boundary {
                tokens.push(std::mem::take(&mut cur));
            }
        }
        cur.push(ch.to_ascii_lowercase());
    }
    if !cur.is_empty() {
        tokens.push(cur);
    }
    tokens
}

fn is_helper_or_twist_tokens(tokens: &[String]) -> bool {
    tokens.iter().any(|t| {
        matches!(
            t.as_str(),
            "twist"
                | "roll"
                | "helper"
                | "ik"
                | "pole"
                | "target"
                | "nub"
                | "end"
                | "site"
                | "leaf"
                | "ctrl"
                | "mch"
                | "corrective"
                | "socket"
                | "weapon"
                | "attach"
                | "prop"
                | "rootmotion"
        )
    })
}

/// First bone with the given canonical role ("Hips", "Hand_R", "Foot_L", ...).
pub fn bone_for_role(skeleton: &Skeleton, role: &str) -> Option<usize> {
    skeleton.bones.iter().position(|b| classify_canonical_role(&b.name) == Some(role))
}

fn classify_canonical_role(name: &str) -> Option<&'static str> {
    let raw_tokens = tokenize_bone_name(name);
    if raw_tokens.is_empty() || is_helper_or_twist_tokens(&raw_tokens) {
        return None;
    }

    // Strip rig prefixes (mixamorig, bip01, bip001, j_bip, def, cc_base, valvebiped, etc.)
    let mut tokens: Vec<&str> = Vec::with_capacity(raw_tokens.len());
    let mut i = 0;
    while i < raw_tokens.len() {
        let t = raw_tokens[i].as_str();
        if matches!(
            t,
            "mixamorig" | "valvebiped" | "def" | "org" | "rig" | "sk" | "b" | "j" | "cc" | "base"
        ) {
            i += 1;
            continue;
        }
        if t == "bip" {
            // Skip "bip" and optional numeric id ("01", "001")
            i += 1;
            if raw_tokens
                .get(i)
                .is_some_and(|n| n.chars().all(|c| c.is_ascii_digit()))
            {
                i += 1;
            }
            continue;
        }
        tokens.push(t);
        i += 1;
    }
    if tokens.is_empty() {
        return None;
    }

    // Detect side token and remove it from body-part tokens
    let mut side = Side::Center;
    let mut part_tokens: Vec<&str> = Vec::with_capacity(tokens.len());
    for &t in &tokens {
        if side == Side::Center {
            if t == "left" || t == "l" || t == "lf" {
                side = Side::Left;
                continue;
            }
            if t == "right" || t == "r" || t == "rt" {
                side = Side::Right;
                continue;
            }
        }
        part_tokens.push(t);
    }
    if part_tokens.is_empty() {
        return None;
    }

    let joined = part_tokens.join("");
    let first = part_tokens[0];
    let last_num: Option<u32> = part_tokens
        .last()
        .and_then(|t| t.parse::<u32>().ok());

    // Center / torso / head bones
    if side == Side::Center {
        if matches!(joined.as_str(), "hips" | "pelvis" | "hip" | "cog" | "rootpelvis") {
            return Some("Hips");
        }
        if matches!(joined.as_str(), "head" | "head01" | "head1") {
            return Some("Head");
        }
        if first == "neck" {
            return match last_num {
                Some(2) => Some("Neck2"),
                _ => Some("Neck"),
            };
        }
        if joined == "upperchest" {
            return Some("UpperChest");
        }
        if joined == "chest" {
            return Some("Chest");
        }
        if first == "spine" {
            // Align Mixamo (Spine, Spine1, Spine2), Biped (Spine, Spine1, Spine2),
            // UE (spine_01, spine_02, spine_03), and Unity/VRM (Spine, Chest, UpperChest).
            let has_leading_zero = part_tokens
                .last()
                .is_some_and(|t| t.len() >= 2 && t.starts_with('0'));
            return match (last_num, has_leading_zero) {
                (None, _) | (Some(0), _) => Some("Spine"),
                (Some(1), true) => Some("Spine"),
                (Some(1), false) => Some("Chest"),
                (Some(2), true) => Some("Chest"),
                (Some(2), false) => Some("UpperChest"),
                (Some(3), true) => Some("UpperChest"),
                (Some(3), false) => Some("Spine3"),
                (Some(4), true) => Some("Spine3"),
                (Some(4), false) | (Some(5), _) => Some("Spine4"),
                _ => None,
            };
        }
        return None;
    }

    // Sided fingers (check before hand/arm so LeftHandIndex1 does not match Hand)
    if let Some(finger_role) = classify_finger_role(&part_tokens, side) {
        return Some(finger_role);
    }

    // Sided limbs
    let is_left = side == Side::Left;
    if matches!(
        joined.as_str(),
        "clavicle" | "shoulder" | "collar" | "collarbone" | "scapula"
    ) {
        return Some(if is_left { "Clavicle_L" } else { "Clavicle_R" });
    }
    if matches!(
        joined.as_str(),
        "upperarm" | "arm" | "uarm" | "shldr" | "humerus"
    ) {
        return Some(if is_left { "UpperArm_L" } else { "UpperArm_R" });
    }
    if matches!(
        joined.as_str(),
        "lowerarm" | "forearm" | "larm" | "elbow" | "ulna" | "radius"
    ) {
        return Some(if is_left { "LowerArm_L" } else { "LowerArm_R" });
    }
    if matches!(joined.as_str(), "hand" | "wrist" | "palm") {
        return Some(if is_left { "Hand_L" } else { "Hand_R" });
    }
    if matches!(
        joined.as_str(),
        "upleg" | "upperleg" | "thigh" | "femur" | "hip"
    ) {
        return Some(if is_left { "UpperLeg_L" } else { "UpperLeg_R" });
    }
    if matches!(
        joined.as_str(),
        "leg" | "lowerleg" | "calf" | "shin" | "knee" | "tibia"
    ) {
        return Some(if is_left { "LowerLeg_L" } else { "LowerLeg_R" });
    }
    if matches!(joined.as_str(), "foot" | "ankle") {
        return Some(if is_left { "Foot_L" } else { "Foot_R" });
    }
    if matches!(
        joined.as_str(),
        "toe" | "toes" | "toebase" | "ball" | "toe0" | "toe01" | "toe1" | "foottoe"
    ) {
        return Some(if is_left { "Toe_L" } else { "Toe_R" });
    }

    None
}

fn classify_finger_role(part_tokens: &[&str], side: Side) -> Option<&'static str> {
    if part_tokens.iter().any(|&t| t == "metacarpal") {
        return None;
    }

    // Determine finger identity (0=thumb, 1=index, 2=middle, 3=ring, 4=pinky)
    let mut finger_id: Option<u8> = None;
    let mut seg_override: Option<u8> = None;

    for (idx, &t) in part_tokens.iter().enumerate() {
        match t {
            "thumb" => finger_id = Some(0),
            "index" => finger_id = Some(1),
            "middle" => finger_id = Some(2),
            "ring" => finger_id = Some(3),
            "pinky" | "little" => finger_id = Some(4),
            "finger" => {
                // Biped style: Finger0, Finger01, Finger02 -> thumb 1/2/3; Finger1, Finger11, Finger12 -> index 1/2/3
                if let Some(&num_str) = part_tokens.get(idx + 1) {
                    if let Some(d0) = num_str.chars().next().and_then(|c| c.to_digit(10)) {
                        if d0 <= 4 {
                            finger_id = Some(d0 as u8);
                            seg_override = match num_str.len() {
                                1 => Some(1),
                                2 => {
                                    let d1 = num_str.chars().nth(1).and_then(|c| c.to_digit(10));
                                    match d1 {
                                        Some(1) => Some(2),
                                        Some(2) => Some(3),
                                        _ => None,
                                    }
                                }
                                _ => None,
                            };
                        }
                    }
                }
            }
            _ => {}
        }
    }

    let fid = finger_id?;
    let seg = seg_override.or_else(|| {
        for &t in part_tokens {
            if t == "proximal" {
                return Some(1);
            }
            if t == "intermediate" || t == "medial" {
                return Some(2);
            }
            if t == "distal" {
                return Some(3);
            }
        }
        part_tokens
            .last()
            .and_then(|t| t.parse::<u8>().ok())
            .filter(|&n| (1..=3).contains(&n))
    })?;

    let is_left = side == Side::Left;
    match (fid, seg, is_left) {
        (0, 1, true) => Some("Thumb1_L"),
        (0, 2, true) => Some("Thumb2_L"),
        (0, 3, true) => Some("Thumb3_L"),
        (0, 1, false) => Some("Thumb1_R"),
        (0, 2, false) => Some("Thumb2_R"),
        (0, 3, false) => Some("Thumb3_R"),
        (1, 1, true) => Some("Index1_L"),
        (1, 2, true) => Some("Index2_L"),
        (1, 3, true) => Some("Index3_L"),
        (1, 1, false) => Some("Index1_R"),
        (1, 2, false) => Some("Index2_R"),
        (1, 3, false) => Some("Index3_R"),
        (2, 1, true) => Some("Middle1_L"),
        (2, 2, true) => Some("Middle2_L"),
        (2, 3, true) => Some("Middle3_L"),
        (2, 1, false) => Some("Middle1_R"),
        (2, 2, false) => Some("Middle2_R"),
        (2, 3, false) => Some("Middle3_R"),
        (3, 1, true) => Some("Ring1_L"),
        (3, 2, true) => Some("Ring2_L"),
        (3, 3, true) => Some("Ring3_L"),
        (3, 1, false) => Some("Ring1_R"),
        (3, 2, false) => Some("Ring2_R"),
        (3, 3, false) => Some("Ring3_R"),
        (4, 1, true) => Some("Pinky1_L"),
        (4, 2, true) => Some("Pinky2_L"),
        (4, 3, true) => Some("Pinky3_L"),
        (4, 1, false) => Some("Pinky1_R"),
        (4, 2, false) => Some("Pinky2_R"),
        (4, 3, false) => Some("Pinky3_R"),
        _ => None,
    }
}

/// Automatically maps bones between `src` and `dst` skeletons: equal names first, then canonical humanoid roles
/// (Mixamo `mixamorig:*`, UE `*_l/*_r`, Unity/VRM `Left*/Right*`, Biped `Bip01 L/R`), names without their
/// namespace, and for what is left its place in the body.
pub fn auto_map_skeletons(src: &Skeleton, dst: &Skeleton) -> Vec<BoneMapEntry> {
    let mut entries: Vec<BoneMapEntry> = Vec::new();
    let mut used_src: HashSet<usize> = HashSet::new();
    let mut used_dst: HashSet<usize> = HashSet::new();

    // Pass 0: two rigs made alike. One of them can have a second bone for a role (spine_02 next to chest).
    for (di, bone) in dst.bones.iter().enumerate() {
        if let Some(si) = src.bones.iter().position(|b| b.name == bone.name).filter(|&si| used_src.insert(si)) {
            used_dst.insert(di);
            let role = classify_canonical_role(&bone.name).unwrap_or(&bone.name);
            entries.push(BoneMapEntry { src_bone: si, dst_bone: di, role_label: role.to_string() });
        }
    }

    // Pass 1: Canonical humanoid role matching
    let mut src_roles: HashMap<&'static str, usize> = HashMap::new();
    for (si, bone) in src.bones.iter().enumerate().filter(|(si, _)| !used_src.contains(si)) {
        if let Some(role) = classify_canonical_role(&bone.name) {
            src_roles.entry(role).or_insert(si);
        }
    }

    for (di, bone) in dst.bones.iter().enumerate() {
        if let Some(role) = classify_canonical_role(&bone.name) {
            if let Some(&si) = src_roles.get(role) {
                if !used_src.contains(&si) && !used_dst.contains(&di) {
                    used_src.insert(si);
                    used_dst.insert(di);
                    entries.push(BoneMapEntry {
                        src_bone: si,
                        dst_bone: di,
                        role_label: role.to_string(),
                    });
                }
            }
        }
    }

    // Pass 2: Namespace-stripped case-insensitive name matching for remaining bones
    let mut src_by_stripped: HashMap<String, usize> = HashMap::new();
    for (si, bone) in src.bones.iter().enumerate() {
        if used_src.contains(&si) {
            continue;
        }
        let stripped = strip_namespace(&bone.name).to_ascii_lowercase();
        src_by_stripped.entry(stripped).or_insert(si);
    }

    for (di, bone) in dst.bones.iter().enumerate() {
        if used_dst.contains(&di) {
            continue;
        }
        let stripped = strip_namespace(&bone.name).to_ascii_lowercase();
        if let Some(si) = src_by_stripped.get(&stripped).copied() {
            if !used_src.contains(&si) {
                used_src.insert(si);
                used_dst.insert(di);
                entries.push(BoneMapEntry {
                    src_bone: si,
                    dst_bone: di,
                    role_label: strip_namespace(&bone.name).to_string(),
                });
            }
        }
    }

    // Pass 3: animals share no common names, but legs are legs.
    for (src_bone, dst_bone) in pairs_by_place(src, dst, &entries) {
        entries.retain(|e| e.dst_bone != dst_bone);
        let role_label = strip_namespace(&dst.bones[dst_bone].name).to_string();
        entries.push(BoneMapEntry { src_bone, dst_bone, role_label });
    }

    entries.sort_by_key(|e| e.dst_bone);
    entries
}

/// The body, the limbs and the tail, where the names paired none of their bones.
fn pairs_by_place(src: &Skeleton, dst: &Skeleton, named: &[BoneMapEntry]) -> Vec<(usize, usize)> {
    let (theirs, ours) = (read_body(src), read_body(dst));
    let mut pairs = Vec::new();
    // A rig without a pelvis hangs the body on its root, which then makes the moves of the pelvis and not of the root above that.
    if let (Some(s), Some(d)) = (theirs.hub, ours.hub) {
        let partner = named.iter().find(|e| e.dst_bone == d).map(|e| e.src_bone);
        if named.iter().all(|e| e.src_bone != s) && partner.is_none_or(|p| is_strict_descendant(src, s, p)) {
            pairs.push((s, d));
        }
    }
    let places = |skel: &Skeleton| -> Vec<Vec3> {
        skel.compute_world_matrices(&skel.rest_pose()).iter().map(|m| m.w_axis.truncate()).collect()
    };
    let (src_at, dst_at) = (places(src), places(dst));
    let mut pair = |a: Vec<usize>, b: Vec<usize>| {
        if a.len() > 1 && b.len() > 1 && named.iter().all(|e| !a.contains(&e.src_bone) && !b.contains(&e.dst_bone)) {
            pairs.extend(pair_along((&a, &src_at), (&b, &dst_at)));
        }
    };
    use BodyPartGroup::*;
    let tail = |skel: &Skeleton, body: &Body| -> Vec<usize> {
        let bones: Vec<usize> = (0..skel.bones.len()).filter(|&b| body.parts[b] == Tail && !body.hangs[b]).collect();
        let one_chain = bones.windows(2).all(|w| skel.bones[w[1]].parent == Some(w[0]));
        if one_chain { bones } else { Vec::new() }
    };
    pair(tail(src, &theirs), tail(dst, &ours));
    if theirs.four_legged != ours.four_legged {
        return pairs; // an arm is no front leg
    }
    for part in [LeftArm, RightArm, LeftLeg, RightLeg] {
        // Front to back, for a spider's many legs.
        let of_part = |skel: &Skeleton, body: &Body, at: &[Vec3]| -> Vec<Limb> {
            let ahead = character_forward(skel, &skel.rest_pose());
            let mut v: Vec<Limb> = body.limbs.iter().filter(|l| l.part == part).cloned().collect();
            v.sort_by(|a, b| at[b.end()].dot(ahead).total_cmp(&at[a.end()].dot(ahead)));
            v
        };
        let (a, b) = (of_part(src, &theirs, &src_at), of_part(dst, &ours, &dst_at));
        if a.len() != b.len() {
            continue;
        }
        for (a, b) in a.into_iter().zip(b) {
            // The moves are taken from the rest pose, so a limb that hangs does not match one held out to the side.
            let drop = |l: &Limb, at: &[Vec3]| (at[l.end()] - at[l.joints[0]]).normalize_or_zero().y;
            if (drop(&a, &src_at) - drop(&b, &dst_at)).abs() < 0.5 {
                let chain = |l: Limb| l.joints.into_iter().chain(l.tip).collect::<Vec<_>>();
                pair(chain(a), chain(b));
            }
        }
    }
    pairs
}

/// Pairs two chains of joints from end to end. The longer one leaves out the joints that lie furthest from any partner.
fn pair_along(a: (&[usize], &[Vec3]), b: (&[usize], &[Vec3])) -> Vec<(usize, usize)> {
    if a.0.len() > b.0.len() {
        return pair_along(b, a).into_iter().map(|(y, x)| (x, y)).collect();
    }
    // How far along its chain each joint lies: 0 at the first, 1 at the last.
    let along = |(chain, at): (&[usize], &[Vec3])| -> Vec<f32> {
        let mut far = vec![0.0];
        for w in chain.windows(2) {
            far.push(far[far.len() - 1] + at[w[0]].distance(at[w[1]]));
        }
        let all = far[far.len() - 1].max(1e-6);
        far.iter().map(|f| f / all).collect()
    };
    let (few, many) = (along(a), along(b));
    let mut next = 0;
    (0..few.len())
        .map(|i| {
            let last = many.len() - (few.len() - i); // as many as the rest of the short chain needs stay free
            let off = |k: usize| (many[k] - few[i]).abs();
            let k = (next..=last).min_by(|&x, &y| off(x).total_cmp(&off(y))).unwrap_or(last);
            next = k + 1;
            (a.0[i], b.0[k])
        })
        .collect()
}

fn mat4_rot_quat(m: Mat4) -> Quat {
    let c0 = m.x_axis.truncate().normalize_or(Vec3::X);
    let c1 = m.y_axis.truncate().normalize_or(Vec3::Y);
    let c2 = m.z_axis.truncate().normalize_or(Vec3::Z);
    Quat::from_mat3(&Mat3::from_cols(c0, c1, c2)).normalize()
}

fn estimate_pelvis_height(skeleton: &Skeleton, rest_world: &[Mat4]) -> Option<f32> {
    if rest_world.is_empty() {
        return None;
    }
    let pelvis_idx = skeleton
        .bones
        .iter()
        .position(|b| classify_canonical_role(&b.name) == Some("Hips"))
        .or_else(|| find_pelvis_or_root_bone(skeleton))?;
    let pelvis_y = rest_world.get(pelvis_idx)?.transform_point3(Vec3::ZERO).y;
    let min_y = rest_world
        .iter()
        .map(|m| m.transform_point3(Vec3::ZERO).y)
        .filter(|y| y.is_finite())
        .fold(f32::INFINITY, f32::min);
    let h = if min_y.is_finite() {
        (pelvis_y - min_y).max(pelvis_y.abs())
    } else {
        pelvis_y.abs()
    };
    (h > 1e-3 && h.is_finite()).then_some(h)
}

/// How much longer the target's steps are than the source's.
fn stride_ratio(src: (&Skeleton, &[Mat4]), dst: (&Skeleton, &[Mat4])) -> Option<f32> {
    let person = |skel: &Skeleton| {
        let body = read_body(skel);
        body.limbs.len() == 4 && body.feet().count() == 2
    };
    // An animal's pelvis bone can lie anywhere, on the floor even, so there the legs themselves are measured.
    let legs = |(skel, world): (&Skeleton, &[Mat4])| {
        let long = |l: &Limb| l.joints.windows(2).map(|j| world[j[0]].w_axis.distance(world[j[1]].w_axis)).sum::<f32>();
        let all: Vec<f32> = read_body(skel).feet().map(long).collect();
        (!all.is_empty()).then(|| all.iter().sum::<f32>() / all.len() as f32).filter(|l| *l > 1e-3)
    };
    let sizes = match (legs(src), legs(dst)) {
        (Some(s), Some(d)) if !(person(src.0) && person(dst.0)) => (s, d),
        _ => (estimate_pelvis_height(src.0, src.1)?, estimate_pelvis_height(dst.0, dst.1)?),
    };
    Some((sizes.1 / sizes.0).clamp(0.05, 20.0))
}

fn is_root_translation_bone(skeleton: &Skeleton, bone_idx: usize, pelvis_idx: Option<usize>) -> bool {
    // With the bones above the pelvis: games read the path from the root.
    if pelvis_idx.is_some_and(|p| p == bone_idx || is_strict_descendant(skeleton, p, bone_idx)) {
        return true;
    }
    let Some(bone) = skeleton.bones.get(bone_idx) else {
        return false;
    };
    if bone.parent.is_none() {
        return true;
    }
    classify_canonical_role(&bone.name) == Some("Hips")
}

/// The role of the joint an arm bone points at; `None` outside the arm and at fingertips.
fn next_arm_role(role: &str) -> Option<String> {
    let (part, side) = role.rsplit_once('_')?;
    let next = match part {
        "UpperArm" => "LowerArm".to_string(),
        "LowerArm" => "Hand".to_string(),
        "Hand" => "Middle1".to_string(),
        _ => match (part.strip_suffix('1'), part.strip_suffix('2')) {
            (Some(finger), _) => format!("{finger}2"),
            (_, Some(finger)) => format!("{finger}3"),
            _ => return None,
        },
    };
    Some(format!("{next}_{side}"))
}

/// World turn per target bone that brings its rest direction onto the source's, for the arms only.
/// A T-pose and an A-pose hold the arms about 50 degrees apart; a plain rest-relative delta keeps
/// that gap, so a hand hanging at the hip in the source went through the torso on the target.
/// Legs, spine and head keep their own rest shape: that is how the character is built.
fn arm_rest_alignment(
    src_rest_world: &[Mat4],
    dst_skel: &Skeleton,
    dst_rest_world: &[Mat4],
    dst_to_src: &HashMap<usize, usize>,
    turn: Quat,
) -> Vec<Quat> {
    let roles: Vec<Option<&'static str>> =
        dst_skel.bones.iter().map(|b| classify_canonical_role(&b.name)).collect();
    let by_role: HashMap<&str, usize> = roles
        .iter()
        .enumerate()
        .filter_map(|(d, r)| r.filter(|_| dst_to_src.contains_key(&d)).map(|r| (r, d)))
        .collect();
    let pos = |world: &[Mat4], i: usize| world[i].w_axis.truncate();
    let mut align = vec![Quat::IDENTITY; dst_skel.bones.len()];
    for d in 0..align.len() {
        let own = dst_to_src.get(&d).zip(roles[d].and_then(next_arm_role)).and_then(|(&s, next)| {
            let child = *by_role.get(next.as_str())?;
            let from = (pos(dst_rest_world, child) - pos(dst_rest_world, d)).try_normalize()?;
            let to = turn * (pos(src_rest_world, dst_to_src[&child]) - pos(src_rest_world, s)).try_normalize()?;
            // Further apart than any rest pose: the rigs face different ways, and a turn would only add to it.
            (from.dot(to) > -0.5).then(|| Quat::from_rotation_arc(from, to))
        });
        align[d] = own
            .or_else(|| dst_skel.bones[d].parent.filter(|&p| p < d).map(|p| align[p]))
            .unwrap_or(Quat::IDENTITY);
    }
    align
}

/// Foot and toe of each side, where the rig has both.
fn feet(skel: &Skeleton) -> Vec<(usize, usize)> {
    ["L", "R"].iter().filter_map(|s| Some((bone_for_role(skel, &format!("Foot_{s}"))?, bone_for_role(skel, &format!("Toe_{s}"))?))).collect()
}

/// How much further down a clip's feet point while standing than in the rest pose, in degrees.
/// Clips made on high heels stand like that all through, though the skeleton itself rests flat.
pub fn standing_heel_lift(skel: &Skeleton, clip: &Clip) -> f32 {
    let feet = feet(skel);
    let down = |world: &[Mat4], (foot, toe): (usize, usize)| {
        let d = (world[toe].w_axis - world[foot].w_axis).truncate().normalize_or_zero();
        (-d.y).clamp(-1.0, 1.0).asin().to_degrees()
    };
    let rest = skel.compute_world_matrices(&skel.rest_pose());
    let poses: Vec<Vec<Mat4>> = clip.all_key_times().iter().map(|&t| skel.compute_world_matrices(&sample_pose(skel, clip, t))).collect();
    // The flattest a foot ever gets near the ground is where its ankle is lowest.
    feet.iter()
        .filter_map(|&f| {
            let stand = poses.iter().min_by(|a, b| a[f.0].w_axis.y.total_cmp(&b[f.0].w_axis.y))?;
            Some(down(stand, f) - down(&rest, f))
        })
        .reduce(f32::min)
        .unwrap_or(0.0)
}

/// Moves the pelvis so that the lowest toe comes as near the ground as it does in the source.
fn settle_on_ground(src: (&Skeleton, &Clip), dst_skel: &Skeleton, out: &mut Clip, scale: f32) {
    let clearance = |skel: &Skeleton, clip: &Clip| {
        let toes = feet(skel);
        let lowest = |pose: &[Transform]| {
            let w = skel.compute_world_matrices(pose);
            toes.iter().map(|&(_, t)| w[t].w_axis.y).reduce(f32::min)
        };
        let moving = clip.all_key_times().iter().filter_map(|&t| lowest(&sample_pose(skel, clip, t))).reduce(f32::min)?;
        Some(moving - lowest(&skel.rest_pose())?)
    };
    let pelvis = bone_for_role(dst_skel, "Hips");
    let (Some(want), Some(have), Some(pelvis)) = (clearance(src.0, src.1), clearance(dst_skel, out), pelvis) else { return };
    let Some(i) = out.tracks.iter().position(|t| t.bone_index == pelvis) else { return };
    let moved = out.tracks[i]
        .translations
        .iter()
        .map(|&(t, v)| {
            let world = dst_skel.compute_world_matrices(&sample_pose(dst_skel, out, t));
            let parent = dst_skel.bones[pelvis].parent.map_or(Mat4::IDENTITY, |p| world[p]);
            (t, v + parent.inverse().transform_vector3(Vec3::Y * (want * scale - have)))
        })
        .collect();
    out.tracks[i].translations = moved;
}

/// Retargets `src_clip` from `src_skel` onto `dst_skel` using bind-pose world rotation deltas
/// (with the arms' rest directions aligned, so T-pose <-> A-pose rigs retarget cleanly), root/pelvis
/// height-ratio translation scaling, and target bone-length preservation on non-root bones.
/// Maps clips from `src_model` onto `dst_skel` using exact bone names when possible,
/// falling back to automatic humanoid role mapping (`auto_map_skeletons`).
pub fn retarget_clips_exact_or_auto(src_model: &Model, dst_skel: &Skeleton) -> Vec<Clip> {
    let mapping = auto_map_skeletons(&src_model.skeleton, dst_skel);
    let cfg = RetargetConfig::default();
    src_model
        .clips
        .iter()
        .map(|c| retarget_clip(&src_model.skeleton, c, dst_skel, &mapping, &cfg))
        .collect()
}

pub fn retarget_clip(
    src_skel: &Skeleton,
    src_clip: &Clip,
    dst_skel: &Skeleton,
    mapping: &[BoneMapEntry],
    cfg: &RetargetConfig,
) -> Clip {
    let mut out = Clip::new_empty(
        src_clip.name.clone(),
        src_clip.duration,
        src_clip.fps.max(1.0),
    );
    out.interpolation = src_clip.interpolation;
    out.looping = src_clip.looping;
    out.morph_tracks = src_clip.morph_tracks.clone();
    if mapping.is_empty() || src_skel.bones.is_empty() || dst_skel.bones.is_empty() {
        return out;
    }

    let mut dst_to_src: HashMap<usize, usize> = HashMap::with_capacity(mapping.len());
    for entry in mapping {
        if entry.src_bone < src_skel.bones.len() && entry.dst_bone < dst_skel.bones.len() {
            dst_to_src.insert(entry.dst_bone, entry.src_bone);
        }
    }
    if dst_to_src.is_empty() {
        return out;
    }

    let src_rest = src_skel.rest_pose();
    let dst_rest = dst_skel.rest_pose();
    let src_rest_world = src_skel.compute_world_matrices(&src_rest);
    let dst_rest_world = dst_skel.compute_world_matrices(&dst_rest);
    let src_rest_world_rots: Vec<Quat> = src_rest_world.iter().map(|&m| mat4_rot_quat(m)).collect();
    // A body that faces another way makes the same moves in its own frame, or it would walk sideways.
    let (from, to) = (character_forward(src_skel, &src_rest), character_forward(dst_skel, &dst_rest));
    let quarter = std::f32::consts::FRAC_PI_2;
    let turn = Quat::from_rotation_y((from.cross(to).y.atan2(from.dot(to)) / quarter).round() * quarter);
    let mut align = arm_rest_alignment(&src_rest_world, dst_skel, &dst_rest_world, &dst_to_src, turn);
    let heels = if cfg.flat_feet { standing_heel_lift(src_skel, src_clip).max(0.0) } else { 0.0 };
    if heels > 0.0 {
        for (foot, toe) in feet(dst_skel) {
            let along = (dst_rest_world[toe].w_axis - dst_rest_world[foot].w_axis).truncate();
            align[foot] = along.cross(Vec3::Y).try_normalize().map_or(Quat::IDENTITY, |across| Quat::from_axis_angle(across, heels.to_radians()));
        }
    }
    let dst_rest_world_rots: Vec<Quat> = dst_rest_world
        .iter()
        .zip(&align)
        .map(|(&m, &a)| (a * mat4_rot_quat(m)).normalize())
        .collect();

    let root_scale = if let Some(override_s) = cfg.root_scale_override {
        override_s.max(1e-4)
    } else if cfg.scale_root_translation {
        stride_ratio((src_skel, &src_rest_world), (dst_skel, &dst_rest_world)).unwrap_or(1.0)
    } else {
        1.0
    };

    let dst_pelvis = dst_skel
        .bones
        .iter()
        .position(|b| classify_canonical_role(&b.name) == Some("Hips"))
        .or_else(|| find_pelvis_or_root_bone(dst_skel));

    let mut sample_times = src_clip.all_key_times();
    if sample_times.is_empty() {
        sample_times.push(0.0);
        if src_clip.duration > 1e-4 {
            sample_times.push(src_clip.duration);
        }
    }

    let n_dst = dst_skel.bones.len();
    for &t in &sample_times {
        let src_pose = sample_pose(src_skel, src_clip, t);
        let src_world = src_skel.compute_world_matrices(&src_pose);

        let mut dst_world: Vec<Mat4> = Vec::with_capacity(n_dst);
        let mut dst_world_rots: Vec<Quat> = Vec::with_capacity(n_dst);

        for d in 0..n_dst {
            let parent_w = dst_skel.bones[d]
                .parent
                .filter(|&p| p < d)
                .map(|p| dst_world[p])
                .unwrap_or(Mat4::IDENTITY);
            let parent_rot_w = dst_skel.bones[d]
                .parent
                .filter(|&p| p < d)
                .map(|p| dst_world_rots[p])
                .unwrap_or(Quat::IDENTITY);

            let Some(&s) = dst_to_src.get(&d) else {
                let local = dst_rest[d];
                dst_world.push(parent_w * local.to_mat4());
                dst_world_rots.push((parent_rot_w * local.rotation).normalize());
                continue;
            };

            // Bind-pose world rotation delta conversion:
            // delta_w = R_src_world * R_src_rest_world^-1
            // R_dst_world = delta_w * R_dst_rest_world (arms already aligned to the source's rest)
            let src_rot_w = mat4_rot_quat(src_world[s]);
            let delta_w = (turn * src_rot_w * src_rest_world_rots[s].inverse() * turn.inverse()).normalize();
            let target_dst_rot_w = (delta_w * dst_rest_world_rots[d]).normalize();
            let dst_local_rot = (parent_rot_w.inverse() * target_dst_rot_w).normalize();

            let is_root = is_root_translation_bone(dst_skel, d, dst_pelvis);
            let (dst_local_t, write_t) = if is_root {
                let src_pos_w = src_world[s].transform_point3(Vec3::ZERO);
                let src_rest_pos_w = src_rest_world[s].transform_point3(Vec3::ZERO);
                let dst_rest_pos_w = dst_rest_world[d].transform_point3(Vec3::ZERO);
                let target_pos_w = dst_rest_pos_w + turn * (src_pos_w - src_rest_pos_w) * root_scale;
                let inv_parent = if parent_w.determinant().abs() > 1e-8 {
                    parent_w.inverse()
                } else {
                    Mat4::IDENTITY
                };
                let local_t = inv_parent.transform_point3(target_pos_w);
                if local_t.is_finite() {
                    (local_t, true)
                } else {
                    (dst_rest[d].translation, false)
                }
            } else if cfg.preserve_target_bone_lengths {
                (dst_rest[d].translation, false)
            } else {
                let src_dt = src_pose[s].translation - src_rest[s].translation;
                (dst_rest[d].translation + src_dt * root_scale, true)
            };

            let tf = Transform::new(dst_local_t, dst_local_rot, dst_rest[d].scale);
            dst_world.push(parent_w * tf.to_mat4());
            dst_world_rots.push(target_dst_rot_w);

            out.set_bone_key_channels(
                d,
                t,
                write_t.then_some(dst_local_t),
                Some(dst_local_rot),
                None,
                1e-6,
            );
        }
    }

    enforce_quaternion_continuity(&mut out);
    if heels > 0.0 {
        settle_on_ground((src_skel, src_clip), dst_skel, &mut out, root_scale);
    }
    out
}

/// A motion file without a character, saved in the middle of the motion, rests in one of its own frames, and nothing in it
/// tells how the body really stands. The target can tell when it is the same rig. Returns what to say when nobody can.
fn find_lost_rest(src: &mut Model, dst: &Skeleton, mapping: &[BoneMapEntry]) -> Option<String> {
    let rest = src.skeleton.rest_pose();
    let skel = &mut src.skeleton;
    let is_rest = |pose: Vec<Transform>| pose.iter().zip(&rest).all(|(a, b)| a.rotation.dot(b.rotation).abs() > 0.99999);
    let has_rest = !src.primitives.is_empty()
        || !src.clips.iter().any(|c| c.all_key_times().into_iter().any(|t| is_rest(sample_pose(skel, c, t))));
    if has_rest {
        return None;
    }
    if same_build(skel, dst, mapping) {
        let ours = dst.compute_world_matrices(&dst.rest_pose());
        skel.rest_as_bound(&mapping.iter().map(|e| (e.src_bone, ours[e.dst_bone].inverse())).collect());
        return None;
    }
    (!stands_even(skel)).then(|| "이 파일은 캐릭터 없이 동작 중간 자세로 저장돼 원본의 기본 자세를 알 수 없습니다. 몸이 비틀려 보이면 원본 캐릭터가 함께 든 파일로 다시 가져오세요.".to_string())
}

/// True when the two are one rig: the bones sit at the same places on their parents.
fn same_build(src: &Skeleton, dst: &Skeleton, mapping: &[BoneMapEntry]) -> bool {
    let partner: HashMap<usize, usize> = mapping.iter().map(|e| (e.src_bone, e.dst_bone)).collect();
    let alike: Vec<bool> = mapping
        .iter()
        .filter_map(|e| {
            let (s, d) = (&src.bones[e.src_bone], &dst.bones[e.dst_bone]);
            let (a, b) = (s.rest_local.translation, d.rest_local.translation);
            (partner.get(&s.parent?) == Some(&d.parent?)).then(|| a.distance(b) < 1e-3 + 0.01 * b.length())
        })
        .collect();
    !alike.is_empty() && alike.iter().filter(|&&a| a).count() * 10 >= alike.len() * 9
}

/// True when both hands and both feet are level and side by side, as in a T-pose put in the first frame on purpose.
fn stands_even(skel: &Skeleton) -> bool {
    let (body, size) = (read_body(skel), crate::physics::char_scale(skel));
    let world = skel.compute_world_matrices(&skel.rest_pose());
    body.limbs.iter().filter_map(|l| Some((l.end(), body.mirror[l.end()]?))).all(|(a, b)| {
        let apart = (world[a].w_axis - world[b].w_axis).truncate();
        apart.reject_from_normalized(body.across).length() < 0.05 * size
    })
}

/// Loads a source model and its clips from `path`, auto-maps skeletons to `dst_skel`, and retargets all clips.
/// The last value is what to tell the user: few bones have a counterpart, or the source stands on its toes.
pub fn load_and_retarget_clips(
    path: &Path,
    dst_skel: &Skeleton,
    cfg: &RetargetConfig,
) -> Result<(Vec<Clip>, Vec<BoneMapEntry>, Option<String>), String> {
    let mut src_model = crate::io::load_model(path).map_err(|e| e.to_string())?;
    crate::io::name_clips(&mut src_model.clips, path, true);
    let mapping = auto_map_skeletons(&src_model.skeleton, dst_skel);
    if src_model.clips.is_empty() {
        return Err("소스 파일에 리타깃할 애니메이션 클립이 없습니다.".to_string());
    }
    let (theirs, ours) = (src_model.skeleton.bones.len(), dst_skel.bones.len());
    let pairs = format!("원본 본 {theirs}개와 이 캐릭터 본 {ours}개 중 {}쌍만 짝이 맞", mapping.len());
    if mapping.len() * 10 < theirs.min(ours) {
        return Err(format!("{pairs}아 옮기지 않았습니다. 몸의 구조가 너무 다른 동작입니다."));
    }
    let mut notes = Vec::new();
    notes.extend(find_lost_rest(&mut src_model, dst_skel, &mapping));
    if mapping.len() * 2 < theirs.min(ours) {
        notes.push(format!("{pairs}았습니다. 짝이 없는 본은 움직이지 않으니 결과를 눈으로 확인하세요."));
    }
    let clips = src_model
        .clips
        .iter()
        .map(|clip| retarget_clip(&src_model.skeleton, clip, dst_skel, &mapping, cfg))
        .collect();
    let heels = src_model.clips.iter().map(|c| standing_heel_lift(&src_model.skeleton, c)).fold(0.0, f32::max);
    if heels > 12.0 && !cfg.flat_feet {
        notes.push(format!("원본이 발뒤꿈치를 {heels:.0}도 든 채(굽 높은 신발처럼) 서 있어 이 캐릭터도 까치발로 섭니다. 발바닥을 붙이려면 이 클립을 지우고 발바닥 붙이기(flat_feet)를 켜서 다시 가져오세요."));
    }
    Ok((clips, mapping, (!notes.is_empty()).then(|| notes.join(" "))))
}

// ============================================================================
// 2. Prop Attachment & Two-Hand Grip Lock
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BuiltinPropKind {
    Sword,
    GreatSword,
    Staff,
    Shield,
    Gun,
}

/// Where a prop's mesh came from, so a saved project can rebuild it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum PropSource {
    Builtin(BuiltinPropKind),
    File(String),
    MeshPreset(String),
}

#[derive(Debug, Clone)]
pub struct AttachedProp {
    pub blade_edge_local: Option<Vec3>,
    pub double_edged: Option<bool>,
    /// The way from the grip to the end that strikes or fires, on the mesh's own axes. Guessed when absent.
    pub tip_end: Option<Vec3>,
    /// Where the hands hold it, as a range along that axis in the mesh's own coordinates.
    pub grip_range: Option<[f32; 2]>,
    pub name: String,
    pub source: PropSource,
    pub socket_bone: usize,
    pub local_offset: Transform,
    pub grip_local_pos: Vec3,
    pub model: Model,
    pub bone_poses: Vec<Transform>,
    pub tracks: Vec<PropTrack>,
    // Keep edits even if the source mesh is temporarily missing or a bone was renamed.
    pub unresolved_poses: Vec<(String, Transform)>,
    pub visible: bool,
}

/// One local transform channel. None means the socket offset.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PropTrack {
    pub clip: usize,
    pub bone: Option<String>,
    pub keys: Vec<(f64, Transform)>,
}

impl PropTrack {
    pub(crate) fn sample_keys(keys: &[(f64, Transform)], time: f64) -> Option<Transform> {
        let i = keys.partition_point(|(t, _)| *t <= time);
        match (i.checked_sub(1).and_then(|j| keys.get(j)), keys.get(i)) {
            (Some(&(a, from)), Some(&(b, to))) => {
                let u = ((time - a) / (b - a)) as f32;
                Some(Transform::new(from.translation.lerp(to.translation, u),
                    slerp_shortest(from.rotation, to.rotation, u), from.scale.lerp(to.scale, u)))
            }
            (Some(k), _) | (_, Some(k)) => Some(k.1),
            _ => None,
        }
    }
}

impl AttachedProp {
    pub fn evaluated(&self, clip: Option<usize>, time: f64) -> (Transform, Vec<Transform>) {
        let mut offset = self.local_offset;
        let mut pose = self.bone_poses.clone();
        for track in self.tracks.iter().filter(|t| Some(t.clip) == clip) {
            let Some(value) = PropTrack::sample_keys(&track.keys, time) else { continue };
            if let Some(name) = &track.bone {
                if let Some(i) = self.model.skeleton.find_bone_by_name(name) {
                    pose[i] = value;
                }
            } else {
                offset = value;
            }
        }
        (offset, pose)
    }

    pub fn set_local(&mut self, bone: Option<usize>, value: Transform, key: Option<(usize, f64)>) {
        let Some((clip, time)) = key else {
            match bone {
                Some(i) => self.bone_poses[i] = value,
                None => self.local_offset = value,
            }
            return;
        };
        let name = bone.map(|i| self.model.skeleton.bones[i].name.as_str());
        let idx = self.tracks.iter().position(|t| t.clip == clip && t.bone.as_deref() == name)
            .unwrap_or_else(|| {
                self.tracks.push(PropTrack { clip, bone: name.map(str::to_owned), keys: Vec::new() });
                self.tracks.len() - 1
            });
        let keys = &mut self.tracks[idx].keys;
        let i = keys.partition_point(|(t, _)| *t < time - 1e-6);
        if i < keys.len() && (keys[i].0 - time).abs() <= 1e-6 {
            keys[i] = (time, value);
        } else {
            keys.insert(i, (time, value));
        }
    }

    pub fn world_skin(&self, sockets: &[Mat4], clip: Option<usize>, time: f64) -> Vec<Mat4> {
        let (offset, pose) = self.evaluated(clip, time);
        let world = sockets.get(self.socket_bone).copied().unwrap_or(Mat4::IDENTITY) * offset.to_mat4();
        self.model.skeleton.compute_skin_matrices(&pose).into_iter().map(|skin| world * skin).collect()
    }
}

struct RigidMeshBuilder {
    vertices: Vec<SkinnedVertex>,
    indices: Vec<u32>,
}

impl RigidMeshBuilder {
    fn new() -> Self {
        Self {
            vertices: Vec::new(),
            indices: Vec::new(),
        }
    }

    fn push_tri(&mut self, a: Vec3, b: Vec3, c: Vec3, uv_a: [f32; 2], uv_b: [f32; 2], uv_c: [f32; 2]) {
        let n = (b - a).cross(c - a).normalize_or(Vec3::Y);
        let base = self.vertices.len() as u32;
        for (p, uv) in [(a, uv_a), (b, uv_b), (c, uv_c)] {
            self.vertices.push(SkinnedVertex {
                position: p.to_array(),
                normal: n.to_array(),
                uv,
                joints: [0, 0, 0, 0],
                weights: [1.0, 0.0, 0.0, 0.0],
            });
        }
        self.indices.extend_from_slice(&[base, base + 1, base + 2]);
    }

    fn push_quad(&mut self, a: Vec3, b: Vec3, c: Vec3, d: Vec3) {
        self.push_tri(a, b, c, [0.0, 0.0], [1.0, 0.0], [1.0, 1.0]);
        self.push_tri(a, c, d, [0.0, 0.0], [1.0, 1.0], [0.0, 1.0]);
    }

    /// Adds an axis-aligned or tapered frustum along Y from `y0` to `y1`.
    fn add_tapered_box(
        &mut self,
        y0: f32,
        y1: f32,
        hx0: f32,
        hz0: f32,
        hx1: f32,
        hz1: f32,
    ) {
        let b0 = Vec3::new(-hx0, y0, -hz0);
        let b1 = Vec3::new(hx0, y0, -hz0);
        let b2 = Vec3::new(hx0, y0, hz0);
        let b3 = Vec3::new(-hx0, y0, hz0);

        let t0 = Vec3::new(-hx1, y1, -hz1);
        let t1 = Vec3::new(hx1, y1, -hz1);
        let t2 = Vec3::new(hx1, y1, hz1);
        let t3 = Vec3::new(-hx1, y1, hz1);

        // Sides (outward CCW)
        self.push_quad(b0, b1, t1, t0); // -Z
        self.push_quad(b1, b2, t2, t1); // +X
        self.push_quad(b2, b3, t3, t2); // +Z
        self.push_quad(b3, b0, t0, t3); // -X
        // Bottom & top caps
        self.push_quad(b3, b2, b1, b0); // -Y
        self.push_quad(t0, t1, t2, t3); // +Y
    }

    /// Adds a 4-sided pyramid tip from `y0` to apex `(0, y1, 0)`.
    fn add_tip(&mut self, y0: f32, y1: f32, hx: f32, hz: f32) {
        let b0 = Vec3::new(-hx, y0, -hz);
        let b1 = Vec3::new(hx, y0, -hz);
        let b2 = Vec3::new(hx, y0, hz);
        let b3 = Vec3::new(-hx, y0, hz);
        let apex = Vec3::new(0.0, y1, 0.0);

        self.push_tri(b0, b1, apex, [0.0, 0.0], [1.0, 0.0], [0.5, 1.0]);
        self.push_tri(b1, b2, apex, [0.0, 0.0], [1.0, 0.0], [0.5, 1.0]);
        self.push_tri(b2, b3, apex, [0.0, 0.0], [1.0, 0.0], [0.5, 1.0]);
        self.push_tri(b3, b0, apex, [0.0, 0.0], [1.0, 0.0], [0.5, 1.0]);
    }

    /// Adds an octahedron centered at `(0, cy, 0)` with half-extents `(rx, ry, rz)`.
    fn add_octahedron(&mut self, cy: f32, rx: f32, ry: f32, rz: f32) {
        let top = Vec3::new(0.0, cy + ry, 0.0);
        let bot = Vec3::new(0.0, cy - ry, 0.0);
        let p0 = Vec3::new(-rx, cy, 0.0);
        let p1 = Vec3::new(0.0, cy, -rz);
        let p2 = Vec3::new(rx, cy, 0.0);
        let p3 = Vec3::new(0.0, cy, rz);

        let ring = [p0, p1, p2, p3];
        for i in 0..4 {
            let a = ring[i];
            let b = ring[(i + 1) % 4];
            self.push_tri(a, b, top, [0.0, 0.0], [1.0, 0.0], [0.5, 1.0]);
            self.push_tri(b, a, bot, [0.0, 0.0], [1.0, 0.0], [0.5, 1.0]);
        }
    }

    /// Turns then shifts everything added so far; the boxes above only grow along +Y.
    fn moved(mut self, rotation: Quat, shift: Vec3) -> Self {
        for v in &mut self.vertices {
            v.position = (rotation * Vec3::from(v.position) + shift).to_array();
            v.normal = (rotation * Vec3::from(v.normal)).to_array();
        }
        self
    }

    fn into_primitive(self, name: &str, material_index: usize) -> MeshPrimitive {
        MeshPrimitive {
            name: name.to_string(),
            vertices: self.vertices,
            indices: self.indices,
            material_index: Some(material_index),
            morph_targets: Vec::new(),
        }
    }
}

pub(crate) fn rigid_prop_skeleton() -> Skeleton {
    Skeleton {
        fbx_frames: false,
        bones: vec![Bone {
            name: "prop_root".to_string(),
            parent: None,
            rest_local: Transform::IDENTITY,
            inverse_bind: Mat4::IDENTITY,
        }],
    }
}

/// Creates a procedural 3D shaded weapon prop with rigid joint-0 weights and sensible grip offset.
pub fn create_builtin_weapon_prop(kind: BuiltinPropKind, socket_bone: usize) -> AttachedProp {
    let mut handle = RigidMeshBuilder::new();
    let mut guard = RigidMeshBuilder::new();
    let mut blade = RigidMeshBuilder::new();

    let (name, grip_local_pos, materials) = match kind {
        BuiltinPropKind::Sword => {
            // Hilt (-0.14..0.08) + pommel + crossguard + tapered blade (0.12..0.90)
            handle.add_tapered_box(-0.14, 0.08, 0.017, 0.015, 0.018, 0.016);
            guard.add_tapered_box(-0.18, -0.14, 0.026, 0.022, 0.020, 0.018);
            guard.add_tapered_box(0.08, 0.12, 0.095, 0.022, 0.090, 0.020);
            blade.add_tapered_box(0.12, 0.78, 0.026, 0.008, 0.016, 0.005);
            blade.add_tip(0.78, 0.90, 0.016, 0.005);
            (
                "Sword".to_string(),
                Vec3::new(0.0, -0.07, 0.0),
                vec![
                    Material::pbr("SwordGrip", [0.24, 0.16, 0.11, 1.0], 0.0, 0.78),
                    Material::pbr("SwordGuard", [0.76, 0.62, 0.30, 1.0], 0.85, 0.30),
                    Material::pbr("SwordBlade", [0.82, 0.85, 0.90, 1.0], 0.92, 0.22),
                ],
            )
        }
        BuiltinPropKind::GreatSword => {
            // Long two-handed hilt (-0.28..0.10) + heavy pommel + wide crossguard + broad blade (0.15..1.30)
            handle.add_tapered_box(-0.28, 0.10, 0.020, 0.018, 0.022, 0.020);
            guard.add_tapered_box(-0.34, -0.28, 0.034, 0.028, 0.024, 0.022);
            guard.add_tapered_box(0.10, 0.15, 0.145, 0.028, 0.135, 0.025);
            blade.add_tapered_box(0.15, 1.12, 0.044, 0.011, 0.028, 0.007);
            blade.add_tip(1.12, 1.30, 0.028, 0.007);
            (
                "GreatSword".to_string(),
                Vec3::new(0.0, -0.20, 0.0),
                vec![
                    Material::pbr("GreatSwordGrip", [0.20, 0.13, 0.10, 1.0], 0.0, 0.80),
                    Material::pbr("GreatSwordGuard", [0.58, 0.56, 0.52, 1.0], 0.80, 0.35),
                    Material::pbr("GreatSwordBlade", [0.78, 0.82, 0.88, 1.0], 0.92, 0.24),
                ],
            )
        }
        BuiltinPropKind::Staff => {
            // Long wooden shaft (-0.75..0.88) + metallic collar & ferrule + crystal finial (0.94..1.14)
            handle.add_tapered_box(-0.72, 0.86, 0.018, 0.018, 0.020, 0.020);
            guard.add_tapered_box(-0.76, -0.72, 0.022, 0.022, 0.020, 0.020);
            guard.add_tapered_box(0.86, 0.94, 0.032, 0.032, 0.044, 0.044);
            blade.add_octahedron(1.04, 0.055, 0.105, 0.055);
            (
                "Staff".to_string(),
                Vec3::new(0.0, -0.35, 0.0),
                vec![
                    Material::pbr("StaffShaft", [0.34, 0.22, 0.12, 1.0], 0.0, 0.72),
                    Material::pbr("StaffCollar", [0.74, 0.60, 0.28, 1.0], 0.85, 0.28),
                    Material {
                        emissive: [0.12, 0.35, 0.55],
                        ..Material::pbr("StaffCrystal", [0.30, 0.78, 0.96, 1.0], 0.2, 0.15)
                    },
                ],
            )
        }
        BuiltinPropKind::Shield => {
            // Grip along Y in the fist; the 0.92 m plate stands 7 cm in front of it (+Z).
            handle.add_tapered_box(-0.09, 0.09, 0.014, 0.014, 0.014, 0.014);
            guard.add_octahedron(0.06, 0.085, 0.085, 0.055);
            guard = guard.moved(Quat::IDENTITY, Vec3::Z * 0.085);
            blade.add_tapered_box(-0.50, -0.12, 0.05, 0.012, 0.29, 0.014);
            blade.add_tapered_box(-0.12, 0.42, 0.29, 0.014, 0.29, 0.014);
            blade = blade.moved(Quat::IDENTITY, Vec3::Z * 0.07);
            (
                "Shield".to_string(),
                Vec3::ZERO,
                vec![
                    Material::pbr("ShieldGrip", [0.24, 0.16, 0.11, 1.0], 0.0, 0.78),
                    Material::pbr("ShieldBoss", [0.76, 0.62, 0.30, 1.0], 0.85, 0.30),
                    Material::pbr("ShieldPlate", [0.42, 0.50, 0.62, 1.0], 0.75, 0.36),
                ],
            )
        }
        BuiltinPropKind::Gun => {
            // Pistol grip along Y in the fist, stock back to -Z, muzzle out at +Z 0.58.
            let along_z = Quat::from_rotation_x(std::f32::consts::FRAC_PI_2);
            handle.add_tapered_box(-0.10, 0.05, 0.016, 0.024, 0.016, 0.022);
            guard.add_tapered_box(-0.30, -0.10, 0.018, 0.055, 0.018, 0.030);
            guard.add_tapered_box(0.14, 0.36, 0.022, 0.024, 0.020, 0.022);
            guard = guard.moved(along_z, Vec3::Y * 0.075);
            blade.add_tapered_box(-0.10, 0.14, 0.022, 0.036, 0.022, 0.036);
            blade.add_tapered_box(0.36, 0.58, 0.011, 0.011, 0.011, 0.011);
            blade = blade.moved(along_z, Vec3::Y * 0.085);
            (
                "Gun".to_string(),
                Vec3::new(0.0, 0.05, 0.25),
                vec![
                    Material::pbr("GunGrip", [0.14, 0.14, 0.15, 1.0], 0.05, 0.75),
                    Material::pbr("GunStock", [0.36, 0.24, 0.14, 1.0], 0.0, 0.68),
                    Material::pbr("GunMetal", [0.34, 0.36, 0.40, 1.0], 0.85, 0.32),
                ],
            )
        }
    };

    let primitives = vec![
        handle.into_primitive("handle", 0),
        guard.into_primitive("guard", 1),
        blade.into_primitive("blade", 2),
    ];

    let mut model = Model {
        name: name.clone(),
        skeleton: rigid_prop_skeleton(),
        primitives,
        materials,
        clips: Vec::new(),
        bounds_min: Vec3::ZERO,
        bounds_max: Vec3::ZERO,
    };
    let (bmin, bmax) = model.compute_bounds();
    model.bounds_min = bmin;
    model.bounds_max = bmax;

    AttachedProp {
        blade_edge_local: None,
        double_edged: None,
        tip_end: None,
        grip_range: None,
        name,
        source: PropSource::Builtin(kind),
        socket_bone,
        local_offset: Transform::IDENTITY,
        grip_local_pos,
        bone_poses: model.skeleton.rest_pose(),
        tracks: Vec::new(),
        unresolved_poses: Vec::new(),
        model,
        visible: true,
    }
}

/// Keep the skin and bind matrices of articulated props. Normalize rigid ones as before.
pub fn attach_model_as_prop(mut model: Model, source: PropSource, socket_bone: usize) -> AttachedProp {
    if model.skeleton.bones.len() <= 1 {
        for prim in &mut model.primitives {
            for v in &mut prim.vertices {
                v.joints = [0; 4];
                v.weights = [1.0, 0.0, 0.0, 0.0];
            }
        }
        model.skeleton = rigid_prop_skeleton();
    }
    model.clips.clear();
    let (bmin, bmax) = model.compute_bounds();
    model.bounds_min = bmin;
    model.bounds_max = bmax;

    let name = if model.name.is_empty() {
        "Prop".to_string()
    } else {
        model.name.clone()
    };

    AttachedProp {
        blade_edge_local: None,
        double_edged: None,
        tip_end: None,
        grip_range: None,
        name,
        source,
        socket_bone,
        local_offset: Transform::IDENTITY,
        grip_local_pos: Vec3::new(0.0, -0.15, 0.0),
        bone_poses: model.skeleton.rest_pose(),
        tracks: Vec::new(),
        unresolved_poses: Vec::new(),
        model,
        visible: true,
    }
}

/// Computes the world transform matrix of `prop` given the character's current bone world matrices.
pub fn compute_prop_world_matrix(bone_world_mats: &[Mat4], prop: &AttachedProp) -> Mat4 {
    let socket_w = bone_world_mats
        .get(prop.socket_bone)
        .copied()
        .unwrap_or(Mat4::IDENTITY);
    socket_w * prop.local_offset.to_mat4()
}

/// One matrix per prop, `None` for a hidden one.
pub fn compute_prop_world_matrices(bone_world_mats: &[Mat4], props: &[AttachedProp]) -> Vec<Option<Mat4>> {
    props.iter().map(|p| p.visible.then(|| compute_prop_world_matrix(bone_world_mats, p))).collect()
}

/// Which of several props counts as the weapon, from each one's `(socket bone, visible)`:
/// a shown one before a hidden one, then one in the right hand, then the first attached.
pub fn pick_weapon(skel: &Skeleton, props: impl Iterator<Item = (usize, bool)>) -> Option<usize> {
    let right = find_hand_pair(skel).map(|(r, _)| r);
    let in_right = |b: usize| right.is_some_and(|r| crate::anatomy::under(skel, b, r));
    // A prop on a bone this model lacks is nowhere.
    let held = props.enumerate().filter(|(_, (bone, _))| *bone < skel.bones.len());
    held.min_by_key(|&(_, (bone, visible))| (!visible, !in_right(bone))).map(|(i, _)| i)
}

/// The two ends of a prop along its longest axis, in the socket bone's space. The end farther
/// from the grip comes first: the tip of a sword or spear, then its butt. `tip_end` overrules the guess, which is
/// wrong for a pole held nearer its head than its foot.
pub fn prop_ends(prop: &AttachedProp) -> (Vec3, Vec3) {
    let (lo, hi) = prop.model.compute_bounds();
    let size = prop.tip_end.map_or(hi - lo, Vec3::abs);
    let axis = if size.x >= size.y && size.x >= size.z {
        Vec3::X
    } else if size.y >= size.z {
        Vec3::Y
    } else {
        Vec3::Z
    };
    let mid = (lo + hi) * 0.5;
    let flat = mid - axis * mid.dot(axis);
    let (a, b) = (hi.dot(axis), lo.dot(axis));
    let (tip, butt) = if prop.tip_end.map_or(a.abs() >= b.abs(), |d| d.dot(axis) > 0.) { (a, b) } else { (b, a) };
    let m = prop.local_offset.to_mat4();
    (m.transform_point3(flat + axis * tip), m.transform_point3(flat + axis * butt))
}

/// Which way a blade's edge faces, in the socket bone's space. `None` for a round weapon, and for one
/// that is flat over only a small part of its reach, like a spear with its head.
// shortcut: the blade's flat side must lie along the mesh's own axes, as `prop_ends` also assumes.
pub fn blade_edge(prop: &AttachedProp) -> Option<Vec3> {
    blade_edge_spec(prop).map(|spec| spec.0)
}

/// Signed cutting edge in socket space and whether its opposite is also sharp.
/// A symmetric blade has no intrinsic sign. The session orients it to the hand.
pub fn blade_edge_spec(prop: &AttachedProp) -> Option<(Vec3, bool)> {
    let round_or_blunt = matches!(prop.source, PropSource::Builtin(BuiltinPropKind::Staff | BuiltinPropKind::Shield | BuiltinPropKind::Gun));
    let inferred = if round_or_blunt || (prop.blade_edge_local.is_some() && prop.double_edged.is_some()) {
        None
    } else {
        mesh_edge(&prop.model)
    };
    let edge = prop.blade_edge_local.or_else(|| inferred.map(|s| s.0))?;
    let double = prop.double_edged.unwrap_or_else(|| inferred.is_some_and(|s| s.1));
    let edge = prop.local_offset.to_mat4().transform_vector3(edge).try_normalize()?;
    Some((edge, double))
}

/// The cut through a prop across its long axis at `at`.
struct Section {
    /// The wide axis of the cut, its two margins along it, and the size both ways.
    wide: usize,
    sides: [f32; 2],
    width: f32,
    thin: f32,
    /// How thick it is at each margin.
    margins: [f32; 2],
    /// The whole length of the prop.
    length: f32,
}

impl Section {
    fn read(model: &Model, long: usize, at: f32) -> Option<Self> {
        let (u, v) = ((long + 1) % 3, (long + 2) % 3);
        let bounds = model.compute_bounds();
        let mut points = Vec::new();
        let (mut a, mut b) = (Vec3::INFINITY, Vec3::NEG_INFINITY);
        for prim in &model.primitives {
            for tri in prim.indices.chunks_exact(3) {
                let p = [0, 1, 2].map(|i| Vec3::from_array(prim.vertices[tri[i] as usize].position));
                for (p, q) in [(p[0], p[1]), (p[1], p[2]), (p[2], p[0])] {
                    if (p[long] <= at) != (q[long] <= at) {
                        let c = p.lerp(q, (at - p[long]) / (q[long] - p[long]));
                        (a, b) = (a.min(c), b.max(c));
                        points.push(c);
                    }
                }
            }
        }
        let size = b - a;
        let (wide, thin) = if size[u] >= size[v] { (u, v) } else { (v, u) };
        let margins = [a[wide], b[wide]].map(|side| {
            let mut range = (f32::INFINITY, f32::NEG_INFINITY);
            for p in &points {
                if (p[wide] - side).abs() <= 0.08 * size[wide] {
                    range = (range.0.min(p[thin]), range.1.max(p[thin]));
                }
            }
            range.1 - range.0
        });
        (size[wide] > 0.0).then_some(Self { wide, sides: [a[wide], b[wide]], width: size[wide], thin: size[thin], margins, length: (bounds.1 - bounds.0)[long] })
    }

    /// Flat like a blade. A thick block that is square on both sides is not one, like the lock of an iron bar:
    /// that one is 6 % of its length thick, and square blades are at most 2 %.
    fn flat(&self) -> bool {
        let square = self.margins[0].min(self.margins[1]) >= 0.75 * self.thin;
        let block = square && self.width < 4.0 * self.thin && self.thin > 0.04 * self.length;
        self.width >= 2.0 * self.thin && !block
    }

    fn taper(&self) -> f32 {
        self.margins[0] - self.margins[1]
    }

    /// A thick back that runs out into an edge, like a sabre, whatever the width.
    fn wedge(&self) -> bool {
        self.taper().abs() > 0.6 * self.thin
    }
}

/// How far from the butt (0) towards the tip (1) the second hand may hold a prop: up to where the blade begins.
/// Never less than the rear 45 %, which is where the handle of a sword ends, and never the last tenth.
pub(crate) fn support_reach(prop: &AttachedProp) -> f32 {
    const HANDLE: f32 = 0.45;
    const TIP: f32 = 0.9;
    let (lo, hi) = prop.model.compute_bounds();
    let (tip, butt) = prop_ends(&AttachedProp { local_offset: Transform::IDENTITY, ..prop.clone() });
    let long = (tip - butt).abs().max_position();
    let blade = |k: f32| Section::read(&prop.model, long, butt[long] + (tip[long] - butt[long]) * k)
        .is_some_and(|s| s.flat() || s.wedge());
    if (hi - lo)[long] <= 0.0 {
        return HANDLE;
    }
    match (0..=22).map(|i| HANDLE + 0.02 * i as f32).find(|&k| blade(k)) {
        Some(k) => k.min(TIP),
        // The edge was declared by hand, and the shape does not tell where it begins.
        None if prop.blade_edge_local.is_some() => HANDLE,
        None => TIP,
    }
}

/// The way to the end of a prop that has the blade, and how far from the other end (0) towards it (1) the blade
/// begins. Read from the mesh alone, so it holds whatever `tip_end` says. Like `mesh_edge` it takes a weapon to be
/// modelled around its grip: the blade is on the longer side. `None` when neither side is clearly longer or no
/// slice of that side is a blade.
pub(crate) fn blade_span(model: &Model) -> Option<(Vec3, f32)> {
    const SLICES: usize = 20;
    let (lo, hi) = model.compute_bounds();
    let long = (hi - lo).max_position();
    let (tip, butt) = if hi[long].abs() >= lo[long].abs() { (hi[long], lo[long]) } else { (lo[long], hi[long]) };
    if tip.abs() < 1.1 * butt.abs() {
        return None;
    }
    let mut begins = None;
    for i in (0..SLICES).rev() {
        // Further down only a guard, a pommel or a butt cap is flat.
        if begins.is_some_and(|b| b > i + 2) {
            break;
        }
        let at = butt + (tip - butt) * (i as f32 + 0.5) / SLICES as f32;
        if Section::read(model, long, at).is_some_and(|s| s.flat() || s.wedge()) {
            begins = Some(i);
        }
    }
    let mut way = Vec3::ZERO;
    way[long] = (tip - butt).signum();
    begins.map(|i| (way, i as f32 / SLICES as f32))
}

/// `blade_edge_spec` for a weapon that is part of a character's skin: its cutting edge, and whether the other side cuts too.
/// Such a mesh follows no axis and holds pieces of the hand, so every way across it is tried. A blade is one along most of
/// its reach: sharp in front of a thick back, or flat with two thin sides. The jaw of a wrench, the scoop of a shovel and
/// the stock of a rifle are flat too, but only on 5 of the 13 cuts at most, where the dagger measured had 12.
// shortcut: the head of an axe is too short to count, so its cut stays unmeasured. Name the edge on the model if one comes.
pub(crate) fn skinned_edge(tip: Vec3, butt: Vec3, vertices: &[Vec3], faces: &[[usize; 3]]) -> Option<(Vec3, bool)> {
    const CUTS: usize = 13;
    const SHARP: f32 = 0.5;
    const BLUNT: f32 = 0.75;
    let long = (tip - butt).try_normalize()?;
    let (side, up) = long.any_orthonormal_pair();
    let used = || faces.iter().flatten().map(|&i| (vertices[i] - butt).dot(long));
    let (lo, hi) = used().fold((f32::INFINITY, f32::NEG_INFINITY), |(a, b), v| (a.min(v), b.max(v)));
    let cuts: Vec<Vec<Vec3>> = (0..CUTS).map(|k| {
        let at = hi * (0.35 + 0.05 * k as f32);
        faces.iter().flat_map(|f| [(f[0], f[1]), (f[1], f[2]), (f[2], f[0])]).filter_map(|(a, b)| {
            let (p, q) = (vertices[a] - butt, vertices[b] - butt);
            let (x, y) = (p.dot(long), q.dot(long));
            ((x <= at) != (y <= at)).then(|| p.lerp(q, (at - x) / (y - x)))
        }).collect()
    }).collect();
    let range = |points: &mut dyn Iterator<Item = f32>| points.fold((f32::INFINITY, f32::NEG_INFINITY), |(a, b), v| (a.min(v), b.max(v)));
    // For each way across: how many cuts are a blade towards it, how clearly, and where their edges lie.
    let (mut single, mut double) = ((0, 0f32, Vec3::ZERO), (0, 0f32, Vec3::ZERO));
    for deg in (0..360).step_by(2) {
        let (y, x) = (deg as f32).to_radians().sin_cos();
        let way = side * x + up * y;
        let across = long.cross(way);
        let (mut one, mut two) = ((0, 0f32, Vec3::ZERO), (0, 0f32, Vec3::ZERO));
        for cut in &cuts {
            let ((back, front), (a, b)) = (range(&mut cut.iter().map(|p| p.dot(way))), range(&mut cut.iter().map(|p| p.dot(across))));
            let (width, thick) = (front - back, b - a);
            if !(width > 0. && thick > 0.) {
                continue;
            }
            let margin = |at: f32| range(&mut cut.iter().filter(|p| (p.dot(way) - at).abs() <= 0.08 * width).map(|p| p.dot(across)));
            let (edge, spine) = (margin(front), margin(back));
            let (sharp, blunt) = ((edge.1 - edge.0) / thick, (spine.1 - spine.0) / thick);
            // From the middle of one side to the middle of the other: a diamond looks as flat some 13° off its edges.
            let along = (way * width + across * (edge.0 + edge.1 - spine.0 - spine.1) * 0.5).normalize();
            if width >= 0.5 * thick && sharp <= SHARP && blunt >= BLUNT {
                one = (one.0 + 1, one.1 + blunt - sharp, one.2 + along);
            }
            if width >= 2. * thick && (thick <= 0.04 * (hi - lo) || sharp.max(blunt) <= SHARP) {
                two = (two.0 + 1, two.1 + width / thick, two.2 + along);
            }
        }
        for (best, new) in [(&mut single, one), (&mut double, two)] {
            if (new.0, new.1) > (best.0, best.1) {
                *best = new;
            }
        }
    }
    let (most, both) = if single.0 >= double.0 { (single, false) } else { (double, true) };
    (3 * most.0 >= 2 * CUTS).then(|| most.2.try_normalize()).flatten().map(|edge| (edge, both))
}

fn mesh_edge(model: &Model) -> Option<(Vec3, bool)> {
    let (lo, hi) = model.compute_bounds();
    let long = (hi - lo).max_position();
    let (u, v) = ((long + 1) % 3, (long + 2) % 3);
    let tip = if hi[long].abs() >= lo[long].abs() { hi[long] } else { lo[long] };
    let mut votes = [0_i32; 3];
    let mut asymmetric = [[0_u8; 2]; 3];
    let mut wedges = [[0_u8; 2]; 3];
    for part in [0.4, 0.55, 0.7, 0.85] {
        let Some(cut) = Section::read(model, long, tip * part) else { continue };
        if !cut.flat() {
            wedges[cut.wide][usize::from(cut.taper() > 0.0)] += u8::from(cut.wedge());
            continue;
        }
        votes[cut.wide] += 1;
        // Compare thickness at the two margins, then extension from the grip axis.
        let shift = cut.sides[0] + cut.sides[1];
        let direction = if cut.taper().abs() > 0.35 * cut.thin {
            cut.taper()
        } else if shift.abs() > 0.2 * cut.width {
            shift
        } else {
            continue;
        };
        asymmetric[cut.wide][usize::from(direction > 0.0)] += 1;
    }
    // Too thick to be flat, but nearly all of it thins towards the same side. One such slice may be a fitting.
    if let Some((axis, side)) = [u, v].into_iter().flat_map(|a| [(a, 0), (a, 1)]).find(|&(a, side)| wedges[a][side] >= 3) {
        let mut edge = Vec3::ZERO;
        edge[axis] = if side == 0 { -1.0 } else { 1.0 };
        return Some((edge, false));
    }
    // Neutral slices establish the broad axis but do not outvote a projecting axe head.
    // Conflicting signs with no majority are inconclusive, not evidence for a second edge.
    let evidence = |i: usize| (asymmetric[i].iter().sum::<u8>(), votes[i]);
    let wide = if evidence(u) >= evidence(v) { u } else { v };
    let [negative, positive] = asymmetric[wide];
    let double = negative == 0 && positive == 0;
    if (double && votes[wide] < 3) || (!double && negative == positive) {
        return None;
    }
    let mut edge = Vec3::ZERO;
    edge[wide] = if negative > positive { -1.0 } else { 1.0 };
    Some((edge, double))
}

/// Where a built-in prop sits in a closed fist: its handle across the palm with the far end on the
/// thumb's side, and a blade's edge (or a gun's muzzle, a shield's face) the way the knuckles point.
/// `None` when the bone is not a hand with fingers to read that from.
pub fn fist_grip(skel: &Skeleton, hand: usize, kind: BuiltinPropKind) -> Option<Transform> {
    let side = classify_canonical_role(&skel.bones.get(hand)?.name)?.strip_prefix("Hand_")?;
    let world = skel.compute_world_matrices(&skel.rest_pose());
    let from_hand = world[hand].inverse();
    let knuckle = |finger: &str| Some(from_hand.transform_point3(world[bone_for_role(skel, &format!("{finger}1_{side}"))?].w_axis.truncate()));
    let (index, pinky) = (knuckle("Index")?, knuckle("Pinky")?);
    let mid = (index + pinky) * 0.5;
    let fingers = mid.try_normalize()?;
    let thumb_side = (index - pinky).reject_from_normalized(fingers).try_normalize()?;
    let palm = if side == "R" { thumb_side.cross(fingers) } else { fingers.cross(thumb_side) };
    let axes = match kind {
        BuiltinPropKind::Gun | BuiltinPropKind::Shield => Mat3::from_cols(thumb_side.cross(fingers), thumb_side, fingers),
        _ => Mat3::from_cols(fingers, thumb_side, fingers.cross(thumb_side)),
    };
    // Curled fingers close around a handle a little in front of the knuckles, on the palm's side.
    Some(Transform::new(mid + palm * 0.3 * mid.length(), Quat::from_mat3(&axes).normalize(), Vec3::ONE))
}

/// Local rotations that close the fingers of `hand` around a handle: 0 is the rest pose, 1 a fist.
/// Empty when the bone is not a hand with fingers.
pub fn finger_curl(skel: &Skeleton, hand: usize, amount: f32) -> Vec<(usize, Quat)> {
    finger_pose(skel, hand, [amount; 5], 0.0)
}

/// Local rotations for each finger (`curls = [thumb, index, middle, ring, pinky]`) and `spread` (`-1..=1`).
/// Computes palm and spread axes from the rest-pose hand geometry, skipping metacarpal bones.
pub fn finger_pose(skel: &Skeleton, hand: usize, curls: [f32; 5], spread: f32) -> Vec<(usize, Quat)> {
    let read = || {
        let side = classify_canonical_role(&skel.bones.get(hand)?.name)?.strip_prefix("Hand_")?;
        let world = skel.compute_world_matrices(&skel.rest_pose());
        let joint = |finger: &str, n: usize| bone_for_role(skel, &format!("{finger}{n}_{side}"));
        let pos = |b: usize| world[b].w_axis.truncate();
        let (index, pinky) = (pos(joint("Index", 1)?), pos(joint("Pinky", 1)?));
        let reach = (index + pinky) * 0.5 - pos(hand);
        let fingers = reach.try_normalize()?;
        let thumb_side = (index - pinky).reject_from_normalized(fingers).try_normalize()?;
        let palm = if side == "R" { thumb_side.cross(fingers) } else { fingers.cross(thumb_side) };
        let curl_axis = fingers.cross(palm);
        // Rotating around `fingers.cross(thumb_side)` by +angle swings fingers toward thumb/index in the palm plane.
        let spread_axis = fingers.cross(thumb_side).try_normalize();
        let spread_clamped = spread.clamp(-1.0, 1.0);
        let mut out = Vec::new();
        let mut bend = |bone: Option<usize>, axis: Vec3, degrees: f32, spread_deg: f32| {
            let Some(b) = bone else { return };
            let parent = skel.bones[b].parent.map_or(Quat::IDENTITY, |p| mat4_rot_quat(world[p]));
            let curl_turn = Quat::from_axis_angle(axis, degrees.to_radians());
            let turn = match spread_axis {
                Some(sa) if spread_deg.abs() > 1e-5 => {
                    curl_turn * Quat::from_axis_angle(sa, spread_deg.to_radians())
                }
                _ => curl_turn,
            };
            out.push((b, (parent.inverse() * turn * parent * skel.bones[b].rest_local.rotation).normalize()));
        };
        let finger_names = ["Index", "Middle", "Ring", "Pinky"];
        let spread_weights = [0.5_f32, 0.0, -0.45, -0.9];
        for (idx, &finger) in finger_names.iter().enumerate() {
            let amount = curls[idx + 1];
            for (n, degrees) in [(1, 65.0), (2, 80.0), (3, 45.0)] {
                let s_deg = if n == 1 { spread_clamped * spread_weights[idx] * 18.0 } else { 0.0 };
                bend(joint(finger, n), curl_axis, degrees * amount, s_deg);
            }
        }
        // The thumb comes round the front of the handle, over the index finger.
        if let (Some(base), Some(next)) = (joint("Thumb", 1), joint("Thumb", 2)) {
            let over = index + palm * 0.5 * reach.length() - pos(base);
            if let Some(axis) = (pos(next) - pos(base)).cross(over).try_normalize() {
                let amount = curls[0];
                for (n, degrees) in [(1, 20.0), (2, 30.0), (3, 35.0)] {
                    let s_deg = if n == 1 { spread_clamped * 0.45 * 18.0 } else { 0.0 };
                    bend(joint("Thumb", n), axis, degrees * amount, s_deg);
                }
            }
        }
        Some(out)
    };
    read().unwrap_or_default()
}

/// Finds `(hand_r, hand_l)` in `skeleton` using canonical role classification with name fallback.
pub fn find_hand_pair(skeleton: &Skeleton) -> Option<(usize, usize)> {
    let mut hand_r: Option<usize> = None;
    let mut hand_l: Option<usize> = None;

    for (i, bone) in skeleton.bones.iter().enumerate() {
        match classify_canonical_role(&bone.name) {
            Some("Hand_R") if hand_r.is_none() => hand_r = Some(i),
            Some("Hand_L") if hand_l.is_none() => hand_l = Some(i),
            _ => {}
        }
    }

    if hand_r.is_none() || hand_l.is_none() {
        for (i, bone) in skeleton.bones.iter().enumerate() {
            let tokens = tokenize_bone_name(&bone.name);
            if is_helper_or_twist_tokens(&tokens) {
                continue;
            }
            let is_hand = tokens.iter().any(|t| t == "hand" || t == "wrist")
                && !tokens.iter().any(|t| {
                    matches!(
                        t.as_str(),
                        "thumb" | "index" | "middle" | "ring" | "pinky" | "little" | "finger"
                    )
                });
            if !is_hand {
                continue;
            }
            if hand_r.is_none() && tokens.iter().any(|t| t == "r" || t == "right" || t == "rt") {
                hand_r = Some(i);
            } else if hand_l.is_none()
                && tokens.iter().any(|t| t == "l" || t == "left" || t == "lf")
            {
                hand_l = Some(i);
            }
        }
    }

    // Creatures whose arms end in an unnamed claw.
    let body = read_body(skeleton);
    let arm_end = |part| body.limbs.iter().find(|l| l.part == part && !l.stands).map(|l| l.end());
    match (hand_r.or_else(|| arm_end(BodyPartGroup::RightArm)), hand_l.or_else(|| arm_end(BodyPartGroup::LeftArm))) {
        (Some(r), Some(l)) if r != l => Some((r, l)),
        _ => None,
    }
}

/// Use the shared upper-body solver for named humanoid arms. Preserve the
/// generic IK route for an explicitly selected claw or unnamed end bone.
pub(crate) fn bake_aligned_grip(
    skel: &Skeleton, stack: &mut LayerStack, weapon: crate::compose::Weapon, other: usize,
    options: &serde_json::Value, limits: bool,
) -> Result<serde_json::Value, String> {
    crate::upper_body::validate(options)?;
    if crate::upper_body::Rig::new(skel).ok().and_then(|r| r.side(other)).is_some() {
        return crate::upper_body::hold(skel, stack, weapon, other, options, limits);
    }
    let shaft = (weapon.tip - weapon.butt).normalize_or(Vec3::Y);
    let offset = serde_json::from_value::<[f32;3]>(options["offset"].clone()).map(Vec3::from_array).unwrap_or_default();
    let along = options["along_m"].as_f64().unwrap_or(0.25) as f32;
    let start = options["start_time"].as_f64().unwrap_or(0.0);
    let end = options["end_time"].as_f64().unwrap_or(stack.duration());
    let blend = options["blend_time"].as_f64().unwrap_or(0.0);
    if other >= skel.bones.len() || weapon.bone >= skel.bones.len() || other == weapon.bone {
        return Err("두 손 본을 확인하세요.".to_owned());
    }
    let source = skel.compute_world_matrices(&stack.evaluate(skel, start.min(end).max(0.0)));
    let keep = options["along_m"].is_null() && options["offset"].is_null()
        && source[weapon.bone].w_axis.distance(source[other].w_axis) <= 0.45;
    let bake = |st: &mut LayerStack, enabled| {
        if options["slide"] == true {
            let (a,b) = (weapon.butt.dot(shaft)+0.05, weapon.tip.dot(shaft)-0.05);
            bake_hand_sliding_on_shaft(skel, st, weapon.bone, other, shaft, (a.min(b),a.max(b)), offset, (start,end), blend, enabled)
        } else {
            let grip = (!keep).then_some(offset+shaft*along);
            bake_two_hand_grip_lock(skel, st, weapon.bone, other, grip, start, end, blend, enabled)
        }
    };
    let mut free = limits.then(|| stack.clone());
    let pin = bake(stack, limits)?;
    let mut clamped = Vec::new();
    if let Some(ref mut free) = free {
        bake(free, false)?;
        for b in ik_joints(skel, other).unwrap_or_default() {
            if stack.active_clip().bone_key_times(b).into_iter().any(|t| {
                t >= start.min(end) && t <= start.max(end) &&
                stack.evaluate(skel,t)[b].rotation.angle_between(free.evaluate(skel,t)[b].rotation) > 0.001
            }) {
                clamped.push(skel.bones[b].name.clone());
            }
        }
    }
    Ok(serde_json::json!({"hand": skel.bones[other].name, "keyed_frames":pin.frames,"max_miss_m":pin.miss,"warning":pin.warning(),"clamped":clamped}))
}

/// Locks `secondary_hand` to a fixed local offset relative to `primary_hand` across `[start_time, end_time]`
/// by solving 2-bone IK on the secondary arm with smooth edge blending over `blend_time`.
#[allow(clippy::too_many_arguments)]
pub fn bake_two_hand_grip_lock(
    skeleton: &Skeleton,
    stack: &mut LayerStack,
    primary_hand: usize,
    secondary_hand: usize,
    grip_offset_in_primary: Option<Vec3>,
    start_time: f64,
    end_time: f64,
    blend_time: f64,
    apply_limits: bool,
) -> Result<PinResult, String> {
    if primary_hand >= skeleton.bones.len() || secondary_hand >= skeleton.bones.len() {
        return Err("유효하지 않은 손 본 인덱스입니다.".to_string());
    }
    if primary_hand == secondary_hand {
        return Err("주 손과 보조 손은 서로 다른 본이어야 합니다.".to_string());
    }
    let joints = ik_joints(skeleton, secondary_hand)
        .ok_or_else(|| "보조 손 위에 굽힐 관절이 두 개 있어야 합니다.".to_string())?;

    let (t0, t1) = if start_time <= end_time {
        (start_time.max(0.0), end_time.max(0.0))
    } else {
        (end_time.max(0.0), start_time.max(0.0))
    };

    let offset_local = match grip_offset_in_primary {
        Some(v) => v,
        None => {
            let start_pose = stack.evaluate(skeleton, t0);
            let start_world = skeleton.compute_world_matrices(&start_pose);
            let primary_w = start_world[primary_hand];
            let sec_pos_w = start_world[secondary_hand].transform_point3(Vec3::ZERO);
            if primary_w.determinant().abs() > 1e-8 {
                primary_w.inverse().transform_point3(sec_pos_w)
            } else {
                sec_pos_w - primary_w.transform_point3(Vec3::ZERO)
            }
        }
    };

    Ok(bake_limb_goal(skeleton, stack, &joints, (t0, t1), blend_time, apply_limits, Some(primary_hand), |world| {
        (world[primary_hand].transform_point3(offset_local), None)
    }))
}

/// Keeps `secondary_hand` on the shaft the `primary_hand` holds, wherever along it the hand already is: the
/// wrist goes to the nearest point of the line through the primary wrist along `shaft` (in the primary hand's
/// space), between `lo` and `hi` metres from it and never closer than a hand's width. A thrust lets the shaft
/// slide through the leading hand, which a fixed grip cannot follow.
#[allow(clippy::too_many_arguments)]
pub fn bake_hand_sliding_on_shaft(
    skeleton: &Skeleton,
    stack: &mut LayerStack,
    primary_hand: usize,
    secondary_hand: usize,
    shaft: Vec3,
    (lo, hi): (f32, f32),
    offset: Vec3,
    (t0, t1): (f64, f64),
    blend_time: f64,
    apply_limits: bool,
) -> Result<PinResult, String> {
    let joints = ik_joints(skeleton, secondary_hand).ok_or_else(|| "보조 손 위에 굽힐 관절이 두 개 있어야 합니다.".to_string())?;
    let shaft = shaft.normalize_or(Vec3::Y);
    Ok(bake_limb_goal(skeleton, stack, &joints, (t0.min(t1).max(0.0), t0.max(t1).max(0.0)), blend_time, apply_limits, Some(primary_hand), |world| {
        let from = world[primary_hand].transform_point3(offset);
        let along = world[primary_hand].transform_vector3(shaft).normalize_or(Vec3::Y);
        let mut t = (world[secondary_hand].w_axis.truncate() - from).dot(along).clamp(lo, hi);
        if t.abs() < 0.12 {
            t = if t < 0.0 { -0.12 } else { 0.12 };
        }
        (from + along * t, None)
    }))
}

// ============================================================================
// 3. Auto Foot-Lock
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AutoFootLockConfig {
    pub floor_y: f32,
    pub height_threshold: f32,
    pub speed_threshold: f32,
    pub min_duration: f64,
    pub blend_time: f64,
}

impl Default for AutoFootLockConfig {
    fn default() -> Self {
        Self::for_size(1.0)
    }
}

impl AutoFootLockConfig {
    /// Settings for a body `scale` times the size of a person (see [`crate::physics::char_scale`]).
    pub fn for_size(scale: f32) -> Self {
        Self {
            floor_y: 0.0,
            height_threshold: 0.06 * scale,
            speed_threshold: 0.22 * scale,
            min_duration: 0.08,
            blend_time: 0.05,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DetectedFootPlant {
    pub bone_index: usize,
    pub bone_name: String,
    pub start_time: f64,
    pub end_time: f64,
    pub enabled: bool,
}

/// How far the lowest skin of `foot` and its toes is below its joint in the rest pose.
pub(crate) fn sole_below(skeleton: &Skeleton, rest_world: &[Mat4], bone_skin: &[Vec<Vec3>], foot: usize) -> Option<f32> {
    let low = solid_subtree(skeleton, foot)
        .into_iter()
        .flat_map(|b| bone_skin.get(b).into_iter().flatten().map(move |&p| rest_world[b].transform_point3(p).y))
        .fold(f32::INFINITY, f32::min);
    low.is_finite().then(|| (rest_world[foot].w_axis.y - low).max(0.0))
}

/// Detects foot-plant intervals where a foot bone stays within `height_threshold` of the height it
/// has when standing on `floor_y` (the joint is the ankle, not the sole) and moves slower than `speed_threshold` for at least `min_duration`.
/// `bone_skin` (`Model::bone_local_skin`) tells how far the sole is below the joint.
pub fn detect_foot_plants(
    skeleton: &Skeleton,
    stack: &LayerStack,
    bone_skin: Option<&[Vec<Vec3>]>,
    cfg: &AutoFootLockConfig,
) -> Vec<DetectedFootPlant> {
    let feet: Vec<usize> = read_body(skeleton).feet().map(|l| l.end()).collect();
    if feet.is_empty() {
        return Vec::new();
    }

    let dur = stack.duration();
    let fps = stack.fps().max(1.0) as f64;
    let steps = ((dur * fps).round() as usize).max(1);
    let sample_count = steps + 1;

    let mut times: Vec<f64> = Vec::with_capacity(sample_count);
    let mut foot_positions: Vec<Vec<Vec3>> = vec![Vec::with_capacity(sample_count); feet.len()];

    for i in 0..=steps {
        let t = if i == steps {
            dur
        } else {
            (i as f64 / fps).min(dur)
        };
        times.push(t);
        let pose = stack.evaluate(skeleton, t);
        let world = skeleton.compute_world_matrices(&pose);
        for (fi, &bone_idx) in feet.iter().enumerate() {
            let p = world
                .get(bone_idx)
                .map(|m| m.transform_point3(Vec3::ZERO))
                .unwrap_or(Vec3::ZERO);
            foot_positions[fi].push(p);
        }
    }

    let rest_world = skeleton.compute_world_matrices(&skeleton.rest_pose());
    let lowest = rest_world.iter().map(|m| m.w_axis.y).fold(f32::INFINITY, f32::min);
    // A rest pose in the air puts the feet far above the lowest bone, so the skin is asked first.
    let above_sole = |foot: usize| {
        let skin = bone_skin.and_then(|s| sole_below(skeleton, &rest_world, s, foot));
        skin.unwrap_or(rest_world[foot].w_axis.y - lowest)
    };
    let max_speed = cfg.speed_threshold.max(0.0);
    let min_dur = cfg.min_duration.max(0.0);
    let mut detected = Vec::new();

    for (fi, &bone_idx) in feet.iter().enumerate() {
        let pts = &foot_positions[fi];
        let max_y = cfg.floor_y + above_sole(bone_idx) + cfg.height_threshold.max(0.0);
        let mut planted_flags = vec![false; sample_count];

        for i in 0..sample_count {
            let y_ok = pts[i].y <= max_y;
            let speed = if sample_count < 2 {
                0.0
            } else if i == 0 {
                let dt = (times[1] - times[0]).max(1e-6) as f32;
                (pts[1] - pts[0]).length() / dt
            } else if i + 1 == sample_count {
                let dt = (times[i] - times[i - 1]).max(1e-6) as f32;
                (pts[i] - pts[i - 1]).length() / dt
            } else {
                let dt = (times[i + 1] - times[i - 1]).max(1e-6) as f32;
                (pts[i + 1] - pts[i - 1]).length() / dt
            };
            planted_flags[i] = y_ok && speed <= max_speed;
        }

        let mut i = 0;
        while i < sample_count {
            if !planted_flags[i] {
                i += 1;
                continue;
            }
            let start_i = i;
            while i + 1 < sample_count && planted_flags[i + 1] {
                i += 1;
            }
            let end_i = i;
            let t_start = times[start_i];
            let t_end = times[end_i];
            if t_end - t_start >= min_dur {
                detected.push(DetectedFootPlant {
                    bone_index: bone_idx,
                    bone_name: skeleton.bones[bone_idx].name.clone(),
                    start_time: t_start,
                    end_time: t_end,
                    enabled: true,
                });
            }
            i += 1;
        }
    }

    detected.sort_by(|a, b| {
        a.start_time
            .total_cmp(&b.start_time)
            .then_with(|| a.bone_index.cmp(&b.bone_index))
    });
    detected
}

/// Holds every enabled foot still while it stands. The foot keeps the turn the clip gives it, so a heel that comes up
/// rolls over the ball instead of dragging it.
pub fn bake_detected_foot_plants(
    skeleton: &Skeleton,
    stack: &mut LayerStack,
    plants: &[DetectedFootPlant],
    blend_time: f64,
    apply_limits: bool,
) -> Result<PinResult, String> {
    let body = read_body(skeleton);
    let at = |world: &[Mat4], b: usize| world[b].w_axis.truncate();
    let mut total = PinResult::default();
    let mut goals = Vec::new();
    let paired = body.hub.is_some() && !body.four_legged && body.feet().count() == 2
        && body.feet().all(|l| l.joints.len() == 3);
    for plant in plants.iter().filter(|p| p.enabled) {
        let foot = plant.bone_index;
        let limb = body.limb_ending_at(foot).ok_or_else(|| "발이 아닌 본입니다.".to_string())?;
        let frames = (((plant.end_time - plant.start_time) * stack.fps() as f64).round() as usize).max(1);
        let worlds: Vec<Vec<Mat4>> = (0..=frames)
            .map(|i| plant.start_time + (plant.end_time - plant.start_time) * i as f64 / frames as f64)
            .map(|t| skeleton.compute_world_matrices(&stack.evaluate(skeleton, t)))
            .collect();
        // The foot stands on whichever moves less: the ankle, or the ball when the heel comes up.
        let path = |b: usize| worlds.windows(2).map(|w| at(&w[0], b).distance(at(&w[1], b))).sum::<f32>();
        let sole = limb.tip.filter(|&toe| path(toe) < path(foot)).unwrap_or(foot);
        let spot = at(&worlds[worlds.len() / 2], sole);
        // It eases in and out around the step, in the air. Only at the ends of the clip is there no room for that.
        let range = ((plant.start_time - blend_time).max(0.0), (plant.end_time + blend_time).min(stack.duration()));
        if paired && limb.stands {
            goals.push((plant, sole, spot));
            continue;
        }
        let done = bake_limb_goal(skeleton, stack, &limb.joints, range, blend_time, apply_limits, None, |world| {
            (spot + at(world, foot) - at(world, sole), Some(world[foot].to_scale_rotation_translation().1))
        });
        total.frames += done.frames;
        total.miss = total.miss.max(done.miss);
    }
    if !goals.is_empty() {
        return plant_pair(skeleton, stack, &body, &goals, blend_time.max(0.), apply_limits);
    }
    Ok(total)
}

// ============================================================================
// 4. Clip Crossfade Stitch
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CrossfadeConfig {
    pub crossfade_sec: f64,
    pub align_root_xz: bool,
    pub align_root_yaw: bool,
}

impl Default for CrossfadeConfig {
    fn default() -> Self {
        Self {
            crossfade_sec: 0.20,
            align_root_xz: true,
            align_root_yaw: true,
        }
    }
}

fn extract_yaw_y(q: Quat) -> f32 {
    let fwd = q.normalize() * Vec3::Z;
    let flat = Vec3::new(fwd.x, 0.0, fwd.z);
    if flat.length_squared() < 1e-6 {
        0.0
    } else {
        flat.x.atan2(flat.z)
    }
}

/// Cuts `base` at `at` before a crossfade stitch, so a clip dropped mid-timeline continues from
/// that time instead of after the end. Times within one frame (plus the crossfade) of either end
/// keep the whole clip, which appends at the end as before.
pub fn cut_clip_for_stitch(base: &mut Clip, at: Option<f64>, crossfade_sec: f64) {
    let Some(t) = at else {
        return;
    };
    let frame = 1.0 / base.fps.max(1.0) as f64;
    if t > crossfade_sec.max(0.0) + frame && t < base.duration - frame {
        crate::cleanup::trim_clip(base, 0.0, t);
    }
}

/// Stitches `clip_a` followed by `clip_b` with a smooth crossfade of `cfg.crossfade_sec`
/// and optional root XZ / yaw alignment so the transition has no position or facing snap.
pub fn stitch_clips_crossfade(
    skeleton: &Skeleton,
    clip_a: &Clip,
    clip_b: &Clip,
    cfg: &CrossfadeConfig,
) -> Clip {
    let fps_f32 = clip_a.fps.max(clip_b.fps).max(1.0);
    let fps = fps_f32 as f64;
    let dur_a = clip_a.duration.max(0.0);
    let dur_b = clip_b.duration.max(0.0);
    let cf = cfg.crossfade_sec.clamp(0.0, dur_a.min(dur_b));
    let t_cf_start = (dur_a - cf).max(0.0);
    let total_dur = (dur_a + dur_b - cf).max(0.1);

    let mut out = Clip::new_empty(
        format!("{}_{}", clip_a.name, clip_b.name),
        total_dur,
        fps_f32,
    );
    for name in clip_a.morph_tracks.keys().chain(clip_b.morph_tracks.keys()) {
        let keys = |c: &Clip| c.morph_tracks.get(name).cloned().unwrap_or_default();
        let (a, b) = (keys(clip_a), keys(clip_b));
        let mut face: Vec<(f64, f32)> = a.iter().copied().filter(|k| k.0 < t_cf_start - 1e-4).collect();
        face.push((t_cf_start, sample_morph_track(&a, t_cf_start)));
        face.push((t_cf_start + cf, sample_morph_track(&b, cf)));
        face.extend(b.iter().filter(|k| k.0 > cf + 1e-4 && k.0 <= dur_b).map(|k| (k.0 + t_cf_start, k.1)));
        out.morph_tracks.insert(name.clone(), face);
    }
    if skeleton.bones.is_empty() {
        return out;
    }

    let hips = find_pelvis_or_root_bone(skeleton);
    // What carries the body: the topmost bone above the hips that moves in either clip (a root with root motion).
    let moves = |b: usize| {
        [clip_a, clip_b].iter().flat_map(|c| &c.tracks).filter(|t| t.bone_index == b).any(|t| {
            t.translations.iter().any(|k| k.1.distance(t.translations[0].1) > 1e-3)
        })
    };
    let root_idx = std::iter::successors(hips, |&b| skeleton.bones[b].parent).filter(|&b| moves(b)).last().or(hips);
    let (pos_a_ref, pos_b_start, q_yaw_align) = if let Some(ri) = hips {
        let pose_a_ref = sample_pose(skeleton, clip_a, t_cf_start);
        let pose_b_start = sample_pose(skeleton, clip_b, 0.0);
        let world_a = skeleton.compute_world_matrices(&pose_a_ref);
        let world_b = skeleton.compute_world_matrices(&pose_b_start);
        let pa = world_a[ri].transform_point3(Vec3::ZERO);
        let pb = world_b[ri].transform_point3(Vec3::ZERO);
        let yaw_delta = if cfg.align_root_yaw {
            extract_yaw_y(mat4_rot_quat(world_a[ri])) - extract_yaw_y(mat4_rot_quat(world_b[ri]))
        } else {
            0.0
        };
        (pa, pb, Quat::from_rotation_y(yaw_delta))
    } else {
        (Vec3::ZERO, Vec3::ZERO, Quat::IDENTITY)
    };

    let sample_b_aligned = |t_b: f64| -> Vec<Transform> {
        let mut pose_b = sample_pose(skeleton, clip_b, t_b);
        if (!cfg.align_root_xz && !cfg.align_root_yaw) || root_idx.is_none() {
            return pose_b;
        }
        let ri = root_idx.unwrap();
        let world_b = skeleton.compute_world_matrices(&pose_b);
        let parent_w = skeleton.bones[ri]
            .parent
            .filter(|&p| p < world_b.len())
            .map(|p| world_b[p])
            .unwrap_or(Mat4::IDENTITY);
        let parent_rot_w = mat4_rot_quat(parent_w);

        let cur_pos_w = world_b[ri].transform_point3(Vec3::ZERO);
        let cur_rot_w = mat4_rot_quat(world_b[ri]);

        let rel = cur_pos_w - pos_b_start;
        let rot_rel = q_yaw_align * rel;
        let base_xz = if cfg.align_root_xz {
            pos_a_ref
        } else {
            pos_b_start
        };
        let new_pos_w = Vec3::new(base_xz.x + rot_rel.x, cur_pos_w.y, base_xz.z + rot_rel.z);
        let new_rot_w = (q_yaw_align * cur_rot_w).normalize();

        let inv_parent = if parent_w.determinant().abs() > 1e-8 {
            parent_w.inverse()
        } else {
            Mat4::IDENTITY
        };
        let new_local_t = inv_parent.transform_point3(new_pos_w);
        if new_local_t.is_finite() {
            pose_b[ri].translation = new_local_t;
        }
        pose_b[ri].rotation = (parent_rot_w.inverse() * new_rot_w).normalize();
        pose_b
    };

    let mut animated_bones: BTreeSet<usize> = BTreeSet::new();
    for tr in &clip_a.tracks {
        if tr.bone_index < skeleton.bones.len() {
            animated_bones.insert(tr.bone_index);
        }
    }
    for tr in &clip_b.tracks {
        if tr.bone_index < skeleton.bones.len() {
            animated_bones.insert(tr.bone_index);
        }
    }
    if let Some(ri) = root_idx {
        if cfg.align_root_xz || cfg.align_root_yaw {
            animated_bones.insert(ri);
        }
    }

    let steps = ((total_dur * fps).round() as usize).max(1);
    for i in 0..=steps {
        let t = if i == steps {
            total_dur
        } else {
            (i as f64 / fps).min(total_dur)
        };

        let pose = if t <= t_cf_start {
            sample_pose(skeleton, clip_a, t)
        } else if cf <= 1e-6 || t >= dur_a {
            sample_b_aligned((t - t_cf_start).clamp(0.0, dur_b))
        } else {
            let u = ((t - t_cf_start) / cf).clamp(0.0, 1.0) as f32;
            let alpha = smoothstep(u);
            let pa = sample_pose(skeleton, clip_a, t);
            let pb = sample_b_aligned((t - t_cf_start).clamp(0.0, dur_b));
            pa.iter()
                .zip(pb.iter())
                .map(|(&a, &b)| blend_transform(a, b, alpha))
                .collect()
        };

        for &bi in &animated_bones {
            if let Some(&tf) = pose.get(bi) {
                out.set_bone_key(bi, t, tf, 1e-6);
            }
        }
    }

    enforce_quaternion_continuity(&mut out);
    out
}

// ============================================================================
// Shared Helpers
// ============================================================================

fn smoothstep(x: f32) -> f32 {
    let t = x.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn blend_transform(a: Transform, b: Transform, w: f32) -> Transform {
    Transform::new(
        a.translation.lerp(b.translation, w),
        slerp_shortest(a.rotation, b.rotation, w),
        a.scale.lerp(b.scale, w),
    )
}

fn enforce_quaternion_continuity(clip: &mut Clip) {
    for track in &mut clip.tracks {
        for i in 1..track.rotations.len() {
            let prev = track.rotations[i - 1].1.normalize();
            let mut cur = track.rotations[i].1.normalize();
            if prev.dot(cur) < 0.0 {
                cur = -cur;
            }
            track.rotations[i].1 = cur;
        }
    }
}

// ============================================================================
// Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::FRAC_PI_4;

    #[test]
    fn a_blade_in_the_skin_is_told_from_a_club_at_any_angle() {
        let spin = |deg: f32| Quat::from_axis_angle(Vec3::Z, deg.to_radians());
        // A straight bar of one cross-section, 0.4 long from z 0.1, turned about its length.
        let bar = |shape: &[[f32; 2]], deg: f32| {
            let n = shape.len();
            let points: Vec<Vec3> = [0.1, 0.5].iter().flat_map(|&z| shape.iter().map(move |p| spin(deg) * Vec3::new(p[0], p[1], z))).collect();
            let faces: Vec<_> = (0..n).flat_map(|i| { let j = (i + 1) % n; [[i, j, n + i], [j, n + j, n + i]] }).collect();
            skinned_edge(Vec3::Z * 0.5, Vec3::ZERO, &points, &faces)
        };
        let round: Vec<[f32; 2]> = (0..16).map(|k| { let (y, x) = (k as f32 * std::f32::consts::TAU / 16.).sin_cos(); [x * 0.015, y * 0.015] }).collect();
        for deg in [0., 37., 145., 290.] {
            let knife = bar(&[[0.03, 0.], [-0.03, 0.01], [-0.03, -0.01]], deg).unwrap();
            assert!(!knife.1 && knife.0.angle_between(spin(deg) * Vec3::X) < 5f32.to_radians(), "{deg}: {knife:?}");
            let dagger = bar(&[[0.03, 0.], [0., 0.008], [-0.03, 0.], [0., -0.008]], deg).unwrap();
            assert!(dagger.1 && dagger.0.dot(spin(deg) * Vec3::X).abs() > 0.995, "{deg}: {dagger:?}");
            assert!(bar(&round, deg).is_none(), "round pole at {deg}");
            assert!(bar(&[[0.02, 0.015], [-0.02, 0.015], [-0.02, -0.015], [0.02, -0.015]], deg).is_none(), "square bar at {deg}");
        }
    }
    #[test]
    fn stitch_cut_only_inside_the_clip() {
        let mut a = Clip::new_empty("a", 2.0, 30.0);
        a.set_bone_key(0, 2.0, Transform::IDENTITY, 1e-4);
        let mut c = a.clone();
        cut_clip_for_stitch(&mut c, Some(1.0), 0.2);
        assert!((c.duration - 1.0).abs() < 1e-6, "dropped at 1 s: continue from there");
        for at in [None, Some(0.0), Some(0.1), Some(2.0)] {
            let mut c = a.clone();
            cut_clip_for_stitch(&mut c, at, 0.2);
            assert!((c.duration - 2.0).abs() < 1e-6, "{at:?} keeps the whole clip");
        }
    }

    fn make_bone(name: &str, parent: Option<usize>, rest_local: Transform) -> Bone {
        Bone {
            name: name.to_string(),
            parent,
            rest_local,
            inverse_bind: Mat4::IDENTITY,
        }
    }

    /// Mixamo-like T-pose source skeleton (arms horizontal along +X / -X).
    fn make_tpose_mixamo_skeleton() -> Skeleton {
        Skeleton {
            fbx_frames: false,
            bones: vec![
                make_bone(
                    "mixamorig:Hips",
                    None,
                    Transform::new(Vec3::new(0.0, 1.0, 0.0), Quat::IDENTITY, Vec3::ONE),
                ),
                make_bone(
                    "mixamorig:Spine",
                    Some(0),
                    Transform::new(Vec3::new(0.0, 0.2, 0.0), Quat::IDENTITY, Vec3::ONE),
                ),
                make_bone(
                    "mixamorig:LeftArm",
                    Some(1),
                    Transform::new(Vec3::new(0.2, 0.3, 0.0), Quat::IDENTITY, Vec3::ONE),
                ),
                make_bone(
                    "mixamorig:LeftForeArm",
                    Some(2),
                    Transform::new(Vec3::new(0.3, 0.0, 0.0), Quat::IDENTITY, Vec3::ONE),
                ),
                make_bone(
                    "mixamorig:LeftHand",
                    Some(3),
                    Transform::new(Vec3::new(0.25, 0.0, 0.0), Quat::IDENTITY, Vec3::ONE),
                ),
                make_bone(
                    "mixamorig:RightArm",
                    Some(1),
                    Transform::new(Vec3::new(-0.2, 0.3, 0.0), Quat::IDENTITY, Vec3::ONE),
                ),
                make_bone(
                    "mixamorig:RightForeArm",
                    Some(5),
                    Transform::new(Vec3::new(-0.3, 0.0, 0.0), Quat::IDENTITY, Vec3::ONE),
                ),
                make_bone(
                    "mixamorig:RightHand",
                    Some(6),
                    Transform::new(Vec3::new(-0.25, 0.0, 0.0), Quat::IDENTITY, Vec3::ONE),
                ),
            ],
        }
    }

    /// UE-like A-pose target skeleton (arms angled 45 deg down, taller pelvis at y = 1.2).
    fn make_apose_ue_skeleton() -> Skeleton {
        Skeleton {
            fbx_frames: false,
            bones: vec![
                make_bone(
                    "pelvis",
                    None,
                    Transform::new(Vec3::new(0.0, 1.2, 0.0), Quat::IDENTITY, Vec3::ONE),
                ),
                make_bone(
                    "spine_01",
                    Some(0),
                    Transform::new(Vec3::new(0.0, 0.25, 0.0), Quat::IDENTITY, Vec3::ONE),
                ),
                make_bone(
                    "upperarm_l",
                    Some(1),
                    Transform::new(
                        Vec3::new(0.22, 0.35, 0.0),
                        Quat::from_rotation_z(-FRAC_PI_4),
                        Vec3::ONE,
                    ),
                ),
                make_bone(
                    "lowerarm_l",
                    Some(2),
                    Transform::new(Vec3::new(0.35, 0.0, 0.0), Quat::IDENTITY, Vec3::ONE),
                ),
                make_bone(
                    "hand_l",
                    Some(3),
                    Transform::new(Vec3::new(0.28, 0.0, 0.0), Quat::IDENTITY, Vec3::ONE),
                ),
                make_bone(
                    "upperarm_r",
                    Some(1),
                    Transform::new(
                        Vec3::new(-0.22, 0.35, 0.0),
                        Quat::from_rotation_z(FRAC_PI_4),
                        Vec3::ONE,
                    ),
                ),
                make_bone(
                    "lowerarm_r",
                    Some(5),
                    Transform::new(Vec3::new(-0.35, 0.0, 0.0), Quat::IDENTITY, Vec3::ONE),
                ),
                make_bone(
                    "hand_r",
                    Some(6),
                    Transform::new(Vec3::new(-0.28, 0.0, 0.0), Quat::IDENTITY, Vec3::ONE),
                ),
            ],
        }
    }

    #[test]
    fn retarget_tpose_to_apose_matches_arm_directions_and_transfers_world_delta() {
        let src = make_tpose_mixamo_skeleton();
        let dst = make_apose_ue_skeleton();

        let mapping = auto_map_skeletons(&src, &dst);
        assert_eq!(mapping.len(), 8);
        assert!(mapping
            .iter()
            .any(|m| m.src_bone == 2 && m.dst_bone == 2 && m.role_label == "UpperArm_L"));

        let mut clip = Clip::new_empty("wave", 1.0, 30.0);
        // Frame 0: source rest T-pose
        clip.set_bone_key(0, 0.0, src.bones[0].rest_local, 1e-5);
        clip.set_bone_key(2, 0.0, src.bones[2].rest_local, 1e-5);
        // Frame 1: source lifts pelvis by +0.5m and rotates left arm by +60 deg around world X
        let mut hip_end = src.bones[0].rest_local;
        hip_end.translation.y += 0.5;
        let mut arm_end = src.bones[2].rest_local;
        let delta_x = Quat::from_rotation_x(60.0_f32.to_radians());
        arm_end.rotation = (delta_x * arm_end.rotation).normalize();
        clip.set_bone_key(0, 1.0, hip_end, 1e-5);
        clip.set_bone_key(2, 1.0, arm_end, 1e-5);

        let cfg = RetargetConfig::default();
        let retargeted = retarget_clip(&src, &clip, &dst, &mapping, &cfg);

        // At t = 0 the source stands in its T-pose, so the target's arms must point the same way.
        let pose0 = sample_pose(&dst, &retargeted, 0.0);
        let arm = |skel: &Skeleton, pose: &[Transform], a: usize, b: usize| {
            let w = skel.compute_world_matrices(pose);
            (w[b].w_axis - w[a].w_axis).truncate().normalize()
        };
        let src_dir = arm(&src, &src.rest_pose(), 2, 3);
        assert!(arm(&dst, &dst.rest_pose(), 2, 3).dot(src_dir) < 0.95, "the rests must differ");
        assert!(arm(&dst, &pose0, 2, 3).dot(src_dir) > 0.9999);

        // At t = 1, target left arm world rotation equals delta_x * aligned dst_rest_world_rot
        let pose1 = sample_pose(&dst, &retargeted, 1.0);
        let dst_rest_w = dst.compute_world_matrices(&pose0);
        let dst_pose1_w = dst.compute_world_matrices(&pose1);
        let expected_w_rot = (delta_x * mat4_rot_quat(dst_rest_w[2])).normalize();
        let actual_w_rot = mat4_rot_quat(dst_pose1_w[2]);
        assert!(
            actual_w_rot.dot(expected_w_rot).abs() > 0.999,
            "expected {expected_w_rot:?}, got {actual_w_rot:?}"
        );

        // Target pelvis translation scaled by height ratio (1.2 / 1.0 = 1.2 -> +0.6m)
        assert!((pose1[0].translation.y - (1.2 + 0.6)).abs() < 1e-3);
        // Non-root bone length preserved
        assert!((pose1[3].translation - dst.bones[3].rest_local.translation).length() < 1e-5);
    }

    #[test]
    fn a_short_axe_head_outweighs_three_symmetric_handle_sections() {
        for sign in [-1.0, 1.0] {
            let mut prop = create_builtin_weapon_prop(BuiltinPropKind::Sword, 0);
            let mut handle = RigidMeshBuilder::new();
            handle.add_tapered_box(0.0, 1.0, 0.025, 0.01, 0.025, 0.01);
            let mut head = RigidMeshBuilder::new();
            head.add_tapered_box(0.78, 0.95, 0.12, 0.01, 0.12, 0.01);
            let head = head.moved(Quat::IDENTITY, sign * 0.1 * Vec3::X);
            prop.model.primitives = vec![handle.into_primitive("handle", 0), head.into_primitive("axe", 1)];
            assert_eq!(blade_edge_spec(&prop), Some((sign * Vec3::X, false)));
        }
    }

    #[test]
    fn a_square_iron_bar_has_no_edge_and_a_flat_or_wedged_blade_keeps_its_own() {
        // A box `width` by `thin` metres, 2 m long. `wedge` thins one side to nothing.
        let made = |parts: &[(f32, f32, f32, f32)], wedge: bool| {
            let mut prop = create_builtin_weapon_prop(BuiltinPropKind::Sword, 0);
            let mut b = RigidMeshBuilder::new();
            for &(from, to, width, thin) in parts { b.add_tapered_box(from, to, width / 2., thin / 2., width / 2., thin / 2.); }
            let mut mesh = b.into_primitive("bar", 0);
            if wedge { for v in mesh.vertices.iter_mut().filter(|v| v.position[0] > 0.) { v.position[2] *= 0.1; } }
            prop.model.primitives = vec![mesh];
            prop
        };
        // The bar of the gate warden: 5 cm square, with a lock of 33 by 12 cm on its end.
        let bar = made(&[(-0.3, 1.45, 0.05, 0.05), (1.45, 1.7, 0.332, 0.123)], false);
        assert_eq!(blade_edge_spec(&bar), None);
        assert_eq!(support_reach(&bar), 0.9);
        assert_eq!(blade_edge_spec(&made(&[(-0.3, 1.7, 0.3, 0.12)], false)), None, "a beam");
        // Just as square, but thin: the plate of a sword.
        for (width, thin) in [(0.06, 0.02), (0.08, 0.03), (0.3, 0.02)] {
            assert!(blade_edge_spec(&made(&[(-0.3, 1.7, width, thin)], false)).is_some(), "{width} {thin}");
        }
        // As thick as the bar, but it runs out into an edge like an axe.
        assert_eq!(blade_edge_spec(&made(&[(-0.3, 1.7, 0.33, 0.12)], true)), Some((Vec3::X, false)));
        // A sabre: hardly wider than its back is thick, thinning to one side all along. A round or square stick is none.
        let sabre = made(&[(-0.1, 0.74, 0.036, 0.025)], true);
        assert_eq!(blade_edge_spec(&sabre), Some((Vec3::X, false)));
        assert_eq!(support_reach(&sabre), 0.45);
        assert_eq!(blade_edge_spec(&made(&[(-0.1, 0.74, 0.036, 0.025)], false)), None);
    }

    #[test]
    fn the_second_hand_may_go_up_to_where_the_blade_begins() {
        let reach = |kind| support_reach(&create_builtin_weapon_prop(kind, 0));
        assert_eq!(reach(BuiltinPropKind::Sword), 0.45);
        assert_eq!(reach(BuiltinPropKind::GreatSword), 0.45);
        assert_eq!(reach(BuiltinPropKind::Staff), 0.9);
        // A spear: 2 m of round shaft before a flat head.
        let mut spear = create_builtin_weapon_prop(BuiltinPropKind::Sword, 0);
        let mut b = RigidMeshBuilder::new();
        b.add_tapered_box(-0.6, 1.4, 0.015, 0.015, 0.015, 0.015);
        b.add_tapered_box(1.4, 1.9, 0.05, 0.006, 0.02, 0.004);
        spear.model.primitives = vec![b.into_primitive("spear", 0)];
        assert!((0.78..0.84).contains(&support_reach(&spear)), "{}", support_reach(&spear));
        // An edge named by hand on a shape that shows none keeps the old limit.
        let mut named = create_builtin_weapon_prop(BuiltinPropKind::Staff, 0);
        named.blade_edge_local = Some(Vec3::X);
        assert_eq!(support_reach(&named), 0.45);
    }

    #[test]
    fn the_blade_is_on_the_long_side_of_the_grip_whatever_the_ends_are_called() {
        for (kind, from, to) in [(BuiltinPropKind::Sword, 0.2, 0.3), (BuiltinPropKind::GreatSword, 0.2, 0.3)] {
            let mut prop = create_builtin_weapon_prop(kind, 0);
            for tip_end in [None, Some(Vec3::Y), Some(-Vec3::Y), Some(Vec3::X)] {
                prop.tip_end = tip_end;
                let (way, begins) = blade_span(&prop.model).unwrap();
                assert!(way == Vec3::Y && (from..=to).contains(&begins), "{way} {begins}");
            }
            // The same weapon modelled the other way up.
            for v in prop.model.primitives.iter_mut().flat_map(|p| &mut p.vertices) { v.position[1] *= -1.0; }
            assert_eq!(blade_span(&prop.model).unwrap().0, -Vec3::Y);
        }
        let shape = |parts: &[(f32, f32, f32, f32)]| {
            let mut prop = create_builtin_weapon_prop(BuiltinPropKind::Sword, 0);
            let mut b = RigidMeshBuilder::new();
            for &(from, to, width, thin) in parts { b.add_tapered_box(from, to, width, thin, width, thin); }
            prop.model.primitives = vec![b.into_primitive("shape", 0)];
            blade_span(&prop.model)
        };
        // A spear with a flat cap on its butt: the head counts, the cap does not.
        let (way, begins) = shape(&[(-1.0, -0.9, 0.05, 0.006), (-0.9, 1.2, 0.015, 0.015), (1.2, 1.6, 0.05, 0.006)]).unwrap();
        assert!(way == Vec3::Y && (0.8..0.9).contains(&begins), "{begins}");
        assert_eq!(shape(&[(-0.9, 1.6, 0.015, 0.015)]), None, "a pole");
        assert_eq!(shape(&[(-1.0, 1.0, 0.05, 0.006)]), None, "held in its middle");
    }

    #[test]
    fn asymmetric_blade_uses_the_projecting_side_and_keeps_its_sign() {
        let mut prop = create_builtin_weapon_prop(BuiltinPropKind::Sword, 0);
        assert_eq!(blade_edge_spec(&prop), Some((Vec3::X, true)));
        for v in &mut prop.model.primitives[2].vertices {
            if v.position[0] < 0.0 {
                v.position[0] *= 3.0;
            }
        }
        let (edge, double_edged) = blade_edge_spec(&prop).unwrap();
        assert_eq!((edge, double_edged), (-Vec3::X, false));
        let w = crate::compose::Weapon { bone: 0, tip: Vec3::Y, butt: Vec3::ZERO, edge: Some(edge), double_edged };
        assert!(w.edge_off(Quat::IDENTITY, -Vec3::X).unwrap() < 0.1);
        assert!(w.edge_off(Quat::IDENTITY, Vec3::X).unwrap() > 179.9);
        assert_eq!(w.edge_hit(Quat::IDENTITY, Vec3::X, "auto").unwrap().1, "back_spine");
        let (off, used) = w.edge_hit(Quat::IDENTITY, Vec3::X, "inner").unwrap();
        assert!(off > 179.9 && used == "back_spine");
        assert!(w.edge_off_signed(Quat::IDENTITY, -Vec3::X, "inner").unwrap() < 0.1);
        assert_eq!(w.edge_hit(Quat::IDENTITY, Vec3::Z, "auto").unwrap().1, "flat");
        assert!(w.edge_off(Quat::IDENTITY, Vec3::Y).is_none());
        prop.blade_edge_local = Some(Vec3::X);
        prop.double_edged = Some(true);
        assert_eq!(blade_edge_spec(&prop), Some((Vec3::X, true)));
    }

    #[test]
    fn a_sword_has_an_edge_and_sits_across_the_fist() {
        let edge = |kind| blade_edge(&create_builtin_weapon_prop(kind, 0));
        assert_eq!(edge(BuiltinPropKind::Sword), Some(Vec3::X));
        assert_eq!(edge(BuiltinPropKind::GreatSword), Some(Vec3::X));
        assert_eq!(edge(BuiltinPropKind::Staff), None);

        // Right hand palm down, fingers along -X (the arm hangs out to the side), thumb forward.
        let mut skel = make_apose_ue_skeleton();
        for (name, z) in [("index_01_r", 0.03), ("pinky_01_r", -0.03)] {
            skel.bones.push(make_bone(name, Some(7), Transform::new(Vec3::new(-0.09, 0.0, z), Quat::IDENTITY, Vec3::ONE)));
        }
        let mut w = crate::compose::Weapon { bone: 7, tip: Vec3::Y, butt: Vec3::ZERO, edge: Some(-Vec3::X), double_edged: true };
        assert_eq!(w.grip_edge_side(&skel), Some("outer"));
        w.edge = Some(Vec3::X);
        assert_eq!(w.grip_edge_side(&skel), Some("inner"));
        let grip = fist_grip(&skel, 7, BuiltinPropKind::Sword).unwrap();
        assert!((grip.rotation * Vec3::Y).distance(Vec3::Z) < 1e-4, "the blade leaves the fist on the thumb's side");
        assert!((grip.rotation * Vec3::X).distance(Vec3::NEG_X) < 1e-4, "the edge points along the knuckles");
        assert!(grip.translation.y < -0.01, "the handle lies on the palm's side: {}", grip.translation);
        assert!(fist_grip(&skel, 4, BuiltinPropKind::Sword).is_none(), "a hand without fingers tells nothing");
    }

    /// The hands that hang at the hips in a T-pose rig's idle must hang at the same side of an
    /// A-pose rig, not cross in front of the belly.
    #[test]
    fn retarget_keeps_hanging_hands_on_their_own_side() {
        let src = make_tpose_mixamo_skeleton();
        let dst = make_apose_ue_skeleton();
        let mapping = auto_map_skeletons(&src, &dst);
        let mut clip = Clip::new_empty("idle", 1.0, 30.0);
        for (bone, sign) in [(2, -1.0_f32), (5, 1.0)] {
            let mut tf = src.bones[bone].rest_local;
            tf.rotation = Quat::from_rotation_z(sign * 80.0_f32.to_radians()) * tf.rotation;
            clip.set_bone_key(bone, 0.0, tf, 1e-5);
        }
        let out = retarget_clip(&src, &clip, &dst, &mapping, &RetargetConfig::default());
        let x = |skel: &Skeleton, pose: &[Transform], b: usize| skel.compute_world_matrices(pose)[b].w_axis.x;
        let (sp, dp) = (sample_pose(&src, &clip, 0.0), sample_pose(&dst, &out, 0.0));
        for (shoulder, hand) in [(2, 4), (5, 7)] {
            let (s, d) = (x(&src, &sp, hand) - x(&src, &sp, shoulder), x(&dst, &dp, hand) - x(&dst, &dp, shoulder));
            assert!(s.signum() == d.signum(), "hand {hand}: source {s}, target {d}");
        }
    }

    /// A source that stands on high heels must not leave a flat-footed character on tiptoe.
    #[test]
    fn retarget_puts_a_heeled_source_down_flat_when_asked() {
        let rig = |names: [&str; 4]| Skeleton {
            fbx_frames: false,
            bones: vec![
                make_bone(names[0], None, Transform::new(Vec3::new(0.0, 1.0, 0.0), Quat::IDENTITY, Vec3::ONE)),
                make_bone(names[1], Some(0), Transform::IDENTITY),
                make_bone(names[2], Some(1), Transform::new(Vec3::new(0.0, -0.9, 0.0), Quat::IDENTITY, Vec3::ONE)),
                make_bone(names[3], Some(2), Transform::new(Vec3::new(0.0, -0.07, 0.14), Quat::IDENTITY, Vec3::ONE)),
            ],
        };
        let src = rig(["mixamorig:Hips", "mixamorig:LeftUpLeg", "mixamorig:LeftFoot", "mixamorig:LeftToeBase"]);
        let dst = rig(["pelvis", "thigh_l", "foot_l", "ball_l"]);
        let mapping = auto_map_skeletons(&src, &dst);
        assert_eq!(mapping.len(), 4);
        // The heel comes up 25 degrees and the hips rise so that the ball stays where it was.
        let mut clip = Clip::new_empty("idle", 1.0, 30.0);
        let up = Quat::from_rotation_x(25.0_f32.to_radians());
        let ball = Vec3::new(0.0, -0.07, 0.14);
        clip.set_bone_key(2, 0.0, Transform::new(Vec3::new(0.0, -0.9, 0.0), up, Vec3::ONE), 1e-6);
        clip.set_bone_key(0, 0.0, Transform::new(Vec3::new(0.0, 1.0 + (ball - up * ball).y, 0.0), Quat::IDENTITY, Vec3::ONE), 1e-6);
        assert!((standing_heel_lift(&src, &clip) - 25.0).abs() < 0.1, "{}", standing_heel_lift(&src, &clip));

        let heights = |flat_feet: bool| {
            let out = retarget_clip(&src, &clip, &dst, &mapping, &RetargetConfig { flat_feet, ..Default::default() });
            let w = dst.compute_world_matrices(&sample_pose(&dst, &out, 0.0));
            (w[2].w_axis.y, w[3].w_axis.y)
        };
        let (ankle, toe) = heights(false);
        assert!(ankle > 0.14 && (toe - 0.03).abs() < 1e-3, "as the source stands: {ankle} {toe}");
        let (ankle, toe) = heights(true);
        assert!((ankle - 0.1).abs() < 1e-3 && (toe - 0.03).abs() < 1e-3, "flat: {ankle} {toe}");
    }

    #[test]
    fn fingers_curl_to_the_palm_side() {
        // Right hand palm down, fingers along -X, thumb forward.
        let mut skel = make_apose_ue_skeleton();
        let mut last = Vec::new();
        for (finger, z) in [("index", 0.03), ("pinky", -0.03)] {
            let mut parent = 7;
            for (n, x) in [(1, -0.09), (2, -0.04), (3, -0.03)] {
                skel.bones.push(make_bone(&format!("{finger}_0{n}_r"), Some(parent), Transform::new(Vec3::new(x, 0.0, if n == 1 { z } else { 0.0 }), Quat::IDENTITY, Vec3::ONE)));
                parent = skel.bones.len() - 1;
            }
            last.push(parent);
        }
        let mut pose = skel.rest_pose();
        let flat = skel.compute_world_matrices(&pose);
        let curl = finger_curl(&skel, 7, 1.0);
        assert_eq!(curl.len(), 6);
        for (b, r) in curl {
            pose[b].rotation = r;
        }
        let fist = skel.compute_world_matrices(&pose);
        for tip in last {
            // In the hand's own frame, whose -Y is the palm.
            let at = |w: &[Mat4]| w[7].inverse().transform_point3(w[tip].w_axis.truncate());
            let (a, b) = (at(&flat), at(&fist));
            assert!(a.y.abs() < 1e-4 && b.y < -0.04, "{} must go to the palm's side: {a} -> {b}", skel.bones[tip].name);
        }
        assert!(finger_curl(&skel, 4, 1.0).is_empty(), "a hand without fingers has none to close");
    }

    #[test]
    fn prop_creation_and_two_hand_grip_lock_keep_relative_offset() {
        let skel = make_apose_ue_skeleton();
        let (hand_r, hand_l) = find_hand_pair(&skel).expect("hand pair");
        assert_eq!((hand_r, hand_l), (7, 4));

        let prop = create_builtin_weapon_prop(BuiltinPropKind::GreatSword, hand_r);
        assert_eq!(prop.model.skeleton.bones.len(), 1);
        assert!(prop.model.total_triangles() > 10);
        for prim in &prop.model.primitives {
            for v in &prim.vertices {
                assert_eq!(v.joints, [0, 0, 0, 0]);
                assert_eq!(v.weights, [1.0, 0.0, 0.0, 0.0]);
            }
        }

        // Animate right arm swinging across chest while left arm stays still in base clip
        let mut base = Clip::new_empty("swing", 1.0, 20.0);
        let mut arm_r_start = skel.bones[5].rest_local;
        arm_r_start.rotation = Quat::from_rotation_y(1.3);
        let mut arm_r_end = skel.bones[5].rest_local;
        arm_r_end.rotation = Quat::from_rotation_y(1.7);
        base.set_bone_key(5, 0.0, arm_r_start, 1e-5);
        base.set_bone_key(5, 1.0, arm_r_end, 1e-5);

        let mut stack = LayerStack::from_base(base);
        // Reachable grip point in front of chest (in primary hand's local frame)
        let grip_offset = Vec3::new(0.25, 0.0, 0.25);
        let keyed = bake_two_hand_grip_lock(
            &skel,
            &mut stack,
            hand_r,
            hand_l,
            Some(grip_offset),
            0.0,
            1.0,
            0.0,
            false,
        )
        .expect("two-hand grip lock");
        assert!(keyed.frames >= 20);

        // Verify secondary hand tracks the grip point on primary hand at mid-swing
        let pose_mid = stack.evaluate(&skel, 0.5);
        let world_mid = skel.compute_world_matrices(&pose_mid);
        let expected_target = world_mid[hand_r].transform_point3(grip_offset);
        let actual_l_hand = world_mid[hand_l].transform_point3(Vec3::ZERO);
        let err = (actual_l_hand - expected_target).length();
        assert!(err < 0.02, "grip lock error too large: {err}");

        let prop_mat = compute_prop_world_matrix(&world_mid, &prop);
        assert!(prop_mat.is_finite());
    }

    #[test]
    fn the_weapon_is_the_shown_prop_in_the_right_hand() {
        let skel = make_apose_ue_skeleton();
        let (right, left) = find_hand_pair(&skel).unwrap();
        let pick = |props: &[(usize, bool)]| pick_weapon(&skel, props.iter().copied());
        assert_eq!(pick(&[]), None);
        assert_eq!(pick(&[(left, true)]), Some(0), "a lone prop is the weapon wherever it hangs");
        assert_eq!(pick(&[(left, true), (right, true)]), Some(1), "shield first, sword second");
        assert_eq!(pick(&[(right, false), (right, true)]), Some(1), "the sword put away does not count");
        assert_eq!(pick(&[(usize::MAX, true), (right, true)]), Some(1));
    }

    #[test]
    fn a_builtin_gun_points_its_muzzle_forward_and_a_shield_stands_in_front() {
        let (muzzle, stock) = prop_ends(&create_builtin_weapon_prop(BuiltinPropKind::Gun, 0));
        assert!(muzzle.z > 0.5 && stock.z < -0.2, "{muzzle} {stock}");
        let shield = create_builtin_weapon_prop(BuiltinPropKind::Shield, 0).model;
        assert!(shield.bounds_max.y - shield.bounds_min.y > 0.9 && shield.bounds_max.z > 0.08);
    }

    #[test]
    fn auto_foot_lock_detects_plant_and_removes_foot_slide() {
        let skel = Skeleton {
            fbx_frames: false,
            bones: vec![
                make_bone(
                    "pelvis",
                    None,
                    Transform::new(Vec3::new(0.0, 0.75, 0.0), Quat::IDENTITY, Vec3::ONE),
                ),
                make_bone(
                    "thigh_l",
                    Some(0),
                    Transform::new(Vec3::new(0.1, 0.0, 0.0), Quat::IDENTITY, Vec3::ONE),
                ),
                make_bone(
                    "calf_l",
                    Some(1),
                    Transform::new(Vec3::new(0.0, -0.375, 0.12), Quat::IDENTITY, Vec3::ONE),
                ),
                make_bone(
                    "foot_l",
                    Some(2),
                    Transform::new(Vec3::new(0.0, -0.375, -0.12), Quat::IDENTITY, Vec3::ONE),
                ),
            ],
        };

        // Pelvis drifts slightly along +Z while foot is near y = 0.0 (slow foot slide)
        let mut base = Clip::new_empty("walk", 1.0, 30.0);
        let p0 = skel.bones[0].rest_local;
        let mut p1 = p0;
        p1.translation.z += 0.12;
        base.set_bone_key(0, 0.0, p0, 1e-5);
        base.set_bone_key(0, 1.0, p1, 1e-5);

        let mut stack = LayerStack::from_base(base);
        let cfg = AutoFootLockConfig::default();
        let plants = detect_foot_plants(&skel, &stack, None, &cfg);
        assert!(
            !plants.is_empty(),
            "expected at least one detected foot plant"
        );
        assert_eq!(plants[0].bone_index, 3);

        let baked = bake_detected_foot_plants(&skel, &mut stack, &plants, 0.0, false)
            .expect("bake foot plants");
        assert!(baked.frames > 0 && baked.warning().is_none());

        let foot_at = |t: f64| skel.compute_world_matrices(&stack.evaluate(&skel, t))[3].transform_point3(Vec3::ZERO);
        let (from, to) = (plants[0].start_time, plants[0].end_time);
        let drift = foot_at(0.5 * (from + to)).distance(foot_at(from)).max(foot_at(to).distance(foot_at(from)));
        assert!(drift < 0.01, "foot still slid by {drift}m after lock");
    }

    /// When the heel comes up, the ball stays where it is and the ankle goes over it. Holding the ankle instead
    /// would drag the sole along.
    #[test]
    fn foot_lock_holds_the_ball_of_a_rolling_foot() {
        let at = |x, y, z| Transform::new(Vec3::new(x, y, z), Quat::IDENTITY, Vec3::ONE);
        let skel = Skeleton {
            fbx_frames: false,
            bones: vec![
                make_bone("pelvis", None, at(0.0, 0.9, 0.0)),
                make_bone("thigh_l", Some(0), at(0.1, -0.05, 0.02)),
                make_bone("calf_l", Some(1), at(0.0, -0.4, 0.03)),
                make_bone("foot_l", Some(2), at(0.0, -0.38, -0.05)),
                make_bone("ball_l", Some(3), at(0.0, -0.07, 0.14)),
            ],
        };
        // The foot turns 25 degrees about its ball while the whole leg creeps forward by 3 cm.
        let mut clip = Clip::new_empty("step", 0.5, 30.0);
        for i in 0..=15 {
            let k = i as f32 / 15.0;
            let mut pose = skel.rest_pose();
            let rest = skel.compute_world_matrices(&pose);
            let (ankle, ball) = (rest[3].w_axis.truncate(), rest[4].w_axis.truncate() + Vec3::Z * 0.03 * k);
            let turn = Quat::from_rotation_x(25.0_f32.to_radians() * k);
            let goal = ball + turn * (ankle - rest[4].w_axis.truncate());
            pose = crate::ik::solve_limb_ik(&skel, &pose, &[1, 2, 3], goal, None, None, false);
            crate::pose_tools::set_world_rotation(&skel, &mut pose, 3, turn);
            for b in 0..5 {
                clip.set_bone_key(b, i as f64 / 30.0, pose[b], 1e-5);
            }
        }
        let mut stack = LayerStack::from_base(clip);
        let plant = DetectedFootPlant { bone_index: 3, bone_name: "foot_l".into(), start_time: 0.1, end_time: 0.4, enabled: true };
        let ball_at = |st: &LayerStack, t: f64| skel.compute_world_matrices(&st.evaluate(&skel, t))[4].w_axis.truncate();
        assert!(ball_at(&stack, 0.1).distance(ball_at(&stack, 0.4)) > 0.015);
        let pin = bake_detected_foot_plants(&skel, &mut stack, &[plant], 0.05, true).unwrap();
        assert!(pin.warning().is_none(), "{pin:?}");
        let slid = ball_at(&stack, 0.1).distance(ball_at(&stack, 0.4));
        assert!(slid < 1e-3, "the ball slid {slid} m");
        let foot = |t: f64| skel.compute_world_matrices(&stack.evaluate(&skel, t))[3].to_scale_rotation_translation().1;
        assert!(foot(0.4).angle_between(foot(0.1)).to_degrees() > 14.0, "the heel still comes up");
    }

    #[test]
    fn crossfade_stitch_aligns_root_and_blends_continuously() {
        let skel = Skeleton {
            fbx_frames: false,
            bones: vec![
                make_bone(
                    "pelvis",
                    None,
                    Transform::new(Vec3::new(0.0, 1.0, 0.0), Quat::IDENTITY, Vec3::ONE),
                ),
                make_bone(
                    "spine_01",
                    Some(0),
                    Transform::new(Vec3::new(0.0, 0.25, 0.0), Quat::IDENTITY, Vec3::ONE),
                ),
            ],
        };

        // Clip A walks from z=0 to z=1.0 and turns +90 deg yaw
        let mut clip_a = Clip::new_empty("walk_a", 1.0, 30.0);
        clip_a.set_bone_key(
            0,
            0.0,
            Transform::new(Vec3::new(0.0, 1.0, 0.0), Quat::IDENTITY, Vec3::ONE),
            1e-5,
        );
        clip_a.set_bone_key(
            0,
            1.0,
            Transform::new(
                Vec3::new(0.0, 1.0, 1.0),
                Quat::from_rotation_y(std::f32::consts::FRAC_PI_2),
                Vec3::ONE,
            ),
            1e-5,
        );

        // Clip B starts at origin facing +Z and moves +1.0m along +Z
        let mut clip_b = Clip::new_empty("walk_b", 1.0, 30.0);
        clip_b.set_bone_key(
            0,
            0.0,
            Transform::new(Vec3::new(0.0, 1.0, 0.0), Quat::IDENTITY, Vec3::ONE),
            1e-5,
        );
        clip_b.set_bone_key(
            0,
            1.0,
            Transform::new(Vec3::new(0.0, 1.0, 1.0), Quat::IDENTITY, Vec3::ONE),
            1e-5,
        );

        let cfg = CrossfadeConfig {
            crossfade_sec: 0.20,
            align_root_xz: true,
            align_root_yaw: true,
        };
        let stitched = stitch_clips_crossfade(&skel, &clip_a, &clip_b, &cfg);
        assert!((stitched.duration - 1.80).abs() < 1e-4);

        // Check continuity across the crossfade boundary (no sudden position jump)
        let mut prev_pos = sample_pose(&skel, &stitched, 0.0)[0].translation;
        let steps = 54;
        for i in 1..=steps {
            let t = stitched.duration * (i as f64 / steps as f64);
            let cur_pos = sample_pose(&skel, &stitched, t)[0].translation;
            let step_dist = (cur_pos - prev_pos).length();
            assert!(
                step_dist < 0.08,
                "discontinuity of {step_dist}m at t={t:.3}"
            );
            prev_pos = cur_pos;
        }
    }

    /// The clip of a body that looks along +Z, on one that looks along +X: it still walks forward and lifts the
    /// same arm to the front.
    #[test]
    fn retarget_turns_the_moves_to_where_the_body_looks() {
        let src = crate::ik::tests::humanoid_skeleton();
        let mut dst = src.clone();
        let quarter = Quat::from_rotation_y(std::f32::consts::FRAC_PI_2);
        dst.bones[0].rest_local.rotation = quarter;
        let (root, pelvis, arm, hand) = (1, 2, 9, 11);
        let mut clip = Clip::new_empty("walk", 1.0, 30.0);
        let (r, p, a) = (src.bones[root].rest_local, src.bones[pelvis].rest_local, src.bones[arm].rest_local);
        clip.set_bone_key(root, 0.0, r, 1e-5);
        clip.set_bone_key(root, 1.0, Transform { translation: r.translation + Vec3::Z * 1.5, ..r }, 1e-5);
        clip.set_bone_key(pelvis, 0.0, p, 1e-5);
        clip.set_bone_key(pelvis, 1.0, Transform { translation: p.translation + Vec3::Z * 0.5, ..p }, 1e-5);
        clip.set_bone_key(arm, 0.0, a, 1e-5);
        clip.set_bone_key(arm, 1.0, Transform { rotation: Quat::from_rotation_y(-1.2) * a.rotation, ..a }, 1e-5);
        let map = auto_map_skeletons(&src, &dst);
        let out = retarget_clip(&src, &clip, &dst, &map, &RetargetConfig::default());
        let at = |s: &Skeleton, c: &Clip, b: usize| s.compute_world_matrices(&sample_pose(s, c, 1.0))[b].w_axis.truncate();
        for b in [root, pelvis, hand] {
            let (want, got) = (quarter * at(&src, &clip, b), at(&dst, &out, b));
            assert!(want.distance(got) < 1e-3, "{}: {got} instead of {want}", src.bones[b].name);
        }
    }

    #[test]
    fn stitching_clips_with_root_motion_goes_on_from_where_the_root_was() {
        let skel = crate::ik::tests::humanoid_skeleton();
        let (root, pelvis) = (1, 2);
        let mut walk = Clip::new_empty("walk", 1.0, 30.0);
        walk.set_bone_key_channels(root, 0.0, Some(Vec3::ZERO), None, None, 1e-5);
        walk.set_bone_key_channels(root, 1.0, Some(Vec3::Z * 1.5), None, None, 1e-5);
        let out = stitch_clips_crossfade(&skel, &walk, &walk, &CrossfadeConfig { crossfade_sec: 0.2, align_root_xz: true, align_root_yaw: true });
        let at = |t: f64, b: usize| skel.compute_world_matrices(&sample_pose(&skel, &out, t))[b].w_axis.truncate();
        for i in 1..=54 {
            let (t0, t1) = ((i - 1) as f64 / 30.0, i as f64 / 30.0);
            assert!((0.0..0.08).contains(&(at(t1, root).z - at(t0, root).z)), "root at {t1}: {}", at(t1, root));
            assert!((at(t1, root).z - at(t1, pelvis).z).abs() < 1e-3, "the hips left the root at {t1}");
        }
        assert!((at(1.8, root).z - 2.7).abs() < 0.01, "{}", at(1.8, root));
    }

    /// The hound rig under names that say nothing.
    fn nameless(mut skel: Skeleton) -> Skeleton {
        for (i, b) in skel.bones.iter_mut().enumerate() {
            b.name = format!("bone_{i}");
        }
        skel
    }

    #[test]
    fn animals_pair_up_whatever_their_bones_are_called() {
        let dog = crate::limbs::tests::rig(crate::limbs::tests::HOUND);
        let map = auto_map_skeletons(&dog, &nameless(dog.clone()));
        let wrong: Vec<_> = map.iter().filter(|e| e.src_bone != e.dst_bone).map(|e| (e.src_bone, e.dst_bone)).collect();
        assert!(wrong.is_empty(), "{wrong:?}");
        for limb in &read_body(&dog).limbs {
            for j in &limb.joints {
                assert!(map.iter().any(|e| e.dst_bone == *j), "{} stays still", dog.bones[*j].name);
            }
        }
        // A person's arms are no front legs.
        let person = crate::ik::tests::humanoid_skeleton();
        let map = auto_map_skeletons(&person, &nameless(dog.clone()));
        assert!(map.len() <= 1, "{map:?}");
        // The joint in the middle of three goes to the one that lies nearest to the middle of five.
        let at = [0.0, 0.1, 0.5, 0.9, 1.0].map(|y| Vec3::Y * y);
        assert_eq!(pair_along((&[0, 2, 4], &at), (&[0, 1, 2, 3, 4], &at)), [(0, 0), (2, 2), (4, 4)]);
        assert_eq!(pair_along((&[0, 1, 2, 3, 4], &at), (&[0, 2, 4], &at)), [(0, 0), (2, 2), (4, 4)]);
    }

    #[test]
    fn a_body_hung_on_its_root_takes_the_moves_of_the_pelvis() {
        let dog = crate::limbs::tests::rig(crate::limbs::tests::HOUND);
        let rootless = crate::limbs::tests::rig(
            &crate::limbs::tests::HOUND.lines().filter(|l| !l.trim().starts_with("pelvis")).map(|l| l.replace(" pelvis ", " root ")).collect::<Vec<_>>().join("\n"),
        );
        let mut clip = Clip::new_empty("lie down", 1.0, 30.0);
        let rest = dog.bones[1].rest_local;
        clip.set_bone_key(1, 0.0, rest, 1e-5);
        clip.set_bone_key(1, 1.0, Transform { translation: rest.translation - Vec3::Y * 0.4, ..rest }, 1e-5);
        let map = auto_map_skeletons(&dog, &rootless);
        let out = retarget_clip(&dog, &clip, &rootless, &map, &RetargetConfig::default());
        let spine = rootless.find_bone_by_name("spine_02").unwrap();
        let y = |t: f64| rootless.compute_world_matrices(&sample_pose(&rootless, &out, t))[spine].w_axis.y;
        assert!((y(0.0) - y(1.0) - 0.4).abs() < 1e-3, "went down {}", y(0.0) - y(1.0));
    }

    #[test]
    fn an_animals_steps_follow_its_legs_and_not_its_pelvis_bone() {
        let dog = crate::limbs::tests::rig(crate::limbs::tests::HOUND);
        let mut big = dog.clone();
        big.bones.iter_mut().for_each(|b| b.rest_local.translation *= 2.0);
        // The same dog, with its pelvis bone lying on the floor.
        let down = big.bones[1].rest_local.translation.y - 0.02;
        for (i, b) in big.bones.iter_mut().enumerate() {
            if i == 1 { b.rest_local.translation.y -= down } else if b.parent == Some(1) { b.rest_local.translation.y += down }
        }
        let mut clip = Clip::new_empty("walk", 1.0, 30.0);
        clip.set_bone_key(0, 0.0, dog.bones[0].rest_local, 1e-5);
        clip.set_bone_key(0, 1.0, Transform { translation: Vec3::Z, ..dog.bones[0].rest_local }, 1e-5);
        let out = retarget_clip(&dog, &clip, &big, &auto_map_skeletons(&dog, &big), &RetargetConfig::default());
        let z = sample_pose(&big, &out, 1.0)[0].translation.z;
        assert!((z - 2.0).abs() < 1e-3, "a dog twice as big walks {z} m for 1 m");
    }

    #[test]
    fn a_motion_file_without_a_character_takes_its_rest_from_the_same_rig() {
        let body = crate::ik::tests::humanoid_skeleton();
        let (arm, knee) = (9, body.find_bone_by_name("calf_l").unwrap());
        let mut file = Model {
            name: String::new(),
            skeleton: body.clone(),
            primitives: Vec::new(),
            materials: Vec::new(),
            clips: vec![Clip::new_empty("hit", 1.0, 30.0)],
            bounds_min: Vec3::ZERO,
            bounds_max: Vec3::ZERO,
        };
        file.skeleton.bones[arm].rest_local.rotation *= Quat::from_rotation_z(0.9);
        file.skeleton.bones[knee].rest_local.rotation *= Quat::from_rotation_x(0.8);
        for (i, b) in file.skeleton.bones.iter().enumerate() {
            file.clips[0].set_bone_key(i, 0.0, b.rest_local, 1e-5);
        }
        let map = auto_map_skeletons(&body, &body);
        let mut other = body.clone();
        other.bones.iter_mut().for_each(|b| b.rest_local.translation *= 1.3);
        assert!(find_lost_rest(&mut file.clone(), &other, &map).is_some(), "another body cannot tell how this one stands");
        assert!(find_lost_rest(&mut file, &body, &map).is_none());
        let off = |a: &Skeleton| a.rest_pose().iter().zip(body.rest_pose()).map(|(a, b)| a.rotation.angle_between(b.rotation)).fold(0.0, f32::max);
        assert!(off(&file.skeleton) < 1e-3, "{}", off(&file.skeleton));
        // A T-pose that opens the clip is the rest pose, and needs no word.
        assert!(find_lost_rest(&mut Model { clips: file.clips.iter().map(|_| { let mut c = Clip::new_empty("t", 1.0, 30.0); c.set_bone_key(arm, 0.0, body.bones[arm].rest_local, 1e-5); c }).collect(), ..file.clone() }, &other, &map).is_none());
    }

    #[test]
    fn retarget_keeps_how_the_clip_plays_between_keys_and_its_loop_mark() {
        let (src, dst) = (make_tpose_mixamo_skeleton(), make_apose_ue_skeleton());
        let mapping = auto_map_skeletons(&src, &dst);
        let mut clip = Clip::new_empty("wave", 1.0, 30.0);
        clip.interpolation = crate::clip::Interpolation::Smooth;
        clip.looping = true;
        let mut up = src.bones[0].rest_local;
        clip.set_bone_key(0, 0.0, up, 1e-5);
        up.translation.y += 0.5;
        clip.set_bone_key(0, 1.0, up, 1e-5);
        let out = retarget_clip(&src, &clip, &dst, &mapping, &RetargetConfig::default());
        assert_eq!(out.interpolation, clip.interpolation);
        assert!(out.looping);
        // The target is 1.2 times as tall, so it rises 1.2 times as far, with the same ease.
        let rise = |s: &Skeleton, c: &Clip| sample_pose(s, c, 0.1)[0].translation.y - s.bones[0].rest_local.translation.y;
        let (a, b) = (rise(&src, &clip) * 1.2, rise(&dst, &out));
        assert!((a - b).abs() < 1e-3, "source rises {a}, target {b}");
    }
}

#[test]
fn articulated_prop_keys_drive_weighted_vertices_in_socket_space() {
    let mut model = create_builtin_weapon_prop(BuiltinPropKind::Sword, 0).model;
    model.skeleton.bones.push(Bone {
        name: "hinge".into(), parent: Some(0),
        rest_local: Transform { translation: Vec3::Y, ..Transform::IDENTITY },
        inverse_bind: Mat4::from_translation(-Vec3::Y),
    });
    let v = &mut model.primitives[0].vertices[0];
    v.position = [1., 1., 0.];
    v.joints[0] = 1;
    let mut prop = attach_model_as_prop(model, PropSource::File("hinge.glb".into()), 0);
    let sockets = [Mat4::from_translation(Vec3::Z)];
    let vertex = |p: &AttachedProp, clip, time| {
        let v = &p.model.primitives[0].vertices[0];
        let skin = p.world_skin(&sockets, clip, time);
        skin[v.joints[0] as usize].transform_point3(Vec3::from_array(v.position)) * v.weights[0]
    };
    let rest = prop.bone_poses[1];
    prop.set_local(Some(1), rest, Some((0, 0.)));
    prop.set_local(None, Transform::IDENTITY, Some((0, 0.)));
    let turned = Transform::new(Vec3::Y * 2., Quat::from_rotation_z(std::f32::consts::FRAC_PI_2), Vec3::splat(2.));
    prop.set_local(Some(1), turned, Some((0, 1.)));
    prop.set_local(None, Transform { translation: Vec3::X, ..Transform::IDENTITY }, Some((0, 1.)));
    assert_eq!(vertex(&prop, Some(0), 0.), Vec3::ONE);
    assert_eq!(vertex(&prop, Some(1), 1.), Vec3::ONE);
    assert!(vertex(&prop, Some(0), 1.).abs_diff_eq(Vec3::new(1.,4.,1.), 1e-5));
    let (offset, pose) = prop.evaluated(Some(0), 0.5);
    assert_eq!(offset.translation, Vec3::X * 0.5);
    assert_eq!(pose[1].translation, Vec3::Y * 1.5);
    assert!(pose[1].rotation.abs_diff_eq(Quat::from_rotation_z(std::f32::consts::FRAC_PI_4), 1e-5));
    assert_eq!(pose[1].scale, Vec3::splat(1.5));
}
