//! A walk or a run that repeats, made from the pose a body stands in. Works for two legs, four, or any number:
//! every leg that carries the body gets a place in the beat, its foot is still on the ground while it carries
//! and swings forward when it does not, and the hips, spine, head, arms and tail answer the legs.

use std::f32::consts::PI;

use glam::{Mat4, Quat, Vec3};
use serde::Serialize;
use serde_json::Value;

use crate::clip::{Clip, Interpolation};
use crate::ik::{solve_limb_with_limits, BodyPartGroup};
use crate::limbs::{read_body, Limb};
use crate::pose_tools::character_forward;
use crate::skeleton::{Skeleton, Transform};

#[derive(Debug, Clone, Serialize)]
pub struct GaitReport {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub two_handed: Option<Value>,
    pub frames: usize,
    pub period: f64,
    pub speed: f32,
    /// How far a foot goes back under the body while it carries.
    pub step_m: f32,
    /// How far the hips were lowered so that no leg has to stretch past its length.
    pub hips_lowered_m: f32,
    pub legs: Vec<LegReport>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct LegReport {
    pub foot: String,
    /// Where in the beat this foot lands, 0 to 1.
    pub phase: f32,
    /// Longest reach from hip to foot over the cycle, as a share of the leg's length.
    pub stretch: f32,
}

struct Leg<'a> {
    limb: &'a Limb,
    phase: f32,
    /// +1 on the body's left.
    side: f32,
    front: bool,
    home: Vec3,
    length: f32,
    max_stretch: f32,
    /// Ankle seen from the ball of the foot and from the heel's floor point, in the standing pose.
    from_ball: Option<Vec3>,
    from_heel: Vec3,
}

