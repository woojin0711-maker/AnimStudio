// Release builds start without a console window; closing that console used to kill the app
// without its exit autosave. Debug builds keep it for logs.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod simple_mode_ui;
mod constraints_ui;
mod facial_audio_ui;
mod features;
mod gizmo;
mod graph_editor;
mod help;
mod lang;
mod physics_ui;
mod picker_studio_ui;
mod playblast;
mod preset_drawer;
mod production_ui;
mod renderer;
mod rig_ui;
mod rpc;
mod shortcuts;
mod stage_tools_ui;
mod undo;
mod updater;

use std::path::PathBuf;

use anim_core::{
    character_forward, load_clips_for_skeleton,
    load_model, load_project, locate, sample_pose, view_yaw, LayerStack, OrbitCamera, PresetStore, Transform, TOP_PITCH,
};
use eframe::egui;
use eframe::egui_wgpu::wgpu;

use crate::app::AnimApp;
use crate::renderer::{contact_sheet, sheet_cols, RenderOptions, ViewportRenderer};

struct CliArgs {
    load: Option<PathBuf>,
    anim: Option<PathBuf>,
    project: Option<PathBuf>,
    time: f64,
    /// More than one time renders a contact sheet.
    times: Vec<f64>,
    view: Option<String>,
    /// `view` is taken from where the character faces at 0 s, not in each frame.
    fixed_view: bool,
    yaw: Option<f32>,
    pitch: Option<f32>,
    /// Index of the bone to go close to, and how many metres around it to show.
    focus: Option<usize>,
    focus_radius: f32,
    bones: bool,
    silhouette: bool,
    snapshot: Option<PathBuf>,
    /// A `CaptureOverlay` as JSON, written by the MCP server.
    overlay: Option<PathBuf>,
    width: u32,
    height: u32,
}

fn parse_args() -> CliArgs {
    let mut args = std::env::args().skip(1);
    let mut out = CliArgs {
        load: None,
        anim: None,
        project: None,
        time: 0.0,
        times: Vec::new(),
        view: None,
        fixed_view: false,
        yaw: None,
        pitch: None,
        focus: None,
        focus_radius: 0.3,
        bones: false,
        silhouette: false,
        snapshot: None,
        overlay: None,
        width: 1280,
        height: 720,
    };

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--load" => out.load = args.next().map(PathBuf::from),
            "--anim" => out.anim = args.next().map(PathBuf::from),
            "--project" => out.project = args.next().map(PathBuf::from),
            "--time" => {
                if let Some(v) = args.next().and_then(|s| s.parse::<f64>().ok()) {
                    out.time = v;
                }
            }
            "--times" => {
                out.times = args
                    .next()
                    .map(|s| s.split(',').filter_map(|v| v.trim().parse::<f64>().ok()).collect())
                    .unwrap_or_default();
            }
            "--view" => out.view = args.next(),
            "--fixed-view" => out.fixed_view = true,
            "--yaw" => out.yaw = args.next().and_then(|s| s.parse::<f32>().ok()),
            "--pitch" => out.pitch = args.next().and_then(|s| s.parse::<f32>().ok()),
            "--focus" => out.focus = args.next().and_then(|s| s.parse().ok()),
            "--focus-radius" => out.focus_radius = args.next().and_then(|s| s.parse().ok()).unwrap_or(0.3),
            "--bones" => out.bones = true,
            "--silhouette" => out.silhouette = true,
            "--snapshot" => out.snapshot = args.next().map(PathBuf::from),
            "--overlay" => out.overlay = args.next().map(PathBuf::from),
            "--size" => {
                if let Some(s) = args.next() {
                    if let Some((w, h)) = s.split_once('x') {
                        if let (Ok(wi), Ok(hi)) = (w.parse::<u32>(), h.parse::<u32>()) {
                            // Same limits as the in-app capture; the GPU caps textures at 8K.
                            out.width = wi.clamp(64, 4096);
                            out.height = hi.clamp(64, 4096);
                        }
                    }
                }
            }
            _ => {}
        }
    }
    out
}

