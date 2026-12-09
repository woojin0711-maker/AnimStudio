use std::path::{Path, PathBuf};
use std::time::Instant;

use anim_core::{
    align_bone_with_parent, apply_euler_curves_to_track, apply_world_pin_to_range,
    auto_detect_chain, auto_detect_two_bone_chain, check_loop_continuity,
    compute_com_and_support, eval_curve, export_fbx, export_glb, extract_euler_curves,
    fix_rotation_flips, load_clips_for_skeleton, load_model, load_project, mirror_pose,
    pick_bone_2d, project_point, retime_clip_segments, save_project, smooth_bone_range,
    snap_bone_to_floor, solve_fabrik, solve_two_bone_ik, trim_clip, tween_pose, AnimProject,
    AnimSession, Clip, CurveKey, EditHistory, FbxPreset, LayerMode, LayerStack, Model,
    OrbitCamera, PoseLibrary, RetimeSegment, RpcResponse, TangentMode, Transform, PROJECT_VERSION,
};
use eframe::egui;
use eframe::egui_wgpu;
use glam::{EulerRot, Mat4, Quat, Vec2};

use crate::gizmo::{
    draw_and_interact_gizmo, draw_control_points, GizmoMode, GizmoOutcome, GizmoSpace, GizmoState,
};
use crate::renderer::{RenderOptions, ViewportRenderer};
use crate::rpc::RpcBridge;

const KEY_EPS: f64 = 1e-3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BottomTab {
    Timeline,
    GraphEditor,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CurveChannel {
    Tx,
    Ty,
    Tz,
    Rx,
    Ry,
    Rz,
    Sx,
    Sy,
    Sz,
}

impl CurveChannel {
    fn label(self) -> &'static str {
        match self {
            Self::Tx => "TX",
            Self::Ty => "TY",
            Self::Tz => "TZ",
            Self::Rx => "RX",
            Self::Ry => "RY",
            Self::Rz => "RZ",
            Self::Sx => "SX",
            Self::Sy => "SY",
            Self::Sz => "SZ",
        }
    }
}

pub struct AnimApp {
    model: Option<Model>,
    model_path: Option<PathBuf>,
    project_path: Option<PathBuf>,
    renderer: ViewportRenderer,
    viewport_tex_id: Option<egui::TextureId>,
    camera: OrbitCamera,
    render_opts: RenderOptions,

    stacks: Vec<LayerStack>,
    active_stack: Option<usize>,
    working_pose: Vec<Transform>,
    history: EditHistory<LayerStack>,
    gizmo: GizmoState,

    playing: bool,
    looping: bool,
    auto_key: bool,
    show_controls: bool,
    ik_mode: bool,
    ik_limits: bool,
    show_com: bool,
    show_ghosts: bool,
    show_trail: bool,
    play_time: f64,
    last_frame: Instant,
    fps_smooth: f32,

    bottom_tab: BottomTab,
    curve_channel: CurveChannel,
    curve_tangent_mode: TangentMode,
    curve_clamp_overshoot: bool,
    curve_drag_key: Option<usize>,
    curve_drag_snapshot: Option<LayerStack>,

    cleanup_start: f64,
    cleanup_end: f64,
    cleanup_speed: f64,
    cleanup_smooth_radius: usize,
    cleanup_smooth_strength: f32,
    loop_report_text: String,

    pose_library: PoseLibrary,
    new_pose_name: String,
    pin_start: f64,
    pin_end: f64,
    pin_blend: f64,
    tween_alpha: f32,
    tween_drag_pair: Option<(Vec<Transform>, Vec<Transform>, LayerStack)>,

    gizmo_drag_snapshot: Option<LayerStack>,
    ik_drag_start_pose: Option<Vec<Transform>>,
    inspector_drag_snapshot: Option<LayerStack>,
    weight_drag_snapshot: Option<LayerStack>,
    key_drag_old_time: Option<f64>,
    key_drag_snapshot: Option<LayerStack>,

    bone_filter: String,
    status_msg: String,
    rpc: RpcBridge,
}

