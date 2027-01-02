//! The toolbar handles its own widgets. Paint the canvas before dispatching pointer input.
use super::*;
use super::timeline_math::TimeAxis;
#[path = "intent_track.rs"]
mod intent_track;

// The last field points directly into active_clip().tracks. Group headers have no track.
type TrackRow = (usize, String, Vec<f64>, Option<usize>);

#[derive(Default)]
struct KeySelection {
    by_bone: std::collections::BTreeMap<usize, Vec<f64>>,
    all: Vec<f64>,
}

impl KeySelection {
    fn new(keys: &[(usize, f64)]) -> Self {
        let mut index = Self::default();
        for &(bone, t) in keys {
            if t.is_finite() {
                index.by_bone.entry(bone).or_default().push(t);
                index.all.push(t);
            }
        }
        for times in index.by_bone.values_mut().chain(std::iter::once(&mut index.all)) {
            times.sort_unstable_by(f64::total_cmp);
        }
        index
    }

    fn contains(&self, bone: Option<usize>, time: f64) -> bool {
        let times = match bone {
            None => &self.all,
            Some(b) => match self.by_bone.get(&b) {
                Some(times) => times,
                None => return false,
            },
        };
        // Compare differences, not time +/- EPS: the boundary can round differently.
        let i = times.partition_point(|&t| t - time < -KEY_EPS);
        times.get(i).is_some_and(|&t| (t - time).abs() <= KEY_EPS)
    }
}

fn hold_intervals(clip: &anim_core::Clip, track: &anim_core::Track, times: &[f64]) -> Vec<(f64, f64)> {
    let sample = clip.track_sampler(track);
    let same = |a: Option<Vec3>, b: Option<Vec3>| match (a, b) {
        (Some(a), Some(b)) => (a - b).length() < 1e-4,
        (None, None) => true,
        _ => false,
    };
    let mut holds = Vec::new();
    let Some(&first) = times.first() else { return holds };
    let mut prev = sample(first);
    for pair in times.windows(2) {
        let next = sample(pair[1]);
        let rotation = match (prev.1, next.1) {
            (Some(a), Some(b)) => a.dot(b).abs() > 0.99995,
            (None, None) => true,
            _ => false,
        };
        if prev != (None, None, None) && same(prev.0, next.0) && rotation && same(prev.2, next.2) {
            holds.push((pair[0], pair[1]));
        }
        prev = next;
    }
    holds
}

/// Hit testing uses the very same rows and pixel positions as the painted frame,
/// even if a wheel or menu action changes the editor during input dispatch.
struct TimelineFrame {
    axis: TimeAxis,
    dur: f64,
    fps: f64,
    show_dopesheet: bool,
    track_area_left: f32,
    track_area_right: f32,
    body_bottom: f32,
    summary_y0: f32,
    row_h: f32,
    max_scroll: usize,
    max_rows: usize,
    sel_time_bounds: Option<(f64, f64)>,
    scale_handle_l: Option<f32>,
    scale_handle_r: Option<f32>,
    sel_box_bottom: f32,
    vscroll_rect: egui::Rect,
    hscroll_rect: egui::Rect,
    total_t_min: f64,
    total_t_max: f64,
    all_keys: Vec<f64>,
    track_rows: Vec<TrackRow>,
    part_bones: Vec<Vec<usize>>,
}

impl AnimApp {
    pub(super) fn draw_timeline_panel(&mut self, ui: &mut egui::Ui) {
        self.draw_timeline_toolbar(ui);
        if self.shown(Feature::IntentTrack) {
            self.intent_track(ui);
        }
        let (response, frame) = self.paint_timeline(ui);
        self.timeline_input(ui, response, frame);
    }

