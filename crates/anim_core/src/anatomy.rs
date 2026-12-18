//! Human body limits: how far each joint turns, how fast and how hard muscle can drive it, and
//! bones that keep their length.
//!
//! Angles are read the way a clinician reads them: how far the limb leans from the neutral
//! standing pose toward front / outside / back / inside, and how far it twists about itself. They
//! are measured against the rest pose, so one table fits any humanoid rig.

use std::collections::BTreeMap;
use std::f32::consts::FRAC_PI_2;

use glam::{Mat4, Quat, Vec3};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::compose::Weapon;
use crate::ik::apply_world_rotation_delta;
use crate::layer::LayerStack;
use crate::motion_ops::bone_for_role;
use crate::skeleton::{Skeleton, Transform};

pub(crate) const G: f32 = 9.81;

/// Metres per rig unit. A rig far from human size is taken to be a person in other units.
pub(crate) fn metres_per_unit(skel: &Skeleton) -> f32 {
    let scale = crate::physics::char_scale(skel);
    if (0.5..=2.0).contains(&scale) { 1.0 } else { 1.0 / scale }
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
            shoulder: j([170.0, 165.0, 50.0, 30.0], [70.0, 90.0], [1350.0, 2500.0], [110.0, 55.0]),
            elbow: j([145.0, 10.0, 5.0, 10.0], [0.0, 0.0], [2000.0, 0.0], [75.0, 0.0]),
            wrist: j([75.0, 20.0, 65.0, 30.0], [80.0, 85.0], [2500.0, 0.0], [30.0, 0.0]),
            hip: j([125.0, 40.0, 15.0, 25.0], [35.0, 40.0], [1000.0, 0.0], [0.0, 0.0]),
            knee: j([5.0, 10.0, 140.0, 10.0], [20.0, 30.0], [2050.0, 0.0], [0.0, 0.0]),
            ankle: j([40.0, 30.0, 50.0, 30.0], [30.0, 20.0], [1300.0, 0.0], [0.0, 0.0]),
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
        }
    }

    /// Which readings hold on any rig: the [front, outside, back, inside] leans, then the twist.
    /// The others hang on how a rig rolls its bones or where it rests them (a collarbone, which
    /// way round a hinge folds, a limb's roll about its own length). Motion capture of real
    /// people breaks those freely, so they are reported apart as "rig" and never corrected.
    fn firm(self) -> ([bool; 4], bool) {
        match self {
            Kind::Spine | Kind::Neck => ([true; 4], true),
            Kind::Shoulder | Kind::Hip | Kind::Wrist => ([true; 4], false),
            Kind::Elbow => ([true, false, false, false], false),
            Kind::Knee => ([false, false, true, false], false),
            Kind::Ankle => ([true, false, true, false], true),
            Kind::Clavicle => ([false; 4], false),
        }
    }
}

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
        matches!(self.kind, Kind::Elbow | Kind::Knee)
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
            Kind::Elbow | Kind::Knee => self.hinge_angles(d),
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

    /// The reach that holds on any rig: a hinge by how far it folds, whichever way round its
    /// bones say that is, and any other joint with the ways that hang on bone roll left open.
    fn firm_swing(&self, swing: [f32; 4]) -> [f32; 4] {
        let firm = self.kind.firm().0;
        if self.hinge() {
            return [swing[0].max(swing[2]); 4];
        }
        std::array::from_fn(|i| if firm[i] { swing[i] } else { 180.0 })
    }

    /// The reading furthest past a limit that hangs on the rig: (way, value, limit).
    fn loose_over(&self, swing: [f32; 4], r: &Reading) -> Option<(usize, f32, f32)> {
        if self.kind == Kind::Clavicle {
            let (over, _) = self.pull_in(swing, r.d);
            return (over > 0.0).then(|| (Self::way(r.toward), r.lean, r.lean - over));
        }
        let (firm, leans) = (self.kind.firm().0, self.leans(r.d));
        (0..4)
            .filter(|&i| !firm[i] && leans[i] > swing[i] + 0.25)
            .max_by(|&a, &b| (leans[a] - swing[a]).total_cmp(&(leans[b] - swing[b])))
            .map(|i| (i, leans[i], swing[i]))
    }

    /// Which of front, outside, back, inside `toward` is nearest.
    fn way(toward: f32) -> usize {
        ((toward + 45.0).rem_euclid(360.0) / 90.0) as usize % 4
    }

    /// How far the limb may lean in the direction `toward`.
    fn reach(&self, swing: [f32; 4], toward: f32) -> f32 {
        let t = toward.rem_euclid(360.0) / 90.0;
        let i = t as usize % 4;
        let (a, b, f) = (swing[i].max(0.1), swing[(i + 1) % 4].max(0.1), t.fract());
        let r = if matches!(self.kind, Kind::Shoulder | Kind::Hip) {
            // A ball joint opens up between two directions: a raised thigh spreads wide.
            a + (b - a) * f
        } else {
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
            let held = lift.clamp(-swing[2], swing[0]);
            if (lift - held).abs() < 0.25 {
                return (0.0, d);
            }
            // The toes go up and down about the line across the shin and the foot.
            let hinge = self.shin.cross(d).normalize_or_zero();
            return ((lift - held).abs(), Quat::from_axis_angle(hinge, (held - lift).to_radians()) * d);
        }
        let lean = self.axis.angle_between(d).to_degrees();
        let toward = d.dot(self.out).atan2(d.dot(self.front)).to_degrees();
        // A quarter degree of give, so a limb set on the edge does not read as over it.
        if lean <= self.reach(swing, toward) + 0.25 {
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
        let fwd = up.cross(pos(need("Hand_R")?) - pos(need("Hand_L")?));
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
            let part = |r: &str| need(&format!("{r}_{s}"));
            let outward = left * if s == "L" { 1.0 } else { -1.0 };
            let (upper, lower, hand) = (part("UpperArm")?, part("LowerArm")?, part("Hand")?);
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
            let palm = thumb.map(|t| flat(fingers.cross(t) * outward.dot(left))).filter(|p| *p != Vec3::ZERO).unwrap_or(flat(-up));
            add(Kind::Wrist, word, lower, vec![hand], fingers, fore, palm, thumb.unwrap_or(fwd));
            wrist_rest.push(fore.dot(flat(-up).cross(palm)).atan2(flat(-up).dot(palm)).to_degrees() * outward.dot(left));
            let (thigh, calf, foot) = (part("UpperLeg")?, part("LowerLeg")?, part("Foot")?);
            add(Kind::Hip, word, pelvis, vec![thigh], dir(thigh, calf), -up, fwd, outward);
            add(Kind::Knee, word, thigh, vec![calf], dir(calf, foot), dir(thigh, calf), fwd, outward);
            let toe = role(&format!("Toe_{s}"));
            let toes = toe.map_or(fwd, |t| dir(foot, t));
            add(Kind::Ankle, word, calf, vec![foot], toes, toes, up, outward);
            shins.push(dir(calf, foot));
            segments.extend([
                (upper, upper, lower, 0.0271, 0.5772, 0.285),
                (lower, lower, hand, 0.0162, 0.4574, 0.276),
                (hand, hand, hand, 0.0061, 0.0, 0.0),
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
        for (j, t) in joints.iter_mut().filter(|j| j.kind == Kind::Wrist).zip(wrist_rest) {
            j.twist_rest = t;
        }
        for (j, s) in joints.iter_mut().filter(|j| j.kind == Kind::Ankle).zip(shins) {
            j.shin = s;
        }
        for j in &mut joints {
            j.load = (0..points.len()).filter(|&i| under(skel, points[i].0, j.chain[0])).collect();
        }
        Ok(Self {
            bones: joints.iter().flat_map(|j| j.chain.clone()).collect(),
            joints,
            points: points.into_iter().map(|(_, p)| p).collect(),
            unit: metres_per_unit(skel),
        })
    }

    fn mate(&self, ji: usize, kind: Kind) -> Option<usize> {
        self.joints.iter().position(|k| k.kind == kind && k.side == self.joints[ji].side)
    }

    /// The joint's limits in this pose, slack included: two-joint muscles tie the hip and the
    /// ankle to the knee, and a firm grip narrows the wrist.
    fn limits(&self, ji: usize, reads: &[Reading], lim: &BodyLimits) -> JointLimits {
        let j = &self.joints[ji];
        let mut l = lim.of(j.kind);
        let knee = self.mate(ji, Kind::Knee).map_or(0.0, |k| reads[k].lean);
        let ease = |tight: f32, free: f32, by: f32| tight + (free - tight) * (knee / by).clamp(0.0, 1.0);
        match j.kind {
            Kind::Hip => l.swing[0] = ease(lim.hip_front_knee_straight, l.swing[0], 90.0),
            Kind::Ankle => l.swing[0] = lim.ankle_front(knee),
            Kind::Wrist if j.grips => l.swing = lim.wrist_grip,
            _ => {}
        }
        for v in l.swing.iter_mut().chain(&mut l.twist) {
            *v += lim.slack_deg;
        }
        for v in l.speed.iter_mut().chain(&mut l.torque) {
            *v *= lim.strength;
        }
        l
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
        let (over, d) = j.pull_in(j.firm_swing(lim.neck.swing.map(|v| v + slack)), r.d);
        let twist = r.twist.clamp(-lim.neck.twist[1] - slack, lim.neck.twist[0] + slack);
        if over == 0.0 && twist == r.twist {
            return head;
        }
        let q = Quat::from_rotation_arc(j.axis, d.normalize()) * Quat::from_axis_angle(j.axis, (twist * j.twist_sign()).to_radians());
        (r.parent_turn * (q * r.q.inverse()) * r.parent_turn.inverse() * head).normalize()
    }

    /// Twist to hold against the limit. The forearm's roll shows partly at the elbow and partly
    /// at the wrist depending on the rig, so the wrist answers for both and the elbow for none.
    /// Past 150 degrees of lean the split between lean and twist stops meaning anything.
    fn twist(&self, ji: usize, reads: &[Reading]) -> Option<f32> {
        let (j, r) = (&self.joints[ji], reads[ji]);
        if j.kind == Kind::Elbow || r.lean > 150.0 {
            return None;
        }
        let forearm = if j.kind == Kind::Wrist { self.mate(ji, Kind::Elbow).map_or(0.0, |e| reads[e].twist) } else { 0.0 };
        Some(r.twist + forearm + j.twist_rest)
    }

    /// `pose` with every joint back inside the ranges that hold on any rig (see [`Kind::firm`]) and
    /// every watched bone at its rest length.
    pub fn fit(&self, skel: &Skeleton, lim: &BodyLimits, pose: &[Transform]) -> Vec<Transform> {
        let mut out = pose.to_vec();
        for &b in &self.bones {
            let (rest, now) = (skel.bones[b].rest_local.translation.length(), out[b].translation.length());
            if rest > 1e-6 && now > 1e-6 && (now / rest - 1.0).abs() > lim.bone_stretch {
                out[b].translation *= rest / now;
            }
        }
        for (ji, j) in self.joints.iter().enumerate() {
            let world = skel.compute_world_matrices(&out);
            let reads: Vec<Reading> = self.joints.iter().map(|k| k.read(&world)).collect();
            let (r, l) = (reads[ji], self.limits(ji, &reads, lim));
            let (over, d) = j.pull_in(j.firm_swing(l.swing), r.d);
            let untwist = self.twist(ji, &reads).filter(|_| j.kind.firm().1).map_or(0.0, |t| t.clamp(-l.twist[1], l.twist[0]) - t);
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
    pub peaks: BTreeMap<String, Peak>,
    /// Largest push off the ground and largest sideways drive of the whole body, in g.
    pub body_push_g: f32,
    pub body_drive_g: f32,
}

/// (kind, joint, what) -> (frame, value, limit) of every frame over a limit.
#[derive(Default)]
struct Hits(BTreeMap<(&'static str, String, String), Vec<(usize, f32, f32)>>);

impl Hits {
    fn add(&mut self, kind: &'static str, joint: &str, what: &str, frame: usize, value: f32, limit: f32) {
        self.0.entry((kind, joint.to_string(), what.to_string())).or_default().push((frame, value, limit));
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
                let &(f, value, limit) = run
                    .iter()
                    .max_by(|a, b| weight(kind, a.1, a.2).total_cmp(&weight(kind, b.1, b.2)))
                    .unwrap_or(&run[0]);
                let (time, from, until) = (times[f], times[run[0].0], times[run[run.len() - 1].0]);
                let message = match kind {
                    "range" => format!("{time:.2}초: {joint} {what} {value:.0}도. 한계는 {limit:.0}도입니다."),
                    "rig" => format!("{time:.2}초: {joint} {what} {value:.0}도(기준 {limit:.0}도). 뼈를 어떻게 굴리느냐에 달린 값이라 실제 사람 동작도 넘습니다. 그 부위 메시가 꼬여 보일 때만 보세요."),
                    "speed" => format!(
                        "{time:.2}초: {joint} {what} 초당 {value:.0}도. 관절 하나로는 초당 {limit:.0}도까지입니다. 이 움직임을 {:.1}배 길게 잡거나 몸통부터 차례로 넘기세요.",
                        value / limit.max(1e-6)
                    ),
                    "strength" => format!("{time:.2}초: {joint}에 {what} 힘 {value:.0}N·m가 걸립니다. 기준은 {limit:.0}N·m입니다. 갑자기 튀는 구간이니 더 천천히 가속하거나 무게를 줄이세요."),
                    "bone" => format!("{time:.2}초: {joint} 뼈 길이가 {value:.0}% 달라집니다. 뼈는 늘지 않습니다."),
                    _ => format!("{time:.2}초: 몸 전체가 {what} {value:.1}g. 한계는 {limit:.1}g입니다."),
                };
                out.push((weight(kind, value, limit), Finding { kind, joint: joint.clone(), what: what.clone(), value, limit, time, from, until, message }));
                i = e + 1;
            }
        }
        // What depends on the rig goes last however far over it is.
        out.sort_by(|a, b| (a.1.kind == "rig").cmp(&(b.1.kind == "rig")).then(b.0.total_cmp(&a.0)));
        out.into_iter().map(|(_, f)| f).collect()
    }
}

/// Holds `poses` (taken at `times`, evenly spaced) against the limits.
pub fn check_body(skel: &Skeleton, times: &[f64], poses: &[Vec<Transform>], lim: &BodyLimits, weapon: Option<Weapon>) -> Result<BodyReport, String> {
    let body = Body::bind(skel, weapon, lim)?;
    let n = poses.len();
    let dt = if n > 1 { ((times[n - 1] - times[0]) / (n - 1) as f64) as f32 } else { 0.0 };
    let mut hits = Hits::default();
    let mut peaks = vec![Peak::default(); body.joints.len()];
    let mut reads: Vec<Vec<Reading>> = Vec::with_capacity(n);
    let mut places: Vec<Vec<Vec3>> = Vec::with_capacity(n);
    let peak = |slot: &mut f32, v: f32| *slot = slot.max(v);

    for (f, pose) in poses.iter().enumerate() {
        let world = skel.compute_world_matrices(pose);
        let r: Vec<Reading> = body.joints.iter().map(|j| j.read(&world)).collect();
        for (ji, j) in body.joints.iter().enumerate() {
            let (l, (_, ways, twists)) = (body.limits(ji, &r, lim), j.kind.words());
            let leans = j.leans(r[ji].d);
            for (slot, v) in peaks[ji].lean.iter_mut().zip(leans) {
                peak(slot, v);
            }
            let (firm, hold, lean) = (j.kind.firm(), j.firm_swing(l.swing), r[ji].lean);
            let (over, _) = j.pull_in(hold, r[ji].d);
            if over > 0.0 {
                // Named after the nearest way that counts. Where every way counts the limit depends on
                // the direction, so it is read back from how far over the limb is.
                let near = |i: usize| (r[ji].toward - 90.0 * i as f32).to_radians().cos();
                let score = |i: usize| if j.kind == Kind::Ankle { leans[i] - hold[i] } else { near(i) };
                let way = (0..4).filter(|&i| firm.0[i]).max_by(|&a, &b| score(a).total_cmp(&score(b))).unwrap_or(0);
                let (value, limit) = if firm.0 == [true; 4] { (lean, lean - over) } else { (if j.hinge() { lean } else { leans[way] }, hold[way]) };
                hits.add("range", &j.name, ways[way], f, value, limit - lim.slack_deg);
            } else if let Some((way, value, limit)) = j.loose_over(l.swing, &r[ji]) {
                hits.add("rig", &j.name, ways[way], f, value, limit - lim.slack_deg);
            }
            if let Some(t) = body.twist(ji, &r) {
                let (side, amount) = if t >= 0.0 { (0, t) } else { (1, -t) };
                peak(&mut peaks[ji].twist[side], amount);
                // The same quarter degree of give as a lean has.
                if amount > l.twist[side] + 0.25 {
                    hits.add(if firm.1 { "range" } else { "rig" }, &j.name, twists[side], f, amount, l.twist[side] - lim.slack_deg);
                }
            }
            if f > 0 && dt > 0.0 {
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
    // are smoothed first (about 6 Hz at 30 fps, as motion-capture studies of strength do).
    let smooth = |f: usize, k: usize| (places[f - 1][k] + places[f][k] * 2.0 + places[f + 1][k]) * 0.25;
    let (mut push_peak, mut drive_peak) = (0.0_f32, 0.0_f32);
    let masses = body.points.len();
    for f in 2..n.saturating_sub(2) {
        // Force each point mass needs: its acceleration, plus holding it up.
        let force: Vec<Vec3> = (0..masses)
            .map(|k| ((smooth(f + 1, k) - smooth(f, k) * 2.0 + smooth(f - 1, k)) / (dt * dt) + Vec3::Y * G) * body.points[k].kg)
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

    let findings = hits.findings(times);
    let mut counts = BTreeMap::new();
    for f in &findings {
        *counts.entry(f.kind).or_insert(0) += 1;
    }
    let round = |v: &mut [f32]| v.iter_mut().for_each(|x| *x = x.round());
    Ok(BodyReport {
        frames: n,
        counts,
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
    let times: Vec<f64> = (0..=steps).map(|i| (t0 + i as f64 / fps).min(t1.max(t0))).collect();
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
    let body = Body::bind(skel, weapon, lim)?;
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
    fn hamstrings_stop_a_straight_leg_sooner_than_a_bent_one() {
        let skel = humanoid_skeleton();
        let lim = BodyLimits::default();
        let straight = check(&skel, &[turned(&skel, &[("thigh_l", Vec3::X, -110.0)])], &lim, None);
        assert!(said(&straight, "왼 고관절", "앞으로 듦"), "{:?}", straight.findings);
        let bent = check(&skel, &[turned(&skel, &[("thigh_l", Vec3::X, -110.0), ("calf_l", Vec3::X, 90.0)])], &lim, None);
        assert!(!said(&bent, "왼 고관절", "앞으로 듦"), "{:?}", bent.findings);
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
        let weapon = Some(Weapon { bone: hand, tip: Vec3::Y, butt: -Vec3::Y, edge: None });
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
    fn a_hinge_bent_out_of_its_plane_is_a_rig_note_that_fit_leaves_alone() {
        let skel = humanoid_skeleton();
        let lim = BodyLimits::default();
        // The left arm lies along +X and its elbow folds forward; about +Z the forearm lifts
        // straight up instead. The left knee folds back and out to the side at once. Whether
        // that is wrong depends on how the bone above is rolled, which rigs do not agree on.
        let pose = turned(&skel, &[("lowerarm_l", Vec3::Z, 70.0), ("calf_l", Vec3::new(1.0, 0.0, 1.0).normalize(), 70.0)]);
        let r = check(&skel, &[pose.clone()], &lim, None);
        for joint in ["왼 팔꿈치", "왼 무릎"] {
            assert!(r.findings.iter().any(|f| f.kind == "rig" && f.joint == joint && f.what == "옆으로 꺾임"), "{:?}", r.findings);
        }
        assert!(!r.counts.contains_key("range"), "{:?}", r.findings);
        assert_eq!(Body::bind(&skel, None, &lim).unwrap().fit(&skel, &lim, &pose), pose);
    }

    #[test]
    fn a_snap_is_too_fast_and_a_heavy_weapon_at_arms_length_too_strong() {
        let skel = humanoid_skeleton();
        let lim = BodyLimits { strength: 1.0, friction: 1.0, ..BodyLimits::default() };
        // The elbow closes 120 degrees in one frame: 3600 degrees a second.
        let snap = check(&skel, &[skel.rest_pose(), turned(&skel, &[("lowerarm_l", Vec3::Y, -100.0)])], &lim, None);
        assert!(said(&snap, "왼 팔꿈치", "꺾는 속도"), "{:?}", snap.findings);

        let hand = skel.find_bone_by_name("hand_r").unwrap();
        let weapon = Some(Weapon { bone: hand, tip: Vec3::Y, butt: -Vec3::Y, edge: None });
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
}
