//! GUI panels for Motion Quality Auto-Corrections (W00~W03 + 10 bone-based procedural tools).
//!
//! Follows `AGENTS.md`:
//! - Plain-Korean tooltips on every control (`.on_hover_text` and `.on_disabled_hover_text`).
//! - Aligned 3-column `grid_slider` (label | slider + number-only box | unit), clamping on `Edits`/`Never`.
//! - Seconds stored internally while showing current-FPS frame counts alongside.
//! - Non-closing `sticky_combo` dropdowns, `horizontal_wrapped` + `name_tail` for long names.
//! - Simple mode exposes quick preview/apply + global toggle; Expert mode exposes every parameter.

use anim_core::motion_quality::{
    ActiveRagdollConfig, BalanceConfig, BreathingConfig, HitReactionConfig, LookAtConfig,
    MotionFilterConfig, MotionWarpConfig, OrientationWarpConfig, ProceduralLeanConfig, QualityOp,
    SlopeWarpConfig, StrideConfig, TransitionConfig, WeaponGripConfig,
};
use anim_core::{AttachedProp, LayerStack, Skeleton};
use eframe::egui;

use crate::lang::{frames, grid_slider, name_tail, sticky_combo, t};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QualityTab {
    Transition,
    Locomotion,
    Combat,
    Natural,
    Diagnose,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MotionQualityUiAction {
    Preview(QualityOp),
    Apply(QualityOp),
    CancelPreview,
    ToggleAll(bool),
    ClearAll,
    EvaluateW00,
}

#[derive(Debug, Clone)]
pub struct UiGripWindow {
    pub start_s: f64,
    pub end_s: f64,
    pub blend_s: f64,
    pub use_local_pts: bool,
    pub start_xyz: [f32; 3],
    pub end_xyz: [f32; 3],
}

impl Default for UiGripWindow {
    fn default() -> Self {
        Self {
            start_s: 0.0,
            end_s: 1.0,
            blend_s: 0.06,
            use_local_pts: false,
            start_xyz: [0.0, -0.15, 0.0],
            end_xyz: [0.0, -0.15, 0.0],
        }
    }
}

pub struct MotionQualityUiState {
    pub tab: QualityTab,
    pub selected_op: QualityOp,
    pub use_selected_bones: bool,
    pub transition: TransitionConfig,
    pub transition_use_protected: bool,
    pub transition_prot_start_s: f64,
    pub transition_prot_end_s: f64,
    pub stride: StrideConfig,
    pub stride_use_manual_contact: bool,
    pub stride_manual_foot: Option<usize>,
    pub stride_manual_pivot: Option<usize>,
    pub stride_manual_start_s: f64,
    pub stride_manual_end_s: f64,
    pub orientation: OrientationWarpConfig,
    pub slope: SlopeWarpConfig,
    pub grip: WeaponGripConfig,
    pub grip_two_hand: bool,
    pub grip_windows_ui: Vec<UiGripWindow>,
    pub grip_override_primary_pt: bool,
    pub grip_prop_primary_xyz: [f32; 3],
    pub motion_warp: MotionWarpConfig,
    pub motion_warp_use_yaw: bool,
    pub motion_warp_yaw_deg: f32,
    pub leaning: ProceduralLeanConfig,
    pub hit_reaction: HitReactionConfig,
    pub active_ragdoll: ActiveRagdollConfig,
    pub look_at: LookAtConfig,
    pub look_at_use_world: bool,
    pub look_at_world_xyz: [f32; 3],
    pub motion_filter: MotionFilterConfig,
    pub balance: BalanceConfig,
    pub breathing: BreathingConfig,
    pub eval_boundary_s: f64,
    pub eval_check_boundary: bool,
    pub eval_fbx_mode: String,
    pub eval_fbx_anim_only: bool,
    /// Live preview stack shown in the viewport without mutating `working_pose` or the clip until Apply.
    pub preview_stack: Option<LayerStack>,
    pub preview_op: Option<QualityOp>,
    pub preview_clip_index: Option<usize>,
    pub preview_version: Option<String>,
    pub preview_report: Option<serde_json::Value>,
    pub preview_passed: bool,
    pub preview_summary: Option<String>,
    pub preview_warnings: Vec<String>,
    pub eval_summary: Option<String>,
}

impl Default for MotionQualityUiState {
    fn default() -> Self {
        Self {
            tab: QualityTab::Transition,
            selected_op: QualityOp::Transition,
            use_selected_bones: false,
            transition: TransitionConfig::default(),
            transition_use_protected: false,
            transition_prot_start_s: 0.70,
            transition_prot_end_s: 0.85,
            stride: StrideConfig::default(),
            stride_use_manual_contact: false,
            stride_manual_foot: None,
            stride_manual_pivot: None,
            stride_manual_start_s: 0.1,
            stride_manual_end_s: 0.5,
            orientation: OrientationWarpConfig::default(),
            slope: SlopeWarpConfig::default(),
            grip: WeaponGripConfig::default(),
            grip_two_hand: false,
            grip_windows_ui: vec![UiGripWindow::default()],
            grip_override_primary_pt: false,
            grip_prop_primary_xyz: [0.0, 0.0, 0.0],
            motion_warp: MotionWarpConfig::default(),
            motion_warp_use_yaw: false,
            motion_warp_yaw_deg: 0.0,
            leaning: ProceduralLeanConfig::default(),
            hit_reaction: HitReactionConfig::default(),
            active_ragdoll: ActiveRagdollConfig::default(),
            look_at: LookAtConfig::default(),
            look_at_use_world: false,
            look_at_world_xyz: [0.0, 1.5, 2.0],
            motion_filter: MotionFilterConfig::default(),
            balance: BalanceConfig::default(),
            breathing: BreathingConfig::default(),
            eval_boundary_s: 0.5,
            eval_check_boundary: false,
            eval_fbx_mode: "none".to_string(),
            eval_fbx_anim_only: false,
            preview_stack: None,
            preview_op: None,
            preview_clip_index: None,
            preview_version: None,
            preview_report: None,
            preview_passed: true,
            preview_summary: None,
            preview_warnings: Vec::new(),
            eval_summary: None,
        }
    }
}

impl MotionQualityUiState {
    pub fn clear_preview(&mut self) {
        self.preview_stack = None;
        self.preview_op = None;
        self.preview_clip_index = None;
        self.preview_version = None;
        self.preview_report = None;
        self.preview_passed = true;
        self.preview_summary = None;
        self.preview_warnings.clear();
    }

    pub fn has_preview(&self) -> bool {
        self.preview_stack.is_some()
    }
}

fn hit_region_label(id: &str) -> &'static str {
    match id {
        "shoulder_r" => t("오른어깨", "Right Shoulder"),
        "shoulder_l" => t("왼어깨", "Left Shoulder"),
        "chest" => t("가슴", "Chest"),
        "head" => t("머리", "Head"),
        "pelvis" => t("골반", "Pelvis"),
        _ => t("사용자 지정", "Custom"),
    }
}

fn fbx_mode_label(id: &str) -> &'static str {
    match id {
        "none" => t("건너뜀", "Skip"),
        "unreal" => "Unreal FBX",
        "unity" => "Unity FBX",
        "both" => t("둘 다 (Unreal + Unity)", "Both (Unreal + Unity)"),
        _ => t("건너뜀", "Skip"),
    }
}

fn time_label(base: &str, secs: f64, fps: f64) -> String {
    format!("{base} [{}]", frames(secs, fps))
}

fn draw_action_bar(
    ui: &mut egui::Ui,
    state: &MotionQualityUiState,
    op: QualityOp,
    has_clip: bool,
    quality_layers: &[(String, bool, f32)],
) -> Option<MotionQualityUiAction> {
    let mut action = None;
    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui| {
        if ui
            .add_enabled(has_clip, egui::Button::new(t("미리보기", "Preview")))
            .on_hover_text(t(
                "원본 클립을 건드리지 않고 결과와 전후 수치를 화면에 미리 보여 줍니다.",
                "Preview the result and before/after metrics without modifying the clip.",
            ))
            .on_disabled_hover_text(t("먼저 모델과 동작 클립을 여세요.", "Open a model and clip first."))
            .clicked()
        {
            action = Some(MotionQualityUiAction::Preview(op));
        }
        let can_apply = has_clip && (!state.has_preview() || state.preview_passed);
        let apply_disabled_tip = if !has_clip {
            t("먼저 모델과 동작 클립을 여세요.", "Open a model and clip first.")
        } else {
            t(
                "미리보기 품질 기준에 미달해 적용할 수 없습니다. 경고 원인을 고친 뒤 다시 미리보기하세요.",
                "Preview failed quality checks and cannot be applied. Fix the reported issue and preview again.",
            )
        };
        if ui
            .add_enabled(can_apply, egui::Button::new(t("레이어로 적용", "Apply to layer")))
            .on_hover_text(t(
                "전용 보정 레이어 하나에 결과를 기록합니다. 원본 키는 그대로 남고 Ctrl+Z 한 번으로 되돌립니다.",
                "Write the result to one dedicated polish layer. Original keys stay untouched and Ctrl+Z undoes in one step.",
            ))
            .on_disabled_hover_text(apply_disabled_tip)
            .clicked()
        {
            action = Some(MotionQualityUiAction::Apply(op));
        }
        if state.has_preview() {
            if ui
                .button(t("미리보기 취소", "Cancel preview"))
                .on_hover_text(t(
                    "미리보기를 닫고 원래 클립 화면으로 돌아갑니다.",
                    "Discard the preview and show the original clip.",
                ))
                .clicked()
            {
                action = Some(MotionQualityUiAction::CancelPreview);
            }
        }
    });

    if !quality_layers.is_empty() {
        let any_on = quality_layers.iter().any(|(_, on, _)| *on);
        ui.horizontal_wrapped(|ui| {
            let toggle_lbl = if any_on {
                t("보정 레이어 전체 끄기", "Mute all polish layers")
            } else {
                t("보정 레이어 다시 켜기", "Unmute all polish layers")
            };
            if ui
                .add_enabled(has_clip, egui::Button::new(toggle_lbl).small())
                .on_hover_text(t(
                    "동작 품질 자동 보정으로 만든 레이어만 잠시 끄거나 다시 켜서 원본과 비교합니다. 직접 만든 레이어와 자동 보정 레이어는 건드리지 않습니다.",
                    "Temporarily mute or unmute only the Quality polish layers to compare against the original.",
                ))
                .on_disabled_hover_text(t("열린 클립이 없습니다.", "No active clip."))
                .clicked()
            {
                action = Some(MotionQualityUiAction::ToggleAll(!any_on));
            }
            if ui
                .add_enabled(has_clip, egui::Button::new(t("보정 레이어 지우기", "Clear polish")).small())
                .on_hover_text(t(
                    "이 클립의 Quality 보정 레이어를 모두 지웁니다. Ctrl+Z로 되돌릴 수 있습니다.",
                    "Remove all Quality polish layers from this clip. Undoable with Ctrl+Z.",
                ))
                .on_disabled_hover_text(t("열린 클립이 없습니다.", "No active clip."))
                .clicked()
            {
                action = Some(MotionQualityUiAction::ClearAll);
            }
        });
    }

    if let Some(summary) = &state.preview_summary {
        ui.add_space(3.0);
        egui::Frame::new()
            .fill(ui.visuals().extreme_bg_color)
            .corner_radius(4.0)
            .inner_margin(6.0)
            .show(ui, |ui| {
                ui.small(summary);
                for w in &state.preview_warnings {
                    ui.colored_label(egui::Color32::from_rgb(245, 190, 80), format!("! {w}"));
                }
            });
    }
    action
}

