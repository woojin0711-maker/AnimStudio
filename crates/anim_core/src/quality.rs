//! Scores a melee attack clip against how professionally made game attacks move.
//!
//! The reference is a table of percentiles only (`quality_ref.json`), measured on humanoid enemy
//! attacks with `examples/build_quality_ref.rs`. Lengths are divided by leg length, so any
//! character size compares. The table and the scorer share `features`, so they cannot drift apart.

use glam::Vec3;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use crate::layer::LayerStack;
use crate::motion_ops::bone_for_role;
use crate::skeleton::Skeleton;

pub const FPS: f64 = 30.0;
/// root, pelvis, spine, mid spine, chest, neck, head, then clavicle/shoulder/elbow/hand L and R,
/// hip/knee/ankle/ball L and R, weapon end.
pub const JOINTS: usize = 24;
const PELVIS: usize = 1;
const MID: usize = 3;
const CHEST: usize = 4;
const NECK: usize = 5;
const HEAD: usize = 6;
const SHO_L: usize = 8;
const ELB_L: usize = 9;
const HAND_L: usize = 10;
const SHO_R: usize = 12;
const ELB_R: usize = 13;
const HAND_R: usize = 14;
const HIP_L: usize = 15;
const KNEE_L: usize = 16;
const FOOT_L: usize = 17;
const TOE_L: usize = 18;
const HIP_R: usize = 19;
const KNEE_R: usize = 20;
const FOOT_R: usize = 21;
const TOE_R: usize = 22;
const TIP: usize = 23;
const BODY: [usize; 11] = [
    PELVIS, CHEST, HEAD, ELB_L, HAND_L, ELB_R, HAND_R, KNEE_L, FOOT_L, KNEE_R, FOOT_R,
];

/// Joint positions per frame at 30 fps, Y up, metres.
pub type Motion = Vec<[Vec3; JOINTS]>;