    fn draw_timeline_toolbar(&mut self, ui: &mut egui::Ui) {
        ui.add_space(2.0);
        // Three groups, left to right: which clip, moving through time, writing keys. What is
        // set once (name, length, snapping) sits in the menus at the end of each group.
        let ctx = ui.ctx().clone();
        ui.horizontal_wrapped(|ui| {
            let clip_label = self
                .current_stack()
                .map(|s| s.base.name.clone())
                .unwrap_or_else(|| t("기본 자세", "Bind Pose").to_string());
            // The row fits the default window only with the name cut short; a wide window shows it whole.
            let name_len = if ui.available_width() < 1550.0 { 20 } else { 48 };

            let mut stack_switched = false;
            let prev_active = self.active_stack;
            let has_clips = !self.stacks.is_empty();
            let has_stack = self.active_stack.is_some();
            if ui
                .add_enabled(has_clips, egui::Button::new("◀").small())
                .on_hover_text(format!("목록의 앞 동작으로 바꿉니다(단축키: {}).", self.prefs.shortcuts.text(Action::PrevClip)))
                .on_disabled_hover_text("전환할 애니메이션 클립이 없습니다.")
                .clicked()
            {
                self.cycle_clip(-1);
            }
            crate::lang::pinned_combo("clip_select", crate::lang::name_tail(&clip_label, name_len), 150.0)
                .show_ui(ui, |ui| {
                    if ui.selectable_value(&mut self.active_stack, None, t("기본 자세", "Bind Pose")).clicked() {
                        self.playing = false;
                        self.play_time = 0.0;
                        stack_switched = true;
                    }
                    for (idx, st) in self.stacks.iter().enumerate() {
                        if ui
                            .selectable_value(&mut self.active_stack, Some(idx), &st.base.name)
                            .clicked()
                        {
                            self.playing = false;
                            self.play_time = 0.0;
                            stack_switched = true;
                        }
                    }
                })
                .response
                .on_hover_text(format!("{clip_label}\n\n고칠 동작(클립)을 고릅니다. 목록은 다시 누르거나 Esc를 누를 때까지 열려 있습니다."));
            if ui
                .add_enabled(has_clips, egui::Button::new("▶").small())
                .on_hover_text(format!("목록의 다음 동작으로 바꿉니다(단축키: {}).", self.prefs.shortcuts.text(Action::NextClip)))
                .on_disabled_hover_text("전환할 애니메이션 클립이 없습니다.")
                .clicked()
            {
                self.cycle_clip(1);
            }
            if stack_switched && prev_active != self.active_stack {
                self.abandon_clip_edits(prev_active);
                self.reset_clip_view();
                self.selected_keys.clear();
                if let Some(dur) = self.current_stack().map(|s| s.duration()) {
                    self.work_start = 0.0;
                    self.work_end = dur;
                    self.tl_view_start = 0.0;
                    self.tl_view_end = dur.max(0.2);
                }
                self.sync_working_pose();
            }

            sticky_menu(ui, t("클립 ▼", "Clip ▼"), |ui| {
                if let Some((mut name, mut dur, mut fps)) =
                    self.current_stack().map(|st| (st.base.name.clone(), st.base.duration, st.base.fps))
                {
                    let old_dur = self.current_stack().map_or(dur, |st| st.duration());
                    ui.horizontal(|ui| {
                        ui.label(t("이름", "Name"));
                        if ui.add(egui::TextEdit::singleline(&mut name).desired_width(150.0)).changed() {
                            self.record_run("clip name", "클립 이름");
                            if let Some(st) = self.current_stack_mut() {
                                st.rename(&name);
                            }
                        }
                    });
                    egui::Grid::new("clip_dur_fps_grid")
                        .num_columns(3)
                        .spacing([6.0, 3.0])
                        .show(ui, |ui| {
                            if grid_slider(
                                ui,
                                t("길이", "Length"),
                                &mut dur,
                                0.1..=120.0,
                                egui::SliderClamping::Never,
                                Some(2),
                                true,
                                "s",
                                "동작의 전체 길이(초)를 늘이거나 줄입니다. 끝에 시간을 더하거나 자를 때 씁니다.",
                            )
                            .changed()
                            {
                                self.record_run("clip length", "클립 길이");
                                if let Some(st) = self.current_stack_mut() {
                                    st.base.duration = dur;
                                    // Layers follow both ways, or a longer layer keeps the clip from shrinking.
                                    for l in &mut st.layers {
                                        let last_key = l.clip.all_key_times().last().copied().unwrap_or(0.0);
                                        l.clip.duration = dur.max(last_key);
                                    }
                                }
                                // A range up to the end of the clip stays up to the end.
                                let new_dur = self.current_stack().map_or(dur, |st| st.duration());
                                let to_end = (self.work_end - old_dur).abs() < 1e-3;
                                self.work_end = if to_end { new_dur } else { self.work_end.min(new_dur) };
                                if self.work_start >= self.work_end {
                                    self.work_start = 0.0;
                                }
                            }
                            if grid_slider(
                                ui,
                                t("초당 프레임", "FPS"),
                                &mut fps,
                                1.0..=240.0,
                                egui::SliderClamping::Edits,
                                Some(0),
                                false,
                                "fps",
                                "1초에 몇 프레임으로 보여 줄지 정합니다. 보통 30 또는 60을 씁니다.",
                            )
                            .changed()
                            {
                                self.record_run("clip fps", "클립 FPS");
                                if let Some(st) = self.current_stack_mut() {
                                    st.base.fps = fps;
                                    for l in &mut st.layers {
                                        l.clip.fps = fps;
                                    }
                                }
                            }
                        });
                    ui.separator();
                }
                if ui
                    .add_enabled(self.model.is_some(), egui::Button::new(t("+ 새 클립", "+ New Clip")))
                    .on_hover_text("키가 없는 새 동작을 만듭니다. 자세를 처음부터 잡을 때 씁니다.")
                    .on_disabled_hover_text("먼저 모델을 불러오세요.")
                    .clicked()
                {
                    ui.close();
                    let name = format!("Clip_{}", self.stacks.len() + 1);
                    self.add_clips("새 클립", vec![LayerStack::from_base(Clip::new_empty(name, 2.0, 60.0))]);
                }
                if ui
                    .add_enabled(has_stack, egui::Button::new(t("복제", "Duplicate")))
                    .on_hover_text("지금 동작을 레이어까지 통째로 복사해 새 동작으로 만듭니다. 원래 것을 남겨 두고 바꿔 볼 때 씁니다.")
                    .on_disabled_hover_text("복제할 클립이 없습니다.")
                    .clicked()
                {
                    ui.close();
                    self.abandon_clip_edits(self.active_stack);
                    if let Some(mut dup) = self.current_stack().cloned() {
                        dup.base.name = format!("{}_copy", dup.base.name);
                        // The copy is another clip: its intent and checks start over.
                        dup.receipt = 0;
                        let source = self.active_stack;
                        let dest = self.stacks.len();
                        self.add_clips("클립 복제", vec![dup]);
                        for p in &mut self.attached_props {
                            let copy: Vec<_> = p.tracks.iter().filter(|t| Some(t.clip) == source).cloned().collect();
                            p.tracks.extend(copy.into_iter().map(|mut t| { t.clip = dest; t }));
                        }
                        self.sync_prop_tracks_to_side();
                        self.status_msg = "클립 복제 완료".to_string();
                    }
                }
                if ui
                    .add_enabled(has_stack, egui::Button::new(t("삭제", "Delete")))
                    .on_hover_text("지금 동작을 목록에서 지웁니다. 되돌리기(Ctrl+Z)로 다시 살릴 수 있습니다.")
                    .on_disabled_hover_text("삭제할 클립이 없습니다.")
                    .clicked()
                {
                    ui.close();
                    if let Some(idx) = self.active_stack {
                        if idx < self.stacks.len() {
                            self.abandon_clip_edits(Some(idx));
                            let gone = self.stacks.remove(idx);
                            let layout = Some(Box::new(self.stage_layout()));
                            self.clips_moved(idx, 1, 0);
                            self.record_project("클립 삭제", UndoStep::Clips { at: idx, remove: 0, insert: vec![gone], active: Some(Some(idx)), layout });
                            self.active_stack = if self.stacks.is_empty() {
                                None
                            } else {
                                Some(idx.min(self.stacks.len() - 1))
                            };
                            self.playing = false;
                            self.play_time = 0.0;
                            self.reset_clip_view();
                            self.sync_working_pose();
                            self.status_msg = format!("클립 삭제 완료 (복구: {})", self.prefs.shortcuts.text(Action::Undo));
                        }
                    }
                }
            })
            .on_hover_text("동작의 이름, 길이, 1초당 프레임 수를 바꾸고, 새 동작을 만들거나 복사하고 지웁니다.");

            // ---- moving through time
            ui.separator();
            if ui
                .add_enabled(has_stack, egui::Button::new(t("◀ 키", "◀ Key")))
                .on_hover_text(format!("{} ({})", t("고른 본의 바로 앞 키로 이동합니다. 선택이 없으면 모든 본에서 찾습니다.", "Jump to the previous key on selected bones, or all bones with no selection."), self.prefs.shortcuts.text(Action::PrevKey)))
                .on_disabled_hover_text(t("클립이 없습니다.", "Open a clip first."))
                .clicked()
            {
                self.jump_to_key(false);
            }
            if ui
                .add_enabled(has_stack, egui::Button::new("◀ 1F"))
                .on_hover_text(format!("1프레임 이전으로 이동 (단축키: {})", self.prefs.shortcuts.text(Action::PrevFrame)))
                .on_disabled_hover_text("클립이 없습니다.")
                .clicked()
            {
                self.step_frame(-1);
            }
            ui.toggle_value(&mut self.reverse, t("◀ 역재생", "◀ Reverse"))
                .on_hover_text(t("재생 방향을 바꿉니다. 시작점에서 역재생하면 구간 끝부터 재생합니다.", "Reverse direction. From the start, play backwards from the end."));
            ui.toggle_value(&mut self.ping_pong, t("⇄ 왕복", "⇄ Ping-pong"))
                .on_hover_text(t("작업 구간 또는 클립 양끝에서 방향을 바꿔 계속 재생합니다. 반복 설정보다 우선합니다.", "Keep reversing at range or clip ends. Overrides repeat."));
            let play_txt = if self.playing { t("■ 멈춤", "■ Pause") } else { t("▶ 재생", "▶ Play") };
            if ui
                .add_enabled(has_stack, egui::Button::new(play_txt).min_size(egui::vec2(68., 0.)))
                .on_hover_text(format!("애니메이션 재생/일시정지 (단축키: {})", self.prefs.shortcuts.text(Action::PlayPause)))
                .on_disabled_hover_text("재생할 클립이 없습니다.")
                .clicked()
            {
                self.run_action(Action::PlayPause, &ctx);
            }
            if ui
                .add_enabled(has_stack, egui::Button::new("1F ▶"))
                .on_hover_text(format!("1프레임 다음으로 이동 (단축키: {})", self.prefs.shortcuts.text(Action::NextFrame)))
                .on_disabled_hover_text("클립이 없습니다.")
                .clicked()
            {
                self.step_frame(1);
            }
            if ui
                .add_enabled(has_stack, egui::Button::new(t("키 ▶", "Key ▶")))
                .on_hover_text(format!("{} ({})", t("고른 본의 바로 다음 키로 이동합니다. 선택이 없으면 모든 본에서 찾습니다.", "Jump to the next key on selected bones, or all bones with no selection."), self.prefs.shortcuts.text(Action::NextKey)))
                .on_disabled_hover_text(t("클립이 없습니다.", "Open a clip first."))
                .clicked()
            {
                self.jump_to_key(true);
            }

            crate::lang::sticky_combo("play_speed", format!("{:.2}x", self.playback_speed), 58.0)
                .show_ui(ui, |ui| {
                    for spd in [0.25_f32, 0.5, 1.0, 2.0] {
                        if ui.selectable_value(&mut self.playback_speed, spd, format!("{spd:.2}x"))
                            .on_hover_text(t("재생 속도만 바꿉니다. 작업실 줄에서 이 방에만 적용할 수 있습니다.", "Change preview speed. Use the room bar to limit changes to this room.")).changed() {
                            self.save_view_defaults();
                        }
                    }
                })
                .response
                .on_hover_text(crate::lang::playback_speed_tip())
                .on_disabled_hover_text(crate::lang::playback_speed_tip());
            if let Some(st) = self.current_stack() {
                let (label, worst) = format_timeline_counter(self.play_time, st.duration(), st.fps());
                let font = egui::TextStyle::Monospace.resolve(ui.style());
                let slot_w = ui.painter().layout_no_wrap(worst, font, egui::Color32::WHITE).size().x.ceil() + 4.0;
                ui.add_sized(
                    [slot_w, ui.spacing().interact_size.y],
                    egui::Label::new(egui::RichText::new(label).monospace())
                        .wrap_mode(egui::TextWrapMode::Extend)
                        .selectable(false),
                )
                .on_hover_text("지금 프레임 / 전체 프레임 수 (지금 시각, 초)");
            }

            // ---- the one range every range tool uses
            if self.shown(Feature::WorkRange) {
                ui.separator();
                ui.checkbox(&mut self.use_work_range, t("작업 구간", "Work Range"))
                    .on_hover_text("켜면 이 구간만 반복 재생하고, 구간만 남기기·부드럽게·구간 고정·물리·양손 잡기가 이 구간에만 적용됩니다. 끄면 클립 전체입니다.");
                if ui
                    .add_enabled(has_stack, egui::Button::new(t("[ 시작", "[ In")))
                    .on_hover_text(format!("지금 시간을 작업 구간의 시작으로 정합니다 (단축키: {}).", self.prefs.shortcuts.text(Action::RangeIn)))
                    .on_disabled_hover_text("클립이 없습니다.")
                    .clicked()
                {
                    self.run_action(Action::RangeIn, &ctx);
                }
                if ui
                    .add_enabled(has_stack, egui::Button::new(t("끝 ]", "Out ]")))
                    .on_hover_text(format!("지금 시간을 작업 구간의 끝으로 정합니다 (단축키: {}).", self.prefs.shortcuts.text(Action::RangeOut)))
                    .on_disabled_hover_text("클립이 없습니다.")
                    .clicked()
                {
                    self.run_action(Action::RangeOut, &ctx);
                }
                if self.work_range_on() {
                    let fps = self.clip_fps();
                    let (a, b) = self.tool_range();
                    ui.weak(format!("{}~{}F", (a * fps).round() as i64, (b * fps).round() as i64));
                }
            }

            // ---- writing keys
            ui.separator();
            let can_key_action = self.has_any_bone_selected();
            if ui
                .add_enabled(can_key_action, egui::Button::new(t("◆ 키 찍기", "◆ Key")))
                .on_hover_text(format!("선택한 본(들)(전체 본 선택 시 전신)의 현재 포즈를 키프레임으로 기록합니다 (단축키: {}).", self.prefs.shortcuts.text(Action::KeySelected)))
                .on_disabled_hover_text("먼저 본을 선택하세요.")
                .clicked()
            {
                self.key_selected_bones_at_current_time();
            }
            let can_del_key = has_stack && (can_key_action || !self.selected_keys.is_empty());
            if ui
                .add_enabled(can_del_key, egui::Button::new(t("키 지우기", "Delete Key")))
                .on_hover_text(format!("박스 선택된 키가 있으면 모두 삭제하고, 아니면 현재 시간의 선택 본(전체 본 선택 시 전신) 키를 삭제합니다 (단축키: {}).", self.prefs.shortcuts.text(Action::DeleteKeys)))
                .on_disabled_hover_text("클립과 삭제할 키/본을 선택하세요.")
                .clicked()
                && !self.delete_selected_keys()
            {
                self.delete_keys_at_current_time(self.all_bones_selected);
            }
            sticky_menu(ui, t("키 ▼", "Keys ▼"), |ui| {
                if ui
                    .add_enabled(self.model.is_some(), egui::Button::new(t("전체 본에 키 찍기", "Key All Bones")).shortcut_text(self.prefs.shortcuts.text(Action::KeyAll)))
                    .on_hover_text("지금 프레임에 온몸의 모든 본 자세를 키로 저장합니다. 이 자세를 확실히 남길 때 씁니다.")
                    .on_disabled_hover_text("먼저 모델을 불러오세요.")
                    .clicked()
                {
                    self.key_all_bones_at_current_time();
                }
                if self.shown(Feature::StretchButtons) {
                    ui.separator();
                    let sel_bounds = self.selected_key_time_bounds();
                    let can_stretch_sel = has_stack && sel_bounds.is_some();
                    if ui
                        .add_enabled(can_stretch_sel, egui::Button::new(t("◀ 선택 구간 줄이기", "◀ Shrink Selection")))
                        .on_hover_text("고른 구간을 20%쯤(적어도 1프레임) 줄여 그 부분을 빠르게 만듭니다. 고른 상자 양끝의 ◀/▶를 끌면 원하는 만큼 직접 줄일 수 있습니다.")
                        .on_disabled_hover_text("타임라인 아래쪽을 끌어 2프레임 이상 구간을 먼저 고르세요.")
                        .clicked()
                    {
                        self.apply_quick_stretch_selected(0.8);
                    }
                    if ui
                        .add_enabled(can_stretch_sel, egui::Button::new(t("선택 구간 늘리기 ▶", "Stretch Selection ▶")))
                        .on_hover_text("고른 구간을 25%쯤(적어도 1프레임) 늘려 그 부분을 느리게 만듭니다. 고른 상자 양끝의 ◀/▶를 끌면 원하는 만큼 직접 늘릴 수 있습니다.")
                        .on_disabled_hover_text("타임라인 아래쪽을 끌어 2프레임 이상 구간을 먼저 고르세요.")
                        .clicked()
                    {
                        self.apply_quick_stretch_selected(1.25);
                    }
                    if ui
                        .add_enabled(can_stretch_sel, egui::Button::new(t("선택 구간을 전체 본으로 넓히기", "Extend Selection to All Bones")))
                        .on_hover_text("고른 시간 구간을 모든 본의 줄로 넓힙니다. 그다음 늘리거나 줄이면 온몸 동작이 함께 바뀝니다.")
                        .on_disabled_hover_text("타임라인 아래쪽을 끌어 2프레임 이상 구간을 먼저 고르세요.")
                        .clicked()
                    {
                        if let Some((t_mn, t_mx)) = sel_bounds {
                            self.expand_selection_to_all_bones_in_range(t_mn, t_mx);
                        }
                    }
                }
            })
            .on_hover_text("온몸에 키를 찍거나, 고른 구간을 줄이고 늘려 그 부분의 빠르기를 바꿉니다.");

            if self.shown(Feature::Markers) {
                let marker_count = self.current_stack().map_or(0, |s| s.markers.len());
                let (mut jump_to, mut delete_idx, mut rename, mut add) = (None, None, None, false);
                sticky_menu(ui, format!("{} ({marker_count}) ▼", t("마커", "Markers")), |ui| {
                    for (action, label) in [(Action::PrevMarker, t("이전 마커", "Previous marker")), (Action::NextMarker, t("다음 마커", "Next marker"))] {
                        if ui.add_enabled(marker_count > 0, egui::Button::new(label).shortcut_text(self.prefs.shortcuts.text(action)))
                            .on_hover_text(t("재생을 멈추고 이 방향의 가까운 마커로 이동합니다.", "Stop at the nearest marker in this direction."))
                            .on_disabled_hover_text(t("먼저 마커를 추가하세요.", "Add a marker first.")).clicked() {
                            self.jump_to_marker(action == Action::NextMarker);
                        }
                    }
                    add = ui
                        .add_enabled(has_stack, egui::Button::new(t("+ 지금 시간에 마커", "+ Marker Here")).shortcut_text(self.prefs.shortcuts.text(Action::AddMarker)))
                        .on_hover_text("'발 닿음', '타격'처럼 중요한 순간을 표시해 둡니다. 이름에 적은 말은 AI도 읽습니다(list_markers).")
                        .on_disabled_hover_text("먼저 클립을 선택하거나 새로 만드세요.")
                        .clicked();
                    if let Some(st) = self.current_stack() {
                        let fps = f64::from(st.fps().max(1.0));
                        for (i, m) in st.markers.iter().enumerate() {
                            ui.horizontal(|ui| {
                                let mut name = m.name.clone();
                                let edit = ui.add(egui::TextEdit::singleline(&mut name).desired_width(150.0));
                                if edit.on_hover_text("마커 이름").changed() {
                                    rename = Some((i, name));
                                }
                                if ui
                                    .button(format!("{}F", (m.time * fps).round() as i64))
                                    .on_hover_text("이 마커 시간으로 이동")
                                    .clicked()
                                {
                                    jump_to = Some(m.time);
                                }
                                if ui.small_button("×").on_hover_text("마커 삭제").clicked() {
                                    delete_idx = Some(i);
                                }
                            });
                        }
                    }
                })
                .on_hover_text("'발 닿음', '타격'처럼 중요한 순간에 표시(마커)를 달고, 이름을 바꾸고, 옮기고, 지웁니다.");
                if let Some((i, name)) = rename {
                    self.record_run(("marker name", i), "마커 이름");
                    if let Some(st) = self.current_stack_mut() {
                        st.markers[i].auto_draft = false;
                        st.markers[i].name = name;
                    }
                }
                if add {
                    self.add_marker_at_current_time();
                }
                if let Some(time) = jump_to {
                    self.playing = false;
                    self.play_time = time;
                    self.sync_working_pose();
                }
                if let Some(i) = delete_idx {
                    self.record_history("마커 지우기");
                    if let Some(st) = self.current_stack_mut() {
                        st.markers.remove(i);
                    }
                }
            }

            ui.separator();
            if self.shown(Feature::IntentTrack) && has_stack {
                self.interval_menu(ui);
            }
            sticky_menu(ui, t("옵션 ▼", "Options ▼"), |ui| {
                ui.checkbox(&mut self.auto_key, t("자동 키", "Auto-Key"))
                    .on_hover_text("켜면 본을 움직일 때마다 지금 시각에 키가 저절로 찍힙니다. 맨 아래 줄에도 켜짐이 보입니다.");
                ui.checkbox(&mut self.looping, t("반복 재생", "Loop"))
                    .on_hover_text("끝까지 재생하면 처음부터 다시 재생합니다. 반복 동작을 볼 때 켭니다.");
                ui.checkbox(&mut self.timeline_snap_frames, t("프레임 눈금에 맞추기", "Snap to Frames"))
                    .on_hover_text("시간 막대나 키를 끌 때 프레임 눈금에 딱 맞춰 멈춥니다. 끄는 중에 Alt를 누르면 눈금 사이로도 움직입니다.");
                ui.checkbox(&mut self.timeline_ripple_scale, t("늘리고 줄일 때 뒤 키도 밀기", "Ripple"))
                    .on_hover_text("고른 구간 양끝의 ◀/▶를 끌어 늘리거나 줄일 때, 그 뒤의 키와 동작 길이도 함께 밀거나 당깁니다. 끄면 뒤쪽 키는 제자리에 있습니다.");
                ui.checkbox(&mut self.dopesheet_only_selected, t("선택한 본 트랙만 보기", "Only Selected Tracks"))
                    .on_hover_text("켜면 고른 본의 키 줄만 보여 줍니다. 본이 많아 키를 찾기 어려울 때 씁니다.");
                if ui
                    .button(t("전체 구간 보기", "Fit Whole Clip"))
                    .on_hover_text("동작 전체가 한눈에 들어오게 타임라인을 넓히거나 좁힙니다.")
                    .clicked()
                {
                    self.reset_timeline_view();
                }
            })
            .on_hover_text("자동 키 찍기, 반복 재생, 눈금에 맞추기, 타임라인 보기 방식을 정합니다.");

            if self.shown(Feature::LayersTab) {
                self.draw_timeline_layer_controls(ui);
                if !self.basic() {
                    if let Some(idx) = self.active_stack.filter(|&i| self.stacks.get(i).is_some_and(|s| s.auto_fix.enabled)) {
                        let mut cfg = self.stacks[idx].auto_fix.clone();
                        let (label, hint) = if cfg.expert_enabled {
                            (t("자동 보정 켜짐 · 끄기", "Auto fix on · Disable"),
                             t("편집 뒤 자동으로 고칩니다. 누르면 자동 보정을 끄고 보정 레이어를 지웁니다.",
                               "Corrections run after edits. Click to disable and remove the fix layer."))
                        } else {
                            (t("일반 보정 일시정지 · 끄기", "Simple fixes paused · Disable"),
                             t("기존 결과는 다음 편집까지 남습니다. 누르면 지금 지우고 일반 모드에서도 자동 보정을 끕니다.",
                               "Previous fixes stay until the next edit. Click to remove them now and disable simple fixes."))
                        };
                        if simple::button(ui, label, hint) {
                            cfg.enabled = false;
                            self.set_fixes(idx, cfg);
                        }
                    }
                }
            }
            self.manifold_timeline_button(ui);
        });
    }

