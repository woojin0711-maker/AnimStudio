//! Share the load between the bent arm, shoulder and follow-through in a
//! fresh, untargeted draft. Never trade an existing contact or change a
//! limb limit to accommodate a different pose.
use super::draft::q;
use crate::compose::smoothstep;
use glam::Vec3;
use serde_json::{json, Value};

fn n(x: &Value) -> f32 {
    x.as_f64().unwrap_or_default() as f32
}

#[derive(Copy, Clone)]
struct Stroke {
    // Retract the fist in units of this character's arm. Keep the head up
    // during the load, then let it catch the accelerating hand.
    fold: f32,
    lift: f32,
    delay: f32,
    carry: f32,
}

impl Stroke {
    const fn new(fold: f32, lift: f32, delay: f32, carry: f32) -> Self {
        Self {
            fold,
            lift,
            delay,
            carry,
        }
    }

    fn shape(self, base: &Value, arm: f32, overhead: bool) -> Option<Value> {
        let h = n(&base["rhythm"]["hit_time"]);
        let mut p = base.clone();
        for (tag, w) in [
            ("weapon", 1.),
            ("hand", if overhead { 0.9 } else { 1. }),
            ("chest", 0.28),
            ("offhand", 0.28),
            ("hips", 0.12),
        ] {
            if !overhead && !matches!(tag, "weapon" | "hand") {
                continue;
            }
            let mut previous = -1.;
            for row in p[tag].as_array_mut()? {
                let t = n(&row[0]);
                if row[1].is_number() && t > 0. && t < n(&base["duration"]) {
                    let f = (t - h) * 60.;
                    let offset = if overhead {
                        let brace = smoothstep((f + 21.) / 9.) * smoothstep((6. - f) / 6.);
                        let release = smoothstep((f + 1.5) / 7.5) * smoothstep((26. - f) / 12.);
                        self.delay * brace + self.carry * release
                    } else {
                        // Preserve the incoming sweep. Let the moving head
                        // take the hand with it before the shaft settles.
                        self.carry * smoothstep((f + 0.5) / 7.) * smoothstep((30. - f) / 14.)
                    };
                    if offset != 0. {
                        row[0] = json!(q(t + w * offset / 60.));
                    }
                    if tag == "hand" && self.fold > 0. {
                        let retract = smoothstep((f + 33.) / 15.) * smoothstep((-1. - f) / 9.);
                        if retract > 0. {
                            let v = Vec3::new(n(&row[1]), n(&row[2]), n(&row[3]));
                            let amount =
                                (self.fold * retract * arm).min((v.length() - 0.49 * arm).max(0.));
                            let shortened = v - v.try_normalize()? * amount;
                            for (i, k) in shortened.to_array().into_iter().enumerate() {
                                row[i + 1] = json!(q(k));
                            }
                        }
                    }
                    if tag == "weapon" && self.lift > 0. {
                        let raised = smoothstep((f + 23.) / 11.) * smoothstep((1. - f) / 8.);
                        if raised > 0. {
                            row[2] = json!(q(n(&row[2]) + self.lift * raised));
                        }
                    }
                }
                if n(&row[0]) <= previous {
                    return None;
                }
                previous = n(&row[0]);
            }
        }
        Some(p)
    }
}

const SWEEPS: &[Stroke] = &[
    Stroke::new(0., 0., 0., 0.72),
    Stroke::new(0., 0., 0., 1.45),
    Stroke::new(0., 0., 0., 2.4),
];

const OVERHEAD: &[Stroke] = &[
    Stroke::new(0.185, 12., 0., 0.),
    Stroke::new(0.135, 6., 0.35, 0.),
    Stroke::new(0.135, 0., 0., 0.),
    Stroke::new(0.185, 0., 0., 0.),
];
const BRAKE: &[Stroke] = &[
    Stroke::new(0., 12., 0.55, 2.2),
    Stroke::new(0.135, 12., 0.55, 2.2),
    Stroke::new(0.135, 6., 0.68, 1.4),
    Stroke::new(0.135, 0., 0.85, 2.8),
    Stroke::new(0., 0., 0.95, 1.95),
];

fn measurable(v: &Value) -> Option<f32> {
    v["path"][2]["point_from_hub"][1].as_f64().map(|y| y as f32)
}

