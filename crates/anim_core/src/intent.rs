//! Reading a motion back in the terms it was meant in: a pose as the numbers a plan is written
//! in, and a clip as the story of an attack (who looks, winds up, strikes and recovers, and
//! when), set against what the attack is for.

use glam::{Mat3, Mat4, Quat, Vec3};
use serde_json::{json, Map, Value};

use crate::anatomy::{metres_per_unit, Body, BodyLimits};
use crate::compose::Weapon;
use crate::motion_ops::bone_for_role;
use crate::overlay::Target;
use crate::pose_tools::character_forward;
use crate::skeleton::{Skeleton, Transform};

fn pos(m: &Mat4) -> Vec3 {
    m.w_axis.truncate()
}

fn rot(m: &Mat4) -> Quat {
    m.to_scale_rotation_translation().1
}

fn flat(v: Vec3) -> Vec3 {
    Vec3::new(v.x, 0.0, v.z)
}

/// Degrees to the right of +Z, the way a plan counts turns.
pub(crate) fn azimuth(v: Vec3) -> f32 {
    (-v.x).atan2(v.z).to_degrees()
}

pub(crate) fn wrap(a: f32) -> f32 {
    (a + 180.0).rem_euclid(360.0) - 180.0
}

/// The `[turn, lean, tilt]` that `compose::body_delta` made `delta` from, for a part that faced `facing0`.
fn turn_lean_tilt(delta: Quat, facing0: f32) -> [f32; 3] {
    let a = facing0.to_radians();
    let ahead = delta * Vec3::new(-a.sin(), 0.0, a.cos());
    let turned = azimuth(ahead).to_radians();
    let left = Vec3::Y.cross(Vec3::new(-turned.sin(), 0.0, turned.cos()));
    let lean = (-ahead.y).clamp(-1.0, 1.0).asin();
    let tilt = (-(delta * Vec3::Y).dot(left)).clamp(-1.0, 1.0).asin();
    [wrap(turned.to_degrees() - facing0), lean.to_degrees(), tilt.to_degrees()]
}

/// A pose in the numbers of a plan's keys.
#[derive(Debug, Clone, Default)]
pub struct Reading {
    pub pelvis: [f32; 3],
    pub weight: f32,
    pub hips: [f32; 3],
    pub chest: [f32; 3],
    pub look: [f32; 2],
    pub hand: [f32; 3],
    pub offhand: [f32; 3],
    pub weapon: [f32; 2],
    /// Hand and weapon as a plan with `aim: "front"` counts them.
    pub hand_from_front: [f32; 3],
    pub weapon_from_front: [f32; 2],
    /// `[right, forward]` from where each foot started, its turn, and how far it is off the floor.
    pub foot_to: [[f32; 2]; 2],
    pub foot_turn: [f32; 2],
    pub foot_height: [f32; 2],
}

impl Reading {
    /// Name, whether it is in degrees, values.
    fn fields(&self) -> Vec<(&'static str, bool, Vec<f32>)> {
        vec![
            ("pelvis", false, self.pelvis.to_vec()),
            ("weight", false, vec![self.weight]),
            ("hips", true, self.hips.to_vec()),
            ("chest", true, self.chest.to_vec()),
            ("look", true, self.look.to_vec()),
            ("hand", false, self.hand.to_vec()),
            ("offhand", false, self.offhand.to_vec()),
            ("weapon", true, self.weapon.to_vec()),
            ("hand_from_front", false, self.hand_from_front.to_vec()),
            ("weapon_from_front", true, self.weapon_from_front.to_vec()),
            ("left_foot_to", false, self.foot_to[0].to_vec()),
            ("left_foot_turn", true, vec![self.foot_turn[0]]),
            ("left_foot_height", false, vec![self.foot_height[0]]),
            ("right_foot_to", false, self.foot_to[1].to_vec()),
            ("right_foot_turn", true, vec![self.foot_turn[1]]),
            ("right_foot_height", false, vec![self.foot_height[1]]),
        ]
    }

    /// Counts every turn on from `before`, so that a chest that went round to 190 does not read -170.
    pub fn follow(&mut self, before: &Reading) {
        let on = |now: &mut f32, was: f32| *now += 360.0 * ((was - *now) / 360.0).round();
        on(&mut self.hips[0], before.hips[0]);
        on(&mut self.chest[0], before.chest[0]);
        on(&mut self.look[0], before.look[0]);
        on(&mut self.weapon[0], before.weapon[0]);
        on(&mut self.weapon_from_front[0], before.weapon_from_front[0]);
        for s in 0..2 {
            on(&mut self.foot_turn[s], before.foot_turn[s]);
        }
    }

    fn values(&self, minus: Option<&Reading>) -> Value {
        let other = minus.map(Reading::fields);
        let mut out = Map::new();
        for (i, (name, degrees, v)) in self.fields().into_iter().enumerate() {
            let unit = if degrees { 10.0 } else { 100.0 };
            let v: Vec<f64> = v
                .iter()
                .enumerate()
                .map(|(c, x)| ((x - other.as_ref().map_or(0.0, |o| o[i].2[c])) as f64 * unit).round() / unit)
                .collect();
            out.insert(name.to_string(), if v.len() == 1 { json!(v[0]) } else { json!(v) });
        }
        Value::Object(out)
    }

    pub fn to_json(&self) -> Value {
        self.values(None)
    }

    /// This reading less `other`, value by value: what to add to the plan's keys to get from one to the other.
    pub fn less(&self, other: &Reading) -> Value {
        self.values(Some(other))
    }
}

/// Reads poses in a plan's numbers, against the pose the motion starts from.
pub struct PoseReader<'a> {
    skel: &'a Skeleton,
    w0: Vec<Mat4>,
    pelvis: usize,
    chest: usize,
    head: usize,
    uppers: [usize; 2],
    hands: [usize; 2],
    feet: [usize; 2],
    balls: [usize; 2],
    right: Vec3,
    forward: Vec3,
    front: f32,
    hips0: f32,
    chest0: f32,
    axes0: Mat3,
    front_axes: Mat3,
    shift0: Vec3,
    floor0: f32,
    blade: Option<(usize, Vec3)>,
}

impl<'a> PoseReader<'a> {
    /// `use_butt` as the plan's `weapon_end: "butt"`.
    pub fn bind(skel: &'a Skeleton, start: &[Transform], weapon: Option<Weapon>, use_butt: bool) -> Result<Self, String> {
        let need = |role: &str| bone_for_role(skel, role).ok_or_else(|| format!("사람형 본을 찾을 수 없습니다: {role}"));
        let (pelvis, neck, head) = (need("Hips")?, need("Neck")?, need("Head")?);
        let chest = skel.bones[neck].parent.ok_or("목에 부모 본이 없습니다.")?;
        let side = |s: &str| -> Result<[usize; 5], String> {
            let foot = need(&format!("Foot_{s}"))?;
            Ok([need(&format!("UpperLeg_{s}"))?, need(&format!("UpperArm_{s}"))?, need(&format!("Hand_{s}"))?, foot, bone_for_role(skel, &format!("Toe_{s}")).unwrap_or(foot)])
        };
        let (l, r) = (side("L")?, side("R")?);
        let w0 = skel.compute_world_matrices(start);
        let p0 = |b: usize| pos(&w0[b]);
        let forward = character_forward(skel, &skel.rest_pose());
        let facing_of = |right_side: Vec3| azimuth(Vec3::Y.cross(right_side));
        let axes = |yaw: f32| {
            let a = yaw.to_radians();
            let f = Vec3::new(-a.sin(), 0.0, a.cos());
            Mat3::from_cols(f.cross(Vec3::Y), Vec3::Y, f)
        };
        let (front, chest0) = (azimuth(forward), facing_of(p0(r[1]) - p0(l[1])));
        let (fl, fr) = (flat(p0(l[3])), flat(p0(r[3])));
        let d = fr - fl;
        let w_start = ((flat(p0(pelvis)) - fl).dot(d) / d.length_squared().max(1e-6)).clamp(0.0, 1.0);
        Ok(Self {
            skel,
            pelvis,
            chest,
            head,
            uppers: [l[1], r[1]],
            hands: [l[2], r[2]],
            feet: [l[3], r[3]],
            balls: [l[4], r[4]],
            right: forward.cross(Vec3::Y),
            forward,
            front,
            hips0: facing_of(p0(r[0]) - p0(l[0])),
            chest0,
            axes0: axes(chest0),
            front_axes: axes(front),
            shift0: flat(p0(pelvis)) - fl.lerp(fr, w_start),
            floor0: p0(l[4]).y.min(p0(r[4]).y),
            blade: weapon.map(|w| (w.bone, if use_butt { w.butt - w.tip } else { w.tip - w.butt }.normalize_or(Vec3::Y))),
            w0,
        })
    }

