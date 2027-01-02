//! One verdict for the editor, MCP and generation hooks. The score cannot
//! cancel a blocker. Recompute from the active, evaluated stack every time.
use super::{motion_samples::Samples, *};
mod segments;
use crate::motion_style::{self as style, Brief, Request, Rule};
const GROUPS: [(&str, &str, f32); 8] = [
    ("body", "신체 구조", 15.),
    ("continuity", "연속성", 10.),
    ("balance", "무게감과 균형", 15.),
    ("delivery", "운동 전달", 10.),
    ("intent", "의도 달성", 20.),
    ("timing", "타이밍과 리듬", 10.),
    ("readability", "가독성", 10.),
    ("game", "게임 적용성", 10.),
];
/// What a submitted form says the clip is. Only the production checks may ask for anything but `Motion`, since only they
/// make sure that the form is true.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Scope {
    Motion,
    /// One pose held for one to three frames. Nothing moves, so nothing about movement can be asked.
    Still,
    /// Only parts hanging from the body move. The production checks measure those parts instead of the limbs.
    Accessory,
}

/// Lowest point of a body in the air above the floor the model stands on, in % of its height.
pub(super) const NO_STING: &str = "다족형의 찌르기에는 침·뿔·다리처럼 몸에서 뻗어 나온 본을 적으세요. 머리나 몸통으로 들이받으면 strike로 만드세요.";
const MIN_CLEARANCE_PCT: f32 = 15.;
/// Turn of each wing within any second of the clip, in degrees.
const MIN_WING_BEAT_DEG: f32 = 20.;
const MIN_FLIGHT_MPS: f32 = 0.1;
/// Style rules about footfalls. A body in the air makes none.
const FOOTFALL_RULES: [&str; 7] = ["step_length", "cadence", "rhythm_cv", "support_diff", "lift", "leg_participation", "bounce"];

/// Style rules read from arms, shoulders, chest and head. A body built without arms owes only those it has the bones for.
const UPPER_RULES: [&str; 18] = ["arm_open", "arm_asym", "arm_swing", "elbow", "wrist", "fist", "shoulder_bob", "shoulder_diff", "shoulder_lift",
    "chest_tilt", "torso_turn", "lean", "head_bob", "head_chest", "head_down", "head_tilt", "gaze", "gaze_changes"];

/// A winged body whose feet touch the floor on no frame of its idle or its way. That alone earns nothing: it is then held
/// to `flight_checks`, and any other rig, or one step on the floor, to the checks of the ground.
fn airborne(q: &Request, m: &Samples, scope: Scope) -> bool {
    scope == Scope::Motion && m.rig == "winged" && (q.gait() || q.action == "idle") && m.max("grounded") == Some(0.)
}

pub(super) fn carries_travel(q: &Request, m: &Samples) -> bool {
    if q.ground_speed_mps.is_some_and(|v| v > 0.) {
        return false;
    }
    if let Some(metres) = q.travel_m {
        return metres > 0. && m.max("travel").is_some_and(|v| v > 0.);
    }
    // Use the observed distance between feet at touchdown. Four-legged gaits
    // yield two footfalls per step. Keep a stature-relative floor for shuffles.
    let steps = (m.steps.len() as f32 * 2. / m.limbs.max(2) as f32).max(1.);
    let stride = (m.mean("step_length").unwrap_or(0.) / 100.).max(0.15) * m.height;
    q.gait() && m.max("travel").unwrap_or_default() >= 0.4 * steps * stride
}

fn planted_slip_limit_cm(q: &Request, m: &Samples, moving: bool) -> f32 {
    if !matches!(q.action.as_str(),"run"|"sprint") {
        return 1.;
    }
    // For root motion, zero ground speed means no *additional* game movement.
    let speed = if moving {
        if !m.duration.is_finite() || m.duration <= 0. {
            return 1.;
        }
        m.max("travel").unwrap_or_default() / m.duration
    } else {
        q.ground_speed_mps.unwrap_or_default()
    };
    if !speed.is_finite() {
        return 1.;
    }
    // Allow 25% of the distance covered in 1/30 s, with a 1 cm floor.
    (speed * (100. * 0.25 / 30.)).clamp(1.,3.)
}

fn blocked(level: &str) -> bool {
    matches!(level, "P0" | "P1" | "UNVERIFIED")
}
fn issue(code: &str, level: &str, message: &str, data: Value) -> Value {
    json!({"code":code,"severity":level,"blocking":blocked(level),"message":message,"data":data})
}
fn unable(reason: &str) -> Value {
    json!({"status":"unverified","blocking_count":1,"issues":[issue("requirements","UNVERIFIED",reason,Value::Null)],"score":null,"coverage_pct":0})
}
fn inside(v: f32, r: [f32; 2]) -> bool {
    v >= r[0] && v <= r[1]
}
// The boundary before a sample is halfway to its predecessor. A fractional
// last interval is shared by the last two samples, just like a full interval.
fn cell_edge(grid: &[Frame], i: usize) -> f32 {
    if i == 0 {
        0.
    } else if let Some(next) = grid.get(i) {
        grid[i - 1].t.midpoint(next.t)
    } else {
        grid.last().map_or(0., |f| f.t)
    }
}

fn style_result(r: &Rule, rows: &[(usize, f32)], grid: &[Frame]) -> Value {
    let mut values = rows.to_vec();
    if r.phase == "start" {
        values.retain(|x| x.0 == 0);
    }
    if r.phase == "peak" {
        values = values
            .into_iter()
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .into_iter()
            .collect();
    }
    if values.is_empty() {
        return json!({"status":"unverified","samples":0});
    }
    let mut ideal = 0;
    let mut worst = 0;
    let mut sum = 0.;
    let mut score = 0.;
    let mut bad = vec![];
    let mut frames = vec![];
    let mut min = f32::INFINITY;
    let mut max = f32::NEG_INFINITY;
    for (f, v) in &values {
        let band = [r.ideal, r.allowed, r.warning, r.limit]
            .iter()
            .position(|&x| inside(*v, x))
            .unwrap_or(4);
        ideal += usize::from(band == 0);
        sum += v;
        min = min.min(*v);
        max = max.max(*v);
        score += [100., 90., 70., 40., 0.][band];
        worst = worst.max(band);
        if band >= 2 {
            frames.push(*f);
        }
        if band == 4 {
            bad.push(*f);
        }
    }
    fn spans(mut fs: Vec<usize>) -> (usize, Vec<[usize; 2]>) {
        fs.sort_unstable();
        fs.dedup();
        let mut out: Vec<[usize; 2]> = vec![];
        for &f in &fs {
            if let Some(last) = out.last_mut().filter(|x| x[1] + 1 == f) {
                last[1] = f;
            } else {
                out.push([f, f]);
            }
        }
        (fs.len(), out)
    }
    let (count, intervals) = spans(bad);
    let (_, warnings) = spans(frames);
    let n = values.len() as f32;
    let continuous = matches!(r.phase.as_str(), "support" | "all");
    // End samples share the neighbouring intervals. Two feet out at once count once.
    let duration = cell_edge(grid, grid.len());
    let seconds: f32 = intervals
        .iter()
        .map(|[a, b]| cell_edge(grid, b + 1) - cell_edge(grid, *a))
        .sum();
    json!({"status":(["ideal","allowed","minor","major","outside"][worst]),"samples":values.len(),"mean":sum/n,"min":min,"max":max,"ideal_pct":100.*ideal as f32/n,
 "outside_frames":count,"outside_s":continuous.then_some(seconds.min(duration)),"intervals":intervals,"warning_intervals":warnings,"score":score/n})
}
#[derive(Default)]
struct Evaluation {
    checks: Vec<Value>,
    issues: Vec<Value>,
    style: Value,
}
impl Evaluation {
    fn mark(
        &mut self,
        (group,code): (&str,&str),
        required: bool,
        score: Option<f32>,
        ok: bool,
        data: Value,
        weight: f32,
    ) {
        self.checks.push(json!({"group":group,"code":code,"required":required,"score":score,"measured":score.is_some(),"passed":ok&&score.is_some(),"value":data,"weight":weight}));
    }
    fn check(
        &mut self,
        g: &str,
        id: &str,
        v: Option<f32>,
        range: [f32; 2],
        level: &str,
        msg: &str,
    ) {
        let required = blocked(level);
        let ok = v.is_some_and(|v| inside(v, range));
        let info = json!({"value":v,"range":range});
        self.mark(
            (g,id),
            required,
            v.filter(|_| ok || level != "UNVERIFIED")
                .map(|_| if ok { 100. } else { 0. }),
            ok,
            info.clone(),
            1.,
        );
        if !ok {
            self.issues.push(issue(
                id,
                if v.is_none() {
                    if required {
                        "UNVERIFIED"
                    } else {
                        "P3"
                    }
                } else {
                    level
                },
                msg,
                info,
            ))
        }
    }
    fn source(&mut self, group: &str, name: &str, matching: impl Fn(&str) -> bool) {
        let iter = || {
            self.issues
                .iter()
                .filter(|x| matching(x["code"].as_str().unwrap_or_default()))
        };
        let missing = iter().any(|x| x["severity"] == "UNVERIFIED");
        let failures = iter().filter(|x| x["blocking"] == true).count();
        let advisory = iter().filter(|x| x["severity"] == "P2").count();
        self.mark(
            (group,name),
            true,
            (!missing).then_some(if failures > 0 {
                0.
            } else if advisory > 0 {
                75.
            } else {
                100.
            }),
            failures == 0,
            json!({"blocking":failures,"advisory":advisory}),
            1.,
        );
    }
    /// What keeps a body up when nothing stands on the floor.
    fn flight_checks(&mut self, q: &Request, m: &Samples, carries_travel: bool) {
        self.check("balance", "flight_clearance_pct", m.min("clearance"), [MIN_CLEARANCE_PCT, 10000.], "P1",
            "발이 바닥에 닿지 않는데 날고 있다고 볼 만큼 떠 있지도 않습니다. 몸을 더 띄우거나 발을 디디세요.");
        self.check("delivery", "wing_beat_deg", m.min("wing_beat"), [MIN_WING_BEAT_DEG, 180.1], "P1",
            "떠 있는 동안 날개가 멈춰 있습니다. 양쪽 날개를 1초 안에 한 번 이상 치게 하세요.");
        if q.gait() {
            let speed = if carries_travel { m.max("travel").map(|v| v / m.duration) } else { q.ground_speed_mps };
            self.check("intent", "flight_speed_mps", speed, [MIN_FLIGHT_MPS, 100.], "P1", if speed.is_none() {
                "제자리에서 나는 이동은 게임에서 움직이는 속도(ground_speed_mps)를 입력해야 합니다."
            } else {
                "날아서 이동하는 속도가 없습니다."
            });
        }
    }
    fn styles(&mut self, b: &Brief, m: &Samples, scope: Scope, airborne: bool) {
        self.style = json!({});
        for (id, r) in &b.rules {
            if style::policy::SENSORS.contains(&id.as_str()) { continue; }
            if airborne && !r.required && FOOTFALL_RULES.contains(&id.as_str()) {
                continue;
            }
            if m.armless && !r.required && !m.rows.contains_key(id.as_str()) && UPPER_RULES.contains(&id.as_str()) {
                continue;
            }
            // A body that stands still has no rhythm to read. What was asked for by name is still owed.
            if scope != Scope::Motion && !r.required && !m.rows.contains_key(id.as_str()) {
                continue;
            }
            if id == "arm_asym" && m.weapon.is_some() && !r.required {
                continue;
            }
            let code = format!("style.{id}");
            let rows = m
                .rows
                .get(id.as_str())
                .map(Vec::as_slice)
                .unwrap_or_default();
            let result = style_result(r, rows, &m.frames);
            let status = result["status"].as_str().unwrap_or("unverified");
            let severity = match status {
                "outside" if r.required => "P1",
                "outside" | "major" => "P2",
                "minor" => "P3",
                "unverified" if r.required => "UNVERIFIED",
                "unverified" => "P3",
                _ => "",
            };
            let score = result["score"].as_f64().map(|v| v as f32);
            self.mark(
                (&r.group,&code),
                r.required,
                score,
                !blocked(severity),
                result["mean"].clone(),
                r.weight,
            );
            if !severity.is_empty() {
                let detail = if let Some(mean) = result["mean"].as_f64() {
                    format!(
                        "평균 {mean:.1}{} · 권장 {:.1}~{:.1}{} · {}",
                        r.korean_unit(), r.ideal[0], r.ideal[1], r.korean_unit(), r.hint
                    )
                } else {
                    "측정할 본 또는 해당 구간이 없습니다.".into()
                };
                self.issues.push(issue(&code,severity,&format!("{} · {detail}",r.label),json!({"frame":result["warning_intervals"][0][0],"rule":id,"status":status,"hint":r.hint})));
            }
            self.style[id] = result;
        }
    }
    fn finish(mut self, mut base: Value, finalize: bool, threshold: Option<f32>) -> Value {
        let available: f32 = GROUPS.iter().filter(|(key, _, _)|
            self.checks.iter().any(|x| x["group"] == *key)).map(|r| r.2).sum();
        let mut total = 0.;
        let mut groups = vec![];
        for (key, label, weight) in GROUPS {
            let rows: Vec<_> = self.checks.iter().filter(|x| x["group"] == key).collect();
            let weight = if rows.is_empty() { 0. } else { weight * 100. / available };
            let denom: f64 = rows.iter().filter_map(|x| x["weight"].as_f64()).sum();
            let measured = rows.iter().filter(|x| x["measured"] == true).count();
            let sum: f64 = rows
                .iter()
                .map(|x| {
                    x["score"].as_f64().unwrap_or_default()
                        * x["weight"].as_f64().unwrap_or_default()
                })
                .sum();
            let points = if denom > 0. {
                (sum / denom) as f32 * weight / 100.
            } else {
                0.
            };
            total += points;
            groups.push(json!({"key":key,"label":label,"points":points,"max":weight,"measured":measured,"checks":rows.len()}));
        }
        if available<=0. || !total.is_finite() || self.checks.iter().any(|x|x["required"]==true&&x["measured"]!=true) && !self.issues.iter().any(|i|i["severity"]=="UNVERIFIED") {
            self.issues.push(issue("measurement","UNVERIFIED","검사 근거나 분모가 없습니다.",Value::Null));
        }
        let measured = self.checks.iter().filter(|x| x["measured"] == true).count();
        let req = self.checks.iter().filter(|x| x["required"] == true).count();
        let passed = self
            .checks
            .iter()
            .filter(|x| x["required"] == true && x["passed"] == true)
            .count();
        if !self.checks.is_empty() && self.checks.iter().all(|x| x["score"] == 100. || x["group"]=="contract" && x["passed"]==true) {
            total = 100.;
        }
        if let Some(limit) = threshold.filter(|&x| total < x) {
            self.issues.push(issue(
                "score_target",
                "P1",
                "잠근 목표 점수에 미달했습니다.",
                json!({"value":total,"limit":limit}),
            ))
        }
        self.issues.sort_by_key(|i| match i["severity"].as_str() {
            Some("P0") => 0,
            Some("UNVERIFIED") => 1,
            Some("P1") => 2,
            Some("P2") => 3,
            _ => 4,
        });
        let n = self.issues.iter().filter(|i| i["blocking"] == true).count();
        // A missing sole on a skeleton-only preview cannot undo a known failed strike.
        let known_failure = self.issues.iter().any(|i| matches!(i["severity"].as_str(), Some("P0" | "P1")));
        let status = if self.issues.iter().any(|i| i["severity"] == "UNVERIFIED"
            && !(known_failure && matches!(i["code"].as_str(), Some("sole_skin" | "foot_contact")))) {
            "unverified"
        } else if n > 0 {
            "blocked"
        } else if finalize {
            "finalized"
        } else {
            "passed"
        };
        base["status"] = json!(status);
        base["issues"] = json!(self.issues);
        base["blocking_count"] = json!(n);
        base["score"] = json!(total.min(100.));
        base["categories"] = json!(groups);
        base["style_results"] = self.style;
        base["required"] = json!({"passed":passed,"total":req});
        base["coverage_pct"] = json!(100. * measured as f32 / self.checks.len().max(1) as f32);
        base["coverage"] = json!({"measured":measured,"total":self.checks.len()});
        base["checks"] = json!(self.checks);
        base
    }
}

