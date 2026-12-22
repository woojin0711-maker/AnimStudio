//! Pro Graph Editor UI:
//! - Multi-channel overlay (TX/TY/TZ, RX/RY/RZ, SX/SY/SZ with RGB axis colors)
//! - 2D Zoom & Pan + Auto-Fit
//! - Simultaneous Time + Value key dragging & Box Selection
//! - Interactive weighted Bezier In/Out tangent handles + Tangent Mode buttons
//! - One-click Easing Preset palette (Snappy, Heavy, Overshoot, Anticipate, Bounce, Moving Hold)
//! - Velocity (`|dv/dt|`) curve overlay & Base-layer ghost key ticks

use std::collections::BTreeSet;

use anim_core::{
    apply_euler_curves_to_track, auto_slope, euler_xyz_deg, eval_curve, eval_curve_velocity, extract_euler_curves,
    sample_track_quat, sample_track_vec3, ChannelTangent, CurveKey, EasePreset, Interpolation,
    LayerStack, TangentMode, Track,
};
use eframe::egui;

use crate::lang::t;

const KEY_EPS: f64 = 1e-3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum GraphChannel {
    Tx,
    Ty,
    Tz,
    Rx,
    Ry,
    Rz,
    Sx,
    Sy,
    Sz,
}

impl GraphChannel {
    pub const ALL: [Self; 9] = [
        Self::Tx,
        Self::Ty,
        Self::Tz,
        Self::Rx,
        Self::Ry,
        Self::Rz,
        Self::Sx,
        Self::Sy,
        Self::Sz,
    ];

