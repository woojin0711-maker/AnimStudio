//! Policy 13 inputs. Only draft values are mutable. Locks and submissions go through editor_rpc.
use super::{egui, t, AnimApp, EditorStep, UndoStep};
use crate::lang::{name_tail, sticky_combo};
use anim_core::motion_style::policy;
use serde_json::{json, Value};

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Draft {
    clip: usize,
    motion: super::motion_review_ui::MotionPanel,
    production: super::production_panel::ProductionPanel,
}
impl AnimApp {
    pub(super) fn intent_draft(&self) -> Option<Draft> {
        Some(Draft {
            clip: self.active_stack?,
            motion: self.review.motion.snapshot(),
            production: self.review.production.snapshot(),
        })
    }
    pub(super) fn remember_draft(&mut self, before: Option<Draft>) {
        let Some((old, new)) = before.zip(self.intent_draft()) else {
            return;
        };
        if old.clip != new.clip || new == old {
            return;
        }
        let id = egui::Id::unique(("intent draft", old.clip));
        // Store both directions. The live panel may have been reset by a clip switch
        // before either Undo or Redo, and must never supply another clip's values.
        if self.edit_run == Some((id, self.history.revision()))
            && matches!(self.history.last(), Some(EditorStep::Project(UndoStep::Side(s))) if s.intent.is_some())
        {
            if let Some((label, EditorStep::Project(UndoStep::Side(mut side)))) = self.history.take(true) {
                side.intent.as_mut().unwrap().1 = new;
                self.record_project(label, UndoStep::Side(side));
                self.edit_run = Some((id, self.history.revision()));
                return;
            }
        }
        let mut side = self.side();
        side.intent = Some(Box::new((old, new)));
        self.record_project(t("제작 의도 초안", "Intent draft"), UndoStep::Side(Box::new(side)));
        self.edit_run = Some((id, self.history.revision()));
    }
    pub(super) fn restore_draft(&mut self, old: &Draft) {
        if old.clip >= self.stacks.len() {
            return;
        }
        if self.active_stack != Some(old.clip) {
            self.abandon_clip_edits(self.active_stack);
            self.active_stack = Some(old.clip);
            self.play_time = 0.;
            self.reset_clip_view();
        }
        self.review.motion = old.motion.clone();
        self.review.production = old.production.clone();
    }
}
pub(super) type Defaults = (Option<&'static str>, Option<&'static str>);
impl AnimApp {
    pub(super) fn intent_defaults(&self) -> Option<Defaults> {
        self.model.as_ref().filter(|_| self.basic()).map(|m|
            anim_core::session::intent_defaults(&m.skeleton,
                self.attached_props.iter().filter(|p| p.visible).map(|p| p.socket_bone)))
    }
}
pub(super) fn apply_defaults(input: &mut Value, (rig, weapon): Defaults) {
    if let Some(rig) = rig { input["rig"] = json!(rig); }
    if let Some(hand) = weapon { input["weapon"] = json!(hand); }
}
pub(super) fn initial() -> Value {
    json!({"action":"walk","preset":"noble","rig":"human","build":"standard","personality":"neutral","emotion":"calm","state":"normal","weapon":"auto","arm_posture":"preserve"})
}
fn contains(v: &Value, id: &str) -> bool {
    v.as_array().is_some_and(|a| a.iter().any(|x| x == id))
}
fn allowed(axis: &str, id: &str, rig: &str, mask: &str) -> bool {
    let tax = policy::taxonomy();
    match axis {
        "gait" => contains(&tax["gait_rigs"][id], rig),
        "action" if mask != "full" => contains(&tax["action_masks"][mask], id),
        _ => true,
    }
}
fn translated<'a>(v: &'a Value, id: &'a str) -> &'a str {
    v[t("ko", "en")].as_str().unwrap_or(id)
}
pub(super) fn label<'a>(axis: &str, id: &'a str) -> &'a str {
    policy::taxonomy()["axes"][axis]["values"]
        .as_array()
        .and_then(|a| a.iter().find(|v| v["id"] == id))
        .map_or(id, |v| translated(v, id))
}
pub(super) fn summary(req: &Value) -> String {
    let mut parts: Vec<_> = policy::taxonomy()["axes"].as_object().unwrap().keys()
        .filter_map(|key|req[key].as_str().map(|id|label(key,id).to_owned())).collect();
    for (hand, name) in [("right", t("오른손", "Right")), ("left", t("왼손", "Left"))] {
        if let Some(id) = req["weapon_class"][hand].as_str() {
            parts.push(format!("{name} {}", label("weapon_class", id)));
        }
    }
    parts.join(" · ")
}
fn unsupported(field: &str, value: &str) -> bool {
    match field {
        "surface" => matches!(value,"stairs_up"|"stairs_down"|"wall"|"cover"|"water"),
        "grip_mode" => value=="one_hand_reverse",
        "action" => value=="grab",
        "part" => !policy::GROUND_CONTACT_PARTS.contains(&value),
        "on" => value!="ground",
        "local_required" => policy::UNMEASURED_LOCAL.contains(&value),
        _ => false,
    }
}
fn unavailable() -> &'static str {
    t("장면의 표면이나 손가락이 닿는 곳을 아직 확인할 수 없습니다. 바닥 접촉은 발·손·무릎·골반·몸통에서 고르세요.",
      "Scene or finger contact cannot be measured yet. Choose ground contact for feet, hands, knees, pelvis or trunk.")
}
fn matches(v: &Value, q: &str) -> bool {
    q.is_empty()
        || ["id", "ko", "en", "description"]
            .iter()
            .any(|k| v[*k].as_str().is_some_and(|s| s.to_lowercase().contains(q)))
}
pub(super) fn search(ui: &mut egui::Ui, key: &str) -> String {
    let id = ui.make_persistent_id(("policy filter", key));
    let mut q = ui.data_mut(|d| d.get_temp::<String>(id).unwrap_or_default());
    if ui
        .add(
            egui::TextEdit::singleline(&mut q)
                .id(id)
                .desired_width(ui.available_width().min(240.))
                .hint_text(t("항목·값 검색", "Search fields and choices")),
        )
        .on_hover_text(t(
            "한글 이름이나 영어 이름을 입력하면 관련 항목만 보입니다. 지우면 모두 보입니다.",
            "Type a Korean or English name to filter. Clear to show all.",
        ))
        .changed()
    {
        ui.data_mut(|d| d.insert_temp(id, q.clone()));
    }
    q.trim().to_lowercase()
}

