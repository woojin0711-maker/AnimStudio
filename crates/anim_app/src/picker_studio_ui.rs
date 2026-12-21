//! Interactive 2D Character Body Picker + Finger Grip Studio + Spline Chain Poser + Global Pose Library UI.

use anim_core::motion_ops::bone_for_role;
use anim_core::{
    apply_chain_curve, apply_finger_grip, blend_pose_asset, collect_subtree_bones,
    FingerGripParams, GlobalPoseEntry, GlobalPoseStore, HandSide, Skeleton, Transform,
};
use eframe::egui;

use crate::lang::{grid_slider, t};

pub struct PickerStudioUiState {
    pub hand_side: HandSide,
    pub grip: FingerGripParams,
    pub chain_pitch: f32,
    pub chain_yaw: f32,
    pub chain_s_curve: f32,
    pub chain_phase: f32,
    pub global_store: GlobalPoseStore,
    pub new_global_name: String,
    pub new_global_tag: String,
    pub global_search: String,
    pub active_blend: Option<(usize, f32, Vec<Transform>)>,
}

impl Default for PickerStudioUiState {
    fn default() -> Self {
        Self {
            hand_side: HandSide::Right,
            grip: FingerGripParams::relaxed(),
            chain_pitch: 0.0,
            chain_yaw: 0.0,
            chain_s_curve: 0.0,
            chain_phase: 0.0,
            global_store: GlobalPoseStore::load_default(),
            new_global_name: "Hero_Pose_1".into(),
            new_global_tag: "combat".into(),
            global_search: String::new(),
            active_blend: None,
        }
    }
}

pub struct PickerStudioResult {
    pub select_bone: Option<(usize, bool)>, // (bone_idx, additive_shift)
    pub pose_changed: bool,
    pub changed_bones: Vec<usize>,
    pub undo_label: Option<&'static str>,
    pub status_msg: Option<String>,
}

impl Default for PickerStudioResult {
    fn default() -> Self {
        Self {
            select_bone: None,
            pose_changed: false,
            changed_bones: Vec::new(),
            undo_label: None,
            status_msg: None,
        }
    }
}

/// 2D normalized picker coordinates `(role, label, nx, ny)` on a `[0..1, 0..1]` mannequin silhouette.
const PICKER_SLOTS: &[(&str, &str, f32, f32)] = &[
    ("Head", "머리", 0.50, 0.10),
    ("Neck", "목", 0.50, 0.19),
    ("UpperChest", "상흉", 0.50, 0.27),
    ("Chest", "가슴", 0.50, 0.35),
    ("Spine", "허리", 0.50, 0.43),
    ("Hips", "골반", 0.50, 0.52),
    ("Shoulder_L", "L쇄", 0.63, 0.24),
    ("UpperArm_L", "L팔", 0.74, 0.30),
    ("LowerArm_L", "L팔꿈", 0.82, 0.42),
    ("Hand_L", "L손", 0.88, 0.54),
    ("Shoulder_R", "R쇄", 0.37, 0.24),
    ("UpperArm_R", "R팔", 0.26, 0.30),
    ("LowerArm_R", "R팔꿈", 0.18, 0.42),
    ("Hand_R", "R손", 0.12, 0.54),
    ("UpperLeg_L", "L허벅", 0.60, 0.62),
    ("LowerLeg_L", "L무릎", 0.62, 0.77),
    ("Foot_L", "L발", 0.63, 0.91),
    ("UpperLeg_R", "R허벅", 0.40, 0.62),
    ("LowerLeg_R", "R무릎", 0.38, 0.77),
    ("Foot_R", "R발", 0.37, 0.91),
];

#[cfg(test)]
mod picker_tests {
    use super::*;
    use glam::{Mat4, Quat, Vec3};

    fn rig(chains: &[&str]) -> Skeleton {
        let mut skeleton = Skeleton::default();
        for chain in chains {
            let mut parent = (!skeleton.bones.is_empty()).then_some(0);
            for name in chain.split_whitespace() {
                skeleton.bones.push(anim_core::Bone {
                    name: name.into(),
                    parent,
                    rest_local: Transform::new(-Vec3::Y, Quat::IDENTITY, Vec3::ONE),
                    inverse_bind: Mat4::IDENTITY,
                });
                parent = Some(skeleton.bones.len() - 1);
            }
        }
        skeleton
    }

