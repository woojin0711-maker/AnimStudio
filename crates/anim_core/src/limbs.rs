//! Reads what a skeleton is made of: torso, heads, arms, legs, wings, tail. People, dogs, horses,
//! spiders, birds and dragons all go through this one reading, so every tool sees the same limbs.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::hash::{Hash, Hasher};
use std::rc::Rc;

use glam::{Mat4, Vec3};

use crate::ik::{
    detect_side_from_tokens, find_non_twist_parent, folds_between, has_any_token, is_arm_tokens, is_attachment,
    is_cloth, is_finger, is_head_tokens, is_leg_tokens, is_strict_descendant, is_torso_tokens, is_twist_name,
    tokenize_bone_name, BodyPartGroup, BoneSide, SURE_FOLD,
};
use crate::skeleton::Skeleton;

/// An arm or a leg.
#[derive(Debug, Clone, PartialEq)]
pub struct Limb {
    pub part: BodyPartGroup,
    /// Clavicle or shoulder blade the limb hangs from.
    pub carrier: Option<usize>,
    /// The joints that bend, top to end: hip, knee, ankle, or more on an animal's leg. Never fewer than three.
    pub joints: Vec<usize>,
    /// The toe bone past the last joint.
    pub tip: Option<usize>,
    /// Carries the body: a leg, or an arm that rests on the floor.
    pub stands: bool,
    /// Which way each joint between the first and the last folds by nature, seen from the joint above: axis times angle.
    pub folds: Vec<Vec3>,
}

impl Limb {
    pub fn end(&self) -> usize {
        self.joints[self.joints.len() - 1]
    }

    /// True for the end joint and the toe past it.
    pub fn is_end(&self, bone: usize) -> bool {
        self.end() == bone || self.tip == Some(bone)
    }
}

#[derive(Debug, Clone, Default)]
pub struct Body {
    /// What each bone belongs to.
    pub parts: Vec<BodyPartGroup>,
    pub limbs: Vec<Limb>,
    /// The bone that carries the whole body: the pelvis, or where the legs meet.
    pub hub: Option<usize>,
    /// The arm parts are front legs.
    pub four_legged: bool,
    /// Each bone's twin on the other side.
    pub mirror: Vec<Option<usize>>,
    /// The axis that runs from one side of the body to the other.
    pub across: Vec3,
    /// Cloth, hair and straps: they may touch the floor, but the body does not stand on them.
    pub hangs: Vec<bool>,
}

impl Body {
    /// The limb that has `bone` as a joint, a carrier or a toe.
    pub fn limb_of(&self, bone: usize) -> Option<&Limb> {
        self.limbs.iter().find(|l| l.joints.contains(&bone) || l.tip == Some(bone) || l.carrier == Some(bone))
    }

    /// The limb that ends at `bone` (its last joint or toe).
    pub fn limb_ending_at(&self, bone: usize) -> Option<&Limb> {
        self.limbs.iter().find(|l| l.is_end(bone))
    }

    /// The limb `bone` is in or hangs from, down to its fingers and twist bones.
    pub fn limb_with(&self, skeleton: &Skeleton, bone: usize) -> Option<&Limb> {
        let path = || std::iter::successors(Some(bone), |&b| skeleton.bones[b].parent);
        self.limbs.iter().find(|l| l.carrier == Some(bone) || path().any(|b| b == l.joints[0]))
    }

    /// True for a bone that carries the body or a limb: the root, the hips, the spine, a clavicle. Turning it turns them too.
    pub fn carries(&self, skeleton: &Skeleton, bone: usize) -> bool {
        self.hub.is_some_and(|h| h == bone || is_strict_descendant(skeleton, h, bone))
            || self.limbs.iter().any(|l| is_strict_descendant(skeleton, l.joints[0], bone))
            || skeleton.bones[bone].parent.is_none() && self.limb_of(bone).is_none()
    }

    /// True for a bone of the body itself. A valve, a lantern or a hook that hangs from it is not.
    pub(crate) fn is_flesh(&self, skeleton: &Skeleton, bone: usize) -> bool {
        self.carries(skeleton, bone) || self.limb_of(bone).is_some() || self.parts[bone] == BodyPartGroup::Fingers
            || named_part(&tokenize_bone_name(&skeleton.bones[bone].name)) != BodyPartGroup::Other
    }

    /// The limbs that carry the body.
    pub fn feet(&self) -> impl Iterator<Item = &Limb> {
        self.limbs.iter().filter(|l| l.stands)
    }

    /// The head itself, not the neck under it or the ears on it.
    pub fn head(&self, skeleton: &Skeleton) -> Option<usize> {
        (0..self.parts.len()).find(|&b| self.parts[b] == BodyPartGroup::Head && is_named(skeleton, b, &["head"]))
    }

    /// True for the joints a pose is made with. Fingers, twist bones, ears, cloth and straps are the rest.
    pub fn is_main_joint(&self, skeleton: &Skeleton, bone: usize) -> bool {
        match self.parts[bone] {
            _ if self.hangs[bone] => false,
            BodyPartGroup::Head => is_named(skeleton, bone, &["head", "neck"]),
            BodyPartGroup::Tail | BodyPartGroup::LeftWing | BodyPartGroup::RightWing => true,
            _ => self.limb_of(bone).is_some() || self.carries(skeleton, bone),
        }
    }
}

/// Whether `bi` shows as a main joint: the user's choice by bone name first, else [`Body::is_main_joint`].
/// Only what is drawn and picked follows this; IK, joint limits and retargeting do not.
pub fn is_main_joint_effective(skel: &Skeleton, body: &Body, bi: usize, overrides: &BTreeMap<String, bool>) -> bool {
    overrides.get(&skel.bones[bi].name).copied().unwrap_or_else(|| body.is_main_joint(skel, bi))
}