pub(super) fn axis_picker(ui: &mut egui::Ui, obj: &mut Value, axis: &str, rig: &str, mask: &str, q: &str, optional: bool) {
    let def = &policy::taxonomy()["axes"][axis];
    let values = def["values"].as_array().unwrap();
    let filter = if axis.contains(q) || matches(def, q) { "" } else { q };
    if !values.iter().any(|v| matches(v, filter)) {
        return;
    }
    let name = if crate::lang::is_english() {
        axis.replace('_', " ")
    } else {
        translated(def, axis).to_owned()
    };
    let tip = match axis {
        "rig" => t("다리와 날개가 모델과 맞는 몸 구조를 고르세요. 뼈대만으로 구별하기 어려울 때 씁니다.",
                   "Choose the body type that matches this model’s legs and wings.").to_owned(),
        "weapon" => t("소품이 여러 개라면 공격에 쓰는 무기를 실제로 쥔 손을 고르세요.",
                      "When several props are attached, choose the hand holding the weapon.").to_owned(),
        _ => format!(
        "{} · {}\n{}",
        name,
        axis,
        t(
            "목록에서 동작에 맞는 값을 고르세요. 목록 바깥을 누르면 닫힙니다.",
            "Choose a value for this motion. Click outside to close."
        )
    ),
    };
    let hands = if axis == "weapon_class" {
        &["right", "left"][..]
    } else {
        &[""][..]
    };
    for &hand in hands {
        let current = if hand.is_empty() { &obj[axis] } else { &obj[axis][hand] };
        let selected = if let Some(set) = current.as_array() {
            set.iter()
                .filter_map(Value::as_str)
                .map(|x| label(axis, x))
                .collect::<Vec<_>>()
                .join(", ")
        } else {
            current
                .as_str()
                .map(|x| label(axis, x))
                .unwrap_or(t("지정 안 함", "Unset"))
                .to_owned()
        };
        let title = match hand {
            "right" => format!("{} · {name}", t("오른손", "Right")),
            "left" => format!("{} · {name}", t("왼손", "Left")),
            _ => name.clone(),
        };
        let mut next = None;
        ui.horizontal_wrapped(|ui| {
            ui.add_sized([98., 18.], egui::Label::new(name_tail(&title, 16)).truncate())
                .on_hover_text(format!("{title}\n{tip}"));
            let width = ui.available_size_before_wrap().x.clamp(100., 154.);
            sticky_combo((axis, hand), name_tail(&selected, 17), width)
                .show_ui(ui, |ui| {
                    if (optional || !hand.is_empty())
                        && ui
                            .selectable_label(current.is_null(), t("지정 안 함", "Unset"))
                            .on_hover_text(t(
                                "이 항목의 지정 값을 지우고 기본 기준을 사용합니다.",
                                "Remove this choice and use the default.",
                            ))
                            .clicked()
                        {
                            next = Some(Value::Null)
                        }
                    for (v, id) in values.iter().zip(policy::choices(axis)) {
                        if !allowed(axis, id, rig, mask) || !matches(v, filter) {
                            continue;
                        }
                        if unsupported(axis, id) {
                            ui.add_enabled(false, egui::Button::selectable(false, translated(v, id)))
                                .on_disabled_hover_text(unavailable());
                            continue;
                        }
                        let on = current == id || contains(current, id);
                        let info = if crate::lang::is_english() {
                            tip.clone()
                        } else {
                            v["description"].as_str().unwrap_or(&tip).to_owned()
                        };
                        if ui
                            .selectable_label(on, translated(v, id))
                            .on_hover_text(format!("{} ({id})\n{info}\n{tip}", translated(v, id)))
                            .clicked()
                        {
                            next = Some(if axis == "shape" {
                                let mut set = current
                                    .as_array()
                                    .cloned()
                                    .unwrap_or_else(|| current.as_str().map(|s| vec![json!(s)]).unwrap_or_default());
                                if on {
                                    set.retain(|x| x != id)
                                } else {
                                    set.push(json!(id))
                                }
                                if set.is_empty() {
                                    Value::Null
                                } else {
                                    json!(set)
                                }
                            } else {
                                json!(id)
                            });
                        }
                    }
                })
                .response
                .on_hover_text(format!("{selected}\n{tip}"));
        });
        if let Some(val) = next {
            let dest = if hand.is_empty() { &mut *obj } else { &mut obj[axis] };
            let k = if hand.is_empty() { axis } else { hand };
            if val.is_null() {
                if let Some(map) = dest.as_object_mut() {
                    map.remove(k);
                }
            } else {
                dest[k] = val;
            }
            if !hand.is_empty() && obj[axis].as_object().is_none_or(|map| map.is_empty()) {
                obj.as_object_mut().unwrap().remove(axis);
            }
        }
    }
}
fn number(
    ui: &mut egui::Ui,
    obj: &mut Value,
    k: &str,
    name: &str,
    (default, max): (f64, f64),
    (scale, unit): (f64, &str),
    tip: &str,
) {
    let mut v = obj[k].as_f64().unwrap_or(default) * scale;
    let range = 0.0..=max * scale;
    egui::Grid::new(("intent number", k)).min_col_width(0.).show(ui, |ui| {
        ui.add_sized([70., 18.], egui::Label::new(name)).on_hover_text(tip);
        ui.spacing_mut().slider_width = 78.;
        let slide = ui
            .add(
                egui::Slider::new(&mut v, range.clone())
                    .show_value(false)
                    .clamping(egui::SliderClamping::Edits),
            )
            .on_hover_text(tip);
        // The number box edits a temporary copy. Display precision must not quantize source seconds.
        let mut edit = v as f32;
        let typed = crate::lang::num_box(ui, &mut edit, 0.0..=(*range.end() as f32)).on_hover_text(tip);
        if typed.changed() {
            v = f64::from(edit)
        }
        if typed.changed() || slide.changed() {
            obj[k] = json!((v / scale).clamp(0., max));
        }
        ui.label(unit).on_hover_text(tip);
        ui.end_row();
    });
}
fn optional_time(ui: &mut egui::Ui, obj: &mut Value, k: &str, name: &str, max: f64, now: f64) {
    let mut on = obj[k].is_number();
    if ui
        .checkbox(&mut on, name)
        .on_hover_text(t(
            "켜면 아래에서 시간을 지정합니다. 끄면 이 시간 조건을 지웁니다.",
            "Enable to edit the time below. Disable to remove the constraint.",
        ))
        .changed()
    {
        if on {
            obj[k] = json!(now.clamp(0., max))
        } else if let Some(map) = obj.as_object_mut() {
            map.remove(k);
        }
    }
    if on {
        number(
            ui,
            obj,
            k,
            t("시간", "Time"),
            (0., max),
            (1000., "ms"),
            t(
                "원본 초를 밀리초로 표시합니다. 1000은 1초입니다.",
                "Source time in milliseconds. 1000 means one second.",
            ),
        )
    }
}
fn intensity(ui: &mut egui::Ui, obj: &mut Value) {
    if obj["emotion"].is_string() || obj.get("emotion_intensity").is_some() {
        number(
            ui,
            obj,
            "emotion_intensity",
            t("감정 세기", "Intensity"),
            (1., 1.),
            (100., "%"),
            t(
                "감정이 자세에 얼마나 영향을 줄지 정합니다. 0이면 영향을 주지 않습니다.",
                "Scale the emotion's effect on posture. Zero removes its influence.",
            ),
        );
    }
}
pub(super) fn hit(ui: &mut egui::Ui, h: &mut Value) {
    let q = search(ui, "hit");
    for axis in ["arc", "initiation", "side", "power"] {
        axis_picker(ui, h, axis, "", "full", &q, true)
    }
    optional_time(ui, h, "hitstop_s", t("타격 뒤 정지", "Hit stop"), 0.2, 0.1);
}
pub(super) fn axes(ui: &mut egui::Ui, obj: &mut Value, basic: bool, slash: bool) {
    let q = search(ui, "style");
    if !slash {
        ui.horizontal_wrapped(|ui| {
            for (name, action, preset, state, rig) in [
                (t("귀족 걷기", "Noble walk"), "walk", "noble", "normal", "human"),
                (t("기사 달리기", "Knight run"), "run", "knight", "combat", "human"),
                (t("늑대 걷기", "Wolf walk"), "walk", "wolf", "normal", "quadruped"),
            ] {
                if ui
                    .button(name)
                    .on_hover_text(t(
                        "동작, 프리셋, 몸 상태와 몸 구조를 함께 바꿉니다. 이미 만든 구간은 유지합니다.",
                        "Set action, preset, state and rig together. Keep existing intervals.",
                    ))
                    .clicked()
                {
                    obj["action"] = json!(action);
                    obj["preset"] = json!(preset);
                    obj["state"] = json!(state);
                    obj["rig"] = json!(rig);
                }
            }
        });
    }
    let rig = obj["rig"].as_str().unwrap_or("human").to_owned();
    for axis in ["action", "preset", "weapon_class", "state", "emotion"] {
        if slash && axis == "action" {
            ui.label(t("검격 조건으로 고정", "Locked to slash"));
            continue;
        }
        axis_picker(ui, obj, axis, &rig, "full", &q, false);
    }
    intensity(ui, obj);
    if basic {
        return;
    }
    for (scope, title) in [
        ("F", t("클립 전체", "Clip settings")),
        ("S", t("구간의 기본값", "Segment defaults")),
        ("H", t("타격 기본값", "Hit defaults")),
    ] {
        egui::CollapsingHeader::new(title)
            .id_salt((scope, &q))
            .default_open(!q.is_empty())
            .show(ui, |ui| {
                for (k, v) in policy::taxonomy()["axes"].as_object().unwrap() {
                    if v["scope"] != scope
                        || matches!(
                            k.as_str(),
                            "action" | "preset" | "weapon_class" | "emotion" | "state" | "body_mask" | "effect"
                        )
                    {
                        continue;
                    }
                    let rig = obj["rig"].as_str().unwrap_or("human").to_owned();
                    axis_picker(ui, obj, k, &rig, "full", &q, !matches!(k.as_str(), "rig" | "weapon"));
                }
            })
            .header_response
            .on_hover_text(t(
                "클립에서 공통으로 쓸 값을 고릅니다. 부위별 차이는 구간에서 지정하세요.",
                "Choose shared settings. Override individual body regions in segments.",
            ));
    }
    ui.small(t(
        "공격 구조와 효과는 제작 의도에서 선택합니다.",
        "Set attack type and effect in Production intent.",
    ));
}