/// `(group, metric, penalise low, penalise high, what to change when it is off)`.
#[rustfmt::skip]
pub const METRICS: &[(&str, &str, bool, bool, &str)] = &[
    ("size", "tip_path", true, false, "무기가 지나는 길이 짧습니다. 감기와 여운을 더 크게 잡으세요."),
    ("size", "hand_path", true, false, "무기 든 손이 몸 가까이에서만 움직입니다. 몸에서 멀리 크게 돌리세요."),
    ("size", "offhand_path", true, false, "반대쪽 팔이 거의 안 움직입니다. 균형을 잡듯 반대로 벌리세요."),
    ("size", "head_path", true, false, "머리(상체 전체)가 제자리입니다. 골반 이동과 기울기를 늘리세요."),
    ("size", "chest_yaw", true, false, "가슴 회전이 작습니다. 반대로 더 감았다가 더 돌리세요."),
    ("size", "lean_max", true, true, "타격 때 상체 기울기가 보통 범위를 벗어납니다(앞으로 40~50도가 보통)."),
    ("size", "lean_range", true, false, "상체 기울기가 변하지 않습니다. 준비 때 세우고 타격 때 숙이세요."),
    ("size", "elbow_range", true, false, "무기 팔 팔꿈치가 거의 안 굽혀집니다. 준비 때 접고 타격 때 펴세요."),
    ("size", "hit_reach", true, false, "타격 순간 무기가 몸에서 가깝습니다. 무기 끝이 가장 빠를 때 팔을 펴고 무기를 팔 방향으로 눕히세요."),
    ("size", "arm_at_hit", true, false, "타격 때 팔이 굽어 있습니다. 준비 때 접고, 맞는 순간 쭉 펴고, 지나간 뒤 다시 접으세요."),
    ("weight", "weapon_drag", true, false, "무기가 손을 끌려오지 않고 앞서갑니다. 휘두르기 시작할 때 무기를 손보다 60도쯤 뒤에 두세요."),
    ("weight", "pull_back", false, true, "찌르기 전에 몸이 뒤로 물러났다 나갑니다. 몸은 계속 앞으로 보내고 손만 남겨 두세요."),
    ("weight", "pelvis_path", true, false, "골반이 제자리입니다. 준비 때 한 발, 타격 때 다른 발로 체중을 옮기세요."),
    ("weight", "pelvis_height", true, true, "골반 높낮이가 보통 범위를 벗어납니다. 타격 순간 다리 길이의 15~30%만큼 낮추세요."),
    ("weight", "pelvis_travel", true, false, "몸이 앞뒤로 나가지 않습니다. 타격 방향으로 밀고 들어가세요."),
    ("weight", "foot_path", true, false, "발을 거의 디디지 않습니다. 때리기 전에 두 걸음을 넣으세요."),
    ("weight", "step_lift", true, false, "발이 바닥을 끕니다. 걸음마다 발을 더 드세요."),
    ("weight", "steps_before_hit", true, false, "타격 전 걸음 수가 적습니다. 보통 2걸음입니다."),
    ("weight", "knee_range", true, false, "무릎이 거의 안 굽혀집니다. 더 깊이 앉았다 펴세요."),
    ("flow", "detail", true, false, "포즈 몇 개를 이은 티가 납니다. 부위마다 키 시각을 어긋나게 하고 겹침을 늘리세요."),
    ("flow", "speed_corr", false, true, "모든 관절이 같은 박자로 빨라지고 느려집니다. 부위별로 시간차를 주세요."),
    ("flow", "stopped_joints", false, true, "멈춰 있는 관절이 많습니다. 버티는 동안에도 조금씩 흐르게 하세요."),
    ("flow", "slowest_body", true, false, "준비 중 몸 전체가 멈추는 순간이 있습니다. 극점에서도 계속 움직이세요."),
    ("flow", "onset_spread", true, false, "휘두를 때 모든 부위가 동시에 출발합니다. 골반, 가슴, 팔 순서로 늦추세요."),
    ("flow", "snap", false, true, "팔꿈치나 무릎이 순간적으로 튑니다. 그 순간의 자세를 완만하게 잇고 관절 뒤집힘을 없애세요."),
    ("flow", "dims", true, false, "몸이 한 덩어리로 움직입니다. 팔·머리·골반에 서로 다른 움직임을 주세요."),
    ("tempo", "windup_s", true, true, "준비 시간이 보통 범위를 벗어납니다(0.5~1.5초)."),
    ("tempo", "peak_speed", true, false, "타격이 느립니다. 휘두르는 구간을 더 짧게 하세요."),
    ("tempo", "windup_ratio", true, true, "준비 속도가 최고 속도의 9~29%를 벗어납니다."),
    ("tempo", "accel_frames", true, true, "가속이 너무 길거나 짧습니다. 2~9프레임이 보통입니다."),
    ("tempo", "decay_frames", true, true, "감속이 너무 길거나 짧습니다. 1~6프레임이 보통입니다."),
    ("tempo", "follow_path", true, false, "타격 뒤 무기가 바로 멈춥니다. 여운으로 더 흘려 보내세요."),
    ("tempo", "recover_s", true, true, "타격 뒤 복귀 시간이 보통 범위를 벗어납니다."),
    ("contact", "foot_skate", false, true, "디딘 발이 미끄러집니다. 발을 고정하거나 걸음으로 바꾸세요."),
    ("contact", "plant_gap_frames", false, true, "마지막 발 착지와 타격 박자가 어긋납니다. 힘이 최대가 되거나 최대 사거리로 뻗는 순간에 맞춰 발을 디디세요(전진 관성형은 +0~3프레임 허용)."),
];

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Reference {
    pub clips: usize,
    pub characters: usize,
    /// metric -> [p5, p10, p25, p50, p75, p90, p95]
    pub percentiles: BTreeMap<String, [f64; 7]>,
}

pub fn reference() -> Reference {
    serde_json::from_str(include_str!("quality_ref.json")).unwrap_or_default()
}

#[derive(Debug, Clone, Serialize)]
pub struct MetricResult {
    pub group: &'static str,
    pub metric: &'static str,
    pub value: f64,
    /// p10, p50 and p90 of the reference.
    pub reference: [f64; 3],
    pub score: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub advice: Option<&'static str>,
}

#[derive(Debug, Clone, Serialize)]
pub struct QualityReport {
    pub total: f64,
    pub groups: BTreeMap<&'static str, f64>,
    /// Frames (30 fps): the strike starts, the weapon is fastest, the strike ends.
    pub strike_frames: [usize; 3],
    pub metrics: Vec<MetricResult>,
}