    pub fn read(&self, pose: &[Transform]) -> Reading {
        let w = self.skel.compute_world_matrices(pose);
        let (p, p0) = (|b: usize| pos(&w[b]), |b: usize| pos(&self.w0[b]));
        let delta = |b: usize| rot(&w[b]) * rot(&self.w0[b]).inverse();
        let ground = |v: Vec3| [v.dot(self.right), v.dot(self.forward)];
        let hips = turn_lean_tilt(delta(self.pelvis), self.hips0);
        let body = delta(self.chest);
        let chest = turn_lean_tilt(body, self.chest0);
        let head = turn_lean_tilt(delta(self.head), self.chest0);

        // The pelvis stands over the feet as the weight says; what is left over is the plan's offset.
        let (g0, g1) = (flat(p(self.feet[0])), flat(p(self.feet[1])));
        let over = flat(p(self.pelvis)) - Quat::from_rotation_y(-hips[0].to_radians()) * self.shift0;
        let d = g1 - g0;
        let weight = ((over - g0).dot(d) / d.length_squared().max(1e-6)).clamp(-0.2, 1.2);
        let off = ground(over - g0.lerp(g1, weight));

        let reach = |s: usize| (self.axes0.transpose() * (body.inverse() * (p(self.hands[s]) - p(self.uppers[s])))).to_array();
        let between0 = (p0(self.uppers[0]) + p0(self.uppers[1])) * 0.5;
        let hand_from_front = self.front_axes.transpose() * (p(self.hands[1]) - p(self.uppers[1]) + body * (p0(self.uppers[1]) - between0));
        let (weapon, weapon_from_front) = self.blade.map_or(([0.0; 2], [0.0; 2]), |(bone, along)| {
            let d = rot(&w[bone]) * along;
            let (az, el) = (azimuth(d), d.y.clamp(-1.0, 1.0).asin().to_degrees());
            ([wrap(az - self.chest0 - chest[0]), el], [wrap(az - self.front), el])
        });
        let foot = |s: usize| -> ([f32; 2], f32, f32) {
            let moved = p(self.balls[s]) - p0(self.balls[s]);
            let faces = flat(delta(self.feet[s]) * self.forward).normalize_or(self.forward);
            (ground(moved), wrap(azimuth(faces) - self.front), p(self.balls[s]).y - self.floor0)
        };
        let (left, right) = (foot(0), foot(1));
        Reading {
            pelvis: [off[0], p(self.pelvis).y - p0(self.pelvis).y, off[1]],
            weight,
            hips,
            chest,
            // The head carries a quarter of the chest's lean before it nods itself.
            look: [head[0], 0.25 * chest[1] - head[1]],
            hand: reach(1),
            offhand: reach(0),
            weapon,
            hand_from_front: hand_from_front.to_array(),
            weapon_from_front,
            foot_to: [left.0, right.0],
            foot_turn: [left.1, right.1],
            foot_height: [left.2, right.2],
        }
    }
}

// ---- the story of an attack ----------------------------------------------------------------

fn smooth(x: &[f32]) -> Vec<f32> {
    let at = |i: isize| x[i.clamp(0, x.len() as isize - 1) as usize];
    (0..x.len() as isize).map(|i| (at(i - 1) + 2.0 * at(i) + at(i + 1)) * 0.25).collect()
}

/// Speed along a path, per second.
pub(crate) fn speed(p: &[Vec3], dt: f32) -> Vec<f32> {
    let n = p.len();
    smooth(&(0..n).map(|i| p[(i + 1).min(n - 1)].distance(p[i.saturating_sub(1)]) / (dt * ((i + 1).min(n - 1) - i.saturating_sub(1)) as f32)).collect::<Vec<_>>())
}

/// Turning speed of a direction, degrees per second.
fn turning(d: &[Vec3], dt: f32) -> Vec<f32> {
    let n = d.len();
    smooth(&(0..n).map(|i| d[(i + 1).min(n - 1)].angle_between(d[i.saturating_sub(1)]).to_degrees() / (dt * ((i + 1).min(n - 1) - i.saturating_sub(1)) as f32)).collect::<Vec<_>>())
}

/// Longest unbroken stretch of frames in `from..=until` where `on` holds: its first frame and length.
fn longest_run(from: usize, until: usize, on: impl Fn(usize) -> bool) -> (usize, usize) {
    let (mut best, mut start) = ((from, 0), None);
    for i in from..=until + 1 {
        match (i <= until && on(i), start) {
            (true, None) => start = Some(i),
            (false, Some(s)) => {
                if i - s > best.1 {
                    best = (s, i - s);
                }
                start = None;
            }
            _ => {}
        }
    }
    best
}

fn argmax(x: &[f32], from: usize, until: usize) -> usize {
    (from..=until.min(x.len() - 1)).max_by(|&a, &b| x[a].total_cmp(&x[b])).unwrap_or(from)
}

pub(crate) struct Impact {
    peak_at: usize,
    nearest: usize,
    pub hit: usize,
    miss: f32,
}