/// Which bones the viewport draws and lets the user pick. Every bone when `show_aux` is on or no limb
/// was found; else the main joints, the `selected` bones, and every bone under a hand that is selected
/// or has a selected bone under it, so its fingers and weapon can be picked.
pub fn visible_bones_mask(skel: &Skeleton, body: &Body, overrides: &BTreeMap<String, bool>, show_aux: bool, selected: &[usize]) -> Vec<bool> {
    let n = skel.bones.len();
    if show_aux || body.limbs.is_empty() {
        return vec![true; n];
    }
    let mut out: Vec<bool> = (0..n).map(|bi| selected.contains(&bi) || is_main_joint_effective(skel, body, bi, overrides)).collect();
    let hands = body.limbs.iter().filter(|l| matches!(l.part, BodyPartGroup::LeftArm | BodyPartGroup::RightArm)).map(Limb::end);
    let under = |h: usize, b: usize| b < n && (b == h || is_strict_descendant(skel, b, h));
    for h in hands.filter(|&h| selected.iter().any(|&s| under(h, s))) {
        for (b, v) in out.iter_mut().enumerate() {
            *v |= is_strict_descendant(skel, b, h);
        }
    }
    out
}

/// The nearest bone above `bi` that is drawn, so a line reaches it across hidden bones.
pub fn visible_parent_bone(skel: &Skeleton, bi: usize, visible: &[bool]) -> Option<usize> {
    std::iter::successors(skel.bones.get(bi)?.parent, |&p| skel.bones[p].parent).find(|&p| visible.get(p).copied().unwrap_or(false))
}

fn is_named(skeleton: &Skeleton, bone: usize, words: &[&str]) -> bool {
    let name = skeleton.bones[bone].name.to_ascii_lowercase();
    words.iter().any(|w| name.contains(w))
}

/// The reading of `skeleton`. The last one is kept, because the solvers ask for it on every frame.
pub fn read_body(skeleton: &Skeleton) -> Rc<Body> {
    thread_local!(static LAST: RefCell<Option<(u64, Rc<Body>)>> = const { RefCell::new(None) });
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for b in &skeleton.bones {
        b.name.hash(&mut h);
        b.parent.hash(&mut h);
        b.rest_local.translation.to_array().map(f32::to_bits).hash(&mut h);
        b.rest_local.rotation.to_array().map(f32::to_bits).hash(&mut h);
    }
    let key = h.finish();
    LAST.with(|last| {
        if let Some((k, body)) = &*last.borrow() {
            if *k == key {
                return body.clone();
            }
        }
        let body = Rc::new(read(skeleton));
        *last.borrow_mut() = Some((key, body.clone()));
        body
    })
}

fn is_control(tokens: &[String]) -> bool {
    has_any_token(tokens, &["ik", "pole", "ctrl"])
}

fn is_leg_part(part: BodyPartGroup) -> bool {
    matches!(part, BodyPartGroup::LeftLeg | BodyPartGroup::RightLeg)
}

fn is_limb_part(part: BodyPartGroup) -> bool {
    is_leg_part(part) || matches!(part, BodyPartGroup::LeftArm | BodyPartGroup::RightArm)
}

/// What the bone's own name says. `Other` when it says nothing.
fn named_part(tokens: &[String]) -> BodyPartGroup {
    use BodyPartGroup::*;
    let side = detect_side_from_tokens(tokens);
    let pick = |l, r| match side {
        Some(BoneSide::Left) => l,
        Some(BoneSide::Right) => r,
        None => Other,
    };
    if is_control(tokens) || is_attachment(tokens) {
        Other
    } else if has_any_token(tokens, &["tail"]) {
        Tail
    } else if has_any_token(tokens, &["wing", "feather"]) {
        pick(LeftWing, RightWing)
    } else if is_finger(tokens) {
        Fingers
    } else if is_arm_tokens(tokens) {
        pick(LeftArm, RightArm)
    } else if is_leg_tokens(tokens, side) {
        pick(LeftLeg, RightLeg)
    } else if is_head_tokens(tokens) {
        Head
    } else if is_torso_tokens(tokens, side) {
        Torso
    } else {
        Other
    }
}

