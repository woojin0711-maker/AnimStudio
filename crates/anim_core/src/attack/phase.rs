//! Keep the fast part of an untargeted draft near its marker. When a
//! target exists, its surface contact has priority and this pass is skipped.
use super::draft::q;
use crate::compose::smoothstep;
use glam::Vec3;
use serde_json::{json, Value};

fn n(v: &Value) -> f32 {
    v.as_f64().unwrap_or_default() as f32
}

// The hand leads a little less than the shaft near the end of a thrust.
// Increase its reach gradually before translating the upper-body keys.
// A straight elbow at full speed is hard to recover without a visible snap.
fn reach(p: &mut Value, hit: f32, arm: f32, amount: f32, turn: f32) -> Option<()> {
    for key in p["hand"].as_array_mut()? {
        if !key[1].is_number() {
            continue;
        }
        let f = (n(&key[0]) - hit) * 60.;
        let open = smoothstep((f + 16.) / 7.) * smoothstep((0.8 - f) / 6.);
        if open <= 0. {
            continue;
        }
        let hand = Vec3::new(n(&key[1]), n(&key[2]), n(&key[3]));
        let distance = (hand.length() + amount * open * arm).min(0.989 * arm);
        let v = hand.try_normalize()? * distance;
        let angle = turn * smoothstep((f + 14.) / 5.) * smoothstep((1. - f) / 6.);
        let (s, c) = angle.to_radians().sin_cos();
        key[1] = json!(q(v.x * c + v.z * s));
        key[2] = json!(q(v.y));
        key[3] = json!(q(v.z * c - v.x * s));
    }
    Some(())
}

// Compare a short extension through contact with a broader turn of the
// shoulders. Keep the off hand out of the path of a long moving shaft.
#[derive(Clone, Copy)]
enum Window {
    Slide,
    Drive {
        shoulder: f32,
        shaft: f32,
        compress: f32,
        fold: f32,
    },
    Return {
        shaft: f32,
        clearance: bool,
        // Extra room for the wrist through the last numeric recovery key.
        guard: Option<[f32; 2]>,
        compress: f32,
    },
}

#[derive(Clone, Copy)]
struct Pass {
    scale: f32,
    reach: f32,
    turn: f32,
    window: Window,
}

impl Pass {
    const fn shift(scale: f32, reach: f32, turn: f32) -> Self {
        Self {
            scale,
            reach,
            turn,
            window: Window::Slide,
        }
    }
    const fn press(shoulder: f32) -> Self {
        Self {
            scale: 1.1,
            reach: 0.,
            turn: 0.,
            window: Window::Drive {
                shoulder,
                shaft: 0.,
                compress: 0.12,
                fold: 0.,
            },
        }
    }
    const fn follow(reach: f32, turn: f32) -> Self {
        Self {
            scale: 1.,
            reach,
            turn,
            window: Window::Drive {
                shoulder: 1.,
                shaft: 1.,
                compress: 0.,
                fold: 0.,
            },
        }
    }
    const fn direct(reach: f32, turn: f32) -> Self {
        Self {
            scale: 1.,
            reach,
            turn,
            window: Window::Drive {
                shoulder: 1.,
                shaft: 0.,
                compress: 0.10,
                fold: 0.,
            },
        }
    }
    const fn fold(fold: f32) -> Self {
        Self {
            scale: 1.12,
            reach: 0.,
            turn: 0.,
            window: Window::Drive {
                shoulder: 1.,
                shaft: 0.,
                compress: 0.09,
                fold,
            },
        }
    }
    const fn recover(clearance: bool) -> Self {
        Self {
            scale: 0.97,
            reach: 0.15,
            turn: -2.,
            window: Window::Return {
                shaft: 1.,
                clearance,
                guard: None,
                compress: 0.,
            },
        }
    }
    // A short straight thrust can lose hand speed while shifting the
    // shaft. Concentrate only the moving interval, preserving the stance.
    const fn straight(scale: f32, reach: f32, turn: f32) -> Self {
        Self {
            scale,
            reach,
            turn,
            window: Window::Return {
                shaft: 1.,
                clearance: true,
                guard: Some([0., 4.]),
                compress: 0.085,
            },
        }
    }
    const fn guard(scale: f32, reach: f32, turn: f32, shaft: f32, angles: [f32; 2]) -> Self {
        Self {
            scale,
            reach,
            turn,
            window: Window::Return {
                shaft,
                clearance: true,
                guard: Some(angles),
                compress: 0.,
            },
        }
    }
}