pub(super) fn adjust(
    p: &Value,
    info: &Value,
    leg: f32,
    arm: f32,
    mut consider: impl FnMut(Value, &Value) -> Option<(Value, Value)>,
) -> Option<(Value, Value, Value)> {
    let kind = p["rhythm"]["kind"].as_str()?;
    let down = kind == "impact";
    let guard = n(&info["limits"]["strength"]) > 0.;
    if (!down && !(kind == "sweep" && guard))
        || p["aim"] != "shoulder"
        || !p["target"].is_null()
        || info["strike"].is_object()
        || info["surface_contact"].is_object()
        || !(leg > 0. && arm > 0. && leg.is_finite() && arm.is_finite())
    {
        return None;
    }
    let a = &info["delivery"];
    let before = n(&a["elbow_gain_deg"]);
    let hand = n(&a["hand_peak_leg_lengths_s"]);
    let speed = n(&info["peak_speed"]);
    if hand <= 0. || speed <= 0. || !guard && before >= 23. {
        return None;
    }
    let height = measurable(info)? / leg;
    let strokes = if !down {
        SWEEPS
    } else if guard {
        BRAKE
    } else {
        OVERHEAD
    };
    let mut best = None;
    let mut best_gain = 0.;
    for &stroke in strokes {
        let Some((new, check)) = stroke
            .shape(p, arm, down)
            .and_then(|trial| consider(trial, info))
        else {
            continue;
        };
        let b = &check["delivery"];
        let opening = n(&b["elbow_gain_deg"]);
        let remaining = n(&check["limits"]["strength"]);
        let ratio = n(&check["speed_fraction_at_hit"]);
        let relative_peak = n(&check["peak_speed"]) / speed;
        let relative_hand = n(&b["hand_peak_leg_lengths_s"]) / hand;
        if b["clipped"] == true
            || n(&b["hip_to_hand_30f"]) < 0. && n(&a["hip_to_hand_30f"]) >= 0.
            || relative_peak < 0.94
            || relative_hand < 0.94
            || n(&check["speed_at_hit"]) < 0.90 * n(&info["speed_at_hit"])
            || guard && remaining > 0.
            || !guard && (opening < before + 8. || opening < 14. || opening > 52.)
            || (down && (ratio < 0.68 || measurable(&check)? / leg > (height + 0.12).max(0.76)))
        {
            continue;
        }
        // Prefer opening the elbow, not the largest angular change possible.
        // Limit the benefit of bending more; reject a weaker stroke above.
        let gain = relative_peak.min(1.1)
            + relative_hand.min(1.1)
            + 0.2 * ratio
            + if down {
                0.012 * opening.clamp(0., 34.)
            } else {
                0.
            };
        if gain <= best_gain {
            continue;
        }
        best_gain = gain;
        let delta = json!({"fold_arm_fraction":q(stroke.fold),"lift_deg":q(stroke.lift),
            "delay_frames":q(stroke.delay),"carry_frames":q(stroke.carry),
            "before_elbow_gain_deg":q(before),"before_strength_count":info["limits"]["strength"]});
        best = Some((new, check, delta));
        if guard && !down {
            break;
        }
    }
    best
}

// Delay the fall of the head relative to the moving hand. The heel, hip
// and elbow keep their own curves. Give the blade room to catch up before
// the hand stops, without turning a downstroke into a high feint.
fn suspended(plan: &Value, delay: f32, lift: f32) -> Option<Value> {
    let hit = n(&plan["rhythm"]["hit_time"]);
    let mut next = plan.clone();
    let mut previous = -1.;
    let mut changed = false;
    let duration = n(&plan["duration"]);
    for key in next["weapon"].as_array_mut()? {
        let t = n(&key[0]);
        if key[1].is_number() && key[2].is_number() && t > 0. && t < duration {
            let f = (t - hit) * 60.;
            let pull = smoothstep((f + 20.) / 11.);
            let offset = delay * pull * smoothstep((8. - f) / 7.);
            let up = lift * pull * smoothstep((1. - f) / 6.);
            if offset > 0. {
                key[0] = json!(q(t + offset / 60.));
                changed = true;
            }
            if up > 0. {
                let pitch = n(&key[2]) + up;
                if pitch > 152. {
                    return None;
                }
                key[2] = json!(q(pitch));
            }
        }
        if n(&key[0]) <= previous {
            return None;
        }
        previous = n(&key[0]);
    }
    changed.then_some(next)
}

