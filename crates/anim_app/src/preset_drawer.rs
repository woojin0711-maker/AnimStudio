use std::collections::HashMap;
use std::time::Duration;

use anim_core::presets::{AnimPresetSummary, MeshPresetSummary, PresetKind, PresetStore};
use eframe::egui;

#[derive(Debug, Clone)]
pub struct PresetDragPayload {
    pub kind: PresetKind,
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone)]
pub enum PresetDrawerAction {
    SaveCurrentMesh { name: String },
    SaveCurrentAnim { name: String },
    ApplyMesh { id: String, as_prop: bool },
    ApplyAnim { id: String, stitch_at_time: Option<f64> },
}

pub struct PresetDrawerState {
    pub expanded: bool,
    pub tab: PresetKind,
    pub filter: String,
    pub save_name: String,
    pub store: PresetStore,
    thumb_textures: HashMap<String, egui::TextureHandle>,
    pub active_drag: Option<PresetDragPayload>,
    renaming_id: Option<(PresetKind, String)>,
    rename_buf: String,
}

impl Default for PresetDrawerState {
    fn default() -> Self {
        Self::new()
    }
}

impl PresetDrawerState {
    pub fn new() -> Self {
        Self {
            expanded: false,
            tab: PresetKind::Anim,
            filter: String::new(),
            save_name: String::new(),
            store: PresetStore::new(PresetStore::default_root_dir()),
            thumb_textures: HashMap::new(),
            active_drag: None,
            renaming_id: None,
            rename_buf: String::new(),
        }
    }

    pub fn set_expanded(&mut self, expand: bool) {
        self.expanded = expand;
        if expand {
            let _ = self.store.refresh_index();
        } else {
            self.store.clear_memory();
            self.thumb_textures.clear();
            self.active_drag = None;
            self.renaming_id = None;
        }
    }

    pub fn invalidate_thumbnail(&mut self, id: &str) {
        self.thumb_textures.remove(id);
    }