    fn paint_timeline(&mut self, ui: &mut egui::Ui) -> (egui::Response, TimelineFrame) {
        ui.add_space(4.0);
        // Blender-style Timeline / Dope Sheet:
        // Top Ruler (26px) = Time Scrubbing ONLY | Bottom Body = Bone & Keyframe Editing ONLY
        let avail = ui.available_size();
        let canvas_h = avail.y.max(56.0);
        let desired_size = egui::vec2(avail.x.max(80.0), canvas_h);
        let (rect, resp) = ui.allocate_exact_size(desired_size, egui::Sense::click_and_drag());
        self.timeline_hovered = resp.hovered();
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 3.0, egui::Color32::from_rgb(24, 27, 34));
        painter.rect_stroke(
            rect,
            3.0,
            egui::Stroke::new(1.0, egui::Color32::from_rgb(55, 60, 72)),
            egui::StrokeKind::Inside,
        );

        let dur = self.current_stack().map(|s| s.duration()).unwrap_or(2.0).max(0.1);
        let fps = self.current_stack().map(|s| s.fps()).unwrap_or(60.0).max(1.0) as f64;
        if self.tl_view_end <= self.tl_view_start + 0.05 {
            self.tl_view_start = 0.0;
            self.tl_view_end = dur.max(0.2);
        }

        let show_dopesheet = canvas_h >= 72.0;
        let ruler_h = 26.0_f32;
        let hscroll_h = 9.0_f32;
        let vscroll_w = if show_dopesheet { 9.0_f32 } else { 0.0_f32 };
        let label_col_w = if show_dopesheet { 136.0_f32 } else { 0.0_f32 };
        let body_bottom = (rect.max.y - hscroll_h).max(rect.min.y + ruler_h + 18.0);
        let track_area_left = rect.min.x + label_col_w;
        let track_area_right = (rect.max.x - vscroll_w).max(track_area_left + 40.0);
        let axis = timeline_math::TimeAxis::new(
            track_area_left, track_area_right, self.tl_view_start, self.tl_view_end,
        );
        let view_start = axis.start;
        let view_span = axis.span;
        let track_w = axis.width;
        let x_for_time = |t| axis.x(t);
        let time_for_x = |x| axis.time(x);
        self.last_timeline_rect = Some(rect);
        self.last_timeline_hover_time = ui
            .ctx()
            .input(|i| i.pointer.hover_pos().or_else(|| i.pointer.interact_pos()))
            .filter(|p| rect.contains(*p))
            .map(|p| time_for_x(p.x).clamp(0.0, dur));

        // Top Ruler header background
        let ruler_rect = egui::Rect::from_min_max(
            egui::pos2(rect.min.x + 1.0, rect.min.y + 1.0),
            egui::pos2(track_area_right, rect.min.y + ruler_h),
        );
        painter.rect_filled(ruler_rect, 0.0, egui::Color32::from_rgb(18, 20, 26));

        // Active clip range shading [0, dur] vs outside range
        let x_clip_0 = x_for_time(0.0).clamp(track_area_left, track_area_right);
        let x_clip_1 = x_for_time(dur).clamp(track_area_left, track_area_right);
        if x_clip_0 > track_area_left {
            painter.rect_filled(
                egui::Rect::from_min_max(
                    egui::pos2(track_area_left, rect.min.y + ruler_h),
                    egui::pos2(x_clip_0, body_bottom),
                ),
                0.0,
                egui::Color32::from_rgba_unmultiplied(0, 0, 0, 48),
            );
        }
        if x_clip_1 < track_area_right {
            painter.rect_filled(
                egui::Rect::from_min_max(
                    egui::pos2(x_clip_1, rect.min.y + ruler_h),
                    egui::pos2(track_area_right, body_bottom),
                ),
                0.0,
                egui::Color32::from_rgba_unmultiplied(0, 0, 0, 48),
            );
        }

        // Shaded Work Range [work_start, work_end]
        if self.use_work_range && self.work_end > self.work_start + 1e-3 {
            let x0 = x_for_time(self.work_start).clamp(track_area_left, track_area_right);
            let x1 = x_for_time(self.work_end).clamp(track_area_left, track_area_right);
            if x1 > x0 {
                painter.rect_filled(
                    egui::Rect::from_min_max(
                        egui::pos2(x0, rect.min.y + 1.0),
                        egui::pos2(x1, body_bottom),
                    ),
                    0.0,
                    egui::Color32::from_rgba_unmultiplied(65, 145, 240, 28),
                );
                painter.line_segment(
                    [egui::pos2(x0, rect.min.y + 1.0), egui::pos2(x0, body_bottom)],
                    egui::Stroke::new(1.5, egui::Color32::from_rgb(90, 175, 255)),
                );
                painter.line_segment(
                    [egui::pos2(x1, rect.min.y + 1.0), egui::pos2(x1, body_bottom)],
                    egui::Stroke::new(1.5, egui::Color32::from_rgb(90, 175, 255)),
                );
            }
        }

        // Adaptive Blender-style frame ruler ticks + vertical grid lines
        let px_per_sec = track_w / view_span as f32;
        let px_per_frame = px_per_sec / fps as f32;
        let frame_steps = [1_i64, 2, 5, 10, 15, 30, 60, 120, 300, 600];
        let major_step_f = frame_steps
            .iter()
            .copied()
            .find(|&s| (s as f32) * px_per_frame >= 56.0)
            .unwrap_or(600);
        let first_f = ((view_start * fps).floor() as i64).max(0);
        let last_f = ((self.tl_view_end * fps).ceil() as i64).max(first_f);
        let start_major = (first_f / major_step_f) * major_step_f;

        if px_per_frame >= 6.0 {
            for f in first_f..=last_f {
                let x = x_for_time(f as f64 / fps);
                if x >= track_area_left && x <= track_area_right {
                    painter.line_segment(
                        [
                            egui::pos2(x, rect.min.y + ruler_h - 6.0),
                            egui::pos2(x, rect.min.y + ruler_h),
                        ],
                        egui::Stroke::new(1.0, egui::Color32::from_rgb(68, 74, 88)),
                    );
                }
            }
        }
        let mut f_cur = start_major;
        while f_cur <= last_f {
            let t = f_cur as f64 / fps;
            let x = x_for_time(t);
            if x >= track_area_left && x <= track_area_right {
                painter.line_segment(
                    [egui::pos2(x, rect.min.y + ruler_h), egui::pos2(x, body_bottom)],
                    egui::Stroke::new(1.0, egui::Color32::from_rgb(34, 38, 48)),
                );
                painter.line_segment(
                    [
                        egui::pos2(x, rect.min.y + ruler_h - 11.0),
                        egui::pos2(x, rect.min.y + ruler_h),
                    ],
                    egui::Stroke::new(1.0, egui::Color32::from_rgb(105, 112, 130)),
                );
                let lbl = if px_per_frame * major_step_f as f32 >= 95.0 {
                    format!("{f_cur} ({t:.2}s)")
                } else {
                    format!("{f_cur}")
                };
                let color = egui::Color32::from_rgb(175, 182, 198);
                let layout = |text| painter.layout_no_wrap(text, egui::FontId::monospace(10.5), color);
                let mut label = layout(lbl);
                let right = track_area_right - 4.0;
                if x + 3.0 + label.size().x > right {
                    label = layout(f_cur.to_string());
                }
                let left = (x + 3.0).min(right - label.size().x);
                if left >= track_area_left {
                    painter.galley(egui::pos2(left, rect.min.y + 4.0), label, color);
                }
            }
            f_cur += major_step_f;
        }

        if show_dopesheet {
            painter.text(
                egui::pos2(rect.min.x + 6.0, rect.min.y + ruler_h * 0.5),
                egui::Align2::LEFT_CENTER,
                t("시간 / 본", "Time / Channels"),
                egui::FontId::proportional(11.0),
                egui::Color32::from_rgb(150, 158, 175),
            );
            painter.line_segment(
                [
                    egui::pos2(track_area_left, rect.min.y),
                    egui::pos2(track_area_left, body_bottom),
                ],
                egui::Stroke::new(1.0, egui::Color32::from_rgb(62, 68, 82)),
            );
        }
        painter.line_segment(
            [
                egui::pos2(rect.min.x, rect.min.y + ruler_h),
                egui::pos2(track_area_right, rect.min.y + ruler_h),
            ],
            egui::Stroke::new(1.2, egui::Color32::from_rgb(72, 80, 98)),
        );

        // Keys marked Breakdown or Extreme, by bone, for the diamond colours below.
        let kind_marks: Vec<(usize, f64, KeyKind)> = self
            .current_stack()
            .map(|st| {
                st.active_clip()
                    .tracks
                    .iter()
                    .flat_map(|tr| tr.key_kinds.iter().filter(|(t, _)| tr.has_key_at(*t, KEY_EPS)).map(move |&(t, k)| (tr.bone_index, t, k)))
                    .collect()
            })
            .unwrap_or_default();
        let kind_of = |bi: Option<usize>, t: f64| -> KeyKind {
            // On the summary row (no bone) the strongest mark in the column wins.
            kind_marks
                .iter()
                .filter(|&&(b, kt, _)| bi.is_none_or(|bi| bi == b) && (kt - t).abs() <= KEY_EPS)
                .map(|&(_, _, k)| k)
                .max_by_key(|k| match k {
                    KeyKind::Key => 0,
                    KeyKind::Breakdown => 1,
                    KeyKind::Extreme => 2,
                })
                .unwrap_or_default()
        };
        let (all_keys, track_rows): (
            Vec<f64>,
            Vec<TrackRow>,
        ) = if let Some(st) = self.current_stack() {
            let clip = st.active_clip();
            let ak = clip.all_key_times();
            let rows = if show_dopesheet {
                clip.tracks
                    .iter()
                    .enumerate()
                    .filter(|(_, tr)| {
                        !self.dopesheet_only_selected
                            || !self.has_any_bone_selected()
                            || self.is_bone_selected(tr.bone_index)
                    })
                    .map(|(index, tr)| {
                        let name = self
                            .model
                            .as_ref()
                            .and_then(|m| m.skeleton.bones.get(tr.bone_index))
                            .map(|b| b.name.clone())
                            .unwrap_or_else(|| format!("Bone {}", tr.bone_index));
                        (tr.bone_index, name, tr.key_times(), Some(index))
                    })
                    .collect()
            } else {
                Vec::new()
            };
            (ak, rows)
        } else {
            (Vec::new(), Vec::new())
        };