fn read(skeleton: &Skeleton) -> Body {
    use BodyPartGroup::*;
    let n = skeleton.bones.len();
    let tokens: Vec<Vec<String>> = skeleton.bones.iter().map(|b| tokenize_bone_name(&b.name)).collect();
    let has = |i: usize, names: &[&str]| has_any_token(&tokens[i], names);
    let mut own: Vec<BodyPartGroup> = tokens.iter().map(|t| named_part(t)).collect();

    // Cloth, hair and props with everything that hangs from them. A bone the body hangs from is no prop,
    // whatever its name ("SwordKnight_Armature").
    let mut carries = vec![false; n];
    for i in (0..n).rev() {
        if let Some(p) = skeleton.bones[i].parent {
            carries[p] |= carries[i] || own[i] == Torso || is_limb_part(own[i]);
        }
    }
    let mut loose = vec![false; n];
    let mut hangs = vec![false; n];
    for i in 0..n {
        hangs[i] = skeleton.bones[i].parent.is_some_and(|p| hangs[p]) || is_cloth(&tokens[i]) && !carries[i];
        loose[i] = skeleton.bones[i].parent.is_some_and(|p| loose[p]) || is_attachment(&tokens[i]) && !carries[i];
        if loose[i] {
            own[i] = Other;
        }
    }
    let helper: Vec<bool> = (0..n)
        .map(|i| is_control(&tokens[i]) || is_twist_name(&skeleton.bones[i].name) || has(i, &["corrective"]))
        .collect();
    let up: Vec<Option<usize>> = (0..n).map(|i| find_non_twist_parent(skeleton, i)).collect();
    let solid: Vec<usize> = (0..n).filter(|&i| !loose[i] && !helper[i]).collect();
    // An unnamed joint inside a leg (Biped's HorseLink), or a paw at its end, is part of that leg.
    for &i in &solid {
        if let Some(part) = up[i].map(|p| own[p]).filter(|&p| own[i] == Other && is_limb_part(p)) {
            if has(i, &["paw", "hoof"]) || solid.iter().any(|&c| up[c] == Some(i) && own[c] == part) {
                own[i] = part;
            }
        }
    }

    let world = skeleton.compute_world_matrices(&skeleton.rest_pose());
    let rest: Vec<Vec3> = world.iter().map(|m| m.w_axis.truncate()).collect();
    let mut limbs = Vec::new();
    for &top in &solid {
        if is_limb_part(own[top]) && up[top].is_none_or(|p| own[p] != own[top]) {
            limbs.extend(limb_below(&tokens, &solid, &up, &own, top));
        }
    }
    let named_legs = limbs.iter().any(|l| is_leg_part(l.part));
    if !named_legs {
        // The names say nothing about legs (machine-made rigs): read them off the shape.
        for (joints, part) in legs_by_shape(&solid, &up, &own, &rest) {
            joints.iter().for_each(|&b| own[b] = part);
            limbs.push(Limb { part, carrier: None, joints, tip: None, stands: true, folds: Vec::new() });
        }
    }

    let four_legged = front_legs_to_arms(&tokens, &mut limbs, &mut own, &rest);
    let end_y = |l: &Limb| rest[l.end()].y;
    let lowest_leg = limbs.iter().filter(|l| is_leg_part(l.part)).map(end_y).fold(f32::INFINITY, f32::min);
    let top = solid.iter().map(|&i| rest[i].y).fold(f32::NEG_INFINITY, f32::max);
    for l in &mut limbs {
        l.stands = four_legged || is_leg_part(l.part) || end_y(l) <= lowest_leg + 0.1 * (top - lowest_leg);
    }
    natural_folds(&mut limbs, &world);

    let hub = solid
        .iter()
        .copied()
        .find(|&i| {
            let name = skeleton.bones[i].name.to_ascii_lowercase();
            name.contains("pelvis") || name.contains("hips")
        })
        .or_else(|| solid.iter().copied().find(|&i| has(i, &["cog"]) || own[i] == Torso && has(i, &["hip"])))
        .or_else(|| meeting_bone(skeleton, limbs.iter().filter(|l| l.stands).map(|l| l.joints[0])));

    // Whatever the names leave open belongs to what it grows from: ears to the head, a belly to the torso.
    let mut parts = own.clone();
    for i in 0..n {
        if own[i] == Other && !loose[i] && !is_control(&tokens[i]) {
            parts[i] = if helper[i] { up[i] } else { skeleton.bones[i].parent }.map_or(Torso, |p| parts[p]);
        } else if helper[i] && !is_control(&tokens[i]) {
            parts[i] = up[i].map_or(own[i], |p| parts[p]);
        }
    }
    let (mirror, across) = twins(&tokens, &parts, &rest, hub, named_legs);
    Body { parts, limbs, hub, four_legged, mirror, across, hangs }
}

/// A name without its side, and that side. Both halves of a pair give the same name.
fn sideless(tokens: &[String]) -> Option<(String, BoneSide)> {
    let mut name = String::new();
    for t in tokens {
        // Four-legged rigs join the side with front or back: fl, rr, lh.
        let stem = match t.as_str() {
            "l" | "r" | "lf" | "rt" | "rf" => "*".to_string(),
            "fl" | "fr" => "f*".to_string(),
            "bl" | "br" | "lb" | "rb" => "b*".to_string(),
            "rl" | "rr" => "r*".to_string(),
            "hl" | "hr" | "lh" | "rh" => "h*".to_string(),
            t => t.replacen("left", "*", 1).replacen("right", "*", 1),
        };
        name += &stem;
        name.push(' ');
    }
    let side = detect_side_from_tokens(tokens).or_else(|| {
        let has = |word: &str| tokens.iter().any(|t| t.contains(word));
        if has("left") {
            Some(BoneSide::Left)
        } else {
            has("right").then_some(BoneSide::Right)
        }
    })?;
    Some((name, side))
}

/// Pairs the bones of the two sides by name, and those the names leave alone by their place in the rest pose.
/// Also returns the axis the pairs lie along.
fn twins(
    tokens: &[Vec<String>],
    parts: &[BodyPartGroup],
    rest: &[Vec3],
    hub: Option<usize>,
    trust_names: bool,
) -> (Vec<Option<usize>>, Vec3) {
    use BodyPartGroup::*;
    let n = rest.len();
    let mut by_name = std::collections::HashMap::new();
    for (i, t) in tokens.iter().enumerate() {
        if let Some((name, side)) = sideless(t) {
            by_name.entry(name).or_insert([None; 2])[side as usize].get_or_insert(i);
        }
    }
    let mut twin = vec![None; n];
    let mut spread = Vec3::ZERO;
    for pair in by_name.values() {
        if let [Some(l), Some(r)] = *pair {
            (twin[l], twin[r]) = (Some(r), Some(l));
            spread += (rest[l] - rest[r]).abs();
        }
    }
    let across = if !trust_names || spread.max_element() < 1e-3 || spread.x >= spread.max_element() {
        Vec3::X
    } else if spread.z >= spread.y {
        Vec3::Z
    } else {
        Vec3::Y
    };

    let size = (rest.iter().fold(Vec3::MIN, |a, &b| a.max(b)) - rest.iter().fold(Vec3::MAX, |a, &b| a.min(b))).max_element();
    if n == 0 || size < 1e-3 {
        return (twin, across);
    }
    let middle = hub.map_or(0.0, |h| rest[h].dot(across));
    let off = |i: usize| rest[i].dot(across) - middle;
    if !trust_names {
        // Machine-made names can put "Left" on both sides, or on a tail.
        for i in 0..n {
            if twin[i].is_some_and(|m| off(i) * off(m) >= 0.0) {
                twin[i] = None;
            }
        }
    }
    let other_side = |p| match p {
        LeftArm => RightArm,
        RightArm => LeftArm,
        LeftLeg => RightLeg,
        RightLeg => LeftLeg,
        LeftWing => RightWing,
        RightWing => LeftWing,
        p => p,
    };
    let alone: Vec<usize> = (0..n).filter(|&i| twin[i].is_none() && off(i).abs() > 0.01 * size).collect();
    let nearest = |i: usize| {
        let place = rest[i] - 2.0 * off(i) * across;
        let near = |j: usize| rest[j].distance(place);
        alone
            .iter()
            .copied()
            .filter(|&j| j != i && parts[j] == other_side(parts[i]) && near(j) < 0.03 * size)
            .min_by(|&a, &b| near(a).total_cmp(&near(b)))
    };
    for &i in &alone {
        twin[i] = nearest(i).filter(|&j| nearest(j) == Some(i));
    }
    (twin, across)
}

