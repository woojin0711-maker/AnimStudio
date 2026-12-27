//! Turns a short motion plan into a finished full-body clip.
//!
//! The plan says what a person (or a language model) can judge well: which way the hips and chest
//! turn, when each foot lifts and lands, where the weight is, where the hand and weapon go. This
//! module works out what they cannot: curves that never stop all at once, body parts that start at
//! different times, inertia, planted feet, landing impact, and the limbs that join it all up.
//!
//! Directions are seen from the character's start pose: right, up, forward, in metres. Turns are in
//! degrees and grow to the character's right.

use glam::{Mat3, Mat4, Quat, Vec3};
use serde_json::Value;
use std::f32::consts::{PI, TAU};

use crate::anatomy::{check_body, metres_per_unit, Body, BodyLimits, G};
use crate::clip::{Clip, Interpolation};
use crate::ik::solve_two_bone_ik;
use crate::intent::{azimuth, wrap};
use crate::motion_ops::bone_for_role;
use crate::overlay::Target;
use crate::pose_tools::set_world_rotation;
use crate::skeleton::{Skeleton, Transform};

mod contact;
mod rise;
mod sole;
pub(crate) use sole::Soles;

/// The weapon in the right hand: the bone it hangs on, its far end (tip) and near end (butt) there.
#[derive(Debug, Clone, Copy)]
pub struct Weapon {
    pub bone: usize,
    pub tip: Vec3,
    pub butt: Vec3,
    /// The way a blade's edge faces; `None` for a weapon that is round or only pointed.
    pub edge: Option<Vec3>,
    pub double_edged: bool,
}

pub(crate) fn cut_edge_mode(value: &Value) -> Result<&'static str, String> {
    match value.as_str() {
        None if value.is_null() => Ok("auto"),
        Some("auto") => Ok("auto"),
        Some("outer") => Ok("outer"),
        Some("inner") => Ok("inner"),
        _ => Err("cut_edge는 auto, outer 또는 inner입니다.".into()),
    }
}

fn edge_error(off: f32, mode: &str, double: bool) -> f32 {
    match mode {
        "inner" if double => 180.0 - off,
        "auto" if double => off.min(180.0 - off),
        _ => off,
    }
}

pub(crate) fn wrong_edge(mode: &str, used: &str) -> &'static str {
    if used == "back_spine" {
        "앞날(바깥날)이 아니라 칼등으로 칩니다."
    } else if mode == "inner" {
        "안쪽날이 아니라 반대쪽 날(바깥날)로 칩니다."
    } else {
        "앞날(바깥날)이 아니라 반대쪽 날(안쪽)으로 칩니다."
    }
}

impl Weapon {
    /// Degrees between the blade's edge and the way its tip travels: 0 cuts, 90 slaps with the flat.
    /// `None` without a blade, and when the tip runs along the shaft as in a thrust.
    pub fn edge_off(&self, bone_rotation: Quat, tip_velocity: Vec3) -> Option<f32> {
        self.edge_off_signed(bone_rotation, tip_velocity, "auto")
    }

    pub fn edge_off_signed(&self, bone_rotation: Quat, tip_velocity: Vec3, cut_edge: &str) -> Option<f32> {
        self.edge_hit(bone_rotation, tip_velocity, cut_edge).map(|hit| hit.0)
    }

    pub(crate) fn edge_hit(&self, bone_rotation: Quat, tip_velocity: Vec3, cut_edge: &str) -> Option<(f32, &'static str)> {
        let shaft = bone_rotation * (self.tip - self.butt).normalize_or(Vec3::Y);
        let across = tip_velocity.reject_from_normalized(shaft);
        if across.length() < 0.5 * tip_velocity.length() {
            return None;
        }
        let off = (bone_rotation * self.edge?).angle_between(across.try_normalize()?).to_degrees();
        let used = if off < 60.0 { "outer" } else if off <= 120.0 { "flat" } else if self.double_edged { "inner" } else { "back_spine" };
        Some((edge_error(off, cut_edge, self.double_edged), used))
    }

    pub(crate) fn grip_edge_side(&self, skel: &Skeleton) -> Option<&'static str> {
        let edge = self.edge?;
        Some(match knuckle_axis(skel, self.bone) {
            Some(axis) if edge.dot(axis) < 0.0 => "inner",
            Some(_) => "outer",
            None => "unknown",
        })
    }
}

/// A box fixed to a bone: a shield, or the armour around a limb.
#[derive(Debug, Clone)]
pub struct Guard {
    pub bone: usize,
    /// From the box's space to the bone's.
    pub local: Mat4,
    pub min: Vec3,
    pub max: Vec3,
}

impl Guard {
    /// Points over the box's middle sheet, in the bone's space: enough to test a shield against a body.
    fn sheet(&self) -> Vec<Vec3> {
        let size = self.max - self.min;
        let thin = (0..3).min_by(|&a, &b| size[a].total_cmp(&size[b])).unwrap_or(0);
        let (u, v) = ((thin + 1) % 3, (thin + 2) % 3);
        let mut out = Vec::new();
        for i in 0..=6 {
            for j in 0..=6 {
                let mut p = (self.min + self.max) * 0.5;
                p[u] = self.min[u] + size[u] * i as f32 / 6.0;
                p[v] = self.min[v] + size[v] * j as f32 / 6.0;
                out.push(self.local.transform_point3(p));
            }
        }
        out
    }
}

/// What takes up room besides the weapon: the body's real thickness, and other things it holds.
#[derive(Debug, Clone, Default)]
pub struct Solids {
    pub body: Vec<Guard>,
    pub held: Vec<Guard>,
}

impl Solids {
    /// Boxes around the mesh of each main bone, armour included. Capes and loose cloth are left out.
    pub fn from_model(model: &crate::mesh::Model) -> Self {
        let skel = &model.skeleton;
        const ROLES: &[&str] = &[
            "Hips", "Spine", "Chest", "UpperChest", "Neck", "Head", "UpperArm_L", "LowerArm_L", "Hand_L", "UpperArm_R",
            "LowerArm_R", "Hand_R", "UpperLeg_L", "LowerLeg_L", "Foot_L", "UpperLeg_R", "LowerLeg_R", "Foot_R",
        ];
        let find = |roles: &[&str]| -> Vec<usize> { roles.iter().filter_map(|r| bone_for_role(skel, r)).collect() };
        let (main, hands) = (find(ROLES), find(&["Hand_L", "Hand_R"]));
        // Twist bones and fingers count as the limb they belong to; anything else hanging there does not.
        let owner = |b: usize| -> Option<usize> {
            let mut cur = b;
            while !main.contains(&cur) {
                cur = skel.bones[cur].parent?;
            }
            (cur == b || hands.contains(&cur) || skel.bones[b].name.to_lowercase().contains("twist")).then_some(cur)
        };
        let owners: Vec<Option<usize>> = (0..skel.bones.len()).map(owner).collect();
        let mut points: std::collections::BTreeMap<usize, Vec<Vec3>> = Default::default();
        for v in model.primitives.iter().flat_map(|p| &p.vertices) {
            let k = (0..4).max_by(|&a, &b| v.weights[a].total_cmp(&v.weights[b])).unwrap_or(0);
            if let Some(Some(b)) = owners.get(v.joints[k] as usize) {
                points.entry(*b).or_default().push(skel.bones[*b].inverse_bind.transform_point3(Vec3::from(v.position)));
            }
        }
        let body = points
            .into_iter()
            .filter(|(_, p)| p.len() >= 20)
            .map(|(bone, p)| {
                // The outer few percent are spikes, straps and hanging cloth.
                let side = |c: usize| {
                    let mut x: Vec<f32> = p.iter().map(|p| p[c]).collect();
                    x.sort_by(f32::total_cmp);
                    let last = (x.len() - 1) as f32;
                    (x[(0.07 * last) as usize], x[(0.93 * last) as usize])
                };
                let (x, y, z) = (side(0), side(1), side(2));
                Guard { bone, local: Mat4::IDENTITY, min: Vec3::new(x.0, y.0, z.0), max: Vec3::new(x.1, y.1, z.1) }
            })
            .collect();
        Self { body, held: Vec::new() }
    }
}

fn serialize_edge_off<S: serde::Serializer>(off: &Option<f32>, serializer: S) -> Result<S::Ok, S::Error> {
    serde::Serialize::serialize(&off.map(|v| (v as f64 * 100.0).round() / 100.0), serializer)
}

#[derive(Debug, Default, serde::Serialize)]
pub struct ComposeReport {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub two_handed: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rise: Option<Value>,
    /// Things that came out differently from the plan or will look wrong, with the time.
    pub warnings: Vec<String>,
    /// Excess penetration on the sampled butt-to-tip line. Same thresholds
    /// and start-pose allowance as the human-readable collision warnings.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub weapon_clashes: Vec<Value>,
    /// Largest angle between hand and forearm, compared with the start pose.
    pub wrist_bend_deg: f32,
    /// Right-hand twist relative to the forearm after all grip adjustments.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wrist_roll: Option<Value>,
    /// Peak right elbow flexion change after both hand placement passes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub elbow_peak: Option<Value>,
    pub lowest_weapon_point: f32,
    /// With a blade: how far its edge is off the way it travels at measured impact. 0 cuts, 90 slaps.
    #[serde(skip_serializing_if = "Option::is_none", serialize_with = "serialize_edge_off")]
    pub edge_off_deg: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cut_edge_used: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub weapon_double_edged: Option<bool>,
    /// The same problems as one number, for an automatic search. 0 is clean.
    #[serde(skip)]
    pub penalty: f32,
    /// The start pose in the plan's own terms, to plan steps and reaches from.
    pub start_pose: Value,
    /// With `body_limits` on: what a human body still could not do in the finished motion.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body: Option<Value>,
    /// With `target`: when the weapon's striking end came nearest the enemy, and how near.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub strike: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timing_plan_check: Option<Value>,
    /// Maximum additional toe-pivot lift (left, right). Null if the sole was unavailable.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sole_lift: Option<[Option<f32>; 2]>,
}

type Keys<const N: usize> = Vec<(f32, [f32; N])>;

/// Compare the actual key time, tolerating floating point round-off at
/// either boundary without extending the requested interval to a full frame.
fn in_strike_window(time: f32, at: f32, half: f32) -> bool {
    (time - at).abs() <= half + 2.0 * f32::EPSILON * at.max(1.0)
}

struct Step {
    right: bool,
    lift: f32,
    plant: f32,
    to: Vec3,
    turn: f32,
    height: f32,
    /// A retreating foot clears the floor then puts down the ball first.
    return_roll: bool,
    /// Sideways bulge of the path at its middle, to swing around the other leg.
    via: Vec3,
}

// Compare authored keys before overlap, IK and weapon inertia shift the observed beats.
fn timing_plan_check(steps: &[Step], hand: &HandPath, hit: f32, explicit: bool) -> Value {
    use serde_json::json;
    let at_hit = hand.at(hit);
    let distance = |k: &(f32, [f32; 3])| at_hit.distance(Vec3::from_array(k.1));
    let before = hand.keys.iter().take_while(|k| k.0 < hit).filter(|k| distance(k) > 0.001);
    // A hold has two keys: brake at the first and launch at the last.
    let apex = before.clone().min_by(|a, b| distance(b).total_cmp(&distance(a)));
    let launch = apex.and_then(|a| before.skip_while(|k| k.0 < a.0).take_while(|k| k.1 == a.1).last());
    let round = |t: f32| (f64::from(t) * 1000.0).round() / 1000.0;
    let foot = |s: &Step| if s.right { "right" } else { "left" };
    let hit = round(hit);
    let apex = apex.map(|k| round(k.0));
    let launch = launch.map(|k| round(k.0));
    let attack = steps.iter().rposition(|s| crate::intent::is_attack_step(round(s.lift), round(s.plant), apex.unwrap_or(0.0), hit));
    let prep = apex.and_then(|at| steps.iter().enumerate()
        .filter(|(i, s)| Some(*i) != attack && round(s.plant) < hit)
        .min_by(|(_, a), (_, b)| (round(a.plant) - at).abs().total_cmp(&(round(b.plant) - at).abs())).map(|(i, _)| i));
    let mut notes = Vec::new();
    let mut compare = |i: usize, field: &str, t: f64, event: &str, at: f64| {
        let delta = (t - at) * 1000.0;
        if delta.abs() > 50.0001 {
            let adjust = if delta < 0.0 { "늦추세요" } else { "앞당기세요" };
            notes.push(format!("{} 발 {field}가 {event}와 {delta:+.0}ms 차이 납니다. {at:.3}초 근처로 {adjust}", foot(&steps[i])));
        }
    };
    if let Some(i) = attack {
        if let Some(t) = launch {
            compare(i, "lift", round(steps[i].lift), "손 출발", t);
        }
        compare(i, "plant", round(steps[i].plant), "타격", hit);
    }
    if let (Some(i), Some(t)) = (prep, apex) {
        compare(i, "plant", round(steps[i].plant), "감기 끝", t);
    }
    let planned_steps: Vec<_> = steps.iter().map(|s| json!({"foot": foot(s), "lift": round(s.lift), "plant": round(s.plant)})).collect();
    json!({ "planned_steps": planned_steps, "windup_apex_s": apex, "hand_launch_s": launch, "strike_s": hit, "strike_source": if explicit { "plan" } else { "observed" }, "notes": notes })
}

struct Pivot {
    right: bool,
    from: f32,
    until: f32,
    turn: f32,
    heel_deg: f32,
}

// ---- reading the plan ----------------------------------------------------------------------

const FIELDS: &[&str] = &[
    "name", "duration", "fps", "start_time", "weapon_end", "pelvis", "weight", "hips", "chest", "look", "hand",
    "weapon", "cut_edge", "offhand", "elbow", "steps", "pivots", "root_motion", "overlap", "life", "heft", "end",
    "aim", "body_limits", "target", "strike", "two_handed", "hand_arc", "offhand_arc", "rhythm", "track_knees", "sole_contact", "rise",
];

fn num(v: &Value, what: &str) -> Result<f32, String> {
    v.as_f64().map(|x| x as f32).ok_or_else(|| format!("{what}: 숫자가 필요합니다. 받은 값: {v}"))
}

/// `[[time, a, b, ...], [time, "start"], ...]`; "start" is the value in the start pose, "end" in the final one.
fn read_keys<const N: usize>(plan: &Value, field: &str, start: [f32; N], end: [f32; N], duration: f32) -> Result<Keys<N>, String> {
    read_keys_at(plan, field, start, end, None, duration)
}

type KeyAt<'a, const N: usize> = Option<&'a dyn Fn(f32) -> [f32; N]>;

/// As `read_keys`, with what a `[time, "target"]` key stands for at its time.
fn read_keys_at<const N: usize>(plan: &Value, field: &str, start: [f32; N], end: [f32; N], target: KeyAt<N>, duration: f32) -> Result<Keys<N>, String> {
    let mut out: Keys<N> = Vec::new();
    for k in plan[field].as_array().into_iter().flatten() {
        let a = k.as_array().ok_or_else(|| format!("{field}: 키는 [시간, 값...] 배열입니다."))?;
        let t = num(a.first().unwrap_or(&Value::Null), field)?;
        let word = a.get(1).and_then(Value::as_str);
        let v = if word == Some("start") {
            start
        } else if word == Some("end") {
            end
        } else if word == Some("target") {
            target.ok_or_else(|| format!("{field}: \"target\" 키는 plan에 target(적의 자리)이 있을 때 look에서만 쓸 수 있습니다."))?(t)
        } else {
            if a.len() != N + 1 {
                return Err(format!("{field}: 키마다 [시간 + 값 {N}개]가 필요합니다. 받은 값: {k}"));
            }
            let mut v = [0.0; N];
            for i in 0..N {
                v[i] = num(&a[i + 1], field)?;
            }
            v
        };
        if out.last().is_some_and(|p| t <= p.0) {
            return Err(format!("{field}: 키 시간은 앞에서 뒤로 커져야 합니다({t})."));
        }
        if t > duration + 1e-3 {
            return Err(format!("{field}: {t}초 키가 길이 {duration}초를 넘습니다."));
        }
        out.push((t, v));
    }
    if out.first().is_none_or(|k| k.0 > 1e-4) {
        out.insert(0, (0.0, start));
    }
    Ok(out)
}