        // The tracks of the selected bones come first, the rest fold away by body part, so the
        // track being worked on never has to be looked for among a hundred.
        if !self.timeline_hovered {
            self.tl_top_bones = if self.all_bones_selected { Vec::new() } else { self.render_opts.selected_bones.clone() };
        }
        let mut part_bones: Vec<Vec<usize>> = vec![Vec::new(); BodyPartGroup::ALL.len()];
        let track_rows = match &self.model {
            Some(m) if show_dopesheet && !self.dopesheet_only_selected => {
                let (mut rows, rest): (Vec<_>, Vec<_>) =
                    track_rows.into_iter().partition(|r| self.tl_top_bones.contains(&r.0));
                let body = read_body(&m.skeleton);
                let parts: Vec<_> = rest.iter().map(|r| body.parts.get(r.0).copied()).collect();
                let mut rest: Vec<Option<_>> = rest.into_iter().map(Some).collect();
                for (pi, part) in BodyPartGroup::ALL.iter().enumerate() {
                    let members: Vec<_> = (0..rest.len()).filter(|&i| parts[i] == Some(*part)).filter_map(|i| rest[i].take()).collect();
                    if members.is_empty() {
                        continue;
                    }
                    let open = self.tl_open_parts.contains(part);
                    let mut keys: Vec<f64> = members.iter().flat_map(|r| r.2.iter().copied()).collect();
                    keys.sort_by(|a, b| a.total_cmp(b));
                    keys.dedup_by(|a, b| (*a - *b).abs() <= KEY_EPS);
                    part_bones[pi] = members.iter().map(|r| r.0).collect();
                    let arrow = if open { "▼" } else { "▶" };
                    rows.push((GROUP_ROW + pi, format!("{arrow} {} ({})", part_name(*part, body.four_legged), members.len()), keys, None));
                    if open {
                        rows.extend(members);
                    }
                }
                rows
            }
            _ => track_rows,
        };
        // The bones whose keys a row shows: its own, or the whole part's on a header row.
        let row_bones = |bi: usize| if bi >= GROUP_ROW { part_bones[bi - GROUP_ROW].clone() } else { vec![bi] };

        let row_h = 19.0_f32;
        let summary_y0 = rect.min.y + ruler_h;
        let summary_cy = if show_dopesheet {
            summary_y0 + row_h * 0.5
        } else {
            (summary_y0 + body_bottom) * 0.5
        };

        // Summary Row (Row 0) — Blender amber/brown summary strip
        let summary_row_rect = egui::Rect::from_min_max(
            egui::pos2(rect.min.x + 1.0, summary_y0),
            egui::pos2(
                track_area_right,
                if show_dopesheet { summary_y0 + row_h } else { body_bottom },
            ),
        );
        painter.rect_filled(
            summary_row_rect,
            0.0,
            if self.all_bones_selected {
                egui::Color32::from_rgba_unmultiplied(150, 100, 32, 115)
            } else {
                egui::Color32::from_rgba_unmultiplied(88, 58, 26, 85)
            },
        );
        if show_dopesheet {
            painter.text(
                egui::pos2(rect.min.x + 6.0, summary_cy),
                egui::Align2::LEFT_CENTER,
                t("◆ 전체 본", "◆ All Bones"),
                egui::FontId::proportional(11.5),
                if self.all_bones_selected {
                    egui::Color32::from_rgb(255, 225, 110)
                } else {
                    egui::Color32::from_rgb(235, 210, 175)
                },
            );
            painter.line_segment(
                [
                    egui::pos2(rect.min.x + 1.0, summary_y0 + row_h),
                    egui::pos2(track_area_right, summary_y0 + row_h),
                ],
                egui::Stroke::new(1.0, egui::Color32::from_rgb(62, 54, 46)),
            );
        }

        // Selection time bounds & bone coverage for full-height Stretch Box
        let sel_time_bounds: Option<(f64, f64)> = match &self.timeline_key_action {
            Some(TimelineKeyAction::Scale { cur_min, cur_max, .. })
                if *cur_max - *cur_min > KEY_EPS =>
            {
                Some((*cur_min, *cur_max))
            }
            _ => self.selected_key_time_bounds(),
        };
        let sel_bone_set: std::collections::BTreeSet<usize> =
            self.selected_keys.iter().map(|&(b, _)| b).collect();
        let all_range_bones_selected = match (sel_time_bounds, self.current_stack()) {
            (Some((t_mn, t_mx)), Some(st)) => !st.active_clip().tracks.iter().any(|tr| {
                !sel_bone_set.contains(&tr.bone_index)
                    && tr
                        .key_times()
                        .into_iter()
                        .any(|kt| kt >= t_mn - KEY_EPS && kt <= t_mx + KEY_EPS)
            }),
            _ => false,
        };

        // Rebuild after toolbar actions. Dragging changes even uncommitted selections.
        let selection = KeySelection::new(&self.selected_keys);
        // Draw summary diamonds
        for t in &all_keys {
            let x = x_for_time(*t);
            if x < track_area_left || x > track_area_right {
                continue;
            }
            let any_sel_at_t = selection.contains(None, *t);
            let kind = kind_of(None, *t);
            if any_sel_at_t {
                let r = key_kind_radius(kind, 5.5);
                draw_diamond(&painter, egui::pos2(x, summary_cy), r + 1.0, egui::Color32::from_rgb(20, 24, 32));
                draw_diamond(&painter, egui::pos2(x, summary_cy), r, egui::Color32::from_rgb(255, 240, 85));
            } else if self.all_bones_selected {
                let (r, c) = key_kind_style(kind, 4.3, egui::Color32::from_rgb(205, 145, 52));
                draw_diamond(&painter, egui::pos2(x, summary_cy), r, c);
            } else {
                let (r, c) = key_kind_style(kind, 4.1, egui::Color32::from_rgb(198, 204, 214));
                draw_diamond(&painter, egui::pos2(x, summary_cy), r, c);
            }
        }

        // Per-bone Dope Sheet rows
        let max_rows = if show_dopesheet {
            (((body_bottom - (summary_y0 + row_h)) / row_h).floor() as usize).max(1)
        } else {
            0
        };
        let max_scroll = track_rows.len().saturating_sub(max_rows);
        self.dopesheet_scroll_row = self.dopesheet_scroll_row.min(max_scroll);

        let mut max_selected_vis_y = summary_y0 + row_h;
        if show_dopesheet {
            for (vis_ri, (bi, bname, bkeys, track_index)) in track_rows
                .iter()
                .skip(self.dopesheet_scroll_row)
                .take(max_rows)
                .enumerate()
            {
                let y0 = summary_y0 + row_h * (vis_ri as f32 + 1.0);
                let cy = y0 + row_h * 0.5;
                let bones = row_bones(*bi);
                if bones.iter().any(|b| sel_bone_set.contains(b)) {
                    max_selected_vis_y = max_selected_vis_y.max((y0 + row_h).min(body_bottom - 1.0));
                }
                let is_group = *bi >= GROUP_ROW;
                let is_sel = !is_group && self.is_bone_selected(*bi);
                if is_group {
                    painter.rect_filled(
                        egui::Rect::from_min_max(
                            egui::pos2(rect.min.x + 1.0, y0),
                            egui::pos2(track_area_right, y0 + row_h),
                        ),
                        0.0,
                        egui::Color32::from_rgba_unmultiplied(120, 150, 200, 26),
                    );
                } else if is_sel {
                    painter.rect_filled(
                        egui::Rect::from_min_max(
                            egui::pos2(rect.min.x + 1.0, y0),
                            egui::pos2(track_area_right, y0 + row_h),
                        ),
                        0.0,
                        egui::Color32::from_rgba_unmultiplied(255, 168, 38, 20),
                    );
                } else if (vis_ri + self.dopesheet_scroll_row) % 2 == 1 {
                    painter.rect_filled(
                        egui::Rect::from_min_max(
                            egui::pos2(rect.min.x + 1.0, y0),
                            egui::pos2(track_area_right, y0 + row_h),
                        ),
                        0.0,
                        egui::Color32::from_rgba_unmultiplied(255, 255, 255, 7),
                    );
                }
                let name_col = egui::Rect::from_min_max(rect.min, egui::pos2(track_area_left - 2.0, rect.max.y));
                painter.with_clip_rect(name_col.intersect(painter.clip_rect())).text(
                    egui::pos2(rect.min.x + if is_group { 4.0 } else { 14.0 }, cy),
                    egui::Align2::LEFT_CENTER,
                    crate::lang::name_tail(bname, 22),
                    egui::FontId::proportional(11.0),
                    if is_sel {
                        egui::Color32::from_rgb(255, 200, 95)
                    } else {
                        egui::Color32::from_rgb(178, 185, 200)
                    },
                );

                // Blender hold bars between identical consecutive keys
                let holds = track_index.and_then(|index| {
                    let clip = self.current_stack()?.active_clip();
                    Some(hold_intervals(clip, clip.tracks.get(index)?, bkeys))
                }).unwrap_or_default();
                for (t0, t1) in holds {
                    let x0 = x_for_time(t0).clamp(track_area_left, track_area_right);
                    let x1 = x_for_time(t1).clamp(track_area_left, track_area_right);
                    if x1 > x0 + 2.0 {
                        painter.rect_filled(
                            egui::Rect::from_min_max(
                                egui::pos2(x0, cy - 1.5),
                                egui::pos2(x1, cy + 1.5),
                            ),
                            0.0,
                            egui::Color32::from_rgba_unmultiplied(150, 195, 230, 50),
                        );
                    }
                }

                for t in bkeys {
                    let x = x_for_time(*t);
                    if x < track_area_left || x > track_area_right {
                        continue;
                    }
                    let key_sel = bones.iter().any(|&b| selection.contains(Some(b), *t));
                    let kind = kind_of(Some(*bi), *t);
                    if key_sel {
                        let r = key_kind_radius(kind, 5.3);
                        draw_diamond(&painter, egui::pos2(x, cy), r + 1.0, egui::Color32::from_rgb(22, 26, 34));
                        draw_diamond(&painter, egui::pos2(x, cy), r, egui::Color32::from_rgb(255, 240, 85));
                    } else if is_sel {
                        let (r, c) = key_kind_style(kind, 4.0, egui::Color32::from_rgb(190, 132, 48));
                        draw_diamond(&painter, egui::pos2(x, cy), r, c);
                    } else {
                        let (r, c) = key_kind_style(kind, 3.8, egui::Color32::from_rgb(142, 152, 170));
                        draw_diamond(&painter, egui::pos2(x, cy), r, c);
                    }
                }
            }
        }

        // Full-Height Selection Stretch Box & Prominent ◀ / ▶ Left/Right Grip Handles
        let sel_box_bottom = if !show_dopesheet || all_range_bones_selected {
            (body_bottom - 1.0).max(summary_y0 + row_h)
        } else {
            max_selected_vis_y.clamp(summary_y0 + row_h, (body_bottom - 1.0).max(summary_y0 + row_h))
        };
        let mut scale_handle_l: Option<f32> = None;
        let mut scale_handle_r: Option<f32> = None;
        let hover_pos_now = ui.ctx().input(|i| i.pointer.hover_pos());
        if let Some((t_mn, t_mx)) = sel_time_bounds {
            let xl = x_for_time(t_mn) - 8.0;
            let xr = x_for_time(t_mx) + 8.0;
            scale_handle_l = Some(xl);
            scale_handle_r = Some(xr);
            let clamp_l = xl.clamp(track_area_left, track_area_right);
            let clamp_r = xr.clamp(track_area_left, track_area_right);
            let is_scaling = matches!(self.timeline_key_action, Some(TimelineKeyAction::Scale { .. }));

            if clamp_r > clamp_l {
                painter.rect_filled(
                    egui::Rect::from_min_max(
                        egui::pos2(clamp_l, summary_y0 + 1.0),
                        egui::pos2(clamp_r, sel_box_bottom),
                    ),
                    2.0,
                    if is_scaling {
                        egui::Color32::from_rgba_unmultiplied(80, 195, 255, 34)
                    } else {
                        egui::Color32::from_rgba_unmultiplied(65, 175, 255, 22)
                    },
                );
                painter.rect_filled(
                    egui::Rect::from_min_max(
                        egui::pos2(clamp_l, summary_y0 + 1.0),
                        egui::pos2(clamp_r, summary_y0 + row_h - 1.0),
                    ),
                    2.0,
                    egui::Color32::from_rgba_unmultiplied(255, 210, 75, 52),
                );
                let border_col = egui::Color32::from_rgb(95, 195, 255);
                painter.line_segment(
                    [egui::pos2(clamp_l, summary_y0 + 1.0), egui::pos2(clamp_r, summary_y0 + 1.0)],
                    egui::Stroke::new(1.5, border_col),
                );
                painter.line_segment(
                    [egui::pos2(clamp_l, sel_box_bottom), egui::pos2(clamp_r, sel_box_bottom)],
                    egui::Stroke::new(1.5, border_col),
                );
            }

            let over_l = hover_pos_now.is_some_and(|p| {
                p.y >= summary_y0 && p.y <= sel_box_bottom && (p.x - xl).abs() <= 6.5
            });
            let over_r = hover_pos_now.is_some_and(|p| {
                p.y >= summary_y0 && p.y <= sel_box_bottom && (p.x - xr).abs() <= 6.5
            });
            for (hx, is_left, hot) in [(xl, true, over_l), (xr, false, over_r)] {
                if hx >= track_area_left - 2.0 && hx <= track_area_right + 2.0 {
                    let bar_col = if is_scaling || hot {
                        egui::Color32::from_rgb(255, 245, 145)
                    } else {
                        egui::Color32::from_rgb(255, 212, 68)
                    };
                    let handle_rect = egui::Rect::from_min_max(
                        egui::pos2(hx - 3.5, summary_y0 + 1.0),
                        egui::pos2(hx + 3.5, sel_box_bottom),
                    );
                    painter.rect_filled(handle_rect, 2.0, bar_col);
                    let mid_y = (summary_y0 + row_h + sel_box_bottom) * 0.5;
                    if sel_box_bottom - (summary_y0 + row_h) >= 24.0 {
                        painter.line_segment(
                            [egui::pos2(hx - 1.0, mid_y - 7.0), egui::pos2(hx - 1.0, mid_y + 7.0)],
                            egui::Stroke::new(1.0, egui::Color32::from_rgb(35, 32, 24)),
                        );
                        painter.line_segment(
                            [egui::pos2(hx + 1.0, mid_y - 7.0), egui::pos2(hx + 1.0, mid_y + 7.0)],
                            egui::Stroke::new(1.0, egui::Color32::from_rgb(35, 32, 24)),
                        );
                    }
                    painter.text(
                        egui::pos2(hx, summary_cy),
                        egui::Align2::CENTER_CENTER,
                        if is_left { "◀" } else { "▶" },
                        egui::FontId::proportional(9.5),
                        egui::Color32::from_rgb(24, 24, 30),
                    );
                }
            }

            // Live frame-span badge centered along the top of the Selection Stretch Box
            let f_mn = (t_mn * fps).round() as i64;
            let f_mx = (t_mx * fps).round() as i64;
            let span_f = (f_mx - f_mn).max(1);
            let badge_text = if let Some(TimelineKeyAction::Scale {
                orig_min, orig_max, ..
            }) = &self.timeline_key_action
            {
                let orig_f = ((*orig_max - *orig_min) * fps).round().max(1.0) as i64;
                let ratio = (t_mx - t_mn) / (*orig_max - *orig_min).max(1e-4);
                let diff_f = span_f - orig_f;
                format!("{orig_f}F → {span_f}F ({ratio:.2}x · {diff_f:+}F)")
            } else if all_range_bones_selected {
                format!("전체 · {f_mn}..{f_mx}F ({span_f}F)")
            } else {
                format!("{}본 · {f_mn}..{f_mx}F ({span_f}F)", sel_bone_set.len())
            };
            let pill_w = (badge_text.len() as f32 * 6.2 + 12.0).min((track_area_right - track_area_left - 8.0).max(40.0));
            let pill_cx = ((clamp_l + clamp_r) * 0.5)
                .clamp(track_area_left + pill_w * 0.5 + 4.0, track_area_right - pill_w * 0.5 - 4.0);
            let pill_rect = egui::Rect::from_center_size(
                egui::pos2(pill_cx, summary_cy),
                egui::vec2(pill_w, 15.0),
            );
            painter.rect_filled(
                pill_rect,
                3.0,
                if is_scaling {
                    egui::Color32::from_rgba_unmultiplied(30, 95, 165, 230)
                } else {
                    egui::Color32::from_rgba_unmultiplied(24, 30, 42, 215)
                },
            );
            painter.text(
                pill_rect.center(),
                egui::Align2::CENTER_CENTER,
                badge_text,
                egui::FontId::monospace(10.0),
                egui::Color32::from_rgb(255, 236, 130),
            );
        }

