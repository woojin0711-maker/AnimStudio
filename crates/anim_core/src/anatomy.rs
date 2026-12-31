//! Human body limits: how far each joint turns, how fast and how hard muscle can drive it, and
//! bones that keep their length.
//!
//! Angles are read the way a clinician reads them: how far the limb leans from the neutral
//! standing pose toward front / outside / back / inside, and how far it twists about itself. They
//! are measured against the rest pose, so one table fits any humanoid rig.

use std::collections::BTreeMap;
use std::f32::consts::FRAC_PI_2;
use std::rc::Rc;

use glam::{EulerRot, Mat4, Quat, Vec3};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::compose::Weapon;
use crate::ik::{anatomical_limit_overrides, apply_world_rotation_delta, joint_limit_overrides, AnatomicalJointLimit, JointLimit, SURE_FOLD};
use crate::layer::LayerStack;
use crate::limbs::read_body;
use crate::motion_ops::bone_for_role;
use crate::skeleton::{Skeleton, Transform};

const ANGLE_EPS: f32 = 0.002;
// Reporting tolerance is never added to the previous pose during editing.
const REPORT_EPS: f32 = 0.25;
pub(crate) const G: f32 = 9.81;

// Raw GLB skeletons have no reliable unit flag. Keep the centimetre
// heuristic separate from the size normalization used for anatomical limits.
fn raw_scale(skel: &Skeleton) -> f32 {
    let world = skel.compute_world_matrices(&skel.rest_pose());
    crate::physics::raw_body_scale(skel, &world)
}

fn centimetres(scale: f32) -> bool {
    (20.0..=600.0).contains(&scale)
}

/// Physical distances such as loop error must not shrink for large characters.
pub fn physical_metres_per_unit(skel: &Skeleton) -> f32 {
    if centimetres(raw_scale(skel)) {
        0.01
    } else {
        1.0
    }
}

pub(crate) fn metres_per_unit(skel: &Skeleton) -> f32 {
    let scale = raw_scale(skel);
    if centimetres(scale) {
        return 0.01;
    }
    let scale = scale.clamp(0.05, 20.0);
    if (0.5..=2.0).contains(&scale) {
        1.0
    } else {
        1.0 / scale
    }
}

/// One joint. A zero speed or torque is not checked.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct JointLimits {
    /// Degrees the limb may lean from neutral toward [front, outside, back, inside].
    pub swing: [f32; 4],
    /// Degrees it may twist about itself [inward, outward].
    pub twist: [f32; 2],
    /// Degrees per second [leaning, twisting].
    pub speed: [f32; 2],
    /// Newton metres [bending, twisting].
    pub torque: [f32; 2],
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BodyLimits {
    /// Pelvis to chest: [bend forward, lean left, arch back, lean right], twist [left, right].
    pub spine: JointLimits,
    /// Chest to head, same directions.
    pub neck: JointLimits,
    /// [forward, shrug up, back, down].
    pub clavicle: JointLimits,
    /// Upper arm against the chest, collarbone included: [raise forward, raise sideways, reach
    /// back, cross the body].
    pub shoulder: JointLimits,
    /// [bend, sideways, bend backward, sideways].
    pub elbow: JointLimits,
    /// [toward the palm, toward the thumb, toward the back of the hand, toward the little
    /// finger]; twist is the forearm's roll [palm down, palm up].
    pub wrist: JointLimits,
    /// [raise forward with the knee bent, spread, reach back, cross].
    pub hip: JointLimits,
    /// [bend backward, sideways, bend, sideways].
    pub knee: JointLimits,
    /// [toes up with the knee bent, toes out, toes down, toes in]; twist [sole in, sole out].
    pub ankle: JointLimits,
    /// A finger's knuckles: [curl toward the palm, sideways, bend back, sideways]. A proposal, not
    /// a measurement; only the joint-limit clamp reads it.
    #[serde(default = "finger_limits")]
    pub finger: JointLimits,
    /// Wrist `swing` while the hand holds a weapon firmly.
    pub wrist_grip: [f32; 4],
    /// Hip forward lean with the knee straight: the hamstrings run out.
    pub hip_front_knee_straight: f32,
    /// Ankle toes-up with the knee straight: the calf muscle runs out.
    pub ankle_front_knee_straight: f32,
    /// Degrees past a range that still pass. People differ by about this much.
    pub slack_deg: f32,
    /// Scales every speed and torque: 1 is a strong adult. The default is far past that on
    /// purpose, see `Default`.
    pub strength: f32,
    pub body_kg: f32,
    pub weapon_kg: f32,
    /// Sideways drive the ground gives per unit of weight on it: 1 for shoes on a floor. The
    /// default is far past that on purpose, see `Default`.
    pub friction: f32,
    /// Share of its length a bone may change.
    pub bone_stretch: f32,
}

impl Default for BodyLimits {
    /// The joint ranges of a healthy young adult. Speed, strength and floor grip are set several
    /// times past a person: an attack made for a game is that much stronger on purpose (the
    /// knight's composed attacks need 4 to 5 times a person's strength and push off at 3 to 5 g),
    /// so these are there to catch a part that jumps, not to hold a monster to human muscle.
    /// `strength` 1 and `friction` 1 give the human check the sources below describe.
    ///
    /// Ranges: CDC normal joint range study (Soucie 2011), Roaas 1982, Boone & Azen 1979,
    /// PMC419508 (neck), Troke 2005 with doi:10.1016/j.jbiomech.2018.07.041 (spine), AAOS
    /// reference values where nothing was measured. Sideways elbow and knee and toes in/out are
    /// allowances for rigs, not measurements.
    /// Tied ranges: PMC3541198 (hamstrings), Baumbach 2014 (calf). The ankle's toes-up range is
    /// the one with weight on the foot (about 25 degrees with the knee straight, 40 bent), not
    /// the 10 to 20 measured lying down: a foot that bends that far in a motion is standing.
    /// Those two numbers are recalled from Baumbach 2014, not re-read; captured walking on the
    /// test rig reaches 38. A gripping hand keeps most of
    /// its wrist range (doi:10.1016/j.jhsa.2008.04.034) but a firm grip is only strong within
    /// the 40 degrees daily tasks use (Ryu 1991), so that is the limit here.
    /// Speeds: PMC5260637, one joint moving alone, mean plus two deviations; shoulder twist from
    /// tennis serves and volleyball spikes (PMC3445065), trunk from pitching and bat swings
    /// (PMC3445080), neck from doi:10.1186/1471-2474-11-222. A throw passes these several times
    /// over through whip action, so raise `strength` for one.
    /// Torques: doi:10.1007/s00421-011-1975-3, PMC4207149 (shoulder twist), PMC5833971 (trunk),
    /// mean plus two deviations. The trunk's twisting torque was not found in a source.
    fn default() -> Self {
        let j = |swing, twist, speed, torque| JointLimits { swing, twist, speed, torque };
        Self {
            spine: j([85.0, 30.0, 30.0, 30.0], [40.0, 40.0], [450.0, 900.0], [300.0, 120.0]),
            neck: j([50.0, 45.0, 70.0, 45.0], [70.0, 70.0], [530.0, 530.0], [0.0, 0.0]),
            clavicle: j([20.0, 45.0, 20.0, 10.0], [45.0, 45.0], [0.0, 0.0], [0.0, 0.0]),
            shoulder: j([170.0, 165.0, 50.0, 30.0], [100.0, 90.0], [1350.0, 2500.0], [110.0, 55.0]),
            elbow: j([145.0, 10.0, 5.0, 10.0], [0.0, 0.0], [2000.0, 0.0], [75.0, 0.0]),
            wrist: j([75.0, 20.0, 65.0, 30.0], [80.0, 85.0], [2500.0, 0.0], [30.0, 0.0]),
            hip: j([125.0, 40.0, 15.0, 25.0], [60.0, 65.0], [1000.0, 0.0], [0.0, 0.0]),
            knee: j([5.0, 10.0, 140.0, 10.0], [20.0, 30.0], [2050.0, 0.0], [0.0, 0.0]),
            ankle: j([40.0, 30.0, 50.0, 30.0], [30.0, 20.0], [1300.0, 0.0], [0.0, 0.0]),
            finger: finger_limits(),
            wrist_grip: [40.0, 20.0, 45.0, 27.0],
            hip_front_knee_straight: 80.0,
            ankle_front_knee_straight: 25.0,
            slack_deg: 10.0,
            strength: 8.0,
            body_kg: 75.0,
            weapon_kg: 2.0,
            friction: 4.0,
            bone_stretch: 0.02,
        }
    }
}

fn finger_limits() -> JointLimits {
    JointLimits { swing: [100.0, 20.0, 10.0, 20.0], twist: [0.0, 0.0], speed: [0.0, 0.0], torque: [0.0, 0.0] }
}

impl BodyLimits {
    /// The default with `overrides` (the same shape, any part of it) laid over it.
    pub fn with_overrides(overrides: &Value) -> Result<Self, String> {
        fn lay(under: &mut Value, over: &Value) {
            match (under, over) {
                (Value::Object(u), Value::Object(o)) => {
                    for (k, v) in o {
                        lay(u.entry(k.clone()).or_insert(Value::Null), v);
                    }
                }
                (u, o) => *u = o.clone(),
            }
        }
        let mut v = serde_json::to_value(Self::default()).map_err(|e| e.to_string())?;
        if !overrides.is_null() {
            lay(&mut v, overrides);
        }
        serde_json::from_value(v).map_err(|e| format!("limits: {e}"))
    }

    /// How far the toes come up at a knee bent by `knee` degrees, slack not included: the calf
    /// muscle crosses both joints and lets go as the knee folds.
    pub(crate) fn ankle_front(&self, knee: f32) -> f32 {
        self.ankle_front_knee_straight + (self.ankle.swing[0] - self.ankle_front_knee_straight) * (knee / 30.0).clamp(0.0, 1.0)
    }

    fn of(&self, kind: Kind) -> JointLimits {
        match kind {
            Kind::Spine => self.spine,
            Kind::Neck => self.neck,
            Kind::Clavicle => self.clavicle,
            Kind::Shoulder => self.shoulder,
            Kind::Elbow => self.elbow,
            Kind::Wrist => self.wrist,
            Kind::Hip => self.hip,
            Kind::Knee => self.knee,
            Kind::Ankle => self.ankle,
            Kind::Finger => self.finger,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    Spine,
    Neck,
    Clavicle,
    Shoulder,
    Elbow,
    Wrist,
    Hip,
    Knee,
    Ankle,
    /// Only the joint-limit clamp binds these, see [`finger_joints`].
    Finger,
}

impl Kind {
    /// The joint, leaning toward [front, outside, back, inside], twisting [inward, outward].
    #[rustfmt::skip]
    fn words(self) -> (&'static str, [&'static str; 4], [&'static str; 2]) {
        const TRUNK: [&str; 4] = ["앞으로 숙임", "왼쪽으로 기욺", "뒤로 젖힘", "오른쪽으로 기욺"];
        const TURN: [&str; 2] = ["왼쪽으로 돌림", "오른쪽으로 돌림"];
        const ROLL: [&str; 2] = ["안쪽으로 돌림", "바깥쪽으로 돌림"];
        match self {
            Kind::Spine => ("허리", TRUNK, TURN),
            Kind::Neck => ("목", TRUNK, TURN),
            Kind::Clavicle => ("쇄골", ["앞으로 내밈", "위로 으쓱", "뒤로 당김", "아래로 내림"], ROLL),
            Kind::Shoulder => ("어깨", ["앞으로 듦", "옆으로 벌림", "뒤로 젖힘", "몸 안쪽으로 모음"], ROLL),
            Kind::Elbow => ("팔꿈치", ["굽힘", "옆으로 꺾임", "뒤로 꺾임", "옆으로 꺾임"], ROLL),
            Kind::Wrist => ("손목", ["손바닥 쪽으로 굽힘", "엄지 쪽으로 꺾음", "손등 쪽으로 젖힘", "새끼손가락 쪽으로 꺾음"], ["아래팔 엎침", "아래팔 뒤침"]),
            Kind::Hip => ("고관절", ["앞으로 듦", "옆으로 벌림", "뒤로 뻗음", "안쪽으로 모음"], ROLL),
            Kind::Knee => ("무릎", ["앞으로 꺾임", "옆으로 꺾임", "굽힘", "옆으로 꺾임"], ROLL),
            Kind::Ankle => ("발목", ["발등 쪽으로 당김", "발끝 바깥으로", "발바닥 쪽으로 폄", "발끝 안으로"], ["발바닥 안쪽으로", "발바닥 바깥쪽으로"]),
            Kind::Finger => ("손가락", ["굽힘", "옆으로 꺾임", "뒤로 꺾임", "옆으로 꺾임"], ROLL),
        }
    }

}

#[derive(Clone)]
struct Joint {
    kind: Kind,
    name: String,
    /// +1 left or centre, -1 right.
    side: f32,
    /// Bone whose frame the angle is read in.
    parent: usize,
    /// Bones that turn together, the measured one last.
    chain: Vec<usize>,
    /// The limb's neutral direction and the directions called front and outside, as they lie
    /// in the world at rest.
    axis: Vec3,
    front: Vec3,
    out: Vec3,
    /// Turns the limb from where it rests to neutral (arms rest spread, neutral hangs).
    to_neutral: Quat,
    /// World rotations of `parent` and the measured bone at rest.
    rest: (Quat, Quat),
    grips: bool,
    /// Twist the rest pose already holds (a forearm that rests rolled palm-back), inward positive.
    twist_rest: f32,
    /// For an ankle: the way the shin points at rest.
    shin: Vec3,
    /// Point masses this joint carries.
    load: Vec<usize>,
}

#[derive(Debug, Clone, Copy)]
struct Reading {
    /// Rotation from neutral, in the parent's frame.
    q: Quat,
    /// Where the limb points in that frame (for the wrist, with the forearm's roll taken out).
    d: Vec3,
    lean: f32,
    /// 0 front, 90 outside, 180 back, -90 inside.
    toward: f32,
    /// Inward positive.
    twist: f32,
    /// Where the limb points in the world, and how far the parent has turned from rest.
    limb: Vec3,
    parent_turn: Quat,
}

fn rot(m: &Mat4) -> Quat {
    m.to_scale_rotation_translation().1
}

impl Joint {
    fn twist_sign(&self) -> f32 {
        // About the foot's length, turning the sole inward runs the other way.
        self.side * if self.kind == Kind::Ankle { -1.0 } else { 1.0 }
    }

    fn read(&self, world: &[Mat4]) -> Reading {
        self.read_turned(rot(&world[self.parent]), rot(&world[self.chain[self.chain.len() - 1]]))
    }

    /// The same from the world rotations of the parent and of the measured bone alone.
    fn read_turned(&self, parent: Quat, measured: Quat) -> Reading {
        let parent_turn = parent * self.rest.0.inverse();
        let turn = measured * self.rest.1.inverse();
        let q = (parent_turn.inverse() * turn * self.to_neutral.inverse()).normalize();
        let v = Vec3::new(q.x, q.y, q.z).dot(self.axis);
        let twist = Quat::from_xyzw(self.axis.x * v, self.axis.y * v, self.axis.z * v, q.w);
        let twist = if twist.length_squared() < 1e-12 { Quat::IDENTITY } else { twist.normalize() };
        let limb = (q * twist.inverse()) * self.axis;
        // The forearm rolls above the wrist, so the palm side turns with it.
        let d = if self.kind == Kind::Wrist { twist.inverse() * limb } else { limb };
        let angle = 2.0 * v.atan2(q.w).to_degrees();
        Reading {
            q,
            d,
            lean: self.axis.angle_between(d).to_degrees(),
            toward: d.dot(self.out).atan2(d.dot(self.front)).to_degrees(),
            twist: ((angle + 180.0).rem_euclid(360.0) - 180.0) * self.twist_sign(),
            limb: parent_turn * limb,
            parent_turn,
        }
    }

    fn hinge(&self) -> bool {
        matches!(self.kind, Kind::Elbow | Kind::Knee | Kind::Finger)
    }

    /// A hinge's bend in its own plane (toward front positive) and its slant out of that plane
    /// (toward outside positive).
    fn hinge_angles(&self, d: Vec3) -> (f32, f32) {
        (d.dot(self.front).atan2(d.dot(self.axis)).to_degrees(), d.dot(self.out).clamp(-1.0, 1.0).asin().to_degrees())
    }

    /// How far the limb leans toward [front, outside, back, inside]. A hinge bends in its plane
    /// and may slant out of it at once, an ankle lifts and turns at once; any other joint leans
    /// one way at a time.
    fn leans(&self, d: Vec3) -> [f32; 4] {
        let mut out = [0.0; 4];
        let (lean, toward) = (self.axis.angle_between(d).to_degrees(), d.dot(self.out).atan2(d.dot(self.front)).to_degrees());
        let (bend, slant) = match self.kind {
            Kind::Elbow | Kind::Knee | Kind::Finger => self.hinge_angles(d),
            Kind::Ankle => {
                // Lifting the toes is read against the shin itself, which no roll of the shin bone
                // changes; turning them about the shin is what such a roll shows up as.
                let flat = |v: Vec3| (v - self.shin * v.dot(self.shin)).normalize_or_zero();
                let turn = flat(self.axis).angle_between(flat(d)).to_degrees() * flat(d).dot(self.out).signum();
                ((self.shin.angle_between(d) - self.shin.angle_between(self.axis)).to_degrees(), turn)
            }
            _ => {
                out[Self::way(toward)] = lean;
                return out;
            }
        };
        out[if bend >= 0.0 { 0 } else { 2 }] = bend.abs();
        out[if slant >= 0.0 { 1 } else { 3 }] = slant.abs();
        out
    }

    // One policy for manual edits, diagnostics and explicit baking. Knee's internal
    // positive bend is the reverse direction; the public editor always shows flexion first.
    fn policy(&self, lim: &BodyLimits, knee: f32, custom: Option<AnatomicalJointLimit>) -> JointLimits {
        let mut l = lim.of(self.kind);
        let s = lim.slack_deg;
        match self.kind {
            Kind::Hip => l.swing[0] = lim.hip_front_knee_straight + (l.swing[0] - lim.hip_front_knee_straight) * (knee / 90.).clamp(0., 1.),
            Kind::Ankle => l.swing[0] = lim.ankle_front(knee),
            Kind::Wrist if self.grips => l.swing = lim.wrist_grip,
            _ => {}
        }
        for x in l.swing.iter_mut().chain(&mut l.twist) {
            *x = (*x + s).clamp(0., 180.);
        }
        if self.hinge() {
            let raw = lim.of(self.kind);
            l.swing = match self.kind {
                Kind::Knee => [l.swing[2], 25., raw.swing[0], 25.],
                Kind::Finger => [l.swing[0] + 10., 25., raw.swing[2], 25.],
                _ => [l.swing[0] + 5., 25., raw.swing[2], 25.],
            };
            l.twist = if self.kind == Kind::Finger { [20.; 2] } else { [30.; 2] };
        }
        if let Some(a) = custom {
            let [f, o, b, i] = l.swing;
            let [f, o, b, i, t, u] = a.resolve([f, o, b, i, l.twist[0], l.twist[1]]);
            l.swing = [f, o, b, i];
            l.twist = [t, u];
        }
        if self.kind == Kind::Knee {
            l.swing.swap(0, 2);
        }
        for v in l.speed.iter_mut().chain(&mut l.torque) {
            *v *= lim.strength;
        }
        l
    }

    fn explicit_axis(&self, axis: usize, custom: Option<AnatomicalJointLimit>) -> bool {
        let bit = if self.kind == Kind::Knee && matches!(axis, 0 | 2) { 2 - axis } else { axis };
        custom.is_some_and(|a| a.inherited & (1 << bit) == 0)
    }

    // Extra rig-dependent axes still stop edits. Only a deliberate override
    // promotes them to a blocking finding. Bits follow the editor's order.
    fn finding(&self, axis: usize, custom: Option<AnatomicalJointLimit>) -> &'static str {
        let core = match self.kind {
            Kind::Spine | Kind::Neck => true,
            Kind::Shoulder | Kind::Hip | Kind::Wrist => axis < 4,
            Kind::Knee => axis == 2,
            Kind::Elbow => axis == 0,
            Kind::Ankle => matches!(axis, 0 | 2 | 4 | 5),
            Kind::Clavicle | Kind::Finger => false,
        };
        if core || self.explicit_axis(axis, custom) { "range" } else { "rig" }
    }

    /// Which of front, outside, back, inside `toward` is nearest.
    fn way(toward: f32) -> usize {
        ((toward + 45.0).rem_euclid(360.0) / 90.0) as usize % 4
    }

    /// How far the limb may lean in the direction `toward`.
    fn reach(&self, swing: [f32; 4], toward: f32) -> f32 {
        let t = toward.rem_euclid(360.0) / 90.0;
        let i = t as usize % 4;
        let (a, b, f) = (swing[i], swing[(i + 1) % 4], t.fract());
        if f < 1e-6 {
            return a;
        }
        let r = if matches!(self.kind, Kind::Shoulder | Kind::Hip) {
            // A ball joint opens up between two directions: a raised thigh spreads wide.
            a + (b - a) * f
        } else {
            if a <= 0. || b <= 0. {
                return 0.;
            }
            let (s, c) = (f * FRAC_PI_2).sin_cos();
            1.0 / ((c / a).powi(2) + (s / b).powi(2)).sqrt()
        };
        r.min(180.0)
    }

    fn dir(&self, lean: f32, toward: f32) -> Vec3 {
        let ((sl, cl), (st, ct)) = (lean.to_radians().sin_cos(), toward.to_radians().sin_cos());
        self.axis * cl + (self.front * ct + self.out * st) * sl
    }

    /// How many degrees `d` lies outside the reach (0 inside), and the nearest direction inside.
    /// Measured across the sphere, so an arm just past straight up reads as slightly over
    /// rather than as leaning 175 degrees backward.
    fn pull_in(&self, swing: [f32; 4], d: Vec3) -> (f32, Vec3) {
        if self.kind == Kind::Ankle {
            let leans = self.leans(d);
            let lift = leans[0] - leans[2];
            let turn = leans[1] - leans[3];
            let pitch = lift.clamp(-swing[2], swing[0]) - lift;
            let yaw = turn.clamp(-swing[3], swing[1]) - turn;
            let excess = pitch.abs().max(yaw.abs());
            if excess <= ANGLE_EPS {
                return (0., d);
            }
            let hinge = self.shin.cross(d).normalize_or(self.shin.any_orthonormal_vector());
            let sign = self.shin.cross(self.axis).dot(self.out).signum();
            return (
                excess,
                Quat::from_axis_angle(self.shin, (sign * yaw).to_radians()) * Quat::from_axis_angle(hinge, pitch.to_radians()) * d,
            );
        }
        let lean = self.axis.angle_between(d).to_degrees();
        let toward = d.dot(self.out).atan2(d.dot(self.front)).to_degrees();
        if lean <= self.reach(swing, toward) + ANGLE_EPS {
            return (0.0, d);
        }
        let edge = (0..720)
            .map(|a| a as f32 * 0.5)
            .map(|a| self.dir(self.reach(swing, a), a))
            .max_by(|a, b| a.dot(d).total_cmp(&b.dot(d)))
            .unwrap_or(d);
        (edge.angle_between(d).to_degrees(), edge)
    }
}

/// A point mass riding on the skeleton: at `local` in bone `a`, moved the share `f` toward bone `b`.
struct Point {
    a: usize,
    b: usize,
    f: f32,
    local: Vec3,
    kg: f32,
}

/// A skeleton read as a human body.
pub struct Body {
    custom: BTreeMap<usize, AnatomicalJointLimit>,
    local: BTreeMap<usize, JointLimit>,
    joints: Vec<Joint>,
    /// Bones whose length is watched.
    bones: Vec<usize>,
    points: Vec<Point>,
    /// Metres per rig unit.
    unit: f32,
}

pub(crate) fn under(skel: &Skeleton, mut bone: usize, top: usize) -> bool {
    loop {
        if bone == top {
            return true;
        }
        match skel.bones[bone].parent {
            Some(p) => bone = p,
            None => return false,
        }
    }
}

impl Body {
    pub fn bind(skel: &Skeleton, weapon: Option<Weapon>, lim: &BodyLimits) -> Result<Self, String> {
        Self::bind_rig(skel, weapon, lim, false)
    }

