use std::collections::{BTreeMap, BTreeSet};

use glam::{Mat3, Mat4, Quat, Vec3};
use serde::{Deserialize, Serialize};

use crate::clip::slerp_shortest;
use crate::ik::{
    apply_world_rotation_delta, auto_detect_two_bone_chain, detect_humanoid_chains, solve_limb_ik, BodyPartGroup,
};
use crate::layer::{LayerMode, LayerStack};
use crate::limbs::{read_body, Limb};
use crate::pose_tools::{
    collect_subtree_bones, filter_leaf_selected_bones, find_pelvis_or_root_bone,
    set_world_rotation,
};
use crate::skeleton::{Skeleton, Transform};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BodyCollider {
    pub bone_index: usize,
    pub offset: Vec3,
    pub end_offset: Vec3,
    pub radius: f32,
    pub enabled: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PhysicsToolMode {
    SpringChain,
    BallisticImpact,
    Ragdoll,
    SelfCollision,
    WeaponInertia,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PhysicsRangeConfig {
    pub use_subrange: bool,
    pub start_time: f64,
    pub end_time: f64,
    pub blend_sec: f64,
}

impl Default for PhysicsRangeConfig {
    fn default() -> Self {
        Self {
            use_subrange: false,
            start_time: 0.0,
            end_time: 1.0,
            blend_sec: 0.12,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpringChainConfig {
    pub stiffness: f32,
    pub damping: f32,
    pub gravity_y: f32,
    pub wind_dir: Vec3,
    pub wind_strength: f32,
    pub wind_turbulence: f32,
    pub loop_warmup_passes: u32,
    pub use_colliders: bool,
    pub floor_y: Option<f32>,
    /// Multiplies gravity. Gravity is applied per metre of bone, so at 1.0 a chain droops by
    /// about the same angle whether its bones are 5 cm or 50 cm long.
    #[serde(default = "default_one")]
    pub gravity_scale: f32,
    /// Stiffness at the chain's last bone relative to its first (1.0 = even). Below 1.0 the
    /// tip swings more freely than the root, as hair and tails do.
    #[serde(default = "default_one")]
    pub tip_stiffness_scale: f32,
    /// When baking the whole clip of a looping animation, make the last frame match the first.
    #[serde(default = "default_true")]
    pub seamless_loop: bool,
    /// Left-to-right width in metres of the cloth one bone carries. Above 0 its edges are kept out
    /// of the colliders too, not only the bone's own line; 0 checks the line alone.
    #[serde(default)]
    pub cloth_width_m: f32,
}

fn default_one() -> f32 {
    1.0
}

fn default_true() -> bool {
    true
}

impl Default for SpringChainConfig {
    fn default() -> Self {
        Self {
            stiffness: 18.0,
            damping: 0.25,
            gravity_y: -9.81,
            wind_dir: Vec3::new(1.0, 0.0, 0.0),
            wind_strength: 0.0,
            wind_turbulence: 0.35,
            loop_warmup_passes: 1,
            use_colliders: true,
            floor_y: Some(0.0),
            gravity_scale: 1.0,
            tip_stiffness_scale: 1.0,
            seamless_loop: true,
            cloth_width_m: 0.0,
        }
    }
}

/// Bone length at which gravity and wind act at full strength in the spring solver.
const SPRING_REFERENCE_LENGTH_M: f32 = 1.0;

/// Default radius of a bone with no collider of its own in self-collision, for a 1.7 m body.
const SELF_COLLISION_DEFAULT_OWN_RADIUS_M: f32 = 0.025;
/// How far particles are kept outside colliders, for a 1.7 m body.
const COLLIDER_PUSH_MARGIN_M: f32 = 0.015;
/// Ankle-to-head joint span of the 1.7 m body the fixed distances in this file were tuned for.
const REFERENCE_JOINT_SPAN_M: f32 = 1.55;

/// Size of the character relative to a 1.7 m adult, from the rest pose (ankle joint to the
/// highest joint), or for other creatures the longest side of the body without wings and tail.
/// The fixed distances used by the solvers (margins, default radii, virtual tip lengths) are
/// multiplied by it, so a 30 cm doll or a 5 m giant behaves like a person of normal size.
/// Rigs without limbs or a head (props, loose chains) keep 1.0.
pub fn char_scale(skeleton: &Skeleton) -> f32 {
    let world = skeleton.compute_world_matrices(&skeleton.rest_pose());
    body_scale_from_rest(skeleton, &world)
}

fn body_scale_from_rest(skeleton: &Skeleton, world: &[Mat4]) -> f32 {
    raw_body_scale(skeleton, world).clamp(0.05, 20.0)
}

// Solver margins are capped, but unit detection needs the original scale.
pub(crate) fn raw_body_scale(skeleton: &Skeleton, world: &[Mat4]) -> f32 {
    let at = |b: usize| world[b].w_axis.truncate();
    let chains = detect_humanoid_chains(skeleton);
    let span = if let (Some(l), Some(r)) = (chains.left_leg, chains.right_leg) {
        let top = world.iter().map(|m| m.w_axis.y).filter(|y| y.is_finite()).fold(f32::NEG_INFINITY, f32::max);
        top - at(l.end).y.min(at(r.end).y)
    } else {
        let body = read_body(skeleton);
        if body.limbs.is_empty() && !body.parts.contains(&BodyPartGroup::Head) {
            return 1.0;
        }
        use BodyPartGroup::*;
        let solid = (0..world.len()).filter(|&b| {
            matches!(body.parts[b], Torso | Head | LeftArm | RightArm | LeftLeg | RightLeg)
                && body.hub.is_none_or(|h| ancestor_path(skeleton, b).contains(&h))
        });
        let (low, high) = solid.map(at).fold((Vec3::MAX, Vec3::MIN), |(l, h), p| (l.min(p), h.max(p)));
        (high - low).max_element()
    };
    if !span.is_finite() || span < 1e-3 {
        return 1.0;
    }
    span / REFERENCE_JOINT_SPAN_M
}

/// Character size, and per bone the factor that turns a distance tuned in metres for a
/// 1.7 m body into that bone's own local units (which differ when an armature is scaled).
struct ScaleInfo {
    body: f32,
    units: Vec<f32>,
}

impl ScaleInfo {
    fn of(skeleton: &Skeleton) -> Self {
        let rest_world = skeleton.compute_world_matrices(&skeleton.rest_pose());
        let body = body_scale_from_rest(skeleton, &rest_world);
        let units = rest_world
            .iter()
            .map(|m| {
                let s = m.x_axis.truncate().length();
                if s.is_finite() && s > 1e-6 {
                    body / s
                } else {
                    body
                }
            })
            .collect();
        Self { body, units }
    }

    fn local(&self, bone: usize) -> f32 {
        self.units.get(bone).copied().unwrap_or(self.body)
    }
}

fn active_ancestor_count(skeleton: &Skeleton, bone: usize, active: &BTreeSet<usize>) -> usize {
    let mut count = 0;
    let mut cur = skeleton.bones.get(bone).and_then(|b| b.parent);
    let mut guard = 0;
    while let Some(p) = cur {
        if active.contains(&p) {
            count += 1;
        }
        cur = skeleton.bones.get(p).and_then(|b| b.parent);
        guard += 1;
        if guard > skeleton.bones.len() {
            break;
        }
    }
    count
}

#[derive(Debug, Clone, Copy)]
struct SpringParticle {
    pos: Vec3,
    vel: Vec3,
    swing: Quat,
    in_contact: bool,
}

#[derive(Debug, Clone, Default)]
pub struct SpringLiveState {
    particles: BTreeMap<usize, SpringParticle>,
    /// The animated pose of the last step, kept while cloth has a width.
    last_pose: Vec<Transform>,
}

impl SpringLiveState {
    pub fn reset(&mut self) {
        self.particles.clear();
        self.last_pose.clear();
    }

    #[allow(clippy::too_many_arguments)]
    pub fn step(
        &mut self,
        skeleton: &Skeleton,
        anim_pose: &[Transform],
        selected_bones: &[usize],
        cfg: &SpringChainConfig,
        colliders: &[BodyCollider],
        time_sec: f64,
        dt: f32,
    ) -> Vec<Transform> {
        // At most 13 degrees per input frame, shared by all interpolated body steps.
        let max_turn = 13.0_f32.to_radians() * (dt * 60.0).clamp(0.0, 1.0);
        let last = std::mem::take(&mut self.last_pose);
        if cfg.use_colliders && cfg.cloth_width_m > 0.0 {
            self.last_pose = anim_pose.to_vec();
            if last.len() == anim_pose.len() && dt.is_finite() && dt > 0.0 {
                // A fast kick crosses the whole cloth within one frame, so the body moves in
                // small steps too instead of jumping to where the frame ends.
                let steps = ((dt * 120.0).ceil() as usize).clamp(1, 8);
                for k in 1..steps {
                    let u = k as f32 / steps as f32;
                    let between: Vec<Transform> =
                        last.iter().zip(anim_pose).map(|(&a, &b)| blend_transform(a, b, u)).collect();
                    let t = time_sec + dt as f64 * (k - 1) as f64 / steps as f64;
                    self.advance(skeleton, &between, selected_bones, cfg, colliders, t, dt / steps as f32, max_turn / steps as f32);
                }
                let t = time_sec + dt as f64 * (steps - 1) as f64 / steps as f64;
                return self.advance(skeleton, anim_pose, selected_bones, cfg, colliders, t, dt / steps as f32, max_turn / steps as f32);
            }
        }
        self.advance(skeleton, anim_pose, selected_bones, cfg, colliders, time_sec, dt, max_turn)
    }

    #[allow(clippy::too_many_arguments)]
    fn advance(
        &mut self,
        skeleton: &Skeleton,
        anim_pose: &[Transform],
        selected_bones: &[usize],
        cfg: &SpringChainConfig,
        colliders: &[BodyCollider],
        time_sec: f64,
        dt: f32,
        max_turn: f32,
    ) -> Vec<Transform> {
        let mut out = anim_pose.to_vec();
        let n = skeleton.bones.len().min(out.len());
        if n == 0 || selected_bones.is_empty() {
            return out;
        }

        let active_bones = collect_unique_sorted_bones(selected_bones, n);
        if active_bones.is_empty() {
            return out;
        }
        let active_set: BTreeSet<usize> = active_bones.iter().copied().collect();
        // Capsules of the swinging bones themselves overlap along the chain and between the strips
        // of one cape, so they would keep pushing the cloth out of its own way.
        let colliders: Vec<BodyCollider> =
            colliders.iter().filter(|c| !active_set.contains(&c.bone_index)).cloned().collect();

        let anim_world = skeleton.compute_world_matrices(anim_pose);
        let rest_world = skeleton.compute_world_matrices(&skeleton.rest_pose());
        let safe_dt = if dt.is_finite() && dt > 0.0 {
            dt.min(0.1)
        } else {
            0.0
        };
        let substeps = if safe_dt > 0.0 {
            ((safe_dt / (1.0 / 120.0)).ceil() as usize).clamp(1, 8)
        } else {
            0
        };
        let sub_dt = if substeps > 0 {
            safe_dt / substeps as f32
        } else {
            0.0
        };

        let scale = ScaleInfo::of(skeleton);
        let base_stiffness = cfg.stiffness.max(0.0);
        let tip_scale = cfg.tip_stiffness_scale.max(0.0);
        let gravity_y = cfg.gravity_y * cfg.gravity_scale;
        let wind_dir = cfg.wind_dir.normalize_or(Vec3::X);
        // Depth of each bone inside the selected chain(s), for the root-to-tip stiffness ramp.
        let depths: BTreeMap<usize, usize> = active_bones
            .iter()
            .map(|&b| (b, active_ancestor_count(skeleton, b, &active_set)))
            .collect();
        let max_depth = depths.values().copied().max().unwrap_or(0);

        // Process in topological order (parent < child) so parent spring rotations propagate cleanly.
        for &b in &active_bones {
            let cur_world = skeleton.compute_world_matrices(&out);
            let pivot = cur_world[b].transform_point3(Vec3::ZERO);

            let primary_child = find_primary_child(skeleton, b, &active_set);
            let (anim_tip_vec, cur_tip_world, bone_len) = if let Some(c) = primary_child {
                let anim_p = anim_world[b].transform_point3(Vec3::ZERO);
                let anim_c = anim_world[c].transform_point3(Vec3::ZERO);
                let cur_c = cur_world[c].transform_point3(Vec3::ZERO);
                let vec = anim_c - anim_p;
                let len = vec.length();
                (vec, cur_c, len)
            } else {
                let tip_local = virtual_leaf_tip_local(skeleton, b, scale.local(b));
                let anim_p = anim_world[b].transform_point3(Vec3::ZERO);
                let anim_c = anim_world[b].transform_point3(tip_local);
                let cur_c = cur_world[b].transform_point3(tip_local);
                let vec = anim_c - anim_p;
                let len = vec.length();
                (vec, cur_c, len)
            };

            if bone_len < 1e-5 {
                continue;
            }

            let ramp = if max_depth > 0 {
                depths.get(&b).copied().unwrap_or(0) as f32 / max_depth as f32
            } else {
                0.0
            };
            let stiffness = base_stiffness * (1.0 + (tip_scale - 1.0) * ramp);
            let damp_rate = 2.0 * cfg.damping.max(0.0) * stiffness.max(0.25).sqrt();
            // Spring pull grows with how far the tip is off (metres), so gravity and wind are
            // scaled by the bone length too: the droop angle then no longer depends on length.
            let len_scale = bone_len / SPRING_REFERENCE_LENGTH_M;

            // A tail was modelled and posed under gravity, so what holds it up is already in the pose and turns with
            // the body the chain hangs from. It only takes away from gravity: standing, nothing sags, and a body on
            // its side lets its tail down.
            let chain_root = std::iter::successors(Some(b), |&p| skeleton.bones[p].parent)
                .take_while(|p| active_set.contains(p))
                .last()
                .unwrap_or(b);
            let chain_parent = skeleton.bones[chain_root].parent;
            let body_turn = chain_parent.map_or(Quat::IDENTITY, |p| {
                world_rot_of(anim_world[p]) * world_rot_of(rest_world[p]).inverse()
            });
            let held_up = (anim_tip_vec / bone_len).cross(body_turn * Vec3::new(0.0, gravity_y.clamp(-9.81, 0.0), 0.0));

            // Use the original animated tip, including the virtual tip of a leaf.
            let original_y = anim_world[b].w_axis.y + anim_tip_vec.y;
            let floor = cfg.floor_y.map(|y| {
                // The parent may already have sagged. Do not lever the tip back up against it.
                // Even when the character falls, keep the ground (or an explicit lower floor).
                if original_y < y {
                    original_y.min(pivot.y + anim_tip_vec.y).max(y.min(0.0))
                } else {
                    y
                }
            });
            let contact = SpringContact {
                chain_root,
                rest_tip: rest_world[b].transform_point3(cur_world[b].inverse().transform_point3(cur_tip_world)),
                rest_world: &rest_world,
            };
            let cloth = (cfg.use_colliders && cfg.cloth_width_m > 0.0).then(|| {
                ClothSpan::of(
                    skeleton,
                    &contact,
                    &anim_world,
                    &cur_world,
                    b,
                    primary_child.unwrap_or(b),
                    cfg.cloth_width_m,
                    COLLIDER_PUSH_MARGIN_M * scale.body,
                    &colliders,
                    &active_set,
                )
            });

            let goal_pos = pivot + anim_tip_vec;
            let mut contact_step = skeleton.bones[b].parent
                .filter(|p| active_set.contains(p))
                .and_then(|p| self.particles.get(&p))
                .is_some_and(|p| p.in_contact);
            let particle = self.particles.entry(b).or_insert(SpringParticle {
                pos: goal_pos,
                vel: Vec3::ZERO,
                swing: Quat::IDENTITY,
                in_contact: false,
            });
            if !particle.pos.is_finite() || !particle.vel.is_finite() {
                particle.pos = goal_pos;
                particle.vel = Vec3::ZERO;
            }

            if substeps > 0 {
                let mut pos = particle.pos;
                let mut vel = particle.vel;
                for s in 0..substeps {
                    let t_sub = time_sec + (s as f64) * (sub_dt as f64);
                    let a_spring = (goal_pos - pos) * stiffness;
                    let along = (pos - pivot) / bone_len;
                    let (axis, pull) = along.cross(Vec3::Y * gravity_y).normalize_and_length();
                    let a_grav = axis.cross(along) * (pull - held_up.dot(axis).clamp(0.0, pull)) * len_scale;
                    let a_wind = if cfg.wind_strength.abs() > 1e-5 {
                        let phase = (t_sub as f32) * 3.7
                            + (b as f32) * 1.31
                            + pos.x * 2.1
                            + pos.z * 1.7;
                        let turb = Vec3::new(
                            (phase * 1.13).sin(),
                            (phase * 0.79 + 1.1).cos() * 0.4,
                            (phase * 1.47 + 2.3).sin(),
                        );
                        (wind_dir + turb * cfg.wind_turbulence.max(0.0))
                            * (cfg.wind_strength * len_scale)
                    } else {
                        Vec3::ZERO
                    };

                    vel += (a_spring + a_grav + a_wind) * sub_dt;
                    vel *= (-damp_rate * sub_dt).exp();
                    pos += vel * sub_dt;

                    if let Some(fy) = floor {
                        if pos.y < fy {
                            pos.y = fy;
                            if vel.y < 0.0 {
                                vel.y = 0.0;
                            }
                        }
                    }

                    if cfg.use_colliders && !colliders.is_empty() {
                        let before = pos;
                        if let Some(cloth) = &cloth {
                            cloth.push_out(&mut pos, &mut vel, pivot, bone_len);
                        } else {
                            let check_bone = primary_child.unwrap_or(b);
                            push_point_out_of_colliders(
                                &mut pos,
                                Some(&mut vel),
                                COLLIDER_PUSH_MARGIN_M * scale.body,
                                check_bone,
                                skeleton,
                                &cur_world,
                                &colliders,
                                Some(&contact),
                            );
                        }
                        contact_step |= pos != before;
                    }

                    // Enforce exact bone length from pivot.
                    let offset = pos - pivot;
                    let dir = offset.normalize_or(anim_tip_vec.normalize_or(Vec3::Y));
                    pos = pivot + dir * bone_len;

                    // Remove radial velocity component to prevent energy buildup along the bone axis.
                    let radial = vel.dot(dir);
                    vel -= dir * radial;
                }
                particle.pos = pos;
                particle.vel = vel;
            }

            let cur_dir = (cur_tip_world - pivot).normalize_or(Vec3::Y);
            let new_dir = (particle.pos - pivot).normalize_or(cur_dir);
            let dq_world = safe_rotation_arc(cur_dir, new_dir);
            let p_rot = parent_world_rot(skeleton, &cur_world, b);
            let mut swing = (p_rot.inverse() * dq_world * p_rot).normalize();
            // A correction at the root can whip a tip that never touches the body itself.
            // Limit the change in local spring rotation over the whole step (including release),
            // keeping authored animation and free motion independent of the contact budget.
            if safe_dt > 0.0 && cfg.use_colliders && (contact_step || particle.in_contact) {
                let angle = particle.swing.angle_between(swing);
                if angle > max_turn {
                    swing = slerp_shortest(particle.swing, swing, max_turn / angle);
                    let dir = (p_rot * swing * p_rot.inverse()) * cur_dir;
                    particle.pos = pivot + dir * bone_len;
                    particle.vel -= dir * particle.vel.dot(dir);
                }
            }
            particle.swing = swing;
            particle.in_contact = contact_step;
            out[b].rotation = (swing * out[b].rotation).normalize();
        }

        out
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BallisticConfig {
    pub gravity_scale: f32,
    pub impact_duration: f64,
    pub impact_depth_m: f32,
    pub spine_pitch_deg: f32,
    pub lock_feet_on_land: bool,
}

impl Default for BallisticConfig {
    fn default() -> Self {
        Self {
            gravity_scale: 1.0,
            impact_duration: 0.25,
            impact_depth_m: 0.14,
            spine_pitch_deg: 14.0,
            lock_feet_on_land: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RagdollConfig {
    pub gravity_y: f32,
    pub active_follow: f32,
    pub damping: f32,
    pub impulse_world: Vec3,
    pub floor_y: f32,
    pub bounce: f32,
    pub apply_joint_limits: bool,
}

impl Default for RagdollConfig {
    fn default() -> Self {
        Self {
            gravity_y: -9.81,
            active_follow: 0.15,
            damping: 0.25,
            impulse_world: Vec3::new(0.0, 0.0, -3.5),
            floor_y: 0.0,
            bounce: 0.2,
            apply_joint_limits: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SelfCollisionConfig {
    pub margin: f32,
    pub strength: f32,
    pub iterations: usize,
    /// Keep the push-out inside the joint limits (knees and elbows don't bend backward).
    #[serde(default = "default_true")]
    pub apply_joint_limits: bool,
    /// `(bone, collider bone)` pairs that never push each other, set by the user.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ignore_pairs: Vec<(usize, usize)>,
}

impl SelfCollisionConfig {
    /// True when the user told the solver to let `bone` and the collider on `col_bone` overlap.
    pub fn ignores(&self, bone: usize, col_bone: usize) -> bool {
        self.ignore_pairs
            .iter()
            .any(|&(a, b)| (a == bone && b == col_bone) || (a == col_bone && b == bone))
    }
}

impl Default for SelfCollisionConfig {
    fn default() -> Self {
        Self {
            margin: 0.02,
            strength: 0.85,
            iterations: 4,
            apply_joint_limits: true,
            ignore_pairs: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WeaponInertiaConfig {
    pub mass_kg: f32,
    pub stiffness: f32,
    pub damping_ratio: f32,
    pub max_lag_deg: f32,
    pub weapon_length_m: f32,
}

impl Default for WeaponInertiaConfig {
    fn default() -> Self {
        Self {
            mass_kg: 2.5,
            stiffness: 35.0,
            damping_ratio: 0.45,
            max_lag_deg: 28.0,
            weapon_length_m: 1.0,
        }
    }
}

fn is_physics_helper(name: &str) -> bool {
    let lower = name.rsplit([':', '|']).next().unwrap_or(name).to_ascii_lowercase();
    let token = lower.split(|c: char| !c.is_ascii_alphabetic()).next().unwrap_or_default();
    ["phys_", "cape", "tabard", "cloth", "skirt", "tent_", "ear_", "sac_"]
        .iter().any(|prefix| lower.starts_with(prefix))
        || matches!(token, "tail" | "chain" | "jess" | "bag" | "bell" | "coat" | "hair" | "apron" | "scarf")
}

/// Automatically generates capsule/sphere body colliders from skeleton hierarchy and the skin of each
/// bone (`Model::bone_local_skin`, empty without a mesh).
pub fn auto_generate_colliders(skeleton: &Skeleton, bone_skin: &[Vec<Vec3>]) -> Vec<BodyCollider> {
    let n = skeleton.bones.len();
    let mut colliders = Vec::new();
    if n == 0 {
        return colliders;
    }
    let scale = ScaleInfo::of(skeleton);
    let excluded: Vec<_> = skeleton.bones.iter().map(|b| is_physics_helper(&b.name)).collect();
    let skin_of = |i: usize| bone_skin.get(i).filter(|pts| pts.iter().any(|&p| p != Vec3::ZERO));
    let has_mesh = (0..n).any(|i| !excluded[i] && skin_of(i).is_some());
    let above_hips: Vec<usize> = find_pelvis_or_root_bone(skeleton)
        .map_or_else(Vec::new, |p| ancestor_path(skeleton, p)[1..].to_vec());
    let is_helper = |name_l: &str| name_l.contains("twist") || name_l.contains("ik") || name_l.contains("ctrl");

    for (i, bone) in skeleton.bones.iter().enumerate() {
        // Size limits below are in metres for a 1.7 m body; `k` converts them to this bone's units.
        let k = scale.local(i);
        let name_l = bone.name.to_ascii_lowercase();
        if excluded[i] || is_helper(&name_l)
            || name_l.contains("finger")
            || name_l.contains("thumb")
            || name_l.contains("index")
            || name_l.contains("middle")
            || name_l.contains("ring")
            || name_l.contains("pinky")
            || name_l.contains("eye")
            || name_l.contains("jaw")
            || name_l.contains("toe")
        {
            continue;
        }
        let named_radius = infer_collider_radius(&name_l).map(|r| r * k);
        let hull_pts = skin_of(i);
        // Armature, root and other bones that carry no skin are not part of the body.
        if hull_pts.is_none() && (above_hips.contains(&i) || (has_mesh && named_radius.is_none())) {
            continue;
        }

        let mut direct_children: Vec<usize> = skeleton
            .bones
            .iter()
            .enumerate()
            .filter_map(|(ci, cb)| (cb.parent == Some(i) && !excluded[ci]).then_some(ci))
            .collect();
        // The capsule runs to the next joint, which a twist helper is not.
        direct_children.sort_by_key(|&c| is_helper(&skeleton.bones[c].name.to_ascii_lowercase()));

        if let Some(pts) = hull_pts {
            let mut min_p = Vec3::splat(f32::INFINITY);
            let mut max_p = Vec3::splat(f32::NEG_INFINITY);
            let mut sum = Vec3::ZERO;
            let mut count = 0usize;
            for &p in pts {
                if p.is_finite() {
                    min_p = min_p.min(p);
                    max_p = max_p.max(p);
                    sum += p;
                    count += 1;
                }
            }
            if count == 0 {
                continue;
            }
            let center = sum / count as f32;
            let extent = max_p - min_p;

            // Choose primary axis along child bone or longest AABB axis.
            let (offset, end_offset) = if let Some(&c) = direct_children.first() {
                let c_off = skeleton.bones[c].rest_local.translation;
                if c_off.length() > 0.03 * k {
                    (c_off * 0.15, c_off * 0.85)
                } else {
                    capsule_endpoints_from_aabb(center, extent)
                }
            } else {
                capsule_endpoints_from_aabb(center, extent)
            };

            // A distant blade end measures length, not thickness. Keep the old fallback for
            // sparse meshes and spheres, where the side of the segment has too few samples.
            let axis = end_offset - offset;
            let len_sq = axis.length_squared();
            let mut dist = Vec::new();
            if len_sq > 1e-10 {
                for &p in pts {
                    let t = (p - offset).dot(axis) / len_sq;
                    if (0.0..=1.0).contains(&t) {
                        dist.push(p.distance(offset + axis * t));
                    }
                }
            }
            if dist.len() < 8 {
                dist.clear();
                dist.extend(pts.iter().filter(|p| p.is_finite())
                    .map(|&p| p.distance(closest_point_on_segment(p, offset, end_offset))));
            }
            dist.sort_by(f32::total_cmp);
            let percentile = |p: usize| dist[(dist.len() - 1) * p / 100];
            // Coats and skirts can dominate the leg weights. Let the inner skin raise the
            // scale-based cap on genuinely thick legs, e.g. armoured or oversized creatures.
            let radius = match name_l.rsplit([':', '|']).next().unwrap_or_default() {
                name if name.starts_with("calf") => percentile(40).min((0.08 * k).max(percentile(10))),
                name if name.starts_with("thigh") => percentile(40).min((0.13 * k).max(percentile(20))),
                _ => percentile(60),
            }.clamp(0.025 * k, 0.35 * k);
            colliders.push(BodyCollider {
                bone_index: i,
                offset,
                end_offset,
                radius,
                enabled: true,
            });
            continue;
        }

        // Fallback without mesh hull: infer from bone name and child offset.
        if let Some(&c) = direct_children.first() {
            let c_off = skeleton.bones[c].rest_local.translation;
            let seg_len = c_off.length();
            if seg_len > 0.03 * k {
                let radius =
                    named_radius.unwrap_or_else(|| (seg_len * 0.22).clamp(0.03 * k, 0.15 * k));
                colliders.push(BodyCollider {
                    bone_index: i,
                    offset: c_off * 0.15,
                    end_offset: c_off * 0.85,
                    radius,
                    enabled: true,
                });
            } else if let Some(r) = named_radius {
                colliders.push(BodyCollider {
                    bone_index: i,
                    offset: Vec3::ZERO,
                    end_offset: Vec3::ZERO,
                    radius: r,
                    enabled: true,
                });
            }
        } else if let Some(r) = named_radius {
            colliders.push(BodyCollider {
                bone_index: i,
                offset: Vec3::ZERO,
                end_offset: Vec3::ZERO,
                radius: r,
                enabled: true,
            });
        }
    }

    // The sizes above are in each bone's local units, but every solver reads the radius in world
    // metres. On an armature scaled by 0.01 the capsules came out 100 times too thick.
    for c in &mut colliders {
        c.radius *= scale.body / scale.local(c.bone_index);
    }

    // Broad armour can make a spine capsule wider than both shoulders together.
    let chains = detect_humanoid_chains(skeleton);
    if let (Some(left), Some(right)) = (chains.left_arm, chains.right_arm) {
        let rest = skeleton.compute_world_matrices(&skeleton.rest_pose());
        let shoulder = |i: usize| rest[i].w_axis.truncate();
        let half_width = shoulder(left.upper).distance(shoulder(right.upper)) * 0.5;
        if half_width > 1e-4 && !read_body(skeleton).four_legged {
            for c in colliders.iter_mut().filter(|c| chains.spine_chain.contains(&c.bone_index)) {
                c.radius = c.radius.min(half_width);
            }
        }
    }

    // Guarantee at least one collider for minimal test skeletons if none matched above.
    if colliders.is_empty() {
        let Some(bone_index) = excluded.iter().position(|&skip| !skip) else { return colliders };
        colliders.push(BodyCollider {
            bone_index,
            offset: Vec3::ZERO,
            end_offset: Vec3::ZERO,
            radius: 0.1,
            enabled: true,
        });
    }

    colliders
}

/// Pushes penetrating bones out of enabled body colliders using 2-bone IK (or parent rotation fallback).
pub fn resolve_self_collision_pose(
    skeleton: &Skeleton,
    pose: &[Transform],
    selected_bones: &[usize],
    colliders: &[BodyCollider],
    cfg: &SelfCollisionConfig,
) -> Vec<Transform> {
    let n = skeleton.bones.len().min(pose.len());
    if n == 0 || colliders.is_empty() || cfg.strength <= 1e-5 {
        return pose.to_vec();
    }
    CollisionSolver::new(skeleton, selected_bones, colliders, cfg, n).resolve(pose)
}

struct CollisionTarget<'a> {
    bone: usize,
    /// The point that is kept outside, in the space of the bone: the joint itself, but for `watch_ends`.
    at: Vec3,
    movers: Option<(usize, usize)>,
    pairs: Vec<(&'a BodyCollider, f32)>,
}

/// Only the pose changes between frames. Keep the rest-pose exclusions, IK chains
/// and (on the first push) the joint limits for the duration of this bake.
pub(crate) struct CollisionSolver<'a> {
    skeleton: &'a Skeleton,
    cfg: &'a SelfCollisionConfig,
    has_enabled: bool,
    targets: Vec<CollisionTarget<'a>>,
    limiter: std::cell::OnceCell<crate::anatomy::Limiter>,
}

impl<'a> CollisionSolver<'a> {
    pub(crate) fn new(
        skeleton: &'a Skeleton,
        selected_bones: &[usize],
        colliders: &'a [BodyCollider],
        cfg: &'a SelfCollisionConfig,
        n: usize,
    ) -> Self {
        let mut solver = Self {
            skeleton,
            cfg,
            has_enabled: colliders.iter().any(|c| c.enabled),
            targets: Vec::new(),
            limiter: Default::default(),
        };
        let enabled: Vec<_> = colliders.iter()
            .filter(|c| c.enabled && c.radius > 1e-4 && c.bone_index < n)
            .collect();
        if n == 0 || !solver.has_enabled {
            return solver;
        }
        let rest = skeleton.compute_world_matrices(&skeleton.rest_pose());
        let default_radius = SELF_COLLISION_DEFAULT_OWN_RADIUS_M * body_scale_from_rest(skeleton, &rest);
        let body = read_body(skeleton);
        for b in self_collision_targets(skeleton, selected_bones, n) {
            let p = rest[b].transform_point3(Vec3::ZERO);
            let own = enabled.iter().find(|c| c.bone_index == b).map_or(default_radius, |c| c.radius * 0.5);
            let mut pairs = Vec::new();
            for &col in &enabled {
                if is_collider_self_or_adjacent(skeleton, b, col.bone_index) || cfg.ignores(b, col.bone_index) {
                    continue;
                }
                // Overlap at rest is part of the rig, e.g. thigh against hip.
                let wm = rest[col.bone_index];
                let a = wm.transform_point3(col.offset);
                let c = wm.transform_point3(col.end_offset);
                let min_d = col.radius + own + cfg.margin.max(0.0);
                if (p - closest_point_on_segment(p, a, c)).length() < min_d {
                    continue;
                }
                pairs.push((col, min_d));
            }
            // An elbow may swing its upper arm, never the clavicle or spine above it.
            let movers = two_bone_movers(skeleton, b).filter(|&(root, mid)| {
                !selected_bones.is_empty() || body.limb_of(b)
                    .is_some_and(|l| l.joints.contains(&root) && l.joints.contains(&mid))
            });
            solver.targets.push(CollisionTarget { bone: b, at: Vec3::ZERO, movers, pairs });
        }
        solver
    }

    /// Whether any point is held against any capsule. Without one nothing was measured.
    pub(crate) fn measures(&self) -> bool {
        self.targets.iter().any(|t| !t.pairs.is_empty())
    }

    /// For review only: legs the limb reader does not know, each as its last bone and the end of its skin. The joint and
    /// the end are both held against the capsules, with the exclusions `new` uses. The end is one link below its bone.
    pub(crate) fn watch_ends(&mut self, ends: &[(usize, Vec3)], colliders: &'a [BodyCollider]) {
        let rest = self.skeleton.compute_world_matrices(&self.skeleton.rest_pose());
        let default_radius = SELF_COLLISION_DEFAULT_OWN_RADIUS_M * body_scale_from_rest(self.skeleton, &rest);
        let parent = |b: usize| self.skeleton.bones[b].parent;
        for (bone, at) in ends.iter().flat_map(|&(b, end)| [(b, Vec3::ZERO), (b, end)]) {
            let p = rest[bone].transform_point3(at);
            let own = colliders.iter().find(|c| c.enabled && c.bone_index == bone).map_or(default_radius, |c| c.radius * 0.5);
            let near = |col: usize| if at == Vec3::ZERO { is_collider_self_or_adjacent(self.skeleton, bone, col) }
                else { col == bone || parent(bone) == Some(col) || parent(col) == Some(bone) };
            let pairs = colliders.iter().filter(|c| c.enabled && c.radius > 1e-4 && c.bone_index < rest.len() && !near(c.bone_index))
                .map(|c| (c, c.radius + own))
                .filter(|(c, reach)| {
                    let m = rest[c.bone_index];
                    p.distance(closest_point_on_segment(p, m.transform_point3(c.offset), m.transform_point3(c.end_offset))) >= *reach
                }).collect();
            self.targets.push(CollisionTarget { bone, at, movers: None, pairs });
        }
    }

    /// Restrict both ends before taking the maximum, only for the review solver.
    pub(crate) fn retain_skin_pairs(&mut self, body: &[bool]) {
        self.targets.retain(|t| body[t.bone]);
        for t in &mut self.targets {
            t.pairs.retain(|(c, _)| body[c.bone_index]);
        }
    }

    /// Read the same rest-pose exclusions and body pairs as the solver, without pushing any joint.
    pub(crate) fn review_depth(&self, world: &[Mat4]) -> Option<(f32, usize, usize)> {
        self.targets.iter().flat_map(|t| {
            let p = world[t.bone].transform_point3(t.at);
            t.pairs.iter().map(move |(c, radius)| {
                let m = world[c.bone_index];
                let q = closest_point_on_segment(p, m.transform_point3(c.offset), m.transform_point3(c.end_offset));
                ((radius - p.distance(q)).max(0.), t.bone, c.bone_index)
            })
        }).max_by(|a,b| a.0.total_cmp(&b.0))
    }

    pub(crate) fn resolve(&self, pose: &[Transform]) -> Vec<Transform> {
        let mut out = pose.to_vec();
        if self.targets.is_empty() || self.cfg.strength <= 1e-5 {
            return out;
        }
        let (skeleton, cfg) = (self.skeleton, self.cfg);
        let strength = cfg.strength.clamp(0.0, 1.0);
        let iters = cfg.iterations.max(1);
        let mut world = skeleton.compute_world_matrices(&out);
        for _ in 0..iters {
            let mut any_moved = false;
            for target in &self.targets {
                let b = target.bone;
                let p_b = world[b].transform_point3(Vec3::ZERO);

                let mut push_accum = Vec3::ZERO;
                let mut deepest = 0.0_f32;
                for &(col, min_d) in &target.pairs {
                    let wm = world[col.bone_index];
                    let a = wm.transform_point3(col.offset);
                    let c = wm.transform_point3(col.end_offset);
                    let closest = closest_point_on_segment(p_b, a, c);
                    let diff = p_b - closest;
                    let dist = diff.length();
                    if dist < min_d {
                        let n_dir = if dist > 1e-5 {
                            diff / dist
                        } else {
                            let col_origin = wm.transform_point3(Vec3::ZERO);
                            (p_b - col_origin).normalize_or(Vec3::X)
                        };
                        deepest = deepest.max(min_d - dist);
                        push_accum += n_dir * (min_d - dist);
                    }
                }

                if push_accum.length_squared() <= 1e-10 {
                    continue;
                }
                any_moved = true;
                // Overlapping spine capsules describe one surface, not additive forces.
                let target_world = p_b + push_accum.clamp_length_max(deepest) * strength;

                let before = out.clone();
                let moved: Vec<usize> = if let Some((root_b, mid_b)) = target.movers {
                    out = solve_limb_ik(skeleton, &out, &[root_b, mid_b, b], target_world, None, None, cfg.apply_joint_limits);
                    vec![root_b, mid_b, b]
                } else if let Some(parent_idx) = skeleton.bones[b].parent {
                    let p_parent = world[parent_idx].transform_point3(Vec3::ZERO);
                    let cur_dir = (p_b - p_parent).normalize_or(Vec3::Y);
                    let new_dir = (target_world - p_parent).normalize_or(cur_dir);
                    let dq_world = safe_rotation_arc(cur_dir, new_dir);
                    let gp_rot = parent_world_rot(skeleton, &world, parent_idx);
                    out[parent_idx].rotation =
                        (gp_rot.inverse() * dq_world * gp_rot * out[parent_idx].rotation).normalize();
                    vec![parent_idx]
                } else {
                    Vec::new()
                };
                if cfg.apply_joint_limits {
                    let limiter = self.limiter.get_or_init(|| crate::anatomy::Limiter::new(skeleton));
                    limiter.clamp(skeleton, &before, &mut out, &moved);
                }
                world = skeleton.compute_world_matrices(&out);
            }
            if !any_moved {
                break;
            }
        }

        out
    }
}

/// True for the hips and every bone above them: turning one turns the whole character.
fn carries_the_body(skeleton: &Skeleton, bone: usize) -> bool {
    find_pelvis_or_root_bone(skeleton).is_some_and(|p| ancestor_path(skeleton, p).contains(&bone))
}

/// Automatic pushes stay inside a detected limb. Its first joint carries the limb and
/// cannot itself move without rotating the torso. Manual selections retain their scope.
fn self_collision_targets(skeleton: &Skeleton, selected_bones: &[usize], n: usize) -> Vec<usize> {
    if selected_bones.is_empty() {
        let body = read_body(skeleton);
        let mut joints = Vec::new();
        for limb in &body.limbs {
            for b in limb.joints.iter().copied().skip(1).chain(limb.tip) {
                if b < n && !body.hangs[b] && !is_physics_helper(&skeleton.bones[b].name)
                    && skeleton.bones[b].parent.is_some_and(|p| limb.joints.contains(&p))
                {
                    joints.push(b);
                }
            }
        }
        return collect_unique_sorted_bones(&joints, n);
    }
    let mut targets = collect_unique_sorted_bones(selected_bones, n);
    let carriers = find_pelvis_or_root_bone(skeleton)
        .map(|hip| ancestor_path(skeleton, hip))
        .unwrap_or_default();
    targets.retain(|&b| skeleton.bones[b].parent.is_some_and(|p| !carriers.contains(&p)));
    targets
}

/// The limb `(root, mid)` whose bend moves `b`, or `None` when only its parent should turn: a knee
/// is pushed by the thigh alone, not by the hips.
fn two_bone_movers(skeleton: &Skeleton, b: usize) -> Option<(usize, usize)> {
    auto_detect_two_bone_chain(skeleton, b)
        .filter(|&(root, _, _)| !carries_the_body(skeleton, root))
        .map(|(root, mid, _)| (root, mid))
}

pub fn bake_spring_chains_to_layer(
    skeleton: &Skeleton,
    stack: &mut LayerStack,
    selected_bones: &[usize],
    cfg: &SpringChainConfig,
    colliders: &[BodyCollider],
    range: &PhysicsRangeConfig,
) -> Result<(usize, usize), String> {
    let n = skeleton.bones.len();
    if n == 0 {
        return Err("스켈레톤에 본이 없습니다.".to_string());
    }
    let active_bones = collect_unique_sorted_bones(selected_bones, n);
    if active_bones.is_empty() {
        return Err("스프링 체인을 적용할 본을 하나 이상 선택하세요.".to_string());
    }

    let (t0, t1, dur) = resolve_range(stack, range);
    if t1 - t0 <= 1e-5 {
        return Err("시뮬레이션 시간 구간이 너무 짧습니다.".to_string());
    }

    let fps = stack.fps().max(1.0) as f64;
    let sim_times = sample_frame_times(t0, t1, fps);
    let dt = (1.0 / fps) as f32;

    // Pre-sample underlying poses so we read from the original stack cleanly.
    let sim_base_poses: Vec<Vec<Transform>> = sim_times
        .iter()
        .map(|&t| stack.evaluate(skeleton, t))
        .collect();

    let mut state = SpringLiveState::default();

    // Pre-roll warmup passes for seamless looping or settled initial velocity. Only a loop leads
    // from its last frame into its first: any other clip settles in its first pose instead, or
    // the jump back to the start would throw the chain toward where the clip ends.
    let loops = source_loops(&sim_base_poses);
    let warmup_passes = cfg.loop_warmup_passes.min(8);
    let span = t1 - t0;
    for pass in 0..warmup_passes {
        let time_offset = -((warmup_passes - pass) as f64) * span;
        for (idx, &t) in sim_times.iter().enumerate() {
            let step_dt = if pass == 0 && idx == 0 { 0.0 } else { dt };
            let _ = state.step(
                skeleton,
                &sim_base_poses[if loops { idx } else { 0 }],
                &active_bones,
                cfg,
                colliders,
                t + time_offset,
                step_dt,
            );
        }
    }

    let mut sim_results: Vec<Vec<Transform>> = Vec::with_capacity(sim_times.len());
    for (idx, &t) in sim_times.iter().enumerate() {
        let step_dt = if warmup_passes == 0 && idx == 0 { 0.0 } else { dt };
        let stepped = state.step(
            skeleton,
            &sim_base_poses[idx],
            &active_bones,
            cfg,
            colliders,
            t,
            step_dt,
        );
        sim_results.push(stepped);
    }

    if cfg.seamless_loop && !range.use_subrange && loops {
        close_spring_loop(&mut sim_results, &sim_times, &active_bones, SEAMLESS_LOOP_BLEND_SEC);
    }

    write_override_physics_layer(
        skeleton,
        stack,
        "Physics: Spring Chain",
        &active_bones,
        &sim_times,
        &sim_base_poses,
        &sim_results,
        t0,
        t1,
        dur,
        range.blend_sec,
        range.use_subrange,
    )
}

/// Seconds at the end of a looping clip over which the spring result is eased into its first frame.
const SEAMLESS_LOOP_BLEND_SEC: f64 = 0.25;

/// True when the source animation ends in the pose it starts in (a loop).
fn source_loops(base_poses: &[Vec<Transform>]) -> bool {
    let (Some(first), Some(last)) = (base_poses.first(), base_poses.last()) else {
        return false;
    };
    if base_poses.len() < 3 || first.len() != last.len() {
        return false;
    }
    first.iter().zip(last.iter()).all(|(a, b)| {
        a.rotation.dot(b.rotation).abs() > 0.9995 && (a.translation - b.translation).length() < 2e-3
    })
}

/// Eases the last `blend_sec` of a baked spring result toward its first frame, so the clip
/// plays back as a loop with no jump where it wraps.
fn close_spring_loop(results: &mut [Vec<Transform>], times: &[f64], bones: &[usize], blend_sec: f64) {
    let n = results.len().min(times.len());
    if n < 3 {
        return;
    }
    let t_end = times[n - 1];
    let span = (t_end - times[0]).max(1e-6);
    let window = blend_sec.min(span * 0.5).max(1e-6);
    let first = results[0].clone();
    let last = results[n - 1].clone();
    for i in 0..n {
        let u = ((times[i] - (t_end - window)) / window) as f32;
        if u <= 0.0 {
            continue;
        }
        let s = smoothstep(u);
        for &b in bones {
            let (Some(f), Some(l)) = (first.get(b), last.get(b)) else {
                continue;
            };
            let Some(cur) = results[i].get_mut(b) else {
                continue;
            };
            let fix = (f.rotation * l.rotation.inverse()).normalize();
            let fix = if fix.w < 0.0 { -fix } else { fix };
            cur.rotation = (slerp_shortest(Quat::IDENTITY, fix, s) * cur.rotation).normalize();
        }
    }
}

pub fn bake_ballistic_impact_to_layer(
    skeleton: &Skeleton,
    stack: &mut LayerStack,
    cfg: &BallisticConfig,
    air_start: f64,
    air_end: f64,
    blend_sec: f64,
    ik_limits: bool,
) -> Result<(usize, usize), String> {
    let n = skeleton.bones.len();
    if n == 0 {
        return Err("스켈레톤에 본이 없습니다.".to_string());
    }
    let pelvis = find_pelvis_or_root_bone(skeleton)
        .ok_or_else(|| "골반 또는 루트 본을 찾을 수 없습니다.".to_string())?;

    let dur = stack.duration();
    let (t_air0, t_air1) = if air_start <= air_end {
        (air_start.clamp(0.0, dur), air_end.clamp(0.0, dur))
    } else {
        (air_end.clamp(0.0, dur), air_start.clamp(0.0, dur))
    };
    let air_span = t_air1 - t_air0;
    if air_span <= 1e-4 {
        return Err("체공 시작/종료 구간이 너무 짧습니다.".to_string());
    }

    let impact_dur = cfg.impact_duration.max(0.0);
    let t_imp_end = (t_air1 + impact_dur).min(dur);
    let use_subrange = t_air0 > 1e-4 || t_imp_end < dur - 1e-4;

    let fps = stack.fps().max(1.0) as f64;
    let sim_times = sample_frame_times(t_air0, t_imp_end, fps);
    let sim_base_poses: Vec<Vec<Transform>> = sim_times
        .iter()
        .map(|&t| stack.evaluate(skeleton, t))
        .collect();

    // Anchor Y heights at takeoff and landing.
    let w_start = skeleton.compute_world_matrices(&stack.evaluate(skeleton, t_air0));
    let w_land = skeleton.compute_world_matrices(&stack.evaluate(skeleton, t_air1));
    let y0 = w_start[pelvis].transform_point3(Vec3::ZERO).y;
    let y1 = w_land[pelvis].transform_point3(Vec3::ZERO).y;
    let g = 9.81 * cfg.gravity_scale.max(0.01);

    // Find spine bones for landing pitch.
    let spine_bones: Vec<usize> = (0..n)
        .filter(|&i| {
            i != pelvis && {
                let nl = skeleton.bones[i].name.to_ascii_lowercase();
                nl.contains("spine") || nl.contains("chest")
            }
        })
        .collect();

    // The legs to hold where they land.
    let body = read_body(skeleton);
    let legs: Vec<&Limb> = body.feet().filter(|_| cfg.lock_feet_on_land).collect();

    // Hips, to find which way the character faces on each frame (the lean axis is its left).
    let hips = {
        let hip = |part| body.limbs.iter().find(|l| l.part == part).map(|l| l.joints[0]);
        hip(BodyPartGroup::LeftLeg).zip(hip(BodyPartGroup::RightLeg))
    };

    let mut affected_set = BTreeSet::new();
    affected_set.insert(pelvis);
    for &sb in &spine_bones {
        affected_set.insert(sb);
    }
    affected_set.extend(legs.iter().flat_map(|l| l.joints.iter().copied()));
    let affected_bones: Vec<usize> = affected_set.into_iter().collect();

    let mut sim_results: Vec<Vec<Transform>> = Vec::with_capacity(sim_times.len());
    for (idx, &t) in sim_times.iter().enumerate() {
        let mut pose = sim_base_poses[idx].clone();
        let world = skeleton.compute_world_matrices(&pose);
        let cur_pelvis_y = world[pelvis].transform_point3(Vec3::ZERO).y;

        if t <= t_air1 + 1e-9 {
            // Exact constant-gravity parabola on world Y preserving world X/Z.
            let tau = (t - t_air0).clamp(0.0, air_span) as f32;
            let big_t = air_span as f32;
            let u = tau / big_t;
            let target_y = y0 * (1.0 - u) + y1 * u + 0.5 * g * tau * (big_t - tau);
            let dy = target_y - cur_pelvis_y;
            apply_world_y_delta(skeleton, &world, &mut pose, pelvis, dy);
        } else if impact_dur > 1e-5 {
            // Smooth damped landing dip + forward spine pitch + optional foot IK lock.
            let s = ((t - t_air1) / impact_dur).clamp(0.0, 1.0) as f32;
            // Normalized envelope: env(0)=0, env(1/3)=1.0, env(1)=0.
            let env = (27.0 / 4.0) * s * (1.0 - s) * (1.0 - s);
            let dy = -cfg.impact_depth_m * env;
            apply_world_y_delta(skeleton, &world, &mut pose, pelvis, dy);

            if !spine_bones.is_empty() && cfg.spine_pitch_deg.abs() > 1e-4 {
                let per_bone_rad =
                    (cfg.spine_pitch_deg * env).to_radians() / spine_bones.len() as f32;
                let world_now = skeleton.compute_world_matrices(&pose);
                let left_axis = hips.and_then(|(l, r)| {
                    let mut side = world_now[l].transform_point3(Vec3::ZERO)
                        - world_now[r].transform_point3(Vec3::ZERO);
                    side.y = 0.0;
                    (side.length_squared() > 1e-6).then(|| side.normalize())
                });
                match left_axis {
                    // Turning about the character's left axis tips the chest toward its front,
                    // whatever the bones' local axes are.
                    Some(axis) => {
                        let dq = Quat::from_axis_angle(axis, per_bone_rad);
                        for &sb in &spine_bones {
                            apply_world_rotation_delta(skeleton, &mut pose, sb, dq, false);
                        }
                    }
                    None => {
                        let pitch_q = Quat::from_rotation_x(per_bone_rad);
                        for &sb in &spine_bones {
                            pose[sb].rotation = (pose[sb].rotation * pitch_q).normalize();
                        }
                    }
                }
            }

            for leg in &legs {
                let foot_rot = world_rot_of(world[leg.end()]);
                let target = w_land[leg.end()].w_axis.truncate();
                pose = solve_limb_ik(skeleton, &pose, &leg.joints, target, None, None, ik_limits);
                // The bending knee must not tip the sole into the floor.
                set_world_rotation(skeleton, &mut pose, leg.end(), foot_rot);
            }
        }

        sim_results.push(pose);
    }

    write_override_physics_layer(
        skeleton,
        stack,
        "Physics: Ballistic Impact",
        &affected_bones,
        &sim_times,
        &sim_base_poses,
        &sim_results,
        t_air0,
        t_imp_end,
        dur,
        blend_sec,
        use_subrange,
    )
}

pub fn bake_partial_ragdoll_to_layer(
    skeleton: &Skeleton,
    stack: &mut LayerStack,
    selected_bones: &[usize],
    hit_bone: Option<usize>,
    cfg: &RagdollConfig,
    colliders: &[BodyCollider],
    range: &PhysicsRangeConfig,
) -> Result<(usize, usize), String> {
    let n = skeleton.bones.len();
    if n == 0 {
        return Err("스켈레톤에 본이 없습니다.".to_string());
    }

    let mut affected_set = BTreeSet::new();
    if !selected_bones.is_empty() {
        for &b in selected_bones {
            if b < n {
                for sub in collect_subtree_bones(skeleton, b) {
                    affected_set.insert(sub);
                }
            }
        }
    } else if let Some(hb) = hit_bone.filter(|&h| h < n) {
        for sub in collect_subtree_bones(skeleton, hb) {
            affected_set.insert(sub);
        }
    } else {
        for i in 0..n {
            affected_set.insert(i);
        }
    }
    // The bones above the hips (armature, root) only carry the body around. As ragdoll parts they
    // were a rigid pole from the floor to the hips, and the body could not fall.
    let pelvis = find_pelvis_or_root_bone(skeleton).filter(|p| affected_set.contains(p));
    if let Some(p) = pelvis {
        for a in &ancestor_path(skeleton, p)[1..] {
            affected_set.remove(a);
        }
    }
    let affected_bones: Vec<usize> = affected_set.iter().copied().collect();
    if affected_bones.is_empty() {
        return Err("래그돌을 적용할 유효한 본이 없습니다.".to_string());
    }

    let (t0, t1, dur) = resolve_range(stack, range);
    if t1 - t0 <= 1e-5 {
        return Err("시뮬레이션 시간 구간이 너무 짧습니다.".to_string());
    }

    let fps = stack.fps().max(1.0) as f64;
    let sim_times = sample_frame_times(t0, t1, fps);
    let dt = (1.0 / fps) as f32;

    let sim_base_poses: Vec<Vec<Transform>> = sim_times
        .iter()
        .map(|&t| stack.evaluate(skeleton, t))
        .collect();

    let scale = ScaleInfo::of(skeleton);
    let world0 = skeleton.compute_world_matrices(&sim_base_poses[0]);
    let world1 = if sim_base_poses.len() > 1 {
        skeleton.compute_world_matrices(&sim_base_poses[1])
    } else {
        world0.clone()
    };

    // Build particles for every affected bone plus virtual tips for leaf bones.
    let mut pos: BTreeMap<usize, Vec3> = BTreeMap::new();
    let mut vel: BTreeMap<usize, Vec3> = BTreeMap::new();
    let mut pinned: BTreeSet<usize> = BTreeSet::new();
    let mut free_roots: BTreeSet<usize> = BTreeSet::new();
    let mut edges: Vec<(usize, usize, f32)> = Vec::new();
    let mut leaf_tips: BTreeMap<usize, (Vec3, Vec3, f32)> = BTreeMap::new(); // bone -> (pos, vel, len)

    for &b in &affected_bones {
        let p0 = world0[b].transform_point3(Vec3::ZERO);
        let p1 = world1[b].transform_point3(Vec3::ZERO);
        let init_v = if dt > 1e-5 { (p1 - p0) / dt } else { Vec3::ZERO };
        pos.insert(b, p0);
        vel.insert(b, init_v);

        match skeleton.bones[b].parent {
            Some(p) if affected_set.contains(&p) => {
                let len = (p0 - world0[p].transform_point3(Vec3::ZERO)).length();
                edges.push((p, b, len));
            }
            Some(_) if Some(b) != pelvis => {
                // Attached to an animated ancestor outside the ragdoll set.
                pinned.insert(b);
            }
            _ => {
                free_roots.insert(b);
            }
        }

        if find_primary_child(skeleton, b, &affected_set).is_none() {
            let tip_local = virtual_leaf_tip_local(skeleton, b, scale.local(b));
            let tp0 = world0[b].transform_point3(tip_local);
            let tp1 = world1[b].transform_point3(tip_local);
            let tv0 = if dt > 1e-5 {
                (tp1 - tp0) / dt
            } else {
                Vec3::ZERO
            };
            let tlen = (tp0 - p0).length().max(0.05 * scale.body);
            leaf_tips.insert(b, (tp0, tv0, tlen));
        }
    }

    // Apply initial world impulse.
    if cfg.impulse_world.length_squared() > 1e-8 {
        if let Some(hb) = hit_bone.filter(|h| affected_set.contains(h)) {
            for &b in &affected_bones {
                if pinned.contains(&b) {
                    continue;
                }
                let hops = bone_hop_distance(skeleton, b, hb);
                let factor = 1.0 / (1.0 + hops as f32 * 0.55);
                if let Some(v) = vel.get_mut(&b) {
                    *v += cfg.impulse_world * factor;
                }
            }
            for (&b, (_, tv, _)) in &mut leaf_tips {
                let hops = bone_hop_distance(skeleton, b, hb) + 1;
                let factor = 1.0 / (1.0 + hops as f32 * 0.55);
                *tv += cfg.impulse_world * factor;
            }
        } else {
            for &b in &affected_bones {
                if !pinned.contains(&b) {
                    if let Some(v) = vel.get_mut(&b) {
                        *v += cfg.impulse_world;
                    }
                }
            }
            for (_, (_, tv, _)) in &mut leaf_tips {
                *tv += cfg.impulse_world;
            }
        }
    }

    let substeps = ((dt / (1.0 / 120.0)).ceil() as usize).clamp(1, 8);
    let sub_dt = dt / substeps as f32;
    let damp_factor = (-cfg.damping.max(0.0) * 6.0 * sub_dt).exp();
    let follow_k = cfg.active_follow.clamp(0.0, 1.0) * 80.0;
    let bounce = cfg.bounce.clamp(0.0, 0.95);

    let mut sim_results: Vec<Vec<Transform>> = Vec::with_capacity(sim_times.len());
    for idx in 0..sim_times.len() {
        let anim_pose = &sim_base_poses[idx];
        let anim_world = skeleton.compute_world_matrices(anim_pose);

        if idx > 0 {
            // Capsules go where the ragdoll's bones are now, not where the animation has them.
            let mut col_pose = anim_pose.clone();
            if let Some(prev) = sim_results.last() {
                for &b in &affected_bones {
                    col_pose[b] = prev[b];
                }
            }
            let col_world = skeleton.compute_world_matrices(&col_pose);
            for _ in 0..substeps {
                // Keep pinned partial-ragdoll roots anchored to animated world transforms.
                for &pb in &pinned {
                    let target_p = anim_world[pb].transform_point3(Vec3::ZERO);
                    pos.insert(pb, target_p);
                    vel.insert(pb, Vec3::ZERO);
                }

                // Integrate free particles.
                for &b in &affected_bones {
                    if pinned.contains(&b) {
                        continue;
                    }
                    let anim_p = anim_world[b].transform_point3(Vec3::ZERO);
                    let p = pos.get_mut(&b).unwrap();
                    let v = vel.get_mut(&b).unwrap();
                    let a_grav = Vec3::new(0.0, cfg.gravity_y, 0.0);
                    let a_follow = (anim_p - *p) * follow_k;
                    *v += (a_grav + a_follow) * sub_dt;
                    *v *= damp_factor;
                    *p += *v * sub_dt;

                    if p.y < cfg.floor_y {
                        p.y = cfg.floor_y;
                        if v.y < 0.0 {
                            v.y = -v.y * bounce;
                        }
                        v.x *= 0.85;
                        v.z *= 0.85;
                    }

                    if !colliders.is_empty() {
                        push_point_out_of_colliders(
                            p,
                            Some(v),
                            COLLIDER_PUSH_MARGIN_M * scale.body,
                            b,
                            skeleton,
                            &col_world,
                            colliders,
                            None,
                        );
                    }
                }

                // Integrate leaf tip particles.
                for (&b, (tp, tv, _)) in &mut leaf_tips {
                    let tip_local = virtual_leaf_tip_local(skeleton, b, scale.local(b));
                    let anim_tp = anim_world[b].transform_point3(tip_local);
                    let a_grav = Vec3::new(0.0, cfg.gravity_y, 0.0);
                    let a_follow = (anim_tp - *tp) * follow_k;
                    *tv += (a_grav + a_follow) * sub_dt;
                    *tv *= damp_factor;
                    *tp += *tv * sub_dt;
                    if tp.y < cfg.floor_y {
                        tp.y = cfg.floor_y;
                        if tv.y < 0.0 {
                            tv.y = -tv.y * bounce;
                        }
                        tv.x *= 0.85;
                        tv.z *= 0.85;
                    }
                }

                // Where integration put the particles, so the constraint corrections below can
                // also change their velocity (otherwise the solver fights itself every substep).
                let pre_pos = pos.clone();
                let pre_tips: BTreeMap<usize, Vec3> =
                    leaf_tips.iter().map(|(&b, &(tp, _, _))| (b, tp)).collect();

                // Distance constraints (XPBD-style iterative projection).
                for _ in 0..4 {
                    for &(p_b, c_b, rest_len) in &edges {
                        let pp = pos[&p_b];
                        let pc = pos[&c_b];
                        let diff = pc - pp;
                        let cur_len = diff.length();
                        if cur_len < 1e-6 {
                            continue;
                        }
                        let corr = diff * ((cur_len - rest_len) / cur_len);
                        if pinned.contains(&p_b) {
                            *pos.get_mut(&c_b).unwrap() -= corr;
                        } else {
                            *pos.get_mut(&p_b).unwrap() += corr * 0.35;
                            *pos.get_mut(&c_b).unwrap() -= corr * 0.65;
                        }
                    }
                    for (&b, (tp, _, tlen)) in &mut leaf_tips {
                        let pb = pos[&b];
                        let dir = (*tp - pb).normalize_or(Vec3::Y);
                        *tp = pb + dir * *tlen;
                    }
                }

                // Re-enforce floor after constraint projection.
                for &b in &affected_bones {
                    if !pinned.contains(&b) {
                        if let Some(p) = pos.get_mut(&b) {
                            if p.y < cfg.floor_y {
                                p.y = cfg.floor_y;
                            }
                        }
                    }
                }

                // Position-based dynamics: the correction is part of the motion.
                if sub_dt > 1e-6 {
                    for &b in &affected_bones {
                        if pinned.contains(&b) {
                            continue;
                        }
                        if let (Some(&p), Some(&p0), Some(v)) =
                            (pos.get(&b), pre_pos.get(&b), vel.get_mut(&b))
                        {
                            let dv = (p - p0) / sub_dt;
                            if dv.is_finite() {
                                *v += dv;
                            }
                        }
                    }
                    for (b, (tp, tv, _)) in leaf_tips.iter_mut() {
                        if let Some(&p0) = pre_tips.get(b) {
                            let dv = (*tp - p0) / sub_dt;
                            if dv.is_finite() {
                                *tv += dv;
                            }
                        }
                    }
                }
            }
        }

        // Reconstruct local bone transforms top-down.
        let mut out_pose = anim_pose.clone();
        for &r in &free_roots {
            let cur_w = skeleton.compute_world_matrices(&out_pose);
            let p_inv = skeleton.bones[r]
                .parent
                .filter(|&pi| pi < cur_w.len())
                .map(|pi| {
                    if cur_w[pi].determinant().abs() > 1e-8 {
                        cur_w[pi].inverse()
                    } else {
                        Mat4::IDENTITY
                    }
                })
                .unwrap_or(Mat4::IDENTITY);
            let local_t = p_inv.transform_point3(pos[&r]);
            if local_t.is_finite() {
                out_pose[r].translation = local_t;
            }
        }

        for &b in &affected_bones {
            let cur_w = skeleton.compute_world_matrices(&out_pose);
            let pivot = cur_w[b].transform_point3(Vec3::ZERO);
            let (cur_tip, goal_tip) =
                if let Some(c) = find_primary_child(skeleton, b, &affected_set) {
                    (cur_w[c].transform_point3(Vec3::ZERO), pos[&c])
                } else if let Some(&(tp, _, _)) = leaf_tips.get(&b) {
                    let tip_local = virtual_leaf_tip_local(skeleton, b, scale.local(b));
                    (cur_w[b].transform_point3(tip_local), tp)
                } else {
                    continue;
                };
            // A child on the joint itself gives no direction to aim this bone.
            if (cur_tip - pivot).length_squared() < 1e-10 {
                continue;
            }

            let cur_dir = (cur_tip - pivot).normalize_or(Vec3::Y);
            let new_dir = (goal_tip - pivot).normalize_or(cur_dir);
            let dq_world = safe_rotation_arc(cur_dir, new_dir);
            let p_rot = parent_world_rot(skeleton, &cur_w, b);
            out_pose[b].rotation = (p_rot.inverse() * dq_world * p_rot * out_pose[b].rotation).normalize();
        }
        if cfg.apply_joint_limits {
            // Preserve existing excess and apply per-bone overrides before any axis guess.
            crate::anatomy::clamp_pose_to_joint_limits(skeleton, anim_pose, &mut out_pose, &affected_bones);
        }

        sim_results.push(out_pose);
    }

    write_override_physics_layer(
        skeleton,
        stack,
        "Physics: Ragdoll",
        &affected_bones,
        &sim_times,
        &sim_base_poses,
        &sim_results,
        t0,
        t1,
        dur,
        range.blend_sec,
        range.use_subrange,
    )
}

pub fn bake_self_collision_to_layer(
    skeleton: &Skeleton,
    stack: &mut LayerStack,
    selected_bones: &[usize],
    colliders: &[BodyCollider],
    cfg: &SelfCollisionConfig,
    range: &PhysicsRangeConfig,
) -> Result<(usize, usize), String> {
    let n = skeleton.bones.len();
    CollisionSolver::new(skeleton, selected_bones, colliders, cfg, n).bake(stack, range, Vec::new())
}

impl CollisionSolver<'_> {
    pub(crate) fn bake(
        &self,
        stack: &mut LayerStack,
        range: &PhysicsRangeConfig,
        detected: Vec<(Vec<Transform>, Vec<Transform>)>,
    ) -> Result<(usize, usize), String> {
        let skeleton = self.skeleton;
        if skeleton.bones.is_empty() {
            return Err("스켈레톤에 본이 없습니다.".to_string());
        }
        if !self.has_enabled {
            return Err("활성화된 바디 콜라이더가 없습니다.".to_string());
        }

        let (t0, t1, dur) = resolve_range(stack, range);
        if t1 - t0 <= 1e-5 {
            return Err("시뮬레이션 시간 구간이 너무 짧습니다.".to_string());
        }

        let fps = stack.fps().max(1.0) as f64;
        let sim_times = sample_frame_times(t0, t1, fps);
        let sim_base_poses: Vec<Vec<Transform>> = sim_times
            .iter()
            .map(|&t| stack.evaluate(skeleton, t))
            .collect();

        let mut affected_set = BTreeSet::new();
        for target in &self.targets {
            let b = target.bone;
            affected_set.insert(b);
            if let Some((rb, mb)) = target.movers {
                affected_set.insert(rb);
                affected_set.insert(mb);
            } else if let Some(p) = skeleton.bones[b].parent {
                affected_set.insert(p);
            }
        }

        let mut sim_results: Vec<Vec<Transform>> = Vec::with_capacity(sim_times.len());
        let mut detected = detected.into_iter();
        for base_pose in &sim_base_poses {
            // The physics grid spans the exact duration. For fractional frame counts
            // it can differ from auto-fix's FPS grid, so compare the actual poses.
            let resolved = match detected.next() {
                Some((pose, pushed)) if &pose == base_pose => pushed,
                _ => self.resolve(base_pose),
            };
            for (bi, (&a, &b)) in base_pose.iter().zip(resolved.iter()).enumerate() {
                let pos_d = (a.translation - b.translation).length();
                let rot_d = 1.0 - a.rotation.normalize().dot(b.rotation.normalize()).abs();
                if pos_d > 1e-5 || rot_d > 1e-6 {
                    affected_set.insert(bi);
                }
            }
            sim_results.push(resolved);
        }

        let affected_bones: Vec<usize> = affected_set.into_iter().collect();
        if affected_bones.is_empty() {
            return Err("자가충돌을 적용할 본이 없습니다.".to_string());
        }

        write_override_physics_layer(
            skeleton,
            stack,
            "Physics: Self Collision",
            &affected_bones,
            &sim_times,
            &sim_base_poses,
            &sim_results,
            t0,
            t1,
            dur,
            range.blend_sec,
            range.use_subrange,
        )
    }
}

pub fn bake_weapon_inertia_to_layer(
    skeleton: &Skeleton,
    stack: &mut LayerStack,
    hand_bones: &[usize],
    cfg: &WeaponInertiaConfig,
    range: &PhysicsRangeConfig,
) -> Result<(usize, usize), String> {
    let n = skeleton.bones.len();
    if n == 0 {
        return Err("스켈레톤에 본이 없습니다.".to_string());
    }

    let targets: Vec<usize> = if !hand_bones.is_empty() {
        let leaves = filter_leaf_selected_bones(skeleton, hand_bones);
        if !leaves.is_empty() {
            leaves
        } else {
            collect_unique_sorted_bones(hand_bones, n)
        }
    } else {
        let named: Vec<usize> = (0..n)
            .filter(|&i| {
                let nl = skeleton.bones[i].name.to_ascii_lowercase();
                (nl.contains("weapon") || nl.contains("hand") || nl.contains("wrist"))
                    && !nl.contains("finger")
                    && !nl.contains("thumb")
                    && !nl.contains("index")
                    && !nl.contains("middle")
                    && !nl.contains("ring")
                    && !nl.contains("pinky")
            })
            .collect();
        // A weapon bone in a hand lags by itself: lagging the hand too would add up.
        filter_leaf_selected_bones(skeleton, &named)
    };
    if targets.is_empty() {
        return Err("무기 관성을 적용할 손 또는 무기 본을 선택하세요.".to_string());
    }

    let (t0, t1, dur) = resolve_range(stack, range);
    if t1 - t0 <= 1e-5 {
        return Err("시뮬레이션 시간 구간이 너무 짧습니다.".to_string());
    }

    let fps = stack.fps().max(1.0) as f64;
    let sim_times = sample_frame_times(t0, t1, fps);
    let dt = (1.0 / fps) as f32;

    let sim_base_poses: Vec<Vec<Transform>> = sim_times
        .iter()
        .map(|&t| stack.evaluate(skeleton, t))
        .collect();

    let mass = cfg.mass_kg.max(0.1);
    let length = cfg.weapon_length_m.max(0.15);
    let inertia = (mass * length * length * 0.33).max(0.05);
    let omega = (cfg.stiffness.max(0.5) / inertia).sqrt();
    let zeta = cfg.damping_ratio.clamp(0.02, 2.5);
    let max_lag_rad = cfg.max_lag_deg.clamp(1.0, 90.0).to_radians();

    // A light, stiff, heavily damped weapon needs shorter steps, or the damping itself overshoots
    // and the weapon shakes between its lag limits.
    let damp_steps = (dt * 2.0 * zeta * omega).ceil() as usize;
    let substeps = ((dt / (1.0 / 120.0)).ceil() as usize).clamp(1, 8).max(damp_steps);
    let sub_dt = dt / substeps as f32;

    #[derive(Clone, Copy)]
    struct WeaponState {
        sim_rot: Quat,
        ang_vel: Vec3,
        prev_pos: Vec3,
        prev_vel: Vec3,
    }

    let world0 = skeleton.compute_world_matrices(&sim_base_poses[0]);
    let world1 = sim_base_poses
        .get(1)
        .map(|p| skeleton.compute_world_matrices(p))
        .unwrap_or_else(|| world0.clone());
    let mut states: BTreeMap<usize, WeaponState> = BTreeMap::new();
    for &b in &targets {
        let p0 = world0[b].transform_point3(Vec3::ZERO);
        // Start with the hand's velocity on the first frame. Starting from rest read a hand
        // that is already moving as a sudden jerk and kicked the weapon on frame one.
        let v0 = (world1[b].transform_point3(Vec3::ZERO) - p0) / dt.max(1e-5);
        states.insert(
            b,
            WeaponState {
                sim_rot: world_rot_of(world0[b]),
                ang_vel: Vec3::ZERO,
                prev_pos: p0,
                prev_vel: if v0.is_finite() { v0 } else { Vec3::ZERO },
            },
        );
    }

    let mut sim_results: Vec<Vec<Transform>> = Vec::with_capacity(sim_times.len());
    for (idx, base_pose) in sim_base_poses.iter().enumerate() {
        let mut out_pose = base_pose.clone();
        let anim_world = skeleton.compute_world_matrices(base_pose);

        for &b in &targets {
            let anim_rot = world_rot_of(anim_world[b]);
            let cur_pos = anim_world[b].transform_point3(Vec3::ZERO);
            let st = states.get_mut(&b).unwrap();

            if idx > 0 {
                let cur_vel = (cur_pos - st.prev_pos) / dt.max(1e-5);
                let raw_accel = (cur_vel - st.prev_vel) / dt.max(1e-5);
                let accel = raw_accel.clamp_length_max(40.0);
                st.prev_pos = cur_pos;
                st.prev_vel = cur_vel;

                for _ in 0..substeps {
                    let mut target_q = anim_rot;
                    if st.sim_rot.dot(target_q) < 0.0 {
                        target_q = -target_q;
                    }
                    let err_q = (target_q * st.sim_rot.inverse()).normalize();
                    let (axis, angle) = err_q.to_axis_angle();
                    let spring_alpha = if angle.is_finite() && angle > 1e-6 {
                        axis * (angle * omega * omega)
                    } else {
                        Vec3::ZERO
                    };

                    let lever = st.sim_rot * Vec3::new(0.0, length * 0.5, 0.0);
                    let lin_torque_alpha = lever.cross(-accel)
                        / (length * length).max(0.04)
                        * (mass / (mass + 1.0));

                    let total_alpha = spring_alpha + lin_torque_alpha
                        - st.ang_vel * (2.0 * zeta * omega);
                    st.ang_vel += total_alpha * sub_dt;
                    let step_q = quat_from_scaled_axis(st.ang_vel * sub_dt);
                    st.sim_rot = (step_q * st.sim_rot).normalize();

                    // Clamp maximum lag angle relative to animated orientation.
                    let mut cmp_q = st.sim_rot;
                    if anim_rot.dot(cmp_q) < 0.0 {
                        cmp_q = -cmp_q;
                    }
                    let lag_q = (cmp_q * anim_rot.inverse()).normalize();
                    let (lag_axis, lag_angle) = lag_q.to_axis_angle();
                    if lag_angle.is_finite() && lag_angle > max_lag_rad {
                        st.sim_rot =
                            (Quat::from_axis_angle(lag_axis, max_lag_rad) * anim_rot).normalize();
                        st.ang_vel *= 0.65;
                    }
                }
            }

            let p_rot = parent_world_rot(skeleton, &anim_world, b);
            out_pose[b].rotation = (p_rot.inverse() * st.sim_rot).normalize();
        }

        sim_results.push(out_pose);
    }

    write_override_physics_layer(
        skeleton,
        stack,
        "Physics: Weapon Inertia",
        &targets,
        &sim_times,
        &sim_base_poses,
        &sim_results,
        t0,
        t1,
        dur,
        range.blend_sec,
        range.use_subrange,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn write_override_physics_layer(
    skeleton: &Skeleton,
    stack: &mut LayerStack,
    layer_name: &str,
    affected_bones: &[usize],
    sim_times: &[f64],
    sim_base_poses: &[Vec<Transform>],
    sim_results: &[Vec<Transform>],
    t0: f64,
    t1: f64,
    dur: f64,
    blend_sec: f64,
    use_subrange: bool,
) -> Result<(usize, usize), String> {
    let _ = (skeleton, dur);
    let layer_idx = stack.add_layer(layer_name, LayerMode::Override);
    stack.layers[layer_idx].bone_mask = affected_bones.to_vec();
    // A partial bake only acts inside its range. Outside it the layer is off, so later edits
    // to the animation below show through (it used to copy those frames in and freeze them).
    if use_subrange {
        stack.layers[layer_idx].active_range = Some((t0, t1));
    }

    let clip = &mut stack.layers[layer_idx].clip;

    let mut keyed_frames = 0usize;
    for ((&t, base_pose), sim_pose) in sim_times
        .iter()
        .zip(sim_base_poses.iter())
        .zip(sim_results.iter())
    {
        // Over the whole clip there is no edge to blend into: fading there would pull the
        // result back to the source pose at the start and end of every loop.
        let w = if use_subrange {
            boundary_weight(t, t0, t1, blend_sec)
        } else {
            1.0
        };
        for &bi in affected_bones {
            if let (Some(&b_tf), Some(&s_tf)) = (base_pose.get(bi), sim_pose.get(bi)) {
                let blended = blend_transform(b_tf, s_tf, w);
                clip.set_bone_key(bi, t, blended, 1e-5);
            }
        }
        keyed_frames += 1;
    }

    Ok((layer_idx, keyed_frames))
}

fn resolve_range(stack: &LayerStack, range: &PhysicsRangeConfig) -> (f64, f64, f64) {
    let dur = stack.duration();
    if range.use_subrange {
        let a = range.start_time.clamp(0.0, dur);
        let b = range.end_time.clamp(0.0, dur);
        if a <= b {
            (a, b, dur)
        } else {
            (b, a, dur)
        }
    } else {
        (0.0, dur, dur)
    }
}

fn sample_frame_times(t0: f64, t1: f64, fps: f64) -> Vec<f64> {
    let span = (t1 - t0).max(0.0);
    let steps = ((span * fps.max(1.0)).round() as usize).max(1);
    let mut times = Vec::with_capacity(steps + 1);
    for i in 0..=steps {
        let t = if i == steps {
            t1
        } else {
            t0 + span * (i as f64 / steps as f64)
        };
        times.push(t);
    }
    times
}

fn smoothstep(x: f32) -> f32 {
    let t = x.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn boundary_weight(t: f64, t0: f64, t1: f64, blend_sec: f64) -> f32 {
    if t < t0 - 1e-9 || t > t1 + 1e-9 {
        return 0.0;
    }
    if blend_sec <= 1e-6 {
        return 1.0;
    }
    let span = (t1 - t0).max(0.0);
    if span <= 1e-6 {
        return 1.0;
    }
    let eff_blend = blend_sec.min(span * 0.45);
    let w_in = smoothstep(((t - t0) / eff_blend) as f32);
    let w_out = smoothstep(((t1 - t) / eff_blend) as f32);
    w_in.min(w_out)
}

fn blend_transform(a: Transform, b: Transform, w: f32) -> Transform {
    let w = w.clamp(0.0, 1.0);
    Transform::new(
        a.translation.lerp(b.translation, w),
        slerp_shortest(a.rotation, b.rotation, w),
        a.scale.lerp(b.scale, w),
    )
}

fn collect_unique_sorted_bones(bones: &[usize], n: usize) -> Vec<usize> {
    let mut set = BTreeSet::new();
    for &b in bones {
        if b < n {
            set.insert(b);
        }
    }
    set.into_iter().collect()
}

fn find_primary_child(
    skeleton: &Skeleton,
    bone_idx: usize,
    preferred: &BTreeSet<usize>,
) -> Option<usize> {
    let mut fallback = None;
    for (i, b) in skeleton.bones.iter().enumerate() {
        if b.parent == Some(bone_idx) {
            if preferred.contains(&i) {
                return Some(i);
            }
            if fallback.is_none() {
                fallback = Some(i);
            }
        }
    }
    fallback
}

/// `units` turns the metre-based limits into the bone's local units (see [`ScaleInfo`]).
fn virtual_leaf_tip_local(skeleton: &Skeleton, bone_idx: usize, units: f32) -> Vec3 {
    let rest_t = skeleton
        .bones
        .get(bone_idx)
        .map(|b| b.rest_local.translation)
        .unwrap_or(Vec3::ZERO);
    let len = rest_t.length();
    if len > 1e-4 {
        rest_t.normalize() * len.clamp(0.06 * units, 0.25 * units)
    } else {
        Vec3::new(0.0, -0.15 * units, 0.0)
    }
}

fn world_rot_of(m: Mat4) -> Quat {
    let c0 = m.x_axis.truncate().normalize_or(Vec3::X);
    let c1 = m.y_axis.truncate().normalize_or(Vec3::Y);
    let c2 = m.z_axis.truncate().normalize_or(Vec3::Z);
    Quat::from_mat3(&Mat3::from_cols(c0, c1, c2)).normalize()
}

fn parent_world_rot(skeleton: &Skeleton, world_mats: &[Mat4], bone_idx: usize) -> Quat {
    let Some(parent_idx) = skeleton.bones.get(bone_idx).and_then(|b| b.parent) else {
        return Quat::IDENTITY;
    };
    let m = world_mats.get(parent_idx).copied().unwrap_or(Mat4::IDENTITY);
    world_rot_of(m)
}

fn safe_rotation_arc(from: Vec3, to: Vec3) -> Quat {
    let a = from.normalize_or(Vec3::Y);
    let b = to.normalize_or(a);
    let q = Quat::from_rotation_arc(a, b);
    if q.is_finite() {
        q.normalize()
    } else {
        Quat::IDENTITY
    }
}

fn quat_from_scaled_axis(v: Vec3) -> Quat {
    let angle = v.length();
    if !angle.is_finite() || angle < 1e-6 {
        Quat::IDENTITY
    } else {
        Quat::from_axis_angle(v / angle, angle).normalize()
    }
}

fn closest_point_on_segment(p: Vec3, a: Vec3, b: Vec3) -> Vec3 {
    let ab = b - a;
    let len_sq = ab.length_squared();
    if len_sq <= 1e-10 {
        return a;
    }
    let t = ((p - a).dot(ab) / len_sq).clamp(0.0, 1.0);
    a + ab * t
}

// A spring or ragdoll still needs contact with the body it hangs from.
fn shares_joint(skeleton: &Skeleton, a: usize, b: usize) -> bool {
    a == b || skeleton.bones.get(a).and_then(|x| x.parent) == Some(b)
        || skeleton.bones.get(b).and_then(|x| x.parent) == Some(a)
}

fn is_collider_self_or_adjacent(skeleton: &Skeleton, bone_idx: usize, col_bone: usize) -> bool {
    let parent = |i: usize| skeleton.bones.get(i).and_then(|b| b.parent);
    let (a, b) = (parent(bone_idx), parent(col_bone));
    shares_joint(skeleton, bone_idx, col_bone)
        || (a.is_some() && a == b)
        || a.and_then(parent) == Some(col_bone) || b.and_then(parent) == Some(bone_idx)
}

struct SpringContact<'a> {
    chain_root: usize,
    rest_tip: Vec3,
    rest_world: &'a [Mat4],
}

impl SpringContact<'_> {
    // A sibling is part of the attachment only if the chain starts inside it at rest.
    // An apron and a kicking thigh may share the pelvis without sharing an attachment.
    fn attached_sibling(&self, skeleton: &Skeleton, col: &BodyCollider, margin: f32) -> bool {
        let parent = skeleton.bones[self.chain_root].parent;
        if parent.is_none() || skeleton.bones[col.bone_index].parent != parent {
            return false;
        }
        let root = self.rest_world[self.chain_root].w_axis.truncate();
        let rest = self.rest_world[col.bone_index];
        let a = rest.transform_point3(col.offset);
        let b = rest.transform_point3(col.end_offset);
        root.distance(closest_point_on_segment(root, a, b)) < col.radius + margin
    }
}

#[allow(clippy::too_many_arguments)]
fn push_point_out_of_colliders(
    pos: &mut Vec3,
    mut vel: Option<&mut Vec3>,
    radius_margin: f32,
    bone_idx: usize,
    skeleton: &Skeleton,
    world_mats: &[Mat4],
    colliders: &[BodyCollider],
    spring: Option<&SpringContact<'_>>,
) {
    for col in colliders {
        if !col.enabled || col.radius <= 1e-4 || col.bone_index >= world_mats.len() {
            continue;
        }
        if shares_joint(skeleton, bone_idx, col.bone_index)
            || spring.is_some_and(|s| s.attached_sibling(skeleton, col, radius_margin))
        {
            continue;
        }
        let wm = world_mats[col.bone_index];
        let a = wm.transform_point3(col.offset);
        let b = wm.transform_point3(col.end_offset);
        let closest = closest_point_on_segment(*pos, a, b);
        let diff = *pos - closest;
        let dist = diff.length();
        let mut min_d = col.radius + radius_margin;
        if let Some(s) = spring.filter(|_| dist < min_d) {
            let rest = s.rest_world[col.bone_index];
            let a = rest.transform_point3(col.offset);
            let b = rest.transform_point3(col.end_offset);
            let rest_dist = s.rest_tip.distance(closest_point_on_segment(s.rest_tip, a, b));
            if rest_dist < min_d {
                // Stop at the allowance boundary. Snapping all the way back to rest
                // makes a stationary spring repeatedly sink and rebound.
                let allowance = (0.25 * col.radius).min(0.03);
                min_d = (rest_dist - allowance).max(0.0);
            }
        }
        if dist < min_d {
            let n = if dist > 1e-5 {
                diff / dist
            } else {
                Vec3::Y
            };
            *pos = closest + n * min_d;
            if let Some(ref mut v) = vel {
                let vn = v.dot(n);
                if vn < 0.0 {
                    **v -= n * vn;
                }
            }
        }
    }
}

/// Where across the cloth collisions are checked, as a share of its width.
const CLOTH_SAMPLES: [f32; 5] = [0.0, -0.25, 0.25, -0.5, 0.5];
const CLOTH_PUSH_ROUNDS: usize = 4;
/// How steeply cloth may leave the surface of the body part under it. Where it hangs from a spot
/// that part has already swallowed, it surfaces along the limb instead of folding straight up.
const CLOTH_CLIMB_DEG: f32 = 50.0;
/// The step a swing out of a body part is searched with.
const CLOTH_SWING_STEP_DEG: f32 = 5.0;

/// A capsule as one strip of cloth meets it.
struct ClothCollider {
    a: Vec3,
    b: Vec3,
    /// Distance each of `CLOTH_SAMPLES` keeps from the capsule's axis.
    keep: [f32; 5],
    lies_on: Option<LiesOn>,
}

/// How cloth lies on a body part it was modelled against.
struct LiesOn {
    /// From the part out to the cloth, turning with the part.
    out: Vec3,
    /// Which way the cloth runs when it follows the part.
    along: Vec3,
    /// 1 when the cloth swings out along its face, -1 against it.
    side: f32,
}

impl ClothCollider {
    /// How deep the sample at `p` is inside, or 0. Behind a part the cloth lies on counts as inside.
    fn depth(&self, sample: usize, p: Vec3) -> f32 {
        let keep = self.keep[sample];
        let axis = self.b - self.a;
        let diff = p - closest_point_on_segment(p, self.a, self.b);
        if let Some(on) = &self.lies_on {
            let height = diff.dot(on.out);
            let beside = (diff - on.out * height).length();
            if height < 0.0 && beside < keep && (0.0..=axis.length_squared()).contains(&(p - self.a).dot(axis)) {
                return (keep * keep - beside * beside).sqrt() - height;
            }
        }
        (keep - diff.length()).max(0.0)
    }
}

/// The edge-to-edge line of cloth at the tip of one swinging bone, and what it can run into.
struct ClothSpan {
    width: f32,
    /// Unit vector across the cloth as it is animated now, before the swing.
    across: Vec3,
    colliders: Vec<ClothCollider>,
}

impl ClothSpan {
    #[allow(clippy::too_many_arguments)]
    fn of(
        skeleton: &Skeleton,
        contact: &SpringContact<'_>,
        anim_world: &[Mat4],
        cur_world: &[Mat4],
        bone: usize,
        check_bone: usize,
        width: f32,
        margin: f32,
        colliders: &[BodyCollider],
        active: &BTreeSet<usize>,
    ) -> Self {
        let rest_world = contact.rest_world;
        let rest_tip = contact.rest_tip;
        let turn = |world: &[Mat4], b: usize| world_rot_of(world[b]) * world_rot_of(rest_world[b]).inverse();
        let dir = (rest_tip - rest_world[bone].w_axis.truncate()).normalize_or(Vec3::NEG_Y);
        // Read from the rest pose, not from the bone's axes, which every rig lays out its own way.
        // A chain that itself runs sideways takes its width front to back.
        let side = if dir.x.abs() < 0.9 { Vec3::X } else { Vec3::Z };
        let rest_across = side.reject_from_normalized(dir).normalize_or(side);
        let rest_face = rest_across.cross(dir);
        // The whole chain decides what it lies on: an apron's hem is far from the thigh its top covers.
        let up = ancestor_path(skeleton, bone);
        let mut chain: Vec<Vec3> = active
            .iter()
            .filter(|&&o| up.contains(&o) || ancestor_path(skeleton, o).contains(&bone))
            .map(|&o| rest_world[o].w_axis.truncate())
            .collect();
        chain.push(rest_tip);
        let colliders = colliders
            .iter()
            .filter(|c| c.enabled && c.radius > 1e-4 && c.bone_index < cur_world.len())
            .filter(|c| !shares_joint(skeleton, check_bone, c.bone_index) && !contact.attached_sibling(skeleton, c, margin))
            .map(|c| {
                let at = |world: &[Mat4], p: Vec3| world[c.bone_index].transform_point3(p);
                let (ra, rb) = (at(rest_world, c.offset), at(rest_world, c.end_offset));
                let away = |s: f32| {
                    let p = rest_tip + rest_across * (width * s);
                    p - closest_point_on_segment(p, ra, rb)
                };
                let full = c.radius + margin;
                let gap = away(0.0);
                let in_front = gap.dot(rest_face);
                // With the part behind or before the cloth, not beside it, and near enough to lie on it.
                let near = chain.iter().any(|&p| p.distance(closest_point_on_segment(p, ra, rb)) < 2.0 * full);
                let lies_on = (near && in_front.abs() > 0.3 * gap.length()).then(|| {
                    let side = in_front.signum();
                    let out = (rest_face * side).reject_from_normalized((rb - ra).normalize_or_zero());
                    let turn = turn(cur_world, c.bone_index);
                    LiesOn { out: turn * out.normalize_or(rest_face * side), along: turn * dir, side }
                });
                ClothCollider {
                    a: at(cur_world, c.offset),
                    b: at(cur_world, c.end_offset),
                    // Cloth modelled lying on the body may touch its capsule; it stays that close.
                    keep: CLOTH_SAMPLES.map(|s| full.min(away(s).length())),
                    lies_on,
                }
            })
            .collect();
        Self { width, across: turn(anim_world, bone) * rest_across, colliders }
    }

    /// Swings the tip `pos` about `pivot` until the whole line across it is clear of the colliders.
    fn push_out(&self, pos: &mut Vec3, vel: &mut Vec3, pivot: Vec3, bone_len: f32) {
        let across_at = |dir: Vec3| self.across.reject_from_normalized(dir).normalize_or(self.across);
        for _ in 0..CLOTH_PUSH_ROUNDS {
            let mut moved = false;
            for col in &self.colliders {
                let dir = (*pos - pivot).normalize_or(Vec3::NEG_Y);
                let across = across_at(dir);
                let deepest = |dir: Vec3| {
                    CLOTH_SAMPLES
                        .iter()
                        .enumerate()
                        .map(|(i, s)| {
                            let p = pivot + dir * bone_len + across * (self.width * s);
                            (col.depth(i, p), p)
                        })
                        .fold((0.0, Vec3::ZERO), |a, b| if b.0 > a.0 { b } else { a })
                };
                let (depth, p) = deepest(dir);
                if depth <= 1e-5 {
                    continue;
                }
                let (new_dir, n) = if let Some(LiesOn { along, side, .. }) = col.lies_on {
                    // Only toward the side it was modelled on. The shortest way out would slip an
                    // apron sideways off a raised thigh and leave it hanging behind the leg.
                    let swung = |deg: f32| Quat::from_axis_angle(across, (deg * side).to_radians()) * dir;
                    let to_along = (across.dot(dir.cross(along)) * side).atan2(dir.dot(along)).to_degrees();
                    let limit = to_along + CLOTH_CLIMB_DEG;
                    let mut deg = 0.0;
                    // Flung past the limit by a sudden move, it falls back to it.
                    let mut best = (depth, limit.min(0.0));
                    while deg < limit && best.0 > 0.0 {
                        deg = (deg + CLOTH_SWING_STEP_DEG).min(limit);
                        let d = deepest(swung(deg)).0;
                        if d < best.0 {
                            best = (d, deg);
                        }
                    }
                    if best.0 <= 0.0 {
                        let mut low = (deg - CLOTH_SWING_STEP_DEG).max(0.0);
                        for _ in 0..6 {
                            let mid = (low + best.1) * 0.5;
                            if deepest(swung(mid)).0 <= 0.0 {
                                best.1 = mid;
                            } else {
                                low = mid;
                            }
                        }
                    }
                    // Cloth pressed on a body is carried by it instead of trailing off to one side.
                    let new_dir = swung(best.1).reject_from_normalized(self.across).normalize_or(swung(best.1));
                    *vel -= across * vel.dot(across);
                    (new_dir, across.cross(new_dir) * side)
                } else {
                    let out = (p - closest_point_on_segment(p, col.a, col.b)).normalize_or(across.cross(dir));
                    ((dir * bone_len + out * depth).normalize_or(dir), out)
                };
                moved = true;
                *pos = pivot + new_dir * bone_len;
                *vel -= n * vel.dot(n).min(0.0);
            }
            if !moved {
                break;
            }
        }
    }
}

fn apply_world_y_delta(
    skeleton: &Skeleton,
    world: &[Mat4],
    pose: &mut [Transform],
    bone_idx: usize,
    dy: f32,
) {
    if !dy.is_finite() || dy.abs() <= 1e-7 {
        return;
    }
    let parent_w = skeleton
        .bones
        .get(bone_idx)
        .and_then(|b| b.parent)
        .filter(|&pi| pi < world.len())
        .map(|pi| world[pi])
        .unwrap_or(Mat4::IDENTITY);
    let inv_pw = if parent_w.determinant().abs() > 1e-8 {
        parent_w.inverse()
    } else {
        Mat4::IDENTITY
    };
    let delta_local = inv_pw.transform_vector3(Vec3::Y * dy);
    if delta_local.is_finite() {
        pose[bone_idx].translation += delta_local;
    }
}

fn capsule_endpoints_from_aabb(center: Vec3, extent: Vec3) -> (Vec3, Vec3) {
    if extent.y >= extent.x && extent.y >= extent.z {
        let half = (extent.y * 0.35).max(0.0);
        (center - Vec3::Y * half, center + Vec3::Y * half)
    } else if extent.x >= extent.z {
        let half = (extent.x * 0.35).max(0.0);
        (center - Vec3::X * half, center + Vec3::X * half)
    } else {
        let half = (extent.z * 0.35).max(0.0);
        (center - Vec3::Z * half, center + Vec3::Z * half)
    }
}

fn infer_collider_radius(name_l: &str) -> Option<f32> {
    if name_l.contains("pelvis")
        || name_l.contains("hips")
        || name_l.contains("chest")
        || name_l.contains("spine")
    {
        Some(0.13)
    } else if name_l.contains("head") {
        Some(0.10)
    } else if name_l.contains("neck") {
        Some(0.06)
    } else if name_l.contains("thigh") || name_l.contains("upperleg") {
        Some(0.075)
    } else if name_l.contains("calf")
        || name_l.contains("shin")
        || name_l.contains("upperarm")
    {
        Some(0.055)
    } else if name_l.contains("lowerarm") || name_l.contains("forearm") {
        Some(0.045)
    } else if name_l.contains("hand") || name_l.contains("foot") {
        Some(0.04)
    } else {
        None
    }
}

fn bone_hop_distance(skeleton: &Skeleton, a: usize, b: usize) -> usize {
    if a == b {
        return 0;
    }
    let anc_a = ancestor_path(skeleton, a);
    let anc_b = ancestor_path(skeleton, b);
    for (da, &na) in anc_a.iter().enumerate() {
        if let Some(db) = anc_b.iter().position(|&nb| nb == na) {
            return da + db;
        }
    }
    anc_a.len() + anc_b.len()
}

fn ancestor_path(skeleton: &Skeleton, mut idx: usize) -> Vec<usize> {
    let mut path = vec![idx];
    let limit = skeleton.bones.len();
    while let Some(p) = skeleton.bones.get(idx).and_then(|b| b.parent) {
        if path.len() > limit {
            break;
        }
        path.push(p);
        idx = p;
    }
    path
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clip::{sample_pose, Clip};
    use crate::skeleton::Bone;

    fn make_chain_skeleton() -> Skeleton {
        Skeleton {
            fbx_frames: false,
            bones: vec![
                Bone {
                    name: "pelvis".into(),
                    parent: None,
                    rest_local: Transform::new(Vec3::new(0.0, 1.0, 0.0), Quat::IDENTITY, Vec3::ONE),
                    inverse_bind: Mat4::IDENTITY,
                },
                Bone {
                    name: "hair_01".into(),
                    parent: Some(0),
                    rest_local: Transform::new(Vec3::new(0.0, 0.3, 0.0), Quat::IDENTITY, Vec3::ONE),
                    inverse_bind: Mat4::IDENTITY,
                },
                Bone {
                    name: "hair_02".into(),
                    parent: Some(1),
                    rest_local: Transform::new(Vec3::new(0.25, 0.0, 0.0), Quat::IDENTITY, Vec3::ONE),
                    inverse_bind: Mat4::IDENTITY,
                },
                Bone {
                    name: "hair_03".into(),
                    parent: Some(2),
                    rest_local: Transform::new(Vec3::new(0.25, 0.0, 0.0), Quat::IDENTITY, Vec3::ONE),
                    inverse_bind: Mat4::IDENTITY,
                },
            ],
        }
    }

    fn make_humanoid_skeleton() -> Skeleton {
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
                    name: "spine_01".into(),
                    parent: Some(0),
                    rest_local: Transform::new(Vec3::new(0.0, 0.25, 0.0), Quat::IDENTITY, Vec3::ONE),
                    inverse_bind: Mat4::IDENTITY,
                },
                Bone {
                    name: "chest".into(),
                    parent: Some(1),
                    rest_local: Transform::new(Vec3::new(0.0, 0.25, 0.0), Quat::IDENTITY, Vec3::ONE),
                    inverse_bind: Mat4::IDENTITY,
                },
                Bone {
                    name: "upperarm_r".into(),
                    parent: Some(2),
                    rest_local: Transform::new(Vec3::new(0.2, 0.0, 0.0), Quat::IDENTITY, Vec3::ONE),
                    inverse_bind: Mat4::IDENTITY,
                },
                Bone {
                    name: "lowerarm_r".into(),
                    parent: Some(3),
                    rest_local: Transform::new(Vec3::new(0.28, 0.0, 0.0), Quat::IDENTITY, Vec3::ONE),
                    inverse_bind: Mat4::IDENTITY,
                },
                Bone {
                    name: "hand_r".into(),
                    parent: Some(4),
                    rest_local: Transform::new(Vec3::new(0.25, 0.0, 0.0), Quat::IDENTITY, Vec3::ONE),
                    inverse_bind: Mat4::IDENTITY,
                },
                Bone {
                    name: "thigh_l".into(),
                    parent: Some(0),
                    rest_local: Transform::new(Vec3::new(-0.1, 0.0, 0.0), Quat::IDENTITY, Vec3::ONE),
                    inverse_bind: Mat4::IDENTITY,
                },
                Bone {
                    name: "calf_l".into(),
                    parent: Some(6),
                    rest_local: Transform::new(Vec3::new(0.0, -0.45, 0.0), Quat::IDENTITY, Vec3::ONE),
                    inverse_bind: Mat4::IDENTITY,
                },
                Bone {
                    name: "foot_l".into(),
                    parent: Some(7),
                    rest_local: Transform::new(Vec3::new(0.0, -0.45, 0.0), Quat::IDENTITY, Vec3::ONE),
                    inverse_bind: Mat4::IDENTITY,
                },
            ],
        }
    }


    #[test]
    fn capsule_counts_side_samples_and_falls_back_when_sparse() {
        let mut skel = make_chain_skeleton();
        skel.bones[1].name = "weapon_r".into();
        skel.bones[2].name = "weapon_tip".into();
        let radius = |n| {
            let mut points = vec![Vec3::new(0.1, 0.04, 0.0); n];
            points.extend([Vec3::X; 20]);
            points.push(Vec3::NAN);
            auto_generate_colliders(&skel, &[vec![], points])
                .into_iter().find(|c| c.bone_index == 1).unwrap().radius
        };
        assert!((radius(8) - 0.04).abs() < 1e-5);
        assert!(radius(7) > 0.2);
    }

    #[test]
    fn skirt_vertices_do_not_set_leg_thickness() {
        let skel = make_humanoid_skeleton();
        let k = char_scale(&skel);
        let mut skin = vec![vec![]; skel.bones.len()];
        for i in [6, 7] {
            skin[i] = vec![Vec3::new(0.06 * k, -0.2, 0.0); 30];
            skin[i].extend([Vec3::new(0.25 * k, -0.2, 0.0); 70]);
        }
        let cols = auto_generate_colliders(&skel, &skin);
        for (i, cap) in [(6, 0.13), (7, 0.08)] {
            let r = cols.iter().find(|c| c.bone_index == i).unwrap().radius;
            assert!((r - cap * k).abs() < 1e-5);
        }
        skin[6].fill(Vec3::new(0.21 * k, -0.2, 0.0));
        let thick = auto_generate_colliders(&skel, &skin);
        assert!(thick.iter().any(|c| c.bone_index == 6 && c.radius > 0.2 * k));
    }

    #[test]
    fn named_accessories_are_not_body_capsules() {
        for name in ["Rig:Tail_01", "tent_a", "chain", "jess_l", "bag_02", "bell", "ear_r",
            "sac_a", "coat_03", "Hair01", "apron", "rig|scarf_1"]
        {
            assert!(is_physics_helper(name), "{name}");
        }
        for name in ["body", "spine", "pelvis", "thigh", "calf", "upperarm", "lowerarm",
            "head", "neck", "clavicle", "belly", "forearm_l", "gear_a", "tailRig:spine_01"]
        {
            assert!(!is_physics_helper(name), "{name}");
        }
    }

    #[test]
    fn high_floor_does_not_lift_an_authored_tip() {
        let skel = make_chain_skeleton();
        let mut pose = skel.rest_pose();
        pose[0].translation.y = -0.12;
        let cfg = SpringChainConfig { floor_y: Some(0.24), ..Default::default() };
        let mut live = SpringLiveState::default();
        for f in 0..60 {
            let out = live.step(&skel, &pose, &[1], &cfg, &[], f as f64 / 60.0, 1.0 / 60.0);
            assert!(out[1].rotation.angle_between(pose[1].rotation) < 1e-4);
        }
    }

    #[test]
    fn fallen_cape_keeps_ground_contact_even_when_the_animated_tip_is_underground() {
        let skel = make_chain_skeleton();
        let mut pose = skel.rest_pose();
        pose[0].translation.y = -0.2;
        pose[1].rotation = Quat::from_rotation_z(-0.8);
        let tip_y = |p: &[Transform]| skel.compute_world_matrices(p)[2].w_axis.y;
        assert!(tip_y(&pose) < -0.07);
        for floor_y in [0.0, 0.24, -0.04] {
            let cfg = SpringChainConfig { floor_y: Some(floor_y), gravity_scale: 0.0, ..Default::default() };
            let mut live = SpringLiveState::default();
            for f in 0..60 {
                let out = live.step(&skel, &pose, &[1], &cfg, &[], f as f64 / 60.0, 1.0 / 60.0);
                if f >= 30 {
                    assert!((tip_y(&out) - floor_y.min(0.0)).abs() < 0.001, "tip y = {}", tip_y(&out));
                }
            }
        }
    }

    #[test]
    fn embedded_point_spring_settles_without_repeated_snaps() {
        let skel = make_chain_skeleton();
        let mut pose = skel.rest_pose();
        // The tip rests 30 cm from the capsule axis, but its animated goal is deeper.
        pose[1].translation.y = 0.2;
        let col = BodyCollider { bone_index: 0, offset: Vec3::ZERO, end_offset: Vec3::X, radius: 0.32, enabled: true };
        let cfg = SpringChainConfig { floor_y: None, gravity_scale: 0.0, ..Default::default() };
        let mut live = SpringLiveState::default();
        let mut previous = 0.0;
        let mut snaps = 0;
        for f in 0..600 {
            let out = live.step(&skel, &pose, &[1], &cfg, std::slice::from_ref(&col), f as f64 / 60.0, 1.0 / 60.0);
            let tip = skel.compute_world_matrices(&out)[2].w_axis.y - pose[0].translation.y;
            if f >= 300 && tip - previous > 0.01 {
                snaps += 1;
            }
            previous = tip;
        }
        assert_eq!(snaps, 0);
        assert!((previous - 0.27).abs() < 0.001, "settled at {previous}");
    }

    #[test]
    fn point_spring_allows_bind_overlap_but_stops_deeper_intrusion() {
        let skel = make_chain_skeleton();
        let rest = skel.compute_world_matrices(&skel.rest_pose());
        let origin = rest[0].w_axis.truncate();
        let contact = SpringContact { chain_root: 1, rest_tip: origin + Vec3::X * 0.2, rest_world: &rest };
        let col = BodyCollider { bone_index: 0, offset: Vec3::ZERO, end_offset: Vec3::ZERO, radius: 0.3, enabled: true };
        for (d, expected) in [(0.2, 0.2), (0.18, 0.18), (0.05, 0.17)] {
            let mut pos = origin + Vec3::X * d;
            push_point_out_of_colliders(&mut pos, None, 0.015, 2, &skel, &rest, std::slice::from_ref(&col), Some(&contact));
            assert!(pos.distance(origin + Vec3::X * expected) < 1e-5);
        }
    }

    #[test]
    fn sibling_exclusion_and_collision_turn_limit_apply_to_the_whole_chain() {
        let mut skel = make_chain_skeleton();
        let mut arm = skel.bones[0].clone();
        arm.name = "upperarm_l".into();
        arm.rest_local.translation = Vec3::Z;
        skel.bones.push(arm);
        let col = BodyCollider { bone_index: 4, offset: Vec3::ZERO, end_offset: Vec3::X, radius: 0.26, enabled: true };
        for width in [0.0, 0.1] {
            for (sibling, embedded) in [(true, true), (true, false), (false, false)] {
                skel.bones[4].parent = sibling.then_some(0);
                skel.bones[4].rest_local.translation = if embedded { Vec3::Y * 0.03 } else { Vec3::Z };
                let cfg = SpringChainConfig { cloth_width_m: width, gravity_scale: 0.0, ..Default::default() };
                let mut pose = skel.rest_pose();
                pose[4].translation = Vec3::new(0.0, if sibling { 0.29 } else { 1.29 }, 0.0);
                let mut live = SpringLiveState::default();
                let out = live.step(&skel, &pose, &[1, 2, 3], &cfg, std::slice::from_ref(&col), 0.0, 1.0 / 60.0);
                for i in 1..=3 {
                    let deg = pose[i].rotation.angle_between(out[i].rotation).to_degrees();
                    assert!(deg < 15.0, "{deg}");
                    if embedded {
                        assert!(deg < 0.001);
                    } else if i == 1 {
                        assert!(deg > 1.0);
                    }
                }
            }
        }
    }

    #[test]
    fn automatic_colliders_exclude_cloth_even_with_skin_and_skip_two_hops() {
        let mut skel = crate::ik::tests::humanoid_skeleton();
        let count = skel.bones.len();
        for name in ["phys_cape_l_01", "phys_tabard_f_01", "Cape01", "tabard", "cloth01", "rig:Skirt_L"] {
            let mut bone = skel.bones[6].clone();
            bone.name = name.into();
            skel.bones.push(bone);
        }
        let skin = vec![vec![Vec3::X, Vec3::Z]; skel.bones.len()];
        let cols = auto_generate_colliders(&skel, &skin);
        assert!(cols.iter().all(|c| c.bone_index < count));
        assert!(cols.iter().any(|c| c.bone_index == 5 && c.radius <= 0.181));
        for (a, b) in [(3, 5), (5, 3), (6, 8), (8, 12)] {
            assert!(is_collider_self_or_adjacent(&skel, a, b));
        }
        assert!(!is_collider_self_or_adjacent(&skel, 5, 10));
    }

    #[test]
    fn automatic_collision_moves_only_the_arm_and_does_not_sum_duplicate_contacts() {
        let skel = crate::ik::tests::humanoid_skeleton();
        let rest = skel.rest_pose();
        let target = world_p(&skel, &rest, 5) - Vec3::X * 0.08;
        let pose = solve_limb_ik(&skel, &rest, &[13, 14, 15], target, None, None, true);
        let sphere = |bone_index| BodyCollider {
            bone_index, offset: Vec3::ZERO, end_offset: Vec3::ZERO, radius: 0.15, enabled: true,
        };
        let cfg = SelfCollisionConfig::default();
        let solve = |cols: &[BodyCollider]| resolve_self_collision_pose(&skel, &pose, &[], cols, &cfg);
        let fixed = solve(&[sphere(5), sphere(15)]);
        let gap = |p: &[Transform]| world_p(&skel, p, 5).distance(world_p(&skel, p, 15));
        assert!(gap(&fixed) > gap(&pose) + 0.03);
        for i in 0..pose.len() {
            if !(13..=15).contains(&i) {
                assert_eq!(fixed[i], pose[i], "{}", skel.bones[i].name);
            }
        }
        let duplicate = solve(&[sphere(5), sphere(5), sphere(15)]);
        assert!((gap(&duplicate) - gap(&fixed)).abs() < 1e-4);
    }

    #[test]
    fn auto_generate_colliders_from_skeleton_and_hulls() {
        let skel = make_humanoid_skeleton();
        let cols_no_hull = auto_generate_colliders(&skel, &[]);
        assert!(cols_no_hull.len() >= 4);
        assert!(cols_no_hull.iter().all(|c| c.enabled && c.radius > 0.02));

        let mut hulls = vec![Vec::new(); skel.bones.len()];
        hulls[2] = vec![
            Vec3::new(-0.16, 0.0, -0.12),
            Vec3::new(0.16, 0.2, 0.12),
            Vec3::new(0.0, 0.1, 0.15),
        ];
        let cols_hull = auto_generate_colliders(&skel, &hulls);
        let chest_col = cols_hull
            .iter()
            .find(|c| c.bone_index == 2)
            .expect("chest collider missing");
        assert!(chest_col.radius >= 0.08 && chest_col.radius <= 0.35);

        // A round thigh of 8 cm with one spike on it is still 8 cm thick.
        let mut skin = vec![Vec::new(); skel.bones.len()];
        skin[6] = (0..200)
            .map(|i| {
                let (a, y) = (i as f32, -0.1 - 0.25 * i as f32 / 200.0);
                Vec3::new(a.cos() * 0.08, y, a.sin() * 0.08)
            })
            .chain([Vec3::new(0.4, -0.2, 0.0)])
            .collect();
        let cols = auto_generate_colliders(&skel, &skin);
        let thigh = cols.iter().find(|c| c.bone_index == 6).expect("thigh capsule");
        assert!((thigh.radius - 0.08).abs() < 0.01, "{}", thigh.radius);
    }

    #[test]
    fn auto_colliders_keep_their_thickness_on_a_scaled_armature() {
        let skel = crate::ik::tests::humanoid_skeleton();
        let mut cm = skel.clone();
        for b in &mut cm.bones {
            b.rest_local.translation *= if b.parent.is_some() { 100.0 } else { 1.0 };
            if b.parent.is_none() {
                b.rest_local.scale = Vec3::splat(0.01);
            }
        }
        let (a, b) = (auto_generate_colliders(&skel, &[]), auto_generate_colliders(&cm, &[]));
        assert_eq!(a.len(), b.len());
        for (a, b) in a.iter().zip(&b) {
            assert!((a.radius - b.radius).abs() < 1e-4, "bone {}: {} vs {}", a.bone_index, a.radius, b.radius);
        }
    }

    #[test]
    fn spring_chain_preserves_bone_lengths_and_bakes_with_boundary_blend() {
        let skel = make_chain_skeleton();
        let mut base = Clip::new_empty("move", 1.0, 30.0);
        base.set_bone_key(
            0,
            0.0,
            Transform::new(Vec3::new(0.0, 1.0, 0.0), Quat::IDENTITY, Vec3::ONE),
            1e-4,
        );
        base.set_bone_key(
            0,
            0.5,
            Transform::new(Vec3::new(0.6, 1.0, 0.0), Quat::IDENTITY, Vec3::ONE),
            1e-4,
        );
        base.set_bone_key(
            0,
            1.0,
            Transform::new(Vec3::new(0.0, 1.0, 0.0), Quat::IDENTITY, Vec3::ONE),
            1e-4,
        );

        let mut live = SpringLiveState::default();
        let cfg = SpringChainConfig {
            stiffness: 14.0,
            damping: 1.0,
            gravity_y: -9.81,
            gravity_scale: 2.0,
            wind_strength: 2.0,
            loop_warmup_passes: 2,
            ..SpringChainConfig::default()
        };

        let pose0 = sample_pose(&skel, &base, 0.0);
        let mut stepped = pose0.clone();
        for f in 0..20 {
            let t = f as f64 / 30.0;
            let anim = sample_pose(&skel, &base, t);
            stepped = live.step(&skel, &anim, &[1, 2, 3], &cfg, &[], t, 1.0 / 30.0);
            let w = skel.compute_world_matrices(&stepped);
            let l12 = (w[2].transform_point3(Vec3::ZERO) - w[1].transform_point3(Vec3::ZERO))
                .length();
            let l23 = (w[3].transform_point3(Vec3::ZERO) - w[2].transform_point3(Vec3::ZERO))
                .length();
            assert!((l12 - 0.25).abs() < 1e-4, "bone 1-2 stretched: {l12}");
            assert!((l23 - 0.25).abs() < 1e-4, "bone 2-3 stretched: {l23}");
        }
        // Gravity should droop hair_02/hair_03 below horizontal.
        let w_end = skel.compute_world_matrices(&stepped);
        assert!(
            w_end[3].transform_point3(Vec3::ZERO).y < w_end[1].transform_point3(Vec3::ZERO).y,
            "spring chain did not droop under gravity"
        );

        live.reset();
        let mut stack = LayerStack::from_base(base);
        let base_start = stack.evaluate(&skel, 0.0);
        let range = PhysicsRangeConfig {
            use_subrange: false,
            start_time: 0.0,
            end_time: 1.0,
            blend_sec: 0.15,
        };
        let (layer_idx, frames) =
            bake_spring_chains_to_layer(&skel, &mut stack, &[1, 2, 3], &cfg, &[], &range)
                .expect("spring bake failed");
        assert_eq!(stack.layers[layer_idx].mode, LayerMode::Override);
        assert_eq!(stack.layers[layer_idx].bone_mask, vec![1, 2, 3]);
        assert!(frames >= 30);

        // Whole-clip bake of a looping source: no fade back to the source pose at the ends
        // (the hair stays drooped), and the last frame matches the first so the loop is seamless.
        let eval_start = stack.evaluate(&skel, 0.0);
        let eval_end = stack.evaluate(&skel, 1.0);
        let w0 = skel.compute_world_matrices(&eval_start);
        let wb = skel.compute_world_matrices(&base_start);
        assert!(
            w0[3].transform_point3(Vec3::ZERO).y < wb[3].transform_point3(Vec3::ZERO).y - 0.01,
            "first frame was faded back to the undrooped source pose"
        );
        for b in 1..=3 {
            assert!(
                eval_start[b].rotation.dot(eval_end[b].rotation).abs() > 0.9999,
                "bone {b} jumps where the loop wraps"
            );
        }
    }

    #[test]
    fn spring_droop_angle_does_not_depend_on_bone_length() {
        // One horizontal bone pointing +X, its child marks the tip. Same settings, two lengths.
        let droop_deg = |len: f32| {
            let skel = Skeleton {
                fbx_frames: false,
                bones: vec![
                    Bone {
                        name: "root".into(),
                        parent: None,
                        rest_local: Transform::new(Vec3::new(0.0, 1.5, 0.0), Quat::IDENTITY, Vec3::ONE),
                        inverse_bind: Mat4::IDENTITY,
                    },
                    Bone {
                        name: "tail_01".into(),
                        parent: Some(0),
                        rest_local: Transform::IDENTITY,
                        inverse_bind: Mat4::IDENTITY,
                    },
                    Bone {
                        name: "tail_02".into(),
                        parent: Some(1),
                        rest_local: Transform::new(Vec3::new(len, 0.0, 0.0), Quat::IDENTITY, Vec3::ONE),
                        inverse_bind: Mat4::IDENTITY,
                    },
                ],
            };
            let cfg = SpringChainConfig {
                stiffness: 40.0,
                damping: 0.6,
                gravity_scale: 2.0,
                floor_y: None,
                use_colliders: false,
                ..SpringChainConfig::default()
            };
            let rest = skel.rest_pose();
            let mut live = SpringLiveState::default();
            let mut pose = rest.clone();
            for f in 0..240 {
                pose = live.step(&skel, &rest, &[1], &cfg, &[], f as f64 / 60.0, 1.0 / 60.0);
            }
            let w = skel.compute_world_matrices(&pose);
            let v = w[2].transform_point3(Vec3::ZERO) - w[1].transform_point3(Vec3::ZERO);
            (-v.y).atan2(v.x).to_degrees()
        };
        let short = droop_deg(0.05);
        let long = droop_deg(0.5);
        assert!(short > 3.0 && long > 3.0, "no droop: {short} / {long}");
        assert!((short - long).abs() < 3.0, "droop differs by length: {short} vs {long}");
    }

    #[test]
    fn a_level_tail_keeps_its_pose_until_the_body_leans_and_a_hanging_cape_always_hangs() {
        // The chain runs along `dir` from the body, which leans by `lean`.
        let settled = |dir: Vec3, lean: Quat| {
            let bone = |name: &str, parent, at| Bone {
                name: name.into(),
                parent,
                rest_local: Transform::new(at, Quat::IDENTITY, Vec3::ONE),
                inverse_bind: Mat4::IDENTITY,
            };
            let skel = Skeleton {
                fbx_frames: false,
                bones: vec![
                    bone("pelvis", None, Vec3::new(0.0, 1.5, 0.0)),
                    bone("tail_01", Some(0), Vec3::ZERO),
                    bone("tail_02", Some(1), dir * 0.3),
                ],
            };
            let cfg = SpringChainConfig { damping: 0.8, floor_y: None, use_colliders: false, ..SpringChainConfig::default() };
            let mut anim = skel.rest_pose();
            anim[0].rotation = lean;
            let mut live = SpringLiveState::default();
            let mut pose = anim.clone();
            for f in 0..240 {
                pose = live.step(&skel, &anim, &[1], &cfg, &[], f as f64 / 60.0, 1.0 / 60.0);
            }
            let at = |p: &[Transform]| {
                let w = skel.compute_world_matrices(p);
                (w[2].w_axis - w[1].w_axis).truncate().normalize()
            };
            (at(&anim), at(&pose))
        };
        let turned = |(a, b): (Vec3, Vec3)| a.angle_between(b).to_degrees();
        assert!(turned(settled(Vec3::X, Quat::IDENTITY)) < 0.1, "a level tail must not sag while the body stands");
        assert!(turned(settled(Vec3::new(0.7, 0.7, 0.0), Quat::IDENTITY)) < 0.1, "nor a raised one");
        assert!(turned(settled(Vec3::X, Quat::from_rotation_z(0.7))) < 0.1, "and gravity must never lift one");
        let (_, hung) = settled(Vec3::X, Quat::from_rotation_x(1.5));
        assert!(hung.y < -0.2, "a tail hangs when the body lies on its side: {hung}");
        let (keyed, hung) = settled(Vec3::NEG_Y, Quat::from_rotation_z(0.7));
        let (from, to) = (keyed.angle_between(Vec3::NEG_Y), hung.angle_between(Vec3::NEG_Y));
        assert!(to < from * 0.8 && hung.x * keyed.x > 0.0, "a cape goes to the plumb line, not past it: {keyed} {hung}");
    }

    #[test]
    fn a_spring_chain_is_not_pushed_by_its_own_capsules() {
        let skel = make_chain_skeleton();
        let rest = skel.rest_pose();
        let cfg = SpringChainConfig { floor_y: None, ..SpringChainConfig::default() };
        let capsule = |bone_index: usize| BodyCollider {
            bone_index,
            offset: Vec3::ZERO,
            end_offset: Vec3::X * 0.2,
            radius: 0.3,
            enabled: true,
        };
        let run = |pose: &[Transform], cols: &[BodyCollider]| {
            let mut live = SpringLiveState::default();
            (0..60).map(|f| live.step(&skel, pose, &[1, 2, 3], &cfg, cols, f as f64 / 60.0, 1.0 / 60.0)).last()
        };
        assert_eq!(run(&rest, &[capsule(1), capsule(2), capsule(3)]), run(&rest, &[]));
        assert_eq!(run(&rest, &[capsule(0)]), run(&rest, &[]), "allow the overlap at rest");
        let mut inside = rest;
        inside[1].translation.y -= 0.15;
        assert_ne!(run(&inside, &[capsule(0)]), run(&inside, &[]), "the body must still push the chain");
    }

    /// An apron hanging from a pelvis at x = 0, its bones laid out along `axis`, with a vertical leg
    /// capsule at x = 0.2 that starts behind it and swings forward through it.
    fn apron_run(axis: Quat, cloth_width_m: f32, serde_old: bool) -> Vec<[f32; 3]> {
        let bone = |name: &str, parent, at: Vec3, rot| Bone {
            name: name.into(),
            parent,
            rest_local: Transform::new(at, rot, Vec3::ONE),
            inverse_bind: Mat4::IDENTITY,
        };
        let down = axis.inverse() * Vec3::new(0.0, -0.2, 0.0);
        let skel = Skeleton {
            fbx_frames: false,
            bones: vec![
                bone("pelvis", None, Vec3::new(0.0, 1.0, 0.0), Quat::IDENTITY),
                bone("leg", Some(0), Vec3::new(0.2, 0.0, -0.2), Quat::IDENTITY),
                bone("apron_01", Some(0), Vec3::ZERO, axis),
                bone("apron_02", Some(2), down, Quat::IDENTITY),
                bone("apron_03", Some(3), down, Quat::IDENTITY),
            ],
        };
        let leg = BodyCollider { bone_index: 1, offset: Vec3::ZERO, end_offset: Vec3::NEG_Y, radius: 0.1, enabled: true };
        let mut cfg = SpringChainConfig { floor_y: None, cloth_width_m, ..SpringChainConfig::default() };
        if serde_old {
            let mut v = serde_json::to_value(&cfg).unwrap();
            v.as_object_mut().unwrap().remove("cloth_width_m").expect("saved with the other settings");
            cfg = serde_json::from_value(v).unwrap();
        }
        let mut live = SpringLiveState::default();
        let mut pose = skel.rest_pose();
        let mut tips = vec![];
        for f in 0..40 {
            pose[1].translation.z = -0.2 + 0.3 * (f as f32 / 20.0).min(1.0);
            let out = live.step(&skel, &pose, &[2, 3, 4], &cfg, &[leg.clone()], f as f64 / 30.0, 1.0 / 30.0);
            tips.push(skel.compute_world_matrices(&out)[4].w_axis.truncate().to_array());
        }
        tips
    }

    #[test]
    fn a_leg_at_the_edge_of_wide_cloth_pushes_it_forward_and_never_ends_up_before_it() {
        // The leg passes 0.2 m beside the bone: beyond its 0.1 m capsule, within the half width of 0.2 m.
        for axis in [Quat::IDENTITY, Quat::from_rotation_z(1.2) * Quat::from_rotation_y(0.7)] {
            let narrow = apron_run(axis, 0.0, false);
            assert!(narrow.iter().all(|p| p[2].abs() < 1e-4), "the bone's own line never meets the leg");
            let wide = apron_run(axis, 0.4, false);
            let [x, y, z] = *wide.last().unwrap();
            let edge = Vec3::new(x + 0.2, y, z);
            let gap = edge.with_y(0.0).distance(Vec3::new(0.2, 0.0, 0.1));
            assert!(gap > 0.1 - 1e-3, "the edge is still {gap} m from the middle of the leg");
            assert!(x.abs() < 1e-3, "it must swing forward, not slip {x} m aside");
            assert!(z > 0.1, "the cloth must lie in front of the leg, not behind it: z = {z}");
            assert!(wide.iter().flatten().all(|v| v.is_finite()));
        }
    }

    #[test]
    fn without_a_cloth_width_the_spring_is_exactly_what_it_was() {
        // Numbers saved before the setting existed load as 0 and give the same bits.
        assert_eq!(apron_run(Quat::IDENTITY, 0.0, false), apron_run(Quat::IDENTITY, 0.0, true));
        assert_eq!(apron_run(Quat::IDENTITY, 0.4, true), apron_run(Quat::IDENTITY, 0.0, false));
        assert_eq!(apron_run(Quat::IDENTITY, f32::NAN, false), apron_run(Quat::IDENTITY, 0.0, false));
    }

    #[test]
    fn spring_tip_stiffness_scale_lets_the_tip_swing_more() {
        let skel = make_chain_skeleton();
        let rest = skel.rest_pose();
        let run = |tip_scale: f32| {
            let cfg = SpringChainConfig {
                stiffness: 30.0,
                tip_stiffness_scale: tip_scale,
                gravity_scale: 2.0,
                floor_y: None,
                ..SpringChainConfig::default()
            };
            let mut live = SpringLiveState::default();
            let mut pose = rest.clone();
            for f in 0..120 {
                pose = live.step(&skel, &rest, &[1, 2, 3], &cfg, &[], f as f64 / 60.0, 1.0 / 60.0);
            }
            let w = skel.compute_world_matrices(&pose);
            w[3].transform_point3(Vec3::ZERO).y
        };
        let even = run(1.0);
        let soft_tip = run(0.3);
        assert!(soft_tip < even - 1e-3, "softer tip should hang lower: {soft_tip} vs {even}");
    }

    #[test]
    fn ballistic_impact_produces_gravity_parabola_and_landing_dip() {
        let skel = make_humanoid_skeleton();
        let mut base = Clip::new_empty("jump", 1.2, 30.0);
        base.set_bone_key(
            0,
            0.0,
            Transform::new(Vec3::new(0.0, 0.9, 0.0), Quat::IDENTITY, Vec3::ONE),
            1e-4,
        );
        base.set_bone_key(
            0,
            1.2,
            Transform::new(Vec3::new(1.2, 0.9, 0.0), Quat::IDENTITY, Vec3::ONE),
            1e-4,
        );
        let mut stack = LayerStack::from_base(base);
        let cfg = BallisticConfig {
            gravity_scale: 1.0,
            impact_duration: 0.3,
            impact_depth_m: 0.18,
            spine_pitch_deg: 15.0,
            lock_feet_on_land: true,
        };

        let (layer_idx, frames) =
            bake_ballistic_impact_to_layer(&skel, &mut stack, &cfg, 0.2, 0.8, 0.05, true)
                .expect("ballistic bake failed");
        assert_eq!(stack.layers[layer_idx].mode, LayerMode::Override);
        assert!(frames >= 20);

        // Mid-air apex at t=0.5: h = 0.5 * 9.81 * 0.3 * 0.3 = 0.44145m above 0.9m.
        let apex_pose = stack.evaluate(&skel, 0.5);
        let apex_w = skel.compute_world_matrices(&apex_pose);
        let apex_p = apex_w[0].transform_point3(Vec3::ZERO);
        let expected_y = 0.9 + 0.5 * 9.81 * 0.3 * 0.3;
        assert!(
            (apex_p.y - expected_y).abs() < 0.02,
            "apex y {} vs expected {}",
            apex_p.y,
            expected_y
        );
        // X is preserved from base linear travel (0.5 / 1.2 * 1.2 = 0.5).
        assert!((apex_p.x - 0.5).abs() < 0.02);

        // Landing dip around t = 0.8 + 0.1 = 0.9 should be below 0.9m.
        let dip_pose = stack.evaluate(&skel, 0.9);
        let dip_w = skel.compute_world_matrices(&dip_pose);
        assert!(
            dip_w[0].transform_point3(Vec3::ZERO).y < 0.80,
            "pelvis did not dip on landing"
        );
    }

    #[test]
    fn partial_ragdoll_reacts_to_impulse_and_respects_floor() {
        let skel = make_humanoid_skeleton();
        let base = Clip::new_empty("idle", 1.0, 30.0);
        let mut stack = LayerStack::from_base(base);
        let cfg = RagdollConfig {
            gravity_y: -9.81,
            active_follow: 0.0,
            damping: 0.15,
            impulse_world: Vec3::new(0.0, -2.0, -5.0),
            floor_y: 0.0,
            bounce: 0.25,
            apply_joint_limits: true,
        };
        let range = PhysicsRangeConfig {
            use_subrange: true,
            start_time: 0.1,
            end_time: 0.9,
            blend_sec: 0.08,
        };
        let (layer_idx, frames) =
            bake_partial_ragdoll_to_layer(&skel, &mut stack, &[3], Some(4), &cfg, &[], &range)
                .expect("ragdoll bake failed");
        assert_eq!(stack.layers[layer_idx].mode, LayerMode::Override);
        assert!(stack.layers[layer_idx].bone_mask.contains(&3));
        assert!(stack.layers[layer_idx].bone_mask.contains(&5));
        assert!(frames >= 20);

        // Right after the hit the arm is thrown along the impulse (-Z). Later it swings on
        // around the shoulder, as a real pendulum does, so only the first frames are checked.
        let early_pose = stack.evaluate(&skel, 0.17);
        let early_hand = skel.compute_world_matrices(&early_pose)[5].transform_point3(Vec3::ZERO);
        assert!(early_hand.z < -0.05, "arm did not react to -Z impulse: {early_hand:?}");
        for f in 0..=27 {
            let t = 0.1 + f as f64 / 30.0;
            let w = skel.compute_world_matrices(&stack.evaluate(&skel, t));
            let hand_p = w[5].transform_point3(Vec3::ZERO);
            assert!(hand_p.y >= cfg.floor_y - 1e-3, "hand below floor at {t}: {hand_p:?}");
        }
    }

    #[test]
    fn self_collision_pushes_penetrating_hand_out_of_chest() {
        let skel = make_humanoid_skeleton();
        let mut pose = skel.rest_pose();
        // Fold arm inward so hand_r penetrates chest (at (0, 1.4, 0)).
        pose[3].rotation = Quat::from_rotation_z(std::f32::consts::PI * 0.85);
        pose[4].rotation = Quat::from_rotation_z(std::f32::consts::PI * 0.55);

        let chest_col = BodyCollider {
            bone_index: 2,
            offset: Vec3::new(0.0, -0.1, 0.0),
            end_offset: Vec3::new(0.0, 0.15, 0.0),
            radius: 0.22,
            enabled: true,
        };
        let cfg = SelfCollisionConfig {
            margin: 0.02,
            strength: 1.0,
            iterations: 6,
            ..SelfCollisionConfig::default()
        };

        let before_w = skel.compute_world_matrices(&pose);
        let before_dist = (before_w[5].transform_point3(Vec3::ZERO)
            - before_w[2].transform_point3(Vec3::ZERO))
        .length();

        let fixed = resolve_self_collision_pose(&skel, &pose, &[5], &[chest_col.clone()], &cfg);
        let after_w = skel.compute_world_matrices(&fixed);
        let after_dist = (after_w[5].transform_point3(Vec3::ZERO)
            - after_w[2].transform_point3(Vec3::ZERO))
        .length();
        assert!(
            after_dist > before_dist,
            "hand was not pushed out of chest: {before_dist} -> {after_dist}"
        );

        // Verify layer bake too.
        let mut base = Clip::new_empty("clip", 0.5, 30.0);
        base.set_bone_key(3, 0.0, pose[3], 1e-4);
        base.set_bone_key(4, 0.0, pose[4], 1e-4);
        let mut stack = LayerStack::from_base(base);
        let range = PhysicsRangeConfig {
            use_subrange: false,
            start_time: 0.0,
            end_time: 0.5,
            blend_sec: 0.05,
        };
        let (layer_idx, frames) =
            bake_self_collision_to_layer(&skel, &mut stack, &[5], &[chest_col], &cfg, &range)
                .expect("self collision bake failed");
        assert_eq!(stack.layers[layer_idx].mode, LayerMode::Override);
        assert!(frames >= 15);
    }

    #[test]
    fn collision_bake_reuses_only_matching_samples_on_a_fractional_frame_grid() {
        let skel = make_humanoid_skeleton();
        let mut clip = Clip::new_empty("reach", 0.51, 30.0);
        for (b, turn) in [(3, 0.85), (4, 0.55)] {
            let mut tf = skel.bones[b].rest_local;
            clip.set_bone_key(b, 0.0, tf, 1e-6);
            tf.rotation = Quat::from_rotation_z(std::f32::consts::PI * turn);
            clip.set_bone_key(b, 0.51, tf, 1e-6);
        }
        let cols = [BodyCollider {
            bone_index: 2,
            offset: Vec3::new(0.0, -0.1, 0.0),
            end_offset: Vec3::new(0.0, 0.15, 0.0),
            radius: 0.22,
            enabled: true,
        }];
        let mut stack = LayerStack::from_base(clip);
        let mut direct = stack.clone();
        let cfg = SelfCollisionConfig::default();
        let range = PhysicsRangeConfig::default();
        let solver = CollisionSolver::new(&skel, &[5], &cols, &cfg, skel.bones.len());
        let detected = (0..=15).map(|i| {
            let t = if i == 15 { 0.51 } else { i as f64 / 30.0 };
            let pose = stack.evaluate(&skel, t);
            let pushed = solver.resolve(&pose);
            (pose, pushed)
        }).collect();
        solver.bake(&mut stack, &range, detected).unwrap();
        bake_self_collision_to_layer(&skel, &mut direct, &[5], &cols, &cfg, &range).unwrap();
        assert_eq!(stack, direct);
    }

    #[test]
    fn weapon_inertia_lags_behind_fast_swing_and_clamps_max_angle() {
        let skel = make_humanoid_skeleton();
        let mut base = Clip::new_empty("swing", 0.8, 30.0);
        base.set_bone_key(
            5,
            0.0,
            Transform::new(Vec3::new(0.25, 0.0, 0.0), Quat::IDENTITY, Vec3::ONE),
            1e-4,
        );
        base.set_bone_key(
            5,
            0.25,
            Transform::new(
                Vec3::new(0.25, 0.0, 0.0),
                Quat::from_rotation_x(1.6),
                Vec3::ONE,
            ),
            1e-4,
        );
        base.set_bone_key(
            5,
            0.8,
            Transform::new(
                Vec3::new(0.25, 0.0, 0.0),
                Quat::from_rotation_x(1.6),
                Vec3::ONE,
            ),
            1e-4,
        );

        let mut stack = LayerStack::from_base(base.clone());
        let cfg = WeaponInertiaConfig {
            mass_kg: 4.0,
            stiffness: 24.0,
            damping_ratio: 0.35,
            max_lag_deg: 25.0,
            weapon_length_m: 1.2,
        };
        let range = PhysicsRangeConfig {
            use_subrange: false,
            start_time: 0.0,
            end_time: 0.8,
            blend_sec: 0.06,
        };

        let (layer_idx, frames) =
            bake_weapon_inertia_to_layer(&skel, &mut stack, &[5], &cfg, &range)
                .expect("weapon inertia bake failed");
        assert_eq!(stack.layers[layer_idx].mode, LayerMode::Override);
        assert_eq!(stack.layers[layer_idx].bone_mask, vec![5]);
        assert!(frames >= 24);

        let base_mid = sample_pose(&skel, &base, 0.2)[5].rotation.normalize();
        let sim_mid = stack.evaluate(&skel, 0.2)[5].rotation.normalize();
        let lag_deg = (2.0 * base_mid.dot(sim_mid).abs().min(1.0).acos()).to_degrees();
        assert!(lag_deg > 1.0, "expected noticeable weapon lag, got {lag_deg} deg");
        assert!(
            lag_deg <= cfg.max_lag_deg + 1.0,
            "weapon lag exceeded clamp: {lag_deg} deg"
        );
    }

    #[test]
    fn config_serde_roundtrip() {
        let mode = PhysicsToolMode::WeaponInertia;
        let json = serde_json::to_string(&mode).expect("serialize");
        let parsed: PhysicsToolMode = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(parsed, mode);

        let col = BodyCollider {
            bone_index: 2,
            offset: Vec3::ZERO,
            end_offset: Vec3::Y * 0.2,
            radius: 0.12,
            enabled: true,
        };
        let cjson = serde_json::to_string(&col).expect("serialize collider");
        let c2: BodyCollider = serde_json::from_str(&cjson).expect("deserialize collider");
        assert_eq!(c2.bone_index, 2);
        assert!((c2.radius - 0.12).abs() < 1e-6);
    }

    fn world_p(skel: &Skeleton, pose: &[Transform], b: usize) -> Vec3 {
        skel.compute_world_matrices(pose)[b].transform_point3(Vec3::ZERO)
    }

    #[test]
    fn self_collision_ignores_pairs_that_overlap_in_rest_pose() {
        let skel = make_humanoid_skeleton();
        let rest = skel.rest_pose();
        // A big chest collider that the upper arm root already sits inside at rest.
        let chest_col = BodyCollider {
            bone_index: 2,
            offset: Vec3::ZERO,
            end_offset: Vec3::new(0.0, 0.2, 0.0),
            radius: 0.5,
            enabled: true,
        };
        let cfg = SelfCollisionConfig { strength: 1.0, iterations: 4, ..SelfCollisionConfig::default() };
        let fixed = resolve_self_collision_pose(&skel, &rest, &[4], &[chest_col], &cfg);
        for b in 0..rest.len() {
            assert!(
                fixed[b].rotation.dot(rest[b].rotation).abs() > 0.99999,
                "bone {b} was pushed although it rests inside that collider"
            );
        }
    }

    #[test]
    fn self_collision_skips_pairs_the_user_ignored() {
        let skel = make_humanoid_skeleton();
        let mut pose = skel.rest_pose();
        pose[3].rotation = Quat::from_rotation_z(std::f32::consts::PI * 0.85);
        pose[4].rotation = Quat::from_rotation_z(std::f32::consts::PI * 0.55);
        let chest_col = BodyCollider {
            bone_index: 2,
            offset: Vec3::new(0.0, -0.1, 0.0),
            end_offset: Vec3::new(0.0, 0.15, 0.0),
            radius: 0.22,
            enabled: true,
        };
        let mut cfg = SelfCollisionConfig { strength: 1.0, iterations: 6, ..SelfCollisionConfig::default() };
        cfg.ignore_pairs.push((2, 5)); // stored either way round
        assert!(cfg.ignores(5, 2));
        let fixed = resolve_self_collision_pose(&skel, &pose, &[5], &[chest_col], &cfg);
        assert!((world_p(&skel, &fixed, 5) - world_p(&skel, &pose, 5)).length() < 1e-5);
    }

    #[test]
    fn weapon_inertia_does_not_kick_on_the_first_frame_of_a_moving_hand() {
        let skel = make_humanoid_skeleton();
        // The whole body slides sideways at a constant speed: no acceleration, so no lag.
        let mut base = Clip::new_empty("slide", 0.5, 30.0);
        base.set_bone_key(0, 0.0, Transform::new(Vec3::new(0.0, 0.9, 0.0), Quat::IDENTITY, Vec3::ONE), 1e-4);
        base.set_bone_key(0, 0.5, Transform::new(Vec3::new(1.5, 0.9, 0.0), Quat::IDENTITY, Vec3::ONE), 1e-4);
        let mut stack = LayerStack::from_base(base.clone());
        let range = PhysicsRangeConfig { use_subrange: false, blend_sec: 0.0, ..PhysicsRangeConfig::default() };
        bake_weapon_inertia_to_layer(&skel, &mut stack, &[5], &WeaponInertiaConfig::default(), &range)
            .expect("weapon bake");
        for f in 0..15 {
            let t = f as f64 / 30.0;
            let a = sample_pose(&skel, &base, t)[5].rotation.normalize();
            let b = stack.evaluate(&skel, t)[5].rotation.normalize();
            let lag_deg = (2.0 * a.dot(b).abs().min(1.0).acos()).to_degrees();
            assert!(lag_deg < 0.5, "weapon lagged {lag_deg} deg at frame {f} with no acceleration");
        }
    }

    #[test]
    fn ballistic_landing_leans_the_chest_forward_whatever_the_spine_axes() {
        let mut skel = crate::ik::tests::humanoid_skeleton();
        // Spine bones whose local X is not the character's side axis (common in exported rigs).
        let quarter = Quat::from_rotation_y(std::f32::consts::FRAC_PI_2);
        let spine = skel.find_bone_by_name("spine_01").unwrap();
        skel.bones[spine].rest_local.rotation = quarter;
        let head = skel.find_bone_by_name("head").unwrap();
        let pelvis = skel.find_bone_by_name("pelvis").unwrap();

        let mut base = Clip::new_empty("jump", 1.2, 30.0);
        base.set_bone_key(pelvis, 0.0, skel.bones[pelvis].rest_local, 1e-4);
        let mut stack = LayerStack::from_base(base.clone());
        let cfg = BallisticConfig { spine_pitch_deg: 30.0, lock_feet_on_land: false, ..BallisticConfig::default() };
        bake_ballistic_impact_to_layer(&skel, &mut stack, &cfg, 0.2, 0.7, 0.05, false)
            .expect("ballistic bake");
        let t_peak = 0.7 + cfg.impact_duration / 3.0;
        let before = world_p(&skel, &sample_pose(&skel, &base, t_peak), head)
            - world_p(&skel, &sample_pose(&skel, &base, t_peak), pelvis);
        let after_pose = stack.evaluate(&skel, t_peak);
        let after = world_p(&skel, &after_pose, head) - world_p(&skel, &after_pose, pelvis);
        let moved = after - before;
        assert!(moved.z > 0.05, "head should move toward the front (+Z): {moved:?}");
        assert!(moved.x.abs() < 0.02, "head should not lean sideways: {moved:?}");
    }

    #[test]
    fn partial_bake_leaves_later_edits_outside_its_range_visible() {
        let skel = make_chain_skeleton();
        let mut base = Clip::new_empty("move", 1.0, 30.0);
        base.set_bone_key(0, 0.0, Transform::new(Vec3::new(0.0, 1.0, 0.0), Quat::IDENTITY, Vec3::ONE), 1e-4);
        let mut stack = LayerStack::from_base(base);
        let range = PhysicsRangeConfig { use_subrange: true, start_time: 0.3, end_time: 0.6, blend_sec: 0.05 };
        let (li, _) =
            bake_spring_chains_to_layer(&skel, &mut stack, &[1, 2, 3], &SpringChainConfig::default(), &[], &range)
                .expect("spring bake");
        assert_eq!(stack.layers[li].active_range, Some((0.3, 0.6)));
        // Edit the animation below after the bake: outside the range the edit must show.
        let bent = Quat::from_rotation_z(0.7);
        stack.base.set_bone_key(1, 0.1, Transform::new(Vec3::new(0.0, 0.3, 0.0), bent, Vec3::ONE), 1e-4);
        stack.base.set_bone_key(1, 0.9, Transform::new(Vec3::new(0.0, 0.3, 0.0), bent, Vec3::ONE), 1e-4);
        assert!(stack.evaluate(&skel, 0.1)[1].rotation.dot(bent).abs() > 0.9999);
        assert!(stack.evaluate(&skel, 0.9)[1].rotation.dot(bent).abs() > 0.9999);
    }

    #[test]
    fn char_scale_follows_body_size_and_leaves_other_rigs_alone() {
        let skel = crate::ik::tests::humanoid_skeleton();
        let s1 = char_scale(&skel);
        assert!((0.9..1.2).contains(&s1), "adult test rig scale {s1}");
        let mut doll = skel.clone();
        for b in &mut doll.bones {
            b.rest_local.translation *= 0.1;
        }
        assert!((char_scale(&doll) - s1 * 0.1).abs() < 1e-3);
        assert_eq!(char_scale(&make_chain_skeleton()), 1.0);
    }

    #[test]
    fn auto_colliders_skip_helper_bones_without_skin() {
        let mut skel = crate::ik::tests::humanoid_skeleton();
        let twist = |name: &str, parent| Bone {
            name: name.into(),
            parent: Some(parent),
            rest_local: Transform::new(Vec3::new(0.0, -0.1, 0.0), Quat::IDENTITY, Vec3::ONE),
            inverse_bind: Mat4::IDENTITY,
        };
        let aim = skel.bones.len();
        skel.bones.push(twist("aim_offset", 5));
        skel.bones.push(twist("aim_offset_end", aim));
        let skinned = |i: usize| i >= 2 && i < aim;
        let hulls: Vec<Vec<Vec3>> = (0..skel.bones.len())
            .map(|i| if skinned(i) { vec![Vec3::X * 0.08, Vec3::Z * -0.08] } else { Vec::new() })
            .collect();
        let cols = auto_generate_colliders(&skel, &hulls);
        let has = |b: usize| cols.iter().any(|c| c.bone_index == b);
        assert!(!has(0) && !has(1) && !has(aim), "capsule on a bone with no skin");
        assert!((2..=11).all(has), "a skinned body bone lost its capsule");

        // Without a mesh the body is guessed from names, and the bones above the hips stay out.
        let cols = auto_generate_colliders(&skel, &[]);
        assert!(cols.iter().all(|c| c.bone_index >= 2));
        assert!(cols.iter().any(|c| c.bone_index == 2));
    }

    #[test]
    fn auto_collider_follows_the_limb_not_its_twist_bone() {
        let mut skel = make_humanoid_skeleton();
        // thigh_l (6), then a twist helper listed before the calf.
        skel.bones.insert(7, Bone {
            name: "thigh_twist_01_l".into(),
            parent: Some(6),
            rest_local: Transform::IDENTITY,
            inverse_bind: Mat4::IDENTITY,
        });
        skel.bones[8].parent = Some(6);
        skel.bones[9].parent = Some(8);
        let cols = auto_generate_colliders(&skel, &[]);
        let thigh = cols.iter().find(|c| c.bone_index == 6).expect("thigh capsule");
        assert!((thigh.end_offset - thigh.offset).length() > 0.25, "thigh capsule is a ball: {thigh:?}");
    }

    #[test]
    fn spring_bake_of_a_moving_one_shot_clip_starts_at_rest_not_at_its_end() {
        let skel = make_chain_skeleton();
        let mut base = Clip::new_empty("lunge", 1.0, 30.0);
        let at = |x: f32| Transform::new(Vec3::new(x, 1.0, 0.0), Quat::IDENTITY, Vec3::ONE);
        base.set_bone_key(0, 0.0, at(0.0), 1e-4);
        base.set_bone_key(0, 0.5, at(0.0), 1e-4);
        base.set_bone_key(0, 1.0, at(-4.0), 1e-4);
        let mut stack = LayerStack::from_base(base);
        bake_spring_chains_to_layer(
            &skel, &mut stack, &[1, 2, 3], &SpringChainConfig::default(), &[], &PhysicsRangeConfig::default(),
        )
        .expect("spring bake");
        let pose = stack.evaluate(&skel, 0.0);
        let hair = world_p(&skel, &pose, 2) - world_p(&skel, &pose, 1);
        assert!(hair.x > 0.1, "hair starts thrown toward where the clip ends: {hair:?}");
    }

    fn turned_deg(a: Quat, b: Quat) -> f32 {
        a.angle_between(b).to_degrees()
    }

    #[test]
    fn weapon_inertia_lags_a_held_weapon_once() {
        let mut skel = make_humanoid_skeleton();
        skel.bones.push(Bone {
            name: "weapon_r".into(),
            parent: Some(5),
            rest_local: Transform::new(Vec3::new(0.08, 0.0, 0.0), Quat::IDENTITY, Vec3::ONE),
            inverse_bind: Mat4::IDENTITY,
        });
        let weapon = skel.bones.len() - 1;
        let mut base = Clip::new_empty("swing", 0.8, 30.0);
        let hand = |a: f32| Transform::new(Vec3::new(0.25, 0.0, 0.0), Quat::from_rotation_x(a), Vec3::ONE);
        base.set_bone_key(5, 0.0, hand(0.0), 1e-4);
        base.set_bone_key(5, 0.2, hand(2.5), 1e-4);
        let cfg = WeaponInertiaConfig { mass_kg: 6.0, max_lag_deg: 20.0, ..WeaponInertiaConfig::default() };
        let mut stack = LayerStack::from_base(base.clone());
        bake_weapon_inertia_to_layer(&skel, &mut stack, &[], &cfg, &PhysicsRangeConfig::default())
            .expect("weapon bake");
        for f in 0..=24 {
            let t = f as f64 / 30.0;
            let rot = |p: &[Transform]| world_rot_of(skel.compute_world_matrices(p)[weapon]);
            let lag = turned_deg(rot(&sample_pose(&skel, &base, t)), rot(&stack.evaluate(&skel, t)));
            assert!(lag < cfg.max_lag_deg + 1.0, "frame {f}: weapon lags {lag} deg, limit {}", cfg.max_lag_deg);
        }
    }

    #[test]
    fn weapon_inertia_stays_calm_at_the_stiffest_settings() {
        let skel = make_humanoid_skeleton();
        let mut base = Clip::new_empty("flick", 1.0, 30.0);
        let hand = |a: f32| Transform::new(Vec3::new(0.25, 0.0, 0.0), Quat::from_rotation_x(a), Vec3::ONE);
        base.set_bone_key(5, 0.0, hand(0.0), 1e-4);
        base.set_bone_key(5, 0.1, hand(0.5), 1e-4);
        let cfg = WeaponInertiaConfig {
            mass_kg: 0.2, stiffness: 300.0, damping_ratio: 2.0, max_lag_deg: 28.0, weapon_length_m: 0.15,
        };
        let mut stack = LayerStack::from_base(base.clone());
        bake_weapon_inertia_to_layer(&skel, &mut stack, &[5], &cfg, &PhysicsRangeConfig::default())
            .expect("weapon bake");
        for f in 20..=30 {
            let t = f as f64 / 30.0;
            let lag = turned_deg(sample_pose(&skel, &base, t)[5].rotation, stack.evaluate(&skel, t)[5].rotation);
            assert!(lag < 1.0, "weapon still shakes by {lag} deg at frame {f}, hand at rest");
        }
    }

    fn limp() -> RagdollConfig {
        RagdollConfig { active_follow: 0.0, impulse_world: Vec3::ZERO, ..RagdollConfig::default() }
    }

    #[test]
    fn whole_body_ragdoll_falls_instead_of_standing_on_its_root_bone() {
        let skel = crate::ik::tests::humanoid_skeleton();
        let (pelvis, hand) = (2, 11);
        for hit in [None, Some(hand)] {
            let mut stack = LayerStack::from_base(Clip::new_empty("idle", 1.5, 30.0));
            let cfg = RagdollConfig { impulse_world: Vec3::new(0.0, 0.0, -3.0), ..limp() };
            let all: Vec<usize> = (0..skel.bones.len()).collect();
            bake_partial_ragdoll_to_layer(&skel, &mut stack, &all, hit, &cfg, &[], &PhysicsRangeConfig::default())
                .expect("ragdoll bake");
            let pose = stack.evaluate(&skel, 1.5);
            let y = world_p(&skel, &pose, pelvis).y;
            assert!(y < 0.5, "hips still {y} m up after 1.5 s (hit {hit:?})");
            for b in [0, 1] {
                let turn = turned_deg(pose[b].rotation, skel.bones[b].rest_local.rotation);
                assert!(turn < 0.1, "{} turned {turn} deg", skel.bones[b].name);
            }
        }
    }

    #[test]
    fn ragdoll_leaves_a_bone_alone_when_its_child_sits_on_its_joint() {
        let bone = |name: &str, parent, x: f32| Bone {
            name: name.into(),
            parent,
            rest_local: Transform::new(Vec3::new(x, 0.0, 0.0), Quat::IDENTITY, Vec3::ONE),
            inverse_bind: Mat4::IDENTITY,
        };
        let mut skel = Skeleton {
            fbx_frames: false,
            bones: vec![
                bone("chest", None, 0.0),
                bone("arm", Some(0), 0.2),
                bone("arm_offset", Some(1), 0.0),
                bone("fore", Some(2), 0.3),
                bone("palm", Some(3), 0.3),
            ],
        };
        skel.bones[0].rest_local.translation.y = 1.5;
        let mut stack = LayerStack::from_base(Clip::new_empty("idle", 0.5, 30.0));
        bake_partial_ragdoll_to_layer(&skel, &mut stack, &[1], None, &limp(), &[], &PhysicsRangeConfig::default())
            .expect("ragdoll bake");
        let pose = stack.evaluate(&skel, 0.1);
        let turn = turned_deg(pose[1].rotation, Quat::IDENTITY);
        assert!(turn < 0.1, "arm turned {turn} deg");
        assert!(world_p(&skel, &pose, 3).y < 1.5 - 0.02, "the arm does not fall");
    }

    #[test]
    fn ragdoll_body_does_not_land_on_where_its_own_limbs_used_to_be() {
        let skel = make_chain_skeleton();
        // A capsule carried by the chain's end, 40 cm under the hips: in free fall they never meet.
        let col = BodyCollider {
            bone_index: 3,
            offset: Vec3::new(-0.5, -0.7, 0.0),
            end_offset: Vec3::new(-0.5, -0.7, 0.0),
            radius: 0.15,
            enabled: true,
        };
        let hips_y = |cols: &[BodyCollider]| {
            let mut stack = LayerStack::from_base(Clip::new_empty("idle", 1.0, 30.0));
            let range = PhysicsRangeConfig::default();
            bake_partial_ragdoll_to_layer(&skel, &mut stack, &[0], None, &limp(), cols, &range).expect("ragdoll bake");
            world_p(&skel, &stack.evaluate(&skel, 0.35), 0).y
        };
        let (free, with) = (hips_y(&[]), hips_y(&[col]));
        assert!(with < free + 0.05, "hips stopped in mid-air at {with} m, {free} m without the capsule");
    }

    #[test]
    fn self_collision_never_turns_the_whole_character() {
        let skel = crate::ik::tests::humanoid_skeleton();
        let (thigh, foot) = (16, 18);
        // The left foot passes over the root joint on the floor between the feet.
        let mut pose = skel.rest_pose();
        pose[thigh].rotation = Quat::from_rotation_z(-0.11);
        let foot_col = BodyCollider {
            bone_index: foot,
            offset: Vec3::ZERO,
            end_offset: Vec3::ZERO,
            radius: 0.05,
            enabled: true,
        };
        let fixed = resolve_self_collision_pose(&skel, &pose, &[], &[foot_col], &SelfCollisionConfig::default());
        for b in [0, 1] {
            let turn = turned_deg(fixed[b].rotation, pose[b].rotation);
            assert!(turn < 0.1, "{} turned {turn} deg", skel.bones[b].name);
        }

        // Knocking knees: the thigh swings out, the hips stay.
        let (pelvis, calf_l, calf_r) = (2, 17, 21);
        let knee_r = BodyCollider { bone_index: calf_r, radius: 0.08, offset: Vec3::ZERO, end_offset: Vec3::ZERO, enabled: true };
        pose[thigh].rotation = Quat::from_rotation_z(-0.35);
        let gap = |p: &[Transform]| (world_p(&skel, p, calf_l) - world_p(&skel, p, calf_r)).length();
        let fixed = resolve_self_collision_pose(&skel, &pose, &[], &[knee_r], &SelfCollisionConfig::default());
        assert!(gap(&fixed) > gap(&pose) + 0.02, "knee was not pushed: {} -> {}", gap(&pose), gap(&fixed));
        let turn = turned_deg(fixed[pelvis].rotation, pose[pelvis].rotation);
        assert!(turn < 0.1, "hips turned {turn} deg to move a knee");
    }

    #[test]
    fn ballistic_foot_lock_keeps_the_soles_flat() {
        let skel = crate::ik::tests::humanoid_skeleton();
        let (pelvis, foot) = (2, 18);
        let mut base = Clip::new_empty("jump", 1.2, 30.0);
        base.set_bone_key(pelvis, 0.0, skel.bones[pelvis].rest_local, 1e-4);
        let mut stack = LayerStack::from_base(base);
        let cfg = BallisticConfig { impact_depth_m: 0.2, ..BallisticConfig::default() };
        bake_ballistic_impact_to_layer(&skel, &mut stack, &cfg, 0.2, 0.7, 0.0, true).expect("ballistic bake");
        let pose = stack.evaluate(&skel, 0.7 + cfg.impact_duration / 3.0);
        let tilt = turned_deg(world_rot_of(skel.compute_world_matrices(&pose)[foot]), Quat::IDENTITY);
        assert!(tilt < 1.0, "the locked foot tips {tilt} deg with the shin");
    }
}