        // Right vertical scrollbar & bottom horizontal scrollbar
        let vscroll_rect = egui::Rect::from_min_max(
            egui::pos2(track_area_right, summary_y0),
            egui::pos2(rect.max.x - 1.0, body_bottom),
        );
        let hscroll_rect = egui::Rect::from_min_max(
            egui::pos2(track_area_left, body_bottom),
            egui::pos2(track_area_right, rect.max.y - 1.0),
        );
        if show_dopesheet {
            painter.rect_filled(vscroll_rect, 0.0, egui::Color32::from_rgb(18, 20, 26));
            if max_scroll > 0 {
                let vh = vscroll_rect.height().max(12.0);
                let thumb_h = ((max_rows as f32 / track_rows.len() as f32) * vh).max(18.0);
                let frac = self.dopesheet_scroll_row as f32 / max_scroll as f32;
                let ty = vscroll_rect.min.y + frac * (vh - thumb_h);
                painter.rect_filled(
                    egui::Rect::from_min_max(
                        egui::pos2(vscroll_rect.min.x + 1.5, ty),
                        egui::pos2(vscroll_rect.max.x - 1.5, ty + thumb_h),
                    ),
                    3.0,
                    egui::Color32::from_rgb(110, 120, 138),
                );
            }
        }
        painter.rect_filled(hscroll_rect, 0.0, egui::Color32::from_rgb(18, 20, 26));
        let total_t_max = dur.max(self.tl_view_end).max(0.2);
        let total_t_min = 0.0_f64.min(self.tl_view_start);
        let total_t_span = (total_t_max - total_t_min).max(0.1);
        let hw = hscroll_rect.width().max(20.0);
        let h_thumb_w = ((view_span / total_t_span) as f32 * hw).clamp(24.0, hw);
        let h_frac = ((self.tl_view_start - total_t_min) / (total_t_span - view_span).max(1e-4)).clamp(0.0, 1.0) as f32;
        let hx = hscroll_rect.min.x + h_frac * (hw - h_thumb_w);
        painter.rect_filled(
            egui::Rect::from_min_max(
                egui::pos2(hx, hscroll_rect.min.y + 1.5),
                egui::pos2(hx + h_thumb_w, hscroll_rect.max.y - 1.5),
            ),
            3.0,
            egui::Color32::from_rgb(110, 120, 138),
        );

        // Paint only. Key, marker and ruler hit testing stays with the timeline.
        if let Some((start, end)) = self.manifold_range() {
            let x0 = x_for_time(start).clamp(track_area_left, track_area_right);
            let x1 = x_for_time(end).clamp(track_area_left, track_area_right);
            if x1 > x0 {
                let y = rect.min.y + ruler_h;
                painter.rect_filled(egui::Rect::from_min_max(egui::pos2(x0, y - 4.0), egui::pos2(x1, y)),
                    0.0, egui::Color32::from_rgb(156, 142, 245));
            }
        }

        // Markers: orange line through the tracks, flag + name in the ruler
        let marker_color = egui::Color32::from_rgb(240, 160, 60);
        for m in self.current_stack().map(|s| s.markers.as_slice()).unwrap_or_default() {
            let x = x_for_time(m.time);
            if x < track_area_left || x > track_area_right {
                continue;
            }
            painter.line_segment(
                [egui::pos2(x, rect.min.y + ruler_h), egui::pos2(x, body_bottom)],
                egui::Stroke::new(1.0, marker_color.gamma_multiply(0.55)),
            );
            let tip = egui::pos2(x, rect.min.y + ruler_h);
            painter.add(egui::Shape::convex_polygon(
                vec![tip, egui::pos2(x - 4.5, tip.y - 7.0), egui::pos2(x + 4.5, tip.y - 7.0)],
                marker_color,
                egui::Stroke::NONE,
            ));
            // Backed label so it stays readable over the frame numbers.
            let galley =
                painter.layout_no_wrap(m.name.clone(), egui::FontId::proportional(10.0), marker_color);
            let label_pos = egui::pos2(x + 5.0, rect.min.y + 2.0);
            painter.rect_filled(
                egui::Rect::from_min_size(label_pos, galley.size()).expand(1.5),
                2.0,
                egui::Color32::from_rgb(18, 20, 26),
            );
            painter.galley(label_pos, galley, marker_color);
        }

        // Blender-style Blue Playhead Line + Top Frame Badge
        let ph_x = x_for_time(self.play_time);
        if ph_x >= track_area_left && ph_x <= track_area_right {
            painter.line_segment(
                [egui::pos2(ph_x, rect.min.y + ruler_h), egui::pos2(ph_x, body_bottom)],
                egui::Stroke::new(1.8, egui::Color32::from_rgb(72, 150, 250)),
            );
            let cur_f = (self.play_time * fps).round() as i64;
            let badge_txt = format!("{cur_f}");
            let badge_w = (badge_txt.len() as f32 * 7.5 + 12.0).max(26.0);
            let badge_rect = egui::Rect::from_center_size(
                egui::pos2(
                    ph_x.clamp(track_area_left + badge_w * 0.5, track_area_right - badge_w * 0.5),
                    rect.min.y + ruler_h * 0.5,
                ),
                egui::vec2(badge_w, 18.0),
            );
            painter.rect_filled(badge_rect, 4.0, egui::Color32::from_rgb(56, 132, 238));
            painter.text(
                badge_rect.center(),
                egui::Align2::CENTER_CENTER,
                badge_txt,
                egui::FontId::monospace(11.0),
                egui::Color32::WHITE,
            );
        }

        // Draw active Box Select marquee rectangle
        if let (Some(p0), Some(p1)) = (self.box_select_start, self.box_select_cur) {
            let sel_rect = egui::Rect::from_two_pos(p0, p1);
            painter.rect_filled(
                sel_rect,
                1.0,
                egui::Color32::from_rgba_unmultiplied(80, 165, 255, 45),
            );
            painter.rect_stroke(
                sel_rect,
                1.0,
                egui::Stroke::new(1.2, egui::Color32::from_rgb(110, 190, 255)),
                egui::StrokeKind::Inside,
            );
        }

        // Hover cursor feedback for stretch handles and selection header grab bar
        if let Some(hpos) = hover_pos_now {
            if rect.contains(hpos) {
                let over_handle = (hpos.y >= summary_y0 && hpos.y <= sel_box_bottom)
                    && (scale_handle_l.is_some_and(|lx| (hpos.x - lx).abs() <= 6.5)
                        || scale_handle_r.is_some_and(|rx| (hpos.x - rx).abs() <= 6.5));
                let over_header = (hpos.y >= summary_y0 && hpos.y <= summary_y0 + row_h)
                    && scale_handle_l.is_some_and(|lx| hpos.x > lx + 6.5)
                    && scale_handle_r.is_some_and(|rx| hpos.x < rx - 6.5);
                if over_handle || matches!(self.timeline_key_action, Some(TimelineKeyAction::Scale { .. })) {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
                } else if over_header {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
                }
            }
        }