    pub fn short_label(self) -> &'static str {
        match self {
            Self::Tx => "TX",
            Self::Ty => "TY",
            Self::Tz => "TZ",
            Self::Rx => "RX",
            Self::Ry => "RY",
            Self::Rz => "RZ",
            Self::Sx => "SX",
            Self::Sy => "SY",
            Self::Sz => "SZ",
        }
    }

    pub fn color(self) -> egui::Color32 {
        match self {
            Self::Tx | Self::Rx | Self::Sx => egui::Color32::from_rgb(240, 95, 95),
            Self::Ty | Self::Ry | Self::Sy => egui::Color32::from_rgb(95, 225, 130),
            Self::Tz | Self::Rz | Self::Sz => egui::Color32::from_rgb(90, 185, 255),
        }
    }

    pub fn group_axis(self) -> (u8, usize) {
        match self {
            Self::Tx => (0, 0),
            Self::Ty => (0, 1),
            Self::Tz => (0, 2),
            Self::Rx => (1, 0),
            Self::Ry => (1, 1),
            Self::Rz => (1, 2),
            Self::Sx => (2, 0),
            Self::Sy => (2, 1),
            Self::Sz => (2, 2),
        }
    }

    pub fn is_rotation(self) -> bool {
        matches!(self, Self::Rx | Self::Ry | Self::Rz)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum DragTarget {
    Key { ch: GraphChannel, idx: usize },
    InHandle { ch: GraphChannel, idx: usize },
    OutHandle { ch: GraphChannel, idx: usize },
    Pan,
    BoxSelect { start: [f32; 2] },
    Scrub,
}

use anim_core::layer::CurveEdit;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Scope { Keys, Bone, SelectedBones, Layer, AllLayers }

pub struct GraphEditorState {
    scope: Scope,
    pub visible_channels: BTreeSet<GraphChannel>,
    pub active_channel: GraphChannel,
    pub selected: BTreeSet<(GraphChannel, usize)>,
    pub t_min: f64,
    pub t_max: f64,
    pub v_min: f32,
    pub v_max: f32,
    pub view_fitted: bool,
    pub show_velocity: bool,
    pub show_handles: bool,
    pub show_base_ghosts: bool,
    pub clamp_overshoot: bool,
    drag: Option<DragTarget>,
    drag_last_pos: Option<egui::Pos2>,
    drag_base: Option<anim_core::Clip>,
    selection_base: BTreeSet<(GraphChannel, usize)>,
    last_bone: Option<usize>,
    last_target: Option<(usize, Option<usize>)>,
}

impl Default for GraphEditorState {
    fn default() -> Self {
        let mut visible = BTreeSet::new();
        visible.insert(GraphChannel::Rx);
        visible.insert(GraphChannel::Ry);
        visible.insert(GraphChannel::Rz);
        Self {
            scope: Scope::Keys,
            visible_channels: visible,
            active_channel: GraphChannel::Rz,
            selected: BTreeSet::new(),
            t_min: 0.0,
            t_max: 2.0,
            v_min: -90.0,
            v_max: 90.0,
            view_fitted: false,
            show_velocity: false,
            show_handles: true,
            show_base_ghosts: true,
            clamp_overshoot: true,
            drag: None,
            drag_last_pos: None,
            drag_base: None,
            selection_base: BTreeSet::new(),
            last_bone: None,
            last_target: None,
        }
    }
}

pub struct GraphEditorResult {
    pub edited: bool,
    pub record_undo_label: Option<&'static str>,
    pub play_time_changed: Option<f64>,
    pub stop_playing: bool,
    pub status_msg: Option<String>,
}

impl Default for GraphEditorResult {
    fn default() -> Self {
        Self {
            edited: false,
            record_undo_label: None,
            play_time_changed: None,
            stop_playing: false,
            status_msg: None,
        }
    }
}

impl GraphEditorState {
    pub fn reset_selection(&mut self) {
        self.selected.clear();
        self.selection_base.clear();
        self.drag = None;
        self.drag_base = None;
        self.last_target = None;
    }

    fn apply_edit(&self, stack: &mut LayerStack, bone: usize, bones: &[usize], time: f64, edit: CurveEdit) -> bool {
        match self.scope {
            Scope::Keys => {
                if let CurveEdit::Tangent(mode) = edit {
                    return apply_tangent_mode_to_selected(stack.active_clip_mut(), bone, &self.selected, mode);
                }
                let clip = stack.active_clip();
                let Some(tr) = clip.tracks.iter().find(|tr| tr.bone_index == bone) else { return false };
                let mut times: Vec<_> = self.selected.iter().filter_map(|&(ch, i)| {
                    extract_channel_keys(Some(tr), ch, clip.interpolation).get(i).map(|k| k.time)
                }).collect();
                if times.is_empty() && matches!(edit, CurveEdit::Ease(_)) {
                    times.extend(tr.key_times().into_iter().rev().find(|kt| *kt <= time + KEY_EPS));
                }
                stack.edit_curves(edit, false, Some(&[bone]), Some(&times))
            }
            Scope::Bone => stack.edit_curves(edit, false, Some(&[bone]), None),
            Scope::SelectedBones => stack.edit_curves(edit, false, Some(bones), None),
            Scope::Layer => stack.edit_curves(edit, false, None, None),
            Scope::AllLayers => stack.edit_curves(edit, true, None, None),
        }
    }

    pub fn draw(
        &mut self,
        ui: &mut egui::Ui,
        stack: &mut LayerStack,
        stack_index: usize,
        bone_index: usize,
        selected_bones: &[usize],
        play_time: f64,
        snap_frames: bool,
    ) -> GraphEditorResult {
        let mut res = GraphEditorResult::default();
        let dur = stack.duration().max(0.1);
        let fps = stack.fps().max(1.0) as f64;
        let target = Some((stack_index, stack.active_layer));
        if self.last_bone != Some(bone_index) || self.last_target != target {
            self.reset_selection();
            self.last_bone = Some(bone_index);
            self.last_target = target;
            self.view_fitted = false;
        }

        // Top toolbar row 1: channel toggles + groups + view options
        ui.horizontal_wrapped(|ui| {
            let group_btn = |ui: &mut egui::Ui, label: &str, tip: &str, chs: [GraphChannel; 3], vis: &mut BTreeSet<GraphChannel>, active: &mut GraphChannel, fit: &mut bool| {
                let all_on = chs.iter().all(|c| vis.contains(c));
                if ui.selectable_label(all_on, label).on_hover_text(tip).clicked() {
                    vis.clear();
                    for c in chs {
                        vis.insert(c);
                    }
                    *active = chs[2];
                    *fit = false;
                }
            };
            group_btn(ui, "T", "위치가 시간에 따라 어떻게 바뀌는지 세 방향(X·Y·Z) 선을 함께 보여 줍니다. 본이 움직이는 길을 다듬을 때 씁니다.", [GraphChannel::Tx, GraphChannel::Ty, GraphChannel::Tz], &mut self.visible_channels, &mut self.active_channel, &mut self.view_fitted);
            group_btn(ui, "R", "돌아간 각도가 시간에 따라 어떻게 바뀌는지 세 방향(X·Y·Z) 선을 함께 보여 줍니다. 팔을 휘두르는 빠르기 등을 다듬을 때 씁니다.", [GraphChannel::Rx, GraphChannel::Ry, GraphChannel::Rz], &mut self.visible_channels, &mut self.active_channel, &mut self.view_fitted);
            group_btn(ui, "S", "크기가 시간에 따라 어떻게 바뀌는지 세 방향(X·Y·Z) 선을 함께 보여 줍니다. 늘었다 줄었다 하는 효과를 다듬을 때 씁니다.", [GraphChannel::Sx, GraphChannel::Sy, GraphChannel::Sz], &mut self.visible_channels, &mut self.active_channel, &mut self.view_fitted);
            ui.separator();

            for ch in GraphChannel::ALL {
                let on = self.visible_channels.contains(&ch);
                let text = egui::RichText::new(ch.short_label()).color(if on {
                    ch.color()
                } else {
                    egui::Color32::from_rgb(130, 136, 150)
                });
                let ch_tip = format!("{} 값의 선을 그래프에 보이거나 숨깁니다. 한 방향만 골라 고칠 때 씁니다.", ch.short_label());
                if ui.selectable_label(on, text).on_hover_text(ch_tip).clicked() {
                    if on && self.visible_channels.len() > 1 {
                        self.visible_channels.remove(&ch);
                        if self.active_channel == ch {
                            if let Some(&first) = self.visible_channels.iter().next() {
                                self.active_channel = first;
                            }
                        }
                    } else {
                        self.visible_channels.insert(ch);
                        self.active_channel = ch;
                    }
                    self.view_fitted = false;
                }
            }

            ui.separator();
            if ui
                .button(t("맞춤 (F)", "Fit"))
                .on_hover_text("보이는 키가 모두 한눈에 들어오게 그래프를 넓히거나 좁힙니다. 선이 화면 밖으로 나갔을 때 씁니다.")
                .clicked()
            {
                self.view_fitted = false;
            }
            ui.checkbox(&mut self.show_handles, t("손잡이", "Handles"))
                .on_hover_text("고른 키 양옆에 손잡이를 보여 줍니다. 손잡이를 끌면 키 앞뒤에서 빨라지고 느려지는 정도가 바뀝니다. 움직임의 시작과 끝을 섬세하게 다듬을 때 씁니다.");
            ui.checkbox(&mut self.show_velocity, t("속도", "Vel"))
                .on_hover_text("지금 고친 선이 얼마나 빠르게 바뀌는지를 점선으로 겹쳐 보여 줍니다. 갑자기 튀거나 너무 빨라지는 곳을 찾을 때 씁니다.");
            if stack.active_layer.is_some() {
                ui.checkbox(&mut self.show_base_ghosts, t("바탕 키", "Base"))
                    .on_hover_text("레이어 아래에 깔린 원래 동작의 키가 있는 시각을 눈금으로 함께 보여 줍니다. 원래 동작의 박자에 맞춰 고칠 때 씁니다.");
            }
        });

        ui.horizontal_wrapped(|ui| {
            ui.label(t("적용 범위", "Apply to")).on_hover_text(t("아래 보간, 키 앞뒤 모양, 빠르기 변화에 적용합니다.", "Scope for interpolation, tangents and easing below."));
            for (scope, label, tip) in [
                (Scope::Keys, t("선택 키", "Selected keys"), t("그래프에서 고른 키만 바꿉니다. 보간과 빠르기는 이 키에서 시작하는 구간에 적용합니다.", "Change graph selections. Interpolation and easing affect outgoing segments.")),
                (Scope::Bone, t("현재 본", "Current bone"), t("현재 본의 모든 키를 바꿉니다.", "Edit every key on the current bone.")),
                (Scope::SelectedBones, t("선택 본 전체", "Selected bones"), t("선택한 모든 본의 키를 현재 레이어에서 바꿉니다.", "Edit all selected bones on the active layer.")),
                (Scope::Layer, t("현재 레이어", "Active layer"), t("편집 중인 레이어의 모든 본에 적용합니다.", "Apply to every bone in the active layer.")),
                (Scope::AllLayers, t("모든 일반 레이어", "All regular layers"), t("바탕과 모든 일반 레이어의 전체 키를 바꿉니다. 자동 보정은 제외합니다.", "Edit every key on base and regular layers, excluding auto fix.")),
            ] {
                ui.selectable_value(&mut self.scope, scope, label).on_hover_text(tip);
            }
        });
        let mut request = None;
        // Top toolbar row 2: Clip interpolation + Per-key Tangent modes + One-click Easing presets
        ui.horizontal_wrapped(|ui| {
            let clip = stack.active_clip_mut();
            ui.label(t("보간:", "Interp:"));
            for mode in Interpolation::ALL {
                let (lbl, tip) = match mode {
                    Interpolation::Smooth => (t("부드럽게", "Smooth"), "키와 키 사이를 부드럽게 이어 자연스럽게 움직입니다. 대부분의 동작에 씁니다."),
                    Interpolation::Linear => (t("직선", "Linear"), "키와 키 사이를 같은 빠르기로 곧게 잇습니다. 기계처럼 일정하게 움직일 때 씁니다."),
                    Interpolation::Step => (t("계단", "Step"), "다음 키가 올 때까지 자세를 그대로 멈춰 둡니다. 큰 자세만 먼저 잡아 볼 때 씁니다."),
                };
                let show_default = matches!(self.scope, Scope::Layer) && clip.interpolation == mode;
                if ui.add_enabled(self.scope != Scope::Keys || !self.selected.is_empty(), egui::Button::new(lbl).selected(show_default))
                    .on_hover_text(t(tip, "Set how keys in the chosen scope connect. Custom tangents and easing take priority."))
                    .on_disabled_hover_text(t("그래프에서 키를 선택하거나 범위를 바꾸세요.", "Select graph keys or change the scope.")).clicked() {
                    request = Some((CurveEdit::Interpolation(mode), t("보간 변경", "Set interpolation")));
                }
            }
            let mut looping = clip.looping;
            if ui
                .checkbox(&mut looping, t("반복", "Loop"))
                .on_hover_text(crate::lang::loop_tip())
                .on_disabled_hover_text(crate::lang::loop_tip())
                .changed()
            {
                res.record_undo_label = Some("반복 클립");
                clip.looping = looping;
                res.edited = true;
            }

            ui.separator();
            ui.label(t("키 앞뒤 모양:", "Key:"));
            for tm in TangentMode::ALL {
                let tm_tip = match tm {
                    TangentMode::Auto => "앞뒤 키에 맞춰 알아서 부드럽게 잇습니다. 키를 지나쳐 튀어나가지 않습니다. 보통 이것을 씁니다.",
                    TangentMode::Flat => "키에서 잠깐 멈췄다가 천천히 출발합니다. 동작이 멈추는 끝 자세에 씁니다.",
                    TangentMode::Aligned => "키 양쪽 손잡이가 한 줄로 같이 움직입니다. 키를 지나면서도 매끄럽게 이어야 할 때 씁니다.",
                    TangentMode::Free => "키 양쪽 손잡이를 따로 꺾을 수 있습니다. 튕겨 나가는 것처럼 방향이 확 바뀌는 순간에 씁니다.",
                    TangentMode::Linear => "이 키 앞뒤를 같은 빠르기로 곧게 잇습니다. 기계적인 움직임에 씁니다.",
                    TangentMode::Step => "다음 키가 올 때까지 값을 그대로 두었다가 한 번에 바꿉니다. 큰 자세만 잡아 볼 때 씁니다.",
                };
                let ready = if self.scope == Scope::Keys { !self.selected.is_empty() } else { !tm.has_own_slopes() };
                if ui.add_enabled(ready, egui::Button::new(t(tm.label(), tm.label_en())).small())
                    .on_hover_text(t(tm_tip, "Change how the curve enters and leaves keys in this scope."))
                    .on_disabled_hover_text(t("손잡이를 직접 조절하려면 선택 키 범위에서 키를 고르세요.", "Select graph keys and use Selected keys for manual handles.")).clicked() {
                    request = Some((CurveEdit::Tangent(tm), t("키 앞뒤 모양 변경", "Set tangent mode")));
                }
            }

            ui.separator();
            let ease_cb = crate::lang::sticky_combo("graph_ease_preset", t("빠르기 변화 ▼", "Easing ▼"), 130.0)
                .show_ui(ui, |ui| {
                    for preset in EasePreset::ALL {
                        let lbl = t(preset.label_ko(), preset.label_en());
                        let ptip = match preset {
                            EasePreset::AutoSmooth => "부드러운 기본 움직임으로 되돌립니다. 다른 효과를 지울 때 씁니다.",
                            EasePreset::Linear => "처음부터 끝까지 같은 빠르기로 움직입니다. 기계적인 움직임에 씁니다.",
                            EasePreset::Step => "다음 키까지 멈춰 있다가 한 번에 바뀝니다. 큰 자세만 잡아 볼 때 씁니다.",
                            EasePreset::EaseIn => "천천히 출발해 갈수록 빨라집니다. 떨어지거나 힘을 모았다가 나갈 때 씁니다.",
                            EasePreset::EaseOut => "빠르게 출발해 끝에서 천천히 멈춥니다. 착지하거나 멈춰 설 때 씁니다.",
                            EasePreset::EaseInOut => "천천히 출발해 가운데서 빨라지고 끝에서 다시 천천히 멈춥니다. 평범한 몸짓에 씁니다.",
                            EasePreset::SnappyStrike => "처음에 확 치고 나갑니다. 때리거나 베는 동작을 세 보이게 할 때 씁니다.",
                            EasePreset::HeavyWeight => "처음엔 무겁게 끌리다가 힘 있게 빨라집니다. 큰 무기나 무거운 몸을 움직일 때 씁니다.",
                            EasePreset::Overshoot => "목표를 살짝 지나쳤다가 되돌아옵니다. 튕기듯 탄력 있게 멈출 때 씁니다.",
                            EasePreset::Anticipate => "나가기 전에 반대쪽으로 살짝 물러났다가 나갑니다. 힘을 모으는 느낌을 줄 때 씁니다.",
                            EasePreset::Bounce => "바닥에 닿은 공처럼 통통 튀다가 잦아듭니다. 떨어진 물건이나 착지에 씁니다.",
                            EasePreset::MovingHold => "자세에 빠르게 닿은 뒤 아주 조금씩 움직이며 버팁니다. 멈춘 자세가 굳어 보이지 않게 할 때 씁니다.",
                        };
                        if ui.selectable_label(false, lbl).on_hover_text(t(ptip, "Change the speed along segments in this scope.")).clicked() {
                            request = Some((CurveEdit::Ease(preset), t("빠르기 변화 적용", "Apply easing")));
                        }
                    }
                });
            ease_cb.response.on_hover_text(t("선택 범위의 키 사이 빠르기를 바꿉니다. 선택 키가 없으면 현재 시각 또는 직전 키를 씁니다.", "Apply easing to this scope. With no graph selection, use the key at or before the playhead."));
        });
        if let Some((edit, label)) = request {
            if self.apply_edit(stack, bone_index, selected_bones, play_time, edit) {
                res.record_undo_label = Some(label);
                res.edited = true;
            }
        }

        // Collect curves for all visible channels
        let base_ghost_times: Vec<f64> = if self.show_base_ghosts && stack.active_layer.is_some() {
            stack.base.bone_key_times(bone_index)
        } else {
            Vec::new()
        };

        let clip = stack.active_clip();
        let interp = clip.interpolation;
        let loop_span = clip.loop_span();
        let track_snapshot = clip.tracks.iter().find(|tr| tr.bone_index == bone_index).cloned();

        let visible_list: Vec<GraphChannel> = self.visible_channels.iter().copied().collect();
        let mut channel_curves: Vec<(GraphChannel, Vec<CurveKey>)> = Vec::with_capacity(visible_list.len());
        for &ch in &visible_list {
            let keys = extract_channel_keys(track_snapshot.as_ref(), ch, interp);
            channel_curves.push((ch, keys));
        }

        if !self.view_fitted {
            self.t_min = -dur * 0.03;
            self.t_max = dur * 1.03;
            let mut mn = f32::INFINITY;
            let mut mx = f32::NEG_INFINITY;
            for (_, ks) in &channel_curves {
                for k in ks {
                    mn = mn.min(k.value);
                    mx = mx.max(k.value);
                }
            }
            if !mn.is_finite() || !mx.is_finite() {
                self.v_min = -45.0;
                self.v_max = 45.0;
            } else {
                let any_rot = visible_list.iter().any(|c| c.is_rotation());
                let pad = ((mx - mn) * 0.22).max(if any_rot { 5.0 } else { 0.08 });
                self.v_min = mn - pad;
                self.v_max = mx + pad;
            }
            self.view_fitted = true;
        }

        let avail = ui.available_size();
        let (rect, resp) = ui.allocate_exact_size(
            egui::vec2(avail.x.max(120.0), avail.y.max(110.0)),
            egui::Sense::click_and_drag(),
        );
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 3.0, egui::Color32::from_rgb(20, 22, 28));

        let ruler_h = 22.0_f32;
        let left_gutter = 42.0_f32;
        let plot_rect = egui::Rect::from_min_max(
            egui::pos2(rect.min.x + left_gutter, rect.min.y + ruler_h),
            egui::pos2(rect.max.x - 6.0, rect.max.y - 6.0),
        );

        // Mouse wheel zoom (X normal, Y with Ctrl/Shift)
        if resp.hovered() {
            let scroll = ui.ctx().input(|i| i.smooth_scroll_delta.y);
            let mods = ui.ctx().input(|i| i.modifiers);
            if scroll.abs() > 0.1 {
                let zoom = if scroll > 0.0 { 0.86_f64 } else { 1.16_f64 };
                if let Some(mpos) = ui.ctx().input(|i| i.pointer.hover_pos()) {
                    if mods.ctrl || mods.shift {
                        let frac = ((plot_rect.max.y - mpos.y) / plot_rect.height().max(1.0)).clamp(0.0, 1.0);
                        let anchor = self.v_min + frac * (self.v_max - self.v_min);
                        let span = ((self.v_max - self.v_min) as f64 * zoom).clamp(1e-3, 10000.0) as f32;
                        self.v_min = anchor - frac * span;
                        self.v_max = self.v_min + span;
                    } else {
                        let frac = ((mpos.x - plot_rect.min.x) / plot_rect.width().max(1.0)).clamp(0.0, 1.0) as f64;
                        let anchor = self.t_min + frac * (self.t_max - self.t_min);
                        let span = ((self.t_max - self.t_min) * zoom).clamp(0.05, dur * 4.0);
                        self.t_min = anchor - frac * span;
                        self.t_max = self.t_min + span;
                    }
                }
            }
        }

        let view_t_min = self.t_min;
        let view_v_min = self.v_min;
        let t_span = (self.t_max - view_t_min).max(1e-4);
        let v_span = (self.v_max - view_v_min).max(1e-4);
        let x_for_t = |t: f64| -> f32 {
            plot_rect.min.x + ((t - view_t_min) / t_span) as f32 * plot_rect.width().max(1.0)
        };
        let t_for_x = |x: f32| -> f64 {
            view_t_min + ((x - plot_rect.min.x) / plot_rect.width().max(1.0)) as f64 * t_span
        };
        let y_for_v = |v: f32| -> f32 {
            plot_rect.max.y - ((v - view_v_min) / v_span) * plot_rect.height().max(1.0)
        };
        let v_for_y = |y: f32| -> f32 {
            view_v_min + ((plot_rect.max.y - y) / plot_rect.height().max(1.0)) * v_span
        };

        // Value grid & left gutter labels
        painter.rect_filled(
            egui::Rect::from_min_max(rect.min, egui::pos2(rect.min.x + left_gutter, rect.max.y)),
            0.0,
            egui::Color32::from_rgb(16, 18, 23),
        );
        let grid_steps = 4;
        for g in 0..=grid_steps {
            let v = self.v_min + v_span * (g as f32 / grid_steps as f32);
            let y = y_for_v(v);
            painter.line_segment(
                [egui::pos2(plot_rect.min.x, y), egui::pos2(plot_rect.max.x, y)],
                egui::Stroke::new(1.0, egui::Color32::from_rgb(33, 37, 46)),
            );
            painter.text(
                egui::pos2(rect.min.x + left_gutter - 4.0, y),
                egui::Align2::RIGHT_CENTER,
                format!("{v:.1}"),
                egui::FontId::monospace(9.5),
                egui::Color32::from_rgb(125, 132, 148),
            );
        }
        if self.v_min <= 0.0 && self.v_max >= 0.0 {
            let y0 = y_for_v(0.0);
            painter.line_segment(
                [egui::pos2(plot_rect.min.x, y0), egui::pos2(plot_rect.max.x, y0)],
                egui::Stroke::new(1.0, egui::Color32::from_rgb(65, 72, 88)),
            );
        }

        // Top time ruler
        painter.rect_filled(
            egui::Rect::from_min_max(rect.min, egui::pos2(rect.max.x, rect.min.y + ruler_h)),
            0.0,
            egui::Color32::from_rgb(18, 20, 26),
        );
        painter.line_segment(
            [egui::pos2(rect.min.x, rect.min.y + ruler_h), egui::pos2(rect.max.x, rect.min.y + ruler_h)],
            egui::Stroke::new(1.0, egui::Color32::from_rgb(68, 76, 94)),
        );
        // Frame ticks on ruler
        let approx_frames = (t_span * fps).max(1.0);
        let frame_step = [1, 2, 5, 10, 15, 30, 60]
            .into_iter()
            .find(|&s| approx_frames / (s as f64) <= 14.0)
            .unwrap_or(60);
        let first_f = (self.t_min * fps).floor() as i64;
        let last_f = (self.t_max * fps).ceil() as i64;
        let start_tick = (first_f / frame_step) * frame_step;
        let mut f = start_tick;
        while f <= last_f {
            let t = f as f64 / fps;
            let x = x_for_t(t);
            if x >= plot_rect.min.x && x <= plot_rect.max.x {
                painter.line_segment(
                    [egui::pos2(x, plot_rect.min.y), egui::pos2(x, plot_rect.max.y)],
                    egui::Stroke::new(1.0, egui::Color32::from_rgb(28, 31, 40)),
                );
                painter.text(
                    egui::pos2(x + 2.0, rect.min.y + 4.0),
                    egui::Align2::LEFT_TOP,
                    format!("{f}F"),
                    egui::FontId::monospace(9.5),
                    egui::Color32::from_rgb(130, 138, 155),
                );
            }
            f += frame_step;
        }

        // Base-layer ghost key lines
        for &bt in &base_ghost_times {
            let x = x_for_t(bt);
            if x >= plot_rect.min.x && x <= plot_rect.max.x {
                painter.line_segment(
                    [egui::pos2(x, plot_rect.min.y), egui::pos2(x, plot_rect.max.y)],
                    egui::Stroke::new(1.0, egui::Color32::from_rgba_unmultiplied(180, 190, 215, 55)),
                );
            }
        }

        let plot_painter = ui.painter_at(plot_rect);

        // Draw each visible curve (evaluating the exact same playback path!)
        let samples = 140usize;
        let t0_vis = self.t_min.max(0.0);
        let t1_vis = self.t_max.min(dur);
        let mut sample_times: Vec<f64> = (0..=samples)
            .map(|s| t0_vis + (t1_vis - t0_vis).max(0.0) * (s as f64 / samples as f64))
            .collect();
        for (_, ks) in &channel_curves {
            for k in ks {
                sample_times.push((k.time - 1.5e-3).max(0.0));
                sample_times.push(k.time);
            }
        }
        sample_times.sort_by(f64::total_cmp);
        sample_times.dedup_by(|a, b| (*a - *b).abs() < 1e-5);

        let sampled_eulers: Vec<[f32; 3]> = if let Some(ref tr) = track_snapshot {
            let mut out: Vec<[f32; 3]> = Vec::with_capacity(sample_times.len());
            // Starts on the branch of the key before the view, so the line runs through the key dots.
            let eulers = extract_euler_curves(tr);
            let at = eulers[0].partition_point(|k| k.time <= t0_vis).saturating_sub(1);
            let first = eulers[0].get(at).map(|_| [0, 1, 2].map(|a| eulers[a][at].value));
            for &t in &sample_times {
                let Some(q) = sample_track_quat(tr, t, interp, loop_span) else {
                    break;
                };
                out.push(euler_xyz_deg(q, out.last().copied().or(first)));
            }
            out
        } else {
            Vec::new()
        };

        for (ch, ks) in &channel_curves {
            if ks.is_empty() {
                continue;
            }
            let mut pts = Vec::with_capacity(sample_times.len());
            let (grp, axis) = ch.group_axis();
            for (si, &t) in sample_times.iter().enumerate() {
                let val = if let Some(ref tr) = track_snapshot {
                    match grp {
                        0 => sample_track_vec3(tr, true, t, interp, loop_span).map(|v| v.to_array()[axis]),
                        1 => sampled_eulers.get(si).map(|d| d[axis]),
                        _ => sample_track_vec3(tr, false, t, interp, loop_span).map(|v| v.to_array()[axis]),
                    }
                } else {
                    eval_curve(ks, t, self.clamp_overshoot)
                };
                if let Some(v) = val {
                    pts.push(egui::pos2(x_for_t(t), y_for_v(v)));
                }
            }
            if pts.len() >= 2 {
                let width = if *ch == self.active_channel { 2.2 } else { 1.5 };
                plot_painter.add(egui::Shape::line(pts, egui::Stroke::new(width, ch.color())));
            }

            // Optional velocity curve overlay on active channel
            if self.show_velocity && *ch == self.active_channel && ks.len() >= 2 {
                let vels: Vec<(f64, f32)> = sample_times
                    .iter()
                    .map(|&t| (t, eval_curve_velocity(ks, t, self.clamp_overshoot).abs()))
                    .collect();
                let max_vel = vels.iter().map(|&(_, v)| v).fold(1e-3_f32, f32::max);
                let vel_pts: Vec<egui::Pos2> = vels
                    .iter()
                    .map(|&(t, v)| {
                        let frac = (v / max_vel).clamp(0.0, 1.0);
                        let y = plot_rect.max.y - 4.0 - frac * (plot_rect.height() * 0.42);
                        egui::pos2(x_for_t(t), y)
                    })
                    .collect();
                plot_painter.add(egui::Shape::line(
                    vel_pts,
                    egui::Stroke::new(1.2, egui::Color32::from_rgba_unmultiplied(255, 200, 60, 165)),
                ));
            }
        }

        // Compute screen positions for keys and handles (for hit testing & rendering)
        let handle_dt = (t_span * 0.08).clamp(0.02, 0.35);
        let handle_pos = |ks: &[CurveKey], idx: usize, is_out: bool| -> egui::Pos2 {
            let k = ks[idx];
            let (dt_seg, weight, slope) = if is_out {
                let dt = ks.get(idx + 1).map(|n| (n.time - k.time).max(1e-3)).unwrap_or(handle_dt);
                let sl = match k.mode {
                    TangentMode::Auto => auto_slope(ks, idx),
                    TangentMode::Flat | TangentMode::Step => 0.0,
                    TangentMode::Linear => ks.get(idx + 1).map(|n| (n.value - k.value) / dt as f32).unwrap_or(0.0),
                    TangentMode::Aligned | TangentMode::Free => k.out_tangent,
                };
                (dt, k.out_weight.clamp(0.05, 0.9), sl)
            } else {
                let dt = idx.checked_sub(1).map(|p| (k.time - ks[p].time).max(1e-3)).unwrap_or(handle_dt);
                let sl = match k.mode {
                    TangentMode::Auto => auto_slope(ks, idx),
                    TangentMode::Flat | TangentMode::Step => 0.0,
                    TangentMode::Linear => idx.checked_sub(1).map(|p| (k.value - ks[p].value) / dt as f32).unwrap_or(0.0),
                    TangentMode::Aligned | TangentMode::Free => k.in_tangent,
                };
                (dt, k.in_weight.clamp(0.05, 0.9), sl)
            };
            let sign = if is_out { 1.0_f64 } else { -1.0_f64 };
            let ht = k.time + sign * dt_seg * (weight as f64);
            let hv = k.value + (sign as f32) * slope * (dt_seg as f32) * weight;
            egui::pos2(x_for_t(ht), y_for_v(hv))
        };

        // Interaction handling
        let mods = ui.ctx().input(|i| i.modifiers);

        // Right-click on a key deletes it; middle/right drag pans
        if resp.clicked_by(egui::PointerButton::Secondary) {
            if let Some(mpos) = resp.interact_pointer_pos() {
                if let Some((ch, ki)) = hit_test_key(&channel_curves, &x_for_t, &y_for_v, mpos) {
                    let kt = channel_curves.iter().find(|(c, _)| *c == ch).unwrap().1[ki].time;
                    res.record_undo_label = Some("커브 키 삭제");
                    stack.active_clip_mut().remove_bone_key(bone_index, kt, KEY_EPS);
                    self.selected.clear();
                    res.edited = true;
                    res.status_msg = Some(format!("커브 키 삭제 ({kt:.2}s)"));
                    return res;
                }
            }
        }

        if resp.drag_started_by(egui::PointerButton::Middle)
            || resp.drag_started_by(egui::PointerButton::Secondary)
        {
            self.drag = Some(DragTarget::Pan);
            self.drag_last_pos = resp.interact_pointer_pos();
        } else if resp.drag_started_by(egui::PointerButton::Primary) {
            if let Some(mpos) = ui.input(|i| i.pointer.press_origin()).or_else(|| resp.interact_pointer_pos()) {
                if mpos.y <= rect.min.y + ruler_h {
                    self.drag = Some(DragTarget::Scrub);
                    res.stop_playing = true;
                } else if self.show_handles {
                    // Check tangent handles of selected keys first
                    let mut hit_h = None;
                    for &(ch, idx) in &self.selected {
                        if let Some((_, ks)) = channel_curves.iter().find(|(c, _)| *c == ch) {
                            if idx < ks.len() {
                                if handle_pos(ks, idx, true).distance(mpos) <= 9.0 {
                                    hit_h = Some(DragTarget::OutHandle { ch, idx });
                                    break;
                                }
                                if handle_pos(ks, idx, false).distance(mpos) <= 9.0 {
                                    hit_h = Some(DragTarget::InHandle { ch, idx });
                                    break;
                                }
                            }
                        }
                    }
                    if let Some(h) = hit_h {
                        self.drag = Some(h);
                        res.stop_playing = true;
                    } else if let Some((ch, idx)) = hit_test_key(&channel_curves, &x_for_t, &y_for_v, mpos) {
                        if !mods.shift && !self.selected.contains(&(ch, idx)) {
                            self.selected.clear();
                        }
                        self.selected.insert((ch, idx));
                        self.active_channel = ch;
                        self.drag_base = Some(stack.active_clip().clone());
                        self.drag = Some(DragTarget::Key { ch, idx });
                        res.stop_playing = true;
                    } else {
                        if !mods.shift {
                            self.selected.clear();
                        }
                        self.drag = Some(DragTarget::BoxSelect { start: [mpos.x, mpos.y] });
                    }
                } else if let Some((ch, idx)) = hit_test_key(&channel_curves, &x_for_t, &y_for_v, mpos) {
                    if !mods.shift && !self.selected.contains(&(ch, idx)) {
                        self.selected.clear();
                    }
                    self.selected.insert((ch, idx));
                    self.active_channel = ch;
                    self.drag_base = Some(stack.active_clip().clone());
                    self.drag = Some(DragTarget::Key { ch, idx });
                    res.stop_playing = true;
                } else {
                    if !mods.shift {
                        self.selected.clear();
                    }
                    self.drag = Some(DragTarget::BoxSelect { start: [mpos.x, mpos.y] });
                }
            }
            self.selection_base = self.selected.clone();
        } else if resp.clicked_by(egui::PointerButton::Primary) {
            if let Some(mpos) = resp.interact_pointer_pos() {
                if mpos.y <= rect.min.y + ruler_h {
                    let t = snap_if(t_for_x(mpos.x), fps, snap_frames && !mods.alt).clamp(0.0, dur);
                    res.play_time_changed = Some(t);
                    res.stop_playing = true;
                } else if let Some((ch, idx)) = hit_test_key(&channel_curves, &x_for_t, &y_for_v, mpos) {
                    if mods.shift {
                        if !self.selected.remove(&(ch, idx)) {
                            self.selected.insert((ch, idx));
                        }
                    } else {
                        self.selected.clear();
                        self.selected.insert((ch, idx));
                    }
                    self.active_channel = ch;
                } else {
                    self.selected.clear();
                }
            }
        }

        // Process active drag
        if let Some(drag) = self.drag {
            let still_down = match drag {
                DragTarget::Pan => resp.dragged_by(egui::PointerButton::Middle) || resp.dragged_by(egui::PointerButton::Secondary),
                _ => resp.dragged_by(egui::PointerButton::Primary),
            };
            if still_down {
                if let Some(mpos) = resp.interact_pointer_pos() {
                    match drag {
                        DragTarget::Pan => {
                            if let Some(prev) = self.drag_last_pos {
                                let d = mpos - prev;
                                let dt = -(d.x / plot_rect.width().max(1.0)) as f64 * t_span;
                                let dv = (d.y / plot_rect.height().max(1.0)) * v_span;
                                self.t_min += dt;
                                self.t_max += dt;
                                self.v_min += dv;
                                self.v_max += dv;
                            }
                            self.drag_last_pos = Some(mpos);
                        }
                        DragTarget::Scrub => {
                            let t = snap_if(t_for_x(mpos.x), fps, snap_frames && !mods.alt).clamp(0.0, dur);
                            res.play_time_changed = Some(t);
                        }
                        DragTarget::BoxSelect { start } => {
                            self.selected.clone_from(&self.selection_base);
                            let sel_rect = egui::Rect::from_two_pos(egui::pos2(start[0], start[1]), mpos);
                            plot_painter.rect_filled(sel_rect, 1.0, egui::Color32::from_rgba_unmultiplied(90, 170, 255, 45));
                            plot_painter.rect_stroke(
                                sel_rect,
                                1.0,
                                egui::Stroke::new(1.0, egui::Color32::from_rgb(120, 195, 255)),
                                egui::StrokeKind::Inside,
                            );
                            for (ch, ks) in &channel_curves {
                                for (ki, k) in ks.iter().enumerate() {
                                    let p = egui::pos2(x_for_t(k.time), y_for_v(k.value));
                                    if sel_rect.contains(p) {
                                        self.selected.insert((*ch, ki));
                                    }
                                }
                            }
                        }
                        DragTarget::Key { ch, idx } => {
                            if let Some(base) = &self.drag_base {
                                let t = (!mods.shift).then(|| snap_if(t_for_x(mpos.x), fps, snap_frames && !mods.alt).max(0.));
                                let value = (!mods.ctrl).then(|| v_for_y(mpos.y));
                                let clip = stack.active_clip_mut();
                                if let Some(new_idx) = drag_key(base, clip, bone_index, ch, idx, t, value, self.clamp_overshoot) {
                                    self.selected.clear();
                                    self.selected.insert((ch, new_idx));
                                    // Retain other selected channels by time, even if key order changed.
                                    let old_track = base.tracks.iter().find(|tr| tr.bone_index == bone_index);
                                    let new_track = clip.tracks.iter().find(|tr| tr.bone_index == bone_index);
                                    let old_time = extract_channel_keys(old_track, ch, base.interpolation)[idx].time;
                                    for other in GraphChannel::ALL {
                                        let selected = self.selection_base.range((other, 0)..=(other, usize::MAX));
                                        if selected.clone().next().is_none() {
                                            continue;
                                        }
                                        let original = extract_channel_keys(old_track, other, base.interpolation);
                                        let updated = extract_channel_keys(new_track, other, clip.interpolation);
                                        for &(_, old_idx) in selected {
                                            if let Some(k) = original.get(old_idx) {
                                                let time = if (k.time - old_time).abs() <= KEY_EPS { t.unwrap_or(old_time) } else { k.time };
                                                let i = updated.partition_point(|k| k.time < time - KEY_EPS);
                                                if updated.get(i).is_some_and(|k| (k.time - time).abs() <= KEY_EPS) {
                                                    self.selected.insert((other, i));
                                                }
                                            }
                                        }
                                    }
                                    for (channel, keys) in &mut channel_curves {
                                        *keys = extract_channel_keys(
                                            clip.tracks.iter().find(|tr| tr.bone_index == bone_index),
                                            *channel,
                                            clip.interpolation,
                                        );
                                    }
                                    res.record_undo_label = Some("커브 키 편집");
                                    res.edited = true;
                                }
                            }
                        }
                        DragTarget::InHandle { ch, idx } | DragTarget::OutHandle { ch, idx } => {
                            let is_out = matches!(drag, DragTarget::OutHandle { .. });
                            if let Some((_, ks)) = channel_curves.iter().find(|(c, _)| *c == ch) {
                                if let Some(&k) = ks.get(idx) {
                                    let dt_seg = if is_out {
                                        ks.get(idx + 1).map(|n| (n.time - k.time).max(1e-3)).unwrap_or(handle_dt)
                                    } else {
                                        idx.checked_sub(1).map(|p| (k.time - ks[p].time).max(1e-3)).unwrap_or(handle_dt)
                                    };
                                    let mt = t_for_x(mpos.x);
                                    let mv = v_for_y(mpos.y);
                                    let dx = if is_out { (mt - k.time).max(0.005) } else { (k.time - mt).max(0.005) };
                                    let dy = if is_out { mv - k.value } else { k.value - mv };
                                    let slope = (dy / dx as f32).clamp(-5000.0, 5000.0);
                                    let weight = ((dx / dt_seg) as f32).clamp(0.05, 0.92);

                                    let (grp, axis) = ch.group_axis();
                                    let mut ct = stack
                                        .active_clip()
                                        .tracks
                                        .iter()
                                        .find(|tr| tr.bone_index == bone_index)
                                        .and_then(|tr| tr.key_tangent_at(k.time, KEY_EPS))
                                        .and_then(|ts| match grp {
                                            0 => ts.t[axis],
                                            1 => ts.r[axis],
                                            _ => ts.s[axis],
                                        })
                                        .unwrap_or_else(|| {
                                            let a = auto_slope(ks, idx);
                                            ChannelTangent {
                                                mode: TangentMode::Aligned,
                                                in_tangent: a,
                                                out_tangent: a,
                                                ..ChannelTangent::default()
                                            }
                                        });
                                    if ct.mode != TangentMode::Free {
                                        ct.mode = if mods.alt { TangentMode::Free } else { TangentMode::Aligned };
                                    }
                                    if is_out {
                                        ct.out_tangent = slope;
                                        ct.out_weight = weight;
                                        if ct.mode == TangentMode::Aligned {
                                            ct.in_tangent = slope;
                                        }
                                    } else {
                                        ct.in_tangent = slope;
                                        ct.in_weight = weight;
                                        if ct.mode == TangentMode::Aligned {
                                            ct.out_tangent = slope;
                                        }
                                    }
                                    if let Some(tr) = stack.active_clip_mut().tracks.iter_mut().find(|t| t.bone_index == bone_index) {
                                        tr.set_channel_tangent(k.time, grp, axis, Some(ct), KEY_EPS);
                                    }
                                    res.record_undo_label = Some("탄젠트 핸들 편집");
                                    res.edited = true;
                                }
                            }
                        }
                    }
                }
            } else {
                self.drag = None;
                self.drag_last_pos = None;
                self.drag_base = None;
            }
        }

        // Draw tangent handles & key diamonds
        for (ch, ks) in &channel_curves {
            for (ki, k) in ks.iter().enumerate() {
                let p = egui::pos2(x_for_t(k.time), y_for_v(k.value));
                let is_sel = self.selected.contains(&(*ch, ki));
                if is_sel && self.show_handles {
                    for is_out in [false, true] {
                        let hp = handle_pos(ks, ki, is_out);
                        plot_painter.line_segment(
                            [p, hp],
                            egui::Stroke::new(1.2, egui::Color32::from_rgb(245, 220, 110)),
                        );
                        plot_painter.circle_filled(hp, 3.8, egui::Color32::from_rgb(255, 235, 130));
                    }
                }
                let col = if is_sel {
                    egui::Color32::WHITE
                } else {
                    ch.color()
                };
                plot_painter.circle_filled(p, if is_sel { 5.0 } else { 3.8 }, col);
                if is_sel {
                    plot_painter.circle_stroke(p, 5.5, egui::Stroke::new(1.2, egui::Color32::from_rgb(255, 195, 50)));
                    if matches!(self.drag, Some(DragTarget::Key { ch: dc, .. }) if dc == *ch) && is_sel {
                        plot_painter.text(
                            p + egui::vec2(8.0, -10.0),
                            egui::Align2::LEFT_BOTTOM,
                            format!("{} {:.2}s : {:.2}", ch.short_label(), k.time, k.value),
                            egui::FontId::monospace(10.5),
                            egui::Color32::WHITE,
                        );
                    }
                }
            }
        }

        // Blue Playhead
        let ph_x = x_for_t(play_time);
        if ph_x >= plot_rect.min.x && ph_x <= plot_rect.max.x {
            painter.line_segment(
                [egui::pos2(ph_x, rect.min.y + ruler_h), egui::pos2(ph_x, rect.max.y)],
                egui::Stroke::new(1.5, egui::Color32::from_rgb(72, 150, 250)),
            );
            let cur_f = (play_time * fps).round() as i64;
            let badge_rect = egui::Rect::from_center_size(
                egui::pos2(ph_x.clamp(plot_rect.min.x + 14.0, plot_rect.max.x - 14.0), rect.min.y + ruler_h * 0.5),
                egui::vec2(28.0, 16.0),
            );
            painter.rect_filled(badge_rect, 3.0, egui::Color32::from_rgb(56, 132, 238));
            painter.text(
                badge_rect.center(),
                egui::Align2::CENTER_CENTER,
                format!("{cur_f}"),
                egui::FontId::monospace(10.5),
                egui::Color32::WHITE,
            );
        }

        res
    }
}

