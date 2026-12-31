//! Character-space upper-body authoring. Bind once per clip, solve on snapshots,
//! and only then write keys. All distances in the public API are metres.
use crate::{
    anatomy::Limiter,
    compose::Weapon,
    ik::{detect_humanoid_chains, solve_two_bone_ik, LimbChain},
    layer::LayerStack,
    pose_tools::{character_forward, set_world_rotation},
    skeleton::{Skeleton, Transform},
    twist::{self, signed_twist, TwistBinding},
};
use glam::{Mat4, Quat, Vec3};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

// Use local rotations so turning the entire character cannot mask a rigid shoulder.
pub(crate) fn isolated_arm(samples: &[(f32, Quat, Quat, Quat)]) -> Option<Value> {
    for (i, &(start, _, _, _)) in samples.iter().enumerate() {
        let k = samples.partition_point(|x| x.0 < start + 0.2 - 1e-5);
        if k >= samples.len() {
            break;
        }
        let w = &samples[i..=k];
        if w.len() < 3 {
            continue;
        }
        let mut spine = 0.;
        let mut collar = 0.;
        let mut distance = 0.;
        let mut square = 0.;
        for pair in w.windows(2) {
            let (s, a, b, c) = pair[0];
            let (t, d, e, f) = pair[1];
            let angle = a.angle_between(d).to_degrees();
            distance += angle;
            square += angle * angle / (t - s);
            spine += b.angle_between(e).to_degrees();
            collar += c.angle_between(f).to_degrees();
        }
        let time = w.last().unwrap().0 - start;
        let mean = distance / time;
        let cv = (square / time - mean * mean).max(0.).sqrt() / mean.max(1e-5);
        if mean >= 120. && cv < 0.10 && spine < 3. && collar < 2. {
            return Some(
                json!({"frame":i,"start_s":start,"end_s":start+time,"spine_deg":spine,"clavicle_deg":collar,"upper_deg_s":mean,"cv":cv,"limit":[3,2,120,0.1]}),
            );
        }
    }
    None
}

type Pose = Vec<Transform>;
type Result<T> = std::result::Result<T, String>;
const SIDES: [&str; 2] = ["right_arm", "left_arm"];
fn n(v: &Value, key: &str, d: f32) -> f32 {
    v[key].as_f64().map_or(d, |x| x as f32)
}
fn flag(v: &Value, key: &str, d: bool) -> bool {
    v[key].as_bool().unwrap_or(d)
}
pub(crate) fn validate(v: &Value) -> Result<()> {
    match v {
        Value::Number(x) if x.as_f64().is_none_or(|x| x.abs() > 1e8) => {
            Err("유한한 범위의 수치를 입력하세요.".into())
        }
        Value::Object(o) => o.values().try_for_each(validate),
        Value::Array(a) => a.iter().try_for_each(validate),
        _ => Ok(()),
    }
}
fn vec3(v: &Value) -> Result<Vec3> {
    serde_json::from_value::<[f32; 3]>(v.clone())
        .map(Vec3::from_array)
        .map_err(|_| "숫자 세 개 [x,y,z]가 필요합니다.".into())
}
fn pos(m: Mat4) -> Vec3 {
    m.w_axis.truncate()
}
fn rot(m: Mat4) -> Quat {
    m.to_scale_rotation_translation().1.normalize()
}
fn deg(a: Vec3, b: Vec3) -> f32 {
    a.normalize_or_zero()
        .dot(b.normalize_or_zero())
        .clamp(-1., 1.)
        .acos()
        .to_degrees()
}
fn axis(a: Vec3, d: f32) -> Quat {
    Quat::from_axis_angle(a.normalize_or(Vec3::Y), d.to_radians())
}
fn wrap(x: f32) -> f32 {
    (x + 180.).rem_euclid(360.) - 180.
}
fn check(p: &[Transform]) -> Result<()> {
    if p.iter().any(|t| {
        !t.rotation.is_finite()
            || !t.rotation.is_normalized()
            || !t.translation.is_finite()
            || !t.scale.is_finite()
            || t.scale.abs().min_element() < 1e-9
    }) {
        Err("유효하지 않은 본 변환입니다.".into())
    } else {
        Ok(())
    }
}

#[derive(Clone, Copy)]
struct Frame {
    right: Vec3,
    up: Vec3,
    front: Vec3,
}
impl Frame {
    fn vector(self, v: Vec3) -> Vec3 {
        self.right * v.x + self.up * v.y + self.front * v.z
    }
    fn turn(self, v: Vec3) -> Quat {
        axis(-self.up, v.x) * axis(-self.right, v.y) * axis(self.front, v.z)
    }
}
// Same neutral axes and side convention as Body::bind.
// Keep these measurements available on partial rigs without legs as well.
struct Calibration {
    upper: Vec3,
    fore: Vec3,
    elbow_neutral: Quat,
    wrist_neutral: Quat,
    shoulder_neutral: Quat,
    side: f32,
    palm: f32,
    across: Vec3,
}
#[derive(Clone, Copy)]
struct Reading {
    total: f32,
    wrist: f32,
    lateral: f32,
    internal: f32,
    clearance: f32,
}
impl Calibration {
    fn bind(s: &Skeleton, w: &[Mat4], a: &LimbChain, k: usize, front: Vec3) -> Self {
        let sign = if k == 0 { -1. } else { 1. };
        let role = |name: &str| {
            crate::motion_ops::bone_for_role(
                s,
                &format!("{}_{}", name, if k == 0 { "R" } else { "L" }),
            )
        };
        let dir = |b: usize, c: usize| (pos(w[c]) - pos(w[b])).normalize_or(Vec3::NEG_Y);
        let upper = dir(a.upper, a.lower);
        let fore = dir(a.lower, a.end);
        let fingers = role("Middle1").map_or(fore, |i| dir(a.end, i));
        let flat = |v: Vec3| (v - fore * fore.dot(v)).normalize_or_zero();
        let palm = role("Thumb1")
            .map(|i| flat(fingers.cross(dir(a.end, i)) * sign))
            .filter(|&v| v != Vec3::ZERO)
            .unwrap_or(flat(Vec3::NEG_Y));
        let down = flat(Vec3::NEG_Y);
        let palm = fore
            .dot(down.cross(palm))
            .atan2(down.dot(palm))
            .to_degrees()
            * sign;
        let across = upper
            .cross((front - upper * front.dot(upper)).normalize_or(upper.any_orthonormal_vector()));
        Self {
            upper,
            fore,
            palm,
            side: sign,
            across,
            shoulder_neutral: Quat::from_rotation_arc(Vec3::NEG_Y, upper),
            elbow_neutral: Quat::from_rotation_arc(upper, fore),
            wrist_neutral: Quat::from_rotation_arc(fore, fingers),
        }
    }
}

#[test]
fn rolled_bind_and_sloping_clavicle_are_zero_but_relative_overload_remains() {
    let mut s = crate::ik::tests::humanoid_skeleton();
    s.bones[9].rest_local.translation.y = -0.06;
    s.bones[11].rest_local.rotation = Quat::from_rotation_x(2.9);
    let rig = Rig::new(&s).unwrap();
    let a = rig.arm(1).unwrap();
    assert!(rig.reading(&rig.rest, a).total.abs() < 0.01);
    assert!(rig.clav(&rig.rest, 1, a).0.abs() < 0.01);
    let mut w = rig.rest.clone();
    let c = rig.calibration[1].as_ref().unwrap();
    let fore = Quat::from_axis_angle(c.fore, 40f32.to_radians());
    w[a.lower] = Mat4::from_quat(fore) * w[a.lower];
    w[a.end] = Mat4::from_quat(fore * fore) * w[a.end];
    assert!((rig.reading(&w, a).total.abs() - 80.).abs() < 0.1);
    let mut p = s.rest_pose();
    p[a.clavicle.unwrap()].rotation = Quat::from_rotation_z(-0.35);
    assert!(rig.clav(&s.compute_world_matrices(&p), 1, a).0 < -15.);
}

// Project in the chest frame so lying down does not change shoulder span.
// Never shrink a thick coat or expand the previous safety envelope.
fn torso_radius(shoulder: Vec3, up: Vec3, skin_radius: f32) -> f32 {
    let projected = (shoulder - up * shoulder.dot(up)).length() * 0.52;
    projected.max(skin_radius).min(shoulder.length() * 0.52)
}

#[test]
fn chest_height_does_not_widen_a_slim_torso() {
    let shoulder = Vec3::new(0.19, 0.24, 0.);
    assert!((torso_radius(shoulder, Vec3::Y, 0.08) - 0.0988).abs() < 1e-6);
    assert!((torso_radius(shoulder, Vec3::Y, 0.16) - shoulder.length() * 0.52).abs() < 1e-6);
}

