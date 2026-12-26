//! Aim a generated draft before baking it, without editing an authored
//! plan. Upper body, hand path and implement turn through the same arc.
//! When a side step is too costly, the legs can take a smaller angle.
use super::draft::q;
use crate::compose::{smoothstep, ComposeReport};
use crate::overlay::Target;
use serde_json::{json, Value};

pub(super) struct Aim<'a> {
    target: &'a Value,
    heading: f32,
    distance: f32,
    hit: f32,
    duration: f32,
}

#[derive(Clone, Copy, Default)]
pub(super) struct Adjustment {
    pub step_turn: f32,
    pub yaw: f32,
    pub pitch: f32,
    pub advance: f32,
    pub delay_frames: f32,
}

fn rotate(x: f32, z: f32, deg: f32) -> (f32, f32) {
    let (s, c) = deg.to_radians().sin_cos();
    (x * c + z * s, z * c - x * s)
}

impl<'a> Aim<'a> {
    pub fn read(request: &'a Value, hit: f32, duration: f32) -> Result<Option<Self>, String> {
        let target = &request["target"];
        let Some(t) = Target::read(target)? else {
            return Ok(None);
        };
        let heading = (t.angle + 180.).rem_euclid(360.) - 180.;
        Ok(Some(Self {
            target,
            heading: heading.clamp(-38., 38.),
            distance: t.distance,
            hit,
            duration,
        }))
    }

    fn apply(&self, p: &mut Value, step_turn: f32, turn: f32, pitch: f32, advance: f32) {
        let number = |v: &Value| v.as_f64().unwrap_or(0.) as f32;
        let end = &mut p["end"]["move"];
        let (x, z) = rotate(number(&end[0]), number(&end[1]), step_turn);
        let (dx, dz) = rotate(0., advance, self.heading);
        *end = json!([q(x + dx), q(z + dz)]);
        for step in p["steps"].as_array_mut().into_iter().flatten() {
            let dest = &mut step["to"];
            if dest.as_array().is_some_and(|v| v.len() == 2) {
                let (x, z) = rotate(number(&dest[0]), number(&dest[1]), step_turn);
                *dest = json!([q(x), q(z)]);
            }
        }
        for tag in ["hand", "pelvis", "look", "chest", "hips", "weapon"] {
            for row in p[tag].as_array_mut().into_iter().flatten() {
                // Leave both anchors and the off hand (in chest space) alone.
                if !row[1].is_number() {
                    continue;
                }
                let t = number(&row[0]);
                let amount = smoothstep(t / (self.hit * 0.65))
                    * smoothstep((self.duration - t) / ((self.duration - self.hit) * 0.65));
                if tag == "hand" || tag == "pelvis" {
                    let yaw = if tag == "hand" { turn } else { step_turn };
                    let (x, z) = rotate(number(&row[1]), number(&row[3]), yaw * amount);
                    row[1] = json!(q(x));
                    row[3] = json!(q(z));
                } else {
                    row[1] = json!(q(number(&row[1]) + turn * amount));
                    if tag == "weapon" {
                        let weight = smoothstep((t - self.hit + 0.25) / 0.15)
                            * smoothstep((self.hit + 0.25 - t) / 0.15);
                        row[2] = json!(q(number(&row[2]) + pitch * weight));
                    }
                }
            }
        }
    }

    pub fn prepare(&self, p: &mut Value) {
        p["target"] = self.target.clone();
        p["strike"] = json!({"time":q(self.hit),"window":0.1});
        self.apply(p, self.heading, self.heading, 0., 0.);
    }