fn smooth(x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

fn pos(m: &[Mat4], b: usize) -> Vec3 {
    m[b].w_axis.truncate()
}

fn rot(m: &[Mat4], b: usize) -> Quat {
    m[b].to_scale_rotation_translation().1.normalize()
}

fn num(plan: &Value, key: &str, default: f32) -> f32 {
    plan[key].as_f64().map_or(default, |v| v as f32)
}

/// A number for both sides, or one for the left and one for the right.
fn pair(plan: &Value, key: &str, default: f32) -> [f32; 2] {
    match plan[key].as_array() {
        Some(a) if a.len() == 2 => [a[0].as_f64().unwrap_or(default as f64) as f32, a[1].as_f64().unwrap_or(default as f64) as f32],
        _ => [num(plan, key, default); 2],
    }
}

/// The beat each leg lands on, by the name of the gait.
fn pattern_phase(pattern: &str, front: bool, left: bool) -> Option<f32> {
    Some(match (pattern, front, left) {
        ("walk", false, true) => 0.0,
        ("walk", true, true) => 0.25,
        ("walk", false, false) => 0.5,
        ("walk", true, false) => 0.75,
        ("trot", false, true) | ("trot", true, false) => 0.0,
        ("trot", _, _) => 0.5,
        ("pace", _, true) => 0.0,
        ("pace", _, false) => 0.5,
        ("canter", false, true) => 0.0,
        ("canter", false, false) | ("canter", true, true) => 0.3,
        ("canter", true, false) => 0.6,
        ("gallop", false, true) => 0.0,
        ("gallop", false, false) => 0.1,
        ("gallop", true, false) => 0.5,
        ("gallop", true, true) => 0.6,
        ("bound", false, _) => 0.0,
        ("bound", true, _) => 0.5,
        _ => return None,
    })
}

fn gait_limiter(skeleton: &Skeleton) -> crate::anatomy::Limiter {
    // A rig's toe heading can exceed the default side angles during stance.
    // Keep pitch and roll, and let the project override either side as usual.
    let mut lim = crate::anatomy::BodyLimits::default();
    lim.ankle.swing[1] = 180.;
    lim.ankle.swing[3] = 180.;
    crate::anatomy::Limiter::with_policy(skeleton, None, lim)
}

/// Makes a clip of one cycle that repeats without a seam. `base` is the pose the body stands in: its posture,
/// the way it holds its arms and its weapon are kept, and the gait is laid over them. The body stays in place
/// and the feet go back under it at `speed`, so a foot on the ground never slides.
pub fn make_gait(skeleton: &Skeleton, base: &[Transform], plan: &Value, fps: f32) -> Result<(Clip, GaitReport), String> {
    make_gait_with_weapon(skeleton, base, plan, fps, &[], None)
}

pub(crate) fn make_gait_with_weapon(skeleton: &Skeleton, base: &[Transform], plan: &Value, fps: f32,
    protected: &[usize], weapon: Option<crate::compose::Weapon>) -> Result<(Clip, GaitReport), String> {
    let body = read_body(skeleton);
    let chains = crate::ik::detect_humanoid_chains(skeleton);
    let hub = body.hub.ok_or("골반(몸의 중심 본)을 찾지 못했습니다.")?;
    let posture = plan.get("arm_posture").map(|p| serde_json::from_value::<crate::motion_style::ArmPosture>(p.clone()))
        .transpose().map_err(|_| "팔 자세는 preserve, relaxed, threat 중 하나입니다.")?.unwrap_or_default();
    let relaxed = posture == crate::motion_style::ArmPosture::Relaxed && !body.four_legged;
    let keep = |arm: &Limb| relaxed && (plan["two_handed"] == true || plan["two_handed"].is_object()
        || protected.iter().any(|&b| b < skeleton.bones.len() &&
            (arm.carrier == Some(b) || crate::anatomy::under(skeleton, b, arm.joints[0]))));
    let mut prepared = base.to_vec();
    if relaxed {
        let fw = character_forward(skeleton, base);
        let across = Vec3::Y.cross(fw).normalize_or_zero();
        let world = skeleton.compute_world_matrices(base);
        // A broad stance or long claws need more clearance than a narrow human stride.
        let half_width = body.feet().map(|l| (pos(&world,l.joints[0])-pos(&world,hub)).length()).fold(0., f32::max);
        for arm in body.limbs.iter().filter(|a| !a.stands && !keep(a) &&
            matches!(a.part, BodyPartGroup::LeftArm | BodyPartGroup::RightArm)) {
            let shoulder = pos(&world,arm.joints[0]);
            let length = arm.joints.windows(2).take(2).map(|p| pos(&world,p[0]).distance(pos(&world,p[1]))).sum::<f32>();
            let side = (shoulder - pos(&world,hub)).dot(across);
            let outward = across * side.signum();
            let hand = arm.end();
            let finger = skeleton.bones.iter().enumerate()
                .filter(|(b, joint)| joint.name.to_ascii_lowercase().contains("middle") && crate::anatomy::under(skeleton, *b, hand))
                .map(|(b, _)| (b, pos(&world,b).distance(pos(&world,hand))))
                .max_by(|a,b| a.1.total_cmp(&b.1));
            let extra = finger.map_or(0., |(_,size)| (size - length * 0.25).max(0.));
            let flare = ((2. * half_width + extra - side.abs()) / length.max(1e-4) + 0.30).clamp(0.12, 0.52);
            // Aim the upper arm first, then use its new frame for the elbow.
            for (i, pair) in arm.joints.windows(2).take(2).enumerate() {
                let w = skeleton.compute_world_matrices(&prepared);
                let direction = if i == 0 { -Vec3::Y + outward * (flare + 0.10) - fw * 0.10 }
                    else { -Vec3::Y + outward * (flare - 0.08) + fw * 0.25 };
                let bone = pair[0];
                let Some(current) = (pos(&w, pair[1])-pos(&w,bone)).try_normalize() else {continue};
                let delta = Quat::from_rotation_arc(current, direction.normalize());
                let parent = skeleton.bones[bone].parent.map_or(Quat::IDENTITY, |b|rot(&w,b));
                prepared[bone].rotation = (parent.inverse()*delta*rot(&w,bone)).normalize();
            }
            // Keep long fingers from curling back through the outer thigh as the arm descends.
            if let Some((tip,_)) = finger {
                let w = skeleton.compute_world_matrices(&prepared);
                let wrist = pos(&w,hand);
                let Some(axis) = (pos(&w,tip)-wrist).try_normalize() else { continue };
                let Some(along) = (wrist-pos(&w,arm.joints[1])).try_normalize() else { continue };
                let delta = Quat::from_rotation_arc(axis,along);
                let turn = Quat::IDENTITY.slerp(delta, (40f32.to_radians()/axis.angle_between(along).max(1e-4)).min(1.));
                crate::pose_tools::set_world_rotation(skeleton, &mut prepared, hand, turn*rot(&w,hand));
                // Do not compensate for curled fingers by sharply bending a free wrist.
                let neutral = skeleton.bones[hand].rest_local.rotation;
                let aim = prepared[hand].rotation;
                let angle = neutral.angle_between(aim);
                if angle > 12f32.to_radians() {
                    prepared[hand].rotation = neutral.slerp(aim, 12f32.to_radians() / angle).normalize();
                }
            }
        }
    }
    let base = prepared.as_slice();
    let base_world = skeleton.compute_world_matrices(base);
    let forward = character_forward(skeleton, base);
    let left = Vec3::Y.cross(forward).normalize();

    let speed = num(plan, "speed", 1.0).max(0.0);
    let fps = fps.max(1.0);
    let frames = ((plan["period"].as_f64().unwrap_or(1.0) * fps as f64).round() as usize).max(4);
    let period = frames as f64 / fps as f64;
    let duty = num(plan, "duty", 0.62).clamp(0.15, 0.9);
    let heading = num(plan, "direction_deg", 0.0).to_radians();
    // 0 walks forward, 90 to the body's right.
    let travel = forward * heading.cos() - left * heading.sin();
    let step = speed * period as f32 * duty;
    let mut warnings = Vec::new();

    let standing: Vec<&Limb> = body.feet().collect();
    if standing.len() < 2 {
        return Err("몸을 받치는 다리를 둘 이상 찾지 못했습니다. 다리 본 이름(leg, thigh, foot 등)을 확인하세요.".to_string());
    }
    let hub_pos = pos(&base_world, hub);
    let pattern = plan["pattern"].as_str().unwrap_or("walk");
    let floor = standing.iter().map(|l| pos(&base_world, l.end()).y).fold(f32::INFINITY, f32::min);
    let mut legs: Vec<Leg> = Vec::new();
    for (k, limb) in standing.iter().enumerate() {
        let end = limb.end();
        let home = pos(&base_world, end);
        let is_left = matches!(limb.part, BodyPartGroup::LeftArm | BodyPartGroup::LeftLeg);
        let front = matches!(limb.part, BodyPartGroup::LeftArm | BodyPartGroup::RightArm);
        let name = &skeleton.bones[end].name;
        let phase = match plan["phases"][name].as_f64() {
            Some(p) => p as f32,
            None if standing.len() == 2 => {
                if is_left {
                    0.0
                } else {
                    0.5
                }
            }
            None if body.four_legged && standing.len() == 4 => pattern_phase(pattern, front, is_left)
                .ok_or_else(|| format!("pattern은 walk, trot, pace, canter, gallop, bound 중 하나입니다: {pattern}"))?,
            // Many legs: neighbours on one side take turns, and so do the two sides.
            None => ((k / 2 + usize::from(is_left)) % 2) as f32 * 0.5,
        };
        let length: f32 = limb.joints.windows(2).map(|w| pos(&base_world, w[1]).distance(pos(&base_world, w[0]))).sum();
        let cap = if !body.four_legged && limb.joints.len() == 3 {
            let knee = pos(&base_world, limb.joints[1]);
            crate::ik::knee_reach(pos(&base_world, limb.joints[0]).distance(knee), home.distance(knee)) / length.max(1e-5)
        } else { 0.999 };
        let stood = home.distance(pos(&base_world, limb.joints[0])) / length.max(1e-4);
        let from_ball = limb.tip.map(|t| home - pos(&base_world, t)).filter(|v| v.length() > 0.02 && !body.four_legged);
        legs.push(Leg {
            limb,
            phase: phase.rem_euclid(1.0),
            side: if is_left { 1.0 } else { -1.0 },
            front,
            home,
            length,
            // A leg reaches further in a stride than it does standing, and never quite straight.
            max_stretch: plan["max_stretch"].as_f64().map_or((stood + 0.6 * (0.985 - stood)).min(0.985), |v| v as f32).clamp(0.3, 0.999).min(cap),
            from_ball,
            from_heel: Vec3::new(0.0, home.y - floor, 0.0) + forward * 0.04,
        });
    }
    // Twins stand level with each other, so the two sides of the gait match.
    for i in 0..legs.len() {
        let twin = body.mirror[legs[i].limb.end()].and_then(|m| legs.iter().position(|l| l.limb.end() == m));
        if let Some(j) = twin.filter(|&j| j > i) {
            let along = (legs[i].home.dot(forward) + legs[j].home.dot(forward)) * 0.5;
            let wide = (legs[i].home.dot(left).abs() + legs[j].home.dot(left).abs()) * 0.5;
            let height = (legs[i].home.y + legs[j].home.y) * 0.5;
            for k in [i, j] {
                legs[k].home = forward * along + left * wide * legs[k].side + Vec3::Y * height;
            }
        }
    }
    // A foot swings about the point under its hip. An animal stands with its hind feet behind that point,
    // and a stride centred there would have the leg reach too far back.
    let center = num(plan, "center", 0.6);
    for l in &mut legs {
        let hip = pos(&base_world, l.limb.joints[0]);
        l.home += travel * (hip - l.home).dot(travel) * center;
    }
    // Walking sideways with long steps, the foot that follows passes in front of the other.
    let cross = num(plan, "cross_m", 0.0);
    let sideways = travel.dot(left);
    for l in &mut legs {
        if cross != 0.0 && l.side * sideways < -0.5 {
            l.home += forward * cross;
        }
    }

    // Going sideways without crossing, the feet of a pair must never pass through each other: stand wider
    // until the closing foot stops short of the other.
    if cross == 0.0 && sideways.abs() > 0.3 && step > 1e-4 {
        let along = |u: f32| -> f32 {
            if u < duty {
                step * (0.5 - u / duty)
            } else {
                let s = (u - duty) / (1.0 - duty);
                let m = -step * (1.0 - duty) / duty;
                let (s2, s3) = (s * s, s * s * s);
                (2.0 * s3 - 3.0 * s2 + 1.0) * (-0.5 * step) + (s3 - 2.0 * s2 + s) * m + (-2.0 * s3 + 3.0 * s2) * (0.5 * step) + (s3 - s2) * m
            }
        };
        for i in 0..legs.len() {
            let twin = body.mirror[legs[i].limb.end()].and_then(|m| legs.iter().position(|l| l.limb.end() == m));
            let Some(j) = twin.filter(|&j| j > i) else { continue };
            let stood = (legs[i].home - legs[j].home).dot(left) * legs[i].side;
            let closest = (0..120)
                .map(|k| {
                    let tau = k as f32 / 120.0;
                    let at = |l: &Leg| (l.home + travel * along((tau - l.phase).rem_euclid(1.0))).dot(left);
                    (at(&legs[i]) - at(&legs[j])) * legs[i].side
                })
                .fold(f32::INFINITY, f32::min);
            let apart = (0.75 * stood).max(0.1 * legs[i].length);
            if closest < apart {
                let wider = 0.5 * (apart - closest);
                for k in [i, j] {
                    let side = legs[k].side;
                    legs[k].home += left * side * wider;
                }
                if wider > 0.12 * legs[i].length {
                    warnings.push(format!("옆걸음이 넓어 두 발을 {:.2}m씩 벌려 세웠습니다. 다리를 벌린 게걸음으로 보이면 period를 줄여 걸음을 잘게 하세요(교차 걸음은 cross_m).", wider));
                }
            }
        }
    }

    let leg_len = legs.iter().filter(|l| !l.front).map(|l| l.length).fold(0.0, f32::max).max(0.05);
    let lift = num(plan, "step_height", 0.1 * leg_len);
    let bob = num(plan, "bob", 0.025 * leg_len);
    let sway = num(plan, "sway", if body.four_legged { 0.012 } else { 0.022 } * leg_len);
    let hip_yaw = num(plan, "hip_yaw_deg", 5.0).to_radians();
    let hip_roll = num(plan, "hip_roll_deg", 2.5).to_radians();
    let chest_yaw = num(plan, "chest_yaw_deg", 5.0).to_radians();
    let lean = num(plan, "lean_deg", 0.0).to_radians();
    let arm_swing = pair(plan, "arm_swing_deg", 18.0).map(f32::to_radians);
    let elbow_swing = pair(plan, "elbow_swing_deg", 10.0).map(f32::to_radians);
    let head_bob = num(plan, "head_bob_deg", if body.four_legged { 3.0 } else { 0.0 }).to_radians();
    let head_steady = num(plan, "head_steady", 0.8).clamp(0.0, 1.0);
    let tail_swing = num(plan, "tail_swing_deg", 8.0).to_radians();
    let roll_scale = heading.cos().max(0.0);
    let foot_roll = pair(plan, "foot_roll_deg", 0.0);
    let (heel_strike, toe_off) = match plan["foot_roll_deg"].as_array() {
        Some(_) => (foot_roll[0].to_radians() * roll_scale, foot_roll[1].to_radians() * roll_scale),
        None => (15f32.to_radians() * roll_scale, 35f32.to_radians() * roll_scale),
    };
    let paw_flick = num(plan, "paw_flick_deg", 25.0).to_radians();
    let running = duty < 0.5;

    // How a leg stands in the beat at `tau` (0 to 1 over the cycle).
    let beat = |l: &Leg, tau: f32| (tau - l.phase).rem_euclid(1.0);
    // The foot's place along the way it travels, and how high it is lifted.
    let foot_along = |u: f32| -> (f32, f32) {
        if u < duty {
            (step * (0.5 - u / duty), 0.0)
        } else {
            let s = (u - duty) / (1.0 - duty);
            // Leaves and lands at the speed the ground has, so the foot does not jerk at either end.
            let m = -step * (1.0 - duty) / duty;
            let (s2, s3) = (s * s, s * s * s);
            let p = (2.0 * s3 - 3.0 * s2 + 1.0) * (-0.5 * step) + (s3 - 2.0 * s2 + s) * m + (-2.0 * s3 + 3.0 * s2) * (0.5 * step) + (s3 - s2) * m;
            (p, lift * (PI * s.powf(0.85)).sin().powi(2))
        }
    };
    // 1 in the middle of the time a leg carries, 0 while it swings.
    let carry = |u: f32| if u < duty { (PI * u / duty).sin().powi(2) } else { 0.0 };
    let carry_mean = duty * 0.5;
    struct Girdle {
        sway: f32,
        bob: f32,
        /// +1 when the left foot of the pair is ahead.
        lead: f32,
        yaw: f32,
        roll: f32,
    }
    let girdle = |front: bool, tau: f32| -> Option<Girdle> {
        let of: Vec<&Leg> = legs.iter().filter(|l| l.front == front).collect();
        if of.is_empty() {
            return None;
        }
        let n = of.len() as f32;
        let mean = |f: &dyn Fn(&Leg, f32) -> f32| of.iter().map(|l| f(l, beat(l, tau))).sum::<f32>() / n;
        let ahead = |u: f32| if step > 1e-4 { 2.0 * foot_along(u).0 / step } else { 0.0 } * travel.dot(forward);
        let lead = mean(&|l, u| l.side * ahead(u));
        Some(Girdle {
            lead,
            sway: sway * 2.0 * mean(&|l, u| l.side * carry(u)),
            bob: bob * if running { -1.0 } else { 1.0 } * 2.0 * (mean(&|_, u| carry(u)) - carry_mean),
            // The hip of the foot that is ahead goes ahead with it.
            yaw: -hip_yaw * lead,
            // The side that swings hangs a little lower.
            roll: hip_roll * 2.0 * mean(&|l, u| l.side * (carry(u) - carry_mean)),
        })
    };
    // +1 when the left hind foot is ahead: what the arms and the tail answer.
    let stride_sign = |tau: f32| girdle(false, tau).map_or(0.0, |g| g.lead);

    let rear_pivot = {
        let hips: Vec<Vec3> = legs.iter().filter(|l| !l.front).map(|l| pos(&base_world, l.limb.joints[0])).collect();
        if hips.is_empty() {
            hub_pos
        } else {
            hips.iter().sum::<Vec3>() / hips.len() as f32
        }
    };
    let front_pivot = {
        let tops: Vec<Vec3> = legs.iter().filter(|l| l.front).map(|l| pos(&base_world, l.limb.joints[0])).collect();
        (!tops.is_empty()).then(|| tops.iter().sum::<Vec3>() / tops.len() as f32)
    };
    let body_len = front_pivot.map_or(1.0, |f| (f - rear_pivot).dot(forward).abs().max(0.05));

    // The bones between the hips and whatever carries the arms or the front legs, and the neck above them.
    let is_under = |b: usize, top: usize| std::iter::successors(Some(b), |&x| skeleton.bones[x].parent).any(|x| x == top);
    let torso: Vec<usize> = (0..skeleton.bones.len())
        .filter(|&b| b != hub && is_under(b, hub) && body.parts[b] == BodyPartGroup::Torso && !body.hangs[b])
        .filter(|&b| body.limbs.iter().any(|l| !matches!(l.part, BodyPartGroup::LeftLeg | BodyPartGroup::RightLeg) && is_under(l.joints[0], b)))
        .collect();
    let head = body.head(skeleton);
    let neck: Vec<usize> = head
        .map(|h| {
            std::iter::successors(Some(h), |&x| skeleton.bones[x].parent)
                .take_while(|&x| body.parts[x] == BodyPartGroup::Head)
                .collect()
        })
        .unwrap_or_default();
    let tail: Vec<usize> = (0..skeleton.bones.len()).filter(|&b| body.parts[b] == BodyPartGroup::Tail && !body.hangs[b]).collect();
    let arms: Vec<&Limb> = body.limbs.iter().filter(|l| !l.stands).collect();

    // A turn given in the body's own directions (lean forward, turn left, tilt right), laid on a bone as it
    // stands in the base pose. Whatever its parents do on top carries it along.
    let basis = Quat::from_mat3(&glam::Mat3::from_cols(left, Vec3::Y, forward));
    let body_turn = |lean: f32, turn_left: f32, tilt_right: f32| basis * Quat::from_euler(glam::EulerRot::YXZ, turn_left, lean, tilt_right) * basis.inverse();
    let turned = |pose: &mut [Transform], b: usize, by: Quat| {
        let parent = skeleton.bones[b].parent.map_or(Quat::IDENTITY, |p| rot(&base_world, p));
        pose[b].rotation = (parent.inverse() * by * parent * base[b].rotation).normalize();
    };

    // Everything but the legs, with the hips and the shoulders `lowered` by that much.
    let upper = |tau: f32, lowered: [f32; 2]| -> Vec<Transform> {
        let mut pose = base.to_vec();
        let rear = girdle(false, tau).unwrap_or(Girdle { sway: 0.0, bob: 0.0, lead: 0.0, yaw: 0.0, roll: 0.0 });
        let fore = girdle(true, tau);
        // A body on four legs is a beam between two pairs: when they differ it tips and swings.
        let (line_yaw, line_pitch) = fore
            .as_ref()
            .map_or((0.0, 0.0), |f| (((f.sway - rear.sway) / body_len).atan(), ((f.bob - lowered[1] - rear.bob + lowered[0]) / body_len).atan()));
        let turn = body_turn(lean - line_pitch, rear.yaw + line_yaw, rear.roll);
        let moved = Mat4::from_translation(left * rear.sway + Vec3::Y * (rear.bob - lowered[0]))
            * Mat4::from_translation(rear_pivot)
            * Mat4::from_quat(turn)
            * Mat4::from_translation(-rear_pivot)
            * base_world[hub];
        let parent = skeleton.bones[hub].parent.map_or(Mat4::IDENTITY, |p| base_world[p]);
        let local = Transform::from_mat4_or_identity(parent.inverse() * moved);
        pose[hub].translation = local.translation;
        pose[hub].rotation = local.rotation;

        // The chest answers the hips: against them on two legs, with its own legs on four.
        let (want_yaw, want_roll) = match &fore {
            Some(f) => (f.yaw - rear.yaw, f.roll - rear.roll),
            // The left hip leads with the left foot (negative yaw), the
            // right shoulder with the right arm. Remove the inherited turn.
            None => (chest_yaw * rear.lead - rear.yaw, -1.3 * rear.roll),
        };
        let share = 1.0 / torso.len().max(1) as f32;
        for &b in &torso {
            turned(&mut pose, b, body_turn(0.0, want_yaw * share, want_roll * share));
        }
        // The head keeps looking where the body goes, and on four legs it nods with the front feet.
        let nod = fore.as_ref().map_or(0.0, |f| head_bob * -f.bob / bob.abs().max(1e-4));
        let share = 1.0 / neck.len().max(1) as f32;
        for &b in &neck {
            turned(&mut pose, b, body_turn(nod * share, -(rear.yaw + line_yaw + want_yaw) * head_steady * share, -(rear.roll + want_roll) * head_steady * share));
        }
        // The tail and the arms come a beat late.
        let late = stride_sign(tau - 0.12);
        let share = 1.0 / tail.len().max(1) as f32;
        for &b in &tail {
            turned(&mut pose, b, body_turn(0.0, tail_swing * late * share, 0.0));
        }
        for arm in &arms {
            if keep(arm) { continue; }
            let k = usize::from(!matches!(arm.part, BodyPartGroup::LeftArm));
            let side = if k == 0 { 1.0 } else { -1.0 };
            // The arm goes forward with the opposite leg.
            let ahead = -side * stride_sign(tau - 0.04);
            let chain = if k == 0 { &chains.left_arm } else { &chains.right_arm };
            if let Some(c) = chain.as_ref().and_then(|a| a.clavicle) {
                turned(&mut pose, c, body_turn(0.0, -side * arm_swing[k] * ahead * 0.15, 0.0));
            }
            turned(&mut pose, arm.joints[0], body_turn(-arm_swing[k] * ahead, 0.0, 0.0));
            if let Some(&elbow) = arm.joints.get(1) {
                turned(&mut pose, elbow, body_turn(-elbow_swing[k] * (0.5 + 0.5 * ahead).clamp(0.0,1.0).powf(1.4), 0.0, 0.0));
            }
        }
        pose
    };

    // Where the ankle goes, and how the foot is pitched (heel up is positive).
    let ankle = |l: &Leg, tau: f32| -> (Vec3, f32) {
        let u = beat(l, tau);
        let (along, up) = foot_along(u);
        let mut at = l.home + travel * along + Vec3::Y * up;
        let about = |from: Vec3, pitch: f32| Quat::from_axis_angle(left, pitch) * from - from;
        let Some(from_ball) = l.from_ball else {
            // A paw trails its toes while it swings.
            let s = ((u - duty) / (1.0 - duty)).clamp(0.0, 1.0);
            return (at, if u < duty { 0.0 } else { paw_flick * (PI * s).sin() * (1.0 - s) * 2.0 });
        };
        let q = u / duty;
        let (off_toe, off_heel) = (about(from_ball, toe_off), about(l.from_heel, -heel_strike));
        let pitch = if q < 0.12 {
            let w = 1.0 - smooth(q / 0.12);
            at += about(l.from_heel, -heel_strike * w);
            -heel_strike * w
        } else if q < 0.55 {
            0.0
        } else if q < 1.0 {
            let w = smooth((q - 0.55) / 0.45);
            at += about(from_ball, toe_off * w);
            toe_off * w
        } else {
            let s = smooth((u - duty) / (1.0 - duty));
            at += off_toe.lerp(off_heel, s);
            toe_off + (-heel_strike - toe_off) * s
        };
        (at, pitch)
    };

    // Each pair goes as low as it takes for its legs to reach their feet through the whole cycle.
    let over = |lowered: [f32; 2], front: bool| -> f32 {
        let mut worst = f32::NEG_INFINITY;
        for k in 0..frames {
            let tau = k as f32 / frames as f32;
            let world = skeleton.compute_world_matrices(&upper(tau, lowered));
            for l in legs.iter().filter(|l| l.front == front) {
                worst = worst.max(pos(&world, l.limb.joints[0]).distance(ankle(l, tau).0) / l.length - l.max_stretch);
            }
        }
        worst
    };
    let mut lowered = [0.0_f32; 2];
    for (g, front) in [(0, false), (1, true)] {
        let with = |x: f32| {
            let mut l = lowered;
            l[g] = x;
            // With two legs there is one height, and with four the front follows the back until it has its own.
            if g == 0 {
                l[1] = x;
            }
            l
        };
        if over(with(lowered[g]), front) > 0.0 {
            let (mut lo, mut hi) = (lowered[g], lowered[g] + 0.6 * leg_len);
            for _ in 0..14 {
                let mid = 0.5 * (lo + hi);
                if over(with(mid), front) > 0.0 {
                    lo = mid;
                } else {
                    hi = mid;
                }
            }
            if over(with(hi), front) > 0.0 {
                warnings.push(format!("걸음이 다리 길이에 비해 너무 깁니다(한 걸음 {:.2}m, 다리 {:.2}m). speed를 낮추거나 period를 줄이세요.", step, leg_len));
            } else if hi > 0.12 * leg_len {
                warnings.push(format!(
                    "발이 닿게 하려고 {}을 {:.2}m 낮췄습니다. 다리가 많이 굽어 보이면 period를 줄여 걸음을 짧게 하거나 max_stretch를 올리세요.",
                    if front { "어깨 쪽" } else { "골반" },
                    hi
                ));
            }
            lowered = with(hi);
        } else if g == 0 {
            lowered = with(lowered[0]);
        }
    }

    let name = plan["name"].as_str().unwrap_or("Gait");
    let mut clip = Clip::new_empty(name, period, fps);
    clip.interpolation = Interpolation::Smooth;
    clip.looping = true;
    for (b, tf) in base.iter().enumerate() {
        clip.set_bone_key(b, 0.0, *tf, 1e-4);
    }
    let limiter = gait_limiter(skeleton);
    let mut stretch = vec![0.0_f32; legs.len()];
    let mut poses = Vec::with_capacity(frames + 1);
    for k in 0..=frames {
        // The last frame is the first again, to the bit.
        let tau = (k % frames) as f32 / frames as f32;
        let mut pose = upper(tau, lowered);
        for (i, l) in legs.iter().enumerate() {
            let (at, pitch) = ankle(l, tau);
            let now = skeleton.compute_world_matrices(&pose);
            stretch[i] = stretch[i].max(pos(&now, l.limb.joints[0]).distance(at) / l.length);
            let target = if !body.four_legged && l.limb.joints.len() == 3 {
                let origin = pos(&now, l.limb.joints[0]);
                origin + (at-origin).clamp_length_max(l.max_stretch*l.length)
            } else { at };
            pose = solve_limb_with_limits(skeleton, &pose, &l.limb.joints, target, None, Some(&base_world), Some(&limiter));
            // The foot keeps the way it points on the ground, whatever the hips do above it.
            let end = l.limb.end();
            let world = skeleton.compute_world_matrices(&pose);
            let parent = skeleton.bones[end].parent.map_or(Quat::IDENTITY, |p| rot(&world, p));
            pose[end].rotation = (parent.inverse() * Quat::from_axis_angle(left, pitch) * rot(&base_world, end)).normalize();
            // IK has already checked thigh and knee. Only the foot changed since then.
            limiter.clamp(skeleton, base, &mut pose, &[end]);
            if let (Some(tip), true) = (l.limb.tip, l.from_ball.is_some() && pitch > 0.0) {
                // Heel up, toes flat.
                let world = skeleton.compute_world_matrices(&pose);
                pose[tip].rotation = (rot(&world, end).inverse() * rot(&base_world, tip)).normalize();
            }
        }
        poses.push(pose);
    }
    // A bone the gait moves gets a key on every frame; the rest hold the pose they stand in.
    let differs = |a: &Transform, b: &Transform| a.translation.distance(b.translation) > 1e-6 || a.rotation.dot(b.rotation).abs() < 1.0 - 1e-7;
    for b in 0..base.len() {
        if poses.iter().any(|p| differs(&p[b], &base[b])) {
            for (k, p) in poses.iter().enumerate() {
                clip.set_bone_key(b, k as f64 / fps as f64, p[b], 1e-4);
            }
        }
    }
    let report = GaitReport {
        two_handed: crate::upper_body::plan_grip(skeleton, &mut clip, weapon, &plan["two_handed"])?,
        frames,
        period,
        speed,
        step_m: step,
        hips_lowered_m: lowered[0],
        legs: legs
            .iter()
            .zip(&stretch)
            .map(|(l, &s)| LegReport { foot: skeleton.bones[l.limb.end()].name.clone(), phase: l.phase, stretch: s })
            .collect(),
        warnings,
    };
    Ok((clip, report))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clip::sample_pose;
    use crate::skeleton::Bone;
    use serde_json::json;

    fn man() -> Skeleton {
        let mut bones = Vec::new();
        let mut add = |name: &str, parent: Option<usize>, at: [f32; 3]| {
            bones.push(Bone {
                name: name.to_string(),
                parent,
                rest_local: Transform::new(Vec3::from(at), Quat::IDENTITY, Vec3::ONE),
                inverse_bind: Mat4::IDENTITY,
            });
            bones.len() - 1
        };
        let root = add("root", None, [0.0, 0.0, 0.0]);
        let pelvis = add("pelvis", Some(root), [0.0, 0.95, 0.0]);
        for (s, x) in [("l", 0.1), ("r", -0.1)] {
            let thigh = add(&format!("thigh_{s}"), Some(pelvis), [x, -0.05, 0.0]);
            let calf = add(&format!("calf_{s}"), Some(thigh), [0.0, -0.42, 0.02]);
            let foot = add(&format!("foot_{s}"), Some(calf), [0.0, -0.40, -0.02]);
            add(&format!("ball_{s}"), Some(foot), [0.0, -0.07, 0.14]);
        }
        let spine = add("spine_01", Some(pelvis), [0.0, 0.15, 0.0]);
        let chest = add("spine_02", Some(spine), [0.0, 0.2, 0.0]);
        let neck = add("neck_01", Some(chest), [0.0, 0.2, 0.0]);
        add("head", Some(neck), [0.0, 0.1, 0.0]);
        for (s, x) in [("l", 0.18), ("r", -0.18)] {
            let upper = add(&format!("upperarm_{s}"), Some(chest), [x, 0.15, 0.0]);
            let lower = add(&format!("lowerarm_{s}"), Some(upper), [0.0, -0.28, 0.0]);
            add(&format!("hand_{s}"), Some(lower), [0.0, -0.26, 0.02]);
        }
        Skeleton { fbx_frames: false, bones }
    }

    #[test]
    fn a_bipeds_chest_opposes_the_hips_on_both_strides() {
        let skel = man();
        for heading in [0, 180] {
            let (clip, _) = make_gait(&skel, &skel.rest_pose(), &json!({
                "direction_deg": heading, "chest_yaw_deg": 8.0, "hip_yaw_deg": 4.0
            }), 60.).unwrap();
            for t in [0.0, 0.5] {
                let world = skel.compute_world_matrices(&sample_pose(&skel, &clip, t));
                let yaw = |name| {
                    let f = world[skel.find_bone_by_name(name).unwrap()].transform_vector3(Vec3::Z);
                    f.x.atan2(f.z).to_degrees()
                };
                let (hips, chest) = (yaw("pelvis"), yaw("spine_02"));
                assert!(hips * chest < -1.0, "{heading}, {t}: {hips} {chest}");
                assert!((chest + 2.0 * hips).abs() < 0.15);
            }
        }
    }

    #[test]
    fn a_turned_foot_rolls_smoothly_and_keeps_the_ball_planted() {
        let skel = man();
        let foot = skel.find_bone_by_name("foot_r").unwrap();
        let ball = skel.find_bone_by_name("ball_r").unwrap();
        let mut base = skel.rest_pose();
        // Start with the right foot already turned out. Clipping its heading
        // causes a rotation spike on one stance and lifts the ball on the other.
        let thigh = skel.find_bone_by_name("thigh_r").unwrap();
        base[foot].rotation = Quat::from_rotation_y(-45_f32.to_radians());
        for leg in [-20_f32, -40.] {
            base[thigh].rotation = Quat::from_rotation_y(leg.to_radians());
            let (clip, _) = make_gait(&skel, &base, &json!({"speed":1.2, "period":1.0}), 60.).unwrap();
            let mut turns = Vec::new();
            let (mut low, mut high) = (f32::INFINITY, f32::NEG_INFINITY);
            for frame in 0..=60 {
                let pose = sample_pose(&skel, &clip, frame as f64 / 60.);
                let world = skel.compute_world_matrices(&pose);
                turns.push(rot(&world, foot));
                // Right heel lands at 30. The ball carries weight until lift-off at 7.
                if frame >= 34 || frame <= 7 {
                    let y = pos(&world, ball).y;
                    low = low.min(y);
                    high = high.max(y);
                }
            }
            let steps: Vec<_> = turns.windows(2).map(|q| q[0].angle_between(q[1]).to_degrees()).collect();
            let jump = steps.windows(2).map(|s| (s[0] - s[1]).abs()).fold(0., f32::max);
            assert!(jump <= 3., "rotation step changed by {jump} degrees");
            assert!(high - low <= 0.005, "ball height varied by {} m", high - low);
        }
    }

    #[test]
    fn gait_only_relaxes_default_ankle_side_angles() {
        use crate::ik::{anatomical_limit_overrides, set_anatomical_limit_overrides, AnatomicalJointLimit};

        let skel = man();
        let foot = skel.find_bone_by_name("foot_r").unwrap();
        let ball = skel.find_bone_by_name("ball_r").unwrap();
        let rest = skel.rest_pose();
        let shin = rest[foot].translation.normalize();
        let toes = rest[ball].translation.normalize();
        let angle = |limiter: &crate::anatomy::Limiter, axis, degrees: f32| {
            let mut pose = rest.clone();
            pose[foot].rotation = Quat::from_axis_angle(axis, degrees.to_radians());
            limiter.clamp(&skel, &rest, &mut pose, &[foot]);
            pose[foot].rotation.angle_between(rest[foot].rotation).to_degrees()
        };
        let gait = gait_limiter(&skel);
        let manual = crate::anatomy::Limiter::new(&skel);
        for sign in [-1., 1.] {
            assert!((angle(&gait, shin, 60. * sign) - 60.).abs() < 0.01);
            assert!((angle(&manual, shin, 60. * sign) - 40.).abs() < 0.01);
            for axis in [Vec3::X, toes] {
                let expected = angle(&manual, axis, 61. * sign);
                assert!(expected < 61.);
                assert!((angle(&gait, axis, 61. * sign) - expected).abs() < 0.01, "{axis:?} {sign} {expected}");
            }
        }

        let previous = anatomical_limit_overrides();
        let mut limits = previous.clone();
        // Only the two side angles are explicit. The other four inherit defaults.
        limits.insert("foot_r".into(), AnatomicalJointLimit::from_values([0., 10., 0., 20., 0., 0.], 0b110101));
        set_anatomical_limit_overrides(limits);
        let custom = gait_limiter(&skel);
        set_anatomical_limit_overrides(previous);
        let sides = [angle(&custom, shin, 60.), angle(&custom, shin, -60.)];
        assert!((sides[0] - 10.).abs() < 0.01 && (sides[1] - 20.).abs() < 0.01, "{sides:?}");
    }

    #[test]
    fn a_walk_closes_and_its_planted_foot_keeps_the_ground_speed() {
        let skel = man();
        let base = skel.rest_pose();
        let (clip, report) = make_gait(&skel, &base, &json!({ "speed": 1.2, "period": 1.0, "foot_roll_deg": [0, 0] }), 30.0).unwrap();
        assert_eq!(report.frames, 30);
        assert!(report.warnings.is_empty(), "{:?}", report.warnings);
        assert!(report.legs.iter().all(|l| l.stretch < 0.99), "{:?}", report.legs);
        let foot = skel.find_bone_by_name("foot_l").unwrap();
        let at = |k: usize| skel.compute_world_matrices(&sample_pose(&skel, &clip, k as f64 / 30.0))[foot].w_axis.truncate();
        // The cycle ends where it began.
        assert!(at(0).distance(at(30)) < 1e-4);
        // The left foot lands at 0 and carries for 0.62 of the cycle: it goes back at 1.2 m/s and stays down.
        for k in 1..17 {
            let (a, b) = (at(k), at(k + 1));
            assert!(((a.z - b.z) * 30.0 - 1.2).abs() < 0.02, "frame {k}: {}", (a.z - b.z) * 30.0);
            assert!((b.y - at(1).y).abs() < 2e-3, "frame {k}: {}", b.y);
        }
        // And it is lifted while it swings.
        assert!(at(24).y > at(1).y + 0.03);
    }

    #[test]
    fn sideways_the_feet_travel_across_and_a_missing_leg_is_told() {
        let skel = man();
        let base = skel.rest_pose();
        let (clip, _) = make_gait(&skel, &base, &json!({ "speed": 0.8, "period": 0.8, "direction_deg": 90 }), 30.0).unwrap();
        let foot = skel.find_bone_by_name("foot_l").unwrap();
        let at = |k: usize| skel.compute_world_matrices(&sample_pose(&skel, &clip, k as f64 / 30.0))[foot].w_axis.truncate();
        // Going to the body's right (-X), a planted foot goes left under the body.
        assert!(at(6).x > at(2).x + 0.05 && (at(6).z - at(2).z).abs() < 0.01);
        let legless = Skeleton { fbx_frames: false, bones: skel.bones.iter().take(2).cloned().collect() };
        assert!(make_gait(&legless, &legless.rest_pose(), &json!({}), 30.0).is_err());
    }
}