pub(crate) struct Rig<'a> {
    s: &'a Skeleton,
    metres: f32,
    rest: Vec<Mat4>,
    arms: [Option<LimbChain>; 2],
    spine: Vec<usize>,
    head: Vec<usize>,
    hub: usize,
    front: Vec3,
    twists: Vec<TwistBinding>,
    calibration: [Option<Calibration>; 2],
    torso_skin: Option<f32>,
}
impl<'a> Rig<'a> {
    pub(crate) fn new(s: &'a Skeleton) -> Result<Self> {
        let h = detect_humanoid_chains(s);
        let hub = h.pelvis.ok_or("골격이 비어 있습니다.")?;
        if h.right_arm.is_none() && h.left_arm.is_none() {
            return Err("사람형 팔과 손 관절을 찾지 못했습니다.".into());
        }
        let p = s.rest_pose();
        check(&p)?;
        let arms = [h.right_arm, h.left_arm];
        let twists = twist::detect_twist_bindings(s)
            .into_iter()
            .filter(|b| {
                arms.iter()
                    .flatten()
                    .any(|a| [a.upper, a.lower, a.end].contains(&b.driver_bone))
            })
            .collect();
        let rest = s.compute_world_matrices(&p);
        let front = character_forward(s, &p);
        let calibration = std::array::from_fn(|k| {
            arms[k]
                .as_ref()
                .map(|a| Calibration::bind(s, &rest, a, k, front))
        });
        Ok(Self {
            s,
            metres: crate::anatomy::metres_per_unit(s),
            rest,
            front,
            calibration,
            torso_skin: None,
            hub,
            arms,
            spine: h.spine_chain,
            head: h.neck_head_chain,
            twists,
        })
    }
    fn chest(&self) -> usize {
        self.spine.last().copied().unwrap_or(self.hub)
    }
    fn delta(&self, w: &[Mat4], b: usize) -> Quat {
        rot(w[b]) * rot(self.rest[b]).inverse()
    }
    fn frame(&self, w: &[Mat4], b: usize) -> Frame {
        let q = self.delta(w, b);
        Frame {
            right: q * (self.front.cross(Vec3::Y)),
            up: q * Vec3::Y,
            front: q * self.front,
        }
    }
    fn arm(&self, k: usize) -> Result<&LimbChain> {
        self.arms
            .get(k)
            .and_then(Option::as_ref)
            .ok_or_else(|| "팔 관절을 찾지 못했습니다.".into())
    }
    pub(crate) fn side(&self, b: usize) -> Option<usize> {
        self.arms
            .iter()
            .position(|a| a.as_ref().is_some_and(|a| a.end == b))
    }
    fn out(&self, w: &[Mat4], k: usize) -> Vec3 {
        self.frame(w, self.chest()).right * if k == 0 { 1. } else { -1. }
    }
    fn torso(&self, w: &[Mat4], point: Vec3) -> f32 {
        let top = pos(w[self.chest()]);
        let line = pos(w[self.hub]) - top;
        let nearest =
            top + line * ((point - top).dot(line) / line.length_squared().max(1e-7)).clamp(0., 1.);
        let up = self.frame(w, self.chest()).up;
        let radius = self
            .arms
            .iter()
            .flatten()
            .map(|a| torso_radius(pos(w[a.upper]) - top, up, self.torso_skin.unwrap_or(f32::INFINITY)))
            .fold(0., f32::max);
        nearest.distance(point) - radius
    }
    fn reading(&self, w: &[Mat4], a: &LimbChain) -> Reading {
        let k = usize::from(self.arms[1].as_ref().is_some_and(|l| l.end == a.end));
        let c = self.calibration[k].as_ref().expect("bound arm");
        let upper = self.delta(w, a.upper);
        let lower = self.delta(w, a.lower);
        let hand = self.delta(w, a.end);
        let elbow = (upper.inverse() * lower * c.elbow_neutral).normalize();
        let wrist = (lower.inverse() * hand * c.wrist_neutral).normalize();
        let shoulder =
            (self.delta(w, self.chest()).inverse() * upper * c.shoulder_neutral).normalize();
        let twist = |q: Quat, v: Vec3| wrap(2. * q.xyz().dot(v).atan2(q.w).to_degrees()) * c.side;
        // World deltas include intermediate twist bones exactly once. A thumb's
        // rest orientation sets the palm plane, never an initial roll.
        // Do not wrap the sum: an anatomical overload can exceed 180 degrees.
        let total = twist(elbow, c.upper) + twist(wrist, c.fore);
        let lateral = (elbow * c.upper)
            .dot(c.across)
            .clamp(-1., 1.)
            .asin()
            .to_degrees()
            .abs();
        let internal = twist(shoulder, Vec3::NEG_Y);
        // dynamics::warn_forearm_roll uses the hand relative to the forearm alone.
        let rel = rot(self.rest[a.end]).inverse()
            * rot(self.rest[a.lower])
            * rot(w[a.lower]).inverse()
            * rot(w[a.end]);
        let axis = self.rest[a.end]
            .inverse()
            .transform_vector3(pos(self.rest[a.end]) - pos(self.rest[a.lower]))
            .normalize_or(Vec3::Y);
        let wrist = signed_twist(rel, axis).to_degrees();
        let e = pos(w[a.lower]);
        let clearance = self
            .torso(w, e)
            .min(self.torso(w, (e + pos(w[a.end])) * 0.5));
        Reading {
            total,
            wrist,
            lateral,
            internal,
            clearance,
        }
    }
    fn bend(w: &[Mat4], a: &LimbChain) -> f32 {
        deg(
            pos(w[a.lower]) - pos(w[a.upper]),
            pos(w[a.end]) - pos(w[a.lower]),
        )
    }
    fn clav(&self, w: &[Mat4], k: usize, a: &LimbChain) -> (f32, f32) {
        let Some(c) = a.clavicle else { return (0., 0.) };
        let f = self.frame(w, self.chest());
        // Measure the anatomical line, not the socket's local horizontal axis.
        let bind = (pos(self.rest[a.upper]) - pos(self.rest[c])).normalize_or(self.out(&self.rest, k));
        let d = (pos(w[a.upper]) - pos(w[c])).normalize_or(self.delta(w, c) * bind);
        (
            deg(Vec3::Y, bind) - deg(f.up, d),
            d.dot(f.front).atan2(d.dot(self.out(w, k))).to_degrees(),
        )
    }
    pub(crate) fn apply_clavicle_rhythm(
        &self,
        p: &mut [Transform],
        k: usize,
        dir: Vec3,
        opt: &Value,
        strength: f32,
    ) {
        let Ok(a) = self.arm(k) else { return };
        let Some(c) = a.clavicle else { return };
        if !dir.is_finite() || !strength.is_finite() {
            return;
        }
        let w = self.s.compute_world_matrices(p);
        let f = self.frame(&w, self.chest());
        let out = self.out(&w, k);
        let d = dir.normalize_or(-f.up);
        let lift = n(
            opt,
            "clavicle_shrug_deg",
            ((deg(-f.up, d) - 30.) * 0.30).max(0.),
        )
        .clamp(-8., 32.);
        let pro = n(
            opt,
            "clavicle_forward_deg",
            d.dot(f.front) * 15. + (-d.dot(out)).max(0.) * 12.,
        )
        .clamp(-15., 18.);
        let q = axis(out.cross(f.front), pro)
            * axis(out.cross(f.up), lift)
            * self.delta(&w, self.chest())
            * rot(self.rest[c]);
        set_world_rotation(self.s, p, c, rot(w[c]).slerp(q, strength.clamp(0., 1.)));
    }
    pub(crate) fn compute_natural_elbow_pole(
        &self,
        w: &[Mat4],
        k: usize,
        target: Vec3,
        flare: f32,
        roll: f32,
    ) -> Vec3 {
        let Ok(a) = self.arm(k) else {
            return Vec3::ZERO;
        };
        let u = pos(w[a.upper]);
        let f = self.frame(w, self.chest());
        let out = self.out(w, k);
        let axis_dir = (target - u).normalize_or(f.front);
        let x = flare.clamp(-1., 1.);
        let hint = out * (0.65 + 0.6 * x) - f.up * (1. - x) - f.front * 0.45;
        let side = (hint - axis_dir * hint.dot(axis_dir))
            .normalize_or(axis_dir.cross(f.up).normalize_or(out));
        let pole = axis(axis_dir, roll) * side;
        let crossing = (-axis_dir.dot(out)).max(0.);
        u + (pole + out * (crossing * 0.85 + (0.12 - pole.dot(out)).max(0.))).normalize_or(out)
    }
    pub(crate) fn metrics(&self, p: &[Transform], k: usize) -> Value {
        let Ok(a) = self.arm(k) else {
            return Value::Null;
        };
        let w = self.s.compute_world_matrices(p);
        let r = self.reading(&w, a);
        let bend = Self::bend(&w, a);
        let flex = deg(
            pos(w[a.end]) - pos(w[a.lower]),
            self.delta(&w, a.end) * (pos(self.rest[a.end]) - pos(self.rest[a.lower])),
        );
        let (lift, pro) = self.clav(&w, k, a);
        let upper = pos(w[a.lower]) - pos(w[a.upper]);
        let f = self.frame(&w, self.chest());
        let line = (pos(w[a.end]) - pos(w[a.upper])).normalize_or(f.front);
        let elbow_dir = (upper - line * upper.dot(line)).normalize_or_zero();
        json!({"elbow_bend_deg":bend,"wrist_roll_deg":r.wrist,"forearm_roll_deg":r.total+self.calibration[k].as_ref().unwrap().palm,"relative_roll_deg":r.total,"elbow_lateral_deg":r.lateral,"wrist_bend_deg":flex,"shoulder_twist_deg":r.internal,"clavicle_deg":lift,"clavicle_elevation_deg":lift,"clavicle_forward_deg":pro,"shoulder_elevation_deg":deg(-f.up,upper),"shoulder_abduction_deg":90.-deg(self.out(&w,k),upper),"elbow_direction":elbow_dir.to_array(),"hand_clearance_cm":self.torso(&w,pos(w[a.end]))*self.metres*100.,"torso_clearance_cm":self.torso(&w,(pos(w[a.lower])+pos(w[a.end]))*0.5)*self.metres*100.})
    }

    // Reconstruct the elbow as a hinge after a shoulder displacement.
    // Transport the old forearm by its shortest swing, so no longitudinal
    // turn is added. Rotate the upper arm to place that plane at the IK pole.
    fn hinge(&self, p: &mut [Transform], old: &[Mat4], k: usize, a: &LimbChain) {
        let c = self.calibration[k].as_ref().unwrap();
        let w = self.s.compute_world_matrices(p);
        let u = (pos(w[a.lower]) - pos(w[a.upper])).normalize_or(c.upper);
        let v = (pos(w[a.end]) - pos(w[a.lower])).normalize_or(u);
        let old_upper = self.delta(old, a.upper);
        let local = old_upper.inverse() * self.delta(old, a.lower);
        let was = local * c.fore;
        let front = c.across.cross(c.upper);
        let plane = was.reject_from_normalized(c.upper);
        let bend_dir = if plane.length_squared() > 0.001 && plane.dot(front) > 0. {
            plane.normalize()
        } else {
            front
        };
        let goal = c.upper * u.dot(v) + bend_dir * u.cross(v).length();
        let swung =
            Quat::from_rotation_arc(was.normalize_or(c.fore), goal.normalize_or(c.upper)) * local;
        let mut upper =
            Quat::from_rotation_arc((old_upper * c.upper).normalize_or(u), u) * old_upper;
        let normal = v.reject_from_normalized(u);
        if normal.length_squared() > 1e-8 {
            let now = upper * bend_dir;
            upper =
                Quat::from_axis_angle(u, u.dot(now.cross(normal)).atan2(now.dot(normal))) * upper;
        }
        set_world_rotation(
            self.s,
            p,
            a.upper,
            (upper * rot(self.rest[a.upper])).normalize(),
        );
        set_world_rotation(
            self.s,
            p,
            a.lower,
            (upper * swung * rot(self.rest[a.lower])).normalize(),
        );
    }

