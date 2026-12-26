//! A small gathering step lets the rear foot push without stretching a
//! planted leg. Rise as the trailing foot settles, then return to guard.
//! This operates only on a fresh draft, before target alignment and IK.
use super::draft::q;
use crate::compose::smoothstep;
use glam::Vec3;
use serde_json::{json, Value};

pub(super) const MIN_SECONDS: f32 = 2.1;

fn number(v: &Value) -> f32 {
    v.as_f64().unwrap_or(0.) as f32
}

struct Beat {
    lag: f32,
    torso: f32,
    plant: f32,
    strength: f32,
}

impl Beat {
    // Offset in frames at 60 Hz. In a thrust keep the arm still reaching
    // beyond the marker. In a sweep carry the head through the same arc.
    fn read(kind: &str, ratio: f32) -> Self {
        match kind {
            "thrust" => Self {
                lag: 6.,
                torso: 0.8,
                plant: 4.5,
                strength: 0.35,
            },
            "impact" => Self {
                lag: 5.,
                torso: 0.74,
                plant: 3.,
                strength: 0.48,
            },
            _ => Self {
                lag: 0.8,
                torso: 0.82,
                plant: 0.,
                strength: 0.8 - 0.26 * ((ratio - 0.57) / 0.45).clamp(0., 1.),
            },
        }
    }

    fn turn_at(&self, kind: &str, tag: &str, f: f32) -> f32 {
        let rel = f + if kind == "sweep" { 1. } else { 5. };
        let (lag, turn) = match tag {
            "hips" => (0.3, 0.5),
            "chest" => (0.72, 1.),
            "offhand" => (0.65, 0.5),
            _ => (1., 0.),
        };
        let mut t = f
            + (lag * self.lag + rel * turn * (self.torso - 1.))
                * smoothstep((24. - rel.abs()) / 12.);
        if kind == "thrust" && matches!(tag, "chest" | "offhand") {
            t += 2.5 * smoothstep((17. - (t + 4.).abs()) / 9.);
        }
        t
    }
}

fn move_hand(key: &mut Value, kind: &str, arm: f32, f: f32) {
    if kind == "sweep" {
        return;
    }
    let hand = Vec3::new(number(&key[1]), number(&key[2]), number(&key[3]));
    // Start opening the elbow while there is still some rotation left in
    // the shoulder. Limited surplus length keeps the grip clear of lockout.
    let reach = if kind == "thrust" {
        0.16 * smoothstep((f + 16.) / 7.) * smoothstep((0.8 - f) / 6.)
    } else {
        0.01 * smoothstep((f + 19.) / 7.) * smoothstep((3. - f) / 8.)
    };
    let cap = if kind == "thrust" { 0.989 } else { 0.992 };
    let v = hand.normalize_or_zero() * (hand.length() + reach * arm).min(cap * arm);
    let turn = if kind == "thrust" {
        5. * smoothstep((f + 14.) / 5.) * smoothstep((1. - f) / 6.)
    } else {
        0.
    };
    let (s, c) = turn.to_radians().sin_cos();
    key[1] = json!(q(v.x * c + v.z * s));
    key[2] = json!(q(v.y));
    key[3] = json!(q(v.z * c - v.x * s));
}

pub(super) fn apply(p: &mut Value, kind: &str, arm: f32, leg: f32, use_strength: bool) {
    let hit = number(&p["rhythm"]["hit_time"]);
    let time = |f: f32| q(hit + f / 60.);
    let beat = Beat::read(kind, arm / leg);
    if use_strength {
        p["rhythm"]["strength"] = json!(q(beat.strength));
    }
    p["end"]["move"][1] = json!(q(1.17 * leg));
    p["steps"] = json!([
        {"foot":"left","lift":time(-50.),"plant":time(-31.),"height":q(0.061*leg),"to":[0.,q(0.23*leg)]},
        {"foot":"right","lift":time(-27.+0.55*beat.plant),"plant":time(-4.+beat.plant),"height":q(0.116*leg),"to":"end"},
        {"foot":"left","lift":time(10.),"plant":time(40.),"height":q(0.057*leg),"to":"end"}
    ]);
    p["weight"][1][1] = json!(0.63);
    for tag in [
        "pelvis", "weight", "hips", "chest", "hand", "offhand", "weapon",
    ] {
        for row in p[tag].as_array_mut().into_iter().flatten() {
            if !row[1].is_number() {
                continue;
            }
            let f = (number(&row[0]) - hit) * 60.;
            let mut t = f;
            match tag {
                "pelvis" => {
                    let push = smoothstep((f + 22.) / 23.) * smoothstep((30. - f) / 23.);
                    row[3] = json!(q(number(&row[3]) + 0.075 * leg * push));
                }
                "hand" => move_hand(row, kind, arm, f),
                "weapon" if kind == "thrust" => {
                    // Steer the point toward the centreline before launch
                    // and ease out as the wrist comes forward.
                    let w = smoothstep((f + 17.) / 6.) * smoothstep((17. - f) / 11.);
                    row[1] = json!(q(
                        number(&row[1]) + w * (-10. + 7. * smoothstep((f + 9.) / 6.))
                    ));
                    row[2] = json!(q(number(&row[2]) - 3. * w * smoothstep((3. - f) / 9.)));
                }
                _ => {}
            }
            if !matches!(tag, "pelvis" | "weight") {
                t = beat.turn_at(kind, tag, t);
            }
            if matches!(tag, "pelvis" | "weight" | "hips") {
                t += beat.plant * smoothstep((t + 33.) / 16.) * smoothstep((20. - t) / 14.);
            }
            row[0] = json!(time(t));
        }
    }
}

// Use speed at the indicated contact, alongside the preview's reach,
// floor, joint, edge and target checks. No commercial clip data is needed.
pub(super) fn contact_cost(info: &Value) -> f32 {
    let ratio = number(&info["speed_fraction_at_hit"]);
    0.60 * (0.93 - ratio).max(0.)
}
