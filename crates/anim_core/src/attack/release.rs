//! Finish a new overhead cut along the line of the target. The contact
//! point, measured after composition, decides whether a variation is usable.
use super::draft::q;
use crate::compose::smoothstep;
use glam::Vec3;
use serde_json::{json, Value};

fn num(v: &Value) -> Option<f32> {
    v.as_f64().map(|x| x as f32)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Catch {
    // On a late cut start the hand a little earlier than the striking end.
    Lead,
    // Let the arm open while the body follows. Keep the blade in its plane.
    Extend,
    // Keep the same idea with a smaller range of motion.
    Short,
    // Move the centre of support first on a high-load cut.
    Brace,
    // Leave the approach alone and keep a little reach during recovery.
    Hold,
}

fn rotate(a: f32, b: f32, deg: f32) -> (f32, f32) {
    let (s, c) = deg.to_radians().sin_cos();
    (a * c + b * s, b * c - a * s)
}

// These are offsets in 60 Hz beats relative to impact, as in the draft.
// Weight curves vanish on either side of each movement.
fn pulse(f: f32, a: f32, b: f32, c: f32, d: f32) -> f32 {
    smoothstep((f - a) / (b - a)) * smoothstep((d - f) / (d - c))
}

pub(super) fn release(plan: &Value, pass: Catch, lag_ms: f32) -> Option<Value> {
    let mut p = plan.clone();
    let h = num(&p["rhythm"]["hit_time"])?;
    let radius = p["hand"]
        .as_array()?
        .iter()
        .filter_map(|k| Some(Vec3::new(num(&k[1])?, num(&k[2])?, num(&k[3])?).length()))
        .fold(0., f32::max);
    if radius <= 0. || !lag_ms.is_finite() {
        return None;
    }
    let lag = (lag_ms * 0.060).clamp(-0.65, 0.65);
    for (tag, share) in [
        ("hand", 1.),
        ("weapon", 1.),
        ("chest", 0.72),
        ("hips", 0.48),
        ("offhand", 0.6),
        ("pelvis", 0.),
    ] {
        let keys = p[tag].as_array_mut()?;
        let blade = tag == "weapon";
        let hand = tag == "hand";
        // Changes to the approach need keys on both sides of the impact.
        let center = if blade || hand {
            let (i, t) = keys
                .iter()
                .enumerate()
                .filter(|(_, k)| k[1].is_number())
                .filter_map(|(i, k)| Some((i, (num(&k[0])? - h).abs())))
                .min_by(|a, b| a.1.total_cmp(&b.1))?;
            if i < 2 || i + 2 >= keys.len() || t > 0.045 {
                return None;
            }
            i
        } else {
            0
        };
        let mut prev = -1.;
        for (i, key) in keys.iter_mut().enumerate() {
            let t = num(&key[0])?;
            if !key[1].is_number() {
                if t <= prev {
                    return None;
                }
                prev = t;
                continue;
            }
            let f = (t - h) * 60.;
            let at = pulse(f, -21., -8., 8., 21.);
            let settle = pulse(f, 3., 11.5, 22., 36.);
            let recover = pulse(f, 8., 22., 24., 44.);
            let wide = pulse(f, -9., 9., 19., 42.);
            let mut dt = 0.;
            let mut turn = 0.;
            let mut step = 0.;
            let mut sink = 0.;
            let mut lean = 0.;
            let mut yaw = 0.;
            match pass {
                Catch::Hold => {
                    if hand {
                        turn = 3. * settle + recover;
                    }
                    if blade {
                        turn = -0.45 * recover;
                    }
                    if blade || hand {
                        dt = recover;
                    }
                }
                Catch::Extend | Catch::Short => {
                    let small = pass == Catch::Short;
                    let follow = pulse(f, 1., 8.3, 19., 38.);
                    let body = pulse(f, -5., 9., 16., 38.);
                    let leave = pulse(f, 6., 25., 28., 50.);
                    dt = share * (-lag * 0.86 * at + if small { 0. } else { 0.25 * follow });
                    if hand {
                        turn = if small {
                            5. * follow + 1.5 * leave
                        } else {
                            9. * follow + 1.75 * leave
                        };
                    }
                    if blade {
                        let wind = pulse(f, -21., -9., -3., 2.);
                        turn = if small {
                            5. * follow + 2. * wind - 2. * leave
                        } else {
                            12. * follow + 4. * wind + 2. * leave
                        };
                    }
                    if tag == "chest" {
                        lean = if small { 3. } else { -1. } * pulse(f, -0.5, 8.5, 12., 29.);
                    }
                    if !small {
                        step = -0.015 * body;
                    }
                }
                Catch::Lead => {
                    if hand || blade {
                        let j = i as isize - center as isize;
                        let drift = if blade { -0.65 * lag } else { -1.45 * lag };
                        let spread = 0.3;
                        (dt, turn) = match (j, blade) {
                            (-1, true) => (0.17 * drift, 0.),
                            (0, true) => (drift, 2.),
                            (1, true) => (drift + spread, -1.2),
                            (2, true) => (0.42 * spread, 0.),
                            (-1, false) => (drift * 0.5, 0.32),
                            (0, false) => (drift, 1.),
                            (1, false) => (drift + spread * 0.28, 0.18),
                            (2, false) => (spread * 0.1, 0.06),
                            _ => (0., 0.),
                        };
                        dt += recover * 1.4;
                        turn += if blade {
                            settle - 0.34 * recover
                        } else {
                            6. * settle + 0.75 * recover
                        };
                    }
                    let w = pulse(f, -19., -5., 5., 19.);
                    lean = w;
                    yaw = -w;
                }
                Catch::Brace => {
                    // Give the front foot time to accept the load. Do not
                    // steer the weapon around it for a better camera view.
                    dt = -1.08 * lag * share * at + 0.5 * wide * (1. - share);
                    let late = pulse(f, 4., 14., 25., 43.);
                    if hand {
                        turn = 4. * late;
                    }
                    if blade {
                        turn = -2. * late;
                        if i + 1 == center {
                            turn -= 3.;
                        }
                        if i + 2 == center {
                            turn -= 1.2;
                        }
                    }
                    step = 0.06 * wide;
                    sink = 0.015 * wide;
                    lean = 3.5 * wide;
                    yaw = 3.5 * wide;
                }
            }
            // The small lateral shift makes space for the descending arm.
            if pass == Catch::Lead && tag == "pelvis" {
                let w = pulse(f, -38., -10., 10., 38.);
                key[1] = json!(q(num(&key[1])? - 0.02 * radius * w));
            }
            if hand && turn != 0. {
                let (y, z) = rotate(num(&key[2])?, num(&key[3])?, turn);
                key[2] = json!(q(y));
                key[3] = json!(q(z));
            } else if blade && turn != 0. {
                key[2] = json!(q(num(&key[2])? + turn));
            } else if tag == "pelvis" {
                key[2] = json!(q(num(&key[2])? - sink * radius));
                key[3] = json!(q(num(&key[3])? + step * radius));
            } else if tag == "chest" || tag == "hips" {
                let chest = tag == "chest";
                key[1] = json!(q(num(&key[1])? + yaw * if chest { 1. } else { 0.27 }));
                key[2] = json!(q(num(&key[2])? + lean * if chest { 1. } else { 0.24 }));
            }
            if dt != 0. {
                key[0] = json!(q(t + dt / 60.));
            }
            let adjusted = num(&key[0])?;
            if adjusted <= prev {
                return None;
            }
            prev = adjusted;
        }
    }
    Some(p)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn overhead() -> Value {
        let mut p = json!({
            "rhythm":{"hit_time":1.0,"kind":"impact"},
            "target":{"distance":1.7,"radius":0.16,"height":[0.8,1.1]},
            "duration":2.03, "steps":[{"foot":"left","land":0.91}],
            "offhand":[[0,"start"],[1,0.,0.,0.],[2.03,"start"]],"pivots":[], "end":{"move":[0.1,0.42]}
        });
        for tag in ["weapon", "hand", "chest", "hips", "pelvis"] {
            let mut keys = vec![json!([0, "start"])];
            for t in [0.26, 0.86, 0.94, 1., 1.07, 1.16, 1.4, 1.62] {
                keys.push(match tag {
                    "hand" => json!([t, 0.21, -0.17, 0.48]),
                    "weapon" => json!([t, 0., 40.]),
                    _ => json!([t, 0., 0., 0.]),
                });
            }
            keys.push(json!([2.03, "start"]));
            p[tag] = json!(keys);
        }
        p
    }

    #[test]
    fn overhead_exit_preserves_footwork_grip_length_and_beat() {
        let p = overhead();
        for lag in [-8., 0., 8.] {
            for pass in [
                Catch::Lead,
                Catch::Extend,
                Catch::Short,
                Catch::Brace,
                Catch::Hold,
            ] {
                let next = release(&p, pass, lag).unwrap();
                for key in ["duration", "steps", "pivots", "end", "target", "rhythm"] {
                    assert_eq!(next[key], p[key]);
                }
                for tag in ["weapon", "hand", "chest", "hips", "pelvis"] {
                    let keys = next[tag].as_array().unwrap();
                    let old = p[tag].as_array().unwrap();
                    assert_eq!(old.len(), keys.len());
                    assert_eq!(old[0..2], keys[0..2]);
                    assert_eq!(old.last(), keys.last());
                    assert!(keys.windows(2).all(|k| num(&k[0][0]) < num(&k[1][0])));
                    if pass == Catch::Hold {
                        assert_eq!(old[0..5], keys[0..5]);
                    }
                }
                let radius = |k: &Value| {
                    glam::Vec3::new(
                        num(&k[1]).unwrap(),
                        num(&k[2]).unwrap(),
                        num(&k[3]).unwrap(),
                    )
                    .length()
                };
                for k in &next["hand"].as_array().unwrap()[1..9] {
                    assert!((radius(k) - radius(&p["hand"][1])).abs() < 0.0002);
                }
                for k in &next["weapon"].as_array().unwrap()[1..9] {
                    assert_eq!(k[1], 0.);
                }
            }
        }
        assert_eq!(p, overhead());
    }

    #[test]
    fn heavy_release_needs_a_complete_arc_around_impact() {
        let mut p = overhead();
        p["hand"] = json!([[0, "start"], [1., 0., 0., 0.5], [2.03, "start"]]);
        assert!(release(&p, Catch::Lead, 1.).is_none());
        let mut p = overhead();
        p["weapon"][4][0] = json!(0.95);
        assert!(release(&p, Catch::Brace, 2.).is_none());
    }
}