    pub fn propose(&self, report: &ComposeReport, leg: f32, reach: f32) -> Vec<Adjustment> {
        let mut result = Vec::new();
        let Some(measure) = &report.strike else {
            return result;
        };
        if self.heading.abs() > 1. {
            for share in [0.8, 0.55] {
                result.push(Adjustment {
                    step_turn: self.heading * (share - 1.),
                    ..Adjustment::default()
                });
            }
        }
        // Project the observed high-speed miss onto the target axes.
        // Height is corrected by a bounded change in pitch, extra distance
        // by a step. A weapon at the zenith is not an aiming direction.
        let shift = &measure["drive"]["to_axis_m"];
        if shift.is_array() && measure["contact"]["fast"] != true {
            let d = |i: usize| shift[i].as_f64().unwrap_or_default() as f32;
            let yaw = d(0)
                .atan2(self.distance.max(leg * 0.5))
                .to_degrees()
                .clamp(-10., 10.);
            let pitch = d(1)
                .atan2(reach.max(leg * 0.25))
                .to_degrees()
                .clamp(-14., 14.);
            let advance = (d(2) * 1.1).clamp(-0.15 * leg, 0.15 * leg);
            let correction = Adjustment {
                yaw,
                pitch,
                advance,
                ..Adjustment::default()
            };
            // A descending stroke often has plenty of vertical travel
            // left at the high-speed sample. Turning the whole swing
            // alone can restore contact without driving it into the floor.
            if yaw.abs() > 0.6 {
                result.push(Adjustment {
                    yaw: yaw * 0.75,
                    ..Adjustment::default()
                });
            }
            result.push(correction);
            result.push(Adjustment {
                pitch: 0.65 * pitch,
                advance: 0.6 * advance,
                yaw: 0.6 * yaw,
                ..correction
            });
            if self.heading.abs() > 1. {
                result.push(Adjustment {
                    step_turn: -0.20 * self.heading,
                    ..correction
                });
            }
        }
        result
    }
    pub fn amend(&self, original: &Value, delta: Adjustment) -> Value {
        let mut plan = original.clone();
        self.apply(
            &mut plan,
            delta.step_turn,
            delta.yaw,
            delta.pitch,
            delta.advance,
        );
        if delta.delay_frames != 0. {
            self.shift(&mut plan, delta.delay_frames);
        }
        plan
    }
    pub fn description(&self, delta: Adjustment, unit: f32) -> Value {
        json!({"body_turn_deg":self.heading+delta.yaw,"step_turn_deg":self.heading+delta.step_turn,
            "pitch_delta_deg":delta.pitch,"step_delta_m":delta.advance*unit, "timing_delta_frames":delta.delay_frames})
    }
}

impl Adjustment {
    pub fn combined(mut self, change: Adjustment) -> Self {
        self.yaw += change.yaw;
        self.pitch += change.pitch;
        self.step_turn += change.step_turn;
        self.advance += change.advance;
        self.delay_frames += change.delay_frames;
        self
    }
}

fn scalar(v: &Value) -> f32 {
    v.as_f64().unwrap_or_default() as f32
}

// Rank only equally safe poses. The first surface and the moving point on
// that surface matter more than whether the centreline eventually went
// through the target. A blade can still cut away from its very tip.
pub(super) fn contact_cost(review: &Value) -> f32 {
    let c = &review["surface_contact"];
    if !c.is_object() {
        return 0.;
    }
    if c["any"] != true {
        return 2.8 + scalar(&c["min_gap_m"]).min(1.);
    }
    let extent = scalar(&c["position_along_shaft"]);
    let side = match c["first_side"].as_str() {
        Some("back_spine" | "flat") => 2.,
        _ => 0.,
    };
    let desired = if review["kind"] == "thrust" {
        0.97
    } else {
        0.72
    };
    let position = 3.2 * (desired - extent).clamp(0., 1.);
    let lag = scalar(&c["first_offset_ms"]).abs();
    let miss_time = if c["touching_at_start"] == true {
        1.5
    } else {
        0.018 * (lag - 4.).max(0.)
    };
    let normal = match (
        c["first_speed_m_s"].as_f64(),
        c["closing_speed_m_s"].as_f64(),
    ) {
        (Some(speed), Some(closing)) if speed > 1e-4 => {
            let weight = if review["kind"] == "sweep" { 0.4 } else { 0.88 };
            weight * (0.86 - (closing / speed) as f32).clamp(0., 1.)
        }
        _ => 0.,
    };
    let delivery = 0.4 * (0.91 - scalar(&review["speed_fraction_at_hit"])).max(0.);
    let surface = if review["kind"] == "thrust" {
        0.
    } else {
        4. * (0.82 - c["face"]["edge_fraction"].as_f64().unwrap_or(1.) as f32).clamp(0., 1.)
    };
    let motion = 0.7 * (0.8 - c["speed_fraction_first"].as_f64().unwrap_or(1.) as f32).max(0.);
    side + position + miss_time + normal + delivery + surface + motion
}