    // Rotate the whole arm around the shoulder-wrist line. The elbow's
    // local transform stays untouched. Only explicit aim frees shaft roll.
    fn relieve(
        &self,
        p: &mut [Transform],
        a: &LimbChain,
        max: f32,
        allow_pole: bool,
        shaft: Option<Vec3>,
        previous: Option<(f32, Reading)>,
        step: f32,
    ) -> f32 {
        let w = self.s.compute_world_matrices(p);
        let base = self.reading(&w, a);
        if base.total.abs() <= max {
            return 0.;
        }
        let (u, e, h) = (pos(w[a.upper]), pos(w[a.lower]), pos(w[a.end]));
        let line = (h - u).normalize_or(Vec3::Y);
        let mut best = None;
        let mut cost = f32::INFINITY;
        let mut trial = w.clone();
        let goal = rot(w[a.end]);
        let range = if allow_pole { 60 } else { 0 };
        let free = if shaft.is_some() { 18 } else { 0 };
        for i in -range..=range {
            let angle = i as f32 * 2.;
            let q = axis(line, angle);
            let elbow = u + q * (e - u);
            trial[a.upper] = Mat4::from_rotation_translation(q * rot(w[a.upper]), u);
            trial[a.lower] = Mat4::from_rotation_translation(q * rot(w[a.lower]), elbow);
            for j in -free..=free {
                let spin = j as f32 * 5.;
                let hand = axis(shaft.unwrap_or(Vec3::Y), spin) * goal;
                trial[a.end] = Mat4::from_rotation_translation(hand, h);
                let r = self.reading(&trial, a);
                if r.total.abs() + 2. > base.total.abs()
                    || r.wrist.abs() > base.wrist.abs() + 0.01
                    || r.internal > base.internal.max(0.) + 0.01
                    || r.internal
                        < base
                            .internal
                            .min(if shaft.is_some() { -110. } else { -90. })
                            - 0.01
                    || r.lateral > base.lateral + 0.01
                    || r.clearance < base.clearance.min(0.) - 0.0001
                {
                    continue;
                }
                let continuity = if let Some((last, prev)) = previous {
                    if wrap(r.wrist - prev.wrist).abs() > step
                        || wrap(r.total - prev.total).abs() > step
                    {
                        continue;
                    }
                    (angle - last).abs() * 0.8
                } else {
                    0.
                };
                let score = 3. * (r.total.abs() - max).max(0.)
                    + 2. * (r.wrist.abs() - max).max(0.)
                    + angle.abs() * 0.08
                    + spin.abs() * 0.15
                    + continuity;
                if score < cost {
                    cost = score;
                    best = Some((q, hand, angle))
                }
            }
        }
        if let Some((q, hand, angle)) = best {
            set_world_rotation(self.s, p, a.upper, q * rot(w[a.upper]));
            set_world_rotation(self.s, p, a.end, hand);
            angle
        } else {
            0.
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn solve_arm_pose_with_wrist_relief(
        &self,
        p: &mut Pose,
        k: usize,
        opt: &Value,
        target: Vec3,
        aim: Option<(Vec3, Vec3)>,
        fixed: Option<Quat>,
        min_bend: impl Into<Option<f32>>,
    ) -> Result<()> {
        let min_bend = min_bend.into();
        let a = self.arm(k)?;
        let orig = self.s.compute_world_matrices(p);
        let shoulder = pos(orig[a.upper]);
        let mut pole = if opt["pole_world"].is_null() {
            None
        } else {
            Some(vec3(&opt["pole_world"])?)
        };
        // Angular input specifies two segment directions, not a fixed world
        // point. Translate that entire construction with the moving shoulder.
        let angular = opt["angles"].is_object();
        let clavicle = flag(opt, "auto_clavicle", true)
            || opt["clavicle_shrug_deg"].is_number()
            || opt["clavicle_forward_deg"].is_number();
        let mut target = target;
        if angular {
            let (upper, _) = self.angle_dirs(&orig, k, &opt["angles"]);
            if clavicle {
                self.apply_clavicle_rhythm(p, k, upper, opt, 1.);
            }
            let moved = pos(self.s.compute_world_matrices(p)[a.upper]);
            target += moved - shoulder;
            if pole.is_none() && opt["elbow_flare"].is_null() && opt["elbow_roll_deg"].is_null() {
                pole = Some(moved + upper);
            }
        }
        let natural = |w: &[Mat4]| {
            self.compute_natural_elbow_pole(
                w,
                k,
                target,
                n(opt, "elbow_flare", 0.),
                n(opt, "elbow_roll_deg", 0.),
            )
        };
        let solve = |base: &[Transform]| {
            let w = self.s.compute_world_matrices(base);
            let u = pos(w[a.upper]);
            let e = pos(w[a.lower]);
            let l = u.distance(e);
            let r = e.distance(pos(w[a.end]));
            let bend = min_bend.unwrap_or(6.);
            let mut max = (l * l + r * r + 2. * l * r * bend.to_radians().cos())
                .max(0.)
                .sqrt();
            // A moving grip can cross full extension repeatedly. The inverse
            // cosine in IK has infinite slope there. Ease the last 3% of
            // reach without changing explicit pose/IK bend requests.
            if min_bend.is_none() && max > 1e-5 {
                let width = max * 0.03;
                let over = target.distance(u) - (max - width);
                if over > 0. {
                    max -= width * (-over / width).exp();
                }
            }
            let goal = u + (target - u).clamp_length_max(max);
            solve_two_bone_ik(
                self.s,
                base,
                a.upper,
                a.lower,
                a.end,
                goal,
                pole.unwrap_or_else(|| natural(&w)),
            )
        };
        if clavicle && !angular {
            let first = self.s.compute_world_matrices(&solve(p));
            self.apply_clavicle_rhythm(p, k, pos(first[a.lower]) - shoulder, opt, 1.);
        }
        if angular && min_bend == Some(0.) {
            // Explicit full extension has no bend plane. Align both segments
            // directly instead of introducing the IK solver's epsilon fold.
            for (b, child) in [(a.upper, a.lower), (a.lower, a.end)] {
                let w = self.s.compute_world_matrices(p);
                let from = (pos(w[child]) - pos(w[b])).normalize_or(Vec3::Y);
                let to = (target - pos(w[b])).normalize_or(from);
                set_world_rotation(self.s, p, b, Quat::from_rotation_arc(from, to) * rot(w[b]));
            }
        } else {
            *p = solve(p);
        }
        let w = self.s.compute_world_matrices(p);
        let mut hand = fixed.unwrap_or(rot(w[a.end]));
        if let Some((dir, local)) = aim {
            hand = Quat::from_rotation_arc((hand * local).normalize_or(Vec3::Y), dir) * hand;
        } else if !opt["palm_dir"].is_null() {
            let f = self.frame(&w, self.chest());
            let out = self.out(&w, k);
            let d = match opt["palm_dir"].as_str() {
                Some("in") => -out,
                Some("out") => out,
                Some("down") => -f.up,
                Some("up") => f.up,
                Some("forward") => f.front,
                Some("back") => -f.front,
                _ => vec3(&opt["palm_dir"])?
                    .try_normalize()
                    .ok_or("손바닥 방향이 0입니다.")?,
            };
            let fore = (pos(self.rest[a.end]) - pos(self.rest[a.lower])).normalize_or(-Vec3::Y);
            let inward = -self.out(&self.rest, k);
            let normal = (inward - fore * fore.dot(inward)).normalize_or(Vec3::NEG_Y);
            hand = Quat::from_rotation_arc(
                (hand * rot(self.rest[a.end]).inverse() * normal).normalize(),
                d,
            ) * hand;
        }
        let along = aim.map_or(pos(w[a.end]) - pos(w[a.lower]), |v| v.0);
        hand = axis(along, n(opt, "hand_roll_deg", 0.)) * hand;
        set_world_rotation(self.s, p, a.end, hand.normalize());
        if flag(opt, "wrist_relief", true) {
            let shaft = aim
                .filter(|_| fixed.is_none() && opt["hand_roll_deg"].is_null())
                .map(|x| x.0);
            self.relieve(p, a, 50., opt["pole_world"].is_null(), shaft, None, 180.);
        }
        check(p)
    }
    fn distribute(&self, p: &mut [Transform], angles: Vec3, curve: f32) {
        let w = self.s.compute_world_matrices(p);
        let base = self.delta(&w, self.hub);
        let f = self.frame(&w, self.hub);
        let len = self.spine.len() as f32;
        for (i, &b) in self.spine.iter().enumerate() {
            let t = (i + 1) as f32 / len;
            let cumulative = Vec3::new(
                angles.x * t * (0.35 + 0.65 * t),
                angles.y * t * (0.72 + 0.28 * t) + 4. * curve * t * (1. - t),
                angles.z * t * (0.5 + 0.5 * t),
            );
            set_world_rotation(self.s, p, b, f.turn(cumulative) * base * rot(self.rest[b]));
        }
    }
    fn aim_head(&self, p: &mut [Transform], before: &[Transform], o: &Value) -> Result<()> {
        let &head = self.head.last().ok_or("목이나 머리가 없습니다.")?;
        let w = self.s.compute_world_matrices(p);
        let old = self.s.compute_world_matrices(before);
        let now = rot(w[head]);
        let f = self.frame(&w, self.hub);
        let mut goal = now.slerp(rot(old[head]), n(o, "stabilize", 0.).clamp(0., 1.));
        if o["look_dir"].is_array() || o["look_at_world"].is_array() {
            let dir = if o["look_dir"].is_array() {
                vec3(&o["look_dir"])?
            } else {
                vec3(&o["look_at_world"])? - pos(w[head])
            };
            goal = Quat::from_rotation_arc(
                (goal * rot(self.rest[head]).inverse() * self.front).normalize(),
                dir.try_normalize().ok_or("시선 방향이 0입니다.")?,
            ) * goal;
        }
        goal = f.turn(Vec3::new(
            n(o, "turn_deg", 0.),
            -n(o, "pitch_deg", 0.),
            n(o, "tilt_deg", 0.),
        )) * goal;
        let change = goal * now.inverse();
        let amount = (85. / change.angle_between(Quat::IDENTITY).to_degrees().max(0.01)).min(1.);
        for (i, &b) in self.head.iter().enumerate() {
            let share = if b == head {
                1.
            } else {
                0.35 * (i + 1) as f32 / (self.head.len() - 1) as f32
            };
            set_world_rotation(
                self.s,
                p,
                b,
                Quat::IDENTITY.slerp(change, amount * share) * rot(w[b]),
            );
        }
        Ok(())
    }
    fn target(&self, p: &[Transform], k: usize, o: &Value) -> Result<Vec3> {
        let a = self.arm(k)?;
        let w = self.s.compute_world_matrices(p);
        let f = self.frame(&w, self.chest());
        let u = pos(w[a.upper]);
        let e = pos(w[a.lower]);
        let h = pos(w[a.end]);
        if ["angles", "target_world", "shoulder_offset"]
            .iter()
            .filter(|&&key| !o[key].is_null())
            .count()
            > 1
        {
            return Err("팔 위치 지정은 하나만 쓰세요.".into());
        }
        if !o["target_world"].is_null() {
            return vec3(&o["target_world"]);
        }
        if !o["shoulder_offset"].is_null() {
            return Ok(u + f.vector(vec3(&o["shoulder_offset"])?));
        }
        let x = &o["angles"];
        if x.is_null() {
            return Ok(h);
        }
        let (upper, lower) = self.angle_dirs(&w, k, x);
        Ok(u + upper * e.distance(u) + lower * h.distance(e))
    }
    fn angle_dirs(&self, w: &[Mat4], k: usize, x: &Value) -> (Vec3, Vec3) {
        let f = self.frame(w, self.chest());
        let swing = axis((-f.up).cross(self.out(w, k)), n(x, "outward_deg", 0.));
        let dir = |v| swing * axis(f.right, v) * (-f.up);
        let forward = n(x, "forward_deg", 0.);
        (
            dir(forward),
            dir(forward + n(x, "elbow_bend_deg", 20.).clamp(0., 155.)),
        )
    }
    fn grip(
        &self,
        p: &mut Pose,
        start: &[Transform],
        weapon: Weapon,
        other: usize,
        o: &Value,
        moving: bool,
    ) -> Result<Vec3> {
        let a = self.arm(other)?;
        let b = weapon.bone;
        if b >= p.len() || a.end == b {
            return Err("주 손과 보조 손을 확인하세요.".into());
        }
        let w = self.s.compute_world_matrices(p);
        let old = self.s.compute_world_matrices(start);
        let shaft = (weapon.tip - weapon.butt).normalize_or(Vec3::Y);
        let offset = if o["offset"].is_null() {
            Vec3::ZERO
        } else {
            vec3(&o["offset"])?
        };
        let from = w[b].transform_point3(offset);
        let line = w[b].transform_vector3(shaft).normalize_or(Vec3::Y);
        let mut along = n(o, "along_m", 0.25);
        if o["slide"] == true {
            let (lo, hi) = (weapon.butt.dot(shaft) + 0.05, weapon.tip.dot(shaft) - 0.05);
            along = (pos(w[a.end]) - from)
                .dot(line)
                .clamp(lo.min(hi), lo.max(hi));
            if along.abs() < 0.12 {
                along = along.signum() * 0.12
            }
        }
        let target = if o["along_m"].is_null()
            && o["offset"].is_null()
            && o["slide"] != true
            && pos(old[b]).distance(pos(old[a.end])) <= 0.45
        {
            let local_grip = old[b].inverse().transform_point3(pos(old[a.end]));
            w[b].transform_point3(local_grip)
        } else {
            from + line * along
        };
        let orientation = flag(o, "align_rotation", true)
            .then(|| rot(w[b]) * rot(old[b]).inverse() * rot(old[a.end]));
        if let Some(goal) = orientation {
            if target.distance(pos(w[a.end])) < 1e-5 && goal.angle_between(rot(w[a.end])) < 1e-3 {
                return Ok(target);
            }
        }
        self.solve_arm_pose_with_wrist_relief(
            p,
            other,
            o,
            target,
            None,
            orientation,
            (!moving).then_some(0.),
        )?;
        Ok(target)
    }
    fn off(&self, w: Weapon) -> Result<usize> {
        let k = 1 - self.side(w.bone).ok_or("무기를 손에 붙이세요.")?;
        self.arm(k)?;
        Ok(k)
    }
}

fn changed(a: &[Transform], b: &[Transform]) -> Vec<usize> {
    a.iter()
        .zip(b)
        .enumerate()
        .filter_map(|(i, (x, y))| (x != y).then_some(i))
        .collect()
}
fn names(s: &Skeleton, indices: &[usize]) -> Vec<String> {
    indices.iter().map(|&i| s.bones[i].name.clone()).collect()
}
fn limit(l: &Limiter, s: &Skeleton, p: &mut Pose, old: &[Transform]) -> Vec<String> {
    let indices = changed(old, p);
    l.clamp(s, old, p, &indices)
        .into_iter()
        .map(|h| h.bone_name)
        .collect()
}
pub fn pose_upper_body(
    s: &Skeleton,
    current: &[Transform],
    source: &[Transform],
    weapon: Option<Weapon>,
    o: &Value,
    limits: bool,
) -> Result<(Pose, Value)> {
    validate(o)?;
    check(source)?;
    let rig = Rig::new(s)?;
    if current.len() != s.bones.len() || current.len() != source.len() {
        return Err("본 개수가 다릅니다.".into());
    }
    let mut p = current.to_vec();
    // Reset only upper-body joints. Never import a root or leg key from the source.
    for b in rig.spine.iter().chain(&rig.head).copied().chain(
        rig.arms
            .iter()
            .flatten()
            .flat_map(|a| [a.upper, a.lower, a.end].into_iter().chain(a.clavicle)),
    ) {
        p[b] = source[b]
    }
    let x = &o["spine"];
    if x.is_object() {
        rig.distribute(
            &mut p,
            Vec3::new(
                n(x, "turn_deg", 0.),
                n(x, "lean_deg", 0.),
                n(x, "tilt_deg", 0.),
            ),
            n(x, "c_curve_deg", 0.),
        )
    }
    if o["head"].is_object() {
        rig.aim_head(&mut p, source, &o["head"])?
    }
    let mut targets = [None; 2];
    for (k, key) in SIDES.iter().enumerate() {
        let arm = &o[*key];
        if arm.is_null() {
            continue;
        }
        let a = rig.arm(k)?;
        let target = rig.target(&p, k, arm)?;
        let aim = if !arm["aim_prop_dir"].is_null() {
            let prop = weapon
                .filter(|w| w.bone == a.end)
                .ok_or("조준할 손에 무기를 붙이세요.")?;
            let mut d = vec3(&arm["aim_prop_dir"])?;
            if arm["aim_space"] == "character" {
                d = rig.frame(&s.compute_world_matrices(&p), rig.hub).vector(d)
            }
            Some((
                d.try_normalize().ok_or("무기 방향이 0입니다.")?,
                (prop.tip - prop.butt).normalize_or(Vec3::Y),
            ))
        } else {
            None
        };
        let straight = arm["angles"]["elbow_bend_deg"].as_f64() == Some(0.);
        rig.solve_arm_pose_with_wrist_relief(
            &mut p,
            k,
            arm,
            target,
            aim,
            None,
            if straight { 0. } else { 6. },
        )?;
        targets[k] = Some(if arm["angles"].is_object() {
            rig.target(&p, k, arm)?
        } else {
            target
        });
    }
    let grip = &o["two_hand_grip"];
    let mut off = None;
    if grip == true || grip.is_object() && flag(grip, "enabled", true) {
        let w = weapon.ok_or("양손 파지에는 손에 붙인 무기가 필요합니다.")?;
        let k = rig.off(w)?;
        off = Some(k);
        targets[k] = Some(rig.grip(&mut p, source, w, k, grip, false)?);
    }
    let limiter = limits.then(|| Limiter::with_weapon(s, weapon));
    let mut clamped = limiter.as_ref().map_or_else(Vec::new, |l| limit(l, s, &mut p, current));
    if o["auto_twist"] == true {
        twist::apply_twist_bindings(s, &mut p, &rig.twists);
        if let Some(l) = &limiter {
            clamped.extend(limit(l, s, &mut p, current));
        }
        clamped.sort();
        clamped.dedup();
    }
    check(&p)?;
    let mut result = json!({"changed_bones":names(s,&changed(current,&p)),"clamped":clamped,"two_hand_miss_m":null});
    let w = s.compute_world_matrices(&p);
    let mut warnings = vec![];
    for (k, key) in SIDES.iter().enumerate() {
        let Ok(a) = rig.arm(k) else { continue };
        let mut m = rig.metrics(&p, k);
        let miss = targets[k].map(|v| pos(w[a.end]).distance(v));
        m["miss_m"] = json!(miss);
        if off == Some(k) {
            result["two_hand_miss_m"] = json!(miss)
        }
        if n(&m, "torso_clearance_cm", 0.) < 0. {
            warnings.push(format!(
                "{key} 아래팔이 몸통에 가깝습니다. elbow_flare를 높이세요."
            ))
        }
        if miss.is_some_and(|d| d > 0.01) {
            warnings.push(format!(
                "{key} 목표까지 1cm 넘게 남습니다. 목표를 어깨 쪽으로 당기세요."
            ))
        }
        result[*key] = m;
    }
    result["warnings"] = json!(warnings);
    Ok((p, result))
}

fn times(st: &LayerStack, o: &Value, single: bool) -> Result<Vec<f64>> {
    validate(o)?;
    let dur = st.duration();
    let fps = st.fps() as f64;
    if !dur.is_finite() || dur < 0. || !fps.is_finite() || fps <= 0. {
        return Err("클립 길이와 FPS를 확인하세요.".into());
    }
    if single {
        if let Some(t) = o["time"].as_f64() {
            return Ok(vec![t.clamp(0., dur)]);
        }
    }
    let a = o["start_time"].as_f64().unwrap_or(0.).clamp(0., dur);
    let b = o["end_time"].as_f64().unwrap_or(dur).clamp(0., dur);
    let count = ((b - a) * fps - 1e-6).ceil();
    if b < a || count > 500000. {
        return Err("분석 구간을 확인하세요.".into());
    }
    let mut ts: Vec<_> = (0..count as usize).map(|i| a + i as f64 / fps).collect();
    ts.push(b);
    Ok(ts)
}
impl Rig<'_> {
    fn spine_angles(&self, w: &[Mat4], parent: usize, b: usize) -> Vec3 {
        let basis = Quat::from_mat3(&glam::Mat3::from_cols(
            Vec3::Y.cross(self.front),
            Vec3::Y,
            self.front,
        ));
        let d = basis.inverse() * self.delta(w, parent).inverse() * self.delta(w, b) * basis;
        let (y, x, z) = d.to_euler(glam::EulerRot::YXZ);
        Vec3::new(-y, x, z) * 180. / std::f32::consts::PI
    }
    fn grip_distance(
        &self,
        w: &[Mat4],
        weapon: Option<Weapon>,
    ) -> (Option<f32>, Option<f32>, Vec3) {
        let [Some(r), Some(l)] = &self.arms else {
            return (None, None, Vec3::ZERO);
        };
        let span = pos(w[r.end]).distance(pos(w[l.end]));
        // Keep the shaft in socket space, even when it is attached below the hand.
        let held = weapon.filter(|a| a.bone < w.len()).and_then(|a| {
            if crate::anatomy::under(self.s, a.bone, r.end) {
                Some((a, l.end))
            } else if crate::anatomy::under(self.s, a.bone, l.end) {
                Some((a, r.end))
            } else {
                None
            }
        });
        let (b, other) = held.map_or((r.end, l.end), |(a, other)| (a.bone, other));
        let offset = rot(w[b]).inverse() * (pos(w[other]) - pos(w[b]));
        let dist = held.map(|(a, _)| {
            let line = w[b].transform_vector3(a.tip - a.butt).normalize_or(Vec3::Y);
            let from = w[b].transform_point3(a.butt);
            let length = w[b].transform_vector3(a.tip - a.butt).length();
            let along = (pos(w[other]) - from).dot(line).clamp(0., length);
            pos(w[other]).distance(from + line * along)
        });
        (Some(span), dist, offset)
    }
}

pub(crate) const OFFHAND_LIMIT_CM: f32 = 20.;
pub(crate) const GRIP_DRIFT_CM: f32 = 2.5;

/// Distance to shaft and off-hand position in the weapon frame, both in cm.
/// A release ends the reference pose. Trim the approach/departure ramps only
/// where they actually meet a release, never inside an explicitly held window.
pub(crate) fn grip_drifts(samples: &[(f32, Vec3)], required: bool, fps: f32) -> Vec<(usize, f32)> {
    // A hand approaching or leaving the shaft faster than 6 cm/s.
    let ramp_cm = 6.0 / fps;
    let mut result = Vec::new();
    let mut cursor = 0;
    while cursor < samples.len() {
        if !required && !(0.0..=OFFHAND_LIMIT_CM).contains(&samples[cursor].0) {
            cursor += 1;
            continue;
        }
        let mut start = cursor;
        while cursor < samples.len() && (required || samples[cursor].0 <= OFFHAND_LIMIT_CM) {
            cursor += 1;
        }
        let mut end = cursor;
        if start > 0 {
            while start + 1 < end && samples[start].0 > samples[start + 1].0 + ramp_cm {
                start += 1;
            }
        }
        if end < samples.len() {
            while end > start + 1 && samples[end - 1].0 > samples[end - 2].0 + ramp_cm {
                end -= 1;
            }
        }
        let reference = samples[start].1;
        result.extend((start..end).map(|i| (i, reference.distance(samples[i].1))));
    }
    result
}

fn infer_grip(o: &Value, span: Option<f32>, shaft_gap: Option<f32>, unit: f32) -> bool {
    // The wrist origin may sit outside the palm. Keep the close-hands cue
    // only inside the same shaft corridor used by the two-hand validator.
    let near = shaft_gap.is_some_and(|gap| {
        gap * unit <= 0.08
            || (gap * unit <= OFFHAND_LIMIT_CM / 100.
                && span.is_some_and(|d| d * unit <= 0.35))
    });
    flag(o, "two_handed", near)
}

#[test]
fn automatic_grip_needs_a_shaft_but_manual_grip_takes_priority() {
    assert!(!infer_grip(&json!({}), Some(0.12), None, 1.));
    assert!(!infer_grip(&json!({}), Some(0.36), Some(0.081), 1.));
    assert!(!infer_grip(&json!({}), Some(0.32), Some(0.25), 1.));
    assert!(infer_grip(&json!({}), Some(0.27), Some(0.15), 1.));
    assert!(infer_grip(&json!({}), Some(35.), Some(20.), 0.01));
    assert!(infer_grip(&json!({}), Some(48.), Some(8.), 0.01));
    assert!(!infer_grip(&json!({"two_handed": false}), Some(0.20), Some(0.), 1.));
    assert!(infer_grip(&json!({"two_handed": true}), None, None, 1.));
}

#[test]
fn grip_summary_reports_centimetres_in_scaled_rigs() {
    let mut s = crate::ik::tests::humanoid_skeleton();
    for bone in &mut s.bones {
        bone.rest_local.translation *= 100.;
    }
    let right = s.find_bone_by_name("hand_r").unwrap();
    let expected = 136.0; // wrist x coordinates on this fixture are ±68 cm
    let weapon = Weapon {
        bone: right, tip: Vec3::Y * 100., butt: Vec3::ZERO, edge: None, double_edged: false,
    };
    let st = LayerStack::from_base(crate::Clip::new_empty("scaled", 1., 60.));
    let report = analyze_upper_body(&s, &st, Some(weapon), &json!({"time":0.})).unwrap();
    let clearance = report["pose_summary"]["right_arm"]["torso_clearance_cm"].as_f64().unwrap();
    assert!((clearance - 46.8).abs() < 0.1, "{clearance}");
    // The shaft points away from the off hand, so the butt is its nearest point.
    for key in ["hand_span_cm", "offhand_shaft_cm"] {
        let cm = report["pose_summary"][key].as_f64().unwrap() as f32;
        assert!((cm - expected).abs() < 0.001, "{key} {cm} vs {expected}");
    }
}

#[test]
fn stationary_offhand_respects_the_initial_shaft_gap() {
    let s = crate::ik::tests::humanoid_skeleton();
    let right = s.find_bone_by_name("hand_r").unwrap();
    let left = s.find_bone_by_name("hand_l").unwrap();
    let w = s.compute_world_matrices(&s.rest_pose());
    let weapon = Weapon { bone: right, butt: Vec3::ZERO, tip: Vec3::Y, edge: None, double_edged: false };
    for gap in [0.12, 0.15, 0.19] {
        let mut clip = crate::Clip::new_empty("still", 1., 60.);
        let mut key = s.bones[left].rest_local;
        let target = w[right].transform_point3(Vec3::new(0., 0.2, gap));
        key.translation = w[s.bones[left].parent.unwrap()].inverse().transform_point3(target);
        clip.set_bone_key(left, 0., key, 1e-6);
        let stack = LayerStack::from_base(clip);
        for args in [json!({}), json!({"two_handed":true})] {
            let v = analyze_upper_body(&s, &stack, Some(weapon), &args).unwrap();
            assert_eq!(v["two_handed"], true);
            assert!(!v["issues"].as_array().unwrap().iter().any(|x| x["kind"] == "two_hand_drift"));
        }
    }
}

#[test]
fn single_pose_grip_matches_the_same_interval_on_either_hand_and_child_socket() {
    for (hand, other) in [("hand_l", "hand_r"), ("hand_r", "hand_l")] {
        let mut s = crate::ik::tests::humanoid_skeleton();
        let main = s.find_bone_by_name(hand).unwrap();
        let free = s.find_bone_by_name(other).unwrap();
        let socket = s.bones.len();
        s.bones.push(crate::Bone {
            name: "grip_socket".into(), parent: Some(main),
            rest_local: Transform::IDENTITY, inverse_bind: Mat4::IDENTITY,
        });
        let w = s.compute_world_matrices(&s.rest_pose());
        let mut clip = crate::Clip::new_empty("grip", 1., 60.);
        let mut key = s.bones[free].rest_local;
        clip.set_bone_key(free, 0., key, 1e-6);
        let target = w[main].transform_point3(Vec3::Y * 0.2);
        key.translation = w[s.bones[free].parent.unwrap()].inverse().transform_point3(target);
        clip.set_bone_key(free, 0.5, key, 1e-6);
        let st = LayerStack::from_base(clip);
        for bone in [main, socket] {
            let weapon = Weapon { bone, tip: Vec3::Y, butt: Vec3::ZERO, edge: None, double_edged: false };
            let read = |args| analyze_upper_body(&s, &st, Some(weapon), &args).unwrap();
            assert_eq!(read(json!({"time":0.}))["two_handed"], false);
            let at = read(json!({"time":0.5}));
            let range = read(json!({"start_time":0.5,"end_time":0.5}));
            assert_eq!(range["two_handed"], true, "{hand} {bone}");
            assert_eq!(at, range, "{hand} {bone}");
            assert_eq!(read(json!({"time":0.5,"two_handed":false}))["two_handed"], false);
        }
    }
}

pub fn analyze_upper_body(
    s: &Skeleton,
    st: &LayerStack,
    weapon: Option<Weapon>,
    o: &Value,
) -> Result<Value> {
    analyze_with_skin(s, st, weapon, o, None)
}

pub(crate) fn analyze_with_skin(
    s: &Skeleton, st: &LayerStack, weapon: Option<Weapon>, o: &Value, model: Option<&crate::mesh::Model>,
) -> Result<Value> {
    let rig = review_rig(s, model)?;
    analyze_rig(&rig, st, weapon, o)
}

// Mesh positions can be in a different bind space. Use the same blended
// skin matrices as the renderer before measuring distance to the rest spine.
fn review_rig<'a>(s: &'a Skeleton, model: Option<&crate::mesh::Model>) -> Result<Rig<'a>> {
    let mut rig = Rig::new(s)?;
    if let Some(model) = model {
        let skin: Vec<_> = rig.rest.iter().zip(&s.bones)
            .map(|(world, bone)| *world * bone.inverse_bind).collect();
        let bottom = pos(rig.rest[rig.hub]);
        let axis = pos(rig.rest[rig.chest()]) - bottom;
        let mut radii = Vec::new();
        if axis.length_squared() > 1e-7 {
            for v in model.primitives.iter().flat_map(|p| &p.vertices) {
                let point = Vec3::from(v.position);
                if !point.is_finite() { continue; }
                let weight: f32 = (0..4).filter(|&k| rig.spine.contains(&(v.joints[k] as usize)))
                    .map(|k| v.weights[k]).sum();
                if !weight.is_finite() || weight < 0.5 { continue; }
                let Some(p) = (0..4).try_fold(Vec3::ZERO, |sum, k| {
                    let w = v.weights[k];
                    if w == 0. { return Some(sum); }
                    if !w.is_finite() || w < 0. { return None; }
                    Some(sum + skin.get(v.joints[k] as usize)?.transform_point3(point) * w)
                }) else { continue };
                let d = p - bottom;
                let h = d.dot(axis) / axis.length_squared();
                if !(0.1..=0.9).contains(&h) { continue; }
                let radius = (d - axis * h).length();
                if radius.is_finite() { radii.push(radius); }
            }
        }
        if radii.len() >= 8 {
            let index = (radii.len() - 1) * 9 / 10;
            rig.torso_skin = Some(*radii.select_nth_unstable_by(index, f32::total_cmp).1);
        }
    }
    Ok(rig)
}