impl AnimApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        initial_model: Option<PathBuf>,
        initial_anim: Option<PathBuf>,
        initial_project: Option<PathBuf>,
    ) -> Self {
        install_korean_fonts(&cc.egui_ctx);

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
            model_path: None,
            project_path: None,
            renderer,
            viewport_tex_id: Some(tex_id),
            camera: OrbitCamera::default(),
            render_opts: RenderOptions::default(),
            stacks: Vec::new(),
            active_stack: None,
            working_pose: Vec::new(),
            history: EditHistory::new(64),
            gizmo: GizmoState::default(),
            playing: false,
            looping: true,
            auto_key: true,
            show_controls: true,
            ik_mode: false,
            ik_limits: true,
            show_com: true,
            show_ghosts: false,
            show_trail: false,
            play_time: 0.0,
            last_frame: Instant::now(),
            fps_smooth: 60.0,
            bottom_tab: BottomTab::Timeline,
            curve_channel: CurveChannel::Rz,
            curve_tangent_mode: TangentMode::Auto,
            curve_clamp_overshoot: true,
            curve_drag_key: None,
            curve_drag_snapshot: None,
            cleanup_start: 0.0,
            cleanup_end: 1.0,
            cleanup_speed: 2.0,
            cleanup_smooth_radius: 2,
            cleanup_smooth_strength: 0.7,
            loop_report_text: String::new(),
            pose_library: PoseLibrary::default(),
            new_pose_name: "Pose_1".to_string(),
            pin_start: 0.0,
            pin_end: 0.5,
            pin_blend: 0.08,
            tween_alpha: 0.5,
            tween_drag_pair: None,
            gizmo_drag_snapshot: None,
            ik_drag_start_pose: None,
            inspector_drag_snapshot: None,
            weight_drag_snapshot: None,
            key_drag_old_time: None,
            key_drag_snapshot: None,
            bone_filter: String::new(),
            status_msg: "GLB/FBX 또는 프로젝트(.animproj.json)를 열거나 드래그하세요.".to_string(),
            rpc: RpcBridge::start(cc.egui_ctx.clone()),
        };

        if let Some(proj) = initial_project {
            app.open_project_file(&proj, render_state);
        } else {
            if let Some(p) = initial_model {
                app.open_model_file(&p, render_state);
            }
            if let Some(a) = initial_anim {
                app.open_anim_file(&a);
            }
        }
        app
    }

    fn open_model_file(&mut self, path: &Path, render_state: &egui_wgpu::RenderState) {
        match load_model(path) {
            Ok(model) => {
                self.renderer
                    .upload_model(&render_state.device, &render_state.queue, &model);
                self.camera.frame_bounds(model.bounds_min, model.bounds_max);
                self.stacks = model.clips.iter().cloned().map(LayerStack::from_base).collect();
                self.active_stack = if self.stacks.is_empty() { None } else { Some(0) };
                self.playing = false;
                self.play_time = 0.0;
                self.render_opts.selected_bone = None;
                self.history.clear();
                self.model_path = Some(path.to_path_buf());
                self.project_path = None;
                self.status_msg = format!(
                    "로드 완료: {} (본 {}, 정점 {}, 클립 {})",
                    model.name,
                    model.skeleton.bones.len(),
                    model.total_vertices(),
                    self.stacks.len()
                );
                self.model = Some(model);
                self.sync_working_pose();
            }
            Err(e) => {
                self.status_msg = format!("모델 로드 실패: {e}");
            }
        }
    }

    fn open_anim_file(&mut self, path: &Path) {
        let Some(model) = &self.model else {
            self.status_msg = "먼저 캐릭터 모델을 불러오세요.".to_string();
            return;
        };
        match load_clips_for_skeleton(path, &model.skeleton) {
            Ok(new_clips) if !new_clips.is_empty() => {
                let first_new = self.stacks.len();
                let count = new_clips.len();
                self.stacks
                    .extend(new_clips.into_iter().map(LayerStack::from_base));
                self.active_stack = Some(first_new);
                self.play_time = 0.0;
                self.playing = false;
                self.history.clear();
                self.sync_working_pose();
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

    fn open_project_file(&mut self, path: &Path, render_state: &egui_wgpu::RenderState) {
        match load_project(path) {
            Ok(proj) => {
                let mut mpath = PathBuf::from(&proj.model_path);
                if mpath.is_relative() {
                    if let Some(dir) = path.parent() {
                        mpath = dir.join(&mpath);
                    }
                }
                match load_model(&mpath) {
                    Ok(model) => {
                        self.renderer
                            .upload_model(&render_state.device, &render_state.queue, &model);
                        self.camera.frame_bounds(model.bounds_min, model.bounds_max);
                        self.stacks = proj.stacks;
                        self.active_stack = proj
                            .active_stack
                            .filter(|&i| i < self.stacks.len())
                            .or_else(|| if self.stacks.is_empty() { None } else { Some(0) });
                        self.playing = false;
                        self.play_time = 0.0;
                        self.render_opts.selected_bone = None;
                        self.history.clear();
                        self.model_path = Some(mpath);
                        self.project_path = Some(path.to_path_buf());
                        self.model = Some(model);
                        self.sync_working_pose();
                        self.status_msg = format!("프로젝트 로드 완료: {}", path.display());
                    }
                    Err(e) => {
                        self.status_msg = format!("프로젝트 내 모델 로드 실패: {e}");
                    }
                }
            }
            Err(e) => {
                self.status_msg = format!("프로젝트 로드 실패: {e}");
            }
        }
    }

    fn save_project_dialog(&mut self) {
        let Some(model_path) = &self.model_path else {
            self.status_msg = "저장할 모델이 없습니다.".to_string();
            return;
        };
        let mut dlg = rfd::FileDialog::new().add_filter("AnimStudio Project", &["animproj.json", "json"]);
        if let Some(p) = &self.project_path {
            if let Some(dir) = p.parent() {
                dlg = dlg.set_directory(dir);
            }
            if let Some(name) = p.file_name().and_then(|s| s.to_str()) {
                dlg = dlg.set_file_name(name);
            }
        } else {
            dlg = dlg.set_file_name("animation.animproj.json");
        }
        let Some(save_path) = dlg.save_file() else {
            return;
        };
        let proj = AnimProject {
            version: PROJECT_VERSION,
            model_path: model_path.display().to_string(),
            active_stack: self.active_stack,
            stacks: self.stacks.clone(),
        };
        match save_project(&save_path, &proj) {
            Ok(()) => {
                self.project_path = Some(save_path.clone());
                self.status_msg = format!("저장 완료: {}", save_path.display());
            }
            Err(e) => {
                self.status_msg = format!("저장 실패: {e}");
            }
        }
    }

    fn current_stack(&self) -> Option<&LayerStack> {
        self.active_stack.and_then(|i| self.stacks.get(i))
    }

    fn current_stack_mut(&mut self) -> Option<&mut LayerStack> {
        self.active_stack.and_then(|i| self.stacks.get_mut(i))
    }

    fn ensure_active_stack(&mut self) -> Option<usize> {
        self.model.as_ref()?;
        if let Some(idx) = self.active_stack {
            if idx < self.stacks.len() {
                return Some(idx);
            }
        }
        let name = format!("Clip_{}", self.stacks.len() + 1);
        self.stacks.push(LayerStack::from_base(Clip::new_empty(name, 2.0, 30.0)));
        let idx = self.stacks.len() - 1;
        self.active_stack = Some(idx);
        self.play_time = 0.0;
        Some(idx)
    }

    fn sync_working_pose(&mut self) {
        let Some(model) = &self.model else {
            self.working_pose.clear();
            return;
        };
        self.working_pose = match self.active_stack.and_then(|i| self.stacks.get(i)) {
            Some(stack) => stack.evaluate(&model.skeleton, self.play_time),
            None => model.skeleton.rest_pose(),
        };
    }

    fn key_bone_at_current_time(&mut self, bone_index: usize, desired_local: Transform) {
        let Some(stack_idx) = self.ensure_active_stack() else {
            return;
        };
        let Some(model) = &self.model else {
            return;
        };
        let t = self.play_time;
        self.stacks[stack_idx].set_bone_pose_at(&model.skeleton, t, bone_index, desired_local, KEY_EPS);
    }

    fn record_history(&mut self, label: impl Into<String>) {
        if let Some(stack) = self.current_stack().cloned() {
            self.history.record(label, stack);
        }
    }

    fn perform_undo(&mut self) {
        let Some(idx) = self.active_stack else {
            return;
        };
        let Some(cur) = self.stacks.get(idx).cloned() else {
            return;
        };
        if let Some((label, prev)) = self.history.undo(cur) {
            self.stacks[idx] = prev;
            self.sync_working_pose();
            self.status_msg = format!("실행 취소: {label}");
        }
    }

    fn perform_redo(&mut self) {
        let Some(idx) = self.active_stack else {
            return;
        };
        let Some(cur) = self.stacks.get(idx).cloned() else {
            return;
        };
        if let Some((label, next)) = self.history.redo(cur) {
            self.stacks[idx] = next;
            self.sync_working_pose();
            self.status_msg = format!("다시 실행: {label}");
        }
    }

    fn current_pose_matrices(&self) -> (Vec<Mat4>, Vec<Mat4>) {
        let Some(model) = &self.model else {
            return (Vec::new(), Vec::new());
        };
        let pose = if self.working_pose.len() == model.skeleton.bones.len() {
            &self.working_pose
        } else {
            return (
                model.skeleton.compute_world_matrices(&model.skeleton.rest_pose()),
                model.skeleton.compute_skin_matrices(&model.skeleton.rest_pose()),
            );
        };
        let (world, skin) = (
            model.skeleton.compute_world_matrices(pose),
            model.skeleton.compute_skin_matrices(pose),
        );
        (world, skin)
    }

    fn drain_rpc_requests(&mut self, render_state: Option<&egui_wgpu::RenderState>) {
        while let Some(pending) = self.rpc.try_recv() {
            let req = pending.req;
            let req_id = req.id;
            let resp = if req.method == "capture_viewport" {
                self.handle_capture_viewport_rpc(&req.params, render_state)
            } else {
                let mut sess = AnimSession {
                    model: self.model.take(),
                    model_path: self.model_path.take(),
                    project_path: self.project_path.take(),
                    stacks: std::mem::take(&mut self.stacks),
                    active_stack: self.active_stack,
                    working_pose: std::mem::take(&mut self.working_pose),
                    selected_bone: self.render_opts.selected_bone,
                    play_time: self.play_time,
                    ik_limits: self.ik_limits,
                    history: std::mem::replace(&mut self.history, EditHistory::new(64)),
                    pose_library: std::mem::take(&mut self.pose_library),
                };

                let rpc_res = sess.execute_rpc(&req.method, &req.params);
                let reload_gpu = rpc_res.is_ok()
                    && matches!(req.method.as_str(), "load_model" | "open_project");

                self.model = sess.model.take();
                self.model_path = sess.model_path.take();
                self.project_path = sess.project_path.take();
                self.stacks = sess.stacks;
                self.active_stack = sess.active_stack;
                self.working_pose = sess.working_pose;
                self.render_opts.selected_bone = sess.selected_bone;
                self.play_time = sess.play_time;
                self.ik_limits = sess.ik_limits;
                self.history = sess.history;
                self.pose_library = sess.pose_library;

                if reload_gpu {
                    if let (Some(model), Some(rs)) = (&self.model, render_state) {
                        self.renderer.upload_model(&rs.device, &rs.queue, model);
                        self.camera.frame_bounds(model.bounds_min, model.bounds_max);
                    }
                }

                match rpc_res {
                    Ok(result) => {
                        self.playing = false;
                        self.status_msg = format!("MCP 실행: {}", req.method);
                        RpcResponse {
                            id: req_id,
                            ok: true,
                            result,
                            error: None,
                        }
                    }
                    Err(e) => RpcResponse {
                        id: req_id,
                        ok: false,
                        result: serde_json::Value::Null,
                        error: Some(e),
                    },
                }
            };
            let _ = pending.reply.send(resp);
        }
    }

    fn handle_capture_viewport_rpc(
        &self,
        params: &serde_json::Value,
        render_state: Option<&egui_wgpu::RenderState>,
    ) -> RpcResponse {
        let Some(rs) = render_state else {
            return RpcResponse {
                id: 0,
                ok: false,
                result: serde_json::Value::Null,
                error: Some("wgpu render_state가 없습니다.".to_string()),
            };
        };
        let out_path = params["path"]
            .as_str()
            .map(PathBuf::from)
            .unwrap_or_else(|| std::env::temp_dir().join("animstudio_capture.png"));
        let w = params["width"].as_u64().unwrap_or(1280).clamp(64, 4096) as u32;
        let h = params["height"].as_u64().unwrap_or(720).clamp(64, 4096) as u32;

        let mut temp_renderer = ViewportRenderer::new(&rs.device, &rs.queue, w, h);
        if let Some(model) = &self.model {
            temp_renderer.upload_model(&rs.device, &rs.queue, model);
        }
        let mut cam = self.camera.clone();
        if let Some(y) = params["yaw"].as_f64() {
            cam.yaw = y as f32;
        }
        if let Some(p) = params["pitch"].as_f64() {
            cam.pitch = p as f32;
        }
        let (world_mats, skin_mats) = self.current_pose_matrices();
        let opts = RenderOptions {
            show_mesh: self.render_opts.show_mesh,
            show_bones: params["bones"].as_bool().unwrap_or(self.render_opts.show_bones),
            show_grid: self.render_opts.show_grid,
            silhouette: params["silhouette"].as_bool().unwrap_or(self.render_opts.silhouette),
            selected_bone: self.render_opts.selected_bone,
            ..Default::default()
        };
        let aspect = (w as f32) / (h as f32).max(1.0);
        temp_renderer.render(
            &rs.device,
            &rs.queue,
            cam.view_proj(aspect),
            cam.eye(),
            self.model.as_ref(),
            &world_mats,
            &skin_mats,
            &opts,
        );
        let rgba = temp_renderer.readback_rgba(&rs.device, &rs.queue);
        if let Some(parent) = out_path.parent() {
            if !parent.as_os_str().is_empty() {
                let _ = std::fs::create_dir_all(parent);
            }
        }
        match image::RgbaImage::from_raw(w, h, rgba)
            .ok_or_else(|| "이미지 버퍼 크기 불일치".to_string())
            .and_then(|img| img.save(&out_path).map_err(|e| e.to_string()))
        {
            Ok(()) => RpcResponse {
                id: 0,
                ok: true,
                result: serde_json::json!({ "path": out_path.display().to_string() }),
                error: None,
            },
            Err(e) => RpcResponse {
                id: 0,
                ok: false,
                result: serde_json::Value::Null,
                error: Some(e),
            },
        }
    }
}

impl eframe::App for AnimApp {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        self.drain_rpc_requests(frame.wgpu_render_state());
        let ctx = ui.ctx().clone();
        let now = Instant::now();
        let dt = (now - self.last_frame).as_secs_f64().clamp(0.0, 0.1);
        self.last_frame = now;
        if dt > 1e-5 {
            let inst_fps = (1.0 / dt) as f32;
            self.fps_smooth = self.fps_smooth * 0.9 + inst_fps * 0.1;
        }

        // Dropped files
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .collect()
        });
        if let Some(render_state) = frame.wgpu_render_state() {
            for path in dropped {
                let s = path.to_string_lossy().to_ascii_lowercase();
                if s.ends_with(".json") {
                    self.open_project_file(&path, render_state);
                } else {
                    self.open_model_file(&path, render_state);
                }
            }
        }

        // Advance playback
        if self.playing {
            if let Some(stack) = self.current_stack() {
                let dur = stack.duration();
                self.play_time += dt;
                if self.play_time >= dur {
                    if self.looping {
                        self.play_time %= dur;
                    } else {
                        self.play_time = dur;
                        self.playing = false;
                    }
                }
                self.sync_working_pose();
                ctx.request_repaint();
            } else {
                self.playing = false;
            }
        }

        // Keyboard shortcuts
        if !ctx.egui_wants_keyboard_input() {
            let (ctrl, shift) = ctx.input(|i| (i.modifiers.ctrl || i.modifiers.command, i.modifiers.shift));
            if ctrl && ctx.input(|i| i.key_pressed(egui::Key::Z)) {
                if shift {
                    self.perform_redo();
                } else {
                    self.perform_undo();
                }
            } else if ctrl && ctx.input(|i| i.key_pressed(egui::Key::Y)) {
                self.perform_redo();
            } else if ctx.input(|i| i.key_pressed(egui::Key::Space)) && self.active_stack.is_some() {
                self.playing = !self.playing;
            } else if ctx.input(|i| i.key_pressed(egui::Key::F)) {
                if let Some(m) = &self.model {
                    self.camera.frame_bounds(m.bounds_min, m.bounds_max);
                }
            } else if ctx.input(|i| i.key_pressed(egui::Key::R)) {
                self.gizmo.mode = GizmoMode::Rotate;
            } else if ctx.input(|i| i.key_pressed(egui::Key::G)) {
                self.gizmo.mode = GizmoMode::Translate;
            } else if ctx.input(|i| i.key_pressed(egui::Key::S)) && !ctrl {
                self.gizmo.mode = GizmoMode::Scale;
            } else if ctx.input(|i| i.key_pressed(egui::Key::K)) {
                self.ik_mode = !self.ik_mode;
                if self.ik_mode {
                    self.gizmo.mode = GizmoMode::Translate;
                }
            } else if ctx.input(|i| i.key_pressed(egui::Key::I)) {
                if let Some(bi) = self.render_opts.selected_bone {
                    if let Some(&tf) = self.working_pose.get(bi) {
                        self.ensure_active_stack();
                        self.record_history("Key Bone");
                        self.key_bone_at_current_time(bi, tf);
                        self.sync_working_pose();
                        self.status_msg = format!("키 추가 ({:.2}s)", self.play_time);
                    }
                }
            }
        }

        // Top toolbar
        egui::Panel::top("top_bar").show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.heading("AnimStudio");
                ui.separator();

                if ui.button("Open Model").clicked() {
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
                if ui.add_enabled(has_model, egui::Button::new("Load Anim")).clicked() {
                    if let Some(path) = rfd::FileDialog::new()
                        .add_filter("Animation", &["fbx", "glb", "gltf"])
                        .pick_file()
                    {
                        self.open_anim_file(&path);
                    }
                }

                if ui.add_enabled(has_model, egui::Button::new("Save Project")).clicked() {
                    self.save_project_dialog();
                }
                if ui.button("Open Project").clicked() {
                    if let Some(path) = rfd::FileDialog::new()
                        .add_filter("AnimStudio Project", &["json"])
                        .pick_file()
                    {
                        if let Some(rs) = frame.wgpu_render_state() {
                            self.open_project_file(&path, rs);
                        }
                    }
                }
                if ui.add_enabled(has_model, egui::Button::new("Export GLB")).clicked() {
                    if let Some(path) = rfd::FileDialog::new()
                        .add_filter("glTF Binary", &["glb"])
                        .set_file_name("export.glb")
                        .save_file()
                    {
                        if let Some(model) = &self.model {
                            match export_glb(&path, model, &self.stacks) {
                                Ok(()) => self.status_msg = format!("GLB 내보내기 완료: {}", path.display()),
                                Err(e) => self.status_msg = format!("GLB 내보내기 실패: {e}"),
                            }
                        }
                    }
                }
                if ui.add_enabled(has_model, egui::Button::new("Export FBX (UE)")).clicked() {
                    if let Some(path) = rfd::FileDialog::new()
                        .add_filter("FBX", &["fbx"])
                        .set_file_name("export_ue.fbx")
                        .save_file()
                    {
                        if let Some(model) = &self.model {
                            match export_fbx(&path, model, &self.stacks, FbxPreset::Unreal) {
                                Ok(()) => self.status_msg = format!("FBX(UE) 내보내기 완료: {}", path.display()),
                                Err(e) => self.status_msg = format!("FBX 내보내기 실패: {e}"),
                            }
                        }
                    }
                }
                if ui.add_enabled(has_model, egui::Button::new("Export FBX (Unity)")).clicked() {
                    if let Some(path) = rfd::FileDialog::new()
                        .add_filter("FBX", &["fbx"])
                        .set_file_name("export_unity.fbx")
                        .save_file()
                    {
                        if let Some(model) = &self.model {
                            match export_fbx(&path, model, &self.stacks, FbxPreset::Unity) {
                                Ok(()) => self.status_msg = format!("FBX(Unity) 내보내기 완료: {}", path.display()),
                                Err(e) => self.status_msg = format!("FBX 내보내기 실패: {e}"),
                            }
                        }
                    }
                }

                ui.separator();
                if ui.add_enabled(self.history.can_undo(), egui::Button::new("Undo")).clicked() {
                    self.perform_undo();
                }
                if ui.add_enabled(self.history.can_redo(), egui::Button::new("Redo")).clicked() {
                    self.perform_redo();
                }

                ui.separator();
                ui.selectable_value(&mut self.gizmo.mode, GizmoMode::Rotate, "Rotate (R)");
                ui.selectable_value(&mut self.gizmo.mode, GizmoMode::Translate, "Move (G)");
                ui.selectable_value(&mut self.gizmo.mode, GizmoMode::Scale, "Scale (S)");
                if ui.selectable_label(self.ik_mode, "IK (K)").clicked() {
                    self.ik_mode = !self.ik_mode;
                    if self.ik_mode {
                        self.gizmo.mode = GizmoMode::Translate;
                    }
                }
                let space_lbl = match self.gizmo.space {
                    GizmoSpace::Local => "Local",
                    GizmoSpace::World => "World",
                };
                if ui.button(space_lbl).clicked() {
                    self.gizmo.space = match self.gizmo.space {
                        GizmoSpace::Local => GizmoSpace::World,
                        GizmoSpace::World => GizmoSpace::Local,
                    };
                }

                ui.separator();
                ui.checkbox(&mut self.render_opts.show_mesh, "Mesh");
                ui.checkbox(&mut self.render_opts.show_bones, "Bones");
                ui.checkbox(&mut self.show_controls, "Controls");
                ui.checkbox(&mut self.show_com, "CoM");
                ui.checkbox(&mut self.show_ghosts, "Ghost");
                ui.checkbox(&mut self.show_trail, "Trail");
                ui.checkbox(&mut self.render_opts.show_grid, "Grid");
                ui.checkbox(&mut self.render_opts.silhouette, "Silhouette");

                if ui.add_enabled(has_model, egui::Button::new("Cam (F)")).clicked() {
                    if let Some(m) = &self.model {
                        self.camera.frame_bounds(m.bounds_min, m.bounds_max);
                    }
                }
            });
        });

        // Bottom timeline / graph editor panel
        let bottom_min = if self.bottom_tab == BottomTab::GraphEditor {
            195.0
        } else {
            110.0
        };
        egui::Panel::bottom("timeline_bar")
            .min_size(bottom_min)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut self.bottom_tab, BottomTab::Timeline, "Timeline");
                    ui.selectable_value(&mut self.bottom_tab, BottomTab::GraphEditor, "Graph Editor");
                });
                ui.separator();
                match self.bottom_tab {
                    BottomTab::Timeline => self.draw_timeline_panel(ui),
                    BottomTab::GraphEditor => self.draw_graph_editor_panel(ui),
                }
            });

        // Right panel: Animation Layers
        egui::Panel::right("layers_panel")
            .default_size(250.0)
            .show(ui, |ui| {
                self.draw_layers_panel(ui);
            });

        // Left panel: Skeleton Outliner + Editable Bone Inspector
        egui::Panel::left("outliner_panel")
            .default_size(270.0)
            .show(ui, |ui| {
                self.draw_outliner_and_inspector(ui);
            });

        // Central 3D viewport
        egui::CentralPanel::no_frame().show(ui, |ui| {
            self.draw_viewport_panel(ui, &ctx, frame);
        });
    }
}

