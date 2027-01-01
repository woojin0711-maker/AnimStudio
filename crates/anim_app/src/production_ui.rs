use anim_core::motion_ops::{
    AttachedProp, AutoFootLockConfig, BoneMapEntry, BuiltinPropKind, CrossfadeConfig,
    DetectedFootPlant, RetargetConfig,
};
use eframe::egui;
use glam::Vec3;

use crate::features::Feature;
use crate::lang::{euler_deg, grid_slider, keep_euler, num_slider_opts, t};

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
    required: bool,
) -> bool {
    let mut changed = false;
    let current_text = selected
        .and_then(|i| bone_names.get(i).map(|n| format!("[{i}] {n}")))
        .unwrap_or_else(|| "(선택 없음)".to_string());

    ui.horizontal(|ui| {
        ui.label(label);
        let opening = !egui::ComboBox::is_open(ui.ctx(), ui.make_persistent_id(id_salt));
        crate::lang::sticky_combo(id_salt, crate::lang::name_tail(&current_text, 22), 150.0)
            .show_ui(ui, |ui| {
                if !required && ui.selectable_label(selected.is_none(), t("(선택 없음)", "(None)")).clicked() {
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
            })
            .response
            .on_hover_text(if required {
                t("소품이 따라 움직일 본을 고릅니다. 소품을 떼려면 빼기를 누르세요.", "Choose the bone the prop follows. Use Remove to detach it.")
            } else {
                t("목록에서 본을 고릅니다. 맨 위 '(선택 없음)'을 고르면 비웁니다. 목록은 다시 누르거나 Esc를 누를 때까지 열려 있습니다.", "Choose a bone or select None to clear it. Press Esc to close the list.")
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
    .on_hover_text("두 캐릭터의 다리 길이(골반 높이) 차이만큼 걸어간 거리를 늘이거나 줄입니다. 키가 다른 캐릭터에 옮겨도 발이 미끄러지지 않게 할 때 켭니다.");
    ui.checkbox(
        &mut state.retarget_cfg.preserve_target_bone_lengths,
        t("대상 뼈 길이 지키기", "Preserve Target Bone Lengths"),
    )
    .on_hover_text("지금 캐릭터의 뼈 길이를 그대로 지켜 팔다리가 늘어나거나 줄지 않게 합니다. 보통 켜 둡니다.");
    ui.checkbox(&mut state.retarget_cfg.flat_feet, t("발바닥 바닥에 붙이기", "Flat Feet"))
        .on_hover_text("굽 높은 신발로 만든 원본처럼 발뒤꿈치를 든 채 서 있는 동작을, 발바닥이 바닥에 붙게 옮깁니다.");

    ui.horizontal(|ui| {
        let mut manual_scale = state.retarget_cfg.root_scale_override.is_some();
        if ui
            .checkbox(&mut manual_scale, t("루트 이동 배율 직접 지정", "Root scale"))
            .on_hover_text("걸어간 거리를 몇 배로 할지 직접 정합니다. 자동으로 맞춘 거리가 어색할 때 켭니다.")
            .changed()
        {
            state.retarget_cfg.root_scale_override = if manual_scale {
                Some(1.0)
            } else {
                None
            };
        }
        if let Some(scale) = &mut state.retarget_cfg.root_scale_override {
            num_slider_opts(
                ui,
                "",
                scale,
                0.05..=5.0,
                egui::SliderClamping::Edits,
                Some(2),
                true,
                "x",
            )
            .on_hover_text("가져온 동작의 이동 거리를 몇 배로 늘이거나 줄일지 정합니다.");
        }
    });

    if ui
        .add_enabled(
            has_model,
            egui::Button::new(t("FBX / GLB 불러와 맞추기...", "Load & Retarget FBX / GLB...")),
        )
        .on_hover_text(
            "다른 캐릭터의 동작 파일(FBX/GLB)을 불러와 뼈 이름을 짝지어 지금 캐릭터에 맞춰 옮깁니다. 받은 동작을 내 캐릭터에 쓰고 싶을 때 씁니다.",
        )
        .on_disabled_hover_text("먼저 동작을 받을 캐릭터 모델을 불러오세요.")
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
        })
        .header_response
        .on_hover_text("가져온 동작의 뼈와 지금 캐릭터의 뼈를 어떻게 짝지었는지 보여 줍니다. 옮긴 동작이 이상할 때 빠진 짝을 찾아봅니다.");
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
                ui.small(t("쥐는 손이 바뀌는 시각은 검수의 동작 구간과 사건에서 정합니다.", "Set grip changes under Review → Intervals and events."))
                    .on_hover_text(t("여기서는 소품을 붙입니다. 동작을 잠그기 전에 전문가 모드에서 손을 바꿀 시간을 정하세요.", "Attach the prop here. Set grip windows in Expert before locking."));
                bone_selector_combo(
                    ui,
                    "prod_prop_socket_bone",
                    t("붙일 본", "Attach to"),
                    &mut state.prop_socket_bone,
                    bone_names, false,
                );

                ui.horizontal_wrapped(|ui| {
                    for (kind, name, hint) in [
                        (BuiltinPropKind::Sword, t("+ 검", "+ Sword"), "기본 한손검을 위에서 고른 본에 붙입니다. 무기를 든 동작을 볼 때 씁니다."),
                        (BuiltinPropKind::GreatSword, t("+ 대검", "+ Greatsword"), "기본 대검을 위에서 고른 본에 붙입니다."),
                        (BuiltinPropKind::Staff, t("+ 지팡이·창", "+ Staff"), "기본 지팡이·창을 위에서 고른 본에 붙입니다."),
                        (BuiltinPropKind::Shield, t("+ 방패", "+ Shield"), "기본 방패를 위에서 고른 본에 붙입니다."),
                        (BuiltinPropKind::Gun, t("+ 총", "+ Gun"), "기본 소총을 위에서 고른 본에 붙입니다."),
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
                        .on_hover_text("가지고 있는 GLB/FBX 모델 파일을 무기나 소품으로 붙입니다.")
                        .on_disabled_hover_text("가지고 있는 GLB/FBX 모델 파일을 무기나 소품으로 붙입니다. 먼저 캐릭터 모델을 불러오세요.")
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
                                .on_hover_text("화면과 저장하는 그림·영상에서 이 소품을 보이거나 숨깁니다.");
                            if ui.small_button(t("빼기", "Remove")).on_hover_text("이 소품만 뗍니다. 다른 소품은 그대로입니다.").clicked() {
                                action = Some(ProductionUiAction::RemoveProp(i));
                            }
                        });
                        let mut socket = Some(prop.socket_bone);
                        bone_selector_combo(ui, "prod_prop_bone", t("붙은 본", "Bone"), &mut socket, bone_names, true);
                        prop.socket_bone = socket.unwrap_or(prop.socket_bone);
                        let rot_id = egui::Id::unique(("prop rotation", i));
                        let mut deg = euler_deg(ui, rot_id, prop.local_offset.rotation);
                        let mut rot_changed = false;
                        let mut uni_scale = prop.local_offset.scale.x;
                        let mut scale_changed = false;
                        egui::Grid::new(("prop_trs_grid", i))
                            .num_columns(3)
                            .spacing([6.0, 3.0])
                            .show(ui, |ui| {
                                grid_slider(ui, t("위치 X", "Pos X"), &mut prop.local_offset.translation.x, -1.0..=1.0, egui::SliderClamping::Never, Some(3), false, "m", "붙인 본 기준으로 소품을 좌우로 옮깁니다.");
                                grid_slider(ui, t("위치 Y", "Pos Y"), &mut prop.local_offset.translation.y, -1.0..=1.0, egui::SliderClamping::Never, Some(3), false, "m", "붙인 본 기준으로 소품을 위아래로 옮깁니다.");
                                grid_slider(ui, t("위치 Z", "Pos Z"), &mut prop.local_offset.translation.z, -1.0..=1.0, egui::SliderClamping::Never, Some(3), false, "m", "붙인 본 기준으로 소품을 앞뒤로 옮깁니다.");
                                rot_changed |= grid_slider(ui, t("회전 X", "Rot X"), &mut deg[0], -180.0..=180.0, egui::SliderClamping::Never, Some(1), false, "°", "붙인 본을 기준으로 소품을 X축(옆으로 누운 축)으로 돌립니다.").changed();
                                rot_changed |= grid_slider(ui, t("회전 Y", "Rot Y"), &mut deg[1], -180.0..=180.0, egui::SliderClamping::Never, Some(1), false, "°", "붙인 본을 기준으로 소품을 Y축(위아래 축)으로 돌립니다.").changed();
                                rot_changed |= grid_slider(ui, t("회전 Z", "Rot Z"), &mut deg[2], -180.0..=180.0, egui::SliderClamping::Never, Some(1), false, "°", "붙인 본을 기준으로 소품을 Z축(앞뒤 축)으로 돌립니다.").changed();
                                scale_changed |= grid_slider(ui, t("크기", "Scale"), &mut uni_scale, 0.05..=5.0, egui::SliderClamping::Edits, Some(2), true, "x", "소품 전체 크기를 키우거나 줄입니다.").changed();
                                grid_slider(ui, t("잡는 자리 X", "Grip X"), &mut prop.grip_local_pos.x, -1.0..=1.0, egui::SliderClamping::Never, Some(3), false, "m", "양손으로 잡을 때 다른 손이 쥘 자루 위치를 좌우로 옮깁니다.");
                                grid_slider(ui, t("잡는 자리 Y", "Grip Y"), &mut prop.grip_local_pos.y, -1.0..=1.0, egui::SliderClamping::Never, Some(3), false, "m", "양손으로 잡을 때 다른 손이 쥘 자루 위치를 위아래로 옮깁니다.");
                                grid_slider(ui, t("잡는 자리 Z", "Grip Z"), &mut prop.grip_local_pos.z, -1.0..=1.0, egui::SliderClamping::Never, Some(3), false, "m", "양손으로 잡을 때 다른 손이 쥘 자루 위치를 앞뒤로 옮깁니다.");
                            });
                        if rot_changed {
                            prop.local_offset.rotation = keep_euler(ui, rot_id, deg);
                        }
                        if scale_changed {
                            prop.local_offset.scale = Vec3::splat(uni_scale);
                        }
                    });
                }

                ui.add_space(6.0);
                ui.strong(t("양손으로 잡기", "Two-Hand Grip"));
                bone_selector_combo(
                    ui,
                    "prod_two_hand_primary",
                    t("주 손", "Primary hand"),
                    &mut state.two_hand_primary,
                    bone_names, false,
                );
                bone_selector_combo(
                    ui,
                    "prod_two_hand_secondary",
                    t("보조 손", "Secondary hand"),
                    &mut state.two_hand_secondary,
                    bone_names, false,
                );
                ui.small(range_note)
                    .on_hover_text("타임라인의 작업 구간 동안만 잡습니다. 작업 구간을 끄면 클립 전체에 적용됩니다.");
                egui::Grid::new("two_hand_blend_grid")
                    .num_columns(3)
                    .spacing([6.0, 3.0])
                    .show(ui, |ui| {
                        grid_slider(
                            ui,
                            t("양끝 이음", "Blend"),
                            &mut state.two_hand_blend,
                            0.0..=1.0,
                            egui::SliderClamping::Edits,
                            Some(2),
                            false,
                            "s",
                            "양손으로 잡기 시작하고 놓을 때 갑자기 튀지 않게 부드럽게 이어 주는 시간입니다.",
                        );
                    });
                let can_bake_two_hand = has_model
                    && has_stack
                    && state.two_hand_primary.is_some()
                    && state.two_hand_secondary.is_some();
                if ui
                    .add_enabled(can_bake_two_hand, egui::Button::new(t("양손 잡기 굳히기", "Bake 2-Hand Grip")))
                    .on_hover_text(
                        "작업 구간 동안 보조 손이 주 손(무기가 있으면 무기 자루)을 계속 쥐고 따라가게 키를 찍습니다. 큰 칼이나 총을 두 손으로 드는 동작에 씁니다.",
                    )
                    .on_disabled_hover_text("모델과 클립을 열고, 위에서 주 손과 보조 손을 고르세요.")
                    .clicked()
                {
                    action = Some(ProductionUiAction::BakeTwoHandGrip);
                }
            })
            .header_response
            .on_hover_text("검, 방패, 총 같은 무기나 소품을 본에 붙이고 자리를 맞춥니다. 두 손으로 무기를 쥐는 동작도 만듭니다.");
        ui.separator();
    }

    // Auto Foot-Lock
    if !hidden.contains(&Feature::FootLock) {
        egui::CollapsingHeader::new(t("자동 발 붙이기", "Auto Foot-Lock"))
            .id_salt("prod_foot_lock")
            .default_open(false)
            .show(ui, |ui| {
                egui::Grid::new("foot_lock_grid")
                    .num_columns(3)
                    .spacing([6.0, 3.0])
                    .show(ui, |ui| {
                        grid_slider(ui, t("바닥 높이", "Floor Y"), &mut state.foot_cfg.floor_y, -1.0..=1.0, egui::SliderClamping::Never, Some(2), false, "m", "발이 닿는 바닥의 높이입니다.");
                        grid_slider(ui, t("닿았다고 볼 높이", "Height"), &mut state.foot_cfg.height_threshold, 0.005..=0.5, egui::SliderClamping::Edits, Some(3), true, "m", "발이 바닥에서 이 높이 안에 들어오면 땅에 닿은 것으로 봅니다.");
                        grid_slider(ui, t("멈췄다고 볼 속도", "Speed"), &mut state.foot_cfg.speed_threshold, 0.01..=2.0, egui::SliderClamping::Edits, Some(2), false, "m/s", "발이 이 속도보다 느리게 움직이면 땅을 딛고 서 있는 것으로 봅니다.");
                        grid_slider(ui, t("최소 길이", "Min dur"), &mut state.foot_cfg.min_duration, 0.01..=1.0, egui::SliderClamping::Edits, Some(2), false, "s", "이 시간보다 짧게 스친 구간은 발을 디딘 것으로 보지 않습니다.");
                        grid_slider(ui, t("양끝 이음", "Blend"), &mut state.foot_cfg.blend_time, 0.0..=0.5, egui::SliderClamping::Edits, Some(2), false, "s", "발 고정 구간 앞뒤를 원래 동작과 부드럽게 이어 주는 시간입니다.");
                    });
                ui.add_space(4.0);

                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add_enabled(has_model && has_stack, egui::Button::new(t("닿는 구간 찾기", "Detect Plants")))
                        .on_hover_text("동작에서 발이 땅을 딛고 서 있는 구간을 찾아 아래 목록에 보여 줍니다. 찾은 뒤 붙일 구간만 체크합니다.")
                        .on_disabled_hover_text("모델과 클립이 필요합니다.")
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
                        .on_hover_text("체크한 구간 동안 발을 바닥 그 자리에 붙여 키를 찍습니다. 걷거나 설 때 발이 미끄러지는 것을 없앨 때 씁니다.")
                        .on_disabled_hover_text("먼저 '닿는 구간 찾기'를 누르고 하나 이상 체크하세요.")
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
                                        ui.checkbox(&mut plant.enabled, "")
                                            .on_hover_text("체크한 구간만 '발 붙이기 굳히기'에서 발을 바닥에 붙입니다.");
                                        ui.label(format!(
                                            "{}: {:.2}s ~ {:.2}s",
                                            plant.bone_name, plant.start_time, plant.end_time
                                        ));
                                    });
                                });
                            }
                        });
                }
            })
            .header_response
            .on_hover_text("발이 땅을 딛는 구간을 찾아 그동안 발을 바닥에 붙입니다. 걸을 때 발이 미끄러지는 것을 없앨 때 씁니다.");
        ui.separator();
    }

    // Clip Crossfade Stitch
    if !hidden.contains(&Feature::ClipStitch) {
        egui::CollapsingHeader::new(t("클립 잇기", "Clip Stitch"))
            .id_salt("prod_clip_stitch")
            .default_open(false)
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
                    crate::lang::sticky_combo("prod_stitch_clip_a", crate::lang::name_tail(&label_a, 22), 160.0)
                        .show_ui(ui, |ui| {
                            for (i, name) in clip_names.iter().enumerate() {
                                ui.selectable_value(&mut state.stitch_clip_a, i, format!("[{i}] {name}"));
                            }
                        })
                        .response
                        .on_hover_text("먼저 재생될 앞 동작을 고릅니다. 목록은 다시 누르거나 Esc를 누를 때까지 열려 있습니다.");
                });
                ui.horizontal(|ui| {
                    ui.label(t("뒤 클립", "Clip B"));
                    crate::lang::sticky_combo("prod_stitch_clip_b", crate::lang::name_tail(&label_b, 22), 160.0)
                        .show_ui(ui, |ui| {
                            for (i, name) in clip_names.iter().enumerate() {
                                ui.selectable_value(&mut state.stitch_clip_b, i, format!("[{i}] {name}"));
                            }
                        })
                        .response
                        .on_hover_text("앞 동작 뒤에 이어 붙일 동작을 고릅니다. 목록은 다시 누르거나 Esc를 누를 때까지 열려 있습니다.");
                });

                egui::Grid::new("stitch_blend_grid")
                    .num_columns(3)
                    .spacing([6.0, 3.0])
                    .show(ui, |ui| {
                        grid_slider(
                            ui,
                            t("겹치는 길이", "Crossfade"),
                            &mut state.crossfade_cfg.crossfade_sec,
                            0.02..=2.0,
                            egui::SliderClamping::Edits,
                            Some(2),
                            false,
                            "s",
                            "앞 클립 끝과 뒤 클립 시작이 겹치며 부드럽게 바뀌는 시간입니다.",
                        );
                    });
                ui.horizontal_wrapped(|ui| {
                    ui.checkbox(&mut state.crossfade_cfg.align_root_xz, t("위치 맞추기", "Align Root XZ"))
                        .on_hover_text("뒤 동작이 앞 동작이 끝난 자리에서 시작하게 옮깁니다. 켜지 않으면 캐릭터가 처음 자리로 순간이동할 수 있습니다.");
                    ui.checkbox(&mut state.crossfade_cfg.align_root_yaw, t("방향 맞추기", "Align Root Yaw"))
                        .on_hover_text("뒤 동작이 앞 동작이 끝날 때 바라보던 방향에서 시작하게 돌립니다.");
                });

                let can_stitch = has_model
                    && !clip_names.is_empty()
                    && state.stitch_clip_a < clip_names.len()
                    && state.stitch_clip_b < clip_names.len();
                if ui
                    .add_enabled(can_stitch, egui::Button::new(t("이어서 새 클립 만들기", "Stitch Clips (A → B)")))
                    .on_hover_text("앞 동작 끝과 뒤 동작 처음을 조금 겹쳐 부드럽게 이은 새 동작을 만듭니다. 원래 두 동작은 그대로 남습니다.")
                    .on_disabled_hover_text("연결할 클립이 최소 1개 이상 필요합니다.")
                    .clicked()
                {
                    action = Some(ProductionUiAction::StitchClips {
                        a: state.stitch_clip_a,
                        b: state.stitch_clip_b,
                    });
                }
            })
            .header_response
            .on_hover_text("두 동작을 부드럽게 이어 새 동작 하나로 만듭니다. 공격 뒤 대기처럼 동작을 연결할 때 씁니다.");
        ui.separator();
    }

    action
}
