//! Shows a clip's production intent and runs every check for it. MCP exports obey the same verdict; the menus only show it.
use super::{egui, grid_slider, t, AnimApp, Feature, RpcRequest};
use crate::lang::sticky_combo;
use anim_core::session::{ATTACK_TYPES, EFFECTS};
use serde_json::{json, Value};

#[derive(Default)]
pub(super) struct ProductionPanel {
    clip: Option<usize>,
    editing: bool,
    purpose: String,
    reason: String,
    attack: usize,
    /// 0 is none, then `EFFECTS`.
    effect: usize,
    hits: Vec<Moment>,
    shots: Vec<Moment>,
    speed: f32,
    /// Where the speed slider stood when the form was opened.
    opened_speed: f32,
    /// The form being edited. What the panel has no field for stays as it was submitted.
    kept: Value,
    error: Option<String>,
    /// Statuses of every clip, and the state they were read at.
    seen: Option<(u64, Value)>,
}

/// One hit or shot: its time, and everything else the form said about it.
#[derive(Clone, Default)]
struct Moment {
    time: f32,
    kept: Value,
}
impl Moment {
    fn form(&self) -> Value {
        let mut out = if self.kept.is_object() { self.kept.clone() } else { json!({}) };
        // An untouched time keeps its exact value; the slider holds fewer digits.
        if out["time_s"].as_f64().is_none_or(|t| t as f32 != self.time) {
            out["time_s"] = json!(self.time);
        }
        out
    }
}

impl ProductionPanel {
    pub(super) fn forget(&mut self) {
        self.seen = None;
    }

    fn load(&mut self, clip: Option<usize>, form: &Value) {
        let times = |key: &str| form[key].as_array().into_iter().flatten()
            .filter_map(|h| Some(Moment { time: h["time_s"].as_f64()? as f32, kept: h.clone() })).collect();
        // A hit may leave its speed to the style, so the slider shows the first speed the form does name.
        let speed = form["hits"].as_array().into_iter().flatten().filter(|h| h["type"] != "slash").chain([&form["style"]])
            .find_map(|h| h["min_speed_mps"].as_f64()).unwrap_or(2.5) as f32;
        *self = Self {
            clip,
            purpose: form["purpose"].as_str().unwrap_or_default().into(),
            reason: form["reason"].as_str().unwrap_or_default().into(),
            attack: ATTACK_TYPES.iter().position(|c| form["attack_type"] == c.0).unwrap_or(0),
            hits: times("hits"),
            shots: times("shots"),
            effect: EFFECTS.iter().position(|c| form["effect"] == c.0).map_or(0, |i| i + 1),
            speed,
            opened_speed: speed,
            kept: form.clone(),
            seen: self.seen.take(),
            ..Default::default()
        };
    }

    fn form(&self, style: &Value, target: &Value) -> Value {
        let kind = ATTACK_TYPES[self.attack].0;
        let mut form = json!({"purpose":self.purpose,"attack_type":kind,"loop":style["loop_required"] == true,"style":style});
        if !self.reason.trim().is_empty() {
            form["reason"] = json!(self.reason);
        }
        if melee(kind) {
            // Moved, the slider sets every hit; left alone, each keeps its own, also when it named none.
            let moved = self.speed != self.opened_speed || self.kept["attack_type"] != kind;
            form["hits"] = self.hits.iter().map(|m| {
                let mut hit = m.form();
                // A slash already has its speed in the locked requirements.
                if hit["type"].as_str().unwrap_or(kind) != "slash" && (moved || m.kept.is_null()) {
                    hit["min_speed_mps"] = json!(self.speed);
                }
                hit
            }).collect();
        }
        if !matches!(kind, "none" | "setup") && !self.shots.is_empty() {
            form["shots"] = self.shots.iter().map(|m| {
                let mut shot = m.form();
                if shot["target"].is_null() {
                    shot["target"] = target.clone();
                }
                shot
            }).collect();
        }
        if kind == "special" && self.effect > 0 {
            form["effect"] = json!(EFFECTS[self.effect - 1].0);
        }
        if !self.kept["change_reason"].is_null() {
            form["change_reason"] = self.kept["change_reason"].clone();
        }
        form
    }
}

fn melee(kind: &str) -> bool {
    matches!(kind, "slash" | "thrust" | "strike")
}

