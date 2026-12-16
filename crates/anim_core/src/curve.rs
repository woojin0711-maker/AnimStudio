use glam::{EulerRot, Quat};
use serde::{Deserialize, Serialize};

use crate::clip::{dedup_sorted_times, sample_quat_looped, Interpolation, Track};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TangentMode {
    Auto,
    Aligned,
    Free,
    Linear,
    Step,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct CurveKey {
    pub time: f64,
    pub value: f32,
    pub in_tangent: f32,
    pub out_tangent: f32,
    pub mode: TangentMode,
}

impl CurveKey {
    pub fn new(time: f64, value: f32, mode: TangentMode) -> Self {
        Self {
            time,
            value,
            in_tangent: 0.0,
            out_tangent: 0.0,
            mode,
        }
    }
}

pub fn eval_curve(keys: &[CurveKey], time: f64, clamp_overshoot: bool) -> Option<f32> {
    if keys.is_empty() {
        return None;
    }
    if keys.len() == 1 || time <= keys[0].time {
        return Some(keys[0].value);
    }
    let last = keys.len() - 1;
    if time >= keys[last].time {
        return Some(keys[last].value);
    }
    let idx = keys.partition_point(|k| k.time <= time);
    let i0 = idx.saturating_sub(1);
    let i1 = idx.min(last);
    let k0 = keys[i0];
    let k1 = keys[i1];
    let dt = (k1.time - k0.time) as f32;
    if dt <= 1e-6 {
        return Some(k0.value);
    }
    let u = ((time - k0.time) as f32 / dt).clamp(0.0, 1.0);

    match k0.mode {
        TangentMode::Step => Some(k0.value),
        TangentMode::Linear => Some(k0.value + (k1.value - k0.value) * u),
        _ => {
            let mut m0 = if k0.mode == TangentMode::Auto {
                auto_slope(keys, i0)
            } else {
                k0.out_tangent
            };
            let mut m1 = if k1.mode == TangentMode::Auto {
                auto_slope(keys, i1)
            } else {
                k1.in_tangent
            };

            if clamp_overshoot || k0.mode == TangentMode::Auto {
                let delta = (k1.value - k0.value) / dt;
                if delta.abs() < 1e-6 {
                    m0 = 0.0;
                    m1 = 0.0;
                } else {
                    if m0 * delta < 0.0 {
                        m0 = 0.0;
                    }
                    if m1 * delta < 0.0 {
                        m1 = 0.0;
                    }
                    let a = m0 / delta;
                    let b = m1 / delta;
                    let sq = a * a + b * b;
                    if sq > 9.0 {
                        let s = 3.0 / sq.sqrt();
                        m0 = s * a * delta;
                        m1 = s * b * delta;
                    }
                }
            }

            let u2 = u * u;
            let u3 = u2 * u;
            let h00 = 2.0 * u3 - 3.0 * u2 + 1.0;
            let h10 = u3 - 2.0 * u2 + u;
            let h01 = -2.0 * u3 + 3.0 * u2;
            let h11 = u3 - u2;
            Some(h00 * k0.value + h10 * dt * m0 + h01 * k1.value + h11 * dt * m1)
        }
    }
}

fn auto_slope(keys: &[CurveKey], idx: usize) -> f32 {
    if keys.len() < 2 {
        return 0.0;
    }
    if idx == 0 {
        let dt = (keys[1].time - keys[0].time) as f32;
        if dt > 1e-6 {
            (keys[1].value - keys[0].value) / dt
        } else {
            0.0
        }
    } else if idx + 1 >= keys.len() {
        let dt = (keys[idx].time - keys[idx - 1].time) as f32;
        if dt > 1e-6 {
            (keys[idx].value - keys[idx - 1].value) / dt
        } else {
            0.0
        }
    } else {
        let dt = (keys[idx + 1].time - keys[idx - 1].time) as f32;
        if dt > 1e-6 {
            (keys[idx + 1].value - keys[idx - 1].value) / dt
        } else {
            0.0
        }
    }
}

pub fn unwrap_angle_deg(prev_deg: f32, mut cur_deg: f32) -> f32 {
    while cur_deg - prev_deg > 180.0 {
        cur_deg -= 360.0;
    }
    while cur_deg - prev_deg < -180.0 {
        cur_deg += 360.0;
    }
    cur_deg
}

pub fn extract_euler_curves(track: &Track) -> [Vec<CurveKey>; 3] {
    let mut out = [Vec::new(), Vec::new(), Vec::new()];
    let mut prev = [0.0_f32; 3];
    for (idx, &(t, q)) in track.rotations.iter().enumerate() {
        let (rx, ry, rz) = q.normalize().to_euler(EulerRot::XYZ);
        let mut deg = [rx.to_degrees(), ry.to_degrees(), rz.to_degrees()];
        if idx > 0 {
            for a in 0..3 {
                deg[a] = unwrap_angle_deg(prev[a], deg[a]);
            }
        }
        prev = deg;
        for a in 0..3 {
            out[a].push(CurveKey::new(t, deg[a], TangentMode::Auto));
        }
    }
    out
}

/// The rotation a track plays at each of `times` (in order), as XYZ Euler degrees for the curve
/// editor. Sampled from the quaternion keys with the clip's interpolation, the same way playback
/// does, then unwrapped along the samples so the drawn line has no 360 degree jumps.
pub fn sample_euler_curves_deg(
    rotations: &[(f64, Quat)],
    times: &[f64],
    mode: Interpolation,
    loop_span: Option<f64>,
) -> Vec<[f32; 3]> {
    let mut out: Vec<[f32; 3]> = Vec::with_capacity(times.len());
    for &t in times {
        let Some(q) = sample_quat_looped(rotations, t, mode, loop_span) else {
            break;
        };
        let (rx, ry, rz) = q.normalize().to_euler(EulerRot::XYZ);
        let mut deg = [rx.to_degrees(), ry.to_degrees(), rz.to_degrees()];
        if let Some(prev) = out.last() {
            for a in 0..3 {
                deg[a] = unwrap_angle_deg(prev[a], deg[a]);
            }
        }
        out.push(deg);
    }
    out
}

pub fn apply_euler_curves_to_track(track: &mut Track, curves: &[Vec<CurveKey>; 3], clamp_overshoot: bool) {
    let mut times = Vec::new();
    for c in curves {
        for k in c {
            times.push(k.time);
        }
    }
    dedup_sorted_times(&mut times, 1e-4);
    let mut rots = Vec::with_capacity(times.len());
    let mut prev_q: Option<Quat> = None;
    for t in times {
        let rx = eval_curve(&curves[0], t, clamp_overshoot).unwrap_or(0.0).to_radians();
        let ry = eval_curve(&curves[1], t, clamp_overshoot).unwrap_or(0.0).to_radians();
        let rz = eval_curve(&curves[2], t, clamp_overshoot).unwrap_or(0.0).to_radians();
        let mut q = Quat::from_euler(EulerRot::XYZ, rx, ry, rz).normalize();
        if let Some(pq) = prev_q {
            if pq.dot(q) < 0.0 {
                q = -q;
            }
        }
        prev_q = Some(q);
        rots.push((t, q));
    }
    track.rotations = rots;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn curve_hermite_no_overshoot_when_clamped() {
        let keys = vec![
            CurveKey::new(0.0, 0.0, TangentMode::Auto),
            CurveKey::new(0.25, 0.0, TangentMode::Auto),
            CurveKey::new(0.5, 10.0, TangentMode::Auto),
            CurveKey::new(1.0, 10.0, TangentMode::Auto),
        ];
        for i in 0..=100 {
            let t = i as f64 / 100.0;
            let v = eval_curve(&keys, t, true).unwrap();
            assert!((-1e-4..=10.0 + 1e-4).contains(&v), "overshoot at t={t}: {v}");
        }
    }
}