    pub fn draw_drawer(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        has_model: bool,
        has_active_clip: bool,
    ) -> Option<PresetDrawerAction> {
        if !self.expanded {
            return None;
        }

        let mut action: Option<PresetDrawerAction> = None;

        // Top toolbar
        let mut collapse_clicked = false;
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(
                &mut self.tab,
                PresetKind::Anim,
                format!("{} ({})", crate::lang::t("동작", "Animations"), self.store.anims.len()),
            )
            .on_hover_text("저장해 둔 동작 목록을 봅니다. 끌어다 화면이나 타임라인에 놓아 씁니다.");
            ui.selectable_value(
                &mut self.tab,
                PresetKind::Mesh,
                format!("{} ({})", crate::lang::t("메시", "Meshes"), self.store.meshes.len()),
            )
            .on_hover_text("저장해 둔 캐릭터 모델 목록을 봅니다. 끌어다 화면에 놓으면 캐릭터가 바뀝니다.");

            ui.separator();

            ui.add(
                egui::TextEdit::singleline(&mut self.filter)
                    .desired_width(110.0)
                    .hint_text("검색..."),
            );

            ui.separator();

            ui.add(
                egui::TextEdit::singleline(&mut self.save_name)
                    .desired_width(130.0)
                    .hint_text("저장할 프리셋 이름..."),
            );
            match self.tab {
                PresetKind::Anim => {
                    if ui
                        .add_enabled(
                            has_model && has_active_clip,
                            egui::Button::new(crate::lang::t("동작 저장", "Save Anim")),
                        )
                        .on_hover_text(
                            "지금 동작을 이 서랍에 저장합니다(모델은 빼고 동작만). 다른 캐릭터나 다른 작업에서 다시 쓸 때 씁니다.",
                        )
                        .on_disabled_hover_text("저장할 모델과 클립이 필요합니다.")
                        .clicked()
                    {
                        // Left empty, the store names it after the clip.
                        let name = self.save_name.trim().to_string();
                        action = Some(PresetDrawerAction::SaveCurrentAnim { name });
                        self.save_name.clear();
                    }
                }
                PresetKind::Mesh => {
                    if ui
                        .add_enabled(has_model, egui::Button::new(crate::lang::t("메시 저장", "Save Mesh")))
                        .on_hover_text(
                            "지금 캐릭터 모델과 뼈대를 이 서랍에 저장합니다(동작은 빼고). 자주 쓰는 캐릭터를 바로 꺼내 쓸 때 씁니다.",
                        )
                        .on_disabled_hover_text("먼저 모델을 불러오세요.")
                        .clicked()
                    {
                        let name = self.save_name.trim().to_string();
                        action = Some(PresetDrawerAction::SaveCurrentMesh { name });
                        self.save_name.clear();
                    }
                }
            }

            if ui
                .small_button(crate::lang::t("새로 고침", "Refresh"))
                .on_hover_text("서랍 목록을 다시 읽습니다. 다른 곳에서 프리셋 파일을 넣거나 지웠을 때 씁니다.")
                .clicked()
            {
                let _ = self.store.refresh_index();
                self.thumb_textures.clear();
            }

            if ui
                .button(crate::lang::t("접기", "Close"))
                .on_hover_text("서랍을 닫습니다. 작은 그림이 차지하던 메모리도 비웁니다.")
                .clicked()
            {
                collapse_clicked = true;
            }
        });

        if collapse_clicked {
            self.set_expanded(false);
            return None;
        }

        ui.separator();

        let filter_lower = self.filter.trim().to_lowercase();
        let avail_w = ui.available_width().max(132.0);
        let card_w = 124.0_f32;
        let gap = 8.0_f32;
        let cols = ((avail_w + gap) / (card_w + gap)).floor().max(1.0) as usize;

        let mut pending_delete: Option<(PresetKind, String)> = None;
        let mut pending_rename: Option<(PresetKind, String, String)> = None;
        let shift_down = ctx.input(|i| i.modifiers.shift);
        let now_time = ctx.input(|i| i.time);

        egui::ScrollArea::vertical()
            .id_salt("preset_drawer_grid_scroll")
            .show(ui, |ui| match self.tab {
                PresetKind::Anim => {
                    let filtered: Vec<AnimPresetSummary> = self
                        .store
                        .anims
                        .iter()
                        .filter(|a| {
                            filter_lower.is_empty()
                                || a.name.to_lowercase().contains(&filter_lower)
                        })
                        .cloned()
                        .collect();

                    if filtered.is_empty() && !self.store.anims.is_empty() {
                        ui.weak(crate::lang::t("검색에 맞는 프리셋이 없습니다.", "No preset matches the search."));
                    } else if filtered.is_empty() {
                        ui.weak("저장된 애니메이션 프리셋이 없습니다. 위의 '동작 저장'으로 저장하세요.");
                    } else {
                        for row in filtered.chunks(cols) {
                            ui.horizontal(|ui| {
                                for item in row {
                                    ui.push_id(&item.id, |ui| ui.vertical(|ui| {
                                        if let Some(act) = self.draw_anim_card(
                                            ui,
                                            ctx,
                                            item,
                                            now_time,
                                            &mut pending_delete,
                                            &mut pending_rename,
                                        ) {
                                            action = Some(act);
                                        }
                                    }));
                                }
                            });
                            ui.add_space(4.0);
                        }
                    }
                }
                PresetKind::Mesh => {
                    let filtered: Vec<MeshPresetSummary> = self
                        .store
                        .meshes
                        .iter()
                        .filter(|m| {
                            filter_lower.is_empty()
                                || m.name.to_lowercase().contains(&filter_lower)
                        })
                        .cloned()
                        .collect();

                    if filtered.is_empty() && !self.store.meshes.is_empty() {
                        ui.weak(crate::lang::t("검색에 맞는 프리셋이 없습니다.", "No preset matches the search."));
                    } else if filtered.is_empty() {
                        ui.weak("저장된 메시 프리셋이 없습니다. 위의 '메시 저장'으로 저장하세요.");
                    } else {
                        for row in filtered.chunks(cols) {
                            ui.horizontal(|ui| {
                                for item in row {
                                    ui.push_id(&item.id, |ui| ui.vertical(|ui| {
                                        if let Some(act) = self.draw_mesh_card(
                                            ui,
                                            ctx,
                                            item,
                                            now_time,
                                            shift_down,
                                            &mut pending_delete,
                                            &mut pending_rename,
                                        ) {
                                            action = Some(act);
                                        }
                                    }));
                                }
                            });
                            ui.add_space(4.0);
                        }
                    }
                }
            });

        if let Some((kind, id, new_name)) = pending_rename {
            let trimmed = new_name.trim();
            if !trimmed.is_empty() {
                let _ = self.store.rename_preset(kind, &id, trimmed);
            }
            self.renaming_id = None;
        }
        if let Some((kind, id)) = pending_delete {
            let _ = self.store.delete_preset(kind, &id);
            self.thumb_textures.remove(&id);
            if self
                .renaming_id
                .as_ref()
                .is_some_and(|(k, rid)| *k == kind && rid == &id)
            {
                self.renaming_id = None;
            }
        }

        action
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_anim_card(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        item: &AnimPresetSummary,
        now_time: f64,
        pending_delete: &mut Option<(PresetKind, String)>,
        pending_rename: &mut Option<(PresetKind, String, String)>,
    ) -> Option<PresetDrawerAction> {
        let mut action = None;

        egui::Frame::group(ui.style())
            .inner_margin(egui::Margin::same(5))
            .show(ui, |ui| {
                ui.set_width(114.0);
                let (preview_rect, resp) =
                    ui.allocate_exact_size(egui::vec2(112.0, 86.0), egui::Sense::click_and_drag());
                let hovered = resp.hovered();
                let painter = ui.painter_at(preview_rect);

                painter.rect_filled(preview_rect, 4.0, egui::Color32::from_rgb(20, 24, 32));
                painter.rect_stroke(
                    preview_rect,
                    4.0,
                    egui::Stroke::new(
                        if hovered { 1.5 } else { 1.0 },
                        if hovered {
                            egui::Color32::from_rgb(90, 175, 255)
                        } else {
                            egui::Color32::from_rgb(52, 58, 72)
                        },
                    ),
                    egui::StrokeKind::Inside,
                );

                // Pick frame & animate only when hovered
                let frame_count = item.preview_frames.len();
                let (frame_idx, progress) = if frame_count == 0 {
                    (0, 0.0_f32)
                } else if hovered && frame_count > 1 {
                    ctx.request_repaint_after(Duration::from_millis(33));
                    let dur = item.duration.max(0.15);
                    let prog = ((now_time % dur) / dur) as f32;
                    let idx = ((prog * frame_count as f32) as usize).min(frame_count - 1);
                    (idx, prog)
                } else {
                    (0, 0.0)
                };

                if let Some(frame) = item.preview_frames.get(frame_idx) {
                    draw_stick_figure_preview(&painter, preview_rect, frame, &item.preview_parents, hovered);
                }

                // Mini progress bar when hovered
                if hovered && frame_count > 1 {
                    let bar_rect = egui::Rect::from_min_max(
                        egui::pos2(preview_rect.min.x + 3.0, preview_rect.max.y - 5.0),
                        egui::pos2(preview_rect.max.x - 3.0, preview_rect.max.y - 2.0),
                    );
                    painter.rect_filled(bar_rect, 1.5, egui::Color32::from_rgb(42, 48, 60));
                    let fill_w = bar_rect.width() * progress.clamp(0.0, 1.0);
                    let fill_rect = egui::Rect::from_min_size(
                        bar_rect.min,
                        egui::vec2(fill_w, bar_rect.height()),
                    );
                    painter.rect_filled(fill_rect, 1.5, egui::Color32::from_rgb(90, 185, 255));
                }

                if resp.drag_started() {
                    self.active_drag = Some(PresetDragPayload {
                        kind: PresetKind::Anim,
                        id: item.id.clone(),
                        name: item.name.clone(),
                    });
                }
                if resp.double_clicked() {
                    action = Some(PresetDrawerAction::ApplyAnim {
                        id: item.id.clone(),
                        stitch_at_time: None,
                    });
                }
                resp.on_hover_text(
                    "가운데 화면에 끌어다 놓으면 지금 캐릭터에 이 동작을 넣고, 타임라인에 놓으면 그 시각부터 이 동작을 잇습니다. 두 번 누르면 바로 넣습니다.",
                );

                // Name / inline rename
                let is_renaming = self
                    .renaming_id
                    .as_ref()
                    .is_some_and(|(k, id)| *k == PresetKind::Anim && id == &item.id);
                if is_renaming {
                    let edit = ui.add(
                        egui::TextEdit::singleline(&mut self.rename_buf).desired_width(110.0),
                    );
                    if edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        *pending_rename =
                            Some((PresetKind::Anim, item.id.clone(), self.rename_buf.clone()));
                    } else if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                        self.renaming_id = None;
                    }
                } else {
                    ui.add(egui::Label::new(egui::RichText::new(&item.name).strong()).truncate());
                }

                ui.small(format!("{:.2}s · {}B", item.duration, item.bone_count));

                ui.horizontal(|ui| {
                    if ui
                        .small_button(crate::lang::t("적용", "Apply"))
                        .on_hover_text("지금 캐릭터에 이 동작을 넣습니다. 뼈대가 달라도 알아서 맞춰 옮깁니다.")
                        .clicked()
                    {
                        action = Some(PresetDrawerAction::ApplyAnim {
                            id: item.id.clone(),
                            stitch_at_time: None,
                        });
                    }
                    if ui
                        .small_button(crate::lang::t("이름", "Name"))
                        .on_hover_text("이 프리셋의 이름을 바꿉니다. 찾기 쉽게 정리할 때 씁니다.")
                        .clicked()
                    {
                        self.renaming_id = Some((PresetKind::Anim, item.id.clone()));
                        self.rename_buf = item.name.clone();
                    }
                    if confirm_delete(ui) {
                        *pending_delete = Some((PresetKind::Anim, item.id.clone()));
                    }
                });
            });

        action
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_mesh_card(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        item: &MeshPresetSummary,
        now_time: f64,
        shift_down: bool,
        pending_delete: &mut Option<(PresetKind, String)>,
        pending_rename: &mut Option<(PresetKind, String, String)>,
    ) -> Option<PresetDrawerAction> {
        let mut action = None;

        egui::Frame::group(ui.style())
            .inner_margin(egui::Margin::same(5))
            .show(ui, |ui| {
                ui.set_width(114.0);
                let (preview_rect, resp) =
                    ui.allocate_exact_size(egui::vec2(112.0, 86.0), egui::Sense::click_and_drag());
                let hovered = resp.hovered();
                let visible = ui.is_rect_visible(preview_rect);

                // Lazy-load thumbnail texture only for visible mesh cards
                if visible && item.has_thumbnail_png && !self.thumb_textures.contains_key(&item.id)
                {
                    if let Some((w, h, rgba)) = self.store.load_mesh_thumbnail_rgba(&item.id) {
                        if w > 0 && h > 0 && rgba.len() == (w as usize * h as usize * 4) {
                            let img = egui::ColorImage::from_rgba_unmultiplied(
                                [w as usize, h as usize],
                                &rgba,
                            );
                            let tex = ctx.load_texture(
                                format!("preset_thumb_{}", item.id),
                                img,
                                egui::TextureOptions::LINEAR,
                            );
                            self.thumb_textures.insert(item.id.clone(), tex);
                        }
                    }
                }

                let painter = ui.painter_at(preview_rect);
                painter.rect_filled(preview_rect, 4.0, egui::Color32::from_rgb(20, 24, 32));

                if hovered && !item.preview_segments.is_empty() {
                    ctx.request_repaint_after(Duration::from_millis(33));
                    let yaw = (now_time * 1.4) as f32;
                    draw_mesh_turntable_preview(&painter, preview_rect, &item.preview_segments, yaw, true);
                } else if let Some(tex) = self.thumb_textures.get(&item.id) {
                    painter.image(
                        tex.id(),
                        preview_rect,
                        egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                        egui::Color32::WHITE,
                    );
                } else {
                    draw_mesh_turntable_preview(&painter, preview_rect, &item.preview_segments, 0.45, false);
                }

                painter.rect_stroke(
                    preview_rect,
                    4.0,
                    egui::Stroke::new(
                        if hovered { 1.5 } else { 1.0 },
                        if hovered {
                            egui::Color32::from_rgb(100, 225, 165)
                        } else {
                            egui::Color32::from_rgb(52, 58, 72)
                        },
                    ),
                    egui::StrokeKind::Inside,
                );

                if resp.drag_started() {
                    self.active_drag = Some(PresetDragPayload {
                        kind: PresetKind::Mesh,
                        id: item.id.clone(),
                        name: item.name.clone(),
                    });
                }
                if resp.double_clicked() {
                    action = Some(PresetDrawerAction::ApplyMesh {
                        id: item.id.clone(),
                        as_prop: shift_down,
                    });
                }
                resp.on_hover_text(
                    "가운데 화면에 끌어다 놓으면 캐릭터가 이 모델로 바뀝니다. Shift를 누른 채 놓으면 소품으로 붙습니다. 두 번 누르면 바로 바뀝니다.",
                );

                // Name / inline rename
                let is_renaming = self
                    .renaming_id
                    .as_ref()
                    .is_some_and(|(k, id)| *k == PresetKind::Mesh && id == &item.id);
                if is_renaming {
                    let edit = ui.add(
                        egui::TextEdit::singleline(&mut self.rename_buf).desired_width(110.0),
                    );
                    if edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        *pending_rename =
                            Some((PresetKind::Mesh, item.id.clone(), self.rename_buf.clone()));
                    } else if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                        self.renaming_id = None;
                    }
                } else {
                    ui.add(egui::Label::new(egui::RichText::new(&item.name).strong()).truncate());
                }

                ui.small(format!("{}T · {}B", item.triangle_count, item.bone_count));

                ui.horizontal(|ui| {
                    if ui
                        .small_button(crate::lang::t("적용", "Apply"))
                        .on_hover_text("캐릭터를 이 모델로 바꿉니다. Shift를 누른 채 누르면 소품으로 붙입니다.")
                        .clicked()
                    {
                        action = Some(PresetDrawerAction::ApplyMesh {
                            id: item.id.clone(),
                            as_prop: shift_down,
                        });
                    }
                    if ui
                        .small_button(crate::lang::t("이름", "Name"))
                        .on_hover_text("이 프리셋의 이름을 바꿉니다. 찾기 쉽게 정리할 때 씁니다.")
                        .clicked()
                    {
                        self.renaming_id = Some((PresetKind::Mesh, item.id.clone()));
                        self.rename_buf = item.name.clone();
                    }
                    if confirm_delete(ui) {
                        *pending_delete = Some((PresetKind::Mesh, item.id.clone()));
                    }
                });
            });

        action
    }

    pub fn handle_global_drag_and_drop(
        &mut self,
        ctx: &egui::Context,
        viewport_rect: Option<egui::Rect>,
        timeline_rect: Option<egui::Rect>,
        timeline_drop_time: Option<f64>,
    ) -> Option<PresetDrawerAction> {
        let payload = self.active_drag.as_ref()?.clone();

        let (pointer_pos, released, primary_down, shift, escape) = ctx.input(|i| {
            (
                i.pointer.hover_pos().or_else(|| i.pointer.interact_pos()),
                i.pointer.primary_released(),
                i.pointer.primary_down(),
                i.modifiers.shift,
                i.key_pressed(egui::Key::Escape),
            )
        });

        if escape {
            self.active_drag = None;
            return None;
        }

        let over_viewport = pointer_pos
            .zip(viewport_rect)
            .is_some_and(|(p, r)| r.contains(p));
        let over_timeline = pointer_pos
            .zip(timeline_rect)
            .is_some_and(|(p, r)| r.contains(p));

        // Render floating drag ghost & glowing drop-zone border
        let painter = ctx.layer_painter(egui::LayerId::new(
            egui::Order::Tooltip,
            egui::Id::unique("preset_drag_drop_overlay"),
        ));

        if let Some(vr) = viewport_rect {
            if over_viewport {
                let accent = match payload.kind {
                    PresetKind::Mesh => egui::Color32::from_rgb(80, 230, 160),
                    PresetKind::Anim => egui::Color32::from_rgb(90, 180, 255),
                };
                painter.rect_filled(
                    vr,
                    4.0,
                    egui::Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 22),
                );
                painter.rect_stroke(
                    vr,
                    4.0,
                    egui::Stroke::new(3.0, accent),
                    egui::StrokeKind::Inside,
                );
                let hint = match payload.kind {
                    PresetKind::Mesh if shift => "놓으면: 소품으로 붙이기",
                    PresetKind::Mesh => "놓으면: 캐릭터 모델 바꾸기 (Shift: 소품으로 붙이기)",
                    PresetKind::Anim => "놓으면: 이 동작 넣기 (뼈대가 달라도 맞춰 옮김)",
                };
                painter.text(
                    egui::pos2(vr.center().x, vr.min.y + 22.0),
                    egui::Align2::CENTER_TOP,
                    hint,
                    egui::FontId::proportional(14.0),
                    accent,
                );
            }
        }

        if let Some(tr) = timeline_rect {
            if over_timeline && payload.kind == PresetKind::Anim {
                let accent = egui::Color32::from_rgb(255, 196, 64);
                painter.rect_filled(
                    tr,
                    4.0,
                    egui::Color32::from_rgba_unmultiplied(255, 196, 64, 24),
                );
                painter.rect_stroke(
                    tr,
                    4.0,
                    egui::Stroke::new(3.0, accent),
                    egui::StrokeKind::Inside,
                );
                let hint = match timeline_drop_time {
                    Some(t) => format!("놓으면: {:.2}s부터 이 동작으로 부드럽게 잇기", t),
                    None => "놓으면: 타임라인에 이 동작을 부드럽게 잇기".to_string(),
                };
                painter.text(
                    egui::pos2(tr.center().x, tr.min.y + 14.0),
                    egui::Align2::CENTER_TOP,
                    hint,
                    egui::FontId::proportional(13.0),
                    accent,
                );
            }
        }

        if let Some(pos) = pointer_pos {
            let tag = match payload.kind {
                PresetKind::Anim => "[ANIM]",
                PresetKind::Mesh => "[MESH]",
            };
            let label = format!("{tag} {}", payload.name);
            let pill_rect =
                egui::Rect::from_min_size(pos + egui::vec2(14.0, 12.0), egui::vec2(170.0, 26.0));
            painter.rect_filled(
                pill_rect,
                6.0,
                egui::Color32::from_rgba_unmultiplied(24, 28, 38, 235),
            );
            painter.rect_stroke(
                pill_rect,
                6.0,
                egui::Stroke::new(1.5, egui::Color32::from_rgb(120, 190, 255)),
                egui::StrokeKind::Inside,
            );
            painter.text(
                egui::pos2(pill_rect.min.x + 8.0, pill_rect.center().y),
                egui::Align2::LEFT_CENTER,
                label,
                egui::FontId::proportional(12.0),
                egui::Color32::WHITE,
            );
        }

        if released || !primary_down {
            self.active_drag = None;
            if over_timeline && payload.kind == PresetKind::Anim {
                return Some(PresetDrawerAction::ApplyAnim {
                    id: payload.id,
                    stitch_at_time: timeline_drop_time.or(Some(0.0)),
                });
            }
            if over_viewport {
                return match payload.kind {
                    PresetKind::Mesh => Some(PresetDrawerAction::ApplyMesh {
                        id: payload.id,
                        as_prop: shift,
                    }),
                    PresetKind::Anim => Some(PresetDrawerAction::ApplyAnim {
                        id: payload.id,
                        stitch_at_time: None,
                    }),
                };
            }
        }

        None
    }
}