    #[test]
    fn quadruped_uses_bone_list() {
        let dog = rig(&[
            "pelvis spine_01 spine_02 neck head",
            "leg_front_l_01 leg_front_l_02 leg_front_l_03",
            "leg_front_r_01 leg_front_r_02 leg_front_r_03",
            "leg_back_l_01 leg_back_l_02 leg_back_l_03",
            "leg_back_r_01 leg_back_r_02 leg_back_r_03",
        ]);
        assert!(anim_core::read_body(&dog).four_legged);
        assert!(!PickerStudioUiState::has_body(&dog));
    }

    #[test]
    fn humanoid_picker_requires_all_four_limbs() {
        let chains = ["pelvis spine_01 neck head", "hand_l", "upperarm_r", "foot_l", "calf_r"];
        assert!(PickerStudioUiState::has_body(&rig(&chains)));
        for missing in 1..chains.len() {
            let mut partial = chains.to_vec();
            partial.remove(missing);
            assert!(!PickerStudioUiState::has_body(&rig(&partial)));
        }
    }
}

impl PickerStudioUiState {
    pub fn draw_body_picker(
        &mut self,
        ui: &mut egui::Ui,
        skeleton: &Skeleton,
        selected_bone: Option<usize>,
        selected_bones: &[usize],
        res: &mut PickerStudioResult,
    ) {
        ui.collapsing(t("부위 그림으로 고르기", "Body Picker"), |ui| {
            self.draw_canvas(ui, skeleton, selected_bone, selected_bones, res);
        })
        .header_response
        .on_hover_text("화면에서 가려져 클릭하기 어려운 부위도 사람 그림에서 바로 눌러 고릅니다.");
    }

    pub fn has_body(skeleton: &Skeleton) -> bool {
        let body = anim_core::read_body(skeleton);
        if body.four_legged {
            return false;
        }
        [
            ["UpperArm_L", "LowerArm_L", "Hand_L"],
            ["UpperArm_R", "LowerArm_R", "Hand_R"],
            ["UpperLeg_L", "LowerLeg_L", "Foot_L"],
            ["UpperLeg_R", "LowerLeg_R", "Foot_R"],
        ]
        .iter()
        .all(|limb| limb.iter().any(|role| bone_for_role(skeleton, role).is_some()))
    }

    pub fn draw_canvas(
        &mut self,
        ui: &mut egui::Ui,
        skeleton: &Skeleton,
        selected_bone: Option<usize>,
        selected_bones: &[usize],
        res: &mut PickerStudioResult,
    ) {
        let (rect, resp) = ui.allocate_exact_size(
            egui::vec2(
                ui.available_width().clamp(160.0, 260.0),
                (ui.available_width() * 1.35).clamp(170.0, 340.0),
            ),
            egui::Sense::click(),
        );
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 4.0, egui::Color32::from_rgb(20, 23, 30));

        let pt = |nx: f32, ny: f32| egui::pos2(rect.min.x + nx * rect.width(), rect.min.y + ny * rect.height());
        let line_col = egui::Color32::from_rgb(56, 64, 80);
        for (a, b) in [
            ((0.50, 0.10), (0.50, 0.52)),
            ((0.50, 0.25), (0.88, 0.54)),
            ((0.50, 0.25), (0.12, 0.54)),
            ((0.50, 0.52), (0.63, 0.91)),
            ((0.50, 0.52), (0.37, 0.91)),
        ] {
            painter.line_segment([pt(a.0, a.1), pt(b.0, b.1)], egui::Stroke::new(2.0, line_col));
        }

        let click_pos = if resp.clicked() {
            resp.interact_pointer_pos()
        } else {
            None
        };
        let shift = ui.ctx().input(|i| i.modifiers.shift);
        let hover_pos = resp.hover_pos();

