use super::{egui, grid_slider, t, AnimApp, Feature, RpcRequest};
use anim_core::motion_style::*;
use serde_json::{json, Value};
use std::collections::BTreeSet;

#[derive(Default)]
pub(super) struct MotionPanel {
    selections: [usize; 9],
    required: BTreeSet<String>,
    repeat: bool,
    goal: f32,
    use_speed: bool,
    ground_speed: f32,
    last: Option<(Option<usize>, u64, Result<Value, String>)>,
}
fn title(c: &Choice) -> &'static str {
    t(c.1, c.2)
}
fn display(r: &Rule) -> &str {
    if crate::lang::is_english() {
        &r.english
    } else {
        &r.label
    }
}
fn choose(ui: &mut egui::Ui, name: &str, k: &mut usize, options: &[Choice], tip: &str) {
    ui.label(name).on_hover_text(tip);
    egui::ComboBox::from_id_salt(name)
        .width(137.)
        .selected_text(title(&options[*k]))
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show_ui(ui, |ui| {
            for (i, c) in options.iter().enumerate() {
                ui.selectable_value(k, i, title(c))
                    .on_hover_text(tip)
                    .on_disabled_hover_text(t("잠근 조건은 되돌린 뒤 바꿀 수 있습니다.", "Undo the lock to change this choice."));
            }
        })
        .response
        .on_hover_text(tip)
        .on_disabled_hover_text(t("잠근 조건은 되돌린 뒤 바꿀 수 있습니다.", "Undo the lock to change this choice."));
    ui.end_row();
}
fn unit(r: &Rule) -> &str {
    if crate::lang::is_english() {
        &r.unit
    } else {
        r.korean_unit()
    }
}

fn recommended_speed(input: &Value, model: Option<&anim_core::Model>) -> Option<f32> {
    let preview = preview(input).ok()?;
    let relative = preview["gait_hint"]["speed_in_statures_per_sec"].as_f64()? as f32;
    let height = model
        .map(|m| {
            let (lo, hi) = m.compute_bounds();
            (hi.y - lo.y) * anim_core::anatomy::physical_metres_per_unit(&m.skeleton)
        })
        .filter(|h| h.is_finite() && *h > 0.1)
        .unwrap_or(1.7);
    Some((relative * height).clamp(0., 100.))
}

