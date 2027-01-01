use std::collections::BTreeMap;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant, SystemTime};

use anim_core::{
    adapt_pose_to_terrain, align_bone_with_parent, anim_only_model, apply_auto_twist_bones_unkeyed, apply_hitstop_impact, apply_pinned_limbs_ik,
    apply_style_transfer_layer, apply_world_pin_with_grip, attach_model_as_prop, auto_generate_colliders, auto_map_skeletons,
    bake_auto_physics_to_layer, bake_ballistic_impact_to_layer, bake_detected_foot_plants, bake_floor_collision_to_stack,
    bake_partial_ragdoll_to_layer, bake_self_collision_to_layer, bake_spring_chains_to_layer,
    bake_two_hand_grip_lock, bake_weapon_inertia_to_layer, batch_export_clips, char_scale, check_loop_continuity,
    classify_bone_part, collect_subtree_bones, compute_com_and_support,
    create_builtin_weapon_prop, detect_foot_plants, drop_body_to_floor,
    enforce_floor_collision, evaluate_morph_weights, export_bvh, export_engine_notifies_json, export_fbx, export_glb, export_usda,
    extract_root_motion, filter_leaf_selected_bones, find_hand_pair, find_mirror_bone,
    find_pelvis_or_root_bone, fix_rotation_flips, generate_smart_inbetweens, load_and_retarget_clips, load_animpack,
    autosave_work, body_travel, load_clips_for_skeleton, load_model, load_project, make_in_place, make_seamless_loop, offset_chain_keys, travel_clip,
    mirror_edit, mirror_pose, paste_copied_pose, pick_bone_2d, pick_bones_in_rect_2d, plant_feet_to_floor,
    project_point, push_pull_pose, read_body, reduce_keys, resolve_self_collision_pose, retarget_clip,
    sample_bone_motion_arc, save_animpack, save_project, save_project_compressed, score_motion_genre, smooth_bone_range, solve_viewport_translate_drag, stitch_clips_crossfade,
    tween_pose, AnimProject, AnimSession, AttachedProp, AutoFootLockConfig, AutoPhysicsConfig, BatchExportConfig, BatchExportFormat, BodyCollider, BodyPartGroup,
    CameraNavMode, Clip, EditHistory, FbxPreset, GenreReport, HitstopConfig, KinematicMode, LayerMode, LayerStack, LiveLinkStreamer,
    Model, MotionGenre, OrbitCamera, PartKinematicConfig, PhysicsToolMode, PoseLibrary, PropSource,
    RetargetConfig, RetimeSegment, RpcResponse, SavedProp, StyleTransferConfig, TerrainBlock, TerrainKind, Transform,
    KeyKind, PROJECT_VERSION,
};
use anim_core::humanize::{bake_humanize_to_layer, HumanizeConfig};
use anim_core::camera::screen_ray;
use anim_core::cleanup::ClipTimeEdit;
use anim_core::rig::{
    apply_rig, arachnid_template, fit_humanoid_template, interior_point, mirror_model_weights_lr,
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
use crate::simple_mode_ui as simple;
use crate::features::{UiMode, resolve_initial_mode, is_feature_shown, feature_checkboxes, Feature};
use crate::renderer::prop_skins;
#[path = "prop_gizmo.rs"]
mod prop_gizmo;
#[path = "production_panel.rs"]
mod production_panel;
#[path = "slash_review.rs"]
mod slash_review;
#[path = "motion_review_ui.rs"]
mod motion_review_ui;
#[path = "manifold_ui.rs"]
mod manifold_ui;
#[path = "notify_ui.rs"]
mod notify_ui;
use crate::gizmo::{
    apply_gizmo_delta_to_pose, draw_and_interact_gizmo, draw_control_points,
    draw_pinned_bone_markers, GizmoDragDelta, GizmoMode, GizmoOutcome, GizmoSettings, GizmoSpace,
    GizmoSpaces, GizmoState, SnapPreset,
};
use crate::graph_editor::GraphEditorState;
use crate::help::{HelpTopic, HelpUi};
use crate::lang::{euler_deg, frames as frames_txt, grid_slider, grid_slider_around, is_english, keep_euler, t};
use crate::physics_ui::{
    collider_handles, draw_colliders_3d_overlay, draw_physics_panel, physics_view_toggles, PhysicsUiAction,
    PhysicsUiState,
};
use crate::picker_studio_ui::PickerStudioUiState;
use crate::preset_drawer::{PresetDrawerAction, PresetDrawerState};
use crate::motion_quality_ui::{
    draw_expert_quality_panel, draw_simple_quality_section, MotionQualityUiAction,
    MotionQualityUiState,
};
use crate::production_ui::{draw_production_panel, draw_retarget_settings, ProductionUiAction, ProductionUiState};
use crate::renderer::{contact_sheet, sheet_cols, RenderOptions, ShadingMode, ViewportRenderer};
use crate::rig_ui::{draw_rig_panel, RigUiAction, RigUiState, WeightSnapshot};
use crate::rpc::RpcBridge;
use crate::shortcuts::{pressed_chords, Action, Shortcuts};
use crate::stage_tools_ui::StageToolsUiState;
use crate::undo::{ModelState, PhysicsSettings, Side, UndoStep};
use crate::updater;
use anim_core::session::MAIN_ROOM;
use anim_core::RpcRequest;

#[path = "rooms.rs"]
mod rooms;
#[path = "agent_editor.rs"]
mod agent_editor;

const KEY_EPS: f64 = 1e-3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RightPanelTab {
    Pose,
    Pin,
    Face,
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
    #[serde(default)]
    chat_left: bool,
    #[serde(default)]
    chat_open: bool,
    #[serde(default)]
    chat_effort: crate::agent_chat::ReasoningEffort,
    #[serde(default)]
    pub agent_chat_custom_instructions: String,
    chat_no_log:bool,
    #[serde(default)]
    chat_consent:bool,
    chat_review_secs:u16,
    #[serde(default)]
    mode: Option<UiMode>,
    camera_nav_mode: CameraNavMode,
    fly_speed: f32,
    #[serde(default)]
    sync_room_view: bool,
    play_speed: f32,
    show_ghosts: bool,
    show_grid: bool,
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
    gizmo_spaces: GizmoSpaces,
    gizmo_settings: GizmoSettings,
    room_gizmo_sizes: BTreeMap<String, f32>,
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
    /// Show minor/auxiliary bone dots and lines in the viewport.
    show_aux_bones: bool,
}

impl UiPrefs {
    fn gizmo_for_room(&self, room: &str) -> GizmoSettings {
        let mut settings = self.gizmo_settings;
        if let Some(&size) = self.room_gizmo_sizes.get(room) {
            settings.gizmo_scale_mul = size;
        }
        settings.gizmo_scale_mul = settings.gizmo_scale_mul.clamp(0.5, 2.0);
        settings.fine_mul = settings.fine_mul.clamp(0.05, 0.95);
        settings
    }
}

impl Default for UiPrefs {
    fn default() -> Self {
        Self {
            mode: None,
            camera_nav_mode: CameraNavMode::BlenderCursorZoom,
            fly_speed: 2.5,
            sync_room_view: false,
            play_speed: 1.0,
            show_ghosts: false,
            show_grid: true,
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
            gizmo_spaces: GizmoSpaces::default(),
            gizmo_settings: GizmoSettings::default(),
            room_gizmo_sizes: BTreeMap::new(),
            show_display_toggles: true,
            show_camera_tools: true,
            agent_chat_custom_instructions: String::new(),
            chat_left: false, chat_open: false,chat_effort:Default::default(),chat_no_log:false,chat_consent:false,chat_review_secs:180,
            hidden_features: Vec::new(),
            shortcuts: Shortcuts::default(),
            floor_bake_auto_reduce: true,
            fence_additive_to_range: true,
            english: false,
            show_aux_bones: false,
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

fn bundle_directory() -> Result<PathBuf, String> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    loop {
        let dir = std::env::temp_dir().join(format!(
            "animstudio_unpacked_{}_{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        match std::fs::create_dir(&dir) {
            Ok(()) => return Ok(dir),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.to_string()),
        }
    }
}

fn owned_rig(path: &Path) -> bool {
    path.to_string_lossy().to_ascii_lowercase().ends_with(".rig.glb")
}

fn rig_hash(path: Option<&Path>) -> Option<u64> {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    std::fs::read(path.filter(|p| owned_rig(p))?).ok()?.hash(&mut h);
    Some(h.finish())
}

// Stage the model next to the destination. The old GLB remains intact until JSON
// commits. If the last rename is denied, put the previous JSON back as well.
fn save_pair(
    path: &Path,
    rig: &Path,
    stage: impl FnOnce(&mut std::fs::File) -> Result<(), String>,
    commit_json: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    use anim_core::project::create_sibling;
    if let Some(dir) = rig.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let (tmp, mut file) = create_sibling(rig, "tmp.glb").map_err(|e| e.to_string())?;
    let staged = stage(&mut file);
    drop(file);
    let mut backup = None;
    let result = (|| {
        staged?;
        if path.try_exists().map_err(|e| e.to_string())? {
            let mut source = std::fs::File::open(path).map_err(|e| e.to_string())?;
            let (copy, mut out) = create_sibling(path, "rollback").map_err(|e| e.to_string())?;
            backup = Some(copy);
            std::io::copy(&mut source, &mut out).map_err(|e| e.to_string())?;
        }
        commit_json()?;
        if let Err(e) = std::fs::rename(&tmp, rig) {
            if let Some(copy) = backup.take() {
                std::fs::rename(&copy, path).map_err(|r| format!("{e}, 복원 실패 {r} ({})", copy.display()))?;
            } else {
                std::fs::remove_file(path).map_err(|r| format!("{e}, 복원 실패 {r}"))?;
            }
            return Err(e.to_string());
        }
        Ok(())
    })();
    if let Some(copy) = backup { let _ = std::fs::remove_file(copy); }
    if result.is_err() { let _ = std::fs::remove_file(tmp); }
    result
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
        .into_iter().chain(rooms::room_autosaves())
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

#[cfg(test)]
thread_local! {
    static TEST_PREFS_PATH: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}

fn ui_prefs_path() -> PathBuf {
    #[cfg(test)]
    if let Some(path) = TEST_PREFS_PATH.with_borrow(Clone::clone) {
        return path;
    }
    if let Some(appdata) = std::env::var_os("APPDATA") {
        PathBuf::from(appdata).join("AnimStudio").join("ui_prefs.json")
    } else {
        std::env::temp_dir().join("animstudio_ui_prefs.json")
    }
}

fn load_ui_prefs() -> (UiPrefs, UiMode) {
    let p = ui_prefs_path();
    let existed = p.is_file();
    let mut prefs: UiPrefs = std::fs::read_to_string(p)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    if let Some((end, _)) = prefs.agent_chat_custom_instructions.char_indices().nth(crate::agent_chat::INSTRUCTION_LIMIT) {
        prefs.agent_chat_custom_instructions.truncate(end);
    }
    let mode = resolve_initial_mode(prefs.mode, existed);
    prefs.mode = Some(mode);
    (prefs, mode)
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
        orig_range: (f64, f64),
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

// Pins are editor state. Keep their undo entries small and independent of the project snapshot.
#[derive(Clone)]
enum EditorStep {
    Chat(Vec<(String, UndoStep)>),
    Project(UndoStep),
    Pins(std::collections::BTreeSet<usize>),
}

/// What the user did to the rows of the skeleton list this frame.
#[derive(Default)]
struct TreeClicks {
    picked: Option<usize>,
    /// Right-clicked, so its menu is opening.
    menu_on: Option<usize>,
    action: Option<Action>,
    /// What `점 표시 ▶` marks with ✓ (`None` when the picked bones differ), and what was chosen in it.
    main_mark: Option<Option<bool>>,
    main_pick: Option<Option<bool>>,
}

/// What the review tab draws over the viewport and what it last read from the clip.
struct ReviewState {
    slash: slash_review::SlashReview,
    motion: motion_review_ui::MotionPanel,
    manifold: manifold_ui::Panel,
    notify: notify_ui::Panel,
    production: production_panel::ProductionPanel,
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
            slash: Default::default(),
            motion: Default::default(),
            manifold: Default::default(),
            notify: Default::default(),
            production: Default::default(),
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
    chat: crate::agent_chat::Chat,
    chat_room: u64,
    chat_generation: u64,
    chat_records: Option<Vec<(String,UndoStep)>>,
    model: Option<Model>,
    bone_hulls: Vec<Vec<Vec3>>,
    model_path: Option<PathBuf>,
    project_path: Option<PathBuf>,
    // Only the visible editor owns the window, RPC listener and GPU resources.
    window: Option<Box<rooms::Window>>,
    room_name: String,
    room_limits: rooms::Limits,
    room_overrides: rooms::ViewOverrides,
    merge_dialog: Option<rooms::MergeDialog>,
    room_activity: bool,
    mesh_identity: std::sync::Arc<()>,
    camera: OrbitCamera,
    camera_nav_mode: CameraNavMode,
    fly_speed: f32,
    zoom_drag_anchor: Option<Vec2>,
    render_opts: RenderOptions,

    stacks: Vec<LayerStack>,
    active_stack: Option<usize>,
    working_pose: Vec<Transform>,
    history: EditHistory<EditorStep>,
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
    reverse: bool,
    ping_pong: bool,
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
    stage_preview: Option<Vec<Transform>>,
    push_pull_factor: f32,
    pose_run_base: Option<(LayerStack, Vec<Transform>)>,
    overlap_frames: f64,
    hitstop_cfg: HitstopConfig,
    /// Frames typed in for the stop; `None` is 0.1 second of the open clip.
    hitstop_hold: Option<u32>,
    /// Active drag on a 3D motion arc keyframe diamond: `(bone_index, key_time, drag_plane_world)`.
    arc_drag_key: Option<(usize, f64, Vec3, egui::Pos2, egui::Vec2)>,
    arc_base: Option<(LayerStack,Vec<Transform>,f64)>,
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
    /// Frames typed in; `None` is 1/15 second of the open clip.
    cleanup_smooth_radius: Option<usize>,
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
    tween_drag_pair: Option<(Vec<Transform>, Vec<Transform>, Vec<Transform>)>,

    gizmo_drag_snapshot: Option<LayerStack>,
    ik_drag_start_pose: Option<Vec<Transform>>,
    gizmo_drag_start_world: Option<Vec<Mat4>>,
    /// Moving or turning a bone does the same, mirrored, to its left/right partner.
    symmetry: bool,
    /// The history revision `drop_empty_step` last looked at.
    history_checked: u64,
    /// History revisions recorded by managed quality / visibility operations (must not detach managed tags).
    quality_revs: std::collections::BTreeSet<u64>,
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

    right_tab: RightPanelTab,
    physics_ui: PhysicsUiState,
    motion_quality_ui: MotionQualityUiState,
    production_ui: ProductionUiState,
    attached_props: Vec<AttachedProp>,
    // AttachedProp is a rendering type. Keep the project extensions with its slot.
    prop_extra_fields: Vec<BTreeMap<String, serde_json::Value>>,
    prop_target: Option<(usize, Option<usize>)>,
    prop_drag: Option<prop_gizmo::PropDrag>,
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
    /// Highest project format version loaded into this editor (preserved on save).
    project_version: u32,
    /// Unknown top-level project fields preserved across load/save round-trips.
    project_extra_fields: BTreeMap<String, serde_json::Value>,
    /// The question asked before saving over a project that something else wrote is on screen.
    overwrite_prompt: bool,
    window_title: String,

    reduce_pos_tol: f32,
    reduce_rot_tol_deg: f32,
    humanize_cfg: HumanizeConfig,
    /// Bone adds/removes since the model file was loaded; saved in the project and replayed on load.
    bone_edits: Vec<BoneEdit>,
    /// Bones the user showed as main joints (`true`) or hid as helpers (`false`), by name. Saved with the project.
    main_joint_overrides: BTreeMap<String, bool>,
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
    ui_mode: UiMode,
    simple: simple::State,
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

        let (prefs, mode) = load_ui_prefs();
        crate::lang::set_english(prefs.english);
        cc.egui_ctx.set_zoom_factor(prefs.ui_scale);
        let mut app = Self::empty_editor(MAIN_ROOM.into(), prefs);
        app.window = Some(Box::new(rooms::Window {
            renderer, tex_id, rpc: RpcBridge::start(cc.egui_ctx.clone()), parked: BTreeMap::new(),
            running: Default::default(), waiting: Default::default(),
        }));
        app.recovery_prompt = !existing_autosaves().is_empty();
        app.update_check = (!cfg!(test) && app.prefs.check_updates_on_start)
            .then(|| updater::spawn_check(cc.egui_ctx.clone()));
        app.change_mode(mode);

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

    fn empty_editor(name: String, prefs: UiPrefs) -> Self {
        let settings = prefs.gizmo_for_room(&name);
        Self {
            model: None,
            bone_hulls: Vec::new(),
            model_path: None,
            project_path: None,
            window: None,
            chat: {
                let mut chat = crate::agent_chat::Chat::new();
                chat.effort = prefs.chat_effort;
                chat.custom_instructions.clone_from(&prefs.agent_chat_custom_instructions);
                chat.autosave = !prefs.chat_no_log;
                chat.consent = prefs.chat_consent;
                chat.approval_secs = prefs.chat_review_secs.clamp(30, 300) as f32;
                chat
            },
            chat_room:agent_editor::room_id(),
            chat_generation:0,chat_records:None,
            room_name: name,
            room_limits: Default::default(),
            room_overrides: Default::default(),
            merge_dialog: None,
            room_activity: false,
            mesh_identity: Default::default(),
            camera: OrbitCamera::default(),
            camera_nav_mode: prefs.camera_nav_mode,
            fly_speed: prefs.fly_speed.clamp(0.3, 20.0),
            zoom_drag_anchor: None,
            render_opts: RenderOptions { show_grid: prefs.show_grid, ..Default::default() },
            stacks: Vec::new(),
            active_stack: None,
            working_pose: Vec::new(),
            history: EditHistory::new(64),
            side_seen: None,
            edit_run: None,
            model_upload: false,
            props_upload: false,
            gizmo: GizmoState { spaces: prefs.gizmo_spaces, settings, ..Default::default() },
            playing: false,
            looping: true,
            reverse: false,
            ping_pong: false,
            playback_speed: prefs.play_speed,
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
            show_ghosts: prefs.show_ghosts,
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
            stage_preview: None,
            push_pull_factor: 1.0,
            pose_run_base: None,
            overlap_frames: 2.0,
            hitstop_cfg: HitstopConfig::default(),
            hitstop_hold: None,
            arc_drag_key: None,
            arc_base: None,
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
            cleanup_smooth_radius: None,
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
            quality_revs: std::collections::BTreeSet::new(),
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
            right_tab: RightPanelTab::Pose,
            physics_ui: PhysicsUiState::default(),
            motion_quality_ui: MotionQualityUiState::default(),
            production_ui: ProductionUiState::default(),
            attached_props: Vec::new(),
            prop_extra_fields: Vec::new(),
            prop_target: None,
            prop_drag: None,
            preset_drawer: PresetDrawerState::new(),
            last_viewport_rect: None,
            last_timeline_rect: None,
            last_timeline_hover_time: None,
            last_live_physics_time: 0.0,
            physics_preview: None,
            saved_hash: None,
            checked_key: 0,
            last_autosave: Instant::now(),
            recovery_prompt: false,
            work_id: None,
            project_time: None,
            project_version: PROJECT_VERSION,
            project_extra_fields: BTreeMap::new(),
            overwrite_prompt: false,
            window_title: String::new(),
            reduce_pos_tol: 0.001,
            reduce_rot_tol_deg: 0.25,
            humanize_cfg: HumanizeConfig::default(),
            bone_edits: Vec::new(),
            main_joint_overrides: BTreeMap::new(),
            new_bone_name: String::new(),
            bone_remove_confirm: None,
            close_prompt: false,
            close_confirmed: false,
            rig_ui: RigUiState::default(),
            update_check: None,
            update_available: None,
            show_update_window: false,
            update_install: None,
            update_error: None,
            restart_after_exit: false,
            update_check_manual: false,
            prefs,
            ui_mode: UiMode::Expert,
            simple: Default::default(),
        }
    }

    fn open_model_file(&mut self, path: &Path, render_state: &egui_wgpu::RenderState) {
        match load_model(path) {
            Ok(model) => {
                self.window.as_mut().unwrap().renderer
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
                self.prop_extra_fields.clear();
                self.window.as_mut().unwrap().renderer.upload_props(&render_state.device, &render_state.queue, &[]);
                self.model_path = Some(anim_core::project::resolve_stored_path(path));
                self.project_path = None;
                self.project_version = PROJECT_VERSION;
                self.project_extra_fields.clear();
                self.work_id = None;
                self.pose_library = PoseLibrary::default();
                // Hand-set joint limits belonged to the previous model's project.
                anim_core::set_joint_limit_overrides(Default::default());
                anim_core::clear_anatomical_limit_overrides();
                self.main_joint_overrides.clear();
                self.status_msg = format!(
                    "로드 완료: {} (본 {}, 정점 {}, 클립 {})",
                    model.name,
                    model.skeleton.bones.len(),
                    model.total_vertices(),
                    self.stacks.len()
                );
                self.bone_hulls = model.compute_bone_local_hulls();
                self.mesh_identity = Default::default();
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
                let faces: std::collections::BTreeSet<&String> = new_clips.iter().flat_map(|c| c.morph_tracks.keys()).collect();
                let face_note = if faces.is_empty() { String::new() } else { format!(", 표정 {}개", faces.len()) };
                let face_only = keyed == 0 && !faces.is_empty();
                let other_names =
                    if keyed * 2 < bones && !face_only { anim_core::io::names_warning(path, &model.skeleton) } else { None };
                self.add_clips("애니메이션 가져오기", new_clips.into_iter().map(LayerStack::from_base).collect());
                self.status_msg = format!("애니메이션 {count}개 추가 완료 (본 {bones}개 중 {keyed}개가 움직임{face_note})");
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

    fn open_project_file(&mut self, path: &Path, render_state: &egui_wgpu::RenderState) -> bool {
        self.load_project_into_window(path,render_state,false)
    }

    fn load_project_into_window(&mut self, path: &Path, render_state: &egui_wgpu::RenderState, bundle: bool) -> bool {
        let abs_project = anim_core::project::resolve_stored_path(path);
        match anim_core::project::load_project_with_warnings(&abs_project) {
            Ok((mut proj, mut load_warnings)) => {
                let located = anim_core::project::locate_detailed(&abs_project, &proj.model_path);
                if let Some(w) = located.ambiguity_warning("모델", &proj.model_path) {
                    load_warnings.push(w);
                }
                let mpath = located.path;
                match proj.load_model(&mpath) {
                    Ok(model) => {
                        let lost_props = proj.drop_lost_props(model.skeleton.bones.len());
                        self.window.as_mut().unwrap().renderer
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
                        let moved = located.moved.then(|| format!(" (모델은 옮겨진 자리에서 찾음: {})", mpath.display()));
                        self.model_path = Some(anim_core::project::resolve_stored_path(&mpath));
                        self.project_path = Some(abs_project.clone());
                        self.project_version = proj.version.max(PROJECT_VERSION);
                        self.project_extra_fields = proj.extra_fields;
                        self.project_time = modified(&abs_project);
                        self.work_id = None;
                        self.pose_library = proj.pose_library;
                        self.bone_hulls = model.compute_bone_local_hulls();
                        self.mesh_identity = Default::default();
                        self.model = Some(model);
                        self.init_model_helpers();
                        anim_core::set_joint_limit_overrides(proj.joint_limits);
                        anim_core::set_anatomical_limit_overrides(proj.anatomical_joint_limits);
                        self.main_joint_overrides = proj.main_joint_overrides;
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
                        if !bundle {
                            self.add_recent(&abs_project);
                        }
                        self.status_msg = format!("프로젝트 로드 완료: {}{}", abs_project.display(), moved.unwrap_or_default());
                        for w in load_warnings.into_iter().chain(lost_props).chain(prop_warning) {
                            self.status_msg = format!("{} (주의: {w})", self.status_msg);
                        }
                        return true;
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
        false
    }

    fn persist_ui_prefs(&self) {
        // Camera controls are edited on the app itself; everything else lives in `self.prefs`.
        save_ui_prefs(&UiPrefs {
            camera_nav_mode: self.camera_nav_mode,
            fly_speed: self.fly_speed,
            ..self.prefs.clone()
        });
    }

    fn add_recent(&mut self, path: &Path) {
        // Autosaves are listed under File > Autosaves, not with the user's own files.
        if autosave_slots().iter().any(|s| s == path) || rooms::room_autosaves().any(|s| s == path) {
            return;
        }
        let path = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
        self.prefs.recent_files.retain(|p| p != &path);
        self.prefs.recent_files.insert(0, path);
        self.prefs.recent_files.truncate(MAX_RECENT_FILES);
        self.persist_ui_prefs();
    }

    fn saved_props(&self) -> Vec<SavedProp> {
        self.attached_props.iter().enumerate()
            .map(|(i, prop)| {
                let mut saved = self.committed_prop(i).cloned().unwrap_or_else(|| SavedProp::from(prop));
                if let Some(extra) = self.prop_extra_fields.get(i) {
                    saved.extra_fields.clone_from(extra);
                }
                saved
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
        self.prop_extra_fields.resize_with(self.attached_props.len(), BTreeMap::new);
        self.window.as_mut().unwrap().renderer.upload_props(&rs.device, &rs.queue, &self.attached_props);
    }

    fn build_project(&self) -> Option<AnimProject> {
        let model_path = self.model_path.as_ref()?;
        let stacks = self.committed_stacks().into_iter().cloned().collect();
        let mut props = self.saved_props();
        props.iter_mut().for_each(SavedProp::normalize_source);
        Some(AnimProject {
            version: self.project_version.max(PROJECT_VERSION),
            model_path: anim_core::project::resolve_stored_path(model_path).display().to_string(),
            active_stack: self.active_stack,
            stacks,
            pose_library: self.pose_library.clone(),
            colliders: Some(self.physics_ui.colliders.clone()),
            props,
            source_project: None,
            bone_edits: self.bone_edits.clone(),
            joint_limits: anim_core::joint_limit_overrides(),
            anatomical_joint_limits: anim_core::anatomical_limit_overrides(),
            main_joint_overrides: self.main_joint_overrides.clone(),
            extra_fields: self.project_extra_fields.clone(),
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
        self.window.as_mut().unwrap().renderer.upload_props(&rs.device, &rs.queue, &self.attached_props);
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
        self.prop_extra_fields = saved.iter().map(|p| p.extra_fields.clone()).collect();
        (!failed.is_empty()).then(|| format!("소품을 불러오지 못해 보이지 않습니다(프로젝트에는 남습니다): {}", failed.join(", ")))
    }

    /// A rig made in the app exists only in memory until it is written out as a GLB.
    #[cfg(test)]
    fn write_rig_glb(&self, path: &Path) -> Result<(), String> {
        let model = self.model.as_ref().ok_or("모델이 없습니다.")?;
        export_glb(path, model, &[]).map_err(|e| e.to_string())
    }

    // Approval cards and the writer must agree on the companion path, including copy collisions.
    fn snapshot_rig(&self, path: &Path, source: &Path, autosave: bool) -> (PathBuf, bool) {
        let mut rig = rig_glb_path(path);
        // A.json and A.animproj.json otherwise resolve to the same companion file.
        if !autosave && same_path(source, &rig) && self.project_path.as_ref().is_some_and(|p| !same_path(p, path)) {
            rig = path.with_added_extension("rig.glb");
        } else if !autosave
            && owned_rig(source)
            && self.project_path.as_ref().is_some_and(|p| same_path(p, path))
            && same_path(source, &path.with_added_extension("rig.glb"))
        {
            rig = source.to_path_buf();
        }
        let bake = self.rig_ui.unsaved;
        let stage = bake || (owned_rig(source) && !same_path(source, &rig));
        (rig,stage)
    }

    fn write_snapshot(&self, path: &Path, mut proj: AnimProject, work: Option<(u64, &str)>) -> Result<AnimProject, String> {
        let source = PathBuf::from(&proj.model_path);
        let (rig, stage) = self.snapshot_rig(path,&source,work.is_some());
        let mut protected: Vec<&Path> = vec![&source, &rig];
        if let Some(open_model) = self.model_path.as_deref() {
            protected.push(open_model);
        }
        if work.is_none() {
            anim_core::project::validate_save_target(path, &proj, &protected).map_err(|e| e.to_string())?;
        } else {
            anim_core::project::validate_no_asset_collision(path, &proj, &protected).map_err(|e| e.to_string())?;
        }
        let bake = self.rig_ui.unsaved;
        if stage {
            proj.model_path = std::path::absolute(&rig).map_err(|e| e.to_string())?.display().to_string();
            if bake {
                proj.bone_edits.clear();
            }
        }
        let commit = || {
            match work {
                Some(w) => save_project_compressed(path, &proj, w),
                None => save_project(path, &proj),
            }
            .map_err(|e| e.to_string())
        };
        if stage {
            save_pair(
                path,
                &rig,
                |tmp| {
                    if bake {
                        use std::io::Write;
                        let model = self.model.as_ref().ok_or("모델이 없습니다.")?;
                        let bytes = anim_core::io::glb_exporter::glb_bytes(model, &[]).map_err(|e| e.to_string())?;
                        tmp.write_all(&bytes).map_err(|e| e.to_string())
                    } else {
                        std::fs::File::open(&source).and_then(|mut f| std::io::copy(&mut f, tmp)).map(drop).map_err(|e| e.to_string())
                    }
                },
                commit,
            )?;
        } else {
            commit()?;
            if work.is_some() && !same_path(&source, &rig) {
                let _ = std::fs::remove_file(rig);
            }
        }
        Ok(proj)
    }

    fn commit_project(&mut self, path: &Path, copy: bool) -> Result<Option<String>, String> {
        let abs_path = anim_core::project::resolve_stored_path(path);
        let proj = self.build_project().ok_or("저장할 모델이 없습니다.")?;
        let proj = self.write_snapshot(&abs_path, proj, None)?;
        let warning = proj.compatibility_warning_for_save();
        if !copy {
            self.model_path = Some(anim_core::project::resolve_stored_path(Path::new(&proj.model_path)));
            self.bone_edits = proj.bone_edits;
            self.rig_ui.unsaved = false;
            self.project_path = Some(abs_path.clone());
            self.project_time = modified(&abs_path);
            self.mark_saved();
            self.remove_own_autosaves();
        }
        Ok(warning)
    }

    fn save_project_to_path(&mut self, save_path: &Path) {
        match self.commit_project(save_path, false) {
            Ok(warning) => {
                self.add_recent(save_path);
                self.status_msg = format!("저장 완료: {}", save_path.display());
                if let Some(w) = warning {
                    self.status_msg.push_str(&format!(" ({w})"));
                }
            }
            Err(e) => self.status_msg = format!("저장 실패: {e}"),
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
                let other = ui.button(t("다른 이름으로 저장", "Save As")).on_hover_text("내 작업을 새 파일로 저장합니다. 다른 곳에서 바꾼 원래 파일도 그대로 남습니다.").clicked();
                let over = ui.button(t("덮어쓰기", "Overwrite")).on_hover_text("내 작업으로 파일을 덮어씁니다. 다른 곳에서 바꾼 내용은 사라집니다.").clicked();
                let cancel = ui.button(t("취소", "Cancel")).on_hover_text("저장하지 않고 창을 닫습니다. 작업은 그대로 남아 있습니다.").clicked();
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

    /// Read the same clip that abandoning a preview would restore, without cancelling
    /// a drag in the editor the user is currently working in.
    fn committed_stacks(&self) -> Vec<&LayerStack> {
        let mut stacks: Vec<_> = self.stacks.iter().collect();
        if let Some(slot) = self.active_stack.and_then(|i| stacks.get_mut(i)) {
            if let Some(action) = &self.timeline_key_action {
                let (TimelineKeyAction::Move { base_stack, .. } | TimelineKeyAction::Scale { base_stack, .. }) = action;
                *slot = base_stack;
            }
            if let Some(base) = &self.gizmo_drag_snapshot {
                *slot = base;
            }
            if let Some((base, ..)) = &self.arc_base {
                *slot = base;
            }
        }
        stacks
    }

    /// Hashes only what a project file stores, so switching clips or moving the camera is not "unsaved work".
    fn content_hash(&self) -> u64 {
        json_hash(&(
            &self.committed_stacks(),
            &self.pose_library,
            &self.physics_ui.colliders,
            self.saved_props(),
            &self.bone_edits,
            &self.model_path,
            self.rig_ui.rev,
            anim_core::joint_limit_overrides(),
            anim_core::anatomical_limit_overrides(),
            &self.main_joint_overrides,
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
            &self.model_path,
            self.rig_ui.rev,
            anim_core::joint_limit_overrides(),
            anim_core::anatomical_limit_overrides(),
            &self.main_joint_overrides,
        ))
    }

    fn mark_saved(&mut self) {
        self.saved_hash = Some(self.content_hash());
        self.checked_key = self.edit_key();
    }

    fn has_unsaved_work(&self) -> bool {
        self.model.is_some() && self.saved_hash != Some(self.content_hash())
    }

    fn new_work_id() -> u64 {
        let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default();
        // Two background rooms can be stashed during the same system clock tick.
        static LAST_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        use std::sync::atomic::Ordering::Relaxed;
        let stamp = now.as_nanos() as u64;
        let previous = LAST_ID.fetch_update(Relaxed, Relaxed, |prev| Some(stamp.max(prev + 1))).unwrap();
        stamp.max(previous + 1)
    }

    fn write_autosave(&mut self, avoid: Option<&Path>) -> Result<(), String> {
        let mut proj = self.build_project().ok_or("저장할 모델 경로가 없습니다.")?;
        // The autosave lives in APPDATA, so a relative model path would no longer resolve.
        if let Ok(abs) = std::path::absolute(&proj.model_path) {
            proj.model_path = abs.display().to_string();
        }
        proj.source_project = self.project_path.as_ref().map(|p| p.display().to_string());
        let id = *self.work_id.get_or_insert_with(Self::new_work_id);
        let slot = if self.room_name == MAIN_ROOM {
            next_autosave_slot(avoid)
        } else {
            let path = rooms::autosave_path(id);
            if Some(path.as_path()) == avoid { return Err("복구할 작업실 파일을 덮어쓸 수 없습니다.".into()); }
            path
        };
        let about = self.project_path.as_ref().or(self.model_path.as_ref());
        let mut about = about.map(|p| p.display().to_string()).unwrap_or_default();
        if self.room_name != MAIN_ROOM {
            about = format!("[{}] {about}", self.room_name);
        }
        self.write_snapshot(&slot, proj, Some((id, &about))).map(drop)
    }

    fn stash_unsaved_work(&mut self, avoid: Option<&Path>) -> bool {
        if self.has_unsaved_work() {
            if let Err(e) = self.write_autosave(avoid) {
                self.status_msg = format!("자동 저장 실패: {e}");
                return false;
            }
        }
        true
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
        if self.stash_unsaved_work(None) {
            self.checked_key = key;
        }
    }

    fn recover_autosave(&mut self, path: &Path, rs: &egui_wgpu::RenderState) {
        if !self.stash_unsaved_work(Some(path)) { return; }
        let source = load_project(path).ok().and_then(|p| p.source_project);
        if self.open_project_file(path, rs) {
            self.work_id = autosave_work(path).map(|(id, _)| self.recovered_work_id(id));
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
                    if ui
                        .button(format!("{}. {name}{latest} 복구", k + 1))
                        .on_hover_text("이 시점에 저절로 저장된 작업을 되살립니다. 되살린 뒤 저장해야 작업 파일에 들어갑니다.")
                        .clicked()
                    {
                        recover = Some(path.clone());
                    }
                }
                ui.add_space(6.0);
                discard = ui
                    .button("모두 버리기")
                    .on_hover_text("저절로 저장된 작업을 모두 지우고 새로 시작합니다. 되돌릴 수 없습니다.")
                    .clicked();
            });
        if let Some(path) = recover {
            if let Some(rs) = rs {
                self.recovery_prompt = false;
                self.recover_autosave(&path, rs);
            }
        } else if discard {
            self.recovery_prompt = false;
            remove_autosaves(autosave_slots().into_iter().chain(rooms::room_autosaves()));
        }
    }

    /// Asked when the window is closed over unsaved work.
    fn draw_close_prompt(&mut self, ctx: &egui::Context) {
        let modal = egui::Modal::new(egui::Id::unique("close_prompt")).show(ctx, |ui| {
            ui.strong(t("저장하지 않은 작업이 있습니다. 저장하고 닫을까요?", "There is unsaved work. Save before closing?"));
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let save = ui.button(t("저장", "Save")).on_hover_text("작업 파일에 저장한 뒤 닫습니다.").clicked();
                let discard = ui
                    .button(t("저장 안 함", "Don't Save"))
                    .on_hover_text("작업 파일은 그대로 두고 닫습니다. 지금 작업은 자동 저장본으로 남아, 다음에 켤 때 되살릴 수 있습니다.")
                    .clicked();
                let cancel = ui.button(t("취소", "Cancel")).on_hover_text("닫지 않고 작업으로 돌아갑니다.").clicked();
                (save, discard, cancel)
            })
            .inner
        });
        let (save, discard, cancel) = modal.inner;
        if save {
            self.quick_save_project();
        }
        // A save that failed or was cancelled in the file dialog leaves the app open.
        self.close_confirmed = (discard && self.stash_unsaved_work(None)) || (save && !self.has_unsaved_work());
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
                        orig_range: (self.work_start,self.work_end),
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

    fn selected_pin_ends(&self) -> Vec<usize> {
        let Some(model) = &self.model else { return Vec::new() };
        let body = read_body(&model.skeleton);
        if self.all_bones_selected {
            return body.limbs.iter().map(|l| l.end()).collect();
        }
        let mut ends: Vec<_> = self.effective_selected_bones().into_iter()
            .filter_map(|bi| body.limb_of(bi).map(|l| l.end())).collect();
        ends.sort_unstable();
        ends.dedup();
        ends
    }

    fn sync_pin_modes(&mut self) {
        if let Some((_, expert, _, _)) = &mut self.simple.expert {
            expert.pinned.clone_from(&self.kinematics.pinned);
        }
    }

    fn toggle_pins(&mut self, ends: &[usize]) {
        if ends.is_empty() {
            self.status_msg = t("고정할 팔이나 다리의 본을 선택하세요.", "Select a bone in an arm or leg to pin.").into();
            return;
        }
        self.stop_playing();
        self.track_side_edits();
        let pins = &mut self.kinematics.pinned;
        let pin = !ends.iter().all(|e| pins.contains(e));
        let label = if pin { t("부위 고정", "Pin limbs") } else { t("부위 고정 해제", "Unpin limbs") };
        self.history.record(label, EditorStep::Pins(pins.clone()));
        for &end in ends {
            if pin { pins.insert(end); } else { pins.remove(&end); }
        }
        self.sync_pin_modes();
        self.status_msg = format!("{label} ({})", ends.len());
    }

    fn pin_tip(&self) -> String {
        let mut tip = t("다른 본을 끌 때 손발을 제자리에 둡니다. 단축키는 선택한 팔다리에 함께 적용합니다.",
            "Keep hands and feet in place while dragging other bones. The shortcut toggles all selected limbs.").to_owned();
        if !self.prefs.shortcuts.chords(Action::TogglePinSelected).is_empty() {
            tip.push_str(&format!(" ({})", self.prefs.shortcuts.text(Action::TogglePinSelected)));
        }
        tip
    }

    fn try_edit_layers_checked(
        &mut self,
        idx: usize,
        label: &str,
        mutate: impl FnOnce(&mut LayerStack) -> bool,
    ) -> bool {
        let before = self.stacks[idx].clone();
        let mut candidate = before.clone();
        if !mutate(&mut candidate) {
            return false;
        }
        let touched_managed = before.layers.len() != candidate.layers.len()
            && before
                .layers
                .iter()
                .any(anim_core::motion_quality::is_managed_quality_layer)
            || before.layers.iter().zip(candidate.layers.iter()).any(|(b, c)| {
                (anim_core::motion_quality::is_managed_quality_layer(b)
                    || anim_core::motion_quality::is_managed_quality_layer(c))
                    && b != c
            });
        let skel = self.model.as_ref().map(|m| m.skeleton.clone());
        match anim_core::motion_quality::sync_affected_quality_layers(
            skel.as_ref(),
            &before,
            &mut candidate,
            &self.attached_props,
            &self.physics_ui.colliders,
            self.kinematics.apply_limits,
            Some(idx),
        ) {
            Ok(replayed) => {
                self.stacks[idx] = candidate;
                if touched_managed || replayed {
                    self.record_quality_clip(label, before);
                } else {
                    self.record_clip(label, before);
                }
                true
            }
            Err(e) => {
                self.status_msg = format!(
                    "{}: {}",
                    t("보정 레이어 변경 차단", "Layer change blocked"),
                    localize_quality_text(&e)
                );
                false
            }
        }
    }

    fn apply_layer_isolation(&mut self, idx: usize, op: anim_core::layer::Isolation) -> bool {
        let skel = self.model.as_ref().map(|m| m.skeleton.clone());
        let before = self.stacks[idx].clone();
        match anim_core::motion_quality::isolate_layers_checked(
            skel.as_ref(),
            &before,
            &self.attached_props,
            &self.physics_ui.colliders,
            self.kinematics.apply_limits,
            Some(idx),
            op,
        ) {
            Ok(Some((candidate, replayed))) => {
                self.stacks[idx] = candidate;
                let label = t("레이어 단독 보기·우회·복원", "Change layer visibility");
                if replayed {
                    self.record_quality_clip(label, before);
                } else {
                    self.record_visibility(label, before);
                }
                true
            }
            Ok(None) => false,
            Err(e) => {
                self.status_msg = format!(
                    "{}: {}",
                    t("보정 레이어 복원 차단", "Layer restore blocked"),
                    localize_quality_text(&e)
                );
                false
            }
        }
    }

    fn toggle_isolation(&mut self, action: Action) {
        use anim_core::layer::Isolation;
        // The timeline rebuilds its preview from the original stack each frame.
        // Recording the preview here would leave an orphaned undo step.
        if self.timeline_key_action.is_some() { return; }
        let Some(idx) = self.active_stack.filter(|&i| i < self.stacks.len()) else { return };
        let constraints = action == Action::ToggleConstraintsBypass;
        let solo = if action == Action::ToggleLayerSolo {
            let Some(i) = self.stacks[idx].active_layer else {
                self.status_msg = t("먼저 바탕 위의 레이어를 고르세요.", "Select a layer above the base first.").into();
                return;
            };
            Some(i)
        } else { None };
        let restore = if constraints {
            self.stacks[idx].constraints.iter().all(|c| c.enabled_before_isolation.is_some() && !c.enabled)
        } else {
            self.stacks[idx].layers.iter().enumerate().all(|(i, l)| l.enabled_before_isolation.is_some() && l.enabled == (solo == Some(i)))
        };
        let op = if restore { Isolation::Restore } else { solo.map_or(Isolation::Bypass, Isolation::Solo) };
        if constraints {
            let before = self.stacks[idx].clone();
            if self.stacks[idx].isolate(true, op) {
                self.record_visibility(t("제약 우회·복원", "Change constraint visibility"), before);
                self.sync_working_pose();
            }
        } else if self.apply_layer_isolation(idx, op) {
            self.sync_working_pose();
        }
    }

    fn toggle_gizmo_space(&mut self) {
        let next = match self.gizmo.active_space() {
            GizmoSpace::Local => GizmoSpace::World,
            GizmoSpace::World => GizmoSpace::Local,
        };
        self.set_gizmo_space(Some(self.gizmo.mode), next);
    }

    fn run_action(&mut self, action: Action, ctx: &egui::Context) {
        use std::f32::consts::{FRAC_PI_2, PI};
        match action {
            Action::ToggleAgentChat => {
                if self.shown(Feature::AgentChat){
                    self.prefs.chat_open = !self.prefs.chat_open;
                    self.persist_ui_prefs();
                }
            }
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
                if self.arc_drag_key.is_some() {
                    self.finish_arc(true);
                    return;
                }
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
            Action::TogglePinSelected => self.toggle_pins(&self.selected_pin_ends()),
            Action::ToggleSymmetry => self.symmetry = !self.symmetry,
            Action::ToggleGizmoSpace => self.toggle_gizmo_space(),
            Action::ToggleGizmoSnap => {
                let mut s = self.prefs.gizmo_settings;
                s.set_all_snaps(!(s.rotate.enabled && s.translate.enabled && s.scale.enabled));
                self.save_gizmo_settings(s, self.prefs.room_gizmo_sizes.get(&self.room_name).copied());
            }
            Action::ToggleJointLimits => self.kinematics.apply_limits = !self.kinematics.apply_limits,
            Action::ToggleFullBodyPull => self.kinematics.full_body_pull = !self.kinematics.full_body_pull,
            Action::ToggleAutoKey => self.auto_key = !self.auto_key,
            Action::ResetPoseAll => self.reset_transform_channels(true, true, true, true),
            Action::TogglePingPong => self.ping_pong = !self.ping_pong,
            Action::ToggleLoop => self.looping = !self.looping,
            Action::ToggleWorkRange => self.use_work_range = !self.use_work_range,
            Action::ToggleLayerSolo | Action::ToggleLayersBypass | Action::ToggleConstraintsBypass => self.toggle_isolation(action),
            Action::ToggleMesh => self.render_opts.show_mesh = !self.render_opts.show_mesh,
            Action::ToggleBones => self.render_opts.show_bones = !self.render_opts.show_bones,
            Action::ToggleControls => {
                if self.can_toggle_controls() {
                    self.show_controls = !self.show_controls;
                }
            }
            Action::ToggleCom => self.show_com = !self.show_com,
            Action::ToggleGhosts => {
                self.show_ghosts = !self.show_ghosts;
                self.save_view_defaults();
            }
            Action::ToggleRoomSync => {
                self.prefs.sync_room_view = !self.prefs.sync_room_view;
                self.persist_ui_prefs();
            }
            Action::NextRoom | Action::PrevRoom => self.cycle_room(action == Action::NextRoom),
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
                if self.bottom_tab == BottomTab::GraphEditor { return; }
                if !self.delete_selected_keys() {
                    self.delete_keys_at_current_time(action == Action::DeleteKeysAll || self.all_bones_selected);
                }
            }
            Action::PlayPause | Action::PlayReverse => {
                if self.playing && (action == Action::PlayPause || self.reverse) {
                    self.stop_playing();
                } else if self.active_stack.is_some() {
                    if action == Action::PlayReverse { self.reverse = true; }
                    self.playing = true;
                    let (start, end) = self.tool_range();
                    self.play_time = self.play_time.clamp(start, end);
                    if self.reverse && self.play_time <= start {
                        self.play_time = end;
                    } else if !self.reverse && self.play_time >= end {
                        self.play_time = start;
                    }
                    self.sync_working_pose();
                }
            }
            Action::PrevKey | Action::NextKey => self.jump_to_key(action == Action::NextKey),
            Action::PrevMarker | Action::NextMarker => self.jump_to_marker(action == Action::NextMarker),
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
        is_feature_shown(self.ui_mode, &self.prefs.hidden_features, f)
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
        self.current_stack().map_or(60.0, |s| f64::from(s.fps().max(1.0)))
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
            .on_hover_text(format!("고른 본을 화면의 고리 손잡이로 돌립니다(단축키: {}). 팔을 들거나 고개를 돌릴 때 씁니다.", self.prefs.shortcuts.text(Action::Rotate)));
        ui.selectable_value(&mut self.gizmo.mode, GizmoMode::Translate, format!("{} ({})", t("이동", "Move"), self.prefs.shortcuts.text(Action::Move)))
            .on_hover_text(format!("고른 본을 화면의 화살표 손잡이로 옮깁니다(단축키: {}). 손발이나 몸 전체 자리를 옮길 때 씁니다.", self.prefs.shortcuts.text(Action::Move)));
        ui.selectable_value(&mut self.gizmo.mode, GizmoMode::Scale, format!("{} ({})", t("크기", "Scale"), self.prefs.shortcuts.text(Action::Scale)))
            .on_hover_text(format!("고른 본을 화면의 손잡이로 키우거나 줄입니다(단축키: {}). 눌리고 늘어나는 과장 표현에 씁니다.", self.prefs.shortcuts.text(Action::Scale)));
        let free = self.kinematics.free_move;
        let parts = self.body_parts();
        let all_fk = !free && self.kinematics.all_in(&parts, KinematicMode::Fk);
        let all_ik = !free && self.kinematics.all_in(&parts, KinematicMode::Ik);
        // Clicking the lit FK or IK again turns both off: Move(G) then drags the bone itself.
        const OFF_TIP: &str = "켜져 있을 때 다시 누르면 FK·IK가 모두 꺼집니다. 그때 이동(G)으로 끌면 본 자체가 그 위치로 옮겨집니다(관절이 떨어질 수 있어 얼굴 본, 무기 본, 늘어나는 표현에만 씁니다).";
        if ui
            .selectable_label(all_fk, "FK")
            .on_hover_text(format!("온몸을 관절마다 직접 돌리는 방식으로 바꿉니다. 끌어도 관절이 빠지지 않고 부모 관절을 축으로 휘두릅니다. 자세를 하나하나 잡을 때 씁니다.\n{OFF_TIP}"))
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
                "온몸을 손발 끝을 끌어 움직이는 방식으로 바꿉니다(단축키: {}, 고른 부위만: {}). 손을 끌면 팔꿈치와 어깨가 알아서 따라옵니다. 손발을 정확한 자리에 놓을 때 씁니다.\n{OFF_TIP}",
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
                .on_hover_text(format!("지금은 부위마다 끄는 방식(IK)과 돌리는 방식(FK)이 섞여 있습니다. 누르면 고른 본이 속한 부위만 방식을 바꿉니다({}). 다리는 끌고 팔은 돌리고 싶을 때 씁니다.", self.prefs.shortcuts.text(Action::ToggleIkPart)))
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
            .on_hover_text("손을 멀리 끌면 팔, 어깨, 허리, 골반 순서로 몸 전체가 따라옵니다. 멀리 있는 물건을 잡으려고 몸을 뻗는 자세에 씁니다.")
            .clicked()
        {
            self.kinematics.full_body_pull = !self.kinematics.full_body_pull;
        }
        ui.toggle_value(&mut self.symmetry, t("좌우 대칭", "Symmetry")).on_hover_text(
            "켜 두면 본을 움직이거나 돌릴 때 반대쪽 본이 거울처럼 함께 움직입니다. \
             반대쪽 짝이 없는 본(척추, 머리)은 그 본만 움직이고, 고정한 손발은 따라오지 않습니다.",
        );
        self.draw_gizmo_spaces(ui);
    }

    fn set_gizmo_space(&mut self, mode: Option<GizmoMode>, space: GizmoSpace) {
        for tool in [GizmoMode::Rotate, GizmoMode::Translate, GizmoMode::Scale] {
            if mode.is_none_or(|m| m == tool) {
                self.gizmo.set_space_for(tool, space);
            }
        }
        self.prefs.gizmo_spaces = self.gizmo.spaces;
        self.persist_ui_prefs();
    }

    fn draw_gizmo_spaces(&mut self, ui: &mut egui::Ui) {
        let tool_name = |mode| match mode {
            GizmoMode::Rotate => t("회전", "Rotate"),
            GizmoMode::Translate => t("이동", "Move"),
            GizmoMode::Scale => t("크기", "Scale"),
        };
        let space_name = |space| match space {
            GizmoSpace::Local => t("본 축", "Local"),
            GizmoSpace::World => t("월드 축", "World"),
        };
        let space = self.gizmo.active_space();
        let label = format!("{}: {}", tool_name(self.gizmo.mode), space_name(space));
        if ui.button(label).on_hover_text(t(
            "현재 도구의 축만 바꿉니다. 본의 방향을 따르려면 본 축을, 본이 기울어져도 손잡이 방향을 고정하려면 월드 축을 쓰세요.",
            "Switch axes for this tool only. Local follows the bone. World keeps the handles aligned with the scene.",
        )).clicked() {
            self.toggle_gizmo_space();
        }
        sticky_menu(ui, t("축 ▼", "Axes ▼"), |ui| {
            ui.horizontal(|ui| {
                for (space, label, hint) in [
                    (GizmoSpace::Local, t("전체: 본 축", "All: Local"), t(
                        "회전·이동·크기 손잡이를 모두 본이 향한 방향에 맞춥니다.",
                        "Align all three tools with the selected bone.")),
                    (GizmoSpace::World, t("전체: 월드 축", "All: World"), t(
                        "회전·이동·크기 손잡이를 모두 장면의 X·Y·Z축에 맞춥니다.",
                        "Align all three tools with the scene's X, Y and Z axes.")),
                ] {
                    if ui.button(label).on_hover_text(hint).clicked() {
                        self.set_gizmo_space(None, space);
                    }
                }
            });
            ui.separator();
            egui::Grid::new("gizmo_spaces").show(ui, |ui| {
                for mode in [GizmoMode::Rotate, GizmoMode::Translate, GizmoMode::Scale] {
                    ui.label(tool_name(mode));
                    for (space, hint) in [
                        (GizmoSpace::Local, t("이 도구의 손잡이가 본과 함께 돌아갑니다.", "Make this tool follow the bone's orientation.")),
                        (GizmoSpace::World, t("본이 돌아가도 이 도구의 손잡이는 장면의 축을 따릅니다.", "Keep this tool aligned with the scene as the bone turns.")),
                    ] {
                        if ui.selectable_label(self.gizmo.space_for(mode) == space, space_name(space))
                            .on_hover_text(hint).clicked()
                        {
                            self.set_gizmo_space(Some(mode), space);
                        }
                    }
                    ui.end_row();
                }
            });
        }).on_hover_text(t(
            "세 도구의 축을 한꺼번에 맞추거나 도구마다 따로 정합니다. 다음에 앱을 열어도 유지됩니다.",
            "Set axes for all tools or each tool separately. Your choices are saved for the next session.",
        ));
        sticky_menu(ui, t("스냅·크기 ▼", "Snap & Size ▼"), |ui| {
            self.draw_gizmo_settings(ui);
        }).on_hover_text(t(
            "손잡이 크기와 일정한 간격으로 움직이는 스냅을 설정합니다. 끄는 동안 Shift로 세밀하게 움직이거나 Ctrl로 스냅을 잠시 바꿀 수 있습니다.",
            "Set handle size and snap intervals. Hold Shift for fine control or Ctrl to toggle snapping while dragging.",
        ));
    }

    fn draw_gizmo_settings(&mut self, ui: &mut egui::Ui) {
        let mut settings = self.prefs.gizmo_settings;
        let mut room_size = self.prefs.room_gizmo_sizes.get(&self.room_name).copied();
        ui.strong(t("스냅 간격", "Snap intervals"));
        ui.horizontal(|ui| {
            if ui.button(t("전체 켜기", "Enable all")).on_hover_text(t(
                "세 도구에서 마지막으로 고른 간격을 다시 사용합니다. 처음에는 15°, 5 cm, 0.1입니다.",
                "Use each tool's last interval. The initial steps are 15°, 5 cm and 0.1.",
            )).clicked() {
                settings.set_all_snaps(true);
            }
            if ui.button(t("전체 끄기", "Disable all")).on_hover_text(t(
                "고른 간격은 기억하고 세 도구를 모두 자유롭게 움직입니다.",
                "Turn off snapping for all three tools and keep their intervals.",
            )).clicked() {
                settings.set_all_snaps(false);
            }
        });
        egui::Grid::new("gizmo_snap_steps").show(ui, |ui| {
            for (mode, name, unit, snap) in [
                (GizmoMode::Rotate, t("회전", "Rotate"), "°", &mut settings.rotate),
                (GizmoMode::Translate, t("이동", "Move"), " cm", &mut settings.translate),
                (GizmoMode::Scale, t("크기", "Scale"), "", &mut settings.scale),
            ] {
                ui.label(name);
                if ui.selectable_label(!snap.enabled, t("끄기", "Off")).on_hover_text(t(
                    "이 도구만 간격에 맞추지 않고 자유롭게 움직입니다.",
                    "Move freely with this tool while keeping its last snap interval.",
                )).clicked() {
                    snap.enabled = false;
                }
                let tip = match mode {
                    GizmoMode::Rotate => t("고리를 끌면 선택한 각도씩 돌아갑니다.", "Turn the ring in steps of this angle."),
                    GizmoMode::Translate => t("화살표를 끌면 선택한 거리씩 움직입니다.", "Move the arrow in steps of this distance."),
                    GizmoMode::Scale => t("처음 크기를 1로 보고 선택한 간격만큼 배율을 바꿉니다.", "Change the scale factor in steps from 1 at the start of the drag."),
                };
                for (preset, value) in [SnapPreset::Small, SnapPreset::Medium, SnapPreset::Large]
                    .into_iter().zip(mode.snap_values())
                {
                    if ui.selectable_label(snap.enabled && snap.preset == preset, format!("{value}{unit}"))
                        .on_hover_text(tip).clicked()
                    {
                        snap.enabled = true;
                        snap.preset = preset;
                    }
                }
                ui.end_row();
            }
        });
        ui.label(t("Ctrl로 스냅을 잠시 반대로 바꿉니다.", "Hold Ctrl to invert snapping."));
        ui.label(t("Shift로 스냅 없이 세밀하게 움직입니다.", "Hold Shift for fine movement without snapping."));
        ui.separator();
        ui.strong(t("세밀 조작과 손잡이 크기", "Fine control and handle size"));
        egui::Grid::new("gizmo_multipliers").show(ui, |ui| {
            grid_slider(ui, t("Shift 속도", "Shift speed"), &mut settings.fine_mul, 0.05..=0.95,
                egui::SliderClamping::Edits, Some(2), false, "×", t(
                    "모든 작업실에서 Shift를 누르고 끌 때의 속도입니다. 0.20이면 평소의 5분의 1만큼 움직입니다.",
                    "Set fine control speed in all rooms. At 0.20, holding Shift moves one fifth as far.",
                ));
            grid_slider(ui, t("전역 크기", "Global size"), &mut settings.gizmo_scale_mul, 0.5..=2.0,
                egui::SliderClamping::Edits, Some(2), false, "×", t(
                    "크기를 따로 정하지 않은 작업실의 손잡이를 키우거나 줄입니다. 본의 크기는 그대로입니다.",
                    "Resize the handles in rooms without an override. Bone size stays the same.",
                ));
            let mut size = room_size.unwrap_or(settings.gizmo_scale_mul);
            if grid_slider(ui, t("이 작업실", "This room"), &mut size, 0.5..=2.0,
                egui::SliderClamping::Edits, Some(2), false, "×", t(
                    "이 값을 바꾸면 현재 작업실 이름에만 손잡이 크기를 따로 저장합니다.",
                    "Change this value to save a separate handle size for this room name.",
                )).changed()
            {
                room_size = Some(size);
            }
        });
        if ui.add_enabled(room_size.is_some(), egui::Button::new(t("전역 크기로 되돌리기", "Use global size")))
            .on_hover_text(t("이 작업실의 크기 설정을 지우고 전역 크기를 따릅니다.", "Clear this room's override and follow the global size."))
            .on_disabled_hover_text(t("이미 전역 크기를 사용합니다.", "This room already uses the global size.")).clicked()
        {
            room_size = None;
        }
        if settings != self.prefs.gizmo_settings || room_size != self.prefs.room_gizmo_sizes.get(&self.room_name).copied() {
            self.save_gizmo_settings(settings, room_size);
        }
    }

    fn save_gizmo_settings(&mut self, settings: GizmoSettings, room_size: Option<f32>) {
        self.prefs.gizmo_settings = settings;
        if let Some(size) = room_size {
            self.prefs.room_gizmo_sizes.insert(self.room_name.clone(), size);
        } else {
            self.prefs.room_gizmo_sizes.remove(&self.room_name);
        }
        self.gizmo.settings = self.prefs.gizmo_for_room(&self.room_name);
        self.persist_ui_prefs();
    }

    fn can_toggle_controls(&self) -> bool {
        // The visible gizmo must receive the release/cancel event to finish the edit.
        !self.gizmo.is_dragging() && self.gizmo_drag_snapshot.is_none() && self.prop_drag.is_none()
    }

    fn draw_display_toggles(&mut self, ui: &mut egui::Ui) {
        ui.checkbox(&mut self.render_opts.show_mesh, t("메시", "Mesh"))
            .on_hover_text("캐릭터의 겉모습(살과 옷)을 보이거나 숨깁니다. 뼈만 보며 자세를 잡을 때 끕니다.");
        ui.checkbox(&mut self.render_opts.show_bones, t("본", "Bones"))
            .on_hover_text("몸 안의 뼈대 선을 몸 위에 비쳐 보이게 합니다. 뼈가 어디 있는지 보면서 고칠 때 켭니다.");
        ui.add_enabled(self.can_toggle_controls(), egui::Checkbox::new(&mut self.show_controls, t("조작점", "Controls")))
            .on_hover_text(t("관절을 고르는 점과 돌리고 옮기는 손잡이를 보이거나 숨깁니다.", "Show or hide joint markers and transform handles."))
            .on_disabled_hover_text(t("손잡이를 놓거나 Esc로 취소한 뒤 조작점을 숨길 수 있습니다.", "Release the handle or press Esc before hiding controls."));
        ui.checkbox(&mut self.show_com, t("무게중심", "CoM"))
            .on_hover_text("몸의 무게가 모인 점과 딛고 선 발을 보여 줍니다. 초록이면 넘어지지 않는 자세, 빨강이면 쓰러질 자세입니다. 균형을 확인할 때 켭니다.");
        let old_display = (self.show_ghosts, self.render_opts.show_grid);
        ui.checkbox(&mut self.show_ghosts, t("잔상", "Ghost"))
            .on_hover_text("앞뒤 프레임의 자세를 흐린 모습으로 겹쳐 보여 줍니다. 움직임이 고르게 이어지는지 볼 때 켭니다.");
        if ui
            .small_button(t("잔상 설정", "Ghost Settings"))
            .on_hover_text("흐린 모습을 몇 개, 몇 프레임 간격으로, 어떤 색과 진하기로 보일지 정하는 창을 엽니다.")
            .clicked()
        {
            self.show_ghost_settings = !self.show_ghost_settings;
        }
        ui.checkbox(&mut self.show_trail, t("궤적", "Trail"))
            .on_hover_text("고른 본이 동작 내내 지나가는 길을 선으로 그립니다. 손이나 무기가 그리는 호를 다듬을 때 켭니다.");
        ui.checkbox(&mut self.render_opts.show_grid, t("바닥 격자", "Grid"))
            .on_hover_text("바닥의 격자무늬와 가운데 기준선을 보이거나 숨깁니다. 캐릭터가 얼마나 움직였는지 볼 때 씁니다.");
        if old_display != (self.show_ghosts, self.render_opts.show_grid) {
            self.save_view_defaults();
        }
        ui.checkbox(&mut self.render_opts.show_floor_shadow, t("그림자", "Shadow"))
            .on_hover_text("캐릭터 바로 아래 바닥에 그림자를 그립니다. 발이 땅에 닿았는지, 얼마나 떠 있는지 볼 때 켭니다.");
        ui.checkbox(&mut self.render_opts.silhouette, t("실루엣", "Silhouette"))
            .on_hover_text("밝은 배경에 캐릭터를 까맣게 칠해 윤곽만 보여 줍니다. 자세가 한눈에 잘 읽히는지 확인할 때 씁니다.");
        sticky_menu(ui, t("보기 설정 ▼", "View Options ▼"), |ui| {
            ui.strong(t("화면 표현", "Shading"));
            ui.horizontal(|ui| {
                for (mode, lbl, tip) in [
                    (ShadingMode::Pbr, t("사실적 (PBR)", "PBR"), "원래 재질과 조명 느낌 그대로 보여 줍니다."),
                    (ShadingMode::MatCap, t("조각 (MatCap)", "MatCap"), "표면 굴곡이 잘 보이는 조각 재질로 보여 줍니다."),
                    (ShadingMode::Clay, t("점토", "Clay"), "색을 빼고 형태만 깔끔한 점토처럼 보여 줍니다."),
                ] {
                    ui.selectable_value(&mut self.render_opts.shading_mode, mode, lbl)
                        .on_hover_text(tip);
                }
            });
            ui.separator();
            ui.checkbox(&mut self.render_opts.show_wireframe, t("와이어 선 보기", "Wireframe"))
                .on_hover_text("캐릭터 표면의 삼각형 격자 선을 겹쳐 보여 줍니다.");
            ui.checkbox(&mut self.render_opts.use_dqs, t("관절 찌그러짐 막기 (DQS)", "Preserve Volume (DQS)"))
                .on_hover_text("관절을 비틀 때 두께를 유지해 보여 줍니다. 팔 비틀림 나누기도 켜면 FBX 저장 시 기존 보조 본의 굵기를 조절해 화면에 가깝게 만듭니다.");
            ui.checkbox(&mut self.auto_twist, t("팔 비틀림 나누기 (트위스트)", "Auto Twist"))
                .on_hover_text("손목이나 어깨를 돌릴 때 팔뚝 보조 본에 비틀림을 자연스럽게 나누어 줍니다. 보조 본에 직접 찍은 키가 있으면 그 키대로 보여 줍니다. 회전을 파일에 저장하며 DQS도 켜면 FBX에 두께 보정을 함께 저장합니다.");
            if ui
                .checkbox(&mut self.prefs.show_aux_bones, t("보조 본 점 모두 보기", "Show Auxiliary Bones"))
                .on_hover_text("손가락, 옷자락, 비틀림을 나누는 본의 점도 모두 보여 줍니다.")
                .changed()
            {
                self.persist_ui_prefs();
            }
        })
        .on_hover_text("화면 표현(PBR·조각·점토), 와이어, 관절 찌그러짐 막기(DQS), 팔 비틀림 나누기, 보조 본 표시를 바꿉니다.");
        if self.shown(Feature::StageTools) {
            self.stage_tools.draw_viewport_bar_toggles(ui);
        }
        if self.basic() || self.shown(Feature::PhysicsTab) {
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
                .add(egui::Slider::new(&mut self.fly_speed, 0.3..=20.0).clamping(egui::SliderClamping::Edits).text(t("비행 속도 (m/s)", "Fly speed (m/s)")))
                .on_hover_text("오른쪽 버튼을 누른 채 WASD·QE로 카메라를 날아다닐 때의 빠르기(초당 m)입니다.")
                .on_disabled_hover_text("카메라 조작을 Unreal 방식으로 고르면 날아다니는 빠르기를 바꿀 수 있습니다.")
                .changed();
        });
        changed
    }

    fn draw_view_buttons(&mut self, ui: &mut egui::Ui) {
        let has_model = self.model.is_some();
        if ui
            .small_button(t("앞", "Front"))
            .on_hover_text(format!("캐릭터를 앞에서 봅니다(단축키: {}, 뒤에서: {}).", self.prefs.shortcuts.text(Action::ViewFront), self.prefs.shortcuts.text(Action::ViewBack)))
            .clicked()
        {
            self.camera.set_view_preset(0.0, 0.0);
        }
        if ui
            .small_button(t("옆", "Side"))
            .on_hover_text(format!("캐릭터를 옆에서 봅니다(단축키: {}, 반대쪽: {}). 팔다리가 앞뒤로 얼마나 나가는지 볼 때 씁니다.", self.prefs.shortcuts.text(Action::ViewSide), self.prefs.shortcuts.text(Action::ViewSideOpposite)))
            .clicked()
        {
            self.camera.set_view_preset(std::f32::consts::FRAC_PI_2, 0.0);
        }
        if ui
            .small_button(t("위", "Top"))
            .on_hover_text(format!("캐릭터를 위에서 내려다봅니다(단축키: {}, 아래에서: {}). 발 위치와 도는 방향을 볼 때 씁니다.", self.prefs.shortcuts.text(Action::ViewTop), self.prefs.shortcuts.text(Action::ViewBottom)))
            .clicked()
        {
            self.camera.set_view_preset(0.0, 1.44);
        }

        if ui
            .add_enabled(has_model, egui::Button::new(format!("{} ({})", t("전체 보기", "Frame All"), self.prefs.shortcuts.text(Action::FrameAll))))
            .on_hover_text(format!("캐릭터 전체가 화면에 꽉 차게 카메라를 옮깁니다(단축키: {}). 캐릭터를 놓쳤을 때 씁니다.", self.prefs.shortcuts.text(Action::FrameAll)))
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
            .on_hover_text(format!("고른 본이 화면 가운데 오게 카메라를 옮깁니다(단축키: {}). 손가락처럼 작은 곳을 가까이 볼 때 씁니다.", self.prefs.shortcuts.text(Action::FocusBone)))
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
                    .on_hover_text("저장해 둔 작업 파일(.animproj.json)을 엽니다. 하던 작업을 이어서 할 때 씁니다.")
                    .clicked()
                {
                    ui.close();
                    self.open_project_dialog(rs);
                }
                ui.menu_button(t("최근 파일", "Open Recent"), |ui| self.recent_files_menu(ui, rs))
                    .response
                    .on_hover_text("최근에 연 작업 파일과 모델을 목록에서 골라 바로 엽니다.");
                ui.menu_button(t("자동 저장본", "Autosaves"), |ui| self.autosaves_menu(ui, rs))
                    .response
                    .on_hover_text("앱이 저절로 저장해 둔 작업 중에서 시점을 골라 되살립니다. 저장하지 못하고 꺼졌을 때 씁니다.");
                ui.separator();
                if ui
                    .add_enabled(has_model, egui::Button::new(t("저장", "Save")).shortcut_text(self.prefs.shortcuts.text(Action::Save)))
                    .on_hover_text("지금 작업을 작업 파일(.animproj.json)에 저장합니다. 모델, 동작, 레이어, 표시가 모두 들어갑니다.")
                    .on_disabled_hover_text("먼저 모델을 불러오세요.")
                    .clicked()
                {
                    ui.close();
                    self.quick_save_project();
                }
                if ui
                    .add_enabled(has_model, egui::Button::new(t("다른 이름으로 저장...", "Save As...")).shortcut_text(self.prefs.shortcuts.text(Action::SaveAs)))
                    .on_hover_text("지금 작업을 새 이름이나 다른 폴더의 작업 파일로 저장합니다. 원래 파일은 그대로 남깁니다.")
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
                        .on_hover_text("다른 파일의 동작을 불러와 지금 캐릭터의 동작 목록에 더합니다. 뼈 이름이 같은 파일에서 가져올 때 씁니다.")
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
                    })
                    .response
                    .on_hover_text("뼈 이름이나 몸 크기가 다른 캐릭터의 동작을 지금 캐릭터에 맞춰 옮겨 옵니다. 다른 곳에서 받은 동작을 쓰고 싶을 때 씁니다.");
                })
                .response
                .on_hover_text("캐릭터 모델이나 동작 파일(FBX·GLB)을 불러옵니다. 파일에 든 표정과 표정 키도 함께 들어옵니다.");
                ui.menu_button(t("내보내기", "Export"), |ui| {
                    let has_clip = has_model && self.active_stack.is_some();
                    let busy = self.async_export_rx.is_some();
                    let mut pick = None;
                    self.export_status_line(ui);
                    if ui
                        .add_enabled(has_model && !busy, egui::Button::new("GLB..."))
                        .on_hover_text("캐릭터 모델과 모든 동작, 표정을 GLB 파일 하나로 저장합니다. 레이어와 보정은 결과대로 합쳐져 들어갑니다.")
                        .on_disabled_hover_text(if busy { "다른 내보내기가 진행 중입니다." } else { "먼저 모델을 불러오세요." })
                        .clicked()
                    {
                        pick = Some(None);
                    }
                    if ui
                        .add_enabled(has_model && !busy, egui::Button::new(t("GLB (애니메이션 전용)...", "GLB (Anim-Only)...")))
                        .on_hover_text("겉모습과 그림은 빼고 뼈대와 동작만 가벼운 GLB 파일로 저장합니다. 게임에 동작만 더 넣을 때 씁니다. 표정 키가 있으면 표정이 움직이는 얼굴 부분만 남겨 표정도 함께 들어갑니다.")
                        .on_disabled_hover_text(if busy { "다른 내보내기가 진행 중입니다." } else { "먼저 모델을 불러오세요." })
                        .clicked()
                    {
                        ui.close();
                        self.export_anim_only_glb_dialog();
                    }
                    if ui
                        .add_enabled(has_model && !busy, egui::Button::new("FBX (Unreal)..."))
                        .on_hover_text("언리얼 엔진에 맞춘 FBX 파일로 저장합니다. 모델과 모든 동작, 표정이 들어갑니다. Blender 같은 다른 프로그램이 없어도 되고, 저장하는 동안에도 계속 작업할 수 있습니다.")
                        .on_disabled_hover_text(if busy { "다른 내보내기가 진행 중입니다." } else { "먼저 모델을 불러오세요." })
                        .clicked()
                    {
                        pick = Some(Some(FbxPreset::Unreal));
                    }
                    if ui
                        .add_enabled(has_model && !busy, egui::Button::new("FBX (Unity)..."))
                        .on_hover_text("유니티에 맞춘 FBX 파일로 저장합니다. 모델과 모든 동작, 표정이 들어갑니다. Blender 같은 다른 프로그램이 없어도 되고, 저장하는 동안에도 계속 작업할 수 있습니다.")
                        .on_disabled_hover_text(if busy { "다른 내보내기가 진행 중입니다." } else { "먼저 모델을 불러오세요." })
                        .clicked()
                    {
                        pick = Some(Some(FbxPreset::Unity));
                    }
                    if ui
                        .add_enabled(has_clip && !busy, egui::Button::new("BVH (Mocap)..."))
                        .on_hover_text("지금 동작을 BVH 파일로 저장합니다. 모션 캡처 프로그램이나 다른 3D 프로그램에서 열 때 씁니다.")
                        .on_disabled_hover_text(if busy { "다른 내보내기가 진행 중입니다." } else { "먼저 모델과 클립을 여세요." })
                        .clicked()
                    {
                        ui.close();
                        self.export_bvh_dialog();
                    }
                    if ui
                        .add_enabled(has_clip && !busy, egui::Button::new("USDA (OpenUSD)..."))
                        .on_hover_text("지금 동작을 USD 파일(.usda)로 저장합니다. USD를 읽는 영상·3D 프로그램으로 넘길 때 씁니다.")
                        .on_disabled_hover_text(if busy { "다른 내보내기가 진행 중입니다." } else { "먼저 모델과 클립을 여세요." })
                        .clicked()
                    {
                        ui.close();
                        self.export_usda_dialog();
                    }
                    if ui
                        .add_enabled(has_model && !self.stacks.is_empty(), egui::Button::new(t("엔진용 표시 목록 JSON (UE/Unity)...", "Engine Notifies JSON...")))
                        .on_hover_text("타임라인에 찍은 표시와 구간 표시를 언리얼·유니티가 읽는 JSON 파일로 저장합니다. 발소리나 타격 판정 시점을 게임에 넘길 때 씁니다.")
                        .on_disabled_hover_text("먼저 모델과 하나 이상의 클립을 여세요.")
                        .clicked()
                    {
                        ui.close();
                        self.export_notifies_dialog();
                    }
                    if ui
                        .add_enabled(has_model, egui::Button::new(t("한 파일로 묶어 저장 (.animpack)...", "Save Portable .animpack...")))
                        .on_hover_text("캐릭터와 모든 동작, 레이어, 표시, 따라가기 규칙을 파일 하나(.animpack)로 묶어 저장합니다. 다른 컴퓨터나 다른 사람에게 작업을 통째로 넘길 때 씁니다.")
                        .on_disabled_hover_text("먼저 모델을 불러오세요.")
                        .clicked()
                    {
                        ui.close();
                        self.save_animpack_dialog();
                    }
                    if ui
                        .button(t("묶은 파일 열기 (.animpack)...", "Open Portable .animpack..."))
                        .on_hover_text("한 파일로 묶어 둔 작업(.animpack)을 엽니다. 받은 작업을 그대로 이어서 할 때 씁니다.")
                        .clicked()
                    {
                        ui.close();
                        self.open_animpack_dialog(rs);
                    }
                    ui.separator();
                    ui.menu_button(t("게임 엔진에 실시간 보내기 (UDP)", "Engine Live Link (UDP)"), |ui| {
                        ui.checkbox(&mut self.live_link.enabled, t("지금 자세를 실시간으로 보내기", "Stream Pose Live"))
                            .on_hover_text("켜면 지금 자세와 표정을 매 프레임 게임 엔진(언리얼·유니티·Godot)으로 보냅니다. 게임 화면에서 바로 확인하며 고칠 때 씁니다.");
                        ui.horizontal(|ui| {
                            ui.label("주소:");
                            ui.text_edit_singleline(&mut self.live_link.target_addr)
                                .on_hover_text("자세를 받을 게임 엔진의 주소(IP:포트)입니다. 같은 컴퓨터면 기본값 127.0.0.1:11111을 그대로 씁니다.");
                        });
                        ui.weak(format!("전송 패킷: {}", self.live_link.packets_sent));
                    });
                    ui.separator();
                    ui.menu_button(t("클립별 일괄 내보내기", "Batch Export Clips"), |ui| {
                        for (fmt, anim_only, lbl, tip) in [
                            (BatchExportFormat::Glb, false, "GLB (클립별 개별 파일)...", "모든 동작을 모델과 함께 동작마다 GLB 파일 하나씩 한 번에 저장합니다."),
                            (BatchExportFormat::Glb, true, "GLB 동작만 (클립별)...", "겉모습 없이 뼈대와 동작만, 동작마다 GLB 파일 하나씩 한 번에 저장합니다. 표정 키가 있는 동작에는 표정이 움직이는 얼굴 부분도 함께 들어갑니다."),
                            (BatchExportFormat::FbxUnreal, false, "FBX 언리얼용 (클립별)...", "모든 동작을 언리얼에 맞춘 FBX 파일로, 동작마다 하나씩 한 번에 저장합니다."),
                            (BatchExportFormat::FbxUnity, false, "FBX 유니티용 (클립별)...", "모든 동작을 유니티에 맞춘 FBX 파일로, 동작마다 하나씩 한 번에 저장합니다."),
                            (BatchExportFormat::Bvh, true, "BVH (클립별)...", "모든 동작을 BVH 파일로, 동작마다 하나씩 한 번에 저장합니다."),
                            (BatchExportFormat::Usda, false, "USDA (클립별)...", "모든 동작을 USD 파일(.usda)로, 동작마다 하나씩 한 번에 저장합니다."),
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
                    })
                    .response
                    .on_hover_text("모든 동작을 동작마다 파일 하나씩 한 번에 저장합니다. 동작이 많을 때 씁니다.");
                    ui.separator();
                    if ui
                        .add_enabled(has_model, egui::Button::new(t("화면 그림 (PNG)...", "Viewport PNG...")))
                        .on_hover_text("지금 가운데 화면에 보이는 그대로를 PNG 그림 파일로 저장합니다. 자세를 남들에게 보여 줄 때 씁니다.")
                        .on_disabled_hover_text("먼저 모델을 불러오세요.")
                        .clicked()
                    {
                        ui.close();
                        self.save_png_dialog(rs);
                    }
                    if ui
                        .add_enabled(has_clip && !busy, egui::Button::new(t("미리보기 영상 GIF / MP4...", "Playblast GIF / MP4...")))
                        .on_hover_text("지금 동작을 화면에 보이는 그대로 움직이는 GIF나 MP4·WebM 영상으로 저장합니다(MP4·WebM은 FFmpeg가 있어야 합니다). 동작을 남에게 보여 줄 때 씁니다.")
                        .on_disabled_hover_text(if busy { "다른 내보내기가 진행 중입니다." } else { "먼저 모델과 클립을 여세요." })
                        .clicked()
                    {
                        ui.close();
                        self.playblast_dialog(rs, false);
                    }
                    if ui
                        .add_enabled(has_clip && !busy, egui::Button::new(t("한 바퀴 돌려 보는 영상 GIF / MP4...", "360° Turntable GIF / MP4...")))
                        .on_hover_text("카메라가 캐릭터 둘레를 한 바퀴 돌면서 동작을 재생하는 GIF나 MP4 영상을 저장합니다. 모든 방향에서 동작을 보여 줄 때 씁니다.")
                        .on_disabled_hover_text(if busy { "다른 내보내기가 진행 중입니다." } else { "먼저 모델과 클립을 여세요." })
                        .clicked()
                    {
                        ui.close();
                        self.playblast_dialog(rs, true);
                    }
                    if let Some(preset) = pick {
                        ui.close();
                        self.export_dialog(preset);
                    }
                })
                .response
                .on_hover_text("만든 동작을 게임 엔진이나 다른 프로그램이 읽는 파일, 그림, 영상으로 저장합니다.");
                // The top menu is the same in both modes. The tab itself is only in expert mode, so this goes there.
                if is_feature_shown(UiMode::Expert, &self.prefs.hidden_features, Feature::RigTab)
                    && ui
                        .add_enabled(has_model, egui::Button::new(t("리그 만들기 (본 넣기)...", "Rig a Mesh...")))
                        .on_hover_text("뼈가 없는 모델에 뼈를 넣는 탭을 오른쪽에 엽니다. 움직일 수 없는 모델을 처음 가져왔을 때 한 번 씁니다. 일반 모드에서 누르면 전문가 모드로 바뀝니다.")
                        .on_disabled_hover_text("먼저 메시를 불러오세요.")
                        .clicked()
                {
                    ui.close();
                    if self.basic() {
                        self.choose_mode(UiMode::Expert);
                    }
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
            })
            .response
            .on_hover_text("작업 파일 열기·저장, 모델과 동작 가져오기, 다른 프로그램용 파일로 내보내기가 들어 있습니다. 작업의 처음과 끝에 씁니다.");
            ui.menu_button(t("설정", "Settings"), |ui| self.settings_menu(ui))
                .response
                .on_hover_text("언어, 자동 저장, 화면 크기, 카메라 조작, 단축키처럼 한 번 정하면 잘 안 바꾸는 것을 고릅니다.");
            ui.menu_button(t("창", "Window"), |ui| self.window_menu(ui))
                .response
                .on_hover_text("본 목록, 작업 탭, 타임라인, 도구 줄을 보이거나 숨기고, 쓰지 않는 기능을 숨깁니다.");
            ui.menu_button(t("도움말", "Help"), |ui| self.help_menu(ui))
                .response
                .on_hover_text("쓰는 법 설명서(F1), 처음 배우는 순서, 버전 정보를 봅니다.");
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
                    .on_hover_text("새 버전이 나왔습니다. 누르면 바뀐 내용을 보고 새 버전으로 바꿀 수 있습니다.")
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
            if !self.stash_unsaved_work(None) { return; }
            self.open_project_file(&path, rs);
        }
    }

    fn import_model_dialog(&mut self, rs: Option<&egui_wgpu::RenderState>) {
        let picked = rfd::FileDialog::new()
            .add_filter("3D Model", &["glb", "gltf", "fbx"])
            .pick_file();
        if let (Some(path), Some(rs)) = (picked, rs) {
            if !self.stash_unsaved_work(None) { return; }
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
        self.export_to(path, preset);
    }

    fn export_to(&mut self, path: PathBuf, preset: Option<FbxPreset>) {
        let label = match preset {
            None => "GLB",
            Some(FbxPreset::Unreal) => "FBX(UE)",
            Some(FbxPreset::Unity) => "FBX(Unity)",
        };
        let bad = self.export_note(false);
        let Some(model) = self.model.clone() else {
            return;
        };
        let (stacks, twist) = (self.stacks.clone(), self.auto_twist);
        let volume = twist && self.render_opts.use_dqs;
        match preset {
            None => {
                let (shown, twisted) = as_shown(&model, &stacks, twist);
                self.status_msg = match export_glb(&path, &model, &shown) {
                    Ok(()) => exported(is_english(), label, bad, twisted, &path.display().to_string()),
                    Err(e) => format!("{label} 내보내기 실패: {e}"),
                };
            }
            Some(p) => {
                self.spawn_async_export(format!("{label} 내보내는 중..."), move || {
                    let (ready, twisted, note) = prepare_export(&model, stacks, twist, volume);
                    export_fbx(&path, &model, &ready, p)
                        .map(|()| format!("{}{note}", exported(is_english(), label, bad, twisted, &path.display().to_string())))
                        .map_err(|e| format!("{label} 내보내기 실패: {e}"))
                });
            }
        }
    }

    /// `frames` of a 30 fps clip as frames of the open one, at least one.
    fn frames_at_30(&self, frames: f32) -> usize {
        let fps = self.current_stack().map_or(60.0, |s| s.fps());
        ((frames * fps / 30.0).round() as usize).max(1)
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
                self.status_msg = "내보내기 실패: 작업이 중간에 멈췄습니다. 다시 내보내 주세요.".to_string();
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
        let bad = self.export_note(false);
        let Some(model) = &self.model else { return };
        let stripped = anim_only_model(model, &self.stacks);
        let (shown, twisted) = as_shown(model, &self.stacks, self.auto_twist);
        self.status_msg = match export_glb(&path, &stripped, &shown) {
            Ok(()) => exported(is_english(), t("GLB (애니메이션 전용)", "GLB (animation only)"), bad, twisted, &path.display().to_string()),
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
        let bad = self.export_note(true);
        let (Some(model), Some(st)) = (&self.model, self.current_stack()) else { return };
        let (shown, twisted) = as_shown(model, std::slice::from_ref(st), self.auto_twist);
        self.status_msg = match export_bvh(&path, &model.skeleton, &shown[0]) {
            Ok(()) => exported(is_english(), "BVH", bad, twisted, &path.display().to_string()),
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
        let bad = self.export_note(true);
        let (Some(model), Some(st)) = (&self.model, self.current_stack()) else { return };
        let (shown, twisted) = as_shown(model, std::slice::from_ref(st), self.auto_twist);
        self.status_msg = match export_usda(&path, model, &shown[0], false) {
            Ok(()) => exported(is_english(), "USDA", bad, twisted, &path.display().to_string()),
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
        let bad = self.export_note(false);
        let json = export_engine_notifies_json(&self.stacks);
        self.status_msg = match std::fs::write(&path, json) {
            Ok(()) => exported(is_english(), t("엔진 노티파이 JSON", "Engine notifies JSON"), bad, false, &path.display().to_string()),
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
        let Some(rs) = rs else { return };
        self.open_animpack(&path,rs);
    }

    fn open_animpack(&mut self, path: &Path, rs: &egui_wgpu::RenderState) {
        if !self.stash_unsaved_work(None) {
            return;
        }
        match load_animpack(path) {
            Ok(bundle) => {
                let result = (|| -> Result<(), String> {
                    let dir = bundle_directory()?;
                    let glb = dir.join("model.glb");
                    let json = dir.join("bundle.animproj.json");
                    let mut proj = bundle.project;
                    proj.bone_edits.clear(); // Older GUI bundles also baked these edits into the GLB.
                    proj.model_path = glb.display().to_string();
                    let result = std::fs::write(&glb, bundle.model_glb_bytes)
                        .map_err(|e| e.to_string())
                        .and_then(|_| save_project(&json, &proj).map_err(|e| e.to_string()));
                    if result.is_ok() && self.load_project_into_window(&json, rs, true) {
                        self.project_path = None;
                        self.project_time = None;
                        self.rig_ui.unsaved = true;
                        self.status_msg = format!(".animpack 번들 열기 완료: {}", path.display());
                    }
                    let _ = std::fs::remove_file(glb);
                    let _ = std::fs::remove_file(json);
                    let _ = std::fs::remove_dir(dir);
                    result
                })();
                if let Err(e) = result {
                    self.status_msg = format!("번들 열기 실패: {e}");
                }
            }
            Err(e) => self.status_msg = e,
        }
    }

    fn batch_export_dialog(&mut self, format: BatchExportFormat, anim_only: bool) {
        let Some(dir) = rfd::FileDialog::new().pick_folder() else {
            return;
        };
        let bad = self.export_note(false);
        let Some(model) = self.model.clone() else { return };
        let (stacks, twist) = (self.stacks.clone(), self.auto_twist);
        let volume = twist && self.render_opts.use_dqs;
        let cfg = BatchExportConfig {
            format,
            template: "{char}_{clip}".to_string(),
            anim_only,
        };
        let lbl = format!("배치 내보내기 중 ({}개 클립, {})...", stacks.len(), format.label());
        self.spawn_async_export(lbl, move || {
            let fbx = matches!(format, BatchExportFormat::FbxUnreal | BatchExportFormat::FbxUnity);
            let (ready, twisted, note) = prepare_export(&model, stacks, twist, volume && fbx);
            batch_export_clips(&dir, &model, &ready, &cfg)
                .map(|files| format!("{}{note}", exported(is_english(), t("배치", "Batch"), bad, twisted, &format!("{} {} → {}", files.len(), t("개 파일", "files"), dir.display()))))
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
        // A clip with more frames than that is shown with fewer a second, not faster.
        let fps = fps.min((frame_count as f64 / dur) as f32);

        let rs = rs.clone();
        let props = self.attached_props.clone();
        let prop_clip = self.active_stack;
        let twist = self.auto_twist;
        let base_cam = self.camera.clone();
        let mut opts = RenderOptions {
            show_mesh: self.render_opts.show_mesh,
            show_bones: self.render_opts.show_bones,
            show_grid: self.render_opts.show_grid,
            silhouette: self.render_opts.silhouette,
            shading_mode: self.render_opts.shading_mode,
            show_floor_shadow: self.render_opts.show_floor_shadow,
            show_wireframe: self.render_opts.show_wireframe,
            use_dqs: self.render_opts.use_dqs,
            floor_y: self.floor_y,
            ..Default::default()
        };
        let lbl = format!("영상 인코딩 중 ({frame_count}프레임)...");
        self.spawn_async_export(lbl, move || {
            let mut off = ViewportRenderer::new(&rs.device, &rs.queue, w, h);
            off.upload_model(&rs.device, &rs.queue, &model);
            off.upload_props(&rs.device, &rs.queue, &props);

            let aspect = w as f32 / h as f32;
            let frames = (0..frame_count).map(|fi| {
                let u = fi as f64 / frame_count as f64;
                let t = (u * dur).min(dur);
                let mut pose = st.evaluate(&model.skeleton, t);
                if twist {
                    apply_auto_twist_bones_unkeyed(&model.skeleton, Some(&st), &mut pose);
                }
                let world_mats = model.skeleton.compute_world_matrices(&pose);
                let skin_mats = model.skeleton.compute_skin_matrices(&pose);
                let mut cam = base_cam.clone();
                if turntable {
                    cam.yaw += (u as f32) * std::f32::consts::TAU;
                }
                opts.prop_skins = prop_skins(&world_mats, &props, prop_clip, t);
                off.show_morphs(&rs.queue, &model, Some(&st), t);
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
                off.readback_rgba(&rs.device, &rs.queue)
            });
            if is_gif {
                let frames: Vec<_> = frames.collect();
                crate::playblast::write_animated_gif(&path, &frames, w as u16, h as u16, fps)
            } else {
                crate::playblast::write_video_ffmpeg(&path, frames, w, h, fps)
            }
            .map(|()| format!("미리보기 영상 저장 완료: {}", path.display()))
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
        if ui
            .button(t("최근 파일 목록 비우기", "Clear Recent Files List"))
            .on_hover_text("최근 파일 목록만 비웁니다. 파일 자체는 지워지지 않습니다.")
            .clicked()
        {
            ui.close();
            self.prefs.recent_files.clear();
            self.persist_ui_prefs();
        }
        if let (Some(p), Some(rs)) = (open, rs) {
            ui.close();
            if !self.stash_unsaved_work(None) { return; }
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
                    .on_hover_text("버튼과 메뉴 이름을 이 말로 보여 줍니다. 마우스 설명과 알림은 한글로 나옵니다.")
                    .changed()
                {
                    crate::lang::set_english(english);
                    changed = true;
                }
            }
        })
        .response
        .on_hover_text("버튼과 메뉴를 한글로 볼지 영어로 볼지 고릅니다.");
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
                            .on_hover_text("이 시간마다 저절로 저장합니다. 짧을수록 갑자기 꺼져도 잃는 작업이 적습니다.")
                            .on_disabled_hover_text("위의 '자동 저장'을 켜면 간격을 고를 수 있습니다.")
                            .changed();
                    }
                });
            });
            ui.weak(if crate::lang::is_english() {
                format!("Keeps the last {AUTOSAVE_SLOTS}, compressed, until you save.")
            } else {
                format!("최근 {AUTOSAVE_SLOTS}개를 압축해 보관하고, 저장하면 지웁니다.")
            });
        })
        .response
        .on_hover_text("저장하지 않은 작업을 몇 분마다 저절로 저장할지 정합니다. 앱이 갑자기 꺼져도 작업을 되살릴 수 있습니다.");
        ui.menu_button(t("화면 크기", "UI Scale"), |ui| {
            for s in [0.8_f32, 0.9, 1.0, 1.1, 1.25, 1.5] {
                if ui
                    .radio_value(&mut self.prefs.ui_scale, s, format!("{:.0}%", s * 100.0))
                    .on_hover_text("글자와 버튼을 이 크기로 보여 줍니다. 100%가 기본입니다.")
                    .changed()
                {
                    ui.ctx().set_zoom_factor(s);
                    changed = true;
                }
            }
        })
        .response
        .on_hover_text("글자와 버튼 크기를 키우거나 줄입니다. 화면이 너무 작거나 커 보일 때 씁니다.");
        ui.menu_button(t("카메라", "Camera"), |ui| changed |= self.camera_settings(ui))
            .response
            .on_hover_text("마우스로 화면을 돌리고 옮기는 방식을 Blender·Maya·Unreal 중에서 고릅니다. 손에 익은 프로그램과 같게 맞출 때 씁니다.");
        ui.menu_button(t("편집", "Editing"), |ui| {
            ui.strong(t("바닥 굳히기 뒤 키 정리", "Key cleanup after Bake Floor"));
            changed |= ui
                .radio_value(&mut self.prefs.floor_bake_auto_reduce, true, t("자동", "Automatic"))
                .on_hover_text("바닥에 맞춰 고친 본의 키를 바로 줄여 가볍게 합니다. 다듬기 탭 '클립 정리'에서 정한 허용 오차만큼 조금 어긋날 수 있습니다.")
                .changed();
            changed |= ui
                .radio_value(&mut self.prefs.floor_bake_auto_reduce, false, t("수동", "Manual"))
                .on_hover_text("모든 프레임에 키를 그대로 남깁니다. 키를 줄이고 싶으면 다듬기 탭 '클립 정리'의 '키 줄이기'를 직접 누릅니다.")
                .changed();
        })
        .response
        .on_hover_text("바닥에 맞춰 굳힌 뒤 키를 알아서 줄일지처럼 편집할 때의 기본 동작을 정합니다.");
        ui.menu_button(t("업데이트", "Updates"), |ui| {
            changed |= ui
                .checkbox(&mut self.prefs.check_updates_on_start, t("시작할 때 업데이트 확인", "Check at startup"))
                .on_hover_text("켜면 앱을 켤 때마다 새 버전이 나왔는지 인터넷(GitHub)에서 확인합니다.")
                .changed();
            if ui
                .add_enabled(self.update_check.is_none(), egui::Button::new(t("지금 확인", "Check Now")))
                .on_hover_text("새 버전이 나왔는지 지금 인터넷(GitHub)에서 확인합니다.")
                .on_disabled_hover_text("업데이트를 확인하는 중입니다.")
                .clicked()
            {
                self.update_check = Some(updater::spawn_check(ui.ctx().clone()));
                self.update_check_manual = true;
                self.status_msg = "업데이트 확인 중...".to_string();
            }
        })
        .response
        .on_hover_text("새 버전이 나왔는지 확인합니다.");
        ui.separator();
        if ui
            .button(t("단축키...", "Shortcuts..."))
            .on_hover_text(t("현재 단축키를 보고 원하는 키를 지정하거나 지웁니다.", "View, assign or clear shortcuts."))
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
        let visible=self.shown(Feature::AgentChat);
        changed |= ui.add_enabled(visible,egui::Checkbox::new(&mut self.prefs.chat_open,t("에이전트 채팅","Agent chat")))
            .on_hover_text(t("현재 작업실에서 AI와 대화하는 창을 열거나 접습니다.","Open or collapse chat for the current room."))
            .on_disabled_hover_text(t("창의 기능 고르기에서 에이전트 채팅을 켜세요.","Enable Agent chat in Choose Features.")).changed();
        changed |= ui
            .checkbox(&mut self.prefs.show_outliner, t("본 목록 · 본 정보 (왼쪽)", "Skeleton · Bone Inspector (left)"))
            .on_hover_text("왼쪽의 본 목록과 고른 본의 위치·회전·크기 칸을 보이거나 숨깁니다. 화면을 넓게 쓰고 싶을 때 숨깁니다.")
            .changed();
        changed |= ui
            .checkbox(&mut self.prefs.show_right_panel, t("작업 탭: 포즈 · 고정 · 얼굴 · 다듬기 · 물리 · 소품 · 검수 (오른쪽)", "Work tabs: Pose · Pin · Face · Polish · Physics · Props · Review (right)"))
            .on_hover_text("오른쪽의 작업 탭(포즈, 고정, 얼굴, 다듬기, 물리, 소품, 검수)을 보이거나 숨깁니다. 화면을 넓게 쓰고 싶을 때 숨깁니다.")
            .changed();
        changed |= ui
            .checkbox(&mut self.prefs.show_timeline, t("타임라인 · 커브 편집 (아래)", "Timeline · Graph Editor (bottom)"))
            .on_hover_text("아래쪽의 타임라인과 그래프(값이 시간에 따라 바뀌는 선)를 보이거나 숨깁니다.")
            .changed();
        let mut presets = self.preset_drawer.expanded;
        if ui
            .checkbox(&mut presets, t("프리셋 (아래)", "Presets (bottom)"))
            .on_hover_text("저장해 둔 캐릭터와 동작을 모아 둔 아래 서랍을 열거나 닫습니다. 끌어다 타임라인에 놓아 씁니다.")
            .changed()
        {
            self.preset_drawer.set_expanded(presets);
        }
        ui.separator();
        ui.strong(t("도구 줄", "Toolbars"));
        changed |= ui
            .checkbox(&mut self.prefs.show_edit_tools, t("편집 도구 (되돌리기 · 회전/이동/크기 · FK/IK)", "Edit tools (Undo · Rotate/Move/Scale · FK/IK)"))
            .on_hover_text("맨 위의 되돌리기, 회전·이동·크기, FK/IK 버튼 줄을 보이거나 숨깁니다.")
            .changed();
        changed |= ui
            .checkbox(&mut self.prefs.show_display_toggles, t("화면 표시 (메시 · 본 · 잔상 …)", "Viewport display (Mesh · Bones · Ghost …)"))
            .on_hover_text("가운데 화면 위의 메시·본·잔상 같은 보기 버튼 줄을 보이거나 숨깁니다.")
            .changed();
        changed |= ui
            .checkbox(&mut self.prefs.show_camera_tools, t("보는 방향 (앞 · 옆 · 위 …)", "Views (Front · Side · Top …)"))
            .on_hover_text("가운데 화면 위의 앞·옆·위에서 보기 버튼 줄을 보이거나 숨깁니다.")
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
        })
        .response
        .on_hover_text("쓰지 않는 탭이나 도구를 골라 화면에서 숨깁니다. 화면이 복잡할 때 씁니다. 언제든 다시 켤 수 있습니다.");
        if changed {
            self.persist_ui_prefs();
        }
    }

    /// A mode left on inside a hidden tool could not be turned off again.
    fn stop_hidden_features(&mut self) {
        if !self.shown(Feature::AgentChat){self.chat.cancel();}
        if !self.basic() && !self.shown(Feature::PhysicsTab) {
            self.physics_ui.live_preview = false;
            self.physics_ui.show_colliders = false;
            self.sync_working_pose();
        }
        if !self.shown(Feature::LiveConstraints) {
            self.constraints_ui.show_handles = false;
        }
        if !self.shown(Feature::StageTools) {
            self.stage_tools.grease_enabled = false;
            self.stage_tools.show_game_cam = false;
            self.stage_tools.show_nla_window = false;
            self.stage_tools.ref_show = false;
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
        for (label, topic, tip) in [
            (t("사용 예시", "Examples"), HelpTopic::Example(0), "실제 값과 프레임으로 따라 해 보는 예시를 엽니다. 처음 배울 때 씁니다."),
            (t("설명서", "Manual"), HelpTopic::Manual(0), "기능마다 쓰는 법을 적은 설명서를 엽니다(F1)."),
            (t("단축키", "Shortcuts"), HelpTopic::Shortcuts, "모든 단축키 목록을 봅니다."),
        ] {
            if ui.button(label).on_hover_text(tip).clicked() {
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
                    apply_update_check(
                        found,
                        self.update_check_manual,
                        &mut self.update_available,
                        &mut self.show_update_window,
                        &mut self.status_msg,
                    );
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
        // The app closes when this is done, which would cut off a file still being written.
        if let Some(rx) = self.update_install.as_ref().filter(|_| self.async_export_rx.is_none()) {
            match rx.try_recv() {
                Ok(Ok(())) => {
                    self.update_install = None;
                    if !self.stash_unsaved_work(None) {
                        self.update_error = Some(self.status_msg.clone());
                        return;
                    }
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
        let (mut open, mut start, mut dismiss) = (true, false, false);
        egui::Window::new(t("새 업데이트 안내", "Update Available"))
            .open(&mut open)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .default_width(420.0)
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                ui.strong(format!(
                    "{} v{} ({} v{})",
                    t("새 버전", "New version"),
                    rel.version,
                    t("현재", "current"),
                    updater::CURRENT_VERSION
                ));
                if !rel.notes.trim().is_empty() {
                    ui.add_space(4.0);
                    egui::ScrollArea::vertical().max_height(220.0).show(ui, |ui| {
                        ui.label(&rel.notes);
                    });
                }
                ui.add_space(6.0);
                ui.label(t(
                    "업데이트하면 앱이 다시 시작됩니다. 저장하지 않은 작업은 자동 저장되어 재시작 후 복구할 수 있습니다.",
                    "The app will restart after updating. Unsaved work is auto-saved and can be restored on restart.",
                ));
                if let Some(e) = &self.update_error {
                    ui.colored_label(egui::Color32::LIGHT_RED, e);
                }
                ui.add_space(6.0);
                if installing {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(t("내려받는 중...", "Downloading..."));
                    });
                } else {
                    ui.horizontal(|ui| {
                        start = ui
                            .button(t("업데이트 후 재시작", "Update & Restart"))
                            .on_hover_text("새 버전을 내려받고 앱을 다시 켭니다. 저장하지 않은 작업은 자동 저장되어 다시 켠 뒤 되살릴 수 있습니다.")
                            .clicked();
                        dismiss = ui
                            .button(t("나중에", "Later"))
                            .on_hover_text("지금은 닫고 계속 작업합니다. 위쪽의 업데이트 단추를 누르면 언제든 다시 열 수 있습니다.")
                            .clicked();
                    });
                }
            });
        if start {
            self.update_error = None;
            self.update_install = Some(updater::spawn_install(rel, ctx.clone()));
        }
        if (!open || dismiss) && !installing {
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
        self.stacks.push(LayerStack::from_base(Clip::new_empty(name, 2.0, 60.0)));
        self.active_stack = Some(idx);
        self.play_time = 0.0;
        Some(idx)
    }

    fn sync_working_pose(&mut self) {
        let Some(model) = &self.model else {
            self.working_pose.clear();
            return;
        };
        // Editable working_pose ALWAYS reflects the real clip stack, never a transient preview,
        // so manual key insertion or pose tools can never leak preview poses into original keys.
        let mut pose = match self.active_stack {
            Some(i) => self
                .stacks
                .get(i)
                .map(|stack| stack.evaluate(&model.skeleton, self.play_time))
                .unwrap_or_else(|| model.skeleton.rest_pose()),
            None => model.skeleton.rest_pose(),
        };
        if self.preview_floor() {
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

    /// Display-only preview pose for the viewport (never written to `self.working_pose`).
    fn quality_preview_display_pose(&self, model: &Model) -> Option<Vec<Transform>> {
        let idx = self.active_stack?;
        if self.motion_quality_ui.preview_clip_index != Some(idx) {
            return None;
        }
        let pstack = self.motion_quality_ui.preview_stack.as_ref()?;
        let mut pose = pstack.evaluate(&model.skeleton, self.play_time);
        if self.preview_floor() {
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
        Some(pose)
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
            anim_core::anatomical_limit_overrides(),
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
                let clip = stack.clone().into_clip(&model.skeleton);
                match self
                    .preset_drawer
                    .store
                    .save_anim_preset(&name, &model.skeleton, &clip)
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
                    if !self.stash_unsaved_work(None) { return; }
                    self.abandon_clip_edits(self.active_stack);
                    match self.model_state() {
                        Some(before) => self.record_project("캐릭터 바꾸기", UndoStep::Model(Box::new(before))),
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
                                for st in prev_stacks {
                                    let retargeted = retarget_clip(
                                        &old_m.skeleton,
                                        &st.into_clip(&old_m.skeleton),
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

                    self.window.as_mut().unwrap().renderer.upload_model(&rs.device, &rs.queue, &loaded);
                    self.bone_hulls = loaded.compute_bone_local_hulls();
                    let name = loaded.name.clone();
                    self.mesh_identity = Default::default();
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
                    let (interpolation, auto_fix) = (cur.base.interpolation, cur.auto_fix.clone());
                    let mut markers = std::mem::take(&mut cur.markers);
                    let mut before = cur.into_clip(&skel);
                    let cf = self.production_ui.crossfade_cfg.crossfade_sec;
                    cut_clip_for_stitch(&mut before, stitch_at_time, cf);
                    let mut stitched = stitch_clips_crossfade(
                        &skel,
                        &before,
                        &clip,
                        &self.production_ui.crossfade_cfg,
                    );
                    stitched.interpolation = interpolation;
                    let dur = stitched.duration;
                    // What came after the drop point is cut away, and its markers with it.
                    markers.retain(|m| m.time <= before.duration + KEY_EPS);
                    if let Some(st) = self.current_stack_mut() {
                        *st = LayerStack { markers, auto_fix, slash_intent: st.slash_intent.clone(), motion_style: st.motion_style.clone(), production_intent: st.production_intent.clone(), receipt: st.receipt, lock_history: st.lock_history.clone(), ..LayerStack::from_base(stitched) };
                        st.keep_loop();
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
                            "물리 베이크 완료: 레이어 #{layer_idx} ({frames}프레임). 다른 본을 고치려면 타임라인 아래쪽 줄의 레이어에서 바탕을 고르세요."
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
                                PropSource::File(anim_core::project::resolve_stored_path(&path).display().to_string()),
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
                self.clear_prop_target();
                let prop = self.attached_props.remove(index);
                if index < self.prop_extra_fields.len() {
                    self.prop_extra_fields.remove(index);
                }
                if let Some(rs) = render_state {
                    self.window.as_mut().unwrap().renderer.upload_props(&rs.device, &rs.queue, &self.attached_props);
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
                let (Some(sa), Some(sb)) =
                    (self.stacks.get(a).cloned(), self.stacks.get(b).cloned())
                else {
                    self.status_msg = "연결할 클립 인덱스가 유효하지 않습니다.".to_string();
                    return;
                };
                let stitched = stitch_clips_crossfade(
                    &skel,
                    &sa.into_clip(&skel),
                    &sb.into_clip(&skel),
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
        let mut clamped = enforce_floor_collision(
            &skel,
            &self.working_pose,
            hulls,
            self.floor_y,
            self.floor_limb_slide,
            skip_limb,
        );
        self.hold_joint_limits(&skel,&mut clamped);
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
    fn stopped_time(&self) -> f64 {
        if !self.playing { return self.play_time; }
        self.snap_time_if_enabled(self.play_time, false).min(self.current_stack().map_or(0., |s| s.duration()))
    }

    fn advance_playback(&mut self, dt: f64) {
        let (start, end) = self.tool_range();
        let span = end - start;
        if span <= 0.0 {
            self.play_time = start;
            self.playing = false;
            return;
        }
        let distance = dt * f64::from(self.playback_speed);
        let pos = self.play_time.clamp(start, end) - start;
        let travel = if self.reverse { span - pos } else { pos } + distance;
        let offset = if self.ping_pong {
            let phase = travel.rem_euclid(2.0 * span);
            if phase >= span {
                self.reverse = !self.reverse;
                phase - span
            } else {
                phase
            }
        } else if self.looping {
            travel.rem_euclid(span)
        } else {
            self.playing = travel < span;
            travel.min(span)
        };
        self.play_time = if self.reverse { end - offset } else { start + offset };
        self.sync_working_pose();
    }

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
        if self.motion_quality_ui.has_preview() {
            self.motion_quality_ui.clear_preview();
            self.sync_working_pose();
        }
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
            if !self.current_stack().is_some_and(|s| s.active_clip().tracks.iter().any(|tr| tr.bone_index < n_bones && tr.has_key_at(t, KEY_EPS))) {
                self.status_msg = format!("지울 키가 이 시간에 없습니다 ({t:.2}s)");
                return;
            }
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
            if !self.current_stack().is_some_and(|s| s.active_clip().tracks.iter().any(|tr| sel.contains(&tr.bone_index) && tr.has_key_at(t, KEY_EPS))) {
                self.status_msg = format!("지울 키가 이 시간에 없습니다 ({t:.2}s)");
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
        self.clear_prop_target();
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
        self.clear_prop_target();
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
        if self.motion_quality_ui.has_preview() {
            self.motion_quality_ui.clear_preview();
            self.sync_working_pose();
        }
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

        next_stack.detach_modified_managed_quality(&base);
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
        self.review.motion = Default::default();
        self.review.manifold.invalidate();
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
        self.cancel_prop_drag();
        let restore = |stacks: &mut Vec<LayerStack>, snap: LayerStack| {
            if let Some(slot) = idx.and_then(|i| stacks.get_mut(i)) {
                *slot = snap;
            }
        };
        match self.timeline_key_action.take() {
            Some(TimelineKeyAction::Move { base_stack, .. }) => restore(&mut self.stacks, base_stack),
            Some(TimelineKeyAction::Scale { base_stack, orig_range, orig_play_time, .. }) => {
                if idx.is_some() {
                    (self.work_start,self.work_end) = orig_range;
                    self.play_time = orig_play_time;
                }
                restore(&mut self.stacks, base_stack);
            }
            None => {}
        }
        if let Some(snap) = self.gizmo_drag_snapshot.take() {
            restore(&mut self.stacks, snap);
        }
        self.gizmo.active_drag = None;
        self.graph_editor.reset_selection();
        self.constraints_ui.cancel_drag();
        self.arc_drag_key = None;
        if let Some((base,_,_)) = self.arc_base.take() {
            self.simple.muted = None;
            restore(&mut self.stacks,base);
        }
        self.pose_run_base = None;
        self.picker_studio_ui.active_blend = None;
        self.motion_quality_ui.clear_preview();
        self.edit_run = None;
        self.ik_drag_start_pose = None;
        self.gizmo_drag_start_world = None;
    }

    /// The `점 표시 ▶` choice all picked bones share, or `None` when they differ.
    fn main_joint_mark(&self) -> Option<Option<bool>> {
        let skel = &self.model.as_ref()?.skeleton;
        let mut marks = self.effective_selected_bones().into_iter().map(|bi| self.main_joint_overrides.get(&skel.bones[bi].name).copied());
        let first = marks.next()?;
        marks.all(|m| m == first).then_some(first)
    }

    /// Shows the picked bones (and their mirror twins with symmetry on) as main joints, helpers, or back to automatic.
    /// Only what is drawn and picked changes. Undo needs nothing here: the choices are part of `Side`.
    fn set_main_joint_choice(&mut self, value: Option<bool>) {
        let Some(skel) = self.model.as_ref().map(|m| &m.skeleton) else {
            return;
        };
        let mut bones = self.effective_selected_bones();
        if self.symmetry {
            let body = read_body(skel);
            let twins: Vec<usize> = bones.iter().filter_map(|&b| body.mirror.get(b).copied().flatten()).collect();
            bones.extend(twins);
        }
        let names: Vec<String> = bones.iter().map(|&b| skel.bones[b].name.clone()).collect();
        for name in names {
            match value {
                Some(v) => self.main_joint_overrides.insert(name, v),
                None => self.main_joint_overrides.remove(&name),
            };
        }
        self.status_msg = match value {
            Some(true) => t("고른 본을 주요 관절로 표시합니다.", "Shown as main joints."),
            Some(false) => t("고른 본을 보조 본으로 표시합니다.", "Shown as helper bones."),
            None => t("고른 본의 점 표시를 자동으로 되돌렸습니다.", "Dot display back to automatic."),
        }
        .to_string();
    }

    /// With `관절 제한` on, stops the bones `next` turned away from the pose shown now at the edge of
    /// their range. Read on from the pose shown now, a turn past half a circle stays at the edge and a
    /// way back follows at once. Shows why in the status line; returns whether a joint stopped.
    fn hold_joint_limits(&mut self, skel: &anim_core::Skeleton, next: &mut [Transform]) -> bool {
        if !self.kinematics.apply_limits {
            return false;
        }
        let before = &self.working_pose;
        let hits = anim_core::anatomy::clamp_edit(skel, before, next, self.held_weapon().map(|w| w.0));
        if let Some(hit) = hits.first() {
            self.status_msg = hit.reason.clone();
        }
        !hits.is_empty()
    }

    /// Which bones the viewport draws and lets the user click, the same for dots, lines and picking.
    fn visible_bones_for_viewport(&self) -> Option<Vec<bool>> {
        let skel = &self.model.as_ref()?.skeleton;
        let selected: Vec<usize> = self.render_opts.selected_bones.iter().copied().chain(self.render_opts.selected_bone).collect();
        let all = self.prefs.show_aux_bones || self.all_bones_selected;
        Some(anim_core::visible_bones_mask(skel, &read_body(skel), &self.main_joint_overrides, all, &selected))
    }

    /// Bone indices kept outside the clips, which mean nothing once the skeleton is another one.
    fn reset_bone_indexed_state(&mut self) {
        self.stage_preview = None;
        self.stage_tools.nla = Default::default();
        self.stage_tools.blend_space = Default::default();
        self.stage_tools.nla_playing = false;
        self.stage_tools.bs_active = false;
        self.stage_tools.nla_time = 0.;
        self.kinematics.bone_overrides.clear();
        self.kinematics.pinned.clear();
        self.pose_clipboard = None;
        self.production_ui.last_mapping.clear();
        self.render_opts.ghost_bone_filter = None;
        // Both name bones by index, so they mean other bones on a different model.
        self.physics_ui.self_col_cfg.ignore_pairs.clear();
        self.physics_preview = None;
        self.motion_quality_ui.clear_preview();
        self.motion_quality_ui.eval_summary = None;
        self.measured_clip = (None, 0);
        self.loop_report.0.clear();
        self.review.compare = None;
        self.review.intent = None;
        self.review.score = None;
        self.review.slash = Default::default();
        self.review.motion = Default::default();
        self.review.manifold.invalidate();
        self.review.read_from.clear();
    }

    fn snap_time_if_enabled(&self, t: f64, alt_bypass: bool) -> f64 {
        let t = t.max(0.0);
        if self.timeline_snap_frames && !alt_bypass {
            let fps = self.current_stack().map(|s| s.fps()).unwrap_or(60.0).max(1.0) as f64;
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
        if !self.current_stack().is_some_and(|s| s.active_clip().tracks.iter().any(|tr|
            items.iter().any(|&(bi,t)| tr.bone_index == bi && tr.has_key_at(t,KEY_EPS)))) {
            return true;
        }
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
            if !self.stash_unsaved_work(None) { return; }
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
        if !self.stash_unsaved_work(None) { return; }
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

    fn record_project(&mut self, label: impl Into<String>, step: UndoStep) {
        if let Some(rows)=&mut self.chat_records { rows.push((label.into(),step));return; }
        self.history.record(label, EditorStep::Project(step));
    }

    fn record_visibility(&mut self, label: &str, before: LayerStack) {
        // Inspecting the stack must not start a new correction or discard a paused one.
        let pending = self.simple.edit;
        self.record_quality_clip(label, before);
        self.simple.edit = pending;
    }

    fn record_history(&mut self, label: impl Into<String>) {
        // The input may still be rejected, or a drag may end at its start.
        self.drop_empty_step();
        if let Some(at) = self.active_stack {
            if let Some(stack) = self.stacks.get(at).cloned() {
                self.simple.edit = Some(at);
                let step = UndoStep::Clips { at, remove: 1, insert: vec![stack], active: None, layout: None };
                if self.chat_records.is_some() {
                    self.record_project(label, step);
                } else {
                    self.history.stage(label, EditorStep::Project(step));
                }
            }
        }
    }

    fn edit_clip_time(&mut self, label: &str, edit: ClipTimeEdit<'_>) {
        let Some(at) = self.active_stack.filter(|&i| i < self.stacks.len()) else { return };
        self.abandon_clip_edits(Some(at));
        self.track_side_edits();
        let before = self.stacks[at].clone();
        let layout = self.stage_layout();
        edit.apply(&mut self.stacks[at], at, self.attached_props.iter_mut().flat_map(|p| &mut p.tracks));
        if self.stacks[at] != before || !self.prop_tracks_match(&layout) {
            self.record_time_edit(label, at, before, layout);
        }
    }

    fn prop_tracks_match(&self, layout: &crate::undo::StageLayout) -> bool {
        self.attached_props.iter().map(|p| &p.tracks).eq(layout.2.iter())
    }

    fn record_time_edit(&mut self, label: impl Into<String>, at: usize, before: LayerStack, layout: crate::undo::StageLayout) {
        self.simple.edit = Some(at);
        self.record_project(label, UndoStep::Clips {
            at, remove: 1, insert: vec![before], active: None, layout: Some(Box::new(layout)),
        });
        self.sync_prop_tracks_to_side();
    }

    /// `before` is the active clip as it was before a user edit. Any managed quality layer whose
    /// clip was modified by the user detaches its managed ownership automatically (P0-01).
    fn record_clip(&mut self, label: impl Into<String>, before: LayerStack) {
        if let Some(at) = self.active_stack {
            if let Some(st) = self.stacks.get_mut(at) {
                st.detach_modified_managed_quality(&before);
            }
            self.simple.edit = Some(at);
            self.record_project(label, UndoStep::Clips { at, remove: 1, insert: vec![before], active: None, layout: None });
        }
    }

    /// Records a managed quality polish change without detaching managed quality ownership.
    fn record_quality_clip(&mut self, label: impl Into<String>, before: LayerStack) {
        if let Some(at) = self.active_stack {
            self.simple.edit = Some(at);
            self.record_project(label, UndoStep::Clips { at, remove: 1, insert: vec![before], active: None, layout: None });
            let rev = self.history.revision();
            self.quality_revs.insert(rev);
            self.history_checked = rev;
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
        self.simple.edit = None;
        self.simple.manual = false;
        if let Some(rows) = &mut self.chat_records {
            rows.pop();
        } else if !self.history.cancel_pending() {
            let _ = self.history.take(true);
        }
        self.history_checked = self.history.revision();
    }

    /// Call before `count` clips are added to the end of the list.
    fn record_added_clips(&mut self, label: &str, count: usize) {
        let (at, active) = (self.stacks.len(), self.active_stack);
        self.record_project(label, UndoStep::Clips { at, remove: count, insert: Vec::new(), active: Some(active), layout: None });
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
        self.chat_generation=self.chat_generation.wrapping_add(1);
        self.clear_prop_target();
        self.simple.reset_project();
        self.history.clear();
        self.quality_revs.clear();
        self.history_checked = 0;
        self.side_seen = None;
    }

    fn side(&self) -> Side {
        let p = &self.physics_ui;
        Side {
            colliders: p.colliders.clone(),
            joint_limits: anim_core::joint_limit_overrides(),
            anatomical_joint_limits: anim_core::anatomical_limit_overrides(),
            main_joint_overrides: self.main_joint_overrides.clone(),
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
            if side.props.len() == self.attached_props.len() && side.props.iter().zip(&self.attached_props)
                .all(|(saved, p)| saved.source == p.source && !p.model.primitives.is_empty()) {
                self.prop_extra_fields = side.props.iter().map(|p| p.extra_fields.clone()).collect();
                for (saved, p) in side.props.iter().zip(&mut self.attached_props) {
                    saved.apply_to(p);
                }
            } else {
                self.clear_prop_target();
                if let Some(w) = self.set_props(&side.props) {
                    self.status_msg = w;
                }
                self.props_upload = true;
            }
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
        anim_core::set_anatomical_limit_overrides(side.anatomical_joint_limits);
        self.main_joint_overrides = side.main_joint_overrides;
        self.pose_library = side.poses;
        if side.rig.0.is_some() && self.basic() { self.change_mode(UiMode::Expert); }
        let rig = &mut self.rig_ui;
        (rig.draft, rig.chain_mode) = side.rig;
        rig.dragging = None;
        let joints = rig.draft.as_ref().map_or(0, |d| d.joints.len());
        rig.selected = rig.selected.filter(|&i| i < joints);
    }

    /// Records a change of `side()` since the last step. One mouse press or typing run is one step.
    fn track_side_edits(&mut self) {
        if self.prop_drag.is_some() { return; }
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
            self.record_project(label, UndoStep::Side(Box::new(seen.expect("checked above"))));
            self.edit_run = Some((id, self.history.revision()));
        }
    }

    /// An edit that changed nothing (no key there to delete, nothing to fix) leaves no step behind.
    /// Also detaches managed quality ownership when a pre-recorded `record_history`/`record_run`
    /// user edit mutated a managed quality layer's clip keys/ease/tangents.
    fn drop_empty_step(&mut self) {
        let rev = self.history.revision();
        if std::mem::replace(&mut self.history_checked, rev) == rev {
            return;
        }
        let detach_info = match self.history.last() {
            Some(EditorStep::Project(UndoStep::Clips { at, remove: 1, insert, layout, .. })) => {
                if self.stacks.get(*at..*at + 1).is_some_and(|now| now == insert.as_slice())
                    && layout.as_ref().is_none_or(|old| self.prop_tracks_match(old))
                {
                    self.drop_last_record();
                    self.edit_run = None;
                    None
                } else if !self.quality_revs.contains(&rev) {
                    insert.first().cloned().map(|prev| (*at, prev))
                } else {
                    None
                }
            }
            Some(EditorStep::Project(UndoStep::Clips { at, remove, insert, layout, .. })) => {
                if self.stacks.get(*at..at + remove).is_some_and(|now| now == insert.as_slice())
                    && layout.as_ref().is_none_or(|old| self.prop_tracks_match(old))
                {
                    self.drop_last_record();
                    self.edit_run = None;
                }
                None
            }
            _ => None,
        };
        self.history.confirm();
        if let Some((at, prev)) = detach_info {
            if let Some(st) = self.stacks.get_mut(at) {
                st.detach_modified_managed_quality(&prev);
            }
        }
    }

    /// Clips at `at` were swapped for others: whatever points at a later clip follows it.
    fn stage_layout(&self) -> crate::undo::StageLayout {
        (self.stage_tools.nla.clone(), self.stage_tools.blend_space.clone(),
            self.attached_props.iter().map(|p| p.tracks.clone()).collect())
    }

    // Structural clip changes own their prop keys. Do not also record a second Side step.
    fn sync_prop_tracks_to_side(&mut self) {
        if let Some(seen) = &mut self.side_seen {
            for (saved, p) in seen.props.iter_mut().zip(&self.attached_props) {
                saved.tracks = p.tracks.clone();
            }
        }
    }

    fn clips_moved(&mut self, at: usize, removed: usize, added: usize) {
        let new_index = |i: usize| match i {
            _ if i < at => Some(i),
            _ if i >= at + removed => Some(i - removed + added),
            _ => (removed == added).then_some(i),
        };
        if removed != added {
            for prop in &mut self.attached_props {
                prop.tracks.retain_mut(|t| new_index(t.clip).map(|i| t.clip = i).is_some());
            }
            self.sync_prop_tracks_to_side();
        }
        self.simple.clips = std::mem::take(&mut self.simple.clips).into_iter()
            .filter_map(|(i, c)| new_index(i).map(|j| (j, c))).collect();
        self.review.compare = self.review.compare.and_then(new_index);
        self.stage_preview = None;
        self.stage_tools.nla.strips.retain_mut(|s| new_index(s.clip_index).map(|i| s.clip_index = i).is_some());
        self.stage_tools.blend_space.nodes.retain_mut(|n| new_index(n.clip_index).map(|i| n.clip_index = i).is_some());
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
            rig_hash: rig_hash(self.model_path.as_deref()),
            layout: self.stage_layout(),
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
        (self.stage_tools.nla, self.stage_tools.blend_space, _) = st.layout;
        self.bone_hulls = st.model.compute_bone_local_hulls();
        self.mesh_identity = Default::default();
        self.model = Some(st.model);
        self.model_upload = true;
        self.model_path = st.model_path;
        self.bone_edits = st.bone_edits;
        self.bone_remove_confirm = None;
        self.rig_ui.unsaved = st.rig_unsaved || st.rig_hash != rig_hash(self.model_path.as_deref());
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
            UndoStep::Clips { at, remove, insert, active, layout } => {
                let reverse_layout = (layout.is_some() || remove != insert.len()).then(|| Box::new(self.stage_layout()));
                let (was_active, put) = (self.active_stack, insert.len());
                let at = at.min(self.stacks.len());
                let end = (at + remove).min(self.stacks.len());
                let out: Vec<LayerStack> = self.stacks.splice(at..end, insert).collect();
                self.active_stack = active.unwrap_or(was_active).filter(|&i| i < self.stacks.len());
                self.clips_moved(at, out.len(), put);
                if let Some(layout) = layout {
                    let (nla, space, tracks) = *layout;
                    self.stage_tools.nla = nla;
                    self.stage_tools.blend_space = space;
                    for (p, keys) in self.attached_props.iter_mut().zip(tracks) {
                        p.tracks = keys;
                    }
                }
                // Selection can change independently between a command and its undo.
                let active = active.map(|_| was_active);
                UndoStep::Clips { at, remove: put, insert: out, active, layout: reverse_layout }
            }
            UndoStep::RoomMerge(mut change) => {
                self.apply_room_merge(&mut change);
                UndoStep::RoomMerge(change)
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
                self.mesh_identity = Default::default();
                self.rig_ui.needs_upload = true;
                self.rig_ui.unsaved = true;
                self.rig_ui.rev += 1;
                UndoStep::Weights(snap)
            }
        }
    }

    /// Undoes (or redoes) one step and returns its name.
    fn step_history(&mut self, undo: bool) -> Option<String> {
        self.step_history_from(undo, false)
    }

    fn prepare_simple_history(&mut self, step: &UndoStep, label: &str, undo: bool) {
        self.simple.invalidate();
        self.simple.edit = None;
        self.simple.manual = false;
        if let UndoStep::Clips { at, remove: 1, insert, .. } = step {
            if let [restored] = insert.as_slice() {
                let c = self.simple.clips.entry(*at).or_default();
                c.last_auto_fix_report = None;
                c.inspection = None;
                c.findings = None;
                c.check_only = false;
                c.due = restored.auto_fix.enabled.then_some(Instant::now() + Duration::from_millis(500));
                if restored.auto_fix.enabled { c.opted_out = false; }
                else if label == t("자동 보정 설정","Auto fix settings") || label == t("자동 보정 분리","Detach auto fix") {
                    c.opted_out = !undo;
                }
            }
        }
    }

    fn step_history_from(&mut self, undo: bool, mcp: bool) -> Option<String> {
        // First, or a change of this very frame would be lost instead of undone.
        self.track_side_edits();
        self.abandon_clip_edits(self.active_stack);
        let (label, step) = self.history.take(undo)?;
        let (clip, dur) = (self.active_stack, self.current_stack().map(|s| s.duration()));
        self.status_msg = format!("{}: {label}", if undo { t("되돌림", "Undo") } else { t("다시 실행", "Redo") });
        let step = match step {
            EditorStep::Chat(steps) => {
                self.undo_chat(undo,label.clone(),steps);
                return Some(label)
            }
            EditorStep::Project(step) => step,
            EditorStep::Pins(mut pins) => {
                self.stop_playing();
                std::mem::swap(&mut self.kinematics.pinned, &mut pins);
                self.sync_pin_modes();
                self.history.put_back(undo, label.clone(), EditorStep::Pins(pins));
                self.edit_run = None;
                return Some(label);
            }
        };
        self.prepare_simple_history(&step, &label, undo);
        let reverse = self.apply_step(step);
        if let UndoStep::Clips { at, remove: 1, ref insert, .. } = reverse {
            if let ([previous], Some(current)) = (insert.as_slice(), self.stacks.get_mut(at)) {
                current.retain_lock_history(previous, &label, undo, mcp);
            }
        }
        self.history.put_back(undo, label.clone(), EditorStep::Project(reverse));
        // Undo/Redo restores already-verified history snapshots; never re-diff them as a fresh user edit.
        self.history_checked = self.history.revision();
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
        let preview_pose = self.quality_preview_display_pose(model);
        let source_pose = preview_pose.as_deref().unwrap_or(&self.working_pose);
        if source_pose.len() != model.skeleton.bones.len() {
            let rest = model.skeleton.rest_pose();
            return (
                model.skeleton.compute_world_matrices(&rest),
                model.skeleton.compute_skin_matrices(&rest),
            );
        }
        if self.auto_twist || (self.terrain_adapt_live && !self.terrain_blocks.is_empty()) {
            let mut pose = source_pose.to_vec();
            if self.terrain_adapt_live && !self.terrain_blocks.is_empty() {
                adapt_pose_to_terrain(&model.skeleton, &mut pose, &self.terrain_blocks, self.floor_y);
            }
            if self.auto_twist {
                apply_auto_twist_bones_unkeyed(&model.skeleton, self.current_stack(), &mut pose);
            }
            (
                model.skeleton.compute_world_matrices(&pose),
                model.skeleton.compute_skin_matrices(&pose),
            )
        } else {
            (
                model.skeleton.compute_world_matrices(source_pose),
                model.skeleton.compute_skin_matrices(source_pose),
            )
        }
    }

    fn jump_to_marker(&mut self, forward: bool) {
        let Some(st) = self.current_stack() else { return };
        let mut times = st.markers.iter().map(|m| m.time);
        let target = if forward {
            times.find(|&time| time > self.play_time + KEY_EPS)
        } else {
            times.rev().find(|&time| time < self.play_time - KEY_EPS)
        };
        if let Some(time) = target {
            self.playing = false;
            self.play_time = time;
            self.sync_working_pose();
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
        if (self.basic() || self.prefs.show_timeline) && self.timeline_hovered && self.bottom_tab == BottomTab::Timeline {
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
                if !self.basic() {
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
                }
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
                        self.status_msg.chars().take(STATUS_CHARS).collect()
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
    fn draw_slash_target(&mut self, ui: &mut egui::Ui) {
        ui.strong(t("적이 서 있는 곳", "Where the Enemy Stands"));
        let r = &mut self.review;
        ui.checkbox(&mut r.target_on, t("적 기둥 보이기", "Show the Enemy Post"))
            .on_hover_text("캐릭터가 시작하는 자리에서 잰 거리와 방향에 사람 크기 기둥을 세웁니다. 켜 두면 아래 판정도 이 자리를 적으로 봅니다. 끄면 무기 끝이 가장 빠른 곳을 적의 자리로 봅니다.");
        egui::Grid::new("review_enemy_grid")
            .num_columns(3)
            .spacing([6.0, 3.0])
            .show(ui, |ui| {
                grid_slider(ui, t("거리", "Distance"), &mut r.distance, 0.2..=10.0, egui::SliderClamping::Edits, Some(2), false, "m", "캐릭터가 시작하는 자리에서 적까지의 거리입니다.");
                grid_slider(ui, t("방향", "Angle"), &mut r.angle, -180.0..=180.0, egui::SliderClamping::Edits, Some(0), false, "°", "적이 서 있는 방향입니다. 0은 정면, 90은 오른쪽, 180은 뒤, -90은 왼쪽입니다.");
                grid_slider(ui, t("맞힐 높이 (아래)", "Hit low"), &mut r.height[0], 0.0..=3.0, egui::SliderClamping::Edits, Some(2), false, "m", "적의 맞힐 범위 중 가장 낮은 높이입니다.");
                grid_slider(ui, t("맞힐 높이 (위)", "Hit high"), &mut r.height[1], 0.0..=3.0, egui::SliderClamping::Edits, Some(2), false, "m", "적의 맞힐 범위 중 가장 높은 높이입니다.");
            });
        ui.checkbox(&mut r.trail, t("무기 끝이 지나간 길 보이기", "Show the Weapon's Path"))
            .on_hover_text("눈금 하나가 1프레임이라, 눈금 사이가 넓을수록 빠른 곳입니다. 흐린 쪽이 시작입니다. 무기가 없으면 오른손, 손이 없는 캐릭터는 고른 본(안 골랐으면 머리)의 길을 그립니다. 작업 구간이 켜져 있으면 그 구간만 그립니다.");
        ui.checkbox(&mut r.butt, t("자루 끝으로 치는 동작", "Strikes with the Butt End"))
            .on_hover_text("창 자루나 개머리판으로 치는 동작이면 켜세요. 궤적과 판정이 무기의 반대쪽 끝을 봅니다.");

    }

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
        self.draw_slash_target(ui);
        ui.separator();
        self.motion_review_panel(ui);
        self.manifold_panel(ui);
        self.notify_panel(ui);
        self.production_panel(ui);
        if self.shown(Feature::SlashReview) {
            self.draw_slash_review(ui, has_clip);
            ui.separator();
        }
        if self.shown(Feature::GenreScore) {
            ui.collapsing(t("장르별 동작 품질 진단", "All-Genre Quality Score"), |ui| {
                ui.horizontal(|ui| {
                    let gcb = crate::lang::sticky_combo("genre_diag_cb", self.genre_kind.label_ko(), 155.0)
                        .show_ui(ui, |ui| {
                            for g in MotionGenre::ALL {
                                ui.selectable_value(&mut self.genre_kind, g, g.label_ko());
                            }
                        });
                    gcb.response.on_hover_text("점수를 매길 동작의 종류(이동, 대기·연기, 맞는 동작, 네 발 걷기)를 고릅니다. 종류마다 보는 기준이 다릅니다.");
                    if ui
                        .add_enabled(has_clip, egui::Button::new(t("진단", "Score")).small())
                        .on_hover_text("고른 종류의 기준으로 지금 동작을 100점 만점으로 매깁니다. 갑자기 튀는 곳, 반복할 때 끊기는 곳, 자세가 잘 읽히는지, 균형이 맞는지를 봅니다.")
                        .on_disabled_hover_text("먼저 모델과 클립을 여세요.")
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
            })
            .header_response
            .on_hover_text("걷기, 대기, 맞는 동작, 네 발 걷기 같은 동작이 균형 잡히고 매끄럽게 반복되는지 점수로 봅니다. 공격이 아닌 동작을 검사할 때 씁니다.");
        }
        ui.separator();
        ui.strong(t("판정", "Verdict"));
        if ui
            .add_enabled(has_clip, egui::Button::new(t("지금 클립 읽기", "Read This Clip")))
            .on_hover_text("지금 공격 동작이 뜻대로 읽히는지 봅니다. 고개가 먼저 적을 찾는지, 준비와 때리기의 빠르기, 무게가 실리는지를 보고, 잘 만든 동작들과 견준 점수를 냅니다. 동작을 고친 뒤에는 다시 누르세요.")
            .on_disabled_hover_text("모델과 클립이 필요합니다.")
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
                    .on_hover_text("잘 만든 근접 공격 동작들의 보통 범위에 얼마나 드는지입니다. 가장 낮은 항목이 점수를 더 크게 깎습니다.");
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
                        .on_hover_text("타임라인에 마커로 남깁니다. 전에 찍은 같은 이름의 마커는 지우고 새로 찍습니다.")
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
                // Before the loop: a combo has several beats of one name.
                st.markers.retain(|m| !beats.iter().any(|b| b.1 == m.name));
                for (time, name) in beats {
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
        crate::lang::sticky_combo("review_compare_clip", crate::lang::name_tail(&name_of(pick), 26), 170.0)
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
            colliders: Some(self.physics_ui.colliders.clone()),
            props: self.saved_props(),
            bone_edits: std::mem::take(&mut self.bone_edits),
            main_joint_overrides: std::mem::take(&mut self.main_joint_overrides),
            joint_limits: anim_core::joint_limit_overrides(),
            anatomical_joint_limits: anim_core::anatomical_limit_overrides(),
            room_name: self.room_name.clone(),
            project_version: self.project_version,
            project_extra_fields: self.project_extra_fields.clone(),
        };
        let res = sess.execute_rpc(method, params);
        self.model = sess.model;
        self.model_path = sess.model_path;
        self.project_path = sess.project_path;
        self.stacks = sess.stacks;
        self.working_pose = sess.working_pose;
        self.pose_library = sess.pose_library;
        self.bone_edits = sess.bone_edits;
        self.main_joint_overrides = sess.main_joint_overrides;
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
                crate::renderer::apply_capture_overlay(&mut self.render_opts, &overlay, &m.skeleton, Some(st), &self.attached_props, self.active_stack);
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
                self.render_opts.ghost_props.push((prop_skins(&world_m, &self.attached_props, r.compare, self.play_time.min(other.duration())), orange));
            }
        }
    }

    fn editor_rpc(&mut self, req: &RpcRequest, render_state: Option<&egui_wgpu::RenderState>) -> RpcResponse {
        let req_id = req.id;
        // What an agent saves under another name is a copy: the window stays on its own project.
        let saves_to = req.params["path"].as_str().map(PathBuf::from).filter(|_| req.method == "save_project");
        let legacy_copy = req.method == "save_project" && req.params["legacy_compatible"].as_bool() == Some(true);
        let copy = legacy_copy || saves_to.as_ref().zip(self.project_path.as_ref()).is_some_and(|(to, open)| !same_path(to, open));
        let resp = if let Some(path) = saves_to {
            if legacy_copy {
                let abs_path = anim_core::project::resolve_stored_path(&path);
                let result = if self.project_path.as_deref().is_some_and(|open| anim_core::project::same_file_path(&abs_path, open)) {
                    Err("구버전 호환 사본(legacy_compatible)은 현재 열린 원본 프로젝트에 덮어쓸 수 없습니다. 별도 파일 경로를 지정하세요.".to_string())
                } else {
                    self.build_project()
                        .ok_or_else(|| "저장할 모델이 없습니다.".to_string())
                        .and_then(|proj| {
                            let (legacy, dropped) = proj.into_legacy_compatible_copy();
                            self.write_snapshot(&abs_path, legacy, None).map(|_| dropped)
                        })
                };
                match result {
                    Ok(dropped) => {
                        let mut value = serde_json::json!({
                            "saved": path,
                            "legacy_compatible": true,
                            "dropped_metadata": dropped,
                        });
                        if !dropped.is_empty() {
                            value["warning"] = serde_json::json!(format!(
                                "구버전 호환 사본 저장 완료: 관리/확장 정보 {}건이 제거되었습니다. 원본 프로젝트는 유지됩니다.",
                                dropped.len()
                            ));
                        }
                        RpcResponse { id: req_id, ok: true, result: value, error: None }
                    }
                    Err(e) => RpcResponse { id: req_id, ok: false, result: serde_json::Value::Null, error: Some(e) },
                }
            } else {
                let result = if !copy && self.project_changed_outside() {
                    Err("다른 프로그램이 이 프로젝트 파일을 바꿔서 덮어쓰지 않았습니다. 다른 이름으로 저장하세요.".to_string())
                } else {
                    self.commit_project(&path, copy)
                };
                let mut value = serde_json::json!({ "saved": path });
                if let Some(open) = self.project_path.as_ref().filter(|_| copy) {
                    value["note"] = serde_json::json!(format!("사본으로 저장했습니다. 창에서 저장하면 계속 {}에 들어갑니다.", open.display()));
                }
                if let Ok(Some(w)) = &result {
                    value["compatibility_warning"] = serde_json::json!(w);
                }
                RpcResponse {id: req_id, ok: result.is_ok(), result: if result.is_ok() {value} else {serde_json::Value::Null}, error: result.err()}
            }
        } else if matches!(req.method.as_str(), "load_model" | "open_project") && !self.stash_unsaved_work(None) {
            RpcResponse {id: req_id, ok: false, result: serde_json::Value::Null, error: Some(self.status_msg.clone())}
        } else if req.method == "capture_viewport" {
            self.handle_capture_viewport_rpc(req_id, &req.params, render_state)
        } else if matches!(req.method.as_str(), "undo" | "redo") {
            // Use the app history, which also records viewport and panel edits.
            let undo = req.method == "undo";
            self.stop_playing();
            match self.step_history_from(undo, true) {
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
            // Read-only calls leave a drag in progress and the playback alone.
            let only_reads = matches!(
                req.method.as_str(),
                "get_scene_info"
                    | "get_key_tangent" | "analyze_dynamics"
                    | "get_auto_fix"
                    | "get_main_joints"
                    | "get_joint_limit"
                    | "get_prop_bones"
                    | "get_bone_pose"
                    | "list_presets"
                    | "check_loop"
                    | "sample_bone_curve"
                    | "score_motion"
                    | "score_genre"
                    | "check_body_limits"
                    | "analyze_upper_body"
                    | "list_motion_styles" | "preview_motion_style" | "analyze_manifold" | "validate_motion" | "finalize_motion"
                    | "review_intent" | "validate_slash" | "finalize_slash"
                    | "run_production_checks" | "get_production_status"
                    | "attack_profile" | "preview_attack" | "review_attack" | "review_motion"
                    | "read_pose_as_plan"
                    | "list_markers"
                    | "list_keys"
                    | "list_constraints"
                    | "list_morphs"
                    | "evaluate_motion_quality"
            ) || (req.method == "motion_quality"
                && req
                    .params
                    .get("mode")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("preview")
                    .eq_ignore_ascii_case("preview"))
                || (anim_core::motion_quality::QualityOp::from_tool_name(&req.method).is_some()
                    && req
                        .params
                        .get("mode")
                        .and_then(serde_json::Value::as_str)
                        .is_some_and(|m| m.eq_ignore_ascii_case("preview")))
                || (req.method=="rename_clip" && self.chat_records.is_none()) || (req.method == "export_notifies" && (req.params["path"].is_null() || req.params["auto_draft"] == true) && req.params["apply_to_clip"] != true);
            if req.method == "set_joint_limit" {
                self.track_side_edits();
            }
            if !only_reads {
                self.stop_playing();
                self.abandon_clip_edits(self.active_stack);
            }
            let prev_active = self.active_stack;
            let prev_dur = self.current_stack().map(|s| s.duration());
            let prev_layer = self.current_stack().and_then(|s| s.active_layer);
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
                main_joint_overrides: std::mem::take(&mut self.main_joint_overrides),
                joint_limits: anim_core::joint_limit_overrides(),
                anatomical_joint_limits: anim_core::anatomical_limit_overrides(),
                room_name: self.room_name.clone(),
                project_version: self.project_version,
                project_extra_fields: self.project_extra_fields.clone(),
            };

            #[cfg(test)]
            if req.method == "__test_panic_after_session_take" {
                panic!("simulated failure after moving model and clips");
            }
            let method = req.method.as_str();
            let rpc_res = sess.execute_rpc_in_mode(&req.method, &req.params, !self.basic());
            if req.method == "run_production_checks" {
                self.review.production.forget();
            }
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
            self.main_joint_overrides = sess.main_joint_overrides;
            self.project_version = sess.project_version;
            self.project_extra_fields = sess.project_extra_fields;

            if rpc_res.is_ok() && !reload_gpu {
                // Main-joint marks are recorded by `track_side_edits`; only the clip is taken here.
                if method == "set_joint_limit" && !steps.is_empty() {
                    self.edit_run = None;
                    self.track_side_edits();
                    self.edit_run = None;
                }
                if method == "set_auto_fix" && !steps.is_empty() {
                    self.simple.manual = true;
                }
                for (label, snap) in steps {
                    if let Some(change) = snap.merge {
                        let step = UndoStep::session_slots(change, snap.clip_index, self.stacks.len(), || self.stage_layout());
                        if let UndoStep::Clips { at, remove, ref insert, .. } = step {
                            self.clips_moved(at, insert.len(), remove);
                            if insert.len() != remove {
                                for (p, saved) in self.attached_props.iter_mut().zip(&new_props) {
                                    p.tracks.clone_from(&saved.tracks);
                                }
                                self.sync_prop_tracks_to_side();
                            }
                        }
                        self.record_project(label, step);
                    } else if let Some(clip) = snap.stack {
                        let target_idx = snap.clip_index.or(self.active_stack);
                        if method == "rename_clip" {
                            if let Some(at) = target_idx {
                                self.record_project(label, UndoStep::Clips {
                                    at, remove: 1, insert: vec![clip], active: None, layout: None,
                                });
                            }
                        } else if matches!(method, "trim_clip" | "retime_segments") {
                            let at = target_idx.expect("a time edit has an active clip");
                            let layout = self.stage_layout();
                            for (p, saved) in self.attached_props.iter_mut().zip(&new_props) {
                                p.tracks.clone_from(&saved.tracks);
                            }
                            self.record_time_edit(label, at, clip, layout);
                        } else if let Some(at) = target_idx {
                            let pending = self.simple.edit;
                            let is_quality_rpc = method == "motion_quality"
                                || matches!(method, "isolate_items" | "set_layer_weight")
                                || anim_core::motion_quality::QualityOp::from_tool_name(method).is_some();
                            if Some(at) == self.active_stack {
                                if is_quality_rpc {
                                    self.record_quality_clip(label, clip);
                                } else {
                                    self.record_clip(label, clip);
                                }
                            } else {
                                self.record_project(
                                    label,
                                    UndoStep::Clips {
                                        at,
                                        remove: 1,
                                        insert: vec![clip],
                                        active: None,
                                        layout: None,
                                    },
                                );
                                if is_quality_rpc {
                                    let rev = self.history.revision();
                                    self.quality_revs.insert(rev);
                                    self.history_checked = rev;
                                }
                            }
                            if method == "export_notifies" {
                                // Timing annotations never request a pose correction.
                                self.simple.edit = pending;
                            }
                        }
                    }
                }
            }
            if reload_gpu {
                self.forget_history();
                self.mesh_identity = Default::default();
                self.model_upload = true;
                self.bone_hulls = self.model.as_ref().map(Model::compute_bone_local_hulls).unwrap_or_default();
                self.frame_model();
                self.init_model_helpers();
                self.rig_ui.reset_for_new_model();
                self.reset_bone_indexed_state();
                if let Some(cols) = sess.colliders.filter(|_| method == "open_project") {
                    self.physics_ui.colliders = cols;
                }
            }
            // A parked editor owns CPU props only. Upload on the next visible frame.
            if reload_gpu || (rpc_res.is_ok() && matches!(method, "attach_prop" | "detach_prop" | "set_prop_transform" | "set_prop_bone_pose")) {
                self.clear_prop_target();
                if let Some(w) = self.set_props(&new_props) {
                    self.status_msg = w;
                }
                self.props_upload = true;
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
            } else if self.current_stack().and_then(|s| s.active_layer) != prev_layer {
                // The picked keys are the other layer's.
                self.selected_keys.clear();
            }
            if rpc_res.is_ok()
                && self.preset_drawer.expanded
                && matches!(req.method.as_str(), "save_mesh_preset" | "save_anim_preset")
            {
                let _ = self.preset_drawer.store.refresh_index();
            }

            match rpc_res {
                Ok(result) => {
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
        self.edit_run = None;
        self.track_side_edits();
        resp
    }

    fn handle_capture_viewport_rpc(
        &self,
        id: u64,
        params: &serde_json::Value,
        render_state: Option<&egui_wgpu::RenderState>,
    ) -> RpcResponse {
        self.capture_rpc(id,params,render_state,false)
    }
    fn capture_rpc(&self,id:u64,params:&serde_json::Value,render_state:Option<&egui_wgpu::RenderState>,inline:bool)->RpcResponse {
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
        let fail = |error| RpcResponse { id, ok: false, result: serde_json::Value::Null, error: Some(error) };
        let clip = match anim_core::overlay::capture_clip(params, self.active_stack, &self.stacks) {
            Ok(clip) => clip,
            Err(e) => return fail(e),
        };
        let stack = clip.and_then(|i| self.stacks.get(i));
        let gif = out_path.extension().is_some_and(|e| e.eq_ignore_ascii_case("gif"));
        let times = match anim_core::overlay::capture_times(params, gif, stack, self.play_time) {
            Ok(times) => times,
            Err(e) => return fail(e),
        };
        let w = params["width"].as_u64().unwrap_or(1280).clamp(64, 4096) as u32;
        let h = params["height"].as_u64().unwrap_or(720).clamp(64, 4096) as u32;

        let mut temp_renderer = ViewportRenderer::new(&rs.device, &rs.queue, w, h);
        if let Some(model) = &self.model {
            temp_renderer.upload_model(&rs.device, &rs.queue, model);
        }
        temp_renderer.upload_props(&rs.device, &rs.queue, &self.attached_props);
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
            prop_skins: Vec::new(),
            weight_bone: self.render_opts.weight_bone,
            shading_mode: self.render_opts.shading_mode,
            show_floor_shadow: self.render_opts.show_floor_shadow,
            show_wireframe: self.render_opts.show_wireframe,
            use_dqs: self.render_opts.use_dqs,
            floor_y: self.floor_y,
            // The AI checks fingers and twist bones in the picture, so a capture draws every bone.
            visible_bones: None,
        };
        let mut legend = Vec::new();
        if !params["clip"].is_null() {
            // Faint poses and trails from the open clip do not belong to the requested take.
            opts.ghost_poses.clear();
            opts.ghost_meshes.clear();
            opts.ghost_props.clear();
            opts.motion_trail.clear();
        }
        if let (Some(m), Some(st)) = (&self.model, stack) {
            match anim_core::capture_overlay(&m.skeleton, st, self.held_weapon(), params) {
                Ok(overlay) => {
                    crate::renderer::apply_capture_overlay(&mut opts, &overlay, &m.skeleton, Some(st), &self.attached_props, clip);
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
        let frames = times.iter().map(|&t| {
            // Only a plain shot of the open clip uses the unkeyed working pose.
            let (world_mats, skin_mats, pose) = match (&self.model, stack) {
                (Some(m), Some(st)) if gif || !params["clip"].is_null() || params["times"].is_array() => {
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
                let first = stack.filter(|_| params["fixed_view"] == true).map(|st| st.evaluate(&m.skeleton, 0.0));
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
            opts.prop_skins = prop_skins(&world_mats, &self.attached_props, clip, t);
            if let Some(m) = &self.model {
                temp_renderer.show_morphs(&rs.queue, m, stack, t);
            }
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
            temp_renderer.readback_rgba(&rs.device, &rs.queue)
        });
        if gif {
            if let Err(e) = crate::playblast::write_capture_gif(&out_path, frames, w as u16, h as u16, &times) {
                return fail(e);
            }
            return RpcResponse {
                id, ok: true, error: None,
                result: serde_json::json!({ "path": out_path.display().to_string(), "frames": times.len(), "from": times.first(), "to": times.last() }),
            };
        }
        let frames: Vec<_> = frames.collect();
        let cols = sheet_cols(frames.len());
        let rows = (frames.len() as u32).div_ceil(cols);
        let rgba = contact_sheet(&frames, w, h, cols);
        let (w, h) = (w * cols, h * rows);
        if inline {
            use base64::Engine;
            use image::ImageEncoder;
            let mut png=Vec::new();
            if let Err(e)=image::codecs::png::PngEncoder::new(&mut png).write_image(&rgba,w,h,image::ExtendedColorType::Rgba8){
                return fail(e.to_string());
            }
            if png.len()>2*1024*1024{return fail("PNG가 2MB를 넘습니다. 크기나 장수를 줄이세요.".into())}
            return RpcResponse{id,ok:true,error:None,result:serde_json::json!({"png_base64":base64::engine::general_purpose::STANDARD.encode(png),"times":times,"columns":cols,"legend":legend})}
        }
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
        self.chat.cancel();
        self.stash_parked_rooms();
        // Unsaved work stays in the autosave and is offered back on the next start. Kept even with
        // Auto Save off and after "don't save": this is the only copy.
        if self.has_unsaved_work() {
            if !self.restart_after_exit && !self.close_confirmed { let _ = self.stash_unsaved_work(None); }
        } else {
            self.remove_own_autosaves();
        }
        if self.restart_after_exit {
            updater::relaunch();
        }
    }

    /// Also runs while the window is minimized, when `ui` does not: an agent's call must not wait.
    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        self.drain_rpc_requests(ctx, frame.wgpu_render_state());
        self.chat_logic(ctx, frame.wgpu_render_state());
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
            self.pose_run_base = None;
        }
        self.tick_room_autosaves(&ctx);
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
        self.stage_preview = nla_pose;
        if let Some(clip) = nla_baked {
            let name = clip.name.clone();
            self.add_clips("NLA 클립 굽기", vec![LayerStack::from_base(clip)]);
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
            self.advance_playback(dt);
            ctx.request_repaint();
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
                        Some(from) => format!("{} {} ({from})", t("다른 동작에서 가져온 키", "Reassigned shortcut"), chord.text()),
                        None => format!("{} {}", t("지정한 단축키", "Assigned shortcut"), chord.text()),
                    };
                }
                // The key was an answer, not a command: nothing else may react to it.
                ctx.input_mut(|i| i.events.clear());
            }
        } else if !self.close_prompt && !self.overwrite_prompt {
            let in_tl = self.timeline_hovered && self.bottom_tab == BottomTab::Timeline && self.rig_ui.draft.is_none();
            if let Some(chord) = crate::shortcuts::command_chord(&ctx, unreal_rmb_flying) {
                let on_timeline = in_tl.then(|| self.prefs.shortcuts.find(chord, true)).flatten();
                if !on_timeline.is_some_and(|a| self.run_timeline_action(a, &ctx)) {
                    if let Some(a) = self.prefs.shortcuts.command(&ctx, chord) {
                        if self.rig_ui.draft.is_none() || matches!(a, Action::Help | Action::Save | Action::SaveAs | Action::Undo | Action::Redo) {
                            self.run_action(a, &ctx);
                        }
                    }
                }
            }
        }
        self.gizmo_cancelled_frame = false;

        // Top: mode switch, menus (things set once or used at the start and end), then the edit tools.
        egui::Panel::top("top_bar").show(ui, |ui| {
            if self.shown(Feature::Rooms) {
                self.room_tabs(ui);
            }
            self.simple_header(ui);
            self.draw_menu_bar(ui, frame.wgpu_render_state());
            ui.horizontal_wrapped(|ui| {
                if self.prefs.show_edit_tools {
                    self.draw_edit_tools(ui);
                    ui.separator();
                }
                if ui
                    .selectable_label(self.preset_drawer.expanded, t("프리셋", "Presets"))
                    .on_hover_text(
                        "저장해 둔 캐릭터와 동작을 모은 아래 서랍을 열거나 닫습니다. 서랍에서 끌어다 타임라인에 놓으면 동작이 들어갑니다. 닫으면 작은 그림이 차지하던 메모리를 비웁니다.",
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
                .default_size([600.0, 520.0])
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
                            .on_hover_text("지금 시각 앞뒤로 정한 프레임마다 흐린 모습을 보여 줍니다. 움직임이 고르게 이어지는지 볼 때 씁니다.")
                            .changed();
                        prefs_dirty |= ui
                            .selectable_value(
                                &mut self.ghost_settings.mode,
                                GhostStepMode::Keys,
                                t("키프레임", "Keys"),
                            )
                            .on_hover_text("키를 찍은 시각의 자세만 흐린 모습으로 보여 줍니다. 큰 자세들이 잘 이어지는지 볼 때 씁니다.")
                            .changed();
                    });
                    ui.separator();
                    prefs_dirty |= ui
                        .add(
                            egui::Slider::new(&mut self.ghost_settings.before_count, 0..=8).clamping(egui::SliderClamping::Edits)
                                .text(t("이전 잔상 수", "Before")),
                        )
                        .on_hover_text("지금보다 앞 시각의 흐린 모습을 몇 개 보일지 정합니다.")
                        .changed();
                    prefs_dirty |= ui
                        .add(
                            egui::Slider::new(&mut self.ghost_settings.after_count, 0..=8).clamping(egui::SliderClamping::Edits)
                                .text(t("이후 잔상 수", "After")),
                        )
                        .on_hover_text("지금보다 뒤 시각의 흐린 모습을 몇 개 보일지 정합니다.")
                        .changed();
                    if self.ghost_settings.mode == GhostStepMode::Frames {
                        prefs_dirty |= ui
                            .add(
                                egui::Slider::new(&mut self.ghost_settings.frame_step, 1..=15).clamping(egui::SliderClamping::Edits)
                                    .text(t("프레임 간격", "Frame step")),
                            )
                            .on_hover_text("흐린 모습 사이의 프레임 간격입니다. 2면 2프레임마다 하나씩 보입니다.")
                            .changed();
                    }
                    prefs_dirty |= ui
                        .add(
                            egui::Slider::new(&mut self.ghost_settings.opacity, 0.10..=0.85).clamping(egui::SliderClamping::Edits)
                                .fixed_decimals(2)
                                .text(t("진하기", "Opacity")),
                        )
                        .on_hover_text("클수록 잔상이 진하게 보입니다. 멀어질수록 자동으로 더 옅어집니다.")
                        .changed();
                    ui.separator();
                    prefs_dirty |= ui
                        .checkbox(&mut self.ghost_settings.show_mesh, t("반투명 메쉬 잔상", "Mesh ghosts"))
                        .on_hover_text("캐릭터 겉모습을 반투명한 색으로 겹쳐 보여 줍니다. 몸 전체의 흐름을 볼 때 씁니다.")
                        .changed();
                    prefs_dirty |= ui
                        .checkbox(&mut self.ghost_settings.show_bones, t("본 라인 잔상", "Bone line ghosts"))
                        .on_hover_text("뼈대 선만 흐리게 겹쳐 보여 줍니다. 화면이 덜 복잡해 관절의 길을 보기 좋습니다.")
                        .changed();
                    prefs_dirty |= ui
                        .checkbox(
                            &mut self.ghost_settings.selected_subtree_only,
                            t("선택 본 하위만 (본 잔상)", "Selected bones and below only (bone lines)"),
                        )
                        .on_hover_text("켜면 고른 본과 그 아래에 달린 본의 흐린 뼈대만 보여 줍니다. 팔 하나처럼 한 부분만 볼 때 씁니다.")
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
                self.save_view_defaults();
            }
        }

        self.draw_status_bar(ui, &ctx);

        // Bottom timeline / graph editor panel (resizable upward!)
        if !self.basic() && !self.prefs.show_timeline {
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
        if self.basic() || self.prefs.show_timeline {
            egui::Panel::bottom("timeline_bar")
                .resizable(true)
                .default_size(265.0)
                .min_size(bottom_min)
                .max_size((ui.available_height() - middle_min).clamp(bottom_min, 640.0))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.selectable_value(&mut self.bottom_tab, BottomTab::Timeline, t("타임라인", "Timeline"))
                            .on_hover_text("시간 막대와 키를 보고 옮기는 타임라인을 엽니다. 위쪽 경계를 끌면 높이를 키울 수 있습니다.");
                        if self.shown(Feature::GraphEditor) {
                            ui.selectable_value(&mut self.bottom_tab, BottomTab::GraphEditor, t("커브 편집", "Graph Editor"))
                                .on_hover_text("고른 본의 위치·회전·크기가 시간에 따라 바뀌는 모습을 선 그래프로 보고 고칩니다. 빠르기와 부드러움을 섬세하게 다듬을 때 씁니다.");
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

        let chat_replaces = self.chat_panel(ui);
        // Right panel: Layers & Pose | Physics | Studio Tools (resizable & scrollable)
        let mut pending_physics_action: Option<PhysicsUiAction> = None;
        let mut pending_bone_edit: Option<BoneEdit> = None;
        let mut pending_prod_action: Option<ProductionUiAction> = None;
        let mut pending_rig_action: Option<RigUiAction> = None;
        if chat_replaces!=Some(false) && (self.basic() || self.prefs.show_right_panel) {
            egui::Panel::right("layers_panel")
                .resizable(true)
                .default_size(335.0)
                .min_size(235.0)
                .show(ui, |ui| {
                    if self.basic() { self.simple_cards(ui, frame.wgpu_render_state()); return; }
                    let rigging = self.rig_ui.draft.is_some() || self.rig_ui.paint;
                    let boneless = self.model.as_ref().is_some_and(|m| m.skeleton.bones.is_empty());
                    let polish = [
                        Feature::ClipCleanup,
                        Feature::Humanize,
                        Feature::MotionQuality,
                        Feature::MotionAssist,
                        Feature::StyleAi,
                        Feature::FootLock,
                        Feature::ClipStitch,
                    ];
                    let pin_tab_on = self.shown(Feature::PoseTools) || self.shown(Feature::LiveConstraints);
                    let physics_tab_on = self.shown(Feature::PhysicsTab)
                        || self.shown(Feature::AutoPhysics)
                        || self.shown(Feature::TerrainBlocks);
                    // In the order the work goes. Rig is used once, so it shows only while it is
                    // open (File > 리그 만들기) or the mesh has no bones yet.
                    let tabs: Vec<_> = [
                        (self.shown(Feature::PoseTools), RightPanelTab::Pose, t("포즈", "Pose"), "부위별 FK/IK, 바닥, 그림 고르기, 손 모양, 등·꼬리 굽히기, 포즈 복사와 보관, 과장/완화"),
                        (pin_tab_on, RightPanelTab::Pin, t("고정", "Pin"), "구간 동안 손·발 제자리에 고정, 실시간 목표점·발 구르기·바라보기·따라갈 대상 바꾸기"),
                        (self.shown(Feature::FacialAudio), RightPanelTab::Face, t("얼굴", "Face"), "얼굴 표정, 소리 불러오기, 자동 입 모양 맞추기, 자동 눈 깜빡임"),
                        (polish.iter().any(|f| self.shown(*f)), RightPanelTab::Polish, t("다듬기", "Polish"), "클립 정리, 자연스럽게, 늦게 따라오기, 앞뒤 키 섞기, 타격 멈춤, 스타일 바꾸기, 사이 동작, 발 붙이기, 클립 잇기"),
                        (physics_tab_on, RightPanelTab::Physics, t("물리", "Physics"), "스프링, 점프·착지, 래그돌, 몸 뚫림 막기, 무기 관성, 전신 물리 보정, 지형 블록"),
                        (self.shown(Feature::StudioTab), RightPanelTab::Props, t("소품", "Props"), "무기·소품 붙이기와 양손 잡기"),
                        (true, RightPanelTab::Review, t("검수", "Review"), "동작 점수와 의도 읽기, 적 위치와 무기 궤적 보기, 장르별 진단, 두 클립 비교"),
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
                        RightPanelTab::Pin => {
                            egui::ScrollArea::vertical()
                                .id_salt("pin_panel_scroll")
                                .auto_shrink([false, false])
                                .show(ui, |ui| self.draw_pin_panel(ui));
                        }
                        RightPanelTab::Face => {
                            egui::ScrollArea::vertical()
                                .id_salt("face_panel_scroll")
                                .auto_shrink([false, false])
                                .show(ui, |ui| self.draw_face_panel(ui));
                        }
                        RightPanelTab::Physics => {
                            let selected = self.effective_selected_bones();
                            egui::ScrollArea::vertical()
                                .id_salt("physics_panel_scroll")
                                .show(ui, |ui| {
                                    if self.shown(Feature::PhysicsTab) {
                                        pending_physics_action = draw_physics_panel(
                                            ui,
                                            &mut self.physics_ui,
                                            self.model.as_ref().map(|m| &m.skeleton),
                                            has_stack_now,
                                            &selected,
                                            &range_note,
                                        );
                                    }
                                    if self.shown(Feature::AutoPhysics) {
                                        ui.separator();
                                        ui.collapsing(t("전신 물리 보정", "Full-Body Physics"), |ui| {
                                            egui::Grid::new("autophysics_grid")
                                                .num_columns(3)
                                                .spacing([6.0, 3.0])
                                                .show(ui, |ui| {
                                                    grid_slider(ui, t("반영 세기", "Blend"), &mut self.auto_physics_cfg.blend, 0.0..=1.0, egui::SliderClamping::Edits, Some(2), false, "", "보정을 얼마나 넣을지 정합니다. 0이면 원래 동작 그대로, 1이면 보정을 모두 넣습니다.");
                                                    grid_slider(ui, t("가속 기울기", "Lean"), &mut self.auto_physics_cfg.lean_strength, 0.0..=1.5, egui::SliderClamping::Edits, Some(2), false, "", "출발하거나 급히 멈출 때 윗몸이 앞뒤로 쏠리는 정도입니다. 클수록 많이 기울어집니다.");
                                                    grid_slider(ui, t("균형 보정", "Balance"), &mut self.auto_physics_cfg.balance_strength, 0.0..=1.0, egui::SliderClamping::Edits, Some(2), false, "", "딛고 선 발 위로 몸의 무게가 오게 몸을 당겨 줍니다. 넘어질 듯한 자세를 바로잡을 때 올립니다.");
                                                    grid_slider(ui, t("무기 무게", "Weapon"), &mut self.auto_physics_cfg.weapon_mass_kg, 0.0..=25.0, egui::SliderClamping::Edits, Some(1), false, "kg", "손에 든 무기의 무게입니다. 무거울수록 휘두를 때 몸이 반대쪽으로 버티며 균형을 잡습니다.");
                                                });
                                            ui.add_space(4.0);
                                            if ui
                                                .add_enabled(has_stack_now && self.model.is_some(), egui::Button::new(t("전신 물리 보정 레이어 만들기", "Apply Full-Body Physics")))
                                                .on_hover_text("공중에서는 자연스럽게 떨어지고, 땅에서는 균형을 잡고, 출발·멈춤에서 몸이 쏠리게 고쳐 새 레이어로 얹습니다. 원래 키는 그대로 남습니다.")
                                                .on_disabled_hover_text("먼저 모델과 클립을 여세요.")
                                                .clicked()
                                            {
                                                if let Some(skel) = self.model.as_ref().map(|m| m.skeleton.clone()) {
                                                    self.auto_physics_cfg.floor_y = self.floor_y;
                                                    let cfg = self.auto_physics_cfg;
                                                    self.record_history("전신 물리 보정");
                                                    let r = self
                                                        .current_stack_mut()
                                                        .map(|st| bake_auto_physics_to_layer(&skel, st, &cfg, KEY_EPS));
                                                    match r {
                                                        Some(Ok(n)) => {
                                                            self.sync_working_pose();
                                                            self.status_msg = if n > 0 {
                                                                format!("전신 물리 보정 레이어 생성 완료 (키 {n}개)")
                                                            } else {
                                                                "이 설정으로는 바뀌는 곳이 없어 레이어를 만들지 않았습니다.".to_string()
                                                            };
                                                        }
                                                        Some(Err(e)) => self.status_msg = e,
                                                        None => {}
                                                    }
                                                }
                                            }
                                        })
                                        .header_response
                                        .on_hover_text("몸이 무게를 가진 것처럼 보이게 한 번에 고칩니다. 공중에서는 자연스럽게 떨어지고, 땅에서는 균형을 잡고, 출발·멈춤에서 몸이 쏠립니다. 동작이 둥둥 떠 보일 때 씁니다.");
                                    }
                                    if self.shown(Feature::TerrainBlocks) {
                                        ui.collapsing(format!("{} ({})", t("지형 블록 (계단 · 경사로 · 벽)", "Terrain Blocks"), self.terrain_blocks.len()), |ui| {
                                            ui.horizontal_wrapped(|ui| {
                                                for (lbl, tip, kind) in [
                                                    (t("+ 계단", "+ Stairs"), "화면에 계단을 놓습니다. 발이 계단을 제대로 밟는지 볼 때 씁니다.", TerrainKind::Stairs),
                                                    (t("+ 경사로", "+ Slope"), "화면에 비탈길을 놓습니다. 비탈을 걷는 동작을 볼 때 씁니다.", TerrainKind::Slope),
                                                    (t("+ 상자", "+ Box"), "화면에 상자를 놓습니다. 올라타거나 뛰어넘는 동작을 볼 때 씁니다.", TerrainKind::Box),
                                                    (t("+ 벽", "+ Wall"), "화면에 벽을 놓습니다. 벽을 짚거나 차는 동작을 볼 때 씁니다.", TerrainKind::Wall),
                                                ] {
                                                    if ui.small_button(lbl).on_hover_text(tip).clicked() {
                                                        self.terrain_blocks.push(TerrainBlock::preset(kind));
                                                    }
                                                }
                                            });
                                            ui.checkbox(&mut self.terrain_adapt_live, t("지형에 맞춰 발 높이 자동 조절", "Auto Foot Terrain Adapt"))
                                                .on_hover_text("켜면 캐릭터가 계단이나 비탈 위를 지날 때 발이 그 표면 위에 올라가게 높이를 맞춥니다. 평지에서 만든 걷기를 계단에서 볼 때 씁니다.");
                                            let mut rem = None;
                                            for (ti, blk) in self.terrain_blocks.iter_mut().enumerate() {
                                                ui.group(|ui| {
                                                    ui.horizontal(|ui| {
                                                        ui.strong(&blk.name);
                                                        if ui.small_button("×").on_hover_text("이 지형을 화면에서 치웁니다.").clicked() {
                                                            rem = Some(ti);
                                                        }
                                                    });
                                                    egui::Grid::new(("terrain_blk_grid", ti))
                                                        .num_columns(3)
                                                        .spacing([6.0, 2.0])
                                                        .show(ui, |ui| {
                                                            grid_slider(ui, t("앞뒤 자리", "Pos Z"), &mut blk.center.z, -5.0..=5.0, egui::SliderClamping::Never, Some(2), false, "m", "지형을 캐릭터 앞이나 뒤로 옮깁니다.");
                                                            grid_slider(ui, t("높이", "Height"), &mut blk.size.y, 0.1..=5.0, egui::SliderClamping::Edits, Some(2), false, "m", "지형의 높이입니다.");
                                                        });
                                                });
                                            }
                                            if let Some(ri) = rem {
                                                self.terrain_blocks.remove(ri);
                                            }
                                        })
                                        .header_response
                                        .on_hover_text("화면에 계단, 비탈, 상자, 벽을 놓습니다. 캐릭터가 그 위를 밟고 움직이는 모습을 볼 때 씁니다. 내보내는 파일에는 들어가지 않습니다.");
                                    }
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
                                        if self.shown(Feature::MotionQuality) {
                                            let fps = self.current_stack().map_or(60.0, |s| s.fps() as f64);
                                            let dur = self.current_stack().map_or(1.0, |s| s.duration());
                                            let q_layers = self
                                                .current_stack()
                                                .map(anim_core::motion_quality::quality_layers_summary)
                                                .unwrap_or_default();
                                            let skel = self.model.as_ref().map(|m| &m.skeleton);
                                            let mq_act = draw_expert_quality_panel(
                                                ui,
                                                &mut self.motion_quality_ui,
                                                skel,
                                                &self.attached_props,
                                                has_stack_now,
                                                fps,
                                                self.play_time,
                                                dur,
                                                &self.render_opts.selected_bones,
                                                &q_layers,
                                            );
                                            if let Some(act) = mq_act {
                                                self.handle_motion_quality_ui_action(act);
                                            }
                                            ui.separator();
                                        }
                                        if self.shown(Feature::MotionAssist) {
                                            self.draw_polish_assist_sections(ui);
                                            ui.separator();
                                        }
                                        if self.shown(Feature::StyleAi) {
                                            self.draw_style_ai_sections(ui);
                                            ui.separator();
                                        }
                                    }
                                    if props_tab && self.shown(Feature::PropGrip) {
                                        self.prop_panel(ui);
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
        if chat_replaces!=Some(true) && (self.basic() || self.prefs.show_outliner) {
            egui::Panel::left("outliner_panel")
                .resizable(true)
                .default_size(270.0)
                .min_size(185.0)
                .show(ui, |ui| {
                    if self.basic() { self.simple_picker(ui); return; }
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
        self.tick_fixes(&ctx);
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
        self.mesh_identity = Default::default();
        if let Some(rs) = rs {
            self.window.as_mut().unwrap().renderer.upload_model(&rs.device, &rs.queue, model);
        } else {
            self.model_upload = true;
        }
        let label = if matches!(edit, BoneEdit::Add { .. }) { "본 추가" } else { "본 삭제" };
        self.record_project(label, UndoStep::Model(Box::new(before)));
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
            RigUiAction::SmoothWeights | RigUiAction::MirrorWeightsLr => {
                if let Some(m) = self.model.as_mut() {
                    let mut before: Vec<_> = m.primitives.iter().enumerate().flat_map(|(pi,p)|
                        p.vertices.iter().enumerate().map(move |(vi,v)| (pi,vi,v.joints,v.weights))).collect();
                    let (label,n) = if matches!(action,RigUiAction::SmoothWeights) {
                        ("전체 가중치 부드럽게", smooth_model_weights(m, 0.45))
                    } else {
                        ("가중치 L→R 대칭 복사", mirror_model_weights_lr(m))
                    };
                    before.retain(|&(pi,vi,j,w)| {
                        let v = &m.primitives[pi].vertices[vi];
                        (v.joints,v.weights) != (j,w)
                    });
                    if !before.is_empty() {
                        self.history.record(label, EditorStep::Project(UndoStep::Weights(before)));
                        self.bone_hulls = m.compute_bone_local_hulls();
                        self.mesh_identity = Default::default();
                        self.rig_ui.needs_upload = true;
                        self.rig_ui.unsaved = true;
                        self.rig_ui.rev += 1;
                    }
                    self.status_msg = format!("{label} 완료 (정점 {n}개)");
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
        self.mesh_identity = Default::default();
        if let Some(rs) = rs {
            self.window.as_mut().unwrap().renderer.upload_model(&rs.device, &rs.queue, model);
        } else {
            self.model_upload = true;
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
        self.record_project("리그 적용", UndoStep::Model(Box::new(before)));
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

            if !alt && response.drag_started_by(primary) {
                st.dragging = ctx.input(|i| i.pointer.press_origin()).and_then(pick);
                if st.dragging.is_some() {
                    st.selected = st.dragging;
                }
            }
            if let Some(i) = st.dragging {
                // Drag in the plane facing the camera through the joint; depth stays put.
                if let Some((o, d)) = response.interact_pointer_pos().and_then(ray) {
                    let denom = d.dot(view_dir);
                    if let Some(j) = draft.joints.get(i).filter(|_| denom.abs() > 1e-6) {
                        let to = o + d * ((j.pos - o).dot(view_dir) / denom);
                        let mirror_x = draft
                            .mirror_x
                            .unwrap_or((model.bounds_min.x + model.bounds_max.x) * 0.5);
                        draft.move_joint(i, to, st.mirror.then_some(mirror_x));
                    }
                }
                if response.drag_stopped() {
                    st.dragging = None;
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
                    self.mesh_identity = Default::default();
                    st.needs_upload = true;
                    st.unsaved = true;
                    st.rev += 1;
                }
                st.last_dab = Some(h);
                ctx.request_repaint();
            }
        }
        if stop {
            self.finish_weight_stroke();
        }
    }

    fn finish_weight_stroke(&mut self) {
        if let (Some(model),Some(before)) = (&self.model,self.rig_ui.stroke_before.take()) {
            let mut changed = Vec::new();
            for (pi, (prim, ws)) in model.primitives.iter().zip(before).enumerate() {
                for (vi, (v, (j, w))) in prim.vertices.iter().zip(ws).enumerate() {
                    if (v.joints, v.weights) != (j, w) {
                        changed.push((pi, vi, j, w));
                    }
                }
            }
            // A stroke that never touched the mesh has nothing to undo.
            if !changed.is_empty() {
                self.history.record("가중치 칠하기", EditorStep::Project(UndoStep::Weights(changed)));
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
                    .on_hover_text("본 목록의 모든 본을 펼칩니다.")
                    .clicked()
                {
                    set_bone_tree_open(ui.ctx(), n, true);
                }
                if ui
                    .small_button(t("접기", "Collapse"))
                    .on_hover_text("본 목록의 모든 본을 접습니다.")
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
                    if ui.button(t("삭제", "Delete")).on_hover_text("이 본을 지웁니다. 되돌리기(Ctrl+Z)로 다시 살릴 수 있습니다.").clicked() {
                        bone_edit = Some(BoneEdit::Remove { name });
                    }
                    if ui.button(t("취소", "Cancel")).on_hover_text("본을 지우지 않고 그대로 둡니다.").clicked() {
                        self.bone_remove_confirm = None;
                    }
                });
            }
        }
        ui.separator();

        let (outliner_shift, outliner_ctrl) = ui.ctx().input(|i| {
            (i.modifiers.shift, i.modifiers.ctrl || i.modifiers.command)
        });
        let mut clicks = TreeClicks { main_mark: self.main_joint_mark(), ..TreeClicks::default() };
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
        if let Some(value) = clicks.main_pick {
            self.set_main_joint_choice(value);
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
                    .on_hover_text(format!("고른 본이 화면 가운데 오게 카메라를 옮깁니다(단축키: {}).", self.prefs.shortcuts.text(Action::FocusBone)))
                    .clicked()
                {
                    self.focus_selected_bone();
                }
                if ui
                    .small_button(t("기본 자세로", "Reset"))
                    .on_hover_text(format!("고른 본의 위치·회전·크기를 처음 불러왔을 때의 기본 자세로 되돌립니다. 하나씩 되돌리려면 위치 {}, 회전 {}, 크기 {}를 누릅니다.", self.prefs.shortcuts.text(Action::ResetLocation), self.prefs.shortcuts.text(Action::ResetRotation), self.prefs.shortcuts.text(Action::ResetScale)))
                    .clicked()
                {
                    let _ = bi;
                    self.reset_transform_channels(true, true, true, false);
                }
            }
            if self.model.is_some()
                && ui
                    .small_button(t("전신 기본 자세로", "Reset All"))
                    .on_hover_text("지금 프레임의 온몸 자세를 처음 불러왔을 때의 기본 자세로 되돌립니다. 자세를 처음부터 다시 잡을 때 씁니다.")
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
                "★ {}개 본 선택됨 (화면 손잡이로 함께 조작 · 숫자 칸은 마지막에 고른 본 기준)",
                self.render_opts.selected_bones.len()
            ));
        }
        if let (Some(model), Some(bi)) = (&self.model, inspect_bone) {
            if let (Some(bone), Some(&cur_tf)) =
                (model.skeleton.bones.get(bi), self.working_pose.get(bi))
            {
                let body = read_body(&model.skeleton);
                let part_group = body.parts[bi];
                let ends = self.selected_pin_ends();
                let pin_tip = self.pin_tip();
                let mut toggle_pin = false;
                let cur_mode = self.kinematics.mode_for_bone(&model.skeleton, bi);
                let free = self.kinematics.free_move;
                ui.horizontal_wrapped(|ui| {
                    ui.label(&bone.name);
                    ui.small(format!("[{}]", part_name(part_group, body.four_legged)));
                    if ui
                        .selectable_label(!free && cur_mode == KinematicMode::Fk, "FK")
                        .on_hover_text("이 부위를 관절마다 직접 돌려 움직이게 합니다. 팔을 휘두르는 호처럼 관절의 각도가 중요할 때 씁니다.")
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
                        .on_hover_text("이 부위를 끝(손이나 발)을 끌어 움직이게 합니다. 팔꿈치와 무릎은 알아서 따라옵니다. 손발을 정확한 자리에 놓을 때 씁니다.")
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
                    if !ends.is_empty() {
                        let mut pinned = ends.iter().all(|e| self.kinematics.pinned.contains(e));
                        toggle_pin = ui.checkbox(&mut pinned, t("고정", "Pin"))
                            .on_hover_text(&pin_tip).on_disabled_hover_text(&pin_tip).changed();
                    }
                });
                if toggle_pin { self.toggle_pins(&ends); }
                let mut tf = cur_tf;
                let rot_id = egui::Id::unique(("bone rotation", bi, self.active_stack, self.current_stack().and_then(|s| s.active_layer), self.play_time.to_bits()));
                let mut deg = euler_deg(ui, rot_id, tf.rotation);
                let old_deg = deg;
                let mut any_changed = false;
                let mut rot_changed = false;

                egui::Grid::new(("bone_trs_grid", bi)).num_columns(3).spacing([6.0, 3.0]).show(ui, |ui| {
                    for (axis, (lbl, v)) in [
                        (t("위치 X", "Pos X"), &mut tf.translation.x),
                        (t("위치 Y", "Pos Y"), &mut tf.translation.y),
                        (t("위치 Z", "Pos Z"), &mut tf.translation.z),
                    ]
                    .into_iter()
                    .enumerate()
                    {
                        any_changed |= grid_slider_around(
                            ui,
                            egui::Id::unique(("bone_pos_slider", bi, axis)),
                            lbl,
                            v,
                            1.0,
                            3,
                            "m",
                            "부모 본을 기준으로 이 본의 위치를 옮깁니다. 끝까지 끌어도 값이 튀지 않습니다.",
                        )
                        .changed();
                    }
                    for (axis, lbl) in [(0usize, t("회전 X", "Rot X")), (1, t("회전 Y", "Rot Y")), (2, t("회전 Z", "Rot Z"))] {
                        let r = grid_slider(
                            ui,
                            lbl,
                            &mut deg[axis],
                            -180.0..=180.0,
                            egui::SliderClamping::Never,
                            Some(1),
                            false,
                            "°",
                            "이 본의 각도를 돌립니다. 관절 제한이 켜져 있으면 실제로 안 되는 각도에서 멈춥니다.",
                        );
                        if r.changed() {
                            rot_changed = true;
                            any_changed = true;
                        }
                    }
                    for (lbl, v) in [
                        (t("크기 X", "Scale X"), &mut tf.scale.x),
                        (t("크기 Y", "Scale Y"), &mut tf.scale.y),
                        (t("크기 Z", "Scale Z"), &mut tf.scale.z),
                    ] {
                        any_changed |= grid_slider(
                            ui,
                            lbl,
                            v,
                            0.05..=10.0,
                            egui::SliderClamping::Edits,
                            Some(3),
                            true,
                            "x",
                            "이 본의 크기를 키우거나 줄입니다. 기본값은 1.0입니다.",
                        )
                        .changed();
                    }
                });

                if any_changed {
                    self.stop_playing();
                    self.ensure_active_stack();
                    self.record_run(("bone trs", bi), "본 위치·회전·크기");
                    if let Some(skel) = self.model.as_ref().map(|m| m.skeleton.clone()) {
                        let stopped = self.working_pose[bi];
                        let stopped_deg = euler_deg(ui, rot_id, stopped.rotation);
                        for axis in 0..3 {
                            if tf.translation[axis] == cur_tf.translation[axis] { tf.translation[axis] = stopped.translation[axis]; }
                            if tf.scale[axis] == cur_tf.scale[axis] { tf.scale[axis] = stopped.scale[axis]; }
                            if deg[axis] == old_deg[axis] { deg[axis] = stopped_deg[axis]; }
                        }
                        tf.rotation = if rot_changed { keep_euler(ui, rot_id, deg) } else { stopped.rotation };
                        let mut next = self.working_pose.clone();
                        next[bi] = tf;
                        let mut next = self.with_symmetry(&skel, &self.working_pose, next, &[bi], bi);
                        self.hold_joint_limits(&skel, &mut next);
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

    /// Shows how far one bone may turn, read the body's way (bend, the wrong way, side, twist), and lets the user change it.
    /// Undo needs nothing here: the ranges are part of `Side`, which records each change by itself.
    fn draw_joint_limit_editor(&mut self, ui: &mut egui::Ui, bi: usize) {
        let Some(model) = &self.model else { return };
        if bi >= model.skeleton.bones.len() {
            return;
        }
        let grip = self.held_weapon().map(|w| w.0);
        let info = anim_core::anatomy::limit_info(&model.skeleton, bi, grip, Some(&self.working_pose));
        let name = &info.bone_name;
        let custom = info.anatomical_limit.is_some() || anim_core::joint_limit_overrides().contains_key(name);
        let disabled = t("본을 고르면 이 관절의 한도를 바꿀 수 있습니다.", "Select a bone to change its limits.");
        egui::CollapsingHeader::new(t("관절 각도 제한", "Joint Limit"))
            .id_salt("joint_limit_editor")
            .show(ui, |ui| {
                ui.small(if !self.kinematics.apply_limits {
                    t(
                        "포즈 탭에서 관절 제한을 켜야 새 편집에 적용됩니다.",
                        "Enable Joint Limits in Pose to constrain new edits.",
                    )
                } else if info.anatomical_limit.is_some_and(|a| a.is_free()) {
                    t("이 관절은 자유롭게 움직입니다.", "This joint is free.")
                } else if info.mapped && info.user_limit.is_none() {
                    t(
                        "기본 자세와 뼈 방향으로 잽니다. 바꾼 값만 프로젝트에 저장합니다.",
                        "Measured from the bind pose. Only edited limits override the defaults.",
                    )
                } else if info.source == "leg" {
                    t(
                        "동물 다리는 거꾸로 접히는 쪽만 막습니다. 직접 지정하면 본의 축을 씁니다.",
                        "Animal legs stop reverse bending. Custom values use local axes.",
                    )
                } else {
                    t(
                        "본의 기본 자세에서 X·Y·Z 축으로 잽니다.",
                        "Measured along local X, Y and Z from the bind pose.",
                    )
                });
                let mut values = info.values();
                let mut changed = 0u8;
                ui.spacing_mut().slider_width = (ui.available_width() * 0.32).clamp(42., 112.);
                egui::Grid::new(("joint_limit_grid", bi)).num_columns(4).spacing([5., 3.]).show(ui, |ui| {
                    for (i, value) in values.iter_mut().enumerate() {
                        let label = if info.mapped {
                            let ko = info.axes[i];
                            let en = match ko {
                                "앞으로 내밈" => "Forward", "위로 으쓱" => "Raise", "뒤로 당김" => "Back", "아래로 내림" => "Lower",
                                "손바닥 쪽으로 굽힘" => "Palm", "손등 쪽으로 젖힘" => "Back of hand",
                                "엄지 쪽으로 꺾음" => "Thumb", "새끼손가락 쪽으로 꺾음" => "Little finger",
                                "왼쪽으로 기욺" => "Left", "오른쪽으로 기욺" => "Right",
                                "옆으로 꺾임" => if i==1 {"Side +"} else {"Side −"},
                                _ => ["Bend","Outward","Reverse","Inward","Twist +","Twist −"][i],
                            };
                            if ko == "옆으로 꺾임" {
                                t(if i == 1 { "옆 +" } else { "옆 −" }, en)
                            } else {
                                t(ko, en)
                            }
                        } else {
                            ["+X", "+Y", "−X", "−Y", "+Z", "−Z"][i]
                        };
                        let tip = format!(
                            "{} {}",
                            label,
                            t(
                                "방향으로 돌릴 수 있는 최대 각도입니다. 드래그하거나 숫자를 입력하세요.",
                                "sets the maximum angle in this direction. Drag or type a value."
                            )
                        );
                        ui.add_sized([ui.spacing().slider_width, 18.], egui::Label::new(label).wrap())
                            .on_hover_text(&tip)
                            .on_disabled_hover_text(disabled);
                        let s = ui
                            .add(
                                egui::Slider::new(value, 0.0..=180.)
                                    .show_value(false)
                                    .clamping(egui::SliderClamping::Edits),
                            )
                            .on_hover_text(&tip)
                            .on_disabled_hover_text(disabled);
                        let n = crate::lang::num_box(ui, value, 0.0..=180.)
                            .on_hover_text(&tip)
                            .on_disabled_hover_text(disabled);
                        if s.changed() || n.changed() {
                            changed |= 1 << i;
                        }
                        ui.label("°");
                        ui.end_row();
                    }
                });
                if changed != 0 {
                    anim_core::set_anatomical_limit_override(name, Some(info.edited(values, changed)));
                }
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add_enabled(custom, egui::Button::new(t("기본값으로", "Reset")).small())
                        .on_hover_text(t(
                            "이 관절에 직접 넣은 값을 지우고 기본 범위를 씁니다.",
                            "Restore the default range of this joint.",
                        ))
                        .on_disabled_hover_text(t("이미 기본값입니다.", "Already at the defaults."))
                        .clicked()
                    {
                        self.edit_run = None;
                        anim_core::set_joint_limit_override(name, None);
                        anim_core::set_anatomical_limit_override(name, None);
                    }
                    if ui
                        .small_button(t("제한 없음", "No Limit"))
                        .on_hover_text(t(
                            "이 관절만 자유롭게 돌립니다. 다른 관절의 제한은 유지합니다.",
                            "Free this joint only. Other joints keep their limits.",
                        ))
                        .on_disabled_hover_text(disabled)
                        .clicked()
                    {
                        self.edit_run = None;
                        anim_core::set_anatomical_limit_override(name, Some(anim_core::AnatomicalJointLimit::from_values([180.; 6], 0)));
                    }
                });
            })
            .header_response
            .on_hover_text(t(
                "선택한 관절의 방향별 최대 각도를 확인하고 바꿉니다.",
                "Inspect and change limits for this joint.",
            ))
            .on_disabled_hover_text(disabled);
    }

    fn layer_display_name(name: &str) -> String {
        match name {
            "Humanize" => t("자연스럽게", "Humanize").to_string(),
            "AutoPhysics" => t("전신 물리", "Full-Body Physics").to_string(),
            "StyleTransfer" => t("느낌 바꾸기", "Style").to_string(),
            "Constraints_Baked" => t("고정 합침", "Constraints Baked").to_string(),
            other => other.to_string(),
        }
    }

    fn switch_active_layer(&mut self, next: Option<usize>) {
        if self.current_stack().map(|s| s.active_layer) == Some(next) {
            return;
        }
        self.abandon_clip_edits(self.active_stack);
        if let Some(st) = self.current_stack_mut() {
            st.active_layer = next.filter(|&li| li < st.layers.len() && !st.is_layer_auto_fix(li));
        }
        self.selected_keys.clear();
        self.sync_working_pose();
    }

    fn cycle_layer(&mut self, delta: isize) {
        let Some(st) = self.current_stack() else {
            return;
        };
        let n = st.layers.len();
        if n == 0 {
            return;
        }
        // Order: 0 = Base (None), 1..=n = layers[0..n].
        let total = n + 1;
        let cur = match st.active_layer {
            None => 0usize,
            Some(li) if li < n => li + 1,
            Some(_) => 0usize,
        };
        let mut next_pos = ((cur as isize + delta).rem_euclid(total as isize)) as usize;
        while next_pos > 0 && st.is_layer_auto_fix(next_pos - 1) {
            next_pos = (next_pos as isize + delta).rem_euclid(total as isize) as usize;
        }
        let next = if next_pos == 0 { None } else { Some(next_pos - 1) };
        self.switch_active_layer(next);
    }

    fn draw_timeline_layer_controls(&mut self, ui: &mut egui::Ui) {
        let edited = |app: &Self| app.current_stack().map(|s| (s.active_layer, s.layers.len()));
        let before = edited(self);
        // Wrap the whole layer control group together onto the next row in narrow windows.
        const LAYER_GROUP_WIDTH: f32 = 600.0; // measured about 576 px at 1440x900
        // available_width() is the full row width in a wrapping layout; this is what is left of this row.
        let same_row = ui.available_size_before_wrap().x >= LAYER_GROUP_WIDTH;
        if !same_row {
            ui.end_row();
        }
        ui.horizontal(|ui| {
            if same_row {
                ui.separator();
            }
            ui.label(t("레이어", "Layer"))
                .on_hover_text("원본 동작을 건드리지 않고 위에 덧입힐 레이어를 고릅니다.");

            let has_model = self.model.is_some();
            let has_stack = self.active_stack.is_some();
            let num_layers = self.current_stack().map_or(0, |s| s.layers.len());
            if let Some(st) = self.current_stack_mut() {
                if let Some(li) = st.active_layer {
                    if li >= st.layers.len() || st.is_layer_auto_fix(li) {
                        st.active_layer = None;
                    }
                }
            }
            let active_layer = self.current_stack().and_then(|s| s.active_layer);
            let current_label = match (self.current_stack(), active_layer) {
                (Some(st), Some(li)) if li < st.layers.len() => Self::layer_display_name(&st.layers[li].name),
                (Some(_), None) => t("바탕", "Base").to_string(),
                _ => t("없음", "None").to_string(),
            };

            let can_cycle = has_stack && num_layers > 0;
            if ui
                .add_enabled(can_cycle, egui::Button::new("◀").small())
                .on_hover_text("아래쪽 레이어(또는 바탕)로 바꿉니다.")
                .on_disabled_hover_text("바꿀 추가 레이어가 없습니다. '+ 더하기'로 레이어를 먼저 만드세요.")
                .clicked()
            {
                self.cycle_layer(-1);
            }

            let mut pick_layer: Option<Option<usize>> = None;
            let mut layer_changed = false;
            crate::lang::pinned_combo("layer_select", crate::lang::name_tail(&current_label, 16), 118.0)
                .show_ui(ui, |ui| {
                    if let Some(idx) = self.active_stack {
                        let count = self.stacks[idx].layers.len();
                        let mut isolation = if count == 0 { None } else {
                            crate::constraints_ui::isolation_controls(ui, self.stacks[idx].layers.iter().any(|l| l.enabled_before_isolation.is_some()))
                        };
                        for li in (0..count).rev() {
                            if self.stacks[idx].is_layer_auto_fix(li) {
                                let hint = t("자동 보정 레이어는 직접 편집할 수 없습니다. 고치려면 '레이어 설정 ▼ > 일반 레이어로 바꾸기'를 누르세요.", "Use Layer Settings > Convert to regular layer to edit this layer.");
                                ui.horizontal(|ui| {
                                    if crate::constraints_ui::solo_button(ui) { isolation = Some(anim_core::layer::Isolation::Solo(li)); }
                                    ui.add_enabled(false, egui::Button::new(t("자동 보정", "Auto fix"))).on_hover_text(hint).on_disabled_hover_text(hint);
                                });
                                continue;
                            }
                            let is_active = self.stacks[idx].active_layer == Some(li);
                            let mode_tag = match self.stacks[idx].layers[li].mode {
                                LayerMode::Additive => t("더하기", "ADD"),
                                LayerMode::Override => t("덮어쓰기", "OVR"),
                            };
                            let mut enabled = self.stacks[idx].layers[li].enabled;
                            let disp = Self::layer_display_name(&self.stacks[idx].layers[li].name);
                            ui.horizontal(|ui| {
                                if ui
                                    .checkbox(&mut enabled, "")
                                    .on_hover_text("이 레이어 효과를 켜거나 끕니다.")
                                    .changed()
                                {
                                    if self.try_edit_layers_checked(idx, "레이어 켜기·끄기", |st| {
                                        st.layers[li].enabled = enabled;
                                        true
                                    }) {
                                        layer_changed = true;
                                    }
                                }
                                if ui
                                    .small_button(t("S", "S")).on_hover_text(t("단독 보기(솔로)로 바탕 위에 이 레이어만 켭니다.", "Solo this layer above the base.")).clicked() {
                                    isolation = Some(anim_core::layer::Isolation::Solo(li));
                                }
                                if ui
                                    .selectable_label(is_active, format!("{} · {mode_tag}", crate::lang::name_tail(&disp, 18)))
                                    .on_hover_text("누르면 이 레이어를 편집 대상으로 고릅니다. 목록은 다시 누르거나 Esc를 누를 때까지 열려 있습니다.")
                                    .clicked()
                                {
                                    pick_layer = Some(Some(li));
                                }
                            });
                        }
                        if let Some(op) = isolation {
                            if self.apply_layer_isolation(idx, op) {
                                layer_changed = true;
                            }
                        }
                        if count > 0 {
                            ui.separator();
                        }
                        let base_sel = self.stacks[idx].active_layer.is_none();
                        let base_name = self.stacks[idx].base.name.clone();
                        if ui
                            .selectable_label(base_sel, format!("{}: {}", t("바탕", "Base"), crate::lang::name_tail(&base_name, 20)))
                            .on_hover_text("원본 동작 자체를 직접 고칠 때 선택합니다.")
                            .clicked()
                        {
                            pick_layer = Some(None);
                        }
                    } else {
                        ui.weak(t("클립이 없습니다.", "No active clip."));
                    }
                })
                .response
                .on_hover_text(format!("{current_label}\n\n지금 편집할 레이어를 고릅니다. 펼쳐진 목록은 다시 누르거나 Esc를 누를 때까지 닫히지 않습니다."));

            if let Some(next_layer) = pick_layer {
                self.switch_active_layer(next_layer);
            }

            if ui
                .add_enabled(can_cycle, egui::Button::new("▶").small())
                .on_hover_text("위쪽 레이어로 바꿉니다.")
                .on_disabled_hover_text("바꿀 추가 레이어가 없습니다. '+ 더하기'로 레이어를 먼저 만드세요.")
                .clicked()
            {
                self.cycle_layer(1);
            }

            // Active layer weight slider
            let active_now = self.current_stack().and_then(|s| s.active_layer);
            ui.label(t("세기", "Weight"))
                .on_hover_text("고른 레이어가 캐릭터 동작에 얼마나 강하게 반영될지 조절합니다.");
            if let (Some(idx), Some(li)) = (self.active_stack, active_now) {
                if li < self.stacks[idx].layers.len() {
                    let mut weight = self.stacks[idx].layers[li].weight;
                    let r = ui
                        .scope(|ui| {
                            ui.spacing_mut().slider_width = 68.0;
                            ui.add(egui::Slider::new(&mut weight, 0.0..=1.0).clamping(egui::SliderClamping::Edits).fixed_decimals(2))
                        })
                        .inner
                        .on_hover_text("0이면 이 레이어가 보이지 않고, 1이면 100% 그대로 반영됩니다.");
                    if r.changed() {
                        let before_st = self.stacks[idx].clone();
                        let mut candidate = before_st.clone();
                        if weight.to_bits() != candidate.layers[li].weight.to_bits() {
                            candidate.layers[li].weight = weight;
                            candidate.layers[li].detach_managed_quality();
                        }
                        let skel = self.model.as_ref().map(|m| m.skeleton.clone());
                        match anim_core::motion_quality::sync_affected_quality_layers(
                            skel.as_ref(),
                            &before_st,
                            &mut candidate,
                            &self.attached_props,
                            &self.physics_ui.colliders,
                            self.kinematics.apply_limits,
                            Some(idx),
                        ) {
                            Ok(replayed) => {
                                self.record_run(("layer weight", li), "레이어 세기");
                                self.stacks[idx] = candidate;
                                if replayed {
                                    let rev = self.history.revision();
                                    self.quality_revs.insert(rev);
                                    self.history_checked = rev;
                                }
                                layer_changed = true;
                            }
                            Err(e) => {
                                self.status_msg = format!(
                                    "{}: {}",
                                    t("보정 레이어 변경 차단", "Layer weight blocked"),
                                    localize_quality_text(&e)
                                );
                            }
                        }
                    }
                }
            } else {
                let mut dummy = 1.0_f32;
                ui.add_enabled_ui(false, |ui| {
                    ui.spacing_mut().slider_width = 68.0;
                    ui.add(egui::Slider::new(&mut dummy, 0.0..=1.0).clamping(egui::SliderClamping::Edits).fixed_decimals(2))
                        .on_disabled_hover_text(if has_stack {
                            "바탕 동작은 항상 그대로 적용되므로 세기를 바꿀 수 없습니다. 추가한 레이어를 고르면 조절할 수 있습니다."
                        } else {
                            "먼저 모델과 클립을 여세요."
                        });
                });
            }

            if ui
                .add_enabled(has_model, egui::Button::new(t("+ 더하기", "+ Add")).small())
                .on_hover_text("원본 동작은 그대로 두고 위에 변화를 덧붙이는 새 레이어를 만듭니다. 기존 동작을 살짝 고칠 때 씁니다.")
                .on_disabled_hover_text("먼저 모델을 불러오세요.")
                .clicked()
            {
                self.abandon_clip_edits(self.active_stack);
                self.ensure_active_stack();
                self.record_history("더하기 레이어 추가");
                if let Some(st) = self.current_stack_mut() {
                    let n = st.layers.len() + 1;
                    st.add_layer(format!("{} {n}", t("더하기", "Additive")), LayerMode::Additive);
                }
                layer_changed = true;
            }

            let mut remove_idx: Option<usize> = None;
            let mut move_pair: Option<(usize, usize)> = None;
            let sel_bone = self.render_opts.selected_bone;

            sticky_menu(ui, t("레이어 설정 ▼", "Layer Settings ▼"), |ui| {
                if self.current_stack().is_some_and(|s| s.auto_fix_layer_index().is_some())
                    && simple::button(ui,t("일반 레이어로 바꾸기","Convert to regular layer"),t("보정한 동작을 남기고 자동 계산을 멈춰 직접 고칠 수 있게 합니다.","Keep the fixes and edit them manually.")) {
                    self.record_history(t("자동 보정 분리","Detach auto fix"));
                    self.current_stack_mut().unwrap().detach_auto_fix_layer();
                    self.simple.manual = true;
                    self.sync_working_pose();
                    return;
                }
                ui.set_min_width(240.0);
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(has_model, egui::Button::new(t("+ 덮어쓰기 레이어", "+ Override")).small())
                        .on_hover_text("아래 동작을 무시하고 새 자세로 덮어쓰는 레이어를 만듭니다. 팔이나 상체 동작을 완전히 새로 바꿀 때 씁니다.")
                        .on_disabled_hover_text("먼저 모델을 불러오세요.")
                        .clicked()
                    {
                        self.abandon_clip_edits(self.active_stack);
                        self.ensure_active_stack();
                        self.record_history("덮어쓰기 레이어 추가");
                        if let Some(st) = self.current_stack_mut() {
                            let n = st.layers.len() + 1;
                            st.add_layer(format!("{} {n}", t("덮어쓰기", "Override")), LayerMode::Override);
                        }
                        layer_changed = true;
                    }
                    let can_bake = self.current_stack().is_some_and(|s| !s.layers.is_empty());
                    if ui
                        .add_enabled(can_bake, egui::Button::new(t("바탕에 합치기", "Bake to Base")).small())
                        .on_hover_text("켜져 있는 모든 레이어를 원본 동작 하나로 합칩니다. 작업이 끝나고 정리할 때 씁니다.")
                        .on_disabled_hover_text("합칠 추가 레이어가 없습니다.")
                        .clicked()
                    {
                        self.abandon_clip_edits(self.active_stack);
                        self.record_history("레이어 합치기");
                        if let (Some(skel), Some(idx)) = (
                            self.model.as_ref().map(|m| m.skeleton.clone()),
                            self.active_stack,
                        ) {
                            self.stacks[idx].bake_to_base(&skel);
                            layer_changed = true;
                            self.status_msg = "레이어를 바탕 클립에 합쳤습니다.".to_string();
                        }
                    }
                });

                if self.shown(Feature::WorkRange)
                    && ui
                        .checkbox(
                            &mut self.prefs.fence_additive_to_range,
                            t("더하기 레이어는 작업 구간 안에서만 편집", "Additive edits stay inside work range"),
                        )
                        .on_hover_text("작업 구간을 정해 두면, 더하기 레이어에 키를 찍을 때 구간 밖 동작이 변하지 않도록 양끝을 자동으로 고정합니다.")
                        .changed()
                {
                    self.persist_ui_prefs();
                }

                ui.separator();

                let cur_active = self.current_stack().and_then(|s| s.active_layer);
                if let (Some(idx), Some(li)) = (self.active_stack, cur_active) {
                    let count = self.stacks[idx].layers.len();
                    if li < count {
                        let mut name = self.stacks[idx].layers[li].name.clone();
                        ui.horizontal(|ui| {
                            ui.label(t("이름", "Name"));
                            if ui
                                .add(egui::TextEdit::singleline(&mut name).desired_width(130.0))
                                .on_hover_text("이 레이어의 이름을 바꿉니다.")
                                .changed()
                            {
                                self.record_run(("layer name", li), "레이어 이름");
                                self.stacks[idx].layers[li].name = name;
                                self.stacks[idx].layers[li].detach_managed_quality();
                            }
                        });

                        ui.horizontal(|ui| {
                            ui.label(t("순서", "Order"));
                            if ui
                                .add_enabled(li + 1 < count, egui::Button::new(t("▲ 위로", "▲ Up")).small())
                                .on_hover_text("이 레이어가 더 나중에(위에서) 적용되도록 순서를 올립니다.")
                                .on_disabled_hover_text("이미 가장 위 레이어입니다.")
                                .clicked()
                            {
                                move_pair = Some((li, li + 1));
                            }
                            if ui
                                .add_enabled(li > 0, egui::Button::new(t("▼ 아래로", "▼ Down")).small())
                                .on_hover_text("이 레이어가 더 먼저(아래에서) 적용되도록 순서를 내립니다.")
                                .on_disabled_hover_text("이미 가장 아래 레이어입니다.")
                                .clicked()
                            {
                                move_pair = Some((li, li - 1));
                            }
                        });

                        let mask_len = self.stacks[idx].layers[li].bone_mask.len();
                        ui.horizontal_wrapped(|ui| {
                            let mask_txt = if mask_len == 0 {
                                t("적용 본: 전체", "Mask: all").to_string()
                            } else {
                                format!("{}: {mask_len}", t("적용 본", "Mask bones"))
                            };
                            ui.small(mask_txt);
                            if ui
                                .add_enabled(sel_bone.is_some(), egui::Button::new(t("선택한 본만", "Selected Only")).small())
                                .on_hover_text("고른 본과 그 아래에 달린 본(예: 상체나 오른팔)에만 이 레이어가 적용되게 합니다.")
                                .on_disabled_hover_text("먼저 적용할 본을 하나 이상 고르세요.")
                                .clicked()
                            {
                                if let Some(skel) = self.model.as_ref().map(|m| m.skeleton.clone()) {
                                    let mask = self.collect_selected_subtrees(&skel);
                                    if !mask.is_empty()
                                        && self.try_edit_layers_checked(idx, "레이어 적용 본", |st| {
                                            st.layers[li].bone_mask = mask;
                                            st.layers[li].detach_managed_quality();
                                            true
                                        })
                                    {
                                        layer_changed = true;
                                    }
                                }
                            }
                            if mask_len > 0
                                && ui
                                    .small_button(t("전체 본", "All Bones"))
                                    .on_hover_text("부위 제한을 풀어 몸 전체에 적용합니다.")
                                    .clicked()
                            {
                                if self.try_edit_layers_checked(idx, "레이어 적용 본 전체로", |st| {
                                    st.layers[li].bone_mask.clear();
                                    st.layers[li].detach_managed_quality();
                                    true
                                }) {
                                    layer_changed = true;
                                }
                            }
                        });

                        let range = self.stacks[idx].layers[li].active_range;
                        ui.horizontal_wrapped(|ui| {
                            let range_txt = match range {
                                Some((a, b)) => {
                                    let fps = f64::from(self.stacks[idx].fps().max(1.0));
                                    format!("{}: {} ~ {}", t("구간", "Range"), frames_txt(a, fps), frames_txt(b, fps))
                                }
                                None => t("구간: 전체", "Range: all").to_string(),
                            };
                            ui.small(range_txt)
                                .on_hover_text("이 구간 밖에서는 레이어가 꺼져 원래 동작이 그대로 보입니다.");
                            if ui
                                .small_button(t("작업 구간으로", "Use Work Range"))
                                .on_hover_text("타임라인의 작업 구간 안에서만 이 레이어가 켜지게 합니다.")
                                .clicked()
                            {
                                let (a, b) = (self.work_start.min(self.work_end), self.work_start.max(self.work_end));
                                if self.try_edit_layers_checked(idx, "레이어 구간", |st| {
                                    st.layers[li].active_range = Some((a, b));
                                    st.layers[li].detach_managed_quality();
                                    true
                                }) {
                                    layer_changed = true;
                                }
                            }
                            if range.is_some()
                                && ui
                                    .small_button(t("전체 구간", "Whole Clip"))
                                    .on_hover_text("구간 제한을 풀어 클립 처음부터 끝까지 적용합니다.")
                                    .clicked()
                            {
                                if self.try_edit_layers_checked(idx, "레이어 구간 전체로", |st| {
                                    st.layers[li].active_range = None;
                                    st.layers[li].detach_managed_quality();
                                    true
                                }) {
                                    layer_changed = true;
                                }
                            }
                        });

                        let key_count = self.stacks[idx].layers[li].weight_keys.len();
                        ui.horizontal_wrapped(|ui| {
                            ui.small(format!("{} {key_count}", t("세기 키", "Weight keys")))
                                .on_hover_text("시간에 따라 레이어가 서서히 켜지거나 꺼지게 하는 세기 점의 개수입니다.");
                            for (label, factor, tip) in [
                                ("0", 0.0_f32, "지금 프레임에 세기 0 점을 찍습니다. 레이어가 여기서 꺼진 상태가 됩니다."),
                                ("1", 1.0_f32, "지금 프레임에 세기 1 점을 찍습니다. 레이어가 완전히 켜진 상태가 됩니다."),
                            ] {
                                if ui.small_button(format!("{}{label}", t("세기 ", "W"))).on_hover_text(tip).clicked() {
                                    let t = self.play_time;
                                    if self.try_edit_layers_checked(idx, "세기 키", |st| {
                                        st.layers[li].set_weight_key(t, factor);
                                        true
                                    }) {
                                        layer_changed = true;
                                    }
                                }
                            }
                            if key_count > 0
                                && ui
                                    .small_button(t("세기 키 지우기", "Clear Keys"))
                                    .on_hover_text("찍어 둔 세기 점을 모두 지우고 고정 세기로 되돌립니다.")
                                    .clicked()
                            {
                                if self.try_edit_layers_checked(idx, "세기 키 지우기", |st| {
                                    st.layers[li].weight_keys.clear();
                                    st.layers[li].detach_managed_quality();
                                    true
                                }) {
                                    layer_changed = true;
                                }
                            }
                        });

                        ui.separator();
                        if ui
                            .small_button(t("이 레이어 지우기", "Delete Layer"))
                            .on_hover_text("지금 고른 레이어를 삭제합니다.")
                            .clicked()
                        {
                            remove_idx = Some(li);
                        }
                    }
                } else {
                    ui.small(t(
                        "지금은 바탕 동작이 선택되어 있습니다. 추가한 레이어를 고르면 이름·순서·적용 본·구간·세기 키를 바꿀 수 있습니다.",
                        "Base clip is selected. Pick an added layer to change its name, order, mask, range, or weight keys.",
                    ));
                }
            })
            .on_hover_text("덮어쓰기 레이어 추가, 이름, 순서, 적용 본, 구간, 세기 키, 바탕에 합치기, 삭제");

            if let Some((a, b)) = move_pair {
                if let Some(idx) = self.active_stack.filter(|&i| i < self.stacks.len()) {
                    if a < self.stacks[idx].layers.len() && b < self.stacks[idx].layers.len() {
                        if self.stacks[idx].is_layer_auto_fix(a) || self.stacks[idx].is_layer_auto_fix(b) {
                            return;
                        }
                        self.abandon_clip_edits(self.active_stack);
                        if self.try_edit_layers_checked(idx, "레이어 순서", |st| {
                            st.layers.swap(a, b);
                            if st.active_layer == Some(a) {
                                st.active_layer = Some(b);
                            } else if st.active_layer == Some(b) {
                                st.active_layer = Some(a);
                            }
                            true
                        }) {
                            layer_changed = true;
                        }
                    }
                }
            }
            if let Some(li) = remove_idx {
                if let Some(idx) = self.active_stack.filter(|&i| i < self.stacks.len()) {
                    self.abandon_clip_edits(self.active_stack);
                    if self.try_edit_layers_checked(idx, "레이어 지우기", |st| {
                        if li >= st.layers.len() {
                            return false;
                        }
                        st.remove_layer(li);
                        if st.active_layer.is_some_and(|i| st.is_layer_auto_fix(i)) {
                            st.active_layer = None;
                        }
                        true
                    }) {
                        layer_changed = true;
                    }
                }
            }
            if layer_changed {
                self.sync_working_pose();
            }
        });
        if edited(self) != before {
            // The selected keys were keys of the layer edited until now.
            self.selected_keys.clear();
        }
    }

    fn draw_humanize_section(&mut self, ui: &mut egui::Ui) {
        egui::CollapsingHeader::new(t("자연스럽게", "Humanize"))
            .id_salt("polish_humanize")
            .default_open(false)
            .show(ui, |ui| {
                ui.small("딱딱하게 찍힌 동작 전체에 숨쉬기·가감속·상체 지연을 한 번에 넣습니다. 결과는 '자연스럽게' 레이어에 들어가고 원본 키는 그대로입니다. 특정 꼬리·망토만 늦추려면 바로 아래의 '늦게 따라오기 (선택한 본)'을 쓰세요.");
                let c = &mut self.humanize_cfg;
                ui.checkbox(&mut c.smooth_spacing, t("가속·감속 넣기", "Smooth Spacing"))
                    .on_hover_text("움직임이 처음부터 끝까지 같은 속도로 가지 않고, 천천히 출발해서 천천히 멈추게 합니다.");
                ui.checkbox(&mut c.overlap, t("상체·팔 늦게 따라오기", "Upper-Body Overlap"))
                    .on_hover_text("척추 → 목 → 머리, 어깨 → 팔 → 손 순서로 몸통보다 조금씩 늦게 따라오게 합니다. 다리는 발이 미끄러지지 않게 건드리지 않습니다.");
                ui.checkbox(&mut c.life, t("숨쉬기·미세 흔들림", "Breathing & Sway"))
                    .on_hover_text("가만히 서 있을 때도 숨을 쉬며 몸과 팔이 아주 조금씩 흔들리게 합니다. 발은 제자리에 남습니다.");
                ui.checkbox(&mut c.detwin, t("양팔 어긋나게 움직이기", "Offset Left/Right Arms"))
                    .on_hover_text("오른팔이 왼팔보다 살짝 늦게 따라오게 해 양팔이 기계처럼 똑같이 움직이지 않게 합니다.");
                ui.checkbox(&mut c.seamless_loop, t("반복 동작에 맞추기", "Fit Seamless Loop"))
                    .on_hover_text("반복 재생할 동작이면 켜세요. 끝과 처음이 끊기지 않게 흔들림을 맞춥니다.");

                egui::Grid::new("humanize_grid")
                    .num_columns(3)
                    .spacing([6.0, 3.0])
                    .show(ui, |ui| {
                        ui.add_enabled_ui(c.overlap, |ui| {
                            ui.label(t("관절 늦춤", "Delay"))
                                .on_hover_text("관절이 하나 멀어질수록 몇 프레임씩 늦어질지 정합니다.")
                                .on_disabled_hover_text("위에서 '상체·팔 늦게 따라오기'를 켜면 조절할 수 있습니다.");
                        });
                        ui.add_enabled_ui(c.overlap, |ui| {
                            ui.add(egui::Slider::new(&mut c.overlap_frames, 0.0..=3.0).clamping(egui::SliderClamping::Edits).fixed_decimals(2))
                                .on_hover_text("관절이 하나 멀어질수록 몇 프레임씩 늦어질지 정합니다.")
                                .on_disabled_hover_text("위에서 '상체·팔 늦게 따라오기'를 켜면 조절할 수 있습니다.");
                        });
                        ui.label(t("프레임/관절", "F/joint"));
                        ui.end_row();

                        ui.add_enabled_ui(c.life, |ui| {
                            ui.label(t("숨쉬기 세기", "Sway"))
                                .on_hover_text("숨쉬기와 흔들림의 크기입니다. 1.0이 자연스러운 기본 크기입니다.")
                                .on_disabled_hover_text("위에서 '숨쉬기·미세 흔들림'을 켜면 조절할 수 있습니다.");
                        });
                        ui.add_enabled_ui(c.life, |ui| {
                            ui.add(egui::Slider::new(&mut c.life_strength, 0.0..=3.0).clamping(egui::SliderClamping::Edits).fixed_decimals(2))
                                .on_hover_text("숨쉬기와 흔들림의 크기입니다. 1.0이 자연스러운 기본 크기입니다.")
                                .on_disabled_hover_text("위에서 '숨쉬기·미세 흔들림'을 켜면 조절할 수 있습니다.");
                        });
                        ui.label("");
                        ui.end_row();

                        ui.add_enabled_ui(c.detwin, |ui| {
                            ui.label(t("양팔 시차", "Arm offset"))
                                .on_hover_text("오른팔이 왼팔보다 몇 프레임 늦게 움직일지 정합니다.")
                                .on_disabled_hover_text("위에서 '양팔 어긋나게 움직이기'를 켜면 조절할 수 있습니다.");
                        });
                        ui.add_enabled_ui(c.detwin, |ui| {
                            ui.add(egui::Slider::new(&mut c.detwin_frames, 0.0..=8.0).clamping(egui::SliderClamping::Edits).fixed_decimals(1))
                                .on_hover_text("오른팔이 왼팔보다 몇 프레임 늦게 움직일지 정합니다.")
                                .on_disabled_hover_text("위에서 '양팔 어긋나게 움직이기'를 켜면 조절할 수 있습니다.");
                        });
                        ui.label(t("프레임", "F"));
                        ui.end_row();

                        grid_slider(
                            ui,
                            t("무작위 값", "Seed"),
                            &mut c.seed,
                            0..=100,
                            egui::SliderClamping::Never,
                            Some(0),
                            false,
                            "",
                            "흔들리는 모양을 바꿉니다. 같은 동작을 여러 캐릭터가 쓸 때 숫자를 다르게 주면 똑같이 움직이지 않습니다.",
                        );
                    });

                ui.add_space(4.0);
                let ready = self.model.is_some() && self.active_stack.is_some();
                if !ui
                    .add_enabled(ready, egui::Button::new(t("자연스럽게 적용", "Apply Humanize")))
                    .on_hover_text("위 설정대로 '자연스럽게' 레이어를 만들어 얹습니다. 다시 누르면 새로 덮어쓰고, 세기는 아래 타임라인의 레이어 세기로도 줄일 수 있습니다.")
                    .on_disabled_hover_text("먼저 모델과 클립을 여세요.")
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
            })
            .header_response
            .on_hover_text("딱딱한 키포즈 동작에 숨쉬기·가감속·상체 지연을 넣어 사람처럼 자연스럽게 풀어 줍니다.");
    }

    fn draw_cleanup_section(&mut self, ui: &mut egui::Ui) {
        egui::CollapsingHeader::new(t("클립 정리", "Clip Cleanup"))
            .id_salt("polish_cleanup")
            .default_open(true)
            .show(ui, |ui| {
                let has_stack = self.active_stack.is_some();
                self.range_note(ui);
                let ranged = self.work_range_on();

                egui::Grid::new("cleanup_speed_grid")
                    .num_columns(3)
                    .spacing([6.0, 3.0])
                    .show(ui, |ui| {
                        grid_slider(
                            ui,
                            t("빠르기", "Speed"),
                            &mut self.cleanup_speed,
                            0.1..=10.0,
                            egui::SliderClamping::Edits,
                            Some(2),
                            true,
                            t("배", "x"),
                            "속도 바꾸기에서 동작을 몇 배 빠르게(2.0) 또는 느리게(0.5) 만들지 정합니다.",
                        );
                    });
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add_enabled(has_stack && ranged, egui::Button::new(t("구간만 남기기", "Trim")))
                        .on_hover_text("작업 구간만 남기고 앞뒤를 잘라냅니다. 레이어와 마커도 함께 잘립니다.")
                        .on_disabled_hover_text("클립과 타임라인의 작업 구간이 필요합니다.")
                        .clicked()
                    {
                        let (s, e) = self.tool_range();
                        self.edit_clip_time(t("구간만 남기기", "Trim"), ClipTimeEdit::Trim(s, e));
                        self.play_time = 0.0;
                        self.reset_clip_view();
                        self.sync_working_pose();
                        self.status_msg = "클립 구간 자르기 완료".to_string();
                    }
                    if ui
                        .add_enabled(has_stack, egui::Button::new(t("속도 바꾸기", "Retime")))
                        .on_hover_text("적용 구간의 빠르기를 위의 배수로 바꿉니다. 레이어와 마커도 함께 옮겨집니다.")
                        .on_disabled_hover_text("클립이 없습니다.")
                        .clicked()
                    {
                        let (start, end) = self.tool_range();
                        let seg = RetimeSegment { start, end, speed: self.cleanup_speed };
                        self.edit_clip_time(t("속도 바꾸기", "Retime"), ClipTimeEdit::Retime(&[seg]));
                        self.reset_clip_view();
                        if ranged {
                            (self.work_start, self.work_end) = (start, start + (end - start) / self.cleanup_speed);
                        }
                        self.sync_working_pose();
                        self.status_msg = format!("구간 배속 적용 ({:.1}x)", self.cleanup_speed);
                    }
                    if ui
                        .add_enabled(has_stack, egui::Button::new(t("회전 튐 고치기", "Fix Flips")))
                        .on_hover_text("뼈가 갑자기 한 바퀴 빙글 도는 회전 튐을 자동으로 바로잡습니다.")
                        .on_disabled_hover_text("클립이 없습니다.")
                        .clicked()
                    {
                        self.record_history("회전 튐 고치기");
                        let mut n = 0;
                        if let Some(st) = self.current_stack_mut() {
                            n = fix_rotation_flips(st.active_clip_mut());
                        }
                        self.sync_working_pose();
                        self.status_msg = format!("회전 튐 {n}건 정리");
                    }
                });

                ui.separator();
                let mut radius = self.cleanup_smooth_radius.unwrap_or_else(|| self.frames_at_30(2.0));
                egui::Grid::new("cleanup_smooth_grid")
                    .num_columns(3)
                    .spacing([6.0, 3.0])
                    .show(ui, |ui| {
                        let changed = grid_slider(
                            ui,
                            t("부드럽게 범위", "Smooth ±"),
                            &mut radius,
                            1..=10,
                            egui::SliderClamping::Edits,
                            Some(0),
                            false,
                            t("프레임", "F"),
                            "앞뒤 몇 프레임을 함께 평균 내어 떨림을 없앨지 정합니다. 처음 값은 0.07초쯤이라 60프레임 클립에서는 4입니다.",
                        )
                        .changed();
                        if changed {
                            self.cleanup_smooth_radius = Some(radius);
                        }
                        grid_slider(
                            ui,
                            t("부드럽게 세기", "Strength"),
                            &mut self.cleanup_smooth_strength,
                            0.1..=1.0,
                            egui::SliderClamping::Edits,
                            Some(2),
                            false,
                            "",
                            "떨림을 얼마나 강하게 누를지 정합니다. 클수록 매끄러워집니다.",
                        );
                    });
                ui.horizontal_wrapped(|ui| {
                    let any_sel_bone = self.has_any_bone_selected();
                    if ui
                        .add_enabled(has_stack && any_sel_bone, egui::Button::new(t("구간 부드럽게", "Smooth Range")))
                        .on_hover_text("고른 본의 덜덜 떨리는 움직임을 매끄럽게 다듬습니다.")
                        .on_disabled_hover_text("클립과 다듬을 본을 먼저 고르세요.")
                        .clicked()
                    {
                        let targets = self.effective_selected_bones();
                        if !targets.is_empty() {
                            self.record_history("구간 부드럽게");
                            let ((s, e), r, st_v) = (self.tool_range(), radius, self.cleanup_smooth_strength);
                            if let Some(st) = self.current_stack_mut() {
                                for bi in &targets {
                                    smooth_bone_range(st.active_clip_mut(), *bi, s, e, r, st_v);
                                }
                            }
                            self.sync_working_pose();
                            self.status_msg = if targets.len() == 1 {
                                "선택 구간 부드럽게 다듬기 완료".to_string()
                            } else {
                                format!("선택 {}개 본 다듬기 완료", targets.len())
                            };
                        }
                    }
                    if ui
                        .add_enabled(has_stack, egui::Button::new(t("반복 이음 확인", "Check Loop")))
                        .on_hover_text("동작의 첫 프레임과 마지막 프레임이 얼마나 다른지 재서 보여 줍니다.")
                        .on_disabled_hover_text("클립이 없습니다.")
                        .clicked()
                    {
                        self.measure_loop();
                    }
                });

                ui.separator();
                egui::Grid::new("cleanup_loop_grid")
                    .num_columns(3)
                    .spacing([6.0, 3.0])
                    .show(ui, |ui| {
                        grid_slider(
                            ui,
                            t("이어 붙일 길이", "Loop Blend"),
                            &mut self.loop_blend_time,
                            0.03..=2.0,
                            egui::SliderClamping::Edits,
                            Some(2),
                            false,
                            "s",
                            "끝부분 몇 초를 첫 자세와 자연스럽게 이어 붙일지 정합니다.",
                        );
                    });
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add_enabled(has_stack, egui::Button::new(t("반복되게 만들기", "Make Loop")))
                        .on_hover_text("동작의 끝부분을 첫 자세로 자연스럽게 이어 반복 재생할 때 끊기지 않게 합니다.")
                        .on_disabled_hover_text("클립이 없습니다.")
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
                                format!("반복 이음 보정 완료 ({n}개 본). 반복 클립으로 표시했습니다.")
                            };
                        }
                    }
                    if ui
                        .add_enabled(has_stack, egui::Button::new(t("제자리 만들기", "In-Place")))
                        .on_hover_text("앞으로 걸어가는 동작을 제자리 걸음으로 바꿉니다. 빠진 속도를 아래 상태 줄에 알려 주니 게임에서 그 속도로 이동시키면 발이 미끄러지지 않습니다.")
                        .on_disabled_hover_text("클립이 없습니다.")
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
                    if ui
                        .add_enabled(has_stack, egui::Button::new(t("루트 모션 뽑기", "Extract Root Motion")))
                        .on_hover_text("골반이 앞뒤·좌우로 나아간 거리를 맨 위 본(루트)으로 옮깁니다. 화면에서 보이는 동작은 같고, 게임 엔진이 캐릭터를 그 거리만큼 움직일 수 있게 됩니다(루트 모션).")
                        .on_disabled_hover_text("클립이 없습니다.")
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
                ui.horizontal_wrapped(|ui| {
                    ui.checkbox(&mut self.in_place_keep_sway, t("흔들림 남기기", "Keep Sway"))
                        .on_hover_text("켜면 앞으로 나아간 거리만 빼고 골반의 자연스러운 흔들림은 남깁니다. 걷기·달리기는 켜 두는 편이 좋습니다.");
                    ui.checkbox(&mut self.in_place_lock_y, t("높이도 고정", "Lock Y"))
                        .on_hover_text("켜면 앞뒤·좌우뿐 아니라 위아래 높이 변화도 함께 고정합니다.");
                });

                ui.separator();
                egui::Grid::new("cleanup_reduce_grid")
                    .num_columns(3)
                    .spacing([6.0, 3.0])
                    .show(ui, |ui| {
                        grid_slider(
                            ui,
                            t("위치 오차", "Pos tol"),
                            &mut self.reduce_pos_tol,
                            0.0..=1.0,
                            egui::SliderClamping::Edits,
                            Some(4),
                            true,
                            "m",
                            "이 거리보다 작은 변화는 생략해도 된다고 보고 불필요한 키를 지웁니다.",
                        );
                        grid_slider(
                            ui,
                            t("회전 오차", "Rot tol"),
                            &mut self.reduce_rot_tol_deg,
                            0.0..=45.0,
                            egui::SliderClamping::Edits,
                            Some(2),
                            true,
                            "°",
                            "이 각도보다 작은 회전 변화는 생략하고 불필요한 키를 지웁니다. 보통 0.25° 안팎이 적당합니다.",
                        );
                    });
                ui.add_space(2.0);
                if ui
                    .add_enabled(has_stack, egui::Button::new(t("불필요한 키 줄이기", "Reduce Keys")))
                    .on_hover_text("동작 모양은 거의 그대로 두면서 빽빽한 키를 줄여 손으로 고치기 쉽게 만듭니다. 고른 본이 있으면 그 본만 줄입니다.")
                    .on_disabled_hover_text("클립이 없습니다.")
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

                if !self.loop_report.0.is_empty() && self.loop_report.1 == self.history.revision() {
                    ui.monospace(&self.loop_report.0);
                }
            })
            .header_response
            .on_hover_text("동작 자르기, 빠르기 바꾸기, 갑자기 도는 회전 바로잡기, 떨림 다듬기, 반복 이음, 제자리 만들기, 키 줄이기를 합니다. 가져온 동작을 정리할 때 씁니다.");
    }

    fn draw_polish_assist_sections(&mut self, ui: &mut egui::Ui) {
        let has_model = self.model.is_some();
        let has_clip = self.active_stack.is_some();

        // 1. Follow-through / Chain Overlap (paired right under Humanize)
        egui::CollapsingHeader::new(t("늦게 따라오기 (선택한 본)", "Follow-Through (Selected Chain)"))
            .id_salt("polish_chain_overlap")
            .default_open(false)
            .show(ui, |ui| {
                ui.small("고른 본과 그 아래 이어진 본(꼬리·머리카락·망토·채찍)만 끝으로 갈수록 늦게 움직이게 합니다. 몸 전체를 한꺼번에 풀어 주려면 바로 위의 '자연스럽게'를 쓰세요.");
                egui::Grid::new("polish_overlap_grid")
                    .num_columns(3)
                    .spacing([6.0, 3.0])
                    .show(ui, |ui| {
                        grid_slider(
                            ui,
                            t("관절마다 늦춤", "Delay"),
                            &mut self.overlap_frames,
                            -15.0..=15.0,
                            egui::SliderClamping::Edits,
                            Some(1),
                            false,
                            t("프레임", "F"),
                            "뿌리에서 끝으로 한 마디 내려갈 때마다 키를 몇 프레임씩 뒤로 미룰지(+) 또는 앞당길지(-) 정합니다.",
                        );
                    });
                ui.add_space(4.0);
                if ui
                    .add_enabled(has_model && has_clip, egui::Button::new(t("늦게 따라오게 하기", "Apply Follow-Through")))
                    .on_hover_text("몸에서 먼 쪽일수록 조금씩 늦게 움직이게 합니다. 꼬리, 머리카락, 채찍처럼 끝이 뒤따라와야 할 때 씁니다. 본 하나를 고르면 그 아래가 모두 따라옵니다.")
                    .on_disabled_hover_text("먼저 모델과 클립을 열고 시작할 본을 고르세요.")
                    .clicked()
                {
                    if let Some(skel) = self.model.as_ref().map(|m| m.skeleton.clone()) {
                        let mut bones = self.effective_selected_bones();
                        if bones.len() == 1 {
                            bones = collect_subtree_bones(&skel, bones[0]);
                        }
                        if bones.len() >= 2 {
                            self.record_history("늦게 따라오기");
                            let range = self.work_range_on().then_some((self.work_start, self.work_end));
                            let overlap = self.overlap_frames;
                            let shifted = if let Some(st) = self.current_stack_mut() {
                                offset_chain_keys(st.active_clip_mut(), &skel, &bones, overlap, range, KEY_EPS)
                            } else {
                                0
                            };
                            self.sync_working_pose();
                            self.status_msg = format!("늦게 따라오기 적용 완료: {shifted}개 키 이동");
                        } else {
                            self.status_msg = "아래에 이어진 본이 있는 본 하나, 또는 2개 이상 본을 고르세요.".to_string();
                        }
                    }
                }
            })
            .header_response
            .on_hover_text("몸에서 먼 쪽일수록 조금씩 늦게 움직이게 합니다. 꼬리·머리카락·채찍처럼 끝이 뒤따라와야 할 때 씁니다.");

        ui.separator();

        // 2. Tween (prev <-> next key)
        egui::CollapsingHeader::new(t("앞 키와 뒤 키 사이 섞기", "Blend Between Prev & Next Key"))
            .id_salt("polish_tween")
            .default_open(false)
            .show(ui, |ui| {
                ui.small("지금 프레임의 앞 키 자세와 뒤 키 자세 사이를 슬라이더로 섞어 중간 자세를 빠르게 잡습니다.");
                let tween_resp = egui::Grid::new("polish_tween_grid")
                    .num_columns(3)
                    .spacing([6.0, 3.0])
                    .show(ui, |ui| {
                        ui.label(t("섞는 비율", "Blend"))
                            .on_hover_text("0은 앞 키, 1은 뒤 키입니다. 0보다 작거나 1보다 크게 하면 반동(지나침) 자세를 만들 수 있습니다.");
                        let r = ui
                            .add_enabled(
                                has_model && has_clip,
                                egui::Slider::new(&mut self.tween_alpha, -0.25..=1.25).clamping(egui::SliderClamping::Edits)
                                    .fixed_decimals(2)
                                    .update_while_editing(false),
                            )
                            .on_hover_text("앞 키와 뒤 키 사이를 원하는 비율로 섞어 지금 프레임에 중간 자세를 만듭니다.")
                            .on_disabled_hover_text("먼저 모델과 클립을 여세요.");
                        ui.label("");
                        ui.end_row();
                        r
                    })
                    .inner;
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
                        self.tween_drag_pair = Some((pa, pb, self.working_pose.clone()));
                    }
                }
                if tween_resp.changed() {
                    if let (Some(skel), Some((pa, pb, before))) =
                        (self.model.as_ref().map(|m| m.skeleton.clone()), self.tween_drag_pair.clone())
                    {
                        let blended = tween_pose(&pa, &pb, self.tween_alpha);
                        self.working_pose = blended.clone();
                        if self.auto_key {
                            let mut keyed = Vec::new();
                            for (bi, &tf) in blended.iter().enumerate() {
                                if bi < skel.bones.len() && before.get(bi).is_none_or(|old| !old.same_pose(tf)) {
                                    self.key_bone_at_current_time(bi, tf);
                                    keyed.push(bi);
                                }
                            }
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
            })
            .header_response
            .on_hover_text("앞뒤 두 키 자세 사이를 비율로 섞어 중간 자세를 빠르게 만듭니다.");

        ui.separator();

        // 3. Impact Hitstop (clean aligned card matching the spec)
        egui::CollapsingHeader::new(t("타격 순간 멈추기", "Impact Freeze (Hitstop)"))
            .id_salt("polish_hitstop")
            .default_open(false)
            .show(ui, |ui| {
                let mut hold = self.hitstop_hold.unwrap_or_else(|| self.frames_at_30(3.0) as u32);
                egui::Grid::new("polish_hitstop_grid")
                    .num_columns(3)
                    .spacing([6.0, 3.0])
                    .show(ui, |ui| {
                        let changed = grid_slider(
                            ui,
                            t("멈추는 길이", "Hold"),
                            &mut hold,
                            1..=12,
                            egui::SliderClamping::Edits,
                            Some(0),
                            false,
                            t("프레임", "F"),
                            "맞는 순간 동작을 몇 프레임 동안 멈춰 둘지 정합니다. 처음 값은 0.1초라 60프레임 클립에서는 6입니다.",
                        )
                        .changed();
                        if changed {
                            self.hitstop_hold = Some(hold);
                        }
                        grid_slider(
                            ui,
                            t("떨림", "Shake"),
                            &mut self.hitstop_cfg.shake_amplitude,
                            0.0..=0.08,
                            egui::SliderClamping::Edits,
                            Some(3),
                            false,
                            "m",
                            "멈춰 있는 동안 충격으로 몸이 미세하게 떨리는 크기입니다.",
                        );
                        grid_slider(
                            ui,
                            t("찌그러짐", "Squash"),
                            &mut self.hitstop_cfg.squash_amount,
                            -0.3..=0.4,
                            egui::SliderClamping::Edits,
                            Some(2),
                            false,
                            "",
                            "충격 순간 몸이 살짝 눌리거나(+) 길게 늘어나게(-) 해 타격감을 키웁니다.",
                        );
                    });
                ui.add_space(4.0);
                if ui
                    .add_enabled(has_model && has_clip, egui::Button::new(t("지금 프레임에 넣기", "Insert at Current Frame")))
                    .on_hover_text("맞는 순간 동작을 잠깐 멈추고 살짝 떨리게 합니다. 타격이 세 보이게 할 때 씁니다.")
                    .on_disabled_hover_text("먼저 모델과 클립을 열고 타격 순간 프레임에 맞추세요.")
                    .clicked()
                {
                    if let Some(skel) = self.model.as_ref().map(|m| m.skeleton.clone()) {
                        let t_now = self.play_time;
                        let cfg = HitstopConfig { hold_frames: hold, ..self.hitstop_cfg };
                        let bones = self.effective_selected_bones();
                        self.record_history("타격 순간 멈추기");
                        let res = self
                            .current_stack_mut()
                            .map(|st| apply_hitstop_impact(st, &skel, t_now, &cfg, &bones, KEY_EPS));
                        match res {
                            Some(Ok(n)) => {
                                self.sync_working_pose();
                                self.status_msg = format!("타격 멈춤 적용 ({}F, 키 {n}개 기록)", cfg.hold_frames);
                            }
                            Some(Err(e)) => self.status_msg = format!("타격 멈춤 실패: {e}"),
                            None => {}
                        }
                    }
                }
            })
            .header_response
            .on_hover_text("맞는 순간 동작을 잠깐 멈추고 살짝 떨리게 합니다. 타격이 세 보이게 할 때 씁니다.");
    }

    fn draw_style_ai_sections(&mut self, ui: &mut egui::Ui) {
        let has_clip = self.model.is_some() && self.active_stack.is_some();

        // 1. Style Transfer
        egui::CollapsingHeader::new(t("스타일 바꾸기", "Motion Style"))
            .id_salt("polish_style_transfer")
            .default_open(false)
            .show(ui, |ui| {
                egui::Grid::new("polish_style_grid")
                    .num_columns(3)
                    .spacing([6.0, 3.0])
                    .show(ui, |ui| {
                        grid_slider(ui, t("무게감", "Heavy"), &mut self.style_cfg.heavy, 0.0..=1.0, egui::SliderClamping::Edits, Some(2), false, "", "골반을 낮추고 윗몸을 숙여 무거워 보이게 합니다. 갑옷 입은 기사나 큰 무기를 든 캐릭터에 씁니다.");
                        grid_slider(ui, t("날렵함", "Agile"), &mut self.style_cfg.agile, 0.0..=1.0, egui::SliderClamping::Edits, Some(2), false, "", "자세를 세우고 움직임을 또렷하게 해 가볍고 날렵해 보이게 합니다.");
                        grid_slider(ui, t("피로·부상", "Fatigued"), &mut self.style_cfg.fatigued, 0.0..=1.0, egui::SliderClamping::Edits, Some(2), false, "", "등과 고개를 숙이고 미세하게 흔들리게 해 지치거나 다친 느낌을 더합니다.");
                        grid_slider(ui, t("과장", "Exaggerate"), &mut self.style_cfg.exaggeration, 0.5..=1.7, egui::SliderClamping::Edits, Some(2), false, "x", "1.0보다 작으면 동작을 작고 차분하게, 크면 크고 과장되게 만듭니다.");
                    });
                ui.add_space(4.0);
                if ui
                    .add_enabled(has_clip, egui::Button::new(t("스타일 레이어로 적용", "Apply Style Layer")))
                    .on_hover_text("위에서 정한 느낌을 새 레이어로 얹습니다. 원래 동작은 그대로 남습니다.")
                    .on_disabled_hover_text("먼저 모델과 클립을 여세요.")
                    .clicked()
                {
                    if let Some(skel) = self.model.as_ref().map(|m| m.skeleton.clone()) {
                        let cfg = self.style_cfg;
                        self.record_history("스타일 바꾸기");
                        let n = self.current_stack_mut().map_or(0, |st| apply_style_transfer_layer(&skel, st, &cfg, KEY_EPS));
                        self.sync_working_pose();
                        self.status_msg = if n > 0 {
                            format!("스타일 레이어 적용 완료 (키 {n}개)")
                        } else {
                            "이 설정으로는 바뀌는 곳이 없어 레이어를 만들지 않았습니다.".to_string()
                        };
                    }
                }
            })
            .header_response
            .on_hover_text("같은 동작을 묵직하게·날렵하게·지친 느낌으로 분위기를 바꿉니다.");

        ui.separator();

        // 2. Smart In-Between
        egui::CollapsingHeader::new(t("사이 동작 만들기", "Auto In-Between"))
            .id_salt("polish_inbetween")
            .default_open(false)
            .show(ui, |ui| {
                ui.small("주요 포즈 몇 개만 찍어 둔 동작 사이에 예비동작·곡선 이동·끝 반동 중간 키를 자동으로 채워 넣습니다.");
                ui.add_space(4.0);
                if ui
                    .add_enabled(has_clip, egui::Button::new(t("사이 동작 자동 넣기", "Generate In-Betweens")))
                    .on_hover_text("멀리 떨어진 큰 자세 키 사이에 중간 자세 키를 알아서 만들어 넣습니다. 큰 자세만 잡은 뒤 사이를 채울 때 씁니다.")
                    .on_disabled_hover_text("먼저 모델과 클립을 여세요.")
                    .clicked()
                {
                    if let Some(skel) = self.model.as_ref().map(|m| m.skeleton.clone()) {
                        self.record_history("사이 동작 만들기");
                        let n = self.current_stack_mut().map_or(0, |st| generate_smart_inbetweens(&skel, st, 0.10, 0.12, KEY_EPS));
                        self.sync_working_pose();
                        self.status_msg = format!("사이 동작 만들기 완료 (중간 키 {n}개)");
                    }
                }
            })
            .header_response
            .on_hover_text("큰 자세 사이를 알아서 채웁니다. 나가기 전 살짝 물러나는 준비와 멈출 때의 반동도 넣습니다.");
    }

    fn draw_pin_panel(&mut self, ui: &mut egui::Ui) {
        let has_model = self.model.is_some();
        let sel_bone = self.render_opts.selected_bone;

        // 1. World Pin in Range
        if self.shown(Feature::PoseTools) {
            egui::CollapsingHeader::new(t("구간 동안 제자리에 고정", "Pin in Range"))
                .id_salt("pin_world_range")
                .default_open(true)
                .show(ui, |ui| {
                    ui.small("고른 손이나 발이 작업 구간 동안 공중이나 바닥의 지금 자리에 움직이지 않고 붙어 있게 합니다.");
                    self.range_note(ui);
                    egui::Grid::new("pin_blend_grid")
                        .num_columns(3)
                        .spacing([6.0, 3.0])
                        .show(ui, |ui| {
                            grid_slider(
                                ui,
                                t("양끝 이음", "Blend"),
                                &mut self.pin_blend,
                                0.0..=1.0,
                                egui::SliderClamping::Edits,
                                Some(2),
                                false,
                                "s",
                                "고정이 시작되고 풀릴 때 갑자기 튀지 않게 부드럽게 이어 주는 시간입니다.",
                            );
                        });
                    ui.add_space(4.0);
                    if ui
                        .add_enabled(has_model && sel_bone.is_some(), egui::Button::new(t("구간 고정 적용", "Apply Pin in Range")))
                        .on_hover_text("작업 구간 동안 고른 손이나 발이 지금 위치에서 미끄러지지 않게 고정합니다. 발이 바닥에서 끌리거나 손을 벽에 짚을 때 씁니다.")
                        .on_disabled_hover_text("먼저 고정할 손이나 발 본을 고르세요.")
                        .clicked()
                    {
                        if let Some(skel) = self.model.as_ref().map(|m| m.skeleton.clone()) {
                            let targets = filter_leaf_selected_bones(&skel, &self.effective_selected_bones());
                            if !targets.is_empty() {
                                self.stop_playing();
                                self.ensure_active_stack();
                                self.record_history("구간 고정");
                                let ((ps, pe), pb, lim) = (self.tool_range(), self.pin_blend, self.kinematics.apply_limits);
                                let grip = self.held_weapon().map(|w| w.0);
                                let mut pinned = anim_core::PinResult::default();
                                let mut last_err: Option<String> = None;
                                if let Some(st) = self.current_stack_mut() {
                                    for bi in &targets {
                                        match apply_world_pin_with_grip(&skel, st, *bi, ps, pe, pb, lim, false, grip) {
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
                                    self.status_msg = pinned
                                        .warning()
                                        .unwrap_or_else(|| format!("손·발 고정 완료 ({}프레임 키)", pinned.frames));
                                } else if let Some(e) = last_err {
                                    self.drop_last_record();
                                    self.status_msg = e;
                                }
                            }
                        }
                    }
                })
                .header_response
                .on_hover_text("고른 손이나 발을 작업 구간 동안 제자리에 붙잡아 둡니다.");
        }

        // 2. Live Constraints
        if self.shown(Feature::LiveConstraints) {
            ui.separator();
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
                    if c_res.isolated {
                        self.record_visibility(lbl, self.stacks[si].clone());
                    } else {
                        self.record_run("constraints_ui", lbl);
                    }
                }
                if c_res.edited {
                    self.stacks[si] = st_copy;
                    self.sync_working_pose();
                }
                if let Some(msg) = c_res.status_msg {
                    self.status_msg = msg;
                }
            } else {
                ui.weak(t(
                    "모델과 클립을 열면 실시간 목표점·발 구르기·바라보기 규칙을 추가할 수 있습니다.",
                    "Load a model and active clip to add live constraints.",
                ));
            }
        }
    }

    fn draw_face_panel(&mut self, ui: &mut egui::Ui) {
        if let (Some(model), Some(si)) = (&self.model, self.active_stack.filter(|&i| i < self.stacks.len())) {
            let fa_res = self.facial_audio_ui.draw_panel(ui, model, &self.stacks[si], self.stopped_time());
            if let Some(lbl) = fa_res.undo_label {
                self.stop_playing();
                self.record_run("facial_audio", lbl);
            }
            if let Some(edited) = fa_res.edited {
                self.stacks[si] = edited;
                self.sync_working_pose();
            }
            if let Some(msg) = fa_res.status_msg {
                self.status_msg = msg;
            }
        } else {
            ui.weak(t(
                "모델과 클립을 열면 얼굴 표정, 소리 불러오기, 자동 입 모양 맞추기를 쓸 수 있습니다.",
                "Load a model and active clip to edit expressions, audio, and lip-sync.",
            ));
        }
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
        let has_model = self.model.is_some();
        let has_clip = self.active_stack.is_some();
        let sel_bone = self.render_opts.selected_bone;

        // 1. FK/IK & Quick Pose Actions (default open - most frequently used)
        egui::CollapsingHeader::new(t("부위별 FK / IK · 고정", "FK / IK & Pin by Part"))
            .id_salt("pose_fk_ik_section")
            .default_open(true)
            .show(ui, |ui| {
                ui.checkbox(&mut self.kinematics.apply_limits, t("관절 제한", "Joint Limits"))
                    .on_hover_text("무릎과 팔꿈치가 반대로 꺾이지 않게 막고, 관절마다 가능한 각도까지만 돌아가게 합니다.");
                egui::Grid::new("pose_body_pull_grid")
                    .num_columns(3)
                    .spacing([6.0, 3.0])
                    .show(ui, |ui| {
                        ui.add_enabled_ui(self.kinematics.full_body_pull, |ui| {
                            ui.label(t("전신 당김", "Body pull"))
                                .on_hover_text("손을 멀리 끌 때 어깨와 허리가 얼마나 같이 따라올지 정합니다.")
                                .on_disabled_hover_text("위쪽 도구 줄에서 '전신 당김'을 켜면 조절할 수 있습니다.");
                        });
                        ui.add_enabled_ui(self.kinematics.full_body_pull, |ui| {
                            ui.add(egui::Slider::new(&mut self.kinematics.body_pull_strength, 0.0..=1.0).clamping(egui::SliderClamping::Edits).fixed_decimals(2))
                                .on_hover_text("0이면 팔다리만 따라오고, 1이면 몸통 전체가 함께 따라갑니다.")
                                .on_disabled_hover_text("위쪽 도구 줄에서 '전신 당김'을 켜면 조절할 수 있습니다.");
                        });
                        ui.label("");
                        ui.end_row();
                    });

                let body = self.model.as_ref().map(|m| read_body(&m.skeleton)).unwrap_or_default();
                egui::Grid::new("part_kinematics_grid")
                    .num_columns(4)
                    .spacing([6.0, 3.0])
                    .show(ui, |ui| {
                        for group in self.body_parts() {
                            let cur = (!self.kinematics.free_move).then(|| self.kinematics.mode_for_group(group));
                            let pname = part_name(group, body.four_legged);
                            ui.label(pname);
                            if ui
                                .selectable_label(cur == Some(KinematicMode::Fk), "FK")
                                .on_hover_text(format!("{pname}을 관절마다 직접 돌려 잡는 방식(FK)으로 바꿉니다."))
                                .clicked()
                            {
                                self.kinematics.set_group_mode(group, KinematicMode::Fk);
                            }
                            if ui
                                .selectable_label(cur == Some(KinematicMode::Ik), "IK")
                                .on_hover_text(format!("{pname}의 손이나 발을 끌면 팔꿈치·무릎이 자동으로 굽는 방식(IK)으로 바꿉니다."))
                                .clicked()
                            {
                                self.kinematics.set_group_mode(group, KinematicMode::Ik);
                                self.gizmo.mode = GizmoMode::Translate;
                            }
                            let ends: Vec<usize> = body.limbs.iter().filter(|l| l.part == group).map(|l| l.end()).collect();
                            if ends.is_empty() {
                                ui.label("");
                            } else {
                                let mut pinned = ends.iter().all(|e| self.kinematics.pinned.contains(e));
                                if ui
                                    .checkbox(&mut pinned, t("고정", "Pin"))
                                    .on_hover_text(self.pin_tip())
                                    .on_disabled_hover_text(self.pin_tip())
                                    .changed()
                                {
                                    self.toggle_pins(&ends);
                                }
                            }
                            ui.end_row();
                        }
                    });

                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add_enabled(has_model, egui::Button::new(t("발 붙이기", "Plant Foot")))
                        .on_hover_text("고른 발(또는 양발)을 바닥에 평평하게 붙입니다. 캐릭터가 떠 있으면 골반도 함께 내려 줍니다.")
                        .on_disabled_hover_text("먼저 모델을 불러오세요.")
                        .clicked()
                    {
                        if let Some(skel) = self.model.as_ref().map(|m| m.skeleton.clone()) {
                            let sel = self.effective_selected_bones();
                            self.stop_playing();
                            self.ensure_active_stack();
                            self.record_history("발 붙이기");
                            let hulls = (!self.bone_hulls.is_empty()).then_some(self.bone_hulls.as_slice());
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
                        .on_hover_text("자세는 그대로 두고 캐릭터의 가장 낮은 부분(발바닥)이 바닥에 닿게 몸 전체를 내립니다.")
                        .on_disabled_hover_text("먼저 모델을 불러오세요.")
                        .clicked()
                    {
                        if let Some(skel) = self.model.as_ref().map(|m| m.skeleton.clone()) {
                            self.stop_playing();
                            self.ensure_active_stack();
                            self.record_history("몸 내리기");
                            let hulls = (!self.bone_hulls.is_empty()).then_some(self.bone_hulls.as_slice());
                            let next = drop_body_to_floor(&skel, &self.working_pose, hulls, self.floor_y);
                            self.apply_pose_diff_to_working_and_key(&skel, &next);
                            self.status_msg = format!("전신 바닥 착지 완료 (바닥 높이 {:.2}m)", self.floor_y);
                        }
                    }
                    if ui
                        .add_enabled(has_model && sel_bone.is_some(), egui::Button::new(t("부모와 일직선", "Align to Parent")))
                        .on_hover_text("고른 본이 부모 본과 곧게 일직선이 되도록 폅니다.")
                        .on_disabled_hover_text("먼저 모델과 본을 고르세요.")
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
                                self.hold_joint_limits(&skel, &mut next);
                                self.apply_pose_diff_to_working_and_key(&skel, &next);
                            }
                        }
                    }
                    if ui
                        .add_enabled(has_model, egui::Button::new(t("좌우 반전", "Mirror")))
                        .on_hover_text("지금 자세의 왼쪽과 오른쪽을 거울처럼 뒤집습니다.")
                        .on_disabled_hover_text("먼저 모델을 불러오세요.")
                        .clicked()
                    {
                        if let Some(skel) = self.model.as_ref().map(|m| m.skeleton.clone()) {
                            self.stop_playing();
                            self.ensure_active_stack();
                            self.record_history("좌우 반전");
                            let mut next = mirror_pose(&skel, &self.working_pose);
                            self.hold_joint_limits(&skel, &mut next);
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
            })
            .header_response
            .on_hover_text(format!("팔다리 움직임 방식(FK/IK)과 고정, 관절 제한을 바꿉니다. 선택한 부위 전환 단축키: {}", self.prefs.shortcuts.text(Action::ToggleIkPart)));

        ui.separator();

        // 2. Floor
        egui::CollapsingHeader::new(t("바닥", "Floor"))
            .id_salt("pose_floor_section")
            .default_open(false)
            .show(ui, |ui| {
                if ui
                    .checkbox(&mut self.floor_collision_enabled, t("바닥 막기", "Floor Lock"))
                    .on_hover_text("켜면 발뿐 아니라 손·무릎·몸 전체가 바닥 아래로 뚫고 내려가지 않습니다.")
                    .changed()
                {
                    self.sync_working_pose();
                }
                if ui
                    .checkbox(&mut self.floor_limb_slide, t("팔다리 미끄러짐", "Limb Slide"))
                    .on_hover_text("켜면 팔다리가 바닥에 닿을 때 몸을 띄우지 않고 바닥 위로 자연스럽게 미끄러지게 합니다.")
                    .changed()
                {
                    self.sync_working_pose();
                }
                egui::Grid::new("pose_floor_grid")
                    .num_columns(3)
                    .spacing([6.0, 3.0])
                    .show(ui, |ui| {
                        if grid_slider(
                            ui,
                            t("바닥 높이", "Floor Y"),
                            &mut self.floor_y,
                            -1.0..=1.0,
                            egui::SliderClamping::Never,
                            Some(2),
                            false,
                            "m",
                            "캐릭터가 딛고 서는 바닥의 높이입니다. 보통 0.00m입니다.",
                        )
                        .changed()
                        {
                            self.sync_working_pose();
                        }
                    });
                ui.add_space(4.0);
                if ui
                    .add_enabled(has_model && has_clip, egui::Button::new(t("바닥 굳히기", "Bake Floor")))
                    .on_hover_text("바닥 아래로 뚫린 프레임들을 모두 바닥 위로 올려 키로 저장합니다.")
                    .on_disabled_hover_text("먼저 모델과 클립을 여세요.")
                    .clicked()
                {
                    if let Some(skel) = self.model.as_ref().map(|m| m.skeleton.clone()) {
                        self.record_history("바닥 굳히기");
                        let (fy, slide) = (self.floor_y, self.floor_limb_slide);
                        if let Some(idx) = self.active_stack {
                            if let Some(st) = self.stacks.get_mut(idx) {
                                let hulls = (!self.bone_hulls.is_empty()).then_some(self.bone_hulls.as_slice());
                                let (n, bones) = bake_floor_collision_to_stack(&skel, st, hulls, fy, slide);
                                self.status_msg = format!("바닥 보정 완료: {n}프레임");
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
            })
            .header_response
            .on_hover_text("캐릭터가 바닥 아래로 가라앉지 않게 막거나 바닥 높이를 정합니다.");

        // 3, 4, 5. Body Picker, Finger Grip, Chain Poser
        if let Some(skel) = self.model.as_ref().map(|m| m.skeleton.clone()) {
            let sel_bones = self.render_opts.selected_bones.clone();
            let mut pose_copy = self.working_pose.clone();
            let mut ps_res = crate::picker_studio_ui::PickerStudioResult::default();
            if self.shown(Feature::BodyPicker) {
                ui.separator();
                self.picker_studio_ui.draw_body_picker(ui, &skel, sel_bone, &sel_bones, &mut ps_res);
            }
            if self.shown(Feature::FingerGrip) {
                ui.separator();
                self.picker_studio_ui.draw_finger_grip(ui, &skel, &mut pose_copy, &mut ps_res);
            }
            if self.shown(Feature::ChainPoser) {
                ui.separator();
                self.picker_studio_ui.draw_chain_poser(ui, &skel, &mut pose_copy, sel_bone, &sel_bones, &mut ps_res);
            }
            // Bending a spine or tail turns joints like the gizmo does; a pose taken from the library is left as it is.
            if matches!(ps_res.undo_label, Some("등·꼬리 굽히기" | "손 모양")) {
                self.hold_joint_limits(&skel, &mut pose_copy);
            }
            self.apply_picker_studio_result(&skel, &pose_copy, ps_res);
        }

        ui.separator();

        // 6. Pose Copy/Paste
        egui::CollapsingHeader::new(format!(
            "{} ({} · {} · {})",
            t("포즈 복사·붙여넣기", "Pose Copy & Paste"),
            self.prefs.shortcuts.text(Action::CopyPose),
            self.prefs.shortcuts.text(Action::PastePose),
            self.prefs.shortcuts.text(Action::PastePoseFlipped)
        ))
        .id_salt("pose_clipboard_section")
        .default_open(false)
        .show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                let ctx = ui.ctx().clone();
                if ui
                    .add_enabled(has_model, egui::Button::new(t("전체 복사", "Copy All")))
                    .on_hover_text(format!("지금 프레임의 온몸 자세를 복사합니다 ({}).", self.prefs.shortcuts.text(Action::CopyPoseAll)))
                    .on_disabled_hover_text("먼저 모델을 불러오세요.")
                    .clicked()
                {
                    self.copy_pose_to_clipboard(&ctx, false, false);
                }
                if ui
                    .add_enabled(has_model && sel_bone.is_some(), egui::Button::new(t("선택 아래 복사", "Copy Sub")))
                    .on_hover_text(format!("고른 본과 그 아래 부위(예: 왼팔 전체)의 자세만 복사합니다 ({}).", self.prefs.shortcuts.text(Action::CopyPose)))
                    .on_disabled_hover_text("복사할 기준 본을 먼저 고르세요.")
                    .clicked()
                {
                    self.copy_pose_to_clipboard(&ctx, true, false);
                }
                let has_cb = self.pose_clipboard.is_some();
                if ui
                    .add_enabled(has_model && has_cb, egui::Button::new(t("붙여넣기", "Paste")))
                    .on_hover_text(format!("복사한 자세를 지금 프레임에 그대로 붙여넣습니다 ({}).", self.prefs.shortcuts.text(Action::PastePose)))
                    .on_disabled_hover_text("먼저 자세를 복사하세요.")
                    .clicked()
                {
                    self.paste_pose_from_clipboard(false);
                }
                if ui
                    .add_enabled(has_model && has_cb, egui::Button::new(t("반대쪽에 붙여넣기", "Paste Flipped")))
                    .on_hover_text(format!("복사한 자세를 좌우 뒤집어서 반대쪽 부위(예: 왼팔 → 오른팔)에 붙여넣습니다 ({}).", self.prefs.shortcuts.text(Action::PastePoseFlipped)))
                    .on_disabled_hover_text("먼저 자세를 복사하세요.")
                    .clicked()
                {
                    self.paste_pose_from_clipboard(true);
                }
            });
        })
        .header_response
        .on_hover_text("지금 자세를 복사해 다른 프레임이나 반대쪽 부위에 붙여넣습니다.");

        ui.separator();

        // 7. Unified Pose Library (Project + Shared Global in one card)
        let total_poses = self.pose_library.poses.len() + self.picker_studio_ui.global_store.entries.len();
        egui::CollapsingHeader::new(format!("{} ({total_poses})", t("포즈 보관함", "Pose Library")))
            .id_salt("pose_unified_library")
            .default_open(false)
            .show(ui, |ui| {
                ui.strong(format!("{} ({})", t("이 프로젝트 포즈", "Project Poses"), self.pose_library.poses.len()));
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut self.new_pose_name).desired_width(120.0))
                        .on_hover_text("이 프로젝트 파일 안에 저장할 포즈 이름입니다.");
                    if ui
                        .add_enabled(has_model, egui::Button::new(t("보관", "Save")).small())
                        .on_hover_text("지금 자세(본을 골랐으면 그 아래 부위만, 아니면 온몸)를 이 프로젝트 안에 저장합니다.")
                        .on_disabled_hover_text("먼저 모델을 불러오세요.")
                        .clicked()
                    {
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
                let mut remove_pose_idx: Option<usize> = None;
                for pi in 0..self.pose_library.poses.len() {
                    let pname = self.pose_library.poses[pi].name.clone();
                    ui.horizontal(|ui| {
                        ui.label(crate::lang::name_tail(&pname, 16)).on_hover_text(&pname);
                        if ui
                            .small_button(t("전신에", "All"))
                            .on_hover_text("저장한 자세를 온몸에 바로 적용합니다.")
                            .clicked()
                        {
                            if let Some(skel) = self.model.as_ref().map(|m| m.skeleton.clone()) {
                                self.stop_playing();
                                self.ensure_active_stack();
                                self.record_history("보관한 포즈 적용");
                                let next = self.pose_library.apply_pose(pi, &skel, &self.working_pose, None);
                                self.apply_pose_diff_to_working_and_key(&skel, &next);
                                self.apply_floor_to_working_pose(None);
                            }
                        }
                        if ui
                            .add_enabled(sel_bone.is_some(), egui::Button::new(t("선택 아래에", "Sub")).small())
                            .on_hover_text("저장한 자세를 지금 고른 본과 그 아래 부위에만 적용합니다.")
                            .on_disabled_hover_text("적용할 기준 본을 먼저 고르세요.")
                            .clicked()
                        {
                            if let Some(skel) = self.model.as_ref().map(|m| m.skeleton.clone()) {
                                self.stop_playing();
                                self.ensure_active_stack();
                                self.record_history("보관한 포즈 일부 적용");
                                let next = self.pose_library.apply_pose(pi, &skel, &self.working_pose, sel_bone);
                                self.apply_pose_diff_to_working_and_key(&skel, &next);
                                self.apply_floor_to_working_pose(sel_bone);
                            }
                        }
                        if ui.small_button("×").on_hover_text("이 포즈를 목록에서 지웁니다.").clicked() {
                            remove_pose_idx = Some(pi);
                        }
                    });
                }
                if let Some(ri) = remove_pose_idx {
                    self.pose_library.poses.remove(ri);
                }

                if let Some(skel) = self.model.as_ref().map(|m| m.skeleton.clone()) {
                    ui.separator();
                    let mut pose_copy = self.working_pose.clone();
                    let mut ps_res = crate::picker_studio_ui::PickerStudioResult::default();
                    self.picker_studio_ui.draw_global_poses_contents(ui, &skel, &mut pose_copy, sel_bone, &mut ps_res);
                    self.apply_picker_studio_result(&skel, &pose_copy, ps_res);
                }
            })
            .header_response
            .on_hover_text("자주 쓰는 자세를 프로젝트 안이나 모든 프로젝트 공용 보관함에 저장해 두고 꺼내 씁니다.");

        // 8. Push / Pull (Exaggerate / Relax)
        if self.shown(Feature::MotionAssist) {
            ui.separator();
            egui::CollapsingHeader::new(t("과장 / 완화", "Exaggerate / Relax"))
                .id_salt("pose_push_pull")
                .default_open(false)
                .show(ui, |ui| {
                    let pp_resp = egui::Grid::new("pose_push_pull_grid")
                        .num_columns(3)
                        .spacing([6.0, 3.0])
                        .show(ui, |ui| {
                            ui.label(t("세기", "Amount"))
                                .on_hover_text("1.0이 지금 자세입니다. 0 쪽으로 줄이면 기본 자세에 가까워지고, 1.0보다 키우면 동작이 더 크고 과장됩니다.");
                            let r = ui
                                .add_enabled(
                                    has_model && has_clip,
                                    egui::Slider::new(&mut self.push_pull_factor, 0.0..=1.8).clamping(egui::SliderClamping::Edits).fixed_decimals(2),
                                )
                                .on_hover_text("1.0이 지금 자세입니다. 줄이면 힘이 빠지고 키우면 자세가 더 크게 과장됩니다.")
                                .on_disabled_hover_text("먼저 모델과 클립을 여세요.");
                            ui.label("x");
                            ui.end_row();
                            r
                        })
                        .inner;
                    if pp_resp.changed() {
                        self.restore_pose_run("push_pull", "포즈 과장/완화");
                        if let Some(skel) = self.model.as_ref().map(|m| m.skeleton.clone()) {
                            let filter = self.effective_selected_bones();
                            let filter = (!filter.is_empty()).then_some(filter.as_slice());
                            if self.push_pull_factor != 1.0 {
                                let mut next = push_pull_pose(&self.working_pose, &skel.rest_pose(), self.push_pull_factor, filter);
                                self.hold_joint_limits(&skel, &mut next);
                                self.apply_pose_diff_to_working_and_key(&skel, &next);
                            }
                        }
                    }
                    if pp_resp.drag_stopped() || (pp_resp.changed() && !pp_resp.dragged() && !pp_resp.has_focus()) {
                        self.push_pull_factor = 1.0;
                    }
                })
                .header_response
                .on_hover_text("지금 자세를 기본 자세 쪽으로 부드럽게 줄이거나 더 크게 과장합니다.");
        }
    }

    fn restore_pose_run(&mut self, id: &'static str, label: &'static str) {
        self.stop_playing();
        let Some(i) = self.ensure_active_stack() else { return };
        if self.record_run(id, label) || self.pose_run_base.is_none() {
            self.pose_run_base = Some((self.stacks[i].clone(), self.working_pose.clone()));
        } else if let Some((stack, pose)) = &self.pose_run_base {
            self.stacks[i] = stack.clone();
            self.working_pose = pose.clone();
        }
    }

    fn apply_picker_studio_result(
        &mut self,
        skel: &anim_core::Skeleton,
        pose_copy: &[Transform],
        ps_res: crate::picker_studio_ui::PickerStudioResult,
    ) {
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
        if let Some((index, alpha)) = ps_res.blend {
            self.restore_pose_run("shared_blend", "공용 포즈 섞기");
            if let Some(entry) = self.picker_studio_ui.global_store.entries.get(index).filter(|_| alpha != 0.) {
                let next = anim_core::posing_studio::blend_pose_asset(skel, &self.working_pose, &entry.pose, alpha, self.render_opts.selected_bone);
                self.apply_pose_diff_to_working_and_key(skel, &next);
            }
        }
        if let Some(lbl) = ps_res.undo_label {
            self.record_run("picker_studio", lbl);
        }
        if ps_res.pose_changed {
            self.working_pose = pose_copy.to_vec();
            if self.auto_key {
                for bi in ps_res.changed_bones {
                    if bi < skel.bones.len() {
                        if let Some(&tf) = pose_copy.get(bi) {
                            self.key_bone_at_current_time(bi, tf);
                        }
                    }
                }
            }
        }
        if let Some(msg) = ps_res.status_msg {
            self.status_msg = msg;
        }
    }

    /// The parts the model has, cloth and props aside.
    fn body_parts(&self) -> Vec<BodyPartGroup> {
        let body = self.model.as_ref().map(|m| read_body(&m.skeleton)).unwrap_or_default();
        BodyPartGroup::ALL.into_iter().filter(|p| *p != BodyPartGroup::Other && body.parts.contains(p)).collect()
    }

    // Mirror the world handle, not the resulting local scale ratios: the two
    // bones can have different orientations. Resolve pins after scaling both.
    fn world_scale_targets(&self, skel: &anim_core::Skeleton, targets: &mut Vec<usize>) {
        if !self.symmetry {
            return;
        }
        let body = read_body(skel);
        for bi in anim_core::filter_top_selected_bones(skel, targets) {
            let Some(partner) = body.mirror.get(bi).copied().flatten() else { continue };
            let pinned = body.limb_with(skel, partner)
                .is_some_and(|limb| self.kinematics.pinned.contains(&limb.end()));
            if !pinned && !targets.contains(&partner) {
                targets.push(partner);
            }
        }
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
                if bi < skel.bones.len() && prev.get(bi).is_none_or(|old| !old.same_pose(tf)) {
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
                .on_hover_text(format!("목록의 앞 동작으로 바꿉니다(단축키: {}).", self.prefs.shortcuts.text(Action::PrevClip)))
                .on_disabled_hover_text("전환할 애니메이션 클립이 없습니다.")
                .clicked()
            {
                self.cycle_clip(-1);
            }
            crate::lang::pinned_combo("clip_select", crate::lang::name_tail(&clip_label, name_len), 150.0)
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
                .on_hover_text(format!("{clip_label}\n\n고칠 동작(클립)을 고릅니다. 목록은 다시 누르거나 Esc를 누를 때까지 열려 있습니다."));
            if ui
                .add_enabled(has_clips, egui::Button::new("▶").small())
                .on_hover_text(format!("목록의 다음 동작으로 바꿉니다(단축키: {}).", self.prefs.shortcuts.text(Action::NextClip)))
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
                                st.rename(&name);
                            }
                        }
                    });
                    egui::Grid::new("clip_dur_fps_grid")
                        .num_columns(3)
                        .spacing([6.0, 3.0])
                        .show(ui, |ui| {
                            if grid_slider(
                                ui,
                                t("길이", "Length"),
                                &mut dur,
                                0.1..=120.0,
                                egui::SliderClamping::Never,
                                Some(2),
                                true,
                                "s",
                                "동작의 전체 길이(초)를 늘이거나 줄입니다. 끝에 시간을 더하거나 자를 때 씁니다.",
                            )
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
                            if grid_slider(
                                ui,
                                t("초당 프레임", "FPS"),
                                &mut fps,
                                1.0..=240.0,
                                egui::SliderClamping::Edits,
                                Some(0),
                                false,
                                "fps",
                                "1초에 몇 프레임으로 보여 줄지 정합니다. 보통 30 또는 60을 씁니다.",
                            )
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
                    .on_hover_text("키가 없는 새 동작을 만듭니다. 자세를 처음부터 잡을 때 씁니다.")
                    .on_disabled_hover_text("먼저 모델을 불러오세요.")
                    .clicked()
                {
                    ui.close();
                    let name = format!("Clip_{}", self.stacks.len() + 1);
                    self.add_clips("새 클립", vec![LayerStack::from_base(Clip::new_empty(name, 2.0, 60.0))]);
                }
                if ui
                    .add_enabled(has_stack, egui::Button::new(t("복제", "Duplicate")))
                    .on_hover_text("지금 동작을 레이어까지 통째로 복사해 새 동작으로 만듭니다. 원래 것을 남겨 두고 바꿔 볼 때 씁니다.")
                    .on_disabled_hover_text("복제할 클립이 없습니다.")
                    .clicked()
                {
                    ui.close();
                    self.abandon_clip_edits(self.active_stack);
                    if let Some(mut dup) = self.current_stack().cloned() {
                        dup.base.name = format!("{}_copy", dup.base.name);
                        // The copy is another clip: its intent and checks start over.
                        dup.receipt = 0;
                        let source = self.active_stack;
                        let dest = self.stacks.len();
                        self.add_clips("클립 복제", vec![dup]);
                        for p in &mut self.attached_props {
                            let copy: Vec<_> = p.tracks.iter().filter(|t| Some(t.clip) == source).cloned().collect();
                            p.tracks.extend(copy.into_iter().map(|mut t| { t.clip = dest; t }));
                        }
                        self.sync_prop_tracks_to_side();
                        self.status_msg = "클립 복제 완료".to_string();
                    }
                }
                if ui
                    .add_enabled(has_stack, egui::Button::new(t("삭제", "Delete")))
                    .on_hover_text("지금 동작을 목록에서 지웁니다. 되돌리기(Ctrl+Z)로 다시 살릴 수 있습니다.")
                    .on_disabled_hover_text("삭제할 클립이 없습니다.")
                    .clicked()
                {
                    ui.close();
                    if let Some(idx) = self.active_stack {
                        if idx < self.stacks.len() {
                            self.abandon_clip_edits(Some(idx));
                            let gone = self.stacks.remove(idx);
                            let layout = Some(Box::new(self.stage_layout()));
                            self.clips_moved(idx, 1, 0);
                            self.record_project("클립 삭제", UndoStep::Clips { at: idx, remove: 0, insert: vec![gone], active: Some(Some(idx)), layout });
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
            .on_hover_text("동작의 이름, 길이, 1초당 프레임 수를 바꾸고, 새 동작을 만들거나 복사하고 지웁니다.");

            // ---- moving through time
            ui.separator();
            if ui
                .add_enabled(has_stack, egui::Button::new(t("◀ 키", "◀ Key")))
                .on_hover_text(format!("{} ({})", t("고른 본의 바로 앞 키로 이동합니다. 선택이 없으면 모든 본에서 찾습니다.", "Jump to the previous key on selected bones, or all bones with no selection."), self.prefs.shortcuts.text(Action::PrevKey)))
                .on_disabled_hover_text(t("클립이 없습니다.", "Open a clip first."))
                .clicked()
            {
                self.jump_to_key(false);
            }
            if ui
                .add_enabled(has_stack, egui::Button::new("◀ 1F"))
                .on_hover_text(format!("1프레임 이전으로 이동 (단축키: {})", self.prefs.shortcuts.text(Action::PrevFrame)))
                .on_disabled_hover_text("클립이 없습니다.")
                .clicked()
            {
                self.step_frame(-1);
            }
            ui.toggle_value(&mut self.reverse, t("◀ 역재생", "◀ Reverse"))
                .on_hover_text(t("재생 방향을 바꿉니다. 시작점에서 역재생하면 구간 끝부터 재생합니다.", "Reverse direction. From the start, play backwards from the end."));
            ui.toggle_value(&mut self.ping_pong, t("⇄ 왕복", "⇄ Ping-pong"))
                .on_hover_text(t("작업 구간 또는 클립 양끝에서 방향을 바꿔 계속 재생합니다. 반복 설정보다 우선합니다.", "Keep reversing at range or clip ends. Overrides repeat."));
            let play_txt = if self.playing { t("■ 멈춤", "■ Pause") } else { t("▶ 재생", "▶ Play") };
            if ui
                .add_enabled(has_stack, egui::Button::new(play_txt).min_size(egui::vec2(68., 0.)))
                .on_hover_text(format!("애니메이션 재생/일시정지 (단축키: {})", self.prefs.shortcuts.text(Action::PlayPause)))
                .on_disabled_hover_text("재생할 클립이 없습니다.")
                .clicked()
            {
                self.run_action(Action::PlayPause, &ctx);
            }
            if ui
                .add_enabled(has_stack, egui::Button::new("1F ▶"))
                .on_hover_text(format!("1프레임 다음으로 이동 (단축키: {})", self.prefs.shortcuts.text(Action::NextFrame)))
                .on_disabled_hover_text("클립이 없습니다.")
                .clicked()
            {
                self.step_frame(1);
            }
            if ui
                .add_enabled(has_stack, egui::Button::new(t("키 ▶", "Key ▶")))
                .on_hover_text(format!("{} ({})", t("고른 본의 바로 다음 키로 이동합니다. 선택이 없으면 모든 본에서 찾습니다.", "Jump to the next key on selected bones, or all bones with no selection."), self.prefs.shortcuts.text(Action::NextKey)))
                .on_disabled_hover_text(t("클립이 없습니다.", "Open a clip first."))
                .clicked()
            {
                self.jump_to_key(true);
            }

            crate::lang::sticky_combo("play_speed", format!("{:.2}x", self.playback_speed), 58.0)
                .show_ui(ui, |ui| {
                    for spd in [0.25_f32, 0.5, 1.0, 2.0] {
                        if ui.selectable_value(&mut self.playback_speed, spd, format!("{spd:.2}x"))
                            .on_hover_text(t("재생 속도만 바꿉니다. 작업실 줄에서 이 방에만 적용할 수 있습니다.", "Change preview speed. Use the room bar to limit changes to this room.")).changed() {
                            self.save_view_defaults();
                        }
                    }
                })
                .response
                .on_hover_text(crate::lang::playback_speed_tip())
                .on_disabled_hover_text(crate::lang::playback_speed_tip());
            if let Some(st) = self.current_stack() {
                let (label, worst) = format_timeline_counter(self.play_time, st.duration(), st.fps());
                let font = egui::TextStyle::Monospace.resolve(ui.style());
                let slot_w = ui.painter().layout_no_wrap(worst, font, egui::Color32::WHITE).size().x.ceil() + 4.0;
                ui.add_sized(
                    [slot_w, ui.spacing().interact_size.y],
                    egui::Label::new(egui::RichText::new(label).monospace())
                        .wrap_mode(egui::TextWrapMode::Extend)
                        .selectable(false),
                )
                .on_hover_text("지금 프레임 / 전체 프레임 수 (지금 시각, 초)");
            }

            // ---- the one range every range tool uses
            if self.shown(Feature::WorkRange) {
                ui.separator();
                ui.checkbox(&mut self.use_work_range, t("작업 구간", "Work Range"))
                    .on_hover_text("켜면 이 구간만 반복 재생하고, 구간만 남기기·부드럽게·구간 고정·물리·양손 잡기가 이 구간에만 적용됩니다. 끄면 클립 전체입니다.");
                if ui
                    .add_enabled(has_stack, egui::Button::new(t("[ 시작", "[ In")))
                    .on_hover_text(format!("지금 시간을 작업 구간의 시작으로 정합니다 (단축키: {}).", self.prefs.shortcuts.text(Action::RangeIn)))
                    .on_disabled_hover_text("클립이 없습니다.")
                    .clicked()
                {
                    self.run_action(Action::RangeIn, &ctx);
                }
                if ui
                    .add_enabled(has_stack, egui::Button::new(t("끝 ]", "Out ]")))
                    .on_hover_text(format!("지금 시간을 작업 구간의 끝으로 정합니다 (단축키: {}).", self.prefs.shortcuts.text(Action::RangeOut)))
                    .on_disabled_hover_text("클립이 없습니다.")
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
                .on_disabled_hover_text("클립과 삭제할 키/본을 선택하세요.")
                .clicked()
            {
                if !self.delete_selected_keys() {
                    self.delete_keys_at_current_time(self.all_bones_selected);
                }
            }
            sticky_menu(ui, t("키 ▼", "Keys ▼"), |ui| {
                if ui
                    .add_enabled(self.model.is_some(), egui::Button::new(t("전체 본에 키 찍기", "Key All Bones")).shortcut_text(self.prefs.shortcuts.text(Action::KeyAll)))
                    .on_hover_text("지금 프레임에 온몸의 모든 본 자세를 키로 저장합니다. 이 자세를 확실히 남길 때 씁니다.")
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
                        .on_hover_text("고른 구간을 20%쯤(적어도 1프레임) 줄여 그 부분을 빠르게 만듭니다. 고른 상자 양끝의 ◀/▶를 끌면 원하는 만큼 직접 줄일 수 있습니다.")
                        .on_disabled_hover_text("타임라인 아래쪽을 끌어 2프레임 이상 구간을 먼저 고르세요.")
                        .clicked()
                    {
                        self.apply_quick_stretch_selected(0.8);
                    }
                    if ui
                        .add_enabled(can_stretch_sel, egui::Button::new(t("선택 구간 늘리기 ▶", "Stretch Selection ▶")))
                        .on_hover_text("고른 구간을 25%쯤(적어도 1프레임) 늘려 그 부분을 느리게 만듭니다. 고른 상자 양끝의 ◀/▶를 끌면 원하는 만큼 직접 늘릴 수 있습니다.")
                        .on_disabled_hover_text("타임라인 아래쪽을 끌어 2프레임 이상 구간을 먼저 고르세요.")
                        .clicked()
                    {
                        self.apply_quick_stretch_selected(1.25);
                    }
                    if ui
                        .add_enabled(can_stretch_sel, egui::Button::new(t("선택 구간을 전체 본으로 넓히기", "Extend Selection to All Bones")))
                        .on_hover_text("고른 시간 구간을 모든 본의 줄로 넓힙니다. 그다음 늘리거나 줄이면 온몸 동작이 함께 바뀝니다.")
                        .on_disabled_hover_text("타임라인 아래쪽을 끌어 2프레임 이상 구간을 먼저 고르세요.")
                        .clicked()
                    {
                        if let Some((t_mn, t_mx)) = sel_bounds {
                            self.expand_selection_to_all_bones_in_range(t_mn, t_mx);
                        }
                    }
                }
            })
            .on_hover_text("온몸에 키를 찍거나, 고른 구간을 줄이고 늘려 그 부분의 빠르기를 바꿉니다.");

            if self.shown(Feature::Markers) {
                let marker_count = self.current_stack().map_or(0, |s| s.markers.len());
                let (mut jump_to, mut delete_idx, mut rename, mut add) = (None, None, None, false);
                sticky_menu(ui, format!("{} ({marker_count}) ▼", t("마커", "Markers")), |ui| {
                    for (action, label) in [(Action::PrevMarker, t("이전 마커", "Previous marker")), (Action::NextMarker, t("다음 마커", "Next marker"))] {
                        if ui.add_enabled(marker_count > 0, egui::Button::new(label).shortcut_text(self.prefs.shortcuts.text(action)))
                            .on_hover_text(t("재생을 멈추고 이 방향의 가까운 마커로 이동합니다.", "Stop at the nearest marker in this direction."))
                            .on_disabled_hover_text(t("먼저 마커를 추가하세요.", "Add a marker first.")).clicked() {
                            self.jump_to_marker(action == Action::NextMarker);
                        }
                    }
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
                .on_hover_text("'발 닿음', '타격'처럼 중요한 순간에 표시(마커)를 달고, 이름을 바꾸고, 옮기고, 지웁니다.");
                if let Some((i, name)) = rename {
                    self.record_run(("marker name", i), "마커 이름");
                    if let Some(st) = self.current_stack_mut() {
                        st.markers[i].auto_draft = false;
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
                    .on_hover_text("켜면 본을 움직일 때마다 지금 시각에 키가 저절로 찍힙니다. 맨 아래 줄에도 켜짐이 보입니다.");
                ui.checkbox(&mut self.looping, t("반복 재생", "Loop"))
                    .on_hover_text("끝까지 재생하면 처음부터 다시 재생합니다. 반복 동작을 볼 때 켭니다.");
                ui.checkbox(&mut self.timeline_snap_frames, t("프레임 눈금에 맞추기", "Snap to Frames"))
                    .on_hover_text("시간 막대나 키를 끌 때 프레임 눈금에 딱 맞춰 멈춥니다. 끄는 중에 Alt를 누르면 눈금 사이로도 움직입니다.");
                ui.checkbox(&mut self.timeline_ripple_scale, t("늘리고 줄일 때 뒤 키도 밀기", "Ripple"))
                    .on_hover_text("고른 구간 양끝의 ◀/▶를 끌어 늘리거나 줄일 때, 그 뒤의 키와 동작 길이도 함께 밀거나 당깁니다. 끄면 뒤쪽 키는 제자리에 있습니다.");
                ui.checkbox(&mut self.dopesheet_only_selected, t("선택한 본 트랙만 보기", "Only Selected Tracks"))
                    .on_hover_text("켜면 고른 본의 키 줄만 보여 줍니다. 본이 많아 키를 찾기 어려울 때 씁니다.");
                if ui
                    .button(t("전체 구간 보기", "Fit Whole Clip"))
                    .on_hover_text("동작 전체가 한눈에 들어오게 타임라인을 넓히거나 좁힙니다.")
                    .clicked()
                {
                    self.reset_timeline_view();
                }
            })
            .on_hover_text("자동 키 찍기, 반복 재생, 눈금에 맞추기, 타임라인 보기 방식을 정합니다.");

            if self.shown(Feature::LayersTab) {
                self.draw_timeline_layer_controls(ui);
                if !self.basic() {
                    if let Some(idx) = self.active_stack.filter(|&i| self.stacks.get(i).is_some_and(|s| s.auto_fix.enabled)) {
                        let mut cfg = self.stacks[idx].auto_fix.clone();
                        let (label, hint) = if cfg.expert_enabled {
                            (t("자동 보정 켜짐 · 끄기", "Auto fix on · Disable"),
                             t("편집 뒤 자동으로 고칩니다. 누르면 자동 보정을 끄고 보정 레이어를 지웁니다.",
                               "Corrections run after edits. Click to disable and remove the fix layer."))
                        } else {
                            (t("일반 보정 일시정지 · 끄기", "Simple fixes paused · Disable"),
                             t("기존 결과는 다음 편집까지 남습니다. 누르면 지금 지우고 일반 모드에서도 자동 보정을 끕니다.",
                               "Previous fixes stay until the next edit. Click to remove them now and disable simple fixes."))
                        };
                        if simple::button(ui, label, hint) {
                            cfg.enabled = false;
                            self.set_fixes(idx, cfg);
                        }
                    }
                }
            }
            self.manifold_timeline_button(ui);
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
        let fps = self.current_stack().map(|s| s.fps()).unwrap_or(60.0).max(1.0) as f64;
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
                let color = egui::Color32::from_rgb(175, 182, 198);
                let layout = |text| painter.layout_no_wrap(text, egui::FontId::monospace(10.5), color);
                let mut label = layout(lbl);
                let right = track_area_right - 4.0;
                if x + 3.0 + label.size().x > right {
                    label = layout(f_cur.to_string());
                }
                let left = (x + 3.0).min(right - label.size().x);
                if left >= track_area_left {
                    painter.galley(egui::pos2(left, rect.min.y + 4.0), label, color);
                }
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
                let parts: Vec<_> = rest.iter().map(|r| body.parts.get(r.0).copied()).collect();
                let mut rest: Vec<Option<_>> = rest.into_iter().map(Some).collect();
                for (pi, part) in BodyPartGroup::ALL.iter().enumerate() {
                    let members: Vec<_> = (0..rest.len()).filter(|&i| parts[i] == Some(*part)).filter_map(|i| rest[i].take()).collect();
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

        // Paint only. Key, marker and ruler hit testing stays with the timeline.
        if let Some((start, end)) = self.manifold_range() {
            let x0 = x_for_time(start).clamp(track_area_left, track_area_right);
            let x1 = x_for_time(end).clamp(track_area_left, track_area_right);
            if x1 > x0 {
                let y = rect.min.y + ruler_h;
                painter.rect_filled(egui::Rect::from_min_max(egui::pos2(x0, y - 4.0), egui::pos2(x1, y)),
                    0.0, egui::Color32::from_rgb(156, 142, 245));
            }
        }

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
                        if ui
                            .button(t("이 키 지우기", "Delete This Key"))
                            .on_hover_text("마우스로 가리킨 키 하나만 지웁니다.")
                            .clicked()
                        {
                            pick = Some(Pick::DeleteKey(bi, kt));
                        }
                    }
                    if let Some(kt) = m.column {
                        if ui
                            .button(t("이 시간의 전체 본 키 지우기", "Delete Every Key at This Time"))
                            .on_hover_text("이 프레임에 있는 모든 본의 키를 한꺼번에 지웁니다. 잘못 찍은 프레임을 통째로 없앨 때 씁니다.")
                            .clicked()
                        {
                            pick = Some(Pick::DeleteColumn(kt));
                        }
                    }
                    if self.selected_keys.len() > 1
                        && ui
                            .button(format!("{} ({})", t("선택한 키 지우기", "Delete Selected Keys"), self.selected_keys.len()))
                            .on_hover_text("타임라인에서 골라 둔 키들을 한꺼번에 지웁니다.")
                            .clicked()
                    {
                        pick = Some(Pick::DeleteSelected);
                    }
                    if m.key.is_some() || m.column.is_some() || self.selected_keys.len() > 1 {
                        ui.separator();
                    }
                    let frame = (m.time * fps).round() as i64;
                    if ui
                        .button(format!("{} ({frame}F)", t("여기로 이동", "Go Here")))
                        .on_hover_text("재생 위치를 클릭한 프레임으로 바로 옮깁니다.")
                        .clicked()
                    {
                        pick = Some(Pick::Go);
                    }
                    if ui
                        .add_enabled(self.has_any_bone_selected(), egui::Button::new(t("여기에 키 찍기", "Key Here")))
                        .on_hover_text("고른 본의 지금 자세를 클릭한 프레임에 키로 저장합니다.")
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
                        .on_hover_text("누른 시각을 작업 구간의 시작으로 잡습니다. 작업 구간은 반복 재생과 다듬기 도구가 쓰는 범위입니다.")
                        .on_disabled_hover_text("먼저 클립을 여세요.")
                        .clicked()
                    {
                        pick = Some(Pick::RangeIn);
                    }
                    if ui
                        .add_enabled(has_clip, egui::Button::new(t("여기를 작업 구간 끝으로", "Work Range Ends Here")))
                        .on_hover_text("누른 시각을 작업 구간의 끝으로 잡습니다. 작업 구간은 반복 재생과 다듬기 도구가 쓰는 범위입니다.")
                        .on_disabled_hover_text("먼저 클립을 여세요.")
                        .clicked()
                    {
                        pick = Some(Pick::RangeOut);
                    }
                    if ui
                        .button(t("전체 구간 보기", "Fit Whole Clip"))
                        .on_hover_text("동작 전체가 한눈에 들어오게 타임라인을 넓히거나 좁힙니다.")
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
                                        orig_range: (self.work_start,self.work_end),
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

                    // In Simple mode the first drag can also pick a diamond.
                    if self.basic() && !started_action {
                        let hit = if pos.y <= summary_y0 + row_h {
                            all_keys.iter().find(|&&kt| (x_for_time(kt) - pos.x).abs() <= 7.5)
                                .map(|&kt| self.collect_all_bone_keys_at(kt))
                        } else {
                            let ri = ((pos.y - summary_y0 - row_h) / row_h).floor() as usize;
                            track_rows.get(ri + self.dopesheet_scroll_row).and_then(|(bi,_,keys,_)|
                                keys.iter().find(|&&kt| (x_for_time(kt) - pos.x).abs() <= 7.5)
                                    .map(|&kt| vec![(*bi,kt)]))
                        };
                        if let Some(items) = hit {
                            if !items.iter().any(|&(bi,kt)| self.has_key_selected(bi,kt)) {
                                self.selected_keys = items;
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
                        orig_play_time, orig_range,
                        ..
                    }) => {
                        (self.work_start,self.work_end) = orig_range;
                        Some((base_stack, items, Some(orig_play_time)))
                    }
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
                                if next_stack.auto_fix.enabled { next_stack.set_auto_fix_muted(true); }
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
                                cur_max, ..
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
                                if next_stack.auto_fix.enabled { next_stack.set_auto_fix_muted(true); }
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
                "본과 클립을 선택하면 커브가 표시됩니다.",
                "Select a bone and a clip to see its curves.",
            ));
            return;
        };
        let play_time = self.play_time;
        let snap = self.timeline_snap_frames;
        let Some(stack_idx) = self.active_stack.filter(|&i| i < self.stacks.len()) else {
            ui.label(t(
                "본과 클립을 선택하면 커브가 표시됩니다.",
                "Select a bone and a clip to see its curves.",
            ));
            return;
        };
        let mut stack_copy = self.stacks[stack_idx].clone();
        let selected = self.effective_selected_bones();
        let res = self.graph_editor.draw(ui, &mut stack_copy, stack_idx, bi, &selected, play_time, snap);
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

    fn restore_gizmo(&mut self, bone_index: usize, restore_local: Transform) {
        if let (Some(idx), Some(snap)) = (self.active_stack, self.gizmo_drag_snapshot.take()) {
            if let Some(stack) = self.stacks.get_mut(idx) {
                *stack = snap;
            }
            self.simple.muted = None;
            self.sync_working_pose();
        }
        if let Some(start_pose) = self.ik_drag_start_pose.take() {
            self.working_pose = start_pose;
        } else if let Some(slot) = self.working_pose.get_mut(bone_index) {
            *slot = restore_local;
        }
    }

    fn finish_arc(&mut self, cancel: bool) {
        self.arc_drag_key = None;
        if let Some((base, pose, time)) = self.arc_base.take() {
            if cancel {
                self.simple.muted = None;
                if let Some(stack) = self.current_stack_mut() {
                    *stack = base;
                }
                self.play_time = time;
                self.working_pose = pose;
            } else {
                self.record_clip("3D 아크 키 옮기기", base);
            }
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

        if let (Some(render_state), Some(tex_id)) = (frame.wgpu_render_state(), self.window.as_ref().map(|w| w.tex_id))
        {
            if self.window.as_mut().unwrap().renderer.resize(&render_state.device, px_w, px_h) {
                render_state
                    .renderer
                    .write()
                    .update_egui_texture_from_wgpu_texture(
                        &render_state.device,
                        self.window.as_mut().unwrap().renderer.color_view(),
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
                (_, Some(m)) if self.stage_preview.is_some() => {
                    let pose = self.stage_preview.as_ref().unwrap();
                    (m.skeleton.compute_world_matrices(pose), m.skeleton.compute_skin_matrices(pose))
                }
                _ => self.current_pose_matrices(),
            };
            if std::mem::take(&mut self.model_upload) {
                if let Some(m) = &self.model {
                    self.window.as_mut().unwrap().renderer.upload_model(&render_state.device, &render_state.queue, m);
                } else {
                    self.window.as_mut().unwrap().renderer.clear_model();
                }
            }
            if std::mem::take(&mut self.props_upload) {
                self.window.as_mut().unwrap().renderer.upload_props(&render_state.device, &render_state.queue, &self.attached_props);
            }
            if self.rig_ui.needs_upload {
                if let Some(m) = &self.model {
                    self.window.as_mut().unwrap().renderer.update_vertices(&render_state.queue, m);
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
                            let mut keys = st.active_clip().all_key_times();
                            for p in self.attached_props.iter().filter(|p| p.visible) {
                                for track in p.tracks.iter().filter(|tr| Some(tr.clip) == self.active_stack) {
                                    keys.extend(track.keys.iter().map(|k| k.0));
                                }
                            }
                            keys.sort_by(f64::total_cmp);
                            keys.dedup_by(|a, b| (*a - *b).abs() < KEY_EPS);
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
                        if self.preview_floor() {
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
                                        prop_skins(wm, &self.attached_props, self.active_stack, t),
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
            self.render_opts.visible_bones = self.visible_bones_for_viewport();
            self.render_opts.prop_skins = prop_skins(&world_mats, &self.attached_props, self.active_stack, self.play_time);
            let aspect = (px_w as f32) / (px_h as f32).max(1.0);
            let view_proj = self.camera.view_proj(aspect);

            if let Some(model) = &self.model {
                let stack = self.active_stack.and_then(|i| self.stacks.get(i));
                self.window.as_mut().unwrap().renderer.show_morphs(&render_state.queue, model, stack, self.play_time);
            }

            self.window.as_mut().unwrap().renderer.render(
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
            let owns_pointer = (response.hovered() || response.is_pointer_button_down_on())
                && ctx.pointer_interact_pos().is_some_and(|p| rect.contains(p) && ctx.layer_id_at(p) == Some(response.layer_id));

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
            if let Some((bone, ..)) = self.arc_drag_key {
                if !self.show_trail || self.render_opts.selected_bone != Some(bone)
                    || self.rig_ui.draft.is_some() || self.rig_ui.paint || ctx.input(|i| i.key_pressed(egui::Key::Escape) || i.pointer.secondary_pressed()) {
                    self.finish_arc(true);
                } else if !ctx.input(|i| i.pointer.primary_down()) {
                    self.finish_arc(false);
                }
            }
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

                    let mut hovered_arc_key = None;
                    let mut closest = 9.0;
                    for s in &samples {
                        let Some((sp, _)) = project_point(s.world_pos, view_proj, rmin, rsize) else {
                            continue;
                        };
                        let p2 = egui::pos2(sp.x, sp.y);
                        if s.is_keyframe {
                            let d = pointer.map_or(999.0, |mp| mp.distance(p2));
                            if d <= closest && !self.stage_tools.grease_enabled && owns_pointer && !self.gizmo.is_dragging() && !capsule_busy && !alt_down {
                                closest = d;
                                hovered_arc_key = Some((s.time, s.world_pos, p2));
                            }
                            let is_active = self.arc_drag_key.is_some_and(|(db, dt, ..)| db == bi && (dt - s.time).abs() <= KEY_EPS);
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
                        if let (Some((kt, wp, center)), Some(press)) = (hovered_arc_key, pointer) {
                            self.arc_drag_key = Some((bi, kt, wp, press, center - press));
                            arc_busy = true;
                        }
                    }

                    if let (Some((db, kt, plane_pt, press, offset)), Some(mp)) = (self.arc_drag_key, pointer) {
                        if primary_down && (self.arc_base.is_some() || mp.distance(press) >= 4.) {
                            let mp = mp + offset;
                            let normal = (plane_pt - self.camera.eye()).normalize_or(Vec3::NEG_Z);
                            if let Some((ro, rd)) = screen_ray(Vec2::new(mp.x, mp.y), rmin, rsize, view_proj) {
                                let denom = rd.dot(normal);
                                let hit = (plane_pt - ro).dot(normal) / denom;
                                if denom.abs() > 1e-5 && hit > 0. {
                                    if self.arc_base.is_none() {
                                        self.stop_playing();
                                        self.arc_base = Some((st, self.working_pose.clone(), self.play_time));
                                    }
                                    let mut stack = self.arc_base.as_ref().unwrap().0.clone();
                                    let base = stack.evaluate(&skel, kt);
                                    let world = skel.compute_world_matrices(&base);
                                    let mut cfg = self.kinematics.clone();
                                    cfg.grip_bone = self.held_weapon().map(|w| w.0);
                                    cfg.set_all(KinematicMode::Ik);
                                    let next = solve_viewport_translate_drag(
                                        &skel,
                                        &base,
                                        &world,
                                        &[db],
                                        db,
                                        ro + rd * hit - plane_pt,
                                        &cfg,
                                        None,
                                    );
                                    let mut next = self.with_symmetry(&skel, &base, next, &[db], db);
                                    if cfg.apply_limits {
                                        anim_core::anatomy::clamp_edit(&skel, &base, &mut next, self.held_weapon().map(|w| w.0));
                                    }
                                    for (cb, (&old, &new)) in base.iter().zip(&next).enumerate() {
                                        if !old.same_pose(new) {
                                            if self.prefs.fence_additive_to_range
                                                && self.use_work_range
                                                && self.work_end > self.work_start + KEY_EPS
                                            {
                                                stack.fence_additive_key(cb, kt, self.work_start, self.work_end, KEY_EPS);
                                            }
                                            stack.set_bone_pose_at(&skel, kt, cb, new, KEY_EPS);
                                        }
                                    }
                                    if let Some(slot) = self.current_stack_mut() {
                                        *slot = stack;
                                    }
                                    self.play_time = kt;
                                    self.sync_working_pose();
                                }
                            }
                        }
                    }
                }
            }

            // Live 3D Constraint Handles (IK Targets, Pole Vectors, Aim Targets)
            let mut constraint_busy = self.constraints_ui.is_dragging();
            if !ctx.input(|i| i.pointer.primary_down()) || self.rig_ui.draft.is_some() || self.rig_ui.paint
                || self.current_stack().is_none_or(|s| s.constraints.is_empty()) {
                self.constraints_ui.cancel_drag();
            }
            if self.rig_ui.draft.is_none() && !self.rig_ui.paint {
                if let Some(si) = self.active_stack.filter(|&i| i < self.stacks.len()) {
                    if !self.stacks[si].constraints.is_empty() {
                        let allow = owns_pointer && !self.stage_tools.grease_enabled && !self.gizmo.is_dragging()
                            && !capsule_busy
                            && !arc_busy
                            && !ctx.input(|i| i.modifiers.alt);
                        let mut st_copy = self.stacks[si].clone();
                        let (busy, edited) = self.constraints_ui.draw_and_interact_3d(
                            ctx,
                            &vp_painter,
                            &mut st_copy,
                            self.stopped_time(),
                            view_proj,
                            self.camera.eye(),
                            rect,
                            allow,
                        );
                        if edited {
                            self.stop_playing();
                            self.record_run("constraint_3d", "3D 목표 손잡이 이동");
                            self.stacks[si] = st_copy;
                            self.sync_working_pose();
                        }
                        constraint_busy |= busy;
                    }
                }
            }

            let cur_f = (self.play_time * self.current_stack().map(|s| s.fps()).unwrap_or(60.0) as f64).round() as i64;
            let grease_busy = self.stage_tools.draw_grease_pencil(ctx, &vp_painter, rect, cur_f, owns_pointer && !arc_busy && !constraint_busy && !capsule_busy);
            self.stage_tools.draw_reference_overlay(ctx, rect);
            self.stage_tools.draw_game_cam_pip(
                ctx,
                render_state,
                rect,
                self.model.as_ref(),
                self.active_stack.and_then(|i| self.stacks.get(i)),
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
            let mut gizmo_busy = capsule_busy || arc_busy || constraint_busy || grease_busy;
            // A ring was pressed and let go without moving: a click on the joint under it, if there is one.
            let mut ring_click = false;
            // Placing joints or painting weights owns the left mouse button.
            let rig_mode = self.rig_ui.draft.is_some() || self.rig_ui.paint;
            let mut prop_hit = None;
            if self.prop_target.is_some() && !rig_mode && self.show_controls {
                if let Some(model) = &self.model {
                    draw_control_points(
                        &vp_painter, &model.skeleton, &world_mats, view_proj, rect, None, &[], false,
                        vp_marquee_rect, self.render_opts.visible_bones.as_deref().unwrap_or(&[]),
                        &self.main_joint_overrides,
                    );
                }
                let can_start = !gizmo_busy && owns_pointer && !ctx.input(|i| i.modifiers.alt);
                let (busy, click, hit) = self.prop_viewport(ctx, &vp_painter, rect, view_proj, &world_mats, can_start);
                gizmo_busy |= busy;
                ring_click = click;
                prop_hit = hit;
            } else if self.show_controls && !rig_mode {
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
                        self.render_opts.visible_bones.as_deref().unwrap_or(&[]),
                        &self.main_joint_overrides,
                    );

                    self.kinematics.grip_bone = self.held_weapon().map(|w| w.0);
                    if !self.kinematics.pinned.is_empty() {
                        let pinned: Vec<usize> = self.kinematics.pinned.iter().copied().collect();
                        draw_pinned_bone_markers(&vp_painter, &world_mats, view_proj, rect, &pinned);
                    }

                    let selected = effective_bone.filter(|_| self.gizmo.is_dragging() || (!gizmo_busy && (owns_pointer || !ctx.input(|i| i.pointer.primary_pressed()))));
                    // Commit only when the pending press crosses the threshold. Snap and sample
                    // the source pose before the gizmo computes its first delta.
                    let gizmo_world = if self.gizmo.starts_drag(ctx, selected) {
                        let was_playing = self.playing;
                        let had_preview = self.motion_quality_ui.has_preview();
                        if had_preview {
                            self.motion_quality_ui.clear_preview();
                            self.sync_working_pose();
                        }
                        self.stop_playing();
                        self.ensure_active_stack();
                        self.gizmo_drag_snapshot = self.current_stack().cloned();
                        self.ik_drag_start_pose = Some(self.working_pose.clone());
                        self.mute_drag();
                        let base = if was_playing || had_preview || self.simple.muted.is_some() {
                            skel_clone.compute_world_matrices(&self.working_pose)
                        } else {
                            world_mats.clone()
                        };
                        self.gizmo_drag_start_world.insert(base).as_slice()
                    } else {
                        world_mats.as_slice()
                    };
                    let outcome = draw_and_interact_gizmo(
                        ctx,
                        &vp_painter,
                        &mut self.gizmo,
                        &skel_clone,
                        &self.working_pose,
                        gizmo_world,
                        view_proj,
                        self.camera.eye(),
                        self.camera.target,
                        rect,
                        selected,
                    );
                    ring_click = matches!(outcome, GizmoOutcome::DragEnded { changed: false })
                        && ctx.input(|i| i.pointer.primary_released());
                    gizmo_busy |= self.gizmo.is_dragging() || (!matches!(outcome, GizmoOutcome::Idle) && !ring_click);

                    match outcome {
                        GizmoOutcome::Idle => {}
                        GizmoOutcome::DragStarted => {
                            self.gizmo.limit_hit = false;
                        }
                        GizmoOutcome::Dragging {
                            bone_index,
                            new_local,
                            delta,
                        } => {
                            let mut targets = self.gizmo_target_bones();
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
                                let mut solved = self.with_symmetry(&skel_clone, &base_pose, solved, &targets, bone_index);
                                self.gizmo.limit_hit = self.hold_joint_limits(&skel_clone, &mut solved);
                                self.apply_pose_diff_to_working_and_key(&skel_clone, &solved);
                                self.apply_floor_to_working_pose(Some(bone_index));
                            } else {
                                let world_scale = matches!(delta, GizmoDragDelta::Scale { world_axis: Some(_), .. });
                                if world_scale {
                                    self.world_scale_targets(&skel_clone, &mut targets);
                                }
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
                                if !world_scale {
                                    next_pose = self.with_symmetry(&skel_clone, &base_pose, next_pose, &targets, bone_index);
                                }
                                self.gizmo.limit_hit = self.hold_joint_limits(&skel_clone, &mut next_pose);
                                self.apply_pose_diff_to_working_and_key(&skel_clone, &next_pose);
                                self.apply_floor_to_working_pose(Some(bone_index));
                            }
                        }
                        GizmoOutcome::DragEnded { changed } => {
                            self.gizmo.limit_hit = false;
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
                            self.gizmo.limit_hit = false;
                            self.gizmo_drag_start_world = None;
                            self.gizmo_cancelled_frame = true;
                            self.rmb_cancel = true;
                            self.restore_gizmo(bone_index,restore_local);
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
                if !ring_click && self.vp_box_select_start.is_none()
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
                                let (ids, mats) = shown_bones(&world_mats, self.render_opts.visible_bones.as_deref());
                                let picked: Vec<usize> = pick_bones_in_rect_2d(
                                    Vec2::new(sel_r.min.x, sel_r.min.y),
                                    Vec2::new(sel_r.max.x, sel_r.max.y),
                                    rmin,
                                    rsize,
                                    view_proj,
                                    &mats,
                                )
                                .into_iter()
                                .map(|k| ids[k])
                                .collect();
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
                                        "본 {n}개 선택됨 (화면 손잡이로 함께 조작 · Shift 드래그 추가 · Ctrl 드래그 제외)"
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
                && (ring_click || response.clicked_by(egui::PointerButton::Primary))
            {
                if let Some(pos) = response.interact_pointer_pos()
                    .or_else(|| ctx.input(|i| i.pointer.latest_pos()))
                    .filter(|p| rect.contains(*p))
                {
                    let rmin = Vec2::new(rect.min.x, rect.min.y);
                    let rsize = Vec2::new(rect.width(), rect.height());
                    let (ids, mats) = shown_bones(&world_mats, self.render_opts.visible_bones.as_deref());
                    if let Some(target) = prop_hit {
                        self.select_prop(target);
                    } else if let Some(picked) =
                        pick_bone_2d(Vec2::new(pos.x, pos.y), rmin, rsize, view_proj, &mats, 18.0).map(|k| ids[k])
                    {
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
                    } else if !shift && !ctrl && !ring_click && (self.has_any_bone_selected() || self.prop_target.is_some()) {
                        self.select_single_bone(None);
                        self.status_msg = "본 선택 해제".to_string();
                    }
                }
            }

            // A right-click that is not a drag opens the menu of the bone under the cursor.
            if !rig_mode && !self.rmb_cancel {
                if response.secondary_clicked() {
                    let (ids, mats) = shown_bones(&world_mats, self.render_opts.visible_bones.as_deref());
                    let picked = response.interact_pointer_pos().and_then(|pos| {
                        pick_bone_2d(
                            Vec2::new(pos.x, pos.y),
                            Vec2::new(rect.min.x, rect.min.y),
                            Vec2::new(rect.width(), rect.height()),
                            view_proj,
                            &mats,
                            18.0,
                        )
                        .map(|k| ids[k])
                    });
                    if let Some(b) = picked.filter(|b| !self.is_bone_selected(*b)) {
                        self.select_single_bone(Some(b));
                    }
                }
                let mut menu_action = None;
                let (main_mark, mut main_pick) = (self.main_joint_mark(), None);
                response.context_menu(|ui| {
                    if self.has_any_bone_selected() {
                        menu_action = bone_menu(ui, &self.prefs.shortcuts, main_mark, &mut main_pick);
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
                        (t("전체 본에 키 찍기", "Key All Bones"), "지금 시각에 온몸의 모든 본 자세를 키로 저장합니다.", Action::KeyAll),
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
                if let Some(value) = main_pick {
                    self.set_main_joint_choice(value);
                }
            }

            if rig_mode && !self.basic() {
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
/// The viewport picks only the bones it draws: `world_mats` cut to those, with their real indices.
fn shown_bones(world_mats: &[Mat4], visible: Option<&[bool]>) -> (Vec<usize>, Vec<Mat4>) {
    (0..world_mats.len())
        .filter(|&i| visible.is_none_or(|v| v.get(i).copied().unwrap_or(true)))
        .map(|i| (i, world_mats[i]))
        .unzip()
}

/// `mark` is the main-joint choice of the picked bones, ticked in `점 표시 ▶`; a choice there lands in `main_pick`.
fn bone_menu(ui: &mut egui::Ui, keys: &Shortcuts, mark: Option<Option<bool>>, main_pick: &mut Option<Option<bool>>) -> Option<Action> {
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
    ui.separator();
    ui.menu_button(t("점 표시 ▶", "Dot Display ▶"), |ui| {
        for (value, label, tip) in [
            (Some(true), t("주요 관절로", "Main Joint"), "이 본을 주요 관절로 표시합니다. 보조 본 숨김 상태에서도 큰 점으로 보이고 클릭할 수 있습니다. 점이 보이는지만 바뀌고 움직임은 그대로입니다."),
            (Some(false), t("보조 본으로", "Helper Bone"), "이 본을 보조 본으로 표시합니다. 평소에는 화면에서 숨고, 고르거나 '보기 설정 ▼ > 보조 본 점 모두 보기'를 켜면 보입니다. 점이 보이는지만 바뀌고 움직임은 그대로입니다."),
            (None, t("자동으로", "Automatic"), "직접 지정한 표시 설정을 지우고 원래 자동 판정으로 되돌립니다. 점이 보이는지만 바뀌고 움직임은 그대로입니다."),
        ] {
            let text = if mark == Some(value) { format!("✓ {label}") } else { format!("   {label}") };
            if ui.button(text).on_hover_text(tip).clicked() {
                *main_pick = Some(value);
            }
        }
    })
    .response
    .on_hover_text("고른 본의 점을 평소에도 보이게 할지, 숨길지 정합니다. 점이 보이는지만 바뀌고 움직임은 그대로입니다.");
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
    let resp = ui
        .selectable_label(is_sel, label)
        .on_hover_text("누르면 이 본을 고릅니다. Ctrl을 누른 채 누르면 여러 개를 고르고, 오른쪽 버튼을 누르면 메뉴가 열립니다.");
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
        if let Some(action) = bone_menu(ui, keys, clicks.main_mark, &mut clicks.main_pick) {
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

    pub(super) fn shared_test_render_state() -> egui_wgpu::RenderState {
        static SHARED: std::sync::OnceLock<egui_wgpu::RenderState> = std::sync::OnceLock::new();
        SHARED
            .get_or_init(|| {
                let _gpu = crate::renderer::WGPU_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
                let config = egui_wgpu::WgpuConfiguration::default();
                let instance = pollster::block_on(config.wgpu_setup.new_instance());
                pollster::block_on(egui_wgpu::RenderState::create(
                    &config, &instance, None, Default::default(),
                ))
                .unwrap()
            })
            .clone()
    }

    fn viewport_fixture() -> (egui::Context, eframe::Frame, AnimApp) {
        let ctx = egui::Context::default();
        let mut cc = eframe::CreationContext::_new_kittest(ctx.clone());
        cc.wgpu_render_state = Some(shared_test_render_state());
        let mut frame = eframe::Frame::_new_kittest();
        frame.wgpu_render_state = cc.wgpu_render_state.clone();
        // Start the review and viewport fixtures without the user's persisted shortcuts,
        // gizmo axes or autosaves. Keep explicit paths set by persistence tests.
        let scratch = TEST_PREFS_PATH.with_borrow(|p| p.is_none()).then(|| bundle_directory().unwrap());
        if let Some(dir) = &scratch {
            TEST_PREFS_PATH.set(Some(dir.join("ui_prefs.json")));
        }
        let mut app = AnimApp::new(&cc, None, None, None);
        if let Some(dir) = scratch {
            TEST_PREFS_PATH.set(None);
            std::fs::remove_dir(dir).unwrap();
        }
        app.change_mode(UiMode::Expert);
        ctx.set_zoom_factor(1.0);
        app.prefs.show_aux_bones = true;
        (ctx, frame, app)
    }

    // Creating many WGPU devices concurrently can stall the Windows graphics driver.
    pub(super) static TEST_DEVICE: std::sync::Mutex<()> = std::sync::Mutex::new(());

    pub(super) fn regression_app() -> AnimApp {
        let (_, _, mut app) = viewport_fixture();
        let skeleton = anim_core::Skeleton {
            fbx_frames: false,
            bones: vec![anim_core::Bone {
                name: "root".into(),
                parent: None,
                inverse_bind: Mat4::IDENTITY,
                rest_local: Transform::IDENTITY,
            }],
        };
        app.working_pose = skeleton.rest_pose();
        app.model = Some(Model {
            name: "test".into(),
            skeleton,
            primitives: vec![],
            materials: vec![],
            clips: vec![],
            bounds_min: -Vec3::ONE,
            bounds_max: Vec3::ONE,
        });
        app.model_path = Some("original.glb".into());
        app.stacks.push(LayerStack::from_base(Clip::new_empty("base", 2.0, 60.0)));
        app.active_stack = Some(0);
        app.select_single_bone(Some(0));
        app.auto_key = true;
        app
    }

    #[test]
    fn slash_lock_in_review_is_one_undo_step_and_reading_does_not_change_it() {
        let _device = TEST_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
        let mut app = regression_app();
        let before = app.stacks[0].clone();
        app.review.target_on = true;
        let req = RpcRequest {
            scene: None, id: 0, method: "lock_slash".into(),
            params: serde_json::json!({
                "target": app.review.target_json(), "min_speed_mps": 10.0,
                "cut_edge": "outer", "direction": "down"
            }),
        };
        let reply = app.editor_rpc(&req, None);
        assert!(reply.ok, "{:?}", reply.error);
        let locked = app.stacks[0].clone();
        assert!(locked.slash_intent.is_some());
        let revision = app.history.revision();
        // A one-bone fixture without a sword cannot be finalized.
        let read = app.read_rpc("finalize_slash", &serde_json::json!({}));
        assert!(!read.is_ok_and(|v| v["status"] == "finalized"));
        assert_eq!(app.history.revision(), revision);
        assert_eq!(app.stacks[0], locked);
        app.step_history(true).unwrap();
        assert_eq!(app.stacks[0].lock_history.last().unwrap()["mcp"], false);
        assert_eq!(app.stacks[0], LayerStack { lock_history:app.stacks[0].lock_history.clone(), ..before });
        assert!(!app.history.can_undo());
        app.step_history(false).unwrap();
        assert_eq!(app.stacks[0], LayerStack { lock_history:app.stacks[0].lock_history.clone(), ..locked });
    }

    #[test]
    fn pin_shortcut_groups_selected_limbs_and_undoes_without_changing_the_clip() {
        let _device = TEST_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
        let mut app = regression_app();
        let draft = quadruped_template(-Vec3::ONE, Vec3::ONE);
        let skeleton = anim_core::Skeleton {
            fbx_frames: false,
            bones: draft.joints.iter().map(|j| anim_core::Bone {
                name: j.name.clone(), parent: j.parent,
                rest_local: Transform::new(j.pos - j.parent.map_or(Vec3::ZERO, |p| draft.joints[p].pos),
                                           Quat::IDENTITY, Vec3::ONE),
                inverse_bind: Mat4::IDENTITY,
            }).collect(),
        };
        let find = |name| skeleton.find_bone_by_name(name).unwrap();
        let (l, r, elbow) = (find("hand_l"), find("hand_r"), find("lowerarm_r"));
        app.working_pose = skeleton.rest_pose();
        app.model.as_mut().unwrap().skeleton = skeleton;
        let original = app.stacks.clone();
        app.set_selected_bones(vec![l, r, elbow], Some(r));
        app.kinematics.pinned.insert(r);
        let ctx = egui::Context::default();
        let chord = crate::shortcuts::Chord { key: egui::Key::P, shift: true, ctrl: false, alt: false };
        let pin = app.prefs.shortcuts.find(chord, false).unwrap();
        assert_eq!(pin, Action::TogglePinSelected);
        assert_eq!(app.prefs.shortcuts.find(crate::shortcuts::Chord { shift: false, ..chord }, false), Some(Action::PrevClip));
        assert!(app.pin_tip().contains("Shift+P"));
        app.playing = true;
        app.run_action(pin, &ctx);
        assert!(!app.playing);
        assert_eq!(app.kinematics.pinned, [l, r].into());
        app.playing = true;
        app.run_action(Action::Undo, &ctx);
        assert!(!app.playing);
        assert_eq!(app.kinematics.pinned, [r].into());
        assert!(!app.history.can_undo());
        app.playing = true;
        app.run_action(Action::Redo, &ctx);
        assert!(!app.playing);
        assert_eq!(app.kinematics.pinned, [l, r].into());
        app.run_action(pin, &ctx);
        assert!(app.kinematics.pinned.is_empty());
        app.run_action(Action::Undo, &ctx);
        assert_eq!(app.kinematics.pinned, [l, r].into());
        assert_eq!(app.stacks, original);
        app.select_single_bone(None);
        let rev = app.history.revision();
        app.run_action(pin, &ctx);
        assert_eq!(app.history.revision(), rev);
        app.prefs.shortcuts.clear(pin);
        assert!(!app.pin_tip().contains('('));
    }

    #[test]
    fn user_shortcuts_bind_dispatch_and_stay_cleared_after_prefs_reload() {
        let dir = bundle_directory().unwrap();
        let path = dir.join("ui_prefs.json");
        let old = TEST_PREFS_PATH.replace(Some(path.clone()));
        let mut app = AnimApp::empty_editor(MAIN_ROOM.into(), UiPrefs::default());
        let key = crate::shortcuts::Chord { key: egui::Key::F10, shift: false, ctrl: false, alt: true };
        assert_eq!(app.prefs.shortcuts.find(key, false), None);
        app.prefs.shortcuts.bind(Action::ToggleSymmetry, 0, key);
        save_ui_prefs(&app.prefs);
        app.prefs = load_ui_prefs().0;
        let action = app.prefs.shortcuts.find(key, false).unwrap();
        assert_eq!(action, Action::ToggleSymmetry);
        app.run_action(action, &egui::Context::default());
        assert!(app.symmetry);
        app.prefs.shortcuts.clear(action);
        app.prefs.shortcuts.clear(Action::TogglePinSelected);
        save_ui_prefs(&app.prefs);
        let prefs = load_ui_prefs().0;
        assert_eq!(prefs.shortcuts.find(key, false), None);
        for a in [action, Action::TogglePinSelected] {
            assert!(prefs.shortcuts.chords(a).is_empty());
        }
        TEST_PREFS_PATH.set(old);
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn shortcut_toggles_keep_room_settings_and_restore_isolated_items() {
        use anim_core::session::RoomStore;
        let _device = TEST_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
        let mut app = regression_app();
        let dir = bundle_directory().unwrap();
        let path = dir.join("ui_prefs.json");
        let old = TEST_PREFS_PATH.replace(Some(path.clone()));
        let ctx = egui::Context::default();
        app.run_action(Action::PlayReverse, &ctx);
        assert!(app.playing && app.reverse);
        app.run_action(Action::PlayReverse, &ctx);
        assert!(!app.playing);
        let st = &mut app.stacks[0];
        st.add_layer("a", LayerMode::Override);
        st.active_layer = Some(st.add_layer("b", LayerMode::Override));
        st.constraints.push(anim_core::constraints::RigConstraint::new_aim("a", 0, Vec3::Z, 0.));
        let original = st.clone();
        for a in [Action::ToggleLayerSolo, Action::ToggleLayersBypass, Action::ToggleConstraintsBypass] {
            app.run_action(a, &ctx);
            let st = &app.stacks[0];
            if a == Action::ToggleConstraintsBypass {
                assert!(!st.constraints[0].enabled);
            } else {
                assert!(!st.layers[0].enabled);
                assert_eq!(st.layers[1].enabled, a == Action::ToggleLayerSolo);
            }
            app.run_action(a, &ctx);
            assert_eq!(app.stacks[0], original);
        }
        app.prefs.room_gizmo_sizes.insert(MAIN_ROOM.into(), 1.5);
        app.run_action(Action::ToggleGizmoSnap, &ctx);
        let g = app.gizmo.settings;
        assert!(g.rotate.enabled && g.translate.enabled && g.scale.enabled);
        assert_eq!(g.gizmo_scale_mul, 1.5);
        app.run_action(Action::ToggleGizmoSpace, &ctx);
        assert_eq!(app.gizmo.active_space(), GizmoSpace::World);
        app.run_action(Action::ToggleRoomSync, &ctx);
        app.run_action(Action::ToggleGhosts, &ctx);
        app.create("b", Some(MAIN_ROOM), true);
        app.create("a", Some(MAIN_ROOM), true);
        app.run_action(Action::NextRoom, &ctx);
        assert_eq!(app.room_name, "a");
        assert!(app.prefs.sync_room_view && app.show_ghosts);
        app.run_action(Action::PrevRoom, &ctx);
        assert_eq!(app.room_name, MAIN_ROOM);
        app.run_action(Action::PrevRoom, &ctx);
        assert_eq!(app.room_name, "b");
        TEST_PREFS_PATH.set(old);
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn reverse_and_ping_pong_preserve_overshoot_in_clip_and_work_range() {
        let _device = TEST_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
        let mut app = regression_app();
        app.playback_speed = 1.;
        app.reverse = true;
        app.looping = false;
        app.run_action(Action::PlayPause, &egui::Context::default());
        assert_eq!(app.play_time, 2.);
        app.advance_playback(2.25);
        assert_eq!(app.play_time, 0.);
        assert!(!app.playing);
        app.looping = true;
        app.playing = true;
        app.use_work_range = true;
        (app.work_start, app.work_end) = (0.5, 1.5);
        app.play_time = 0.75;
        app.advance_playback(0.5);
        assert_eq!(app.play_time, 1.25);
        app.ping_pong = true;
        app.advance_playback(0.75);
        assert_eq!((app.play_time, app.reverse), (0.5, false));
        app.advance_playback(3.25);
        assert_eq!((app.play_time, app.reverse), (1.25, true));
        app.advance_playback(1.);
        assert_eq!((app.play_time, app.reverse), (0.75, false));
        app.use_work_range = false;
        app.advance_playback(1.5);
        assert_eq!((app.play_time, app.reverse), (1.75, true));
    }

    #[test]
    fn key_and_marker_actions_stop_and_skip_the_current_time() {
        let _device = TEST_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
        let mut app = regression_app();
        let ctx = egui::Context::default();
        for time in [0.25, 1.25] {
            app.stacks[0].base.set_bone_key(0, time, Transform::IDENTITY, KEY_EPS);
            app.stacks[0].add_marker(time + 0.25, "beat");
        }
        app.playing = true;
        for (action, expected) in [
            (Action::NextKey, 0.25), (Action::NextKey, 1.25),
            (Action::NextMarker, 1.5), (Action::PrevMarker, 0.5), (Action::PrevKey, 0.25),
        ] {
            app.run_action(action, &ctx);
            assert_eq!(app.play_time, expected);
            assert!(!app.playing);
        }
    }

    #[test]
    fn layer_and_constraint_isolation_are_independent_and_undoable() {
        use anim_core::layer::Isolation::*;
        let _device = TEST_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
        let mut app = regression_app();
        let st = &mut app.stacks[0];
        for name in ["A", "B", "C"] {
            st.add_layer(name, LayerMode::Override);
            st.constraints.push(anim_core::constraints::RigConstraint::new_aim(name, 0, Vec3::Z, 0.));
        }
        st.layers[1].enabled = false;
        st.constraints[0].enabled = false;
        let original = st.clone();
        for group in [false, true] {
            let st = &mut app.stacks[0];
            assert!(st.isolate(group, Solo(1)));
            let switches = |st: &LayerStack| -> Vec<bool> {
                if group { st.constraints.iter().map(|c| c.enabled).collect() }
                else { st.layers.iter().map(|l| l.enabled).collect() }
            };
            assert_eq!(switches(st), [false, true, false]);
            assert!(st.isolate(group, Solo(2)));
            assert!(st.isolate(group, Bypass));
            assert_eq!(switches(st), [false; 3]);
            let bypassed = st.clone();
            assert!(st.isolate(group, Restore));
            assert_eq!(*st, original);
            app.record_visibility("restore", bypassed.clone());
            app.step_history(true).unwrap();
            assert_eq!(app.stacks[0], bypassed);
            app.step_history(false).unwrap();
            assert_eq!(app.stacks[0], original);
        }
    }

    pub(super) fn rig_fixture() -> AnimApp {
        let mut app = regression_app();
        let model = app.model.as_mut().unwrap();
        let mut child = model.skeleton.bones[0].clone();
        child.parent = Some(0);
        child.name = "tip".into();
        child.rest_local.translation = Vec3::Y;
        model.skeleton.bones.push(child);
        model.primitives.push(anim_core::mesh::MeshPrimitive {
            name: "triangle".into(),
            indices: vec![0, 1, 2],
            material_index: None,
            morph_targets: vec![],
            vertices: [Vec3::ZERO, Vec3::X, Vec3::Y]
                .into_iter()
                .enumerate()
                .map(|(i, pos)| anim_core::SkinnedVertex {
                    position: pos.to_array(),
                    normal: Vec3::Z.to_array(),
                    uv: [0.; 2],
                    joints: [u32::from(i == 2), 0, 0, 0],
                    weights: [1., 0., 0., 0.],
                })
                .collect(),
        });
        app.working_pose = model.skeleton.rest_pose();
        app.rig_ui.unsaved = true;
        app
    }

    mod room_tests {
        use super::*;
        use serde_json::{json, Value};

        fn call_response(app: &mut AnimApp, scene: Option<&str>, method: &str, params: Value) -> RpcResponse {
            let req = RpcRequest {
                scene: scene.map(str::to_owned),
                id: 7,
                method: method.into(),
                params,
            };
            let rs = (method == "capture_viewport").then(shared_test_render_state);
            let (reply, rx) = std::sync::mpsc::channel();
            app.window
                .as_mut()
                .unwrap()
                .waiting
                .push_back(crate::rpc::PendingRpc { req, reply });
            app.drain_rpc_requests(&egui::Context::default(), rs.as_ref());
            let response = rx.recv_timeout(Duration::from_secs(15)).unwrap();
            app.collect_rooms(false);
            response
        }

        fn call(app: &mut AnimApp, scene: Option<&str>, method: &str, params: Value) -> Value {
            let response = call_response(app, scene, method, params);
            assert!(response.ok, "{method}: {:?}", response.error);
            response.result
        }

        #[test]
        fn audit_window_model_safety() {
            let _device = TEST_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
            let mut app = rig_fixture();
            let dir = bundle_directory().unwrap();
            let sub = dir.join("sub");
            std::fs::create_dir_all(&sub).unwrap();
            let model = dir.join("my_source.glb");
            let original = anim_core::io::glb_exporter::glb_bytes(app.model.as_ref().unwrap(), &[]).unwrap();
            assert_eq!(&original[..4], b"glTF");
            std::fs::write(&model, &original).unwrap();
            app.model_path = Some(model.clone());
            app.rig_ui.unsaved = false;

            let safe = dir.join("demo.animproj.json");
            call(&mut app, None, "save_project", json!({"path": safe}));
            assert_eq!(std::fs::read(&model).unwrap(), original);
            assert_eq!(app.project_path.as_deref(), Some(safe.as_path()));

            // Make an unsaved edit with an Undo step so we verify rejected saves preserve all window state.
            call(&mut app, None, "add_marker", json!({"name": "Mark", "time": 0.1}));
            assert!(app.has_unsaved_work());
            let undo_rev = app.history.revision();
            let hardlink_json = dir.join("model_alias.json");
            let hardlink_ok = std::fs::hard_link(&model, &hardlink_json).is_ok();

            let mut rejected = vec![
                model.clone(),
                dir.join("MY_SOURCE.GLB"),
                sub.join("..").join("my_source.glb"),
                dir.join("bad.fbx"),
            ];
            if hardlink_ok {
                rejected.push(hardlink_json.clone());
            }
            for target in &rejected {
                let reply = call_response(&mut app, None, "save_project", json!({"path": target}));
                assert!(!reply.ok, "must reject save over {}", target.display());
                assert_eq!(std::fs::read(&model).unwrap(), original, "source file must not change");
                assert_eq!(app.project_path.as_deref(), Some(safe.as_path()));
                assert!(app.has_unsaved_work());
                assert_eq!(app.history.revision(), undo_rev);
            }

            // Copy save and overwrite save both still work cleanly.
            let copy_path = dir.join("copy.animproj.json");
            call(&mut app, None, "save_project", json!({"path": copy_path}));
            assert_eq!(app.project_path.as_deref(), Some(safe.as_path()));
            assert!(app.has_unsaved_work());
            call(&mut app, None, "save_project", json!({"path": safe}));
            assert!(!app.has_unsaved_work());
            // Undo recorded before rejected saves still works.
            call(&mut app, None, "undo", json!({}));
            assert!(app.current_stack().unwrap().markers.is_empty());

            let _ = std::fs::remove_dir_all(&dir);
        }

        #[test]
        fn audit_window_history_control() {
            let _device = TEST_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
            let mut app = rig_fixture();
            let original = app.stacks.clone();
            call(&mut app, None, "new_clip", json!({"name": "A", "duration": 1.0}));
            call(&mut app, None, "add_marker", json!({"name": "Beat", "time": 0.2}));
            let marked = app.stacks.clone();
            call(&mut app, None, "rename_clip", json!({"name": "B"}));
            call(&mut app, None, "undo", json!({}));
            assert_eq!(app.stacks, marked);
            call(&mut app, None, "select_clip", json!({"index": original.len()}));
            call(&mut app, None, "undo", json!({}));
            assert!(app.stacks.last().unwrap().markers.is_empty());
            call(&mut app, None, "redo", json!({}));
            assert_eq!(app.stacks, marked);
            call(&mut app, None, "duplicate_clip", json!({}));
            call(&mut app, None, "undo", json!({}));
            assert_eq!(app.stacks, marked);
            call(&mut app, None, "delete_clip", json!({"index": original.len()}));
            call(&mut app, None, "undo", json!({}));
            assert_eq!(app.stacks, marked);
        }

        #[test]
        fn audit_window_relative_assets_future_metadata_and_legacy_copy() {
            let _device = TEST_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
            let mut app = rig_fixture();
            let dir = PathBuf::from("../../target").join(format!("경로검사-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            let model = dir.join("모델.glb");
            let prop = dir.join("소품.glb");
            let file = dir.join("원본.animproj.json");
            let copy = dir.join("구버전.animproj.json");
            let bytes = anim_core::io::glb_exporter::glb_bytes(app.model.as_ref().unwrap(), &[]).unwrap();
            std::fs::write(&model, &bytes).unwrap();
            std::fs::write(&prop, &bytes).unwrap();
            let mut session = AnimSession::default();
            session.execute_rpc("load_model", &json!({"path":model})).unwrap();
            session.execute_rpc("new_clip", &json!({"name":"A","duration":1.0})).unwrap();
            session.execute_rpc("attach_prop", &json!({"bone":0,"path":prop})).unwrap();
            let idx = session.stacks[0].add_layer("transition", anim_core::LayerMode::Additive);
            let layer = &mut session.stacks[0].layers[idx];
            layer.managed_quality = Some("transition".into());
            layer.managed_quality_params = Some(json!({"boundary_s":0.5}));
            session.project_version = PROJECT_VERSION + 1;
            session.project_extra_fields.insert("future".into(), json!(42));
            session.props[0].extra_fields.insert("rune".into(), json!(7));
            let saved = session.execute_rpc("save_project", &json!({"path":file})).unwrap();
            assert!(saved["compatibility_warning"].as_str().unwrap().contains("1.6.0"));
            assert!(session.model_path.as_ref().unwrap().is_absolute());
            assert!(matches!(&session.props[0].source, PropSource::File(f) if Path::new(f).is_absolute()));
            std::fs::remove_file(&prop).unwrap();
            let opened = session.execute_rpc("open_project", &json!({"path":file})).unwrap();
            assert!(opened["warning"].as_str().unwrap().contains("소품"));
            assert!(session.project_path.as_ref().unwrap().is_absolute());
            assert!(session.execute_rpc("save_project", &json!({"path":file,"legacy_compatible":true})).is_err());
            let loss = session.execute_rpc("save_project", &json!({"path":copy,"legacy_compatible":true})).unwrap();
            assert!(loss["dropped_metadata"].to_string().contains("rune"));
            assert_eq!(session.props[0].extra_fields["rune"], 7);
            app.rig_ui.unsaved = false;
            app.mark_saved();
            call(&mut app, None, "open_project", json!({"path":file}));
            assert!(!call_response(&mut app, None, "save_project", json!({"path":file,"legacy_compatible":true})).ok);
            let original = std::fs::read(&file).unwrap();
            let result = call(&mut app, None, "save_project", json!({"path":copy,"legacy_compatible":true}));
            assert!(result["dropped_metadata"].to_string().contains("managed_quality"));
            assert_eq!(original, std::fs::read(&file).unwrap());
            assert!(load_project(&copy).unwrap().unknown_field_keys().is_empty());
            let result = call(&mut app, None, "save_project", json!({"path":file}));
            assert!(result["compatibility_warning"].is_string());
            let reopened = load_project(&file).unwrap();
            assert_eq!(reopened.version, PROJECT_VERSION + 1);
            assert_eq!(reopened.extra_fields["future"], 42);
            assert_eq!(reopened.props[0].extra_fields["rune"], 7);
            session.open_project_path(&file).unwrap();
            session.execute_rpc("motion_quality", &json!({"mode":"toggle_all","enabled":false})).unwrap();
            assert!(!session.stacks[0].layers[idx].enabled);
            std::fs::remove_dir_all(dir).unwrap();
        }

        #[test]
        fn audit_window_matches_session_history_across_slots_and_props() {
            use anim_core::sequencer::{BlendSpaceNode, NlaStrip};
            let _device = TEST_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
            for (active, target) in [(0, 0), (2, 0), (0, 1), (1, 1), (2, 2)] {
                let mut app = regression_app();
                for name in ["B", "C"] {
                    app.stacks.push(LayerStack::from_base(Clip::new_empty(name, 2., 60.)));
                }
                for i in 0..3 {
                    app.stacks[i].add_marker(0.1, format!("own{i}"));
                    app.stage_tools.blend_space.nodes.push(BlendSpaceNode { clip_index: i, x: i as f32, y: 0. });
                    app.stage_tools.nla.strips.push(NlaStrip {
                        clip_index: i, start_time: i as f64, speed: 1., repeats: 1.,
                        blend_in: 0., blend_out: 0., weight: 1., bone_mask: vec![],
                    });
                }
                for kind in [anim_core::BuiltinPropKind::Sword, anim_core::BuiltinPropKind::Shield] {
                    let mut prop = create_builtin_weapon_prop(kind, 0);
                    for i in 0..3 {
                        let mut tf = Transform::IDENTITY;
                        tf.translation.x = i as f32 + 1.;
                        prop.set_local(None, tf, Some((i, 0.2)));
                    }
                    app.attached_props.push(prop);
                }
                app.active_stack = Some(active);
                app.side_seen = Some(app.side());
                let mut session = AnimSession {
                    model: app.model.clone(), stacks: app.stacks.clone(), active_stack: app.active_stack,
                    props: app.saved_props(), ..Default::default()
                };
                session.sync_working_pose();
                let original = (session.stacks.clone(), session.props.clone());
                let stage = |a: &AnimApp| json!([a.stage_tools.nla, a.stage_tools.blend_space]);
                let layout = stage(&app);
                let mut run = |app: &mut AnimApp, method: &str, args: Value, ok: bool, records: bool| {
                    let (w, s) = (app.history.revision(), session.history.revision());
                    let reply = call_response(app, None, method, args.clone());
                    let result = session.execute_rpc(method, &args);
                    assert_eq!((reply.ok, result.is_ok()), (ok, ok), "{method} {args} {:?} {result:?}", reply.error);
                    assert_eq!(app.history.revision() - w, u64::from(records), "window {method} {args}");
                    assert_eq!(session.history.revision() - s, u64::from(records), "session {method} {args}");
                    assert_eq!(app.history.next_labels(), session.history.next_labels(), "{method}");
                    assert_eq!(app.active_stack, session.active_stack, "{method}");
                    assert_eq!(app.stacks, session.stacks, "{method}");
                    assert_eq!(app.saved_props(), session.props, "{method}");
                };
                run(&mut app, "rename_clip", json!({"index":target,"name":"renamed"}), true, true);
                run(&mut app, "add_marker", json!({"time":0.5,"name":"edit"}), true, true);
                run(&mut app, "select_clip", json!({"index":(active+1)%3}), true, false);
                run(&mut app, "undo", json!({}), true, true);
                assert_eq!(app.stacks[active].markers.len(), 1);
                run(&mut app, "select_clip", json!({"index":active}), true, false);
                run(&mut app, "rename_clip", json!({"index":target,"name":"renamed"}), true, false);
                run(&mut app, "add_marker", json!({"name":format!("own{active}"),"time":0.1}), true, false);
                run(&mut app, "delete_clip", json!({"index":99}), false, false);
                run(&mut app, "remove_constraint", json!({"index":99}), false, false);
                run(&mut app, "remove_constraint", json!({}), true, false);
                run(&mut app, "rename_clip", json!({"name":""}), false, false);
                run(&mut app, "redo", json!({}), true, true);
                run(&mut app, "duplicate_clip", json!({"index":target}), true, true);
                assert!(app.attached_props.iter().all(|p| p.tracks.len() == 4 && p.tracks[3].clip == 3));
                run(&mut app, "select_clip", json!({"index":active}), true, false);
                run(&mut app, "delete_clip", json!({"index":target}), true, true);
                assert_eq!(app.stage_tools.nla.strips.len(), 2);
                assert_eq!(app.stage_tools.blend_space.nodes.len(), 2);
                assert!(app.attached_props.iter().all(|p| p.tracks.iter().map(|t| t.clip).eq(0..3)));
                let removed = (app.stacks.clone(), app.saved_props(), stage(&app), app.active_stack);
                run(&mut app, "new_clip", json!({"name":"last","duration":1.0}), true, true);
                run(&mut app, "rename_clip", json!({"name":"last2"}), true, true);
                for _ in 0..2 { run(&mut app, "undo", json!({}), true, true); }
                assert_eq!((app.stacks.clone(), app.saved_props(), stage(&app), app.active_stack), removed);
                for _ in 0..4 { run(&mut app, "undo", json!({}), true, true); }
                run(&mut app, "undo", json!({}), false, false);
                assert_eq!((app.stacks.clone(), app.saved_props()), original);
                assert_eq!(stage(&app), layout);
                assert_eq!(app.active_stack, Some(active));
                for _ in 0..4 { run(&mut app, "redo", json!({}), true, true); }
                assert_eq!((app.stacks.clone(), app.saved_props(), stage(&app), app.active_stack), removed);
                for _ in 0..2 { run(&mut app, "redo", json!({}), true, true); }
                run(&mut app, "redo", json!({}), false, false);
                assert_eq!(app.stacks.last().unwrap().base.name, "last2");
                assert_eq!(app.stacks[..3], removed.0);
            }
        }

        fn clone_room(app: &mut AnimApp, name: &str) {
            call(app, None, "create_room", json!({"name": name, "clone_from": "main"}));
        }

        #[test]
        fn joint_limits_roundtrip_through_window_history_without_editing_clips() {
            let _device = TEST_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
            let mut app = rig_fixture();
            let previous = app.stacks.clone();
            let get = json!({"bone":"tip"});
            let initial = call(&mut app, None, "get_joint_limit", get.clone());
            let changed = call(&mut app, None, "set_joint_limit", json!({"bone":"tip","inside_deg":10}));
            assert_eq!(changed["swing_deg"][3], json!(10.));
            call(&mut app, None, "undo", json!({}));
            assert_eq!(call(&mut app, None, "get_joint_limit", get.clone()), initial);
            call(&mut app, None, "redo", json!({}));
            assert_eq!(call(&mut app, None, "get_joint_limit", get), changed);
            assert_eq!(app.stacks, previous);
            anim_core::clear_anatomical_limit_overrides();
        }

        #[test]
        fn review_and_capture_keep_the_open_take_and_its_single_undo_step() {
            let _device = TEST_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
            let mut app = rig_fixture();
            call(&mut app, None, "attach_prop", json!({"bone":"tip","builtin":"sword"}));
            let initial = app.stacks.clone();
            call(&mut app, None, "new_clip", json!({"name":"other","duration":0.2}));
            let after = app.stacks.clone();
            let props = app.saved_props();
            assert_eq!(app.active_stack, Some(1));
            let review = call(&mut app, None, "review_motion", json!({"bone":"tip","compare_clip":0}));
            assert_eq!(review["current"]["props"][0]["socket"], "tip");
            assert_eq!(review["reference"]["clip"], 0);
            let dir = bundle_directory().unwrap();
            let inline=app.capture_rpc(0,&serde_json::json!({"clip":0,"width":96,"height":96}),Some(&shared_test_render_state()),true);
            assert!(inline.ok && inline.result["png_base64"].as_str().unwrap().starts_with("iVBOR") && inline.result.get("path").is_none());
            let path = dir.join("take.gif");
            let r = call(&mut app, None, "capture_viewport", json!({
                "path":path,"clip":0,"width":96,"height":96,"fps":5,"bones":false
            }));
            assert_eq!(r["frames"], 10);
            let gif = std::fs::read(&path).unwrap();
            assert_eq!(gif.windows(4).filter(|w| **w == [0x21,0xF9,4,4]).count(), 10);
            std::fs::remove_file(path).unwrap();
            std::fs::remove_dir(dir).unwrap();
            assert!(!call_response(&mut app, None, "capture_viewport", json!({"clip":12})).ok);
            assert_eq!(app.active_stack, Some(1));
            assert_eq!(app.stacks, after);
            app.step_history(true).unwrap();
            assert_eq!(app.stacks, initial);
            assert_eq!(app.active_stack, Some(0));
            app.step_history(false).unwrap();
            assert_eq!(app.stacks, after);
            assert_eq!(app.saved_props(), props);
        }

        #[test]
        fn gait_replacement_in_a_different_slot_records_one_reversible_change() {
            let _device = TEST_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
            let mut app = regression_app();
            let model = app.model.as_mut().unwrap();
            anim_core::rig::apply_rig(model, &quadruped_template(-Vec3::ONE, Vec3::ONE)).unwrap();
            app.working_pose = model.skeleton.rest_pose();
            call(&mut app, None, "new_clip", json!({"name":"walk","duration":1.2}));
            call(&mut app, None, "select_clip", json!({"index":0}));
            let before = app.stacks.clone();
            call(&mut app, None, "make_gait", json!({"base_clip":0,"plan":{"name":"walk","speed":0.6}}));
            let after = app.stacks.clone();
            assert_eq!(after.len(), 2);
            assert_ne!(before[1], after[1]);
            assert_eq!(app.active_stack, Some(1));
            app.step_history(true).unwrap();
            assert_eq!(app.stacks, before);
            assert_eq!(app.active_stack, Some(0));
            app.step_history(false).unwrap();
            assert_eq!(app.stacks, after);
            app.step_history(true).unwrap();
            app.step_history(true).unwrap();
            assert_eq!(app.stacks.len(), 1);
        }

        #[test]
        fn recovering_open_room_forks_autosave_and_cleanup_ownership() {
            let _device = TEST_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
            let dir = bundle_directory().unwrap();
            TEST_PREFS_PATH.set(Some(dir.join("ui_prefs.json")));
            let mut app = rig_fixture();
            clone_room(&mut app, "owner");
            clone_room(&mut app, "copy");
            app.switch_room("owner");
            app.write_autosave(None).unwrap();
            let id = app.work_id.unwrap();
            let path = rooms::autosave_path(id);
            let original = std::fs::read(&path).unwrap();
            let rig = std::fs::read(autosave_rig_path(&path)).unwrap();
            app.switch_room("copy");
            app.mark_saved();
            app.recover_autosave(&path, &shared_test_render_state());
            let copy_id = app.work_id.unwrap();
            assert_ne!(copy_id, id);
            assert_eq!(app.room("owner").unwrap().work_id, Some(id));
            app.stacks[0].base.name = "copy_only".into();
            app.write_autosave(None).unwrap();
            let copy = rooms::autosave_path(copy_id);
            assert_eq!(load_project(&copy).unwrap().stacks[0].base.name, "copy_only");
            app.remove_own_autosaves();
            assert!(!copy.exists() && !autosave_rig_path(&copy).exists());
            assert_eq!(std::fs::read(&path).unwrap(), original);
            assert_eq!(std::fs::read(autosave_rig_path(&path)).unwrap(), rig);
            app.switch_room("owner");
            app.remove_own_autosaves();
            assert!(!path.exists());
            TEST_PREFS_PATH.set(None);
            std::fs::remove_dir_all(dir).unwrap();
        }

        #[test]
        fn worker_panic_after_session_take_rolls_back_and_next_call_keeps_history() {
            let _device = TEST_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
            let mut app = rig_fixture();
            clone_room(&mut app, "worker");
            call(&mut app, Some("worker"), "new_clip", json!({"name":"work"}));
            call(&mut app, Some("worker"), "set_time", json!({"time":0.75}));
            let worker = app.room("worker").unwrap();
            let before = (
                worker.stacks.clone(),
                worker.working_pose.clone(),
                worker.history.revision(),
            );
            let resp = call_response(&mut app, Some("worker"), "__test_panic_after_session_take", json!({}));
            assert!(!resp.ok && resp.id == 7);
            assert!(resp.error.unwrap().contains("실행 전 상태를 복구"));
            let restored = app.room("worker").unwrap();
            assert_eq!(restored.model.as_ref().unwrap().name, "test");
            assert_eq!(restored.model_path, app.model_path);
            assert_eq!(restored.stacks, before.0);
            assert_eq!(restored.working_pose, before.1);
            assert_eq!(restored.history.revision(), before.2);
            assert_eq!(restored.active_stack, Some(1));
            assert_eq!(restored.play_time, 0.75);
            let info = call(&mut app, Some("worker"), "get_scene_info", json!({"bones":false}));
            assert_eq!(info["play_time"], 0.75);
            call(&mut app, Some("worker"), "undo", json!({}));
            assert_eq!(app.room("worker").unwrap().stacks, app.stacks);
        }

        #[test]
        fn merging_while_dragging_copies_only_committed_keys_and_leaves_source_untouched() {
            let _device = TEST_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
            let mut app = regression_app();
            clone_room(&mut app, "source");
            app.switch_room("source");
            app.stacks[0].base.name = "Stand".into();
            app.stacks[0].key_active(0, 0.25, Transform::IDENTITY, KEY_EPS);
            let committed = app.stacks[0].clone();
            let mut preview = committed.clone();
            preview.key_active(
                0,
                0.75,
                Transform {
                    translation: Vec3::X,
                    ..Transform::IDENTITY
                },
                KEY_EPS,
            );
            assert_ne!(preview, committed);
            for kind in ["timeline", "arc", "gizmo"] {
                app.stacks[0] = preview.clone();
                match kind {
                    "timeline" => {
                        app.timeline_key_action = Some(TimelineKeyAction::Move {
                            anchor_time: 0.25,
                            items: vec![(0, 0.25)],
                            duplicate: false,
                            modal: false,
                            base_stack: committed.clone(),
                            changed: true,
                        })
                    }
                    "arc" => app.arc_base = Some((committed.clone(), app.working_pose.clone(), 0.25)),
                    _ => app.gizmo_drag_snapshot = Some(committed.clone()),
                }
                call(
                    &mut app,
                    None,
                    "merge_room_clips",
                    json!({"from_room":"source","clips":["Stand"]}),
                );
                assert_eq!(app.room("main").unwrap().stacks[1], committed, "{kind}");
                assert_eq!(app.stacks[0], preview, "{kind}");
                assert_eq!(app.committed_stacks()[0], &committed);
                call(&mut app, Some("main"), "undo", json!({}));
                app.abandon_clip_edits(app.active_stack);
                assert_eq!(app.stacks[0], committed);
            }
        }

        #[test]
        fn independent_jobs_run_together_and_one_room_keeps_request_order() {
            let _device = TEST_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
            let mut app = regression_app();
            let ctx = egui::Context::default();
            let mut enqueue = |name: &str, time: f64| {
                let (reply, rx) = std::sync::mpsc::channel();
                let req = RpcRequest {
                    scene: Some(name.into()),
                    id: 7,
                    method: "set_time".into(),
                    params: json!({"time":time}),
                };
                app.window
                    .as_mut()
                    .unwrap()
                    .waiting
                    .push_back(crate::rpc::PendingRpc { req, reply });
                rx
            };
            let first = enqueue("worker_a", 0.2);
            let last = enqueue("worker_a", 0.8);
            let other = enqueue("worker_b", 0.4);
            app.playing = true;
            app.drain_rpc_requests(&ctx, None);
            assert_eq!(app.window.as_ref().unwrap().running.len(), 2);
            assert_eq!(app.window.as_ref().unwrap().waiting.len(), 1);
            for rx in [first, other] {
                assert!(rx.recv_timeout(Duration::from_secs(5)).unwrap().ok);
            }
            app.drain_rpc_requests(&ctx, None);
            assert!(last.recv_timeout(Duration::from_secs(5)).unwrap().ok);
            app.collect_rooms(false);
            assert_eq!(app.room("worker_a").unwrap().play_time, 0.8);
            assert_eq!(app.room("worker_b").unwrap().play_time, 0.4);
            assert!(app.playing);
        }

        #[test]
        fn cloned_model_and_rig_edits_are_independent_in_both_modes() {
            let _device = TEST_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
            let mut app = rig_fixture();
            app.change_mode(UiMode::Simple);
            let ctx = egui::Context::default();
            for name in ["worker_a", "worker_b"] {
                clone_room(&mut app, name);
            }
            for (i, name) in ["main", "worker_a", "worker_b"].into_iter().enumerate() {
                app.switch_room(name);
                assert!(app.basic());
                if i == 1 {
                    app.change_mode(UiMode::Expert);
                }
                assert!(app.shown(Feature::Rooms));
                let mut frame = ctx.run_ui(Default::default(), |ui| app.room_tabs(ui));
                frame.textures_delta.clear();
                app.apply_bone_edit(
                    BoneEdit::Add {
                        name: format!("bone_{name}"),
                        parent: "tip".into(),
                        rest_local: Transform::IDENTITY,
                    },
                    None,
                );
            }
            for name in ["main", "worker_a", "worker_b"] {
                app.switch_room(name);
                assert_eq!(app.basic(), name != "worker_a");
                assert_eq!(app.bone_edits.len(), 1);
                let bones = &app.model.as_ref().unwrap().skeleton.bones;
                assert_eq!(bones.len(), 3);
                assert_eq!(bones[2].name, format!("bone_{name}"));
                assert!(app.model_upload);
            }
            assert!(!autosave_slots().contains(&rooms::autosave_path(123)));
        }

        #[test]
        fn non_human_room_edits_and_reverse_ghosts_keep_attached_sword() {
            let _device = TEST_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
            let mut app = rig_fixture();
            call(&mut app, None, "attach_prop", json!({"bone":"tip","builtin":"sword"}));
            let props = app.saved_props();
            assert_eq!(props.len(), 1);
            for time in [0., 1.] {
                app.stacks[0].base.set_bone_key(0, time, Transform::IDENTITY, KEY_EPS);
            }
            clone_room(&mut app, "other");
            call(&mut app, Some("other"), "edit_curves", json!({"kind":"interpolation","mode":"smooth","all_layers":true}));
            app.prefs.sync_room_view = true;
            app.play_time = 1.;
            app.switch_room("other");
            app.reverse = true;
            app.playback_speed = 1.;
            app.advance_playback(0.5);
            assert_eq!(app.play_time, 0.5);
            assert_eq!(app.saved_props(), props);
            app.show_ghosts = true;
            app.ghost_settings = GhostSettings::default();
            let ctx = egui::Context::default();
            let mut frame = eframe::Frame::_new_kittest();
            frame.wgpu_render_state = Some(shared_test_render_state());
            ctx.run_ui(Default::default(), |ui| app.draw_viewport_panel(ui, &ctx, &mut frame)).textures_delta.clear();
            assert!(!app.render_opts.ghost_props.is_empty());
            assert!(app.render_opts.ghost_props.iter().all(|(props, _)| props[0].is_some()));
            assert_eq!(app.render_opts.ghost_props.len(), app.render_opts.ghost_meshes.len());
        }

        #[test]
        fn background_clone_saves_and_reopens_props_limits_colliders_and_poses() {
            let _device = TEST_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
            let mut app = rig_fixture();
            app.pose_library.capture_pose(
                "test_pose",
                &app.model.as_ref().unwrap().skeleton,
                &app.working_pose,
                None,
            );
            app.physics_ui.colliders.push(BodyCollider {
                bone_index: 0,
                offset: Vec3::ZERO,
                end_offset: Vec3::Y,
                radius: 0.3,
                enabled: true,
            });
            app.main_joint_overrides.insert("tip".into(), true);
            let limits = BTreeMap::from([(
                "tip".into(),
                anim_core::JointLimit {
                    min_deg: -Vec3::ONE,
                    max_deg: Vec3::ONE,
                },
            )]);
            anim_core::set_joint_limit_overrides(limits.clone());
            let anatomical = BTreeMap::from([(
                "tip".into(),
                anim_core::AnatomicalJointLimit {
                    bend_deg: 90.,
                    reverse_deg: 0.,
                    swing_deg: 10.,
                    twist_deg: 20.,
                    ..Default::default()
                },
            )]);
            anim_core::set_anatomical_limit_overrides(anatomical.clone());
            call(&mut app, None, "attach_prop", json!({"bone":"tip","builtin":"sword"}));
            call(&mut app, None, "set_prop_transform", json!({"index":0,"translation":[0.2,0,0]}));
            call(&mut app, None, "set_prop_bone_pose", json!({"index":0,"bone":0,"scale":[1,2,1]}));
            call(
                &mut app,
                None,
                "create_room",
                json!({"name":"a","clone_from":"main","copy_clips":false}),
            );
            let dir = bundle_directory().unwrap();
            let path = dir.join("clone.animproj.json");
            call(&mut app, Some("a"), "save_project", json!({"path":path}));
            let saved = load_project(&path).unwrap();
            assert_eq!(saved.joint_limits, limits);
            assert_eq!(saved.anatomical_joint_limits, anatomical);
            assert_eq!(saved.stacks.len(), 1);
            assert_eq!(saved.stacks[0].base.name, "Stand");
            assert_eq!(saved.stacks[0].fps(), 60.);
            assert!(app.project_path.is_none() && app.rig_ui.unsaved);
            call(&mut app, Some("b"), "open_project", json!({"path":path}));
            let b = app.room("b").unwrap();
            assert_eq!(b.attached_props.len(), 1);
            assert_eq!(b.attached_props[0].local_offset.translation.x, 0.2);
            assert_eq!(b.attached_props[0].bone_poses[0].scale.y, 2.);
            assert_eq!(app.main_joint_overrides, b.main_joint_overrides);
            assert_eq!(app.physics_ui.colliders, b.physics_ui.colliders);
            assert_eq!(app.pose_library, b.pose_library);
            assert_eq!(app.stacks[0].base.name, "base");
            anim_core::set_joint_limit_overrides(Default::default());
            anim_core::clear_anatomical_limit_overrides();
            std::fs::remove_dir_all(dir).unwrap();
        }

        #[test]
        fn clip_time_edits_undo_props_together_in_editor_and_window_rpc() {
            let _device = TEST_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
            let mut app = regression_app();
            let mut p = create_builtin_weapon_prop(anim_core::BuiltinPropKind::Sword, 0);
            p.set_local(None, Transform::IDENTITY, Some((0, 1.)));
            app.attached_props.push(p);
            app.side_seen = Some(app.side());
            let before = app.attached_props[0].tracks.clone();
            app.edit_clip_time("trim", ClipTimeEdit::Trim(0.25, 1.25));
            assert_eq!(app.attached_props[0].tracks[0].keys[1].0, 0.75);
            app.track_side_edits();
            app.step_history(true).unwrap();
            assert_eq!(app.stacks[0].duration(), 2.);
            assert_eq!(app.attached_props[0].tracks, before);
            assert!(!app.history.can_undo());
            call(&mut app, None, "retime_segments", json!({"segments":[{"start":0,"end":2,"speed":2}]}));
            assert_eq!(app.attached_props[0].tracks[0].keys[0].0, 0.5);
            app.track_side_edits();
            app.step_history(true).unwrap();
            assert_eq!(app.stacks[0].duration(), 2.);
            assert_eq!(app.attached_props[0].tracks, before);
            assert!(!app.history.can_undo());
            app.step_history(false).unwrap();
            assert_eq!(app.stacks[0].duration(), 1.);
            assert_eq!(app.attached_props[0].tracks[0].keys[0].0, 0.5);
        }

        #[test]
        fn three_rooms_keep_different_clips_bone_keys_and_time() {
            let _device = TEST_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
            let mut app = rig_fixture();
            clone_room(&mut app, "worker_a");
            clone_room(&mut app, "worker_b");
            let rooms = ["main", "worker_a", "worker_b"];
            for (i, name) in rooms.iter().enumerate() {
                let t = (i + 1) as f64 * 0.25;
                call(&mut app, Some(name), "new_clip", json!({"name": name}));
                call(
                    &mut app,
                    Some(name),
                    "set_bone_pose",
                    json!({"bone":"tip","time":t,"translation":[t,1,0],"apply_limits":false}),
                );
            }
            for (i, name) in rooms.iter().enumerate() {
                let t = (i + 1) as f64 * 0.25;
                let r = app.room(name).unwrap();
                assert_eq!(r.stacks.len(), 2);
                assert_eq!(r.stacks[1].base.name, *name);
                assert_eq!(r.play_time, t);
                assert_eq!(r.working_pose[1].translation.x, t as f32);
                assert_eq!(
                    r.stacks[1].evaluate(&r.model.as_ref().unwrap().skeleton, t)[1]
                        .translation
                        .x,
                    t as f32
                );
            }
            app.switch_room("worker_b");
            assert!(!app.model_upload && app.props_upload);
            call(&mut app, None, "set_time", json!({"time":0.125}));
            assert_eq!(app.play_time, 0.125);
            assert_eq!(app.room("main").unwrap().play_time, 0.25);
            call(&mut app, None, "close_room", json!({"name":"worker_b"}));
            assert_eq!(app.room_name, "main");
            assert!(app.room("worker_b").is_none());
            call(&mut app, Some("other"), "set_time", json!({"time":0.4}));
            app.switch_room("other");
            assert!(app.model_upload && app.model.is_none());
            assert_eq!(app.play_time, 0.4);
        }

        #[test]
        fn background_rpc_preserves_playback_drag_timeline_selection_and_limits() {
            let _device = TEST_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
            let mut app = rig_fixture();
            let limits = BTreeMap::from([(
                "tip".into(),
                anim_core::JointLimit {
                    min_deg: -Vec3::ONE,
                    max_deg: Vec3::ONE,
                },
            )]);
            anim_core::set_joint_limit_overrides(limits.clone());
            clone_room(&mut app, "worker_a");
            app.select_single_bone(Some(1));
            app.playing = true;
            app.play_time = 0.375;
            app.gizmo_drag_snapshot = Some(app.stacks[0].clone());
            app.selected_keys = vec![(1, 0.25)];
            app.timeline_key_action = Some(TimelineKeyAction::Move {
                anchor_time: 0.25,
                items: app.selected_keys.clone(),
                duplicate: false,
                modal: false,
                base_stack: app.stacks[0].clone(),
                changed: true,
            });
            app.edit_run = Some((egui::Id::unique("drag"), 99));
            let before = (app.edit_run, app.history.revision(), app.content_hash(), app.camera.yaw);
            call(&mut app, Some("worker_a"), "new_clip", json!({"name":"run"}));
            call(&mut app, Some("empty"), "set_time", json!({"time":2.0}));
            assert_eq!(anim_core::joint_limit_overrides(), limits);
            assert!(app.playing && app.timeline_key_action.is_some() && app.gizmo_drag_snapshot.is_some());
            assert_eq!(app.play_time, 0.375);
            assert_eq!(app.active_stack, Some(0));
            assert_eq!(app.render_opts.selected_bone, Some(1));
            assert_eq!(app.selected_keys, vec![(1, 0.25)]);
            assert_eq!(
                before,
                (app.edit_run, app.history.revision(), app.content_hash(), app.camera.yaw)
            );
            app.switch_room("worker_a");
            assert_eq!(anim_core::joint_limit_overrides(), limits);
            assert!(!app.room("main").unwrap().playing);
            assert!(app.room("main").unwrap().timeline_key_action.is_none());
            anim_core::set_joint_limit_overrides(Default::default());
        }

        #[test]
        fn merge_is_one_step_even_with_replacement_and_background_target() {
            let _device = TEST_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
            let mut app = regression_app();
            let before = app.stacks.clone();
            clone_room(&mut app, "worker_a");
            call(
                &mut app,
                Some("worker_a"),
                "set_bone_pose",
                json!({"bone":0,"translation":[1,0,0]}),
            );
            call(&mut app, Some("worker_a"), "new_clip", json!({"name":"jump"}));
            app.switch_room("worker_a");
            app.playing = true;
            let result = call(
                &mut app,
                None,
                "merge_room_clips",
                json!({"from_room":"worker_a","overwrite":true}),
            );
            assert_eq!(result["merged"], 2);
            let after = app.room("main").unwrap().stacks.clone();
            assert_ne!(after[0], before[0]);
            assert_eq!(after[1].base.name, "jump");
            call(&mut app, Some("default"), "undo", json!({}));
            assert_eq!(app.room("main").unwrap().stacks, before);
            call(&mut app, Some("main"), "redo", json!({}));
            assert_eq!(app.room("main").unwrap().stacks, after);
            assert_eq!(app.room_name, "worker_a");
            assert!(app.playing);
        }

        #[test]
        fn background_capture_renders_own_props_without_touching_visible_editor() {
            let _device = TEST_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
            let mut app = rig_fixture();
            app.frame_model();
            app.playing = true;
            app.play_time = 0.5;
            let rs = shared_test_render_state();
            let (world, skin) = app.current_pose_matrices();
            let window = app.window.as_mut().unwrap();
            let tex = window.tex_id;
            window
                .renderer
                .upload_model(&rs.device, &rs.queue, app.model.as_ref().unwrap());
            window.renderer.render(
                &rs.device,
                &rs.queue,
                app.camera.view_proj(16. / 9.),
                app.camera.eye(),
                app.model.as_ref(),
                &world,
                &skin,
                &app.render_opts,
            );
            let pixels = window.renderer.readback_rgba(&rs.device, &rs.queue);
            assert!(pixels.chunks_exact(4).any(|pixel| pixel != &pixels[..4]));
            let pose = app.working_pose.clone();
            clone_room(&mut app, "worker_a");
            let dir = bundle_directory().unwrap();
            let path = dir.join("room.png");
            let capture = |app: &mut AnimApp, name: &str| {
                call(
                    app,
                    Some(name),
                    "capture_viewport",
                    json!({"path":path, "width":128, "height":128, "bones":false}),
                );
                let image = image::open(&path).unwrap().to_rgba8();
                assert_eq!(image.dimensions(), (128, 128));
                image
            };
            let before = capture(&mut app, "main");
            call(
                &mut app,
                Some("worker_a"),
                "attach_prop",
                json!({"bone":"tip","builtin":"sword"}),
            );
            call(
                &mut app,
                Some("worker_a"),
                "attach_prop",
                json!({"bone":"root","builtin":"shield"}),
            );
            let armed = capture(&mut app, "worker_a");
            assert!(armed != before);
            call(
                &mut app,
                Some("worker_a"),
                "set_bone_pose",
                json!({"bone":"root","translation":[0.5,0,0]}),
            );
            let moved = capture(&mut app, "worker_a");
            assert!(armed != moved);
            assert!(before == capture(&mut app, "main"));
            std::fs::remove_file(path).unwrap();
            std::fs::remove_dir(dir).unwrap();
            assert_eq!(app.window.as_ref().unwrap().tex_id, tex);
            assert!(
                pixels
                    == app
                        .window
                        .as_ref()
                        .unwrap()
                        .renderer
                        .readback_rgba(&rs.device, &rs.queue)
            );
            assert_eq!(app.room("worker_a").unwrap().attached_props.len(), 2);
            assert!(app.playing && app.attached_props.is_empty() && !app.props_upload && !app.model_upload);
            assert_eq!(app.working_pose, pose);
            assert_eq!(app.play_time, 0.5);
        }
    }

    #[test]
    fn gui_01_bundle_stops_on_failed_stash() {
        let _device = TEST_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
        let (_, frame, mut app) = viewport_fixture();
        app.model = regression_app().model;
        app.model_path = None;
        app.saved_hash = None;
        app.open_animpack(Path::new("missing.animpack"), frame.wgpu_render_state().unwrap());
        assert!(app.status_msg.contains("자동 저장 실패"));
        assert!(app.model.is_some());
    }

    #[test]
    fn gui_02_bundle_first_save_has_permanent_rig() {
        let _device = TEST_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
        let dir = bundle_directory().unwrap();
        let other = bundle_directory().unwrap();
        assert_ne!(dir, other);
        std::fs::remove_dir(other).unwrap();
        let app = rig_fixture();
        let pack = dir.join("a.animpack");
        let model = dir.join("source.glb");
        app.write_rig_glb(&model).unwrap();
        save_animpack(&pack, &app.build_project().unwrap(), "a.glb", std::fs::read(model).unwrap()).unwrap();
        let (_, frame, mut opened) = viewport_fixture();
        opened.open_animpack(&pack, frame.wgpu_render_state().unwrap());
        assert!(opened.project_path.is_none() && opened.rig_ui.unsaved, "{}", opened.status_msg);
        let path = dir.join("new.json");
        opened.commit_project(&path, false).unwrap();
        let mut proj = load_project(&path).unwrap();
        assert_eq!(Path::new(&proj.model_path), rig_glb_path(&path));
        assert!(proj.load_model(&rig_glb_path(&path)).is_ok());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn gui_03_autosave_failure_keeps_checkpoint() {
        let _device = TEST_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
        let mut app = regression_app();
        app.model_path = None;
        app.prefs.autosave_enabled = true;
        app.prefs.autosave_minutes = 1;
        app.last_autosave = Instant::now() - Duration::from_secs(61);
        let old = app.edit_key().wrapping_add(1);
        app.checked_key = old;
        app.tick_autosave(&egui::Context::default());
        assert_eq!(app.checked_key, old);
        assert!(app.status_msg.contains("자동 저장 실패"));
    }

    #[test]
    fn gui_04_save_as_owns_rig_and_bad_tracks_are_rejected() {
        let _device = TEST_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
        let dir = bundle_directory().unwrap();
        let mut app = rig_fixture();
        let (p, q) = (dir.join("p.json"), dir.join("q.json"));
        app.commit_project(&p, false).unwrap();
        app.commit_project(&q, false).unwrap();
        std::fs::write(rig_glb_path(&p), b"other").unwrap();
        let mut proj = load_project(&q).unwrap();
        let model = PathBuf::from(&proj.model_path);
        assert_eq!(model, rig_glb_path(&q));
        proj.load_model(&model).unwrap();
        proj.stacks[0].base.set_bone_key(999, 0., Transform::IDENTITY, KEY_EPS);
        assert!(proj.load_model(&model).unwrap_err().contains("999"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn gui_05_undo_resaves_original_rig() {
        let _device = TEST_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
        let dir = bundle_directory().unwrap();
        let path = dir.join("p.json");
        let mut app = rig_fixture();
        app.commit_project(&path, false).unwrap();
        let before = app.model_state().unwrap();
        app.model.as_mut().unwrap().skeleton.bones[1].name = "other".into();
        app.rig_ui.unsaved = true;
        app.commit_project(&path, false).unwrap();
        app.apply_step(UndoStep::Model(Box::new(before)));
        assert!(app.rig_ui.unsaved);
        app.commit_project(&path, false).unwrap();
        let mut project = load_project(&path).unwrap();
        let restored = project.load_model(&rig_glb_path(&path)).unwrap();
        assert!(restored.skeleton.bones.iter().any(|b| b.name == "tip"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn gui_06_autosave_rollback_on_failed_model_replace() {
        let _device = TEST_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
        let dir = bundle_directory().unwrap();
        let path = dir.join("slot.json");
        std::fs::write(&path, b"old").unwrap();
        let app = rig_fixture();
        std::fs::create_dir(rig_glb_path(&path)).unwrap();
        assert!(app.write_snapshot(&path, app.build_project().unwrap(), Some((1, "test"))).is_err());
        assert_eq!(std::fs::read(path).unwrap(), b"old");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn snapshot_never_touches_existing_tmp_or_pid_files() {
        let _device = TEST_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
        let dir = bundle_directory().unwrap();
        let path = dir.join("slot.json");
        let rig = rig_glb_path(&path);
        let sentinels = [path.with_added_extension("tmp"), path.with_extension(format!("{}.rollback", std::process::id())),
            rig.with_extension(format!("{}.tmp.glb", std::process::id()))];
        for f in &sentinels { std::fs::write(f, b"private").unwrap(); }
        let mut app = rig_fixture();
        app.commit_project(&path, false).unwrap();
        app.rig_ui.unsaved = true;
        app.commit_project(&path, false).unwrap();
        let before = [&path, &rig].map(|p| std::fs::read(p).unwrap());
        app.rig_ui.unsaved = true;
        app.stacks[0].base.duration = f64::NAN;
        assert!(app.commit_project(&path, false).is_err());
        assert_eq!(before, [&path, &rig].map(|p| std::fs::read(p).unwrap()));
        for f in sentinels { assert_eq!(std::fs::read(f).unwrap(), b"private"); }
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 5);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn gui_06_unreadable_json_preserves_previous_pair() {
        let _device = TEST_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
        let dir = bundle_directory().unwrap();
        let path = dir.join("rig.json");
        let mut app = rig_fixture();
        app.commit_project(&path, false).unwrap();
        let old = std::fs::read(&path).unwrap();
        let glb = std::fs::read(rig_glb_path(&path)).unwrap();
        app.rig_ui.unsaved = true;
        app.model.as_mut().unwrap().skeleton.bones[1].name = "new".into();
        app.stacks[0].base.duration = f64::NAN;
        assert!(app.commit_project(&path, false).is_err());
        assert!(app.rig_ui.unsaved);
        assert_eq!(std::fs::read(&path).unwrap(), old);
        assert_eq!(std::fs::read(rig_glb_path(&path)).unwrap(), glb);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn gui_08_bundle_clears_baked_edits() {
        let _device = TEST_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
        let dir = bundle_directory().unwrap();
        let path = dir.join("a.animpack");
        let mut proj = regression_app().build_project().unwrap();
        proj.bone_edits.push(anim_core::BoneEdit::Remove { name: "removed".into() });
        save_animpack(&path, &proj, "model.glb", vec![1]).unwrap();
        assert!(load_animpack(&path).unwrap().project.bone_edits.is_empty());
        assert_eq!(proj.bone_edits.len(), 1);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn gui_09_smooth_weights_undo() {
        let _device = TEST_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
        let mut app = rig_fixture();
        let before = app.model.as_ref().unwrap().primitives[0].vertices[0].weights;
        app.handle_rig_action(RigUiAction::SmoothWeights, None);
        assert_ne!(app.model.as_ref().unwrap().primitives[0].vertices[0].weights, before);
        app.step_history(true).unwrap();
        assert_eq!(app.model.as_ref().unwrap().primitives[0].vertices[0].weights, before);
    }

    #[test]
    fn gui_06_failed_save_keeps_rig_and_flags() {
        let _device = TEST_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
        let mut app = regression_app();
        let dir = bundle_directory().unwrap();
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("fail.json");
        std::fs::create_dir(&path).unwrap();
        let glb = rig_glb_path(&path);
        std::fs::write(&glb, b"old").unwrap();
        app.rig_ui.unsaved = true;
        app.bone_edits.push(anim_core::BoneEdit::Remove { name: "removed".into() });
        app.save_project_to_path(&path);
        assert_eq!(app.bone_edits.len(), 1);
        let bytes = std::fs::read(glb).unwrap();
        std::fs::remove_dir_all(dir).unwrap();
        assert!(app.rig_ui.unsaved && bytes == b"old");
    }

    #[test]
    fn gui_10_empty_delete_preserves_redo() {
        let _device = TEST_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
        let mut app = regression_app();
        app.record_history("key");
        app.stacks[0].base.set_bone_key(0, 0., Transform::IDENTITY, KEY_EPS);
        app.step_history(true);
        assert!(app.history.can_redo());
        app.delete_keys_at_current_time(false);
        assert!(app.history.can_redo());
    }

    #[test]
    fn audit_window_cancelled_gui_edit_preserves_redo_and_revision() {
        let _device = TEST_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
        let mut app = regression_app();
        app.record_history("marker");
        app.stacks[0].add_marker(0.5, "A");
        app.step_history(true).unwrap();
        let revision = app.history.revision();
        app.record_history("unchanged");
        app.track_side_edits();
        app.record_history("rejected");
        app.drop_last_record();
        assert_eq!(app.history.revision(), revision);
        assert_eq!(app.history.next_labels(), (None, Some("marker")));
        app.step_history(false).unwrap();
        assert_eq!(app.stacks[0].markers.len(), 1);
    }

    #[test]
    fn gui_11_model_path_is_an_edit() {
        let _device = TEST_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
        let mut app = regression_app();
        app.mark_saved();
        app.model_path = Some("replacement.glb".into());
        assert!(app.has_unsaved_work());
        assert_ne!(app.checked_key, app.edit_key());
    }

    #[test]
    fn gui_15_gizmo_cancel_restores_unkeyed_pose() {
        let _device = TEST_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
        let mut app = regression_app();
        app.auto_key = false;
        app.working_pose[0].translation = Vec3::Y;
        app.ik_drag_start_pose = Some(app.working_pose.clone());
        app.gizmo_drag_snapshot = app.current_stack().cloned();
        app.working_pose[0].translation = Vec3::Z;
        app.restore_gizmo(0, Transform::IDENTITY);
        assert_eq!(app.working_pose[0].translation, Vec3::Y);
    }

    #[test]
    fn gui_18_arc_click_and_drag_preserve_grab_offset() {
        let _device = TEST_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
        let (ctx, mut frame, mut app) = viewport_fixture();
        app.camera = OrbitCamera {
            target: Vec3::ZERO,
            yaw: 0.,
            pitch: 0.,
            distance: 3.,
            fov_y_rad: std::f32::consts::FRAC_PI_2,
            ..Default::default()
        };
        app.model = regression_app().model;
        app.ensure_active_stack();
        app.show_controls = false;
        app.show_trail = true;
        app.floor_collision_enabled = false;
        app.stacks[0].base.set_bone_key(0, 0.205, Transform::IDENTITY, KEY_EPS);
        app.select_single_bone(Some(0));
        app.sync_working_pose();
        let original = app.stacks.clone();
        let mut draw = |app: &mut AnimApp, events| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800., 800.))),
                events,
                ..Default::default()
            };
            ctx.run_ui(input, |ui| app.draw_viewport_panel(ui, &ctx, &mut frame)).textures_delta.clear();
        };
        draw(&mut app, vec![]);
        draw(&mut app, vec![]);
        let rect = app.last_viewport_rect.unwrap();
        let press = rect.center() + egui::vec2(5., 0.);
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            pressed,
            button: egui::PointerButton::Primary,
            modifiers: Default::default(),
        };
        draw(&mut app, vec![egui::Event::PointerMoved(press), button(press, true)]);
        assert!(app.arc_drag_key.is_some());
        draw(&mut app, vec![egui::Event::PointerMoved(press + egui::vec2(2., 0.))]);
        assert_eq!(app.stacks, original);
        let end = press + egui::vec2(10., 0.);
        draw(&mut app, vec![egui::Event::PointerMoved(end)]);
        draw(&mut app, vec![button(end, false)]);
        assert_eq!(app.stacks[0].base.bone_key_times(0), vec![0.205]);
        let moved = app.stacks[0].base.tracks[0].translations[0].1.length();
        assert!((moved - 60. / rect.height()).abs() < 0.001, "{moved}");
    }

    #[test]
    fn gui_20_layer_change_abandons_arc() {
        let _device = TEST_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
        let mut app = regression_app();
        app.stacks[0].add_layer("a", LayerMode::Override);
        app.arc_drag_key = Some((0, 0., Vec3::ZERO, egui::Pos2::ZERO, egui::Vec2::ZERO));
        app.switch_active_layer(None);
        assert!(app.arc_drag_key.is_none());
    }

    #[test]
    fn gui_25_pose_run_return_restores_absent_keys() {
        let _device = TEST_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
        let mut app = regression_app();
        app.restore_pose_run("push_pull", "test");
        app.key_bone_at_current_time(0, Transform::IDENTITY);
        assert!(!app.stacks[0].base.tracks.is_empty());
        app.restore_pose_run("push_pull", "test");
        assert!(app.stacks[0].base.tracks.is_empty());
    }

    #[test]
    fn gui_26_first_pose_edit_snaps_and_stops() {
        let _device = TEST_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
        let mut app = regression_app();
        app.play_time = 0.204;
        app.playing = true;
        app.restore_pose_run("push_pull", "test");
        assert!(!app.playing);
        assert!((app.play_time - 0.2).abs() < 1e-6);
    }

    #[test]
    fn gui_30_graph_delete_leaves_hidden_keys() {
        let _device = TEST_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
        let mut app = regression_app();
        app.stacks[0].base.set_bone_key(0, 0., Transform::IDENTITY, KEY_EPS);
        app.selected_keys.push((0, 0.));
        app.bottom_tab = BottomTab::GraphEditor;
        app.run_action(Action::DeleteKeys, &egui::Context::default());
        assert_eq!(app.stacks[0].base.bone_key_times(0), vec![0.]);
    }

    #[test]
    fn modal_key_edits_block_isolation_shortcuts_until_confirmed() {
        let _device = TEST_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
        for action in [Action::TimelineMove, Action::TimelineScale] {
            let mut app = regression_app();
            let ctx = egui::Context::default();
            let st = &mut app.stacks[0];
            st.add_layer("a", LayerMode::Override);
            st.active_layer = Some(st.add_layer("b", LayerMode::Override));
            st.constraints.push(anim_core::constraints::RigConstraint::new_aim("aim", 0, Vec3::Z, 0.));
            for time in [0.25, 0.75] {
                st.active_clip_mut().set_bone_key(0, time, Transform::IDENTITY, KEY_EPS);
                app.selected_keys.push((0, time));
            }
            let original = st.clone();
            let frame = |app: &mut AnimApp, event| {
                ctx.run_ui(egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1600., 600.))),
                    events: vec![event], ..Default::default()
                }, |ui| app.draw_timeline_panel(ui)).textures_delta.clear();
            };
            frame(&mut app, egui::Event::PointerMoved(egui::pos2(400., 300.)));
            assert!(app.run_timeline_action(action, &ctx));
            frame(&mut app, egui::Event::PointerMoved(egui::pos2(800., 300.)));
            let preview = app.stacks[0].clone();
            assert_ne!(preview, original);
            for shortcut in [Action::ToggleLayerSolo, Action::ToggleLayersBypass, Action::ToggleConstraintsBypass] {
                app.run_action(shortcut, &ctx);
                assert!(app.timeline_key_action.is_some());
                assert_eq!(app.stacks[0], preview);
                assert!(!app.history.can_undo());
            }
            frame(&mut app, egui::Event::Key {
                key: egui::Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: Default::default(),
            });
            assert!(app.timeline_key_action.is_none());
            assert_eq!(app.stacks[0], preview);
            app.step_history(true).unwrap();
            assert_eq!(app.stacks[0], original);
            assert!(!app.history.can_undo());
            app.step_history(false).unwrap();
            assert_eq!(app.stacks[0], preview);
            app.run_action(Action::ToggleLayersBypass, &ctx);
            assert!(app.stacks[0].layers.iter().all(|l| !l.enabled));
        }
    }

    #[test]
    fn gui_31_modal_save_uses_confirmed_stack() {
        let _device = TEST_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
        let mut app = regression_app();
        app.mark_saved();
        app.timeline_key_action = Some(TimelineKeyAction::Move {
            anchor_time: 0.,
            items: vec![],
            duplicate: true,
            modal: true,
            base_stack: app.stacks[0].clone(),
            changed: true,
        });
        app.stacks[0].base.set_bone_key(0, 1., Transform::IDENTITY, KEY_EPS);
        assert!(app.build_project().unwrap().stacks[0].base.tracks.is_empty());
        assert!(!app.has_unsaved_work());
    }

    #[test]
    fn gui_32_cancel_scale_restores_range() {
        let _device = TEST_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
        let mut app = regression_app();
        app.timeline_key_action = Some(TimelineKeyAction::Scale {
            edge: ScaleEdge::ModalFromRight,
            orig_min: 0.,
            orig_max: 2.,
            start_mouse_x: 0.,
            orig_play_time: 1.,
            orig_range: (0.2, 2.),
            has_keys_before_min: false,
            items: vec![],
            base_stack: app.stacks[0].clone(),
            changed: true,
            cur_min: 0.,
            cur_max: 1.,
        });
        app.work_end = 1.;
        app.abandon_clip_edits(Some(0));
        assert_eq!((app.work_start, app.work_end), (0.2, 2.));
    }

    #[test]
    fn gui_33_clip_removal_and_undo_restore_stage_refs() {
        let _device = TEST_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
        use anim_core::sequencer::{BlendSpaceNode, NlaStrip};
        let mut app = regression_app();
        app.stacks.push(app.stacks[0].clone());
        for i in 0..2 {
            app.stage_tools.blend_space.nodes.push(BlendSpaceNode { clip_index: i, x: i as f32, y: 0. });
            app.stage_tools.nla.strips.push(NlaStrip {
                clip_index: i,
                start_time: i as f64,
                speed: 1.,
                repeats: 1.,
                blend_in: 0.,
                blend_out: 0.,
                weight: 1.,
                bone_mask: vec![],
            });
        }
        let reverse = app.apply_step(UndoStep::Clips { at: 0, remove: 1, insert: vec![], active: Some(Some(0)), layout: None });
        assert_eq!(app.stage_tools.nla.strips[0].clip_index, 0);
        assert_eq!(app.stage_tools.blend_space.nodes[0].x, 1.);
        app.apply_step(reverse);
        assert_eq!(app.stage_tools.nla.strips[1].clip_index, 1);
        assert_eq!(app.stage_tools.blend_space.nodes.len(), 2);
    }

    #[test]
    fn gui_39_escape_cancels_before_deselect() {
        let _device = TEST_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
        let mut app = regression_app();
        app.arc_drag_key = Some((0, 0., Vec3::ZERO, egui::Pos2::ZERO, egui::Vec2::ZERO));
        app.arc_base = Some((app.stacks[0].clone(), app.working_pose.clone(), 0.));
        app.stacks[0].base.set_bone_key(0, 1., Transform::IDENTITY, KEY_EPS);
        app.run_action(Action::Deselect, &egui::Context::default());
        assert!(app.arc_drag_key.is_none() && app.arc_base.is_none());
        assert!(app.stacks[0].base.tracks.is_empty());
        assert_eq!(app.render_opts.selected_bone, Some(0));
    }

    #[test]
    fn gui_37_negated_rotation_does_not_key() {
        let _device = TEST_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
        let mut app = regression_app();
        let sk = app.model.as_ref().unwrap().skeleton.clone();
        let mut pose = app.working_pose.clone();
        pose[0].rotation = -pose[0].rotation;
        app.apply_pose_diff_to_working_and_key(&sk, &pose);
        assert!(app.stacks[0].base.tracks.is_empty());
    }

    #[test]
    fn gui_38_simple_disables_paint() {
        let _device = TEST_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
        let mut app = regression_app();
        app.rig_ui.paint = true;
        app.change_mode(UiMode::Simple);
        assert!(!app.rig_ui.paint);
    }

    #[test]
    fn idle_precision_bone_inspector_preserves_playback_keys_and_history() {
        let (ctx, mut frame, mut app) = viewport_fixture();
        let bone = |name: &str, x| anim_core::Bone {
            name: name.into(), parent: None, inverse_bind: Mat4::IDENTITY,
            rest_local: Transform::new(
                Vec3::new(x, 0.3399123, 0.0),
                glam::Quat::from_euler(glam::EulerRot::XYZ, 0.123, -0.456, 0.789),
                Vec3::new(1.0, 0.99999994, 1.0),
            ),
        };
        let skeleton = anim_core::Skeleton { fbx_frames: false, bones: vec![bone("lowerarm_r", 0.0), bone("lowerarm_l", 0.3)] };
        app.working_pose = skeleton.rest_pose();
        app.model = Some(Model {
            name: "test".into(), skeleton, primitives: vec![], materials: vec![], clips: vec![],
            bounds_min: -Vec3::ONE, bounds_max: Vec3::ONE,
        });
        app.stacks.push(LayerStack::from_base(Clip::new_empty("base", 2.0, 60.0)));
        app.active_stack = Some(0);
        let stack = &mut app.stacks[0];
        let layer = stack.add_layer("edit", LayerMode::Additive);
        stack.active_layer = Some(layer);
        app.playing = true;
        app.auto_key = true;
        app.symmetry = true;
        app.play_time = 0.5;
        let before = serde_json::to_vec(&app.stacks).unwrap();
        app.select_single_bone(Some(0));
        for _ in 0..5 {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1600.0, 1200.0))),
                ..Default::default()
            };
            ctx.run_ui(input, |ui| {
                ui.columns(2, |cols| {
                    let ui = &mut cols[0];
                    let id = ui.make_persistent_id("joint_limit_editor");
                    egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, true)
                        .store(ui.ctx());
                    app.draw_bone_inspector(ui);
                    app.draw_viewport_panel(&mut cols[1], &ctx, &mut frame);
                });
            }).textures_delta.clear();
            assert!(app.playing);
            assert!(!app.history.can_undo());
            assert_eq!(app.working_pose[0].scale.y, 0.99999994);
            assert_eq!(serde_json::to_vec(&app.stacks).unwrap(), before);
        }
    }

    #[test]
    fn gizmo_spaces_load_old_and_partial_preferences() {
        let old: UiPrefs = serde_json::from_str(r#"{"fly_speed": 3.5}"#).unwrap();
        assert_eq!(old.fly_speed, 3.5);
        assert_eq!(old.gizmo_spaces, GizmoSpaces::default());
        let partial: UiPrefs = serde_json::from_str(r#"{"gizmo_spaces":{"scale":"World"}}"#).unwrap();
        let restored: UiPrefs = serde_json::from_slice(&serde_json::to_vec(&partial).unwrap()).unwrap();
        let app = AnimApp::empty_editor(MAIN_ROOM.into(), restored);
        assert_eq!(app.gizmo.space_for(GizmoMode::Rotate), GizmoSpace::Local);
        assert_eq!(app.gizmo.space_for(GizmoMode::Translate), GizmoSpace::Local);
        assert_eq!(app.gizmo.space_for(GizmoMode::Scale), GizmoSpace::World);
    }

    #[test]
    fn gizmo_bulk_and_individual_choices_persist_immediately() {
        use GizmoMode::*;
        use GizmoSpace::*;
        let dir = bundle_directory().unwrap();
        let path = dir.join("ui_prefs.json");
        let old = TEST_PREFS_PATH.replace(Some(path.clone()));
        let mut app = AnimApp::empty_editor(MAIN_ROOM.into(), UiPrefs::default());
        for (mode, space, expected) in [
            (None, World, [World, World, World]),
            (Some(Rotate), Local, [Local, World, World]),
            (None, Local, [Local, Local, Local]),
            (Some(Translate), World, [Local, World, Local]),
        ] {
            app.set_gizmo_space(mode, space);
            let (prefs, _) = load_ui_prefs();
            app = AnimApp::empty_editor(MAIN_ROOM.into(), prefs);
            assert_eq!([Rotate, Translate, Scale].map(|m| app.gizmo.space_for(m)), expected);
        }
        TEST_PREFS_PATH.set(old);
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn gizmo_snap_speed_and_room_size_survive_reload_and_reset() {
        let legacy: UiPrefs = serde_json::from_str(r#"{"gizmo_spaces":{"scale":"World"}}"#).unwrap();
        assert_eq!(legacy.gizmo_for_room("A"), GizmoSettings::default());
        assert!(legacy.room_gizmo_sizes.is_empty());
        let dir = bundle_directory().unwrap();
        let path = dir.join("ui_prefs.json");
        let old = TEST_PREFS_PATH.replace(Some(path.clone()));
        let mut app = AnimApp::empty_editor("A".into(), legacy);
        let mut settings = app.gizmo.settings;
        assert_eq!(settings.fine_mul, 0.2);
        assert_eq!(settings.gizmo_scale_mul, 1.0);
        assert!(!settings.rotate.enabled && !settings.translate.enabled && !settings.scale.enabled);
        settings.gizmo_scale_mul = 1.5;
        settings.fine_mul = 0.35;
        settings.set_all_snaps(true);
        settings.rotate.preset = SnapPreset::Large;
        settings.translate.enabled = false;
        settings.scale.preset = SnapPreset::Small;
        app.save_gizmo_settings(settings, Some(0.75));
        let (prefs, _) = load_ui_prefs();
        assert_eq!(prefs.gizmo_settings, settings);
        assert_eq!(prefs.gizmo_for_room("B"), settings);
        let mut a = AnimApp::empty_editor("A".into(), prefs);
        assert_eq!(a.gizmo.settings, GizmoSettings { gizmo_scale_mul: 0.75, ..settings });
        assert_eq!(a.gizmo.space_for(GizmoMode::Scale), GizmoSpace::World);
        settings.set_all_snaps(false);
        settings.gizmo_scale_mul = 2.0;
        a.save_gizmo_settings(settings, None);
        let (mut prefs, _) = load_ui_prefs();
        assert!(prefs.room_gizmo_sizes.is_empty());
        assert_eq!(prefs.gizmo_for_room("A"), settings);
        prefs.gizmo_settings.set_all_snaps(true);
        let snaps = prefs.gizmo_settings;
        assert!(snaps.rotate.enabled && snaps.translate.enabled && snaps.scale.enabled);
        assert_eq!(snaps.rotate.preset, SnapPreset::Large);
        assert_eq!(snaps.scale.preset, SnapPreset::Small);
        TEST_PREFS_PATH.set(old);
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn gizmo_world_scale_uses_each_quadruped_paw_basis_and_respects_pins() {
        let draft = quadruped_template(-Vec3::ONE, Vec3::ONE);
        let skel = anim_core::Skeleton {
            fbx_frames: false,
            bones: draft.joints.iter().map(|j| anim_core::Bone {
                name: j.name.clone(),
                parent: j.parent,
                rest_local: Transform::new(j.pos - j.parent.map_or(Vec3::ZERO, |p| draft.joints[p].pos),
                                           Quat::IDENTITY, Vec3::ONE),
                inverse_bind: Mat4::IDENTITY,
            }).collect(),
        };
        let index = |name: &str| skel.bones.iter().position(|b| b.name == name).unwrap();
        let (left, right) = (index("hand_l"), index("hand_r"));
        let mut start = skel.rest_pose();
        start[index("lowerarm_r")].rotation = Quat::from_rotation_z(std::f32::consts::FRAC_PI_2);
        let world = skel.compute_world_matrices(&start);
        let mut app = AnimApp::empty_editor(MAIN_ROOM.into(), UiPrefs::default());
        app.symmetry = true;
        let mut targets = vec![left];
        app.world_scale_targets(&skel, &mut targets);
        assert_eq!(targets, [left, right]);
        let delta = GizmoDragDelta::Scale {
            axis: crate::gizmo::GizmoAxis::X, world_axis: Some(Vec3::X), factor: 2.0,
        };
        let next = apply_gizmo_delta_to_pose(&skel, &start, &world, &targets, left, start[left], delta);
        assert!(next[left].scale.abs_diff_eq(Vec3::new(2.0, 1.0, 1.0), 1e-6));
        assert!(next[right].scale.abs_diff_eq(Vec3::new(1.0, 2.0, 1.0), 1e-6));
        let sword = create_builtin_weapon_prop(anim_core::BuiltinPropKind::Sword, right);
        let sockets = skel.compute_world_matrices(&next);
        let props = anim_core::compute_prop_world_matrices(&sockets, std::slice::from_ref(&sword));
        assert!((props[0].unwrap().transform_vector3(Vec3::Y).length() - 2.0).abs() < 1e-5);
        let skins = prop_skins(&sockets, &[sword], None, 0.);
        assert!(skins[0].as_ref().unwrap()[0].abs_diff_eq(props[0].unwrap(), 1e-5));
        app.kinematics.pinned.insert(right);
        let mut targets = vec![left];
        app.world_scale_targets(&skel, &mut targets);
        assert_eq!(targets, [left]);
    }

    fn hand_viewport() -> (AnimApp, impl FnMut(&mut AnimApp, Vec<egui::Event>)) {
        let (ctx, mut frame, mut app) = viewport_fixture();
        app.camera = OrbitCamera {
            target: Vec3::ZERO, yaw: 0.0, pitch: 0.0, distance: 3.0,
            fov_y_rad: std::f32::consts::FRAC_PI_2, ..Default::default()
        };
        let bone = |name: &str, x| anim_core::Bone {
            name: name.into(), parent: None, inverse_bind: Mat4::IDENTITY,
            rest_local: Transform::new(Vec3::X * x, glam::Quat::IDENTITY, Vec3::ONE),
        };
        let skeleton = anim_core::Skeleton { fbx_frames: false, bones: vec![bone("hand_r", 0.0), bone("hand_l", 0.3)] };
        app.working_pose = skeleton.rest_pose();
        app.model = Some(Model {
            name: "test".into(), skeleton, primitives: vec![], materials: vec![], clips: vec![],
            bounds_min: -Vec3::ONE, bounds_max: Vec3::ONE,
        });
        app.ensure_active_stack();
        app.select_single_bone(Some(0));
        app.auto_key = true;
        app.symmetry = true;
        let draw = move |app: &mut AnimApp, events| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 800.0))),
                events, ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| app.draw_viewport_panel(ui, &ctx, &mut frame));
            output.textures_delta.clear();
        };
        (app, draw)
    }

    #[test]
    fn hiding_controls_cannot_interrupt_bone_or_prop_drag_before_save() {
        let _device = TEST_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
        for prop in [false, true] {
            let (mut app, mut draw) = hand_viewport();
            app.model_path = Some("hands.glb".into());
            app.symmetry = false;
            app.gizmo.mode = GizmoMode::Scale;
            if prop {
                app.attached_props.push(create_builtin_weapon_prop(anim_core::BuiltinPropKind::Sword, 0));
                app.select_prop((0, None));
            }
            let ctx = egui::Context::default();
            let saved = |app: &AnimApp| {
                let project = app.build_project().unwrap();
                (project.stacks, project.props)
            };
            draw(&mut app, vec![]);
            draw(&mut app, vec![]);
            app.track_side_edits();
            let before = saved(&app);
            let rect = app.last_viewport_rect.unwrap();
            let p = rect.center() + egui::vec2(rect.height() * 0.035, 0.);
            let q = p + egui::vec2(60., 0.);
            let button = |pos, pressed| egui::Event::PointerButton {
                pos, pressed, button: egui::PointerButton::Primary, modifiers: Default::default(),
            };
            draw(&mut app, vec![egui::Event::PointerMoved(p), button(p, true)]);
            draw(&mut app, vec![egui::Event::PointerMoved(q)]);
            assert!(app.gizmo.is_dragging());
            assert_eq!(app.prop_drag.is_some(), prop);
            assert_eq!(app.gizmo_drag_snapshot.is_some(), !prop);
            app.run_action(Action::ToggleControls, &ctx);
            assert!(app.show_controls);
            assert_eq!(saved(&app), before);
            draw(&mut app, vec![button(q, false)]);
            app.track_side_edits();
            assert!(!app.gizmo.is_dragging() && app.prop_drag.is_none() && app.gizmo_drag_snapshot.is_none());
            let after = saved(&app);
            assert_eq!(after.0 != before.0, !prop);
            assert_eq!(after.1 != before.1, prop);
            app.run_action(Action::ToggleControls, &ctx);
            assert!(!app.show_controls);
            app.step_history(true).unwrap();
            assert_eq!(saved(&app), before);
        }
    }

    #[test]
    fn gui_motion_quality_preview_isolation_readonly_rpc_non_active_undo_and_labels() {
        let mut app = regression_app();
        // Add a second clip so we can test non-active clip Undo via editor_rpc (P0-02).
        let mut second = app.stacks[0].clone();
        second.base.name = "SecondClip".into();
        app.stacks.push(second);
        app.active_stack = Some(0);
        app.play_time = 0.5;
        app.sync_working_pose();

        // P0-03: Previewing MotionWarp Z=1.0 must NOT mutate editable `working_pose`,
        // so inserting full-body keys during preview leaves original base untouched after Cancel!
        let orig_base = app.stacks[0].base.clone();
        let orig_z = app.working_pose[0].translation.z;
        app.motion_quality_ui.motion_warp.target_pos = [0.0, 0.0, 1.0];
        app.handle_motion_quality_ui_action(MotionQualityUiAction::Preview(
            anim_core::motion_quality::QualityOp::MotionWarp,
        ));
        assert!(app.motion_quality_ui.has_preview());
        assert!(
            (app.working_pose[0].translation.z - orig_z).abs() < 1e-5,
            "preview must NOT leak into editable working_pose"
        );
        // Display pose for viewport DOES show the previewed displacement!
        let disp = app.quality_preview_display_pose(app.model.as_ref().unwrap()).unwrap();
        assert!(disp[0].translation.z > orig_z + 0.1);

        // Read-only `evaluate_motion_quality` RPC must NOT stop playback or discard preview!
        app.playing = true;
        let eval_resp = app.editor_rpc(
            &RpcRequest {
                scene: None,
                id: 1,
                method: "evaluate_motion_quality".into(),
                params: serde_json::json!({}),
            },
            None,
        );
        assert!(eval_resp.ok);
        assert!(app.playing, "evaluate_motion_quality must not stop playback");
        assert!(app.motion_quality_ui.has_preview(), "evaluate_motion_quality must not clear preview");

        // Keying all bones during preview must clear preview and key real original pose, not Z=1.0!
        app.key_all_bones_at_current_time();
        assert!(!app.motion_quality_ui.has_preview());
        let after_key_z = app.stacks[0].evaluate(&app.model.as_ref().unwrap().skeleton, 0.5)[0].translation.z;
        assert!((after_key_z - orig_z).abs() < 1e-5, "keying during preview must never bake Z=1.0");
        app.step_history(true).unwrap();
        assert_eq!(app.stacks[0].base, orig_base);

        // P1-01 & P2-01: Cached preview Apply uses `[적용됨]` (not `[미리보기]`), and stale preview is rejected!
        app.handle_motion_quality_ui_action(MotionQualityUiAction::Preview(
            anim_core::motion_quality::QualityOp::MotionWarp,
        ));
        assert!(app.motion_quality_ui.preview_summary.as_deref().unwrap().starts_with("[미리보기]"));
        // Mutating settings after preview makes Apply refuse stale preview and demand re-preview.
        app.motion_quality_ui.motion_warp.target_pos = [0.0, 0.0, 2.0];
        app.handle_motion_quality_ui_action(MotionQualityUiAction::Apply(
            anim_core::motion_quality::QualityOp::MotionWarp,
        ));
        assert_eq!(app.stacks[0].layers.len(), 0, "stale preview must not silently apply");
        assert!(!app.motion_quality_ui.has_preview());
        // Fresh preview -> matching Apply succeeds with `[적용됨]` summary!
        app.handle_motion_quality_ui_action(MotionQualityUiAction::Preview(
            anim_core::motion_quality::QualityOp::MotionWarp,
        ));
        app.handle_motion_quality_ui_action(MotionQualityUiAction::Apply(
            anim_core::motion_quality::QualityOp::MotionWarp,
        ));
        assert_eq!(app.stacks[0].layers.len(), 1);
        assert!(
            app.motion_quality_ui.preview_summary.as_deref().unwrap().starts_with("[적용됨]"),
            "cached Apply must show [적용됨], got {:?}",
            app.motion_quality_ui.preview_summary
        );

        // P0-02: editor_rpc apply on non-active clip 1 while clip 0 is active must be undoable in 1 step!
        let clip1_before = app.stacks[1].clone();
        let rpc = app.editor_rpc(
            &RpcRequest {
                scene: None,
                id: 2,
                method: "motion_quality".into(),
                params: serde_json::json!({
                    "operation": "motion_warp",
                    "mode": "apply",
                    "clip_index": 1,
                    "target_pos": [0.0, 0.0, 1.0]
                }),
            },
            None,
        );
        assert!(rpc.ok, "rpc error: {:?}", rpc.error);
        assert_eq!(app.active_stack, Some(0), "non-active clip edit must keep active clip 0");
        assert_eq!(app.stacks[1].layers.len(), 1);
        app.step_history(true).unwrap();
        assert_eq!(app.active_stack, Some(0), "non-active clip Undo must keep active clip 0");
        assert_eq!(app.stacks[1], clip1_before, "GUI Undo must restore non-active clip 1");
        app.step_history(false).unwrap();
        assert_eq!(app.active_stack, Some(0), "non-active clip Redo must keep active clip 0");
        assert_eq!(app.stacks[1].layers.len(), 1, "GUI Redo must re-apply non-active clip 1");

        // P2-01: English mode summaries and warnings must contain zero Hangul!
        // Use explicit `en = true` formatters directly so parallel tests creating `AnimApp::new`
        // never race on the process-global `ENGLISH` atomic.
        app.motion_quality_ui.stride.in_place = true;
        app.motion_quality_ui.stride.contact.virtual_ground_vel_mps = [0.0; 3];
        app.handle_motion_quality_ui_action(MotionQualityUiAction::Preview(
            anim_core::motion_quality::QualityOp::Stride,
        ));
        let stride_rep = app.motion_quality_ui.preview_report.clone().unwrap();
        let sum_en = format_quality_report_summary_for(
            anim_core::motion_quality::QualityOp::Stride,
            &stride_rep,
            true,
            true,
        );
        assert!(!has_hangul(&sum_en), "English Stride skipped summary had Hangul: {sum_en}");
        for w in collect_localized_warnings_for(&stride_rep, true) {
            assert!(!has_hangul(&w), "English warning had Hangul: {w}");
        }
        let w00_val = anim_core::motion_quality::evaluate_clip_quality_with_project(
            app.model.as_ref().unwrap(),
            &app.stacks[0],
            &app.attached_props,
            None,
            Some(0),
            &serde_json::json!({ "check_project_roundtrip": false }),
        )
        .unwrap();
        let w00_en = format_w00_eval_summary_for(&w00_val, true);
        assert!(!has_hangul(&w00_en), "English W00 summary had Hangul: {w00_en}");

        // Re-Audit #2 P0-A: manual weight_keys on a managed quality layer MUST detach ownership
        // and survive ClearAll, re-apply of same op, and Transition replay!
        app.handle_motion_quality_ui_action(MotionQualityUiAction::CancelPreview);
        app.stacks[0].layers.clear();
        app.motion_quality_ui.motion_warp.target_pos = [0.0, 0.0, 1.0];
        app.handle_motion_quality_ui_action(MotionQualityUiAction::Apply(
            anim_core::motion_quality::QualityOp::MotionWarp,
        ));
        assert_eq!(app.stacks[0].layers.len(), 1);
        assert_eq!(app.stacks[0].layers[0].managed_quality.as_deref(), Some("motion_warp"));
        // Simulate GUI Layer Settings "세기 0" button at play_time = 0.25s.
        {
            let before_st = app.stacks[0].clone();
            app.record_clip("세기 키", before_st);
            app.stacks[0].layers[0].set_weight_key(0.25, 0.0);
        }
        assert!(app.stacks[0].layers[0].managed_quality.is_none());
        // 1) ClearAll must keep the manually weighted layer untouched.
        app.handle_motion_quality_ui_action(MotionQualityUiAction::ClearAll);
        assert_eq!(app.stacks[0].layers.len(), 1);
        assert_eq!(app.stacks[0].layers[0].weight_keys, vec![(0.25, 0.0)]);
        // 2) Re-applying MotionWarp must create a separate managed layer and keep the user's layer.
        app.handle_motion_quality_ui_action(MotionQualityUiAction::Apply(
            anim_core::motion_quality::QualityOp::MotionWarp,
        ));
        assert_eq!(app.stacks[0].layers.len(), 2);
        assert_eq!(app.stacks[0].layers[0].weight_keys, vec![(0.25, 0.0)]);
        // 3) Applying Transition must also keep the user's weight_keys layer untouched.
        app.motion_quality_ui.transition.boundary_s = 0.5;
        app.handle_motion_quality_ui_action(MotionQualityUiAction::Apply(
            anim_core::motion_quality::QualityOp::Transition,
        ));
        assert!(app.stacks[0].layers.iter().any(|l| l.weight_keys == vec![(0.25, 0.0)]));
        // 4) Pending `record_run` weight slider change on managed layer detaches before ClearAll.
        let mw_idx = app.stacks[0]
            .layers
            .iter()
            .position(|l| l.managed_quality.as_deref() == Some("motion_warp"))
            .unwrap();
        app.record_run(("layer weight", mw_idx), "레이어 세기");
        app.stacks[0].layers[mw_idx].weight = 0.4;
        app.stacks[0].layers[mw_idx].detach_managed_quality();
        app.handle_motion_quality_ui_action(MotionQualityUiAction::ClearAll);
        assert!(app.stacks[0].layers.iter().any(|l| (l.weight - 0.4).abs() < 1e-6));

        // Re-Audit #2 P1 #2: inverted GUI stride manual contact range must error, NOT silently clamp.
        app.motion_quality_ui.stride.in_place = false;
        app.motion_quality_ui.stride_use_manual_contact = true;
        app.motion_quality_ui.stride_manual_foot = Some(0);
        app.motion_quality_ui.stride_manual_start_s = 0.7;
        app.motion_quality_ui.stride_manual_end_s = 0.2;
        app.handle_motion_quality_ui_action(MotionQualityUiAction::Preview(
            anim_core::motion_quality::QualityOp::Stride,
        ));
        assert!(!app.motion_quality_ui.has_preview(), "inverted stride manual range must fail, not silently clamp");

        // Re-Audit #3 P1-E: GUI work_range ([0.7, 0.2], [0.2, 3.0], [2.0, 3.0]) and Transition
        // protected range ([0.7, 0.2], [2.0, 3.0]) MUST fail cleanly and create 0 layers!
        app.handle_motion_quality_ui_action(MotionQualityUiAction::CancelPreview);
        app.stacks[0].layers.clear();
        app.motion_quality_ui.motion_warp.target_pos = [0.0, 0.0, 1.0];
        app.use_work_range = true;
        for (ws, we) in [(0.7, 0.2), (0.2, 3.0), (2.0, 3.0)] {
            app.work_start = ws;
            app.work_end = we;
            app.handle_motion_quality_ui_action(MotionQualityUiAction::Apply(
                anim_core::motion_quality::QualityOp::MotionWarp,
            ));
            assert_eq!(
                app.stacks[0].layers.len(),
                0,
                "invalid GUI work_range [{ws}, {we}] must not silently clamp or create a layer"
            );
        }
        app.use_work_range = false;
        app.motion_quality_ui.transition_use_protected = true;
        for (ps, pe) in [(0.7, 0.2), (2.0, 3.0)] {
            app.motion_quality_ui.transition_prot_start_s = ps;
            app.motion_quality_ui.transition_prot_end_s = pe;
            app.handle_motion_quality_ui_action(MotionQualityUiAction::Apply(
                anim_core::motion_quality::QualityOp::Transition,
            ));
            assert_eq!(
                app.stacks[0].layers.len(),
                0,
                "invalid GUI transition protected range [{ps}, {pe}] must fail, not omit or create a layer"
            );
        }
        app.motion_quality_ui.transition_use_protected = false;

        // Re-Audit #4 P1-1: Soloing a muted managed quality layer and pressing Restore MUST preserve
        // `enabled_before_isolation`, original layer order, active_layer, and Undo/Redo!
        {
            app.stacks[0].layers.clear();
            app.motion_quality_ui.motion_warp.target_pos = [0.0, 0.0, 1.0];
            app.handle_motion_quality_ui_action(MotionQualityUiAction::Apply(
                anim_core::motion_quality::QualityOp::MotionWarp,
            ));
            assert_eq!(app.stacks[0].layers.len(), 1);
            app.stacks[0].layers[0].enabled = false;
            let user_idx = app.stacks[0].add_layer("UserExtra", LayerMode::Additive);
            app.stacks[0].layers[user_idx].enabled = true;
            app.stacks[0].active_layer = Some(0);

            // Simulate GUI Solo(0) -> reactivate -> Restore on [MotionWarp(off), UserExtra(on)].
            let skel = app.model.as_ref().unwrap().skeleton.clone();
            let before_solo = app.stacks[0].clone();
            let mut cand = before_solo.clone();
            assert!(cand.isolate(false, anim_core::layer::Isolation::Solo(0)));
            assert_eq!(cand.layers[0].enabled_before_isolation, Some(false));
            cand.layers[0].enabled = false;
            anim_core::motion_quality::reactivate_managed_quality_layers(
                &skel,
                &mut cand,
                &app.attached_props,
                &app.physics_ui.colliders,
                app.kinematics.apply_limits,
                Some(0),
                Some(&[0]),
            )
            .unwrap();
            assert_eq!(cand.layers[0].managed_quality.as_deref(), Some("motion_warp"));
            assert_eq!(cand.layers[0].enabled, true);
            assert_eq!(cand.layers[0].enabled_before_isolation, Some(false));
            assert_eq!(cand.layers[1].name, "UserExtra");
            assert_eq!(cand.layers[1].enabled, false);
            assert_eq!(cand.layers[1].enabled_before_isolation, Some(true));
            assert_eq!(cand.active_layer, Some(0));

            // Now Restore: MotionWarp MUST return to disabled at index 0, UserExtra enabled at index 1!
            assert!(cand.isolate(false, anim_core::layer::Isolation::Restore));
            assert_eq!(cand.layers[0].managed_quality.as_deref(), Some("motion_warp"));
            assert_eq!(cand.layers[0].enabled, false);
            assert_eq!(cand.layers[0].enabled_before_isolation, None);
            assert_eq!(cand.layers[1].name, "UserExtra");
            assert_eq!(cand.layers[1].enabled, true);
            assert_eq!(cand.layers[1].enabled_before_isolation, None);
            assert_eq!(cand.active_layer, Some(0));

            // Re-Audit #5 P1 #3: Saved (JSON roundtripped) managed layer Solo -> Restore -> Undo -> Undo
            // -> Redo -> Redo with `track_side_edits()` at EVERY step MUST keep `managed_quality` intact!
            let saved_stack: anim_core::layer::LayerStack =
                serde_json::from_str(&serde_json::to_string(&before_solo).unwrap()).unwrap();
            app.stacks[0] = saved_stack;
            app.forget_history();
            assert!(app.apply_layer_isolation(0, anim_core::layer::Isolation::Solo(0)));
            let after_solo = app.stacks[0].clone();
            assert_eq!(after_solo.layers[0].managed_quality.as_deref(), Some("motion_warp"));
            assert!(app.apply_layer_isolation(0, anim_core::layer::Isolation::Restore));
            let after_restore = app.stacks[0].clone();
            assert_eq!(after_restore.layers[0].managed_quality.as_deref(), Some("motion_warp"));

            // Undo -> track_side_edits -> Undo -> track_side_edits -> Redo -> track_side_edits -> Redo
            app.step_history(true).unwrap();
            app.track_side_edits();
            assert_eq!(app.stacks[0], after_solo, "Undo #1 lost managed_quality or state");
            app.step_history(true).unwrap();
            app.track_side_edits();
            assert_eq!(app.stacks[0].layers[0].managed_quality.as_deref(), Some("motion_warp"));
            app.step_history(false).unwrap();
            app.track_side_edits();
            assert_eq!(app.stacks[0], after_solo, "Redo #1 diverged from Solo snapshot");
            app.step_history(false).unwrap();
            app.track_side_edits();
            assert_eq!(app.stacks[0], after_restore, "Redo #2 diverged from Restore snapshot");

            // Duplicate layer names + active_layer = Some(2): Solo/Restore must keep active_layer = Some(2)!
            let dup_idx = app.stacks[0].add_layer("UserExtra", LayerMode::Additive);
            assert_eq!(dup_idx, 2);
            app.stacks[0].active_layer = Some(2);
            assert!(app.apply_layer_isolation(0, anim_core::layer::Isolation::Solo(0)));
            assert_eq!(app.stacks[0].active_layer, Some(2));
            assert!(app.apply_layer_isolation(0, anim_core::layer::Isolation::Restore));
            assert_eq!(app.stacks[0].active_layer, Some(2));

            // Audit #6 GUI regression (P1-1 & P1-2):
            // 1) [UserUpstream(0, on), MotionWarp(1, on)] -> bypass -> solo(1) -> restore must
            //    recompute already-enabled MotionWarp when UserUpstream flips false->true.
            // 2) Toggling UserUpstream off via GUI checkbox helper (`try_edit_layers_checked`)
            //    must recompute already-enabled MotionWarp and preserve ownership across Undo/Redo.
            app.stacks[0].layers.clear();
            app.stacks[0].active_layer = None;
            let dur = app.stacks[0].duration();
            let u_idx = app.stacks[0].add_layer("UserUpstream", LayerMode::Additive);
            assert_eq!(u_idx, 0);
            app.stacks[0].layers[0].clip.set_bone_key_channels(
                0,
                dur,
                Some(Vec3::new(0.0, 0.0, 0.25)),
                None,
                None,
                1e-6,
            );
            app.motion_quality_ui.motion_warp.target_pos = [0.0, 0.0, 1.0];
            app.handle_motion_quality_ui_action(MotionQualityUiAction::Apply(
                anim_core::motion_quality::QualityOp::MotionWarp,
            ));
            assert_eq!(app.stacks[0].layers.len(), 2);
            assert_eq!(app.stacks[0].layers[1].managed_quality.as_deref(), Some("motion_warp"));
            let skel_ref = app.model.as_ref().unwrap().skeleton.clone();
            let pos_init = app.stacks[0].evaluate(&skel_ref, dur)[0].translation;
            assert!((pos_init.z - 1.0).abs() < 1e-3, "init MotionWarp missed target: {pos_init:?}");

            assert!(app.apply_layer_isolation(0, anim_core::layer::Isolation::Bypass));
            assert!(app.apply_layer_isolation(0, anim_core::layer::Isolation::Solo(1)));
            let pos_solo = app.stacks[0].evaluate(&skel_ref, dur)[0].translation;
            assert!((pos_solo.z - 1.0).abs() < 1e-3, "solo MotionWarp missed target: {pos_solo:?}");
            assert!(app.apply_layer_isolation(0, anim_core::layer::Isolation::Restore));
            let pos_restored = app.stacks[0].evaluate(&skel_ref, dur)[0].translation;
            assert!(
                (pos_restored.z - 1.0).abs() < 1e-3,
                "bypass->solo->restore drifted MotionWarp target: solo={pos_solo:?} restored={pos_restored:?}"
            );
            assert!(app.try_edit_layers_checked(0, "레이어 켜기·끄기", |st| {
                st.layers[0].enabled = false;
                true
            }));
            let pos_user_off = app.stacks[0].evaluate(&skel_ref, dur)[0].translation;
            assert!(
                (pos_user_off.z - 1.0).abs() < 1e-3,
                "GUI upstream toggle off drifted MotionWarp target: off={pos_user_off:?} on={pos_restored:?}"
            );
            assert_eq!(app.stacks[0].layers[1].managed_quality.as_deref(), Some("motion_warp"));
            app.step_history(true).unwrap();
            app.track_side_edits();
            assert!(app.stacks[0].layers[0].enabled);
            assert_eq!(app.stacks[0].layers[1].managed_quality.as_deref(), Some("motion_warp"));
            assert!((app.stacks[0].evaluate(&skel_ref, dur)[0].translation.z - 1.0).abs() < 1e-3);
            app.step_history(false).unwrap();
            app.track_side_edits();
            assert!(!app.stacks[0].layers[0].enabled);
            assert_eq!(app.stacks[0].layers[1].managed_quality.as_deref(), Some("motion_warp"));
            assert!((app.stacks[0].evaluate(&skel_ref, dur)[0].translation.z - 1.0).abs() < 1e-3);
        }
    }

    #[test]
    fn gizmo_world_scale_keys_both_hands_and_undo_restores_the_clip() {
        let (mut app, mut draw) = hand_viewport();
        app.gizmo.mode = GizmoMode::Scale;
        app.gizmo.set_space_for(GizmoMode::Scale, GizmoSpace::World);
        // Put the two hands on opposite sides of the symmetry plane.
        app.camera.target = -Vec3::X * 0.3;
        let skel = &mut app.model.as_mut().unwrap().skeleton;
        skel.bones[0].rest_local.translation = app.camera.target;
        skel.bones[1].rest_local.rotation = Quat::from_rotation_z(std::f32::consts::FRAC_PI_2);
        assert_eq!(read_body(skel).mirror[0], Some(1));
        app.working_pose = skel.rest_pose();
        let before = serde_json::to_vec(&app.stacks).unwrap();
        draw(&mut app, vec![]);
        draw(&mut app, vec![]);
        let rect = app.last_viewport_rect.unwrap();
        let p = rect.center() + egui::vec2(rect.height() * 0.035, 0.0);
        let q = p + egui::vec2(125.0, 0.0);
        let button = |pos, pressed| egui::Event::PointerButton {
            pos, pressed, button: egui::PointerButton::Primary, modifiers: Default::default(),
        };
        draw(&mut app, vec![egui::Event::PointerMoved(p), button(p, true)]);
        draw(&mut app, vec![egui::Event::PointerMoved(q)]);
        draw(&mut app, vec![button(q, false)]);
        app.sync_working_pose();
        assert!(app.working_pose[0].scale.abs_diff_eq(Vec3::new(2.0, 1.0, 1.0), 1e-5));
        assert!(app.working_pose[1].scale.abs_diff_eq(Vec3::new(1.0, 2.0, 1.0), 1e-5));
        app.step_history(true).unwrap();
        assert_eq!(serde_json::to_vec(&app.stacks).unwrap(), before);
    }

    #[test]
    fn gizmo_click_keeps_playback_and_keys_and_picks_under_arrow() {
        let (mut app, mut draw) = hand_viewport();
        app.gizmo.mode = GizmoMode::Translate;
        app.kinematics.set_all(KinematicMode::Ik);
        app.playing = true;
        app.play_time = 0.5;
        let before = serde_json::to_vec(&app.stacks).unwrap();
        let click = |app: &AnimApp| {
            assert!(app.playing);
            assert_eq!(serde_json::to_vec(&app.stacks).unwrap(), before);
            assert!(app.gizmo_drag_snapshot.is_none() && app.simple.muted.is_none());
        };
        draw(&mut app, vec![]); // Apply the test zoom before measuring the viewport.
        draw(&mut app, vec![]);
        let rect = app.last_viewport_rect.unwrap();
        let p = rect.center() + egui::vec2(rect.height() * 0.05, 0.0);
        let button = |pos, pressed| egui::Event::PointerButton {
            pos, pressed, button: egui::PointerButton::Primary, modifiers: Default::default(),
        };
        draw(&mut app, vec![egui::Event::PointerMoved(p), button(p, true)]);
        click(&app);
        assert!(app.gizmo.is_dragging());
        let q = p + egui::vec2(2.0, 0.0);
        draw(&mut app, vec![egui::Event::PointerMoved(q)]);
        click(&app);
        draw(&mut app, vec![button(q, false)]);
        click(&app);
        assert!(!app.gizmo.is_dragging());
        assert_eq!(app.render_opts.selected_bone, Some(1));

        app.select_single_bone(Some(0));
        draw(&mut app, vec![egui::Event::PointerMoved(p), button(p, true)]);
        click(&app);
        let r = p + egui::vec2(8.0, 0.0);
        draw(&mut app, vec![egui::Event::PointerMoved(r)]);
        assert!(!app.playing);
        assert!(app.gizmo_drag_snapshot.is_some() && app.ik_drag_start_pose.is_some());
        draw(&mut app, vec![button(r, false)]);
        assert!(app.gizmo_drag_snapshot.is_none() && app.ik_drag_start_pose.is_none());
        assert_eq!(app.render_opts.selected_bone, Some(0));
    }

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

impl AnimApp {
    // The live floor setting constrains drags. It must not change playback on a mode switch.
    fn preview_floor(&self) -> bool {
        self.simple
            .expert
            .as_ref()
            .map_or(self.floor_collision_enabled, |snapshot| snapshot.2)
    }
    fn basic(&self) -> bool {
        self.ui_mode == UiMode::Simple
    }
    fn change_mode(&mut self, next: UiMode) {
        if next == self.ui_mode {
            return;
        }
        if next == UiMode::Simple && self.rig_ui.draft.is_some() {
            self.status_msg = t("리그 초안을 적용하거나 취소한 뒤 일반 모드로 바꾸세요.", "Apply or cancel the rig draft before switching to Simple mode.").into();
            return;
        }
        self.ui_mode = next;
        if self.basic() {
            self.rig_ui.paint = false;
            self.rig_ui.dragging = None;
            self.finish_weight_stroke();
            self.simple.enter(
                &mut self.auto_key,
                &mut self.kinematics,
                &mut self.floor_collision_enabled,
                &mut self.auto_twist,
            );
            self.bottom_tab = BottomTab::Timeline;
        } else {
            self.simple.leave(
                &mut self.auto_key,
                &mut self.kinematics,
                &mut self.floor_collision_enabled,
                &mut self.auto_twist,
            );
        }
    }
    fn choose_mode(&mut self, next: UiMode) {
        self.change_mode(next);
        self.prefs.mode = Some(self.ui_mode);
        self.persist_ui_prefs();
    }
    fn simple_header(&mut self, ui: &mut egui::Ui) {
        use simple::button;
        ui.horizontal_wrapped(|ui| {
            for (mode, label, hint) in [
                (
                    UiMode::Simple,
                    t("일반", "Simple"),
                    t(
                        "하고 싶은 일을 고르면 편집 뒤에 자동으로 고칩니다.",
                        "Choose a task and get automatic fixes after edits.",
                    ),
                ),
                (
                    UiMode::Expert,
                    t("전문가", "Expert"),
                    t(
                        "관절과 커브, 세부 도구를 직접 조절합니다.",
                        "Control joints, curves and advanced tools directly.",
                    ),
                ),
            ] {
                if ui
                    .selectable_label(self.ui_mode == mode, label)
                    .on_hover_text(hint)
                    .clicked()
                {
                    self.choose_mode(mode);
                }
            }
            if self.basic() {
                let mut n = anim_core::joint_limit_overrides().len()
                    + anim_core::anatomical_limit_overrides().len()
                    + self.kinematics.pinned.len();
                let mut pin = !self.kinematics.pinned.is_empty();
                if let Some(st) = self.current_stack() {
                    let active = st.constraints.iter().filter(|c| c.enabled).count();
                    pin |= active > 0;
                    n += active;
                }
                if n > 0
                    && button(
                        ui,
                        &format!(
                            "{} {n}{}",
                            t("전문가 설정", "Expert settings"),
                            t("개 적용 중", " active")
                        ),
                        t(
                            "고정 규칙과 관절 제한을 전문가 화면에서 확인합니다.",
                            "Inspect constraints and joint limits in Expert mode.",
                        ),
                    )
                {
                    self.right_tab = if pin { RightPanelTab::Pin } else { RightPanelTab::Pose };
                    self.prefs.show_right_panel = true;
                    self.prefs.show_timeline = true;
                    if !pin {
                        let limits = anim_core::joint_limit_overrides();
                        let anatomical = anim_core::anatomical_limit_overrides();
                        if let Some(i) = self.model.as_ref().and_then(|m| {
                            m.skeleton
                                .bones
                                .iter()
                                .position(|b| limits.contains_key(&b.name) || anatomical.contains_key(&b.name))
                        }) {
                            self.prefs.show_outliner = true;
                            self.select_single_bone(Some(i));
                        }
                    }
                    self.choose_mode(UiMode::Expert);
                }
            }
        });
        if self.simple.notice {
            ui.horizontal_wrapped(|ui| {
                ui.label(t("전문가 모드에 있는 기능입니다.", "This feature is in Expert mode."));
                if button(
                    ui,
                    t("전문가 모드로 바꾸기", "Switch to Expert"),
                    t("세부 도구를 열고 직접 조절합니다.", "Show advanced tools."),
                ) {
                    self.choose_mode(UiMode::Expert);
                }
                if button(
                    ui,
                    t("닫기", "Dismiss"),
                    t("일반 모드를 유지합니다.", "Stay in Simple mode."),
                ) {
                    self.simple.notice = false;
                }
            });
        }
    }
    fn simple_export(&mut self, ui: &mut egui::Ui) {
        for (preset, label) in [
            (Some(FbxPreset::Unreal), t("언리얼 FBX", "Unreal FBX")),
            (Some(FbxPreset::Unity), t("유니티 FBX", "Unity FBX")),
            (None, t("GLB", "GLB")),
        ] {
            if simple::button(
                ui,
                label,
                t(
                    "현재 동작을 이 형식으로 내보냅니다.",
                    "Export the current motion in this format.",
                ),
            ) {
                self.export_dialog(preset);
            }
        }
    }
    fn simple_picker(&mut self, ui: &mut egui::Ui) {
        let Some(sk) = self.model.as_ref().map(|m| m.skeleton.clone()) else {
            ui.label(t("모델을 열어 주세요.", "Open a model."));
            return;
        };
        let sel = self.render_opts.selected_bone;
        if let Some(b) = sel.and_then(|i| sk.bones.get(i)) {
            ui.strong(crate::lang::name_tail(&b.name, 24)).on_hover_text(&b.name);
        }
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut self.gizmo.mode, GizmoMode::Rotate, t("회전", "Rotate"))
                .on_hover_text(t("고리를 끌어 부위를 돌립니다.", "Drag the ring to rotate."));
            ui.selectable_value(&mut self.gizmo.mode, GizmoMode::Translate, t("이동", "Move"))
                .on_hover_text(t("화살표를 끌어 위치를 바꿉니다.", "Drag the arrows to move."));
            ui.selectable_value(&mut self.gizmo.mode, GizmoMode::Scale, t("크기", "Scale"))
                .on_hover_text(t("네모 손잡이를 끌어 본을 키우거나 줄입니다.", "Drag a square handle to resize the bone."));
            self.draw_gizmo_spaces(ui);
        });
        egui::ScrollArea::vertical().show(ui, |ui| {
            if PickerStudioUiState::has_body(&sk) {
                let mut res = Default::default();
                self.picker_studio_ui
                    .draw_canvas(ui, &sk, sel, &self.render_opts.selected_bones, &mut res);
                self.apply_picker_studio_result(&sk, &[], res);
            } else {
                for (i, b) in sk.bones.iter().enumerate() {
                    if ui
                        .selectable_label(sel == Some(i), crate::lang::name_tail(&b.name, 23))
                        .on_hover_text(format!(
                            "{} · {}",
                            b.name,
                            t("눌러 이 부위를 고릅니다.", "Click to select this part.")
                        ))
                        .clicked()
                    {
                        self.select_single_bone(Some(i));
                    }
                }
            }
        });
    }
    fn simple_cards(&mut self, ui: &mut egui::Ui, rs: Option<&egui_wgpu::RenderState>) {
        let face = self.model.as_ref().is_some_and(|m| {
            !m.morph_target_names().is_empty()
                || m.skeleton.bones.iter().any(|b| {
                    ["jaw", "eye", "brow"]
                        .iter()
                        .any(|p| b.name.to_ascii_lowercase().contains(p))
                })
        });
        let mut card = self.simple.card;
        if !face && card == Some(5) { card = None; }
        let h = ui.available_height();
        egui::ScrollArea::vertical()
            .id_salt("simple_tasks")
            .auto_shrink([false, false])
            .max_height((h * 0.64).max(60.))
            .show(ui, |ui| {
                simple::cards(ui, &mut card, face, |i, ui| {
                    if self.model.is_none() {
                        ui.label(t("모델을 먼저 여세요.", "Open a model first."));
                        return;
                    }
                    if i == 2 {
                        if self.model.as_ref().is_some_and(|m| m.skeleton.bones.is_empty()) {
                            ui.label(t(
                                "소품을 붙이려면 본이 있는 모델이 필요합니다.",
                                "Props require a skeleton.",
                            ));
                            return;
                        }
                        self.prop_panel(ui);
                        if let Some(a) = simple::props(ui, &mut self.attached_props) {
                            if matches!(a, ProductionUiAction::BakeTwoHandGrip) {
                                if let Some((r, l)) = self.model.as_ref().and_then(|m| find_hand_pair(&m.skeleton)) {
                                    let left = self.attached_props.iter().any(|p| p.visible && p.socket_bone == l);
                                    self.production_ui.two_hand_primary = Some(if left { l } else { r });
                                    self.production_ui.two_hand_secondary = Some(if left { r } else { l });
                                }
                                (self.production_ui.two_hand_start, self.production_ui.two_hand_end) =
                                    self.tool_range();
                            }
                            let socket = self.production_ui.prop_socket_bone.take();
                            self.handle_production_ui_action(a, rs);
                            self.production_ui.prop_socket_bone = socket;
                        }
                        return;
                    }
                    if i == 0 {
                        self.simple_pose(ui, rs);
                        return;
                    }
                    let Some(idx) = self.active_stack.filter(|&i| i < self.stacks.len()) else {
                        if i == 4 {
                            self.manifold_panel(ui);
                            self.notify_panel(ui);
                        }
                        ui.label(t("동작을 먼저 여세요.", "Open a clip first."));
                        return;
                    };
                    match i {
                        1 | 3 => self.simple_polish(ui, idx, i == 3),
                        4 => self.simple_review(ui, idx),
                        5 => self.draw_face_panel(ui),
                        _ => {}
                    }
                });
            });
        self.simple.card = card;
        ui.separator();
        egui::ScrollArea::vertical().id_salt("simple_fix").show(ui, |ui| {
            if let Some(idx) = self.active_stack.filter(|&i| i < self.stacks.len()) {
                let mut cfg = self.stacks[idx].auto_fix.clone();
                let details = simple::fixes(ui, &mut cfg, self.simple.clips.entry(idx).or_default());
                if cfg != self.stacks[idx].auto_fix {
                    self.set_fixes(idx, cfg);
                }
                if details {
                    self.right_tab = RightPanelTab::Review;
                    self.prefs.show_right_panel = true;
                    self.prefs.show_timeline = true;
                    self.choose_mode(UiMode::Expert);
                }
            } else {
                ui.strong(t("자동 보정", "Auto fix"));
                ui.label(t(
                    "동작을 열면 보정할 항목을 고를 수 있습니다.",
                    "Open a clip to choose fixes.",
                ));
            }
        });
    }
    fn simple_pose(&mut self, ui: &mut egui::Ui, rs: Option<&egui_wgpu::RenderState>) {
        use anim_core::{FingerGripParams, HandSide};
        let sk = self.model.as_ref().unwrap().skeleton.clone();
        ui.horizontal_wrapped(|ui| {
            for (side, label) in [
                (HandSide::Left, t("왼손", "Left")),
                (HandSide::Right, t("오른손", "Right")),
                (HandSide::Both, t("양손", "Both")),
            ] {
                ui.selectable_value(&mut self.picker_studio_ui.hand_side, side, label)
                    .on_hover_text(t("다음 손 모양을 적용할 손을 고릅니다.", "Choose which hand to pose."));
            }
        });
        ui.horizontal_wrapped(|ui| {
            for (grip, label) in [
                (FingerGripParams::fist(), t("주먹", "Fist")),
                (FingerGripParams::open(), t("펼침", "Open")),
                (FingerGripParams::sword_grip(), t("무기 쥐기", "Grip")),
            ] {
                if simple::button(
                    ui,
                    label,
                    t(
                        "고른 손의 손가락을 이 모양으로 바꿉니다.",
                        "Shape the selected fingers.",
                    ),
                ) {
                    let mut pose = self.working_pose.clone();
                    let side = if self.symmetry {
                        HandSide::Both
                    } else {
                        self.picker_studio_ui.hand_side
                    };
                    if !anim_core::apply_finger_grip(&sk, &mut pose, side, &grip).is_empty() {
                        self.ensure_active_stack();
                        self.record_history(label);
                        self.hold_joint_limits(&sk, &mut pose);
                        self.apply_pose_diff_to_working_and_key(&sk, &pose);
                    } else {
                        self.status_msg = t("손가락 본을 찾지 못했습니다.", "Finger bones not found.").into();
                    }
                }
            }
        });
        simple::check(
            ui,
            &mut self.symmetry,
            t("좌우 대칭", "Mirror"),
            t("반대편도 함께 움직입니다.", "Move the other side too."),
        );
        if simple::button(
            ui,
            t("발을 바닥에 붙이기", "Plant feet"),
            t(
                "발이 땅에 닿은 동안 미끄러지지 않게 합니다.",
                "Lock feet during ground contact.",
            ),
        ) {
            self.handle_production_ui_action(ProductionUiAction::DetectFootPlants, rs);
            if !self.production_ui.detected_plants.is_empty() {
                self.handle_production_ui_action(ProductionUiAction::BakeFootPlants, rs);
            }
        }
        let mut keep = self.current_stack().is_some_and(|s| {
            s.active_layer
                .and_then(|i| s.layers.get(i))
                .is_some_and(|l| l.name == "일반 편집")
        });
        if simple::check(
            ui,
            &mut keep,
            t("원본은 그대로 두고 고치기", "Preserve original"),
            t(
                "켜면 바탕 위에 바꾼 부분만 더합니다. 끄면 바탕에 직접 씁니다.",
                "Edit on an additive layer or write directly to the base.",
            ),
        ) {
            if let Some(i) = self.ensure_active_stack() {
                self.record_history(t("편집 위치 변경", "Change edit target"));
                simple::keep_original(&mut self.stacks[i], keep);
                self.selected_keys.clear();
                self.sync_working_pose();
            }
        }
        ui.collapsing(t("포즈 보관함", "Pose library"), |ui| {
            let mut pose = self.working_pose.clone();
            let mut res = Default::default();
            self.picker_studio_ui.draw_global_poses_contents(
                ui,
                &sk,
                &mut pose,
                self.render_opts.selected_bone,
                &mut res,
            );
            self.apply_picker_studio_result(&sk, &pose, res);
        })
        .header_response
        .on_hover_text(t("자세를 저장하거나 다시 불러옵니다.", "Save or reuse poses."));
    }

    fn simple_polish(&mut self, ui: &mut egui::Ui, idx: usize, spring: bool) {
        use simple::button;
        let sk = &self.model.as_ref().unwrap().skeleton;
        if sk.bones.is_empty() {
            ui.label(t("움직일 본이 없습니다.", "This model has no bones."));
            return;
        }
        let name = if spring {
            "일반 흔들림"
        } else {
            anim_core::humanize::HUMANIZE_LAYER
        };
        let st = &self.stacks[idx];
        let current = st
            .layers
            .iter()
            .find(|l| l.enabled && l.name == name)
            .and_then(|l| l.clip.name.strip_prefix("simple-")?.parse().ok())
            .unwrap_or(0);
        let hint = if spring {
            t(
                "아래에서 고른 부위가 얼마나 흔들릴지 정합니다.",
                "Choose how much selected parts sway.",
            )
        } else {
            t("숨쉬기와 뒤따르는 움직임을 넣습니다. 모션 캡처나 외부 파일로 가져온 동작은 이미 움직임이 들어 있어서 켜면 오히려 나빠질 수 있습니다.","Adds breathing and follow-through. Captured or imported motion may get worse.")
        };
        ui.strong(if spring {
            t("흔들림", "Sway")
        } else {
            t("자연스러움", "Natural motion")
        })
        .on_hover_text(hint);
        let level = simple::strength(ui, current, hint);
        let mut weight = None;
        let (mut speed, mut looping, mut reduce) = (false, false, false);
        if spring {
            if self.simple.springs.len() != sk.bones.len() {
                self.simple.springs = sk.bones.iter().map(|b| simple::auto_bone(&b.name)).collect();
            }
            ui.weak(t(
                "부위를 고른 다음 세기를 누르세요.",
                "Choose parts, then click a strength.",
            ));
            for (i, b) in sk.bones.iter().enumerate() {
                ui.push_id(i, |ui| {
                    simple::check(
                        ui,
                        &mut self.simple.springs[i],
                        &crate::lang::name_tail(&b.name, 24),
                        &format!(
                            "{} · {}",
                            b.name,
                            t("이 본도 함께 흔들리게 합니다.", "Include this bone in the sway.")
                        ),
                    );
                });
            }
        } else {
            ui.strong(t("무게감", "Weight"));
            ui.horizontal_wrapped(|ui| {
                for (v, label) in [
                    (-1, t("가볍게", "Light")),
                    (0, t("보통", "Normal")),
                    (1, t("묵직하게", "Heavy")),
                ] {
                    if button(
                        ui,
                        label,
                        t(
                            "몸의 높이와 기울기를 바꿔 무게감을 조절합니다.",
                            "Change posture to adjust perceived weight.",
                        ),
                    ) {
                        weight = Some(v);
                    }
                }
            });
            speed = simple::speed(ui, &mut self.cleanup_speed);
            looping = button(
                ui,
                t("반복되게 만들기", "Make loop"),
                t(
                    "끝과 처음이 부드럽게 이어지도록 합니다.",
                    "Blend the end into the beginning.",
                ),
            );
            reduce = button(
                ui,
                t("불필요한 키 줄이기", "Reduce keys"),
                t("움직임이 거의 그대로인 키를 줄입니다.", "Remove nearly redundant keys."),
            );
            if self.shown(Feature::MotionQuality) {
                let fps = self.stacks[idx].fps() as f64;
                let dur = self.stacks[idx].duration();
                let q_layers = anim_core::motion_quality::quality_layers_summary(&self.stacks[idx]);
                if let Some(act) = draw_simple_quality_section(
                    ui,
                    &mut self.motion_quality_ui,
                    true,
                    fps,
                    self.play_time,
                    dur,
                    &q_layers,
                ) {
                    self.handle_motion_quality_ui_action(act);
                    return;
                }
            }
        }
        if level.is_none() && weight.is_none() && !speed && !looping && !reduce {
            return;
        }
        if speed {
            let (start, end) = self.tool_range();
            let seg = RetimeSegment { start, end, speed: self.cleanup_speed };
            self.edit_clip_time(t("속도 바꾸기", "Retime"), ClipTimeEdit::Retime(&[seg]));
            self.play_time = self.play_time.min(self.stacks[idx].duration());
            self.reset_clip_view();
            self.sync_working_pose();
            return;
        }
        let mut work = st.clone();
        simple::replace_fix(&mut work, None);
        let target = work.active_layer;
        let mut label = t("움직임 다듬기", "Refine motion");
        if let Some(v) = level {
            label = if spring {
                t("흔들림", "Sway")
            } else {
                t("자연스러움", "Natural motion")
            };
            if let Some(i) = work.layers.iter().position(|l| l.name == name) {
                if work.active_layer == Some(i) {
                    work.active_layer = None;
                }
                work.remove_layer(i);
            }
            if v > 0 {
                let scale = [0., 0.5, 1., 1.6][v];
                let active = work.active_layer;
                let result = if spring {
                    let bones: Vec<_> = self
                        .simple
                        .springs
                        .iter()
                        .enumerate()
                        .filter_map(|(i, &yes)| yes.then_some(i))
                        .collect();
                    let mut cfg = anim_core::SpringChainConfig::default();
                    cfg.gravity_scale = scale;
                    cfg.stiffness /= scale;
                    bake_spring_chains_to_layer(
                        sk,
                        &mut work,
                        &bones,
                        &cfg,
                        &self.physics_ui.colliders,
                        &self.physics_ui.range,
                    )
                } else {
                    let cfg = HumanizeConfig {
                        life_strength: scale,
                        overlap_frames: 0.5 * scale,
                        detwin_frames: 2. * scale,
                        ..Default::default()
                    };
                    bake_humanize_to_layer(sk, &mut work, &cfg)
                };
                match result {
                    Ok((i, _)) => {
                        work.layers[i].name = name.into();
                        work.layers[i].clip.name = format!("simple-{v}");
                        work.active_layer = active;
                    }
                    Err(e) => {
                        self.status_msg = e;
                        return;
                    }
                }
            }
        } else if let Some(v) = weight {
            if let Some(i) = work.layers.iter().position(|l| l.name == "일반 무게감") {
                work.remove_layer(i);
            }
            if v != 0 {
                let active = work.active_layer;
                let cfg = StyleTransferConfig {
                    heavy: if v > 0 { 0.7 } else { 0. },
                    agile: if v < 0 { 0.7 } else { 0. },
                    ..Default::default()
                };
                // The expert tool replaces layers named StyleTransfer. Keep those user layers.
                let existing: Vec<_> = work.layers.iter_mut().enumerate().filter_map(|(i,l)| {
                    (l.name == "StyleTransfer").then(|| (i, std::mem::take(&mut l.name)))
                }).collect();
                let made = apply_style_transfer_layer(sk, &mut work, &cfg, KEY_EPS);
                for (i,name) in existing { work.layers[i].name = name; }
                if let Some(l) = work.layers.last_mut().filter(|_| made > 0) { l.name = "일반 무게감".into(); }
                work.active_layer = active;
            }
        } else if looping {
            make_seamless_loop(&mut work, 0.15);
        } else if reduce {
            reduce_keys(work.active_clip_mut(), &[], 0.001, 0.5);
        }
        if let Some(i) = st.auto_fix_layer_index() {
            work.layers.push(st.layers[i].clone());
        }
        if target.is_none() {
            work.active_layer = None;
        }
        if work != *st {
            self.record_history(label);
            self.stacks[idx] = work;
            self.sync_working_pose();
        }
    }

    fn simple_review(&mut self, ui: &mut egui::Ui, idx: usize) {
        self.motion_review_panel(ui);
        self.manifold_panel(ui);
        self.notify_panel(ui);
        self.production_panel(ui);
        if self.shown(Feature::SlashReview) {
            egui::CollapsingHeader::new(t("검격 검사", "Check slash")).show(ui, |ui| {
                self.draw_slash_target(ui);
                self.draw_slash_review(ui, self.model.is_some());
            }).header_response.on_hover_text(t("검이 목표에 닿는 방향과 속도를 확인하고 완성 여부를 판정합니다.", "Check contact direction and speed before finalizing a slash."));
        }
        use simple::button;
        if button(
            ui,
            t("문제 찾기", "Find issues"),
            t(
                "동작을 바꾸지 않고 바닥, 발, 몸의 겹침과 관절 움직임을 확인합니다.",
                "Preview fixes and check joint motion.",
            ),
        ) {
            let c = self.simple.clips.entry(idx).or_default();
            c.findings = None;
            c.inspection = None;
            c.inspect_pending = true;
        }
        let c = self.simple.clips.entry(idx).or_default();
        if c.inspection.is_some() && c.findings.is_none() {
            ui.weak(t(
                "관절 구조를 확인할 수 없어 관절 검사를 건너뛰었습니다.",
                "Joint check skipped because the skeleton could not be mapped.",
            ));
        }
        if let Some(n) = c.findings {
            ui.label(format!("{} {n}", t("관절·동작 주의", "Joint and motion warnings")));
        }
        let mut cfg = self.stacks[idx].auto_fix.clone();
        let mut apply = false;
        if let Some(rep) = &c.inspection {
            simple::report(ui, rep);
            ui.label(t("하나씩 고치기", "Fix individually"));
            for (count, label, slot) in [
                (rep.flips_fixed, t("회전 튐", "Flips"), 0),
                (rep.floor_frames_fixed, t("바닥 뚫림", "Floor"), 1),
                (rep.foot_plants_fixed, t("발 미끄러짐", "Foot slide"), 2),
                (rep.self_collision_frames_fixed, t("몸 뚫림", "Overlap"), 3),
            ] {
                if count > 0 && button(ui, label, t("이 항목을 보정에 추가합니다.", "Include this correction."))
                {
                    if !cfg.enabled {
                        cfg.fix_flips = false;
                        cfg.fix_floor = false;
                        cfg.fix_foot_slide = false;
                        cfg.fix_self_collision = false;
                    }
                    match slot {
                        0 => cfg.fix_flips = true,
                        1 => cfg.fix_floor = true,
                        2 => cfg.fix_foot_slide = true,
                        _ => cfg.fix_self_collision = true,
                    }
                    apply = true;
                }
            }
        }
        if button(
            ui,
            t("모두 고치기", "Fix all"),
            t(
                "회전, 바닥, 발과 몸 겹침을 모두 보정합니다. 관절 경고는 직접 확인하세요.",
                "Fix turns, floor, feet and overlap. Review joint warnings manually.",
            ),
        ) {
            cfg = anim_core::AutoFixConfig { fix_self_collision: true, ..Default::default() };
            apply = true;
        }
        if apply {
            cfg.enabled = true;
            self.set_fixes(idx, cfg);
        }
        ui.separator();
        ui.horizontal_wrapped(|ui| self.simple_export(ui));
    }

    fn set_fixes(&mut self, idx: usize, mut cfg: anim_core::AutoFixConfig) {
        cfg.floor_y = self.floor_y;
        cfg.expert_enabled = false;
        if self.stacks[idx].auto_fix == cfg {
            if cfg.enabled {
                let c = self.simple.clips.entry(idx).or_default();
                c.check_only = false;
                c.task = None;
                c.due = Some(Instant::now());
            }
            return;
        }
        self.record_history(t("자동 보정 설정", "Auto fix settings"));
        self.simple.manual = true;
        if !cfg.enabled || (self.stacks[idx].auto_fix.fix_self_collision && !cfg.fix_self_collision) {
            simple::replace_fix(&mut self.stacks[idx], None);
        }
        self.stacks[idx].auto_fix = cfg;
        self.sync_working_pose();
    }
    fn mute_drag(&mut self) {
        if let Some(i) = self
            .active_stack
            .filter(|&i| self.stacks.get(i).is_some_and(|s| s.auto_fix.enabled))
        {
            self.stacks[i].set_auto_fix_muted(true);
            self.simple.muted = Some(i);
            self.simple.invalidate();
            self.sync_working_pose();
        }
    }
    fn tick_fixes(&mut self, ctx: &egui::Context) {
        let dragging =
            self.gizmo_drag_snapshot.is_some() || self.timeline_key_action.is_some() || self.arc_base.is_some();
        if dragging {
            if self.simple.muted.is_none() {
                self.mute_drag();
            }
            return;
        }
        let now = Instant::now();
        let delay = Duration::from_millis(500);
        if let Some(i) = self.simple.muted.take() {
            if let Some(st) = self.stacks.get_mut(i) {
                if st.auto_fix.enabled {
                    if self.simple.edit == Some(i) {
                        // The snapshot already has the previous corrections for Undo. Until the
                        // new result arrives the user's edit must stay visible, also on export.
                        simple::replace_fix(st, None);
                    } else {
                        st.set_auto_fix_muted(false);
                    }
                }
            }
            self.sync_working_pose();
        }
        let rev = self.history.revision();
        if self.simple.revision != rev {
            self.simple.invalidate();
            self.simple.revision = rev;
        }
        let basic = self.basic();
        if self.edit_run.is_some() && ctx.input(|i| i.pointer.any_down()) {
            if let Some(c) = self.active_stack.and_then(|i| self.simple.clips.get_mut(&i)) {
                if c.due.is_some() || c.task.is_some() {
                    c.task = None;
                    c.due = Some(now + delay);
                }
            }
        }
        if let Some(i) = self.simple.edit.take().filter(|&i| i < self.stacks.len()) {
            let c = self.simple.clips.entry(i).or_default();
            let st = &mut self.stacks[i];
            let had_fix = st.auto_fix_layer_index().is_some();
            c.after_edit(st, basic, std::mem::take(&mut self.simple.manual), self.floor_y, now + delay);
            let removed = had_fix && st.auto_fix_layer_index().is_none();
            if let Some(li) = st.auto_fix_layer_index() {
                if st.active_layer == Some(li) {
                    st.active_layer = None;
                }
                if li + 1 < st.layers.len() {
                    let layer = st.layers[li].clone();
                    simple::replace_fix(st, Some(layer));
                }
            }
            c.check_only = false;
            c.last_auto_fix_report = None;
            if c.inspection.is_some() && !c.opted_out {
                c.inspect_pending = true;
            }
            if removed && self.active_stack == Some(i) {
                self.sync_working_pose();
            }
        }
        let Some(model) = &self.model else {
            return;
        };
        let generation = self.simple.generation;
        let weapon = self.held_weapon().map(|(bone, tip, butt)| {
            let spec = self.attached_props.iter().find(|p| p.visible && p.socket_bone == bone)
                .and_then(anim_core::motion_ops::blade_edge_spec);
            anim_core::compose::Weapon {
                bone, tip, butt, edge: spec.map(|s| s.0), double_edged: spec.is_some_and(|s| s.1),
            }
        });
        let mut sync = false;
        for (&i, c) in &mut self.simple.clips {
            let Some(st) = self.stacks.get_mut(i) else {
                continue;
            };
            // Undo, reopening a project and queued results all pass through this gate.
            if st.layers.iter().any(|l| l.enabled_before_isolation.is_some())
                || st.constraints.iter().any(|c| c.enabled_before_isolation.is_some()) {
                // Keep a queued correction from covering the isolated preview.
                continue;
            }
            if !basic && !st.auto_fix.expert_enabled {
                c.task = None;
                c.due = None;
                c.inspect_pending = false;
                continue;
            }
            if let Some(rx) = &c.task {
                match rx.try_recv() {
                    Ok((g, layer, report, findings)) => {
                        if g == generation {
                            if c.check_only {
                                c.inspection = Some(report);
                                c.findings = findings;
                            } else if st.auto_fix.enabled {
                                simple::replace_fix(st, layer);
                                c.last_auto_fix_report = Some(report);
                                sync |= self.active_stack == Some(i);
                            }
                        }
                        c.task = None;
                        ctx.request_repaint();
                    }
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        c.task = None;
                    }
                    Err(_) => continue,
                }
            }
            if let Some(due) = c.due {
                if now < due {
                    ctx.request_repaint_after(due - now);
                    continue;
                }
                c.due = None;
                if !c.check_only && !st.auto_fix.enabled {
                    continue;
                }
            } else if std::mem::take(&mut c.inspect_pending) {
                c.check_only = true;
            } else {
                continue;
            }
            let mut copy = st.clone();
            if c.check_only {
                copy.auto_fix = anim_core::AutoFixConfig {
                    enabled: true,
                    fix_self_collision: true,
                    floor_y: self.floor_y,
                    ..Default::default()
                };
            }
            let sk = model.skeleton.clone();
            let hulls = self.bone_hulls.clone();
            let colliders = self.physics_ui.colliders.clone();
            let (tx, rx) = std::sync::mpsc::channel();
            c.task = Some(rx);
            let wake = ctx.clone();
            let inspect = c.check_only;
            let weapon = weapon.clone();
            // The user's joint limits belong to the thread they were set on.
            let limits = (anim_core::joint_limit_overrides(), anim_core::anatomical_limit_overrides());
            std::thread::spawn(move || {
                anim_core::set_joint_limit_overrides(limits.0);
                anim_core::set_anatomical_limit_overrides(limits.1);
                let findings = if inspect {
                    let (times, poses) = anim_core::sample_stack(&sk, &copy, None);
                    anim_core::check_body(&sk, &times, &poses, &Default::default(), weapon)
                        .ok()
                        .map(|r| r.counts.values().sum())
                } else {
                    None
                };
                let report = anim_core::refresh_auto_fix(&sk, &mut copy, Some(&hulls), &colliders);
                let layer = copy.auto_fix_layer_index().map(|li| copy.layers.remove(li));
                let _ = tx.send((generation, layer, report, findings));
                wake.request_repaint();
            });
        }
        if sync {
            self.sync_working_pose();
            ctx.request_repaint();
        }
    }

    fn selected_quality_bones(&self, skel: &anim_core::Skeleton) -> Vec<usize> {
        if !self.motion_quality_ui.use_selected_bones || self.render_opts.selected_bones.is_empty() {
            return Vec::new();
        }
        let mut out = self.render_opts.selected_bones.clone();
        if self.symmetry {
            for &b in &self.render_opts.selected_bones {
                if let Some(m) = find_mirror_bone(skel, b) {
                    if !out.contains(&m) {
                        out.push(m);
                    }
                }
            }
        }
        out.sort_unstable();
        out.dedup();
        out
    }

    fn quality_params_for_op(&self, skel: &anim_core::Skeleton, op: anim_core::motion_quality::QualityOp) -> serde_json::Value {
        use anim_core::motion_quality::QualityOp;
        let q = &self.motion_quality_ui;
        let limits = self.kinematics.apply_limits;
        let sel_bones = self.selected_quality_bones(skel);
        let has_work = self.use_work_range;
        let (work_s, work_e) = (self.work_start, self.work_end);
        match op {
            QualityOp::Transition => {
                let mut v = serde_json::json!({
                    "boundary_s": q.transition.boundary_s,
                    "decay_s": q.transition.decay_s,
                    "bones": sel_bones,
                    "include_root": q.transition.include_root,
                    "velocity_match": q.transition.velocity_match,
                    "no_overshoot": q.transition.no_overshoot,
                    "preserve_contacts": q.transition.preserve_contacts,
                    "floor_y": q.transition.floor_y,
                    "apply_limits": limits,
                });
                if q.transition_use_protected {
                    v["protected_ranges_s"] = serde_json::json!([[q.transition_prot_start_s, q.transition_prot_end_s]]);
                }
                v
            }
            QualityOp::Stride => {
                let mut v = serde_json::json!({
                    "stride_ratio": q.stride.stride_ratio,
                    "blend_s": q.stride.blend_s,
                    "in_place": q.stride.in_place,
                    "floor_y": q.stride.contact.floor_y,
                    "virtual_ground_vel_mps": q.stride.contact.virtual_ground_vel_mps,
                    "enter_height_m": q.stride.contact.enter_height_m,
                    "exit_height_m": q.stride.contact.exit_height_m,
                    "enter_speed_mps": q.stride.contact.enter_speed_mps,
                    "exit_speed_mps": q.stride.contact.exit_speed_mps,
                    "min_stance_s": q.stride.contact.min_stance_s,
                    "apply_limits": limits,
                });
                if q.stride_use_manual_contact {
                    if let Some(foot_b) = q.stride_manual_foot {
                        let s = q.stride_manual_start_s;
                        let e = q.stride_manual_end_s;
                        let mut c = serde_json::json!({
                            "bone_index": foot_b,
                            "start_time": s,
                            "end_time": e,
                        });
                        if let Some(pb) = q.stride_manual_pivot {
                            c["pivot_bone"] = serde_json::json!(pb);
                        }
                        v["manual_contacts"] = serde_json::json!([c]);
                    }
                }
                v
            }
            QualityOp::Grip => {
                let default_prop = anim_core::motion_ops::pick_weapon(
                    skel,
                    self.attached_props.iter().map(|p| (p.socket_bone, p.visible)),
                )
                .unwrap_or(0);
                let mut v = serde_json::json!({
                    "prop_index": q.grip.prop_index.unwrap_or(default_prop),
                    "enable_inertia": q.grip.enable_inertia,
                    "mass_kg": q.grip.inertia.mass_kg,
                    "weapon_length_m": q.grip.inertia.weapon_length_m,
                    "stiffness": q.grip.inertia.stiffness,
                    "damping_ratio": q.grip.inertia.damping_ratio,
                    "max_lag_deg": q.grip.inertia.max_lag_deg,
                    "check_torso_collision": q.grip.check_torso_collision,
                    "apply_limits": limits,
                });
                if q.grip_override_primary_pt {
                    v["prop_primary_local"] = serde_json::json!(q.grip_prop_primary_xyz);
                }
                if q.grip_two_hand {
                    let wins: Vec<serde_json::Value> = q
                        .grip_windows_ui
                        .iter()
                        .map(|w| {
                            let mut win = serde_json::json!({
                                "start_s": w.start_s,
                                "end_s": w.end_s,
                                "blend_s": w.blend_s,
                            });
                            if w.use_local_pts {
                                win["prop_local_start"] = serde_json::json!(w.start_xyz);
                                win["prop_local_end"] = serde_json::json!(w.end_xyz);
                            }
                            win
                        })
                        .collect();
                    if !wins.is_empty() {
                        v["grip_windows"] = serde_json::json!(wins);
                    }
                }
                v
            }
            QualityOp::MotionWarp => {
                let mut v = serde_json::json!({
                    "target_pos": q.motion_warp.target_pos,
                    "warp_translation": q.motion_warp.warp_translation,
                    "warp_y": q.motion_warp.warp_y,
                    "preserve_post_offset": q.motion_warp.preserve_post_offset,
                });
                if has_work {
                    v["start_s"] = serde_json::json!(work_s);
                    v["end_s"] = serde_json::json!(work_e);
                }
                if q.motion_warp_use_yaw {
                    v["target_yaw_deg"] = serde_json::json!(q.motion_warp_yaw_deg);
                }
                v
            }
            QualityOp::OrientationWarp => serde_json::json!({
                "yaw_deg": q.orientation.yaw_deg,
                "pelvis_weight": q.orientation.pelvis_weight,
                "spine_counter_weight": q.orientation.spine_counter_weight,
                "head_counter_weight": q.orientation.head_counter_weight,
                "lock_feet": q.orientation.lock_feet,
                "floor_y": q.orientation.floor_y,
                "apply_limits": limits,
            }),
            QualityOp::SlopeWarp => serde_json::json!({
                "slope_deg": q.slope.slope_deg,
                "slope_dir_deg": q.slope.slope_dir_deg,
                "pelvis_adapt": q.slope.pelvis_adapt,
                "ankle_align": q.slope.ankle_align,
                "floor_y": q.slope.floor_y,
                "apply_limits": limits,
            }),
            QualityOp::Leaning => serde_json::json!({
                "accel_lean_deg": q.leaning.accel_lean_deg,
                "turn_lean_deg": q.leaning.turn_lean_deg,
                "max_lean_deg": q.leaning.max_lean_deg,
                "smooth_s": q.leaning.smooth_s,
                "avoid_double_lean": q.leaning.avoid_double_lean,
                "apply_limits": limits,
            }),
            QualityOp::HitReaction => serde_json::json!({
                "hit_region": q.hit_reaction.hit_region,
                "direction_world": q.hit_reaction.direction_world,
                "hit_time_s": q.hit_reaction.hit_time_s,
                "strength": q.hit_reaction.strength,
                "rise_s": q.hit_reaction.rise_s,
                "recovery_s": q.hit_reaction.recovery_s,
                "cascade_delay_s": q.hit_reaction.cascade_delay_s,
                "shift_pelvis": q.hit_reaction.shift_pelvis,
                "apply_limits": limits,
            }),
            QualityOp::ActiveRagdoll => {
                let mut v = serde_json::json!({
                    "bones": sel_bones,
                    "stiffness": q.active_ragdoll.stiffness,
                    "damping_ratio": q.active_ragdoll.damping_ratio,
                    "muscle_strength": q.active_ragdoll.muscle_strength,
                    "gravity_scale": q.active_ragdoll.gravity_scale,
                    "impulse_world": q.active_ragdoll.impulse_world,
                    "blend_s": q.active_ragdoll.blend_s,
                    "apply_limits": limits,
                });
                if has_work {
                    v["start_s"] = serde_json::json!(work_s);
                    v["end_s"] = serde_json::json!(work_e);
                }
                v
            }
            QualityOp::LookAt => {
                let mut v = serde_json::json!({
                    "aim_yaw_deg": q.look_at.aim_yaw_deg,
                    "aim_pitch_deg": q.look_at.aim_pitch_deg,
                    "blend_s": q.look_at.blend_s,
                    "spine_weight": q.look_at.spine_weight,
                    "neck_weight": q.look_at.neck_weight,
                    "head_weight": q.look_at.head_weight,
                    "eye_weight": q.look_at.eye_weight,
                    "max_yaw_deg": q.look_at.max_yaw_deg,
                    "max_pitch_deg": q.look_at.max_pitch_deg,
                    "apply_limits": limits,
                });
                if q.look_at_use_world {
                    v["target_world"] = serde_json::json!(q.look_at_world_xyz);
                }
                if has_work {
                    v["start_s"] = serde_json::json!(work_s);
                    v["end_s"] = serde_json::json!(work_e);
                }
                v
            }
            QualityOp::MotionFilter => {
                let mut v = serde_json::json!({
                    "min_cutoff_hz": q.motion_filter.min_cutoff_hz,
                    "beta": q.motion_filter.beta,
                    "d_cutoff_hz": q.motion_filter.d_cutoff_hz,
                    "bones": sel_bones,
                    "filter_root": q.motion_filter.filter_root,
                    "filter_root_translation": q.motion_filter.filter_root_translation,
                    "zero_phase": q.motion_filter.zero_phase,
                    "apply_limits": limits,
                });
                if has_work {
                    v["start_s"] = serde_json::json!(work_s);
                    v["end_s"] = serde_json::json!(work_e);
                }
                v
            }
            QualityOp::Balance => serde_json::json!({
                "strength": q.balance.strength,
                "floor_y": q.balance.floor_y,
                "weapon_mass_kg": q.balance.weapon_mass_kg,
                "lock_feet": q.balance.lock_feet,
                "max_shift_m": q.balance.max_shift_m,
                "apply_limits": limits,
            }),
            QualityOp::Breathing => serde_json::json!({
                "breaths_per_min": q.breathing.breaths_per_min,
                "chest_deg": q.breathing.chest_deg,
                "shoulder_deg": q.breathing.shoulder_deg,
                "sway_m": q.breathing.sway_m,
                "phase_offset": q.breathing.phase_offset,
                "seamless_loop": q.breathing.seamless_loop,
                "lock_feet": q.breathing.lock_feet,
                "lock_hands": q.breathing.lock_hands,
                "apply_limits": limits,
            }),
        }
    }

    fn handle_motion_quality_ui_action(&mut self, action: MotionQualityUiAction) {
        self.drop_empty_step();
        use anim_core::motion_quality::{
            clear_quality_layers, compute_input_version, evaluate_clip_quality_with_project,
            execute_quality_from_json_in_clip, mute_quality_layers, QualityVersionInput,
        };
        let Some(idx) = self.active_stack.filter(|&i| i < self.stacks.len()) else {
            return;
        };
        let Some(model) = self.model.clone() else {
            return;
        };
        let jl = anim_core::joint_limit_overrides();
        let al = anim_core::anatomical_limit_overrides();

        match action {
            MotionQualityUiAction::CancelPreview => {
                self.motion_quality_ui.clear_preview();
                self.sync_working_pose();
                self.status_msg = t("미리보기를 취소했습니다.", "Preview cancelled.").into();
            }
            MotionQualityUiAction::ToggleAll(enabled) => {
                self.abandon_clip_edits(Some(idx));
                let before = self.stacks[idx].clone();
                if enabled {
                    let mut candidate = before.clone();
                    match anim_core::motion_quality::reactivate_managed_quality_layers(
                        &model.skeleton,
                        &mut candidate,
                        &self.attached_props,
                        &self.physics_ui.colliders,
                        self.kinematics.apply_limits,
                        Some(idx),
                        None,
                    ) {
                        Ok((total, toggled)) => {
                            if toggled > 0 {
                                self.stacks[idx] = candidate;
                                self.record_quality_clip(
                                    t("보정 레이어 전체 켜기", "Enable quality layers"),
                                    before,
                                );
                            }
                            self.sync_working_pose();
                            self.status_msg = if crate::lang::is_english() {
                                format!("Re-enabled {toggled} of {total} polish layers.")
                            } else {
                                format!("동작 품질 보정 레이어 {total}개 중 {toggled}개를 다시 켰습니다.")
                            };
                        }
                        Err(e) => {
                            self.status_msg = format!(
                                "{}: {}",
                                t("보정 레이어 켜기 차단", "Enable polish layers blocked"),
                                localize_quality_text(&e)
                            );
                        }
                    }
                } else {
                    let (total, toggled) = mute_quality_layers(&mut self.stacks[idx]);
                    if toggled > 0 {
                        self.record_quality_clip(
                            t("보정 레이어 전체 끄기", "Mute quality layers"),
                            before,
                        );
                    }
                    self.sync_working_pose();
                    self.status_msg = if crate::lang::is_english() {
                        format!("Muted {toggled} of {total} polish layers.")
                    } else {
                        format!("동작 품질 보정 레이어 {total}개 중 {toggled}개를 잠시 껐습니다.")
                    };
                }
            }
            MotionQualityUiAction::ClearAll => {
                self.abandon_clip_edits(Some(idx));
                let before = self.stacks[idx].clone();
                let removed = clear_quality_layers(&mut self.stacks[idx]);
                if removed > 0 {
                    self.record_quality_clip(t("보정 레이어 지우기", "Clear quality layers"), before);
                }
                self.sync_working_pose();
                self.status_msg = if crate::lang::is_english() {
                    format!("Removed {removed} polish layer(s).")
                } else {
                    format!("동작 품질 보정 레이어 {removed}개를 삭제했습니다.")
                };
            }
            MotionQualityUiAction::Preview(op) => {
                let params = self.quality_params_for_op(&model.skeleton, op);
                let version = compute_input_version(&QualityVersionInput {
                    room_name: &self.room_name,
                    clip_index: idx,
                    skeleton: &model.skeleton,
                    stack: &self.stacks[idx],
                    props: &self.attached_props,
                    colliders: &self.physics_ui.colliders,
                    ik_limits: self.kinematics.apply_limits,
                    joint_limits: &jl,
                    anatomical_joint_limits: &al,
                    operation: op.as_str(),
                    params: &params,
                });
                match execute_quality_from_json_in_clip(
                    &model.skeleton,
                    &self.stacks[idx],
                    &self.attached_props,
                    &self.physics_ui.colliders,
                    op,
                    &params,
                    self.kinematics.apply_limits,
                    Some(idx),
                ) {
                    Ok((preview_stack, report)) => {
                        let passed = report
                            .get("passed")
                            .and_then(serde_json::Value::as_bool)
                            .unwrap_or(true);
                        let summary = format_quality_report_summary(op, &report, true);
                        let warnings = collect_localized_warnings(&report);
                        self.motion_quality_ui.preview_stack = Some(preview_stack);
                        self.motion_quality_ui.preview_op = Some(op);
                        self.motion_quality_ui.preview_clip_index = Some(idx);
                        self.motion_quality_ui.preview_version = Some(version);
                        self.motion_quality_ui.preview_report = Some(report);
                        self.motion_quality_ui.preview_passed = passed;
                        self.motion_quality_ui.preview_summary = Some(summary.clone());
                        self.motion_quality_ui.preview_warnings = warnings;
                        self.sync_working_pose();
                        self.status_msg = summary;
                    }
                    Err(e) => {
                        self.motion_quality_ui.clear_preview();
                        self.status_msg = format!(
                            "{}: {}",
                            t("미리보기 실패", "Preview failed"),
                            localize_quality_text(&e)
                        );
                    }
                }
            }
            MotionQualityUiAction::Apply(op) => {
                let params = self.quality_params_for_op(&model.skeleton, op);
                let version = compute_input_version(&QualityVersionInput {
                    room_name: &self.room_name,
                    clip_index: idx,
                    skeleton: &model.skeleton,
                    stack: &self.stacks[idx],
                    props: &self.attached_props,
                    colliders: &self.physics_ui.colliders,
                    ik_limits: self.kinematics.apply_limits,
                    joint_limits: &jl,
                    anatomical_joint_limits: &al,
                    operation: op.as_str(),
                    params: &params,
                });

                let result = if self.motion_quality_ui.preview_stack.is_some() {
                    let matches = self.motion_quality_ui.preview_op == Some(op)
                        && self.motion_quality_ui.preview_clip_index == Some(idx)
                        && self.motion_quality_ui.preview_version.as_deref() == Some(version.as_str());
                    if !matches {
                        self.motion_quality_ui.clear_preview();
                        self.sync_working_pose();
                        let msg = t(
                            "미리보기 이후 클립·소품 또는 설정이 바뀌었습니다. 다시 미리보기한 뒤 적용하세요.",
                            "Clip, props, or settings changed after preview. Please preview again before applying.",
                        );
                        self.status_msg = msg.to_string();
                        return;
                    }
                    if !self.motion_quality_ui.preview_passed {
                        let msg = t(
                            "미리보기 품질 기준에 미달해 레이어 적용을 차단했습니다.",
                            "Apply blocked because preview failed quality checks.",
                        );
                        self.status_msg = msg.to_string();
                        return;
                    }
                    let st = self.motion_quality_ui.preview_stack.take().unwrap();
                    let rep = self
                        .motion_quality_ui
                        .preview_report
                        .take()
                        .unwrap_or(serde_json::Value::Null);
                    let summary = format_quality_report_summary(op, &rep, false);
                    let warns = collect_localized_warnings(&rep);
                    Ok((st, summary, warns))
                } else {
                    execute_quality_from_json_in_clip(
                        &model.skeleton,
                        &self.stacks[idx],
                        &self.attached_props,
                        &self.physics_ui.colliders,
                        op,
                        &params,
                        self.kinematics.apply_limits,
                        Some(idx),
                    )
                    .and_then(|(st, rep)| {
                        if rep.get("passed").and_then(serde_json::Value::as_bool) == Some(false) {
                            let reasons: Vec<String> = rep["failure_reasons"]
                                .as_array()
                                .into_iter()
                                .flatten()
                                .filter_map(serde_json::Value::as_str)
                                .map(localize_quality_text)
                                .collect();
                            return Err(if reasons.is_empty() {
                                t("품질 기준 미달로 적용을 차단했습니다.", "Apply blocked by quality checks.").to_string()
                            } else {
                                reasons.join(" / ")
                            });
                        }
                        let sum = format_quality_report_summary(op, &rep, false);
                        let warns = collect_localized_warnings(&rep);
                        Ok((st, sum, warns))
                    })
                };

                match result {
                    Ok((new_stack, summary, warnings)) => {
                        self.abandon_clip_edits(Some(idx));
                        if new_stack != self.stacks[idx] {
                            let before = self.stacks[idx].clone();
                            self.stacks[idx] = new_stack;
                            self.record_quality_clip(
                                if crate::lang::is_english() { op.label_en() } else { op.label_ko() },
                                before,
                            );
                        }
                        self.motion_quality_ui.clear_preview();
                        self.motion_quality_ui.preview_summary = Some(summary.clone());
                        self.motion_quality_ui.preview_warnings = warnings;
                        self.sync_working_pose();
                        self.status_msg = summary;
                    }
                    Err(e) => {
                        self.status_msg = format!(
                            "{}: {}",
                            t("보정 적용 실패", "Apply failed"),
                            localize_quality_text(&e)
                        );
                    }
                }
            }
            MotionQualityUiAction::EvaluateW00 => {
                let mut params = serde_json::json!({
                    "floor_y": self.floor_y,
                    "check_project_roundtrip": true,
                    "fbx_anim_only": self.motion_quality_ui.eval_fbx_anim_only,
                });
                if self.motion_quality_ui.eval_check_boundary {
                    params["boundary_s"] = serde_json::json!(self.motion_quality_ui.eval_boundary_s);
                }
                if self.motion_quality_ui.eval_fbx_mode != "none" {
                    params["fbx_roundtrip"] = serde_json::json!(self.motion_quality_ui.eval_fbx_mode);
                }
                let live_proj = anim_core::project::AnimProject {
                    version: anim_core::project::PROJECT_VERSION,
                    model_path: self
                        .model_path
                        .as_ref()
                        .map(|p| p.display().to_string())
                        .unwrap_or_default(),
                    active_stack: self.active_stack,
                    stacks: self.stacks.clone(),
                    pose_library: self.pose_library.clone(),
                    colliders: Some(self.physics_ui.colliders.clone()),
                    props: self.saved_props(),
                    source_project: None,
                    bone_edits: self.bone_edits.clone(),
                    joint_limits: jl,
                    anatomical_joint_limits: al,
                    main_joint_overrides: self.main_joint_overrides.clone(),
                    extra_fields: self.project_extra_fields.clone(),
                };
                match evaluate_clip_quality_with_project(
                    &model,
                    &self.stacks[idx],
                    &self.attached_props,
                    Some(&live_proj),
                    Some(idx),
                    &params,
                ) {
                    Ok(v) => {
                        let text = format_w00_eval_summary(&v);
                        self.motion_quality_ui.eval_summary = Some(text);
                        self.status_msg = t("W00 품질 측정을 완료했습니다.", "W00 quality measurement finished.").into();
                    }
                    Err(e) => {
                        let msg = localize_quality_text(&e);
                        self.motion_quality_ui.eval_summary = Some(format!("{}: {msg}", t("측정 오류", "Measurement error")));
                        self.status_msg = format!("{}: {msg}", t("W00 측정 실패", "W00 measurement failed"));
                    }
                }
            }
        }
    }
}

fn has_hangul(s: &str) -> bool {
    s.chars().any(|c| ('\u{AC00}'..='\u{D7A3}').contains(&c) || ('\u{3131}'..='\u{318E}').contains(&c))
}

fn localize_quality_text(raw: &str) -> String {
    localize_quality_text_for(raw, crate::lang::is_english())
}

fn localize_quality_text_for(raw: &str, en: bool) -> String {
    if !en || !has_hangul(raw) {
        return raw.to_string();
    }
    if raw.contains("가상 지면 속도") {
        return "Virtual ground velocity required for in-place clip".to_string();
    }
    if raw.contains("발 본") {
        return "No foot bones detected on skeleton".to_string();
    }
    if raw.contains("접지 구간이 검출되지") {
        return "No stance contact windows detected (airborne or above thresholds)".to_string();
    }
    if raw.contains("주손 파지 접점을 확정할 수 없어") || raw.contains("주손 접점") {
        return "Primary grip point is unresolved (specify primary_hand_local / prop_primary_local)".to_string();
    }
    if raw.contains("한손 무기") {
        return "One-handed weapon (secondary hand unspecified)".to_string();
    }
    if raw.contains("보조 손이 무기 손잡이에 닿지 않는") {
        return "Secondary hand cannot reach the weapon handle on one or more frames".to_string();
    }
    if raw.contains("주손 파지 오차") {
        return "Primary hand grip error exceeded threshold (p95 5mm / max 10mm)".to_string();
    }
    if raw.contains("보조 손 파지 오차") || raw.contains("보조 손 파지 이탈") {
        return "Secondary hand grip error exceeded threshold (p95 5mm / max 10mm)".to_string();
    }
    if raw.contains("무기 최고 속도") {
        return "Peak weapon tip velocity dropped below 95% of original".to_string();
    }
    if raw.contains("무기 날 방향") {
        return "Weapon blade edge orientation flipped".to_string();
    }
    if raw.contains("몸통 충돌") {
        return "New torso collision(s) detected after polish".to_string();
    }
    if raw.contains("타격 첫 접촉") || raw.contains("타격 최고속도") {
        return "Hit first-contact timing shifted beyond 0.25 frames".to_string();
    }
    if raw.contains("발 밀림") {
        return "Foot slide p95 exceeded threshold (10mm)".to_string();
    }
    if raw.contains("바닥 관통") {
        return "Foot floor penetration exceeded threshold (5mm)".to_string();
    }
    if raw.contains("밀림이 늘어난") {
        return "One or more foot contact segments worsened in slide".to_string();
    }
    if raw.contains("잠금 본") {
        return "Locked bone moved during polish or downstream replay".to_string();
    }
    if raw.contains("보호 구간") {
        return "Protected range pose changed or clipped decay window".to_string();
    }
    if raw.contains("감쇠 종료 잔차") {
        return "End-of-decay residual exceeded 0.1 deg".to_string();
    }
    if raw.contains("다리 도달 한계") {
        return "Requested stride ratio exceeded leg reach and was clamped".to_string();
    }
    if raw.contains("루트/골반 본") {
        return "Root/pelvis bones excluded per settings".to_string();
    }
    if raw.contains("부착된 무기/소품이 없습니다") {
        return "No attached weapon or prop found".to_string();
    }
    "Quality check diagnostic reported (switch to Korean or inspect JSON for full details)".to_string()
}

fn localize_stride_skip_for(code: Option<&str>, raw: &str, en: bool) -> String {
    if !en {
        return raw.to_string();
    }
    match code {
        Some("missing_virtual_ground_vel") => "virtual ground velocity not set for in-place clip".to_string(),
        Some("no_feet") => "no foot bones detected".to_string(),
        Some("no_contacts") => "no ground contacts detected".to_string(),
        _ => localize_quality_text_for(raw, en),
    }
}

fn collect_localized_warnings(report: &serde_json::Value) -> Vec<String> {
    collect_localized_warnings_for(report, crate::lang::is_english())
}

fn collect_localized_warnings_for(report: &serde_json::Value, en: bool) -> Vec<String> {
    report["warnings"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(serde_json::Value::as_str)
        .map(|s| localize_quality_text_for(s, en))
        .collect()
}

fn fmt_opt_f64(v: Option<f64>, prec: usize, unit: &str) -> String {
    match v {
        Some(n) => format!("{n:.prec$}{unit}"),
        None => "N/A".to_string(),
    }
}

fn format_quality_report_summary(
    op: anim_core::motion_quality::QualityOp,
    r: &serde_json::Value,
    preview: bool,
) -> String {
    format_quality_report_summary_for(op, r, preview, crate::lang::is_english())
}

fn format_quality_report_summary_for(
    op: anim_core::motion_quality::QualityOp,
    r: &serde_json::Value,
    preview: bool,
    en: bool,
) -> String {
    use anim_core::motion_quality::QualityOp;
    let tag = if preview {
        if en { "[Preview]" } else { "[미리보기]" }
    } else if en {
        "[Applied]"
    } else {
        "[적용됨]"
    };
    let blocked = if r.get("passed").and_then(serde_json::Value::as_bool) == Some(false) {
        if en { " [BLOCKED]" } else { " [적용 차단]" }
    } else {
        ""
    };
    let bones_n = r["changed_bones"].as_array().map_or(0, Vec::len);
    match op {
        QualityOp::Transition => {
            let b = r["before"][0]["p95"].as_f64();
            let a = r["after"][0]["p95"].as_f64();
            let res = r["end_residual_max_deg"].as_f64();
            match (b, a) {
                (Some(bv), Some(av)) if en => format!("{tag}{blocked} Inertialization · vel diff {bv:.1} -> {av:.1}°/s · end err {} · {bones_n} bones", fmt_opt_f64(res, 3, "°")),
                (Some(bv), Some(av)) => format!("{tag}{blocked} 전환 관성 · 각속도 차이 {bv:.1} → {av:.1}°/s · 끝 오차 {} · 변경 본 {bones_n}개", fmt_opt_f64(res, 3, "°")),
                _ if en => format!("{tag}{blocked} Inertialization · {bones_n} bones"),
                _ => format!("{tag}{blocked} 전환 관성 · 변경 본 {bones_n}개"),
            }
        }
        QualityOp::Stride => {
            if let Some(skip) = r["skipped_reason"].as_str() {
                let localized = localize_stride_skip_for(r["skipped_code"].as_str(), skip, en);
                return if en {
                    format!("{tag} Stride skipped: {localized}")
                } else {
                    format!("{tag} 보폭 보정 건너뜀: {localized}")
                };
            }
            let req = fmt_opt_f64(r["requested_ratio"].as_f64(), 2, "x");
            let eff = fmt_opt_f64(r["effective_ratio"].as_f64(), 2, "x");
            let bs = fmt_opt_f64(r["before"]["slide_mm"]["p95"].as_f64(), 1, "mm");
            let as_ = fmt_opt_f64(r["after"]["slide_mm"]["p95"].as_f64(), 1, "mm");
            let pen = fmt_opt_f64(r["after"]["floor_penetration_mm"]["max"].as_f64(), 1, "mm");
            if en {
                format!("{tag}{blocked} Stride {req} (eff {eff}) · slide {bs} -> {as_} · floor pen {pen}")
            } else {
                format!("{tag}{blocked} 보폭 {req}(적용 {eff}) · 발 밀림 {bs} → {as_} · 바닥 관통 {pen}")
            }
        }
        QualityOp::Grip => {
            let sec = r["secondary_grip_after"]["p95"].as_f64();
            let spd = fmt_opt_f64(r["peak_speed_ratio"].as_f64().map(|x| x * 100.0), 1, "%");
            match sec {
                Some(e) if en => format!("{tag}{blocked} Weapon Grip · off-hand p95 {e:.2}mm · peak speed {spd}"),
                Some(e) => format!("{tag}{blocked} 무기 관성·파지 · 보조 손 오차 p95 {e:.2}mm · 최고 속도 유지 {spd}"),
                None if en => format!("{tag}{blocked} 1H Weapon Inertia · peak speed {spd} · {bones_n} bones"),
                None => format!("{tag}{blocked} 한손 무기 관성 · 최고 속도 유지 {spd} · 변경 본 {bones_n}개"),
            }
        }
        QualityOp::MotionWarp => {
            let err = fmt_opt_f64(r["arrival_error_mm"].as_f64(), 2, "mm");
            if en {
                format!("{tag}{blocked} Motion Warp · arrival err {err} · {bones_n} bones")
            } else {
                format!("{tag}{blocked} 모션 워핑 · 도착 오차 {err} · 변경 본 {bones_n}개")
            }
        }
        QualityOp::OrientationWarp => {
            let yaw = fmt_opt_f64(r["yaw_deg"].as_f64(), 1, "°");
            if en {
                format!("{tag}{blocked} Orientation Warp {yaw} · {bones_n} bones")
            } else {
                format!("{tag}{blocked} 이동 방향 하체 회전 {yaw} · 변경 본 {bones_n}개")
            }
        }
        QualityOp::SlopeWarp => {
            let deg = fmt_opt_f64(r["slope_deg"].as_f64(), 1, "°");
            let shift = fmt_opt_f64(r["max_pelvis_shift_mm"].as_f64(), 1, "mm");
            if en {
                format!("{tag}{blocked} Slope Warp {deg} · pelvis shift max {shift} · {bones_n} bones")
            } else {
                format!("{tag}{blocked} 경사 {deg} 맞춤 · 골반 이동 최대 {shift} · 변경 본 {bones_n}개")
            }
        }
        QualityOp::Leaning => {
            let p = fmt_opt_f64(r["peak_pitch_deg"].as_f64(), 1, "°");
            let b = fmt_opt_f64(r["peak_bank_deg"].as_f64(), 1, "°");
            if en {
                format!("{tag}{blocked} Leaning · peak pitch {p} / bank {b} · {bones_n} bones")
            } else {
                format!("{tag}{blocked} 몸 기울기 · 최대 앞뒤 {p} / 좌우 {b} · 변경 본 {bones_n}개")
            }
        }
        QualityOp::HitReaction => {
            let peak = fmt_opt_f64(r["peak_recoil_deg"].as_f64(), 1, "°");
            let bone = r["hit_bone"].as_str().unwrap_or("?");
            if en {
                format!("{tag}{blocked} Hit Reaction ({bone}) · peak recoil {peak} · {bones_n} bones")
            } else {
                format!("{tag}{blocked} 피격 반동({bone}) · 최대 반동 {peak} · 변경 본 {bones_n}개")
            }
        }
        QualityOp::ActiveRagdoll => {
            let dev = fmt_opt_f64(r["max_deviation_deg"].as_f64(), 1, "°");
            if en {
                format!("{tag}{blocked} Active Ragdoll · max deviation {dev} · {bones_n} bones")
            } else {
                format!("{tag}{blocked} 액티브 래그돌 · 최대 편차 {dev} · 변경 본 {bones_n}개")
            }
        }
        QualityOp::LookAt => {
            let y = fmt_opt_f64(r["max_yaw_applied_deg"].as_f64(), 1, "°");
            let p = fmt_opt_f64(r["max_pitch_applied_deg"].as_f64(), 1, "°");
            if en {
                format!("{tag}{blocked} Look At · yaw {y} / pitch {p} · {bones_n} bones")
            } else {
                format!("{tag}{blocked} 시선/조준 · 적용 좌우 {y} / 상하 {p} · 변경 본 {bones_n}개")
            }
        }
        QualityOp::MotionFilter => {
            let jb = fmt_opt_f64(r["jitter_before_deg_s2"].as_f64(), 0, "");
            let ja = fmt_opt_f64(r["jitter_after_deg_s2"].as_f64(), 0, "°/s²");
            let pk = fmt_opt_f64(r["peak_speed_retention_pct"].as_f64(), 1, "%");
            if en {
                format!("{tag}{blocked} Motion Filter · jitter {jb} -> {ja} · peak speed {pk}")
            } else {
                format!("{tag}{blocked} 떨림 제거 · 떨림 {jb} → {ja} · 최고 속도 유지 {pk}")
            }
        }
        QualityOp::Balance => {
            let b = fmt_opt_f64(r["before"]["max"].as_f64(), 1, "mm");
            let a = fmt_opt_f64(r["after"]["max"].as_f64(), 1, "mm");
            if en {
                format!("{tag}{blocked} Balance · CoM excursion max {b} -> {a} · {bones_n} bones")
            } else {
                format!("{tag}{blocked} 균형 보정 · CoM 이탈 최대 {b} → {a} · 변경 본 {bones_n}개")
            }
        }
        QualityOp::Breathing => {
            let cyc = fmt_opt_f64(r["effective_cycles"].as_f64(), 0, "");
            let seam = fmt_opt_f64(r["loop_seam_deg"].as_f64(), 3, "°");
            if en {
                format!("{tag}{blocked} Breathing · {cyc} cycles · seam err {seam} · {bones_n} bones")
            } else {
                format!("{tag}{blocked} 독립 호흡 · {cyc}주기 · 루프 이음 오차 {seam} · 변경 본 {bones_n}개")
            }
        }
    }
}

fn format_w00_eval_summary(v: &serde_json::Value) -> String {
    format_w00_eval_summary_for(v, crate::lang::is_english())
}

fn format_w00_eval_summary_for(v: &serde_json::Value, en: bool) -> String {
    let mut lines = Vec::new();
    let clip = v["clip"].as_str().unwrap_or("?");
    let fps = v["fps"].as_f64().unwrap_or(60.0);
    let dur = v["duration_s"].as_f64().unwrap_or(0.0);
    lines.push(if en {
        format!("Clip: {clip} ({fps:.0}fps, {dur:.2}s)")
    } else {
        format!("클립: {clip} ({fps:.0}fps, {dur:.2}s)")
    });
    if let Some(p95) = v["transition"]["p95"].as_f64() {
        let mx = fmt_opt_f64(v["transition"]["max"].as_f64(), 1, "°/s");
        lines.push(if en {
            format!("Transition ang-vel diff: p95 {p95:.1}°/s, max {mx}")
        } else {
            format!("전환 각속도 차이: p95 {p95:.1}°/s, max {mx}")
        });
    } else if let Some(why) = v["transition"]["skipped_reason"].as_str() {
        let loc = localize_quality_text_for(why, en);
        lines.push(if en {
            format!("Transition: N/A ({loc})")
        } else {
            format!("전환 각속도 차이: N/A ({loc})")
        });
    }
    if let Some(slide) = v["foot"]["slide_mm"]["p95"].as_f64() {
        let pen = fmt_opt_f64(v["foot"]["floor_penetration_mm"]["max"].as_f64(), 1, "mm");
        lines.push(if en {
            format!("Foot slide: p95 {slide:.1}mm · floor pen max {pen}")
        } else {
            format!("발 밀림: p95 {slide:.1}mm · 바닥 관통 max {pen}")
        });
    } else if let Some(why) = v["foot"]["slide_mm"]["skipped_reason"].as_str() {
        let loc = localize_quality_text_for(why, en);
        lines.push(if en {
            format!("Foot slide: N/A ({loc})")
        } else {
            format!("발 밀림: N/A ({loc})")
        });
    }
    if let Some(com) = v["balance"]["max"].as_f64() {
        lines.push(if en {
            format!("CoM support excursion: max {com:.1}mm")
        } else {
            format!("무게중심 지지 이탈: max {com:.1}mm")
        });
    } else if let Some(why) = v["balance"]["skipped_reason"].as_str() {
        let loc = localize_quality_text_for(why, en);
        lines.push(if en {
            format!("CoM balance: N/A ({loc})")
        } else {
            format!("무게중심 지지 이탈: N/A ({loc})")
        });
    }
    if let Some(g) = v["grip"]["p95"].as_f64() {
        lines.push(if en {
            format!("Primary grip err: p95 {g:.2}mm")
        } else {
            format!("주손 파지 오차: p95 {g:.2}mm")
        });
    } else if let Some(why) = v["grip"]["skipped_reason"].as_str() {
        let loc = localize_quality_text_for(why, en);
        lines.push(if en {
            format!("Primary grip: N/A ({loc})")
        } else {
            format!("주손 파지 오차: N/A ({loc})")
        });
    }
    if let Some(g2) = v["grip_secondary"]["p95"].as_f64() {
        lines.push(if en {
            format!("Secondary grip err: p95 {g2:.2}mm")
        } else {
            format!("보조 손 파지 오차: p95 {g2:.2}mm")
        });
    }
    if let Some(pr) = v["project_roundtrip"]["frame_pos_mm"]["max"].as_f64() {
        let rr = fmt_opt_f64(v["project_roundtrip"]["frame_rot_deg"]["max"].as_f64(), 4, "°");
        lines.push(if en {
            format!("Project JSON round-trip: pos {pr:.4}mm, rot {rr}")
        } else {
            format!("프로젝트 JSON 왕복 오차: 위치 {pr:.4}mm, 회전 {rr}")
        });
    }
    let fmt_fbx = |label: &str, obj: &serde_json::Value| -> Option<String> {
        let pos = obj["frame_pos_mm"]["max"].as_f64()?;
        let rot = fmt_opt_f64(obj["frame_rot_deg"]["max"].as_f64(), 3, "°");
        let sub = fmt_opt_f64(obj["subframe_pos_mm"]["max"].as_f64(), 3, "mm");
        let ok = obj["hierarchy_preserved"].as_bool().unwrap_or(false);
        let sec = obj["grip_after_reimport"]["secondary"]["max"].as_f64();
        let grip_tail = match sec {
            Some(m) if en => format!(", off-hand max {m:.2}mm"),
            Some(m) => format!(", 재수입 보조손 최대 {m:.2}mm"),
            None => String::new(),
        };
        Some(if en {
            format!("FBX({label}): hierarchy={ok}, pos {pos:.3}mm, rot {rot}, sub {sub}{grip_tail}")
        } else {
            format!("FBX({label}): 뼈대보존={ok}, 위치 {pos:.3}mm, 회전 {rot}, 1/4F {sub}{grip_tail}")
        })
    };
    if let Some(s) = fmt_fbx("FBX", &v["fbx_roundtrip"]) {
        lines.push(s);
    } else {
        if let Some(s) = fmt_fbx("unreal", &v["fbx_roundtrip"]["unreal"]) {
            lines.push(s);
        }
        if let Some(s) = fmt_fbx("unity", &v["fbx_roundtrip"]["unity"]) {
            lines.push(s);
        }
    }
    lines.join("\n")
}

fn prepare_export(model: &Model, mut stacks: Vec<LayerStack>, twist: bool, volume: bool) -> (Vec<LayerStack>, bool, String) {
    if volume {
        let orig = stacks.clone();
        let counts = anim_core::twist::bake_fbx_volumes(model, &mut stacks);
        let changed = counts.iter().filter(|&&n| n > 0).count();
        let twisted = stacks != orig;
        let label = t("두께 보정 클립", "Volume-corrected clips");
        (stacks, twisted, format!(" · {label} {changed}/{}", counts.len()))
    } else {
        let (shown, twisted) = as_shown(model, &stacks, twist);
        (shown, twisted, String::new())
    }
}

/// `stacks` for a file: with the twist bones turned as the window shows them when `twist` is on. True when that turned
/// any, because the checks measured the clips without it.
fn as_shown(model: &Model, stacks: &[LayerStack], twist: bool) -> (Vec<LayerStack>, bool) {
    let one = |s: &LayerStack| if twist { anim_core::with_auto_twist(&model.skeleton, s) } else { s.clone() };
    let shown: Vec<_> = stacks.iter().map(one).collect();
    let twisted = shown != stacks;
    (shown, twisted)
}

/// Letters of a message the status bar shows. The rest is in the history.
const STATUS_CHARS: usize = 70;

/// The message after an export by hand. Each warning is short and comes before the path, so the status bar shows them
/// all; what they mean follows at the end.
fn exported(english: bool, what: &str, unchecked: usize, twisted: bool, to: &str) -> String {
    let t = |ko: &'static str, en: &'static str| if english { en } else { ko };
    let mut warnings = Vec::new();
    let mut more = String::new();
    if unchecked > 0 {
        warnings.push(if english { format!("{unchecked} not passed") } else { format!("미통과 {unchecked}개") });
        more += &format!(" · {}: {unchecked}", t("의도 맞춤 검사를 통과하지 않은 클립(검수 탭에서 확인)", "Clips without a passed check (see Review)"));
    }
    if twisted {
        warnings.push(t("미측정 변환 적용됨", "Unmeasured twist").to_owned());
        more += t(" · 팔 비틀림 나누기가 더해진 부분은 검사하지 않았습니다", " · What Auto Twist added was not checked");
    }
    warnings.push(format!("{what} {}", t("내보내기 완료", "exported")));
    format!("{}: {to}{more}", warnings.join(" · "))
}

#[cfg(test)]
mod simple_mode_tests {
    use super::*;

    #[test]
    fn simple_timeline_shows_all_tools_except_graph_editor() {
        for feature in [
            Feature::LayersTab,
            Feature::WorkRange,
            Feature::Markers,
            Feature::StretchButtons,
            Feature::StageTools,
        ] {
            assert!(is_feature_shown(UiMode::Simple, &[], feature));
        }
        assert!(!is_feature_shown(UiMode::Simple, &[], Feature::GraphEditor));
        assert!(is_feature_shown(UiMode::Expert, &[], Feature::GraphEditor));
    }

    #[test]
    fn existing_preferences_and_fresh_install_have_distinct_defaults() {
        let prefs: UiPrefs = serde_json::from_str("{}").unwrap();
        assert_eq!(resolve_initial_mode(prefs.mode, true), UiMode::Expert);
        assert_eq!(resolve_initial_mode(UiPrefs::default().mode, false), UiMode::Simple);
        for mode in [UiMode::Simple, UiMode::Expert] {
            let saved = UiPrefs {
                mode: Some(mode),
                ..Default::default()
            };
            let loaded: UiPrefs = serde_json::from_slice(&serde_json::to_vec(&saved).unwrap()).unwrap();
            assert_eq!(resolve_initial_mode(loaded.mode, true), mode);
        }
    }

    #[test]
    fn expert_edit_discards_pending_and_previous_simple_fixes() {
        let (sk, mut st) = animated();
        let mut state = simple::State::default();
        let (mut key, mut k, mut floor, mut twist) = (false, PartKinematicConfig::default(), false, false);
        state.enter(&mut key, &mut k, &mut floor, &mut twist);
        let c = state.clips.entry(0).or_default();
        c.after_edit(&mut st, true, false, 0.25, Instant::now());
        assert!(c.due.is_some());
        anim_core::refresh_auto_fix(&sk, &mut st, None, &[]);
        let shown = st.evaluate(&sk, 0.);
        assert_eq!(shown[0].translation.y, 0.25);
        let (tx, rx) = std::sync::mpsc::channel();
        c.task = Some(rx);
        state.leave(&mut key, &mut k, &mut floor, &mut twist);
        assert!(tx.send((0, None, Default::default(), None)).is_err());
        assert_eq!(shown, st.evaluate(&sk, 0.));
        let c = state.clips.get_mut(&0).unwrap();
        assert!(c.due.is_none());
        let edit = Transform { translation: Vec3::Y * 0.1, ..Transform::IDENTITY };
        st.base.set_bone_key(0, 0., edit, KEY_EPS);
        c.after_edit(&mut st, false, false, 0.25, Instant::now());
        assert!(c.due.is_none() && st.auto_fix_layer_index().is_none());
        assert_eq!(st.evaluate(&sk, 0.)[0], edit);
        st.auto_fix.expert_enabled = true;
        c.after_edit(&mut st, false, false, 0.25, Instant::now());
        assert!(c.due.is_some());
    }

    fn animated() -> (anim_core::Skeleton, LayerStack) {
        let sk = anim_core::Skeleton {
            fbx_frames: false,
            bones: vec![anim_core::Bone {
                name: "root".into(),
                parent: None,
                rest_local: Transform::IDENTITY,
                inverse_bind: Mat4::IDENTITY,
            }],
        };
        let mut st = LayerStack::from_base(Clip::new_empty("walk", 1., 30.));
        st.base.set_bone_key(0, 0., Transform::IDENTITY, KEY_EPS);
        st.base.set_bone_key(
            0,
            1.,
            Transform {
                translation: Vec3::X,
                ..Transform::IDENTITY
            },
            KEY_EPS,
        );
        (sk, st)
    }

    #[test]
    fn switching_live_controls_keeps_every_sample_and_restores_expert_values() {
        let (sk, mut st) = animated();
        let idx = st.add_layer("user", LayerMode::Additive);
        st.layers[idx].clip.set_bone_key(
            0,
            0.,
            Transform {
                translation: Vec3::Y,
                ..Transform::IDENTITY
            },
            KEY_EPS,
        );
        let sample = || (0..=30).map(|i| st.evaluate(&sk, i as f64 / 30.)).collect::<Vec<_>>();
        let before = sample();
        let mut state = simple::State::default();
        let (mut key, mut floor, mut twist) = (false, false, false);
        let mut k = PartKinematicConfig {
            free_move: true,
            apply_limits: false,
            full_body_pull: false,
            ..Default::default()
        };
        k.bone_overrides.insert(0, KinematicMode::Ik);
        let original = serde_json::to_value(&k).unwrap();
        state.enter(&mut key, &mut k, &mut floor, &mut twist);
        assert!(key && floor && twist && k.apply_limits && k.full_body_pull && !k.free_move);
        assert_eq!(k.ik_parts.len(), 4);
        assert_eq!(before, sample());
        state.leave(&mut key, &mut k, &mut floor, &mut twist);
        assert!(!key && !floor && !twist);
        assert_eq!(original, serde_json::to_value(&k).unwrap());
        assert_eq!(before, sample());
    }

    #[test]
    fn one_undo_restores_card_edit_and_fix_layer() {
        let (sk, mut st) = animated();
        let mut history = EditHistory::new(8);
        let original = st.clone();
        history.record("card", st.clone());
        simple::keep_original(&mut st, true);
        assert_eq!(st.layers.len(), 1);
        st.auto_fix.enabled = true;
        st.auto_fix.floor_y = 0.25;
        let mut work = st.clone();
        anim_core::refresh_auto_fix(&sk, &mut work, None, &[]);
        let layer = work.auto_fix_layer_index().map(|i| work.layers.remove(i));
        simple::replace_fix(&mut st, layer);
        assert!(st.auto_fix_layer_index().is_some());
        assert_ne!(original, st);
        let (_, restored) = history.undo(st).unwrap();
        assert_eq!(original, restored);
        assert!(!history.can_undo());
    }

    #[test]
    fn generated_layer_replacement_preserves_the_edit_target_and_other_layers() {
        let (_, mut st) = animated();
        let fix = st.add_layer(anim_core::AUTO_FIX_LAYER_NAME, LayerMode::Override);
        st.layers[fix].is_auto_fix = true;
        let replacement = st.layers[fix].clone();
        let user = st.add_layer("user", LayerMode::Additive);
        let expected = st.layers[user].clone();
        simple::replace_fix(&mut st, Some(replacement));
        assert_eq!(st.active_layer, Some(0));
        assert_eq!(st.layers[0], expected);
        assert!(st.is_layer_auto_fix(1));
        simple::replace_fix(&mut st, None);
        assert_eq!(st.layers, [expected]);
    }

    #[test]
    fn a_new_edit_discards_old_background_results() {
        let mut state = simple::State::default();
        let (tx, rx) = std::sync::mpsc::channel();
        state.clips.entry(0).or_default().task = Some(rx);
        state.invalidate();
        assert!(tx.send((0, None, Default::default(), None)).is_err());
        assert!(state.clips[&0].due.is_some());
    }

    #[test]
    fn update_check_opens_popup_when_newer_release_exists() {
        let mut avail = None;
        let mut show = false;
        let mut status = String::new();

        apply_update_check(None, true, &mut avail, &mut show, &mut status);
        assert!(avail.is_none());
        assert!(!show);
        assert!(status.contains("최신 버전"));

        let rel = updater::Release {
            version: "9.9.9".to_string(),
            notes: "test notes".to_string(),
            app_url: "https://example.com/AnimStudio.exe".to_string(),
            mcp_url: None,
        };
        apply_update_check(Some(rel.clone()), false, &mut avail, &mut show, &mut status);
        assert_eq!(avail.as_ref().map(|r| r.version.as_str()), Some("9.9.9"));
        assert!(show);
    }

    #[test]
    fn timeline_counter_keeps_fixed_character_width_across_playback() {
        let (a, wa) = format_timeline_counter(0.0, 2.0, 60.0);
        let (b, wb) = format_timeline_counter(1.75, 2.0, 60.0);
        let (c, wc) = format_timeline_counter(2.0, 2.0, 60.0);
        assert_eq!(wa, wb);
        assert_eq!(wb, wc);
        assert_eq!(a.len(), wa.len());
        assert_eq!(b.len(), wb.len());
        assert_eq!(c.len(), wc.len());
        assert_eq!(b, "105 / 120F ( 1.75s)");

        let (long_start, w_long_start) = format_timeline_counter(0.0, 20.0, 60.0);
        let (long_end, w_long_end) = format_timeline_counter(20.0, 20.0, 60.0);
        assert_eq!(w_long_start, w_long_end);
        assert_eq!(long_start.len(), w_long_start.len());
        assert_eq!(long_end.len(), w_long_end.len());
    }
}

/// Formats the timeline frame/time readout with fixed digit widths and a worst-case template
/// so monospace layout width stays constant throughout playback.
fn format_timeline_counter(play_time: f64, duration: f64, fps: f32) -> (String, String) {
    let fps = f64::from(fps.max(1.0));
    let t = play_time.max(0.0);
    let dur = duration.max(0.0);
    let f = (t * fps).round() as i64;
    let total_f = (dur * fps).round() as i64;
    let frame_w = total_f.to_string().len().max(f.to_string().len()).max(3);
    let sec_int_w = (dur.max(t).floor() as i64).to_string().len().max(2);
    let sec_w = sec_int_w + 3; // integer digits + ".00"
    let text = format!("{f:>frame_w$} / {total_f:>frame_w$}F ({t:>sec_w$.2}s)");
    let worst = format!("{} / {}F ({}.88s)", "8".repeat(frame_w), "8".repeat(frame_w), "8".repeat(sec_int_w));
    (text, worst)
}

fn apply_update_check(
    found: Option<updater::Release>,
    manual: bool,
    available: &mut Option<updater::Release>,
    show_window: &mut bool,
    status_msg: &mut String,
) {
    if manual {
        *status_msg = match &found {
            Some(r) => format!("새 버전 v{}이 있습니다.", r.version),
            None => format!("최신 버전입니다 (v{}).", updater::CURRENT_VERSION),
        };
    }
    if found.is_some() {
        *show_window = true;
    }
    *available = found;
}
