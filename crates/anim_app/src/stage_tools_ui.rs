//! Stage & Director Tools UI:
//! - Grease Pencil (2D per-frame viewport annotation strokes with onion-skinning)
//! - Reference Image Overlay (pinned/floating image with opacity, flip, scale)
//! - Game Camera PiP Split View (3rd-Person Shoulder, Isometric, Top-Down, Side-Scroll, Keyframed CineCam)
//! - NLA Non-Linear Sequencer & 2D Interactive Blend Space (WASD / Joystick preview)

use std::collections::BTreeMap;
use std::sync::Arc;

use anim_core::{
    BlendSpace2D, BlendSpaceNode, CameraKeyframe, CameraTrack, GameCameraPreset, LayerStack,
    Model, NlaStrip, NlaTimeline, OrbitCamera, Transform,
};
use eframe::egui;
use eframe::egui_wgpu;
use glam::{Mat4, Vec3};

use crate::lang::{grid_slider, t};
use crate::renderer::{RenderOptions, ViewportRenderer};

#[derive(Debug, Clone)]
pub struct GreaseStroke {
    pub color: [u8; 3],
    pub width: f32,
    /// Normalized `[0..1, 0..1]` viewport points so resizing preserves alignment.
    pub points: Vec<[f32; 2]>,
}

pub struct StageToolsUiState {
    // Grease Pencil
    pub grease_enabled: bool,
    pub grease_onion: bool,
    pub grease_color: [u8; 3],
    pub grease_width: f32,
    pub grease_frames: BTreeMap<i64, Vec<GreaseStroke>>,
    active_stroke: Option<GreaseStroke>,

    // Reference Image Overlay
    pub ref_tex: Option<egui::TextureHandle>,
    pub ref_name: String,
    pub ref_show: bool,
    pub ref_opacity: f32,
    pub ref_scale: f32,
    pub ref_flip_x: bool,

    // Secondary Game Camera PiP Split View
    pub show_game_cam: bool,
    pub game_cam_preset: GameCameraPreset,
    pub camera_track: CameraTrack,
    pip_renderer: Option<ViewportRenderer>,
    pip_tex_id: Option<egui::TextureId>,
    pip_mesh: Option<Arc<()>>,
    pip_props_dirty: bool,

    // NLA & 2D Blend Space Window
    pub show_nla_window: bool,
    pub nla: NlaTimeline,
    pub nla_playing: bool,
    pub nla_time: f64,
    pub blend_space: BlendSpace2D,
    pub bs_active: bool,
    pub bs_cursor: [f32; 2],
    pub bs_phase: f64,
}

impl Default for StageToolsUiState {
    fn default() -> Self {
        Self {
            grease_enabled: false,
            grease_onion: true,
            grease_color: [255, 85, 95],
            grease_width: 2.8,
            grease_frames: BTreeMap::new(),
            active_stroke: None,
            ref_tex: None,
            ref_name: String::new(),
            ref_show: false,
            ref_opacity: 0.45,
            ref_scale: 0.35,
            ref_flip_x: false,
            show_game_cam: false,
            game_cam_preset: GameCameraPreset::ThirdPersonShoulder,
            camera_track: CameraTrack::default(),
            pip_renderer: None,
            pip_tex_id: None,
            pip_mesh: None,
            pip_props_dirty: true,
            show_nla_window: false,
            nla: NlaTimeline::default(),
            nla_playing: false,
            nla_time: 0.0,
            blend_space: BlendSpace2D::default(),
            bs_active: false,
            bs_cursor: [0.0, 0.0],
            bs_phase: 0.0,
        }
    }
}

