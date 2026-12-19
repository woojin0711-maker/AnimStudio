use anim_core::physics::{
    BallisticConfig, BodyCollider, PhysicsRangeConfig, PhysicsToolMode, RagdollConfig,
    SelfCollisionConfig, SpringChainConfig, SpringLiveState, WeaponInertiaConfig,
};
use anim_core::{char_scale, detect_humanoid_chains, find_mirror_bone, project_point, Skeleton};
use eframe::egui;
use glam::{Mat4, Vec2, Vec3};

use crate::lang::{num_box, t};

pub struct PhysicsUiState {
    pub mode: PhysicsToolMode,
    pub live_preview: bool,
    pub show_colliders: bool,
    pub range: PhysicsRangeConfig,
    pub spring_cfg: SpringChainConfig,
    pub spring_live: SpringLiveState,
    pub ballistic_cfg: BallisticConfig,
    pub ragdoll_cfg: RagdollConfig,
    pub self_col_cfg: SelfCollisionConfig,
    pub weapon_cfg: WeaponInertiaConfig,
    pub colliders: Vec<BodyCollider>,
    /// Something the preview depends on changed, so a paused pose is out of date.
    pub preview_dirty: bool,
    /// The many-capsules tools act on the selected bones instead of on every capsule.
    bulk_selected_only: bool,
    /// Thickness and length in percent of `bulk_base`; both go back to 100 on release.
    bulk_pct: [f32; 2],
    bulk_base: Option<Vec<BodyCollider>>,
    /// Selection the list last scrolled to.
    list_selection: Vec<usize>,
    handle_drag: Option<HandleDrag>,
}

/// A capsule handle being dragged in the viewport, with what it started from.
struct HandleDrag {
    start: BodyCollider,
    grab: Vec3,
    depth: f32,
    side: Vec3,
}

