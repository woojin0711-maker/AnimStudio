//! Extra reach for a free thrust. A straighter line of attack should come
//! from the shoulder and the path of the fist, without snapping the elbow
//! straight, moving the hit marker or losing the push through the target.
use super::draft::q;
use crate::compose::smoothstep;
use glam::Vec3;
use serde_json::{json, Value};

fn n(v: &Value) -> f32 {
    v.as_f64().unwrap_or_default() as f32
}

#[derive(Clone, Copy)]
struct Reach {
    // Shoulder lean and turn in degrees. Negative lead holds the shoulder
    // for part of a frame so it can still drive forward through the blow.
    lean: f32,
    turn: f32,
    lead: f32,
    hip: f32,
    compression: f32,
    hand_lead: f32,
    // Angles in the fixed axes of the shot, lengths relative to the arm.
    draw: f32,
    wind: f32,
    opening: f32,
    inward: f32,
}
const FIRM: Reach = Reach {
    lean: 7.,
    turn: 4.,
    lead: -0.6,
    hip: 0.04,
    compression: 0.05,
    hand_lead: 0.15,
    draw: 0.,
    wind: 0.,
    opening: 0.25,
    inward: 9.,
};
const OPTIONS: [Reach; 5] = [
    // Let the hips drive while the elbow loads.
    Reach {
        lean: 3.,
        turn: 2.,
        lead: -0.65,
        hip: 0.04,
        compression: 0.04,
        hand_lead: -0.2,
        draw: 0.055,
        wind: 5.,
        opening: 0.24,
        inward: 8.,
    },
    FIRM,
    // A long weapon can reach with less steering at the hand.
    Reach {
        opening: 0.15,
        inward: 3.,
        ..FIRM
    },
    // A wide windup and a straighter delivery for an open guard.
    Reach {
        lean: 6.,
        turn: 0.,
        lead: -0.65,
        hip: 0.05,
        compression: 0.03,
        hand_lead: -0.12,
        draw: 0.,
        wind: 5.,
        opening: 0.12,
        inward: 12.,
    },
    // Preserve the entire stance and timing of a quick jab.
    Reach {
        lean: 0.,
        turn: 0.,
        lead: 0.,
        hip: 0.,
        compression: 0.,
        hand_lead: 0.,
        draw: 0.025,
        wind: 4.,
        opening: 0.20,
        inward: 5.,
    },
];

impl Reach {
    fn hand(&self, key: &mut Value, f: f32, arm: f32) -> Option<()> {
        let v = Vec3::new(n(&key[1]), n(&key[2]), n(&key[3]));
        let dir = v.try_normalize()?;
        let length = v.length() / arm;
        let drive = smoothstep((f + 12.) / 8.) * smoothstep((12. - f) / 7.);
        let fold = smoothstep((f + 21.) / 9.) * smoothstep((-f - 4.) / 5.);
        let extend = smoothstep((f + 13.) / 8.) * smoothstep((6. - f) / 6.);
        if drive == 0. && fold == 0. && extend == 0. {
            return Some(());
        }
        // Use some of the remaining bend. Do not extend past the arm's
        // usable radius or fold an already tucked hand into the shoulder.
        let reach = (length - self.draw * fold + self.opening * extend * (1. - length))
            .clamp(length.min(0.54), length.max(0.99))
            * arm;
        let yaw = dir.x.atan2(dir.z) + (self.wind * fold - self.inward * drive).to_radians();
        let pitch = dir.y.clamp(-1., 1.).asin() + (2.3 * drive).to_radians();
        let (sy, cy) = yaw.sin_cos();
        let (sp, cp) = pitch.sin_cos();
        for (i, z) in [sy * cp, sp, cy * cp].into_iter().enumerate() {
            key[i + 1] = json!(q(reach * z));
        }
        Some(())
    }