/// The card's X. It erases the preset's file for good, so it asks first; true once confirmed.
fn confirm_delete(ui: &mut egui::Ui) -> bool {
    let button = egui::containers::menu::MenuButton::from_button(egui::Button::new("X").small());
    let (resp, menu) = button.ui(ui, |ui| {
        ui.label(crate::lang::t("이 프리셋을 지울까요? 되돌릴 수 없습니다.", "Delete this preset? This cannot be undone."));
        ui.button(crate::lang::t("지우기", "Delete"))
            .on_hover_text("이 프리셋 파일을 지웁니다. 되돌릴 수 없습니다.")
            .clicked()
    });
    resp.on_hover_text("이 프리셋을 서랍에서 지웁니다. 누르면 한 번 더 묻습니다.");
    menu.is_some_and(|m| m.inner)
}

fn project_normalized_point(p: [f32; 3], yaw: f32, rect: egui::Rect) -> egui::Pos2 {
    let (sy, cy) = yaw.sin_cos();
    let x = p[0] * cy + p[2] * sy;
    let z = -p[0] * sy + p[2] * cy;
    let pitch = 0.22_f32;
    let (sp, cp) = pitch.sin_cos();
    let y = p[1] * cp - z * sp;

    let half_w = rect.width() * 0.42;
    let half_h = rect.height() * 0.42;
    let scale = half_w.min(half_h);
    egui::pos2(rect.center().x + x * scale, rect.center().y - y * scale)
}