fn run_headless_snapshot(cli: &CliArgs, out_path: &PathBuf) -> Result<(), String> {
    let times = if cli.times.is_empty() { vec![cli.time] } else { cli.times.clone() };
    let mut props = Vec::new();
    let overlay: anim_core::CaptureOverlay = match &cli.overlay {
        Some(p) => serde_json::from_slice(&std::fs::read(p).map_err(|e| format!("오버레이 읽기 실패: {e}"))?)
            .map_err(|e| format!("오버레이 형식 오류: {e}"))?,
        None => Default::default(),
    };
    let mut extra = RenderOptions { silhouette: cli.silhouette, ..Default::default() };
    let mut prop_clip = None;
    let (model, poses, first_pose, face) = if let Some(proj_path) = &cli.project {
        let mut proj = load_project(proj_path).map_err(|e| format!("프로젝트 로드 실패: {e}"))?;
        let model = proj.load_model(&locate(proj_path, &proj.model_path)).map_err(|e| format!("모델 로드 실패: {e}"))?;
        if let Some(w) = proj.drop_lost_props(model.skeleton.bones.len()) {
            eprintln!("{w}");
        }
        for sp in proj.props.iter().filter(|p| p.visible) {
            props.push(sp.rebuild(&PresetStore::new(PresetStore::default_root_dir()))?);
        }
        prop_clip = proj.active_stack.filter(|&i| i < proj.stacks.len()).or_else(|| (!proj.stacks.is_empty()).then_some(0));
        let stack = proj
            .active_stack
            .and_then(|i| proj.stacks.get(i))
            .or(proj.stacks.first());
        let poses: Vec<Vec<Transform>> = times
            .iter()
            .map(|&t| {
                stack
                    .map(|st| st.evaluate(&model.skeleton, t))
                    .unwrap_or_else(|| model.skeleton.rest_pose())
            })
            .collect();
        crate::renderer::apply_capture_overlay(&mut extra, &overlay, &model.skeleton, stack, &props, prop_clip);
        let first = stack.map_or_else(|| model.skeleton.rest_pose(), |st| st.evaluate(&model.skeleton, 0.0));
        (model, poses, first, stack.cloned())
    } else {
        let model_path = cli
            .load
            .as_ref()
            .ok_or_else(|| "--snapshot 사용 시 --load 또는 --project가 필요합니다.".to_string())?;
        let mut model = load_model(model_path).map_err(|e| format!("모델 로드 실패: {e}"))?;

        if let Some(anim_path) = &cli.anim {
            let clips = load_clips_for_skeleton(anim_path, &model.skeleton)
                .map_err(|e| format!("애니메이션 로드 실패: {e}"))?;
            model.clips.extend(clips);
        }

        let clip = model
            .clips
            .last()
            .filter(|_| cli.anim.is_some())
            .or(model.clips.first());
        let poses: Vec<Vec<Transform>> = times
            .iter()
            .map(|&t| match clip {
                Some(c) => sample_pose(&model.skeleton, c, t),
                None => model.skeleton.rest_pose(),
            })
            .collect();
        let first = clip.map_or_else(|| model.skeleton.rest_pose(), |c| sample_pose(&model.skeleton, c, 0.0));
        let face = clip.cloned().map(LayerStack::from_base);
        (model, poses, first, face)
    };

    let mats: Vec<_> = poses
        .iter()
        .map(|pose| {
            let world_mats = model.skeleton.compute_world_matrices(pose);
            let skin_mats: Vec<_> = world_mats
                .iter()
                .zip(model.skeleton.bones.iter())
                .map(|(&w, b)| w * b.inverse_bind)
                .collect();
            (world_mats, skin_mats)
        })
        .collect();
    // One frame for the whole sheet, so the character moves across it instead of the camera.
    let (mut posed_min, mut posed_max) = model.compute_posed_bounds(&mats[0].1);
    for (_, skin) in &mats[1..] {
        let (a, b) = model.compute_posed_bounds(skin);
        posed_min = posed_min.min(a);
        posed_max = posed_max.max(b);
    }

    // The enemy's place and a path may reach outside the body: keep them in the picture.
    for v in &extra.overlay_lines {
        posed_min = posed_min.min(v.position.into());
        posed_max = posed_max.max(v.position.into());
    }

    let mut camera = OrbitCamera::default();
    camera.frame_bounds(posed_min, posed_max);
    if let Some(p) = cli.pitch.or((cli.view.as_deref() == Some("top")).then_some(TOP_PITCH)) {
        camera.pitch = p;
    }

    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        compatible_surface: None,
        force_fallback_adapter: false,
        apply_limit_buckets: false,
    }))
    .map_err(|e| format!("GPU 어댑터 요청 실패: {e:?}"))?;

    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("anim_snapshot_device"),
        required_features: wgpu::Features::empty(),
        required_limits: wgpu::Limits::default(),
        memory_hints: Default::default(),
        trace: Default::default(),
        experimental_features: Default::default(),
    }))
    .map_err(|e| format!("GPU 디바이스 생성 실패: {e}"))?;

    let mut renderer = ViewportRenderer::new(&device, &queue, cli.width, cli.height);
    renderer.upload_model(&device, &queue, &model);
    renderer.upload_props(&device, &queue, &props);

    let aspect = (cli.width as f32) / (cli.height as f32).max(1.0);
    let mut frames = Vec::with_capacity(poses.len());
    for ((pose, (world_mats, skin_mats)), &t) in poses.iter().zip(&mats).zip(&times) {
        let mut cam = camera.clone();
        // A named view follows the character's facing in each frame, unless it is to stay put.
        let view_y = cli
            .view
            .as_deref()
            .and_then(|v| view_yaw(v, character_forward(&model.skeleton, if cli.fixed_view { &first_pose } else { pose })));
        if let Some(y) = view_y.or(cli.yaw) {
            cam.yaw = y;
        }
        if let Some(m) = cli.focus.and_then(|b| world_mats.get(b)) {
            cam.look_closely(m.w_axis.truncate(), cli.focus_radius);
        }
        let opts = RenderOptions {
            show_mesh: true,
            show_bones: cli.bones,
            show_grid: true,
            silhouette: cli.silhouette,
            selected_bone: None,
            prop_skins: crate::renderer::prop_skins(world_mats, &props, prop_clip, t),
            ghost_poses: extra.ghost_poses.clone(),
            ghost_props: extra.ghost_props.clone(),
            overlay_lines: extra.overlay_lines.clone(),
            ..Default::default()
        };
        renderer.show_morphs(&queue, &model, face.as_ref(), t);
        renderer.render(
            &device,
            &queue,
            cam.view_proj(aspect),
            cam.eye(),
            Some(&model),
            world_mats,
            skin_mats,
            &opts,
        );
        frames.push(renderer.readback_rgba(&device, &queue));
    }

    if let Some(parent) = out_path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
    }
    if out_path.extension().is_some_and(|e| e.eq_ignore_ascii_case("gif")) {
        // Plays at the pace the times were given in, so evenly spaced times run at true speed.
        let span = times[times.len() - 1] - times[0];
        let fps = if span > 1e-3 { ((times.len() - 1) as f64 / span) as f32 } else { 10.0 };
        crate::playblast::write_animated_gif(out_path, &frames, cli.width as u16, cli.height as u16, fps)?;
    } else {
        let cols = sheet_cols(frames.len());
        let rows = (frames.len() as u32).div_ceil(cols);
        let img = image::RgbaImage::from_raw(
            cli.width * cols,
            cli.height * rows,
            contact_sheet(&frames, cli.width, cli.height, cols),
        )
        .ok_or_else(|| "스냅샷 이미지 버퍼 크기 불일치".to_string())?;
        img.save(out_path).map_err(|e| format!("PNG 저장 실패: {e}"))?;
    }

    let height = posed_max.y - posed_min.y;
    println!(
        "Snapshot saved: {} | model={} | bones={} | verts={} | tris={} | posed_height={:.3}m",
        out_path.display(),
        model.name,
        model.skeleton.bones.len(),
        model.total_vertices(),
        model.total_triangles(),
        height,
    );
    Ok(())
}

