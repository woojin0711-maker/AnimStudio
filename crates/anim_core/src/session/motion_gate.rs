//! One verdict for the editor, MCP and generation hooks. The score cannot
//! cancel a blocker. Recompute from the active, evaluated stack every time.
use super::{motion_samples::Samples, *};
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
    if q.action != "run" {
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
    (speed * (100. * 0.25 / 30.)).max(1.)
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
fn style_result(r: &Rule, rows: &[(usize, f32)], fps: f32, duration: f32) -> Value {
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
    let seconds: f32 = intervals
        .iter()
        .map(|[a, b]| {
            let start = (*a as f32 - 0.5).max(0.) / fps;
            let end = if *b == (duration * fps).round() as usize {
                duration
            } else {
                (*b as f32 + 0.5) / fps
            };
            (end.min(duration) - start).max(0.)
        })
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
        group: &str,
        code: &str,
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
            g,
            id,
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
            group,
            name,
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
            let result = style_result(r, rows, m.fps, m.duration);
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
                &r.group,
                &code,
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
        let measured = self.checks.iter().filter(|x| x["measured"] == true).count();
        let req = self.checks.iter().filter(|x| x["required"] == true).count();
        let passed = self
            .checks
            .iter()
            .filter(|x| x["required"] == true && x["passed"] == true)
            .count();
        if !self.checks.is_empty() && self.checks.iter().all(|x| x["score"] == 100.) {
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
        let status = if self.issues.iter().any(|i| i["severity"] == "UNVERIFIED") {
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

// Interpolate the same 33, 67 and 100 ms history at any sampling rate.
// A loop stores its seam twice, so its period is len - 1.
fn knee_events(samples: &[(f32, f32)], fps: f32, looping: bool) -> Vec<Value> {
    let mut events = vec![];
    if samples.len() < 2 { return events; }
    let period = (samples.len() - 1) as f32;
    let angle = |mut f: f32| {
        if f < -1e-4 {
            if !looping || -f > period { return None; }
            f += period;
        }
        let i = f.max(0.).floor() as usize;
        let a = samples.get(i)?.0;
        Some(a + (samples.get(i+1).map_or(a, |x| x.0) - a) * f.fract())
    };
    for (i, &(bend, reach)) in samples.iter().enumerate() {
        if bend > 3. { continue; }
        let mut fastest = 0.;
        let mut start = i as f32;
        let mut end = start;
        let mut from = bend;
        let lag = fps / 30.;
        for offset in 0..=lag.ceil() as usize {
            let delay = (offset as f32).min(lag);
            if delay > 0. && fastest >= 500. { break; }
            let stop = i as f32 - delay;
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
            angle(i as f32 - (n as f32).min(lag)).is_some_and(|x| x < 3.));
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
    if q.action == "slash" {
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
    if (before.request.needs_crossing() && !after.request.needs_crossing())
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
        self.lock_resolved_style(input, style::resolve(input)?)
    }

    pub(super) fn lock_resolved_style(&mut self, input: &Value, b: Brief) -> Result<Value, String> {
        let q = &b.request;
        if matches!(q.action.as_str(), "slash" | "thrust" | "guard") && !q.body_thrust()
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
        self.motion_verdict_of(finalize, args, Scope::Motion)
    }

    pub(super) fn motion_verdict_of(&mut self, finalize: bool, args: &Value, scope: Scope) -> Result<Value, String> {
        let result = self.evaluate_motion(finalize, args, scope)?;
        Ok(self.current_stack().unwrap().report_locks(result))
    }

    fn evaluate_motion(&mut self, finalize: bool, args: &Value, scope: Scope) -> Result<Value, String> {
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
        let slash = st.slash_intent.is_some();
        let style = match st.motion_style.as_ref() {
            Some(v) => {
                let kind = st.production_intent.as_ref()
                    .and_then(|intent| intent["form"]["attack_type"].as_str()).unwrap_or("none");
                let Ok(b) = style::resolve_for(&v["request"], kind) else {
                    return Ok(unable("저장된 스타일 조건이 잘못되었습니다."));
                };
                let Ok(saved) = serde_json::from_value::<Brief>(v.clone()) else {
                    return Ok(unable("저장된 스타일을 읽지 못했습니다."));
                };
                // A GUI lock may predate the form. Verify the complete old rule set, then score with b.
                let saved_rules = serde_json::to_value(&saved.rules).ok();
                let matches_lock = |brief: &Brief| serde_json::to_value(&brief.rules).ok() == saved_rules;
                if saved.version != 1
                    || !(matches_lock(&b)
                        || (matches!(kind, "ranged" | "special") && style::resolve(&v["request"]).as_ref().is_ok_and(matches_lock))
                        || [false, true].into_iter().any(|legacy|
                            style::resolve_bands(&v["request"], None, legacy).as_ref().is_ok_and(matches_lock)))
                    || slash != (b.request.action == "slash")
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
            self.validate_slash("validate_slash", &json!({}))?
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
        let strike = q.action == "strike" || sting;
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
                let events = knee_events(&m.knees[j], fps, q.loop_required == Some(true) || self.current_stack().unwrap().base.looping);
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
            let f = (impact.unwrap_or_default() * fps) as usize;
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
                if q.rig.as_deref().unwrap_or("human") == m.rig
                    && match m.rig {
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
        if !matches!(m.rig, "flying" | "nonhuman") || m.rows.contains_key("penetration") {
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
        for (key, label) in [
            ("isolated_spikes", "한 프레임 튐"),
            ("subframe_spikes", "프레임 사이 튐"),
            ("one_way_snaps", "갑작스러운 위치 이동"),
        ] {
            let v = dy[format!("{key}_count")].as_u64().map(|n| n as f32);
            e.check("continuity", key, v, [0., 0.], "P1", label);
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
            let frames = (d * fps as f64).round() as f32 + 1.;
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
        if airborne {
            e.flight_checks(q, &m, carries_travel);
        }
        if !airborne && !matches!(m.rig, "flying" | "nonhuman") && !q.gait() && matches!(q.action.as_str(), "idle" | "guard") {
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
        if let Some(event) = q.event_s {
            e.check(
                "timing",
                "impact_event",
                Some(event),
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
                [if q.action == "run" { 10. } else { 85. }, 100.],
                "P1",
                "보행의 지지 구간이 부족합니다.",
            );
            if q.needs_crossing() {
                e.check(
                    "intent",
                    "cross",
                    m.rows
                        .get("width")
                        .and_then(|v| v.iter().map(|x| x.1).reduce(f32::min)),
                    [-1000., -0.001],
                    "P1",
                    "귀족 옆걸음에서 양쪽 발목이 한 번 이상 교차해야 합니다.",
                );
            }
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
            e.styles(b, &m, scope, airborne);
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
                    } else if sample == "embedded_weapon_floor" && !m.embedded_weapons.is_empty() {
                        issue["data"]["bone"] = m.embedded_weapons[idx % m.embedded_weapons.len()]["bone"].clone();
                    }
                    issue["data"]["frame"] = json!(frame);
                    issue["data"]["time_s"] = json!((frame as f32 / fps).min(d as f32));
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
        base["measurements"] = json!({"checked_props":m.prop_indices,"embedded_weapons":m.embedded_weapons,"detected_rig":m.rig,"height_m":m.height,"feet":m.limbs,"steps":m.steps,"weapon_hand":m.weapon,"collision_peak":m.collision,"fps":fps,"duration_s":d,"peak_time_s":m.max("peak_time"),"peak_speed":m.max("peak_speed"),"double_support_pct":m.mean("double_support")});
        Ok(e.finish(base, finalize, q.min_score))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn knee_history_uses_seconds_and_wraps_only_loops() {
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
                assert_eq!(b.request.needs_crossing(), noble && action == "side_step");
                if b.request.needs_crossing() {
                    assert!(!b.rules.contains_key("width"));
                    continue;
                }
                let r = &b.rules["width"];
                let score = |pct| style_result(r, &[(0, pct)], 60., 1.)["score"].as_f64().unwrap();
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
            assert_ne!(style_result(r, &[(0, r.limit[0])], 60., 1.)["status"], "outside");
            assert_eq!(style_result(r, &[(0, r.limit[0]-0.01)], 60., 1.)["status"], "outside");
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
            assert_eq!(style_result(rule, &[(2, x)], 60., 1.)["status"], expected);
        }
        let v = style_result(
            rule,
            &[(0, 35.), (1, 36.), (1, 37.), (3, 31.), (4, 10.)],
            30.,
            1.,
        );
        assert_eq!(v["intervals"], json!([[0, 1], [3, 3]]));
        assert_eq!(v["outside_frames"], 3);
        assert_eq!(v["ideal_pct"], 20.);
        assert!(v["outside_s"].as_f64().unwrap() <= 3. / 30.);
        let full = (0..=50).map(|i| (i, 31.)).collect::<Vec<_>>();
        assert!(
            (style_result(rule, &full, 30., 50. / 30.)["outside_s"]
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
                e.mark(key, "positive", true, Some(100.), true, json!(1), 100.);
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
            e.mark(key, "test", false, Some(80.), true, json!(8), 1.);
        }
        let r = e.finish(json!({}), true, Some(81.));
        assert_eq!(r["status"], "blocked");
        assert_eq!(r["issues"][0]["code"], "score_target");
    }
}
