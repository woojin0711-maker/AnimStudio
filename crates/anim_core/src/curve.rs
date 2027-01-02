use glam::{EulerRot, Quat};
use serde::{Deserialize, Serialize};

use crate::clip::{dedup_sorted_times, sample_quat_looped, Interpolation, Track};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum TangentMode {
    #[default]
    Auto,
    Aligned,
    Free,
    Linear,
    Step,
    Flat,
}

impl TangentMode {
    pub const ALL: [TangentMode; 6] = [
        TangentMode::Auto,
        TangentMode::Flat,
        TangentMode::Aligned,
        TangentMode::Free,
        TangentMode::Linear,
        TangentMode::Step,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            TangentMode::Auto => "auto",
            TangentMode::Flat => "flat",
            TangentMode::Aligned => "aligned",
            TangentMode::Free => "free",
            TangentMode::Linear => "linear",
            TangentMode::Step => "step",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|m| s.trim().eq_ignore_ascii_case(m.as_str()))
    }

    /// True for the modes that play the slopes stored in the key.
    pub fn has_own_slopes(self) -> bool {
        matches!(self, TangentMode::Aligned | TangentMode::Free)
    }

    /// Korean name; `graph_editor.rs` shows this one.
    pub fn label(self) -> &'static str {
        match self {
            TangentMode::Auto => "자동",
            TangentMode::Flat => "수평",
            TangentMode::Aligned => "한 줄 정렬",
            TangentMode::Free => "자유",
            TangentMode::Linear => "직선",
            TangentMode::Step => "계단",
        }
    }

    pub fn label_en(self) -> &'static str {
        match self {
            TangentMode::Auto => "Auto",
            TangentMode::Flat => "Flat",
            TangentMode::Aligned => "Aligned",
            TangentMode::Free => "Free",
            TangentMode::Linear => "Linear",
            TangentMode::Step => "Step",
        }
    }
}

/// One-click timing / easing presets applied to an outgoing segment between two keys.
/// Represented as a cubic Bezier easing curve `(x1, y1, x2, y2)` where `x` is normalized time
/// in `[0, 1]` and `y` is normalized progress (may go `< 0` for anticipation or `> 1` for overshoot).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EasePreset {
    AutoSmooth,
    Linear,
    Step,
    EaseIn,
    EaseOut,
    EaseInOut,
    SnappyStrike,
    HeavyWeight,
    Overshoot,
    Anticipate,
    Bounce,
    MovingHold,
}