// A 7f shift over the two 14f smoothstep ramps preserves key order.
pub(super) fn shift_upper(p: &mut Value, hit: f32, delay: f32) {
    for (tag, fraction) in [
        ("hips", 0.48),
        ("chest", 0.84),
        ("offhand", 0.84),
        ("hand", 1.),
        ("weapon", 1.),
    ] {
        for row in p[tag].as_array_mut().into_iter().flatten() {
            if !row[1].is_number() {
                continue;
            }
            let t = scalar(&row[0]);
            let offset = (t - hit) * 60.;
            let weight = smoothstep((24. - offset.abs()) / 14.);
            row[0] = json!(q(t + fraction * weight * delay / 60.));
        }
    }
}

impl Aim<'_> {
    // Move a short interval of the attack, preserving the press of the
    // feet, the authored strike marker, recovery and the two endpoints.
    // A 4.5f shift over the 14f cubic ramp stays strictly monotonic.
    fn shift(&self, p: &mut Value, delay: f32) {
        shift_upper(p, self.hit, delay.clamp(-3.5, 4.5));
    }
    pub fn alignment(&self, review: &Value, leg: f32, reach: f32) -> Vec<Adjustment> {
        let c = &review["surface_contact"];
        if c["any"] != true || c["touching_at_start"] == true {
            return Vec::new();
        }
        let extent = scalar(&c["position_along_shaft"]);
        let kind = review["kind"].as_str().unwrap_or_default();
        let mut opts = Vec::new();
        let scale = match kind {
            "impact" => 1.22,
            "thrust" => 1.15,
            _ => 1.,
        };
        let lag = (-0.06 * scalar(&c["first_offset_ms"]) * scale).clamp(-3.5, 4.5);
        let delay = Adjustment {
            delay_frames: lag,
            ..Adjustment::default()
        };
        if kind == "thrust" && extent < 0.94 {
            // A skewed thrust may meet the flank of the blade first.
            // Rotate the torso and the implement together before launch;
            // a better-aligned point will often arrive much earlier.
            for yaw in [-4., 4.] {
                opts.push(Adjustment {
                    yaw,
                    ..Adjustment::default()
                });
            }
        } else if kind != "thrust" && extent < 0.72 {
            let advance = ((extent - 0.78) * reach).clamp(-leg * 0.22, 0.);
            opts.push(Adjustment { advance, ..delay });
        }
        if lag.abs() > 0.23 {
            opts.push(delay);
        }
        opts
    }
}

