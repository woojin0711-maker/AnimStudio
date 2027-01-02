//! Read evaluated transforms in the character's initial coordinate system.
//! No baking, solving or mutation of the source. Lengths are converted once.
use super::*;
use crate::{
    ik::BodyPartGroup as Part,
    motion_ops::{bone_for_role, PropTrack},
    motion_style::Request,
    physics::{BodyCollider, CollisionSolver, SelfCollisionConfig},
    pose_tools::compute_com_and_support,
};
use glam::Mat4;

#[derive(Default, Clone)]
pub(super) struct Side {
    pub hand: Option<Vec3>,
    pub hand_rotation: Option<Quat>,
    pub knee: f32,
    pub thigh: f32,
    pub thigh_rotation: Quat,
    pub elbow: f32,
    pub swing: f32,
    pub ankle: Vec3,
    pub ball: Option<Vec3>,
    pub sole: Option<f32>,
    pub arm: Quat,
    pub clavicle: Option<Quat>,
    pub occupied: bool,
    pub support: Option<Vec3>,
}
impl Side {
    pub fn planted(&self) -> bool {
        self.sole.is_some_and(|y| y <= 0.03)
    }
}
#[derive(Default, Clone)]
pub(super) struct Frame {
    pub t: f32,
    pub hip: Vec3,
    pub root: Vec3,
    pub chest: Quat,
    pub turn: f32,
    pub torso_yaw: f32,
    pub x_factor: Option<f32>,
    pub pelvis_yaw: Option<f32>,
    pub measured_spine: bool,
    pub tip_world: Option<Vec3>,
    // Left/right remain separate so a segment can choose either hand without
    // differentiating across a handoff.
    pub dual_tips: Option<[Option<Vec3>; 2]>,
    pub weapon_axis: Option<Vec3>,
    pub shoulder_height: Option<f32>,
    pub gaze_change: bool,
    pub pelvis_rotation: Quat,
    pub chest_rotation: Option<Quat>,
    pub secondary: Option<(Quat,Quat)>,
    pub head_ray: Option<(Vec3,Vec3)>,
    pub target: Option<Vec3>,
    pub com: Vec3,
    pub support_center: Option<Vec3>,
    // Ordered as policy::GROUND_CONTACT_PARTS. Distances in metres.
    pub ground: [Option<f32>;12],
    pub width: f32,
    pub facing_width: f32,
    pub side: [Side; 2],
    pub pose_deg: f32,
    pub body_floor_m: Option<f32>,
}

#[derive(Default)]
pub(super) struct Samples {
    pub gaze_forward: Option<Vec3>,
    pub rows: BTreeMap<&'static str, Vec<(usize, f32)>>,
    pub frames: Vec<Frame>,
    pub hip_width: f32,
    pub giant: bool,
    pub leg_length: f32,
    pub lateral: Vec3,
    pub ground_velocity: Vec3,
    pub duration: f32,
    pub fps: f32,
    pub steps: Vec<usize>,
    pub limbs: usize,
    pub animal: bool,
    pub armless: bool,
    pub rig: &'static str,
    pub visibility: Value,
    pub weapon: Option<&'static str>,
    pub prop_indices: Vec<usize>,
    pub offhand_observed: bool,
    pub surface: Option<Vec<Value>>,
    pub knees: [Vec<(f32, f32)>; 2],
    pub auxiliary_bones: Vec<Value>,
    pub embedded_weapons: Vec<Value>,
    pub collision: Option<(usize, String, String)>,
    pub height: f32,
}
/// Wings beat within this time, or they are not what keeps the body up.
const WING_BEAT_S: f32 = 1.;
impl Samples {
    pub fn push(&mut self, id: &'static str, i: usize, v: f32) {
        if v.is_finite() {
            self.rows.entry(id).or_default().push((i, v));
        }
    }
    pub fn max(&self, id: &str) -> Option<f32> {
        self.rows.get(id)?.iter().map(|x| x.1).reduce(f32::max)
    }
    pub fn min(&self, id: &str) -> Option<f32> {
        self.rows.get(id)?.iter().map(|x| x.1).reduce(f32::min)
    }
    pub fn mean(&self, id: &str) -> Option<f32> {
        let v = self.rows.get(id)?;
        Some(v.iter().map(|x| x.1).sum::<f32>() / v.len() as f32)
    }
}
fn flat(p: Vec3) -> Vec3 {
    p.with_y(0.)
}
fn angle(a: Vec3, b: Vec3) -> f32 {
    a.angle_between(b).to_degrees()
}
fn bend(a: Vec3, b: Vec3, c: Vec3) -> f32 {
    angle(b - a, c - b)
}
fn span(v: &[f32]) -> f32 {
    v.iter().copied().fold(f32::NEG_INFINITY, f32::max)
        - v.iter().copied().fold(f32::INFINITY, f32::min)
}
fn rot(m: Mat4) -> Quat {
    m.to_scale_rotation_translation().1
}
fn pos(m: Mat4) -> Vec3 {
    m.w_axis.truncate()
}
fn wrap(v: f32) -> f32 {
    (v + 180.).rem_euclid(360.) - 180.
}
fn left(p: Part) -> bool {
    matches!(p, Part::LeftLeg | Part::LeftArm)
}
fn pct(v: usize, n: usize) -> f32 {
    100. * v as f32 / n.max(1) as f32
}

// This reading is confined to review. Do not change IK, retargeting or authored keys.
pub(super) struct ReviewRig {
    pub kind: &'static str,
    hub: Option<usize>,
    pub(super) feet: Vec<crate::limbs::Limb>,
    compact: bool,
    /// Has no leg at all: a plant, a carpet, a bust. `kind` stays `human`, since a pair of arms on its own is read that way.
    pub legless: bool,
    /// Walks on two legs and was built without an arm: a bell on boots. `kind` stays `human` for its legs.
    pub armless: bool,
}
impl ReviewRig {
    /// Read as the caller asks, when the skeleton bears it out. A rig with legs is never `nonhuman`.
    pub fn asked(mut self, s: &crate::skeleton::Skeleton, rig: Option<&str>) -> Self {
        if crate::motion_style::review_family(rig) == "nonhuman" && self.legless {
            self.kind = "nonhuman";
            self.hub = self.hub.or_else(|| crate::pose_tools::find_pelvis_or_root_bone(s));
        }
        self
    }
}

/// The point a target is measured from. A legless creature without a pelvis is measured from its root,
/// a machine from its hull.
pub(super) fn body_center(s: &crate::skeleton::Skeleton) -> Option<usize> {
    bone_for_role(s, "Hips").or(read_body(s).hub).or_else(|| {
        let rig = review_rig(s);
        if rig.kind != "human" { rig.hub } else { crate::pose_tools::find_pelvis_or_root_bone(s).filter(|_| rig.legless) }
    })
}

/// The tips of both wings, left first, and the bone that carries both of them.
pub(super) fn wing_tips(s: &crate::skeleton::Skeleton, bind: &[Mat4]) -> Option<([usize; 2], usize)> {
    use crate::ik::{detect_side_from_tokens, has_any_token, tokenize_bone_name, BoneSide};
    let names: Vec<_> = s.bones.iter().map(|b| tokenize_bone_name(&b.name)).collect();
    let far = |side: BoneSide, from: Vec3| (0..s.bones.len())
        .filter(|&b| has_any_token(&names[b], &["wing"]) && detect_side_from_tokens(&names[b]) == Some(side))
        .max_by(|&a, &b| pos(bind[a]).distance(from).total_cmp(&pos(bind[b]).distance(from)));
    let first = |side| (0..s.bones.len()).find(|&b| has_any_token(&names[b], &["wing"]) && detect_side_from_tokens(&names[b]) == Some(side));
    let (l, r) = (first(BoneSide::Left)?, first(BoneSide::Right)?);
    let carrier = std::iter::successors(s.bones[l].parent, |&b| s.bones[b].parent).find(|&b| crate::anatomy::under(s, r, b))?;
    let from = pos(bind[carrier]);
    Some(([far(BoneSide::Left, from)?, far(BoneSide::Right, from)?], carrier))
}

/// Two legs and nothing that could be an arm: no bone is named after one, and none outside the legs rests as far out
/// as the hips, so an arm under a name nobody knows still counts as one.
fn armless(s: &crate::skeleton::Skeleton, body: &crate::limbs::Body, feet: &[crate::limbs::Limb]) -> bool {
    use crate::ik::{is_arm_tokens, tokenize_bone_name};
    let [a, b] = feet else { return false };
    let bind = s.compute_world_matrices(&s.rest_pose());
    let (l, r) = (pos(bind[a.joints[0]]), pos(bind[b.joints[0]]));
    let (middle, across, half) = ((l + r) / 2., (l - r).normalize_or_zero(), l.distance(r) / 2.);
    half > 1e-6
        && !body.parts.contains(&Part::Fingers)
        && s.bones.iter().enumerate().all(|(i, bone)| {
            [a, b].iter().any(|leg| crate::anatomy::under(s, i, leg.joints[0]))
                || (!is_arm_tokens(&tokenize_bone_name(&bone.name)) && (pos(bind[i]) - middle).dot(across).abs() < half)
        })
}

/// Can this part of a creature stab? A sting, a horn or a leg grows out of the body. The body itself and the head only ram.
// shortcut: goes by the name and the place of the bone. How sharp its skin is, no one measures; do so if a blunt feeler gets by.
pub(super) fn can_sting(s: &crate::skeleton::Skeleton, bone: usize) -> bool {
    use crate::ik::{detect_side_from_tokens, is_head_tokens, is_torso_tokens, tokenize_bone_name};
    let name = tokenize_bone_name(&s.bones[bone].name);
    !is_head_tokens(&name) && !is_torso_tokens(&name, detect_side_from_tokens(&name))
        && body_center(s).is_none_or(|hub| !crate::anatomy::under(s, hub, bone))
}

/// A bone named after a leg, on either side or none.
pub(super) fn leg_bone(s: &crate::skeleton::Skeleton) -> Option<&str> {
    use crate::ik::{detect_side_from_tokens, has_any_token, is_leg_tokens, tokenize_bone_name};
    s.bones.iter().map(|b| b.name.as_str()).find(|n| {
        let t = tokenize_bone_name(n);
        // An empty `ik_foot_l` comes with every Unreal skeleton, legs or not.
        !has_any_token(&t, &["ik"]) && (is_leg_tokens(&t, detect_side_from_tokens(&t)) || has_any_token(&t, &["femur", "tibia", "hoof", "paw", "thighs", "legs", "feet"]))
    })
}

