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
    /// Dragged joints go to the middle of the mesh under the pointer instead of keeping depth.
    pub snap_inside: bool,
    /// Set by the panel button; the viewport moves the selected joint to the mesh middle.
    pub center_depth_request: bool,
    /// Mesh at rest for the joint drag in progress, so each frame only casts the ray.
    pub drag_rest: Option<Vec<Vec<Vec3>>>,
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
            snap_inside: true,
            center_depth_request: false,
            drag_rest: None,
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
        self.center_depth_request = false;
        self.drag_rest = None;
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
    ui.heading(crate::lang::t("리그 (본 넣기)", "Rig"));
    if !has_model {
        ui.label("먼저 메시(GLB/FBX)를 불러오세요. 본이 없는 메시도 열립니다.");
        return None;
    }
    if let Some(draft) = &st.draft {
        ui.label(format!("관절 {}개 배치 중", draft.joints.len()));
        if st.snap_inside {
            ui.small("관절 점을 끌면 메시 안쪽 가운데에 붙습니다. 카메라는 가운데 버튼이나 Alt 드래그입니다.");
        } else {
            ui.small("관절 점을 끌어서 옮깁니다. 옆 보기로 돌려 깊이도 맞추세요. 카메라는 가운데 버튼이나 Alt 드래그입니다.");
        }
        ui.checkbox(&mut st.snap_inside, "끌 때 메시 안쪽 가운데에 붙이기").on_hover_text(
            "관절을 끌면 마우스 아래 메시의 앞면과 뒷면 사이 가운데로 갑니다. 그래서 옆 보기로 돌려 깊이를 맞출 필요가 없습니다. 팔 뒤의 몸통 관절은 몸통에 남습니다. 메시 밖으로 끌면 지금 깊이 그대로 움직입니다.",
        );
        ui.checkbox(&mut st.mirror, "좌우 대칭으로 움직이기")
            .on_hover_text("_l/_r 짝 관절이 거울처럼 같이 움직입니다.");
        ui.horizontal(|ui| {
            ui.checkbox(&mut st.chain_mode, "클릭으로 관절 추가").on_hover_text(
                "메시를 클릭하면 선택한 관절 아래로 관절이 이어집니다. 꼬리, 머리카락, 무기에 씁니다.",
            );
            ui.add(
                egui::TextEdit::singleline(&mut st.chain_name)
                    .desired_width(70.0)
                    .hint_text("이름"),
            )
            .on_hover_text("새 관절 이름 앞부분입니다. tail이면 tail_01, tail_02 …");
        });
        match st.selected.and_then(|i| draft.joints.get(i)) {
            Some(j) => {
                ui.horizontal(|ui| {
                    ui.label(format!("선택: {}", j.name));
                    if ui.button("관절 삭제").clicked() {
                        action = Some(RigUiAction::DeleteJoint);
                    }
                });
                if ui
                    .button("깊이 가운데로")
                    .on_hover_text("지금 보는 방향에서 선택한 관절을 메시 앞면과 뒷면 사이 가운데로 옮깁니다.")
                    .clicked()
                {
                    st.center_depth_request = true;
                }
            }
            None => {
                ui.small("관절을 클릭해 선택합니다.");
            }
        }
        ui.separator();
        if st.apply_confirm {
            ui.colored_label(
                WARN,
                format!("적용하면 애니메이션 클립 {clip_count}개가 지워집니다. 옛 본에 맞춘 키이기 때문입니다."),
            );
            ui.horizontal(|ui| {
                if ui.button("적용").clicked() {
                    action = Some(RigUiAction::Apply);
                }
                if ui.button("취소").clicked() {
                    st.apply_confirm = false;
                }
            });
        } else {
            ui.horizontal(|ui| {
                if ui
                    .button("자동 가중치로 적용")
                    .on_hover_text("관절로 본을 만들고, 메시를 가까운 본에 자동으로 붙입니다.")
                    .clicked()
                {
                    if clip_count > 0 {
                        st.apply_confirm = true;
                    } else {
                        action = Some(RigUiAction::Apply);
                    }
                }
                if ui.button("취소").clicked() {
                    action = Some(RigUiAction::Cancel);
                }
            });
        }
    } else {
        ui.label("메시에 본을 처음부터 넣습니다.");
        ui.horizontal_wrapped(|ui| {
            if ui
                .button("사람 템플릿")
                .on_hover_text("사람 뼈대 23개(언리얼 이름)를 메시 크기에 맞춰 넣습니다. T포즈·A포즈, 정면이 +Z인 메시 기준입니다.")
                .clicked()
            {
                action = Some(RigUiAction::Template);
            }
            if ui
                .button("사족(동물)")
                .on_hover_text("개·말·몬스터용 사족보행 + 꼬리 뼈대 템플릿을 넣습니다.")
                .clicked()
            {
                action = Some(RigUiAction::QuadrupedTemplate);
            }
            if ui
                .button("날개·꼬리")
                .on_hover_text("사람 뼈대 + 3절 양날개 + 꼬리 템플릿을 넣습니다.")
                .clicked()
            {
                action = Some(RigUiAction::WingedTemplate);
            }
            if ui
                .button("거미(8족)")
                .on_hover_text("흉부·복부 + 8개 관절 다리 보스 몬스터 템플릿을 넣습니다.")
                .clicked()
            {
                action = Some(RigUiAction::ArachnidTemplate);
            }
            if ui
                .button("빈 리그")
                .on_hover_text("메시를 클릭해 관절을 하나씩 넣습니다. 첫 관절이 루트입니다.")
                .clicked()
            {
                action = Some(RigUiAction::Blank);
            }
            if ui
                .button("지금 본 고치기")
                .on_hover_text("지금 본 위치를 관절로 불러와 옮깁니다. 적용하면 가중치를 새로 계산합니다.")
                .clicked()
            {
                action = Some(RigUiAction::EditCurrent);
            }
        });
        ui.separator();
        ui.checkbox(&mut st.paint, "가중치 칠하기")
            .on_hover_text("고른 본의 영향을 메시에 칠합니다. 빨강이 1, 파랑이 0입니다.");
        if st.paint {
            match paint_bone {
                Some(n) => ui.label(format!("칠할 본: {n}")),
                None => ui.colored_label(WARN, "왼쪽 스켈레톤 목록에서 칠할 본을 고르세요."),
            };
            ui.small("포즈를 잡은 채로 칠하면 접히는 곳을 보면서 고칠 수 있습니다.");
            ui.horizontal(|ui| {
                ui.radio_value(&mut st.brush_subtract, false, "더하기")
                    .on_hover_text("칠한 정점에 현재 선택한 본의 영향력(가중치)을 더합니다.");
                ui.radio_value(&mut st.brush_subtract, true, "빼기")
                    .on_hover_text("칠한 정점에서 현재 선택한 본의 영향력(가중치)을 뺍니다.");
            });
            ui.add(egui::Slider::new(&mut st.brush_size, 0.01..=0.25).text("크기"))
                .on_hover_text("가중치 브러시의 반지름 크기(m)입니다.");
            ui.add(egui::Slider::new(&mut st.brush_strength, 0.05..=1.0).text("세기"))
                .on_hover_text("한 번 칠할 때 가중치가 바뀌는 강도입니다.");
            ui.horizontal_wrapped(|ui| {
                if ui
                    .small_button("전체 가중치 부드럽게")
                    .on_hover_text("인접 정점 가중치를 평균화해 접히는 경계를 매끄럽게 다듬습니다.")
                    .clicked()
                {
                    action = Some(RigUiAction::SmoothWeights);
                }
                if ui
                    .small_button("가중치 L→R 대칭 복사")
                    .on_hover_text("왼쪽(+X) 가중치를 오른쪽(-X) 정점과 반대쪽 본에 거울 복사합니다.")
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
            "리그가 아직 저장되지 않았습니다. 프로젝트를 저장하면 리그가 GLB로 함께 저장됩니다.",
        );
    }
    action
}
