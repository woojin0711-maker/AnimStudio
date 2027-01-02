use super::{exported, AnimApp, Feature, RpcRequest};
use crate::lang::{is_english, name_tail, num_box, sticky_combo, t};
use anim_core::session::notify_draft::{Timing, WARNING};
use eframe::egui;
use serde_json::json;

#[derive(Default)]
pub(super) struct Panel {
    heavy: bool,
    custom: bool,
    timing: Timing,
}

fn edited_ms(val: f32) -> f64 {
    (f64::from(val) * 10.).round() / 10.
}

impl AnimApp {
    pub(super) fn notify_panel(&mut self, ui: &mut egui::Ui) {
        if !self.shown(Feature::NotifyDraft) {
            return;
        }
        let expert = !self.basic();
        let ready = self.model.is_some() && self.current_stack().is_some();
        let auto = self
            .current_stack()
            .map_or(0, |st| st.markers.iter().filter(|m| m.auto_draft).count());
        ui.collapsing(t("전투 알림 초안", "Combat notify draft"), |ui| {
            self.notify_controls(ui, expert, ready, auto)
        })
        .header_response
        .on_hover_text(t(
            "공격과 발소리를 게임에서 재생할 시점을 먼저 잡아 볼 때 엽니다.",
            "Suggest when to trigger attacks and footsteps in game.",
        ));
    }