        (resp, TimelineFrame {
            axis, dur, fps, show_dopesheet, track_area_left, track_area_right, body_bottom,
            summary_y0, row_h, max_scroll, max_rows, sel_time_bounds, scale_handle_l,
            scale_handle_r, sel_box_bottom, vscroll_rect, hscroll_rect, total_t_min, total_t_max,
            all_keys, track_rows, part_bones,
        })
    }

    fn timeline_input(&mut self, ui: &mut egui::Ui, resp: egui::Response, frame: TimelineFrame) {
        let ctx = ui.ctx().clone();
        let TimelineFrame {
            axis, dur, fps, show_dopesheet, track_area_left, track_area_right, body_bottom,
            summary_y0, row_h, max_scroll, max_rows, sel_time_bounds, scale_handle_l,
            scale_handle_r, sel_box_bottom, vscroll_rect, hscroll_rect, total_t_min, total_t_max,
            all_keys, track_rows, part_bones,
        } = frame;
        let view_span = axis.span;
        let track_w = axis.width;
        let x_for_time = |t| axis.x(t);
        let time_for_x = |x| axis.time(x);
        let row_bones = |bi: usize| if bi >= GROUP_ROW { part_bones[bi - GROUP_ROW].clone() } else { vec![bi] };
        let (shift_down, ctrl_down, alt_down) = ui.ctx().input(|i| {
            (
                i.modifiers.shift,
                i.modifiers.ctrl || i.modifiers.command,
                i.modifiers.alt,
            )
        });

        // 1. Mouse Wheel: Horizontal Time Zoom (over tracks) or Vertical Bone Scroll (over channel list or Shift+Wheel)
        if resp.hovered() {
            // egui hands Shift+wheel over as sideways scrolling.
            let wheel = ui.ctx().input(|i| i.smooth_scroll_delta);
            let wheel_y = if shift_down { wheel.x + wheel.y } else { wheel.y };
            if wheel_y != 0.0 {
                let hover_x = ui
                    .ctx()
                    .input(|i| i.pointer.hover_pos())
                    .map(|p| p.x)
                    .unwrap_or(axis.left);
                if show_dopesheet && (hover_x < track_area_left || shift_down) {
                    if max_scroll > 0 {
                        // One notch arrives spread over many frames, so count points, not frames.
                        self.timeline_wheel_accum_y -= wheel_y;
                        let step = (self.timeline_wheel_accum_y / row_h).trunc() as isize;
                        self.timeline_wheel_accum_y -= step as f32 * row_h;
                        self.dopesheet_scroll_row =
                            (self.dopesheet_scroll_row as isize + step).clamp(0, max_scroll as isize) as usize;
                    }
                } else {
                    (self.tl_view_start, self.tl_view_end) = axis.zoom(hover_x, wheel_y, dur);
                }
            }
        }

        // 2. MMB or RMB Drag: 2D Pan (Horizontal Time + Vertical Bone Scroll)
        if resp.dragged_by(egui::PointerButton::Middle)
            || (self.timeline_key_action.is_none() && resp.dragged_by(egui::PointerButton::Secondary))
        {
            let delta = resp.drag_delta();
            if delta.x.abs() > 0.01 {
                let dt_pan = -(delta.x as f64 / track_w as f64) * view_span;
                let new_start = (self.tl_view_start + dt_pan).max(-0.5);
                self.tl_view_start = new_start;
                self.tl_view_end = new_start + view_span;
            }
            if show_dopesheet && max_scroll > 0 && delta.y.abs() > 0.01 {
                self.timeline_pan_accum_y -= delta.y;
                let row_delta = (self.timeline_pan_accum_y / row_h).trunc() as isize;
                if row_delta != 0 {
                    self.timeline_pan_accum_y -= row_delta as f32 * row_h;
                    self.dopesheet_scroll_row =
                        (self.dopesheet_scroll_row as isize + row_delta).clamp(0, max_scroll as isize) as usize;
                }
            }
        } else {
            self.timeline_pan_accum_y = 0.0;
        }

        // Double-click MMB resets timeline view zoom
        if resp.double_clicked_by(egui::PointerButton::Middle) {
            self.reset_timeline_view();
        }

        // 3. Right-click (without drag) opens a menu for what is under the cursor
        if self.timeline_key_action.is_none() && !self.rmb_cancel {
            if let Some(pos) = resp.interact_pointer_pos().filter(|_| resp.secondary_clicked()) {
                let near = |keys: &[f64]| keys.iter().copied().find(|&kt| (x_for_time(kt) - pos.x).abs() <= 7.5);
                let in_tracks = pos.x >= track_area_left && pos.x <= track_area_right;
                let key = if in_tracks && show_dopesheet && pos.y > summary_y0 + row_h {
                    let vis_ri = ((pos.y - (summary_y0 + row_h)) / row_h).floor() as usize;
                    track_rows
                        .get(vis_ri + self.dopesheet_scroll_row)
                        .and_then(|(bi, _, bkeys, _)| near(bkeys).map(|kt| (*bi, kt)))
                } else {
                    None
                };
                let column = if in_tracks && pos.y > summary_y0 && pos.y <= summary_y0 + row_h {
                    near(&all_keys)
                } else {
                    None
                };
                let time = ((time_for_x(pos.x.max(track_area_left)) * fps).round() / fps).clamp(0.0, dur);
                self.tl_menu = Some(TlMenu { time, key, column });
            }
            enum Pick {
                DeleteKey(usize, f64),
                DeleteColumn(f64),
                DeleteSelected,
                Go,
                KeyHere,
                MarkerHere,
                RangeIn,
                RangeOut,
                Fit,
            }
            let mut pick = None;
            if let Some(m) = self.tl_menu {
                resp.context_menu(|ui| {
                    if let Some((bi, kt)) = m.key {
                        if ui
                            .button(t("이 키 지우기", "Delete This Key"))
                            .on_hover_text("마우스로 가리킨 키 하나만 지웁니다.")
                            .clicked()
                        {
                            pick = Some(Pick::DeleteKey(bi, kt));
                        }
                    }
                    if let Some(kt) = m.column {
                        if ui
                            .button(t("이 시간의 전체 본 키 지우기", "Delete Every Key at This Time"))
                            .on_hover_text("이 프레임에 있는 모든 본의 키를 한꺼번에 지웁니다. 잘못 찍은 프레임을 통째로 없앨 때 씁니다.")
                            .clicked()
                        {
                            pick = Some(Pick::DeleteColumn(kt));
                        }
                    }
                    if self.selected_keys.len() > 1
                        && ui
                            .button(format!("{} ({})", t("선택한 키 지우기", "Delete Selected Keys"), self.selected_keys.len()))
                            .on_hover_text("타임라인에서 골라 둔 키들을 한꺼번에 지웁니다.")
                            .clicked()
                    {
                        pick = Some(Pick::DeleteSelected);
                    }
                    if m.key.is_some() || m.column.is_some() || self.selected_keys.len() > 1 {
                        ui.separator();
                    }
                    let frame = (m.time * fps).round() as i64;
                    if ui
                        .button(format!("{} ({frame}F)", t("여기로 이동", "Go Here")))
                        .on_hover_text("재생 위치를 클릭한 프레임으로 바로 옮깁니다.")
                        .clicked()
                    {
                        pick = Some(Pick::Go);
                    }
                    if ui
                        .add_enabled(self.has_any_bone_selected(), egui::Button::new(t("여기에 키 찍기", "Key Here")))
                        .on_hover_text("고른 본의 지금 자세를 클릭한 프레임에 키로 저장합니다.")
                        .on_disabled_hover_text("먼저 본을 선택하세요.")
                        .clicked()
                    {
                        pick = Some(Pick::KeyHere);
                    }
                    let has_clip = self.active_stack.is_some();
                    if ui
                        .add_enabled(has_clip, egui::Button::new(t("여기에 마커", "Marker Here")))
                        .on_hover_text("클릭한 시각에 타임라인 마커를 찍습니다.")
                        .on_disabled_hover_text("먼저 클립을 여세요.")
                        .clicked()
                    {
                        pick = Some(Pick::MarkerHere);
                    }
                    ui.separator();
                    if ui
                        .add_enabled(has_clip, egui::Button::new(t("여기를 작업 구간 시작으로", "Work Range Starts Here")))
                        .on_hover_text("누른 시각을 작업 구간의 시작으로 잡습니다. 작업 구간은 반복 재생과 다듬기 도구가 쓰는 범위입니다.")
                        .on_disabled_hover_text("먼저 클립을 여세요.")
                        .clicked()
                    {
                        pick = Some(Pick::RangeIn);
                    }
                    if ui
                        .add_enabled(has_clip, egui::Button::new(t("여기를 작업 구간 끝으로", "Work Range Ends Here")))
                        .on_hover_text("누른 시각을 작업 구간의 끝으로 잡습니다. 작업 구간은 반복 재생과 다듬기 도구가 쓰는 범위입니다.")
                        .on_disabled_hover_text("먼저 클립을 여세요.")
                        .clicked()
                    {
                        pick = Some(Pick::RangeOut);
                    }
                    if ui
                        .button(t("전체 구간 보기", "Fit Whole Clip"))
                        .on_hover_text("동작 전체가 한눈에 들어오게 타임라인을 넓히거나 좁힙니다.")
                        .clicked()
                    {
                        pick = Some(Pick::Fit);
                    }
                });
            }
            if let (Some(pick), Some(m)) = (pick, self.tl_menu) {
                if matches!(pick, Pick::Go | Pick::KeyHere | Pick::MarkerHere | Pick::RangeIn | Pick::RangeOut) {
                    self.playing = false;
                    self.play_time = m.time;
                    self.sync_working_pose();
                }
                match pick {
                    Pick::DeleteKey(bi, kt) => {
                        let bones = row_bones(bi);
                        self.record_history("키 지우기");
                        if let Some(st) = self.current_stack_mut() {
                            for &b in &bones {
                                st.active_clip_mut().remove_bone_key(b, kt, KEY_EPS);
                            }
                        }
                        self.selected_keys.retain(|&(b, st)| !bones.contains(&b) || (st - kt).abs() > KEY_EPS);
                        self.sync_working_pose();
                        self.status_msg = format!("키 삭제 ({})", frames_txt(kt, fps));
                    }
                    Pick::DeleteColumn(kt) => {
                        let col_items = self.collect_all_bone_keys_at(kt);
                        if !col_items.is_empty() {
                            self.record_history("세로줄 키 지우기");
                            let mut removed = 0;
                            if let Some(st) = self.current_stack_mut() {
                                let clip = st.active_clip_mut();
                                for (bi, key_time) in col_items {
                                    if clip.remove_bone_key(bi, key_time, KEY_EPS) {
                                        removed += 1;
                                    }
                                }
                            }
                            self.selected_keys.clear();
                            self.sync_working_pose();
                            self.status_msg = format!("{} 전체 키 {removed}개 삭제", frames_txt(kt, fps));
                        }
                    }
                    Pick::DeleteSelected => {
                        self.delete_selected_keys();
                    }
                    Pick::Go => {}
                    Pick::KeyHere => self.key_selected_bones_at_current_time(),
                    Pick::MarkerHere => self.add_marker_at_current_time(),
                    Pick::RangeIn => self.run_action(Action::RangeIn, &ctx),
                    Pick::RangeOut => self.run_action(Action::RangeOut, &ctx),
                    Pick::Fit => self.reset_timeline_view(),
                }
            }
        }

        // 4. Left Channel List Click / Double-Click
        if show_dopesheet
            && (resp.clicked_by(egui::PointerButton::Primary)
                || resp.double_clicked_by(egui::PointerButton::Primary))
        {
            if let Some(pos) = resp.interact_pointer_pos() {
                if pos.x < track_area_left && pos.y >= summary_y0 && pos.y <= body_bottom {
                    if pos.y <= summary_y0 + row_h {
                        let next = !self.all_bones_selected;
                        self.select_all_bones(next);
                        if next {
                            self.toggle_select_all_keys_in_clip();
                        } else {
                            self.selected_keys.clear();
                        }
                    } else {
                        let vis_ri = ((pos.y - (summary_y0 + row_h)) / row_h).floor() as usize;
                        if let Some((bi, _, bkeys, _)) = track_rows.get(vis_ri + self.dopesheet_scroll_row) {
                            if *bi >= GROUP_ROW {
                                let part = BodyPartGroup::ALL[*bi - GROUP_ROW];
                                match self.tl_open_parts.iter().position(|x| *x == part) {
                                    Some(i) => {
                                        self.tl_open_parts.remove(i);
                                    }
                                    None => self.tl_open_parts.push(part),
                                }
                            } else if resp.double_clicked_by(egui::PointerButton::Primary) {
                                if shift_down || ctrl_down {
                                    self.add_bones_to_selection(&[*bi], Some(*bi));
                                    for &kt in bkeys {
                                        if !self.has_key_selected(*bi, kt) {
                                            self.selected_keys.push((*bi, kt));
                                        }
                                    }
                                } else {
                                    self.select_single_bone(Some(*bi));
                                    self.selected_keys = bkeys.iter().map(|&kt| (*bi, kt)).collect();
                                }
                                self.status_msg = format!("본 트랙 전체 키 {}개 선택", self.selected_keys.len());
                            } else if shift_down || ctrl_down {
                                self.toggle_bone_selection(*bi);
                            } else if !self.all_bones_selected
                                && self.render_opts.selected_bones.len() == 1
                                && self.render_opts.selected_bone == Some(*bi)
                            {
                                self.select_single_bone(None);
                            } else {
                                self.select_single_bone(Some(*bi));
                            }
                        }
                    }
                }
            }
        }

        // 5. Primary Press / Drag Start: Strict Zone Dispatch
        let primary_pressed = ui.ctx().input(|i| i.pointer.primary_pressed());
        let primary_down = ui.ctx().input(|i| i.pointer.primary_down());

        // Handle modal G / Shift+D / S confirmation on primary click first
        let mut consumed_modal_click = false;
        let is_modal_action = matches!(
            &self.timeline_key_action,
            Some(TimelineKeyAction::Move { modal: true, .. })
                | Some(TimelineKeyAction::Scale {
                    edge: ScaleEdge::ModalFromRight,
                    ..
                })
        );
        if is_modal_action && primary_pressed && resp.hovered() {
            match self.timeline_key_action.take() {
                Some(TimelineKeyAction::Move {
                    base_stack,
                    duplicate,
                    items,
                    changed,
                    ..
                }) => {
                    if changed {
                        let label = if duplicate { "키 복제" } else { "키 옮기기" };
                        self.record_clip(label, base_stack);
                        self.status_msg = if duplicate {
                            format!("키 {}개 복제 확정", items.len())
                        } else {
                            format!("키 {}개 이동 확정", items.len())
                        };
                    }
                }
                Some(TimelineKeyAction::Scale {
                    base_stack,
                    orig_min,
                    orig_max,
                    cur_min,
                    cur_max,
                    changed,
                    ..
                }) if changed => {
                    self.record_clip("키 간격 바꾸기", base_stack);
                    if cur_max > self.tl_view_end {
                        self.tl_view_end = cur_max + 0.1;
                    }
                    let orig_f = ((orig_max - orig_min) * fps).round().max(1.0) as i64;
                    let new_f = ((cur_max - cur_min) * fps).round().max(1.0) as i64;
                    let ratio = (cur_max - cur_min) / (orig_max - orig_min).max(1e-4);
                    self.status_msg =
                        format!("구간 길이 확정: {orig_f}F → {new_f}F ({ratio:.2}x)");
                }
                Some(TimelineKeyAction::Scale { .. }) | None => {}
            }
            consumed_modal_click = true;
        }

        if !consumed_modal_click && primary_pressed && resp.hovered() {
            if let Some(pos) = ui.ctx().input(|i| i.pointer.interact_pos()) {
                if show_dopesheet && max_scroll > 0 && vscroll_rect.contains(pos) {
                    self.tl_vscroll_dragging = true;
                } else if hscroll_rect.contains(pos) {
                    self.tl_hscroll_dragging = true;
                } else if pos.y <= summary_y0 && pos.x >= track_area_left && pos.x <= track_area_right {
                    // TOP ZONE: Plain LMB = Playhead Scrubbing; Shift+LMB = Full-Clip Range Box Select
                    if self.active_stack.is_some() {
                        if shift_down {
                            let start_p = egui::pos2(pos.x, summary_y0 + 2.0);
                            self.box_select_start = Some(start_p);
                            self.box_select_cur = Some(start_p);
                        } else {
                            self.timeline_scrubbing = true;
                            self.playing = false;
                            let snapped = self.snap_time_if_enabled(time_for_x(pos.x), alt_down);
                            self.play_time = snapped.clamp(0.0, dur);
                            self.sync_working_pose();
                        }
                    }
                }
            }
        }

        // Continue Top-Ruler Scrubbing or Scrollbar Drags while LMB is held
        if self.timeline_scrubbing {
            if primary_down {
                if let Some(pos) = ui.ctx().input(|i| i.pointer.interact_pos()) {
                    let snapped = self.snap_time_if_enabled(time_for_x(pos.x), alt_down);
                    self.play_time = snapped.clamp(0.0, dur);
                    self.sync_working_pose();
                }
            } else {
                self.timeline_scrubbing = false;
            }
        }
        if self.tl_vscroll_dragging {
            if primary_down && max_scroll > 0 {
                if let Some(pos) = ui.ctx().input(|i| i.pointer.interact_pos()) {
                    let frac = ((pos.y - vscroll_rect.min.y) / vscroll_rect.height().max(1.0)).clamp(0.0, 1.0);
                    self.dopesheet_scroll_row = (frac * max_scroll as f32).round() as usize;
                }
            } else {
                self.tl_vscroll_dragging = false;
            }
        }
        if self.tl_hscroll_dragging {
            if primary_down {
                if let Some(pos) = ui.ctx().input(|i| i.pointer.interact_pos()) {
                    let frac = ((pos.x - hscroll_rect.min.x) / hscroll_rect.width().max(1.0)).clamp(0.0, 1.0) as f64;
                    let max_start = (total_t_max - view_span).max(total_t_min);
                    self.tl_view_start = total_t_min + frac * (max_start - total_t_min);
                    self.tl_view_end = self.tl_view_start + view_span;
                }
            } else {
                self.tl_hscroll_dragging = false;
            }
        }

        // 6. Bottom Body Drag Start (Full-Height Stretch Handles, Selected Key/Header Move, or Default Box Select)
        if !consumed_modal_click
            && !self.timeline_scrubbing
            && !self.tl_vscroll_dragging
            && !self.tl_hscroll_dragging
            && self.timeline_key_action.is_none()
            && self.box_select_start.is_none()
            && resp.drag_started_by(egui::PointerButton::Primary)
            && self.active_stack.is_some()
        {
            if let Some(pos) = resp.interact_pointer_pos() {
                if pos.y > summary_y0
                    && pos.y <= body_bottom
                    && pos.x >= track_area_left
                    && pos.x <= track_area_right
                {
                    let mut started_action = false;

                    // (a) Full-Height Selection Stretch Handles ◀ / ▶
                    if let (Some((t_mn, t_mx)), Some(lx), Some(rx)) =
                        (sel_time_bounds, scale_handle_l, scale_handle_r)
                    {
                        if pos.y <= sel_box_bottom {
                            let edge_opt = if (pos.x - rx).abs() <= 6.5 {
                                Some(ScaleEdge::Right)
                            } else if (pos.x - lx).abs() <= 6.5 {
                                Some(ScaleEdge::Left)
                            } else {
                                None
                            };
                            if let Some(edge) = edge_opt {
                                if let Some(base) = self.current_stack().cloned() {
                                    let has_before = self.has_keys_before_on_selected_bones(t_mn);
                                    self.timeline_key_action = Some(TimelineKeyAction::Scale {
                                        edge,
                                        orig_min: t_mn,
                                        orig_max: t_mx,
                                        start_mouse_x: pos.x,
                                        orig_play_time: self.play_time,
                                        orig_range: (self.work_start,self.work_end),
                                        has_keys_before_min: has_before,
                                        items: self.selected_keys.clone(),
                                        base_stack: base,
                                        changed: false,
                                        cur_min: t_mn,
                                        cur_max: t_mx,
                                    });
                                    self.stop_playing();
                                    started_action = true;
                                }
                            }
                        }
                    }

                    // In Simple mode the first drag can also pick a diamond.
                    if self.basic() && !started_action {
                        let hit = if pos.y <= summary_y0 + row_h {
                            all_keys.iter().find(|&&kt| (x_for_time(kt) - pos.x).abs() <= 7.5)
                                .map(|&kt| self.collect_all_bone_keys_at(kt))
                        } else {
                            let ri = ((pos.y - summary_y0 - row_h) / row_h).floor() as usize;
                            track_rows.get(ri + self.dopesheet_scroll_row).and_then(|(bi,_,keys,_)|
                                keys.iter().find(|&&kt| (x_for_time(kt) - pos.x).abs() <= 7.5)
                                    .map(|&kt| vec![(*bi,kt)]))
                        };
                        if let Some(items) = hit {
                            if !items.iter().any(|&(bi,kt)| self.has_key_selected(bi,kt)) {
                                self.selected_keys = items;
                            }
                        }
                    }
                    // (b) Drag Already-Selected Key Diamond or Selection Summary Header -> Move / Shift+Drag Duplicate
                    if !started_action && !self.selected_keys.is_empty() {
                        let mut move_anchor: Option<f64> = None;
                        if show_dopesheet && pos.y > summary_y0 + row_h {
                            let vis_ri = ((pos.y - (summary_y0 + row_h)) / row_h).floor() as usize;
                            if let Some((bi, _, bkeys, _)) =
                                track_rows.get(vis_ri + self.dopesheet_scroll_row)
                            {
                                let bones = row_bones(*bi);
                                if let Some(&kt) = bkeys.iter().find(|&&t| {
                                    (x_for_time(t) - pos.x).abs() <= 7.5 && bones.iter().any(|&b| self.has_key_selected(b, t))
                                }) {
                                    move_anchor = Some(kt);
                                }
                            }
                        } else if pos.y <= summary_y0 + row_h {
                            if let Some(&kt) = all_keys.iter().find(|&&t| {
                                (x_for_time(t) - pos.x).abs() <= 7.5
                                    && self
                                        .selected_keys
                                        .iter()
                                        .any(|&(_, st)| (st - t).abs() <= KEY_EPS)
                            }) {
                                move_anchor = Some(kt);
                            } else if scale_handle_l.is_some_and(|lx| pos.x > lx + 6.5)
                                && scale_handle_r.is_some_and(|rx| pos.x < rx - 6.5)
                            {
                                move_anchor = Some(time_for_x(pos.x));
                            }
                        }
                        if let (Some(anchor), Some(base)) = (move_anchor, self.current_stack().cloned()) {
                            self.timeline_key_action = Some(TimelineKeyAction::Move {
                                anchor_time: anchor,
                                items: self.selected_keys.clone(),
                                duplicate: shift_down,
                                modal: false,
                                base_stack: base,
                                changed: false,
                            });
                            self.stop_playing();
                            started_action = true;
                        }
                    }

                    // (c) Unselected area or empty space -> ALWAYS Blender Box Select!
                    if !started_action {
                        self.box_select_start = Some(pos);
                        self.box_select_cur = Some(pos);
                    }
                }
            }
        }

        // 7. Bottom Body Single Click (Select Key / Toggle Shift+Click / Clear Selection on Empty)
        if !consumed_modal_click
            && !self.timeline_scrubbing
            && !self.tl_vscroll_dragging
            && !self.tl_hscroll_dragging
            && self.timeline_key_action.is_none()
            && self.box_select_start.is_none()
            && resp.clicked_by(egui::PointerButton::Primary)
            && self.active_stack.is_some()
        {
            if let Some(pos) = resp.interact_pointer_pos() {
                if pos.y > summary_y0
                    && pos.y <= body_bottom
                    && pos.x >= track_area_left
                    && pos.x <= track_area_right
                {
                    let over_stretch_handle = pos.y <= sel_box_bottom
                        && (scale_handle_l.is_some_and(|lx| (pos.x - lx).abs() <= 6.5)
                            || scale_handle_r.is_some_and(|rx| (pos.x - rx).abs() <= 6.5));
                    let over_sel_header = pos.y <= summary_y0 + row_h
                        && scale_handle_l.is_some_and(|lx| pos.x > lx + 6.5)
                        && scale_handle_r.is_some_and(|rx| pos.x < rx - 6.5);

                    let mut hit_items: Vec<(usize, f64)> = Vec::new();
                    if !over_stretch_handle {
                        if show_dopesheet && pos.y > summary_y0 + row_h {
                            let vis_ri = ((pos.y - (summary_y0 + row_h)) / row_h).floor() as usize;
                            if let Some((bi, _, bkeys, _)) =
                                track_rows.get(vis_ri + self.dopesheet_scroll_row)
                            {
                                if let Some(&kt) = bkeys
                                    .iter()
                                    .find(|&&t| (x_for_time(t) - pos.x).abs() <= 7.5)
                                {
                                    if *bi < GROUP_ROW {
                                        self.select_single_bone(Some(*bi));
                                    }
                                    let bones = row_bones(*bi);
                                    hit_items = self.collect_all_bone_keys_at(kt);
                                    hit_items.retain(|(b, _)| bones.contains(b));
                                }
                            }
                        } else if let Some(&kt) = all_keys
                            .iter()
                            .find(|&&t| (x_for_time(t) - pos.x).abs() <= 7.5)
                        {
                            hit_items = self.collect_all_bone_keys_at(kt);
                        }
                    }

                    if !hit_items.is_empty() {
                        if shift_down {
                            for item in hit_items {
                                if let Some(p) = self
                                    .selected_keys
                                    .iter()
                                    .position(|&(b, t)| b == item.0 && (t - item.1).abs() <= KEY_EPS)
                                {
                                    self.selected_keys.remove(p);
                                } else {
                                    self.selected_keys.push(item);
                                }
                            }
                        } else {
                            self.selected_keys = hit_items;
                        }
                        self.status_msg = format!("키 {}개 선택됨", self.selected_keys.len());
                    } else if !shift_down && !ctrl_down && !over_stretch_handle && !over_sel_header {
                        self.selected_keys.clear();
                    }
                }
            }
        }

        self.update_key_drag(ui, axis, fps, primary_down, alt_down);

        // 9. Active Box Select Update & Commit (Shift = add, Ctrl = subtract, plain = replace)
        if let Some(p0) = self.box_select_start {
            if primary_down {
                if let Some(pos) = ui.ctx().input(|i| i.pointer.interact_pos()) {
                    self.box_select_cur = Some(pos);
                }
            } else {
                if let Some(p1) = self.box_select_cur.take() {
                    let r = egui::Rect::from_two_pos(p0, p1);
                    if r.width() > 3.0 || r.height() > 3.0 {
                        let t_min = time_for_x(r.min.x);
                        let t_max = time_for_x(r.max.x);
                        let mut picked: Vec<(usize, f64)> = Vec::new();
                        let touches_summary = !show_dopesheet || r.min.y <= summary_y0 + row_h;
                        if touches_summary {
                            if let Some(st) = self.current_stack() {
                                for tr in &st.active_clip().tracks {
                                    if self.dopesheet_only_selected
                                        && self.has_any_bone_selected()
                                        && !self.is_bone_selected(tr.bone_index)
                                    {
                                        continue;
                                    }
                                    for kt in tr.key_times() {
                                        if kt >= t_min - KEY_EPS && kt <= t_max + KEY_EPS {
                                            picked.push((tr.bone_index, kt));
                                        }
                                    }
                                }
                            }
                        } else {
                            for (vis_ri, (bi, _, bkeys, _)) in track_rows
                                .iter()
                                .skip(self.dopesheet_scroll_row)
                                .take(max_rows)
                                .enumerate()
                            {
                                // The box takes a row when it touches the row's diamonds.
                                let cy = summary_y0 + row_h * (vis_ri as f32 + 1.5);
                                if cy + 5.0 < r.min.y || cy - 5.0 > r.max.y {
                                    continue;
                                }
                                let in_box = |kt: f64| kt >= t_min - KEY_EPS && kt <= t_max + KEY_EPS;
                                if *bi >= GROUP_ROW {
                                    let bones = row_bones(*bi);
                                    if let Some(st) = self.current_stack() {
                                        for tr in st.active_clip().tracks.iter().filter(|tr| bones.contains(&tr.bone_index)) {
                                            picked.extend(tr.key_times().into_iter().filter(|&kt| in_box(kt)).map(|kt| (tr.bone_index, kt)));
                                        }
                                    }
                                } else {
                                    picked.extend(bkeys.iter().filter(|&&kt| in_box(kt)).map(|&kt| (*bi, kt)));
                                }
                            }
                            // An open part is in the box twice: its header and its bones.
                            picked.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)));
                            picked.dedup();
                        }

                        if ctrl_down {
                            self.selected_keys.retain(|&(b, t)| {
                                !picked.iter().any(|&(pb, pt)| pb == b && (pt - t).abs() <= KEY_EPS)
                            });
                        } else if shift_down {
                            for item in picked {
                                if !self.has_key_selected(item.0, item.1) {
                                    self.selected_keys.push(item);
                                }
                            }
                        } else {
                            self.selected_keys = picked;
                        }
                        self.status_msg = format!(
                            "키 {}개 선택됨 (드래그 이동 · Shift+드래그 복제 · 끝 핸들 스케일)",
                            self.selected_keys.len()
                        );
                    }
                }
                self.box_select_start = None;
            }
        }
    }

    fn update_key_drag(&mut self, ui: &egui::Ui, axis: TimeAxis, fps: f64, primary_down: bool, alt_down: bool) {
        // 8. Active Key Move / Modal Grab / Stretch-Shrink Scale Update
        if self.timeline_key_action.is_some() {
            let cancel_action = ui.ctx().input(|i| {
                i.key_pressed(egui::Key::Escape) || i.pointer.secondary_pressed()
            });
            let enter_confirm = ui.ctx().input(|i| i.key_pressed(egui::Key::Enter));

            if cancel_action {
                self.rmb_cancel = true;
                let restore = match self.timeline_key_action.take() {
                    Some(TimelineKeyAction::Move { base_stack, items, .. }) => {
                        Some((base_stack, items, None))
                    }
                    Some(TimelineKeyAction::Scale {
                        base_stack,
                        items,
                        orig_play_time, orig_range,
                        ..
                    }) => {
                        (self.work_start,self.work_end) = orig_range;
                        Some((base_stack, items, Some(orig_play_time)))
                    }
                    None => None,
                };
                if let (Some(idx), Some((base, orig_items, orig_pt))) = (self.active_stack, restore) {
                    if idx < self.stacks.len() {
                        self.stacks[idx] = base;
                    }
                    self.selected_keys = orig_items;
                    if let Some(pt) = orig_pt {
                        self.play_time = pt;
                    }
                    self.sync_working_pose();
                }
                self.status_msg = "키 편집 취소됨".to_string();
            } else {
                let is_modal = matches!(
                    self.timeline_key_action,
                    Some(TimelineKeyAction::Move { modal: true, .. })
                        | Some(TimelineKeyAction::Scale {
                            edge: ScaleEdge::ModalFromRight,
                            ..
                        })
                );
                let still_active = if is_modal { !enter_confirm } else { primary_down };
                let cursor_pos = ui.ctx().input(|i| i.pointer.hover_pos().or(i.pointer.interact_pos()));

                if still_active {
                    if let (Some(pos), Some(idx)) = (cursor_pos, self.active_stack) {
                        let snap_fps = (self.timeline_snap_frames && !alt_down).then_some(fps as f32);
                        let ripple = self.timeline_ripple_scale;
                        match self.timeline_key_action.as_mut() {
                            Some(TimelineKeyAction::Move {
                                anchor_time,
                                items,
                                duplicate,
                                base_stack,
                                changed,
                                ..
                            }) => {
                                let dt = timeline_math::move_delta(
                                    items, axis.time(pos.x), *anchor_time, snap_fps,
                                );
                                if dt.abs() > 1e-5 {
                                    *changed = true;
                                }
                                let mut next_stack = base_stack.clone();
                                if next_stack.auto_fix.enabled { next_stack.set_auto_fix_muted(true); }
                                next_stack
                                    .active_clip_mut()
                                    .batch_transform_keys(items, dt, *duplicate, KEY_EPS);
                                if idx < self.stacks.len() {
                                    self.stacks[idx] = next_stack;
                                    self.selected_keys = items
                                        .iter()
                                        .map(|&(b, t)| (b, (t + dt).max(0.0)))
                                        .collect();
                                    self.sync_working_pose();
                                }
                            }
                            Some(TimelineKeyAction::Scale {
                                edge,
                                orig_min,
                                orig_max,
                                start_mouse_x,
                                orig_play_time,
                                has_keys_before_min,
                                items,
                                base_stack,
                                changed,
                                cur_min,
                                cur_max, ..
                            }) => {
                                let range = timeline_math::ScaleRange { min: *orig_min, max: *orig_max };
                                let orig_span = range.span();
                                let (new_start, new_end) = range.drag(
                                    *edge, axis.delta(pos.x - *start_mouse_x), fps,
                                    snap_fps.is_some(), ripple, *has_keys_before_min,
                                );

                                *cur_min = new_start;
                                *cur_max = new_end;
                                if (new_start - *orig_min).abs() > 1e-5
                                    || (new_end - *orig_max).abs() > 1e-5
                                {
                                    *changed = true;
                                }

                                let old_dur = base_stack.duration();
                                let mut next_stack = base_stack.clone();
                                if next_stack.auto_fix.enabled { next_stack.set_auto_fix_muted(true); }
                                let updated = next_stack.active_clip_mut().stretch_key_region(
                                    items,
                                    new_start,
                                    new_end,
                                    ripple,
                                    snap_fps,
                                    KEY_EPS,
                                );
                                Self::sync_layer_durations_on_stack(&mut next_stack);
                                let new_dur = next_stack.duration();
                                if idx < self.stacks.len() {
                                    self.stacks[idx] = next_stack;
                                    self.selected_keys = updated;
                                    let next_pt = range.playhead(*orig_play_time, new_start, new_end, ripple);
                                    self.play_time = next_pt.clamp(0.0, new_dur);
                                    if (self.work_end - old_dur).abs() < 1e-3 {
                                        self.work_end = new_dur;
                                    } else {
                                        self.work_end = self.work_end.min(new_dur);
                                    }
                                    self.sync_working_pose();
                                    let orig_f = (orig_span * fps).round().max(1.0) as i64;
                                    let new_f = ((new_end - new_start) * fps).round().max(1.0) as i64;
                                    let ratio = (new_end - new_start) / orig_span;
                                    let diff_f = new_f - orig_f;
                                    self.status_msg = format!(
                                        "구간 조절 중: {orig_f}F → {new_f}F ({ratio:.2}x, {diff_f:+}F){}",
                                        if ripple { " · 뒤 키도 함께 밉니다" } else { "" }
                                    );
                                }
                            }
                            None => {}
                        }
                    }
                } else {
                    match self.timeline_key_action.take() {
                        Some(TimelineKeyAction::Move {
                            base_stack,
                            duplicate,
                            items,
                            changed,
                            ..
                        }) => {
                            if changed {
                                let label = if duplicate { "키 복제" } else { "키 옮기기" };
                                self.record_clip(label, base_stack);
                                self.status_msg = if duplicate {
                                    format!("키 {}개 복제 완료", items.len())
                                } else {
                                    format!("키 {}개 이동 완료", items.len())
                                };
                            }
                        }
                        Some(TimelineKeyAction::Scale {
                            base_stack,
                            orig_min,
                            orig_max,
                            cur_min,
                            cur_max,
                            changed,
                            ..
                        }) if changed => {
                            self.record_clip("키 간격 바꾸기", base_stack);
                            if cur_max > self.tl_view_end {
                                self.tl_view_end = cur_max + 0.1;
                            }
                            let orig_f = ((orig_max - orig_min) * fps).round().max(1.0) as i64;
                            let new_f = ((cur_max - cur_min) * fps).round().max(1.0) as i64;
                            let ratio = (cur_max - cur_min) / (orig_max - orig_min).max(1e-4);
                            self.status_msg = format!(
                                "구간 길이 변경 완료: {orig_f}F → {new_f}F ({ratio:.2}x)"
                            );
                        }
                        Some(TimelineKeyAction::Scale { .. }) | None => {}
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{regression_app, TEST_DEVICE};
    use super::*;

    fn frame(
        app: &mut AnimApp,
        ctx: &egui::Context,
        width: f32,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(width, 900.),
                )),
                events,
                ..Default::default()
            },
            |ui| app.draw_timeline_panel(ui),
        );
        out.textures_delta.clear();
        out
    }

    fn text_center(out: &egui::FullOutput, label: &str) -> Option<egui::Pos2> {
        out.shapes.iter().find_map(|shape| match &shape.shape {
            egui::Shape::Text(text) if text.galley.text() == label => {
                Some(text.visual_bounding_rect().center())
            }
            _ => None,
        })
    }

    #[test]
    fn disabled_key_button_explains_missing_clip_in_both_languages() {
        let _device = TEST_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
        let mut app = regression_app();
        app.stacks.clear();
        app.active_stack = None;
        let previous = crate::lang::is_english();
        for (english, label, hint) in [
            (false, "◀ 키", "클립이 없습니다."),
            (true, "◀ Key", "Open a clip first."),
        ] {
            crate::lang::set_english(english);
            let ctx = egui::Context::default();
            ctx.global_style_mut(|style| style.interaction.tooltip_delay = 0.);
            let out = frame(&mut app, &ctx, 520., vec![]);
            let center = text_center(&out, label);
            crate::lang::set_english(previous);
            let pos = center.expect(label);
            crate::lang::set_english(english);
            let mut found = false;
            for _ in 0..5 {
                let out = frame(&mut app, &ctx, 520., vec![egui::Event::PointerMoved(pos)]);
                found |= text_center(&out, hint).is_some();
            }
            crate::lang::set_english(previous);
            assert!(found, "{hint}");
        }
    }

    #[test]
    fn playback_click_selects_without_editing_layers_in_both_modes() {
        let _device = TEST_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
        for (mode, fps) in [(UiMode::Simple, 30.), (UiMode::Expert, 60.)] {
            let mut app = regression_app();
            app.stacks[0] = LayerStack::from_base(Clip::new_empty("click", 2., fps));
            let stack = &mut app.stacks[0];
            let layer = stack.add_layer("user correction", LayerMode::Override);
            stack.active_layer = Some(layer);
            stack
                .active_clip_mut()
                .set_bone_key(0, 1., Transform::IDENTITY, KEY_EPS);
            let original = stack.clone();
            app.change_mode(mode);
            app.playing = true;
            app.tl_view_start = 0.;
            app.tl_view_end = 2.;
            let ctx = egui::Context::default();
            frame(&mut app, &ctx, 1600., vec![]);
            let rect = app.last_timeline_rect.unwrap();
            let axis = TimeAxis::new(rect.left() + 136., rect.right() - 9., 0., 2.);
            let pos = egui::pos2(axis.x(1.), rect.top() + 35.);
            for pressed in [true, false] {
                frame(
                    &mut app,
                    &ctx,
                    1600.,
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
            assert!(app.playing);
            assert_eq!(app.selected_keys, [(0, 1.)]);
            assert_eq!(app.stacks[0], original);
            assert!(!app.history.can_undo());

            // Cross egui's drag threshold while still over the diamond, then move ten frames.
            app.timeline_snap_frames = true;
            let button = |pos, pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            };
            frame(&mut app, &ctx, 1600., vec![button(pos, true)]);
            frame(
                &mut app,
                &ctx,
                1600.,
                vec![egui::Event::PointerMoved(pos + egui::vec2(7., 0.))],
            );
            let target = egui::pos2(axis.x(1. + 10.2 / fps as f64), pos.y);
            frame(
                &mut app,
                &ctx,
                1600.,
                vec![egui::Event::PointerMoved(target)],
            );
            frame(&mut app, &ctx, 1600., vec![button(target, false)]);
            assert!(!app.playing);
            let times = app.stacks[0].active_clip().bone_key_times(0);
            assert_eq!(times.len(), 1);
            assert!((times[0] - 1. - 10. / fps as f64).abs() < 1e-6);
            app.step_history(true).unwrap();
            app.change_mode(UiMode::Expert);
            assert_eq!(app.stacks[0], original);
            assert!(!app.history.can_undo());
        }
    }
}

#[test]
fn audit_key_index_matches_linear_selection_at_boundaries() {
    for keys in [vec![], vec![(1, 3.), (0, 0.), (1, -1.), (0, 0.), (0, 0.1)]] {
        let index = KeySelection::new(&keys);
        for b in [None, Some(0), Some(1), Some(99)] {
            for t in [-1., 0., 0.1, 3.] {
                for edge in [t - KEY_EPS, t, t + KEY_EPS] {
                    for q in [edge.next_down(), edge, edge.next_up()] {
                        let old = keys.iter().any(|&(k, x)| b.is_none_or(|v| v == k) && (x - q).abs() <= KEY_EPS);
                        assert_eq!(index.contains(b, q), old);
                    }
                }
            }
        }
    }
}

#[test]
fn audit_visible_holds_match_clip_sampling() {
    check_hold_intervals(false);
}

#[test]
fn audit_time_holds_keep_per_axis_tangents_and_refresh_after_a_key_edit() {
    check_hold_intervals(true);
}

#[cfg(test)]
fn check_hold_intervals(tangents: bool) {
    use anim_core::curve::{ChannelTangent, KeyTangentSet, TangentMode};
    let mut clip = anim_core::Clip::new_empty("holds", 2., 60.);
    let mut tr = anim_core::Track::new(1);
    tr.translations = vec![(0., Vec3::ZERO), (0.5, Vec3::ZERO), (1., Vec3::X), (2., Vec3::X)];
    tr.rotations = vec![(0., Quat::IDENTITY), (1., -Quat::IDENTITY), (1.5, Quat::from_rotation_x(1.))];
    if tangents {
        let flat = Some(ChannelTangent::with_mode(TangentMode::Flat));
        let axes = [flat, None, None];
        let key = KeyTangentSet { t: axes, r: axes, ..Default::default() };
        tr.key_tangents = vec![(0., key), (1., key)];
    }
    clip.tracks = vec![anim_core::Track::new(0), tr];
    for mode in [anim_core::Interpolation::Smooth, anim_core::Interpolation::Linear, anim_core::Interpolation::Step] {
        clip.interpolation = mode;
        let track = &clip.tracks[1];
        let times = track.key_times();
        let expected: Vec<_> = times.windows(2).filter_map(|p| {
            let (a, b, c) = clip.sample_track_transform(1, p[0])?;
            let (x, y, z) = clip.sample_track_transform(1, p[1])?;
            ((a? - x?).length() < 1e-4 && b?.dot(y?).abs() > 0.99995 && c == z).then_some((p[0], p[1]))
        }).collect();
        assert!(!expected.is_empty());
        assert_eq!(hold_intervals(&clip, track, &times), expected);
    }
    if tangents {
        let times = clip.tracks[1].key_times();
        let before = hold_intervals(&clip, &clip.tracks[1], &times);
        clip.tracks[1].rotations[1].1 = Quat::from_rotation_x(0.6);
        assert_ne!(hold_intervals(&clip, &clip.tracks[1], &times), before);
    }
}
