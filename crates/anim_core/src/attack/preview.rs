//! Test the caller's plan in a temporary layer stack. A recovery suggestion is
//! a new input for compose_motion, never an edit of the source or timeline.
use super::{draft::q, measure, number, pattern};
use crate::compose::{compose_with_soles, ComposeReport, Soles, Solids, Weapon};
use crate::layer::LayerStack;
use crate::session::AnimSession;
use serde_json::{json, Value};

fn scalar(v: &Value) -> f64 {
    v.as_f64().unwrap_or_default()
}

fn peaks(review: &Value) -> &[Value] {
    review["recovery_support"]["rise_frames"]
        .as_array()
        .map_or(&[], Vec::as_slice)
}

// The window is in seconds, never hard-coded frame numbers. Include both the
// last pose and a shorter window for the last settling part of the stance.
fn windows(review: &Value, hit: f32, duration: f32) -> Vec<Value> {
    let fps = scalar(&review["fps"]) as f32;
    let Some(first) = peaks(review).first().and_then(Value::as_f64) else {
        return Vec::new();
    };
    let first = first as f32 / fps;
    let mut out = vec![];
    for (lo, hi) in [
        (hit + 0.15, duration - 0.1),
        (first - 0.067, duration - 0.04),
        (hit + 0.1, duration - 0.04),
        (first - 0.10, duration - 0.16),
        (hit + 0.15, duration - 0.033),
        (hit + 0.12, duration),
    ] {
        let lo = (lo * fps).round();
        let hi = (hi * fps).round();
        if lo < (hit * fps).round() + 2. || (hi - lo) < (0.15 * fps).ceil().max(4.) {
            continue;
        }
        let window = json!({"from":q(lo/fps),"until":q((hi/fps).min(duration)),"amount":1.});
        if !out.contains(&window) {
            out.push(window);
        }
    }
    out
}

struct Trial {
    report: ComposeReport,
    review: Value,
}

impl Trial {
    fn accepts(&self, next: &Self) -> bool {
        let a = &self.review;
        let b = &next.review;
        // The knee curve has to retain a real push up. A missing measurement,
        // stationary crouch or second launch can't clear this check.
        if peaks(a).len() < 2
            || peaks(b).len() != 1
            || b["support_joints_measured"] != true
            || !next
                .report
                .rise
                .as_ref()
                .is_some_and(|x| x["applied"] == true)
            || !next.report.warnings.is_empty()
            || !next.report.weapon_clashes.is_empty()
            || !b["findings"].as_array().is_some_and(Vec::is_empty)
            || next
                .report
                .body
                .as_ref()
                .is_some_and(|x| !x["counts"].as_object().is_some_and(|v| v.is_empty()))
            || scalar(&b["prop_clearance"]["min"]) < 0.
            || scalar(&b["fastest_joint"]["step_deg"])
                > scalar(&a["fastest_joint"]["step_deg"]).max(15.) + 0.1
            || scalar(&b["worst_edge_deg"]) > scalar(&a["worst_edge_deg"]) + 0.5
        {
            return false;
        }
        // Guard the real contact as well as its intended marker. The follow
        // through may change, the first touch of the moving surface may not.
        for key in [
            "hit",
            "peak",
            "speed_at_hit",
            "speed_fraction_at_hit",
            "reach_fraction_at_hit",
        ] {
            if a[key] != b[key] {
                return false;
            }
        }
        if self.report.strike != next.report.strike {
            return false;
        }
        let old = &a["surface_contact"];
        let new = &b["surface_contact"];
        if old.is_object() || new.is_object() {
            let initial = |v: &Value| {
                let mut v = v.clone();
                if let Some(items) = v.as_object_mut() {
                    items.remove("after_hit");
                }
                v
            };
            if initial(old) != initial(new) {
                return false;
            }
        }
        true
    }
}