/// The limb that starts at `top`: down to its hand or foot and the toe past it, or to its deepest bone
/// when no name says where it ends. `None` when fewer than three of its joints bend.
fn limb_below(
    tokens: &[Vec<String>],
    solid: &[usize],
    up: &[Option<usize>],
    own: &[BodyPartGroup],
    top: usize,
) -> Option<Limb> {
    let has = |b: usize, names: &[&str]| has_any_token(&tokens[b], names);
    let is_hand_or_foot = |b: usize| has(b, &["hand", "wrist", "palm", "foot", "ankle", "paw", "hoof"]);
    // Bones are stored parent first, so a path is complete before its children ask for it.
    let mut paths: Vec<Vec<usize>> = vec![vec![top]];
    for &i in solid.iter().filter(|&&i| i > top && own[i] == own[top]) {
        if let Some(path) = paths.iter().find(|p| up[i] == p.last().copied()) {
            let mut path = path.clone();
            path.push(i);
            paths.push(path);
        }
    }
    paths.reverse(); // of equals, max_by_key keeps the last: the one found first
    let chain = paths.into_iter().max_by_key(|p| (p.iter().any(|&b| is_hand_or_foot(b)), p.len()))?;

    let end = chain.iter().position(|&b| is_hand_or_foot(b)).unwrap_or(chain.len() - 1);
    let from = usize::from(end >= 3 && has(chain[0], &["clavicle", "shoulder", "collar", "scapula"]));
    (end >= from + 2).then(|| Limb {
        part: own[top],
        carrier: (from == 1).then(|| chain[0]),
        joints: chain[from..=end].to_vec(),
        tip: chain.get(end + 1).copied(),
        stands: false,
        folds: Vec::new(),
    })
}

/// Fills in which way every limb folds. The rest pose shows it. A limb that hangs straight there folds in the
/// middle: a knee goes forward, over the toes, and an elbow goes back.
fn natural_folds(limbs: &mut [Limb], world: &[Mat4]) {
    use BodyPartGroup::*;
    let at = |b: usize| world[b].w_axis.truncate();
    let flat = |v: Vec3| Vec3::new(v.x, 0.0, v.z);
    let to_left: Vec3 = limbs
        .iter()
        .map(|l| if matches!(l.part, LeftArm | LeftLeg) { at(l.joints[0]) } else { -at(l.joints[0]) })
        .sum();
    let forward = flat(to_left).cross(Vec3::Y).normalize_or(Vec3::Z);
    for l in limbs {
        let bones: Vec<Vec3> = l.joints.windows(2).map(|w| at(w[1]) - at(w[0])).collect();
        let mut folds = folds_between(&bones);
        if folds.iter().all(|f| f.length() < SURE_FOLD) {
            // An elbow's side is a guess: too small to overrule the way a clip bends it.
            let (side, sure) = if is_leg_part(l.part) {
                (l.tip.map_or(Vec3::ZERO, |t| flat(at(t) - at(l.end()))).normalize_or(forward), 1.0)
            } else {
                (-forward, 0.75 * SURE_FOLD)
            };
            let middle = folds.len() / 2;
            folds[middle] = side.cross(bones[middle]).normalize_or(Vec3::X) * sure;
        }
        l.folds = folds
            .iter()
            .zip(&l.joints)
            .map(|(&fold, &b)| world[b].to_scale_rotation_translation().1.inverse() * fold)
            .collect();
    }
}

/// Front legs take the place of arms, so a dog has "arms" in front and legs behind. Returns true when it did.
fn front_legs_to_arms(
    tokens: &[Vec<String>],
    limbs: &mut [Limb],
    own: &mut [BodyPartGroup],
    rest: &[Vec3],
) -> bool {
    use BodyPartGroup::*;
    if limbs.iter().any(|l| !is_leg_part(l.part)) {
        return false;
    }
    let side = |part| (0..limbs.len()).filter(|&i| limbs[i].part == part).collect::<Vec<_>>();
    let (left, right) = (side(LeftLeg), side(RightLeg));
    let named = |of: &[usize]| -> Vec<usize> {
        let front = |&i: &usize| limbs[i].joints.iter().any(|&b| has_any_token(&tokens[b], &["front", "fore", "foreleg", "frontleg", "fl", "fr"]));
        of.iter().copied().filter(front).collect()
    };
    let (mut fl, mut fr) = (named(&left), named(&right));
    if fl.len() != fr.len() || fl.is_empty() {
        // Characters look along +Z in the rest pose, so the front leg is the one further that way.
        let foremost = |of: &[usize]| of.iter().copied().max_by(|&a, &b| rest[limbs[a].joints[0]].z.total_cmp(&rest[limbs[b].joints[0]].z));
        (fl, fr) = if left.len() == 2 && right.len() == 2 {
            (foremost(&left).into_iter().collect(), foremost(&right).into_iter().collect())
        } else {
            Default::default()
        };
    }
    if fl.is_empty() || fl.len() == left.len() {
        return false;
    }
    for (front, from, to) in [(fl, LeftLeg, LeftArm), (fr, RightLeg, RightArm)] {
        for i in front {
            limbs[i].part = to;
            for &b in limbs[i].joints.iter().chain(&limbs[i].carrier).chain(&limbs[i].tip) {
                if own[b] == from {
                    own[b] = to;
                }
            }
        }
    }
    true
}

