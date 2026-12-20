//! Live Non-Destructive Constraints UI & 3D Viewport Handles:
//! - Add / toggle / weight / key / snap / bake IK Targets, Pole Vectors, Foot Roll, Aim Look-At, Space Switch
//! - Drag IK targets, pole vectors, and aim targets directly in the 3D viewport

use anim_core::camera::screen_ray;
use anim_core::{
    bake_constraints_to_layer, capture_space_offset, project_point, sample_vec3, upsert_sorted,
    ConstraintKind, LayerStack, RigConstraint, Skeleton, SpaceSwitchKey, Transform,
};
use eframe::egui;
use glam::{Mat4, Vec2, Vec3};

use crate::lang::t;

const KEY_EPS: f64 = 1e-3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HandleRole {
    IkTarget,
    IkPole,
    AimTarget,
}

#[derive(Default)]
pub struct ConstraintsUiState {
    pub show_handles: bool,
    drag: Option<(usize, HandleRole, Vec3)>,
}

pub struct ConstraintsUiResult {
    pub edited: bool,
    pub undo_label: Option<&'static str>,
    pub status_msg: Option<String>,
}

impl Default for ConstraintsUiResult {
    fn default() -> Self {
        Self {
            edited: false,
            undo_label: None,
            status_msg: None,
        }
    }
}

impl ConstraintsUiState {
    pub fn new() -> Self {
        Self {
            show_handles: true,
            drag: None,
        }
    }

    pub fn is_dragging(&self) -> bool {
        self.drag.is_some()
    }

    pub fn draw_panel(
        &mut self,
        ui: &mut egui::Ui,
        skeleton: &Skeleton,
        stack: &mut LayerStack,
        working_pose: &[Transform],
        selected_bone: Option<usize>,
        play_time: f64,
    ) -> ConstraintsUiResult {
        let mut res = ConstraintsUiResult::default();
        let collapsing = ui.collapsing(
            format!(
                "{} ({})",
                t("실시간 컨스트레인트 (IK · 폴 · 풋롤 · 스페이스)", "Live Constraints (IK · Pole · FootRoll · Space)"),
                stack.constraints.len()
            ),
            |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.checkbox(&mut self.show_handles, t("3D 핸들 보기", "3D Handles"))
                        .on_hover_text("뷰포트에 IK 타깃(청록), 폴 벡터(보라), 시선 타깃(주황) 3D 드래그 핸들을 표시합니다.");
                    let has_bone = selected_bone.is_some();
                    if ui
                        .add_enabled(has_bone, egui::Button::new(t("+ IK 타깃", "+ IK Target")).small())
                        .on_hover_text("선택한 손/발 본에 키프레임 가능한 실시간 IK 타깃과 폴 벡터를 추가합니다.")
                        .on_disabled_hover_text("선택한 손/발 본에 실시간 IK 타깃과 폴 벡터를 추가합니다. 먼저 본을 선택하세요.")
                        .clicked()
                    {
                        if let Some(bi) = selected_bone {
                            let name = format!("IK: {}", skeleton.bones[bi].name);
                            stack.constraints.push(RigConstraint::new_ik_from_pose(
                                name, skeleton, working_pose, bi, play_time,
                            ));
                            res.edited = true;
                            res.undo_label = Some("실시간 IK 타깃 추가");
                            res.status_msg = Some("실시간 IK 타깃 + 폴 벡터 추가됨 (3D 뷰포트에서 드래그 가능)".into());
                        }
                    }
                    if ui
                        .add_enabled(has_bone, egui::Button::new(t("+ 풋 롤", "+ Foot Roll")).small())
                        .on_hover_text("선택한 발 본에 뒤꿈치→발볼→발끝 역방향 풋 롤 컨트롤을 추가합니다.")
                        .on_disabled_hover_text("선택한 발 본에 뒤꿈치·발볼·발끝 역방향 풋 롤 컨트롤을 추가합니다. 먼저 발 본을 선택하세요.")
                        .clicked()
                    {
                        if let Some(bi) = selected_bone {
                            let toe = skeleton
                                .bones
                                .iter()
                                .position(|b| b.parent == Some(bi));
                            let name = format!("FootRoll: {}", skeleton.bones[bi].name);
                            stack.constraints.push(RigConstraint::new_foot_roll(name, bi, toe, play_time));
                            res.edited = true;
                            res.undo_label = Some("풋 롤 추가");
                        }
                    }
                    if ui
                        .add_enabled(has_bone, egui::Button::new(t("+ 시선/Aim", "+ Aim")).small())
                        .on_hover_text("선택한 머리/눈/무기 본이 3D 목표 지점을 바라보게 합니다.")
                        .on_disabled_hover_text("선택한 머리/눈/무기 본이 3D 목표 지점을 바라보게 합니다. 먼저 본을 선택하세요.")
                        .clicked()
                    {
                        if let Some(bi) = selected_bone {
                            let world = skeleton.compute_world_matrices(working_pose);
                            let pos = world.get(bi).map(|m| m.transform_point3(Vec3::Z * 1.2)).unwrap_or(Vec3::Z * 1.2);
                            let name = format!("Aim: {}", skeleton.bones[bi].name);
                            stack.constraints.push(RigConstraint::new_aim(name, bi, pos, play_time));
                            res.edited = true;
                            res.undo_label = Some("Aim 컨스트레인트 추가");
                        }
                    }
                    if ui
                        .add_enabled(has_bone, egui::Button::new(t("+ 스페이스 전환", "+ Space Switch")).small())
                        .on_hover_text("선택한 본(무기/손 등)을 월드 또는 다른 본으로 동적 부모 전환합니다.")
                        .on_disabled_hover_text("선택한 본(무기/손 등)의 기준 부모를 월드나 다른 본으로 전환합니다. 먼저 본을 선택하세요.")
                        .clicked()
                    {
                        if let Some(bi) = selected_bone {
                            let name = format!("Space: {}", skeleton.bones[bi].name);
                            stack.constraints.push(RigConstraint::new_space_switch(
                                name, skeleton, working_pose, bi, None, play_time,
                            ));
                            res.edited = true;
                            res.undo_label = Some("스페이스 전환 추가");
                        }
                    }
                });