impl Default for PhysicsUiState {
    fn default() -> Self {
        Self {
            mode: PhysicsToolMode::SpringChain,
            live_preview: false,
            show_colliders: false,
            range: PhysicsRangeConfig::default(),
            spring_cfg: SpringChainConfig::default(),
            spring_live: SpringLiveState::default(),
            ballistic_cfg: BallisticConfig::default(),
            ragdoll_cfg: RagdollConfig::default(),
            self_col_cfg: SelfCollisionConfig::default(),
            weapon_cfg: WeaponInertiaConfig::default(),
            colliders: Vec::new(),
            preview_dirty: false,
            bulk_selected_only: false,
            bulk_pct: [100.0; 2],
            bulk_base: None,
            list_selection: Vec::new(),
            handle_drag: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PhysicsUiAction {
    Bake(PhysicsToolMode),
    RegenColliders,
    SelectBone(usize),
    SelectSubtree,
}

/// Viewport toggles for the preview and the capsule wireframes.
pub fn physics_view_toggles(ui: &mut egui::Ui, state: &mut PhysicsUiState) {
    if ui
        .checkbox(&mut state.live_preview, t("바로 미리보기", "Live Preview"))
        .on_hover_text(
            "물리 탭에서 고른 물리를 원본 클립을 고치지 않고 화면에만 보여줍니다. 스프링은 재생해야 흔들림이 보입니다. 래그돌·점프 착지·무기 관성은 설정이 바뀔 때마다 클립 복사본에 미리 계산해 보여줍니다.",
        )
        .changed()
    {
        state.spring_live.reset();
        state.preview_dirty = true;
    }
    ui.checkbox(&mut state.show_colliders, t("충돌 캡슐 보기", "Show Colliders"))
        .on_hover_text("충돌 캡슐을 선으로 보여줍니다. 선택한 본의 캡슐에는 끌어서 크기를 바꾸는 손잡이가 나옵니다.");
}

#[allow(clippy::too_many_arguments)]
pub fn draw_physics_panel(
    ui: &mut egui::Ui,
    state: &mut PhysicsUiState,
    skeleton: Option<&Skeleton>,
    has_stack: bool,
    selected_bones: &[usize],
    range_note: &str,
) -> Option<PhysicsUiAction> {
    let mut action: Option<PhysicsUiAction> = None;

    ui.heading(t("물리 시뮬레이션", "Physics Simulation"));

    let has_model = skeleton.is_some();
    let before = state.live_preview.then(|| preview_inputs(state));

    // The span comes from the timeline's work range; the app fills `state.range` every frame.
    ui.small(range_note)
        .on_hover_text("타임라인의 작업 구간에만 물리를 적용합니다. 작업 구간을 끄면 클립 전체에 적용됩니다.");
    if state.mode == PhysicsToolMode::BallisticImpact {
        ui.small("점프·착지는 이 구간을 공중에 떠 있는 구간(이륙~착지)으로 씁니다.");
    }

    ui.horizontal(|ui| {
        ui.label(t("양끝 이음", "Blend at ends"));
        num_box(
            ui,
            "",
            egui::DragValue::new(&mut state.range.blend_sec)
                .speed(0.01)
                .range(0.0..=2.0),
            "s",
        )
        .on_hover_text("물리 구간 시작/끝에서 원본 애니메이션과 자연스럽게 섞이는 시간(초)");
    });

    ui.separator();

    // 5 Mode selector buttons
    ui.horizontal_wrapped(|ui| {
        ui.selectable_value(&mut state.mode, PhysicsToolMode::SpringChain, t("1. 스프링", "1. Spring"))
            .on_hover_text("망토·머리카락·꼬리·장식용 스프링 체인 흔들림 시뮬레이션");
        ui.selectable_value(
            &mut state.mode,
            PhysicsToolMode::BallisticImpact,
            t("2. 점프·착지", "2. Ballistic"),
        )
        .on_hover_text("점프 포물선 중력 궤적 및 착지 충격 침강·상체 숙임 생성");
        ui.selectable_value(&mut state.mode, PhysicsToolMode::Ragdoll, t("3. 래그돌", "3. Ragdoll"))
            .on_hover_text("피격/낙하 시 선택 본 서브트리에 부분·액티브 래그돌 적용");
        ui.selectable_value(
            &mut state.mode,
            PhysicsToolMode::SelfCollision,
            t("4. 몸 뚫림 막기", "4. Self-Collision"),
        )
        .on_hover_text("팔·다리·무기 등이 몸통 충돌 캡슐을 파고들지 않도록 자동 밀어내기");
        ui.selectable_value(
            &mut state.mode,
            PhysicsToolMode::WeaponInertia,
            t("5. 무기 관성", "5. Weapon"),
        )
        .on_hover_text("무거운 무기 스윙 시 관성 지연(래그)과 감속 오버슈트 생성");
    });

    ui.add_space(4.0);

    // Active mode parameters
    match state.mode {
        PhysicsToolMode::SpringChain => {
            ui.horizontal_wrapped(|ui| {
                if selected_bones.is_empty() {
                    ui.small("대상: 흔들 본을 먼저 고르세요");
                } else {
                    ui.small(format!("대상: 선택한 본 {}개", selected_bones.len()));
                }
                if ui
                    .add_enabled(!selected_bones.is_empty(), egui::Button::new(t("아래 본까지 고르기", "Select Children")).small())
                    .on_hover_text("선택한 본 아래에 달린 본을 모두 함께 고릅니다. 스프링은 고른 본만 흔들기 때문에, 사슬의 첫 본을 고르고 누르면 됩니다.")
                    .on_disabled_hover_text("사슬의 첫 본을 먼저 고르세요.")
                    .clicked()
                {
                    action = Some(PhysicsUiAction::SelectSubtree);
                }
            });
            ui.add(
                egui::Slider::new(&mut state.spring_cfg.stiffness, 0.5..=200.0)
                    .text(t("강성", "Stiffness"))
                    .logarithmic(true),
            )
            .on_hover_text("원래 포즈로 복원하려는 스프링 강성(클수록 팽팽함)");
            ui.add(egui::Slider::new(&mut state.spring_cfg.damping, 0.0..=3.0).text(t("감쇠", "Damping")))
                .on_hover_text("흔들림이 잦아드는 정도입니다. 클수록 빨리 멈추고, 1이면 출렁이지 않고 바로 돌아옵니다.");
            ui.add(
                egui::Slider::new(&mut state.spring_cfg.gravity_y, -30.0..=10.0)
                    .text(format!("{} (m/s²)", t("중력 Y", "Gravity Y"))),
            )
            .on_hover_text("수직 중력 가속도 (기본 -9.81 m/s²)");
            ui.add(
                egui::Slider::new(&mut state.spring_cfg.gravity_scale, 0.0..=3.0)
                    .text(t("중력 배율", "Gravity Scale")),
            )
            .on_hover_text("1이면 서 있을 때는 만든 자세 그대로이고, 몸이 기울면 그만큼 아래로 처집니다. 꼬리나 귀를 더 늘어뜨리려면 1보다 올리세요. 0이면 중력이 없습니다.");
            ui.add(
                egui::Slider::new(&mut state.spring_cfg.tip_stiffness_scale, 0.1..=2.0)
                    .text(t("끝 강성", "Tip Stiffness")),
            )
            .on_hover_text("체인 끝 본의 강성 배율 (뿌리 대비). 1보다 작으면 끝이 더 낭창하게 흔들립니다.");
            ui.add(
                egui::Slider::new(&mut state.spring_cfg.wind_strength, 0.0..=25.0).text(t("바람", "Wind")),
            )
            .on_hover_text("바람 세기입니다. 중력과 같은 단위라 9.8이면 중력만큼 셉니다. 0이면 바람이 없습니다.");
            ui.add(
                egui::Slider::new(&mut state.spring_cfg.wind_turbulence, 0.0..=10.0)
                    .text(t("난류", "Turbulence")),
            )
            .on_hover_text("바람이 흐트러지는 정도입니다. 0이면 한 방향으로 고르게 붑니다. 바람이 0이면 효과가 없습니다.");
            ui.horizontal(|ui| {
                ui.label(t("바람 방향", "Wind dir"));
                num_box(
                    ui,
                    "X:",
                    egui::DragValue::new(&mut state.spring_cfg.wind_dir.x)
                        .speed(0.05)
                        .fixed_decimals(2),
                    "",
                );
                num_box(
                    ui,
                    "Y:",
                    egui::DragValue::new(&mut state.spring_cfg.wind_dir.y)
                        .speed(0.05)
                        .fixed_decimals(2),
                    "",
                );
                num_box(
                    ui,
                    "Z:",
                    egui::DragValue::new(&mut state.spring_cfg.wind_dir.z)
                        .speed(0.05)
                        .fixed_decimals(2),
                    "",
                );
            })
            .response
            .on_hover_text("바람이 불어 가는 쪽입니다. 방향만 쓰고 크기는 무시합니다. 캐릭터 기준 X+ 왼쪽, Y+ 위, Z+ 앞.");
            ui.horizontal(|ui| {
                ui.label(t("루프 예열", "Loop warmup"));
                num_box(
                    ui,
                    "",
                    egui::DragValue::new(&mut state.spring_cfg.loop_warmup_passes)
                        .range(0..=4),
                    "회",
                )
                .on_hover_text("루프 클립에서 첫 프레임 튐을 없애기 위한 사전 시뮬레이션 횟수");
                ui.checkbox(&mut state.spring_cfg.seamless_loop, t("루프 이음매 없애기", "Seamless Loop"))
                    .on_hover_text("클립 전체를 베이크할 때, 원본이 루프 동작이면 마지막 프레임을 첫 프레임에 맞춰 이음매를 없앱니다.");
            });
            ui.horizontal_wrapped(|ui| {
                ui.checkbox(&mut state.spring_cfg.use_colliders, t("충돌 캡슐 쓰기", "Use Colliders"))
                    .on_hover_text("체인이 몸통 충돌 캡슐을 통과하지 않도록 밀어냅니다.");
                let mut use_floor = state.spring_cfg.floor_y.is_some();
                if ui
                    .checkbox(&mut use_floor, t("바닥", "Floor"))
                    .on_hover_text("체인이 바닥 높이 아래로 내려가지 않게 제한합니다.")
                    .changed()
                {
                    state.spring_cfg.floor_y = if use_floor { Some(0.0) } else { None };
                }
                if let Some(fy) = &mut state.spring_cfg.floor_y {
                    num_box(ui, t("높이", "Y"), egui::DragValue::new(fy).speed(0.01), "m");
                }
            });
        }
        PhysicsToolMode::BallisticImpact => {
            ui.add(
                egui::Slider::new(&mut state.ballistic_cfg.gravity_scale, 0.1..=3.0)
                    .text(t("중력 배율", "Gravity Scale")),
            )
            .on_hover_text("체공 포물선에 적용할 중력 배율 (1.0 = 지구 중력)");
            ui.add(
                egui::Slider::new(&mut state.ballistic_cfg.impact_duration, 0.04..=1.5)
                    .text(format!("{} (s)", t("충격 시간", "Impact Dur"))),
            )
            .on_hover_text("착지 후 충격 흡수 및 복원 시간(초)");
            ui.add(
                egui::Slider::new(&mut state.ballistic_cfg.impact_depth_m, 0.0..=0.60)
                    .text(format!("{} (m)", t("가라앉는 깊이", "Impact Depth"))),
            )
            .on_hover_text("착지 순간 골반 침강 깊이(미터)");
            ui.add(
                egui::Slider::new(&mut state.ballistic_cfg.spine_pitch_deg, -45.0..=60.0)
                    .text(format!("{} (°)", t("상체 숙임", "Spine Pitch"))),
            )
            .on_hover_text("착지 충격 시 상체가 앞으로 숙여지는 각도(도)");
            ui.checkbox(&mut state.ballistic_cfg.lock_feet_on_land, t("착지 때 발 고정", "Lock Feet on Land"))
                .on_hover_text("착지 충격 구간 동안 양발을 바닥 위치에 IK로 고정합니다.");
        }
        PhysicsToolMode::Ragdoll => {
            if selected_bones.is_empty() {
                ui.small("대상: 온몸 (고른 본이 없음)");
            } else {
                ui.small(format!("대상: 선택한 본 {}개와 그 아래 본 전부", selected_bones.len()));
            }
            ui.add(
                egui::Slider::new(&mut state.ragdoll_cfg.gravity_y, -30.0..=5.0)
                    .text(format!("{} (m/s²)", t("중력 Y", "Gravity Y"))),
            )
            .on_hover_text("래그돌 중력 가속도");
            ui.add(
                egui::Slider::new(&mut state.ragdoll_cfg.active_follow, 0.0..=1.0)
                    .text(t("원본 따라가기", "Active Follow")),
            )
            .on_hover_text("0 = 완전 래그돌, 1 = 원본 포즈를 강하게 추종하는 액티브 래그돌");
            ui.add(egui::Slider::new(&mut state.ragdoll_cfg.damping, 0.0..=5.0).text(t("감쇠", "Damping")))
                .on_hover_text("움직임이 잦아드는 정도입니다. 클수록 물속처럼 천천히 움직입니다.");
            ui.horizontal(|ui| {
                ui.label(t("충격량", "Impulse"));
                num_box(
                    ui,
                    "X:",
                    egui::DragValue::new(&mut state.ragdoll_cfg.impulse_world.x)
                        .speed(0.1)
                        .fixed_decimals(1),
                    "",
                );
                num_box(
                    ui,
                    "Y:",
                    egui::DragValue::new(&mut state.ragdoll_cfg.impulse_world.y)
                        .speed(0.1)
                        .fixed_decimals(1),
                    "",
                );
                num_box(
                    ui,
                    "Z:",
                    egui::DragValue::new(&mut state.ragdoll_cfg.impulse_world.z)
                        .speed(0.1)
                        .fixed_decimals(1),
                    "m/s",
                );
            })
            .response
            .on_hover_text("시작 순간에 더해지는 속도입니다. 캐릭터 기준 X+ 왼쪽, Y+ 위, Z+ 앞. 기본값 Z -3.5는 앞에서 맞아 뒤로 밀리는 힘입니다.");
            ui.horizontal(|ui| {
                ui.label(t("바닥 높이", "Floor Y"));
                num_box(
                    ui,
                    "",
                    egui::DragValue::new(&mut state.ragdoll_cfg.floor_y)
                        .speed(0.01),
                    "m",
                );
                ui.label(t("튀어오름", "Bounce"));
                ui.add(
                    egui::DragValue::new(&mut state.ragdoll_cfg.bounce)
                        .speed(0.02)
                        .range(0.0..=0.95),
                )
                .on_hover_text("바닥에 부딪힐 때 튀어오르는 정도입니다. 0이면 튀지 않고, 0.95면 거의 그대로 튀어오릅니다.");
            });
            ui.checkbox(&mut state.ragdoll_cfg.apply_joint_limits, t("관절 제한", "Joint Limits"))
                .on_hover_text("해부학적 관절 각도 제한을 적용해 비정상적인 꺾임을 방지합니다.");
        }
        PhysicsToolMode::SelfCollision => {
            ui.small(format!(
                "대상: {}",
                if selected_bones.is_empty() {
                    "골반을 뺀 온몸 (고른 본이 없음)".to_string()
                } else {
                    format!("선택한 본 {}개", selected_bones.len())
                }
            ));
            ui.add(
                egui::Slider::new(&mut state.self_col_cfg.margin, 0.0..=0.15)
                    .text(format!("{} (m)", t("여유 거리", "Margin"))),
            )
            .on_hover_text("충돌 캡슐 표면으로부터 유지할 최소 여유 거리(미터)");
            ui.add(
                egui::Slider::new(&mut state.self_col_cfg.strength, 0.05..=1.0).text(t("세기", "Strength")),
            )
            .on_hover_text("밀어내기 보정 강도");
            ui.add(
                egui::Slider::new(&mut state.self_col_cfg.iterations, 1..=12).text(t("반복 횟수", "Iterations")),
            )
            .on_hover_text("프레임당 충돌 해소 반복 횟수");
            ui.checkbox(&mut state.self_col_cfg.apply_joint_limits, t("관절 제한", "Joint Limits"))
                .on_hover_text("밀어낼 때 관절 각도 제한을 지킵니다 (무릎·팔꿈치가 반대로 꺾이지 않게).");
            ui.horizontal_wrapped(|ui| {
                let pair = (selected_bones.len() == 2).then(|| (selected_bones[0], selected_bones[1]));
                if ui
                    .add_enabled(pair.is_some(), egui::Button::new(t("선택한 두 본 충돌 제외", "Ignore Selected Pair")))
                    .on_hover_text("선택한 두 본(본과 콜라이더 본)이 서로 밀어내지 않게 합니다.")
                    .on_disabled_hover_text("본을 정확히 두 개 선택하세요.")
                    .clicked()
                {
                    if let Some((a, b)) = pair {
                        if !state.self_col_cfg.ignores(a, b) {
                            state.self_col_cfg.ignore_pairs.push((a, b));
                        }
                    }
                }
            });
            let name_of = |i: usize| {
                skeleton.and_then(|s| s.bones.get(i)).map_or_else(|| format!("#{i}"), |b| b.name.clone())
            };
            let mut remove: Option<usize> = None;
            for (pi, &(a, b)) in state.self_col_cfg.ignore_pairs.iter().enumerate() {
                ui.horizontal(|ui| {
                    ui.small(format!("제외: {} ↔ {}", name_of(a), name_of(b)));
                    if ui.small_button("×").on_hover_text("제외 해제").clicked() {
                        remove = Some(pi);
                    }
                });
            }
            if let Some(pi) = remove {
                state.self_col_cfg.ignore_pairs.remove(pi);
            }
        }
        PhysicsToolMode::WeaponInertia => {
            ui.small(format!(
                "대상: {}",
                if selected_bones.is_empty() {
                    "이름에 hand·wrist·weapon이 든 본 (고른 본이 없음)".to_string()
                } else {
                    format!("선택한 손·무기 본 {}개", selected_bones.len())
                }
            ));
            ui.add(
                egui::Slider::new(&mut state.weapon_cfg.mass_kg, 0.2..=40.0)
                    .text(format!("{} (kg)", t("무게", "Mass")))
                    .logarithmic(true),
            )
            .on_hover_text("무기 질량(무거울수록 가속 지연과 멈춤 오버슈트가 커짐)");
            ui.add(
                egui::Slider::new(&mut state.weapon_cfg.stiffness, 5.0..=300.0)
                    .text(t("강성", "Stiffness"))
                    .logarithmic(true),
            )
            .on_hover_text("손목 복원 강성");
            ui.add(
                egui::Slider::new(&mut state.weapon_cfg.damping_ratio, 0.05..=2.0)
                    .text(t("감쇠비", "Damping Ratio")),
            )
            .on_hover_text("감쇠비 (1.0 미만: 오버슈트 반동 발생, 1.0 이상: 묵직하게 정지)");
            ui.add(
                egui::Slider::new(&mut state.weapon_cfg.max_lag_deg, 1.0..=90.0)
                    .text(format!("{} (°)", t("최대 처짐", "Max Lag"))),
            )
            .on_hover_text("최대 관성 처짐 각도 제한(도)");
            ui.add(
                egui::Slider::new(&mut state.weapon_cfg.weapon_length_m, 0.1..=3.0)
                    .text(format!("{} (m)", t("길이", "Length"))),
            )
            .on_hover_text("무기 유효 길이(미터)");
        }
    }

    ui.add_space(6.0);
    // Only the spring has nothing to fall back on when no bone is picked.
    let no_target = state.mode == PhysicsToolMode::SpringChain && selected_bones.is_empty();
    if ui
        .add_enabled(
            has_model && has_stack && !no_target,
            egui::Button::new(t("레이어로 굳히기", "Bake to Layer")),
        )
        .on_hover_text("지금 설정의 결과를 새 덮어쓰기 레이어에 키로 넣습니다. 원본 클립은 그대로이고 되돌릴 수 있습니다. 결과가 두 번 겹쳐 보이지 않게 바로 미리보기는 꺼집니다.")
        .on_disabled_hover_text(if no_target {
            "흔들 본을 먼저 고르세요."
        } else {
            "먼저 모델과 활성 클립을 준비하세요."
        })
        .clicked()
    {
        action = Some(PhysicsUiAction::Bake(state.mode));
    }

    ui.separator();

    egui::CollapsingHeader::new(format!(
        "{} ({})",
        t("충돌 캡슐 손보기", "Collider Tuning"),
        state.colliders.len()
    ))
    .id_salt("physics_collider_tuning")
    .default_open(false)
    .show(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(has_model, egui::Button::new(t("자동으로 다시 만들기", "Auto Rebuild")))
                .on_hover_text("캐릭터의 뼈와 메시 크기를 보고 온몸의 캡슐을 새로 만듭니다. 손으로 고친 캡슐은 모두 사라집니다.")
                .on_disabled_hover_text("먼저 모델을 불러오세요.")
                .clicked()
            {
                action = Some(PhysicsUiAction::RegenColliders);
            }
            if ui
                .add_enabled(
                    has_model && !selected_bones.is_empty(),
                    egui::Button::new(t("+ 선택한 본에 추가", "+ Selected Bone")),
                )
                .on_hover_text("선택한 본마다 공 모양 캡슐을 하나씩 추가하고 캡슐 보기를 켭니다.")
                .on_disabled_hover_text("충돌 캡슐을 추가할 본을 먼저 선택하세요.")
                .clicked()
            {
                let radius = 0.09 * skeleton.map_or(1.0, char_scale);
                state.colliders.extend(selected_bones.iter().map(|&bone_index| BodyCollider {
                    bone_index,
                    offset: Vec3::ZERO,
                    end_offset: Vec3::ZERO,
                    radius,
                    enabled: true,
                }));
                state.show_colliders = true;
            }
        });
        if let Some(skel) = skeleton.filter(|_| !state.colliders.is_empty()) {
            draw_bulk_tools(ui, state, skel, selected_bones);
            ui.separator();
            draw_collider_list(ui, state, skel, selected_bones, &mut action);
        }
    });

