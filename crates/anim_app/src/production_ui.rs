use anim_core::motion_ops::{
    AttachedProp, AutoFootLockConfig, BoneMapEntry, BuiltinPropKind, CrossfadeConfig,
    DetectedFootPlant, RetargetConfig,
};
use eframe::egui;
use glam::Vec3;

use crate::features::Feature;
use crate::lang::{euler_deg, keep_euler, num_box, t};

pub struct ProductionUiState {
    pub retarget_cfg: RetargetConfig,
    pub last_mapping: Vec<BoneMapEntry>,
    pub prop_socket_bone: Option<usize>,
    pub two_hand_primary: Option<usize>,
    pub two_hand_secondary: Option<usize>,
    pub two_hand_start: f64,
    pub two_hand_end: f64,
    pub two_hand_blend: f64,
    pub foot_cfg: AutoFootLockConfig,
    pub detected_plants: Vec<DetectedFootPlant>,
    pub stitch_clip_a: usize,
    pub stitch_clip_b: usize,
    pub crossfade_cfg: CrossfadeConfig,
}

impl Default for ProductionUiState {
    fn default() -> Self {
        Self {
            retarget_cfg: RetargetConfig::default(),
            last_mapping: Vec::new(),
            prop_socket_bone: None,
            two_hand_primary: None,
            two_hand_secondary: None,
            two_hand_start: 0.0,
            two_hand_end: 1.0,
            two_hand_blend: 0.08,
            foot_cfg: AutoFootLockConfig::default(),
            detected_plants: Vec::new(),
            stitch_clip_a: 0,
            stitch_clip_b: 0,
            crossfade_cfg: CrossfadeConfig::default(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProductionUiAction {
    LoadAndRetargetExternal,
    AttachBuiltinProp(BuiltinPropKind),
    LoadExternalProp,
    RemoveProp(usize),
    BakeTwoHandGrip,
    DetectFootPlants,
    BakeFootPlants,
    StitchClips { a: usize, b: usize },
}

fn bone_selector_combo(
    ui: &mut egui::Ui,
    id_salt: &str,
    label: &str,
    selected: &mut Option<usize>,
    bone_names: &[String],
) -> bool {
    let mut changed = false;
    let current_text = selected
        .and_then(|i| bone_names.get(i).map(|n| format!("[{i}] {n}")))
        .unwrap_or_else(|| "(선택 없음)".to_string());

    ui.horizontal(|ui| {
        ui.label(label);
        let opening = !egui::ComboBox::is_open(ui.ctx(), ui.make_persistent_id(id_salt));
        egui::ComboBox::from_id_salt(id_salt)
            .selected_text(crate::lang::name_tail(&current_text, 22))
            .width(150.0)
            .show_ui(ui, |ui| {
                if ui.selectable_label(selected.is_none(), "(선택 없음)").clicked() {
                    *selected = None;
                    changed = true;
                }
                for (i, name) in bone_names.iter().enumerate() {
                    let row = ui.selectable_label(*selected == Some(i), format!("[{i}] {name}"));
                    if opening && *selected == Some(i) {
                        row.scroll_to_me(Some(egui::Align::Center));
                    }
                    if row.clicked() {
                        *selected = Some(i);
                        changed = true;
                    }
                }
            });
    });
    changed
}

/// Lives in File > Import: it is used when bringing a motion in, not while editing.
pub fn draw_retarget_settings(
    ui: &mut egui::Ui,
    state: &mut ProductionUiState,
    has_model: bool,
    bone_names: &[String],
) -> Option<ProductionUiAction> {
    let mut action = None;
    ui.checkbox(
        &mut state.retarget_cfg.scale_root_translation,
        t("루트 이동 거리 맞추기", "Scale Root Translation"),
    )
    .on_hover_text("골반 높이 비율에 맞춰 루트 이동 거리를 자동 스케일합니다.");
    ui.checkbox(
        &mut state.retarget_cfg.preserve_target_bone_lengths,
        t("대상 뼈 길이 지키기", "Preserve Target Bone Lengths"),
    )
    .on_hover_text("루트 외 본의 타겟 뼈 길이를 유지해 체형 왜곡을 방지합니다.");
    ui.checkbox(&mut state.retarget_cfg.flat_feet, t("발바닥 바닥에 붙이기", "Flat Feet"))
        .on_hover_text("굽 높은 신발로 만든 원본처럼 발뒤꿈치를 든 채 서 있는 동작을, 발바닥이 바닥에 붙게 옮깁니다.");

    ui.horizontal(|ui| {
        let mut manual_scale = state.retarget_cfg.root_scale_override.is_some();
        if ui
            .checkbox(&mut manual_scale, t("루트 이동 배율 직접 지정", "Root scale"))
            .on_hover_text("루트 이동 스케일 배율을 수동으로 지정합니다.")
            .changed()
        {
            state.retarget_cfg.root_scale_override = if manual_scale {
                Some(1.0)
            } else {
                None
            };
        }
        if let Some(scale) = &mut state.retarget_cfg.root_scale_override {
            num_box(
                ui,
                "x",
                egui::DragValue::new(scale)
                    .speed(0.02)
                    .range(0.05..=5.0),
                "",
            );
        }
    });

    if ui
        .add_enabled(
            has_model,
            egui::Button::new(t("FBX / GLB 불러와 맞추기...", "Load & Retarget FBX / GLB...")),
        )
        .on_hover_text(
            "외부 FBX/GLB 애니메이션을 불러와 현재 캐릭터 스켈레톤에 자동 매핑·리타게팅합니다.",
        )
        .on_disabled_hover_text("먼저 타겟 캐릭터 모델을 불러오세요.")
        .clicked()
    {
        action = Some(ProductionUiAction::LoadAndRetargetExternal);
    }

    if !state.last_mapping.is_empty() {
        ui.add_space(4.0);
        egui::CollapsingHeader::new(format!(
            "마지막 매핑 결과 ({}개 본)",
            state.last_mapping.len()
        ))
        .id_salt("prod_retarget_map_list")
        .default_open(false)
        .show(ui, |ui| {
            egui::ScrollArea::vertical()
                .id_salt("prod_retarget_map_scroll")
                .max_height(130.0)
                .show(ui, |ui| {
                    for entry in &state.last_mapping {
                        let dst_name = bone_names
                            .get(entry.dst_bone)
                            .map(|s| s.as_str())
                            .unwrap_or("?");
                        ui.small(format!(
                            "{} -> [{}] {}",
                            entry.role_label, entry.dst_bone, dst_name
                        ));
                    }
                });
        });
    }
    action
}

#[allow(clippy::too_many_arguments)]
pub fn draw_production_panel(
    ui: &mut egui::Ui,
    state: &mut ProductionUiState,
    attached_props: &mut [AttachedProp],
    hidden: &[Feature],
    has_model: bool,
    has_stack: bool,
    bone_names: &[String],
    clip_names: &[String],
    range_note: &str,
) -> Option<ProductionUiAction> {
    let mut action: Option<ProductionUiAction> = None;

    // 3D Prop Attachment & Two-Hand Grip Lock
    if !hidden.contains(&Feature::PropGrip) {
        egui::CollapsingHeader::new(t("무기·소품과 양손 잡기", "3D Prop & 2-Hand Grip"))
            .id_salt("prod_prop_grip")
            .default_open(true)
            .show(ui, |ui| {
                bone_selector_combo(
                    ui,
                    "prod_prop_socket_bone",
                    t("붙일 본", "Attach to"),
                    &mut state.prop_socket_bone,
                    bone_names,
                );

                ui.horizontal_wrapped(|ui| {
                    for (kind, name, hint) in [
                        (BuiltinPropKind::Sword, t("+ 검", "+ Sword"), "기본 한손검을 위에서 고른 본에 추가합니다."),
                        (BuiltinPropKind::GreatSword, t("+ 대검", "+ Greatsword"), "기본 대검을 위에서 고른 본에 추가합니다."),
                        (BuiltinPropKind::Staff, t("+ 지팡이·창", "+ Staff"), "기본 지팡이/창을 위에서 고른 본에 추가합니다."),
                        (BuiltinPropKind::Shield, t("+ 방패", "+ Shield"), "기본 방패를 위에서 고른 본에 추가합니다."),
                        (BuiltinPropKind::Gun, t("+ 총", "+ Gun"), "기본 소총을 위에서 고른 본에 추가합니다."),
                    ] {
                        if ui
                            .add_enabled(has_model, egui::Button::new(name))
                            .on_hover_text(hint)
                            .on_disabled_hover_text(format!("{hint} 먼저 캐릭터 모델을 불러오세요."))
                            .clicked()
                        {
                            action = Some(ProductionUiAction::AttachBuiltinProp(kind));
                        }
                    }
                    if ui
                        .add_enabled(has_model, egui::Button::new(t("+ 파일에서...", "+ From File...")))
                        .on_hover_text("외부 GLB/FBX 파일을 무기·소품으로 추가합니다.")
                        .on_disabled_hover_text("외부 GLB/FBX 파일을 무기·소품으로 추가합니다. 먼저 캐릭터 모델을 불러오세요.")
                        .clicked()
                    {
                        action = Some(ProductionUiAction::LoadExternalProp);
                    }
                });

                for (i, prop) in attached_props.iter_mut().enumerate() {
                    ui.separator();
                    ui.push_id(("prod_prop", i), |ui| {
                        ui.horizontal(|ui| {
                            ui.strong(format!("{}. {}", i + 1, prop.name));
                            ui.checkbox(&mut prop.visible, t("보이기", "Visible"))
                                .on_hover_text("뷰포트와 캡처에서 이 소품을 보이거나 숨깁니다.");
                            if ui.small_button(t("빼기", "Remove")).on_hover_text("이 소품만 제거합니다.").clicked() {
                                action = Some(ProductionUiAction::RemoveProp(i));
                            }
                        });
                        let mut socket = Some(prop.socket_bone);
                        bone_selector_combo(ui, "prod_prop_bone", t("붙은 본", "Bone"), &mut socket, bone_names);
                        prop.socket_bone = socket.unwrap_or(prop.socket_bone);
                        ui.horizontal(|ui| {
                            ui.label(t("위치", "Pos"));
                            num_box(
                                ui,
                                "X:",
                                egui::DragValue::new(&mut prop.local_offset.translation.x)
                                    .speed(0.005),
                                "",
                            );
                            num_box(
                                ui,
                                "Y:",
                                egui::DragValue::new(&mut prop.local_offset.translation.y)
                                    .speed(0.005),
                                "",
                            );
                            num_box(
                                ui,
                                "Z:",
                                egui::DragValue::new(&mut prop.local_offset.translation.z)
                                    .speed(0.005),
                                "",
                            );
                        });
                        let rot_id = egui::Id::unique(("prop rotation", i));
                        let mut deg = euler_deg(ui, rot_id, prop.local_offset.rotation);
                        let mut rot_changed = false;
                        ui.horizontal(|ui| {
                            ui.label(t("회전", "Rot"));
                            rot_changed |= num_box(
                                ui,
                                "X:",
                                egui::DragValue::new(&mut deg[0])
                                    .speed(1.0),
                                "°",
                            )
                            .changed();
                            rot_changed |= num_box(
                                ui,
                                "Y:",
                                egui::DragValue::new(&mut deg[1])
                                    .speed(1.0),
                                "°",
                            )
                            .changed();
                            rot_changed |= num_box(
                                ui,
                                "Z:",
                                egui::DragValue::new(&mut deg[2])
                                    .speed(1.0),
                                "°",
                            )
                            .changed();
                        });
                        if rot_changed {
                            prop.local_offset.rotation = keep_euler(ui, rot_id, deg);
                        }
                        let mut uni_scale = prop.local_offset.scale.x;
                        ui.horizontal(|ui| {
                            ui.label(t("크기", "Scale"));
                            if ui
                                .add(
                                    egui::DragValue::new(&mut uni_scale)
                                        .speed(0.01)
                                        .range(0.05..=5.0),
                                )
                                .changed()
                            {
                                prop.local_offset.scale = Vec3::splat(uni_scale);
                            }
                        });
                        ui.horizontal(|ui| {
                            ui.label(t("잡는 자리", "Grip"));
                            num_box(
                                ui,
                                "X:",
                                egui::DragValue::new(&mut prop.grip_local_pos.x)
                                    .speed(0.005),
                                "",
                            );
                            num_box(
                                ui,
                                "Y:",
                                egui::DragValue::new(&mut prop.grip_local_pos.y)
                                    .speed(0.005),
                                "",
                            );
                            num_box(
                                ui,
                                "Z:",
                                egui::DragValue::new(&mut prop.grip_local_pos.z)
                                    .speed(0.005),
                                "",
                            );
                        })
                        .response
                        .on_hover_text("보조 손이 잡을 소품 로컬 그립 좌표");
                    });
                }

                ui.add_space(6.0);
                ui.strong(t("양손으로 잡기", "Two-Hand Grip"));
                bone_selector_combo(
                    ui,
                    "prod_two_hand_primary",
                    t("주 손", "Primary hand"),
                    &mut state.two_hand_primary,
                    bone_names,
                );
                bone_selector_combo(
                    ui,
                    "prod_two_hand_secondary",
                    t("보조 손", "Secondary hand"),
                    &mut state.two_hand_secondary,
                    bone_names,
                );
                ui.small(range_note)
                    .on_hover_text("타임라인의 작업 구간 동안만 잡습니다. 작업 구간을 끄면 클립 전체에 적용됩니다.");
                num_box(
                    ui,
                    t("양끝 이음", "Blend"),
                    egui::DragValue::new(&mut state.two_hand_blend)
                        .speed(0.01)
                        .range(0.0..=1.0),
                    "s",
                )
                .on_hover_text("양손 고정 구간 양끝의 블렌드 시간(초)");
                let can_bake_two_hand = has_model
                    && has_stack
                    && state.two_hand_primary.is_some()
                    && state.two_hand_secondary.is_some();
                if ui
                    .add_enabled(can_bake_two_hand, egui::Button::new(t("양손 잡기 굳히기", "Bake 2-Hand Grip")))
                    .on_hover_text(
                        "적용 구간 동안 보조 손이 주 손(또는 무기 그립)을 따라가도록 2-Bone IK를 베이크합니다.",
                    )
                    .on_disabled_hover_text("모델, 활성 클립, 그리고 양손 본을 선택하세요.")
                    .clicked()
                {
                    action = Some(ProductionUiAction::BakeTwoHandGrip);
                }
            });
        ui.separator();
    }

    // Auto Foot-Lock
    if !hidden.contains(&Feature::FootLock) {
        egui::CollapsingHeader::new(t("자동 발 붙이기", "Auto Foot-Lock"))
            .id_salt("prod_foot_lock")
            .default_open(true)
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(t("바닥 높이", "Floor Y"));
                    num_box(
                        ui,
                        "",
                        egui::DragValue::new(&mut state.foot_cfg.floor_y)
                            .speed(0.01),
                        "m",
                    );
                    ui.label(t("닿았다고 볼 높이", "Height"));
                    num_box(
                        ui,
                        "",
                        egui::DragValue::new(&mut state.foot_cfg.height_threshold)
                            .speed(0.005)
                            .range(0.005..=0.5),
                        "m",
                    )
                    .on_hover_text("지면 접촉으로 판정할 발 높이 임계값");
                });
                ui.horizontal_wrapped(|ui| {
                    ui.label(t("멈췄다고 볼 속도", "Speed"));
                    num_box(
                        ui,
                        "",
                        egui::DragValue::new(&mut state.foot_cfg.speed_threshold)
                            .speed(0.01)
                            .range(0.01..=2.0),
                        "m/s",
                    )
                    .on_hover_text("발이 정지했다고 판정할 최대 수평 속도");
                    ui.label(t("최소 길이", "Min dur"));
                    num_box(
                        ui,
                        "",
                        egui::DragValue::new(&mut state.foot_cfg.min_duration)
                            .speed(0.01)
                            .range(0.01..=1.0),
                        "s",
                    );
                });
                ui.horizontal(|ui| {
                    ui.label(t("양끝 이음", "Blend"));
                    num_box(
                        ui,
                        "",
                        egui::DragValue::new(&mut state.foot_cfg.blend_time)
                            .speed(0.005)
                            .range(0.0..=0.5),
                        "s",
                    );
                });

                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add_enabled(has_model && has_stack, egui::Button::new(t("닿는 구간 찾기", "Detect Plants")))
                        .on_hover_text("활성 클립에서 발이 지면에 닿아 고정되어야 할 구간을 자동 탐지합니다.")
                        .on_disabled_hover_text("모델과 활성 클립이 필요합니다.")
                        .clicked()
                    {
                        action = Some(ProductionUiAction::DetectFootPlants);
                    }
                    let any_enabled = state.detected_plants.iter().any(|p| p.enabled);
                    if ui
                        .add_enabled(
                            has_model && has_stack && any_enabled,
                            egui::Button::new(t("발 붙이기 굳히기", "Bake Foot-Lock")),
                        )
                        .on_hover_text("체크된 접지 구간에 발 IK 고정을 일괄 베이크해 발 미끄러짐을 제거합니다.")
                        .on_disabled_hover_text("먼저 접지 구간을 탐지하고 하나 이상 체크하세요.")
                        .clicked()
                    {
                        action = Some(ProductionUiAction::BakeFootPlants);
                    }
                });

                if !state.detected_plants.is_empty() {
                    ui.add_space(4.0);
                    ui.small(format!("탐지된 접지 구간: {}건", state.detected_plants.len()));
                    egui::ScrollArea::vertical()
                        .id_salt("prod_foot_plants_scroll")
                        .max_height(130.0)
                        .show(ui, |ui| {
                            for (idx, plant) in state.detected_plants.iter_mut().enumerate() {
                                ui.push_id(idx, |ui| {
                                    ui.horizontal(|ui| {
                                        ui.checkbox(&mut plant.enabled, "");
                                        ui.label(format!(
                                            "{}: {:.2}s ~ {:.2}s",
                                            plant.bone_name, plant.start_time, plant.end_time
                                        ));
                                    });
                                });
                            }
                        });
                }
            });
        ui.separator();
    }

    // Clip Crossfade Stitch
    if !hidden.contains(&Feature::ClipStitch) {
        egui::CollapsingHeader::new(t("클립 잇기", "Clip Stitch"))
            .id_salt("prod_clip_stitch")
            .default_open(true)
            .show(ui, |ui| {
                if !clip_names.is_empty() {
                    if state.stitch_clip_a >= clip_names.len() {
                        state.stitch_clip_a = 0;
                    }
                    if state.stitch_clip_b >= clip_names.len() {
                        state.stitch_clip_b = clip_names.len() - 1;
                    }
                }

                let label_a = clip_names
                    .get(state.stitch_clip_a)
                    .cloned()
                    .unwrap_or_else(|| "(클립 없음)".to_string());
                let label_b = clip_names
                    .get(state.stitch_clip_b)
                    .cloned()
                    .unwrap_or_else(|| "(클립 없음)".to_string());

                ui.horizontal(|ui| {
                    ui.label(t("앞 클립", "Clip A"));
                    egui::ComboBox::from_id_salt("prod_stitch_clip_a")
                        .selected_text(crate::lang::name_tail(&label_a, 22))
                        .width(160.0)
                        .show_ui(ui, |ui| {
                            for (i, name) in clip_names.iter().enumerate() {
                                ui.selectable_value(&mut state.stitch_clip_a, i, format!("[{i}] {name}"));
                            }
                        });
                });
                ui.horizontal(|ui| {
                    ui.label(t("뒤 클립", "Clip B"));
                    egui::ComboBox::from_id_salt("prod_stitch_clip_b")
                        .selected_text(crate::lang::name_tail(&label_b, 22))
                        .width(160.0)
                        .show_ui(ui, |ui| {
                            for (i, name) in clip_names.iter().enumerate() {
                                ui.selectable_value(&mut state.stitch_clip_b, i, format!("[{i}] {name}"));
                            }
                        });
                });

                ui.horizontal(|ui| {
                    ui.label(t("겹치는 길이", "Crossfade"));
                    num_box(
                        ui,
                        "",
                        egui::DragValue::new(&mut state.crossfade_cfg.crossfade_sec)
                            .speed(0.01)
                            .range(0.02..=2.0),
                        "s",
                    )
                    .on_hover_text("두 클립이 겹치며 부드럽게 전환되는 시간(초)");
                });
                ui.horizontal_wrapped(|ui| {
                    ui.checkbox(&mut state.crossfade_cfg.align_root_xz, t("위치 맞추기", "Align Root XZ"))
                        .on_hover_text("Clip B의 시작 수평 위치를 Clip A의 끝 위치에 맞춥니다.");
                    ui.checkbox(&mut state.crossfade_cfg.align_root_yaw, t("방향 맞추기", "Align Root Yaw"))
                        .on_hover_text("Clip B의 시작 방향(Yaw)을 Clip A의 끝 방향에 맞춥니다.");
                });

                let can_stitch = has_model
                    && !clip_names.is_empty()
                    && state.stitch_clip_a < clip_names.len()
                    && state.stitch_clip_b < clip_names.len();
                if ui
                    .add_enabled(can_stitch, egui::Button::new(t("이어서 새 클립 만들기", "Stitch Clips (A → B)")))
                    .on_hover_text("Clip A 끝에 Clip B를 크로스페이드로 이어 새 클립을 생성합니다.")
                    .on_disabled_hover_text("연결할 클립이 최소 1개 이상 필요합니다.")
                    .clicked()
                {
                    action = Some(ProductionUiAction::StitchClips {
                        a: state.stitch_clip_a,
                        b: state.stitch_clip_b,
                    });
                }
            });
        ui.separator();
    }

    action
}