    fn apply(&self, plan: &Value, arm: f32) -> Option<Value> {
        let mut p = plan.clone();
        let h = n(&p["rhythm"]["hit_time"]);
        let end = n(&p["duration"]);
        for name in [
            "hand", "weapon", "chest", "offhand", "hips", "pelvis", "weight",
        ] {
            let mut previous = -1.;
            for key in p[name].as_array_mut()? {
                let t = n(&key[0]);
                let f = (t - h) * 60.;
                if key[1].is_number() && t > 0. && t < end && f > -25. && f < 19. {
                    let front = smoothstep((f + 25.) / 13.) * smoothstep((19. - f) / 12.);
                    let dt = match name {
                        "hand" => {
                            let narrow = smoothstep((f + 16.) / 9.) * smoothstep((16. - f) / 9.);
                            self.compression * (f + 1.25) * narrow + self.hand_lead * front
                        }
                        "weapon" => self.hand_lead * front,
                        "chest" => {
                            let lean = smoothstep((f + 8.) / 7.) * smoothstep((14. - f) / 11.);
                            key[1] = json!(q(n(&key[1]) - self.turn * lean));
                            key[2] = json!(q(n(&key[2]) + self.lean * lean));
                            self.lead * front
                        }
                        "pelvis" => {
                            key[3] = json!(q(n(&key[3]) + self.hip * arm * front));
                            0.
                        }
                        "hips" => self.lead * front * 0.35,
                        _ => self.lead * front * 0.7,
                    };
                    if dt != 0. {
                        key[0] = json!(q(t - dt / 60.));
                    }
                    if name == "hand" {
                        self.hand(key, (n(&key[0]) - h) * 60., arm)?;
                    }
                }
                let time = n(&key[0]);
                if time <= previous || time < 0. || time > end + 0.0001 {
                    return None;
                }
                previous = time;
            }
        }
        Some(p)
    }
}

// Compare displacement of the same point in the original facing axes,
// through the marker and through the subsequent 150 ms. Losing the end
// of the thrust also shortens the remaining distance, so check both.
struct Delivery {
    hit: f32,
    end: f32,
    speed: f32,
    peak: f32,
    hand: f32,
    ratio: f32,
    axis: f32,
    step: f32,
    elbow: f32,
}
impl Delivery {
    fn read(r: &Value, arm: f32) -> Option<Self> {
        let at = |i: usize| {
            r["path"][i]["point_from_start"][2]
                .as_f64()
                .map(|x| x as f32 / arm)
        };
        let hit = at(2)?;
        let end = at(3)?;
        let d = &r["delivery"];
        if hit <= at(1)?
            || end <= hit
            || d["clipped"] != false
            || n(&d["hip_to_hand_30f"]) < 0.
            || r["limits"].as_object().is_none_or(|x| !x.is_empty())
            || ["warnings", "findings", "weapon_clashes"]
                .iter()
                .any(|k| r[k].as_array().is_none_or(|x| !x.is_empty()))
        {
            return None;
        }
        let v = Self {
            hit,
            end,
            speed: n(&r["speed_at_hit"]),
            peak: n(&r["peak_speed"]),
            hand: n(&d["hand_peak_leg_lengths_s"]),
            ratio: n(&r["speed_fraction_at_hit"]),
            axis: n(&r["shaft_alignment_at_peak"]),
            step: n(&r["fastest_joint"]["step_deg"]),
            elbow: n(&d["elbow_gain_deg"]),
        };
        (v.speed > 0. && v.peak > 0. && v.hand > 0. && v.ratio >= 0.60 && v.axis >= 0.88)
            .then_some(v)
    }
    fn remaining(&self) -> f32 {
        self.end - self.hit
    }
    fn benefit(&self, prior: &Self) -> Option<f32> {
        let left = self.remaining();
        let before = prior.remaining();
        if self.hit < prior.hit + 0.022
            || self.end < prior.end - 0.025
            || left < 0.09
            || left > before * 0.92
            || self.speed < prior.speed * 1.01
            || self.peak < prior.peak * 0.95
            || self.hand < prior.hand * 0.96
            || self.step > (prior.step + 0.25).max(19.)
            || self.axis < (prior.axis - 0.018).min(0.975)
            || self.ratio < prior.ratio.min(0.85) - 0.025
            || self.elbow < prior.elbow - 4.
        {
            return None;
        }
        let extension = (before - left) * 0.75 + (self.hit - prior.hit) * 0.25;
        Some(
            extension
                + 0.6 * (self.speed / prior.speed - 1.)
                + 0.5 * (self.hand / prior.hand - 1.)
                + 0.55 * (self.ratio - prior.ratio)
                + 0.8 * (self.axis - prior.axis),
        )
    }
}

