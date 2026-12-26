//! Tunes the numbers of a motion plan by trying small changes and keeping what helps.
//!
//! The plan's idea stays: the same keys, steps and order, and every drift from the original
//! numbers costs a little. What improves is the quality score, the problems `compose` reports,
//! and the goals given here: who gets hit, how a thrust travels, what the weapon must not touch.

use glam::Vec3;
use serde_json::{json, Value};
use std::time::{Duration, Instant};

use crate::clip::Clip;
use crate::compose::{compose_with_soles, ComposeReport, Soles, Solids, Weapon};
use crate::layer::LayerStack;
use crate::motion_ops::bone_for_role;
use crate::quality::{motion_from_stack, score_motion, Reference, QualityReport};
use crate::skeleton::{Skeleton, Transform};

/// A moment the weapon must land: targets stand around the start position.
pub struct Hit {
    pub from: f64,
    pub until: f64,
    /// Degrees to the character's right, and metres from where it started.
    pub angles: Vec<f32>,
    pub distances: Vec<f32>,
    /// Share of the weapon that hurts, measured from the striking end.
    pub part: f32,
    pub radius: f32,
    /// The weapon should travel along its own length, tip first.
    pub thrust: bool,
    /// Wanted height of the striking end, metres.
    pub height: Option<[f32; 2]>,
}

/// The hit a plan states itself with `target` and `strike`, for a search that was given no other.
pub fn hit_from_plan(plan: &Value) -> Result<Option<Hit>, String> {
    let strike = &plan["strike"];
    let (Some(t), Some(at)) = (crate::overlay::Target::read(&plan["target"])?, strike.as_f64().or_else(|| strike["time"].as_f64())) else {
        return Ok(None);
    };
    let window = strike["window"].as_f64().unwrap_or(0.1).clamp(0.02, 1.);
    Ok(Some(Hit {
        from: (at - window).max(0.),
        until: (at + window).min(plan["duration"].as_f64().unwrap_or(f64::INFINITY)),
        angles: vec![t.angle],
        distances: vec![t.distance],
        part: 0.35,
        radius: t.radius,
        thrust: plan["rhythm"]["kind"] == "thrust" || (plan["rhythm"].is_null() && plan["aim"] == "front"),
        height: Some(t.height),
    }))
}

#[derive(Default)]
pub struct Goals {
    pub hits: Vec<Hit>,
}

pub struct Refined {
    pub plan: Value,
    pub clip: Clip,
    pub report: ComposeReport,
    pub quality: Option<QualityReport>,
    pub cost_before: f64,
    pub cost: f64,
    pub tries: usize,
    /// Share of the wanted targets hit, per goal.
    pub coverage: Vec<f32>,
    pub guard_gap: Option<f32>,
}

/// Player-sized capsule: radius and the heights of its two end spheres.
const TARGET: (f32, f32, f32) = (0.34, 0.34, 1.42);

/// How far one try may move each value of a channel.
#[rustfmt::skip]
const SPREAD: &[(&str, &[f64])] = &[
    ("pelvis", &[0.03, 0.03, 0.04]), ("weight", &[0.08]), ("hips", &[7.0, 3.0, 3.0]), ("chest", &[8.0, 4.0, 3.0]),
    ("look", &[8.0, 3.0]), ("hand", &[0.05, 0.05, 0.05]), ("weapon", &[7.0, 4.0]), ("offhand", &[0.06, 0.06, 0.07]),
    ("elbow", &[0.05, 0.05, 0.05]),
];

struct Rng(u64);

impl Rng {
    fn unit(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as f64 / (1u64 << 53) as f64
    }

    fn normal(&mut self) -> f64 {
        (-2.0 * self.unit().max(1e-12).ln()).sqrt() * (std::f64::consts::TAU * self.unit()).cos()
    }
}

fn rounded(x: f64) -> Value {
    json!((x * 1000.0).round() / 1000.0)
}

fn is_number_key(k: &Value) -> bool {
    k[1].is_number()
}