fn read_foot(v: &Value, what: &str) -> Result<bool, String> {
    match v["foot"].as_str() {
        Some("right" | "r") => Ok(true),
        Some("left" | "l") => Ok(false),
        _ => Err(format!("{what}: foot는 left 또는 right입니다.")),
    }
}

// ---- curves --------------------------------------------------------------------------------

/// Cubic through the keys. Where a value turns back, an ordinary ease would stop dead; here it
/// keeps a little of the slower side's speed, so a held pose still drifts.
fn curve<const N: usize>(keys: &Keys<N>, t: f32) -> [f32; N] {
    let n = keys.len();
    if n == 1 || t <= keys[0].0 {
        return keys[0].1;
    }
    if t >= keys[n - 1].0 {
        return keys[n - 1].1;
    }
    let i = keys.partition_point(|k| k.0 <= t) - 1;
    let h = keys[i + 1].0 - keys[i].0;
    let s = (t - keys[i].0) / h;
    let (s2, s3) = (s * s, s * s * s);
    let mut out = [0.0; N];
    for c in 0..N {
        let slope = |a: usize| (keys[a + 1].1[c] - keys[a].1[c]) / (keys[a + 1].0 - keys[a].0);
        let tangent = |k: usize| {
            if k == 0 || k == n - 1 {
                return 0.0;
            }
            let (d0, d1) = (slope(k - 1), slope(k));
            if d0 * d1 > 0.0 {
                let (h0, h1) = (keys[k].0 - keys[k - 1].0, keys[k + 1].0 - keys[k].0);
                let (w1, w2) = (2.0 * h1 + h0, h1 + 2.0 * h0);
                (w1 + w2) / (w1 / d0 + w2 / d1)
            } else if d0.abs() < d1.abs() {
                0.3 * d0
            } else {
                0.3 * d1
            }
        };
        out[c] = (2.0 * s3 - 3.0 * s2 + 1.0) * keys[i].1[c]
            + (s3 - 2.0 * s2 + s) * h * tangent(i)
            + (-2.0 * s3 + 3.0 * s2) * keys[i + 1].1[c]
            + (s3 - s2) * h * tangent(i + 1);
    }
    out
}

/// A straight chord between two outstretched poses can pull the hand almost
/// into the shoulder. For a swing, interpolate direction on the unit sphere
/// and extension separately. The old Cartesian path stays available for jabs.
struct HandPath {
    keys: Keys<3>,
    arc: Option<Vec<ArcKey>>,
}

struct ArcKey {
    dir: Vec3,
    radius: f32,
    // Angular velocity in the tangent plane (radians per second).
    velocity: Vec3,
    radial_speed: f32,
}

impl ArcKey {
    fn control(&self, dt: f32) -> Vec3 {
        let v = self.velocity * dt;
        let (sin, cos) = v.length().sin_cos();
        self.dir * cos + v.normalize_or_zero() * sin
    }
}

impl HandPath {
    fn new(keys: Keys<3>, arc: &Value, name: &str) -> Result<Self, String> {
        match arc {
            Value::Null | Value::Bool(false) => return Ok(Self { keys, arc: None }),
            Value::Bool(true) => {}
            _ => return Err(format!("{name}_arc는 true 또는 false입니다.")),
        }
        let mut points = Vec::with_capacity(keys.len());
        for &(time, xyz) in &keys {
            let v = Vec3::from_array(xyz);
            let dir = v.try_normalize().ok_or_else(|| format!("{name}: {time:.3}초 손이 어깨와 겹칩니다. 호를 그릴 방향을 정해 주세요."))?;
            if points.last().is_some_and(|p: &ArcKey| p.dir.dot(dir) < -0.99) {
                return Err(format!("{name}: {time:.3}초 직전 두 방향이 반대입니다. 사이에 손이 지날 위치를 한 번 더 넣어 주세요."));
            }
            points.push(ArcKey { dir, radius: v.length(), velocity: Vec3::ZERO, radial_speed: 0.0 });
        }
        for i in 1..points.len().saturating_sub(1) {
            let (a, b, c) = (&points[i - 1], &points[i], &points[i + 1]);
            let (prev, next) = (keys[i].0 - keys[i - 1].0, keys[i + 1].0 - keys[i].0);
            // Two equal keys hold still. A reversal stops just the component
            // that turns back. Limit the handles on either side of a short beat.
            let tangent = |to: Vec3| (to - b.dir * to.dot(b.dir)).normalize_or_zero() * b.dir.angle_between(to);
            let incoming = -tangent(a.dir) / prev;
            let outgoing = tangent(c.dir) / next;
            let speed = incoming.length().min(outgoing.length());
            let velocity = (incoming.normalize_or_zero() + outgoing.normalize_or_zero()) * (0.5 * speed);
            let r0 = (b.radius - a.radius) / prev;
            let r1 = (c.radius - b.radius) / next;
            points[i].radial_speed = if r0 * r1 > 0.0 { 2.0 * r0 * r1 / (r0 + r1) } else { 0.0 };
            points[i].velocity = velocity;
        }
        Ok(Self { keys, arc: Some(points) })
    }

    fn at(&self, t: f32) -> Vec3 {
        let Some(points) = &self.arc else { return Vec3::from_array(curve(&self.keys, t)) };
        let j = self.keys.partition_point(|k| k.0 <= t);
        if j == 0 || j == points.len() || t == self.keys[j - 1].0 {
            return Vec3::from_array(self.keys[j.saturating_sub(1)].1);
        }
        let (a, b) = (&points[j - 1], &points[j]);
        let dt = self.keys[j].0 - self.keys[j - 1].0;
        let u = (t - self.keys[j - 1].0) / dt;
        // Spherical cubic Bezier. Matching endpoint derivatives avoid a
        // little stop at every intermediate pose, even with uneven key spacing.
        let (p, q) = (a.control(dt / 3.0), b.control(-dt / 3.0));
        let mid = p.slerp(q, u);
        let left = a.dir.slerp(p, u).slerp(mid, u);
        let right = mid.slerp(q.slerp(b.dir, u), u);
        let radius = a.radius + (b.radius - a.radius) * smoothstep(u)
            + dt * u * (1.0 - u) * ((1.0 - u) * a.radial_speed - u * b.radial_speed);
        left.slerp(right, u).normalize_or(a.dir) * radius
    }
}