/// Legs of a rig whose names say nothing: unbranched runs that reach down to the floor on either side of
/// the body. Returns each run with the side it is on.
fn legs_by_shape(
    solid: &[usize],
    up: &[Option<usize>],
    own: &[BodyPartGroup],
    rest: &[Vec3],
) -> Vec<(Vec<usize>, BodyPartGroup)> {
    use BodyPartGroup::*;
    let body: Vec<usize> = solid
        .iter()
        .copied()
        .filter(|&i| up[i].is_some() && (matches!(own[i], Torso | Other) || is_leg_part(own[i])))
        .collect();
    let children = |i: usize| body.iter().filter(|&&c| up[c] == Some(i)).count();
    let mut xs: Vec<f32> = body.iter().map(|&i| rest[i].x).collect();
    xs.sort_by(f32::total_cmp);
    let Some(&middle) = xs.get(xs.len() / 2) else { return Vec::new() };
    let ends: Vec<usize> = body.iter().copied().filter(|&i| children(i) == 0).collect();
    let low = ends.iter().map(|&i| rest[i].y).fold(f32::INFINITY, f32::min);
    let height = body.iter().map(|&i| rest[i].y).fold(f32::NEG_INFINITY, f32::max) - low;
    let mut legs = Vec::new();
    for end in ends {
        if rest[end].y > low + 0.15 * height || (rest[end].x - middle).abs() < 0.03 * height {
            continue;
        }
        let mut run = vec![end];
        while let Some(p) = up[run[run.len() - 1]].filter(|&p| body.contains(&p) && children(p) == 1) {
            run.push(p);
        }
        run.reverse();
        if run.len() >= 3 {
            legs.push((run, if rest[end].x > middle { LeftLeg } else { RightLeg }));
        }
    }
    let both_sides = legs.iter().any(|l| l.1 == LeftLeg) && legs.iter().any(|l| l.1 == RightLeg);
    if both_sides { legs } else { Vec::new() }
}