    if before.is_some_and(|b| b != preview_inputs(state)) {
        state.preview_dirty = true;
    }
    action
}

/// Everything in the panel that the live preview depends on.
#[allow(clippy::type_complexity)]
fn preview_inputs(
    s: &PhysicsUiState,
) -> (
    PhysicsToolMode,
    PhysicsRangeConfig,
    SpringChainConfig,
    BallisticConfig,
    RagdollConfig,
    SelfCollisionConfig,
    WeaponInertiaConfig,
    Vec<BodyCollider>,
) {
    (
        s.mode,
        s.range.clone(),
        s.spring_cfg.clone(),
        s.ballistic_cfg.clone(),
        s.ragdoll_cfg.clone(),
        s.self_col_cfg.clone(),
        s.weapon_cfg.clone(),
        s.colliders.clone(),
    )
}

/// Tools that change many capsules at once.
fn draw_bulk_tools(ui: &mut egui::Ui, state: &mut PhysicsUiState, skeleton: &Skeleton, selected_bones: &[usize]) {
    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui| {
        ui.strong(t("한꺼번에", "All at once"));
        ui.selectable_value(&mut state.bulk_selected_only, false, t("전체", "All"))
            .on_hover_text("아래 도구가 모든 캡슐을 바꿉니다.");
        ui.selectable_value(&mut state.bulk_selected_only, true, t("선택한 본", "Selected bones"))
            .on_hover_text("아래 도구가 지금 선택한 본의 캡슐만 바꿉니다.");
    });
    let only = state.bulk_selected_only;
    let in_scope = |c: &BodyCollider| !only || selected_bones.contains(&c.bone_index);
    let count = state.colliders.iter().filter(|c| in_scope(c)).count();
    if only && selected_bones.is_empty() {
        ui.small("본을 먼저 고르세요.");
    } else {
        ui.small(format!("바뀔 캡슐: {count}개"));
    }

    let (mut active, mut changed) = (false, false);
    ui.add_enabled_ui(count > 0, |ui| {
        for (pct, (label, tip)) in state.bulk_pct.iter_mut().zip([
            (t("굵기", "Thickness"), "지금 굵기를 100%로 보고 함께 바꿉니다. 숫자를 좌우로 끌거나, 눌러서 직접 넣으세요. 손을 떼면 다시 100%가 됩니다."),
            (t("길이", "Length"), "지금 길이를 100%로 보고 캡슐 가운데를 중심으로 늘이고 줄입니다. 손을 떼면 다시 100%가 됩니다. 공 모양 캡슐은 길이가 없어 바뀌지 않습니다."),
        ]) {
            ui.horizontal(|ui| {
                ui.label(label);
                if ui.small_button("-").on_hover_text("5% 줄입니다.").clicked() {
                    *pct = 95.0;
                    changed = true;
                }
                let r = num_box(
                    ui,
                    "",
                    egui::DragValue::new(pct)
                        .speed(0.5)
                        .range(10.0..=500.0)
                        .fixed_decimals(0)
                        .update_while_editing(false),
                    "%",
                )
                .on_hover_text(tip);
                active |= r.dragged() || r.has_focus();
                changed |= r.changed();
                if ui.small_button("+").on_hover_text("5% 늘립니다.").clicked() {
                    *pct = 105.0;
                    changed = true;
                }
            });
        }
        ui.horizontal_wrapped(|ui| {
            for (on, label) in [(true, t("모두 켜기", "Enable all")), (false, t("모두 끄기", "Disable all"))] {
                if ui
                    .button(label)
                    .on_hover_text("꺼진 캡슐은 화면에도 안 보이고 물리에도 쓰이지 않습니다.")
                    .clicked()
                {
                    for c in state.colliders.iter_mut().filter(|c| in_scope(c)) {
                        c.enabled = on;
                    }
                }
            }
        });
    });
    if changed {
        // Scale from the state at the start of the drag, so going back to 100% is exact.
        let base = state.bulk_base.get_or_insert_with(|| state.colliders.clone());
        for (c, b) in state.colliders.iter_mut().zip(base.iter()) {
            if in_scope(b) {
                *c = scaled_collider(b, state.bulk_pct[0] / 100.0, state.bulk_pct[1] / 100.0);
            }
        }
    }
    if !active {
        state.bulk_pct = [100.0; 2];
        state.bulk_base = None;
    }

    ui.add_enabled_ui(!only || !selected_bones.is_empty(), |ui| {
        ui.horizontal_wrapped(|ui| {
            for (to_right, label, tip) in [
                (true, t("왼쪽 → 오른쪽", "Left → Right"), "왼쪽 본의 캡슐을 뒤집어 오른쪽에 똑같이 만듭니다. 오른쪽에 있던 캡슐은 바뀝니다."),
                (false, t("오른쪽 → 왼쪽", "Right → Left"), "오른쪽 본의 캡슐을 뒤집어 왼쪽에 똑같이 만듭니다. 왼쪽에 있던 캡슐은 바뀝니다."),
            ] {
                if ui.button(label).on_hover_text(tip).clicked() {
                    mirror_colliders(skeleton, &mut state.colliders, only.then_some(selected_bones), to_right);
                }
            }
        });
    });
}