fn retime(plan: &Value, h: f32, early: f32, arm: f32, pass: Pass) -> Option<Value> {
    let mut p = plan.clone();
    let dt = (early * pass.scale).min(7.);
    if pass.reach > 0. {
        reach(&mut p, h, arm, pass.reach, pass.turn)?;
    }
    let (shoulder, off, hips, shaft, compress, fold, short, clearance) = match pass.window {
        Window::Slide => {
            super::aim::shift_upper(&mut p, h, dt);
            return Some(p);
        }
        Window::Drive {
            shoulder,
            shaft,
            compress,
            fold,
        } => (
            shoulder,
            shoulder,
            0.52 * shoulder,
            shaft,
            compress,
            fold,
            false,
            false,
        ),
        Window::Return {
            shaft,
            clearance,
            compress,
            ..
        } => (0.96, 0.6144, 0.4608, shaft, compress, 0., true, clearance),
    };
    for (tag, weight) in [
        ("hips", hips),
        ("chest", shoulder),
        ("offhand", off),
        ("hand", 1.),
        ("weapon", 1.),
    ] {
        let mut prev = -1.;
        for key in p[tag].as_array_mut()? {
            if key[1].is_number() {
                let t = n(&key[0]);
                let f = (t - h) * 60.;
                // At most 12 percent shorter through the overhead arc,
                // leaving space at either end to avoid a hard stop.
                let envelope = if short {
                    smoothstep((f + 24.) / 15.) * smoothstep((16. - f) / 15.)
                } else {
                    smoothstep((f + 28.) / 14.) * smoothstep((27. - f) / 19.)
                };
                let tight = if matches!(tag, "hand" | "weapon") {
                    compress
                } else {
                    compress * 0.6
                };
                let offset =
                    dt * weight - tight * (f + early) + if tag == "weapon" { shaft } else { 0. };
                let clock = q(t + offset * envelope / 60.);
                key[0] = json!(clock);
                // Leave room for the elbow to open into a downward blow.
                // Scale radially about the shoulder, preserving the stroke plane.
                if fold > 0. && tag == "hand" {
                    let f = (clock as f32 - h) * 60.;
                    let mix = smoothstep((f + 30.) / 10.) * smoothstep((-2. - f) / 9.);
                    if mix > 0. {
                        let hand = Vec3::new(n(&key[1]), n(&key[2]), n(&key[3]));
                        let d = (hand.length() - arm * fold * mix).clamp(0.5 * arm, 0.981 * arm);
                        let v = hand.try_normalize()? * d;
                        for (i, c) in v.to_array().into_iter().enumerate() {
                            key[i + 1] = json!(q(c));
                        }
                    }
                }
                if short {
                    let f = (clock as f32 - h) * 60.;
                    if tag == "weapon" {
                        // A long retreat can bend the wrist again after a short lift.
                        // Keep the guard open through the retreat, easing out before
                        // the authored end pose. Never turn the tip during the strike.
                        if let Window::Return {
                            guard: Some([yaw, pitch]),
                            ..
                        } = pass.window
                        {
                            let remaining = (n(&plan["duration"]) - clock as f32) * 60.;
                            let w = smoothstep((f - 2.) / 8.) * smoothstep(remaining / 7.);
                            key[1] = json!(q(n(&key[1]) + yaw * w));
                            key[2] = json!(q(n(&key[2]) + pitch * w));
                        } else {
                            let lift = smoothstep((f - 3.) / 10.) * smoothstep((34. - f) / 12.);
                            key[2] = json!(q(n(&key[2]) + 4. * lift));
                        }
                    }
                    if clearance && tag == "offhand" {
                        let w = smoothstep((f + 38.) / 16.) * smoothstep((29. - f) / 16.);
                        let amount = if matches!(pass.window, Window::Return { guard: Some(_), .. })
                        {
                            0.105
                        } else {
                            0.12
                        };
                        key[1] = json!(q(n(&key[1]) + amount * arm * w));
                    }
                }
            }
            let next = n(&key[0]);
            if next <= prev {
                return None;
            }
            prev = next;
        }
    }
    Some(p)
}

// Only for a generated forward step with an existing joint range error.
// Give a bent leg time to unfold. The shape function sin(pi*u) vanishes
// at both ends. Its largest slope is pi, so the foot cannot reverse here.
fn hold_step(p: &mut Value) -> Option<f32> {
    let h = n(&p["rhythm"]["hit_time"]);
    let stride = p["end"]["move"][1].as_f64()? as f32;
    let step = p["steps"].as_array_mut()?.first_mut()?;
    if step["foot"] != "right"
        || step["to"] != "end"
        || step.get("via").is_some()
        || stride <= 0.
        || n(&step["plant"]) > h
    {
        return None;
    }
    let back = q(0.14 * stride) as f32;
    if back <= 0. || back * std::f32::consts::PI >= stride {
        return None;
    }
    step["via"] = json!([0., q(-back)]);
    Some(back)
}

