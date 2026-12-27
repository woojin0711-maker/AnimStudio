//! Next-Gen Motion Intelligence:
//! - All-Genre Quality Diagnostics (Locomotion, Idle/Acting, Hit-Reaction, Quadruped)
//! - Procedural Motion Style Transfer (Heavy, Agile, Fatigued, Exaggerated)
//! - Smart Key-to-Key In-Betweener (synthesizes anticipation, overlap, and overshoot breakdowns)

use glam::{Quat, Vec3};
use serde::{Deserialize, Serialize};

use crate::clip::{slerp_extrapolate, KeyKind};
use crate::layer::{LayerMode, LayerStack};
use crate::motion_ops::bone_for_role;
use crate::pose_tools::{compute_com_and_support, find_pelvis_or_root_bone, shift_bone_world};
use crate::skeleton::{Skeleton, Transform};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum MotionGenre {
    #[default]
    Locomotion,
    IdleActing,
    HitReaction,
    Quadruped,
}

impl MotionGenre {
    pub const ALL: [Self; 4] = [
        Self::Locomotion,
        Self::IdleActing,
        Self::HitReaction,
        Self::Quadruped,
    ];

    pub fn label_ko(self) -> &'static str {
        match self {
            Self::Locomotion => "걷기·달리기 (Locomotion)",
            Self::IdleActing => "대기·연기 (Idle/Acting)",
            Self::HitReaction => "피격·사망 (Hit Reaction)",
            Self::Quadruped => "사족·몬스터 (Quadruped)",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct GenreMetric {
    pub name: &'static str,
    pub score: f32,
    pub note: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct GenreReport {
    pub genre: MotionGenre,
    pub total_score: f32,
    pub metrics: Vec<GenreMetric>,
}

/// Evaluates animation quality for non-melee genres (Locomotion, Idle/Acting, Hit Reaction, Quadruped).
pub fn score_motion_genre(
    skeleton: &Skeleton,
    stack: &LayerStack,
    genre: MotionGenre,
) -> GenreReport {
    // Standalone genre review can read an explicit travel target from the lock.
    // Motion validation also has footfall samples to infer travel without a target.
    let moving = stack.motion_style.as_ref().is_some_and(|style| {
        let q = &style["request"];
        q["ground_speed_mps"].as_f64().unwrap_or_default() == 0.
            && q["travel_m"].as_f64().is_some_and(|d| d > 0.)
    });
    score_motion_genre_with_travel(skeleton, stack, genre, moving)
}

pub(crate) fn score_motion_genre_with_travel(
    skeleton: &Skeleton,
    stack: &LayerStack,
    genre: MotionGenre,
    moving: bool,
) -> GenreReport {
    let dur = stack.duration().max(0.1);
    let fps = stack.fps().max(1.0) as f64;
    let n = ((dur * fps).round() as usize).clamp(4, 180) + 1;
    let dt = (dur / (n - 1) as f64) as f32;

    let Some(pelvis) = find_pelvis_or_root_bone(skeleton) else {
        return GenreReport { genre, total_score: 0.0, metrics: Vec::new() };
    };
    let chest = bone_for_role(skeleton, "Chest").or_else(|| bone_for_role(skeleton, "Spine"));
    let foot_l = bone_for_role(skeleton, "Foot_L");
    let foot_r = bone_for_role(skeleton, "Foot_R");

    let mut pel_y = Vec::with_capacity(n);
    let mut pel_pos = Vec::with_capacity(n);
    let mut chest_yaw = Vec::with_capacity(n);
    let mut foot_l_pos = Vec::with_capacity(n);
    let mut foot_r_pos = Vec::with_capacity(n);
    let mut balanced_frames = 0usize;
    let mut motion_energy = 0.0_f32;
    let mut prev_pose: Option<Vec<Transform>> = None;

    for i in 0..n {
        let t = dur * (i as f64 / (n - 1) as f64);
        let p = stack.evaluate(skeleton, t);
        let w = skeleton.compute_world_matrices(&p);
        let com = compute_com_and_support(skeleton, &w);
        if com.is_balanced {
            balanced_frames += 1;
        }
        let pp = w[pelvis].transform_point3(Vec3::ZERO);
        pel_y.push(pp.y);
        pel_pos.push(pp);
        if let Some(cb) = chest {
            let rot = w[cb].to_scale_rotation_translation().1;
            let fwd = rot * Vec3::Z;
            chest_yaw.push(fwd.x.atan2(fwd.z).to_degrees());
        }
        if let Some(fl) = foot_l {
            foot_l_pos.push(w[fl].transform_point3(Vec3::ZERO));
        }
        if let Some(fr) = foot_r {
            foot_r_pos.push(w[fr].transform_point3(Vec3::ZERO));
        }
        if let Some(ref prev) = prev_pose {
            for (a, b) in prev.iter().zip(&p) {
                motion_energy += a.rotation.angle_between(b.rotation);
            }
        }
        prev_pose = Some(p);
    }

    let y_range = pel_y.iter().copied().fold(f32::NEG_INFINITY, f32::max)
        - pel_y.iter().copied().fold(f32::INFINITY, f32::min);
    let loop_gap_m = if moving && matches!(genre, MotionGenre::Locomotion | MotionGenre::Quadruped) {
        crate::cleanup::travel_loop(skeleton, stack).max_pos_diff_m
    } else {
        pel_pos.first().zip(pel_pos.last()).map(|(a, b)| a.distance(*b)).unwrap_or(0.)
    };
    let chest_range = if chest_yaw.is_empty() {
        0.0
    } else {
        chest_yaw.iter().copied().fold(f32::NEG_INFINITY, f32::max)
            - chest_yaw.iter().copied().fold(f32::INFINITY, f32::min)
    };
    let balance_pct = (balanced_frames as f32 / n as f32) * 100.0;
    let avg_energy = motion_energy / (n.saturating_sub(1).max(1) as f32);

    let mut metrics = Vec::new();
    match genre {
        MotionGenre::Locomotion => {
            let bounce_score = if (0.02..=0.14).contains(&y_range) { 92.0 } else if y_range < 0.02 { 45.0 } else { 70.0 };
            metrics.push(GenreMetric {
                name: "골반 바운스(무게감)",
                score: bounce_score,
                note: format!("수직 진폭 {:.1}cm (권장 3~12cm)", y_range * 100.0),
            });
            let loop_score = (100.0 - loop_gap_m * 400.0).clamp(20.0, 100.0);
            metrics.push(GenreMetric {
                name: "루프 연속성",
                score: loop_score,
                note: format!("시작-끝 차이 {:.1}cm", loop_gap_m * 100.0),
            });
            let twist_score = if chest_range >= 8.0 { 92.0 } else { 40.0 + chest_range * 5.0 };
            metrics.push(GenreMetric {
                name: "상체 카운터 트위스트",
                score: twist_score.clamp(25.0, 100.0),
                note: format!("가슴 회전 폭 {:.1}° (권장 10°+)", chest_range),
            });
            // Estimate foot skate on low frames
            let mut skate = 0.0_f32;
            let mut cnt = 0usize;
            for fvec in [&foot_l_pos, &foot_r_pos] {
                for pair in fvec.windows(2) {
                    if pair[0].y < 0.09 && pair[1].y < 0.09 {
                        skate += Vec3::new(pair[1].x - pair[0].x, 0.0, pair[1].z - pair[0].z).length() / dt.max(1e-4);
                        cnt += 1;
                    }
                }
            }
            let avg_skate = if cnt > 0 { skate / cnt as f32 } else { 0.0 };
            let skate_score = (100.0 - avg_skate * 70.0).clamp(20.0, 100.0);
            metrics.push(GenreMetric {
                name: "발 접지 안정성",
                score: skate_score,
                note: format!("접지 평균 속도 {:.2}m/s", avg_skate),
            });
        }
        MotionGenre::IdleActing => {
            let live_score = if avg_energy > 0.02 && avg_energy < 1.2 { 92.0 } else if avg_energy <= 0.02 { 35.0 } else { 75.0 };
            metrics.push(GenreMetric {
                name: "호흡·미세 생동감",
                score: live_score,
                note: if avg_energy <= 0.02 { "동작이 너무 정적입니다. 호흡·흔들림을 더하세요.".into() } else { "자연스러운 움직임 분포".into() },
            });
            metrics.push(GenreMetric {
                name: "균형(무게중심)",
                score: balance_pct.clamp(30.0, 100.0),
                note: format!("균형 유지 프레임 {:.0}%", balance_pct),
            });
            let loop_score = (100.0 - loop_gap_m * 350.0).clamp(25.0, 100.0);
            metrics.push(GenreMetric {
                name: "루프 자연스러움",
                score: loop_score,
                note: format!("이음매 오차 {:.1}cm", loop_gap_m * 100.0),
            });
        }
        MotionGenre::HitReaction => {
            // Peak acceleration should happen early (first 35% of clip) and decay smoothly
            let mut max_v = 0.0_f32;
            let mut peak_i = 0usize;
            for (i, pair) in pel_pos.windows(2).enumerate() {
                let v = pair[1].distance(pair[0]) / dt.max(1e-4);
                if v > max_v {
                    max_v = v;
                    peak_i = i;
                }
            }
            let peak_frac = peak_i as f32 / (n.max(2) - 1) as f32;
            let snap_score = if peak_frac <= 0.40 && max_v > 0.3 { 95.0 } else { 55.0 };
            metrics.push(GenreMetric {
                name: "초기 충격 스냅",
                score: snap_score,
                note: format!("최고 속도 시점 {:.0}% ({:.2}m/s)", peak_frac * 100.0, max_v),
            });
            metrics.push(GenreMetric {
                name: "충격 후 감쇠/회복",
                score: if y_range > 0.04 { 88.0 } else { 52.0 },
                note: format!("골반 하강·반동 폭 {:.1}cm", y_range * 100.0),
            });
        }
        MotionGenre::Quadruped => {
            let spine_wave = if y_range > 0.03 { 88.0 } else { 50.0 };
            metrics.push(GenreMetric {
                name: "척추 추진 파동",
                score: spine_wave,
                note: format!("몸통 수직 진폭 {:.1}cm", y_range * 100.0),
            });
            let energy_score = if avg_energy > 0.05 { 90.0 } else { 45.0 };
            metrics.push(GenreMetric {
                name: "사지 보폭 활성도",
                score: energy_score,
                note: format!("평균 관절 활성도 {:.2}", avg_energy),
            });
            let loop_score = (100.0 - loop_gap_m * 350.0).clamp(25.0, 100.0);
            metrics.push(GenreMetric {
                name: "사이클 연속성",
                score: loop_score,
                note: format!("루프 오차 {:.1}cm", loop_gap_m * 100.0),
            });
        }
    }

    let total_score = if metrics.is_empty() {
        0.0
    } else {
        metrics.iter().map(|m| m.score).sum::<f32>() / metrics.len() as f32
    };
    GenreReport {
        genre,
        total_score,
        metrics,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct StyleTransferConfig {
    /// Heavy weight feel (0..1): lowers pelvis, deepens spine lean, heavier drag.
    pub heavy: f32,
    /// Agile / snappy feel (0..1): elevates posture, sharpens pose contrast.
    pub agile: f32,
    /// Fatigued / injured feel (0..1): hunches spine/head, drops arms, adds subtle sway.
    pub fatigued: f32,
    /// Global pose contrast multiplier (0.5 = subtle, 1.0 = neutral, 1.6 = cartoon/action).
    pub exaggeration: f32,
}

impl Default for StyleTransferConfig {
    fn default() -> Self {
        Self {
            heavy: 0.0,
            agile: 0.0,
            fatigued: 0.0,
            exaggeration: 1.0,
        }
    }
}

/// Applies procedural style transfer (Heavy / Agile / Fatigued / Exaggerated) into a non-destructive
/// `"StyleTransfer"` override layer. Returns 0 and makes no layer when the settings change nothing.
pub fn apply_style_transfer_layer(
    skeleton: &Skeleton,
    stack: &mut LayerStack,
    cfg: &StyleTransferConfig,
    eps: f64,
) -> usize {
    let dur = stack.duration();
    let fps = stack.fps().max(1.0) as f64;
    let frames = ((dur * fps).round() as usize).max(2);
    let rest = skeleton.rest_pose();
    let pelvis = find_pelvis_or_root_bone(skeleton).unwrap_or(0);
    let spine = bone_for_role(skeleton, "Spine");
    let chest = bone_for_role(skeleton, "Chest");
    let head = bone_for_role(skeleton, "Head");

    // The old result goes first, so running again replaces it instead of adding to it.
    while let Some(old) = stack.layers.iter().position(|l| l.name == "StyleTransfer") {
        stack.remove_layer(old);
    }
    let mut styled = Vec::with_capacity(frames + 1);

    for f in 0..=frames {
        let t = (f as f64 / fps).min(dur);
        let orig = stack.evaluate(skeleton, t);
        let mut pose = orig.clone();
        let exag = (cfg.exaggeration + cfg.agile * 0.25 - cfg.fatigued * 0.2).clamp(0.4, 2.0);
        if (exag - 1.0).abs() > 1e-3 {
            for bi in 0..pose.len().min(rest.len()) {
                pose[bi].rotation = slerp_extrapolate(rest[bi].rotation, orig[bi].rotation, exag);
            }
        }
        // Heavy lowers CoM; agile raises posture slightly
        let pel_dy = -0.10 * cfg.heavy + 0.04 * cfg.agile - 0.06 * cfg.fatigued;
        if pel_dy.abs() > 1e-4 && pelvis < pose.len() {
            shift_bone_world(skeleton, &mut pose, pelvis, Vec3::Y * pel_dy);
        }
        // Fatigue & heavy hunch spine/head slightly with breathing sway
        let sway = (t as f32 * 2.4).sin() * 0.05 * cfg.fatigued;
        let hunch = (12.0 * cfg.fatigued + 5.0 * cfg.heavy - 4.0 * cfg.agile).to_radians();
        for b_opt in [spine, chest] {
            if let Some(bi) = b_opt.filter(|&i| i < pose.len()) {
                pose[bi].rotation = (pose[bi].rotation
                    * Quat::from_rotation_x(hunch * 0.5)
                    * Quat::from_rotation_z(sway))
                .normalize();
            }
        }
        if let Some(hb) = head.filter(|&i| i < pose.len()) {
            let head_drop = (14.0 * cfg.fatigued).to_radians();
            pose[hb].rotation = (pose[hb].rotation * Quat::from_rotation_x(head_drop)).normalize();
        }

        styled.push((t, orig, pose));
    }
    stack.add_changed_bones_layer("StyleTransfer", &styled, eps)
}

/// Smart Key-to-Key In-Betweener: given sparse blocking keys on `stack`, synthesizes anticipation,
/// curved breakdown poses, and subtle overshoot into a `"SmartInbetween"` override layer.
pub fn generate_smart_inbetweens(
    skeleton: &Skeleton,
    stack: &mut LayerStack,
    anticipation: f32,
    overshoot: f32,
    eps: f64,
) -> usize {
    let times = stack.base.all_key_times();
    if times.len() < 2 {
        return 0;
    }
    let poses: Vec<(f64, Vec<Transform>)> = times
        .iter()
        .map(|&t| (t, stack.evaluate(skeleton, t)))
        .collect();

    stack.layers.retain(|l| l.name != "SmartInbetween");
    let li = stack.add_layer("SmartInbetween", LayerMode::Override);
    let mut written = 0usize;

    for win in poses.windows(2) {
        let (t0, ref p0) = win[0];
        let (t1, ref p1) = win[1];
        let span = t1 - t0;
        if span < 0.08 {
            continue;
        }
        let samples = [
            (t0 + span * 0.18, -anticipation.clamp(0.0, 0.25)),
            (t0 + span * 0.50, 0.52),
            (t0 + span * 0.85, 1.0 + overshoot.clamp(0.0, 0.25)),
        ];
        for (bi, (&a, &b)) in p0.iter().zip(p1).enumerate() {
            if a.translation.distance(b.translation) < 1e-4 && a.rotation.angle_between(b.rotation) < 1e-3 {
                continue;
            }
            stack.layers[li].clip.set_bone_key(bi, t0, a, eps);
            stack.layers[li].clip.set_bone_key(bi, t1, b, eps);
            for (ts, alpha) in samples {
                let tf = Transform::new(
                    a.translation + (b.translation - a.translation) * alpha,
                    slerp_extrapolate(a.rotation, b.rotation, alpha),
                    a.scale.lerp(b.scale, alpha.clamp(0.0, 1.0)),
                );
                stack.layers[li].clip.set_bone_key(bi, ts, tf, eps);
                stack.layers[li].clip.set_key_kind(bi, ts, KeyKind::Breakdown, eps);
                written += 1;
            }
        }
    }
    written
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clip::Clip;
    use crate::ik::tests::humanoid_skeleton;

    #[test]
    fn all_genre_scorer_produces_bounded_scores() {
        let skel = humanoid_skeleton();
        let mut clip = Clip::new_empty("walk", 1.0, 30.0);
        clip.set_bone_key(0, 0.0, Transform::IDENTITY, 1e-4);
        let stack = LayerStack::from_base(clip);
        for g in MotionGenre::ALL {
            let r = score_motion_genre(&skel, &stack, g);
            assert!((0.0..=100.0).contains(&r.total_score));
            assert!(!r.metrics.is_empty());
        }
    }

    fn swing(skel: &Skeleton) -> LayerStack {
        let mut clip = Clip::new_empty("swing", 1.0, 30.0);
        for name in ["upperarm_r", "spine_02", "pelvis"] {
            let b = skel.find_bone_by_name(name).unwrap();
            for (t, a) in [(0.0, 0.0), (0.5, 0.9), (1.0, 0.1)] {
                let r = skel.bones[b].rest_local;
                clip.set_bone_key(b, t, Transform { rotation: r.rotation * Quat::from_rotation_y(a), ..r }, 1e-4);
            }
        }
        LayerStack::from_base(clip)
    }

    #[test]
    fn apply_style_transfer_zero_params_zero_drift() {
        let skel = humanoid_skeleton();
        let before = swing(&skel);
        let mut stack = before.clone();
        assert_eq!(apply_style_transfer_layer(&skel, &mut stack, &StyleTransferConfig::default(), 1e-4), 0);
        assert_eq!(stack, before, "no style, no layer");

        // Only what the style moves is on the layer, on every frame, and running it again changes nothing more.
        let heavy = StyleTransferConfig { heavy: 0.8, ..Default::default() };
        apply_style_transfer_layer(&skel, &mut stack, &heavy, 1e-4);
        let layer = &stack.layers[0];
        assert!(!layer.bone_mask.contains(&skel.find_bone_by_name("upperarm_r").unwrap()));
        assert!(layer.clip.tracks.iter().all(|t| t.key_times().len() == 31));
        let once = stack.clone();
        apply_style_transfer_layer(&skel, &mut stack, &heavy, 1e-4);
        assert_eq!(stack, once);
        apply_style_transfer_layer(&skel, &mut stack, &StyleTransferConfig::default(), 1e-4);
        assert_eq!(stack, before, "back to no style takes the old layer off");
    }

    #[test]
    fn heavy_lowers_world_y() {
        // Blender-made FBX files lay the armature down and scale it, so the hips' own Y is not up.
        let mut skel = humanoid_skeleton();
        skel.bones[0].rest_local = Transform::new(Vec3::ZERO, Quat::from_rotation_x(-std::f32::consts::FRAC_PI_2), Vec3::splat(0.01));
        for b in &mut skel.bones[1..] {
            b.rest_local.translation *= 100.0;
        }
        let pelvis = find_pelvis_or_root_bone(&skel).unwrap();
        let before = LayerStack::from_base(Clip::new_empty("still", 1.0, 30.0));
        let mut stack = before.clone();
        apply_style_transfer_layer(&skel, &mut stack, &StyleTransferConfig { heavy: 1.0, ..Default::default() }, 1e-4);
        let at = |s: &LayerStack| skel.compute_world_matrices(&s.evaluate(&skel, 0.5))[pelvis].w_axis.truncate();
        let moved = at(&stack) - at(&before);
        assert!(moved.distance(Vec3::new(0.0, -0.10, 0.0)) < 1e-3, "the hips moved {moved}");
    }

    #[test]
    fn smart_inbetween_and_style_transfer_create_layers() {
        let skel = humanoid_skeleton();
        let arm = skel.find_bone_by_name("upperarm_r").unwrap();
        let mut clip = Clip::new_empty("block", 1.0, 30.0);
        let r0 = skel.bones[arm].rest_local;
        let mut r1 = r0;
        r1.rotation = (r0.rotation * Quat::from_rotation_z(1.2)).normalize();
        clip.set_bone_key(arm, 0.0, r0, 1e-4);
        clip.set_bone_key(arm, 1.0, r1, 1e-4);
        let mut stack = LayerStack::from_base(clip);

        let n_inb = generate_smart_inbetweens(&skel, &mut stack, 0.12, 0.14, 1e-4);
        assert!(n_inb >= 3);
        let n_sty = apply_style_transfer_layer(
            &skel,
            &mut stack,
            &StyleTransferConfig { heavy: 0.8, ..Default::default() },
            1e-4,
        );
        assert!(n_sty > 0);
    }
}