use super::motion_samples::{Frame, Side};

fn flat_delta(v: Vec3) -> Vec3 {
    Vec3::new(v.x, 0., v.z)
}
fn spread(v: impl Iterator<Item = f32>) -> f32 {
    let (lo, hi) = v.fold((f32::INFINITY, f32::NEG_INFINITY), |(a, b), x| {
        (a.min(x), b.max(x))
    });
    hi - lo
}
fn unwrapped(v: impl Iterator<Item = f32>) -> Vec<f32> {
    let mut a = 0.;
    v.map(|x| {
        a += (x - a + 180.).rem_euclid(360.) - 180.;
        a
    })
    .collect()
}
fn correlation(a: &[f32], b: &[f32]) -> Option<f32> {
    let mean = |v: &[f32]| v.iter().sum::<f32>() / v.len() as f32;
    let (x, y) = (mean(a), mean(b));
    let (mut ab, mut aa, mut bb) = (0., 0., 0.);
    for (&u, &v) in a.iter().zip(b) {
        ab += (u - x) * (v - y);
        aa += (u - x).powi(2);
        bb += (v - y).powi(2);
    }
    (aa * bb > 1e-6).then(|| (ab / (aa * bb).sqrt()).clamp(-1., 1.))
}
fn duration(f: &[Frame]) -> f32 {
    f.last().unwrap().t - f[0].t
}
fn sustained(f: &[Frame], predicate: impl Fn(&Frame) -> bool) -> f32 {
    let (mut best, mut t) = (0f32, 0.);
    for w in f.windows(2) {
        t = if predicate(&w[0]) {
            t + w[1].t - w[0].t
        } else {
            0.
        };
        best = best.max(t);
    }
    best
}
fn braced(f: &[Frame], j: usize) -> bool {
    if f[0].side[j].occupied {
        return true;
    }
    let wrists: Vec<_> = f.iter().filter_map(|x| x.side[j].support).collect();
    if wrists.len() * 5 < f.len() * 4 {
        return false;
    }
    let center = wrists.iter().copied().sum::<Vec3>() / wrists.len() as f32;
    wrists.iter().filter(|v| v.distance(center) <= 0.08).count() * 5 >= f.len() * 4
}
// ER table 3C. Compare full 3D excursions, not the sagittal run-phase signal.
fn excursion(f: &[Frame], rotation: impl Fn(&Frame) -> Quat) -> f32 {
    let mut min_dot = 1f32;
    for (i, a) in f.iter().enumerate() {
        let q = rotation(a);
        for b in &f[..i] {
            min_dot = min_dot.min(q.dot(rotation(b)).abs());
        }
    }
    2. * min_dot.acos().to_degrees()
}

fn arm_rom(f: &[Frame]) -> f32 {
    (0..2).map(|j| excursion(f, |x| x.side[j].arm)).sum::<f32>() * 0.5
}

fn motion_range(m: &Samples, action: &str, issues: &mut Vec<Value>) -> Value {
    let limits = match action {
        "walk" => [11.88, 13.85, 9.24, 46.83, 39.15, 4.47, 0.66],
        "side_step" => [16.55, 15.72, 9.99, 39.92, 22.43, 6.42, 0.59],
        "run" => [20.76, 22.17, 9.37, 69.66, 57.94, 10.03, 1.30],
        "dodge" => [20.23, 22.95, 11.36, 49.90, 46.26, 11.75, 0.],
        "strike" | "slash" | "thrust" => [53.27, 94.99, 66.91, 59.87, 54.47, 21.36, 0.],
        _ => return Value::Null,
    };
    let f = &m.frames;
    if f.len() < 2 || m.armless {
        return Value::Null;
    }
    let mean = |v: &dyn Fn(usize) -> f32| (v(0) + v(1)) * 0.5;
    let step = if limits[6] > 0. && m.leg_length > 0. && !m.steps.is_empty() {
        let path = f
            .windows(2)
            .map(|w| flat_delta(w[1].root - w[0].root).length())
            .sum::<f32>();
        let travel = path.max(m.ground_velocity.length() * m.duration);
        Some(travel / (m.steps.len() as f32 * m.leg_length))
    } else {
        None
    };
    let values = [
        Some(excursion(f, |x| x.chest)),
        Some(arm_rom(f)),
        Some(mean(&|j| spread(f.iter().map(|x| x.side[j].elbow)))),
        Some(mean(&|j| excursion(f, |x| x.side[j].thigh_rotation))),
        Some(mean(&|j| spread(f.iter().map(|x| x.side[j].knee)))),
        Some(100. * spread(f.iter().map(|x| x.hip.y))),
        step,
    ];
    let mut low = vec![];
    let mut metrics = json!({});
    for ((id, value), limit) in [
        "spine_deg",
        "upper_arm_deg",
        "elbow_deg",
        "thigh_deg",
        "knee_deg",
        "bob_cm",
        "step_per_leg",
    ]
    .into_iter()
    .zip(values)
    .zip(limits)
    {
        if let Some(v) = value {
            metrics[id] = json!({"value":v,"p10":limit});
            if v < limit {
                low.push(id);
            }
        }
    }
    let mut report = json!({"action":action,"metrics":metrics,"below_p10":low});
    if low.len() >= 2 {
        issues.push(issue(
            "cramped_motion",
            "P2",
            "두 곳 이상에서 움직임이 작습니다. 의도한 조준·대기인지 확인하세요.",
            report.clone(),
        ));
    }
    if matches!(action, "strike" | "slash" | "thrust") {
        let speed = |w: &[Frame]| flat_delta(w[1].hip - w[0].hip).length() / duration(w);
        let peak = f.windows(2).map(speed).fold(0., f32::max);
        if peak > 3. {
            // On a constant-speed plateau use the largest displacement among
            // equal peaks, so the last (partly stationary) window cannot hide it.
            let (w, dist) = f.windows(2).enumerate()
                .filter(|(_, pair)| speed(pair) >= peak - 1e-5)
                .map(|(i, pair)| {
                    let mid = (pair[0].t + pair[1].t) / 2.;
                    let start = f.partition_point(|x| x.t < mid - 0.092);
                    let end = f.partition_point(|x| x.t <= mid + 0.092);
                    let w = &f[start.min(i)..end.max(i + 2)];
                    (w, flat_delta(w.last().unwrap().hip - w[0].hip).length())
                }).max_by(|a, b| a.1.total_cmp(&b.1)).unwrap();
            let twist = spread(unwrapped(w.iter().map(|x| x.torso_yaw)).into_iter());
            let arm = arm_rom(w);
            let data = json!({"start_s":w[0].t,"end_s":w.last().unwrap().t,"peak_mps":peak,"distance_m":dist,
                "twist_deg":twist,"upper_arm_deg":arm,"limit":[3.,0.50,5.,30.]});
            if dist >= 0.5 && (twist < 5. || arm < 30.) {
                issues.push(issue("stiff_fast_attack","P2","빠르게 이동하는 동안 가슴 비틀림이나 위팔 움직임이 작습니다. 디딤과 타격 시점을 확인하세요.",data.clone()));
            }
            report["fast_window"] = data;
        }
    }
    report
}

fn run_cycle(f: &[Frame], issues: &mut Vec<Value>) -> Value {
    let mut rigid = true;
    let mut arms = vec![];
    let chest = excursion(f, |x| x.chest);
    for j in 0..2 {
        let arm = unwrapped(f.iter().map(|x| x.side[j].swing));
        let leg = unwrapped(f.iter().map(|x| x.side[j].thigh));
        // Accumulate in f64 so a constant 18 degrees stays on the boundary.
        let elbow = (f.windows(2).map(|w| {
            let dt = f64::from(w[1].t) - f64::from(w[0].t);
            f64::from(w[0].side[j].elbow + w[1].side[j].elbow) * 0.5 * dt
        }).sum::<f64>() / (f64::from(f.last().unwrap().t) - f64::from(f[0].t))) as f32;
        let range = spread(f.iter().map(|x| x.side[j].elbow));
        let swing = spread(arm.iter().copied());
        let r = correlation(&arm, &leg);
        let held = braced(f, j);
        rigid &= held && swing < 18. && range < 8.;
        let data = json!({"side":(["left","right"][j]),"start_s":f[0].t,"end_s":f.last().unwrap().t,"occupied":held,"elbow_mean_deg":elbow,"elbow_range_deg":range,"swing_deg":swing,"r":r,"chest_deg":chest,"limit":{"mean_deg":18,"in_phase":0.65,"swing_deg":8,"fixed_swing_deg":18,"fixed_elbow_range_deg":3},"advice":{"mean_deg":25,"swing_deg":18}});
        if !held {
            if elbow < 18. || swing < 8. || (range < 3. && swing < 18.) || r.is_some_and(|x| x >= 0.65) {
                issues.push(issue(
                    "run_arm",
                    "P1",
                    "달릴 때 빈 팔꿈치를 굽히고 같은 쪽 다리와 반대로 크게 흔드세요.",
                    data.clone(),
                ));
            } else if elbow < 25. || swing < 18. {
                issues.push(issue("run_arm", "P2", "장비 때문에 팔을 작게 흔든다면 가슴으로 반동을 받는지 확인하세요.", data.clone()));
            } else if r.is_none_or(|x| x > -0.4) {
                issues.push(issue(
                    "run_phase",
                    "P2",
                    "팔과 다리의 반대 박자를 확인하세요.",
                    data.clone(),
                ));
            }
        }
        arms.push(data);
    }
    let data = json!({"arms":arms,"chest_deg":chest,"limit":[18,8,4]});
    if rigid && chest < 4. {
        issues.push(issue(
            "run_braced",
            "P1",
            "양손을 쓰는 동안 양팔과 가슴이 한 주기 내내 굳었습니다.",
            data.clone(),
        ));
    }
    data
}
fn lateral_walk(m: &Samples, q: &Request, named: bool, looping: bool) -> bool {
    if m.animal {
        return false;
    }
    if q.needs_crossing() || named {
        return true;
    }
    if !looping || q.action != "walk" {
        return false;
    }
    let lateral = |v: Vec3| v.dot(m.lateral).abs() > flat_delta(v).length() * 0.819;
    let drift = m.frames.last().unwrap().hip - m.frames[0].hip;
    let alternating = (0..2).all(|j| {
        m.frames
            .windows(2)
            .any(|w| !w[0].side[j].planted() && w[1].side[j].planted())
    });
    q.ground_angle
        .is_some_and(|a| a.to_radians().sin().abs() >= 0.819)
        || alternating
            && (flat_delta(drift).length() >= 0.1 && lateral(drift) || {
                let stride = |x: &Frame| x.side[0].ankle - x.side[1].ankle;
                let v = spread(m.frames.iter().map(|x| stride(x).dot(m.lateral)));
                v > 0.1
                    && v > 1.43
                        * spread(
                            m.frames
                                .iter()
                                .map(|x| stride(x).dot(m.lateral.cross(Vec3::Y))),
                        )
            })
}
fn gait_cycles(
    m: &Samples,
    run: bool,
    lateral: bool,
    looping: bool,
    issues: &mut Vec<Value>,
) -> Value {
    let frames = &m.frames;
    let mut observations = vec![];
    let mut cuts = (0..2)
        .map(|j| {
            let mut cuts = vec![];
            for (i, w) in frames.windows(2).enumerate() {
                if !w[0].side[j].planted()
                    && w[1].side[j].planted()
                    && cuts
                        .last()
                        .is_none_or(|&last: &usize| w[1].t - frames[last].t >= if run { 0.40 } else { 0.20 })
                {
                    cuts.push(i + 1);
                }
            }
            cuts
        })
        .max_by_key(Vec::len)
        .unwrap();
    let mut f = frames.clone();
    if looping && cuts.len() > 1 && frames[cuts[0]].t + duration(frames)
        - frames[*cuts.last().unwrap()].t < if run { 0.40 } else { 0.20 } {
        cuts.pop();
    }
    if cuts.len() < 2 {
        cuts = vec![0, f.len() - 1];
    } else if looping {
        let end = f.len() - 1;
        for x in &frames[1..=cuts[0]] {
            let mut next = x.clone();
            next.t += duration(frames);
            f.push(next);
        }
        cuts.push(end + cuts[0]);
    } else {
        if f[cuts[0]].t >= 0.2 {
            cuts.insert(0, 0);
        } else {
            cuts[0] = 0;
        }
        if duration(&f[*cuts.last().unwrap()..]) >= 0.2 {
            cuts.push(f.len() - 1);
        } else {
            *cuts.last_mut().unwrap() = f.len() - 1;
        }
    }
    for w in cuts.windows(2) {
        let cycle = &f[w[0]..=w[1]];
        if cycle.len() < 2 {
            continue;
        }
        let mut data =
            json!({"start_s":cycle[0].t,"end_s":cycle.last().unwrap().t,"hip_m":m.hip_width});
        if run && !m.armless {
            data["run"] = run_cycle(cycle, issues);
        }
        if lateral {
            let positive = sustained(cycle, |x| x.width >= 0.05);
            let negative = sustained(cycle, |x| x.width <= -0.05);
            let lift = cycle
                .iter()
                .any(|x| x.side[0].planted() != x.side[1].planted());
            let yaw = cycle.iter().map(|x| x.turn).sum::<f32>() / cycle.len() as f32;
            data["cross"] = json!({"strict":true,"positive_s":positive,"negative_s":negative,"lift":lift,"min_ratio":cycle.iter().map(|x|x.width).reduce(f32::min),"facing_min":cycle.iter().map(|x|x.facing_width).reduce(f32::min),"turn_deg":yaw,"exempt":m.giant && m.hip_width>=0.35,"limit":[0.05,0.05]});
            let fails = positive < 0.04999 || negative < 0.04999 || !lift;
            if (!m.giant || m.hip_width < 0.35) && fails {
                issues.push(issue(
                    "cross",
                    "P1",
                    "매 주기 한 발을 들어 양쪽 발목 순서를 바꾸고 다시 벌리세요.",
                    data.clone(),
                ));
            }
            if !(20. ..=35.).contains(&yaw.abs()) {
                issues.push(issue(
                    "side_turn",
                    "P2",
                    "골반을 이동 방향으로 20~35도 돌려 보세요.",
                    data.clone(),
                ));
            }
        }
        observations.push(data);
    }
    json!(observations)
}

fn points(x: &Side) -> [Vec3; 2] {
    [x.ankle, x.ball.unwrap_or(x.ankle)]
}
// Apply the gait velocity residual separately to each support phase. A second
// stationary foot must not hide a drag, nor can a return cancel the outward slip.
fn treadmill_slip(f: &[Frame], travel: Vec3) -> (Option<f32>, f32) {
    let mut worst = None::<f32>;
    let mut longest = 0f32;
    for j in 0..2 {
        let mut measured = false;
        for stance in f.split(|x| !x.side[j].planted()).filter(|w| w.len() >= 4) {
            // Skip takeoff and landing intervals, as in the gait sampler.
            let mut fast = 0.;
            let mut residuals: Vec<_> = stance.windows(4).map(|w| {
                let dt = w[2].t - w[1].t;
                let v = flat_delta(w[2].side[j].ankle - w[1].side[j].ankle) / dt;
                let slip = (v + travel).length() * 100. / 30.;
                // A short drag can occupy less than half a long support phase.
                fast = if slip >= 2. - 1e-5 { fast + dt } else { 0. };
                longest = longest.max(fast);
                slip
            }).collect();
            residuals.sort_by(f32::total_cmp);
            let n = residuals.len();
            let median = (residuals[(n - 1) / 2] + residuals[n / 2]) * 0.5;
            worst = Some(worst.unwrap_or_default().max(median));
            measured = true;
        }
        if !measured && travel.length_squared() > 0. {
            return (None, longest);
        }
    }
    (worst, longest)
}