fn snap_if(t: f64, fps: f64, enabled: bool) -> f64 {
    if enabled {
        (t * fps).round() / fps
    } else {
        t
    }
}

fn hit_test_key(
    curves: &[(GraphChannel, Vec<CurveKey>)],
    x_for_t: &impl Fn(f64) -> f32,
    y_for_v: &impl Fn(f32) -> f32,
    mpos: egui::Pos2,
) -> Option<(GraphChannel, usize)> {
    let mut best: Option<(f32, GraphChannel, usize)> = None;
    for (ch, ks) in curves {
        for (ki, k) in ks.iter().enumerate() {
            let d = egui::pos2(x_for_t(k.time), y_for_v(k.value)).distance(mpos);
            if d <= 9.5 && best.map_or(true, |(bd, _, _)| d < bd) {
                best = Some((d, *ch, ki));
            }
        }
    }
    best.map(|(_, ch, ki)| (ch, ki))
}

fn extract_channel_keys(track: Option<&Track>, ch: GraphChannel, interp: Interpolation) -> Vec<CurveKey> {
    let Some(tr) = track else {
        return Vec::new();
    };
    let default_mode = match interp {
        Interpolation::Linear => TangentMode::Linear,
        Interpolation::Step => TangentMode::Step,
        Interpolation::Smooth => TangentMode::Auto,
    };
    let (grp, axis) = ch.group_axis();
    match grp {
        0 => tr
            .translations
            .iter()
            .map(|&(t, v)| {
                let ct = tr.key_tangent_at(t, KEY_EPS).and_then(|ts| ts.t[axis]);
                match ct {
                    Some(c) => CurveKey::from_tangent(t, v.to_array()[axis], c),
                    None => CurveKey::new(t, v.to_array()[axis], default_mode),
                }
            })
            .collect(),
        1 => {
            let mut euler = extract_euler_curves(tr)[axis].clone();
            for k in &mut euler {
                if tr.key_tangent_at(k.time, KEY_EPS).and_then(|ts| ts.r[axis]).is_none() {
                    k.mode = default_mode;
                }
            }
            euler
        }
        _ => tr
            .scales
            .iter()
            .map(|&(t, v)| {
                let ct = tr.key_tangent_at(t, KEY_EPS).and_then(|ts| ts.s[axis]);
                match ct {
                    Some(c) => CurveKey::from_tangent(t, v.to_array()[axis], c),
                    None => CurveKey::new(t, v.to_array()[axis], default_mode),
                }
            })
            .collect(),
    }
}