impl StageToolsUiState {
    pub fn draw_viewport_bar_toggles(&mut self, ui: &mut egui::Ui) {
        ui.checkbox(&mut self.grease_enabled, t("그리기", "Draw"))
            .on_hover_text("켜면 가운데 화면 위에 마우스로 선을 그릴 수 있습니다. 선은 그 프레임에만 남습니다. 손이 지나갈 호나 원하는 자세의 윤곽을 미리 그려 두고 맞출 때 씁니다.");
        ui.checkbox(&mut self.show_game_cam, t("게임 화면", "GameCam"))
            .on_hover_text("화면 구석에 게임 카메라로 본 작은 화면을 띄웁니다. 3인칭, 비스듬히 위, 위에서, 옆에서 보기 중에 고릅니다. 게임에서 동작이 어떻게 보일지 확인할 때 씁니다.");
        if ui
            .small_button(t("NLA·동작 섞기", "NLA/BS"))
            .on_hover_text("여러 동작을 차례로 이어 붙여 보는 창(NLA)과, WASD로 걷기·달리기 같은 동작을 섞어 보는 창을 엽니다. 게임에서 동작이 자연스럽게 바뀌는지 시험할 때 씁니다.")
            .clicked()
        {
            self.show_nla_window = !self.show_nla_window;
        }
        if ui
            .small_button(t("참고 그림", "Ref"))
            .on_hover_text("참고할 그림(PNG/JPG)을 불러와 화면 구석에 띄우거나 숨깁니다. 원화나 사진을 보며 자세를 잡을 때 씁니다.")
            .clicked()
        {
            if self.ref_tex.is_none() {
                if let Some(p) = rfd::FileDialog::new()
                    .add_filter("Image", &["png", "jpg", "jpeg"])
                    .pick_file()
                {
                    if let Ok(img) = image::open(&p) {
                        let rgba = img.to_rgba8();
                        let size = [rgba.width() as usize, rgba.height() as usize];
                        let color = egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw());
                        self.ref_tex = Some(ui.ctx().load_texture("ref_overlay", color, Default::default()));
                        self.ref_name = p.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                        self.ref_show = true;
                    }
                }
            } else {
                self.ref_show = !self.ref_show;
            }
        }
    }

    /// Draws and interacts with Grease Pencil strokes on top of the viewport. Returns `true` when drawing owns the mouse.
    pub fn draw_grease_pencil(
        &mut self,
        ctx: &egui::Context,
        painter: &egui::Painter,
        rect: egui::Rect,
        cur_frame: i64,
        owns_pointer: bool,
    ) -> bool {
        let to_screen = |p: [f32; 2]| {
            egui::pos2(rect.min.x + p[0] * rect.width(), rect.min.y + p[1] * rect.height())
        };
        let to_norm = |p: egui::Pos2| {
            [
                ((p.x - rect.min.x) / rect.width().max(1.0)).clamp(0.0, 1.0),
                ((p.y - rect.min.y) / rect.height().max(1.0)).clamp(0.0, 1.0),
            ]
        };

        // Onion-skin previous/next frame annotations
        if self.grease_onion {
            for (df, col) in [(-2, [80, 140, 255, 55]), (-1, [80, 160, 255, 95]), (1, [80, 230, 140, 95]), (2, [80, 230, 140, 55])] {
                if let Some(strokes) = self.grease_frames.get(&(cur_frame + df)) {
                    for s in strokes {
                        if s.points.len() >= 2 {
                            let pts: Vec<egui::Pos2> = s.points.iter().map(|&p| to_screen(p)).collect();
                            painter.add(egui::Shape::line(
                                pts,
                                egui::Stroke::new(s.width * 0.85, egui::Color32::from_rgba_unmultiplied(col[0], col[1], col[2], col[3])),
                            ));
                        }
                    }
                }
            }
        }

        // Current frame strokes
        if let Some(strokes) = self.grease_frames.get(&cur_frame) {
            for s in strokes {
                if s.points.len() >= 2 {
                    let pts: Vec<egui::Pos2> = s.points.iter().map(|&p| to_screen(p)).collect();
                    painter.add(egui::Shape::line(
                        pts,
                        egui::Stroke::new(s.width, egui::Color32::from_rgb(s.color[0], s.color[1], s.color[2])),
                    ));
                }
            }
        }

        if let Some(ref s) = self.active_stroke {
            if s.points.len() >= 2 {
                let pts: Vec<egui::Pos2> = s.points.iter().map(|&p| to_screen(p)).collect();
                painter.add(egui::Shape::line(
                    pts,
                    egui::Stroke::new(s.width, egui::Color32::from_rgb(s.color[0], s.color[1], s.color[2])),
                ));
            }
        }

        if !self.grease_enabled {
            self.active_stroke = None;
            return false;
        }

        // Floating mini palette bar at top-left of viewport
        let bar_pos = rect.min + egui::vec2(8.0, 8.0);
        egui::Area::new(egui::Id::unique("grease_bar"))
            .fixed_pos(bar_pos)
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label("✏");
                        for (lbl, c) in [(t("빨강", "Red"), [255, 85, 95]), (t("노랑", "Yellow"), [255, 220, 75]), (t("청록", "Cyan"), [70, 230, 245]), (t("흰색", "White"), [245, 245, 245])] {
                            if ui
                                .selectable_label(self.grease_color == c, lbl)
                                .on_hover_text(format!("그리는 선의 색을 {lbl}(으)로 바꿉니다."))
                                .clicked()
                            {
                                self.grease_color = c;
                            }
                        }
                        ui.checkbox(&mut self.grease_onion, t("잔상", "Onion"))
                            .on_hover_text("앞뒤 2프레임에 그린 선을 흐린 파랑·초록으로 함께 보여 줍니다. 선이 프레임마다 어떻게 이어지는지 볼 때 씁니다.");
                        if ui
                            .small_button(t("이 프레임 지우기", "Clear Frame"))
                            .on_hover_text("지금 프레임에 그린 선을 모두 지웁니다. 다른 프레임의 선은 남습니다.")
                            .clicked()
                        {
                            self.grease_frames.remove(&cur_frame);
                        }
                    });
                });
            });

        let pointer = ctx.input(|i| i.pointer.hover_pos());
        let primary_down = ctx.input(|i| i.pointer.primary_down());
        let alt_down = ctx.input(|i| i.modifiers.alt);
        if alt_down {
            return false;
        }
        if let Some(mp) = pointer {
            if rect.contains(mp) && mp.y > rect.min.y + 42.0 {
                if primary_down && owns_pointer {
                    let norm = to_norm(mp);
                    match &mut self.active_stroke {
                        Some(st) => {
                            if st.points.last().is_none_or(|&l| (l[0] - norm[0]).hypot(l[1] - norm[1]) > 0.003) {
                                st.points.push(norm);
                            }
                        }
                        None => {
                            self.active_stroke = Some(GreaseStroke {
                                color: self.grease_color,
                                width: self.grease_width,
                                points: vec![norm],
                            });
                        }
                    }
                    return true;
                } else if let Some(done) = self.active_stroke.take() {
                    if done.points.len() >= 2 {
                        self.grease_frames.entry(cur_frame).or_default().push(done);
                    }
                }
            }
        }
        self.grease_enabled
    }

    /// Draws the semi-transparent reference image overlay in the top-right corner of the viewport.
    pub fn draw_reference_overlay(&mut self, ctx: &egui::Context, rect: egui::Rect) {
        if !self.ref_show {
            return;
        }
        let Some(tex) = &self.ref_tex else { return };
        let tex_size = tex.resolution_vec2();
        let max_w = rect.width() * self.ref_scale.clamp(0.15, 0.85);
        let aspect = (tex_size.y / tex_size.x.max(1.0)).clamp(0.2, 4.0);
        let draw_size = egui::vec2(max_w, max_w * aspect);
        let pos = egui::pos2(rect.max.x - draw_size.x - 10.0, rect.min.y + 10.0);
        egui::Area::new(egui::Id::unique("ref_overlay_area"))
            .fixed_pos(pos)
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.small(format!("🖼 {}", self.ref_name));
                        ui.add(egui::Slider::new(&mut self.ref_opacity, 0.1..=1.0).clamping(egui::SliderClamping::Edits).show_value(false))
                            .on_hover_text("참고 그림을 얼마나 진하게 보일지 정합니다. 왼쪽으로 끌면 흐려집니다.");
                        ui.checkbox(&mut self.ref_flip_x, t("좌우 뒤집기", "Flip"))
                            .on_hover_text("참고 그림을 좌우로 뒤집어 보여 줍니다. 그림과 캐릭터가 반대쪽을 볼 때 씁니다.");
                        if ui.small_button("×").on_hover_text("참고 그림을 숨깁니다. 위의 '참고 그림' 버튼으로 다시 띄울 수 있습니다.").clicked() {
                            self.ref_show = false;
                        }
                    });
                    let uv = if self.ref_flip_x {
                        egui::Rect::from_min_max(egui::pos2(1.0, 0.0), egui::pos2(0.0, 1.0))
                    } else {
                        egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0))
                    };
                    let tint = egui::Color32::from_white_alpha((self.ref_opacity * 255.0) as u8);
                    let (r, _) = ui.allocate_exact_size(draw_size, egui::Sense::hover());
                    ui.painter().image(tex.id(), r, uv, tint);
                });
            });
    }

    pub(crate) fn props_changed(&mut self) {
        self.pip_props_dirty = true;
    }

    // Each parked room retains its own PiP renderer, including its uploaded mesh.
    pub(crate) fn take_pip_uploads(&mut self, mesh: &Arc<()>) -> (bool, bool) {
        let changed = !self.pip_mesh.as_ref().is_some_and(|prev| Arc::ptr_eq(prev, mesh));
        if changed {
            self.pip_mesh = Some(mesh.clone());
        }
        (changed, std::mem::take(&mut self.pip_props_dirty))
    }

    #[cfg(test)]
    pub(crate) fn pip_pixels(&self, rs: &egui_wgpu::RenderState) -> Vec<u8> {
        self.pip_renderer.as_ref().unwrap().readback_rgba(&rs.device, &rs.queue)
    }

    /// Renders a live secondary Game Camera Picture-in-Picture viewport in the bottom-right corner.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_game_cam_pip(
        &mut self,
        ctx: &egui::Context,
        rs: &egui_wgpu::RenderState,
        rect: egui::Rect,
        model: Option<&Model>,
        mesh_identity: &Arc<()>,
        props: &[anim_core::AttachedProp],
        stack: Option<&LayerStack>,
        world_mats: &[Mat4],
        skin_mats: &[Mat4],
        base_opts: &RenderOptions,
        main_cam: &OrbitCamera,
        play_time: f64,
    ) {
        if !self.show_game_cam {
            return;
        }
        let pip_w = 280u32;
        let pip_h = 170u32;
        if self.pip_renderer.is_none() {
            let r = ViewportRenderer::new(&rs.device, &rs.queue, pip_w, pip_h);
            let tid = rs.renderer.write().register_native_texture(
                &rs.device,
                r.color_view(),
                egui_wgpu::wgpu::FilterMode::Linear,
            );
            self.pip_renderer = Some(r);
            self.pip_tex_id = Some(tid);
        }
        let (mesh_changed, props_changed) = self.take_pip_uploads(mesh_identity);
        if let Some(r) = &mut self.pip_renderer {
            if mesh_changed {
                if let Some(model) = model {
                    r.upload_model(&rs.device, &rs.queue, model);
                } else {
                    r.clear_model();
                }
            }
            if props_changed {
                r.upload_props(&rs.device, &rs.queue, props);
            }
        }

        let mut cam = main_cam.clone();
        let center = model
            .map(|m| (m.bounds_min + m.bounds_max) * 0.5)
            .unwrap_or(Vec3::new(0.0, 0.9, 0.0));
        match self.game_cam_preset {
            GameCameraPreset::ThirdPersonShoulder => {
                cam.target = center + Vec3::new(0.25, 0.2, 0.0);
                cam.yaw = std::f32::consts::PI + 0.18;
                cam.pitch = 0.16;
                cam.distance = 2.8;
            }
            GameCameraPreset::Isometric => {
                cam.target = center;
                cam.yaw = 0.785;
                cam.pitch = 0.62;
                cam.distance = 5.2;
            }
            GameCameraPreset::TopDown => {
                cam.target = center;
                cam.yaw = 0.0;
                cam.pitch = 1.38;
                cam.distance = 5.0;
            }
            GameCameraPreset::SideScroller => {
                cam.target = center;
                cam.yaw = std::f32::consts::FRAC_PI_2;
                cam.pitch = 0.05;
                cam.distance = 3.8;
            }
            GameCameraPreset::CineTrack => {
                if let Some(k) = self.camera_track.sample(play_time) {
                    cam.yaw = k.yaw;
                    cam.pitch = k.pitch;
                    cam.distance = k.distance;
                    cam.target = k.target;
                }
            }
        }

        let pip_opts = RenderOptions {
            show_mesh: true,
            show_bones: false,
            show_grid: true,
            silhouette: base_opts.silhouette,
            shading_mode: base_opts.shading_mode,
            show_floor_shadow: base_opts.show_floor_shadow,
            use_dqs: base_opts.use_dqs,
            floor_y: base_opts.floor_y,
            prop_skins: base_opts.prop_skins.clone(),
            ..Default::default()
        };
        if let Some(r) = &mut self.pip_renderer {
            if let Some(m) = model {
                r.show_morphs(&rs.queue, m, stack, play_time);
            }
            r.render(
                &rs.device,
                &rs.queue,
                cam.view_proj(pip_w as f32 / pip_h as f32),
                cam.eye(),
                model,
                world_mats,
                skin_mats,
                &pip_opts,
            );
        }

        if let Some(tid) = self.pip_tex_id {
            let pos = egui::pos2(rect.max.x - pip_w as f32 - 14.0, rect.max.y - pip_h as f32 - 42.0);
            egui::Area::new(egui::Id::unique("game_cam_pip"))
                .fixed_pos(pos)
                .show(ctx, |ui| {
                    egui::Frame::popup(ui.style()).show(ui, |ui| {
                        ui.horizontal(|ui| {
                            crate::lang::sticky_combo("game_cam_preset_cb", t(self.game_cam_preset.label(), self.game_cam_preset.label_en()), 130.0)
                                .show_ui(ui, |ui| {
                                    for p in GameCameraPreset::ALL {
                                        ui.selectable_value(&mut self.game_cam_preset, p, t(p.label(), p.label_en()));
                                    }
                                })
                                .response
                                .on_hover_text("작은 화면의 카메라 위치를 고릅니다. 만들 게임과 같은 시점으로 맞춰 동작이 잘 보이는지 봅니다.");
                            if self.game_cam_preset == GameCameraPreset::CineTrack
                                && ui.small_button(t("◆ 카메라 키", "◆ Cam Key")).on_hover_text("지금 가운데 화면의 카메라 위치를 이 시각의 키로 저장합니다. 키를 여러 개 찍으면 작은 화면의 카메라가 그 사이를 따라 움직입니다.").clicked()
                            {
                                self.camera_track.upsert(
                                    CameraKeyframe {
                                        time: play_time,
                                        yaw: main_cam.yaw,
                                        pitch: main_cam.pitch,
                                        distance: main_cam.distance,
                                        target: main_cam.target,
                                        fov_deg: 45.0,
                                    },
                                    1e-3,
                                );
                            }
                            if ui.small_button("×").on_hover_text("게임 카메라로 본 작은 화면을 닫습니다.").clicked() {
                                self.show_game_cam = false;
                            }
                        });
                        ui.image(egui::load::SizedTexture::new(tid, egui::vec2(pip_w as f32, pip_h as f32)));
                    });
                });
        }
    }

    /// Draws the floating NLA Sequencer & 2D Interactive Blend Space window.
    /// Returns `(override_pose, optional_baked_clip)`.
    pub fn draw_nla_and_blendspace_window(
        &mut self,
        ctx: &egui::Context,
        model: Option<&Model>,
        stacks: &[LayerStack],
        dt: f64,
    ) -> (Option<Vec<Transform>>, Option<anim_core::Clip>) {
        let mut override_pose = None;
        let mut baked_clip = None;
        if !self.show_nla_window {
            return (None, None);
        }

        let mut open = self.show_nla_window;
        egui::Window::new(t("NLA 동작 잇기 · 2D 동작 섞기", "NLA Sequencer & 2D Blend Space"))
            .open(&mut open)
            .default_width(380.0)
            .show(ctx, |ui| {
                let Some(model) = model else {
                    ui.label("모델을 먼저 불러오세요.");
                    return;
                };

                // --- 2D Interactive Blend Space (WASD / Joystick) ---
                ui.strong(t("2D 동작 섞기 (WASD나 끌기로 시험)", "2D Blend Space (WASD / Drag)"));
                ui.horizontal(|ui| {
                    ui.checkbox(&mut self.bs_active, t("동작 섞기 미리보기 켜기", "Live Preview"))
                        .on_hover_text("켜면 WASD를 누르거나 아래 네모 판을 끌 때 그 방향에 맞는 동작들이 섞여 재생됩니다. 게임에서 걷다가 달리거나 옆으로 갈 때 자연스럽게 바뀌는지 볼 때 씁니다.");
                    if ui
                        .small_button(t("동작 알아서 놓기", "Auto-Place Clips"))
                        .on_hover_text("동작 목록의 앞에서부터 다섯 개를 판 위의 대기, 걷기, 달리기, 왼쪽 옆걸음, 오른쪽 옆걸음 자리에 차례로 놓습니다. 동작 순서를 그렇게 맞춰 두고 누르면 됩니다.")
                        .clicked()
                    {
                        self.blend_space.nodes.clear();
                        let spots = [(0.0, 0.0), (0.0, 0.5), (0.0, 1.0), (-1.0, 0.5), (1.0, 0.5)];
                        for (i, &(x, y)) in spots.iter().enumerate() {
                            if i < stacks.len() {
                                self.blend_space.nodes.push(BlendSpaceNode { clip_index: i, x, y });
                            }
                        }
                    }
                });

                if self.bs_active {
                    // WASD keyboard drive!
                    let [w,s,a,d] = blend_keys(ctx);
                    let tx = (if d { 1.0 } else { 0.0 }) - (if a { 1.0 } else { 0.0 });
                    let ty = (if w { 1.0 } else { 0.0 }) - (if s { 1.0 } else { 0.0 });
                    if w || s || a || d {
                        let k = (dt as f32 * 6.0).clamp(0.0, 1.0);
                        self.bs_cursor[0] += (tx - self.bs_cursor[0]) * k;
                        self.bs_cursor[1] += (ty - self.bs_cursor[1]) * k;
                    }
                    self.bs_phase = (self.bs_phase + dt * 1.1) % 1.0;

                    let (pad, resp) = ui.allocate_exact_size(egui::vec2(170.0, 110.0), egui::Sense::click_and_drag());
                    let p = ui.painter_at(pad);
                    p.rect_filled(pad, 4.0, egui::Color32::from_rgb(20, 24, 32));
                    p.line_segment([egui::pos2(pad.center().x, pad.min.y), egui::pos2(pad.center().x, pad.max.y)], egui::Stroke::new(1.0, egui::Color32::from_rgb(55, 62, 78)));
                    p.line_segment([egui::pos2(pad.min.x, pad.center().y), egui::pos2(pad.max.x, pad.center().y)], egui::Stroke::new(1.0, egui::Color32::from_rgb(55, 62, 78)));
                    if resp.dragged() || resp.clicked() {
                        if let Some(mp) = resp.interact_pointer_pos() {
                            self.bs_cursor[0] = (((mp.x - pad.min.x) / pad.width()) * 2.0 - 1.0).clamp(-1.0, 1.0);
                            self.bs_cursor[1] = (1.0 - ((mp.y - pad.min.y) / pad.height()) * 2.0).clamp(-1.0, 1.0);
                        }
                    }
                    for n in &self.blend_space.nodes {
                        let nx = pad.min.x + (n.x * 0.5 + 0.5) * pad.width();
                        let ny = pad.min.y + (0.5 - n.y * 0.5) * pad.height();
                        p.circle_filled(egui::pos2(nx, ny), 4.0, egui::Color32::from_rgb(95, 200, 255));
                    }
                    let cx = pad.min.x + (self.bs_cursor[0] * 0.5 + 0.5) * pad.width();
                    let cy = pad.min.y + (0.5 - self.bs_cursor[1] * 0.5) * pad.height();
                    p.circle_filled(egui::pos2(cx, cy), 6.0, egui::Color32::from_rgb(255, 195, 50));
                    resp.on_hover_text("점을 끌거나 WASD를 누르면 점과 가까운 자리의 동작들이 섞여 재생됩니다.");

                    override_pose = Some(self.blend_space.evaluate(
                        &model.skeleton,
                        stacks,
                        self.bs_cursor[0],
                        self.bs_cursor[1],
                        self.bs_phase,
                    ));
                    ctx.request_repaint();
                }

                ui.separator();

                // --- Non-Linear Animation Sequencer (NLA) ---
                ui.strong(t("NLA 동작 잇기 (원래 동작은 그대로)", "NLA Sequencer"));
                ui.horizontal(|ui| {
                    if ui
                        .small_button(if self.nla_playing { t("■ 정지", "■ Stop") } else { t("▶ 이어서 재생", "▶ Play NLA") })
                        .on_hover_text("아래에 이어 붙인 동작들을 차례대로 재생해 봅니다. 동작이 매끄럽게 넘어가는지 볼 때 씁니다.")
                        .clicked()
                    {
                        self.nla_playing = !self.nla_playing;
                        if self.nla_playing {
                            self.bs_active = false;
                        }
                    }
                    if ui
                        .small_button(t("+ 동작 칸 더하기", "+ Add Strip"))
                        .on_hover_text("맨 끝에 동작 칸을 하나 더합니다. 앞 동작과 조금 겹쳐 부드럽게 이어집니다.")
                        .clicked()
                        && !stacks.is_empty()
                    {
                        let start = self.nla.strips.last().map_or(0.0, |s| (s.end_time(stacks) - 0.15).max(0.0));
                        let ci = self.nla.strips.len() % stacks.len();
                        self.nla.strips.push(NlaStrip {
                            clip_index: ci,
                            start_time: start,
                            speed: 1.0,
                            repeats: 1.0,
                            blend_in: 0.15,
                            blend_out: 0.0,
                            weight: 1.0,
                            bone_mask: Vec::new(),
                        });
                    }
                    if !self.nla.strips.is_empty()
                        && ui
                            .small_button(t("새 클립으로 합치기", "Bake to Clip"))
                            .on_hover_text("이어 붙인 동작들을 하나의 새 동작으로 합쳐 목록에 더합니다. 표정도 함께 들어갑니다. 원래 동작들은 그대로 남습니다. 내보내거나 더 고칠 때 씁니다.")
                            .clicked()
                    {
                        let fps = self.nla.strips.iter().filter_map(|s| stacks.get(s.clip_index)).map(|s| s.fps()).fold(0.0, f32::max);
                        let fps = if fps > 0.0 { fps } else { 60.0 };
                        baked_clip = Some(self.nla.bake_to_clip("NLA_Baked", &model.skeleton, stacks, fps));
                    }
                });

                let mut rem = None;
                for (si, stp) in self.nla.strips.iter_mut().enumerate() {
                    ui.group(|ui| {
                        ui.horizontal(|ui| {
                            let cname = stacks.get(stp.clip_index).map(|s| s.base.name.as_str()).unwrap_or("?");
                            crate::lang::sticky_combo(("nla_clip", si), cname, 130.0)
                                .show_ui(ui, |ui| {
                                    for (i, s) in stacks.iter().enumerate() {
                                        ui.selectable_value(&mut stp.clip_index, i, &s.base.name);
                                    }
                                })
                                .response
                                .on_hover_text("이 구간에 재생할 클립을 고릅니다.");
                            if ui.small_button("×").on_hover_text("이 클립 구간을 목록에서 뺍니다.").clicked() {
                                rem = Some(si);
                            }
                        });
                        egui::Grid::new(("nla_strip_grid", si))
                            .num_columns(3)
                            .spacing([6.0, 3.0])
                            .show(ui, |ui| {
                                grid_slider(
                                    ui,
                                    t("시작", "Start"),
                                    &mut stp.start_time,
                                    0.0..=60.0,
                                    egui::SliderClamping::Never,
                                    Some(2),
                                    false,
                                    "s",
                                    "이 동작이 몇 초부터 재생될지 정합니다.",
                                );
                                grid_slider(
                                    ui,
                                    t("겹치는 길이", "Blend"),
                                    &mut stp.blend_in,
                                    0.0..=2.0,
                                    egui::SliderClamping::Edits,
                                    Some(2),
                                    false,
                                    "s",
                                    "앞 동작에서 이 동작으로 부드럽게 넘어가는 시간입니다.",
                                );
                                grid_slider(
                                    ui,
                                    t("빠르기", "Speed"),
                                    &mut stp.speed,
                                    0.2..=4.0,
                                    egui::SliderClamping::Edits,
                                    Some(2),
                                    false,
                                    "x",
                                    "이 동작의 재생 배속입니다. 1.0이면 원래 속도입니다.",
                                );
                            });
                    });
                }
                if let Some(ri) = rem {
                    self.nla.strips.remove(ri);
                }

                if self.nla_playing && !self.nla.strips.is_empty() {
                    let dur = self.nla.duration(stacks);
                    self.nla_time = (self.nla_time + dt) % dur;
                    override_pose = Some(self.nla.evaluate(&model.skeleton, stacks, self.nla_time));
                    ctx.request_repaint();
                }
            });
        self.show_nla_window = open;
        (override_pose, baked_clip)
    }
}

fn blend_keys(ctx: &egui::Context) -> [bool; 4] {
    if ctx.egui_wants_keyboard_input() {
        return [false; 4];
    }
    ctx.input_mut(|i| {
        if !i.modifiers.is_none() {
            return [false; 4];
        }
        [egui::Key::W, egui::Key::S, egui::Key::A, egui::Key::D].map(|key| {
            let down = i.key_down(key);
            i.consume_key(egui::Modifiers::NONE, key);
            down
        })
    })
}

#[test]
fn gui_40_blend_keys_respect_text_focus_and_consume_shortcuts() {
    for typing in [true, false] {
        let ctx = egui::Context::default();
        let event = egui::Event::Key {
            key: egui::Key::A,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Default::default(),
        };
        let input = egui::RawInput { events: vec![event], ..Default::default() };
        ctx.run_ui(input, |ui| {
            if typing {
                ui.text_edit_singleline(&mut String::new()).request_focus();
            }
            assert_eq!(blend_keys(&ctx)[2], !typing);
            assert_eq!(ctx.input(crate::shortcuts::pressed_chords).is_empty(), !typing);
        })
        .textures_delta
        .clear();
    }
}
