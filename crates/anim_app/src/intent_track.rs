//! The policy lanes share the key ruler's scale, but consume their own pointer input.
use super::{egui, intent_ui as fields, sticky_menu, t, timeline_math, AnimApp, TimeAxis};
use anim_core::motion_style::policy;
use egui::{pos2, Color32, Rect};
use serde_json::{json, Value};

struct Bar {
    group: &'static str,
    index: usize,
    start: f64,
    end: f64,
    caption: String,
    lane: String,
    level: usize,
}
fn bars(style: &Value, form: &Value) -> Vec<Bar> {
    let mut out = Vec::new();
    for group in fields::GROUPS {
        for (index, row) in style[group].as_array().into_iter().flatten().enumerate() {
            let Some((start, end)) = row["start_s"].as_f64().zip(row["end_s"].as_f64()) else {
                continue;
            };
            let level = if group == "segments" && !policy::is_event_window(row) {
                1
            } else {
                2
            };
            let region = if let Some(mask) = row["body_mask"].as_str() {
                fields::label("body_mask", mask)
            } else {
                fields::term(row["kind"].as_str().or(row["part"].as_str()).unwrap_or(""))
            };
            let caption = ["action", "phase", "grip_mode", "arm_posture", "state", "emotion", "on"]
                .iter()
                .filter_map(|k| {
                    row[*k]
                        .as_str()
                        .map(|id| if *k == "on" { fields::term(id) } else { fields::label(k, id) })
                })
                .collect::<Vec<_>>()
                .join(" · ");
            out.push(Bar {
                group,
                index,
                start,
                end,
                caption,
                lane: format!("L{level}  {region}"),
                level,
            });
        }
    }
    for (group, name) in [
        ("hits", t("타격", "Hit")),
        ("shots", t("발사", "Shot")),
        ("event_s", t("사건", "Event")),
        ("cancel_s", t("취소", "Cancel")),
    ] {
        let events = if group.ends_with("_s") {
            json!([{"time_s":style[group]}])
        } else {
            form[group].clone()
        };
        for (index, h) in events.as_array().into_iter().flatten().enumerate() {
            let Some(start) = h["time_s"].as_f64() else {
                continue;
            };
            out.push(Bar {
                group,
                index,
                start,
                end: start,
                caption: name.into(),
                lane: format!("L3  {name}"),
                level: 3,
            });
            if let Some(stop) = h["hitstop_s"].as_f64() {
                out.push(Bar {
                    group,
                    index,
                    start,
                    end: start + stop,
                    caption: name.into(),
                    lane: format!("L2  {}", fields::term("hitstop")),
                    level: 2,
                });
            }
        }
    }
    out.sort_by_key(|b| b.level);
    out
}

impl AnimApp {
    fn track_data(&self) -> Option<(Value, Value, f64, f32, bool)> {
        let i = self.active_stack?;
        let st = self.stacks.get(i)?;
        let form = self
            .review
            .production
            .timeline_form(i, st.production_intent.as_ref().map(|s| &s["form"]));
        let style = st
            .motion_style
            .as_ref()
            .map(|s| &s["request"])
            .unwrap_or(&self.review.motion.style);
        Some((
            if style.is_null() { fields::initial() } else { style.clone() },
            form,
            st.duration(),
            st.fps(),
            !self.basic() && st.motion_style.is_none(),
        ))
    }

    pub(super) fn interval_menu(&mut self, ui: &mut egui::Ui) {
        let Some((style, form, d, fps, edit)) = self.track_data() else {
            return;
        };
        sticky_menu(ui, t("구간 ▼", "Intervals ▼"), |ui| {
            ui.set_width(292.);
            ui.small(t(
                "L1 동작 · L2 사건창 · L3 시점 · 보호 0초",
                "L1 motion · L2 window · L3 point · protected 0 s",
            ));
            egui::ScrollArea::vertical().max_height(350.).show(ui, |ui| {
                for b in bars(&style, &form) {
                    if ui
                        .button(format!("{}  {:.4} {}", b.lane, b.start, t("초", "s")))
                        .on_hover_text(t(
                            "재생을 멈추고 이 구간의 시작 시각으로 이동합니다.",
                            "Stop playback and jump to this start.",
                        ))
                        .clicked()
                    {
                        self.playing = false;
                        self.play_time = b.start.clamp(0., d);
                        self.sync_working_pose();
                    }
                }
                if edit {
                    self.review.motion.draft();
                    let before = self.intent_draft();
                    let draft = &mut self.review.motion.style;
                    fields::intervals(ui, draft, d, self.play_time);
                    let mut input = draft.clone();
                    input["duration_s"] = json!(d);
                    input["source_fps"] = json!(fps);
                    match anim_core::motion_style::preview(&input) {
                        Ok(v) => fields::warnings(ui, &v["timeline"]),
                        Err(e) => fields::warning(ui, &e),
                    }
                    self.remember_draft(before);
                } else {
                    ui.small(t(
                        "구간 편집은 잠금 전 전문가 모드에서 가능합니다.",
                        "Edit in Expert before locking the style.",
                    ));
                }
            });
        })
        .on_hover_text(t(
            "구간을 눌러 이동합니다. 전문가 모드에서는 잠그기 전에 추가하거나 지울 수 있습니다.",
            "Jump to an interval or edit unlocked intervals in Expert.",
        ));
    }