pub(crate) fn preview(
    session: &AnimSession,
    params: &Value,
    weapon: Option<Weapon>,
    solids: &Solids,
) -> Result<Value, String> {
    let model = session.model.as_ref().ok_or("모델을 먼저 여세요.")?;
    let skel = &model.skeleton;
    let base = match params.get("base_clip") {
        None => session
            .active_stack
            .ok_or("시작 자세가 있는 클립을 고르세요.")?,
        Some(v) => v
            .as_u64()
            .and_then(|v| usize::try_from(v).ok())
            .ok_or("base_clip 번호를 확인하세요.")?,
    };
    let source = session
        .stacks
        .get(base)
        .ok_or("시작 클립 번호가 범위를 벗어났습니다.")?;
    let plan = &params["plan"];
    let rhythm = &plan["rhythm"];
    let kind = rhythm["kind"]
        .as_str()
        .ok_or("plan.rhythm의 kind와 hit_time을 넣으세요.")?;
    pattern(kind)?;
    let duration = number(plan, "duration", 0.)?;
    let hit = number(rhythm, "hit_time", -1.)?;
    if !(0.3..=30.).contains(&duration) || hit <= 0. || hit >= duration {
        return Err("공격 길이와 타격 시각을 확인하세요.".into());
    }
    let smooth = params
        .get("smooth_recovery")
        .map_or(Some(false), Value::as_bool)
        .ok_or("smooth_recovery는 true 또는 false입니다.")?;
    let mut args = json!({"kind":kind,"start_time":0.,"hit_time":rhythm["hit_time"],"recovery_start":q((hit+0.13).min(duration))});
    for key in ["target", "cut_edge", "weapon_end"] {
        if !plan[key].is_null() {
            args[key] = plan[key].clone();
        }
    }
    let start = source.evaluate(skel, plan["start_time"].as_f64().unwrap_or(0.));
    let soles = (plan["sole_contact"] == true).then(|| Soles::read(model, &start));
    let probe = std::cell::OnceCell::new();
    let render = |p: &Value| -> Result<Trial, String> {
        let (clip, report) = compose_with_soles(skel, &start, weapon, solids, soles.as_ref(), p)?;
        let stack = LayerStack::from_base(clip);
        let mut review = measure(session, skel, &stack, session.stacks.len(), &args, &probe)?;
        review["clip"] = Value::Null;
        Ok(Trial { report, review })
    };
    let original = render(plan)?;
    let initial = original.review["recovery_support"].clone();
    let mut out = plan.clone();
    let mut tested = 0;
    let mut best = None;
    if smooth && peaks(&original.review).len() >= 2 {
        for patch in windows(&original.review, hit, duration) {
            if patch == plan["rise"] {
                continue;
            }
            let mut p = plan.clone();
            p["rise"] = patch;
            tested += 1;
            let Ok(trial) = render(&p) else { continue };
            if original.accepts(&trial) {
                best = Some(trial);
                out = p;
                break;
            }
        }
    }
    let changed = best.is_some();
    let chosen = best.unwrap_or(original);
    Ok(json!({
        "base_clip":base,"plan":out,"review_args":args,
        "recovery":{"requested":smooth,"tried":tested,"changed":changed,
          "before":initial,"after":chosen.review["recovery_support"],
          "original_rise":plan["rise"]},
        "review":chosen.review,"report":chosen.report
    }))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn windows_are_distinct_after_the_hit_and_inside_the_clip() {
        for fps in [30., 60., 120.] {
            let review = json!({"fps":fps,"recovery_support":{"rise_frames":[0.77*fps,1.*fps]}});
            let options = windows(&review, 0.55, 1.45);
            assert!(!options.is_empty());
            for (i, w) in options.iter().enumerate() {
                assert!(scalar(&w["from"]) > 0.55 && scalar(&w["until"]) <= 1.45);
                assert!(!options[..i].contains(w));
            }
            if fps == 60. {
                assert_eq!(options[0], json!({"from":0.7,"until":1.35,"amount":1.0}));
            }
        }
    }
    #[test]
    fn changes_to_contacts_and_new_warnings_reject_a_correction() {
        let make = |p: Value| Trial {
            review: json!({"findings":[],"support_joints_measured":true,
          "hit":{"frame":30},"recovery_support":{"rise_frames":p},
          "surface_contact":{"first_speed_m_s":7.2,"after_hit":{"drop":0.4}}}),
            report: ComposeReport {
                rise: Some(json!({"applied":true})),
                ..Default::default()
            },
        };
        let old = make(json!([42, 56]));
        let mut candidate = make(json!([49]));
        assert!(old.accepts(&candidate));
        candidate.review["surface_contact"]["after_hit"]["drop"] = json!(0.42);
        assert!(old.accepts(&candidate));
        candidate.review["surface_contact"]["first_speed_m_s"] = json!(7.19);
        assert!(!old.accepts(&candidate));
        let mut bad = make(json!([49]));
        bad.report.warnings.push("contact".into());
        assert!(!old.accepts(&bad));
        assert!(!old.accepts(&make(json!([]))));
        assert!(!old.accepts(&make(json!([42, 50]))));
    }
}