fn skate(f: &[Frame], issues: &mut Vec<Value>) {
    skate_contact(f, false, issues);
}

fn skate_contact(f: &[Frame], dodge: bool, issues: &mut Vec<Value>) {
    if !(0..2).any(|j| f.windows(2).filter(|w| w.iter().all(|x| x.side[j].planted()))
        .map(|w| flat_delta(w[1].side[j].ankle - w[0].side[j].ankle).length()).sum::<f32>() >= 0.10) {
        return;
    }
    // Keep contact boundaries per foot. Test every subinterval, including returns to the start.
    for group in 0..3 {
        let mut start = 0;
        let mut best = 0.;
        let mut data = Value::Null;
        for (end, x) in f.iter().enumerate() {
            if !(0..2)
                .filter(|&j| group == 2 || group == j)
                .all(|j| {
                    let leg = &x.side[j];
                    // A rolling foot briefly brushes the floor. Require load-level
                    // contact for a single foot, but retain the wider rigid-pair test.
                    leg.ball.is_some() && leg.planted() &&
                        (group == 2 || leg.sole.is_some_and(|y| (-0.05..=0.015).contains(&y)))
                })
            {
                start = end + 1;
                continue;
            }
            if end <= start {
                continue;
            }
            if group == 2 {
                // Bound the path error at every intermediate sample. Extrema
                // of foot-minus-body coordinates can be updated in O(1)
                // per candidate instead of rescanning each interval.
                for origin in [|p: &Frame| p.hip, |p: &Frame| p.root] {
                    let offsets = |p: &Frame| -> [Vec3; 4] {
                        std::array::from_fn(|k| flat_delta(points(&p.side[k / 2])[k % 2] - origin(p)))
                    };
                    let mut lo = offsets(x);
                    let mut hi = lo;
                    let patch = |j: usize, f: &Frame| f.side[j].ball.unwrap() - f.side[j].ankle;
                    let contact = |p: &Frame| p.side.iter().all(|l| l.sole.is_some_and(|y| y <= 0.015));
                    let mut low = [patch(0,x), patch(1,x)];
                    let mut high = low;
                    let mut loaded = contact(x);
                    for i in (start..end).rev() {
                        loaded = loaded && contact(&f[i]) && (0..2).all(|j| {
                            let v = patch(j, &f[i]);
                            low[j] = low[j].min(v);
                            high[j] = high[j].max(v);
                            high[j].distance(low[j]) <= 0.04
                        });
                        let now = offsets(&f[i]);
                        for k in 0..4 {
                            lo[k] = lo[k].min(now[k]);
                            hi[k] = hi[k].max(now[k]);
                        }
                        let drift = (0..4).map(|k| (hi[k] - lo[k]).length()).fold(0., f32::max);
                        if !loaded && drift > 0.04 { break; }
                        let d = flat_delta(origin(x) - origin(&f[i]));
                        let length = d.length();
                        if length < 0.25 || length <= best { continue; }
                        let axis = d.normalize();
                        let shifts: [f32; 4] = std::array::from_fn(|k| {
                            (points(&x.side[k / 2])[k % 2] - points(&f[i].side[k / 2])[k % 2]).dot(axis)
                        });
                        let error = shifts.iter().map(|v| (v / length - 1.).abs()).fold(0., f32::max);
                        // A few samples of simultaneous support occur at
                        // foot exchange. A truly rigid jump remains blocking.
                        // Flexing both knees can move the hips relative to
                        // both feet. It cannot explain a sustained, concurrent
                        // horizontal slide of both complete contact patches.
                        let rigid = length >= 0.5 - 1e-6 && drift <= 0.04 && drift <= 0.05 * length
                            && error <= 0.05 && (x.t - f[i].t >= 0.09999 || drift <= 0.02 * length);
                        let paired = loaded && x.t - f[i].t >= 0.09999
                            && shifts.iter().all(|&v| v >= 0.60 * length);
                        if rigid || paired {
                            best = length;
                            data = json!({"frame":i,"start_s":f[i].t,"end_s":x.t,"body_m":best,"ankle_ball_lr_m":shifts,"max_relative_error":error,"path_drift_m":drift,"paired_slide":paired,"paired_limit":[0.25,0.60,0.1],"limit":[0.5,0.05,0.04]});
                        }
                    }
                }
            } else {
                let j = group;
                let mut path = [0f32; 2];
                let mut fast = 0.;
                let mut longest = 0f32;
                for i in (start..end).rev() {
                    let dt = f[i + 1].t - f[i].t;
                    let delta: [Vec3; 2] = std::array::from_fn(|k| {
                        flat_delta(points(&f[i + 1].side[j])[k] - points(&f[i].side[j])[k])
                    });
                    for k in 0..2 {
                        path[k] += delta[k].length();
                    }
                    fast = if delta.iter().all(|v| v.length() >= 0.6 * dt - 1e-6)
                        && delta[0].dot(delta[1]) > 0.
                        && (delta[0] - delta[1]).length() <= 0.15 * dt
                        && (f[i+1].side[j].ankle.y - f[i].side[j].ankle.y).abs() <= 0.12 * dt
                        && (f[i+1].side[j].knee - f[i].side[j].knee).abs() <= 180. * dt
                    {
                        fast + dt
                    } else {
                        0.
                    };
                    longest = longest.max(fast);
                    if longest < 0.09999 || path.iter().any(|&v| v < 0.2) {
                        continue;
                    }
                    let net: [Vec3; 2] = std::array::from_fn(|k| {
                        flat_delta(points(&x.side[j])[k] - points(&f[i].side[j])[k])
                    });
                    let axis = (net[0] + net[1]).normalize_or_zero();
                    let shared = net[0].dot(axis).min(net[1].dot(axis));
                    if shared >= 0.1 && shared > best && net[0].dot(net[1]) > 0.
                        && longest >= 0.75 * (x.t - f[i].t) {
                        best = shared;
                        data = json!({"frame":i,"side":(["left","right"][j]),"start_s":f[i].t,"end_s":x.t,"path_m":path,"shared_m":shared,"fast_s":longest,"limit":[0.2,0.1,0.6,0.1]});
                    }
                }
            }
        }
        if best > 0. {
            issues.push(if group == 2 {
                issue("double_skate", "P0", "양발이 닿은 채 몸과 양쪽 발목·발볼이 함께 밀립니다.", data)
            } else {
                // A short, fast skid during an evasive weight transfer is
                // distinct from a passive slide. Check the SAME leg near
                // the actual skid, never the whole motion's range.
                let start = data["start_s"].as_f64().unwrap() as f32;
                let end = data["end_s"].as_f64().unwrap() as f32;
                let window = &f[f.partition_point(|p| p.t < start - 0.4)..f.partition_point(|p| p.t <= end + 0.4)];
                let transfer = dodge && end - start <= 0.4 && best > 4. * (end - start)
                    && spread(window.iter().map(|x| x.side[group].knee)) >= 15.
                    && spread(window.iter().map(|x| x.side[group].thigh)) >= 12.
                    && spread(window.iter().map(|x| x.hip.y)) >= 0.04;
                data["dodge_transfer"] = json!(transfer);
                issue("foot_skate", if transfer { "P2" } else { "P1" }, "디딘 발목과 발볼이 같은 방향으로 계속 밀립니다.", data)
            });
        }
    }
}

fn movement(f: &[Frame]) -> f32 {
    let last = f.last().unwrap();
    flat_delta(last.hip - f[0].hip)
        .length()
        .max(flat_delta(last.root - f[0].root).length())
}
fn frozen(f: &[Frame], issues: &mut Vec<Value>) {
    for (i, x) in f.iter().enumerate() {
        let end = f.partition_point(|p| p.t < x.t + 0.2 - 1e-5);
        if end >= f.len() {
            break;
        }
        let w = &f[i..=end];
        let distance = movement(w);
        if distance < 0.15 {
            continue;
        }
        let pose = w[1..].iter().map(|p| p.pose_deg).sum::<f32>();
        let knees = [0, 1].map(|j| spread(w.iter().map(|p| p.side[j].knee)));
        let rise = spread(w.iter().map(|p| p.hip.y));
        if pose < 18. && rise < 0.01 && knees.iter().all(|&a| a < 3.) {
            issues.push(issue("frozen_travel","P0","이동 중 팔다리와 척추가 멈춰 있습니다.",json!({"frame":i,"start_s":x.t,"end_s":f[end].t,"distance_m":distance,"pose_deg":pose,"knees_deg":knees,"rise_m":rise,"limit":[0.15,18,3,0.01]})));
            break;
        }
    }
}
fn push_and_land(
    f: &[Frame],
    start: usize,
    peak: usize,
    end: usize,
    air: bool,
    recovery: bool,
    issues: &mut Vec<Value>,
) -> Value {
    let from = f.partition_point(|x| x.t < f[start].t - 0.30 - 1e-5);
    let to = f.partition_point(|x| x.t <= f[end].t + 0.20 + 1e-5);
    let mut push = false;
    let mut absorb = false;
    let mut sides = vec![];
    for j in 0..2 {
        let knee = |i: usize| f[i].side[j].knee;
        let mut best = [0f32; 3];
        let mut landing = [0f32; 2];
        let mut heel = 0f32;
        // The loaded leg must still be planted at compression. Extension must precede flight.
        let launch = if air { start } else { peak };
        for k in from..=launch {
            if !f[k].side[j].planted() {
                continue;
            }
            let release = (k..=launch)
                .find(|&i| !f[i].side[j].planted())
                .unwrap_or(launch);
            let straight = (k..=release)
                .min_by(|&a, &b| knee(a).total_cmp(&knee(b)))
                .unwrap();
            let extension = knee(k) - knee(straight);
            let pitch = |i: usize| {
                let leg = &f[i].side[j];
                leg.ankle.y - leg.ball.unwrap_or(leg.ankle).y
            };
            for i in (from..k).rev() {
                if !f[i].side[j].planted() {
                    break;
                }
                let bend = knee(k) - knee(i);
                let drop = f[i].hip.y - f[k].hip.y;
                let ok = bend >= 8. && drop >= 0.02 && extension >= 10.;
                if ok
                    || !push && bend + extension + drop * 100. > best[0] + best[2] + best[1] * 100.
                {
                    best = [bend, drop, extension];
                    heel = pitch(straight) - pitch(k);
                }
                push |= ok;
            }
        }
        let contact = if air {
            // A staggered landing may load the second foot a few frames later.
            (end..to).find(|&i| f[i].side[j].planted()).unwrap_or(end)
        } else {
            (peak..=end)
                .find(|&i| i > 0 && !f[i - 1].side[j].planted() && f[i].side[j].planted())
                .unwrap_or(peak)
        };
        for i in contact..to {
            if !f[i].side[j].planted() {
                break;
            }
            let bend = knee(i) - knee(contact);
            let drop = f[contact].hip.y - f[i].hip.y;
            if bend > landing[0] {
                landing = [bend, drop];
            }
            if bend >= 8. && drop >= 0.02 {
                absorb = true;
                landing = [bend, drop];
                break;
            }
        }
        sides.push(json!({"side":(["left","right"][j]),"load_deg_m_extend_deg":best,"heel_over_ball_delta_m":heel,"contact_s":f[contact].t,"absorb_deg_m":landing}));
    }
    let clearance = air.then(|| f[start..=end].iter().filter_map(|x| x.body_floor_m).reduce(f32::max)).flatten();
    let supported = |x: &Frame| x.side.iter().any(|l| l.sole.is_some_and(|y| (-0.05..=0.015).contains(&y)));
    let takeoff = f[from..=start].windows(2).any(|w| w.iter().all(supported));
    let landing = f[end..to].windows(2).any(|w| w.iter().all(supported));
    let rolling = recovery && f[from..to].iter().any(|x| x.body_floor_m.is_some_and(|y| y <= 0.02));
    // A transfer of weight or a recovery need not include a vertical
    // squat. Look for a real change in leg geometry through the burst.
    let response = (0..2).any(|j| {
        let w = &f[from..to];
        spread(w.iter().map(|x| x.side[j].knee)) >= 15.
            && spread(w.iter().map(|x| x.side[j].thigh)) >= 12.
    });
    let uncertain = ((push || absorb) && ((!push && !takeoff) || (!absorb && !landing) || rolling))
        || response && (push || absorb || !air || !takeoff || !landing);
    let failed = (!push || !absorb) && !uncertain;
    let data = json!({"leg_response":response,"takeoff_contact":takeoff,"landing_contact":landing,"body_roll":rolling,"whole_body_clearance_m":clearance,"start_s":f[start].t,"peak_s":f[peak].t,"end_s":f[end].t,"airborne":air,"frame":peak,"push":push,"absorb":absorb,"legs":sides,"limit":[8,0.02,10,8,0.02]});
    if !push || !absorb {
        issues.push(issue(
            "propulsion",
            if failed { "P1" } else { "P2" },
            if clearance.is_some_and(|y| y > 0.02) {
                "발뿐 아니라 전신이 바닥에서 떠 있습니다. 구르기·기상은 등이나 손의 접지를, 도약은 추진과 착지 굽힘을 확인하세요."
            } else {
                "지지 무릎으로 낮추고 바닥을 민 뒤 착지한 무릎으로 충격을 받으세요."
            },
            data.clone(),
        ));
    }
    for i in from..end {
        let k = f.partition_point(|x| x.t < f[i].t + 0.13 - 1e-5);
        if k > end {
            break;
        }
        let w = &f[i..=k];
        for j in 0..2 {
            let leg = w.iter().all(|x| x.side[j].planted() && x.side[j].knee < 5.);
            let arm = !braced(w, j) && w.iter().all(|x| x.side[j].elbow < 5.);
            if leg || arm {
                issues.push(issue("limb_lock",if failed {"P1"}else{"P2"},"급이동 중 굳은 빈 팔 또는 지지 무릎을 확인하세요.",json!({"side":(["left","right"][j]),"arm":arm,"leg":leg,"start_s":f[i].t,"end_s":f[k].t,"limit":[0.13,5],"push":push,"absorb":absorb})));
                return data;
            }
        }
    }
    data
}
fn propulsion(f: &[Frame], explicit: bool, recovery: bool, issues: &mut Vec<Value>) -> Value {
    let mut events = vec![];
    let mut flights = vec![];
    let body_support = |x: &Frame| x.body_floor_m.is_some_and(|y| y <= 0.02);
    let grounded = |x: &Frame| x.side.iter().any(Side::planted) || body_support(x);
    let mut i = 1;
    while i < f.len() {
        if grounded(&f[i]) || !grounded(&f[i - 1]) {
            i += 1;
            continue;
        }
        let start = i - 1;
        while i < f.len() && !grounded(&f[i]) {
            i += 1;
        }
        let end = i.min(f.len() - 1);
        if duration(&f[start..=end]) < 0.05 {
            continue;
        }
        let from = f.partition_point(|x| x.t < f[start].t - 0.30);
        let peak = (start..=end)
            .max_by(|&a, &b| f[a].hip.y.total_cmp(&f[b].hip.y))
            .unwrap();
        let rise = |body: fn(&Frame) -> f32| {
            let mut low = f32::INFINITY;
            f[from..=end]
                .iter()
                .map(|x| {
                    low = low.min(body(x));
                    body(x) - low
                })
                .fold(0., f32::max)
        };
        if rise(|x| x.hip.y).max(rise(|x| x.root.y)) >= 0.05 || movement(&f[from..=end]) >= 0.30 {
            events.push(push_and_land(f, start, peak, end, true, recovery, issues));
            flights.push((start, end));
        }
    }
    // Split horizontal bursts at rests and reversals, even when the final displacement is zero.
    let mut bursts = vec![];
    for root in [false, true] {
        let pos = |i: usize| if root { f[i].root } else { f[i].hip };
        let velocity = |i: usize| flat_delta(pos(i) - pos(i - 1)) / (f[i].t - f[i - 1].t);
        let mut i = 1;
        while i < f.len() {
            let axis = velocity(i).normalize_or_zero();
            if velocity(i).length() < 0.12 || !velocity(i).is_finite() {
                i += 1;
                continue;
            }
            let start = i - 1;
            let mut peak = i;
            while i < f.len() && velocity(i).dot(axis) > 0.10 {
                if velocity(i).length() > velocity(peak).length() {
                    peak = i;
                }
                i += 1;
            }
            let end = i - 1;
            if flat_delta(pos(end) - pos(start)).length() < 0.30
                || flights
                    .iter()
                    .chain(&bursts)
                    .any(|&(a, b)| start < b && end > a)
            {
                continue;
            }
            let speed = velocity(peak).length();
            let rapid = speed >= 1.2
                && (start == 0
                    || (start + 1..=peak).any(|k| {
                        let prev = f.partition_point(|x| x.t < f[k].t - 0.10);
                        velocity(k).dot(axis)
                            - if prev == 0 {
                                0.
                            } else {
                                velocity(prev).dot(axis)
                            }
                            >= 0.65
                    }));
            if (rapid || explicit && speed >= 0.55) && !body_support(&f[peak]) {
                events.push(push_and_land(f, start, peak, end, false, recovery, issues));
                bursts.push((start, end));
            }
        }
    }
    json!(events)
}