/// Sliders for the moments of one kind, and buttons that add and take away the last.
fn moments(ui: &mut egui::Ui, id: &str, name: &str, tip: &str, times: &mut Vec<Moment>, end: f32, now: f32) {
    egui::Grid::new(id).num_columns(3).show(ui, |ui| {
        for (n, m) in times.iter_mut().enumerate() {
            grid_slider(ui, &format!("{name} {}", n + 1), &mut m.time, 0.0..=end, egui::SliderClamping::Edits, Some(3), false, t("초", "s"), tip);
        }
    });
    ui.horizontal_wrapped(|ui| {
        if ui.button(format!("{name} {}", t("더하기", "Add"))).on_hover_text(t("타임라인의 지금 시각을 목록에 넣습니다.", "Add the current timeline time.")).clicked() {
            times.push(Moment { time: now.clamp(0., end), kept: Value::Null });
            times.sort_by(|a, b| a.time.total_cmp(&b.time));
        }
        if ui.add_enabled(!times.is_empty(), egui::Button::new(format!("{name} {}", t("빼기", "Remove"))))
            .on_hover_text(t("목록의 마지막 시각을 뺍니다.", "Remove the last time."))
            .on_disabled_hover_text(t("뺄 시각이 없습니다.", "Nothing to remove.")).clicked() {
            times.pop();
        }
    });
}

fn words(status: &Value) -> &'static str {
    match status.as_str() {
        Some("passed") => t("모든 검사 통과", "All checks passed"),
        Some("failed") => t("불합격", "Failed"),
        Some("unverified") => t("확인할 수 없음", "Cannot be confirmed"),
        Some("not_checked") => t("지금 상태로 검사하지 않음", "Not checked in this state"),
        _ => t("제작 의도 없음", "No production intent"),
    }
}

impl AnimApp {
    /// What an automated export would be told now, for every clip.
    fn production_statuses(&mut self) -> Value {
        let state = self.production_view();
        if self.review.production.seen.as_ref().is_none_or(|(s, _)| *s != state) {
            let clips = self.read_rpc("get_production_status", &json!({})).map(|v| v["clips"].clone());
            // An answer that did not come is not an empty list of clips.
            let clips = clips.unwrap_or_else(|e| (0..self.stacks.len()).map(|i| json!({"clip_index":i,"status":"unverified",
                "checks":[{"check":"status","label":"상태 조회","status":"unverified","problems":[{"message":e}]}]})).collect());
            self.review.production.seen = Some((state, clips));
        }
        self.review.production.seen.as_ref().map_or(Value::Null, |s| s.1.clone())
    }

    /// Everything that can change a verdict, cheap enough for every frame: a prop file counts by its size and date
    /// here, while the verdict itself reads its bytes.
    fn production_view(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (self.history.revision(), self.stacks.len(), self.kinematics.apply_limits).hash(&mut h);
        for st in &self.stacks {
            (&st.base.name, st.receipt, st.base.looping).hash(&mut h);
        }
        let mut props = self.saved_props();
        for p in &props {
            let file = match &p.source {
                anim_core::PropSource::File(path) => path.into(),
                anim_core::PropSource::MeshPreset(id) => self.preset_drawer.store.mesh_glb_path(id),
                anim_core::PropSource::Builtin(_) => continue,
            };
            std::fs::metadata(file).ok().map(|m| (m.len(), m.modified().ok())).hash(&mut h);
        }
        props.iter_mut().for_each(|p| p.tracks.clear());
        json!([props, self.physics_ui.colliders, anim_core::joint_limit_overrides(), anim_core::anatomical_limit_overrides(), self.main_joint_overrides]).to_string().hash(&mut h);
        h.finish()
    }

    /// Added to the message after a person exports. The export itself is never stopped.
    pub(super) fn export_note(&mut self, only_active: bool) -> String {
        // What the panel remembers may miss a prop file replaced by one of the same size and date. A save reads the bytes.
        self.review.production.forget();
        let active = self.active_stack.map(|i| i as u64);
        let bad = self.production_statuses().as_array().into_iter().flatten()
            .filter(|c| c["status"] != "passed" && (!only_active || c["clip_index"].as_u64() == active)).count();
        if bad == 0 { return String::new() }
        format!(" · {}: {bad}", t("의도 맞춤 검사를 통과하지 않은 클립(검수 탭에서 확인)", "Clips without a passed check (see Review)"))
    }