/// One row per capsule; the capsules of the selected bones also show their end points.
fn draw_collider_list(
    ui: &mut egui::Ui,
    state: &mut PhysicsUiState,
    skeleton: &Skeleton,
    selected_bones: &[usize],
    action: &mut Option<PhysicsUiAction>,
) {
    ui.small("이름을 누르면 본을 고르고 자세한 값이 열립니다. 숫자는 굵기(반지름)입니다.");
    let scroll = state.list_selection != selected_bones;
    if scroll {
        state.list_selection = selected_bones.to_vec();
    }
    let picked = is_picked_selection(selected_bones, skeleton.bones.len());
    let mut scrolled = !scroll || !picked;
    let mut remove_idx: Option<usize> = None;
    egui::ScrollArea::vertical()
        .id_salt("physics_collider_list")
        .max_height(ui.ctx().content_rect().height() * 0.5)
        // Inside the panel's own scroll area, only what is left below would be used: two rows.
        .min_scrolled_height(ui.ctx().content_rect().height() * 0.5)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            for (idx, col) in state.colliders.iter_mut().enumerate() {
                let name = skeleton.bones.get(col.bone_index).map_or("?", |b| b.name.as_str());
                let is_sel = selected_bones.contains(&col.bone_index);
                let row = ui.push_id(idx, |ui| {
                    ui.horizontal(|ui| {
                        ui.checkbox(&mut col.enabled, "").on_hover_text("이 캡슐 켜기/끄기");
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.small_button("×").on_hover_text("이 충돌 캡슐을 삭제합니다.").clicked() {
                                remove_idx = Some(idx);
                            }
                            ui.label("m");
                            ui.add(
                                egui::DragValue::new(&mut col.radius)
                                    .speed(0.001)
                                    .range(MIN_RADIUS..=MAX_RADIUS)
                                    .fixed_decimals(3),
                            )
                            .on_hover_text("굵기(반지름, 미터)");
                            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                                if ui
                                    .add(egui::Button::selectable(is_sel, name).truncate())
                                    .on_hover_text(format!("[{}] {name}", col.bone_index))
                                    .clicked()
                                {
                                    *action = Some(PhysicsUiAction::SelectBone(col.bone_index));
                                }
                            });
                        });
                    });
                    if is_sel && picked {
                        for (label, tip, v) in [
                            (t("시작점", "Start"), "캡슐 한쪽 끝의 위치입니다. 본의 자리가 0이고 본의 축을 따릅니다.", &mut col.offset),
                            (t("끝점", "End"), "캡슐 반대쪽 끝의 위치입니다. 시작점과 같으면 공 모양이 됩니다.", &mut col.end_offset),
                        ] {
                            // On its own line: three boxes beside it do not fit the narrowest panel.
                            ui.small(label).on_hover_text(tip);
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 4.0;
                                for (axis, value) in [("X:", &mut v.x), ("Y:", &mut v.y), ("Z:", &mut v.z)] {
                                    num_box(ui, axis, egui::DragValue::new(value).speed(0.002).fixed_decimals(3), "");
                                }
                            });
                        }
                    }
                });
                if is_sel && !scrolled {
                    row.response.scroll_to_me(None);
                    scrolled = true;
                }
            }
        });
    if let Some(ri) = remove_idx {
        state.colliders.remove(ri);
    }
}