    pub(super) fn intent_track(&mut self, ui: &mut egui::Ui) {
        let Some((mut style, form, d, fps, edit)) = self.track_data() else {
            return;
        };
        let items = bars(&style, &form);
        if items.is_empty() {
            return;
        }
        style["duration_s"] = json!(d);
        style["source_fps"] = json!(fps);
        let plan = policy::validate(&style, &form, f64::from(fps));
        if let Ok(v) = &plan {
            fields::warnings(ui, v);
        }
        let mut lanes = Vec::new();
        for b in &items {
            if !lanes.contains(&b.lane.as_str()) {
                lanes.push(b.lane.as_str())
            }
        }
        let h = (lanes.len() as f32 * 19.).min((ui.available_height() - 88.).clamp(19., 95.));
        let wide = ui.available_height() - h >= 82.;
        let mut jump = None;
        let mut drag = None;
        let width = ui.available_width();
        let left = ui.cursor().min.x;
        let axis = TimeAxis::new(
            left + if wide { 136. } else { 0. },
            left + width - if wide { 9. } else { 0. },
            self.tl_view_start,
            self.tl_view_end,
        );
        egui::ScrollArea::vertical()
            .id_salt("intent track")
            .max_height(h)
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.;
                for lane in lanes {
                    let (row, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 19.), egui::Sense::hover());
                    let p = ui.painter_at(row);
                    p.rect_filled(row, 0., Color32::from_rgb(26, 32, 43));
                    if wide {
                        p.text(
                            row.left_center(),
                            egui::Align2::LEFT_CENTER,
                            crate::lang::name_tail(lane, 17),
                            egui::FontId::proportional(12.),
                            Color32::WHITE,
                        );
                    }
                    let clip = Rect::from_min_max(pos2(axis.left - 6., row.top()), row.max);
                    for b in items.iter().filter(|b| b.lane == lane) {
                        let x = axis.x(b.start);
                        let y = axis.x(b.end);
                        let (lo, hi) = if b.level == 3 { (x - 4., x + 4.) } else { (x, y.max(x + 3.)) };
                        let r = Rect::from_min_max(pos2(lo, row.top() + 1.), pos2(hi, row.bottom() - 1.)).intersect(clip);
                        let id = ui.make_persistent_id((b.group, b.index, b.level, self.active_stack));
                        let movable = edit && fields::GROUPS.contains(&b.group);
                        if r.is_positive() {
                            let color = match b.level {
                                1 => Color32::from_rgb(45, 100, 148),
                                2 => Color32::from_rgb(31, 119, 102),
                                _ => Color32::GOLD,
                            };
                            p.rect_filled(r, 2., color);
                            if r.width() > 30. {
                                p.with_clip_rect(r.intersect(p.clip_rect())).text(
                                    r.center(),
                                    egui::Align2::CENTER_CENTER,
                                    &b.caption,
                                    egui::FontId::proportional(11.),
                                    Color32::WHITE,
                                );
                            }
                            let response = ui.interact(r, id, egui::Sense::click()).on_hover_text(format!(
                                "{} · {}\n{} – {} {}\n{}",
                                lane,
                                b.caption,
                                b.start,
                                b.end,
                                t("초","s"),
                                t(
                                    "누르면 시작으로 이동합니다. 노란 띠는 설명 완충이며 보호 항목은 0초입니다.",
                                    "Click to jump. Yellow bands are advisory. Protected margin is zero."
                                )
                            ));
                            if response.clicked() {
                                jump = Some(b.start)
                            }
                        }
                        if movable {
                            for (key, at) in [("start_s", x), ("end_s", y)] {
                                let r =
                                    Rect::from_center_size(pos2(at, row.center().y), egui::vec2(6., 17.)).intersect(clip);
                                let handle = id.with(key);
                                if !r.is_positive() && !ui.ctx().is_being_dragged(handle) {
                                    continue;
                                }
                                let resp = ui
                                    .interact(r, handle, egui::Sense::drag())
                                    .on_hover_cursor(egui::CursorIcon::ResizeHorizontal)
                                    .on_hover_text(t(
                                        "좌우로 끌어 이 경계를 옮깁니다. 같은 부위의 맞닿은 구간도 함께 바뀝니다.",
                                        "Drag to move this edge and any adjacent segment of this region.",
                                    ));
                                if r.is_positive() {
                                    p.rect_filled(r, 1., Color32::from_white_alpha(95));
                                }
                                if let Some(pos) = resp.interact_pointer_pos().filter(|_| resp.dragged()) {
                                    drag = Some((b.group, b.index, key, axis.time(pos.x).min(d)));
                                }
                            }
                        }
                    }
                    if let Ok(v) = &plan {
                        for b in v["boundaries"].as_array().into_iter().flatten() {
                            let mask = fields::label("body_mask", b["body_mask"].as_str().unwrap_or(""));
                            let m = b["advisory_s"].as_f64().unwrap_or_default();
                            if lane != format!("L1  {mask}") || m <= 0. {
                                continue;
                            }
                            let at = b["t"].as_f64().unwrap_or_default();
                            let band =
                                Rect::from_min_max(pos2(axis.x(at - m), row.top()), pos2(axis.x(at + m), row.bottom()))
                                    .intersect(clip);
                            if band.is_positive() {
                                p.rect_filled(band, 0., Color32::from_rgba_unmultiplied(255, 210, 65, 106));
                            }
                        }
                    }
                    let x = axis.x(self.play_time);
                    if clip.x_range().contains(x) {
                        p.vline(x, row.y_range(), egui::Stroke::new(1., Color32::WHITE));
                    }
                }
            });
        if let Some(time) = jump {
            self.playing = false;
            self.play_time = time.clamp(0., d);
            self.sync_working_pose();
        }
        if let Some((k, n, key, time)) = drag {
            let before = self.intent_draft();
            timeline_math::move_edge(self.review.motion.draft(), k, n, key, time);
            self.remember_draft(before);
        }
        if let Err(e) = plan {
            fields::warning(ui, &e)
        }
    }
}

