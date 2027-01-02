//! The editor and MCP run the same checks against the active stack.
use super::{egui, grid_slider, t, AnimApp, RpcRequest};
use serde_json::{json, Value};

pub(super) struct SlashReview {
    speed: f32,
    inner: bool,
    direction: &'static str,
    last: Option<(Option<usize>, u64, Result<Value, String>)>,
}

impl Default for SlashReview {
    fn default() -> Self {
        Self {
            speed: 10.0,
            inner: false,
            direction: "any",
            last: None,
        }
    }
}

impl SlashReview {
    pub(super) fn fill_requirements(&self, params: &mut Value) {
        params["min_speed_mps"] = json!(self.speed);
        params["cut_edge"] = json!(if self.inner { "inner" } else { "outer" });
        params["direction"] = json!(self.direction);
    }
}

impl AnimApp {
    pub(super) fn draw_slash_review(&mut self, ui: &mut egui::Ui, has_clip: bool) {
        let locked = self.current_stack().and_then(|s| s.slash_intent.clone());
        let dirs = [
            ("any", t("자유", "Any")),
            ("down", t("아래", "Down")),
            ("up", t("위", "Up")),
            ("left", t("왼쪽", "Left")),
            ("right", t("오른쪽", "Right")),
        ];
        ui.strong(t("검격 완성 조건", "Slash requirements"));
        let mut method = None;
        if let Some(intent) = locked {
            let dir = dirs
                .iter()
                .find(|(key, _)| intent["direction"] == *key)
                .map_or(dirs[0].1, |d| d.1);
            let edge = if intent["cut_edge"] == "inner" {
                t("안쪽 날", "Inner edge")
            } else {
                t("바깥 날", "Outer edge")
            };
            let target = &intent["target"];
            ui.label(format!(
                "{} · {edge} · {dir} · ≥ {:.1} m/s",
                t("잠김", "Locked"),
                intent["min_speed_mps"].as_f64().unwrap_or_default()
            ));
            ui.small(format!(
                "{} · {:.2} m · {:.0}° · {:.2}–{:.2} m",
                t("잠근 목표", "Locked target"),
                target["distance"].as_f64().unwrap_or_default(),
                target["angle"].as_f64().unwrap_or_default(),
                target["height"][0].as_f64().unwrap_or_default(),
                target["height"][1].as_f64().unwrap_or_default()
            ))
            .on_hover_text(t(
                "위의 적 기둥을 옮겨도 검사에는 잠근 거리, 방향, 높이를 씁니다.",
                "Moving the post does not change the locked distance, angle or height.",
            ));
            ui.horizontal_wrapped(|ui| {
                if ui.button(t("검격 검사", "Check slash"))
                    .on_hover_text(t("현재 클립의 타격과 신체 경고를 잠근 조건으로 검사합니다.", "Check this clip against the locked requirements.")).clicked() {
                    method = Some("validate_slash");
                }
                if ui.button(t("완성 판정", "Finalize slash"))
                    .on_hover_text(t("현재 클립을 다시 검사합니다. 필수 조건을 모두 확인하고 통과해야 완성됩니다.", "Run all checks again. Completion requires every mandatory check to pass.")).clicked() {
                    method = Some("finalize_slash");
                }
            });
        } else if self.current_stack().is_some_and(|s|s.motion_style.is_some()) {
            ui.small(t("다른 종류의 동작으로 잠긴 클립입니다.", "Locked to a different action."));
        } else {
            let draft = &mut self.review.slash;
            egui::Grid::new("slash_speed")
                .num_columns(3)
                .show(ui, |ui| {
                    grid_slider(
                        ui,
                        t("최소 속도", "Min speed"),
                        &mut draft.speed,
                        0.1..=100.0,
                        egui::SliderClamping::Edits,
                        Some(1),
                        false,
                        "m/s",
                        t(
                            "검이 목표에 닿는 곳에서 요구할 최소 속도입니다.",
                            "Minimum speed at the point of contact.",
                        ),
                    );
                });
            ui.horizontal_wrapped(|ui| {
                ui.label(t("베는 방향", "Direction"));
                for (key, label) in dirs {
                    ui.selectable_value(&mut draft.direction, key, label)
                        .on_hover_text(t("타격할 때 검이 움직여야 하는 방향입니다. 자유를 고르면 방향을 제한하지 않습니다.", "Required movement at contact. Any leaves direction unrestricted."));
                }
            });
            ui.checkbox(
                &mut draft.inner,
                t(
                    "안쪽 날로 베기",
                    "Use the inner edge",
                ),
            )
            .on_hover_text(t(
                "양날검의 반대쪽 날이나 낫처럼 안으로 향한 외날로 벨 때 켭니다. 외날은 소품에 지정한 날이 먼저 닿아야 합니다. 끄면 바깥 날을 검사합니다.",
                "Check the inner edge of a double-edged blade or an inward-facing single edge. The spine never cuts. Turn off for the outer edge.",
            ));
            if ui.add_enabled(has_clip && self.review.target_on && !self.review.butt, egui::Button::new(t("검격 조건 잠금", "Lock slash requirements")))
                .on_hover_text(t("현재 적 기둥과 베기 조건을 이 클립에 고정합니다. 잘못 잠갔다면 실행 취소하세요.", "Lock this target and slash requirements to the clip. Undo to revert."))
                .on_disabled_hover_text(t("모델과 클립을 열고 적 기둥을 켠 뒤 자루 끝으로 치는 동작을 끄세요.", "Open a model and clip, show the post and disable butt strikes.")).clicked() {
                method = Some("lock_slash");
            }
        }
        if let Some(method) = method {
            let result = if method == "lock_slash" {
                let draft = &self.review.slash;
                let params = json!({"target": self.review.target_json(), "min_speed_mps": draft.speed,
                    "cut_edge": if draft.inner {"inner"} else {"outer"}, "direction": draft.direction});
                // A lock changes the project. Route through the editor's history bridge.
                let reply = self.editor_rpc(
                    &RpcRequest {
                        patience_ms: None,
                        scene: None,
                        id: 0,
                        method: method.into(),
                        params,
                    },
                    None,
                );
                if reply.ok {
                    Ok(reply.result)
                } else {
                    Err(reply.error.unwrap_or_default())
                }
            } else {
                self.read_rpc(method, &json!({}))
            };
            self.review.slash.last = Some((self.active_stack, self.history.revision(), result));
        }
        let Some((clip, rev, result)) = &self.review.slash.last else {
            return;
        };
        if *clip != self.active_stack || *rev != self.history.revision() {
            self.review.slash.last = None;
            return;
        }
        let bad = ui.visuals().error_fg_color;
        match result {
            Err(e) => {
                ui.colored_label(bad, e);
            }
            Ok(v) => {
                let status = match v["status"].as_str() {
                    Some("locked") => return,
                    Some("passed") => t("검사 통과 · 완성 판정 전", "Passed, not finalized"),
                    Some("finalized") => t("완성 판정 통과", "Finalized"),
                    Some("blocked") => t("완성 불가", "Blocked"),
                    _ => t("확인 불가", "Unverified"),
                };
                ui.label(format!("{} · {status}", t("지난 실행 결과", "Last result")));
                ui.small(t(
                    "클립이나 무기를 바꾼 뒤에는 다시 판정하세요.",
                    "Run again after changes to the clip or weapon.",
                ));
                if let Some(speed) = v["speed_mps"].as_f64() {
                    ui.label(format!(
                        "{} {speed:.2} m/s",
                        t("접촉 속도", "Contact speed")
                    ));
                }
                for issue in v["issues"].as_array().into_iter().flatten() {
                    let block = issue["blocking"].as_bool().unwrap_or(true);
                    let label = if block {
                        t("차단", "Blocking")
                    } else {
                        t("참고", "Advisory")
                    };
                    let color = if block {
                        bad
                    } else {
                        ui.visuals().text_color()
                    };
                    let msg = issue["message"]
                        .as_str()
                        .or(issue["code"].as_str())
                        .unwrap_or("—");
                    let severity = match issue["severity"].as_str() {
                        Some("UNVERIFIED") => t("미측정", "UNVERIFIED"),
                        other => other.unwrap_or("—"),
                    };
                    let data = &issue["data"];
                    let frame = data["frame"]
                        .as_u64()
                        .map_or(String::new(), |f| format!(" · {f}f"));
                    let part = data["part"]
                        .as_str()
                        .map_or(String::new(), |p| format!(" · {p}"));
                    ui.colored_label(color, format!("[{label} {severity}{frame}{part}] {msg}"));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn slash_buttons_handle_pointer_input() {
        let _guard = super::super::tests::TEST_DEVICE
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut app = super::super::tests::regression_app();
        app.review.target_on = true;
        let ctx = egui::Context::default();
        let frame = |a: &mut AnimApp, events| {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(420., 900.),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| a.draw_slash_review(ui, true),
            );
            out.textures_delta.clear();
            out
        };
        for label in [
            t("검격 조건 잠금", "Lock slash requirements"),
            t("검격 검사", "Check slash"),
            t("완성 판정", "Finalize slash"),
        ] {
            let _ = frame(&mut app, vec![]);
            let output = frame(&mut app, vec![]);
            let pos = output
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Text(x) if x.galley.text() == label => {
                        Some(x.pos + x.galley.size() / 2.)
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("button missing: {label}"));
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
            assert!(app.current_stack().unwrap().slash_intent.is_some());
            let (_, _, reply) = app.review.slash.last.take().expect("button did not run");
            let v = reply.unwrap();
            assert_eq!(
                v["status"],
                if label == t("검격 조건 잠금", "Lock slash requirements") {
                    "locked"
                } else {
                    "unverified"
                }
            );
        }
    }
}