pub(super) fn review_rig(s: &crate::skeleton::Skeleton) -> ReviewRig {
    use crate::ik::{detect_side_from_tokens, has_any_token, tokenize_bone_name, BoneSide};
    let body = read_body(s);
    let mut feet: Vec<_> = body.feet().cloned().collect();
    let names: Vec<_> = s
        .bones
        .iter()
        .map(|b| tokenize_bone_name(&b.name))
        .collect();
    let has = |i: usize, keys: &[&str]| has_any_token(&names[i], keys);
    let side = |i: usize| detect_side_from_tokens(&names[i]);
    let machine = (0..names.len()).find(|&i| {
        has(i, &["body", "chassis", "fuselage"])
            && s.bones[i]
                .parent
                .is_none_or(|p| s.bones[p].parent.is_none() || has(p, &["root", "armature"]))
    });
    let hub = machine.or(body.hub);
    let mut compact = false;
    // Some mechanical legs consist of two bones branching from the chassis.
    // The generic limb reader can pair two branches across the chassis.
    if let Some(h) = machine.filter(|_| feet.len() < 4) {
        let mut legs = vec![];
        for (i, b) in s.bones.iter().enumerate() {
            if b.parent != Some(h) || !has(i, &["leg"]) {
                continue;
            }
            let part = match side(i) {
                Some(BoneSide::Left) => Part::LeftLeg,
                Some(BoneSide::Right) => Part::RightLeg,
                None => continue,
            };
            let Some(j) = s
                .bones
                .iter()
                .enumerate()
                .position(|(j, c)| c.parent == Some(i) && has(j, &["leg", "foot"]))
            else {
                continue;
            };
            if s.bones.iter().any(|c| c.parent == Some(j)) {
                continue;
            }
            legs.push(crate::limbs::Limb {
                part,
                carrier: None,
                joints: vec![h, i, j],
                tip: None,
                stands: true,
                folds: vec![],
            });
        }
        if legs.len() >= 4 && legs.iter().filter(|l| left(l.part)).count() * 2 == legs.len() {
            feet = legs;
            compact = true;
        }
    }
    // Vines and the corners of a carpet reach the floor on both sides too. Only where nothing else speaks of a leg or an arm.
    const HANGING: &[&str] = &["vine", "branch", "twig", "leaf", "stem", "petal", "tendril", "fringe", "corner", "carpet", "rug"];
    let limbless = leg_bone(s).is_none() && !names.iter().any(|t| crate::ik::is_arm_tokens(t));
    if limbless && !feet.is_empty() && feet.iter().all(|l| l.joints.iter().all(|&b| has(b, HANGING))) {
        feet.clear();
    }
    let wings = [BoneSide::Left, BoneSide::Right]
        .into_iter()
        .all(|k| (0..names.len()).any(|i| has(i, &["wing"]) && side(i) == Some(k)));
    let fingers = body.parts.contains(&Part::Fingers);
    let propulsion = (0..names.len()).any(|i| has(i, &["prop", "propeller", "rotor", "thruster"]));
    let kind = if feet.len() > 4 && !fingers {
        "multiped"
    } else if (body.four_legged && !feet.is_empty()) || compact {
        "quadruped"
    } else if wings && !fingers && feet.len() == 2 {
        "winged"
    } else if machine.is_some() && propulsion && feet.is_empty() && !fingers {
        "flying"
    } else {
        "human"
    };
    ReviewRig {
        kind,
        hub: if kind == "human" { body.hub } else { hub },
        legless: kind == "human" && feet.is_empty() && leg_bone(s).is_none(),
        armless: kind == "human" && armless(s, &body, &feet),
        feet,
        compact,
    }
}

// A named socket alone is not a weapon. Track only actual skinned geometry,
// including descendants, using every influence for blended vertices.
struct SkinnedGroup<'a> {
    bone: usize,
    vertices: Vec<&'a crate::mesh::SkinnedVertex>,
    minimum: f32,
    frame: usize,
    below: usize,
}

// Separate from the foot and weapon tolerances. Used for both verdict and frame count.
pub(super) const AUXILIARY_FLOOR_CM: f32 = 0.05;
const AUXILIARY_WEIGHT: f32 = 0.25;

impl SkinnedGroup<'_> {
    fn sample(
        &mut self,
        skin: &[Mat4],
        unit: f32,
        floor: f32,
        tolerance_cm: f32,
        frame: usize,
    ) -> Result<f32, String> {
        let mut y = f32::INFINITY;
        for v in &self.vertices {
            let point = Vec3::from(v.position);
            let mut height = 0.;
            for k in 0..4 {
                if v.weights[k] > 0. {
                    let matrix = skin
                        .get(v.joints[k] as usize)
                        .ok_or("스킨의 본 연결을 확인하세요.")?;
                    height += matrix.transform_point3(point).y * v.weights[k];
                }
            }
            if !height.is_finite() {
                return Err("스킨의 정점 위치를 계산할 수 없습니다.".into());
            }
            y = y.min(height);
        }
        let clearance = (y * unit - floor) * 100.;
        if clearance < self.minimum {
            self.minimum = clearance;
            self.frame = frame;
        }
        self.below += usize::from(clearance < -tolerance_cm);
        Ok(clearance)
    }
}

// A belt or cloth socket may be the first child and point outside the body.
// Fit the automatic review capsule across the hip joints instead. Sample
// thickness at hip height so a skirt below the legs cannot set its radius.
fn hip_capsule(col: &mut BodyCollider, bind: Mat4, hips: [Vec3; 2], points: &[Vec3]) {
    let [left, right] = hips;
    let width = left.distance(right);
    if width < 1e-6 { return; }
    let across = (right - left) / width;
    let mid = (left + right) * 0.5;
    let inv = bind.inverse();
    let mut radii: Vec<_> = points.iter().filter_map(|&p| {
        let delta = bind.transform_point3(p) - mid;
        let along = delta.dot(across);
        if along.abs() > width * 0.5 || delta.y.abs() > width * 0.25 { return None; }
        let radius = (delta - across * along).length();
        (radius.is_finite() && radius > 0.).then_some(radius)
    }).collect();
    if radii.len() < 8 { return; }
    radii.sort_by(f32::total_cmp);
    // Same percentile as the automatic skin capsule.
    col.radius = radii[(radii.len()-1)*60/100];
    col.offset = inv.transform_point3(left);
    col.end_offset = inv.transform_point3(right);
}

#[test]
fn equipment_cannot_set_the_hip_axis_or_skirt_thickness() {
    let mut col = BodyCollider { bone_index: 0, enabled: true, radius: 0.3,
        offset: Vec3::ZERO, end_offset: Vec3::Y };
    let mut points = vec![Vec3::Z * 0.13; 12];
    points.extend([Vec3::NEG_Y * 0.5; 32]);
    let hips = [-Vec3::X * 0.1, Vec3::X * 0.1];
    hip_capsule(&mut col, Mat4::IDENTITY, hips, &points);
    assert_eq!(col.radius, 0.13);
    assert_eq!([col.offset, col.end_offset], hips);
}

pub(super) fn floor_level(hull: f32, skin: f32, core: Option<f32>) -> f32 {
    hull.min(core.map_or(skin, |level| skin.max(level)))
}

#[test]
fn scaled_hip_keeps_world_radius_and_local_endpoints() {
    let mut col = BodyCollider { bone_index: 0, enabled: true, radius: 0.3, offset: Vec3::ZERO, end_offset: Vec3::Y };
    hip_capsule(&mut col, Mat4::from_scale(Vec3::splat(0.01)), [-Vec3::X*0.1,Vec3::X*0.1], &[Vec3::Z*13.;12]);
    assert!((col.radius-0.13).abs()<1e-5 && (col.end_offset.x-10.).abs()<1e-5);
}

#[test]
fn armored_body_chains_are_not_attachments() {
    for n in ["Armor_Chest", "LegArmor", "armor_rig"] { assert!(!accessory(n)); }
    for n in ["L_Armor_Plate", "pauldron_r"] { assert!(accessory(n)); }
}

// Separate from anatomical collision and weapon rules. Names identify
// attachment roots, never a subset of the weights used for skinning.
fn auxiliary(name: &str) -> bool {
    let n = name.rsplit([':', '|']).next().unwrap_or_default().to_ascii_lowercase();
    // A helper on a joint is not an attachment. Explicit cloth/chain names still win.
    let joint_helper = ["foot", "toe", "ball", "knee", "ankle", "calf", "thigh", "hip",
        "leg", "arm", "hand", "elbow", "wrist", "shoulder", "spine", "neck", "head"]
        .iter().any(|part| n.contains(part));
    (n.contains("helper") && !joint_helper) ||
    ["[sim]", "phys_", "chain", "cape", "cloak", "mantle", "cloth", "skirt", "scarf", "coat",
     "hair", "ribbon", "tassel", "aux_", "accessory", "pauldron", "armor_plate",
     "망토", "치마", "머리카락", "보조"].iter().any(|token| n.contains(token))
}

#[test]
fn auxiliary_names_keep_weapons_and_feet_separate() {
    for name in ["rig:Phys_Cape_l_04", "phys_chain", "chain_a_l_01", "chain_b_r_02", "cloth", "망토", "Aux_L"] {
        assert!(auxiliary(name));
    }
    for name in ["Weapon_R", "Foot_Target", "thigh_l", "foot_helper", "rig:knee_helper_r"] { assert!(!auxiliary(name)); }
}

fn body_skin(model: &Model) -> Vec<bool> {
    let mut weighted = vec![false; model.skeleton.bones.len()];
    for v in model.primitives.iter().flat_map(|p| &p.vertices) {
        for (&j, &w) in v.joints.iter().zip(&v.weights) {
            if w.is_finite() && w > 0. {
                if let Some(slot) = weighted.get_mut(j as usize) { *slot = true; }
            }
        }
    }
    let mut auxiliary = vec![false; weighted.len()];
    for (i, b) in model.skeleton.bones.iter().enumerate() {
        auxiliary[i] = b.parent.is_some_and(|p| auxiliary[p]) || accessory(&b.name);
        // A second knee/elbow landmark beside the actual chain should not
        // contribute an extra, often spherical, automatic limb capsule.
        let marker = b.name.to_ascii_lowercase();
        let terminal = !model.skeleton.bones.iter().any(|child| child.parent == Some(i));
        let duplicate = terminal && ["knee", "elbow", "shoulder", "hip"].iter().any(|part| marker.ends_with(part))
            && b.parent.is_some_and(|p| model.skeleton.bones.iter().enumerate().any(|(j, bone)| {
                j != i && bone.parent == Some(p) && bone.rest_local.translation.distance(b.rest_local.translation)
                    < b.rest_local.translation.length() * 0.2
                    && model.skeleton.bones.iter().any(|child| child.parent == Some(j))
            }));
        weighted[i] &= !auxiliary[i] && !duplicate;
    }
    weighted
}

fn accessory(name: &str) -> bool {
    let n = name.rsplit([':', '|']).next().unwrap_or_default().to_ascii_lowercase();
    ["[sim]", "weapon", "wepon", "wpn", "target", "socket", "mantle", "cape",
     "cloak", "cloth", "equipment", "skirt", "armor_plate", "pauldron", "망토", "소켓", "무기"]
        .iter().any(|token| n.contains(token))
}

#[test]
fn auxiliary_skin_is_not_an_anatomical_capsule() {
    for n in ["[Sim]_Body", "R_Weapon01", "Foot_Target", "망토", "handSocket", "Mantle"] {
        assert!(accessory(n));
    }
    assert!(!accessory("mixamorig:LeftForeArm"));
}

fn embedded_weapons(model: &Model) -> Vec<SkinnedGroup<'_>> {
    skinned_below(model, 0., |i| {
        let name = model.skeleton.bones[i].name.rsplit([':', '|']).next().unwrap_or_default().to_ascii_lowercase();
        name.starts_with("weapon") || name.starts_with("wpn_")
    })
}

/// The skin that hangs from each topmost bone for which `starts` holds.
fn skinned_below(model: &Model, min_weight: f32, starts: impl Fn(usize) -> bool) -> Vec<SkinnedGroup<'_>> {
    let bones = &model.skeleton.bones;
    let mut owner = vec![None; bones.len()];
    for (i, bone) in bones.iter().enumerate() {
        let parent = bone.parent.and_then(|p| owner[p]);
        owner[i] = parent.or_else(|| starts(i).then_some(i));
    }
    if owner.iter().all(Option::is_none) {
        return Vec::new();
    }
    let mut groups = BTreeMap::new();
    for v in model.primitives.iter().flat_map(|p| &p.vertices) {
        // Sum across all matching roots before choosing the strongest for reporting.
        // The position still uses all four influences, including the body.
        let influences = (0..4).filter(|&k| v.weights[k] > 0.).filter_map(|k| {
            Some((owner.get(v.joints[k] as usize).copied().flatten()?, v.weights[k]))
        });
        if influences.clone().map(|(_, w)| w).sum::<f32>() < min_weight { continue; }
        let bone = influences.max_by(|a, b| a.1.total_cmp(&b.1)).map(|(bone, _)| bone);
        if let Some(bone) = bone {
            groups
                .entry(bone)
                .or_insert_with(|| SkinnedGroup {
                    bone,
                    vertices: Vec::new(),
                    minimum: f32::INFINITY,
                    frame: 0,
                    below: 0,
                })
                .vertices
                .push(v);
        }
    }
    groups.into_values().collect()
}