/// Simple-mode quick polish block inside Card 2 ("2. 움직임 다듬기").
pub fn draw_simple_quality_section(
    ui: &mut egui::Ui,
    state: &mut MotionQualityUiState,
    has_clip: bool,
    fps: f64,
    play_time: f64,
    duration: f64,
    quality_layers: &[(String, bool, f32)],
) -> Option<MotionQualityUiAction> {
    ui.separator();
    ui.strong(t("동작 품질 자동 보정", "Motion quality polish"))
        .on_hover_text(t(
            "원본 키를 건드리지 않고 별도 레이어에서 동작 연결, 발 보폭, 무기 파지, 기울기, 시선, 떨림, 호흡 등을 다듬습니다.",
            "Refine transitions, stride, weapon grip, leaning, look-at, noise, balance and breathing on separate non-destructive layers.",
        ));

    let cur_label = if crate::lang::is_english() {
        state.selected_op.label_en()
    } else {
        state.selected_op.label_ko()
    };
    sticky_combo("simple_quality_op_cb", cur_label, 210.0)
        .show_ui(ui, |ui| {
            for op in [
                QualityOp::Transition,
                QualityOp::Stride,
                QualityOp::Grip,
                QualityOp::MotionWarp,
                QualityOp::OrientationWarp,
                QualityOp::SlopeWarp,
                QualityOp::Leaning,
                QualityOp::HitReaction,
                QualityOp::ActiveRagdoll,
                QualityOp::LookAt,
                QualityOp::MotionFilter,
                QualityOp::Balance,
                QualityOp::Breathing,
            ] {
                let lbl = if crate::lang::is_english() { op.label_en() } else { op.label_ko() };
                if ui
                    .selectable_value(&mut state.selected_op, op, lbl)
                    .on_hover_text(op_tooltip(op))
                    .clicked()
                {
                    state.clear_preview();
                }
            }
        })
        .response
        .on_hover_text(t("적용할 자동 보정 종류를 고릅니다.", "Choose which auto-polish operation to run."));

    // Show the single most essential control for the chosen operation in Simple mode.
    let dur = duration.max(0.05);
    egui::Grid::new("simple_quality_param_grid")
        .num_columns(3)
        .spacing([6.0, 3.0])
        .show(ui, |ui| match state.selected_op {
            QualityOp::Transition => {
                grid_slider(
                    ui,
                    &time_label(t("연결 시각", "Boundary"), state.transition.boundary_s, fps),
                    &mut state.transition.boundary_s,
                    0.0..=dur,
                    egui::SliderClamping::Edits,
                    Some(2),
                    false,
                    "s",
                    t("두 동작이 이어지는 경계 시각입니다.", "Transition boundary time in seconds."),
                );
                grid_slider(
                    ui,
                    &time_label(t("감쇠 길이", "Decay"), state.transition.decay_s, fps),
                    &mut state.transition.decay_s,
                    0.0..=1.0,
                    egui::SliderClamping::Edits,
                    Some(2),
                    false,
                    "s",
                    t("끊긴 속도를 부드럽게 줄이는 시간입니다.", "Duration over which the transition discontinuity decays."),
                );
            }
            QualityOp::Stride => {
                grid_slider(
                    ui,
                    t("보폭 비율", "Stride ratio"),
                    &mut state.stride.stride_ratio,
                    0.5..=1.5,
                    egui::SliderClamping::Edits,
                    Some(2),
                    false,
                    "x",
                    t("1보다 크면 보폭을 넓히고 작으면 좁히면서 땅에 닿은 발은 고정합니다.", "Scale swing stride while keeping planted feet locked."),
                );
            }
            QualityOp::Grip => {
                grid_slider(
                    ui,
                    t("무기 무게", "Mass"),
                    &mut state.grip.inertia.mass_kg,
                    0.2..=20.0,
                    egui::SliderClamping::Edits,
                    Some(1),
                    false,
                    "kg",
                    t("무기가 무거울수록 손보다 늦게 따라오고 여운이 커집니다.", "Heavier weapons lag more and carry stronger follow-through."),
                );
            }
            QualityOp::MotionWarp => {
                grid_slider(
                    ui,
                    t("목표 앞뒤(Z)", "Target Z"),
                    &mut state.motion_warp.target_pos[2],
                    -5.0..=5.0,
                    egui::SliderClamping::Never,
                    Some(2),
                    false,
                    "m",
                    t("동작 끝 시점에 캐릭터가 도착할 앞뒤 위치입니다.", "Forward target position at the end of the warp window."),
                );
            }
            QualityOp::OrientationWarp => {
                grid_slider(
                    ui,
                    t("하체 방향", "Lower yaw"),
                    &mut state.orientation.yaw_deg,
                    -60.0..=60.0,
                    egui::SliderClamping::Edits,
                    Some(1),
                    false,
                    "°",
                    t("골반과 다리를 걷는 방향쪽으로 돌리고 상체·시선은 정면을 유지합니다.", "Turn lower body toward travel direction while keeping upper body facing forward."),
                );
            }
            QualityOp::SlopeWarp => {
                grid_slider(
                    ui,
                    t("경사 각도", "Slope"),
                    &mut state.slope.slope_deg,
                    -40.0..=40.0,
                    egui::SliderClamping::Edits,
                    Some(1),
                    false,
                    "°",
                    t("양수면 오르막, 음수면 내리막에 맞춰 골반과 다리·발목을 조절합니다.", "Adapt pelvis height, legs, and ankles to uphill (+) or downhill (-) terrain."),
                );
            }
            QualityOp::Leaning => {
                grid_slider(
                    ui,
                    t("최대 기울기", "Max lean"),
                    &mut state.leaning.max_lean_deg,
                    0.0..=45.0,
                    egui::SliderClamping::Edits,
                    Some(1),
                    false,
                    "°",
                    t("가감속과 회전 때 몸이 기울어지는 최대 각도입니다.", "Maximum forward/bank lean angle during acceleration and turns."),
                );
            }
            QualityOp::HitReaction => {
                grid_slider(
                    ui,
                    &time_label(t("피격 시각", "Hit time"), state.hit_reaction.hit_time_s, fps),
                    &mut state.hit_reaction.hit_time_s,
                    0.0..=dur,
                    egui::SliderClamping::Edits,
                    Some(2),
                    false,
                    "s",
                    t("충격이 들어오는 순간입니다.", "Time when the hit impulse lands."),
                );
                grid_slider(
                    ui,
                    t("반동 세기", "Strength"),
                    &mut state.hit_reaction.strength,
                    0.1..=2.5,
                    egui::SliderClamping::Edits,
                    Some(2),
                    false,
                    "x",
                    t("클수록 맞은 부위가 더 크게 젖혀졌다가 돌아옵니다.", "Strength of the recoil before damped recovery."),
                );
            }
            QualityOp::ActiveRagdoll => {
                grid_slider(
                    ui,
                    t("근력 유지", "Muscle"),
                    &mut state.active_ragdoll.muscle_strength,
                    0.05..=1.0,
                    egui::SliderClamping::Edits,
                    Some(2),
                    false,
                    "",
                    t("1에 가까울수록 원본 자세를 강하게 버티고, 0에 가까울수록 힘없이 출렁입니다.", "Higher values hold the target animation more firmly against gravity and impulses."),
                );
            }
            QualityOp::LookAt => {
                grid_slider(
                    ui,
                    t("시선 좌우", "Aim yaw"),
                    &mut state.look_at.aim_yaw_deg,
                    -80.0..=80.0,
                    egui::SliderClamping::Edits,
                    Some(1),
                    false,
                    "°",
                    t("상체·목·머리·눈이 나눠서 바라볼 좌우 각도입니다.", "Horizontal look/aim angle distributed across spine, neck, head, and eyes."),
                );
            }
            QualityOp::MotionFilter => {
                grid_slider(
                    ui,
                    t("떨림 차단", "Min cutoff"),
                    &mut state.motion_filter.min_cutoff_hz,
                    0.3..=12.0,
                    egui::SliderClamping::Edits,
                    Some(2),
                    false,
                    "Hz",
                    t("낮출수록 가만히 있을 때 떨림이 더 매끄럽게 사라집니다. 빠른 타격 속도는 유지됩니다.", "Lower values smooth slow jitter more strongly while preserving fast strikes."),
                );
            }
            QualityOp::Balance => {
                grid_slider(
                    ui,
                    t("균형 세기", "Strength"),
                    &mut state.balance.strength,
                    0.0..=1.0,
                    egui::SliderClamping::Edits,
                    Some(2),
                    false,
                    "",
                    t("디딘 발 사이로 무게중심을 얼마나 당겨 안정시킬지 정합니다.", "How strongly to shift the center of mass into the planted-feet support polygon."),
                );
            }
            QualityOp::Breathing => {
                grid_slider(
                    ui,
                    t("분당 호흡", "Rate"),
                    &mut state.breathing.breaths_per_min,
                    4.0..=40.0,
                    egui::SliderClamping::Edits,
                    Some(1),
                    false,
                    t("회/분", "bpm"),
                    t("1분에 숨을 몇 번 쉴지 정합니다. 반복 클립이면 자동으로 정수로 맞춥니다.", "Breaths per minute; auto-quantized to whole cycles when looping."),
                );
            }
        });

    if state.selected_op == QualityOp::Transition && has_clip {
        if ui
            .button(t("현재 재생 시각을 경계로", "Use current play time"))
            .on_hover_text(t(
                "타임라인의 현재 재생 위치를 전환 경계 시각으로 채웁니다.",
                "Set the transition boundary to the current playhead time.",
            ))
            .clicked()
        {
            state.transition.boundary_s = play_time;
        }
    }

    draw_action_bar(ui, state, state.selected_op, has_clip, quality_layers)
}