// Interpolate the same 33, 67 and 100 ms history at any sampling rate.
// A loop stores its seam twice. The final sample may be a fraction of a
// frame after its predecessor, so interpolate it over the actual tail.
fn knee_events(samples: &[(f32, f32)], fps: f32, looping: bool, duration: f32) -> Vec<Value> {
    let mut events = vec![];
    if samples.len() < 2 { return events; }
    let last = samples.len() - 1;
    let period = duration * fps;
    let prior = (last - 1) as f32;
    let angle = |mut f: f32| {
        if f < -1e-4 {
            if !looping || -f > period { return None; }
            f += period;
        }
        if f >= period { return Some(samples[last].0); }
        let i = (f.max(0.).floor() as usize).min(last - 1);
        let a = samples.get(i)?.0;
        let u = if f > prior { (f - prior) / (period - prior) } else { f.max(0.).fract() };
        Some(a + (samples[i+1].0 - a) * u)
    };
    for (i, &(bend, reach)) in samples.iter().enumerate() {
        if bend > 3. { continue; }
        let mut fastest = 0.;
        let now = if i == last { period } else { i as f32 };
        let mut start = now;
        let mut end = start;
        let mut from = bend;
        let lag = fps / 30.;
        for offset in 0..=lag.ceil() as usize {
            let delay = (offset as f32).min(lag);
            if delay > 0. && fastest >= 500. { break; }
            let stop = now - delay;
            let Some(last) = angle(stop) else { continue };
            for n in 1..=3 {
                let dt = n as f32 / 30.;
                let f = stop - dt * fps;
                if let Some(first) = angle(f) {
                    let speed = (first - last) / dt;
                    if speed > fastest {
                        fastest = speed;
                        start = f;
                        end = stop;
                        from = first;
                    }
                }
            }
        }
        let sustained = bend < 3. && (1..=lag.ceil() as usize).all(|n|
            angle(now - (n as f32).min(lag)).is_some_and(|x| x < 3.));
        if fastest >= 500. || sustained {
            let wrap = |x: f32| if x < 0. { x + period } else { x };
            events.push(json!({"frame":i,"start_frame":wrap(start),"extension_end_frame":wrap(end),
                "start_deg":from,"bend_deg":bend,"speed_deg_s":fastest,"reach_ratio":reach,
                "rapid":fastest>=500.,"sustained":sustained}));
        }
    }
    events
}

fn matching_slash(q: &Request, existing: Option<&Value>) -> Result<Option<Value>, String> {
    let mut slash = existing.cloned();
    if q.has_action("slash") {
        let old = slash.clone().unwrap_or_default();
        let target = q.target.clone().unwrap_or_else(|| old["target"].clone());
        let speed = q
            .min_speed_mps
            .map(|x| x as f64)
            .or_else(|| old["min_speed_mps"].as_f64())
            .or_else(|| q.power.as_deref().and_then(style::min_speed).map(f64::from))
            .unwrap_or(10.);
        if q.power
            .as_deref()
            .and_then(style::min_speed)
            .is_some_and(|v| f64::from(v) > speed)
        {
            return Err("공격 강도와 잠긴 속도가 충돌합니다. / Speed conflict.".into());
        }
        let edge = q
            .cut_edge
            .as_deref()
            .or(old["cut_edge"].as_str())
            .unwrap_or("outer");
        let direction = q
            .direction
            .as_deref()
            .or(old["direction"].as_str())
            .unwrap_or("any");
        let mut resolved = slash::brief(
            &json!({"target":target,"min_speed_mps":speed,"cut_edge":edge,"direction":direction}),
        )?;
        if let Some(v) = &slash {
            let previous = slash::brief(v)?;
            if previous["min_speed_mps"].as_f64().map(|x| x as f32) == Some(speed as f32) {
                resolved["min_speed_mps"] = previous["min_speed_mps"].clone();
            }
            if previous.as_object().unwrap().iter().any(|(k, v)| match k.as_str() {
                "weapon" => q.weapon() != "two_hand",
                "hit_window" => *v != json!(q.hit_window),
                "grip_window" => *v != json!(q.grip_window),
                _ => resolved[k] != *v,
            }) {
                return Err("잠긴 검격 조건과 충돌합니다. / Existing slash conflict.".into());
            }
        }
        if q.weapon() == "two_hand" {
            resolved["weapon"] = json!("two_hand");
        }
        if let Some(w) = q.grip_window { resolved["grip_window"] = json!(w); }
        if let Some(w) = q.hit_window { resolved["hit_window"] = json!(w); }
        slash = Some(resolved);
    } else if slash.is_some() {
        return Err(
            "검격 클립에는 검격 스타일만 적용할 수 있습니다. / Slash action required.".into(),
        );
    }
    Ok(slash)
}

impl LayerStack {
    fn lock_state(&self) -> Value {
        json!({"request":self.motion_style.as_ref().map(|b| &b["request"]), "slash":self.slash_intent, "intent":self.production_intent})
    }

    pub fn retain_lock_history(&mut self, previous: &Self, label: &str, undo: bool, mcp: bool) {
        if previous.lock_history.len() > self.lock_history.len() {
            self.lock_history.clone_from(&previous.lock_history);
        }
        if matches!(label, "MCP lock_motion_style" | "MCP lock_slash" | "MCP submit_production_intent") {
            let action = if undo { "unlock" } else { "redo" };
            self.lock_history.push(json!({"event":action,"mcp":mcp,"before":previous.lock_state(),"after":self.lock_state()}));
        }
    }

    pub(super) fn record_lock(&mut self) {
        let event = if self.lock_history.is_empty() { "lock" } else { "relock" };
        self.lock_history.push(json!({"event":event,"after":self.lock_state()}));
    }

    pub(super) fn report_locks(&self, mut report: Value) -> Value {
        report["lock_history"] = json!(self.lock_history);
        let current = self.lock_state();
        let relaxed = (self.slash_intent.is_some() || self.motion_style.is_some())
            && self.lock_history.iter().any(|event| event["event"] == "unlock" && event["mcp"] == true
                && weaker(&event["before"], &current));
        report["relaxed_after_mcp_undo"] = json!(relaxed);
        if relaxed && report["issues"].is_array() {
            report["issues"].as_array_mut().unwrap().push(issue("relaxed_lock", "P1",
                "MCP에서 잠금을 되돌린 뒤 기준이 완화되거나 교체되었습니다. 원래 조건을 복원하거나 새 클립에서 시작하세요.", Value::Null));
            report["blocking_count"] = json!(report["blocking_count"].as_u64().unwrap_or_default()+1);
            if report["status"] != "unverified" { report["status"] = json!("blocked"); }
        }
        report
    }
}

// Compare resolved bands as well as explicit requirements. A different target
// or action cannot be proven stricter, so it requires a separate clip.
pub(super) fn weaker(old: &Value, new: &Value) -> bool {
    let lower = |a:&Value,b:&Value,key:&str| a[key].as_f64().unwrap_or(0.) > b[key].as_f64().unwrap_or(0.);
    for key in ["slash", "request"] {
        let (a, b) = (&old[key], &new[key]);
        if a["weapon"] == "two_hand" {
            // Narrowing contact timing can also shorten a required grip.
            let window = |v: &Value| v["grip_window"].as_array().or_else(|| v["hit_window"].as_array())
                .and_then(|w| Some([w.first()?.as_f64()?, w.get(1)?.as_f64()?]));
            if b["weapon"] != "two_hand"
                || (!a["grip_window"].is_null() && b["grip_window"].is_null())
                || (window(a).is_none() && window(b).is_some())
                || window(a).is_some_and(|x| window(b).is_none_or(|y| y[0] > x[0] || y[1] < x[1])) {
                return true;
            }
        }
    }
    let (a,b) = (&old["slash"], &new["slash"]);
    if !a.is_null() && ((!a["hit_window"].is_null() && (
        b["hit_window"][0].as_f64() < a["hit_window"][0].as_f64()
        || b["hit_window"][1].as_f64() > a["hit_window"][1].as_f64()
    )) || lower(a,b,"min_speed_mps") || a["target"] != b["target"]
        || a["cut_edge"] != b["cut_edge"] || (a["direction"] != "any" && a["direction"] != b["direction"])) {
        return true;
    }
    let (a,b) = (&old["request"], &new["request"]);
    if a.is_null() || a == b { return false; }
    let resolve = |lock: &Value| style::resolve_for(&lock["request"],
        lock["intent"]["form"]["attack_type"].as_str().unwrap_or("none"));
    let (Ok(before), Ok(after)) = (resolve(old), resolve(new)) else { return true };
    if style::policy::weaker(&old["request"],&new["request"]){return true}
    if (before.request.noble_walk() && !after.request.noble_walk())
        || (before.request.needs_crossing() && !after.request.needs_crossing())
        || (before.request.arm_posture == style::ArmPosture::Relaxed && before.request.arm_posture != after.request.arm_posture)
        || lower(a,b,"min_score") || lower(a,b,"min_speed_mps")
        || (a["loop_required"] == true && b["loop_required"] != true)
        || ["action","rig","duration_s","travel_m","travel_angle","event_s","ground_speed_mps",
            "ground_angle","floor_y","target","strike_bone","view"].iter().any(|&k| !a[k].is_null() && !production::alike(&a[k], &b[k]))
        || (before.request.weapon() != "auto" && before.request.weapon() != after.request.weapon())
        || before.request.hit_window.is_some_and(|x| after.request.hit_window.is_none_or(|y| y[0]<x[0] || y[1]>x[1])) {
        return true;
    }
    before.rules.iter().any(|(key,r)| after.rules.get(key).is_none_or(|v| {
        (r.required && !v.required) || v.weight < r.weight ||
        [(r.ideal,v.ideal),(r.allowed,v.allowed),(r.warning,v.warning),(r.limit,v.limit)]
            .iter().any(|(x,y)| y[0] < x[0] || y[1] > x[1])
    }))
}

impl AnimSession {
    pub(super) fn lock_motion_style(&mut self, input: &Value) -> Result<Value, String> {
        let mut input=style::policy::normalize(input)?;
        if let Some(st)=self.current_stack(){style::policy::bind(&mut input,st.duration(),st.fps())?;}
        self.lock_resolved_style(&input, style::resolve(&input)?)
    }

    pub(super) fn lock_resolved_style(&mut self, input: &Value, b: Brief) -> Result<Value, String> {
        let q = &b.request;
        if (q.has_action("slash") || matches!(q.action.as_str(), "thrust" | "guard") && !q.body_thrust())
            && self.model.as_ref().is_some_and(|m| motion_samples::review_rig(&m.skeleton).kind != "human") {
            return Err("검격·방어와 무기 찌르기는 현재 사람형의 손과 무기만 지원합니다. 다족형이 침이나 다리로 찌르면 rig에 multiped와 strike_bone을 적으세요. / Human rig required.".into());
        }
        if let Some(bone) = &q.strike_bone {
            let at = self.resolve_moving_point(&json!(bone))?.0;
            if q.body_thrust() && !self.model.as_ref().is_some_and(|m| motion_samples::can_sting(&m.skeleton, at)) {
                return Err(NO_STING.into());
            }
        }
        let st = self
            .current_stack()
            .ok_or("먼저 클립을 만드세요. / Create a clip first.")?;
        if st.motion_style.is_some() {
            return Err("이미 잠긴 스타일입니다. / Already locked.".into());
        }
        let slash = matching_slash(q, st.slash_intent.as_ref())?;
        let mut saved = serde_json::to_value(b).map_err(|e| e.to_string())?;
        // The frame solver uses f32, while timeline identity keeps the source seconds.
        if let Some(d)=input.get("duration_s"){saved["request"]["duration_s"]=d.clone()}
        // An omitted posture resolves to preserve but does not constrain the next draft.
        if input.get("arm_posture").is_none() {
            if let Some(request) = saved["request"].as_object_mut() {
                request.remove("arm_posture");
            }
        }
        self.record_history("MCP lock_motion_style");
        let st = self.current_stack_mut().unwrap();
        st.motion_style = Some(saved.clone());
        st.slash_intent = slash;
        st.record_lock();
        Ok(st.report_locks(json!({"status":"locked","style":saved,"slash":st.slash_intent})))
    }

    pub(super) fn motion_verdict(&mut self, finalize: bool, args: &Value) -> Result<Value, String> {
        let attacks=self.current_attack_evidence()?;
        self.motion_verdict_of(finalize, args, Scope::Motion,&attacks)
    }

    pub(super) fn motion_verdict_of(&mut self, finalize: bool, args: &Value, scope: Scope, attacks:&[Value]) -> Result<Value, String> {
        let result = self.evaluate_motion(finalize, args, scope,attacks)?;
        Ok(self.current_stack().unwrap().report_locks(result))
    }