                let mut remove_idx = None;
                for ci in 0..stack.constraints.len() {
                    ui.group(|ui| {
                        let c = &mut stack.constraints[ci];
                        ui.horizontal(|ui| {
                            if ui
                                .checkbox(&mut c.enabled, "")
                                .on_hover_text("이 컨스트레인트 적용을 켜거나 끕니다.")
                                .changed()
                            {
                                res.edited = true;
                                res.undo_label = Some("컨스트레인트 토글");
                            }
                            ui.strong(&c.name);
                            if ui
                                .small_button("×")
                                .on_hover_text("이 컨스트레인트를 삭제합니다.")
                                .clicked()
                            {
                                remove_idx = Some(ci);
                            }
                        });
                        if ui
                            .add(egui::Slider::new(&mut c.weight, 0.0..=1.0).text(t("세기", "Weight")))
                            .on_hover_text("컨스트레인트 영향 강도(0 = 원본 FK, 1 = 컨스트레인트 100%).")
                            .changed()
                        {
                            res.edited = true;
                            res.undo_label = Some("컨스트레인트 세기");
                        }

                        let mut snap_ik_clicked = false;
                        match &mut c.kind {
                            ConstraintKind::IkTarget {
                                lock_rotation,
                                target_keys,
                                pole_keys,
                                ..
                            } => {
                                ui.horizontal_wrapped(|ui| {
                                    if ui
                                        .checkbox(lock_rotation, t("회전 고정", "Lock Rot"))
                                        .on_hover_text("손목·발목의 월드 방향을 IK 타깃 키에 기록된 회전으로 고정합니다.")
                                        .changed()
                                    {
                                        res.edited = true;
                                        res.undo_label = Some("IK 회전 고정");
                                    }
                                    if ui
                                        .small_button(t("FK→IK 스냅", "Snap IK=FK"))
                                        .on_hover_text("현재 시간의 FK 포즈에 맞춰 IK 타깃과 폴 벡터 키를 즉시 맞춥니다.")
                                        .clicked()
                                    {
                                        snap_ik_clicked = true;
                                    }
                                    ui.label(format!("T:{} P:{}", target_keys.len(), pole_keys.len()));
                                });
                            }
                            ConstraintKind::FootRoll {
                                roll_keys,
                                bank_keys,
                                ..
                            } => {
                                let mut roll = sample_f32_ui(roll_keys, play_time);
                                let mut bank = sample_f32_ui(bank_keys, play_time);
                                if ui
                                    .add(egui::Slider::new(&mut roll, -45.0..=90.0).text(t("롤 (°)", "Roll")))
                                    .on_hover_text("음수 = 뒤꿈치 피벗(발끝 들기), 0~45 = 발볼 피벗(뒤꿈치 들기), 45~90 = 발끝 서기")
                                    .changed()
                                {
                                    upsert_sorted(roll_keys, play_time, roll, KEY_EPS);
                                    res.edited = true;
                                    res.undo_label = Some("풋 롤 편집");
                                }
                                if ui
                                    .add(egui::Slider::new(&mut bank, -40.0..=40.0).text(t("좌우 기울기 (°)", "Bank")))
                                    .on_hover_text("발목의 안쪽·바깥쪽 기울기(Bank)를 현재 프레임에 키로 찍습니다.")
                                    .changed()
                                {
                                    upsert_sorted(bank_keys, play_time, bank, KEY_EPS);
                                    res.edited = true;
                                    res.undo_label = Some("풋 뱅크 편집");
                                }
                            }
                            ConstraintKind::AimLookAt {
                                max_angle_deg,
                                target_keys,
                                ..
                            } => {
                                if ui
                                    .add(egui::Slider::new(max_angle_deg, 10.0..=180.0).text(t("최대 각도", "Max°")))
                                    .on_hover_text("본이 목표를 향해 돌아갈 수 있는 최대 허용 각도(도)를 제한합니다.")
                                    .changed()
                                {
                                    res.edited = true;
                                    res.undo_label = Some("Aim 각도 제한");
                                }
                                ui.label(format!("타깃 키 {}개 (3D 주황 다이아 드래그)", target_keys.len()));
                            }
                            ConstraintKind::SpaceSwitch { child_bone, switches } => {
                                let cb = *child_bone;
                                ui.horizontal_wrapped(|ui| {
                                    if ui
                                        .small_button(t("월드 고정 전환", "→ World"))
                                        .on_hover_text("현재 프레임부터 이 본을 월드 공간에 고정하는 스페이스 전환 키를 찍습니다(포즈 튀김 없음).")
                                        .clicked()
                                    {
                                        let off = capture_space_offset(skeleton, working_pose, cb, None);
                                        switches.retain(|s| (s.time - play_time).abs() > KEY_EPS);
                                        switches.push(SpaceSwitchKey {
                                            time: play_time,
                                            parent_bone: None,
                                            offset: off,
                                            blend_sec: 0.08,
                                        });
                                        switches.sort_by(|a, b| a.time.total_cmp(&b.time));
                                        res.edited = true;
                                        res.undo_label = Some("스페이스→월드 전환");
                                    }
                                    if let Some(sb) = selected_bone.filter(|&b| b != cb) {
                                        if ui
                                            .small_button(format!("→ {}", skeleton.bones[sb].name))
                                            .on_hover_text("현재 선택한 본으로 부모 스페이스를 무손실 전환합니다.")
                                            .clicked()
                                        {
                                            let off = capture_space_offset(skeleton, working_pose, cb, Some(sb));
                                            switches.retain(|s| (s.time - play_time).abs() > KEY_EPS);
                                            switches.push(SpaceSwitchKey {
                                                time: play_time,
                                                parent_bone: Some(sb),
                                                offset: off,
                                                blend_sec: 0.08,
                                            });
                                            switches.sort_by(|a, b| a.time.total_cmp(&b.time));
                                            res.edited = true;
                                            res.undo_label = Some("스페이스→본 전환");
                                        }
                                    }
                                });
                                ui.label(format!("전환 키 {}개", switches.len()));
                            }
                        }
                        if snap_ik_clicked {
                            c.snap_ik_to_fk(skeleton, working_pose, play_time, KEY_EPS);
                            res.edited = true;
                            res.undo_label = Some("IK=FK 스냅");
                            res.status_msg = Some("현재 FK 포즈로 IK 타깃·폴 스냅 완료".into());
                        }
                    });
                }