fn analyze_rig(rig: &Rig<'_>, st: &LayerStack, weapon: Option<Weapon>, o: &Value) -> Result<Value> {
    let s = rig.s;
    let ts = times(st, o, true)?;
    let zero = st.evaluate(s, 0.);
    check(&zero)?;
    let w0 = s.compute_world_matrices(&zero);
    // A clip can already start with a hand embedded in the chest.
    // Only the skeleton's own bind clearance is a neutral reference.
    let rest = s.rest_pose();
    let baseline = [rig.metrics(&rest, 0), rig.metrics(&rest, 1)];
    // Preserve a small authored gap (the wrist origin is not the palm).
    let ref_time = ts[0]; // times() always includes the requested pose or interval end.
    let (ref_span, ref_gap, _) = if ref_time == 0. {
        rig.grip_distance(&w0, weapon)
    } else {
        rig.grip_distance(&s.compute_world_matrices(&st.evaluate(s, ref_time)), weapon)
    };
    // A pair of close hands may be a gesture. Only a held shaft supplies a gap.
    // Judge a requested interval at its own reference pose, in metres.
    let unit = crate::anatomy::metres_per_unit(s);
    let window = o.get("grip_window").map(|v| {
        let [lo, hi] = serde_json::from_value::<[f64; 2]>(v.clone())
            .map_err(|_| "양손 필수 구간을 초 단위로 지정하세요.")?;
        if o["two_handed"] == false || ref_gap.is_none() || lo < 0. || lo > hi
            || lo < ts[0] - 1e-6 || hi > ts[ts.len() - 1] + 1e-6 {
            return Err("양손 필수 구간과 손에 든 무기를 확인하세요.");
        }
        let start = ts.partition_point(|&t| t < lo - 1e-6);
        let end = ts.partition_point(|&t| t <= hi + 1e-6);
        if start == end { return Err("양손 필수 구간에 검사할 프레임이 없습니다."); }
        Ok(start..end)
    }).transpose()?;
    let both = window.is_some() || infer_grip(o, ref_span, ref_gap, unit);
    let mut grips = Vec::new();
    let mut groups = BTreeMap::<(String, String), (f32, Value)>::new();
    let mut summary = Value::Null;
    let mut highest = -1.;
    let mut prev = None::<([Value; 2], f64)>;
    let mut min_arm = [180f32; 2];
    let mut max_arm = [0f32; 2];
    let mut spine_peak = 0f32;
    for &t in &ts {
        let p = st.evaluate(s, t);
        check(&p)?;
        let w = s.compute_world_matrices(&p);
        let frame = (t * st.fps() as f64).round() as usize;
        let mut issue = |severity: &str,
                         kind: &str,
                         part: &str,
                         value: f32,
                         limit: f32,
                         detail: &str,
                         fix: &str| {
            let score = match kind {
                "elbow_hyper_lock" | "spine_uniform_robot" => limit - value,
                "clavicle_frozen" => {
                    n(
                        &rig.metrics(&p, usize::from(part == "left_arm")),
                        "shoulder_elevation_deg",
                        0.,
                    ) - value
                }
                "arm_torso_clip" => value,
                _ => value / limit.max(0.001),
            };
            let (worst, item) = groups
                .entry((kind.to_owned(), part.to_owned()))
                .or_insert_with(|| {
                    (
                        f32::NEG_INFINITY,
                        json!({"affected_frames":0,"time_range":[t,t]}),
                    )
                });
            let count = item["affected_frames"].as_u64().unwrap_or(0) + 1;
            let first = item["time_range"][0].clone();
            // Never replace a snap with a larger, steady advisory reading.
            let score = score + if severity == "P0" || severity == "P1" { 1000. } else { 0. };
            if score > *worst {
                *worst = score;
                *item = json!({"severity":severity,"kind":kind,"frame":frame,"time":t,"part":part,"value":value,"limit":limit,"detail":detail,"fix":fix});
            }
            item["affected_frames"] = json!(count);
            item["time_range"] = json!([first, t]);
        };
        let mut local = vec![];
        let mut values = vec![];
        let mut parent = rig.hub;
        for &b in &rig.spine {
            let v = rig.spine_angles(&w, parent, b);
            local.push(json!({"bone":s.bones[b].name,"turn_deg":v.x,"lean_deg":v.y,"tilt_deg":v.z,"rotation_deg":v.length()}));
            values.push(v);
            parent = b;
        }
        let total = rig.spine_angles(&w, rig.hub, rig.chest());
        spine_peak = spine_peak.max(total.length());
        let count = values.len().max(1) as f32;
        let mean = values.iter().copied().sum::<Vec3>() / count;
        let sigma = (values.iter().map(|v| v.distance_squared(mean)).sum::<f32>() / count).sqrt();
        if values.len() >= 3 && total.length() >= 15. && sigma < 0.25 {
            issue(
                "P2",
                "spine_uniform_robot",
                "spine",
                sigma,
                0.25,
                "척추가 같은 각도로 돕니다.",
                "polish_upper_body에서 spine_distribution을 켜세요.",
            )
        }
        let arms = [rig.metrics(&p, 0), rig.metrics(&p, 1)];
        let mut peak = 0f32;
        for (k, &part) in SIDES.iter().enumerate() {
            let Ok(a) = rig.arm(k) else { continue };
            let m = &arms[k];
            let lift = n(m, "shoulder_elevation_deg", 0.);
            peak = peak.max(lift);
            min_arm[k] = min_arm[k].min(lift);
            max_arm[k] = max_arm[k].max(lift);
            let bend = n(m, "elbow_bend_deg", 0.);
            let roll = n(m, "relative_roll_deg", 0.);
            let twist = n(m, "shoulder_twist_deg", 0.);
            if let Some(c) = a.clavicle {
                let amount = p[c]
                    .rotation
                    .angle_between(s.bones[c].rest_local.rotation)
                    .to_degrees();
                if lift >= 75. && amount < 5. {
                    issue(
                        "P2",
                        "clavicle_frozen",
                        part,
                        amount,
                        5.,
                        "팔은 높지만 쇄골이 멈췄습니다.",
                        "auto_clavicle을 켜거나 clavicle_rhythm으로 다듬으세요.",
                    )
                }
                let down = -n(m, "clavicle_deg", 0.);
                if down > 15. {
                    issue(
                        if down > 40. { "P1" } else { "P2" },
                        "clavicle_inverted",
                        part,
                        down,
                        15.,
                        "쇄골이 아래로 꺾입니다.",
                        "clavicle_shrug_deg를 0 이상으로 올리세요.",
                    )
                }
            }
            let jump = prev.as_ref().map_or(0., |(old, time)| {
                wrap(roll - n(&old[k], "relative_roll_deg", 0.))
                    .abs()
                    .max(wrap(n(m, "wrist_roll_deg", 0.) - n(&old[k], "wrist_roll_deg", 0.)).abs())
                    / ((t - time) as f32 * 30.).max(0.001)
            });
            let wrist = n(m, "wrist_roll_deg", 0.);
            if roll.abs() > 75. || wrist.abs() > 75. || jump > 28. {
                let (v, l) = if roll.abs().max(wrist.abs()) > 75. && jump < 95. {
                    (roll.abs().max(wrist.abs()), 75.)
                } else {
                    (jump, 28.)
                };
                let spread = crate::dynamics::distributed_roll(wrist,
                    rig.twists.iter().filter(|b| b.driver_bone == a.end).map(|b| {
                        let rel = rot(rig.rest[b.twist_bone]).inverse() * rot(rig.rest[a.lower])
                            * rot(w[a.lower]).inverse() * rot(w[b.twist_bone]);
                        (b.weight, signed_twist(rel, b.twist_local_axis).to_degrees())
                    }));
                issue(
                    if (wrist.abs() >= crate::dynamics::WRIST_STOP && !spread) || roll.abs() >= 180. || jump >= 95. { "P1" } else { "P2" },
                    "wrist_twist_overload",
                    part,
                    v,
                    l,
                    "손목 롤이 크거나 급변합니다.",
                    "wrist_relief를 켜고 elbow_roll_deg를 10도씩 조정하세요.",
                )
            }
            {
                // Rotation about a vertical neutral arm is ill-conditioned
                // overhead. Require agreement about the bind upper-arm axis.
                let axis = rig.calibration[k].as_ref().unwrap().upper;
                let relative = rig.delta(&w, rig.chest()).inverse() * rig.delta(&w, a.upper);
                let axial = wrap(signed_twist(relative, axis).to_degrees()).abs();
                if axial >= 150. || twist > 110. {
                    issue(
                    if axial >= 150. { "P1" } else { "P2" },
                    "shoulder_internal_twist",
                    part,
                    if axial >= 150. { axial } else { twist },
                    if axial >= 150. { 150. } else { 110. },
                    "어깨 축 회전이 과합니다.",
                    "elbow_roll_deg를 0에 가깝게 줄이세요.",
                    )
                }
            }
            if bend < 2.
                && (lift > 60.
                    || (max_arm[k] - min_arm[k]) > 3.
                    || prev
                        .as_ref()
                        .is_some_and(|(old, _)| n(&old[k], "elbow_bend_deg", 0.) >= 2.))
            {
                issue(
                    "P2",
                    "elbow_hyper_lock",
                    part,
                    bend,
                    2.,
                    "팔꿈치가 완전히 펴집니다.",
                    "min_elbow_bend_deg를 6으로 다듬으세요.",
                )
            }
            let excess = |key| n(&baseline[k], key, 0.).min(0.) - n(m, key, 0.);
            let mid = excess("torso_clearance_cm");
            let hand = excess("hand_clearance_cm");
            let depth = mid.max(hand);
            if depth > 2.5 {
                issue(
                    if depth > 5. { "P0" } else { "P1" },
                    "arm_torso_clip",
                    part,
                    depth,
                    if depth > 5. { 5. } else { 2.5 },
                    if hand > mid { "손목이 몸통 안으로 더 들어갑니다." } else { "아래팔 중점이 몸통 안으로 더 들어갑니다." },
                    "elbow_flare를 0.3 높이고 손을 앞으로 옮기세요.",
                )
            }
        }
        if t == *ts.last().unwrap()
            && spine_peak < 3.
            && (0..2).any(|k| max_arm[k] - min_arm[k] > 50.)
        {
            issue(
                "P2",
                "spine_uniform_robot",
                "spine",
                spine_peak,
                3.,
                "팔 동작에 비해 척추가 고정되어 있습니다.",
                "팔이 가장 높을 때 spine.turn_deg를 10도로 시작하세요.",
            )
        }
        let (span, gap, offset) = rig.grip_distance(&w, weapon);
        if both && span.is_some() {
            grips.push((gap.unwrap_or_default() * unit * 100., offset * unit * 100.));
        }
        if peak > highest {
            highest = peak;
            let gaze = rig
                .head
                .last()
                .map(|&b| deg(rig.frame(&w, b).front, rig.frame(&w0, b).front));
            summary = json!({"time":t,"frame":frame,"spine":{"bones":local,"turn_deg":total.x,"lean_deg":total.y,"tilt_deg":total.z},"right_arm":arms[0],"left_arm":arms[1],"head_gaze_deviation_deg":gaze,"hand_span_cm":span.map(|x|x*unit*100.),"offhand_shaft_cm":gap.map(|x|x*unit*100.)});
        }
        prev = Some((arms, t));
    }
    let mut issues: Vec<Value> = groups.into_values().map(|(_, v)| v).collect();
    let range = window.clone().unwrap_or(0..grips.len());
    let ts = &ts[range.clone()];
    let grips = &grips[range];
    let drifts = grip_drifts(grips, window.is_some(), st.fps());
    // An explicit two-hand query must find at least one hold. Report the
    // nearest pose when none exists, but the worst gap in a required window.
    let missing = o["two_handed"] == true && drifts.is_empty();
    if window.is_some() || missing {
        let outside = grips.iter().enumerate().filter(|(_, g)| g.0 > OFFHAND_LIMIT_CM);
        let gap_frame = if missing {
            outside.min_by(|a, b| a.1.0.total_cmp(&b.1.0))
        } else {
            outside.max_by(|a, b| a.1.0.total_cmp(&b.1.0))
        };
        if let Some((i, &(gap, _))) = gap_frame {
            issues.push(json!({"kind":if missing { "two_hand_drift" } else { "secondary_distance_cm" },
                "part":"two_hand_grip","severity":if missing { "P0" } else { "P1" },
                "affected_frames":grips.iter().filter(|g| g.0 > OFFHAND_LIMIT_CM).count(),
                "time_range":[ts[i],ts[i]],"frame":(ts[i]*st.fps() as f64).round() as usize,"time":ts[i],
                "value":gap,"limit":OFFHAND_LIMIT_CM,"detail":if missing {
                    "검사한 범위에서 보조 손이 자루에 닿지 않았습니다."
                } else { "양손 필수 구간에서 보조 손이 자루를 벗어납니다." },
                "fix":"지정한 구간과 보조 손 위치를 확인하세요."}));
        }
    }
    let slipped: Vec<_> = drifts.iter().filter(|(_, v)| *v > GRIP_DRIFT_CM).collect();
    if let Some(&&(i, drift)) = slipped.iter().max_by(|a, b| a.1.total_cmp(&b.1)) {
        issues.push(json!({
            "kind":"two_hand_drift","part":"two_hand_grip","severity":"P0",
            "frame":(ts[i]*st.fps() as f64).round() as usize,"time":ts[i],
            "value":drift,"limit":GRIP_DRIFT_CM,"affected_frames":slipped.len(),
            "time_range":[ts[slipped.first().unwrap().0], ts[slipped.last().unwrap().0]],
            "detail":"보조 손이 잡은 자리에서 미끄러집니다.",
            "fix":"두 손으로 잡는 구간의 손 위치를 확인하세요."
        }));
    }
    let cost: i32 = issues
        .iter()
        .map(|x| match x["severity"].as_str() {
            Some("P0") => 24,
            Some("P1") => 14,
            _ => 7,
        })
        .sum();
    issues.sort_by_key(|x| x["severity"].as_str().unwrap_or("").to_owned());
    let mut fixes = Vec::new();
    for x in &issues {
        if fixes.len() < 3 && !fixes.contains(&x["fix"]) {
            fixes.push(x["fix"].clone())
        }
    }
    let msg = issues.first().map_or_else(
        || "검사한 범위에서 상체 이상을 찾지 못했습니다.".to_string(),
        |x| {
            format!(
                "상체 이상 {}건입니다. {}",
                issues.len(),
                x["detail"].as_str().unwrap_or_default()
            )
        },
    );
    Ok(
        json!({"pose_summary":summary,"two_handed":both,"issues":issues,"upper_body_score":(100-cost).max(0),"summary":msg,"top_fixes":fixes}),
    )
}

