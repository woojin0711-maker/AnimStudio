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

use crate::lang::{grid_slider, t};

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

use anim_core::layer::Isolation;

pub fn isolation_controls(ui: &mut egui::Ui, can_restore: bool) -> Option<Isolation> {
    let mut action = None;
    ui.horizontal_wrapped(|ui| {
        if ui.small_button(t("전체 끄기", "Bypass all"))
            .on_hover_text(t("모두 끄고 차이를 확인합니다. 처음 켜져 있던 항목은 기억합니다.", "Disable all items and remember the original switches.")).clicked() {
            action = Some(Isolation::Bypass);
        }
        if ui.add_enabled(can_restore, egui::Button::new(t("원래 상태 복원", "Restore")).small())
            .on_hover_text(t("처음 단독 보기나 전체 끄기를 누르기 전으로 되돌립니다.", "Restore the switches from before the first solo or bypass."))
            .on_disabled_hover_text(t("먼저 단독 보기나 전체 끄기를 사용하세요.", "Use solo or bypass first.")).clicked() {
            action = Some(Isolation::Restore);
        }
    });
    action
}

pub fn solo_button(ui: &mut egui::Ui) -> bool {
    ui.small_button(t("S", "S")).on_hover_text(t("단독 보기(솔로)로 이 항목만 켭니다. 비교 후 원래 상태 복원을 누르세요.", "Solo this item. Click Restore after comparing.")).clicked()
}

pub struct ConstraintsUiResult {
    pub isolated: bool,
    pub edited: bool,
    pub undo_label: Option<&'static str>,
    pub status_msg: Option<String>,
}