    fn bind_rig(skel: &Skeleton, weapon: Option<Weapon>, lim: &BodyLimits, partial: bool) -> Result<Self, String> {
        let role = |r: &str| bone_for_role(skel, r);
        let need = |r: &str| role(r).ok_or_else(|| format!("사람형 본을 찾을 수 없습니다: {r}"));
        let world = skel.compute_world_matrices(&skel.rest_pose());
        let pos = |b: usize| world[b].w_axis.truncate();
        let dir = |a: usize, b: usize| (pos(b) - pos(a)).normalize_or_zero();
        let (pelvis, neck, head) = (need("Hips")?, need("Neck")?, need("Head")?);
        let chest = skel.bones[neck].parent.unwrap_or(pelvis);
        // Bones from just below `base` up to `top`.
        let between = |top: usize, base: usize| {
            let mut v = vec![top];
            while let Some(p) = skel.bones[v[0]].parent {
                if p == base {
                    return v;
                }
                v.insert(0, p);
            }
            vec![top]
        };
        let up = Vec3::Y;
        let lateral = match (role("Hand_R"), role("Hand_L")) {
            (Some(r), Some(l)) => pos(r) - pos(l),
            _ if partial => pos(need("UpperArm_R")?) - pos(need("UpperArm_L")?),
            _ => return Err("사람형 손 본을 찾을 수 없습니다.".into()),
        };
        let fwd = up.cross(lateral);
        let fwd = Vec3::new(fwd.x, 0.0, fwd.z).try_normalize().unwrap_or(Vec3::Z);
        let left = up.cross(fwd);

        let mut joints: Vec<Joint> = Vec::new();
        let mut add = |kind: Kind, side: &str, parent: usize, chain: Vec<usize>, limb: Vec3, axis: Vec3, front: Vec3, out: Vec3| {
            let axis = axis.try_normalize().unwrap_or(-up);
            let front = (front - axis * front.dot(axis)).try_normalize().unwrap_or_else(|| axis.any_orthonormal_vector());
            let across = axis.cross(front);
            let measured = chain[chain.len() - 1];
            joints.push(Joint {
                kind,
                name: format!("{side}{}", kind.words().0),
                side: if side.starts_with('오') { -1.0 } else { 1.0 },
                parent,
                axis,
                front,
                out: if across.dot(out) < 0.0 { -across } else { across },
                to_neutral: if limb == Vec3::ZERO { Quat::IDENTITY } else { Quat::from_rotation_arc(limb, axis) },
                rest: (rot(&world[parent]), rot(&world[measured])),
                grips: weapon.is_some_and(|w| kind == Kind::Wrist && under(skel, w.bone, measured)),
                twist_rest: 0.0,
                shin: Vec3::ZERO,
                load: Vec::new(),
                chain,
            });
        };
        let trunk = dir(pelvis, neck);
        let spine = between(chest, pelvis);
        let waist = spine[0];
        add(Kind::Spine, "", pelvis, spine, trunk, trunk, fwd, left);
        let skull = dir(neck, head).try_normalize().unwrap_or(up);
        add(Kind::Neck, "", chest, between(head, chest), skull, skull, fwd, left);

        // de Leva 1996, male: share of body mass, centre of mass along the segment, radius of
        // gyration over its length. A segment becomes two points, which gives the same mass,
        // centre and resistance to being swung.
        let mut segments = vec![(waist, neck, pelvis, 0.4346, 0.5138, 0.328), (head, head, head, 0.0694, 0.0, 0.0)];
        let (mut wrist_rest, mut shins) = (Vec::new(), Vec::new());
        for (s, word) in [("L", "왼 "), ("R", "오른 ")] {
            // A rig may provide both a side-branch "Hip"/"Elbow" helper
            // and an actual thigh/forearm. Only an ancestor can drive the tip.
            let part = |r: &str| {
                let named = need(&format!("{r}_{s}"))?;
                let endpoint = match r {
                    "UpperLeg" | "LowerLeg" => "Foot",
                    "UpperArm" | "LowerArm" => "Hand",
                    _ => return Ok::<_, String>(named),
                };
                if let Some(end) = role(&format!("{endpoint}_{s}")) {
                    if !under(skel, end, named) {
                        if let Some((upper, lower, _)) = crate::ik::auto_detect_two_bone_chain(skel, end) {
                            return Ok(if r.starts_with("Upper") { upper } else { lower });
                        }
                    }
                }
                Ok(named)
            };
            let outward = left * if s == "L" { 1.0 } else { -1.0 };
            if let (Ok(upper), Ok(lower), Ok(hand)) = (part("UpperArm"), part("LowerArm"), part("Hand")) {
                if let Some(clav) = role(&format!("Clavicle_{s}")).filter(|&c| c != upper) {
                    add(Kind::Clavicle, word, chest, vec![clav], dir(clav, upper), dir(clav, upper), fwd, up);
                }
                add(Kind::Shoulder, word, chest, vec![upper], dir(upper, lower), -up, fwd, outward);
                add(Kind::Elbow, word, upper, vec![lower], dir(lower, hand), dir(upper, lower), fwd, outward);
                let (fore, fingers) = (dir(lower, hand), role(&format!("Middle1_{s}")).map_or(dir(lower, hand), |m| dir(hand, m)));
                // Neutral is the palm facing down in a T pose, which is inward once the arm hangs.
                // The thumb shows where the palm really faces at rest; the difference is forearm roll
                // the rest pose already holds. Without a thumb the rest pose is taken as neutral.
                let flat = |v: Vec3| (v - fore * v.dot(fore)).normalize_or_zero();
                let thumb = role(&format!("Thumb1_{s}")).map(|t| dir(hand, t));
                let palm = thumb
                    .map(|t| flat(fingers.cross(t) * outward.dot(left)))
                    .filter(|p| *p != Vec3::ZERO)
                    .unwrap_or(flat(-up));
                // The hand segment ends at the middle knuckle. Using a virtual
                // continuation of the forearm changes the direction of grip flexion.
                // Align the segment to anatomical neutral before decomposing it.
                add(Kind::Wrist, word, lower, vec![hand], fingers, fore, palm, thumb.unwrap_or(fwd));
                wrist_rest.push(fore.dot(flat(-up).cross(palm)).atan2(flat(-up).dot(palm)).to_degrees() * outward.dot(left));
                segments.extend([
                    (upper, upper, lower, 0.0271, 0.5772, 0.285),
                    (lower, lower, hand, 0.0162, 0.4574, 0.276),
                    (hand, hand, hand, 0.0061, 0.0, 0.0),
                ]);
            } else if !partial {
                return Err(format!("사람형 팔 본을 찾을 수 없습니다: {s}"));
            }
            let (Ok(thigh), Ok(calf), Ok(foot)) = (part("UpperLeg"), part("LowerLeg"), part("Foot")) else {
                if partial {
                    continue;
                }
                return Err(format!("사람형 다리 본을 찾을 수 없습니다: {s}"));
            };
            add(Kind::Hip, word, pelvis, vec![thigh], dir(thigh, calf), -up, fwd, outward);
            add(Kind::Knee, word, thigh, vec![calf], dir(calf, foot), dir(thigh, calf), fwd, outward);
            let toe = role(&format!("Toe_{s}"));
            let toes = toe.map_or(fwd, |t| dir(foot, t));
            add(Kind::Ankle, word, calf, vec![foot], toes, toes, up, outward);
            shins.push(dir(calf, foot));
            segments.extend([
                (thigh, thigh, calf, 0.1416, 0.4095, 0.329),
                (calf, calf, foot, 0.0433, 0.4395, 0.251),
                (foot, foot, toe.unwrap_or(foot), 0.0137, 0.4415, 0.257),
            ]);
        }

        // (bone that carries it, point)
        let mut points: Vec<(usize, Point)> = Vec::new();
        for (carrier, a, b, share, com, k) in segments {
            for f in [com - k, com + k] {
                points.push((carrier, Point { a, b, f, local: Vec3::ZERO, kg: lim.body_kg * share * 0.5 }));
            }
        }
        if let Some(w) = weapon {
            let (mid, half) = ((w.tip + w.butt) * 0.5, (w.tip - w.butt) / 12.0_f32.sqrt());
            for local in [mid - half, mid + half] {
                points.push((w.bone, Point { a: w.bone, b: w.bone, f: 0.0, local, kg: lim.weapon_kg * 0.5 }));
            }
        }
        if partial {
            points.clear();
        }
        for (j, t) in joints.iter_mut().filter(|j| j.kind == Kind::Wrist).zip(wrist_rest) {
            j.twist_rest = t;
        }
        for (j, s) in joints.iter_mut().filter(|j| j.kind == Kind::Ankle).zip(shins) {
            j.shin = s;
        }
        // On mirrored imports the cross product of up and the hand line
        // points backwards. Correct the shared bend plane only if both
        // bind toes independently contradict it. Keep left and right unchanged.
        let bind = &world;
        let toe_dirs = ["L", "R"].map(|side| {
            let at = |role: &str| bone_for_role(skel, &format!("{role}_{side}")).map(|b| bind[b].w_axis.truncate());
            let v = at("Toe")? - at("Foot")?;
            Vec3::new(v.x, 0., v.z).try_normalize()
        });
        if let [Some(left), Some(right)] = toe_dirs {
            let mirrored = joints.iter().filter(|j| j.kind == Kind::Knee)
                .filter(|j| left.dot(j.front) < -0.5 && right.dot(j.front) < -0.5).count() == 2;
            if mirrored {
                for j in &mut joints {
                    if matches!(j.kind, Kind::Knee | Kind::Elbow | Kind::Hip | Kind::Shoulder | Kind::Spine | Kind::Neck) {
                        j.front = -j.front;
                    }
                }
            }
        }
        for j in &mut joints {
            j.load = (0..points.len()).filter(|&i| under(skel, points[i].0, j.chain[0])).collect();
        }
        Ok(Self {
            custom: BTreeMap::new(),
            local: BTreeMap::new(),
            bones: joints.iter().flat_map(|j| j.chain.clone()).collect(),
            joints,
            points: points.into_iter().map(|(_, p)| p).collect(),
            unit: metres_per_unit(skel),
        })
    }

    // Unedited spine and neck chains retain their combined limit. A local
    // override must never change the limits of a different vertebra.
    fn split_overrides(&mut self, skel: &Skeleton, users: &BTreeMap<String, JointLimit>, anat: &BTreeMap<String, AnatomicalJointLimit>) {
        if anat.is_empty() && users.is_empty() {
            return;
        }
        let mut world = None;
        for j in std::mem::take(&mut self.joints) {
            if j.chain.len() == 1
                || !j.chain.iter().any(|&b| {
                    let name = &skel.bones[b].name;
                    users.contains_key(name) || anat.contains_key(name)
                })
            {
                self.joints.push(j);
                continue;
            }
            let world = world.get_or_insert_with(|| skel.compute_world_matrices(&skel.rest_pose()));
            for &b in &j.chain {
                let parent = skel.bones[b].parent.unwrap_or(j.parent);
                self.joints.push(Joint {
                    parent,
                    chain: vec![b],
                    name: skel.bones[b].name.clone(),
                    rest: (rot(&world[parent]), rot(&world[b])),
                    ..j.clone()
                });
            }
        }
    }

    fn for_limits(skel: &Skeleton, weapon: Option<Weapon>, lim: &BodyLimits) -> Self {
        let partial = Self::bind(skel, weapon, lim);
        let missing = partial.is_err();
        let mut body = partial.or_else(|_| Self::bind_rig(skel, weapon, lim, true)).unwrap_or_else(|_| Self {
            joints: partial_hinges(skel),
            bones: vec![],
            points: vec![],
            unit: metres_per_unit(skel),
            custom: BTreeMap::new(),
            local: BTreeMap::new(),
        });
        body.joints.extend(finger_joints(skel));
        let users = joint_limit_overrides();
        let anat = anatomical_limit_overrides();
        body.split_overrides(skel, &users, &anat);
        for (b, bone) in skel.bones.iter().enumerate() {
            let custom = anat.get(&bone.name).copied();
            let mapped = body.joints.iter().any(|j| j.chain.contains(&b));
            if let Some(a) = custom.filter(|a| mapped && !a.local_axes) {
                body.custom.insert(b, a);
            } else if let Some(l) = local_policy(&bone.name, custom, users.get(&bone.name).copied(), missing && !mapped) {
                body.local.insert(b, l);
            }
        }
        body.joints.retain(|j| !j.chain.iter().any(|b| body.local.contains_key(b)));
        // A knee correction can tighten both adjacent joints. Correct it first.
        body.joints.sort_by_key(|j| j.kind != Kind::Knee);
        body
    }

    fn mate(&self, ji: usize, kind: Kind) -> Option<usize> {
        self.joints.iter().position(|k| k.kind == kind && k.side == self.joints[ji].side)
    }

    /// The joint's limits in this pose, slack included: two-joint muscles tie the hip and the
    /// ankle to the knee, and a firm grip narrows the wrist.
    fn limits(&self, ji: usize, reads: &[Reading], lim: &BodyLimits) -> JointLimits {
        let j = &self.joints[ji];
        let knee = self.mate(ji, Kind::Knee).map_or(0., |k| reads[k].lean);
        let custom = j.chain.iter().find_map(|b| self.custom.get(b).copied());
        j.policy(lim, knee, custom)
    }

    /// How far the waist is past its range with the pelvis and chest bones turned so in the
    /// world: degrees of [twist to the left, lean forward, lean to the left], negative the other
    /// way, zero inside. Past a limit only `slack_deg` more is to be had however hard it is
    /// asked for, so the answer changes smoothly with the pose.
    pub(crate) fn waist_over(&self, lim: &BodyLimits, pelvis: Quat, chest: Quat) -> [f32; 3] {
        // The spine is always bound first.
        let (j, l, slack) = (&self.joints[0], lim.spine, lim.slack_deg.max(1.0));
        let r = j.read_turned(pelvis, chest);
        let past = |x: f32, most: f32| if x > most { x - most - slack * ((x - most) / slack).tanh() } else { 0.0 };
        let lean = past(r.lean, j.reach(l.swing, r.toward));
        let (s, c) = r.toward.to_radians().sin_cos();
        [past(r.twist, l.twist[0]) - past(-r.twist, l.twist[1]), lean * c, lean * s]
    }

    /// How far the head is turned on the chest in `world`, to the left positive.
    pub(crate) fn neck_twist(&self, world: &[Mat4]) -> f32 {
        self.joints.iter().find(|j| j.kind == Kind::Neck).map_or(0.0, |j| j.read(world).twist)
    }

    /// The head's world rotation brought inside the neck's range on a chest turned so in the
    /// world: it keeps what twist and lean the neck gives and lets go of the rest, as `fit` does.
    pub(crate) fn neck_held(&self, lim: &BodyLimits, chest: Quat, head: Quat) -> Quat {
        let Some(j) = self.joints.iter().find(|j| j.kind == Kind::Neck) else { return head };
        let (r, slack) = (j.read_turned(chest, head), lim.slack_deg);
        let (over, d) = j.pull_in(lim.neck.swing.map(|v| v + slack), r.d);
        let twist = r.twist.clamp(-lim.neck.twist[1] - slack, lim.neck.twist[0] + slack);
        if over == 0.0 && twist == r.twist {
            return head;
        }
        let q = Quat::from_rotation_arc(j.axis, d.normalize()) * Quat::from_axis_angle(j.axis, (twist * j.twist_sign()).to_radians());
        (r.parent_turn * (q * r.q.inverse()) * r.parent_turn.inverse() * head).normalize()
    }

    /// Twist to hold against the limit. The forearm's roll shows partly at the elbow and partly
    /// at the wrist. Keep the sum unwrapped, as in the upper body analysis.
    fn twist(&self, ji: usize, reads: &[Reading]) -> Option<f32> {
        let (j, r) = (&self.joints[ji], reads[ji]);
        if !r.twist.is_finite() {
            return None;
        }
        let forearm = if j.kind == Kind::Wrist { self.mate(ji, Kind::Elbow).map_or(0.0, |e| reads[e].twist) } else { 0.0 };
        Some(r.twist + forearm)
    }

    /// `pose` with every joint back inside its active limits and
    /// every watched bone at its rest length.
    pub fn fit(&self, skel: &Skeleton, lim: &BodyLimits, pose: &[Transform]) -> Vec<Transform> {
        let mut out = pose.to_vec();
        for &b in &self.bones {
            let (rest, now) = (skel.bones[b].rest_local.translation.length(), out[b].translation.length());
            if rest > 1e-6 && now > 1e-6 && (now / rest - 1.0).abs() > lim.bone_stretch {
                out[b].translation *= rest / now;
            }
        }
        for (&b, l) in &self.local {
            out[b].rotation = crate::ik::clamp_local_rotation(out[b].rotation, skel.bones[b].rest_local.rotation, l);
        }
        for (ji, j) in self.joints.iter().enumerate() {
            let world = skel.compute_world_matrices(&out);
            let reads: Vec<Reading> = self.joints.iter().map(|k| k.read(&world)).collect();
            let (r, l) = (reads[ji], self.limits(ji, &reads, lim));
            let (over, d) = if j.hinge() {
                let (bend, side) = j.hinge_angles(r.d);
                let b = bend.clamp(-l.swing[2], l.swing[0]);
                let a = side.clamp(-l.swing[3], l.swing[1]);
                let (sb, cb) = b.to_radians().sin_cos();
                let (sa, ca) = a.to_radians().sin_cos();
                let diff = (b - bend).abs().max((a - side).abs());
                (if diff <= ANGLE_EPS { 0. } else { diff }, (j.axis * cb + j.front * sb) * ca + j.out * sa)
            } else {
                j.pull_in(l.swing, r.d)
            };
            let untwist = self.twist(ji, &reads).map_or(0.0, |t| {
                if l.twist[usize::from(t < 0.)] >= 180. {
                    0.
                } else {
                    t.clamp(-l.twist[1], l.twist[0]) - t
                }
            });
            if over == 0.0 && untwist == 0.0 {
                continue;
            }
            let twist = Quat::from_axis_angle(j.axis, ((r.twist + untwist) * j.twist_sign()).to_radians());
            let swing = Quat::from_rotation_arc(j.axis, d.normalize());
            let q = if j.kind == Kind::Wrist { twist * swing } else { swing * twist };
            let fix = r.parent_turn * (q * r.q.inverse()) * r.parent_turn.inverse();
            // Each bone of the chain takes an equal share, so a spine bends along its length.
            let step = Quat::IDENTITY.slerp(fix.normalize(), 1.0 / j.chain.len() as f32);
            for &b in &j.chain {
                apply_world_rotation_delta(skel, &mut out, b, step, false);
            }
        }
        out
    }