    fn notify_controls(&mut self, ui: &mut egui::Ui, expert: bool, ready: bool, auto: usize) {
        let p = &mut self.review.notify;
        let fast = t("쾌속 압박", "Fast pressure");
        let heavy = t("중량 액션", "Heavy deliberate");
        let custom = t("사용자 지정", "Custom");
        let selected = if expert && p.custom {
            custom
        } else if p.heavy {
            heavy
        } else {
            fast
        };
        ui.horizontal_wrapped(|ui| {
            ui.label(t("타이밍", "Timing"));
            sticky_combo("notify_preset", selected, 120.)
                .show_ui(ui, |ui| {
                    for (label, h, tip) in [
                        (
                            fast,
                            false,
                            t(
                                "빠른 연타에 맞게 짧게 받아치고 일찍 방향을 바꿉니다.",
                                "Use a short parry window and turn again sooner.",
                            ),
                        ),
                        (
                            heavy,
                            true,
                            t(
                                "묵직한 공격에 맞게 받아칠 시간을 늘리고 늦게 방향을 바꿉니다.",
                                "Allow more time to parry and turn again later.",
                            ),
                        ),
                    ] {
                        if ui
                            .selectable_label(selected == label, label)
                            .on_hover_text(tip)
                            .clicked()
                        {
                            p.heavy = h;
                            p.custom = false
                        }
                    }
                    if expert
                        && ui
                            .selectable_label(p.custom, custom)
                            .on_hover_text(t(
                                "소리나 판정이 빠르거나 늦을 때 시간을 직접 조절합니다.",
                                "Adjust early or late sounds and combat windows.",
                            ))
                            .clicked()
                        && !p.custom
                    {
                        p.custom = true;
                        p.timing = if p.heavy {
                            Timing::heavy()
                        } else {
                            Timing::default()
                        };
                    }
                })
                .response
                .on_hover_text(t(
                    "동작의 빠르기에 맞춰 공격과 소리의 시점을 고릅니다.",
                    "Choose timings for attacks and sounds.",
                ));
        });
        if expert && p.custom {
            ui.small(t(
                "음수는 앞당기고 양수는 늦춥니다. 60프레임 기준 한 칸은 약 16.7ms입니다.",
                "Negative values play earlier. At 60 fps one frame is about 16.7 ms.",
            ));
            let v = &mut p.timing;
            let attack = t(
                "무기나 손이 가장 빠른 순간에 맞춰 판정 시작을 옮깁니다.",
                "Move the attack start relative to peak speed.",
            );
            let length = t(
                "해당 판정이 켜져 있는 시간을 늘리거나 줄입니다.",
                "Set how long this window stays open.",
            );
            let step = t(
                "발이 땅에 닿는 순간에 맞춰 발소리를 옮깁니다.",
                "Move the footstep relative to landing.",
            );
            let at = t(
                "공격 판정이 시작될 때를 기준으로 이 알림이 나올 시간을 옮깁니다.",
                "Move this cue relative to the attack start.",
            );
            ui.spacing_mut().slider_width = (ui.available_width() - 166.).clamp(44., 120.);
            egui::Grid::new("notify_offsets")
                .spacing([4., 3.])
                .show(ui, |ui| {
                    for (label, x, tip, duration) in [
                        (t("판정 시작", "Attack"), &mut v.attack, attack, false),
                        (
                            t("판정 길이", "Length"),
                            &mut v.attack_duration,
                            length,
                            true,
                        ),
                        (t("받아치기", "Parry"), &mut v.parry, at, false),
                        (
                            t("받기 길이", "Parry time"),
                            &mut v.parry_duration,
                            length,
                            true,
                        ),
                        (t("발소리", "Footstep"), &mut v.footstep, step, false),
                        (t("휘두름", "Swing"), &mut v.swing, at, false),
                        (t("타격음", "Strike"), &mut v.strike, at, false),
                        (t("목소리", "Voice"), &mut v.voice, at, false),
                        (t("방향 고정", "Lock"), &mut v.lock, at, false),
                        (t("다시 추적", "Retrack"), &mut v.retrack, at, false),
                        (t("연속 공격", "Combo"), &mut v.combo, at, false),
                        (t("회피 허용", "Dodge"), &mut v.dodge, at, false),
                        (t("이동 허용", "Move"), &mut v.movement, at, false),
                    ] {
                        ui.label(label).on_hover_text(tip);
                        let mut val = *x as f32;
                        let slider_range = if duration {
                            16.7..=1000.
                        } else {
                            -1000.0..=2000.
                        };
                        let range = if duration {
                            1.0..=5000.
                        } else {
                            -5000.0..=5000.
                        };
                        let slider = ui
                            .add(
                                egui::Slider::new(&mut val, slider_range)
                                    .clamping(egui::SliderClamping::Never)
                                    .show_value(false),
                            )
                            .on_hover_text(tip);
                        let number = num_box(ui, &mut val, range).on_hover_text(tip);
                        if slider.changed() || number.changed() {
                            *x = edited_ms(val);
                        }
                        ui.label("ms");
                        ui.end_row();
                    }
                });
        }
        ui.label(t(WARNING,"Draft only. Adjust combos, delayed attacks and actual hit windows visually and in the game engine."));
        ui.small(format!(
            "{} · {} {auto}",
            t("초안(draft: true)", "Draft (draft: true)"),
            t("자동 표시", "Auto markers")
        ));
        let missing = t("모델과 클립을 먼저 여세요.", "Open a model and clip first.");
        let apply_tip = t("현재 동작의 공격과 발소리 시점을 찾아 자동 표시만 교체합니다. 한 번에 되돌릴 수 있습니다.",
            "Replace only automatic markers on this clip in one undo step.");
        let clear_tip = t(
            "손으로 만든 표시를 남기고 자동으로 찍은 표시만 지웁니다.",
            "Remove only automatic markers.",
        );
        let save_tip = t(
            "타임라인을 바꾸지 않고 현재 설정으로 초안을 다시 계산해 수동 표시와 함께 저장합니다.",
            "Calculate and save suggestions and manual markers without editing the timeline.",
        );
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(ready, egui::Button::new(t("초안 반영", "Apply draft")))
                .on_hover_text(apply_tip)
                .on_disabled_hover_text(missing)
                .clicked()
            {
                self.run_notify(false, false)
            }
            if ui
                .add_enabled(
                    ready && auto > 0,
                    egui::Button::new(t("초안 지우기", "Clear draft")),
                )
                .on_hover_text(clear_tip)
                .on_disabled_hover_text(if !ready {
                    missing
                } else {
                    t(
                        "지울 자동 표시가 없습니다.",
                        "There are no automatic markers.",
                    )
                })
                .clicked()
            {
                self.run_notify(false, true)
            }
            if ui
                .add_enabled(
                    ready,
                    egui::Button::new(t("초안 JSON 저장", "Save draft JSON")),
                )
                .on_hover_text(save_tip)
                .on_disabled_hover_text(missing)
                .clicked()
            {
                self.run_notify(true, false)
            }
        });
    }

    fn run_notify(&mut self, save: bool, clear: bool) {
        let Some(index) = self.active_stack else {
            return;
        };
        let p = &self.review.notify;
        let mut params = json!({"auto_draft":true,"apply_to_clip":!save,"clear_auto_draft":clear,"clips":[index],"preset":if p.heavy{"heavy_deliberate"}else{"fast_pressure"}});
        if !self.basic() && p.custom {
            params["preset"] = json!("custom");
            params["offsets_ms"] = json!(p.timing)
        }
        let reply = self.editor_rpc(
            &RpcRequest {
                patience_ms: None,
                id: 0,
                scene: None,
                method: "export_notifies".into(),
                params,
            },
            None,
        );
        if let Some(err) = reply.error {
            self.status_msg = err;
            return;
        }
        let clip = &reply.result["clips"][0];
        let name = name_tail(clip["clip"].as_str().unwrap_or_default(), 24);
        let count = clip["notifies"]
            .as_array()
            .map_or(0, |a| a.iter().filter(|v| v["draft"] == true).count());
        self.status_msg = format!("{} · {} {count}", name, t("자동 표시", "Auto markers"));
        if !save {
            return;
        }
        let Some(path) = rfd::FileDialog::new()
            .add_filter("JSON", &["json"])
            .set_file_name("notify_draft.json")
            .save_file()
        else {
            return;
        };
        let bad = self.export_note(true);
        self.status_msg =
            match std::fs::write(&path, serde_json::to_vec_pretty(&reply.result).unwrap()) {
                Ok(()) => exported(
                    is_english(),
                    t("전투 알림 초안", "Combat notify draft"),
                    bad,
                    false,
                    &path.display().to_string(),
                ),
                Err(e) => format!("{} {e}", t("저장 실패", "Save failed")),
            }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{regression_app, TEST_DEVICE};
    use super::{egui, t, AnimApp};
    use anim_core::Transform;

    #[test]
    fn edits_serialize_to_tenths_of_a_millisecond() {
        let v = serde_json::json!([super::edited_ms(-66.7), super::edited_ms(133.34)]);
        assert_eq!(v.to_string(), "[-66.7,133.3]");
    }

    fn click(app: &mut AnimApp, label: &str, expert: bool) {
        let ctx = egui::Context::default();
        let frame = |a: &mut AnimApp, events| {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(345., 1000.),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| {
                    let count = a.stacks[0].markers.iter().filter(|m| m.auto_draft).count();
                    a.notify_controls(ui, expert, true, count)
                },
            );
            output.textures_delta.clear();
            output
        };
        let _ = frame(app, vec![]);
        let out = frame(app, vec![]);
        let pos = out
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(x) if x.galley.text() == label => {
                    Some(x.pos + x.galley.size() / 2.)
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing {label}"));
        for pressed in [true, false] {
            let _ = frame(
                app,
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
    }
    #[test]
    fn panel_replaces_and_clears_only_generated_marks_with_undo() {
        let _device = TEST_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
        let mut app = regression_app();
        let st = &mut app.stacks[0];
        st.add_marker(0., "Keep");
        st.base.set_bone_key(0, 0.5, Transform::IDENTITY, 1e-4);
        st.base.set_bone_key(
            0,
            0.5 + 1. / 60.,
            Transform {
                translation: glam::Vec3::X,
                ..Transform::IDENTITY
            },
            1e-4,
        );
        let before = st.clone();
        click(&mut app, t("초안 반영", "Apply draft"), false);
        let applied = app.stacks[0].clone();
        assert!(
            applied.markers.iter().any(|m| m.auto_draft),
            "{}",
            app.status_msg
        );
        app.review.notify.custom = true;
        app.review.notify.timing.attack = -3500.;
        app.review.notify.timing.attack_duration = 1.;
        click(&mut app, t("초안 지우기", "Clear draft"), true);
        assert_eq!(app.review.notify.timing.attack, -3500.);
        assert_eq!(app.review.notify.timing.attack_duration, 1.);
        assert_eq!(app.stacks[0], before);
        app.step_history(true).unwrap();
        assert_eq!(app.stacks[0], applied);
        app.step_history(true).unwrap();
        assert_eq!(app.stacks[0], before);
        app.step_history(false).unwrap();
        assert_eq!(app.stacks[0], applied);
    }
}
