//! Interactive 2D Character Body Picker + Finger Grip Studio + Spline Chain Poser + Global Pose Library UI.

use anim_core::motion_ops::bone_for_role;
use anim_core::{
    apply_chain_curve, apply_finger_grip, blend_pose_asset, collect_subtree_bones,
    FingerGripParams, GlobalPoseEntry, GlobalPoseStore, HandSide, Skeleton, Transform,
};
use eframe::egui;

use crate::lang::t;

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

impl PickerStudioUiState {
    pub fn draw_panel(
        &mut self,
        ui: &mut egui::Ui,
        skeleton: &Skeleton,
        working_pose: &mut Vec<Transform>,
        selected_bone: Option<usize>,
        selected_bones: &[usize],
    ) -> PickerStudioResult {
        let mut res = PickerStudioResult::default();

        // 1. Interactive 2D Body Picker
        ui.collapsing(t("2D 캐릭터 피커 (원클릭 본 선택)", "2D Body Picker"), |ui| {
            let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width().clamp(160.0, 260.0), 170.0), egui::Sense::click());
            let painter = ui.painter_at(rect);
            painter.rect_filled(rect, 4.0, egui::Color32::from_rgb(20, 23, 30));

            let pt = |nx: f32, ny: f32| egui::pos2(rect.min.x + nx * rect.width(), rect.min.y + ny * rect.height());
            // Draw faint body guide lines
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

            let click_pos = if resp.clicked() { resp.interact_pointer_pos() } else { None };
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
                painter.circle_stroke(c, if is_sel || is_hov { 6.5 } else { 5.0 }, egui::Stroke::new(1.0, egui::Color32::BLACK));
                if is_hov {
                    painter.text(
                        c + egui::vec2(8.0, -8.0),
                        egui::Align2::LEFT_BOTTOM,
                        format!("{lbl} ({})", skeleton.bones[bi].name),
                        egui::FontId::proportional(10.5),
                        egui::Color32::WHITE,
                    );
                }
                if click_pos.is_some_and(|cp| cp.distance(c) <= 9.5) {
                    res.select_bone = Some((bi, shift));
                }
            }
            resp.on_hover_text("2D 인체 도식에서 점을 클릭해 해당 본을 바로 선택합니다. Shift+클릭으로 여러 본을 함께 선택할 수 있습니다.");
        })
        .header_response
        .on_hover_text("3D 뷰포트에서 가려진 본도 2D 인체 도식에서 한 번에 클릭해 선택합니다.");

        // 2. Finger Grip Studio
        ui.collapsing(t("손가락 그립 스튜디오 (주먹 · 검 · 총)", "Finger Grip Studio"), |ui| {
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.hand_side, HandSide::Left, t("왼손", "L"))
                    .on_hover_text("왼손 손가락에만 그립을 적용합니다.");
                ui.selectable_value(&mut self.hand_side, HandSide::Right, t("오른손", "R"))
                    .on_hover_text("오른손 손가락에만 그립을 적용합니다.");
                ui.selectable_value(&mut self.hand_side, HandSide::Both, t("양손", "Both"))
                    .on_hover_text("왼손과 오른손 모두에 같은 그립을 적용합니다.");
            });
            let mut apply_now = false;
            ui.horizontal_wrapped(|ui| {
                for (lbl, tip, preset) in [
                    (t("주먹", "Fist"), "다섯 손가락을 꽉 쥔 주먹 자세를 적용합니다.", FingerGripParams::fist()),
                    (t("펼침", "Open"), "손가락을 활짝 편 손바닥 자세를 적용합니다.", FingerGripParams::open()),
                    (t("편안함", "Relax"), "힘을 뺀 자연스러운 기본 손 모양을 적용합니다.", FingerGripParams::relaxed()),
                    (t("검 쥐기", "Sword"), "검·지팡이 자루를 쥐기에 알맞은 그립을 적용합니다.", FingerGripParams::sword_grip()),
                    (t("방아쇠", "Gun"), "검지를 방아쇠에 걸고 나머지 손가락으로 총손잡이를 쥡니다.", FingerGripParams::trigger_grip()),
                    (t("가리키기", "Point"), "검지만 펴고 나머지 손가락을 접어 가리키는 자세를 적용합니다.", FingerGripParams::point()),
                    ("V", "검지와 중지만 펴서 V(브이) 손 모양을 만듭니다.", FingerGripParams::peace()),
                ] {
                    if ui.small_button(lbl).on_hover_text(tip).clicked() {
                        self.grip = preset;
                        apply_now = true;
                    }
                }
            });
            let mut all_curl = (self.grip.index_curl + self.grip.middle_curl + self.grip.ring_curl + self.grip.pinky_curl) * 0.25;
            if ui
                .add(egui::Slider::new(&mut all_curl, -0.2..=1.1).text(t("전체 굽힘", "Curl")))
                .on_hover_text("검지~새끼손가락 전체를 한꺼번에 굽히거나(-0.2 뒤로 젖힘 ~ 1.1 꽉 쥠) 폅니다.")
                .changed()
            {
                self.grip.index_curl = all_curl;
                self.grip.middle_curl = all_curl;
                self.grip.ring_curl = all_curl;
                self.grip.pinky_curl = all_curl;
                apply_now = true;
            }
            if ui
                .add(egui::Slider::new(&mut self.grip.thumb_curl, -0.2..=1.1).text(t("엄지 굽힘", "Thumb")))
                .on_hover_text("엄지손가락의 굽힘 정도를 개별 조절합니다.")
                .changed()
            {
                apply_now = true;
            }
            if ui
                .add(egui::Slider::new(&mut self.grip.spread, -0.6..=1.0).text(t("손가락 벌림", "Spread")))
                .on_hover_text("손가락 사이를 넓게 벌리거나(+) 오므립니다(-).")
                .changed()
            {
                apply_now = true;
            }
            if apply_now {
                let changed = apply_finger_grip(skeleton, working_pose, self.hand_side, &self.grip);
                if !changed.is_empty() {
                    res.pose_changed = true;
                    res.changed_bones = changed;
                    res.undo_label = Some("손가락 그립");
                } else {
                    res.status_msg = Some("손가락 본(thumb/index/middle/ring/pinky)을 찾지 못했습니다.".into());
                }
            }
        })
        .header_response
        .on_hover_text("주먹·검·총 프리셋과 슬라이더로 손가락 본 전체를 빠르게 잡습니다.");

        // 3. Spline / Chain C-Curve, S-Curve, Wave Poser
        ui.collapsing(t("스플라인 체인 포저 (척추 · 꼬리 · 망토 웨이브)", "Spline Chain Poser (C/S-Curve · Wave)"), |ui| {
            let mut changed = false;
            changed |= ui
                .add(egui::Slider::new(&mut self.chain_pitch, -140.0..=140.0).text(t("굽힘(Pitch°)", "Bend°")))
                .on_hover_text("선택한 본 체인(1본 선택 시 하위 전체)을 앞뒤로 부드러운 C-커브로 굽힙니다.")
                .changed();
            changed |= ui
                .add(egui::Slider::new(&mut self.chain_yaw, -140.0..=140.0).text(t("비틀기(Yaw°)", "Turn°")))
                .on_hover_text("선택한 본 체인을 좌우로 고르게 비틀어 회전을 분배합니다.")
                .changed();
            changed |= ui
                .add(egui::Slider::new(&mut self.chain_s_curve, -120.0..=120.0).text(t("S-웨이브(°)", "S-Wave°")))
                .on_hover_text("꼬리·망토·촉수·척추에 물결치는 S자 파동 곡선을 적용합니다.")
                .changed();
            changed |= ui
                .add(egui::Slider::new(&mut self.chain_phase, 0.0..=std::f32::consts::TAU).text(t("파동 위상", "Phase")))
                .on_hover_text("S-웨이브 물결의 위상(진행 위치)을 밀어 꼬리·망토가 흐르는 움직임을 만듭니다.")
                .changed();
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
                    res.undo_label = Some("스플라인 체인 커브");
                }
            }
        })
        .header_response
        .on_hover_text("척추·꼬리·날개·망토 같은 연속 본 체인을 한 번에 C-커브·S-웨이브로 휘게 합니다.");

        // 4. Global Cross-Project Pose Library with 0..100% Live Blend
        ui.collapsing(
            format!("{} ({})", t("전역 포즈 라이브러리 (프로젝트 공유 · 블렌드)", "Global Pose Library (Shared · Blend)"), self.global_store.entries.len()),
            |ui| {
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut self.new_global_name).desired_width(95.0).hint_text("포즈 이름"))
                        .on_hover_text("전역 포즈 라이브러리에 저장할 포즈 이름입니다.");
                    ui.add(egui::TextEdit::singleline(&mut self.new_global_tag).desired_width(60.0).hint_text("태그"))
                        .on_hover_text("나중에 검색하기 쉽도록 분류 태그(예: combat, idle)를 적습니다.");
                    if ui
                        .small_button(t("전역 저장", "Save"))
                        .on_hover_text("현재 포즈를 모든 프로젝트에서 공유하는 전역 라이브러리(%APPDATA%\\AnimStudio)에 저장합니다.")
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
                            res.status_msg = Some(format!("전역 포즈 저장 완료: {name}"));
                        }
                    }
                });

                ui.add(egui::TextEdit::singleline(&mut self.global_search).desired_width(f32::INFINITY).hint_text(t("이름/태그 검색...", "Search name/tag...")))
                    .on_hover_text("저장된 전역 포즈를 이름이나 태그로 걸러 봅니다.");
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
                            .on_hover_text("이 전역 포즈를 현재 프레임에 100% 바로 적용합니다.")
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
                            res.undo_label = Some("전역 포즈 적용");
                        }
                        if ui
                            .small_button("×")
                            .on_hover_text("이 포즈를 전역 라이브러리에서 삭제합니다.")
                            .clicked()
                        {
                            remove_idx = Some(ei);
                        }
                    });
                    // Live 0..100% Blend Slider!
                    let mut alpha = self
                        .active_blend
                        .as_ref()
                        .filter(|(i, _, _)| *i == ei)
                        .map(|(_, a, _)| *a)
                        .unwrap_or(0.0);
                    let sl = ui
                        .add(egui::Slider::new(&mut alpha, 0.0..=1.0).text(t("섞기", "Blend")))
                        .on_hover_text("현재 자세에서 이 전역 포즈 방향으로 0~100% 실시간 드래그해 부드럽게 섞습니다. 본을 선택하면 그 하위 부위만 섞입니다.");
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
                                res.undo_label = Some("전역 포즈 블렌드");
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
            },
        )
        .header_response
        .on_hover_text("다른 프로젝트나 캐릭터에서도 꺼내 쓸 수 있는 공용 포즈를 저장하고 0~100% 비율로 섞어 적용합니다.");

        res
    }
}