pub(crate) fn smoothstep(x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

/// Gaussian smoothing over frames. Mirrored through the end points, so the first and last values stay exact.
pub(crate) fn blur(x: &[f32], sigma: f32) -> Vec<f32> {
    let r = (3.0 * sigma).ceil() as isize;
    let w: Vec<f32> = (-r..=r).map(|i| (-0.5 * (i as f32 / sigma).powi(2)).exp()).collect();
    let sum: f32 = w.iter().sum();
    let last = x.len() as isize - 1;
    let at = |i: isize| {
        if i < 0 {
            2.0 * x[0] - x[(-i).min(last) as usize]
        } else if i > last {
            2.0 * x[last as usize] - x[(2 * last - i).max(0) as usize]
        } else {
            x[i as usize]
        }
    };
    (0..=last)
        .map(|i| w.iter().enumerate().map(|(k, w)| w * at(i + k as isize - r)).sum::<f32>() / sum)
        .collect()
}

fn second_difference(x: &[f32], fps: f32) -> Vec<f32> {
    let n = x.len();
    (0..n)
        .map(|i| if i == 0 || i + 1 == n { 0.0 } else { (x[i + 1] - 2.0 * x[i] + x[i - 1]) * fps * fps })
        .collect()
}

/// How a loosely held part swings when what carries it accelerates: a damped spring pushed the
/// other way. It lags when the body starts, overshoots when it stops, and rests at zero.
/// `give` is the offset per unit of steady acceleration.
fn drag(accel: &[f32], fps: f32, hz: f32, damping: f32, give: f32, limit: f32) -> Vec<f32> {
    let w = TAU * hz;
    let (mut x, mut v) = (0.0_f32, 0.0_f32);
    let dt = 1.0 / (fps * 8.0);
    accel
        .iter()
        .map(|a| {
            for _ in 0..8 {
                v += (-w * w * (x + give * a) - 2.0 * damping * w * v) * dt;
                x += v * dt;
            }
            // Soft limit keeps a violent swing from bending a joint too far.
            limit * (x / limit).tanh()
        })
        .collect()
}

/// Slow, never repeating drift: the small corrections of a body that is alive. Deterministic.
fn life(i: usize, fps: f32, channel: usize) -> f32 {
    let t = i as f32 / fps;
    let p = channel as f32 * 2.399;
    0.5 * (TAU * 0.43 * t + p).sin() + 0.3 * (TAU * 0.97 * t + 1.7 * p).sin() + 0.2 * (TAU * 1.71 * t + 2.9 * p).sin()
}

// ---- geometry ------------------------------------------------------------------------------

/// The look that puts the head on `to`, turned the short way round from where the chest faces
/// (both from where the head faced at the start). Straight behind the chest is as near one way as
/// the other: then the angle goes as written.
fn look_round(to: f32, chest: f32) -> f32 {
    let turns = (chest - to) / 360.0;
    let turns = if (turns.fract().abs() - 0.5).abs() < 0.01 { turns.trunc() } else { turns.round() };
    to + 360.0 * turns
}

/// Turn to the right by `turn`, then lean forward and to the right as seen after the turn.
pub(crate) fn body_delta(facing0: f32, turn: f32, lean: f32, tilt: f32) -> Quat {
    let a = (facing0 + turn).to_radians();
    let forward = Vec3::new(-a.sin(), 0.0, a.cos());
    let left = Vec3::Y.cross(forward);
    Quat::from_axis_angle(left, lean.to_radians())
        * Quat::from_axis_angle(forward, tilt.to_radians())
        * Quat::from_rotation_y(-turn.to_radians())
}

fn flat(v: Vec3) -> Vec3 {
    Vec3::new(v.x, 0.0, v.z)
}

pub(crate) struct Wrist {
    hand: usize,
    fore: usize,
    still: Quat,
    axis: Vec3,
}

impl Wrist {
    pub(crate) fn bind(skel: &Skeleton, rest: &[Mat4], hand: usize) -> Option<Self> {
        let fore = crate::ik::find_non_twist_parent(skel, hand)?;
        let still = rotation(&rest[hand]).inverse() * rotation(&rest[fore]);
        let along = position(&rest[hand]) - position(&rest[fore]);
        let axis = rest[hand].inverse().transform_vector3(along).normalize_or(Vec3::Y);
        Some(Self { hand, fore, still, axis })
    }

    pub(crate) fn roll(&self, world: &[Mat4]) -> f32 {
        let q = self.still * rotation(&world[self.fore]).inverse() * rotation(&world[self.hand]);
        crate::twist::signed_twist(q, self.axis).to_degrees()
    }
}

fn rotation(m: &Mat4) -> Quat {
    m.to_scale_rotation_translation().1
}

fn position(m: &Mat4) -> Vec3 {
    m.w_axis.truncate()
}

struct Leg {
    thigh: usize,
    calf: usize,
    foot: usize,
    ball: usize,
}

struct Arm {
    upper: usize,
    lower: usize,
    hand: usize,
    twists: Vec<crate::twist::TwistBinding>,
}

struct FootFrame {
    /// Where the ball of the foot is, its turn, and how far the heel is up (degrees, negative = toes up).
    ball: Vec3,
    turn: f32,
    heel: f32,
    airborne: bool,
}

pub fn compose(
    skel: &Skeleton,
    start: &[Transform],
    weapon: Option<Weapon>,
    solids: &Solids,
    plan: &Value,
) -> Result<(Clip, ComposeReport), String> {
    compose_with_soles(skel, start, weapon, solids, None, plan)
}

#[allow(clippy::too_many_lines)]
pub(crate) fn compose_with_soles(
    skel: &Skeleton,
    start: &[Transform],
    weapon: Option<Weapon>,
    solids: &Solids,
    soles: Option<&Soles>,
    plan: &Value,
) -> Result<(Clip, ComposeReport), String> {
    let map = plan.as_object().ok_or("plan은 객체여야 합니다.")?;
    if let Some(k) = map.keys().find(|k| !FIELDS.contains(&k.as_str())) {
        return Err(format!("plan에 모르는 항목이 있습니다: {k}. 쓸 수 있는 항목: {}", FIELDS.join(", ")));
    }
    let duration = num(&plan["duration"], "duration")?;
    if !(0.3..=30.0).contains(&duration) {
        return Err("duration은 0.3~30초입니다.".to_string());
    }
    let fps = plan["fps"].as_f64().unwrap_or(60.0).clamp(10.0, 120.0) as f32;
    let frames = (duration * fps).round() as usize + 1;
    let rhythm = crate::attack::Rhythm::read(&plan["rhythm"], duration)?;
    let rise = rise::Rise::parse(&plan["rise"], duration, fps)?;
    let overlap = plan["overlap"].as_f64().unwrap_or(1.0).clamp(0.0, 3.0) as f32;
    let alive = plan["life"].as_f64().unwrap_or(1.0).clamp(0.0, 3.0) as f32;
    let heft = plan["heft"].as_f64().unwrap_or(1.0).clamp(0.0, 3.0) as f32;
    // Off unless asked for: the motion is then held to what a human body can do.
    let body = match &plan["body_limits"] {
        Value::Null | Value::Bool(false) => None,
        Value::Bool(true) => Some(BodyLimits::default()),
        over => Some(BodyLimits::with_overrides(over)?),
    };
    let human = body.as_ref().map(|lim| Body::bind(skel, weapon, lim)).transpose()?;
    let mut report = ComposeReport { lowest_weapon_point: f32::MAX, ..Default::default() };

    // ---- the body in its start pose
    let need = |role: &str| bone_for_role(skel, role).ok_or_else(|| format!("사람형 본을 찾을 수 없습니다: {role}"));
    let (pelvis, neck, head) = (need("Hips")?, need("Neck")?, need("Head")?);
    let chain = |from: usize, until: usize| -> Vec<usize> {
        let mut v = Vec::new();
        let mut cur = Some(from);
        while let Some(b) = cur.filter(|&b| b != until) {
            v.push(b);
            cur = skel.bones[b].parent;
        }
        v.reverse();
        v
    };
    let spine = chain(skel.bones[neck].parent.ok_or("목에 부모 본이 없습니다.")?, pelvis);
    let neck_chain = chain(head, skel.bones[neck].parent.unwrap_or(pelvis));
    if spine.is_empty() {
        return Err("척추 본을 찾을 수 없습니다.".to_string());
    }
    let chest = *spine.last().unwrap_or(&pelvis);
    // Once a vertebra has its own policy the editor measures that chain
    // per bone. Do not constrain it a second time as a single joint.
    let limiter = body.as_ref().map(|lim| crate::anatomy::Limiter::with_policy(skel, weapon, lim.clone()));
    let split_spine = limiter.as_ref().is_some_and(|l| l.has_override(skel, &spine));
    let split_neck = limiter.as_ref().is_some_and(|l| l.has_override(skel, &neck_chain));
    let w0 = skel.compute_world_matrices(start);
    let leg = |s: &str| -> Result<Leg, String> {
        let foot = need(&format!("Foot_{s}"))?;
        Ok(Leg {
            thigh: need(&format!("UpperLeg_{s}"))?,
            calf: need(&format!("LowerLeg_{s}"))?,
            foot,
            ball: bone_for_role(skel, &format!("Toe_{s}")).unwrap_or(foot),
        })
    };
    let arm = |s: &str| -> Result<Arm, String> {
        let (lower, hand) = (need(&format!("LowerArm_{s}"))?, need(&format!("Hand_{s}"))?);
        let twists = crate::twist::detect_twist_bindings(skel).into_iter().filter(|b| b.driver_bone == hand).collect();
        Ok(Arm { upper: need(&format!("UpperArm_{s}"))?, lower, hand, twists })
    };
    let legs = [leg("L")?, leg("R")?];
    let arms = [arm("L")?, arm("R")?];
    let upper_rig = crate::upper_body::Rig::new(skel).ok();
    let p0 = |b: usize| position(&w0[b]);
    let leg_lengths = legs.each_ref().map(|l| p0(l.thigh).distance(p0(l.calf)) + p0(l.calf).distance(p0(l.foot)));
    let leg_len = leg_lengths[0];
    let floor0 = p0(legs[0].ball).y.min(p0(legs[1].ball).y);

    // Forward of the rig at rest; a person facing it has their right hand on `right`.
    let rest_forward = crate::pose_tools::character_forward(skel, &skel.rest_pose());
    let right_dir = rest_forward.cross(Vec3::Y);
    let rest_world = skel.compute_world_matrices(&skel.rest_pose());
    let counter = if rhythm.as_ref().is_some_and(|r| r.coupled_grip)
        && weapon.is_some_and(|w| w.bone == arms[1].hand)
        && plan["two_handed"].is_null()
    {
        let a = &arms[0];
        crate::attack_arm::Hinge::bind(&w0, &rest_world, [a.upper, a.lower, a.hand], -rest_forward, -rest_forward)
    } else {
        None
    };
    let to_world = |v: [f32; 3]| right_dir * v[0] + Vec3::Y * v[1] + rest_forward * v[2];
    let facing_of = |right_side: Vec3| {
        let f = Vec3::Y.cross(right_side);
        (-f.x).atan2(f.z).to_degrees()
    };
    let hips0 = facing_of(p0(legs[1].thigh) - p0(legs[0].thigh));
    let chest0 = facing_of(p0(arms[1].upper) - p0(arms[0].upper));
    // The chest's own right, up, forward axes in the start pose.
    let chest_axes = |yaw: f32| {
        let a = yaw.to_radians();
        let f = Vec3::new(-a.sin(), 0.0, a.cos());
        Mat3::from_cols(f.cross(Vec3::Y), Vec3::Y, f)
    };
    let axes0 = chest_axes(chest0);
    let in_chest = |v: Vec3| (axes0.transpose() * v).to_array();
    let hand0 = [0, 1].map(|s: usize| in_chest(p0(arms[s].hand) - p0(arms[s].upper)));
    let elbow0 = [0, 1].map(|s: usize| p0(arms[s].lower) - p0(arms[s].upper));

    let use_butt = match plan["weapon_end"].as_str() {
        None | Some("tip") => false,
        Some("butt") => true,
        Some(o) => return Err(format!("weapon_end는 tip 또는 butt입니다: {o}")),
    };
    let cut_edge = cut_edge_mode(&plan["cut_edge"])?;
    if let Some(w) = weapon.filter(|w| w.edge.is_some()) {
        report.weapon_double_edged = Some(w.double_edged);
        if !use_butt && !w.double_edged && cut_edge == "inner" {
            report.warnings.push("외날 무기의 안쪽은 칼등입니다. cut_edge를 outer로 바꾸세요.".into());
        }
    }
    // Direction from the grip side to the end that strikes, in the hand's space.
    let blade = weapon.map(|w| if use_butt { (w.butt - w.tip).normalize_or(Vec3::Y) } else { (w.tip - w.butt).normalize_or(Vec3::Y) });
    let front = (-rest_forward.x).atan2(rest_forward.z).to_degrees();
    // A swing is planned around the chest; a thrust has to stay on the enemy while the chest turns.
    let from_shoulder = plan["aim"] == "shoulder";
    let from_front = match plan["aim"].as_str() {
        None | Some("chest") => false,
        Some("front" | "shoulder") => true,
        Some(o) => return Err(format!("aim은 chest, front 또는 shoulder입니다: {o}")),
    };
    let (weapon0, weapon1) = match (weapon, blade) {
        (Some(w), Some(b)) => {
            let d = rotation(&w0[w.bone]) * b;
            let az = (-d.x).atan2(d.z).to_degrees() - if from_front { front } else { chest0 };
            let el = d.y.clamp(-1.0, 1.0).asin().to_degrees();
            // Same direction, counted the way the plan's nearest numbers do.
            let keys: Vec<f32> = plan["weapon"].as_array().into_iter().flatten().filter_map(|k| k[1].as_f64().map(|x| x as f32)).collect();
            let near = |k: Option<&f32>| [k.map_or(az, |k| az + ((k - az) / 360.0).round() * 360.0), el];
            let mut last = near(keys.last());
            if from_front {
                last[0] += plan["end"]["turn"].as_f64().unwrap_or(0.0) as f32;
            }
            (near(keys.first()), last)
        }
        _ => ([0.0; 2], [0.0; 2]),
    };

    // Where the head faces at the start, against the rig's front: it need not be where the chest does.
    let faces = {
        let rest = skel.compute_world_matrices(&skel.rest_pose());
        wrap(azimuth(rotation(&w0[head]) * rotation(&rest[head]).inverse() * rest_forward) - front)
    };
    let round2 = |x: f32| (100.0 * x as f64).round() / 100.0;
    let ground = |v: Vec3| [round2(v.dot(right_dir)), round2(v.dot(rest_forward))];
    let arm_len = p0(arms[1].upper).distance(p0(arms[1].lower)) + p0(arms[1].lower).distance(p0(arms[1].hand));
    report.start_pose = serde_json::json!({
        "leg_length": round2(leg_len),
        "arm_length": round2(arm_len),
        "pelvis_height": round2(p0(pelvis).y - floor0),
        "left_foot_from_pelvis": ground(p0(legs[0].ball) - p0(pelvis)),
        "right_foot_from_pelvis": ground(p0(legs[1].ball) - p0(pelvis)),
        "hips_facing": (hips0 - front).round(),
        "chest_facing": (chest0 - front).round(),
        "head_facing": faces.round(),
        "hand": hand0[1].map(round2),
        "hand_from_front": (chest_axes(front).transpose() * (p0(arms[1].hand) - (p0(arms[0].upper) + p0(arms[1].upper)) * 0.5)).to_array().map(round2),
        "offhand": hand0[0].map(round2),
        "weapon": weapon0.map(f32::round),
        "blade_edge": weapon.and_then(|w| w.edge),
        "double_edged": report.weapon_double_edged,
        "grip_edge_side": weapon.and_then(|w| w.grip_edge_side(skel)),
    });

    // ---- where the clip ends: the start pose, turned about the root and moved
    let root = chain(pelvis, usize::MAX).into_iter().rev().nth(1).unwrap_or(pelvis);
    let end = &plan["end"];
    let end_turn = end["turn"].as_f64().unwrap_or(0.0) as f32;
    let end_move = match end["move"].as_array() {
        None => Vec3::ZERO,
        Some(a) if a.len() == 2 => to_world([num(&a[0], "end.move")?, 0.0, num(&a[1], "end.move")?]),
        Some(_) => return Err("end: move는 [오른쪽, 앞] 2개입니다.".to_string()),
    };
    let end_of = |p: Vec3| p0(root) + Quat::from_rotation_y(-end_turn.to_radians()) * (p - p0(root)) + end_move;

    // ---- the plan
    let turned = [end_turn, 0.0, 0.0];
    let k_pelvis = read_keys(plan, "pelvis", [0.0; 3], [0.0; 3], duration)?;
    let k_hips = read_keys(plan, "hips", [0.0; 3], turned, duration)?;
    let k_chest = read_keys(plan, "chest", [0.0; 3], turned, duration)?;
    // Where the enemy stands, if the plan says. The head is turned to it from however it is turned
    // at the start, the short way round from where the chest faces at that moment: over the near
    // shoulder while winding up, then round with the body.
    // shortcut: aimed from where the character starts, good while it stays or steps toward the
    // enemy; aim it frame by frame if a motion ever circles one.
    let target = Target::read(&plan["target"])?;
    let look_at = target.map(|t| {
        let drop = 0.5 * (t.height[0] + t.height[1]) - (p0(head).y - floor0);
        let k_chest = &k_chest;
        // A guard stance can hold the chest well off where the head looks, so the chest is taken
        // by where it faces, not by how far it has turned.
        let chest_ahead = wrap(chest0 - front) - faces;
        move |at: f32| [look_round(t.angle - faces, curve(k_chest, at)[0] + chest_ahead), drop.atan2(t.distance.max(0.1)).to_degrees()]
    });
    let strike = match &plan["strike"] {
        Value::Null => None,
        v => {
            let at = v.as_f64().or_else(|| v["time"].as_f64()).ok_or("strike는 맞히는 시각(초) 또는 {time, window}입니다.")? as f32;
            if target.is_none() || !(0.0..=duration).contains(&at) {
                return Err("strike는 plan에 target이 있고 시각이 동작 길이 안에 있어야 합니다.".to_string());
            }
            Some((at, v["window"].as_f64().unwrap_or(0.1).clamp(0.02, 1.0) as f32))
        }
    };
    let k_look = read_keys_at(plan, "look", [0.0; 2], [end_turn, 0.0], look_at.as_ref().map(|f| f as &dyn Fn(f32) -> [f32; 2]), duration)?;
    // With aim "front" the hand is planned from between the shoulders along the line to the enemy, so a
    // thrust stays straight while the chest turns under it.
    let front_axes = chest_axes(front);
    // World-facing shoulder space keeps a planned extension independent
    // of shoulder width while the torso turns under the arm.
    let origin = if from_shoulder { p0(arms[1].upper) } else { (p0(arms[0].upper) + p0(arms[1].upper)) * 0.5 };
    let hand_ends = if from_front {
        let v = p0(arms[1].hand) - origin;
        [v, Quat::from_rotation_y(-end_turn.to_radians()) * v].map(|v| (front_axes.transpose() * v).to_array())
    } else {
        [hand0[1]; 2]
    };
    if from_front && !from_shoulder && plan["hand_arc"] == true {
        return Err("aim: front는 양 어깨 사이를 기준으로 곧게 뻗습니다. hand_arc를 끄거나 aim을 chest로 바꿔 주세요.".into());
    }
    let k_hand = HandPath::new(read_keys(plan, "hand", hand_ends[0], hand_ends[1], duration)?, &plan["hand_arc"], "hand")?;
    let k_off = HandPath::new(read_keys(plan, "offhand", hand0[0], hand0[0], duration)?, &plan["offhand_arc"], "offhand")?;
    let k_weapon = read_keys(plan, "weapon", weapon0, weapon1, duration)?;
    let k_elbow = read_keys(plan, "elbow", [0.0; 3], [0.0; 3], duration)?;
    let (fl, fr) = (flat(p0(legs[0].foot)), flat(p0(legs[1].foot)));
    let w_start = {
        let d = fr - fl;
        ((flat(p0(pelvis)) - fl).dot(d) / d.length_squared().max(1e-6)).clamp(0.0, 1.0)
    };
    let k_weight = read_keys(plan, "weight", [w_start], [w_start], duration)?;

    let mut steps = Vec::new();
    for s in plan["steps"].as_array().into_iter().flatten() {
        let right = read_foot(s, "steps")?;
        let home = s["to"].as_str() == Some("end");
        let pair = |k: &str| -> Result<Vec3, String> {
            let a = s[k].as_array().filter(|a| a.len() == 2);
            let a = a.ok_or_else(|| format!("steps: {k}는 [오른쪽, 앞] 2개입니다(그 발의 시작 위치 기준). 마지막 걸음의 to는 \"end\"도 됩니다."))?;
            Ok(to_world([num(&a[0], "steps")?, 0.0, num(&a[1], "steps")?]))
        };
        let ball0 = p0(legs[right as usize].ball);
        let step = Step {
            right,
            lift: num(&s["lift"], "steps.lift")?,
            plant: num(&s["plant"], "steps.plant")?,
            to: if home { end_of(ball0) - ball0 } else { pair("to")? },
            turn: if home { end_turn } else { s["turn"].as_f64().unwrap_or(0.0) as f32 },
            height: s["height"].as_f64().unwrap_or(0.13) as f32,
            return_roll: match s.get("roll") {
                None | Some(Value::Null) => false,
                Some(v) if v == "forward" => false,
                Some(v) if v == "return" => true,
                _ => return Err("steps.roll은 forward(뒤꿈치부터) 또는 return(앞꿈치부터)입니다.".into()),
            },
            via: if s["via"].is_null() { Vec3::ZERO } else { pair("via")? },
        };
        if step.plant - step.lift < 0.08 || step.plant > duration + 1e-3 {
            return Err(format!("steps: {}~{}초 걸음이 너무 짧거나 길이를 넘습니다.", step.lift, step.plant));
        }
        steps.push(step);
    }
    steps.sort_by(|a, b| a.lift.total_cmp(&b.lift));
    let mut pivots = Vec::new();
    for p in plan["pivots"].as_array().into_iter().flatten() {
        pivots.push(Pivot {
            right: read_foot(p, "pivots")?,
            from: num(&p["from"], "pivots.from")?,
            until: num(&p["until"], "pivots.until")?,
            turn: num(&p["turn"], "pivots.turn")?,
            heel_deg: match p.get("heel_deg") {
                None => 14.,
                Some(v) => {
                    let angle = num(v, "pivots.heel_deg")?;
                    if !(0.0..=30.).contains(&angle) {
                        return Err("pivots.heel_deg는 뒤꿈치를 드는 각도입니다. 0~30도를 사용하세요.".into());
                    }
                    angle
                }
            },
        });
    }
    pivots.sort_by(|a, b| a.from.total_cmp(&b.from));
    for right in [false, true] {
        let mine: Vec<&Step> = steps.iter().filter(|s| s.right == right).collect();
        if mine.windows(2).any(|w| w[1].lift < w[0].plant) {
            return Err(format!("steps: {} 발의 걸음이 겹칩니다.", if right { "오른" } else { "왼" }));
        }
    }

    let time = |i: usize| i as f32 / fps;
    // Everything below that is told in frames was judged on 30 fps clips.
    let r30 = fps / 30.0;
    let frames30 = |f: f32| (f * r30).round() as usize;
    // Fades effects out where the clip must meet the start pose.
    let edge = |i: usize| smoothstep(time(i) / 0.25) * smoothstep((duration - time(i)) / 0.35);

    // ---- who moves first. Parts run a few frames apart while slow and close up during the strike.
    let aim: Vec<f32> = (0..frames)
        .map(|i| if from_front { 0.0 } else { curve(&k_chest, time(i))[0] } + curve(&k_weapon, time(i))[0])
        .collect();
    let arm_time = |i: usize| rhythm.as_ref().map_or(time(i), |r| r.sample(time(i)));
    let reach: Vec<Vec3> = (0..frames).map(|i| k_hand.at(time(i))).collect();
    let pace: Vec<f32> = (0..frames)
        .map(|i| {
            let j = (i + 1).min(frames - 1);
            (aim[j] - aim[i]).abs() / 60.0 + reach[j].distance(reach[i])
        })
        .collect();
    let pace = blur(&pace, 2.5 * r30);
    let top = pace.iter().copied().fold(1e-6, f32::max);
    let lead = |i: usize, frames_ahead: f32| {
        let slow = 1.0 - (pace[i] / top).min(1.0);
        // Keep planted foot times fixed. The trunk gathers speed with
        // the arm, while pelvis travel and counterbalance change less.
        let coupling = if frames_ahead >= 2. { 0.52 } else if frames_ahead < 0. { 0.56 } else { 0.92 };
        let sample = rhythm.as_ref().map_or(time(i), |r| r.delivery_time(time(i), coupling));
        let t = sample + overlap * edge(i) * frames_ahead * (1.0 + 2.2 * slow) / 30.0;
        t.clamp(0.0, duration)
    };

    // ---- feet
    let foot_track = |right: bool| -> Vec<FootFrame> {
        let l = &legs[right as usize];
        let origin = p0(l.ball);
        let mine: Vec<&Step> = steps.iter().filter(|s| s.right == right).collect();
        (0..frames)
            .map(|i| {
                let t = time(i);
                let (mut pos, mut turn) = (Vec3::ZERO, 0.0_f32);
                let mut f = FootFrame { ball: origin, turn: 0.0, heel: 0.0, airborne: false };
                // Turning moments in time order: a step or a pivot each replace the foot's turn.
                let mut heel = 0.0_f32;
                let mut events: Vec<(f32, Option<&Step>, Option<&Pivot>)> = mine.iter().map(|s| (s.lift, Some(*s), None)).collect();
                events.extend(pivots.iter().filter(|p| p.right == right).map(|p| (p.from, None, Some(p))));
                events.sort_by(|a, b| a.0.total_cmp(&b.0));
                for (_, s, p) in events {
                    if let Some(s) = s {
                        let x = (t - s.lift) / (s.plant - s.lift);
                        // The heel peels off the floor just before the foot leaves it.
                        let peel = smoothstep((t - s.lift + 0.1) / 0.1) * smoothstep(t / 0.08);
                        if x < 0.0 {
                            let lift = if s.return_roll { 8. } else { 28. };
                            heel = heel.max(lift * peel);
                            continue;
                        }
                        if x >= 1.0 {
                            (pos, turn) = (s.to, s.turn);
                            // Lands on the heel, then the sole slaps down.
                            heel = if s.return_roll {
                                5.0 * (1.0 - smoothstep((t - s.plant) / 0.11))
                            } else {
                                -12.0 * (1.0 - smoothstep((t - s.plant) / 0.07))
                            };
                            continue;
                        }
                        let go = smoothstep(x.powf(0.9));
                        pos = pos.lerp(s.to, go);
                        turn += (s.turn - turn) * smoothstep(x);
                        pos += s.via * (PI * go).sin();
                        if s.return_roll {
                            let arc = (PI * x).sin().powi(2);
                            pos.y += s.height * arc;
                            heel = 8.0 - 3.0 * smoothstep(x) + 2.0 * arc;
                        } else {
                            pos.y += s.height * (PI * x.powf(0.85)).sin().max(0.0);
                            heel = 28.0 * (1.0 - smoothstep(x / 0.45)) + 22.0 * (PI * x).sin() - 12.0 * smoothstep((x - 0.55) / 0.45);
                        }
                        f.airborne = true;
                    } else if let Some(p) = p {
                        let x = (t - p.from) / (p.until - p.from).max(0.05);
                        if x > 0.0 {
                            turn += (p.turn - turn) * smoothstep(x);
                            if x < 1.0 {
                                heel = heel.max(p.heel_deg * (PI * x).sin());
                            }
                        }
                    }
                }
                f.ball = origin + pos;
                f.turn = turn;
                f.heel = heel;
                f
            })
            .collect()
    };
    let mut feet = [foot_track(false), foot_track(true)];
    if !end.is_null() {
        for (s, name) in ["왼", "오른"].iter().enumerate() {
            let last = &feet[s][frames - 1];
            let off = last.ball.distance(end_of(p0(legs[s].ball)));
            if off > 0.02 || (last.turn - end_turn).abs() > 2.0 {
                report.warnings.push(format!(
                    "{name}발이 끝 자세에서 {:.0}cm, {:.0}도 벗어나 끝납니다. 마지막 걸음의 to를 \"end\"로 하고, 그 뒤 pivots는 turn을 {:.0}으로 끝내세요(turn은 시작 자세 기준 각도).",
                    100.0 * off, last.turn - end_turn, end_turn
                ));
            }
        }
    }
    // The ankle for a foot standing on its ball with the heel raised by `heel` degrees.
    let ankle = |side: usize, f: &FootFrame, heel: f32| -> (Vec3, Quat) {
        let l = &legs[side];
        let off = p0(l.foot) - p0(l.ball);
        let turn = Quat::from_rotation_y(-f.turn.to_radians());
        let forward = turn * (-flat(off)).try_normalize().unwrap_or(rest_forward);
        let tip = Quat::from_axis_angle(Vec3::Y.cross(forward), heel.to_radians());
        // Toes up means standing on the heel, so the ball leaves the floor instead of the heel sinking.
        let up = (-heel).max(0.0).to_radians().sin() * flat(off).length() * 1.25;
        (f.ball + Vec3::Y * up + tip * turn * off, tip * turn * rotation(&w0[l.foot]))
    };

    // ---- pelvis: over the feet as the weight says, plus the planned offset
    let shift0 = flat(p0(pelvis)) - fl.lerp(fr, w_start);
    let mut hip_pos: [Vec<f32>; 3] = Default::default();
    for i in 0..frames {
        let t = lead(i, 2.4);
        let w = curve(&k_weight, t)[0].clamp(-0.2, 1.2);
        let ground = |s: usize| flat(ankle(s, &feet[s][i], 0.0).0);
        let o = to_world(curve(&k_pelvis, t));
        let shift = Quat::from_rotation_y(-curve(&k_hips, t)[0].to_radians()) * shift0;
        let p = ground(0).lerp(ground(1), w) + shift + o + Vec3::Y * p0(pelvis).y;
        for c in 0..3 {
            hip_pos[c].push(p[c]);
        }
    }
    for c in [0, 2] {
        hip_pos[c] = blur(&hip_pos[c], 0.055 * fps);
    }
    hip_pos[1] = blur(&hip_pos[1], 0.03 * fps);
    // Each landing pushes the body down, and it bounces back.
    {
        let (w, z) = (TAU * 2.4, 0.5);
        let (mut x, mut v) = (0.0_f32, 0.0_f32);
        for i in 0..frames {
            for s in steps.iter().filter(|s| (s.plant * fps).round() as usize == i && i + frames30(4.0) < frames) {
                let push = if s.return_roll { 0.13 } else { 0.42 };
                v -= push * leg_len * (s.height / 0.13).clamp(0.4, 2.0);
            }
            for _ in 0..8 {
                v += (-w * w * x - 2.0 * z * w * v) / (fps * 8.0);
                x += v / (fps * 8.0);
            }
            hip_pos[1][i] += x * overlap.min(1.0) * edge(i);
        }
    }
    if let Some(lim) = &body {
        // Feet push the body sideways only as hard as friction lets them. A shift the plan wants
        // sooner than that is spread over more time, which is what gives a body its weight.
        // shortcut: smooths the whole path, not only where it jumps; narrow it to the jump if one
        // of them is seen to soften the rest of an attack.
        let most = lim.friction * G / metres_per_unit(skel);
        for _ in 0..40 {
            let (x, z) = (second_difference(&hip_pos[0], fps), second_difference(&hip_pos[2], fps));
            if x.iter().zip(&z).all(|(x, z)| x.hypot(*z) <= most) {
                break;
            }
            for c in [0, 2] {
                hip_pos[c] = blur(&hip_pos[c], r30);
            }
        }
    }
    for i in 0..frames {
        for c in 0..3 {
            hip_pos[c][i] += 0.004 * leg_len * alive * edge(i) * life(i, fps, 20 + c);
        }
    }

    // ---- torso, head and arm angles, then what inertia adds to them
    let mut hips: [Vec<f32>; 3] = Default::default();
    let mut upper: [Vec<f32>; 3] = Default::default();
    for i in 0..frames {
        let (h, c) = (curve(&k_hips, lead(i, 2.6)), curve(&k_chest, lead(i, 1.0)));
        for k in 0..3 {
            hips[k].push(h[k]);
            upper[k].push(c[k]);
        }
    }
    let acc: [Vec<f32>; 3] = std::array::from_fn(|c| blur(&second_difference(&hip_pos[c], fps), r30));
    let local = |i: usize, turn: f32| {
        let m = chest_axes(chest0 + turn).transpose() * Vec3::new(acc[0][i], acc[1][i], acc[2][i]);
        (m.x, m.y, m.z)
    };
    let side: Vec<f32> = (0..frames).map(|i| local(i, upper[0][i]).0).collect();
    let fore: Vec<f32> = (0..frames).map(|i| local(i, upper[0][i]).2).collect();
    let hips_spin = blur(&second_difference(&hips[0], fps), r30);
    let lean_lag = drag(&fore, fps, 1.9, 0.5, 0.55 * overlap, 12.0);
    let tilt_lag = drag(&side, fps, 1.9, 0.5, 0.5 * overlap, 10.0);
    let turn_lag = drag(&hips_spin, fps, 2.6, 0.55, 0.0012 * overlap, 12.0);
    for i in 0..frames {
        let e = edge(i);
        upper[0][i] += e * (turn_lag[i] + 0.9 * alive * life(i, fps, 0));
        upper[1][i] += e * (lean_lag[i] + 0.8 * alive * life(i, fps, 1));
        // Positive tilt is to the right, so a push to the right leaves the chest to the left.
        upper[2][i] += e * (tilt_lag[i] + 0.7 * alive * life(i, fps, 2));
        hips[1][i] += e * 0.5 * alive * life(i, fps, 3);
        hips[2][i] += e * 0.6 * alive * life(i, fps, 4);
    }
    if let (Some(lim), Some(human), false) = (&body, &human, split_spine) {
        // Hips lead a turn only as far as the waist winds, bends and tilts. Past that the pelvis
        // goes with the chest, which keeps its timing because the strike hangs on it.
        for i in 0..frames {
            let mut h = [hips[0][i], hips[1][i], hips[2][i]];
            for _ in 0..6 {
                let over = human.waist_over(
                    lim,
                    body_delta(hips0, h[0], h[1], h[2]) * rotation(&w0[pelvis]),
                    body_delta(chest0, upper[0][i], upper[1][i], upper[2][i]) * rotation(&w0[chest]),
                );
                // Turns and tilts grow to the right here and to the left there.
                h = [h[0] - over[0], h[1] + over[1], h[2] - over[2]];
            }
            // The clip still starts and ends in the start pose, however that one stands.
            let ends = smoothstep(time(i) / 0.15) * smoothstep((duration - time(i)) / 0.15);
            for c in 0..3 {
                hips[c][i] += (h[c] - hips[c][i]) * ends;
            }
        }
    }
    let chest_spin = blur(&second_difference(&upper[0], fps), r30);
    let lift_push = acc[1].clone();
    let nod = drag(&lift_push, fps, 2.4, 0.4, 0.5 * overlap, 14.0);
    let head_lag = drag(&chest_spin, fps, 2.8, 0.5, 0.0011 * overlap, 14.0);
    // The free hand is thrown outward and back by the turning chest.
    let reach_off = Vec3::from_array(hand0[0]).length();
    let swing: Vec<f32> = chest_spin.iter().map(|a| a.to_radians() * reach_off).collect();
    let off_swing = drag(&swing, fps, 1.7, 0.45, 0.0026 * overlap, 0.16);
    let off_drop = drag(&lift_push, fps, 2.0, 0.45, 0.005 * overlap, 0.07);
    let elbow_swing = drag(&swing, fps, 2.2, 0.45, 0.004 * overlap, 0.2);

    // ---- keep the planned feet in reach: pull the body toward them, the shortest way
    // Never straighter than almost locked, unless the start pose already stands that way.
    // A change to the hip path also changes weapon inertia. Preserve the
    // original standing-only solve for plans without body limits.
    let limit_reach = body.is_some();
    let full = [0, 1].map(|s: usize| {
        let length = if limit_reach { leg_lengths[s] } else { leg_len };
        (0.985 * length).max(p0(legs[s].thigh).distance(p0(legs[s].foot)) + 1e-4)
    });
    let hip_at = |i: usize, s: usize, body: Vec3| {
        body + body_delta(hips0, hips[0][i], hips[1][i], hips[2][i]) * (p0(legs[s].thigh) - p0(pelvis))
    };
    let planned: Vec<Vec3> = (0..frames).map(|i| Vec3::new(hip_pos[0][i], hip_pos[1][i], hip_pos[2][i])).collect();
    let mut body_at = planned.clone();
    for pass in 0..4 {
        for (i, body) in body_at.iter_mut().enumerate() {
            for _ in 0..12 {
                for s in 0..2 {
                    let f = &feet[s][i];
                    // At lift-off the ball is still on the ground. Dropping the
                    // reach constraint on that frame teleports the pelvis. The
                    // raised target itself releases the leg as the foot comes up.
                    if f.airborne && !limit_reach {
                        continue;
                    }
                    let hip = hip_at(i, s, *body);
                    // Rising onto the ball of the foot buys some reach.
                    let near = [f.heel, f.heel.max(35.0)]
                        .map(|h| ankle(s, f, h).0)
                        .into_iter()
                        .min_by(|a, b| a.distance(hip).total_cmp(&b.distance(hip)))
                        .unwrap_or(hip);
                    let over = hip.distance(near) - full[s];
                    if over > 0.0 {
                        *body += (near - hip).normalize_or_zero() * over * 0.6;
                    }
                }
            }
        }
        if pass < 3 {
            let smooth: [Vec<f32>; 3] = std::array::from_fn(|c| {
                blur(&body_at.iter().zip(&planned).map(|(a, b)| a[c] - b[c]).collect::<Vec<_>>(), 2.0 * r30)
            });
            for i in 0..frames {
                let ends = smoothstep(time(i) / 0.15) * smoothstep((duration - time(i)) / 0.15);
                body_at[i] = planned[i] + Vec3::new(smooth[0][i], smooth[1][i], smooth[2][i]) * ends;
            }
        }
    }
    let (pulled, when) = (0..frames)
        .map(|i| (body_at[i].distance(planned[i]), i))
        .max_by(|a, b| a.0.total_cmp(&b.0))
        .unwrap_or((0.0, 0));
    report.penalty += 60.0 * (pulled - 0.1 * leg_len).max(0.0);
    if pulled > 0.1 * leg_len {
        let d = body_at[when] - planned[when];
        report.warnings.push(format!(
            "{:.2}초: 디딘 발이 안 닿아 골반을 오른쪽 {:.0}, 위 {:.0}, 앞 {:.0}cm 옮겼습니다. 보폭을 줄이거나 weight·pelvis를 그 발 쪽으로 잡으세요.",
            time(when),
            100.0 * d.dot(right_dir),
            100.0 * d.y,
            100.0 * d.dot(rest_forward)
        ));
    }
    // The knee keeps its start-pose bend, turned with the toes and a little with the hips.
    let sole_contact = match plan.get("sole_contact") {
        None => false,
        Some(v) => v.as_bool().ok_or("sole_contact는 true 또는 false입니다.")?,
    };
    let track_knees = match plan.get("track_knees") {
        None => false,
        Some(v) => v.as_bool().ok_or("track_knees는 true 또는 false입니다.")?,
    };
    let knees = legs.each_ref().map(|l| {
        if !track_knees {
            return None;
        }
        let toes = flat(p0(l.ball) - p0(l.foot)).normalize_or(rest_forward);
        crate::attack_arm::Hinge::bind(&w0, &rest_world, [l.thigh, l.calf, l.foot], toes, rest_forward)
    });
    let knee_turn = |i: usize, turn: f32| {
        // Share a large axial turn across the hip and ankle without sliding the sole.
        let delta = hips[0][i] - turn;
        let aim = if track_knees {
            turn + 0.36 * delta.clamp(-75., 75.)
        } else {
            turn + 0.25 * delta.clamp(-60., 60.)
        };
        Quat::from_rotation_y(-aim.to_radians())
    };
    let knee_pole = |i: usize, s: usize, turn: f32, hip: Vec3, target: Vec3| {
        let l = &legs[s];
        let knee0 = p0(l.calf) - p0(l.thigh).lerp(p0(l.foot), 0.5);
        let yaw = knee_turn(i, turn);
        let pole = knees[s].as_ref().and_then(|k| k.bend_direction(yaw, target - hip)).unwrap_or(yaw * knee0 * 3.0);
        hip.lerp(target, 0.5) + pole
    };
    // How far the head still turns each way from where the start pose holds it.
    let neck_room = match (&body, &human) {
        _ if split_neck => [180.; 2],
        (Some(lim), Some(human)) => {
            let turned = human.neck_twist(&w0);
            [(lim.neck.twist[0] - turned).max(0.0), (lim.neck.twist[1] + turned).max(0.0)]
        }
        _ => [78.0; 2],
    };
    // Whether the shin leans further over the foot than the ankle gives, with the heel up by `heel`.
    // Measured from the rest pose as the body check does; the start pose may already stand past it.
    let shin_over = |i: usize, s: usize, f: &FootFrame, heel: f32| -> bool {
        let (Some(lim), l) = (&body, &legs[s]) else { return false };
        if l.ball == l.foot {
            return false;
        }
        let bent = |shin: Vec3, toes: Vec3| shin.angle_between(toes).to_degrees();
        let at_rest = bent(position(&rest_world[l.foot]) - position(&rest_world[l.calf]), position(&rest_world[l.ball]) - position(&rest_world[l.foot]));
        let at_start = bent(p0(l.foot) - p0(l.calf), p0(l.ball) - p0(l.foot)) - at_rest;
        let (hip, (target, rot)) = (hip_at(i, s, body_at[i]), ankle(s, f, heel));
        // The knee where the leg solver will put it.
        let (a, b) = (p0(l.thigh).distance(p0(l.calf)), p0(l.calf).distance(p0(l.foot)));
        let along = (target - hip).normalize_or(Vec3::NEG_Y);
        let d = hip.distance(target).clamp((a - b).abs() + 1e-4, a + b - 1e-4);
        let cos = ((a * a + d * d - b * b) / (2.0 * a * d)).clamp(-1.0, 1.0);
        let pole = knee_pole(i, s, f.turn, hip, target) - hip;
        let out = (pole - along * pole.dot(along)).normalize_or(Vec3::Z);
        let knee = hip + (along * cos + out * (1.0 - cos * cos).sqrt()) * a;
        let toes = rot * rotation(&w0[l.foot]).inverse() * (p0(l.ball) - p0(l.foot));
        let fold = (knee - hip).angle_between(target - knee).to_degrees();
        bent(target - knee, toes) - at_rest > (lim.ankle_front(fold) + lim.slack_deg).max(at_start)
    };
    for s in 0..2 {
        let needed: Vec<f32> = (0..frames)
            .map(|i| {
                let mut heel = 0.0;
                // Keep the heel continuous across lift and landing as well.
                while heel < 50.0
                    && ((limit_reach || !feet[s][i].airborne) && hip_at(i, s, body_at[i]).distance(ankle(s, &feet[s][i], heel).0) > full[s]
                        || shin_over(i, s, &feet[s][i], heel))
                {
                    heel += 1.0;
                }
                heel
            })
            .collect();
        let near = frames30(2.0);
        let eased = blur(&(0..frames).map(|i| needed[i.saturating_sub(near)..(i + near + 1).min(frames)].iter().copied().fold(0.0, f32::max)).collect::<Vec<_>>(), 1.5 * r30);
        // A long follow-through may only reach the ground on the ball of
        // the rear foot. Flattening it would pop the knee and lift the toe.
        // Keep the usual settle for reachable stances and explicit endings.
        let last = frames - 1;
        let keep_heel = limit_reach && end.is_null()
            && hip_at(last, s, body_at[last]).distance(ankle(s, &feet[s][last], 0.0).0) > leg_lengths[s] - 1e-4;
        for i in 0..frames {
            let settle = if keep_heel { 1.0 } else { smoothstep((duration - time(i)) / 0.1) };
            let met = eased[i] * smoothstep(time(i) / 0.1) * settle;
            if met > feet[s][i].heel {
                feet[s][i].heel = met;
            }
        }
    }

    // How much the toes lie flat while the heel is up; eased, or they snap when the foot leaves.
    let toes_flat: [Vec<f32>; 2] = [0, 1].map(|s: usize| {
        blur(&feet[s].iter().map(|f| if f.airborne { 0.0 } else { 1.0 }).collect::<Vec<_>>(), 1.3 * r30)
    });

    // After heel roll and toe relaxation are known, before solving the
    // legs. Keep the planted XZ positions, authored pelvis and root intact.
    if sole_contact {
        report.sole_lift = Some([0, 1].map(|s| {
            soles?.apply(s, &mut feet[s], &toes_flat[s], leg_lengths[s])
        }));
    }

    // ---- root: what the game moves the character by
    let root_moves = plan["root_motion"].as_bool().unwrap_or(false) && root != pelvis;
    let (root_path, root_yaw): (Vec<Vec3>, Vec<f32>) = if end.is_null() {
        let [x, z] = [0, 2].map(|c| blur(&body_at.iter().map(|p| p[c] - body_at[0][c]).collect::<Vec<_>>(), 0.12 * fps));
        (x.iter().zip(&z).map(|(x, z)| Vec3::new(*x, 0.0, *z)).collect(), vec![0.0; frames])
    } else {
        // Only the planned move and turn, never backwards: the sway of the body stays in the pelvis.
        let steady = |x: &dyn Fn(usize) -> f32| {
            let mut top = 0.0_f32;
            let mut v: Vec<f32> = Vec::with_capacity(frames);
            for i in 0..frames {
                top = top.max(x(i).clamp(0.0, 1.0));
                v.push(top);
            }
            v[frames - 1] = 1.0;
            blur(&v, 0.1 * fps)
        };
        let shift = body_at[frames - 1] - body_at[0];
        let far = flat(shift).length_squared();
        let go = steady(&|i| if far > 1e-4 { flat(body_at[i] - body_at[0]).dot(flat(shift)) / far } else { 1.0 });
        let yaw = steady(&|i| if end_turn.abs() > 1.0 { hips[0][i] / end_turn } else { 1.0 });
        (go.iter().map(|g| end_move * *g).collect(), yaw.iter().map(|y| end_turn * y).collect())
    };

    // ---- the weapon has weight: it trails the hand that pulls it, then flies out and straightens the arm
    let chest_turn = |i: usize| body_delta(chest0, upper[0][i], upper[1][i], upper[2][i]);
    let mut arm_path: Vec<Vec3> = (0..frames)
        .map(|i| {
            let k = if rhythm.is_some() { k_hand.at(arm_time(i)) } else { reach[i] };
            if !from_front {
                return k;
            }
            axes0.transpose() * (chest_turn(i).inverse() * (front_axes * k) - (p0(arms[1].upper) - origin))
        })
        .collect();
    let intent: Vec<Vec3> = (0..frames)
        .map(|i| {
            let (k, e) = (curve(&k_weapon, arm_time(i)), edge(i));
            let az = (if from_front { front } else { chest0 + upper[0][i] } + k[0] + e * 0.8 * alive * life(i, fps, 15)).to_radians();
            // A face-on overhead swing passes the zenith without a 180° yaw switch.
            let pitch = k[1] + e * 0.7 * alive * life(i, fps, 16);
            let el = if from_shoulder { pitch } else { pitch.clamp(-89.0, 89.0) }.to_radians();
            Vec3::new(-az.sin() * el.cos(), el.sin(), az.cos() * el.cos())
        })
        .collect();
    // The angle the fist holds the weapon at against the forearm.
    let grip_angle = weapon.zip(blade).map_or(0.0, |(w, b)| (rotation(&w0[w.bone]) * b).angle_between(p0(arms[1].hand) - p0(arms[1].lower)));
    let mut aim = intent.clone();
    if let (Some(w), true) = (weapon.filter(|w| w.bone == arms[1].hand), heft > 0.0) {
        let size = w0[w.bone].transform_vector3(Vec3::X).length();
        let reach = (if use_butt { w.butt } else { w.tip }.length() * size).max(0.2);
        // A rod turns about the grip by where its weight sits, not by where it ends: a spear held
        // near the middle barely trails, and its short end runs ahead while the long end stays behind.
        let along = blade.unwrap_or(Vec3::Y);
        let (lo, hi) = (w.butt.dot(along).min(w.tip.dot(along)) * size, w.butt.dot(along).max(w.tip.dot(along)) * size);
        let lever = 0.5 * (lo + hi) / ((hi.powi(3) - lo.powi(3)) / (3.0 * (hi - lo).max(1e-3))).max(0.01);
        let shoulder = p0(arms[1].upper) - p0(pelvis);
        let accel = |p: &[Vec3]| -> Vec<Vec3> {
            let [x, y, z] = [0, 1, 2].map(|c| blur(&second_difference(&p.iter().map(|p| p[c]).collect::<Vec<_>>(), fps), r30));
            (0..frames).map(|i| Vec3::new(x[i], y[i], z[i])).collect()
        };
        let planned = arm_path.clone();
        // The second pass feels the longer arm the first one found.
        for _ in 0..2 {
            let out: Vec<Vec3> = (0..frames).map(|i| chest_turn(i) * (axes0 * arm_path[i])).collect();
            let grip: Vec<Vec3> = (0..frames).map(|i| body_at[i] + chest_turn(i) * shoulder + out[i]).collect();
            aim = trail(&intent, &accel(&grip), fps, 1.5 * heft * lever, &out, (!rhythm.as_ref().is_some_and(|r| r.coupled_grip)).then_some(grip_angle));
            for i in 0..frames {
                aim[i] = intent[i].lerp(aim[i], edge(i)).normalize_or(intent[i]);
            }
            let load = accel(&(0..frames).map(|i| grip[i] + aim[i] * 0.6 * reach).collect::<Vec<_>>());
            let pull: Vec<f32> = (0..frames).map(|i| (heft * (-load[i].dot(out[i].normalize_or_zero())).max(0.0) / 45.0).tanh()).collect();
            let pull = blur(&pull, 1.4 * r30);
            for i in 0..frames {
                let full = (0.985 * arm_len / planned[i].length().max(0.05)).max(1.0);
                arm_path[i] = planned[i] * (1.0 + (full - 1.0) * pull[i].clamp(0.0, 1.0) * edge(i));
            }
        }
    }

    // The foot arc and contact corrections are now final. An explicit
    // recovery interval must not feed changes back into earlier poses.
    if let Some(rise) = rise {
        let lengths = legs.each_ref().map(|leg| {
            [p0(leg.thigh).distance(p0(leg.calf)), p0(leg.calf).distance(p0(leg.foot))]
        });
        report.rise = Some(rise.apply(&mut body_at, fps, metres_per_unit(skel), lengths, |i, at| {
            [0, 1].map(|s| {
                let foot = &feet[s][i];
                hip_at(i, s, at) - ankle(s, foot, foot.heel).0
            })
        })?);
    }

    // ---- pose every frame
    let mut poses: Vec<Vec<Transform>> = Vec::with_capacity(frames);
    let (mut worst_miss, mut worst_wrist, mut worst_give) = ((0.0_f32, 0), (0.0_f32, 0), (0.0_f32, 0));
    let clash = Clash::new(skel, weapon, solids, chest, head, &arms, &legs);
    let clash_start = clash.depths(&w0);
    let mut clash_sample = vec![(0usize, 0f32); clash_start.len()];
    let (mut clash_sum, mut clash_worst) = (0.0_f32, vec![(0.0_f32, 0usize); clash_start.len()]);
    let mut world_before: Option<Vec<Mat4>> = None;
    for i in 0..frames {
        let e = edge(i);
        let mut pose = start.to_vec();
        let place = |pose: &mut Vec<Transform>, bone: usize, at: Vec3| {
            let parent = skel.bones[bone].parent.map_or(Mat4::IDENTITY, |p| skel.compute_world_matrices(pose)[p]);
            pose[bone].translation = parent.inverse().transform_point3(at);
        };
        if root_moves {
            place(&mut pose, root, p0(root) + root_path[i]);
            set_world_rotation(skel, &mut pose, root, Quat::from_rotation_y(-root_yaw[i].to_radians()) * rotation(&w0[root]));
        }
        place(&mut pose, pelvis, body_at[i]);
        set_world_rotation(skel, &mut pose, pelvis, body_delta(hips0, hips[0][i], hips[1][i], hips[2][i]) * rotation(&w0[pelvis]));

        // The turn climbs the spine: lower bones run slightly ahead of the upper ones.
        let n = spine.len();
        for (k, &b) in spine.iter().enumerate() {
            let share = ((k + 1) as f32 / n as f32).powf(1.15);
            let ahead = (1.0 - share) * 1.2 * r30 * overlap * e;
            let j = (i as f32 + ahead).min((frames - 1) as f32);
            let at = |v: &Vec<f32>| v[j as usize] + (v[(j as usize + 1).min(frames - 1)] - v[j as usize]) * j.fract();
            let a: [f32; 3] = std::array::from_fn(|c| at(&hips[c]) + (at(&upper[c]) - at(&hips[c])) * share);
            set_world_rotation(skel, &mut pose, b, body_delta(chest0, a[0], a[1], a[2]) * rotation(&w0[b]));
        }
        // Eyes go first, and the head can only turn so far on the chest.
        let look = curve(&k_look, lead(i, 3.2));
        let turn = upper[0][i] + (look[0] - upper[0][i]).clamp(-neck_room[0], neck_room[1]) + e * (head_lag[i] + 1.2 * alive * life(i, fps, 5));
        let nod_to = -look[1] + e * (nod[i] + 0.9 * alive * life(i, fps, 6));
        let m = neck_chain.len() as f32;
        // The bone `s` of the way up the neck, with the head turned to `turn`.
        let neck_turned = |turn: f32, s: f32| {
            let mix = |a: f32, b: f32| a + (b - a) * s;
            body_delta(chest0, mix(upper[0][i], turn), mix(upper[1][i], nod_to + 0.25 * upper[1][i]), mix(upper[2][i], 0.3 * upper[2][i]))
        };
        // The head turns level, and on a chest that is bent over that leans the neck as well as
        // twisting it: past what the neck gives the head tips with the chest instead.
        let give = match (&body, &human) {
            _ if split_neck => Quat::IDENTITY,
            (Some(lim), Some(human)) => {
                let level = neck_turned(turn, 1.0) * rotation(&w0[head]);
                let chest_now = body_delta(chest0, upper[0][i], upper[1][i], upper[2][i]) * rotation(&w0[chest]);
                human.neck_held(lim, chest_now, level) * level.inverse()
            }
            _ => Quat::IDENTITY,
        };
        for (k, &b) in neck_chain.iter().enumerate() {
            let s = (k + 1) as f32 / m;
            set_world_rotation(skel, &mut pose, b, Quat::IDENTITY.slerp(give, s) * neck_turned(turn, s) * rotation(&w0[b]));
        }

        let body = body_delta(chest0, upper[0][i], upper[1][i], upper[2][i]);
        for side in [0, 1] {
            let a = &arms[side];
            let mut hand = if side == 1 { arm_path[i] } else { k_off.at(lead(i, -2.6)) };
            if side == 0 {
                hand += e * Vec3::new(off_swing[i], off_drop[i], -0.5 * off_swing[i].abs());
            }
            hand += e * 0.006 * leg_len * alive * Vec3::new(life(i, fps, 8 + side), life(i, fps, 10 + side), life(i, fps, 12 + side));
            let dir = body * (axes0 * hand);
            let follow = e * (hand.distance(Vec3::from_array(hand0[side])) / 0.12).min(1.0);
            if let Some(rig) = &upper_rig {
                // Keep the authored starting pose at the endpoints.
                rig.apply_clavicle_rhythm(&mut pose, 1 - side, dir, &Value::Null, follow);
            }
            let shoulder = position(&skel.compute_world_matrices(&pose)[a.upper]);
            let target = shoulder + dir;
            // The side the elbow points to travels with the arm. Aiming it at a fixed spot instead
            // flips the elbow the moment the hand passes that spot.
            let first = Vec3::from_array(hand0[side]).normalize_or(Vec3::Y);
            let arc = Quat::from_rotation_arc(first, hand.normalize_or(Vec3::Y));
            let out = axes0.transpose() * elbow0[side];
            let mut bend = arc * (out - first * out.dot(first)) + Vec3::NEG_Y * 0.03 * first.distance(hand.normalize_or(first));
            if side == 1 {
                bend += Vec3::from_array(curve(&k_elbow, arm_time(i)));
            }
            bend += e * Vec3::new(0.0, 0.0, -0.4 * elbow_swing[i]);
            let mut pole = shoulder + body * (axes0 * bend) * 2.0;
            if let Some(rig) = &upper_rig {
                let w = skel.compute_world_matrices(&pose);
                let natural = rig.compute_natural_elbow_pole(&w, 1 - side, target, 0.0, 0.0);
                let cross = if side == 1 { -hand.x } else { hand.x };
                pole = pole.lerp(natural, follow * (0.1 + cross.max(0.0)).min(0.65));
            }
            let counter_solved = side == 0 && counter.as_ref()
                .is_some_and(|arm| arm.place(skel, &mut pose, body, dir));
            if !counter_solved {
                pose = solve_two_bone_ik(skel, &pose, a.upper, a.lower, a.hand, target, pole);
            }
            let world = skel.compute_world_matrices(&pose);
            let miss = position(&world[a.hand]).distance(target);
            if miss > worst_miss.0 {
                worst_miss = (miss, i);
            }
            if side == 0 {
                spread_roll(&mut pose, start, &a.twists);
            }
        }

        for s in [0, 1] {
            let l = &legs[s];
            let f = &feet[s][i];
            let (target, rot) = ankle(s, f, f.heel);
            let hip = position(&skel.compute_world_matrices(&pose)[l.thigh]);
            let tracked = knees[s].as_ref().is_some_and(|k| k.place(skel, &mut pose, knee_turn(i, f.turn), target - hip));
            if !tracked {
                pose = solve_two_bone_ik(skel, &pose, l.thigh, l.calf, l.foot, target, knee_pole(i, s, f.turn, hip, target));
            }
            set_world_rotation(skel, &mut pose, l.foot, rot);
            // Toes stay flat on the floor while the heel is up.
            if l.ball != l.foot && f.heel > 0.0 {
                let loose = pose[l.ball].rotation;
                let turn = Quat::from_rotation_y(-f.turn.to_radians());
                set_world_rotation(skel, &mut pose, l.ball, turn * rotation(&w0[l.ball]));
                pose[l.ball].rotation = loose.slerp(pose[l.ball].rotation, toes_flat[s][i]);
            }
        }

        if let Some(l) = &limiter {
            if split_spine { l.clamp(skel, start, &mut pose, &spine); }
            if split_neck { l.clamp(skel, start, &mut pose, &neck_chain); }
        }
        poses.push(pose);
    }
    {
        let a = &arms[1];
        let inferred_grip = rhythm.as_ref().filter(|_| knuckle_axis(skel, a.hand).is_none());
        let fingers = if inferred_grip.is_some() {
            // With no finger bones, match the neutral forearm axis used by the wrist limiter.
            let bind = skel.compute_world_matrices(&skel.rest_pose());
            let along = position(&bind[a.hand]) - position(&bind[a.lower]);
            (rotation(&bind[a.hand]).inverse() * along).normalize_or(Vec3::X)
        } else {
            axis_of_hand(skel, a.hand)
        };
        let coupled = match (&rhythm, weapon.filter(|w| w.bone == a.hand), blade) {
            (Some(r), Some(w), Some(b)) if r.coupled_grip => crate::attack_arm::Grip {
                bones: [a.upper, a.lower, a.hand],
                weapon: &w,
                blade: b,
                end: if use_butt { w.butt } else { w.tip },
                cut: (!use_butt && !r.thrust).then_some(cut_edge),
                hit: r.at,
                fps,
                hold_end: !end.is_null() || !plan["weapon"].is_array(),
                blend_s: r.grip_blend_s,
            }.solve(skel, &mut poses, &aim),
            _ => false,
        };
        let fore: Vec<(Quat, Vec3)> = poses
            .iter()
            .map(|p| {
                let w = skel.compute_world_matrices(p);
                (rotation(&w[a.lower]), (position(&w[a.hand]) - position(&w[a.lower])).normalize_or(Vec3::Y))
            })
            .collect();
        if coupled {
            for (i, p) in poses.iter().enumerate() {
                let hand = rotation(&skel.compute_world_matrices(p)[a.hand]);
                let give = (hand * blade.unwrap()).angle_between(aim[i]).to_degrees();
                if give > worst_give.0 {
                    worst_give = (give, i);
                }
            }
        } else if let (Some(held_weapon), Some(b)) = (weapon.filter(|w| w.bone == a.hand), blade) {
            let path = wrist_path(&aim, &fore, grip_angle, fps);
            let mut held = Vec::with_capacity(frames);
            for (i, p) in poses.iter_mut().enumerate() {
                let give = path[i].angle_between(aim[i]).to_degrees();
                if give > worst_give.0 {
                    worst_give = (give, i);
                }
                let now = (fore[i].0 * p[a.hand].rotation).normalize();
                let q = (Quat::from_rotation_arc((now * b).normalize(), path[i]) * now).normalize();
                set_world_rotation(skel, p, a.hand, q);
                held.push(q);
            }
            // Per frame: the way the edge has to face to cut, and how much that matters (its speed).
            let cut: Option<(Vec3, Vec<Vec3>)> = weapon.filter(|_| !use_butt).and_then(|w| Some((w.edge?, w.tip))).map(|(edge, tip)| {
                let tips: Vec<Vec3> = poses.iter().map(|p| skel.compute_world_matrices(p)[a.hand].transform_point3(tip)).collect();
                let moved: Vec<Vec3> = (0..frames).map(|i| tips[(i + 1).min(frames - 1)] - tips[i.saturating_sub(1)]).collect();
                let most = moved.iter().map(|v| v.length()).fold(1e-6, f32::max);
                let across = moved.iter().zip(&held).map(|(v, q)| v.reject_from_normalized((*q * b).normalize()));
                (edge, across.map(|v| v.normalize_or_zero() * smoothstep((v.length() / most - 0.3) / 0.3)).collect())
            });
            let rolled = roll_grip(&held, b, fingers, &fore, &skel.bones[a.hand].rest_local, cut.as_ref().map(|(e, c)| (*e, &c[..], cut_edge, held_weapon.double_edged)), r30, rhythm.is_some() && cut.is_none());
            for (i, ((p, r), f)) in poses.iter_mut().zip(rolled).zip(&fore).enumerate() {
                let r = inferred_grip.map_or(r, |ctx| ctx.wrist(r, fingers, f.1, cut.is_some(), time(i), time(frames - 1)));
                p[a.hand].rotation = (f.0.inverse() * r).normalize();
            }
        }
        let bend = |i: usize| (fore[i].0 * poses[i][a.hand].rotation * fingers).angle_between(fore[i].1).to_degrees();
        let first = bend(0);
        for i in 0..frames {
            let b = bend(i) - first;
            if b > worst_wrist.0 {
                worst_wrist = (b, i);
            }
        }
        for p in &mut poses {
            spread_roll(p, start, &a.twists);
        }
    }
    let name = plan["name"].as_str().unwrap_or("Composed");
    let mut clip = Clip::new_empty(name, duration as f64, fps);
    clip.interpolation = Interpolation::Linear;
    let key_time = |i: usize| if i + 1 == frames { duration as f64 } else { i as f64 / fps as f64 };
    for b in 0..skel.bones.len() {
        let still = poses.iter().all(|p| p[b] == poses[0][b]);
        for (i, p) in poses.iter().enumerate() {
            if still && i > 0 {
                break;
            }
            clip.set_bone_key(b, key_time(i), p[b], 1e-5);
        }
    }
    report.two_handed = crate::upper_body::plan_grip(skel, &mut clip, weapon, &plan["two_handed"])?;
    // Match the stack's actual sampled keys, including quaternion
    // normalization and the approach and release of a two-hand grip.
    // Only the measurements use these poses. Authored keys stay intact.
    for (i, pose) in poses.iter_mut().enumerate() {
        *pose = crate::clip::sample_pose(skel, &clip, key_time(i));
    }
    // Measure the baked hand against the forearm, including twist helpers
    // between them. Match analyze_dynamics' rest axis and unwrap convention.
    let hand = arms[1].hand;
    let wrist = weapon.filter(|w| w.bone == hand).and_then(|_| Wrist::bind(skel, &rest_world, hand));
    let mut rolls = Vec::new();
    let mut previous_bend: Option<f32> = None;
    let mut peak_bend = 0.;
    // Floor and collision reports must see the final weapon trajectory.
    for (i, pose) in poses.iter().enumerate() {
        let world = skel.compute_world_matrices(pose);
        if let Some(wrist) = &wrist {
            rolls.push(wrist.roll(&world));
        }
        let arm = &arms[1];
        let mid = position(&world[arm.lower]);
        let angle = (position(&world[arm.upper]) - mid).angle_between(position(&world[arm.hand]) - mid).to_degrees();
        if let Some(before) = previous_bend {
            let step = (angle - before).abs();
            let speed = step / (key_time(i) - key_time(i - 1)) as f32;
            if speed.is_finite() && speed > peak_bend {
                peak_bend = speed;
                report.elbow_peak = Some(serde_json::json!({
                    "frame":i, "time":key_time(i), "step_deg":step, "degrees_per_second":speed,
                    "jump":speed > crate::attack::ELBOW_JUMP_DEG_S
                }));
            }
        }
        previous_bend = Some(angle);
        if let Some(w) = weapon {
            let low = world[w.bone].transform_point3(w.tip).y.min(world[w.bone].transform_point3(w.butt).y);
            report.lowest_weapon_point = report.lowest_weapon_point.min(low);
        }
        // A fast shaft can jump from one side of a leg to the other between two frames, so the way
        // there is checked too, every 8 cm of its longest move.
        let reach = |w: &[Mat4]| weapon.map(|p| [p.tip, p.butt].map(|e| w[p.bone].transform_point3(e)));
        let moved = match (world_before.as_deref().and_then(reach), reach(&world)) {
            (Some(a), Some(b)) => a[0].distance(b[0]).max(a[1].distance(b[1])),
            _ => 0.0,
        };
        let parts = ((moved / 0.08).ceil() as usize).clamp(1, 8);
        let mut between = world.clone();
        for part in 1..=parts {
            if let (Some(a), true) = (&world_before, part < parts) {
                let t = part as f32 / parts as f32;
                for ((m, a), b) in between.iter_mut().zip(a).zip(&world) {
                    *m = *a * (1.0 - t) + *b * t;
                }
            } else {
                between.clone_from(&world);
            }
            for (k, (d, sample)) in clash.depths(&between).into_iter().enumerate() {
                // Whatever already touches in the start pose is how this character stands.
                let over = d - clash_start[k].0.max(0.0) - 0.01;
                if over > 0.0 {
                    clash_sum += over / parts as f32;
                    if over > clash_worst[k].0 {
                        clash_worst[k] = (over, i);
                        let at = (i as f32 - (parts - part) as f32 / parts as f32).max(0.);
                        clash_sample[k] = (sample, at);
                    }
                }
            }
        }
        world_before = Some(world);
    }
    if let Some(w) = weapon.filter(|w| w.edge.is_some() && !use_butt) {
        // Sample the finished clip on review_intent's time grid, including a fractional last frame.
        let unit = metres_per_unit(skel);
        let sample_time = |i: usize| (i as f64 / fps as f64).min(clip.duration);
        let mut foot = None;
        let hands: Vec<_> = (0..frames).map(|i| {
            let pose = crate::clip::sample_pose(skel, &clip, sample_time(i));
            let world = skel.compute_world_matrices(&pose);
            if i == 0 {
                foot = target.map(|t| t.foot(skel, position(&world[pelvis]) * unit));
            }
            world[w.bone]
        }).collect();
        let tips: Vec<_> = hands.iter().map(|m| m.transform_point3(w.tip) * unit).collect();
        let dt = (sample_time(frames - 1) / (frames - 1) as f64) as f32;
        let speeds = crate::intent::speed(&tips, dt);
        let impact = crate::intent::impact_frames(&speeds, target.zip(foot), |i| {
            (tips[i], hands[i].transform_point3(w.butt) * unit)
        });
        let moved = |i: usize| tips[(i + 1).min(frames - 1)] - tips[i.saturating_sub(1)];
        let edge = |i: usize| w.edge_hit(rotation(&hands[i]), moved(i), cut_edge);
        // The search still penalizes a poor pass overall, even when the exact hit is a thrust.
        let most = (0..frames).map(|i| moved(i).length()).fold(0.0, f32::max);
        let fast = (0..frames).filter(|&i| moved(i).length() >= 0.6 * most).filter_map(edge);
        let (sum, count) = fast.fold((0.0, 0), |(sum, n), (off, _)| (sum + off, n + 1));
        if count > 0 {
            report.penalty += (sum / count as f32 - 25.0).max(0.0) * 0.5;
        }
        if let Some((off, used)) = edge(impact.hit) {
            report.edge_off_deg = Some(off);
            report.cut_edge_used = Some(used);
            if used == "back_spine" || off > 120.0 {
                report.warnings.push(format!("{} cut_edge와 blade_edge, 자루를 쥔 방향을 확인하세요.", wrong_edge(cut_edge, used)));
            } else if off > 35.0 {
                report.warnings.push(format!(
                    "칼날이 아니라 옆면으로 칩니다(날과 진행 방향 차이 {off:.0}도). hand가 지나는 길을 바꾸거나 attach_prop의 offset_rotation_deg로 자루 축을 돌려 쥐세요."
                ));
            }
        }
    }
    // A joint that jumps between frames reads as a glitch even when every single pose looks right.
    let joints = spine.iter().chain(&neck_chain).copied().chain(arms.iter().flat_map(|a| [a.upper, a.lower, a.hand]));
    let mut worst_jump = (0.0_f32, 0, 0);
    for b in joints.chain(legs.iter().flat_map(|l| [l.thigh, l.calf, l.foot])) {
        let turn = |i: usize| poses[i][b].rotation.angle_between(poses[i + 1][b].rotation).to_degrees() * fps / 30.0;
        for i in 1..frames - 1 {
            let jump = (turn(i) - turn(i - 1)).abs();
            if jump > worst_jump.0 {
                worst_jump = (jump, i, b);
            }
        }
    }
    report.penalty += (worst_jump.0 - 30.0).max(0.0) * 0.3
        + 60.0 * (worst_miss.0 - 0.01).max(0.0)
        // A fist holds the shaft square to the forearm and the wrist gives about 35 degrees.
        + (worst_wrist.0 - 30.0).max(0.0) * 1.5
        + (worst_give.0 - 5.0).max(0.0) * 0.5
        + 25.0 * clash_sum
        // Cutting through a leg in one quick frame is no better than resting in it.
        + 100.0 * clash_worst.iter().map(|w| (w.0 - 0.015).max(0.0)).sum::<f32>()
        + if weapon.is_some() { 60.0 * (floor0 + 0.04 - report.lowest_weapon_point).max(0.0) } else { 0.0 };
    if worst_jump.0 > 35.0 {
        report.warnings.push(format!(
            "{:.2}초: {} 관절의 프레임 간 회전량이 갑자기 변합니다(30fps 기준 차이 {:.0}도). 키 간격과 굽힘 방향을 확인하세요.",
            time(worst_jump.1), skel.bones[worst_jump.2].name, worst_jump.0
        ));
    }
    if worst_miss.0 > 0.02 {
        report.warnings.push(format!("{:.2}초: 손이 목표에 {:.0}cm 못 닿습니다. hand/offhand를 어깨에 가깝게 잡으세요.", time(worst_miss.1), 100.0 * worst_miss.0));
    }
    if worst_wrist.0 > 35.0 {
        report.warnings.push(format!("{:.2}초: 손목이 {:.0}도 꺾입니다(35도까지 자연스럽습니다). hand 위치나 weapon 방향을 바꾸세요.", time(worst_wrist.1), worst_wrist.0));
    }
    if worst_give.0 > 10.0 {
        report.warnings.push(format!(
            "{:.2}초: 손목이 버티는 만큼만 돌아가서 무기가 계획보다 {:.0}도 덜 갑니다. 무기를 쥔 각도와 맞도록 이때의 hand 위치와 weapon 방향을 함께 조정하세요.",
            time(worst_give.1), worst_give.0
        ));
    }
    for (k, (d, i)) in clash_worst.iter().enumerate().filter(|(_, w)| w.0 > 0.02) {
        let (a, b) = clash.names[k];
        // One line per pair of parts: the deepest.
        if (0..clash.names.len()).any(|o| clash.names[o] == (a, b) && (clash_worst[o].0, k) > (*d, o)) {
            continue;
        }
        if weapon.is_some() {
            if let Some((other, fraction)) = clash.weapon_point(k, clash_sample[k].0) {
                report.weapon_clashes.push(serde_json::json!({
                    "bone":skel.bones[other].name, "frame":*i,
                    "time":clash_sample[k].1/fps, "excess_m":*d*metres_per_unit(skel),
                    "position_along_shaft":fraction,
                }));
            }
        }
        report.warnings.push(format!("{:.2}초: {}{} {}{} {:.0}cm 파고듭니다.", time(*i), a, particle(a, "이", "가"), b, particle(b, "을", "를"), 100.0 * d));
    }
    report.wrist_bend_deg = worst_wrist.0;
    if !rolls.is_empty() {
        let (i, peak, span, step) = roll_summary(&rolls);
        let step30 = step * r30;
        report.wrist_roll = Some(serde_json::json!({
            "peak_s": key_time(i), "peak_abs_deg": peak, "span_deg": span, "max_step_30fps_deg": step30,
            "start_deg": rolls[0], "end_deg": rolls[rolls.len() - 1]
        }));
        // A small bend does not rule out a full turn. Prefer a new hand
        // and weapon plan over silently rolling the blade out of the cut.
        report.penalty += (peak - 75.0).max(0.0) * 0.5 + (span - 110.0).max(0.0) * 0.2 + (step30 - 28.0).max(0.0);
    }
    if weapon.is_none() {
        report.lowest_weapon_point = 0.0;
    } else if report.lowest_weapon_point < floor0 - 0.1 {
        report.warnings.push(format!("무기가 바닥 아래로 내려갑니다({:.0}cm).", 100.0 * report.lowest_weapon_point));
    }

    if let (Some(t), Some(w)) = (target, weapon) {
        // How near the striking end came to the enemy, so the plan need not be measured by hand.
        let unit = metres_per_unit(skel);
        let foot = t.foot(skel, p0(pelvis) * unit);
        let (end, other) = if use_butt { (w.butt, w.tip) } else { (w.tip, w.butt) };
        let points = |p: &[Transform]| {
            let m = skel.compute_world_matrices(p)[w.bone];
            (m.transform_point3(end) * unit, m.transform_point3(other) * unit)
        };
        let reach: Vec<_> = poses.iter().enumerate().map(|(i,p)| {
            let (end, other) = points(p);
            contact::Sample {time: key_time(i), end, other, gap: t.gap(foot, end, other, 0.35)}
        }).collect();
        let pace = |i: usize| {
            let (a, b) = (&reach[i.saturating_sub(1)], &reach[(i + 1).min(frames - 1)]);
            a.end.distance(b.end) / (b.time - a.time).max(1e-8) as f32
        };
        let fastest = (0..frames).map(pace).fold(0.0, f32::max);
        // Keep the existing fast keyframe fields for clients. A separate
        // contact query can see slower touches and contacts between keys.
        let nearest = |window: Option<(f32, f32)>| {
            (0..frames)
                .filter(|&i| window.is_none_or(|(at, half)| in_strike_window(key_time(i) as f32, at, half)))
                .filter(|&i| pace(i) >= 0.5 * fastest)
                .min_by(|&a, &b| reach[a].gap.total_cmp(&reach[b].gap))
        };
        let name = if use_butt { "자루 끝" } else { "끝" };
        if let Some(i) = nearest(None) {
            let round2 = |x: f32| (100.0 * f64::from(x)).round() / 100.0;
            let trace = contact::inspect(&reach, t, foot, strike, fastest, pace,
                |at| points(&crate::clip::sample_pose(skel, &clip, at)));
            let mut said = serde_json::json!({
                "time": round2(key_time(i) as f32), "gap": round2(reach[i].gap), "end_speed": round2(pace(i)),
                "height": round2(reach[i].end.y - floor0 * unit), "peak_speed": round2(fastest),
                "contact": trace.report(fastest),
            });
            if let Some((at, half)) = strike {
                // A signed error during the drive tells the next draft
                // whether to step further, change height, or turn. The
                // target is never moved to manufacture a successful hit.
                if let Some(j) = (0..frames).filter(|&j| {
                    fastest > 1e-5 && pace(j) >= 0.7 * fastest
                        && in_strike_window(key_time(j) as f32, at, half)
                }).min_by(|&a, &b| reach[a].gap.total_cmp(&reach[b].gap)
                    .then_with(|| pace(b).total_cmp(&pace(a)))) {
                    let (point, axis) = t.closest(foot, reach[j].end, reach[j].other, 0.35);
                    let delta = axis - point;
                    let front = crate::pose_tools::character_forward(skel, &skel.rest_pose());
                    let forward = Quat::from_rotation_y(-t.angle.to_radians()) * front;
                    let right = forward.cross(Vec3::Y);
                    said["drive"] = serde_json::json!({
                        "time":key_time(j), "speed_m_s":pace(j), "gap_m":reach[j].gap,
                        "to_axis_m":[delta.dot(right),delta.y,delta.dot(forward)]
                    });
                }
                let hit = nearest(strike).filter(|_| fastest > 1e-5);
                said["planned"] = serde_json::json!(round2(at));
                said["time_when_planned"] = serde_json::json!(hit.map(key_time));
                said["gap_when_planned"] = serde_json::json!(hit.map(|h| round2(reach[h].gap)));
                // A distance below 5 mm rounds to zero but might still be a miss.
                said["contact_when_planned"] = Value::Bool(hit.is_some_and(|h| reach[h].gap == 0.));
            }
            if let Some(hint) = trace.timing_hint(name) {
                report.warnings.push(hint);
            } else if let Some((at, gap)) = trace.miss() {
                let m = skel.compute_world_matrices(&crate::clip::sample_pose(skel, &clip, at));
                let advice = t.miss_advice(foot, position(&m[pelvis]) * unit,
                    m[w.bone].transform_point3(end) * unit, m[w.bone].transform_point3(other) * unit, 0.35);
                let when = strike.map(|(at, window)| format!("strike 시각({at:.2}초 ±{window:.2}) 안에 ")).unwrap_or_default();
                report.warnings.push(format!(
                    "{when}무기 {name}이 target에 닿지 않습니다. 가장 가까운 때({at:.3}초)에 {:.1}cm 빗나갑니다. {advice}",
                    100.0 * gap
                ));
            }
            report.timing_plan_check = Some(timing_plan_check(&steps, &k_hand, strike.map_or(time(i), |s| s.0), strike.is_some()));
            report.strike = Some(said);
        }
    }

    if let Some(lim) = &body {
        // What the engine could not settle by itself goes back to the plan.
        let times: Vec<f64> = (0..frames).map(key_time).collect();
        let found = check_body(skel, &times, &poses, lim, weapon)?;
        let ranges: Vec<_> = found.findings.iter().filter(|f| f.kind == "range").collect();
        for f in &ranges {
            report.penalty += 0.5 * (f.value - f.limit).max(0.0);
        }
        for f in ranges.iter().take(4) {
            report.warnings.push(format!("{} 사람 몸으로는 안 되는 자세입니다. 그 부위의 키를 줄이거나 골반과 발을 그쪽으로 옮기세요.", f.message));
        }
        // Speed and strength are set far past a person, so what is over them is a part that jumps.
        let sudden: Vec<_> = found.findings.iter().filter(|f| matches!(f.kind, "speed" | "strength")).collect();
        for f in &sudden {
            report.penalty += 10.0 * (f.value / f.limit.max(1e-6) - 1.0);
        }
        for f in sudden.iter().take(2) {
            report.warnings.push(f.message.clone());
        }
        let count = |kind: &str| found.counts.get(kind).copied().unwrap_or(0);
        report.body = Some(serde_json::json!({
            "counts": found.counts,
            "out_of_range": count("range"),
            "too_sudden": count("speed") + count("strength"),
            "sideways_drive_g": found.body_drive_g,
        }));
    }

    if let Some(warning) = report.two_handed.as_ref().and_then(|r| r["warning"].as_str()) {
        report.warnings.push(warning.to_owned());
    }
    Ok((clip, report))
}

/// Largest excursion from rest, continuous travel range and largest step.
pub(crate) fn roll_summary(angles: &[f32]) -> (usize, f32, f32, f32) {
    use crate::curve::unwrap_angle_deg;
    let (mut at, mut peak, mut step) = (0, 0.0, 0.0_f32);
    let mut prev = angles[0];
    let (mut lo, mut hi) = (prev, prev);
    for (i, &a) in angles.iter().enumerate() {
        let abs = unwrap_angle_deg(0.0, a).abs();
        if abs > peak {
            (at, peak) = (i, abs);
        }
        let turn = unwrap_angle_deg(prev, a);
        step = step.max((turn - prev).abs());
        lo = lo.min(turn);
        hi = hi.max(turn);
        prev = turn;
    }
    (at, peak, hi - lo, step)
}

/// How far a firm fist lets the weapon swing against the forearm, either way.
pub(crate) const WRIST: f32 = 0.52;

/// Where a heavy stick points when the hand drags it about: it wants to follow `intent`, but its far
/// end stays behind when the grip is pulled away and swings past when the grip slows. The hold is
/// loose while the weapon is dragged along and firm once it runs past, which is how a swing is caught.
fn trail(intent: &[Vec3], grip_accel: &[Vec3], fps: f32, inertia: f32, arm: &[Vec3], grip: Option<f32>) -> Vec<Vec3> {
    const SUB: usize = 8;
    let z = 0.75;
    let dt = 1.0 / (fps * SUB as f32);
    let (mut u, mut v) = (intent[0], Vec3::ZERO);
    let mut out = vec![u];
    for i in 1..intent.len() {
        let follow = (intent[i] - intent[i - 1]) * fps;
        for k in 1..=SUB {
            let s = k as f32 / SUB as f32;
            let want = intent[i - 1].lerp(intent[i], s).normalize_or(u);
            let pull = grip_accel[i - 1].lerp(grip_accel[i], s);
            let across = |x: Vec3| x - u * x.dot(u);
            let toward = across(want).normalize_or_zero() * u.angle_between(want);
            let w = TAU * if v.dot(toward) < 0.0 { 3.4 } else { 1.9 };
            v += (w * w * toward + 2.0 * z * w * (across(follow) - v) - across(pull) * inertia) * dt;
            v -= u * v.dot(u);
            u = (u + v * dt).normalize_or(want);
            // The coupled solve knows the actual elbow position. Only the
            // original solve needs to approximate it by a straight arm here.
            let Some(grip) = grip else { continue };
            let fore = arm[i - 1].lerp(arm[i], s).normalize_or(u);
            let off = u.angle_between(fore) - grip;
            let turn = fore.cross(u).normalize_or_zero();
            if off.abs() > WRIST && turn != Vec3::ZERO {
                u = Quat::from_axis_angle(turn, grip + off.signum() * WRIST) * fore;
                let away = turn.cross(u) * off.signum();
                v -= away * v.dot(away).max(0.0);
            }
        }
        out.push(u);
    }
    out
}

/// Near parallel aim, normalizing fore x aim can switch between opposite
/// sides of the wrist cone in one frame. Transport the preceding tangent
/// with the forearm, unwrap the angle around it and ease only the constrained
/// portion. Smoothing the 3D direction directly would cut through the cone.
fn wrist_path(aim: &[Vec3], fore: &[(Quat, Vec3)], grip: f32, fps: f32) -> Vec<Vec3> {
    let mut tangent = fore[0].1.any_orthonormal_vector();
    let mut angle = 0.0;
    let mut azimuth = Vec::new();
    let mut radius = Vec::new();
    let mut weight = Vec::new();
    let mut directions = Vec::new();
    for (i, &want) in aim.iter().enumerate() {
        let axis = fore[i].1;
        if i > 0 {
            tangent = Quat::from_rotation_arc(fore[i - 1].1, axis) * tangent;
        }
        // A tiny projection of a near-parallel vector is mostly roundoff.
        // Keep the transported tangent there, including at the opposite pole.
        tangent = tangent.reject_from_normalized(axis).normalize_or(axis.any_orthonormal_vector());
        let projected = axis.cross(want);
        let next = if projected.length_squared() < 1e-8 {
            tangent
        } else {
            projected.cross(axis).normalize_or(tangent)
        };
        angle += axis.dot(tangent.cross(next)).atan2(tangent.dot(next));
        tangent = next;
        azimuth.push(angle);
        directions.push(next);
        // Only the angular distance is needed here. Do not reconstruct a
        // rotation axis from a vanishing cross product at either pole.
        let offset = axis.angle_between(want) - grip;
        let free = 0.35;
        let u = (offset.abs() - free) / (WRIST - free);
        let held = if u <= 0.0 { offset } else { offset.signum() * (free + (WRIST - free) * u.tanh()) };
        radius.push(grip + held);
        weight.push(smoothstep(u));
    }
    let smoothed = blur(&azimuth, fps * 0.065);
    let near_axis: Vec<_> = aim.iter().zip(fore).map(|(v, f)| smoothstep((0.45 - f.1.cross(*v).length()) / 0.35)).collect();
    let singular = blur(&near_axis, fps * 0.065);
    let bend = blur(&azimuth, fps * 0.030);
    let influenced = blur(&weight, fps * 0.055);
    let reach = blur(&radius, fps * 0.030);
    (0..aim.len()).map(|i| {
        let axis = fore[i].1;
        let mix = if i == 0 || i + 1 == aim.len() { 0.0 } else { (influenced[i] * 1.8).clamp(0.0, 1.0) };
        let pole = (singular[i] * 2.0).clamp(0.0, 1.0);
        let turn = (bend[i] + (smoothed[i] - bend[i]) * pole - azimuth[i]) * mix;
        let side = Quat::from_axis_angle(axis, turn) * directions[i];
        let side = side.reject_from_normalized(axis).normalize_or(directions[i]);
        // Mirrored blur at the clip ends can overshoot the original bounds.
        let angle = (radius[i] + mix * (reach[i] - radius[i])).clamp((grip - WRIST).max(0.0), (grip + WRIST).min(std::f32::consts::PI));
        let (s, c) = angle.sin_cos();
        (axis * c + side * s).normalize_or(aim[i])
    }).collect()
}

/// Apply only the roll added by this motion, on top of the authored
/// starting twist. Binding axes and signed weights come from twist.rs.
fn spread_roll(pose: &mut [Transform], start: &[Transform], bindings: &[crate::twist::TwistBinding]) {
    for b in bindings {
        let delta = start[b.driver_bone].rotation.inverse() * pose[b.driver_bone].rotation;
        let turn = crate::twist::signed_twist(delta, b.driver_local_axis);
        if turn.abs() > 1e-5 {
            let roll = Quat::from_axis_angle(b.twist_local_axis, turn * b.weight);
            pose[b.twist_bone].rotation = (start[b.twist_bone].rotation * roll).normalize();
        }
    }
}

/// Signed angle of `q` about `axis`, degrees within half a turn.
fn turn_about(q: Quat, axis: Vec3) -> f32 {
    let a = 2.0 * Vec3::new(q.x, q.y, q.z).dot(axis).atan2(q.w).to_degrees();
    a - (a / 360.0).round() * 360.0
}

/// A shaft may roll in the fist without changing where it points. Out of all rolls this picks the
/// smooth run that keeps the wrist straight and the forearm within its natural twist; the first and
/// last frames stay as they are. `cut` is a blade's edge in the hand's space and, per frame, the way
/// it travels, as long as that matters (0 to 1): the edge then leads the swing.
fn roll_grip(held: &[Quat], shaft: Vec3, fingers: Vec3, fore: &[(Quat, Vec3)], rest: &Transform, cut: Option<(Vec3, &[Vec3], &str, bool)>, r30: f32, free_roll: bool) -> Vec<Quat> {
    const N: usize = 36;
    let step = 360.0 / N as f32;
    let axis = rest.translation.normalize_or(Vec3::X);
    // Carried along without rolling, so a roll of zero means the same thing on every frame.
    let mut base = vec![held[0]];
    for i in 1..held.len() {
        let p = base[i - 1];
        base.push((Quat::from_rotation_arc((p * shaft).normalize(), (held[i] * shaft).normalize()) * p).normalize());
    }
    let last = held.len() - 1;
    let rolled = |i: usize, deg: f32| Quat::from_axis_angle((base[i] * shaft).normalize(), deg.to_radians()) * base[i];
    let finish = turn_about(held[last] * base[last].inverse(), (base[last] * shaft).normalize());
    let cost = |i: usize, k: usize| -> f32 {
        let q = rolled(i, k as f32 * step);
        let bend = (q * fingers).angle_between(fore[i].1).to_degrees();
        let twist = turn_about(fore[i].0.inverse() * q * rest.rotation.inverse(), axis).abs();
        let slap = cut.filter(|(_, way, ..)| way[i] != Vec3::ZERO).map_or(0.0, |(edge, way, mode, double)| {
            let off = (q * edge).angle_between(way[i]).to_degrees();
            (edge_error(off, mode, double) / 20.0).powi(2) * way[i].length()
        });
        // An unedged implement can roll to spare the wrist.
        let bend_scale = if free_roll { 15.0 } else { 35.0 };
        (bend / bend_scale).powi(2) + ((twist - 60.0).max(0.0) / 30.0).powi(2) + slap
    };
    let apart = |a: usize, b: usize| {
        let d = (b + N - a) % N;
        if d > N / 2 { d as f32 - N as f32 } else { d as f32 }
    };
    let goal = ((finish / step).round() as isize).rem_euclid(N as isize) as usize;
    let mut best: Vec<f32> = (0..N).map(|k| if k == 0 { 0.0 } else { f32::MAX }).collect();
    let mut from: Vec<[usize; N]> = Vec::with_capacity(last);
    for i in 1..=last {
        let mut back = [0usize; N];
        let mut next = vec![f32::MAX; N];
        for k in 0..N {
            let (p, c) = (0..N)
                .filter(|&p| best[p] < f32::MAX && apart(p, k).abs() <= 3.0)
                .map(|p| (p, best[p] + 0.35 * apart(p, k).powi(2)))
                .min_by(|a, b| a.1.total_cmp(&b.1))
                .unwrap_or((k, f32::MAX));
            back[k] = p;
            if c < f32::MAX {
                next[k] = c + cost(i, k);
            }
        }
        from.push(back);
        best = next;
    }
    if best[goal] == f32::MAX {
        return held.to_vec();
    }
    let mut path = vec![goal];
    for back in from.iter().rev() {
        path.push(back[path[path.len() - 1]]);
    }
    path.reverse();
    let mut deg = vec![0.0_f32];
    for w in path.windows(2) {
        deg.push(deg[deg.len() - 1] + apart(w[0], w[1]) * step);
    }
    deg[last] += finish - goal as f32 * step - ((finish - goal as f32 * step) / 360.0).round() * 360.0;
    blur(&deg, 2.0 * r30).iter().enumerate().map(|(i, d)| rolled(i, *d)).collect()
}

/// Pairs of things that must not pass through each other, and how deep each pair is in a pose.
struct Clash {
    /// Body boxes, then the boxes of held things.
    body: Vec<Guard>,
    /// Test points on a bone, with the boxes they must stay out of as `(box, pair)`.
    probes: Vec<(usize, Vec<Vec3>, Vec<(usize, usize)>)>,
    /// One pair per box, so that touching the shin at rest does not excuse cutting the thigh.
    names: Vec<(&'static str, &'static str)>,
}

impl Clash {
    fn new(skel: &Skeleton, weapon: Option<Weapon>, solids: &Solids, chest: usize, head: usize, arms: &[Arm; 2], legs: &[Leg; 2]) -> Self {
        let under = |mut b: usize, top: usize| loop {
            if b == top {
                return true;
            }
            match skel.bones[b].parent {
                Some(p) => b = p,
                None => return false,
            }
        };
        let part = |b: usize| -> &'static str {
            for s in [0, 1] {
                if under(b, arms[s].lower) {
                    return ["왼팔뚝", "오른팔뚝"][s];
                }
                if under(b, arms[s].upper) {
                    return ["왼위팔", "오른위팔"][s];
                }
                if under(b, legs[s].thigh) {
                    return ["왼다리", "오른다리"][s];
                }
            }
            if under(b, head) || (under(b, chest) && b != chest) { "머리" } else { "몸통" }
        };
        let body: Vec<Guard> = solids.body.iter().chain(&solids.held).cloned().collect();
        let mut c = Self { body, probes: Vec::new(), names: Vec::new() };
        let mut add = |name: &'static str, bone: usize, points: Vec<Vec3>, against: &[&'static str]| {
            let mut list = Vec::new();
            for (k, g) in c.body.iter().enumerate() {
                let p = if k < solids.body.len() { part(g.bone) } else { "든 물건" };
                if against.contains(&p) {
                    list.push((k, c.names.len()));
                    c.names.push((name, p));
                }
            }
            c.probes.push((bone, points, list));
        };
        let trunk = ["몸통", "머리", "왼다리", "오른다리"];
        if let Some(w) = weapon {
            let shaft = (0..=48).map(|k| w.tip.lerp(w.butt, k as f32 / 48.0)).collect();
            add("무기", w.bone, shaft, &["몸통", "머리", "왼다리", "오른다리", "왼위팔", "왼팔뚝", "든 물건"]);
        }
        for h in &solids.held {
            if under(h.bone, arms[0].upper) {
                add("든 물건", h.bone, h.sheet(), &["몸통", "머리", "왼다리", "오른다리", "오른위팔", "오른팔뚝"]);
            } else {
                add("든 물건", h.bone, h.sheet(), &trunk);
            }
        }
        // Forearms against the body, shins against the other leg.
        let along = |child: usize, from: f32| -> Vec<Vec3> {
            let end = skel.bones[child].rest_local.translation;
            (0..=8).map(|k| end * (from + (1.0 - from) * k as f32 / 8.0)).collect()
        };
        for s in [0, 1] {
            add(["왼팔뚝", "오른팔뚝"][s], arms[s].lower, along(arms[s].hand, 0.35), &trunk);
            add(["왼다리", "오른다리"][s], legs[s].calf, along(legs[s].foot, 0.0), &[["오른다리", "왼다리"][s]]);
        }
        c
    }

    // When a weapon is present its shaft is the first probe. The sample
    // order is tip to butt, opposite the public axis in review_attack.
    fn weapon_point(&self, pair: usize, sample: usize) -> Option<(usize, f32)> {
        let (_, points, checks) = self.probes.first()?;
        let &(index, _) = checks.iter().find(|(_, id)| *id == pair)?;
        let end = points.len().checked_sub(1)?;
        if end == 0 || sample > end { return None; }
        Some((self.body[index].bone, (end - sample) as f32 / end as f32))
    }

    /// Depth (metres, negative when apart) and sample index for every pair.
    fn depths(&self, world: &[Mat4]) -> Vec<(f32, usize)> {
        let boxes: Vec<(Mat4, f32)> = self
            .body
            .iter()
            .map(|g| {
                let m = world[g.bone] * g.local;
                (m.inverse(), m.transform_vector3(Vec3::X).length())
            })
            .collect();
        let mut out = vec![(-1.0_f32, 0usize); self.names.len()];
        for (bone, points, list) in &self.probes {
            for (sample, p) in points.iter().map(|p| world[*bone].transform_point3(*p)).enumerate() {
                for &(k, id) in list {
                    let (inverse, scale) = boxes[k];
                    let q = inverse.transform_point3(p);
                    let d = (q - self.body[k].min).min(self.body[k].max - q).min_element() * scale;
                    if d > out[id].0 { out[id] = (d, sample); }
                }
            }
        }
        out
    }
}

