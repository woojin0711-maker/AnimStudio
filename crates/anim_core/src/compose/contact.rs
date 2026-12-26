//! Separate actual contact from contact during the fast part of an attack.
//! Positions between keys are sampled from the baked clip. A chord between
//! two tip positions cuts corners when the forearm and shaft are rotating.
use super::in_strike_window;
use crate::overlay::Target;
use glam::Vec3;
use serde_json::{json, Value};

#[derive(Clone, Copy)]
pub(super) struct Sample {
    pub time: f64,
    pub end: Vec3,
    pub other: Vec3,
    pub gap: f32,
}

pub(super) struct Contact {
    first: Option<f64>,
    nearest: Option<f64>,
    shortest: f32,
    fastest: f32,
    fast: bool,
    count: usize,
}

impl Contact {
    pub fn report(&self, peak: f32) -> Value {
        json!({
            "any": self.first.is_some(), "fast": self.fast,
            "first_s":self.first, "closest_s":self.nearest,
            "min_gap_m":self.nearest.map(|_| self.shortest),
            "max_speed_m_s":self.first.map(|_|self.fastest),
            "peak_fraction": self.first.filter(|_|peak>1e-5).map(|_| self.fastest / peak),
            "samples":self.count,
        })
    }

    pub fn miss(&self) -> Option<(f64, f32)> {
        self.nearest
            .filter(|_| self.shortest > 0.02)
            .map(|t| (t, self.shortest))
    }

    pub fn timing_hint(&self, name: &str) -> Option<String> {
        let t = self.first?;
        (!self.fast).then(|| format!(
            "{t:.3}초에 무기 {name}이 목표에 닿지만, 닿는 동안의 최고 속도가 {:.2}m/s로 낮습니다. 힘을 실어 칠 때는 거리를 더 늘리기 전에 손을 뻗는 시점과 몸이 나가는 시점을 맞추세요.",
            self.fastest
        ))
    }
}

/// Match the existing central difference at keys. Between keys interpolate
/// the same speeds, so changing the number of samples cannot move the gate.
pub(super) fn inspect(
    samples: &[Sample],
    target: Target,
    foot: Vec3,
    window: Option<(f32, f32)>,
    peak: f32,
    pace: impl Fn(usize) -> f32,
    pose: impl Fn(f64) -> (Vec3, Vec3),
) -> Contact {
    let mut result = Contact {
        first: None,
        nearest: None,
        shortest: f32::INFINITY,
        fastest: 0.,
        fast: false,
        count: 0,
    };
    let mut visit = |time: f64, gap: f32, speed: f32| {
        if window.is_some_and(|(at, half)| !in_strike_window(time as f32, at, half)) {
            return;
        }
        result.count += 1;
        if gap < result.shortest {
            result.shortest = gap;
            result.nearest = Some(time);
        }
        if gap == 0. {
            result.first.get_or_insert(time);
            result.fastest = result.fastest.max(speed);
            result.fast |= peak > 1e-5 && speed >= 0.5 * peak;
        }
    };
    let (lo, hi) = window.map_or((0., f64::INFINITY), |(at, half)| {
        ((at - half) as f64, (at + half) as f64)
    });
    let spacing = (target.radius * 0.25).clamp(0.002, 0.025);
    for (i, a) in samples.iter().enumerate() {
        let v = pace(i);
        visit(a.time, a.gap, v);
        let Some(b) = samples.get(i + 1) else { break };
        let start = a.time.max(lo);
        let end = b.time.min(hi);
        if end < start || b.time <= a.time {
            continue;
        }
        let travel = a.end.distance(b.end).max(a.other.distance(b.other));
        let pieces = ((travel / spacing).ceil() as usize).clamp(2, 32);
        // Sample window boundaries even when they lie between two keys.
        for step in 0..=pieces {
            let time = start + (end - start) * step as f64 / pieces as f64;
            if time <= a.time || time >= b.time || (start == end && step != 0) {
                continue;
            }
            let t = ((time - a.time) / (b.time - a.time)) as f32;
            let (e, o) = pose(time);
            visit(
                time,
                target.gap(foot, e, o, 0.35),
                v + (pace(i + 1) - v) * t,
            );
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    fn check(window: Option<(f32, f32)>, peak: f32, speed: f32, arc: bool) -> Contact {
        let target = Target {
            distance: 0.,
            angle: 0.,
            height: [0., 0.],
            radius: 0.04,
        };
        let at = |t: f64| {
            let v = Vec3::new(
                (t - 0.5) as f32,
                if arc {
                    (t * std::f64::consts::PI).sin() as f32
                } else {
                    0.
                },
                0.,
            );
            (v, v)
        };
        let keys = [0., 1.].map(|time| {
            let (end, other) = at(time);
            Sample {
                time,
                end,
                other,
                gap: target.gap(Vec3::ZERO, end, other, 0.35),
            }
        });
        inspect(&keys, target, Vec3::ZERO, window, peak, |_| speed, at)
    }
    #[test]
    fn a_decelerating_contact_is_not_a_miss() {
        let slow = check(Some((0.5, 0.1)), 10., 4., false);
        assert!(slow.first.is_some() && !slow.fast);
        assert_eq!(slow.report(10.)["min_gap_m"], 0.);
        assert!(slow.timing_hint("끝").is_some());
        let fast = check(None, 10., 5., false);
        assert!(fast.fast && fast.timing_hint("끝").is_none());
        assert!(!check(None, 0., 0., false).fast);
    }
    #[test]
    fn the_interval_and_the_actual_arc_both_matter() {
        assert!(check(Some((0.2, 0.1)), 10., 8., false).first.is_none());
        assert!(check(Some((0.5, 0.01)), 10., 8., false).fast);
        assert!(check(None, 10., 8., true).first.is_none());
    }
}