        for &(role, lbl, nx, ny) in PICKER_SLOTS {
            let Some(bi) = bone_for_role(skeleton, role) else {
                continue;
            };
            let c = pt(nx, ny);
            let is_sel = selected_bone == Some(bi) || selected_bones.contains(&bi);
            let is_hov = hover_pos.is_some_and(|hp| hp.distance(c) <= 9.0);
            let col = if is_sel {
                egui::Color32::from_rgb(255, 200, 50)
            } else if is_hov {
                egui::Color32::from_rgb(130, 225, 255)
            } else if role.ends_with("_L") {
                egui::Color32::from_rgb(80, 175, 250)
            } else if role.ends_with("_R") {
                egui::Color32::from_rgb(245, 115, 115)
            } else {
                egui::Color32::from_rgb(135, 220, 145)
            };
            painter.circle_filled(c, if is_sel || is_hov { 6.5 } else { 5.0 }, col);
            painter.circle_stroke(
                c,
                if is_sel || is_hov { 6.5 } else { 5.0 },
                egui::Stroke::new(1.0, egui::Color32::BLACK),
            );
            if is_hov {
                painter.text(
                    c + egui::vec2(8.0, -8.0),
                    egui::Align2::LEFT_BOTTOM,
                    format!(
                        "{} ({})",
                        if crate::lang::is_english() { role } else { lbl },
                        skeleton.bones[bi].name
                    ),
                    egui::FontId::proportional(10.5),
                    egui::Color32::WHITE,
                );
            }
            if click_pos.is_some_and(|cp| cp.distance(c) <= 9.5) {
                res.select_bone = Some((bi, shift));
            }
        }
        resp.on_hover_text(t("사람 그림에서 점을 눌러 원하는 본을 바로 고릅니다. Shift를 누른 채 클릭하면 여러 부위를 함께 고를 수 있습니다.", "Click a joint to select it. Shift adds another joint."));
    }

    pub fn draw_finger_grip(
        &mut self,
        ui: &mut egui::Ui,
        skeleton: &Skeleton,
        working_pose: &mut Vec<Transform>,
        res: &mut PickerStudioResult,
    ) {
        ui.collapsing(t("손 모양 (주먹 · 검 · 총)", "Hand Shapes"), |ui| {
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.hand_side, HandSide::Left, t("왼손", "L"))
                    .on_hover_text("왼손 손가락에만 적용합니다.");
                ui.selectable_value(&mut self.hand_side, HandSide::Right, t("오른손", "R"))
                    .on_hover_text("오른손 손가락에만 적용합니다.");
                ui.selectable_value(&mut self.hand_side, HandSide::Both, t("양손", "Both"))
                    .on_hover_text("왼손과 오른손 모두에 똑같이 적용합니다.");
            });
            let mut apply_now = false;
            ui.horizontal_wrapped(|ui| {
                for (lbl, tip, preset) in [
                    (t("주먹", "Fist"), "다섯 손가락을 꽉 쥔 주먹 모양으로 바꿉니다.", FingerGripParams::fist()),
                    (t("펼침", "Open"), "손가락을 활짝 편 모양으로 바꿉니다.", FingerGripParams::open()),
                    (t("편안함", "Relax"), "힘을 뺀 자연스러운 손 모양으로 바꿉니다.", FingerGripParams::relaxed()),
                    (t("검 쥐기", "Sword"), "칼이나 지팡이 자루를 쥐는 손 모양으로 바꿉니다.", FingerGripParams::sword_grip()),
                    (t("방아쇠", "Gun"), "검지를 방아쇠에 걸고 손잡이를 쥐는 모양으로 바꿉니다.", FingerGripParams::trigger_grip()),
                    (t("가리키기", "Point"), "검지만 펴고 나머지 손가락을 접은 모양으로 바꿉니다.", FingerGripParams::point()),
                    ("V", "검지와 중지만 펴서 브이 모양을 만듭니다.", FingerGripParams::peace()),
                ] {
                    if ui.small_button(lbl).on_hover_text(tip).clicked() {
                        self.grip = preset;
                        apply_now = true;
                    }
                }
            });
            let mut all_curl = (self.grip.index_curl + self.grip.middle_curl + self.grip.ring_curl + self.grip.pinky_curl) * 0.25;
            egui::Grid::new("finger_grip_grid")
                .num_columns(3)
                .spacing([6.0, 3.0])
                .show(ui, |ui| {
                    if grid_slider(
                        ui,
                        t("전체 굽힘", "Curl"),
                        &mut all_curl,
                        -0.2..=1.1,
                        egui::SliderClamping::Edits,
                        Some(2),
                        false,
                        "",
                        "검지부터 새끼손가락까지 한꺼번에 굽히거나 폅니다. 0이면 원래 손 모양, 1이면 주먹입니다.",
                    )
                    .changed()
                    {
                        self.grip.index_curl = all_curl;
                        self.grip.middle_curl = all_curl;
                        self.grip.ring_curl = all_curl;
                        self.grip.pinky_curl = all_curl;
                        apply_now = true;
                    }
                    if grid_slider(
                        ui,
                        t("엄지 굽힘", "Thumb"),
                        &mut self.grip.thumb_curl,
                        -0.2..=1.1,
                        egui::SliderClamping::Edits,
                        Some(2),
                        false,
                        "",
                        "엄지손가락만 따로 굽히거나 폅니다.",
                    )
                    .changed()
                    {
                        apply_now = true;
                    }
                    if grid_slider(
                        ui,
                        t("손가락 벌림", "Spread"),
                        &mut self.grip.spread,
                        -0.6..=1.0,
                        egui::SliderClamping::Edits,
                        Some(2),
                        false,
                        "",
                        "손가락 사이를 넓게 벌리거나 오므립니다.",
                    )
                    .changed()
                    {
                        apply_now = true;
                    }
                });
            if apply_now {
                let changed = apply_finger_grip(skeleton, working_pose, self.hand_side, &self.grip);
                if !changed.is_empty() {
                    res.pose_changed = true;
                    res.changed_bones = changed;
                    res.undo_label = Some("손 모양");
                } else {
                    res.status_msg = Some("손가락 본(thumb/index/middle/ring/pinky)을 찾지 못했습니다.".into());
                }
            }
        })
        .header_response
        .on_hover_text("주먹·검·총 같은 손 모양을 버튼 하나로 잡거나 슬라이더로 손가락을 굽히고 벌립니다.");
    }

    pub fn draw_chain_poser(
        &mut self,
        ui: &mut egui::Ui,
        skeleton: &Skeleton,
        working_pose: &mut Vec<Transform>,
        selected_bone: Option<usize>,
        selected_bones: &[usize],
        res: &mut PickerStudioResult,
    ) {
        ui.collapsing(t("등 · 꼬리 한꺼번에 굽히기", "Bend Spine · Tail Chain"), |ui| {
            let mut changed = false;
            egui::Grid::new("chain_poser_grid")
                .num_columns(3)
                .spacing([6.0, 3.0])
                .show(ui, |ui| {
                    changed |= grid_slider(
                        ui,
                        t("앞뒤 굽힘", "Bend"),
                        &mut self.chain_pitch,
                        -140.0..=140.0,
                        egui::SliderClamping::Edits,
                        Some(1),
                        false,
                        "°",
                        "고른 본과 아래 본들을 한꺼번에 C자 모양으로 앞뒤로 굽힙니다. 등이나 꼬리를 활처럼 휘게 할 때 씁니다.",
                    )
                    .changed();
                    changed |= grid_slider(
                        ui,
                        t("좌우 비틀기", "Turn"),
                        &mut self.chain_yaw,
                        -140.0..=140.0,
                        egui::SliderClamping::Edits,
                        Some(1),
                        false,
                        "°",
                        "고른 본과 아래 본들을 좌우로 고르게 비틉니다. 상체를 돌리거나 꼬리를 옆으로 흔들 때 씁니다.",
                    )
                    .changed();
                    changed |= grid_slider(
                        ui,
                        t("물결 굽힘", "Wave"),
                        &mut self.chain_s_curve,
                        -120.0..=120.0,
                        egui::SliderClamping::Edits,
                        Some(1),
                        false,
                        "°",
                        "꼬리·망토·촉수가 S자 물결처럼 구불구불 휘게 만듭니다.",
                    )
                    .changed();
                    changed |= grid_slider(
                        ui,
                        t("물결 위치", "Phase"),
                        &mut self.chain_phase,
                        0.0..=std::f32::consts::TAU,
                        egui::SliderClamping::Edits,
                        Some(2),
                        false,
                        "",
                        "물결이 뿌리에서 끝쪽으로 흘러가는 위치를 옮깁니다. 프레임마다 조금씩 밀면 꼬리가 흔들립니다.",
                    )
                    .changed();
                });
            if changed {
                let chain: Vec<usize> = if selected_bones.len() >= 2 {
                    selected_bones.to_vec()
                } else if let Some(b) = selected_bone {
                    collect_subtree_bones(skeleton, b)
                } else {
                    Vec::new()
                };
                if !chain.is_empty() {
                    let mod_bones = apply_chain_curve(
                        skeleton,
                        working_pose,
                        &chain,
                        self.chain_pitch,
                        self.chain_yaw,
                        self.chain_s_curve,
                        self.chain_phase,
                    );
                    res.pose_changed = true;
                    res.changed_bones = mod_bones;
                    res.undo_label = Some("등·꼬리 굽히기");
                }
            }
        })
        .header_response
        .on_hover_text("척추·꼬리·날개·망토처럼 이어진 본 여러 개를 슬라이더로 한 번에 부드럽게 굽힙니다.");
    }

    pub fn draw_global_poses_contents(
        &mut self,
        ui: &mut egui::Ui,
        skeleton: &Skeleton,
        working_pose: &mut Vec<Transform>,
        selected_bone: Option<usize>,
        res: &mut PickerStudioResult,
    ) {
        ui.strong(format!(
            "{} ({})",
            t("공용 포즈 (모든 프로젝트에서 함께 씀)", "Shared Poses (All Projects)"),
            self.global_store.entries.len()
        ));
        ui.horizontal(|ui| {
            ui.add(egui::TextEdit::singleline(&mut self.new_global_name).desired_width(95.0).hint_text("포즈 이름"))
                .on_hover_text("다른 프로젝트에서도 꺼내 쓸 포즈 이름입니다.");
            ui.add(egui::TextEdit::singleline(&mut self.new_global_tag).desired_width(60.0).hint_text("분류"))
                .on_hover_text("나중에 찾기 쉽게 분류(예: 전투, 대기)를 적어 둡니다.");
            if ui
                .small_button(t("공용 저장", "Save Shared"))
                .on_hover_text("지금 자세를 다른 프로젝트에서도 바로 불러올 수 있게 내 컴퓨터에 저장합니다.")
                .clicked()
            {
                let mut lib = anim_core::PoseLibrary::default();
                let name = if self.new_global_name.trim().is_empty() {
                    format!("GlobalPose_{}", self.global_store.entries.len() + 1)
                } else {
                    self.new_global_name.trim().to_string()
                };
                lib.capture_pose(name.clone(), skeleton, working_pose, selected_bone);
                if let Some(asset) = lib.poses.into_iter().next() {
                    let id = format!("gp_{}_{}", std::process::id(), self.global_store.entries.len() + 1);
                    self.global_store.entries.push(GlobalPoseEntry {
                        id,
                        tag: self.new_global_tag.trim().to_string(),
                        pose: asset,
                    });
                    let _ = self.global_store.save_default();
                    res.status_msg = Some(format!("공용 포즈 저장 완료: {name}"));
                }
            }
        });

        ui.add(egui::TextEdit::singleline(&mut self.global_search).desired_width(f32::INFINITY).hint_text(t("이름·분류 검색...", "Search name/tag...")))
            .on_hover_text("저장된 공용 포즈를 이름이나 분류로 골라 봅니다.");
        let q = self.global_search.trim().to_ascii_lowercase();
        let mut remove_idx = None;
        for ei in 0..self.global_store.entries.len() {
            let entry = &self.global_store.entries[ei];
            if !q.is_empty()
                && !entry.pose.name.to_ascii_lowercase().contains(&q)
                && !entry.tag.to_ascii_lowercase().contains(&q)
            {
                continue;
            }
            ui.horizontal(|ui| {
                ui.label(format!("{} [{}]", entry.pose.name, entry.tag));
                if ui
                    .small_button(t("적용", "Apply"))
                    .on_hover_text("이 포즈를 지금 프레임에 그대로 적용합니다.")
                    .clicked()
                {
                    let next = blend_pose_asset(skeleton, working_pose, &entry.pose, 1.0, None);
                    let mod_bones: Vec<usize> = working_pose
                        .iter()
                        .zip(&next)
                        .enumerate()
                        .filter_map(|(i, (a, b))| (a != b).then_some(i))
                        .collect();
                    *working_pose = next;
                    res.pose_changed = true;
                    res.changed_bones = mod_bones;
                    res.undo_label = Some("공용 포즈 적용");
                }
                if ui
                    .small_button("×")
                    .on_hover_text("이 포즈를 공용 보관함에서 지웁니다.")
                    .clicked()
                {
                    remove_idx = Some(ei);
                }
            });
            let mut alpha = self
                .active_blend
                .as_ref()
                .filter(|(i, _, _)| *i == ei)
                .map(|(_, a, _)| *a)
                .unwrap_or(0.0);
            let sl = ui
                .add(egui::Slider::new(&mut alpha, 0.0..=1.0).clamping(egui::SliderClamping::Edits).text(t("섞기", "Blend")))
                .on_hover_text("지금 자세에서 저장한 포즈 쪽으로 원하는 비율(0~1)만큼 자연스럽게 섞습니다. 본을 고르면 그 부위만 섞입니다.");
            if sl.drag_started() {
                self.active_blend = Some((ei, 0.0, working_pose.clone()));
            }
            if sl.changed() {
                if let Some((bi, a, base)) = &mut self.active_blend {
                    if *bi == ei {
                        *a = alpha;
                        let next = blend_pose_asset(skeleton, base, &entry.pose, alpha, selected_bone);
                        let mod_bones: Vec<usize> = base
                            .iter()
                            .zip(&next)
                            .enumerate()
                            .filter_map(|(i, (x, y))| (x != y).then_some(i))
                            .collect();
                        *working_pose = next;
                        res.pose_changed = true;
                        res.changed_bones = mod_bones;
                        res.undo_label = Some("공용 포즈 섞기");
                    }
                }
            }
            if sl.drag_stopped() {
                self.active_blend = None;
            }
        }
        if let Some(ri) = remove_idx {
            self.global_store.entries.remove(ri);
            let _ = self.global_store.save_default();
        }
    }
}