    fn evaluate_motion(&mut self, finalize: bool, args: &Value, scope: Scope, attacks:&[Value]) -> Result<Value, String> {
        if !args.as_object().is_some_and(|x| x.is_empty()) {
            return Err(
                "검사 중에는 조건을 변경할 수 없습니다. / No overrides during review.".into(),
            );
        }
        let st = self
            .current_stack()
            .ok_or("활성 클립 없음 / No active clip")?;
        let d = st.duration();
        let fps = st.fps();
        let least = if scope == Scope::Still { 1. - 1e-3 } else { 4. };
        if !(1.0..=240.).contains(&fps) || !(least..=7200.).contains(&(d * fps as f64)) {
            return Ok(unable("4~7200 프레임, 1~240 fps 범위를 확인하세요."));
        }
        let explicit = st.explicit_move();
        let setup_loop = st.base.looping && st.production_intent.as_ref().is_some_and(|intent| {
            intent["form"]["attack_type"] == "setup" && intent["form"]["loop"] == true
        });
        let named = st.named_side_walk();
        let looping = st.base.looping;
        let slash = st.slash_intent.is_some();
        let style = match st.motion_style.as_ref() {
            Some(v) => {
                let kind = st.production_intent.as_ref()
                    .and_then(|intent| intent["form"]["attack_type"].as_str()).unwrap_or("none");
                let resolved=if v["version"]==1{
                    style::resolve_bands(&v["request"],Some(kind),false).map(|mut b|{
                        if b.request.needs_crossing() && !b.rules.get("width").is_some_and(|r|r.required){b.rules.remove("width");} b
                    })
                }else{style::resolve_for(&v["request"],kind)};
                let Ok(b) = resolved else {
                    return Ok(unable("저장된 스타일 조건이 잘못되었습니다."));
                };
                let Ok(saved) = serde_json::from_value::<Brief>(v.clone()) else {
                    return Ok(unable("저장된 스타일을 읽지 못했습니다."));
                };
                // A GUI lock may predate the form. Verify the complete old rule set, then score with b.
                let saved_rules = serde_json::to_value(&saved.rules).ok();
                let matches_lock = |brief: &Brief| serde_json::to_value(&brief.rules).ok() == saved_rules;
                if !matches!(saved.version,1|2)
                    || !(matches_lock(&b)
                        || style::resolve_bands(&v["request"], Some(kind), false).as_ref().is_ok_and(matches_lock)
                        || (matches!(kind, "ranged" | "special") && style::resolve(&v["request"]).as_ref().is_ok_and(matches_lock))
                        || [false, true].into_iter().any(|legacy|
                            style::resolve_bands(&v["request"], None, legacy).as_ref().is_ok_and(matches_lock)))
                    || slash != (kind == "slash" || b.request.has_action("slash"))
                    || matching_slash(&b.request, st.slash_intent.as_ref()).is_err()
                {
                    return Ok(unable("저장된 스타일과 판정 규칙이 충돌합니다."));
                }
                Some(b)
            }
            None if slash => None,
            None => return Ok(unable("먼저 동작 스타일을 잠그세요. / Lock a style first.")),
        };
        let mut fallback: Request =
            serde_json::from_value(json!({"preset":"knight","action":"slash"})).unwrap();
        if let (None, Some(intent)) = (&style, &st.slash_intent) {
            let Ok(locked) = slash::brief(intent) else {
                return Ok(unable("저장된 검격 조건을 확인하세요."));
            };
            fallback.weapon = locked["weapon"].as_str().map(str::to_owned);
            fallback.grip_window = serde_json::from_value(locked["grip_window"].clone()).ok();
            fallback.hit_window = serde_json::from_value(locked["hit_window"].clone()).ok();
        }
        let q = style.as_ref().map(|b| &b.request).unwrap_or(&fallback);
        if q.grip_required().is_some_and(|w| w[1] > d as f32 + 1e-6) {
            return Ok(unable("양손 필수 구간이 클립의 길이를 넘습니다."));
        }
        let mut base = if slash {
            let mut validation = self.validate_slash("validate_slash", &json!({}))?;
            // Preserve the slash result before adding unrelated motion issues.
            validation["validate_slash"] = json!({"status":validation["status"],"blocking_count":validation["blocking_count"],"issues":validation["issues"]});
            validation
        } else {
            self.motion_warnings()
        };
        let sting = q.body_thrust();
        if sting && !q.strike_bone.as_deref().and_then(|b| self.resolve_bone(&json!(b)).ok())
            .is_some_and(|b| self.model.as_ref().is_some_and(|m| motion_samples::can_sting(&m.skeleton, b))) {
            return Ok(unable(NO_STING));
        }
        let thrust = q.action == "thrust" && !sting;
        if thrust {
            let review = crate::attack::review(
                self,
                &json!({"kind":"thrust","hit_time":d/2.,"start_time":0.,"end_time":d,"slash_full_contact":true,"target":q.target}),
            );
            match review {
                Ok(v) => {
                    base["contact"] = v["surface_contact"].clone();
                    base["speed_mps"] = base["contact"]["first_speed_m_s"].clone();
                }
                Err(err) => return Ok(unable(&err)),
            }
        }
        let strike = matches!(q.action.as_str(),"strike"|"kick"|"bite") || sting;
        if strike {
            match self.strike_contact(q.strike_bone.as_deref().unwrap_or_default(), &json!(q.target), None) {
                Ok(v) => {
                    base["speed_mps"] = v["first_speed_m_s"].clone();
                    base["contact"] = v;
                }
                Err(err) => return Ok(unable(&err)),
            }
        }
        let impact = base["contact"]["first_s"].as_f64().map(|v| v as f32);
        let mut m = match self.motion_samples(q, impact, true) {
            Ok(m) => m,
            Err(err) => {
                base["status"] = json!("unverified");
                base["issues"].as_array_mut().unwrap().push(issue(
                    "measurement",
                    "UNVERIFIED",
                    &err,
                    Value::Null,
                ));
                base["blocking_count"] =
                    json!(base["blocking_count"].as_u64().unwrap_or_default() + 1);
                return Ok(base);
            }
        };
        let mut e = Evaluation {
            issues: base["issues"].as_array().cloned().unwrap_or_default(),
            ..Default::default()
        };
        let lateral = lateral_walk(&m,q,named,looping || q.loop_required == Some(true));
        let treadmill = setup_loop && !m.animal && !m.frames.is_empty() && m.frames.iter().all(|x| {
            flat_delta(x.hip - m.frames[0].hip).length() < 0.10
                && flat_delta(x.root - m.frames[0].root).length() < 0.10
        });
        if !m.animal {
            let range = motion_range(&m, if lateral { "side_step" } else { &q.action }, &mut e.issues);
            if !range.is_null() { base["motion_range"] = range; }
            if (q.gait() || lateral || !matches!(q.action.as_str(),"idle"|"guard")) && m.frames[0].side.iter().any(|x|x.sole.is_none()) {
                e.issues.push(issue("sole_skin","UNVERIFIED","양쪽 발 스킨을 확인하세요.",Value::Null));
            }
            if lateral || matches!(q.action.as_str(),"run"|"sprint") {
                base["cycles"] = gait_cycles(&m,matches!(q.action.as_str(),"run"|"sprint"),lateral,looping,&mut e.issues);
            }
            if !q.gait() {
                frozen(&m.frames,&mut e.issues);
                let moving = m.frames.iter().any(|x| flat_delta(x.hip-m.frames[0].hip).length().max(flat_delta(x.root-m.frames[0].root).length()) >= 0.1);
                if explicit || q.action != "death" {
                    if moving && m.frames[0].side.iter().any(|x| x.ball.is_none() || x.sole.is_none()) {
                        e.issues.push(issue("foot_contact","UNVERIFIED","발볼 본과 발 스킨을 확인하세요.",Value::Null));
                    }
                    if treadmill {
                        let (slip, fast) = treadmill_slip(&m.frames, m.ground_velocity);
                        base["planted_slip"] = json!({"worst_stance_median":slip,"ground_speed_mps":q.ground_speed_mps,"fast_s":fast});
                        if fast >= 0.09999 && slip.is_some_and(|v| v <= 1.) {
                            e.issues.push(issue("planted_drift", "P1",
                                "지면 속도를 반영한 뒤에도 지지발이 0.1초 이상 계속 밀립니다.",
                                json!({"fast_s":fast,"limit_cm_30fps":2.})));
                        }
                        e.check("balance", "planted_slip_cm_30fps", slip,
                            [0., planted_slip_limit_cm(q, &m, false)], "P1",
                            "제자리 돌진의 지지발 속도와 방향을 ground_speed_mps, ground_angle에 맞추세요.");
                    } else {
                        if q.action == "dodge" {
                            skate_contact(&m.frames, true, &mut e.issues);
                        } else {
                            skate(&m.frames, &mut e.issues);
                        }
                    }
                    base["propulsion"] = propulsion(&m.frames, explicit || q.action == "jump", matches!(q.action.as_str(), "hit" | "dodge"), &mut e.issues);
                }
                if matches!(q.action.as_str(),"strike"|"slash"|"thrust"|"kick"|"bite") || self.current_stack().and_then(|s|s.production_intent.as_ref()).is_some_and(|v|v["form"]["hits"].is_array()) {
                    let path:Vec<_>=m.frames.iter().map(|x|(x.t,x.pose_deg)).collect();
                    for (n, intended, actual) in self.blow_times(q,impact)? {
                        let hold = attacks.iter().find(|r| r["check"] == "hit_contact" && r["hit"] == n
                            && r["measured"]["hitstop_hold"] == true)
                            .and_then(|r| {
                                let v = &r["measured"];
                                Some((v["hold_start_s"].as_f64()? as f32, v["hold_end_s"].as_f64()? as f32))
                            });
                        if let Some(mut data)=crate::dynamics::timing_defects(&path,actual,hold) {
                            data["hit"]=json!(n);
                            data["intended_s"]=json!(intended);
                            e.issues.push(issue("hit_timing","P1","이 타격의 예비 동작·가속·여운 중 두 가지 이상이 부족합니다.",data));
                        }
                    }
                }
            }
            if !m.armless && !matches!(q.action.as_str(),"idle"|"death") {
                for j in 0..2 {
                    let arm:Vec<_>=m.frames.iter().filter_map(|x| Some((x.t,x.side[j].arm,x.chest,x.side[j].clavicle?))).collect();
                    if let Some(mut data)=crate::upper_body::isolated_arm(&arm) {
                        data["side"]=json!((["left","right"][j]));
                        e.issues.push(issue("isolated_arm","P1","몸통과 쇄골은 굳고 상박만 일정한 속도로 돕니다.",data));
                    }
                }
            }
        }
        if q.gait() {
            if !m.animal && m.surface.is_none() {
                e.issues.push(issue("surface_unmeasured", "P2", "표면 겹침 미측정. 팔다리와 연결된 메시를 확인하세요.", Value::Null));
            }
            for hit in m.surface.iter().flatten() {
                e.issues.push(issue("mesh_overlap", "P2",
                    &format!("{}·{} 표면이 {:.2}cm 겹칩니다. 두 부위의 움직임을 확인하세요.",
                        hit["parts_ko"][0].as_str().unwrap_or_default(), hit["parts_ko"][1].as_str().unwrap_or_default(), hit["depth_cm"].as_f64().unwrap_or_default()), hit.clone()));
            }
            base["surface_overlaps"] = json!(m.surface);
            let mut arms = json!({"intent":q.arm_posture});
            for (side, key, label) in [("left","raised_left","왼손"),("right","raised_right","오른손")] {
                let pct = m.mean(key);
                arms[side] = json!(pct);
                if q.arm_posture == style::ArmPosture::Relaxed && pct.is_some_and(|x| x > 60.) {
                    e.issues.push(issue("arm_posture", "P2", &format!("{label}을 높이 든 시간이 60%를 넘습니다. 팔을 편하게 내려 보세요."),
                        json!({"side":side,"raised_pct":pct,"limit":60.})));
                }
            }
            base["free_arm_raised_pct"] = arms;
            for (j, side) in ["left","right"].iter().enumerate() {
                let events = knee_events(&m.knees[j], fps, q.loop_required == Some(true) || self.current_stack().unwrap().base.looping, m.duration);
                let name = if j == 0 { "왼쪽" } else { "오른쪽" };
                if let Some(peak) = events.iter().rev().max_by_key(|v| (v["rapid"] == true, (v["speed_deg_s"].as_f64().unwrap_or_default()*100.) as i64)) {
                    let mut data = peak.clone();
                    data["side"] = json!(side);
                    let rapid = data["rapid"] == true;
                    e.issues.push(issue(if rapid {"knee_pop"} else {"knee_lock"}, if rapid {"P1"} else {"P2"},
                        &format!("{name} 무릎이 {:.1}도까지 펴져 잠깁니다(초당 {:.0}도). 발 고정 위치와 골반 높이를 확인하세요.",
                            data["bend_deg"].as_f64().unwrap_or_default(), data["speed_deg_s"].as_f64().unwrap_or_default()), data));
                }
                if !m.knees[j].is_empty() {
                    base["knees"][*side] = json!({"events":events,
                        "min_bend_deg":m.knees[j].iter().map(|p|p.0).reduce(f32::min),
                        "max_reach_ratio":m.knees[j].iter().map(|p|p.1).reduce(f32::max)});
                }
            }
        }
        if m.max("secondary_grip").is_some_and(|x| x > crate::upper_body::GRIP_DRIFT_CM) {
            e.issues.push(issue("two_hand_drift", "P0", "보조 손이 잡은 자리에서 미끄러집니다.",
                json!({"value":m.max("secondary_grip"),"limit":crate::upper_body::GRIP_DRIFT_CM})));
        }
        let c = &base["contact"];
        let dy = &base["dynamics"];
        if !m.animal {
            e.source("body", "joint_limits", |x| {
                x.starts_with("body.") || x == "check_body_limits"
            });
        }
        if !m.animal && !m.armless {
            e.source("delivery", "upper_body", |x| {
                matches!(
                    x,
                    "analyze_upper_body"
                        | "arm_torso_clip"
                        | "two_hand_drift"
                        | "wrist_twist_overload"
                        | "clavicle_frozen"
                        | "shoulder_internal_twist"
                        | "wrist_roll"
                        | "rapid_joint_turn"
                )
            });
        }
        e.source("continuity", "rotation", |x| {
            x.ends_with("_warnings") || x == "analyze_dynamics"
        });
        if slash {
            e.source("intent", "slash_contact", |x| {
                matches!(
                    x,
                    "intent"
                        | "surface"
                        | "weapon"
                        | "attack"
                        | "miss"
                        | "start_overlap"
                        | "cut_edge"
                        | "edge_error_deg"
                        | "position_along_shaft"
                        | "first_speed_m_s"
                        | "closing_speed_m_s"
                        | "sustained_m_s"
                        | "follow_m"
                        | "direction"
                        | "grip_m"
                        | "prop_below_floor"
                )
            });
        }
        if thrust {
            e.check(
                "intent",
                "tip",
                c["first_part"]
                    .as_str()
                    .map(|x| {
                        if x == "tip"
                            && c["position_along_shaft"].as_f64().is_some_and(|k| k >= 0.9)
                            && c["touching_at_start"] == false
                        {
                            1.
                        } else {
                            0.
                        }
                    })
                    .or_else(|| (c["any"] == false).then_some(0.)),
                [1., 1.],
                "P1",
                "검 끝이 목표에 먼저 닿아야 합니다.",
            );
            e.check(
                "intent",
                "thrust_speed",
                c["first_speed_m_s"].as_f64().map(|x| x as f32),
                [q.min_speed_mps.unwrap_or(0.1), 10000.],
                "P1",
                "찌르기 접촉 속도를 확인하세요.",
            );
            e.check(
                "intent",
                "thrust_forward",
                c["direction_ruf"][2].as_f64().map(|x| x as f32),
                [0.5, 1.],
                "P1",
                "목표를 향해 뻗는지 확인하세요.",
            );
        }
        if strike {
            let number = |key: &str| c[key].as_f64().map(|x| x as f32);
            e.check("intent", "strike_gap_m", number("min_gap_m"), [0., 0.001], "P0",
                "때리는 부위가 목표에 닿지 않습니다. 디딤 거리와 부위의 경로를 확인하세요.");
            if c["any"] == true {
                e.check("intent", "strike_start_overlap", Some(u8::from(c["touching_at_start"] == true) as f32), [0., 0.], "P0",
                    "시작할 때 이미 목표에 닿아 있습니다.");
                e.check("intent", "strike_speed", number("first_speed_m_s"),
                    [q.min_speed_mps.unwrap_or(if sting { production::MIN_THRUST_MPS } else { production::MIN_STRIKE_MPS }), 10000.], "P1", "닿는 순간의 속도가 부족합니다.");
                if sting {
                    e.check("intent", "tip", number("tip_along"), [production::MIN_TIP_ALONG, 10.], "P1", "찌르는 끝이 목표에 먼저 닿아야 합니다.");
                    e.check("intent", "thrust_forward", c["direction_ruf"][2].as_f64().map(|x| x as f32), [0.5, 1.001], "P1", "목표를 향해 뻗는지 확인하세요.");
                }
                e.check("intent", "strike_closing_m_s", number("closing_speed_m_s"), [0.01, 10000.], "P1",
                    "닿는 순간 목표 쪽으로 움직이지 않습니다.");
                if let Some(w) = q.hit_window {
                    e.check("timing", "hit_window", impact, w, "P1", "첫 접촉 시각이 지정 구간 안에 있어야 합니다.");
                }
            }
        }
        if slash || thrust {
            let f = m.frames.partition_point(|f| f.t <= impact.unwrap_or_default()).saturating_sub(1);
            if let Some(v) = c["speed_fraction_first"].as_f64() {
                m.push("contact_ratio", f, v as f32 * 100.);
            }
            if let Some(v) = dy["pelvis_lead_frames"].as_f64() {
                m.push("lead_ms", f, v as f32 * 1000. / 30.);
            }
            if let Some(w) = q.hit_window {
                e.check(
                    "timing",
                    "hit_window",
                    impact,
                    w,
                    "P1",
                    "첫 접촉 시각이 지정 구간 안에 있어야 합니다.",
                );
            }
        }
        e.check(
            "body",
            "rig",
            Some(
                if q.review_family() == m.rig
                    && match q.review_family() {
                        "flying" | "nonhuman" => m.limbs == 0,
                        "multiped" => m.limbs > 4,
                        "quadruped" => m.limbs == 4,
                        _ => m.limbs >= 2,
                    }
                {
                    1.
                } else {
                    0.
                },
            ),
            [1., 1.],
            "UNVERIFIED",
            &format!(
                "요청한 신체 유형 {} · 감지 {} · 지지 다리 {}개. 유형과 다리를 확인하세요.",
                q.rig.as_deref().unwrap_or("human"),
                m.rig,
                m.limbs
            ),
        );
        e.check(
            "body",
            "limb_length_pct",
            m.max("stretch"),
            [0., 3.],
            "P0",
            "팔다리 길이가 기준 자세에서 3% 넘게 변했습니다.",
        );
        if !q.footless() || m.rows.contains_key("penetration") {
            e.check(
                "body",
                "penetration_cm",
                m.max("penetration"),
                [0., 8.],
                "P0",
                "신체 캡슐이 깊게 겹칩니다. 해당 관절과 충돌 캡슐을 확인하세요.",
            );
        }
        e.check(
            "balance",
            "floor_cm",
            m.max("floor"),
            [0., 5.],
            "P0",
            "발바닥이 바닥을 깊게 뚫습니다. 바닥 높이를 확인하세요.",
        );
        if m.max("sole_depth").is_some_and(|d| d > 5.) && m.max("floor").is_some_and(|d| d <= 5.) {
            e.issues.push(issue("sole_edge", "P2", "발 가장자리의 스킨과 발목·발볼 높이를 대조하세요.",
                json!({"skin_cm":m.max("sole_depth"),"hull_cm":m.max("hull_depth"),"confirmed_cm":m.max("floor")})));
        }
        for (key, label) in [
            ("isolated_spikes", "한 프레임 튐"),
            ("subframe_spikes", "프레임 사이 튐"),
            ("one_way_snaps", "갑작스러운 위치 이동"),
        ] {
            let v = dy[format!("{key}_count")].as_u64().map(|n| n as f32);
            let advisory = key != "one_way_snaps" && v.is_some_and(|n| n > 0.)
                && dy[format!("{key}_hard")].as_u64() == Some(0);
            e.check("continuity", key, v, [0., 0.], if advisory { "P2" } else { "P1" }, label);
            if let Some(last) = e.issues.last_mut().filter(|x| x["code"] == key) {
                last["data"]["examples"] = dy[key].clone();
                last["data"]["frame"] = dy[key][0]["frame"].clone();
            }
        }
        if !m.embedded_weapons.is_empty() {
            e.check(
                "body",
                "embedded_weapon_floor_cm",
                m.max("embedded_weapon_floor"),
                [0., 5.],
                "P1",
                "모델에 포함된 무기가 지면을 관통합니다. 무기와 팔의 자세를 확인하세요.",
            );
        }
        let armed = m.weapon.is_some();
        if q.weapon() != "auto" || slash || thrust {
            let ok = match q.weapon() {
                "none" => !armed,
                "dual" => !m.frames.is_empty() && m.frames.iter().all(|f|f.side.iter().all(|s|s.occupied)),
                "left" => m.weapon == Some("left"),
                "right" | "greatsword" => m.weapon == Some("right"),
                _ => armed,
            };
            e.check(
                "intent",
                "hand",
                Some(u8::from(ok) as f32),
                [1., 1.],
                "P1",
                "무기와 지정한 손의 부착 상태를 확인하세요.",
            );
        }
        if !m.prop_indices.is_empty() {
            if !slash || m.prop_indices.len() > 1 {
                e.check(
                    "delivery",
                    "grip_cm",
                    m.max("grip"),
                    [0., 1.],
                    "P1",
                    "무기의 손잡이 위치가 손에서 벗어납니다.",
                );
            }
            e.check(
                "body",
                "weapon_body_cm",
                m.max("weapon_body"),
                [0., 6.],
                "P0",
                "무기 중심선이 몸통·머리·다리 캡슐을 통과합니다.",
            );
            e.check(
                "body",
                "weapon_floor_cm",
                m.max("weapon_floor"),
                [0., 5.],
                "P1",
                "무기 끝이 지면을 관통합니다.",
            );
        }
        if q.weapon() == "two_hand" && q.grip_required().is_none()
            && matches!(q.action.as_str(), "slash" | "thrust" | "guard") && m.offhand_observed
        {
            // Only consecutive samples after release-ramp trimming count.
            let longest = m.rows.get("secondary_grip").and_then(|rows| {
                rows.chunk_by(|a, b| b.0 == a.0 + 1).map(|run| run.len()).max()
            }).unwrap_or(0);
            let frames = m.frames.len() as f32;
            let minimum = if d < 0.1 { frames } else { (fps / 10.).ceil() };
            e.check(
                "delivery",
                "grip_hold_frames",
                Some(longest as f32),
                [minimum, frames],
                "P1",
                "양손으로 잡은 구간이 없습니다. 0.1초 이상, 더 짧은 동작은 처음부터 끝까지 잡아야 합니다.",
            );
        }
        if q.weapon() == "two_hand" && (q.grip_required().is_some()
            || m.rows.contains_key("secondary_distance") || !m.offhand_observed)
        {
            e.check(
                "delivery",
                "secondary_distance_cm",
                m.max("secondary_distance"),
                [0., crate::upper_body::OFFHAND_LIMIT_CM],
                "P1",
                "보조 손이 자루 근처에 있어야 합니다.",
            );
            if m.rows.contains_key("secondary_grip") {
                e.check(
                    "delivery",
                    "secondary_grip_cm",
                    m.max("secondary_grip"),
                    [0., 3.],
                    "P1",
                    "보조 손이 이 구간에서 잡은 위치를 벗어납니다.",
                );
            }
        }
        let carries_travel = carries_travel(q, &m);
        let airborne = airborne(q, &m, scope);
        // Flying rigs are exempt. Airborne winged motion, legless rigs and
        // still/accessory clips have a separate full-surface production check.
        if scope == Scope::Motion && !airborne && !q.footless()
            && !m.auxiliary_bones.is_empty()
        {
            e.check("balance", "auxiliary_floor_cm", m.max("auxiliary_floor"), [0., motion_samples::AUXILIARY_FLOOR_CM], "P0",
                "망토나 부수 본에 연결된 표면이 바닥을 뚫습니다. 해당 프레임에서 천과 장식을 확인하세요.");
        }
        if airborne {
            e.flight_checks(q, &m, carries_travel);
        }
        if !airborne && !treadmill && !q.footless() && !q.gait() && matches!(q.action.as_str(), "idle" | "guard") {
            e.check(
                "balance",
                "balance_pct",
                m.mean("balanced"),
                [80., 100.],
                "P2",
                "지지 영역과 무게중심을 확인하세요.",
            );
            e.check(
                "balance",
                "slip_cm_30fps",
                m.max("slide"),
                [0., 2.],
                "P1",
                "지지발의 미끄러짐을 확인하세요.",
            );
            e.check(
                "intent",
                "support_pct",
                m.mean("grounded"),
                [95., 100.],
                "P1",
                "지지발이 지면에 닿아야 합니다.",
            );
        }
        if let Some(event) = q.event_s.filter(|_|q.action=="hit") {
            e.check(
                "timing",
                "impact_event",
                Some(event as f32),
                [0., d as f32],
                "P1",
                "충격 시각이 클립 범위 밖입니다.",
            );
            e.check(
                "timing",
                "response_delay_s",
                m.max("response_s"),
                [-0.5 / fps, 0.30],
                "P1",
                "충격 전 반동 또는 늦은 반응입니다. 골반과 가슴의 첫 움직임을 확인하세요.",
            );
        }
        let mut slide_report = Value::Null;
        if q.gait() && !airborne {
            let unknown_speed = q.ground_speed_mps.is_none() && !carries_travel;
            let mut samples: Vec<_> = m.rows.get("slide").into_iter().flatten()
                .filter(|_| !unknown_speed)
                .map(|x| x.1)
                .collect();
            samples.sort_by(f32::total_cmp);
            let median = match samples.len() {
                0 => None,
                n => Some((samples[(n - 1) / 2] + samples[n / 2]) * 0.5),
            };
            slide_report = json!({
                "samples": samples.len(), "median": median,
                "p75": samples.get(samples.len() * 3 / 4), "peak": samples.last(),
                "carries_travel": carries_travel
            });
            e.check(
                "balance",
                "planted_slip_cm_30fps",
                median,
                [0., planted_slip_limit_cm(q, &m, carries_travel)],
                "P1",
                if unknown_speed {
                    "제자리 보행의 지면 속도를 입력해야 발 미끄러짐을 측정할 수 있습니다."
                } else {
                    "디딘 발이 미끄러지거나 지지 구간을 측정하지 못했습니다."
                },
            );
            e.check(
                "intent",
                "steps",
                Some(m.steps.len() as f32),
                [1., 7201.],
                "P1",
                "발을 떼었다가 다시 딛는 시점이 없습니다.",
            );
            e.check(
                "balance",
                "support_pct",
                m.mean("grounded"),
                [if matches!(q.action.as_str(),"run"|"sprint") { 10. } else { 85. }, 100.],
                "P1",
                "보행의 지지 구간이 부족합니다.",
            );

        }
        if scope == Scope::Motion && q.action != "idle" && q.action != "guard" {
            e.check(
                "delivery",
                "joint_participation_pct",
                m.max("participation"),
                [if q.gait() { 30. } else { 10. }, 100.],
                "P2",
                "팔다리 주요 관절의 움직임이 부족합니다.",
            );
            // This reads limbs only, and a bite moves none. A strike has to prove its speed below, and a flight its wings.
            if !strike && !airborne {
                e.check(
                    "intent",
                    "motion",
                    m.max("joint_motion"),
                    [1., 180.1],
                    "P1",
                    "동작이 정지 자세와 같습니다.",
                );
            }
        }
        match q.action.as_str() {
            _ if scope != Scope::Motion => {}
            "jump" => {
                let rows = &m.rows["grounded"];
                let jump =
                    rows[0].1 > 0. && rows.last().unwrap().1 > 0. && m.rows.contains_key("flight");
                e.check(
                    "intent",
                    "takeoff_landing",
                    Some(jump as u8 as f32),
                    [1., 1.],
                    "P1",
                    "도약 전 지지, 체공, 착지 순서를 확인하세요.",
                );
            }
            "death" => e.check(
                "intent",
                "fall_pct",
                m.max("drop"),
                [10., 150.],
                "P1",
                "쓰러진 뒤 골반 높이를 확인하세요.",
            ),
            "dodge" => e.check(
                "intent",
                "displace_m",
                m.max("travel"),
                [0.1, 10000.],
                "P1",
                "회피 이동 거리를 확인하세요.",
            ),
            "guard" => e.check(
                "intent",
                "front_guard_pct",
                m.mean("guard"),
                [50., 100.],
                "P1",
                "정면 방어에서 한 손 이상이 골반 앞과 위를 막는지 확인하세요.",
            ),
            "gesture" if m.armless => e.check(
                "intent",
                "body_speed",
                m.max("peak_speed"),
                [0.05, 10000.],
                "P1",
                "손이 없는 몸이라 몸 전체를 봤지만 움직이는 곳이 없습니다.",
            ),
            "gesture" if !m.animal => e.check(
                "intent",
                "hand_motion_pct",
                m.max("gesture"),
                [1., 500.],
                "P1",
                "손이 몸통에 대해 움직이는지 확인하세요.",
            ),
            "hit" => e.check(
                "intent",
                "reaction_speed",
                m.max("peak_speed"),
                [0.05, 10000.],
                "P1",
                "충격 반응의 움직임을 확인하세요.",
            ),
            _ => {}
        }
        if let Some(v) = q.duration_s {
            e.check(
                "game",
                "duration_s",
                Some(d as f32),
                [v - 0.5 / fps, v + 0.5 / fps],
                "P1",
                "재생 길이가 지정값과 다릅니다.",
            );
        }
        if let Some(v) = q.travel_m {
            e.check(
                "game",
                "travel_m",
                m.max("travel"),
                [v - 0.05, v + 0.05],
                "P1",
                "골반의 수평 이동 거리를 확인하세요.",
            );
        }
        if let Some(v) = q.travel_angle {
            e.check(
                "game",
                "direction_error",
                m.max("travel_angle")
                    .map(|x| ((x - v + 180.).rem_euclid(360.) - 180.).abs()),
                [0., 15.],
                "P1",
                "이동 방향을 확인하세요.",
            );
        }
        if q.loop_required == Some(true) {
            let lp = if carries_travel {
                let report = crate::cleanup::travel_loop(&self.model.as_ref().unwrap().skeleton, self.current_stack().unwrap());
                json!({"max_pos_diff_m":report.max_pos_diff_m,"max_rot_diff_deg":report.max_rot_diff_deg})
            } else {
                self.run_tool("check_loop", &json!({}))?
            };
            for (key, limit) in [("max_pos_diff_m", 0.01), ("max_rot_diff_deg", 2.)] {
                e.check(
                    "game",
                    key,
                    lp[key].as_f64().map(|x| x as f32),
                    [0., limit],
                    "P1",
                    "반복 동작의 시작과 끝을 맞추세요.",
                );
            }
        }
        e.check(
            "game",
            "frame_alignment",
            Some(((d * fps as f64).round() - d * fps as f64).abs() as f32),
            [0., 0.05],
            "P3",
            "클립 길이가 프레임 사이에서 끝납니다.",
        );
        if slash || thrust {
            e.check(
                "timing",
                "pre_hit_dips",
                dy["pre_hit_speed_dips"].as_array().map(|a| a.len() as f32),
                [0., 0.],
                "P2",
                "타격 직전 속도가 떨어집니다.",
            );
        } else if !q.gait() && scope == Scope::Motion {
            e.check(
                "timing",
                "accel_pct",
                m.max("accel_pct"),
                [
                    0.,
                    if matches!(q.action.as_str(), "idle" | "guard") {
                        100.
                    } else {
                        85.
                    },
                ],
                "P2",
                "동작이 가장 빨라지기까지 걸리는 시간을 확인하세요.",
            );
        }
        e.check(
            "readability",
            "visible_pct",
            m.mean("visible"),
            [45., 100.],
            "P2",
            "선택한 카메라에서 무기 또는 주 동작 부위의 가림을 확인하세요.",
        );
        if let Some(b) = &style {
            base["policy13"]=segments::evaluate(b,&m,&mut e,attacks);
            if lateral && b.rules.get("width").is_some_and(|r|!r.required) {
                let mut side = b.clone();
                side.rules.remove("width");
                e.styles(&side, &m, scope, airborne);
            } else {
                e.styles(b, &m, scope, airborne);
            }
        }
        if scope == Scope::Motion
            && !slash
            && !thrust
            && !q.gait()
            && matches!(q.action.as_str(), "hit" | "guard" | "gesture")
        {
            e.check(
                "delivery",
                "upper_motion",
                m.max("gesture"),
                [if q.action == "guard" { 0. } else { 0.5 }, 300.],
                "P2",
                "팔과 골반의 상대 이동을 확인하세요.",
            );
        }
        // Use the same travel decision for the diagnostic and the blocking check.
        let genre = match q.action.as_str() {
            _ if m.rig == "quadruped" => Some(MotionGenre::Quadruped),
            _ if m.animal => None,
            "walk" | "run" | "side_step" => Some(MotionGenre::Locomotion),
            "idle" => Some(MotionGenre::IdleActing),
            "hit" => Some(MotionGenre::HitReaction),
            _ => None,
        };
        if let Some(kind) = genre {
            let report = crate::style_ai::score_motion_genre_with_travel(
                &self.model.as_ref().unwrap().skeleton, self.current_stack().unwrap(), kind, carries_travel,
            );
            if let Ok(raw) = serde_json::to_value(report) {
                for metric in raw["metrics"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|x| x["score"].as_f64().is_some_and(|x| x < 50.))
                {
                    e.issues.push(issue(
                        "genre",
                        "P3",
                        &format!(
                            "{} · {}",
                            metric["name"].as_str().unwrap_or(kind.label_ko()),
                            metric["note"].as_str().unwrap_or_default()
                        ),
                        metric.clone(),
                    ));
                }
                base["genre_report"] = raw;
            }
        }
        for issue in &mut e.issues {
            let sample = match issue["code"].as_str().unwrap_or_default() {
                "two_hand_drift" => "secondary_grip",
                "slip_cm_30fps" | "planted_slip_cm_30fps" => "slide",
                "limb_length_pct" => "stretch",
                "joint_participation_pct" => "participation",
                "hand_motion_pct" => "gesture",
                "reaction_speed" => "peak_speed",
                "motion" => "joint_motion",
                "displace_m" | "travel_m" => "travel",
                "direction_error" => "travel_angle",
                "response_delay_s" => "response_s",
                "fall_pct" => "drop",
                "accel_pct" => "accel_pct",
                code if code.ends_with("_cm") => code.trim_end_matches("_cm"),
                _ => continue,
            };
            if issue["data"]["value"].is_number() {
                if let Some((idx, &(frame, _))) = m.rows.get(sample).and_then(|rows|
                    rows.iter().enumerate().max_by(|(i,a),(j,b)| a.1.total_cmp(&b.1).then(j.cmp(i)))) {
                    if matches!(sample, "weapon_body" | "weapon_floor" | "grip") && !m.prop_indices.is_empty() {
                        issue["data"]["prop_index"] = json!(m.prop_indices[idx % m.prop_indices.len()]);
                    } else if sample == "auxiliary_floor" && !m.auxiliary_bones.is_empty() {
                        issue["data"]["bone"] = m.auxiliary_bones[idx % m.auxiliary_bones.len()]["bone"].clone();
                    } else if sample == "embedded_weapon_floor" && !m.embedded_weapons.is_empty() {
                        issue["data"]["bone"] = m.embedded_weapons[idx % m.embedded_weapons.len()]["bone"].clone();
                    }
                    issue["data"]["frame"] = json!(frame);
                    issue["data"]["time_s"] = json!(m.frames.get(frame).map_or(m.duration, |f| f.t));
                }
            }
        }
        if q.gait() { base["planted_slip"] = slide_report; }
        if q.weapon() == "two_hand" {
            base["grip"] = json!({"required_window":q.grip_required(),
                "checked_frames":m.rows.get("secondary_grip").map_or(0, Vec::len),
                "observed":m.offhand_observed});
        }
        base["style"] = json!(style);
        base["visibility"] = m.visibility.take();
        if airborne {
            base["flight"] = json!({"min_clearance_pct":m.min("clearance"),"wing_beat_deg":m.min("wing_beat")});
        }
        base["measurements"] = json!({"auxiliary_bones":m.auxiliary_bones,"sole_depth_cm":m.max("sole_depth"),"hull_depth_cm":m.max("hull_depth"),"checked_props":m.prop_indices,"embedded_weapons":m.embedded_weapons,"detected_rig":m.rig,"height_m":m.height,"feet":m.limbs,"steps":m.steps,"weapon_hand":m.weapon,"collision_peak":m.collision,"fps":fps,"duration_s":d,"peak_time_s":m.max("peak_time"),"peak_speed":m.max("peak_speed"),"double_support_pct":m.mean("double_support")});
        Ok(e.finish(base, finalize, q.min_score))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn audit_time_outside_seconds_share_the_last_partial_interval() {
        let rule = &noble().rules["support_knee"];
        let mut frames = test_grid(60., 60);
        frames.push(Frame { t: 1.005, ..Default::default() });
        for (index, expected) in [(60, 0.5 / 60. + 0.0025), (61, 0.0025)] {
            let result = style_result(rule, &[(index, 35.)], &frames);
            assert!((result["outside_s"].as_f64().unwrap() - expected).abs() < 1e-6);
        }
    }

    pub(super) fn test_grid(fps: f32, intervals: usize) -> Vec<Frame> {
        (0..=intervals).map(|i| Frame { t: i as f32 / fps, ..Default::default() }).collect()
    }

    #[test]
    fn audit_time_short_tail_is_not_a_full_knee_history_interval() {
        // At 38 ms the 33 ms history reaches back to 5 ms, not to 33 ms.
        let events = knee_events(&[(45., 0.9), (5., 0.99), (1., 1.)], 30., false, 1. / 30. + 0.005);
        assert_eq!(events[0]["frame"], 2);
        assert!((events[0]["speed_deg_s"].as_f64().unwrap() - 1140.).abs() < 0.01);
    }

    #[test]
    fn knee_history_uses_seconds_and_wraps_only_loops() {
        let knee_events = |samples: &[(f32, f32)], fps: f32, looping| {
            super::knee_events(samples, fps, looping, samples.len().saturating_sub(1) as f32 / fps)
        };
        for fps in [30.,60.,120.] {
            let n = fps as usize;
            let span = n / 30;
            let flat = vec![(2.,1.);span+1];
            assert!(knee_events(&flat[..span],fps,false).is_empty());
            let locks = knee_events(&flat,fps,false);
            assert_eq!(locks.len(),1);
            assert_eq!(locks[0]["frame"],span);
            assert_eq!(locks[0]["sustained"],true);
            let mut samples = vec![(45., 0.9); n+1];
            samples[0] = (2.,0.999);
            samples[n] = (2.,0.999);
            let events = knee_events(&samples, fps, true);
            assert_eq!(events[0]["frame"],0);
            assert_eq!(events[0]["rapid"],true);
            assert!((events[0]["speed_deg_s"].as_f64().unwrap() - 1290.).abs() < 0.1);
            assert!(knee_events(&samples,fps,false).iter().all(|v|v["frame"]!=0));
            assert!(knee_events(&[(80.,0.7),(14.,0.99)],fps,false).is_empty());
        }
        assert_eq!(knee_events(&[(55.,0.85),(10.,0.99),(1.,1.)],30.,false)[0]["rapid"],true);
        assert_eq!(knee_events(&[(2.,1.),(2.,1.)],30.,false)[0]["sustained"],true);
    }

    #[test]
    fn slash_constraints_agree_on_reopen_and_preserve_decimal_speeds() {
        let old = slash::brief(&json!({"target":{"distance":1.8},"min_speed_mps":12.35})).unwrap();
        let mut q:Request=serde_json::from_value(json!({"preset":"knight","action":"slash","target":{"distance":1.8},"min_speed_mps":12.35})).unwrap();
        assert_eq!(matching_slash(&q, Some(&old)).unwrap(), Some(old.clone()));
        q.min_speed_mps = None;
        assert_eq!(matching_slash(&q, Some(&old)).unwrap(), Some(old.clone()));
        q.target = Some(json!({"distance":2.5}));
        assert!(matching_slash(&q, Some(&old)).is_err());
    }
    #[test]
    fn stance_scores_follow_action_and_nobility() {
        for preset in ["noble", "courtier", "duelist", "knight", "civilian", "assassin", "berserker", "royal"] {
            let noble = matches!(preset, "noble" | "courtier" | "duelist");
            for action in ["idle", "walk", "side_step", "gesture", "death", "hit", "run", "slash", "thrust", "strike", "dodge"] {
                let mut input = json!({"preset":preset,"action":action});
                if matches!(action, "thrust" | "strike") { input["target"] = json!({"distance":1.0}); }
                if action == "strike" { input["strike_bone"] = json!("hand_r"); }
                let b = style::resolve(&input).unwrap();
                assert_eq!(b.request.needs_crossing(), action == "side_step");
                if b.request.needs_crossing() {
                    assert!(!b.rules.contains_key("width"));
                    continue;
                }
                let r = &b.rules["width"];
                let score = |pct| style_result(r, &[(0, pct)], &test_grid(60., 60))["score"].as_f64().unwrap();
                let combat = matches!(action, "run" | "slash" | "thrust" | "strike" | "dodge");
                if noble && action == "walk" {
                    assert_eq!(score(60.), 100.);
                    assert_eq!(score(170.), 0.);
                } else {
                    // 20 cm hips, feet 28, 34 and 45 cm apart.
                    for pct in [140., 170., 225.] { assert_eq!(score(pct), 100., "{input}"); }
                    assert!(score(60.) < 100.);
                    if combat {
                        assert_eq!(score(250.), 100.);
                        assert!(score(325.) >= 70.);
                    }
                    assert_eq!(score(361.), 0.);
                }
                if b.request.gait() { assert_eq!(b.rules["knee_out"].limit[1], 5.); }
            }
        }
    }

    #[test]
    fn giant_and_golem_keep_their_stance_and_noble_crossing_cannot_be_dropped() {
        for q in [json!({"preset":"golem","action":"run"}), json!({"preset":"knight","build":"giant","action":"idle"})] {
            let before = style::resolve_bands(&q, None, false).unwrap();
            let after = style::resolve(&q).unwrap();
            assert_eq!(json!(before.rules), json!(after.rules));
        }
        let lock = |preset| json!({"request":{"preset":preset,"action":"side_step"}});
        assert!(weaker(&lock("duelist"), &lock("knight")));
    }

    fn noble() -> Brief {
        style::resolve(&json!({"preset":"noble","action":"walk","required":["support_knee"]}))
            .unwrap()
    }
    #[test]
    fn only_running_scales_slip_with_ground_or_measured_travel_speed() {
        let mut m = Samples { duration: 2., ..Default::default() };
        m.push("travel", 120, 6.);
        let mut q = noble().request;
        q.ground_speed_mps = Some(3.);
        for action in ["walk", "side_step"] {
            q.action = action.into();
            assert_eq!(planted_slip_limit_cm(&q, &m, false), 1.);
            assert_eq!(planted_slip_limit_cm(&q, &m, true), 1.);
        }
        q.action = "run".into();
        assert_eq!(planted_slip_limit_cm(&q, &m, false), 2.5);
        q.ground_speed_mps = Some(100.);
        assert!(planted_slip_limit_cm(&q,&m,false)<=3.);
        q.ground_speed_mps = Some(0.7);
        assert_eq!(planted_slip_limit_cm(&q, &m, false), 1.);
        q.travel_m = Some(9.); // use measured travel, never the requested target
        for speed in [Some(0.), None] {
            q.ground_speed_mps = speed;
            assert_eq!(planted_slip_limit_cm(&q, &m, carries_travel(&q, &m)), 2.5);
        }
        for duration in [0., -1., f32::NAN, f32::INFINITY, f32::MIN_POSITIVE] {
            m.duration = duration;
            assert_eq!(planted_slip_limit_cm(&q, &m, true), 1.);
        }
    }

    #[test]
    fn inferred_travel_scales_with_steps_and_stride() {
        let mut m = Samples {
            height: 1.7,
            limbs: 2,
            steps: vec![0, 30],
            ..Default::default()
        };
        m.push("step_length", 0, 30.);
        let mut q = noble().request;
        for (travel, expected) in [(0.011, false), (0.1, false), (0.5, true)] {
            m.rows.remove("travel");
            m.push("travel", 60, travel);
            assert_eq!(carries_travel(&q, &m), expected);
        }
        m.steps.extend([60, 90]);
        assert!(!carries_travel(&q, &m));
        q.travel_m = Some(0.5);
        assert!(carries_travel(&q, &m));
        q.ground_speed_mps = Some(0.7);
        assert!(!carries_travel(&q, &m));
    }

    #[test]
    fn verdict_messages_use_korean_units() {
        let mut b = noble();
        let mut m = Samples {
            height: 1.7,
            fps: 60.,
            duration: 1.,
            ..Default::default()
        };
        for (id, unit) in [
            ("cadence", "spm"),
            ("gaze_changes", "/s"),
            ("support_diff", "%p"),
        ] {
            let mut r = b.rules["cadence"].clone();
            r.unit = unit.into();
            b.rules.insert(id.into(), r);
            m.push(id, 0, 1000.);
        }
        let mut e = Evaluation::default();
        e.styles(&b, &m, Scope::Motion, false);
        let messages = e
            .issues
            .iter()
            .filter_map(|v| v["message"].as_str())
            .collect::<String>();
        for unit in ["걸음/분", "회/초", "퍼센트포인트"] {
            assert!(messages.contains(unit));
        }
        for unit in ["spm", "/s", "%p"] {
            assert!(!messages.contains(unit));
        }
    }

    #[test]
    fn signed_limits_and_empty_categories() {
        let b = noble();
        for id in ["lean", "head_down", "shoulder_lift", "toe_out"] {
            let r = &b.rules[id];
            assert!(r.limit[0] < 0., "{id}: {:?}", r.limit);
            assert_ne!(style_result(r, &[(0, r.limit[0])], &test_grid(60., 60))["status"], "outside");
            assert_eq!(style_result(r, &[(0, r.limit[0]-0.01)], &test_grid(60., 60))["status"], "outside");
        }
        let mut e = Evaluation::default();
        e.check("body","a",Some(1.),[1.,1.],"P1","a");
        let v = e.finish(json!({}), true, Some(100.));
        assert_eq!(v["score"], 100.);
        assert_eq!(v["status"], "finalized");
    }
    #[test]
    fn bands_include_boundaries_and_count_two_feet_only_once() {
        let b = noble();
        let rule = &b.rules["support_knee"];
        for (x, expected) in [
            (0., "allowed"),
            (5., "ideal"),
            (15., "ideal"),
            (20., "allowed"),
            (25., "minor"),
            (30., "major"),
            (30.01, "outside"),
        ] {
            assert_eq!(style_result(rule, &[(2, x)], &test_grid(60., 60))["status"], expected);
        }
        let v = style_result(
            rule,
            &[(0, 35.), (1, 36.), (1, 37.), (3, 31.), (4, 10.)],
            &test_grid(30., 30),
        );
        assert_eq!(v["intervals"], json!([[0, 1], [3, 3]]));
        assert_eq!(v["outside_frames"], 3);
        assert_eq!(v["ideal_pct"], 20.);
        assert!(v["outside_s"].as_f64().unwrap() <= 3. / 30.);
        let full = (0..=50).map(|i| (i, 31.)).collect::<Vec<_>>();
        assert!(
            (style_result(rule, &full, &test_grid(30., 50))["outside_s"]
                .as_f64()
                .unwrap()
                - 50. / 30.)
                .abs()
                < 1e-6
        );
    }
    #[test]
    fn style_limit_is_independent_of_grade_and_missing_required_cannot_pass() {
        let mut b = noble();
        b.rules.retain(|id, _| id == "support_knee");
        for (v, expected) in [
            (None, "unverified"),
            (Some(30.), "finalized"),
            (Some(30.1), "blocked"),
        ] {
            let mut m = Samples {
                fps: 60.,
                duration: 1.,
                ..Default::default()
            };
            if let Some(x) = v {
                m.push("support_knee", 3, x);
            }
            let mut e = Evaluation::default();
            for (key, _, _) in GROUPS {
                e.mark((key, "positive"), true, Some(100.), true, json!(1), 100.);
            }
            e.styles(&b, &m, Scope::Motion, false);
            let result = e.finish(json!({}), true, None);
            assert_eq!(result["status"], expected);
            assert!(result["score"].as_f64().unwrap() > 99.);
            assert_eq!(result["coverage"]["total"], 9);
        }
    }
    #[test]
    fn score_threshold_does_not_silently_round_up() {
        let mut e = Evaluation::default();
        for (key, _, _) in GROUPS {
            e.mark((key, "test"), false, Some(80.), true, json!(8), 1.);
        }
        let r = e.finish(json!({}), true, Some(81.));
        assert_eq!(r["status"], "blocked");
        assert_eq!(r["issues"][0]["code"], "score_target");
    }
}

#[cfg(test)]
mod policy_ten {
    use super::*;
    fn samples(fps: usize) -> Vec<Frame> {
        (0..=fps)
            .map(|i| {
                let t = i as f32 / fps as f32;
                let mut x = Frame {
                    t,
                    ..Default::default()
                };
                for j in 0..2 {
                    let scale = if j == 0 { 1. } else { -1. };
                    let v = scale * (t * std::f32::consts::TAU).sin() * 20.;
                    x.side[j] = Side {
                        sole: Some(0.),
                        ball: Some(Vec3::Z * 0.1),
                        knee: 16.,
                        elbow: 42.,
                        swing: v,
                        thigh: -v,
                        ..Default::default()
                    };
                }
                x
            })
            .collect()
    }
    fn has(v: &[Value], code: &str) -> bool {
        v.iter().any(|x| x["code"] == code && x["blocking"] == true)
    }
    #[test]
    fn policy_eleven_free_arm_and_side_step_boundaries() {
        let mut m = Samples { frames: samples(60), hip_width: 0.2, ..Default::default() };
        for (mean, block) in [(15.5, true), (18., false), (24., false)] {
            let mut v = vec![];
            for f in &mut m.frames { f.side[0].elbow = mean; }
            run_cycle(&m.frames, &mut v);
            assert_eq!(has(&v, "run_arm"), block, "{v:?}");
            assert!(v.iter().any(|x| x["code"] == "run_arm"));
        }
        for f in &mut m.frames { f.side[0].elbow = 51.; f.side[0].thigh = f.side[0].swing; }
        let mut v = vec![];
        run_cycle(&m.frames, &mut v);
        assert!(has(&v, "run_arm"));
        for width in [0.9, 0.5, 0.1885] {
            for f in &mut m.frames { f.width = width; }
            v.clear();
            gait_cycles(&m, false, true, true, &mut v);
            assert!(has(&v, "cross"));
        }
    }