impl AnimApp {
    fn draw_outliner_and_inspector(&mut self, ui: &mut egui::Ui) {
        ui.heading("Skeleton");
        ui.horizontal(|ui| {
            ui.label("Search:");
            ui.text_edit_singleline(&mut self.bone_filter);
        });
        ui.separator();

        let avail_h = (ui.available_height() - 195.0).max(110.0);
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
        ui.horizontal(|ui| {
            ui.heading("Bone Inspector");
            if let Some(bi) = self.render_opts.selected_bone {
                if ui.button("Reset").clicked() {
                    if let Some(rest) = self
                        .model
                        .as_ref()
                        .and_then(|m| m.skeleton.bones.get(bi))
                        .map(|b| b.rest_local)
                    {
                        self.playing = false;
                        self.ensure_active_stack();
                        self.record_history("Reset Bone");
                        if let Some(slot) = self.working_pose.get_mut(bi) {
                            *slot = rest;
                        }
                        if self.auto_key {
                            self.key_bone_at_current_time(bi, rest);
                            self.sync_working_pose();
                        }
                    }
                }
            }
        });

        if let (Some(model), Some(bi)) = (&self.model, self.render_opts.selected_bone) {
            if let (Some(bone), Some(&cur_tf)) =
                (model.skeleton.bones.get(bi), self.working_pose.get(bi))
            {
                ui.label(&bone.name);
                let mut tf = cur_tf;
                let (rx, ry, rz) = tf.rotation.to_euler(EulerRot::XYZ);
                let mut deg = [rx.to_degrees(), ry.to_degrees(), rz.to_degrees()];
                let mut any_changed = false;
                let mut any_drag_started = false;
                let mut any_drag_stopped = false;
                let mut rot_changed = false;

                egui::Grid::new("bone_trs_grid").num_columns(4).spacing([4.0, 4.0]).show(ui, |ui| {
                    ui.label("T");
                    for v in [&mut tf.translation.x, &mut tf.translation.y, &mut tf.translation.z] {
                        let r = ui.add(egui::DragValue::new(v).speed(0.005).fixed_decimals(3));
                        any_drag_started |= r.drag_started();
                        any_drag_stopped |= r.drag_stopped();
                        any_changed |= r.changed();
                    }
                    ui.end_row();

                    ui.label("R");
                    for v in &mut deg {
                        let r = ui.add(egui::DragValue::new(v).speed(0.5).suffix("°").fixed_decimals(1));
                        any_drag_started |= r.drag_started();
                        any_drag_stopped |= r.drag_stopped();
                        if r.changed() {
                            rot_changed = true;
                            any_changed = true;
                        }
                    }
                    ui.end_row();

                    ui.label("S");
                    for v in [&mut tf.scale.x, &mut tf.scale.y, &mut tf.scale.z] {
                        let r = ui.add(
                            egui::DragValue::new(v)
                                .speed(0.01)
                                .range(0.05..=10.0)
                                .fixed_decimals(3),
                        );
                        any_drag_started |= r.drag_started();
                        any_drag_stopped |= r.drag_stopped();
                        any_changed |= r.changed();
                    }
                    ui.end_row();
                });

                if rot_changed {
                    tf.rotation = Quat::from_euler(
                        EulerRot::XYZ,
                        deg[0].to_radians(),
                        deg[1].to_radians(),
                        deg[2].to_radians(),
                    )
                    .normalize();
                }

                if any_drag_started && self.inspector_drag_snapshot.is_none() {
                    self.ensure_active_stack();
                    self.inspector_drag_snapshot = self.current_stack().cloned();
                }
                if any_changed {
                    self.playing = false;
                    if let Some(slot) = self.working_pose.get_mut(bi) {
                        *slot = tf;
                    }
                    if self.auto_key {
                        self.key_bone_at_current_time(bi, tf);
                    }
                }
                if any_drag_stopped {
                    if let Some(snap) = self.inspector_drag_snapshot.take() {
                        self.history.record("Edit Bone Transform", snap);
                    }
                }
            }
        } else {
            ui.label("본을 클릭하면 T/R/S를 편집할 수 있습니다.");
        }
    }