/// Korean particle that fits the last syllable of `word`.
fn particle<'a>(word: &str, closed: &'a str, open: &'a str) -> &'a str {
    let last = word.chars().last().map_or(0, |c| (c as u32).wrapping_sub(0xAC00));
    if last < 11172 && last % 28 != 0 { closed } else { open }
}

/// Only known knuckles give evidence for naming the outward edge. A socket or IK child does not.
pub(crate) fn knuckle_axis(skel: &Skeleton, hand: usize) -> Option<Vec3> {
    let side = ["L", "R"].into_iter().find(|s| bone_for_role(skel, &format!("Hand_{s}")) == Some(hand))?;
    let world = skel.compute_world_matrices(&skel.rest_pose());
    let local = world[hand].inverse();
    ["Index", "Middle", "Ring", "Pinky"].into_iter()
        .filter_map(|finger| bone_for_role(skel, &format!("{finger}1_{side}")))
        .map(|i| local.transform_point3(position(&world[i])))
        .sum::<Vec3>().try_normalize()
}

/// Wrist solver fallback for rigs without fingers. Never use this to label the edge.
fn axis_of_hand(skel: &Skeleton, hand: usize) -> Vec3 {
    let kids: Vec<Vec3> = skel
        .bones
        .iter()
        .filter(|b| b.parent == Some(hand))
        .map(|b| b.rest_local.translation)
        .collect();
    let sum: Vec3 = kids.iter().sum();
    sum.try_normalize().unwrap_or(Vec3::X)
}