impl EasePreset {
    pub const ALL: [EasePreset; 12] = [
        EasePreset::AutoSmooth,
        EasePreset::Linear,
        EasePreset::Step,
        EasePreset::EaseIn,
        EasePreset::EaseOut,
        EasePreset::EaseInOut,
        EasePreset::SnappyStrike,
        EasePreset::HeavyWeight,
        EasePreset::Overshoot,
        EasePreset::Anticipate,
        EasePreset::Bounce,
        EasePreset::MovingHold,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::AutoSmooth => "auto_smooth",
            Self::Linear => "linear",
            Self::Step => "step",
            Self::EaseIn => "ease_in",
            Self::EaseOut => "ease_out",
            Self::EaseInOut => "ease_in_out",
            Self::SnappyStrike => "snappy_strike",
            Self::HeavyWeight => "heavy_weight",
            Self::Overshoot => "overshoot",
            Self::Anticipate => "anticipate",
            Self::Bounce => "bounce",
            Self::MovingHold => "moving_hold",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "auto" => Some(Self::AutoSmooth),
            "snappy" => Some(Self::SnappyStrike),
            "heavy" => Some(Self::HeavyWeight),
            name => Self::ALL.into_iter().find(|p| p.as_str() == name),
        }
    }

    pub fn label_ko(self) -> &'static str {
        match self {
            Self::AutoSmooth => "부드럽게",
            Self::Linear => "일정하게",
            Self::Step => "계단",
            Self::EaseIn => "천천히 출발",
            Self::EaseOut => "천천히 멈춤",
            Self::EaseInOut => "부드러운 S",
            Self::SnappyStrike => "타격 스냅",
            Self::HeavyWeight => "묵직한 가속",
            Self::Overshoot => "반동 넘치기",
            Self::Anticipate => "예비동작",
            Self::Bounce => "통통 튐",
            Self::MovingHold => "미세 유지",
        }
    }

    pub fn label_en(self) -> &'static str {
        match self {
            Self::AutoSmooth => "Auto Smooth",
            Self::Linear => "Linear",
            Self::Step => "Step",
            Self::EaseIn => "Ease In",
            Self::EaseOut => "Ease Out",
            Self::EaseInOut => "Ease In-Out",
            Self::SnappyStrike => "Snappy Strike",
            Self::HeavyWeight => "Heavy Weight",
            Self::Overshoot => "Overshoot",
            Self::Anticipate => "Anticipate",
            Self::Bounce => "Bounce",
            Self::MovingHold => "Moving Hold",
        }
    }

    /// Cubic Bezier control points `(x1, y1, x2, y2)` for segment time warping,
    /// or `None` when handled specially (AutoSmooth, Step, Bounce).
    pub fn bezier_points(self) -> Option<[f32; 4]> {
        match self {
            Self::AutoSmooth | Self::Step | Self::Bounce => None,
            Self::Linear => Some([0.33, 0.33, 0.67, 0.67]),
            Self::EaseIn => Some([0.55, 0.0, 0.85, 0.25]),
            Self::EaseOut => Some([0.15, 0.75, 0.45, 1.0]),
            Self::EaseInOut => Some([0.42, 0.0, 0.58, 1.0]),
            Self::SnappyStrike => Some([0.08, 0.96, 0.18, 1.0]),
            Self::HeavyWeight => Some([0.65, 0.02, 0.22, 1.0]),
            Self::Overshoot => Some([0.34, 1.56, 0.64, 1.0]),
            Self::Anticipate => Some([0.36, 0.0, 0.66, -0.56]),
            Self::MovingHold => Some([0.12, 0.88, 0.88, 0.94]),
        }
    }

    /// Evaluates normalized segment progress `y` for normalized time `u` in `[0, 1]`.
    pub fn eval_progress(self, u: f32) -> f32 {
        let u = u.clamp(0.0, 1.0);
        match self {
            Self::Step => if u >= 1.0 { 1.0 } else { 0.0 },
            Self::Linear => u,
            Self::AutoSmooth => u * u * (3.0 - 2.0 * u),
            Self::Bounce => eval_bounce_out(u),
            _ => {
                if let Some([x1, y1, x2, y2]) = self.bezier_points() {
                    eval_cubic_bezier_easing(u, x1, y1, x2, y2)
                } else {
                    u
                }
            }
        }
    }
}

/// Evaluates a standard 1D cubic Bezier easing curve `(0,0) -> (x1,y1) -> (x2,y2) -> (1,1)`
/// at normalized time `x` in `[0, 1]` using Newton-Raphson with bisection fallback.
pub fn eval_cubic_bezier_easing(x: f32, x1: f32, y1: f32, x2: f32, y2: f32) -> f32 {
    if x <= 0.0 {
        return 0.0;
    }
    if x >= 1.0 {
        return 1.0;
    }
    let x1 = x1.clamp(0.0, 1.0);
    let x2 = x2.clamp(0.0, 1.0);
    let sample_x = |t: f32| -> f32 {
        let omt = 1.0 - t;
        3.0 * omt * omt * t * x1 + 3.0 * omt * t * t * x2 + t * t * t
    };
    let sample_dx = |t: f32| -> f32 {
        let omt = 1.0 - t;
        3.0 * omt * omt * x1 + 6.0 * omt * t * (x2 - x1) + 3.0 * t * t * (1.0 - x2)
    };
    let sample_y = |t: f32| -> f32 {
        let omt = 1.0 - t;
        3.0 * omt * omt * t * y1 + 3.0 * omt * t * t * y2 + t * t * t
    };

    let mut lo = 0.0_f32;
    let mut hi = 1.0_f32;
    let mut t = x;
    for _ in 0..8 {
        let err = sample_x(t) - x;
        if err.abs() < 1e-5 {
            break;
        }
        if err > 0.0 {
            hi = t;
        } else {
            lo = t;
        }
        let d = sample_dx(t);
        if d.abs() > 1e-5 {
            let next = t - err / d;
            t = if next > lo && next < hi { next } else { 0.5 * (lo + hi) };
        } else {
            t = 0.5 * (lo + hi);
        }
    }
    sample_y(t)
}