    #[test]
    fn ground_penetration_cannot_be_averaged_away() {
        for (hull,skin,heel,ball) in [(-0.117564,-0.122517,0f32,-0.06f32),(-0.11,-0.01,-0.10,0.)] {
            let depth = -100. * motion_samples::floor_level(hull,skin,Some(heel.min(ball)));
            let mut e = Evaluation::default();
            e.check("balance","floor_cm",Some(depth),[0.,5.],"P0","floor");
            assert!(depth >= 10. && has(&e.issues,"floor_cm") && e.issues[0]["severity"]=="P0");
        }
    }

    #[test]
    fn a_bending_knee_cannot_hide_two_sliding_feet() {
        let mut f = samples(60);
        for x in &mut f {
            let t = ((x.t-0.2)*2.).clamp(0.,1.);
            x.root.z = 0.85*t;
            x.hip = Vec3::new(0.,-0.05*t,0.85*t);
            for l in &mut x.side {
                l.ankle.z = 0.70*t;
                l.ball = Some(l.ankle + Vec3::Z*0.1);
                l.knee = 30.*t;
            }
        }
        let mut v = vec![];
        skate(&f, &mut v);
        assert!(has(&v,"double_skate") && has(&v,"foot_skate"), "{v:?}");
    }

    #[test]
    fn supported_dodge_needs_actual_takeoff_or_landing_load() {
        let mut f = samples(60);
        for x in &mut f {
            let t = ((x.t-0.2)/0.4).clamp(0.,1.);
            x.hip.z = -0.9*t;
            let y = 0.208*(t*std::f32::consts::PI).sin();
            x.body_floor_m = Some(y);
            x.hip.y = y;
            for l in &mut x.side { l.sole = Some(y); l.thigh = 0.; }
            if y > 0.1 {
                x.side[0].knee += 21.;
                x.side[0].thigh = -12.6;
            }
        }
        let mut v = vec![];
        propulsion(&f, true, true, &mut v);
        assert!(v.iter().any(|i| i["code"]=="propulsion" && i["blocking"]==true
            && i["data"]["airborne"]==true && i["data"]["leg_response"]==true
            && i["data"]["takeoff_contact"]==true && i["data"]["landing_contact"]==true), "{v:?}");
    }

