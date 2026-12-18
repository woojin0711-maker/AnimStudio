use anim_core::physics::{
    BallisticConfig, BodyCollider, PhysicsRangeConfig, PhysicsToolMode, RagdollConfig,
    SelfCollisionConfig, SpringChainConfig, SpringLiveState, WeaponInertiaConfig,
};
use anim_core::{project_point, Skeleton};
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
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PhysicsUiAction {
    Bake(PhysicsToolMode),
    RegenColliders,
    AddColliderForBone(usize),
}

#[allow(clippy::too_many_arguments)]
pub fn draw_physics_panel(
    ui: &mut egui::Ui,
    state: &mut PhysicsUiState,
    has_model: bool,
    has_stack: bool,
    selected_bones: &[usize],
    bone_names: &[String],
    range_note: &str,
) -> Option<PhysicsUiAction> {
    let mut action: Option<PhysicsUiAction> = None;

    ui.heading(t("물리 시뮬레이션", "Physics Simulation"));

    // Top-level toggles
    ui.horizontal_wrapped(|ui| {
        if ui
            .checkbox(&mut state.live_preview, t("바로 미리보기", "Live Preview"))
            .on_hover_text(
                "재생/스크럽 중 원본 클립을 수정하지 않고 실시간 물리 프리뷰를 포즈에 반영합니다. 래그돌·착지·무기 관성은 설정이 바뀔 때마다 클립 복사본에 미리 베이크해 보여줍니다.",
            )
            .changed()
        {
            state.spring_live.reset();
        }
        ui.checkbox(&mut state.show_colliders, t("충돌 캡슐 보기", "Show Colliders"))
            .on_hover_text("3D 뷰포트에 충돌 구체/캡슐 와이어프레임을 표시합니다.");
    });

    ui.separator();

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
            ui.small(format!(
                "대상: 선택 본 체인 ({}개 선택됨)",
                selected_bones.len()
            ));
            ui.add(
                egui::Slider::new(&mut state.spring_cfg.stiffness, 0.5..=200.0)
                    .text(t("강성", "Stiffness"))
                    .logarithmic(true),
            )
            .on_hover_text("원래 포즈로 복원하려는 스프링 강성(클수록 팽팽함)");
            ui.add(egui::Slider::new(&mut state.spring_cfg.damping, 0.0..=40.0).text(t("감쇠", "Damping")))
                .on_hover_text("흔들림 감쇠(클수록 빨리 멈춤)");
            ui.add(
                egui::Slider::new(&mut state.spring_cfg.gravity_y, -30.0..=10.0).text(t("중력 Y", "Gravity Y")),
            )
            .on_hover_text("수직 중력 가속도 (기본 -9.81 m/s²)");
            ui.add(
                egui::Slider::new(&mut state.spring_cfg.gravity_scale, 0.0..=3.0)
                    .text(t("중력 배율", "Gravity Scale")),
            )
            .on_hover_text("중력 배율. 본 길이와 상관없이 같은 각도로 처지도록 계산합니다 (1.0 = 기본).");
            ui.add(
                egui::Slider::new(&mut state.spring_cfg.tip_stiffness_scale, 0.1..=2.0)
                    .text(t("끝 강성", "Tip Stiffness")),
            )
            .on_hover_text("체인 끝 본의 강성 배율 (뿌리 대비). 1보다 작으면 끝이 더 낭창하게 흔들립니다.");
            ui.add(
                egui::Slider::new(&mut state.spring_cfg.wind_strength, 0.0..=25.0).text(t("바람", "Wind")),
            )
            .on_hover_text("바람 세기");
            ui.add(
                egui::Slider::new(&mut state.spring_cfg.wind_turbulence, 0.0..=10.0)
                    .text(t("난류", "Turbulence")),
            )
            .on_hover_text("바람 난류 변동 강도");
            ui.horizontal(|ui| {
                ui.label(t("바람 방향", "Wind dir"));
                num_box(
                    ui,
                    "X:",
                    egui::DragValue::new(&mut state.spring_cfg.wind_dir.x)
                        .speed(0.05),
                    "",
                );
                num_box(
                    ui,
                    "Y:",
                    egui::DragValue::new(&mut state.spring_cfg.wind_dir.y)
                        .speed(0.05),
                    "",
                );
                num_box(
                    ui,
                    "Z:",
                    egui::DragValue::new(&mut state.spring_cfg.wind_dir.z)
                        .speed(0.05),
                    "",
                );
            });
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
            ui.small(format!(
                "대상: 선택 본 서브트리 ({}개 선택됨)",
                selected_bones.len()
            ));
            ui.add(
                egui::Slider::new(&mut state.ragdoll_cfg.gravity_y, -30.0..=5.0).text(t("중력 Y", "Gravity Y")),
            )
            .on_hover_text("래그돌 중력 가속도");
            ui.add(
                egui::Slider::new(&mut state.ragdoll_cfg.active_follow, 0.0..=1.0)
                    .text(t("원본 따라가기", "Active Follow")),
            )
            .on_hover_text("0 = 완전 래그돌, 1 = 원본 포즈를 강하게 추종하는 액티브 래그돌");
            ui.add(egui::Slider::new(&mut state.ragdoll_cfg.damping, 0.0..=30.0).text(t("감쇠", "Damping")))
                .on_hover_text("속도 감쇠 계수");
            ui.horizontal(|ui| {
                ui.label(t("충격량", "Impulse"));
                num_box(
                    ui,
                    "X:",
                    egui::DragValue::new(&mut state.ragdoll_cfg.impulse_world.x)
                        .speed(0.1),
                    "",
                );
                num_box(
                    ui,
                    "Y:",
                    egui::DragValue::new(&mut state.ragdoll_cfg.impulse_world.y)
                        .speed(0.1),
                    "",
                );
                num_box(
                    ui,
                    "Z:",
                    egui::DragValue::new(&mut state.ragdoll_cfg.impulse_world.z)
                        .speed(0.1),
                    "",
                );
            })
            .response
            .on_hover_text("시작 시점에 가할 월드 충격량 벡터");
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
                );
            });
            ui.checkbox(&mut state.ragdoll_cfg.apply_joint_limits, t("관절 제한", "Joint Limits"))
                .on_hover_text("해부학적 관절 각도 제한을 적용해 비정상적인 꺾임을 방지합니다.");
        }
        PhysicsToolMode::SelfCollision => {
            ui.small(format!(
                "대상: 선택 본 ({}개 선택됨, 미선택 시 사지 자동)",
                selected_bones.len()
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
                    .add_enabled(pair.is_some(), egui::Button::new("선택한 두 본 충돌 제외"))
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
            let name_of = |i: usize| bone_names.get(i).cloned().unwrap_or_else(|| format!("#{i}"));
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
                "대상: 손/무기 본 ({}개 선택됨)",
                selected_bones.len()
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
    if ui
        .add_enabled(
            has_model && has_stack,
            egui::Button::new(t("레이어로 굳히기", "Bake to Layer")),
        )
        .on_hover_text("현재 물리 모드 설정을 비파괴 Override 레이어로 베이크합니다 (Undo 지원).")
        .on_disabled_hover_text("먼저 모델과 활성 클립을 준비하세요.")
        .clicked()
    {
        action = Some(PhysicsUiAction::Bake(state.mode));
    }

    ui.separator();

    // Collapsible Collider Tuning section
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
                .on_hover_text("스켈레톤과 메시 헐을 기준으로 몸통·사지 충돌 캡슐을 자동 재생성합니다.")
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
                .on_hover_text("현재 선택한 첫 번째 본에 새 충돌 캡슐을 추가합니다.")
                .on_disabled_hover_text("충돌 캡슐을 추가할 본을 먼저 선택하세요.")
                .clicked()
            {
                if let Some(&bi) = selected_bones.first() {
                    action = Some(PhysicsUiAction::AddColliderForBone(bi));
                }
            }
        });

        ui.add_space(4.0);
        let mut remove_idx: Option<usize> = None;
        egui::ScrollArea::vertical()
            .id_salt("physics_collider_list")
            .max_height(210.0)
            .show(ui, |ui| {
                for (idx, col) in state.colliders.iter_mut().enumerate() {
                    ui.push_id(idx, |ui| {
                        let bname = bone_names
                            .get(col.bone_index)
                            .map(|s| s.as_str())
                            .unwrap_or("Unknown");
                        ui.horizontal(|ui| {
                            ui.checkbox(&mut col.enabled, "");
                            let is_sel = selected_bones.contains(&col.bone_index);
                            if is_sel {
                                ui.strong(format!("[{}] {}", col.bone_index, bname));
                            } else {
                                ui.label(format!("[{}] {}", col.bone_index, bname));
                            }
                            if ui
                                .small_button("X")
                                .on_hover_text("이 충돌 캡슐을 삭제합니다.")
                                .clicked()
                            {
                                remove_idx = Some(idx);
                            }
                        });
                        ui.add(
                            egui::Slider::new(&mut col.radius, 0.01..=0.60)
                                .text(format!("{} (m)", t("반지름", "Radius")))
                                .fixed_decimals(3),
                        )
                        .on_hover_text("충돌 구체/캡슐 반지름(미터)");
                        ui.horizontal(|ui| {
                            ui.label(t("위치", "Offset"));
                            num_box(
                                ui,
                                "X:",
                                egui::DragValue::new(&mut col.offset.x)
                                    .speed(0.005),
                                "",
                            );
                            num_box(
                                ui,
                                "Y:",
                                egui::DragValue::new(&mut col.offset.y)
                                    .speed(0.005),
                                "",
                            );
                            num_box(
                                ui,
                                "Z:",
                                egui::DragValue::new(&mut col.offset.z)
                                    .speed(0.005),
                                "",
                            );
                        });
                        ui.horizontal(|ui| {
                            ui.label(t("끝점", "End"));
                            num_box(
                                ui,
                                "X:",
                                egui::DragValue::new(&mut col.end_offset.x)
                                    .speed(0.005),
                                "",
                            );
                            num_box(
                                ui,
                                "Y:",
                                egui::DragValue::new(&mut col.end_offset.y)
                                    .speed(0.005),
                                "",
                            );
                            num_box(
                                ui,
                                "Z:",
                                egui::DragValue::new(&mut col.end_offset.z)
                                    .speed(0.005),
                                "",
                            );
                        });
                        ui.separator();
                    });
                }
            });
        if let Some(ri) = remove_idx {
            if ri < state.colliders.len() {
                state.colliders.remove(ri);
            }
        }
    });

    action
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