pub(super) fn suspend(
    p: &Value,
    info: &Value,
    leg: f32,
    mut consider: impl FnMut(Value, &Value) -> Option<(Value, Value)>,
) -> Option<(Value, Value, Value)> {
    if p["rhythm"]["kind"] != "impact"
        || p["aim"] != "shoulder"
        || !p["target"].is_null()
        || !info["strike"].is_null()
        || !info["surface_contact"].is_null()
        || !info["peak"]["time"].is_number()
        || !p["rhythm"]["hit_time"].is_number()
        || info["limits"].as_object().is_none_or(|x| !x.is_empty())
        || info["findings"].as_array().is_none_or(|x| !x.is_empty())
        || !(leg.is_finite() && leg > 0.)
    {
        return None;
    }
    let height = measurable(info)? / leg;
    let initial = n(&info["speed_at_hit"]);
    let hand = n(&info["delivery"]["hand_peak_leg_lengths_s"]);
    let ratio = n(&info["speed_fraction_at_hit"]);
    if !(0.05..=1.08).contains(&height)
        || hand <= 0.
        || initial <= 0.
        || ratio >= 0.96
        || n(&info["peak"]["time"]) >= n(&p["rhythm"]["hit_time"]) - 0.005
    {
        return None;
    }
    let mut best = None;
    let mut benefit = 0.;
    for (delay, lift) in [(0.15, 14.), (0.35, 6.), (0.5, 0.), (0.75, 0.)] {
        let Some((new, check)) = suspended(p, delay, lift).and_then(|v| consider(v, info)) else {
            continue;
        };
        let Some(next_height) = measurable(&check).map(|v| v / leg) else {
            continue;
        };
        let d = &check["delivery"];
        let after = n(&check["speed_fraction_at_hit"]);
        let gain = n(&check["speed_at_hit"]) / initial;
        let peak = n(&check["peak_speed"]) / n(&info["peak_speed"]).max(0.001);
        if !(height - 0.015..=(height + 0.17).min(1.10)).contains(&next_height)
            || !(0.975..=1.105).contains(&peak)
            || gain < 1.04
            || after < ratio + 0.014
            || d["clipped"] == true
            || n(&d["hand_peak_leg_lengths_s"]) < hand * 0.97
            || n(&d["hip_to_hand_30f"]) < 0.
            || n(&d["elbow_gain_deg"]) < n(&info["delivery"]["elbow_gain_deg"]) - 4.
            || n(&check["fastest_joint"]["step_deg"])
                > n(&info["fastest_joint"]["step_deg"]).max(19.) + 0.25
        {
            continue;
        }
        let score = gain + 0.65 * after - 0.4 * (next_height - 0.97).max(0.);
        if score > benefit {
            benefit = score;
            let note = json!({"delay_frames":q(delay),"lift_deg":q(lift),
                "previous_speed_at_hit":info["speed_at_hit"],"previous_height_legs":q(height)});
            best = Some((new, check, note));
            if gain > 1.085 && after > 0.90 {
                break;
            }
        }
    }
    best
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn gravity_delay_only_rephases_the_head_close_to_the_blow() {
        let (p, _) = base();
        let trial = suspended(&p, 0.35, 6.).unwrap();
        assert_eq!(p["weapon"][0], trial["weapon"][0]);
        assert_eq!(p["weapon"][4], trial["weapon"][4]);
        assert_eq!(p["hand"], trial["hand"]);
        assert_eq!(p["chest"], trial["chest"]);
        assert!(n(&trial["weapon"][2][0]) > n(&p["weapon"][2][0]));
        assert!(n(&trial["weapon"][1][2]) > n(&p["weapon"][1][2]));
        assert_eq!(p["rhythm"], trial["rhythm"]);
        assert_eq!(p, base().0);
    }

    #[test]
    fn raising_the_head_must_improve_speed_within_the_original_target_band() {
        let (mut p, mut info) = base();
        info["limits"] = json!({});
        info["findings"] = json!([]);
        info["path"][2]["point_from_hub"] = json!([0., 0.62, 0.]);
        info["peak"] = json!({"time":0.97});
        info["speed_fraction_at_hit"] = json!(0.78);
        let mut better = info.clone();
        better["speed_fraction_at_hit"] = json!(0.88);
        better["speed_at_hit"] = json!(1.1 * n(&info["speed_at_hit"]));
        assert!(suspend(&p, &info, 0.88, |v, _| Some((v, better.clone()))).is_some());
        better["path"][2]["point_from_hub"][1] = json!(1.8);
        assert!(suspend(&p, &info, 0.88, |v, _| Some((v, better.clone()))).is_none());
        p["target"] = json!({"distance":2.});
        assert!(suspend(&p, &info, 0.88, |_, _| unreachable!()).is_none());
        p["target"] = Value::Null;
        info["limits"] = json!({"strength":1});
        assert!(suspend(&p, &info, 0.88, |_, _| unreachable!()).is_none());
    }
    fn base() -> (Value, Value) {
        let p = json!({
            "aim":"shoulder","duration":2.,"rhythm":{"kind":"impact","hit_time":1.},
            "hand":[[0,"start"],[0.75,0.3,0.4,0.],[1.,0.,-0.1,0.5],[1.1,0.,-0.42,0.2],[2,"start"]],
            "weapon":[[0,"start"],[0.8,0.,107.],[1.,2.,17.],[1.12,1.,4.],[2,"start"]],
            "chest":[[0,"start"],[1.,1.,0.,0.],[2,"start"]],"offhand":[],"hips":[],
            "steps":[{"foot":"right","plant":0.94}],"pelvis":[[1.,0.,-0.12,0.]],"end":{"move":[0.,0.4]}});
        let i = json!({"delivery":{"elbow_gain_deg":4.,"hand_peak_leg_lengths_s":14.,"hip_to_hand_30f":2},
            "path":[{},{},{"point_from_hub":[0.,0.5,1.3]}],
            "speed_fraction_at_hit":0.82,"peak_speed":28.,"speed_at_hit":23.,"limits":{}});
        (p, i)
    }
    #[test]
    fn pull_in_along_the_arm_and_keep_the_strike_and_guard() {
        let (p, _) = base();
        let v = Stroke::new(0.15, 10., 0., 0.).shape(&p, 0.6, true).unwrap();
        let x = n(&v["hand"][1][1]);
        let y = n(&v["hand"][1][2]);
        assert!((x.hypot(y) - 0.41).abs() < 0.0002);
        assert!((x / y - 0.75).abs() < 0.001);
        assert_eq!(v["weapon"][1][2], 117.);
        for k in [0, 2, 3, 4] {
            assert_eq!(v["hand"][k], p["hand"][k]);
        }
        for name in ["duration", "rhythm", "end", "steps", "pelvis"] {
            assert_eq!(v[name], p[name]);
        }
        assert_eq!(v["weapon"][4], p["weapon"][4]);
    }
    #[test]
    fn no_extra_lift_for_a_defined_target_or_an_already_opening_arm() {
        let (mut p, mut info) = base();
        p["target"] = json!({"distance":1.7});
        assert!(adjust(&p, &info, 0.88, 0.6, |_, _| unreachable!()).is_none());
        p["target"] = Value::Null;
        info["delivery"]["elbow_gain_deg"] = json!(32.);
        assert!(adjust(&p, &info, 0.88, 0.6, |_, _| unreachable!()).is_none());
    }
    #[test]
    fn a_better_elbow_must_preserve_the_head_and_hand_speed() {
        let (p, info) = base();
        let mut next = info.clone();
        next["delivery"]["elbow_gain_deg"] = json!(32.);
        assert!(adjust(&p, &info, 0.88, 0.6, |v, _| Some((v, next.clone()))).is_some());
        for pointer in [
            "/speed_at_hit",
            "/peak_speed",
            "/delivery/hand_peak_leg_lengths_s",
        ] {
            let mut slow = next.clone();
            *slow.pointer_mut(pointer).unwrap() = json!(9.);
            assert!(adjust(&p, &info, 0.88, 0.6, |v, _| Some((v, slow.clone()))).is_none());
        }
    }
    #[test]
    fn only_carry_a_sweep_when_the_braking_warning_is_gone() {
        let (mut p, mut info) = base();
        p["rhythm"]["kind"] = json!("sweep");
        info["limits"]["strength"] = json!(1);
        assert!(adjust(&p, &info, 0.88, 0.6, |v, w| Some((v, w.clone()))).is_none());
        let (new, _, note) = adjust(&p, &info, 0.88, 0.6, |v, w| {
            let mut next = w.clone();
            next["limits"] = json!({});
            Some((v, next))
        })
        .unwrap();
        assert!(n(&note["carry_frames"]) > 0.);
        assert_eq!(new["hand"][1], p["hand"][1]);
        assert!(n(&new["hand"][3][0]) > n(&p["hand"][3][0]));
        assert_eq!(new["chest"], p["chest"]);
        assert_eq!(new["weapon"][4], p["weapon"][4]);
    }
}
