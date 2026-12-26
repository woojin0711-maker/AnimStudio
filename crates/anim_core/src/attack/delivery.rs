//! A fixed time base makes a step comparable across 30/60/120 Hz clips.
//! These are measurements, not pass marks. Keep the actual tip speed at
//! the authored marker separate from the limb's own peak and extension.
use super::{bone_for_role, json, pos, Value, Vec3};
use crate::skeleton::Skeleton;

pub(super) fn leg_scale(s: &Skeleton, hand: usize) -> Option<f32> {
    if !["Hand_L", "Hand_R"]
        .iter()
        .any(|role| bone_for_role(s, role) == Some(hand))
    {
        return None;
    }
    let world = s.compute_world_matrices(&s.rest_pose());
    let p = |r: &str| bone_for_role(s, r).map(|b| pos(&world, b));
    let knee = p("LowerLeg_L")?;
    let length = knee.distance(p("UpperLeg_L")?) + knee.distance(p("Foot_L")?);
    (length.is_finite() && length > 1e-5).then_some(length)
}

pub(super) struct Take<'a> {
    pub times: &'a [f64],
    pub hand: &'a [Vec3],
    pub hips: &'a [Vec3],
    pub elbow: &'a [f32],
    pub leg: f32,
}

const HZ: f32 = 30.;

fn speeds(track: &[Vec3], scale: f32) -> Vec<f32> {
    (0..track.len())
        .map(|i| {
            let first = i.saturating_sub(1);
            let last = (i + 1).min(track.len() - 1);
            track[last].distance(track[first]) * HZ / ((last - first) as f32 * scale)
        })
        .collect()
}

// Pick the first sample on a plateau, including the one at the left boundary.
fn peak(v: &[f32], low: usize, high: usize) -> usize {
    (low..=high).fold(low, |m, i| if v[i] > v[m] { i } else { m })
}

fn drive_peak(v: &[f32], t: usize) -> Option<usize> {
    let last = v.len() - 1;
    let filtered: Vec<_> = (0..=last)
        .map(|i| {
            if i == 0 || i == last {
                v[i]
            } else {
                (v[i - 1] + 2. * v[i] + v[i + 1]) * 0.25
            }
        })
        .collect();
    let i = peak(&filtered, t.saturating_sub(12), (t + 8).min(last));
    (filtered[i] > 1e-4).then_some(i)
}

