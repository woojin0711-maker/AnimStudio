use std::path::{Path, PathBuf};
use std::time::Instant;

use anim_core::{
    load_clips_for_skeleton, load_model, sample_pose, Model, OrbitCamera,
};
use eframe::egui;
use eframe::egui_wgpu;
use glam::{EulerRot, Mat4};

use crate::renderer::{RenderOptions, ViewportRenderer};

pub struct AnimApp {
    model: Option<Model>,
    renderer: ViewportRenderer,
    viewport_tex_id: Option<egui::TextureId>,
    camera: OrbitCamera,
    render_opts: RenderOptions,

    active_clip: Option<usize>,
    playing: bool,
    looping: bool,
    play_time: f64,
    last_frame: Instant,
    fps_smooth: f32,

    bone_filter: String,
    status_msg: String,
}

impl AnimApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        initial_model: Option<PathBuf>,
        initial_anim: Option<PathBuf>,
    ) -> Self {
        let render_state = cc
            .wgpu_render_state
            .as_ref()
            .expect("AnimStudio requires eframe wgpu backend");

        let renderer = ViewportRenderer::new(&render_state.device, &render_state.queue, 1280, 720);
        let tex_id = render_state.renderer.write().register_native_texture(
            &render_state.device,
            renderer.color_view(),
            egui_wgpu::wgpu::FilterMode::Linear,
        );

        let mut app = Self {
            model: None,
            renderer,
            viewport_tex_id: Some(tex_id),
            camera: OrbitCamera::default(),
            render_opts: RenderOptions::default(),
            active_clip: None,
            playing: false,
            looping: true,
            play_time: 0.0,
            last_frame: Instant::now(),
            fps_smooth: 60.0,
            bone_filter: String::new(),
            status_msg: "GLB 또는 FBX 파일을 열거나 뷰포트로 드래그하세요.".to_string(),
        };

        if let Some(p) = initial_model {
            app.open_model_file(&p, render_state);
        }
        if let Some(a) = initial_anim {
            app.open_anim_file(&a);
        }
        app
    }

    fn open_model_file(&mut self, path: &Path, render_state: &egui_wgpu::RenderState) {
        match load_model(path) {
            Ok(model) => {
                self.renderer
                    .upload_model(&render_state.device, &render_state.queue, &model);
                self.camera.frame_bounds(model.bounds_min, model.bounds_max);
                self.active_clip = if model.clips.is_empty() { None } else { Some(0) };
                self.playing = !model.clips.is_empty();
                self.play_time = 0.0;
                self.render_opts.selected_bone = None;
                self.status_msg = format!(
                    "로드 완료: {} (본 {}, 정점 {}, 클립 {})",
                    model.name,
                    model.skeleton.bones.len(),
                    model.total_vertices(),
                    model.clips.len()
                );
                self.model = Some(model);
            }
            Err(e) => {
                self.status_msg = format!("모델 로드 실패: {e}");
            }
        }
    }

    fn open_anim_file(&mut self, path: &Path) {
        let Some(model) = &mut self.model else {
            self.status_msg = "먼저 캐릭터 모델을 불러오세요.".to_string();
            return;
        };
        match load_clips_for_skeleton(path, &model.skeleton) {
            Ok(new_clips) if !new_clips.is_empty() => {
                let first_new = model.clips.len();
                let count = new_clips.len();
                model.clips.extend(new_clips);
                self.active_clip = Some(first_new);
                self.play_time = 0.0;
                self.playing = true;
                self.status_msg = format!("애니메이션 {count}개 추가 완료");
            }
            Ok(_) => {
                self.status_msg = "일치하는 본 트랙이 있는 애니메이션이 없습니다.".to_string();
            }
            Err(e) => {
                self.status_msg = format!("애니메이션 로드 실패: {e}");
            }
        }
    }

    fn current_pose_matrices(&self) -> (Vec<Mat4>, Vec<Mat4>) {
        let Some(model) = &self.model else {
            return (Vec::new(), Vec::new());
        };
        let pose = match self.active_clip.and_then(|idx| model.clips.get(idx)) {
            Some(clip) => sample_pose(&model.skeleton, clip, self.play_time),
            None => model.skeleton.rest_pose(),
        };
        let world = model.skeleton.compute_world_matrices(&pose);
        let skin = world
            .iter()
            .zip(model.skeleton.bones.iter())
            .map(|(&w, b)| w * b.inverse_bind)
            .collect();
        (world, skin)
    }
}