    fn draw_layers_panel(&mut self, ui: &mut egui::Ui) {
        ui.heading("Animation Layers");
        let has_stack = self.active_stack.is_some();
        ui.horizontal(|ui| {
            if ui
                .add_enabled(self.model.is_some(), egui::Button::new("+ Additive"))
                .clicked()
            {
                self.ensure_active_stack();
                self.record_history("Add Additive Layer");
                if let Some(st) = self.current_stack_mut() {
                    let n = st.layers.len() + 1;
                    st.add_layer(format!("Additive_{n}"), LayerMode::Additive);
                }
                self.sync_working_pose();
            }
            if ui
                .add_enabled(self.model.is_some(), egui::Button::new("+ Override"))
                .clicked()
            {
                self.ensure_active_stack();
                self.record_history("Add Override Layer");
                if let Some(st) = self.current_stack_mut() {
                    let n = st.layers.len() + 1;
                    st.add_layer(format!("Override_{n}"), LayerMode::Override);
                }
                self.sync_working_pose();
            }
            let can_bake = self.current_stack().is_some_and(|s| !s.layers.is_empty());
            if ui.add_enabled(can_bake, egui::Button::new("Bake")).clicked() {
                self.record_history("Bake Layers");
                if let (Some(skel), Some(idx)) = (
                    self.model.as_ref().map(|m| m.skeleton.clone()),
                    self.active_stack,
                ) {
                    self.stacks[idx].bake_to_base(&skel);
                    self.sync_working_pose();
                    self.status_msg = "레이어를 Base 클립으로 베이크했습니다.".to_string();
                }
            }
        });
        ui.separator();

        if !has_stack {
            ui.label("활성 클립이 없습니다.");
            ui.label("새 클립을 만들거나 본을 움직이면 자동으로 생성됩니다.");
            return;
        }

        let mut layer_changed = false;
        let mut remove_idx: Option<usize> = None;

        if let Some(idx) = self.active_stack {
            // Base clip row
            let base_sel = self.stacks[idx].active_layer.is_none();
            let base_name = self.stacks[idx].base.name.clone();
            if ui.selectable_label(base_sel, format!("Base: {base_name}")).clicked() {
                self.stacks[idx].active_layer = None;
            }
            ui.separator();

            let num_layers = self.stacks[idx].layers.len();
            egui::ScrollArea::vertical().show(ui, |ui| {
                for li in (0..num_layers).rev() {
                    let is_active = self.stacks[idx].active_layer == Some(li);
                    let mode_tag = match self.stacks[idx].layers[li].mode {
                        LayerMode::Additive => "ADD",
                        LayerMode::Override => "OVR",
                    };
                    let mut enabled = self.stacks[idx].layers[li].enabled;
                    let mut weight = self.stacks[idx].layers[li].weight;
                    let name = self.stacks[idx].layers[li].name.clone();

                    ui.group(|ui| {
                        ui.horizontal(|ui| {
                            if ui.checkbox(&mut enabled, "").changed() {
                                let before = self.stacks[idx].clone();
                                self.history.record("Toggle Layer", before);
                                self.stacks[idx].layers[li].enabled = enabled;
                                layer_changed = true;
                            }
                            ui.monospace(mode_tag);
                            if ui.selectable_label(is_active, &name).clicked() {
                                self.stacks[idx].active_layer = Some(li);
                            }
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui.small_button("X").clicked() {
                                    remove_idx = Some(li);
                                }
                            });
                        });
                        let slider_resp = ui.add(
                            egui::Slider::new(&mut weight, 0.0..=1.0)
                                .text("W")
                                .fixed_decimals(2),
                        );
                        if slider_resp.drag_started() && self.weight_drag_snapshot.is_none() {
                            self.weight_drag_snapshot = Some(self.stacks[idx].clone());
                        }
                        if slider_resp.changed() {
                            self.stacks[idx].layers[li].weight = weight;
                            layer_changed = true;
                        }
                        if slider_resp.drag_stopped() {
                            if let Some(snap) = self.weight_drag_snapshot.take() {
                                self.history.record("Adjust Layer Weight", snap);
                            }
                        }
                    });
                }
            });
        }

        if let Some(li) = remove_idx {
            self.record_history("Remove Layer");
            if let Some(st) = self.current_stack_mut() {
                st.remove_layer(li);
            }
            layer_changed = true;
        }
        if layer_changed {
            self.sync_working_pose();
        }

        ui.separator();
        self.draw_pose_tools_section(ui);
        ui.separator();
        self.draw_cleanup_section(ui);
    }

    fn draw_cleanup_section(&mut self, ui: &mut egui::Ui) {
        ui.collapsing("Clip Cleanup (Smooth / Trim / Retime)", |ui| {
            let has_stack = self.active_stack.is_some();
            let sel_bone = self.render_opts.selected_bone;

            ui.horizontal(|ui| {
                ui.add(egui::DragValue::new(&mut self.cleanup_start).speed(0.02).prefix("S:"));
                ui.add(egui::DragValue::new(&mut self.cleanup_end).speed(0.02).prefix("E:"));
                ui.add(egui::DragValue::new(&mut self.cleanup_speed).speed(0.05).range(0.1..=10.0).prefix("x"));
            });
            ui.horizontal(|ui| {
                if ui.add_enabled(has_stack, egui::Button::new("Trim")).clicked() {
                    self.record_history("Trim Clip");
                    let (s, e) = (self.cleanup_start, self.cleanup_end);
                    if let Some(st) = self.current_stack_mut() {
                        trim_clip(st.active_clip_mut(), s, e);
                    }
                    self.play_time = 0.0;
                    self.sync_working_pose();
                    self.status_msg = "클립 구간 자르기 완료".to_string();
                }
                if ui.add_enabled(has_stack, egui::Button::new("Retime")).clicked() {
                    self.record_history("Retime Segment");
                    let seg = RetimeSegment {
                        start: self.cleanup_start,
                        end: self.cleanup_end,
                        speed: self.cleanup_speed,
                    };
                    if let Some(st) = self.current_stack_mut() {
                        retime_clip_segments(st.active_clip_mut(), &[seg]);
                    }
                    self.sync_working_pose();
                    self.status_msg = format!("구간 배속 적용 ({:.1}x)", self.cleanup_speed);
                }
                if ui.add_enabled(has_stack, egui::Button::new("Fix Flips")).clicked() {
                    self.record_history("Fix Rotation Flips");
                    let mut n = 0;
                    if let Some(st) = self.current_stack_mut() {
                        n = fix_rotation_flips(st.active_clip_mut());
                    }
                    self.sync_working_pose();
                    self.status_msg = format!("쿼터니언 부호 플립 {n}건 정리");
                }
            });

            ui.horizontal(|ui| {
                ui.add(egui::DragValue::new(&mut self.cleanup_smooth_radius).range(1..=10).prefix("R:"));
                ui.add(egui::Slider::new(&mut self.cleanup_smooth_strength, 0.1..=1.0).fixed_decimals(2));
            });
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(has_stack && sel_bone.is_some(), egui::Button::new("Smooth Range"))
                    .clicked()
                {
                    if let Some(bi) = sel_bone {
                        self.record_history("Smooth Range");
                        let (s, e, r, st_v) = (
                            self.cleanup_start,
                            self.cleanup_end,
                            self.cleanup_smooth_radius,
                            self.cleanup_smooth_strength,
                        );
                        if let Some(st) = self.current_stack_mut() {
                            smooth_bone_range(st.active_clip_mut(), bi, s, e, r, st_v);
                        }
                        self.sync_working_pose();
                        self.status_msg = "선택 구간 회전·위치 스무딩 완료".to_string();
                    }
                }
                if ui.add_enabled(has_stack, egui::Button::new("Check Loop")).clicked() {
                    if let (Some(model), Some(st)) = (&self.model, self.current_stack()) {
                        let rep = check_loop_continuity(&model.skeleton, st.active_clip());
                        self.loop_report_text = format!(
                            "Pos Δ {:.3}m | Rot Δ {:.1}° ({})",
                            rep.max_pos_diff_m,
                            rep.max_rot_diff_deg,
                            rep.worst_bone.as_deref().unwrap_or("-")
                        );
                    }
                }
            });
            if !self.loop_report_text.is_empty() {
                ui.monospace(&self.loop_report_text);
            }
        });
    }

    fn draw_pose_tools_section(&mut self, ui: &mut egui::Ui) {
        ui.collapsing("Pose Tools (IK / Pin / Mirror)", |ui| {
            ui.horizontal(|ui| {
                ui.checkbox(&mut self.ik_mode, "IK Mode (K)");
                ui.checkbox(&mut self.ik_limits, "Limits");
            });

            let has_model = self.model.is_some();
            let sel_bone = self.render_opts.selected_bone;

            ui.horizontal(|ui| {
                if ui
                    .add_enabled(has_model && sel_bone.is_some(), egui::Button::new("Snap Floor"))
                    .clicked()
                {
                    if let (Some(skel), Some(bi)) = (self.model.as_ref().map(|m| m.skeleton.clone()), sel_bone) {
                        self.playing = false;
                        self.ensure_active_stack();
                        self.record_history("Snap Floor");
                        let next = snap_bone_to_floor(&skel, &self.working_pose, bi, 0.0, self.ik_limits);
                        self.apply_pose_diff_to_working_and_key(&skel, &next);
                    }
                }
                if ui
                    .add_enabled(has_model && sel_bone.is_some(), egui::Button::new("Align Wrist"))
                    .clicked()
                {
                    if let (Some(skel), Some(bi)) = (self.model.as_ref().map(|m| m.skeleton.clone()), sel_bone) {
                        self.playing = false;
                        self.ensure_active_stack();
                        self.record_history("Align Wrist");
                        let next = align_bone_with_parent(&skel, &self.working_pose, bi);
                        self.apply_pose_diff_to_working_and_key(&skel, &next);
                    }
                }
                if ui
                    .add_enabled(has_model, egui::Button::new("Mirror"))
                    .clicked()
                {
                    if let Some(skel) = self.model.as_ref().map(|m| m.skeleton.clone()) {
                        self.playing = false;
                        self.ensure_active_stack();
                        self.record_history("Mirror Pose");
                        let next = mirror_pose(&skel, &self.working_pose);
                        self.apply_pose_diff_to_working_and_key(&skel, &next);
                    }
                }
            });

            ui.separator();
            ui.label("World Pin Range (Selected Bone):");
            ui.horizontal(|ui| {
                ui.add(egui::DragValue::new(&mut self.pin_start).speed(0.02).prefix("S:"));
                ui.add(egui::DragValue::new(&mut self.pin_end).speed(0.02).prefix("E:"));
                ui.add(egui::DragValue::new(&mut self.pin_blend).speed(0.01).range(0.0..=1.0).prefix("B:"));
            });
            if ui
                .add_enabled(has_model && sel_bone.is_some(), egui::Button::new("Pin Bone in Range"))
                .clicked()
            {
                if let (Some(skel), Some(bi)) = (self.model.as_ref().map(|m| m.skeleton.clone()), sel_bone) {
                    self.playing = false;
                    self.ensure_active_stack();
                    self.record_history("Pin Bone Range");
                    let (ps, pe, pb, lim) = (self.pin_start, self.pin_end, self.pin_blend, self.ik_limits);
                    if let Some(st) = self.current_stack_mut() {
                        match apply_world_pin_to_range(
                            &skel,
                            st,
                            bi,
                            ps,
                            pe,
                            pb,
                            lim,
                        ) {
                            Ok(n) => {
                                self.sync_working_pose();
                                self.status_msg = format!("발/손 고정 완료 ({n}프레임 키)");
                            }
                            Err(e) => self.status_msg = e,
                        }
                    }
                }
            }

            ui.separator();
            ui.label("Tween (Prev <-> Next Key):");
            let tween_resp = ui.add_enabled(
                has_model && self.active_stack.is_some(),
                egui::Slider::new(&mut self.tween_alpha, -0.25..=1.25).fixed_decimals(2),
            );
            if tween_resp.drag_started() && self.tween_drag_pair.is_none() {
                if let (Some(skel), Some(st)) = (self.model.as_ref().map(|m| &m.skeleton), self.current_stack()) {
                    let keys = st.active_clip().all_key_times();
                    let t_prev = keys.iter().rev().find(|&&k| k < self.play_time - KEY_EPS).copied().unwrap_or(0.0);
                    let t_next = keys.iter().find(|&&k| k > self.play_time + KEY_EPS).copied().unwrap_or(st.duration());
                    let pa = st.evaluate(skel, t_prev);
                    let pb = st.evaluate(skel, t_next);
                    self.tween_drag_pair = Some((pa, pb, st.clone()));
                }
            }
            if tween_resp.changed() {
                if let (Some(skel), Some((pa, pb, _))) = (
                    self.model.as_ref().map(|m| m.skeleton.clone()),
                    self.tween_drag_pair.as_ref().map(|(a, b, s)| (a.clone(), b.clone(), s.base.duration)),
                ) {
                    let blended = tween_pose(&pa, &pb, self.tween_alpha);
                    self.working_pose = blended.clone();
                    if self.auto_key {
                        for (bi, &tf) in blended.iter().enumerate() {
                            if bi < skel.bones.len() && (tf != pa[bi] || tf != pb[bi]) {
                                self.key_bone_at_current_time(bi, tf);
                            }
                        }
                    }
                }
            }
            if tween_resp.drag_stopped() {
                if let Some((_, _, snap)) = self.tween_drag_pair.take() {
                    self.history.record("Tween Pose", snap);
                }
            }

            ui.separator();
            ui.label("Pose Library:");
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(&mut self.new_pose_name).desired_width(105.0));
                if ui.add_enabled(has_model, egui::Button::new("Save")).clicked() {
                    if let Some(model) = &self.model {
                        let name = if self.new_pose_name.trim().is_empty() {
                            format!("Pose_{}", self.pose_library.poses.len() + 1)
                        } else {
                            self.new_pose_name.trim().to_string()
                        };
                        self.pose_library.capture_pose(name, &model.skeleton, &self.working_pose, sel_bone);
                        self.new_pose_name = format!("Pose_{}", self.pose_library.poses.len() + 1);
                    }
                }
            });
            for pi in 0..self.pose_library.poses.len() {
                let pname = self.pose_library.poses[pi].name.clone();
                ui.horizontal(|ui| {
                    ui.label(&pname);
                    if ui.small_button("All").clicked() {
                        if let Some(skel) = self.model.as_ref().map(|m| m.skeleton.clone()) {
                            self.ensure_active_stack();
                            self.record_history("Apply Pose");
                            let next = self.pose_library.apply_pose(pi, &skel, &self.working_pose, None);
                            self.apply_pose_diff_to_working_and_key(&skel, &next);
                        }
                    }
                    if ui.add_enabled(sel_bone.is_some(), egui::Button::new("Sub").small()).clicked() {
                        if let Some(skel) = self.model.as_ref().map(|m| m.skeleton.clone()) {
                            self.ensure_active_stack();
                            self.record_history("Apply Subtree Pose");
                            let next = self.pose_library.apply_pose(pi, &skel, &self.working_pose, sel_bone);
                            self.apply_pose_diff_to_working_and_key(&skel, &next);
                        }
                    }
                });
            }
        });
    }

    fn apply_pose_diff_to_working_and_key(&mut self, skel: &anim_core::Skeleton, next: &[Transform]) {
        let prev = self.working_pose.clone();
        self.working_pose = next.to_vec();
        if self.auto_key {
            for (bi, &tf) in next.iter().enumerate() {
                if bi < skel.bones.len() && prev.get(bi).copied() != Some(tf) {
                    self.key_bone_at_current_time(bi, tf);
                }
            }
        }
    }

    fn draw_timeline_panel(&mut self, ui: &mut egui::Ui) {
        ui.add_space(2.0);
        ui.horizontal_wrapped(|ui| {
            let clip_label = self
                .current_stack()
                .map(|s| s.base.name.as_str())
                .unwrap_or("Bind Pose");

            let mut stack_switched = false;
            egui::ComboBox::from_id_salt("clip_select")
                .selected_text(clip_label)
                .width(170.0)
                .show_ui(ui, |ui| {
                    if ui.selectable_value(&mut self.active_stack, None, "Bind Pose").clicked() {
                        self.playing = false;
                        self.play_time = 0.0;
                        stack_switched = true;
                    }
                    for (idx, st) in self.stacks.iter().enumerate() {
                        if ui
                            .selectable_value(&mut self.active_stack, Some(idx), &st.base.name)
                            .clicked()
                        {
                            self.playing = false;
                            self.play_time = 0.0;
                            stack_switched = true;
                        }
                    }
                });
            if stack_switched {
                self.history.clear();
                self.sync_working_pose();
            }

            if ui
                .add_enabled(self.model.is_some(), egui::Button::new("+ New Clip"))
                .clicked()
            {
                let name = format!("Clip_{}", self.stacks.len() + 1);
                self.stacks.push(LayerStack::from_base(Clip::new_empty(name, 2.0, 30.0)));
                self.active_stack = Some(self.stacks.len() - 1);
                self.play_time = 0.0;
                self.playing = false;
                self.history.clear();
                self.sync_working_pose();
            }

            let has_stack = self.active_stack.is_some();
            let play_txt = if self.playing { "Pause (Space)" } else { "Play (Space)" };
            if ui.add_enabled(has_stack, egui::Button::new(play_txt)).clicked() {
                self.playing = !self.playing;
            }
            ui.checkbox(&mut self.looping, "Loop");
            ui.checkbox(&mut self.auto_key, "Auto-Key");

            let sel_bone = self.render_opts.selected_bone;
            if ui
                .add_enabled(sel_bone.is_some(), egui::Button::new("Key (I)"))
                .clicked()
            {
                if let Some(bi) = sel_bone {
                    if let Some(&tf) = self.working_pose.get(bi) {
                        self.ensure_active_stack();
                        self.record_history("Key Bone");
                        self.key_bone_at_current_time(bi, tf);
                        self.sync_working_pose();
                    }
                }
            }

            if ui
                .add_enabled(has_stack && sel_bone.is_some(), egui::Button::new("Del Key"))
                .clicked()
            {
                if let Some(bi) = sel_bone {
                    self.record_history("Delete Key");
                    let t = self.play_time;
                    if let Some(st) = self.current_stack_mut() {
                        st.active_clip_mut().remove_bone_key(bi, t, KEY_EPS);
                    }
                    self.sync_working_pose();
                }
            }

            if ui
                .add_enabled(has_stack && sel_bone.is_some(), egui::Button::new("< Key"))
                .clicked()
            {
                if let (Some(bi), Some(st)) = (sel_bone, self.current_stack()) {
                    let keys = st.active_clip().bone_key_times(bi);
                    if let Some(&prev) = keys.iter().rev().find(|&&kt| kt < self.play_time - KEY_EPS) {
                        self.playing = false;
                        self.play_time = prev;
                        self.sync_working_pose();
                    }
                }
            }
            if ui
                .add_enabled(has_stack && sel_bone.is_some(), egui::Button::new("Key >"))
                .clicked()
            {
                if let (Some(bi), Some(st)) = (sel_bone, self.current_stack()) {
                    let keys = st.active_clip().bone_key_times(bi);
                    if let Some(&next) = keys.iter().find(|&&kt| kt > self.play_time + KEY_EPS) {
                        self.playing = false;
                        self.play_time = next;
                        self.sync_working_pose();
                    }
                }
            }

            if let Some(st) = self.current_stack() {
                let dur = st.duration();
                let fps = st.fps();
                let f = (self.play_time * fps as f64).round() as i32;
                let total_f = (dur * fps as f64).round() as i32;
                ui.label(format!(
                    "{:.2}s / {:.2}s (F {f}/{total_f} @ {fps:.0}fps)",
                    self.play_time, dur
                ));
            } else {
                ui.label("0.00s / 0.00s");
            }
        });

        ui.add_space(4.0);
        // Custom keyframe track bar
        let desired_size = egui::vec2(ui.available_width().max(60.0), 34.0);
        let (rect, resp) = ui.allocate_exact_size(desired_size, egui::Sense::click_and_drag());
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 3.0, egui::Color32::from_rgb(26, 29, 36));
        painter.rect_stroke(
            rect,
            3.0,
            egui::Stroke::new(1.0, egui::Color32::from_rgb(55, 60, 72)),
            egui::StrokeKind::Inside,
        );

        let dur = self.current_stack().map(|s| s.duration()).unwrap_or(2.0).max(0.1);
        let pad_x = 10.0_f32;
        let track_w = (rect.width() - pad_x * 2.0).max(10.0);
        let x_for_time = |t: f64| -> f32 {
            let frac = (t / dur).clamp(0.0, 1.0) as f32;
            rect.min.x + pad_x + frac * track_w
        };
        let time_for_x = |x: f32| -> f64 {
            let frac = ((x - (rect.min.x + pad_x)) / track_w).clamp(0.0, 1.0) as f64;
            frac * dur
        };

        // Tick marks
        let num_ticks = 10;
        for i in 0..=num_ticks {
            let t = dur * (i as f64 / num_ticks as f64);
            let x = x_for_time(t);
            painter.line_segment(
                [egui::pos2(x, rect.min.y + 2.0), egui::pos2(x, rect.min.y + 10.0)],
                egui::Stroke::new(1.0, egui::Color32::from_rgb(80, 86, 100)),
            );
        }

        // All keys (gray) & selected bone keys (orange)
        let (all_keys, bone_keys) = if let Some(st) = self.current_stack() {
            let clip = st.active_clip();
            let ak = clip.all_key_times();
            let bk = self
                .render_opts
                .selected_bone
                .map(|bi| clip.bone_key_times(bi))
                .unwrap_or_default();
            (ak, bk)
        } else {
            (Vec::new(), Vec::new())
        };

        let cy = rect.center().y + 3.0;
        for t in &all_keys {
            let x = x_for_time(*t);
            draw_diamond(&painter, egui::pos2(x, cy), 4.0, egui::Color32::from_rgb(130, 138, 155));
        }
        for t in &bone_keys {
            let x = x_for_time(*t);
            draw_diamond(&painter, egui::pos2(x, cy), 5.5, egui::Color32::from_rgb(255, 168, 38));
        }

        // Playhead
        let ph_x = x_for_time(self.play_time);
        painter.line_segment(
            [egui::pos2(ph_x, rect.min.y), egui::pos2(ph_x, rect.max.y)],
            egui::Stroke::new(2.0, egui::Color32::from_rgb(235, 80, 80)),
        );

        // Keyframe drag or timeline scrub interaction
        if resp.drag_started_by(egui::PointerButton::Primary) {
            if let Some(pos) = resp.interact_pointer_pos() {
                if let Some(bi) = self.render_opts.selected_bone {
                    if let Some(&kt) = bone_keys
                        .iter()
                        .find(|&&t| (x_for_time(t) - pos.x).abs() <= 7.0)
                    {
                        self.key_drag_old_time = Some(kt);
                        self.key_drag_snapshot = self.current_stack().cloned();
                        self.playing = false;
                        let _ = bi;
                    }
                }
            }
        }

        if let Some(old_t) = self.key_drag_old_time {
            if resp.dragged_by(egui::PointerButton::Primary) {
                if let (Some(pos), Some(bi)) = (resp.interact_pointer_pos(), self.render_opts.selected_bone) {
                    let new_t = time_for_x(pos.x);
                    if (new_t - old_t).abs() > 1e-4 {
                        if let Some(st) = self.current_stack_mut() {
                            if st.active_clip_mut().move_bone_key(bi, old_t, new_t, KEY_EPS) {
                                self.key_drag_old_time = Some(new_t);
                                self.play_time = new_t;
                                self.sync_working_pose();
                            }
                        }
                    }
                }
            } else {
                if let Some(snap) = self.key_drag_snapshot.take() {
                    self.history.record("Move Keyframe", snap);
                }
                self.key_drag_old_time = None;
            }
        } else if (resp.clicked() || resp.dragged_by(egui::PointerButton::Primary))
            && self.active_stack.is_some()
        {
            if let Some(pos) = resp.interact_pointer_pos() {
                self.playing = false;
                self.play_time = time_for_x(pos.x);
                self.sync_working_pose();
            }
        }
    }

    fn draw_graph_editor_panel(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            for ch in [
                CurveChannel::Tx,
                CurveChannel::Ty,
                CurveChannel::Tz,
                CurveChannel::Rx,
                CurveChannel::Ry,
                CurveChannel::Rz,
                CurveChannel::Sx,
                CurveChannel::Sy,
                CurveChannel::Sz,
            ] {
                ui.selectable_value(&mut self.curve_channel, ch, ch.label());
            }
            ui.separator();
            ui.selectable_value(&mut self.curve_tangent_mode, TangentMode::Auto, "Auto");
            ui.selectable_value(&mut self.curve_tangent_mode, TangentMode::Linear, "Linear");
            ui.selectable_value(&mut self.curve_tangent_mode, TangentMode::Step, "Step");
            ui.checkbox(&mut self.curve_clamp_overshoot, "Clamp Overshoot");
        });

        let (Some(bi), Some(st)) = (self.render_opts.selected_bone, self.current_stack()) else {
            ui.label("본과 활성 클립을 선택하면 커브가 표시됩니다.");
            return;
        };
        let dur = st.duration().max(0.1);
        let clip = st.active_clip();
        let track = clip.tracks.iter().find(|tr| tr.bone_index == bi);

        let mut curve_keys: Vec<CurveKey> = match (track, self.curve_channel) {
            (Some(tr), CurveChannel::Tx) => tr
                .translations
                .iter()
                .map(|&(t, v)| CurveKey::new(t, v.x, self.curve_tangent_mode))
                .collect(),
            (Some(tr), CurveChannel::Ty) => tr
                .translations
                .iter()
                .map(|&(t, v)| CurveKey::new(t, v.y, self.curve_tangent_mode))
                .collect(),
            (Some(tr), CurveChannel::Tz) => tr
                .translations
                .iter()
                .map(|&(t, v)| CurveKey::new(t, v.z, self.curve_tangent_mode))
                .collect(),
            (Some(tr), CurveChannel::Rx) => extract_euler_curves(tr)[0]
                .iter()
                .map(|k| CurveKey::new(k.time, k.value, self.curve_tangent_mode))
                .collect(),
            (Some(tr), CurveChannel::Ry) => extract_euler_curves(tr)[1]
                .iter()
                .map(|k| CurveKey::new(k.time, k.value, self.curve_tangent_mode))
                .collect(),
            (Some(tr), CurveChannel::Rz) => extract_euler_curves(tr)[2]
                .iter()
                .map(|k| CurveKey::new(k.time, k.value, self.curve_tangent_mode))
                .collect(),
            (Some(tr), CurveChannel::Sx) => tr
                .scales
                .iter()
                .map(|&(t, v)| CurveKey::new(t, v.x, self.curve_tangent_mode))
                .collect(),
            (Some(tr), CurveChannel::Sy) => tr
                .scales
                .iter()
                .map(|&(t, v)| CurveKey::new(t, v.y, self.curve_tangent_mode))
                .collect(),
            (Some(tr), CurveChannel::Sz) => tr
                .scales
                .iter()
                .map(|&(t, v)| CurveKey::new(t, v.z, self.curve_tangent_mode))
                .collect(),
            (None, _) => Vec::new(),
        };

        let avail = ui.available_size();
        let (rect, resp) = ui.allocate_exact_size(
            egui::vec2(avail.x.max(80.0), avail.y.max(90.0)),
            egui::Sense::click_and_drag(),
        );
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 3.0, egui::Color32::from_rgb(22, 24, 30));

        let (mut vmin, mut vmax) = if curve_keys.is_empty() {
            (-1.0_f32, 1.0_f32)
        } else {
            let mut mn = f32::INFINITY;
            let mut mx = f32::NEG_INFINITY;
            for k in &curve_keys {
                mn = mn.min(k.value);
                mx = mx.max(k.value);
            }
            let pad = ((mx - mn) * 0.25).max(1.0);
            (mn - pad, mx + pad)
        };
        if (vmax - vmin).abs() < 1e-4 {
            vmin -= 1.0;
            vmax += 1.0;
        }

        let x_for_t = |t: f64| -> f32 {
            rect.min.x + 12.0 + ((t / dur).clamp(0.0, 1.0) as f32) * (rect.width() - 24.0).max(1.0)
        };
        let y_for_v = |v: f32| -> f32 {
            let frac = ((v - vmin) / (vmax - vmin)).clamp(0.0, 1.0);
            rect.max.y - 10.0 - frac * (rect.height() - 20.0).max(1.0)
        };
        let v_for_y = |y: f32| -> f32 {
            let frac = ((rect.max.y - 10.0 - y) / (rect.height() - 20.0).max(1.0)).clamp(0.0, 1.0);
            vmin + frac * (vmax - vmin)
        };

        // Zero line
        if vmin <= 0.0 && vmax >= 0.0 {
            let y0 = y_for_v(0.0);
            painter.line_segment(
                [egui::pos2(rect.min.x, y0), egui::pos2(rect.max.x, y0)],
                egui::Stroke::new(1.0, egui::Color32::from_rgb(55, 62, 75)),
            );
        }

        // Sampled curve
        if !curve_keys.is_empty() {
            let samples = 96;
            let mut pts = Vec::with_capacity(samples + 1);
            for s in 0..=samples {
                let t = dur * (s as f64 / samples as f64);
                if let Some(v) = eval_curve(&curve_keys, t, self.curve_clamp_overshoot) {
                    pts.push(egui::pos2(x_for_t(t), y_for_v(v)));
                }
            }
            if pts.len() >= 2 {
                painter.add(egui::Shape::line(
                    pts,
                    egui::Stroke::new(2.0, egui::Color32::from_rgb(90, 200, 250)),
                ));
            }
        }

        // Key nodes & drag interaction
        if resp.drag_started_by(egui::PointerButton::Primary) {
            if let Some(mpos) = resp.interact_pointer_pos() {
                if let Some((ki, _)) = curve_keys.iter().enumerate().min_by(|(_, a), (_, b)| {
                    let da = egui::pos2(x_for_t(a.time), y_for_v(a.value)).distance(mpos);
                    let db = egui::pos2(x_for_t(b.time), y_for_v(b.value)).distance(mpos);
                    da.total_cmp(&db)
                }) {
                    let d = egui::pos2(x_for_t(curve_keys[ki].time), y_for_v(curve_keys[ki].value))
                        .distance(mpos);
                    if d <= 10.0 {
                        self.curve_drag_key = Some(ki);
                        self.curve_drag_snapshot = self.current_stack().cloned();
                    }
                }
            }
        }

        let mut edited_curve = false;
        if let Some(ki) = self.curve_drag_key {
            if resp.dragged_by(egui::PointerButton::Primary) {
                if let Some(mpos) = resp.interact_pointer_pos() {
                    if let Some(k) = curve_keys.get_mut(ki) {
                        k.value = v_for_y(mpos.y);
                        edited_curve = true;
                    }
                }
            } else {
                if let Some(snap) = self.curve_drag_snapshot.take() {
                    self.history.record("Edit Curve Key", snap);
                }
                self.curve_drag_key = None;
            }
        }

        for (ki, k) in curve_keys.iter().enumerate() {
            let p = egui::pos2(x_for_t(k.time), y_for_v(k.value));
            let col = if self.curve_drag_key == Some(ki) {
                egui::Color32::WHITE
            } else {
                egui::Color32::from_rgb(255, 175, 45)
            };
            painter.circle_filled(p, 4.5, col);
        }

        // Playhead
        let ph_x = x_for_t(self.play_time);
        painter.line_segment(
            [egui::pos2(ph_x, rect.min.y), egui::pos2(ph_x, rect.max.y)],
            egui::Stroke::new(1.5, egui::Color32::from_rgb(235, 80, 80)),
        );

        if edited_curve {
            let ch = self.curve_channel;
            let clamp = self.curve_clamp_overshoot;
            if let Some(st) = self.current_stack_mut() {
                if let Some(tr) = st.active_clip_mut().tracks.iter_mut().find(|t| t.bone_index == bi)
                {
                    match ch {
                        CurveChannel::Tx | CurveChannel::Ty | CurveChannel::Tz => {
                            for (i, k) in curve_keys.iter().enumerate() {
                                if let Some((_, v)) = tr.translations.get_mut(i) {
                                    match ch {
                                        CurveChannel::Tx => v.x = k.value,
                                        CurveChannel::Ty => v.y = k.value,
                                        CurveChannel::Tz => v.z = k.value,
                                        _ => {}
                                    }
                                }
                            }
                        }
                        CurveChannel::Rx | CurveChannel::Ry | CurveChannel::Rz => {
                            let mut all = extract_euler_curves(tr);
                            let axis = match ch {
                                CurveChannel::Rx => 0,
                                CurveChannel::Ry => 1,
                                _ => 2,
                            };
                            all[axis] = curve_keys;
                            apply_euler_curves_to_track(tr, &all, clamp);
                        }
                        CurveChannel::Sx | CurveChannel::Sy | CurveChannel::Sz => {
                            for (i, k) in curve_keys.iter().enumerate() {
                                if let Some((_, v)) = tr.scales.get_mut(i) {
                                    match ch {
                                        CurveChannel::Sx => v.x = k.value.clamp(0.05, 10.0),
                                        CurveChannel::Sy => v.y = k.value.clamp(0.05, 10.0),
                                        CurveChannel::Sz => v.z = k.value.clamp(0.05, 10.0),
                                        _ => {}
                                    }
                                }
                            }
                        }
                    }
                }
            }
            self.sync_working_pose();
        }
    }

    fn draw_viewport_panel(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        frame: &mut eframe::Frame,
    ) {
        let avail = ui.available_size();
        let ppp = ctx.pixels_per_point();
        let px_w = ((avail.x * ppp).round() as u32).max(1);
        let px_h = ((avail.y * ppp).round() as u32).max(1);

        if let (Some(render_state), Some(tex_id)) = (frame.wgpu_render_state(), self.viewport_tex_id)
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
            let mut ghosts = Vec::new();
            let mut trail = Vec::new();
            if let (Some(model), Some(st)) = (&self.model, self.active_stack.and_then(|i| self.stacks.get(i))) {
                if self.show_ghosts {
                    let keys = st.active_clip().all_key_times();
                    if let Some(&prev_t) = keys.iter().rev().find(|&&t| t < self.play_time - KEY_EPS) {
                        let p = st.evaluate(&model.skeleton, prev_t);
                        ghosts.push((model.skeleton.compute_world_matrices(&p), [0.35, 0.55, 0.95, 0.45]));
                    }
                    if let Some(&next_t) = keys.iter().find(|&&t| t > self.play_time + KEY_EPS) {
                        let p = st.evaluate(&model.skeleton, next_t);
                        ghosts.push((model.skeleton.compute_world_matrices(&p), [0.35, 0.90, 0.50, 0.45]));
                    }
                }
                if self.show_trail {
                    if let Some(bi) = self.render_opts.selected_bone {
                        let dur = st.duration();
                        let samples = 36;
                        for s in 0..=samples {
                            let t = dur * (s as f64 / samples as f64);
                            let p = st.evaluate(&model.skeleton, t);
                            let w = model.skeleton.compute_world_matrices(&p);
                            if let Some(m) = w.get(bi) {
                                trail.push(m.transform_point3(glam::Vec3::ZERO));
                            }
                        }
                    }
                }
            }
            self.render_opts.ghost_poses = ghosts;
            self.render_opts.motion_trail = trail;
            let aspect = (px_w as f32) / (px_h as f32).max(1.0);
            let view_proj = self.camera.view_proj(aspect);

            self.renderer.render(
                &render_state.device,
                &render_state.queue,
                view_proj,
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
            let rect = response.rect;
            let vp_painter = ui.painter_at(rect);

            // CoM & support points overlay
            if self.show_com {
                if let Some(model) = &self.model {
                    let com = compute_com_and_support(&model.skeleton, &world_mats);
                    let rmin = Vec2::new(rect.min.x, rect.min.y);
                    let rsize = Vec2::new(rect.width(), rect.height());
                    if let (Some((cw, _)), Some((cg, _))) = (
                        project_point(com.com_world, view_proj, rmin, rsize),
                        project_point(com.com_ground, view_proj, rmin, rsize),
                    ) {
                        let cw_p = egui::pos2(cw.x, cw.y);
                        let cg_p = egui::pos2(cg.x, cg.y);
                        let col = if com.is_balanced {
                            egui::Color32::from_rgb(80, 220, 120)
                        } else {
                            egui::Color32::from_rgb(240, 75, 75)
                        };
                        vp_painter.line_segment([cw_p, cg_p], egui::Stroke::new(1.5, col));
                        vp_painter.circle_filled(cg_p, 6.0, col);
                        vp_painter.circle_stroke(cg_p, 6.5, egui::Stroke::new(1.2, egui::Color32::WHITE));
                    }
                    for &sp in &com.support_points {
                        if let Some((ps, _)) = project_point(sp, view_proj, rmin, rsize) {
                            vp_painter.circle_filled(
                                egui::pos2(ps.x, ps.y),
                                3.5,
                                egui::Color32::from_rgba_unmultiplied(120, 200, 255, 190),
                            );
                        }
                    }
                }
            }

            // Draw control points + interactive 3D gizmo
            if self.show_controls {
                if let Some(model) = &self.model {
                    let skel_clone = model.skeleton.clone();
                    draw_control_points(
                        &vp_painter,
                        &skel_clone,
                        &world_mats,
                        view_proj,
                        rect,
                        self.render_opts.selected_bone,
                    );

                    let outcome = draw_and_interact_gizmo(
                        ctx,
                        &vp_painter,
                        &mut self.gizmo,
                        &skel_clone,
                        &self.working_pose,
                        &world_mats,
                        view_proj,
                        self.camera.eye(),
                        self.camera.target,
                        rect,
                        self.render_opts.selected_bone,
                    );

                    match outcome {
                        GizmoOutcome::Idle => {}
                        GizmoOutcome::DragStarted => {
                            self.playing = false;
                            self.ensure_active_stack();
                            self.gizmo_drag_snapshot = self.current_stack().cloned();
                            self.ik_drag_start_pose = Some(self.working_pose.clone());
                        }
                        GizmoOutcome::Dragging { bone_index, new_local } => {
                            self.playing = false;
                            if self.ik_mode && self.gizmo.mode == GizmoMode::Translate {
                                if let Some(target_world) = self
                                    .gizmo
                                    .active_drag
                                    .as_ref()
                                    .map(|d| d.parent_world.transform_point3(new_local.translation))
                                {
                                    let base_pose = self
                                        .ik_drag_start_pose
                                        .as_deref()
                                        .unwrap_or(&self.working_pose);
                                    let solved = if let Some((rb, mb, eb)) =
                                        auto_detect_two_bone_chain(&skel_clone, bone_index)
                                    {
                                        solve_two_bone_ik(
                                            &skel_clone,
                                            base_pose,
                                            rb,
                                            mb,
                                            eb,
                                            target_world,
                                            None,
                                            self.ik_limits,
                                        )
                                    } else {
                                        let chain = auto_detect_chain(&skel_clone, bone_index, 4);
                                        solve_fabrik(
                                            &skel_clone,
                                            base_pose,
                                            &chain,
                                            target_world,
                                            16,
                                            1e-4,
                                            self.ik_limits,
                                        )
                                    };
                                    self.apply_pose_diff_to_working_and_key(&skel_clone, &solved);
                                }
                            } else {
                                if let Some(slot) = self.working_pose.get_mut(bone_index) {
                                    *slot = new_local;
                                }
                                if self.auto_key {
                                    self.key_bone_at_current_time(bone_index, new_local);
                                }
                            }
                        }
                        GizmoOutcome::DragEnded { changed } => {
                            self.ik_drag_start_pose = None;
                            if changed {
                                if let Some(snap) = self.gizmo_drag_snapshot.take() {
                                    self.history.record("Gizmo Pose Edit", snap);
                                }
                            } else {
                                self.gizmo_drag_snapshot = None;
                            }
                        }
                    }
                }
            }

            // Left click bone picking when not dragging gizmo
            if !self.gizmo.is_dragging() && response.clicked_by(egui::PointerButton::Primary) {
                if let Some(pos) = response.interact_pointer_pos() {
                    let rmin = Vec2::new(rect.min.x, rect.min.y);
                    let rsize = Vec2::new(rect.width(), rect.height());
                    if let Some(picked) = pick_bone_2d(
                        Vec2::new(pos.x, pos.y),
                        rmin,
                        rsize,
                        view_proj,
                        &world_mats,
                        18.0,
                    ) {
                        self.render_opts.selected_bone = Some(picked);
                    }
                }
            }

            // Orbit / Pan / Zoom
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

            // HUD overlay
            let hud_text = if let Some(m) = &self.model {
                let layer_txt = self
                    .current_stack()
                    .and_then(|s| s.active_layer.and_then(|i| s.layers.get(i)))
                    .map(|l| l.name.as_str())
                    .unwrap_or("Base");
                format!(
                    "{} | Bones: {} | Layer: {} | {:.0} FPS | {}",
                    m.name,
                    m.skeleton.bones.len(),
                    layer_txt,
                    self.fps_smooth,
                    self.status_msg
                )
            } else {
                format!("No Model | {:.0} FPS | {}", self.fps_smooth, self.status_msg)
            };
            vp_painter.text(
                rect.min + egui::vec2(12.0, 10.0),
                egui::Align2::LEFT_TOP,
                hud_text,
                egui::FontId::monospace(12.5),
                egui::Color32::from_rgba_unmultiplied(230, 235, 245, 225),
            );
        }
    }
}