pub(super) const GROUPS: [&str; 3] = ["segments", "windows", "contacts"];
pub(super) fn group_name(k: &str) -> &'static str {
    match k {
        "segments" => t("기능 구간", "Segment"),
        "windows" => t("사건창", "Window"),
        _ => t("접촉", "Contact"),
    }
}
pub(super) fn term(id: &str) -> &str {
    if crate::lang::is_english() {
        return id;
    }
    match id {
        "active" => "판정",
        "hitstop" => "타격 정지",
        "parry" => "받아치기",
        "grip_mode" => "쥐는 법",
        "left_hand" => "왼손",
        "right_hand" => "오른손",
        "left_foot" => "왼발",
        "right_foot" => "오른발",
        "left_front_foot" => "왼쪽 앞발",
        "right_front_foot" => "오른쪽 앞발",
        "left_hind_foot" => "왼쪽 뒷발",
        "right_hind_foot" => "오른쪽 뒷발",
        "left_knee" => "왼쪽 무릎",
        "right_knee" => "오른쪽 무릎",
        "forearms" => "아래팔",
        "pelvis" => "골반",
        "trunk" => "몸통",
        "head" => "머리",
        "ground" => "바닥",
        "surface" => "표면",
        "object" => "물체",
        "seat" => "좌석",
        "character" => "다른 인물",
        "self" => "자기 몸",
        "head_tilt" => "고개 기울기",
        "leg_participation" => "다리 참여율",
        "shoulder_bob" => "어깨 상하 움직임",
        "head_bob" => "머리 상하 움직임",
        "gaze_changes" => "시선 전환",
        "head_chest" => "머리와 가슴 방향 차이",
        "gaze" => "시선",
        "shoulder_lift" => "어깨 들기",
        "shoulder_diff" => "어깨 높이 차이",
        "chest_tilt" => "가슴 기울기",
        "elbow" => "팔꿈치",
        "wrist" => "손목",
        "fist" => "주먹",
        "arm_asym" => "팔 비대칭",
        "double_support" => "두 발 지지",
        "swing_knee" => "드는 다리의 무릎",
        "torso_turn" => "몸통 회전",
        "knee_out" => "무릎 벌림",
        "step_length" => "보폭",
        "sway" => "좌우 흔들림",
        "rhythm_cv" => "걸음 간격 변화",
        "support_diff" => "지지 시간 차이",
        "accel_pct" => "가속 비율",
        "decel_pct" => "감속 비율",
        "lead_ms" => "앞서는 시간",
        "contact_ratio" => "접촉 비율",
        "x_factor_signed" => "어깨와 골반의 회전 차이",
        "x_factor_rom" => "비틀림 범위",
        "chain_lag_ms" => "관절 간 시차",
        "com_bias" => "무게중심 치우침",
        "bilateral_asymmetry" => "좌우 비대칭",
        "arm_rom_asymmetry" => "양팔 가동 범위 차이",
        "path_straightness" => "경로 직진율",
        "hand_ldlj" => "손 움직임의 매끄러움",
        "quadruped_phase" => "네발 디딤 순서",
        "flight_fraction" => "공중에 뜬 비율",
        "turn_net" => "전체 회전량",
        "two_hand_spacing" => "두 손 간격",
        "hand_surface_rate" => "손과 표면의 접촉률",
        "hitstop_hold" => "타격 정지 유지",
        "tip_speed" => "무기 끝 속도",
        "tip_accel_brake" => "무기 끝 가속과 감속",
        "windup_active_tail" => "준비·타격·여운",
        "spine_rom" => "척추 가동 범위",
        "pelvis_rom" => "골반 가동 범위",
        "arm_rom" => "팔 가동 범위",
        "leg_rom" => "다리 가동 범위",
        "gaze_target_error" => "시선과 표적 차이",
        "secondary_lag" => "부속의 시차",
        "support_knee" => "지지 무릎",
        "lean" => "몸 기울기",
        "spine_curl" => "등 굽힘",
        "pelvis_height" => "골반 높이",
        "bounce" => "상하 움직임",
        "lift" => "발 들기",
        "width" => "발 간격",
        "cadence" => "분당 걸음",
        "arm_swing" => "팔 흔들기",
        "head_down" => "고개 숙임",
        "toe_out" => "발끝 벌림",
        "arm_hh" => "손 높이",
        "arm_hf" => "손 앞뒤 거리",
        "arm_open" => "팔 벌림",
        "arm_elev" => "팔 높임",
        _ => id,
    }
}
fn field(ui: &mut egui::Ui, row: &mut Value, key: &str, name: &str, options: &Value) {
    let tip = t(
        "이 시간 동안 일어나는 일에 맞는 항목을 고르세요.",
        "Choose what happens during this interval.",
    );
    ui.horizontal_wrapped(|ui| {
        ui.label(name).on_hover_text(tip);
        sticky_combo(
            key,
            term(row[key].as_str().unwrap_or("")),
            ui.available_size_before_wrap().x.clamp(94., 145.),
        )
        .show_ui(ui, |ui| {
            for item in options.as_array().into_iter().flatten().filter_map(Value::as_str) {
                if unsupported(key, item) {
                    ui.add_enabled(false, egui::Button::selectable(false, term(item)))
                        .on_disabled_hover_text(unavailable());
                    continue;
                }
                ui.selectable_value(&mut row[key], json!(item), term(item))
                    .on_hover_text(format!("{item}\n{tip}"));
            }
        })
        .response
        .on_hover_text(tip);
    });
}
pub(super) fn append(style: &mut Value, k: &str, d: f64, now: f64) {
    let a = now.min((d - 0.1).max(0.)).max(0.);
    let row = match k {
        "segments" if style[k].is_null() => {
            json!({"start_s":0.,"end_s":d,"body_mask":"full","action":style["action"]})
        }
        "segments" => {
            json!({"start_s":a,"end_s":d,"body_mask":"upper_body","arm_posture":"preserve"})
        }
        "windows" => json!({"start_s":a,"end_s":(a+0.1).min(d),"kind":"active"}),
        _ => json!({"start_s":a,"end_s":(a+0.1).min(d),"part":"left_foot","on":"ground"}),
    };
    if let Some(rows) = style[k].as_array_mut() {
        rows.push(row)
    } else {
        style[k] = json!([row])
    }
}
pub(super) fn remove(style: &mut Value, k: &str, n: usize) {
    if let Some(rows) = style[k].as_array_mut().filter(|r| n < r.len()) {
        rows.remove(n);
        if rows.is_empty() {
            style.as_object_mut().unwrap().remove(k);
        }
    }
}
pub(super) fn intervals(ui: &mut egui::Ui, style: &mut Value, d: f64, now: f64) {
    let rig = style["rig"].as_str().unwrap_or("human").to_owned();
    number(
        ui,
        style,
        "boundary_margin_s",
        t("설명 완충", "Margin"),
        (0., 1. / 30.),
        (1000., "ms"),
        t(
            "경계에서 설명만 부드럽게 잇습니다. 보호 조건은 항상 0초입니다.",
            "Blend only the explanation at boundaries. Protected margins stay zero.",
        ),
    );
    optional_time(ui, style, "event_s", t("사건 시각", "Event time"), d, now);
    optional_time(ui, style, "cancel_s", t("취소 시각", "Cancel time"), d, now);
    let tax = policy::taxonomy();
    for k in GROUPS {
        let mut deleted = None;
        let mut split = None;
        let mut edge = None;
        let len = style[k].as_array().map_or(0, Vec::len);
        for n in 0..len {
            let row = &mut style[k][n];
            let a = row["start_s"].as_f64().unwrap_or(0.);
            let b = row["end_s"].as_f64().unwrap_or(d);
            let title = format!("{} {}   {a:.4} – {b:.4} {}", group_name(k), n + 1, t("초", "s"));
            egui::CollapsingHeader::new(title)
                .id_salt((k, n))
                .show(ui, |ui| {
                    for (key, name, old) in [("start_s", t("시작", "Start"), a), ("end_s", t("끝", "End"), b)] {
                        number(
                            ui,
                            row,
                            key,
                            name,
                            (old, d),
                            (1000., "ms"),
                            t(
                                "경계 시각을 옮깁니다. 같은 부위의 맞닿은 구간도 함께 바뀝니다.",
                                "Move this boundary and the adjoining segment of this region.",
                            ),
                        );
                        if row[key] != old {
                            edge = Some((n, key, old, row[key].clone()))
                        }
                    }
                    match k {
                        "segments" => {
                            let q = search(ui, "segment");
                            axis_picker(ui, row, "body_mask", &rig, "full", &q, false);
                            let mask = row["body_mask"].as_str().unwrap_or("full").to_owned();
                            ui.small(t(
                                "부위에 맞는 동작만 보입니다. 전신 또는 하체 동작은 처음부터 끝까지 이어 주세요.",
                                "Actions match this region. Cover the clip with full or lower-body actions.",
                            ));
                            for (axis, def) in tax["axes"].as_object().unwrap() {
                                if def["scope"] == "S"
                                    && axis != "body_mask"
                                    && (contains(&def["masks"], &mask) || row.get(axis).is_some())
                                {
                                    axis_picker(ui, row, axis, &rig, &mask, &q, true);
                                }
                            }
                            if mask == "full" {
                                intensity(ui, row)
                            }
                            ui.collapsing(t("구간 필수 검사", "Required in segment"), |ui| {
                                let mut ids = row["local_required"].as_array().cloned().unwrap_or_default();
                                for (id, r) in tax["rules"].as_object().unwrap() {
                                    let mut checked = ids.contains(&json!(id));
                                    if !checked && (r["global_only"] == true || mask != "full" && r["body_mask"] != mask) {
                                        continue;
                                    }
                                    let missing = unsupported("local_required", id);
                                    let title = if missing {
                                        format!("{} · {}", term(id), t("자동 측정 미지원", "Unavailable"))
                                    } else { term(id).to_owned() };
                                    // Existing selections remain removable.
                                    if ui
                                        .add_enabled(checked || !missing, egui::Checkbox::new(&mut checked, title))
                                        .on_disabled_hover_text(unavailable())
                                        .on_hover_text(t(
                                            "이 구간에서 측정할 수 없거나 기준을 벗어나면 완성을 막습니다.",
                                            "Require measurable results within limits in this interval.",
                                        ))
                                        .changed()
                                    {
                                        if checked {
                                            ids.push(json!(id))
                                        } else {
                                            ids.retain(|v| v != id)
                                        }
                                        if ids.is_empty() {
                                            row.as_object_mut().unwrap().remove("local_required");
                                        } else {
                                            row["local_required"] = json!(ids)
                                        }
                                    }
                                }
                            })
                            .header_response
                            .on_hover_text(t(
                                "이 부위의 구간에서 꼭 지킬 항목을 고릅니다.",
                                "Select required checks for this region.",
                            ));
                            if ui
                                .add_enabled(
                                    a < now && now < b,
                                    egui::Button::new(t("현재 시각에서 나누기", "Split at playhead")),
                                )
                                .on_hover_text(t(
                                    "두 구간으로 나눈 뒤 한쪽의 동작을 바꿀 때 씁니다.",
                                    "Split here to change one part.",
                                ))
                                .on_disabled_hover_text(t(
                                    "재생선을 시작과 끝 사이로 옮기세요.",
                                    "Move the playhead inside this segment.",
                                ))
                                .clicked()
                            {
                                split = Some(n)
                            }
                        }
                        "windows" => {
                            field(
                                ui,
                                row,
                                "kind",
                                t("사건 종류", "Kind"),
                                &json!(["active", "hitstop", "parry", "grip_mode"]),
                            );
                            if row["kind"] == "grip_mode" {
                                axis_picker(ui, row, "grip_mode", &rig, "full", "", false)
                            } else {
                                row.as_object_mut().unwrap().remove("grip_mode");
                            }
                            axis_picker(ui, row, "action", &rig, "full", "", true)
                        }
                        _ => {
                            field(ui, row, "part", t("닿는 부위", "Part"), &tax["parts"]);
                            field(ui, row, "on", t("닿는 곳", "Surface"), &tax["on"]);
                        }
                    }
                    if ui
                        .button(t("이 구간 삭제", "Delete interval"))
                        .on_hover_text(t(
                            "이 줄만 지웁니다. 빈 시간이 생기면 이웃 구간을 늘리세요.",
                            "Remove this interval. Extend neighbors to cover any gap.",
                        ))
                        .clicked()
                    {
                        deleted = Some(n)
                    }
                })
                .header_response
                .on_hover_text(t(
                    "펼쳐서 원본 시각과 구간 조건을 고칩니다.",
                    "Expand to edit source times and conditions.",
                ));
        }
        if let Some((n, key, old, v)) = edge {
            style[k][n][key] = json!(old);
            super::timeline_math::move_edge(style, k, n, key, v.as_f64().unwrap());
        }
        if let Some(n) = split {
            super::timeline_math::split_segment(style, n, now);
        }
        if let Some(n) = deleted {
            remove(style, k, n);
        }
        if ui
            .button(format!("＋ {}", group_name(k)))
            .on_hover_text(t(
                "첫 기능 구간은 클립 전체로 만듭니다. 추가 구간은 재생선 근처부터 시작합니다.",
                "The first segment covers the clip. Additional intervals start near the playhead.",
            ))
            .clicked()
        {
            append(style, k, d, now)
        }
    }
}
pub(super) fn warning(ui: &mut egui::Ui, e: &str) {
    let help = if e.contains("active") || e.contains("사건 누락") {
        t(
            "각 타격·발사를 해당 동작의 판정 구간 안에 넣으세요.",
            "Place each hit or shot inside its active window.",
        )
    } else if e.contains("공백") {
        t(
            "전신 또는 하체 동작으로 클립 전체를 빈틈없이 채우세요.",
            "Cover the clip with full or lower-body actions.",
        )
    } else if e.contains("관측창") || e.contains("최소") {
        t(
            "측정할 시간이 부족합니다. 구간을 늘리고 부위를 확인하세요.",
            "Extend the observation interval and check the region.",
        )
    } else {
        t(
            "선택과 구간이 맞지 않습니다. 몸 구조, 부위와 시간을 확인하세요.",
            "Check the rig, region, choices and times.",
        )
    };
    ui.colored_label(ui.visuals().error_fg_color, format!("{help}\n{e}"));
}
pub(super) fn warnings(ui: &mut egui::Ui, plan: &Value) {
    for w in plan["warnings"].as_array().into_iter().flatten() {
        ui.colored_label(
            ui.visuals().warn_fg_color,
            if w == "segments >16" {
                t(
                    "기능 구간이 16개를 넘었습니다. 최대 24개입니다.",
                    "Over 16 segments. Maximum 24.",
                )
            } else {
                t(
                    "사건창이 64개를 넘었습니다. 최대 128개입니다.",
                    "Over 64 windows. Maximum 128.",
                )
            },
        );
    }
}
fn metric_range(a: &Value, b: &Value, unit: &str) -> String {
    match (a.as_f64(), b.as_f64()) {
        (Some(lo), Some(hi)) if lo == hi => format!("{lo:.2}{unit}"),
        (Some(lo), Some(hi)) => format!("{lo:.2}–{hi:.2}{unit}"),
        _ => "—".into(),
    }
}