impl eframe::App for AnimApp {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let now = Instant::now();
        let dt = (now - self.last_frame).as_secs_f64().clamp(0.0, 0.1);
        self.last_frame = now;
        if dt > 1e-5 {
            let inst_fps = (1.0 / dt) as f32;
            self.fps_smooth = self.fps_smooth * 0.9 + inst_fps * 0.1;
        }

        // Handle dropped files
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .collect()
        });
        if let Some(render_state) = frame.wgpu_render_state() {
            for path in dropped {
                self.open_model_file(&path, render_state);
            }
        }

        // Advance playback
        if self.playing {
            if let Some(clip) = self
                .model
                .as_ref()
                .and_then(|m| self.active_clip.and_then(|i| m.clips.get(i)))
            {
                if clip.duration > 0.0 {
                    self.play_time += dt;
                    if self.play_time >= clip.duration {
                        if self.looping {
                            self.play_time %= clip.duration;
                        } else {
                            self.play_time = clip.duration;
                            self.playing = false;
                        }
                    }
                    ctx.request_repaint();
                }
            }
        }

        // Keyboard shortcuts when not editing text
        if !ctx.egui_wants_keyboard_input() {
            if ctx.input(|i| i.key_pressed(egui::Key::Space)) && self.active_clip.is_some() {
                self.playing = !self.playing;
            }
            if ctx.input(|i| i.key_pressed(egui::Key::F)) {
                if let Some(m) = &self.model {
                    self.camera.frame_bounds(m.bounds_min, m.bounds_max);
                }
            }
        }

        // Top menu bar
        egui::Panel::top("top_bar").show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.heading("AnimStudio");
                ui.separator();

                if ui.button("Open Model (GLB/FBX)").clicked() {
                    if let Some(path) = rfd::FileDialog::new()
                        .add_filter("3D Model", &["glb", "gltf", "fbx"])
                        .pick_file()
                    {
                        if let Some(rs) = frame.wgpu_render_state() {
                            self.open_model_file(&path, rs);
                        }
                    }
                }

                let has_model = self.model.is_some();
                if ui
                    .add_enabled(has_model, egui::Button::new("Load Anim (FBX/GLB)"))
                    .clicked()
                {
                    if let Some(path) = rfd::FileDialog::new()
                        .add_filter("Animation", &["fbx", "glb", "gltf"])
                        .pick_file()
                    {
                        self.open_anim_file(&path);
                    }
                }

                ui.separator();
                ui.checkbox(&mut self.render_opts.show_mesh, "Mesh");
                ui.checkbox(&mut self.render_opts.show_bones, "Bones");
                ui.checkbox(&mut self.render_opts.show_grid, "Grid");
                ui.checkbox(&mut self.render_opts.silhouette, "Silhouette");
                ui.separator();

                if ui
                    .add_enabled(has_model, egui::Button::new("Reset Camera (F)"))
                    .clicked()
                {
                    if let Some(m) = &self.model {
                        self.camera.frame_bounds(m.bounds_min, m.bounds_max);
                    }
                }

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(&self.status_msg);
                });
            });
        });

        // Bottom timeline bar
        egui::Panel::bottom("timeline_bar")
            .min_size(64.0)
            .show(ui, |ui| {
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    let clip_label = self
                        .model
                        .as_ref()
                        .and_then(|m| self.active_clip.and_then(|i| m.clips.get(i)))
                        .map(|c| c.name.as_str())
                        .unwrap_or("Bind Pose");

                    egui::ComboBox::from_id_salt("clip_select")
                        .selected_text(clip_label)
                        .width(200.0)
                        .show_ui(ui, |ui| {
                            if ui
                                .selectable_value(&mut self.active_clip, None, "Bind Pose")
                                .clicked()
                            {
                                self.playing = false;
                                self.play_time = 0.0;
                            }
                            if let Some(m) = &self.model {
                                for (idx, clip) in m.clips.iter().enumerate() {
                                    if ui
                                        .selectable_value(
                                            &mut self.active_clip,
                                            Some(idx),
                                            &clip.name,
                                        )
                                        .clicked()
                                    {
                                        self.play_time = 0.0;
                                    }
                                }
                            }
                        });

                    let has_clip = self.active_clip.is_some();
                    let play_txt = if self.playing { "Pause (Space)" } else { "Play (Space)" };
                    if ui.add_enabled(has_clip, egui::Button::new(play_txt)).clicked() {
                        self.playing = !self.playing;
                    }
                    ui.checkbox(&mut self.looping, "Loop");

                    if let Some(clip) = self
                        .model
                        .as_ref()
                        .and_then(|m| self.active_clip.and_then(|i| m.clips.get(i)))
                    {
                        let dur = clip.duration.max(1e-4);
                        let slider = egui::Slider::new(&mut self.play_time, 0.0..=dur)
                            .show_value(false)
                            .trailing_fill(true);
                        if ui.add_sized([ui.available_width() - 210.0, 20.0], slider).changed() {
                            self.playing = false;
                        }
                        let frame_idx = (self.play_time * clip.fps as f64).round() as i32;
                        let total_frames = (dur * clip.fps as f64).round() as i32;
                        ui.label(format!(
                            "{:.2}s / {:.2}s  (F {frame_idx}/{total_frames} @ {:.0}fps)",
                            self.play_time, clip.duration, clip.fps
                        ));
                    } else {
                        ui.label("0.00s / 0.00s");
                    }
                });
            });

        // Left bone outliner & inspector
        egui::Panel::left("outliner_panel")
            .default_size(270.0)
            .show(ui, |ui| {
                ui.heading("Skeleton");
                ui.horizontal(|ui| {
                    ui.label("Search:");
                    ui.text_edit_singleline(&mut self.bone_filter);
                });
                ui.separator();

                let avail_h = (ui.available_height() - 125.0).max(120.0);
                egui::ScrollArea::vertical()
                    .max_height(avail_h)
                    .show(ui, |ui| {
                        if let Some(model) = &self.model {
                            let filter = self.bone_filter.trim().to_ascii_lowercase();
                            if filter.is_empty() {
                                let mut children: Vec<Vec<usize>> =
                                    vec![Vec::new(); model.skeleton.bones.len()];
                                let mut roots = Vec::new();
                                for (i, b) in model.skeleton.bones.iter().enumerate() {
                                    match b.parent {
                                        Some(p) => children[p].push(i),
                                        None => roots.push(i),
                                    }
                                }
                                for r in roots {
                                    draw_bone_tree(
                                        ui,
                                        model,
                                        &children,
                                        r,
                                        &mut self.render_opts.selected_bone,
                                    );
                                }
                            } else {
                                for (i, b) in model.skeleton.bones.iter().enumerate() {
                                    if b.name.to_ascii_lowercase().contains(&filter) {
                                        let sel = self.render_opts.selected_bone == Some(i);
                                        if ui.selectable_label(sel, &b.name).clicked() {
                                            self.render_opts.selected_bone = Some(i);
                                        }
                                    }
                                }
                            }
                        } else {
                            ui.label("로드된 모델이 없습니다.");
                        }
                    });

                ui.separator();
                ui.heading("Bone Inspector");
                if let (Some(model), Some(bi)) = (&self.model, self.render_opts.selected_bone) {
                    if let Some(bone) = model.skeleton.bones.get(bi) {
                        let pose = match self.active_clip.and_then(|ci| model.clips.get(ci)) {
                            Some(c) => sample_pose(&model.skeleton, c, self.play_time),
                            None => model.skeleton.rest_pose(),
                        };
                        let tf = pose.get(bi).copied().unwrap_or(bone.rest_local);
                        let (rx, ry, rz) = tf.rotation.to_euler(EulerRot::XYZ);
                        ui.label(format!("Name: {}", bone.name));
                        ui.monospace(format!(
                            "T: [{:.3}, {:.3}, {:.3}]",
                            tf.translation.x, tf.translation.y, tf.translation.z
                        ));
                        ui.monospace(format!(
                            "R: [{:.1}°, {:.1}°, {:.1}°]",
                            rx.to_degrees(),
                            ry.to_degrees(),
                            rz.to_degrees()
                        ));
                        ui.monospace(format!(
                            "S: [{:.3}, {:.3}, {:.3}]",
                            tf.scale.x, tf.scale.y, tf.scale.z
                        ));
                    }
                } else {
                    ui.label("본을 선택하면 로컬 T/R/S를 표시합니다.");
                }
            });

        // Central 3D viewport
        egui::CentralPanel::no_frame()
            .show(ui, |ui| {
                let avail = ui.available_size();
                let ppp = ctx.pixels_per_point();
                let px_w = ((avail.x * ppp).round() as u32).max(1);
                let px_h = ((avail.y * ppp).round() as u32).max(1);

                if let (Some(render_state), Some(tex_id)) =
                    (frame.wgpu_render_state(), self.viewport_tex_id)
                {
                    if self.renderer.resize(&render_state.device, px_w, px_h) {
                        render_state
                            .renderer
                            .write()
                            .update_egui_texture_from_wgpu_texture(
                                &render_state.device,
                                self.renderer.color_view(),
                                egui_wgpu::wgpu::FilterMode::Linear,
                                tex_id,
                            );
                    }

                    let (world_mats, skin_mats) = self.current_pose_matrices();
                    let aspect = (px_w as f32) / (px_h as f32).max(1.0);
                    self.renderer.render(
                        &render_state.device,
                        &render_state.queue,
                        self.camera.view_proj(aspect),
                        self.camera.eye(),
                        self.model.as_ref(),
                        &world_mats,
                        &skin_mats,
                        &self.render_opts,
                    );

                    let response = ui.add(
                        egui::Image::from_texture(egui::load::SizedTexture::new(tex_id, avail))
                            .sense(egui::Sense::click_and_drag()),
                    );

                    let shift = ctx.input(|i| i.modifiers.shift);
                    if response.dragged_by(egui::PointerButton::Secondary)
                        || response.dragged_by(egui::PointerButton::Middle)
                    {
                        let delta = response.drag_delta();
                        if shift {
                            self.camera.pan(delta.x, delta.y);
                        } else {
                            self.camera.orbit(delta.x, delta.y);
                        }
                    }
                    if response.hovered() {
                        let scroll = ctx.input(|i| i.smooth_scroll_delta.y);
                        if scroll.abs() > 0.01 {
                            self.camera.zoom(scroll * 1.5);
                        }
                    }

                    // Top-left HUD overlay
                    let rect = response.rect;
                    let hud_text = if let Some(m) = &self.model {
                        format!(
                            "{} | Bones: {} | Verts: {} | Tris: {} | {:.0} FPS",
                            m.name,
                            m.skeleton.bones.len(),
                            m.total_vertices(),
                            m.total_triangles(),
                            self.fps_smooth
                        )
                    } else {
                        format!("No Model Loaded | {:.0} FPS", self.fps_smooth)
                    };
                    ui.painter().text(
                        rect.min + egui::vec2(12.0, 10.0),
                        egui::Align2::LEFT_TOP,
                        hud_text,
                        egui::FontId::monospace(13.0),
                        egui::Color32::from_rgba_unmultiplied(230, 235, 245, 220),
                    );
                }
            });
    }
}

fn draw_bone_tree(
    ui: &mut egui::Ui,
    model: &Model,
    children: &[Vec<usize>],
    bone_idx: usize,
    selected: &mut Option<usize>,
) {
    let bone = &model.skeleton.bones[bone_idx];
    let is_sel = *selected == Some(bone_idx);
    let kids = &children[bone_idx];

    if kids.is_empty() {
        if ui.selectable_label(is_sel, &bone.name).clicked() {
            *selected = Some(bone_idx);
        }
    } else {
        let id = ui.make_persistent_id(format!("bone_{bone_idx}"));
        let default_open = bone_idx < 4;
        egui::collapsing_header::CollapsingState::load_with_default_open(
            ui.ctx(),
            id,
            default_open,
        )
        .show_header(ui, |ui| {
            if ui.selectable_label(is_sel, &bone.name).clicked() {
                *selected = Some(bone_idx);
            }
        })
        .body(|ui| {
            for &c in kids {
                draw_bone_tree(ui, model, children, c, selected);
            }
        });
    }
}