#[cfg(test)]
mod tests {
    use super::{look_round, wrist_path, Quat, Vec3, WRIST};
    use super::HandPath;
    use serde_json::json;

    #[test]
    fn arc_keeps_the_arm_open_and_preserves_authored_holds() {
        let keys = vec![(0.0, [0.5, 0., 0.]), (0.3, [0.5, 0., 0.]), (0.8, [0., 0., 0.5]), (1., [-0.3, 0., 0.])];
        let cartesian = HandPath::new(keys.clone(), &json!(false), "hand").unwrap();
        let path = HandPath::new(keys.clone(), &json!(true), "hand").unwrap();
        for (time, value) in keys {
            assert_eq!(path.at(time), Vec3::from_array(value));
        }
        assert!(cartesian.at(0.55).length() < 0.42);
        for i in 0..=1000 {
            let t = i as f32 / 1000.;
            let arm = path.at(t);
            if t < 0.3 {
                assert!(arm.distance(Vec3::X * 0.5) < 1e-5);
            }
            if t <= 0.8 {
                assert!((arm.length() - 0.5).abs() < 1e-5);
            }
            assert!((0.29999..=0.50001).contains(&arm.length()));
        }
        let v0 = (path.at(0.8) - path.at(0.7999)) * 1e4;
        let v1 = (path.at(0.8001) - path.at(0.8)) * 1e4;
        assert!(v0.length() > 1. && v0.distance(v1) < 0.02, "{v0:?} {v1:?}");
    }

