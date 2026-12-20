//! Facial Morph Targets (Blendshapes) + WAV Audio Track Waveform + Auto Lip-Sync & Auto Blink UI.

use std::collections::BTreeMap;

use anim_core::{
    apply_auto_lipsync, evaluate_morph_weights, generate_auto_blinks, load_wav_audio,
    sample_morph_track, upsert_morph_key, AudioTrack, LayerStack, Model,
};
use eframe::egui;

use crate::lang::t;

const KEY_EPS: f64 = 1e-3;

#[derive(Default)]
pub struct FacialAudioUiState {
    pub audio: Option<AudioTrack>,
    pub morph_search: String,
    pub blink_interval: f64,
    pub last_applied_weights: BTreeMap<String, f32>,
}

pub struct FacialAudioResult {
    pub edited: bool,
    pub undo_label: Option<&'static str>,
    pub status_msg: Option<String>,
    pub morphs_dirty: bool,
}

impl Default for FacialAudioResult {
    fn default() -> Self {
        Self {
            edited: false,
            undo_label: None,
            status_msg: None,
            morphs_dirty: false,
        }
    }
}

impl FacialAudioUiState {
    pub fn new() -> Self {
        Self {
            audio: None,
            morph_search: String::new(),
            blink_interval: 3.5,
            last_applied_weights: BTreeMap::new(),
        }
    }