fn jitter(plan: &Value, rng: &mut Rng, rate: f64, size: f64) -> Value {
    let mut p = plan.clone();
    let duration = plan["duration"].as_f64().unwrap_or(1.0);
    for (field, spread) in SPREAD {
        // Indexing would write a null into a plan that does not have the field.
        let Some(keys) = p.get_mut(*field).and_then(Value::as_array_mut) else { continue };
        let n = keys.len();
        // The first and last keys tie the clip to its start pose.
        for i in 1..n.saturating_sub(1) {
            if !is_number_key(&keys[i]) {
                continue;
            }
            for (c, s) in spread.iter().enumerate() {
                if rng.unit() < rate {
                    let v = keys[i][c + 1].as_f64().unwrap_or(0.0) + rng.normal() * s * size;
                    keys[i][c + 1] = rounded(v);
                }
            }
            if rng.unit() < 0.6 * rate {
                let lo = keys[i - 1][0].as_f64().unwrap_or(0.0) + 0.06;
                let hi = keys[i + 1][0].as_f64().unwrap_or(duration) - 0.06;
                let t = keys[i][0].as_f64().unwrap_or(0.0) + rng.normal() * 0.025 * size;
                if lo < hi {
                    keys[i][0] = rounded(t.clamp(lo, hi));
                }
            }
        }
    }
    if let Some(steps) = p.get_mut("steps").and_then(Value::as_array_mut) {
        let last = |foot: &str, steps: &[Value]| steps.iter().rposition(|s| s["foot"].as_str().is_some_and(|f| f.starts_with(foot)));
        let ends = [last("l", steps), last("r", steps)];
        for (i, s) in steps.iter_mut().enumerate() {
            // Where the last step of each foot lands is the pose the clip ends in.
            if !ends.contains(&Some(i)) && rng.unit() < rate {
                for c in 0..2 {
                    s["to"][c] = rounded(s["to"][c].as_f64().unwrap_or(0.0) + rng.normal() * 0.04 * size);
                }
            }
            if rng.unit() < rate {
                let shift = rng.normal() * 0.02 * size;
                s["lift"] = rounded((s["lift"].as_f64().unwrap_or(0.0) + shift).max(0.11));
                s["plant"] = rounded((s["plant"].as_f64().unwrap_or(0.0) + shift).min(duration));
            }
            if rng.unit() < rate {
                let h = s["height"].as_f64().unwrap_or(0.13) + rng.normal() * 0.015 * size;
                s["height"] = rounded(h.clamp(0.05, 0.22));
            }
        }
    }
    p
}

/// Squared distance from the original numbers, in units of what a person would call a change.
fn drift(plan: &Value, original: &Value) -> f64 {
    let mut sum = 0.0;
    for (field, spread) in SPREAD {
        let (Some(a), Some(b)) = (plan[*field].as_array(), original[*field].as_array()) else { continue };
        for (x, y) in a.iter().zip(b).filter(|(x, _)| is_number_key(x)) {
            let d = |c: usize, unit: f64| ((x[c].as_f64().unwrap_or(0.0) - y[c].as_f64().unwrap_or(0.0)) / unit).powi(2);
            sum += d(0, 0.07) + spread.iter().enumerate().map(|(c, s)| d(c + 1, 2.5 * s)).sum::<f64>();
        }
    }
    sum
}

struct Judged {
    cost: f64,
    clip: Clip,
    report: ComposeReport,
    quality: Option<QualityReport>,
    coverage: Vec<f32>,
    guard_gap: Option<f32>,
}