impl Take<'_> {
    pub fn measure(&self, start: usize, hit: usize, end: usize) -> Option<Value> {
        if self.leg <= 1e-5
            || !self.leg.is_finite()
            || start >= hit
            || hit >= end
            || end >= self.times.len()
            || self.hand.len() <= end
            || self.hips.len() <= end
            || self.elbow.len() <= end
        {
            return None;
        }
        let seconds = |i: usize| self.times[i] - self.times[start];
        let count = (seconds(end) * HZ as f64 + 1e-6).floor() as usize + 1;
        let t = (seconds(hit) * HZ as f64).round() as usize;
        if t < 1 || t + 1 >= count {
            return None;
        }
        let (mut grip, mut hub, mut angle) = (
            Vec::with_capacity(count),
            Vec::with_capacity(count),
            Vec::with_capacity(count),
        );
        let mut i = start;
        for frame in 0..count {
            let time = frame as f64 / HZ as f64;
            while i + 1 < end && seconds(i + 1) < time {
                i += 1;
            }
            let f = ((time - seconds(i)) / (seconds(i + 1) - seconds(i)).max(1e-9)).clamp(0., 1.)
                as f32;
            let sample = |v: &[Vec3]| v[i].lerp(v[i + 1], f);
            grip.push(sample(self.hand));
            hub.push(sample(self.hips));
            angle.push(self.elbow[i] + (self.elbow[i + 1] - self.elbow[i]) * f);
        }
        let last = count - 1;
        let speed = speeds(&grip, self.leg);
        let fast = peak(&speed, t.saturating_sub(3), (t + 6).min(last));
        if !speed[fast].is_finite() || speed[fast] < 1e-4 {
            return None;
        }
        let (mut a, mut b) = (fast, fast);
        let limit = 0.25 * speed[fast];
        while a > 0 && speed[a - 1] > limit {
            a -= 1;
        }
        while b < last && speed[b + 1] > limit {
            b += 1;
        }
        let advance = hub[..=b]
            .iter()
            .map(|p| (*p - hub[0]).with_y(0.).length())
            .fold(0f32, f32::max);
        let vertical = &hub[..(b + 10).min(count)];
        let top = vertical
            .iter()
            .map(|p| p.y)
            .fold(f32::NEG_INFINITY, f32::max);
        let bottom = vertical.iter().map(|p| p.y).fold(f32::INFINITY, f32::min);
        let lead = drive_peak(&speed, t)
            .zip(drive_peak(&speeds(&hub, self.leg), t))
            .map(|(h, p)| h as i32 - p as i32);
        let after = grip[b..(b + 45).min(count)]
            .windows(2)
            .map(|p| p[1].distance(p[0]))
            .sum::<f32>();
        Some(json!({
            "sample_hz":30, "hand_peak_leg_lengths_s":speed[fast],
            "hand_peak_offset_30f":fast as i32-t as i32,
            "accelerate_30f":fast-a,"decay_30f":b-fast,"clipped":a==0||b==last,
            "elbow_gain_deg":(t>=6).then(||angle[fast]-angle[t-6]),
            "hip_to_hand_30f":lead,
            "pelvis_travel_legs":advance/self.leg,"pelvis_range_legs":(top-bottom)/self.leg,
            "hand_follow_legs":after/self.leg
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reading(fps: usize, scale: f32, standing: bool) -> Option<Value> {
        let times: Vec<_> = (0..=fps * 2).map(|i| i as f64 / fps as f64).collect();
        let pulse = |t: f32| 0.5 + 0.5 * (16. * (t - 1.)).tanh();
        let hand: Vec<_> = times
            .iter()
            .map(|&t| Vec3::Z * scale * pulse(t as f32))
            .collect();
        let hips: Vec<_> = times
            .iter()
            .map(|&t| {
                if standing {
                    Vec3::ZERO
                } else {
                    Vec3::X * scale * pulse(t as f32 + 0.1)
                }
            })
            .collect();
        let elbow: Vec<_> = times.iter().map(|&t| 80. + 80. * pulse(t as f32)).collect();
        Take {
            times: &times,
            hand: &hand,
            hips: &hips,
            elbow: &elbow,
            leg: scale,
        }
        .measure(0, fps, 2 * fps)
    }

    #[test]
    fn same_motion_in_different_units_and_frame_rates() {
        let a = reading(30, 1., false).unwrap();
        assert_eq!(a["hip_to_hand_30f"], 3);
        assert_eq!(a["hand_peak_offset_30f"], 0);
        assert_eq!(a["clipped"], false);
        for (fps, size) in [(60, 100.), (120, 0.7)] {
            let b = reading(fps, size, false).unwrap();
            for (name, v) in a.as_object().unwrap() {
                if v.is_number() {
                    assert!(
                        (b[name].as_f64().unwrap() - v.as_f64().unwrap()).abs() < 1e-4,
                        "{name}"
                    );
                } else {
                    assert_eq!(v, &b[name]);
                }
            }
        }
        let fixed = reading(60, 1., true).unwrap();
        assert!(fixed["hip_to_hand_30f"].is_null());
        assert_eq!(fixed["pelvis_travel_legs"], 0.);
    }

    #[test]
    fn stationary_or_unknown_limb_gives_no_false_peak() {
        let pts = [Vec3::ZERO; 4];
        let sample = Take {
            times: &[0., 0.1, 0.2, 0.3],
            hand: &pts,
            hips: &pts,
            elbow: &[0.; 4],
            leg: 1.,
        };
        assert!(sample.measure(0, 1, 3).is_none());
        assert!(sample.measure(0, 2, 2).is_none());
        assert!(sample.measure(1, 0, 2).is_none());
    }
}