fn metric_line(id: &str, rule: &Value, data: &Value) -> String {
    let unit = rule["unit"].as_str().unwrap_or("");
    let name = rule[t("label", "english")].as_str().filter(|s| *s != id).unwrap_or(term(id));
    let band = |k: &str| metric_range(&rule[k][0], &rule[k][1], unit);
    let mut text = format!("{name} · {} {}", t("목표", "Goal"), band("ideal"));
    if rule["limit"] != rule["ideal"] {
        text.push_str(&format!(" · {} {}", t("한계", "Limit"), band("limit")));
    }
    if data["results"].is_object() {
        let r = &data["results"][id];
        let status = match r["status"].as_str() {
            Some("ideal") => t("목표 안", "On target"),
            Some("allowed") => t("허용 범위", "Allowed"),
            Some("minor") => t("조금 벗어남", "Minor deviation"),
            Some("major") => t("크게 벗어남", "Major deviation"),
            Some("outside") => t("한계 초과", "Outside limit"),
            Some("unverified") => t("측정 불가", "Unverified"),
            _ => t("구간 판정 없음", "No local verdict"),
        };
        let actual = if r["min"].is_number() {
            metric_range(&r["min"], &r["max"], unit)
        } else {
            let signal = &data["signals"][id];
            metric_range(signal, signal, unit)
        };
        text.push_str(&format!(" · {} {actual} · {status}", t("실측", "Measured")));
    }
    text
}

