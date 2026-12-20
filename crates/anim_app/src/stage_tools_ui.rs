//! Stage & Director Tools UI:
//! - Grease Pencil (2D per-frame viewport annotation strokes with onion-skinning)
//! - Reference Image Overlay (pinned/floating image with opacity, flip, scale)
//! - Game Camera PiP Split View (3rd-Person Shoulder, Isometric, Top-Down, Side-Scroll, Keyframed CineCam)
//! - NLA Non-Linear Sequencer & 2D Interactive Blend Space (WASD / Joystick preview)

use std::collections::BTreeMap;

use anim_core::{
    BlendSpace2D, BlendSpaceNode, CameraKeyframe, CameraTrack, GameCameraPreset, LayerStack,
    Model, NlaStrip, NlaTimeline, OrbitCamera, Transform,
};
use eframe::egui;
use eframe::egui_wgpu;
use glam::{Mat4, Vec3};

use crate::lang::t;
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
    pip_model_ptr: usize,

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
            pip_model_ptr: 0,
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
        ui.checkbox(&mut self.grease_enabled, t("펜슬", "Draw"))
            .on_hover_text("그리스 펜슬: 3D 뷰포트 위에 프레임별 2D 아크·실루엣 주석 그리기");
        ui.checkbox(&mut self.show_game_cam, t("게임뷰", "GameCam"))
            .on_hover_text("2분할 게임 카메라 미리보기 창(3인칭/쿼터뷰/탑다운/횡스크롤/시네캠)");
        if ui
            .small_button(t("NLA·블렌드", "NLA/BS"))
            .on_hover_text("비선형 시퀀서(NLA) 및 2D 게임 블렌드 스페이스(WASD 전환 테스트) 창 열기")
            .clicked()
        {
            self.show_nla_window = !self.show_nla_window;
        }
        if ui
            .small_button(t("레퍼런스", "Ref"))
            .on_hover_text("레퍼런스 이미지(PNG/JPG) 불러오기 및 오버레이 토글")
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
                        for (lbl, c) in [("빨강", [255, 85, 95]), ("노랑", [255, 220, 75]), ("청록", [70, 230, 245]), ("흰색", [245, 245, 245])] {
                            if ui
                                .selectable_label(self.grease_color == c, lbl)
                                .on_hover_text(format!("그리스 펜슬 선 색상을 {lbl}으로 바꿉니다."))
                                .clicked()
                            {
                                self.grease_color = c;
                            }
                        }
                        ui.checkbox(&mut self.grease_onion, "잔상")
                            .on_hover_text("앞뒤 2프레임에 그린 펜슬 주석을 반투명(파랑/초록) 잔상으로 함께 봅니다.");
                        if ui
                            .small_button("현재 프레임 지우기")
                            .on_hover_text("지금 보고 있는 프레임의 그리스 펜슬 선을 모두 지웁니다.")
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
                if primary_down {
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
                        ui.add(egui::Slider::new(&mut self.ref_opacity, 0.1..=1.0).show_value(false))
                            .on_hover_text("레퍼런스 이미지 투명도를 조절합니다.");
                        ui.checkbox(&mut self.ref_flip_x, "반전")
                            .on_hover_text("레퍼런스 이미지를 좌우로 뒤집어 봅니다.");
                        if ui.small_button("×").on_hover_text("레퍼런스 오버레이를 숨깁니다.").clicked() {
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

    /// Renders a live secondary Game Camera Picture-in-Picture viewport in the bottom-right corner.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_game_cam_pip(
        &mut self,
        ctx: &egui::Context,
        rs: &egui_wgpu::RenderState,
        rect: egui::Rect,
        model: Option<&Model>,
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
        let mptr = model.map_or(0, |m| m as *const Model as usize);
        if mptr != self.pip_model_ptr {
            if let (Some(r), Some(m)) = (&mut self.pip_renderer, model) {
                r.upload_model(&rs.device, &rs.queue, m);
            }
            self.pip_model_ptr = mptr;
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
            ..Default::default()
        };
        if let Some(r) = &self.pip_renderer {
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
                            egui::ComboBox::from_id_salt("game_cam_preset_cb")
                                .selected_text(self.game_cam_preset.label())
                                .width(130.0)
                                .show_ui(ui, |ui| {
                                    for p in GameCameraPreset::ALL {
                                        ui.selectable_value(&mut self.game_cam_preset, p, p.label());
                                    }
                                });
                            if self.game_cam_preset == GameCameraPreset::CineTrack
                                && ui.small_button("◆ 캠 키").on_hover_text("현재 메인 카메라를 시네캠 키로 기록").clicked()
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
                            if ui.small_button("×").on_hover_text("게임 카메라 미리보기 창을 닫습니다.").clicked() {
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
        egui::Window::new(t("NLA 비선형 시퀀서 & 2D 블렌드 스페이스", "NLA Sequencer & 2D Blend Space"))
            .open(&mut open)
            .default_width(380.0)
            .show(ctx, |ui| {
                let Some(model) = model else {
                    ui.label("모델을 먼저 불러오세요.");
                    return;
                };

                // --- 2D Interactive Blend Space (WASD / Joystick) ---
                ui.strong(t("2D 블렌드 스페이스 (WASD / 드래그 전환 테스트)", "2D Blend Space (WASD / Drag)"));
                ui.horizontal(|ui| {
                    ui.checkbox(&mut self.bs_active, t("블렌드 스페이스 미리보기 켜기", "Live Preview"))
                        .on_hover_text("켜면 뷰포트에서 WASD 키나 아래 2D 패드 드래그로 여러 클립 간 실시간 블렌딩을 테스트합니다.");
                    if ui
                        .small_button(t("자동 배치 (현재 클립들)", "Auto-Place Clips"))
                        .on_hover_text("열려 있는 클립들을 대기·걷기·달리기·좌우 이동 위치에 자동으로 배치합니다.")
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
                    let (w, s, a, d) = ctx.input(|i| {
                        (
                            i.key_down(egui::Key::W),
                            i.key_down(egui::Key::S),
                            i.key_down(egui::Key::A),
                            i.key_down(egui::Key::D),
                        )
                    });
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
                    resp.on_hover_text("마우스로 드래그하거나 WASD 키를 눌러 2D 공간의 클립 전환을 실시간으로 확인합니다.");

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
                ui.strong(t("NLA 시퀀서 (비파괴 클립 조립)", "NLA Sequencer"));
                ui.horizontal(|ui| {
                    if ui
                        .small_button(if self.nla_playing { "■ 정지" } else { "▶ NLA 재생" })
                        .on_hover_text("아래에 이어 붙인 NLA 클립 스트립들을 순서대로 재생·미리보기합니다.")
                        .clicked()
                    {
                        self.nla_playing = !self.nla_playing;
                        if self.nla_playing {
                            self.bs_active = false;
                        }
                    }
                    if ui
                        .small_button(t("+ 클립 스트립 추가", "+ Add Strip"))
                        .on_hover_text("NLA 시퀀서에 새 클립 스트립을 추가해 크로스페이드로 이어 붙입니다.")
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
                            .small_button(t("새 클립으로 굽기", "Bake to Clip"))
                            .on_hover_text("조립한 NLA 시퀀스를 하나의 새 애니메이션 클립(NLA_Baked)으로 구워 추가합니다.")
                            .clicked()
                    {
                        baked_clip = Some(self.nla.bake_to_clip("NLA_Baked", &model.skeleton, stacks, 30.0));
                    }
                });

                let mut rem = None;
                for (si, stp) in self.nla.strips.iter_mut().enumerate() {
                    ui.horizontal(|ui| {
                        let cname = stacks.get(stp.clip_index).map(|s| s.base.name.as_str()).unwrap_or("?");
                        egui::ComboBox::from_id_salt(("nla_clip", si))
                            .selected_text(cname)
                            .width(95.0)
                            .show_ui(ui, |ui| {
                                for (i, s) in stacks.iter().enumerate() {
                                    ui.selectable_value(&mut stp.clip_index, i, &s.base.name);
                                }
                            });
                        ui.add(egui::DragValue::new(&mut stp.start_time).speed(0.05).range(0.0..=60.0).prefix("시작 ").suffix("s"))
                            .on_hover_text("이 스트립이 시작되는 NLA 타임라인 시각(초)입니다.");
                        ui.add(egui::DragValue::new(&mut stp.blend_in).speed(0.02).range(0.0..=2.0).prefix("이음 "))
                            .on_hover_text("앞 스트립에서 이 스트립으로 부드럽게 넘어가는 크로스페이드 시간(초)입니다.");
                        ui.add(egui::DragValue::new(&mut stp.speed).speed(0.05).range(0.2..=4.0).suffix("x"))
                            .on_hover_text("이 스트립의 재생 배속입니다(1.0x = 원속).");
                        if ui.small_button("×").on_hover_text("이 스트립을 NLA 시퀀서에서 제거합니다.").clicked() {
                            rem = Some(si);
                        }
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