// A forward stride uses a sinusoidal via offset along the original shoe
// path. At both contacts it vanishes. Keep the largest derivative below
// the stride length so the airborne foot never reverses direction.
pub(super) fn foot_arc(plan: &Value, amount: f32) -> Option<Value> {
    if plan.get("pivots").is_some()
        || (!plan["target"].is_null() && plan["rhythm"].get("grip_blend_s").is_none())
        || amount.abs() * std::f32::consts::PI >= 1.
    {
        return None;
    }
    let mut p = plan.clone();
    let forward = plan["end"]["move"][1].as_f64()? as f32;
    let steps = p["steps"].as_array_mut()?;
    let (index, offset) = match steps.as_slice() {
        [lead, trail] if lead["foot"] == "right" && trail["foot"] == "left" => (0, 0.),
        [approach, lead, trail]
            if approach["foot"] == "left"
                && lead["foot"] == "right"
                && trail["foot"] == "left"
                && n(&approach["plant"]) <= n(&trail["lift"]) =>
        {
            (2, approach["to"][1].as_f64()? as f32)
        }
        _ => return None,
    };
    let step = &mut steps[index];
    if step["to"] != "end" || step.get("via").is_some() || forward <= offset {
        return None;
    }
    let via = q((forward - offset) * amount);
    if via.abs() * std::f64::consts::PI >= (forward - offset) as f64 {
        return None;
    }
    step["via"] = json!([0., via]);
    Some(p)
}

// A short forearm on one side or a long, heavy lever on the other
// can put the free shoulder too far back or pull the body down too fast.
// Test these changes only on drafts with a corresponding body warning.
pub(super) fn balance(plan: &Value, arm: f32, free: bool, dip: bool) -> Option<Value> {
    let h = n(&plan["rhythm"]["hit_time"]);
    let mut p = plan.clone();
    if free {
        for row in p["offhand"].as_array_mut()? {
            if !row[1].is_number() {
                continue;
            }
            let f = (n(&row[0]) - h) * 60.;
            let w = smoothstep((f + 30.) / 15.) * smoothstep((40. - f) / 16.);
            row[3] = json!(q(n(&row[3]) + 0.125 * arm * w));
        }
    }
    if dip {
        for row in p["pelvis"].as_array_mut()? {
            if !row[1].is_number() || n(&row[2]) >= 0. {
                continue;
            }
            let f = (n(&row[0]) - h) * 60.;
            let w = smoothstep((f + 24.) / 8.) * smoothstep((20. - f) / 14.);
            row[2] = json!(q(n(&row[2]) * (1. - 0.22 * w)));
        }
    }
    Some(p)
}

const THRUST: &[Pass] = &[
    Pass::shift(1.18, 0.14, 3.),
    Pass::recover(false),
    Pass::shift(1.05, 0.12, 5.),
    Pass::follow(0.13, 6.),
    Pass::follow(0.175, -2.),
    Pass::shift(1.16, 0.17, 0.),
    Pass::shift(1.30, 0.12, 5.),
    Pass::shift(0.90, 0.12, 5.),
    Pass::shift(0.74, 0., 0.),
    Pass::direct(0.13, 6.),
    Pass::direct(0.1, 0.),
];
const IMPACT: &[Pass] = &[
    Pass::press(0.55),
    Pass::press(1.),
    Pass::shift(1.22, 0., 0.),
    Pass::shift(1.05, 0., 0.),
    Pass::shift(1.4, 0., 0.),
    Pass::shift(0.9, 0., 0.),
    Pass::shift(0.74, 0., 0.),
    Pass::fold(0.16),
    Pass::fold(0.06),
];