/// False when nothing or the whole skeleton is selected: then no capsule stands out.
fn is_picked_selection(selected_bones: &[usize], bone_count: usize) -> bool {
    !selected_bones.is_empty() && (selected_bones.len() < bone_count || bone_count == 1)
}

const MIN_RADIUS: f32 = 0.005;
const MAX_RADIUS: f32 = 5.0;

/// Radius times `thickness`, segment times `length` around its middle.
fn scaled_collider(c: &BodyCollider, thickness: f32, length: f32) -> BodyCollider {
    let mid = (c.offset + c.end_offset) * 0.5;
    BodyCollider {
        offset: mid + (c.offset - mid) * length,
        end_offset: mid + (c.end_offset - mid) * length,
        radius: (c.radius * thickness).clamp(MIN_RADIUS, MAX_RADIUS),
        ..c.clone()
    }
}

/// Makes one side's capsules the mirror image of the other side's. `scope` limits it to the
/// pairs with a bone in it. Goes through the rest pose in world space, because a left bone and
/// its right twin can have different local axes.
fn mirror_colliders(skeleton: &Skeleton, colliders: &mut Vec<BodyCollider>, scope: Option<&[usize]>, to_right: bool) {
    let rest = skeleton.compute_world_matrices(&skeleton.rest_pose());
    let x = |b: usize| rest[b].w_axis.x;
    let chains = detect_humanoid_chains(skeleton);
    // Left is +X, unless the legs say the character faces the other way.
    let left_sign = match (chains.left_leg, chains.right_leg) {
        (Some(l), Some(r)) => (x(l.upper) - x(r.upper)).signum(),
        _ => 1.0,
    };
    let source_sign = if to_right { left_sign } else { -left_sign };
    for src in 0..skeleton.bones.len() {
        let Some(dst) = find_mirror_bone(skeleton, src) else {
            continue;
        };
        if (x(src) - x(dst)) * source_sign < 1e-5
            || scope.is_some_and(|s| !s.contains(&src) && !s.contains(&dst))
        {
            continue;
        }
        let double_plane = x(src) + x(dst);
        let to_dst = rest[dst].inverse();
        let flip = |p: Vec3| {
            let mut w = rest[src].transform_point3(p);
            w.x = double_plane - w.x;
            to_dst.transform_point3(w)
        };
        let copies: Vec<BodyCollider> = colliders
            .iter()
            .filter(|c| c.bone_index == src)
            .map(|c| BodyCollider {
                bone_index: dst,
                offset: flip(c.offset),
                end_offset: flip(c.end_offset),
                ..c.clone()
            })
            .collect();
        colliders.retain(|c| c.bone_index != dst);
        colliders.extend(copies);
    }
    colliders.sort_by_key(|c| c.bone_index);
}