/// The easing that crosses `distance` metres in `seconds`, leaving at `v0` and arriving at `v1` m/s.
/// With the handles a third in, the curve is a cubic Hermite in time, so two segments given the same
/// speed at the key they share pass it without a jolt. A slope over 3 would run the move backwards.
pub fn speed_bezier(distance: f32, seconds: f32, v0: f32, v1: f32, max_slope: f32) -> [f32; 4] {
    let slope = |v: f32| (v * seconds / distance.max(1e-4)).clamp(0.0, max_slope);
    [1.0 / 3.0, slope(v0) / 3.0, 2.0 / 3.0, 1.0 - slope(v1) / 3.0]
}

fn eval_bounce_out(u: f32) -> f32 {
    let n1 = 7.5625;
    let d1 = 2.75;
    if u < 1.0 / d1 {
        n1 * u * u
    } else if u < 2.0 / d1 {
        let t = u - 1.5 / d1;
        n1 * t * t + 0.75
    } else if u < 2.5 / d1 {
        let t = u - 2.25 / d1;
        n1 * t * t + 0.9375
    } else {
        let t = u - 2.625 / d1;
        n1 * t * t + 0.984375
    }
}

/// Per-key scalar tangent with weighted handles (`in_weight` / `out_weight` in `(0, 1]`, default `1/3`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ChannelTangent {
    #[serde(default)]
    pub mode: TangentMode,
    #[serde(default)]
    pub in_tangent: f32,
    #[serde(default)]
    pub out_tangent: f32,
    #[serde(default = "default_handle_weight")]
    pub in_weight: f32,
    #[serde(default = "default_handle_weight")]
    pub out_weight: f32,
}

fn default_handle_weight() -> f32 {
    1.0 / 3.0
}

impl Default for ChannelTangent {
    fn default() -> Self {
        Self {
            mode: TangentMode::Auto,
            in_tangent: 0.0,
            out_tangent: 0.0,
            in_weight: 1.0 / 3.0,
            out_weight: 1.0 / 3.0,
        }
    }
}

impl ChannelTangent {
    pub fn with_mode(mode: TangentMode) -> Self {
        Self { mode, ..Self::default() }
    }

    pub fn is_default_auto(&self) -> bool {
        self.mode == TangentMode::Auto
            && (self.in_weight - 1.0 / 3.0).abs() < 1e-4
            && (self.out_weight - 1.0 / 3.0).abs() < 1e-4
    }
}

/// Optional per-key curve tangent & segment easing metadata stored alongside a track's key times.
/// The original Hermite polynomial of a Smooth segment cut by a work-range wall.
/// Quaternion components are kept before normalization so splitting is exact.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SmoothSpan {
    pub times: [f64; 2],
    pub values: [[f32; 4]; 2],
    pub slopes: [[f32; 4]; 2],
}

impl SmoothSpan {
    pub fn at(&self, t: f64) -> [f32; 4] {
        let dt = self.times[1] - self.times[0];
        let u = ((t - self.times[0]) / dt).clamp(0., 1.) as f32;
        let v = 1. - u;
        std::array::from_fn(|i| {
            self.values[0][i] * (1. + 2. * u) * v * v
                + self.values[1][i] * (1. + 2. * v) * u * u
                + dt as f32 * u * v * (v * self.slopes[0][i] - u * self.slopes[1][i])
        })
    }
}