    /// Where the body's weight sits, in metres.
    pub(crate) fn centre_of_mass(&self, world: &[Mat4]) -> Vec3 {
        let at = self.place(world);
        let kg: f32 = self.points.iter().map(|p| p.kg).sum();
        self.points.iter().zip(&at).map(|(p, at)| *at * p.kg).sum::<Vec3>() / kg.max(1e-6)
    }

    /// World positions in metres of every point mass, then of every joint's pivot.
    fn place(&self, world: &[Mat4]) -> Vec<Vec3> {
        let pos = |b: usize| world[b].w_axis.truncate();
        self.points
            .iter()
            .map(|p| world[p.a].transform_point3(p.local).lerp(pos(p.b), p.f))
            .chain(self.joints.iter().map(|j| pos(j.chain[0])))
            .map(|p| p * self.unit)
            .collect()
    }
}

/// One joint [`clamp_pose_to_joint_limits`] stopped, in words a person reads at a glance.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct JointClampHit {
    pub bone: usize,
    pub bone_name: String,
    /// "오른 무릎은 반대로 굽지 않습니다."
    pub reason: String,
    /// Where it stopped and where it was turned to, in degrees the same way round.
    pub limit_deg: f32,
    pub attempted_deg: f32,
}

/// What holds one bone and why, for a panel or a diagnosis.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct JointLimitInfo {
    pub bone: usize,
    pub bone_name: String,
    /// "오른 무릎" for a joint of the body, the bone's name otherwise.
    pub joint: String,
    /// "user" (the user's own bend·reverse·side·twist or X·Y·Z angles), "body" (a person's range), "leg" (an animal's leg,
    /// which only stops folding the wrong way) or "none".
    pub source: &'static str,
    /// A hinge: degrees it folds its own way, and the wrong way. `None` is not held.
    pub bend_deg: Option<f32>,
    pub reverse_deg: Option<f32>,
    /// [bend, outside, reverse, inside] for a hinge, [front, outside, back, inside] otherwise. 180 is free.
    pub swing_deg: Option<[f32; 4]>,
    /// Degrees of twist [one way, the other], when held.
    pub twist_deg: Option<[f32; 2]>,
    pub user_limit: Option<JointLimit>,
    /// The user's own bend·reverse·side·twist range for this bone, as set.
    pub anatomical_limit: Option<AnatomicalJointLimit>,
    pub reason: String,
    pub axes: [&'static str; 6],
    pub mapped: bool,
}

impl JointLimitInfo {
    pub fn values(&self) -> [f32; 6] {
        let [f, o, b, i] = self.swing_deg.unwrap_or([180., 180., self.reverse_deg.unwrap_or(180.), 180.]);
        let [t, u] = self.twist_deg.unwrap_or([180.; 2]);
        [f, o, b, i, t, u]
    }

    pub fn edited(&self, values: [f32; 6], changed: u8) -> AnatomicalJointLimit {
        let inherited = self.anatomical_limit.map_or(63, |a| a.inherited);
        let mut next = AnatomicalJointLimit::from_values(values, inherited & !changed);
        next.local_axes = !self.mapped;
        next
    }
}

// Unmapped bones use the rest-local X/Y/Z frame, never an invented anatomical axis.
fn local_policy(name: &str, custom: Option<AnatomicalJointLimit>, xyz: Option<JointLimit>, partial: bool) -> Option<JointLimit> {
    let base = xyz.or_else(|| partial.then(|| crate::ik::infer_joint_limit(name)).flatten());
    let Some(a) = custom else { return base };
    if a.is_free() {
        return None;
    }
    let [x, y, nx, ny, z, nz] = a.resolve(local_values(base));
    Some(JointLimit {
        min_deg: Vec3::new(-nx, -ny, -nz),
        max_deg: Vec3::new(x, y, z),
    })
}

fn local_values(l: Option<JointLimit>) -> [f32;6] {
    l.map_or([180.;6], |l| [l.max_deg.x,l.max_deg.y,-l.min_deg.x,-l.min_deg.y,l.max_deg.z,-l.min_deg.z])
}

/// What holds one bone.
enum Hold<'a> {
    User(JointLimit),
    /// The bend toward the joint's front, from `lo` to `hi`; true when front is the wrong way.
    Hinge {
        j: &'a Joint,
        lo: f32,
        hi: f32,
        front_is_wrong: bool,
        slant_deg: Option<[f32; 2]>,
        twist_deg: Option<[f32; 2]>,
    },
    Ball(&'a Joint, [f32; 4], Option<[f32; 2]>),
    /// An animal's leg joint `mid` folding about `hinge` (in the frame of the joint `above` it at rest), held
    /// between `lo` (the wrong way) and `hi` degrees.
    Leg { above: usize, mid: usize, next: usize, hinge: Vec3, lo: f32, hi: f32 },
    Free(String),
}

/// Everything that holds the bones of one skeleton.
pub(crate) struct Limiter {
    lim: BodyLimits,
    body: Option<Body>,
    partial: bool,
    fingers: std::cell::OnceCell<Vec<Joint>>,
    users: BTreeMap<String, JointLimit>,
    anat: BTreeMap<String, AnatomicalJointLimit>,
    legs: Rc<crate::limbs::Body>,
}

/// The wrong way a knee, an elbow or an animal's leg may still fold. Captured people never do.
const REVERSE_DEG: f32 = 5.0;

impl Limiter {
    pub(crate) fn new(skel: &Skeleton) -> Self {
        Self::with_weapon(skel, None)
    }

    pub(crate) fn with_grip(skel: &Skeleton, grip: Option<usize>) -> Self {
        Self::with_weapon(skel, grip.map(|bone| Weapon {
            bone, tip: Vec3::ZERO, butt: Vec3::ZERO, edge: None, double_edged: false,
        }))
    }

    pub(crate) fn with_weapon(skel: &Skeleton, weapon: Option<Weapon>) -> Self {
        Self::with_policy(skel, weapon, BodyLimits::default())
    }

    pub(crate) fn has_override(&self, skel: &Skeleton, chain: &[usize]) -> bool {
        chain.iter().any(|&b| {
            let name = &skel.bones[b].name;
            self.anat.contains_key(name) || self.users.contains_key(name)
        })
    }

    pub(crate) fn with_policy(skel: &Skeleton, weapon: Option<Weapon>, lim: BodyLimits) -> Self {
        let mut body = Body::bind(skel, weapon, &lim).ok();
        let partial = body.is_none();
        if partial {
            body = Body::bind_rig(skel, weapon, &lim, true).ok();
        }
        let users = joint_limit_overrides();
        let anat = anatomical_limit_overrides();
        if let Some(b) = &mut body {
            b.split_overrides(skel, &users, &anat);
        }
        Self {
            lim,
            body,
            partial,
            fingers: Default::default(),
            users,
            anat,
            legs: read_body(skel),
        }
    }

    // A limb solve only needs the main joints. Avoid scanning the whole rig
    // for each finger in each IK pass.
    fn joint(&self, skel: &Skeleton, b: usize) -> Option<&Joint> {
        self.body
            .as_ref()
            .and_then(|body| body.joints.iter().find(|j| j.chain.contains(&b)))
            .or_else(|| {
                self.fingers
                    .get_or_init(|| {
                        let mut joints = finger_joints(skel);
                        if self.body.is_none() {
                            joints.extend(partial_hinges(skel));
                        }
                        joints
                    })
                    .iter()
                    .find(|j| j.chain.contains(&b))
            })
    }

    fn mapped<'a>(&'a self, j: &'a Joint, a: Option<AnatomicalJointLimit>) -> Hold<'a> {
        let l = j.policy(&self.lim, 90., a);
        if j.hinge() {
            Hold::Hinge {
                j,
                lo: -l.swing[2],
                hi: l.swing[0],
                front_is_wrong: j.kind == Kind::Knee,
                slant_deg: Some([l.swing[1], l.swing[3]]),
                twist_deg: Some(l.twist),
            }
        } else {
            Hold::Ball(j, l.swing, Some(l.twist))
        }
    }

    fn user_hold(&self, skel: &Skeleton, b: usize) -> Option<Hold<'_>> {
        let name = &skel.bones[b].name;
        let a = *self.anat.get(name)?;
        if a.is_free() {
            return Some(Hold::Free("이 관절은 제한을 해제했습니다.".into()));
        }
        if let Some(j) = self.joint(skel, b).filter(|_| !a.local_axes) {
            return Some(self.mapped(j, Some(a)));
        }
        local_policy(name, Some(a), self.users.get(name).copied(), self.partial).map(Hold::User)
    }

    /// An animal's leg joint, or why it is not held.
    fn leg_hold(&self, b: usize) -> Option<Hold<'_>> {
        for l in self.legs.limbs.iter().filter(|l| l.stands) {
            if let Some(k) = (0..l.folds.len()).find(|&k| l.joints[k + 1] == b) {
                let fold = l.folds[k];
                if fold.length() < SURE_FOLD {
                    return Some(Hold::Free(format!(
                        "기본 자세에서 이 다리가 거의 펴져 있어({:.0}도) 어느 쪽으로 접히는지 몰라 막지 않습니다. 막으려면 각도 제한을 직접 넣으세요.",
                        fold.length().to_degrees()
                    )));
                }
                return Some(Hold::Leg { above: l.joints[k], mid: b, next: l.joints[k + 2], hinge: fold.normalize(), lo: -REVERSE_DEG, hi: f32::INFINITY });
            }
        }
        None
    }

    fn hold(&self, skel: &Skeleton, b: usize) -> Hold<'_> {
        if let Some(h) = self.user_hold(skel, b) {
            return h;
        }
        if let Some(l) = self.users.get(&skel.bones[b].name) {
            return Hold::User(*l);
        }
        if let Some(j) = self.joint(skel, b) {
            return self.mapped(j, None);
        }
        if self.partial {
            if let Some(h) = self.leg_hold(b) {
                return h;
            }
            if let Some(l) = crate::ik::infer_joint_limit(&skel.bones[b].name) {
                return Hold::User(l);
            }
        }
        Hold::Free("방향을 찾지 못했습니다. 직접 설정하면 본의 기본 X·Y·Z 축을 씁니다.".into())
    }
}

/// A pole solver fixes the elbow and hand positions but leaves upper-arm roll
/// undetermined. Use that freedom before clamping, so a newly excessive slant
/// doesn't make an otherwise reachable hand target miss. Ease back toward the original
/// forearm roll as the correction grows.
pub(crate) fn align_elbow_plane(skel: &Skeleton, before: &[Mat4], pose: &mut [Transform], upper: usize, elbow: usize) {
    let limiter = Limiter::new(skel);
    let Hold::Hinge { j, slant_deg, twist_deg, .. } = limiter.hold(skel, elbow) else { return };
    if j.kind != Kind::Elbow || j.parent != upper {
        return;
    }
    let old = j.read(before);
    let r = j.read(&skel.compute_world_matrices(pose));
    let limit = slant_deg.unwrap_or([90.; 2]);
    let prior = j.hinge_angles(old.d).1;
    let side = j.hinge_angles(r.d).1;
    let stop = side.clamp((-limit[1]).min(prior), limit[0].max(prior));
    let excess = (stop - side).abs();
    // Switching immediately to the authored roll at the slant limit
    // snaps the elbow and wrist even for a fraction of a degree of excess.
    // Clamp the slant fully, but restore roll over the next ten degrees.
    let mix = (excess / 10.0).min(1.0);
    let eased = old.twist + wrap(r.twist - old.twist) * (1.0 - mix * mix * (3.0 - 2.0 * mix));
    // As in hold_bend, allow an existing overrun only on its original side.
    let twist_deg = twist_deg.map_or(eased, |t| eased.clamp((-t[1]).min(old.twist), t[0].max(old.twist)));
    if excess < 1e-3 {
        let delta = wrap(twist_deg - r.twist);
        if delta.abs() > 1e-3 {
            let axis = r.limb.normalize() * j.twist_sign();
            apply_world_rotation_delta(skel, pose, elbow, Quat::from_axis_angle(axis, delta.to_radians()), false);
        }
        return;
    }
    // Keep the angle between segments (and thus the reach) unchanged.
    // Move only the excess azimuth from the elbow into the upper arm.
    let along = r.d.dot(j.axis);
    let out = stop.to_radians().sin();
    let front = (1.0 - along * along - out * out).max(0.0).sqrt();
    let d = j.axis * along + j.front * front + j.out * out;
    let a = d.reject_from_normalized(j.axis);
    let b = r.d.reject_from_normalized(j.axis);
    let roll = j.axis.dot(a.cross(b)).atan2(a.dot(b));
    let parent = r.parent_turn * Quat::from_axis_angle(j.axis, roll);
    let swing = Quat::from_rotation_arc(j.axis, d.normalize_or(j.axis));
    let twist = Quat::from_axis_angle(j.axis, (twist_deg * j.twist_sign()).to_radians());
    crate::pose_tools::set_world_rotation(skel, pose, upper, parent * j.rest.0);
    crate::pose_tools::set_world_rotation(skel, pose, elbow, parent * swing * twist * j.to_neutral * j.rest.1);
}

// A partial arm can still supply its own elbow plane. Prefer the observed
// rest fold over arbitrary local Euler axes when no torso frame is available.
fn partial_hinges(skel: &Skeleton) -> Vec<Joint> {
    let world = skel.compute_world_matrices(&skel.rest_pose());
    let pos = |b: usize| world[b].w_axis.truncate();
    let mut joints = Vec::new();
    for (side, sign) in [("L",1.),("R",-1.)] {
        let role = |r:&str| bone_for_role(skel,&format!("{r}_{side}"));
        let (Some(u),Some(b),Some(h)) = (role("UpperArm"),role("LowerArm"),role("Hand")) else { continue };
        let Some(axis) = (pos(b)-pos(u)).try_normalize() else { continue };
        let Some(fore) = (pos(h)-pos(b)).try_normalize() else { continue };
        let Some(front) = fore.reject_from_normalized(axis).try_normalize() else { continue };
        joints.push(Joint {
            kind: Kind::Elbow,
            name: skel.bones[b].name.clone(),
            side: sign,
            parent: u,
            chain: vec![b],
            axis,
            front,
            out: axis.cross(front),
            to_neutral: Quat::from_rotation_arc(fore, axis),
            rest: (rot(&world[u]), rot(&world[b])),
            grips: false,
            twist_rest: 0.,
            shin: Vec3::ZERO,
            load: vec![],
        });
    }
    joints
}

/// The joints between finger bones, read like an elbow: curling toward the palm is the front.
fn finger_joints(skel: &Skeleton) -> Vec<Joint> {
    let world = skel.compute_world_matrices(&skel.rest_pose());
    let pos = |b: usize| world[b].w_axis.truncate();
    let mut out = Vec::new();
    for (s, word) in [("L", "왼 "), ("R", "오른 ")] {
        let role = |f: &str, n: usize| bone_for_role(skel, &format!("{f}{n}_{s}"));
        let (Some(hand), Some(index), Some(pinky)) = (bone_for_role(skel, &format!("Hand_{s}")), role("Index", 1), role("Pinky", 1)) else { continue };
        let reach = (pos(index) + pos(pinky)) * 0.5 - pos(hand);
        let Some(fingers) = reach.try_normalize() else { continue };
        let Some(thumb_side) = (pos(index) - pos(pinky)).reject_from_normalized(fingers).try_normalize() else { continue };
        // The same palm `finger_pose` curls a fist toward; the thumb comes round over the index finger.
        let palm = if s == "R" { thumb_side.cross(fingers) } else { fingers.cross(thumb_side) };
        for (f, name) in [("Thumb", "엄지"), ("Index", "검지"), ("Middle", "중지"), ("Ring", "약지"), ("Pinky", "새끼손가락")] {
            let toward = if f == "Thumb" { role(f, 1).map_or(palm, |t| pos(index) + palm * 0.5 * reach.length() - pos(t)) } else { palm };
            for n in 1..=3 {
                let Some(b) = role(f, n) else { continue };
                let Some(parent) = skel.bones[b].parent else { continue };
                let next = role(f, n + 1).or_else(|| skel.bones.iter().position(|c| c.parent == Some(b)));
                let along = next.map(|c| pos(c) - pos(b)).filter(|v| v.length() > 1e-6).unwrap_or(pos(b) - pos(parent));
                let axis = along.try_normalize().unwrap_or(fingers);
                let front = (toward - axis * toward.dot(axis)).try_normalize().unwrap_or_else(|| axis.any_orthonormal_vector());
                out.push(Joint {
                    kind: Kind::Finger,
                    name: format!("{word}{name} {n}마디"),
                    side: if s == "R" { -1.0 } else { 1.0 },
                    parent,
                    chain: vec![b],
                    axis,
                    front,
                    out: axis.cross(front),
                    to_neutral: Quat::IDENTITY,
                    rest: (rot(&world[parent]), rot(&world[b])),
                    grips: false,
                    twist_rest: 0.0,
                    shin: Vec3::ZERO,
                    load: Vec::new(),
                });
            }
        }
    }
    out
}

/// "은" or "는" after `word`.
fn topic(word: &str) -> &'static str {
    match word.chars().last() {
        Some(c @ '가'..='힣') if (c as u32 - 0xAC00) % 28 != 0 => "은",
        Some('가'..='힣') => "는",
        _ => "은(는)",
    }
}

/// `deg` brought within half a turn of zero.
fn wrap(deg: f32) -> f32 {
    (deg + 180.0).rem_euclid(360.0) - 180.0
}

/// Hold a bend around its positive world axis, widening the range to include
/// the original pose. Read on from `was` across the +/-180 degree boundary.
/// Returns (stopped at, asked for, held where it already was).
fn hold_bend(skel: &Skeleton, pose: &mut [Transform], bone: usize, range: (f32, f32), was: f32, (now, axis): (f32, Vec3)) -> Option<(f32, f32, bool)> {
    let (lo, hi) = range;
    let asked = was + wrap(now - was);
    let stop = asked.clamp(lo.min(was), hi.max(was));
    if (stop - asked).abs() < 1e-3 {
        return None;
    }
    apply_world_rotation_delta(skel, pose, bone, Quat::from_axis_angle(axis, (stop - asked).to_radians()), false);
    Some((stop, asked, !(lo..=hi).contains(&stop)))
}

/// Turns `bones` of `pose` back inside the joint ranges a body has, and says which had to stop.
///
/// - The user's own ranges come first: bend·reverse·side·twist (`anatomical_limit_overrides`) where it is
///   known which way the bone bends, then X·Y·Z (`joint_limit_overrides`, older projects) for any bone.
/// - Knees and elbows allow 25 degrees of slant and 30 of twist. Wrists
///   include forearm roll. Use clamp_edit when the grip bone is known.
/// - An animal's leg (see [`crate::limbs::Limb::folds`]) only stops folding the wrong way, and
///   not at all when its rest pose is too straight to show which way that is.
///
/// A joint `before` already had past its range is left there: it only stops getting worse. Each
/// is read on from `before`, so a joint turned past half a turn does not come out on the other side.
pub fn clamp_pose_to_joint_limits(skel: &Skeleton, before: &[Transform], pose: &mut [Transform], bones: &[usize]) -> Vec<JointClampHit> {
    let n = skel.bones.len();
    if before.len() < n || pose.len() < n {
        return Vec::new();
    }
    Limiter::new(skel).clamp(skel, before, pose, bones)
}

/// Recheck the actual written pose, including restored end rotations.
pub fn clamp_edit(skel: &Skeleton, before: &[Transform], pose: &mut [Transform], grip: Option<usize>) -> Vec<JointClampHit> {
    let changed: Vec<_> = pose
        .iter()
        .zip(before)
        .enumerate()
        .filter_map(|(i, (a, b))| (a != b).then_some(i))
        .collect();
    Limiter::with_grip(skel, grip).clamp(skel, before, pose, &changed)
}

impl Limiter {
    fn ball_excess(&self, j: &Joint, a: Option<AnatomicalJointLimit>, world: &[Mat4]) -> (f32, f32, Reading) {
        let mate = |kind| self.body.as_ref().and_then(|body| body.joints.iter().find(|k| k.side == j.side && k.kind == kind));
        let knee = if matches!(j.kind, Kind::Hip | Kind::Ankle) { mate(Kind::Knee).map_or(0., |k| k.read(world).lean) } else { 0. };
        let l = j.policy(&self.lim, knee, a);
        let mut r = j.read(world);
        if j.kind == Kind::Wrist {
            r.twist += mate(Kind::Elbow).map_or(0., |e| e.read(world).twist);
        }
        let swing = if j.kind == Kind::Ankle {
            j.leans(r.d).iter().zip(l.swing).map(|(&x, y)| x - y).fold(0., f32::max)
        } else {
            (r.lean - j.reach(l.swing, r.toward)).max(0.)
        };
        let t = l.twist[usize::from(r.twist < 0.)];
        (swing, if t >= 180. { 0. } else { (r.twist.abs() - t).max(0.) }, r)
    }