    #[test]
    fn an_ambiguous_arc_needs_a_waypoint_but_a_straight_path_does_not() {
        for end in [[0., 0., 0.], [-0.5, 0., 0.]] {
            let keys = vec![(0., [0.5, 0., 0.]), (1., end)];
            assert!(HandPath::new(keys.clone(), &json!(true), "hand").is_err());
            assert!(HandPath::new(keys, &json!(null), "hand").unwrap().at(0.5).is_finite());
        }
    }

    #[test]
    fn ordered_strike_window_includes_boundary_keys_but_not_adjacent_frames() {
        // A 20 ms half-window at 30 fps used to include both 33 ms neighbours.
        assert!(!super::in_strike_window(26.0 / 30.0, 0.9, 0.02));
        assert!(!super::in_strike_window(28.0 / 30.0, 0.9, 0.02));
        assert!(super::in_strike_window(27.0 / 30.0, 0.9, 0.02));
        assert!(super::in_strike_window(24.0 / 30.0, 0.9, 0.1));
        assert!(super::in_strike_window(30.0 / 30.0, 0.9, 0.1));
    }

    #[test]
    fn wrist_roll_span_tracks_revolutions_across_the_angle_boundary() {
        let span = |values: &[f32]| super::roll_summary(values).2;
        assert_eq!(super::roll_summary(&[178., -179., -164.]), (1, 179., 18., 15.));
        assert_eq!(span(&[179., -179., 178.]), 3.0);
        assert_eq!(span(&[0., 90., -180., -90., 0., 90., -180., -90., 0.]), 720.0);
        assert_eq!(span(&[0., -90., -180., 90., 0.]), 360.0);
        assert_eq!(span(&[15., 15.]), 0.0);
    }