/// Sparse: keys without custom tangents do not store an entry, keeping project files small and
/// preserving 100% identical playback on existing clips.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct KeyTangentSet {
    /// Local interpolation for the segment starting here, before easing and channel overrides.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interpolation: Option<crate::clip::Interpolation>,
    #[serde(default, skip_serializing_if = "no_spans")]
    pub smooth: [Option<SmoothSpan>; 3],
    #[serde(default, skip_serializing_if = "is_all_none")]
    pub t: [Option<ChannelTangent>; 3],
    #[serde(default, skip_serializing_if = "is_all_none")]
    pub r: [Option<ChannelTangent>; 3],
    #[serde(default, skip_serializing_if = "is_all_none")]
    pub s: [Option<ChannelTangent>; 3],
    /// Outgoing segment easing preset (affects all channels on this key if no per-axis override).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ease: Option<EasePreset>,
    /// Custom outgoing cubic Bezier time-warp `(x1, y1, x2, y2)` overriding `ease` when set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_bezier: Option<[f32; 4]>,
}

fn no_spans(arr: &[Option<SmoothSpan>; 3]) -> bool {
    arr.iter().all(Option::is_none)
}

fn is_all_none(arr: &[Option<ChannelTangent>; 3]) -> bool {
    arr.iter().all(Option::is_none)
}

impl KeyTangentSet {
    pub fn is_empty(&self) -> bool {
        self.interpolation.is_none() && no_spans(&self.smooth) && is_all_none(&self.t)
            && is_all_none(&self.r)
            && is_all_none(&self.s)
            && self.ease.is_none()
            && self.custom_bezier.is_none()
    }

    /// The same curve shape after the stretch before the key became `before` times as long and the one after it
    /// `after` times: a slope is a value per second.
    pub fn stretched(mut self, before: f64, after: f64) -> Self {
        for c in self.t.iter_mut().chain(&mut self.r).chain(&mut self.s).flatten() {
            c.in_tangent /= before as f32;
            c.out_tangent /= after as f32;
        }
        self
    }

