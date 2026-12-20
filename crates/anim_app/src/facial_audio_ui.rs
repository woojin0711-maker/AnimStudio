//! Facial Morph Targets (Blendshapes) + WAV Audio Track Waveform + Auto Lip-Sync & Auto Blink UI.

use std::collections::BTreeMap;

use anim_core::{
    apply_auto_lipsync, evaluate_morph_weights, generate_auto_blinks, load_wav_audio,
    sample_morph_track, upsert_morph_key, AudioTrack, LayerStack, Model,
};
use eframe::egui;

use crate::lang::{grid_slider, t};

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

        // 1. Audio & Lip-Sync
        egui::CollapsingHeader::new(t("소리 · 자동 입 모양 맞추기", "Audio · Auto Lip-Sync"))
            .id_salt("face_audio_lipsync")
            .default_open(true)
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .small_button(t("+ 소리 파일 불러오기 (WAV)...", "+ Load WAV Audio..."))
                        .on_hover_text("대사나 효과음 WAV 파일을 불러옵니다. 파형을 보면서 입 모양을 자동으로 맞출 때 씁니다.")
                        .clicked()
                    {
                        if let Some(p) = rfd::FileDialog::new()
                            .add_filter("WAV Audio", &["wav"])
                            .pick_file()
                        {
                            match load_wav_audio(&p) {
                                Ok(tr) => {
                                    res.status_msg = Some(format!(
                                        "소리 불러오기 완료: {} ({:.2}s, {}Hz)",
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
                            .small_button(t("소리 빼기", "Remove"))
                            .on_hover_text("불러온 소리를 뺍니다. 만들어 둔 입 모양 키는 그대로 남습니다.")
                            .clicked()
                    {
                        self.audio = None;
                    }
                });

                if let Some(audio) = &mut self.audio {
                    ui.small(format!("{} ({:.2}s)", audio.name, audio.duration_sec()));
                    egui::Grid::new("facial_audio_grid")
                        .num_columns(3)
                        .spacing([6.0, 4.0])
                        .show(ui, |ui| {
                            grid_slider(
                                ui,
                                t("시작 시각", "Start"),
                                &mut audio.offset_sec,
                                -2.0..=2.0,
                                egui::SliderClamping::Never,
                                Some(2),
                                false,
                                "s",
                                "동작보다 소리가 먼저 나오거나 늦게 나오게 시작 시각을 앞뒤로 옮깁니다.",
                            );
                        });

                    // Compact live waveform strip with playhead
                    let dur = stack.duration().max(audio.duration_sec()).max(0.1);
                    let (wrect, wresp) = ui.allocate_exact_size(
                        egui::vec2(ui.available_width().max(120.0), 34.0),
                        egui::Sense::hover(),
                    );
                    wresp.on_hover_text("소리 크기의 흐름과 지금 재생 위치를 보여 줍니다.");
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

                    ui.add_space(4.0);
                    if ui
                        .button(t("소리에 맞춰 입 모양 자동 만들기", "Generate Auto Lip-Sync"))
                        .on_hover_text("목소리 크기에 맞춰 캐릭터의 입이 열리고 닫히게 자동으로 키를 찍습니다. 대사에 맞춰 말하는 동작을 만들 때 씁니다.")
                        .clicked()
                    {
                        let n = apply_auto_lipsync(audio, &model.skeleton, &morph_names, stack, KEY_EPS);
                        res.edited = true;
                        res.morphs_dirty = true;
                        res.undo_label = Some("자동 립싱크");
                        res.status_msg = Some(if n > 0 {
                            format!("자동 입 모양 맞추기 완료 (키 {n}개 생성)")
                        } else {
                            "일치하는 입 표정이나 턱(jaw) 본이 없습니다.".into()
                        });
                    }
                } else {
                    ui.weak(t(
                        "WAV 파일을 불러오면 소리 파형을 보며 입 모양을 자동으로 맞출 수 있습니다.",
                        "Load a WAV file to preview its waveform and generate lip-sync.",
                    ));
                }
            })
            .header_response
            .on_hover_text("대사 소리(WAV)를 불러와 소리 크기를 보면서, 말하는 데 맞춰 입이 열리고 닫히는 키를 알아서 찍습니다.");

        ui.separator();

        // 2. Facial Expressions & Auto Blink
        egui::CollapsingHeader::new(format!(
            "{} ({})",
            t("표정 · 눈 깜빡임", "Expressions · Blink"),
            morph_names.len()
        ))
        .id_salt("face_morphs_blink")
        .default_open(true)
        .show(ui, |ui| {
            if morph_names.is_empty() {
                ui.weak(t(
                    "이 모델에는 얼굴 표정 데이터(모프)가 없습니다. 표정이 들어 있는 GLB 모델을 불러오면 여기서 조절할 수 있습니다.",
                    "This model has no morph targets (blendshapes).",
                ));
            } else {
                egui::Grid::new("facial_blink_grid")
                    .num_columns(3)
                    .spacing([6.0, 4.0])
                    .show(ui, |ui| {
                        grid_slider(
                            ui,
                            t("깜빡임 간격", "Blink interval"),
                            &mut self.blink_interval,
                            1.0..=10.0,
                            egui::SliderClamping::Always,
                            Some(1),
                            false,
                            "s",
                            "눈을 몇 초마다 한 번씩 깜빡일지 정합니다. 숫자가 작을수록 자주 깜빡입니다.",
                        );
                    });
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .small_button(t("자동 눈 깜빡임 넣기", "Auto Blink"))
                        .on_hover_text("동작 전체에 걸쳐 캐릭터가 자연스럽게 눈을 깜빡이게 합니다. 살아 있는 대기·대화 동작을 만들 때 씁니다.")
                        .clicked()
                    {
                        let n = generate_auto_blinks(&morph_names, stack, self.blink_interval, KEY_EPS);
                        res.edited = true;
                        res.morphs_dirty = true;
                        res.undo_label = Some("자동 눈 깜빡임");
                        res.status_msg = Some(format!("자동 눈 깜빡임 키 {n}개 생성"));
                    }
                    if ui
                        .small_button(t("표정 0으로 되돌리기", "Reset Expressions"))
                        .on_hover_text("지금 프레임의 모든 표정 값을 0으로 내려 무표정으로 만듭니다.")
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

                ui.add_space(4.0);
                // Quick expression presets
                ui.horizontal_wrapped(|ui| {
                    for (lbl, tip, pairs) in [
                        ("미소", "지금 프레임에 웃는 표정을 넣습니다.", &[("smile", 0.85_f32), ("cheekSquint", 0.4)][..]),
                        ("분노", "지금 프레임에 눈썹을 찌푸린 화난 표정을 넣습니다.", &[("browDown", 0.9_f32), ("noseSneer", 0.6), ("jawOpen", 0.25)][..]),
                        ("놀람", "지금 프레임에 눈과 입이 커지는 놀란 표정을 넣습니다.", &[("browInnerUp", 0.9_f32), ("eyeWide", 0.8), ("jawOpen", 0.7)][..]),
                        ("고통", "지금 프레임에 눈을 질끈 감고 찡그린 아픈 표정을 넣습니다.", &[("eyeSquint", 0.85_f32), ("mouthFrown", 0.75), ("browDown", 0.6)][..]),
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
                            res.status_msg = Some(format!("표정 프리셋 '{lbl}' 적용 ({hit}개 부위)"));
                        }
                    }
                });

                ui.add(
                    egui::TextEdit::singleline(&mut self.morph_search)
                        .hint_text(t("표정 이름으로 찾기...", "Filter expressions..."))
                        .desired_width(f32::INFINITY),
                )
                .on_hover_text("이름에 이 글자가 든 표정만 목록에 보여 줍니다. 표정이 많을 때 찾기 쉽게 씁니다.");
                let q = self.morph_search.trim().to_ascii_lowercase();
                egui::ScrollArea::vertical().max_height(180.0).show(ui, |ui| {
                    egui::Grid::new("facial_morph_list_grid")
                        .num_columns(3)
                        .spacing([6.0, 3.0])
                        .show(ui, |ui| {
                            for name in &morph_names {
                                if !q.is_empty() && !name.to_ascii_lowercase().contains(&q) {
                                    continue;
                                }
                                let mut val = stack
                                    .morph_tracks
                                    .get(name)
                                    .map(|tr| sample_morph_track(tr, play_time))
                                    .unwrap_or(0.0);
                                if grid_slider(
                                    ui,
                                    name,
                                    &mut val,
                                    0.0..=1.0,
                                    egui::SliderClamping::Always,
                                    Some(2),
                                    false,
                                    "",
                                    "지금 프레임에서 이 표정이 얼마나 강하게 나올지(0~1) 정하고 키를 찍습니다.",
                                )
                                .changed()
                                {
                                    let tr = stack.morph_tracks.entry(name.clone()).or_default();
                                    upsert_morph_key(tr, play_time, val, KEY_EPS);
                                    res.edited = true;
                                    res.morphs_dirty = true;
                                    res.undo_label = Some("표정 편집");
                                }
                            }
                        });
                });
            }
        })
        .header_response
        .on_hover_text("얼굴 표정(모프)을 하나씩 조절하거나, 웃음·화남 같은 표정과 눈 깜빡임을 한 번에 넣습니다.");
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