fn drag_key(
    base: &anim_core::Clip,
    clip: &mut anim_core::Clip,
    bone: usize,
    ch: GraphChannel,
    idx: usize,
    time: Option<f64>,
    value: Option<f32>,
    clamp: bool,
) -> Option<usize> {
    clip.clone_from(base);
    let keys = |c: &anim_core::Clip| {
        extract_channel_keys(c.tracks.iter().find(|tr| tr.bone_index == bone), ch, c.interpolation)
    };
    let old = keys(clip).get(idx)?.time;
    if let Some(value) = value {
        write_key_value(clip, bone, ch, idx, value, clamp);
    }
    let time = time.unwrap_or(old);
    if (old - time).abs() > 1e-4 {
        clip.move_bone_key(bone, old, time, KEY_EPS);
    }
    keys(clip).iter().position(|k| (k.time - time).abs() <= KEY_EPS)
}

fn write_key_value(
    clip: &mut anim_core::Clip,
    bone_index: usize,
    ch: GraphChannel,
    idx: usize,
    val: f32,
    clamp_overshoot: bool,
) {
    let Some(tr) = clip.tracks.iter_mut().find(|t| t.bone_index == bone_index) else {
        return;
    };
    let (grp, axis) = ch.group_axis();
    match grp {
        0 => {
            if let Some((_, v)) = tr.translations.get_mut(idx) {
                let mut arr = v.to_array();
                arr[axis] = val;
                *v = glam::Vec3::from_array(arr);
            }
        }
        1 => {
            let mut all = extract_euler_curves(tr);
            if let Some(k) = all[axis].get_mut(idx) {
                k.value = val;
                apply_euler_curves_to_track(tr, &all, clamp_overshoot);
            }
        }
        _ => {
            if let Some((_, v)) = tr.scales.get_mut(idx) {
                let mut arr = v.to_array();
                arr[axis] = val.clamp(0.05, 10.0);
                *v = glam::Vec3::from_array(arr);
            }
        }
    }
}