fn draw_stick_figure_preview(
    painter: &egui::Painter,
    rect: egui::Rect,
    joints: &[[f32; 3]],
    parents: &[Option<usize>],
    hovered: bool,
) {
    if joints.is_empty() {
        return;
    }
    let yaw = 0.45_f32;
    let bone_color = if hovered {
        egui::Color32::from_rgb(110, 210, 255)
    } else {
        egui::Color32::from_rgb(150, 175, 210)
    };
    let joint_color = if hovered {
        egui::Color32::from_rgb(255, 215, 95)
    } else {
        egui::Color32::from_rgb(195, 210, 230)
    };
    let stroke = egui::Stroke::new(1.5, bone_color);

    for (i, &pt) in joints.iter().enumerate() {
        let p2d = project_normalized_point(pt, yaw, rect);
        if let Some(Some(parent)) = parents.get(i) {
            if let Some(&ppt) = joints.get(*parent) {
                let pp2d = project_normalized_point(ppt, yaw, rect);
                painter.line_segment([pp2d, p2d], stroke);
            }
        }
        painter.circle_filled(p2d, 1.8, joint_color);
    }
}

fn draw_mesh_turntable_preview(
    painter: &egui::Painter,
    rect: egui::Rect,
    segments: &[([f32; 3], [f32; 3])],
    yaw: f32,
    hovered: bool,
) {
    let color = if hovered {
        egui::Color32::from_rgb(100, 230, 175)
    } else {
        egui::Color32::from_rgb(140, 185, 170)
    };
    let stroke = egui::Stroke::new(1.1, color);
    for &(a, b) in segments {
        let pa = project_normalized_point(a, yaw, rect);
        let pb = project_normalized_point(b, yaw, rect);
        painter.line_segment([pa, pb], stroke);
    }
}
