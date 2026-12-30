//! Read-only view. A room owns at most one in-flight request; while it runs,
//! the newest input is simply the current editor state, never a queue of clones.
use super::{AnimApp, Feature};
use crate::lang::{name_tail, t};
use anim_core::{session::ManifoldPack, LayerStack, Skeleton};
use eframe::egui;
use serde_json::Value;
use std::{
    sync::{mpsc, Arc},
    time::{Duration, Instant},
};

struct Input {
    clip: usize,
    revision: u64,
    scene: u64,
    model: Arc<()>,
    skeleton: Skeleton,
    stack: LayerStack,
}

impl Input {
    fn capture(app: &AnimApp) -> Option<Self> {
        Some(Self {
            clip: app.active_stack?,
            revision: app.history.revision(),
            scene: app.simple.generation,
            model: app.mesh_identity.clone(),
            skeleton: app.model.as_ref()?.skeleton.clone(),
            stack: app.current_stack()?.clone(),
        })
    }

    fn matches(&self, app: &AnimApp) -> bool {
        let Some(s) = app.model.as_ref().map(|m| &m.skeleton) else {
            return false;
        };
        Some(self.clip) == app.active_stack
            && self.revision == app.history.revision()
            && self.scene == app.simple.generation
            && Arc::ptr_eq(&self.model, &app.mesh_identity)
            && self.skeleton.fbx_frames == s.fbx_frames
            && self.skeleton.bones.len() == s.bones.len()
            && self.skeleton.bones.iter().zip(&s.bones).all(|(a,b)|
                a.name == b.name && a.parent == b.parent && a.rest_local == b.rest_local && a.inverse_bind == b.inverse_bind)
            // Includes changes within a single undo step, muted correction layers,
            // intent and ground speed, even if no history entry was created.
            && app.current_stack() == Some(&self.stack)
    }
}

enum Reply {
    Ready(ManifoldPack, Value),
    Unchanged,
    Replaced,
}

#[derive(Default)]
pub(super) struct Panel {
    input: Option<Arc<Input>>,
    job: Option<mpsc::Receiver<Reply>>,
    result: Option<Value>,
    pack: Option<ManifoldPack>,
    next_check: Option<Instant>,
}

impl Panel {
    pub(super) fn invalidate(&mut self) {
        // Keep the receiver until the previous request exits. A reply without
        // its input can never be published, even if Undo restores equal keys.
        self.input = None;
        self.result = None;
        self.pack = None;
        self.next_check = None;
    }

    fn poll(&mut self) {
        let Some(job) = &self.job else { return };
        let reply = job.try_recv();
        if matches!(reply, Err(mpsc::TryRecvError::Empty)) {
            return;
        }
        self.job = None;
        if self.input.is_none() {
            return;
        }
        self.next_check = Some(Instant::now() + Duration::from_secs(1));
        match reply {
            Ok(Reply::Ready(pack, v)) => {
                self.pack = Some(pack);
                self.result = Some(v);
            }
            Ok(Reply::Unchanged) => {}
            Ok(Reply::Replaced) => self.invalidate(),
            Err(_) => {
                self.pack = None;
                self.result =
                    Some(serde_json::json!({"state":"unavailable","reason":"budget_exceeded"}));
            }
        }
    }

    fn start(&mut self, ctx: &egui::Context) {
        let Some(input) = self.input.clone() else {
            return;
        };
        let previous = self.pack.clone();
        let (tx, rx) = mpsc::channel();
        let repaint = ctx.clone();
        self.job = Some(rx);
        let spawned = std::thread::Builder::new()
            .name("motion-comparison".into())
            .spawn(move || {
                let pack = ManifoldPack::current();
                let reply = if let Some(old) = previous {
                    if pack == old {
                        Reply::Unchanged
                    } else {
                        Reply::Replaced
                    }
                } else {
                    let v = pack.analyze(&input.skeleton, &input.stack);
                    if pack == ManifoldPack::current() {
                        Reply::Ready(pack, v)
                    } else {
                        Reply::Replaced
                    }
                };
                let _ = tx.send(reply);
                repaint.request_repaint();
            });
        if spawned.is_err() {
            self.poll();
        }
    }
}