/// Use the same smoothed tip speeds and contact rule for composing and reading back a clip.
pub(crate) fn impact_frames(speeds: &[f32], target: Option<(Target, Vec3)>, ends: impl Fn(usize) -> (Vec3, Vec3)) -> Impact {
    let peak = argmax(speeds, 0, speeds.len() - 1);
    let Some((target, foot)) = target else {
        return Impact { peak_at: peak, nearest: peak, hit: peak, miss: 0.0 };
    };
    let (nearest, miss) = (0..speeds.len())
        .filter(|&i| speeds[i] >= 0.5 * speeds[peak])
        .map(|i| {
            let (e, o) = ends(i);
            (i, target.gap(foot, e, o, 0.35))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .unwrap_or((peak, f32::INFINITY));
    Impact { peak_at: peak, nearest, hit: if miss <= 0.3 { nearest } else { peak }, miss }
}

fn moving_peak(values: &[f32], from: usize, until: usize, minimum: f32) -> Option<usize> {
    let i = argmax(values, from, until);
    (values[i] >= minimum).then_some(i)
}

fn millis_precision(s: f64) -> f64 {
    (s * 1000.0).round() / 1000.0
}

#[derive(Clone, Copy)]
struct FootStep {
    foot: &'static str,
    lift: f64,
    plant: f64,
    dist: f32,
}

// Use the ball when available so a heel pivot alone does not count as a step.
// Speeds are interval measurements: the first moving interval starts at lift.
fn foot_steps(times: &[f64], feet: &[Vec<Vec3>; 2], leg: f32) -> Vec<FootStep> {
    let mut steps = Vec::new();
    for (foot, path) in ["left", "right"].into_iter().zip(feet) {
        let mut start = None;
        let floor = path.iter().map(|p| p.y).fold(f32::INFINITY, f32::min);
        for i in 1..times.len() {
            let moving = flat(path[i] - path[i - 1]).length() > 0.12 * (times[i] - times[i - 1]) as f32;
            if moving {
                start.get_or_insert(i - 1);
                // There is no following still interval to confirm a last-frame contact.
                if i + 1 < times.len() || path[i].y > floor + 0.02 * leg {
                    continue;
                }
            }
            if let Some(first) = start.take() {
                let last = if moving { i } else { i - 1 };
                let dist = flat(path[last] - path[first]).length();
                if dist >= (0.05 * leg).max(0.025) {
                    steps.push(FootStep { foot, lift: times[first], plant: times[last], dist });
                }
            }
        }
    }
    steps.sort_by(|a, b| a.lift.total_cmp(&b.lift));
    steps
}

// The last step launched before impact, excluding a preparation that ended at the wind-up.
pub(crate) fn is_attack_step(lift: f64, plant: f64, apex: f64, hit: f64) -> bool {
    lift < hit && (plant > apex + 0.05 || lift >= apex - 0.05 || plant >= hit - 0.05)
}

fn hand_launch(times: &[f64], speed: &[f32], deepest: usize, hit: usize) -> f64 {
    let threshold = speed[argmax(speed, deepest, hit)] * 0.25;
    let i = (deepest..=hit).find(|&i| speed[i] >= threshold).unwrap_or(hit);
    if i == deepest {
        return times[i];
    }
    let fraction = (threshold - speed[i - 1]) / (speed[i] - speed[i - 1]);
    times[i - 1] + (times[i] - times[i - 1]) * f64::from(fraction)
}

fn sync(step: Option<FootStep>, launch: bool, events: &[(&str, f64)], falling_forward: bool) -> Value {
    let foot_time = step.map(|s| if launch { s.lift } else { s.plant });
    let closest = foot_time.and_then(|at| events.iter().min_by(|a, b| (a.1 - at).abs().total_cmp(&(b.1 - at).abs())));
    let ms = foot_time.zip(closest).map(|(at, event)| millis_precision((at - event.1) * 1000.0));
    let (kind, key) = if launch { ("이륙이", "lift") } else { ("착지가", "plant") };
    let (verdict, fix) = match ms {
        None => ("참고", "해당 구간에 관측된 걸음이 없습니다.".to_string()),
        Some(d) if d.abs() <= 50.0 => ("좋음", String::new()),
        Some(d) if falling_forward && !launch && (50.0..=100.0).contains(&d) => (
            "참고",
            "전진 낙하 관성 공격에서만 30fps 기준 3프레임까지 늦어도 됩니다. 기본은 타격·최대 뻗기와 동시 착지입니다.".to_string(),
        ),
        Some(d) => {
            let (when, adjust) = if d < 0.0 { ("이릅니다", "늦추세요") } else { ("늦습니다", "앞당기세요") };
            let event = closest.unwrap();
            let label = match event.0 {
                "hand_launch" => "손 출발",
                "windup_apex" => "감기 끝",
                "follow_stop" => "여운 정지",
                "peak_force" => "무기 끝 최고 속도",
                "max_reach" => "최대 뻗기",
                _ => "타격",
            };
            let fix = format!("발 {kind} {label}보다 {:.1}ms({:.1}f@30fps) {when}. steps[].{key}를 {:.3}초 근처로 {adjust}.", d.abs(), d.abs() * 0.03, event.1);
            (if d.abs() <= 120.0 { "약함" } else { "없음" }, fix)
        }
    };
    let mut out = json!({
        "foot": step.map(|s| s.foot), "dist_m": step.map(|s| millis_precision(s.dist.into())),
        "matched_event": closest.map(|e| e.0), "event_s": closest.map(|e| millis_precision(e.1)),
        "signed_ms": ms, "delta_frames_30fps": ms.map(|v| millis_precision(v * 0.03)),
        "verdict": verdict, "fix": fix,
    });
    if step.is_none() {
        out["reason"] = json!("no_step");
    }
    out[if launch { "foot_lift_s" } else { "foot_plant_s" }] = json!(foot_time.map(millis_precision));
    for &(name, time) in events {
        out[format!("{name}_s")] = json!(millis_precision(time));
    }
    out
}

struct TimingEvents {
    apex: f64,
    launch: f64,
    hit: f64,
    force: f64,
    reach: f64,
    stop: f64,
}

impl TimingEvents {
    fn step_sync(&self, steps: &[FootStep], falling_forward: bool) -> (Value, Value) {
        let attack = steps.iter().rposition(|s| is_attack_step(s.lift, s.plant, self.apex, self.hit));
        let strike = attack.map(|i| steps[i]);
        let nearest = |at: f64, before: bool| {
            steps.iter().enumerate()
                .filter(|(i, s)| Some(*i) != attack && (s.plant <= self.hit) == before)
                .map(|(_, s)| *s)
                .min_by(|a, b| (a.plant - at).abs().total_cmp(&(b.plant - at).abs()))
        };
        let launch = sync(strike, true, &[("hand_launch", self.launch)], false);
        let events = [("hit", self.hit), ("peak_force", self.force), ("max_reach", self.reach)];
        let plant = json!({
            "strike_plant": sync(strike, false, &events, falling_forward),
            "windup_stop_plant": sync(nearest(self.apex, true), false, &[("windup_apex", self.apex)], false),
            "follow_stop_plant": sync(nearest(self.stop, false), false, &[("follow_stop", self.stop)], false),
        });
        (launch, plant)
    }
}

fn kinetic_chain(times: [Option<f64>; 4]) -> Value {
    let parts = [("골반", "hips·pelvis"), ("가슴", "chest"), ("손", "hand"), ("무기 끝", "weapon")];
    let mut inversions = Vec::new();
    let mut fixes = Vec::new();
    for i in 1..4 {
        let (Some(previous), Some(current)) = (times[i - 1], times[i]) else { continue };
        let lead = previous - current;
        if lead > 0.017 + 1e-9 {
            let ((before, a), (after, b)) = (parts[i - 1], parts[i]);
            inversions.push(format!("{after}({current:.3}s)이 {before}({previous:.3}s)보다 {lead:.3}s 빠름"));
            fixes.push(format!("{a} 가속 키를 앞당기거나 {b} 키를 {lead:.3}초 늦추세요."));
        }
    }
    let [pelvis, chest, hand, weapon] = times.map(|time| time.map(millis_precision));
    json!({
        "pelvis_peak_s": pelvis, "chest_peak_s": chest, "hand_peak_s": hand, "weapon_peak_s": weapon,
        "ordered": inversions.is_empty(), "inversions": inversions, "fix": fixes.join(" "),
    })
}

/// Reads sampled poses as an attack and holds it against what it is for. `target` is where the
/// enemy stands; without one the place the weapon is fastest stands in for it.
#[allow(clippy::too_many_lines)]
pub fn review(skel: &Skeleton, times: &[f64], poses: &[Vec<Transform>], weapon: Option<Weapon>, use_butt: bool, target: Option<Target>) -> Result<Value, String> {
    review_with_edge(skel, times, poses, weapon, use_butt, target, "auto")
}

pub(crate) fn review_with_edge(skel: &Skeleton, times: &[f64], poses: &[Vec<Transform>], weapon: Option<Weapon>, use_butt: bool, target: Option<Target>, cut_edge: &str) -> Result<Value, String> {
    let n = poses.len();
    if n < 12 {
        return Err("의도를 읽기에는 동작이 너무 짧습니다(12프레임 이상 필요).".to_string());
    }
    if times.len() != n || times.iter().any(|t| !t.is_finite()) || times.windows(2).any(|w| w[1] <= w[0]) {
        return Err("자세마다 증가하는 시각이 하나씩 필요합니다.".to_string());
    }
    let dt = ((times[n - 1] - times[0]) / (n - 1) as f64) as f32;
    let t = |i: usize| times[i.min(n - 1)];
    let need = |role: &str| bone_for_role(skel, role).ok_or_else(|| format!("사람형 본을 찾을 수 없습니다: {role}"));
    let (pelvis, neck, head) = (need("Hips")?, need("Neck")?, need("Head")?);
    let chest = skel.bones[neck].parent.ok_or("목에 부모 본이 없습니다.")?;
    let ball = |s: &str| Ok::<_, String>(bone_for_role(skel, &format!("Toe_{s}")).unwrap_or(need(&format!("Foot_{s}"))?));
    let balls = [ball("L")?, ball("R")?];
    let hand_r = need("Hand_R")?;
    // The arm that strikes: the one the weapon is in, else the right.
    let side = match weapon {
        Some(w) if w.bone == need("Hand_L")? => "L",
        _ => "R",
    };
    let (upper, lower, hand) = (need(&format!("UpperArm_{side}"))?, need(&format!("LowerArm_{side}"))?, need(&format!("Hand_{side}"))?);
    let unit = metres_per_unit(skel);
    let worlds: Vec<Vec<Mat4>> = poses.iter().map(|p| skel.compute_world_matrices(p)).collect();
    let rest = skel.compute_world_matrices(&skel.rest_pose());
    let forward = character_forward(skel, &skel.rest_pose());
    let facing = |b: usize| -> Vec<Vec3> { worlds.iter().map(|w| flat(rot(&w[b]) * rot(&rest[b]).inverse() * forward).normalize_or(forward)).collect() };
    let path = |b: usize| -> Vec<Vec3> { worlds.iter().map(|w| pos(&w[b]) * unit).collect() };
    let (head_f, chest_f, hips_f) = (facing(head), facing(chest), facing(pelvis));
    let (head_p, pelvis_p, hand_p, foot_p) = (path(head), path(pelvis), path(hand), balls.map(path));
    let ends = |w: &[Mat4]| match weapon {
        Some(p) => {
            let (e, o) = if use_butt { (p.butt, p.tip) } else { (p.tip, p.butt) };
            (w[p.bone].transform_point3(e) * unit, w[p.bone].transform_point3(o) * unit)
        }
        None => (pos(&w[hand_r]) * unit, pos(&w[hand_r]) * unit),
    };
    let end_p: Vec<Vec3> = worlds.iter().map(|w| ends(w).0).collect();
    let body = Body::bind(skel, weapon, &BodyLimits::default())?;
    let com: Vec<Vec3> = worlds.iter().map(|w| body.centre_of_mass(w)).collect();
    let leg = (pos(&rest[need("UpperLeg_L")?]).y - pos(&rest[balls[0]]).y).abs() * unit;
    let arm = (pos(&rest[upper]).distance(pos(&rest[lower])) + pos(&rest[lower]).distance(pos(&rest[hand]))) * unit;

    let (v_end, v_hand, v_pelvis, v_com) = (speed(&end_p, dt), speed(&hand_p, dt), speed(&pelvis_p, dt), speed(&com, dt));
    let v_foot = [speed(&foot_p[0], dt), speed(&foot_p[1], dt)];
    let (r_head, r_chest, r_hips) = (turning(&head_f, dt), turning(&chest_f, dt), turning(&hips_f, dt));
    let foot = target.map(|tg| tg.foot(skel, pos(&worlds[0][pelvis]) * unit));
    let Impact { peak_at, nearest, hit, miss } = impact_frames(&v_end, target.zip(foot), |i| ends(&worlds[i]));
    let peak = v_end[peak_at];
    if peak < 1.5 {
        return Err(format!("타격으로 읽을 만큼 빠른 움직임이 없습니다(무기 끝 최고 {peak:.1}m/s)."));
    }

    let aim_at = match (target, foot) {
        (Some(tg), Some(f)) => f + Vec3::Y * (0.5 * (tg.height[0] + tg.height[1])),
        // No enemy given: one is taken to stand where the weapon lands, and no nearer than a
        // step and a half, so that a bare hand close to the body still gives a direction.
        _ => {
            let out = flat(end_p[hit] - pelvis_p[hit]);
            Vec3::new(pelvis_p[hit].x, end_p[hit].y, pelvis_p[hit].z) + out.normalize_or(forward) * out.length().max(1.5 * leg)
        }
    };
    // The strike runs from the last dip in the weapon's speed before the hit to the first after it.
    let dip = |at: usize, next: usize| v_end[next] > v_end[at] && v_end[at] < 0.6 * peak;
    let (mut s0, mut s1) = (hit.min(peak_at), hit.max(peak_at));
    while s0 > 0 && v_end[s0 - 1] > 0.25 * peak && !dip(s0, s0 - 1) {
        s0 -= 1;
    }
    while s1 + 1 < n && v_end[s1 + 1] > 0.25 * peak && !dip(s1, s1 + 1) {
        s1 += 1;
    }

    // ---- who moves when
    let moving = |i: usize| -> [bool; 4] {
        [
            r_head[i] > 20.0,
            v_hand[i] > 0.35,
            r_chest[i] > 15.0,
            v_pelvis[i] > 0.12 || r_hips[i] > 15.0 || v_foot[0][i] > 0.4 || v_foot[1][i] > 0.4,
        ]
    };
    let begins = (0..s0).find(|&i| (i..(i + 3).min(n)).all(|j| moving(j).iter().any(|m| *m))).unwrap_or(0);
    // Deepest in the wind-up: the weapon as far as it gets from where it will land.
    let deepest = (begins..=s0).max_by(|&a, &b| end_p[a].distance(end_p[hit]).total_cmp(&end_p[b].distance(end_p[hit]))).unwrap_or(s0);
    let quiet = |i: usize| v_end[i] < 0.08 * peak && v_pelvis[i] < 0.15 && r_chest[i] < 20.0;
    let settled = (s1..n).find(|&i| (i..n).all(quiet)).unwrap_or(n - 1);

    let mut checks: Vec<Value> = Vec::new();
    let mut add = |about: &str, verdict: &str, found: String, fix: &str| {
        checks.push(json!({ "about": about, "verdict": verdict, "found": found, "fix": if verdict == "좋음" { "" } else { fix } }));
    };
    let r2 = |x: f32| (x as f64 * 100.0).round() / 100.0;

    // ---- eyes: the head finds the enemy before the weapon goes
    let off_target: Vec<f32> = (0..n).map(|i| head_f[i].angle_between(flat(aim_at - head_p[i]).normalize_or(head_f[i])).to_degrees()).collect();
    const SEEN: f32 = 40.0;
    let head_turns = (0..n).find(|&i| off_target[i] < off_target[0] - 8.0);
    let sees = (0..n).find(|&i| off_target[i] <= SEEN);
    // Two things make an attack read as aimed: the head goes to the enemy before the weapon
    // does, and it is there when the weapon lands. It is the look of it that counts, so a head
    // well on its way when the swing starts is enough for the first.
    let glance = (0..=s0).min_by(|&a, &b| off_target[a].total_cmp(&off_target[b])).unwrap_or(0);
    let turned = off_target[0] - off_target[glance];
    // A head that keeps turning is nearest the enemy at the very end, so what counts is how far
    // it had come a tenth of a second before the swing.
    let early = (0..=s0).filter(|&i| t(i) <= t(s0) - 0.1).map(|i| off_target[0] - off_target[i]).fold(0.0, f32::max);
    let looks_first = off_target[0] <= SEEN || sees.is_some_and(|i| i <= s0) || early >= 20.0;
    let on_at_hit = off_target[hit] <= 50.0;
    let mut found = if off_target[0] <= SEEN {
        "처음부터 적을 보고 있습니다.".to_string()
    } else if turned >= 8.0 {
        format!("휘두르기 시작({:.2}초) 전에 고개가 적 쪽으로 {turned:.0}도 돌아갑니다({:.2}초에 가장 많이, 적에게서 {:.0}도).", t(s0), t(glance), off_target[glance])
    } else {
        format!("휘두르기 시작할 때({:.2}초)까지 고개가 적 쪽으로 돌지 않습니다.", t(s0))
    };
    found += &format!(" 맞는 순간({:.2}초) 고개는 적에게서 {:.0}도입니다.", t(hit), off_target[hit]);
    match sees {
        Some(i) if i > hit => found += &format!(" 적은 맞힌 뒤인 {:.2}초에야 시야에 들어옵니다.", t(i)),
        None => found += " 끝까지 적을 보지 않습니다.",
        _ => {}
    }
    match (looks_first, on_at_hit) {
        // Where the weapon is fastest is only a guess at where the enemy stands.
        _ if target.is_none() => add("시선", "참고", found, "적의 자리를 모르면 시선은 판정할 수 없습니다. target을 주고 다시 부르세요."),
        (true, true) => add("시선", "좋음", found, ""),
        (true, false) => add(
            "시선",
            "약함",
            found,
            "무기가 고개보다 먼저 도착합니다. 보고 맞혀야 하니 look에 [타격 0.1초 전, \"target\"] 키를 넣어 고개를 무기보다 먼저 보내세요. 목은 가슴에서 75도쯤까지만 도니, 그 시각에 chest가 적 방향에서 75도 안쪽까지 와 있어야 합니다.",
        ),
        (false, true) => add(
            "시선",
            "약함",
            found,
            "치기 전에 고개가 먼저 적 쪽으로 가야 왜 치는지 보입니다. look에 [준비 초반 시각, \"target\"] 키를 넣으세요. 다 돌아볼 필요는 없고, 그쪽을 알아챈 느낌이면 됩니다.",
        ),
        (false, false) => add(
            "시선",
            "없음",
            found,
            "왜 치는지가 안 보입니다. look에 [준비 초반 시각, \"target\"]과 [타격 0.1초 전, \"target\"] 키를 넣으세요. 목은 가슴에서 75도쯤까지만 도니, 뒤쪽 적이면 chest와 hips도 그쪽으로 돌아야 보입니다.",
        ),
    }

    // ---- together: the look, the wind-up and the body overlap; no part acts alone
    let still_but_head = |i: usize| {
        let m = moving(i);
        r_head[i] > 30.0 && !m[1] && !m[2] && !m[3]
    };
    let alone = longest_run(0, s0, still_but_head);
    let prep = begins..=s0;
    let together = prep.clone().filter(|&i| moving(i).iter().filter(|m| **m).count() >= 3).count() as f32 / prep.clone().count().max(1) as f32;
    let first = |k: usize| (0..=s0).find(|&i| (i..(i + 3).min(n)).all(|j| moving(j)[k])).map(t);
    let order = [("고개", first(0)), ("무기 팔", first(1)), ("가슴", first(2)), ("골반·다리", first(3))];
    let said: Vec<String> = order.iter().map(|(name, at)| at.map_or(format!("{name} 안 움직임"), |at| format!("{name} {at:.2}초"))).collect();
    let never: Vec<&str> = order.iter().filter(|(_, at)| at.is_none()).map(|(name, _)| *name).collect();
    let found = format!("준비 동안 움직이기 시작하는 때: {}. 그 구간의 {:.0}%에서 세 부위 이상이 함께 움직입니다.", said.join(", "), 100.0 * together);
    if alone.1 as f32 * dt > 0.17 {
        add(
            "함께 움직임",
            "약함",
            format!("{:.2}초부터 {:.2}초 동안 고개만 돌고 몸은 멈춰 있습니다. {found}", t(alone.0), alone.1 as f32 * dt),
            "목만 돌려 보고 나서 몸이 따로 움직이면 인형 같습니다. 고개가 돌기 시작하고 2~4프레임 안에 hand(준비 자세)와 chest·hips·weight 키도 움직이기 시작하게 겹치세요.",
        );
    } else if !never.is_empty() || together < 0.35 {
        add(
            "함께 움직임",
            "약함",
            found,
            "준비 동안 몸의 일부만 움직입니다. 팔이 뒤로 가면 가슴이 같이 돌고, 가슴이 돌면 골반과 무게(weight)도 따라가야 합니다. 빠진 부위에 준비 구간 키를 넣으세요.",
        );
    } else {
        add("함께 움직임", "좋음", found, "");
    }

    // ---- tempo: a slow wind-up, a fast strike
    let (wind, swing) = ((t(s0) - t(begins)) as f32, (t(hit) - t(s0)).max(f64::from(dt)) as f32);
    let wind_peak = v_end[begins..=s0.max(begins)].iter().copied().fold(0.0, f32::max).min(peak);
    let away = end_p[deepest].distance(end_p[hit]) - end_p[0].distance(end_p[hit]);
    let stretch = |i: usize| hand_p[i].distance(pos(&worlds[i][upper]) * unit) / arm.max(1e-3);
    // The hand against the body: a thrust winds up by leaving the hand behind while the body goes on.
    let chest_p = path(chest);
    let held = |i: usize| hand_p[i] - chest_p[i];
    let along = (held(hit) - held(s0)).normalize_or(forward);
    let back = (begins..=s0).map(|i| (held(begins) - held(i)).dot(along)).fold(0.0, f32::max);
    // A stance that already holds the weapon back is its own wind-up.
    let cocked = held(hit).distance(held(s0));
    let found = format!(
        "준비 {wind:.2}초(무기 끝 최고 {wind_peak:.1}m/s) 뒤 타격 {swing:.2}초(최고 {peak:.1}m/s). 준비 때 무기 끝은 맞힐 곳에서 {away:.2}m 더 멀어지고, 손은 몸에 대해 칠 방향의 반대로 {back:.2}m 물러났다가 {cocked:.2}m를 나갑니다."
    );
    if wind < 0.2 || wind < 1.5 * swing {
        add("준비와 타격의 박자", "약함", found, "준비가 짧아 갑자기 칩니다. 준비 구간을 타격의 2~4배 길이로 늘리세요(키 시간을 앞으로 당기거나 duration을 늘림).");
    } else if peak < 2.0 * wind_peak {
        add("준비와 타격의 박자", "약함", found, "준비와 타격의 빠르기가 비슷해 밋밋합니다. 준비는 천천히 감고(키 간격을 넓게), 타격은 chest·hand·weapon 키를 0.1~0.2초 안에 몰아 빠르게 하세요.");
    } else if away < 0.15 * arm && back < 0.12 * arm && cocked < 0.6 * arm {
        add("준비와 타격의 박자", "약함", found, "감는 준비가 거의 없습니다. 휘두르기는 칠 방향의 반대로 hand와 chest를 먼저 보냈다가 치고, 찌르기는 몸이 나아가는 동안 hand를 어깨 쪽으로 접어 두었다가 내미세요.");
    } else {
        add("준비와 타격의 박자", "좋음", found, "");
    }

    // ---- weight: the body goes into the hit
    let toward = flat(aim_at - com[s0]).normalize_or(forward);
    let (loaded, carried) = ((com[s0] - com[begins]).dot(toward), (com[hit] - com[s0]).dot(toward));
    let com_speed = (com[(hit + 1).min(n - 1)] - com[hit.saturating_sub(1)]).dot(toward) / (2.0 * dt);
    let near = usize::from(flat(foot_p[1][hit] - aim_at).length() < flat(foot_p[0][hit] - aim_at).length());
    let (a, b) = (flat(foot_p[1 - near][hit]), flat(foot_p[near][hit]));
    let on_near = ((flat(com[hit]) - a).dot(b - a) / (b - a).length_squared().max(1e-6)).clamp(0.0, 1.0);
    let drop = pelvis_p[0].y - pelvis_p[s0..=hit].iter().map(|p| p.y).fold(f32::MAX, f32::min);
    let found = format!(
        "준비 동안 무게중심이 적 쪽으로 {loaded:+.2}m, 타격 동안 {carried:+.2}m 갑니다(맞는 순간 {com_speed:+.1}m/s). 맞는 순간 무게의 {:.0}%가 적 쪽 발에 있고 골반은 {:.0}cm 낮습니다.",
        100.0 * on_near,
        100.0 * drop
    );
    let step = 0.08 * leg;
    if carried >= step || (on_near >= 0.6 && carried >= 0.4 * step) {
        add("무게 싣기", "좋음", found, "");
    } else if carried <= -0.4 * step {
        add("무게 싣기", "없음", found, "치면서 몸이 적에게서 물러납니다. 타격 시각에 weight를 적 쪽 발로 옮기고 pelvis를 적 쪽으로 보내세요. 준비 때는 반대쪽 발에 실어 두면 넘어가는 폭이 커집니다.");
    } else {
        add("무게 싣기", "약함", found, "팔과 상체로만 칩니다. 준비 때 weight를 적 반대쪽 발에 두었다가 타격 직전에 적 쪽 발로 넘기고, pelvis를 적 쪽으로 5~15cm 보내면서 조금 낮추세요. 디디는 발(steps)이 최대 힘(타격)·최대 사거리 순간에 맞춰 닿으면 힘이 제대로 실립니다.");
    }

    // ---- order: hips, chest, hand, weapon
    let from = s0.saturating_sub((0.3 / dt) as usize);
    let drive: Vec<f32> = (0..n).map(|i| v_pelvis[i] + r_hips[i].to_radians() * 0.3).collect();
    // Ignore sub-5 cm/s translation (including equivalent hip rotation) and sub-10°/s chest noise.
    let peaks = [
        ("골반", moving_peak(&drive, from, s1, 0.05)),
        ("가슴", moving_peak(&r_chest, from, s1, 10.0)),
        ("손", moving_peak(&v_hand, from, s1, 0.05)),
        ("무기 끝", Some(peak_at)), // Already required to reach 1.5 m/s.
    ];
    let said: Vec<String> = peaks.iter().map(|(name, i)| match i {
        Some(i) => format!("{name} {:.2}초", t(*i)),
        None => format!("{name} 정지"),
    }).collect();
    add(
        "힘의 순서",
        "참고",
        format!("가장 빠른 순간: {}.", said.join(", ")),
        "골반 → 가슴 → 손 → 무기 끝 순서로 조금씩 늦게 빨라지면 채찍처럼 보입니다. timing.kinetic_chain에서 역전을 확인하고 score_motion의 flow 묶음으로 전문 동작과 견주어 보세요.",
    );

    // ---- reach: the arm opens into the hit, and the weapon gets there
    let stretch = stretch(hit);
    let end_height = end_p[hit].y;
    let mut found = format!("맞는 순간 팔이 {:.0}% 펴져 있고, 무기 끝은 높이 {end_height:.2}m를 {:.1}m/s로 지납니다.", 100.0 * stretch, v_end[hit]);
    let touched = target.zip(foot).and_then(|(tg,f)| {
        (0..n).find(|&i| {
            let (e,o) = ends(&worlds[i]);
            tg.gap(f,e,o,0.35) == 0.
        })
    });
    if target.is_some() {
        found += &match touched {
            Some(_) if miss == 0. => " 빠른 구간에 닿습니다.".to_string(),
            Some(i) => format!(" {:.3}초에 닿지만 빠른 구간에서는 {:.1}cm 떨어져 있습니다.", t(i), 100. * miss),
            None => format!(" 검사한 프레임 중 빠른 구간에서 {:.1}cm 떨어져 있습니다.", 100. * miss),
        };
    }
    if miss > 0. && touched.is_some() {
        add("뻗기와 닿기", "약함", found, "목표에는 닿습니다. 타격할 때 속도가 필요하면 손이 나가는 시점과 디딤을 함께 살펴보세요.");
    } else if miss > 0.01 {
        let fix = target.zip(foot).map_or("", |(tg, f)| {
            let (e, o) = ends(&worlds[nearest]);
            tg.miss_advice(f, pelvis_p[nearest], e, o, 0.35)
        });
        add("뻗기와 닿기", if miss > 0.3 { "없음" } else { "약함" }, found, fix);
    } else if stretch < 0.8 {
        add("뻗기와 닿기", "약함", found, "맞는 순간 팔이 접혀 있어 힘이 없어 보입니다. 준비 때 접고, 맞는 순간 hand를 어깨에서 팔 길이만큼 내밀고, 지난 뒤 다시 접으세요.");
    } else if v_end[hit] < 0.6 * peak {
        add("뻗기와 닿기", "약함", found, "닿는 순간이 가장 빠른 순간이 아닙니다. 무기 끝이 가장 빠를 때 적을 지나도록 타격 키 시각이나 target을 맞추세요.");
    } else {
        add("뻗기와 닿기", "좋음", found, "");
    }

    // ---- edge: a blade cuts with its edge, not with its flat side
    let edge_hit = weapon.filter(|_| !use_butt).and_then(|w| {
        w.edge_hit(rot(&worlds[hit][w.bone]), end_p[(hit + 1).min(n - 1)] - end_p[hit.saturating_sub(1)], cut_edge)
    });
    if let Some((off, used)) = edge_hit {
        if off > 120.0 || used == "back_spine" {
            add("칼날", "없음", format!("{} 지정한 날과 진행 방향 차이 {off:.0}도.", crate::compose::wrong_edge(cut_edge, used)),
                "외날이면 cut_edge를 outer로 두고 attach_prop의 blade_edge와 손잡이 회전을 확인하세요. 양날이면 원하는 날과 hand 궤적을 맞추세요.");
        } else {
            add(
                "칼날",
                if off <= 30.0 { "좋음" } else if off <= 50.0 { "약함" } else { "없음" },
                format!("맞는 순간 {used} 쪽으로 치며 날이 진행 방향에서 {off:.0}도 돌아가 있습니다."),
                "hand가 지나는 길을 날이 향한 쪽으로 바꾸거나 attach_prop의 offset_rotation_deg로 칼을 자루 축으로 돌려 쥐세요.",
            );
        }
    }

    // ---- after: the weapon carries through, the eyes stay, and the body ends somewhere meant
    let through: f32 = (hit..s1).map(|i| end_p[i].distance(end_p[i + 1])).sum();
    let after = (hit + (0.15 / dt) as usize).min(n - 1);
    let found = format!(
        "맞은 뒤 무기 끝이 {:.2}초 동안 {through:.2}m 더 나아가고, {:.2}초에 자세가 잦아듭니다. 맞고 0.15초 뒤 고개는 적에게서 {:.0}도입니다.",
        t(s1) - t(hit),
        t(settled),
        off_target[after]
    );
    if (t(s1) - t(hit)) < 0.06 || through < 0.25 {
        add("타격 뒤", "약함", found, "맞자마자 멈춥니다. 무기는 무게 때문에 지나쳐 가야 합니다. 타격 뒤 0.1~0.2초에 chest·hand·weapon 키를 같은 방향으로 더 보낸 다음 거두세요.");
    } else if target.is_some() && off_target[after] > 75.0 {
        add("타격 뒤", "약함", found, "치자마자 고개가 돌아갑니다. 맞았는지 보는 듯이 look을 0.2초쯤 더 적에게 두세요.");
    } else {
        add("타격 뒤", "좋음", found, "");
    }
    let end_off = hips_f[n - 1].angle_between(flat(aim_at - pelvis_p[n - 1]).normalize_or(hips_f[n - 1])).to_degrees();
    add(
        "끝 자세",
        "참고",
        format!("끝날 때 골반은 적에게서 {end_off:.0}도 돌아서 있습니다."),
        "뒤나 옆의 적을 쳤다면 그쪽을 본 채 끝나야 다음 동작으로 이어집니다(end.turn). 원래 방향으로 돌아가야 하는 공격이면 그대로 두세요.",
    );

    // Measure around the existing beats without changing the checks used by refinement.
    let reach = |i: usize| end_p[i].dot(toward).max(hand_p[i].dot(toward));
    let furthest = (s0..=s1).max_by(|&i, &j| reach(i).total_cmp(&reach(j))).unwrap_or(hit);
    // A recovery swing may begin before the tip comes to rest. Keep the first braking
    // minimum instead of following that second swing to the very end of the clip.
    let stop = (s1..settled).find(|&i| {
        v_end[i] <= 0.08 * peak || (v_end[i] <= 0.25 * peak && v_end[i + 1] > v_end[i])
    }).unwrap_or(settled);
    let events = TimingEvents {
        apex: t(deepest), launch: hand_launch(times, &v_hand, deepest, hit),
        hit: t(hit), force: t(peak_at), reach: t(furthest), stop: t(stop),
    };
    let steps = foot_steps(times, &foot_p, leg);
    let falling_forward = com_speed > 0.0 && carried > 0.0 && com[hit].y < com[s0].y;
    let (launch_sync, plant_sync) = events.step_sync(&steps, falling_forward);
    // Remove translation of the torso from both arms before testing counter-motion.
    let counter = bone_for_role(skel, if side == "R" { "Hand_L" } else { "Hand_R" }).and_then(|other| {
        let (lo, hi) = (hit.saturating_sub(1), (hit + 1).min(n - 1));
        let delta = |b: usize| (pos(&worlds[hi][b]) - pos(&worlds[lo][b])) * unit - (chest_p[hi] - chest_p[lo]);
        Some(delta(hand).try_normalize()?.dot(delta(other).try_normalize()?) < 0.0)
    });
    let timing = json!({
        "launch_sync": launch_sync, "plant_sync": plant_sync,
        "kinetic_chain": kinetic_chain(peaks.map(|(_, i)| i.map(t))),
        "support_balance": {
            "on_lead_foot_pct": r2(100.0 * on_near), "stance_width_m": millis_precision(a.distance(b).into()),
            "offhand_counterbalance": counter,
            "note": "앞발 지지는 무게중심 투영 추정치입니다. 한손 공격은 offhand를 반대로 보내 균형을 잡고 양손 파지는 자루 접촉을 우선하세요.",
        }
    });

    let mut beats: Vec<(f64, String)> = vec![
        (t(begins), "준비 시작(몸이 움직이기 시작)".to_string()),
        (t(deepest), "가장 깊이 감김".to_string()),
        (t(s0), "타격 시작".to_string()),
        (t(hit), "타격(맞는 순간)".to_string()),
        (t(s1), "휘두름이 잦아듦".to_string()),
        (t(settled), "회복 끝".to_string()),
    ];
    if let Some(i) = head_turns.filter(|_| off_target[0] > SEEN) {
        beats.push((t(i), "고개가 적 쪽으로 돌기 시작".to_string()));
    }
    if let Some(i) = sees.filter(|&i| i > 0) {
        beats.push((t(i), "적이 시야에 들어옴".to_string()));
    }
    beats.sort_by(|a, b| a.0.total_cmp(&b.0));
    let weak: Vec<&str> = checks.iter().filter(|c| matches!(c["verdict"].as_str(), Some("약함" | "없음"))).filter_map(|c| c["about"].as_str()).collect();
    let judged = checks.iter().filter(|c| c["verdict"] != "참고").count();
    let summary = if weak.is_empty() {
        format!("의도 {judged}가지가 모두 읽힙니다. 그림(capture_viewport의 trail·ghosts·target)으로 한 번 더 확인하세요.")
    } else {
        format!("의도 {judged}가지 중 {}가지가 약합니다: {}. 각 항목의 fix대로 계획을 고쳐 다시 만드세요.", weak.len(), weak.join(", "))
    };
    Ok(json!({
        "summary": summary,
        "aimed_at": if target.is_some() { "target으로 준 적의 자리" } else { "target이 없어, 무기 끝이 가장 빠른 곳을 적의 자리로 봤습니다" },
        "beats": beats.iter().map(|(time, what)| json!({ "time": (time * 100.0).round() / 100.0, "name": what })).collect::<Vec<_>>(),
        "checks": checks,
        "timing": timing,
        "numbers": {
            "wind_up_seconds": r2(wind), "strike_seconds": r2(swing), "weapon_peak_speed": r2(peak), "wind_up_peak_speed": r2(wind_peak),
            "head_off_target_at_start": r2(off_target[0]), "head_off_target_at_hit": r2(off_target[hit]),
            "weight_toward_target_m": r2(carried), "weight_on_near_foot": r2(on_near), "pelvis_drop_m": r2(drop),
            "arm_stretch_at_hit": r2(stretch), "first_touch_s": touched.map(t), "gap_to_target_m": r2(miss), "moving_together": r2(together),
            "head_alone_seconds": r2(alone.1 as f32 * dt),
            "body_speed_at_hit": r2(v_com[hit]), "edge_off_deg": edge_hit.map(|v| r2(v.0)),
            "cut_edge_used": edge_hit.map(|v| v.1), "weapon_double_edged": weapon.filter(|w| w.edge.is_some()).map(|w| w.double_edged),
        },
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_turn_lean_and_tilt_read_back_as_they_were_made() {
        for (facing, want) in [(0.0, [35.0, 20.0, -10.0]), (40.0, [-120.0, -15.0, 25.0]), (-75.0, [170.0, 40.0, 5.0])] {
            let got = turn_lean_tilt(crate::compose::body_delta(facing, want[0], want[1], want[2]), facing);
            for c in 0..3 {
                assert!((got[c] - want[c]).abs() < 0.05, "{facing}: {got:?} {want:?}");
            }
        }
    }

    fn beats() -> TimingEvents {
        TimingEvents { apex: 0.5, launch: 0.6, hit: 0.9, force: 0.93, reach: 0.96, stop: 1.2 }
    }

    fn step(foot: &'static str, lift: f64, plant: f64) -> FootStep {
        FootStep { foot, lift, plant, dist: 0.2 }
    }

    #[test]
    fn a_hound_without_human_roles_gets_the_existing_review_error() {
        let skel = crate::limbs::tests::rig(crate::limbs::tests::HOUND);
        let times: Vec<_> = (0..30).map(|i| i as f64 / 30.0).collect();
        let error = review(&skel, &times, &vec![skel.rest_pose(); times.len()], None, false, None).unwrap_err();
        assert!(error.contains("사람형 본"), "{error}");
    }

    #[test]
    fn launch_sync_preserves_sign_and_boundaries_and_skips_missing_steps() {
        for (lift, ms, verdict) in [(0.45, -150, "없음"), (0.48, -120, "약함"), (0.55, -50, "좋음"), (0.65, 50, "좋음"), (0.70, 100, "약함")] {
            let (v, _) = beats().step_sync(&[step("right", lift, 0.9)], false);
            assert_eq!(v["verdict"], verdict);
            assert_eq!(v["signed_ms"], f64::from(ms));
            assert_eq!(v["delta_frames_30fps"], f64::from(ms) * 30.0 / 1000.0);
            if verdict != "좋음" {
                assert!(v["fix"].as_str().unwrap().contains(if ms < 0 { "늦추세요" } else { "앞당기세요" }));
            }
        }
        let (v, p) = beats().step_sync(&[step("left", 0.2, 0.5)], false);
        assert_eq!(v["reason"], "no_step");
        assert!(v["foot"].is_null() && v["signed_ms"].is_null());
        assert_eq!(p["follow_stop_plant"]["verdict"], "참고");
    }

    #[test]
    fn plants_match_distinct_windup_strike_and_braking_events() {
        for (at, name) in [(0.9, "hit"), (0.93, "peak_force"), (0.97, "max_reach")] {
            let steps = [step("left", 0.2, 0.49), step("right", 0.6, at), step("left", 1.0, 1.23)];
            let (_, p) = beats().step_sync(&steps, false);
            assert_eq!(p["strike_plant"]["matched_event"], name);
            assert_eq!(p["windup_stop_plant"]["signed_ms"], -10.0);
            assert_eq!(p["follow_stop_plant"]["signed_ms"], 30.0);
            for key in ["strike_plant", "windup_stop_plant", "follow_stop_plant"] {
                assert_eq!(p[key]["verdict"], "좋음");
            }
        }
    }

    #[test]
    fn only_forward_falling_strikes_get_extra_landing_time() {
        for (at, falling, verdict) in [(1.06, true, "참고"), (1.06, false, "약함"), (1.061, true, "약함"), (0.8, true, "약함"), (1.1, true, "없음")] {
            let (_, p) = beats().step_sync(&[step("left", 0.6, at)], falling);
            assert_eq!(p["strike_plant"]["verdict"], verdict);
        }
    }

    #[test]
    fn kinetic_chain_allows_half_a_frame_but_flags_a_chest_lead() {
        for chest in [0.8, 0.783] {
            assert_eq!(kinetic_chain([0.8, chest, 0.85, 0.9].map(Some))["ordered"], true);
        }
        let reversed = kinetic_chain([0.92, 0.85, 0.95, 1.0].map(Some));
        assert_eq!(reversed["ordered"], false);
        assert_eq!(reversed["inversions"].as_array().unwrap().len(), 1);
        assert!(reversed["fix"].as_str().unwrap().contains("chest"));
    }

    #[test]
    fn a_final_moving_interval_counts_only_if_the_foot_has_landed() {
        let times = [0.0, 0.1, 0.2, 0.3];
        let path = |height| vec![Vec3::ZERO, Vec3::ZERO, Vec3::new(0.1, 0.1, 0.0), Vec3::new(0.2, height, 0.0)];
        let steps = foot_steps(&times, &[path(0.0), path(0.08)], 0.9);
        assert_eq!(steps.len(), 1);
        assert_eq!((steps[0].foot, steps[0].lift, steps[0].plant, steps[0].dist), ("left", 0.1, 0.3, 0.2));
    }

    #[test]
    fn stationary_body_and_hand_have_no_peak_or_false_inversion_during_a_wrist_cut() {
        let skel = crate::ik::tests::humanoid_skeleton();
        let hand = bone_for_role(&skel, "Hand_R").unwrap();
        let weapon = Weapon { bone: hand, tip: Vec3::Y, butt: Vec3::ZERO, edge: Some(Vec3::X), double_edged: true };
        let times: Vec<_> = (0..=60).map(|i| i as f64 / 60.0).collect();
        let mut poses = vec![skel.rest_pose(); times.len()];
        for (i, p) in poses.iter_mut().enumerate() {
            p[hand].rotation = Quat::from_rotation_z((i as f32 - 20.0).clamp(0.0, 12.0) * 0.1);
            // A tiny late displacement would give all three stationary parts a peak after impact.
            if i == 32 {
                p[2].translation.x += 0.0001;
                p[5].rotation = Quat::from_rotation_y(0.001);
            }
        }
        let review = review(&skel, &times, &poses, Some(weapon), false, None).unwrap();
        let chain = &review["timing"]["kinetic_chain"];
        for key in ["pelvis_peak_s", "chest_peak_s", "hand_peak_s"] {
            assert!(chain[key].is_null(), "{chain}");
        }
        assert!(chain["weapon_peak_s"].is_number());
        assert_eq!(chain["inversions"], json!([]));
        assert_eq!(chain["ordered"], true);
    }

    #[test]
    fn horizontal_steps_and_interpolated_launch_agree_at_30_and_60_fps() {
        for fps in [30, 60] {
            let times: Vec<f64> = (0..=fps * 2).map(|i| i as f64 / fps as f64).collect();
            let feet = [vec![Vec3::ZERO; times.len()], times.iter().map(|&t| Vec3::Z * (t - 0.6).clamp(0.0, 0.3) as f32).collect()];
            let steps = foot_steps(&times, &feet, 0.9);
            assert_eq!(steps.len(), 1);
            let speed: Vec<_> = times.iter().map(|&t| ((t - 0.5) * 10.0).clamp(0.0, 3.0) as f32).collect();
            let mut events = beats();
            events.launch = hand_launch(&times, &speed, fps / 2, fps * 9 / 10);
            let (v, p) = events.step_sync(&steps, false);
            assert_eq!(v["hand_launch_s"], 0.575);
            assert_eq!(v["signed_ms"], 25.0);
            assert_eq!(v["verdict"], "좋음");
            assert_eq!(p["strike_plant"]["signed_ms"], 0.0);
            assert_eq!(p["strike_plant"]["dist_m"], 0.3);
        }
    }

    #[test]
    fn the_longest_run_is_found_with_its_start() {
        let on = [false, true, true, false, true, true, true, false];
        assert_eq!(longest_run(0, 7, |i| on[i]), (4, 3));
        assert_eq!(longest_run(0, 2, |i| on[i]), (1, 2));
        assert_eq!(longest_run(0, 7, |_| false).1, 0);
    }
}