// Use the actual protrusion on an axe, the leading point on a spear or
// the height error of a curved cut. The longitudinal component of a
// thrust is already closing; adding it to the step would cause overshoot.
impl Aim<'_> {
    pub fn steer(
        &self,
        review: &Value,
        prior: Adjustment,
        unit: f32,
        leg: f32,
        reach: f32,
    ) -> Vec<Adjustment> {
        let c = &review["surface_contact"];
        let mut out = Vec::new();
        if c["any"] != true || c["touching_at_start"] == true {
            return out;
        }
        let face = &c["face"];
        let gap = scalar(&c["first_offset_ms"]);
        let along = scalar(&c["position_along_shaft"]);
        let toward = scalar(&c["closing_speed_m_s"]) / scalar(&c["first_speed_m_s"]).max(1e-4);
        let exposed = face["edge_fraction"].as_f64().unwrap_or(1.) as f32;
        let kind = review["kind"].as_str().unwrap_or_default();
        let flat = matches!(c["first_side"].as_str(), Some("flat" | "back_spine"));
        let lateral = &c["first_to_axis_m"];
        let foot = leg * unit;
        let hand = reach * unit;
        let yaw = |x: f32| {
            x.atan2((self.distance - 0.64 * foot).max(0.5 * foot))
                .to_degrees()
                .clamp(-6., 6.)
        };
        let pitch = |y: f32| y.atan2(hand.max(0.3 * foot)).to_degrees().clamp(-6., 6.);
        let delay = (-0.06 * gap).clamp(-3.5 - prior.delay_frames, 4.5 - prior.delay_frames);
        let mut add = |turn: f32, tilt: f32, step: f32, lag: f32| {
            let aim = Adjustment {
                yaw: turn.clamp(-12. - prior.yaw, 12. - prior.yaw),
                pitch: tilt.clamp(-16. - prior.pitch, 16. - prior.pitch),
                advance: step.clamp(
                    -0.44 * foot - prior.advance * unit,
                    0.2 * foot - prior.advance * unit,
                ) / unit,
                delay_frames: lag.clamp(-3.5 - prior.delay_frames, 4.5 - prior.delay_frames),
                ..Adjustment::default()
            };
            if (aim.yaw.abs()
                + aim.pitch.abs()
                + aim.delay_frames.abs()
                + 90. * aim.advance.abs() / leg)
                > 0.1
                && !out.iter().any(|a: &Adjustment| {
                    (a.yaw - aim.yaw).abs()
                        + (a.pitch - aim.pitch).abs()
                        + (a.delay_frames - aim.delay_frames).abs()
                        + 90. * (a.advance - aim.advance).abs() / leg
                        < 0.3
                })
            {
                out.push(aim);
            }
        };
        if kind == "thrust" {
            let side = yaw(scalar(&lateral[0]));
            let loft = pitch(scalar(&lateral[1]));
            if toward < 0.84 || along < 0.95 || gap.abs() > 22. {
                add(0.84 * side, 0.65 * loft, 0., delay * 0.8);
                add(
                    side,
                    0.75 * loft + if loft >= 0. { 2.5 } else { -2.5 },
                    0.,
                    delay,
                );
                if toward < 0.65 || along < 0.9 {
                    add(side * 1.2, 0., 0., 0.);
                }
            }
        } else if kind == "sweep" {
            if toward < 0.73 || flat || along < 0.65 {
                let loft = pitch(scalar(&lateral[1]));
                let shorten = ((along - 0.69) * hand).clamp(-0.14 * foot, 0.);
                let tilt = if loft.abs() > 1. { loft } else { 0. };
                add(0., tilt, shorten, delay);
                add(0.62 * yaw(scalar(&lateral[0])), tilt, shorten, delay);
            }
        } else if kind == "impact" && (exposed < 0.78 || toward < 0.7 || flat || gap.abs() > 20.) {
            let dir = if face.is_object() {
                &face["lead_to_axis_m"]
            } else {
                lateral
            };
            let side = yaw(scalar(&dir[0]));
            let step = if exposed < 0.78 {
                (1.15 * scalar(&dir[2])).clamp(-0.26 * foot, -0.05 * foot)
            } else {
                (-0.08 * foot).min(scalar(&dir[2]))
            };
            add(side, 0., step, delay);
            add(side, 0., step, if delay > 1. { 0.86 * delay } else { 0. });
            if flat || toward < 0.6 || exposed < 0.72 {
                add(
                    side * 0.72,
                    0.,
                    (step - 0.065 * foot).max(-0.3 * foot),
                    delay * 0.92,
                );
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn first_contact_timing_preserves_authority_and_monotonic_tracks() {
        let req = json!({"target":{"distance":1.8,"height":1.2}});
        let aim = Aim::read(&req, 0.5, 1.).unwrap().unwrap();
        for delay in [-3.5, 4.5] {
            let mut plan = json!({"rhythm":{"hit_time":0.5,"strength":0.8},"strike":{"time":0.5},
                "steps":[{"plant":0.46}],"hand":[[0,"start"]],"weapon":[[0,"start"]],"hips":[[0,"start"]]});
            for i in 1..60 {
                for tag in ["hips", "hand", "weapon"] {
                    plan[tag]
                        .as_array_mut()
                        .unwrap()
                        .push(json!([i as f64 / 60., 1, 0, 0]));
                }
            }
            for tag in ["hips", "hand", "weapon"] {
                plan[tag].as_array_mut().unwrap().push(json!([1, "start"]));
            }
            let old = plan.clone();
            aim.shift(&mut plan, delay);
            for tag in ["steps", "rhythm", "strike"] {
                assert_eq!(plan[tag], old[tag]);
            }
            for tag in ["hips", "hand", "weapon"] {
                let keys = plan[tag].as_array().unwrap();
                assert!(keys
                    .windows(2)
                    .all(|pair| scalar(&pair[0][0]) < scalar(&pair[1][0])));
                assert_eq!(keys[0], old[tag][0]);
                assert_eq!(keys[60], old[tag][60]);
            }
            assert_eq!(plan["weapon"][30], plan["hand"][30]);
            assert!((scalar(&plan["hand"][30][0]) - 0.5 - delay / 60.).abs() < 0.0001);
        }
    }

    #[test]
    fn first_contact_prefers_a_moving_point_to_a_graze_or_early_overlap() {
        let value = json!({"kind":"sweep","speed_fraction_at_hit":0.9,
            "surface_contact":{"any":true,"first_offset_ms":0,"position_along_shaft":0.79,
              "first_side":"outer","first_speed_m_s":8.,"closing_speed_m_s":7.}});
        let best = contact_cost(&value);
        for (field, bad) in [
            ("position_along_shaft", json!(0.2)),
            ("first_side", json!("back_spine")),
            ("first_side", json!("flat")),
            ("first_offset_ms", json!(58.)),
            ("touching_at_start", json!(true)),
            ("closing_speed_m_s", json!(0.4)),
            ("any", json!(false)),
        ] {
            let mut v = value.clone();
            v["surface_contact"][field] = bad;
            assert!(contact_cost(&v) > best, "{field}");
        }
        assert_eq!(contact_cost(&json!({"kind":"thrust"})), 0.);
    }

    #[test]
    fn body_and_grip_turn_together_and_preserve_times_and_length() {
        let request = json!({"target":{"distance":2.3,"angle":25,"height":1.2,"radius":0.18}});
        let aim = Aim::read(&request, 1., 2.).unwrap().unwrap();
        let mut p = json!({"steps":[{"to":[0.,0.2]},{"to":"end"}],"end":{"move":[0.,0.8]},"hand":[[0,"start"],[1,0.,-0.2,0.6],[2,"start"]],
            "chest":[[1,12,0,0]],"weapon":[[1,4,8]],"offhand":[[1,-0.1,0.,0.2]]});
        let before = p.clone();
        aim.prepare(&mut p);
        let d = Adjustment {
            step_turn: -9.,
            ..Adjustment::default()
        };
        let next = aim.amend(&p, d);
        assert_eq!(next["target"], request["target"]);
        assert_eq!(next["hand"][0], before["hand"][0]);
        assert_eq!(next["hand"][2], before["hand"][2]);
        assert_eq!(next["offhand"], before["offhand"]);
        assert_eq!(next["strike"]["time"], 1.);
        assert_eq!(next["weapon"][0][1], 29.);
        assert_eq!(next["chest"][0][1], 37.);
        assert_eq!(next["hand"], p["hand"]);
        assert_eq!(next["steps"][1]["to"], "end");
        assert!(
            (next["steps"][0]["to"][0].as_f64().unwrap() - 0.2 * 16f64.to_radians().sin()).abs()
                < 0.0002
        );
        let v = &next["hand"][1];
        assert!((v[1].as_f64().unwrap().hypot(v[3].as_f64().unwrap()) - 0.6).abs() < 1e-4);
        assert!(next["end"]["move"][0].as_f64() < p["end"]["move"][0].as_f64());
    }
}