/// Preserve timed contact, an accepted right-hand grip and a clean
/// opt-in body check as the search improves the rest of the motion.
fn keeps_plan(before: &ComposeReport, after: &ComposeReport) -> bool {
    let zero_gap = |r: &ComposeReport| {
        r.strike.as_ref().and_then(|s| s["gap_when_planned"].as_f64()) == Some(0.0)
    };
    let contact = |r: &ComposeReport| {
        r.strike.as_ref().is_some_and(|s| s["contact_when_planned"] == true)
    };
    let touched = |r: &ComposeReport, key: &str| {
        r.strike.as_ref().is_some_and(|s| s["contact"][key] == true)
    };
    let clean = |r: &ComposeReport| {
        r.body.as_ref().is_some_and(|b| b["out_of_range"] == 0 && b["too_sudden"] == 0)
    };
    let wrist_ok = |r: &ComposeReport| r.wrist_roll.as_ref().is_some_and(|w| {
        w["peak_abs_deg"].as_f64().is_some_and(|v| v <= 75.0)
            && w["span_deg"].as_f64().is_some_and(|v| v <= 110.0)
            && w["max_step_30fps_deg"].as_f64().is_some_and(|v| v <= 28.0)
    });
    let jump = |r: &ComposeReport| r.elbow_peak.as_ref().is_some_and(|e| e["jump"] == true);
    (!zero_gap(before) || zero_gap(after))
        && (jump(before) || !jump(after))
        && (!contact(before) || contact(after))
        && (!touched(before, "any") || touched(after, "any"))
        && (!touched(before, "fast") || touched(after, "fast"))
        && (!clean(before) || clean(after))
        && (!wrist_ok(before) || wrist_ok(after))
}

struct Judge<'a> {
    skel: &'a Skeleton,
    start: &'a [Transform],
    weapon: Option<Weapon>,
    solids: &'a Solids,
    soles: Option<&'a Soles>,
    goals: &'a Goals,
    use_plan_target: bool,
    reference: &'a Reference,
    original: &'a Value,
    keep: f64,
    origin: Vec3,
    forward: Vec3,
}

