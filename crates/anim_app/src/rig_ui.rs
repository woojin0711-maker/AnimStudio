use crate::lang::t;
use anim_core::rig::RigDraft;
use eframe::egui;
use glam::Vec3;

/// Joints and weights of every vertex, per primitive: as a paint stroke starts.
pub type WeightSnapshot = Vec<Vec<([u32; 4], [f32; 4])>>;

const WARN: egui::Color32 = egui::Color32::from_rgb(255, 170, 60);

pub struct RigUiState {
    /// Joints being placed. While `Some`, the mesh shows at rest and the viewport edits joints.
    /// shortcut: not saved until applied, so closing the app loses a half-placed draft.
    pub draft: Option<RigDraft>,
    pub selected: Option<usize>,
    pub dragging: Option<usize>,
    pub mirror: bool,
    pub chain_mode: bool,
    pub chain_name: String,
    pub apply_confirm: bool,
    pub paint: bool,
    /// Brush radius as a fraction of the model size.
    pub brush_size: f32,
    pub brush_strength: f32,
    pub brush_subtract: bool,
    pub last_dab: Option<Vec3>,
    /// The weights before the stroke in progress.
    pub stroke_before: Option<WeightSnapshot>,
    /// Weights changed on the CPU; the viewport re-uploads them before drawing.
    pub needs_upload: bool,
    /// The rig differs from the model file; saving the project writes it out as a GLB.
    pub unsaved: bool,
    /// Bumped on every rig change, so the project counts as unsaved.
    pub rev: u64,
}

impl Default for RigUiState {
    fn default() -> Self {
        Self {
            draft: None,
            selected: None,
            dragging: None,
            mirror: true,
            chain_mode: false,
            chain_name: "bone".to_string(),
            apply_confirm: false,
            paint: false,
            brush_size: 0.05,
            brush_strength: 0.3,
            brush_subtract: false,
            last_dab: None,
            stroke_before: None,
            needs_upload: false,
            unsaved: false,
            rev: 0,
        }
    }
}

impl RigUiState {
    /// Forgets everything tied to the previous model; keeps brush and naming settings.
    pub fn reset_for_new_model(&mut self) {
        self.draft = None;
        self.selected = None;
        self.dragging = None;
        self.chain_mode = false;
        self.apply_confirm = false;
        self.paint = false;
        self.last_dab = None;
        self.stroke_before = None;
        self.needs_upload = false;
        self.unsaved = false;
    }
}

pub enum RigUiAction {
    Template,
    QuadrupedTemplate,
    WingedTemplate,
    ArachnidTemplate,
    Blank,
    EditCurrent,
    Apply,
    Cancel,
    DeleteJoint,
    SmoothWeights,
    MirrorWeightsLr,
}