// ---- small helpers -------------------------------------------------------------------------

fn col(m: &Motion, j: usize) -> Vec<Vec3> {
    m.iter().map(|f| f[j]).collect()
}

/// Central differences, per second.
fn speed(p: &[Vec3]) -> Vec<f64> {
    let n = p.len();
    (0..n)
        .map(|i| {
            let (a, b) = (i.saturating_sub(1), (i + 1).min(n - 1));
            (p[b] - p[a]).length() as f64 / (b - a).max(1) as f64 * FPS
        })
        .collect()
}

fn smooth(x: &[f64]) -> Vec<f64> {
    let n = x.len();
    (0..n)
        .map(|i| if i == 0 || i + 1 == n { x[i] } else { 0.25 * x[i - 1] + 0.5 * x[i] + 0.25 * x[i + 1] })
        .collect()
}

fn path(p: &[Vec3]) -> f64 {
    p.windows(2).map(|w| (w[1] - w[0]).length() as f64).sum()
}

fn flat(v: Vec3) -> Vec3 {
    Vec3::new(v.x, 0.0, v.z)
}

fn range(x: impl Iterator<Item = f64>) -> f64 {
    let (lo, hi) = x.fold((f64::MAX, f64::MIN), |(a, b), v| (a.min(v), b.max(v)));
    (hi - lo).max(0.0)
}

fn percentile(x: &[f64], q: f64) -> f64 {
    let mut v = x.to_vec();
    v.sort_by(f64::total_cmp);
    let p = q * (v.len() - 1) as f64;
    let i = p.floor() as usize;
    v[i] + (v[(i + 1).min(v.len() - 1)] - v[i]) * (p - i as f64)
}

fn yaw_unwrapped(m: &Motion, a: usize, b: usize) -> Vec<f64> {
    let mut out: Vec<f64> = Vec::with_capacity(m.len());
    for f in m {
        let v = f[a] - f[b];
        let mut y = (v.x as f64).atan2(v.z as f64).to_degrees();
        if let Some(&p) = out.last() {
            y -= ((y - p) / 360.0).round() * 360.0;
        }
        out.push(y);
    }
    out
}

fn joint_angle(f: &[Vec3; JOINTS], a: usize, b: usize, c: usize) -> f64 {
    let (u, v) = (f[a] - f[b], f[c] - f[b]);
    if u.length_squared() < 1e-10 || v.length_squared() < 1e-10 {
        return 180.0;
    }
    u.angle_between(v).to_degrees() as f64
}

fn leg_length(m: &Motion) -> f64 {
    let l: Vec<f64> = m
        .iter()
        .map(|f| ((f[HIP_L] - f[KNEE_L]).length() + (f[KNEE_L] - f[FOOT_L]).length()) as f64)
        .collect();
    percentile(&l, 0.5)
}

/// Eigenvalues of a symmetric matrix (cyclic Jacobi), largest first.
fn eigenvalues(mut a: Vec<Vec<f64>>) -> Vec<f64> {
    let n = a.len();
    let scale: f64 = (0..n).map(|i| a[i][i]).sum::<f64>().max(1e-12);
    for _ in 0..8 {
        let mut off = 0.0_f64;
        for p in 0..n {
            for q in p + 1..n {
                off = off.max(a[p][q].abs());
                if a[p][q].abs() < 1e-7 * scale {
                    continue;
                }
                let th = (a[q][q] - a[p][p]) / (2.0 * a[p][q]);
                let t = th.signum() / (th.abs() + (th * th + 1.0).sqrt());
                let c = 1.0 / (t * t + 1.0).sqrt();
                let s = t * c;
                for row in a.iter_mut() {
                    let (x, y) = (row[p], row[q]);
                    row[p] = c * x - s * y;
                    row[q] = s * x + c * y;
                }
                for k in 0..n {
                    let (x, y) = (a[p][k], a[q][k]);
                    a[p][k] = c * x - s * y;
                    a[q][k] = s * x + c * y;
                }
            }
        }
        if off < 1e-6 * scale {
            break;
        }
    }
    let mut e: Vec<f64> = (0..n).map(|i| a[i][i].max(0.0)).collect();
    e.sort_by(|x, y| y.total_cmp(x));
    e
}