    pub fn eval_segment_ease(&self, u: f32) -> Option<f32> {
        if let Some([x1, y1, x2, y2]) = self.custom_bezier {
            return Some(eval_cubic_bezier_easing(u, x1, y1, x2, y2));
        }
        self.ease.map(|e| e.eval_progress(u))
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct CurveKey {
    pub time: f64,
    pub value: f32,
    pub in_tangent: f32,
    pub out_tangent: f32,
    pub mode: TangentMode,
    #[serde(default = "default_handle_weight")]
    pub in_weight: f32,
    #[serde(default = "default_handle_weight")]
    pub out_weight: f32,
}

impl CurveKey {
    pub fn new(time: f64, value: f32, mode: TangentMode) -> Self {
        Self {
            time,
            value,
            in_tangent: 0.0,
            out_tangent: 0.0,
            mode,
            in_weight: 1.0 / 3.0,
            out_weight: 1.0 / 3.0,
        }
    }

    pub fn from_tangent(time: f64, value: f32, tan: ChannelTangent) -> Self {
        Self {
            time,
            value,
            in_tangent: tan.in_tangent,
            out_tangent: tan.out_tangent,
            mode: tan.mode,
            in_weight: tan.in_weight.clamp(0.02, 0.95),
            out_weight: tan.out_weight.clamp(0.02, 0.95),
        }
    }

    pub fn to_channel_tangent(&self) -> ChannelTangent {
        ChannelTangent {
            mode: self.mode,
            in_tangent: self.in_tangent,
            out_tangent: self.out_tangent,
            in_weight: self.in_weight.clamp(0.02, 0.95),
            out_weight: self.out_weight.clamp(0.02, 0.95),
        }
    }
}

/// Evaluates a scalar curve with full support for weighted Bezier handles, Flat/Free/Aligned/
/// Auto/Linear/Step tangent modes, and optional overshoot clamping on Auto keys.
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
            let mut m0 = match k0.mode {
                TangentMode::Auto => auto_slope(keys, i0),
                TangentMode::Flat => 0.0,
                TangentMode::Linear => (k1.value - k0.value) / dt,
                TangentMode::Step => 0.0,
                TangentMode::Aligned | TangentMode::Free => k0.out_tangent,
            };
            let mut m1 = match k1.mode {
                TangentMode::Auto => auto_slope(keys, i1),
                TangentMode::Flat => 0.0,
                TangentMode::Linear => (k1.value - k0.value) / dt,
                TangentMode::Step => 0.0,
                TangentMode::Aligned | TangentMode::Free => k1.in_tangent,
            };

            let custom_weights = (k0.out_weight - 1.0 / 3.0).abs() > 1e-3
                || (k1.in_weight - 1.0 / 3.0).abs() > 1e-3;
            let both_auto = k0.mode == TangentMode::Auto && k1.mode == TangentMode::Auto;

            if (clamp_overshoot && both_auto) || (k0.mode == TangentMode::Auto && k1.mode == TangentMode::Auto && !custom_weights) {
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

            if custom_weights {
                // True 2D cubic Bezier `(t(s), v(s))` with weighted horizontal handle lengths.
                let w0 = k0.out_weight.clamp(0.02, 0.95);
                let w1 = k1.in_weight.clamp(0.02, 0.95);
                let x1 = w0;
                let x2 = 1.0 - w1;
                let y0 = k0.value;
                let y3 = k1.value;
                let y1 = y0 + m0 * (w0 * dt);
                let y2 = y3 - m1 * (w1 * dt);
                let s = solve_bezier_x(u, x1, x2);
                let oms = 1.0 - s;
                Some(
                    oms * oms * oms * y0
                        + 3.0 * oms * oms * s * y1
                        + 3.0 * oms * s * s * y2
                        + s * s * s * y3,
                )
            } else {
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
}

/// Evaluates the instantaneous velocity `dv/dt` of a curve at `time` via central difference.
pub fn eval_curve_velocity(keys: &[CurveKey], time: f64, clamp_overshoot: bool) -> f32 {
    let eps = 1e-3;
    let a = eval_curve(keys, (time - eps).max(0.0), clamp_overshoot).unwrap_or(0.0);
    let b = eval_curve(keys, time + eps, clamp_overshoot).unwrap_or(0.0);
    let dt = ((time + eps) - (time - eps).max(0.0)).max(1e-6) as f32;
    (b - a) / dt
}

fn solve_bezier_x(target_x: f32, x1: f32, x2: f32) -> f32 {
    let mut lo = 0.0_f32;
    let mut hi = 1.0_f32;
    let mut s = target_x;
    for _ in 0..8 {
        let oms = 1.0 - s;
        let bx = 3.0 * oms * oms * s * x1 + 3.0 * oms * s * s * x2 + s * s * s;
        let err = bx - target_x;
        if err.abs() < 1e-5 {
            break;
        }
        if err > 0.0 {
            hi = s;
        } else {
            lo = s;
        }
        let dbx = 3.0 * oms * oms * x1 + 6.0 * oms * s * (x2 - x1) + 3.0 * s * s * (1.0 - x2);
        if dbx.abs() > 1e-5 {
            let next = s - err / dbx;
            s = if next > lo && next < hi { next } else { 0.5 * (lo + hi) };
        } else {
            s = 0.5 * (lo + hi);
        }
    }
    s
}

pub fn auto_slope(keys: &[CurveKey], idx: usize) -> f32 {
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

/// The keys of one channel (`group` 0 = T, 1 = R in Euler degrees, 2 = S) as a scalar curve.
pub fn channel_keys(track: &Track, group: u8, axis: usize) -> Vec<CurveKey> {
    let of = |keys: &[(f64, glam::Vec3)]| keys.iter().map(|&(t, v)| CurveKey::new(t, v[axis], TangentMode::Auto)).collect();
    match group {
        0 => of(&track.translations),
        1 => std::mem::take(&mut extract_euler_curves(track)[axis]),
        _ => of(&track.scales),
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

/// The Euler angles closest to `prev` that turn a bone the same way as `raw` (XYZ order, degrees).
/// Every rotation has two such triples, whole turns aside: without the second one X and Z jump half
/// a turn when Y passes 90 degrees, and a curve drawn through the jump spins the bone around.
pub fn closest_euler_xyz_deg(prev: [f32; 3], mut raw: [f32; 3]) -> [f32; 3] {
    // At Y = +-90 only the sum (or difference) of X and Z is known, and `to_euler` puts it all in X.
    if raw[1].abs() > 89.9998 {
        raw[0] += raw[1].signum() * (raw[2] - prev[2]);
        raw[2] = prev[2];
    }
    let near = |deg: [f32; 3]| [0, 1, 2].map(|a| unwrap_angle_deg(prev[a], deg[a]));
    let gap = |deg: &[f32; 3]| (0..3).map(|a| (deg[a] - prev[a]).powi(2)).sum::<f32>();
    let same = near(raw);
    let other = near([raw[0] + 180.0, 180.0 - raw[1], raw[2] + 180.0]);
    if gap(&other) < gap(&same) { other } else { same }
}

/// `q` as XYZ Euler degrees, on the branch closest to `prev` when there is one.
pub fn euler_xyz_deg(q: Quat, prev: Option<[f32; 3]>) -> [f32; 3] {
    // In f64: next to Y = 90 the f32 angles are a thousandth of a degree off.
    let (rx, ry, rz) = q.as_dquat().normalize().to_euler(EulerRot::XYZ);
    let raw = [rx, ry, rz].map(|a| a.to_degrees() as f32);
    prev.map_or(raw, |p| closest_euler_xyz_deg(p, raw))
}

pub fn extract_euler_curves(track: &Track) -> [Vec<CurveKey>; 3] {
    let sampler = crate::clip::TrackSampler::new(track);
    let mut out = [Vec::new(), Vec::new(), Vec::new()];
    let mut prev = None;
    for &(t, q) in &track.rotations {
        let deg = euler_xyz_deg(q, prev);
        prev = Some(deg);
        let tset = sampler.tangent(t, 1e-3);
        for a in 0..3 {
            let key = match tset.and_then(|ts| ts.r[a]) {
                Some(ct) => CurveKey::from_tangent(t, deg[a], ct),
                None => CurveKey::new(t, deg[a], TangentMode::Auto),
            };
            out[a].push(key);
        }
    }
    out
}

/// The rotation a track plays at each of `times` (in order), as XYZ Euler degrees for the curve
/// editor. Sampled from the quaternion keys with the clip's interpolation, the same way playback
/// does, then kept on one branch along the samples so the drawn line has no 180 or 360 degree jumps.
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
        out.push(euler_xyz_deg(q, out.last().copied()));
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

    #[test]
    fn euler_filter_prevents_180_branch_flip_near_gimbal_lock() {
        let turn = |d: [f32; 3]| Quat::from_euler(EulerRot::XYZ, d[0].to_radians(), d[1].to_radians(), d[2].to_radians());
        // `angle_between` is too coarse for a thousandth of a degree.
        let off = |a: Quat, b: Quat| (2.0 * (a.inverse() * b).normalize().xyz().length().asin()).to_degrees();
        let track = |rotations: Vec<(f64, Quat)>| Track { rotations, ..Track::new(0) };
        let far = |a: [f32; 3], b: [f32; 3]| [0, 1, 2].map(|i| (a[i] - b[i]).abs());

        // Two real keys whose plain angles lie 150, 129 and 165 degrees apart.
        let [a, b] = [[-166.7, 78.3, 171.0], [-16.2, -50.8, -24.1]];
        let c = closest_euler_xyz_deg(a, b);
        assert!(off(turn(b), turn(c)) < 1e-3);
        let gap = far(a, c);
        assert!(gap[0] < 30.0 && gap[1] < 153.0 && gap[2] < 16.0, "{c:?}");
        let back = closest_euler_xyz_deg(b, a);
        assert!(off(turn(a), turn(back)) < 1e-3 && far(b, back).iter().all(|&g| g < 153.0), "{back:?}");

        // Y runs through +90 and -90, right on them included: X and Z stay where they are.
        for (x, side, z) in [(10.0, 1.0, 20.0), (100.0, 1.0, -80.0), (-140.0, -1.0, 65.0)] {
            let keys: Vec<_> = (0..=40).map(|i| (i as f64 / 60.0, turn([x, side * (85.0 + i as f32 * 0.25), z]))).collect();
            let curves = extract_euler_curves(&track(keys.clone()));
            let sampled = sample_euler_curves_deg(&keys, &keys.iter().map(|k| k.0).collect::<Vec<_>>(), Interpolation::Linear, None);
            for (i, (_, q)) in keys.iter().enumerate() {
                let deg = [0, 1, 2].map(|a| curves[a][i].value);
                assert!(off(*q, turn(deg)) < 1e-3, "key {i}: {} degrees off", off(*q, turn(deg)));
                assert!(far(deg, [x, side * (85.0 + i as f32 * 0.25), z]).iter().all(|&g| g < 1.0), "key {i}: {deg:?}");
                assert!(far(sampled[i], deg).iter().all(|&g| g < 1e-3));
            }
        }
        // Any rotation after any other: the same turn, and never further than the plain angles.
        for i in 0..2000 {
            let r = |k: i32| ((i * 7919 + k * 104729) % 3600) as f32 / 10.0 - 180.0;
            let (prev, q) = ([r(1), r(2), r(3)], turn([r(4), r(5) / 2.0, r(6)]));
            let deg = euler_xyz_deg(q, Some(prev));
            assert!(off(q, turn(deg)) < 1e-3, "{prev:?} {deg:?}: {}", off(q, turn(deg)));
            let plain = euler_xyz_deg(q, None);
            let gap = |d: [f32; 3]| (0..3).map(|a| (unwrap_angle_deg(prev[a], d[a]) - prev[a]).powi(2)).sum::<f32>();
            assert!(gap(deg) <= gap(plain) + 1.0);
        }
    }

    #[test]
    fn overshoot_preset_exceeds_one_and_lands_at_one() {
        let mid = EasePreset::Overshoot.eval_progress(0.65);
        assert!(mid > 1.02, "expected overshoot > 1.02, got {mid}");
        assert!((EasePreset::Overshoot.eval_progress(0.0)).abs() < 1e-5);
        assert!((EasePreset::Overshoot.eval_progress(1.0) - 1.0).abs() < 1e-5);
    }

    #[test]
    fn anticipate_preset_dips_below_zero_before_rising() {
        let early = EasePreset::Anticipate.eval_progress(0.45);
        assert!(early < 0.0, "expected anticipation dip < 0, got {early}");
        assert!((EasePreset::Anticipate.eval_progress(1.0) - 1.0).abs() < 1e-5);
    }

    #[test]
    fn weighted_free_tangent_allows_intentional_overshoot() {
        let mut k0 = CurveKey::new(0.0, 0.0, TangentMode::Free);
        k0.out_tangent = 30.0;
        k0.out_weight = 0.6;
        let mut k1 = CurveKey::new(1.0, 10.0, TangentMode::Free);
        k1.in_tangent = -15.0;
        k1.in_weight = 0.5;
        let v = eval_curve(&[k0, k1], 0.5, true).unwrap();
        assert!(v > 10.5, "weighted free handle should allow intentional overshoot, got {v}");
    }
}