    #[test]
    fn fixed_free_arm_and_positive_phase_are_blockers() {
        let mut f = samples(60);
        for x in &mut f {
            x.side[0].elbow = 19.95;
            x.side[0].swing *= 16.87 / 40.;
        }
        let mut v = vec![];
        run_cycle(&f,&mut v);
        assert!(has(&v,"run_arm"));
        for x in &mut f {
            let a = x.t * std::f32::consts::TAU;
            x.side[0].swing = 20.*(a + 0.57).sin();
            x.side[0].thigh = 20.*a.sin();
        }
        v.clear();
        run_cycle(&f,&mut v);
        assert!(has(&v,"run_arm"));
    }

    #[test]
    fn a_pivoting_foot_is_distinct_from_a_rigid_slide() {
        let mut f = samples(60);
        for x in &mut f {
            x.hip.z = x.t;
            for leg in &mut x.side {
                leg.ankle = Vec3::Z * x.t;
                leg.ball = Some(leg.ankle + Vec3::Z * 0.2);
                leg.ankle.y = 0.1 * (x.t * std::f32::consts::TAU).sin();
                leg.knee += 25. * (x.t * std::f32::consts::TAU).sin().abs();
                leg.ankle.x = leg.ankle.y;
            }
        }
        let mut v = vec![];
        skate(&f, &mut v);
        assert!(!has(&v, "foot_skate") && !has(&v, "double_skate"), "{v:?}");
        for x in &mut f {
            for leg in &mut x.side {
                leg.ankle = Vec3::Z * x.t;
                leg.knee = 16.;
            }
        }
        skate(&f, &mut v);
        assert!(has(&v, "foot_skate") && has(&v, "double_skate"));
    }