/// Expert-mode full panel inside the "다듬기" tab (`Feature::MotionQuality`).
#[allow(clippy::too_many_arguments)]
pub fn draw_expert_quality_panel(
    ui: &mut egui::Ui,
    state: &mut MotionQualityUiState,
    skeleton: Option<&Skeleton>,
    props: &[AttachedProp],
    has_clip: bool,
    fps: f64,
    play_time: f64,
    duration: f64,
    selected_bones: &[usize],
    quality_layers: &[(String, bool, f32)],
) -> Option<MotionQualityUiAction> {
    let mut action = None;
    let prev_tab = state.tab;
    let prev_op = state.selected_op;
    let header = ui.collapsing(t("동작 품질 자동 보정 (W00~W03 + 10종)", "Motion Quality Polish (W00-W03 + 10)"), |ui| {
        ui.horizontal_wrapped(|ui| {
            for (tab, label, tip) in [
                (
                    QualityTab::Transition,
                    t("1. 연결", "1. Transition"),
                    t("클립이 바뀌거나 끊기는 지점의 속도를 자연스럽게 이어 줍니다(Inertialization).", "Smooth pose and velocity jumps across transition boundaries."),
                ),
                (
                    QualityTab::Locomotion,
                    t("2. 이동·지면", "2. Locomotion"),
                    t("발 미끄러짐을 막으면서 보폭·이동 방향·경사면에 다리를 맞춥니다.", "Stride, orientation, and slope warping with contact-preserving foot lock."),
                ),
                (
                    QualityTab::Combat,
                    t("3. 무기·전투", "3. Combat"),
                    t("무기 관성+양손 파지 복원, 목표 위치 맞춤, 피격 반동, 액티브 래그돌을 다룹니다.", "Weapon inertia & dual-hand grip, motion warping, hit reaction, and active ragdoll."),
                ),
                (
                    QualityTab::Natural,
                    t("4. 자연스러움", "4. Natural"),
                    t("가감속 기울기, 시선·조준, 속도 맞춤 떨림 제거, 무게중심 균형, 독립 호흡을 다룹니다.", "Leaning, look-at/aim offset, One-Euro filtering, CoM balance, and breathing."),
                ),
                (
                    QualityTab::Diagnose,
                    t("5. 품질 측정", "5. Measure (W00)"),
                    t("전환 속도 차이, 발 밀림, 파지 오차, 균형 이탈과 FBX 왕복 전달 오차를 잽니다.", "Measure transition discontinuity, foot slide, grip error, balance, and FBX round-trip."),
                ),
            ] {
                ui.selectable_value(&mut state.tab, tab, label).on_hover_text(tip);
            }
        });
        ui.separator();

        let dur = duration.max(0.05);
        match state.tab {
            QualityTab::Transition => {
                state.selected_op = QualityOp::Transition;
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add_enabled(has_clip, egui::Button::new(t("현재 시각을 경계로", "Set boundary = now")).small())
                        .on_hover_text(t("지금 재생 막대가 있는 시각을 전환 경계로 넣습니다.", "Copy current playhead time to boundary."))
                        .on_disabled_hover_text(t("열린 클립이 없습니다.", "No active clip."))
                        .clicked()
                    {
                        state.transition.boundary_s = play_time;
                    }
                    ui.checkbox(&mut state.use_selected_bones, t("선택한 본만", "Selected bones only"))
                        .on_hover_text(t("켜면 고른 본에만 전환 관성을 적용합니다(좌우 대칭이 켜져 있으면 반대쪽 본도 포함).", "Limit inertialization to selected bones (includes mirror bones when symmetry is on)."));
                });
                egui::Grid::new("mq_trans_grid").num_columns(3).spacing([6.0, 3.0]).show(ui, |ui| {
                    grid_slider(ui, &time_label(t("경계 시각", "Boundary"), state.transition.boundary_s, fps), &mut state.transition.boundary_s, 0.0..=dur, egui::SliderClamping::Edits, Some(3), false, "s", t("전환이 일어나는 시각입니다.", "Boundary timestamp where the transition occurs."));
                    grid_slider(ui, &time_label(t("감쇠 시간", "Decay"), state.transition.decay_s, fps), &mut state.transition.decay_s, 0.0..=2.0, egui::SliderClamping::Edits, Some(3), false, "s", t("자세와 속도 차이를 부드럽게 줄이는 길이입니다. 0이면 변경하지 않습니다.", "Decay duration in seconds (0 = exact no-op)."));
                    grid_slider(ui, t("바닥 높이", "Floor Y"), &mut state.transition.floor_y, -2.0..=2.0, egui::SliderClamping::Never, Some(2), false, "m", t("접지 발을 찾을 기준 바닥 높이입니다.", "Floor height used when protecting planted feet."));
                });
                ui.horizontal_wrapped(|ui| {
                    ui.checkbox(&mut state.transition.velocity_match, t("속도 연결", "Velocity match"))
                        .on_hover_text(t("자세뿐 아니라 경계 앞뒤의 회전 속도 차이도 함께 이어 줍니다.", "Match angular velocity across the boundary in addition to pose offsets."));
                    ui.checkbox(&mut state.transition.no_overshoot, t("반동 막기", "No overshoot"))
                        .on_hover_text(t("감쇠가 끝날 때 반대쪽으로 튀는 반동(오버슈트)을 막습니다.", "Prevent overshoot bounce during decay."));
                    ui.checkbox(&mut state.transition.preserve_contacts, t("접지 발 보호", "Protect feet"))
                        .on_hover_text(t("땅에 디딘 발과 다리는 건드리지 않아 발 미끄러짐을 막습니다.", "Skip planted leg bones so floor contacts remain locked."));
                    ui.checkbox(&mut state.transition.include_root, t("루트 포함", "Include root"))
                        .on_hover_text(t("끄면 루트 이동 경로를 그대로 보존합니다.", "Keep off to preserve root motion trajectories."));
                    ui.checkbox(&mut state.transition_use_protected, t("보호 구간 지정", "Protected range"))
                        .on_hover_text(t("타격 창이나 의도된 급정지 구간을 지정하면 해당 구간은 한 프레임도 바꾸지 않습니다.", "Protect a hit window or intentional sudden stop so poses inside it remain untouched."));
                });
                if state.transition_use_protected {
                    egui::Grid::new("mq_trans_prot_grid").num_columns(3).spacing([6.0, 3.0]).show(ui, |ui| {
                        grid_slider(ui, &time_label(t("보호 시작", "Protect start"), state.transition_prot_start_s, fps), &mut state.transition_prot_start_s, 0.0..=dur, egui::SliderClamping::Edits, Some(3), false, "s", t("보호 구간의 시작 시각입니다.", "Start of protected time window."));
                        grid_slider(ui, &time_label(t("보호 끝", "Protect end"), state.transition_prot_end_s, fps), &mut state.transition_prot_end_s, 0.0..=dur, egui::SliderClamping::Edits, Some(3), false, "s", t("보호 구간의 끝 시각입니다.", "End of protected time window."));
                    });
                }
                action = draw_action_bar(ui, state, QualityOp::Transition, has_clip, quality_layers);
            }
            QualityTab::Locomotion => {
                if !matches!(state.selected_op, QualityOp::Stride | QualityOp::OrientationWarp | QualityOp::SlopeWarp) {
                    state.selected_op = QualityOp::Stride;
                }
                ui.horizontal_wrapped(|ui| {
                    ui.selectable_value(&mut state.selected_op, QualityOp::Stride, t("보폭·발 고정", "Stride & Plant"))
                        .on_hover_text(op_tooltip(QualityOp::Stride));
                    ui.selectable_value(&mut state.selected_op, QualityOp::OrientationWarp, t("방향 회전", "Orientation"))
                        .on_hover_text(op_tooltip(QualityOp::OrientationWarp));
                    ui.selectable_value(&mut state.selected_op, QualityOp::SlopeWarp, t("경사면", "Slope"))
                        .on_hover_text(op_tooltip(QualityOp::SlopeWarp));
                });
                match state.selected_op {
                    QualityOp::Stride => {
                        egui::Grid::new("mq_stride_grid").num_columns(3).spacing([6.0, 3.0]).show(ui, |ui| {
                            grid_slider(ui, t("보폭 비율", "Stride ratio"), &mut state.stride.stride_ratio, 0.4..=1.6, egui::SliderClamping::Edits, Some(2), false, "x", t("유각기 발이 뻗는 거리를 조절합니다. 다리 한계를 넘으면 자동으로 안전하게 줄입니다.", "Scale swing stride length; auto-clamped to leg reach."));
                            grid_slider(ui, &time_label(t("경계 이음", "Edge blend"), state.stride.blend_s, fps), &mut state.stride.blend_s, 0.0..=0.4, egui::SliderClamping::Edits, Some(2), false, "s", t("발이 땅에 닿고 떨어질 때 부드럽게 이어지는 시간입니다.", "Smooth blend time at stance/swing edges."));
                            grid_slider(ui, t("바닥 높이", "Floor Y"), &mut state.stride.contact.floor_y, -2.0..=2.0, egui::SliderClamping::Never, Some(2), false, "m", t("지면 높이입니다.", "Ground plane Y height."));
                            grid_slider(ui, t("접지 진입 높이", "Enter height"), &mut state.stride.contact.enter_height_m, 0.01..=0.25, egui::SliderClamping::Edits, Some(3), false, "m", t("발이 이 높이 아래로 내려오면 접지 시작으로 봅니다.", "Height threshold to enter foot stance."));
                            grid_slider(ui, t("접지 해제 높이", "Exit height"), &mut state.stride.contact.exit_height_m, 0.01..=0.35, egui::SliderClamping::Edits, Some(3), false, "m", t("발이 이 높이 위로 올라가면 접지 해제로 봅니다.", "Height threshold to exit foot stance."));
                            grid_slider(ui, t("진입 속도", "Enter speed"), &mut state.stride.contact.enter_speed_mps, 0.05..=2.0, egui::SliderClamping::Edits, Some(2), false, "m/s", t("발의 수평 속도가 이 아래면 디딘 것으로 봅니다.", "Horizontal speed threshold to enter stance."));
                            grid_slider(ui, t("해제 속도", "Exit speed"), &mut state.stride.contact.exit_speed_mps, 0.05..=2.5, egui::SliderClamping::Edits, Some(2), false, "m/s", t("발의 수평 속도가 이 위면 뗀 것으로 봅니다.", "Horizontal speed threshold to exit stance."));
                            if state.stride.in_place {
                                grid_slider(ui, t("가상 지면 Z", "Virtual vel Z"), &mut state.stride.contact.virtual_ground_vel_mps[2], -8.0..=8.0, egui::SliderClamping::Never, Some(2), false, "m/s", t("제자리 보행에서 게임 캐릭터가 앞으로 가는 속도입니다.", "Forward game velocity for in-place locomotion clips."));
                            }
                        });
                        ui.horizontal_wrapped(|ui| {
                            ui.checkbox(&mut state.stride.in_place, t("제자리 보행 (가상 지면 속도 사용)", "In-place clip (use virtual ground speed)"))
                                .on_hover_text(t("루트가 제자리에 있는 걷기/달리기라면 켜고 가상 지면 속도를 넣으세요.", "Enable for in-place walk/run clips and set virtual ground speed."));
                            ui.checkbox(&mut state.stride_use_manual_contact, t("수동 접지·피벗 지정", "Manual foot contact & pivot"))
                                .on_hover_text(t("자동 판정 대신 특정 발의 접지 구간과 회전 축(발끝/뒤꿈치 피벗 본)을 직접 지정합니다.", "Override automatic detection for one foot with an explicit stance range and optional toe/heel pivot bone."));
                        });
                        if state.stride_use_manual_contact {
                            if let Some(skel) = skeleton {
                                let foot_label = state
                                    .stride_manual_foot
                                    .and_then(|b| skel.bones.get(b))
                                    .map(|b| name_tail(&b.name, 20))
                                    .unwrap_or_else(|| t("발 본 선택", "Select foot bone").to_string());
                                let pivot_label = state
                                    .stride_manual_pivot
                                    .and_then(|b| skel.bones.get(b))
                                    .map(|b| name_tail(&b.name, 20))
                                    .unwrap_or_else(|| t("없음(발목 기준)", "None (ankle)").to_string());
                                ui.horizontal_wrapped(|ui| {
                                    sticky_combo("mq_stride_foot_cb", &foot_label, 145.0)
                                        .show_ui(ui, |ui| {
                                            for (bi, bone) in skel.bones.iter().enumerate() {
                                                ui.selectable_value(&mut state.stride_manual_foot, Some(bi), name_tail(&bone.name, 24))
                                                    .on_hover_text(format!(
                                                        "{}\n{}",
                                                        bone.name,
                                                        t(
                                                            "이 본을 수동 접지 기준으로 삼아 지정한 구간 동안 땅에 고정합니다.",
                                                            "Use this foot bone as the manual ground-lock contact during the stance window.",
                                                        )
                                                    ));
                                            }
                                        })
                                        .response
                                        .on_hover_text(t("수동 접지를 적용할 발 본을 고릅니다.", "Select the foot bone for manual stance locking."));
                                    sticky_combo("mq_stride_pivot_cb", &pivot_label, 145.0)
                                        .show_ui(ui, |ui| {
                                            ui.selectable_value(&mut state.stride_manual_pivot, None, t("없음(발목 기준)", "None (ankle)"))
                                                .on_hover_text(t("발목 본 자체를 지면에 고정합니다.", "Lock ankle bone directly to floor."));
                                            for (bi, bone) in skel.bones.iter().enumerate() {
                                                ui.selectable_value(&mut state.stride_manual_pivot, Some(bi), name_tail(&bone.name, 24))
                                                    .on_hover_text(format!(
                                                        "{}\n{}",
                                                        bone.name,
                                                        t(
                                                            "이 본을 지면에 닿는 회전 축(피벗)으로 삼아 발을 굴릴 때도 접지점이 미끄러지지 않게 합니다.",
                                                            "Use this bone as the ground pivot axis so the contact point does not slide while rolling the foot.",
                                                        )
                                                    ));
                                            }
                                        })
                                        .response
                                        .on_hover_text(t("발끝·뒤꿈치 등 지면에 닿는 회전 축(피벗) 본을 고릅니다.", "Optional toe/heel pivot bone anchored to the ground."));
                                });
                            }
                            egui::Grid::new("mq_stride_man_grid").num_columns(3).spacing([6.0, 3.0]).show(ui, |ui| {
                                grid_slider(ui, &time_label(t("접지 시작", "Stance start"), state.stride_manual_start_s, fps), &mut state.stride_manual_start_s, 0.0..=dur, egui::SliderClamping::Edits, Some(3), false, "s", t("발이 땅에 닿기 시작하는 시각입니다.", "Manual stance start time."));
                                grid_slider(ui, &time_label(t("접지 끝", "Stance end"), state.stride_manual_end_s, fps), &mut state.stride_manual_end_s, 0.0..=dur, egui::SliderClamping::Edits, Some(3), false, "s", t("발이 땅에서 떨어지는 시각입니다.", "Manual stance end time."));
                            });
                        }
                    }
                    QualityOp::OrientationWarp => {
                        egui::Grid::new("mq_orient_grid").num_columns(3).spacing([6.0, 3.0]).show(ui, |ui| {
                            grid_slider(ui, t("하체 회전각", "Lower yaw"), &mut state.orientation.yaw_deg, -65.0..=65.0, egui::SliderClamping::Edits, Some(1), false, "°", t("골반과 하체를 진행 방향으로 돌리는 각도입니다(옆걸음 20~35° 권장).", "Yaw angle turning lower body toward locomotion direction."));
                            grid_slider(ui, t("골반 비중", "Pelvis wt"), &mut state.orientation.pelvis_weight, 0.0..=1.0, egui::SliderClamping::Edits, Some(2), false, "", t("골반에 적용할 회전 비율입니다.", "Fraction of yaw applied to pelvis."));
                            grid_slider(ui, t("척추 역회전", "Spine counter"), &mut state.orientation.spine_counter_weight, 0.0..=1.0, egui::SliderClamping::Edits, Some(2), false, "", t("상체가 정면을 유지하도록 척추를 반대로 돌리는 비율입니다.", "Fraction counter-rotated on spine to keep chest forward."));
                            grid_slider(ui, t("머리 역회전", "Head counter"), &mut state.orientation.head_counter_weight, 0.0..=1.0, egui::SliderClamping::Edits, Some(2), false, "", t("시선이 정면 표적을 유지하도록 머리를 반대로 돌리는 비율입니다.", "Fraction counter-rotated on neck/head to hold gaze."));
                        });
                        ui.checkbox(&mut state.orientation.lock_feet, t("발 위치 유지 (IK)", "Keep feet planted (IK)"))
                            .on_hover_text(t("하체를 돌린 뒤 발이 땅에서 미끄러지지 않게 다리 IK로 다시 맞춥니다.", "Re-solve leg IK after rotating pelvis so feet stay grounded."));
                    }
                    QualityOp::SlopeWarp => {
                        egui::Grid::new("mq_slope_grid").num_columns(3).spacing([6.0, 3.0]).show(ui, |ui| {
                            grid_slider(ui, t("경사각", "Slope"), &mut state.slope.slope_deg, -45.0..=45.0, egui::SliderClamping::Edits, Some(1), false, "°", t("양수는 오르막, 음수는 내리막입니다.", "Positive = uphill, negative = downhill."));
                            grid_slider(ui, t("오르막 방향", "Slope dir"), &mut state.slope.slope_dir_deg, -180.0..=180.0, egui::SliderClamping::Edits, Some(0), false, "°", t("0°는 정면(+Z), 90°는 옆(+X)이 오르막입니다.", "World XZ azimuth of the uphill direction."));
                            grid_slider(ui, t("골반 높이 맞춤", "Pelvis adapt"), &mut state.slope.pelvis_adapt, 0.0..=1.0, egui::SliderClamping::Edits, Some(2), false, "", t("아래쪽 발이 닿도록 골반을 낮추는 비율입니다.", "How much pelvis drops to keep the downhill foot reachable."));
                            grid_slider(ui, t("발목 각도 맞춤", "Ankle align"), &mut state.slope.ankle_align, 0.0..=1.0, egui::SliderClamping::Edits, Some(2), false, "", t("발바닥이 경사면과 평행하도록 발목을 기울이는 비율입니다.", "How much ankle pitch conforms to the slope normal."));
                            grid_slider(ui, t("기준 바닥 높이", "Floor Y"), &mut state.slope.floor_y, -2.0..=2.0, egui::SliderClamping::Never, Some(2), false, "m", t("경사면이 지나는 기준 지면 높이(Y)입니다.", "Reference ground Y elevation of the slope plane."));
                        });
                    }
                    _ => {}
                }
                action = draw_action_bar(ui, state, state.selected_op, has_clip, quality_layers);
            }
            QualityTab::Combat => {
                if !matches!(state.selected_op, QualityOp::Grip | QualityOp::MotionWarp | QualityOp::HitReaction | QualityOp::ActiveRagdoll) {
                    state.selected_op = QualityOp::Grip;
                }
                ui.horizontal_wrapped(|ui| {
                    ui.selectable_value(&mut state.selected_op, QualityOp::Grip, t("무기·파지", "Weapon Grip"))
                        .on_hover_text(op_tooltip(QualityOp::Grip));
                    ui.selectable_value(&mut state.selected_op, QualityOp::MotionWarp, t("목표 워핑", "Motion Warp"))
                        .on_hover_text(op_tooltip(QualityOp::MotionWarp));
                    ui.selectable_value(&mut state.selected_op, QualityOp::HitReaction, t("피격 반동", "Hit Reaction"))
                        .on_hover_text(op_tooltip(QualityOp::HitReaction));
                    ui.selectable_value(&mut state.selected_op, QualityOp::ActiveRagdoll, t("액티브 래그돌", "Active Ragdoll"))
                        .on_hover_text(op_tooltip(QualityOp::ActiveRagdoll));
                });
                match state.selected_op {
                    QualityOp::Grip => {
                        if props.is_empty() {
                            ui.small(t("부착된 무기가 없습니다. 먼저 소품 탭에서 무기를 붙이세요.", "No attached prop. Attach a weapon in the Props tab first."));
                        } else {
                            let default_idx = skeleton
                                .and_then(|sk| {
                                    anim_core::motion_ops::pick_weapon(
                                        sk,
                                        props.iter().map(|p| (p.socket_bone, p.visible)),
                                    )
                                })
                                .unwrap_or(0);
                            let sel_idx = state.grip.prop_index.unwrap_or(default_idx).min(props.len() - 1);
                            state.grip.prop_index = Some(sel_idx);
                            sticky_combo("mq_grip_prop_cb", name_tail(&props[sel_idx].name, 22), 180.0)
                                .show_ui(ui, |ui| {
                                    for (pi, p) in props.iter().enumerate() {
                                        ui.selectable_value(&mut state.grip.prop_index, Some(pi), name_tail(&p.name, 28))
                                            .on_hover_text(format!(
                                                "{}\n{}",
                                                p.name,
                                                t(
                                                    "이 무기에만 무기 관성과 양손 파지 복원을 적용합니다. 장착한 무기가 여러 개일 때 대상을 고릅니다.",
                                                    "Apply weapon inertia and dual-hand grip restoration to this prop only.",
                                                )
                                            ));
                                    }
                                })
                                .response
                                .on_hover_text(t("관성과 파지 복원을 적용할 무기를 고릅니다.", "Select which attached weapon to process."));
                        }
                        ui.horizontal_wrapped(|ui| {
                            ui.checkbox(&mut state.grip.enable_inertia, t("무기 관성 적용", "Enable inertia"))
                                .on_hover_text(t("주손에 무기 무게·관성을 계산한 뒤 파지를 다시 맞춥니다.", "Bake primary-hand weapon inertia before restoring grip."));
                            ui.checkbox(&mut state.grip_two_hand, t("양손 파지 복원", "Restore off-hand grip"))
                                .on_hover_text(t("켜면 지정 구간에서 반대 손이 무기 손잡이를 정확히 따라가게 합니다. 한손 무기는 꺼 두세요.", "Restore off-hand IK to the handle during the grip windows. Keep off for 1-handed weapons."));
                        });
                        egui::Grid::new("mq_grip_grid").num_columns(3).spacing([6.0, 3.0]).show(ui, |ui| {
                            grid_slider(ui, t("무기 질량", "Mass"), &mut state.grip.inertia.mass_kg, 0.2..=25.0, egui::SliderClamping::Edits, Some(1), false, "kg", t("무기 무게입니다.", "Weapon mass in kg."));
                            grid_slider(ui, t("무기 길이", "Length"), &mut state.grip.inertia.weapon_length_m, 0.2..=3.5, egui::SliderClamping::Edits, Some(2), false, "m", t("손잡이에서 끝까지의 길이입니다.", "Weapon length from grip to tip."));
                            grid_slider(ui, t("최대 지연각", "Max lag"), &mut state.grip.inertia.max_lag_deg, 2.0..=60.0, egui::SliderClamping::Edits, Some(1), false, "°", t("무기가 손보다 뒤처지는 최대 각도입니다.", "Maximum lag angle in degrees."));
                        });
                        ui.horizontal_wrapped(|ui| {
                            ui.checkbox(&mut state.grip_override_primary_pt, t("주손 자루 3D 접점 지정", "Custom primary 3D grip"))
                                .on_hover_text(t("끄면 소품에 저장된 파지점을 자동 사용합니다. 켜면 무기 로컬 3D(X, Y, Z) 주손 접점을 직접 지정합니다.", "Off uses saved prop grip position; on specifies primary handle [X, Y, Z] coordinates directly."));
                            if state.grip_two_hand {
                                if ui
                                    .button(t("+ 파지 구간 추가", "+ Add grip window"))
                                    .on_hover_text(t("공격 중간에 손을 떼었다 다시 잡는 다중 파지 구간을 추가합니다.", "Add another secondary-hand grip window for release/re-grip sequences."))
                                    .clicked()
                                {
                                    state.grip_windows_ui.push(UiGripWindow::default());
                                }
                            }
                        });
                        if state.grip_override_primary_pt {
                            egui::Grid::new("mq_grip_prim_xyz").num_columns(3).spacing([6.0, 3.0]).show(ui, |ui| {
                                grid_slider(ui, t("주손 접점 X", "Primary X"), &mut state.grip_prop_primary_xyz[0], -1.0..=1.0, egui::SliderClamping::Never, Some(3), false, "m", t("무기 로컬 X축 주손 접점입니다.", "Primary hand local X handle coordinate."));
                                grid_slider(ui, t("주손 접점 Y", "Primary Y"), &mut state.grip_prop_primary_xyz[1], -1.0..=1.0, egui::SliderClamping::Never, Some(3), false, "m", t("무기 로컬 Y축 주손 접점입니다.", "Primary hand local Y handle coordinate."));
                                grid_slider(ui, t("주손 접점 Z", "Primary Z"), &mut state.grip_prop_primary_xyz[2], -1.0..=1.0, egui::SliderClamping::Never, Some(3), false, "m", t("무기 로컬 Z축 주손 접점입니다.", "Primary hand local Z handle coordinate."));
                            });
                        }
                        if state.grip_two_hand {
                            if state.grip_windows_ui.is_empty() {
                                state.grip_windows_ui.push(UiGripWindow::default());
                            }
                            let win_count = state.grip_windows_ui.len();
                            let mut remove_idx = None;
                            for (wi, w) in state.grip_windows_ui.iter_mut().enumerate() {
                                ui.horizontal_wrapped(|ui| {
                                    ui.strong(format!("{} #{}", t("파지 구간", "Grip window"), wi + 1));
                                    ui.checkbox(&mut w.use_local_pts, t("3D 이동 접점", "3D sliding grip"))
                                        .on_hover_text(t("장병기·대검에서 파지 시작과 끝의 무기 로컬 3D(X,Y,Z) 위치를 다르게 잡아 미끄러지듯 바꿔 잡습니다.", "Specify start and end local [X, Y, Z] handle coordinates for sliding/switching grip."));
                                    if win_count > 1 {
                                        if ui
                                            .small_button(t("삭제", "Remove"))
                                            .on_hover_text(t("이 파지 구간을 지웁니다.", "Remove this grip window."))
                                            .clicked()
                                        {
                                            remove_idx = Some(wi);
                                        }
                                    }
                                });
                                egui::Grid::new(("mq_grip_win_grid", wi)).num_columns(3).spacing([6.0, 3.0]).show(ui, |ui| {
                                    grid_slider(ui, &time_label(t("파지 시작", "Start"), w.start_s, fps), &mut w.start_s, 0.0..=dur, egui::SliderClamping::Edits, Some(2), false, "s", t("보조 손이 무기를 잡기 시작하는 시각입니다.", "Start of secondary hand grip window."));
                                    grid_slider(ui, &time_label(t("파지 끝", "End"), w.end_s, fps), &mut w.end_s, 0.0..=dur, egui::SliderClamping::Edits, Some(2), false, "s", t("보조 손이 무기를 놓는 시각입니다.", "End of secondary hand grip window."));
                                    grid_slider(ui, &time_label(t("이음 시간", "Blend"), w.blend_s, fps), &mut w.blend_s, 0.0..=0.5, egui::SliderClamping::Edits, Some(2), false, "s", t("파지 시작과 끝에서 보조 손이 부드럽게 붙고 떨어지는 시간입니다.", "Smooth attach/release blend duration."));
                                    if w.use_local_pts {
                                        grid_slider(ui, t("시작 X", "Start X"), &mut w.start_xyz[0], -1.0..=1.0, egui::SliderClamping::Never, Some(3), false, "m", t("파지 시작 무기 로컬 X 좌표입니다.", "Start local X grip point."));
                                        grid_slider(ui, t("시작 Y", "Start Y"), &mut w.start_xyz[1], -1.0..=1.0, egui::SliderClamping::Never, Some(3), false, "m", t("파지 시작 무기 로컬 Y 좌표입니다.", "Start local Y grip point."));
                                        grid_slider(ui, t("시작 Z", "Start Z"), &mut w.start_xyz[2], -1.0..=1.0, egui::SliderClamping::Never, Some(3), false, "m", t("파지 시작 무기 로컬 Z 좌표입니다.", "Start local Z grip point."));
                                        grid_slider(ui, t("끝 X", "End X"), &mut w.end_xyz[0], -1.0..=1.0, egui::SliderClamping::Never, Some(3), false, "m", t("파지 끝 무기 로컬 X 좌표입니다.", "End local X grip point."));
                                        grid_slider(ui, t("끝 Y", "End Y"), &mut w.end_xyz[1], -1.0..=1.0, egui::SliderClamping::Never, Some(3), false, "m", t("파지 끝 무기 로컬 Y 좌표입니다.", "End local Y grip point."));
                                        grid_slider(ui, t("끝 Z", "End Z"), &mut w.end_xyz[2], -1.0..=1.0, egui::SliderClamping::Never, Some(3), false, "m", t("파지 끝 무기 로컬 Z 좌표입니다.", "End local Z grip point."));
                                    }
                                });
                            }
                            if let Some(ri) = remove_idx {
                                state.grip_windows_ui.remove(ri);
                            }
                        }
                    }
                    QualityOp::MotionWarp => {
                        egui::Grid::new("mq_mw_grid").num_columns(3).spacing([6.0, 3.0]).show(ui, |ui| {
                            grid_slider(ui, t("목표 X", "Target X"), &mut state.motion_warp.target_pos[0], -10.0..=10.0, egui::SliderClamping::Never, Some(2), false, "m", t("도착할 월드 좌우 좌표입니다.", "Target world X coordinate."));
                            grid_slider(ui, t("목표 Y", "Target Y"), &mut state.motion_warp.target_pos[1], -5.0..=5.0, egui::SliderClamping::Never, Some(2), false, "m", t("높이 보정을 켰을 때 도착할 월드 Y 좌표입니다.", "Target world Y coordinate when warp_y is enabled."));
                            grid_slider(ui, t("목표 Z", "Target Z"), &mut state.motion_warp.target_pos[2], -10.0..=10.0, egui::SliderClamping::Never, Some(2), false, "m", t("도착할 월드 앞뒤 좌표입니다.", "Target world Z coordinate."));
                            if state.motion_warp_use_yaw {
                                grid_slider(ui, t("목표 방향", "Target yaw"), &mut state.motion_warp_yaw_deg, -180.0..=180.0, egui::SliderClamping::Edits, Some(1), false, "°", t("도착 시점에 캐릭터가 바라볼 방향입니다.", "Desired facing yaw at arrival."));
                            }
                        });
                        ui.horizontal_wrapped(|ui| {
                            ui.checkbox(&mut state.motion_warp.warp_y, t("높이(Y)도 맞춤", "Warp Y"))
                                .on_hover_text(t("도약·계단 착지처럼 수직 높이도 함께 맞출 때 켭니다.", "Also warp vertical root Y coordinate."));
                            ui.checkbox(&mut state.motion_warp_use_yaw, t("방향도 맞춤", "Warp yaw"))
                                .on_hover_text(t("도착 시점에 캐릭터 회전 방향도 함께 맞춥니다.", "Also warp facing rotation toward target yaw."));
                            ui.checkbox(&mut state.motion_warp.preserve_post_offset, t("도착 위치 유지", "Keep end offset"))
                                .on_hover_text(t("전진 공격처럼 타격 뒤에도 나간 자리를 그대로 유지합니다.", "Keep the accumulated displacement after the warp window ends."));
                        });
                    }
                    QualityOp::HitReaction => {
                        sticky_combo("mq_hit_region_cb", hit_region_label(&state.hit_reaction.hit_region), 150.0)
                            .show_ui(ui, |ui| {
                                for id in ["shoulder_r", "shoulder_l", "chest", "head", "pelvis"] {
                                    ui.selectable_value(&mut state.hit_reaction.hit_region, id.to_string(), hit_region_label(id))
                                        .on_hover_text(t("충격을 받을 신체 부위입니다.", "Body region receiving the hit impulse."));
                                }
                            })
                            .response
                            .on_hover_text(t("맞는 부위를 고릅니다.", "Select hit body region."));
                        egui::Grid::new("mq_hit_grid").num_columns(3).spacing([6.0, 3.0]).show(ui, |ui| {
                            grid_slider(ui, &time_label(t("피격 시각", "Hit time"), state.hit_reaction.hit_time_s, fps), &mut state.hit_reaction.hit_time_s, 0.0..=dur, egui::SliderClamping::Edits, Some(2), false, "s", t("충격이 시작되는 시각입니다.", "Impact start timestamp."));
                            grid_slider(ui, t("반동 세기", "Strength"), &mut state.hit_reaction.strength, 0.1..=2.5, egui::SliderClamping::Edits, Some(2), false, "x", t("충격 반동의 크기입니다.", "Overall recoil amplitude."));
                            grid_slider(ui, &time_label(t("젖힘 시간", "Rise"), state.hit_reaction.rise_s, fps), &mut state.hit_reaction.rise_s, 0.02..=0.5, egui::SliderClamping::Edits, Some(2), false, "s", t("최대 반동까지 밀리는 시간입니다.", "Time to peak recoil."));
                            grid_slider(ui, &time_label(t("회복 시간", "Recovery"), state.hit_reaction.recovery_s, fps), &mut state.hit_reaction.recovery_s, 0.05..=2.0, egui::SliderClamping::Edits, Some(2), false, "s", t("원래 자세로 감쇠하며 돌아오는 시간입니다.", "Time to smoothly recover back to original pose."));
                            grid_slider(ui, t("충격 방향 X", "Dir X"), &mut state.hit_reaction.direction_world[0], -1.0..=1.0, egui::SliderClamping::Never, Some(2), false, "", t("충격이 밀어내는 좌우 방향입니다.", "World X hit force direction."));
                            grid_slider(ui, t("충격 방향 Z", "Dir Z"), &mut state.hit_reaction.direction_world[2], -1.0..=1.0, egui::SliderClamping::Never, Some(2), false, "", t("충격이 밀어내는 앞뒤 방향입니다(-1이면 앞에서 맞음).", "World Z hit force direction (-1 = pushed backward)."));
                        });
                        ui.checkbox(&mut state.hit_reaction.shift_pelvis, t("골반 밀림 포함", "Shift pelvis"))
                            .on_hover_text(t("충격 방향으로 골반을 살짝 밀어 무게감을 살립니다.", "Slightly translate pelvis in hit direction."));
                    }
                    QualityOp::ActiveRagdoll => {
                        ui.checkbox(&mut state.use_selected_bones, t("선택한 본만 시뮬레이션", "Selected bones only"))
                            .on_hover_text(t("끄면 상체 전체(척추·팔·머리)에 물리 버티기를 적용합니다.", "Unchecked simulates upper body automatically."));
                        egui::Grid::new("mq_ar_grid").num_columns(3).spacing([6.0, 3.0]).show(ui, |ui| {
                            grid_slider(ui, t("근육 탄성", "Stiffness"), &mut state.active_ragdoll.stiffness, 5.0..=300.0, egui::SliderClamping::Edits, Some(0), true, "", t("원본 자세로 되돌리려는 스프링 강도입니다.", "PD proportional stiffness chasing animated pose."));
                            grid_slider(ui, t("감쇠비", "Damping"), &mut state.active_ragdoll.damping_ratio, 0.1..=2.5, egui::SliderClamping::Edits, Some(2), false, "", t("1.0이면 출렁임 없이 빠르게 안정됩니다.", "Damping ratio (1.0 = critically damped)."));
                            grid_slider(ui, t("근력 유지", "Muscle"), &mut state.active_ragdoll.muscle_strength, 0.05..=1.0, egui::SliderClamping::Edits, Some(2), false, "", t("원본 자세를 버티는 힘의 비율입니다.", "Active muscle tracking strength vs limp ragdoll."));
                            grid_slider(ui, t("중력 배율", "Gravity"), &mut state.active_ragdoll.gravity_scale, 0.0..=2.0, egui::SliderClamping::Edits, Some(2), false, "x", t("팔과 상체가 아래로 처지는 중력 세기입니다.", "Gravity pull multiplier."));
                            grid_slider(ui, t("외부 충격 Z", "Impulse Z"), &mut state.active_ragdoll.impulse_world[2], -15.0..=15.0, egui::SliderClamping::Never, Some(1), false, "m/s", t("구간 시작 시 가할 앞뒤 충격 속도입니다.", "External world Z velocity kick."));
                        });
                    }
                    _ => {}
                }
                action = draw_action_bar(ui, state, state.selected_op, has_clip, quality_layers);
            }
            QualityTab::Natural => {
                if !matches!(state.selected_op, QualityOp::Leaning | QualityOp::LookAt | QualityOp::MotionFilter | QualityOp::Balance | QualityOp::Breathing) {
                    state.selected_op = QualityOp::Leaning;
                }
                ui.horizontal_wrapped(|ui| {
                    ui.selectable_value(&mut state.selected_op, QualityOp::Leaning, t("기울기", "Leaning")).on_hover_text(op_tooltip(QualityOp::Leaning));
                    ui.selectable_value(&mut state.selected_op, QualityOp::LookAt, t("시선·조준", "Look At")).on_hover_text(op_tooltip(QualityOp::LookAt));
                    ui.selectable_value(&mut state.selected_op, QualityOp::MotionFilter, t("떨림 제거", "One-Euro")).on_hover_text(op_tooltip(QualityOp::MotionFilter));
                    ui.selectable_value(&mut state.selected_op, QualityOp::Balance, t("균형", "Balance")).on_hover_text(op_tooltip(QualityOp::Balance));
                    ui.selectable_value(&mut state.selected_op, QualityOp::Breathing, t("호흡", "Breathing")).on_hover_text(op_tooltip(QualityOp::Breathing));
                });
                match state.selected_op {
                    QualityOp::Leaning => {
                        egui::Grid::new("mq_lean_grid").num_columns(3).spacing([6.0, 3.0]).show(ui, |ui| {
                            grid_slider(ui, t("가감속 기울기", "Accel lean"), &mut state.leaning.accel_lean_deg, 0.0..=40.0, egui::SliderClamping::Edits, Some(1), false, "°/g", t("앞뒤 가감속 때 상체가 숙여지거나 젖혀지는 크기입니다.", "Pitch lean per 1g linear acceleration."));
                            grid_slider(ui, t("회전 기울기", "Turn bank"), &mut state.leaning.turn_lean_deg, 0.0..=40.0, egui::SliderClamping::Edits, Some(1), false, "°/g", t("급회전 때 안쪽으로 몸을 기울이는 크기입니다.", "Bank lean per 1g centripetal turn acceleration."));
                            grid_slider(ui, t("최대 기울기", "Max lean"), &mut state.leaning.max_lean_deg, 0.0..=55.0, egui::SliderClamping::Edits, Some(1), false, "°", t("몸이 기울어지는 최대 한계 각도입니다.", "Maximum total lean clamp."));
                            grid_slider(ui, t("부드럽게", "Smooth"), &mut state.leaning.smooth_s, 0.0..=0.4, egui::SliderClamping::Edits, Some(2), false, "s", t("가속도 계산을 부드럽게 다듬는 시간 창입니다.", "Smoothing window for velocity/acceleration differentiation."));
                        });
                        ui.checkbox(&mut state.leaning.avoid_double_lean, t("원본 기울기 이중 적용 방지", "Avoid double lean"))
                            .on_hover_text(t("이미 상체가 기울어진 클립에 기울기가 두 배로 쌓이지 않게 뺍니다.", "Subtract existing spine tilt before adding procedural lean."));
                    }
                    QualityOp::LookAt => {
                        ui.checkbox(&mut state.look_at_use_world, t("3D 좌표 바라보기 (끄면 각도 조준)", "Use 3D world point (off = Aim Offset)"))
                            .on_hover_text(t("켜면 공간의 한 점을 바라보고, 끄면 상하좌우 각도로 조준합니다.", "Aim toward a 3D world point or apply relative yaw/pitch aim offset."));
                        egui::Grid::new("mq_look_grid").num_columns(3).spacing([6.0, 3.0]).show(ui, |ui| {
                            if state.look_at_use_world {
                                grid_slider(ui, t("표적 X", "Target X"), &mut state.look_at_world_xyz[0], -10.0..=10.0, egui::SliderClamping::Never, Some(2), false, "m", t("바라볼 점의 좌우 좌표입니다.", "Look-at world X."));
                                grid_slider(ui, t("표적 Y", "Target Y"), &mut state.look_at_world_xyz[1], -2.0..=6.0, egui::SliderClamping::Never, Some(2), false, "m", t("바라볼 점의 높이입니다.", "Look-at world Y."));
                                grid_slider(ui, t("표적 Z", "Target Z"), &mut state.look_at_world_xyz[2], -10.0..=10.0, egui::SliderClamping::Never, Some(2), false, "m", t("바라볼 점의 앞뒤 좌표입니다.", "Look-at world Z."));
                            } else {
                                grid_slider(ui, t("좌우 각도", "Yaw"), &mut state.look_at.aim_yaw_deg, -90.0..=90.0, egui::SliderClamping::Edits, Some(1), false, "°", t("좌우로 고개와 상체를 돌릴 각도입니다.", "Horizontal aim offset angle."));
                                grid_slider(ui, t("상하 각도", "Pitch"), &mut state.look_at.aim_pitch_deg, -60.0..=60.0, egui::SliderClamping::Edits, Some(1), false, "°", t("위아래로 시선과 상체를 들거나 숙일 각도입니다.", "Vertical aim offset angle."));
                            }
                            grid_slider(ui, t("척추 비중", "Spine wt"), &mut state.look_at.spine_weight, 0.0..=1.0, egui::SliderClamping::Edits, Some(2), false, "", t("상체가 함께 돌아가는 비중입니다.", "Spine contribution weight."));
                            grid_slider(ui, t("머리 비중", "Head wt"), &mut state.look_at.head_weight, 0.0..=1.0, egui::SliderClamping::Edits, Some(2), false, "", t("머리가 돌아가는 비중입니다.", "Head contribution weight."));
                            grid_slider(ui, t("최대 시야각", "Max yaw"), &mut state.look_at.max_yaw_deg, 20.0..=125.0, egui::SliderClamping::Edits, Some(0), false, "°", t("표적이 이 각도 뒤로 넘어가면 급회전하지 않고 시선을 서서히 풉니다.", "Smoothly tapers gaze past this angle to avoid rear 180° flips."));
                        });
                    }
                    QualityOp::MotionFilter => {
                        ui.horizontal_wrapped(|ui| {
                            ui.checkbox(&mut state.use_selected_bones, t("선택한 본만", "Selected bones only"))
                                .on_hover_text(t("켜면 고른 본의 떨림만 제거합니다(좌우 대칭 반영).", "Filter only selected bones (includes mirror when symmetry is on)."));
                            ui.checkbox(&mut state.motion_filter.zero_phase, t("시간 밀림 없음 (양방향)", "Zero-phase"))
                                .on_hover_text(t("앞뒤 양방향으로 필터링해 타격 타이밍이 한 프레임도 밀리지 않게 합니다.", "Bidirectional pass prevents phase lag on strike frames."));
                            ui.checkbox(&mut state.motion_filter.filter_root, t("루트 회전 포함", "Filter root rot"))
                                .on_hover_text(t("기본값(꺼짐)은 루트·골반 회전을 보존합니다. 루트 방향 떨림까지 다듬을 때만 켜세요.", "Off preserves root/pelvis orientation; enable only when root rotation itself jitters."));
                            ui.checkbox(&mut state.motion_filter.filter_root_translation, t("루트 이동 포함", "Filter root pos"))
                                .on_hover_text(t("루트/골반의 위치 떨림도 함께 정리합니다.", "Also smooth root/pelvis translation."));
                        });
                        egui::Grid::new("mq_filt_grid").num_columns(3).spacing([6.0, 3.0]).show(ui, |ui| {
                            grid_slider(ui, t("저속 차단", "Min cutoff"), &mut state.motion_filter.min_cutoff_hz, 0.2..=15.0, egui::SliderClamping::Edits, Some(2), false, "Hz", t("낮출수록 정지·저속 구간의 떨림을 더 강하게 줄입니다.", "Low-speed cutoff frequency; lower removes more jitter."));
                            grid_slider(ui, t("속도 반응(beta)", "Beta"), &mut state.motion_filter.beta, 0.0..=3.0, egui::SliderClamping::Edits, Some(2), false, "", t("높일수록 빠른 휘두르기·타격의 최고 속도를 그대로 보존합니다.", "Higher values keep fast strikes sharp with minimal lag."));
                        });
                    }
                    QualityOp::Balance => {
                        egui::Grid::new("mq_bal_grid").num_columns(3).spacing([6.0, 3.0]).show(ui, |ui| {
                            grid_slider(ui, t("균형 세기", "Strength"), &mut state.balance.strength, 0.0..=1.0, egui::SliderClamping::Edits, Some(2), false, "", t("벗어난 무게중심을 발 지지 영역 안쪽으로 얼마나 끌어올지 정합니다.", "How strongly to pull CoM inside the planted-feet support polygon."));
                            grid_slider(ui, t("무기 질량", "Weapon kg"), &mut state.balance.weapon_mass_kg, 0.0..=30.0, egui::SliderClamping::Edits, Some(1), false, "kg", t("무거운 무기를 들었을 때 반대쪽으로 버티는 중심을 함께 계산합니다.", "Optional weapon mass factored into effective CoM."));
                            grid_slider(ui, t("최대 이동", "Max shift"), &mut state.balance.max_shift_m, 0.02..=0.4, egui::SliderClamping::Edits, Some(2), false, "m", t("골반을 수평으로 옮기는 최대 거리 제한입니다.", "Maximum horizontal pelvis correction per frame."));
                        });
                        ui.checkbox(&mut state.balance.lock_feet, t("디딘 발 고정 (IK)", "Lock planted feet"))
                            .on_hover_text(t("골반을 옮길 때 땅에 닿은 발이 따라 움직이지 않게 고정합니다.", "Pin planted feet via IK while adjusting pelvis balance."));
                    }
                    QualityOp::Breathing => {
                        egui::Grid::new("mq_br_grid").num_columns(3).spacing([6.0, 3.0]).show(ui, |ui| {
                            grid_slider(ui, t("호흡 빠르기", "Rate"), &mut state.breathing.breaths_per_min, 3.0..=60.0, egui::SliderClamping::Edits, Some(1), false, t("회/분", "bpm"), t("분당 호흡 횟수입니다. 반복 맞춤이 켜져 있으면 정수 주기로 자동 조정합니다.", "Breaths per minute."));
                            grid_slider(ui, t("가슴 움직임", "Chest"), &mut state.breathing.chest_deg, 0.0..=10.0, egui::SliderClamping::Edits, Some(1), false, "°", t("숨을 들이쉴 때 가슴과 등이 펴지는 크기입니다.", "Chest expansion angle."));
                            grid_slider(ui, t("어깨 들림", "Shoulder"), &mut state.breathing.shoulder_deg, 0.0..=8.0, egui::SliderClamping::Edits, Some(1), false, "°", t("가슴보다 살짝 늦게 어깨가 올라갔다 내려오는 크기입니다.", "Phase-delayed clavicle/shoulder rise."));
                            grid_slider(ui, t("미세 체중 이동", "Sway"), &mut state.breathing.sway_m, 0.0..=0.05, egui::SliderClamping::Edits, Some(3), false, "m", t("서 있을 때 좌우로 아주 살짝 흔들리는 크기입니다.", "Subtle idle pelvis weight shift."));
                        });
                        ui.horizontal_wrapped(|ui| {
                            ui.checkbox(&mut state.breathing.seamless_loop, t("루프 맞춤", "Seamless loop"))
                                .on_hover_text(t("첫 프레임과 끝 프레임이 끊기지 않게 호흡 주기를 정확히 맞춥니다.", "Quantize cycles so loop start and end match seamlessly."));
                            ui.checkbox(&mut state.breathing.lock_feet, t("발 고정", "Lock feet"))
                                .on_hover_text(t("미세 흔들림 동안 발이 미끄러지지 않게 고정합니다.", "Pin feet via IK during idle sway."));
                            ui.checkbox(&mut state.breathing.lock_hands, t("손 고정", "Lock hands"))
                                .on_hover_text(t("무기 파지나 짚은 손이 호흡 때문에 흔들리지 않게 고정합니다.", "Pin hands via IK so grips stay steady."));
                        });
                    }
                    _ => {}
                }
                action = draw_action_bar(ui, state, state.selected_op, has_clip, quality_layers);
            }
            QualityTab::Diagnose => {
                ui.horizontal_wrapped(|ui| {
                    ui.checkbox(&mut state.eval_check_boundary, t("경계 속도 측정", "Measure boundary"))
                        .on_hover_text(t("지정한 경계 시각 전후의 각속도 차이(°/s)를 함께 잽니다.", "Measure angular velocity discontinuity across boundary_s."));
                    if state.eval_check_boundary {
                        if ui
                            .add_enabled(has_clip, egui::Button::new(t("현재 시각", "Now")).small())
                            .on_hover_text(t("현재 재생 시각을 측정 경계로 넣습니다.", "Use current playhead time."))
                            .on_disabled_hover_text(t("열린 클립이 없습니다.", "No active clip."))
                            .clicked()
                        {
                            state.eval_boundary_s = play_time;
                        }
                    }
                });
                if state.eval_check_boundary {
                    egui::Grid::new("mq_eval_b_grid").num_columns(3).spacing([6.0, 3.0]).show(ui, |ui| {
                        grid_slider(ui, &time_label(t("측정 경계", "Boundary"), state.eval_boundary_s, fps), &mut state.eval_boundary_s, 0.0..=dur, egui::SliderClamping::Edits, Some(3), false, "s", t("속도 끊김을 잴 시각입니다.", "Boundary time to measure."));
                    });
                }
                ui.horizontal_wrapped(|ui| {
                    ui.label(t("FBX 왕복 검사", "FBX round-trip"))
                        .on_hover_text(t("실제로 임시 FBX를 내보냈다 다시 불러와 뼈대 보존과 위치/회전·1/4프레임 오차를 잽니다.", "Export to a temporary FBX and re-import to verify hierarchy and world delivery accuracy."));
                    sticky_combo("mq_eval_fbx_cb", fbx_mode_label(&state.eval_fbx_mode), 150.0)
                        .show_ui(ui, |ui| {
                            for (id, tip) in [
                                ("none", t("FBX 왕복 검사를 생략하고 현재 클립과 프로젝트 JSON 왕복만 잽니다.", "Skip FBX export round-trip and measure clip + project JSON only.")),
                                ("unreal", t("Unreal 프리셋 FBX로 내보낸 뒤 다시 읽어 오차를 잽니다.", "Export and re-import using the Unreal FBX preset.")),
                                ("unity", t("Unity 프리셋 FBX로 내보낸 뒤 다시 읽어 오차를 잽니다.", "Export and re-import using the Unity FBX preset.")),
                                ("both", t("Unreal과 Unity 두 프리셋 FBX를 모두 왕복 검사합니다.", "Verify both Unreal and Unity FBX round-trips.")),
                            ] {
                                ui.selectable_value(&mut state.eval_fbx_mode, id.to_string(), fbx_mode_label(id))
                                    .on_hover_text(tip);
                            }
                        })
                        .response
                        .on_hover_text(t("왕복 검증에 사용할 FBX 엔진 프리셋을 고릅니다.", "Select which FBX engine preset to verify via round-trip export/import."));
                    if state.eval_fbx_mode != "none" {
                        ui.checkbox(&mut state.eval_fbx_anim_only, t("동작 전용", "Anim only"))
                            .on_hover_text(t("일괄 동작 전용 FBX(메시 제외) 경로로 왕복 검사합니다.", "Test animation-only FBX round-trip."));
                    }
                });
                ui.add_space(4.0);
                if ui
                    .add_enabled(has_clip, egui::Button::new(t("품질 수치 측정 실행", "Run W00 quality check")))
                    .on_hover_text(t("발 밀림, 바닥 관통, 균형 이탈, 파지 오차, 프로젝트/FBX 왕복 오차를 읽기 전용으로 측정합니다.", "Run read-only W00 metrics and delivery round-trip checks."))
                    .on_disabled_hover_text(t("먼저 모델과 클립을 여세요.", "Open a model and clip first."))
                    .clicked()
                {
                    action = Some(MotionQualityUiAction::EvaluateW00);
                }
                if let Some(summary) = &state.eval_summary {
                    ui.add_space(4.0);
                    egui::Frame::new()
                        .fill(ui.visuals().extreme_bg_color)
                        .corner_radius(4.0)
                        .inner_margin(6.0)
                        .show(ui, |ui| {
                            ui.monospace(summary);
                        });
                }
            }
        }

        if let Some(skel) = skeleton {
            if state.use_selected_bones && !selected_bones.is_empty() {
                let preview_names: Vec<String> = selected_bones
                    .iter()
                    .take(4)
                    .filter_map(|&b| skel.bones.get(b).map(|bone| name_tail(&bone.name, 16)))
                    .collect();
                let extra = selected_bones.len().saturating_sub(4);
                let tail = if extra > 0 { format!(" +{extra}") } else { String::new() };
                ui.small(format!(
                    "{}: {}{tail}",
                    t("대상 본", "Target bones"),
                    preview_names.join(", ")
                ));
            }
        }
    });
    if state.tab != prev_tab || state.selected_op != prev_op || (state.preview_op.is_some() && state.preview_op != Some(state.selected_op)) {
        state.clear_preview();
    }
    header.header_response.on_hover_text(t(
        "전환 관성, 보폭·방향·경사 보정, 무기 관성+파지 복원, 모션 워핑, 기울기, 피격 반동, 액티브 래그돌, 시선, 떨림 제거, 균형, 호흡을 비파괴 레이어로 미리 보고 적용합니다.",
        "Non-destructive motion quality polish tools with live preview, metrics, and one-step undo.",
    ));
    action
}