    /// The shoulder-to-hand line is a free axis of the two-bone solve. Find
    /// the nearest legal elbow position before shortening a two-hand reach.
    pub(crate) fn swivel_for_grip(&self, skel: &Skeleton, before: &[Transform], pose: &mut [Transform], upper: usize, hand: usize) {
        let Hold::Ball(j, _, _) = self.hold(skel, upper) else { return };
        if j.kind != Kind::Shoulder { return; }
        let custom = self.anat.get(&skel.bones[upper].name).copied();
        let mut world = skel.compute_world_matrices(pose);
        let (s, t, _) = self.ball_excess(j, custom, &world);
        if t <= 0.001 { return; }
        let (s0, t0, _) = self.ball_excess(j, custom, &skel.compute_world_matrices(before));
        if t <= t0.max(0.001) && s <= s0.max(0.001) { return; }
        let origin = world[upper].w_axis.truncate();
        let Some(axis) = (world[hand].w_axis.truncate() - origin).try_normalize() else { return };
        let (start, goal) = (rot(&world[upper]), rot(&world[hand]));
        let turn = |degrees: f32| Quat::from_axis_angle(axis, degrees.to_radians()) * start;
        let mut fits = |degrees| {
            world[upper] = Mat4::from_rotation_translation(turn(degrees), origin);
            let (a, b, _) = self.ball_excess(j, custom, &world);
            a <= s0 && b <= t0
        };
        for step in 1..=60 {
            for sign in [-1., 1.] {
                let mut good = sign * step as f32;
                if !fits(good) { continue; }
                let mut bad = good - sign;
                for _ in 0..10 {
                    let mid = (bad + good) * 0.5;
                    if fits(mid) { good = mid } else { bad = mid }
                }
                crate::pose_tools::set_world_rotation(skel, pose, upper, turn(good));
                crate::pose_tools::set_world_rotation(skel, pose, hand, goal);
                return;
            }
        }
    }

    /// Reuse the rig binding and the same user limits for every push in a bake.
    pub(crate) fn clamp(&self, skel: &Skeleton, before: &[Transform], pose: &mut [Transform], bones: &[usize]) -> Vec<JointClampHit> {
        self.clamp_impl(skel, before, pose, bones, None)
    }

    // A limb solver has not oriented the hand/foot yet. Its stale direction
    // must not pull the elbow/knee back before the final edit is checked.
    pub(crate) fn clamp_impl(&self, skel: &Skeleton, before: &[Transform], pose: &mut [Transform], bones: &[usize], pending_end: Option<usize>) -> Vec<JointClampHit> {
        let n = skel.bones.len();
        if before.len() < n || pose.len() < n {
            return Vec::new();
        }
        let mut hits = Vec::new();
        let mut seen = Vec::new();
        let mut ordered = bones.to_vec();
        ordered.retain(|&b| b < n);
        if let Some(body) = &self.body {
            ordered.sort_by_key(|b| body.joints.iter().position(|j| j.chain.contains(b)).map_or(3, |i| match body.joints[i].kind {
                Kind::Knee | Kind::Clavicle | Kind::Elbow => 0,
                Kind::Wrist | Kind::Hip | Kind::Ankle | Kind::Shoulder => 2,
                _ => 1,
            }));
        }
        for &b in &ordered {
            if b >= n || seen.contains(&b) {
                continue;
            }
            seen.push(b);
            let bone_name = skel.bones[b].name.clone();
            let hit = |reason: String, limit_deg: f32, attempted_deg: f32| JointClampHit { bone: b, bone_name: bone_name.clone(), reason, limit_deg, attempted_deg };
            let worse = |name: &str| format!("{name}{} 이미 범위를 넘어 있어 더 나빠지지 않게 멈췄습니다.", topic(name));
            match self.hold(skel, b) {
                Hold::Free(_) => {}
                Hold::User(l) => {
                    let rest = skel.bones[b].rest_local.rotation;
                    let euler = |q: Quat| {
                        let (x, y, z) = (rest.inverse() * q).normalize().to_euler(EulerRot::XYZ);
                        Vec3::new(x, y, z) * (180.0 / std::f32::consts::PI)
                    };
                    let (was, now) = (euler(before[b].rotation), euler(pose[b].rotation));
                    let asked = was + Vec3::from_array((now - was).to_array().map(wrap));
                    let stop = asked.clamp(l.min_deg.min(was), l.max_deg.max(was));
                    let off = (stop - asked).abs();
                    if off.max_element() < 1e-3 {
                        continue;
                    }
                    let r = stop * (std::f32::consts::PI / 180.0);
                    pose[b].rotation = (rest * Quat::from_euler(EulerRot::XYZ, r.x, r.y, r.z)).normalize();
                    let i = (0..3).max_by(|&a, &c| off[a].total_cmp(&off[c])).unwrap_or(0);
                    let reason = if l.min_deg[i] <= stop[i] && stop[i] <= l.max_deg[i] {
                        format!("{bone_name}{} 직접 정한 범위({} {:.0}~{:.0}도) 밖으로 돌지 않습니다.", topic(&bone_name), ["X", "Y", "Z"][i], l.min_deg[i], l.max_deg[i])
                    } else {
                        worse(&bone_name)
                    };
                    hits.push(hit(reason, stop[i], asked[i]));
                }
                Hold::Hinge { j, lo, hi, front_is_wrong, slant_deg, twist_deg } => {
                    let old = j.read(&skel.compute_world_matrices(before));
                    let (was_bend, was_slant) = j.hinge_angles(old.d);
                    let mut r = j.read(&skel.compute_world_matrices(pose));
                    let asked_twist = r.twist;
                    let bend = (j.hinge_angles(r.d).0, (r.parent_turn * j.axis.cross(j.front)).normalize());
                    if let Some((stop, asked, held)) = hold_bend(skel, pose, b, (lo, hi), was_bend, bend) {
                        r = j.read(&skel.compute_world_matrices(pose));
                        let reason = if held {
                            worse(&j.name)
                        } else if (stop > 0.0) == front_is_wrong {
                            format!("{}{} 반대로 굽지 않습니다.", j.name, topic(&j.name))
                        } else {
                            format!("{}{} {:.0}도보다 더 굽지 않습니다.", j.name, topic(&j.name), stop.abs())
                        };
                        hits.push(hit(reason, stop.abs(), asked.abs()));
                    }
                    if let Some(s) = slant_deg {
                        // Tilt toward out in the plane of the already bent limb.
                        let axis = r.d.cross(j.out).normalize_or(j.axis.cross(j.out));
                        let slant = (j.hinge_angles(r.d).1, (r.parent_turn * axis).normalize());
                        if let Some((stop, asked, held)) = hold_bend(skel, pose, b, (-s[1], s[0]), was_slant, slant) {
                            r = j.read(&skel.compute_world_matrices(pose));
                            let stop = stop.abs();
                            let reason = if held { worse(&j.name) } else { format!("{}{} 옆으로 {stop:.0}도까지만 됩니다.", j.name, topic(&j.name)) };
                            hits.push(hit(reason, stop, asked.abs()));
                        }
                    }
                    // Swing corrections can themselves change the swing-twist
                    // decomposition. Keep the requested roll independent of them.
                    // j.axis is on the right of the swing, so its world equivalent
                    // is the swung parent axis, r.limb. This leaves both bends fixed.
                    let axis = r.limb.normalize() * j.twist_sign();
                    let restore = wrap(asked_twist - r.twist);
                    if restore.abs() > 1e-3 {
                        apply_world_rotation_delta(skel, pose, b, Quat::from_axis_angle(axis, restore.to_radians()), false);
                    }
                    if let Some(t) = twist_deg {
                        if let Some((stop, asked, held)) = hold_bend(skel, pose, b, (-t[1], t[0]), old.twist, (asked_twist, axis)) {
                            let stop = stop.abs();
                            let reason = if held { worse(&j.name) } else { format!("{}{} 비틀림이 {stop:.0}도까지만 됩니다.", j.name, topic(&j.name)) };
                            hits.push(hit(reason, stop, asked.abs()));
                        }
                    }
                }
                Hold::Leg { above, mid, next, hinge, lo, hi } => {
                    let bend = |world: &[Mat4]| {
                        let h = (rot(&world[above]) * hinge).normalize();
                        let at = |b: usize| world[b].w_axis.truncate();
                        let flat = |v: Vec3| v - h * v.dot(h);
                        let (u, v) = (flat(at(mid) - at(above)), flat(at(next) - at(mid)));
                        (h.dot(u.cross(v)).atan2(u.dot(v)).to_degrees(), h)
                    };
                    let was = bend(&skel.compute_world_matrices(before)).0;
                    let now = bend(&skel.compute_world_matrices(pose));
                    if let Some((stop, asked, held)) = hold_bend(skel, pose, mid, (lo, hi), was, now) {
                        let reason = if held {
                            worse(&bone_name)
                        } else if stop < 0.0 {
                            format!("{bone_name}{} 반대로 굽지 않습니다.", topic(&bone_name))
                        } else {
                            format!("{bone_name}{} {stop:.0}도보다 더 굽지 않습니다.", topic(&bone_name))
                        };
                        hits.push(hit(reason, stop.abs(), asked.abs()));
                    }
                }
                Hold::Ball(j, _, _) => {
                    let custom = self.anat.get(&bone_name).copied();
                    let over = |pose: &[Transform]| {
                        let world = skel.compute_world_matrices(pose);
                        self.ball_excess(j, custom, &world)
                    };
                    let (o0, t0, _) = over(before);
                    let ok = |o: f32, t: f32| o <= o0.max(0.001) && t <= t0.max(0.001);
                    let (oa, ta, asked) = over(pose);
                    if ok(oa, ta) {
                        continue;
                    }
                    // Back along the turn from where it was, to the furthest point that is still fine.
                    let (mut from, to) = (before[b].rotation, pose[b].rotation);
                    if j.kind == Kind::Ankle && before[j.parent] != pose[j.parent] {
                        // Solve pitch, yaw and roll independently after a knee
                        // edit. Switching the start of the search between the
                        // old foot and neutral creates a one-frame roll spike.
                        let world = skel.compute_world_matrices(pose);
                        let knee = self.body.as_ref().and_then(|body| body.joints.iter()
                            .find(|k| k.side == j.side && k.kind == Kind::Knee))
                            .map_or(0., |k| k.read(&world).lean);
                        let l = j.policy(&self.lim, knee, custom);
                        let (_, d) = j.pull_in(l.swing.map(|v| v + o0), asked.d);
                        let angle = asked.twist.clamp(-l.twist[1] - t0, l.twist[0] + t0);
                        let twist = Quat::from_axis_angle(j.axis, (angle * j.twist_sign()).to_radians());
                        let q = Quat::from_rotation_arc(j.axis, d.normalize()) * twist;
                        let fix = asked.parent_turn * (q * asked.q.inverse()) * asked.parent_turn.inverse();
                        apply_world_rotation_delta(skel, pose, b, fix, false);
                        let (o, t, _) = over(pose);
                        from = if ok(o, t) { pose[b].rotation } else { skel.bones[b].rest_local.rotation };
                    }
                    if j.kind == Kind::Wrist && before[j.parent] != pose[j.parent] {
                        // A new forearm roll can make even the original hand rotation
                        // infeasible. Compensate that roll before searching the arc.
                        pose[b].rotation = from;
                        let (o, t, r) = over(pose);
                        if !ok(o, t) && t > t0 {
                            let axis = r.parent_turn * j.axis * j.twist_sign();
                            let correction = Quat::from_axis_angle(axis, (-r.twist.signum() * t).to_radians());
                            apply_world_rotation_delta(skel, pose, b, correction, false);
                            let (x, y, _) = over(pose);
                            if ok(x, y) {
                                from = pose[b].rotation;
                            }
                        }
                    }
                    let (mut good, mut bad) = (0.0_f32, 1.0_f32);
                    for _ in 0..20 {
                        let mid = 0.5 * (good + bad);
                        pose[b].rotation = from.slerp(to, mid).normalize();
                        let (o, t, _) = over(pose);
                        if ok(o, t) { good = mid } else { bad = mid }
                    }
                    pose[b].rotation = from.slerp(to, good).normalize();
                    let (_, _, got) = over(pose);
                    let (_, ways, turns) = j.kind.words();
                    let ((way, limit, tried), held) = if ta - t0.max(0.0) > oa - o0.max(0.0) {
                        let side = usize::from(asked.twist < 0.0);
                        ((turns[side], got.twist.abs(), asked.twist.abs()), t0 > 0.25)
                    } else if j.kind == Kind::Ankle {
                        let from = j.leans(asked.d);
                        let to = j.leans(got.d);
                        let k = (0..4).max_by(|&a, &b| (from[a] - to[a]).total_cmp(&(from[b] - to[b]))).unwrap();
                        ((ways[k], to[k], from[k]), o0 > 0.)
                    } else {
                        ((ways[Joint::way(asked.toward)], got.lean, asked.lean), o0 > 0.0)
                    };
                    let reason = if held { worse(&j.name) } else { format!("{}{} {way} {limit:.0}도까지만 됩니다.", j.name, topic(&j.name)) };
                    hits.push(hit(reason, limit, tried));
                }
            }
        }
        // Changing a parent or a knee can push an untouched dependent joint
        // outside its range. Back off the edit, never key the untouched child.
        if let Some(body) = &self.body {
            for j in &body.joints {
                let driver = match j.kind {
                    Kind::Shoulder => Kind::Clavicle,
                    Kind::Wrist => Kind::Elbow,
                    Kind::Hip | Kind::Ankle => Kind::Knee,
                    _ => continue,
                };
                let Some(b) = body.joints.iter().find(|k| k.kind == driver && k.side == j.side)
                    .map(|k| k.chain[0]).filter(|b| seen.contains(b)) else { continue };
                let child = j.chain[0];
                if pending_end == Some(child) || before[b].rotation == pose[b].rotation || (!seen.contains(&child) && before[child] != pose[child]) {
                    continue;
                }
                let Hold::Ball(_, _, _) = self.hold(skel, child) else { continue };
                let a = self.anat.get(&skel.bones[child].name).copied();
                let check = |p: &[Transform]| self.ball_excess(j, a, &skel.compute_world_matrices(p));
                let (o, t, _) = check(before);
                let allowed = |p: &[Transform]| {
                    let (x, y, _) = check(p);
                    x <= o.max(0.0015) && y <= t.max(0.0015)
                };
                if allowed(pose) {
                    continue;
                }
                let from = before[b].rotation;
                let to = pose[b].rotation;
                let next = pose[child].rotation;
                let mut sample = |u: f32| {
                    pose[b].rotation = from.slerp(to, u).normalize();
                    if seen.contains(&child) {
                        pose[child].rotation = before[child].rotation.slerp(next, u).normalize();
                    }
                    allowed(pose)
                };
                let (mut lo, mut hi) = (0., 1.);
                for _ in 0..20 {
                    let mid = (lo + hi) * 0.5;
                    if sample(mid) {
                        lo = mid;
                    } else {
                        hi = mid;
                    }
                }
                sample(lo);
                hits.push(JointClampHit {
                    bone: b,
                    bone_name: skel.bones[b].name.clone(),
                    reason: format!("{} 범위를 넘지 않도록 움직임을 줄였습니다.", j.name),
                    attempted_deg: from.angle_between(to).to_degrees(),
                    limit_deg: from.angle_between(pose[b].rotation).to_degrees(),
                });
            }
        }
        hits
    }
}

/// What holds `bone` when [`clamp_pose_to_joint_limits`] turns it, and why.
pub fn joint_limit_info(skel: &Skeleton, bone: usize) -> JointLimitInfo {
    limit_info(skel, bone, None, None)
}

pub fn limit_info(skel: &Skeleton, bone: usize, grip: Option<usize>, pose: Option<&[Transform]>) -> JointLimitInfo {
    let bone_name = skel.bones.get(bone).map_or_else(String::new, |b| b.name.clone());
    let mut info = JointLimitInfo {
        bone,
        joint: bone_name.clone(),
        bone_name,
        source: "none",
        bend_deg: None,
        reverse_deg: None,
        swing_deg: None,
        twist_deg: None,
        user_limit: None,
        anatomical_limit: None,
        reason: "없는 본입니다.".into(),
        axes: ["+X", "+Y", "-X", "-Y", "+Z", "-Z"],
        mapped: false,
    };
    if bone >= skel.bones.len() {
        return info;
    }
    let weapon = grip.map(|bone| Weapon {
        bone,
        tip: Vec3::ZERO,
        butt: Vec3::ZERO,
        edge: None,
        double_edged: false,
    });
    let limiter = Limiter::with_weapon(skel, weapon);
    if let Some(j) = limiter.joint(skel, bone) {
        let (_, [mut f, o, mut b, i], [t, u]) = j.kind.words();
        if j.kind == Kind::Knee {
            std::mem::swap(&mut f, &mut b);
        }
        info.axes = [f, o, b, i, t, u];
        info.mapped = true;
    }
    match limiter.hold(skel, bone) {
        Hold::Free(why) => info.reason = why,
        Hold::User(l) => {
            info.source = if limiter.users.contains_key(&info.bone_name) { "user" } else { "local" };
            info.mapped = false;
            info.axes = ["+X", "+Y", "-X", "-Y", "+Z", "-Z"];
            let [f, o, b, i, t, u] = local_values(Some(l));
            info.swing_deg = Some([f, o, b, i]);
            info.twist_deg = Some([t, u]);
            info.user_limit = Some(l);
            info.reason = "기본 자세 기준 본의 X·Y·Z 축을 씁니다.".into();
        }
        Hold::Hinge { j, lo, hi, front_is_wrong, slant_deg, twist_deg } => {
            let (bend, reverse) = if front_is_wrong { (-lo, hi) } else { (hi, -lo) };
            info.joint = j.name.clone();
            info.source = "body";
            (info.bend_deg, info.reverse_deg) = (Some(bend), Some(reverse));
            info.swing_deg = slant_deg.map(|s| [bend, s[0], reverse, s[1]]);
            info.twist_deg = twist_deg;
            info.reason = format!("{}{} {bend:.0}도까지 굽고, 반대로는 {reverse:.0}도까지만 됩니다.", j.name, topic(&j.name));
            if let Some([s, _]) = slant_deg {
                info.reason += &format!(" 옆으로 {s:.0}도까지만 됩니다.");
            }
            if let Some([t, _]) = twist_deg {
                info.reason += &format!(" 비틀림은 {t:.0}도까지만 됩니다.");
            }
        }
        Hold::Leg { .. } => {
            info.source = "leg";
            info.reverse_deg = Some(REVERSE_DEG);
            info.reason = format!("동물 다리라 반대로 {REVERSE_DEG:.0}도 넘게 꺾이지 않게만 막습니다. 굽는 최대 각도는 동물마다 달라 막지 않습니다.");
        }
        Hold::Ball(j, swing, twist) => {
            info.joint = j.name.clone();
            info.source = "body";
            info.swing_deg = Some(swing);
            if let Some(p) = pose.filter(|p| p.len() == skel.bones.len()) {
                if let Some(knee) = limiter
                    .body
                    .as_ref()
                    .and_then(|body| body.joints.iter().find(|k| k.side == j.side && k.kind == Kind::Knee))
                {
                    let lean = knee.read(&skel.compute_world_matrices(p)).lean;
                    info.swing_deg = Some(j.policy(&limiter.lim, lean, limiter.anat.get(&info.bone_name).copied()).swing);
                }
            }
            info.twist_deg = twist;
            info.reason = format!("{}{} 사람이 움직일 수 있는 범위에 여유 {:.0}도를 더한 만큼 돌아갑니다.", j.name, topic(&j.name), limiter.lim.slack_deg);
        }
    }
    if let Some(a) = limiter.anat.get(&info.bone_name).copied() {
        info.anatomical_limit = Some(a);
        if limiter.user_hold(skel, bone).is_some() {
            info.source = "user";
            let v = info.values();
            (info.bend_deg, info.reverse_deg) = (Some(v[0]), Some(v[2]));
            if a.is_free() {
                info.swing_deg = Some([180.; 4]);
                info.twist_deg = Some([180.; 2]);
            }
            info.reason = if a.is_free() {
                "직접 제한 없음으로 풀었습니다.".into()
            } else {
                "직접 바꾼 방향은 지정한 각도까지만 돌아갑니다.".into()
            };
        } else {
            info.reason += " 직접 넣은 굽힘·반대쪽 값은 이 본이 어느 쪽으로 굽는지 몰라 쓰지 못했습니다.";
        }
    }
    info
}