impl Judge<'_> {
    /// How much of the attack's intent no longer reads: 1 for each check that is weak, 2 for each
    /// that is missing. The score knows nothing of it, so a search could trade it away for points.
    fn unread(&self, clip: &Clip) -> Option<u32> {
        let target = crate::overlay::Target::read(&self.original["target"]).ok()?;
        let butt = self.original["weapon_end"] == "butt";
        let cut_edge = crate::compose::cut_edge_mode(&self.original["cut_edge"]).ok()?;
        // Without a target, an explicit blade choice is still judged at peak speed.
        if target.is_none() && (butt || cut_edge == "auto" || self.weapon.and_then(|w| w.edge).is_none()) {
            return None;
        }
        let (times, poses) = crate::anatomy::sample_stack(self.skel, &LayerStack::from_base(clip.clone()), None);
        let said = crate::intent::review_with_edge(self.skel, &times, &poses, self.weapon, butt, target, cut_edge).ok()?;
        Some(said["checks"].as_array()?.iter().map(|c| if c["verdict"] == "없음" { 2 } else { u32::from(c["verdict"] == "약함") }).sum())
    }

    fn judge(&self, plan: &Value) -> Result<Judged, String> {
        let (clip, report) = compose_with_soles(self.skel, self.start, self.weapon, self.solids, self.soles, plan)?;
        let stack = LayerStack::from_base(clip);
        let butt = plan["weapon_end"].as_str() == Some("butt");
        // The striking end first.
        let ends = self.weapon.map(|w| (w.bone, if butt { w.butt } else { w.tip }, if butt { w.tip } else { w.butt }));
        let motion = motion_from_stack(self.skel, &stack, ends.map(|e| (e.0, e.1)))?;
        let mut cost = report.penalty as f64 + self.keep * drift(plan, self.original);
        if let Some(speed) = report.elbow_peak.as_ref().and_then(|e| e["degrees_per_second"].as_f64()) {
            // Do not reward a slower strike. Penalize only the abrupt fold
            // that review_attack reports, often just after a long reach.
            cost += 18. * (speed / f64::from(crate::attack::ELBOW_JUMP_DEG_S) - 1.).max(0.);
        }

        let frame = |t: f64| (t * crate::quality::FPS).round() as usize;
        let mut quality = None;
        if self.goals.hits.is_empty() {
            quality = score_motion(&motion, None, self.reference);
        }
        for h in &self.goals.hits {
            // Every swing has to be good, so the clip counts as its worst one.
            let q = score_motion(&motion, Some((frame(h.from), frame(h.until))), self.reference);
            let worse = match (&q, &quality) {
                (Some(a), Some(b)) => a.total < f64::min(b.total, 1e9),
                (Some(_), None) => true,
                (None, _) => false,
            };
            if q.is_none() {
                cost += 60.0;
            }
            if worse {
                quality = q;
            }
        }
        match &quality {
            Some(q) => {
                cost += 100.0 - q.total;
                cost += q.metrics.iter().map(|m| (90.0 - m.score).max(0.0) * 0.015).sum::<f64>();
            }
            None => cost += 100.0,
        }

        let mut coverage = Vec::new();
        let mut guard_gap: Option<f32> = None;
        if let Some((bone, strike, other)) = ends {
            let at = |t: f64| {
                let w = self.skel.compute_world_matrices(&stack.evaluate(self.skel, t));
                (w[bone].transform_point3(strike), w[bone].transform_point3(other), w)
            };
            for h in &self.goals.hits {
                let n = (((h.until - h.from) * 120.0).ceil() as usize).max(2);
                let path: Vec<(Vec3, Vec3)> = (0..=n)
                    .map(|i| {
                        let p = at(h.from + (h.until - h.from) * i as f64 / n as f64);
                        (p.0, p.1)
                    })
                    .collect();
                let (rate, miss) = if self.use_plan_target {
                    // Reuse the exact capsule, strike window and final FK
                    // samples. A fixed player-sized capsule would silently
                    // turn a near miss against a smaller target into a hit.
                    let contact = &report.strike.as_ref().ok_or("목표를 측정할 수 없습니다.")?["contact"];
                    let touched = contact["any"] == true;
                    let fraction = contact["peak_fraction"].as_f64().unwrap_or(0.);
                    if touched && plan["rhythm"].is_object() {
                        cost += 12. * (0.75 - fraction).max(0.);
                    }
                    let gap = contact["min_gap_m"].as_f64().unwrap_or(1.) as f32;
                    (if touched { 1. } else { 0. }, gap)
                } else {
                    let (mut hit, mut short, mut count) = (0, 0.0, 0);
                    let unit = crate::anatomy::metres_per_unit(self.skel);
                    for &angle in &h.angles {
                        for &distance in &h.distances {
                            let r = angle.to_radians();
                            let right = self.forward.cross(Vec3::Y);
                            let foot = self.origin * unit + (self.forward * r.cos() + right * r.sin()) * distance;
                            let target = crate::overlay::Target {
                                distance, angle, height: [TARGET.1, TARGET.2], radius: TARGET.0 + h.radius,
                            };
                            let gap = path.iter().map(|&(s,o)| target.gap(foot, s * unit, o * unit, h.part))
                                .fold(f32::INFINITY, f32::min);
                            count += 1;
                            short += gap;
                            hit += (gap == 0.) as usize;
                        }
                    }
                    (hit as f32 / count.max(1) as f32, short / count.max(1) as f32)
                };
                coverage.push(rate);
                cost += 150. * miss as f64 + 12. * (1. - rate as f64);
                if h.thrust {
                    let along: f32 = path
                        .windows(2)
                        .map(|w| (w[1].0 - w[0].0).normalize_or_zero().dot((w[0].0 - w[0].1).normalize_or_zero()))
                        .sum::<f32>()
                        / (path.len() - 1) as f32;
                    cost += 22.0 * (1.0 - along as f64);
                }
                if let Some([lo, hi]) = h.height.filter(|_| !self.use_plan_target) {
                    let unit = crate::anatomy::metres_per_unit(self.skel);
                    let off: f32 = path.iter().map(|p| (lo - p.0.y * unit).max(0.0) + (p.0.y * unit - hi).max(0.0)).sum::<f32>() / path.len() as f32;
                    cost += 40.0 * off as f64;
                }
            }
            if !self.solids.held.is_empty() {
                let mut gap = f32::MAX;
                for i in 0..motion.len() {
                    let (a, b, w) = at(i as f64 / crate::quality::FPS);
                    for g in &self.solids.held {
                        let m = (w[g.bone] * g.local).inverse();
                        let scale = (w[g.bone] * g.local).transform_vector3(Vec3::X).length();
                        let near = (0..=40)
                            .map(|k| {
                                let p = m.transform_point3(a.lerp(b, k as f32 / 40.0));
                                ((g.min - p).max(p - g.max)).max(Vec3::ZERO).length() * scale
                            })
                            .fold(f32::MAX, f32::min);
                        gap = gap.min(near);
                        cost += 60.0 * (0.06 - near).max(0.0) as f64;
                    }
                }
                guard_gap = Some(gap);
            }
        }
        Ok(Judged { cost, clip: stack.base, report, quality, coverage, guard_gap })
    }
}