impl Default for ConstraintsUiResult {
    fn default() -> Self {
        Self {
            isolated: false,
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

    pub fn cancel_drag(&mut self) { self.drag = None; }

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
        let collapsing = egui::CollapsingHeader::new(format!(
            "{} ({})",
            t("실시간 따라가기 · 고정", "Live Constraints"),
            stack.constraints.len()
        ))
        .id_salt("live_constraints_section")
        .default_open(true)
        .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.checkbox(&mut self.show_handles, t("3D 손잡이 보기", "3D Handles"))
                        .on_hover_text("화면에 목표 지점(하늘색), 방향 점(보라색), 바라볼 점(주황색)을 띄워 마우스로 끌 수 있게 합니다.");
                    let has_bone = selected_bone.is_some();
                    if ui
                        .add_enabled(has_bone, egui::Button::new(t("+ 손·발 목표점", "+ IK Target")).small())
                        .on_hover_text("손이나 발이 따라갈 점을 만듭니다. 그 점을 옮기면 팔다리가 따라오고, 두 번째 점으로 팔꿈치나 무릎이 향할 쪽을 정합니다.")
                        .on_disabled_hover_text("먼저 목표점을 붙일 손이나 발 본을 고르세요.")
                        .clicked()
                    {
                        if let Some(bi) = selected_bone {
                            let name = format!("IK: {}", skeleton.bones[bi].name);
                            stack.constraints.push(RigConstraint::new_ik_from_pose(
                                name, skeleton, working_pose, bi, play_time,
                            ));
                            res.edited = true;
                            res.undo_label = Some("실시간 목표점 추가");
                            res.status_msg = Some("손·발 목표점과 방향 점을 추가했습니다 (화면에서 끌어 옮길 수 있습니다).".into());
                        }
                    }
                    if ui
                        .add_enabled(has_bone, egui::Button::new(t("+ 발 구르기", "+ Foot Roll")).small())
                        .on_hover_text("발이 뒤꿈치, 발볼, 발끝 순서로 바닥을 구르게 하는 조절 막대를 붙입니다. 걸을 때 발이 땅을 차고 나가는 모습을 만들 때 씁니다.")
                        .on_disabled_hover_text("먼저 발 본을 고르세요.")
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
                            res.undo_label = Some("발 구르기 추가");
                        }
                    }
                    if ui
                        .add_enabled(has_bone, egui::Button::new(t("+ 바라보기", "+ Aim")).small())
                        .on_hover_text("머리·눈·무기가 화면의 주황색 점을 계속 바라보게 합니다. 시선 추적이나 조준 동작에 씁니다.")
                        .on_disabled_hover_text("먼저 대상을 바라보게 할 본을 고르세요.")
                        .clicked()
                    {
                        if let Some(bi) = selected_bone {
                            let world = skeleton.compute_world_matrices(working_pose);
                            let pos = world.get(bi).map(|m| m.transform_point3(Vec3::Z * 1.2)).unwrap_or(Vec3::Z * 1.2);
                            let name = format!("Aim: {}", skeleton.bones[bi].name);
                            stack.constraints.push(RigConstraint::new_aim(name, bi, pos, play_time));
                            res.edited = true;
                            res.undo_label = Some("바라보기 추가");
                        }
                    }
                    if ui
                        .add_enabled(has_bone, egui::Button::new(t("+ 따라갈 대상 바꾸기", "+ Space Switch")).small())
                        .on_hover_text("동작 중간에 손이나 무기가 따라갈 기준을 바닥(공간)이나 다른 본으로 바꿉니다. 칼을 왼손에서 오른손으로 넘기거나 벽을 짚을 때 씁니다.")
                        .on_disabled_hover_text("먼저 따라갈 기준을 바꿀 본을 고르세요.")
                        .clicked()
                    {
                        if let Some(bi) = selected_bone {
                            let name = format!("Space: {}", skeleton.bones[bi].name);
                            stack.constraints.push(RigConstraint::new_space_switch(
                                name, skeleton, working_pose, bi, None, play_time,
                            ));
                            res.edited = true;
                            res.undo_label = Some("따라갈 대상 바꾸기 추가");
                        }
                    }
                });

                let mut isolation = if stack.constraints.is_empty() { None } else {
                    isolation_controls(ui, stack.constraints.iter().any(|c| c.enabled_before_isolation.is_some()))
                };
                let mut remove_idx = None;
                for ci in 0..stack.constraints.len() {
                    ui.group(|ui| {
                        let c = &mut stack.constraints[ci];
                        ui.horizontal_wrapped(|ui| {
                            if ui
                                .checkbox(&mut c.enabled, "")
                                .on_hover_text("이 규칙을 켜거나 끕니다.")
                                .changed()
                            {
                                res.edited = true;
                                res.undo_label = Some("규칙 켜기·끄기");
                            }
                            if solo_button(ui) { isolation = Some(Isolation::Solo(ci)); }
                            ui.strong(crate::lang::name_tail(&c.name, 18)).on_hover_text(&c.name);
                            if ui
                                .small_button("×")
                                .on_hover_text("이 규칙을 지웁니다.")
                                .clicked()
                            {
                                remove_idx = Some(ci);
                            }
                        });
                        egui::Grid::new(("constraint_grid", ci))
                            .num_columns(3)
                            .spacing([6.0, 3.0])
                            .show(ui, |ui| {
                                if grid_slider(
                                    ui,
                                    t("세기", "Weight"),
                                    &mut c.weight,
                                    0.0..=1.0,
                                    egui::SliderClamping::Edits,
                                    Some(2),
                                    false,
                                    "",
                                    "0이면 원래 동작 그대로이고, 1이면 이 규칙대로 100% 따라갑니다.",
                                )
                                .changed()
                                {
                                    res.edited = true;
                                    res.undo_label = Some("규칙 세기");
                                }
                            });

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
                                        .checkbox(lock_rotation, t("방향도 고정", "Lock Rot"))
                                        .on_hover_text("손목이나 발목의 기울어진 방향까지 목표점에 맞춰 고정합니다.")
                                        .changed()
                                    {
                                        res.edited = true;
                                        res.undo_label = Some("목표점 방향 고정");
                                    }
                                    if ui
                                        .small_button(t("지금 자세에 맞추기", "Snap to Pose"))
                                        .on_hover_text("목표점과 방향 점을 지금 손·발이 있는 자리로 즉시 옮겨 맞춥니다.")
                                        .clicked()
                                    {
                                        snap_ik_clicked = true;
                                    }
                                    if pole_keys.is_empty() {
                                        ui.small(format!("목표 {} · 방향 자동", target_keys.len()))
                                            .on_hover_text("무릎이나 팔꿈치가 원래 동작이 향하던 쪽을 프레임마다 그대로 따라갑니다. 방향을 직접 정하려면 '지금 자세에 맞추기'를 누르세요. 지금 방향에 보라색 점이 생기고, 그때부터 그 점을 향합니다.");
                                    } else {
                                        ui.small(format!("목표 {} · 방향 {}", target_keys.len(), pole_keys.len()));
                                    }
                                });
                            }
                            ConstraintKind::FootRoll {
                                roll_keys,
                                bank_keys,
                                ..
                            } => {
                                let mut roll = sample_f32_ui(roll_keys, play_time);
                                let mut bank = sample_f32_ui(bank_keys, play_time);
                                egui::Grid::new(("footroll_grid", ci))
                                    .num_columns(3)
                                    .spacing([6.0, 3.0])
                                    .show(ui, |ui| {
                                        if grid_slider(
                                            ui,
                                            t("구르기", "Roll"),
                                            &mut roll,
                                            -45.0..=90.0,
                                            egui::SliderClamping::Edits,
                                            Some(1),
                                            false,
                                            "°",
                                            "음수면 발끝이 들리고, 0~45면 뒤꿈치가 들리며, 45 이상이면 발끝으로 섭니다.",
                                        )
                                        .changed()
                                        {
                                            upsert_sorted(roll_keys, play_time, roll, KEY_EPS);
                                            res.edited = true;
                                            res.undo_label = Some("발 구르기 편집");
                                        }
                                        if grid_slider(
                                            ui,
                                            t("좌우 기울기", "Bank"),
                                            &mut bank,
                                            -40.0..=40.0,
                                            egui::SliderClamping::Edits,
                                            Some(1),
                                            false,
                                            "°",
                                            "발을 안쪽이나 바깥쪽 모서리로 기울여 지금 프레임에 기록합니다.",
                                        )
                                        .changed()
                                        {
                                            upsert_sorted(bank_keys, play_time, bank, KEY_EPS);
                                            res.edited = true;
                                            res.undo_label = Some("발 기울기 편집");
                                        }
                                    });
                            }
                            ConstraintKind::AimLookAt {
                                max_angle_deg,
                                target_keys,
                                ..
                            } => {
                                egui::Grid::new(("aim_grid", ci))
                                    .num_columns(3)
                                    .spacing([6.0, 3.0])
                                    .show(ui, |ui| {
                                        if grid_slider(
                                            ui,
                                            t("최대 각도", "Max"),
                                            max_angle_deg,
                                            10.0..=180.0,
                                            egui::SliderClamping::Edits,
                                            Some(0),
                                            false,
                                            "°",
                                            "목표를 보려고 고개나 눈이 돌아갈 수 있는 최대 각도입니다.",
                                        )
                                        .changed()
                                        {
                                            res.edited = true;
                                            res.undo_label = Some("바라보기 최대 각도");
                                        }
                                    });
                                ui.small(format!("목표 점 {}개 (화면의 주황 마름모를 끌어 옮기세요)", target_keys.len()));
                            }
                            ConstraintKind::SpaceSwitch { child_bone, switches } => {
                                let cb = *child_bone;
                                ui.horizontal_wrapped(|ui| {
                                    if ui
                                        .small_button(t("공간에 고정", "→ World"))
                                        .on_hover_text("지금 프레임부터 이 본이 몸을 따라가지 않고 그 자리에 머물게 합니다. 바뀌는 순간에도 자세가 튀지 않습니다. 물건을 내려놓거나 벽을 짚을 때 씁니다.")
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
                                        res.undo_label = Some("공간 고정 전환");
                                    }
                                    if let Some(sb) = selected_bone.filter(|&b| b != cb) {
                                        if ui
                                            .small_button(format!("→ {}", skeleton.bones[sb].name))
                                            .on_hover_text("지금 프레임부터 이 본이 버튼에 적힌 본을 따라 움직이게 바꿉니다. 바뀌는 순간에도 자세가 튀지 않습니다. 무기를 다른 손으로 넘길 때 씁니다.")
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
                                            res.undo_label = Some("따라갈 본 전환");
                                        }
                                    }
                                });
                                ui.small(format!("전환 지점 {}개", switches.len()));
                            }
                        }
                        if snap_ik_clicked {
                            c.snap_ik_to_fk(skeleton, working_pose, play_time, KEY_EPS);
                            res.edited = true;
                            res.undo_label = Some("목표점 자세 맞춤");
                            res.status_msg = Some("목표점과 방향 점을 지금 자세에 맞췄습니다.".into());
                        }
                    });
                }

                if isolation.is_some_and(|op| stack.isolate(true, op)) {
                    res.edited = true;
                    res.isolated = true;
                    res.undo_label = Some(t("제약 단독 보기·우회·복원", "Change constraint visibility"));
                }
                if let Some(ri) = remove_idx {
                    stack.constraints.remove(ri);
                    res.edited = true;
                    res.undo_label = Some("규칙 삭제");
                }

                if !stack.constraints.is_empty() {
                    ui.add_space(4.0);
                    if ui
                        .button(t("레이어로 굳히기", "Bake to Layer"))
                        .on_hover_text("지금 켜진 따라가기·고정 규칙이 만든 움직임을 레이어의 키로 저장하고 규칙은 끕니다. 내보내기 전이나 작업을 마무리할 때 씁니다.")
                        .clicked()
                    {
                        let n = bake_constraints_to_layer(skeleton, stack, KEY_EPS);
                        if n > 0 {
                            res.edited = true;
                            res.undo_label = Some("고정 규칙 굳히기");
                            res.status_msg = Some(format!("고정 규칙을 레이어로 굳혔습니다 (키 {n}개)."));
                        } else {
                            res.status_msg = Some("켜진 규칙이 움직이는 본이 없어 굳힐 것이 없습니다.".to_string());
                        }
                    }
                }
            },
        );
        collapsing
            .header_response
            .on_hover_text("손발이 점을 따라가게 하기, 발 구르기, 한 점 바라보기, 따라갈 본 바꾸기 같은 규칙을 겁니다. 원래 키는 건드리지 않고 재생할 때마다 바로 계산됩니다.");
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