                if let Some(ri) = remove_idx {
                    stack.constraints.remove(ri);
                    res.edited = true;
                    res.undo_label = Some("컨스트레인트 삭제");
                }

                if !stack.constraints.is_empty() {
                    if ui
                        .button(t("컨스트레인트 레이어로 굳히기 (Bake)", "Bake Constraints to Layer"))
                        .on_hover_text("활성 컨스트레인트 결과를 덮어쓰기 레이어 키로 굽고 컨스트레인트를 끕니다.")
                        .clicked()
                    {
                        let n = bake_constraints_to_layer(skeleton, stack, KEY_EPS);
                        res.edited = true;
                        res.undo_label = Some("컨스트레인트 굳히기");
                        res.status_msg = Some(format!("컨스트레인트 굳히기 완료 (키 {n}개)"));
                    }
                }
            },
        );
        collapsing
            .header_response
            .on_hover_text("원본 키를 건드리지 않고 실시간 IK 타깃·폴 벡터·풋 롤·시선 추적·부모 공간 전환을 비파괴로 적용합니다.");
        res
    }

    /// Draws and interacts with 3D viewport handles for live IK targets (cyan), pole vectors (magenta),
    /// and Aim targets (orange). Returns `(busy, edited)`.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_and_interact_3d(
        &mut self,
        ctx: &egui::Context,
        painter: &egui::Painter,
        stack: &mut LayerStack,
        play_time: f64,
        view_proj: Mat4,
        eye: Vec3,
        rect: egui::Rect,
        allow_interact: bool,
    ) -> (bool, bool) {
        if !self.show_handles || stack.constraints.is_empty() {
            self.drag = None;
            return (false, false);
        }
        let rmin = Vec2::new(rect.min.x, rect.min.y);
        let rsize = Vec2::new(rect.width(), rect.height());
        let pointer = ctx.input(|i| i.pointer.hover_pos());
        let primary_pressed = ctx.input(|i| i.pointer.primary_pressed());
        let primary_down = ctx.input(|i| i.pointer.primary_down());

        let mut hovered: Option<(usize, HandleRole, Vec3)> = None;

        for (ci, c) in stack.constraints.iter().enumerate() {
            if !c.enabled {
                continue;
            }
            match &c.kind {
                ConstraintKind::IkTarget {
                    target_keys,
                    pole_keys,
                    ..
                } => {
                    let tp = sample_vec3(target_keys, play_time);
                    let pp = sample_vec3(pole_keys, play_time);
                    if let (Some(t3), Some(p3)) = (tp, pp) {
                        if let (Some((t2, _)), Some((p2, _))) = (
                            project_point(t3, view_proj, rmin, rsize),
                            project_point(p3, view_proj, rmin, rsize),
                        ) {
                            painter.line_segment(
                                [egui::pos2(t2.x, t2.y), egui::pos2(p2.x, p2.y)],
                                egui::Stroke::new(1.0, egui::Color32::from_rgba_unmultiplied(230, 110, 240, 140)),
                            );
                        }
                    }
                    if let Some(t3) = tp {
                        if let Some((t2, _)) = project_point(t3, view_proj, rmin, rsize) {
                            let p = egui::pos2(t2.x, t2.y);
                            let hit = allow_interact && pointer.is_some_and(|mp| mp.distance(p) <= 10.0);
                            if hit {
                                hovered = Some((ci, HandleRole::IkTarget, t3));
                            }
                            draw_diamond(
                                painter,
                                p,
                                if hit { 8.5 } else { 6.5 },
                                egui::Color32::from_rgb(50, 225, 245),
                                "IK",
                            );
                        }
                    }
                    if let Some(p3) = pp {
                        if let Some((p2, _)) = project_point(p3, view_proj, rmin, rsize) {
                            let p = egui::pos2(p2.x, p2.y);
                            let hit = allow_interact && pointer.is_some_and(|mp| mp.distance(p) <= 10.0);
                            if hit && hovered.is_none() {
                                hovered = Some((ci, HandleRole::IkPole, p3));
                            }
                            draw_diamond(
                                painter,
                                p,
                                if hit { 7.5 } else { 5.5 },
                                egui::Color32::from_rgb(235, 95, 240),
                                "P",
                            );
                        }
                    }
                }
                ConstraintKind::AimLookAt { target_keys, .. } => {
                    if let Some(a3) = sample_vec3(target_keys, play_time) {
                        if let Some((a2, _)) = project_point(a3, view_proj, rmin, rsize) {
                            let p = egui::pos2(a2.x, a2.y);
                            let hit = allow_interact && pointer.is_some_and(|mp| mp.distance(p) <= 10.0);
                            if hit {
                                hovered = Some((ci, HandleRole::AimTarget, a3));
                            }
                            draw_diamond(
                                painter,
                                p,
                                if hit { 8.5 } else { 6.5 },
                                egui::Color32::from_rgb(255, 165, 55),
                                "AIM",
                            );
                        }
                    }
                }
                _ => {}
            }
        }

        if self.drag.is_none() && allow_interact && primary_pressed {
            if let Some(h) = hovered {
                self.drag = Some(h);
            }
        }

        let mut edited = false;
        if let Some((ci, role, plane_pt)) = self.drag {
            if primary_down {
                if let Some(mp) = pointer {
                    if let Some((ro, rd)) = screen_ray(Vec2::new(mp.x, mp.y), rmin, rsize, view_proj) {
                        let view_dir = (plane_pt - eye).normalize_or(Vec3::NEG_Z);
                        let denom = rd.dot(view_dir);
                        if denom.abs() > 1e-5 {
                            let t_hit = (plane_pt - ro).dot(view_dir) / denom;
                            if t_hit > 0.0 {
                                let new_pos = ro + rd * t_hit;
                                if let Some(c) = stack.constraints.get_mut(ci) {
                                    match (&mut c.kind, role) {
                                        (ConstraintKind::IkTarget { target_keys, .. }, HandleRole::IkTarget) => {
                                            upsert_sorted(target_keys, play_time, new_pos, KEY_EPS);
                                            edited = true;
                                        }
                                        (ConstraintKind::IkTarget { pole_keys, .. }, HandleRole::IkPole) => {
                                            upsert_sorted(pole_keys, play_time, new_pos, KEY_EPS);
                                            edited = true;
                                        }
                                        (ConstraintKind::AimLookAt { target_keys, .. }, HandleRole::AimTarget) => {
                                            upsert_sorted(target_keys, play_time, new_pos, KEY_EPS);
                                            edited = true;
                                        }
                                        _ => {}
                                    }
                                }
                            }
                        }
                    }
                }
                return (true, edited);
            } else {
                self.drag = None;
            }
        }
        (hovered.is_some(), edited)
    }
}