    pub fn draw_panel(
        &mut self,
        ui: &mut egui::Ui,
        model: &Model,
        stack: &mut LayerStack,
        play_time: f64,
    ) -> FacialAudioResult {
        let mut res = FacialAudioResult::default();
        let morph_names = model.morph_target_names();

        let collapsing = ui.collapsing(
            format!(
                "{} ({})",
                t("표정(블렌드셰이프) · 오디오 · 자동 립싱크", "Facial Morphs · Audio · Lip-Sync"),
                morph_names.len()
            ),
            |ui| {
                // --- Audio Track & Waveform ---
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .small_button(t("+ WAV 오디오 불러오기...", "+ Load WAV Audio..."))
                        .on_hover_text("대사·효과음 WAV 파일을 불러와 파형을 보고 자동 립싱크에 사용합니다.")
                        .clicked()
                    {
                        if let Some(p) = rfd::FileDialog::new()
                            .add_filter("WAV Audio", &["wav"])
                            .pick_file()
                        {
                            match load_wav_audio(&p) {
                                Ok(tr) => {
                                    res.status_msg = Some(format!(
                                        "오디오 로드: {} ({:.2}s, {}Hz)",
                                        tr.name,
                                        tr.duration_sec(),
                                        tr.sample_rate
                                    ));
                                    self.audio = Some(tr);
                                }
                                Err(e) => res.status_msg = Some(e),
                            }
                        }
                    }
                    if self.audio.is_some()
                        && ui
                            .small_button(t("오디오 제거", "Remove"))
                            .on_hover_text("현재 불러온 WAV 오디오 트랙을 제거합니다.")
                            .clicked()
                    {
                        self.audio = None;
                    }
                });

                if let Some(audio) = &mut self.audio {
                    ui.horizontal(|ui| {
                        ui.label(format!("🔊 {} ({:.2}s)", audio.name, audio.duration_sec()));
                        ui.add(
                            egui::DragValue::new(&mut audio.offset_sec)
                                .speed(0.05)
                                .prefix("오프셋 ")
                                .suffix("s"),
                        )
                        .on_hover_text("애니메이션 타임라인 대비 오디오 시작 시각 오프셋(초)을 조절합니다.");
                    });

                    // Compact live waveform strip with playhead
                    let dur = stack.duration().max(audio.duration_sec()).max(0.1);
                    let (wrect, wresp) = ui.allocate_exact_size(
                        egui::vec2(ui.available_width().max(120.0), 34.0),
                        egui::Sense::hover(),
                    );
                    wresp.on_hover_text("불러온 WAV 오디오의 진폭 파형과 현재 재생 헤드 위치입니다.");
                    let painter = ui.painter_at(wrect);
                    painter.rect_filled(wrect, 3.0, egui::Color32::from_rgb(18, 22, 28));
                    let bins = (wrect.width() as usize / 2).clamp(32, 240);
                    let peaks = audio.waveform_peaks(0.0, dur, bins);
                    let mid_y = wrect.center().y;
                    let half_h = wrect.height() * 0.45;
                    for (i, &pk) in peaks.iter().enumerate() {
                        let x = wrect.min.x + wrect.width() * (i as f32 / bins as f32);
                        let dy = pk * half_h;
                        painter.line_segment(
                            [egui::pos2(x, mid_y - dy), egui::pos2(x, mid_y + dy)],
                            egui::Stroke::new(1.5, egui::Color32::from_rgb(80, 210, 155)),
                        );
                    }
                    let ph_x = wrect.min.x + ((play_time / dur).clamp(0.0, 1.0) as f32) * wrect.width();
                    painter.line_segment(
                        [egui::pos2(ph_x, wrect.min.y), egui::pos2(ph_x, wrect.max.y)],
                        egui::Stroke::new(1.5, egui::Color32::from_rgb(72, 150, 250)),
                    );

                    if ui
                        .button(t("오디오 기반 자동 립싱크 생성", "Generate Auto Lip-Sync"))
                        .on_hover_text("WAV 파형의 음량과 고주파 에너지를 분석해 입 모양 블렌드셰이프 또는 턱(Jaw) 본에 립싱크 키를 자동 생성합니다.")
                        .clicked()
                    {
                        let n = apply_auto_lipsync(audio, &model.skeleton, &morph_names, stack, KEY_EPS);
                        res.edited = true;
                        res.morphs_dirty = true;
                        res.undo_label = Some("자동 립싱크");
                        res.status_msg = Some(if n > 0 {
                            format!("자동 립싱크 완료 (키 {n}개 생성)")
                        } else {
                            "일치하는 입 블렌드셰이프나 jaw 본이 없습니다.".into()
                        });
                    }
                }

                ui.separator();

                // --- Morph Targets / Blendshapes ---
                if morph_names.is_empty() {
                    ui.weak(t(
                        "이 모델에는 블렌드셰이프(Morph Target)가 없습니다. (GLB 모프 타깃 모델 로드 시 자동 표시)",
                        "This model has no Morph Targets (blendshapes).",
                    ));
                } else {
                    ui.horizontal_wrapped(|ui| {
                        ui.add(
                            egui::DragValue::new(&mut self.blink_interval)
                                .speed(0.1)
                                .range(1.0..=10.0)
                                .prefix("깜빡임 ")
                                .suffix("s"),
                        )
                        .on_hover_text("자동 눈 깜빡임이 반복되는 평균 간격(초)입니다.");
                        if ui
                            .small_button(t("자동 눈 깜빡임", "Auto Blink"))
                            .on_hover_text("클립 전체 길이에 걸쳐 눈 깜빡임(blink) 블렌드셰이프 키를 자연스러운 간격으로 생성합니다.")
                            .clicked()
                        {
                            let n = generate_auto_blinks(&morph_names, stack, self.blink_interval, KEY_EPS);
                            res.edited = true;
                            res.morphs_dirty = true;
                            res.undo_label = Some("자동 눈 깜빡임");
                            res.status_msg = Some(format!("자동 눈 깜빡임 키 {n}개 생성"));
                        }
                        if ui
                            .small_button(t("표정 초기화", "Reset Morphs"))
                            .on_hover_text("현재 프레임의 모든 블렌드셰이프 가중치를 0(무표정)으로 키를 찍습니다.")
                            .clicked()
                        {
                            for name in &morph_names {
                                let tr = stack.morph_tracks.entry(name.clone()).or_default();
                                upsert_morph_key(tr, play_time, 0.0, KEY_EPS);
                            }
                            res.edited = true;
                            res.morphs_dirty = true;
                            res.undo_label = Some("표정 초기화");
                        }
                    });

                    // Quick ARKit/common expression presets
                    ui.horizontal_wrapped(|ui| {
                        for (lbl, tip, pairs) in [
                            ("미소", "웃는 표정(smile/cheekSquint) 블렌드셰이프를 현재 프레임에 적용합니다.", &[("smile", 0.85_f32), ("cheekSquint", 0.4)][..]),
                            ("분노", "화난 표정(browDown/noseSneer/jawOpen) 블렌드셰이프를 현재 프레임에 적용합니다.", &[("browDown", 0.9_f32), ("noseSneer", 0.6), ("jawOpen", 0.25)][..]),
                            ("놀람", "놀란 표정(browInnerUp/eyeWide/jawOpen) 블렌드셰이프를 현재 프레임에 적용합니다.", &[("browInnerUp", 0.9_f32), ("eyeWide", 0.8), ("jawOpen", 0.7)][..]),
                            ("고통", "고통/피격 표정(eyeSquint/mouthFrown/browDown) 블렌드셰이프를 현재 프레임에 적용합니다.", &[("eyeSquint", 0.85_f32), ("mouthFrown", 0.75), ("browDown", 0.6)][..]),
                        ] {
                            if ui.small_button(lbl).on_hover_text(tip).clicked() {
                                let mut hit = 0usize;
                                for name in &morph_names {
                                    let low = name.to_ascii_lowercase();
                                    let val = pairs
                                        .iter()
                                        .find(|(pat, _)| low.contains(&pat.to_ascii_lowercase()))
                                        .map(|&(_, v)| v)
                                        .unwrap_or(0.0);
                                    if val > 0.0 {
                                        hit += 1;
                                    }
                                    let tr = stack.morph_tracks.entry(name.clone()).or_default();
                                    upsert_morph_key(tr, play_time, val, KEY_EPS);
                                }
                                res.edited = true;
                                res.morphs_dirty = true;
                                res.undo_label = Some("표정 프리셋");
                                res.status_msg = Some(format!("표정 프리셋 '{lbl}' 적용 ({hit}개 타깃)"));
                            }
                        }
                    });

                    ui.add(
                        egui::TextEdit::singleline(&mut self.morph_search)
                            .hint_text(t("블렌드셰이프 검색...", "Filter morph targets..."))
                            .desired_width(f32::INFINITY),
                    )
                    .on_hover_text("표정 블렌드셰이프 이름으로 목록을 걸러 봅니다.");
                    let q = self.morph_search.trim().to_ascii_lowercase();
                    egui::ScrollArea::vertical().max_height(150.0).show(ui, |ui| {
                        for name in &morph_names {
                            if !q.is_empty() && !name.to_ascii_lowercase().contains(&q) {
                                continue;
                            }
                            let mut val = stack
                                .morph_tracks
                                .get(name)
                                .map(|tr| sample_morph_track(tr, play_time))
                                .unwrap_or(0.0);
                            if ui
                                .add(egui::Slider::new(&mut val, 0.0..=1.0).text(name))
                                .on_hover_text("현재 프레임의 해당 표정 블렌드셰이프 강도(0~1)를 조절하고 키를 찍습니다.")
                                .changed()
                            {
                                let tr = stack.morph_tracks.entry(name.clone()).or_default();
                                upsert_morph_key(tr, play_time, val, KEY_EPS);
                                res.edited = true;
                                res.morphs_dirty = true;
                                res.undo_label = Some("블렌드셰이프 편집");
                            }
                        }
                    });
                }
            },
        );
        collapsing
            .header_response
            .on_hover_text("캐릭터 표정 블렌드셰이프(Morph Target) 키프레임, WAV 음성 파형, 자동 립싱크와 눈 깜빡임을 다룹니다.");
        res
    }

    /// Uploads morphed mesh vertices to GPU whenever the evaluated morph weights at `play_time` differ.
    pub fn sync_gpu_morphs(
        &mut self,
        queue: &eframe::egui_wgpu::wgpu::Queue,
        renderer: &crate::renderer::ViewportRenderer,
        model: &Model,
        stack: &LayerStack,
        play_time: f64,
    ) {
        if stack.morph_tracks.is_empty() || model.morph_target_names().is_empty() {
            return;
        }
        let weights = evaluate_morph_weights(&stack.morph_tracks, play_time);
        let changed = weights.len() != self.last_applied_weights.len()
            || weights.iter().any(|(k, &v)| {
                self.last_applied_weights
                    .get(k)
                    .is_none_or(|&prev| (prev - v).abs() > 1e-3)
            });
        if changed {
            let deformed = model.with_morph_weights(&weights);
            renderer.update_vertices(queue, &deformed);
            self.last_applied_weights = weights;
        }
    }
}