    #[test]
    fn roll_grip_leads_with_the_only_sharp_edge() {
        let mut way = vec![Vec3::ZERO; 80];
        way[20..60].fill(-Vec3::X);
        let rolled = super::roll_grip(&[Quat::IDENTITY; 80], Vec3::Y, Vec3::Z,
            &[(Quat::IDENTITY, -Vec3::Z); 80], &crate::skeleton::Transform::IDENTITY,
            Some((Vec3::X, &way, "auto", false)), 1.0, false);
        assert!((rolled[40] * Vec3::X).dot(-Vec3::X) > 0.9);
    }

    #[test]
    fn almost_parallel_oblique_aim_stays_on_the_wrist_cone() {
        let axis = Vec3::new(0.7, -0.4, 0.3).normalize();
        let grip = 61_f32.to_radians();
        for sign in [-1., 1.] {
            let aim: Vec<_> = (0..41).map(|i| {
                let noise = if i % 2 == 0 { 1e-6 } else { -1e-6 };
                (axis * sign + Vec3::Y * noise).normalize()
            }).collect();
            let path = wrist_path(&aim, &vec![(Quat::IDENTITY, axis); aim.len()], grip, 60.);
            for dir in &path {
                assert!((dir.angle_between(axis) - grip).abs() <= WRIST + 1e-5, "{dir}");
                assert!(dir.distance(path[0]) < 1e-4, "{dir}");
            }
        }
    }