fn apply_tangent_mode_to_selected(
    clip: &mut anim_core::Clip,
    bone_index: usize,
    selected: &BTreeSet<(GraphChannel, usize)>,
    mode: TangentMode,
) -> bool {
    let interp = clip.interpolation;
    let Some(tr) = clip.tracks.iter_mut().find(|t| t.bone_index == bone_index) else {
        return false;
    };
    let mut changed = false;
    for &(ch, idx) in selected {
        let ks = extract_channel_keys(Some(tr), ch, interp);
        let Some(&k) = ks.get(idx) else {
            continue;
        };
        let (grp, axis) = ch.group_axis();
        let mut ct = tr
            .key_tangent_at(k.time, KEY_EPS)
            .and_then(|ts| match grp {
                0 => ts.t[axis],
                1 => ts.r[axis],
                _ => ts.s[axis],
            })
            .unwrap_or_default();
        ct.mode = mode;
        if mode == TangentMode::Auto {
            ct = ChannelTangent::default();
        } else if mode == TangentMode::Flat {
            ct.in_tangent = 0.0;
            ct.out_tangent = 0.0;
        } else if mode == TangentMode::Aligned {
            let a = auto_slope(&ks, idx);
            ct.in_tangent = a;
            ct.out_tangent = a;
        }
        let old = tr.key_tangent_at(k.time, KEY_EPS);
        tr.set_channel_tangent(k.time, grp, axis, Some(ct), KEY_EPS);
        changed |= old != tr.key_tangent_at(k.time, KEY_EPS);
    }
    changed
}