/// The lowest bone in the tree that all of `bones` hang from. `None` with fewer than two.
fn meeting_bone(skeleton: &Skeleton, bones: impl Iterator<Item = usize>) -> Option<usize> {
    let above = |b: usize| std::iter::successors(skeleton.bones[b].parent, |&p| skeleton.bones[p].parent).collect::<Vec<_>>();
    let paths: Vec<Vec<usize>> = bones.map(above).collect();
    let (first, others) = paths.split_first().filter(|(_, o)| !o.is_empty())?;
    first.iter().copied().find(|b| others.iter().all(|p| p.contains(b)))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::skeleton::{Bone, Transform};
    use glam::Quat;
    use BodyPartGroup::*;

    /// A skeleton from `name, parent, x y z` lines in world space.
    pub(crate) fn rig(lines: &str) -> Skeleton {
        let mut skel = Skeleton::default();
        let mut at: Vec<Vec3> = Vec::new();
        for line in lines.lines().map(str::trim).filter(|l| !l.is_empty()) {
            let f: Vec<&str> = line.split_whitespace().collect();
            let xyz: Vec<f32> = f[2..5].iter().map(|v| v.parse().unwrap()).collect();
            let pos = Vec3::new(xyz[0], xyz[1], xyz[2]);
            let parent = skel.bones.iter().position(|b| b.name == f[1]);
            let local = pos - parent.map_or(Vec3::ZERO, |p| at[p]);
            skel.bones.push(Bone {
                name: f[0].to_string(),
                parent,
                rest_local: Transform::new(local, Quat::IDENTITY, Vec3::ONE),
                inverse_bind: Mat4::IDENTITY,
            });
            at.push(pos);
        }
        skel
    }

    fn limb_names(skel: &Skeleton) -> Vec<(BodyPartGroup, Vec<&str>)> {
        read(skel).limbs.iter().map(|l| (l.part, l.joints.iter().map(|&b| skel.bones[b].name.as_str()).collect())).collect()
    }

    fn part(skel: &Skeleton, name: &str) -> BodyPartGroup {
        read(skel).parts[skel.find_bone_by_name(name).unwrap()]
    }

    #[test]
    fn a_person_has_two_arms_and_two_legs() {
        let skel = crate::ik::tests::humanoid_skeleton();
        let body = read(&skel);
        assert_eq!(body.limbs.len(), 4);
        assert!(!body.four_legged);
        assert!(body.limbs.iter().all(|l| l.joints.len() == 3 && l.stands == is_leg_part(l.part)));
        assert!(body.limbs.iter().filter(|l| !l.stands).all(|l| l.carrier.is_some()));
        assert_eq!(body.hub, skel.find_bone_by_name("pelvis"));
    }

    #[test]
    fn main_joints_are_the_ones_a_pose_is_made_with() {
        let dog = rig(HOUND);
        let body = read(&dog);
        let minor: Vec<_> = (0..dog.bones.len()).filter(|&b| !body.is_main_joint(&dog, b)).map(|b| dog.bones[b].name.as_str()).collect();
        assert_eq!(minor, ["ear_l", "phys_neckcloth_01", "phys_neckcloth_02"]);
        assert_eq!(body.head(&dog), dog.find_bone_by_name("head"));
    }

    #[test]
    fn helper_bones_next_to_a_joint_do_not_lengthen_the_limb() {
        // Unreal's corrective bones hang deeper than the hand.
        let skel = rig("
            pelvis       -            0 1 0
            spine_01     pelvis       0 1.2 0
            upperarm_l   spine_01     0.2 1.4 0
            lowerarm_l   upperarm_l   0.4 1.4 0
            lowerarm_correctiveRoot_l lowerarm_l 0.4 1.4 0
            lowerarm_in_l lowerarm_correctiveRoot_l 0.4 1.3 0
            lowerarm_out_l lowerarm_in_l 0.4 1.2 0
            hand_l       lowerarm_l   0.6 1.4 0
            index_01_l   hand_l       0.7 1.4 0
            weapon_l     hand_l       0.6 1.4 0.1
            blade        weapon_l     0.6 1.4 0.9
        ");
        assert_eq!(limb_names(&skel), [(LeftArm, vec!["upperarm_l", "lowerarm_l", "hand_l"])]);
        assert_eq!(part(&skel, "index_01_l"), Fingers);
        assert_eq!(part(&skel, "blade"), Other);
    }

    #[test]
    fn inline_roll_bones_are_skipped() {
        let skel = rig("
            Hips         -            0 1 0
            LeftArm      Hips         0.2 1.4 0
            LeftArmRoll  LeftArm      0.3 1.4 0
            LeftForeArm  LeftArmRoll  0.4 1.4 0
            LeftForeArmRoll LeftForeArm 0.5 1.4 0
            LeftHand     LeftForeArmRoll 0.6 1.4 0
        ");
        assert_eq!(limb_names(&skel), [(LeftArm, vec!["LeftArm", "LeftForeArm", "LeftHand"])]);
        assert_eq!(part(&skel, "LeftForeArmRoll"), LeftArm);
    }

    pub(crate) const HOUND: &str = "
        root          -             0 0 0
        pelvis        root          0 0.6 -0.4
        spine_01      pelvis        0 0.65 0
        spine_02      spine_01      0 0.65 0.3
        neck_01       spine_02      0 0.7 0.4
        head          neck_01       0 0.8 0.6
        ear_l         head          0.05 0.9 0.6
        phys_neckcloth_01 neck_01   0 0.6 0.4
        phys_neckcloth_02 phys_neckcloth_01 0 0.5 0.4
        leg_front_l_01 spine_02     0.1 0.66 0.3
        leg_front_l_02 leg_front_l_01 0.1 0.53 0.35
        leg_front_l_03 leg_front_l_02 0.1 0.39 0.25
        leg_front_l_04 leg_front_l_03 0.1 0.04 0.28
        leg_front_r_01 spine_02     -0.1 0.66 0.3
        leg_front_r_02 leg_front_r_01 -0.1 0.53 0.35
        leg_front_r_03 leg_front_r_02 -0.1 0.39 0.25
        leg_front_r_04 leg_front_r_03 -0.1 0.04 0.28
        leg_back_l_01 pelvis        0.1 0.57 -0.4
        leg_back_l_02 leg_back_l_01 0.1 0.37 -0.3
        leg_back_l_03 leg_back_l_02 0.1 0.17 -0.5
        leg_back_l_04 leg_back_l_03 0.1 0.04 -0.45
        leg_back_r_01 pelvis        -0.1 0.57 -0.4
        leg_back_r_02 leg_back_r_01 -0.1 0.37 -0.3
        leg_back_r_03 leg_back_r_02 -0.1 0.17 -0.5
        leg_back_r_04 leg_back_r_03 -0.1 0.04 -0.45
        tail_01       pelvis        0 0.6 -0.5
        tail_02       tail_01       0 0.6 -0.7
    ";

    #[test]
    fn a_dogs_front_legs_take_the_arm_parts() {
        let skel = rig(HOUND);
        let body = read(&skel);
        assert!(body.four_legged);
        let parts: Vec<_> = body.limbs.iter().map(|l| (l.part, l.joints.len(), l.stands)).collect();
        assert_eq!(parts, [(LeftArm, 4, true), (RightArm, 4, true), (LeftLeg, 4, true), (RightLeg, 4, true)]);
        assert_eq!(part(&skel, "ear_l"), Head);
        assert_eq!(part(&skel, "phys_neckcloth_02"), Other);
        assert_eq!(part(&skel, "tail_02"), Tail);
        assert_eq!(body.hub, skel.find_bone_by_name("pelvis"));
    }

    #[test]
    fn front_and_back_are_told_apart_without_names_for_them() {
        let names = HOUND.replace("leg_front_l", "leg_l1").replace("leg_front_r", "leg_r1").replace("leg_back_l", "leg_l2").replace("leg_back_r", "leg_r2");
        let skel = rig(&names);
        assert!(read(&skel).four_legged);
        assert_eq!((part(&skel, "leg_l1_03"), part(&skel, "leg_r2_03")), (LeftArm, RightLeg));
    }

    #[test]
    fn a_spiders_eight_legs_meet_at_its_body() {
        let mut lines = String::from("root - 0 0 0\nbody root 0 0.4 0\nhead body 0 0.4 0.3\n");
        for (side, x) in [("l", 1.0), ("r", -1.0)] {
            for leg in 1..=4 {
                let z = 0.4 - 0.2 * leg as f32;
                lines += &format!("leg_{side}{leg}_01 body {} 0.4 {z}\n", 0.2 * x);
                lines += &format!("leg_{side}{leg}_02 leg_{side}{leg}_01 {} 0.7 {z}\n", 0.5 * x);
                lines += &format!("leg_{side}{leg}_03 leg_{side}{leg}_02 {} 0.15 {z}\n", 0.9 * x);
            }
        }
        let skel = rig(&lines);
        let body = read(&skel);
        assert_eq!((body.limbs.len(), body.four_legged, body.hub), (8, false, Some(1)));
        assert_eq!(body.limbs.iter().filter(|l| l.part == LeftLeg).count(), 4);
    }

    #[test]
    fn legs_without_names_are_read_off_the_shape() {
        // The names of a machine-made rig, where "Left" even sits on the right.
        let skel = rig("
            bone_0        -           0 0.9 0
            bone_1        bone_0      0 0.95 0.4
            bone_2        bone_1      0 1.2 0.6
            bone_3        bone_2      0 1.4 0.8
            bone_9        bone_1      0.15 0.8 0.4
            bone_10       bone_9      0.15 0.45 0.4
            bone_11       bone_10     0.15 0.05 0.4
            0_Right_Limb_0 bone_1     -0.15 0.8 0.4
            0_Right_Limb_1 0_Right_Limb_0 -0.15 0.45 0.4
            0_Right_Limb_2 0_Right_Limb_1 -0.15 0.05 0.4
            1_Left_Limb_0 bone_0      0.15 0.8 -0.4
            1_Left_Limb_1 1_Left_Limb_0 0.15 0.45 -0.4
            1_Left_Limb_2 1_Left_Limb_1 0.15 0.05 -0.4
            0_Left_Limb_0 bone_0      -0.15 0.8 -0.4
            0_Left_Limb_1 0_Left_Limb_0 -0.15 0.45 -0.4
            0_Left_Limb_2 0_Left_Limb_1 -0.15 0.05 -0.4
            bone_16       bone_0      0 0.8 -0.5
            1_Right_Limb_0 bone_16    0 0.6 -0.6
            1_Right_Limb_1 1_Right_Limb_0 0 0.1 -0.7
        ");
        let body = read(&skel);
        assert!(body.four_legged);
        assert_eq!(part(&skel, "0_Left_Limb_2"), RightLeg);
        assert_eq!(part(&skel, "bone_11"), LeftArm);
        assert_eq!(part(&skel, "1_Right_Limb_1"), Torso);
        assert_eq!(body.hub, Some(0));
        let twin = |name: &str| body.mirror[skel.find_bone_by_name(name).unwrap()];
        assert_eq!(twin("0_Left_Limb_2"), skel.find_bone_by_name("1_Left_Limb_2"));
        assert_eq!(twin("bone_10"), skel.find_bone_by_name("0_Right_Limb_1"));
    }

    #[test]
    fn twins_are_found_by_name_and_by_place() {
        let skel = rig("
            root      -      0 0 0
            hips      root   0 1 0
            leg_l1_01 hips   0.1 0.9 0
            leg_r1_01 hips   -0.1 0.9 0
            neckL_01  hips   0.2 1.5 0
            neckR_01  hips   -0.2 1.5 0
            leftear   hips   0.1 1.7 0
            rightear  hips   -0.1 1.7 0
            FL_Hoof   hips   0.1 0 0.5
            FR_Hoof   hips   -0.1 0 0.5
            spike_01  hips   0.3 1.2 -0.2
            spike_02  hips   -0.3 1.2 -0.2
            spike_03  hips   0.3 1.2 -0.8
        ");
        let twin = |name: &str| read(&skel).mirror[skel.find_bone_by_name(name).unwrap()].map(|m| skel.bones[m].name.clone());
        for (a, b) in [("leg_l1_01", "leg_r1_01"), ("neckL_01", "neckR_01"), ("leftear", "rightear"), ("FL_Hoof", "FR_Hoof"), ("spike_01", "spike_02")] {
            assert_eq!((twin(a).as_deref(), twin(b).as_deref()), (Some(b), Some(a)));
        }
        assert_eq!((twin("hips"), twin("spike_03")), (None, None));
    }

    #[test]
    fn a_leg_keeps_its_unnamed_joint_and_its_hoof() {
        let skel = rig("
            Hips        -          0 1 0
            L_Thigh     Hips       0.1 0.9 0
            L_Calf      L_Thigh    0.1 0.6 0.1
            L_HorseLink L_Calf     0.1 0.3 -0.1
            L_Foot      L_HorseLink 0.1 0.05 0
            R_Arm       Hips       -0.1 0.9 0.8
            R_ForeArm   R_Arm      -0.1 0.5 0.8
            R_Hoof      R_ForeArm  -0.1 0.05 0.8
        ");
        assert_eq!(
            limb_names(&skel),
            [(LeftLeg, vec!["L_Thigh", "L_Calf", "L_HorseLink", "L_Foot"]), (RightArm, vec!["R_Arm", "R_ForeArm", "R_Hoof"])]
        );
        assert!(read(&skel).limbs.iter().all(|l| l.stands));
    }

    #[test]
    fn a_body_under_a_bone_named_after_a_prop_is_still_read() {
        let mut skel = crate::ik::tests::humanoid_skeleton();
        skel.bones[0].name = "SwordKnight_Armature".into();
        assert_eq!(read(&skel).limbs.len(), 4);
    }

    #[test]
    fn a_ghosts_arms_are_not_taken_for_legs() {
        let skel = rig("
            root       -          0 0 0
            spine_01   root       0 1 0
            upperarm_l spine_01   0.2 1 0
            lowerarm_l upperarm_l 0.3 0.6 0
            hand_l     lowerarm_l 0.3 0.1 0
            upperarm_r spine_01   -0.2 1 0
            lowerarm_r upperarm_r -0.3 0.6 0
            hand_r     lowerarm_r -0.3 0.1 0
        ");
        assert!(read(&skel).limbs.iter().all(|l| !is_leg_part(l.part)));
    }

    /// (shown, all) bones of a model at rest, and checks what every model must keep.
    fn check_mask(name: &str, skel: &Skeleton) -> (usize, usize) {
        let body = read_body(skel);
        let none = BTreeMap::new();
        let mask = visible_bones_mask(skel, &body, &none, false, &[]);
        let shown = mask.iter().filter(|&&v| v).count();
        for (b, bone) in skel.bones.iter().enumerate() {
            if is_twist_name(&bone.name) {
                assert!(!mask[b], "{name}: twist bone {} shows", bone.name);
            }
            // A line from a shown bone reaches a shown bone above it, across hidden ones.
            if let Some(p) = visible_parent_bone(skel, b, &mask) {
                assert!(mask[p] && is_strict_descendant(skel, b, p), "{name}: {} -> {}", bone.name, skel.bones[p].name);
            }
        }
        assert!(visible_bones_mask(skel, &body, &none, true, &[]).iter().all(|&v| v));
        // A cloth bone the user marks as main shows; set back to automatic it hides again.
        if let Some(cloth) = (0..skel.bones.len()).find(|&b| body.hangs[b] && !mask[b]) {
            let cloth_name = skel.bones[cloth].name.clone();
            let main = BTreeMap::from([(cloth_name.clone(), true)]);
            assert!(visible_bones_mask(skel, &body, &main, false, &[])[cloth]);
            assert!(is_main_joint_effective(skel, &body, cloth, &main));
            assert!(!visible_bones_mask(skel, &body, &none, false, &[])[cloth]);
            // And a main joint marked as a helper hides.
            let shown_main = (0..skel.bones.len()).find(|&b| mask[b]).unwrap();
            let aux = BTreeMap::from([(skel.bones[shown_main].name.clone(), false)]);
            assert!(!visible_bones_mask(skel, &body, &aux, false, &[])[shown_main]);
            eprintln!("{name}: cloth {cloth_name} shown as main by hand, hidden again on auto");
        }
        // Picking a hand shows its fingers and what it holds, not the other hand's.
        for (side, other) in [("Hand_R", "Hand_L"), ("Hand_L", "Hand_R")] {
            let (Some(h), Some(o)) = (crate::motion_ops::bone_for_role(skel, side), crate::motion_ops::bone_for_role(skel, other)) else { continue };
            let under = |hand: usize| (0..skel.bones.len()).filter(move |&b| is_strict_descendant(skel, b, hand));
            let fingers: Vec<usize> = under(h).collect();
            if fingers.is_empty() {
                continue;
            }
            assert!(fingers.iter().any(|&f| !mask[f]), "{name}: {side} fingers show before the hand is picked");
            let picked = visible_bones_mask(skel, &body, &none, false, &[h]);
            assert!(fingers.iter().all(|&f| picked[f]));
            assert!(under(o).filter(|&b| !mask[b]).all(|b| !picked[b]), "{name}: picking {side} showed {other}'s fingers");
            // Picking one finger keeps the rest of that hand shown.
            let one = visible_bones_mask(skel, &body, &none, false, &[fingers[fingers.len() - 1]]);
            assert!(fingers.iter().all(|&f| one[f]));
            eprintln!("{name}: picking {side} shows its {} bones below", fingers.len());
        }
        eprintln!("{name}: {shown} of {} bones shown at rest", skel.bones.len());
        (shown, skel.bones.len())
    }

    #[test]
    fn helper_bones_hide_until_their_hand_is_picked() {
        let skel = rig("
            pelvis     -          0 1.0 0
            spine      pelvis     0 1.3 0
            head       spine      0 1.7 0
            clavicle_l spine      0.1 1.5 0
            upperarm_l clavicle_l 0.2 1.5 0
            lowerarm_twist_01_l upperarm_l 0.35 1.5 0
            lowerarm_l upperarm_l 0.45 1.5 0
            hand_l     lowerarm_l 0.7 1.5 0
            index_01_l hand_l     0.8 1.5 0
            clavicle_r spine      -0.1 1.5 0
            upperarm_r clavicle_r -0.2 1.5 0
            lowerarm_r upperarm_r -0.45 1.5 0
            hand_r     lowerarm_r -0.7 1.5 0
            index_01_r hand_r     -0.8 1.5 0
            weapon_r   hand_r     -0.75 1.4 0
            thigh_l    pelvis     0.1 0.95 0
            calf_l     thigh_l    0.1 0.5 0.02
            foot_l     calf_l     0.1 0.1 0
            thigh_r    pelvis     -0.1 0.95 0
            calf_r     thigh_r    -0.1 0.5 0.02
            foot_r     calf_r     -0.1 0.1 0
            skirt_01   pelvis     0 0.9 0.1
        ");
        let (shown, all) = check_mask("synthetic", &skel);
        assert!(shown < all);
        let i = |n: &str| skel.find_bone_by_name(n).unwrap();
        let body = read_body(&skel);
        let mask = visible_bones_mask(&skel, &body, &BTreeMap::new(), false, &[i("hand_r")]);
        assert!(mask[i("weapon_r")] && mask[i("index_01_r")] && !mask[i("index_01_l")]);
        // The forearm's line goes to the upper arm; the pelvis has none above it.
        assert_eq!(visible_parent_bone(&skel, i("lowerarm_l"), &mask), Some(i("upperarm_l")));
        assert_eq!(visible_parent_bone(&skel, i("pelvis"), &mask), None);

        // No limbs found: everything shows, or there would be nothing left to pick.
        let blob = rig("
            root  -    0 0 0
            a     root 0 1 0
            b     a    0 2 0
        ");
        let blob_body = read_body(&blob);
        assert!(blob_body.limbs.is_empty());
        assert!(visible_bones_mask(&blob, &blob_body, &BTreeMap::new(), false, &[]).iter().all(|&v| v));

        for path in [
            r"C:\Users\jin\Documents\DoM_SourceArt\Monster\D1_Knight_v3\out\SK_DOM_KnightV3.fbx",
            r"C:\Users\jin\Documents\DoM_SourceArt\Monster\D1_Hound_v2\out\SK_DOM_HoundV2.fbx",
        ] {
            if !std::path::Path::new(path).exists() {
                eprintln!("skipped: {path} is not on this machine");
                continue;
            }
            let model = crate::io::load_model(std::path::Path::new(path)).unwrap();
            let (shown, all) = check_mask(path, &model.skeleton);
            assert!(shown < all && shown >= 10, "{path}: {shown} of {all}");
        }
    }
}