fn rule_label(r: &Rule) -> String {
    format!(
        "{}  {:.1}–{:.1} {}",
        display(r),
        r.ideal[0],
        r.ideal[1],
        unit(r)
    )
}
fn bounds(r: &Rule) -> String {
    format!(
        "{} {:.1}–{:.1} · {} {:.1}–{:.1} · {} {:.1}–{:.1} {}",
        t("허용", "Allowed"),
        r.allowed[0],
        r.allowed[1],
        t("주의", "Warning"),
        r.warning[0],
        r.warning[1],
        t("한계", "Limit"),
        r.limit[0],
        r.limit[1],
        unit(r)
    )
}
impl AnimApp {
    pub(super) fn motion_review_panel(&mut self, ui: &mut egui::Ui) {
        if !self.shown(Feature::MotionReview) {
            return;
        }
        egui::CollapsingHeader::new(t("동작 스타일과 완성도", "Style and motion quality"))
            .show(ui, |ui| self.motion_content(ui))
            .header_response
            .on_hover_text(t(
                "동작을 만들기 전에 기준을 정하고, 현재 자세와 경고를 함께 검사합니다.",
                "Choose a style before editing and check the current clip and warnings.",
            ));
    }
    fn motion_content(&mut self, ui: &mut egui::Ui) {
        let locked = self.current_stack().and_then(|s| s.motion_style.clone());
        let slash = self
            .current_stack()
            .is_some_and(|s| s.slash_intent.is_some());
        let ready = self.model.is_some() && self.current_stack().is_some();
        let mut command = None;
        let roles = presets();
        let opts: [(&str, &[Choice], &str, &str); 9] = [
            (
                "action",
                ACTIONS,
                t("동작", "Action"),
                t(
                    "만들 동작에 필요한 조건을 고릅니다.",
                    "Choose the action to check.",
                ),
            ),
            (
                "preset",
                &roles,
                t("기본 스타일", "Preset"),
                t(
                    "신분과 역할에 따라 자세와 걸음 범위를 정합니다.",
                    "Set posture and gait by role.",
                ),
            ),
            (
                "rig",
                RIGS,
                t("신체 유형", "Rig"),
                t(
                    "뼈대에 맞게 몸 유형을 선택합니다. 비사람형에는 사람의 팔과 무릎 기준을 적용하지 않습니다.",
                    "Match the skeleton. Nonhuman rigs skip human arm and knee limits.",
                ),
            ),
            (
                "build",
                BUILDS,
                t("체형", "Build"),
                t(
                    "보폭과 발 간격 기준을 조절합니다.",
                    "Adjust step length and stance.",
                ),
            ),
            (
                "personality",
                TRAITS,
                t("성격", "Personality"),
                t(
                    "고개, 팔과 몸짓의 기준을 바꿉니다.",
                    "Adjust head and arm movement.",
                ),
            ),
            (
                "emotion",
                EMOTIONS,
                t("감정", "Emotion"),
                t(
                    "감정에 맞는 자세와 걸음 범위를 더합니다.",
                    "Modify posture and gait for the emotion.",
                ),
            ),
            (
                "state",
                STATES,
                t("상태", "State"),
                t(
                    "전투, 부상 등에 맞게 지지 자세를 조절합니다.",
                    "Change stance for combat, injury and other states.",
                ),
            ),
            (
                "weapon",
                WEAPONS,
                t("무기", "Weapon"),
                t(
                    "양손 무기는 타격·방어 또는 지정한 구간에서 두 손으로 잡습니다. 그 밖에는 보조 손을 떼어도 됩니다.",
                    "Two-handed weapons require both hands during impact, guard or the specified interval. The off hand may release otherwise.",
                ),
            ),
            ("arm_posture", ARM_POSTURES, t("걸을 때 팔 자세", "Walking arms"),
                t("기존 자세는 팔 높이를 유지합니다. 손을 내리면 빈손만 허벅지 옆으로 내리고, 전투 자세는 높이 든 팔을 허용합니다.",
                  "Keep the current pose, lower free hands beside the thighs, or allow raised arms for combat.")),
        ];
        if let Some(v) = &locked {
            let req = &v["request"];
            let desc = opts
                .iter()
                .filter_map(|(key, choices, _, _)| {
                    choices.iter().find(|x| req[*key] == x.0).map(title)
                })
                .collect::<Vec<_>>()
                .join(" · ");
            ui.strong(format!("{} · {desc}", t("잠김", "Locked")));
            if let Ok(b) = serde_json::from_value::<Brief>(v.clone()) {
                ui.collapsing(t("잠근 수치 보기", "Locked ranges"), |ui| {
                    for r in b.rules.values() {
                        ui.label(format!(
                            "{}{}",
                            if r.required { "★ " } else { "" },
                            rule_label(r)
                        ))
                        .on_hover_text(bounds(r));
                    }
                    if let Some(goal) = b.request.min_score {
                        ui.label(format!("{} {goal:.1}", t("목표 점수", "Target score")));
                    }
                    if let Some(speed) = b.request.ground_speed_mps {
                        ui.label(format!("{} {speed:.2} {}", t("지면 속도", "Ground speed"), t("미터/초", "m/s")));
                    }
                    if b.request.loop_required == Some(true) {
                        ui.label(t("반복 연결 필수", "Loop required"));
                    }
                    if let Some([lo, hi]) = b.request.grip_required() {
                        ui.label(format!("{} {lo:.3}–{hi:.3} {}", t("양손 필수 구간", "Required grip"), t("초", "s")))
                            .on_hover_text(t("이 구간에서만 두 손으로 잡아야 합니다. 구간은 잠글 때 MCP에서 지정합니다.",
                                "Hold with both hands only during this interval. Set it via MCP when locking."));
                    }
                    if let Some([lo, hi]) = b.request.hit_window {
                        ui.label(format!(
                            "{} {lo:.3}–{hi:.3} {}",
                            t("판정 구간", "Contact window"), t("초", "s")
                        ));
                    }
                })
                .header_response
                .on_hover_text(t(
                    "별표는 허용 한계를 넘으면 완성을 막는 항목입니다.",
                    "Starred rules block completion outside their limits.",
                ));
            }
            ui.horizontal_wrapped(|ui|{
 for (method,label,tip) in [
 ("validate_motion",t("스타일 검사","Check style"),t("전체 경고와 스타일 수치를 현재 클립에서 다시 측정합니다.","Measure warnings and style on the active clip.")),
 ("finalize_motion",t("동작 완성 판정","Finalize motion"),t("필수 항목과 목표 점수를 다시 확인합니다. 미측정 필수 항목도 완성을 막습니다.","Recheck all requirements. Missing required data also blocks completion."))]{
 if ui.add_enabled(ready,egui::Button::new(label)).on_hover_text(tip).on_disabled_hover_text(t("모델과 클립을 먼저 여세요.","Open a model and clip first.")).clicked(){command=Some((method,json!({})));}}
 });
        } else {
            let target = self.review.target_json();
            let draft = &mut self.review.motion;
            let old = draft.selections;
            if slash {
                draft.selections[0] = ACTIONS.iter().position(|x| x.0 == "slash").unwrap();
            }
            egui::Grid::new("motion_select")
                .num_columns(2)
                .show(ui, |ui| {
                    for (i, (_, list, name, tip)) in opts.iter().enumerate() {
                        if i == 0 && slash {
                            ui.label(*name);
                            ui.label(title(&list[draft.selections[0]])).on_hover_text(t(
                                "이미 잠긴 검격 조건을 유지합니다.",
                                "Existing slash lock is preserved.",
                            ));
                            ui.end_row();
                        } else {
                            choose(ui, name, &mut draft.selections[i], list, tip);
                        }
                    }
                });
            if old != draft.selections {
                draft.required.clear();
                draft.last = None;
            }
            let mut input = json!({});
            for (i, (k, list, _, _)) in opts.iter().enumerate() {
                input[*k] = json!(list[draft.selections[i]].0);
            }
            let is_attack = matches!(input["action"].as_str(), Some("slash" | "thrust" | "strike"));
            if input["action"] == "strike" || input["action"] == "thrust" && input["rig"] == "multiped" {
                let bone = self.render_opts.selected_bone.zip(self.model.as_ref()).and_then(|(b, m)| m.skeleton.bones.get(b)).map(|b| b.name.clone());
                ui.label(format!("{}: {}", t("때리는 본", "Striking bone"), bone.as_deref().unwrap_or(t("없음", "None"))))
                    .on_hover_text(t("뷰포트나 본 목록에서 지금 고른 본으로 때리는지 검사합니다. 주먹이면 손, 발차기면 발, 거미가 침으로 찌르면 침의 끝 본을 고르세요.",
                        "The bone picked in the viewport or list. Pick the hand for a punch, the foot for a kick, the last bone of the sting for a spider's thrust."));
                input["strike_bone"] = json!(bone);
            }
            if is_attack && !slash {
                if !target.is_null() {
                    input["target"] = target;
                }
                if input["action"] == "slash" {
                    ui.small(t(
                        "사용할 날, 방향과 속도는 검격 완성 조건에서 정합니다.",
                        "Choose edge, direction and speed under Slash requirements.",
                    ));
                    self.review.slash.fill_requirements(&mut input);
                }
            }
            ui.checkbox(
                &mut draft.repeat,
                t("반복 연결 필수", "Require loop continuity"),
            )
            .on_hover_text(t(
                "반복해서 재생할 때 시작과 끝의 위치와 회전이 이어져야 합니다.",
                "Check start and end position and rotation for a looping clip.",
            ));
            input["loop_required"] = json!(draft.repeat);
            let gait = matches!(input["action"].as_str(), Some("walk" | "run" | "side_step"));
            if gait {
                let toggled = ui.checkbox(&mut draft.use_speed, t("지면 속도 지정", "Specify ground speed"))
                    .on_hover_text(t("제자리에서 걷거나 달리면 켜고 게임에서 이동하는 속도를 넣으세요. 몸이 직접 이동하면 꺼 두세요.",
                        "Enable for in-place gait and enter game speed. Leave off for root motion.")).changed();
                if draft.use_speed && toggled {
                    draft.ground_speed = recommended_speed(&input, self.model.as_ref()).unwrap_or(0.);
                }
            }
            egui::Grid::new("motion_goal")
                .num_columns(3)
                .show(ui, |ui| {
                    if gait {
                        let tip = t("디딘 발이 미끄러지는지 잽니다. 권장값을 실제 게임 속도로 바꾸세요. 10을 넘으면 숫자 칸에 최대 100까지 입력하세요.",
                                    "Set game speed to check foot slip. Type values above 10 up to 100.");
                        let disabled = t("지면 속도 지정을 먼저 켜세요.", "Enable Specify ground speed first.");
                        ui.label(t("지면 속도", "Ground speed")).on_hover_text(tip);
                        let speed = crate::lang::slider_widget(&mut draft.ground_speed, 0.0..=10.,
                            egui::SliderClamping::Never, Some(2), false);
                        if ui.add_enabled(draft.use_speed, speed)
                            .on_hover_text(tip).on_disabled_hover_text(disabled).changed() {
                            draft.ground_speed = draft.ground_speed.clamp(0., 100.);
                        }
                        ui.label(t("미터/초", "m/s")).on_hover_text(tip);
                        ui.end_row();
                    }
                    grid_slider(
                        ui,
                        t("목표 점수", "Target score"),
                        &mut draft.goal,
                        0.0..=100.,
                        egui::SliderClamping::Edits,
                        Some(0),
                        false,
                        t("점", "pt"),
                        t(
                            "이 점수보다 낮으면 완성을 막습니다. 0이면 점수 조건을 끕니다.",
                            "Block completion below this score. Zero disables the score target.",
                        ),
                    );
                });
            if gait && draft.use_speed { input["ground_speed_mps"] = json!(draft.ground_speed); }
            if draft.goal > 0. {
                input["min_score"] = json!(draft.goal);
            }
            let preview = resolve(&input);
            match &preview {
                Err(e) => {
                    ui.colored_label(ui.visuals().error_fg_color, e);
                }
                Ok(b) => {
                    ui.collapsing(format!("{} ({})",t("권장 수치와 필수 항목","Ranges and requirements"),b.rules.len()),|ui|{
 ui.small(t("체크한 항목은 한계를 넘거나 측정할 수 없으면 완성이 차단됩니다. 조합을 바꾸면 체크가 초기화됩니다.","Checked rules block on missing data or a limit breach. Changing choices resets the checks."));
 for(id,r)in &b.rules{
 let mut on=draft.required.contains(id);
 if ui.checkbox(&mut on,rule_label(r)).on_hover_text(format!("{}\n{}",bounds(r),t("이 항목을 필수 조건으로 지정합니다.","Make this a required rule."))).changed(){
 if on{draft.required.insert(id.clone());}else{draft.required.remove(id);}
 }
 }
 }).header_response.on_hover_text(t("각 항목의 권장 범위를 보고, 반드시 지켜야 할 항목을 고릅니다.","View recommended ranges and mark required checks."));
                }
            }
            let need_target =
                is_attack && !slash && (input["target"].is_null() || self.review.butt);
            if need_target {
                ui.small(t(
                    "검수에서 적 기둥을 켜고 자루 끝 타격을 끄세요.",
                    "Enable the enemy post and disable butt strikes.",
                ));
            }
            if ui
                .add_enabled(
                    ready && !need_target && preview.is_ok(),
                    egui::Button::new(t("동작 스타일 잠금", "Lock motion style")),
                )
                .on_hover_text(t(
                    "현재 클립에 조건을 저장합니다. 처음부터 다시 고르려면 잠금 직후 되돌리세요.",
                    "Lock these requirements to this clip. Undo immediately to change them.",
                ))
                .on_disabled_hover_text(t(
                    "모델과 클립을 열고 충돌하는 조건이나 누락된 목표를 확인하세요.",
                    "Open a model and clip. Resolve conflicts and supply a target for attacks.",
                ))
                .clicked()
            {
                input["required"] = json!(draft.required);
                command = Some(("lock_motion_style", input));
            }
        }
        if let Some((method, params)) = command {
            let result = if method == "lock_motion_style" {
                let reply = self.editor_rpc(
                    &RpcRequest {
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
                self.read_rpc(method, &params)
            };
            self.review.motion.last = Some((self.active_stack, self.history.revision(), result));
        }
        if let Some((i, rev, res)) = &self.review.motion.last {
            if *i != self.active_stack || *rev != self.history.revision() {
                self.review.motion.last = None;
                return;
            }
            match res {
                Err(e) => {
                    ui.colored_label(ui.visuals().error_fg_color, e);
                }
                Ok(v) if v["status"] != "locked" => show_result(ui, v),
                _ => {}
            }
        }
    }
}
fn show_result(ui: &mut egui::Ui, v: &Value) {
    let status = match v["status"].as_str() {
        Some("passed") => t("검사 통과 · 판정 전", "Passed, pending finalization"),
        Some("finalized") => t("완성 판정 통과", "Finalized"),
        Some("blocked") => t("완성 불가", "Blocked"),
        _ => t("확인 불가", "Unverified"),
    };
    ui.separator();
    ui.strong(format!("{} · {status}", t("지난 실행", "Last check")));
    if let Some(arms) = v["free_arm_raised_pct"].as_object() {
        for (key,label) in [("left",t("왼손","Left hand")),("right",t("오른손","Right hand"))] {
            let pct = arms.get(key).and_then(Value::as_f64).map(|x|format!("{x:.1}%"))
                .unwrap_or_else(|| t("미측정", "Not measured").to_owned());
            ui.label(format!("{} {label} · {pct}",t("빈손을 든 비율", "Raised free hand")))
                .on_hover_text(t("팔꿈치를 45도 넘게 굽히고 손이 골반보다 키의 5% 넘게 높은 시간입니다. 물건을 든 손은 빼고 잽니다.",
                    "Time with the elbow bent over 45 degrees and the free hand above the hips by more than 5% of height."));
        }
    }
    if let Some(events) = v["lock_history"].as_array().filter(|e| e.len() > 1) {
        let labels = events.iter().map(|row| match row["event"].as_str() {
            Some("unlock") if row["mcp"] == true => t("MCP 잠금 해제", "MCP undo"),
            Some("unlock") => t("잠금 해제", "Undo"),
            Some("redo") => t("다시 실행", "Redo"),
            Some("relock") => t("재잠금", "Relock"),
            Some("rename") => t("이름 변경", "Renamed"),
            Some("intent") => t("의도 제출", "Intent"),
            _ => t("잠금", "Lock"),
        }).collect::<Vec<_>>();
        ui.small(labels.join(" → "));
    }
    if let Some(score) = v["score"].as_f64() {
        ui.heading(format!("{score:.1} / 100"));
        ui.label(format!(
            "{} {}/{} · {} {}/{} · {} {}",
            t("필수", "Required"),
            v["required"]["passed"],
            v["required"]["total"],
            t("측정", "Measured"),
            v["coverage"]["measured"],
            v["coverage"]["total"],
            t("차단", "Blocking"),
            v["blocking_count"]
        ));
        ui.small(t(
            "편집 후 다시 판정하세요. 점수는 제작용 기준입니다.",
            "Run again after editing. This is a design rubric.",
        ));
        for row in v["categories"].as_array().into_iter().flatten() {
            let points = row["points"].as_f64().unwrap_or_default();
            let max = row["max"].as_f64().unwrap_or(1.);
            if max <= 0. { continue; }
            let key = row[if crate::lang::is_english() {
                "key"
            } else {
                "label"
            }]
            .as_str()
            .unwrap_or_default();
            ui.add(
                egui::ProgressBar::new((points / max) as f32)
                    .text(format!("{key}   {points:.1}/{max:.1}")),
            )
            .on_hover_text(format!(
                "{} {}/{}",
                t("실측 항목", "Measured checks"),
                row["measured"],
                row["checks"]
            ));
        }
    }
    ui.collapsing(
        t("스타일 실측과 이탈 구간", "Style measurements and ranges"),
        |ui| {
            for (id, r) in v["style_results"].as_object().into_iter().flatten() {
                let rule = &v["style"]["rules"][id];
                let name = rule[if crate::lang::is_english() {
                    "english"
                } else {
                    "label"
                }]
                .as_str()
                .unwrap_or(id);
                ui.strong(name);
                if let Ok(rule) = serde_json::from_value::<Rule>(rule.clone()) {
                    ui.small(rule_label(&rule)).on_hover_text(bounds(&rule));
                }
                if let Some(mean) = r["mean"].as_f64() {
                    ui.label(format!(
                        "{} {mean:.1} · {} {:.1} · {:.0}% {}",
                        t("평균", "Mean"),
                        t("최대", "Max"),
                        r["max"].as_f64().unwrap_or_default(),
                        r["ideal_pct"].as_f64().unwrap_or_default(),
                        t("권장 범위", "in target")
                    ));
                    if r["outside_frames"].as_u64().unwrap_or_default() > 0 {
                        ui.small(format!(
                            "{} {} {}  {}",
                            t("한계 초과", "Beyond limit"),
                            r["intervals"]
                                .as_array()
                                .into_iter()
                                .flatten()
                                .take(5)
                                .map(|x| format!("{}–{}", x[0], x[1]))
                                .collect::<Vec<_>>()
                                .join(", "),
                            t("프레임", "f"),
                            r["outside_s"]
                                .as_f64()
                                .map(|x| format!("{x:.3}{}", t("초", "s")))
                                .unwrap_or_default()
                        ));
                    }
                } else {
                    ui.label(t("측정 불가", "Not measured"));
                }
            }
        },
    )
    .header_response
    .on_hover_text(t(
        "평균과 최대, 권장 범위에 들어간 비율과 한계를 넘은 프레임을 봅니다.",
        "See mean, maximum, target compliance and frames beyond limits.",
    ));
    for x in v["issues"].as_array().into_iter().flatten() {
        let label = match x["severity"].as_str() {
            Some("UNVERIFIED") => t("미측정", "UNVERIFIED"),
            Some(s) => s,
            None => "?",
        };
        let msg = if crate::lang::is_english() {
            x["code"].as_str()
        } else {
            x["message"].as_str()
        }
        .unwrap_or("—");
        let f = x["data"]["frame"]
            .as_u64()
            .map(|i| format!(" · {i}{}", t("프레임", "f")))
            .unwrap_or_default();
        ui.colored_label(
            if x["blocking"] == true {
                ui.visuals().error_fg_color
            } else {
                ui.visuals().text_color()
            },
            format!("[{label}{f}] {msg}"),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn motion_panel_clicks_lock_check_finalize_and_undo() {
        let _guard = super::super::tests::TEST_DEVICE
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut app = super::super::tests::regression_app();
        let before = app.current_stack().unwrap().clone();
        let ctx = egui::Context::default();
        let frame = |a: &mut AnimApp, events| {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(345., 1250.),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| a.motion_content(ui),
            );
            out.textures_delta.clear();
            out
        };
        for label in [
            t("지면 속도 지정", "Specify ground speed"),
            t("동작 스타일 잠금", "Lock motion style"),
            t("스타일 검사", "Check style"),
            t("동작 완성 판정", "Finalize motion"),
        ] {
            let _ = frame(&mut app, vec![]);
            let out = frame(&mut app, vec![]);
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
            if label == t("지면 속도 지정", "Specify ground speed") {
                let speed = app.review.motion.ground_speed;
                assert!(app.review.motion.use_speed && speed > 0. && speed < 10.);
                continue;
            }
            let style = app.current_stack().unwrap().motion_style.as_ref().unwrap();
            assert_eq!(style["request"]["ground_speed_mps"],json!(app.review.motion.ground_speed));
            let (_, _, response) = app.review.motion.last.take().unwrap();
            let v = response.unwrap();
            assert_eq!(
                v["status"],
                if label == t("동작 스타일 잠금", "Lock motion style") {
                    "locked"
                } else {
                    "unverified"
                }
            );
        }
        assert!(app.step_history(true).is_some());
        let restored = app.current_stack().unwrap();
        assert_eq!(restored.lock_history.last().unwrap()["event"], "unlock");
        assert_eq!(restored, &anim_core::LayerStack { lock_history: restored.lock_history.clone(), ..before });
    }
}
