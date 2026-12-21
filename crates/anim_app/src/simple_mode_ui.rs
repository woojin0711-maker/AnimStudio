//! General-mode controls. Generated layers are the source of truth, including after undo.
use crate::lang::{grid_slider, name_tail, t};
use crate::production_ui::ProductionUiAction;
use anim_core::{
    AnimLayer, AttachedProp, AutoFixConfig, AutoFixReport, BodyPartGroup, BuiltinPropKind,
    LayerStack, PartKinematicConfig,
};
use eframe::egui;
use std::{collections::BTreeMap, sync::mpsc::Receiver, time::Instant};

pub struct State {
    pub card: Option<usize>,
    pub notice: bool,
    pub expert: Option<(bool, PartKinematicConfig, bool, bool)>,
    pub edit: Option<usize>,
    pub manual: bool,
    pub muted: Option<usize>,
    pub generation: u64,
    pub revision: u64,
    pub clips: BTreeMap<usize, ClipState>,
    pub springs: Vec<bool>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            card: Some(0), // 1. Pose
            notice: false,
            expert: None,
            edit: None,
            manual: false,
            muted: None,
            generation: 0,
            revision: 0,
            clips: BTreeMap::new(),
            springs: Vec::new(),
        }
    }
}

#[derive(Default)]
pub struct ClipState {
    pub opted_out: bool,
    pub due: Option<Instant>,
    pub task: Option<Receiver<(u64, Option<AnimLayer>, AutoFixReport, Option<usize>)>>,
    pub last_auto_fix_report: Option<AutoFixReport>,
    pub inspect_pending: bool,
    pub inspection: Option<AutoFixReport>,
    pub check_only: bool,
    pub findings: Option<usize>,
}
impl ClipState {
    pub fn after_edit(&mut self, st: &mut LayerStack, basic: bool, manual: bool, floor_y: f32, due: Instant) {
        if manual {
            self.opted_out = !st.auto_fix.enabled;
        } else if basic && !self.opted_out && !st.auto_fix.enabled {
            st.auto_fix.enabled = true;
            st.auto_fix.expert_enabled = false;
            st.auto_fix.floor_y = floor_y;
        }
        let paused = !basic && !st.auto_fix.expert_enabled;
        self.due = (st.auto_fix.enabled && !paused).then_some(due);
        if paused && !manual && st.auto_fix.enabled {
            // Keep the last result on a mere mode switch, never over a new expert key.
            replace_fix(st, None);
        }
    }
}

impl State {
    pub fn invalidate(&mut self) {
        self.generation += 1;
        for c in self.clips.values_mut() {
            if c.task.take().is_some() {
                c.due = Some(Instant::now());
            }
        }
    }
    pub fn reset_project(&mut self) {
        self.clips.clear();
        self.springs.clear();
        self.edit = None;
        self.muted = None;
        self.manual = false;
        if let Some((_, k, _, _)) = &mut self.expert {
            k.bone_overrides.clear();
            k.pinned.clear();
        }
    }
    pub fn enter(
        &mut self,
        key: &mut bool,
        k: &mut PartKinematicConfig,
        floor: &mut bool,
        twist: &mut bool,
    ) {
        self.expert = Some((*key, k.clone(), *floor, *twist));
        *key = true;
        *floor = true;
        *twist = true;
        k.apply_limits = true;
        k.full_body_pull = true;
        k.free_move = false;
        k.bone_overrides.clear();
        use BodyPartGroup::*;
        k.ik_parts = [LeftArm, RightArm, LeftLeg, RightLeg].into_iter().collect();
    }
    pub fn leave(
        &mut self,
        key: &mut bool,
        k: &mut PartKinematicConfig,
        floor: &mut bool,
        twist: &mut bool,
    ) {
        if let Some(snapshot) = self.expert.take() {
            (*key, *k, *floor, *twist) = snapshot;
        }
        // Dropping the receivers also rejects results already sent by a simple-mode worker.
        for c in self.clips.values_mut() {
            c.task = None;
            c.due = None;
            c.inspect_pending = false;
            c.check_only = false;
        }
        self.notice = false;
    }
}