// Some skinned weapons expose two authored shaft endpoints below the
// hand socket: `_a` is the butt or stock, `_b` the tip or muzzle.
// Never treat an empty helper bone or a worn prop as a grip.
fn shaft(model: &Model, weapons: &[SkinnedGroup<'_>]) -> Option<Weapon> {
    let s = &model.skeleton;
    let (right, left) = crate::motion_ops::find_hand_pair(s)?;
    weapons.iter().find_map(|w| {
        let bone = w.bone;
        if ![right, left].iter().any(|&h| crate::anatomy::under(s, bone, h)) {
            return None;
        }
        authored_ends(s, bone)
    })
}

fn authored_ends(s: &crate::skeleton::Skeleton, bone: usize) -> Option<Weapon> {
    let end = |suffix: &str| {
        let name = format!("{}{suffix}", s.bones[bone].name);
        s.bones.iter().find(|b| b.parent == Some(bone) && b.name.eq_ignore_ascii_case(&name))
            .map(|b| b.rest_local.translation)
    };
    let (butt, tip) = (end("_a")?, end("_b")?);
    (tip.distance_squared(butt) > 1e-8).then_some(Weapon {
        bone, tip, butt, edge: None, double_edged: false,
    })
}

// Prefer authored endpoints. For unmarked blades only use a distinct long
// axis with a distinguishable far end relative to the weapon pivot.
fn embedded_tip(model: &Model, group: &SkinnedGroup<'_>) -> Option<Vec3> {
    let s = &model.skeleton;
    let bone = group.bone;
    if let Some(w) = authored_ends(s, bone) {
        return Some(w.tip);
    }
    let inv = s.bones[bone].inverse_bind;
    let (lo, hi) = group.vertices.iter().fold(
        (Vec3::INFINITY, Vec3::NEG_INFINITY),
        |(lo, hi), v| {
            let p = inv.transform_point3(Vec3::from(v.position));
            (lo.min(p), hi.max(p))
        },
    );
    let mut size = hi - lo;
    let axis = size.max_position();
    let length = size[axis];
    size[axis] = 0.;
    if !length.is_finite() || length <= 1e-6 || length < 1.2 * size.max_element()
        || (hi[axis].abs() - lo[axis].abs()).abs() < 0.01 * length
    {
        return None;
    }
    let mut tip = (hi + lo) * 0.5;
    tip[axis] = if hi[axis].abs() > lo[axis].abs() { hi[axis] } else { lo[axis] };
    Some(tip)
}

const GUN: &[&str] = &["barrel", "gun", "cannon", "gatling", "rifle", "turret", "muzzle"];

/// Bones of guns that are part of the body: a barrel for a forearm, a turret under a hull. They fill no hand,
/// so such a body still counts as empty-handed. The snout of an animal and the barrel of a horse are flesh.
pub(super) fn gun_bones(model: &Model) -> Vec<usize> {
    let s = &model.skeleton;
    let body = crate::limbs::read_body(s);
    skinned_below(model, 0., |i| {
        let tokens = crate::ik::tokenize_bone_name(&s.bones[i].name);
        let named = |w: &str| tokens.iter().any(|t| t == w);
        GUN.iter().any(|w| named(w)) && !(named("muzzle") && body.parts[i] == Part::Head)
            && !(0..s.bones.len()).any(|b| crate::anatomy::under(s, b, i) && body.is_flesh(s, b))
    }).iter().map(|g| g.bone).collect()
}

/// The line of fire of each of those guns, from its back to its muzzle: between the ends named `_a` and `_b`,
/// else along the skin of its outermost part. A gun as wide as it is long has no line to read.
pub(super) fn gun_lines(model: &Model) -> Vec<Weapon> {
    let s = &model.skeleton;
    let skin = model.compute_bone_local_hulls();
    gun_bones(model).into_iter().filter_map(|gun| {
        let parts: Vec<usize> = (0..s.bones.len()).filter(|&b| crate::anatomy::under(s, b, gun)).collect();
        if let Some(w) = parts.iter().find_map(|&b| authored_ends(s, b)) {
            return Some(w);
        }
        let depth = |b: usize| std::iter::successors(Some(b), |&b| s.bones[b].parent).count();
        let bone = parts.into_iter().filter(|&b| skin.get(b).is_some_and(|h| !h.is_empty())).max_by_key(|&b| depth(b))?;
        let (lo, hi) = skin[bone].iter().fold((Vec3::INFINITY, Vec3::NEG_INFINITY), |(a, b), &p| (a.min(p), b.max(p)));
        let long = (hi - lo).max_position();
        let mut across = hi - lo;
        across[long] = 0.;
        if (hi - lo)[long] < 1.2 * across.max_element() {
            return None;
        }
        let (mut tip, mut butt) = ((lo + hi) * 0.5, (lo + hi) * 0.5);
        // The joint sits at the back.
        (butt[long], tip[long]) = if hi[long].abs() >= lo[long].abs() { (lo[long], hi[long]) } else { (hi[long], lo[long]) };
        Some(Weapon { bone, tip, butt, edge: None, double_edged: false })
    }).collect()
}

pub(super) fn weapon_bones(model: &Model) -> Vec<usize> {
    embedded_weapons(model).iter().map(|w|w.bone).collect()
}

pub(super) fn embedded_grip(model: &Model) -> Option<Weapon> {
    shaft(model, &embedded_weapons(model))
}

/// How far the turned skin reaches below the floor the model stands on, with every weight of every vertex.
pub(super) struct FloorGap {
    /// 0 when nothing is below.
    pub depth_mm: f64,
    pub frame: usize,
}

fn lowest_surface(model: &Model, skin: &[Mat4]) -> Result<f32, String> {
    lowest_skin(model.primitives.iter().flat_map(|p| &p.vertices), skin)?
        .ok_or_else(|| "바닥과 비교할 모델 표면이 없습니다.".into())
}

fn lowest_skin<'a>(
    vertices: impl Iterator<Item = &'a crate::mesh::SkinnedVertex>,
    skin: &[Mat4],
) -> Result<Option<f32>, String> {
    let mut low = f32::INFINITY;
    for v in vertices {
        let p = Vec3::from(v.position);
        let mut y = 0.;
        for k in (0..4).filter(|&k| v.weights[k] > 0.) {
            let m = skin.get(v.joints[k] as usize).ok_or("모델 표면의 본 연결을 확인하세요.")?;
            y += (m.x_axis.y * p.x + m.y_axis.y * p.y + m.z_axis.y * p.z + m.w_axis.y) * v.weights[k];
        }
        if !y.is_finite() {
            return Err("모델 표면의 위치를 계산할 수 없습니다.".into());
        }
        low = low.min(y);
    }
    Ok(low.is_finite().then_some(low))
}

impl AnimSession {
    /// The weapon in the skin that has marks at both ends, with its vertices in the space of its bone and its faces.
    /// Its edge is read from that surface.
    pub(crate) fn skinned_weapon(&self) -> Option<(Weapon, Vec<Vec3>, Vec<[usize; 3]>)> {
        let model = self.model.as_ref()?;
        let mut weapon = embedded_grip(model)?;
        let s = &model.skeleton;
        let (mut vertices, mut faces) = (Vec::new(), Vec::new());
        for mesh in &model.primitives {
            let own: Vec<Option<usize>> = mesh.vertices.iter().map(|v| {
                let k = (0..4).max_by(|&a, &b| v.weights[a].total_cmp(&v.weights[b]))?;
                let b = v.joints[k] as usize;
                (b < s.bones.len() && crate::anatomy::under(s, b, weapon.bone)).then(|| {
                    vertices.push(s.bones[weapon.bone].inverse_bind.transform_point3(Vec3::from(v.position)));
                    vertices.len() - 1
                })
            }).collect();
            faces.extend(mesh.indices.chunks_exact(3).filter_map(|t| {
                let at = |i: u32| own.get(i as usize).copied().flatten();
                Some([at(t[0])?, at(t[1])?, at(t[2])?])
            }));
        }
        if let Some((edge, double)) = crate::motion_ops::skinned_edge(weapon.tip, weapon.butt, &vertices, &faces) {
            // Two sharp sides look alike. As with a prop, the outer one is on the side of the knuckles.
            let rest = s.compute_world_matrices(&s.rest_pose());
            let knuckles = crate::motion_ops::find_hand_pair(s).into_iter().flat_map(|(r, l)| [r, l])
                .find(|&h| crate::anatomy::under(s, weapon.bone, h))
                .and_then(|h| Some(rest[weapon.bone].inverse().transform_vector3(rest[h].transform_vector3(crate::compose::knuckle_axis(s, h)?))));
            weapon.edge = Some(if double && knuckles.is_some_and(|k| edge.dot(k) < 0.) { -edge } else { edge });
            weapon.double_edged = double;
        }
        Some((weapon, vertices, faces))
    }

    pub(super) fn floor_gap(&self) -> Result<FloorGap, String> {
        let model = self.model.as_ref().ok_or("로드된 모델이 없습니다.")?;
        let s = &model.skeleton;
        let st = self.current_stack().ok_or("활성 클립이 없습니다.")?;
        let skin = |pose: &[Transform]| -> Vec<Mat4> { s.compute_world_matrices(pose).iter().zip(&s.bones).map(|(w, b)| *w * b.inverse_bind).collect() };
        let floor = lowest_surface(model, &skin(&s.rest_pose()))?;
        let mut worst = (f32::INFINITY, 0);
        let mut sample = st.sampler(s);
        for (i, time) in st.sample_times().into_iter().enumerate() {
            let low = lowest_surface(model, &skin(&sample(time)))?;
            if low < worst.0 {
                worst = (low, i);
            }
        }
        let depth = f64::from((floor - worst.0).max(0.) * crate::anatomy::physical_metres_per_unit(s));
        Ok(FloorGap { depth_mm: depth * 1000., frame: worst.1 })
    }

