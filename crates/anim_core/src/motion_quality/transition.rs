//! W01: Inertialization and Velocity Matching (T015~T022, T024~T025).
//!
//! Smoothly decays pose and angular-velocity discontinuities across explicit transition
//! boundaries using a Bollo-style zero-overshoot quintic inertializer, writing results into a
//! dedicated Override layer without altering original keys or protected hit/contact ranges.

use std::collections::BTreeSet;

use glam::{Quat, Vec3};
use serde::{Deserialize, Serialize};

use crate::anatomy::Limiter;
use crate::layer::{LayerMode, LayerStack};
use crate::limbs::read_body;
use crate::motion_ops::{detect_foot_plants, AutoFootLockConfig};
use crate::pose_tools::find_pelvis_or_root_bone;
use crate::skeleton::{Skeleton, Transform};

use super::metrics::{measure_transition_angular_velocity, quat_angle_deg, quat_shortest_rotvec, MetricRecord};
use super::{frame_times, is_root_or_pelvis, stack_for_op_input, write_quality_layer, QualityOp};

pub const TRANSITION_LAYER: &str = "Quality: Inertialization";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TransitionConfig {
    /// Boundary timestamp in seconds. Used when `boundaries_s` is empty.
    pub boundary_s: f64,
    /// Optional multiple boundaries in seconds.
    pub boundaries_s: Vec<f64>,
    /// Decay duration in seconds (default 0.15s; 0.0 = exact no-op).
    pub decay_s: f64,
    /// Target bone indices; empty means all non-root bones (or including root if `include_root`).
    pub bones: Vec<usize>,
    /// Locked bones that must never be modified.
    pub locked_bones: Vec<usize>,
    /// Protected time ranges (e.g. hit windows, intentional sudden stops) skipped cleanly.
    pub protected_ranges_s: Vec<(f64, f64)>,
    /// Whether to include root/pelvis translation & rotation. Default false to preserve root motion.
    pub include_root: bool,
    /// Match 1-frame velocity discontinuity in addition to pose jumps.
    pub velocity_match: bool,
    /// Enforce monotonic zero-overshoot decay.
    pub no_overshoot: bool,
    /// Preserve planted feet detected on the floor during decay.
    pub preserve_contacts: bool,
    /// Floor height used when `preserve_contacts` is enabled.
    pub floor_y: f32,
    /// Enforce anatomical joint limits.
    pub apply_limits: bool,
}