pub fn polish_upper_body(
    s: &Skeleton,
    st: &mut LayerStack,
    weapon: Option<Weapon>,
    o: &Value,
    limits: bool,
) -> Result<Value> {
    polish_with_skin(s, st, weapon, o, limits, None)
}

pub(crate) fn polish_with_skin(
    s: &Skeleton, st: &mut LayerStack, weapon: Option<Weapon>, o: &Value,
    limits: bool, model: Option<&crate::mesh::Model>,
) -> Result<Value> {
    let rig = review_rig(s, model)?;
    let name = o["layer_name"].as_str().unwrap_or("UpperBody Polish");
    let ts = times(st, o, false)?;
    let lo = ts[0];
    let hi = *ts.last().unwrap();
    let blend = n(o, "blend_sec", 0.08).max(0.) as f64;
    let before = analyze_rig(&rig, st, weapon, o)?["upper_body_score"].clone();
    let mut work = st.clone();
    if let Some(idx) = work.layers.iter().position(|l| l.name == name) {
        if work.layers[idx].is_auto_fix || work.layers[idx].mode != crate::LayerMode::Override {
            return Err("다른 종류의 레이어와 이름이 겹칩니다.".into());
        }
        work.remove_layer(idx);
    }
    let initial = work.evaluate(s, lo);
    let limiter = limits.then(|| Limiter::with_weapon(s, weapon));
    let mut frames = Vec::new();
    let mut clamped = BTreeSet::new();
    let mut previous = [None; 2];
    let step = 28. * 30. / work.fps().max(1.);
    let mut skipped = BTreeSet::new();
    let mut last_source = [None::<Reading>; 2];
    for &t in &ts {
        let old = work.evaluate(s, t);
        check(&old)?;
        let mut p = old.clone();
        let w = s.compute_world_matrices(&old);
        let mut strength = 1.;
        if blend > 0. {
            let left = if lo > 0. { (t - lo) / blend } else { 1. };
            let right = if hi < work.duration() {
                (hi - t) / blend
            } else {
                1.
            };
            strength = left.min(right).clamp(0., 1.) as f32;
        }
        if flag(o, "spine_distribution", false) && rig.spine.len() > 1 {
            let angles = rig.spine_angles(&w, rig.hub, rig.chest());
            rig.distribute(&mut p, angles, 0.);
            for &b in &rig.spine {
                p[b].rotation = old[b].rotation.slerp(p[b].rotation, strength)
            }
            // Apply equal world-space increments. The last bone receives
            // the accumulated correction, not the entire residual locally.
            let bent = s.compute_world_matrices(&p);
            let delta = (rot(w[rig.chest()]) * rot(bent[rig.chest()]).inverse()).normalize();
            for (i, &b) in rig.spine.iter().enumerate() {
                let amount = (i + 1) as f32 / rig.spine.len() as f32;
                set_world_rotation(
                    s,
                    &mut p,
                    b,
                    Quat::IDENTITY.slerp(delta, amount) * rot(bent[b]),
                );
            }
        }
        for k in 0..2 {
            let Ok(a) = rig.arm(k) else { continue };
            let (u, e, h) = (pos(w[a.upper]), pos(w[a.lower]), pos(w[a.end]));
            let bend = Rig::bend(&w, a);
            let minimum = if flag(o, "soften_elbow_lock", true) {
                n(o, "min_elbow_bend_deg", 6.).clamp(0., 90.) * strength
            } else {
                0.
            };
            if flag(o, "clavicle_rhythm", true) {
                rig.apply_clavicle_rhythm(
                    &mut p,
                    k,
                    e - u,
                    o,
                    n(o, "clavicle_strength", 1.).clamp(0., 1.) * strength,
                )
            }
            let mut now = s.compute_world_matrices(&p);
            // If shoulder travel would put the original grip out of reach, back off
            // the clavicle first. Keep the largest reachable part of the correction.
            let reach = u.distance(e) + h.distance(e);
            if let Some(c) = a.clavicle {
                if pos(now[a.upper]).distance(h) > reach + 0.0001 {
                    let wanted = p[c].rotation;
                    let (mut low, mut high) = (0., 1.);
                    for _ in 0..12 {
                        let mid = (low + high) * 0.5;
                        p[c].rotation = old[c].rotation.slerp(wanted, mid);
                        if pos(s.compute_world_matrices(&p)[a.upper]).distance(h) > reach {
                            high = mid
                        } else {
                            low = mid
                        }
                    }
                    p[c].rotation = old[c].rotation.slerp(wanted, low);
                    now = s.compute_world_matrices(&p);
                }
            }
            let shoulder = pos(now[a.upper]);
            if shoulder.distance(u) > 1e-6 || bend < minimum {
                let l = u.distance(e);
                let r = h.distance(e);
                let max = (l * l + r * r + 2. * l * r * minimum.to_radians().cos())
                    .max(0.)
                    .sqrt();
                let target = shoulder + (h - shoulder).clamp_length_max(max);
                let pole = if bend < 2. {
                    // A nearly straight raised arm folds to the outside;
                    // when hanging it folds behind, not through the ribs.
                    let f = rig.frame(&w, rig.chest());
                    let out = rig.out(&w, k);
                    let raised = ((deg(-f.up, h - u) - 80.) / 40.).clamp(0., 1.);
                    shoulder + (-f.front).lerp(out - 0.25 * f.front, raised)
                } else {
                    e
                };
                p = solve_two_bone_ik(s, &p, a.upper, a.lower, a.end, target, pole);
                rig.hinge(&mut p, &w, k, a);
                set_world_rotation(s, &mut p, a.end, rot(w[a.end]));
            }
        }
        if o["keep_two_hand_grip"] == true {
            let prop = weapon.ok_or("파지를 유지하려면 무기를 붙이세요.")?;
            let k = rig.off(prop)?;
            let mut grip = o.clone();
            // Preserve the section's authored grip, including the palm offset.
            grip["wrist_relief"] = json!(false);
            // Clavicles were already solved above. Keep the existing elbow
            // plane while bringing the supporting hand back to the shaft.
            grip["auto_clavicle"] = json!(false);
            let off = rig.arm(k)?;
            if Rig::bend(&w, off) > 2. {
                grip["pole_world"] = json!(pos(w[off.lower]).to_array());
            }
            let prior = p.clone();
            rig.grip(&mut p, &initial, prop, k, &grip, false)?;
            if p[off.lower] != prior[off.lower] {
                let hand = rot(s.compute_world_matrices(&p)[off.end]);
                rig.hinge(&mut p, &w, k, off);
                set_world_rotation(s, &mut p, off.end, hand);
            }
            for (a, b) in p.iter_mut().zip(prior) {
                a.rotation = b.rotation.slerp(a.rotation, strength)
            }
        }
        let mut turns = [0.; 2];
        if flag(o, "wrist_relief", true) && strength > 0. {
            for (k, arm) in rig.arms.iter().enumerate() {
                let Some(a) = arm else { continue };
                let roll = rig.reading(&s.compute_world_matrices(&p), a).total.abs();
                let max = n(o, "max_wrist_roll_deg", 55.).clamp(0., 180.);
                turns[k] = rig.relieve(
                    &mut p,
                    a,
                    roll + (max.min(roll) - roll) * strength,
                    true,
                    None,
                    previous[k],
                    step,
                );
            }
        }
        if let Some(l) = &limiter {
            clamped.extend(limit(l, s, &mut p, &old));
        }
        if flag(o, "auto_twist", true) {
            twist::apply_twist_bindings(s, &mut p, &rig.twists);
            if let Some(l) = &limiter {
                clamped.extend(limit(l, s, &mut p, &old));
            }
        }
        if strength <= 0. {
            p.clone_from(&old)
        }
        check(&p)?;
        let after = s.compute_world_matrices(&p);
        for (k, arm) in rig.arms.iter().enumerate() {
            let Some(a) = arm else { continue };
            let source = rig.reading(&w, a);
            let solved = rig.reading(&after, a);
            let support =
                o["keep_two_hand_grip"] == true && weapon.is_some_and(|prop| prop.bone != a.end);
            // Limits or a change of feasible poles can undo a good candidate.
            // Never introduce a new dynamics warning or break a fixed grip.
            let mut unsafe_edit = solved.lateral > source.lateral.max(10.) + 0.1
                || solved.total.abs() > source.total.abs().max(75.) + 0.1
                || solved.wrist.abs() > source.wrist.abs().max(75.) + 0.1
                || solved.internal > source.internal.max(110.) + 0.1
                || (!support
                    && (pos(after[a.end]).distance(pos(w[a.end])) > 0.001
                        || rot(after[a.end]).angle_between(rot(w[a.end])) > 0.002));
            if let (Some((_, last)), Some(raw)) = (previous[k], last_source[k]) {
                let jump = |x: f32, y: f32| wrap(x - y).abs();
                unsafe_edit |= jump(solved.wrist, last.wrist)
                    > step.max(jump(source.wrist, raw.wrist)) + 0.001
                    || jump(solved.total, last.total)
                        > step.max(jump(source.total, raw.total)) + 0.001;
            }
            if unsafe_edit {
                skipped.insert(k);
            }
            previous[k] = Some((turns[k], solved));
            last_source[k] = Some(source);
        }
        frames.push((t, old, p));
    }
    // A discontinuity cannot safely be fixed by replacing a single frame.
    // Keep that arm's authored keys throughout the interval, including twists.
    let mut max_miss = 0f32;
    for (_, old, p) in &mut frames {
        for &k in &skipped {
            let a = rig.arm(k)?;
            let bones = [a.upper, a.lower, a.end];
            for b in bones.into_iter().chain(a.clavicle).chain(
                rig.twists
                    .iter()
                    .filter(|b| bones.contains(&b.driver_bone))
                    .map(|b| b.twist_bone),
            ) {
                p[b] = old[b]
            }
        }
        let before_world = s.compute_world_matrices(old);
        let after_world = s.compute_world_matrices(p);
        for a in rig.arms.iter().flatten() {
            max_miss = max_miss.max(pos(before_world[a.end]).distance(pos(after_world[a.end])));
        }
    }
    let skipped: Vec<_> = skipped.into_iter().map(|k| SIDES[k]).collect();
    let keys = work.add_changed_bones_layer(name, &frames, 1e-6);
    if keys == 0 {
        return Ok(
            json!({"before_score":before,"after_score":before,"changed_bones":[],"keyed_frames":0,"layer_index":st.layers.iter().position(|l|l.name==name),"layer_name":name,"max_hand_shift_m":0,"clamped":clamped,"skipped_arms":skipped}),
        );
    }
    let idx = work.active_layer;
    let mut bones = vec![];
    if let Some(i) = idx {
        let layer = &mut work.layers[i];
        layer.active_range = Some((lo, hi));
        layer.clip.interpolation = crate::clip::Interpolation::Linear;
        bones = names(s, &layer.bone_mask);
    }
    let after = analyze_rig(&rig, &work, weapon, o)?["upper_body_score"].clone();
    *st = work;
    Ok(
        json!({"before_score":before,"after_score":after,"changed_bones":bones,"keyed_frames":if keys>0{ts.len()}else{0},"layer_index":idx,"layer_name":name,"max_hand_shift_m":max_miss,"clamped":clamped,"skipped_arms":skipped}),
    )
}