#[derive(Debug, Clone, Serialize)]
pub struct Finding {
    /// "range", "speed", "strength", "body" or "bone"; "rig" for a reading that depends on how the
    /// rig rolls its bones and is only a hint.
    pub kind: &'static str,
    pub joint: String,
    pub what: String,
    pub value: f32,
    pub limit: f32,
    /// When it is worst, and the stretch of time it lasts (seconds).
    pub time: f64,
    pub from: f64,
    pub until: f64,
    pub message: String,
}

/// The largest readings of one joint over the motion, in the units and order of [`JointLimits`].
#[derive(Debug, Clone, Default, Serialize)]
pub struct Peak {
    pub lean: [f32; 4],
    /// Bind-relative twist used for limits. The legacy twist field includes the palm offset.
    pub relative_twist: [f32; 2],
    pub twist: [f32; 2],
    pub speed: [f32; 2],
    pub torque: [f32; 2],
}

#[derive(Debug, Clone, Serialize)]
pub struct BodyReport {
    pub frames: usize,
    /// How many stretches of time break each kind of limit.
    pub counts: BTreeMap<&'static str, usize>,
    /// Worst first, at most 30.
    pub findings: Vec<Finding>,
    /// Worst blocking example per kind, computed before the diagnostic display cap.
    pub blocking_examples: BTreeMap<&'static str, Finding>,
    pub peaks: BTreeMap<String, Peak>,
    /// Largest push off the ground and largest sideways drive of the whole body, in g.
    pub body_push_g: f32,
    pub body_drive_g: f32,
}

