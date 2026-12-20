use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant, SystemTime};

use anim_core::{
    adapt_pose_to_terrain, align_bone_with_parent, apply_auto_twist_bones, apply_hitstop_impact, apply_pinned_limbs_ik,
    apply_style_transfer_layer, apply_world_pin_to_range, attach_model_as_prop, auto_generate_colliders, auto_map_skeletons,
    bake_auto_physics_to_layer, bake_ballistic_impact_to_layer, bake_detected_foot_plants, bake_floor_collision_to_stack,
    bake_partial_ragdoll_to_layer, bake_self_collision_to_layer, bake_spring_chains_to_layer,
    bake_two_hand_grip_lock, bake_weapon_inertia_to_layer, batch_export_clips, char_scale, check_loop_continuity,
    classify_bone_part, collect_subtree_bones, compute_com_and_support, compute_prop_world_matrices,
    create_builtin_weapon_prop, detect_foot_plants, drop_body_to_floor,
    enforce_floor_collision, evaluate_morph_weights, export_bvh, export_engine_notifies_json, export_fbx, export_glb, export_usda,
    extract_root_motion, filter_leaf_selected_bones, find_hand_pair, find_mirror_bone,
    find_pelvis_or_root_bone, fix_rotation_flips, generate_smart_inbetweens, load_and_retarget_clips, load_animpack,
    autosave_work, body_travel, load_clips_for_skeleton, load_model, load_project, locate, make_in_place, make_seamless_loop, model_for_export, offset_chain_keys, travel_clip,
    mirror_edit, mirror_pose, paste_copied_pose, pick_bone_2d, pick_bones_in_rect_2d, plant_feet_to_floor,
    project_point, push_pull_pose, read_body, reduce_keys, resolve_self_collision_pose, retarget_clip, retime_stack,
    sample_bone_motion_arc, save_animpack, save_project, save_project_compressed, score_motion_genre, smooth_bone_range, solve_viewport_translate_drag, stitch_clips_crossfade,
    trim_stack, tween_pose, AnimProject, AnimSession, AttachedProp, AutoFootLockConfig, AutoPhysicsConfig, BatchExportConfig, BatchExportFormat, BodyCollider, BodyPartGroup,
    CameraNavMode, Clip, EditHistory, FbxPreset, GenreReport, HitstopConfig, KinematicMode, LayerMode, LayerStack, LiveLinkStreamer,
    Model, MotionGenre, OrbitCamera, PartKinematicConfig, PhysicsToolMode, PoseLibrary, PropSource,
    RetargetConfig, RetimeSegment, RpcResponse, SavedProp, StyleTransferConfig, TerrainBlock, TerrainKind, Transform,
    KeyKind, PROJECT_VERSION,
};
use anim_core::humanize::{bake_humanize_to_layer, HumanizeConfig};
use anim_core::camera::screen_ray;
use anim_core::rig::{
    apply_rig, arachnid_template, fit_humanoid_template, interior_point, interior_point_near,
    mirror_model_weights_lr, ray_crossings,
    paint_weights, quadruped_template, ray_hits, skinned_positions, smooth_model_weights,
    winged_humanoid_template, RigDraft,
};
use anim_core::{
    add_bone, character_forward, cut_clip_for_stitch, remove_bone, view_yaw, BoneEdit,
};
use eframe::egui;
use eframe::egui_wgpu;
use glam::{Mat4, Quat, Vec2, Vec3};
use image::{ExtendedColorType, ImageEncoder};
use serde::{Deserialize, Serialize};

use crate::constraints_ui::ConstraintsUiState;
use crate::facial_audio_ui::FacialAudioUiState;
use crate::features::{feature_checkboxes, Feature};
use crate::gizmo::{
    apply_gizmo_delta_to_pose, draw_and_interact_gizmo, draw_control_points,
    draw_pinned_bone_markers, GizmoDragDelta, GizmoMode, GizmoOutcome, GizmoSpace, GizmoState,
};
use crate::graph_editor::GraphEditorState;
use crate::help::{HelpTopic, HelpUi};
use crate::lang::{euler_deg, keep_euler, frames as frames_txt, num_box, t};
use crate::physics_ui::{
    collider_handles, draw_colliders_3d_overlay, draw_physics_panel, physics_view_toggles, PhysicsUiAction,
    PhysicsUiState,
};
use crate::picker_studio_ui::PickerStudioUiState;
use crate::preset_drawer::{PresetDrawerAction, PresetDrawerState};
use crate::production_ui::{draw_production_panel, draw_retarget_settings, ProductionUiAction, ProductionUiState};
use crate::renderer::{contact_sheet, sheet_cols, RenderOptions, ShadingMode, ViewportRenderer};
use crate::rig_ui::{draw_rig_panel, RigUiAction, RigUiState, WeightSnapshot};
use crate::rpc::RpcBridge;
use crate::shortcuts::{pressed_chords, Action, Shortcuts};
use crate::stage_tools_ui::StageToolsUiState;
use crate::undo::{ModelState, PhysicsSettings, Side, UndoStep};
use crate::updater;

const KEY_EPS: f64 = 1e-3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RightPanelTab {
    Pose,
    Layers,
    Polish,
    Physics,
    Props,
    Review,
    /// Used once, at the start: opened from the File menu instead of sitting in the tab row.
    Rig,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BottomTab {
    Timeline,
    GraphEditor,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
enum GhostStepMode {
    #[default]
    Frames,
    Keys,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct GhostSettings {
    mode: GhostStepMode,
    before_count: usize,
    after_count: usize,
    frame_step: u32,
    show_mesh: bool,
    show_bones: bool,
    selected_subtree_only: bool,
    opacity: f32,
    before_color: [f32; 3],
    after_color: [f32; 3],
}

impl Default for GhostSettings {
    fn default() -> Self {
        Self {
            mode: GhostStepMode::Frames,
            before_count: 3,
            after_count: 2,
            frame_step: 2,
            show_mesh: true,
            show_bones: true,
            selected_subtree_only: false,
            opacity: 0.35,
            before_color: [0.28, 0.58, 1.0],
            after_color: [0.28, 0.90, 0.52],
        }
    }
}

/// Saved to `ui_prefs.json`; fields missing from an older file take their defaults.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
struct UiPrefs {
    camera_nav_mode: CameraNavMode,
    fly_speed: f32,
    ghost_settings: GhostSettings,
    /// Projects and models opened or saved, newest first.
    recent_files: Vec<PathBuf>,
    autosave_enabled: bool,
    autosave_minutes: u64,
    ui_scale: f32,
    check_updates_on_start: bool,
    show_outliner: bool,
    show_right_panel: bool,
    show_timeline: bool,
    show_edit_tools: bool,
    show_display_toggles: bool,
    show_camera_tools: bool,
    hidden_features: Vec<Feature>,
    shortcuts: Shortcuts,
    /// Thin out the keys right after Bake Floor instead of leaving one on every frame.
    floor_bake_auto_reduce: bool,
    /// Keys in an additive layer leave the motion past the work range's In and Out unchanged.
    fence_additive_to_range: bool,
    /// Labels in English instead of Korean.
    english: bool,
}

impl Default for UiPrefs {
    fn default() -> Self {
        Self {
            camera_nav_mode: CameraNavMode::BlenderCursorZoom,
            fly_speed: 2.5,
            ghost_settings: GhostSettings::default(),
            recent_files: Vec::new(),
            autosave_enabled: true,
            autosave_minutes: 1,
            ui_scale: 1.0,
            check_updates_on_start: true,
            show_outliner: true,
            show_right_panel: true,
            show_timeline: true,
            show_edit_tools: true,
            show_display_toggles: true,
            show_camera_tools: true,
            hidden_features: Vec::new(),
            shortcuts: Shortcuts::default(),
            floor_bake_auto_reduce: true,
            fence_additive_to_range: true,
            english: false,
        }
    }
}

/// How many autosaves are kept; each new one overwrites the oldest.
const AUTOSAVE_SLOTS: usize = 10;
const MAX_RECENT_FILES: usize = 10;

fn autosave_age(time: SystemTime) -> String {
    match time.elapsed().map(|d| d.as_secs() / 60).unwrap_or(0) {
        0 => "1분 안".to_string(),
        m if m < 60 => format!("{m}분 전"),
        m if m < 60 * 24 => format!("{}시간 {}분 전", m / 60, m % 60),
        m => format!("{}일 전", m / (60 * 24)),
    }
}

/// The slot files, shared by all open windows. The first keeps the old single-file name, so an autosave left by an older
/// version is still offered back.
fn autosave_slots() -> Vec<PathBuf> {
    (1..=AUTOSAVE_SLOTS)
        .map(|i| match i {
            1 => ui_prefs_path().with_file_name("autosave.animproj.json"),
            _ => ui_prefs_path().with_file_name(format!("autosave_{i}.animproj.json")),
        })
        .collect()
}

/// A rig made in the app but not saved yet is written next to its autosave.
fn autosave_rig_path(slot: &Path) -> PathBuf {
    rig_glb_path(slot)
}

/// `<name>.rig.glb` beside a `<name>.animproj.json` or `<name>.json` project. Stripping only the
/// last extension would turn `hero.v1.json` and `hero.v2.json` into the same `hero.rig.glb`.
fn rig_glb_path(project: &Path) -> PathBuf {
    let name = project.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let lower = name.to_ascii_lowercase();
    match [".animproj.json", ".json"].iter().find(|s| lower.ends_with(*s)) {
        Some(s) => project.with_file_name(format!("{}.rig.glb", &name[..name.len() - s.len()])),
        None => project.with_extension("").with_extension("rig.glb"),
    }
}

fn json_hash(v: &impl serde::Serialize) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    serde_json::to_string(v).unwrap_or_default().hash(&mut h);
    h.finish()
}

/// Names are edited in place, without a history entry.
fn stack_names(stacks: &[LayerStack]) -> Vec<(&str, Vec<&str>, Vec<&str>)> {
    stacks
        .iter()
        .map(|s| {
            (
                s.base.name.as_str(),
                s.layers.iter().map(|l| l.name.as_str()).collect(),
                s.markers.iter().map(|m| m.name.as_str()).collect(),
            )
        })
        .collect()
}

/// Autosaves on disk with their times, newest first.
fn existing_autosaves() -> Vec<(PathBuf, SystemTime)> {
    let mut v: Vec<_> = autosave_slots()
        .into_iter()
        .filter_map(|p| {
            let t = modified(&p)?;
            Some((p, t))
        })
        .collect();
    v.sort_by(|a, b| b.1.cmp(&a.1));
    v
}

/// An empty slot if there is one, otherwise the one to overwrite. `avoid` is a slot about to be
/// recovered from, which must not be overwritten first.
fn next_autosave_slot(avoid: Option<&Path>) -> PathBuf {
    let mut slots = autosave_slots();
    slots.retain(|p| Some(p.as_path()) != avoid);
    if let Some(free) = slots.iter().find(|p| !p.exists()) {
        return free.clone();
    }
    let saves = existing_autosaves().into_iter().filter(|(p, _)| slots.contains(p));
    let saves: Vec<_> = saves.map(|(p, _)| (autosave_work(&p).map(|w| w.0), p)).collect();
    slot_to_overwrite(&saves).unwrap_or(&slots[0]).clone()
}

/// The oldest autosave, but the newest one of each work only when nothing else is left: it may be
/// the only copy. `saves` are the works and files, newest first.
fn slot_to_overwrite(saves: &[(Option<u64>, PathBuf)]) -> Option<&PathBuf> {
    let older = (0..saves.len()).rev().find(|&i| saves[..i].iter().any(|s| s.0 == saves[i].0));
    older.map(|i| &saves[i]).or(saves.last()).map(|s| &s.1)
}

/// The autosaves, newest first, as the user sees them: how old, and of what.
fn named_autosaves() -> Vec<(PathBuf, String)> {
    let named = |(path, time): (PathBuf, SystemTime)| {
        let about = autosave_work(&path).map(|w| w.1).unwrap_or_default();
        let name = Path::new(&about).file_name().map(|n| format!(", {}", n.to_string_lossy()));
        (path, autosave_age(time) + &name.unwrap_or_default())
    };
    existing_autosaves().into_iter().map(named).collect()
}

fn remove_autosaves(slots: impl IntoIterator<Item = PathBuf>) {
    for p in slots {
        let _ = std::fs::remove_file(autosave_rig_path(&p));
        let _ = std::fs::remove_file(p);
    }
}

fn modified(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

fn same_path(a: &Path, b: &Path) -> bool {
    let whole = |p: &Path| std::path::absolute(p).unwrap_or(p.to_path_buf()).to_string_lossy().to_lowercase();
    whole(a) == whole(b)
}

fn ui_prefs_path() -> PathBuf {
    if let Some(appdata) = std::env::var_os("APPDATA") {
        PathBuf::from(appdata).join("AnimStudio").join("ui_prefs.json")
    } else {
        std::env::temp_dir().join("animstudio_ui_prefs.json")
    }
}

fn load_ui_prefs() -> UiPrefs {
    let p = ui_prefs_path();
    std::fs::read_to_string(p)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn save_ui_prefs(prefs: &UiPrefs) {
    let p = ui_prefs_path();
    if let Some(parent) = p.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_string_pretty(prefs) {
        let _ = std::fs::write(p, json);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScaleEdge {
    Left,
    Right,
    ModalFromRight,
}

#[derive(Debug, Clone)]
enum TimelineKeyAction {
    Move {
        anchor_time: f64,
        items: Vec<(usize, f64)>,
        duplicate: bool,
        modal: bool,
        base_stack: LayerStack,
        changed: bool,
    },
    Scale {
        edge: ScaleEdge,
        orig_min: f64,
        orig_max: f64,
        start_mouse_x: f32,
        orig_play_time: f64,
        has_keys_before_min: bool,
        items: Vec<(usize, f64)>,
        base_stack: LayerStack,
        changed: bool,
        cur_min: f64,
        cur_max: f64,
    },
}

#[derive(Debug, Clone)]
struct PoseClipboard {
    full_pose: Vec<Transform>,
    bones: Vec<usize>,
    label: String,
}

/// Where the timeline was right-clicked.
#[derive(Clone, Copy)]
struct TlMenu {
    /// Snapped to a frame.
    time: f64,
    /// The row and time of the key under the cursor.
    key: Option<(usize, f64)>,
    /// The time of the summary-row key under the cursor, which stands for every bone.
    column: Option<f64>,
}

/// Timeline rows at or above this index are body-part headers, not bones.
const GROUP_ROW: usize = usize::MAX - 16;
fn part_name(p: BodyPartGroup, four_legged: bool) -> &'static str {
    let (ko, en) = p.labels(four_legged);
    t(ko, en)
}

fn set_pinned(pins: &mut std::collections::BTreeSet<usize>, ends: impl IntoIterator<Item = usize>, on: bool) {
    for end in ends {
        if on { pins.insert(end) } else { pins.remove(&end) };
    }
}

/// What the user did to the rows of the skeleton list this frame.
#[derive(Default)]
struct TreeClicks {
    picked: Option<usize>,
    /// Right-clicked, so its menu is opening.
    menu_on: Option<usize>,
    action: Option<Action>,
}

/// What the review tab draws over the viewport and what it last read from the clip.
struct ReviewState {
    /// A stand-in enemy is drawn, and the attack is judged against it.
    target_on: bool,
    /// Metres from where the character starts.
    distance: f32,
    /// Degrees to the right of where the character faces at rest.
    angle: f32,
    height: [f32; 2],
    /// The path of the weapon's striking end is drawn.
    trail: bool,
    /// The weapon strikes with its butt, not its tip.
    butt: bool,
    intent: Option<Result<serde_json::Value, String>>,
    score: Option<Result<serde_json::Value, String>>,
    /// Name of the clip `intent` and `score` were read from.
    read_from: String,
    /// A second clip shown as an orange figure at the same time.
    compare: Option<usize>,
    /// The second clip stands beside the character instead of inside it.
    compare_beside: bool,
    note: String,
}

impl Default for ReviewState {
    fn default() -> Self {
        Self {
            target_on: false,
            distance: 1.5,
            angle: 0.0,
            height: [0.2, 1.6],
            trail: false,
            butt: false,
            intent: None,
            score: None,
            read_from: String::new(),
            compare: None,
            compare_beside: true,
            note: String::new(),
        }
    }
}

impl ReviewState {
    /// The enemy as the session's calls take it, or null when it is off.
    fn target_json(&self) -> serde_json::Value {
        if self.target_on {
            serde_json::json!({ "distance": self.distance, "angle": self.angle, "height": self.height })
        } else {
            serde_json::Value::Null
        }
    }
}

pub struct AnimApp {
    model: Option<Model>,
    bone_hulls: Vec<Vec<Vec3>>,
    model_path: Option<PathBuf>,
    project_path: Option<PathBuf>,
    renderer: ViewportRenderer,
    viewport_tex_id: Option<egui::TextureId>,
    camera: OrbitCamera,
    camera_nav_mode: CameraNavMode,
    fly_speed: f32,
    zoom_drag_anchor: Option<Vec2>,
    render_opts: RenderOptions,

    stacks: Vec<LayerStack>,
    active_stack: Option<usize>,
    working_pose: Vec<Transform>,
    history: EditHistory<UndoStep>,
    /// `side()` as the last undo step left it. `None` takes whatever is there as the new start.
    side_seen: Option<Side>,
    /// One value changing over many frames, and the history revision its step was recorded at.
    edit_run: Option<(egui::Id, u64)>,
    /// An undo changed the model or the props; the viewport uploads them before drawing.
    model_upload: bool,
    props_upload: bool,
    gizmo: GizmoState,

    playing: bool,
    looping: bool,
    playback_speed: f32,
    use_work_range: bool,
    work_start: f64,
    work_end: f64,
    auto_key: bool,
    show_controls: bool,
    kinematics: PartKinematicConfig,
    floor_collision_enabled: bool,
    floor_y: f32,
    auto_twist: bool,
    floor_limb_slide: bool,
    show_com: bool,
    show_ghosts: bool,
    show_ghost_settings: bool,
    help_ui: HelpUi,
    show_shortcut_editor: bool,
    /// The shortcut slot waiting for a key press in the editor.
    shortcut_capture: Option<(Action, usize)>,
    ghost_settings: GhostSettings,
    show_trail: bool,
    play_time: f64,
    last_frame: Instant,
    fps_smooth: f32,

    bottom_tab: BottomTab,
    graph_editor: GraphEditorState,
    constraints_ui: ConstraintsUiState,
    facial_audio_ui: FacialAudioUiState,
    picker_studio_ui: PickerStudioUiState,
    stage_tools: StageToolsUiState,
    push_pull_factor: f32,
    push_pull_start_pose: Option<Vec<Transform>>,
    overlap_frames: f64,
    hitstop_cfg: HitstopConfig,
    /// Active drag on a 3D motion arc keyframe diamond: `(bone_index, key_time, drag_plane_world)`.
    arc_drag_key: Option<(usize, f64, Vec3)>,
    /// Background worker for non-blocking FBX / Batch / Video exports.
    async_export_rx: Option<Receiver<Result<String, String>>>,
    async_export_label: Option<String>,
    live_link: LiveLinkStreamer,
    auto_physics_cfg: AutoPhysicsConfig,
    terrain_blocks: Vec<TerrainBlock>,
    terrain_adapt_live: bool,
    genre_kind: MotionGenre,
    genre_report: Option<GenreReport>,
    style_cfg: StyleTransferConfig,

    cleanup_speed: f64,
    cleanup_smooth_radius: usize,
    cleanup_smooth_strength: f32,
    loop_blend_time: f64,
    in_place_lock_y: bool,
    in_place_keep_sway: bool,
    /// How far the ends of the clip are apart, and the edit it was measured after: it says nothing about a later one.
    loop_report: (String, u64),
    /// The active clip and the clip count `loop_report` and the detected foot plants belong to.
    measured_clip: (Option<usize>, usize),

    pose_library: PoseLibrary,
    pose_clipboard: Option<PoseClipboard>,
    new_pose_name: String,
    pin_blend: f64,
    tween_alpha: f32,
    tween_drag_pair: Option<(Vec<Transform>, Vec<Transform>)>,

    gizmo_drag_snapshot: Option<LayerStack>,
    ik_drag_start_pose: Option<Vec<Transform>>,
    gizmo_drag_start_world: Option<Vec<Mat4>>,
    /// Moving or turning a bone does the same, mirrored, to its left/right partner.
    symmetry: bool,
    /// The history revision `drop_empty_step` last looked at.
    history_checked: u64,
    all_bones_selected: bool,
    vp_box_select_start: Option<egui::Pos2>,
    vp_box_select_cur: Option<egui::Pos2>,
    last_outliner_bone: Option<usize>,
    tl_view_start: f64,
    tl_view_end: f64,
    timeline_snap_frames: bool,
    timeline_ripple_scale: bool,
    dopesheet_only_selected: bool,
    timeline_hovered: bool,
    timeline_scrubbing: bool,
    timeline_pan_accum_y: f32,
    timeline_wheel_accum_y: f32,
    tl_vscroll_dragging: bool,
    tl_hscroll_dragging: bool,
    selected_keys: Vec<(usize, f64)>,
    box_select_start: Option<egui::Pos2>,
    box_select_cur: Option<egui::Pos2>,
    timeline_key_action: Option<TimelineKeyAction>,
    dopesheet_scroll_row: usize,
    gizmo_cancelled_frame: bool,

    bone_filter: String,
    status_msg: String,
    /// What `status_msg` has said, newest last: (is an error, text).
    status_log: Vec<(bool, String)>,
    /// The last error, kept on the status bar until it is clicked away.
    status_error: Option<String>,
    /// The timeline groups its rows by body part; these groups are open.
    tl_open_parts: Vec<BodyPartGroup>,
    /// The bone the skeleton tree last scrolled to, so it follows a new selection once.
    revealed_bone: Option<usize>,
    /// Bones whose tracks sit on top of the timeline. Follows the selection, but not while
    /// the mouse is over the timeline: a row must not move away under a double-click.
    tl_top_bones: Vec<usize>,
    /// What the timeline's right-click menu was opened on.
    tl_menu: Option<TlMenu>,
    /// A right-click that cancelled a drag must not also open a menu when it is released.
    rmb_cancel: bool,
    review: ReviewState,
    rpc: RpcBridge,

    right_tab: RightPanelTab,
    physics_ui: PhysicsUiState,
    production_ui: ProductionUiState,
    attached_props: Vec<AttachedProp>,
    preset_drawer: PresetDrawerState,
    last_viewport_rect: Option<egui::Rect>,
    last_timeline_rect: Option<egui::Rect>,
    last_timeline_hover_time: Option<f64>,
    last_live_physics_time: f64,
    /// Live preview of the baked physics modes: (settings key, baked copy of the clip and the
    /// bones its physics layer drives). `None` inside means that bake failed for that key.
    physics_preview: Option<(u64, Option<(LayerStack, Vec<usize>)>)>,

    /// Hash of the content at the last save/load; `None` means unsaved (e.g. after recovery).
    saved_hash: Option<u64>,
    checked_key: u64,
    last_autosave: Instant,
    recovery_prompt: bool,
    /// Tells the open work's autosaves from those of other work and other windows. Given at the first autosave.
    work_id: Option<u64>,
    /// When the project file was last read or written here, to notice that something else wrote it since.
    project_time: Option<SystemTime>,
    /// The question asked before saving over a project that something else wrote is on screen.
    overwrite_prompt: bool,
    window_title: String,

    reduce_pos_tol: f32,
    reduce_rot_tol_deg: f32,
    humanize_cfg: HumanizeConfig,
    /// Bone adds/removes since the model file was loaded; saved in the project and replayed on load.
    bone_edits: Vec<BoneEdit>,
    new_bone_name: String,
    /// Name of the bone waiting for a delete confirmation.
    bone_remove_confirm: Option<String>,
    /// The question asked when closing over unsaved work is on screen.
    close_prompt: bool,
    close_confirmed: bool,
    rig_ui: RigUiState,

    update_check: Option<Receiver<Result<Option<updater::Release>, String>>>,
    update_available: Option<updater::Release>,
    show_update_window: bool,
    update_install: Option<Receiver<Result<(), String>>>,
    update_error: Option<String>,
    restart_after_exit: bool,
    /// A check started from the Settings menu reports "up to date" too.
    update_check_manual: bool,
    prefs: UiPrefs,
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

        let prefs = load_ui_prefs();
        crate::lang::set_english(prefs.english);
        cc.egui_ctx.set_zoom_factor(prefs.ui_scale);
        let mut app = Self {
            model: None,
            bone_hulls: Vec::new(),
            model_path: None,
            project_path: None,
            renderer,
            viewport_tex_id: Some(tex_id),
            camera: OrbitCamera::default(),
            camera_nav_mode: prefs.camera_nav_mode,
            fly_speed: prefs.fly_speed.clamp(0.3, 20.0),
            zoom_drag_anchor: None,
            render_opts: RenderOptions::default(),
            stacks: Vec::new(),
            active_stack: None,
            working_pose: Vec::new(),
            history: EditHistory::new(64),
            side_seen: None,
            edit_run: None,
            model_upload: false,
            props_upload: false,
            gizmo: GizmoState::default(),
            playing: false,
            looping: true,
            playback_speed: 1.0,
            use_work_range: false,
            work_start: 0.0,
            work_end: 1.0,
            auto_key: true,
            show_controls: true,
            kinematics: PartKinematicConfig::default(),
            floor_collision_enabled: false,
            floor_y: 0.0,
            auto_twist: true,
            floor_limb_slide: true,
            show_com: true,
            show_ghosts: false,
            show_ghost_settings: false,
            help_ui: HelpUi::default(),
            show_shortcut_editor: false,
            shortcut_capture: None,
            ghost_settings: prefs.ghost_settings.clone(),
            show_trail: false,
            play_time: 0.0,
            last_frame: Instant::now(),
            fps_smooth: 60.0,
            bottom_tab: BottomTab::Timeline,
            graph_editor: GraphEditorState::default(),
            constraints_ui: ConstraintsUiState::new(),
            facial_audio_ui: FacialAudioUiState::new(),
            picker_studio_ui: PickerStudioUiState::default(),
            stage_tools: StageToolsUiState::default(),
            push_pull_factor: 1.0,
            push_pull_start_pose: None,
            overlap_frames: 2.0,
            hitstop_cfg: HitstopConfig::default(),
            arc_drag_key: None,
            async_export_rx: None,
            async_export_label: None,
            live_link: LiveLinkStreamer::default(),
            auto_physics_cfg: AutoPhysicsConfig::default(),
            terrain_blocks: Vec::new(),
            terrain_adapt_live: false,
            genre_kind: MotionGenre::Locomotion,
            genre_report: None,
            style_cfg: StyleTransferConfig::default(),
            cleanup_speed: 2.0,
            cleanup_smooth_radius: 2,
            cleanup_smooth_strength: 0.7,
            loop_blend_time: 0.15,
            in_place_lock_y: false,
            in_place_keep_sway: true,
            loop_report: Default::default(),
            measured_clip: (None, 0),
            pose_library: PoseLibrary::default(),
            pose_clipboard: None,
            new_pose_name: "Pose_1".to_string(),
            pin_blend: 0.08,
            tween_alpha: 0.5,
            tween_drag_pair: None,
            gizmo_drag_snapshot: None,
            ik_drag_start_pose: None,
            gizmo_drag_start_world: None,
            symmetry: false,
            history_checked: 0,
            all_bones_selected: false,
            vp_box_select_start: None,
            vp_box_select_cur: None,
            last_outliner_bone: None,
            tl_view_start: 0.0,
            tl_view_end: 2.0,
            timeline_snap_frames: true,
            timeline_ripple_scale: true,
            dopesheet_only_selected: false,
            timeline_hovered: false,
            timeline_scrubbing: false,
            timeline_pan_accum_y: 0.0,
            timeline_wheel_accum_y: 0.0,
            tl_vscroll_dragging: false,
            tl_hscroll_dragging: false,
            selected_keys: Vec::new(),
            box_select_start: None,
            box_select_cur: None,
            timeline_key_action: None,
            dopesheet_scroll_row: 0,
            gizmo_cancelled_frame: false,
            bone_filter: String::new(),
            status_msg: "GLB/FBX 또는 프로젝트(.animproj.json)를 열거나 드래그하세요.".to_string(),
            status_log: Vec::new(),
            status_error: None,
            tl_open_parts: Vec::new(),
            revealed_bone: None,
            tl_top_bones: Vec::new(),
            tl_menu: None,
            rmb_cancel: false,
            review: ReviewState::default(),
            rpc: RpcBridge::start(cc.egui_ctx.clone()),
            right_tab: RightPanelTab::Pose,
            physics_ui: PhysicsUiState::default(),
            production_ui: ProductionUiState::default(),
            attached_props: Vec::new(),
            preset_drawer: PresetDrawerState::new(),
            last_viewport_rect: None,
            last_timeline_rect: None,
            last_timeline_hover_time: None,
            last_live_physics_time: 0.0,
            physics_preview: None,
            saved_hash: None,
            checked_key: 0,
            last_autosave: Instant::now(),
            recovery_prompt: !existing_autosaves().is_empty(),
            work_id: None,
            project_time: None,
            overwrite_prompt: false,
            window_title: String::new(),
            reduce_pos_tol: 0.001,
            reduce_rot_tol_deg: 0.25,
            humanize_cfg: HumanizeConfig::default(),
            bone_edits: Vec::new(),
            new_bone_name: String::new(),
            bone_remove_confirm: None,
            close_prompt: false,
            close_confirmed: false,
            rig_ui: RigUiState::default(),
            update_check: prefs
                .check_updates_on_start
                .then(|| updater::spawn_check(cc.egui_ctx.clone())),
            update_available: None,
            show_update_window: false,
            update_install: None,
            update_error: None,
            restart_after_exit: false,
            update_check_manual: false,
            prefs,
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
                self.stacks = model.clips.iter().cloned().map(LayerStack::from_base).collect();
                self.active_stack = if self.stacks.is_empty() { None } else { Some(0) };
                self.playing = false;
                self.play_time = 0.0;
                self.select_single_bone(None);
                self.vp_box_select_start = None;
                self.vp_box_select_cur = None;
                self.selected_keys.clear();
                self.forget_history();
                self.bone_edits.clear();
                self.bone_remove_confirm = None;
                self.rig_ui.reset_for_new_model();
                self.abandon_clip_edits(None);
                self.reset_bone_indexed_state();
                // The props hung off bones of the old skeleton.
                self.attached_props.clear();
                self.renderer.upload_props(&render_state.device, &render_state.queue, &[]);
                self.model_path = Some(path.to_path_buf());
                self.project_path = None;
                self.work_id = None;
                self.pose_library = PoseLibrary::default();
                // Hand-set joint limits belonged to the previous model's project.
                anim_core::set_joint_limit_overrides(Default::default());
                self.status_msg = format!(
                    "로드 완료: {} (본 {}, 정점 {}, 클립 {})",
                    model.name,
                    model.skeleton.bones.len(),
                    model.total_vertices(),
                    self.stacks.len()
                );
                self.bone_hulls = model.compute_bone_local_hulls();
                self.model = Some(model);
                self.init_model_helpers();
                if let Some(dur) = self.current_stack().map(|s| s.duration()) {
                    self.work_start = 0.0;
                    self.work_end = dur;
                    self.tl_view_start = 0.0;
                    self.tl_view_end = dur.max(0.2);
                }
                self.sync_working_pose();
                self.frame_model();
                self.mark_saved();
                self.add_recent(path);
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
                let count = new_clips.len();
                let keyed: std::collections::HashSet<usize> =
                    new_clips.iter().flat_map(|c| &c.tracks).map(|t| t.bone_index).collect();
                let (keyed, bones) = (keyed.len(), model.skeleton.bones.len());
                let other_names = if keyed * 2 < bones { anim_core::io::names_warning(path, &model.skeleton) } else { None };
                self.add_clips("애니메이션 가져오기", new_clips.into_iter().map(LayerStack::from_base).collect());
                self.status_msg = format!("애니메이션 {count}개 추가 완료 (본 {bones}개 중 {keyed}개가 움직임)");
                if let Some(w) = other_names {
                    self.status_msg = format!("{} 주의: {w}", self.status_msg);
                }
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
            Ok(mut proj) => {
                let mpath = locate(path, &proj.model_path);
                match proj.load_model(&mpath) {
                    Ok(model) => {
                        self.renderer
                            .upload_model(&render_state.device, &render_state.queue, &model);
                        self.stacks = proj.stacks;
                        self.bone_edits = proj.bone_edits;
                        self.bone_remove_confirm = None;
                        self.rig_ui.reset_for_new_model();
                        self.abandon_clip_edits(None);
                        self.reset_bone_indexed_state();
                        self.active_stack = proj
                            .active_stack
                            .filter(|&i| i < self.stacks.len())
                            .or_else(|| if self.stacks.is_empty() { None } else { Some(0) });
                        self.playing = false;
                        self.play_time = 0.0;
                        self.select_single_bone(None);
                        self.vp_box_select_start = None;
                        self.vp_box_select_cur = None;
                        self.selected_keys.clear();
                        self.forget_history();
                        let moved = mpath != path.parent().unwrap_or(Path::new("")).join(&proj.model_path);
                        let moved = moved.then(|| format!(" (모델은 옮겨진 자리에서 찾음: {})", mpath.display()));
                        self.model_path = Some(mpath);
                        self.project_path = Some(path.to_path_buf());
                        self.project_time = modified(path);
                        self.work_id = None;
                        self.pose_library = proj.pose_library;
                        self.bone_hulls = model.compute_bone_local_hulls();
                        self.model = Some(model);
                        self.init_model_helpers();
                        anim_core::set_joint_limit_overrides(proj.joint_limits);
                        if let Some(dur) = self.current_stack().map(|s| s.duration()) {
                            self.work_start = 0.0;
                            self.work_end = dur;
                            self.tl_view_start = 0.0;
                            self.tl_view_end = dur.max(0.2);
                        }
                        let prop_warning =
                            self.restore_props_and_colliders(proj.colliders, proj.props, render_state);
                        self.sync_working_pose();
                        self.frame_model();
                        self.mark_saved();
                        self.add_recent(path);
                        self.status_msg = format!("프로젝트 로드 완료: {}{}", path.display(), moved.unwrap_or_default());
                        if let Some(w) = prop_warning {
                            self.status_msg = format!("{} (주의: {w})", self.status_msg);
                        }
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

    fn persist_ui_prefs(&self) {
        // These three are edited on the app itself; everything else lives in `self.prefs`.
        save_ui_prefs(&UiPrefs {
            camera_nav_mode: self.camera_nav_mode,
            fly_speed: self.fly_speed,
            ghost_settings: self.ghost_settings.clone(),
            ..self.prefs.clone()
        });
    }

    fn add_recent(&mut self, path: &Path) {
        // Autosaves are listed under File > Autosaves, not with the user's own files.
        if autosave_slots().iter().any(|s| s == path) {
            return;
        }
        let path = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
        self.prefs.recent_files.retain(|p| p != &path);
        self.prefs.recent_files.insert(0, path);
        self.prefs.recent_files.truncate(MAX_RECENT_FILES);
        self.persist_ui_prefs();
    }

    fn saved_props(&self) -> Vec<SavedProp> {
        self.attached_props
            .iter()
            .map(|p| SavedProp {
                source: p.source.clone(),
                socket_bone: p.socket_bone,
                local_offset: p.local_offset,
                grip_local_pos: p.grip_local_pos,
                visible: p.visible,
            })
            .collect()
    }

    /// The bone a newly attached prop hangs on.
    fn new_prop_socket(&self) -> usize {
        self.production_ui
            .prop_socket_bone
            .or(self.render_opts.selected_bone)
            .or_else(|| {
                let skel = &self.model.as_ref()?.skeleton;
                find_hand_pair(skel).map(|(r, _)| r).or(read_body(skel).hub)
            })
            .unwrap_or(0)
    }

    fn add_prop(&mut self, prop: AttachedProp, rs: &egui_wgpu::RenderState) {
        self.status_msg = format!("소품 부착: {} (모두 {}개)", prop.name, self.attached_props.len() + 1);
        self.attached_props.push(prop);
        self.renderer.upload_props(&rs.device, &rs.queue, &self.attached_props);
    }

    fn build_project(&self) -> Option<AnimProject> {
        let model_path = self.model_path.as_ref()?;
        Some(AnimProject {
            version: PROJECT_VERSION,
            model_path: model_path.display().to_string(),
            active_stack: self.active_stack,
            stacks: self.stacks.clone(),
            pose_library: self.pose_library.clone(),
            colliders: Some(self.physics_ui.colliders.clone()),
            props: self.saved_props(),
            source_project: None,
            bone_edits: self.bone_edits.clone(),
            joint_limits: anim_core::joint_limit_overrides(),
        })
    }

    /// Rebuilds the saved props from where they came from; returns a warning naming any that failed.
    fn restore_props_and_colliders(
        &mut self,
        colliders: Option<Vec<BodyCollider>>,
        saved: Vec<SavedProp>,
        rs: &egui_wgpu::RenderState,
    ) -> Option<String> {
        if let Some(cols) = colliders {
            self.physics_ui.colliders = cols;
        }
        let failed = self.set_props(&saved);
        self.renderer.upload_props(&rs.device, &rs.queue, &self.attached_props);
        failed
    }

    /// Returns a warning about the props whose mesh could not be loaded. They stay in the list, so
    /// that the next save keeps them.
    fn set_props(&mut self, saved: &[SavedProp]) -> Option<String> {
        let mut failed = Vec::new();
        let store = &self.preset_drawer.store;
        let rebuilt = saved.iter().map(|sp| {
            sp.rebuild(store).unwrap_or_else(|e| {
                failed.push(e);
                sp.stand_in()
            })
        });
        self.attached_props = rebuilt.collect();
        (!failed.is_empty()).then(|| format!("소품을 불러오지 못해 보이지 않습니다(프로젝트에는 남습니다): {}", failed.join(", ")))
    }

    /// A rig made in the app exists only in memory until it is written out as a GLB.
    fn write_rig_glb(&self, path: &Path) -> Result<(), String> {
        let model = self.model.as_ref().ok_or("모델이 없습니다.")?;
        export_glb(path, model, &[]).map_err(|e| e.to_string())
    }

    fn save_project_to_path(&mut self, save_path: &Path) {
        if self.rig_ui.unsaved {
            // The project points at the rig GLB saved next to it; bone edits are baked into it.
            let glb = rig_glb_path(save_path);
            if let Err(e) = self.write_rig_glb(&glb) {
                self.status_msg = format!("리그 저장 실패: {e}");
                return;
            }
            self.model_path = Some(glb);
            self.bone_edits.clear();
            self.rig_ui.unsaved = false;
        }
        let Some(proj) = self.build_project() else {
            self.status_msg = "저장할 모델이 없습니다.".to_string();
            return;
        };
        match save_project(save_path, &proj) {
            Ok(()) => {
                self.project_path = Some(save_path.to_path_buf());
                self.project_time = modified(save_path);
                self.mark_saved();
                self.remove_own_autosaves();
                self.add_recent(save_path);
                self.status_msg = format!("저장 완료: {}", save_path.display());
            }
            Err(e) => {
                self.status_msg = format!("저장 실패: {e}");
            }
        }
    }

    fn quick_save_project(&mut self) {
        if self.project_changed_outside() {
            self.overwrite_prompt = true;
        } else if let Some(existing) = self.project_path.clone() {
            self.save_project_to_path(&existing);
        } else {
            self.save_project_dialog();
        }
    }

    /// Something else (an agent's tool, a second window) wrote the open project file since it was read or saved here.
    fn project_changed_outside(&self) -> bool {
        let now = self.project_path.as_deref().and_then(modified);
        self.project_time.is_some() && now.is_some() && now != self.project_time
    }

    fn draw_overwrite_prompt(&mut self, ctx: &egui::Context) {
        let modal = egui::Modal::new(egui::Id::unique("overwrite_prompt")).show(ctx, |ui| {
            ui.strong(t(
                "다른 창이나 프로그램이 이 프로젝트 파일을 바꿨습니다. 덮어쓰면 거기서 바꾼 것이 사라집니다.",
                "Another window or program changed this project file. Overwriting it loses those changes.",
            ));
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let other = ui.button(t("다른 이름으로 저장", "Save As")).clicked();
                let over = ui.button(t("덮어쓰기", "Overwrite")).clicked();
                let cancel = ui.button(t("취소", "Cancel")).clicked();
                (other, over, cancel)
            })
            .inner
        });
        let (other, over, cancel) = modal.inner;
        if other || over || cancel || modal.should_close() {
            self.overwrite_prompt = false;
        }
        if other {
            self.save_project_dialog();
        } else if let (true, Some(path)) = (over, self.project_path.clone()) {
            self.save_project_to_path(&path);
        }
    }

    /// Once the open work is saved, its autosaves are of no use. The others stay: they may be the only copy.
    fn remove_own_autosaves(&mut self) {
        if let Some(id) = self.work_id.take() {
            let saves = existing_autosaves().into_iter().map(|(p, _)| p);
            remove_autosaves(saves.filter(|p| autosave_work(p).is_some_and(|w| w.0 == id)));
        }
    }

    fn save_project_dialog(&mut self) {
        if self.model_path.is_none() {
            self.status_msg = "저장할 모델이 없습니다.".to_string();
            return;
        }
        let mut dlg =
            rfd::FileDialog::new().add_filter("AnimStudio Project", &["animproj.json", "json"]);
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
        if let Some(save_path) = dlg.save_file() {
            self.save_project_to_path(&save_path);
        }
    }

    /// Hashes only what a project file stores, so switching clips or moving the camera is not "unsaved work".
    fn content_hash(&self) -> u64 {
        json_hash(&(
            &self.stacks,
            &self.pose_library,
            &self.physics_ui.colliders,
            self.saved_props(),
            &self.bone_edits,
            self.rig_ui.rev,
            anim_core::joint_limit_overrides(),
        ))
    }

    /// Changes whenever `content_hash` may have, without serializing every key: clip edits bump
    /// the history revision, the rest (names, colliders, pose library...) leaves no history entry.
    fn edit_key(&self) -> u64 {
        json_hash(&(
            self.history.revision(),
            stack_names(&self.stacks),
            &self.pose_library,
            &self.physics_ui.colliders,
            self.saved_props(),
            &self.bone_edits,
            self.rig_ui.rev,
            anim_core::joint_limit_overrides(),
        ))
    }

    fn mark_saved(&mut self) {
        self.saved_hash = Some(self.content_hash());
        self.checked_key = self.edit_key();
    }

    fn has_unsaved_work(&self) -> bool {
        self.model.is_some() && self.saved_hash != Some(self.content_hash())
    }

    fn write_autosave(&mut self, avoid: Option<&Path>) {
        let Some(mut proj) = self.build_project() else {
            return;
        };
        // The autosave lives in APPDATA, so a relative model path would no longer resolve.
        if let Ok(abs) = std::path::absolute(&proj.model_path) {
            proj.model_path = abs.display().to_string();
        }
        proj.source_project = self.project_path.as_ref().map(|p| p.display().to_string());
        let slot = next_autosave_slot(avoid);
        let rig = autosave_rig_path(&slot);
        if self.rig_ui.unsaved {
            if let Err(e) = self.write_rig_glb(&rig) {
                self.status_msg = format!("자동 저장 실패: {e}");
                return;
            }
            proj.model_path = rig.display().to_string();
            proj.bone_edits.clear();
        } else {
            // Do not leave the previous occupant's rig beside a save that no longer uses it.
            let _ = std::fs::remove_file(&rig);
        }
        let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default();
        let id = *self.work_id.get_or_insert(now.as_millis() as u64);
        let about = self.project_path.as_ref().or(self.model_path.as_ref());
        let about = about.map(|p| p.display().to_string()).unwrap_or_default();
        if let Err(e) = save_project_compressed(&slot, &proj, (id, &about)) {
            self.status_msg = format!("자동 저장 실패: {e}");
        }
    }

    /// Before something replaces the open work, keep unsaved edits as the newest autosave.
    fn stash_unsaved_work(&mut self, avoid: Option<&Path>) {
        if self.has_unsaved_work() {
            self.write_autosave(avoid);
        }
    }

    /// Called every frame: at most once per the chosen interval, and only after an edit.
    fn tick_autosave(&mut self, ctx: &egui::Context) {
        if self.model.is_none() || !self.prefs.autosave_enabled {
            return;
        }
        let interval = Duration::from_secs(self.prefs.autosave_minutes.max(1) * 60);
        let elapsed = self.last_autosave.elapsed();
        if elapsed < interval {
            // egui only redraws on input, so wake up on our own when the interval is over.
            ctx.request_repaint_after(interval - elapsed);
            return;
        }
        self.last_autosave = Instant::now();
        ctx.request_repaint_after(interval);
        let key = self.edit_key();
        if key == self.checked_key {
            return;
        }
        self.checked_key = key;
        if self.has_unsaved_work() {
            self.write_autosave(None);
        }
    }

    fn recover_autosave(&mut self, path: &Path, rs: &egui_wgpu::RenderState) {
        self.stash_unsaved_work(Some(path));
        let source = load_project(path).ok().and_then(|p| p.source_project);
        self.open_project_file(path, rs);
        if self.project_path.as_deref() == Some(path) {
            self.work_id = autosave_work(path).map(|w| w.0);
            self.project_path = source.map(PathBuf::from);
            // A project file newer than the autosave was written by something else since.
            let saved = self.project_path.as_deref().and_then(modified);
            self.project_time = saved.filter(|t| modified(path) > Some(*t)).or(Some(SystemTime::UNIX_EPOCH));
            self.saved_hash = None;
            // Recovered from the autosave rig: the next save must write it next to the project.
            self.rig_ui.unsaved = self.model_path.as_deref() == Some(autosave_rig_path(path).as_path());
            self.status_msg =
                "자동 저장본에서 복구했습니다. 저장해야 프로젝트 파일에 반영됩니다.".to_string();
        }
    }

    fn draw_recovery_window(&mut self, ctx: &egui::Context, rs: Option<&egui_wgpu::RenderState>) {
        let saves = named_autosaves();
        let (mut recover, mut discard) = (None, false);
        egui::Window::new("작업 복구")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.label("저장하지 않은 작업이 자동 저장되어 있습니다. 복구할 시점을 고르세요.");
                ui.add_space(6.0);
                for (k, (path, name)) in saves.iter().enumerate() {
                    let latest = if k == 0 { " (가장 최근)" } else { "" };
                    if ui.button(format!("{}. {name}{latest} 복구", k + 1)).clicked() {
                        recover = Some(path.clone());
                    }
                }
                ui.add_space(6.0);
                discard = ui
                    .button("모두 버리기")
                    .on_hover_text("자동 저장본을 모두 삭제합니다. 되돌릴 수 없습니다.")
                    .clicked();
            });
        if let Some(path) = recover {
            if let Some(rs) = rs {
                self.recovery_prompt = false;
                self.recover_autosave(&path, rs);
            }
        } else if discard {
            self.recovery_prompt = false;
            remove_autosaves(autosave_slots());
        }
    }

    /// Asked when the window is closed over unsaved work.
    fn draw_close_prompt(&mut self, ctx: &egui::Context) {
        let modal = egui::Modal::new(egui::Id::unique("close_prompt")).show(ctx, |ui| {
            ui.strong(t("저장하지 않은 작업이 있습니다. 저장하고 닫을까요?", "There is unsaved work. Save before closing?"));
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let save = ui.button(t("저장", "Save")).clicked();
                let discard = ui
                    .button(t("저장 안 함", "Don't Save"))
                    .on_hover_text("프로젝트 파일은 그대로 두고 닫습니다. 지금 작업은 자동 저장본으로 남아 다음에 켤 때 복구할 수 있습니다.")
                    .clicked();
                let cancel = ui.button(t("취소", "Cancel")).clicked();
                (save, discard, cancel)
            })
            .inner
        });
        let (save, discard, cancel) = modal.inner;
        if save {
            self.quick_save_project();
        }
        // A save that failed or was cancelled in the file dialog leaves the app open.
        self.close_confirmed = discard || (save && !self.has_unsaved_work());
        if self.close_confirmed {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        if save || discard || cancel || modal.should_close() {
            self.close_prompt = false;
        }
    }

    /// Shortcuts that act on the keys under the mouse. `false` lets the normal shortcut run instead.
    fn run_timeline_action(&mut self, action: Action, ctx: &egui::Context) -> bool {
        let busy = self.timeline_key_action.is_some();
        match action {
            Action::TimelineSelectAll => self.toggle_select_all_keys_in_clip(),
            Action::TimelineMove | Action::TimelineDuplicate => {
                if busy || self.selected_keys.is_empty() {
                    return false;
                }
                let duplicate = action == Action::TimelineDuplicate;
                if let Some(base) = self.current_stack().cloned() {
                    let anchor = self
                        .selected_keys
                        .iter()
                        .map(|&(_, t)| t)
                        .fold(f64::INFINITY, f64::min);
                    self.stop_playing();
                    self.timeline_key_action = Some(TimelineKeyAction::Move {
                        anchor_time: if anchor.is_finite() { anchor } else { self.play_time },
                        items: self.selected_keys.clone(),
                        duplicate,
                        modal: true,
                        base_stack: base,
                        changed: false,
                    });
                    self.status_msg = if duplicate {
                        "키 복제 이동 중 (마우스 이동 후 좌클릭/Enter 확정, 우클릭/Esc 취소)".to_string()
                    } else {
                        "키 이동 중 (마우스 이동 후 좌클릭/Enter 확정, 우클릭/Esc 취소)".to_string()
                    };
                }
            }
            Action::TimelineScale => {
                if busy {
                    return false;
                }
                if let (Some((t_mn, t_mx)), Some(base)) =
                    (self.selected_key_time_bounds(), self.current_stack().cloned())
                {
                    let start_mouse_x = ctx
                        .input(|i| i.pointer.hover_pos().or(i.pointer.latest_pos()))
                        .map(|p| p.x)
                        .unwrap_or(0.0);
                    let has_before = self.has_keys_before_on_selected_bones(t_mn);
                    self.stop_playing();
                    self.timeline_key_action = Some(TimelineKeyAction::Scale {
                        edge: ScaleEdge::ModalFromRight,
                        orig_min: t_mn,
                        orig_max: t_mx,
                        start_mouse_x,
                        orig_play_time: self.play_time,
                        has_keys_before_min: has_before,
                        items: self.selected_keys.clone(),
                        base_stack: base,
                        changed: false,
                        cur_min: t_mn,
                        cur_max: t_mx,
                    });
                    self.status_msg = "구간 늘리기/줄이기 모드 (마우스 좌우 이동 후 좌클릭/Enter 확정, 우클릭/Esc 취소)".to_string();
                } else {
                    self.status_msg = "늘리거나 줄일 구간(2프레임 이상)을 먼저 타임라인에서 드래그해 선택하세요.".to_string();
                }
            }
            Action::TimelineKeyKind => {
                if busy || self.selected_keys.is_empty() {
                    return false;
                }
                self.cycle_selected_key_kind();
            }
            _ => return false,
        }
        true
    }

    /// Key, then Breakdown, then Extreme, then Key again, for every selected key. The first
    /// selected key decides the next kind, so a mixed selection ends up all the same kind.
    fn cycle_selected_key_kind(&mut self) {
        let items = self.selected_keys.clone();
        let Some(current) = self.current_stack().and_then(|st| {
            let clip = st.active_clip();
            items.iter().find_map(|&(bi, t)| clip.key_kind(bi, t, KEY_EPS))
        }) else {
            return;
        };
        let next = current.next();
        self.record_history("키 종류");
        let mut marked = 0;
        if let Some(st) = self.current_stack_mut() {
            let clip = st.active_clip_mut();
            for &(bi, t) in &items {
                if clip.set_key_kind(bi, t, next, KEY_EPS) {
                    marked += 1;
                }
            }
        }
        self.status_msg = format!("키 {marked}개를 '{}'(으)로 표시했습니다.", next.label());
    }

    fn run_action(&mut self, action: Action, ctx: &egui::Context) {
        use std::f32::consts::{FRAC_PI_2, PI};
        match action {
            Action::Help => self.help_ui.open = !self.help_ui.open,
            Action::Save => self.quick_save_project(),
            Action::SaveAs => self.save_project_dialog(),
            Action::Undo => {
                self.step_history(true);
            }
            Action::Redo => {
                self.step_history(false);
            }
            Action::CopyPose => {
                let sub = self.has_any_bone_selected() && !self.all_bones_selected;
                self.copy_pose_to_clipboard(ctx, sub, true);
            }
            Action::CopyPoseAll => self.copy_pose_to_clipboard(ctx, false, false),
            Action::PastePose => self.paste_pose_from_clipboard(false),
            Action::PastePoseFlipped => self.paste_pose_from_clipboard(true),
            Action::SelectAll => self.select_all_bones(!self.all_bones_selected),
            Action::Deselect => {
                // The same key cancels a drag or closes a menu, which must not drop the selection as well.
                if self.gizmo.is_dragging()
                    || self.gizmo_cancelled_frame
                    || self.timeline_key_action.is_some()
                    || egui::Popup::is_any_open(ctx)
                {
                    return;
                }
                if self.box_select_start.take().is_some() {
                    self.box_select_cur = None;
                    return;
                }
                // The viewport reads the key itself and drops its own box.
                if self.vp_box_select_start.is_some() {
                    return;
                }
                let had_any = self.has_any_bone_selected() || !self.selected_keys.is_empty();
                self.select_single_bone(None);
                self.selected_keys.clear();
                if had_any {
                    self.status_msg = "선택 해제".to_string();
                }
            }
            Action::ParentBone => self.select_parent_bone(),
            Action::ChildBone => self.select_child_bone(),
            Action::MirrorBone => self.select_mirror_bone(),
            Action::Rotate => self.gizmo.mode = GizmoMode::Rotate,
            Action::Move => self.gizmo.mode = GizmoMode::Translate,
            Action::Scale => self.gizmo.mode = GizmoMode::Scale,
            Action::ToggleIk => {
                if self.kinematics.any_ik_enabled() {
                    self.kinematics.set_all(KinematicMode::Fk);
                    self.status_msg = "전신을 FK로 바꿨습니다.".to_string();
                } else {
                    self.kinematics.set_all(KinematicMode::Ik);
                    self.gizmo.mode = GizmoMode::Translate;
                    self.status_msg = "전신을 IK로 바꿨습니다.".to_string();
                }
            }
            Action::ToggleIkPart => {
                if let (Some(model), Some(bi)) = (&self.model, self.effective_gizmo_bone())
                {
                    let group = classify_bone_part(&model.skeleton, bi);
                    let next_mode = if group == BodyPartGroup::Other {
                        let cur = self.kinematics.mode_for_bone(&model.skeleton, bi);
                        let next = match cur {
                            KinematicMode::Fk => KinematicMode::Ik,
                            KinematicMode::Ik => KinematicMode::Fk,
                        };
                        self.kinematics.bone_overrides.insert(bi, next);
                        self.kinematics.free_move = false;
                        next
                    } else {
                        self.kinematics.bone_overrides.remove(&bi);
                        self.kinematics.toggle_group_mode(group)
                    };
                    if next_mode == KinematicMode::Ik {
                        self.gizmo.mode = GizmoMode::Translate;
                    }
                    let mode_str = match next_mode {
                        KinematicMode::Fk => "FK",
                        KinematicMode::Ik => "IK",
                    };
                    let name = group.labels(read_body(&model.skeleton).four_legged).0;
                    self.status_msg = format!("{name} 모드 전환: {mode_str}");
                }
            }
            Action::ResetRotation => self.reset_transform_channels(false, true, false, self.all_bones_selected),
            Action::ResetLocation => self.reset_transform_channels(true, false, false, self.all_bones_selected),
            Action::ResetScale => self.reset_transform_channels(false, false, true, self.all_bones_selected),
            Action::ResetRotationAll => self.reset_transform_channels(false, true, false, true),
            Action::ResetLocationAll => self.reset_transform_channels(true, false, false, true),
            Action::ResetScaleAll => self.reset_transform_channels(false, false, true, true),
            Action::KeySelected => {
                if self.all_bones_selected {
                    self.key_all_bones_at_current_time();
                } else if self.has_any_bone_selected() {
                    self.key_selected_bones_at_current_time();
                } else {
                    self.status_msg = "키를 찍을 본을 먼저 선택하세요.".to_string();
                }
            }
            Action::KeyAll => self.key_all_bones_at_current_time(),
            Action::DeleteKeys | Action::DeleteKeysAll => {
                if !self.delete_selected_keys() {
                    self.delete_keys_at_current_time(action == Action::DeleteKeysAll || self.all_bones_selected);
                }
            }
            Action::PlayPause => {
                if self.playing {
                    self.stop_playing();
                } else if self.active_stack.is_some() {
                    self.playing = true;
                    // Without repeat the playhead rests on the last frame, where playing on would stop at once.
                    let (start, end) = self.tool_range();
                    if !self.looping && self.play_time >= end - 1e-6 {
                        self.play_time = start;
                    }
                }
            }
            Action::PrevFrame => self.step_frame(-1),
            Action::NextFrame => self.step_frame(1),
            Action::GoStart => {
                self.playing = false;
                self.play_time = if self.use_work_range { self.work_start } else { 0.0 };
                self.sync_working_pose();
            }
            Action::GoEnd => {
                if let Some(dur) = self.current_stack().map(|s| s.duration()) {
                    self.playing = false;
                    self.play_time = if self.use_work_range { self.work_end.min(dur) } else { dur };
                    self.sync_working_pose();
                }
            }
            Action::RangeIn => {
                let Some(dur) = self.current_stack().map(|s| s.duration()) else {
                    return;
                };
                if self.play_time > dur - 2e-3 {
                    self.status_msg = "클립의 끝에서는 작업 구간을 시작할 수 없습니다.".to_string();
                    return;
                }
                self.work_start = self.play_time;
                if self.work_end <= self.work_start {
                    self.work_end = dur;
                }
                self.use_work_range = true;
                self.status_msg = format!("작업 구간 시작: {}", frames_txt(self.work_start, self.clip_fps()));
            }
            Action::RangeOut => {
                if self.active_stack.is_none() {
                    return;
                }
                if self.play_time < 2e-3 {
                    self.status_msg = "클립의 처음에서는 작업 구간을 끝낼 수 없습니다.".to_string();
                    return;
                }
                self.work_end = self.play_time;
                if self.work_end <= self.work_start {
                    self.work_start = 0.0;
                }
                self.use_work_range = true;
                self.status_msg = format!("작업 구간 끝: {}", frames_txt(self.work_end, self.clip_fps()));
            }
            Action::AddMarker => self.add_marker_at_current_time(),
            Action::NextClip => self.cycle_clip(1),
            Action::PrevClip => self.cycle_clip(-1),
            Action::FocusBone if !self.all_bones_selected => self.focus_selected_bone(),
            Action::FrameAll | Action::FocusBone => self.frame_model(),
            Action::ViewFront => self.camera.set_view_preset(0.0, 0.0),
            Action::ViewBack => self.camera.set_view_preset(PI, 0.0),
            Action::ViewSide => self.camera.set_view_preset(FRAC_PI_2, 0.0),
            Action::ViewSideOpposite => self.camera.set_view_preset(-FRAC_PI_2, 0.0),
            Action::ViewTop => self.camera.set_view_preset(0.0, 1.44),
            Action::ViewBottom => self.camera.set_view_preset(0.0, -1.44),
            // Only reached through `run_timeline_action`.
            Action::TimelineSelectAll
            | Action::TimelineMove
            | Action::TimelineDuplicate
            | Action::TimelineScale
            | Action::TimelineKeyKind => {}
        }
    }

    fn shown(&self, f: Feature) -> bool {
        !self.prefs.hidden_features.contains(&f)
    }

    fn work_range_on(&self) -> bool {
        self.use_work_range && self.work_end > self.work_start + 1e-3
    }

    /// The span range tools act on: the timeline's work range when it is on, else the whole clip.
    fn tool_range(&self) -> (f64, f64) {
        let dur = self.current_stack().map_or(0.0, |s| s.duration());
        if self.work_range_on() {
            (self.work_start.clamp(0.0, dur), self.work_end.clamp(0.0, dur))
        } else {
            (0.0, dur)
        }
    }

    fn clip_fps(&self) -> f64 {
        self.current_stack().map_or(30.0, |s| f64::from(s.fps().max(1.0)))
    }

    /// Which span the range tools act on, in words.
    fn range_note_text(&self) -> String {
        let (fps, (a, b)) = (self.clip_fps(), self.tool_range());
        if self.work_range_on() {
            format!("{}: {} ~ {}", t("적용 구간", "Applies to"), frames_txt(a, fps), frames_txt(b, fps))
        } else {
            t("적용 구간: 클립 전체", "Applies to: whole clip").to_string()
        }
    }

    /// One line saying which span the range tools under it will act on.
    fn range_note(&self, ui: &mut egui::Ui) {
        ui.small(self.range_note_text()).on_hover_text(format!(
            "타임라인의 작업 구간을 그대로 씁니다. 재생 위치를 옮기고 {} 와 {} 를 눌러 시작과 끝을 정하세요. 작업 구간을 끄면 클립 전체에 적용됩니다.",
            self.prefs.shortcuts.text(Action::RangeIn),
            self.prefs.shortcuts.text(Action::RangeOut)
        ));
    }

    fn draw_edit_tools(&mut self, ui: &mut egui::Ui) {
        let (undo_name, redo_name) = self.history.next_labels();
        let (undo_name, redo_name) = (undo_name.map(str::to_string), redo_name.map(str::to_string));
        if ui
            .add_enabled(undo_name.is_some(), egui::Button::new(t("되돌리기", "Undo")))
            .on_hover_text(format!("되돌리기 ({}): {}", self.prefs.shortcuts.text(Action::Undo), undo_name.unwrap_or_default()))
            .on_disabled_hover_text("취소할 편집 내역이 없습니다.")
            .clicked()
        {
            self.step_history(true);
        }
        if ui
            .add_enabled(redo_name.is_some(), egui::Button::new(t("다시 하기", "Redo")))
            .on_hover_text(format!("다시 하기 ({}): {}", self.prefs.shortcuts.text(Action::Redo), redo_name.unwrap_or_default()))
            .on_disabled_hover_text("다시 실행할 내역이 없습니다.")
            .clicked()
        {
            self.step_history(false);
        }

        ui.separator();
        ui.selectable_value(&mut self.gizmo.mode, GizmoMode::Rotate, format!("{} ({})", t("회전", "Rotate"), self.prefs.shortcuts.text(Action::Rotate)))
            .on_hover_text(format!("회전 기즈모 모드 (단축키: {})", self.prefs.shortcuts.text(Action::Rotate)));
        ui.selectable_value(&mut self.gizmo.mode, GizmoMode::Translate, format!("{} ({})", t("이동", "Move"), self.prefs.shortcuts.text(Action::Move)))
            .on_hover_text(format!("이동 기즈모 모드 (단축키: {})", self.prefs.shortcuts.text(Action::Move)));
        ui.selectable_value(&mut self.gizmo.mode, GizmoMode::Scale, format!("{} ({})", t("크기", "Scale"), self.prefs.shortcuts.text(Action::Scale)))
            .on_hover_text(format!("크기 기즈모 모드 (단축키: {})", self.prefs.shortcuts.text(Action::Scale)));
        let free = self.kinematics.free_move;
        let parts = self.body_parts();
        let all_fk = !free && self.kinematics.all_in(&parts, KinematicMode::Fk);
        let all_ik = !free && self.kinematics.all_in(&parts, KinematicMode::Ik);
        // Clicking the lit FK or IK again turns both off: Move(G) then drags the bone itself.
        const OFF_TIP: &str = "켜져 있을 때 다시 누르면 FK·IK가 모두 꺼집니다. 그때 이동(G)으로 끌면 본 자체가 그 위치로 옮겨집니다(관절이 떨어질 수 있으니 얼굴 본·무기 본·늘어나는 표현에 씁니다).";
        if ui
            .selectable_label(all_fk, "FK")
            .on_hover_text(format!("전신 FK 모드: 관절을 직접 회전·스윙합니다 (Move 드래그 시 탈구 없이 스윙).\n{OFF_TIP}"))
            .clicked()
        {
            if all_fk {
                self.kinematics.free_move = true;
                self.gizmo.mode = GizmoMode::Translate;
                self.status_msg = "FK·IK 끔: 이동(G)으로 본 자체를 옮깁니다".to_string();
            } else {
                self.kinematics.set_all(KinematicMode::Fk);
                self.gizmo.mode = GizmoMode::Rotate;
                self.status_msg = "전신을 FK로 바꿨습니다.".to_string();
            }
        }
        if ui
            .selectable_label(all_ik, format!("IK ({})", self.prefs.shortcuts.text(Action::ToggleIk)))
            .on_hover_text(format!(
                "전신 IK 모드 전환 (단축키: {}, 선택 부위만 전환: {}).\n{OFF_TIP}",
                self.prefs.shortcuts.text(Action::ToggleIk),
                self.prefs.shortcuts.text(Action::ToggleIkPart)
            ))
            .clicked()
        {
            if all_ik {
                self.kinematics.free_move = true;
                self.status_msg = "FK·IK 끔: 이동(G)으로 본 자체를 옮깁니다".to_string();
            } else {
                self.kinematics.set_all(KinematicMode::Ik);
                self.status_msg = "전신을 IK로 바꿨습니다.".to_string();
            }
            self.gizmo.mode = GizmoMode::Translate;
        }
        if !free && !all_fk && !all_ik {
            let badge_txt = if let (Some(model), Some(bi)) =
                (&self.model, self.effective_gizmo_bone())
            {
                let g = classify_bone_part(&model.skeleton, bi);
                let m = match self.kinematics.mode_for_bone(&model.skeleton, bi) {
                    KinematicMode::Fk => "FK",
                    KinematicMode::Ik => "IK",
                };
                let g = part_name(g, read_body(&model.skeleton).four_legged);
                format!("{} ({g}:{m})", t("부위별 IK/FK", "Part IK/FK"))
            } else {
                t("부위별 IK/FK", "Part IK/FK").to_string()
            };
            if ui
                .selectable_label(true, badge_txt)
                .on_hover_text(format!("부위별 혼합 IK/FK 활성 상태입니다. 클릭하면 선택 부위의 IK/FK를 전환합니다 ({}).", self.prefs.shortcuts.text(Action::ToggleIkPart)))
                .clicked()
            {
                if let (Some(model), Some(bi)) = (&self.model, self.effective_gizmo_bone())
                {
                    let group = classify_bone_part(&model.skeleton, bi);
                    let next_mode = if group == BodyPartGroup::Other {
                        let cur = self.kinematics.mode_for_bone(&model.skeleton, bi);
                        let next = match cur {
                            KinematicMode::Fk => KinematicMode::Ik,
                            KinematicMode::Ik => KinematicMode::Fk,
                        };
                        self.kinematics.bone_overrides.insert(bi, next);
                        self.kinematics.free_move = false;
                        next
                    } else {
                        self.kinematics.bone_overrides.remove(&bi);
                        self.kinematics.toggle_group_mode(group)
                    };
                    if next_mode == KinematicMode::Ik {
                        self.gizmo.mode = GizmoMode::Translate;
                    }
                }
            }
        }
        if ui
            .selectable_label(self.kinematics.full_body_pull, t("전신 당김", "Pull Body"))
            .on_hover_text("전신 당김 (Body Pull): 손을 멀리 당기면 팔 → 어깨(쇄골) → 상체(척추) → 골반/전신 순으로 자연스럽게 따라옵니다.")
            .clicked()
        {
            self.kinematics.full_body_pull = !self.kinematics.full_body_pull;
        }
        ui.toggle_value(&mut self.symmetry, t("좌우 대칭", "Symmetry")).on_hover_text(
            "켜 두면 본을 움직이거나 돌릴 때 반대쪽 본이 거울처럼 함께 움직입니다. \
             반대쪽 짝이 없는 본(척추, 머리)은 그 본만 움직이고, 고정한 손발은 따라오지 않습니다.",
        );
        let space_lbl = match self.gizmo.space {
            GizmoSpace::Local => t("본 축", "Local"),
            GizmoSpace::World => t("월드 축", "World"),
        };
        if ui
            .button(space_lbl)
            .on_hover_text("기즈모 좌표계를 로컬(본 축) / 월드(전역 축)로 전환합니다.")
            .clicked()
        {
            self.gizmo.space = match self.gizmo.space {
                GizmoSpace::Local => GizmoSpace::World,
                GizmoSpace::World => GizmoSpace::Local,
            };
        }
    }

    fn draw_display_toggles(&mut self, ui: &mut egui::Ui) {
        ui.checkbox(&mut self.render_opts.show_mesh, t("메시", "Mesh"))
            .on_hover_text("캐릭터 3D 메쉬 표시 켜기/끄기");
        ui.checkbox(&mut self.render_opts.show_bones, t("본", "Bones"))
            .on_hover_text("스켈레톤 본 라인(X-Ray) 표시 켜기/끄기");
        ui.checkbox(&mut self.show_controls, t("조작점", "Controls"))
            .on_hover_text("관절 선택 점과 3D 기즈모 표시 켜기/끄기");
        ui.checkbox(&mut self.show_com, t("무게중심", "CoM"))
            .on_hover_text("무게중심(CoM)과 지지 발 위치(초록=균형, 빨강=불균형) 표시");
        ui.checkbox(&mut self.show_ghosts, t("잔상", "Ghost"))
            .on_hover_text("이전·이후 프레임 잔상(Onion Skin) 표시 켜기/끄기");
        if ui
            .small_button(t("잔상 설정", "Ghost Settings"))
            .on_hover_text("잔상(Onion Skin) 세부 설정 창 열기 (개수·간격·메쉬/본·진하기·색상)")
            .clicked()
        {
            self.show_ghost_settings = !self.show_ghost_settings;
        }
        ui.checkbox(&mut self.show_trail, t("궤적", "Trail"))
            .on_hover_text("선택한 본의 전체 시간 이동 궤적(Motion Trail) 표시");
        ui.checkbox(&mut self.render_opts.show_grid, t("바닥 격자", "Grid"))
            .on_hover_text("바닥 그리드 및 X/Z 원점 축 표시");
        ui.checkbox(&mut self.render_opts.show_floor_shadow, t("그림자", "Shadow"))
            .on_hover_text("바닥 접촉 그림자 표시 (발 접지·체공 높이 판별용)");
        ui.checkbox(&mut self.render_opts.silhouette, t("실루엣", "Silhouette"))
            .on_hover_text("포즈 실루엣 가독성을 확인하는 단색 실루엣 모드");
        let shade_lbl = match self.render_opts.shading_mode {
            ShadingMode::Pbr => "PBR",
            ShadingMode::MatCap => "MatCap",
            ShadingMode::Clay => "Clay",
        };
        if ui
            .small_button(shade_lbl)
            .on_hover_text("뷰포트 셰이딩 전환 (PBR → MatCap → Clay)")
            .clicked()
        {
            self.render_opts.shading_mode = match self.render_opts.shading_mode {
                ShadingMode::Pbr => ShadingMode::MatCap,
                ShadingMode::MatCap => ShadingMode::Clay,
                ShadingMode::Clay => ShadingMode::Pbr,
            };
        }
        ui.checkbox(&mut self.render_opts.show_wireframe, t("와이어", "Wire"))
            .on_hover_text("메시 와이어프레임 오버레이 표시");
        ui.checkbox(&mut self.render_opts.use_dqs, "DQS")
            .on_hover_text("Dual Quaternion Skinning (손목·어깨 비틀림 시 찌그러짐 방지)");
        ui.checkbox(&mut self.auto_twist, t("트위스트", "Twist"))
            .on_hover_text("손목·어깨 회전 시 트위스트 본(lowerarm_twist 등) 자동 분배");
        self.stage_tools.draw_viewport_bar_toggles(ui);
        if self.shown(Feature::PhysicsTab) {
            physics_view_toggles(ui, &mut self.physics_ui);
        }
    }

    /// Set once per user, so it lives in Settings rather than beside the viewport.
    fn camera_settings(&mut self, ui: &mut egui::Ui) -> bool {
        let mut changed = false;
        for (mode, label, tip) in [
            (
                CameraNavMode::BlenderCursorZoom,
                t("Blender (마우스 줌)", "Blender (zoom to mouse)"),
                "휠클릭 드래그(또는 Alt+좌클릭): 회전\nShift+휠클릭: 이동 | Ctrl+휠클릭: 줌\n마우스 휠: 커서 위치 기준 확대/축소",
            ),
            (
                CameraNavMode::BlenderClassic,
                t("Blender (기본)", "Blender (default)"),
                "휠클릭 드래그(또는 Alt+좌클릭): 회전\nShift+휠클릭: 이동 | Ctrl+휠클릭: 줌\n마우스 휠: 화면 중앙(피벗) 기준 확대/축소",
            ),
            (
                CameraNavMode::Unreal,
                "Unreal",
                "우클릭 드래그(+WASD/QE, Shift 가속): 둘러보기·비행\n휠클릭 드래그: 이동 | Alt+좌클릭: 피벗 회전\nAlt+우클릭 / 휠: 줌 (우클릭 중 휠은 비행 속도 조절)",
            ),
        ] {
            changed |= ui
                .radio_value(&mut self.camera_nav_mode, mode, label)
                .on_hover_text(tip)
                .changed();
        }
        ui.add_enabled_ui(self.camera_nav_mode == CameraNavMode::Unreal, |ui| {
            changed |= ui
                .add(egui::Slider::new(&mut self.fly_speed, 0.3..=20.0).text(t("비행 속도 (m/s)", "Fly speed (m/s)")))
                .on_hover_text("Unreal 카메라 모드에서 우클릭+WASD/QE로 비행할 때 이동 속도(m/s)입니다.")
                .on_disabled_hover_text("Unreal 카메라 모드를 선택하면 비행 속도를 조절할 수 있습니다.")
                .changed();
        });
        changed
    }

    fn draw_view_buttons(&mut self, ui: &mut egui::Ui) {
        let has_model = self.model.is_some();
        if ui
            .small_button(t("앞", "Front"))
            .on_hover_text(format!("정면 시점 (단축키: {}, 후면: {})", self.prefs.shortcuts.text(Action::ViewFront), self.prefs.shortcuts.text(Action::ViewBack)))
            .clicked()
        {
            self.camera.set_view_preset(0.0, 0.0);
        }
        if ui
            .small_button(t("옆", "Side"))
            .on_hover_text(format!("측면 시점 (단축키: {}, 반대 측면: {})", self.prefs.shortcuts.text(Action::ViewSide), self.prefs.shortcuts.text(Action::ViewSideOpposite)))
            .clicked()
        {
            self.camera.set_view_preset(std::f32::consts::FRAC_PI_2, 0.0);
        }
        if ui
            .small_button(t("위", "Top"))
            .on_hover_text(format!("상단 시점 (단축키: {}, 하단: {})", self.prefs.shortcuts.text(Action::ViewTop), self.prefs.shortcuts.text(Action::ViewBottom)))
            .clicked()
        {
            self.camera.set_view_preset(0.0, 1.44);
        }

        if ui
            .add_enabled(has_model, egui::Button::new(format!("{} ({})", t("전체 보기", "Frame All"), self.prefs.shortcuts.text(Action::FrameAll))))
            .on_hover_text(format!("모델 전체가 보이도록 카메라를 맞춥니다 (단축키: {}).", self.prefs.shortcuts.text(Action::FrameAll)))
            .on_disabled_hover_text("먼저 모델을 불러오세요.")
            .clicked()
        {
            self.frame_model();
        }
        if ui
            .add_enabled(
                has_model && self.has_any_bone_selected(),
                egui::Button::new(t("본으로 가기", "Focus Bone")),
            )
            .on_hover_text(format!("선택한 본이 뷰 중앙에 오도록 카메라를 포커스합니다 (단축키: {}).", self.prefs.shortcuts.text(Action::FocusBone)))
            .on_disabled_hover_text("먼저 본을 선택하세요.")
            .clicked()
        {
            self.focus_selected_bone();
        }
    }

    fn save_png_dialog(&mut self, rs: Option<&egui_wgpu::RenderState>) {
        if let Some(path) = rfd::FileDialog::new()
            .add_filter("PNG Image", &["png"])
            .set_file_name("animstudio_capture.png")
            .save_file()
        {
            let params = serde_json::json!({
                "path": path.to_string_lossy(),
                "width": 1920,
                "height": 1080,
                "bones": self.render_opts.show_bones,
                "silhouette": self.render_opts.silhouette,
            });
            let resp = self.handle_capture_viewport_rpc(0, &params, rs);
            self.status_msg = if resp.ok {
                format!("스크린샷 저장 완료: {}", path.display())
            } else {
                format!(
                    "스크린샷 저장 실패: {}",
                    resp.error.unwrap_or_else(|| "알 수 없는 오류".to_string())
                )
            };
        }
    }

    fn draw_menu_bar(&mut self, ui: &mut egui::Ui, rs: Option<&egui_wgpu::RenderState>) {
        let has_model = self.model.is_some();
        // Settings and Window are lists of checkboxes, so a click inside must not close them;
        // the File items close the menu themselves.
        let config = egui::containers::menu::MenuConfig::default()
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
        egui::MenuBar::new().config(config).ui(ui, |ui| {
            ui.menu_button(t("파일", "File"), |ui| {
                if ui
                    .button(t("프로젝트 열기...", "Open Project..."))
                    .on_hover_text("저장된 .animproj.json 프로젝트를 엽니다.")
                    .clicked()
                {
                    ui.close();
                    self.open_project_dialog(rs);
                }
                ui.menu_button(t("최근 파일", "Open Recent"), |ui| self.recent_files_menu(ui, rs));
                ui.menu_button(t("자동 저장본", "Autosaves"), |ui| self.autosaves_menu(ui, rs));
                ui.separator();
                if ui
                    .add_enabled(has_model, egui::Button::new(t("저장", "Save")).shortcut_text(self.prefs.shortcuts.text(Action::Save)))
                    .on_hover_text("현재 작업을 프로젝트 파일(.animproj.json)로 저장합니다.")
                    .on_disabled_hover_text("먼저 모델을 불러오세요.")
                    .clicked()
                {
                    ui.close();
                    self.quick_save_project();
                }
                if ui
                    .add_enabled(has_model, egui::Button::new(t("다른 이름으로 저장...", "Save As...")).shortcut_text(self.prefs.shortcuts.text(Action::SaveAs)))
                    .on_hover_text("현재 작업을 새 경로의 프로젝트 파일(.animproj.json)로 저장합니다.")
                    .on_disabled_hover_text("먼저 모델을 불러오세요.")
                    .clicked()
                {
                    ui.close();
                    self.save_project_dialog();
                }
                ui.separator();
                ui.menu_button(t("가져오기", "Import"), |ui| {
                    if ui
                        .button(t("모델 (GLB/GLTF/FBX)...", "Model (GLB/GLTF/FBX)..."))
                        .on_hover_text("캐릭터 모델을 엽니다. 지금 작업은 이 모델로 바뀝니다.")
                        .clicked()
                    {
                        ui.close();
                        self.import_model_dialog(rs);
                    }
                    if ui
                        .add_enabled(has_model, egui::Button::new(t("애니메이션 (FBX/GLB)...", "Animation (FBX/GLB)...")))
                        .on_hover_text("현재 스켈레톤에 외부 애니메이션 클립을 추가합니다.")
                        .on_disabled_hover_text("먼저 모델을 불러오세요.")
                        .clicked()
                    {
                        ui.close();
                        self.import_anim_dialog();
                    }
                    ui.menu_button(t("다른 뼈대의 동작 옮기기 (리타깃)", "Retarget"), |ui| {
                        let bone_names: Vec<String> = self
                            .model
                            .as_ref()
                            .map(|m| m.skeleton.bones.iter().map(|b| b.name.clone()).collect())
                            .unwrap_or_default();
                        if let Some(act) =
                            draw_retarget_settings(ui, &mut self.production_ui, has_model, &bone_names)
                        {
                            ui.close();
                            self.handle_production_ui_action(act, rs);
                        }
                    });
                });
                ui.menu_button(t("내보내기", "Export"), |ui| {
                    let has_clip = has_model && self.active_stack.is_some();
                    let busy = self.async_export_rx.is_some();
                    let mut pick = None;
                    if ui
                        .add_enabled(has_model && !busy, egui::Button::new("GLB..."))
                        .on_hover_text("모델과 베이크된 애니메이션 클립을 GLB로 내보냅니다.")
                        .on_disabled_hover_text(if busy { "다른 내보내기가 진행 중입니다." } else { "먼저 모델을 불러오세요." })
                        .clicked()
                    {
                        pick = Some(None);
                    }
                    if ui
                        .add_enabled(has_model && !busy, egui::Button::new(t("GLB (애니메이션 전용)...", "GLB (Anim-Only)...")))
                        .on_hover_text("메시와 텍스처를 제외하고 뼈대·동작만 가볍게 GLB로 내보냅니다.")
                        .on_disabled_hover_text(if busy { "다른 내보내기가 진행 중입니다." } else { "먼저 모델을 불러오세요." })
                        .clicked()
                    {
                        ui.close();
                        self.export_anim_only_glb_dialog();
                    }
                    if ui
                        .add_enabled(has_model && !busy, egui::Button::new("FBX (Unreal)..."))
                        .on_hover_text("백그라운드 비동기로 언리얼 설정의 FBX를 내보냅니다 (UI 멈춤 없음).")
                        .on_disabled_hover_text(if busy { "다른 내보내기가 진행 중입니다." } else { "먼저 모델을 불러오세요." })
                        .clicked()
                    {
                        pick = Some(Some(FbxPreset::Unreal));
                    }
                    if ui
                        .add_enabled(has_model && !busy, egui::Button::new("FBX (Unity)..."))
                        .on_hover_text("백그라운드 비동기로 유니티 설정의 FBX를 내보냅니다 (UI 멈춤 없음).")
                        .on_disabled_hover_text(if busy { "다른 내보내기가 진행 중입니다." } else { "먼저 모델을 불러오세요." })
                        .clicked()
                    {
                        pick = Some(Some(FbxPreset::Unity));
                    }
                    if ui
                        .add_enabled(has_clip && !busy, egui::Button::new("BVH (Mocap)..."))
                        .on_hover_text("현재 클립을 표준 모캡 BVH 파일로 네이티브 내보냅니다.")
                        .on_disabled_hover_text(if busy { "다른 내보내기가 진행 중입니다." } else { "먼저 모델과 활성 클립을 여세요." })
                        .clicked()
                    {
                        ui.close();
                        self.export_bvh_dialog();
                    }
                    if ui
                        .add_enabled(has_clip && !busy, egui::Button::new("USDA (OpenUSD)..."))
                        .on_hover_text("현재 클립을 OpenUSD ASCII(.usda) SkelAnimation으로 네이티브 내보냅니다.")
                        .on_disabled_hover_text(if busy { "다른 내보내기가 진행 중입니다." } else { "먼저 모델과 활성 클립을 여세요." })
                        .clicked()
                    {
                        ui.close();
                        self.export_usda_dialog();
                    }
                    if ui
                        .add_enabled(has_model && !self.stacks.is_empty(), egui::Button::new(t("엔진 노티파이 JSON (UE/Unity)...", "Engine Notifies JSON...")))
                        .on_hover_text("클립의 마커와 구간 마커(NotifyState)를 UE5/Unity용 JSON으로 내보냅니다.")
                        .on_disabled_hover_text("먼저 모델과 하나 이상의 클립을 여세요.")
                        .clicked()
                    {
                        ui.close();
                        self.export_notifies_dialog();
                    }
                    if ui
                        .add_enabled(has_model, egui::Button::new(t("원파일 번들 저장 (.animpack)...", "Save Portable .animpack...")))
                        .on_hover_text("캐릭터 GLB + 모든 클립·레이어·마커·컨스트레인트를 단일 공유 파일(.animpack)로 묶어 저장합니다.")
                        .on_disabled_hover_text("먼저 모델을 불러오세요.")
                        .clicked()
                    {
                        ui.close();
                        self.save_animpack_dialog();
                    }
                    if ui
                        .button(t("원파일 번들 열기 (.animpack)...", "Open Portable .animpack..."))
                        .on_hover_text("모델과 모든 애니메이션·레이어·컨스트레인트가 담긴 .animpack 단일 번들 파일을 엽니다.")
                        .clicked()
                    {
                        ui.close();
                        self.open_animpack_dialog(rs);
                    }
                    ui.separator();
                    ui.menu_button(t("엔진 라이브 링크 (UDP)", "Engine Live Link (UDP)"), |ui| {
                        ui.checkbox(&mut self.live_link.enabled, t("실시간 포즈 스트리밍 켜기", "Stream Pose Live"))
                            .on_hover_text("켜면 매 프레임 현재 포즈와 표정 가중치를 UDP JSON 패킷으로 UE5/Unity/Godot에 실시간 전송합니다.");
                        ui.horizontal(|ui| {
                            ui.label("주소:");
                            ui.text_edit_singleline(&mut self.live_link.target_addr)
                                .on_hover_text("포즈를 받을 게임 엔진 리스너의 IP:포트 주소(기본 127.0.0.1:11111)입니다.");
                        });
                        ui.weak(format!("전송 패킷: {}", self.live_link.packets_sent));
                    });
                    ui.separator();
                    ui.menu_button(t("클립별 일괄 내보내기 (Batch)", "Batch Export Clips"), |ui| {
                        for (fmt, anim_only, lbl, tip) in [
                            (BatchExportFormat::Glb, false, "GLB (클립별 개별 파일)...", "모든 클립을 모델 포함 GLB 개별 파일로 한 번에 내보냅니다."),
                            (BatchExportFormat::Glb, true, "GLB Anim-Only (클립별)...", "메시 없이 뼈대·동작만 클립별 GLB 파일로 한 번에 내보냅니다."),
                            (BatchExportFormat::FbxUnreal, false, "FBX Unreal (클립별)...", "모든 클립을 언리얼 엔진 설정의 FBX 개별 파일로 일괄 내보냅니다."),
                            (BatchExportFormat::FbxUnity, false, "FBX Unity (클립별)...", "모든 클립을 유니티 엔진 설정의 FBX 개별 파일로 일괄 내보냅니다."),
                            (BatchExportFormat::Bvh, true, "BVH (클립별)...", "모든 클립을 표준 모캡 BVH 개별 파일로 일괄 내보냅니다."),
                            (BatchExportFormat::Usda, false, "USDA (클립별)...", "모든 클립을 OpenUSD(.usda) 개별 파일로 일괄 내보냅니다."),
                        ] {
                            if ui
                                .add_enabled(has_model && !self.stacks.is_empty() && !busy, egui::Button::new(lbl))
                                .on_hover_text(tip)
                                .on_disabled_hover_text(if busy { "다른 내보내기가 진행 중입니다." } else { "먼저 모델과 하나 이상의 클립을 여세요." })
                                .clicked()
                            {
                                ui.close();
                                self.batch_export_dialog(fmt, anim_only);
                            }
                        }
                    });
                    ui.separator();
                    if ui
                        .add_enabled(has_model, egui::Button::new(t("화면 그림 (PNG)...", "Viewport PNG...")))
                        .on_hover_text("현재 3D 뷰포트 화면을 PNG 이미지로 저장합니다.")
                        .on_disabled_hover_text("먼저 모델을 불러오세요.")
                        .clicked()
                    {
                        ui.close();
                        self.save_png_dialog(rs);
                    }
                    if ui
                        .add_enabled(has_clip && !busy, egui::Button::new(t("플레이블라스트 GIF / MP4...", "Playblast GIF / MP4...")))
                        .on_hover_text("현재 클립을 움직이는 GIF(내장) 또는 MP4/WebM(FFmpeg) 영상으로 렌더링합니다.")
                        .on_disabled_hover_text(if busy { "다른 내보내기가 진행 중입니다." } else { "먼저 모델과 활성 클립을 여세요." })
                        .clicked()
                    {
                        ui.close();
                        self.playblast_dialog(rs, false);
                    }
                    if ui
                        .add_enabled(has_clip && !busy, egui::Button::new(t("360° 턴테이블 GIF / MP4...", "360° Turntable GIF / MP4...")))
                        .on_hover_text("캐릭터 주위를 360도 회전하며 재생하는 턴테이블 GIF/MP4를 렌더링합니다.")
                        .on_disabled_hover_text(if busy { "다른 내보내기가 진행 중입니다." } else { "먼저 모델과 활성 클립을 여세요." })
                        .clicked()
                    {
                        ui.close();
                        self.playblast_dialog(rs, true);
                    }
                    if let Some(preset) = pick {
                        ui.close();
                        self.export_dialog(preset);
                    }
                });
                if self.shown(Feature::RigTab)
                    && ui
                        .add_enabled(has_model, egui::Button::new(t("리그 만들기 (본 넣기)...", "Rig a Mesh...")))
                        .on_hover_text("본이 없는 메시에 본을 넣는 리그 탭을 오른쪽에 엽니다. 처음 한 번 쓰는 작업이라 메뉴에 있습니다.")
                        .on_disabled_hover_text("먼저 메시를 불러오세요.")
                        .clicked()
                {
                    ui.close();
                    self.right_tab = RightPanelTab::Rig;
                    self.prefs.show_right_panel = true;
                    self.persist_ui_prefs();
                }
                ui.separator();
                if ui
                    .button(t("끝내기", "Quit"))
                    .on_hover_text("앱을 닫습니다. 저장하지 않은 작업이 있으면 저장할지 묻습니다.")
                    .clicked()
                {
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                }
            });
            ui.menu_button(t("설정", "Settings"), |ui| self.settings_menu(ui));
            ui.menu_button(t("창", "Window"), |ui| self.window_menu(ui));
            ui.menu_button(t("도움말", "Help"), |ui| self.help_menu(ui));
            // Inside the bar on purpose: MenuBar takes the full row width, so anything placed
            // after it in the same row ends up past the right edge of the window.
            ui.separator();
            ui.strong("AnimStudio");
            ui.weak(format!("v{}", updater::CURRENT_VERSION));
            if let Some(rel) = &self.update_available {
                if ui
                    .button(
                        egui::RichText::new(format!("⬆ v{} 업데이트", rel.version))
                            .color(egui::Color32::from_rgb(120, 220, 140)),
                    )
                    .on_hover_text("새 버전이 있습니다. 눌러서 변경 내용을 보고 업데이트합니다.")
                    .clicked()
                {
                    self.show_update_window = true;
                }
            }
        });
    }

    fn open_project_dialog(&mut self, rs: Option<&egui_wgpu::RenderState>) {
        let picked = rfd::FileDialog::new()
            .add_filter("AnimStudio Project", &["json"])
            .pick_file();
        if let (Some(path), Some(rs)) = (picked, rs) {
            self.stash_unsaved_work(None);
            self.open_project_file(&path, rs);
        }
    }

    fn import_model_dialog(&mut self, rs: Option<&egui_wgpu::RenderState>) {
        let picked = rfd::FileDialog::new()
            .add_filter("3D Model", &["glb", "gltf", "fbx"])
            .pick_file();
        if let (Some(path), Some(rs)) = (picked, rs) {
            self.stash_unsaved_work(None);
            self.open_model_file(&path, rs);
        }
    }

    fn import_anim_dialog(&mut self) {
        if let Some(path) = rfd::FileDialog::new()
            .add_filter("Animation", &["fbx", "glb", "gltf"])
            .pick_file()
        {
            self.open_anim_file(&path);
        }
    }

    /// `None` exports GLB, `Some(preset)` FBX asynchronously in the background.
    fn export_dialog(&mut self, preset: Option<FbxPreset>) {
        let (label, ext, name) = match preset {
            None => ("GLB", "glb", "export.glb"),
            Some(FbxPreset::Unreal) => ("FBX(UE)", "fbx", "export_ue.fbx"),
            Some(FbxPreset::Unity) => ("FBX(Unity)", "fbx", "export_unity.fbx"),
        };
        let Some(path) = rfd::FileDialog::new()
            .add_filter(label, &[ext])
            .set_file_name(name)
            .save_file()
        else {
            return;
        };
        let Some(model) = self.model.clone() else {
            return;
        };
        let stacks = self.stacks.clone();
        match preset {
            None => {
                self.status_msg = match export_glb(&path, &model, &stacks) {
                    Ok(()) => format!("{label} 내보내기 완료: {}", path.display()),
                    Err(e) => format!("{label} 내보내기 실패: {e}"),
                };
            }
            Some(p) => {
                self.spawn_async_export(format!("{label} 내보내는 중..."), move || {
                    export_fbx(&path, &model, &stacks, p)
                        .map(|()| format!("{label} 내보내기 완료: {}", path.display()))
                        .map_err(|e| format!("{label} 내보내기 실패: {e}"))
                });
            }
        }
    }

    fn spawn_async_export<F>(&mut self, label: String, job: F)
    where
        F: FnOnce() -> Result<String, String> + Send + 'static,
    {
        let (tx, rx) = std::sync::mpsc::channel();
        self.async_export_rx = Some(rx);
        self.async_export_label = Some(label.clone());
        self.status_msg = label;
        std::thread::spawn(move || {
            let _ = tx.send(job());
        });
    }

    fn poll_async_export(&mut self) {
        let Some(rx) = &self.async_export_rx else {
            return;
        };
        match rx.try_recv() {
            Ok(Ok(msg)) => {
                self.status_msg = msg;
                self.async_export_rx = None;
                self.async_export_label = None;
            }
            Ok(Err(err)) => {
                self.status_msg = err;
                self.async_export_rx = None;
                self.async_export_label = None;
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.async_export_rx = None;
                self.async_export_label = None;
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
        }
    }

    fn export_anim_only_glb_dialog(&mut self) {
        let Some(path) = rfd::FileDialog::new()
            .add_filter("GLB (Anim-Only)", &["glb"])
            .set_file_name("export_anim_only.glb")
            .save_file()
        else {
            return;
        };
        let Some(model) = &self.model else { return };
        let stripped = model_for_export(model, true);
        self.status_msg = match export_glb(&path, &stripped, &self.stacks) {
            Ok(()) => format!("GLB (애니메이션 전용) 내보내기 완료: {}", path.display()),
            Err(e) => format!("GLB 내보내기 실패: {e}"),
        };
    }

    fn export_bvh_dialog(&mut self) {
        let Some(st) = self.current_stack() else { return };
        let default_name = format!("{}.bvh", st.base.name);
        let Some(path) = rfd::FileDialog::new()
            .add_filter("BVH Motion", &["bvh"])
            .set_file_name(&default_name)
            .save_file()
        else {
            return;
        };
        let Some(model) = &self.model else { return };
        self.status_msg = match export_bvh(&path, &model.skeleton, st) {
            Ok(()) => format!("BVH 내보내기 완료: {}", path.display()),
            Err(e) => format!("BVH 내보내기 실패: {e}"),
        };
    }

    fn export_usda_dialog(&mut self) {
        let Some(st) = self.current_stack() else { return };
        let default_name = format!("{}.usda", st.base.name);
        let Some(path) = rfd::FileDialog::new()
            .add_filter("OpenUSD ASCII", &["usda"])
            .set_file_name(&default_name)
            .save_file()
        else {
            return;
        };
        let Some(model) = &self.model else { return };
        self.status_msg = match export_usda(&path, model, st, false) {
            Ok(()) => format!("USDA 내보내기 완료: {}", path.display()),
            Err(e) => format!("USDA 내보내기 실패: {e}"),
        };
    }

    fn export_notifies_dialog(&mut self) {
        let Some(path) = rfd::FileDialog::new()
            .add_filter("Engine Notifies JSON", &["json"])
            .set_file_name("anim_notifies.json")
            .save_file()
        else {
            return;
        };
        let json = export_engine_notifies_json(&self.stacks);
        self.status_msg = match std::fs::write(&path, json) {
            Ok(()) => format!("엔진 노티파이 JSON 저장 완료: {}", path.display()),
            Err(e) => format!("노티파이 저장 실패: {e}"),
        };
    }

    fn save_animpack_dialog(&mut self) {
        let Some(model) = &self.model else { return };
        let default_name = format!("{}.animpack", model.name);
        let Some(path) = rfd::FileDialog::new()
            .add_filter("AnimStudio Bundle", &["animpack"])
            .set_file_name(&default_name)
            .save_file()
        else {
            return;
        };
        let tmp_glb = std::env::temp_dir().join(format!("animstudio_pack_{}.glb", std::process::id()));
        let glb_bytes = match export_glb(&tmp_glb, model, &[])
            .ok()
            .and_then(|()| std::fs::read(&tmp_glb).ok())
        {
            Some(b) => {
                let _ = std::fs::remove_file(&tmp_glb);
                b
            }
            None => {
                self.status_msg = "모델 GLB 패킹 실패".into();
                return;
            }
        };
        let Some(proj) = self.build_project() else {
            self.status_msg = "프로젝트 스냅샷 생성 실패".into();
            return;
        };
        let fname = format!("{}.glb", model.name);
        self.status_msg = match save_animpack(&path, &proj, &fname, glb_bytes) {
            Ok(()) => format!("원파일 번들 저장 완료: {}", path.display()),
            Err(e) => e,
        };
    }

    fn open_animpack_dialog(&mut self, rs: Option<&egui_wgpu::RenderState>) {
        let Some(path) = rfd::FileDialog::new()
            .add_filter("AnimStudio Bundle", &["animpack"])
            .pick_file()
        else {
            return;
        };
        match load_animpack(&path) {
            Ok(bundle) => {
                let unpack_dir = std::env::temp_dir().join(format!("animstudio_unpacked_{}", std::process::id()));
                let _ = std::fs::create_dir_all(&unpack_dir);
                let glb_path = unpack_dir.join(&bundle.model_filename);
                if let Err(e) = std::fs::write(&glb_path, &bundle.model_glb_bytes) {
                    self.status_msg = format!("번들 해제 실패: {e}");
                    return;
                }
                let proj_path = unpack_dir.join("bundle.animproj.json");
                let mut proj = bundle.project;
                proj.model_path = glb_path.to_string_lossy().into_owned();
                if let Err(e) = save_project(&proj_path, &proj) {
                    self.status_msg = format!("번들 로드 실패: {e}");
                    return;
                }
                if let Some(rs) = rs {
                    self.open_project_file(&proj_path, rs);
                    self.status_msg = format!(".animpack 번들 열기 완료: {}", path.display());
                }
            }
            Err(e) => self.status_msg = e,
        }
    }

    fn batch_export_dialog(&mut self, format: BatchExportFormat, anim_only: bool) {
        let Some(dir) = rfd::FileDialog::new().pick_folder() else {
            return;
        };
        let Some(model) = self.model.clone() else { return };
        let stacks = self.stacks.clone();
        let cfg = BatchExportConfig {
            format,
            template: "{char}_{clip}".to_string(),
            anim_only,
        };
        let lbl = format!("배치 내보내기 중 ({}개 클립, {})...", stacks.len(), format.label());
        self.spawn_async_export(lbl, move || {
            batch_export_clips(&dir, &model, &stacks, &cfg)
                .map(|files| format!("배치 내보내기 완료: {}개 파일 → {}", files.len(), dir.display()))
                .map_err(|e| format!("배치 내보내기 실패: {e}"))
        });
    }

    fn playblast_dialog(&mut self, rs: Option<&egui_wgpu::RenderState>, turntable: bool) {
        let (Some(rs), Some(model), Some(st)) = (rs, self.model.clone(), self.current_stack().cloned()) else {
            return;
        };
        let default_name = if turntable {
            format!("{}_turntable.gif", st.base.name)
        } else {
            format!("{}_playblast.gif", st.base.name)
        };
        let Some(path) = rfd::FileDialog::new()
            .add_filter("Animated GIF", &["gif"])
            .add_filter("MP4 Video (FFmpeg)", &["mp4"])
            .add_filter("WebM Video (FFmpeg)", &["webm"])
            .set_file_name(&default_name)
            .save_file()
        else {
            return;
        };

        let is_gif = path
            .extension()
            .and_then(|s| s.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("gif"));
        let (w, h): (u32, u32) = if is_gif { (640, 360) } else { (1280, 720) };
        let fps = if is_gif { st.fps().clamp(10.0, 24.0) } else { st.fps().clamp(15.0, 60.0) };
        let dur = st.duration().max(0.1);
        let frame_count = ((dur * fps as f64).round() as usize).clamp(2, if is_gif { 120 } else { 600 });

        let mut off = ViewportRenderer::new(&rs.device, &rs.queue, w, h);
        off.upload_model(&rs.device, &rs.queue, &model);
        off.upload_props(&rs.device, &rs.queue, &self.attached_props);

        let aspect = w as f32 / h as f32;
        let base_cam = self.camera.clone();
        let mut frames = Vec::with_capacity(frame_count);
        for fi in 0..frame_count {
            let u = fi as f64 / frame_count as f64;
            let t = (u * dur).min(dur);
            let mut pose = st.evaluate(&model.skeleton, t);
            if self.auto_twist {
                apply_auto_twist_bones(&model.skeleton, &mut pose);
            }
            let world_mats = model.skeleton.compute_world_matrices(&pose);
            let skin_mats = model.skeleton.compute_skin_matrices(&pose);
            let mut cam = base_cam.clone();
            if turntable {
                cam.yaw += (u as f32) * std::f32::consts::TAU;
            }
            let opts = RenderOptions {
                show_mesh: self.render_opts.show_mesh,
                show_bones: self.render_opts.show_bones,
                show_grid: self.render_opts.show_grid,
                silhouette: self.render_opts.silhouette,
                prop_world_matrices: compute_prop_world_matrices(&world_mats, &self.attached_props),
                shading_mode: self.render_opts.shading_mode,
                show_floor_shadow: self.render_opts.show_floor_shadow,
                show_wireframe: self.render_opts.show_wireframe,
                use_dqs: self.render_opts.use_dqs,
                floor_y: self.floor_y,
                ..Default::default()
            };
            off.render(
                &rs.device,
                &rs.queue,
                cam.view_proj(aspect),
                cam.eye(),
                Some(&model),
                &world_mats,
                &skin_mats,
                &opts,
            );
            frames.push(off.readback_rgba(&rs.device, &rs.queue));
        }

        let lbl = format!("영상 인코딩 중 ({frame_count}프레임)...");
        self.spawn_async_export(lbl, move || {
            if is_gif {
                crate::playblast::write_animated_gif(&path, &frames, w as u16, h as u16, fps)
            } else {
                crate::playblast::write_video_ffmpeg(&path, &frames, w, h, fps)
            }
            .map(|()| format!("플레이블라스트 저장 완료: {}", path.display()))
        });
    }

    fn recent_files_menu(&mut self, ui: &mut egui::Ui, rs: Option<&egui_wgpu::RenderState>) {
        if self.prefs.recent_files.is_empty() {
            ui.weak(t("최근 파일 없음", "No recent files"));
            return;
        }
        let mut open = None;
        for p in &self.prefs.recent_files {
            let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            if ui
                .add_enabled(p.exists(), egui::Button::new(name))
                .on_hover_text(p.display().to_string())
                .on_disabled_hover_text(format!("파일이 없습니다: {}", p.display()))
                .clicked()
            {
                open = Some(p.clone());
            }
        }
        ui.separator();
        if ui.button(t("최근 파일 목록 비우기", "Clear Recent Files List")).clicked() {
            ui.close();
            self.prefs.recent_files.clear();
            self.persist_ui_prefs();
        }
        if let (Some(p), Some(rs)) = (open, rs) {
            ui.close();
            self.stash_unsaved_work(None);
            if p.extension().is_some_and(|e| e.eq_ignore_ascii_case("json")) {
                self.open_project_file(&p, rs);
            } else {
                self.open_model_file(&p, rs);
            }
        }
    }

    fn autosaves_menu(&mut self, ui: &mut egui::Ui, rs: Option<&egui_wgpu::RenderState>) {
        let saves = named_autosaves();
        if saves.is_empty() {
            ui.weak(t("자동 저장본 없음", "No autosaves"));
            return;
        }
        let mut pick = None;
        for (k, (path, name)) in saves.iter().enumerate() {
            if ui
                .button(format!("{}. {name}", k + 1))
                .on_hover_text("이 시점으로 복구합니다. 지금 저장하지 않은 작업은 먼저 자동 저장본으로 남깁니다.")
                .clicked()
            {
                pick = Some(path.clone());
            }
        }
        if let (Some(p), Some(rs)) = (pick, rs) {
            ui.close();
            self.recover_autosave(&p, rs);
        }
    }

    /// Things set once and rarely touched again, one submenu per kind.
    fn settings_menu(&mut self, ui: &mut egui::Ui) {
        let mut changed = false;
        ui.menu_button(t("언어", "Language"), |ui| {
            for (english, name) in [(false, "한글"), (true, "English")] {
                if ui
                    .radio_value(&mut self.prefs.english, english, name)
                    .on_hover_text("버튼과 메뉴 이름에 쓰는 말입니다. 설명 풍선과 알림은 한글로 나옵니다.")
                    .changed()
                {
                    crate::lang::set_english(english);
                    changed = true;
                }
            }
        });
        ui.menu_button(t("자동 저장", "Auto Save"), |ui| {
            changed |= ui
                .checkbox(&mut self.prefs.autosave_enabled, t("자동 저장", "Auto Save"))
                .on_hover_text("저장하지 않은 작업을 정한 간격마다 저장합니다. 꺼 두어도 저장하지 않고 닫을 때는 복구용으로 한 번 저장합니다.")
                .changed();
            ui.add_enabled_ui(self.prefs.autosave_enabled, |ui| {
                ui.horizontal(|ui| {
                    ui.label(t("간격", "Every"));
                    for m in [1, 2, 5, 10] {
                        changed |= ui
                            .radio_value(&mut self.prefs.autosave_minutes, m, format!("{m}{}", t("분", " min")))
                            .changed();
                    }
                });
            });
            ui.weak(if crate::lang::is_english() {
                format!("Keeps the last {AUTOSAVE_SLOTS}, compressed, until you save.")
            } else {
                format!("최근 {AUTOSAVE_SLOTS}개를 압축해 보관하고, 저장하면 지웁니다.")
            });
        });
        ui.menu_button(t("화면 크기", "UI Scale"), |ui| {
            for s in [0.8_f32, 0.9, 1.0, 1.1, 1.25, 1.5] {
                if ui
                    .radio_value(&mut self.prefs.ui_scale, s, format!("{:.0}%", s * 100.0))
                    .changed()
                {
                    ui.ctx().set_zoom_factor(s);
                    changed = true;
                }
            }
        });
        ui.menu_button(t("카메라", "Camera"), |ui| changed |= self.camera_settings(ui));
        ui.menu_button(t("편집", "Editing"), |ui| {
            ui.strong(t("바닥 굳히기 뒤 키 정리", "Key cleanup after Bake Floor"));
            changed |= ui
                .radio_value(&mut self.prefs.floor_bake_auto_reduce, true, t("자동", "Automatic"))
                .on_hover_text("바닥에 맞춰 보정한 본의 키를 바로 줄입니다. 다듬기 탭 클립 정리의 위치 오차, 회전 오차만큼 어긋날 수 있습니다.")
                .changed();
            changed |= ui
                .radio_value(&mut self.prefs.floor_bake_auto_reduce, false, t("수동", "Manual"))
                .on_hover_text("모든 프레임에 키를 남깁니다. 필요할 때 다듬기 탭 클립 정리의 '키 줄이기'로 직접 줄입니다.")
                .changed();
        });
        ui.menu_button(t("업데이트", "Updates"), |ui| {
            changed |= ui
                .checkbox(&mut self.prefs.check_updates_on_start, t("시작할 때 업데이트 확인", "Check at startup"))
                .on_hover_text("켜면 앱을 시작할 때 GitHub에서 새 버전을 확인합니다.")
                .changed();
            if ui
                .add_enabled(self.update_check.is_none(), egui::Button::new(t("지금 확인", "Check Now")))
                .on_hover_text("GitHub 릴리즈에서 최신 버전이 있는지 지금 확인합니다.")
                .on_disabled_hover_text("업데이트를 확인하는 중입니다.")
                .clicked()
            {
                self.update_check = Some(updater::spawn_check(ui.ctx().clone()));
                self.update_check_manual = true;
                self.status_msg = "업데이트 확인 중...".to_string();
            }
        });
        ui.separator();
        if ui
            .button(t("단축키...", "Shortcuts..."))
            .on_hover_text("모든 키보드 단축키를 확인하고 원하는 키로 바꿉니다.")
            .clicked()
        {
            ui.close();
            self.show_shortcut_editor = true;
        }
        if changed {
            self.persist_ui_prefs();
        }
    }

    /// Which parts of the editor are on screen.
    fn window_menu(&mut self, ui: &mut egui::Ui) {
        let mut changed = false;
        ui.strong(t("패널", "Panels"));
        changed |= ui
            .checkbox(&mut self.prefs.show_outliner, t("본 목록 · 본 정보 (왼쪽)", "Skeleton · Bone Inspector (left)"))
            .changed();
        changed |= ui
            .checkbox(&mut self.prefs.show_right_panel, t("작업 탭: 포즈 · 레이어 · 다듬기 · 물리 · 소품 · 검수 (오른쪽)", "Work tabs: Pose · Layers · Polish · Physics · Props · Review (right)"))
            .changed();
        changed |= ui
            .checkbox(&mut self.prefs.show_timeline, t("타임라인 · 커브 편집 (아래)", "Timeline · Graph Editor (bottom)"))
            .changed();
        let mut presets = self.preset_drawer.expanded;
        if ui.checkbox(&mut presets, t("프리셋 (아래)", "Presets (bottom)")).changed() {
            self.preset_drawer.set_expanded(presets);
        }
        ui.separator();
        ui.strong(t("도구 줄", "Toolbars"));
        changed |= ui
            .checkbox(&mut self.prefs.show_edit_tools, t("편집 도구 (되돌리기 · 회전/이동/크기 · FK/IK)", "Edit tools (Undo · Rotate/Move/Scale · FK/IK)"))
            .changed();
        changed |= ui
            .checkbox(&mut self.prefs.show_display_toggles, t("화면 표시 (메시 · 본 · 잔상 …)", "Viewport display (Mesh · Bones · Ghost …)"))
            .changed();
        changed |= ui
            .checkbox(&mut self.prefs.show_camera_tools, t("보는 방향 (앞 · 옆 · 위 …)", "Views (Front · Side · Top …)"))
            .changed();
        ui.separator();
        ui.menu_button(t("기능 고르기", "Choose Features"), |ui| {
            // Placed joints exist only in the Rig tab; hiding it would leave them stuck on screen.
            let locked = self
                .rig_ui
                .draft
                .is_some()
                .then_some((Feature::RigTab, "배치 중인 관절을 먼저 적용하거나 취소하세요."));
            if feature_checkboxes(ui, &mut self.prefs.hidden_features, locked) {
                self.stop_hidden_features();
                changed = true;
            }
        });
        if changed {
            self.persist_ui_prefs();
        }
    }

    /// A mode left on inside a hidden tool could not be turned off again.
    fn stop_hidden_features(&mut self) {
        if !self.shown(Feature::PhysicsTab) {
            self.physics_ui.live_preview = false;
            self.physics_ui.show_colliders = false;
            self.sync_working_pose();
        }
        if !self.shown(Feature::RigTab) {
            self.rig_ui.paint = false;
        }
        if !self.shown(Feature::WorkRange) {
            self.use_work_range = false;
        }
        if !self.shown(Feature::GraphEditor) {
            self.bottom_tab = BottomTab::Timeline;
        }
    }

    fn help_menu(&mut self, ui: &mut egui::Ui) {
        for (label, topic) in [
            (t("사용 예시", "Examples"), HelpTopic::Example(0)),
            (t("설명서", "Manual"), HelpTopic::Manual(0)),
            (t("단축키", "Shortcuts"), HelpTopic::Shortcuts),
        ] {
            if ui.button(label).clicked() {
                ui.close();
                self.help_ui = HelpUi { open: true, topic };
            }
        }
    }

    fn poll_updater(&mut self, ctx: &egui::Context) {
        use std::sync::mpsc::TryRecvError;
        if let Some(rx) = &self.update_check {
            match rx.try_recv() {
                Ok(Ok(found)) => {
                    if self.update_check_manual {
                        self.status_msg = match &found {
                            Some(r) => format!("새 버전 v{}이 있습니다. 상단의 업데이트 버튼을 누르세요.", r.version),
                            None => format!("최신 버전입니다 (v{}).", updater::CURRENT_VERSION),
                        };
                    }
                    self.update_available = found;
                    self.update_check = None;
                    self.update_check_manual = false;
                }
                // A failed check is not worth interrupting anyone; try again next start.
                Ok(Err(e)) => {
                    eprintln!("update check failed: {e}");
                    if self.update_check_manual {
                        self.status_msg = format!("업데이트 확인 실패: {e}");
                    }
                    self.update_check = None;
                    self.update_check_manual = false;
                }
                Err(TryRecvError::Disconnected) => self.update_check = None,
                Err(TryRecvError::Empty) => {}
            }
        }
        if let Some(rx) = &self.update_install {
            match rx.try_recv() {
                Ok(Ok(())) => {
                    self.update_install = None;
                    self.restart_after_exit = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                Ok(Err(e)) => {
                    self.update_install = None;
                    self.update_error = Some(e);
                }
                Err(TryRecvError::Disconnected) => {
                    self.update_install = None;
                    self.update_error = Some("업데이트 작업이 중단되었습니다.".to_string());
                }
                Err(TryRecvError::Empty) => {}
            }
        }
    }

    fn draw_update_window(&mut self, ctx: &egui::Context) {
        let Some(rel) = self.update_available.clone() else {
            self.show_update_window = false;
            return;
        };
        let installing = self.update_install.is_some();
        let (mut open, mut start) = (true, false);
        egui::Window::new("업데이트")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                ui.strong(format!("새 버전 v{} (현재 v{})", rel.version, updater::CURRENT_VERSION));
                if !rel.notes.trim().is_empty() {
                    egui::ScrollArea::vertical().max_height(220.0).show(ui, |ui| {
                        ui.label(&rel.notes);
                    });
                }
                ui.add_space(4.0);
                ui.label("업데이트하면 앱이 다시 시작됩니다. 저장하지 않은 작업은 자동 저장되어 재시작 후 복구할 수 있습니다.");
                if let Some(e) = &self.update_error {
                    ui.colored_label(egui::Color32::LIGHT_RED, e);
                }
                if installing {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("내려받는 중...");
                    });
                } else {
                    start = ui.button("업데이트 후 재시작").clicked();
                }
            });
        if start {
            self.update_error = None;
            self.update_install = Some(updater::spawn_install(rel, ctx.clone()));
        }
        if !open && !installing {
            self.show_update_window = false;
        }
    }

    fn add_marker_at_current_time(&mut self) {
        if self.current_stack().is_none() {
            return;
        }
        self.record_history("마커 추가");
        let t = self.play_time;
        let Some(name) = self.current_stack_mut().map(|st| {
            let name = format!("Marker_{}", st.markers.len() + 1);
            st.add_marker(t, name.clone());
            name
        }) else {
            return;
        };
        self.status_msg = format!("마커 추가: {name} ({t:.2}s)");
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
        let idx = self.stacks.len();
        self.record_added_clips("새 클립", 1);
        self.stacks.push(LayerStack::from_base(Clip::new_empty(name, 2.0, 30.0)));
        self.active_stack = Some(idx);
        self.play_time = 0.0;
        Some(idx)
    }

    fn sync_working_pose(&mut self) {
        let Some(model) = &self.model else {
            self.working_pose.clear();
            return;
        };
        let mut pose = match self.active_stack.and_then(|i| self.stacks.get(i)) {
            Some(stack) => stack.evaluate(&model.skeleton, self.play_time),
            None => model.skeleton.rest_pose(),
        };
        if self.floor_collision_enabled {
            let hulls = (!self.bone_hulls.is_empty()).then_some(self.bone_hulls.as_slice());
            pose = enforce_floor_collision(
                &model.skeleton,
                &pose,
                hulls,
                self.floor_y,
                self.floor_limb_slide,
                false,
            );
        }
        self.working_pose = pose;
        if self.physics_ui.live_preview {
            let dt = if (self.play_time - self.last_live_physics_time).abs() > 1e-6 {
                (self.play_time - self.last_live_physics_time)
                    .abs()
                    .clamp(1.0 / 120.0, 1.0 / 20.0) as f32
            } else {
                0.0
            };
            self.last_live_physics_time = self.play_time;
            self.apply_live_physics_preview(dt);
        }
    }

    fn init_model_helpers(&mut self) {
        if let Some(model) = &self.model {
            self.physics_ui.colliders =
                auto_generate_colliders(&model.skeleton, &model.bone_local_skin());
            self.physics_ui.spring_live.reset();
            if let Some((hr, hl)) = find_hand_pair(&model.skeleton) {
                self.production_ui.prop_socket_bone = Some(hr);
                self.production_ui.two_hand_primary = Some(hr);
                self.production_ui.two_hand_secondary = Some(hl);
            } else {
                self.production_ui.prop_socket_bone = None;
                self.production_ui.two_hand_primary = None;
                self.production_ui.two_hand_secondary = None;
            }
            self.production_ui.foot_cfg = AutoFootLockConfig::for_size(char_scale(&model.skeleton));
            self.production_ui.detected_plants.clear();
        }
    }

    fn apply_live_physics_preview(&mut self, dt: f32) {
        let mode = self.physics_ui.mode;
        if matches!(
            mode,
            PhysicsToolMode::BallisticImpact | PhysicsToolMode::Ragdoll | PhysicsToolMode::WeaponInertia
        ) {
            self.apply_baked_physics_preview(mode);
            return;
        }
        let Some(model) = &self.model else {
            return;
        };
        let sel = self.effective_selected_bones();
        match self.physics_ui.mode {
            PhysicsToolMode::SpringChain => {
                if !sel.is_empty() {
                    let next = self.physics_ui.spring_live.step(
                        &model.skeleton,
                        &self.working_pose,
                        &sel,
                        &self.physics_ui.spring_cfg,
                        &self.physics_ui.colliders,
                        self.play_time,
                        dt,
                    );
                    self.working_pose = next;
                }
            }
            PhysicsToolMode::SelfCollision => {
                let next = resolve_self_collision_pose(
                    &model.skeleton,
                    &self.working_pose,
                    &sel,
                    &self.physics_ui.colliders,
                    &self.physics_ui.self_col_cfg,
                );
                self.working_pose = next;
            }
            _ => {}
        }
    }

    /// Changes whenever anything that the baked preview of `mode` depends on changes.
    fn baked_preview_key(&self, mode: PhysicsToolMode) -> Option<u64> {
        let stack_idx = self.active_stack.filter(|&i| i < self.stacks.len())?;
        let sel = self.effective_selected_bones();
        let hit = self.render_opts.selected_bone.or_else(|| sel.first().copied());
        let cfg = match mode {
            PhysicsToolMode::BallisticImpact => serde_json::to_value(&self.physics_ui.ballistic_cfg),
            PhysicsToolMode::Ragdoll => serde_json::to_value(&self.physics_ui.ragdoll_cfg),
            PhysicsToolMode::WeaponInertia => serde_json::to_value(&self.physics_ui.weapon_cfg),
            _ => return None,
        }
        .ok()?;
        Some(json_hash(&(
            self.history.revision(),
            stack_idx,
            mode,
            cfg,
            sel,
            hit,
            &self.physics_ui.range,
            &self.physics_ui.colliders,
            self.kinematics.apply_limits,
            anim_core::joint_limit_overrides(),
        )))
    }

    /// Ragdoll, ballistic and weapon inertia are simulated over the whole range at once, so
    /// their live preview bakes into a copy of the clip (only when a setting changes) and
    /// shows that copy at the current time. Nothing is written to the real clip.
    fn apply_baked_physics_preview(&mut self, mode: PhysicsToolMode) {
        let Some(key) = self.baked_preview_key(mode) else {
            return;
        };
        let fresh = matches!(&self.physics_preview, Some((k, _)) if *k == key);
        if !fresh {
            let baked = (|| {
                let model = self.model.as_ref()?;
                let stack_idx = self.active_stack.filter(|&i| i < self.stacks.len())?;
                let skel = &model.skeleton;
                let mut st = self.stacks[stack_idx].clone();
                let sel = self.effective_selected_bones();
                let hit = self.render_opts.selected_bone.or_else(|| sel.first().copied());
                let range = &self.physics_ui.range;
                let res = match mode {
                    PhysicsToolMode::BallisticImpact => bake_ballistic_impact_to_layer(
                        skel,
                        &mut st,
                        &self.physics_ui.ballistic_cfg,
                        range.start_time,
                        range.end_time,
                        range.blend_sec,
                        self.kinematics.apply_limits,
                    ),
                    PhysicsToolMode::Ragdoll => bake_partial_ragdoll_to_layer(
                        skel,
                        &mut st,
                        &sel,
                        hit,
                        &self.physics_ui.ragdoll_cfg,
                        &self.physics_ui.colliders,
                        range,
                    ),
                    PhysicsToolMode::WeaponInertia => bake_weapon_inertia_to_layer(
                        skel,
                        &mut st,
                        &sel,
                        &self.physics_ui.weapon_cfg,
                        range,
                    ),
                    _ => return None,
                };
                let (li, _) = res.ok()?;
                let mask = st.layers[li].bone_mask.clone();
                Some((st, mask))
            })();
            self.physics_preview = Some((key, baked));
        }
        if let (Some((_, Some((st, mask)))), Some(model)) = (&self.physics_preview, &self.model) {
            let pose = st.evaluate(&model.skeleton, self.play_time);
            for &b in mask {
                if let (Some(dst), Some(src)) = (self.working_pose.get_mut(b), pose.get(b)) {
                    *dst = *src;
                }
            }
        }
    }

    fn render_model_thumbnail_png(
        &self,
        model: &Model,
        rs: &egui_wgpu::RenderState,
    ) -> Option<Vec<u8>> {
        let w = 160_u32;
        let h = 160_u32;
        let mut temp_renderer = ViewportRenderer::new(&rs.device, &rs.queue, w, h);
        temp_renderer.upload_model(&rs.device, &rs.queue, model);

        let rest = model.skeleton.rest_pose();
        let world_mats = model.skeleton.compute_world_matrices(&rest);
        let skin_mats = model.skeleton.compute_skin_matrices(&rest);
        let (pmin, pmax) = model.compute_posed_bounds(&skin_mats);

        let mut cam = OrbitCamera::default();
        cam.frame_bounds(pmin, pmax);
        cam.yaw = 0.45;
        cam.pitch = 0.18;

        let opts = RenderOptions {
            show_mesh: true,
            show_bones: false,
            show_grid: false,
            silhouette: false,
            ..Default::default()
        };
        temp_renderer.render(
            &rs.device,
            &rs.queue,
            cam.view_proj(1.0),
            cam.eye(),
            Some(model),
            &world_mats,
            &skin_mats,
            &opts,
        );
        let rgba = temp_renderer.readback_rgba(&rs.device, &rs.queue);
        let mut png_bytes = Vec::new();
        let enc = image::codecs::png::PngEncoder::new(Cursor::new(&mut png_bytes));
        enc.write_image(&rgba, w, h, ExtendedColorType::Rgba8).ok()?;
        Some(png_bytes)
    }

    fn handle_preset_drawer_action(
        &mut self,
        action: PresetDrawerAction,
        render_state: Option<&egui_wgpu::RenderState>,
    ) {
        match action {
            PresetDrawerAction::SaveCurrentMesh { name } => {
                let Some(model) = self.model.clone() else {
                    self.status_msg = "저장할 캐릭터 모델이 없습니다.".to_string();
                    return;
                };
                let thumb = render_state.and_then(|rs| self.render_model_thumbnail_png(&model, rs));
                match self
                    .preset_drawer
                    .store
                    .save_mesh_preset(&name, &model, thumb.as_deref())
                {
                    Ok(summary) => {
                        self.preset_drawer.invalidate_thumbnail(&summary.id);
                        self.status_msg = format!("메시 프리셋 저장 완료: {}", summary.name);
                    }
                    Err(e) => {
                        self.status_msg = format!("메시 프리셋 저장 실패: {e}");
                    }
                }
            }
            PresetDrawerAction::SaveCurrentAnim { name } => {
                let (Some(model), Some(stack)) = (&self.model, self.current_stack()) else {
                    self.status_msg = "저장할 모델과 활성 클립이 없습니다.".to_string();
                    return;
                };
                let mut tmp = stack.clone();
                tmp.bake_to_base(&model.skeleton);
                match self
                    .preset_drawer
                    .store
                    .save_anim_preset(&name, &model.skeleton, &tmp.base)
                {
                    Ok(summary) => {
                        self.status_msg = format!("애니메이션 프리셋 저장 완료: {}", summary.name);
                    }
                    Err(e) => {
                        self.status_msg = format!("애니메이션 프리셋 저장 실패: {e}");
                    }
                }
            }
            PresetDrawerAction::ApplyMesh { id, as_prop } => {
                let Some(rs) = render_state else {
                    self.status_msg = "GPU 렌더 상태를 찾을 수 없습니다.".to_string();
                    return;
                };
                let loaded = match self.preset_drawer.store.load_mesh_preset(&id) {
                    Ok(m) => m,
                    Err(e) => {
                        self.status_msg = format!("메시 프리셋 로드 실패: {e}");
                        return;
                    }
                };
                if as_prop {
                    let prop =
                        attach_model_as_prop(loaded, PropSource::MeshPreset(id.clone()), self.new_prop_socket());
                    self.add_prop(prop, rs);
                } else {
                    self.abandon_clip_edits(self.active_stack);
                    match self.model_state() {
                        Some(before) => self.history.record("캐릭터 바꾸기", UndoStep::Model(Box::new(before))),
                        None => self.history.clear(),
                    }
                    self.reset_bone_indexed_state();
                    let prev_model = self.model.clone();
                    let prev_stacks = self.stacks.clone();
                    let prev_active = self.active_stack;
                    let old_bones: Vec<String> = prev_model
                        .iter()
                        .flat_map(|m| m.skeleton.bones.iter().map(|b| b.name.clone()))
                        .collect();

                    let mut new_stacks = Vec::new();
                    if let Some(old_m) = prev_model {
                        let same_skel = old_m.skeleton.bones.len() == loaded.skeleton.bones.len()
                            && old_m
                                .skeleton
                                .bones
                                .iter()
                                .zip(loaded.skeleton.bones.iter())
                                .all(|(a, b)| a.name == b.name);
                        if same_skel {
                            new_stacks = prev_stacks;
                        } else if !prev_stacks.is_empty() {
                            let mapping = auto_map_skeletons(&old_m.skeleton, &loaded.skeleton);
                            if !mapping.is_empty() {
                                for mut st in prev_stacks {
                                    st.bake_to_base(&old_m.skeleton);
                                    let retargeted = retarget_clip(
                                        &old_m.skeleton,
                                        &st.base,
                                        &loaded.skeleton,
                                        &mapping,
                                        &self.production_ui.retarget_cfg,
                                    );
                                    new_stacks.push(LayerStack::from_base(retargeted));
                                }
                                self.production_ui.last_mapping = mapping;
                            }
                        }
                    }

                    self.renderer.upload_model(&rs.device, &rs.queue, &loaded);
                    self.bone_hulls = loaded.compute_bone_local_hulls();
                    let name = loaded.name.clone();
                    self.model = Some(loaded);
                    // Saving must point at the preset's mesh, not the model that was open before.
                    self.model_path = Some(self.preset_drawer.store.mesh_glb_path(&id));
                    self.bone_edits.clear();
                    self.bone_remove_confirm = None;
                    self.rig_ui.reset_for_new_model();
                    self.stacks = new_stacks;
                    self.active_stack = prev_active
                        .filter(|&i| i < self.stacks.len())
                        .or_else(|| (!self.stacks.is_empty()).then_some(0));
                    self.playing = false;
                    self.play_time = 0.0;
                    self.select_single_bone(None);
                    self.selected_keys.clear();
                    self.init_model_helpers();
                    // As when a rig is applied: each prop stays on the bone of the same name.
                    let fallback = self.new_prop_socket();
                    let model = self.model.as_ref();
                    for prop in &mut self.attached_props {
                        prop.socket_bone = old_bones
                            .get(prop.socket_bone)
                            .and_then(|name| model?.skeleton.find_bone_by_name(name))
                            .unwrap_or(fallback);
                    }
                    self.side_seen = None;
                    if let Some(dur) = self.current_stack().map(|s| s.duration()) {
                        self.work_start = 0.0;
                        self.work_end = dur;
                        self.tl_view_start = 0.0;
                        self.tl_view_end = dur.max(0.2);
                    }
                    self.sync_working_pose();
                    self.frame_model();
                    self.status_msg = format!(
                        "캐릭터 메시 프리셋 적용: {} (클립 {}개 유지)",
                        name,
                        self.stacks.len()
                    );
                }
            }
            PresetDrawerAction::ApplyAnim { id, stitch_at_time } => {
                let Some(skel) = self.model.as_ref().map(|m| m.skeleton.clone()) else {
                    self.status_msg = "먼저 캐릭터 모델을 불러오세요.".to_string();
                    return;
                };
                let payload = match self.preset_drawer.store.load_anim_preset(&id) {
                    Ok(p) => p,
                    Err(e) => {
                        self.status_msg = format!("애니메이션 프리셋 로드 실패: {e}");
                        return;
                    }
                };
                let same_skel = payload.source_skeleton.bones.len() == skel.bones.len()
                    && payload
                        .source_skeleton
                        .bones
                        .iter()
                        .zip(skel.bones.iter())
                        .all(|(a, b)| a.name == b.name);
                let clip = if same_skel {
                    payload.clip
                } else {
                    let mapping = auto_map_skeletons(&payload.source_skeleton, &skel);
                    if mapping.is_empty() {
                        self.status_msg =
                            "프리셋 스켈레톤과 현재 캐릭터 본이 매핑되지 않습니다.".to_string();
                        return;
                    }
                    let c = retarget_clip(
                        &payload.source_skeleton,
                        &payload.clip,
                        &skel,
                        &mapping,
                        &RetargetConfig::default(),
                    );
                    self.production_ui.last_mapping = mapping;
                    c
                };

                if stitch_at_time.is_some() && self.current_stack().is_some() {
                    self.record_history("프리셋 이어 붙이기");
                    let mut cur = self.current_stack().unwrap().clone();
                    let interpolation = cur.base.interpolation;
                    cur.bake_to_base(&skel);
                    let cf = self.production_ui.crossfade_cfg.crossfade_sec;
                    cut_clip_for_stitch(&mut cur.base, stitch_at_time, cf);
                    let mut stitched = stitch_clips_crossfade(
                        &skel,
                        &cur.base,
                        &clip,
                        &self.production_ui.crossfade_cfg,
                    );
                    stitched.interpolation = interpolation;
                    let dur = stitched.duration;
                    // What came after the drop point is cut away, and its markers with it.
                    let mut markers = cur.markers;
                    markers.retain(|m| m.time <= cur.base.duration + KEY_EPS);
                    if let Some(st) = self.current_stack_mut() {
                        *st = LayerStack::from_base(stitched);
                        st.markers = markers;
                    }
                    self.reset_clip_view();
                    self.sync_working_pose();
                    self.status_msg = format!(
                        "애니메이션 프리셋 이어붙이기 완료: {} (총 {:.2}s)",
                        payload.name, dur
                    );
                } else {
                    self.add_clips("애니메이션 프리셋", vec![LayerStack::from_base(clip)]);
                    self.status_msg = format!(
                        "애니메이션 프리셋 적용 완료: {}{}",
                        payload.name,
                        if same_skel { "" } else { " (자동 리타게팅)" }
                    );
                }
            }
        }
    }

    fn handle_physics_ui_action(&mut self, action: PhysicsUiAction) {
        match action {
            PhysicsUiAction::RegenColliders => {
                if let Some(model) = &self.model {
                    self.physics_ui.colliders =
                        auto_generate_colliders(&model.skeleton, &model.bone_local_skin());
                    self.status_msg = format!(
                        "충돌 캡슐 {}개 자동 재생성 완료",
                        self.physics_ui.colliders.len()
                    );
                }
            }
            PhysicsUiAction::SelectBone(bi) => self.select_single_bone(Some(bi)),
            PhysicsUiAction::SelectSubtree => {
                if let Some(model) = &self.model {
                    let bones = self.collect_selected_subtrees(&model.skeleton);
                    self.set_selected_bones(bones, None);
                }
            }
            PhysicsUiAction::Bake(mode) => {
                let Some(skel) = self.model.as_ref().map(|m| m.skeleton.clone()) else {
                    self.status_msg = "먼저 캐릭터 모델을 불러오세요.".to_string();
                    return;
                };
                let Some(stack_idx) = self.active_stack.filter(|&i| i < self.stacks.len()) else {
                    self.status_msg = "활성 애니메이션 클립이 없습니다.".to_string();
                    return;
                };
                let sel = self.effective_selected_bones();
                let hit_bone = self.render_opts.selected_bone.or_else(|| sel.first().copied());
                let range = self.physics_ui.range.clone();
                let colliders = self.physics_ui.colliders.clone();
                let ik_limits = self.kinematics.apply_limits;

                self.record_history("물리 굳히기");
                let res = {
                    let st = &mut self.stacks[stack_idx];
                    match mode {
                        PhysicsToolMode::SpringChain => bake_spring_chains_to_layer(
                            &skel,
                            st,
                            &sel,
                            &self.physics_ui.spring_cfg,
                            &colliders,
                            &range,
                        ),
                        PhysicsToolMode::BallisticImpact => bake_ballistic_impact_to_layer(
                            &skel,
                            st,
                            &self.physics_ui.ballistic_cfg,
                            range.start_time,
                            range.end_time,
                            range.blend_sec,
                            ik_limits,
                        ),
                        PhysicsToolMode::Ragdoll => bake_partial_ragdoll_to_layer(
                            &skel,
                            st,
                            &sel,
                            hit_bone,
                            &self.physics_ui.ragdoll_cfg,
                            &colliders,
                            &range,
                        ),
                        PhysicsToolMode::SelfCollision => bake_self_collision_to_layer(
                            &skel,
                            st,
                            &sel,
                            &colliders,
                            &self.physics_ui.self_col_cfg,
                            &range,
                        ),
                        PhysicsToolMode::WeaponInertia => bake_weapon_inertia_to_layer(
                            &skel,
                            st,
                            &sel,
                            &self.physics_ui.weapon_cfg,
                            &range,
                        ),
                    }
                };
                match res {
                    Ok((layer_idx, frames)) => {
                        self.physics_ui.spring_live.reset();
                        // Left on, the preview would run the physics again on top of its own result.
                        self.physics_ui.live_preview = false;
                        self.sync_working_pose();
                        self.status_msg = format!(
                            "물리 베이크 완료: 레이어 #{layer_idx} ({frames}프레임). 다른 본을 고치려면 레이어 탭에서 바탕을 고르세요."
                        );
                    }
                    Err(e) => {
                        self.drop_last_record();
                        self.status_msg = format!("물리 베이크 실패: {e}");
                    }
                }
            }
        }
    }

    fn handle_production_ui_action(
        &mut self,
        action: ProductionUiAction,
        render_state: Option<&egui_wgpu::RenderState>,
    ) {
        match action {
            ProductionUiAction::LoadAndRetargetExternal => {
                let Some(skel) = self.model.as_ref().map(|m| m.skeleton.clone()) else {
                    self.status_msg = "먼저 타겟 캐릭터 모델을 불러오세요.".to_string();
                    return;
                };
                if let Some(path) = rfd::FileDialog::new()
                    .add_filter("3D Animation", &["fbx", "glb", "gltf"])
                    .pick_file()
                {
                    match load_and_retarget_clips(&path, &skel, &self.production_ui.retarget_cfg) {
                        Ok((clips, mapping, warning)) => {
                            let count = clips.len();
                            let mapped = mapping.len();
                            self.production_ui.last_mapping = mapping;
                            self.add_clips("리타게팅", clips.into_iter().map(LayerStack::from_base).collect());
                            self.status_msg =
                                warning.unwrap_or(format!("리타게팅 완료: 클립 {count}개 추가 ({mapped}개 본 매핑)"));
                        }
                        Err(e) => {
                            self.status_msg = format!("리타게팅 실패: {e}");
                        }
                    }
                }
            }
            ProductionUiAction::AttachBuiltinProp(kind) => {
                let Some(rs) = render_state else {
                    return;
                };
                let mut prop = create_builtin_weapon_prop(kind, self.new_prop_socket());
                if let Some(grip) = self.model.as_ref().and_then(|m| anim_core::motion_ops::fist_grip(&m.skeleton, prop.socket_bone, kind)) {
                    prop.local_offset = grip;
                }
                self.add_prop(prop, rs);
            }
            ProductionUiAction::LoadExternalProp => {
                let Some(rs) = render_state else {
                    return;
                };
                if let Some(path) = rfd::FileDialog::new()
                    .add_filter("3D Prop", &["glb", "gltf", "fbx"])
                    .pick_file()
                {
                    match load_model(&path) {
                        Ok(prop_model) => {
                            let prop = attach_model_as_prop(
                                prop_model,
                                PropSource::File(path.display().to_string()),
                                self.new_prop_socket(),
                            );
                            self.add_prop(prop, rs);
                        }
                        Err(e) => {
                            self.status_msg = format!("소품 로드 실패: {e}");
                        }
                    }
                }
            }
            ProductionUiAction::RemoveProp(index) => {
                let prop = self.attached_props.remove(index);
                if let Some(rs) = render_state {
                    self.renderer.upload_props(&rs.device, &rs.queue, &self.attached_props);
                }
                self.status_msg = format!("소품을 제거했습니다: {}", prop.name);
            }
            ProductionUiAction::BakeTwoHandGrip => {
                let Some(skel) = self.model.as_ref().map(|m| m.skeleton.clone()) else {
                    return;
                };
                let (Some(primary), Some(secondary)) = (
                    self.production_ui.two_hand_primary,
                    self.production_ui.two_hand_secondary,
                ) else {
                    self.status_msg = "주 손과 보조 손 본을 모두 선택하세요.".to_string();
                    return;
                };
                if self.current_stack().is_none() {
                    self.status_msg = "활성 클립이 없습니다.".to_string();
                    return;
                }
                let grip_offset = self
                    .attached_props
                    .iter()
                    .filter(|p| p.socket_bone == primary)
                    .min_by_key(|p| !p.visible)
                    .map(|p| p.local_offset.to_mat4().transform_point3(p.grip_local_pos));
                let s = self.production_ui.two_hand_start;
                let e = self.production_ui.two_hand_end;
                let b = self.production_ui.two_hand_blend;
                let lim = self.kinematics.apply_limits;
                self.record_history("양손 잡기");
                let st = self.current_stack_mut().unwrap();
                match bake_two_hand_grip_lock(
                    &skel,
                    st,
                    primary,
                    secondary,
                    grip_offset,
                    s,
                    e,
                    b,
                    lim,
                ) {
                    Ok(pin) => {
                        self.sync_working_pose();
                        self.status_msg =
                            pin.warning().unwrap_or_else(|| format!("양손 그립 IK 베이크 완료 ({}프레임)", pin.frames));
                    }
                    Err(err) => {
                        self.drop_last_record();
                        self.status_msg = format!("양손 그립 베이크 실패: {err}");
                    }
                }
            }
            ProductionUiAction::DetectFootPlants => {
                let (Some(model), Some(st)) = (&self.model, self.current_stack()) else {
                    return;
                };
                let skin = model.bone_local_skin();
                let plants = detect_foot_plants(&model.skeleton, st, Some(&skin), &self.production_ui.foot_cfg);
                let count = plants.len();
                self.production_ui.detected_plants = plants;
                self.status_msg = format!("발 접지 구간 {count}건 탐지 완료");
            }
            ProductionUiAction::BakeFootPlants => {
                let Some(skel) = self.model.as_ref().map(|m| m.skeleton.clone()) else {
                    return;
                };
                if self.current_stack().is_none() {
                    return;
                }
                let plants = self.production_ui.detected_plants.clone();
                let blend = self.production_ui.foot_cfg.blend_time;
                let lim = self.kinematics.apply_limits;
                self.record_history("자동 발 붙이기");
                let st = self.current_stack_mut().unwrap();
                match bake_detected_foot_plants(&skel, st, &plants, blend, lim) {
                    Ok(pin) => {
                        self.sync_working_pose();
                        self.status_msg =
                            pin.warning().unwrap_or_else(|| format!("자동 발 고정 베이크 완료 ({}프레임)", pin.frames));
                    }
                    Err(err) => {
                        self.drop_last_record();
                        self.status_msg = format!("자동 발 고정 실패: {err}");
                    }
                }
            }
            ProductionUiAction::StitchClips { a, b } => {
                let Some(skel) = self.model.as_ref().map(|m| m.skeleton.clone()) else {
                    return;
                };
                let (Some(mut sa), Some(mut sb)) =
                    (self.stacks.get(a).cloned(), self.stacks.get(b).cloned())
                else {
                    self.status_msg = "연결할 클립 인덱스가 유효하지 않습니다.".to_string();
                    return;
                };
                sa.bake_to_base(&skel);
                sb.bake_to_base(&skel);
                let stitched = stitch_clips_crossfade(
                    &skel,
                    &sa.base,
                    &sb.base,
                    &self.production_ui.crossfade_cfg,
                );
                let dur = stitched.duration;
                let name = stitched.name.clone();
                self.add_clips("클립 잇기", vec![LayerStack::from_base(stitched)]);
                self.status_msg = format!("클립 연결 완료: {name} ({dur:.2}s)");
            }
        }
    }

    fn apply_floor_to_working_pose(&mut self, edited_bone: Option<usize>) {
        if !self.floor_collision_enabled {
            return;
        }
        let Some(skel) = self.model.as_ref().map(|m| m.skeleton.clone()) else {
            return;
        };
        let skip_limb = edited_bone.is_some_and(|bi| {
            find_pelvis_or_root_bone(&skel) == Some(bi)
                || skel.bones.get(bi).is_some_and(|b| b.parent.is_none())
        });
        let hulls = (!self.bone_hulls.is_empty()).then_some(self.bone_hulls.as_slice());
        let clamped = enforce_floor_collision(
            &skel,
            &self.working_pose,
            hulls,
            self.floor_y,
            self.floor_limb_slide,
            skip_limb,
        );
        self.apply_pose_diff_to_working_and_key(&skel, &clamped);
    }

    /// Shows the whole body as it is posed now, wherever the motion has taken it.
    fn frame_model(&mut self) {
        let (_, skin) = self.current_pose_matrices();
        if let Some(m) = &self.model {
            let (min, max) = m.compute_posed_bounds(&skin);
            self.camera.frame_bounds(min, max);
        }
    }

    fn focus_selected_bone(&mut self) {
        let Some(model) = &self.model else {
            return;
        };
        let size = char_scale(&model.skeleton);
        let sel = self.effective_selected_bones();
        if sel.is_empty() {
            return;
        }
        let (world_mats, _) = self.current_pose_matrices();
        if sel.len() == 1 {
            let bi = sel[0];
            let Some(wm) = world_mats.get(bi) else {
                return;
            };
            let bone_pos = wm.transform_point3(Vec3::ZERO);
            let bone_len = model
                .skeleton
                .bones
                .iter()
                .enumerate()
                .find(|(_, b)| b.parent == Some(bi))
                .and_then(|(ci, _)| world_mats.get(ci))
                .map(|cm| (cm.transform_point3(Vec3::ZERO) - bone_pos).length())
                .unwrap_or(0.2 * size);
            self.camera.focus_point(bone_pos, Some((bone_len * 5.5).clamp(0.45 * size, 1.8 * size)));
            if let Some(b) = model.skeleton.bones.get(bi) {
                self.status_msg = format!("본 포커스: {}", b.name);
            }
        } else {
            let mut bmin = Vec3::splat(f32::INFINITY);
            let mut bmax = Vec3::splat(f32::NEG_INFINITY);
            let mut count = 0_usize;
            for bi in &sel {
                if let Some(wm) = world_mats.get(*bi) {
                    let p = wm.transform_point3(Vec3::ZERO);
                    bmin = bmin.min(p);
                    bmax = bmax.max(p);
                    count += 1;
                }
            }
            if count > 0 && bmin.is_finite() && bmax.is_finite() {
                let center = (bmin + bmax) * 0.5;
                self.camera.focus_point(center, Some(((bmax - bmin).length() * 1.8).max(0.5 * size)));
                self.status_msg = format!("선택 본 {}개 포커스", count);
            }
        }
    }

    /// Playback also passes between frames, where a key would show on neither one: stopping goes to the nearest frame.
    fn stop_playing(&mut self) {
        if std::mem::take(&mut self.playing) {
            let end = self.current_stack().map_or(0.0, |s| s.duration());
            self.play_time = self.snap_time_if_enabled(self.play_time, false).min(end);
            self.sync_working_pose();
        }
    }

    fn step_frame(&mut self, delta_frames: i32) {
        let Some(st) = self.current_stack() else {
            return;
        };
        let dur = st.duration();
        let fps = st.fps().max(1.0) as f64;
        self.playing = false;
        self.play_time = step_time(self.play_time, fps, delta_frames, self.timeline_snap_frames).clamp(0.0, dur);
        self.sync_working_pose();
    }

    fn cycle_clip(&mut self, delta: isize) {
        let len = self.stacks.len();
        if len == 0 {
            self.status_msg = "전환할 애니메이션 클립이 없습니다.".to_string();
            return;
        }
        self.abandon_clip_edits(self.active_stack);
        let next = match self.active_stack {
            Some(cur) => (cur as isize + delta).rem_euclid(len as isize) as usize,
            None => {
                if delta >= 0 {
                    0
                } else {
                    len - 1
                }
            }
        };
        self.active_stack = Some(next);
        self.play_time = 0.0;
        self.selected_keys.clear();
        self.work_start = 0.0;
        self.work_end = self.stacks[next].duration();
        self.tl_view_start = 0.0;
        self.tl_view_end = self.work_end.max(0.2);
        self.sync_working_pose();
        self.status_msg = format!("클립 [{}/{}]: {}", next + 1, len, self.stacks[next].base.name);
    }

    fn select_parent_bone(&mut self) {
        let (Some(model), Some(bi)) = (&self.model, self.render_opts.selected_bone) else {
            return;
        };
        if let Some(p) = model.skeleton.bones.get(bi).and_then(|b| b.parent) {
            self.select_single_bone(Some(p));
        }
    }

    fn select_child_bone(&mut self) {
        let (Some(model), Some(bi)) = (&self.model, self.render_opts.selected_bone) else {
            return;
        };
        if let Some(c) = model.skeleton.bones.iter().position(|b| b.parent == Some(bi)) {
            self.select_single_bone(Some(c));
        }
    }

    fn select_mirror_bone(&mut self) {
        let Some(skel) = self.model.as_ref().map(|m| m.skeleton.clone()) else {
            return;
        };
        if self.render_opts.selected_bones.len() > 1 && !self.all_bones_selected {
            let mut mirrored = Vec::new();
            let mut any_mirrored = false;
            for &bi in &self.render_opts.selected_bones {
                let target = if let Some(m) = find_mirror_bone(&skel, bi) {
                    any_mirrored = true;
                    m
                } else {
                    bi
                };
                if !mirrored.contains(&target) {
                    mirrored.push(target);
                }
            }
            if any_mirrored {
                let new_active = self
                    .render_opts
                    .selected_bone
                    .map(|bi| find_mirror_bone(&skel, bi).unwrap_or(bi));
                let n = mirrored.len();
                self.set_selected_bones(mirrored, new_active);
                self.status_msg = format!("대칭 본 {n}개 선택 전환");
            } else {
                self.status_msg = "좌우 대칭 본을 찾지 못했습니다.".to_string();
            }
            return;
        }
        let Some(bi) = self.render_opts.selected_bone else {
            return;
        };
        if let Some(mir) = find_mirror_bone(&skel, bi) {
            self.select_single_bone(Some(mir));
            self.status_msg = format!("대칭 본 선택: {}", skel.bones[mir].name);
        } else {
            self.status_msg = "좌우 대칭 본을 찾지 못했습니다.".to_string();
        }
    }

    fn reset_transform_channels(&mut self, reset_t: bool, reset_r: bool, reset_s: bool, all_bones: bool) {
        let Some(skel) = self.model.as_ref().map(|m| m.skeleton.clone()) else {
            return;
        };
        let targets: Vec<usize> = if all_bones || !self.has_any_bone_selected() {
            (0..skel.bones.len()).collect()
        } else {
            let mut picked = self.effective_selected_bones();
            if self.symmetry {
                picked.extend(picked.clone().into_iter().filter_map(|b| find_mirror_bone(&skel, b)));
                picked.sort_unstable();
                picked.dedup();
            }
            picked
        };
        if targets.is_empty() {
            return;
        }
        self.stop_playing();
        self.ensure_active_stack();
        self.record_history("기본 자세로");
        for bi in &targets {
            if let (Some(slot), Some(bone)) = (self.working_pose.get_mut(*bi), skel.bones.get(*bi)) {
                if reset_t {
                    slot.translation = bone.rest_local.translation;
                }
                if reset_r {
                    slot.rotation = bone.rest_local.rotation;
                }
                if reset_s {
                    slot.scale = bone.rest_local.scale;
                }
                let tf = *slot;
                if self.auto_key {
                    self.key_bone_at_current_time(*bi, tf);
                }
            }
        }
        if self.auto_key {
            self.sync_working_pose();
        }
        let what = match (reset_t, reset_r, reset_s) {
            (true, true, true) => "전체 TRS",
            (true, false, false) => "위치(T)",
            (false, true, false) => "회전(R)",
            (false, false, true) => "크기(S)",
            _ => "트랜스폼",
        };
        let scope = if targets.len() == 1 {
            skel.bones[targets[0]].name.clone()
        } else if targets.len() == skel.bones.len() {
            format!("전신 {}개 본", targets.len())
        } else {
            format!("선택 {}개 본", targets.len())
        };
        self.status_msg = format!("{scope} {what} 초기화 완료");
    }

    fn key_all_bones_at_current_time(&mut self) {
        let Some(n_bones) = self.model.as_ref().map(|m| m.skeleton.bones.len()) else {
            return;
        };
        if self.working_pose.len() < n_bones {
            return;
        }
        self.stop_playing();
        self.ensure_active_stack();
        self.record_history("전체 본에 키");
        let pose = self.working_pose.clone();
        for (bi, &tf) in pose.iter().enumerate().take(n_bones) {
            self.key_bone_at_current_time(bi, tf);
        }
        self.sync_working_pose();
        self.status_msg = format!("전신 키 추가 ({n_bones}개 본 @ {:.2}s)", self.play_time);
    }

    fn delete_keys_at_current_time(&mut self, all_bones: bool) {
        if self.active_stack.is_none() {
            return;
        }
        let t = self.play_time;
        if all_bones {
            let Some(n_bones) = self.model.as_ref().map(|m| m.skeleton.bones.len()) else {
                return;
            };
            self.record_history("이 시간의 키 모두 지우기");
            let mut removed = 0;
            if let Some(st) = self.current_stack_mut() {
                let clip = st.active_clip_mut();
                for bi in 0..n_bones {
                    if clip.remove_bone_key(bi, t, KEY_EPS) {
                        removed += 1;
                    }
                }
            }
            self.sync_working_pose();
            self.status_msg = format!("{t:.2}s 전신 키 {removed}개 삭제");
        } else {
            let sel = self.effective_selected_bones();
            if sel.is_empty() {
                self.status_msg = "키를 지울 본이나 키를 먼저 선택하세요.".to_string();
                return;
            }
            self.record_history("키 지우기");
            let mut removed = 0;
            if let Some(st) = self.current_stack_mut() {
                let clip = st.active_clip_mut();
                for bi in &sel {
                    if clip.remove_bone_key(*bi, t, KEY_EPS) {
                        removed += 1;
                    }
                }
            }
            self.sync_working_pose();
            if removed > 0 {
                self.status_msg = if sel.len() == 1 {
                    format!("선택 본 키 삭제 ({t:.2}s)")
                } else {
                    format!("선택 본 키 {removed}개 삭제 ({t:.2}s)")
                };
            } else {
                self.status_msg = format!("지울 키가 이 시간에 없습니다 ({t:.2}s)");
            }
        }
    }

    fn has_any_bone_selected(&self) -> bool {
        self.all_bones_selected
            || self.render_opts.selected_bone.is_some()
            || !self.render_opts.selected_bones.is_empty()
    }

    fn is_bone_selected(&self, bi: usize) -> bool {
        self.all_bones_selected
            || self.render_opts.selected_bone == Some(bi)
            || self.render_opts.selected_bones.contains(&bi)
    }

    fn effective_selected_bones(&self) -> Vec<usize> {
        let Some(n) = self.model.as_ref().map(|m| m.skeleton.bones.len()) else {
            return Vec::new();
        };
        if self.all_bones_selected {
            return (0..n).collect();
        }
        if !self.render_opts.selected_bones.is_empty() {
            return self
                .render_opts
                .selected_bones
                .iter()
                .copied()
                .filter(|&b| b < n)
                .collect();
        }
        self.render_opts
            .selected_bone
            .filter(|&b| b < n)
            .into_iter()
            .collect()
    }

    fn gizmo_target_bones(&self) -> Vec<usize> {
        if self.all_bones_selected {
            self.effective_gizmo_bone().into_iter().collect()
        } else {
            self.effective_selected_bones()
        }
    }

    fn effective_gizmo_bone(&self) -> Option<usize> {
        if self.all_bones_selected {
            self.model
                .as_ref()
                .and_then(|m| find_pelvis_or_root_bone(&m.skeleton))
        } else {
            self.render_opts
                .selected_bone
                .or_else(|| self.render_opts.selected_bones.last().copied())
        }
    }

    fn select_all_bones(&mut self, enable: bool) {
        if enable && self.model.is_none() {
            return;
        }
        self.all_bones_selected = enable;
        self.render_opts.all_bones_selected = enable;
        self.render_opts.selected_bone = None;
        self.render_opts.selected_bones.clear();
        if enable {
            let count = self.model.as_ref().map(|m| m.skeleton.bones.len()).unwrap_or(0);
            self.status_msg = format!("전체 본 선택 ({count}개 본) — 뷰포트: 루트/골반 기준 전체 이동, 타임라인: 전체 본 키 편집");
        } else {
            self.status_msg = "본 선택 해제".to_string();
        }
    }

    fn set_selected_bones(&mut self, bones: Vec<usize>, preferred_active: Option<usize>) {
        self.all_bones_selected = false;
        self.render_opts.all_bones_selected = false;
        let max_len = self.model.as_ref().map(|m| m.skeleton.bones.len()).unwrap_or(usize::MAX);
        let mut dedup = Vec::new();
        for b in bones {
            if b < max_len && !dedup.contains(&b) {
                dedup.push(b);
            }
        }
        if dedup.is_empty() {
            self.render_opts.selected_bones.clear();
            self.render_opts.selected_bone = None;
        } else {
            let active = preferred_active
                .filter(|b| dedup.contains(b))
                .or_else(|| self.render_opts.selected_bone.filter(|b| dedup.contains(b)))
                .or_else(|| dedup.last().copied());
            self.render_opts.selected_bones = dedup;
            self.render_opts.selected_bone = active;
        }
    }

    fn select_single_bone(&mut self, bone: Option<usize>) {
        self.set_selected_bones(bone.into_iter().collect(), bone);
        self.last_outliner_bone = bone;
    }

    fn toggle_bone_selection(&mut self, bi: usize) {
        if self.all_bones_selected {
            let n = self.model.as_ref().map(|m| m.skeleton.bones.len()).unwrap_or(0);
            let remaining: Vec<usize> = (0..n).filter(|&i| i != bi).collect();
            self.set_selected_bones(remaining, None);
            self.last_outliner_bone = Some(bi);
            return;
        }
        let mut next = self.render_opts.selected_bones.clone();
        if let Some(pos) = next.iter().position(|&b| b == bi) {
            next.remove(pos);
            self.set_selected_bones(next, None);
        } else {
            next.push(bi);
            self.set_selected_bones(next, Some(bi));
        }
        self.last_outliner_bone = Some(bi);
    }

    fn add_bones_to_selection(&mut self, add: &[usize], preferred_active: Option<usize>) {
        if self.all_bones_selected {
            return;
        }
        let mut next = self.render_opts.selected_bones.clone();
        for &b in add {
            if !next.contains(&b) {
                next.push(b);
            }
        }
        self.set_selected_bones(next, preferred_active);
    }

    fn remove_bones_from_selection(&mut self, rem: &[usize]) {
        if rem.is_empty() {
            return;
        }
        let mut next = self.effective_selected_bones();
        next.retain(|b| !rem.contains(b));
        self.set_selected_bones(next, None);
    }

    fn key_selected_bones_at_current_time(&mut self) {
        if self.all_bones_selected {
            self.key_all_bones_at_current_time();
            return;
        }
        let sel = self.effective_selected_bones();
        if sel.is_empty() {
            return;
        }
        self.stop_playing();
        self.ensure_active_stack();
        self.record_history(if sel.len() == 1 { "본에 키" } else { "선택한 본에 키" });
        let pose = self.working_pose.clone();
        for &bi in &sel {
            if let Some(&tf) = pose.get(bi) {
                self.key_bone_at_current_time(bi, tf);
            }
        }
        self.sync_working_pose();
        self.status_msg = if sel.len() == 1 {
            format!("키 추가 ({:.2}s)", self.play_time)
        } else {
            format!("선택 본 {}개 키 추가 ({:.2}s)", sel.len(), self.play_time)
        };
    }

    fn collect_selected_subtrees(&self, skel: &anim_core::Skeleton) -> Vec<usize> {
        let mut out = Vec::new();
        for bi in self.effective_selected_bones() {
            for b in collect_subtree_bones(skel, bi) {
                if !out.contains(&b) {
                    out.push(b);
                }
            }
        }
        out
    }

    fn has_key_selected(&self, bi: usize, t: f64) -> bool {
        self.selected_keys
            .iter()
            .any(|&(b, kt)| b == bi && (kt - t).abs() <= KEY_EPS)
    }

    fn selected_key_time_bounds(&self) -> Option<(f64, f64)> {
        if self.selected_keys.len() < 2 {
            return None;
        }
        let mut mn = f64::INFINITY;
        let mut mx = f64::NEG_INFINITY;
        for &(_, kt) in &self.selected_keys {
            mn = mn.min(kt);
            mx = mx.max(kt);
        }
        if mx.is_finite() && mn.is_finite() && mx - mn > KEY_EPS * 2.0 {
            Some((mn, mx))
        } else {
            None
        }
    }

    fn has_keys_before_on_selected_bones(&self, t_min: f64) -> bool {
        let Some(st) = self.current_stack() else {
            return false;
        };
        let bones: std::collections::BTreeSet<usize> =
            self.selected_keys.iter().map(|&(b, _)| b).collect();
        st.active_clip().tracks.iter().any(|tr| {
            bones.contains(&tr.bone_index)
                && tr.key_times().into_iter().any(|kt| kt < t_min - KEY_EPS)
        })
    }

    fn sync_layer_durations_on_stack(st: &mut LayerStack) {
        if st.active_layer.is_none() {
            let base_dur = st.base.duration;
            for l in &mut st.layers {
                let l_max = l.clip.all_key_times().last().copied().unwrap_or(0.0);
                l.clip.duration = base_dur.max(l_max);
            }
        }
    }

    fn expand_selection_to_all_bones_in_range(&mut self, t_min: f64, t_max: f64) {
        let Some(st) = self.current_stack() else {
            return;
        };
        let mut picked = Vec::new();
        for tr in &st.active_clip().tracks {
            for kt in tr.key_times() {
                if kt >= t_min - KEY_EPS && kt <= t_max + KEY_EPS {
                    picked.push((tr.bone_index, kt));
                }
            }
        }
        if !picked.is_empty() {
            let n = picked.len();
            self.selected_keys = picked;
            self.status_msg = format!("전체 본 구간 키 {n}개로 확장됨 (양끝 ◀/▶ 핸들 드래그 또는 S 키로 늘리기/줄이기)");
        }
    }

    fn apply_quick_stretch_selected(&mut self, factor: f64) {
        let Some((orig_min, orig_max)) = self.selected_key_time_bounds() else {
            return;
        };
        let Some(idx) = self.active_stack else {
            return;
        };
        let Some(base) = self.stacks.get(idx).cloned() else {
            return;
        };
        let fps = base.fps().max(1.0) as f64;
        let orig_span = (orig_max - orig_min).max(1e-4);
        let orig_frames = (orig_span * fps).round().max(1.0) as i64;
        let min_span = if self.timeline_snap_frames {
            1.0 / fps
        } else {
            (1.0 / fps).min(0.02)
        };
        let new_span = if self.timeline_snap_frames {
            let mut target_f = (orig_span * factor * fps).round() as i64;
            if factor < 1.0 && orig_frames > 1 {
                target_f = target_f.min(orig_frames - 1).max(1);
            } else if factor > 1.0 {
                target_f = target_f.max(orig_frames + 1);
            } else {
                target_f = target_f.max(1);
            }
            target_f as f64 / fps
        } else {
            (orig_span * factor).max(min_span)
        };
        let new_end = orig_min + new_span;
        let snap_fps = self.timeline_snap_frames.then_some(fps as f32);
        let ripple = self.timeline_ripple_scale;
        let old_dur = base.duration();

        let mut next_stack = base.clone();
        let updated = next_stack.active_clip_mut().stretch_key_region(
            &self.selected_keys,
            orig_min,
            new_end,
            ripple,
            snap_fps,
            KEY_EPS,
        );
        Self::sync_layer_durations_on_stack(&mut next_stack);
        let new_dur = next_stack.duration();

        self.record_clip("키 간격 바꾸기", base);
        self.stacks[idx] = next_stack;
        self.selected_keys = updated;

        if self.play_time >= orig_min - KEY_EPS && self.play_time <= orig_max + KEY_EPS {
            let u = ((self.play_time - orig_min) / orig_span).clamp(0.0, 1.0);
            self.play_time = (orig_min + u * new_span).clamp(0.0, new_dur);
        } else if ripple && self.play_time > orig_max + KEY_EPS {
            self.play_time = (self.play_time + (new_end - orig_max)).clamp(0.0, new_dur);
        } else {
            self.play_time = self.play_time.clamp(0.0, new_dur);
        }
        if (self.work_end - old_dur).abs() < 1e-3 {
            self.work_end = new_dur;
        } else {
            self.work_end = self.work_end.min(new_dur);
        }
        if new_end > self.tl_view_end {
            self.tl_view_end = new_end + 0.1;
        }
        self.sync_working_pose();

        let new_frames = (new_span * fps).round().max(1.0) as i64;
        let ratio = new_span / orig_span;
        let diff_f = new_frames - orig_frames;
        self.status_msg = format!(
            "구간 길이 변경: {orig_frames}F → {new_frames}F ({ratio:.2}x, {diff_f:+}F)"
        );
    }

    fn reset_timeline_view(&mut self) {
        let dur = self.current_stack().map(|s| s.duration()).unwrap_or(2.0).max(0.2);
        self.tl_view_start = 0.0;
        self.tl_view_end = dur;
    }

    /// After the active clip was replaced or switched: key selection and ranges of the old one go.
    fn reset_clip_view(&mut self) {
        self.selected_keys.clear();
        let dur = self.current_stack().map(|s| s.duration()).unwrap_or(2.0);
        self.work_start = 0.0;
        self.work_end = dur;
        self.reset_timeline_view();
    }

    /// Call before the active clip changes. A half-done timeline key move/scale and a gizmo drag
    /// both hold a copy of the clip they started on and would write it into whatever clip is
    /// active next; this puts that copy back into `idx` (the clip they belong to) and stops them.
    fn abandon_clip_edits(&mut self, idx: Option<usize>) {
        let restore = |stacks: &mut Vec<LayerStack>, snap: LayerStack| {
            if let Some(slot) = idx.and_then(|i| stacks.get_mut(i)) {
                *slot = snap;
            }
        };
        match self.timeline_key_action.take() {
            Some(TimelineKeyAction::Move { base_stack, .. })
            | Some(TimelineKeyAction::Scale { base_stack, .. }) => restore(&mut self.stacks, base_stack),
            None => {}
        }
        if let Some(snap) = self.gizmo_drag_snapshot.take() {
            restore(&mut self.stacks, snap);
        }
        self.gizmo.active_drag = None;
        self.ik_drag_start_pose = None;
        self.gizmo_drag_start_world = None;
    }

    /// Bone indices kept outside the clips, which mean nothing once the skeleton is another one.
    fn reset_bone_indexed_state(&mut self) {
        self.kinematics.bone_overrides.clear();
        self.kinematics.pinned.clear();
        self.pose_clipboard = None;
        self.production_ui.last_mapping.clear();
        self.render_opts.ghost_bone_filter = None;
        // Both name bones by index, so they mean other bones on a different model.
        self.physics_ui.self_col_cfg.ignore_pairs.clear();
        self.physics_preview = None;
        self.measured_clip = (None, 0);
        self.loop_report.0.clear();
        self.review.compare = None;
        self.review.intent = None;
        self.review.score = None;
        self.review.read_from.clear();
    }

    fn snap_time_if_enabled(&self, t: f64, alt_bypass: bool) -> f64 {
        let t = t.max(0.0);
        if self.timeline_snap_frames && !alt_bypass {
            let fps = self.current_stack().map(|s| s.fps()).unwrap_or(30.0).max(1.0) as f64;
            (t * fps).round() / fps
        } else {
            t
        }
    }

    fn toggle_select_all_keys_in_clip(&mut self) {
        let Some(st) = self.current_stack() else {
            return;
        };
        let mut all = Vec::new();
        for tr in &st.active_clip().tracks {
            for kt in tr.key_times() {
                all.push((tr.bone_index, kt));
            }
        }
        if !all.is_empty() && self.selected_keys.len() >= all.len() {
            self.selected_keys.clear();
            self.status_msg = "타임라인 키 선택 해제".to_string();
        } else {
            let n = all.len();
            self.selected_keys = all;
            self.status_msg = format!("전체 키 {n}개 선택됨 (드래그로 이동)");
        }
    }

    fn collect_all_bone_keys_at(&self, t: f64) -> Vec<(usize, f64)> {
        let Some(st) = self.current_stack() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for tr in &st.active_clip().tracks {
            if let Some(kt) = tr.key_times().into_iter().find(|&kt| (kt - t).abs() <= KEY_EPS) {
                out.push((tr.bone_index, kt));
            }
        }
        out
    }

    fn delete_selected_keys(&mut self) -> bool {
        if self.selected_keys.is_empty() || self.active_stack.is_none() {
            return false;
        }
        let items = std::mem::take(&mut self.selected_keys);
        self.record_history("선택한 키 지우기");
        let mut removed = 0;
        if let Some(st) = self.current_stack_mut() {
            let clip = st.active_clip_mut();
            for (bi, kt) in items {
                if clip.remove_bone_key(bi, kt, KEY_EPS) {
                    removed += 1;
                }
            }
        }
        self.sync_working_pose();
        self.status_msg = format!("선택된 키 {removed}개 삭제");
        true
    }

    fn handle_dropped_file(&mut self, path: &Path, shift_held: bool, render_state: &egui_wgpu::RenderState) {
        let s = path.to_string_lossy().to_ascii_lowercase();
        if s.ends_with(".json") {
            self.stash_unsaved_work(None);
            self.open_project_file(path, render_state);
            return;
        }
        if self.model.is_some() && shift_held {
            self.open_anim_file(path);
            return;
        }
        if self.model.is_some() {
            if let Ok(peek) = load_model(path) {
                if peek.primitives.is_empty() && !peek.clips.is_empty() {
                    self.open_anim_file(path);
                    return;
                }
            }
        }
        // Dropping a model replaces the open work, as File > Import does.
        self.stash_unsaved_work(None);
        self.open_model_file(path, render_state);
    }

    fn copy_pose_to_clipboard(&mut self, ctx: &egui::Context, subtree_only: bool, exact_multi: bool) {
        let Some(model) = &self.model else {
            return;
        };
        let (bones, label) = if subtree_only {
            let sel = self.effective_selected_bones();
            if sel.len() > 1 && !self.all_bones_selected {
                if exact_multi {
                    let n = sel.len();
                    (sel, format!("선택 {n}개 본"))
                } else {
                    let sub = self.collect_selected_subtrees(&model.skeleton);
                    (sub, format!("선택 {}개 본 하위", sel.len()))
                }
            } else if let Some(bi) = self.render_opts.selected_bone {
                let sub = collect_subtree_bones(&model.skeleton, bi);
                let bname = model.skeleton.bones[bi].name.clone();
                (sub, format!("{bname} 하위"))
            } else {
                ((0..model.skeleton.bones.len()).collect(), "전체 포즈".to_string())
            }
        } else {
            ((0..model.skeleton.bones.len()).collect(), "전체 포즈".to_string())
        };
        let count = bones.len();
        self.pose_clipboard = Some(PoseClipboard {
            full_pose: self.working_pose.clone(),
            bones,
            label: label.clone(),
        });
        // Keep OS clipboard non-empty so egui-winit always emits Event::Paste on Ctrl+V
        ctx.copy_text("AnimStudioPose".to_string());
        self.status_msg = format!("포즈 복사: {label} ({count}개 본)");
    }

    fn paste_pose_from_clipboard(&mut self, mirrored: bool) {
        let (Some(skel), Some(cb)) = (
            self.model.as_ref().map(|m| m.skeleton.clone()),
            self.pose_clipboard.clone(),
        ) else {
            self.status_msg = "복사된 포즈가 없습니다.".to_string();
            return;
        };
        self.stop_playing();
        self.ensure_active_stack();
        self.record_history(if mirrored { "포즈 반전 붙여넣기" } else { "포즈 붙여넣기" });
        let next = paste_copied_pose(&skel, &self.working_pose, &cb.full_pose, &cb.bones, mirrored);
        self.apply_pose_diff_to_working_and_key(&skel, &next);
        self.apply_floor_to_working_pose(None);
        self.status_msg = if mirrored {
            format!("대칭 붙여넣기 완료: {}", cb.label)
        } else {
            format!("붙여넣기 완료: {}", cb.label)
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
        if self.prefs.fence_additive_to_range && self.use_work_range && self.work_end > self.work_start + 1e-3 {
            self.stacks[stack_idx].fence_additive_key(bone_index, t, self.work_start, self.work_end, KEY_EPS);
        }
        self.stacks[stack_idx].set_bone_pose_at(&model.skeleton, t, bone_index, desired_local, KEY_EPS);
    }

    fn record_history(&mut self, label: impl Into<String>) {
        if let Some(stack) = self.current_stack().cloned() {
            self.record_clip(label, stack);
        }
    }

    /// `before` is the active clip as it was before an edit.
    fn record_clip(&mut self, label: impl Into<String>, before: LayerStack) {
        if let Some(at) = self.active_stack {
            self.history.record(label, UndoStep::Clips { at, remove: 1, insert: vec![before], active: Some(at) });
        }
    }

    /// Call before a value of the active clip changes. Records one step per mouse press or typing
    /// run, however many frames the value changes in. Returns whether this starts a new run.
    fn record_run(&mut self, id: impl std::hash::Hash + std::fmt::Debug, label: &str) -> bool {
        let id = egui::Id::unique(id);
        if self.edit_run == Some((id, self.history.revision())) {
            return false;
        }
        self.record_history(label);
        self.edit_run = Some((id, self.history.revision()));
        true
    }

    /// The edit just recorded did nothing, so there is nothing to undo.
    fn drop_last_record(&mut self) {
        let _ = self.history.take(true);
    }

    /// Call before `count` clips are added to the end of the list.
    fn record_added_clips(&mut self, label: &str, count: usize) {
        let (at, active) = (self.stacks.len(), self.active_stack);
        self.history.record(label, UndoStep::Clips { at, remove: count, insert: Vec::new(), active });
    }

    /// Adds clips to the end of the list as one undo step and opens the first of them.
    fn add_clips(&mut self, label: &str, clips: Vec<LayerStack>) {
        self.abandon_clip_edits(self.active_stack);
        self.record_added_clips(label, clips.len());
        self.active_stack = Some(self.stacks.len());
        self.stacks.extend(clips);
        self.playing = false;
        self.play_time = 0.0;
        self.reset_clip_view();
        self.sync_working_pose();
    }

    /// Another model or project is open: the steps of the last one mean nothing in it.
    fn forget_history(&mut self) {
        self.history.clear();
        self.side_seen = None;
    }

    fn side(&self) -> Side {
        let p = &self.physics_ui;
        Side {
            colliders: p.colliders.clone(),
            joint_limits: anim_core::joint_limit_overrides(),
            props: self.saved_props(),
            poses: self.pose_library.clone(),
            rig: (self.rig_ui.draft.clone(), self.rig_ui.chain_mode),
            physics: PhysicsSettings {
                blend_sec: p.range.blend_sec,
                spring: p.spring_cfg.clone(),
                ballistic: p.ballistic_cfg.clone(),
                ragdoll: p.ragdoll_cfg.clone(),
                self_collision: p.self_col_cfg.clone(),
                weapon: p.weapon_cfg.clone(),
            },
        }
    }

    fn set_side(&mut self, side: Side) {
        if side.props != self.saved_props() {
            if let Some(w) = self.set_props(&side.props) {
                self.status_msg = w;
            }
            self.props_upload = true;
        }
        let p = &mut self.physics_ui;
        p.colliders = side.colliders;
        p.range.blend_sec = side.physics.blend_sec;
        p.spring_cfg = side.physics.spring;
        p.ballistic_cfg = side.physics.ballistic;
        p.ragdoll_cfg = side.physics.ragdoll;
        p.self_col_cfg = side.physics.self_collision;
        p.weapon_cfg = side.physics.weapon;
        p.spring_live.reset();
        p.preview_dirty = true;
        anim_core::set_joint_limit_overrides(side.joint_limits);
        self.pose_library = side.poses;
        let rig = &mut self.rig_ui;
        (rig.draft, rig.chain_mode) = side.rig;
        rig.dragging = None;
        let joints = rig.draft.as_ref().map_or(0, |d| d.joints.len());
        rig.selected = rig.selected.filter(|&i| i < joints);
    }

    /// Records a change of `side()` since the last step. One mouse press or typing run is one step.
    fn track_side_edits(&mut self) {
        self.drop_empty_step();
        let now = self.side();
        let Some(seen) = self.side_seen.as_ref() else {
            self.side_seen = Some(now);
            return;
        };
        let Some(label) = seen.changed(&now) else {
            return;
        };
        let seen = self.side_seen.replace(now);
        let id = egui::Id::unique(label);
        if self.edit_run != Some((id, self.history.revision())) {
            self.history.record(label, UndoStep::Side(Box::new(seen.expect("checked above"))));
            self.edit_run = Some((id, self.history.revision()));
        }
    }

    /// An edit that changed nothing (no key there to delete, nothing to fix) leaves no step behind.
    fn drop_empty_step(&mut self) {
        if std::mem::replace(&mut self.history_checked, self.history.revision()) == self.history.revision() {
            return;
        }
        if let Some(UndoStep::Clips { at, remove, insert, .. }) = self.history.last() {
            if self.stacks.get(*at..at + remove).is_some_and(|now| now == insert.as_slice()) {
                self.drop_last_record();
                self.edit_run = None;
            }
        }
    }

    /// Clips at `at` were swapped for others: whatever points at a later clip follows it.
    fn clips_moved(&mut self, at: usize, removed: usize, added: usize) {
        let new_index = |i: usize| match i {
            _ if i < at => Some(i),
            _ if i >= at + removed => Some(i - removed + added),
            _ => (removed == added).then_some(i),
        };
        self.review.compare = self.review.compare.and_then(new_index);
        for i in [&mut self.production_ui.stitch_clip_a, &mut self.production_ui.stitch_clip_b] {
            *i = new_index(*i).unwrap_or(0);
        }
    }

    fn model_state(&self) -> Option<ModelState> {
        let pu = &self.production_ui;
        Some(ModelState {
            model: self.model.clone()?,
            model_path: self.model_path.clone(),
            bone_edits: self.bone_edits.clone(),
            rig_unsaved: self.rig_ui.unsaved,
            stacks: self.stacks.clone(),
            active: self.active_stack,
            bone_modes: self.kinematics.bone_overrides.clone(),
            pinned: self.kinematics.pinned.clone(),
            hands: [pu.prop_socket_bone, pu.two_hand_primary, pu.two_hand_secondary],
            side: self.side(),
        })
    }

    fn set_model_state(&mut self, st: ModelState) {
        self.reset_bone_indexed_state();
        self.bone_hulls = st.model.compute_bone_local_hulls();
        self.model = Some(st.model);
        self.model_upload = true;
        self.model_path = st.model_path;
        self.bone_edits = st.bone_edits;
        self.bone_remove_confirm = None;
        self.rig_ui.unsaved = st.rig_unsaved;
        self.rig_ui.rev += 1;
        self.stacks = st.stacks;
        self.active_stack = st.active;
        self.kinematics.bone_overrides = st.bone_modes;
        self.kinematics.pinned = st.pinned;
        let pu = &mut self.production_ui;
        [pu.prop_socket_bone, pu.two_hand_primary, pu.two_hand_secondary] = st.hands;
        pu.detected_plants.clear();
        self.selected_keys.clear();
        self.select_single_bone(None);
        self.set_side(st.side);
    }

    /// Puts a step in place and returns the one that reverses it.
    fn apply_step(&mut self, step: UndoStep) -> UndoStep {
        match step {
            UndoStep::Clips { at, remove, insert, active } => {
                let (was_active, put) = (self.active_stack, insert.len());
                let at = at.min(self.stacks.len());
                let end = (at + remove).min(self.stacks.len());
                let out: Vec<LayerStack> = self.stacks.splice(at..end, insert).collect();
                self.active_stack = active.filter(|&i| i < self.stacks.len());
                self.clips_moved(at, out.len(), put);
                // Going back shows the clips it brings back, whichever clip is open by then.
                let active = if out.is_empty() { was_active } else { Some(at) };
                UndoStep::Clips { at, remove: put, insert: out, active }
            }
            UndoStep::Side(side) => {
                let now = self.side();
                self.set_side(*side);
                UndoStep::Side(Box::new(now))
            }
            UndoStep::Model(state) => {
                let now = self.model_state().expect("a model step is recorded only with a model open");
                self.set_model_state(*state);
                UndoStep::Model(Box::new(now))
            }
            UndoStep::Weights(mut snap) => {
                if let Some(model) = self.model.as_mut() {
                    for (pi, vi, joints, weights) in &mut snap {
                        let v = &mut model.primitives[*pi].vertices[*vi];
                        std::mem::swap(&mut v.joints, joints);
                        std::mem::swap(&mut v.weights, weights);
                    }
                    self.bone_hulls = model.compute_bone_local_hulls();
                }
                self.rig_ui.needs_upload = true;
                self.rig_ui.unsaved = true;
                self.rig_ui.rev += 1;
                UndoStep::Weights(snap)
            }
        }
    }

    /// Undoes (or redoes) one step and returns its name.
    fn step_history(&mut self, undo: bool) -> Option<String> {
        // First, or a change of this very frame would be lost instead of undone.
        self.track_side_edits();
        self.abandon_clip_edits(self.active_stack);
        let (label, step) = self.history.take(undo)?;
        let (clip, dur) = (self.active_stack, self.current_stack().map(|s| s.duration()));
        self.status_msg = format!("{}: {label}", if undo { "되돌림" } else { "다시 실행" });
        let reverse = self.apply_step(step);
        self.history.put_back(undo, label.clone(), reverse);
        self.side_seen = Some(self.side());
        self.edit_run = None;
        let new_dur = self.current_stack().map(|s| s.duration());
        if self.active_stack != clip {
            self.playing = false;
            self.play_time = 0.0;
            self.reset_clip_view();
        } else if let Some(d) = new_dur.filter(|_| new_dur != dur) {
            self.play_time = self.play_time.min(d);
            if !self.work_range_on() {
                (self.work_start, self.work_end) = (0.0, d);
            }
        }
        let keys = std::mem::take(&mut self.selected_keys);
        if let Some(clip) = self.current_stack().map(|s| s.active_clip()) {
            let kept = keys.into_iter().filter(|&(b, t)| clip.key_kind(b, t, KEY_EPS).is_some()).collect();
            self.selected_keys = kept;
        }
        self.sync_working_pose();
        Some(label)
    }

    fn current_pose_matrices(&self) -> (Vec<Mat4>, Vec<Mat4>) {
        let Some(model) = &self.model else {
            return (Vec::new(), Vec::new());
        };
        if self.working_pose.len() != model.skeleton.bones.len() {
            let rest = model.skeleton.rest_pose();
            return (
                model.skeleton.compute_world_matrices(&rest),
                model.skeleton.compute_skin_matrices(&rest),
            );
        }
        if self.auto_twist || (self.terrain_adapt_live && !self.terrain_blocks.is_empty()) {
            let mut pose = self.working_pose.clone();
            if self.terrain_adapt_live && !self.terrain_blocks.is_empty() {
                adapt_pose_to_terrain(&model.skeleton, &mut pose, &self.terrain_blocks, self.floor_y);
            }
            if self.auto_twist {
                apply_auto_twist_bones(&model.skeleton, &mut pose);
            }
            (
                model.skeleton.compute_world_matrices(&pose),
                model.skeleton.compute_skin_matrices(&pose),
            )
        } else {
            (
                model.skeleton.compute_world_matrices(&self.working_pose),
                model.skeleton.compute_skin_matrices(&self.working_pose),
            )
        }
    }

    /// Moves the playhead to the next or previous key of the selected bones, or of any bone.
    fn jump_to_key(&mut self, forward: bool) {
        let Some(st) = self.current_stack() else {
            return;
        };
        let keys = if !self.all_bones_selected && !self.render_opts.selected_bones.is_empty() {
            let mut merged = Vec::new();
            for &bi in &self.render_opts.selected_bones {
                merged.extend(st.active_clip().bone_key_times(bi));
            }
            merged.sort_by(|a, b| a.total_cmp(b));
            merged
        } else {
            st.active_clip().all_key_times()
        };
        let found = if forward {
            keys.iter().find(|&&kt| kt > self.play_time + KEY_EPS).copied()
        } else {
            keys.iter().rev().find(|&&kt| kt < self.play_time - KEY_EPS).copied()
        };
        if let Some(time) = found {
            self.playing = false;
            self.play_time = time;
            self.sync_working_pose();
        }
    }

    /// What the mouse does where it is now.
    fn mouse_hint(&self, ctx: &egui::Context) -> &'static str {
        if self.timeline_key_action.is_some() {
            return t("키 옮기는 중: 좌클릭·Enter 확정, 우클릭·Esc 취소", "Moving keys: LMB/Enter confirms, RMB/Esc cancels");
        }
        if self.gizmo.is_dragging() {
            return t("끄는 중: 놓으면 확정, 우클릭·Esc 취소", "Dragging: release confirms, RMB/Esc cancels");
        }
        let over_viewport = ctx
            .input(|i| i.pointer.hover_pos())
            .zip(self.last_viewport_rect)
            .is_some_and(|(pos, rect)| rect.contains(pos));
        if self.prefs.show_timeline && self.timeline_hovered && self.bottom_tab == BottomTab::Timeline {
            t(
                "눈금 끌기: 시간 이동 · 키 끌기: 옮기기 · 빈 곳 끌기: 상자 선택 · 휠: 확대 · 우클릭: 메뉴",
                "Drag ruler: scrub · drag key: move · drag empty: box select · wheel: zoom · RMB: menu",
            )
        } else if over_viewport && self.camera_nav_mode == CameraNavMode::Unreal {
            t(
                "클릭: 본 선택 · 끌기: 상자 선택 · 우클릭 끌기: 둘러보기(+WASD) · 휠클릭 끌기: 옮겨 보기 · 우클릭: 메뉴",
                "Click: select bone · drag: box select · RMB drag: look (+WASD) · MMB drag: pan · RMB: menu",
            )
        } else if over_viewport {
            t(
                "클릭: 본 선택 · 끌기: 상자 선택 · 휠클릭 끌기: 돌려 보기 · Shift+휠클릭: 옮겨 보기 · 휠: 확대 · 우클릭: 메뉴",
                "Click: select bone · drag: box select · MMB drag: orbit · Shift+MMB: pan · wheel: zoom · RMB: menu",
            )
        } else {
            ""
        }
    }

    /// The bottom line: what just happened (an error stays, in red, until it is clicked away),
    /// what the mouse does where it is, and the switch that makes every drag write a key.
    fn draw_status_bar(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        // Messages are picked up here, so the many places that set `status_msg` stay as they are.
        if !self.status_msg.is_empty() && self.status_log.last().map(|(_, m)| m.as_str()) != Some(self.status_msg.as_str()) {
            // shortcut: an error is known by its wording, give messages a kind if one slips through.
            let is_err = ["실패", "오류", "못했습니다"].iter().any(|w| self.status_msg.contains(w));
            if is_err {
                self.status_error = Some(self.status_msg.clone());
            }
            self.status_log.push((is_err, self.status_msg.clone()));
            if self.status_log.len() > 50 {
                self.status_log.remove(0);
            }
        }
        let red = egui::Color32::from_rgb(255, 110, 110);
        let hint = self.mouse_hint(ctx);
        egui::Panel::bottom("status_bar").resizable(false).show(ui, |ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.weak(format!("{:.0} FPS", self.fps_smooth));
                if let Some(m) = &self.model {
                    let layer = self
                        .current_stack()
                        .and_then(|s| s.active_layer.and_then(|i| s.layers.get(i)))
                        .map_or(t("바탕", "Base"), |l| l.name.as_str());
                    let selected = if self.all_bones_selected {
                        m.skeleton.bones.len()
                    } else {
                        self.render_opts.selected_bones.len()
                    };
                    ui.weak(format!(
                        "{} · {} {}/{} · {} {layer}",
                        m.name,
                        t("선택한 본", "bones selected"),
                        selected,
                        m.skeleton.bones.len(),
                        t("레이어", "layer"),
                    ));
                } else {
                    ui.weak(t("모델 없음", "No model"));
                }
                ui.separator();
                let (txt, color) = if self.auto_key {
                    (t("● 자동 키 켜짐", "● Auto-Key ON"), egui::Color32::from_rgb(255, 170, 70))
                } else {
                    (t("○ 자동 키 꺼짐", "○ Auto-Key off"), ui.visuals().weak_text_color())
                };
                if ui
                    .add(egui::Button::new(egui::RichText::new(txt).color(color)).frame(false))
                    .on_hover_text("켜져 있으면 본을 움직일 때마다 지금 시간에 키가 찍힙니다. 눌러서 켜고 끕니다.")
                    .clicked()
                {
                    self.auto_key = !self.auto_key;
                }
                ui.separator();
                // What is left of the row, read left to right.
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    if let Some(err) = self.status_error.clone() {
                        if ui
                            .add(egui::Button::new(egui::RichText::new(format!("! {err}  ×")).color(red)).truncate())
                            .on_hover_text(format!("{err}\n\n눌러서 닫을 때까지 남아 있습니다."))
                            .clicked()
                        {
                            self.status_error = None;
                        }
                    }
                    let shown: String = if self.status_error.as_deref() == Some(self.status_msg.as_str()) {
                        t("지난 알림", "History").to_string()
                    } else {
                        self.status_msg.chars().take(70).collect()
                    };
                    ui.menu_button(shown, |ui| {
                        ui.set_max_width(520.0);
                        egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                            // A menu justifies its rows, which spreads the letters of a wrapped message apart.
                            ui.with_layout(egui::Layout::top_down(egui::Align::LEFT), |ui| {
                                for (is_err, msg) in self.status_log.iter().rev() {
                                    if *is_err {
                                        ui.colored_label(red, msg);
                                    } else {
                                        ui.label(msg);
                                    }
                                }
                            });
                        });
                    })
                    .response
                    .on_hover_text("방금 한 일입니다. 누르면 지난 알림을 최근 것부터 봅니다.");
                    ui.add(egui::Label::new(egui::RichText::new(hint).weak()).truncate());
                });
            });
        });
    }

    /// The review tab: the same reading of an attack the MCP tools give, an enemy to judge it
    /// against, notes for the AI, and a second clip to compare with.
    fn draw_review_panel(&mut self, ui: &mut egui::Ui) {
        let (green, orange, red) = (
            egui::Color32::from_rgb(120, 220, 140),
            egui::Color32::from_rgb(255, 170, 70),
            egui::Color32::from_rgb(255, 110, 110),
        );
        let has_clip = self.model.is_some() && self.active_stack.is_some();
        let fps = self.clip_fps();
        ui.heading(t("검수", "Review"));
        ui.small("만든 공격 동작이 뜻대로 읽히는지 봅니다. AI가 MCP로 받는 판정과 같습니다.");

        ui.separator();
        ui.strong(t("적이 서 있는 곳", "Where the Enemy Stands"));
        let r = &mut self.review;
        ui.checkbox(&mut r.target_on, t("적 기둥 보이기", "Show the Enemy Post"))
            .on_hover_text("캐릭터가 시작하는 자리에서 잰 거리와 방향에 사람 크기 기둥을 세웁니다. 켜 두면 아래 판정도 이 자리를 적으로 봅니다. 끄면 무기 끝이 가장 빠른 곳을 적의 자리로 봅니다.");
        ui.horizontal_wrapped(|ui| {
            num_box(ui, t("거리", "Distance"), egui::DragValue::new(&mut r.distance).speed(0.02).range(0.2..=10.0), "m");
            num_box(ui, t("방향", "Angle"), egui::DragValue::new(&mut r.angle).speed(1.0).range(-180.0..=180.0), "°")
                .on_hover_text("0 = 정면, 90 = 오른쪽, 180 = 뒤, -90 = 왼쪽");
        });
        ui.horizontal_wrapped(|ui| {
            ui.label(t("맞힐 높이", "Hit height"));
            num_box(ui, "", egui::DragValue::new(&mut r.height[0]).speed(0.02).range(0.0..=3.0), "m");
            ui.label("~");
            num_box(ui, "", egui::DragValue::new(&mut r.height[1]).speed(0.02).range(0.0..=3.0), "m");
        });
        ui.checkbox(&mut r.trail, t("무기 끝이 지나간 길 보이기", "Show the Weapon's Path"))
            .on_hover_text("눈금 하나가 1프레임이라, 눈금 사이가 넓을수록 빠른 곳입니다. 흐린 쪽이 시작입니다. 무기가 없으면 오른손, 손이 없는 캐릭터는 고른 본(안 골랐으면 머리)의 길을 그립니다. 작업 구간이 켜져 있으면 그 구간만 그립니다.");
        ui.checkbox(&mut r.butt, t("자루 끝으로 치는 동작", "Strikes with the Butt End"))
            .on_hover_text("창 자루나 개머리판으로 치는 동작이면 켜세요. 궤적과 판정이 무기의 반대쪽 끝을 봅니다.");

        ui.separator();
        ui.collapsing(t("전 장르 품질 진단 & 스타일 AI", "All-Genre Quality & Style AI"), |ui| {
            ui.horizontal(|ui| {
                let gcb = egui::ComboBox::from_id_salt("genre_diag_cb")
                    .selected_text(self.genre_kind.label_ko())
                    .width(155.0)
                    .show_ui(ui, |ui| {
                        for g in MotionGenre::ALL {
                            ui.selectable_value(&mut self.genre_kind, g, g.label_ko());
                        }
                    });
                gcb.response.on_hover_text("동작의 장르(이동·대기/연기·피격·사족보행)를 고릅니다.");
                if ui
                    .add_enabled(has_clip, egui::Button::new(t("진단", "Score")).small())
                    .on_hover_text("선택한 장르 기준으로 현재 클립의 바운스·루프·실루엣·무게중심 등을 100점 만점으로 진단합니다.")
                    .on_disabled_hover_text("먼저 모델과 활성 클립을 여세요.")
                    .clicked()
                {
                    if let (Some(m), Some(st)) = (&self.model, self.current_stack()) {
                        self.genre_report = Some(score_motion_genre(&m.skeleton, st, self.genre_kind));
                    }
                }
            });
            if let Some(ref rep) = self.genre_report {
                let col = if rep.total_score >= 75.0 { green } else if rep.total_score >= 55.0 { orange } else { red };
                ui.colored_label(col, format!("종합 점수: {:.0} / 100", rep.total_score));
                for m in &rep.metrics {
                    ui.small(format!("• {} ({:.0}): {}", m.name, m.score, m.note));
                }
            }
            ui.separator();
            ui.strong(t("모션 스타일 트랜스퍼 & 스마트 인비트윈", "Style Transfer & Smart In-Between"));
            ui.add(egui::Slider::new(&mut self.style_cfg.heavy, 0.0..=1.0).text(t("무게감 (Heavy)", "Heavy")))
                .on_hover_text("골반을 낮추고 상체를 묵직하게 숙여 중갑 기사·거대 무기 같은 무게감을 더합니다.");
            ui.add(egui::Slider::new(&mut self.style_cfg.agile, 0.0..=1.0).text(t("날렵함 (Agile)", "Agile")))
                .on_hover_text("자세를 세우고 동작 대비를 키워 민첩하고 날렵한 느낌을 더합니다.");
            ui.add(egui::Slider::new(&mut self.style_cfg.fatigued, 0.0..=1.0).text(t("피로/부상 (Tired)", "Fatigued")))
                .on_hover_text("등과 고개를 숙이고 미세한 흔들림을 넣어 지치거나 부상 입은 연기를 더합니다.");
            ui.add(egui::Slider::new(&mut self.style_cfg.exaggeration, 0.5..=1.7).text(t("과장 (Exag)", "Exaggerate")))
                .on_hover_text("기본 자세 대비 관절 회전 크기를 줄이거나(0.5 절제) 크게 과장(1.7 액션/만화풍)합니다.");
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add_enabled(has_clip, egui::Button::new(t("스타일 레이어 적용", "Apply Style")).small())
                    .on_hover_text("위 슬라이더 설정을 원본을 건드리지 않는 비파괴 StyleTransfer 레이어로 굽습니다.")
                    .on_disabled_hover_text("먼저 모델과 활성 클립을 여세요.")
                    .clicked()
                {
                    if let Some(skel) = self.model.as_ref().map(|m| m.skeleton.clone()) {
                        let cfg = self.style_cfg;
                        self.record_history("스타일 트랜스퍼");
                        let n = self.current_stack_mut().map_or(0, |st| apply_style_transfer_layer(&skel, st, &cfg, KEY_EPS));
                        self.sync_working_pose();
                        self.status_msg = format!("스타일 레이어 적용 완료 (키 {n}개)");
                    }
                }
                if ui
                    .add_enabled(has_clip, egui::Button::new(t("스마트 인비트윈 생성", "Smart In-Between")).small())
                    .on_hover_text("희소한 키포즈 사이에 예비동작·중간 아크·오버슈트 브레이크다운을 자동 생성합니다.")
                    .on_disabled_hover_text("먼저 모델과 활성 클립을 여세요.")
                    .clicked()
                {
                    if let Some(skel) = self.model.as_ref().map(|m| m.skeleton.clone()) {
                        self.record_history("스마트 인비트윈");
                        let n = self.current_stack_mut().map_or(0, |st| generate_smart_inbetweens(&skel, st, 0.10, 0.12, KEY_EPS));
                        self.sync_working_pose();
                        self.status_msg = format!("스마트 인비트윈 완료 (브레이크다운 키 {n}개)");
                    }
                }
            });
        })
        .header_response
        .on_hover_text("이동·대기·피격·사족보행 장르별 자동 품질 채점과 무게감·날렵함·피로 스타일 전이, 스마트 인비트윈 생성 도구입니다.");

        ui.separator();
        ui.strong(t("판정", "Verdict"));
        if ui
            .add_enabled(has_clip, egui::Button::new(t("지금 클립 읽기", "Read This Clip")))
            .on_hover_text("의도(고개가 먼저 적을 찾는지, 준비와 타격의 빠르기, 무게 싣기)와 전문 애니메이션에 견준 점수를 읽습니다. 클립을 고친 뒤에는 다시 누르세요.")
            .on_disabled_hover_text("모델과 활성 클립이 필요합니다.")
            .clicked()
        {
            let end = if self.review.butt { serde_json::json!("butt") } else { serde_json::Value::Null };
            let target = self.review.target_json();
            self.review.intent = Some(self.read_rpc("review_intent", &serde_json::json!({ "target": target, "weapon_end": end })));
            self.review.score = Some(self.read_rpc("score_motion", &serde_json::json!({ "weapon_end": end })));
            self.review.read_from = self.current_stack().map(|s| s.base.name.clone()).unwrap_or_default();
        }
        if !self.review.read_from.is_empty() {
            ui.small(format!("{}: {}", t("읽은 클립", "Read from"), self.review.read_from));
        }
        let mut jump_to = None;
        let mut mark_beats: Option<Vec<(f64, String)>> = None;
        match &self.review.score {
            Some(Ok(v)) => {
                let total = v["total"].as_f64().unwrap_or(0.0);
                let color = if total >= 70.0 { green } else if total >= 50.0 { orange } else { red };
                ui.label(egui::RichText::new(format!("{} {total:.0} / 100", t("점수", "Score"))).color(color).strong())
                    .on_hover_text("전문 근접 공격 애니메이션의 보통 범위에 얼마나 드는지입니다. 가장 약한 항목이 따로 40%만큼 반영됩니다.");
                for (group, score) in v["groups"].as_object().into_iter().flatten() {
                    let name = match group.as_str() {
                        "size" => t("크기", "Size"),
                        "weight" => t("무게", "Weight"),
                        "flow" => t("흐름", "Flow"),
                        "tempo" => t("박자", "Tempo"),
                        "contact" => t("발 디딤", "Footing"),
                        other => other,
                    };
                    let s = score.as_f64().unwrap_or(0.0);
                    ui.add(egui::ProgressBar::new((s / 100.0) as f32).text(format!("{name} {s:.0}")));
                }
                for m in v["metrics"].as_array().into_iter().flatten() {
                    if let Some(advice) = m["advice"].as_str() {
                        ui.label(format!("• {advice}"));
                    }
                }
            }
            Some(Err(e)) => {
                ui.colored_label(orange, format!("{}: {e}", t("점수를 낼 수 없음", "No score")));
            }
            None => {}
        }
        match &self.review.intent {
            Some(Ok(v)) => {
                ui.add_space(4.0);
                ui.label(v["summary"].as_str().unwrap_or_default());
                ui.small(v["aimed_at"].as_str().unwrap_or_default());
                for c in v["checks"].as_array().into_iter().flatten() {
                    let verdict = c["verdict"].as_str().unwrap_or_default();
                    let color = match verdict {
                        "좋음" => green,
                        "참고" => ui.visuals().weak_text_color(),
                        "없음" => red,
                        _ => orange,
                    };
                    ui.add_space(3.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.colored_label(color, format!("● {verdict}"));
                        ui.strong(c["about"].as_str().unwrap_or_default());
                    });
                    ui.label(c["found"].as_str().unwrap_or_default());
                    if let Some(fix) = c["fix"].as_str().filter(|f| !f.is_empty()) {
                        ui.small(format!("{}: {fix}", t("고치려면", "To fix")));
                    }
                }
                let beats: Vec<(f64, String)> = v["beats"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|b| Some((b["time"].as_f64()?, b["name"].as_str()?.to_string())))
                    .collect();
                if !beats.is_empty() {
                    ui.add_space(4.0);
                    ui.strong(t("읽힌 순간들", "Beats"));
                    for (time, name) in &beats {
                        if ui
                            .small_button(format!("{}  {name}", frames_txt(*time, fps)))
                            .on_hover_text("이 순간으로 이동")
                            .clicked()
                        {
                            jump_to = Some(*time);
                        }
                    }
                    if ui
                        .button(t("이 순간들을 마커로 찍기", "Mark These Beats"))
                        .on_hover_text("타임라인에 마커로 남깁니다. 같은 이름의 마커는 옮겨집니다.")
                        .clicked()
                    {
                        mark_beats = Some(beats);
                    }
                }
            }
            Some(Err(e)) => {
                ui.colored_label(orange, format!("{}: {e}", t("의도를 읽을 수 없음", "No reading")));
            }
            None => {}
        }
        if let Some(beats) = mark_beats {
            self.record_history("판정 순간 마커");
            if let Some(st) = self.current_stack_mut() {
                for (time, name) in beats {
                    st.markers.retain(|m| m.name != name);
                    st.add_marker(time, name);
                }
            }
        }

        ui.separator();
        ui.strong(t("AI에게 남길 메모", "Notes for the AI"));
        ui.small("지금 시간에 마커로 남습니다. AI는 list_markers로 시간과 함께 읽습니다. 예: 손목이 꺾여 보임");
        let mut add_note = false;
        ui.horizontal(|ui| {
            let edit = ui.add(egui::TextEdit::singleline(&mut self.review.note).desired_width(170.0).hint_text(t("고칠 점을 적으세요", "What to fix")));
            let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let click = ui
                .add_enabled(has_clip && !self.review.note.trim().is_empty(), egui::Button::new(t("남기기", "Add")))
                .on_hover_text("적은 메모를 현재 시각의 타임라인 마커로 남깁니다.")
                .on_disabled_hover_text(if !has_clip { "먼저 모델과 클립을 여세요." } else { "먼저 고칠 점 메모를 입력하세요." })
                .clicked();
            add_note = (enter || click) && has_clip && !self.review.note.trim().is_empty();
        });
        if add_note {
            let (time, note) = (self.play_time, std::mem::take(&mut self.review.note));
            self.record_history("메모 남기기");
            if let Some(st) = self.current_stack_mut() {
                st.add_marker(time, note.trim());
            }
            self.status_msg = format!("메모 남김: {}", frames_txt(time, fps));
        }
        let mut delete_idx = None;
        for (i, m) in self.current_stack().map(|s| s.markers.as_slice()).unwrap_or_default().iter().enumerate() {
            ui.horizontal(|ui| {
                if ui.small_button(frames_txt(m.time, fps)).on_hover_text("이 시간으로 이동").clicked() {
                    jump_to = Some(m.time);
                }
                ui.add(egui::Label::new(&m.name).truncate());
                if ui.small_button("×").on_hover_text("지우기").clicked() {
                    delete_idx = Some(i);
                }
            });
        }
        if let Some(i) = delete_idx {
            self.record_history("마커 지우기");
            if let Some(st) = self.current_stack_mut() {
                st.markers.remove(i);
            }
        }
        if let Some(time) = jump_to {
            self.playing = false;
            self.play_time = time.clamp(0.0, self.current_stack().map_or(time, |s| s.duration()));
            self.sync_working_pose();
        }

        ui.separator();
        ui.strong(t("다른 클립과 견주기", "Compare with Another Clip"));
        let name_of = |i: Option<usize>| i.and_then(|i| self.stacks.get(i)).map_or(t("없음", "None").to_string(), |s| s.base.name.clone());
        let mut pick = self.review.compare;
        egui::ComboBox::from_id_salt("review_compare_clip")
            .selected_text(crate::lang::name_tail(&name_of(pick), 26))
            .width(170.0)
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut pick, None, t("없음", "None"));
                for i in (0..self.stacks.len()).filter(|i| Some(*i) != self.active_stack) {
                    ui.selectable_value(&mut pick, Some(i), name_of(Some(i)));
                }
            })
            .response
            .on_hover_text("고른 클립을 같은 시간의 주황색 모습으로 함께 보여 줍니다. 재생하거나 시간을 옮기면 같이 움직입니다.");
        self.review.compare = pick;
        ui.checkbox(&mut self.review.compare_beside, t("옆에 나란히 세우기", "Stand It Beside"))
            .on_hover_text("끄면 같은 자리에 겹쳐 보여서 달라진 곳이 바로 보입니다.");
    }

    /// The prop that counts as the weapon: (bone, tip, butt), the ends in that bone's space.
    fn held_weapon(&self) -> Option<(usize, Vec3, Vec3)> {
        let m = self.model.as_ref()?;
        let props = self.attached_props.iter().map(|p| (p.socket_bone, p.visible));
        let p = &self.attached_props[anim_core::pick_weapon(&m.skeleton, props)?];
        // One whose file is gone has no ends to swing.
        (!p.model.primitives.is_empty()).then(|| {
            let (tip, butt) = anim_core::motion_ops::prop_ends(p);
            (p.socket_bone, tip, butt)
        })
    }

    /// Runs one of the session's read-only calls on what is open, as the MCP bridge does.
    fn read_rpc(&mut self, method: &str, params: &serde_json::Value) -> Result<serde_json::Value, String> {
        let mut sess = AnimSession {
            model: self.model.take(),
            model_path: self.model_path.take(),
            project_path: self.project_path.take(),
            stacks: std::mem::take(&mut self.stacks),
            active_stack: self.active_stack,
            working_pose: std::mem::take(&mut self.working_pose),
            selected_bone: self.render_opts.selected_bone,
            selected_bones: self.render_opts.selected_bones.clone(),
            play_time: self.play_time,
            ik_limits: self.kinematics.apply_limits,
            history: EditHistory::new(1),
            pose_library: std::mem::take(&mut self.pose_library),
            colliders: None,
            props: self.saved_props(),
            bone_edits: std::mem::take(&mut self.bone_edits),
        };
        let res = sess.execute_rpc(method, params);
        self.model = sess.model;
        self.model_path = sess.model_path;
        self.project_path = sess.project_path;
        self.stacks = sess.stacks;
        self.working_pose = sess.working_pose;
        self.pose_library = sess.pose_library;
        self.bone_edits = sess.bone_edits;
        res
    }

    /// The review tab's enemy post, weapon path and second clip, added to what the viewport draws.
    fn apply_review_overlay(&mut self) {
        self.render_opts.overlay_lines.clear();
        let weapon = self.held_weapon();
        let (Some(m), Some(st)) = (&self.model, self.active_stack.and_then(|i| self.stacks.get(i))) else {
            return;
        };
        let r = &self.review;
        let mut params = serde_json::json!({ "target": r.target_json() });
        if r.trail {
            // Without a weapon the right hand stands in for it, as the scorer does; a beast strikes with the picked
            // bone, or bites.
            let body = read_body(&m.skeleton);
            let hand = anim_core::motion_ops::bone_for_role(&m.skeleton, "Hand_R")
                .or(self.render_opts.selected_bone)
                .or_else(|| body.head(&m.skeleton))
                .or_else(|| body.limbs.first().map(|l| l.end()))
                .map(|b| m.skeleton.bones[b].name.clone());
            let point = match (weapon, r.butt) {
                (Some(_), true) => Some("butt".to_string()),
                (Some(_), false) => Some("tip".to_string()),
                (None, _) => hand,
            };
            if let Some(point) = point {
                params["trail"] = serde_json::json!([point]);
                if self.use_work_range && self.work_end > self.work_start + 1e-3 {
                    params["trail_range"] = serde_json::json!([self.work_start, self.work_end]);
                }
            }
        }
        if r.target_on || r.trail {
            if let Ok(overlay) = anim_core::capture_overlay(&m.skeleton, st, weapon, &params) {
                crate::renderer::apply_capture_overlay(&mut self.render_opts, &overlay, &m.skeleton, Some(st));
            }
        }
        let other = r.compare.filter(|&i| Some(i) != self.active_stack).and_then(|i| self.stacks.get(i));
        if let Some(other) = other {
            let pose = other.evaluate(&m.skeleton, self.play_time.min(other.duration()));
            let shift = if r.compare_beside {
                let right = character_forward(&m.skeleton, &m.skeleton.rest_pose()).cross(Vec3::Y);
                let size = m.bounds_max - m.bounds_min;
                Mat4::from_translation(right * size.x.max(size.z) * 0.9)
            } else {
                Mat4::IDENTITY
            };
            let orange = [1.0, 0.6, 0.2, 0.55];
            let moved = |mats: Vec<Mat4>| mats.into_iter().map(|w| shift * w).collect::<Vec<_>>();
            let world_m = moved(m.skeleton.compute_world_matrices(&pose));
            self.render_opts.ghost_poses.push((world_m.clone(), orange));
            self.render_opts.ghost_meshes.push((moved(m.skeleton.compute_skin_matrices(&pose)), orange));
            if !self.attached_props.is_empty() {
                self.render_opts.ghost_props.push((compute_prop_world_matrices(&world_m, &self.attached_props), orange));
            }
        }
    }

    fn drain_rpc_requests(&mut self, render_state: Option<&egui_wgpu::RenderState>) {
        while let Some(pending) = self.rpc.try_recv() {
            let req = pending.req;
            let req_id = req.id;
            // What an agent saves under another name is a copy: the window stays on its own project.
            let saves_to = req.params["path"].as_str().map(PathBuf::from).filter(|_| req.method == "save_project");
            let copy = saves_to.as_ref().zip(self.project_path.as_ref()).is_some_and(|(to, open)| !same_path(to, open));
            let before_copy = copy.then(|| {
                (self.project_path.clone(), self.model_path.clone(), self.bone_edits.clone(), self.rig_ui.unsaved)
            });
            // The session saves only a model path: write an in-app rig out first, as Ctrl+S does.
            let save_err = if saves_to.is_some() && !copy && self.project_changed_outside() {
                Some("다른 프로그램이 이 프로젝트 파일을 바꿔서 덮어쓰지 않았습니다. 다른 이름으로 저장하거나, 창에서 Ctrl+S로 덮어쓸지 정하게 하세요.".to_string())
            } else if req.method == "save_project" && self.rig_ui.unsaved {
                req.params["path"].as_str().and_then(|p| {
                    let glb = rig_glb_path(Path::new(p));
                    match self.write_rig_glb(&glb) {
                        Ok(()) => {
                            self.model_path = Some(glb);
                            self.bone_edits.clear();
                            self.rig_ui.unsaved = false;
                            None
                        }
                        Err(e) => Some(format!("리그 저장 실패: {e}")),
                    }
                })
            } else {
                None
            };
            let resp = if let Some(e) = save_err {
                RpcResponse {
                    id: req_id,
                    ok: false,
                    result: serde_json::Value::Null,
                    error: Some(e),
                }
            } else if req.method == "capture_viewport" {
                self.handle_capture_viewport_rpc(req_id, &req.params, render_state)
            } else if matches!(req.method.as_str(), "undo" | "redo") {
                // The app's own history: it holds more than the session's, which knows only clips.
                let undo = req.method == "undo";
                self.stop_playing();
                match self.step_history(undo) {
                    Some(label) => RpcResponse {
                        id: req_id,
                        ok: true,
                        result: if undo { serde_json::json!({ "undone": label }) } else { serde_json::json!({ "redone": label }) },
                        error: None,
                    },
                    None => RpcResponse {
                        id: req_id,
                        ok: false,
                        result: serde_json::Value::Null,
                        error: Some(if undo { "실행 취소할 내역이 없습니다." } else { "다시 실행할 내역이 없습니다." }.to_string()),
                    },
                }
            } else {
                if matches!(req.method.as_str(), "load_model" | "open_project") {
                    // Same as opening from the File menu: unsaved work goes to an autosave first.
                    self.stash_unsaved_work(None);
                }
                // Read-only calls leave a drag in progress and the playback alone.
                let only_reads = matches!(
                    req.method.as_str(),
                    "get_scene_info"
                        | "get_bone_pose"
                        | "list_presets"
                        | "check_loop"
                        | "sample_bone_curve"
                        | "score_motion"
                        | "score_genre"
                        | "check_body_limits"
                        | "review_intent"
                        | "read_pose_as_plan"
                        | "list_markers"
                        | "list_keys"
                        | "list_constraints"
                        | "list_morphs"
                        | "rename_clip"
                );
                if !only_reads {
                    self.stop_playing();
                    self.abandon_clip_edits(self.active_stack);
                }
                let prev_active = self.active_stack;
                let prev_dur = self.current_stack().map(|s| s.duration());
                let mut sess = AnimSession {
                    model: self.model.take(),
                    model_path: self.model_path.take(),
                    project_path: self.project_path.take(),
                    stacks: std::mem::take(&mut self.stacks),
                    active_stack: self.active_stack,
                    working_pose: std::mem::take(&mut self.working_pose),
                    selected_bone: self.render_opts.selected_bone,
                    selected_bones: self.render_opts.selected_bones.clone(),
                    play_time: self.play_time,
                    ik_limits: self.kinematics.apply_limits,
                    // Empty, so what it holds afterwards is what this call did.
                    history: EditHistory::new(64),
                    pose_library: std::mem::take(&mut self.pose_library),
                    colliders: Some(self.physics_ui.colliders.clone()),
                    props: self.saved_props(),
                    bone_edits: std::mem::take(&mut self.bone_edits),
                };

                let prev_count = sess.stacks.len();
                // These replace or remove a clip without an entry in the session's history.
                let method = req.method.as_str();
                let before = matches!(method, "delete_clip" | "rename_clip" | "compose_motion" | "refine_motion")
                    .then(|| sess.stacks.clone());
                let rpc_res = sess.execute_rpc(&req.method, &req.params);
                let new_props = sess.props.clone();
                let reload_gpu = rpc_res.is_ok()
                    && matches!(req.method.as_str(), "load_model" | "open_project");
                let sel_changed = sess.selected_bone != self.render_opts.selected_bone
                    || sess.selected_bones != self.render_opts.selected_bones;

                self.model = sess.model.take();
                self.model_path = sess.model_path.take();
                self.project_path = sess.project_path.take();
                self.stacks = sess.stacks;
                self.active_stack = sess.active_stack;
                self.working_pose = sess.working_pose;
                if reload_gpu || sel_changed {
                    self.set_selected_bones(sess.selected_bones, sess.selected_bone);
                }
                self.play_time = sess.play_time;
                self.kinematics.apply_limits = sess.ik_limits;
                let steps = sess.history.into_steps();
                self.pose_library = sess.pose_library;
                self.bone_edits = sess.bone_edits;

                if let (Ok(res), false) = (&rpc_res, reload_gpu) {
                    let at = res["clip_index"].as_u64().or(req.params["index"].as_u64()).map(|i| i as usize);
                    if let Some((at, clip)) = before.zip(at).and_then(|(b, at)| Some((at, b.into_iter().nth(at)?))) {
                        let remove = usize::from(method != "delete_clip");
                        self.clips_moved(at, 1, remove);
                        self.history.record(format!("MCP {method}"), UndoStep::Clips { at, remove, insert: vec![clip], active: Some(at) });
                    }
                    if self.stacks.len() > prev_count {
                        let remove = self.stacks.len() - prev_count;
                        let added = UndoStep::Clips { at: prev_count, remove, insert: Vec::new(), active: prev_active };
                        self.history.record(format!("MCP {method}"), added);
                    }
                    for (label, clip) in steps {
                        self.record_clip(label, clip);
                    }
                }
                if reload_gpu {
                    self.forget_history();
                    if let (Some(model), Some(rs)) = (&self.model, render_state) {
                        self.renderer.upload_model(&rs.device, &rs.queue, model);
                        self.bone_hulls = model.compute_bone_local_hulls();
                    }
                    self.frame_model();
                    self.init_model_helpers();
                    self.rig_ui.reset_for_new_model();
                    self.reset_bone_indexed_state();
                    if req.method == "load_model" {
                        self.attached_props.clear();
                        if let Some(rs) = render_state {
                            self.renderer.upload_props(&rs.device, &rs.queue, &[]);
                        }
                    }
                    if req.method == "open_project" {
                        if let Some(rs) = render_state {
                            if let Some(w) = self.restore_props_and_colliders(sess.colliders, sess.props, rs) {
                                self.status_msg = w;
                            }
                        }
                    }
                }
                if rpc_res.is_ok() && matches!(req.method.as_str(), "attach_prop" | "detach_prop") {
                    if let Some(rs) = render_state {
                        if let Some(w) = self.restore_props_and_colliders(None, new_props, rs) {
                            self.status_msg = w;
                        }
                    }
                }
                if rpc_res.is_ok()
                    && !copy
                    && matches!(req.method.as_str(), "load_model" | "open_project" | "save_project")
                {
                    self.project_time = self.project_path.as_deref().and_then(modified);
                    self.mark_saved();
                    if reload_gpu {
                        self.work_id = None;
                    } else {
                        self.remove_own_autosaves();
                    }
                }
                if rpc_res.is_ok()
                    && (reload_gpu
                        || self.active_stack != prev_active
                        || self.current_stack().map(|s| s.duration()) != prev_dur)
                {
                    self.reset_clip_view();
                }
                if rpc_res.is_ok()
                    && self.preset_drawer.expanded
                    && matches!(req.method.as_str(), "save_mesh_preset" | "save_anim_preset")
                {
                    let _ = self.preset_drawer.store.refresh_index();
                }

                match rpc_res {
                    Ok(mut result) => {
                        if let Some((Some(open), ..)) = &before_copy {
                            result["note"] = serde_json::json!(format!("사본으로 저장했습니다. 창에서 저장하면 계속 {}에 들어갑니다.", open.display()));
                        }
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
            if let Some(before) = before_copy {
                (self.project_path, self.model_path, self.bone_edits, self.rig_ui.unsaved) = before;
            }
            self.edit_run = None;
            self.track_side_edits();
            let _ = pending.reply.send(resp);
        }
    }

    fn handle_capture_viewport_rpc(
        &self,
        id: u64,
        params: &serde_json::Value,
        render_state: Option<&egui_wgpu::RenderState>,
    ) -> RpcResponse {
        let Some(rs) = render_state else {
            return RpcResponse {
                id,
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
        temp_renderer.upload_props(&rs.device, &rs.queue, &self.attached_props);
        let times: Vec<f64> = params["times"]
            .as_array()
            .map(|a| a.iter().filter_map(|v| v.as_f64()).collect())
            .filter(|v: &Vec<f64>| !v.is_empty())
            .unwrap_or_else(|| vec![self.play_time]);
        let mut opts = RenderOptions {
            show_mesh: self.render_opts.show_mesh,
            show_bones: params["bones"].as_bool().unwrap_or(self.render_opts.show_bones),
            show_grid: self.render_opts.show_grid,
            silhouette: params["silhouette"].as_bool().unwrap_or(self.render_opts.silhouette),
            selected_bone: self.render_opts.selected_bone,
            selected_bones: self.render_opts.selected_bones.clone(),
            all_bones_selected: self.render_opts.all_bones_selected,
            // What the viewport shows: weapon, weight colours, onion skins and trail.
            ghost_poses: self.render_opts.ghost_poses.clone(),
            ghost_meshes: self.render_opts.ghost_meshes.clone(),
            ghost_props: self.render_opts.ghost_props.clone(),
            ghost_bone_filter: self.render_opts.ghost_bone_filter.clone(),
            motion_trail: self.render_opts.motion_trail.clone(),
            overlay_lines: Vec::new(),
            prop_world_matrices: Vec::new(),
            weight_bone: self.render_opts.weight_bone,
            shading_mode: self.render_opts.shading_mode,
            show_floor_shadow: self.render_opts.show_floor_shadow,
            show_wireframe: self.render_opts.show_wireframe,
            use_dqs: self.render_opts.use_dqs,
            floor_y: self.floor_y,
        };
        let mut legend = Vec::new();
        if let (Some(m), Some(st)) = (&self.model, self.current_stack()) {
            match anim_core::capture_overlay(&m.skeleton, st, self.held_weapon(), params) {
                Ok(overlay) => {
                    crate::renderer::apply_capture_overlay(&mut opts, &overlay, &m.skeleton, Some(st));
                    legend = overlay.legend;
                }
                Err(e) => return RpcResponse { id, ok: false, result: serde_json::Value::Null, error: Some(e) },
            }
        }
        let aspect = (w as f32) / (h as f32).max(1.0);
        let wanted = &params["focus"];
        let focus = self.model.as_ref().and_then(|m| match wanted.as_str() {
            Some(name) => m.skeleton.find_bone_by_name(name),
            None => wanted.as_u64().map(|i| i as usize).filter(|&i| i < m.skeleton.bones.len()),
        });
        if focus.is_none() && !wanted.is_null() {
            return RpcResponse { id, ok: false, result: serde_json::Value::Null, error: Some(format!("본을 찾을 수 없습니다: {wanted}")) };
        }
        let focus_radius = params["focus_radius"].as_f64().unwrap_or(0.3) as f32;
        let mut frames = Vec::with_capacity(times.len());
        for &t in &times {
            // Only a sheet re-poses; a single shot keeps exactly what the viewport shows.
            let (world_mats, skin_mats, pose) = match (&self.model, self.current_stack()) {
                (Some(m), Some(st)) if params["times"].is_array() => {
                    let pose = st.evaluate(&m.skeleton, t);
                    (
                        m.skeleton.compute_world_matrices(&pose),
                        m.skeleton.compute_skin_matrices(&pose),
                        pose,
                    )
                }
                _ => {
                    let (wm, sm) = self.current_pose_matrices();
                    (wm, sm, self.working_pose.clone())
                }
            };
            let mut cam = self.camera.clone();
            let view_y = params["view"].as_str().and_then(|v| {
                let m = self.model.as_ref()?;
                let first = self.current_stack().filter(|_| params["fixed_view"] == true).map(|st| st.evaluate(&m.skeleton, 0.0));
                let pose = first.as_ref().unwrap_or(&pose);
                (pose.len() == m.skeleton.bones.len())
                    .then(|| view_yaw(v, character_forward(&m.skeleton, pose)))
                    .flatten()
            });
            if let Some(y) = view_y.or(params["yaw"].as_f64().map(|y| y as f32)) {
                cam.yaw = y;
            }
            let top = (params["view"] == "top").then_some(anim_core::TOP_PITCH);
            if let Some(p) = params["pitch"].as_f64().map(|p| p as f32).or(top) {
                cam.pitch = p;
            }
            if let Some(m) = focus.and_then(|b| world_mats.get(b)) {
                cam.look_closely(m.w_axis.truncate(), focus_radius);
            }
            opts.prop_world_matrices = compute_prop_world_matrices(&world_mats, &self.attached_props);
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
            frames.push(temp_renderer.readback_rgba(&rs.device, &rs.queue));
        }
        let cols = sheet_cols(frames.len());
        let rows = (frames.len() as u32).div_ceil(cols);
        let rgba = contact_sheet(&frames, w, h, cols);
        let (w, h) = (w * cols, h * rows);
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
                id,
                ok: true,
                result: serde_json::json!({ "path": out_path.display().to_string(), "times": times, "columns": cols, "legend": legend }),
                error: None,
            },
            Err(e) => RpcResponse {
                id,
                ok: false,
                result: serde_json::Value::Null,
                error: Some(e),
            },
        }
    }
}

impl eframe::App for AnimApp {
    fn on_exit(&mut self) {
        // Unsaved work stays in the autosave and is offered back on the next start. Kept even with
        // Auto Save off and after "don't save": this is the only copy.
        if self.has_unsaved_work() {
            self.write_autosave(None);
        } else {
            self.remove_own_autosaves();
        }
        if self.restart_after_exit {
            updater::relaunch();
        }
    }

    /// Also runs while the window is minimized, when `ui` does not: an agent's call must not wait.
    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        self.drain_rpc_requests(frame.wgpu_render_state());
        // A restart after an update does not ask: it offers the autosave back by itself.
        if ctx.input(|i| i.viewport().close_requested())
            && !self.close_confirmed
            && !self.restart_after_exit
            && self.has_unsaved_work()
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            if ctx.input(|i| i.viewport().minimized == Some(true)) {
                ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            }
            self.close_prompt = true;
        }
        // Two windows look alike in the taskbar, and an agent may open or save something.
        let open = self.project_path.as_ref().or(self.model_path.as_ref()).and_then(|p| p.file_name());
        let title = open.map_or("AnimStudio".to_string(), |n| format!("{} - AnimStudio", n.to_string_lossy()));
        if title != self.window_title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.window_title = title;
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let (pressed, down) = ctx.input(|i| (i.pointer.any_pressed(), i.pointer.any_down()));
        if pressed || (!down && ctx.memory(|m| m.focused()).is_none()) {
            self.edit_run = None;
        }
        self.tick_autosave(&ctx);
        self.poll_updater(&ctx);
        self.poll_async_export();
        if self.live_link.enabled {
            if let Some(model) = &self.model {
                let morphs = self
                    .active_stack
                    .and_then(|i| self.stacks.get(i))
                    .map(|st| evaluate_morph_weights(&st.morph_tracks, self.play_time))
                    .unwrap_or_default();
                let _ = self.live_link.send_pose(
                    &model.name,
                    &model.skeleton,
                    &self.working_pose,
                    &morphs,
                    self.play_time,
                );
            }
        }
        if self.async_export_rx.is_some() {
            ctx.request_repaint_after(Duration::from_millis(80));
        }
        if !ctx.input(|i| i.pointer.secondary_down() || i.pointer.button_released(egui::PointerButton::Secondary)) {
            self.rmb_cancel = false;
        }
        // Every range tool reads the timeline's work range.
        let (ra, rb) = self.tool_range();
        self.physics_ui.range.use_subrange = self.work_range_on();
        (self.physics_ui.range.start_time, self.physics_ui.range.end_time) = (ra, rb);
        (self.production_ui.two_hand_start, self.production_ui.two_hand_end) = (ra, rb);
        let now = Instant::now();
        let dt = (now - self.last_frame).as_secs_f64().clamp(0.0, 0.1);
        self.last_frame = now;
        if dt > 1e-5 {
            let inst_fps = (1.0 / dt) as f32;
            self.fps_smooth = self.fps_smooth * 0.9 + inst_fps * 0.1;
        }

        let (nla_pose, nla_baked) =
            self.stage_tools
                .draw_nla_and_blendspace_window(&ctx, self.model.as_ref(), &self.stacks, dt);
        if let Some(pose) = nla_pose {
            self.working_pose = pose;
        }
        if let Some(clip) = nla_baked {
            self.record_history("NLA 클립 굽기");
            let name = clip.name.clone();
            self.stacks.push(LayerStack::from_base(clip));
            self.active_stack = Some(self.stacks.len() - 1);
            self.sync_working_pose();
            self.status_msg = format!("NLA 시퀀스 클립 생성: {name}");
        }

        // Dropped files (smart detection: meshless motion FBX/GLB or Shift-drop appends animation)
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .collect()
        });
        if !dropped.is_empty() {
            let shift_drop = ctx.input(|i| i.modifiers.shift);
            if let Some(render_state) = frame.wgpu_render_state() {
                for path in dropped {
                    self.handle_dropped_file(&path, shift_drop, render_state);
                }
            }
        }

        // What was measured on one clip means nothing on another.
        let clip_now = (self.active_stack, self.stacks.len());
        if clip_now != self.measured_clip {
            self.measured_clip = clip_now;
            self.loop_report.0.clear();
            self.production_ui.detected_plants.clear();
        }

        // An undo or a retime can leave the clip shorter than where the playhead stands.
        if let Some(dur) = self.current_stack().map(|s| s.duration()) {
            if self.play_time > dur {
                self.play_time = dur;
                self.sync_working_pose();
            }
        }

        // Advance playback
        if self.playing {
            if let Some(stack) = self.current_stack() {
                let dur = stack.duration();
                let (range_start, range_end) = if self.use_work_range && self.work_end > self.work_start + 1e-3 {
                    (self.work_start.clamp(0.0, dur), self.work_end.clamp(0.0, dur))
                } else {
                    (0.0, dur)
                };
                self.play_time += dt * self.playback_speed as f64;
                if self.play_time < range_start {
                    self.play_time = range_start;
                }
                if self.play_time >= range_end {
                    if self.looping {
                        let span = (range_end - range_start).max(1e-4);
                        self.play_time = range_start + ((self.play_time - range_start) % span);
                    } else {
                        self.play_time = range_end;
                        self.playing = false;
                    }
                }
                self.sync_working_pose();
                ctx.request_repaint();
            } else {
                self.playing = false;
            }
        }

        // Keyboard shortcuts (suppress single-key gizmo hotkeys while Unreal RMB fly is active)
        let unreal_rmb_flying = self.camera_nav_mode == CameraNavMode::Unreal
            && ctx.input(|i| i.pointer.secondary_down() && !i.modifiers.alt);
        if let Some((action, slot)) = self.shortcut_capture {
            if let Some(&chord) = ctx.input(pressed_chords).first() {
                self.shortcut_capture = None;
                if chord.text() != "Esc" {
                    let taken = self.prefs.shortcuts.bind(action, slot, chord);
                    self.persist_ui_prefs();
                    self.status_msg = match taken {
                        Some(from) => format!("단축키 {} 지정: '{from}'에서 쓰던 키를 옮겼습니다.", chord.text()),
                        None => format!("단축키 {} 지정", chord.text()),
                    };
                }
                // The key was an answer, not a command: nothing else may react to it.
                ctx.input_mut(|i| i.events.clear());
            }
        } else if !ctx.egui_wants_keyboard_input() && !self.close_prompt {
            let in_tl = self.timeline_hovered && self.bottom_tab == BottomTab::Timeline;
            let chord = ctx
                .input(pressed_chords)
                .into_iter()
                .find(|c| !(unreal_rmb_flying && c.is_plain_letter()));
            if let Some(chord) = chord {
                let on_timeline = in_tl.then(|| self.prefs.shortcuts.find(chord, true)).flatten();
                if !on_timeline.is_some_and(|a| self.run_timeline_action(a, &ctx)) {
                    if let Some(a) = self.prefs.shortcuts.find(chord, false) {
                        self.run_action(a, &ctx);
                    }
                }
            }
        }
        self.gizmo_cancelled_frame = false;

        // Top: the menus (things set once or used at the start and end), then the edit tools.
        egui::Panel::top("top_bar").show(ui, |ui| {
            self.draw_menu_bar(ui, frame.wgpu_render_state());
            ui.horizontal_wrapped(|ui| {
                if self.prefs.show_edit_tools {
                    self.draw_edit_tools(ui);
                    ui.separator();
                }
                if ui
                    .selectable_label(self.preset_drawer.expanded, t("프리셋", "Presets"))
                    .on_hover_text(
                        "내부 프리셋 라이브러리(메시·애니메이션 분리 저장/드래그&드롭) 드로어를 열거나 접습니다. 접으면 썸네일 메모리가 즉시 해제됩니다.",
                    )
                    .clicked()
                {
                    let next = !self.preset_drawer.expanded;
                    self.preset_drawer.set_expanded(next);
                }
            });
        });

        if self.recovery_prompt {
            self.draw_recovery_window(&ctx, frame.wgpu_render_state());
        }
        if self.show_update_window {
            self.draw_update_window(&ctx);
        }
        if self.overwrite_prompt {
            self.draw_overwrite_prompt(&ctx);
        }
        if self.close_prompt {
            self.draw_close_prompt(&ctx);
        }

        self.help_ui.show(&ctx, &self.prefs.shortcuts);

        if self.show_shortcut_editor {
            let mut open = true;
            egui::Window::new(t("단축키 설정", "Shortcuts"))
                .open(&mut open)
                .default_size([460.0, 520.0])
                .show(&ctx, |ui| {
                    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                        if self.prefs.shortcuts.editor(ui, &mut self.shortcut_capture) {
                            self.persist_ui_prefs();
                        }
                    });
                });
            if !open {
                self.show_shortcut_editor = false;
                self.shortcut_capture = None;
            }
        }

        // Floating Onion Skin (Ghost) settings window
        if self.show_ghost_settings {
            let mut open = self.show_ghost_settings;
            let mut prefs_dirty = false;
            egui::Window::new(t("잔상 설정", "Onion Skin"))
                .open(&mut open)
                .resizable(false)
                .collapsible(false)
                .show(&ctx, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(t("기준:", "Step by:"));
                        prefs_dirty |= ui
                            .selectable_value(
                                &mut self.ghost_settings.mode,
                                GhostStepMode::Frames,
                                t("프레임 간격", "Frames"),
                            )
                            .on_hover_text("현재 시간 앞뒤로 지정한 프레임 간격마다 잔상을 표시합니다.")
                            .changed();
                        prefs_dirty |= ui
                            .selectable_value(
                                &mut self.ghost_settings.mode,
                                GhostStepMode::Keys,
                                t("키프레임", "Keys"),
                            )
                            .on_hover_text("실제 키프레임이 찍힌 위치의 포즈만 잔상으로 표시합니다.")
                            .changed();
                    });
                    ui.separator();
                    prefs_dirty |= ui
                        .add(
                            egui::Slider::new(&mut self.ghost_settings.before_count, 0..=8)
                                .text(t("이전 잔상 수", "Before")),
                        )
                        .on_hover_text("현재 프레임보다 이전 포즈를 몇 개까지 표시할지 설정합니다.")
                        .changed();
                    prefs_dirty |= ui
                        .add(
                            egui::Slider::new(&mut self.ghost_settings.after_count, 0..=8)
                                .text(t("이후 잔상 수", "After")),
                        )
                        .on_hover_text("현재 프레임보다 이후 포즈를 몇 개까지 표시할지 설정합니다.")
                        .changed();
                    if self.ghost_settings.mode == GhostStepMode::Frames {
                        prefs_dirty |= ui
                            .add(
                                egui::Slider::new(&mut self.ghost_settings.frame_step, 1..=15)
                                    .text(t("프레임 간격", "Frame step")),
                            )
                            .on_hover_text("잔상 사이의 프레임 간격입니다(예: 2 = 2프레임마다 표시).")
                            .changed();
                    }
                    prefs_dirty |= ui
                        .add(
                            egui::Slider::new(&mut self.ghost_settings.opacity, 0.10..=0.85)
                                .fixed_decimals(2)
                                .text(t("진하기", "Opacity")),
                        )
                        .on_hover_text("클수록 잔상이 진하게 보입니다. 멀어질수록 자동으로 더 옅어집니다.")
                        .changed();
                    ui.separator();
                    prefs_dirty |= ui
                        .checkbox(&mut self.ghost_settings.show_mesh, t("반투명 메쉬 잔상", "Mesh ghosts"))
                        .on_hover_text("캐릭터 3D 메쉬 자체를 반투명 색조로 잔상 표시합니다.")
                        .changed();
                    prefs_dirty |= ui
                        .checkbox(&mut self.ghost_settings.show_bones, t("본 라인 잔상", "Bone line ghosts"))
                        .on_hover_text("스켈레톤 본 선을 잔상으로 표시합니다.")
                        .changed();
                    prefs_dirty |= ui
                        .checkbox(
                            &mut self.ghost_settings.selected_subtree_only,
                            t("선택 본 하위만 (본 잔상)", "Selected bones and below only (bone lines)"),
                        )
                        .on_hover_text("켜면 본 라인 잔상을 현재 선택한 본과 자식 본에만 표시합니다.")
                        .changed();
                    ui.horizontal(|ui| {
                        ui.label(t("이전 색:", "Before:"));
                        prefs_dirty |= ui
                            .color_edit_button_rgb(&mut self.ghost_settings.before_color)
                            .on_hover_text("이전 프레임 잔상 색상")
                            .changed();
                        ui.label(t("이후 색:", "After:"));
                        prefs_dirty |= ui
                            .color_edit_button_rgb(&mut self.ghost_settings.after_color)
                            .on_hover_text("이후 프레임 잔상 색상")
                            .changed();
                    });
                });
            self.show_ghost_settings = open;
            if prefs_dirty {
                self.show_ghosts = true;
                self.persist_ui_prefs();
            }
        }

        self.draw_status_bar(ui, &ctx);

        // Bottom timeline / graph editor panel (resizable upward!)
        if !self.prefs.show_timeline {
            // Keeps preset drops from targeting a timeline that is no longer on screen.
            self.last_timeline_rect = None;
        }
        let bottom_min = if self.bottom_tab == BottomTab::GraphEditor {
            195.0
        } else {
            120.0
        };
        // The viewport and the side panels above always keep some height, also in a low window.
        let middle_min = 200.0;
        if self.prefs.show_timeline {
            egui::Panel::bottom("timeline_bar")
                .resizable(true)
                .default_size(265.0)
                .min_size(bottom_min)
                .max_size((ui.available_height() - middle_min).clamp(bottom_min, 640.0))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.selectable_value(&mut self.bottom_tab, BottomTab::Timeline, t("타임라인", "Timeline"))
                            .on_hover_text("타임라인·키프레임 및 도프시트 편집 탭 (위쪽 경계를 드래그해 창 높이를 키울 수 있습니다)");
                        if self.shown(Feature::GraphEditor) {
                            ui.selectable_value(&mut self.bottom_tab, BottomTab::GraphEditor, t("커브 편집", "Graph Editor"))
                                .on_hover_text("선택 본의 채널별(T/R/S) 애니메이션 커브 편집 탭");
                        }
                    });
                    ui.separator();
                    match self.bottom_tab {
                        BottomTab::Timeline => self.draw_timeline_panel(ui),
                        BottomTab::GraphEditor => self.draw_graph_editor_panel(ui),
                    }
                    // egui stores the height the contents used, so a short tab (no bone selected)
                    // would snap the panel back to its minimum. Mark the whole panel as used, as
                    // egui's CentralPanel does: allocating the leftover space instead adds item
                    // spacing past the edge, and the panel then grows a few pixels every frame.
                    ui.expand_to_include_rect(ui.max_rect());
                });
        }

        // Collapsible Preset Library Drawer (when collapsed, zero preset work or memory)
        let mut pending_preset_action: Option<PresetDrawerAction> = None;
        if self.preset_drawer.expanded {
            let has_model_now = self.model.is_some();
            let has_active_clip = self.current_stack().is_some();
            egui::Panel::bottom("preset_drawer_panel")
                .resizable(true)
                .default_size(210.0)
                .min_size(135.0)
                .max_size((ui.available_height() - middle_min).clamp(135.0, 380.0))
                .show(ui, |ui| {
                    if let Some(act) = self.preset_drawer.draw_drawer(
                        ui,
                        &ctx,
                        has_model_now,
                        has_active_clip,
                    ) {
                        pending_preset_action = Some(act);
                    }
                    // Otherwise the panel shrinks to its content and cuts the cards off.
                    ui.expand_to_include_rect(ui.max_rect());
                });
        }

        // Right panel: Layers & Pose | Physics | Studio Tools (resizable & scrollable)
        let mut pending_physics_action: Option<PhysicsUiAction> = None;
        let mut pending_bone_edit: Option<BoneEdit> = None;
        let mut pending_prod_action: Option<ProductionUiAction> = None;
        let mut pending_rig_action: Option<RigUiAction> = None;
        if self.prefs.show_right_panel {
            egui::Panel::right("layers_panel")
                .resizable(true)
                .default_size(335.0)
                .min_size(235.0)
                .show(ui, |ui| {
                    let rigging = self.rig_ui.draft.is_some() || self.rig_ui.paint;
                    let boneless = self.model.as_ref().is_some_and(|m| m.skeleton.bones.is_empty());
                    let polish = [Feature::ClipCleanup, Feature::Humanize, Feature::FootLock, Feature::ClipStitch];
                    // In the order the work goes. Rig is used once, so it shows only while it is
                    // open (File > 리그 만들기) or the mesh has no bones yet.
                    let tabs: Vec<_> = [
                        (self.shown(Feature::PoseTools), RightPanelTab::Pose, t("포즈", "Pose"), "부위별 FK/IK와 고정, 발 붙이기, 바닥, 포즈 복사와 보관"),
                        (self.shown(Feature::LayersTab), RightPanelTab::Layers, t("레이어", "Layers"), "원본을 건드리지 않고 덧입히는 애니메이션 레이어"),
                        (polish.iter().any(|f| self.shown(*f)), RightPanelTab::Polish, t("다듬기", "Polish"), "클립 정리, 자연스럽게, 자동 발 붙이기, 클립 잇기"),
                        (self.shown(Feature::PhysicsTab), RightPanelTab::Physics, t("물리", "Physics"), "스프링, 점프·착지, 래그돌, 몸 뚫림 막기, 무기 관성"),
                        (self.shown(Feature::StudioTab), RightPanelTab::Props, t("소품", "Props"), "무기·소품 붙이기와 양손 잡기"),
                        (true, RightPanelTab::Review, t("검수", "Review"), "공격 동작의 점수와 의도 읽기, 적 위치와 무기 궤적 보기, AI에게 남길 메모, 두 클립 비교"),
                        (
                            self.shown(Feature::RigTab) && (self.right_tab == RightPanelTab::Rig || rigging || boneless),
                            RightPanelTab::Rig,
                            t("리그", "Rig"),
                            "메시에 본 넣기: 사람 템플릿, 클릭으로 관절 추가, 자동 가중치, 가중치 칠하기",
                        ),
                    ]
                    .into_iter()
                    .filter(|(on, ..)| *on)
                    .collect();
                    if !tabs.iter().any(|(_, tab, ..)| *tab == self.right_tab) {
                        self.right_tab = tabs[0].1;
                    }
                    ui.horizontal_wrapped(|ui| {
                        for (_, tab, label, tip) in tabs {
                            ui.selectable_value(&mut self.right_tab, tab, label).on_hover_text(tip);
                        }
                    });
                    ui.separator();
                    let has_model_now = self.model.is_some();
                    let has_stack_now = self.current_stack().is_some();
                    let bone_names: Vec<String> = self
                        .model
                        .as_ref()
                        .map(|m| m.skeleton.bones.iter().map(|b| b.name.clone()).collect())
                        .unwrap_or_default();
                    let range_note = self.range_note_text();
                    match self.right_tab {
                        RightPanelTab::Pose => {
                            egui::ScrollArea::vertical()
                                .id_salt("pose_panel_scroll")
                                .auto_shrink([false, false])
                                .show(ui, |ui| self.draw_pose_tools_section(ui));
                        }
                        RightPanelTab::Layers => self.draw_layers_panel(ui),
                        RightPanelTab::Physics => {
                            let selected = self.effective_selected_bones();
                            egui::ScrollArea::vertical()
                                .id_salt("physics_panel_scroll")
                                .show(ui, |ui| {
                                    pending_physics_action = draw_physics_panel(
                                        ui,
                                        &mut self.physics_ui,
                                        self.model.as_ref().map(|m| &m.skeleton),
                                        has_stack_now,
                                        &selected,
                                        &range_note,
                                    );
                                    ui.separator();
                                    ui.collapsing(t("전신 AutoPhysics (Cascadeur급 물리 보정)", "Full-Body AutoPhysics"), |ui| {
                                        ui.add(egui::Slider::new(&mut self.auto_physics_cfg.blend, 0.0..=1.0).text(t("물리 블렌드", "Blend")))
                                            .on_hover_text("원본 동작(0.0)과 물리 시뮬레이션 보정(1.0) 사이의 반영 비율입니다.");
                                        ui.add(egui::Slider::new(&mut self.auto_physics_cfg.lean_strength, 0.0..=1.5).text(t("가속 기울기", "Inertial Lean")))
                                            .on_hover_text("출발·급정지·방향 전환 가속도에 맞춰 상체가 자연스럽게 기울어지는 세기입니다.");
                                        ui.add(egui::Slider::new(&mut self.auto_physics_cfg.balance_strength, 0.0..=1.0).text(t("균형 보정", "Fulcrum Balance")))
                                            .on_hover_text("발이 바닥에 닿아 있을 때 무게중심을 지지 발 쪽으로 안정되게 당겨 주는 세기입니다.");
                                        ui.add(egui::Slider::new(&mut self.auto_physics_cfg.weapon_mass_kg, 0.0..=25.0).text(t("무기 무게(kg)", "Weapon kg")))
                                            .on_hover_text("손에 든 무기의 무게(kg)를 무게중심 계산에 반영해 대검·망치의 반작용 균형을 맞춥니다.");
                                        if ui
                                            .add_enabled(has_stack_now && self.model.is_some(), egui::Button::new(t("전신 AutoPhysics 레이어 생성", "Apply AutoPhysics Layer")))
                                            .on_hover_text("공중 포물선, 지면 반력 균형, 가속도 관성 기울기를 계산해 AutoPhysics 레이어로 굽습니다.")
                                            .on_disabled_hover_text("먼저 모델과 활성 클립을 여세요.")
                                            .clicked()
                                        {
                                            if let Some(skel) = self.model.as_ref().map(|m| m.skeleton.clone()) {
                                                self.auto_physics_cfg.floor_y = self.floor_y;
                                                let cfg = self.auto_physics_cfg;
                                                self.record_history("전신 AutoPhysics");
                                                let r = self
                                                    .current_stack_mut()
                                                    .map(|st| bake_auto_physics_to_layer(&skel, st, &cfg, KEY_EPS));
                                                match r {
                                                    Some(Ok(n)) => {
                                                        self.sync_working_pose();
                                                        self.status_msg = format!("AutoPhysics 레이어 생성 완료 (키 {n}개)");
                                                    }
                                                    Some(Err(e)) => self.status_msg = e,
                                                    None => {}
                                                }
                                            }
                                        }
                                    })
                                    .header_response
                                    .on_hover_text("공중 중력 포물선, 접지 발 균형, 가속도 상체 기울기, 무기 질량 보정을 비파괴 레이어로 자동 계산합니다.");
                                    ui.collapsing(format!("{} ({})", t("지형 블록 (계단 · 경사로 · 벽)", "Terrain Blocks"), self.terrain_blocks.len()), |ui| {
                                        ui.horizontal_wrapped(|ui| {
                                            for (lbl, tip, kind) in [
                                                ("+ 계단", "계단 지형 블록을 추가해 계단 오르내리기 발 높이를 맞춥니다.", TerrainKind::Stairs),
                                                ("+ 경사로", "비탈길 경사로 지형 블록을 추가합니다.", TerrainKind::Slope),
                                                ("+ 상자", "올라가거나 뛰어넘을 수 있는 박스 지형 블록을 추가합니다.", TerrainKind::Box),
                                                ("+ 벽", "손 짚기·벽 차기 테스트용 벽면 블록을 추가합니다.", TerrainKind::Wall),
                                            ] {
                                                if ui.small_button(lbl).on_hover_text(tip).clicked() {
                                                    self.terrain_blocks.push(TerrainBlock::preset(kind));
                                                }
                                            }
                                        });
                                        ui.checkbox(&mut self.terrain_adapt_live, t("발 자동 지형 적응 (계단 오르기)", "Auto Foot Terrain Adapt"))
                                            .on_hover_text("켜면 캐릭터가 계단·경사로·상자 위를 지날 때 두 발 높이를 지형에 맞춰 실시간 IK로 올려 줍니다.");
                                        let mut rem = None;
                                        for (ti, blk) in self.terrain_blocks.iter_mut().enumerate() {
                                            ui.horizontal(|ui| {
                                                ui.label(&blk.name);
                                                ui.add(egui::DragValue::new(&mut blk.center.z).speed(0.05).prefix("Z "))
                                                    .on_hover_text("지형 블록의 앞뒤 위치(Z 좌표, m)입니다.");
                                                ui.add(egui::DragValue::new(&mut blk.size.y).speed(0.05).range(0.1..=5.0).prefix("H "))
                                                    .on_hover_text("지형 블록의 전체 높이(m)입니다.");
                                                if ui.small_button("×").on_hover_text("이 지형 블록을 삭제합니다.").clicked() {
                                                    rem = Some(ti);
                                                }
                                            });
                                        }
                                        if let Some(ri) = rem {
                                            self.terrain_blocks.remove(ri);
                                        }
                                    })
                                    .header_response
                                    .on_hover_text("계단·경사로·상자·벽 지형을 놓아 발 높이 적응과 파쿠르 동작을 확인합니다.");
                                });
                        }
                        RightPanelTab::Polish | RightPanelTab::Props => {
                            let props_tab = self.right_tab == RightPanelTab::Props;
                            // The production panel draws every section that is not hidden.
                            let hidden: Vec<Feature> = if props_tab {
                                vec![Feature::FootLock, Feature::ClipStitch]
                            } else {
                                let mut h = self.prefs.hidden_features.clone();
                                h.push(Feature::PropGrip);
                                h
                            };
                            let clip_names: Vec<String> =
                                self.stacks.iter().map(|s| s.base.name.clone()).collect();
                            egui::ScrollArea::vertical()
                                .id_salt("studio_tools_panel_scroll")
                                .auto_shrink([false, false])
                                .show(ui, |ui| {
                                    if !props_tab {
                                        if self.shown(Feature::ClipCleanup) {
                                            self.draw_cleanup_section(ui);
                                            ui.separator();
                                        }
                                        if self.shown(Feature::Humanize) {
                                            self.draw_humanize_section(ui);
                                            ui.separator();
                                        }
                                    }
                                    pending_prod_action = draw_production_panel(
                                        ui,
                                        &mut self.production_ui,
                                        &mut self.attached_props,
                                        &hidden,
                                        has_model_now,
                                        has_stack_now,
                                        &bone_names,
                                        &clip_names,
                                        &range_note,
                                    );
                                });
                        }
                        RightPanelTab::Review => {
                            egui::ScrollArea::vertical()
                                .id_salt("review_panel_scroll")
                                .auto_shrink([false, false])
                                .show(ui, |ui| self.draw_review_panel(ui));
                        }
                        RightPanelTab::Rig => {
                            let clip_count = self.stacks.len();
                            let paint_bone = self
                                .model
                                .as_ref()
                                .zip(self.render_opts.selected_bone)
                                .and_then(|(m, b)| m.skeleton.bones.get(b))
                                .map(|b| b.name.clone());
                            egui::ScrollArea::vertical()
                                .id_salt("rig_panel_scroll")
                                .show(ui, |ui| {
                                    pending_rig_action = draw_rig_panel(
                                        ui,
                                        &mut self.rig_ui,
                                        has_model_now,
                                        clip_count,
                                        paint_bone.as_deref(),
                                    );
                                });
                        }
                    }
                });
        }

        // Left panel: Skeleton Outliner + Editable Bone Inspector (resizable)
        if self.prefs.show_outliner {
            egui::Panel::left("outliner_panel")
                .resizable(true)
                .default_size(270.0)
                .min_size(185.0)
                .show(ui, |ui| {
                    pending_bone_edit = self.draw_outliner_and_inspector(ui);
                });
        }

        // Viewport header: what changes the picture sits right above it, like Blender's.
        if self.prefs.show_display_toggles || self.prefs.show_camera_tools {
            egui::Panel::top("viewport_header").show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    if self.prefs.show_display_toggles {
                        self.draw_display_toggles(ui);
                    }
                    if self.prefs.show_display_toggles && self.prefs.show_camera_tools {
                        ui.separator();
                    }
                    if self.prefs.show_camera_tools {
                        self.draw_view_buttons(ui);
                    }
                });
            });
        }

        // Central 3D viewport
        egui::CentralPanel::no_frame().show(ui, |ui| {
            self.draw_viewport_panel(ui, &ctx, frame);
        });

        // Global drag-and-drop for preset cards onto Viewport or Timeline
        if let Some(drop_act) = self.preset_drawer.handle_global_drag_and_drop(
            &ctx,
            self.last_viewport_rect,
            self.last_timeline_rect,
            self.last_timeline_hover_time,
        ) {
            pending_preset_action = Some(drop_act);
        }

        let rs = frame.wgpu_render_state();
        if let Some(act) = pending_physics_action {
            self.handle_physics_ui_action(act);
        }
        // Playing recomputes the pose every frame anyway.
        if std::mem::take(&mut self.physics_ui.preview_dirty) && !self.playing {
            self.sync_working_pose();
            ctx.request_repaint();
        }
        if let Some(act) = pending_prod_action {
            self.handle_production_ui_action(act, rs);
        }
        if let Some(act) = pending_preset_action {
            self.handle_preset_drawer_action(act, rs);
        }
        if let Some(edit) = pending_bone_edit {
            self.apply_bone_edit(edit, rs);
        }
        if let Some(act) = pending_rig_action {
            self.handle_rig_action(act, rs);
        }
        self.track_side_edits();
    }
}

impl AnimApp {
    /// Adds or removes a bone and fixes every bone index the app holds.
    fn apply_bone_edit(&mut self, edit: BoneEdit, rs: Option<&egui_wgpu::RenderState>) {
        // Pending clip edits hold copies with the old bone indices.
        self.abandon_clip_edits(self.active_stack);
        let before = self.model_state();
        let (Some(before), Some(model)) = (before, self.model.as_mut()) else {
            return;
        };
        let find = |name: &str| model.skeleton.bones.iter().position(|b| b.name == name);
        let select = match &edit {
            BoneEdit::Add {
                name,
                parent,
                rest_local,
            } => {
                let Some(p) = find(parent) else { return };
                match add_bone(model, name, p, *rest_local) {
                    Ok(i) => {
                        self.status_msg = format!("본 추가: {name} (부모 {parent})");
                        self.new_bone_name.clear();
                        Some(i)
                    }
                    Err(e) => {
                        self.status_msg = format!("본 추가 실패: {e}");
                        return;
                    }
                }
            }
            BoneEdit::Remove { name } => {
                let Some(i) = find(name) else { return };
                let (parent, rest) = (model.skeleton.bones[i].parent, model.skeleton.bones[i].rest_local);
                let remap = match remove_bone(model, i, &mut self.stacks) {
                    Ok(r) => r,
                    Err(e) => {
                        self.status_msg = format!("본 삭제 실패: {e}");
                        return;
                    }
                };
                // remove_bone refuses roots, and a parent keeps its index.
                let parent = parent.unwrap_or(0);
                let re = |b: usize| if b == i { Some(parent) } else { remap.get(b).copied().flatten() };
                self.kinematics.bone_overrides = std::mem::take(&mut self.kinematics.bone_overrides)
                    .into_iter()
                    .filter(|&(b, _)| b != i)
                    .filter_map(|(b, m)| re(b).map(|nb| (nb, m)))
                    .collect();
                self.kinematics.pinned =
                    self.kinematics.pinned.iter().filter(|&&b| b != i).filter_map(|&b| re(b)).collect();
                self.physics_ui.colliders.retain(|c| c.bone_index != i);
                for c in &mut self.physics_ui.colliders {
                    c.bone_index = re(c.bone_index).unwrap_or(c.bone_index);
                }
                self.physics_ui.spring_live.reset();
                // Collision exceptions follow their bones; a pair with the removed bone goes.
                self.physics_ui.self_col_cfg.ignore_pairs = std::mem::take(&mut self.physics_ui.self_col_cfg.ignore_pairs)
                    .into_iter()
                    .filter(|&(a, b)| a != i && b != i)
                    .filter_map(|(a, b)| Some((re(a)?, re(b)?)))
                    .collect();
                let pu = &mut self.production_ui;
                pu.last_mapping.clear();
                pu.detected_plants.clear();
                for slot in [&mut pu.prop_socket_bone, &mut pu.two_hand_primary, &mut pu.two_hand_secondary] {
                    *slot = slot.and_then(re);
                }
                for prop in &mut self.attached_props {
                    if prop.socket_bone == i {
                        prop.local_offset =
                            Transform::from_mat4_or_identity(rest.to_mat4() * prop.local_offset.to_mat4());
                    }
                    prop.socket_bone = re(prop.socket_bone).unwrap_or(parent);
                }
                self.selected_keys.clear();
                self.pose_clipboard = None;
                self.render_opts.ghost_bone_filter = None;
                self.status_msg = format!("본 삭제: {name} (자식과 스킨은 부모로 옮김)");
                Some(parent)
            }
        };
        let model = self.model.as_ref().expect("checked above");
        self.bone_hulls = model.compute_bone_local_hulls();
        if let Some(rs) = rs {
            self.renderer.upload_model(&rs.device, &rs.queue, model);
        }
        let label = if matches!(edit, BoneEdit::Add { .. }) { "본 추가" } else { "본 삭제" };
        self.history.record(label, UndoStep::Model(Box::new(before)));
        self.side_seen = None;
        self.bone_edits.push(edit);
        self.bone_remove_confirm = None;
        // The baked preview copy was made with the old skeleton.
        self.physics_preview = None;
        self.select_single_bone(select);
        self.sync_working_pose();
    }

    fn handle_rig_action(&mut self, action: RigUiAction, rs: Option<&egui_wgpu::RenderState>) {
        let Some(model) = self.model.as_ref() else {
            return;
        };
        let st = &mut self.rig_ui;
        match action {
            RigUiAction::Apply => self.apply_rig_draft(rs),
            RigUiAction::Template
            | RigUiAction::QuadrupedTemplate
            | RigUiAction::WingedTemplate
            | RigUiAction::ArachnidTemplate
            | RigUiAction::Blank
            | RigUiAction::EditCurrent => {
                st.draft = Some(match action {
                    RigUiAction::Template => fit_humanoid_template(model),
                    RigUiAction::QuadrupedTemplate => quadruped_template(model.bounds_min, model.bounds_max),
                    RigUiAction::WingedTemplate => winged_humanoid_template(model.bounds_min, model.bounds_max),
                    RigUiAction::ArachnidTemplate => arachnid_template(model.bounds_min, model.bounds_max),
                    RigUiAction::Blank => RigDraft::default(),
                    _ => RigDraft::from_model(model),
                });
                st.chain_mode = matches!(action, RigUiAction::Blank);
                st.selected = None;
                st.dragging = None;
                st.paint = false;
                self.playing = false;
                self.status_msg = if st.chain_mode {
                    "메시를 클릭해 관절을 넣으세요. 첫 관절이 루트입니다.".to_string()
                } else {
                    "관절 점을 끌어 메시에 맞춘 뒤 '자동 가중치로 적용'을 누르세요.".to_string()
                };
            }
            RigUiAction::SmoothWeights => {
                if let Some(m) = self.model.as_mut() {
                    let n = smooth_model_weights(m, 0.45);
                    self.rig_ui.needs_upload = true;
                    self.rig_ui.unsaved = true;
                    self.rig_ui.rev += 1;
                    self.status_msg = format!("전체 가중치 부드럽게 완료 (정점 {n}개)");
                }
            }
            RigUiAction::MirrorWeightsLr => {
                if let Some(m) = self.model.as_mut() {
                    let n = mirror_model_weights_lr(m);
                    self.rig_ui.needs_upload = true;
                    self.rig_ui.unsaved = true;
                    self.rig_ui.rev += 1;
                    self.status_msg = format!("가중치 L→R 대칭 복사 완료 (정점 {n}개)");
                }
            }
            RigUiAction::Cancel => {
                st.draft = None;
                st.chain_mode = false;
                st.apply_confirm = false;
                st.selected = None;
                st.dragging = None;
            }
            RigUiAction::DeleteJoint => {
                if let (Some(d), Some(i)) = (st.draft.as_mut(), st.selected) {
                    let parent = d.joints.get(i).and_then(|j| j.parent);
                    match d.remove_joint(i) {
                        Ok(()) => st.selected = parent,
                        Err(e) => self.status_msg = e,
                    }
                }
            }
        }
    }

    fn apply_rig_draft(&mut self, rs: Option<&egui_wgpu::RenderState>) {
        let before = self.model_state();
        let (Some(draft), Some(before), Some(model)) = (self.rig_ui.draft.clone(), before, self.model.as_mut()) else {
            return;
        };
        let old_bones: Vec<String> = model.skeleton.bones.iter().map(|b| b.name.clone()).collect();
        if let Err(e) = apply_rig(model, &draft) {
            self.status_msg = format!("리그 적용 실패: {e}");
            return;
        }
        let bones = model.skeleton.bones.len();
        self.bone_hulls = model.compute_bone_local_hulls();
        if let Some(rs) = rs {
            self.renderer.upload_model(&rs.device, &rs.queue, model);
        }
        let st = &mut self.rig_ui;
        st.draft = None;
        st.selected = None;
        st.dragging = None;
        st.chain_mode = false;
        st.apply_confirm = false;
        st.unsaved = true;
        st.rev += 1;
        // Every bone index the app held belonged to the old skeleton.
        self.abandon_clip_edits(None);
        self.stacks.clear();
        self.active_stack = None;
        self.bone_edits.clear();
        self.kinematics.bone_overrides.clear();
        self.kinematics.pinned.clear();
        self.production_ui.last_mapping.clear();
        self.selected_keys.clear();
        self.pose_clipboard = None;
        self.render_opts.ghost_bone_filter = None;
        self.history.record("리그 적용", UndoStep::Model(Box::new(before)));
        self.side_seen = None;
        self.init_model_helpers();
        self.select_single_bone(None);
        // Each prop stays on the bone of the same name, so a shield does not end up in the sword hand.
        let fallback = self.new_prop_socket();
        let model = self.model.as_ref();
        for prop in &mut self.attached_props {
            prop.socket_bone = old_bones
                .get(prop.socket_bone)
                .and_then(|name| model?.skeleton.find_bone_by_name(name))
                .unwrap_or(fallback);
        }
        self.sync_working_pose();
        self.status_msg = format!(
            "리그 적용: 본 {bones}개, 자동 가중치 완료. '가중치 칠하기'로 다듬고 프로젝트를 저장하세요."
        );
    }

    /// Left mouse in the viewport while placing joints (drag, click to add) or painting weights.
    fn rig_viewport_input(
        &mut self,
        ctx: &egui::Context,
        response: &egui::Response,
        rect: egui::Rect,
        view_proj: Mat4,
        painter: &egui::Painter,
        skin_mats: &[Mat4],
    ) {
        let Some(model) = self.model.as_ref() else {
            return;
        };
        let rmin = Vec2::new(rect.min.x, rect.min.y);
        let rsize = Vec2::new(rect.width(), rect.height());
        let to_screen = |p: Vec3| {
            project_point(p, view_proj, rmin, rsize).map(|(s, _)| egui::pos2(s.x, s.y))
        };
        let ray = |p: egui::Pos2| screen_ray(Vec2::new(p.x, p.y), rmin, rsize, view_proj);
        let alt = ctx.input(|i| i.modifiers.alt);
        let primary = egui::PointerButton::Primary;
        let view_dir = (self.camera.target - self.camera.eye()).normalize_or_zero();
        let size = (model.bounds_max - model.bounds_min).length().max(1e-6);
        let st = &mut self.rig_ui;

        if let Some(draft) = st.draft.as_mut() {
            let screen: Vec<Option<egui::Pos2>> = draft.joints.iter().map(|j| to_screen(j.pos)).collect();
            for (j, a) in draft.joints.iter().zip(&screen) {
                if let (Some(p), Some(a)) = (j.parent, a) {
                    if let Some(b) = screen[p] {
                        painter.line_segment([b, *a], egui::Stroke::new(2.0, egui::Color32::from_rgb(220, 220, 230)));
                    }
                }
            }
            for (i, (j, a)) in draft.joints.iter().zip(&screen).enumerate() {
                let Some(a) = *a else { continue };
                let selected = st.selected == Some(i);
                let fill = if selected {
                    egui::Color32::from_rgb(255, 214, 60)
                } else if j.deform {
                    egui::Color32::from_rgb(70, 200, 255)
                } else {
                    egui::Color32::from_gray(140)
                };
                painter.circle_filled(a, 6.0, fill);
                painter.circle_stroke(a, 6.0, egui::Stroke::new(1.0, egui::Color32::BLACK));
                if selected {
                    painter.text(
                        a + egui::vec2(9.0, -9.0),
                        egui::Align2::LEFT_BOTTOM,
                        &j.name,
                        egui::FontId::proportional(13.0),
                        egui::Color32::WHITE,
                    );
                }
            }
            let pick = |p: egui::Pos2| {
                screen
                    .iter()
                    .enumerate()
                    .filter_map(|(i, s)| s.map(|s| (i, s.distance(p))))
                    .filter(|&(_, d)| d <= 10.0)
                    .min_by(|a, b| a.1.total_cmp(&b.1))
                    .map(|(i, _)| i)
            };

            if std::mem::take(&mut st.center_depth_request) {
                let eye = self.camera.eye();
                let moved = st.selected.and_then(|i| draft.joints.get(i).map(|j| (i, j.pos))).and_then(|(i, pos)| {
                    let dir = (pos - eye).normalize_or_zero();
                    if dir == Vec3::ZERO {
                        return None;
                    }
                    let rest = skinned_positions(model, skin_mats);
                    let near = (pos - eye).length();
                    interior_point_near(&ray_crossings(model, &rest, eye, dir), eye, dir, near).map(|p| (i, p))
                });
                match moved {
                    Some((i, p)) => {
                        let mirror_x = draft
                            .mirror_x
                            .unwrap_or((model.bounds_min.x + model.bounds_max.x) * 0.5);
                        draft.move_joint(i, p, st.mirror.then_some(mirror_x));
                        self.status_msg = "관절을 메시 안쪽 가운데로 옮겼습니다.".to_string();
                    }
                    None => {
                        self.status_msg =
                            "관절 뒤로 메시가 보이지 않습니다. 관절이 메시 위에 보이게 돌려 보세요.".to_string()
                    }
                }
            }
            if !alt && response.drag_started_by(primary) {
                st.dragging = ctx.input(|i| i.pointer.press_origin()).and_then(pick);
                if st.dragging.is_some() {
                    st.selected = st.dragging;
                }
            }
            if let Some(i) = st.dragging {
                // Drag in the plane facing the camera through the joint; depth stays put unless
                // the joint snaps to the middle of the mesh under the pointer.
                if let Some((o, d)) = response.interact_pointer_pos().and_then(ray) {
                    let denom = d.dot(view_dir);
                    if let Some(j) = draft.joints.get(i).filter(|_| denom.abs() > 1e-6) {
                        let t_plane = (j.pos - o).dot(view_dir) / denom;
                        // Only when the pointer moved: the ray test scans every triangle.
                        let moved = response.drag_delta() != egui::Vec2::ZERO;
                        let inside = if st.snap_inside && moved {
                            let rest = st
                                .drag_rest
                                .get_or_insert_with(|| skinned_positions(model, skin_mats));
                            interior_point_near(&ray_crossings(model, rest, o, d), o, d, t_plane)
                        } else {
                            None
                        };
                        if moved || !st.snap_inside {
                            let to = inside.unwrap_or(o + d * t_plane);
                            let mirror_x = draft
                                .mirror_x
                                .unwrap_or((model.bounds_min.x + model.bounds_max.x) * 0.5);
                            draft.move_joint(i, to, st.mirror.then_some(mirror_x));
                        }
                    }
                }
                if response.drag_stopped() {
                    st.dragging = None;
                    st.drag_rest = None;
                }
            }
            if !alt && response.clicked_by(primary) {
                if let Some(pos) = response.interact_pointer_pos() {
                    if let Some(i) = pick(pos) {
                        st.selected = Some(i);
                    } else if st.chain_mode {
                        let rest = skinned_positions(model, skin_mats);
                        let inside = ray(pos)
                            .and_then(|(o, d)| interior_point(&ray_hits(model, &rest, o, d), o, d));
                        match inside {
                            Some(p) => {
                                let i = draft.add_joint(&st.chain_name, st.selected, p);
                                st.selected = Some(i);
                            }
                            None => self.status_msg = "관절은 메시 위를 클릭해서 넣습니다.".to_string(),
                        }
                    } else {
                        st.selected = None;
                    }
                }
            }
            return;
        }

        // Weight painting on the mesh as it is posed now.
        let Some(bone) = self.render_opts.selected_bone else {
            return;
        };
        let Some(pos) = response.hover_pos().or_else(|| response.interact_pointer_pos()) else {
            return;
        };
        let posed = skinned_positions(model, skin_mats);
        let hit = ray(pos).and_then(|(o, d)| ray_hits(model, &posed, o, d).first().map(|&t| o + d * t));
        let radius = st.brush_size * size;
        if let Some(h) = hit {
            if let (Some(c), Some(e)) = (to_screen(h), to_screen(h + view_dir.any_orthonormal_vector() * radius)) {
                painter.circle_stroke(c, c.distance(e), egui::Stroke::new(1.5, egui::Color32::WHITE));
            }
        }
        let start = !alt && (response.drag_started_by(primary) || response.clicked_by(primary));
        let stroke = start || (!alt && response.dragged_by(primary));
        let stop = response.drag_stopped() || response.clicked_by(primary);
        if !stroke && !stop {
            return;
        }
        let model = self.model.as_mut().expect("checked above");
        let st = &mut self.rig_ui;
        // Snapshot on press even off the mesh: the drag may reach the mesh later.
        if start {
            let snap: WeightSnapshot = model
                .primitives
                .iter()
                .map(|p| p.vertices.iter().map(|v| (v.joints, v.weights)).collect())
                .collect();
            st.stroke_before = Some(snap);
            st.last_dab = None;
        }
        // Space the dabs by distance, not by frame, so the stroke does not depend on frame rate.
        if let (Some(h), true) = (hit, stroke) {
            if st.last_dab.map_or(true, |l| l.distance(h) >= radius * 0.3) {
                let (strength, subtract) = (st.brush_strength, st.brush_subtract);
                if paint_weights(model, &posed, h, radius, strength, bone, subtract) > 0 {
                    st.needs_upload = true;
                    st.unsaved = true;
                    st.rev += 1;
                }
                st.last_dab = Some(h);
                ctx.request_repaint();
            }
        }
        if stop {
            let mut changed = Vec::new();
            for (pi, (prim, ws)) in model.primitives.iter().zip(st.stroke_before.take().unwrap_or_default()).enumerate() {
                for (vi, (v, (j, w))) in prim.vertices.iter().zip(ws).enumerate() {
                    if (v.joints, v.weights) != (j, w) {
                        changed.push((pi, vi, j, w));
                    }
                }
            }
            // A stroke that never touched the mesh has nothing to undo.
            if !changed.is_empty() {
                self.history.record("가중치 칠하기", UndoStep::Weights(changed));
            }
            self.bone_hulls = model.compute_bone_local_hulls();
        }
    }

    fn draw_outliner_and_inspector(&mut self, ui: &mut egui::Ui) -> Option<BoneEdit> {
        let mut bone_edit = None;
        // The inspector takes its area first and scrolls inside it, so a long tree can neither push
        // it off the panel nor make the panel taller than its place. It keeps one height for when
        // the preset drawer squeezes the panel and one for when it does not.
        let inspector_max = (ui.available_height() - 170.0).max(90.0);
        egui::Panel::bottom(("bone_inspector", self.preset_drawer.expanded))
            .resizable(true)
            .default_size(235.0)
            .min_size(90.0)
            .max_size(inspector_max)
            .frame(egui::Frame::NONE.inner_margin(egui::Margin { top: 4, ..Default::default() }))
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("bone_inspector_scroll")
                    .auto_shrink([false, false])
                    .show(ui, |ui| self.draw_bone_inspector(ui));
            });
        ui.horizontal_wrapped(|ui| {
            ui.heading(t("본 목록", "Skeleton"));
            if let Some(model) = &self.model {
                let n = model.skeleton.bones.len();
                if ui
                    .selectable_label(self.all_bones_selected, format!("{} ({})", t("전체", "All"), self.prefs.shortcuts.text(Action::SelectAll)))
                    .on_hover_text(format!("전체 본 선택/해제 (단축키: {}). 뷰포트에서는 루트/골반 기준으로 캐릭터 전체를 움직이고, 타임라인에서는 모든 본 키를 함께 편집합니다.", self.prefs.shortcuts.text(Action::SelectAll)))
                    .clicked()
                {
                    self.select_all_bones(!self.all_bones_selected);
                }
                if ui
                    .small_button(t("펼치기", "Expand"))
                    .on_hover_text("스켈레톤 트리의 모든 본을 펼칩니다.")
                    .clicked()
                {
                    set_bone_tree_open(ui.ctx(), n, true);
                }
                if ui
                    .small_button(t("접기", "Collapse"))
                    .on_hover_text("스켈레톤 트리의 모든 본을 접습니다.")
                    .clicked()
                {
                    set_bone_tree_open(ui.ctx(), n, false);
                }
            }
        });
        ui.horizontal(|ui| {
            ui.label(t("찾기:", "Search:"));
            let mut ended = ui
                .add(egui::TextEdit::singleline(&mut self.bone_filter).desired_width(135.0))
                .on_hover_text("본 이름으로 필터링합니다.")
                .changed()
                && self.bone_filter.is_empty();
            if !self.bone_filter.is_empty()
                && ui
                    .small_button("X")
                    .on_hover_text("검색어를 지웁니다.")
                    .clicked()
            {
                self.bone_filter.clear();
                ended = true;
            }
            if ended {
                // Back in the tree: open and scroll to the bone found by the search.
                self.revealed_bone = None;
            }
        });
        if let Some(model) = &self.model {
            let sel = self.render_opts.selected_bone.filter(|_| !self.all_bones_selected);
            let sel_name = sel.and_then(|i| model.skeleton.bones.get(i)).map(|b| b.name.clone());
            ui.horizontal(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.new_bone_name)
                        .hint_text(t("새 본 이름", "New bone name"))
                        .desired_width(110.0),
                )
                .on_hover_text("새 본의 이름을 입력합니다.");
                let add = ui
                    .add_enabled(sel.is_some(), egui::Button::new(t("+ 본", "+ Bone")).small())
                    .on_hover_text("선택한 본의 자식으로 새 본을 만듭니다. 메시는 따라 움직이지 않습니다. 키를 찍어 움직이거나 무기 소켓으로 쓰고, 내보내기에도 포함됩니다.")
                    .on_disabled_hover_text("부모가 될 본을 하나 선택하세요.");
                if add.clicked() {
                    if let (Some(p), Some(parent)) = (sel, sel_name.clone()) {
                        // Point it along the parent's +Y (the bone axis in Blender/Mixamo rigs), 5% of the model size long.
                        let len = (model.bounds_max - model.bounds_min).length() * 0.05;
                        let pw = model.skeleton.compute_world_matrices(&model.skeleton.rest_pose())[p];
                        let s = pw.transform_vector3(Vec3::Y).length().max(1e-6);
                        bone_edit = Some(BoneEdit::Add {
                            name: self.new_bone_name.trim().to_string(),
                            parent,
                            rest_local: Transform::new(Vec3::Y * (len / s), Quat::IDENTITY, Vec3::ONE),
                        });
                    }
                }
                let del = ui
                    .add_enabled(sel.is_some(), egui::Button::new(t("- 본", "- Bone")).small())
                    .on_hover_text("선택한 본을 지웁니다. 자식 본과 스킨 가중치는 부모 본으로 옮기고, 자식의 애니메이션은 그대로 유지됩니다.")
                    .on_disabled_hover_text("지울 본을 하나 선택하세요.");
                if del.clicked() {
                    self.bone_remove_confirm = sel_name.clone();
                }
            });
            if let Some(name) = self.bone_remove_confirm.clone() {
                ui.colored_label(
                    egui::Color32::from_rgb(240, 170, 80),
                    format!("'{name}'을 지울까요? 이 본의 키는 사라집니다."),
                );
                ui.horizontal(|ui| {
                    if ui.button(t("삭제", "Delete")).clicked() {
                        bone_edit = Some(BoneEdit::Remove { name });
                    }
                    if ui.button(t("취소", "Cancel")).clicked() {
                        self.bone_remove_confirm = None;
                    }
                });
            }
        }
        ui.separator();

        let (outliner_shift, outliner_ctrl) = ui.ctx().input(|i| {
            (i.modifiers.shift, i.modifiers.ctrl || i.modifiers.command)
        });
        let mut clicks = TreeClicks::default();
        let mut visible_order: Vec<usize> = Vec::new();
        // A bone picked in the viewport or the timeline is opened up and scrolled to here, once.
        let reveal = self
            .render_opts
            .selected_bone
            .filter(|b| !self.all_bones_selected && self.revealed_bone != Some(*b));
        if let (Some(m), Some(b)) = (&self.model, reveal) {
            // Snap open: a row in a branch that is still unfolding cannot be scrolled to.
            ui.ctx().clear_animations();
            let mut up = m.skeleton.bones.get(b).and_then(|x| x.parent);
            while let Some(parent) = up {
                let mut st = egui::collapsing_header::CollapsingState::load_with_default_open(
                    ui.ctx(),
                    bone_tree_id(parent),
                    parent < 4,
                );
                st.set_open(true);
                st.store(ui.ctx());
                up = m.skeleton.bones[parent].parent;
            }
        }
        self.revealed_bone = self.render_opts.selected_bone;
        // Both ways: a deep row with a long name scrolls sideways instead of widening the panel.
        egui::ScrollArea::both()
            .id_salt("bone_tree_scroll")
            .auto_shrink([false, false])
            .min_scrolled_height(0.0)
            .show(ui, |ui| {
                // A deep bone's name stays on one line and scrolls sideways.
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
                if let Some(model) = &self.model {
                    let filter = self.bone_filter.trim().to_ascii_lowercase();
                    let active_bone = self.render_opts.selected_bone;
                    let selected_bones = &self.render_opts.selected_bones;
                    let all_sel = self.all_bones_selected;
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
                                active_bone,
                                selected_bones,
                                all_sel,
                                reveal,
                                &self.prefs.shortcuts,
                                &mut visible_order,
                                &mut clicks,
                            );
                        }
                    } else {
                        for (i, b) in model.skeleton.bones.iter().enumerate() {
                            if b.name.to_ascii_lowercase().contains(&filter) {
                                visible_order.push(i);
                                let sel = all_sel || active_bone == Some(i) || selected_bones.contains(&i);
                                let multi = !all_sel && selected_bones.len() > 1;
                                let label = if multi && active_bone == Some(i) {
                                    format!("★ {}", b.name)
                                } else {
                                    b.name.clone()
                                };
                                bone_row(ui, i, sel, label, reveal, &self.prefs.shortcuts, &mut clicks);
                            }
                        }
                    }
                } else {
                    ui.label(t("로드된 모델이 없습니다.", "No model loaded."));
                }
            });

        if let Some(b) = clicks.menu_on.filter(|b| !self.is_bone_selected(*b)) {
            self.select_single_bone(Some(b));
        }
        if let Some(action) = clicks.action {
            let ctx = ui.ctx().clone();
            self.run_action(action, &ctx);
        }
        if let Some(clicked) = clicks.picked {
            if outliner_ctrl {
                self.toggle_bone_selection(clicked);
            } else if outliner_shift {
                if let Some(anchor) = self.last_outliner_bone.or(self.render_opts.selected_bone) {
                    if let (Some(a), Some(b)) = (
                        visible_order.iter().position(|&x| x == anchor),
                        visible_order.iter().position(|&x| x == clicked),
                    ) {
                        let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
                        let range = visible_order[lo..=hi].to_vec();
                        self.add_bones_to_selection(&range, Some(clicked));
                        self.last_outliner_bone = Some(clicked);
                    } else {
                        self.toggle_bone_selection(clicked);
                    }
                } else {
                    self.toggle_bone_selection(clicked);
                }
            } else if !self.all_bones_selected
                && self.render_opts.selected_bones.len() == 1
                && self.render_opts.selected_bone == Some(clicked)
            {
                self.select_single_bone(None);
            } else {
                self.select_single_bone(Some(clicked));
            }
        }
        bone_edit
    }

    /// The selected bone's buttons, its numbers and its joint limit.
    fn draw_bone_inspector(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.heading(t("본 정보", "Bone Inspector"));
            if self.has_any_bone_selected() {
                if ui
                    .small_button(t("선택 풀기", "Deselect"))
                    .on_hover_text(format!("본 선택을 해제합니다 (단축키: {} / 뷰포트 빈 공간 클릭)", self.prefs.shortcuts.text(Action::Deselect)))
                    .clicked()
                {
                    self.select_single_bone(None);
                }
            }
            if let Some(bi) = self.render_opts.selected_bone {
                if ui
                    .small_button(t("반대쪽", "L↔R"))
                    .on_hover_text(format!("좌우 반대쪽 대칭 본으로 선택을 전환합니다 (단축키: {})", self.prefs.shortcuts.text(Action::MirrorBone)))
                    .clicked()
                {
                    self.select_mirror_bone();
                }
                if ui
                    .small_button(t("부모", "↑P"))
                    .on_hover_text(format!("부모 본 선택 (단축키: {})", self.prefs.shortcuts.text(Action::ParentBone)))
                    .clicked()
                {
                    self.select_parent_bone();
                }
                if ui
                    .small_button(t("자식", "↓C"))
                    .on_hover_text(format!("첫 번째 자식 본 선택 (단축키: {})", self.prefs.shortcuts.text(Action::ChildBone)))
                    .clicked()
                {
                    self.select_child_bone();
                }
                if ui
                    .small_button(t("화면 가운데로", "Focus"))
                    .on_hover_text(format!("선택한 본을 뷰포트 중앙으로 포커스합니다 (단축키: {})", self.prefs.shortcuts.text(Action::FocusBone)))
                    .clicked()
                {
                    self.focus_selected_bone();
                }
                if ui
                    .small_button(t("기본 자세로", "Reset"))
                    .on_hover_text(format!("선택한 본(들)의 위치·회전·크기를 기본(Rest) 포즈로 되돌립니다 (하나씩: 위치 {}, 회전 {}, 크기 {}).", self.prefs.shortcuts.text(Action::ResetLocation), self.prefs.shortcuts.text(Action::ResetRotation), self.prefs.shortcuts.text(Action::ResetScale)))
                    .clicked()
                {
                    let _ = bi;
                    self.reset_transform_channels(true, true, true, false);
                }
            }
            if self.model.is_some()
                && ui
                    .small_button(t("전신 기본 자세로", "Reset All"))
                    .on_hover_text("현재 프레임의 전신 포즈를 기본(Rest) 포즈로 초기화합니다.")
                    .clicked()
            {
                self.reset_transform_channels(true, true, true, true);
            }
        });

        let inspect_bone = self.effective_gizmo_bone();
        if self.all_bones_selected {
            ui.small(t("★ 전체 본 선택됨 (루트/골반 기준 전체 이동 · 타임라인 전체 키 편집)", "★ All bones selected (moves the whole body, edits every key)"));
        } else if self.render_opts.selected_bones.len() > 1 {
            ui.small(format!(
                "★ {}개 본 선택됨 (기즈모 동시 조작 · 수치 입력은 활성 본 기준)",
                self.render_opts.selected_bones.len()
            ));
        }
        if let (Some(model), Some(bi)) = (&self.model, inspect_bone) {
            if let (Some(bone), Some(&cur_tf)) =
                (model.skeleton.bones.get(bi), self.working_pose.get(bi))
            {
                let body = read_body(&model.skeleton);
                let part_group = body.parts[bi];
                let cur_mode = self.kinematics.mode_for_bone(&model.skeleton, bi);
                let free = self.kinematics.free_move;
                ui.horizontal_wrapped(|ui| {
                    ui.label(&bone.name);
                    ui.small(format!("[{}]", part_name(part_group, body.four_legged)));
                    if ui
                        .selectable_label(!free && cur_mode == KinematicMode::Fk, "FK")
                        .on_hover_text("이 부위를 FK 모드로 전환합니다.")
                        .clicked()
                    {
                        if part_group == BodyPartGroup::Other {
                            self.kinematics.bone_overrides.insert(bi, KinematicMode::Fk);
                            self.kinematics.free_move = false;
                        } else {
                            self.kinematics.bone_overrides.remove(&bi);
                            self.kinematics.set_group_mode(part_group, KinematicMode::Fk);
                        }
                    }
                    if ui
                        .selectable_label(!free && cur_mode == KinematicMode::Ik, "IK")
                        .on_hover_text("이 부위를 IK 모드로 전환합니다.")
                        .clicked()
                    {
                        if part_group == BodyPartGroup::Other {
                            self.kinematics.bone_overrides.insert(bi, KinematicMode::Ik);
                            self.kinematics.free_move = false;
                        } else {
                            self.kinematics.bone_overrides.remove(&bi);
                            self.kinematics.set_group_mode(part_group, KinematicMode::Ik);
                        }
                        self.gizmo.mode = GizmoMode::Translate;
                    }
                    if let Some(limb) = body.limb_of(bi) {
                        let mut pinned = self.kinematics.pinned.contains(&limb.end());
                        if ui
                            .checkbox(&mut pinned, t("고정", "Pin"))
                            .on_hover_text("다른 부위를 움직여도 이 팔다리의 끝은 지금 자리에 남습니다.")
                            .changed()
                        {
                            set_pinned(&mut self.kinematics.pinned, [limb.end()], pinned);
                        }
                    }
                });
                let mut tf = cur_tf;
                let rot_id = egui::Id::unique(("bone rotation", bi));
                let mut deg = euler_deg(ui, rot_id, tf.rotation);
                let mut any_changed = false;
                let mut rot_changed = false;

                egui::Grid::new("bone_trs_grid").num_columns(4).spacing([4.0, 4.0]).show(ui, |ui| {
                    ui.label(t("위치", "T"));
                    for v in [&mut tf.translation.x, &mut tf.translation.y, &mut tf.translation.z] {
                        let r = ui.add(egui::DragValue::new(v).speed(0.005).fixed_decimals(3));
                        any_changed |= r.changed();
                    }
                    ui.end_row();

                    ui.label(t("회전", "R"));
                    for v in &mut deg {
                        let r = num_box(ui, "", egui::DragValue::new(v).speed(0.5).fixed_decimals(1), "°");
                        if r.changed() {
                            rot_changed = true;
                            any_changed = true;
                        }
                    }
                    ui.end_row();

                    ui.label(t("크기", "S"));
                    for v in [&mut tf.scale.x, &mut tf.scale.y, &mut tf.scale.z] {
                        let r = ui.add(
                            egui::DragValue::new(v)
                                .speed(0.01)
                                .range(0.05..=10.0)
                                .fixed_decimals(3),
                        );
                        any_changed |= r.changed();
                    }
                    ui.end_row();
                });

                if rot_changed {
                    tf.rotation = keep_euler(ui, rot_id, deg);
                }

                if any_changed {
                    self.ensure_active_stack();
                    self.record_run(("bone trs", bi), "본 위치·회전·크기");
                    self.stop_playing();
                    if let Some(skel) = self.model.as_ref().map(|m| m.skeleton.clone()) {
                        let mut next = self.working_pose.clone();
                        next[bi] = tf;
                        let next = self.with_symmetry(&skel, &self.working_pose, next, &[bi], bi);
                        self.apply_pose_diff_to_working_and_key(&skel, &next);
                    }
                    self.apply_floor_to_working_pose(Some(bi));
                }
            }
        } else {
            ui.label(t("본을 클릭하면 위치·회전·크기를 고칠 수 있습니다.", "Click a bone to edit its position, rotation and scale."));
        }
        if let Some(bi) = inspect_bone {
            self.draw_joint_limit_editor(ui, bi);
        }
    }

    /// Lets the user replace the name-based joint limit of one bone (used by IK and ragdoll).
    fn draw_joint_limit_editor(&mut self, ui: &mut egui::Ui, bi: usize) {
        let Some(name) = self
            .model
            .as_ref()
            .and_then(|m| m.skeleton.bones.get(bi))
            .map(|b| b.name.clone())
        else {
            return;
        };
        let custom = anim_core::joint_limit_overrides().get(&name).copied();
        let guess = anim_core::infer_joint_limit(&name);
        let free = anim_core::JointLimit {
            min_deg: glam::Vec3::splat(-180.0),
            max_deg: glam::Vec3::splat(180.0),
        };
        egui::CollapsingHeader::new(t("관절 각도 제한", "Joint Limit"))
            .id_salt("joint_limit_editor")
            .default_open(false)
            .show(ui, |ui| {
                ui.small(match (custom, guess) {
                    (Some(_), _) => "직접 설정한 값 사용 중 (IK·래그돌·자가충돌에 적용)",
                    (None, Some(_)) => "본 이름으로 추정한 값입니다. 팔다리를 IK로 끌 때는 직접 고친 값만 지킵니다.",
                    (None, None) => "제한 없음 (본 이름으로 추정되지 않는 본)",
                });
                let mut lim = custom.or(guess).unwrap_or(free);
                let mut changed = false;
                egui::Grid::new(("joint_limit_grid", bi)).num_columns(3).show(ui, |ui| {
                    ui.label("");
                    ui.label(t("최소°", "Min°"));
                    ui.label(t("최대°", "Max°"));
                    ui.end_row();
                    for (axis, label) in [(0usize, "X"), (1, "Y"), (2, "Z")] {
                        ui.label(label);
                        changed |= ui
                            .add(
                                egui::DragValue::new(&mut lim.min_deg[axis])
                                    .speed(1.0)
                                    .range(-180.0..=180.0),
                            )
                            .changed();
                        changed |= ui
                            .add(
                                egui::DragValue::new(&mut lim.max_deg[axis])
                                    .speed(1.0)
                                    .range(-180.0..=180.0),
                            )
                            .changed();
                        ui.end_row();
                    }
                });
                if changed {
                    for a in 0..3 {
                        if lim.min_deg[a] > lim.max_deg[a] {
                            lim.max_deg[a] = lim.min_deg[a];
                        }
                    }
                    anim_core::set_joint_limit_override(&name, Some(lim));
                }
                ui.horizontal_wrapped(|ui| {
                    if custom.is_some()
                        && ui
                            .small_button(t("기본값으로", "Reset"))
                            .on_hover_text("직접 설정한 값을 지우고 본 이름으로 추정한 값으로 되돌립니다.")
                            .clicked()
                    {
                        anim_core::set_joint_limit_override(&name, None);
                    }
                    if ui
                        .small_button(t("제한 없음", "No Limit"))
                        .on_hover_text("이 본은 각도 제한 없이 움직이게 합니다.")
                        .clicked()
                    {
                        anim_core::set_joint_limit_override(&name, Some(free));
                    }
                });
                ui.small(t("각도는 기본(Rest) 포즈 기준 오일러 XYZ입니다. 프로젝트 파일에 함께 저장됩니다.", "Angles are Euler XYZ from the rest pose, saved with the project."));
            });
    }

    fn draw_layers_panel(&mut self, ui: &mut egui::Ui) {
        let edited = |app: &Self| app.current_stack().map(|s| (s.active_layer, s.layers.len()));
        let before = edited(self);
        egui::ScrollArea::vertical()
            .id_salt("right_panel_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.heading(t("애니메이션 레이어", "Animation Layers"));
                let has_stack = self.active_stack.is_some();
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add_enabled(self.model.is_some(), egui::Button::new(t("+ 더하기 레이어", "+ Additive")))
                        .on_hover_text("기존 애니메이션 위에 보정량(델타)을 덧붙이는 비파괴 레이어를 추가합니다.")
                        .on_disabled_hover_text("먼저 모델을 불러오세요.")
                        .clicked()
                    {
                        self.ensure_active_stack();
                        self.record_history("더하기 레이어 추가");
                        if let Some(st) = self.current_stack_mut() {
                            let n = st.layers.len() + 1;
                            st.add_layer(format!("Additive_{n}"), LayerMode::Additive);
                        }
                        self.sync_working_pose();
                    }
                    if ui
                        .add_enabled(self.model.is_some(), egui::Button::new(t("+ 덮어쓰기 레이어", "+ Override")))
                        .on_hover_text("기존 포즈를 덮어쓰는 비파괴 레이어를 추가합니다.")
                        .on_disabled_hover_text("먼저 모델을 불러오세요.")
                        .clicked()
                    {
                        self.ensure_active_stack();
                        self.record_history("덮어쓰기 레이어 추가");
                        if let Some(st) = self.current_stack_mut() {
                            let n = st.layers.len() + 1;
                            st.add_layer(format!("Override_{n}"), LayerMode::Override);
                        }
                        self.sync_working_pose();
                    }
                    let can_bake = self.current_stack().is_some_and(|s| !s.layers.is_empty());
                    if ui
                        .add_enabled(can_bake, egui::Button::new(t("바탕에 합치기", "Bake")))
                        .on_hover_text("모든 활성 레이어를 Base 클립으로 합쳐 확정(베이크)합니다.")
                        .on_disabled_hover_text("베이크할 추가 레이어가 없습니다.")
                        .clicked()
                    {
                        self.record_history("레이어 합치기");
                        if let (Some(skel), Some(idx)) = (
                            self.model.as_ref().map(|m| m.skeleton.clone()),
                            self.active_stack,
                        ) {
                            self.stacks[idx].bake_to_base(&skel);
                            self.sync_working_pose();
                            self.status_msg = "레이어를 바탕 클립에 합쳤습니다.".to_string();
                        }
                    }
                });
                if self.shown(Feature::WorkRange)
                    && ui
                        .checkbox(&mut self.prefs.fence_additive_to_range, t("더하기 레이어는 작업 구간 안에서만 편집", "Additive edits stay inside the work range"))
                        .on_hover_text("타임라인에서 작업 구간의 시작과 끝을 정하면, 더하기 레이어에 키를 찍을 때 구간 양끝에 지금 값을 지키는 키를 자동으로 넣어 구간 밖의 동작이 바뀌지 않게 합니다.")
                        .changed()
                {
                    self.persist_ui_prefs();
                }
                ui.separator();

                if !has_stack {
                    ui.label(t("활성 클립이 없습니다.", "No active clip."));
                    ui.label(t("새 클립을 만들거나 본을 움직이면 자동으로 생성됩니다.", "Add a clip, or move a bone and one is made."));
                } else {
                    let mut layer_changed = false;
                    let mut remove_idx: Option<usize> = None;
                    let mut move_pair: Option<(usize, usize)> = None;
                    let sel_bone = self.render_opts.selected_bone;

                    if let Some(idx) = self.active_stack {
                        let base_sel = self.stacks[idx].active_layer.is_none();
                        let base_name = self.stacks[idx].base.name.clone();
                        if ui
                            .selectable_label(base_sel, format!("{}: {}", t("바탕", "Base"), crate::lang::name_tail(&base_name, 28)))
                            .on_hover_text("원본 Base 클립을 직접 편집 대상으로 선택합니다.")
                            .clicked()
                        {
                            self.stacks[idx].active_layer = None;
                        }
                        ui.separator();

                        let num_layers = self.stacks[idx].layers.len();
                        egui::ScrollArea::vertical()
                            .id_salt("layers_list_scroll")
                            .max_height(f32::INFINITY)
                            .show(ui, |ui| {
                                for li in (0..num_layers).rev() {
                                    let is_active = self.stacks[idx].active_layer == Some(li);
                                    let mode_tag = match self.stacks[idx].layers[li].mode {
                                        LayerMode::Additive => t("더하기", "ADD"),
                                        LayerMode::Override => t("덮어쓰기", "OVR"),
                                    };
                                    let mut enabled = self.stacks[idx].layers[li].enabled;
                                    let mut weight = self.stacks[idx].layers[li].weight;
                                    let mask_len = self.stacks[idx].layers[li].bone_mask.len();

                                    ui.group(|ui| {
                                        ui.horizontal(|ui| {
                                            if ui
                                                .checkbox(&mut enabled, "")
                                                .on_hover_text("이 레이어 적용 켜기/끄기")
                                                .changed()
                                            {
                                                let before = self.stacks[idx].clone();
                                                self.record_clip("레이어 켜기·끄기", before);
                                                self.stacks[idx].layers[li].enabled = enabled;
                                                layer_changed = true;
                                            }
                                            if ui
                                                .selectable_label(is_active, mode_tag)
                                                .on_hover_text("클릭해 이 레이어를 편집 대상으로 활성화합니다.")
                                                .clicked()
                                            {
                                                self.stacks[idx].active_layer = Some(li);
                                            }
                                            let mut name = self.stacks[idx].layers[li].name.clone();
                                            if ui
                                                .add(egui::TextEdit::singleline(&mut name).desired_width(92.0))
                                                .on_hover_text("레이어 이름을 직접 수정할 수 있습니다.")
                                                .changed()
                                            {
                                                self.record_run(("layer name", li), "레이어 이름");
                                                self.stacks[idx].layers[li].name = name;
                                            }
                                            ui.with_layout(
                                                egui::Layout::right_to_left(egui::Align::Center),
                                                |ui| {
                                                    if ui
                                                        .small_button("X")
                                                        .on_hover_text("이 레이어를 삭제합니다.")
                                                        .clicked()
                                                    {
                                                        remove_idx = Some(li);
                                                    }
                                                    if ui
                                                        .add_enabled(
                                                            li > 0,
                                                            egui::Button::new("▼").small(),
                                                        )
                                                        .on_hover_text("레이어 적용 순서를 아래로 내립니다.")
                                                        .on_disabled_hover_text("이미 가장 아래 레이어입니다.")
                                                        .clicked()
                                                    {
                                                        move_pair = Some((li, li - 1));
                                                    }
                                                    if ui
                                                        .add_enabled(
                                                            li + 1 < num_layers,
                                                            egui::Button::new("▲").small(),
                                                        )
                                                        .on_hover_text("레이어 적용 순서를 위로 올립니다.")
                                                        .on_disabled_hover_text("이미 가장 위 레이어입니다.")
                                                        .clicked()
                                                    {
                                                        move_pair = Some((li, li + 1));
                                                    }
                                                },
                                            );
                                        });
                                        let slider_resp = ui
                                            .add(
                                                egui::Slider::new(&mut weight, 0.0..=1.0)
                                                    .text(t("세기", "Weight"))
                                                    .fixed_decimals(2),
                                            )
                                            .on_hover_text("레이어 영향 강도(가중치 0.00~1.00)");
                                        if slider_resp.changed() {
                                            self.record_run(("layer weight", li), "레이어 세기");
                                            self.stacks[idx].layers[li].weight = weight;
                                            layer_changed = true;
                                        }

                                        ui.horizontal(|ui| {
                                            let mask_txt = if mask_len == 0 {
                                                t("적용 본: 전체", "Mask: all").to_string()
                                            } else {
                                                format!("{}: {mask_len}", t("적용 본", "Mask bones"))
                                            };
                                            ui.small(mask_txt);
                                            if ui
                                                .add_enabled(
                                                    sel_bone.is_some(),
                                                    egui::Button::new(t("선택한 본만", "Mask to Selection")).small(),
                                                )
                                                .on_hover_text("이 레이어가 선택한 본(들)과 그 자식 본(예: 상체/왼팔)에만 적용되도록 마스크를 설정합니다.")
                                                .on_disabled_hover_text("마스크 기준이 될 본을 먼저 선택하세요.")
                                                .clicked()
                                            {
                                                if let Some(skel) =
                                                    self.model.as_ref().map(|m| m.skeleton.clone())
                                                {
                                                    let mask = self.collect_selected_subtrees(&skel);
                                                    if !mask.is_empty() {
                                                        let before = self.stacks[idx].clone();
                                                        self.record_clip("레이어 적용 본", before);
                                                        self.stacks[idx].layers[li].bone_mask = mask;
                                                        layer_changed = true;
                                                    }
                                                }
                                            }
                                            if mask_len > 0
                                                && ui
                                                    .small_button(t("전체 본", "All Bones"))
                                                    .on_hover_text("레이어 본 마스크를 해제해 전체 본에 적용합니다.")
                                                    .clicked()
                                            {
                                                let before = self.stacks[idx].clone();
                                                self.record_clip("레이어 적용 본 전체로", before);
                                                self.stacks[idx].layers[li].bone_mask.clear();
                                                layer_changed = true;
                                            }
                                        });

                                        // Time range the layer acts in, and weight keys over time.
                                        ui.horizontal_wrapped(|ui| {
                                            let range = self.stacks[idx].layers[li].active_range;
                                            let range_txt = match range {
                                                Some((a, b)) => {
                                                    let fps = f64::from(self.stacks[idx].fps().max(1.0));
                                                    format!("{}: {} ~ {}", t("구간", "Range"), frames_txt(a, fps), frames_txt(b, fps))
                                                }
                                                None => t("구간: 전체", "Range: all").to_string(),
                                            };
                                            ui.small(range_txt).on_hover_text(
                                                "이 구간 밖에서는 레이어가 꺼져 아래 레이어 애니메이션이 그대로 보입니다.",
                                            );
                                            if ui
                                                .small_button(t("작업 구간으로", "Use Work Range"))
                                                .on_hover_text("레이어 적용 구간을 타임라인의 작업 구간으로 정합니다.")
                                                .clicked()
                                            {
                                                let before = self.stacks[idx].clone();
                                                self.record_clip("레이어 구간", before);
                                                let (a, b) = (self.work_start.min(self.work_end), self.work_start.max(self.work_end));
                                                self.stacks[idx].layers[li].active_range = Some((a, b));
                                                layer_changed = true;
                                            }
                                            if range.is_some()
                                                && ui
                                                    .small_button(t("전체 구간", "Whole Clip"))
                                                    .on_hover_text("구간 제한을 풀어 타임라인 전체에 적용합니다.")
                                                    .clicked()
                                            {
                                                let before = self.stacks[idx].clone();
                                                self.record_clip("레이어 구간 전체로", before);
                                                self.stacks[idx].layers[li].active_range = None;
                                                layer_changed = true;
                                            }
                                            let key_count = self.stacks[idx].layers[li].weight_keys.len();
                                            ui.small(format!("{} {key_count}", t("세기 키", "Weight keys")));
                                            for (label, factor, tip) in [
                                                ("0", 0.0_f32, "현재 시간에 가중치 0 키를 넣습니다 (페이드 시작·끝점)."),
                                                ("1", 1.0_f32, "현재 시간에 가중치 1 키를 넣습니다 (W 슬라이더 값 그대로)."),
                                            ] {
                                                if ui.small_button(format!("{}{label}", t("세기 ", "W"))).on_hover_text(tip).clicked() {
                                                    let before = self.stacks[idx].clone();
                                                    self.record_clip("세기 키", before);
                                                    let t = self.play_time;
                                                    self.stacks[idx].layers[li].set_weight_key(t, factor);
                                                    layer_changed = true;
                                                }
                                            }
                                            if key_count > 0
                                                && ui
                                                    .small_button(t("세기 키 지우기", "Clear Weight Keys"))
                                                    .on_hover_text("가중치 키를 모두 지워 고정 가중치로 되돌립니다.")
                                                    .clicked()
                                            {
                                                let before = self.stacks[idx].clone();
                                                self.record_clip("세기 키 지우기", before);
                                                self.stacks[idx].layers[li].weight_keys.clear();
                                                layer_changed = true;
                                            }
                                        });
                                    })
                                    .response
                                    .container_context_menu(|ui| {
                                        if ui
                                            .button(t("이 레이어 편집하기", "Edit This Layer"))
                                            .on_hover_text("이 레이어를 현재 편집 대상으로 선택합니다.")
                                            .clicked()
                                        {
                                            self.stacks[idx].active_layer = Some(li);
                                        }
                                        if ui
                                            .add_enabled(li + 1 < num_layers, egui::Button::new(t("위로 올리기", "Move Up")))
                                            .on_hover_text("레이어 적용 순서를 위로 올립니다.")
                                            .on_disabled_hover_text("이미 가장 위 레이어입니다.")
                                            .clicked()
                                        {
                                            move_pair = Some((li, li + 1));
                                        }
                                        if ui
                                            .add_enabled(li > 0, egui::Button::new(t("아래로 내리기", "Move Down")))
                                            .on_hover_text("레이어 적용 순서를 아래로 내립니다.")
                                            .on_disabled_hover_text("이미 가장 아래 레이어입니다.")
                                            .clicked()
                                        {
                                            move_pair = Some((li, li - 1));
                                        }
                                        ui.separator();
                                        if ui
                                            .button(t("지우기", "Delete"))
                                            .on_hover_text("이 레이어를 삭제합니다.")
                                            .clicked()
                                        {
                                            remove_idx = Some(li);
                                        }
                                    });
                                }
                            });
                    }

                    if let Some((a, b)) = move_pair {
                        self.record_history("레이어 순서");
                        if let Some(st) = self.current_stack_mut() {
                            if a < st.layers.len() && b < st.layers.len() {
                                st.layers.swap(a, b);
                                if st.active_layer == Some(a) {
                                    st.active_layer = Some(b);
                                } else if st.active_layer == Some(b) {
                                    st.active_layer = Some(a);
                                }
                            }
                        }
                        layer_changed = true;
                    }
                    if let Some(li) = remove_idx {
                        self.record_history("레이어 지우기");
                        if let Some(st) = self.current_stack_mut() {
                            st.remove_layer(li);
                        }
                        layer_changed = true;
                    }
                    if layer_changed {
                        self.sync_working_pose();
                    }
                }

            });
        if edited(self) != before {
            // The selected keys were keys of the layer edited until now.
            self.selected_keys.clear();
        }
    }

    fn draw_humanize_section(&mut self, ui: &mut egui::Ui) {
        egui::CollapsingHeader::new(t("자연스럽게", "Humanize")).id_salt("polish_humanize").show(ui, |ui| {
            ui.label("컷마다 찍은 포즈를 사람처럼 풀어 줍니다. 결과는 \"Humanize\" 레이어에 들어가고 원본 키는 그대로입니다.");
            let c = &mut self.humanize_cfg;
            ui.checkbox(&mut c.smooth_spacing, t("가속·감속 넣기", "Smooth Spacing"))
                .on_hover_text("키 사이를 같은 속도로 직선 이동하지 않고, 커브 에디터에 보이는 Auto 곡선대로 천천히 출발해 천천히 멈춥니다.");
            ui.horizontal(|ui| {
                ui.checkbox(&mut c.overlap, t("늦게 따라오기", "Overlap"))
                    .on_hover_text("척추 → 목 → 머리, 어깨 → 팔 → 손 순서로 관절마다 조금씩 늦게 따라옵니다. 발이 미끄러지지 않게 다리는 제외합니다.");
                ui.add_enabled_ui(c.overlap, |ui| {
                    num_box(
                        ui,
                        "",
                        egui::DragValue::new(&mut c.overlap_frames)
                            .speed(0.05)
                            .range(0.0..=3.0)
                            .max_decimals(2),
                        t("프레임/관절", "f/joint"),
                    )
                })
                .inner
                .on_hover_text("관절 하나당 늦어지는 프레임 수. 골반에서 멀수록 쌓입니다 (최대 6관절).");
            });
            ui.horizontal(|ui| {
                ui.checkbox(&mut c.life, t("숨쉬기·흔들림", "Life"))
                    .on_hover_text("가만히 있는 포즈에도 숨쉬기, 좌우 체중 이동, 머리·팔의 미세한 흔들림을 넣습니다. 발은 제자리에 고정됩니다.");
                ui.add_enabled_ui(c.life, |ui| {
                    num_box(
                        ui,
                        t("세기", "Strength"),
                        egui::DragValue::new(&mut c.life_strength)
                            .speed(0.05)
                            .range(0.0..=3.0)
                            .max_decimals(2),
                        "",
                    )
                })
                .inner
                .on_hover_text("1이 기본(작게 보이는 정도)입니다.");
            });
            ui.horizontal(|ui| {
                ui.checkbox(&mut c.detwin, t("좌우 어긋나게", "De-twin"))
                    .on_hover_text("오른팔을 왼팔보다 조금 늦게 움직여 양팔이 거울처럼 똑같이 움직이지 않게 합니다.");
                ui.add_enabled_ui(c.detwin, |ui| {
                    num_box(
                        ui,
                        "",
                        egui::DragValue::new(&mut c.detwin_frames)
                            .speed(0.1)
                            .range(0.0..=8.0)
                            .max_decimals(1),
                        t("프레임", "f"),
                    )
                });
            });
            ui.horizontal(|ui| {
                num_box(ui, t("무작위 값", "Seed"), egui::DragValue::new(&mut c.seed), "")
                    .on_hover_text("흔들림 패턴을 바꿉니다. 같은 클립을 여러 캐릭터가 쓸 때 값을 다르게 주면 똑같이 흔들리지 않습니다.");
                ui.checkbox(&mut c.seamless_loop, t("루프에 맞춤", "Fit Loop"))
                    .on_hover_text("반복 재생할 클립이면 켜세요. 끝과 처음이 끊기지 않게 흔들림 주기와 지연을 맞춥니다.");
            });

            let ready = self.model.is_some() && self.active_stack.is_some();
            if !ui
                .add_enabled(ready, egui::Button::new(t("자연스럽게 적용", "Humanize")))
                .on_hover_text("현재 클립에 적용합니다. 다시 누르면 Humanize 레이어를 새로 만듭니다. 포즈를 고친 뒤에는 다시 누르세요. 세기는 레이어 Weight로도 조절할 수 있습니다.")
                .on_disabled_hover_text("먼저 모델과 활성 클립을 준비하세요.")
                .clicked()
            {
                return;
            }
            let Some(skel) = self.model.as_ref().map(|m| m.skeleton.clone()) else {
                return;
            };
            let cfg = self.humanize_cfg.clone();
            self.record_history("자연스럽게");
            match self.current_stack_mut().map(|st| bake_humanize_to_layer(&skel, st, &cfg)) {
                Some(Ok((li, frames))) => {
                    self.sync_working_pose();
                    self.status_msg = format!("자연스럽게 만들기 완료: 레이어 #{li} ({frames}프레임)");
                }
                Some(Err(e)) => {
                    self.drop_last_record();
                    self.status_msg = format!("자연스럽게 만들기 실패: {e}");
                }
                None => {}
            }
        });
    }

    fn draw_cleanup_section(&mut self, ui: &mut egui::Ui) {
        egui::CollapsingHeader::new(t("클립 정리", "Clip Cleanup")).id_salt("polish_cleanup").default_open(true).show(ui, |ui| {
            let has_stack = self.active_stack.is_some();

            self.range_note(ui);
            let ranged = self.work_range_on();
            ui.horizontal_wrapped(|ui| {
                ui.label(t("배속", "Speed"));
                num_box(
                    ui,
                    "",
                    egui::DragValue::new(&mut self.cleanup_speed)
                        .speed(0.05)
                        .range(0.1..=10.0),
                    t("배", "x"),
                )
                .on_hover_text("속도 바꾸기에 쓸 배속 (2.0 = 2배 빠르게, 0.5 = 2배 느리게)");
            });
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add_enabled(has_stack && ranged, egui::Button::new(t("구간만 남기기", "Trim")))
                    .on_hover_text("작업 구간만 남기고 앞뒤를 잘라냅니다. 레이어와 마커도 함께 잘립니다.")
                    .on_disabled_hover_text("활성 클립과 타임라인의 작업 구간이 필요합니다.")
                    .clicked()
                {
                    self.record_history("구간만 남기기");
                    let (s, e) = self.tool_range();
                    if let Some(st) = self.current_stack_mut() {
                        trim_stack(st, s, e);
                    }
                    self.play_time = 0.0;
                    self.reset_clip_view();
                    self.sync_working_pose();
                    self.status_msg = "클립 구간 자르기 완료".to_string();
                }
                if ui
                    .add_enabled(has_stack, egui::Button::new(t("속도 바꾸기", "Retime")))
                    .on_hover_text("적용 구간의 재생 속도를 위의 배속으로 바꿉니다. 레이어와 마커도 함께 옮겨집니다.")
                    .on_disabled_hover_text("활성 클립이 없습니다.")
                    .clicked()
                {
                    self.record_history("속도 바꾸기");
                    let (start, end) = self.tool_range();
                    let seg = RetimeSegment { start, end, speed: self.cleanup_speed };
                    if let Some(st) = self.current_stack_mut() {
                        retime_stack(st, &[seg]);
                    }
                    self.reset_clip_view();
                    if ranged {
                        (self.work_start, self.work_end) = (start, start + (end - start) / self.cleanup_speed);
                    }
                    self.sync_working_pose();
                    self.status_msg = format!("구간 배속 적용 ({:.1}x)", self.cleanup_speed);
                }
                if ui
                    .add_enabled(has_stack, egui::Button::new(t("회전 튐 고치기", "Fix Flips")))
                    .on_hover_text("쿼터니언 부호 반전으로 인한 비정상적인 360° 튐을 자동 정리합니다.")
                    .on_disabled_hover_text("활성 클립이 없습니다.")
                    .clicked()
                {
                    self.record_history("회전 튐 고치기");
                    let mut n = 0;
                    if let Some(st) = self.current_stack_mut() {
                        n = fix_rotation_flips(st.active_clip_mut());
                    }
                    self.sync_working_pose();
                    self.status_msg = format!("쿼터니언 부호 플립 {n}건 정리");
                }
            });

            ui.horizontal_wrapped(|ui| {
                num_box(ui, t("부드럽게: 앞뒤", "Smooth: ±"), egui::DragValue::new(&mut self.cleanup_smooth_radius).range(1..=10), t("프레임", "f"))
                    .on_hover_text("스무딩 반경(앞뒤 프레임 수)");
            });
            // On its own line: a slider does not wrap, so after the box above it widened the whole panel.
            ui.add(
                egui::Slider::new(&mut self.cleanup_smooth_strength, 0.1..=1.0)
                    .text(t("세기", "Strength"))
                    .fixed_decimals(2),
            )
            .on_hover_text("스무딩 강도 (0.1~1.0)");
            ui.horizontal_wrapped(|ui| {
                let any_sel_bone = self.has_any_bone_selected();
                if ui
                    .add_enabled(has_stack && any_sel_bone, egui::Button::new(t("구간 부드럽게", "Smooth Range")))
                    .on_hover_text("선택한 본(들)의 적용 구간 떨림(지터)을 회전 벡터 공간에서 부드럽게 완화합니다.")
                    .on_disabled_hover_text("활성 클립과 스무딩할 본을 선택하세요.")
                    .clicked()
                {
                    let targets = self.effective_selected_bones();
                    if !targets.is_empty() {
                        self.record_history("구간 부드럽게");
                        let ((s, e), r, st_v) = (self.tool_range(), self.cleanup_smooth_radius, self.cleanup_smooth_strength);
                        if let Some(st) = self.current_stack_mut() {
                            for bi in &targets {
                                smooth_bone_range(st.active_clip_mut(), *bi, s, e, r, st_v);
                            }
                        }
                        self.sync_working_pose();
                        self.status_msg = if targets.len() == 1 {
                            "선택 구간 회전·위치 스무딩 완료".to_string()
                        } else {
                            format!("선택 {}개 본 스무딩 완료", targets.len())
                        };
                    }
                }
                if ui
                    .add_enabled(has_stack, egui::Button::new(t("루프 확인", "Check Loop")))
                    .on_hover_text("클립 시작 포즈와 끝 포즈의 위치·회전 오차를 측정합니다.")
                    .on_disabled_hover_text("활성 클립이 없습니다.")
                    .clicked()
                {
                    self.measure_loop();
                }
            });

            ui.separator();
            ui.horizontal_wrapped(|ui| {
                num_box(
                    ui,
                    t("이어 붙일 길이", "Blend"),
                    egui::DragValue::new(&mut self.loop_blend_time)
                        .speed(0.01)
                        .range(0.03..=2.0),
                    "s",
                )
                .on_hover_text("루프 연결 시 클립 끝에서 시작 포즈로 부드럽게 수렴할 블렌드 시간(초)");
                if ui
                    .add_enabled(has_stack, egui::Button::new(t("루프 만들기", "Make Loop")))
                    .on_hover_text("클립 끝 구간을 시작 포즈로 부드럽게 이어 루프 튐을 제거합니다.")
                    .on_disabled_hover_text("활성 클립이 없습니다.")
                    .clicked()
                {
                    if let Some(skel) = self.model.as_ref().map(|m| m.skeleton.clone()) {
                        self.record_history("루프 만들기");
                        let bt = self.loop_blend_time;
                        let (mut n, mut travel) = (0, 0.0);
                        if let Some(st) = self.current_stack_mut() {
                            travel = body_travel(&skel, st).length();
                            n = make_seamless_loop(st, bt);
                        }
                        self.measure_loop();
                        self.sync_working_pose();
                        self.status_msg = if travel > 0.1 * char_scale(&skel) {
                            format!("몸이 {travel:.2}m 나아가는 동작이라 끝에서 그만큼 되돌아옵니다. 실행 취소한 뒤 제자리 만들기를 먼저 누르세요.")
                        } else {
                            format!("자동 루프 보정 완료 ({n}개 본). 반복 클립으로 표시했습니다.")
                        };
                    }
                }
            });
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add_enabled(has_stack, egui::Button::new(t("제자리 만들기", "In-Place")))
                    .on_hover_text("앞으로 나아가는 걷기·달리기를 제자리 동작으로 바꿉니다. 빠진 속도를 상태 줄에 알려 주니, 게임에서 캐릭터를 그 속도로 움직이면 발이 미끄러지지 않습니다.")
                    .on_disabled_hover_text("활성 클립이 없습니다.")
                    .clicked()
                {
                    if let Some(skel) = self.model.as_ref().map(|m| m.skeleton.clone()) {
                        self.record_history("제자리 만들기");
                        let (lock_y, keep_sway) = (self.in_place_lock_y, self.in_place_keep_sway);
                        let done = self.current_stack_mut().ok_or("활성 클립이 없습니다.".to_string()).and_then(|st| {
                            let before = body_travel(&skel, st);
                            make_in_place(&skel, travel_clip(&skel, st)?, lock_y, keep_sway)
                                .ok_or("고정할 루트/골반 본을 찾지 못했습니다.")?;
                            Ok(((before - body_travel(&skel, st)).length(), st.duration()))
                        });
                        self.sync_working_pose();
                        self.status_msg = match done {
                            Ok((moved, dur)) => format!(
                                "제자리로 만들었습니다. 빠진 이동은 {moved:.2}m, 초속 {:.2}m입니다.",
                                moved as f64 / dur.max(1e-3)
                            ),
                            Err(e) => {
                                self.drop_last_record();
                                format!("제자리 만들기 실패: {e}")
                            }
                        };
                    }
                }
                ui.checkbox(&mut self.in_place_keep_sway, t("흔들림 남기기", "Keep Sway"))
                    .on_hover_text("켜면 일정하게 나아간 만큼만 빼고 골반이 좌우·앞뒤로 흔들리는 움직임은 남깁니다. 걷기·달리기는 켜야 발이 덜 미끄러집니다. 끄면 골반이 한 점에 묶입니다.");
                ui.checkbox(&mut self.in_place_lock_y, t("높이도 고정", "Lock Y"))
                    .on_hover_text("켜면 수평(X/Z)뿐 아니라 수직 높이(Y) 이동도 함께 고정합니다.");
                if ui
                    .add_enabled(has_stack, egui::Button::new(t("루트 모션 뽑기", "Extract Root Motion")))
                    .on_hover_text("골반의 수평(X/Z) 이동을 최상위 루트 본으로 옮깁니다. 겉보기 동작은 그대로이고, 언리얼의 Enable Root Motion으로 캐릭터를 움직일 수 있게 됩니다. 골반 위에 루트 본이 있어야 합니다.")
                    .on_disabled_hover_text("활성 클립이 없습니다.")
                    .clicked()
                {
                    if let Some(skel) = self.model.as_ref().map(|m| m.skeleton.clone()) {
                        self.record_history("루트 모션 뽑기");
                        let st = self.current_stack_mut().ok_or("활성 클립이 없습니다.".to_string());
                        match st.and_then(|st| extract_root_motion(&skel, travel_clip(&skel, st)?)) {
                            Ok((root, hip)) => {
                                self.sync_working_pose();
                                self.status_msg = format!(
                                    "루트 모션 추출 완료: {} → {}",
                                    skel.bones[hip].name, skel.bones[root].name
                                );
                            }
                            Err(e) => {
                                self.drop_last_record();
                                self.status_msg = format!("루트 모션 추출 실패: {e}");
                            }
                        }
                    }
                }
            });

            ui.separator();
            ui.horizontal_wrapped(|ui| {
                num_box(
                    ui,
                    t("위치 오차", "Pos tol"),
                    egui::DragValue::new(&mut self.reduce_pos_tol)
                        .speed(0.0005)
                        .range(0.0..=1.0)
                        .max_decimals(4),
                    "",
                )
                .on_hover_text("위치·크기 허용 오차(장면 단위, 보통 미터). 이보다 작은 차이는 키를 지워도 된다고 봅니다.");
                num_box(
                    ui,
                    t("회전 오차", "Rot tol"),
                    egui::DragValue::new(&mut self.reduce_rot_tol_deg)
                        .speed(0.05)
                        .range(0.0..=45.0)
                        .max_decimals(2),
                    "°",
                )
                .on_hover_text("회전 허용 오차(도). 본마다 따로 적용되므로 손끝·발끝처럼 사슬 끝에서는 오차가 쌓입니다 (0.25°일 때 보통 5mm 이내).");
                if ui
                    .add_enabled(has_stack, egui::Button::new(t("키 줄이기", "Reduce Keys")))
                    .on_hover_text("동작 모양이 허용 오차 안에서 유지되는 범위까지 불필요한 키를 지웁니다. 본을 선택했으면 그 본만, 아니면 전체 본에 적용합니다. 모캡·물리 베이크 결과를 손으로 다듬기 쉽게 만듭니다.")
                    .on_disabled_hover_text("활성 클립이 없습니다.")
                    .clicked()
                {
                    let bones = if self.has_any_bone_selected() && !self.all_bones_selected {
                        self.effective_selected_bones()
                    } else {
                        Vec::new()
                    };
                    let (pos_tol, rot_tol) = (self.reduce_pos_tol, self.reduce_rot_tol_deg);
                    self.record_history("키 줄이기");
                    if let Some((before, after)) = self
                        .current_stack_mut()
                        .map(|st| reduce_keys(st.active_clip_mut(), &bones, pos_tol, rot_tol))
                    {
                        self.status_msg = format!("키 줄이기: {before}개 → {after}개");
                    }
                    self.selected_keys.clear();
                    self.sync_working_pose();
                }
            });

            if !self.loop_report.0.is_empty() && self.loop_report.1 == self.history.revision() {
                ui.monospace(&self.loop_report.0);
            }
        });
    }

    fn measure_loop(&mut self) {
        let (Some(model), Some(st)) = (&self.model, self.current_stack()) else { return };
        let rep = check_loop_continuity(&model.skeleton, st);
        let text = format!(
            "{} {:.3}m | {} {:.1}° ({})",
            t("처음과 끝의 위치 차이", "Pos Δ"),
            rep.max_pos_diff_m,
            t("회전 차이", "Rot Δ"),
            rep.max_rot_diff_deg,
            rep.worst_bone.as_deref().unwrap_or("-")
        );
        self.loop_report = (text, self.history.revision());
    }

    fn draw_pose_tools_section(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(&mut self.kinematics.apply_limits, t("관절 제한", "Joint Limits"))
                .on_hover_text("IK로 끌 때 무릎과 팔꿈치가 반대로 꺾이지 않게 하고, 본 정보의 관절 각도 제한에 직접 넣은 각도를 지킵니다.");
            ui.add_enabled_ui(self.kinematics.full_body_pull, |ui| {
                num_box(
                    ui,
                    t("전신 당김 세기", "Body pull"),
                    egui::DragValue::new(&mut self.kinematics.body_pull_strength)
                        .range(0.0..=1.0)
                        .speed(0.02)
                        .fixed_decimals(2),
                    "",
                )
            })
            .inner
            .on_hover_text("전신 당김 강도 (0.0 = 팔다리만, 1.0 = 전신 최대 추종)")
            .on_disabled_hover_text("위쪽 도구 줄에서 전신 당김을 켜면 조절할 수 있습니다.");
        });

        ui.strong(t("부위별 FK / IK · 고정", "FK / IK and Pin by Part")).on_hover_text(format!("선택한 부위만 바꾸기: {}", self.prefs.shortcuts.text(Action::ToggleIkPart)));
        let body = self.model.as_ref().map(|m| read_body(&m.skeleton)).unwrap_or_default();
        egui::Grid::new("part_kinematics_grid")
            .num_columns(4)
            .spacing([6.0, 3.0])
            .show(ui, |ui| {
                for group in self.body_parts() {
                    // In Free mode no part shows as FK or IK.
                    let cur = (!self.kinematics.free_move).then(|| self.kinematics.mode_for_group(group));
                    ui.label(part_name(group, body.four_legged));
                    if ui
                        .selectable_label(cur == Some(KinematicMode::Fk), "FK")
                        .clicked()
                    {
                        self.kinematics.set_group_mode(group, KinematicMode::Fk);
                    }
                    if ui
                        .selectable_label(cur == Some(KinematicMode::Ik), "IK")
                        .clicked()
                    {
                        self.kinematics.set_group_mode(group, KinematicMode::Ik);
                        self.gizmo.mode = GizmoMode::Translate;
                    }
                    // A spider has four legs a side: the row holds them all.
                    let ends: Vec<usize> = body.limbs.iter().filter(|l| l.part == group).map(|l| l.end()).collect();
                    if ends.is_empty() {
                        ui.label("");
                    } else {
                        let mut pinned = ends.iter().all(|e| self.kinematics.pinned.contains(e));
                        if ui
                            .checkbox(&mut pinned, t("고정", "Pin"))
                            .on_hover_text("다른 부위를 움직여도 이 손이나 발은 지금 자리에 남습니다.")
                            .changed()
                        {
                            set_pinned(&mut self.kinematics.pinned, ends, pinned);
                        }
                    }
                    ui.end_row();
                }
            });

        ui.separator();
        let has_model = self.model.is_some();
        let sel_bone = self.render_opts.selected_bone;

        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(has_model, egui::Button::new(t("발 붙이기", "Plant Foot")))
                .on_hover_text("선택한 발(또는 골반/미선택 시 양발)을 바닥 높이에 평평하게 접지합니다. 공중에 뜬 캐릭터는 골반까지 자동으로 내려줍니다.")
                .on_disabled_hover_text("먼저 모델을 불러오세요.")
                .clicked()
            {
                if let Some(skel) = self.model.as_ref().map(|m| m.skeleton.clone()) {
                    let sel = self.effective_selected_bones();
                    self.stop_playing();
                    self.ensure_active_stack();
                    self.record_history("발 붙이기");
                    let hulls =
                        (!self.bone_hulls.is_empty()).then_some(self.bone_hulls.as_slice());
                    let next = plant_feet_to_floor(
                        &skel,
                        &self.working_pose,
                        hulls,
                        &sel,
                        self.floor_y,
                        self.kinematics.apply_limits,
                        true,
                    );
                    let gaps = anim_core::sole_heights(&skel, &next, hulls, &sel);
                    let off = gaps.iter().copied().max_by(|a, b| (a.1 - self.floor_y).abs().total_cmp(&(b.1 - self.floor_y).abs()));
                    self.status_msg = match off {
                        None => "바닥을 딛는 다리를 찾지 못했습니다.".to_string(),
                        Some((foot, y)) if (y - self.floor_y).abs() > 0.01 => format!(
                            "{}이(가) 바닥에서 {:.0}cm 떨어져 있습니다. 다리가 닿지 않는 자세입니다.",
                            skel.bones[foot].name,
                            (y - self.floor_y).abs() * 100.0
                        ),
                        _ => format!("발 {}개를 바닥에 붙였습니다.", gaps.len()),
                    };
                    self.apply_pose_diff_to_working_and_key(&skel, &next);
                }
            }
            if ui
                .add_enabled(has_model, egui::Button::new(t("몸 내리기", "Drop Body")))
                .on_hover_text("포즈 회전은 유지한 채 캐릭터 최하단(발바닥 등)이 바닥 높이에 정확히 닿도록 전신을 이동합니다.")
                .on_disabled_hover_text("먼저 모델을 불러오세요.")
                .clicked()
            {
                if let Some(skel) = self.model.as_ref().map(|m| m.skeleton.clone()) {
                    self.stop_playing();
                    self.ensure_active_stack();
                    self.record_history("몸 내리기");
                    let hulls =
                        (!self.bone_hulls.is_empty()).then_some(self.bone_hulls.as_slice());
                    let next =
                        drop_body_to_floor(&skel, &self.working_pose, hulls, self.floor_y);
                    self.apply_pose_diff_to_working_and_key(&skel, &next);
                    self.status_msg =
                        format!("전신 바닥 착지 완료 (바닥 높이 {:.2}m)", self.floor_y);
                }
            }
            if ui
                .add_enabled(has_model && sel_bone.is_some(), egui::Button::new(t("부모와 일직선", "Align to Parent")))
                .on_hover_text("선택한 본(들)의 방향을 부모 본과 일직선으로 정렬합니다.")
                .on_disabled_hover_text("먼저 모델과 본을 선택하세요.")
                .clicked()
            {
                if let Some(skel) = self.model.as_ref().map(|m| m.skeleton.clone()) {
                    let targets = self.effective_selected_bones();
                    if !targets.is_empty() {
                        self.stop_playing();
                        self.ensure_active_stack();
                        self.record_history("부모와 일직선");
                        let mut next = self.working_pose.clone();
                        for bi in targets {
                            next = align_bone_with_parent(&skel, &next, bi);
                        }
                        self.apply_pose_diff_to_working_and_key(&skel, &next);
                    }
                }
            }
            if ui
                .add_enabled(has_model, egui::Button::new(t("좌우 반전", "Mirror")))
                .on_hover_text("현재 전신 포즈를 월드 대칭 평면 기준으로 좌우 반전합니다(본 롤·바인드 축 보존).")
                .on_disabled_hover_text("먼저 모델을 불러오세요.")
                .clicked()
            {
                if let Some(skel) = self.model.as_ref().map(|m| m.skeleton.clone()) {
                    self.stop_playing();
                    self.ensure_active_stack();
                    self.record_history("좌우 반전");
                    let next = mirror_pose(&skel, &self.working_pose);
                    self.apply_pose_diff_to_working_and_key(&skel, &next);
                    self.apply_floor_to_working_pose(None);
                    self.status_msg = if read_body(&skel).mirror.iter().flatten().next().is_some() {
                        "포즈 좌우 반전 완료".to_string()
                    } else {
                        "좌우 짝이 되는 본을 찾지 못해 본마다 제자리에서 뒤집었습니다.".to_string()
                    };
                }
            }
        });

        ui.separator();
        ui.strong(t("바닥", "Floor"));
        ui.horizontal_wrapped(|ui| {
            if ui
                .checkbox(&mut self.floor_collision_enabled, t("바닥 막기", "Floor Lock"))
                .on_hover_text("켜면 발뿐 아니라 머리·상체·팔·무릎 등 모든 부위가 바닥 아래를 통과하지 못합니다.")
                .changed()
            {
                self.sync_working_pose();
            }
            if num_box(
                ui,
                t("바닥 높이", "Floor Y"),
                egui::DragValue::new(&mut self.floor_y)
                    .speed(0.01),
                "m",
            )
            .on_hover_text("바닥 기준 높이(기본 0.00m)")
            .changed()
            {
                self.sync_working_pose();
            }
            if ui
                .checkbox(&mut self.floor_limb_slide, t("팔다리 미끄러짐", "Limb Slide"))
                .on_hover_text("켜면 팔·다리 관절이 바닥에 닿을 때 루트를 띄우지 않고 관절을 바닥 위로 미끄러지게 보정합니다.")
                .changed()
            {
                self.sync_working_pose();
            }
            if ui
                .add_enabled(
                    has_model && self.active_stack.is_some(),
                    egui::Button::new(t("바닥 굳히기", "Bake Floor")),
                )
                .on_hover_text("전신 바닥 통과 방지를 활성 클립에 키로 베이크합니다. 뒤이어 키를 줄일지는 Settings > 편집에서 자동/수동으로 고릅니다.")
                .on_disabled_hover_text("먼저 모델과 활성 클립을 준비하세요.")
                .clicked()
            {
                if let Some(skel) = self.model.as_ref().map(|m| m.skeleton.clone()) {
                    self.record_history("바닥 굳히기");
                    let (fy, slide) = (self.floor_y, self.floor_limb_slide);
                    if let Some(idx) = self.active_stack {
                        if let Some(st) = self.stacks.get_mut(idx) {
                            let hulls = (!self.bone_hulls.is_empty())
                                .then_some(self.bone_hulls.as_slice());
                            let (n, bones) = bake_floor_collision_to_stack(&skel, st, hulls, fy, slide);
                            self.status_msg =
                                format!("바닥 베이크: {n}프레임 보정");
                            // An empty list would mean every bone to `reduce_keys`.
                            if self.prefs.floor_bake_auto_reduce && !bones.is_empty() {
                                let (before, after) = reduce_keys(
                                    st.active_clip_mut(),
                                    &bones,
                                    self.reduce_pos_tol,
                                    self.reduce_rot_tol_deg,
                                );
                                self.status_msg += &format!(", 키 {before}개 → {after}개");
                            }
                        }
                    }
                    self.sync_working_pose();
                }
            }
        });

        ui.separator();
        ui.strong(format!("{} ({} · {} · {})", t("포즈 복사·붙여넣기", "Pose Clipboard"), self.prefs.shortcuts.text(Action::CopyPose), self.prefs.shortcuts.text(Action::PastePose), self.prefs.shortcuts.text(Action::PastePoseFlipped)));
        ui.horizontal_wrapped(|ui| {
            let ctx = ui.ctx().clone();
            if ui
                .add_enabled(has_model, egui::Button::new(t("전체 복사", "Copy All")))
                .on_hover_text(format!("현재 프레임의 전체 스켈레톤 포즈를 복사합니다 ({}).", self.prefs.shortcuts.text(Action::CopyPoseAll)))
                .on_disabled_hover_text("먼저 모델을 불러오세요.")
                .clicked()
            {
                self.copy_pose_to_clipboard(&ctx, false, false);
            }
            if ui
                .add_enabled(has_model && sel_bone.is_some(), egui::Button::new(t("선택 아래 복사", "Copy Sub")))
                .on_hover_text(format!("선택한 본과 자식 본(예: 왼팔 전체)의 포즈만 복사합니다 ({}).", self.prefs.shortcuts.text(Action::CopyPose)))
                .on_disabled_hover_text("복사할 기준 본을 먼저 선택하세요.")
                .clicked()
            {
                self.copy_pose_to_clipboard(&ctx, true, false);
            }
            let has_cb = self.pose_clipboard.is_some();
            if ui
                .add_enabled(has_model && has_cb, egui::Button::new(t("붙여넣기", "Paste")))
                .on_hover_text(format!("복사한 포즈를 현재 시간에 그대로 붙여넣습니다 ({}).", self.prefs.shortcuts.text(Action::PastePose)))
                .on_disabled_hover_text("먼저 포즈를 복사하세요.")
                .clicked()
            {
                self.paste_pose_from_clipboard(false);
            }
            if ui
                .add_enabled(has_model && has_cb, egui::Button::new(t("반대쪽에 붙여넣기", "Paste Flipped")))
                .on_hover_text(format!("복사한 포즈를 좌우 대칭 반전해 반대쪽 본(예: 왼팔→오른팔)에 붙여넣습니다 ({}).", self.prefs.shortcuts.text(Action::PastePoseFlipped)))
                .on_disabled_hover_text("먼저 포즈를 복사하세요.")
                .clicked()
            {
                self.paste_pose_from_clipboard(true);
            }
        });

        ui.separator();
        ui.strong(t("구간 동안 제자리에 고정 (선택한 손·발)", "Pin in Range (selected hand or foot)"));
        self.range_note(ui);
        num_box(
            ui,
            t("양끝 이음", "Blend"),
            egui::DragValue::new(&mut self.pin_blend)
                .speed(0.01)
                .range(0.0..=1.0),
            "s",
        )
        .on_hover_text("고정 구간 양끝의 부드러운 블렌드 시간(초)");
        if ui
            .add_enabled(has_model && sel_bone.is_some(), egui::Button::new(t("구간 고정 적용", "Pin in Range")))
            .on_hover_text("적용 구간 동안 선택한 손·발 본(들)의 월드 좌표를 IK로 고정해 미끄러짐을 없앱니다.")
            .on_disabled_hover_text("고정할 손·발 본을 먼저 선택하세요.")
            .clicked()
        {
            if let Some(skel) = self.model.as_ref().map(|m| m.skeleton.clone()) {
                let targets = filter_leaf_selected_bones(&skel, &self.effective_selected_bones());
                if !targets.is_empty() {
                    self.stop_playing();
                    self.ensure_active_stack();
                    self.record_history("구간 고정");
                    let ((ps, pe), pb, lim) = (self.tool_range(), self.pin_blend, self.kinematics.apply_limits);
                    let mut pinned = anim_core::PinResult::default();
                    let mut last_err: Option<String> = None;
                    if let Some(st) = self.current_stack_mut() {
                        for bi in &targets {
                            match apply_world_pin_to_range(&skel, st, *bi, ps, pe, pb, lim, false) {
                                Ok(pin) => {
                                    pinned.frames = pinned.frames.max(pin.frames);
                                    pinned.miss = pinned.miss.max(pin.miss);
                                }
                                Err(e) => last_err = Some(e),
                            }
                        }
                    }
                    self.sync_working_pose();
                    if pinned.frames > 0 {
                        self.status_msg =
                            pinned.warning().unwrap_or_else(|| format!("발/손 고정 완료 ({}프레임 키)", pinned.frames));
                    } else if let Some(e) = last_err {
                        self.drop_last_record();
                        self.status_msg = e;
                    }
                }
            }
        }

        ui.separator();
        ui.strong(t("앞 키와 뒤 키 사이 섞기", "Tween (prev ↔ next key)"));
        let tween_resp = ui
            .add_enabled(
                has_model && self.active_stack.is_some(),
                egui::Slider::new(&mut self.tween_alpha, -0.25..=1.25).fixed_decimals(2).update_while_editing(false),
            )
            .on_hover_text("이전 키와 다음 키 사이를 비율(0~1) 또는 오버슈트(-0.25~1.25)로 보간해 브레이크다운 포즈를 만듭니다.")
            .on_disabled_hover_text("이전 키와 다음 키 사이를 보간해 브레이크다운 포즈를 만듭니다. 먼저 모델과 클립을 여세요.");
        if tween_resp.changed() && self.record_run("tween", "앞뒤 키 섞기") {
            self.stop_playing();
            if let (Some(skel), Some(st)) =
                (self.model.as_ref().map(|m| &m.skeleton), self.current_stack())
            {
                let keys = st.active_clip().all_key_times();
                let t_prev = keys
                    .iter()
                    .rev()
                    .find(|&&k| k < self.play_time - KEY_EPS)
                    .copied()
                    .unwrap_or(0.0);
                let t_next = keys
                    .iter()
                    .find(|&&k| k > self.play_time + KEY_EPS)
                    .copied()
                    .unwrap_or(st.duration());
                let pa = st.evaluate(skel, t_prev);
                let pb = st.evaluate(skel, t_next);
                self.tween_drag_pair = Some((pa, pb));
            }
        }
        if tween_resp.changed() {
            if let (Some(skel), Some((pa, pb))) =
                (self.model.as_ref().map(|m| m.skeleton.clone()), self.tween_drag_pair.clone())
            {
                let blended = tween_pose(&pa, &pb, self.tween_alpha);
                self.working_pose = blended.clone();
                if self.auto_key {
                    let mut keyed = Vec::new();
                    for (bi, &tf) in blended.iter().enumerate() {
                        if bi < skel.bones.len() && (tf != pa[bi] || tf != pb[bi]) {
                            self.key_bone_at_current_time(bi, tf);
                            keyed.push(bi);
                        }
                    }
                    // A tween is an in-between, so its keys show as Breakdowns.
                    let t = self.play_time;
                    if let Some(st) = self.current_stack_mut() {
                        let clip = st.active_clip_mut();
                        for bi in keyed {
                            clip.set_key_kind(bi, t, KeyKind::Breakdown, KEY_EPS);
                        }
                    }
                }
                self.apply_floor_to_working_pose(None);
            }
        }

        ui.separator();
        let has_clip = self.active_stack.is_some();
        if let (Some(skel), Some(si)) = (
            self.model.as_ref().map(|m| m.skeleton.clone()),
            self.active_stack.filter(|&i| i < self.stacks.len()),
        ) {
            let mut st_copy = self.stacks[si].clone();
            let c_res = self.constraints_ui.draw_panel(
                ui,
                &skel,
                &mut st_copy,
                &self.working_pose,
                self.render_opts.selected_bone,
                self.play_time,
            );
            if let Some(lbl) = c_res.undo_label {
                self.record_run("constraints_ui", lbl);
            }
            if c_res.edited {
                self.stacks[si] = st_copy;
                self.sync_working_pose();
            }
            if let Some(msg) = c_res.status_msg {
                self.status_msg = msg;
            }
        }
        if let (Some(model_clone), Some(si)) = (
            self.model.clone(),
            self.active_stack.filter(|&i| i < self.stacks.len()),
        ) {
            let mut st_copy = self.stacks[si].clone();
            let fa_res = self.facial_audio_ui.draw_panel(ui, &model_clone, &mut st_copy, self.play_time);
            if let Some(lbl) = fa_res.undo_label {
                self.record_run("facial_audio", lbl);
            }
            if fa_res.edited {
                self.stacks[si] = st_copy;
                self.sync_working_pose();
            }
            if let Some(msg) = fa_res.status_msg {
                self.status_msg = msg;
            }
        }
        if let Some(skel) = self.model.as_ref().map(|m| m.skeleton.clone()) {
            let sel_bone = self.render_opts.selected_bone;
            let sel_bones = self.render_opts.selected_bones.clone();
            let mut pose_copy = self.working_pose.clone();
            let ps_res = self.picker_studio_ui.draw_panel(ui, &skel, &mut pose_copy, sel_bone, &sel_bones);
            if let Some((bi, additive)) = ps_res.select_bone {
                let mut next = if additive {
                    self.render_opts.selected_bones.clone()
                } else {
                    Vec::new()
                };
                if !next.contains(&bi) {
                    next.push(bi);
                }
                self.set_selected_bones(next, Some(bi));
            }
            if let Some(lbl) = ps_res.undo_label {
                self.record_run("picker_studio", lbl);
            }
            if ps_res.pose_changed {
                self.working_pose = pose_copy.clone();
                if self.auto_key {
                    for bi in ps_res.changed_bones {
                        if let Some(&tf) = pose_copy.get(bi) {
                            self.key_bone_at_current_time(bi, tf);
                        }
                    }
                }
            }
            if let Some(msg) = ps_res.status_msg {
                self.status_msg = msg;
            }
        }
        ui.collapsing(t("애니메이션 어시스트 (과장 · 오프셋 · 히트스톱)", "Motion Assist (Push/Pull · Overlap · Hitstop)"), |ui| {
            // Push / Pull (Exaggerate / Relax against rest pose)
            let pp_resp = ui
                .add_enabled(
                    has_model && has_clip,
                    egui::Slider::new(&mut self.push_pull_factor, 0.0..=1.8)
                        .text(t("과장/완화 (Rest 대비)", "Push/Pull vs Rest")),
                )
                .on_hover_text("0 = 기본 자세(Blend Default), 1 = 현재 자세, 1.2~1.8 = 포즈 과장(Exaggerate)")
                .on_disabled_hover_text("현재 포즈를 기본 자세 대비 완화(0~1)하거나 과장(1.2~1.8)합니다. 먼저 모델과 클립을 여세요.");
            if pp_resp.drag_started() {
                self.push_pull_start_pose = Some(self.working_pose.clone());
                self.record_history("포즈 과장/완화");
            }
            if pp_resp.changed() {
                if let (Some(skel), Some(start)) = (
                    self.model.as_ref().map(|m| m.skeleton.clone()),
                    self.push_pull_start_pose.clone(),
                ) {
                    let rest = skel.rest_pose();
                    let filter = self.effective_selected_bones();
                    let filter_opt = (!filter.is_empty()).then_some(filter.as_slice());
                    let next = push_pull_pose(&start, &rest, self.push_pull_factor, filter_opt);
                    self.working_pose = next.clone();
                    if self.auto_key {
                        for (bi, &tf) in next.iter().enumerate() {
                            if bi < skel.bones.len() && tf != start[bi] {
                                self.key_bone_at_current_time(bi, tf);
                            }
                        }
                    }
                }
            }
            if pp_resp.drag_stopped() {
                self.push_pull_start_pose = None;
                self.push_pull_factor = 1.0;
            }

            // Hierarchy Overlap / Offset Keys
            ui.horizontal(|ui| {
                ui.add(
                    egui::DragValue::new(&mut self.overlap_frames)
                        .speed(0.25)
                        .range(-15.0..=15.0)
                        .suffix("F/관절"),
                )
                .on_hover_text("부모에서 자식 관절로 내려갈수록 키를 몇 프레임씩 지연(+)하거나 앞당길지(-) 정합니다.");
                if ui
                    .add_enabled(has_model && has_clip, egui::Button::new(t("계층 오프셋 적용", "Offset Chain")))
                    .on_hover_text("선택한 본 체인(1본 선택 시 하위 전체)을 부모→자식 순으로 프레임 시프트해 팔로우스루를 만듭니다.")
                    .on_disabled_hover_text("선택한 본 체인에 관절별 프레임 시간차를 주어 팔로우스루를 만듭니다. 먼저 모델과 클립을 여세요.")
                    .clicked()
                {
                    if let Some(skel) = self.model.as_ref().map(|m| m.skeleton.clone()) {
                        let mut bones = self.effective_selected_bones();
                        if bones.len() == 1 {
                            bones = collect_subtree_bones(&skel, bones[0]);
                        }
                        if bones.len() >= 2 {
                            self.record_history("계층 오프셋");
                            let range = self.work_range_on().then_some((self.work_start, self.work_end));
                            let overlap = self.overlap_frames;
                            let shifted = if let Some(st) = self.current_stack_mut() {
                                offset_chain_keys(st.active_clip_mut(), &skel, &bones, overlap, range, KEY_EPS)
                            } else {
                                0
                            };
                            self.sync_working_pose();
                            self.status_msg = format!("계층 오프셋 완료: {shifted}개 키 시프트");
                        } else {
                            self.status_msg = "자식이 있는 본 또는 2개 이상 본을 선택하세요.".to_string();
                        }
                    }
                }
            });

            // One-Click Hitstop + Micro-Shake + Squash & Stretch
            ui.horizontal(|ui| {
                ui.add(egui::DragValue::new(&mut self.hitstop_cfg.hold_frames).range(1..=12).prefix("홀드 ").suffix("F"))
                    .on_hover_text("타격 순간 동작을 멈춰 역경직을 줄 홀드 프레임 수입니다.");
                ui.add(egui::DragValue::new(&mut self.hitstop_cfg.shake_amplitude).speed(0.002).range(0.0..=0.08).prefix("진동 "))
                    .on_hover_text("역경직 동안 줄어들며 떨리는 미세 충격 진동 크기(m)입니다.");
                ui.add(egui::DragValue::new(&mut self.hitstop_cfg.squash_amount).speed(0.01).range(-0.3..=0.4).prefix("스쿼시 "))
                    .on_hover_text("충격 순간 부피를 유지하며 납작해지거나(+) 늘어나는(-) 스쿼시·스트레치 강도입니다.");
            });
            if ui
                .add_enabled(has_model && has_clip, egui::Button::new(t("지금 프레임에 타격 히트스톱 넣기", "Insert Impact Hitstop Here")))
                .on_hover_text("현재 시간에 홀드 프레임 + 감쇠 미세 진동 + 볼륨 보존 스쿼시&스트레치를 삽입합니다.")
                .on_disabled_hover_text("현재 시간에 타격 역경직(홀드·진동·스쿼시)을 삽입합니다. 먼저 모델과 클립을 여세요.")
                .clicked()
            {
                if let Some(skel) = self.model.as_ref().map(|m| m.skeleton.clone()) {
                    let t_now = self.play_time;
                    let cfg = self.hitstop_cfg;
                    let bones = self.effective_selected_bones();
                    self.record_history("타격 히트스톱");
                    let res = self
                        .current_stack_mut()
                        .map(|st| apply_hitstop_impact(st, &skel, t_now, &cfg, &bones, KEY_EPS));
                    match res {
                        Some(Ok(n)) => {
                            self.sync_working_pose();
                            self.status_msg = format!("히트스톱 적용 ({}F, 키 {n}개 기록)", cfg.hold_frames);
                        }
                        Some(Err(e)) => self.status_msg = format!("히트스톱 실패: {e}"),
                        None => {}
                    }
                }
            }
        })
        .header_response
        .on_hover_text("포즈 과장·완화(Push/Pull), 본 체인 시간차 팔로우스루(오버랩), 타격 역경직(히트스톱·미세진동·스쿼시) 도구입니다.");

        ui.separator();
        ui.strong(t("포즈 보관함 (프로젝트에 함께 저장)", "Pose Library (saved with the project)"));
        ui.horizontal(|ui| {
            ui.add(egui::TextEdit::singleline(&mut self.new_pose_name).desired_width(110.0))
                .on_hover_text("저장할 포즈 이름");
            if ui
                .add_enabled(has_model, egui::Button::new(t("보관", "Save")))
                .on_hover_text("현재 포즈(본 선택 시 해당 하위 트리, 미선택 시 전신)를 포즈 라이브러리에 저장합니다.")
                .on_disabled_hover_text("먼저 모델을 불러오세요.")
                .clicked()
            {
                if let Some(model) = &self.model {
                    let name = if self.new_pose_name.trim().is_empty() {
                        format!("Pose_{}", self.pose_library.poses.len() + 1)
                    } else {
                        self.new_pose_name.trim().to_string()
                    };
                    self.pose_library.capture_pose(
                        name,
                        &model.skeleton,
                        &self.working_pose,
                        sel_bone,
                    );
                    self.new_pose_name = format!("Pose_{}", self.pose_library.poses.len() + 1);
                }
            }
        });
        let mut remove_pose_idx: Option<usize> = None;
        for pi in 0..self.pose_library.poses.len() {
            let pname = self.pose_library.poses[pi].name.clone();
            ui.horizontal(|ui| {
                ui.label(crate::lang::name_tail(&pname, 16)).on_hover_text(&pname);
                if ui
                    .small_button(t("전신에", "All"))
                    .on_hover_text("저장된 포즈를 전신에 적용합니다.")
                    .clicked()
                {
                    if let Some(skel) = self.model.as_ref().map(|m| m.skeleton.clone()) {
                        self.stop_playing();
                        self.ensure_active_stack();
                        self.record_history("보관한 포즈 적용");
                        let next =
                            self.pose_library.apply_pose(pi, &skel, &self.working_pose, None);
                        self.apply_pose_diff_to_working_and_key(&skel, &next);
                        self.apply_floor_to_working_pose(None);
                    }
                }
                if ui
                    .add_enabled(sel_bone.is_some(), egui::Button::new(t("선택 아래에", "Sub")).small())
                    .on_hover_text("저장된 포즈를 현재 선택한 본의 하위 트리에만 적용합니다.")
                    .on_disabled_hover_text("적용할 기준 본을 선택하세요.")
                    .clicked()
                {
                    if let Some(skel) = self.model.as_ref().map(|m| m.skeleton.clone()) {
                        self.stop_playing();
                        self.ensure_active_stack();
                        self.record_history("보관한 포즈 일부 적용");
                        let next = self.pose_library.apply_pose(
                            pi,
                            &skel,
                            &self.working_pose,
                            sel_bone,
                        );
                        self.apply_pose_diff_to_working_and_key(&skel, &next);
                        self.apply_floor_to_working_pose(sel_bone);
                    }
                }
                if ui
                    .small_button("X")
                    .on_hover_text("이 포즈를 라이브러리에서 삭제합니다.")
                    .clicked()
                {
                    remove_pose_idx = Some(pi);
                }
            });
        }
        if let Some(ri) = remove_pose_idx {
            self.pose_library.poses.remove(ri);
        }
    }

    /// The parts the model has, cloth and props aside.
    fn body_parts(&self) -> Vec<BodyPartGroup> {
        let body = self.model.as_ref().map(|m| read_body(&m.skeleton)).unwrap_or_default();
        BodyPartGroup::ALL.into_iter().filter(|p| *p != BodyPartGroup::Other && body.parts.contains(p)).collect()
    }

    /// With 좌우 대칭 on, the edit `before` -> `next` also moves the partners of the dragged bones,
    /// except in a limb the user pinned.
    fn with_symmetry(
        &self,
        skel: &anim_core::Skeleton,
        before: &[Transform],
        next: Vec<Transform>,
        dragged: &[usize],
        active: usize,
    ) -> Vec<Transform> {
        if !self.symmetry {
            return next;
        }
        let mut out = mirror_edit(skel, before, &next, dragged, active);
        let body = read_body(skel);
        for (bi, slot) in out.iter_mut().enumerate() {
            let pinned = body.limb_with(skel, bi).is_some_and(|l| self.kinematics.pinned.contains(&l.end()));
            if pinned {
                *slot = next[bi];
            }
        }
        out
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
        // Three groups, left to right: which clip, moving through time, writing keys. What is
        // set once (name, length, snapping) sits in the menus at the end of each group.
        let ctx = ui.ctx().clone();
        ui.horizontal_wrapped(|ui| {
            let clip_label = self
                .current_stack()
                .map(|s| s.base.name.clone())
                .unwrap_or_else(|| t("기본 자세", "Bind Pose").to_string());
            // The row fits the default window only with the name cut short; a wide window shows it whole.
            let name_len = if ui.available_width() < 1550.0 { 20 } else { 48 };

            let mut stack_switched = false;
            let prev_active = self.active_stack;
            let has_clips = !self.stacks.is_empty();
            let has_stack = self.active_stack.is_some();
            if ui
                .add_enabled(has_clips, egui::Button::new("◀").small())
                .on_hover_text(format!("이전 애니메이션 클립으로 이동 (단축키: {})", self.prefs.shortcuts.text(Action::PrevClip)))
                .on_disabled_hover_text("전환할 애니메이션 클립이 없습니다.")
                .clicked()
            {
                self.cycle_clip(-1);
            }
            egui::ComboBox::from_id_salt("clip_select")
                .selected_text(crate::lang::name_tail(&clip_label, name_len))
                .width(150.0)
                .show_ui(ui, |ui| {
                    if ui.selectable_value(&mut self.active_stack, None, t("기본 자세", "Bind Pose")).clicked() {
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
                })
                .response
                .on_hover_text(format!("{clip_label}\n\n편집할 애니메이션 클립을 선택합니다."));
            if ui
                .add_enabled(has_clips, egui::Button::new("▶").small())
                .on_hover_text(format!("다음 애니메이션 클립으로 이동 (단축키: {})", self.prefs.shortcuts.text(Action::NextClip)))
                .on_disabled_hover_text("전환할 애니메이션 클립이 없습니다.")
                .clicked()
            {
                self.cycle_clip(1);
            }
            if stack_switched {
                self.abandon_clip_edits(prev_active);
                self.selected_keys.clear();
                if let Some(dur) = self.current_stack().map(|s| s.duration()) {
                    self.work_start = 0.0;
                    self.work_end = dur;
                    self.tl_view_start = 0.0;
                    self.tl_view_end = dur.max(0.2);
                }
                self.sync_working_pose();
            }

            sticky_menu(ui, t("클립 ▼", "Clip ▼"), |ui| {
                if let Some((mut name, mut dur, mut fps)) =
                    self.current_stack().map(|st| (st.base.name.clone(), st.base.duration, st.base.fps))
                {
                    let old_dur = self.current_stack().map_or(dur, |st| st.duration());
                    ui.horizontal(|ui| {
                        ui.label(t("이름", "Name"));
                        if ui.add(egui::TextEdit::singleline(&mut name).desired_width(150.0)).changed() {
                            self.record_run("clip name", "클립 이름");
                            if let Some(st) = self.current_stack_mut() {
                                st.base.name = name;
                            }
                        }
                    });
                    ui.horizontal(|ui| {
                        if num_box(
                            ui,
                            t("길이", "Length"),
                            egui::DragValue::new(&mut dur)
                                .speed(0.05)
                                .range(0.1..=120.0),
                            "s",
                        )
                        .on_hover_text("클립 전체 길이(초)를 직접 조절합니다.")
                        .changed()
                        {
                            self.record_run("clip length", "클립 길이");
                            if let Some(st) = self.current_stack_mut() {
                                st.base.duration = dur;
                                // Layers follow both ways, or a longer layer keeps the clip from shrinking.
                                for l in &mut st.layers {
                                    let last_key = l.clip.all_key_times().last().copied().unwrap_or(0.0);
                                    l.clip.duration = dur.max(last_key);
                                }
                            }
                            // A range up to the end of the clip stays up to the end.
                            let new_dur = self.current_stack().map_or(dur, |st| st.duration());
                            let to_end = (self.work_end - old_dur).abs() < 1e-3;
                            self.work_end = if to_end { new_dur } else { self.work_end.min(new_dur) };
                            if self.work_start >= self.work_end {
                                self.work_start = 0.0;
                            }
                        }
                        if num_box(
                            ui,
                            "",
                            egui::DragValue::new(&mut fps)
                                .speed(1.0)
                                .range(1.0..=240.0)
                                .fixed_decimals(0),
                            "fps",
                        )
                        .on_hover_text("클립 기준 프레임레이트(FPS)를 조절합니다.")
                        .changed()
                        {
                            self.record_run("clip fps", "클립 FPS");
                            if let Some(st) = self.current_stack_mut() {
                                st.base.fps = fps;
                                for l in &mut st.layers {
                                    l.clip.fps = fps;
                                }
                            }
                        }
                    });
                    ui.separator();
                }
                if ui
                    .add_enabled(self.model.is_some(), egui::Button::new(t("+ 새 클립", "+ New Clip")))
                    .on_hover_text("빈 애니메이션 클립을 새로 만듭니다.")
                    .on_disabled_hover_text("먼저 모델을 불러오세요.")
                    .clicked()
                {
                    ui.close();
                    let name = format!("Clip_{}", self.stacks.len() + 1);
                    self.add_clips("새 클립", vec![LayerStack::from_base(Clip::new_empty(name, 2.0, 30.0))]);
                }
                if ui
                    .add_enabled(has_stack, egui::Button::new(t("복제", "Duplicate")))
                    .on_hover_text("현재 활성 클립(레이어 포함)을 복제합니다.")
                    .on_disabled_hover_text("복제할 활성 클립이 없습니다.")
                    .clicked()
                {
                    ui.close();
                    self.abandon_clip_edits(self.active_stack);
                    if let Some(mut dup) = self.current_stack().cloned() {
                        dup.base.name = format!("{}_copy", dup.base.name);
                        self.add_clips("클립 복제", vec![dup]);
                        self.status_msg = "클립 복제 완료".to_string();
                    }
                }
                if ui
                    .add_enabled(has_stack, egui::Button::new(t("삭제", "Delete")))
                    .on_hover_text("현재 활성 클립을 목록에서 삭제합니다.")
                    .on_disabled_hover_text("삭제할 활성 클립이 없습니다.")
                    .clicked()
                {
                    ui.close();
                    if let Some(idx) = self.active_stack {
                        if idx < self.stacks.len() {
                            self.abandon_clip_edits(Some(idx));
                            let gone = self.stacks.remove(idx);
                            self.clips_moved(idx, 1, 0);
                            self.history.record("클립 삭제", UndoStep::Clips { at: idx, remove: 0, insert: vec![gone], active: Some(idx) });
                            self.active_stack = if self.stacks.is_empty() {
                                None
                            } else {
                                Some(idx.min(self.stacks.len() - 1))
                            };
                            self.playing = false;
                            self.play_time = 0.0;
                            self.reset_clip_view();
                            self.sync_working_pose();
                            self.status_msg = format!("클립 삭제 완료 (복구: {})", self.prefs.shortcuts.text(Action::Undo));
                        }
                    }
                }
            })
            .on_hover_text("클립 이름·길이·FPS, 새 클립, 복제, 삭제");

            // ---- moving through time
            ui.separator();
            if ui
                .add_enabled(has_stack, egui::Button::new(t("◀ 키", "◀ Key")))
                .on_hover_text("선택 본(미선택 또는 전체 본 선택 시 전체 키)의 이전 키프레임 시간으로 이동합니다.")
                .on_disabled_hover_text("활성 클립이 없습니다.")
                .clicked()
            {
                self.jump_to_key(false);
            }
            if ui
                .add_enabled(has_stack, egui::Button::new("◀ 1F"))
                .on_hover_text(format!("1프레임 이전으로 이동 (단축키: {})", self.prefs.shortcuts.text(Action::PrevFrame)))
                .on_disabled_hover_text("활성 클립이 없습니다.")
                .clicked()
            {
                self.step_frame(-1);
            }
            let play_txt = if self.playing { t("■ 멈춤", "■ Pause") } else { t("▶ 재생", "▶ Play") };
            if ui
                .add_enabled(has_stack, egui::Button::new(play_txt))
                .on_hover_text(format!("애니메이션 재생/일시정지 (단축키: {})", self.prefs.shortcuts.text(Action::PlayPause)))
                .on_disabled_hover_text("재생할 활성 클립이 없습니다.")
                .clicked()
            {
                self.run_action(Action::PlayPause, &ctx);
            }
            if ui
                .add_enabled(has_stack, egui::Button::new("1F ▶"))
                .on_hover_text(format!("1프레임 다음으로 이동 (단축키: {})", self.prefs.shortcuts.text(Action::NextFrame)))
                .on_disabled_hover_text("활성 클립이 없습니다.")
                .clicked()
            {
                self.step_frame(1);
            }
            if ui
                .add_enabled(has_stack, egui::Button::new(t("키 ▶", "Key ▶")))
                .on_hover_text("선택 본(미선택 또는 전체 본 선택 시 전체 키)의 다음 키프레임 시간으로 이동합니다.")
                .on_disabled_hover_text("활성 클립이 없습니다.")
                .clicked()
            {
                self.jump_to_key(true);
            }

            egui::ComboBox::from_id_salt("play_speed")
                .selected_text(format!("{:.2}x", self.playback_speed))
                .width(58.0)
                .show_ui(ui, |ui| {
                    for spd in [0.25_f32, 0.5, 1.0, 2.0] {
                        ui.selectable_value(&mut self.playback_speed, spd, format!("{spd:.2}x"));
                    }
                })
                .response
                .on_hover_text("재생 배속 선택 (슬로모션 0.25x/0.5x, 기본 1.0x, 2.0x)");
            if let Some(st) = self.current_stack() {
                let fps = f64::from(st.fps().max(1.0));
                let (f, total_f) = ((self.play_time * fps).round() as i64, (st.duration() * fps).round() as i64);
                ui.label(format!("{f} / {total_f}F ({:.2}s)", self.play_time))
                    .on_hover_text("지금 프레임 / 전체 프레임 (지금 시간)");
            }

            // ---- the one range every range tool uses
            if self.shown(Feature::WorkRange) {
                ui.separator();
                ui.checkbox(&mut self.use_work_range, t("작업 구간", "Work Range"))
                    .on_hover_text("켜면 이 구간만 반복 재생하고, 구간만 남기기·부드럽게·구간 고정·물리·양손 잡기가 이 구간에만 적용됩니다. 끄면 클립 전체입니다.");
                if ui
                    .add_enabled(has_stack, egui::Button::new(t("[ 시작", "[ In")))
                    .on_hover_text(format!("지금 시간을 작업 구간의 시작으로 정합니다 (단축키: {}).", self.prefs.shortcuts.text(Action::RangeIn)))
                    .on_disabled_hover_text("활성 클립이 없습니다.")
                    .clicked()
                {
                    self.run_action(Action::RangeIn, &ctx);
                }
                if ui
                    .add_enabled(has_stack, egui::Button::new(t("끝 ]", "Out ]")))
                    .on_hover_text(format!("지금 시간을 작업 구간의 끝으로 정합니다 (단축키: {}).", self.prefs.shortcuts.text(Action::RangeOut)))
                    .on_disabled_hover_text("활성 클립이 없습니다.")
                    .clicked()
                {
                    self.run_action(Action::RangeOut, &ctx);
                }
                if self.work_range_on() {
                    let fps = self.clip_fps();
                    let (a, b) = self.tool_range();
                    ui.weak(format!("{}~{}F", (a * fps).round() as i64, (b * fps).round() as i64));
                }
            }

            // ---- writing keys
            ui.separator();
            let can_key_action = self.has_any_bone_selected();
            if ui
                .add_enabled(can_key_action, egui::Button::new(t("◆ 키 찍기", "◆ Key")))
                .on_hover_text(format!("선택한 본(들)(전체 본 선택 시 전신)의 현재 포즈를 키프레임으로 기록합니다 (단축키: {}).", self.prefs.shortcuts.text(Action::KeySelected)))
                .on_disabled_hover_text("먼저 본을 선택하세요.")
                .clicked()
            {
                self.key_selected_bones_at_current_time();
            }
            let can_del_key = has_stack && (can_key_action || !self.selected_keys.is_empty());
            if ui
                .add_enabled(can_del_key, egui::Button::new(t("키 지우기", "Delete Key")))
                .on_hover_text(format!("박스 선택된 키가 있으면 모두 삭제하고, 아니면 현재 시간의 선택 본(전체 본 선택 시 전신) 키를 삭제합니다 (단축키: {}).", self.prefs.shortcuts.text(Action::DeleteKeys)))
                .on_disabled_hover_text("활성 클립과 삭제할 키/본을 선택하세요.")
                .clicked()
            {
                if !self.delete_selected_keys() {
                    self.delete_keys_at_current_time(self.all_bones_selected);
                }
            }
            sticky_menu(ui, t("키 ▼", "Keys ▼"), |ui| {
                if ui
                    .add_enabled(self.model.is_some(), egui::Button::new(t("전체 본에 키 찍기", "Key All Bones")).shortcut_text(self.prefs.shortcuts.text(Action::KeyAll)))
                    .on_hover_text("현재 프레임의 전신 모든 본을 한 번에 키프레임으로 기록합니다.")
                    .on_disabled_hover_text("먼저 모델을 불러오세요.")
                    .clicked()
                {
                    self.key_all_bones_at_current_time();
                }
                if self.shown(Feature::StretchButtons) {
                    ui.separator();
                    let sel_bounds = self.selected_key_time_bounds();
                    let can_stretch_sel = has_stack && sel_bounds.is_some();
                    if ui
                        .add_enabled(can_stretch_sel, egui::Button::new(t("◀ 선택 구간 줄이기", "◀ Shrink Selection")))
                        .on_hover_text("선택한 구간을 약 20%(최소 1프레임) 짧게 줄여 빠르게 만듭니다. 타임라인 선택 박스 양끝 ◀/▶ 핸들 드래그로 원하는 길이만큼 직접 조절할 수 있습니다.")
                        .on_disabled_hover_text("타임라인 아래 영역을 드래그해 2프레임 이상 구간을 먼저 선택하세요.")
                        .clicked()
                    {
                        self.apply_quick_stretch_selected(0.8);
                    }
                    if ui
                        .add_enabled(can_stretch_sel, egui::Button::new(t("선택 구간 늘리기 ▶", "Stretch Selection ▶")))
                        .on_hover_text("선택한 구간을 약 25%(최소 1프레임) 길게 늘려 느리게 만듭니다. 타임라인 선택 박스 양끝 ◀/▶ 핸들 드래그로 원하는 길이만큼 직접 조절할 수 있습니다.")
                        .on_disabled_hover_text("타임라인 아래 영역을 드래그해 2프레임 이상 구간을 먼저 선택하세요.")
                        .clicked()
                    {
                        self.apply_quick_stretch_selected(1.25);
                    }
                    if ui
                        .add_enabled(can_stretch_sel, egui::Button::new(t("선택 구간을 전체 본으로 넓히기", "Extend Selection to All Bones")))
                        .on_hover_text("현재 선택한 시간 구간을 모든 본 트랙으로 확장해 캐릭터 전체 모션 구간을 함께 늘리거나 줄입니다.")
                        .on_disabled_hover_text("타임라인 아래 영역을 드래그해 2프레임 이상 구간을 먼저 선택하세요.")
                        .clicked()
                    {
                        if let Some((t_mn, t_mx)) = sel_bounds {
                            self.expand_selection_to_all_bones_in_range(t_mn, t_mx);
                        }
                    }
                }
            })
            .on_hover_text("전체 본에 키 찍기, 선택한 구간 줄이기·늘리기");

            if self.shown(Feature::Markers) {
                let marker_count = self.current_stack().map_or(0, |s| s.markers.len());
                let (mut jump_to, mut delete_idx, mut rename, mut add) = (None, None, None, false);
                sticky_menu(ui, format!("{} ({marker_count}) ▼", t("마커", "Markers")), |ui| {
                    add = ui
                        .add_enabled(has_stack, egui::Button::new(t("+ 지금 시간에 마커", "+ Marker Here")).shortcut_text(self.prefs.shortcuts.text(Action::AddMarker)))
                        .on_hover_text("'발 닿음', '타격'처럼 중요한 순간을 표시해 둡니다. 이름에 적은 말은 AI도 읽습니다(list_markers).")
                        .on_disabled_hover_text("먼저 클립을 선택하거나 새로 만드세요.")
                        .clicked();
                    if let Some(st) = self.current_stack() {
                        let fps = f64::from(st.fps().max(1.0));
                        for (i, m) in st.markers.iter().enumerate() {
                            ui.horizontal(|ui| {
                                let mut name = m.name.clone();
                                let edit = ui.add(egui::TextEdit::singleline(&mut name).desired_width(150.0));
                                if edit.on_hover_text("마커 이름").changed() {
                                    rename = Some((i, name));
                                }
                                if ui
                                    .button(format!("{}F", (m.time * fps).round() as i64))
                                    .on_hover_text("이 마커 시간으로 이동")
                                    .clicked()
                                {
                                    jump_to = Some(m.time);
                                }
                                if ui.small_button("×").on_hover_text("마커 삭제").clicked() {
                                    delete_idx = Some(i);
                                }
                            });
                        }
                    }
                })
                .on_hover_text("마커 추가, 이름 변경, 이동, 삭제");
                if let Some((i, name)) = rename {
                    self.record_run(("marker name", i), "마커 이름");
                    if let Some(st) = self.current_stack_mut() {
                        st.markers[i].name = name;
                    }
                }
                if add {
                    self.add_marker_at_current_time();
                }
                if let Some(time) = jump_to {
                    self.playing = false;
                    self.play_time = time;
                    self.sync_working_pose();
                }
                if let Some(i) = delete_idx {
                    self.record_history("마커 지우기");
                    if let Some(st) = self.current_stack_mut() {
                        st.markers.remove(i);
                    }
                }
            }

            ui.separator();
            sticky_menu(ui, t("옵션 ▼", "Options ▼"), |ui| {
                ui.checkbox(&mut self.auto_key, t("자동 키", "Auto-Key"))
                    .on_hover_text("켜면 본을 움직일 때 현재 시간에 자동으로 키프레임이 기록됩니다. 맨 아래 상태 줄에도 켜짐이 표시됩니다.");
                ui.checkbox(&mut self.looping, t("반복 재생", "Loop"))
                    .on_hover_text("끝에 도달하면 처음부터 반복 재생합니다.");
                ui.checkbox(&mut self.timeline_snap_frames, t("프레임 눈금에 맞추기", "Snap to Frames"))
                    .on_hover_text("시간 스크럽 및 키프레임 이동·스케일 시 정수 프레임 눈금에 맞춥니다 (드래그 중 Alt 키를 누르면 미세 이동).");
                ui.checkbox(&mut self.timeline_ripple_scale, t("늘리고 줄일 때 뒤 키도 밀기", "Ripple"))
                    .on_hover_text("구간을 늘리거나 줄일 때(선택 박스 양끝 ◀/▶ 핸들 드래그) 뒤쪽 키프레임과 클립 길이를 자동으로 함께 밀거나 당깁니다.");
                ui.checkbox(&mut self.dopesheet_only_selected, t("선택한 본 트랙만 보기", "Only Selected Tracks"))
                    .on_hover_text("켜면 현재 선택한 본의 트랙만 표시합니다.");
                if ui
                    .button(t("전체 구간 보기", "Fit Whole Clip"))
                    .on_hover_text("클립 전체 구간이 한눈에 보이도록 타임라인 가로 줌을 초기화합니다.")
                    .clicked()
                {
                    self.reset_timeline_view();
                }
            })
            .on_hover_text("자동 키, 반복 재생, 눈금 맞춤, 보기 방식");
        });

        ui.add_space(4.0);
        // Blender-style Timeline / Dope Sheet:
        // Top Ruler (26px) = Time Scrubbing ONLY | Bottom Body = Bone & Keyframe Editing ONLY
        let avail = ui.available_size();
        let canvas_h = avail.y.max(56.0);
        let desired_size = egui::vec2(avail.x.max(80.0), canvas_h);
        let (rect, resp) = ui.allocate_exact_size(desired_size, egui::Sense::click_and_drag());
        self.timeline_hovered = resp.hovered();
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 3.0, egui::Color32::from_rgb(24, 27, 34));
        painter.rect_stroke(
            rect,
            3.0,
            egui::Stroke::new(1.0, egui::Color32::from_rgb(55, 60, 72)),
            egui::StrokeKind::Inside,
        );

        let dur = self.current_stack().map(|s| s.duration()).unwrap_or(2.0).max(0.1);
        let fps = self.current_stack().map(|s| s.fps()).unwrap_or(30.0).max(1.0) as f64;
        if self.tl_view_end <= self.tl_view_start + 0.05 {
            self.tl_view_start = 0.0;
            self.tl_view_end = dur.max(0.2);
        }

        let show_dopesheet = canvas_h >= 72.0;
        let ruler_h = 26.0_f32;
        let hscroll_h = 9.0_f32;
        let vscroll_w = if show_dopesheet { 9.0_f32 } else { 0.0_f32 };
        let label_col_w = if show_dopesheet { 136.0_f32 } else { 0.0_f32 };
        let pad_x = 12.0_f32;
        let body_bottom = (rect.max.y - hscroll_h).max(rect.min.y + ruler_h + 18.0);
        let track_area_left = rect.min.x + label_col_w;
        let track_area_right = (rect.max.x - vscroll_w).max(track_area_left + 40.0);
        let track_left = track_area_left + pad_x;
        let track_w = (track_area_right - pad_x - track_left).max(16.0);

        let view_start = self.tl_view_start;
        let view_span = (self.tl_view_end - self.tl_view_start).max(0.05);
        let x_for_time = |t: f64| -> f32 {
            let frac = ((t - view_start) / view_span) as f32;
            track_left + frac * track_w
        };
        let time_for_x = |x: f32| -> f64 {
            let frac = ((x - track_left) / track_w) as f64;
            (view_start + frac * view_span).max(0.0)
        };
        self.last_timeline_rect = Some(rect);
        self.last_timeline_hover_time = ui
            .ctx()
            .input(|i| i.pointer.hover_pos().or_else(|| i.pointer.interact_pos()))
            .filter(|p| rect.contains(*p))
            .map(|p| time_for_x(p.x).clamp(0.0, dur));

        // Top Ruler header background
        let ruler_rect = egui::Rect::from_min_max(
            egui::pos2(rect.min.x + 1.0, rect.min.y + 1.0),
            egui::pos2(track_area_right, rect.min.y + ruler_h),
        );
        painter.rect_filled(ruler_rect, 0.0, egui::Color32::from_rgb(18, 20, 26));

        // Active clip range shading [0, dur] vs outside range
        let x_clip_0 = x_for_time(0.0).clamp(track_area_left, track_area_right);
        let x_clip_1 = x_for_time(dur).clamp(track_area_left, track_area_right);
        if x_clip_0 > track_area_left {
            painter.rect_filled(
                egui::Rect::from_min_max(
                    egui::pos2(track_area_left, rect.min.y + ruler_h),
                    egui::pos2(x_clip_0, body_bottom),
                ),
                0.0,
                egui::Color32::from_rgba_unmultiplied(0, 0, 0, 48),
            );
        }
        if x_clip_1 < track_area_right {
            painter.rect_filled(
                egui::Rect::from_min_max(
                    egui::pos2(x_clip_1, rect.min.y + ruler_h),
                    egui::pos2(track_area_right, body_bottom),
                ),
                0.0,
                egui::Color32::from_rgba_unmultiplied(0, 0, 0, 48),
            );
        }

        // Shaded Work Range [work_start, work_end]
        if self.use_work_range && self.work_end > self.work_start + 1e-3 {
            let x0 = x_for_time(self.work_start).clamp(track_area_left, track_area_right);
            let x1 = x_for_time(self.work_end).clamp(track_area_left, track_area_right);
            if x1 > x0 {
                painter.rect_filled(
                    egui::Rect::from_min_max(
                        egui::pos2(x0, rect.min.y + 1.0),
                        egui::pos2(x1, body_bottom),
                    ),
                    0.0,
                    egui::Color32::from_rgba_unmultiplied(65, 145, 240, 28),
                );
                painter.line_segment(
                    [egui::pos2(x0, rect.min.y + 1.0), egui::pos2(x0, body_bottom)],
                    egui::Stroke::new(1.5, egui::Color32::from_rgb(90, 175, 255)),
                );
                painter.line_segment(
                    [egui::pos2(x1, rect.min.y + 1.0), egui::pos2(x1, body_bottom)],
                    egui::Stroke::new(1.5, egui::Color32::from_rgb(90, 175, 255)),
                );
            }
        }

        // Adaptive Blender-style frame ruler ticks + vertical grid lines
        let px_per_sec = track_w / view_span as f32;
        let px_per_frame = px_per_sec / fps as f32;
        let frame_steps = [1_i64, 2, 5, 10, 15, 30, 60, 120, 300, 600];
        let major_step_f = frame_steps
            .iter()
            .copied()
            .find(|&s| (s as f32) * px_per_frame >= 56.0)
            .unwrap_or(600);
        let first_f = ((view_start * fps).floor() as i64).max(0);
        let last_f = ((self.tl_view_end * fps).ceil() as i64).max(first_f);
        let start_major = (first_f / major_step_f) * major_step_f;

        if px_per_frame >= 6.0 {
            for f in first_f..=last_f {
                let x = x_for_time(f as f64 / fps);
                if x >= track_area_left && x <= track_area_right {
                    painter.line_segment(
                        [
                            egui::pos2(x, rect.min.y + ruler_h - 6.0),
                            egui::pos2(x, rect.min.y + ruler_h),
                        ],
                        egui::Stroke::new(1.0, egui::Color32::from_rgb(68, 74, 88)),
                    );
                }
            }
        }
        let mut f_cur = start_major;
        while f_cur <= last_f {
            let t = f_cur as f64 / fps;
            let x = x_for_time(t);
            if x >= track_area_left && x <= track_area_right {
                painter.line_segment(
                    [egui::pos2(x, rect.min.y + ruler_h), egui::pos2(x, body_bottom)],
                    egui::Stroke::new(1.0, egui::Color32::from_rgb(34, 38, 48)),
                );
                painter.line_segment(
                    [
                        egui::pos2(x, rect.min.y + ruler_h - 11.0),
                        egui::pos2(x, rect.min.y + ruler_h),
                    ],
                    egui::Stroke::new(1.0, egui::Color32::from_rgb(105, 112, 130)),
                );
                let lbl = if px_per_frame * major_step_f as f32 >= 95.0 {
                    format!("{f_cur} ({t:.2}s)")
                } else {
                    format!("{f_cur}")
                };
                painter.text(
                    egui::pos2(x + 3.0, rect.min.y + 4.0),
                    egui::Align2::LEFT_TOP,
                    lbl,
                    egui::FontId::monospace(10.5),
                    egui::Color32::from_rgb(175, 182, 198),
                );
            }
            f_cur += major_step_f;
        }

        if show_dopesheet {
            painter.text(
                egui::pos2(rect.min.x + 6.0, rect.min.y + ruler_h * 0.5),
                egui::Align2::LEFT_CENTER,
                t("시간 / 본", "Time / Channels"),
                egui::FontId::proportional(11.0),
                egui::Color32::from_rgb(150, 158, 175),
            );
            painter.line_segment(
                [
                    egui::pos2(track_area_left, rect.min.y),
                    egui::pos2(track_area_left, body_bottom),
                ],
                egui::Stroke::new(1.0, egui::Color32::from_rgb(62, 68, 82)),
            );
        }
        painter.line_segment(
            [
                egui::pos2(rect.min.x, rect.min.y + ruler_h),
                egui::pos2(track_area_right, rect.min.y + ruler_h),
            ],
            egui::Stroke::new(1.2, egui::Color32::from_rgb(72, 80, 98)),
        );

        // Keys marked Breakdown or Extreme, by bone, for the diamond colours below.
        let kind_marks: Vec<(usize, f64, KeyKind)> = self
            .current_stack()
            .map(|st| {
                st.active_clip()
                    .tracks
                    .iter()
                    .flat_map(|tr| tr.key_kinds.iter().filter(|(t, _)| tr.has_key_at(*t, KEY_EPS)).map(move |&(t, k)| (tr.bone_index, t, k)))
                    .collect()
            })
            .unwrap_or_default();
        let kind_of = |bi: Option<usize>, t: f64| -> KeyKind {
            // On the summary row (no bone) the strongest mark in the column wins.
            kind_marks
                .iter()
                .filter(|&&(b, kt, _)| bi.is_none_or(|bi| bi == b) && (kt - t).abs() <= KEY_EPS)
                .map(|&(_, _, k)| k)
                .max_by_key(|k| match k {
                    KeyKind::Key => 0,
                    KeyKind::Breakdown => 1,
                    KeyKind::Extreme => 2,
                })
                .unwrap_or_default()
        };
        let (all_keys, track_rows): (
            Vec<f64>,
            Vec<(usize, String, Vec<f64>, Vec<(f64, f64)>)>,
        ) = if let Some(st) = self.current_stack() {
            let clip = st.active_clip();
            let ak = clip.all_key_times();
            let rows = if show_dopesheet {
                clip.tracks
                    .iter()
                    .filter(|tr| {
                        !self.dopesheet_only_selected
                            || !self.has_any_bone_selected()
                            || self.is_bone_selected(tr.bone_index)
                    })
                    .map(|tr| {
                        let name = self
                            .model
                            .as_ref()
                            .and_then(|m| m.skeleton.bones.get(tr.bone_index))
                            .map(|b| b.name.clone())
                            .unwrap_or_else(|| format!("Bone {}", tr.bone_index));
                        let kts = tr.key_times();
                        let mut holds = Vec::new();
                        for pair in kts.windows(2) {
                            let (t0, t1) = (pair[0], pair[1]);
                            let a = clip.sample_track_transform(tr.bone_index, t0);
                            let b = clip.sample_track_transform(tr.bone_index, t1);
                            if let (Some((ta, ra, sa)), Some((tb, rb, sb))) = (a, b) {
                                let t_same = match (ta, tb) {
                                    (Some(va), Some(vb)) => (va - vb).length() < 1e-4,
                                    (None, None) => true,
                                    _ => false,
                                };
                                let r_same = match (ra, rb) {
                                    (Some(qa), Some(qb)) => qa.dot(qb).abs() > 0.99995,
                                    (None, None) => true,
                                    _ => false,
                                };
                                let s_same = match (sa, sb) {
                                    (Some(va), Some(vb)) => (va - vb).length() < 1e-4,
                                    (None, None) => true,
                                    _ => false,
                                };
                                if t_same && r_same && s_same {
                                    holds.push((t0, t1));
                                }
                            }
                        }
                        (tr.bone_index, name, kts, holds)
                    })
                    .collect()
            } else {
                Vec::new()
            };
            (ak, rows)
        } else {
            (Vec::new(), Vec::new())
        };

        // The tracks of the selected bones come first, the rest fold away by body part, so the
        // track being worked on never has to be looked for among a hundred.
        if !self.timeline_hovered {
            self.tl_top_bones = if self.all_bones_selected { Vec::new() } else { self.render_opts.selected_bones.clone() };
        }
        let mut part_bones: Vec<Vec<usize>> = vec![Vec::new(); BodyPartGroup::ALL.len()];
        let track_rows = match &self.model {
            Some(m) if show_dopesheet && !self.dopesheet_only_selected => {
                let (mut rows, rest): (Vec<_>, Vec<_>) =
                    track_rows.into_iter().partition(|r| self.tl_top_bones.contains(&r.0));
                let body = read_body(&m.skeleton);
                let parts: Vec<BodyPartGroup> = rest.iter().map(|r| body.parts[r.0]).collect();
                let mut rest: Vec<Option<_>> = rest.into_iter().map(Some).collect();
                for (pi, part) in BodyPartGroup::ALL.iter().enumerate() {
                    let members: Vec<_> = (0..rest.len()).filter(|&i| parts[i] == *part).filter_map(|i| rest[i].take()).collect();
                    if members.is_empty() {
                        continue;
                    }
                    let open = self.tl_open_parts.contains(part);
                    let mut keys: Vec<f64> = members.iter().flat_map(|r| r.2.iter().copied()).collect();
                    keys.sort_by(|a, b| a.total_cmp(b));
                    keys.dedup_by(|a, b| (*a - *b).abs() <= KEY_EPS);
                    part_bones[pi] = members.iter().map(|r| r.0).collect();
                    let arrow = if open { "▼" } else { "▶" };
                    rows.push((GROUP_ROW + pi, format!("{arrow} {} ({})", part_name(*part, body.four_legged), members.len()), keys, Vec::new()));
                    if open {
                        rows.extend(members);
                    }
                }
                rows
            }
            _ => track_rows,
        };
        // The bones whose keys a row shows: its own, or the whole part's on a header row.
        let row_bones = |bi: usize| if bi >= GROUP_ROW { part_bones[bi - GROUP_ROW].clone() } else { vec![bi] };

        let row_h = 19.0_f32;
        let summary_y0 = rect.min.y + ruler_h;
        let summary_cy = if show_dopesheet {
            summary_y0 + row_h * 0.5
        } else {
            (summary_y0 + body_bottom) * 0.5
        };

        // Summary Row (Row 0) — Blender amber/brown summary strip
        let summary_row_rect = egui::Rect::from_min_max(
            egui::pos2(rect.min.x + 1.0, summary_y0),
            egui::pos2(
                track_area_right,
                if show_dopesheet { summary_y0 + row_h } else { body_bottom },
            ),
        );
        painter.rect_filled(
            summary_row_rect,
            0.0,
            if self.all_bones_selected {
                egui::Color32::from_rgba_unmultiplied(150, 100, 32, 115)
            } else {
                egui::Color32::from_rgba_unmultiplied(88, 58, 26, 85)
            },
        );
        if show_dopesheet {
            painter.text(
                egui::pos2(rect.min.x + 6.0, summary_cy),
                egui::Align2::LEFT_CENTER,
                t("◆ 전체 본", "◆ All Bones"),
                egui::FontId::proportional(11.5),
                if self.all_bones_selected {
                    egui::Color32::from_rgb(255, 225, 110)
                } else {
                    egui::Color32::from_rgb(235, 210, 175)
                },
            );
            painter.line_segment(
                [
                    egui::pos2(rect.min.x + 1.0, summary_y0 + row_h),
                    egui::pos2(track_area_right, summary_y0 + row_h),
                ],
                egui::Stroke::new(1.0, egui::Color32::from_rgb(62, 54, 46)),
            );
        }

        // Selection time bounds & bone coverage for full-height Stretch Box
        let sel_time_bounds: Option<(f64, f64)> = match &self.timeline_key_action {
            Some(TimelineKeyAction::Scale { cur_min, cur_max, .. })
                if *cur_max - *cur_min > KEY_EPS =>
            {
                Some((*cur_min, *cur_max))
            }
            _ => self.selected_key_time_bounds(),
        };
        let sel_bone_set: std::collections::BTreeSet<usize> =
            self.selected_keys.iter().map(|&(b, _)| b).collect();
        let all_range_bones_selected = match (sel_time_bounds, self.current_stack()) {
            (Some((t_mn, t_mx)), Some(st)) => !st.active_clip().tracks.iter().any(|tr| {
                !sel_bone_set.contains(&tr.bone_index)
                    && tr
                        .key_times()
                        .into_iter()
                        .any(|kt| kt >= t_mn - KEY_EPS && kt <= t_mx + KEY_EPS)
            }),
            _ => false,
        };

        // Draw summary diamonds
        for t in &all_keys {
            let x = x_for_time(*t);
            if x < track_area_left || x > track_area_right {
                continue;
            }
            let any_sel_at_t = self
                .selected_keys
                .iter()
                .any(|&(_, kt)| (kt - *t).abs() <= KEY_EPS);
            let kind = kind_of(None, *t);
            if any_sel_at_t {
                let r = key_kind_radius(kind, 5.5);
                draw_diamond(&painter, egui::pos2(x, summary_cy), r + 1.0, egui::Color32::from_rgb(20, 24, 32));
                draw_diamond(&painter, egui::pos2(x, summary_cy), r, egui::Color32::from_rgb(255, 240, 85));
            } else if self.all_bones_selected {
                let (r, c) = key_kind_style(kind, 4.3, egui::Color32::from_rgb(205, 145, 52));
                draw_diamond(&painter, egui::pos2(x, summary_cy), r, c);
            } else {
                let (r, c) = key_kind_style(kind, 4.1, egui::Color32::from_rgb(198, 204, 214));
                draw_diamond(&painter, egui::pos2(x, summary_cy), r, c);
            }
        }

        // Per-bone Dope Sheet rows
        let max_rows = if show_dopesheet {
            (((body_bottom - (summary_y0 + row_h)) / row_h).floor() as usize).max(1)
        } else {
            0
        };
        let max_scroll = track_rows.len().saturating_sub(max_rows);
        self.dopesheet_scroll_row = self.dopesheet_scroll_row.min(max_scroll);

        let mut max_selected_vis_y = summary_y0 + row_h;
        if show_dopesheet {
            for (vis_ri, (bi, bname, bkeys, holds)) in track_rows
                .iter()
                .skip(self.dopesheet_scroll_row)
                .take(max_rows)
                .enumerate()
            {
                let y0 = summary_y0 + row_h * (vis_ri as f32 + 1.0);
                let cy = y0 + row_h * 0.5;
                let bones = row_bones(*bi);
                if bones.iter().any(|b| sel_bone_set.contains(b)) {
                    max_selected_vis_y = max_selected_vis_y.max((y0 + row_h).min(body_bottom - 1.0));
                }
                let is_group = *bi >= GROUP_ROW;
                let is_sel = !is_group && self.is_bone_selected(*bi);
                if is_group {
                    painter.rect_filled(
                        egui::Rect::from_min_max(
                            egui::pos2(rect.min.x + 1.0, y0),
                            egui::pos2(track_area_right, y0 + row_h),
                        ),
                        0.0,
                        egui::Color32::from_rgba_unmultiplied(120, 150, 200, 26),
                    );
                } else if is_sel {
                    painter.rect_filled(
                        egui::Rect::from_min_max(
                            egui::pos2(rect.min.x + 1.0, y0),
                            egui::pos2(track_area_right, y0 + row_h),
                        ),
                        0.0,
                        egui::Color32::from_rgba_unmultiplied(255, 168, 38, 20),
                    );
                } else if (vis_ri + self.dopesheet_scroll_row) % 2 == 1 {
                    painter.rect_filled(
                        egui::Rect::from_min_max(
                            egui::pos2(rect.min.x + 1.0, y0),
                            egui::pos2(track_area_right, y0 + row_h),
                        ),
                        0.0,
                        egui::Color32::from_rgba_unmultiplied(255, 255, 255, 7),
                    );
                }
                let name_col = egui::Rect::from_min_max(rect.min, egui::pos2(track_area_left - 2.0, rect.max.y));
                painter.with_clip_rect(name_col.intersect(painter.clip_rect())).text(
                    egui::pos2(rect.min.x + if is_group { 4.0 } else { 14.0 }, cy),
                    egui::Align2::LEFT_CENTER,
                    crate::lang::name_tail(bname, 22),
                    egui::FontId::proportional(11.0),
                    if is_sel {
                        egui::Color32::from_rgb(255, 200, 95)
                    } else {
                        egui::Color32::from_rgb(178, 185, 200)
                    },
                );

                // Blender hold bars between identical consecutive keys
                for &(t0, t1) in holds {
                    let x0 = x_for_time(t0).clamp(track_area_left, track_area_right);
                    let x1 = x_for_time(t1).clamp(track_area_left, track_area_right);
                    if x1 > x0 + 2.0 {
                        painter.rect_filled(
                            egui::Rect::from_min_max(
                                egui::pos2(x0, cy - 1.5),
                                egui::pos2(x1, cy + 1.5),
                            ),
                            0.0,
                            egui::Color32::from_rgba_unmultiplied(150, 195, 230, 50),
                        );
                    }
                }

                for t in bkeys {
                    let x = x_for_time(*t);
                    if x < track_area_left || x > track_area_right {
                        continue;
                    }
                    let key_sel = bones.iter().any(|&b| self.has_key_selected(b, *t));
                    let kind = kind_of(Some(*bi), *t);
                    if key_sel {
                        let r = key_kind_radius(kind, 5.3);
                        draw_diamond(&painter, egui::pos2(x, cy), r + 1.0, egui::Color32::from_rgb(22, 26, 34));
                        draw_diamond(&painter, egui::pos2(x, cy), r, egui::Color32::from_rgb(255, 240, 85));
                    } else if is_sel {
                        let (r, c) = key_kind_style(kind, 4.0, egui::Color32::from_rgb(190, 132, 48));
                        draw_diamond(&painter, egui::pos2(x, cy), r, c);
                    } else {
                        let (r, c) = key_kind_style(kind, 3.8, egui::Color32::from_rgb(142, 152, 170));
                        draw_diamond(&painter, egui::pos2(x, cy), r, c);
                    }
                }
            }
        }

        // Full-Height Selection Stretch Box & Prominent ◀ / ▶ Left/Right Grip Handles
        let sel_box_bottom = if !show_dopesheet || all_range_bones_selected {
            (body_bottom - 1.0).max(summary_y0 + row_h)
        } else {
            max_selected_vis_y.clamp(summary_y0 + row_h, (body_bottom - 1.0).max(summary_y0 + row_h))
        };
        let mut scale_handle_l: Option<f32> = None;
        let mut scale_handle_r: Option<f32> = None;
        let hover_pos_now = ui.ctx().input(|i| i.pointer.hover_pos());
        if let Some((t_mn, t_mx)) = sel_time_bounds {
            let xl = x_for_time(t_mn) - 8.0;
            let xr = x_for_time(t_mx) + 8.0;
            scale_handle_l = Some(xl);
            scale_handle_r = Some(xr);
            let clamp_l = xl.clamp(track_area_left, track_area_right);
            let clamp_r = xr.clamp(track_area_left, track_area_right);
            let is_scaling = matches!(self.timeline_key_action, Some(TimelineKeyAction::Scale { .. }));

            if clamp_r > clamp_l {
                painter.rect_filled(
                    egui::Rect::from_min_max(
                        egui::pos2(clamp_l, summary_y0 + 1.0),
                        egui::pos2(clamp_r, sel_box_bottom),
                    ),
                    2.0,
                    if is_scaling {
                        egui::Color32::from_rgba_unmultiplied(80, 195, 255, 34)
                    } else {
                        egui::Color32::from_rgba_unmultiplied(65, 175, 255, 22)
                    },
                );
                painter.rect_filled(
                    egui::Rect::from_min_max(
                        egui::pos2(clamp_l, summary_y0 + 1.0),
                        egui::pos2(clamp_r, summary_y0 + row_h - 1.0),
                    ),
                    2.0,
                    egui::Color32::from_rgba_unmultiplied(255, 210, 75, 52),
                );
                let border_col = egui::Color32::from_rgb(95, 195, 255);
                painter.line_segment(
                    [egui::pos2(clamp_l, summary_y0 + 1.0), egui::pos2(clamp_r, summary_y0 + 1.0)],
                    egui::Stroke::new(1.5, border_col),
                );
                painter.line_segment(
                    [egui::pos2(clamp_l, sel_box_bottom), egui::pos2(clamp_r, sel_box_bottom)],
                    egui::Stroke::new(1.5, border_col),
                );
            }

            let over_l = hover_pos_now.is_some_and(|p| {
                p.y >= summary_y0 && p.y <= sel_box_bottom && (p.x - xl).abs() <= 6.5
            });
            let over_r = hover_pos_now.is_some_and(|p| {
                p.y >= summary_y0 && p.y <= sel_box_bottom && (p.x - xr).abs() <= 6.5
            });
            for (hx, is_left, hot) in [(xl, true, over_l), (xr, false, over_r)] {
                if hx >= track_area_left - 2.0 && hx <= track_area_right + 2.0 {
                    let bar_col = if is_scaling || hot {
                        egui::Color32::from_rgb(255, 245, 145)
                    } else {
                        egui::Color32::from_rgb(255, 212, 68)
                    };
                    let handle_rect = egui::Rect::from_min_max(
                        egui::pos2(hx - 3.5, summary_y0 + 1.0),
                        egui::pos2(hx + 3.5, sel_box_bottom),
                    );
                    painter.rect_filled(handle_rect, 2.0, bar_col);
                    let mid_y = (summary_y0 + row_h + sel_box_bottom) * 0.5;
                    if sel_box_bottom - (summary_y0 + row_h) >= 24.0 {
                        painter.line_segment(
                            [egui::pos2(hx - 1.0, mid_y - 7.0), egui::pos2(hx - 1.0, mid_y + 7.0)],
                            egui::Stroke::new(1.0, egui::Color32::from_rgb(35, 32, 24)),
                        );
                        painter.line_segment(
                            [egui::pos2(hx + 1.0, mid_y - 7.0), egui::pos2(hx + 1.0, mid_y + 7.0)],
                            egui::Stroke::new(1.0, egui::Color32::from_rgb(35, 32, 24)),
                        );
                    }
                    painter.text(
                        egui::pos2(hx, summary_cy),
                        egui::Align2::CENTER_CENTER,
                        if is_left { "◀" } else { "▶" },
                        egui::FontId::proportional(9.5),
                        egui::Color32::from_rgb(24, 24, 30),
                    );
                }
            }

            // Live frame-span badge centered along the top of the Selection Stretch Box
            let f_mn = (t_mn * fps).round() as i64;
            let f_mx = (t_mx * fps).round() as i64;
            let span_f = (f_mx - f_mn).max(1);
            let badge_text = if let Some(TimelineKeyAction::Scale {
                orig_min, orig_max, ..
            }) = &self.timeline_key_action
            {
                let orig_f = ((*orig_max - *orig_min) * fps).round().max(1.0) as i64;
                let ratio = (t_mx - t_mn) / (*orig_max - *orig_min).max(1e-4);
                let diff_f = span_f - orig_f;
                format!("{orig_f}F → {span_f}F ({ratio:.2}x · {diff_f:+}F)")
            } else if all_range_bones_selected {
                format!("전체 · {f_mn}..{f_mx}F ({span_f}F)")
            } else {
                format!("{}본 · {f_mn}..{f_mx}F ({span_f}F)", sel_bone_set.len())
            };
            let pill_w = (badge_text.len() as f32 * 6.2 + 12.0).min((track_area_right - track_area_left - 8.0).max(40.0));
            let pill_cx = ((clamp_l + clamp_r) * 0.5)
                .clamp(track_area_left + pill_w * 0.5 + 4.0, track_area_right - pill_w * 0.5 - 4.0);
            let pill_rect = egui::Rect::from_center_size(
                egui::pos2(pill_cx, summary_cy),
                egui::vec2(pill_w, 15.0),
            );
            painter.rect_filled(
                pill_rect,
                3.0,
                if is_scaling {
                    egui::Color32::from_rgba_unmultiplied(30, 95, 165, 230)
                } else {
                    egui::Color32::from_rgba_unmultiplied(24, 30, 42, 215)
                },
            );
            painter.text(
                pill_rect.center(),
                egui::Align2::CENTER_CENTER,
                badge_text,
                egui::FontId::monospace(10.0),
                egui::Color32::from_rgb(255, 236, 130),
            );
        }

        // Right vertical scrollbar & bottom horizontal scrollbar
        let vscroll_rect = egui::Rect::from_min_max(
            egui::pos2(track_area_right, summary_y0),
            egui::pos2(rect.max.x - 1.0, body_bottom),
        );
        let hscroll_rect = egui::Rect::from_min_max(
            egui::pos2(track_area_left, body_bottom),
            egui::pos2(track_area_right, rect.max.y - 1.0),
        );
        if show_dopesheet {
            painter.rect_filled(vscroll_rect, 0.0, egui::Color32::from_rgb(18, 20, 26));
            if max_scroll > 0 {
                let vh = vscroll_rect.height().max(12.0);
                let thumb_h = ((max_rows as f32 / track_rows.len() as f32) * vh).max(18.0);
                let frac = self.dopesheet_scroll_row as f32 / max_scroll as f32;
                let ty = vscroll_rect.min.y + frac * (vh - thumb_h);
                painter.rect_filled(
                    egui::Rect::from_min_max(
                        egui::pos2(vscroll_rect.min.x + 1.5, ty),
                        egui::pos2(vscroll_rect.max.x - 1.5, ty + thumb_h),
                    ),
                    3.0,
                    egui::Color32::from_rgb(110, 120, 138),
                );
            }
        }
        painter.rect_filled(hscroll_rect, 0.0, egui::Color32::from_rgb(18, 20, 26));
        let total_t_max = dur.max(self.tl_view_end).max(0.2);
        let total_t_min = 0.0_f64.min(self.tl_view_start);
        let total_t_span = (total_t_max - total_t_min).max(0.1);
        let hw = hscroll_rect.width().max(20.0);
        let h_thumb_w = ((view_span / total_t_span) as f32 * hw).clamp(24.0, hw);
        let h_frac = ((self.tl_view_start - total_t_min) / (total_t_span - view_span).max(1e-4)).clamp(0.0, 1.0) as f32;
        let hx = hscroll_rect.min.x + h_frac * (hw - h_thumb_w);
        painter.rect_filled(
            egui::Rect::from_min_max(
                egui::pos2(hx, hscroll_rect.min.y + 1.5),
                egui::pos2(hx + h_thumb_w, hscroll_rect.max.y - 1.5),
            ),
            3.0,
            egui::Color32::from_rgb(110, 120, 138),
        );

        // Markers: orange line through the tracks, flag + name in the ruler
        let marker_color = egui::Color32::from_rgb(240, 160, 60);
        for m in self.current_stack().map(|s| s.markers.as_slice()).unwrap_or_default() {
            let x = x_for_time(m.time);
            if x < track_area_left || x > track_area_right {
                continue;
            }
            painter.line_segment(
                [egui::pos2(x, rect.min.y + ruler_h), egui::pos2(x, body_bottom)],
                egui::Stroke::new(1.0, marker_color.gamma_multiply(0.55)),
            );
            let tip = egui::pos2(x, rect.min.y + ruler_h);
            painter.add(egui::Shape::convex_polygon(
                vec![tip, egui::pos2(x - 4.5, tip.y - 7.0), egui::pos2(x + 4.5, tip.y - 7.0)],
                marker_color,
                egui::Stroke::NONE,
            ));
            // Backed label so it stays readable over the frame numbers.
            let galley =
                painter.layout_no_wrap(m.name.clone(), egui::FontId::proportional(10.0), marker_color);
            let label_pos = egui::pos2(x + 5.0, rect.min.y + 2.0);
            painter.rect_filled(
                egui::Rect::from_min_size(label_pos, galley.size()).expand(1.5),
                2.0,
                egui::Color32::from_rgb(18, 20, 26),
            );
            painter.galley(label_pos, galley, marker_color);
        }

        // Blender-style Blue Playhead Line + Top Frame Badge
        let ph_x = x_for_time(self.play_time);
        if ph_x >= track_area_left && ph_x <= track_area_right {
            painter.line_segment(
                [egui::pos2(ph_x, rect.min.y + ruler_h), egui::pos2(ph_x, body_bottom)],
                egui::Stroke::new(1.8, egui::Color32::from_rgb(72, 150, 250)),
            );
            let cur_f = (self.play_time * fps).round() as i64;
            let badge_txt = format!("{cur_f}");
            let badge_w = (badge_txt.len() as f32 * 7.5 + 12.0).max(26.0);
            let badge_rect = egui::Rect::from_center_size(
                egui::pos2(
                    ph_x.clamp(track_area_left + badge_w * 0.5, track_area_right - badge_w * 0.5),
                    rect.min.y + ruler_h * 0.5,
                ),
                egui::vec2(badge_w, 18.0),
            );
            painter.rect_filled(badge_rect, 4.0, egui::Color32::from_rgb(56, 132, 238));
            painter.text(
                badge_rect.center(),
                egui::Align2::CENTER_CENTER,
                badge_txt,
                egui::FontId::monospace(11.0),
                egui::Color32::WHITE,
            );
        }

        // Draw active Box Select marquee rectangle
        if let (Some(p0), Some(p1)) = (self.box_select_start, self.box_select_cur) {
            let sel_rect = egui::Rect::from_two_pos(p0, p1);
            painter.rect_filled(
                sel_rect,
                1.0,
                egui::Color32::from_rgba_unmultiplied(80, 165, 255, 45),
            );
            painter.rect_stroke(
                sel_rect,
                1.0,
                egui::Stroke::new(1.2, egui::Color32::from_rgb(110, 190, 255)),
                egui::StrokeKind::Inside,
            );
        }

        // Hover cursor feedback for stretch handles and selection header grab bar
        if let Some(hpos) = hover_pos_now {
            if rect.contains(hpos) {
                let over_handle = (hpos.y >= summary_y0 && hpos.y <= sel_box_bottom)
                    && (scale_handle_l.is_some_and(|lx| (hpos.x - lx).abs() <= 6.5)
                        || scale_handle_r.is_some_and(|rx| (hpos.x - rx).abs() <= 6.5));
                let over_header = (hpos.y >= summary_y0 && hpos.y <= summary_y0 + row_h)
                    && scale_handle_l.is_some_and(|lx| hpos.x > lx + 6.5)
                    && scale_handle_r.is_some_and(|rx| hpos.x < rx - 6.5);
                if over_handle || matches!(self.timeline_key_action, Some(TimelineKeyAction::Scale { .. })) {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
                } else if over_header {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
                }
            }
        }

        let (shift_down, ctrl_down, alt_down) = ui.ctx().input(|i| {
            (
                i.modifiers.shift,
                i.modifiers.ctrl || i.modifiers.command,
                i.modifiers.alt,
            )
        });

        // 1. Mouse Wheel: Horizontal Time Zoom (over tracks) or Vertical Bone Scroll (over channel list or Shift+Wheel)
        if resp.hovered() {
            // egui hands Shift+wheel over as sideways scrolling.
            let wheel = ui.ctx().input(|i| i.smooth_scroll_delta);
            let wheel_y = if shift_down { wheel.x + wheel.y } else { wheel.y };
            if wheel_y != 0.0 {
                let hover_x = ui
                    .ctx()
                    .input(|i| i.pointer.hover_pos())
                    .map(|p| p.x)
                    .unwrap_or(track_left);
                if show_dopesheet && (hover_x < track_area_left || shift_down) {
                    if max_scroll > 0 {
                        // One notch arrives spread over many frames, so count points, not frames.
                        self.timeline_wheel_accum_y -= wheel_y;
                        let step = (self.timeline_wheel_accum_y / row_h).trunc() as isize;
                        self.timeline_wheel_accum_y -= step as f32 * row_h;
                        self.dopesheet_scroll_row =
                            (self.dopesheet_scroll_row as isize + step).clamp(0, max_scroll as isize) as usize;
                    }
                } else {
                    let anchor_t = time_for_x(hover_x);
                    let factor = (-wheel_y as f64 * 0.0025).exp().clamp(0.5, 2.0);
                    let new_span = (view_span * factor).clamp(0.1, (dur * 4.0).max(10.0));
                    let frac = ((anchor_t - view_start) / view_span).clamp(0.0, 1.0);
                    let mut new_start = anchor_t - frac * new_span;
                    if new_start < -0.5 {
                        new_start = -0.5;
                    }
                    self.tl_view_start = new_start;
                    self.tl_view_end = new_start + new_span;
                }
            }
        }

        // 2. MMB or RMB Drag: 2D Pan (Horizontal Time + Vertical Bone Scroll)
        if resp.dragged_by(egui::PointerButton::Middle)
            || (self.timeline_key_action.is_none() && resp.dragged_by(egui::PointerButton::Secondary))
        {
            let delta = resp.drag_delta();
            if delta.x.abs() > 0.01 {
                let dt_pan = -(delta.x as f64 / track_w as f64) * view_span;
                let new_start = (self.tl_view_start + dt_pan).max(-0.5);
                self.tl_view_start = new_start;
                self.tl_view_end = new_start + view_span;
            }
            if show_dopesheet && max_scroll > 0 && delta.y.abs() > 0.01 {
                self.timeline_pan_accum_y -= delta.y;
                let row_delta = (self.timeline_pan_accum_y / row_h).trunc() as isize;
                if row_delta != 0 {
                    self.timeline_pan_accum_y -= row_delta as f32 * row_h;
                    self.dopesheet_scroll_row =
                        (self.dopesheet_scroll_row as isize + row_delta).clamp(0, max_scroll as isize) as usize;
                }
            }
        } else {
            self.timeline_pan_accum_y = 0.0;
        }

        // Double-click MMB resets timeline view zoom
        if resp.double_clicked_by(egui::PointerButton::Middle) {
            self.reset_timeline_view();
        }

        // 3. Right-click (without drag) opens a menu for what is under the cursor
        if self.timeline_key_action.is_none() && !self.rmb_cancel {
            if let Some(pos) = resp.interact_pointer_pos().filter(|_| resp.secondary_clicked()) {
                let near = |keys: &[f64]| keys.iter().copied().find(|&kt| (x_for_time(kt) - pos.x).abs() <= 7.5);
                let in_tracks = pos.x >= track_area_left && pos.x <= track_area_right;
                let key = if in_tracks && show_dopesheet && pos.y > summary_y0 + row_h {
                    let vis_ri = ((pos.y - (summary_y0 + row_h)) / row_h).floor() as usize;
                    track_rows
                        .get(vis_ri + self.dopesheet_scroll_row)
                        .and_then(|(bi, _, bkeys, _)| near(bkeys).map(|kt| (*bi, kt)))
                } else {
                    None
                };
                let column = if in_tracks && pos.y > summary_y0 && pos.y <= summary_y0 + row_h {
                    near(&all_keys)
                } else {
                    None
                };
                let time = ((time_for_x(pos.x.max(track_area_left)) * fps).round() / fps).clamp(0.0, dur);
                self.tl_menu = Some(TlMenu { time, key, column });
            }
            enum Pick {
                DeleteKey(usize, f64),
                DeleteColumn(f64),
                DeleteSelected,
                Go,
                KeyHere,
                MarkerHere,
                RangeIn,
                RangeOut,
                Fit,
            }
            let mut pick = None;
            if let Some(m) = self.tl_menu {
                resp.context_menu(|ui| {
                    if let Some((bi, kt)) = m.key {
                        if ui.button(t("이 키 지우기", "Delete This Key")).clicked() {
                            pick = Some(Pick::DeleteKey(bi, kt));
                        }
                    }
                    if let Some(kt) = m.column {
                        if ui.button(t("이 시간의 전체 본 키 지우기", "Delete Every Key at This Time")).clicked() {
                            pick = Some(Pick::DeleteColumn(kt));
                        }
                    }
                    if self.selected_keys.len() > 1
                        && ui
                            .button(format!("{} ({})", t("선택한 키 지우기", "Delete Selected Keys"), self.selected_keys.len()))
                            .clicked()
                    {
                        pick = Some(Pick::DeleteSelected);
                    }
                    if m.key.is_some() || m.column.is_some() || self.selected_keys.len() > 1 {
                        ui.separator();
                    }
                    let frame = (m.time * fps).round() as i64;
                    if ui.button(format!("{} ({frame}F)", t("여기로 이동", "Go Here"))).clicked() {
                        pick = Some(Pick::Go);
                    }
                    if ui
                        .add_enabled(self.has_any_bone_selected(), egui::Button::new(t("여기에 키 찍기", "Key Here")))
                        .on_disabled_hover_text("먼저 본을 선택하세요.")
                        .clicked()
                    {
                        pick = Some(Pick::KeyHere);
                    }
                    let has_clip = self.active_stack.is_some();
                    if ui
                        .add_enabled(has_clip, egui::Button::new(t("여기에 마커", "Marker Here")))
                        .on_hover_text("클릭한 시각에 타임라인 마커를 찍습니다.")
                        .on_disabled_hover_text("먼저 클립을 여세요.")
                        .clicked()
                    {
                        pick = Some(Pick::MarkerHere);
                    }
                    ui.separator();
                    if ui
                        .add_enabled(has_clip, egui::Button::new(t("여기를 작업 구간 시작으로", "Work Range Starts Here")))
                        .on_hover_text("클릭한 시각을 작업 구간(재생·다듬기 범위)의 시작점으로 잡습니다.")
                        .on_disabled_hover_text("먼저 클립을 여세요.")
                        .clicked()
                    {
                        pick = Some(Pick::RangeIn);
                    }
                    if ui
                        .add_enabled(has_clip, egui::Button::new(t("여기를 작업 구간 끝으로", "Work Range Ends Here")))
                        .on_hover_text("클릭한 시각을 작업 구간(재생·다듬기 범위)의 끝점으로 잡습니다.")
                        .on_disabled_hover_text("먼저 클립을 여세요.")
                        .clicked()
                    {
                        pick = Some(Pick::RangeOut);
                    }
                    if ui
                        .button(t("전체 구간 보기", "Fit Whole Clip"))
                        .on_hover_text("클립 전체 길이가 한눈에 보이도록 타임라인 줌을 맞춥니다.")
                        .clicked()
                    {
                        pick = Some(Pick::Fit);
                    }
                });
            }
            if let (Some(pick), Some(m)) = (pick, self.tl_menu) {
                if matches!(pick, Pick::Go | Pick::KeyHere | Pick::MarkerHere | Pick::RangeIn | Pick::RangeOut) {
                    self.playing = false;
                    self.play_time = m.time;
                    self.sync_working_pose();
                }
                match pick {
                    Pick::DeleteKey(bi, kt) => {
                        let bones = row_bones(bi);
                        self.record_history("키 지우기");
                        if let Some(st) = self.current_stack_mut() {
                            for &b in &bones {
                                st.active_clip_mut().remove_bone_key(b, kt, KEY_EPS);
                            }
                        }
                        self.selected_keys.retain(|&(b, st)| !bones.contains(&b) || (st - kt).abs() > KEY_EPS);
                        self.sync_working_pose();
                        self.status_msg = format!("키 삭제 ({})", frames_txt(kt, fps));
                    }
                    Pick::DeleteColumn(kt) => {
                        let col_items = self.collect_all_bone_keys_at(kt);
                        if !col_items.is_empty() {
                            self.record_history("세로줄 키 지우기");
                            let mut removed = 0;
                            if let Some(st) = self.current_stack_mut() {
                                let clip = st.active_clip_mut();
                                for (bi, key_time) in col_items {
                                    if clip.remove_bone_key(bi, key_time, KEY_EPS) {
                                        removed += 1;
                                    }
                                }
                            }
                            self.selected_keys.clear();
                            self.sync_working_pose();
                            self.status_msg = format!("{} 전체 키 {removed}개 삭제", frames_txt(kt, fps));
                        }
                    }
                    Pick::DeleteSelected => {
                        self.delete_selected_keys();
                    }
                    Pick::Go => {}
                    Pick::KeyHere => self.key_selected_bones_at_current_time(),
                    Pick::MarkerHere => self.add_marker_at_current_time(),
                    Pick::RangeIn => self.run_action(Action::RangeIn, &ctx),
                    Pick::RangeOut => self.run_action(Action::RangeOut, &ctx),
                    Pick::Fit => self.reset_timeline_view(),
                }
            }
        }

        // 4. Left Channel List Click / Double-Click
        if show_dopesheet
            && (resp.clicked_by(egui::PointerButton::Primary)
                || resp.double_clicked_by(egui::PointerButton::Primary))
        {
            if let Some(pos) = resp.interact_pointer_pos() {
                if pos.x < track_area_left && pos.y >= summary_y0 && pos.y <= body_bottom {
                    if pos.y <= summary_y0 + row_h {
                        let next = !self.all_bones_selected;
                        self.select_all_bones(next);
                        if next {
                            self.toggle_select_all_keys_in_clip();
                        } else {
                            self.selected_keys.clear();
                        }
                    } else {
                        let vis_ri = ((pos.y - (summary_y0 + row_h)) / row_h).floor() as usize;
                        if let Some((bi, _, bkeys, _)) = track_rows.get(vis_ri + self.dopesheet_scroll_row) {
                            if *bi >= GROUP_ROW {
                                let part = BodyPartGroup::ALL[*bi - GROUP_ROW];
                                match self.tl_open_parts.iter().position(|x| *x == part) {
                                    Some(i) => {
                                        self.tl_open_parts.remove(i);
                                    }
                                    None => self.tl_open_parts.push(part),
                                }
                            } else if resp.double_clicked_by(egui::PointerButton::Primary) {
                                if shift_down || ctrl_down {
                                    self.add_bones_to_selection(&[*bi], Some(*bi));
                                    for &kt in bkeys {
                                        if !self.has_key_selected(*bi, kt) {
                                            self.selected_keys.push((*bi, kt));
                                        }
                                    }
                                } else {
                                    self.select_single_bone(Some(*bi));
                                    self.selected_keys = bkeys.iter().map(|&kt| (*bi, kt)).collect();
                                }
                                self.status_msg = format!("본 트랙 전체 키 {}개 선택", self.selected_keys.len());
                            } else if shift_down || ctrl_down {
                                self.toggle_bone_selection(*bi);
                            } else if !self.all_bones_selected
                                && self.render_opts.selected_bones.len() == 1
                                && self.render_opts.selected_bone == Some(*bi)
                            {
                                self.select_single_bone(None);
                            } else {
                                self.select_single_bone(Some(*bi));
                            }
                        }
                    }
                }
            }
        }

        // 5. Primary Press / Drag Start: Strict Zone Dispatch
        let primary_pressed = ui.ctx().input(|i| i.pointer.primary_pressed());
        let primary_down = ui.ctx().input(|i| i.pointer.primary_down());

        // Handle modal G / Shift+D / S confirmation on primary click first
        let mut consumed_modal_click = false;
        let is_modal_action = matches!(
            &self.timeline_key_action,
            Some(TimelineKeyAction::Move { modal: true, .. })
                | Some(TimelineKeyAction::Scale {
                    edge: ScaleEdge::ModalFromRight,
                    ..
                })
        );
        if is_modal_action && primary_pressed && resp.hovered() {
            match self.timeline_key_action.take() {
                Some(TimelineKeyAction::Move {
                    base_stack,
                    duplicate,
                    items,
                    changed,
                    ..
                }) => {
                    if changed {
                        let label = if duplicate { "키 복제" } else { "키 옮기기" };
                        self.record_clip(label, base_stack);
                        self.status_msg = if duplicate {
                            format!("키 {}개 복제 확정", items.len())
                        } else {
                            format!("키 {}개 이동 확정", items.len())
                        };
                    }
                }
                Some(TimelineKeyAction::Scale {
                    base_stack,
                    orig_min,
                    orig_max,
                    cur_min,
                    cur_max,
                    changed,
                    ..
                }) => {
                    if changed {
                        self.record_clip("키 간격 바꾸기", base_stack);
                        if cur_max > self.tl_view_end {
                            self.tl_view_end = cur_max + 0.1;
                        }
                        let orig_f = ((orig_max - orig_min) * fps).round().max(1.0) as i64;
                        let new_f = ((cur_max - cur_min) * fps).round().max(1.0) as i64;
                        let ratio = (cur_max - cur_min) / (orig_max - orig_min).max(1e-4);
                        self.status_msg =
                            format!("구간 길이 확정: {orig_f}F → {new_f}F ({ratio:.2}x)");
                    }
                }
                None => {}
            }
            consumed_modal_click = true;
        }

        if !consumed_modal_click && primary_pressed && resp.hovered() {
            if let Some(pos) = ui.ctx().input(|i| i.pointer.interact_pos()) {
                if show_dopesheet && max_scroll > 0 && vscroll_rect.contains(pos) {
                    self.tl_vscroll_dragging = true;
                } else if hscroll_rect.contains(pos) {
                    self.tl_hscroll_dragging = true;
                } else if pos.y <= summary_y0 && pos.x >= track_area_left && pos.x <= track_area_right {
                    // TOP ZONE: Plain LMB = Playhead Scrubbing; Shift+LMB = Full-Clip Range Box Select
                    if self.active_stack.is_some() {
                        if shift_down {
                            let start_p = egui::pos2(pos.x, summary_y0 + 2.0);
                            self.box_select_start = Some(start_p);
                            self.box_select_cur = Some(start_p);
                        } else {
                            self.timeline_scrubbing = true;
                            self.playing = false;
                            let snapped = self.snap_time_if_enabled(time_for_x(pos.x), alt_down);
                            self.play_time = snapped.clamp(0.0, dur);
                            self.sync_working_pose();
                        }
                    }
                }
            }
        }

        // Continue Top-Ruler Scrubbing or Scrollbar Drags while LMB is held
        if self.timeline_scrubbing {
            if primary_down {
                if let Some(pos) = ui.ctx().input(|i| i.pointer.interact_pos()) {
                    let snapped = self.snap_time_if_enabled(time_for_x(pos.x), alt_down);
                    self.play_time = snapped.clamp(0.0, dur);
                    self.sync_working_pose();
                }
            } else {
                self.timeline_scrubbing = false;
            }
        }
        if self.tl_vscroll_dragging {
            if primary_down && max_scroll > 0 {
                if let Some(pos) = ui.ctx().input(|i| i.pointer.interact_pos()) {
                    let frac = ((pos.y - vscroll_rect.min.y) / vscroll_rect.height().max(1.0)).clamp(0.0, 1.0);
                    self.dopesheet_scroll_row = (frac * max_scroll as f32).round() as usize;
                }
            } else {
                self.tl_vscroll_dragging = false;
            }
        }
        if self.tl_hscroll_dragging {
            if primary_down {
                if let Some(pos) = ui.ctx().input(|i| i.pointer.interact_pos()) {
                    let frac = ((pos.x - hscroll_rect.min.x) / hscroll_rect.width().max(1.0)).clamp(0.0, 1.0) as f64;
                    let max_start = (total_t_max - view_span).max(total_t_min);
                    self.tl_view_start = total_t_min + frac * (max_start - total_t_min);
                    self.tl_view_end = self.tl_view_start + view_span;
                }
            } else {
                self.tl_hscroll_dragging = false;
            }
        }

        // 6. Bottom Body Drag Start (Full-Height Stretch Handles, Selected Key/Header Move, or Default Box Select)
        if !consumed_modal_click
            && !self.timeline_scrubbing
            && !self.tl_vscroll_dragging
            && !self.tl_hscroll_dragging
            && self.timeline_key_action.is_none()
            && self.box_select_start.is_none()
            && resp.drag_started_by(egui::PointerButton::Primary)
            && self.active_stack.is_some()
        {
            if let Some(pos) = resp.interact_pointer_pos() {
                if pos.y > summary_y0
                    && pos.y <= body_bottom
                    && pos.x >= track_area_left
                    && pos.x <= track_area_right
                {
                    let mut started_action = false;

                    // (a) Full-Height Selection Stretch Handles ◀ / ▶
                    if let (Some((t_mn, t_mx)), Some(lx), Some(rx)) =
                        (sel_time_bounds, scale_handle_l, scale_handle_r)
                    {
                        if pos.y <= sel_box_bottom {
                            let edge_opt = if (pos.x - rx).abs() <= 6.5 {
                                Some(ScaleEdge::Right)
                            } else if (pos.x - lx).abs() <= 6.5 {
                                Some(ScaleEdge::Left)
                            } else {
                                None
                            };
                            if let Some(edge) = edge_opt {
                                if let Some(base) = self.current_stack().cloned() {
                                    let has_before = self.has_keys_before_on_selected_bones(t_mn);
                                    self.timeline_key_action = Some(TimelineKeyAction::Scale {
                                        edge,
                                        orig_min: t_mn,
                                        orig_max: t_mx,
                                        start_mouse_x: pos.x,
                                        orig_play_time: self.play_time,
                                        has_keys_before_min: has_before,
                                        items: self.selected_keys.clone(),
                                        base_stack: base,
                                        changed: false,
                                        cur_min: t_mn,
                                        cur_max: t_mx,
                                    });
                                    self.stop_playing();
                                    started_action = true;
                                }
                            }
                        }
                    }

                    // (b) Drag Already-Selected Key Diamond or Selection Summary Header -> Move / Shift+Drag Duplicate
                    if !started_action && !self.selected_keys.is_empty() {
                        let mut move_anchor: Option<f64> = None;
                        if show_dopesheet && pos.y > summary_y0 + row_h {
                            let vis_ri = ((pos.y - (summary_y0 + row_h)) / row_h).floor() as usize;
                            if let Some((bi, _, bkeys, _)) =
                                track_rows.get(vis_ri + self.dopesheet_scroll_row)
                            {
                                let bones = row_bones(*bi);
                                if let Some(&kt) = bkeys.iter().find(|&&t| {
                                    (x_for_time(t) - pos.x).abs() <= 7.5 && bones.iter().any(|&b| self.has_key_selected(b, t))
                                }) {
                                    move_anchor = Some(kt);
                                }
                            }
                        } else if pos.y <= summary_y0 + row_h {
                            if let Some(&kt) = all_keys.iter().find(|&&t| {
                                (x_for_time(t) - pos.x).abs() <= 7.5
                                    && self
                                        .selected_keys
                                        .iter()
                                        .any(|&(_, st)| (st - t).abs() <= KEY_EPS)
                            }) {
                                move_anchor = Some(kt);
                            } else if scale_handle_l.is_some_and(|lx| pos.x > lx + 6.5)
                                && scale_handle_r.is_some_and(|rx| pos.x < rx - 6.5)
                            {
                                move_anchor = Some(time_for_x(pos.x));
                            }
                        }
                        if let (Some(anchor), Some(base)) = (move_anchor, self.current_stack().cloned()) {
                            self.timeline_key_action = Some(TimelineKeyAction::Move {
                                anchor_time: anchor,
                                items: self.selected_keys.clone(),
                                duplicate: shift_down,
                                modal: false,
                                base_stack: base,
                                changed: false,
                            });
                            self.stop_playing();
                            started_action = true;
                        }
                    }

                    // (c) Unselected area or empty space -> ALWAYS Blender Box Select!
                    if !started_action {
                        self.box_select_start = Some(pos);
                        self.box_select_cur = Some(pos);
                    }
                }
            }
        }

        // 7. Bottom Body Single Click (Select Key / Toggle Shift+Click / Clear Selection on Empty)
        if !consumed_modal_click
            && !self.timeline_scrubbing
            && !self.tl_vscroll_dragging
            && !self.tl_hscroll_dragging
            && self.timeline_key_action.is_none()
            && self.box_select_start.is_none()
            && resp.clicked_by(egui::PointerButton::Primary)
            && self.active_stack.is_some()
        {
            if let Some(pos) = resp.interact_pointer_pos() {
                if pos.y > summary_y0
                    && pos.y <= body_bottom
                    && pos.x >= track_area_left
                    && pos.x <= track_area_right
                {
                    let over_stretch_handle = pos.y <= sel_box_bottom
                        && (scale_handle_l.is_some_and(|lx| (pos.x - lx).abs() <= 6.5)
                            || scale_handle_r.is_some_and(|rx| (pos.x - rx).abs() <= 6.5));
                    let over_sel_header = pos.y <= summary_y0 + row_h
                        && scale_handle_l.is_some_and(|lx| pos.x > lx + 6.5)
                        && scale_handle_r.is_some_and(|rx| pos.x < rx - 6.5);

                    let mut hit_items: Vec<(usize, f64)> = Vec::new();
                    if !over_stretch_handle {
                        if show_dopesheet && pos.y > summary_y0 + row_h {
                            let vis_ri = ((pos.y - (summary_y0 + row_h)) / row_h).floor() as usize;
                            if let Some((bi, _, bkeys, _)) =
                                track_rows.get(vis_ri + self.dopesheet_scroll_row)
                            {
                                if let Some(&kt) = bkeys
                                    .iter()
                                    .find(|&&t| (x_for_time(t) - pos.x).abs() <= 7.5)
                                {
                                    if *bi < GROUP_ROW {
                                        self.select_single_bone(Some(*bi));
                                    }
                                    let bones = row_bones(*bi);
                                    hit_items = self.collect_all_bone_keys_at(kt);
                                    hit_items.retain(|(b, _)| bones.contains(b));
                                }
                            }
                        } else if let Some(&kt) = all_keys
                            .iter()
                            .find(|&&t| (x_for_time(t) - pos.x).abs() <= 7.5)
                        {
                            hit_items = self.collect_all_bone_keys_at(kt);
                        }
                    }

                    if !hit_items.is_empty() {
                        if shift_down {
                            for item in hit_items {
                                if let Some(p) = self
                                    .selected_keys
                                    .iter()
                                    .position(|&(b, t)| b == item.0 && (t - item.1).abs() <= KEY_EPS)
                                {
                                    self.selected_keys.remove(p);
                                } else {
                                    self.selected_keys.push(item);
                                }
                            }
                        } else {
                            self.selected_keys = hit_items;
                        }
                        self.status_msg = format!("키 {}개 선택됨", self.selected_keys.len());
                    } else if !shift_down && !ctrl_down && !over_stretch_handle && !over_sel_header {
                        self.selected_keys.clear();
                    }
                }
            }
        }

        // 8. Active Key Move / Modal Grab / Stretch-Shrink Scale Update
        if self.timeline_key_action.is_some() {
            let cancel_action = ui.ctx().input(|i| {
                i.key_pressed(egui::Key::Escape) || i.pointer.secondary_pressed()
            });
            let enter_confirm = ui.ctx().input(|i| i.key_pressed(egui::Key::Enter));

            if cancel_action {
                self.rmb_cancel = true;
                let restore = match self.timeline_key_action.take() {
                    Some(TimelineKeyAction::Move { base_stack, items, .. }) => {
                        Some((base_stack, items, None))
                    }
                    Some(TimelineKeyAction::Scale {
                        base_stack,
                        items,
                        orig_play_time,
                        ..
                    }) => Some((base_stack, items, Some(orig_play_time))),
                    None => None,
                };
                if let (Some(idx), Some((base, orig_items, orig_pt))) = (self.active_stack, restore) {
                    if idx < self.stacks.len() {
                        self.stacks[idx] = base;
                    }
                    self.selected_keys = orig_items;
                    if let Some(pt) = orig_pt {
                        self.play_time = pt;
                    }
                    self.sync_working_pose();
                }
                self.status_msg = "키 편집 취소됨".to_string();
            } else {
                let is_modal = matches!(
                    self.timeline_key_action,
                    Some(TimelineKeyAction::Move { modal: true, .. })
                        | Some(TimelineKeyAction::Scale {
                            edge: ScaleEdge::ModalFromRight,
                            ..
                        })
                );
                let still_active = if is_modal { !enter_confirm } else { primary_down };
                let cursor_pos = ui.ctx().input(|i| i.pointer.hover_pos().or(i.pointer.interact_pos()));

                if still_active {
                    if let (Some(pos), Some(idx)) = (cursor_pos, self.active_stack) {
                        let snap_fps = (self.timeline_snap_frames && !alt_down).then_some(fps as f32);
                        let ripple = self.timeline_ripple_scale;
                        match self.timeline_key_action.as_mut() {
                            Some(TimelineKeyAction::Move {
                                anchor_time,
                                items,
                                duplicate,
                                base_stack,
                                changed,
                                ..
                            }) => {
                                let min_orig = items
                                    .iter()
                                    .map(|&(_, t)| t)
                                    .fold(f64::INFINITY, f64::min);
                                let mut dt = (time_for_x(pos.x) - *anchor_time).max(-min_orig);
                                if let Some(sf) = snap_fps {
                                    let f = sf as f64;
                                    dt = (dt * f).round() / f;
                                    // Rounded past the start, the first keys would pile up at 0 and merge.
                                    if dt < -min_orig - 1e-9 {
                                        dt += 1.0 / f;
                                    }
                                }
                                if dt.abs() > 1e-5 {
                                    *changed = true;
                                }
                                let mut next_stack = base_stack.clone();
                                next_stack
                                    .active_clip_mut()
                                    .batch_transform_keys(items, dt, *duplicate, KEY_EPS);
                                if idx < self.stacks.len() {
                                    self.stacks[idx] = next_stack;
                                    self.selected_keys = items
                                        .iter()
                                        .map(|&(b, t)| (b, (t + dt).max(0.0)))
                                        .collect();
                                    self.sync_working_pose();
                                }
                            }
                            Some(TimelineKeyAction::Scale {
                                edge,
                                orig_min,
                                orig_max,
                                start_mouse_x,
                                orig_play_time,
                                has_keys_before_min,
                                items,
                                base_stack,
                                changed,
                                cur_min,
                                cur_max,
                            }) => {
                                let orig_span = (*orig_max - *orig_min).max(1e-4);
                                let dt_mouse =
                                    ((pos.x - *start_mouse_x) / track_w) as f64 * view_span;
                                let min_span = if snap_fps.is_some() {
                                    1.0 / fps
                                } else {
                                    (1.0 / fps).min(0.02)
                                };
                                let (new_start, new_end) = match *edge {
                                    ScaleEdge::Right | ScaleEdge::ModalFromRight => {
                                        let mut ne = (*orig_max + dt_mouse).max(*orig_min + min_span);
                                        if snap_fps.is_some() {
                                            ne = ((ne * fps).round() / fps).max(*orig_min + min_span);
                                        }
                                        (*orig_min, ne)
                                    }
                                    ScaleEdge::Left => {
                                        if ripple && (*has_keys_before_min || *orig_min <= KEY_EPS) {
                                            let desired_span = (orig_span - dt_mouse).max(min_span);
                                            let mut ne = *orig_min + desired_span;
                                            if snap_fps.is_some() {
                                                ne = ((ne * fps).round() / fps).max(*orig_min + min_span);
                                            }
                                            (*orig_min, ne)
                                        } else {
                                            let raw_start = *orig_min + dt_mouse;
                                            if raw_start >= 0.0 {
                                                let mut ns = raw_start.min(*orig_max - min_span);
                                                if snap_fps.is_some() {
                                                    ns = ((ns * fps).round() / fps)
                                                        .min(*orig_max - min_span)
                                                        .max(0.0);
                                                }
                                                (ns, *orig_max)
                                            } else {
                                                let mut ne = if ripple {
                                                    *orig_max - raw_start
                                                } else {
                                                    *orig_max
                                                };
                                                if snap_fps.is_some() {
                                                    ne = ((ne * fps).round() / fps).max(min_span);
                                                }
                                                (0.0, ne)
                                            }
                                        }
                                    }
                                };

                                *cur_min = new_start;
                                *cur_max = new_end;
                                if (new_start - *orig_min).abs() > 1e-5
                                    || (new_end - *orig_max).abs() > 1e-5
                                {
                                    *changed = true;
                                }

                                let old_dur = base_stack.duration();
                                let mut next_stack = base_stack.clone();
                                let updated = next_stack.active_clip_mut().stretch_key_region(
                                    items,
                                    new_start,
                                    new_end,
                                    ripple,
                                    snap_fps,
                                    KEY_EPS,
                                );
                                Self::sync_layer_durations_on_stack(&mut next_stack);
                                let new_dur = next_stack.duration();
                                if idx < self.stacks.len() {
                                    self.stacks[idx] = next_stack;
                                    self.selected_keys = updated;
                                    let next_pt = if *orig_play_time < *orig_min - KEY_EPS {
                                        *orig_play_time
                                    } else if *orig_play_time <= *orig_max + KEY_EPS {
                                        let u = ((*orig_play_time - *orig_min) / orig_span).clamp(0.0, 1.0);
                                        new_start + u * (new_end - new_start)
                                    } else if ripple {
                                        (*orig_play_time + (new_end - *orig_max)).max(0.0)
                                    } else {
                                        *orig_play_time
                                    };
                                    self.play_time = next_pt.clamp(0.0, new_dur);
                                    if (self.work_end - old_dur).abs() < 1e-3 {
                                        self.work_end = new_dur;
                                    } else {
                                        self.work_end = self.work_end.min(new_dur);
                                    }
                                    self.sync_working_pose();
                                    let orig_f = (orig_span * fps).round().max(1.0) as i64;
                                    let new_f = ((new_end - new_start) * fps).round().max(1.0) as i64;
                                    let ratio = (new_end - new_start) / orig_span;
                                    let diff_f = new_f - orig_f;
                                    self.status_msg = format!(
                                        "구간 조절 중: {orig_f}F → {new_f}F ({ratio:.2}x, {diff_f:+}F){}",
                                        if ripple { " · 뒤 키도 함께 밉니다" } else { "" }
                                    );
                                }
                            }
                            None => {}
                        }
                    }
                } else {
                    match self.timeline_key_action.take() {
                        Some(TimelineKeyAction::Move {
                            base_stack,
                            duplicate,
                            items,
                            changed,
                            ..
                        }) => {
                            if changed {
                                let label = if duplicate { "키 복제" } else { "키 옮기기" };
                                self.record_clip(label, base_stack);
                                self.status_msg = if duplicate {
                                    format!("키 {}개 복제 완료", items.len())
                                } else {
                                    format!("키 {}개 이동 완료", items.len())
                                };
                            }
                        }
                        Some(TimelineKeyAction::Scale {
                            base_stack,
                            orig_min,
                            orig_max,
                            cur_min,
                            cur_max,
                            changed,
                            ..
                        }) => {
                            if changed {
                                self.record_clip("키 간격 바꾸기", base_stack);
                                if cur_max > self.tl_view_end {
                                    self.tl_view_end = cur_max + 0.1;
                                }
                                let orig_f = ((orig_max - orig_min) * fps).round().max(1.0) as i64;
                                let new_f = ((cur_max - cur_min) * fps).round().max(1.0) as i64;
                                let ratio = (cur_max - cur_min) / (orig_max - orig_min).max(1e-4);
                                self.status_msg = format!(
                                    "구간 길이 변경 완료: {orig_f}F → {new_f}F ({ratio:.2}x)"
                                );
                            }
                        }
                        None => {}
                    }
                }
            }
        }

        // 9. Active Box Select Update & Commit (Shift = add, Ctrl = subtract, plain = replace)
        if let Some(p0) = self.box_select_start {
            if primary_down {
                if let Some(pos) = ui.ctx().input(|i| i.pointer.interact_pos()) {
                    self.box_select_cur = Some(pos);
                }
            } else {
                if let Some(p1) = self.box_select_cur.take() {
                    let r = egui::Rect::from_two_pos(p0, p1);
                    if r.width() > 3.0 || r.height() > 3.0 {
                        let t_min = time_for_x(r.min.x);
                        let t_max = time_for_x(r.max.x);
                        let mut picked: Vec<(usize, f64)> = Vec::new();
                        let touches_summary = !show_dopesheet || r.min.y <= summary_y0 + row_h;
                        if touches_summary {
                            if let Some(st) = self.current_stack() {
                                for tr in &st.active_clip().tracks {
                                    if self.dopesheet_only_selected
                                        && self.has_any_bone_selected()
                                        && !self.is_bone_selected(tr.bone_index)
                                    {
                                        continue;
                                    }
                                    for kt in tr.key_times() {
                                        if kt >= t_min - KEY_EPS && kt <= t_max + KEY_EPS {
                                            picked.push((tr.bone_index, kt));
                                        }
                                    }
                                }
                            }
                        } else {
                            for (vis_ri, (bi, _, bkeys, _)) in track_rows
                                .iter()
                                .skip(self.dopesheet_scroll_row)
                                .take(max_rows)
                                .enumerate()
                            {
                                // The box takes a row when it touches the row's diamonds.
                                let cy = summary_y0 + row_h * (vis_ri as f32 + 1.5);
                                if cy + 5.0 < r.min.y || cy - 5.0 > r.max.y {
                                    continue;
                                }
                                let in_box = |kt: f64| kt >= t_min - KEY_EPS && kt <= t_max + KEY_EPS;
                                if *bi >= GROUP_ROW {
                                    let bones = row_bones(*bi);
                                    if let Some(st) = self.current_stack() {
                                        for tr in st.active_clip().tracks.iter().filter(|tr| bones.contains(&tr.bone_index)) {
                                            picked.extend(tr.key_times().into_iter().filter(|&kt| in_box(kt)).map(|kt| (tr.bone_index, kt)));
                                        }
                                    }
                                } else {
                                    picked.extend(bkeys.iter().filter(|&&kt| in_box(kt)).map(|&kt| (*bi, kt)));
                                }
                            }
                            // An open part is in the box twice: its header and its bones.
                            picked.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)));
                            picked.dedup();
                        }

                        if ctrl_down {
                            self.selected_keys.retain(|&(b, t)| {
                                !picked.iter().any(|&(pb, pt)| pb == b && (pt - t).abs() <= KEY_EPS)
                            });
                        } else if shift_down {
                            for item in picked {
                                if !self.has_key_selected(item.0, item.1) {
                                    self.selected_keys.push(item);
                                }
                            }
                        } else {
                            self.selected_keys = picked;
                        }
                        self.status_msg = format!(
                            "키 {}개 선택됨 (드래그 이동 · Shift+드래그 복제 · 끝 핸들 스케일)",
                            self.selected_keys.len()
                        );
                    }
                }
                self.box_select_start = None;
            }
        }
    }

    fn draw_graph_editor_panel(&mut self, ui: &mut egui::Ui) {
        let Some(bi) = self.render_opts.selected_bone else {
            ui.label(t(
                "본과 활성 클립을 선택하면 커브가 표시됩니다.",
                "Select a bone and a clip to see its curves.",
            ));
            return;
        };
        let play_time = self.play_time;
        let snap = self.timeline_snap_frames;
        let Some(stack_idx) = self.active_stack.filter(|&i| i < self.stacks.len()) else {
            ui.label(t(
                "본과 활성 클립을 선택하면 커브가 표시됩니다.",
                "Select a bone and a clip to see its curves.",
            ));
            return;
        };
        let mut stack_copy = self.stacks[stack_idx].clone();
        let res = self.graph_editor.draw(ui, &mut stack_copy, bi, play_time, snap);
        if res.stop_playing {
            self.stop_playing();
        }
        if let Some(lbl) = res.record_undo_label {
            self.record_run("graph_editor", lbl);
        }
        if res.edited {
            self.stacks[stack_idx] = stack_copy;
            self.sync_working_pose();
        }
        if let Some(nt) = res.play_time_changed {
            self.play_time = nt;
            self.sync_working_pose();
        }
        if let Some(msg) = res.status_msg {
            self.status_msg = msg;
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

            // Joints are rest positions, so they are placed on the rest shape.
            let (world_mats, skin_mats) = match (&self.rig_ui.draft, &self.model) {
                (Some(_), Some(m)) => {
                    let rest = m.skeleton.rest_pose();
                    (
                        m.skeleton.compute_world_matrices(&rest),
                        m.skeleton.compute_skin_matrices(&rest),
                    )
                }
                _ => self.current_pose_matrices(),
            };
            if std::mem::take(&mut self.model_upload) {
                if let Some(m) = &self.model {
                    self.renderer.upload_model(&render_state.device, &render_state.queue, m);
                }
            }
            if std::mem::take(&mut self.props_upload) {
                self.renderer.upload_props(&render_state.device, &render_state.queue, &self.attached_props);
            }
            if self.rig_ui.needs_upload {
                if let Some(m) = &self.model {
                    self.renderer.update_vertices(&render_state.queue, m);
                }
                self.rig_ui.needs_upload = false;
            }
            self.render_opts.weight_bone = if self.rig_ui.paint && self.rig_ui.draft.is_none() {
                self.render_opts.selected_bone
            } else {
                None
            };
            let mut ghosts = Vec::new();
            let mut ghost_meshes = Vec::new();
            let mut ghost_props = Vec::new();
            let mut ghost_bone_filter = None;
            let mut trail = Vec::new();
            if let (Some(model), Some(st)) =
                (&self.model, self.active_stack.and_then(|i| self.stacks.get(i)))
            {
                if self.show_ghosts {
                    let gs = &self.ghost_settings;
                    if gs.selected_subtree_only && !self.all_bones_selected && !self.render_opts.selected_bones.is_empty() {
                        let filter = self.collect_selected_subtrees(&model.skeleton);
                        if !filter.is_empty() {
                            ghost_bone_filter = Some(filter);
                        }
                    }
                    let dur = st.duration();
                    let fps = st.fps().max(1.0) as f64;
                    let step_dt = (gs.frame_step.max(1) as f64) / fps;

                    let mut before_times: Vec<f64> = Vec::new();
                    let mut after_times: Vec<f64> = Vec::new();
                    match gs.mode {
                        GhostStepMode::Frames => {
                            for k in 1..=gs.before_count {
                                let t = self.play_time - k as f64 * step_dt;
                                if t >= -1e-5 {
                                    before_times.push(t.max(0.0));
                                }
                            }
                            for k in 1..=gs.after_count {
                                let t = self.play_time + k as f64 * step_dt;
                                if t <= dur + 1e-5 {
                                    after_times.push(t.min(dur));
                                }
                            }
                        }
                        GhostStepMode::Keys => {
                            let keys = st.active_clip().all_key_times();
                            for &kt in keys
                                .iter()
                                .rev()
                                .filter(|&&t| t < self.play_time - KEY_EPS)
                                .take(gs.before_count)
                            {
                                before_times.push(kt);
                            }
                            for &kt in keys
                                .iter()
                                .filter(|&&t| t > self.play_time + KEY_EPS)
                                .take(gs.after_count)
                            {
                                after_times.push(kt);
                            }
                        }
                    }

                    let mut push_ghost = |t: f64, idx: usize, total: usize, rgb: [f32; 3]| {
                        let falloff = 1.0 - (idx as f32 / (total as f32 + 1.0));
                        let alpha = (gs.opacity * falloff).clamp(0.06, 0.9);
                        let col = [rgb[0], rgb[1], rgb[2], alpha];
                        let mut p = st.evaluate(&model.skeleton, t);
                        if self.floor_collision_enabled {
                            let hulls =
                                (!self.bone_hulls.is_empty()).then_some(self.bone_hulls.as_slice());
                            p = enforce_floor_collision(
                                &model.skeleton,
                                &p,
                                hulls,
                                self.floor_y,
                                self.floor_limb_slide,
                                false,
                            );
                        }
                        let need_world = gs.show_bones || (gs.show_mesh && !self.attached_props.is_empty());
                        let world_m = need_world.then(|| model.skeleton.compute_world_matrices(&p));
                        if gs.show_bones {
                            if let Some(wm) = world_m.clone() {
                                ghosts.push((wm, col));
                            }
                        }
                        if gs.show_mesh {
                            ghost_meshes.push((model.skeleton.compute_skin_matrices(&p), col));
                            if let Some(wm) = &world_m {
                                if !self.attached_props.is_empty() {
                                    ghost_props.push((
                                        compute_prop_world_matrices(wm, &self.attached_props),
                                        col,
                                    ));
                                }
                            }
                        }
                    };

                    for (i, &t) in before_times.iter().enumerate() {
                        push_ghost(t, i, before_times.len().max(1), gs.before_color);
                    }
                    for (i, &t) in after_times.iter().enumerate() {
                        push_ghost(t, i, after_times.len().max(1), gs.after_color);
                    }
                }
                if self.show_trail {
                    let trail_bones: Vec<usize> = if !self.render_opts.selected_bones.is_empty() {
                        self.render_opts.selected_bones.iter().copied().take(16).collect()
                    } else {
                        self.render_opts.selected_bone.into_iter().collect()
                    };
                    if !trail_bones.is_empty() {
                        trail = trail_bones
                            .iter()
                            .map(|&bi| {
                                sample_bone_motion_arc(st, &model.skeleton, bi, 180)
                                    .into_iter()
                                    .map(|s| s.world_pos)
                                    .collect()
                            })
                            .collect();
                    }
                }
            }
            self.render_opts.ghost_poses = ghosts;
            self.render_opts.ghost_meshes = ghost_meshes;
            self.render_opts.ghost_props = ghost_props;
            self.render_opts.ghost_bone_filter = ghost_bone_filter;
            self.render_opts.motion_trail = trail;
            self.apply_review_overlay();
            if !self.terrain_blocks.is_empty() {
                let col = [0.35, 0.85, 0.72, 0.85];
                for blk in &self.terrain_blocks {
                    for (a, b) in blk.wireframe_edges() {
                        self.render_opts.overlay_lines.push(crate::renderer::LineVertex {
                            position: a.to_array(),
                            color: col,
                        });
                        self.render_opts.overlay_lines.push(crate::renderer::LineVertex {
                            position: b.to_array(),
                            color: col,
                        });
                    }
                }
            }
            self.render_opts.floor_y = self.floor_y;
            self.render_opts.prop_world_matrices = compute_prop_world_matrices(&world_mats, &self.attached_props);
            let aspect = (px_w as f32) / (px_h as f32).max(1.0);
            let view_proj = self.camera.view_proj(aspect);

            if let (Some(model), Some(st)) = (
                &self.model,
                self.active_stack.and_then(|i| self.stacks.get(i)),
            ) {
                self.facial_audio_ui.sync_gpu_morphs(
                    &render_state.queue,
                    &self.renderer,
                    model,
                    st,
                    self.play_time,
                );
            }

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
            self.last_viewport_rect = Some(rect);
            let vp_painter = ui.painter_at(rect);

            // 3D Physics Collider wireframe overlay
            let mut capsule_busy = false;
            if self.physics_ui.show_colliders {
                if let Some(model) = &self.model {
                    let sel_bones = self.effective_selected_bones();
                    draw_colliders_3d_overlay(
                        &vp_painter,
                        &model.skeleton,
                        &world_mats,
                        &self.physics_ui.colliders,
                        &sel_bones,
                        view_proj,
                        rect,
                    );
                    let rigging = self.rig_ui.draft.is_some() || self.rig_ui.paint;
                    if !rigging && !self.gizmo.is_dragging() && !ctx.input(|i| i.modifiers.alt) {
                        let eye = self.camera.eye();
                        capsule_busy =
                            collider_handles(ui, &mut self.physics_ui, &world_mats, &sel_bones, view_proj, eye, rect);
                    }
                }
            }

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

            // Editable 3D Motion Arc: frame spacing dots (speed heat) + draggable keyframe diamonds
            let mut arc_busy = self.arc_drag_key.is_some();
            if self.show_trail && self.rig_ui.draft.is_none() && !self.rig_ui.paint {
                if let (Some(bi), Some(skel), Some(st)) = (
                    self.render_opts.selected_bone,
                    self.model.as_ref().map(|m| m.skeleton.clone()),
                    self.current_stack().cloned(),
                ) {
                    let samples = sample_bone_motion_arc(&st, &skel, bi, 180);
                    let max_spd = samples.iter().map(|s| s.speed).fold(0.5_f32, f32::max);
                    let rmin = Vec2::new(rect.min.x, rect.min.y);
                    let rsize = Vec2::new(rect.width(), rect.height());
                    let pointer = ctx.input(|i| i.pointer.hover_pos());
                    let primary_pressed = ctx.input(|i| i.pointer.primary_pressed());
                    let primary_down = ctx.input(|i| i.pointer.primary_down());
                    let alt_down = ctx.input(|i| i.modifiers.alt);

                    let mut hovered_arc_key: Option<(f64, Vec3)> = None;
                    for s in &samples {
                        let Some((sp, _)) = project_point(s.world_pos, view_proj, rmin, rsize) else {
                            continue;
                        };
                        let p2 = egui::pos2(sp.x, sp.y);
                        if s.is_keyframe {
                            let d = pointer.map_or(999.0, |mp| mp.distance(p2));
                            if d <= 9.0 && !self.gizmo.is_dragging() && !capsule_busy && !alt_down {
                                hovered_arc_key = Some((s.time, s.world_pos));
                            }
                            let is_active = self.arc_drag_key.is_some_and(|(db, dt, _)| db == bi && (dt - s.time).abs() <= KEY_EPS);
                            let r = if is_active || d <= 9.0 { 5.5 } else { 4.2 };
                            let pts = vec![
                                egui::pos2(p2.x, p2.y - r),
                                egui::pos2(p2.x + r, p2.y),
                                egui::pos2(p2.x, p2.y + r),
                                egui::pos2(p2.x - r, p2.y),
                            ];
                            vp_painter.add(egui::Shape::convex_polygon(
                                pts,
                                if is_active {
                                    egui::Color32::WHITE
                                } else {
                                    egui::Color32::from_rgb(255, 200, 50)
                                },
                                egui::Stroke::new(1.0, egui::Color32::BLACK),
                            ));
                        } else {
                            // Speed-colored spacing tick (blue=slow -> yellow -> red=fast)
                            let u = (s.speed / max_spd).clamp(0.0, 1.0);
                            let col = egui::Color32::from_rgba_unmultiplied(
                                (60.0 + 195.0 * u) as u8,
                                (160.0 + 70.0 * (1.0 - (u - 0.5).abs() * 2.0)) as u8,
                                (240.0 * (1.0 - u)) as u8,
                                200,
                            );
                            vp_painter.circle_filled(p2, 2.2, col);
                        }
                    }

                    if self.arc_drag_key.is_none() && primary_pressed {
                        if let Some((kt, wp)) = hovered_arc_key {
                            self.stop_playing();
                            self.play_time = kt;
                            self.sync_working_pose();
                            self.arc_drag_key = Some((bi, kt, wp));
                            arc_busy = true;
                        }
                    }

                    if let Some((db, kt, plane_pt)) = self.arc_drag_key {
                        if primary_down {
                            if let Some(mp) = pointer {
                                let eye = self.camera.eye();
                                let view_dir = (plane_pt - eye).normalize_or(Vec3::NEG_Z);
                                if let Some((ro, rd)) = screen_ray(Vec2::new(mp.x, mp.y), rmin, rsize, view_proj) {
                                    let denom = rd.dot(view_dir);
                                    if denom.abs() > 1e-5 {
                                        let t_hit = (plane_pt - ro).dot(view_dir) / denom;
                                        if t_hit > 0.0 {
                                            let target_w = ro + rd * t_hit;
                                            let base_pose = st.evaluate(&skel, kt);
                                            let base_world = skel.compute_world_matrices(&base_pose);
                                            let cur_w = base_world
                                                .get(db)
                                                .map(|m| m.transform_point3(Vec3::ZERO))
                                                .unwrap_or(plane_pt);
                                            let delta_w = target_w - cur_w;
                                            if delta_w.length_squared() > 1e-8 {
                                                self.record_run("arc_drag", "3D 아크 키 옮기기");
                                                let mut cfg = self.kinematics.clone();
                                                cfg.set_all(KinematicMode::Ik);
                                                let next_pose = solve_viewport_translate_drag(
                                                    &skel,
                                                    &base_pose,
                                                    &base_world,
                                                    &[db],
                                                    db,
                                                    delta_w,
                                                    &cfg,
                                                    None,
                                                );
                                                if let Some(st_mut) = self.current_stack_mut() {
                                                    for (cb, (&old_tf, &new_tf)) in
                                                        base_pose.iter().zip(next_pose.iter()).enumerate()
                                                    {
                                                        if old_tf != new_tf {
                                                            st_mut.active_clip_mut().set_bone_key(cb, kt, new_tf, KEY_EPS);
                                                        }
                                                    }
                                                }
                                                self.play_time = kt;
                                                self.sync_working_pose();
                                            }
                                        }
                                    }
                                }
                            }
                            arc_busy = true;
                        } else {
                            self.arc_drag_key = None;
                        }
                    }
                }
            }

            // Live 3D Constraint Handles (IK Targets, Pole Vectors, Aim Targets)
            let mut constraint_busy = self.constraints_ui.is_dragging();
            if self.rig_ui.draft.is_none() && !self.rig_ui.paint {
                if let Some(si) = self.active_stack.filter(|&i| i < self.stacks.len()) {
                    if !self.stacks[si].constraints.is_empty() {
                        let allow = !self.gizmo.is_dragging()
                            && !capsule_busy
                            && !arc_busy
                            && !ctx.input(|i| i.modifiers.alt);
                        let mut st_copy = self.stacks[si].clone();
                        let (busy, edited) = self.constraints_ui.draw_and_interact_3d(
                            ctx,
                            &vp_painter,
                            &mut st_copy,
                            self.play_time,
                            view_proj,
                            self.camera.eye(),
                            rect,
                            allow,
                        );
                        if edited {
                            self.record_run("constraint_3d", "3D 컨스트레인트 핸들 이동");
                            self.stacks[si] = st_copy;
                            self.sync_working_pose();
                        }
                        constraint_busy |= busy;
                    }
                }
            }

            let cur_f = (self.play_time * self.current_stack().map(|s| s.fps()).unwrap_or(30.0) as f64).round() as i64;
            let grease_busy = self.stage_tools.draw_grease_pencil(ctx, &vp_painter, rect, cur_f);
            self.stage_tools.draw_reference_overlay(ctx, rect);
            self.stage_tools.draw_game_cam_pip(
                ctx,
                render_state,
                rect,
                self.model.as_ref(),
                &world_mats,
                &skin_mats,
                &self.render_opts,
                &self.camera,
                self.play_time,
            );

            // Draw control points + interactive 3D gizmo
            let effective_bone = self.effective_gizmo_bone();
            let vp_marquee_rect = match (self.vp_box_select_start, self.vp_box_select_cur) {
                (Some(a), Some(b)) => Some(egui::Rect::from_two_pos(a, b)),
                _ => None,
            };
            let mut gizmo_busy = self.gizmo.is_dragging() || capsule_busy || arc_busy || constraint_busy || grease_busy;
            // A ring was pressed and let go without moving: a click on the joint under it, if there is one.
            let mut ring_click = false;
            // Placing joints or painting weights owns the left mouse button.
            let rig_mode = self.rig_ui.draft.is_some() || self.rig_ui.paint;
            if self.show_controls && !rig_mode {
                if let Some(model) = &self.model {
                    let skel_clone = model.skeleton.clone();
                    draw_control_points(
                        &vp_painter,
                        &skel_clone,
                        &world_mats,
                        view_proj,
                        rect,
                        effective_bone,
                        &self.render_opts.selected_bones,
                        self.all_bones_selected,
                        vp_marquee_rect,
                    );

                    if !self.kinematics.pinned.is_empty() {
                        let pinned: Vec<usize> = self.kinematics.pinned.iter().copied().collect();
                        draw_pinned_bone_markers(&vp_painter, &world_mats, view_proj, rect, &pinned);
                    }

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
                        effective_bone.filter(|_| !capsule_busy),
                    );
                    ring_click = matches!(outcome, GizmoOutcome::DragEnded { changed: false });
                    if !matches!(outcome, GizmoOutcome::Idle) && !ring_click {
                        gizmo_busy = true;
                    }

                    match outcome {
                        GizmoOutcome::Idle => {}
                        GizmoOutcome::DragStarted => {
                            self.stop_playing();
                            self.ensure_active_stack();
                            self.gizmo_drag_snapshot = self.current_stack().cloned();
                            self.ik_drag_start_pose = Some(self.working_pose.clone());
                            self.gizmo_drag_start_world = Some(world_mats.clone());
                        }
                        GizmoOutcome::Dragging {
                            bone_index,
                            new_local,
                            delta,
                        } => {
                            self.playing = false;
                            let targets = self.gizmo_target_bones();
                            let base_pose = self
                                .ik_drag_start_pose
                                .clone()
                                .unwrap_or_else(|| self.working_pose.clone());
                            let base_world = self
                                .gizmo_drag_start_world
                                .clone()
                                .unwrap_or_else(|| world_mats.clone());
                            if self.gizmo.mode == GizmoMode::Translate {
                                let delta_w = match delta {
                                    GizmoDragDelta::Translate { delta_world } => delta_world,
                                    _ => Vec3::ZERO,
                                };
                                let solved = solve_viewport_translate_drag(
                                    &skel_clone,
                                    &base_pose,
                                    &base_world,
                                    &targets,
                                    bone_index,
                                    delta_w,
                                    &self.kinematics,
                                    self.floor_collision_enabled.then_some(self.floor_y),
                                );
                                let solved = self.with_symmetry(&skel_clone, &base_pose, solved, &targets, bone_index);
                                self.apply_pose_diff_to_working_and_key(&skel_clone, &solved);
                                self.apply_floor_to_working_pose(Some(bone_index));
                            } else {
                                let mut next_pose = apply_gizmo_delta_to_pose(
                                    &skel_clone,
                                    &base_pose,
                                    &base_world,
                                    &targets,
                                    bone_index,
                                    new_local,
                                    delta,
                                );
                                next_pose =
                                    apply_pinned_limbs_ik(&skel_clone, &base_pose, &next_pose, &self.kinematics);
                                let next_pose =
                                    self.with_symmetry(&skel_clone, &base_pose, next_pose, &targets, bone_index);
                                self.apply_pose_diff_to_working_and_key(&skel_clone, &next_pose);
                                self.apply_floor_to_working_pose(Some(bone_index));
                            }
                        }
                        GizmoOutcome::DragEnded { changed } => {
                            self.ik_drag_start_pose = None;
                            self.gizmo_drag_start_world = None;
                            if changed {
                                if let Some(snap) = self.gizmo_drag_snapshot.take() {
                                    self.record_clip("포즈 편집", snap);
                                }
                            } else {
                                self.gizmo_drag_snapshot = None;
                            }
                        }
                        GizmoOutcome::DragCancelled { bone_index, restore_local } => {
                            self.gizmo_drag_start_world = None;
                            self.gizmo_cancelled_frame = true;
                            self.rmb_cancel = true;
                            if let (Some(idx), Some(snap)) =
                                (self.active_stack, self.gizmo_drag_snapshot.take())
                            {
                                self.ik_drag_start_pose = None;
                                if idx < self.stacks.len() {
                                    self.stacks[idx] = snap;
                                }
                                self.sync_working_pose();
                            } else if let Some(start_pose) = self.ik_drag_start_pose.take() {
                                self.working_pose = start_pose;
                            } else if let Some(slot) = self.working_pose.get_mut(bone_index) {
                                *slot = restore_local;
                            }
                            self.status_msg = "기즈모 조작 취소됨".to_string();
                        }
                    }
                }
            }

            // Viewport Marquee Box-Drag Multi-Selection & Left-Click Bone Picking
            let (shift, ctrl, alt) = ctx.input(|i| {
                (
                    i.modifiers.shift,
                    i.modifiers.ctrl || i.modifiers.command,
                    i.modifiers.alt,
                )
            });
            let mut vp_box_finished_this_frame = false;
            if gizmo_busy || self.gizmo.is_dragging() || alt || rig_mode {
                self.vp_box_select_start = None;
                self.vp_box_select_cur = None;
            } else {
                if self.vp_box_select_start.is_none()
                    && response.drag_started_by(egui::PointerButton::Primary)
                {
                    let origin = ctx
                        .input(|i| i.pointer.press_origin())
                        .or_else(|| response.interact_pointer_pos());
                    if let Some(p0) = origin {
                        if rect.contains(p0) {
                            let start_clamped = rect.clamp(p0);
                            self.vp_box_select_start = Some(start_clamped);
                            self.vp_box_select_cur = response
                                .interact_pointer_pos()
                                .map(|p| rect.clamp(p))
                                .or(Some(start_clamped));
                        }
                    }
                }

                if let Some(p0) = self.vp_box_select_start {
                    let cancel_box = ctx.input(|i| {
                        i.key_pressed(egui::Key::Escape) || i.pointer.secondary_pressed()
                    });
                    let primary_down = ctx.input(|i| i.pointer.primary_down());
                    if cancel_box {
                        self.rmb_cancel = true;
                        self.vp_box_select_start = None;
                        self.vp_box_select_cur = None;
                        vp_box_finished_this_frame = true;
                    } else if primary_down {
                        if let Some(pos) =
                            ctx.input(|i| i.pointer.interact_pos().or(i.pointer.latest_pos()))
                        {
                            self.vp_box_select_cur = Some(rect.clamp(pos));
                        }
                    } else {
                        vp_box_finished_this_frame = true;
                        if let Some(p1) = self.vp_box_select_cur.take() {
                            let sel_r = egui::Rect::from_two_pos(p0, p1);
                            if sel_r.width() > 3.0 || sel_r.height() > 3.0 {
                                let rmin = Vec2::new(rect.min.x, rect.min.y);
                                let rsize = Vec2::new(rect.width(), rect.height());
                                let picked = pick_bones_in_rect_2d(
                                    Vec2::new(sel_r.min.x, sel_r.min.y),
                                    Vec2::new(sel_r.max.x, sel_r.max.y),
                                    rmin,
                                    rsize,
                                    view_proj,
                                    &world_mats,
                                );
                                if ctrl {
                                    self.remove_bones_from_selection(&picked);
                                } else if shift {
                                    self.add_bones_to_selection(&picked, picked.first().copied());
                                } else {
                                    self.set_selected_bones(
                                        picked.clone(),
                                        picked.first().copied(),
                                    );
                                }
                                let n = self.render_opts.selected_bones.len();
                                self.status_msg = if n == 0 {
                                    "본 선택 해제".to_string()
                                } else if n == 1 {
                                    let bname = self
                                        .model
                                        .as_ref()
                                        .and_then(|m| {
                                            m.skeleton.bones.get(self.render_opts.selected_bones[0])
                                        })
                                        .map(|b| b.name.clone())
                                        .unwrap_or_else(|| "Bone".to_string());
                                    format!("본 선택: {bname}")
                                } else {
                                    format!(
                                        "본 {n}개 선택됨 (기즈모 동시 조작 · Shift 드래그 추가 · Ctrl 드래그 제외)"
                                    )
                                };
                            }
                        }
                        self.vp_box_select_start = None;
                    }
                }

                if let (Some(p0), Some(p1)) = (self.vp_box_select_start, self.vp_box_select_cur) {
                    let sel_r = egui::Rect::from_two_pos(p0, p1);
                    vp_painter.rect_filled(
                        sel_r,
                        1.0,
                        egui::Color32::from_rgba_unmultiplied(80, 165, 255, 45),
                    );
                    vp_painter.rect_stroke(
                        sel_r,
                        1.0,
                        egui::Stroke::new(1.2, egui::Color32::from_rgb(110, 190, 255)),
                        egui::StrokeKind::Inside,
                    );
                }
            }

            if !gizmo_busy
                && !self.gizmo.is_dragging()
                && !vp_box_finished_this_frame
                && !alt
                && !rig_mode
                && response.clicked_by(egui::PointerButton::Primary)
            {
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
                        if shift || ctrl {
                            self.toggle_bone_selection(picked);
                            let n = self.render_opts.selected_bones.len();
                            self.status_msg = if n == 0 {
                                "본 선택 해제".to_string()
                            } else {
                                format!("본 {n}개 선택됨")
                            };
                        } else {
                            self.select_single_bone(Some(picked));
                        }
                    } else if !shift && !ctrl && !ring_click && self.has_any_bone_selected() {
                        self.select_single_bone(None);
                        self.status_msg = "본 선택 해제".to_string();
                    }
                }
            }

            // A right-click that is not a drag opens the menu of the bone under the cursor.
            if !rig_mode && !self.rmb_cancel {
                if response.secondary_clicked() {
                    let picked = response.interact_pointer_pos().and_then(|pos| {
                        pick_bone_2d(
                            Vec2::new(pos.x, pos.y),
                            Vec2::new(rect.min.x, rect.min.y),
                            Vec2::new(rect.width(), rect.height()),
                            view_proj,
                            &world_mats,
                            18.0,
                        )
                    });
                    if let Some(b) = picked.filter(|b| !self.is_bone_selected(*b)) {
                        self.select_single_bone(Some(b));
                    }
                }
                let mut menu_action = None;
                response.context_menu(|ui| {
                    if self.has_any_bone_selected() {
                        menu_action = bone_menu(ui, &self.prefs.shortcuts);
                        ui.separator();
                        if ui
                            .add(egui::Button::new(t("선택 풀기", "Deselect")).shortcut_text(self.prefs.shortcuts.text(Action::Deselect)))
                            .clicked()
                        {
                            menu_action = Some(Action::Deselect);
                        }
                    }
                    for (label, tip, action) in [
                        (t("전체 본 고르기", "Select All Bones"), "모델의 모든 본을 한 번에 선택합니다.", Action::SelectAll),
                        (t("전체 본에 키 찍기", "Key All Bones"), "현재 시각에 모델의 모든 본 포즈를 키로 기록합니다.", Action::KeyAll),
                        (t("모델 전체가 보이게", "Frame the Model"), "캐릭터 전체가 화면에 알맞게 들어오도록 카메라를 맞춥니다.", Action::FrameAll),
                    ] {
                        if ui
                            .add_enabled(self.model.is_some(), egui::Button::new(label).shortcut_text(self.prefs.shortcuts.text(action)))
                            .on_hover_text(tip)
                            .on_disabled_hover_text(format!("{tip} 먼저 모델을 불러오세요."))
                            .clicked()
                        {
                            menu_action = Some(action);
                        }
                    }
                });
                if let Some(action) = menu_action {
                    self.run_action(action, ctx);
                }
            }

            if rig_mode {
                self.rig_viewport_input(ctx, &response, rect, view_proj, &vp_painter, &skin_mats);
            }

            // Selectable Camera Navigation: BlenderCursorZoom / BlenderClassic / Unreal
            let rmin = Vec2::new(rect.min.x, rect.min.y);
            let rsize = Vec2::new(rect.width(), rect.height());
            match self.camera_nav_mode {
                CameraNavMode::BlenderCursorZoom | CameraNavMode::BlenderClassic => {
                    let cursor_zoom = self.camera_nav_mode == CameraNavMode::BlenderCursorZoom;
                    let mmb_drag = response.dragged_by(egui::PointerButton::Middle);
                    let alt_lmb_drag = alt && response.dragged_by(egui::PointerButton::Primary);
                    if mmb_drag || alt_lmb_drag {
                        let delta = response.drag_delta();
                        if shift {
                            self.zoom_drag_anchor = None;
                            self.camera.pan(delta.x, delta.y);
                        } else if ctrl {
                            let anchor = *self.zoom_drag_anchor.get_or_insert_with(|| {
                                response
                                    .interact_pointer_pos()
                                    .map(|p| Vec2::new(p.x, p.y))
                                    .unwrap_or_else(|| rmin + rsize * 0.5)
                            });
                            if cursor_zoom {
                                self.camera.zoom_at_cursor(-delta.y * 2.0, anchor, rmin, rsize);
                            } else {
                                self.camera.zoom(-delta.y * 2.0);
                            }
                        } else {
                            self.zoom_drag_anchor = None;
                            self.camera.orbit(delta.x, delta.y);
                        }
                    } else {
                        self.zoom_drag_anchor = None;
                    }

                    if response.hovered() {
                        let scroll = ctx.input(|i| i.smooth_scroll_delta.y);
                        if scroll.abs() > 0.01 {
                            if cursor_zoom {
                                let cursor = ctx
                                    .input(|i| i.pointer.hover_pos())
                                    .map(|p| Vec2::new(p.x, p.y))
                                    .unwrap_or_else(|| rmin + rsize * 0.5);
                                self.camera.zoom_at_cursor(scroll * 1.5, cursor, rmin, rsize);
                            } else {
                                self.camera.zoom(scroll * 1.5);
                            }
                        }
                    }
                }
                CameraNavMode::Unreal => {
                    let rmb_down = response.dragged_by(egui::PointerButton::Secondary)
                        || (response.hovered() && ctx.input(|i| i.pointer.secondary_down()));
                    if response.dragged_by(egui::PointerButton::Secondary) {
                        let delta = response.drag_delta();
                        if alt {
                            self.camera.zoom(-delta.y * 2.0 + delta.x * 0.5);
                        } else if shift {
                            self.camera.pan(delta.x, delta.y);
                        } else {
                            self.camera.freelook(delta.x, delta.y);
                        }
                    } else if response.dragged_by(egui::PointerButton::Middle) {
                        let delta = response.drag_delta();
                        self.camera.pan(delta.x, delta.y);
                    } else if alt && response.dragged_by(egui::PointerButton::Primary) {
                        let delta = response.drag_delta();
                        self.camera.orbit(delta.x, delta.y);
                    }

                    // Unreal WASD/QE flying while holding RMB (without Alt)
                    if rmb_down && !alt && !ctx.egui_wants_keyboard_input() {
                        let (w, s, a, d, e, q) = ctx.input(|i| {
                            (
                                i.key_down(egui::Key::W),
                                i.key_down(egui::Key::S),
                                i.key_down(egui::Key::A),
                                i.key_down(egui::Key::D),
                                i.key_down(egui::Key::E),
                                i.key_down(egui::Key::Q),
                            )
                        });
                        let fwd = (w as i32 - s as i32) as f32;
                        let rgt = (d as i32 - a as i32) as f32;
                        let up = (e as i32 - q as i32) as f32;
                        if fwd != 0.0 || rgt != 0.0 || up != 0.0 {
                            let boost = if shift { 2.5 } else { 1.0 };
                            let step = self.fly_speed * boost * (1.0 / self.fps_smooth.max(20.0));
                            self.camera.fly(fwd * step, rgt * step, up * step);
                            ctx.request_repaint();
                        }
                    }

                    if response.hovered() {
                        let scroll = ctx.input(|i| i.smooth_scroll_delta.y);
                        if scroll.abs() > 0.01 {
                            if rmb_down && !alt {
                                let factor = (1.0 + scroll * 0.002).clamp(0.7, 1.4);
                                self.fly_speed = (self.fly_speed * factor).clamp(0.3, 20.0);
                                self.status_msg = format!("비행 속도: {:.1} m/s", self.fly_speed);
                            } else {
                                self.camera.zoom(scroll * 1.5);
                            }
                        }
                    }
                }
            }

        }
    }
}

/// The values the curve editor shows: the keys' own span with a quarter of it above and below.
#[cfg(test)]
fn curve_view_range(values: impl Iterator<Item = f32>, min_pad: f32) -> (f32, f32) {
    let (lo, hi) = values.fold((f32::INFINITY, f32::NEG_INFINITY), |(lo, hi), v| (lo.min(v), hi.max(v)));
    if lo > hi {
        return (-1.0, 1.0);
    }
    let pad = ((hi - lo) * 0.25).max(min_pad);
    (lo - pad, hi + pad)
}

/// `t` moved by `delta` frames. Playback stops between frames; with `snap` the step lands on a whole one.
fn step_time(t: f64, fps: f64, delta: i32, snap: bool) -> f64 {
    let f = t * fps;
    let from = match (snap, delta > 0) {
        (false, _) => f,
        (true, true) => (f + 1e-3).floor(),
        (true, false) => (f - 1e-3).ceil(),
    };
    (from + f64::from(delta)) / fps
}

/// A toolbar menu that stays open while its checkboxes and number fields are used.
fn sticky_menu<'a, R>(ui: &mut egui::Ui, label: impl egui::IntoAtoms<'a>, add: impl FnOnce(&mut egui::Ui) -> R) -> egui::Response {
    let config = egui::containers::menu::MenuConfig::default().close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
    egui::containers::menu::MenuButton::new(label).config(config).ui(ui, add).0
}

/// Breakdowns draw smaller and Extremes larger than a plain key, as in Blender's Dope Sheet.
fn key_kind_radius(kind: KeyKind, base: f32) -> f32 {
    match kind {
        KeyKind::Key => base,
        KeyKind::Breakdown => base * 0.75,
        KeyKind::Extreme => base * 1.2,
    }
}

/// Size and colour of an unselected key diamond: plain keys keep `base_color`, Breakdowns are
/// light blue and Extremes pink-red, so the kinds read at a glance.
fn key_kind_style(kind: KeyKind, base_r: f32, base_color: egui::Color32) -> (f32, egui::Color32) {
    let color = match kind {
        KeyKind::Key => base_color,
        KeyKind::Breakdown => egui::Color32::from_rgb(110, 200, 236),
        KeyKind::Extreme => egui::Color32::from_rgb(236, 104, 136),
    };
    (key_kind_radius(kind, base_r), color)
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

#[allow(clippy::too_many_arguments)]
/// One id per bone, independent of where the row is drawn: ids made from the surrounding `Ui`
/// change with every nesting level, so the Expand/Collapse buttons could never find them.
fn bone_tree_id(bone_idx: usize) -> egui::Id {
    egui::Id::unique(("bone_tree", bone_idx))
}

/// Opens or closes every row, including ones never drawn yet (they have no stored state).
fn set_bone_tree_open(ctx: &egui::Context, bone_count: usize, open: bool) {
    for i in 0..bone_count {
        let mut st =
            egui::collapsing_header::CollapsingState::load_with_default_open(ctx, bone_tree_id(i), i < 4);
        st.set_open(open);
        st.store(ctx);
    }
}

/// The right-click menu of a bone. The caller runs the picked action on the selection.
fn bone_menu(ui: &mut egui::Ui, keys: &Shortcuts) -> Option<Action> {
    let mut picked = None;
    let items = [
        Some((t("◆ 키 찍기", "◆ Key"), Action::KeySelected)),
        Some((t("지금 시간의 키 지우기", "Delete Key Here"), Action::DeleteKeys)),
        None,
        Some((t("포즈 복사", "Copy Pose"), Action::CopyPose)),
        Some((t("포즈 붙여넣기", "Paste Pose"), Action::PastePose)),
        Some((t("반대쪽에 붙여넣기", "Paste Mirrored"), Action::PastePoseFlipped)),
        None,
        Some((t("회전 되돌리기", "Reset Rotation"), Action::ResetRotation)),
        Some((t("위치 되돌리기", "Reset Location"), Action::ResetLocation)),
        None,
        Some((t("이 부위 FK/IK 바꾸기", "Toggle FK/IK for This Part"), Action::ToggleIkPart)),
        Some((t("반대쪽 본 고르기", "Select Mirror Bone"), Action::MirrorBone)),
        Some((t("부모 본 고르기", "Select Parent"), Action::ParentBone)),
        Some((t("화면 가운데로", "Focus"), Action::FocusBone)),
    ];
    for item in items {
        match item {
            Some((label, action)) => {
                if ui.add(egui::Button::new(label).shortcut_text(keys.text(action))).clicked() {
                    picked = Some(action);
                }
            }
            None => {
                ui.separator();
            }
        }
    }
    picked
}

/// One row of the skeleton list: a click picks the bone, a right-click opens its menu.
fn bone_row(
    ui: &mut egui::Ui,
    bone_idx: usize,
    is_sel: bool,
    label: String,
    reveal: Option<usize>,
    keys: &Shortcuts,
    clicks: &mut TreeClicks,
) {
    let resp = ui.selectable_label(is_sel, label);
    if reveal == Some(bone_idx) {
        resp.scroll_to_me(None);
    }
    if resp.clicked() {
        clicks.picked = Some(bone_idx);
    }
    if resp.secondary_clicked() {
        clicks.menu_on = Some(bone_idx);
    }
    resp.context_menu(|ui| {
        if let Some(action) = bone_menu(ui, keys) {
            clicks.action = Some(action);
        }
    });
}

#[allow(clippy::too_many_arguments)]
fn draw_bone_tree(
    ui: &mut egui::Ui,
    model: &Model,
    children: &[Vec<usize>],
    bone_idx: usize,
    active_bone: Option<usize>,
    selected_bones: &[usize],
    all_selected: bool,
    reveal: Option<usize>,
    keys: &Shortcuts,
    visible_order: &mut Vec<usize>,
    clicks: &mut TreeClicks,
) {
    visible_order.push(bone_idx);
    let bone = &model.skeleton.bones[bone_idx];
    let is_sel = all_selected || active_bone == Some(bone_idx) || selected_bones.contains(&bone_idx);
    let is_multi_active = !all_selected && selected_bones.len() > 1 && active_bone == Some(bone_idx);
    let label = if is_multi_active {
        format!("★ {}", bone.name)
    } else {
        bone.name.clone()
    };
    let kids = &children[bone_idx];

    if kids.is_empty() {
        bone_row(ui, bone_idx, is_sel, label, reveal, keys, clicks);
    } else {
        egui::collapsing_header::CollapsingState::load_with_default_open(
            ui.ctx(),
            bone_tree_id(bone_idx),
            bone_idx < 4,
        )
        .show_header(ui, |ui| bone_row(ui, bone_idx, is_sel, label, reveal, keys, clicks))
        .body(|ui| {
            for &c in kids {
                draw_bone_tree(
                    ui,
                    model,
                    children,
                    c,
                    active_bone,
                    selected_bones,
                    all_selected,
                    reveal,
                    keys,
                    visible_order,
                    clicks,
                );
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
    fn a_frame_step_from_between_frames_lands_on_the_next_whole_frame() {
        let frame = |f: f64, delta, snap| step_time(f / 30.0, 30.0, delta, snap) * 30.0;
        for (from, delta, snap, to) in [
            (10.0, 1, true, 11.0),
            (10.0, -1, true, 9.0),
            (10.6, 1, true, 11.0),
            (10.6, -1, true, 10.0),
            (10.6, 1, false, 11.6),
        ] {
            assert!((frame(from, delta, snap) - to).abs() < 1e-6, "{from} {delta} {snap}");
        }
    }

    #[test]
    fn small_position_curves_fill_the_curve_editor() {
        let (lo, hi) = curve_view_range([0.95, 1.05].into_iter(), 0.02);
        assert!(hi - lo < 0.2 && lo < 0.95 && hi > 1.05);
        let (lo, hi) = curve_view_range([1.0].into_iter(), 0.02);
        assert!(lo < 1.0 && hi > 1.0);
        assert_eq!(curve_view_range(std::iter::empty(), 1.0), (-1.0, 1.0));
    }

    #[test]
    fn an_autosave_never_overwrites_the_newest_one_of_other_work_while_an_older_one_is_left() {
        let saves = |works: &[Option<u64>]| -> Vec<(Option<u64>, PathBuf)> {
            works.iter().enumerate().map(|(i, w)| (*w, PathBuf::from(i.to_string()))).collect()
        };
        for (works, slot) in [
            (vec![Some(1), Some(1), Some(1)], Some("2")),
            // The oldest is the only copy of work 2, and of the one from an older version.
            (vec![Some(1), Some(1), Some(2)], Some("1")),
            (vec![Some(3), None, None, Some(2), None], Some("4")),
            (vec![Some(1), Some(2), Some(3)], Some("2")),
            (vec![], None),
        ] {
            assert_eq!(slot_to_overwrite(&saves(&works)), slot.map(PathBuf::from).as_ref(), "{works:?}");
        }
    }

    #[test]
    fn rig_glb_sits_beside_the_project_and_keeps_dotted_names_apart() {
        let p = |s: &str| rig_glb_path(Path::new(s));
        assert_eq!(p(r"C:\w\animation.animproj.json"), Path::new(r"C:\w\animation.rig.glb"));
        assert_eq!(p(r"C:\w\Hero.ANIMPROJ.JSON"), Path::new(r"C:\w\Hero.rig.glb"));
        assert_eq!(p(r"C:\w\autosave_2.animproj.json"), Path::new(r"C:\w\autosave_2.rig.glb"));
        assert_ne!(p(r"C:\w\hero.v1.json"), p(r"C:\w\hero.v2.json"));
        assert_eq!(p(r"C:\w\hero.v1.json"), Path::new(r"C:\w\hero.v1.rig.glb"));
    }

    #[test]
    fn renaming_a_clip_layer_or_marker_changes_the_autosave_key() {
        let mut stacks = vec![LayerStack::from_base(Clip::new_empty("a", 1.0, 30.0))];
        stacks[0].add_layer("l", LayerMode::Additive);
        stacks[0].add_marker(0.5, "m");
        let mut seen = vec![json_hash(&stack_names(&stacks))];
        stacks[0].base.name = "b".into();
        seen.push(json_hash(&stack_names(&stacks)));
        stacks[0].layers[0].name = "l2".into();
        seen.push(json_hash(&stack_names(&stacks)));
        stacks[0].markers[0].name = "m2".into();
        seen.push(json_hash(&stack_names(&stacks)));
        seen.dedup();
        assert_eq!(seen.len(), 4);
    }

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