impl AnimApp {
    fn comparison_tick(&mut self, ctx: &egui::Context, request: bool) {
        if self
            .review
            .manifold
            .input
            .as_ref()
            .is_some_and(|i| !i.matches(self))
        {
            self.review.manifold.invalidate();
        }
        self.review.manifold.poll();
        if self.review.manifold.job.is_some() {
            ctx.request_repaint_after(Duration::from_millis(150));
            return;
        }
        if self.review.manifold.input.is_none() {
            if !request || ctx.input(|i| i.pointer.any_down()) {
                return;
            }
            self.review.manifold.input = Input::capture(self).map(Arc::new);
        } else {
            if self.review.manifold.pack.is_none() {
                return;
            }
            if let Some(wait) = self
                .review
                .manifold
                .next_check
                .and_then(|t| t.checked_duration_since(Instant::now()))
            {
                ctx.request_repaint_after(wait);
                return;
            }
        }
        self.review.manifold.start(ctx);
    }

    pub(super) fn manifold_range(&self) -> Option<(f64, f64)> {
        if !self.shown(Feature::ManifoldReview)
            || !self.review.manifold.input.as_ref()?.matches(self)
        {
            return None;
        }
        interval(self.review.manifold.result.as_ref()?)
    }

    fn jump_comparison(&mut self) {
        if let Some((start, _)) = self.manifold_range() {
            self.abandon_clip_edits(self.active_stack);
            self.playing = false;
            self.play_time = start.clamp(0., self.current_stack().unwrap().duration().max(0.));
            self.sync_working_pose();
        }
    }

    fn comparison_reason(&self) -> &'static str {
        if self.model.is_none() {
            return t("모델을 먼저 여세요.", "Open a model first.");
        }
        if self.current_stack().is_none() {
            return t("클립을 먼저 고르세요.", "Choose a clip first.");
        }
        if let Some(v) = &self.review.manifold.result {
            return reason(v["reason"].as_str().unwrap_or_default());
        }
        if self.review.manifold.job.is_some() {
            return t(
                "계산 중입니다. 잠시 기다려 주세요.",
                "Calculating. Please wait.",
            );
        }
        t(
            "검수 탭에서 움직임 비교를 여세요.",
            "Open Motion comparison in Review.",
        )
    }

    fn comparison_button(&mut self, ui: &mut egui::Ui, timeline: bool) {
        // Both callers have already checked the snapshot in comparison_tick.
        // Recheck on an actual click before changing the playhead.
        let range = self.review.manifold.result.as_ref().and_then(interval);
        let title = if timeline {
            t("비교 구간 시작", "Comparison start")
        } else {
            t("구간 시작으로 이동", "Go to start")
        };
        let label = match (timeline, range) {
            (true, Some((s, _))) => format!("{title} {s:.2}{}", t("초", "s")),
            _ => title.to_owned(),
        };
        if ui
            .add_enabled(range.is_some(), egui::Button::new(label))
            .on_hover_text(t(
                "재생을 멈추고 비교 자료와 가장 다른 구간의 처음을 보여 줍니다.",
                "Stop playback and show the start of the most different interval.",
            ))
            .on_disabled_hover_text(self.comparison_reason())
            .clicked()
        {
            self.jump_comparison();
        }
    }

    pub(super) fn manifold_timeline_button(&mut self, ui: &mut egui::Ui) {
        if !self.shown(Feature::ManifoldReview) {
            return;
        }
        self.comparison_tick(ui.ctx(), false);
        if ui.available_size_before_wrap().x < 160. {
            ui.end_row();
        }
        self.comparison_button(ui, true);
    }

    pub(super) fn manifold_panel(&mut self, ui: &mut egui::Ui) {
        if !self.shown(Feature::ManifoldReview) {
            return;
        }
        self.comparison_tick(ui.ctx(), true);
        egui::CollapsingHeader::new(t("움직임 비교", "Motion comparison"))
            .id_salt("manifold_review")
            .default_open(true)
            .show(ui, |ui| self.comparison_content(ui))
            .header_response
            .on_hover_text(t(
                "비교 자료와 차이가 가장 큰 구간을 찾아 다시 볼 때 엽니다.",
                "Open to revisit the interval that differs most from the reference.",
            ))
            .on_disabled_hover_text(t(
                "검수 탭을 열면 비교할 수 있습니다.",
                "Open Review to compare motion.",
            ));
    }

    fn comparison_content(&mut self, ui: &mut egui::Ui) {
        ui.label(t(
            "비교 자료와 비슷해도 오류가 있을 수 있습니다.",
            "Even similar motion can contain errors.",
        ));
        let available = self.model.is_some() && self.current_stack().is_some();
        if let Some(v) = self
            .review
            .manifold
            .result
            .as_ref()
            .filter(|v| interval(v).is_some())
        {
            show_advisory(ui, v, !self.basic());
        } else {
            if available && self.review.manifold.job.is_some() {
                ui.spinner();
            }
            ui.label(self.comparison_reason());
        }
        ui.horizontal_wrapped(|ui| {
            let busy = self.review.manifold.job.is_some() && self.review.manifold.result.is_none();
            if ui
                .add_enabled(
                    available && !busy,
                    egui::Button::new(t("다시 비교", "Refresh")),
                )
                .on_hover_text(t(
                    "동작을 고쳤거나 이 PC의 비교 자료를 바꾼 뒤 다시 읽습니다.",
                    "Read the current clip and local reference again after changes.",
                ))
                .on_disabled_hover_text(self.comparison_reason())
                .clicked()
            {
                self.review.manifold.invalidate();
                ui.ctx().request_repaint();
            }
            if ui.available_size_before_wrap().x < 142. {
                ui.end_row();
            }
            self.comparison_button(ui, false);
        });
    }
}