pub fn draw_rig_panel(
    ui: &mut egui::Ui,
    st: &mut RigUiState,
    has_model: bool,
    clip_count: usize,
    paint_bone: Option<&str>,
) -> Option<RigUiAction> {
    let mut action = None;
    ui.heading(t("리그 (본 넣기)", "Rig"));
    if !has_model {
        ui.label(t("먼저 메시(GLB/FBX)를 불러오세요. 본이 없는 메시도 열립니다.", "Load a mesh (GLB/FBX) first. Meshes without bones are supported."));
        return None;
    }
    if let Some(draft) = &st.draft {
        ui.label(format!("{}: {}", t("배치 중인 관절 수", "Joints being placed"), draft.joints.len()));
        ui.small(t("관절 점을 끌어서 옮깁니다. 옆 보기로 돌려 깊이도 맞추세요. 카메라는 가운데 버튼이나 Alt 드래그입니다.", "Drag joints to move them. Switch to a side view to adjust depth. Drag with the middle mouse button or hold Alt and drag to move the camera."));
        ui.checkbox(&mut st.mirror, t("좌우 대칭으로 움직이기", "Mirror joint movement"))
            .on_hover_text("켜면 왼쪽 관절을 옮길 때 짝이 되는 오른쪽 관절도 거울처럼 같이 움직입니다(이름 끝이 _l, _r인 관절). 팔다리를 양쪽에 똑같이 맞출 때 씁니다.");
        ui.horizontal(|ui| {
            ui.checkbox(&mut st.chain_mode, t("클릭으로 관절 추가", "Click to add joints")).on_hover_text(
                "켜면 모델을 누를 때마다 고른 관절 아래로 새 관절이 줄줄이 이어집니다. 꼬리, 머리카락, 무기처럼 길게 이어진 부분에 씁니다.",
            );
            ui.add(
                egui::TextEdit::singleline(&mut st.chain_name)
                    .desired_width(70.0)
                    .hint_text(t("이름", "Name")),
            )
            .on_hover_text("새로 넣을 관절 이름의 앞부분입니다. tail이라고 쓰면 tail_01, tail_02 … 순서로 붙습니다.");
        });
        match st.selected.and_then(|i| draft.joints.get(i)) {
            Some(j) => {
                ui.horizontal(|ui| {
                    ui.label(format!("{}: {}", t("선택", "Selected"), j.name));
                    if ui.button(t("관절 삭제", "Delete joint")).on_hover_text("고른 관절을 지웁니다. 그 아래 관절은 위 관절에 이어집니다.").clicked() {
                        action = Some(RigUiAction::DeleteJoint);
                    }
                });
            }
            None => {
                ui.small(t("관절을 클릭해 선택합니다.", "Click a joint to select it."));
            }
        }
        ui.separator();
        if st.apply_confirm {
            ui.colored_label(
                WARN,
                format!("{}: {clip_count}. {}", t("적용하면 지워지는 동작 수", "Clips to delete on apply"), t("기존 본에 맞춘 키이기 때문입니다.", "Their keys use the old bones.")),
            );
            ui.horizontal(|ui| {
                if ui.button(t("적용", "Apply")).on_hover_text("관절로 본을 만들어 모델에 붙입니다. 위에 적힌 동작들은 지워집니다.").clicked() {
                    action = Some(RigUiAction::Apply);
                }
                if ui.button(t("취소", "Cancel")).on_hover_text("적용하지 않고 관절 배치로 돌아갑니다.").clicked() {
                    st.apply_confirm = false;
                }
            });
        } else {
            ui.horizontal(|ui| {
                if ui
                    .button(t("자동 가중치로 적용", "Apply with auto weights"))
                    .on_hover_text("놓은 관절로 본을 만들고, 모델 표면을 가까운 본에 알아서 붙여 함께 움직이게 합니다. 관절 배치를 마쳤을 때 누릅니다.")
                    .clicked()
                {
                    if clip_count > 0 {
                        st.apply_confirm = true;
                    } else {
                        action = Some(RigUiAction::Apply);
                    }
                }
                if ui.button(t("취소", "Cancel")).on_hover_text("놓은 관절을 모두 버리고 원래대로 돌아갑니다.").clicked() {
                    action = Some(RigUiAction::Cancel);
                }
            });
        }
    } else {
        ui.label(t("메시에 본을 처음부터 넣습니다.", "Add bones to the mesh from scratch."));
        ui.horizontal_wrapped(|ui| {
            if ui
                .button(t("사람 템플릿", "Human template"))
                .on_hover_text("사람 뼈대 23개(언리얼 이름)를 메시 크기에 맞춰 넣습니다. T포즈·A포즈, 정면이 +Z인 메시 기준입니다.")
                .clicked()
            {
                action = Some(RigUiAction::Template);
            }
            if ui
                .button(t("사족(동물)", "Quadruped"))
                .on_hover_text("개, 말, 네 발 몬스터에 맞는 네 다리와 꼬리 뼈대를 모델 크기에 맞춰 넣습니다.")
                .clicked()
            {
                action = Some(RigUiAction::QuadrupedTemplate);
            }
            if ui
                .button(t("날개·꼬리", "Wings and tail"))
                .on_hover_text("사람 뼈대에 세 마디짜리 양 날개와 꼬리를 더한 뼈대를 넣습니다. 날개 달린 캐릭터에 씁니다.")
                .clicked()
            {
                action = Some(RigUiAction::WingedTemplate);
            }
            if ui
                .button(t("거미(8족)", "Spider (8 legs)"))
                .on_hover_text("가슴, 배, 다리 여덟 개로 된 거미형 뼈대를 넣습니다. 다리 많은 몬스터에 씁니다.")
                .clicked()
            {
                action = Some(RigUiAction::ArachnidTemplate);
            }
            if ui
                .button(t("빈 리그", "Empty rig"))
                .on_hover_text("빈 상태에서 시작해 모델을 눌러 관절을 하나씩 넣습니다. 처음 넣은 관절이 몸 전체의 뿌리(루트)가 됩니다. 틀에 안 맞는 모양에 씁니다.")
                .clicked()
            {
                action = Some(RigUiAction::Blank);
            }
            if ui
                .button(t("지금 본 고치기", "Edit existing bones"))
                .on_hover_text("이미 있는 본을 관절 점으로 불러와 자리를 고칩니다. 적용하면 모델이 본을 따라가는 정도를 새로 계산합니다.")
                .clicked()
            {
                action = Some(RigUiAction::EditCurrent);
            }
        });
        ui.separator();
        ui.checkbox(&mut st.paint, t("가중치 칠하기", "Weight painting"))
            .on_hover_text("켜면 모델 표면을 붓으로 칠해 고른 본을 얼마나 따라 움직일지 정합니다. 빨강은 완전히 따라가고 파랑은 안 따라갑니다. 관절이 이상하게 접힐 때 씁니다.");
        if st.paint {
            match paint_bone {
                Some(n) => ui.label(format!("{}: {n}", t("칠할 본", "Bone to paint"))),
                None => ui.colored_label(WARN, t("왼쪽 본 목록에서 칠할 본을 고르세요.", "Select a bone to paint from the list on the left.")),
            };
            ui.small(t("포즈를 잡은 채로 칠하면 접히는 곳을 보면서 고칠 수 있습니다.", "Paint while posing the model to see where the mesh folds."));
            ui.horizontal(|ui| {
                ui.radio_value(&mut st.brush_subtract, false, t("더하기", "Add"))
                    .on_hover_text("칠한 곳이 고른 본을 더 많이 따라가게 합니다.");
                ui.radio_value(&mut st.brush_subtract, true, t("빼기", "Subtract"))
                    .on_hover_text("칠한 곳이 고른 본을 덜 따라가게 합니다.");
            });
            ui.add(egui::Slider::new(&mut st.brush_size, 0.01..=0.25).clamping(egui::SliderClamping::Edits).text(t("크기", "Size")))
                .on_hover_text("붓의 크기(반지름, m)입니다.");
            ui.add(egui::Slider::new(&mut st.brush_strength, 0.05..=1.0).clamping(egui::SliderClamping::Edits).text(t("세기", "Strength")))
                .on_hover_text("한 번 칠할 때 얼마나 많이 바뀌는지입니다.");
            ui.horizontal_wrapped(|ui| {
                if ui
                    .small_button(t("전체 가중치 부드럽게", "Smooth all weights"))
                    .on_hover_text("본을 따라가는 정도를 이웃끼리 고르게 섞습니다. 관절에서 살이 각지게 접힐 때 씁니다.")
                    .clicked()
                {
                    action = Some(RigUiAction::SmoothWeights);
                }
                if ui
                    .small_button(t("가중치 왼쪽→오른쪽 대칭 복사", "Mirror weights left to right"))
                    .on_hover_text("왼쪽(+X)에 칠한 것을 오른쪽에 거울처럼 똑같이 옮깁니다. 한쪽만 칠하고 맞출 때 씁니다.")
                    .clicked()
                {
                    action = Some(RigUiAction::MirrorWeightsLr);
                }
            });
        }
    }
    if st.unsaved {
        ui.separator();
        ui.colored_label(
            WARN,
            t("리그가 아직 저장되지 않았습니다. 프로젝트를 저장하면 리그가 GLB로 함께 저장됩니다.", "The rig is unsaved. Save the project to save the rig as a GLB file."),
        );
    }
    action
}