fn draw_diamond(painter: &egui::Painter, c: egui::Pos2, r: f32, fill: egui::Color32, tag: &str) {
    let pts = vec![
        egui::pos2(c.x, c.y - r),
        egui::pos2(c.x + r, c.y),
        egui::pos2(c.x, c.y + r),
        egui::pos2(c.x - r, c.y),
    ];
    painter.add(egui::Shape::convex_polygon(pts, fill, egui::Stroke::new(1.2, egui::Color32::BLACK)));
    painter.text(
        c + egui::vec2(r + 3.0, -r),
        egui::Align2::LEFT_TOP,
        tag,
        egui::FontId::monospace(9.5),
        fill,
    );
}

fn sample_f32_ui(keys: &[(f64, f32)], t: f64) -> f32 {
    let Some(first) = keys.first() else {
        return 0.0;
    };
    if keys.len() == 1 || t <= first.0 {
        return first.1;
    }
    let last = keys.len() - 1;
    if t >= keys[last].0 {
        return keys[last].1;
    }
    let idx = keys.partition_point(|k| k.0 <= t);
    let i0 = idx.saturating_sub(1);
    let i1 = idx.min(last);
    let dt = keys[i1].0 - keys[i0].0;
    if dt <= 1e-9 {
        return keys[i0].1;
    }
    let u = ((t - keys[i0].0) / dt) as f32;
    keys[i0].1 + (keys[i1].1 - keys[i0].1) * u
}