impl Default for TransitionConfig {
    fn default() -> Self {
        Self {
            boundary_s: 0.5,
            boundaries_s: Vec::new(),
            decay_s: 0.15,
            bones: Vec::new(),
            locked_bones: Vec::new(),
            protected_ranges_s: Vec::new(),
            include_root: false,
            velocity_match: true,
            no_overshoot: true,
            preserve_contacts: true,
            floor_y: 0.0,
            apply_limits: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TransitionOutcome {
    pub layer_name: String,
    pub applied_boundaries_s: Vec<f64>,
    pub skipped_boundaries: Vec<String>,
    pub changed_bones: Vec<String>,
    pub before: Vec<MetricRecord>,
    pub after: Vec<MetricRecord>,
    pub end_residual_max_deg: f64,
    pub protected_max_diff_deg: f64,
    pub noop: bool,
    pub passed: bool,
    pub failure_reasons: Vec<String>,
    pub warnings: Vec<String>,
}

/// Evaluates Bollo (GDC 2018) quintic inertialization decay for scalar offset `x0 >= 0` with
/// initial velocity `v0` over duration `duration`. Guarantees `x(0) = x0`, `x'(0) = v0`,
/// `x(T) = 0`, `x'(T) = 0`, `x''(T) = 0` with zero overshoot when `no_overshoot` is true.
fn bollo_quintic(x0: f32, mut v0: f32, duration: f32, t: f32, no_overshoot: bool) -> f32 {
    if t <= 0.0 {
        return x0;
    }
    if x0.abs() < 1e-7 || duration <= 1e-6 || t >= duration {
        return 0.0;
    }
    let sign = x0.signum();
    let d0 = x0.abs();
    v0 *= sign;
    let mut t1 = duration;
    if no_overshoot {
        if v0 > 0.0 {
            v0 = 0.0;
        }
        if v0 < -1e-6 {
            t1 = t1.min((-5.0 * d0 / v0).max(1e-4));
        }
    }
    if t >= t1 {
        return 0.0;
    }
    let mut a0 = (-8.0 * v0 * t1 - 20.0 * d0) / (t1 * t1);
    if no_overshoot && a0 < 0.0 {
        a0 = 0.0;
    }
    let t2 = t1 * t1;
    let t3 = t2 * t1;
    let t4 = t3 * t1;
    let t5 = t4 * t1;
    let a = -(a0 * t2 + 6.0 * v0 * t1 + 12.0 * d0) / (2.0 * t5);
    let b = (3.0 * a0 * t2 + 16.0 * v0 * t1 + 30.0 * d0) / (2.0 * t4);
    let c = -(3.0 * a0 * t2 + 12.0 * v0 * t1 + 20.0 * d0) / (2.0 * t3);
    let d = 0.5 * a0;
    let val = ((((a * t + b) * t + c) * t + d) * t + v0) * t + d0;
    let clamped = if no_overshoot { val.clamp(0.0, d0) } else { val };
    clamped * sign
}

/// Evaluates pure velocity-matching offset `x(t)` with `x(0) = 0`, `x'(0) = v0`,
/// `x(T) = 0`, `x'(T) = 0`, monotonically rising to `T/4` and returning cleanly to `0` at `T`.
/// When `max_mag` is positive, shortens effective duration so excursion never exceeds `max_mag`.
fn velocity_decay_vec(v0: Vec3, duration: f32, t: f32, max_mag: f32) -> Vec3 {
    let speed = v0.length();
    if speed < 1e-6 || duration <= 1e-6 || t <= 0.0 {
        return Vec3::ZERO;
    }
    // Peak of t * (1 - t/T)^3 occurs at t = T/4 with value (27/256) * T.
    let mut t_eff = duration;
    if max_mag > 0.0 {
        let peak = speed * duration * (27.0 / 256.0);
        if peak > max_mag {
            t_eff = (max_mag / (speed * (27.0 / 256.0))).max(1e-4);
        }
    }
    if t >= t_eff {
        return Vec3::ZERO;
    }
    let u = (t / t_eff).clamp(0.0, 1.0);
    let one_m = 1.0 - u;
    v0 * (t * one_m * one_m * one_m)
}

fn rotvec_to_quat(v: Vec3) -> Quat {
    let angle = v.length();
    if angle < 1e-7 {
        Quat::IDENTITY
    } else {
        Quat::from_axis_angle(v / angle, angle).normalize()
    }
}

fn validate_config(cfg: &TransitionConfig, skeleton: &Skeleton, dur: f64) -> Result<Vec<f64>, String> {
    if !cfg.decay_s.is_finite() || cfg.decay_s < 0.0 || cfg.decay_s > 5.0 {
        return Err("decay_s는 0~5초 사이의 유한한 값이어야 합니다.".to_string());
    }
    if !cfg.floor_y.is_finite() {
        return Err("floor_y는 유한한 값이어야 합니다.".to_string());
    }
    for &(s, e) in &cfg.protected_ranges_s {
        if !s.is_finite() || !e.is_finite() || s < 0.0 || e <= s || e > dur + 1e-5 {
            return Err(format!(
                "보호 구간 [{s}, {e}]가 클립 길이(0~{dur:.3}s)를 벗어나거나 올바르지 않습니다."
            ));
        }
    }
    for &b in cfg.bones.iter().chain(&cfg.locked_bones) {
        if b >= skeleton.bones.len() {
            return Err(format!("존재하지 않는 본 인덱스입니다: {b}"));
        }
    }
    let mut bounds: Vec<f64> = if cfg.boundaries_s.is_empty() {
        vec![cfg.boundary_s]
    } else {
        cfg.boundaries_s.clone()
    };
    for &b in &bounds {
        if !b.is_finite() || b < 0.0 {
            return Err(format!("경계 시각이 올바르지 않습니다: {b}"));
        }
    }
    bounds.sort_by(f64::total_cmp);
    bounds.dedup_by(|a, b| (*a - *b).abs() < 1e-5);
    Ok(bounds)
}

/// Fritsch-Carlson monotone cubic Hermite clamp so `y(u)` smoothly joins `(0, m0)` to `(delta, m1)`
/// without overshooting past `[0, |delta|]` along the chord direction.
fn clamp_hermite_tangents(delta: Vec3, m0: Vec3, m1: Vec3) -> (Vec3, Vec3) {
    let dlen = delta.length();
    if dlen > 1e-6 {
        let dir = delta / dlen;
        let mut a = m0.dot(dir).clamp(0.0, 3.0 * dlen);
        let mut b = m1.dot(dir).clamp(0.0, 3.0 * dlen);
        let r2 = a * a + b * b;
        let max_r = 3.0 * dlen;
        if r2 > max_r * max_r {
            let s = max_r / r2.sqrt();
            a *= s;
            b *= s;
        }
        let m0_perp = (m0 - dir * m0.dot(dir)).clamp_length_max(0.5 * dlen);
        let m1_perp = (m1 - dir * m1.dot(dir)).clamp_length_max(0.5 * dlen);
        (dir * a + m0_perp, dir * b + m1_perp)
    } else {
        // Pure direction reversal (V-apex): round inside the peak without overshooting.
        (m0 * 0.5, m1 * 0.5)
    }
}

fn eval_hermite(delta: Vec3, m0: Vec3, m1: Vec3, u: f32) -> Vec3 {
    let u2 = u * u;
    let u3 = u2 * u;
    let h10 = u3 - 2.0 * u2 + u;
    let h01 = -2.0 * u3 + 3.0 * u2;
    let h11 = u3 - u2;
    delta * h01 + m0 * h10 + m1 * h11
}

/// Computes inertialization preview on a copy of `stack`, returning `(new_stack, outcome)`.
/// Re-running replaces only the managed `"Quality: Inertialization"` layer (idempotent, never touches user layers).
pub fn run_transition(
    skeleton: &Skeleton,
    stack: &LayerStack,
    cfg: &TransitionConfig,
) -> Result<(LayerStack, TransitionOutcome), String> {
    if skeleton.bones.is_empty() {
        return Err("스켈레톤이 비어 있습니다.".to_string());
    }
    let boundaries = validate_config(cfg, skeleton, stack.duration())?;

    // Evaluate only user layers + auto_fix + upstream managed quality layers (canonical order, pre-constraint).
    let eval_clean = stack_for_op_input(stack, QualityOp::Transition);

    let dur = eval_clean.duration();
    let fps = eval_clean.fps().max(1.0) as f64;
    let dt = 1.0 / fps;
    let times = frame_times(&eval_clean);

    let locked: BTreeSet<usize> = cfg.locked_bones.iter().copied().collect();
    let root_or_pelvis = find_pelvis_or_root_bone(skeleton);
    let mut warnings = Vec::new();

    let target_bones: Vec<usize> = if !cfg.bones.is_empty() {
        let mut out = BTreeSet::new();
        let mut excluded_root = false;
        for &b in &cfg.bones {
            if locked.contains(&b) {
                continue;
            }
            if !cfg.include_root && is_root_or_pelvis(skeleton, b, root_or_pelvis) {
                excluded_root = true;
                continue;
            }
            out.insert(b);
        }
        if excluded_root {
            warnings.push("include_root=false 설정에 따라 명시 목록의 루트/골반 본을 제외했습니다.".to_string());
        }
        out.into_iter().collect()
    } else {
        (0..skeleton.bones.len())
            .filter(|&b| {
                if locked.contains(&b) {
                    return false;
                }
                if !cfg.include_root && is_root_or_pelvis(skeleton, b, root_or_pelvis) {
                    return false;
                }
                true
            })
            .collect()
    };

    if target_bones.is_empty() {
        return Err("전환 관성을 적용할 대상 본이 없습니다.".to_string());
    }

    // Auto-collect hit/impact/strike/hitstop/grip range markers into protected ranges so hit windows shift 0 frames.
    let mut protected_raw = cfg.protected_ranges_s.clone();
    for m in &eval_clean.markers {
        let lower = m.name.to_ascii_lowercase();
        if lower.contains("hit")
            || lower.contains("impact")
            || lower.contains("strike")
            || lower.contains("grip")
            || lower.contains("타격")
            || lower.contains("파지")
        {
            if let Some(end_t) = m.end_time.filter(|&e| e > m.time + 1e-6) {
                protected_raw.push((m.time, end_t));
            } else {
                protected_raw.push(((m.time - 0.5 * dt).max(0.0), (m.time + 0.5 * dt).min(dur)));
            }
        }
    }
    // Expand every protected range outward to enclosing grid frame timestamps so interpolation never bleeds across boundaries.
    let protected_grid: Vec<(f64, f64)> = protected_raw
        .iter()
        .map(|&(s, e)| {
            let s_idx = (s / dt).floor().max(0.0) as usize;
            let e_idx = ((e / dt).ceil().max(0.0) as usize).min(times.len().saturating_sub(1));
            let sg = times.get(s_idx).copied().unwrap_or(0.0);
            let eg = times.get(e_idx).copied().unwrap_or(dur);
            (sg, eg)
        })
        .collect();

    let mut skipped_boundaries = Vec::new();
    let mut valid_boundaries: Vec<(f64, f64, f64)> = Vec::new(); // (tb, eff_decay, prev_barrier)

    if dur <= dt * 1.01 {
        warnings.push("클립 길이가 1프레임 이하라 전환 속도를 계산할 수 없습니다.".to_string());
    }

    for (idx, &tb) in boundaries.iter().enumerate() {
        if tb < dt * 0.5 || tb > dur - dt * 0.5 {
            skipped_boundaries.push(format!(
                "{tb:.3}s: 클립 양끝에서 한 프레임 이내여서 건너뛰었습니다."
            ));
            continue;
        }
        // Skip boundary inside or on the edge of a protected range (e.g. hit window / intentional sudden stop).
        if protected_raw
            .iter()
            .any(|&(s, e)| tb >= s - 1e-5 && tb <= e + 1e-5)
        {
            skipped_boundaries.push(format!(
                "{tb:.3}s: 보호 구간(급정지/타격/파지 창) 안이어서 감쇠를 건너뛰었습니다."
            ));
            continue;
        }
        let mut eff_decay = cfg.decay_s;
        if eff_decay > 0.0 && eff_decay < dt {
            warnings.push(format!(
                "{tb:.3}s: 감쇠 시간({eff_decay:.3}s)이 1프레임({dt:.3}s)보다 짧습니다."
            ));
        }
        // Clip decay before next boundary to diagnose and prevent overlapping decay windows.
        if let Some(&next_tb) = boundaries.get(idx + 1) {
            if next_tb - tb < eff_decay {
                warnings.push(format!(
                    "{tb:.3}s와 {next_tb:.3}s 경계가 감쇠 시간({eff_decay:.3}s) 안에 겹쳐 감쇠를 {:.3}s로 줄였습니다.",
                    (next_tb - tb).max(0.0)
                ));
                eff_decay = (next_tb - tb).max(0.0);
            }
        }
        // Clip decay strictly to the grid frame at/before any upcoming protected range so inter-frame protected starts shift 0.000°.
        for &(ps_g, _pe_g) in &protected_grid {
            if ps_g >= tb - 1e-5 && ps_g - tb < eff_decay {
                let clipped = (ps_g - tb).max(0.0);
                warnings.push(format!(
                    "{tb:.3}s: 보호 구간 시작({ps_g:.3}s)을 보존하기 위해 감쇠를 {clipped:.3}s로 줄였습니다."
                ));
                eff_decay = clipped;
            }
        }
        if tb + eff_decay > dur {
            eff_decay = (dur - tb).max(0.0);
        }
        if cfg.decay_s > 1e-6 && eff_decay < dt * 0.5 {
            skipped_boundaries.push(format!(
                "{tb:.3}s: 보호 구간 또는 다음 경계와 너무 가까워 감쇠 여유가 없으므로 건너뛰었습니다."
            ));
            continue;
        }
        let mut prev_barrier = 0.0_f64;
        for &(_ps_g, pe_g) in &protected_grid {
            if pe_g <= tb + 1e-5 {
                prev_barrier = prev_barrier.max(pe_g);
            }
        }
        if idx > 0 {
            prev_barrier = prev_barrier.max(boundaries[idx - 1]);
        }
        valid_boundaries.push((tb, eff_decay, prev_barrier));
    }

    // Measure BEFORE metrics across valid boundaries (evaluated with constraints once).
    let before: Vec<MetricRecord> = valid_boundaries
        .iter()
        .map(|&(tb, _, _)| {
            measure_transition_angular_velocity(
                skeleton,
                &eval_clean,
                tb,
                &target_bones,
                &format!("boundary_{tb:.3}s"),
                "before",
            )
        })
        .collect();

    // Zero decay or all boundaries skipped: return exact unmodified input stack (do not delete existing layers).
    if cfg.decay_s <= 1e-6 || valid_boundaries.is_empty() {
        let after = before
            .iter()
            .cloned()
            .map(|mut m| {
                m.stage = "after".to_string();
                m
            })
            .collect();
        return Ok((
            stack.clone(),
            TransitionOutcome {
                layer_name: TRANSITION_LAYER.to_string(),
                applied_boundaries_s: Vec::new(),
                skipped_boundaries,
                changed_bones: Vec::new(),
                before,
                after,
                end_residual_max_deg: 0.0,
                protected_max_diff_deg: 0.0,
                noop: true,
                passed: true,
                failure_reasons: Vec::new(),
                warnings,
            },
        ));
    }

    // Detect planted feet so leg bones belonging to a planted foot are protected if requested.
    let planted_leg_bones: Vec<(usize, f64, f64)> = if cfg.preserve_contacts {
        let body = read_body(skeleton);
        let fcfg = AutoFootLockConfig {
            floor_y: cfg.floor_y,
            ..Default::default()
        };
        let plants = detect_foot_plants(skeleton, &eval_clean, None, &fcfg);
        let mut out = Vec::new();
        for p in plants {
            out.push((p.bone_index, p.start_time, p.end_time));
            if let Some(leg) = body.feet().find(|l| l.end() == p.bone_index) {
                for &jb in &leg.joints {
                    out.push((jb, p.start_time, p.end_time));
                }
            }
        }
        out
    } else {
        Vec::new()
    };

    let is_contact_protected = |b: usize, t: f64| -> bool {
        planted_leg_bones
            .iter()
            .any(|&(pb, s, e)| pb == b && t >= s - 1e-5 && t <= e + 1e-5)
    };
    let is_time_protected = |t: f64| -> bool {
        protected_grid
            .iter()
            .any(|&(s, e)| t >= s - 1e-5 && t <= e + 1e-5)
    };

    // Sample pre-constraint local poses so writing into an Override layer never double-applies constraints.
    let base_poses: Vec<Vec<Transform>> = times
        .iter()
        .map(|&t| eval_clean.evaluate_layers_only(skeleton, t))
        .collect();
    let mut out_poses = base_poses.clone();

    struct BoneJump {
        bone: usize,
        is_hard_cut: bool,
        x0_rot: Vec3,
        v0_rot: Vec3,
        x0_pos: Vec3,
        v0_pos: Vec3,
        allow_pos: bool,
    }

    let mut applied_boundaries_s = Vec::new();
    let limiter = cfg.apply_limits.then(|| Limiter::new(skeleton));
    let mut last_fillet_end = 0.0_f64;

    for &(tb, eff_decay, prev_barrier_raw) in &valid_boundaries {
        if eff_decay <= 1e-6 {
            continue;
        }
        let prev_barrier = prev_barrier_raw.max(last_fillet_end);
        let t_m2 = (tb - 2.0 * dt).max(0.0);
        let t_m1 = (tb - dt).max(0.0);
        let t_p1 = (tb + dt).min(dur);
        let dt_a = (t_m1 - t_m2).max(1e-6) as f32;
        let dt_b = (tb - t_m1).max(1e-6) as f32;
        let dt_c = (t_p1 - tb).max(1e-6) as f32;

        let p_m2 = eval_clean.evaluate_layers_only(skeleton, t_m2);
        let p_m1 = eval_clean.evaluate_layers_only(skeleton, t_m1);
        let p_0 = eval_clean.evaluate_layers_only(skeleton, tb);
        let p_p1 = eval_clean.evaluate_layers_only(skeleton, t_p1);

        let mut jumps = Vec::new();
        for &b in &target_bones {
            let w_a = if t_m1 - t_m2 > 1e-5 {
                quat_shortest_rotvec(p_m2[b].rotation, p_m1[b].rotation) / dt_a
            } else {
                Vec3::ZERO
            };
            let w_b = quat_shortest_rotvec(p_m1[b].rotation, p_0[b].rotation) / dt_b;
            let w_c = quat_shortest_rotvec(p_0[b].rotation, p_p1[b].rotation) / dt_c;

            let is_hard_cut = (w_b - w_a).length() > 2.0 * (w_a.length() + 0.5)
                && w_b.length() > 2.0 * (w_c.length() + 0.5)
                && (w_b.length() * dt_b).to_degrees() > 2.0;

            let (x0_rot, v0_rot) = if is_hard_cut {
                let q_in = (p_m1[b].rotation * rotvec_to_quat(w_a * dt_b)).normalize();
                let x0 = quat_shortest_rotvec(p_0[b].rotation, q_in);
                let v0 = if cfg.velocity_match { w_a - w_c } else { Vec3::ZERO };
                (x0, v0)
            } else {
                let v0 = if cfg.velocity_match { w_b - w_c } else { Vec3::ZERO };
                (Vec3::ZERO, v0)
            };

            let allow_pos = cfg.include_root && is_root_or_pelvis(skeleton, b, root_or_pelvis);
            let (x0_pos, v0_pos) = if allow_pos {
                let vp_a = if t_m1 - t_m2 > 1e-5 {
                    (p_m1[b].translation - p_m2[b].translation) / dt_a
                } else {
                    Vec3::ZERO
                };
                let vp_b = (p_0[b].translation - p_m1[b].translation) / dt_b;
                let vp_c = (p_p1[b].translation - p_0[b].translation) / dt_c;
                if is_hard_cut {
                    let pos_in = p_m1[b].translation + vp_a * dt_b;
                    (pos_in - p_0[b].translation, if cfg.velocity_match { vp_a - vp_c } else { Vec3::ZERO })
                } else {
                    (Vec3::ZERO, if cfg.velocity_match { vp_b - vp_c } else { Vec3::ZERO })
                }
            } else {
                (Vec3::ZERO, Vec3::ZERO)
            };

            if x0_rot.length() > 1e-5
                || v0_rot.length() > 1e-4
                || x0_pos.length() > 1e-5
                || v0_pos.length() > 1e-4
            {
                jumps.push(BoneJump {
                    bone: b,
                    is_hard_cut,
                    x0_rot,
                    v0_rot,
                    x0_pos,
                    v0_pos,
                    allow_pos,
                });
            }
        }

        if jumps.is_empty() {
            continue;
        }

        let fi_b = times
            .iter()
            .enumerate()
            .min_by(|(_, a), (_, b)| (*a - tb).abs().total_cmp(&(*b - tb).abs()))
            .map(|(i, _)| i)
            .unwrap_or(0);
        let max_post_f = ((eff_decay / dt).floor().max(0.0) as usize)
            .min(times.len().saturating_sub(1).saturating_sub(fi_b));
        let max_pre_f = (((times[fi_b] - prev_barrier) / dt).floor().max(0.0) as usize).min(fi_b);
        let target_half_f = ((eff_decay * 0.5) / dt).ceil().max(1.0) as usize;
        let fillet_pre = target_half_f.min(max_pre_f);
        let fillet_post = target_half_f.min(max_post_f);
        let can_fillet = fillet_pre >= 1 && fillet_post >= 1;
        let fi_l = fi_b.saturating_sub(fillet_pre);
        let fi_r = (fi_b + fillet_post).min(times.len().saturating_sub(1));

        let mut any_applied = false;
        let decay_f32 = eff_decay as f32;

        // 1) Continuous velocity kinks with `no_overshoot`: monotone Fritsch-Carlson cubic Hermite fillet
        //    across [t_L, t_R], guaranteeing 0.000° overshoot and 0.000° end residual.
        if cfg.no_overshoot {
            let kinks: Vec<&BoneJump> = jumps.iter().filter(|j| !j.is_hard_cut).collect();
            if !kinks.is_empty() {
                if can_fillet && fi_r > fi_l + 1 {
                    let t_l = times[fi_l];
                    let t_r = times[fi_r];
                    let span = (t_r - t_l).max(1e-6) as f32;
                    for j in &kinks {
                        let b = j.bone;
                        let q_l = base_poses[fi_l][b].rotation.normalize();
                        let q_r = base_poses[fi_r][b].rotation.normalize();
                        let v_l = if fi_l > 0 {
                            quat_shortest_rotvec(base_poses[fi_l - 1][b].rotation, q_l)
                                / (times[fi_l] - times[fi_l - 1]).max(1e-6) as f32
                        } else {
                            quat_shortest_rotvec(q_l, base_poses[fi_l + 1][b].rotation)
                                / (times[fi_l + 1] - times[fi_l]).max(1e-6) as f32
                        };
                        let v_r = if fi_r + 1 < times.len() {
                            quat_shortest_rotvec(q_r, base_poses[fi_r + 1][b].rotation)
                                / (times[fi_r + 1] - times[fi_r]).max(1e-6) as f32
                        } else {
                            quat_shortest_rotvec(base_poses[fi_r - 1][b].rotation, q_r)
                                / (times[fi_r] - times[fi_r - 1]).max(1e-6) as f32
                        };
                        let delta_r = quat_shortest_rotvec(q_l, q_r);
                        let (m0_r, m1_r) = clamp_hermite_tangents(delta_r, v_l * span, v_r * span);

                        let pos_params = if j.allow_pos {
                            let p_l = base_poses[fi_l][b].translation;
                            let p_r = base_poses[fi_r][b].translation;
                            let vp_l = if fi_l > 0 {
                                (p_l - base_poses[fi_l - 1][b].translation)
                                    / (times[fi_l] - times[fi_l - 1]).max(1e-6) as f32
                            } else {
                                Vec3::ZERO
                            };
                            let vp_r = if fi_r + 1 < times.len() {
                                (base_poses[fi_r + 1][b].translation - p_r)
                                    / (times[fi_r + 1] - times[fi_r]).max(1e-6) as f32
                            } else {
                                Vec3::ZERO
                            };
                            let dp = p_r - p_l;
                            let (m0_p, m1_p) = clamp_hermite_tangents(dp, vp_l * span, vp_r * span);
                            Some((p_l, dp, m0_p, m1_p))
                        } else {
                            None
                        };

                        for fi in (fi_l + 1)..fi_r {
                            let t = times[fi];
                            if is_time_protected(t) || is_contact_protected(b, t) {
                                continue;
                            }
                            let u = ((t - t_l) / (t_r - t_l)).clamp(0.0, 1.0) as f32;
                            let y = eval_hermite(delta_r, m0_r, m1_r, u);
                            out_poses[fi][b].rotation = (q_l * rotvec_to_quat(y)).normalize();
                            if let Some((p_l, dp, m0_p, m1_p)) = pos_params {
                                out_poses[fi][b].translation = p_l + eval_hermite(dp, m0_p, m1_p, u);
                            }
                            if let Some(lim) = &limiter {
                                lim.clamp(skeleton, &base_poses[fi], &mut out_poses[fi], &[b]);
                            }
                            any_applied = true;
                        }
                    }
                    last_fillet_end = last_fillet_end.max(t_r);
                } else {
                    skipped_boundaries.push(format!(
                        "{tb:.3}s: 반동 없이 부드럽게 꺾을 앞뒤 프레임 여유가 부족해 건너뛰었습니다."
                    ));
                }
            }
        }

        // 2) Hard pose jumps (Bollo quintic zero-overshoot decay) or non-monotone velocity matching.
        let causal_jumps: Vec<&BoneJump> = jumps
            .iter()
            .filter(|j| j.is_hard_cut || !cfg.no_overshoot)
            .collect();
        if !causal_jumps.is_empty() {
            let max_vel_excursion_rad = if cfg.no_overshoot {
                15.0_f32.to_radians()
            } else {
                45.0_f32.to_radians()
            };
            for (fi, &t) in times.iter().enumerate() {
                let u = t - tb;
                if u < -1e-6 || u >= eff_decay - 1e-6 {
                    continue;
                }
                if is_time_protected(t) {
                    continue;
                }
                let uf = u.max(0.0) as f32;
                let mut changed_here = Vec::new();
                for j in &causal_jumps {
                    if is_contact_protected(j.bone, t) {
                        continue;
                    }
                    let rot_delta = if j.x0_rot.length() > 1e-5 {
                        let d0 = j.x0_rot.length();
                        let dir = j.x0_rot / d0;
                        let v_par = j.v0_rot.dot(dir);
                        let v_perp = j.v0_rot - dir * v_par;
                        let par = bollo_quintic(d0, v_par, decay_f32, uf, cfg.no_overshoot);
                        let perp = if cfg.velocity_match && !cfg.no_overshoot {
                            velocity_decay_vec(v_perp, decay_f32, uf, max_vel_excursion_rad)
                        } else {
                            Vec3::ZERO
                        };
                        dir * par + perp
                    } else {
                        velocity_decay_vec(j.v0_rot, decay_f32, uf, max_vel_excursion_rad)
                    };

                    if rot_delta.length() > 1e-6 {
                        out_poses[fi][j.bone].rotation =
                            (out_poses[fi][j.bone].rotation * rotvec_to_quat(rot_delta)).normalize();
                        changed_here.push(j.bone);
                        any_applied = true;
                    }

                    if j.allow_pos {
                        let pos_delta = if j.x0_pos.length() > 1e-5 {
                            let d0 = j.x0_pos.length();
                            let dir = j.x0_pos / d0;
                            let v_par = j.v0_pos.dot(dir);
                            let v_perp = j.v0_pos - dir * v_par;
                            let par = bollo_quintic(d0, v_par, decay_f32, uf, cfg.no_overshoot);
                            let perp = if !cfg.no_overshoot {
                                velocity_decay_vec(v_perp, decay_f32, uf, 0.15)
                            } else {
                                Vec3::ZERO
                            };
                            dir * par + perp
                        } else {
                            velocity_decay_vec(j.v0_pos, decay_f32, uf, 0.15)
                        };
                        if pos_delta.length() > 1e-6 {
                            out_poses[fi][j.bone].translation += pos_delta;
                            changed_here.push(j.bone);
                            any_applied = true;
                        }
                    }
                }
                if let Some(lim) = &limiter {
                    if !changed_here.is_empty() {
                        lim.clamp(skeleton, &base_poses[fi], &mut out_poses[fi], &changed_here);
                    }
                }
            }
            last_fillet_end = last_fillet_end.max(tb + eff_decay);
        }

        if any_applied {
            applied_boundaries_s.push(tb);
        }
    }

    // Belt-and-suspenders: guarantee protected grid frames remain bit-exact identity delta.
    for (fi, &t) in times.iter().enumerate() {
        if is_time_protected(t) {
            out_poses[fi] = base_poses[fi].clone();
        }
    }

    if applied_boundaries_s.is_empty() {
        let after = before
            .iter()
            .cloned()
            .map(|mut m| {
                m.stage = "after".to_string();
                m
            })
            .collect();
        return Ok((
            stack.clone(),
            TransitionOutcome {
                layer_name: TRANSITION_LAYER.to_string(),
                applied_boundaries_s,
                skipped_boundaries,
                changed_bones: Vec::new(),
                before,
                after,
                end_residual_max_deg: 0.0,
                protected_max_diff_deg: 0.0,
                noop: true,
                passed: true,
                failure_reasons: Vec::new(),
                warnings,
            },
        ));
    }

    // Use Additive delta mode so sub-frame keys inside protected ranges or outside decay windows
    // evaluate directly from the original clip with exact 0.0000° error.
    let mut result_stack = stack.clone();
    let changed_indices = write_quality_layer(
        skeleton,
        &mut result_stack,
        QualityOp::Transition,
        LayerMode::Additive,
        &times,
        &base_poses,
        &out_poses,
        cfg.include_root,
        &cfg.locked_bones,
        serde_json::to_value(cfg).ok(),
    );

    // Measure AFTER metrics, end-of-decay residual, and protected sub-frame fidelity on final stack.
    let mut after_eval = eval_clean.clone();
    write_quality_layer(
        skeleton,
        &mut after_eval,
        QualityOp::Transition,
        LayerMode::Additive,
        &times,
        &base_poses,
        &out_poses,
        cfg.include_root,
        &cfg.locked_bones,
        None,
    );
    let after: Vec<MetricRecord> = valid_boundaries
        .iter()
        .map(|&(tb, _, _)| {
            measure_transition_angular_velocity(
                skeleton,
                &after_eval,
                tb,
                &target_bones,
                &format!("boundary_{tb:.3}s"),
                "after",
            )
        })
        .collect();

    let mut end_residual_max_deg = 0.0_f64;
    for &(tb, eff_decay, _) in &valid_boundaries {
        let t_end = (tb + eff_decay).min(dur);
        let orig = eval_clean.evaluate(skeleton, t_end);
        let edited = after_eval.evaluate(skeleton, t_end);
        for &b in &target_bones {
            end_residual_max_deg =
                end_residual_max_deg.max(quat_angle_deg(orig[b].rotation, edited[b].rotation));
        }
    }

    // Verify protected ranges at both 1/4-frame samples and every base key timestamp inside them.
    let mut protected_max_diff_deg = 0.0_f64;
    if !protected_raw.is_empty() {
        let mut probe_ts: Vec<f64> = Vec::new();
        for &(ps, pe) in &protected_raw {
            let steps = (((pe - ps) / (0.25 * dt)).ceil() as usize).max(1);
            for i in 0..=steps {
                probe_ts.push((ps + i as f64 * 0.25 * dt).min(pe));
            }
            for tr in &eval_clean.base.tracks {
                for &(kt, _) in &tr.rotations {
                    if kt >= ps - 1e-6 && kt <= pe + 1e-6 {
                        probe_ts.push(kt);
                    }
                }
                for &(kt, _) in &tr.translations {
                    if kt >= ps - 1e-6 && kt <= pe + 1e-6 {
                        probe_ts.push(kt);
                    }
                }
            }
        }
        probe_ts.sort_by(f64::total_cmp);
        probe_ts.dedup_by(|a, b| (*a - *b).abs() < 1e-6);
        for t in probe_ts {
            let orig = eval_clean.evaluate(skeleton, t);
            let edited = after_eval.evaluate(skeleton, t);
            for (a, b) in orig.iter().zip(&edited) {
                protected_max_diff_deg =
                    protected_max_diff_deg.max(quat_angle_deg(a.rotation, b.rotation));
            }
        }
    }

    let mut failure_reasons = Vec::new();
    if end_residual_max_deg > 0.1 + 1e-4 {
        failure_reasons.push(format!(
            "감쇠 종료 잔차가 기준(0.1°)을 초과했습니다({end_residual_max_deg:.4}°)."
        ));
    }
    if protected_max_diff_deg > 1e-3 {
        failure_reasons.push(format!(
            "보호 구간 자세가 변경되었습니다(최대 {protected_max_diff_deg:.4}°)."
        ));
    }
    for r in &failure_reasons {
        warnings.push(r.clone());
    }
    let passed = failure_reasons.is_empty();

    if passed {
        super::replay_downstream_after_direct(
            skeleton,
            &mut result_stack,
            QualityOp::Transition,
            &cfg.locked_bones,
        )?;
    }

    let changed_bones: Vec<String> = changed_indices
        .into_iter()
        .filter_map(|b| skeleton.bones.get(b).map(|bone| bone.name.clone()))
        .collect();

    Ok((
        result_stack,
        TransitionOutcome {
            layer_name: TRANSITION_LAYER.to_string(),
            applied_boundaries_s,
            skipped_boundaries,
            changed_bones,
            before,
            after,
            end_residual_max_deg: (end_residual_max_deg * 10000.0).round() / 10000.0,
            protected_max_diff_deg: (protected_max_diff_deg * 10000.0).round() / 10000.0,
            noop: false,
            passed,
            failure_reasons,
            warnings,
        },
    ))
}