/// (kind, joint, what) -> (frame, value, limit) of every frame over a limit.
#[derive(Default)]
struct Hits(BTreeMap<(&'static str, String, String), Vec<(usize, f32, f32, Option<f32>)>>);

impl Hits {
    fn add(&mut self, kind: &'static str, joint: &str, what: &str, frame: usize, value: f32, limit: f32) {
        self.record(kind, joint, what, frame, value, limit, None);
    }

    fn record(&mut self, kind: &'static str, joint: &str, what: &str, frame: usize, value: f32, limit: f32, backward: Option<f32>) {
        self.0.entry((kind, joint.to_string(), what.to_string())).or_default().push((frame, value, limit, backward));
    }

    /// One finding per unbroken stretch of frames, worst first.
    fn findings(self, times: &[f64]) -> Vec<Finding> {
        // Ranges are judged by degrees over (20 counts as much as double the speed), the rest by ratio.
        let weight = |kind: &str, v: f32, l: f32| if kind == "range" || kind == "rig" { (v - l) / 20.0 } else { v / l.max(1e-6) - 1.0 };
        let mut out: Vec<(f32, Finding)> = Vec::new();
        for ((kind, joint, what), frames) in self.0 {
            let mut i = 0;
            while i < frames.len() {
                let mut e = i;
                while e + 1 < frames.len() && frames[e + 1].0 <= frames[e].0 + 1 {
                    e += 1;
                }
                let run = &frames[i..=e];
                let &(f, value, limit, backward) = run
                    .iter()
                    .max_by(|a, b| weight(kind, a.3.unwrap_or(a.1), a.2).total_cmp(&weight(kind, b.3.unwrap_or(b.1), b.2)))
                    .unwrap_or(&run[0]);
                let (time, from, until) = (times[f], times[run[0].0], times[run[run.len() - 1].0]);
                let message = match kind {
                    "range" => {
                        let (v,l) = torque_readout(value,limit);
                        if let Some(angle) = backward {
                            format!("{time:.2}초: {joint} {what} 3차원 후방각 {angle:.2}도. 평면 투영각 {v}도, 평면 한계 {l}도입니다.")
                        } else {
                            format!("{time:.2}초: {joint} {what} {v}도. 한계는 {l}도입니다.")
                        }
                    },
                    "rig" => format!("{time:.2}초: {joint} {what} {value:.0}도(기준 {limit:.0}도). 뼈를 어떻게 굴리느냐에 달린 값이라 실제 사람 동작도 넘습니다. 그 부위 메시가 꼬여 보일 때만 보세요."),
                    "speed" => format!(
                        "{time:.2}초: {joint} {what} 초당 {value:.0}도. 관절 하나로는 초당 {limit:.0}도까지입니다. 이 움직임을 {:.1}배 길게 잡거나 몸통부터 차례로 넘기세요.",
                        value / limit.max(1e-6)
                    ),
                    "strength" => {
                        let (value, limit) = torque_readout(value, limit);
                        format!("{time:.2}초: {joint}에 {what} 힘 {value}N·m가 걸립니다. 기준은 {limit}N·m입니다. 타격 앞뒤에서 손목이나 무기 끝이 갑자기 튀는지 확인하세요.")
                    }
                    "bone" => format!("{time:.2}초: {joint} 뼈 길이가 {value:.0}% 달라집니다. 뼈는 늘지 않습니다."),
                    _ => format!("{time:.2}초: 몸 전체가 {what} {value:.1}g. 한계는 {limit:.1}g입니다."),
                };
                out.push((weight(kind, backward.unwrap_or(value), limit), Finding { kind, joint: joint.clone(), what: what.clone(), value, limit, time, from, until, message }));
                i = e + 1;
            }
        }
        // What depends on the rig goes last however far over it is.
        out.sort_by(|a, b| (a.1.kind == "rig").cmp(&(b.1.kind == "rig")).then(b.0.total_cmp(&a.0)));
        out.into_iter().map(|(_, f)| f).collect()
    }
}

// A tiny excess must not be reported as “240 exceeds 240”.
fn torque_readout(value: f32, limit: f32) -> (String, String) {
    for decimals in [0, 2, 4] {
        let a = format!("{value:.decimals$}");
        let b = format!("{limit:.decimals$}");
        if a != b {
            return (a, b);
        }
    }
    (value.to_string(), limit.to_string())
}

// Diagnostic limits describe a neutral person. Preserve the public hinge
// convention (knee flexion is slot 2 internally), even on a rolled rig.
fn elbow_backward_deg(direction: Vec3, front: Vec3) -> f32 {
    (-direction.dot(front)).clamp(0., 1.).asin().to_degrees()
}

#[test]
fn elbow_findings_rank_the_true_backward_angle_within_and_across_runs() {
    let mut hits = Hits::default();
    for (f, projected, actual) in [(0, 80., 14.8), (1, 45., 45.), (3, 90., 20.)] {
        hits.record("range", "arm", "뒤로 꺾임", f, projected, 0., Some(actual));
    }
    let rows = hits.findings(&[0., 1., 2., 3.]);
    assert_eq!(rows.len(), 2);
    assert_eq!((rows[0].time, rows[1].time), (1., 3.));
    assert!(rows[0].message.contains("45.00도"));
}

#[test]
fn lateral_slant_does_not_hide_elbow_reversal() {
    let bend = -51f32.to_radians();
    for (slant, hard) in [(54f32, true), (89., false)] {
        let (s,c) = slant.to_radians().sin_cos();
        let angle = elbow_backward_deg(Vec3::new(s, bend.cos()*c, bend.sin()*c), Vec3::Z);
        assert_eq!(angle > 10., hard);
        let mut hits = Hits::default();
        hits.record("range", "arm", "뒤로 꺾임", 0, 51., 0., Some(angle));
        assert!(hits.findings(&[0.])[0].message.contains(&format!("후방각 {angle:.2}도")));
    }
}

fn broken_range(kind: Kind, axis: usize, degrees: f32) -> bool {
    let stop = match (kind, axis) {
        (Kind::Knee, 0) | (Kind::Elbow, 2) => 10.,
        // Side slant alone is not a signed extension on a rolled hinge.
        (Kind::Knee | Kind::Elbow, 1 | 3) => 90.,
        (Kind::Knee | Kind::Elbow, 0 | 2) => 170.,
        (Kind::Neck | Kind::Spine, _) => 120.,
        (Kind::Wrist, 0..=3) => 110.,
        (Kind::Ankle, 0 | 2) => 120.,
        (Kind::Hip, 0..=3) => 165.,
        // Near-vertical arms have no stable swing azimuth. Local
        // axial inversion and snapping are checked by the upper-body pass.
        (Kind::Shoulder, 2 | 3) => 175.,
        _ => 180.,
    };
    degrees > stop
}

#[test]
fn gate_rejects_reversed_hinges_and_broken_distal_joints() {
    for (kind, reverse, flex) in [(Kind::Knee, 0, 2), (Kind::Elbow, 2, 0)] {
        assert!(broken_range(kind, reverse, 11.));
        assert!(!broken_range(kind, flex, 150.));
        assert!(broken_range(kind, flex, 175.));
    }
    assert!(!broken_range(Kind::Wrist, 1, 55.));
    assert!(broken_range(Kind::Wrist, 1, 145.));
    assert!(broken_range(Kind::Neck, 0, 150.));
}

/// Holds `poses` against the limits. Samples are one frame apart except
/// that the very last key may be between frames, exactly at the clip end.
pub fn check_body(skel: &Skeleton, times: &[f64], poses: &[Vec<Transform>], lim: &BodyLimits, weapon: Option<Weapon>) -> Result<BodyReport, String> {
    let body = Body::for_limits(skel, weapon, lim);
    let n = poses.len();
    if n != times.len() {
        return Err("신체 검사에 쓰는 시각과 자세의 개수가 다릅니다.".into());
    }
    // A partial last interval must not change the forces or speeds
    // measured earlier in the clip.
    let dt = if n > 1 { (times[1] - times[0]) as f32 } else { 0.0 };
    let local_users = joint_limit_overrides();
    let anatomical = anatomical_limit_overrides();
    let mut hits = Hits::default();
    let mut hard = Hits::default();
    let mut peaks = vec![Peak::default(); body.joints.len()];
    let mut reads: Vec<Vec<Reading>> = Vec::with_capacity(n);
    let mut places: Vec<Vec<Vec3>> = Vec::with_capacity(n);
    let peak = |slot: &mut f32, v: f32| *slot = slot.max(v);

    for (f, pose) in poses.iter().enumerate() {
        let world = skel.compute_world_matrices(pose);
        let r: Vec<Reading> = body.joints.iter().map(|j| j.read(&world)).collect();
        for (ji, j) in body.joints.iter().enumerate() {
            let (l, (_, ways, twists)) = (body.limits(ji, &r, lim), j.kind.words());
            let custom = j.chain.iter().find_map(|b| body.custom.get(b).copied());
            let leans = j.leans(r[ji].d);
            for (slot, v) in peaks[ji].lean.iter_mut().zip(leans) {
                peak(slot, v);
            }
            if j.hinge() || j.kind == Kind::Ankle {
                for (k, value) in leans.into_iter().enumerate() {
                    if value > l.swing[k] + REPORT_EPS {
                        // Azimuth alone is unstable near a lateral pole. Measure
                        // the physical backward component on the unit sphere.
                        let backward = (j.kind == Kind::Elbow && k == 2)
                            .then(|| elbow_backward_deg(r[ji].d, j.front));
                        let damage = backward.map_or_else(|| broken_range(j.kind, k, value), |a| a > 10.);
                        let critical = j.explicit_axis(k, custom) || damage;
                        if critical { hard.record("range", &j.name, ways[k], f, value, l.swing[k], backward); }
                        hits.record(if critical { "range" } else { j.finding(k, custom) }, &j.name, ways[k], f, value, l.swing[k], backward);
                    }
                }
            } else {
                let reach = j.reach(l.swing, r[ji].toward);
                if r[ji].lean > reach + REPORT_EPS {
                    let t = r[ji].toward.rem_euclid(360.) / 90.;
                    let k = t as usize % 4;
                    let kind = if t.fract() >= 1e-6 && j.finding((k+1)%4, custom) == "range" {
                        "range"
                    } else { j.finding(k, custom) };
                    let dir = Joint::way(r[ji].toward);
                    let critical = j.explicit_axis(k, custom)
                        || (t.fract() >= 1e-6 && j.explicit_axis((k+1)%4, custom))
                        || broken_range(j.kind, dir, r[ji].lean);
                    if critical { hard.add("range", &j.name, ways[dir], f, r[ji].lean, reach); }
                    hits.add(if critical { "range" } else { kind }, &j.name, ways[dir], f, r[ji].lean, reach);
                }
            }
            if let Some(t) = body.twist(ji, &r) {
                let (side, amount) = if t >= 0.0 { (0, t) } else { (1, -t) };
                peak(&mut peaks[ji].relative_twist[side], amount);
                let absolute = t + j.twist_rest;
                peak(&mut peaks[ji].twist[usize::from(absolute < 0.)], absolute.abs());
                if l.twist[side] < 180. && amount > l.twist[side] + REPORT_EPS {
                    let critical = j.explicit_axis(4 + side, custom) || broken_range(j.kind, 4 + side, amount);
                    if critical { hard.add("range", &j.name, twists[side], f, amount, l.twist[side]); }
                    hits.add(if critical { "range" } else { j.finding(4 + side, custom) }, &j.name, twists[side], f, amount, l.twist[side]);
                }
            }
            if f > 0 && times[f] > times[f - 1] {
                let dt = (times[f] - times[f - 1]) as f32;
                let before = &reads[f - 1];
                let twisting = body.twist(ji, before).zip(body.twist(ji, &r)).map_or(0.0, |(a, b)| ((b - a + 180.0).rem_euclid(360.0) - 180.0).abs());
                for (k, (what, moved)) in [("꺾는 속도", before[ji].d.angle_between(r[ji].d).to_degrees()), ("비트는 속도", twisting)].into_iter().enumerate() {
                    peak(&mut peaks[ji].speed[k], moved / dt);
                    if l.speed[k] > 0.0 && moved / dt > l.speed[k] {
                        hits.add("speed", &j.name, what, f, moved / dt, l.speed[k]);
                    }
                }
            }
        }
        for (&b, l) in &body.local {
            let (x, y, z) = (skel.bones[b].rest_local.rotation.inverse() * pose[b].rotation)
                .normalize()
                .to_euler(EulerRot::XYZ);
            for (i, v) in [x, y, z].map(f32::to_degrees).into_iter().enumerate() {
                let stop = v.clamp(l.min_deg[i], l.max_deg[i]);
                if (v - stop).abs() > REPORT_EPS {
                    let name = &skel.bones[b].name;
                    let bit = if v >= 0. { [0, 1, 4] } else { [2, 3, 5] }[i];
                    let explicit = local_users.contains_key(name) || anatomical.get(name).is_some_and(|a| a.inherited & (1 << bit) == 0);
                    if explicit { hard.add("range", name, ["X", "Y", "Z"][i], f, v.abs(), stop.abs()); }
                    hits.add(if explicit { "range" } else { "rig" }, name, ["X", "Y", "Z"][i], f, v.abs(), stop.abs());
                }
            }
        }
        for &b in &body.bones {
            let (rest, now) = (skel.bones[b].rest_local.translation.length(), pose[b].translation.length());
            if rest > 1e-6 && (now / rest - 1.0).abs() > lim.bone_stretch {
                hits.add("bone", &skel.bones[b].name, "길이", f, (now / rest - 1.0).abs() * 100.0, lim.bone_stretch * 100.0);
            }
        }
        places.push(body.place(&world));
        reads.push(r);
    }

    // Forces come from accelerations, and those from positions two frames apart, so the positions
    // are smoothed first (about 6 Hz, as motion-capture studies of strength do). The limits were set on 30 fps
    // clips, so a faster clip is read over the same 1/30 second.
    let h = if dt > 0.0 { ((1.0 / dt / 30.0).round() as usize).max(1) } else { 1 };
    let step = dt * h as f32;
    let smooth = |f: usize, k: usize| {
        let (a, b, c) = (places[f - h][k], places[f][k], places[f + h][k]);
        if f + h == n - 1 {
            let last = (times[f + h] - times[f]) as f32;
            if last > 0.0 && last != step {
                // Linear motion stays linear at an off-grid end key.
                return (b + a.lerp(c, step / (step + last))) * 0.5;
            }
        }
        (a + b * 2.0 + c) * 0.25
    };
    let (mut push_peak, mut drive_peak) = (0.0_f32, 0.0_f32);
    let masses = body.points.len();
    // A 1-2-1 filter attenuates a step by four. Measure raw COM at
    // equal physical intervals, including the first/last complete triple.
    let mass = body.points.iter().map(|p| p.kg).sum::<f32>();
    if mass > 0. && step > 0. {
        let centers: Vec<Vec3> = places.iter().map(|row|
            row.iter().zip(&body.points).map(|(p,m)| *p * (m.kg/mass)).sum()).collect();
        for f in h..n.saturating_sub(h) {
            let last = (times[f+h] - times[f]) as f32;
            if last <= 0. { continue; }
            let delta = (centers[f+h]-centers[f]) - (centers[f]-centers[f-h])*(last/step);
            let accel = delta.length() * 2. / (last * (step+last) * G);
            if accel > 12. && delta.length() > 0.08 {
                for list in [&mut hits, &mut hard] {
                    list.add("body", "몸 전체", "질량 중심 급가속", f, accel, 12.);
                }
            }
        }
    }
    for f in 2 * h..n.saturating_sub(2 * h) {
        // Force each point mass needs: its acceleration, plus holding it up.
        let force: Vec<Vec3> = (0..masses)
            .map(|k| ((smooth(f + h, k) - smooth(f, k) * 2.0 + smooth(f - h, k)) / (step * step) + Vec3::Y * G) * body.points[k].kg)
            .collect();
        for (ji, j) in body.joints.iter().enumerate() {
            let l = body.limits(ji, &reads[f], lim);
            if l.torque == [0.0, 0.0] {
                continue;
            }
            let pivot = smooth(f, masses + ji);
            let torque: Vec3 = j.load.iter().map(|&k| (smooth(f, k) - pivot).cross(force[k])).sum();
            let r = reads[f][ji];
            let twist = torque.dot(r.limb);
            // A hinge is driven by muscle only about its own axis; bone and ligament take the rest.
            let bend = if j.kind == Kind::Elbow { torque.dot(r.parent_turn * j.out).abs() } else { (torque - r.limb * twist).length() };
            for (k, (what, v)) in [("굽히는", bend), ("비트는", twist.abs())].into_iter().enumerate() {
                peak(&mut peaks[ji].torque[k], v);
                if l.torque[k] > 0.0 && v > l.torque[k] {
                    hits.add("strength", &j.name, what, f, v, l.torque[k]);
                }
            }
        }
        let total: f32 = body.points.iter().map(|p| p.kg).sum();
        if total <= 0. {
            continue;
        }
        let need = force.iter().copied().sum::<Vec3>() / (total * G);
        let (push, drive) = (need.y, Vec3::new(need.x, 0.0, need.z).length());
        push_peak = push_peak.max(push);
        drive_peak = drive_peak.max(drive);
        // The ground only pushes up, and sideways no harder than friction lets it. A quarter g is noise.
        // A light moment (dropping into a crouch, a foot swinging through) counts as full weight:
        // captured running and jumping were faulted there for what the point masses made up.
        let grip = lim.friction * push.max(1.0);
        if drive > grip + 0.25 {
            hits.add("body", "몸 전체", "발이 미끄러지지 않고는 낼 수 없는 수평 가속", f, drive, grip);
        }
        if push < -0.25 {
            hits.add("body", "몸 전체", "중력보다 빠르게 떨어짐", f, 1.0 - push, 1.0);
        }
    }

    let mut blocking_examples = BTreeMap::new();
    for f in hard.findings(times) {
        blocking_examples.entry(f.kind).or_insert(f);
    }
    let findings = hits.findings(times);
    let mut counts = BTreeMap::new();
    for f in &findings {
        *counts.entry(f.kind).or_insert(0) += 1;
    }
    let round = |v: &mut [f32]| v.iter_mut().for_each(|x| *x = x.round());
    Ok(BodyReport {
        frames: n,
        counts,
        blocking_examples,
        findings: findings.into_iter().take(30).collect(),
        peaks: body
            .joints
            .iter()
            .zip(peaks)
            .map(|(j, mut p)| {
                round(&mut p.lean);
                round(&mut p.twist);
                round(&mut p.speed);
                round(&mut p.torque);
                (j.name.clone(), p)
            })
            .collect(),
        body_push_g: (push_peak * 100.0).round() / 100.0,
        body_drive_g: (drive_peak * 100.0).round() / 100.0,
    })
}

/// Poses of `stack` at its own frame rate, over `range` or all of it.
pub fn sample_stack(skel: &Skeleton, stack: &LayerStack, range: Option<(f64, f64)>) -> (Vec<f64>, Vec<Vec<Transform>>) {
    let (dur, fps) = (stack.duration(), stack.fps() as f64);
    let (t0, t1) = range.map_or((0.0, dur), |(a, b)| (a.clamp(0.0, dur), b.clamp(0.0, dur)));
    let steps = (((t1 - t0) * fps).round() as usize).max(1);
    // End on the same key as the composer, including a fractional frame.
    let times: Vec<f64> = (0..=steps).map(|i| {
        if i == steps { t1.max(t0) } else { (t0 + i as f64 / fps).min(t1.max(t0)) }
    }).collect();
    let poses = times.iter().map(|&t| stack.evaluate(skel, t)).collect();
    (times, poses)
}

#[derive(Debug, Clone, Serialize)]
pub struct Baked {
    pub layer_index: usize,
    pub keyed_frames: usize,
    pub changed_bones: Vec<String>,
    /// The furthest each hand, ankle and toe ends up from where it was (m).
    pub moved: BTreeMap<String, f32>,
}

/// Pulls the motion back inside the joint ranges on a new override layer. Speed and strength
/// are not touched: those need the timing changed, which is the animator's call. Neither are
/// the "rig" readings. `None` when every joint is already in range.
pub fn bake_body_limits_to_layer(skel: &Skeleton, stack: &mut LayerStack, lim: &BodyLimits, weapon: Option<Weapon>, range: Option<(f64, f64)>) -> Result<Option<Baked>, String> {
    let body = Body::for_limits(skel, weapon, lim);
    // Every frame is read before any key is written: a key changes how later frames interpolate.
    let (times, poses) = sample_stack(skel, stack, range);
    let fitted: Vec<Vec<Transform>> = poses.iter().map(|p| body.fit(skel, lim, p)).collect();
    let changed: Vec<usize> = (0..skel.bones.len()).filter(|&b| poses.iter().zip(&fitted).any(|(a, c)| a[b] != c[b])).collect();
    if changed.is_empty() {
        return Ok(None);
    }
    let mut moved = BTreeMap::new();
    for role in ["Hand_L", "Hand_R", "Foot_L", "Foot_R", "Toe_L", "Toe_R"] {
        if let Some(b) = bone_for_role(skel, role) {
            let far = poses
                .iter()
                .zip(&fitted)
                .map(|(a, c)| (skel.compute_world_matrices(a)[b].w_axis - skel.compute_world_matrices(c)[b].w_axis).length() * body.unit)
                .fold(0.0_f32, f32::max);
            moved.insert(skel.bones[b].name.clone(), (far * 1000.0).round() / 1000.0);
        }
    }
    let (t0, t1, dur) = (times[0], times[times.len() - 1], stack.duration());
    let (layer_index, keyed_frames) =
        crate::physics::write_override_physics_layer(skel, stack, "Body Limits", &changed, &times, &poses, &fitted, t0, t1, dur, 0.0, range.is_some())?;
    Ok(Some(Baked { layer_index, keyed_frames, changed_bones: changed.iter().map(|&b| skel.bones[b].name.clone()).collect(), moved }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ik::tests::humanoid_skeleton;
    use serde_json::json;

    /// The rest pose with `bone` turned `deg` about a world axis.
    fn turned(skel: &Skeleton, turns: &[(&str, Vec3, f32)]) -> Vec<Transform> {
        let mut pose = skel.rest_pose();
        for &(bone, axis, deg) in turns {
            let b = skel.find_bone_by_name(bone).unwrap();
            apply_world_rotation_delta(skel, &mut pose, b, Quat::from_axis_angle(axis, deg.to_radians()), false);
        }
        pose
    }

    fn check(skel: &Skeleton, poses: &[Vec<Transform>], lim: &BodyLimits, weapon: Option<Weapon>) -> BodyReport {
        let times: Vec<f64> = (0..poses.len()).map(|i| i as f64 / 30.0).collect();
        check_body(skel, &times, poses, lim, weapon).unwrap()
    }

    fn said(r: &BodyReport, joint: &str, what: &str) -> bool {
        r.findings.iter().any(|f| f.joint == joint && f.what == what)
    }

    #[test]
    fn clip_and_range_end_on_the_last_key_even_between_frames() {
        let skel = humanoid_skeleton();
        let hand = skel.find_bone_by_name("hand_r").unwrap();
        for fps in [30., 60., 120.] {
            for samples in [10.26, 10.85] {
                let end = samples / fps;
                let mut clip = crate::clip::Clip::new_empty("fraction", end, fps as f32);
                let mut pose = skel.rest_pose()[hand];
                clip.set_bone_key(hand, 0., pose, 1e-6);
                pose.translation.x += 0.2;
                clip.set_bone_key(hand, end, pose, 1e-6);
                let stack = LayerStack::from_base(clip);
                for range in [None, Some((2.0 / fps, end)), Some((0., 7.225 / fps))] {
                    let (first, last) = range.unwrap_or((0., end));
                    let (times, poses) = sample_stack(&skel, &stack, range);
                    assert_eq!(times[0], first);
                    assert!((times[1] - first - 1. / fps).abs() < 1e-10);
                    assert_eq!(times.last().copied(), Some(last));
                    assert_eq!(poses.last().unwrap()[hand], stack.evaluate(&skel, last)[hand]);
                    assert!(times.windows(2).all(|w| w[0] < w[1]));
                }
            }
        }
    }

    #[test]
    fn a_partial_end_does_not_change_earlier_joint_speed_or_load() {
        let skel = humanoid_skeleton();
        let hand = skel.find_bone_by_name("hand_r").unwrap();
        let weapon = Some(Weapon { bone: hand, tip: Vec3::Y, butt: -Vec3::Y, edge: None, double_edged: false });
        let mut poses = vec![skel.rest_pose(); 24];
        poses[9] = turned(&skel, &[("lowerarm_r", Vec3::Y, 65.)]);
        for fps in [30., 60., 120.] {
            let read = |length: f64| {
                let mut times: Vec<_> = (0..poses.len()).map(|f| f as f64 / fps).collect();
                *times.last_mut().unwrap() = length / fps;
                let report = check_body(&skel, &times, &poses, &BodyLimits::default(), weapon).unwrap();
                (report.peaks["오른 팔꿈치"].speed, report.peaks["오른 어깨"].torque, report.counts)
            };
            let full = read(23.);
            assert!(full.0[0] > 300. && full.1[0] > 1.);
            assert_eq!(full, read(23.262));
            assert_eq!(full, read(22.611));
        }
    }

    #[test]
    fn final_speed_uses_the_duration_of_the_actual_interval() {
        let skel = humanoid_skeleton();
        let poses = [skel.rest_pose(), skel.rest_pose(), turned(&skel, &[("lowerarm_l", Vec3::Y, -40.)])];
        let speed = |end| check_body(&skel, &[0., 1./60., end], &poses, &BodyLimits::default(), None)
            .unwrap().peaks["왼 팔꿈치"].speed[0];
        assert!((speed(1.5/60.) - 2. * speed(2./60.)).abs() < 2.);
        let (a, b) = torque_readout(240.1176, 240.);
        assert_eq!(a, "240.12");
        assert_eq!(b, "240.00");
        assert!(check_body(&skel, &[0., 1.], &poses, &BodyLimits::default(), None).is_err());
    }

    #[test]
    fn rest_pose_is_within_every_range_and_reads_as_a_t_pose() {
        let skel = humanoid_skeleton();
        let r = check(&skel, &[skel.rest_pose()], &BodyLimits::default(), None);
        assert!(r.findings.is_empty(), "{:?}", r.findings);
        // Arms out to the side, drooping a little: about 80 degrees toward "outside".
        for arm in ["왼 어깨", "오른 어깨"] {
            assert!((75.0..=95.0).contains(&r.peaks[arm].lean[1]), "{arm} {:?}", r.peaks[arm]);
        }
    }

    #[test]
    fn hinges_and_neck_report_damage_independently_of_clinical_range() {
        let s = humanoid_skeleton();
        for (bone, axis, deg, hard) in [
            ("calf_r", Vec3::X, -50., true),
            ("lowerarm_l", Vec3::Y, 85., true),
            ("head", Vec3::Y, 90., false),
            ("head", Vec3::Y, 155., true),
        ] {
            let r = check(&s, &[turned(&s, &[(bone, axis, deg)])], &BodyLimits::default(), None);
            assert_eq!(r.blocking_examples.contains_key("range"), hard, "{bone} {:?}", r.findings);
            assert!(r.counts.contains_key("range"));
        }
    }

    #[test]
    fn reflected_feet_reverse_the_diagnostic_plane_and_user_limits_still_block() {
        let mut s = humanoid_skeleton();
        for i in [10, 11, 14, 15, 17, 18, 19, 21, 22, 23] {
            s.bones[i].rest_local.translation.z *= -1.;
        }
        let lim = BodyLimits::default();
        for (angle, hard) in [(-80., false), (45., true)] {
            let r = check(&s, &[turned(&s, &[("calf_l", Vec3::X, angle)])], &lim, None);
            assert_eq!(r.blocking_examples.contains_key("range"), hard, "{:?}", r.findings);
        }
        let knee = s.find_bone_by_name("calf_l").unwrap();
        for (angle, hard) in [(-60., false), (45., true)] {
            let mut p = turned(&s, &[("calf_l", Vec3::X, angle)]);
            let hits = Limiter::new(&s).clamp(&s, &s.rest_pose(), &mut p, &[knee]);
            assert_eq!(!hits.is_empty(), hard, "{angle} {hits:?}");
        }
        let saved = anatomical_limit_overrides();
        crate::ik::set_anatomical_limit_override("calf_l", Some(AnatomicalJointLimit::from_values([25.;6], 62)));
        let r = check(&s, &[turned(&s, &[("calf_l", Vec3::X, -60.)])], &lim, None);
        crate::ik::set_anatomical_limit_overrides(saved);
        assert_eq!(r.blocking_examples["range"].limit, 25.);
    }

    #[test]
    fn raw_center_catches_one_and_two_frame_displacements() {
        let s = humanoid_skeleton();
        for fps in [30., 60.] {
            let times: Vec<_> = (0..15).map(|i| i as f64 / fps).collect();
            for (amount, steps) in [(0.8,1), (0.36,2)] {
                let poses: Vec<_> = (0i32..15).map(|i| {
                    let mut p = s.rest_pose();
                    p[0].translation.z += amount*(i-5).clamp(0,steps) as f32 / steps as f32;
                    p
                }).collect();
                let report = check_body(&s,&times,&poses,&BodyLimits::default(),None).unwrap();
                assert!(report.blocking_examples.contains_key("body"), "{fps} {amount}");
            }
        }
    }

    #[test]
    fn strong_fall_is_advisory_but_teleport_blocks() {
        let s = humanoid_skeleton();
        for teleport in [false, true] {
            let poses: Vec<_> = (0..18).map(|f| {
                let mut p = s.rest_pose();
                let t = f as f32 / 30.;
                p[0].translation.y -= if teleport { if f >= 8 { 3. } else { 0. } } else { 1.5 * G * t * t };
                p
            }).collect();
            let r = check(&s, &poses, &BodyLimits::default(), None);
            assert!(r.counts.contains_key("body"));
            assert_eq!(r.blocking_examples.contains_key("body"), teleport, "{:?}", r.findings);
        }
    }

    #[test]
    fn a_knee_bends_back_but_not_forward() {
        let skel = humanoid_skeleton();
        let lim = BodyLimits::default();
        // About +X the shin swings backward.
        let bent = check(&skel, &[turned(&skel, &[("calf_l", Vec3::X, 90.0)])], &lim, None);
        assert!(bent.findings.is_empty(), "{:?}", bent.findings);
        assert!(bent.peaks["왼 무릎"].lean[2] > 90.0);
        let broken = check(&skel, &[turned(&skel, &[("calf_r", Vec3::X, -50.0)])], &lim, None);
        assert!(said(&broken, "오른 무릎", "앞으로 꺾임"), "{:?}", broken.findings);
        // Folded past what flesh allows, which no rig convention explains away.
        let folded = turned(&skel, &[("calf_l", Vec3::X, 160.0)]);
        let over = check(&skel, &[folded.clone()], &lim, None);
        assert!(over.findings.iter().any(|f| f.kind == "range" && f.joint == "왼 무릎" && f.what == "굽힘"), "{:?}", over.findings);
        let fitted = Body::bind(&skel, None, &lim).unwrap().fit(&skel, &lim, &folded);
        let after = check(&skel, &[fitted], &lim, None);
        assert!(after.findings.is_empty(), "{:?}", after.findings);
    }

    #[test]
    fn toes_pulled_up_too_far_read_the_same_however_the_shin_is_rolled() {
        let skel = humanoid_skeleton();
        let lim = BodyLimits::default();
        // The same shin line and the same foot in the world; only the shin bone's roll differs.
        let rest = skel.compute_world_matrices(&skel.rest_pose());
        let at = |b: &str| rest[skel.find_bone_by_name(b).unwrap()].w_axis.truncate();
        let shin = (at("foot_l") - at("calf_l")).normalize();
        let plain = turned(&skel, &[("foot_l", Vec3::X, -70.0)]);
        let rolled = turned(&skel, &[("calf_l", shin, 60.0), ("foot_l", shin, -60.0), ("foot_l", Vec3::X, -70.0)]);
        let read = |pose: &Vec<Transform>| {
            let r = check(&skel, &[pose.clone()], &lim, None);
            r.findings.iter().find(|f| f.kind == "range" && f.joint == "왼 발목" && f.what == "발등 쪽으로 당김").map(|f| f.value).unwrap_or_else(|| panic!("{:?}", r.findings))
        };
        assert!((read(&plain) - 70.0).abs() < 3.0, "{}", read(&plain));
        assert!((read(&plain) - read(&rolled)).abs() < 0.5, "{} {}", read(&plain), read(&rolled));
        let fitted = Body::bind(&skel, None, &lim).unwrap().fit(&skel, &lim, &plain);
        assert!(!check(&skel, &[fitted], &lim, None).counts.contains_key("range"));
    }

    #[test]
    fn leg_ik_defers_the_old_foot_until_its_rotation_is_solved() {
        let skel = humanoid_skeleton();
        let calf = skel.find_bone_by_name("calf_l").unwrap();
        let foot = skel.find_bone_by_name("foot_l").unwrap();
        let l = Limiter::new(&skel);
        let before = turned(&skel, &[("calf_l", Vec3::X, 90.), ("foot_l", Vec3::X, -45.)]);
        let mut pose = before.clone();
        pose[calf] = skel.bones[calf].rest_local;
        let target = pose[calf].rotation;
        l.clamp_impl(&skel, &before, &mut pose, &[calf], Some(foot));
        assert!(pose[calf].rotation.angle_between(target) < 0.001);
        assert!(!l.clamp(&skel, &before, &mut pose, &[foot]).is_empty());
        assert!(pose[calf].rotation.angle_between(target) < 0.001);
        let r = check(&skel, &[pose], &BodyLimits::default(), None);
        assert!(!r.counts.contains_key("range"), "{:?}", r.findings);
    }

    #[test]
    fn hamstrings_stop_a_straight_leg_sooner_than_a_bent_one() {
        let skel = humanoid_skeleton();
        let lim = BodyLimits::default();
        let straight = check(&skel, &[turned(&skel, &[("thigh_l", Vec3::X, -110.0)])], &lim, None);
        assert!(said(&straight, "왼 고관절", "앞으로 듦"), "{:?}", straight.findings);
        let bent = check(&skel, &[turned(&skel, &[("thigh_l", Vec3::X, -110.0), ("calf_l", Vec3::X, 90.0)])], &lim, None);
        assert!(!said(&bent, "왼 고관절", "앞으로 듦"), "{:?}", bent.findings);
    }

    #[test]
    fn swivel_keeps_the_hand_target_while_relieving_twist() {
        let skel = humanoid_skeleton();
        let (u, h) = (skel.find_bone_by_name("upperarm_l").unwrap(), skel.find_bone_by_name("hand_l").unwrap());
        let rest = skel.rest_pose();
        let start = skel.compute_world_matrices(&rest);
        let line = (start[h].w_axis - start[u].w_axis).truncate().normalize();
        let mut pose = turned(&skel, &[("upperarm_l", line, 130.)]);
        let before = skel.compute_world_matrices(&pose);
        let l = Limiter::new(&skel);
        assert!(!l.clamp(&skel, &rest, &mut pose.clone(), &[u]).is_empty());
        l.swivel_for_grip(&skel, &rest, &mut pose, u, h);
        let after = skel.compute_world_matrices(&pose);
        assert!(before[h].w_axis.distance(after[h].w_axis) < 1e-5);
        assert!(rot(&before[h]).angle_between(rot(&after[h])) < 0.001);
        assert!(l.clamp(&skel, &rest, &mut pose, &[u]).is_empty());
    }

    #[test]
    fn pin_bake_uses_the_gripping_wrist_policy() {
        let skel = humanoid_skeleton();
        let hand = skel.find_bone_by_name("hand_r").unwrap();
        let rest = skel.rest_pose();
        let world = skel.compute_world_matrices(&rest);
        let fore = (world[hand].w_axis - world[skel.bones[hand].parent.unwrap()].w_axis).truncate();
        let goal = turned(&skel, &[("hand_r", fore.cross(-Vec3::Y).normalize(), -70.)]);
        let desired = rot(&skel.compute_world_matrices(&goal)[hand]);
        for (grip, expected) in [(None, 70.), (Some(hand), 55.)] {
            let mut st = LayerStack::from_base(crate::Clip::new_empty("pin", 0.1, 30.));
            let chain = crate::ik::ik_joints(&skel, hand).unwrap();
            crate::pose_tools::bake_limb_goal(&skel, &mut st, &chain, (0., 0.1), 0., true, grip,
                |_| (world[hand].w_axis.truncate(), Some(desired)));
            let pose = st.evaluate(&skel, 0.);
            let lean = check(&skel, &[pose], &BodyLimits::default(), None).peaks["오른 손목"].lean[2];
            assert!((lean - expected).abs() < 1., "{lean} vs {expected}");
        }
    }

    #[test]
    fn a_gripping_wrist_has_less_range_and_fit_brings_it_back() {
        let skel = humanoid_skeleton();
        let lim = BodyLimits::default();
        let hand = skel.find_bone_by_name("hand_r").unwrap();
        let world = skel.compute_world_matrices(&skel.rest_pose());
        let fore = (world[hand].w_axis - world[skel.bones[hand].parent.unwrap()].w_axis).truncate().normalize();
        let palm = (-Vec3::Y + fore * Vec3::Y.dot(fore)).normalize();
        // About this axis the hand drops toward its palm.
        let pose = turned(&skel, &[("hand_r", fore.cross(palm), 70.0)]);
        let free = check(&skel, &[pose.clone()], &lim, None);
        assert!((free.peaks["오른 손목"].lean[0] - 70.0).abs() < 2.0, "{:?}", free.peaks["오른 손목"]);
        assert!(free.findings.is_empty(), "{:?}", free.findings);
        let weapon = Some(Weapon { bone: hand, tip: Vec3::Y, butt: -Vec3::Y, edge: None, double_edged: false });
        let held = check(&skel, &[pose.clone()], &lim, weapon);
        assert!(said(&held, "오른 손목", "손바닥 쪽으로 굽힘"), "{:?}", held.findings);

        let fitted = Body::bind(&skel, weapon, &lim).unwrap().fit(&skel, &lim, &pose);
        let after = check(&skel, &[fitted], &lim, weapon);
        assert!(!after.findings.iter().any(|f| f.kind == "range"), "{:?}", after.findings);
        assert!((after.peaks["오른 손목"].lean[0] - 50.0).abs() < 1.5, "{:?}", after.peaks["오른 손목"]);
    }

    #[test]
    fn fit_spreads_a_spine_correction_and_leaves_a_good_pose_alone() {
        let skel = humanoid_skeleton();
        let lim = BodyLimits::default();
        let body = Body::bind(&skel, None, &lim).unwrap();
        assert_eq!(body.fit(&skel, &lim, &skel.rest_pose()), skel.rest_pose());
        // Arched 80 degrees backward at one bone.
        let pose = turned(&skel, &[("spine_01", Vec3::X, -80.0)]);
        let fitted = body.fit(&skel, &lim, &pose);
        let after = check(&skel, &[fitted.clone()], &lim, None);
        assert!(after.findings.is_empty(), "{:?}", after.findings);
        for name in ["spine_02", "spine_03"] {
            let b = skel.find_bone_by_name(name).unwrap();
            assert!(fitted[b].rotation.angle_between(pose[b].rotation) > 0.1, "{name} took no share");
        }
    }

    #[test]
    fn a_head_turned_too_far_on_a_bent_chest_is_held_to_what_the_neck_gives() {
        let skel = humanoid_skeleton();
        let lim = BodyLimits::default();
        let body = Body::bind(&skel, None, &lim).unwrap();
        let neck = body.joints.iter().find(|j| j.kind == Kind::Neck).unwrap();
        let (chest, head) = (neck.parent, *neck.chain.last().unwrap());
        let at = |pose: &[Transform]| {
            let world = skel.compute_world_matrices(pose);
            (rot(&world[chest]), rot(&world[head]))
        };
        let (c, h) = at(&skel.rest_pose());
        assert!(body.neck_held(&lim, c, h).angle_between(h) < 1e-4, "a neck within its range was moved");
        // Bent 50 degrees forward, then the head swung a quarter turn about the upright.
        let mut pose = turned(&skel, &[("spine_01", Vec3::X, 50.0), ("head", Vec3::Y, 90.0)]);
        let before = check(&skel, &[pose.clone()], &lim, None);
        assert!(before.findings.iter().any(|f| f.joint == "목" && f.kind == "range"));
        let (c, h) = at(&pose);
        let held = body.neck_held(&lim, c, h);
        apply_world_rotation_delta(&skel, &mut pose, head, held * h.inverse(), false);
        let after = check(&skel, &[pose.clone()], &lim, None);
        assert!(!after.findings.iter().any(|f| f.joint == "목"), "{:?}", after.findings);
        // It gave up lean only: the head is still turned as far round.
        let twist = |r: &BodyReport| r.peaks["목"].twist[0] - r.peaks["목"].twist[1];
        assert!((twist(&after) - twist(&before)).abs() < 1.0, "{:?} -> {:?}", before.peaks["목"], after.peaks["목"]);
    }

    #[test]
    fn only_explicit_auxiliary_directions_block_completion() {
        let skel = humanoid_skeleton();
        let body = Body::bind(&skel, None, &BodyLimits::default()).unwrap();
        let elbow = body.joints.iter().find(|j| j.kind == Kind::Elbow).unwrap();
        let a = AnatomicalJointLimit::from_values([10.; 6], 63 ^ (1 << 4));
        assert_eq!(elbow.finding(0, None), "range");
        assert_eq!(elbow.finding(4, None), "rig");
        assert_eq!(elbow.finding(4, Some(a)), "range");
        assert!(elbow.explicit_axis(4, Some(a)));
        assert!(!elbow.explicit_axis(5, Some(a)));
        assert_eq!(elbow.finding(5, Some(a)), "rig");
        for (deg, blocked) in [(80.20, false), (80.30, true)] {
            let pose = turned(&skel, &[("head", Vec3::Y, deg)]);
            let r = check(&skel, &[pose], &BodyLimits::default(), None);
            assert_eq!(r.counts.contains_key("range"), blocked, "{:?}", r.findings);
        }
    }

    #[test]
    fn hinge_slant_uses_the_same_limit_for_check_and_fit() {
        let skel = humanoid_skeleton();
        let lim = BodyLimits::default();
        // The left arm lies along +X and its elbow folds forward; about +Z the forearm lifts
        // straight up instead. The left knee folds back and out to the side at once. Whether
        // that is wrong depends on how the bone above is rolled, which rigs do not agree on.
        let pose = turned(&skel, &[("lowerarm_l", Vec3::Z, 70.0), ("calf_l", Vec3::new(1.0, 0.0, 1.0).normalize(), 70.0)]);
        let r = check(&skel, &[pose.clone()], &lim, None);
        for joint in ["왼 팔꿈치", "왼 무릎"] {
            assert!(
                r.findings
                    .iter()
                    .any(|f| f.kind == "rig" && f.joint == joint && f.what == "옆으로 꺾임" && f.limit == 25.),
                "{:?}",
                r.findings
            );
        }
        let fixed = Body::bind(&skel, None, &lim).unwrap().fit(&skel, &lim, &pose);
        assert!(!check(&skel, &[fixed], &lim, None).counts.contains_key("range"));
    }

    #[test]
    fn a_snap_is_too_fast_and_a_heavy_weapon_at_arms_length_too_strong() {
        let skel = humanoid_skeleton();
        let lim = BodyLimits { strength: 1.0, friction: 1.0, ..BodyLimits::default() };
        // The elbow closes 120 degrees in one frame: 3600 degrees a second.
        let snap = check(&skel, &[skel.rest_pose(), turned(&skel, &[("lowerarm_l", Vec3::Y, -100.0)])], &lim, None);
        assert!(said(&snap, "왼 팔꿈치", "꺾는 속도"), "{:?}", snap.findings);

        let hand = skel.find_bone_by_name("hand_r").unwrap();
        let weapon = Some(Weapon { bone: hand, tip: Vec3::Y, butt: -Vec3::Y, edge: None, double_edged: false });
        let still = vec![skel.rest_pose(); 8];
        let light = check(&skel, &still, &lim, weapon);
        assert!(!light.findings.iter().any(|f| f.kind == "strength"), "{:?}", light.findings);
        // Holding an arm out with 2 kg in the hand takes roughly 25 N·m at the shoulder.
        let held = light.peaks["오른 어깨"].torque[0];
        assert!((15.0..40.0).contains(&held), "shoulder holds {held} N·m");
        let heavy = BodyLimits::with_overrides(&json!({ "weapon_kg": 30.0, "strength": 1.0 })).unwrap();
        // Out of the box only a jump is caught: the same arm passes, eight times a person's strength over.
        assert!(!check(&skel, &still, &BodyLimits::with_overrides(&json!({ "weapon_kg": 30.0 })).unwrap(), weapon).counts.contains_key("strength"));
        assert!(said(&check(&skel, &still, &heavy, weapon), "오른 어깨", "굽히는"));
        // Standing still, the ground carries exactly the body.
        assert!((light.body_push_g - 1.0).abs() < 0.01 && light.body_drive_g < 0.01);
    }

    #[test]
    fn a_stretched_bone_is_reported_and_fit_restores_it() {
        let skel = humanoid_skeleton();
        let lim = BodyLimits::default();
        let mut pose = skel.rest_pose();
        let b = skel.find_bone_by_name("lowerarm_l").unwrap();
        pose[b].translation *= 1.3;
        let r = check(&skel, &[pose.clone()], &lim, None);
        assert!(r.findings.iter().any(|f| f.kind == "bone" && f.joint == "lowerarm_l"), "{:?}", r.findings);
        let fitted = Body::bind(&skel, None, &lim).unwrap().fit(&skel, &lim, &pose);
        assert!((fitted[b].translation.length() - skel.bones[b].rest_local.translation.length()).abs() < 1e-5);
    }

    #[test]
    fn overrides_change_only_what_they_name() {
        let lim = BodyLimits::with_overrides(&json!({ "wrist": { "swing": [10, 10, 10, 10] }, "strength": 1.5 })).unwrap();
        let base = BodyLimits::default();
        assert_eq!(lim.wrist.swing, [10.0; 4]);
        assert_eq!(lim.wrist.twist, base.wrist.twist);
        assert_eq!(lim.knee, base.knee);
        assert_eq!(lim.strength, 1.5);
        assert!(BodyLimits::with_overrides(&json!({ "wirst": {} })).is_err());
        assert_eq!(BodyLimits::with_overrides(&Value::Null).unwrap(), base);
    }

    // ---- clamp_pose_to_joint_limits ----

    const KNIGHT: &str = r"C:\Users\jin\Documents\DoM_SourceArt\Monster\D1_Knight_v3\out\SK_DOM_KnightV3.fbx";
    const MOCAP: &str = r"C:\Users\jin\Documents\DoM_SourceArt\Monster\D1_Knight_v3\anim_mixamo";
    const HOUND_V2: &str = r"C:\Users\jin\Documents\DoM_SourceArt\Monster\D1_Hound_v2\out\SK_DOM_HoundV2.fbx";

    fn load(path: &str) -> Option<crate::Model> {
        let p = std::path::Path::new(path);
        if !p.exists() {
            eprintln!("skipped: {path} is not on this machine");
            return None;
        }
        Some(crate::io::load_model(p).unwrap())
    }

    /// A knee or an elbow and the world axis that folds it its own way.
    struct Hinge {
        name: &'static str,
        upper: usize,
        mid: usize,
        end: usize,
        axis: Vec3,
    }

    fn hinges(skel: &Skeleton) -> Vec<Hinge> {
        let w = skel.compute_world_matrices(&skel.rest_pose());
        let role = |r: &str| bone_for_role(skel, r).unwrap_or_else(|| panic!("{r}"));
        let at = |r: &str| w[role(r)].w_axis.truncate();
        let fwd = Vec3::Y.cross(at("Hand_R") - at("Hand_L"));
        let fwd = Vec3::new(fwd.x, 0.0, fwd.z).normalize();
        // Knees fold the shin back, elbows the forearm forward.
        [("UpperLeg_L", "LowerLeg_L", "Foot_L", -fwd), ("UpperLeg_R", "LowerLeg_R", "Foot_R", -fwd), ("UpperArm_L", "LowerArm_L", "Hand_L", fwd), ("UpperArm_R", "LowerArm_R", "Hand_R", fwd)]
            .into_iter()
            .map(|(upper, mid, end, toward)| Hinge { name: mid, upper: role(upper), mid: role(mid), end: role(end), axis: (at(mid) - at(upper)).normalize().cross(toward).normalize() })
            .collect()
    }

    fn turn(skel: &Skeleton, pose: &mut [Transform], bone: usize, axis: Vec3, deg: f32) {
        apply_world_rotation_delta(skel, pose, bone, Quat::from_axis_angle(axis, deg.to_radians()), false);
    }

    /// How far the hinge is folded its own way from straight, negative the wrong way.
    fn folded(skel: &Skeleton, pose: &[Transform], h: &Hinge) -> f32 {
        let w = skel.compute_world_matrices(pose);
        let d = |a: usize, b: usize| (w[b].w_axis - w[a].w_axis).truncate();
        let flat = |v: Vec3| v - h.axis * v.dot(h.axis);
        let (a, b) = (flat(d(h.upper, h.mid)), flat(d(h.mid, h.end)));
        h.axis.dot(a.cross(b)).atan2(a.dot(b)).to_degrees()
    }

    /// Degrees between two rotations, exact near zero where `angle_between` reads float noise.
    fn moved(a: Quat, b: Quat) -> f32 {
        let d = a.inverse() * b;
        2.0 * Vec3::new(d.x, d.y, d.z).length().min(1.0).asin().to_degrees()
    }

    /// For each hinge: (name, how far it turned when asked 70 its own way, and when asked 70 the wrong way, why).
    fn seventy_each_way(skel: &Skeleton) -> Vec<(&'static str, f32, f32, String)> {
        let rest = skel.rest_pose();
        hinges(skel)
            .into_iter()
            .map(|h| {
                let try_it = |deg: f32| {
                    let mut p = rest.clone();
                    turn(skel, &mut p, h.mid, h.axis, deg);
                    let hits = clamp_pose_to_joint_limits(skel, &rest, &mut p, &[h.mid]);
                    (folded(skel, &p, &h) - folded(skel, &rest, &h), hits.first().map(|x| x.reason.clone()).unwrap_or_default())
                };
                let ((good, _), (bad, why)) = (try_it(70.0), try_it(-70.0));
                (h.name, good, bad, why)
            })
            .collect()
    }

    fn assert_seventy(skel: &Skeleton) {
        let rest = skel.rest_pose();
        for ((name, good, bad, why), h) in seventy_each_way(skel).into_iter().zip(hinges(skel)) {
            let (from, to) = (folded(skel, &rest, &h), folded(skel, &rest, &h) + bad);
            eprintln!("{name}: rest {from:.1} from straight; 70 its own way turns {good:.1}, 70 the wrong way turns {bad:.1} and ends {to:.1} ({why})");
            assert!((good - 70.0).abs() < 0.5, "{name} own way {good}");
            assert!((to + 5.0).abs() < 0.05, "{name} wrong way ends at {to}");
            assert!(why.contains("반대로 굽지 않습니다"), "{why}");
        }
    }

    /// Turns each hinge 30 degrees at a time to 400, both ways; returns the extremes reached.
    fn round_and_round(skel: &Skeleton) -> Vec<(&'static str, f32, f32)> {
        hinges(skel)
            .into_iter()
            .map(|h| {
                let mut ends = [0.0; 2];
                for (k, sign) in [1.0, -1.0].into_iter().enumerate() {
                    let mut p = skel.rest_pose();
                    let mut total = 0.0_f32;
                    while total < 400.0 {
                        let step = (400.0 - total).min(30.0);
                        total += step;
                        let before = p.clone();
                        turn(skel, &mut p, h.mid, h.axis, sign * step);
                        clamp_pose_to_joint_limits(skel, &before, &mut p, &[h.mid]);
                        let now = folded(skel, &p, &h);
                        assert!(now >= -5.05, "{} jumped to the wrong side at {total}: {now}", h.name);
                    }
                    ends[k] = folded(skel, &p, &h);
                }
                (h.name, ends[0], ends[1])
            })
            .collect()
    }

    #[test]
    fn knees_and_elbows_fold_their_own_way_and_stop_the_wrong_way() {
        let skel = humanoid_skeleton();
        assert_seventy(&skel);
        for (name, own, wrong) in round_and_round(&skel) {
            assert!((own - if name.contains("Leg") { 150.0 } else { 160.0 }).abs() < 0.5, "{name} {own}");
            assert!((wrong + 5.0).abs() < 0.05, "{name} {wrong}");
        }
        let knee = skel.find_bone_by_name("calf_r").unwrap();
        let info = joint_limit_info(&skel, knee);
        assert_eq!((info.joint.as_str(), info.source, info.bend_deg, info.reverse_deg), ("오른 무릎", "body", Some(150.0), Some(5.0)));
    }

    // Straight arms pointing down make local Z a pure slant and Y a pure roll.
    fn straight_arms() -> Skeleton {
        let mut skel = humanoid_skeleton();
        for side in ["r", "l"] {
            let upper = skel.find_bone_by_name(&format!("upperarm_{side}")).unwrap();
            let lower = skel.find_bone_by_name(&format!("lowerarm_{side}")).unwrap();
            let hand = skel.find_bone_by_name(&format!("hand_{side}")).unwrap();
            skel.bones[upper].rest_local.rotation = Quat::IDENTITY;
            skel.bones[lower].rest_local.translation = Vec3::NEG_Y * 0.28;
            skel.bones[hand].rest_local.translation = Vec3::NEG_Y * 0.24;
        }
        skel
    }

    #[test]
    fn elbow_slant_and_roll_stop_on_both_sides_and_allow_recovery() {
        let skel = straight_arms();
        let rest = skel.rest_pose();
        for name in ["lowerarm_r", "lowerarm_l"] {
            let b = skel.find_bone_by_name(name).unwrap();
            let info = joint_limit_info(&skel, b);
            assert_eq!(info.swing_deg, Some([160.0, 25.0, 5.0, 25.0]));
            assert_eq!(info.twist_deg, Some([30.0; 2]));
            assert!(info.reason.contains("25도") && info.reason.contains("30도"));
            for sign in [-1.0_f32, 1.0] {
                for (axis, asked, limit, reason) in [(Vec3::Z, 80.0, 25.0, "옆으로 25도"), (Vec3::Y, 90.0, 30.0, "비틀림이 30도")] {
                    let pose = |d: f32| {
                        let mut p = rest.clone();
                        p[b].rotation = Quat::from_axis_angle(axis, (sign * d).to_radians());
                        p
                    };
                    let mut p = pose(asked);
                    let hits = clamp_pose_to_joint_limits(&skel, &rest, &mut p, &[b]);
                    assert_eq!(hits.len(), 1, "{name} {hits:?}");
                    assert!(hits[0].reason.contains(reason), "{hits:?}");
                    assert!(moved(p[b].rotation, pose(limit)[b].rotation) < 0.01, "{name} {sign} {hits:?}");
                    let before = pose(35.0);
                    let mut worse = pose(50.0);
                    let hits = clamp_pose_to_joint_limits(&skel, &before, &mut worse, &[b]);
                    assert!(hits[0].reason.contains("이미 범위를 넘어"));
                    assert!(moved(worse[b].rotation, before[b].rotation) < 0.01);
                    let mut better = pose(20.0);
                    assert!(clamp_pose_to_joint_limits(&skel, &before, &mut better, &[b]).is_empty());
                    assert_eq!(better, pose(20.0));
                }
            }
        }
    }

    #[test]
    fn easing_an_elbow_never_adds_roll_beyond_its_limit_or_existing_overrun() {
        let skel = straight_arms();
        let [upper, elbow, hand] = ["upperarm_r", "lowerarm_r", "hand_r"].map(|n| skel.find_bone_by_name(n).unwrap());
        let limiter = Limiter::new(&skel);
        let Hold::Hinge { j, .. } = limiter.hold(&skel, elbow) else { panic!() };
        for sign in [-1.0_f32, 1.] {
            for (prior, asked, limit) in [(0., 60., 30.), (42., 60., 42.), (42., -60., -30.)] {
                let mut pose = skel.rest_pose();
                pose[elbow].rotation = Quat::from_rotation_y((prior * sign).to_radians());
                let before = skel.compute_world_matrices(&pose);
                pose[elbow].rotation = Quat::from_rotation_z(26f32.to_radians()) * Quat::from_rotation_y((asked * sign).to_radians());
                let target = skel.compute_world_matrices(&pose)[hand].w_axis;
                align_elbow_plane(&skel, &before, &mut pose, upper, elbow);
                let world = skel.compute_world_matrices(&pose);
                let r = j.read(&world);
                assert!((j.hinge_angles(r.d).1.abs() - 25.).abs() < 0.01);
                assert!((r.twist - limit * sign).abs() < 0.01, "{}", r.twist);
                assert!(world[hand].w_axis.distance(target) < 1e-5);
            }
        }
    }

    #[test]
    fn crossing_the_elbow_slant_limit_does_not_reset_roll_in_one_frame() {
        let skel = straight_arms();
        let rest = skel.rest_pose();
        let before = skel.compute_world_matrices(&rest);
        let [upper, elbow, hand] = ["upperarm_r", "lowerarm_r", "hand_r"].map(|n| skel.find_bone_by_name(n).unwrap());
        let solve = |side: f32| {
            let mut pose = rest.clone();
            pose[elbow].rotation = Quat::from_rotation_z(side.to_radians()) * Quat::from_rotation_y(15f32.to_radians());
            let target = skel.compute_world_matrices(&pose)[hand].w_axis;
            align_elbow_plane(&skel, &before, &mut pose, upper, elbow);
            assert!(target.distance(skel.compute_world_matrices(&pose)[hand].w_axis) < 1e-5);
            pose[elbow].rotation
        };
        for sign in [-1., 1.] {
            assert!(moved(solve(sign * 24.99), solve(sign * 25.01)) < 1.);
        }
    }

    #[test]
    fn limb_ik_rechecks_hinge_and_shoulder_after_aiming() {
        let skel = straight_arms();
        let rest = skel.rest_pose();
        let [upper, b, hand] = ["upperarm_r", "lowerarm_r", "hand_r"].map(|n| skel.find_bone_by_name(n).unwrap());
        let chain = [upper, b, hand];
        let mut reference = rest.clone();
        reference[b].rotation = Quat::from_rotation_z(-55f32.to_radians()) * Quat::from_rotation_y(80f32.to_radians());
        let w = skel.compute_world_matrices(&reference);
        let solve = |limits| crate::ik::solve_limb_ik(&skel, &rest, &chain, w[hand].w_axis.truncate(), None, Some(&w), limits);
        let free = solve(false);
        assert!(moved(free[b].rotation, reference[b].rotation) < 0.01);
        let held = solve(true);
        let want = |slant: f32, twist: f32| Quat::from_rotation_z(-slant.to_radians()) * Quat::from_rotation_y(twist.to_radians());
        assert!(moved(held[b].rotation, want(25.0, 30.0)) < 0.01, "{:?}", held[b]);
        let custom = AnatomicalJointLimit {
            bend_deg: 140.0,
            reverse_deg: 5.0,
            swing_deg: 12.0,
            twist_deg: 9.0,
            ..Default::default()
        };
        crate::ik::set_anatomical_limit_override("lowerarm_r", Some(custom));
        // Re-aiming would rotate this shoulder after the first pass.
        crate::ik::set_joint_limit_override("upperarm_r", Some(JointLimit { min_deg: Vec3::ZERO, max_deg: Vec3::ZERO }));
        let tight = solve(true);
        crate::ik::set_joint_limit_override("upperarm_r", None);
        crate::ik::set_anatomical_limit_override("lowerarm_r", None);
        assert!(moved(tight[upper].rotation, rest[upper].rotation) < 0.01);
        assert!(moved(tight[b].rotation, want(12.0, 9.0)) < 0.01, "{:?}", tight[b]);
    }

    #[test]
    fn a_hinge_keeps_its_existing_slant_and_roll_but_limits_new_edits() {
        let skel = humanoid_skeleton();
        let rest = skel.rest_pose();
        let calf = skel.find_bone_by_name("calf_l").unwrap();
        // An imported shin with 60 degrees of roll and 40 of slant is kept as-is.
        let shin = (skel.compute_world_matrices(&rest)[skel.find_bone_by_name("foot_l").unwrap()].w_axis - skel.compute_world_matrices(&rest)[calf].w_axis).truncate().normalize();
        let mut p = rest.clone();
        turn(&skel, &mut p, calf, shin, 60.0);
        turn(&skel, &mut p, calf, Vec3::Z, 40.0);
        let want = p.clone();
        assert!(clamp_pose_to_joint_limits(&skel, &want, &mut p, &[calf]).is_empty());
        assert_eq!(p, want);
        let hits = clamp_pose_to_joint_limits(&skel, &rest, &mut p, &[calf]);
        assert!(hits.iter().any(|h| h.reason.contains("옆으로 25도")), "{hits:?}");
        assert!(hits.iter().any(|h| h.reason.contains("비틀림이 30도")), "{hits:?}");
        assert!(clamp_pose_to_joint_limits(&skel, &rest, &mut p, &[calf]).is_empty());
    }

    #[test]
    fn a_joint_already_past_its_range_is_left_there_and_only_stopped_getting_worse() {
        let skel = humanoid_skeleton();
        past_range_is_kept(&skel);
    }

    fn past_range_is_kept(skel: &Skeleton) {
        let h = hinges(skel).into_iter().find(|h| h.name == "LowerLeg_R").unwrap();
        let arm = bone_for_role(skel, "UpperArm_L").unwrap();
        let mut bent = skel.rest_pose();
        let rest_fold = folded(skel, &bent, &h);
        turn(skel, &mut bent, h.mid, h.axis, -40.0 - rest_fold);
        // Another bone moves: the knee stays bent the wrong way.
        let mut p = bent.clone();
        turn(skel, &mut p, arm, Vec3::Z, 20.0);
        assert!(clamp_pose_to_joint_limits(skel, &bent, &mut p, &[arm, h.mid]).is_empty());
        assert!((folded(skel, &p, &h) + 40.0).abs() < 0.05);
        // Worse is stopped where it was, better goes through.
        let mut worse = bent.clone();
        turn(skel, &mut worse, h.mid, h.axis, -10.0);
        let hits = clamp_pose_to_joint_limits(skel, &bent, &mut worse, &[h.mid]);
        eprintln!("knee bent back 40, asked 50: now {:.2} {:?}", folded(skel, &worse, &h), hits);
        assert!((folded(skel, &worse, &h) + 40.0).abs() < 0.05);
        assert_eq!(hits.len(), 1);
        assert!((hits[0].limit_deg - 40.0).abs() < 0.05 && (hits[0].attempted_deg - 50.0).abs() < 0.05, "{hits:?}");
        assert!(hits[0].reason.contains("이미 범위를 넘어"), "{}", hits[0].reason);
        let mut better = bent.clone();
        turn(skel, &mut better, h.mid, h.axis, 10.0);
        assert!(clamp_pose_to_joint_limits(skel, &bent, &mut better, &[h.mid]).is_empty());
    }

    #[test]
    fn the_users_own_angles_come_first() {
        let _maps = crate::ik::tests::LIMIT_MAPS.lock().unwrap_or_else(|e| e.into_inner());
        // Overrides are shared by every test running at once: this name is only used here.
        let mut skel = humanoid_skeleton();
        let calf = skel.find_bone_by_name("calf_l").unwrap();
        skel.bones[calf].name = "Calf_L".into();
        let h = hinges(&skel).into_iter().find(|h| h.name == "LowerLeg_L").unwrap();
        let name = skel.bones[h.mid].name.clone();
        // A creature knee set free by hand folds the wrong way.
        crate::ik::set_joint_limit_override(&name, Some(JointLimit { min_deg: Vec3::splat(-180.0), max_deg: Vec3::splat(180.0) }));
        let rest = skel.rest_pose();
        let mut p = rest.clone();
        turn(&skel, &mut p, h.mid, h.axis, -60.0 - folded(&skel, &rest, &h));
        let free = clamp_pose_to_joint_limits(&skel, &rest, &mut p, &[h.mid]);
        assert_eq!(joint_limit_info(&skel, h.mid).source, "user");
        // And held tighter than a person.
        crate::ik::set_joint_limit_override(&name, Some(JointLimit { min_deg: Vec3::splat(-20.0), max_deg: Vec3::splat(20.0) }));
        let mut q = rest.clone();
        turn(&skel, &mut q, h.mid, Vec3::X, 50.0);
        let held = clamp_pose_to_joint_limits(&skel, &rest, &mut q, &[h.mid]);
        crate::ik::set_joint_limit_override(&name, None);
        assert!(free.is_empty() && (folded(&skel, &p, &h) + 60.0).abs() < 0.1);
        assert_eq!(held.len(), 1, "{held:?}");
        assert!((held[0].limit_deg - 20.0).abs() < 0.1 && held[0].reason.contains("직접 정한 범위"), "{held:?}");
        assert!(q[h.mid].rotation.angle_between(rest[h.mid].rotation).to_degrees() < 20.5);
    }

    #[test]
    fn the_users_bend_and_reverse_come_before_xyz_and_the_body() {
        let _maps = crate::ik::tests::LIMIT_MAPS.lock().unwrap_or_else(|e| e.into_inner());
        // Overrides are shared by every test running at once: this name is only used here.
        let mut skel = humanoid_skeleton();
        let calf = skel.find_bone_by_name("calf_r").unwrap();
        skel.bones[calf].name = "Calf_R".into();
        let h = hinges(&skel).into_iter().find(|h| h.name == "LowerLeg_R").unwrap();
        let rest = skel.rest_pose();
        let rest_fold = folded(&skel, &rest, &h);
        let bend_to = |deg: f32| {
            let mut p = rest.clone();
            turn(&skel, &mut p, h.mid, h.axis, deg - rest_fold);
            let hits = clamp_pose_to_joint_limits(&skel, &rest, &mut p, &[h.mid]);
            (folded(&skel, &p, &h), hits)
        };
        let lim = AnatomicalJointLimit {
            bend_deg: 90.0,
            reverse_deg: 20.0,
            swing_deg: 180.0,
            twist_deg: 180.0,
            ..Default::default()
        };
        // An older X·Y·Z range on the same bone is passed over.
        crate::ik::set_joint_limit_override("Calf_R", Some(JointLimit { min_deg: Vec3::splat(-1.0), max_deg: Vec3::splat(1.0) }));
        crate::ik::set_anatomical_limit_override("Calf_R", Some(lim));
        let ((wrong, wrong_hits), (own, _), (fine, fine_hits)) = (bend_to(-60.0), bend_to(120.0), bend_to(-15.0));
        let info = joint_limit_info(&skel, h.mid);
        crate::ik::set_anatomical_limit_override(
            "Calf_R",
            Some(AnatomicalJointLimit {
                bend_deg: 180.0,
                reverse_deg: 180.0,
                swing_deg: 180.0,
                twist_deg: 180.0,
                ..Default::default()
            }),
        );
        let (free, free_hits) = bend_to(-60.0);
        let free_info = joint_limit_info(&skel, h.mid);
        crate::ik::set_anatomical_limit_override("Calf_R", None);
        crate::ik::set_joint_limit_override("Calf_R", None);
        eprintln!("user knee: asked -60 ends {wrong:.1}, asked 120 ends {own:.1}, asked -15 ends {fine:.1}, freed -60 ends {free:.1}");
        assert!((wrong + 20.0).abs() < 0.1 && wrong_hits[0].reason.contains("반대로 굽지 않습니다"), "{wrong} {wrong_hits:?}");
        assert!((own - 90.0).abs() < 0.1, "{own}");
        assert!((fine + 15.0).abs() < 0.1 && fine_hits.is_empty());
        assert_eq!((info.source, info.bend_deg, info.reverse_deg, info.anatomical_limit), ("user", Some(90.0), Some(20.0), Some(lim)));
        assert_eq!((info.swing_deg, info.twist_deg, info.joint.as_str()), (Some([90.0, 180.0, 20.0, 180.0]), Some([180.0; 2]), "오른 무릎"));
        assert!((free + 60.0).abs() < 0.1 && free_hits.is_empty(), "{free}");
        assert_eq!(free_info.source, "user");
    }

    #[test]
    fn missing_foot_keeps_the_opposite_arm_and_wrist_bound() {
        let mut skel = humanoid_skeleton();
        let foot = skel.find_bone_by_name("foot_l").unwrap();
        skel.bones[foot].name = "unrecognized".into();
        let hand = skel.find_bone_by_name("hand_r").unwrap();
        let rest = skel.rest_pose();
        let mut p = rest.clone();
        assert!(joint_limit_info(&skel, hand).mapped);
        turn(&skel, &mut p, hand, Vec3::Y, 120.);
        assert!(check(&skel, &[p.clone()], &BodyLimits::default(), None).counts.contains_key("range"));
        assert!(!clamp_edit(&skel, &rest, &mut p, None).is_empty());
        assert!(!check(&skel, &[p], &BodyLimits::default(), None).counts.contains_key("range"));
    }

    #[test]
    fn wrist_and_neck_stop_at_their_ranges() {
        let skel = humanoid_skeleton();
        let rest = skel.rest_pose();
        let hand = skel.find_bone_by_name("hand_r").unwrap();
        let mut p = rest.clone();
        turn(&skel, &mut p, hand, Vec3::Y, 120.0);
        assert!(!clamp_pose_to_joint_limits(&skel, &rest, &mut p, &[hand]).is_empty());
        assert_eq!(joint_limit_info(&skel, hand).source, "body");
        assert!(!check(&skel, &[p], &BodyLimits::default(), None).counts.contains_key("range"));
        let head = skel.find_bone_by_name("head").unwrap();
        let mut p = rest.clone();
        turn(&skel, &mut p, head, Vec3::Y, 120.0);
        let hits = clamp_pose_to_joint_limits(&skel, &rest, &mut p, &[head]);
        assert_eq!(hits.len(), 1, "{hits:?}");
        assert!((hits[0].limit_deg - 80.0).abs() < 1.0 && hits[0].reason.starts_with("목은"), "{hits:?}");
        let r = check(&skel, &[p], &BodyLimits::default(), None);
        assert!(!r.findings.iter().any(|f| f.joint == "목" && f.kind == "range"), "{:?}", r.findings);
    }

    #[test]
    fn a_dogs_leg_only_stops_folding_the_wrong_way() {
        let skel = crate::limbs::tests::rig(crate::limbs::tests::HOUND);
        dog_legs(&skel);
    }

    /// Every standing leg joint: folded 40 more its own way passes, the wrong way stops at 5.
    /// Returns how many joints were held and how many were left free.
    fn dog_legs(skel: &Skeleton) -> (usize, usize) {
        let rest = skel.rest_pose();
        let w = skel.compute_world_matrices(&rest);
        let body = read_body(skel);
        let (mut held, mut free) = (0, 0);
        for l in body.limbs.iter().filter(|l| l.stands) {
            for (k, fold) in l.folds.iter().enumerate() {
                let (above, mid) = (l.joints[k], l.joints[k + 1]);
                let info = joint_limit_info(skel, mid);
                eprintln!("{}: {} {:.1}도 - {}", info.bone_name, info.source, fold.length().to_degrees(), info.reason);
                if fold.length() < SURE_FOLD {
                    assert_eq!(info.source, "none");
                    assert!(info.reason.contains("거의 펴져"));
                    free += 1;
                    continue;
                }
                assert_eq!(info.source, "leg");
                let h = (rot(&w[above]) * fold.normalize()).normalize();
                let rest_fold = fold.length().to_degrees();
                let mut good = rest.clone();
                turn(skel, &mut good, mid, h, 40.0);
                assert!(clamp_pose_to_joint_limits(skel, &rest, &mut good, &[mid]).is_empty());
                let mut bad = rest.clone();
                turn(skel, &mut bad, mid, h, -(rest_fold + 40.0));
                let hits = clamp_pose_to_joint_limits(skel, &rest, &mut bad, &[mid]);
                assert_eq!(hits.len(), 1, "{}", info.bone_name);
                assert!((hits[0].limit_deg - 5.0).abs() < 0.05 && (hits[0].attempted_deg - 40.0).abs() < 0.1, "{hits:?}");
                assert!((bad[mid].rotation.angle_between(rest[mid].rotation).to_degrees() - (rest_fold + 5.0)).abs() < 0.1);
                held += 1;
            }
        }
        (held, free)
    }

    #[test]
    fn fabrik_with_limits_keeps_a_knee_from_folding_the_wrong_way() {
        let skel = humanoid_skeleton();
        let rest = skel.rest_pose();
        for name in ["LowerLeg_L", "LowerArm_R"] {
            let h = hinges(&skel).into_iter().find(|h| h.name == name).unwrap();
            let w = skel.compute_world_matrices(&rest);
            let at = |b: usize| w[b].w_axis.truncate();
            // The end pulled in toward the root, along the line the chain would fold the wrong way.
            let wrong = h.axis.cross(at(h.mid) - at(h.upper)).normalize() * -1.0;
            let target = at(h.upper) + (at(h.end) - at(h.upper)) * 0.6 + wrong * 0.1;
            let chain = [h.upper, h.mid, h.end];
            let free = crate::ik::solve_fabrik(&skel, &rest, &chain, target, 16, 1e-4, false);
            let held = crate::ik::solve_fabrik(&skel, &rest, &chain, target, 16, 1e-4, true);
            eprintln!("{name}: FABRIK folds {:.1} without limits, {:.1} with", folded(&skel, &free, &h), folded(&skel, &held, &h));
            assert!(folded(&skel, &free, &h) < -5.05, "the case does not fold the wrong way");
            assert!(folded(&skel, &held, &h) >= -5.05);
        }
    }

    #[test]
    fn tabard_knight_lowerarm_stops_world_z_and_axial_turns() {
        let Some(m) = load(r"C:\Users\jin\Documents\DoM_SourceArt\Monster\_anim_1220\_pilot_compare\SK_DOM_KnightV3_TabardRig.fbx") else { return };
        let skel = &m.skeleton;
        let b = skel.find_bone_by_name("lowerarm_r").unwrap();
        let rest = skel.rest_pose();
        let limiter = Limiter::new(skel);
        let Hold::Hinge { j, .. } = limiter.hold(skel, b) else { panic!("missing elbow") };
        let origin = j.read(&skel.compute_world_matrices(&rest));
        for sign in [-1.0_f32, 1.0] {
            for mode in ["deltaZ", "localZ", "worldZ", "side", "twist"] {
                let mut pose = rest.clone();
                let z = Quat::from_rotation_z((sign * 80.).to_radians());
                match mode {
                    "localZ" => pose[b].rotation = z,
                    "deltaZ" => pose[b].rotation *= z,
                    "worldZ" => turn(skel, &mut pose, b, Vec3::Z, sign * 80.),
                    "side" => turn(skel, &mut pose, b, origin.d.cross(j.out).normalize(), sign * 80.),
                    _ => turn(skel, &mut pose, b, origin.limb, sign * 90.),
                }
                let raw = j.read(&skel.compute_world_matrices(&pose));
                let hits = limiter.clamp(skel, &rest, &mut pose, &[b]);
                let r = j.read(&skel.compute_world_matrices(&pose));
                let (bend, side) = j.hinge_angles(r.d);
                eprintln!("TabardRig {mode} {sign}: {:?} {:.2} -> bend {bend:.3} side {side:.3} twist {:.3} {hits:?}", j.hinge_angles(raw.d), raw.twist, r.twist);
                let (asked_bend, asked_side) = j.hinge_angles(raw.d);
                assert!((bend - asked_bend.clamp(-5.0, 160.0)).abs() < 0.01);
                assert!((side - asked_side.clamp(-25.0, 25.0)).abs() < 0.01);
                assert!((r.twist - raw.twist.clamp(-30.0, 30.0)).abs() < 0.01);
                if mode == "worldZ" || mode == "side" {
                    assert!(hits.iter().any(|h| h.reason.contains("옆으로 25도")), "{hits:?}");
                } else if mode == "twist" {
                    assert!(hits.iter().any(|h| h.reason.contains("비틀림이 30도")), "{hits:?}");
                }
            }
        }
        let finger = bone_for_role(skel, "Index1_R").unwrap();
        let Hold::Hinge { j, .. } = limiter.hold(skel, finger) else { panic!("missing finger") };
        let mut pose = rest.clone();
        turn(skel, &mut pose, finger, j.axis, 60.0);
        turn(skel, &mut pose, finger, j.axis.cross(j.out).normalize(), 50.0);
        let hits = limiter.clamp(skel, &rest, &mut pose, &[finger]);
        assert!(hits.iter().any(|h| h.reason.contains("옆으로 25도")), "{hits:?}");
        assert!(hits.iter().any(|h| h.reason.contains("비틀림이 20도")), "{hits:?}");

        let mut session = crate::AnimSession { model: Some(m), ..Default::default() };
        session.sync_working_pose();
        let args = json!({"bone":"lowerarm_r", "rotate_by_deg":[0,0,80], "space":"world", "apply_limits":true});
        let out = session.execute_rpc("set_bone_pose", &args).unwrap();
        assert_eq!(out["clamped"][0]["limit_deg"], 25.0, "{out}");
        session.execute_rpc("undo", &json!({})).unwrap();
        assert!(moved(session.working_pose[b].rotation, rest[b].rotation) < 0.01);
    }

    #[test]
    fn knight_knees_and_elbows_stop_the_wrong_way() {
        let Some(m) = load(KNIGHT) else { return };
        let skel = &m.skeleton;
        assert_seventy(skel);
        for (name, own, wrong) in round_and_round(skel) {
            eprintln!("{name}: 400 degrees its own way ends at {own:.1}, the wrong way at {wrong:.1}");
            assert!((wrong + 5.0).abs() < 0.05, "{name} {wrong}");
            assert!(own > 140.0, "{name} {own}");
        }
        past_range_is_kept(skel);
    }

    #[test]
    fn captured_motion_keeps_its_knees_and_elbows() {
        let dir = std::path::Path::new(MOCAP);
        if !dir.exists() {
            eprintln!("skipped: {MOCAP} is not on this machine");
            return;
        }
        let mut files: Vec<_> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("fbx"))).collect();
        files.sort();
        assert!(files.len() >= 9, "{files:?}");
        let mut worst = 0.0_f32;
        let mut peaks = [(0.0_f32, 0.0_f32); 2];
        let mut total = 0;
        for path in &files {
            let m = crate::io::load_model(path).unwrap();
            let skel = &m.skeleton;
            let rest = skel.rest_pose();
            let all: Vec<usize> = (0..skel.bones.len()).collect();
            let watched: Vec<usize> = ["LowerLeg_L", "LowerLeg_R", "LowerArm_L", "LowerArm_R"].iter().map(|r| bone_for_role(skel, r).unwrap()).collect();
            let limiter = Limiter::new(skel);
            let (mut frames, mut most, mut others) = (0, 0.0_f32, BTreeMap::<String, usize>::new());
            for clip in &m.clips {
                let steps = (clip.duration * clip.fps as f64).round() as usize;
                for f in 0..=steps {
                    let pose = crate::clip::sample_pose(skel, clip, f as f64 / clip.fps as f64);
                    // Applying the same rotations as new edits from rest must still
                    // preserve the captured fold, even when slant or twist hits a stop.
                    let mut edited = pose.clone();
                    limiter.clamp(skel, &rest, &mut edited, &watched);
                    let raw = skel.compute_world_matrices(&pose);
                    let fixed = skel.compute_world_matrices(&edited);
                    let mut before = rest.clone();
                    for &b in &watched {
                        let Hold::Hinge { j, .. } = limiter.hold(skel, b) else { panic!("missing hinge {b}") };
                        let (a, z) = (j.read(&raw), j.read(&fixed));
                        let (bend, slant) = j.hinge_angles(a.d);
                        let (after, side) = j.hinge_angles(z.d);
                        let peak = &mut peaks[usize::from(j.kind == Kind::Elbow)];
                        peak.0 = peak.0.max(slant.abs());
                        peak.1 = peak.1.max(a.twist.abs());
                        assert!((bend - after).abs() < 0.5, "{path:?} {f} {} {bend} -> {after}", j.name);
                        assert!((side - slant.clamp(-25.0, 25.0)).abs() < 0.01, "{path:?} {f} {} {side}", j.name);
                        assert!((z.twist - a.twist.clamp(-30.0, 30.0)).abs() < 0.01, "{path:?} {f} {} {}", j.name, z.twist);
                        if slant.abs() <= 25.0 && a.twist.abs() <= 30.0 {
                            assert!(moved(edited[b].rotation, pose[b].rotation) < 0.5);
                        }
                        // The imported hinge itself is already in place. Editing the
                        // surrounding bones must not erase its authored roll or slant.
                        before[b] = pose[b];
                    }
                    let mut held = pose.clone();
                    for h in limiter.clamp(skel, &before, &mut held, &all) {
                        *others.entry(h.bone_name).or_default() += 1;
                    }
                    for &b in &watched {
                        most = most.max(moved(held[b].rotation, pose[b].rotation));
                    }
                    frames += 1;
                }
            }
            eprintln!("{}: {frames} frames, knees and elbows moved at most {most:.4} deg; other stops {others:?}", path.file_name().unwrap().to_string_lossy());
            worst = worst.max(most);
            total += frames;
        }
        eprintln!("{} clips, {total} frames: peak (slant, twist) knee {:?}, elbow {:?}; imported hinge change {worst:.4}", files.len(), peaks[0], peaks[1]);
        assert!(worst < 0.5, "{worst}");
    }

    #[test]
    fn a_mixamo_rig_stops_the_wrong_way_too() {
        let Some(m) = load(&format!(r"{MOCAP}\Idle.fbx")) else { return };
        let skel = &m.skeleton;
        assert!(skel.find_bone_by_name("mixamorig:LeftLeg").or_else(|| skel.bones.iter().position(|b| b.name.ends_with("LeftLeg"))).is_some());
        assert_seventy(skel);
        for (name, _, wrong) in round_and_round(skel) {
            assert!((wrong + 5.0).abs() < 0.05, "{name} {wrong}");
        }
    }

    #[test]
    fn the_hound_holds_its_legs_or_says_why_not() {
        let Some(m) = load(HOUND_V2) else { return };
        let skel = &m.skeleton;
        assert!(Body::bind(skel, None, &BodyLimits::default()).is_err(), "the hound read as a person");
        let (held, free) = dog_legs(skel);
        eprintln!("hound: {held} leg joints held, {free} left free");
        assert!(held + free > 0);
    }
}