    #[test]
    fn parallel_aim_crosses_the_wrist_cone_without_a_one_frame_reversal() {
        let grip = 61_f32.to_radians();
        let aim: Vec<_> = (-25..=25)
            .map(|i| Vec3::new(i as f32 * 0.01, 0., 1.).normalize())
            .collect();
        let fore = vec![(Quat::IDENTITY, Vec3::Z); aim.len()];
        let path = wrist_path(&aim, &fore, grip, 60.);
        for pair in path.windows(2) {
            let step = pair[0].angle_between(pair[1]).to_degrees();
            assert!(step < 11., "shaft jumped {step} degrees");
            assert!((pair[0].angle_between(Vec3::Z) - grip).abs() <= WRIST + 1e-4);
        }
        assert!(path.first().unwrap().x < -0.5 && path.last().unwrap().x > 0.5);
    }

    #[test]
    fn the_head_turns_to_an_enemy_behind_over_the_shoulder_the_chest_gives() {
        // A guard stance: the head looks ahead, the chest is turned 60 degrees to the right of it.
        // The enemy straight behind is then nearer over the right shoulder, also once the chest
        // has wound 30 degrees back to the left.
        assert_eq!(look_round(173.0, 60.0), 173.0);
        assert_eq!(look_round(173.0, 30.0), 173.0);
        // Wound far enough that the back is past the enemy, it is the left shoulder.
        assert_eq!(look_round(173.0, -20.0), -187.0);
        // And once the body has come round, the same enemy is a turn further on.
        assert_eq!(look_round(173.0, 400.0), 533.0);
        // Dead behind the chest, the angle goes as the plan wrote it.
        assert_eq!(look_round(180.0, 0.0), 180.0);
        assert_eq!(look_round(-180.0, 0.0), -180.0);
    }
}