fn draw_3d_ring(
    painter: &egui::Painter,
    center: Vec3,
    axis_u: Vec3,
    axis_v: Vec3,
    radius: f32,
    segments: usize,
    view_proj: Mat4,
    rect_min: Vec2,
    rect_size: Vec2,
    stroke: egui::Stroke,
) {
    let mut prev: Option<egui::Pos2> = None;
    for i in 0..=segments {
        let ang = (i as f32 / segments as f32) * std::f32::consts::TAU;
        let pt = center + (axis_u * ang.cos() + axis_v * ang.sin()) * radius;
        let cur = project_point(pt, view_proj, rect_min, rect_size)
            .map(|(p, _)| egui::pos2(p.x, p.y));
        if let (Some(a), Some(b)) = (prev, cur) {
            painter.line_segment([a, b], stroke);
        }
        prev = cur;
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_3d_arc(
    painter: &egui::Painter,
    center: Vec3,
    axis_u: Vec3,
    axis_v: Vec3,
    radius: f32,
    segments: usize,
    view_proj: Mat4,
    rect_min: Vec2,
    rect_size: Vec2,
    stroke: egui::Stroke,
) {
    let mut prev: Option<egui::Pos2> = None;
    for i in 0..=segments {
        let ang = (i as f32 / segments as f32) * std::f32::consts::PI;
        let pt = center + (axis_u * ang.cos() + axis_v * ang.sin()) * radius;
        let cur = project_point(pt, view_proj, rect_min, rect_size)
            .map(|(p, _)| egui::pos2(p.x, p.y));
        if let (Some(a), Some(b)) = (prev, cur) {
            painter.line_segment([a, b], stroke);
        }
        prev = cur;
    }
}

#[allow(clippy::too_many_arguments)]
pub fn draw_colliders_3d_overlay(
    painter: &egui::Painter,
    skeleton: &Skeleton,
    world_mats: &[Mat4],
    colliders: &[BodyCollider],
    selected_bones: &[usize],
    view_proj: Mat4,
    viewport_rect: egui::Rect,
) {
    if colliders.is_empty() || world_mats.is_empty() || skeleton.bones.is_empty() {
        return;
    }
    let rect_min = Vec2::new(viewport_rect.min.x, viewport_rect.min.y);
    let rect_size = Vec2::new(viewport_rect.width(), viewport_rect.height());

    for col in colliders {
        if !col.enabled || col.bone_index >= skeleton.bones.len() {
            continue;
        }
        let Some(&mat) = world_mats.get(col.bone_index) else {
            continue;
        };

        let is_selected = selected_bones.contains(&col.bone_index);
        let color = if is_selected {
            egui::Color32::from_rgba_unmultiplied(255, 196, 48, 230)
        } else {
            egui::Color32::from_rgba_unmultiplied(64, 224, 185, 170)
        };
        let stroke = egui::Stroke::new(if is_selected { 1.8 } else { 1.2 }, color);

        let p0 = mat.transform_point3(col.offset);
        let p1 = mat.transform_point3(col.end_offset);
        let r = col.radius.max(0.005);
        let seg = p1 - p0;
        let seg_len = seg.length();

        if seg_len < 1e-4 {
            // Sphere: 3 orthogonal great circles
            draw_3d_ring(
                painter, p0, Vec3::X, Vec3::Y, r, 16, view_proj, rect_min, rect_size, stroke,
            );
            draw_3d_ring(
                painter, p0, Vec3::X, Vec3::Z, r, 16, view_proj, rect_min, rect_size, stroke,
            );
            draw_3d_ring(
                painter, p0, Vec3::Y, Vec3::Z, r, 16, view_proj, rect_min, rect_size, stroke,
            );
        } else {
            // Capsule: 2 end rings + 4 side struts + end hemisphere arcs
            let axis = seg / seg_len;
            let ref_up = if axis.y.abs() < 0.9 { Vec3::Y } else { Vec3::X };
            let u = axis.cross(ref_up).normalize_or(Vec3::X);
            let v = axis.cross(u).normalize_or(Vec3::Z);

            draw_3d_ring(
                painter, p0, u, v, r, 16, view_proj, rect_min, rect_size, stroke,
            );
            draw_3d_ring(
                painter, p1, u, v, r, 16, view_proj, rect_min, rect_size, stroke,
            );

            for dir in [u, -u, v, -v] {
                let a = project_point(p0 + dir * r, view_proj, rect_min, rect_size);
                let b = project_point(p1 + dir * r, view_proj, rect_min, rect_size);
                if let (Some((pa, _)), Some((pb, _))) = (a, b) {
                    painter.line_segment([egui::pos2(pa.x, pa.y), egui::pos2(pb.x, pb.y)], stroke);
                }
            }

            // End cap hemisphere arcs
            draw_3d_arc(
                painter, p0, u, -axis, r, 8, view_proj, rect_min, rect_size, stroke,
            );
            draw_3d_arc(
                painter, p0, v, -axis, r, 8, view_proj, rect_min, rect_size, stroke,
            );
            draw_3d_arc(
                painter, p1, u, axis, r, 8, view_proj, rect_min, rect_size, stroke,
            );
            draw_3d_arc(
                painter, p1, v, axis, r, 8, view_proj, rect_min, rect_size, stroke,
            );
        }
    }
}

/// Handles on the capsules of the selected bones: one past each end, one on the side.
/// Returns true while the pointer is on a handle or drags one, so the gizmo, the selection box
/// and the bone picking must stay out of the way.
pub fn collider_handles(
    ui: &egui::Ui,
    state: &mut PhysicsUiState,
    world_mats: &[Mat4],
    selected_bones: &[usize],
    view_proj: Mat4,
    cam_eye: Vec3,
    rect: egui::Rect,
) -> bool {
    if !is_picked_selection(selected_bones, world_mats.len()) {
        return false;
    }
    let rect_min = Vec2::new(rect.min.x, rect.min.y);
    let rect_size = Vec2::new(rect.width(), rect.height());
    let inv_view_proj = view_proj.inverse();
    // A screen point moved along the plane facing the camera at `depth`.
    let world_at = |p: egui::Pos2, depth: f32| {
        let x = (p.x - rect_min.x) / rect_size.x * 2.0 - 1.0;
        let y = 1.0 - (p.y - rect_min.y) / rect_size.y * 2.0;
        inv_view_proj.project_point3(Vec3::new(x, y, depth))
    };
    let painter = ui.painter_at(rect);
    let mut busy = false;
    for idx in 0..state.colliders.len() {
        let col = state.colliders[idx].clone();
        let Some(&mat) = world_mats.get(col.bone_index) else {
            continue;
        };
        if !col.enabled || !selected_bones.contains(&col.bone_index) {
            continue;
        }
        let p0 = mat.transform_point3(col.offset);
        let p1 = mat.transform_point3(col.end_offset);
        let mid = (p0 + p1) * 0.5;
        let view = (mid - cam_eye).normalize_or(Vec3::NEG_Z);
        let right = view.cross(Vec3::Y).normalize_or(Vec3::X);
        // A ball has no axis of its own: stand it up on screen.
        let axis = (p1 - p0).try_normalize().unwrap_or(right.cross(view));
        let side = axis.cross(view).normalize_or(right);
        let spots = [p0 - axis * col.radius, p1 + axis * col.radius, mid + side * col.radius];
        for (part, spot) in spots.into_iter().enumerate() {
            let id = egui::Id::unique(("capsule_handle", idx, part));
            let dragging = ui.ctx().is_being_dragged(id);
            let Some((screen, depth)) = project_point(spot, view_proj, rect_min, rect_size) else {
                continue;
            };
            let pos = egui::pos2(screen.x, screen.y);
            if !rect.contains(pos) && !dragging {
                continue;
            }
            let tip = if part == 2 {
                "끌어서 굵기를 바꿉니다."
            } else {
                "끌어서 이쪽 끝을 옮깁니다. 길이와 방향이 바뀝니다."
            };
            let r = ui
                .interact(egui::Rect::from_center_size(pos, egui::Vec2::splat(14.0)), id, egui::Sense::drag())
                .on_hover_text(tip);
            if r.drag_started_by(egui::PointerButton::Primary) {
                if let Some(p) = ui.input(|i| i.pointer.press_origin()) {
                    state.handle_drag = Some(HandleDrag {
                        start: col.clone(),
                        grab: world_at(p, depth),
                        depth,
                        side,
                    });
                }
            }
            if r.dragged_by(egui::PointerButton::Primary) {
                if let (Some(d), Some(p)) = (&state.handle_drag, r.interact_pointer_pos()) {
                    let moved = world_at(p, d.depth) - d.grab;
                    let next = dragged_collider(&d.start, part, mat, moved, d.side);
                    if next != state.colliders[idx] {
                        state.colliders[idx] = next;
                        state.preview_dirty |= state.live_preview;
                    }
                }
            }
            if r.drag_stopped() {
                state.handle_drag = None;
            }
            let hot = r.hovered() || r.dragged();
            busy |= hot;
            let fill = if hot {
                egui::Color32::WHITE
            } else if part == 2 {
                egui::Color32::from_rgb(90, 200, 255)
            } else {
                egui::Color32::from_rgb(255, 196, 48)
            };
            painter.circle(pos, if hot { 6.5 } else { 5.0 }, fill, egui::Stroke::new(1.5, egui::Color32::BLACK));
        }
    }
    busy
}

/// `start` after one handle moved by `moved` (world space): 0 and 1 are the ends, 2 the side.
fn dragged_collider(start: &BodyCollider, part: usize, bone_world: Mat4, moved: Vec3, side: Vec3) -> BodyCollider {
    let mut c = start.clone();
    let local = bone_world.inverse().transform_vector3(moved);
    match part {
        0 => c.offset += local,
        1 => c.end_offset += local,
        _ => c.radius = (c.radius + moved.dot(side)).clamp(MIN_RADIUS, MAX_RADIUS),
    }
    c
}

#[cfg(test)]
mod tests {
    use super::*;
    use anim_core::{Bone, Transform};
    use glam::Quat;

    fn capsule(bone_index: usize, offset: Vec3, end_offset: Vec3) -> BodyCollider {
        BodyCollider {
            bone_index,
            offset,
            end_offset,
            radius: 0.1,
            enabled: true,
        }
    }

    #[test]
    fn scaling_keeps_the_middle_and_dragging_moves_one_handle() {
        let c = capsule(0, Vec3::ZERO, Vec3::new(0.0, 0.4, 0.0));
        let s = scaled_collider(&c, 1.5, 0.5);
        assert!((s.radius - 0.15).abs() < 1e-6);
        assert!((s.offset.y - 0.1).abs() < 1e-6 && (s.end_offset.y - 0.3).abs() < 1e-6);
        assert_eq!(scaled_collider(&c, 1.0, 1.0), c);

        // The bone is turned 90 degrees about Z, so world -X is its local +Y.
        let bone = Mat4::from_quat(Quat::from_rotation_z(std::f32::consts::FRAC_PI_2));
        let d = dragged_collider(&c, 1, bone, Vec3::new(-0.2, 0.0, 0.0), Vec3::X);
        assert!((d.end_offset - Vec3::new(0.0, 0.6, 0.0)).length() < 1e-5);
        assert_eq!(d.offset, c.offset);
        let r = dragged_collider(&c, 2, bone, Vec3::new(0.05, 0.0, 0.0), Vec3::X);
        assert!((r.radius - 0.15).abs() < 1e-6);
    }

    fn run(ctx: &egui::Context, events: Vec<egui::Event>, f: impl FnMut(&mut egui::Ui)) {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 800.0))),
            events,
            ..Default::default()
        };
        ctx.run_ui(input, f).drop_without_applying_deltas();
    }

    #[test]
    fn dragging_the_side_handle_thickens_the_selected_capsule() {
        let ctx = egui::Context::default();
        let mut camera = anim_core::OrbitCamera::default();
        camera.focus_point(Vec3::ZERO, None);
        camera.set_view_preset(0.0, 0.0);
        let (eye, view_proj) = (camera.eye(), camera.view_proj(1.0));
        let mats = [Mat4::IDENTITY, Mat4::IDENTITY];
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 800.0));
        let mut state = PhysicsUiState {
            show_colliders: true,
            colliders: vec![capsule(0, Vec3::new(0.0, -0.2, 0.0), Vec3::new(0.0, 0.2, 0.0))],
            ..Default::default()
        };
        let to_screen = |p: Vec3| {
            let (s, _) = project_point(p, view_proj, Vec2::ZERO, Vec2::splat(800.0)).unwrap();
            egui::pos2(s.x, s.y)
        };
        // An upright capsule seen from +Z has its side handle on world +X or -X.
        let side = Vec3::Y.cross(Vec3::NEG_Z);
        let (from, to) = (to_screen(side * 0.1), to_screen(side * 0.25));
        let press = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        let mut busy = Vec::new();
        for events in [
            vec![egui::Event::PointerMoved(from)],
            vec![egui::Event::PointerMoved(from)],
            vec![press(from, true)],
            vec![egui::Event::PointerMoved(to)],
            vec![press(to, false)],
            vec![egui::Event::PointerMoved(egui::pos2(5.0, 5.0))],
        ] {
            run(&ctx, events, |ui| {
                ui.interact(rect, egui::Id::unique("viewport"), egui::Sense::click_and_drag());
                busy.push(collider_handles(ui, &mut state, &mats, &[0], view_proj, eye, rect));
            });
        }
        assert!((state.colliders[0].radius - 0.25).abs() < 2e-3, "{}", state.colliders[0].radius);
        assert!(busy[2] && busy[3] && !busy[busy.len() - 1], "{busy:?}");
        assert!(state.handle_drag.is_none());
    }

    #[test]
    fn capsule_tools_fit_the_narrowest_side_panel() {
        let ctx = egui::Context::default();
        let bone = |name: &str| Bone {
            name: name.into(),
            parent: None,
            rest_local: Transform::IDENTITY,
            inverse_bind: Mat4::IDENTITY,
        };
        let skel = Skeleton {
            bones: vec![bone("mixamorig:LeftForeArmTwistHelper_02_long_name"), bone("b")],
        };
        let mut state = PhysicsUiState {
            colliders: vec![capsule(0, Vec3::ZERO, Vec3::splat(-0.123456)); 3],
            ..Default::default()
        };
        // The right panel is at least 235 wide, less its margins and scroll bar.
        for _ in 0..3 {
            run(&ctx, vec![], |ui| {
                ui.set_max_width(205.0);
                let r = ui.scope(|ui| {
                    draw_bulk_tools(ui, &mut state, &skel, &[0]);
                    draw_collider_list(ui, &mut state, &skel, &[0], &mut None);
                });
                assert!(r.response.rect.width() <= 206.0, "{}", r.response.rect.width());
            });
        }
    }

    #[test]
    fn mirroring_lands_on_the_mirrored_place_whatever_the_bone_axes() {
        let bone = |name: &str, x: f32, rot: Quat| Bone {
            name: name.into(),
            parent: None,
            rest_local: Transform::new(Vec3::new(x, 1.0, 0.0), rot, Vec3::ONE),
            inverse_bind: Mat4::IDENTITY,
        };
        let skel = Skeleton {
            bones: vec![
                bone("hand_l", 0.5, Quat::IDENTITY),
                bone("hand_r", -0.5, Quat::from_rotation_z(2.0)),
            ],
        };
        let left = capsule(0, Vec3::new(0.1, 0.0, 0.2), Vec3::new(0.3, -0.1, 0.0));
        let mut cols = vec![capsule(1, Vec3::ZERO, Vec3::ZERO), left.clone()];
        mirror_colliders(&skel, &mut cols, None, true);
        assert_eq!(cols.len(), 2);
        assert_eq!(cols[0], left);
        let world = skel.compute_world_matrices(&skel.rest_pose())[1].transform_point3(cols[1].end_offset);
        assert!((world - Vec3::new(-0.8, 0.9, 0.0)).length() < 1e-5, "{world}");

        // Back again gives the original; a scope without the pair changes nothing.
        mirror_colliders(&skel, &mut cols, Some(&[1]), false);
        assert!((cols[0].end_offset - left.end_offset).length() < 1e-5);
        let same = cols.clone();
        mirror_colliders(&skel, &mut cols, Some(&[]), true);
        assert_eq!(cols, same);
    }
}