#[allow(clippy::too_many_arguments)]
pub fn refine(
    skel: &Skeleton,
    start: &[Transform],
    weapon: Option<Weapon>,
    solids: &Solids,
    plan: &Value,
    goals: &Goals,
    reference: &Reference,
    budget: Duration,
    keep: f64,
    seed: u64,
) -> Result<Refined, String> {
    refine_with_soles(skel, start, weapon, solids, None, plan, goals, reference, budget, keep, seed)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn refine_with_soles(
    skel: &Skeleton,
    start: &[Transform],
    weapon: Option<Weapon>,
    solids: &Solids,
    soles: Option<&Soles>,
    plan: &Value,
    goals: &Goals,
    reference: &Reference,
    budget: Duration,
    keep: f64,
    seed: u64,
) -> Result<Refined, String> {
    let w0 = skel.compute_world_matrices(start);
    let pelvis = bone_for_role(skel, "Hips").ok_or("골반 본을 찾을 수 없습니다.")?;
    let p = w0[pelvis].w_axis.truncate();
    let mut derived = Goals::default();
    if goals.hits.is_empty() {
        derived.hits.extend(hit_from_plan(plan)?);
    }
    let use_plan_target = !derived.hits.is_empty();
    let judge = Judge {
        skel,
        start,
        weapon,
        solids,
        soles,
        goals: if use_plan_target { &derived } else { goals },
        use_plan_target,
        reference,
        original: plan,
        keep: 0.12 * keep,
        origin: Vec3::new(p.x, 0.0, p.z),
        forward: crate::pose_tools::character_forward(skel, &skel.rest_pose()),
    };
    let mut best = judge.judge(plan)?;
    let mut best_plan = plan.clone();
    let cost_before = best.cost;
    let mut unread = judge.unread(&best.clip);
    let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let clock = Instant::now();
    let mut tries = 0;
    while clock.elapsed() < budget && tries < 20_000 {
        // Bold changes first, fine ones towards the end.
        let left = 1.0 - clock.elapsed().as_secs_f64() / budget.as_secs_f64();
        let next = jitter(&best_plan, &mut rng, if left > 0.4 { 0.1 } else { 0.05 }, 0.35 + 0.65 * left);
        tries += 1;
        if let Ok(j) = judge.judge(&next) {
            if j.cost < best.cost && keeps_plan(&best.report, &j.report) {
                let now = judge.unread(&j.clip);
                if now.unwrap_or(u32::MAX) > unread.unwrap_or(u32::MAX) {
                    continue;
                }
                unread = now;
                best = j;
                best_plan = next;
            }
        }
    }
    Ok(Refined {
        plan: best_plan,
        clip: best.clip,
        report: best.report,
        quality: best.quality,
        cost_before,
        cost: best.cost,
        tries,
        coverage: best.coverage,
        guard_gap: best.guard_gap,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_accepted_wrist_cannot_gain_a_new_roll_warning() {
        let report = |peak, span, step| ComposeReport {
            wrist_roll: Some(json!({"peak_abs_deg":peak, "span_deg":span, "max_step_30fps_deg":step})),
            ..Default::default()
        };
        let ok = report(75, 110, 28);
        for worse in [report(76, 100, 14), report(58, 111, 13), report(62, 99, 29)] {
            assert!(!keeps_plan(&ok, &worse));
            assert!(keeps_plan(&worse, &ok));
        }
    }

    #[test]
    fn a_better_score_cannot_trade_away_a_timed_hit_or_clean_body_check() {
        let report = |gap: Value, bad: usize, sudden: usize| ComposeReport {
            strike: Some(json!({"gap_when_planned":gap, "contact_when_planned":gap.as_f64()==Some(0.0)})),
            body: Some(json!({"out_of_range":bad, "too_sudden":sudden})),
            ..Default::default()
        };
        let good = report(json!(0.0), 0, 0);
        for worse in [report(json!(0.04), 0, 0), report(Value::Null, 0, 0),
                      report(json!(0.0), 1, 0), report(json!(0.0), 0, 1)] {
            assert!(!keeps_plan(&good, &worse));
            assert!(keeps_plan(&worse, &good));
        }
        assert!(keeps_plan(&good, &good));
        let mut almost = report(json!(0.0), 0, 0);
        almost.strike.as_mut().unwrap()["contact_when_planned"] = json!(false);
        assert!(!keeps_plan(&good, &almost));
        assert!(keeps_plan(&almost, &good));
        assert!(keeps_plan(&ComposeReport::default(), &ComposeReport::default()));
    }

    #[test]
    fn a_better_score_cannot_introduce_an_elbow_jump_on_retraction() {
        let fine = ComposeReport::default();
        let abrupt = ComposeReport { elbow_peak: Some(json!({"jump":true})), ..Default::default() };
        assert!(!keeps_plan(&fine,&abrupt));
        assert!(keeps_plan(&abrupt,&fine));
    }

    #[test]
    fn a_planned_thrust_keeps_the_actual_small_target_and_window() {
        let hit = hit_from_plan(&json!({
            "duration":1.0, "aim":"shoulder", "rhythm":{"kind":"thrust"},
            "target":{"distance":2.2,"radius":0.04,"height":[1.02,1.38]},
            "strike":{"time":0.95,"window":0.1}
        })).unwrap().unwrap();
        assert_eq!(hit.radius,0.04);
        assert!(hit.thrust);
        assert_eq!(hit.height,Some([1.02,1.38]));
        assert!((hit.from-0.85).abs()<1e-6);
        assert_eq!(hit.until,1.);
    }

    #[test]
    fn refinement_also_keeps_decelerating_and_between_key_hits() {
        let report = |any, fast| ComposeReport {
            strike: Some(json!({"contact":{"any":any, "fast":fast}})),
            ..Default::default()
        };
        let (miss, slow, fast) = (report(false,false), report(true,false), report(true,true));
        assert!(!keeps_plan(&slow, &miss));
        assert!(!keeps_plan(&fast, &slow));
        assert!(keeps_plan(&slow, &fast));
    }

    #[test]
    fn refine_judges_the_original_cut_edge_even_when_both_edges_are_sharp() {
        let skel = crate::ik::tests::humanoid_skeleton();
        let hand = bone_for_role(&skel, "Hand_R").unwrap();
        let start = skel.rest_pose();
        let weapon = Weapon { bone: hand, tip: Vec3::Y, butt: Vec3::ZERO, edge: Some(Vec3::X), double_edged: true };
        let mut clip = Clip::new_empty("cut", 1.0, 60.0);
        for (time, x) in [(0.0, 0.0), (0.4, 0.0), (0.6, 0.5), (1.0, 0.5)] {
            let mut pose = start[hand];
            pose.translation.x += x;
            clip.set_bone_key(hand, time, pose, 1e-5);
        }
        let reference = crate::quality::reference();
        let unread = |mode: &str, target: Value| {
            let judge = Judge {
                skel: &skel, start: &start, weapon: Some(weapon), solids: &Solids::default(), soles: None,
                goals: &Goals::default(), use_plan_target: false, reference: &reference, keep: 0.0, origin: Vec3::ZERO, forward: Vec3::Z,
                original: &json!({"target":target, "cut_edge":mode}),
            };
            judge.unread(&clip).unwrap()
        };
        let target = json!({"distance":5.0});
        assert_eq!(unread("outer", target.clone()), unread("auto", target.clone()));
        for target in [target, Value::Null] {
            assert_eq!(unread("inner", target.clone()), unread("outer", target) + 2);
        }
    }
}