// Match Clip::all_key_times and Track::key_times, including sparse writes.
const GRIP_KEY_EPS: f64 = 1e-4;

pub(crate) fn hold(
    s: &Skeleton,
    st: &mut LayerStack,
    weapon: Weapon,
    other: usize,
    o: &Value,
    limits: bool,
) -> Result<Value> {
    let rig = Rig::new(s)?;
    let k = rig.side(other).ok_or("보조 손 본을 확인하세요.")?;
    let a = rig.arm(k)?;
    let mut range = o.clone();
    if let (Some(a), Some(b)) = (o["start_time"].as_f64(), o["end_time"].as_f64()) {
        range["start_time"] = json!(a.min(b));
        range["end_time"] = json!(a.max(b));
    }
    let mut ts = times(st, &range, false)?;
    let start = ts[0];
    let end = *ts.last().unwrap();
    let sparse = flag(o, "sparse_keys", false);
    let mut existing = st.base.all_key_times();
    for l in &st.layers {
        existing.extend(l.clip.all_key_times())
    }
    existing.retain(|&t| t >= start && t <= end);
    // A grip starting at a fractional frame must replace the original
    // arm keys, not interleave two unrelated poses a few ms apart.
    let fps = st.fps() as f64;
    ts.clear();
    ts.extend([start, end]);
    ts.extend(
        ((start * fps).ceil() as usize..=(end * fps).floor() as usize).map(|i| i as f64 / fps),
    );
    ts.extend(&existing);
    crate::clip::dedup_sorted_times(&mut ts, GRIP_KEY_EPS);
    if end - start > GRIP_KEY_EPS {
        *ts.last_mut().unwrap() = end;
    }
    let base = st.evaluate(s, start);
    let fade = n(o, "blend_time", 0.) as f64;
    let limiter = limits.then(|| Limiter::with_weapon(s, Some(weapon)));
    let mut frames = vec![];
    let mut clamped = BTreeSet::new();
    let mut bones = vec![a.upper, a.lower, a.end];
    if let Some(c) = a.clavicle.filter(|_| flag(o, "auto_clavicle", true)) {
        bones.push(c)
    }
    for t in ts {
        let old = st.evaluate(s, t);
        check(&old)?;
        let mut p = old.clone();
        let target = rig.grip(&mut p, &base, weapon, k, o, true)?;
        if let Some(l) = &limiter {
            l.swivel_for_grip(s, &old, &mut p, a.upper, a.end);
            clamped.extend(limit(l, s, &mut p, &old));
        }
        if fade > 0. {
            let factor = ((t - start).min(end - t) / fade).clamp(0., 1.) as f32;
            for &b in &bones {
                p[b].rotation = old[b].rotation.slerp(p[b].rotation, factor)
            }
        }
        if fade > 0. {
            if let Some(l) = &limiter {
                clamped.extend(limit(l, s, &mut p, &old));
            }
        }
        check(&p)?;
        let keep = !sparse
            || t == start
            || t == end
            || existing.iter().any(|x| (x - t).abs() <= GRIP_KEY_EPS);
        frames.push((t, p, target, keep, old));
    }
    // A previous bake may already contain several keys inside the same
    // tolerance. Upsert replaces only the first. Collapse duplicates on
    // the edited tracks only, after evaluating the unmodified source.
    for tr in &mut st.active_clip_mut().tracks {
        if bones.contains(&tr.bone_index) {
            let same = |t: f64, prev: f64| prev >= start && t <= end && t - prev <= GRIP_KEY_EPS;
            tr.translations.dedup_by(|a, b| same(a.0, b.0));
            tr.rotations.dedup_by(|a, b| same(a.0, b.0));
            tr.scales.dedup_by(|a, b| same(a.0, b.0));
        }
    }
    let mut keyed = 0;
    // Re-evaluate sparse interpolation, inserting the worst residual first.
    loop {
        for (t, p, _, keep, _) in &mut frames {
            if *keep {
                for &b in &bones {
                    st.set_bone_pose_at(s, *t, b, p[b], GRIP_KEY_EPS)
                }
                keyed += 1;
                *keep = false;
            }
        }
        if !sparse || keyed >= frames.len() {
            break;
        }
        let mut worst = (1., None);
        for (i, (t, p, _, _, old)) in frames.iter().enumerate() {
            if existing.iter().any(|x| (x - t).abs() <= GRIP_KEY_EPS) || *t == start || *t == end {
                continue;
            }
            let want = s.compute_world_matrices(p)[other];
            let mut interpolated = st.evaluate(s, *t);
            let got = s.compute_world_matrices(&interpolated)[other];
            // A short angular interpolation can still leave an asymmetric
            // range. Retain the constrained sample before considering error.
            if limiter.as_ref().is_some_and(|l| !limit(l, s, &mut interpolated, old).is_empty()) {
                worst.1 = Some(i);
                break;
            }
            let err = (pos(want).distance(pos(got)) / 0.003)
                .max(rot(want).angle_between(rot(got)).to_degrees() / 2.);
            if err > worst.0 {
                worst = (err, Some(i))
            }
        }
        let Some(i) = worst.1 else { break };
        frames[i].3 = true;
        existing.push(frames[i].0);
    }
    let miss = frames
        .iter()
        .map(|(t, _, goal, _, _)| {
            pos(s.compute_world_matrices(&st.evaluate(s, *t))[other]).distance(*goal)
        })
        .fold(0., f32::max);
    let warning = (miss > 0.01).then(|| {
        format!(
            "보조 손이 최대 {:.1}cm 벗어납니다. along_m 또는 주 손 위치를 바꾸세요.",
            miss * 100.
        )
    });
    Ok(
        json!({"hand":s.bones[other].name,"keyed_frames":keyed,"max_miss_m":miss,"warning":warning,"clamped":clamped}),
    )
}
pub(crate) fn plan_grip(
    s: &Skeleton,
    clip: &mut crate::Clip,
    w: Option<Weapon>,
    o: &Value,
) -> Result<Option<Value>> {
    if o.is_null() || o == false {
        return Ok(None);
    }
    if !o.is_object() && o != true {
        return Err("two_handed는 true 또는 설정 객체입니다.".into());
    }
    let prop = w.ok_or("two_handed에는 손에 붙인 무기가 필요합니다.")?;
    let r = Rig::new(s)?;
    let arm = r.arm(r.off(prop)?)?;
    let other = arm.end;
    let mut st = LayerStack::from_base(clip.clone());
    let info = hold(s, &mut st, prop, other, o, flag(o, "apply_limits", true))?;
    // During composition we own the free-hand path on either side of
    // the requested contact. Ease into the exact grip, not out of it.
    if o["blend_time"].is_null() || (clip.looping && o["blend_time"].as_f64() == Some(0.)) {
        let duration = clip.duration;
        let a = o["start_time"].as_f64().unwrap_or(0.).clamp(0., duration);
        let b = o["end_time"]
            .as_f64()
            .unwrap_or(duration)
            .clamp(0., duration);
        let (lo, hi) = (a.min(b), a.max(b));
        // A contact through one end of a loop must continue on the
        // opposite end. Share the free arc so the two fades never overlap.
        let wrap = clip.looping && ((lo <= GRIP_KEY_EPS) != (duration - hi <= GRIP_KEY_EPS));
        let free_arc = (duration - hi + lo) * 0.5;
        for (edge, sign) in [(lo, -1.), (hi, 1.)] {
            let room = if sign < 0. { edge } else { duration - edge };
            let at = crate::clip::sample_pose(s, &st.base, edge);
            let edge = if wrap && room <= GRIP_KEY_EPS {
                if sign < 0. {
                    duration
                } else {
                    0.
                }
            } else if room <= GRIP_KEY_EPS || room >= duration {
                continue;
            } else {
                edge
            };
            let fade = if wrap { free_arc } else { room }.min(0.18);
            if fade <= 0. {
                continue;
            }
            for t in clip.all_key_times() {
                let x = sign * (t - edge) / fade;
                if !(0.0..1.0).contains(&x) {
                    continue;
                }
                let free = crate::clip::sample_pose(s, clip, t);
                let weight = (1. - x * x * (3. - 2. * x)) as f32;
                for b in [arm.upper, arm.lower, arm.end]
                    .into_iter()
                    .chain(arm.clavicle)
                {
                    let mut tf = free[b];
                    tf.rotation = tf.rotation.slerp(at[b].rotation, weight);
                    st.base.set_bone_key(b, t, tf, GRIP_KEY_EPS);
                }
            }
        }
    }
    *clip = st.base;
    Ok(Some(info))
}