pub fn button(ui: &mut egui::Ui, label: &str, hint: &str) -> bool {
    ui.button(label)
        .on_hover_text(hint)
        .on_disabled_hover_text(t(
            "먼저 모델과 동작을 여세요.",
            "Open a model and a clip first.",
        ))
        .clicked()
}
pub fn check(ui: &mut egui::Ui, v: &mut bool, label: &str, hint: &str) -> bool {
    ui.checkbox(v, label)
        .on_hover_text(hint)
        .on_disabled_hover_text(t(
            "먼저 모델과 동작을 여세요.",
            "Open a model and a clip first.",
        ))
        .changed()
}
pub fn cards(
    ui: &mut egui::Ui,
    card: &mut Option<usize>,
    face: bool,
    mut contents: impl FnMut(usize, &mut egui::Ui),
) {
    ui.heading(t("하고 싶은 일", "What would you like to do?"));
    for (i, (title, hint)) in [
        (
            t("1. 포즈 잡기", "1. Pose"),
            t(
                "손 모양과 발 위치를 정하고 자세를 보관합니다.",
                "Shape hands, plant feet and save poses.",
            ),
        ),
        (
            t("2. 움직임 다듬기", "2. Refine motion"),
            t(
                "움직임의 느낌과 속도를 바꾸거나 반복을 부드럽게 합니다.",
                "Adjust timing, feel and looping.",
            ),
        ),
        (
            t("3. 무기와 소품", "3. Weapons and props"),
            t(
                "손에 물건을 붙이고 양손으로 잡게 합니다.",
                "Attach an object or grip it with both hands.",
            ),
        ),
        (
            t("4. 천과 머리카락", "4. Cloth and hair"),
            t(
                "몸이 움직일 때 따라 흔들릴 곳을 고릅니다.",
                "Choose parts that sway as the body moves.",
            ),
        ),
        (
            t("5. 검사하고 내보내기", "5. Check and export"),
            t(
                "동작의 문제를 찾고 게임에서 쓸 파일을 만듭니다.",
                "Check motion and save a game-ready file.",
            ),
        ),
        (
            t("6. 얼굴과 표정", "6. Face and expressions"),
            t(
                "얼굴 표정이나 소리에 맞춘 입 모양을 고칩니다.",
                "Edit expressions and lip sync.",
            ),
        ),
    ]
    .into_iter()
    .take(if face { 6 } else { 5 })
    .enumerate()
    {
        ui.separator();
        let open = *card == Some(i);
        if ui
            .selectable_label(open, title)
            .on_hover_text(hint)
            .clicked()
        {
            *card = (!open).then_some(i);
        }
        if *card == Some(i) {
            ui.push_id(i, |ui| contents(i, ui));
        }
    }
}