#[cfg(test)]
mod v137_tests {
    use super::*;
    fn base() -> anim_core::Clip {
        let mut clip = anim_core::Clip::new_empty("a", 3., 60.);
        for x in [1., 2.] {
            clip.set_bone_key_channels(0, x, Some(glam::Vec3::X * x as f32), None, None, KEY_EPS);
        }
        clip
    }

    #[test]
    fn graph_scopes_change_only_selected_keys_bones_or_regular_layers() {
        let mut clip = base();
        for i in [1, 2] {
            let mut tr = clip.tracks[0].clone();
            tr.bone_index = i;
            clip.tracks.push(tr);
        }
        let mut stack = LayerStack::from_base(clip.clone());
        for name in ["edit", "auto"] {
            let i = stack.add_layer(name, anim_core::LayerMode::Override);
            stack.layers[i].clip = clip.clone();
        }
        stack.layers[1].is_auto_fix = true;
        stack.active_layer = Some(0);
        let mut state = GraphEditorState::default();
        state.selected.insert((GraphChannel::Tx, 0));
        let step = CurveEdit::Interpolation(Interpolation::Step);
        assert!(state.apply_edit(&mut stack, 0, &[0, 1], 0., step));
        let roundtrip: LayerStack = serde_json::from_str(&serde_json::to_string(&stack).unwrap()).unwrap();
        let sample = |i: usize| sample_track_vec3(&roundtrip.active_clip().tracks[i], true, 1.5, Interpolation::Linear, None).unwrap().x;
        assert_eq!((sample(0), sample(1)), (1., 1.5));
        assert!(roundtrip.active_clip().tracks[0].key_tangent_at(2., KEY_EPS).is_none());
        state.scope = Scope::SelectedBones;
        assert!(state.apply_edit(&mut stack, 0, &[0, 1], 0., CurveEdit::Tangent(TangentMode::Flat)));
        assert!(state.apply_edit(&mut stack, 0, &[0, 1], 0., CurveEdit::Ease(EasePreset::EaseIn)));
        for tr in &stack.active_clip().tracks[..2] {
            for time in [1., 2.] {
                let ts = tr.key_tangent_at(time, KEY_EPS).unwrap();
                assert_eq!(ts.t[0].unwrap().mode, TangentMode::Flat);
                assert_eq!(ts.ease, Some(EasePreset::EaseIn));
            }
        }
        assert_eq!(stack.active_clip().tracks[2], clip.tracks[2]);
        assert_eq!(stack.base, clip);
        state.scope = Scope::AllLayers;
        for edit in [step, CurveEdit::Tangent(TangentMode::Linear), CurveEdit::Ease(EasePreset::Bounce)] {
            assert!(state.apply_edit(&mut stack, 0, &[0], 0., edit));
        }
        assert_eq!(stack.base.interpolation, Interpolation::Step);
        assert_eq!(stack.base, stack.layers[0].clip);
        assert_eq!(stack.layers[1].clip, clip);
        assert_eq!(stack.active_layer, Some(0));
    }

