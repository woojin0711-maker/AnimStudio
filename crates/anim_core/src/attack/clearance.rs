//! A long grip counterweight can catch the thigh during preparation or
//! the free arm during the return. Try a wider path only on a fresh draft
//! with measured penetration on the rear part of the shaft.
use super::draft::q;
use crate::compose::smoothstep;
use glam::Vec3;
use serde_json::{json, Value};

pub(super) fn needed(plan: &Value, info: &Value) -> bool {
    matches!(plan["rhythm"]["kind"].as_str(), Some("sweep" | "impact"))
        && plan["target"].is_null()
        && !info["strike"].is_object()
        && info["weapon_clashes"].as_array().is_some_and(|list| {
            list.iter().any(|x| {
                x["position_along_shaft"]
                    .as_f64()
                    .is_some_and(|u| (0.0..=0.35).contains(&u))
            })
        })
}

fn scalar(key: &Value) -> Option<f32> {
    Some(key.as_f64()? as f32)
}

// Keep the span of the hit free. Advance or lift the hand before and
// after the swing, limiting reach to leave a little bend in the elbow.
pub(super) fn route(plan: &Value, arm: f32, wide: bool) -> Option<Value> {
    let h = scalar(&plan["rhythm"]["hit_time"])?;
    let end = scalar(&plan["duration"])?;
    if !(arm > 0. && arm.is_finite() && h > 0. && end > h) {
        return None;
    }
    let sweep = plan["rhythm"]["kind"] == "sweep";
    let mut p = plan.clone();
    for tag in ["hand", "weapon"] {
        let mut prev = -1.;
        for key in p[tag].as_array_mut()? {
            if key[1].is_number() {
                let at = scalar(&key[0])?;
                let f = (at - h) * 60.;
                let t = (at - h) / (end - h);
                let before = smoothstep(at / (h * 0.21)) * smoothstep((-f - 5.) / 8.);
                let follow = smoothstep((f - 4.) / 6.) * smoothstep((0.83 - t) / 0.29);
                let rest = smoothstep((1. - t) / 0.16);
                if sweep && wide && before > 0. {
                    key[0] = json!(q(at - 0.7 * before / 60.));
                }
                if tag == "weapon" {
                    if sweep && follow > 0. {
                        key[2] = json!(q(scalar(&key[2])? + 12. * follow));
                    }
                } else {
                    let delta = if sweep {
                        let out = smoothstep((t - 0.44) / 0.26) * rest;
                        Vec3::new(0.17, 0.09, 0.) * before
                            + Vec3::new(-0.04, if wide { -0.11 } else { 0. }, 0.015) * follow
                            + Vec3::new(0.12, 0.18, 0.11) * out
                    } else {
                        Vec3::new(if wide { 0.21 } else { 0.12 }, 0.08, 0.1)
                            * (smoothstep((f - 3.) / 9.) * smoothstep((1. - t) / 0.18))
                    };
                    if delta != Vec3::ZERO {
                        let hand = Vec3::new(scalar(&key[1])?, scalar(&key[2])?, scalar(&key[3])?);
                        let limit = 0.979;
                        let v = (hand + arm * delta).clamp_length_max(arm * limit);
                        for (i, x) in v.to_array().into_iter().enumerate() {
                            key[i + 1] = json!(q(x));
                        }
                    }
                }
            }
            let next = scalar(&key[0])?;
            if next <= prev {
                return None;
            }
            prev = next;
        }
    }
    Some(p)
}

// A trident or a staff may return too close to the rib cage even
// with a wider reach. Guide the butt round the body only while the
// hand is already carrying the tip away from the intended hit.
pub(super) fn turn_past_body(plan: &Value) -> Option<Value> {
    let h = scalar(&plan["rhythm"]["hit_time"])?;
    let end = scalar(&plan["duration"])?;
    if plan["rhythm"]["kind"] != "sweep" || end <= h {
        return None;
    }
    let mut p = plan.clone();
    let mut changed = false;
    for key in p["weapon"].as_array_mut()? {
        if !key[1].is_number() {
            continue;
        }
        let t = scalar(&key[0])? - h;
        let weight = smoothstep((t * 60. - 4.) / 6.) * smoothstep((0.82 - t / (end - h)) / 0.29);
        if weight > 0. {
            key[1] = json!(q(scalar(&key[1])? + 8. * weight));
            changed = true;
        }
    }
    changed.then_some(p)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn plan() -> Value {
        json!({"duration":2.,"rhythm":{"kind":"sweep","hit_time":1.},
        "steps":[{"foot":"right","plant":0.8}],
        "hand":[[0,"start"],[0.4,0.25,-0.2,-0.04],[1.,-0.1,-0.1,0.42],[1.4,-0.2,-0.1,-0.29],[1.8,-0.22,-0.2,0.13],[2,"start"]],
        "weapon":[[0,"start"],[0.4,137.,7.],[1.,21.,-6.],[1.4,-88.,-19.],[2,"start"]]})
    }
    #[test]
    fn turn_the_counterweight_after_contact_and_keep_pitch_and_guards() {
        let mut source = plan();
        source["weapon"] = json!([
            [0, "start"],
            [1., 15., 2.],
            [1.05, -33., -9.],
            [1.3, -80., -13.],
            [1.9, 20., 8.],
            [2., "start"]
        ]);
        let q = turn_past_body(&source).unwrap();
        for i in [0, 1, 2, 4, 5] {
            assert_eq!(source["weapon"][i], q["weapon"][i]);
        }
        assert_eq!(q["weapon"][3], json!([1.3, -72., -13.]));
        assert_eq!(q["hand"], source["hand"]);
        source["rhythm"]["kind"] = json!("impact");
        assert!(turn_past_body(&source).is_none());
    }

    #[test]
    fn a_collision_on_the_blade_or_a_target_is_not_a_butt_clearance_problem() {
        let mut p = plan();
        let mut m = json!({"weapon_clashes":[{"position_along_shaft":0.93}]});
        assert!(!needed(&p, &m));
        m["weapon_clashes"][0]["position_along_shaft"] = json!(0.);
        assert!(needed(&p, &m));
        p["target"] = json!({"distance":1.85});
        assert!(!needed(&p, &m));
    }
    #[test]
    fn keep_the_guard_and_strike_while_passing_round_the_legs() {
        let p = plan();
        for alt in [true, false] {
            let r = route(&p, 0.5, alt).unwrap();
            for name in ["hand", "weapon"] {
                for i in [0, 2] {
                    assert_eq!(p[name][i], r[name][i]);
                }
                assert_eq!(
                    p[name].as_array().unwrap().last(),
                    r[name].as_array().unwrap().last()
                );
            }
            assert_eq!(r["steps"], p["steps"]);
            assert_eq!(r["rhythm"], p["rhythm"]);
            assert_eq!(r["weapon"][3][2], json!(-7.));
            assert_ne!(r["hand"][1], p["hand"][1]);
            assert_ne!(r["hand"][4], p["hand"][4]);
        }
    }
}