fn interval(v: &Value) -> Option<(f64, f64)> {
    if !matches!(v["state"].as_str(), Some("ready" | "partial"))
        || v["windows"]["valid"].as_u64()? == 0
    {
        return None;
    }
    let start = v["m4"]["start_s"].as_f64()?;
    let end = v["m4"]["last_sample_s"].as_f64()?;
    (start.is_finite() && end.is_finite() && end > start).then_some((start, end))
}

fn reason(id: &str) -> &'static str {
    match id {
        "pack_missing" => t(
            "이 PC에 승인된 비교 자료를 설치하면 구간을 찾을 수 있습니다.",
            "Install an approved local reference pack to find intervals.",
        ),
        "pack_invalid" => t(
            "비교 자료의 위치와 버전을 확인한 뒤 다시 비교하세요.",
            "Check the reference location and version, then refresh.",
        ),
        "budget_exceeded" => t(
            "계산을 마치지 못했습니다. 잠시 뒤 다시 비교하세요.",
            "Calculation could not finish. Try again shortly.",
        ),
        "non_biped" => t(
            "이 체형을 비교할 자료가 없습니다.",
            "There is no comparison data for this body type.",
        ),
        "too_short" => t(
            "비교하려면 초당 30번씩 잰 값이 15개 이상 필요합니다.",
            "Comparison needs at least 15 samples at 30 Hz.",
        ),
        "static_candidate" => t(
            "움직임이 너무 작아 비교하기 어렵습니다.",
            "Too little motion to compare.",
        ),
        "invalid_transform" => t(
            "뼈대의 위치와 회전값을 확인하세요.",
            "Check bone positions and rotations.",
        ),
        "no_complete_window" => t(
            "비교에 필요한 관절과 움직임을 모두 잴 수 있는 구간이 없습니다.",
            "No interval has all required joint measurements.",
        ),
        _ => t("비교할 구간이 없습니다.", "No interval is available."),
    }
}

