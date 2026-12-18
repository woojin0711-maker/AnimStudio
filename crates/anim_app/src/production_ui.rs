use anim_core::motion_ops::{
    AttachedProp, AutoFootLockConfig, BoneMapEntry, BuiltinPropKind, CrossfadeConfig,
    DetectedFootPlant, RetargetConfig,
};
use eframe::egui;
use glam::{EulerRot, Quat, Vec3};

use crate::features::Feature;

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
        egui::ComboBox::from_id_salt(id_salt)
            .selected_text(current_text)
            .width(150.0)
            .show_ui(ui, |ui| {
                if ui.selectable_label(selected.is_none(), "(선택 없음)").clicked() {
                    *selected = None;
                    changed = true;
                }
                for (i, name) in bone_names.iter().enumerate() {
                    if ui
                        .selectable_label(*selected == Some(i), format!("[{i}] {name}"))
                        .clicked()
                    {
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
        "Scale Root Translation",
    )
    .on_hover_text("골반 높이 비율에 맞춰 루트 이동 거리를 자동 스케일합니다.");
    ui.checkbox(
        &mut state.retarget_cfg.preserve_target_bone_lengths,
        "Preserve Target Bone Lengths",
    )
    .on_hover_text("루트 외 본의 타겟 뼈 길이를 유지해 체형 왜곡을 방지합니다.");

    ui.horizontal(|ui| {
        let mut manual_scale = state.retarget_cfg.root_scale_override.is_some();
        if ui
            .checkbox(&mut manual_scale, "Root Scale:")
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
            ui.add(
                egui::DragValue::new(scale)
                    .speed(0.02)
                    .range(0.05..=5.0)
                    .prefix("x"),
            );
        }
    });

    if ui
        .add_enabled(
            has_model,
            egui::Button::new("Load & Retarget FBX / GLB..."),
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
    play_time: f64,
) -> Option<ProductionUiAction> {
    let mut action: Option<ProductionUiAction> = None;

    ui.heading("Studio Production Tools (제작 도구)");

    // 3D Prop Attachment & Two-Hand Grip Lock
    if !hidden.contains(&Feature::PropGrip) {
        egui::CollapsingHeader::new("3D Prop & 2-Hand Grip (무기 · 양손)")
            .id_salt("prod_prop_grip")
            .default_open(true)
            .show(ui, |ui| {
                bone_selector_combo(
                    ui,
                    "prod_prop_socket_bone",
                    "Attach To:",
                    &mut state.prop_socket_bone,
                    bone_names,
                );

                ui.horizontal_wrapped(|ui| {
                    for (kind, name, hint) in [
                        (BuiltinPropKind::Sword, "Sword", "기본 한손검을 Attach To 본에 추가합니다."),
                        (BuiltinPropKind::GreatSword, "GreatSword", "기본 대검을 Attach To 본에 추가합니다."),
                        (BuiltinPropKind::Staff, "Staff", "기본 지팡이/창을 Attach To 본에 추가합니다."),
                        (BuiltinPropKind::Shield, "Shield", "기본 방패를 Attach To 본에 추가합니다."),
                        (BuiltinPropKind::Gun, "Gun", "기본 소총을 Attach To 본에 추가합니다."),
                    ] {
                        if ui
                            .add_enabled(has_model, egui::Button::new(name))
                            .on_hover_text(hint)
                            .clicked()
                        {
                            action = Some(ProductionUiAction::AttachBuiltinProp(kind));
                        }
                    }
                    if ui
                        .add_enabled(has_model, egui::Button::new("Load Prop..."))
                        .on_hover_text("외부 GLB/FBX 파일을 무기·소품으로 추가합니다.")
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
                            ui.checkbox(&mut prop.visible, "Visible");
                            if ui.small_button("Remove").on_hover_text("이 소품만 제거합니다.").clicked() {
                                action = Some(ProductionUiAction::RemoveProp(i));
                            }
                        });
                        let mut socket = Some(prop.socket_bone);
                        bone_selector_combo(ui, "prod_prop_bone", "Bone:", &mut socket, bone_names);
                        prop.socket_bone = socket.unwrap_or(prop.socket_bone);
                        ui.horizontal(|ui| {
                            ui.label("Pos:");
                            ui.add(
                                egui::DragValue::new(&mut prop.local_offset.translation.x)
                                    .speed(0.005)
                                    .prefix("X:"),
                            );
                            ui.add(
                                egui::DragValue::new(&mut prop.local_offset.translation.y)
                                    .speed(0.005)
                                    .prefix("Y:"),
                            );
                            ui.add(
                                egui::DragValue::new(&mut prop.local_offset.translation.z)
                                    .speed(0.005)
                                    .prefix("Z:"),
                            );
                        });
                        let (rx, ry, rz) = prop.local_offset.rotation.to_euler(EulerRot::XYZ);
                        let mut deg = [rx.to_degrees(), ry.to_degrees(), rz.to_degrees()];
                        let mut rot_changed = false;
                        ui.horizontal(|ui| {
                            ui.label("Rot:");
                            rot_changed |= ui
                                .add(
                                    egui::DragValue::new(&mut deg[0])
                                        .speed(1.0)
                                        .prefix("X:")
                                        .suffix("°"),
                                )
                                .changed();
                            rot_changed |= ui
                                .add(
                                    egui::DragValue::new(&mut deg[1])
                                        .speed(1.0)
                                        .prefix("Y:")
                                        .suffix("°"),
                                )
                                .changed();
                            rot_changed |= ui
                                .add(
                                    egui::DragValue::new(&mut deg[2])
                                        .speed(1.0)
                                        .prefix("Z:")
                                        .suffix("°"),
                                )
                                .changed();
                        });
                        if rot_changed {
                            prop.local_offset.rotation = Quat::from_euler(
                                EulerRot::XYZ,
                                deg[0].to_radians(),
                                deg[1].to_radians(),
                                deg[2].to_radians(),
                            )
                            .normalize();
                        }
                        let mut uni_scale = prop.local_offset.scale.x;
                        ui.horizontal(|ui| {
                            ui.label("Scale:");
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
                            ui.label("Grip:");
                            ui.add(
                                egui::DragValue::new(&mut prop.grip_local_pos.x)
                                    .speed(0.005)
                                    .prefix("X:"),
                            );
                            ui.add(
                                egui::DragValue::new(&mut prop.grip_local_pos.y)
                                    .speed(0.005)
                                    .prefix("Y:"),
                            );
                            ui.add(
                                egui::DragValue::new(&mut prop.grip_local_pos.z)
                                    .speed(0.005)
                                    .prefix("Z:"),
                            );
                        })
                        .response
                        .on_hover_text("보조 손이 잡을 소품 로컬 그립 좌표");
                    });
                }

                ui.add_space(6.0);
                ui.label("Two-Hand Grip Lock (양손 그립 IK 고정):");
                bone_selector_combo(
                    ui,
                    "prod_two_hand_primary",
                    "Primary Hand:",
                    &mut state.two_hand_primary,
                    bone_names,
                );
                bone_selector_combo(
                    ui,
                    "prod_two_hand_secondary",
                    "Secondary Hand:",
                    &mut state.two_hand_secondary,
                    bone_names,
                );
                ui.horizontal(|ui| {
                    ui.add(
                        egui::DragValue::new(&mut state.two_hand_start)
                            .speed(0.02)
                            .range(0.0..=1000.0)
                            .prefix("S:")
                            .suffix("s"),
                    );
                    if ui
                        .small_button("←")
                        .on_hover_text("현재 재생 시간을 시작 시간(S)으로 입력합니다.")
                        .clicked()
                    {
                        state.two_hand_start = play_time;
                    }
                    ui.add(
                        egui::DragValue::new(&mut state.two_hand_end)
                            .speed(0.02)
                            .range(0.0..=1000.0)
                            .prefix("E:")
                            .suffix("s"),
                    );
                    if ui
                        .small_button("←")
                        .on_hover_text("현재 재생 시간을 끝 시간(E)으로 입력합니다.")
                        .clicked()
                    {
                        state.two_hand_end = play_time;
                    }
                    ui.add(
                        egui::DragValue::new(&mut state.two_hand_blend)
                            .speed(0.01)
                            .range(0.0..=1.0)
                            .prefix("B:")
                            .suffix("s"),
                    )
                    .on_hover_text("양손 고정 구간 양끝의 블렌드 시간(초)");
                });
                let can_bake_two_hand = has_model
                    && has_stack
                    && state.two_hand_primary.is_some()
                    && state.two_hand_secondary.is_some();
                if ui
                    .add_enabled(can_bake_two_hand, egui::Button::new("Bake 2-Hand Grip"))
                    .on_hover_text(
                        "[S, E] 구간 동안 보조 손이 주 손(또는 무기 그립)을 따라가도록 2-Bone IK를 베이크합니다.",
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
        egui::CollapsingHeader::new("Auto Foot-Lock (자동 발 고정)")
            .id_salt("prod_foot_lock")
            .default_open(true)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label("Floor Y:");
                    ui.add(
                        egui::DragValue::new(&mut state.foot_cfg.floor_y)
                            .speed(0.01)
                            .suffix("m"),
                    );
                    ui.label("Height:");
                    ui.add(
                        egui::DragValue::new(&mut state.foot_cfg.height_threshold)
                            .speed(0.005)
                            .range(0.005..=0.5)
                            .suffix("m"),
                    )
                    .on_hover_text("지면 접촉으로 판정할 발 높이 임계값");
                });
                ui.horizontal(|ui| {
                    ui.label("Speed:");
                    ui.add(
                        egui::DragValue::new(&mut state.foot_cfg.speed_threshold)
                            .speed(0.01)
                            .range(0.01..=2.0)
                            .suffix("m/s"),
                    )
                    .on_hover_text("발이 정지했다고 판정할 최대 수평 속도");
                    ui.label("Min Dur:");
                    ui.add(
                        egui::DragValue::new(&mut state.foot_cfg.min_duration)
                            .speed(0.01)
                            .range(0.01..=1.0)
                            .suffix("s"),
                    );
                });
                ui.horizontal(|ui| {
                    ui.label("Blend:");
                    ui.add(
                        egui::DragValue::new(&mut state.foot_cfg.blend_time)
                            .speed(0.005)
                            .range(0.0..=0.5)
                            .suffix("s"),
                    );
                });

                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add_enabled(has_model && has_stack, egui::Button::new("Detect Plants"))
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
                            egui::Button::new("Bake Foot-Lock"),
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
        egui::CollapsingHeader::new("Clip Crossfade Stitch (클립 연결)")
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
                    ui.label("Clip A:");
                    egui::ComboBox::from_id_salt("prod_stitch_clip_a")
                        .selected_text(label_a)
                        .width(160.0)
                        .show_ui(ui, |ui| {
                            for (i, name) in clip_names.iter().enumerate() {
                                ui.selectable_value(&mut state.stitch_clip_a, i, format!("[{i}] {name}"));
                            }
                        });
                });
                ui.horizontal(|ui| {
                    ui.label("Clip B:");
                    egui::ComboBox::from_id_salt("prod_stitch_clip_b")
                        .selected_text(label_b)
                        .width(160.0)
                        .show_ui(ui, |ui| {
                            for (i, name) in clip_names.iter().enumerate() {
                                ui.selectable_value(&mut state.stitch_clip_b, i, format!("[{i}] {name}"));
                            }
                        });
                });

                ui.horizontal(|ui| {
                    ui.label("Crossfade:");
                    ui.add(
                        egui::DragValue::new(&mut state.crossfade_cfg.crossfade_sec)
                            .speed(0.01)
                            .range(0.02..=2.0)
                            .suffix("s"),
                    )
                    .on_hover_text("두 클립이 겹치며 부드럽게 전환되는 시간(초)");
                });
                ui.horizontal_wrapped(|ui| {
                    ui.checkbox(&mut state.crossfade_cfg.align_root_xz, "Align Root XZ")
                        .on_hover_text("Clip B의 시작 수평 위치를 Clip A의 끝 위치에 맞춥니다.");
                    ui.checkbox(&mut state.crossfade_cfg.align_root_yaw, "Align Root Yaw")
                        .on_hover_text("Clip B의 시작 방향(Yaw)을 Clip A의 끝 방향에 맞춥니다.");
                });

                let can_stitch = has_model
                    && !clip_names.is_empty()
                    && state.stitch_clip_a < clip_names.len()
                    && state.stitch_clip_b < clip_names.len();
                if ui
                    .add_enabled(can_stitch, egui::Button::new("Stitch Clips (A -> B)"))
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