    pub(super) fn export_status_line(&mut self, ui: &mut egui::Ui) {
        if self.model.is_none() || self.stacks.is_empty() || !self.shown(Feature::ProductionGate) {
            return;
        }
        let clips = self.production_statuses();
        let clips = clips.as_array().map(Vec::as_slice).unwrap_or_default();
        let ok = clips.iter().filter(|c| c["status"] == "passed").count();
        let text = format!("{} {ok} / {}", t("의도 맞춤 검사를 통과한 클립", "Clips that passed their checks"), clips.len());
        let color = if ok == clips.len() { ui.visuals().text_color() } else { ui.visuals().warn_fg_color };
        ui.colored_label(color, text).on_hover_text(t(
            "직접 내보낼 때는 통과하지 않아도 저장됩니다. AI가 내보낼 때는 하나라도 통과하지 않으면 저장되지 않습니다. 검수 탭의 제작 의도와 전체 검사에서 확인하세요.",
            "You can export anyway. AI exports are refused until every clip passes. See Review.",
        ));
        ui.separator();
    }

    pub(super) fn production_panel(&mut self, ui: &mut egui::Ui) {
        if !self.shown(Feature::ProductionGate) {
            return;
        }
        egui::CollapsingHeader::new(t("제작 의도와 전체 검사", "Intent and full check"))
            .show(ui, |ui| self.production_content(ui))
            .header_response
            .on_hover_text(t(
                "이 동작을 왜 만드는지 적고, 그 뜻에 맞는 검사를 한 번에 모두 돌립니다. AI는 이 검사를 통과해야만 내보낼 수 있습니다.",
                "State why the clip exists and run every matching check at once. AI exports require a pass.",
            ));
    }