fn target_rows(ui: &mut egui::Ui, targets: &Value, data: &Value) {
    let tip = t("목표는 바라는 값입니다. 실측은 이 시간에 잰 최솟값과 최댓값입니다. 필수로 고른 검사는 한계를 넘거나 잴 수 없으면 완성을 막습니다.",
                "Compare the goal with the measured range. A required check blocks completion if outside its limit or unverified.");
    if let Some(reason) = data["composition_error"].as_str() {
        ui.colored_label(ui.visuals().error_fg_color, reason).on_hover_text(tip);
    }
    if let Some(cycle) = data["signals"]["cycle_s"].as_f64() {
        ui.small(format!("{} {cycle:.3} {}", t("실측 보행 주기", "Measured stride"), t("초", "s")))
            .on_hover_text(t("같은 발이 다시 닿거나 떨어지기까지 걸린 시간입니다.", "Time between successive contacts or lifts of the same foot."));
    }
    if let Some(margin) = data["advisory_margin_s"].as_f64() {
        let protected = data["protected_margin_s"].as_f64().unwrap_or_default();
        ui.small(format!("{} {:.2} ms · {} {:.2} ms", t("설명 완충", "Advisory margin"), margin*1000.,
            t("보호 완충", "Protected margin"), protected*1000.))
            .on_hover_text(t("경계에서는 설명만 부드럽게 잇습니다. 필수 검사는 경계까지 그대로 적용합니다.",
                             "Only advisory descriptions blend. Required checks extend to the boundary."));
    }
    let q = search(ui, "target rows");
    for (id, rule) in targets.as_object().into_iter().flatten() {
        let line = metric_line(id, rule, data);
        if id.contains(&q) || line.to_lowercase().contains(&q) {
            ui.add(egui::Label::new(line).wrap()).on_hover_text(format!("{tip}\n{id}"));
        }
    }
}