pub(super) fn extend(
    plan: &Value,
    info: &Value,
    arm: f32,
    mut consider: impl FnMut(Value, &Value) -> Option<(Value, Value)>,
) -> Option<(Value, Value, Value)> {
    if plan["rhythm"]["kind"] != "thrust"
        || plan["aim"] != "shoulder"
        || plan["hand_arc"] != true
        || !plan["target"].is_null()
        || !info["strike"].is_null()
        || !info["surface_contact"].is_null()
        || !plan["rhythm"]["hit_time"].is_number()
        || !(arm.is_finite() && arm > 0.)
    {
        return None;
    }
    let a = Delivery::read(info, arm)?;
    if a.remaining() < 0.24 {
        return None;
    }
    let mut best = None;
    let mut gain = 0.;
    for r in OPTIONS {
        let Some((new, check)) = r.apply(plan, arm).and_then(|v| consider(v, info)) else {
            continue;
        };
        let Some(b) = Delivery::read(&check, arm) else {
            continue;
        };
        if n(&check["reach_fraction_at_hit"]) < n(&info["reach_fraction_at_hit"]) - 0.005 {
            continue;
        }
        let Some(score) = b.benefit(&a) else { continue };
        if score > gain {
            let note = json!({"additional_reach_m":q((b.hit-a.hit)*arm),
                "remaining_before_m":q(a.remaining()*arm),"remaining_after_m":q(b.remaining()*arm),
                "previous_speed_at_hit":info["speed_at_hit"],"inward_deg":q(r.inward),
                "lean_deg":q(r.lean),"hip_push_m":q(r.hip*arm)});
            best = Some((new, check, note));
            gain = score;
            if b.remaining() < 0.22 && b.speed > 1.09 * a.speed && b.ratio >= a.ratio {
                break;
            }
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sample(arm: f32) -> (Value, Value) {
        let mut p = json!({"rhythm":{"kind":"thrust","hit_time":1.},"duration":2.,"aim":"shoulder",
        "hand_arc":true,"steps":[{"foot":"right","plant":0.9}],"end":{"move":[0.,0.6]},
        "hand":[[0,"start"],[0.8,0.6*arm,0.,0.2*arm],[1.,0.77*arm,0.,0.55*arm],[1.2,0.66*arm,0.,0.47*arm],[2,"start"]]});
        for k in ["weapon", "offhand", "pelvis", "hips", "chest", "weight"] {
            p[k] = json!([[0, "start"], [1., 0., 0., 0.], [2, "start"]]);
        }
        let r = json!({"limits":{},"warnings":[],"weapon_clashes":[],"findings":[],"delivery":{
            "hip_to_hand_30f":2,"clipped":false,"hand_peak_leg_lengths_s":15.,"elbow_gain_deg":27.},
            "path":[null,{"point_from_start":[0.,0.,0.4*arm]},{"point_from_start":[0.,0.,arm]},{"point_from_start":[0.,0.,1.4*arm]}],
            "shaft_alignment_at_peak":0.99,"speed_fraction_at_hit":0.79,"speed_at_hit":10.,
            "peak_speed":12.66,"reach_fraction_at_hit":0.96,"fastest_joint":{"step_deg":16.}});
        (p, r)
    }
    #[test]
    fn relative_hand_path_keeps_contacts_bounds_and_anchor_keys() {
        for arm in [0.3, 0.74, 1.42] {
            let (p, _) = sample(arm);
            for r in OPTIONS {
                let v = r.apply(&p, arm).unwrap();
                for k in ["steps", "end", "duration", "rhythm"] {
                    assert_eq!(p[k], v[k]);
                }
                let hand = v["hand"].as_array().unwrap();
                assert!(hand.windows(2).all(|w| n(&w[1][0]) > n(&w[0][0])));
                assert_eq!(hand[0], p["hand"][0]);
                assert_eq!(hand[4], p["hand"][4]);
                assert!(n(&hand[2][3]) > n(&p["hand"][2][3]));
                for row in &hand[1..4] {
                    assert!(Vec3::new(n(&row[1]), n(&row[2]), n(&row[3])).length() < 0.991 * arm);
                }
            }
        }
    }
    #[test]
    fn keep_the_through_line_and_reject_false_extension() {
        let (mut p, r) = sample(1.);
        let mut b = r.clone();
        b["path"][2]["point_from_start"][2] = json!(1.12);
        b["speed_at_hit"] = json!(10.8);
        b["speed_fraction_at_hit"] = json!(0.85);
        let test = |p: &Value, v: &Value| extend(p, &r, 1., |k, _| Some((k, v.clone())));
        let (_, _, note) = test(&p, &b).unwrap();
        assert!((n(&note["additional_reach_m"]) - 0.12).abs() < 0.0001);
        for (key, value) in [
            ("warnings", json!(["handle"])),
            ("limits", json!({"strength":1})),
            ("speed_at_hit", json!(9.9)),
            ("shaft_alignment_at_peak", json!(0.95)),
            ("findings", json!([{"code":"elbow_jump"}])),
            ("fastest_joint", json!({"step_deg":19.5})),
        ] {
            let mut bad = b.clone();
            bad[key] = value;
            assert!(test(&p, &bad).is_none(), "{key}");
        }
        b["path"][3]["point_from_start"][2] = json!(1.27);
        assert!(test(&p, &b).is_none());
        p["target"] = json!({"distance":1.2});
        assert!(extend(&p, &r, 1., |_, _| unreachable!()).is_none());
        p["target"] = Value::Null;
        p["rhythm"]["kind"] = json!("sweep");
        assert!(extend(&p, &r, 1., |_, _| unreachable!()).is_none());
    }
}