pub(super) fn align(
    plan: &Value,
    info: &Value,
    arm: f32,
    mut consider: impl FnMut(Value, &Value) -> Option<(Value, Value)>,
) -> Option<(Value, Value, Value)> {
    let kind = plan["rhythm"]["kind"].as_str()?;
    if plan.get("target").is_some_and(|t| !t.is_null())
        || info["strike"].is_object()
        || !matches!(kind, "thrust" | "impact")
        || n(&info["speed_fraction_at_hit"]) >= 0.80
        || !(arm > 0. && arm.is_finite())
    {
        return None;
    }
    let h = n(&plan["rhythm"]["hit_time"]);
    let early = (h * 60.).round() - info["peak"]["frame"].as_f64()? as f32;
    if !(1.0..=9.0).contains(&early) {
        return None;
    }
    let thrust = kind == "thrust";
    let choices = if thrust { THRUST } else { IMPACT };
    let mut best = None;
    let mut best_speed = 1.12 * n(&info["speed_at_hit"]);
    let mut extra = vec![];
    if thrust {
        extra.push((Pass::recover(true), false))
    }
    if thrust && n(&info["limits"]["range"]) > 0. {
        extra.push((Pass::recover(false), true));
    }
    if thrust {
        // Alternative guards only when the first family could not preserve
        // reach and a straight line of force without a warning.
        let guards = [
            Pass::guard(0.73, 0.06, 3., 0., [0., 10.]),
            Pass::guard(0.93, 0.145, -2., 1., [-12., 0.]),
            Pass::guard(0.68, 0.06, 3., 0., [-12., 0.]),
            Pass::guard(0.93, 0., 0., 0., [-12., 0.]),
            Pass::straight(0.95, 0.052, -3.),
            Pass::straight(0.88, 0.145, -2.),
        ];
        extra.extend(guards.map(|pass| (pass, false)));
    }
    for (pass, adjust_foot) in choices
        .iter()
        .copied()
        .map(|pass| (pass, false))
        .chain(extra)
    {
        if best.is_some()
            && (adjust_foot
                || matches!(
                    pass.window,
                    Window::Return {
                        clearance: true,
                        ..
                    }
                ))
        {
            break;
        }
        let Some(mut trial) = retime(plan, h, early, arm, pass) else {
            continue;
        };
        let back = if adjust_foot {
            let Some(d) = hold_step(&mut trial) else {
                continue;
            };
            d
        } else {
            0.
        };
        let Some((new, check)) = consider(trial, info) else {
            continue;
        };
        let speed = n(&check["speed_at_hit"]);
        let ratio = n(&check["speed_fraction_at_hit"]);
        let prior = &info["delivery"];
        let next = &check["delivery"];
        if speed <= best_speed
            || ratio < (n(&info["speed_fraction_at_hit"]) + 0.11).max(0.6)
            || n(&check["peak_speed"]) < 0.9 * n(&info["peak_speed"])
            || n(&next["hand_peak_leg_lengths_s"]) < 0.9 * n(&prior["hand_peak_leg_lengths_s"])
            || next["clipped"] == true
            || (n(&prior["hip_to_hand_30f"]) >= 0. && n(&next["hip_to_hand_30f"]) < 0.)
            || (thrust
                && n(&check["shaft_alignment_at_peak"])
                    < (n(&info["shaft_alignment_at_peak"]) - 0.025).min(0.96))
        {
            continue;
        }
        best_speed = speed;
        let dt = (early * pass.scale).min(7.);
        let mut delta = json!({
            "before_peak_frame":info["peak"]["frame"],
            "before_fraction":info["speed_fraction_at_hit"],
            "delay_frames":q(dt),
            "reach_arm_fraction":q(pass.reach),
            "turn_deg":q(pass.turn)
        });
        match pass.window {
            Window::Slide => {}
            Window::Drive {
                shoulder,
                shaft,
                compress,
                fold,
            } => {
                delta["shoulder_fraction"] = json!(q(shoulder));
                delta["shaft_delay_frames"] = json!(q(shaft));
                if compress > 0. {
                    delta["compress"] = json!(q(compress));
                }
                if fold > 0. {
                    delta["fold_arm_fraction"] = json!(q(fold));
                }
            }
            Window::Return {
                shaft,
                clearance,
                guard,
                compress,
            } => {
                if compress > 0. {
                    delta["compress"] = json!(q(compress));
                }
                delta["shaft_delay_frames"] = json!(q(shaft));
                if let Some([yaw, pitch]) = guard {
                    delta["guard_yaw_deg"] = json!(q(yaw));
                    delta["guard_pitch_deg"] = json!(q(pitch));
                    delta["offhand_arm_fraction"] = json!(0.105);
                } else {
                    delta["recovery_pitch_deg"] = json!(4.);
                }
                if clearance && guard.is_none() {
                    delta["offhand_arm_fraction"] = json!(0.12);
                }
            }
        }
        if adjust_foot {
            delta["step_via"] = json!(q(-back));
        }
        best = Some((new, check, delta));
        if ratio >= 0.93 {
            break;
        }
    }
    best
}

