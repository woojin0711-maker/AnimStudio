//! A foot reaching the floor can give the two-knee average two speed
//! peaks even while the planted leg and pelvis are rising in one motion.
use glam::Vec3;
use serde_json::{json, Value};

#[derive(Clone, Copy, Default)]
pub(super) struct Leg {
    pub bone: usize,
    pub ankle: Vec3,
    pub bend: f32,
    pub length: f32,
}

pub(super) struct Recovery {
    pub peaks: Vec<usize>,
    pub landings: Vec<Value>,
}

// Require a planted leg, a different foot demonstrably coming down and
// a continuous ascent in *both* pelvis and supporting knee. A missing
// track, a pause or two moving feet leave the original signal intact.
fn landing(legs: &[[Leg; 2]], hips: &[Vec3], fps: f32, i: usize, j: usize) -> Option<Value> {
    let radius = (fps * 0.033).round().max(1.) as usize;
    if i < radius
        || j + radius >= legs.len()
        || j <= i
        || j - i > (fps * 0.5) as usize
        || hips.len() != legs.len()
    {
        return None;
    }
    let step = fps / (2 * radius) as f32;
    let rate =
        |k: usize, side: usize| (legs[k - radius][side].bend - legs[k + radius][side].bend) * step;
    let support = usize::from(rate(i, 1) < rate(i, 0));
    let swing = 1 - support;
    let first = legs[i][support];
    let len = first.length;
    let plant_rate = rate(i, support);
    if !len.is_finite() || len <= 1e-6 || plant_rate < 12. || rate(i, swing) < 1.4 * plant_rate {
        return None;
    }
    let fixed = legs[i - radius..=j + radius].iter().all(|pair| {
        let leg = pair[support];
        leg.bone == first.bone && leg.ankle.distance(first.ankle) < 0.018 * len
    });
    let foot = |k: usize| legs[k][swing].ankle;
    let drop = (foot(i).y - foot(j).y) / len;
    if !fixed
        || drop < 0.028
        || foot(i - radius).y - foot(i + radius).y < 0.012 * len
        || foot(j - radius).distance(foot(j + radius)) > 0.014 * len
    {
        return None;
    }
    let lift = |k: usize| (hips[k + radius].y - hips[k - radius].y) * step / len;
    let continuous = |speed: &dyn Fn(usize) -> f32, minimum: f32| {
        let limit = (0.75 * speed(i).min(speed(j))).max(minimum);
        (i..=j).all(|k| speed(k) >= limit)
    };
    if !continuous(&lift, 0.04) || !continuous(&|k| rate(k, support), 12.) {
        return None;
    }
    Some(
        json!({"from_frame":i,"until_frame":j,"planted_bone":first.bone,
                "landing_bone":legs[i][swing].bone,"ankle_drop_leg_lengths":drop,
                "pelvis_rise_leg_lengths":(hips[j].y-hips[i].y)/len,
                "support_extension_deg":first.bend-legs[j][support].bend}),
    )
}

pub(super) fn distinguish(raw: &[usize], legs: &[[Leg; 2]], hips: &[Vec3], fps: f32) -> Recovery {
    let mut out = Recovery {
        peaks: vec![],
        landings: vec![],
    };
    for &current in raw {
        if let Some(first) = out.peaks.last_mut() {
            if let Some(event) = landing(legs, hips, fps, *first, current) {
                out.landings.push(event);
                *first = current;
                continue;
            }
        }
        out.peaks.push(current);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    fn trace(fps: usize) -> (Vec<[Leg; 2]>, Vec<Vec3>) {
        let mut legs = vec![];
        let mut hips = vec![];
        for k in 0..fps {
            let t = k as f32 / fps as f32;
            let dropping = (0.44 - t).clamp(0., 0.24);
            legs.push([
                Leg {
                    bone: 3,
                    ankle: Vec3::ZERO,
                    bend: 85. - 57. * t,
                    length: 0.8,
                },
                Leg {
                    bone: 7,
                    ankle: Vec3::new(0.2, dropping * 0.5, 0.),
                    bend: 84. - 63. * t + dropping * 90.,
                    length: 0.79,
                },
            ]);
            hips.push(Vec3::Y * (0.5 + 0.22 * t));
        }
        (legs, hips)
    }
    #[test]
    fn only_a_continuous_planted_rise_counts_as_one() {
        for fps in [30, 60, 120] {
            let (mut legs, mut hips) = trace(fps);
            let pair = [fps / 3, 2 * fps / 3];
            let report = |l: &[[Leg; 2]], h: &[Vec3]| distinguish(&pair, l, h, fps as f32);
            let r = report(&legs, &hips);
            assert_eq!(r.peaks, vec![pair[1]]);
            assert_eq!(r.landings[0]["planted_bone"], 3);
            for x in &mut legs {
                x.swap(0, 1);
            }
            assert_eq!(report(&legs, &hips).peaks, vec![pair[1]]);
            let m = fps / 2;
            legs[m][1].ankle.x = 0.06;
            assert_eq!(report(&legs, &hips).peaks, pair);
            legs[m][1].ankle.x = 0.;
            legs[m][1].bend += 6.;
            assert_eq!(report(&legs, &hips).peaks, pair);
            legs[m][1].bend -= 6.;
            hips[m].y -= 0.05;
            assert_eq!(report(&legs, &hips).peaks, pair);
            assert_eq!(report(&[], &hips).peaks, pair);
        }
    }
    #[test]
    fn a_real_second_rise_after_foot_contact_is_kept() {
        let (legs, hips) = trace(60);
        let r = distinguish(&[20, 40, 50], &legs, &hips, 60.);
        assert_eq!(r.peaks, vec![40, 50]);
        assert_eq!(r.landings.len(), 1);
        let mut still = legs;
        for pair in &mut still {
            pair[1].ankle.y = 0.;
        }
        assert_eq!(
            distinguish(&[20, 40], &still, &hips, 60.).peaks,
            vec![20, 40]
        );
    }
}