pub fn fixes(ui: &mut egui::Ui, cfg: &mut AutoFixConfig, c: &ClipState) -> bool {
    ui.strong(t("자동 보정", "Auto fix"));
    check(
        ui,
        &mut cfg.enabled,
        t("켜기", "Enable"),
        t(
            "편집을 멈춘 뒤 원래 키를 남겨 두고 별도 레이어에 고칩니다.",
            "Fix a separate layer after editing stops.",
        ),
    );
    ui.horizontal_wrapped(|ui| {
        for (v, label, hint) in [
            (
                &mut cfg.fix_flips,
                t("회전 튐", "Flips"),
                t(
                    "갑자기 한 바퀴 도는 곳을 고칩니다.",
                    "Correct sudden turns.",
                ),
            ),
            (
                &mut cfg.fix_floor,
                t("바닥 뚫림", "Floor"),
                t(
                    "바닥 아래로 내려간 몸을 올립니다.",
                    "Lift the body above ground.",
                ),
            ),
            (
                &mut cfg.fix_foot_slide,
                t("발 미끄러짐", "Foot slide"),
                t(
                    "땅에 닿은 발이 밀리지 않게 합니다.",
                    "Keep planted feet still.",
                ),
            ),
            (
                &mut cfg.fix_self_collision,
                t("몸 뚫림", "Overlap"),
                t(
                    "겹친 팔다리만 밀어냅니다. 양손으로 무기를 잡거나 팔을 교차할 때는 꺼 두세요.",
                    "Push overlapping limbs out. Leave off for two-handed grips or crossed arms.",
                ),
            ),
        ] {
            check(ui, v, label, hint);
        }
    });
    if c.due.is_some() || c.task.is_some() {
        ui.weak(t("계산 중…", "Calculating…"));
    }
    if let Some(rep) = &c.last_auto_fix_report {
        report(ui, rep);
    }
    button(
        ui,
        t("전문가 모드에서 자세히", "Details in Expert mode"),
        t(
            "보정 레이어와 검수 도구를 봅니다.",
            "Inspect layers and review tools.",
        ),
    )
}
pub fn report(ui: &mut egui::Ui, r: &AutoFixReport) {
    let items = if crate::lang::is_english() {
        [
            (r.flips_fixed, "turns"),
            (r.floor_frames_fixed, "floor frames"),
            (r.foot_plants_fixed, "foot plants"),
            (r.self_collision_frames_fixed, "overlap frames"),
        ]
        .into_iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, label)| format!("{n} {label}"))
        .collect()
    } else {
        r.items_ko()
    };
    if items.is_empty() {
        ui.weak(t("고친 곳 없음", "No corrections"));
    }
    for item in &items {
        ui.small(item);
    }
    for item in &r.skipped {
        if crate::lang::is_english() {
            ui.small(if item.starts_with("발") {
                t(
                    "발을 찾지 못했습니다.",
                    "Foot correction skipped because no feet were found.",
                )
            } else {
                t(
                    "몸 뚫림 보정을 건너뛰었습니다.",
                    "Overlap correction skipped.",
                )
            });
        } else {
            ui.small(item);
        }
    }
}
pub fn strength(ui: &mut egui::Ui, current: usize, hint: &str) -> Option<usize> {
    let mut clicked = None;
    ui.horizontal_wrapped(|ui| {
        for (i, name) in [
            t("끔", "Off"),
            t("약하게", "Low"),
            t("보통", "Medium"),
            t("강하게", "High"),
        ]
        .into_iter()
        .enumerate()
        {
            if ui
                .selectable_label(i == current, name)
                .on_hover_text(hint)
                .on_disabled_hover_text(t("먼저 클립을 여세요.", "Open a clip first."))
                .clicked()
            {
                clicked = Some(i);
            }
        }
    });
    clicked
}
pub fn speed(ui: &mut egui::Ui, value: &mut f64) -> bool {
    egui::Grid::new("speed").show(ui, |ui| {
        grid_slider(
            ui,
            t("빠르기", "Speed"),
            value,
            0.25..=4.,
            egui::SliderClamping::Always,
            Some(2),
            false,
            t("배", "×"),
            t(
                "값을 높이면 더 빨리 움직입니다.",
                "Higher values play faster.",
            ),
        )
        .on_disabled_hover_text(t("클립을 여세요.", "Open a clip."));
    });
    button(
        ui,
        t("빠르기 적용", "Apply speed"),
        t(
            "키와 표시를 함께 옮겨 동작 길이를 바꿉니다.",
            "Retime keys and markers together.",
        ),
    )
}
pub fn props(ui: &mut egui::Ui, props: &mut [AttachedProp]) -> Option<ProductionUiAction> {
    use BuiltinPropKind::*;
    let mut action = None;
    ui.horizontal_wrapped(|ui| {
        for (kind, label) in [
            (Sword, t("검", "Sword")),
            (GreatSword, t("대검", "Greatsword")),
            (Staff, t("지팡이", "Staff")),
            (Shield, t("방패", "Shield")),
            (Gun, t("총", "Gun")),
        ] {
            if button(
                ui,
                label,
                t(
                    "고른 부위에 소품을 붙입니다. 고르지 않으면 오른손을 먼저 찾습니다.",
                    "Attach to the selection or the right hand.",
                ),
            ) {
                action = Some(ProductionUiAction::AttachBuiltinProp(kind));
            }
        }
        if button(
            ui,
            t("파일에서", "From file"),
            t("소품으로 쓸 모델 파일을 엽니다.", "Open a model as a prop."),
        ) {
            action = Some(ProductionUiAction::LoadExternalProp);
        }
    });
    for (i, p) in props.iter_mut().enumerate() {
        ui.push_id(i, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(name_tail(&p.name, 15)).on_hover_text(&p.name);
                check(
                    ui,
                    &mut p.visible,
                    t("보이기", "Show"),
                    t(
                        "소품을 잠시 숨기거나 다시 보입니다.",
                        "Toggle prop visibility.",
                    ),
                );
                if button(
                    ui,
                    t("빼기", "Remove"),
                    t("이 소품을 캐릭터에서 뗍니다.", "Detach this prop."),
                ) {
                    action = Some(ProductionUiAction::RemoveProp(i));
                }
            })
        });
    }
    if button(
        ui,
        t("두 손으로 잡기", "Two-hand grip"),
        t(
            "반대 손도 무기 손잡이를 따라가게 합니다.",
            "Make the other hand follow the grip.",
        ),
    ) {
        action = Some(ProductionUiAction::BakeTwoHandGrip);
    }
    action
}
pub fn auto_bone(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    [
        "cape", "cloth", "skirt", "hair", "tail", "coat", "ribbon", "phys_",
    ]
    .iter()
    .any(|s| n.contains(s))
}
pub fn replace_fix(st: &mut LayerStack, layer: Option<AnimLayer>) {
    if let Some(i) = st.auto_fix_layer_index() {
        st.remove_layer(i);
    }
    if let Some(l) = layer {
        st.layers.push(l);
    }
}
pub fn keep_original(st: &mut LayerStack, on: bool) {
    st.active_layer = if on {
        let i = st
            .layers
            .iter()
            .position(|l| l.name == "일반 편집" && l.mode == anim_core::LayerMode::Additive)
            .unwrap_or_else(|| st.add_layer("일반 편집", anim_core::LayerMode::Additive));
        st.layers[i].enabled = true;
        Some(i)
    } else {
        None
    };
}