fn op_tooltip(op: QualityOp) -> &'static str {
    match op {
        QualityOp::Transition => t(
            "두 동작이 바뀌는 경계에서 자세와 회전 속도가 뚝 끊기지 않게 부드럽게 이어 줍니다.",
            "Smoothly decay pose and angular velocity jumps across a transition boundary.",
        ),
        QualityOp::Stride => t(
            "땅에 닿은 발은 미끄러지지 않게 고정하면서 이동 속도에 맞게 보폭을 조절합니다.",
            "Adjust swing stride length while keeping planted feet locked to the floor.",
        ),
        QualityOp::Grip => t(
            "무거운 무기의 관성을 계산한 뒤 지정 구간에서 반대 손이 손잡이를 놓치지 않게 다시 맞춥니다.",
            "Bake weapon inertia and restore secondary-hand grip IK over chosen windows.",
        ),
        QualityOp::MotionWarp => t(
            "공격이나 이동의 루트 경로를 부드럽게 늘이거나 돌려 목표 위치와 방향에 정확히 맞춥니다.",
            "Smoothly warp root translation and yaw so the character reaches a target position/facing.",
        ),
        QualityOp::OrientationWarp => t(
            "정면 걷기/달리기에서 골반과 다리만 진행 방향으로 돌리고 상체·시선은 정면을 유지합니다.",
            "Turn lower body toward travel direction while counter-rotating spine and head forward.",
        ),
        QualityOp::SlopeWarp => t(
            "오르막·내리막 경사각에 맞춰 골반 높이, 다리 굽힘, 발목 기울기를 자동으로 맞춥니다.",
            "Adapt pelvis height, legs, and ankle angles to sloped terrain.",
        ),
        QualityOp::Leaning => t(
            "가속·감속·급회전할 때 몸이 자연스럽게 앞뒤나 안쪽으로 기울어지게 합니다.",
            "Add natural forward/back and banking lean from root acceleration and turns.",
        ),
        QualityOp::HitReaction => t(
            "맞은 부위와 충격 방향에 따라 상체·어깨·머리가 연쇄적으로 젖혀졌다가 회복되게 만듭니다.",
            "Generate a cascading body-part recoil and damped recovery from hit direction and force.",
        ),
        QualityOp::ActiveRagdoll => t(
            "원래 동작을 유지하려 버티면서도 중력과 외부 충격에 물리적으로 반응하게 만듭니다.",
            "PD-spring active physical animation chasing the target clip while reacting to impulses.",
        ),
        QualityOp::LookAt => t(
            "3D 목표물이나 지정 각도를 향해 척추·목·머리·눈이 자연스럽게 나눠서 바라보게 합니다.",
            "Distribute look-at or aim-offset rotation across spine, neck, head, and eyes.",
        ),
        QualityOp::MotionFilter => t(
            "가만히 있거나 느릴 때의 떨림만 제거하고 빠른 타격 최고 속도는 그대로 유지합니다.",
            "Speed-adaptive One-Euro filter removing slow jitter while preserving fast strike peaks.",
        ),
        QualityOp::Balance => t(
            "디딘 발 사이(지지 다각형) 밖으로 치우친 무게중심을 안쪽으로 당겨 안정감을 높입니다.",
            "Stabilize center of mass inside the planted-feet support polygon while locking feet.",
        ),
        QualityOp::Breathing => t(
            "가슴과 어깨의 위상차 호흡과 미세한 체중 이동을 루프 끊김 없이 전용 레이어에 넣습니다.",
            "Add loop-exact chest/shoulder breathing and subtle idle sway with optional limb pinning.",
        ),
    }
}