/// Monotone cubic through `keys` (frame indices) of `x`, evaluated at every frame.
fn pchip(x: &[f64], keys: &[usize]) -> Vec<f64> {
    let k = keys.len();
    let h: Vec<f64> = keys.windows(2).map(|w| (w[1] - w[0]) as f64).collect();
    let d: Vec<f64> = (0..k - 1).map(|i| (x[keys[i + 1]] - x[keys[i]]) / h[i]).collect();
    let mut m = vec![0.0; k];
    m[0] = d[0];
    m[k - 1] = d[k - 2];
    for i in 1..k - 1 {
        if d[i - 1] * d[i] > 0.0 {
            let (w1, w2) = (2.0 * h[i] + h[i - 1], h[i] + 2.0 * h[i - 1]);
            m[i] = (w1 + w2) / (w1 / d[i - 1] + w2 / d[i]);
        }
    }
    let mut out = vec![0.0; x.len()];
    for i in 0..k - 1 {
        for f in keys[i]..=keys[i + 1] {
            let s = (f - keys[i]) as f64 / h[i];
            let (s2, s3) = (s * s, s * s * s);
            out[f] = (2.0 * s3 - 3.0 * s2 + 1.0) * x[keys[i]]
                + (s3 - 2.0 * s2 + s) * h[i] * m[i]
                + (-2.0 * s3 + 3.0 * s2) * x[keys[i + 1]]
                + (s3 - s2) * h[i] * m[i + 1];
        }
    }
    out
}

/// Share of the body's movement that eight whole-body poses plus interpolation cannot explain.
/// Pose-to-pose animation scores near 0.1, finished animation near 0.3.
fn detail(m: &Motion, leg: f64) -> f64 {
    const PARTS: [usize; 11] = [MID, CHEST, HEAD, ELB_L, HAND_L, ELB_R, HAND_R, KNEE_L, FOOT_L, KNEE_R, FOOT_R];
    let n = m.len();
    let cols: Vec<Vec<f64>> = PARTS
        .iter()
        .flat_map(|&j| (0..3).map(move |c| (j, c)))
        .map(|(j, c)| m.iter().map(|f| ((f[j] - f[PELVIS])[c]) as f64 / leg).collect())
        .collect();
    let err = |keys: &[usize]| -> Vec<f64> {
        let mut e = vec![0.0; n];
        for x in &cols {
            for (i, y) in pchip(x, keys).iter().enumerate() {
                e[i] += (x[i] - y).powi(2);
            }
        }
        e
    };
    let mut keys = vec![0, n - 1];
    for _ in 0..6 {
        let e = err(&keys);
        let far = |i: usize| keys.iter().all(|&k| i.abs_diff(k) > 1);
        let Some(i) = (0..n).filter(|&i| far(i)).max_by(|&a, &b| e[a].total_cmp(&e[b])) else {
            break;
        };
        keys.push(i);
        keys.sort_unstable();
    }
    let res: f64 = err(&keys).iter().sum();
    let amp: f64 = cols
        .iter()
        .map(|x| {
            let mean = x.iter().sum::<f64>() / n as f64;
            x.iter().map(|v| (v - mean).powi(2)).sum::<f64>()
        })
        .sum();
    (res / amp.max(1e-9)).sqrt()
}

/// Airborne stretches of one foot: `(first frame, landing frame, lift)`, steps longer than 12% of a leg.
fn foot_steps(m: &Motion, foot: usize, toe: usize, leg: f64) -> Vec<(usize, usize, f64)> {
    let h = |j: usize| speed(&m.iter().map(|f| flat(f[j])).collect::<Vec<_>>());
    let (a, b) = (h(foot), h(toe));
    let moving: Vec<bool> = a.iter().zip(&b).map(|(x, y)| x.min(*y) / leg > 0.6).collect();
    let n = m.len();
    let mut out = Vec::new();
    let mut i = 0;
    while i < n {
        if !moving[i] {
            i += 1;
            continue;
        }
        let s = i;
        while i < n && moving[i] {
            i += 1;
        }
        let (p, q) = (m[s.saturating_sub(1)][foot], m[i.min(n - 1)][foot]);
        if i - s >= 3 && flat(q - p).length() as f64 / leg > 0.12 {
            let top = m[s..i].iter().map(|f| f[foot].y).fold(f32::MIN, f32::max);
            out.push((s, i, (top - p.y.min(q.y)) as f64 / leg));
        }
    }
    out
}