pub(super) fn sensor_summary(ui: &mut egui::Ui, data: &Value) {
    let measured = data["targets"].is_object();
    let (targets, segments, title) = if measured {
        (&data["targets"], &data["segments"], t("목표와 실측 비교", "Goals and measurements"))
    } else {
        (&data["sensor_targets"], &data["segment_targets"], t("클립과 구간별 목표", "Clip and segment goals"))
    };
    if !targets.is_object() { return; }
    let tip = t("구간마다 클립 설정과 그 구간의 자세를 합쳐 목표를 정합니다. 새 검사 21개는 기본적으로 점수에 들어가지 않습니다.",
                "Each interval combines clip settings and its own posture. The 21 new checks do not affect the score by default.");
    ui.collapsing(title, |ui| {
        ui.add(egui::Label::new(tip).wrap()).on_hover_text(tip);
        ui.collapsing(t("클립 전체", "Entire clip"), |ui| target_rows(ui, targets, data))
            .header_response.on_hover_text(tip);
        for (n, row) in segments.as_array().into_iter().flatten().enumerate() {
            let region = label("body_mask", row["body_mask"].as_str().unwrap_or(""));
            let times = metric_range(&row["start_s"], &row["end_s"], t("초", "s"));
            let name = format!("{} · {region} · {times}", n+1);
            ui.collapsing(name, |ui| target_rows(ui, &row["targets"], row))
                .header_response.on_hover_text(tip);
        }
    }).header_response.on_hover_text(tip);
}