    fn production_content(&mut self, ui: &mut egui::Ui) {
        let Some(i) = self.active_stack.filter(|&i| i < self.stacks.len() && self.model.is_some()) else {
            ui.weak(t("모델과 클립을 먼저 여세요.", "Open a model and clip first."));
            return;
        };
        let st = &self.stacks[i];
        let (end, now) = (st.duration() as f32, self.play_time as f32);
        let submitted = st.production_intent.as_ref().map(|v| v["form"].clone());
        let style = st.motion_style.as_ref().map(|v| v["request"].clone());
        if self.review.production.clip != Some(i) {
            self.review.production.load(Some(i), submitted.as_ref().unwrap_or(&Value::Null));
        }
        let status = self.production_statuses()[i]["status"].clone();
        let color = match status.as_str() {
            Some("passed") => egui::Color32::from_rgb(120, 220, 140),
            Some("failed") => ui.visuals().error_fg_color,
            _ => ui.visuals().warn_fg_color,
        };
        ui.colored_label(color, words(&status)).on_hover_text(t(
            "지금 상태 그대로의 결과입니다. 키나 소품, 관절 제한을 조금이라도 바꾸면 다시 검사해야 합니다.",
            "The result for this exact state. Any change to keys, props or limits requires a new check.",
        ));

        let mut submit = false;
        if let Some(form) = submitted.as_ref().filter(|_| !self.review.production.editing) {
            let kind = ATTACK_TYPES.iter().find(|c| form["attack_type"] == c.0).map_or("", |c| t(c.1, c.2));
            ui.label(form["purpose"].as_str().unwrap_or_default());
            ui.small(format!("{kind} · {} {}", t("타격", "Hits"), form["hits"].as_array().map_or(0, Vec::len)));
            if ui.button(t("의도 고쳐 쓰기", "Edit intent"))
                .on_hover_text(t("적어 둔 목적과 타격 시각을 고칩니다. 잠근 동작 스타일은 바뀌지 않습니다.", "Change the purpose and hit times. The locked style stays.")).clicked() {
                self.review.production.load(Some(i), form);
                self.review.production.editing = true;
            }
        } else {
            let has_target = self.review.target_on;
            let d = &mut self.review.production;
            let tip = t("누가 왜 무엇을 하는지 한 문장으로 쓰세요. 예: 기사가 물러난 적을 잡으려고 한 걸음 나가며 검을 내리친다.",
                "One sentence on who does what and why.");
            ui.label(t("이 동작의 목적", "Purpose")).on_hover_text(tip);
            ui.add(egui::TextEdit::multiline(&mut d.purpose).desired_rows(2).desired_width(f32::INFINITY)).on_hover_text(tip);
            let tip = t("직접 때리는지, 쏘는지, 공격이 아닌지 고릅니다. 고른 종류에 맞는 검사가 돌아갑니다.", "Pick how it attacks. The checks follow the choice.");
            egui::Grid::new("production_kind").num_columns(2).show(ui, |ui| {
                ui.label(t("공격 종류", "Attack type")).on_hover_text(tip);
                sticky_combo("production_attack", t(ATTACK_TYPES[d.attack].1, ATTACK_TYPES[d.attack].2), 155.)
                    .show_ui(ui, |ui| for (n, c) in ATTACK_TYPES.iter().enumerate() {
                        ui.selectable_value(&mut d.attack, n, t(c.1, c.2)).on_hover_text(tip);
                    }).response.on_hover_text(tip);
                ui.end_row();
            });
            let kind = ATTACK_TYPES[d.attack].0;
            if melee(kind) {
                moments(ui, "production_hits", t("타격", "Hit"), t("무기나 몸이 처음 닿는 시각입니다. 이 시각 앞뒤 0.1초 안에 닿아야 합니다.",
                    "When it first touches. Contact must happen within 0.1 s."), &mut d.hits, end, now);
                if kind != "slash" {
                    egui::Grid::new("production_speed").num_columns(3).show(ui, |ui| {
                        grid_slider(ui, t("닿는 속도", "Contact speed"), &mut d.speed, 2.0..=30.0, egui::SliderClamping::Edits, Some(1), false, "m/s",
                            t("닿는 순간 무기나 몸이 적어도 이만큼 빨라야 합니다. 찌르기는 2.5, 몸과 둔기 타격은 2 이상입니다.",
                              "Least speed at contact: 2.5 for thrusts, 2 for strikes."));
                    });
                }
            }
            if kind == "special" {
                let tip = t("소환이나 분사처럼 무엇이 적에게 닿는지 고릅니다. 이름에 창이나 칼이 들어가면 꼭 고르고, 나오는 시각에 GroundSpike나 Burst 같은 마커를 놓으세요.",
                    "What reaches the enemy. Needed when the name mentions a weapon. Mark the moment on the timeline.");
                let word = |n: usize| if n == 0 { t("고르지 않음", "Not chosen") } else { t(EFFECTS[n - 1].1, EFFECTS[n - 1].2) };
                egui::Grid::new("production_effect").num_columns(2).show(ui, |ui| {
                    ui.label(t("효과 종류", "Effect")).on_hover_text(tip);
                    sticky_combo("production_effect_kind", word(d.effect), 155.)
                        .show_ui(ui, |ui| for n in 0..=EFFECTS.len() {
                            ui.selectable_value(&mut d.effect, n, word(n)).on_hover_text(tip);
                        }).response.on_hover_text(tip);
                    ui.end_row();
                });
            }
            if !matches!(kind, "none" | "setup") {
                moments(ui, "production_shots", t("발사", "Shot"), t("총이나 활을 쏘는 시각입니다. 이때 총구가 적 기둥을 향해야 합니다. 원거리 공격은 하나 이상 있어야 하고, 쏘지 않는 준비 동작은 공격 종류를 준비로 고르세요.",
                    "When it fires. The muzzle must point at the post. A ranged attack needs at least one."), &mut d.shots, end, now);
            }
            let tip = t("쏘는 공격이나 준비 동작처럼 직접 때리지 않는 이유, 대기나 걷기를 반복하지 않게 만든 이유를 씁니다. 해당하지 않으면 비워 두세요.",
                "Why an attack does not strike, or why an idle or walk does not loop. Otherwise leave empty.");
            ui.label(t("이유", "Reason")).on_hover_text(tip);
            ui.add(egui::TextEdit::singleline(&mut d.reason).desired_width(f32::INFINITY)).on_hover_text(tip);
            let needs_post = !matches!(kind, "none" | "setup") && d.shots.iter().any(|m| m.kept["target"].is_null()) && !has_target;
            submit = ui.add_enabled(style.is_some() && !needs_post, egui::Button::new(t("제작 의도 제출", "Submit intent")))
                .on_hover_text(t("적은 뜻이 클립 이름, 동작 스타일, 든 무기와 맞는지 확인하고 클립에 저장합니다. 실행 취소로 되돌릴 수 있습니다.",
                    "Check the form against the name, style and weapon, then save it on the clip. Undo reverts it."))
                .on_disabled_hover_text(if needs_post { t("발사 목표로 쓸 적 기둥을 먼저 켜세요.", "Show the enemy post first. Shots aim at it.") }
                    else { t("바로 위의 동작 스타일과 완성도에서 동작 스타일을 먼저 잠그세요.", "Lock the motion style above first.") })
                .clicked();
        }
        let check = ui.add_enabled(submitted.is_some(), egui::Button::new(t("의도 맞춤 전체 검사", "Run all checks")))
            .on_hover_text(t("이 동작의 뜻에 맞는 검사를 한 번에 모두 돌립니다. 동작은 바뀌지 않습니다. 몇 초 동안 화면이 멈출 수 있습니다.",
                "Run every check for this intent. The clip does not change. The window may pause for a few seconds."))
            .on_disabled_hover_text(t("먼저 제작 의도를 제출하세요.", "Submit the intent first."))
            .clicked();

        if submit {
            let form = self.review.production.form(&style.unwrap_or_default(), &self.review.target_json());
            // A person at the window may also ask for less. What was accepted before stays in the record.
            let released = self.stacks[i].lock_history.iter().any(|e| e["event"] == "intent");
            if released {
                self.stacks[i].release_intent();
            }
            let reply = self.editor_rpc(&RpcRequest { scene: None, id: 0, method: "submit_production_intent".into(), params: form }, None);
            self.review.production.error = reply.error;
            self.review.production.editing &= !reply.ok;
            if released && !reply.ok {
                self.stacks[i].lock_history.pop();
            }
            self.review.production.forget();
        }
        if check {
            self.review.production.error = self.read_rpc("run_production_checks", &json!({"clips":[i]})).err();
            self.review.production.forget();
        }
        if let Some(e) = &self.review.production.error {
            ui.colored_label(ui.visuals().error_fg_color, e);
        }
        let checks = self.production_statuses()[i]["checks"].clone();
        for (n, c) in checks.as_array().into_iter().flatten().enumerate() {
            show_check(ui, n, c);
        }
        if status == "failed" {
            ui.small(t("직접 내보내기는 막지 않습니다. 고친 뒤 다시 검사하세요.", "You can still export by hand. Fix the clip and check again."));
        }
    }
}