// Units describe raw values. Local differences (RMS) are standardized.
type Axis = (&'static str, &'static str, &'static str);
fn axis(id: &str) -> Option<Axis> {
    Some(match id {
        "duration_s" => ("재생 길이", "Duration", "s"),
        "root_speed_norm" | "root_v_norm_mean" => (
            "다리 길이에 비해 몸이 이동한 평균 속도",
            "Mean speed in leg lengths",
            "1/s",
        ),
        "root_v_norm_peak" => (
            "다리 길이에 비해 몸이 이동한 최고 속도",
            "Peak speed in leg lengths",
            "1/s",
        ),
        "root_accel_peak_g" => (
            "이동 속도가 가장 빠르게 변한 정도",
            "Peak acceleration",
            "g",
        ),
        "root_a_g_p95" => (
            "이동 속도가 빠르게 변한 정도",
            "Acceleration near its peak",
            "g",
        ),
        "root_jerk_peak" => (
            "몸의 가속도가 가장 급하게 변한 정도",
            "Peak change in acceleration",
            "m/s³",
        ),
        "pelvis_bob_norm" => ("골반이 오르내린 폭", "Pelvis rise and fall", "ratio"),
        "pelvis_yaw_rom_deg" => ("골반을 좌우로 돌린 폭", "Pelvis turning range", "°"),
        "pelvis_yaw_rate_p95" => (
            "골반을 빠르게 돌린 속도",
            "Fast pelvis turning speed",
            "°/s",
        ),
        "spine_rom_deg" | "spine_rom" => ("등을 움직인 각도 범위", "Spine rotation range", "°"),
        "spine_vel_p95_dps" | "spine_vel_p95" => {
            ("등을 빠르게 돌린 속도", "Fast spine rotation speed", "°/s")
        }
        "upperarm_rom_max" => ("위팔을 흔든 폭", "Upper arm swing range", "°"),
        "upperarm_vel_p95_dps" | "upperarm_vel_p95" => (
            "위팔을 빠르게 흔든 속도",
            "Fast upper arm swing speed",
            "°/s",
        ),
        "elbow_rom_max" => ("팔꿈치를 굽혔다 편 폭", "Elbow bend range", "°"),
        "elbow_mean" => ("팔꿈치를 굽힌 정도", "Average elbow bend", "°"),
        "elbow_mean_l" => ("왼쪽 팔꿈치를 굽힌 정도", "Average left elbow bend", "°"),
        "elbow_mean_r" => ("오른쪽 팔꿈치를 굽힌 정도", "Average right elbow bend", "°"),
        "thigh_rom_max" => ("허벅지를 흔든 폭", "Thigh swing range", "°"),
        "knee_rom_max" => ("무릎을 굽혔다 편 폭", "Knee bend range", "°"),
        "knee_min_deg" | "knee_min" => ("무릎을 가장 폈을 때 남은 굽힘", "Least knee bend", "°"),
        "hand_speed_norm" | "hand_v_norm_peak" => (
            "팔 길이에 비해 손이 움직인 최고 속도",
            "Peak hand speed in arm lengths",
            "1/s",
        ),
        "arm_leg_antiphase_r_mean" => (
            "팔과 다리를 반대로 흔든 정도",
            "Opposite arm and leg swing",
            "index",
        ),
        "flight_frac" => (
            "두 발이 모두 뜬 시간의 비율",
            "Time with both feet raised",
            "ratio",
        ),
        "double_stance_slide_m" => (
            "두 발을 디딘 동안 발이 밀린 거리",
            "Sliding while both feet are down",
            "m",
        ),
        "ldlj_mean" => (
            "손과 골반 움직임의 매끄러움",
            "Hand and pelvis smoothness",
            "index",
        ),
        "ldlj_win" => ("손 움직임의 매끄러움", "Hand smoothness", "index"),
        "proximal_distal_lag_ms" => (
            "몸통부터 손까지 움직이는 시차",
            "Timing gap from torso to hand",
            "ms",
        ),
        "energy_coupling_ratio" => (
            "이동 속도에 비해 관절이 움직인 폭",
            "Joint motion relative to travel speed",
            "°·s/m",
        ),
        "torso_to_limb_ratio" => (
            "위팔에 비해 몸통이 움직인 폭",
            "Torso range relative to upper arm",
            "ratio",
        ),
        "ballistic_peak_to_mean" => (
            "손의 평균 속도에 비한 최고 속도",
            "Peak to mean hand speed",
            "ratio",
        ),
        "low_activity_frac" => (
            "이동 중 팔다리를 거의 안 움직인 비율",
            "Travel time with little limb motion",
            "ratio",
        ),
        "stance_foot_slip_p90_cm30" => (
            "디딘 발이 많이 밀린 거리",
            "Larger planted foot slides",
            "cm/sample",
        ),
        "stance_slip_cm30" => (
            "디딘 발이 보통 밀린 거리",
            "Typical planted foot slide",
            "cm/sample",
        ),
        "active_joint_frac" => (
            "활발하게 움직인 관절의 비율",
            "Share of active joints",
            "ratio",
        ),
        "elbow_reverse_min_deg" => (
            "굽힘 방향을 고려한 최소 팔꿈치 각도",
            "Smallest signed elbow bend",
            "°",
        ),
        "knee_reverse_min_deg" => (
            "굽힘 방향을 고려한 최소 무릎 각도",
            "Smallest signed knee bend",
            "°",
        ),
        _ => return None,
    })
}

fn unit(u: &'static str) -> &'static str {
    match u {
        "ratio" => t("비율", "ratio"),
        "index" => t("지수", "index"),
        "cm/sample" => t("cm/표본", "cm/sample"),
        "s" => t("초", "s"),
        _ => u,
    }
}

fn show_conditions(ui: &mut egui::Ui, v: &Value, expert: bool) {
    let metrics = &v["fixed_metrics"];
    let activity = &v["auxiliary_activity"];
    if !metrics.is_object() {
        return;
    }
    let hint = t(
        "체형과 동작 종류, 길이, 이동 속도가 비슷한 클립의 가운데 90%와 비교합니다. 범위를 벗어나도 내보낼 수 있습니다.",
        "Compare with the middle 90% for similar builds, actions, lengths and speeds. Differences do not block export.",
    );
    ui.strong(t("클립 전체 참고값", "Whole clip guidance"))
        .on_hover_text(hint);
    let mut comparable = 0;
    let mut outside = 0;
    for a in metrics["axes"].as_array().into_iter().flatten() {
        let Some((ko, en, u)) = a["id"].as_str().and_then(axis) else {
            continue;
        };
        let state = match a["state"].as_str() {
            Some("low") => t("낮음", "Low"),
            Some("high") => t("높음", "High"),
            Some("within") => t("범위 안", "Within"),
            Some("missing") => t("측정 불가", "Unavailable"),
            Some("small_sample") => t("표본 부족", "Too few samples"),
            _ => t("기준 없음", "No reference"),
        };
        let flagged = matches!(a["state"].as_str(), Some("low" | "high"));
        comparable += usize::from(matches!(a["state"].as_str(), Some("low" | "high" | "within")));
        outside += usize::from(flagged);
        if !expert && !flagged {
            continue;
        }
        let mut line = format!("{} · {state}", t(ko, en));
        if expert {
            if let Some(x) = a["raw"].as_f64() {
                line.push_str(&format!(" · {x:.2} {}", unit(u)));
            }
            if let (Some(lo), Some(hi)) = (a["range"][0].as_f64(), a["range"][1].as_f64()) {
                line.push_str(&format!(" ({lo:.2}–{hi:.2})"));
            }
        }
        ui.label(line).on_hover_text(hint);
    }
    if comparable == 0 {
        ui.label(t(
            "네 조건에 맞는 비교 자료가 부족합니다.",
            "Insufficient matching reference data.",
        ))
        .on_hover_text(hint);
    } else if outside == 0 {
        ui.label(t(
            "비교 가능한 항목은 범위 안입니다.",
            "Comparable values are within range.",
        ))
        .on_hover_text(hint);
    }
    let mut line = t("부수 본 활동 비중", "Accessory bone activity").to_owned();
    if let Some(x) = activity["share_pct"].as_f64() {
        line.push_str(&format!(" {x:.1}%"));
        if let (Some(lo), Some(hi)) = (
            activity["reference_pct"][0].as_f64(),
            activity["reference_pct"][1].as_f64(),
        ) {
            line.push_str(&format!(" · {} {lo:.1}–{hi:.1}%", t("참고", "Reference")));
        }
    } else {
        line.push_str(t(" · 측정 불가", " · Unavailable"));
    }
    ui.label(line).on_hover_text(t(
        "망토, 천, 장식 등 부수 본의 움직임이 전체에서 차지하는 비중입니다. 손가락은 전체에만 포함합니다. 본 구성에 따라 달라지고 합격 기준으로 쓰지 않습니다.",
        "Share of motion in capes, cloth and other accessories. Fingers count only toward the total. It depends on the skeleton and does not affect approval.",
    ));
}

fn show_advisory(ui: &mut egui::Ui, v: &Value, expert: bool) {
    let Some((start, end)) = interval(v) else {
        return;
    };
    let local = &v["m4"];
    ui.strong(t("차이가 가장 큰 구간", "Most different interval"));
    ui.label(format!(
        "{start:.2}{}",
        t("초부터 약 0.5초 동안", "s for about 0.5 s")
    ));
    if local["above_reference"] == true {
        for a in local["axes"].as_array().into_iter().flatten().take(2) {
            if let Some((ko, en, u)) = a["id"].as_str().and_then(axis) {
                if expert {
                    ui.label(format!(
                        "{} ({}) · {} {:.3}",
                        t(ko, en),
                        unit(u),
                        t("표준화한 차이", "Standardized difference"),
                        a["rms_z"].as_f64().unwrap_or_default()
                    ));
                } else {
                    ui.label(t(ko, en));
                }
            }
        }
    }
    if v["notes"]
        .as_array()
        .is_some_and(|notes| notes.iter().any(|n| n == "duration_sensitive"))
    {
        ui.label(t(
            "반복 횟수와 이동 속도를 맞춘 뒤 비교하세요.",
            "Match repetitions and travel speed before comparing.",
        ));
        if expert {
            ui.small(t(
                "재생 길이에 민감함 (duration_sensitive)",
                "Sensitive to clip length (duration_sensitive)",
            ));
        }
    }
    show_conditions(ui, v, expert);
    if !expert {
        return;
    }
    ui.label(format!(
        "{} {}/{}",
        t("잴 수 있었던 구간", "Valid intervals"),
        v["windows"]["valid"],
        v["windows"]["selected"]
    ));
    ui.label(format!(
        "{} {start:.4} – {end:.4} {}",
        t("첫 표본과 끝 표본", "First and last sample"),
        t("초", "s")
    ));
    ui.label(match v["speed_source"].as_str() {
        Some("ground_speed_mps") => t(
            "지정한 지면 속도를 반영했습니다.",
            "Used the specified ground speed.",
        ),
        Some("root_motion") => t("몸의 실제 이동을 반영했습니다.", "Used root motion."),
        _ => t(
            "지면 속도를 지정하지 않았습니다.",
            "No ground speed specified.",
        ),
    });
    ui.strong(t(
        "클립 전체에서 차이에 기여한 항목 (M2)",
        "Contributors across the clip (M2)",
    ));
    let global = &v["m2"];
    if global.is_null() {
        ui.label(t(
            "동작 종류에 맞는 전체 비교 자료가 없어 구간만 표시합니다.",
            "No matching motion family. Only interval data is available.",
        ));
    } else {
        let missing = global["missing"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();
        if global["axes"].as_array().is_none_or(Vec::is_empty) {
            ui.label(t(
                "표시할 양의 기여가 없습니다.",
                "No positive contributions to display.",
            ));
        }
        for a in global["axes"].as_array().into_iter().flatten().take(2) {
            if let Some((ko, en, u)) = a["id"].as_str().and_then(axis) {
                ui.label(t(ko, en));
                for (label, key, suffix) in [
                    (t("측정값", "Measured"), "raw", unit(u)),
                    (t("비교 중심", "Reference center"), "center", unit(u)),
                    (t("기여도", "Contribution"), "contribution", ""),
                ] {
                    if let Some(x) = a[key].as_f64() {
                        ui.monospace(format!("  {label}  {x:.3} {suffix}"));
                    }
                }
            }
        }
        ui.label(if missing.is_empty() {
            t("빠진 측정값 없음", "No missing measurements")
        } else {
            t("재지 못한 항목", "Missing measurements")
        });
        for item in missing {
            if let Some((ko, en, _)) = item.as_str().and_then(axis) {
                ui.label(t(ko, en));
            }
        }
    }
    if let Some(id) = v["pack_id"].as_str() {
        ui.horizontal_wrapped(|ui| {
            ui.label(t("비교 자료 ID", "Pack ID"));
            if ui.available_size_before_wrap().x < 125. {
                ui.end_row();
            }
            ui.monospace(name_tail(id, 14)).on_hover_text(id);
        });
    }
    ui.small(t(
        "앞뒤 동작과 반복 경계, 디딘 발, 무기 잡기와 타격은 따로 확인하세요.",
        "Check adjacent motion, loop seams, planted feet, grip and hits separately.",
    ));
}

#[cfg(test)]
mod tests {
    use super::super::tests::{regression_app, TEST_DEVICE};
    use super::*;
    use anim_core::{
        session::{MANIFOLD_GLOBAL, MANIFOLD_LOCAL},
        LayerMode, Marker, Transform,
    };
    use serde_json::json;
    #[path = "../../../anim_core/tests/common/production_fixture.rs"]
    #[allow(dead_code)]
    mod fixture;

    #[test]
    fn all_comparison_axes_have_two_names_and_units() {
        assert_eq!((MANIFOLD_LOCAL.len(), MANIFOLD_GLOBAL.len()), (18, 29));
        for id in MANIFOLD_LOCAL.into_iter().chain(MANIFOLD_GLOBAL) {
            let (ko, en, u) = axis(id).unwrap_or_else(|| panic!("{id}"));
            for text in [ko, en, u] {
                assert!(
                    !text.trim().is_empty() && !text.contains("??") && text != id,
                    "{id}"
                );
            }
            assert!(ko.chars().any(|c| ('가'..='힣').contains(&c)) && en.is_ascii());
        }
        assert_eq!(axis("elbow_mean").unwrap().0, "팔꿈치를 굽힌 정도");
        assert_eq!(axis("ldlj_win").unwrap().0, "손 움직임의 매끄러움");
        assert_eq!(axis("pelvis_bob_norm").unwrap().0, "골반이 오르내린 폭");
    }

    const START: f64 = 1.003718;
    fn sample() -> Value {
        json!({"state":"ready","windows":{"valid":2,"selected":3},
            "m4":{"start_s":START,"last_sample_s":1.475,"above_reference":true,
                "axes":[{"id":"elbow_mean","rms_z":2.1},{"id":"ldlj_win","rms_z":1.7}]},
            "m2":{"axes":[{"id":"duration_s","raw":3.0,"center":2.0,"contribution":0.9}],"missing":["elbow_mean_l"]},
            "notes":["duration_sensitive"],"pack_id":"a".repeat(128)})
    }
    fn seed(app: &mut AnimApp) {
        app.review.manifold.input = Input::capture(app).map(Arc::new);
        app.review.manifold.result = Some(sample());
    }

    #[test]
    fn comparison_buttons_jump_without_editing_even_with_auto_key() {
        let _guard = TEST_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
        let mut app = regression_app();
        app.record_clip("key", app.stacks[0].clone());
        app.stacks[0].key_active(0, 0.5, Transform::IDENTITY, 0.0001);
        app.stacks[0].markers.push(Marker {
            auto_draft: false,
            time: 0.4,
            name: "keep".into(),
            end_time: Some(1.2),
        });
        app.record_clip("rename", app.stacks[0].clone());
        app.stacks[0].base.name = "renamed".into();
        app.step_history(true).unwrap();
        let before = app.stacks.clone();
        let revision = app.history.revision();
        assert!(app.history.can_undo() && app.history.can_redo());
        seed(&mut app);
        for (mode, timeline) in [
            (crate::features::UiMode::Simple, false),
            (crate::features::UiMode::Expert, true),
        ] {
            app.ui_mode = mode;
            app.gizmo_drag_snapshot = Some(app.stacks[0].clone());
            app.playing = true;
            app.play_time = 0.;
            let ctx = egui::Context::default();
            let frame = |app: &mut AnimApp, events| {
                let mut out = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(320., 1000.),
                        )),
                        events,
                        ..Default::default()
                    },
                    |ui| {
                        if timeline {
                            app.manifold_timeline_button(ui)
                        } else {
                            app.comparison_content(ui)
                        }
                    },
                );
                out.textures_delta.clear();
                out
            };
            let _ = frame(&mut app, vec![]);
            let out = frame(&mut app, vec![]);
            let label = if timeline {
                t("비교 구간 시작", "Comparison start")
            } else {
                t("구간 시작으로 이동", "Go to start")
            };
            let pos = out
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Text(x) if x.galley.text().starts_with(label) => {
                        Some(x.pos + x.galley.size() / 2.)
                    }
                    _ => None,
                })
                .expect("visible jump control");
            for pressed in [true, false] {
                let _ = frame(
                    &mut app,
                    vec![
                        egui::Event::PointerMoved(pos),
                        egui::Event::PointerButton {
                            pos,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: Default::default(),
                        },
                    ],
                );
            }
            assert!(app.gizmo_drag_snapshot.is_none());
            assert!(!app.playing);
            assert_eq!(app.play_time, START);
            assert_eq!(app.history.revision(), revision);
            assert_eq!(app.stacks, before);
            assert_eq!(app.history.next_labels(), (Some("key"), Some("rename")));
        }
        app.step_history(false).unwrap();
        assert_eq!(app.stacks[0].base.name, "renamed");
        app.step_history(true).unwrap();
        app.step_history(true).unwrap();
        assert!(app.stacks[0].markers.is_empty());
    }

    #[test]
    fn comparison_discards_edits_undo_and_late_replies() {
        let _guard = TEST_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
        let mut app = regression_app();
        let ctx = egui::Context::default();
        let layer = app.stacks[0].add_layer("fix", LayerMode::Override);
        app.stacks[0].layers[layer].is_auto_fix = true;
        seed(&mut app);
        assert!(app.manifold_range().is_some());
        let (tx, rx) = mpsc::channel();
        app.review.manifold.job = Some(rx);
        app.record_clip("edit", app.stacks[0].clone());
        app.stacks[0].base.name = "changed".into();
        assert!(app.manifold_range().is_none());
        app.step_history(true).unwrap();
        assert!(app.manifold_range().is_none());
        tx.send(Reply::Ready(ManifoldPack::current(), sample()))
            .ok()
            .unwrap();
        app.comparison_tick(&ctx, false);
        assert!(app.review.manifold.result.is_none());
        seed(&mut app);
        app.stacks[0].layers[layer].enabled = false;
        assert!(app.manifold_range().is_none());
        seed(&mut app);
        app.stacks[0].motion_style = Some(json!({"request":{"ground_speed_mps":1.25}}));
        assert!(app.manifold_range().is_none());
        seed(&mut app);
        app.model.as_mut().unwrap().skeleton.bones[0]
            .rest_local
            .translation
            .y = 0.5;
        assert!(app.manifold_range().is_none());
        seed(&mut app);
        app.simple.invalidate();
        assert!(app.manifold_range().is_none());
        seed(&mut app);
        app.mesh_identity = Arc::new(());
        assert!(app.manifold_range().is_none());
        seed(&mut app);
        let (tx, rx) = mpsc::channel();
        app.review.manifold.job = Some(rx);
        tx.send(Reply::Replaced).ok().unwrap();
        app.comparison_tick(&ctx, false);
        assert!(app.manifold_range().is_none());
        seed(&mut app);
        app.active_stack = None;
        assert!(app.manifold_range().is_none());
    }

    #[test]
    fn comparison_worker_matches_mcp_without_touching_the_scene() {
        let _guard = TEST_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
        let mut app = regression_app();
        let ctx = egui::Context::default();
        for (model, keys) in [
            (fixture::human(), fixture::IDLE),
            (fixture::beast(), &[][..]),
        ] {
            let mut session = fixture::session(model, "Idle", 120, keys);
            let expected = session.execute_rpc("analyze_manifold", &json!({})).unwrap();
            app.model = session.model;
            app.stacks = session.stacks;
            app.playing = true;
            let before = app.stacks.clone();
            let rev = app.history.revision();
            app.comparison_tick(&ctx, true);
            assert!(app.review.manifold.result.is_none());
            let rx = app
                .review
                .manifold
                .job
                .take()
                .expect("queued on opening Review");
            let reply = rx
                .recv_timeout(Duration::from_secs(8))
                .expect("worker replied");
            let Reply::Ready(_, value) = reply else {
                panic!("reference changed during test")
            };
            assert_eq!(value, expected);
            assert!(app.playing);
            assert_eq!(app.stacks, before);
            assert_eq!(app.history.revision(), rev);
            app.review.manifold.invalidate();
        }
    }

    #[test]
    fn comparison_withheld_or_empty_has_no_jump() {
        let mut v = sample();
        for state in ["pending", "unsupported", "unavailable"] {
            v["state"] = json!(state);
            assert!(interval(&v).is_none());
        }
        v["state"] = json!("partial");
        assert!(interval(&v).is_some());
        v["windows"]["valid"] = json!(0);
        assert!(interval(&v).is_none());
    }

    #[test]
    fn missing_values_with_reference_ranges_are_not_within_range() {
        let ctx = egui::Context::default();
        for expert in [false, true] {
            let v = json!({"fixed_metrics":{"axes":[
                {"id":"ldlj_mean","state":"missing","raw":null,"range":[1,2]}
            ]}});
            let mut out = ctx.run_ui(Default::default(), |ui| show_conditions(ui, &v, expert));
            out.textures_delta.clear();
            let has = |label: &str| out.shapes.iter().any(|s|
                matches!(&s.shape, egui::Shape::Text(x) if x.galley.text().contains(label)));
            assert!(has(t("비교 자료가 부족합니다", "Insufficient matching reference")));
            assert!(!has(t("범위 안입니다", "within range")));
        }
    }

    #[test]
    fn comparison_details_separate_global_and_interval_explanations() {
        let ctx = egui::Context::default();
        for expert in [false, true] {
            for above in [false, true] {
                let mut v = sample();
                v["m4"]["above_reference"] = json!(above);
                v["fixed_metrics"] =
                    json!({"axes":[{"id":"knee_rom_max","state":"low","raw":1.2,"range":[2,4]}]});
                v["auxiliary_activity"] = json!({"share_pct":21.5,"reference_pct":[10,25]});
                let mut out = ctx.run_ui(Default::default(), |ui| show_advisory(ui, &v, expert));
                out.textures_delta.clear();
                let text = out
                    .shapes
                    .iter()
                    .filter_map(|s| match &s.shape {
                        egui::Shape::Text(x) => Some(x.galley.text()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join(" ");
                assert_eq!(
                    text.contains(t("손 움직임의 매끄러움", "Hand smoothness")),
                    above
                );
                assert!(text.contains("21.5%") && text.contains(t("낮음", "Low")));
                assert_eq!(text.contains("2.00–4.00"), expert);
                assert_eq!(text.contains("M2"), expert);
                assert_eq!(text.contains("duration_sensitive"), expert);
                assert!(text.contains(t("반복 횟수", "Match repetitions")));
            }
        }
    }
}