/// Release builds have no console of their own; print into the terminal that started us.
#[cfg(windows)]
fn attach_parent_console() {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn AttachConsole(process_id: u32) -> i32;
    }
    const ATTACH_PARENT_PROCESS: u32 = u32::MAX;
    // SAFETY: no pointers involved; it only fails when the parent has no console or we have one.
    unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
}

fn main() {
    let cli = parse_args();
    if let Some(out_path) = &cli.snapshot {
        #[cfg(windows)]
        attach_parent_console();
        if let Err(e) = run_headless_snapshot(&cli, out_path) {
            eprintln!("Error: {e}");
            std::process::exit(1);
        }
        return;
    }

    updater::cleanup_old();
    let native_options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("AnimStudio")
            .with_inner_size([1440.0, 900.0])
            .with_min_inner_size([960.0, 600.0])
            .with_resizable(true),
        renderer: eframe::Renderer::Wgpu,
        ..Default::default()
    };

    let load_path = cli.load;
    let anim_path = cli.anim;
    let project_path = cli.project;
    if let Err(e) = eframe::run_native(
        "AnimStudio",
        native_options,
        Box::new(move |cc| Ok(Box::new(AnimApp::new(cc, load_path, anim_path, project_path)))),
    ) {
        eprintln!("Failed to launch AnimStudio: {e}");
        std::process::exit(1);
    }
}