pub(super) fn diagnostics(ui: &mut egui::Ui, p: &Value) {
    sensor_summary(ui, p);
    let plan = &p["timeline"];
    warnings(ui, plan);
    for warning in p["warnings"].as_array().into_iter().flatten().filter_map(Value::as_str) {
        ui.colored_label(ui.visuals().warn_fg_color, warning);
    }
    ui.collapsing(t("검사 부위와 기준값", "Rule owners and targets"), |ui| {
        ui.label(t("설명 완충 최대 33.3ms · 보호 0초", "Advisory ≤33.3 ms · protected 0 s"));
        for b in plan["boundaries"].as_array().into_iter().flatten() {
            ui.small(format!(
                "{} · {} {unit} · {:.2} ms / {} {unit}",
                label("body_mask", b["body_mask"].as_str().unwrap_or("")),
                b["t"],
                b["advisory_s"].as_f64().unwrap_or_default() * 1000.,
                b["required_s"], unit=t("초","s")
            ));
        }
        ui.strong(t(
            "자세 11개와 팔 4개 · — 값 없음",
            "11 body and 4 arm targets · — unavailable",
        ));
        for key in policy::taxonomy()["profile_fields"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
        {
            let v = &p["profile"]["targets"][key];
            ui.label(format!(
                "{}   {}",
                term(key),
                v.as_f64().map_or("—".to_owned(), |x| format!("{x:.2}"))
            ))
            .on_hover_text(key);
        }
        ui.strong(t("F 한 시점 · W 관측창 · C 클립 전체", "F sample · W window · C clip"));
        let q = search(ui, "owners");
        for (id, r) in p["rule_owners"].as_object().into_iter().flatten() {
            let mask = label("body_mask", r["body_mask"].as_str().unwrap_or(""));
            let required = p["rules"][id]["required"] == true
                || p["request"]["segments"]
                    .as_array()
                    .is_some_and(|a| a.iter().any(|v| contains(&v["local_required"], id)));
            let kind = if required {
                t("필수", "Required")
            } else if r["advisory"] == true {
                t("참고", "Advisory")
            } else {
                t("기본", "Standard")
            };
            let name = p["rules"][id][t("label", "english")].as_str().unwrap_or(term(id));
            let line = format!("{} · {mask} · {kind} · {name}", r["time"].as_str().unwrap_or(""));
            if id.contains(&q) || line.to_lowercase().contains(&q) {
                ui.add(egui::Label::new(line).wrap()).on_hover_text(id);
            }
        }
    })
    .header_response
    .on_hover_text(t(
        "각 검사를 맡은 부위와 측정 시간, 자세 기준을 확인합니다. 참고 항목은 완성을 막지 않습니다.",
        "Inspect body region, timing and targets. Advisory diagnostics do not block.",
    ));
}

#[cfg(test)]
mod tests {
    use super::*;
    use anim_core::motion_style;
    #[test]
    fn policy13_catalog_filter_and_preview() {
        let cat = motion_style::catalog();
        let axes = cat["axes"].as_object().unwrap();
        assert_eq!(axes.len(), 31);
        assert_eq!(axes["build"]["values"].as_array().unwrap().len(), 8);
        assert_eq!(axes.keys().map(|k| policy::choices(k).len()).sum::<usize>(), 317);
        for (key, axis) in axes {
            for item in axis["values"].as_array().unwrap() {
                assert!(item["ko"].is_string() && item["en"].is_string(), "{key}");
                assert!(matches(item, &item["en"].as_str().unwrap().to_lowercase()));
            }
        }
        assert!(allowed("gait", "alternate", "human", "full"));
        assert!(!allowed("gait", "alternate", "quadruped", "full"));
        assert!(!allowed("action", "run", "human", "head_gaze"));
        let mut draft = initial();
        draft["duration_s"] = json!(2.);
        append(&mut draft, "segments", 2., 0.);
        super::super::timeline_math::split_segment(&mut draft, 0, 0.713456789);
        draft["boundary_margin_s"] = json!(0.02);
        let plan = motion_style::preview(&draft).unwrap();
        let sensors = plan["sensor_targets"].as_object().unwrap();
        assert_eq!(sensors.len(), 21);
        for id in sensors.keys() {
            assert!(!unsupported("local_required", id));
            assert_ne!(policy::taxonomy()["rules"][id]["global_only"], true);
            assert!(plan["segment_targets"][0]["targets"][id].is_object());
        }
        let sample = json!({"signals":{"x_factor_rom":24.5},"results":{"x_factor_rom":{"status":"ideal"}}});
        let line = metric_line("x_factor_rom", &sensors["x_factor_rom"], &sample);
        assert!(line.contains("24.50°") && line.contains(t("목표 안", "On target")));
        assert_eq!(plan["rule_owners"].as_object().unwrap().len(), 60);
        assert_eq!(plan["profile"]["targets"].as_object().unwrap().len(), 15);
        assert_eq!(plan["timeline"]["boundaries"][0]["required_s"], 0.);
        assert_eq!(plan["timeline"]["boundaries"][0]["advisory_s"], 0.02);
        remove(&mut draft, "segments", 0);
        assert!(motion_style::preview(&draft).is_err());
        remove(&mut draft, "segments", 0);
        assert!(draft.get("segments").is_none());
    }
    #[test]
    fn audit_unavailable_controls_units_summary_and_manual() {
        assert_eq!(policy::UNMEASURED_LOCAL, ["hand_surface_rate"]);
        for id in policy::UNMEASURED_LOCAL {
            assert!(unsupported("local_required",id));
            assert!(include_str!("../../../docs/설명서/동작스타일.md").contains(id));
        }
        for (field,id) in [("part","forearms"),("on","wall"),("surface","water"),("grip_mode","one_hand_reverse"),("action","grab")] {
            assert!(unsupported(field,id));
        }
        assert!(!unsupported("on","ground"));
        assert_eq!(policy::GROUND_CONTACT_PARTS.len(), 12);
        for id in policy::GROUND_CONTACT_PARTS {
            assert!(!unsupported("part", id));
            assert!(contains(&policy::taxonomy()["parts"], id));
        }
        assert_eq!(policy::taxonomy()["axes"]["weapon_class"]["scope"], "F");
        let desc=summary(&json!({"weapon_class":{"right":"sword","left":"shield"}}));
        assert!(desc.contains(label("weapon_class","sword")) && desc.contains(label("weapon_class","shield")));
        let manual=include_str!("../../../docs/설명서/동작스타일.md");
        assert!(manual.contains("**늘어뜨림**은") && manual.contains("**위협**은"));
        assert!(include_str!("../../../docs/설명서/내보내기검사.md").contains("1프레임 넘게"));
        assert_eq!(t("초","s"),if crate::lang::is_english() {"s"} else {"초"});
    }
    #[test]
    fn policy13_measured_rows_show_stride_limits_and_margins() {
        let ctx = egui::Context::default();
        let row = json!({
            "targets":{"leg_rom":{"ideal":[0,90],"limit":[0,180],"unit":"°"}},
            "signals":{"cycle_s":1.25},
            "results":{"leg_rom":{"min":1.5,"max":126.5,"status":"allowed"}},
            "protected_margin_s":0,"advisory_margin_s":0.02
        });
        let mut out = ctx.run_ui(egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(320.,600.))),
            ..Default::default()
        }, |ui| {
            target_rows(ui, &row["targets"], &row);
            assert!(ui.min_rect().width() <= 320.);
        });
        out.textures_delta.clear();
        let text = out.shapes.iter().filter_map(|s| match &s.shape {
            egui::Shape::Text(x) => Some(x.galley.text()),
            _ => None,
        }).collect::<Vec<_>>().join(" ");
        for value in ["1.250", "20.00 ms", "0.00 ms", "126.50°", "180.00°", t("허용 범위","Allowed")] {
            assert!(text.contains(value), "{text}");
        }
    }

    #[test]
    fn policy13_display_is_read_only_in_both_modes() {
        let ctx = egui::Context::default();
        let mut s = initial();
        append(&mut s, "segments", 2., 0.);
        s["boundary_margin_s"] = json!(0.01987654321);
        s["event_s"] = json!(0.789123456789);
        let old = s.clone();
        for simple in [true, false, false] {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(320., 1500.))),
                    ..Default::default()
                },
                |ui| {
                    axes(ui, &mut s, simple, false);
                    if !simple {
                        intervals(ui, &mut s, 2., 0.4);
                    }
                    assert!(ui.min_rect().width() <= 320., "{}", ui.min_rect().width());
                },
            );
            output.textures_delta.clear();
            assert_eq!(s, old);
        }
    }
}