// With no external target, look for the part of the stroke that would
// cross a torso. This is a staging preference, not a contact test. For
// downward blows use height above the hips, for thrusts use the remaining
// forward travel (in the fixed shot axes) over the next 150 milliseconds.
pub(super) fn arrive(
    plan: &Value,
    info: &Value,
    leg: f32,
    arm: f32,
    mut consider: impl FnMut(Value, &Value) -> Option<(Value, Value)>,
) -> Option<(Value, Value, Value)> {
    let kind = plan["rhythm"]["kind"].as_str()?;
    if plan.get("target").is_some_and(|t| !t.is_null())
        || info["strike"].is_object()
        || !matches!(kind, "thrust" | "impact")
        || n(&info["speed_fraction_at_hit"]) < 0.73
        || !(leg.is_finite() && arm.is_finite() && leg > 0. && arm > 0.)
    {
        return None;
    }
    let down = kind == "impact";
    let measure = |v: &Value| -> Option<f32> {
        let path = &v["path"];
        let f = |i: usize, d: usize| path[i]["point_from_start"][d].as_f64().map(|x| x as f32);
        if down {
            if f(1, 1)? <= f(2, 1)? || f(3, 1)? >= f(2, 1)? {
                return None;
            }
            Some(path[2]["point_from_hub"][1].as_f64()? as f32 / leg)
        } else {
            if f(1, 2)? >= f(2, 2)? {
                return None;
            }
            Some((f(3, 2)? - f(2, 2)?) / arm)
        }
    };
    let (goal, threshold, quantity) = if down {
        // Keep the heavy head above the fist into the last stretch. A
        // free downstroke meets an upper body before it reaches the hips.
        (0.74, 0.94, "height_above_hips_legs")
    } else {
        (0.26, 0.45, "remaining_forward_arms")
    };
    let original = measure(info)?;
    if original <= threshold {
        return None;
    }
    let hit = n(&plan["rhythm"]["hit_time"]);
    let mut error = original - goal - 0.07;
    let mut best = None;
    // All offsets are expressed in 60 Hz units, including 30 Hz sources.
    // For a stab, move the whole fast interval. For a downstroke the
    // shoulder starts first. Keep the load in the hand and head until the
    // last eight frames; let them make up the distance through contact.
    let offsets = if down {
        [0.65, 1., 0.4, 1.5]
    } else {
        [1.25, 1.75, 0.65, 2.25]
    };
    for advance in offsets {
        let mut p = plan.clone();
        super::aim::shift_upper(&mut p, hit, -advance);
        if down {
            for (name, lag) in [("weapon", 1.), ("hand", 0.62)] {
                for (row, old) in p[name]
                    .as_array_mut()?
                    .iter_mut()
                    .zip(plan[name].as_array()?)
                {
                    if !row[1].is_number() {
                        continue;
                    }
                    let f = (n(&old[0]) - hit) * 60.;
                    let hold = lag * smoothstep((-f - 0.5) / 7.5);
                    let t = n(&row[0]);
                    row[0] = json!(q(t + hold * (n(&old[0]) - t)));
                }
            }
        }
        let Some((new, check)) = consider(p, info) else {
            continue;
        };
        let Some(position) = measure(&check) else {
            continue;
        };
        let fraction = n(&check["speed_fraction_at_hit"]);
        let next = &check["delivery"];
        let prior = &info["delivery"];
        if fraction < 0.68
            || position < 0.05
            || n(&check["peak_speed"]) < 0.94 * n(&info["peak_speed"])
            || n(&next["hand_peak_leg_lengths_s"]) < 0.94 * n(&prior["hand_peak_leg_lengths_s"])
            || next["clipped"] == true
            || n(&next["hip_to_hand_30f"]) < 0. && n(&prior["hip_to_hand_30f"]) >= 0.
            || !down
                && n(&check["shaft_alignment_at_peak"])
                    < (n(&info["shaft_alignment_at_peak"]) - 0.025).min(0.96)
        {
            continue;
        }
        let cost = (position - goal).abs()
            + 0.7 * (0.82 - fraction).max(0.)
            + if down { 0.15 * (1. - fraction) } else { 0. };
        if cost < error {
            error = cost;
            let data = json!({"measure":quantity,"before":q(original),"after":q(position),
                "advance_frames":q(advance),"before_fraction":info["speed_fraction_at_hit"]});
            best = Some((new, check, data));
            if cost < 0.07 {
                break;
            }
        }
    }
    best
}
#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> (Value, Value, Value) {
        let p = json!({"duration":2., "rhythm":{"hit_time":1.,"kind":"thrust"},"end":{"move":[0.,0.55]},
           "steps":[{"foot":"right","lift":0.35,"plant":0.89},{"foot":"left","lift":1.27,"plant":1.64}],
           "pelvis":[[0.5,0.,-0.04,0.]],"hips":[[0.95,15.,8.,0.]],"chest":[[0.96,27.,12.,0.]],
           "hand":[[0,"start"],[0.3,0.18,-0.34,0.1],[0.9,0.29,-0.24,0.39],[1.,0.08,-0.22,0.55],[1.6,0.08,-0.16,0.28],[2,"start"]],
           "weapon":[[0,"start"],[0.9,0.,4.],[1.,0.,-8.],[2,"start"]]});
        let old = json!({"peak":{"frame":55},"peak_speed":14.,"speed_at_hit":2.8,"speed_fraction_at_hit":0.2,
           "delivery":{"hip_to_hand_30f":1,"hand_peak_leg_lengths_s":13.},"shaft_alignment_at_peak":0.98});
        let mut after = old.clone();
        after["peak"]["frame"] = json!(60);
        after["speed_at_hit"] = json!(13.3);
        after["speed_fraction_at_hit"] = json!(0.95);
        (p, old, after)
    }
    #[test]
    fn move_the_fast_stroke_and_keep_the_marker_feet_and_guard() {
        let (p, old, new) = setup();
        let (q, _, delta) = align(&p, &old, 0.6, |v, _| Some((v, new.clone()))).unwrap();
        for name in ["steps", "duration", "end", "rhythm", "pelvis"] {
            assert_eq!(q[name], p[name]);
        }
        let hand = &q["hand"];
        for i in [0, 1, 4, 5] {
            assert_eq!(hand[i], p["hand"][i]);
        }
        let lag = n(&hand[2][0]) - 0.9;
        assert!((lag * 60. - n(&delta["delay_frames"])).abs() < 0.01);
        assert!(n(&q["hips"][0][0]) - 0.95 < lag);
        assert!(n(&q["chest"][0][0]) - 0.96 > 0.5 * lag);
        assert_eq!(q["weapon"][1][0], hand[2][0]);
        assert!(Vec3::new(n(&hand[2][1]), n(&hand[2][2]), n(&hand[2][3])).length() < 0.6);
        assert_eq!(p, setup().0);
    }
    #[test]
    fn a_fast_marker_does_not_justify_a_weaker_or_sideways_thrust() {
        let (p, a, b) = setup();
        for (field, value) in [
            ("peak_speed", json!(11.)),
            ("shaft_alignment_at_peak", json!(0.82)),
            ("delivery", json!({"clipped":true})),
        ] {
            let mut bad = b.clone();
            bad[field] = value;
            assert!(align(&p, &a, 0.6, |v, _| Some((v, bad.clone()))).is_none());
        }
    }
    #[test]
    fn target_contact_and_correctly_timed_strokes_skip_the_extra_pass() {
        let (mut p, old, good) = setup();
        assert!(align(&p, &good, 0.6, |_, _| unreachable!()).is_none());
        p["target"] = json!({"distance":1.3,"height":[0.6,1.1],"radius":0.1});
        assert!(align(&p, &old, 0.6, |_, _| unreachable!()).is_none());
    }
    #[test]
    fn compress_the_fast_interval_without_shortening_the_clip() {
        let (mut p, old, new) = setup();
        p["rhythm"]["kind"] = json!("impact");
        p["offhand"] = json!([[0, "start"], [1., -0.1, -0.2, -0.15], [2, "start"]]);
        let (cut, _, settings) = align(&p, &old, 0.6, |v, _| Some((v, new.clone()))).unwrap();
        assert_eq!(settings["compress"], json!(0.12));
        let dt = n(&cut["weapon"][2][0]) - n(&cut["weapon"][1][0]);
        assert!((dt - 0.088).abs() < 0.0001);
        assert_eq!(cut["weapon"][1][0], cut["hand"][2][0]);
        assert_eq!(cut["weapon"][3], p["weapon"][3]);
        assert_eq!(cut["hand"][0], p["hand"][0]);
        assert_eq!(cut["steps"], p["steps"]);
        assert_eq!(cut["rhythm"], p["rhythm"]);
    }

    #[test]
    fn fold_before_a_strike_and_open_along_the_same_plane() {
        let (mut p, _, _) = setup();
        p["offhand"] = json!([]);
        p["hand"][1] = json!([0.66, 0.24, 0.32, 0.3]);
        let out = retime(&p, 1., 5., 0.6, Pass::fold(0.16)).unwrap();
        let v = |a: &Value| Vec3::new(n(&a[1]), n(&a[2]), n(&a[3]));
        let before = v(&p["hand"][1]);
        let after = v(&out["hand"][1]);
        assert!((before.length() - after.length() - 0.096).abs() < 0.0002);
        assert!(before.normalize().distance(after.normalize()) < 0.0004);
        assert_eq!(v(&p["hand"][3]), v(&out["hand"][3]));
        assert_eq!(out["hand"][4], p["hand"][4]);
    }

    #[test]
    fn recovery_lifts_the_tip_and_only_clears_the_free_arm_when_needed() {
        let (mut p, _, _) = setup();
        p["offhand"] = json!([[0, "start"], [1., -0.1, -0.2, -0.15], [2, "start"]]);
        p["weapon"]
            .as_array_mut()
            .unwrap()
            .insert(3, json!([1.25, 0., 3.]));
        let a = retime(&p, 1., 5., 0.6, Pass::recover(false)).unwrap();
        let b = retime(&p, 1., 5., 0.6, Pass::recover(true)).unwrap();
        assert_eq!(n(&b["weapon"][3][2]), 7.);
        assert_eq!(a["weapon"], b["weapon"]);
        assert_eq!(a["hand"], b["hand"]);
        assert_eq!(a["offhand"][1][1], p["offhand"][1][1]);
        assert!((n(&b["offhand"][1][1]) - n(&a["offhand"][1][1]) - 0.072).abs() < 0.0001);
        for tag in ["weapon", "offhand", "hand", "hips", "chest"] {
            assert!(b[tag]
                .as_array()
                .unwrap()
                .windows(2)
                .all(|t| n(&t[0][0]) < n(&t[1][0])));
        }
        assert_eq!(b["offhand"][2], p["offhand"][2]);
    }

    #[test]
    fn guard_changes_the_late_return_and_keeps_the_load_and_end_keys() {
        let (mut p, _, _) = setup();
        p["offhand"] = json!([[0, "start"], [1., -0.1, -0.2, -0.15], [2, "start"]]);
        p["weapon"] = json!([
            [0, "start"],
            [0.92, 8., 3.],
            [1.72, 2., -5.],
            [1.97, 1., 0.],
            [2, "start"]
        ]);
        let pass = Pass::guard(0.73, 0.06, 3., 0., [-6., 10.]);
        let out = retime(&p, 1., 5., 0.6, pass).unwrap();
        for i in [0, 4] {
            assert_eq!(out["weapon"][i], p["weapon"][i]);
        }
        assert_eq!(out["weapon"][1][1], 8.);
        assert_eq!(out["weapon"][1][2], 3.);
        assert_eq!(out["weapon"][2], json!([1.72, -4., 5.]));
        assert!(n(&out["weapon"][3][2]) > 0. && n(&out["weapon"][3][2]) < 2.);
        assert!((n(&out["offhand"][1][1]) + 0.037).abs() < 0.0001);
        for tag in ["steps", "duration", "rhythm", "end", "pelvis"] {
            assert_eq!(out[tag], p[tag]);
        }
    }

    #[test]
    fn a_return_guard_requires_a_fresh_clean_preview() {
        let (mut p, old, good) = setup();
        p["offhand"] = json!([]);
        p["weapon"]
            .as_array_mut()
            .unwrap()
            .insert(3, json!([1.75, 4., 0.]));
        let accept_lift =
            |r: Value, _: &Value| (n(&r["weapon"][3][2]) > 9.).then_some((r, good.clone()));
        let (_, _, delta) = align(&p, &old, 0.6, accept_lift).unwrap();
        assert_eq!(delta["guard_pitch_deg"], 10.);
        assert_eq!(delta["guard_yaw_deg"], 0.);
        assert!(align(&p, &old, 0.6, |_, _| None).is_none());
    }

    fn strike_path(y: f32, z: f32) -> Value {
        json!([{},{"point_from_start":[0.,2.4,0.3]},{
         "point_from_hub":[0.,y,1.25],"point_from_start":[0.,1.,1.0]
        },{"point_from_start":[0.,-0.2,1.+z]}])
    }

    #[test]
    fn stage_the_downstroke_over_the_torso_without_losing_the_stroke() {
        let (mut p, _, mut old) = setup();
        p["rhythm"]["kind"] = json!("impact");
        old["path"] = strike_path(1.3, 0.);
        let mut bad = old.clone();
        bad["path"] = strike_path(0.35, 0.);
        bad["speed_fraction_at_hit"] = json!(0.49);
        assert!(arrive(&p, &old, 1., 0.68, |v, _| Some((v, bad.clone()))).is_none());
        let mut mid = old.clone();
        mid["path"] = strike_path(0.37, 0.);
        mid["speed_fraction_at_hit"] = json!(0.82);
        let (out, _, note) = arrive(&p, &old, 1., 0.68, |v, _| Some((v, mid.clone()))).unwrap();
        assert_eq!(note["measure"], "height_above_hips_legs");
        assert_eq!(note["after"], 0.37);
        assert!(n(&out["weapon"][2][0]) < 1.);
        for name in ["steps", "rhythm", "end", "duration", "pelvis"] {
            assert_eq!(out[name], p[name]);
        }
        // The same absolute height can already suit a much taller figure.
        assert!(arrive(&p, &old, 2., 1., |_, _| unreachable!()).is_none());
        p["target"] = json!({"distance":1.3});
        assert!(arrive(&p, &old, 1., 0.68, |_, _| unreachable!()).is_none());
    }

    #[test]
    fn thrust_still_has_room_to_drive_forward_after_the_marker() {
        let (p, _, mut old) = setup();
        old["path"] = strike_path(0.23, 0.45);
        let mut next = old.clone();
        next["path"] = strike_path(0.3, 0.15);
        let (_, _, note) = arrive(&p, &old, 1., 0.6, |v, _| Some((v, next.clone()))).unwrap();
        assert_eq!(note["measure"], "remaining_forward_arms");
        assert_eq!(note["after"], 0.25);
        next["path"] = strike_path(0.2, -0.05);
        assert!(arrive(&p, &old, 1., 0.6, |v, _| Some((v, next.clone()))).is_none());
        old["path"] = Value::Null;
        assert!(arrive(&p, &old, 1., 0.6, |_, _| unreachable!()).is_none());
    }

    #[test]
    fn striding_foot_changes_the_airborne_path_without_moving_either_contact() {
        let (mut p, _, _) = setup();
        p["steps"][0]["to"] = json!("end");
        p["steps"][1]["to"] = json!("end");
        let first = foot_arc(&p, -0.1).unwrap();
        assert_eq!(first["steps"][0]["via"], json!([0., -0.055]));
        assert!(foot_arc(&first, -0.1).is_none());
        assert!(foot_arc(&p, 0.33).is_none());
        p["steps"].as_array_mut().unwrap().insert(
            0,
            json!({"foot":"left","plant":0.3,"lift":0.1,"to":[0.,0.15]}),
        );
        let mut tail = foot_arc(&p, 0.18).unwrap();
        assert_eq!(tail["steps"][2]["via"], json!([0., 0.072]));
        tail["steps"][2].as_object_mut().unwrap().remove("via");
        assert_eq!(tail, p);
        p["target"] = json!({"distance":1.});
        assert!(foot_arc(&p, 0.18).is_none());
    }

    #[test]
    fn heavy_head_stays_up_while_the_shoulders_start() {
        let (mut p, _, mut v) = setup();
        p["rhythm"]["kind"] = json!("impact");
        p["chest"] = json!([
            [0, "start"],
            [0.85, 10., 5., 3.],
            [1., -8., 4., 0.],
            [2., "start"]
        ]);
        p["weapon"] = json!([[0, "start"], [0.85, 6., 114.], [1., 0., 30.], [2., "start"]]);
        v["path"] = strike_path(1.5, 0.);
        let mut check = v.clone();
        check["path"] = strike_path(0.76, 0.);
        let (out, _, _) = arrive(&p, &v, 1., 0.6, |t, _| Some((t, check.clone()))).unwrap();
        assert_eq!(n(&out["weapon"][1][0]), 0.85);
        assert!(n(&out["chest"][1][0]) < 0.85);
        assert!(n(&out["weapon"][2][0]) < 1.);
        for key in ["steps", "rhythm", "pelvis", "end"] {
            assert_eq!(p[key], out[key]);
        }
    }

    #[test]
    fn support_correction_changes_only_the_middle_of_an_unshaped_forward_step() {
        let (mut p, mut old, good) = setup();
        p["steps"][0]["to"] = json!("end");
        let compare =
            |v: Value, _: &Value| v["steps"][0]["via"].is_array().then(|| (v, good.clone()));
        assert!(align(&p, &old, 0.6, compare).is_none());
        old["limits"] = json!({"range":1});
        p["offhand"] = json!([]);
        let (mut out, _, note) = align(&p, &old, 0.6, compare).unwrap();
        assert_eq!(note["step_via"], out["steps"][0]["via"][1]);
        assert_eq!(note["step_via"], json!(-0.077));
        assert!(hold_step(&mut out).is_none());
        out["steps"][0].as_object_mut().unwrap().remove("via");
        for tag in ["steps", "end", "rhythm", "pelvis"] {
            assert_eq!(out[tag], p[tag]);
        }
        for (tag, value) in [
            ("foot", json!("left")),
            ("to", json!([0., 0.44])),
            ("plant", json!(1.1)),
        ] {
            let mut edited = p.clone();
            edited["steps"][0][tag] = value;
            assert!(hold_step(&mut edited).is_none());
        }
    }

    #[test]
    fn free_shoulder_and_dip_corrections_leave_the_weapon_and_foot_goals_intact() {
        let (mut p, _, _) = setup();
        p["offhand"] = json!([[0, "start"], [1., -0.1, -0.2, -0.15], [2, "start"]]);
        p["pelvis"] = json!([
            [0, "start"],
            [1., 0., -0.1, 0.],
            [1.18, 0., 0.06, 0.],
            [2, "start"]
        ]);
        let out = balance(&p, 0.6, true, true).unwrap();
        assert_eq!(n(&out["offhand"][1][3]), -0.075);
        assert_eq!(n(&out["pelvis"][1][2]), -0.078);
        assert_eq!(out["pelvis"][2], p["pelvis"][2]);
        assert_eq!(
            balance(&p, 0.6, false, true).unwrap()["offhand"],
            p["offhand"]
        );
        assert_eq!(
            balance(&p, 0.6, true, false).unwrap()["pelvis"],
            p["pelvis"]
        );
        for tag in ["steps", "end", "rhythm", "weapon", "hand"] {
            assert_eq!(out[tag], p[tag]);
        }
    }
}