    pub(super) fn motion_samples(
        &self,
        q: &Request,
        impact: Option<f32>,
        review_surface: bool,
    ) -> Result<Samples, String> {
        let model = self.model.as_ref().ok_or("모델 없음 / No model")?;
        let s = &model.skeleton;
        let st = self.current_stack().ok_or("클립 없음 / No clip")?;
        let body = read_body(s);
        let rig = review_rig(s).asked(s,Some(q.review_family()));
        // Without legs or a body to go by, every bone is read.
        let whole = matches!(rig.kind, "flying" | "nonhuman");
        let hub = rig
            .hub
            .ok_or("골반이나 몸체 중심을 찾지 못했습니다. / No body hub.")?;
        let feet = &rig.feet;
        let arms: Vec<_> = body
            .limbs
            .iter()
            .filter(|l| {
                rig.kind == "human" && !l.stands && matches!(l.part, Part::LeftArm | Part::RightArm)
            })
            .collect();
        let head = body.head(s).or_else(|| bone_for_role(s, "Head"));
        let chest = bone_for_role(s, "Chest").or_else(|| bone_for_role(s, "Spine"));
        let rest = s.rest_pose();
        let bind = s.compute_world_matrices(&rest);
        // Ground speed, plant slip and strike targets are in real metres, never scaled to human stature.
        let unit = crate::anatomy::physical_metres_per_unit(s);
        let (lo, hi) = model.compute_bounds();
        let floor = q
            .floor_y
            .unwrap_or(if lo.y.is_finite() { lo.y * unit } else { 0. });
        let height = ((hi.y - lo.y) * unit).max(0.);
        let h = if height > 0.1 {
            height
        } else {
            head.map(|b| (pos(bind[b]).y * unit - floor) * 1.08)
                .filter(|x| *x > 0.1)
                .ok_or("신장 측정 불가 / Missing stature")?
        };
        let standing = pos(bind[hub]).y * unit - floor;
        let fps = st.fps();
        let times = st.sample_times();
        let n = times.len() - 1;
        let mut out = Samples {
            duration: st.duration() as f32,
            fps,
            animal: rig.kind != "human",
            armless: rig.armless,
            rig: rig.kind,
            limbs: feet.len(),
            height: h,
            ..Default::default()
        };
        let f0 = character_forward(s, &rest);
        let fw = character_forward(s, &st.evaluate(s, 0.));
        if q.target.is_none() && !q.actions().any(|a| matches!(a,
            "slash" | "thrust" | "strike" | "kick" | "bite" | "shoot" | "throw" | "cast" | "grab"))
        {
            out.gaze_forward = f0.try_normalize();
        }
        let right = fw.cross(Vec3::Y);
        let axis = |p: Vec3| p.dot(right).atan2(p.dot(fw)).to_degrees();
        let colliders = self
            .colliders
            .as_ref()
            .filter(|v| v.iter().any(|c| c.enabled))
            .cloned()
            .unwrap_or_else(|| {
                let points = model.bone_local_skin();
                let mut cols = auto_generate_colliders(s, &points);
                if !out.animal {
                    // On a dressed rig the first child can be a hood or an
                    // equipment socket. Bound the automatic trunk core by the
                    // shoulder span, excluding the projected sleeve thickness.
                    if arms.len() == 2 {
                        let width = pos(bind[arms[0].joints[0]]).distance(pos(bind[arms[1].joints[0]]));
                        if let Some(mut upper) = bone_for_role(s, "Neck") {
                            while let Some(lower) = s.bones[upper].parent {
                                if lower == hub { break; }
                                if let Some(col) = cols.iter_mut().find(|c| c.bone_index == lower) {
                                    let axis = bind[lower].inverse().transform_point3(pos(bind[upper]));
                                    if axis.length() > 1e-4 && width * unit > 0.12 {
                                        col.offset = axis * 0.15;
                                        col.end_offset = axis * 0.85;
                                        col.radius = col.radius.min(width * 0.45);
                                    }
                                }
                                upper = lower;
                            }
                        }
                        for arm in &arms {
                            if arm.joints.len() != 3 { continue; }
                            let [elbow, hand] = [arm.joints[1], arm.end()];
                            let length = pos(bind[elbow]).distance(pos(bind[hand]));
                            if length * unit < 0.08 { continue; }
                            for col in cols.iter_mut().filter(|c| c.bone_index == elbow || c.bone_index == hand) {
                                col.radius = col.radius.min(length * 0.23);
                            }
                        }
                    }
                    for leg in feet {
                        if leg.joints.len() == 3 {
                            let [thigh, calf] = [leg.joints[0], leg.joints[1]];
                            let length = pos(bind[calf]).distance(pos(bind[leg.end()]));
                            // Don't fit knee thickness to a side-branch
                            // skirt weight or to the length of its shin.
                            if length * unit > 0.1 {
                                for col in cols.iter_mut().filter(|c| c.bone_index == thigh || c.bone_index == calf) {
                                    col.radius = col.radius.min(length * if col.bone_index == thigh { 0.27 } else { 0.18 });
                                }
                            }
                        }
                        let Some(ball) = leg.tip else { continue };
                        let ankle = leg.end();
                        let length = pos(bind[ankle]).distance(pos(bind[ball]));
                        if length * unit < 0.05 { continue; }
                        // Boots are flat. The vertical ankle offset and shin
                        // weights are not the radius of a spherical toe.
                        for col in cols.iter_mut().filter(|c| c.bone_index == ankle || c.bone_index == ball) {
                            let is_ball = col.bone_index == ball;
                            col.radius = col.radius.min(length * if is_ball { 0.20 } else { 0.28 });
                            if !is_ball {
                                let axis = bind[ankle].inverse().transform_point3(pos(bind[ball]));
                                col.offset = axis * 0.15;
                                col.end_offset = axis * 0.85;
                            }
                        }
                    }
                }
                if !out.animal && feet.len() == 2 && s.bones.iter()
                    .find(|b| b.parent == Some(hub)).is_some_and(|b| accessory(&b.name)) {
                    if let Some(col) = cols.iter_mut().find(|c| c.bone_index == hub) {
                        let hips = [0, 1].map(|k| pos(bind[feet[k].joints[0]]));
                        hip_capsule(col, bind[hub], hips, &points[hub]);
                    }
                }
                cols
            });
        let cfg = SelfCollisionConfig {
            margin: 0.,
            ..Default::default()
        };
        let mut solver = CollisionSolver::new(s, &[], &colliders, &cfg, s.bones.len());
        let hulls = model.compute_bone_local_hulls();
        // Two-bone legs that branch from a chassis are no limb to the reader above, which leaves nothing to measure.
        if rig.kind != "human" && !solver.measures() {
            let ends: Vec<_> = feet.iter().filter_map(|l| {
                let far = hulls.get(l.end())?.iter().copied().max_by(|a, b| a.length_squared().total_cmp(&b.length_squared()))?;
                Some((l.end(), far))
            }).collect();
            solver.watch_ends(&ends, &colliders);
        }
        if !model.primitives.is_empty() {
            solver.retain_skin_pairs(&body_skin(model));
        }
        // A bird in the air stands on nothing. How high its lowest point is and how far its wings beat stand in for its feet.
        let wings = if rig.kind == "winged" { wing_tips(s, &bind) } else { None };
        let mut beats = [Vec::new(), Vec::new()];
        let mut embedded = embedded_weapons(model);
        let mut extras = skinned_below(model, AUXILIARY_WEIGHT, |j| auxiliary(&s.bones[j].name));
        // A lowered requested plane must not hide penetration below the rest floor.
        let extra_floor = floor.max(lo.y * unit);
        let weapon_unit = if embedded.is_empty() { 1. } else { unit };
        let mut skin = Vec::new();
        let soles: Vec<_> = feet
            .iter()
            .map(|l| crate::pose_tools::solid_subtree(s, l.end()))
            .collect();
        let index = self.active_stack.unwrap();
        let mut surface = if review_surface && q.gait() && !out.animal && !model.primitives.is_empty() {
            Some(surface::Review::new(model, &self.props, index, hub, &bind)?)
        } else { None };
        // Retain one primary weapon for strike direction and visibility. Every
        // visible prop has its own track and grip baseline for safety checks.
        let hand = |bone| arms.iter().find(|l| crate::anatomy::under(s, bone, l.end()));
        let mut equipment = Vec::new();
        for (id, pr) in self.props.iter().enumerate().filter(|(_, p)| p.visible) {
            if pr.socket_bone >= s.bones.len() {
                return Err(format!("소품 {id}의 부착 본을 찾지 못했습니다."));
            }
            let track = pr.tracks.iter().find(|t| t.clip == index && t.bone.is_none());
            let mut copy = pr.clone();
            copy.local_offset = Transform::IDENTITY;
            let raw = saved_prop_weapon(&copy, None)?;
            // A worn prop can overlap its attachment region. Held props must
            // still be tested against every body capsule.
            let worn_on = hand(pr.socket_bone).is_none().then_some(body.parts[pr.socket_bone]);
            equipment.push((id, pr, track, raw, None, worn_on));
            out.prop_indices.push(id);
        }
        let prop_idx = equipment.iter().filter_map(|(id, pr, ..)| {
            let arm = hand(pr.socket_bone)?;
            let is_left = left(arm.part);
            Some((*id, is_left))
        }).min_by_key(|&(_, is_left)| is_left != (q.weapon() == "left")).map(|x| x.0)
            .or_else(|| out.prop_indices.first().copied());
        let prop = prop_idx.map(|i| &self.props[i]);
        let reach = match prop.filter(|_| q.weapon() == "two_hand") {
            Some(p) => crate::motion_ops::support_reach(&p.rebuild(&PresetStore::new(PresetStore::default_root_dir()))?),
            None => 1.,
        };
        let built_in = if q.weapon() == "two_hand" && prop.is_none_or(|p| hand(p.socket_bone).is_none()) {
            shaft(model, &embedded)
        } else { None };
        // One hand needs no shaft: skin on a weapon bone below it is what it holds. The side asked for is read
        // first, as with props, and never made up. Two hands still need the shaft.
        let guns = if matches!(q.weapon(), "left" | "right") { gun_bones(model) } else { Vec::new() };
        let skinned = embedded.iter().filter(|_| q.weapon() != "two_hand").map(|w| w.bone).chain(guns).filter_map(hand);
        let held = built_in.and_then(|w| hand(w.bone)).or_else(|| {
            prop.and_then(|p| hand(p.socket_bone)).into_iter().chain(skinned).min_by_key(|l| left(l.part) != (q.weapon() == "left"))
        });
        out.weapon = held.map(|l| if left(l.part) { "left" } else { "right" });
        let fingers: Vec<Vec<_>> = arms
            .iter()
            .map(|l| {
                (0..s.bones.len())
                    .filter(|&b| {
                        body.parts[b] == Part::Fingers && crate::anatomy::under(s, b, l.end())
                    })
                    .collect()
            })
            .collect();
        let mut leg_motion = vec![0f32; feet.len()];
        let mut shoulder_heights = Vec::new();
        let mut swings = vec![Vec::new(); arms.len()];
        let mut head_path = Vec::new();
        let mut gaze_base = None;
        let mut gaze_changes = 0;
        let mut hips = Vec::new();
        let mut yaw = Vec::new();
        let mut step_points = Vec::new();
        let mut support = vec![0usize; feet.len()];
        let mut prev = vec![false; feet.len()];
        let mut first = prev.clone();
        let mut last_feet = vec![Vec3::ZERO; feet.len()];
        // A velocity spans two samples. Only emit it when both endpoints are
        // interior to the same foot's contact, never across lift or touchdown.
        let mut pending_slide = vec![None; feet.len()];
        let mut stance_frames = vec![0usize; feet.len()];
        let mut launches = vec![None; feet.len()];
        let mut arm_start = None;
        let mut grips = Vec::new();
        let window = q.grip_required();
        let mut grip_start = 0;
        let mut first_pose = None;
        let speed = q.ground_speed_mps.unwrap_or(0.);
        let heading = q.ground_angle.unwrap_or(0.).to_radians();
        let travel = (fw * heading.cos() + right * heading.sin()) * speed;
        out.ground_velocity = travel;
        let mut last_motion = None;
        let mut prior_hips = None;

        let mut speed_peak = (0., 1usize);
        let mut last_point = None;
        let mut last_bones: Vec<Vec3> = Vec::new();
        let mut tops = Vec::new();
        let mut strike_path = Vec::new();
        let mut joint_peak = 0f32;
        let mut moved_bones = vec![false; s.bones.len()];
        let mut depth = 0.;
        let mut last_turn = 0.;
        let limbs = if rig.compact { feet } else { &body.limbs };
        let mut rig_pairs: Vec<_> = limbs
            .iter()
            .flat_map(|l| l.joints.windows(2))
            .filter_map(|p| {
                let len = pos(bind[p[0]]).distance(pos(bind[p[1]]));
                (len * unit > 0.02).then_some((p[0], p[1], len))
            })
            .collect();
        if whole {
            rig_pairs.extend(s.bones.iter().enumerate().filter_map(|(j, b)| {
                let parent = b.parent?;
                if j == hub || !crate::anatomy::under(s, j, hub) {
                    return None;
                }
                let len = pos(bind[parent]).distance(pos(bind[j]));
                (len * unit > 0.02).then_some((parent, j, len))
            }));
        }
        let pair = feet
            .iter()
            .position(|l| left(l.part))
            .zip(feet.iter().position(|l| !left(l.part)));
        let mut root = hub;
        while let Some(parent) = s.bones[root].parent { root = parent; }
        if !out.animal {
            let (a, b) = pair.ok_or("양쪽 다리를 찾을 수 없습니다.")?;
            let hips = pos(bind[feet[b].joints[0]]) - pos(bind[feet[a].joints[0]]);
            out.hip_width = hips.length() * unit;
            out.giant = q.build.as_deref()==Some("giant") || q.preset=="golem";
            out.leg_length = [a, b].iter().map(|&k| {
                feet[k].joints.windows(2).map(|w| pos(bind[w[0]]).distance(pos(bind[w[1]]))).sum::<f32>()
            }).sum::<f32>() * unit * 0.5;
            out.lateral = flat(hips).try_normalize().ok_or("고관절 축을 확인하세요.")?;
            if out.hip_width < 0.001 || !out.hip_width.is_finite() || (!out.armless && q.action == "run"
                && (chest.is_none() || [true,false].iter().any(|&side| !arms.iter().any(|l| left(l.part)==side)))) {
                return Err("고관절 폭 또는 달리기 팔·흉곽 본을 확인하세요.".into());
            }
        }
        let gun = if out.animal { Vec::new() } else { gun_bones(model) };
        let line = shaft(model, &embedded).or_else(|| {
            // A skinned stock can have no authored endpoints. Use its longest local axis.
            embedded.iter().find_map(|x| {
                hand(x.bone)?;
                let (lo,hi) = hulls[x.bone].iter().fold((Vec3::INFINITY,Vec3::NEG_INFINITY),
                    |(a,b),&v| (a.min(v),b.max(v)));
                let axis = (hi-lo).max_position();
                let mut butt = (lo+hi)*0.5;
                let mut tip = butt;
                butt[axis]=lo[axis];
                tip[axis]=hi[axis];
                ((hi-lo)[axis]*unit>=0.22).then_some(Weapon {bone:x.bone,butt,tip,edge:None,double_edged:false})
            })
        });
        let mut joints: Vec<_> = feet.iter().chain(arms.iter().copied()).flat_map(|l| l.joints.iter().copied()).collect();
        joints.extend(s.bones.iter().enumerate().filter_map(|(j,b)| (Some(j)==chest || b.name.to_ascii_lowercase().contains("spine")).then_some(j)));
        joints.sort_unstable();
        joints.dedup();
        let upper_spine = bone_for_role(s, "Neck").and_then(|b| s.bones[b].parent).or(chest);
        let secondary=s.bones.iter().enumerate().find_map(|(j,b)|{
            let name=b.name.to_ascii_lowercase();
            (["cape","mantle","tail","cloak","ponytail"].iter().any(|word|name.contains(word)) ||
               crate::ik::tokenize_bone_name(&b.name).iter().any(|token|token=="ear"))
               .then_some((b.parent?,j))
        });
        let strike=q.strike_bone.as_deref().and_then(|name|s.find_bone_by_name(name));
        // Select by socket ancestry, never by the order of the skinned meshes.
        // Keep the grip solver and its authored two-hand shaft independent.
        let hand_slot = |bone| hand(bone).map(|arm| usize::from(!left(arm.part)));
        let mut blades = [None; 2];
        if strike.is_none() && matches!(q.weapon(), "left" | "right" | "dual") {
            for group in &embedded {
                let Some(slot) = hand_slot(group.bone) else { continue };
                if let Some(tip) = embedded_tip(model, group) {
                    blades[slot].get_or_insert((group.bone, tip));
                }
            }
        }
        let mut foot_slots=vec![None;feet.len()];
        for is_left in [true,false] {
            let mut indices:Vec<_>=feet.iter().enumerate().filter(|(_,l)|left(l.part)==is_left).map(|(i,_)|i).collect();
            let side=usize::from(!is_left);
            if indices.len()==1 {foot_slots[indices[0]]=Some(side);}
            if feet.len()==4 && indices.len()==2 {
                let depth=|i:usize|pos(bind[feet[i].end()]).dot(f0);
                indices.sort_by(|&a,&b|depth(b).total_cmp(&depth(a)));
                if depth(indices[0])-depth(indices[1])>1e-5 {
                    foot_slots[indices[0]]=Some(8+side);
                    foot_slots[indices[1]]=Some(10+side);
                }
            }
        }
        // Contact ownership is decided once in bind space. Skinning below still uses
        // every influence, including bones outside the owning region.
        let mut owner = vec![None; s.bones.len()];
        let mut knees = [None; 2];
        for (l, slot) in feet.iter().zip(foot_slots) {
            if let Some(slot) = slot {
                owner[l.end()] = Some(slot);
                if let Some(j) = l.tip { owner[j] = Some(slot); }
                if slot < 2 && l.joints.len() == 3 {
                    owner[l.joints[1]] = Some(4 + slot);
                    knees[slot] = Some((pos(bind[l.joints[1]]), pos(bind[l.end()])));
                }
            }
        }
        for l in &arms {
            let slot = 2 + usize::from(!left(l.part));
            owner[l.end()] = Some(slot);
            for (j, part) in body.parts.iter().enumerate() {
                if *part == Part::Fingers && crate::anatomy::under(s, j, l.end()) {
                    owner[j] = Some(slot);
                }
            }
        }
        owner[hub] = Some(6);
        let mut spine = upper_spine.or(chest);
        while let Some(j) = spine.filter(|&j| j != hub && crate::anatomy::under(s, j, hub)) {
            owner[j] = Some(7);
            spine = s.bones[j].parent;
        }
        let mut regions: [Vec<_>; 12] = Default::default();
        for v in model.primitives.iter().flat_map(|p| &p.vertices) {
            let mut weights = [0.; 12];
            for (&j, &weight) in v.joints.iter().zip(&v.weights) {
                if let Some(&Some(slot)) = owner.get(j as usize) {
                    weights[slot] += weight;
                }
            }
            if let Some(slot) = weights.iter().position(|&weight| weight > 0.5) {
                if (v.weights.iter().sum::<f32>()-1.).abs() > 0.0001 || v.weights.iter().any(|&x| !x.is_finite() || x < 0.) {
                    return Err("접촉 부위의 스킨 가중치를 확인하세요.".into());
                }
                // The distal end of the shin is ankle skin, not knee support.
                if matches!(slot, 4 | 5) && knees[slot - 4].is_some_and(|(knee, ankle)| {
                    let point = Vec3::from(v.position);
                    point.distance_squared(ankle) < point.distance_squared(knee)
                }) { continue; }
                regions[slot].push(v);
            }
        }
        let mut prev_rot: Vec<Quat> = Vec::new();
        let mut sample = st.sampler(s);
        for (i, &t) in times.iter().enumerate() {
            let rate = crate::layer::sample_rate(&times, i) as f32;
            let pose = sample(t);
            let w = s.compute_world_matrices(&pose);
            if w.iter()
                .any(|x| !x.is_finite() || x.determinant().abs() < 1e-18)
            {
                return Err("유효하지 않은 본 변환 / Invalid bone transform".into());
            }
            let p = |b: usize| pos(w[b]) * unit;
            let delta = |b: usize| rot(w[b]) * rot(bind[b]).inverse();
            if !embedded.is_empty() || !extras.is_empty() || !out.animal || regions.iter().any(|v| !v.is_empty()) {
                skin.clear();
                skin.extend(w.iter().zip(&s.bones).map(|(world, bone)| *world * bone.inverse_bind));
                for group in &mut extras {
                    let clearance = group.sample(&skin, unit, extra_floor, AUXILIARY_FLOOR_CM, i)?;
                    out.push("auxiliary_floor", i, (-clearance).max(0.));
                }
                for weapon in &mut embedded {
                    let clearance = weapon.sample(&skin, weapon_unit, q.floor_y.unwrap_or(0.), 0., i)?;
                    out.push("embedded_weapon_floor", i, (-clearance).max(0.));
                }
            }
            if let Some(review) = &mut surface {
                review.sample(model, &w, hub, Some(i), t)?;
            }
            let hip = p(hub);
            hips.push(hip);
            let mut frame = Frame { t:t as f32, root:p(root), hip, ..Default::default() };
            for (slot, vertices) in regions.iter().enumerate() {
                if let Some(y) = lowest_skin(vertices.iter().copied(), &skin)? {
                    frame.ground[slot] = Some(y * unit - floor);
                    if slot < 2 && !out.animal {
                        frame.side[slot].sole = Some((y - lo.y) * unit);
                    }
                }
            }
            frame.secondary=secondary.map(|(parent,child)|(delta(parent),delta(child)));
            frame.pelvis_rotation=delta(hub);
            frame.chest_rotation=upper_spine.map(delta);
            frame.com=chest.map_or(hip,|j|hip.lerp(p(j),0.35));
            frame.head_ray=head.map(|j|(p(j),delta(j)*f0));
            frame.tip_world=strike.map(p);
            frame.target=q.target.as_ref().and_then(|target|{
                let angle=(target["angle"].as_f64().unwrap_or_default() as f32).to_radians();
                let distance=target["distance"].as_f64()? as f32;
                let y=target["height"].as_array().and_then(|h|Some((h.first()?.as_f64()?+h.last()?.as_f64()?)*0.5)).unwrap_or(1.) as f32;
                Some(flat(hips[0]) + Vec3::Y*(floor+y) + (f0*angle.cos()+f0.cross(Vec3::Y)*angle.sin())*distance)
            });
            if !out.animal {
                if let Some(c) = upper_spine {
                    frame.measured_spine = true;
                    frame.chest = rot(w[hub]).inverse() * rot(w[c]);
                    let forward = delta(hub).inverse() * (delta(c) * f0);
                    frame.torso_yaw = axis(forward);
                }
                frame.turn = wrap(axis(delta(hub) * f0) - axis(f0));
                let now: Vec<_> = joints.iter().map(|&j| pose[j].rotation).collect();
                frame.pose_deg = now.iter().zip(&prev_rot).map(|(a,b)| a.angle_between(*b).to_degrees()).sum();
                prev_rot = now;
            }

            if let Some(prev_hip) = prior_hips {
                let v = hip.distance(prev_hip) * rate;
                out.push("hip_speed", i, v);
            }
            prior_hips = Some(hip);
            let active_bone = chest.unwrap_or(hub);
            let current = rot(w[active_bone]);
            if let Some(prev) = last_motion {
                out.push(
                    "torso_speed",
                    i,
                    current.angle_between(prev).to_degrees() * rate,
                );
            }
            last_motion = Some(current);
            let start = first_pose.get_or_insert_with(|| pose.clone());
            for &(a, b, len) in &rig_pairs {
                let ratio = pos(w[a]).distance(pos(w[b])) / len;
                out.push("stretch", i, (ratio - 1.).abs() * 100.);
                for j in [a, b] {
                    let excursion = start[j]
                        .rotation
                        .angle_between(pose[j].rotation)
                        .to_degrees();
                    joint_peak = joint_peak.max(excursion);
                    moved_bones[j] |= excursion >= 3.;
                }
            }
            if let Some((d, b, c)) = solver.review_depth(&w) {
                if d > depth {
                    depth = d;
                    out.collision = Some((i, s.bones[b].name.clone(), s.bones[c].name.clone()));
                }
                out.push("penetration", i, d * unit * 100.);
            }
            if standing > 0.01 {
                out.push("pelvis_height", i, 100. * (hip.y - floor) / standing);
            }
            if let Some(b) = head {
                let f = delta(b) * f0;
                let up = delta(b) * Vec3::Y;
                head_path.push(p(b).y);
                let reference = *gaze_base.get_or_insert(f);
                if angle(reference, f) > 20. {
                    gaze_changes += 1;
                    frame.gaze_change=true;
                    gaze_base = Some(f);
                }
                if let Some(c) = chest {
                    out.push("head_chest", i, angle(f, delta(c) * f0));
                }
                out.push("head_down", i, (-f.y).clamp(-1., 1.).asin().to_degrees());
                out.push("head_tilt", i, up.dot(right).atan2(up.y).to_degrees().abs());
                out.push("gaze_sample", i, if f.dot(fw) > 0.94 { 100. } else { 0. });
            }
            if let Some(b) = chest {
                let up = delta(b) * Vec3::Y;
                out.push("lean", i, up.dot(fw).atan2(up.y).to_degrees());
                out.push(
                    "chest_tilt",
                    i,
                    up.dot(right).atan2(up.y).to_degrees().abs(),
                );
                let turn = axis(delta(b) * f0);
                last_turn += wrap(turn - last_turn);
                yaw.push(last_turn);
            }
            if q.action == "idle" || q.action == "guard" {
                out.push(
                    "balanced",
                    i,
                    if compute_com_and_support(s, &w).is_balanced {
                        100.
                    } else {
                        0.
                    },
                );
            }
            let mut opened = vec![];
            let mut shoulders = vec![];
            if !arms.is_empty() {
                let protected = arms.iter().any(|l| {
                    let reach = p(l.end()) - hip;
                    reach.dot(fw) > 0.04 * h && reach.y >= 0.04 * h && reach.y <= 0.58 * h
                });
                out.push("guard", i, if protected { 100. } else { 0. });
            }
            for (k, l) in arms.iter().enumerate() {
                let (a, b, c) = (l.joints[0], l.joints[1], l.end());
                shoulders.push(p(a));
                let arm = &mut frame.side[usize::from(!left(l.part))];
                arm.hand = Some(p(c));
                arm.hand_rotation=Some(delta(c));
                arm.arm = pose[a].rotation;
                arm.clavicle = l.carrier.map(|b| pose[b].rotation);
                arm.elbow = bend(p(a),p(b),p(c));
                arm.swing = (p(b)-p(a)).dot(f0).atan2(p(a).y-p(b).y).to_degrees();
                arm.occupied = equipment.iter().any(|(_,pr,..)| crate::anatomy::under(s,pr.socket_bone,a))
                    || embedded.iter().map(|x| x.bone).chain(gun.iter().copied()).any(|j| crate::anatomy::under(s,j,a));
                // A declared hand alone cannot exempt a free arm. Track the wrist in the other hand's weapon frame.
                if !arm.occupied {
                    let mut support = |m:Mat4, butt:Vec3, tip:Vec3| {
                        let v = tip-butt;
                        let hand = p(c)-butt;
                        let u = hand.dot(v)/v.length_squared().max(1e-8);
                        if v.length() >= 0.22 && hand.distance(v*u.clamp(0.,1.)) <= 0.14 {
                            arm.support = Some(rot(m).inverse()*hand);
                        }
                    };
                    if let Some(x) = line {
                        let m = w[x.bone];
                        support(m, m.transform_point3(x.butt)*unit, m.transform_point3(x.tip)*unit);
                    }
                    for (_,pr,track,raw,..) in &equipment {
                        if hand(pr.socket_bone).is_none() { continue; }
                        let m = w[pr.socket_bone] * track.and_then(|tr| PropTrack::sample_keys(&tr.keys,t))
                            .unwrap_or(pr.local_offset).to_mat4();
                        support(m, m.transform_point3(raw.butt)*unit, m.transform_point3(raw.tip)*unit);
                    }
                }
                if equipment.iter().any(|(_, pr, ..)| crate::anatomy::under(s, pr.socket_bone, c)) || q.weapon() == "two_hand" {
                    continue;
                }
                if q.gait() && !equipment.iter().any(|(_, pr, ..)| crate::anatomy::under(s, pr.socket_bone, a))
                    && !embedded.iter().any(|x| crate::anatomy::under(s, x.bone, a))
                    && !matches!((q.weapon(), left(l.part)), ("left", true) | ("right" | "greatsword", false))
                {
                    let raised = p(c).y - hip.y > h * 0.05 && bend(p(a), p(b), p(c)) > 45.;
                    out.push(if left(l.part) { "raised_left" } else { "raised_right" }, i, if raised { 100. } else { 0. });
                }
                let upper = p(b) - p(a);
                let spread = upper.dot(right).abs().atan2(-upper.y).to_degrees();
                opened.push(spread);
                out.push("arm_open", i, spread);
                out.push("arm_hh",i,(p(c)-hip).y*100./h);
                out.push("arm_hf",i,(p(c)-hip).dot(fw)*100./h);
                out.push("arm_elev",i,angle(upper,-Vec3::Y));
                out.push("elbow", i, bend(p(a), p(b), p(c)));
                let wrist = delta(b).angle_between(delta(c)).to_degrees();
                out.push("wrist", i, wrist);
                swings[k].push(upper.dot(fw).atan2(-upper.y).to_degrees());
                if !fingers[k].is_empty() {
                    let sum: f32 = fingers[k]
                        .iter()
                        .map(|&x| {
                            pose[x]
                                .rotation
                                .angle_between(rest[x].rotation)
                                .to_degrees()
                                .min(90.)
                                / 90.
                        })
                        .sum();
                    out.push("fist", i, 100. * sum / fingers[k].len() as f32);
                }
            }
            // Signed inter-girdle yaw, measured from anatomical left to right on both axes.
            if !out.animal && feet.len() == 2 {
                let line = |a: Vec3, b: Vec3, left_first: bool| {
                    let v = if left_first { b - a } else { a - b };
                    let x = flat(v);
                    (v.length() > 1e-5 && x.length() > v.length() * 0.25).then(|| axis(x))
                };
                if left(feet[0].part) != left(feet[1].part) {
                    frame.pelvis_yaw = line(p(feet[0].joints[0]), p(feet[1].joints[0]), left(feet[0].part));
                }
                if shoulders.len() == 2 && left(arms[0].part) != left(arms[1].part) {
                    let upper = line(shoulders[0], shoulders[1], left(arms[0].part));
                    frame.x_factor = upper.zip(frame.pelvis_yaw).map(|(u,l)| wrap(u-l));
                }
            }
            if shoulders.len() == 2 {
                shoulder_heights.push((shoulders[0].y + shoulders[1].y) * 0.5);
                frame.shoulder_height=shoulder_heights.last().copied();
                out.push(
                    "shoulder_diff",
                    i,
                    (shoulders[0].y - shoulders[1].y).abs() * 100. / h,
                );
            }
            for l in &arms {
                if let Some(b) = l.carrier {
                    let a = l.joints[0];
                    let v = p(a) - p(b);
                    let r = pos(bind[a]) - pos(bind[b]);
                    if r.length() > 1e-6 {
                        out.push(
                            "shoulder_lift",
                            i,
                            (v.y.atan2(flat(v).length()) - r.y.atan2(flat(r).length()))
                                .to_degrees(),
                        );
                    }
                }
            }
            if opened.len() == 2 {
                out.push("arm_asym", i, (opened[0] - opened[1]).abs());
            }
            if let Some((a, b)) = pair {
                let width = pos(bind[feet[a].joints[usize::from(rig.compact)]])
                    .distance(pos(bind[feet[b].joints[usize::from(rig.compact)]]))
                    * unit;
                let distance = (p(feet[b].end()) - p(feet[a].end())).dot(right);
                if !out.animal {
                    frame.width = (p(feet[b].end()) - p(feet[a].end())).dot(out.lateral) / out.hip_width;
                    frame.facing_width = distance / out.hip_width;
                }
                if width > 0.001 {
                    out.push("width", i, 100. * distance / width);
                }
            }
            if whole {
                // A craft has no sole. Check its hull against the floor instead.
                let ys = || hulls
                    .iter()
                    .enumerate()
                    .take(w.len())
                    .flat_map(|(j, hull)| hull.iter().map(move |v| (j, v)))
                    .map(|(j, &v)| w[j].transform_point3(v).y * unit - floor);
                if let Some(y) = ys().reduce(f32::min) {
                    out.push("floor", i, (-y * 100.).max(0.));
                }
                if let Some(y) = ys().reduce(f32::max) {
                    tops.push(y);
                }
            }
            if let Some((tips, carrier)) = wings {
                // Against the floor the model really stands on, never the one a request names.
                if let Some(y) = hulls.iter().enumerate().take(w.len()).flat_map(|(j, hull)| hull.iter().map(move |v| (j, v)))
                    .map(|(j, &v)| w[j].transform_point3(v).y).reduce(f32::min) {
                    out.push("clearance", i, 100. * (y - lo.y) * unit / h);
                }
                for (beat, tip) in beats.iter_mut().zip(tips) {
                    beat.push(rot(w[carrier]).inverse() * (pos(w[tip]) - pos(w[carrier])));
                }
            }
            let mut planted = 0;
            let mut support_sum=Vec3::ZERO;
            for (k, l) in feet.iter().enumerate() {
                let (a, b, c) = (p(l.joints[0]), p(l.joints[1]), p(l.end()));
                for &j in &l.joints {
                    leg_motion[k] = leg_motion[k].max(
                        start[j]
                            .rotation
                            .angle_between(pose[j].rotation)
                            .to_degrees(),
                    );
                }
                let toe = l.tip.map(p);
                // A runner rolls the heel up around the planted ball of the foot.
                // Track that same point at both ends of the velocity interval.
                let contact = if q.action == "run" && !out.animal { toe.unwrap_or(c) } else { c };
                let y = soles[k]
                    .iter()
                    .flat_map(|&j| hulls.get(j).into_iter().flatten().map(move |v| (j, v)))
                    .map(|(j, &v)| w[j].transform_point3(v).y * unit - floor)
                    .reduce(f32::min)
                    .unwrap_or_else(|| c.y - pos(bind[l.end()]).y * unit + lo.y * unit - floor);
                let clearance = y;
                let knee = bend(a, b, c);
                if !out.animal {
                    let side = usize::from(!left(l.part));
                    let leg = &mut frame.side[side];
                    leg.thigh_rotation = rot(w[hub]).inverse() * rot(w[l.joints[0]]);
                    leg.thigh = (b-a).dot(f0).atan2(a.y-b.y).to_degrees();
                    leg.knee = knee;
                    leg.ankle = c;
                    leg.ball = toe;
                }
                // Footfall hysteresis follows the load-bearing rigid hull.
                // A blended seam may hang below it during swing. Keep both
                // readings and qualify depth with the heel and ball in bind space.
                let measured = if out.animal { None } else { frame.side[usize::from(!left(l.part))].sole };
                let depth = if let Some(sole) = measured {
                    let blended = sole - (floor - lo.y * unit).max(0.);
                    out.push("sole_depth", i, (-blended * 100.).max(0.));
                    let core = toe.zip(l.tip).map(|(v, tip)| {
                        let heel = c.y - pos(bind[l.end()]).y * unit;
                        let ball = v.y - pos(bind[tip]).y * unit;
                        heel.min(ball) - (floor - lo.y * unit).max(0.)
                    });
                    // The rigid hull is independent evidence, even if the mixed skin rides higher.
                    out.push("hull_depth", i, (-y * 100.).max(0.));
                    floor_level(y, blended, core)
                } else { y };
                out.push("floor", i, (-depth * 100.).max(0.));
                out.push("lift", i, 100. * clearance / h);
                let stance = clearance <= if prev[k] { 0.024 * h } else { 0.016 * h };
                if !out.animal && l.joints.len() == 3 {
                    let reach = a.distance(c) / (a.distance(b) + b.distance(c)).max(1e-6);
                    out.knees[usize::from(!left(l.part))].push((knee, reach));
                }
                if stance {
                    support_sum+=c;
                    planted += 1;
                    support[k] += 1;
                    out.push("support_knee", i, knee);
                    if let Some(v) = toe {
                        let d = flat(v - c);
                        if d.length() > 0.0001 {
                            out.push("toe_out", i, axis(d) * if left(l.part) { -1. } else { 1. });
                        }
                    }
                    if i > 0 && !prev[k] {
                        out.steps.push(i);
                        step_points.push((i, k));
                        if let Some((f, v)) = launches[k].take() {
                            out.push("swing_knee", f, v);
                        }
                    }
                    if let Some((frame, slip)) = pending_slide[k].take() {
                        out.push("slide", frame, slip);
                    }
                    if prev[k] {
                        let dt = (t - times[i - 1]) as f32;
                        if dt > 0. {
                            let slip = (flat(contact - last_feet[k]) / dt + travel).length() * 100. / 30.;
                            if !q.gait() {
                                out.push("slide", i, slip);
                            } else if stance_frames[k] >= 2 {
                                // In double support a higher, flexing ankle may
                                // already be swinging while its toe still brushes
                                // the ground. Never manufacture a missing sample.
                                let swinging = !out.animal && q.action != "run" &&
                                    out.frames.last().is_some_and(|prev| {
                                        let j = usize::from(!left(l.part));
                                        let other = &prev.side[1-j];
                                        other.planted() && c.y > other.ankle.y + 0.012
                                            && knee > other.knee + 5.
                                    });
                                if !swinging { pending_slide[k] = Some((i, slip)); }
                            }
                        }
                    }
                } else if launches[k].is_none_or(|(_, v)| knee > v) {
                    launches[k] = Some((i, knee));
                }
                if let Some(v) = (c - a).try_normalize() {
                    let off = (b - a).reject_from_normalized(v).dot(right)
                        * if left(l.part) { -1. } else { 1. };
                    out.push("knee_out", i, off.max(0.) * 100. / h);
                }
                if i == 0 {
                    first[k] = stance;
                }
                if stance {
                    stance_frames[k] += 1;
                } else {
                    pending_slide[k] = None;
                    stance_frames[k] = 0;
                }
                last_feet[k] = contact;
                prev[k] = stance;
            }
            if !out.animal {
                if !frame.t.is_finite() || out.frames.last().is_some_and(|prev| prev.t >= frame.t)
                    || !frame.pose_deg.is_finite() || !frame.hip.is_finite() || !frame.root.is_finite()
                    || frame.side.iter().any(|x| !x.knee.is_finite() || !x.elbow.is_finite() || !x.swing.is_finite() || !x.thigh.is_finite()) {
                    return Err("자세 또는 표본 시각이 잘못되었습니다.".into());
                }
                // A lifted pair of feet does not imply flight during a roll or a get-up.
                // Use the same rest floor as the soles, excluding the root control at ground level.
                if !q.gait() && !frame.side.iter().any(Side::planted) {
                    frame.body_floor_m = if model.primitives.is_empty() {
                        joints.iter().filter(|&&j| j != root).map(|&j| p(j).y - floor).reduce(f32::min)
                    } else {
                        Some((lowest_surface(model, &skin)? - lo.y) * unit)
                    };
                }
            }
            frame.support_center=(planted>0).then(||support_sum/planted as f32);
            out.frames.push(frame);
            out.push("grounded", i, if planted > 0 { 100. } else { 0. });
            out.push("double_support", i, if planted >= 2 { 100. } else { 0. });
            if planted == 0 && !feet.is_empty() {
                out.push("flight", i, 1.);
            }
            if feet.len() >= 2 {
                let stride = feet
                    .iter()
                    .map(|l| flat(p(l.end()) - hip))
                    .collect::<Vec<_>>();
                if let Some((a, b)) = pair {
                    out.push("stride", i, (stride[b] - stride[a]).length() * 100. / h);
                }
            }
            let mut tips = blades.map(|blade| blade.map(|(bone, tip)| w[bone].transform_point3(tip) * unit));
            let mut point = arms.first().map(|l| p(l.end())).unwrap_or(hip);
            let mut record_grip = |m: Mat4, butt: Vec3, tip: Vec3, handle: f32| {
                if q.weapon() != "two_hand" || window.is_some_and(|[lo, hi]| {
                    (t as f32) < lo - 1e-6 || t as f32 > hi + 1e-6
                }) { return; }
                if let Some(other) = arms.iter().find(|l| held.is_some_and(|a| a.end() != l.end())) {
                    let hand = p(other.end());
                    let v = tip - butt;
                    let ratio = (hand - butt).dot(v) / v.length_squared().max(1e-10);
                    let grip = butt + v * ratio.clamp(0., handle);
                    if grips.is_empty() { grip_start = i; }
                    grips.push((hand.distance(grip) * 100., rot(m).inverse() * (hand - butt) * 100.));
                }
            };
            if let Some(weapon) = built_in {
                let m = w[weapon.bone];
                let tip=m.transform_point3(weapon.tip)*unit;
                let butt=m.transform_point3(weapon.butt)*unit;
                record_grip(m,butt,tip,1.);
                if let Some(sample)=out.frames.last_mut(){
                    sample.tip_world.get_or_insert(tip);
                    sample.weapon_axis=(tip-butt).try_normalize();
                }
            }
            for (id, pr, track, raw, socket0, worn_on) in &mut equipment {
                let primary = Some(*id) == prop_idx;
                let local = track
                    .and_then(|tr| PropTrack::sample_keys(&tr.keys, t))
                    .unwrap_or(pr.local_offset)
                    .to_mat4();
                let m = w[pr.socket_bone] * local;
                let off = local.transform_point3(pr.grip_local_pos);
                out.push(
                    "grip",
                    i,
                    off.distance(*socket0.get_or_insert(off)) * unit * 100.,
                );
                {
                    let tip = m.transform_point3(raw.tip) * unit;
                    let butt = m.transform_point3(raw.butt) * unit;
                    if let Some(slot) = hand_slot(pr.socket_bone) {
                        if primary || tips[slot].is_none() {
                            tips[slot] = Some(tip);
                        }
                    }
                    if primary && built_in.is_none() {
                        record_grip(m, butt, tip, reach);
                    }
                    out.push(
                        "weapon_floor",
                        i,
                        ((floor - tip.y.min(butt.y)) * 100.).max(0.),
                    );
                    // A shield's diameter is not a blade. On a worn shield test
                    // its mount against other body parts, not an arbitrary rim.
                    let mut points = [Vec3::ZERO; 9];
                    let count = if worn_on.is_some() && matches!(pr.source,
                        crate::motion_ops::PropSource::Builtin(crate::motion_ops::BuiltinPropKind::Shield)) {
                        points[0] = pos(m) * unit;
                        1
                    } else {
                        for (k, pt) in points.iter_mut().enumerate() {
                            *pt = butt.lerp(tip, (k + 4) as f32 / 12.);
                        }
                        points.len()
                    };
                    let mut penetration = 0f32;
                    for col in colliders.iter().filter(|c| {
                        c.enabled
                            && c.bone_index < w.len()
                            && *worn_on != Some(body.parts[c.bone_index])
                            && matches!(
                                body.parts[c.bone_index],
                                Part::Torso | Part::Head | Part::LeftLeg | Part::RightLeg
                            )
                    }) {
                        let depth = |wm: Mat4, pt: Vec3| {
                            let start = wm.transform_point3(col.offset) * unit;
                            let end = wm.transform_point3(col.end_offset) * unit;
                            let d = end - start;
                            let c = start
                                + d * ((pt - start).dot(d) / d.length_squared().max(1e-10))
                                    .clamp(0., 1.);
                            col.radius * unit - pt.distance(c)
                        };
                        // Adjacent capsules can cover the socket itself (e.g. a
                        // high chest capsule at the neck). Allow only that much
                        // overlap from the bind pose, never a keyed offset.
                        let allowance = if worn_on.is_some() {
                            depth(bind[col.bone_index], pos(bind[pr.socket_bone]) * unit).max(0.)
                        } else {
                            0.
                        };
                        for &pt in &points[..count] {
                            penetration = penetration.max(depth(w[col.bone_index], pt) - allowance);
                        }
                    }
                    out.push("weapon_body", i, penetration * 100.);
                    if primary {
                        point = tip;
                        if let Some(sample) = out.frames.last_mut() {
                            if strike.is_none() && built_in.is_none() && worn_on.is_none() {
                                sample.tip_world = Some(tip);
                            }
                            sample.weapon_axis=(tip-butt).try_normalize();
                        }
                    }
                }
            }
            if let Some(sample) = out.frames.last_mut().filter(|_| strike.is_none()) {
                match q.weapon() {
                    "left" => sample.tip_world = tips[0],
                    "right" => sample.tip_world = tips[1],
                    "dual" => {
                        sample.dual_tips = Some(tips);
                        sample.tip_world = match q.detail.get("side").and_then(Value::as_str) {
                            Some("left") => tips[0],
                            Some("right") => tips[1],
                            _ => tips[1].or(tips[0]),
                        };
                    }
                    _ => {}
                }
            }
            let initial = *arm_start.get_or_insert(point - hip);
            out.push("gesture", i, ((point - hip) - initial).length() * 100. / h);
            // Nothing says which part of a creature without legs or arms acts, so its fastest bone does.
            let whole_step = (rig.kind == "nonhuman" || rig.armless).then(|| {
                let now: Vec<Vec3> = (0..w.len()).map(p).collect();
                let step = last_bones.iter().zip(&now).map(|(a, b): (&Vec3, &Vec3)| a.distance(*b)).fold(0., f32::max);
                last_bones = now;
                step
            });
            if let Some(last) = last_point {
                let v = whole_step.unwrap_or_else(|| point.distance(last)) * rate;
                if v > speed_peak.0 {
                    speed_peak = (v, i)
                }
                strike_path.push(v);
            }
            last_point = Some(point);
        }

        let describe = |v: &SkinnedGroup| json!({
            "bone":s.bones[v.bone].name, "vertex_count":v.vertices.len(),
            "min_clearance_cm":v.minimum, "frame":v.frame, "below_floor_frames":v.below
        });
        out.embedded_weapons = embedded.iter().map(describe).collect();
        out.auxiliary_bones = extras.iter().map(describe).collect();
        for (k, item) in launches.into_iter().enumerate() {
            if let Some((i, v)) = item {
                out.push("swing_knee", i, v);
            }
            if first[k] && !prev[k] && q.loop_required == Some(true) {
                out.steps.push(0);
                step_points.push((0, k));
            }
        }
        if let Some(review) = surface.filter(|r| r.mapped()) { out.surface = Some(review.finish()); }
        out.offhand_observed = !grips.is_empty();
        let drift = crate::upper_body::grip_drifts(&grips, window.is_some(), fps);
        if drift.is_empty() && matches!(q.action.as_str(), "slash" | "thrust" | "guard") {
            // Even the nearest frame is outside the shaft corridor.
            if let Some((i, &(gap, _))) = grips.iter().enumerate().min_by(|a, b| a.1.0.total_cmp(&b.1.0)) {
                out.push("secondary_distance", grip_start + i, gap);
            }
        }
        for (i, movement) in drift {
            out.push("secondary_distance", grip_start + i, grips[i].0);
            out.push("secondary_grip", grip_start + i, movement);
        }
        // Low shuffles can stay inside the hull's contact hysteresis for
        // the whole cycle. Reconstruct swing only from an actual heel AND
        // ball lift, forward transfer, and a subsequent skinned touchdown.
        if q.gait() && !out.animal && out.steps.is_empty() {
            for (k, limb) in feet.iter().enumerate() {
                let j = usize::from(!left(limb.part));
                let mut takeoff = None;
                let low = out.frames.iter().filter(|f| f.side[j].planted())
                    .map(|f| f.side[j].ankle.y).reduce(f32::min);
                let ball_low = out.frames.iter().filter(|f| f.side[j].planted())
                    .filter_map(|f| f.side[j].ball.map(|b| b.y)).reduce(f32::min);
                let (Some(heel), Some(ball)) = (low, ball_low) else { continue };
                for (i, f) in out.frames.iter().enumerate() {
                    let foot = &f.side[j];
                    let Some(tip) = foot.ball else { continue };
                    let lift = (foot.ankle.y - heel).min(tip.y - ball);
                    if lift >= 0.025 && f.side[1-j].planted() {
                        takeoff.get_or_insert((f.t, foot.ankle));
                    } else if lift < 0.012 && foot.planted() {
                        if let Some((t, at)) = takeoff.take() {
                            if f.t - t >= 0.06 && flat(foot.ankle - at).length() >= 0.10 {
                                out.steps.push(i);
                                step_points.push((i, k));
                            }
                        }
                    }
                }
            }
        }
        out.steps.sort_unstable();
        if !head_path.is_empty() {
            out.push("head_bob", 0, span(&head_path) * 100. / h);
            out.push(
                "gaze_changes",
                0,
                gaze_changes as f32 / st.duration() as f32,
            );
        }
        if let Some(r) = out.mean("double_support") {
            out.rows.remove("double_support");
            out.push("double_support", 0, r);
        }
        if let Some(event) = q.event_s.filter(|_| q.action=="hit") {
            let response = (1..=n).find(|&i| {
                out.rows["hip_speed"][i - 1].1 > 0.18 || out.rows["torso_speed"][i - 1].1 > 55.
            });
            if let Some(f) = response {
                out.push("response_s", f, (times[f]-event) as f32);
            }
        }
        if !leg_motion.is_empty() {
            out.push(
                "leg_participation",
                0,
                pct(
                    leg_motion.iter().filter(|&&x| x >= 3.).count(),
                    leg_motion.len(),
                ),
            );
        }
        if !shoulder_heights.is_empty() {
            out.push("shoulder_bob", 0, 50. * span(&shoulder_heights) / h);
        }
        out.push("joint_motion", 0, joint_peak);
        // The weakest beat of either wing in any second of the clip: one flap at the start does not carry the rest.
        let beat = ((WING_BEAT_S * fps).round() as usize).clamp(1, n);
        for way in beats.iter().filter(|v| v.len() > n) {
            for (i, v) in way.windows(beat + 1).enumerate() {
                out.push("wing_beat", i, v.iter().map(|&d| angle(v[0], d)).fold(0., f32::max));
            }
        }
        let main = (0..s.bones.len())
            .filter(|&j| {
                if whole || rig.compact {
                    rig_pairs.iter().any(|&(a, b, _)| j == a || j == b)
                } else {
                    body.limb_of(j).is_some_and(|l| l.joints.contains(&j))
                }
            })
            .collect::<Vec<_>>();
        if !main.is_empty() {
            out.push(
                "participation",
                0,
                pct(main.iter().filter(|&&j| moved_bones[j]).count(), main.len()),
            );
        }
        let offset = flat(hips[n] - hips[0]);
        out.push("travel", n, offset.length());
        if offset.length() > 0.001 {
            out.push("travel_angle", n, axis(offset));
        }
        let vertical = hips.iter().map(|v| v.y).collect::<Vec<_>>();
        out.push("bounce", 0, 100. * span(&vertical) / h);
        // The hub of a legless creature may be a root that never moves. What falls is its top.
        out.push("drop", n, match (rig.kind, tops.first().zip(tops.last())) {
            ("nonhuman", Some((a, b))) => 100. * (a - b) / h,
            _ => 100. * (hips[0].y - hips[n].y) / h,
        });
        out.push(
            "sway",
            0,
            100. * span(
                &hips
                    .iter()
                    .enumerate()
                    .map(|(i, p)| (*p - offset * (times[i] / times[n]) as f32).dot(right))
                    .collect::<Vec<_>>(),
            ) / h,
        );
        if !yaw.is_empty() {
            out.push("torso_turn", 0, span(&yaw) / 2.);
        }
        for swing in swings {
            if !swing.is_empty() {
                out.push("arm_swing", 0, span(&swing) / 2.);
            }
        }
        if let Some(v) = out.mean("gaze_sample") {
            out.push("gaze", 0, v);
        }
        if let Some((a, b)) = pair {
            out.push(
                "support_diff",
                0,
                pct(support[a].abs_diff(support[b]), n + 1),
            );
        }
        if !feet.is_empty() {
            out.push(
                "cadence",
                0,
                out.steps.len() as f32 * 60. / st.duration() as f32,
            );
        }
        if let Some(rows) = out.rows.get("stride") {
            let strides = step_points
                .iter()
                .filter_map(|(i, _)| rows.get(*i).copied())
                .collect::<Vec<_>>();
            for (i, v) in strides {
                out.push("step_length", i, v);
            }
        }
        let mut intervals = out
            .steps
            .windows(2)
            .map(|w| (times[w[1]] - times[w[0]]) as f32)
            .collect::<Vec<_>>();
        if q.loop_required == Some(true) && out.steps.len() >= 2 {
            intervals.push((times[n] + times[out.steps[0]] - times[*out.steps.last().unwrap()]) as f32);
        }
        if intervals.len() >= 2 && intervals.iter().all(|v| *v > 0.) {
            let mean = intervals.iter().sum::<f32>() / intervals.len() as f32;
            if mean > 0. {
                out.push(
                    "rhythm_cv",
                    0,
                    100. * (intervals.iter().map(|x| (x - mean).powi(2)).sum::<f32>()
                        / intervals.len() as f32)
                        .sqrt()
                        / mean,
                );
            }
        }
        let focus = impact
            .map_or(speed_peak.1, |t| (t * fps).round() as usize)
            .clamp(1, (n - 1).max(1));
        let bone = prop
            .map(|p| p.socket_bone)
            .or_else(|| {
                if q.gait() {
                    feet.first().map(|l| l.end())
                } else {
                    arms.first().map(|l| l.end())
                }
            })
            .or(head)
            .unwrap_or(hub);
        let view = crate::attack::view::View::parse(&q.view.clone().unwrap_or_else(|| json!({})))?;
        out.visibility = view.check(self, index, bone, prop_idx, &times, [0, focus, n]);
        let role = if prop_idx.is_some() {
            "weapon"
        } else {
            "socket"
        };
        for row in out.visibility["samples"]
            .as_array()
            .cloned()
            .unwrap_or_default()
        {
            if let Some(v) = row[role]["visible_fraction"].as_f64() {
                out.push(
                    "visible",
                    row["frame"].as_u64().unwrap_or_default() as usize,
                    v as f32 * 100.,
                );
            }
        }
        if speed_peak.0 > 0.001 {
            out.push("peak_time", speed_peak.1, times[speed_peak.1] as f32);
            out.push("peak_speed", speed_peak.1, speed_peak.0);
            let early = strike_path
                .iter()
                .take(speed_peak.1)
                .take_while(|v| **v < 0.15 * speed_peak.0)
                .count();
            let elapsed_pct = |a: usize, b: usize| (100. * (times[b] - times[a]) / times[n]) as f32;
            out.push("accel_pct", speed_peak.1, elapsed_pct(early, speed_peak.1));
            let stop = strike_path
                .iter()
                .skip(speed_peak.1)
                .take_while(|v| **v > 0.15 * speed_peak.0)
                .count();
            out.push("decel_pct", speed_peak.1, elapsed_pct(speed_peak.1, speed_peak.1 + stop));
        }
        Ok(out)
    }
}
#[cfg(test)]
mod rig_tests {
    use super::*;
    use crate::skeleton::{Bone, Skeleton};
    fn sample(nodes: &[(&str, usize)]) -> Skeleton {
        let mut s = Skeleton::default();
        for &(name, parent) in nodes {
            let i = s.bones.len();
            s.bones.push(Bone {
                name: name.into(),
                parent: (i > 0).then_some(parent),
                rest_local: Transform {
                    translation: Vec3::new(if name.contains("_l") { 1. } else { -1. }, -0.2, 0.),
                    ..Transform::IDENTITY
                },
                inverse_bind: Mat4::IDENTITY,
            });
        }
        s
    }
    #[test]
    fn wrapped_chassis_distinguishes_thrusters_and_short_legs() {
        let mut base = vec![("Armature", 0), ("root", 0), ("body", 1)];
        assert_ne!(review_rig(&sample(&base)).kind, "flying");
        base.extend([("prop_l", 2), ("prop_r", 2)]);
        let r = review_rig(&sample(&base));
        assert_eq!((r.kind, r.hub, r.feet.len()), ("flying", Some(2), 0));
        base.truncate(3);
        for (name, tip) in [
            ("leg_front_l_01", "leg_front_l_02"),
            ("leg_front_r_01", "leg_front_r_02"),
            ("leg_back_l_01", "leg_back_l_02"),
            ("leg_back_r_01", "leg_back_r_02"),
        ] {
            let top = base.len();
            base.extend([(name, 2), (tip, top)]);
        }
        let r = review_rig(&sample(&base));
        assert_eq!((r.kind, r.hub, r.feet.len()), ("quadruped", Some(2), 4));
        assert_eq!(
            r.feet.iter().map(|l| l.end()).collect::<Vec<_>>(),
            [4, 6, 8, 10]
        );
    }
    #[test]
    fn a_human_is_not_an_animal_on_request() {
        let s = crate::ik::tests::humanoid_skeleton();
        assert_eq!(review_rig(&s).kind, "human");
        let r = review_rig(&s).asked(&s, Some("nonhuman"));
        assert_eq!((r.kind, r.legless), ("human", false));
    }
    #[test]
    fn only_a_rig_without_any_leg_is_legless() {
        let pot = [("root", 0), ("pot", 0), ("stem_01", 1), ("flower", 2)];
        let s = sample(&pot);
        let r = review_rig(&s).asked(&s, Some("nonhuman"));
        assert_eq!((r.kind, r.legless, r.feet.len()), ("nonhuman", true, 0));
        assert!(r.hub.is_some());
        // Not asked for, it stays what older clips were locked to.
        assert_eq!(review_rig(&s).kind, "human");
        // A carpet lies on corners that hang like legs.
        let mut carpet = vec![("root", 0), ("carpet_mid", 0)];
        for side in ["l", "r"] {
            for k in 1..=3 {
                let up = if k == 1 { 1 } else { carpet.len() - 1 };
                carpet.push((Box::leak(format!("corner_{side}_0{k}").into_boxed_str()), up));
            }
        }
        assert!(review_rig(&sample(&carpet)).legless);
        // The same shape under names that say nothing is read as legs, and one leg bone anywhere is enough.
        let blank: Vec<_> = carpet.iter().enumerate().map(|(i, b)| (&*Box::leak(format!("bone_{i}{}", if b.0.contains("_l") { "_l" } else { "" }).into_boxed_str()), b.1)).collect();
        assert!(!review_rig(&sample(&blank)).legless);
        for leg in ["thigh_l", "calf_r", "Foot_L", "front_foot_r", "LeftUpLeg", "RightToeBase"] {
            let mut bones = pot.to_vec();
            bones.push((leg, 1));
            assert!(!review_rig(&sample(&bones)).legless, "{leg}");
        }
    }
    #[test]
    fn special_styles_keep_incompatible_requirements_out() {
        use crate::motion_style::resolve;
        for (rig, action) in [("winged", "walk"), ("multiped", "run"), ("flying", "idle")] {
            let req = json!({"action":action,"preset":"beast","rig":rig});
            let style = resolve(&req).unwrap();
            assert!(style.request.animal());
            assert!(!style.rules.contains_key("support_knee"));
            let mut bad = req.clone();
            bad["required"] = json!(["support_knee"]);
            assert!(resolve(&bad).is_err());
        }
        assert!(resolve(&json!({"action":"walk","preset":"beast","rig":"flying"})).is_err());
        assert!(resolve(&json!({"action":"idle","preset":"wolf","rig":"multiped"})).is_err());
    }
}