    #[test]
    fn gui_27_drag_retracks_sorted_index() {
        let base = base();
        let mut clip = base.clone();
        for val in [8., 9.] {
            assert_eq!(drag_key(&base, &mut clip, 0, GraphChannel::Tx, 0, Some(2.1), Some(val), true), Some(1));
            assert_eq!(clip.tracks[0].translations[0].1.x, 2.);
            assert_eq!(clip.tracks[0].translations[1].1.x, val);
        }
    }

    #[test]
    fn gui_28_crossed_key_reappears_after_collision() {
        let base = base();
        let mut clip = base.clone();
        drag_key(&base, &mut clip, 0, GraphChannel::Tx, 0, Some(2.), None, true);
        assert_eq!(clip.tracks[0].translations.len(), 1);
        drag_key(&base, &mut clip, 0, GraphChannel::Tx, 0, Some(2.5), None, true);
        assert_eq!(clip.bone_key_times(0), vec![2., 2.5]);
        assert_eq!(clip.tracks[0].translations[0].1.x, 2.);
    }

    #[test]
    fn gui_29_same_name_layers_reset_selection() {
        let mut stack = LayerStack::from_base(base());
        for _ in 0..2 {
            stack.add_layer("same", anim_core::LayerMode::Override);
        }
        let mut state = GraphEditorState::default();
        let ctx = egui::Context::default();
        for i in 0..2 {
            stack.active_layer = Some(i);
            ctx.run_ui(Default::default(), |ui| {
                state.draw(ui, &mut stack, 0, 0, &[0], 0., true);
            })
            .textures_delta
            .clear();
            assert!(state.selected.is_empty());
            state.selected.insert((GraphChannel::Tx, 0));
        }
    }
}