fn show_check(ui: &mut egui::Ui, n: usize, c: &Value) {
    let (mark, color) = match c["status"].as_str() {
        Some("passed") => (t("통과", "Passed"), ui.visuals().text_color()),
        Some("not_applicable") => (t("해당 없음", "Not needed"), ui.visuals().weak_text_color()),
        Some("unverified") => (t("잴 수 없음", "Not measured"), ui.visuals().error_fg_color),
        _ => (t("불합격", "Failed"), ui.visuals().error_fg_color),
    };
    let name = c[if crate::lang::is_english() { "check" } else { "label" }].as_str().unwrap_or_default();
    let hit = c["hit"].as_u64().map(|h| format!(" {h}")).unwrap_or_default();
    ui.push_id(n, |ui| {
        ui.colored_label(color, format!("{name}{hit} · {mark}")).on_hover_text(format!("{}: {}", t("기준", "Limit"), c["limit"].as_str().unwrap_or("—")));
        for p in c["problems"].as_array().into_iter().flatten() {
            let frame = p["frame"].as_u64().map(|f| format!(" · {f}{}", t("프레임", "f"))).unwrap_or_default();
            ui.label(format!("• {}{frame}", p["message"].as_str().unwrap_or_default()));
            ui.small(p["fix"].as_str().unwrap_or_default());
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[path = "../../../anim_core/tests/common/production_fixture.rs"]
    #[allow(dead_code)]
    mod fixture;

    fn app(name: &str, frames: u32, keys: &[(&str, u32, [f32; 3])]) -> AnimApp {
        let mut app = super::super::tests::regression_app();
        let s = fixture::session(fixture::human(), name, frames, keys);
        (app.model, app.stacks, app.working_pose) = (s.model, s.stacks, s.working_pose);
        app
    }
    /// The motion comes after the intent, by hand or by an agent.
    fn animate(app: &mut AnimApp, frames: u32, keys: &[(&str, u32, [f32; 3])]) {
        app.stacks[0].base.tracks = fixture::session(fixture::human(), "", frames, keys).stacks.remove(0).base.tracks;
    }
    fn rpc(app: &mut AnimApp, method: &str, params: Value) -> Result<Value, String> {
        let r = app.editor_rpc(&RpcRequest { scene: None, id: 0, method: method.into(), params }, None);
        if r.ok { Ok(r.result) } else { Err(r.error.unwrap_or_default()) }
    }
    fn frame(ctx: &egui::Context, app: &mut AnimApp, events: Vec<egui::Event>) -> egui::FullOutput {
        let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(320., 1600.))), events, ..Default::default() };
        let mut out = ctx.run_ui(input, |ui| {
            app.production_content(ui);
            // A wide row would push the whole right panel open.
            assert!(ui.min_rect().width() <= 320., "{}", ui.min_rect().width());
        });
        out.textures_delta.clear();
        out
    }
    fn click(ctx: &egui::Context, app: &mut AnimApp, label: &str) {
        let _ = frame(ctx, app, vec![]);
        let out = frame(ctx, app, vec![]);
        let pos = out.shapes.iter().find_map(|s| match &s.shape {
            egui::Shape::Text(x) if x.galley.text() == label => Some(x.pos + x.galley.size() / 2.),
            _ => None,
        }).unwrap_or_else(|| panic!("button missing: {label}"));
        for pressed in [true, false] {
            let _ = frame(ctx, app, vec![egui::Event::PointerMoved(pos), egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() }]);
        }
    }

    #[test]
    fn an_agent_is_stopped_where_a_person_may_export() {
        let _device = super::super::tests::TEST_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
        let dir = fixture::Scratch::new("app");
        let mut app = app("Atk_Punch", 90, fixture::PUNCH);
        for (tool, args, out) in fixture::exports(&dir.0) {
            assert!(rpc(&mut app, tool, args).unwrap_err().contains("내보내지 않았습니다"), "{tool}");
            assert!(!out.exists(), "{tool}");
        }
        assert!(dir.empty());
        // The same clip by hand: written, with a word about the missing check.
        let by_hand = dir.0.join("hand.glb");
        app.export_to(by_hand.clone(), None);
        assert!(by_hand.exists());
        assert!(app.status_msg.contains("의도 맞춤 검사를 통과하지 않은 클립"), "{}", app.status_msg);
        app.stacks[0].base.tracks.clear();
        rpc(&mut app, "submit_production_intent", fixture::punch_form()).unwrap();
        animate(&mut app, 90, fixture::PUNCH);
        assert_eq!(rpc(&mut app, "run_production_checks", json!({})).unwrap()["status"], "passed");
        for (tool, args, out) in fixture::exports(&dir.0) {
            rpc(&mut app, tool, args).unwrap_or_else(|e| panic!("{tool}: {e}"));
            assert!(out.exists(), "{tool}");
        }
        assert_eq!(app.export_note(false), "");
    }

    #[test]
    fn a_save_by_hand_reads_the_prop_file_again() {
        let _device = super::super::tests::TEST_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
        let dir = fixture::Scratch::new("prop_file");
        let mut app = app("Idle", 120, &[]);
        rpc(&mut app, "attach_prop", json!({"bone":"hand_r","builtin":"sword"})).unwrap();
        let file = dir.0.join("sword.glb");
        anim_core::export_glb(&file, &app.attached_props[0].model, &[]).unwrap();
        app.attached_props[0].source = anim_core::PropSource::File(file.display().to_string());
        rpc(&mut app, "submit_production_intent", fixture::idle_form("human", "right")).unwrap();
        animate(&mut app, 120, fixture::IDLE);
        assert_eq!(rpc(&mut app, "run_production_checks", json!({})).unwrap()["status"], "passed");
        let by_hand = dir.0.join("hand.glb");
        let warns = |app: &mut AnimApp| {
            app.export_to(by_hand.clone(), None);
            assert!(app.status_msg.contains("내보내기 완료"), "{}", app.status_msg);
            app.status_msg.contains("통과하지 않은 클립")
        };
        assert!(!warns(&mut app));
        // Another mesh of the same size and date, then the first one again: the panel sees neither, a save sees both.
        let (first, date) = (std::fs::read(&file).unwrap(), std::fs::metadata(&file).unwrap().modified().unwrap());
        let mut other = first.clone();
        let at = other.windows(10).position(|w| w == b"SwordBlade").unwrap();
        other[at] = b'Z';
        let view = app.production_view();
        for (bytes, wrong) in [(&other, true), (&first, false)] {
            std::fs::write(&file, bytes).unwrap();
            std::fs::File::options().write(true).open(&file).unwrap().set_modified(date).unwrap();
            assert_eq!(app.production_view(), view);
            assert_eq!(warns(&mut app), wrong);
        }
        // A mesh preset is a file as well.
        app.preset_drawer.store = anim_core::PresetStore::new(dir.0.clone());
        app.attached_props[0].source = anim_core::PropSource::MeshPreset("sword".into());
        let file = app.preset_drawer.store.mesh_glb_path("sword");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, &first).unwrap();
        let view = app.production_view();
        std::fs::write(&file, b"another").unwrap();
        assert_ne!(app.production_view(), view);
    }

    #[test]
    fn a_save_by_hand_tells_of_a_twist_no_check_has_measured() {
        let _device = super::super::tests::TEST_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
        let dir = fixture::Scratch::new("twist");
        let mut app = app("Idle", 120, &[]);
        let skeleton = &mut app.model.as_mut().unwrap().skeleton;
        let hand = skeleton.find_bone_by_name("hand_r").unwrap();
        let mut helper = skeleton.bones[hand].clone();
        helper.name = "lowerarm_twist_01_r".into();
        helper.rest_local.translation *= 0.5;
        skeleton.bones.push(helper);
        let rest = skeleton.bones[hand].rest_local;
        app.working_pose = skeleton.rest_pose();
        let tells = |app: &mut AnimApp| [None, Some(anim_core::FbxPreset::Unreal)].map(|preset| {
            app.export_to(dir.0.join("hand.out"), preset);
            while app.async_export_rx.is_some() {
                std::thread::sleep(std::time::Duration::from_millis(5));
                app.poll_async_export();
            }
            assert!(app.status_msg.contains("내보내기 완료"), "{}", app.status_msg);
            // The status bar shows this much of a message.
            app.status_msg.chars().take(70).collect::<String>().contains("미측정 변환 적용됨")
        });
        app.auto_twist = true;
        assert_eq!(tells(&mut app), [false; 2], "the hand does not roll");
        let roll = glam::Quat::from_axis_angle(rest.translation.normalize(), 1.);
        app.stacks[0].base.set_bone_key(hand, 0.5, anim_core::Transform { rotation: roll * rest.rotation, ..rest }, 1e-4);
        assert_eq!(tells(&mut app), [true; 2]);
        app.auto_twist = false;
        assert_eq!(tells(&mut app), [false; 2], "the file holds what was measured");
    }

    #[test]
    fn a_prop_held_twice_in_the_window_is_not_an_edit() {
        let _device = super::super::tests::TEST_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
        let mut app = app("Idle", 120, fixture::IDLE);
        rpc(&mut app, "attach_prop", json!({"bone":"hand_r","builtin":"sword"})).unwrap();
        let mut second = app.attached_props[0].clone();
        second.local_offset.translation.x += 0.002;
        app.attached_props.push(second);
        rpc(&mut app, "submit_production_intent", fixture::idle_form("human", "right")).unwrap();
        let v = rpc(&mut app, "run_production_checks", json!({})).unwrap();
        assert_eq!(v["clips"][0]["failed"], json!(["submission"]), "{v:#}");
        assert_eq!(app.attached_props.len(), 2);
    }

    #[test]
    fn the_panel_submits_checks_and_undoes() {
        let _device = super::super::tests::TEST_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
        let ctx = egui::Context::default();
        let mut app = app("Idle", 120, &[]);
        let form = fixture::idle_form("human", "none");
        let mut style = form["style"].clone();
        style["loop_required"] = json!(true);
        rpc(&mut app, "lock_motion_style", style).unwrap();
        let before = app.stacks[0].clone();
        let _ = frame(&ctx, &mut app, vec![]);
        let at = |time| Moment { time, kept: Value::Null };
        // Every attack field at the narrowest panel, before the plain idle is submitted.
        for attack in 0..ATTACK_TYPES.len() {
            (app.review.production.attack, app.review.production.hits, app.review.production.shots) = (attack, vec![at(0.4), at(0.9)], vec![at(0.2)]);
            let _ = frame(&ctx, &mut app, vec![]);
        }
        app.review.production.load(Some(0), &Value::Null);
        app.review.production.purpose = form["purpose"].as_str().unwrap().into();
        click(&ctx, &mut app, t("제작 의도 제출", "Submit intent"));
        assert!(app.stacks[0].production_intent.is_some(), "{:?}", app.review.production.error);
        // Undone and handed in again by the same person: nothing is in the way.
        let _ = app.step_history(true);
        assert!(app.stacks[0].production_intent.is_none());
        assert_eq!(app.stacks[0].motion_style, before.motion_style);
        let _ = app.step_history(false);
        animate(&mut app, 120, fixture::IDLE);
        app.review.production.forget();
        click(&ctx, &mut app, t("의도 맞춤 전체 검사", "Run all checks"));
        assert_eq!(app.production_statuses()[0]["status"], "passed");
        // The panel sees what the history does not: another limit, another prop file.
        app.main_joint_overrides.insert("head".into(), true);
        assert_eq!(app.production_statuses()[0]["status"], "not_checked");
        app.main_joint_overrides.clear();
        assert_eq!(app.production_statuses()[0]["status"], "passed");
        // One undo of the form is one step, and coming back finds the same pass.
        let _ = app.step_history(true);
        assert!(app.stacks[0].production_intent.is_none());
        assert_eq!(app.production_statuses()[0]["status"], "no_intent");
        let _ = app.step_history(false);
        app.stacks[0].receipt = 0;
        assert_eq!(app.production_statuses()[0]["status"], "unverified");
    }

    #[test]
    fn editing_the_purpose_keeps_every_detail_of_a_mixed_attack() {
        let form = json!({"purpose":"물러난 적을 쏘고 칼로 벤 다음 발로 찬다","attack_type":"strike","loop":false,"reason":"먼저 쏘고 나서 때린다",
            "hits":[{"time_s":0.4712345,"type":"slash","min_speed_mps":9.5,"direction":"left","target":{"distance":1.2,"radius":0.3}},
                {"time_s":0.9,"strike_bone":"foot_r","min_speed_mps":3.0},{"time_s":1.4,"strike_bone":"prop_tip","weapon_end":"butt","min_speed_mps":4.0}],
            "shots":[{"time_s":0.1,"target":{"distance":6},"type":"throw","bone":"hand_l"}],"style":{"loop_required":false,"preset":"knight"}});
        let mut p = ProductionPanel::default();
        p.load(Some(0), &form);
        p.purpose = "도망치는 적을 쏘고 칼로 벤 다음 발로 찬다".into();
        let mut want = form.clone();
        want["purpose"] = json!(p.purpose);
        assert_eq!(p.form(&form["style"], &Value::Null), want);
        // One time moved: only that time changes. The speed slider moved: it speaks for every hit but the slash.
        p.hits[1].time = 1.0;
        want["hits"][1]["time_s"] = json!(1.0f32);
        assert_eq!(p.form(&form["style"], &Value::Null), want);
        p.speed = 6.0;
        let made = p.form(&form["style"], &Value::Null);
        assert_eq!(json!([made["hits"][0]["min_speed_mps"], made["hits"][1]["min_speed_mps"], made["hits"][2]["weapon_end"]]), json!([9.5, 6.0f32, "butt"]));

        // A first slash that leaves its speed to the style, and a kick that does the same.
        let mut form = form;
        form["style"]["min_speed_mps"] = json!(9.0);
        for hit in [0, 1] {
            form["hits"][hit].as_object_mut().unwrap().remove("min_speed_mps");
        }
        p.load(Some(0), &form);
        p.purpose = "달아나는 적을 쏘고 칼로 벤 다음 발로 찬다".into();
        let mut want = form.clone();
        want["purpose"] = json!(p.purpose);
        assert_eq!(p.form(&form["style"], &Value::Null), want);
        // A hit added in the panel has no speed of its own yet.
        p.hits.push(Moment { time: 1.8, kept: Value::Null });
        want["hits"].as_array_mut().unwrap().push(json!({"time_s":1.8f32,"min_speed_mps":4.0}));
        assert_eq!(p.form(&form["style"], &Value::Null), want);
        p.speed = 6.0;
        let made = p.form(&form["style"], &Value::Null);
        assert_eq!(made["hits"].as_array().unwrap().iter().map(|h| h["min_speed_mps"].clone()).collect::<Vec<_>>(), [Value::Null, json!(6.0), json!(6.0), json!(6.0)]);
    }

    #[test]
    fn a_person_renaming_or_copying_a_clip_does_not_reset_what_it_is() {
        let mut st = fixture::session(fixture::human(), "Atk_RetreatStab", 60, &[]).stacks.remove(0);
        // Typed letter by letter, as the name box does.
        for n in ["Atk_RetreatSta", "Atk_Re", "", "I", "Idl", "Idle"] {
            st.rename(n);
        }
        let from: Vec<_> = st.lock_history.iter().map(|e| e["from"].as_str().unwrap()).collect();
        assert_eq!(from, ["Atk_RetreatStab"]);
    }
}