fn draw_diamond(painter: &egui::Painter, center: egui::Pos2, r: f32, color: egui::Color32) {
    let pts = vec![
        egui::pos2(center.x, center.y - r),
        egui::pos2(center.x + r, center.y),
        egui::pos2(center.x, center.y + r),
        egui::pos2(center.x - r, center.y),
    ];
    painter.add(egui::Shape::convex_polygon(pts, color, egui::Stroke::NONE));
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

fn build_korean_font_definitions() -> egui::FontDefinitions {
    let mut fonts = egui::FontDefinitions::default();
    let windir = std::env::var_os("WINDIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    let fonts_dir = windir.join("Fonts");
    let candidates = ["malgun.ttf", "malgunsl.ttf", "gulim.ttc", "batang.ttc"];

    for name in candidates {
        let path = fonts_dir.join(name);
        if let Ok(bytes) = std::fs::read(&path) {
            fonts.font_data.insert(
                "korean".to_owned(),
                std::sync::Arc::new(egui::FontData::from_owned(bytes)),
            );
            for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
                let list = fonts.families.entry(family).or_default();
                let insert_at = 1.min(list.len());
                list.insert(insert_at, "korean".to_owned());
            }
            break;
        }
    }
    fonts
}

fn install_korean_fonts(ctx: &egui::Context) {
    ctx.set_fonts(build_korean_font_definitions());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn korean_font_registered_and_resolves_hangul() {
        let defs = build_korean_font_definitions();
        assert!(
            defs.font_data.contains_key("korean"),
            "Windows system Korean font was not loaded"
        );
        assert!(defs.families[&egui::FontFamily::Proportional]
            .iter()
            .any(|name| name == "korean"));
        assert!(defs.families[&egui::FontFamily::Monospace]
            .iter()
            .any(|name| name == "korean"));

        let ctx = egui::Context::default();
        install_korean_fonts(&ctx);
        let mut out = ctx.run_ui(Default::default(), |ui| {
            let galley = ui.painter().layout_no_wrap(
                "한글포즈".to_owned(),
                egui::FontId::proportional(14.0),
                egui::Color32::WHITE,
            );
            assert!(galley.size().x > 20.0, "expected non-zero Hangul width");
            let mut uvs = Vec::new();
            for ch in ['한', '글', '포', '즈'] {
                let g = galley
                    .rows
                    .first()
                    .and_then(|r| r.glyphs.iter().find(|g| g.chr == ch))
                    .expect("glyph should be laid out");
                assert!(
                    g.advance_width > 0.0 && g.size().x > 0.0 && g.size().y > 0.0,
                    "glyph {ch} missing or zero-sized"
                );
                uvs.push(g.uv_rect);
            }
            assert!(
                uvs[0] != uvs[1] && uvs[1] != uvs[2] && uvs[2] != uvs[3],
                "Hangul glyphs collapsed to replacement box"
            );
        });
        out.textures_delta.clear();
    }
}