// ---- features ------------------------------------------------------------------------------

/// Strike boundaries around the fastest moment of the weapon end: below a quarter of that speed
/// the strike has not started or is over. `hit` narrows the search to the known hit frames.
pub fn strike(m: &Motion, hit: Option<(usize, usize)>) -> (usize, usize, usize) {
    let v = speed(&col(m, TIP));
    let n = v.len();
    let (a, b) = match hit {
        Some((s, e)) if s.saturating_sub(3) < (e + 4).min(n) => (s.saturating_sub(3), (e + 4).min(n)),
        _ => (0, n),
    };
    let peak = (a..b).max_by(|&x, &y| v[x].total_cmp(&v[y])).unwrap_or(0);
    let th = 0.25 * v[peak];
    let (mut s, mut e) = (peak, peak);
    while s > 0 && v[s - 1] > th {
        s -= 1;
    }
    while e + 1 < n && v[e + 1] > th {
        e += 1;
    }
    (s, peak, e)
}

type Features = (BTreeMap<&'static str, f64>, [usize; 3]);

/// `None` when the clip has no readable strike (too short before or after it).
pub fn features(m: &Motion, hit: Option<(usize, usize)>) -> Option<Features> {
    let n = m.len();
    if n < 20 || m.iter().flatten().any(|p| !p.is_finite()) {
        return None;
    }
    let leg = leg_length(m);
    let (s, peak, e) = strike(m, hit);
    if s < 6 || e + 4 > n || leg < 0.05 {
        return None;
    }
    let mut f = BTreeMap::new();
    let upto = |j: usize, end: usize| path(&col(m, j)[..end.min(n)]) / leg;
    let near = (e + 8).min(n);
    let tip_v = speed(&col(m, TIP));

    f.insert("tip_path", upto(TIP, e + 1));
    f.insert("hand_path", upto(HAND_R, e + 1));
    f.insert("offhand_path", upto(HAND_L, e + 1));
    f.insert("head_path", upto(HEAD, e + 1));
    f.insert("pelvis_path", upto(PELVIS, e + 1));
    f.insert("chest_yaw", range(yaw_unwrapped(m, SHO_R, SHO_L)[..near].iter().copied()));
    let lean: Vec<f64> = m
        .iter()
        .map(|p| (p[NECK] - p[PELVIS]).angle_between(Vec3::Y).to_degrees() as f64)
        .collect();
    f.insert("lean_max", lean[..near].iter().copied().fold(0.0, f64::max));
    f.insert("lean_range", range(lean[..near].iter().copied()));
    f.insert("elbow_range", range(m[..near].iter().map(|p| joint_angle(p, SHO_R, ELB_R, HAND_R))));
    let knee = |a, b, c| range(m[..near].iter().map(|p| joint_angle(p, a, b, c)));
    f.insert("knee_range", knee(HIP_L, KNEE_L, FOOT_L).max(knee(HIP_R, KNEE_R, FOOT_R)));
    f.insert("pelvis_height", range(m[..(e + 10).min(n)].iter().map(|p| p[PELVIS].y as f64)) / leg);
    let travel = m[..=e].iter().map(|p| flat(p[PELVIS] - m[0][PELVIS]).length() as f64).fold(0.0, f64::max);
    f.insert("pelvis_travel", travel / leg);
    let ground = |j: usize| path(&m[..=e].iter().map(|p| flat(p[j])).collect::<Vec<_>>());
    f.insert("foot_path", (ground(FOOT_L) + ground(FOOT_R)) / leg);
    let lift = |j: usize| range(m[..=e].iter().map(|p| p[j].y as f64)) / leg;
    f.insert("step_lift", lift(FOOT_L).max(lift(FOOT_R)));

    // How the arm and the weapon work together around the hit.
    let reach = |i: usize| (m[i][HAND_R] - m[i][SHO_R]).length() as f64;
    let arm: Vec<f64> = m.iter().map(|p| ((p[ELB_R] - p[SHO_R]).length() + (p[HAND_R] - p[ELB_R]).length()) as f64).collect();
    let arm = percentile(&arm, 0.5).max(1e-6);
    f.insert("arm_at_hit", (peak - 1..(peak + 4).min(n)).map(reach).fold(0.0, f64::max) / arm);
    let out = |i: usize| flat(m[i][TIP] - m[i][PELVIS]);
    f.insert("hit_reach", (peak..(peak + 4).min(n)).map(|i| out(i).length() as f64).fold(0.0, f64::max) / leg);
    let heading = |v: Vec3| (v.x as f64).atan2(v.z as f64).to_degrees();
    let wrap = |a: f64| a - (a / 360.0).round() * 360.0;
    let along = (s.max(peak.saturating_sub(2))..(peak + 2).min(n - 1))
        .map(|i| (m[i + 1][TIP] - m[i][TIP]).normalize_or_zero().dot((m[i][TIP] - m[i][HAND_R]).normalize_or_zero()) as f64)
        .fold((0.0, 0), |(a, k), x| (a + x, k + 1));
    let along = along.0 / along.1.max(1) as f64;
    let long = percentile(&m.iter().map(|p| (p[TIP] - p[HAND_R]).length() as f64).collect::<Vec<_>>(), 0.5) / leg > 0.6;
    if long && along < 0.45 && f["chest_yaw"] > 90.0 {
        // Degrees the weapon points behind the hand, seen from above, on the way to its top speed.
        let turn: f64 = (s..e).map(|i| wrap(heading(out(i + 1)) - heading(out(i)))).sum();
        let lag: f64 = (s..=peak)
            .map(|i| wrap(heading(m[i][HAND_R] - m[i][SHO_R]) - heading(m[i][TIP] - m[i][HAND_R])) * turn.signum())
            .sum();
        f.insert("weapon_drag", lag / (peak - s + 1) as f64);
    }
    if long && along > 0.7 {
        let toward = flat(m[(peak + 1).min(n - 1)][TIP] - m[peak - 1][TIP]).normalize_or_zero();
        let (mut top, mut back) = (0.0_f64, 0.0_f64);
        for p in &m[..=peak] {
            let x = (p[PELVIS] - m[0][PELVIS]).dot(toward) as f64 / leg;
            top = top.max(x);
            back = back.max(top - x);
        }
        f.insert("pull_back", back);
    }

    let mut steps = foot_steps(m, FOOT_L, TOE_L, leg);
    steps.extend(foot_steps(m, FOOT_R, TOE_R, leg));
    f.insert("steps_before_hit", steps.iter().filter(|x| x.0 < peak).count() as f64);
    let gap = steps
        .iter()
        .filter(|x| x.0 < peak && x.1 < peak + 12)
        .map(|x| x.1 as f64 - peak as f64)
        .fold(f64::MIN, f64::max);
    f.insert("plant_gap_frames", if gap == f64::MIN { 12.0 } else { (gap - 3.0).abs() });
    // Horizontal speed of a ball of the foot that is down on the floor and not taking a step.
    let mut skate = (0.0, 0usize);
    for (foot, toe) in [(FOOT_L, TOE_L), (FOOT_R, TOE_R)] {
        let v = speed(&m.iter().map(|p| flat(p[toe])).collect::<Vec<_>>());
        let floor = m.iter().map(|p| p[toe].y).fold(f32::MAX, f32::min);
        let air = foot_steps(m, foot, toe, leg);
        for i in 0..n {
            let down = (m[i][toe].y - floor) as f64 / leg < 0.04;
            if down && !air.iter().any(|x| i + 1 >= x.0 && i <= x.1) {
                skate = (skate.0 + v[i] / leg, skate.1 + 1);
            }
        }
    }
    f.insert("foot_skate", skate.0 / skate.1.max(1) as f64);

    // Flow: everything below looks at the clip up to one second after the strike.
    let end = (e + 30).min(n);
    let cut: Motion = m[..end].to_vec();
    let v: Vec<Vec<f64>> = BODY.iter().map(|&j| speed(&col(&cut, j)).iter().map(|x| x / leg).collect()).collect();
    f.insert("detail", detail(&cut, leg));
    let logs: Vec<Vec<f64>> = v
        .iter()
        .map(|x| {
            let l: Vec<f64> = x.iter().map(|y| (y + 0.05).ln()).collect();
            let mean = l.iter().sum::<f64>() / l.len() as f64;
            let sd = (l.iter().map(|y| (y - mean).powi(2)).sum::<f64>() / l.len() as f64).sqrt().max(1e-9);
            l.iter().map(|y| (y - mean) / sd).collect()
        })
        .collect();
    let mut corr = (0.0, 0);
    for a in 0..logs.len() {
        for b in a + 1..logs.len() {
            corr.0 += logs[a].iter().zip(&logs[b]).map(|(x, y)| x * y).sum::<f64>() / end as f64;
            corr.1 += 1;
        }
    }
    f.insert("speed_corr", corr.0 / corr.1 as f64);
    let still = v.iter().flatten().filter(|&&x| x < 0.08).count();
    f.insert("stopped_joints", still as f64 / (v.len() * end) as f64);
    let sm: Vec<Vec<f64>> = v.iter().map(|x| smooth(x)).collect();
    let body: Vec<f64> = (0..end).map(|i| sm.iter().map(|x| x[i]).sum::<f64>() / sm.len() as f64).collect();
    f.insert("slowest_body", percentile(&body[2..=s], 0.05));
    let onsets: Vec<f64> = v
        .iter()
        .map(|x| {
            let a = s.saturating_sub(12);
            let w = &x[a..(e + 3).min(end)];
            let p = (0..w.len()).max_by(|&i, &j| w[i].total_cmp(&w[j])).unwrap_or(0);
            let mut i = p;
            while i > 0 && w[i - 1] > 0.4 * w[p] {
                i -= 1;
            }
            i as f64
        })
        .collect();
    let mean = onsets.iter().sum::<f64>() / onsets.len() as f64;
    f.insert("onset_spread", (onsets.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / onsets.len() as f64).sqrt());
    // Sudden jumps of elbows and knees outside the strike, where nothing should be that abrupt.
    let mut snap = 0.0_f64;
    for j in [ELB_L, ELB_R, KNEE_L, KNEE_R] {
        for i in (1..end - 1).filter(|&i| i + 3 < s || i > e + 3) {
            let a = cut[i + 1][j] - cut[i][j] * 2.0 + cut[i - 1][j];
            snap = snap.max(a.length() as f64 / leg);
        }
    }
    f.insert("snap", snap);
    // Number of independent movements needed to describe 95% of the body's motion.
    let rows: Vec<Vec<f64>> = cut
        .iter()
        .map(|p| (2..TIP).flat_map(|j| ((p[j] - p[PELVIS]) / leg as f32).to_array()).map(f64::from).collect())
        .collect();
    let k = rows[0].len();
    let means: Vec<f64> = (0..k).map(|c| rows.iter().map(|r| r[c]).sum::<f64>() / end as f64).collect();
    let cov: Vec<Vec<f64>> = (0..k)
        .map(|a| (0..k).map(|b| rows.iter().map(|r| (r[a] - means[a]) * (r[b] - means[b])).sum()).collect())
        .collect();
    let eig = eigenvalues(cov);
    let total: f64 = eig.iter().sum::<f64>().max(1e-12);
    // Fractional count, so a small improvement still shows.
    let (mut acc, mut dims) = (0.0, 0.0);
    for x in &eig {
        if acc + x / total >= 0.95 {
            dims += (0.95 - acc) / (x / total);
            break;
        }
        acc += x / total;
        dims += 1.0;
    }
    f.insert("dims", dims);

    f.insert("windup_s", s as f64 / FPS);
    f.insert("peak_speed", tip_v[peak] / leg);
    f.insert("windup_ratio", tip_v[..=s].iter().sum::<f64>() / (s + 1) as f64 / tip_v[peak].max(1e-6));
    f.insert("accel_frames", (peak - s) as f64);
    f.insert("decay_frames", (e - peak) as f64);
    f.insert("follow_path", path(&col(m, TIP)[e..(e + 45).min(n)]) / leg);
    f.insert("recover_s", (n - 1 - e) as f64 / FPS);
    Some((f, [s, peak, e]))
}

/// 1 inside the middle half of the reference, 0.6 at its 5th/95th percentile, 0 well outside.
fn metric_score(r: &[f64; 7], low: bool, high: bool, x: f64) -> f64 {
    let [p5, _, p25, p50, p75, _, p95] = *r;
    let floor = 0.05 * p50.abs() + 1e-3;
    let mut s: f64 = 1.0;
    if low && x < p25 {
        s = s.min(1.0 - 0.4 * (p25 - x) / (p25 - p5).max(floor));
    }
    if high && x > p75 {
        s = s.min(1.0 - 0.4 * (x - p75) / (p95 - p75).max(floor));
    }
    s.clamp(0.0, 1.0)
}

pub fn score_motion(m: &Motion, hit: Option<(usize, usize)>, reference: &Reference) -> Option<QualityReport> {
    let (f, frames) = features(m, hit)?;
    let mut groups: BTreeMap<&'static str, (f64, usize)> = BTreeMap::new();
    let mut metrics = Vec::new();
    for &(group, metric, low, high, advice) in METRICS {
        let (Some(&value), Some(r)) = (f.get(metric), reference.percentiles.get(metric)) else {
            continue;
        };
        let score = metric_score(r, low, high, value);
        let g = groups.entry(group).or_default();
        *g = (g.0 + score, g.1 + 1);
        metrics.push(MetricResult {
            group,
            metric,
            value: (value * 1000.0).round() / 1000.0,
            reference: [r[1], r[3], r[5]],
            score: (score * 100.0).round(),
            advice: (score < 0.7).then_some(advice),
        });
    }
    let groups: BTreeMap<&'static str, f64> =
        groups.into_iter().map(|(k, (s, n))| (k, (100.0 * s / n as f64).round())).collect();
    let mean = groups.values().sum::<f64>() / groups.len().max(1) as f64;
    let worst = groups.values().copied().fold(100.0, f64::min);
    // One broken aspect ruins a clip, so the weakest group weighs in on its own.
    Some(QualityReport {
        total: (0.6 * mean + 0.4 * worst).round(),
        groups,
        strike_frames: frames,
        metrics,
    })
}

/// Samples the stack into the scorer's joint layout. `weapon` is `(bone, point in that bone)`;
/// without one the right hand stands in for the weapon end.
pub fn motion_from_stack(skel: &Skeleton, stack: &LayerStack, weapon: Option<(usize, Vec3)>) -> Result<Motion, String> {
    let need = |role: &str| {
        bone_for_role(skel, role).ok_or_else(|| format!("사람형 본을 찾을 수 없습니다: {role}"))
    };
    let pelvis = need("Hips")?;
    let neck = need("Neck")?;
    let spine = need("Spine")?;
    let chest = skel.bones[neck].parent.unwrap_or(spine);
    let mid = bone_for_role(skel, "UpperChest").or_else(|| bone_for_role(skel, "Chest")).unwrap_or(chest);
    let mut idx = vec![0, pelvis, spine, mid, chest, neck, need("Head")?];
    for side in ["L", "R"] {
        let shoulder = need(&format!("UpperArm_{side}"))?;
        idx.push(bone_for_role(skel, &format!("Clavicle_{side}")).unwrap_or(shoulder));
        idx.extend([shoulder, need(&format!("LowerArm_{side}"))?, need(&format!("Hand_{side}"))?]);
    }
    for side in ["L", "R"] {
        let foot = need(&format!("Foot_{side}"))?;
        idx.extend([need(&format!("UpperLeg_{side}"))?, need(&format!("LowerLeg_{side}"))?, foot]);
        idx.push(bone_for_role(skel, &format!("Toe_{side}")).unwrap_or(foot));
    }
    let frames = (stack.duration() * FPS).round() as usize + 1;
    Ok((0..frames)
        .map(|i| {
            let t = (i as f64 / FPS).min(stack.duration());
            let w = skel.compute_world_matrices(&stack.evaluate(skel, t));
            let mut f = [Vec3::ZERO; JOINTS];
            for (k, &b) in idx.iter().enumerate() {
                f[k] = w[b].w_axis.truncate();
            }
            let (b, p) = weapon.unwrap_or((idx[HAND_R], Vec3::ZERO));
            f[TIP] = w[b].transform_point3(p);
            f
        })
        .collect())
}