    #[test]
    fn a_dodge_label_alone_does_not_excuse_a_fast_slide() {
        let mut f = samples(60);
        for x in &mut f {
            x.hip.z = 8. * x.t.min(0.25);
            for l in &mut x.side {
                l.ankle.z = x.hip.z;
                l.ball = Some(l.ankle + Vec3::Z * 0.1);
            }
        }
        let mut issues = vec![];
        skate_contact(&f, true, &mut issues);
        assert!(has(&issues, "foot_skate") && has(&issues, "double_skate"));
    }

    #[test]
    fn rigid_drag_and_frozen_return_survive_swing_filter() {
        let mut f = samples(60);
        for x in &mut f {
            x.hip.z = 1.805 * x.t;
            for l in &mut x.side {
                l.ankle.z = 1.828 * x.t;
                l.ball = Some(l.ankle + Vec3::Z * 0.12);
                l.sole = Some(0.025);
            }
        }
        let mut v = vec![];
        skate(&f, &mut v);
        frozen(&f, &mut v);
        assert!(has(&v, "double_skate") && has(&v, "frozen_travel"));
        for x in &mut f { x.hip.z *= 0.7; }
        v.clear();
        skate(&f, &mut v);
        assert!(v.is_empty());
    }

    #[test]
    fn peak_window_and_full_clip_report_separate_nonblocking_findings() {
        let mut m = Samples { frames: samples(60), ..Default::default() };
        for x in &mut m.frames { x.hip.z = 4. * x.t.min(0.6); }
        let mut v = vec![];
        for action in ["walk", "run", "side_step", "dodge", "thrust"] {
            v.clear();
            let report = motion_range(&m, action, &mut v);
            assert!(report["below_p10"].as_array().unwrap().len() >= 2);
            assert_eq!(v[0]["code"], "cramped_motion");
            assert!(v.iter().all(|x| x["severity"] == "P2" && x["blocking"] == false));
            assert_eq!(v.iter().any(|x| x["code"] == "stiff_fast_attack"), action == "thrust");
        }
        v.clear();
        assert!(motion_range(&m, "idle", &mut v).is_null() && v.is_empty());
    }

    #[test]
    fn free_arms_and_a_real_support_are_distinct() {
        for fps in [30, 60, 120] {
            let mut f = samples(fps);
            let mut v = vec![];
            run_cycle(&f, &mut v);
            assert!(v.is_empty());
            for x in &mut f {
                x.side[0].thigh = x.side[0].swing;
            }
            run_cycle(&f, &mut v);
            assert!(has(&v, "run_arm"));
            for x in &mut f {
                x.side[0].swing = 0.;
                x.side[0].elbow = 10.;
                x.side[0].support = Some(Vec3::X);
                x.side[1].occupied = true;
            }
            v.clear();
            run_cycle(&f, &mut v);
            assert!(v.is_empty());
            for x in &mut f {
                x.side[1].swing = 0.;
            }
            run_cycle(&f, &mut v);
            assert!(has(&v, "run_braced"));
            for x in &mut f {
                x.side[0].support = Some(Vec3::X * x.t);
            }
            assert!(!braced(&f, 0));
        }
    }
    #[test]
    fn jump_lands_on_the_bent_leg_and_a_bow_is_not_a_jump() {
        for fps in [30, 60, 120] {
            let mut f = samples(fps);
            for x in &mut f {
                let t = x.t;
                let load =
                    (1. - (t - 0.2).abs() / 0.1).max(0.) + (1. - (t - 0.8).abs() / 0.1).max(0.);
                x.hip.y = -0.05 * load;
                for l in &mut x.side {
                    l.knee += 20. * load;
                }
            }
            let mut v = vec![];
            assert_eq!(propulsion(&f, false, false, &mut v), json!([]));
            for x in &mut f {
                if x.t > 0.3 && x.t < 0.7 {
                    x.hip.y = 0.12;
                    for l in &mut x.side {
                        l.sole = Some(0.12);
                    }
                }
                x.hip.z = -0.55 * ((x.t - 0.3) / 0.4).clamp(0., 1.);
            }
            let r = propulsion(&f, true, false, &mut v);
            assert_eq!(r[0]["push"], true, "{r}");
            assert_eq!(r[0]["absorb"], true);
            assert!(!has(&v, "propulsion"));
            for x in &mut f {
                for l in &mut x.side {
                    l.knee = 2.;
                }
            }
            propulsion(&f, true, false, &mut v);
            assert!(has(&v, "propulsion") && has(&v, "limb_lock"));
        }
    }
    #[test]
    fn frozen_return_and_pivot_use_independent_world_points() {
        for fps in [30, 60, 120] {
            let mut f = samples(fps);
            for x in &mut f {
                x.hip.z = 0.5 - (x.t - 0.5).abs();
                x.pose_deg = if x.t < 0.5 { 15. } else { 0. };
                x.side[0].ankle = Vec3::Z * x.hip.z;
            }
            let mut v = vec![];
            frozen(&f, &mut v);
            assert!(has(&v, "frozen_travel"));
            skate(&f, &mut v);
            assert!(!has(&v, "foot_skate"));
            for x in &mut f {
                x.side[0].ball = Some(x.hip);
            }
            skate(&f, &mut v);
            assert!(has(&v, "foot_skate") && !has(&v, "double_skate"));
            for x in &mut f {
                x.side[1] = x.side[0].clone();
            }
            skate(&f, &mut v);
            assert!(has(&v, "double_skate"));
            for x in &mut f {
                for s in &mut x.side {
                    s.sole = Some(if x.t > 0.01 && x.t < 0.99 { 0.1 } else { 0. });
                }
            }
            v.clear();
            skate(&f, &mut v);
            assert!(v.is_empty());
        }
    }
    #[test]
    fn treadmill_requires_matching_ground_velocity_on_each_leg() {
        for fps in [30, 60, 120] {
            let mut f = samples(fps);
            for x in &mut f {
                for leg in &mut x.side {
                    leg.ankle.z = -3.6 * x.t;
                }
            }
            assert!(treadmill_slip(&f, Vec3::Z * 3.6).0.unwrap() < 0.01);
            for speed in [0., 1.8, -3.6] {
                assert!(treadmill_slip(&f, Vec3::Z * speed).0.unwrap() > 1.);
            }
            for x in &mut f {
                x.side[1].ankle.z = 0.;
            }
            assert!(treadmill_slip(&f, Vec3::Z * 3.6).0.unwrap() > 1.);
            for x in &mut f {
                x.side[0].ankle.z = (x.t - 0.2).clamp(0., 0.25);
            }
            let (median, fast) = treadmill_slip(&f, Vec3::ZERO);
            assert_eq!(median, Some(0.));
            assert!(fast > 0.2);
        }
    }

    #[test]
    fn a_supported_roll_is_distinct_from_whole_body_flight() {
        let mut f = samples(60);
        for x in &mut f {
            if (0.2..0.8).contains(&x.t) {
                x.hip.y = 0.1;
                x.body_floor_m = Some(0.01);
                for leg in &mut x.side {
                    leg.sole = Some(0.3);
                }
            }
        }
        let mut v = vec![];
        assert_eq!(propulsion(&f, false, false, &mut v), json!([]));
        for x in &mut f {
            if x.body_floor_m.is_some() {
                x.body_floor_m = Some(0.025);
            }
        }
        propulsion(&f, false, false, &mut v);
        assert!(v.iter().any(|i| i["code"] == "propulsion" && i["message"].as_str().unwrap().contains("전신")));
    }

    #[test]
    fn every_stride_must_cross_except_large_rigs() {
        let mut m = Samples {
            frames: samples(120),
            hip_width: 0.20,
            lateral: Vec3::X,
            ..Default::default()
        };
        for x in &mut m.frames {
            let t = x.t % 0.5;
            x.width = if t < 0.20 { -0.10 } else { 0.20 };
            if t > 0.3 {
                x.side[0].sole = Some(0.08);
            }
        }
        let mut v = vec![];
        gait_cycles(&m, false, true, true, &mut v);
        assert!(!has(&v, "cross"));
        for x in &mut m.frames[60..] {
            x.width = 0.2;
        }
        gait_cycles(&m, false, true, true, &mut v);
        assert!(has(&v, "cross"));
        m.hip_width = 0.35;
        v.clear();
        gait_cycles(&m, false, true, true, &mut v);
        assert!(has(&v,"cross"));
        m.giant=true;
        m.hip_width=0.3499;
        v.clear();
        gait_cycles(&m,false,true,true,&mut v);
        assert!(has(&v,"cross"),"T15");
        m.hip_width=0.35;
        v.clear();
        gait_cycles(&m, false, true, true, &mut v);
        assert!(!has(&v, "cross"));
    }
    #[test]
    fn isolated_rotation_and_hit_timing_need_combined_evidence() {
        for fps in [30, 60, 120] {
            let f = samples(fps);
            let mut a: Vec<_> = f
                .iter()
                .map(|x| {
                    (
                        x.t,
                        Quat::from_rotation_x(x.t * 3.),
                        Quat::IDENTITY,
                        Quat::IDENTITY,
                    )
                })
                .collect();
            assert!(crate::upper_body::isolated_arm(&a).is_some());
            for x in &mut a {
                x.2 = x.1;
            }
            assert!(crate::upper_body::isolated_arm(&a).is_none());
            let mut path: Vec<_> = f.iter().map(|x| (x.t, 1.)).collect();
            assert!(crate::dynamics::timing_defects(&path, 0.5, None).is_none());
            for x in &mut path {
                if x.0 > 0.5 && x.0 <= 0.6 {
                    x.1 = 0.;
                }
            }
            assert!(crate::dynamics::timing_defects(&path, 0.5, None).is_some());
            assert!(crate::dynamics::timing_defects(&path, 0.9, None).is_none());
        }
    }
}
