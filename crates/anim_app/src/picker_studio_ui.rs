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
        });

        // 2. Finger Grip Studio
        ui.collapsing(t("손가락 그립 스튜디오 (주먹 · 검 · 총)", "Finger Grip Studio"), |ui| {
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.hand_side, HandSide::Left, t("왼손", "L"));
                ui.selectable_value(&mut self.hand_side, HandSide::Right, t("오른손", "R"));
                ui.selectable_value(&mut self.hand_side, HandSide::Both, t("양손", "Both"));
            });
            let mut apply_now = false;
            ui.horizontal_wrapped(|ui| {
                for (lbl, preset) in [
                    (t("주먹", "Fist"), FingerGripParams::fist()),
                    (t("펼침", "Open"), FingerGripParams::open()),
                    (t("편안함", "Relax"), FingerGripParams::relaxed()),
                    (t("검 쥐기", "Sword"), FingerGripParams::sword_grip()),
                    (t("방아쇠", "Gun"), FingerGripParams::trigger_grip()),
                    (t("가리키기", "Point"), FingerGripParams::point()),
                    ("V", FingerGripParams::peace()),
                ] {
                    if ui.small_button(lbl).clicked() {
                        self.grip = preset;
                        apply_now = true;
                    }
                }
            });
            let mut all_curl = (self.grip.index_curl + self.grip.middle_curl + self.grip.ring_curl + self.grip.pinky_curl) * 0.25;
            if ui.add(egui::Slider::new(&mut all_curl, -0.2..=1.1).text(t("전체 굽힘", "Curl"))).changed() {
                self.grip.index_curl = all_curl;
                self.grip.middle_curl = all_curl;
                self.grip.ring_curl = all_curl;
                self.grip.pinky_curl = all_curl;
                apply_now = true;
            }
            if ui.add(egui::Slider::new(&mut self.grip.thumb_curl, -0.2..=1.1).text(t("엄지 굽힘", "Thumb"))).changed() {
                apply_now = true;
            }
            if ui.add(egui::Slider::new(&mut self.grip.spread, -0.6..=1.0).text(t("손가락 벌림", "Spread"))).changed() {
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
        });

        // 3. Spline / Chain C-Curve, S-Curve, Wave Poser
        ui.collapsing(t("스플라인 체인 포저 (척추 · 꼬리 · 망토 웨이브)", "Spline Chain Poser (C/S-Curve · Wave)"), |ui| {
            let mut changed = false;
            changed |= ui.add(egui::Slider::new(&mut self.chain_pitch, -140.0..=140.0).text(t("굽힘(Pitch°)", "Bend°"))).changed();
            changed |= ui.add(egui::Slider::new(&mut self.chain_yaw, -140.0..=140.0).text(t("비틀기(Yaw°)", "Turn°"))).changed();
            changed |= ui.add(egui::Slider::new(&mut self.chain_s_curve, -120.0..=120.0).text(t("S-웨이브(°)", "S-Wave°"))).changed();
            changed |= ui.add(egui::Slider::new(&mut self.chain_phase, 0.0..=std::f32::consts::TAU).text(t("파동 위상", "Phase"))).changed();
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
        });

        // 4. Global Cross-Project Pose Library with 0..100% Live Blend
        ui.collapsing(
            format!("{} ({})", t("전역 포즈 라이브러리 (프로젝트 공유 · 블렌드)", "Global Pose Library (Shared · Blend)"), self.global_store.entries.len()),
            |ui| {
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut self.new_global_name).desired_width(95.0).hint_text("포즈 이름"));
                    ui.add(egui::TextEdit::singleline(&mut self.new_global_tag).desired_width(60.0).hint_text("태그"));
                    if ui.small_button(t("전역 저장", "Save")).clicked() {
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

                ui.add(egui::TextEdit::singleline(&mut self.global_search).desired_width(f32::INFINITY).hint_text(t("이름/태그 검색...", "Search name/tag...")));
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
                        if ui.small_button(t("적용", "Apply")).clicked() {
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
                        if ui.small_button("×").clicked() {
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
                    let sl = ui.add(egui::Slider::new(&mut alpha, 0.0..=1.0).text(t("섞기", "Blend")));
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
        );

        res
    }
}