#[test]
fn policy13_lanes_keep_micro_events_and_exact_points() {
    let s = json!({"segments":[{"body_mask":"full","action":"walk","start_s":0.,"end_s":1.}],
        "contacts":[{"part":"left_foot","on":"ground","start_s":0.,"end_s":0.5}],
        "windows":[{"kind":"parry","start_s":0.1,"end_s":0.2}],"event_s":0.17777,"cancel_s":0.86666});
    let v = bars(
        &s,
        &json!({"hits":[{"time_s":0.123456789,"hitstop_s":0.05}],"shots":[{"time_s":0.6}]}),
    );
    assert_eq!(v.iter().map(|b| b.level).collect::<Vec<_>>(), [1, 2, 2, 2, 3, 3, 3, 3]);
    assert_eq!(v[4].start, 0.123456789);
}

#[test]
fn policy13_gui_jump_drag_and_undo() {
    use super::super::{tests, UiMode};
    let _device = tests::TEST_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
    let mut app = tests::regression_app();
    app.ui_mode = UiMode::Simple;
    app.tl_view_start = 0.;
    app.tl_view_end = 2.;
    let mut style = fields::initial();
    fields::append(&mut style, "segments", 2., 0.);
    timeline_math::split_segment(&mut style, 0, 1.);
    app.review.motion.style = style.clone();
    let ctx = egui::Context::default();
    let frame = |a: &mut AnimApp, events| {
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800., 300.))),
                events,
                ..Default::default()
            },
            |ui| a.intent_track(ui),
        );
        out.textures_delta.clear();
        out
    };
    let _ = frame(&mut app, vec![]);
    let out = frame(&mut app, vec![]);
    let rect = out
        .shapes
        .iter()
        .filter_map(|s| match &s.shape {
            egui::Shape::Rect(r) if r.fill == Color32::from_rgb(45, 100, 148) => Some(r.rect),
            _ => None,
        })
        .nth(1)
        .unwrap();
    let button = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Default::default(),
    };
    for pressed in [true, false] {
        let _ = frame(
            &mut app,
            vec![egui::Event::PointerMoved(rect.center()), button(rect.center(), pressed)],
        );
    }
    assert_eq!(app.play_time, 1.);
    assert_eq!(app.review.motion.style, style);
    app.ui_mode = UiMode::Expert;
    let _ = frame(&mut app, vec![]);
    let at = rect.left_center();
    let to = at + egui::vec2(32., 0.);
    let _ = frame(&mut app, vec![egui::Event::PointerMoved(at), button(at, true)]);
    let _ = frame(&mut app, vec![egui::Event::PointerMoved(to)]);
    let _ = frame(&mut app, vec![button(to, false)]);
    let edited = app.review.motion.style.clone();
    assert_ne!(edited, style);
    assert_eq!(edited["segments"][0]["end_s"], edited["segments"][1]["start_s"]);
    app.step_history(true).unwrap();
    assert_eq!(app.review.motion.style, style);
    app.step_history(false).unwrap();
    assert_eq!(app.review.motion.style, edited);
}
