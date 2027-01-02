mod cmd_clips;
mod cmd_files;
mod cmd_keys;
mod cmd_layers;
mod cmd_motion;
mod cmd_pose;
mod cmd_props;
mod cmd_review;
pub mod notify_draft;
mod manifold;
pub use manifold::{ManifoldPack, GLOBAL as MANIFOLD_GLOBAL, LOCAL as MANIFOLD_LOCAL};
mod slash;
mod motion_gate;
mod motion_samples;
mod production;
pub mod contract;
mod strike;
pub use production::{export_target, ATTACK_TYPES, EFFECTS};

/// The same skeleton and visible hand sockets used by production admission.
/// None means the panel must offer a choice instead of guessing.
pub fn intent_defaults(
    skeleton: &crate::Skeleton,
    visible_sockets: impl Iterator<Item = usize>,
) -> (Option<&'static str>, Option<&'static str>) {
    let rig = motion_samples::review_rig(skeleton);
    let family = if skeleton.bones.is_empty() { None }
        else if rig.legless { Some("nonhuman") }
        else if rig.kind == "human" && rig.feet.is_empty() { None }
        else { Some(rig.kind) };
    let hands = crate::motion_ops::find_hand_pair(skeleton);
    let mut held = [0usize; 2];
    for bone in visible_sockets {
        let Some((right, left)) = hands else { return (family, None) };
        if bone >= skeleton.bones.len() { return (family, None); }
        for (i, hand) in [right, left].into_iter().enumerate() {
            if crate::anatomy::under(skeleton, bone, hand) { held[i] += 1; }
        }
    }
    (family, match held {
        [0, 0] => Some("auto"),
        [1, 0] => Some("right"),
        [0, 1] => Some("left"),
        [1, 1] => Some("dual"),
        _ => None,
    })
}
mod surface;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use glam::{EulerRot, Quat, Vec3};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::anatomy::{bake_body_limits_to_layer, check_body, sample_stack, BodyLimits};
use crate::auto_fix::{refresh_auto_fix, AutoFixReport};
use crate::audio::{
    apply_auto_lipsync, evaluate_morph_weights, generate_auto_blinks, load_wav_audio,
    upsert_morph_key,
};
use crate::auto_physics::{bake_auto_physics_to_layer, AutoPhysicsConfig};
use crate::bone_edit::BoneEdit;
use crate::cleanup::{
    body_travel, check_loop_continuity, extract_root_motion, fix_rotation_flips, insert_stack_range, make_in_place,
    make_seamless_loop, reduce_keys, smooth_bone_range, travel_clip, ClipTimeEdit, RetimeSegment,
};
use crate::clip::{Clip, Interpolation, KeyKind};
use crate::compose::{compose_with_soles, Guard, Soles, Solids, Weapon};
use crate::constraints::{bake_constraints_to_layer, RigConstraint};
use crate::curve::{auto_slope, channel_keys, speed_bezier, EasePreset, TangentMode};
use crate::dynamics::analyze_dynamics;
use crate::history::EditHistory;
use crate::ik::{
    classify_bone_part, ik_joints,
    solve_full_body_limb_pull, solve_limb_ik, solve_viewport_translate_drag, BodyPartGroup,
    KinematicMode, PartKinematicConfig,
};
use crate::io::{
    batch_export_clips, export_bvh, export_fbx, export_glb, export_usda, load_clips_for_skeleton,
    load_model, BatchExportConfig, BatchExportFormat, FbxPreset,
};
use crate::layer::{LayerMode, LayerStack};
use crate::limbs::read_body;
use crate::mesh::Model;
use crate::motion_assist::{
    apply_hitstop_impact, chain_offsets, offset_bone_keys, push_pull_pose, HitstopConfig,
};
use crate::motion_ops::{
    BuiltinPropKind, PropSource,
    auto_map_skeletons, bake_detected_foot_plants, cut_clip_for_stitch, detect_foot_plants,
    load_and_retarget_clips, pick_weapon, retarget_clip, stitch_clips_crossfade, AutoFootLockConfig,
    CrossfadeConfig, RetargetConfig,
};
use crate::physics::{
    auto_generate_colliders, bake_spring_chains_to_layer, char_scale, BodyCollider, PhysicsRangeConfig,
    SpringChainConfig,
};
use crate::pipeline::{export_engine_notifies_json, retarget_clip_with_ik};
use crate::pose_tools::{
    align_bone_with_parent, apply_world_pin_with_grip, character_forward, mirror_pose,
    plant_feet_to_floor, set_world_rotation, sole_heights, PoseLibrary,
};
use crate::posing_studio::{apply_chain_curve, apply_finger_grip, FingerGripParams, HandSide};
use crate::presets::PresetStore;
use crate::quality::{motion_from_stack, reference, score_motion};
use crate::refine::{refine_with_soles, Goals, Hit};
use crate::project::{
    load_project_detailed, locate_detailed, resolve_stored_path, same_file_path,
    save_project, AnimProject, SavedProp, PROJECT_VERSION,
};
use crate::skeleton::Transform;
use crate::style_ai::{
    apply_style_transfer_layer, generate_smart_inbetweens, score_motion_genre, MotionGenre,
    StyleTransferConfig,
};
use crate::twist::{bake_auto_twist_with_limits, detect_twist_bindings};

pub const KEY_EPS: f64 = 1e-3;

/// Tools that read the shown pose to key the clip. The `자동 보정` layer is hidden while they run.
const AUTO_FIX_MUTED_EDITS: &[&str] = &[
    "pose_upper_body", "polish_upper_body", "hold_with_both_hands", "set_bone_pose", "solve_ik", "delete_keys", "smooth_range", "apply_finger_grip", "apply_chain_curve",
    "mirror_pose", "snap_to_floor", "align_bone", "pin_bone_range", "curl_fingers", "push_pull_pose",
    "offset_chain_keys", "set_key_ease", "set_key_tangent", "fit_speed_bezier", "set_key_kind", "set_interpolation", "reduce_keys", "fix_flips",
    "auto_foot_lock", "apply_body_limits", "apply_anim_preset", "copy_range", "retime_segments", "trim_clip",
    "make_seamless_loop", "make_in_place", "extract_root_motion", "smart_inbetween", "apply_hitstop",
    "bake_auto_twist", "bake_layers", "bake_constraints",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RpcRequest {
    /// Maximum wait before execution starts. Legacy clients supply no deadline.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub patience_ms: Option<u64>,
    #[serde(default)]
    pub scene: Option<String>,
    pub id: u64,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RpcResponse {
    pub id: u64,
    pub ok: bool,
    pub result: Value,
    pub error: Option<String>,
}

pub const MAIN_ROOM: &str = "main";

pub fn room_name(name: &str) -> Result<&str, String> {
    if name.chars().any(char::is_control) {
        return Err("작업실 이름에는 줄바꿈이나 제어 문자를 쓸 수 없습니다.".into());
    }
    match name {
        "default" => Ok(MAIN_ROOM),
        n if n.trim().is_empty() => Err("작업실 이름을 입력하세요.".into()),
        n => Ok(n),
    }
}

pub fn is_room_tool(method: &str) -> bool {
    matches!(method, "list_rooms" | "create_room" | "merge_room_clips" | "close_room")
}

/// Read-only view shared by the GUI and the headless server.
pub struct RoomView<'a> {
    pub model: Option<&'a Model>,
    pub stacks: Vec<&'a LayerStack>,
    pub play_time: f64,
}

impl RoomView<'_> {
    pub fn info(&self, name: &str, active: bool) -> Value {
        json!({"name": name, "is_main": name == MAIN_ROOM, "is_active_tab": active,
            "model_name": self.model.map(|m| &m.name), "play_time": self.play_time,
            "clip_count": self.stacks.len(),
            "clip_names": self.stacks.iter().map(|s| &s.base.name).collect::<Vec<_>>()})
    }
}

/// A merge changes only the replaced slots and a suffix. Applying it inverts it for undo/redo.
#[derive(Debug, Clone, PartialEq)]
pub struct ClipMerge {
    pub replaced: Vec<(usize, LayerStack)>,
    tail: Vec<LayerStack>,
    prop_tracks: Option<Vec<Vec<crate::motion_ops::PropTrack>>>,
    keep: usize,
    active: Option<usize>,
}

impl ClipMerge {
    /// Convert a single session edit to the editor's range replacement.
    pub fn into_slots(self, start: Option<usize>, len: usize) -> (usize, usize, Vec<LayerStack>, Option<usize>) {
        if let Some((at, clip)) = self.replaced.into_iter().next() {
            (at, 1, vec![clip], self.active)
        } else {
            let (at, end) = start.map_or((self.keep, len), |at| (at, self.keep));
            (at, end - at, self.tail, self.active)
        }
    }

    fn swap_slots(&mut self, at: usize, stacks: &mut Vec<LayerStack>, active: &mut Option<usize>, props: &mut [SavedProp]) {
        let insert = std::mem::take(&mut self.tail);
        let end = std::mem::replace(&mut self.keep, at + insert.len());
        self.tail = stacks.splice(at..end, insert).collect();
        std::mem::swap(active, &mut self.active);
        if let Some(tracks) = &mut self.prop_tracks {
            for (prop, saved) in props.iter_mut().zip(tracks) {
                std::mem::swap(&mut prop.tracks, saved);
            }
        }
    }

    pub fn apply_with_props<'a>(
        &mut self, stacks: &mut Vec<LayerStack>, active: &mut Option<usize>,
        tracks: impl Iterator<Item = &'a mut Vec<crate::motion_ops::PropTrack>>,
    ) {
        // Props belong to the destination rig. Never play its old keys on a replaced motion.
        if let Some(previous) = &mut self.prop_tracks {
            for (current, saved) in tracks.zip(previous) {
                std::mem::swap(current, saved);
            }
        } else if !self.replaced.is_empty() {
            self.prop_tracks = Some(tracks.map(|channels| {
                let before = channels.clone();
                channels.retain(|tr| !self.replaced.iter().any(|(i, _)| *i == tr.clip));
                before
            }).collect());
        }
        self.apply(stacks, active);
    }

    pub fn apply(&mut self, stacks: &mut Vec<LayerStack>, active: &mut Option<usize>) {
        for (i, other) in &mut self.replaced {
            std::mem::swap(&mut stacks[*i], other);
        }
        self.tail = stacks.splice(self.keep.., std::mem::take(&mut self.tail)).collect();
        std::mem::swap(active, &mut self.active);
    }

    fn plan(src: RoomView<'_>, dst: RoomView<'_>, p: &Value) -> Result<(Self, Vec<String>), String> {
        // Tracks address bones by index. Never silently retarget to another skeleton.
        let compatible = match (src.model, dst.model) {
            (Some(a), Some(b)) => {
                a.skeleton.bones.len() == b.skeleton.bones.len()
                    && a.skeleton
                        .bones
                        .iter()
                        .zip(&b.skeleton.bones)
                        .all(|(a, b)| a.name == b.name && a.parent == b.parent)
            }
            (None, None) => true,
            _ => false,
        };
        if !compatible {
            return Err("두 작업실의 본 이름·순서·부모가 다릅니다. 같은 모델로 복제하거나 리타기팅하세요.".into());
        }
        let indices = match &p["clips"] {
            Value::Null => (0..src.stacks.len()).collect::<Vec<_>>(),
            Value::Array(items) => items
                .iter()
                .map(|v| {
                    let index = match v.as_str() {
                        Some(n) => src.stacks.iter().position(|s| s.base.name == n),
                        None => v.as_u64().map(|i| i as usize),
                    };
                    index
                        .filter(|&i| i < src.stacks.len())
                        .ok_or_else(|| format!("클립을 찾을 수 없습니다: {v}"))
                })
                .collect::<Result<Vec<_>, _>>()?,
            _ => return Err("clips는 클립 이름이나 번호의 배열이어야 합니다.".into()),
        };
        if indices.is_empty() {
            return Err("가져올 클립이 없습니다.".into());
        }
        let mut change = Self {
            replaced: vec![],
            tail: vec![],
            prop_tracks: None,
            keep: dst.stacks.len(),
            active: None,
        };
        let mut names = Vec::new();
        for i in indices {
            let mut stack = src.stacks[i].clone();
            // A copy in another room is another clip.
            stack.receipt = 0;
            let name = &mut stack.base.name;
            let replace = dst
                .stacks
                .iter()
                .position(|s| s.base.name == *name)
                .filter(|&at| p["overwrite"] == true && !change.replaced.iter().any(|(j, _)| *j == at));
            if let Some(at) = replace {
                names.push(name.clone());
                change.active.get_or_insert(at);
                change.replaced.push((at, stack));
            } else {
                let base = name.clone();
                let mut n = 1;
                while dst.stacks.iter().any(|s| s.base.name == *name) || names.contains(name) {
                    *name = if n == 1 {
                        format!("{base}_room")
                    } else {
                        format!("{base}_room{n}")
                    };
                    n += 1;
                }
                names.push(name.clone());
                change.active.get_or_insert(change.keep + change.tail.len());
                change.tail.push(stack);
            }
        }
        Ok((change, names))
    }
}

pub fn stand_only<'a>(stacks: impl IntoIterator<Item = &'a LayerStack>, has_model: bool) -> Vec<LayerStack> {
    stand_only_with_tracks(stacks, has_model, std::iter::empty())
}

/// Keep only the tracks belonging to the retained Stand, now at index zero.
/// A newly synthesized Stand must not inherit the source's first clip keys.
pub fn stand_only_with_tracks<'a, 'b>(
    stacks: impl IntoIterator<Item = &'a LayerStack>,
    has_model: bool,
    tracks: impl IntoIterator<Item = &'b mut Vec<crate::motion_ops::PropTrack>>,
) -> Vec<LayerStack> {
    let stand = stacks.into_iter().enumerate().find(|(_, s)| s.base.name.eq_ignore_ascii_case("Stand"));
    for channels in tracks {
        channels.retain_mut(|track| {
            if stand.is_some_and(|(index, _)| track.clip == index) {
                track.clip = 0;
                true
            } else {
                false
            }
        });
    }
    if let Some((_, st)) = stand {
        vec![st.clone()]
    } else if has_model {
        vec![LayerStack::from_base(Clip::new_empty("Stand", 1.0, 60.0))]
    } else {
        vec![]
    }
}

pub trait RoomStore {
    fn active_name(&self) -> &str;
    fn names(&self) -> Vec<&str>;
    fn view(&self, name: &str) -> Option<RoomView<'_>>;
    fn create(&mut self, name: &str, source: Option<&str>, clips: bool);
    fn close(&mut self, name: &str);
    fn merge(&mut self, target: &str, change: ClipMerge);

    fn room_tool(&mut self, method: &str, p: &Value) -> Result<Value, String> {
        let required = |key: &str| room_name(p[key].as_str().ok_or_else(|| format!("{key} 이름이 필요합니다."))?);
        let existing = |name: &str| self.view(name).ok_or_else(|| format!("없는 작업실입니다: {name}"));
        match method {
            "list_rooms" => {
                let mut names = self.names();
                names.sort_by_key(|&n| (n != MAIN_ROOM, n));
                Ok(
                    json!({"rooms": names.into_iter().map(|n| self.view(n).unwrap().info(n, n == self.active_name())).collect::<Vec<_>>()}),
                )
            }
            "create_room" => {
                let name = required("name")?;
                if self.view(name).is_some() {
                    return Err(format!("이미 있는 작업실입니다: {name}"));
                }
                let source = if p["clone_from"].is_null() {
                    None
                } else {
                    Some(required("clone_from")?)
                };
                if let Some(n) = source {
                    existing(n)?;
                }
                self.create(name, source, p["copy_clips"] != false);
                Ok(self.view(name).unwrap().info(name, false))
            }
            "close_room" => {
                let name = required("name")?;
                if name == MAIN_ROOM {
                    return Err("메인 작업실은 닫을 수 없습니다.".into());
                }
                existing(name)?;
                self.close(name);
                Ok(json!({"closed": name}))
            }
            "merge_room_clips" => {
                let from = required("from_room")?;
                let to = if p["to_room"].is_null() {
                    MAIN_ROOM
                } else {
                    required("to_room")?
                };
                if from == to {
                    return Err("서로 다른 작업실을 고르세요.".into());
                }
                let (change, names) = ClipMerge::plan(existing(from)?, existing(to)?, p)?;
                self.merge(to, change);
                Ok(json!({"from_room": from, "to_room": to, "merged": names.len(), "clip_names": names}))
            }
            _ => Err(format!("알 수 없는 작업실 명령: {method}")),
        }
    }
}

pub struct AnimSession {
    pub model: Option<Model>,
    pub model_path: Option<PathBuf>,
    pub project_path: Option<PathBuf>,
    pub stacks: Vec<LayerStack>,
    pub active_stack: Option<usize>,
    pub working_pose: Vec<Transform>,
    pub selected_bone: Option<usize>,
    pub selected_bones: Vec<usize>,
    pub play_time: f64,
    pub ik_limits: bool,
    pub history: EditHistory<HistorySnapshot>,
    pub pose_library: PoseLibrary,
    /// Carried through untouched so saving a project from the MCP session keeps them.
    pub colliders: Option<Vec<BodyCollider>>,
    pub props: Vec<SavedProp>,
    pub bone_edits: Vec<BoneEdit>,
    /// Bones the user showed as main joints (`true`) or hid as helpers (`false`), by name; see
    /// [`crate::limbs::is_main_joint_effective`]. Saved with the project, cleared with a new model.
    pub main_joint_overrides: BTreeMap<String, bool>,
    /// The joint limits the user set for this character. Every scene of a server has its own.
    pub joint_limits: BTreeMap<String, crate::ik::JointLimit>,
    pub anatomical_joint_limits: BTreeMap<String, crate::ik::AnatomicalJointLimit>,
    /// Canonical room/scene identifier for this session (used in preview/apply version fingerprints).
    pub room_name: String,
    /// Highest project format version read into this session (preserved on save so newer files are not downgraded).
    pub project_version: u32,
    /// Unknown top-level project fields preserved across load/save round-trips.
    pub project_extra_fields: BTreeMap<String, Value>,
    pub project_lost_unknown_fields: Vec<String>,
    pub project_lost_unknown_source: Option<PathBuf>,
}

/// What one undo step puts back: the target clip (or active clip) and the main-joint marks.
#[derive(Debug, Clone, PartialEq)]
pub struct HistorySnapshot {
    limits: Option<(BTreeMap<String, crate::ik::JointLimit>, BTreeMap<String, crate::ik::AnatomicalJointLimit>)>,
    // A reversible change in clip slots (room import or motion generation).
    pub merge: Option<ClipMerge>,
    props: Option<Vec<SavedProp>>,
    /// Edited slot, or the start of a bounded splice ending at merge.keep.
    /// A merge without an index replaces a suffix (room import / generation).
    pub clip_index: Option<usize>,
    pub stack: Option<LayerStack>,
    pub main_joint_overrides: BTreeMap<String, bool>,
}

fn prepare_fbx_volume(model: &Model, stacks: &mut [LayerStack], params: &Value, fbx: bool) -> Result<Vec<usize>, String> {
    match params.get("dqs_bake") {
        None | Some(Value::Bool(false)) => Ok(Vec::new()),
        Some(Value::Bool(true)) if fbx => Ok(crate::twist::bake_fbx_volumes(model, stacks)),
        Some(Value::Bool(true)) => Err("dqs_bake는 FBX에서만 사용할 수 있습니다.".into()),
        _ => Err("dqs_bake: true 또는 false가 필요합니다.".into()),
    }
}

impl Default for AnimSession {
    fn default() -> Self {
        Self {
            model: None,
            model_path: None,
            project_path: None,
            stacks: Vec::new(),
            active_stack: None,
            working_pose: Vec::new(),
            selected_bone: None,
            selected_bones: Vec::new(),
            play_time: 0.0,
            ik_limits: true,
            history: EditHistory::new(64),
            pose_library: PoseLibrary::default(),
            colliders: None,
            props: Vec::new(),
            bone_edits: Vec::new(),
            main_joint_overrides: BTreeMap::new(),
            joint_limits: BTreeMap::new(),
            anatomical_joint_limits: BTreeMap::new(),
            room_name: MAIN_ROOM.to_string(),
            project_version: PROJECT_VERSION,
            project_extra_fields: BTreeMap::new(),
            project_lost_unknown_fields: Vec::new(),
            project_lost_unknown_source: None,
        }
    }
}

/// A score without the measures that are already fine (90 and up): most of them, and nothing to do about them.
fn to_work_on(mut quality: Value) -> Value {
    if let Some(m) = quality["metrics"].as_array_mut() {
        let all = m.len();
        m.retain(|x| x["score"].as_f64().is_none_or(|s| s < 90.0));
        let fine = all - m.len();
        quality["metrics_fine"] = json!(fine);
    }
    quality
}

pub fn batch_config(params: &Value) -> Result<BatchExportConfig, String> {
    let format = match params["format"].as_str().unwrap_or("glb").to_ascii_lowercase().as_str() {
        "glb" => BatchExportFormat::Glb,
        "fbx_unreal" | "unreal" => BatchExportFormat::FbxUnreal,
        "fbx_unity" | "unity" => BatchExportFormat::FbxUnity,
        "bvh" => BatchExportFormat::Bvh,
        "usda" | "usd" => BatchExportFormat::Usda,
        other => return Err(format!("지원하지 않는 format입니다: {other}")),
    };
    Ok(BatchExportConfig {
        format,
        template: params["template"].as_str().unwrap_or("{char}_{clip}").to_string(),
        anim_only: params["anim_only"].as_bool().unwrap_or(false),
    })
}

type BodyLimitParams = (BodyLimits, Option<Weapon>, Option<(f64, f64)>);

impl AnimSession {
    pub fn current_stack(&self) -> Option<&LayerStack> {
        self.active_stack.and_then(|i| self.stacks.get(i))
    }

    pub fn current_stack_mut(&mut self) -> Option<&mut LayerStack> {
        self.active_stack.and_then(|i| self.stacks.get_mut(i))
    }

    pub fn ensure_active_stack(&mut self) -> Option<usize> {
        self.model.as_ref()?;
        if let Some(idx) = self.active_stack {
            if idx < self.stacks.len() {
                return Some(idx);
            }
        }
        let name = format!("Clip_{}", self.stacks.len() + 1);
        self.stacks
            .push(LayerStack::from_base(Clip::new_empty(name, 2.0, 60.0)));
        let idx = self.stacks.len() - 1;
        self.active_stack = Some(idx);
        self.play_time = 0.0;
        Some(idx)
    }

    pub fn sync_working_pose(&mut self) {
        let Some(model) = &self.model else {
            self.working_pose.clear();
            return;
        };
        self.working_pose = match self.active_stack.and_then(|i| self.stacks.get(i)) {
            Some(stack) => stack.evaluate(&model.skeleton, self.play_time),
            None => model.skeleton.rest_pose(),
        };
    }

    pub fn record_history(&mut self, label: impl Into<String>) {
        let snap = self.snapshot();
        self.history.record(label, snap);
    }

    pub fn record_clip_history(&mut self, idx: usize, label: impl Into<String>) {
        let snap = self.snapshot_clip(idx);
        self.history.record(label, snap);
    }

    fn edit_clip_time(&mut self, label: &str, edit: ClipTimeEdit<'_>) -> Result<(), String> {
        let i = self.active_stack.filter(|&i| i < self.stacks.len()).ok_or("활성 클립이 없습니다.")?;
        let mut before = self.snapshot_clip(i);
        before.props = Some(self.props.clone());
        edit.apply(&mut self.stacks[i], i, self.props.iter_mut().flat_map(|p| &mut p.tracks));
        if before.stack.as_ref() != self.stacks.get(i) || before.props.as_ref() != Some(&self.props) {
            self.history.record(label, before);
        }
        Ok(())
    }

    fn snapshot(&self) -> HistorySnapshot {
        HistorySnapshot {
            limits: None,
            props: None,
            merge: None,
            clip_index: self.active_stack,
            stack: self.current_stack().cloned(),
            main_joint_overrides: self.main_joint_overrides.clone(),
        }
    }

    fn snapshot_clip(&self, idx: usize) -> HistorySnapshot {
        HistorySnapshot {
            limits: None,
            props: None,
            merge: None,
            clip_index: Some(idx),
            stack: self.stacks.get(idx).cloned(),
            main_joint_overrides: self.main_joint_overrides.clone(),
        }
    }

    fn restore(&mut self, snap: HistorySnapshot) {
        let target = snap
            .clip_index
            .or(self.active_stack)
            .filter(|&i| i < self.stacks.len());
        if let (Some(idx), Some(stack)) = (target, snap.stack) {
            self.stacks[idx] = stack;
        }
        self.main_joint_overrides = snap.main_joint_overrides;
        self.sync_working_pose();
    }

    pub fn key_bone_at_current_time(&mut self, bone_index: usize, desired_local: Transform) {
        let Some(stack_idx) = self.ensure_active_stack() else {
            return;
        };
        let Some(model) = &self.model else {
            return;
        };
        self.stacks[stack_idx].set_bone_pose_at(
            &model.skeleton,
            self.play_time,
            bone_index,
            desired_local,
            KEY_EPS,
        );
    }

    pub fn apply_pose_diff_and_key(&mut self, next: &[Transform], key_all_diff: bool) {
        let Some(skel) = self.model.as_ref().map(|m| m.skeleton.clone()) else {
            return;
        };
        let prev = self.working_pose.clone();
        self.working_pose = next.to_vec();
        if key_all_diff {
            for (bi, &tf) in next.iter().enumerate() {
                if bi < skel.bones.len() && prev.get(bi).copied() != Some(tf) {
                    self.key_bone_at_current_time(bi, tf);
                }
            }
        }
    }

    /// Puts this character's joint limits in place of whatever scene was worked on before.
    fn use_own_limits(&self) {
        crate::ik::set_joint_limit_overrides(self.joint_limits.clone());
        crate::ik::set_anatomical_limit_overrides(self.anatomical_joint_limits.clone());
    }

    pub fn load_model_path(&mut self, path: &Path) -> Result<(), String> {
        let model = load_model(path).map_err(|e| e.to_string())?;
        self.joint_limits.clear();
        self.anatomical_joint_limits.clear();
        self.use_own_limits();
        self.main_joint_overrides.clear();
        self.stacks = model
            .clips
            .iter()
            .cloned()
            .map(LayerStack::from_base)
            .collect();
        self.active_stack = if self.stacks.is_empty() {
            None
        } else {
            Some(0)
        };
        self.play_time = 0.0;
        self.selected_bone = None;
        self.selected_bones.clear();
        self.history.clear();
        self.model_path = Some(resolve_stored_path(path));
        self.project_path = None;
        self.project_version = PROJECT_VERSION;
        self.project_extra_fields.clear();
        self.project_lost_unknown_fields.clear();
        self.project_lost_unknown_source = None;
        self.pose_library = PoseLibrary::default();
        self.colliders = None;
        self.props.clear();
        self.bone_edits.clear();
        self.model = Some(model);
        self.sync_working_pose();
        Ok(())
    }

    pub fn load_anim_path(&mut self, path: &Path) -> Result<usize, String> {
        let model = self
            .model
            .as_ref()
            .ok_or_else(|| "먼저 모델을 불러오세요.".to_string())?;
        let new_clips = load_clips_for_skeleton(path, &model.skeleton).map_err(|e| e.to_string())?;
        if new_clips.is_empty() {
            return Err("일치하는 본 트랙이 있는 클립이 없습니다.".to_string());
        }
        let first_new = self.stacks.len();
        let count = new_clips.len();
        let previous = self.active_stack;
        self.stacks
            .extend(new_clips.into_iter().map(LayerStack::from_base));
        self.active_stack = Some(first_new);
        self.play_time = 0.0;
        self.record_slots("load_anim", first_new, count, Vec::new(), previous, None);
        self.sync_working_pose();
        Ok(count)
    }

    /// Returns a warning when a part of the project could not be kept.
    pub fn open_project_path(&mut self, path: &Path) -> Result<Option<String>, String> {
        let abs_project = resolve_stored_path(path);
        let load = load_project_detailed(&abs_project).map_err(|e| e.to_string())?;
        let (mut proj, mut warnings) = (load.project, load.warnings);
        let located = locate_detailed(&abs_project, &proj.model_path);
        if let Some(w) = located.ambiguity_warning("모델", &proj.model_path) {
            warnings.push(w);
        }
        let model = proj.load_model(&located.path)?;
        if let Some(w) = proj.drop_lost_props(model.skeleton.bones.len()) {
            warnings.push(w);
        }
        self.bone_edits = proj.bone_edits;
        self.stacks = proj.stacks;
        self.active_stack = proj
            .active_stack
            .filter(|&i| i < self.stacks.len())
            .or({
                if self.stacks.is_empty() {
                    None
                } else {
                    Some(0)
                }
            });
        self.play_time = 0.0;
        self.selected_bone = None;
        self.selected_bones.clear();
        self.history.clear();
        self.model_path = Some(resolve_stored_path(&located.path));
        self.project_path = Some(abs_project);
        self.project_version = proj.version.max(PROJECT_VERSION);
        self.project_extra_fields = proj.extra_fields;
        self.project_lost_unknown_fields = load.lost_unknown_fields;
        self.project_lost_unknown_source = self.project_path.as_ref().filter(|_| !self.project_lost_unknown_fields.is_empty()).cloned();
        self.pose_library = proj.pose_library;
        self.colliders = proj.colliders;
        self.props = proj.props;
        self.joint_limits = proj.joint_limits;
        self.anatomical_joint_limits = proj.anatomical_joint_limits;
        self.use_own_limits();
        self.main_joint_overrides = proj.main_joint_overrides;
        self.model = Some(model);
        self.sync_working_pose();
        Ok((!warnings.is_empty()).then(|| warnings.join(" ")))
    }

    pub fn to_project(&self) -> Result<AnimProject, String> {
        let model_path = self
            .model_path
            .as_ref()
            .ok_or_else(|| "로드된 모델이 없습니다.".to_string())?;
        let mut props = self.props.clone();
        props.iter_mut().for_each(SavedProp::normalize_source);
        Ok(AnimProject {
            version: self.project_version.max(PROJECT_VERSION),
            model_path: resolve_stored_path(model_path).display().to_string(),
            active_stack: self.active_stack,
            stacks: self.stacks.clone(),
            pose_library: self.pose_library.clone(),
            colliders: self.colliders.clone(),
            props,
            source_project: None,
            bone_edits: self.bone_edits.clone(),
            joint_limits: self.joint_limits.clone(),
            anatomical_joint_limits: self.anatomical_joint_limits.clone(),
            main_joint_overrides: self.main_joint_overrides.clone(),
            extra_fields: self.project_extra_fields.clone(),
        })
    }

    pub fn save_project_path(&mut self, path: &Path) -> Result<(), String> {
        self.save_with_warning(path).map(drop)
    }

    fn save_with_warning(&mut self, path: &Path) -> Result<Option<String>, String> {
        let abs_path = resolve_stored_path(path);
        crate::project::protect_original(self.project_lost_unknown_source.as_deref(), &abs_path, &self.project_lost_unknown_fields)?;
        let proj = self.to_project()?;
        let mut protected: Vec<&Path> = Vec::new();
        if let Some(model_path) = self.model_path.as_deref() {
            protected.push(model_path);
        }
        for prop in &self.props {
            if let PropSource::File(file) = &prop.source {
                protected.push(Path::new(file));
            }
        }
        crate::project::validate_save_target(&abs_path, &proj, &protected).map_err(|e| e.to_string())?;
        save_project(&abs_path, &proj).map_err(|e| e.to_string())?;
        let warning = proj.save_warning(&self.project_lost_unknown_fields);
        self.project_path = Some(abs_path);
        Ok(warning)
    }

    /// Writes a copy stripped of post-1.6 managed quality metadata and unknown future fields.
    /// Does not overwrite the currently open project file or change `self.project_path`.
    pub fn save_project_legacy_copy(&self, path: &Path) -> Result<Vec<String>, String> {
        let abs_path = resolve_stored_path(path);
        if self
            .project_path
            .as_deref()
            .is_some_and(|open| same_file_path(&abs_path, open))
        {
            return Err(
                "구버전 호환 사본(legacy_compatible)은 현재 열린 원본 프로젝트에 덮어쓸 수 없습니다. 별도 파일 경로를 지정하세요."
                    .into(),
            );
        }
        crate::project::protect_original(self.project_lost_unknown_source.as_deref(), &abs_path, &self.project_lost_unknown_fields)?;
        let proj = self.to_project()?;
        let (legacy, mut dropped) = proj.into_legacy_compatible_copy();
        dropped.extend_from_slice(&self.project_lost_unknown_fields);
        let mut protected: Vec<&Path> = Vec::new();
        if let Some(model_path) = self.model_path.as_deref() {
            protected.push(model_path);
        }
        for prop in &self.props {
            if let PropSource::File(file) = &prop.source {
                protected.push(Path::new(file));
            }
        }
        crate::project::validate_save_target(&abs_path, &legacy, &protected).map_err(|e| e.to_string())?;
        save_project(&abs_path, &legacy).map_err(|e| e.to_string())?;
        Ok(dropped)
    }

    pub fn merge_room(&mut self, mut change: ClipMerge) {
        change.apply_with_props(&mut self.stacks, &mut self.active_stack, self.props.iter_mut().map(|p| &mut p.tracks));
        self.history.record(
            "작업실 클립 가져오기",
            HistorySnapshot {
                props: None,
                merge: Some(change),
                clip_index: None,
                stack: None,
                limits: None,
                main_joint_overrides: BTreeMap::new(),
            },
        );
        self.sync_working_pose();
    }

    fn record_slots(&mut self, method: &str, at: usize, remove: usize, insert: Vec<LayerStack>,
                    active: Option<usize>, prop_tracks: Option<Vec<Vec<crate::motion_ops::PropTrack>>>) {
        self.history.record(format!("MCP {method}"), HistorySnapshot {
            merge: Some(ClipMerge { replaced: Vec::new(), tail: insert, keep: at + remove, active, prop_tracks }),
            clip_index: Some(at),
            stack: None,
            props: None,
            limits: None,
            main_joint_overrides: BTreeMap::new(),
        });
    }

    fn step_history(&mut self, undo: bool) -> Option<String> {
        let (label, mut snap) = self.history.take(undo)?;
        let reverse = if let Some((xyz, anatomical)) = &mut snap.limits {
            std::mem::swap(xyz, &mut self.joint_limits);
            std::mem::swap(anatomical, &mut self.anatomical_joint_limits);
            self.use_own_limits();
            snap
        } else if let Some(props) = &mut snap.props {
            std::mem::swap(props, &mut self.props);
            let target = snap
                .clip_index
                .or(self.active_stack)
                .filter(|&i| i < self.stacks.len());
            if let (Some(stack), Some(idx)) = (&mut snap.stack, target) {
                std::mem::swap(stack, &mut self.stacks[idx]);
                self.sync_working_pose();
            }
            snap
        } else if let Some(change) = &mut snap.merge {
            if let Some(at) = snap.clip_index {
                change.swap_slots(at, &mut self.stacks, &mut self.active_stack, &mut self.props);
            } else if change.prop_tracks.is_some() {
                change.apply_with_props(&mut self.stacks, &mut self.active_stack, self.props.iter_mut().map(|p| &mut p.tracks));
            } else {
                // Generating a new take in the same slot leaves its prop keys intact.
                change.apply(&mut self.stacks, &mut self.active_stack);
            }
            self.sync_working_pose();
            snap
        } else {
            let target = snap
                .clip_index
                .or(self.active_stack)
                .filter(|&i| i < self.stacks.len());
            let reverse = target
                .map(|i| self.snapshot_clip(i))
                .unwrap_or_else(|| self.snapshot());
            self.restore(snap);
            if let (Some(idx), Some(previous)) = (target, reverse.stack.as_ref()) {
                if let Some(current) = self.stacks.get_mut(idx) {
                    current.retain_lock_history(previous, &label, undo, true);
                }
            }
            reverse
        };
        self.history.put_back(undo, label.clone(), reverse);
        Some(label)
    }

    pub fn undo(&mut self) -> Option<String> {
        self.step_history(true)
    }

    pub fn redo(&mut self) -> Option<String> {
        self.step_history(false)
    }

    pub fn resolve_bone(&self, val: &Value) -> Result<usize, String> {
        let model = self
            .model
            .as_ref()
            .ok_or_else(|| "로드된 모델이 없습니다.".to_string())?;
        if let Some(i) = val.as_u64() {
            let idx = i as usize;
            if idx < model.skeleton.bones.len() {
                return Ok(idx);
            }
            return Err(format!("범위를 벗어난 본 인덱스: {idx}"));
        }
        if let Some(s) = val.as_str() {
            return model
                .skeleton
                .find_bone_by_name(s)
                .ok_or_else(|| format!("본을 찾을 수 없습니다: {s}"));
        }
        self.selected_bone
            .ok_or_else(|| "본 이름/인덱스가 없고 선택된 본도 없습니다.".to_string())
    }

    pub fn resolve_bone_filter(&self, params: &Value) -> Result<Option<Vec<usize>>, String> {
        let Some(arr) = params["bones"].as_array() else {
            return Ok(None);
        };
        let mut out = Vec::with_capacity(arr.len());
        for v in arr {
            out.push(self.resolve_bone(v)?);
        }
        Ok(Some(out))
    }

    /// The bones named in `bone` or `bones`; `None` when neither is given.
    fn resolve_bone_or_bones(&self, params: &Value) -> Result<Option<Vec<usize>>, String> {
        match &params["bone"] {
            Value::Null => self.resolve_bone_filter(params),
            b => Ok(Some(vec![self.resolve_bone(b)?])),
        }
    }

    /// A bone, or `prop_tip` for the tip of the weapon: the bone it goes with and the point in its space.
    fn resolve_moving_point(&self, val: &Value) -> Result<(usize, Vec3), String> {
        match self.resolve_bone(val) {
            Err(_) if val == "prop_tip" => self
                .weapon_ends()?
                .map(|(bone, tip, _)| (bone, tip))
                .ok_or_else(|| "prop_tip을 쓰려면 먼저 attach_prop으로 무기를 붙이세요.".to_string()),
            bone => Ok((bone?, Vec3::ZERO)),
        }
    }

    /// The prop that counts as the weapon (see `pick_weapon`).
    fn grip_bone(&self) -> Option<usize> {
        let skel = &self.model.as_ref()?.skeleton;
        pick_weapon(skel, self.props.iter().map(|p| (p.socket_bone, p.visible))).map(|i| self.props[i].socket_bone)
    }

    fn joint_settings(&mut self, params: &Value, set: bool) -> Result<Value, String> {
        let b = self.resolve_bone(&params["bone"])?;
        let read = |s: &Self| crate::anatomy::limit_info(&s.model.as_ref().unwrap().skeleton, b, s.grip_bone(), Some(&s.working_pose));
        let info = read(self);
        if set {
            let name = info.bone_name.clone();
            let mut v = info.values();
            let mut changed = 0u8;
            let fields = ["bend_deg", "outside_deg", "reverse_deg", "inside_deg", "twist_deg", "reverse_twist_deg"];
            for (i, key) in fields.iter().enumerate() {
                if let Some(x) = params.get(*key) {
                    v[i] = x
                        .as_f64()
                        .filter(|n| (0.0..=180.0).contains(n))
                        .ok_or_else(|| format!("{key}: 0~180도 숫자가 필요합니다."))? as f32;
                    changed |= 1 << i;
                }
            }
            let action = params.get("mode").map_or(Some("edit"), Value::as_str);
            let next = match (action, changed) {
                (Some("reset"), 0) => None,
                (Some("free"), 0) => Some(crate::ik::AnatomicalJointLimit::from_values([180.; 6], 0)),
                (Some("edit"), 1..) => Some(info.edited(v, changed)),
                _ => return Err("edit에는 한도 숫자를, free와 reset에는 본만 지정하세요.".into()),
            };
            if self.anatomical_joint_limits.get(&name).copied() != next || next.is_none() && self.joint_limits.contains_key(&name) {
                self.history.record(
                    "관절 각도 제한",
                    HistorySnapshot {
                        limits: Some((self.joint_limits.clone(), self.anatomical_joint_limits.clone())),
                        props: None,
                        merge: None,
                        clip_index: None,
                        stack: None,
                        main_joint_overrides: BTreeMap::new(),
                    },
                );
                if let Some(a) = next {
                    self.anatomical_joint_limits.insert(name, a);
                } else {
                    self.anatomical_joint_limits.remove(&name);
                    self.joint_limits.remove(&name);
                }
                self.use_own_limits();
            }
        }
        let mut out = json!(read(self));
        out["enabled"] = json!(self.ik_limits);
        Ok(out)
    }

    fn weapon(&self) -> Result<Option<Weapon>, String> {
        let pick = self
            .model
            .as_ref()
            .and_then(|m| pick_weapon(&m.skeleton, self.props.iter().map(|p| (p.socket_bone, p.visible))));
        pick.map(|i| saved_prop_weapon(&self.props[i], self.model.as_ref().map(|m| &m.skeleton))).transpose()
    }

    /// The weapon as it is really held at any time, with the prop keys of the active clip.
    fn held_weapon(&self) -> Result<Option<HeldWeapon<'_>>, String> {
        let Some(i) = self.model.as_ref().and_then(|m| pick_weapon(&m.skeleton, self.props.iter().map(|p| (p.socket_bone, p.visible)))) else {
            return Ok(None);
        };
        self.held(i).map(Some)
    }

    fn held(&self, i: usize) -> Result<HeldWeapon<'_>, String> {
        let prop = &self.props[i];
        let raw = saved_prop_weapon(&SavedProp { local_offset: Transform::IDENTITY, ..prop.clone() }, None)?;
        let track = prop.tracks.iter().find(|t| Some(t.clip) == self.active_stack && t.bone.is_none());
        Ok(HeldWeapon { prop, track, tip: raw.tip, butt: raw.butt })
    }

    /// `(socket bone, tip, butt)` of the weapon.
    fn weapon_ends(&self) -> Result<Option<(usize, Vec3, Vec3)>, String> {
        Ok(self.weapon()?.map(|w| (w.bone, w.tip, w.butt)))
    }

    /// The clips in short, so that a call that changes them need not be followed by `get_scene_info`.
    fn clip_list(&self) -> Vec<Value> {
        self.stacks.iter().enumerate().map(|(i, s)| json!({ "index": i, "name": s.base.name, "duration": s.duration() })).collect()
    }

    /// The clips an export call asks for in `clips` (index or name; all when absent), and what they are.
    fn clips_to_export(&self, params: &Value) -> Result<(Vec<LayerStack>, Vec<Value>), String> {
        let chosen = self.chosen_clips(params)?;
        let all = self.clip_list();
        Ok((chosen.iter().map(|&i| self.stacks[i].clone()).collect(), chosen.iter().map(|&i| all[i].clone()).collect()))
    }

    fn chosen_clips(&self, params: &Value) -> Result<Vec<usize>, String> {
        let chosen: Vec<usize> = match params["clips"].as_array() {
            None => (0..self.stacks.len()).collect(),
            Some(list) => list
                .iter()
                .map(|v| {
                    let i = match v.as_str() {
                        Some(name) => {
                            let mut same = (0..self.stacks.len()).filter(|&i| self.stacks[i].base.name == name);
                            let first = same.next();
                            if same.next().is_some() {
                                return Err(format!("clips: 이름이 {v}인 클립이 여러 개입니다. 번호로 고르세요. 있는 클립: {}", json!(self.clip_list())));
                            }
                            first
                        }
                        None => v.as_u64().map(|i| i as usize).filter(|&i| i < self.stacks.len()),
                    };
                    i.ok_or_else(|| format!("clips: 없는 클립입니다: {v}. 있는 클립: {}", json!(self.clip_list())))
                })
                .collect::<Result<_, _>>()?,
        };
        if chosen.is_empty() && !self.stacks.is_empty() {
            return Err("clips가 비어 있습니다. 내보낼 클립의 번호나 이름을 하나 이상 주세요.".to_string());
        }
        Ok(chosen)
    }

    /// Adds the new length to `out` when a key went past the clip's end: usually a mistyped time.
    fn note_longer_clip(&self, before: Option<f64>, mut out: Value) -> Value {
        if let (Some(a), Some(b)) = (before, self.current_stack().map(|s| s.duration())) {
            if b > a + KEY_EPS {
                out["clip_extended"] = json!(format!("키가 클립 끝을 넘어가 길이가 {a:.2}초에서 {b:.2}초로 늘었습니다. 실수라면 undo 하세요."));
            }
        }
        out
    }

    fn props_info(&self) -> Vec<Value> {
        let name = |b: usize| self.model.as_ref().and_then(|m| m.skeleton.bones.get(b)).map(|b| b.name.as_str());
        self.props
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let skel = self.model.as_ref().map(|m| &m.skeleton);
                let w = saved_prop_weapon(p, skel).ok().filter(|w| w.edge.is_some());
                let edge = w.and_then(|w| w.edge);
                json!({ "index": i, "source": p.source, "bone": name(p.socket_bone), "visible": p.visible,
                    "blade_edge": edge, "blade_edge_local": edge.and_then(|e| local_edge(p, e)),
                    "double_edged": w.map(|w| w.double_edged), "tip_end": p.tip_end, "grip_range": p.grip_range,
                    "grip_edge_side": skel.and_then(|s| w.and_then(|w| w.grip_edge_side(s))) })
            })
            .collect()
    }

    /// Makes a composed clip the active one. The same name again replaces the last attempt.
    fn place_composed(&mut self, base: Option<usize>, clip: Clip, method: &str) -> (usize, f64) {
        let duration = clip.duration;
        let same = base.and_then(|b| (0..self.stacks.len()).find(|&i| i != b && self.stacks[i].base.name == clip.name));
        let idx = same.unwrap_or(self.stacks.len());
        let mut new = LayerStack::from_base(clip);
        if matches!(method, "compose_motion" | "refine_motion" | "make_gait") {
            // Copy the pair atomically. A named replacement retains its own lock.
            if let Some(source) = same.into_iter().chain(base).filter_map(|i| self.stacks.get(i))
                .find(|st| st.motion_style.is_some() || st.slash_intent.is_some()) {
                new.motion_style.clone_from(&source.motion_style);
                new.slash_intent.clone_from(&source.slash_intent);
                new.production_intent.clone_from(&source.production_intent);
                new.receipt = production::carry_receipt(source.receipt);
                new.keep_loop();
            }
            // Undo can leave the source unlocked with a binding audit trail.
            // Keep both lineages when regenerating an existing named take.
            if let Some(source) = base.and_then(|i| self.stacks.get(i)) {
                new.lock_history.clone_from(&source.lock_history);
            }
            if let Some(target) = same.and_then(|i| self.stacks.get(i)) {
                let shared = new.lock_history.iter().zip(&target.lock_history)
                    .take_while(|(a, b)| a == b).count();
                new.lock_history.extend_from_slice(&target.lock_history[shared..]);
            }
            // A refined attack is still that attack, and so is a take made under its intent.
            if let Some(source) = base.and_then(|i| self.stacks.get(i)).filter(|_| method == "refine_motion" || new.production_intent.is_some()) {
                new.descend_from(source);
            }
        }
        let (replaced, tail) = match same {
            Some(i) => (vec![(i, new)], Vec::new()),
            None => (Vec::new(), vec![new]),
        };
        let mut change = ClipMerge {
            replaced, tail, keep: self.stacks.len(), active: Some(idx), prop_tracks: None,
        };
        change.apply(&mut self.stacks, &mut self.active_stack);
        self.history.record(
            format!("MCP {method}"),
            HistorySnapshot {
                merge: Some(change),
                props: None,
                clip_index: None,
                stack: None,
                limits: None,
                main_joint_overrides: BTreeMap::new(),
            },
        );
        self.play_time = 0.0;
        self.sync_working_pose();
        (idx, duration)
    }

    fn read_goals(&self, params: &Value) -> Result<Goals, String> {
        let list = |v: &Value| v.as_array().map(|a| a.iter().filter_map(|x| x.as_f64().map(|x| x as f32)).collect::<Vec<_>>());
        let mut goals = Goals::default();
        for h in params["hits"].as_array().into_iter().flatten() {
            let time = |k: &str| h[k].as_f64().ok_or_else(|| format!("hits: {k}(초)가 필요합니다."));
            let (from, until) = (time("from")?, time("until")?);
            if until <= from {
                return Err("hits: until은 from보다 커야 합니다.".to_string());
            }
            goals.hits.push(Hit {
                from,
                until,
                angles: list(&h["angles"]).unwrap_or_else(|| vec![0.0]),
                distances: list(&h["distances"]).ok_or("hits: distances(m) 배열이 필요합니다.")?,
                part: h["part"].as_f64().unwrap_or(0.35).clamp(0.02, 1.0) as f32,
                radius: h["radius"].as_f64().unwrap_or(0.1) as f32,
                thrust: h["thrust"].as_bool().unwrap_or(false),
                height: list(&h["height"]).filter(|v| v.len() == 2).map(|v| [v[0], v[1]]),
            });
        }
        Ok(goals)
    }

    /// Overlays and poses always sample the same clip.
    pub fn capture_overlay(&self, params: &Value) -> Result<crate::overlay::CaptureOverlay, String> {
        let clip = crate::overlay::capture_clip(params, self.active_stack, &self.stacks)?;
        let (Some(model), Some(stack)) = (self.model.as_ref(), clip.and_then(|i| self.stacks.get(i))) else {
            return Ok(Default::default());
        };
        crate::overlay::capture_overlay(&model.skeleton, stack, self.weapon_ends()?, params)
    }

    /// The character's own thickness and whatever `keep_clear` lists, for the overlap check.
    fn read_solids(&self, params: &Value) -> Result<Solids, String> {
        let mut solids = self.model.as_ref().map(Solids::from_model).unwrap_or_default();
        for g in params["keep_clear"].as_array().into_iter().flatten() {
            let path = g["path"].as_str().ok_or("keep_clear: path(방패 등 모델 파일)가 필요합니다.")?;
            let (min, max) = load_model(Path::new(path)).map_err(|e| e.to_string())?.compute_bounds();
            solids.held.push(Guard { bone: self.resolve_bone(&g["bone"])?, local: prop_offset(g).to_mat4(), min, max });
        }
        Ok(solids)
    }

    /// Says that attached props are not in an exported file; `None` when there are none.
    fn props_left_out(&self) -> Option<String> {
        (!self.props.is_empty()).then(|| {
            format!("붙여 둔 소품 {}개는 파일에 들어가지 않습니다. 게임에서 같은 본에 무기를 붙이세요. 자리는 get_scene_info의 props에 있습니다.", self.props.len())
        })
    }

    /// A plan that says where the enemy is gets read back against it at once.
    fn read_back(&mut self, plan: &Value) -> Option<Value> {
        let target = plan.get("target").filter(|t| !t.is_null())?;
        self.execute_rpc("review_intent", &json!({ "target": target, "weapon_end": plan["weapon_end"], "cut_edge": plan["cut_edge"] })).ok()
    }

    /// Scores the active clip as a melee attack against the professional reference.
    fn score_active(&self, params: &Value) -> Result<Value, String> {
        let model = self
            .model
            .as_ref()
            .ok_or_else(|| "로드된 모델이 없습니다.".to_string())?;
        let stack = self
            .current_stack()
            .ok_or_else(|| "활성 클립이 없습니다.".to_string())?;
        let butt = params["weapon_end"].as_str() == Some("butt");
        let weapon = self.weapon_ends()?.map(|(b, tip, end)| (b, if butt { end } else { tip }));
        let motion = motion_from_stack(&model.skeleton, stack, weapon)?;
        let frame = |k: &str| params[k].as_f64().map(|t| (t * crate::quality::FPS).round() as usize);
        let hit = frame("hit_start").zip(frame("hit_end"));
        let report = score_motion(&motion, hit, &reference()).ok_or_else(|| {
            "공격 동작으로 읽을 수 없습니다. 타격 앞에 0.2초, 뒤에 0.15초 이상이 필요합니다. 클립이 시작하자마자 무기가 빠르게 움직이면 앞 시간이 없는 것으로 봅니다. 느린 준비를 넣으세요.".to_string()
        })?;
        let mut out = serde_json::to_value(report).map_err(|e| e.to_string())?;
        // The clip is read at this rate, so every frame number above is counted in it.
        out["frames_at_fps"] = json!(crate::quality::FPS);
        Ok(out)
    }

    /// `limits`, the attached weapon and `start_time`/`end_time` as the body-limit calls take them.
    fn body_limit_params(&self, params: &Value) -> Result<BodyLimitParams, String> {
        let weapon = self.weapon()?;
        let dur = self.current_stack().map_or(0.0, |s| s.duration());
        let range = (params["start_time"].is_number() || params["end_time"].is_number())
            .then(|| (params["start_time"].as_f64().unwrap_or(0.0), params["end_time"].as_f64().unwrap_or(dur)));
        Ok((BodyLimits::with_overrides(&params["limits"])?, weapon, range))
    }

    fn check_body_active(&self, params: &Value) -> Result<Value, String> {
        let (lim, weapon, range) = self.body_limit_params(params)?;
        let model = self
            .model
            .as_ref()
            .ok_or_else(|| "로드된 모델이 없습니다.".to_string())?;
        let stack = self
            .current_stack()
            .ok_or_else(|| "활성 클립이 없습니다.".to_string())?;
        let (times, poses) = sample_stack(&model.skeleton, stack, range);
        let mut out = serde_json::to_value(check_body(&model.skeleton, &times, &poses, &lim, weapon)?).map_err(|e| e.to_string())?;
        out["policy"] = json!("project overrides > body defaults > local XYZ");
        let skel = &model.skeleton;
        let missing: Vec<_> = ["Hips","Neck","Head","Hand_L","Hand_R","UpperArm_L","UpperArm_R","LowerArm_L","LowerArm_R",
            "UpperLeg_L","UpperLeg_R","LowerLeg_L","LowerLeg_R","Foot_L","Foot_R"].into_iter()
            .filter(|r| crate::motion_ops::bone_for_role(skel,r).is_none()).collect();
        out["missing_roles"] = json!(missing);
        if !missing.is_empty() {
            out["partial_rig"] = json!(true);
        }
        // Real motion capture breaks the "rig" readings too: `counts` says how many there are.
        if params["show_rig"].as_bool() != Some(true) {
            if let Some(findings) = out["findings"].as_array_mut() {
                findings.retain(|f| f["kind"] != "rig");
            }
        }
        if params["show_limits"].as_bool() == Some(true) {
            out["anatomical_joint_limits"] = json!(self.anatomical_joint_limits);
            out["joint_limits"] = json!(self.joint_limits);
            out["limits"] = serde_json::to_value(&lim).map_err(|e| e.to_string())?;
        }
        Ok(out)
    }

    /// Recomputes the `자동 보정` layer of clip `idx` from what is under it (see [`refresh_auto_fix`]).
    pub fn refresh_auto_fix_at(&mut self, idx: usize) -> Option<AutoFixReport> {
        let model = self.model.as_ref()?;
        let stack = self.stacks.get_mut(idx)?;
        let hulls = model.compute_bone_local_hulls();
        let report = refresh_auto_fix(&model.skeleton, stack, Some(&hulls), self.colliders.as_deref().unwrap_or(&[]));
        self.sync_working_pose();
        Some(report)
    }

    pub fn execute_rpc(&mut self, method: &str, params: &Value) -> Result<Value, String> {
        self.execute_inner(method, params, false, false)
    }

    /// Live expert edits must not restart a correction owned by the simple UI.
    pub fn execute_rpc_in_mode(&mut self, method: &str, params: &Value, expert: bool) -> Result<Value, String> {
        if method == "analyze_manifold" { return self.manifold_detail(params, false); }
        self.execute_inner(method, params, expert, false)
    }

    fn execute_inner(&mut self, method: &str, params: &Value, expert: bool, contracted: bool) -> Result<Value, String> {
        self.use_own_limits();
        if matches!(method, "get_joint_limit" | "set_joint_limit") {
            return self.joint_settings(params, method == "set_joint_limit");
        }
        // Prop edits are independent of character layers, including automatic corrections.
        if matches!(method, "attach_prop" | "detach_prop" | "set_prop_transform" | "set_prop_bone_pose") {
            let previous = self.props.clone();
            let result = self.run_tool(method, params)?;
            if previous != self.props {
                self.history.record(
                    format!("MCP {method}"),
                    HistorySnapshot {
                        props: Some(previous),
                        clip_index: None,
                        stack: None,
                        merge: None,
                        limits: None,
                        main_joint_overrides: BTreeMap::new(),
                    },
                );
            }
            return Ok(result);
        }
        if matches!(method, "undo" | "redo" | "load_model" | "open_project") {
            return self.run_tool(method, params);
        }
        let (old_count, old_active) = (self.stacks.len(), self.active_stack);
        // Quality polish tools manage their own layers independently and must never delete or rewrite `자동 보정`.
        let is_quality_tool = method == "evaluate_motion_quality"
            || method == "motion_quality"
            || crate::motion_quality::QualityOp::from_tool_name(method).is_some();
        // With auto fix on, the old fix layer would cover an edit: hide it while editing, then recompute it.
        let fixing = self
            .active_stack
            .filter(|&i| self.stacks.get(i).is_some_and(|s| s.auto_fix.enabled))
            // These tools read the base pose and write a different clip. Never
            // refresh, remove or mute the base's own corrections in the process.
            .filter(|_| !is_quality_tool && !matches!(method, "lock_slash" | "lock_motion_style" | "submit_production_intent" | "undo" | "redo" | "set_auto_fix" | "get_auto_fix" | "isolate_items"
                | "compose_motion" | "refine_motion" | "make_gait" | "new_clip" | "export_notifies"
                | "rename_clip" | "duplicate_clip" | "delete_clip" | "select_clip"));
        // Only restore a layer this call actually hid. Bypass and solo can
        // already have disabled the correction before the RPC started.
        let muted = fixing.filter(|&i| AUTO_FIX_MUTED_EDITS.contains(&method)
            && self.stacks[i].auto_fix_layer_index().is_some_and(|li| self.stacks[i].layers[li].enabled));
        let previous_time = self.play_time;
        if let Some(i) = muted {
            self.stacks[i].set_auto_fix_muted(true);
            self.sync_working_pose();
        }
        // Only explicit readers bypass ownership checks. Each batch member enters here
        // separately. Editors already retain the exact before-images for undo, including
        // all replaced slots in a ClipMerge. Never compare unrelated clips by position.
        let read_only = matches!(method,
            "get_bone_pose" | "get_scene_info" | "sample_bone_curve" | "list_keys"
            | "get_production_status" | "validate_motion" | "validate_slash"
            | "get_auto_fix" | "list_markers" | "list_presets" | "list_motion_styles"
            | "list_constraints" | "list_morphs" | "get_main_joints" | "get_prop_bones"
            | "get_key_tangent" | "check_loop" | "analyze_dynamics" | "analyze_upper_body"
            | "check_body_limits" | "review_motion" | "review_attack" | "score_motion"
            | "preview_motion_style" | "attack_profile" | "read_pose_as_plan" | "review_intent"
        );
        let compare_managed = !read_only && !is_quality_tool
            && !matches!(
                method,
                "undo"
                    | "redo"
                    | "set_layer_weight"
                    | "isolate_items"
                    | "open_project"
                    | "load_model"
                    | "load_anim"
                    | "new_clip"
                    | "select_clip"
                    | "delete_clip"
                    | "duplicate_clip"
                    | "rename_clip"
                    | "select_layer"
                    | "add_layer"
                    | "delete_layer"
                    | "create_room"
                    | "close_room"
                    | "merge_room_clips"
                    | "save_project"
                    | "save_anim_preset"
                    | "save_mesh_preset"
            );
        let history = self.history.begin_edit();
        let mut out = if contracted && matches!(method, "compose_motion" | "refine_motion" | "make_gait") {
            self.run_method_inner(method, params, true)
        } else {
            self.run_tool(method, params)
        };
        let mut pending = self.history.end_edit(history);
        if out.is_ok() && compare_managed {
            if let Some((_, before)) = &pending {
                let single = before.clip_index.zip(before.stack.as_ref());
                let replaced = before.merge.iter().flat_map(|m| &m.replaced).map(|(i, st)| (*i, st));
                for (i, prev) in single.into_iter().chain(replaced) {
                    if let Some(st) = self.stacks.get_mut(i) {
                        st.detach_modified_managed_quality(prev);
                    }
                }
            }
        }
        // Compare the same visibility state on both sides before refreshing auto fix.
        // Repeating a command must not trigger a fresh correction or steal redo.
        let changed = |s: &HistorySnapshot, session: &Self| {
            s.merge.is_some() || s.limits.is_some()
                || s.props.as_ref().is_some_and(|p| *p != session.props)
                || s.stack.as_ref() != s.clip_index.and_then(|i| session.stacks.get(i))
                || s.main_joint_overrides != session.main_joint_overrides
        };
        let edited = pending.as_ref().is_some_and(|(_, s)| changed(s, self));
        if let (Some(_), Some((_, snap))) = (muted, &mut pending) {
            if let Some(st) = &mut snap.stack {
                st.set_auto_fix_muted(false);
            }
        }
        match fixing {
            Some(i) if out.is_ok() && edited && pending.as_ref().is_some_and(|(_, s)| s.merge.is_none() && s.clip_index == Some(i)) => {
                if expert && self.stacks.get(i).is_some_and(|st| !st.auto_fix.expert_enabled) {
                    if let Some(li) = self.stacks[i].auto_fix_layer_index() {
                        self.stacks[i].remove_layer(li);
                        self.sync_working_pose();
                    }
                } else if let (Some(report), Ok(Value::Object(o))) = (self.refresh_auto_fix_at(i), out.as_mut()) {
                    o.insert("auto_fix".into(), json!(report.summary_ko()));
                }
            }
            _ => {
                if let Some(i) = muted {
                    self.stacks[i].set_auto_fix_muted(false);
                    self.sync_working_pose();
                }
            }
        }
        if out.is_err() && method == "set_bone_pose" && self.play_time != previous_time {
            self.play_time = previous_time;
            self.sync_working_pose();
        }
        // A draft stays editable even if it cannot be finalized. Use the
        // evaluated clip and the locked brief, never the new plan's target.
        let slash = self.current_stack().is_some_and(|s| s.slash_intent.is_some());
        if matches!(method, "compose_motion" | "refine_motion" | "make_gait")
            && (slash || self.current_stack().is_some_and(|s| s.motion_style.is_some()))
        {
            if let Ok(result) = &mut out {
                let mut gate = self.motion_verdict(false, &json!({}))
                    .unwrap_or_else(|e| json!({"status":"unverified","blocking_count":1,
                        "issues":[{"code":"validation","severity":"UNVERIFIED","blocking":true,"message":e}]}));
                // Solver hints describe the plan and can become stale on
                // hand edits. Keep them in the draft response only.
                if let Some(hints) = result["report"]["warnings"].as_array() {
                    if let Some(issues) = gate["issues"].as_array_mut() {
                        issues.extend(hints.iter().map(|m| json!({"code":"compose","severity":"P3","blocking":false,"message":m})));
                    }
                }
                if slash { result["slash_validation"] = json!({"status":gate["status"],"blocking_count":gate["blocking_count"]}); }
                result["motion_validation"] = gate;
            }
        }
        if out.is_err() {
            if let Some((_, snap)) = pending {
                if snap.stack.is_some() {
                    self.restore(snap);
                }
            }
            // A validation error after ensure_active_stack must not leave a new clip.
            if self.stacks.len() > old_count {
                self.stacks.truncate(old_count);
                self.active_stack = old_active;
                self.play_time = previous_time;
                self.sync_working_pose();
            }
        } else if self.stacks.len() > old_count && pending.as_ref().is_none_or(|(_, s)| s.merge.is_none()) {
            // An implicit first clip and its first edit are one operation.
            self.record_slots(method, old_count, self.stacks.len() - old_count, Vec::new(), old_active, None);
        } else if let Some((label, snap)) = pending.filter(|(_, s)| changed(s, self)) {
            self.history.record(label, snap);
        }
        out
    }

    fn run_tool(&mut self, method: &str, params: &Value) -> Result<Value, String> {
        // Every automated path (MCP and the window's RPC) ends here. The GUI menus call the exporters directly.
        match self.production_export(method, params)? {
            Some(done) => Ok(done),
            None => self.run_method(method, params),
        }
    }

    fn run_method(&mut self, method: &str, params: &Value) -> Result<Value, String> {
        self.run_method_inner(method, params, false)
    }

    fn run_method_inner(&mut self, method: &str, params: &Value, contracted: bool) -> Result<Value, String> {
        match method {
            "submit_production_intent" => self.submit_production_intent(params),
            "run_production_checks" => self.run_production_checks(params),
            "get_production_status" => Ok(self.production_status()),
            "set_auto_fix" => self.cmd_set_auto_fix(params),
            "get_auto_fix" => self.cmd_get_auto_fix(),
            "get_scene_info" => self.cmd_get_scene_info(params),
            "load_model" => self.cmd_load_model(params),
            "load_anim" => self.cmd_load_anim(params),
            "open_project" => self.cmd_open_project(params),
            "save_project" => self.cmd_save_project(params),
            "set_time" => self.cmd_set_time(params),
            "select_bone" => self.cmd_select_bone(params),
            "get_bone_pose" => self.cmd_get_bone_pose(params),
            "set_bone_pose" => self.cmd_set_bone_pose(params),
            "analyze_upper_body" | "polish_upper_body" | "pose_upper_body" => self.cmd_upper_body(method, params),
            "solve_ik" => self.cmd_solve_ik(params),
            "add_layer" => self.cmd_add_layer(params),
            "set_layer_weight" => self.cmd_set_layer_weight(params),
            "select_layer" => self.cmd_select_layer(params),
            "delete_layer" => self.cmd_delete_layer(params),
            "delete_keys" => self.cmd_delete_keys(params),
            "reduce_keys" => self.cmd_reduce_keys(params),
            "extract_root_motion" => self.cmd_extract_root_motion(),
            "bake_layers" => self.cmd_bake_layers(),
            "pin_bone_range" => self.cmd_pin_bone_range(params),
            "snap_to_floor" => self.cmd_snap_to_floor(params),
            "align_bone" => self.cmd_align_bone(params),
            "mirror_pose" => self.cmd_mirror_pose(params),
            "smooth_range" => self.cmd_smooth_range(params),
            "fix_flips" => self.cmd_fix_flips(),
            "trim_clip" => self.cmd_trim_clip(params),
            "isolate_items" => self.cmd_isolate_items(params),
            "edit_curves" => self.cmd_edit_curves(params),
            "set_interpolation" => self.cmd_set_interpolation(params),
            "list_keys" => self.cmd_list_keys(params),
            "set_key_kind" => self.cmd_set_key_kind(params),
            "retime_segments" => self.cmd_retime_segments(params),
            "check_loop" => self.cmd_check_loop(),
            "make_seamless_loop" => self.cmd_make_seamless_loop(params),
            "make_in_place" => self.cmd_make_in_place(params),
            "undo" => self.cmd_undo(),
            "redo" => self.cmd_redo(),
            "export_glb" => self.cmd_export_glb(params),
            "export_fbx" => self.cmd_export_fbx(params),
            "list_presets" => self.cmd_list_presets(),
            "save_mesh_preset" => self.cmd_save_mesh_preset(params),
            "save_anim_preset" => self.cmd_save_anim_preset(params),
            "apply_anim_preset" => self.cmd_apply_anim_preset(params),
            "auto_foot_lock" => self.cmd_auto_foot_lock(params),
            "retarget_anim" => self.cmd_retarget_anim(params),
            "stitch_clips" => self.cmd_stitch_clips(params),
            "bake_spring_physics" => self.cmd_bake_spring_physics(params),
            "keep_above_floor" => self.cmd_keep_above_floor(params),
            "make_gait" => self.cmd_make_gait(method, params, contracted),
            "hold_with_both_hands" => self.cmd_hold_with_both_hands(params),
            "new_clip" => self.cmd_new_clip(method, params),
            "select_clip" => self.cmd_select_clip(params),
            "delete_clip" => self.cmd_delete_clip(method, params),
            "duplicate_clip" => self.cmd_duplicate_clip(method, params),
            "rename_clip" => self.cmd_rename_clip(params),
            "sample_bone_curve" => self.cmd_sample_bone_curve(params),
            "copy_range" => self.cmd_copy_range(params),
            "compose_motion" => self.cmd_compose_motion(method, params, contracted),
            "refine_motion" => self.cmd_refine_motion(method, params, contracted),
            "score_motion" => self.score_active(params),
            "review_motion" => crate::motion_review::review(self, params),
            "preview_attack" => self.cmd_preview_attack(params),
            "attack_profile" => crate::attack::profile(self, params),
            "lock_slash" => self.lock_slash(params),
            "list_motion_styles" => Ok(crate::motion_style::catalog()),
            "preview_motion_style" => crate::motion_style::preview(params),
            "lock_motion_style" => self.lock_motion_style(params),
            "analyze_manifold" => self.manifold_detail(params, true),
            "validate_motion" => self.cmd_validate_motion(params),
            "finalize_motion" => self.motion_verdict(true, params),
            "validate_slash" | "finalize_slash" if self.current_stack().is_some_and(|s| s.slash_intent.is_some()) =>
                self.motion_verdict(method == "finalize_slash", params),
            "validate_slash" | "finalize_slash" => self.cmd_validate_slash(method, params),
            "review_attack" => crate::attack::review(self, params),
            "review_intent" => self.cmd_review_intent(params),
            "read_pose_as_plan" => self.cmd_read_pose_as_plan(params),
            "list_markers" => self.cmd_list_markers(),
            "add_marker" => self.cmd_add_marker(params),
            "check_body_limits" => self.check_body_active(params),
            "apply_body_limits" => self.cmd_apply_body_limits(params),
            "curl_fingers" => self.cmd_curl_fingers(params),
            "get_prop_bones" | "set_prop_transform" | "set_prop_bone_pose" => self.cmd_prop_pose(method, params),
            "attach_prop" => self.cmd_attach_prop(params),
            "detach_prop" => self.cmd_detach_prop(params),
            "set_key_ease" => self.cmd_set_key_ease(params),
            "set_key_tangent" => self.cmd_set_key_tangent(params),
            "get_key_tangent" => self.cmd_get_key_tangent(params),
            "fit_speed_bezier" => self.cmd_fit_speed_bezier(params),
            "apply_hitstop" => self.cmd_apply_hitstop(params),
            "offset_chain_keys" => self.cmd_offset_chain_keys(params),
            "push_pull_pose" => self.cmd_push_pull_pose(params),
            "bake_auto_twist" => self.cmd_bake_auto_twist(params),
            "list_constraints" => self.cmd_list_constraints(),
            "add_constraint" => self.cmd_add_constraint(params),
            "remove_constraint" => self.cmd_remove_constraint(params),
            "bake_constraints" => self.cmd_bake_constraints(params),
            "export_bvh" => self.cmd_export_bvh(params),
            "export_usda" => self.cmd_export_usda(params),
            "batch_export" => self.cmd_batch_export(params),
            "export_notifies" => self.cmd_export_notifies(params),
            "list_morphs" => self.cmd_list_morphs(params),
            "set_morph" => self.cmd_set_morph(params),
            "auto_blink" => self.cmd_auto_blink(params),
            "auto_lipsync" => self.cmd_auto_lipsync(params),
            "set_main_joint" => self.cmd_set_main_joint(params),
            "get_main_joints" => self.cmd_get_main_joints(params),
            "apply_finger_grip" => self.cmd_apply_finger_grip(params),
            "apply_chain_curve" => self.cmd_apply_chain_curve(params),
            "bake_auto_physics" => self.cmd_bake_auto_physics(params),
            "analyze_dynamics" => self.cmd_analyze_dynamics(params),
            "score_genre" => self.cmd_score_genre(params),
            "apply_style_transfer" => self.cmd_apply_style_transfer(params),
            "smart_inbetween" => self.cmd_smart_inbetween(params),
            "evaluate_motion_quality" => self.handle_evaluate_motion_quality(params),
            "motion_quality" => self.handle_motion_quality(None, params),
            "inertialize_transition" => {
                self.handle_motion_quality(Some(crate::motion_quality::QualityOp::Transition), params)
            }
            "warp_stride" => {
                self.handle_motion_quality(Some(crate::motion_quality::QualityOp::Stride), params)
            }
            "bake_weapon_grip_inertia" => {
                self.handle_motion_quality(Some(crate::motion_quality::QualityOp::Grip), params)
            }
            "warp_motion_target" => {
                self.handle_motion_quality(Some(crate::motion_quality::QualityOp::MotionWarp), params)
            }
            "warp_orientation" => {
                self.handle_motion_quality(Some(crate::motion_quality::QualityOp::OrientationWarp), params)
            }
            "warp_slope" => {
                self.handle_motion_quality(Some(crate::motion_quality::QualityOp::SlopeWarp), params)
            }
            "apply_procedural_lean" => {
                self.handle_motion_quality(Some(crate::motion_quality::QualityOp::Leaning), params)
            }
            "generate_hit_reaction" => {
                self.handle_motion_quality(Some(crate::motion_quality::QualityOp::HitReaction), params)
            }
            "bake_active_ragdoll" => {
                self.handle_motion_quality(Some(crate::motion_quality::QualityOp::ActiveRagdoll), params)
            }
            "apply_look_at" => {
                self.handle_motion_quality(Some(crate::motion_quality::QualityOp::LookAt), params)
            }
            "filter_motion_noise" => {
                self.handle_motion_quality(Some(crate::motion_quality::QualityOp::MotionFilter), params)
            }
            "balance_center_of_mass" => {
                self.handle_motion_quality(Some(crate::motion_quality::QualityOp::Balance), params)
            }
            "apply_breathing_layer" => {
                self.handle_motion_quality(Some(crate::motion_quality::QualityOp::Breathing), params)
            }
            _ => Err(format!("알 수 없는 RPC 메서드입니다: {method}")),
        }
    }

    fn resolve_quality_clip_index(&self, params: &Value) -> Result<usize, String> {
        if let Some(v) = params.get("clip_index") {
            if !v.is_null() {
                let idx = v
                    .as_u64()
                    .ok_or_else(|| "clip_index는 0 이상의 정수여야 합니다.".to_string())?
                    as usize;
                if idx >= self.stacks.len() {
                    return Err(format!(
                        "clip_index {idx}가 범위를 벗어났습니다(클립 {}개).",
                        self.stacks.len()
                    ));
                }
                return Ok(idx);
            }
        }
        self.active_stack
            .filter(|&i| i < self.stacks.len())
            .ok_or_else(|| "활성 클립이 없습니다.".to_string())
    }

    fn rebuilt_props(&self) -> Vec<crate::motion_ops::AttachedProp> {
        let store = PresetStore::new(PresetStore::default_root_dir());
        self.props
            .iter()
            .map(|p| p.rebuild(&store).unwrap_or_else(|_| p.stand_in()))
            .collect()
    }

    fn handle_evaluate_motion_quality(&self, params: &Value) -> Result<Value, String> {
        crate::tools::validate("evaluate_motion_quality", params)?;
        let model = self.model.as_ref().ok_or("로드된 모델이 없습니다.")?;
        let idx = self.resolve_quality_clip_index(params)?;
        let props = self.rebuilt_props();
        let proj = crate::project::AnimProject {
            version: crate::project::PROJECT_VERSION,
            model_path: self
                .model_path
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_default(),
            active_stack: self.active_stack,
            stacks: self.stacks.clone(),
            pose_library: self.pose_library.clone(),
            colliders: self.colliders.clone(),
            props: self.props.clone(),
            source_project: None,
            bone_edits: self.bone_edits.clone(),
            joint_limits: self.joint_limits.clone(),
            anatomical_joint_limits: self.anatomical_joint_limits.clone(),
            main_joint_overrides: self.main_joint_overrides.clone(),
            extra_fields: self.project_extra_fields.clone(),
        };
        crate::motion_quality::evaluate_clip_quality_with_project(
            model,
            &self.stacks[idx],
            &props,
            Some(&proj),
            Some(idx),
            params,
        )
    }

    fn handle_motion_quality(
        &mut self,
        op_override: Option<crate::motion_quality::QualityOp>,
        params: &Value,
    ) -> Result<Value, String> {
        use crate::motion_quality::{
            clear_quality_layers, compute_input_version, execute_quality_from_json_in_clip,
            is_managed_quality_layer, mute_quality_layers, quality_layers_summary,
            QualityVersionInput,
        };
        let (mode, op_opt, merged_params) = match op_override {
            None => crate::tools::normalize_and_validate_motion_quality(params)?,
            Some(op) => {
                crate::tools::validate(op.tool_name(), params)?;
                let m = params
                    .get("mode")
                    .and_then(Value::as_str)
                    .unwrap_or("apply")
                    .to_ascii_lowercase();
                (m, Some(op), params.clone())
            }
        };

        let model = self.model.as_ref().ok_or("로드된 모델이 없습니다.")?;
        let idx = self.resolve_quality_clip_index(&merged_params)?;

        if mode == "toggle_all" {
            let enabled = merged_params
                .get("enabled")
                .and_then(Value::as_bool)
                .unwrap_or_else(|| {
                    !quality_layers_summary(&self.stacks[idx])
                        .iter()
                        .any(|(_, on, _)| *on)
                });
            let would_toggle = self.stacks[idx]
                .layers
                .iter()
                .filter(|l| is_managed_quality_layer(l) && l.enabled != enabled)
                .count();
            let total = self.stacks[idx]
                .layers
                .iter()
                .filter(|l| is_managed_quality_layer(l))
                .count();
            let toggled = if would_toggle > 0 {
                if enabled {
                    let skel = model.skeleton.clone();
                    let rebuilt_props = self.rebuilt_props();
                    let colliders = self.colliders.clone().unwrap_or_default();
                    let mut candidate = self.stacks[idx].clone();
                    let (_, t) = crate::motion_quality::reactivate_managed_quality_layers(
                        &skel,
                        &mut candidate,
                        &rebuilt_props,
                        &colliders,
                        self.ik_limits,
                        Some(idx),
                        None,
                    )?;
                    self.record_clip_history(idx, "MCP Quality Toggle All");
                    self.stacks[idx] = candidate;
                    self.sync_working_pose();
                    t
                } else {
                    self.record_clip_history(idx, "MCP Quality Toggle All");
                    let (_, t) = mute_quality_layers(&mut self.stacks[idx]);
                    self.sync_working_pose();
                    t
                }
            } else {
                0
            };
            return Ok(json!({
                "mode": "toggle_all",
                "clip_index": idx,
                "enabled": enabled,
                "total_quality_layers": total,
                "toggled_count": toggled,
                "quality_layers": quality_layers_summary(&self.stacks[idx]),
            }));
        }
        if mode == "clear_all" {
            let has_managed = self.stacks[idx]
                .layers
                .iter()
                .any(is_managed_quality_layer);
            let removed = if has_managed {
                self.record_clip_history(idx, "MCP Clear Quality Layers");
                let r = clear_quality_layers(&mut self.stacks[idx]);
                self.sync_working_pose();
                r
            } else {
                0
            };
            return Ok(json!({
                "mode": "clear_all",
                "clip_index": idx,
                "removed_count": removed,
            }));
        }

        let op = op_opt.ok_or_else(|| "operation 파라미터가 필요합니다.".to_string())?;
        let props = self.rebuilt_props();
        let colliders = self.colliders.clone().unwrap_or_default();
        let room = params
            .get("scene")
            .and_then(Value::as_str)
            .unwrap_or(self.room_name.as_str());
        let version = compute_input_version(&QualityVersionInput {
            room_name: room,
            clip_index: idx,
            skeleton: &model.skeleton,
            stack: &self.stacks[idx],
            props: &props,
            colliders: &colliders,
            ik_limits: self.ik_limits,
            joint_limits: &self.joint_limits,
            anatomical_joint_limits: &self.anatomical_joint_limits,
            operation: op.as_str(),
            params: &merged_params,
        });

        if mode == "apply" {
            if let Some(expected) = merged_params.get("expected_version").and_then(Value::as_str) {
                if expected != version {
                    return Err(
                        "미리보기 이후 클립·모델·레이어·소품 또는 설정이 바뀌었습니다. 다시 미리보기한 뒤 적용하세요."
                            .to_string(),
                    );
                }
            }
        }

        let skel = model.skeleton.clone();
        let (new_stack, report) = execute_quality_from_json_in_clip(
            &skel,
            &self.stacks[idx],
            &props,
            &colliders,
            op,
            &merged_params,
            self.ik_limits,
            Some(idx),
        )?;

        let passed = report
            .get("passed")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let skipped = report.get("skipped_reason").is_some_and(|v| !v.is_null());
        if mode == "apply" && !passed {
            let reasons: Vec<&str> = report["failure_reasons"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            let detail = if reasons.is_empty() {
                "품질 기준 미달로 적용을 차단했습니다.".to_string()
            } else {
                reasons.join(" / ")
            };
            return Err(format!("품질 기준을 충족하지 못해 레이어 적용을 차단했습니다: {detail}"));
        }

        let changed = new_stack != self.stacks[idx];
        if mode == "apply" && changed {
            self.record_clip_history(idx, format!("MCP Quality: {}", op.as_str()));
            self.stacks[idx] = new_stack;
            self.sync_working_pose();
        }

        Ok(json!({
            "mode": mode,
            "operation": op.as_str(),
            "clip_index": idx,
            "input_version": version,
            "passed": passed,
            "skipped": skipped,
            "changed": changed,
            "apply_blocked": !passed,
            "result": report,
        }))
    }
}

/// `start_time` and `end_time` of a call that works on a stretch of the clip.
fn time_span(params: &Value) -> Result<(f64, f64), String> {
    let at = |k: &str| params[k].as_f64().ok_or_else(|| format!("{k}(초)이 필요합니다."));
    let (start, end) = (at("start_time")?, at("end_time")?);
    if end <= start {
        return Err(format!("end_time({end})은 start_time({start})보다 커야 합니다."));
    }
    Ok((start, end))
}

/// Which keys a call means: the one at `time`, those from `start_time` to `end_time` (either may be
/// left out), or all of them.
fn key_time_filter(params: &Value) -> impl Fn(f64) -> bool {
    let (from, to) = match params["time"].as_f64() {
        Some(t) => (t - KEY_EPS * 10.0, t + KEY_EPS * 10.0),
        None => {
            let a = params["start_time"].as_f64().unwrap_or(f64::NEG_INFINITY);
            let b = params["end_time"].as_f64().unwrap_or(f64::INFINITY);
            (a.min(b) - KEY_EPS, a.max(b) + KEY_EPS)
        }
    };
    move |t| t >= from && t <= to
}

/// `[x1, y1, x2, y2]` of a call, in `bezier`.
fn read_bezier(params: &Value) -> Result<Option<[f32; 4]>, String> {
    if params["bezier"].is_null() {
        return Ok(None);
    }
    let v: Vec<f32> = params["bezier"].as_array().into_iter().flatten().filter_map(Value::as_f64).map(|x| x as f32).collect();
    let bezier = <[f32; 4]>::try_from(v).map_err(|_| "bezier는 숫자 네 개 [x1,y1,x2,y2]여야 합니다.")?;
    Ok(Some(bezier))
}

fn read_ease(params: &Value, key: &str) -> Result<Option<EasePreset>, String> {
    params[key].as_str().map(|s| EasePreset::parse(s).ok_or_else(|| format!("알 수 없는 이징 프리셋입니다: {s}"))).transpose()
}

/// Name, group (0 = translation, 1 = rotation, 2 = scale) and axis of every channel a key can shape.
const CHANNELS: [(&str, u8, usize); 9] = [
    ("tx", 0, 0), ("ty", 0, 1), ("tz", 0, 2),
    ("rx", 1, 0), ("ry", 1, 1), ("rz", 1, 2),
    ("sx", 2, 0), ("sy", 2, 1), ("sz", 2, 2),
];

/// `channels` of a call: `tx`, or `t` for all three. All nine when left out.
fn read_channels(params: &Value) -> Result<Vec<(&'static str, u8, usize)>, String> {
    let Some(asked) = params["channels"].as_array() else { return Ok(CHANNELS.to_vec()) };
    let mut out = Vec::new();
    for c in asked {
        let name = c.as_str().unwrap_or("");
        let found: Vec<_> = CHANNELS.into_iter().filter(|(n, ..)| *n == name || n[..1] == *name).collect();
        if found.is_empty() {
            return Err(format!("모르는 채널입니다: {c}. t, r, s(세 축 모두) 또는 tx, ty, tz, rx, ry, rz, sx, sy, sz를 쓰세요."));
        }
        out.extend(found);
    }
    Ok(out)
}

/// A number for every axis, or `[x, y, z]`.
fn read_per_axis(params: &Value, key: &str) -> Result<[Option<f32>; 3], String> {
    let v = &params[key];
    let bad = || format!("{key}는 숫자 하나 또는 [x, y, z]여야 합니다.");
    if v.is_null() {
        return Ok([None; 3]);
    }
    if let Some(x) = v.as_f64() {
        return Ok([Some(x as f32); 3]);
    }
    let a = v.as_array().filter(|a| a.len() == 3 && a.iter().all(Value::is_number)).ok_or_else(bad)?;
    Ok([0, 1, 2].map(|i| a[i].as_f64().map(|x| x as f32)))
}

/// `[x, y, z, w]` as a rotation. Four zeros turn nowhere, and normalizing them would key a NaN.
fn unit_quat(a: &[Value], name: &str) -> Result<Quat, String> {
    let d = |i: usize| a[i].as_f64().unwrap_or(0.0) as f32;
    let q = Quat::from_xyzw(d(0), d(1), d(2), d(3));
    if !q.is_finite() || q.length_squared() < 1e-8 || !q.length_squared().is_finite() {
        return Err(format!("{name}의 길이가 0이거나 너무 큽니다. 돌리지 않으려면 [0, 0, 0, 1]을 쓰세요."));
    }
    Ok(q.normalize())
}

struct HeldWeapon<'a> {
    prop: &'a SavedProp,
    track: Option<&'a crate::motion_ops::PropTrack>,
    /// In the prop's own space.
    tip: Vec3,
    butt: Vec3,
}

impl HeldWeapon<'_> {
    /// `[tip, butt]` in the world, from the bone matrices at `time`.
    fn at(&self, world: &[glam::Mat4], time: f64) -> [Vec3; 2] {
        let offset = self.track.and_then(|t| crate::motion_ops::PropTrack::sample_keys(&t.keys, time)).unwrap_or(self.prop.local_offset);
        let m = world[self.prop.socket_bone] * offset.to_mat4();
        [m.transform_point3(self.tip), m.transform_point3(self.butt)]
    }

    /// The grip as a part of the way from the butt (0) to the tip (1), like `position_along_shaft`.
    fn grip(&self) -> Option<[f32; 2]> {
        let line = self.tip - self.butt;
        let axis = line.abs().max_position();
        let at = self.prop.grip_range?.map(|v| (v - self.butt[axis]) / line[axis]);
        Some([at[0].min(at[1]), at[0].max(at[1])])
    }
}

/// The bytes a prop is loaded from, `None` for a built-in one.
fn prop_file(source: &PropSource) -> Result<Option<Vec<u8>>, String> {
    let path = match source {
        PropSource::File(path) => PathBuf::from(path),
        PropSource::MeshPreset(id) => PresetStore::new(PresetStore::default_root_dir()).mesh_glb_path(id),
        PropSource::Builtin(_) => return Ok(None),
    };
    std::fs::read(&path).map(Some).map_err(|e| format!("붙인 소품 파일을 읽지 못했습니다: {} ({e})", path.display()))
}

/// A prop as a weapon, its points in the socket bone's space.
pub(crate) fn saved_prop_weapon(saved: &SavedProp, skel: Option<&crate::skeleton::Skeleton>) -> Result<Weapon, String> {
    // Reading the mesh takes far longer than posing with it, and refining a motion asks often.
    type MeshBounds = (Vec3, Vec3, Option<(Vec3, bool)>);
    static KNOWN: std::sync::Mutex<BTreeMap<String, MeshBounds>> = std::sync::Mutex::new(BTreeMap::new());
    // The bytes, not the date: a mesh replaced at the same path is another weapon.
    let mesh = {
        use std::hash::Hasher;
        let mut h = std::collections::hash_map::DefaultHasher::new();
        h.write(&prop_file(&saved.source)?.unwrap_or_default());
        h.finish()
    };
    let key = format!("{:?} {:?} {:?} {:?} {:?} {mesh:x}", saved.source, saved.local_offset, saved.blade_edge_local, saved.double_edged, saved.tip_end);
    let mut known = KNOWN.lock().unwrap_or_else(|e| e.into_inner());
    let (tip, butt, edge) = match known.get(&key) {
        Some(ends) => *ends,
        None => {
            let prop = saved.rebuild(&PresetStore::new(PresetStore::default_root_dir()))?;
            let (tip, butt) = crate::motion_ops::prop_ends(&prop);
            *known.entry(key).or_insert((tip, butt, crate::motion_ops::blade_edge_spec(&prop)))
        }
    };
    let bone = saved.socket_bone;
    let double_edged = edge.is_some_and(|s| s.1);
    let edge = edge.map(|(e, _)| {
        if double_edged && saved.blade_edge_local.is_none() && skel.and_then(|s| crate::compose::knuckle_axis(s, bone)).is_some_and(|axis| e.dot(axis) < 0.0) {
            -e
        } else {
            e
        }
    });
    Ok(Weapon { bone, tip, butt, edge, double_edged })
}

fn local_edge(prop: &SavedProp, edge: Vec3) -> Option<Vec3> {
    let scale = prop.local_offset.scale;
    if scale.abs().min_element() < 1e-8 {
        return prop.blade_edge_local;
    }
    ((prop.local_offset.rotation.inverse() * edge) / scale).try_normalize()
}

/// `[from, to]` in metres along the weapon.
fn read_grip_range(v: &Value) -> Result<Option<[f32; 2]>, String> {
    if v.is_null() {
        return Ok(None);
    }
    serde_json::from_value::<[f32; 2]>(v.clone()).ok().filter(|r| r[0].is_finite() && r[1].is_finite() && r[0] < r[1]).map(Some)
        .ok_or_else(|| "grip_range는 무기 긴 축 위의 [시작, 끝] 좌표(m)이고 시작이 끝보다 작아야 합니다.".to_string())
}

fn read_axis(v: &Value, name: &str) -> Result<Option<Vec3>, String> {
    let bad = format!("{name}는 +x, -x, +y, -y, +z, -z 또는 길이가 0이 아닌 [x,y,z]입니다.");
    let bad = bad.as_str();
    let edge = match v {
        Value::Null => return Ok(None),
        Value::String(s) => match s.as_str() {
            "+x" => Vec3::X, "-x" => -Vec3::X,
            "+y" => Vec3::Y, "-y" => -Vec3::Y,
            "+z" => Vec3::Z, "-z" => -Vec3::Z,
            _ => return Err(bad.into()),
        },
        Value::Array(a) if a.len() == 3 => {
            let n = |i: usize| a[i].as_f64().map(|x| x as f32).ok_or(bad);
            Vec3::new(n(0)?, n(1)?, n(2)?)
        }
        _ => return Err(bad.into()),
    };
    edge.try_normalize().map(Some).ok_or_else(|| bad.into())
}

/// Where a prop sits on its bone: `offset_translation`, `offset_rotation_deg` and `offset_scale`.
fn prop_offset(params: &Value) -> Transform {
    let v3 = |k: &str, d: f32| -> Vec3 {
        let at = |a: &Vec<Value>, i: usize| a[i].as_f64().unwrap_or(d as f64) as f32;
        params[k]
            .as_array()
            .filter(|a| a.len() == 3)
            .map_or(Vec3::splat(d), |a| Vec3::new(at(a, 0), at(a, 1), at(a, 2)))
    };
    let r = v3("offset_rotation_deg", 0.0);
    Transform::new(
        v3("offset_translation", 0.0),
        Quat::from_euler(EulerRot::XYZ, r.x.to_radians(), r.y.to_radians(), r.z.to_radians()),
        v3("offset_scale", 1.0),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ik::tests::humanoid_skeleton;

    /// A file of expressions alone moves no bone, which is no reason to warn, but a name the face lacks is told.
    #[test]
    fn loading_expressions_says_which_ones_the_face_has() {
        use crate::io::fbx_exporter::tests::{talking_body, talking_clip};
        let mut model = talking_body(1.0);
        let file = std::env::temp_dir().join(format!("animstudio_expressions_{}.fbx", std::process::id()));
        crate::io::export_fbx(&file, &model, &[talking_clip(None)], crate::io::FbxPreset::Unreal).unwrap();
        model.primitives.iter_mut().for_each(|p| p.morph_targets.retain(|m| m.name != "mouthSmile"));
        let mut s = AnimSession { model: Some(model), ..Default::default() };
        let out = s.execute_rpc("load_anim", &json!({ "path": file }));
        let _ = std::fs::remove_file(&file);
        let out = out.unwrap();
        assert!(out["morphs"].as_array().unwrap().contains(&json!("jawOpen")), "{out}");
        assert_eq!(out["morphs_not_on_model"], json!(["mouthSmile"]));
        assert!(out["warning"].is_null() && out["note"].is_null(), "{out}");
    }

    fn session() -> AnimSession {
        let skel = humanoid_skeleton();
        let mut clip = Clip::new_empty("Take", 2.0, 30.0);
        // pelvis walks +Z one metre over two seconds.
        for (t, z) in [(0.0, 0.0), (2.0, 1.0)] {
            let mut tf = skel.bones[2].rest_local;
            tf.translation.z = z;
            clip.set_bone_key(2, t, tf, 1e-4);
        }
        let model = Model {
            name: "t".into(),
            skeleton: skel,
            primitives: vec![],
            materials: vec![],
            clips: vec![],
            bounds_min: Vec3::ZERO,
            bounds_max: Vec3::ONE,
        };
        let mut s = AnimSession {
            model: Some(model),
            model_path: Some(PathBuf::from("t.glb")),
            stacks: vec![LayerStack::from_base(clip)],
            active_stack: Some(0),
            ..Default::default()
        };
        s.sync_working_pose();
        s
    }

    #[test]
    fn joint_limit_directions_history_and_invalid_input() {
        let mut s = session();
        let get = json!({"bone":"upperarm_l"});
        let initial = s.execute_rpc("get_joint_limit", &get).unwrap();
        assert_eq!(initial["swing_deg"], json!([180., 175., 60., 40.]));
        let changed = s.execute_rpc("set_joint_limit", &json!({"bone":"upperarm_l","twist_deg":10})).unwrap();
        assert_eq!(changed["swing_deg"], initial["swing_deg"]);
        assert_eq!(changed["twist_deg"], json!([10., 100.]));
        assert!(s.execute_rpc("set_joint_limit", &json!({"bone":"upperarm_l","inside_deg":181})).is_err());
        s.undo().unwrap();
        assert_eq!(s.execute_rpc("get_joint_limit", &get).unwrap(), initial);
        s.redo().unwrap();
        assert_eq!(s.execute_rpc("get_joint_limit", &get).unwrap(), changed);
        s.execute_rpc("set_joint_limit", &json!({"bone":"upperarm_l","mode":"free"})).unwrap();
        assert!(crate::ik::joint_limit_for("upperarm_l").is_none());
        s.execute_rpc("set_joint_limit", &json!({"bone":"upperarm_l","mode":"reset"})).unwrap();
        assert_eq!(s.execute_rpc("get_joint_limit", &get).unwrap(), initial);
    }

    #[test]
    fn local_joint_edits_preserve_legacy_axes_and_other_bones() {
        let mut s = session();
        let old: crate::ik::AnatomicalJointLimit = serde_json::from_value(json!({
            "bend_deg":100,"swing_deg":20,"reverse_deg":5,"twist_deg":10
        }))
        .unwrap();
        assert_eq!(old.values(), [100., 20., 5., 20., 10., 10.]);
        let xyz = crate::ik::JointLimit {
            min_deg: Vec3::new(-11., -22., -33.),
            max_deg: Vec3::new(44., 55., 66.),
        };
        s.joint_limits.insert("upperarm_l".into(), xyz);
        let changed = s.execute_rpc("set_joint_limit", &json!({"bone":"upperarm_l","twist_deg":10})).unwrap();
        assert_eq!(changed["swing_deg"], json!([44., 55., 11., 22.]));
        assert_eq!(changed["twist_deg"], json!([10., 33.]));
        assert_eq!(s.joint_limits["upperarm_l"], xyz);
        let before = s.stacks.clone();
        s.execute_rpc("set_joint_limit", &json!({"bone":"head","mode":"free"})).unwrap();
        assert_eq!(s.stacks, before);
        let neck = s.execute_rpc("get_joint_limit", &json!({"bone":"neck_01"})).unwrap();
        assert_eq!(neck["twist_deg"], json!([80., 80.]));
        let request = json!({"bones":["head"],"pitch_deg":150.});
        s.execute_rpc("apply_chain_curve", &request).unwrap();
        let head = s.resolve_bone(&json!("head")).unwrap();
        assert!(s.working_pose[head].rotation.to_scaled_axis().length().to_degrees() > 149.);
        assert!(s.execute_rpc("check_body_limits", &json!({})).unwrap()["counts"]["range"].is_null());
    }

    #[test]
    fn neck_limit_does_not_creep_when_repeating_a_target() {
        let mut s = session();
        let args = json!({"bone":"head","from":"rest","space":"world","rotate_by_deg":[0,100,0],"apply_limits":true});
        let b = s.resolve_bone(&args["bone"]).unwrap();
        s.execute_rpc("set_bone_pose", &args).unwrap();
        let q = s.working_pose[b].rotation;
        for _ in 1..45 {
            s.execute_rpc("set_bone_pose", &args).unwrap();
        }
        assert!((q.inverse() * s.working_pose[b].rotation).to_scaled_axis().length().to_degrees() < 0.01);
    }

    #[test]
    fn embedded_weapon_checks_blended_vertices_against_the_requested_floor() {
        blended_floor("Weapon_R", "embedded_weapon_floor_cm", 0.36, 8.);
    }

    #[test]
    fn cape_checks_small_blended_penetrations_even_when_the_sole_passes() {
        blended_floor("phys_cape_l", "auxiliary_floor_cm", 0.02, 0.5);
    }

    // A rest vertex at y=0 may land one f32 step below the plane after skinning.
    fn rest_cape(foot_bleed: bool) -> Value {
        let mut s = session();
        s.stacks[0] = LayerStack::from_base(Clip::new_empty("Idle", 1., 60.));
        let model = s.model.as_mut().unwrap();
        let sk = &mut model.skeleton;
        let foot = sk.find_bone_by_name("foot_l").unwrap();
        let bind = sk.compute_world_matrices(&sk.rest_pose());
        sk.bones[foot].inverse_bind = bind[foot].inverse();
        let cape = sk.bones.len();
        let mut bone = sk.bones[1].clone();
        bone.name = "phys_cape_l_01".into();
        bone.parent = None;
        bone.rest_local = Transform::new(Vec3::Y, glam::Quat::IDENTITY, Vec3::ONE);
        bone.inverse_bind = glam::Mat4::from_translation(-Vec3::Y * (1. + f32::EPSILON));
        sk.bones.push(bone.clone());
        bone.name = "chain_b_r_01".into();
        sk.bones.push(bone);
        let vertex = |y, a, b| crate::mesh::SkinnedVertex {
            position: [0., y, 0.], normal: [0., 1., 0.], uv: [0.; 2],
            joints: [cape as u32, cape as u32 + 1, foot as u32, 0],
            weights: [a, b, 1. - a - b, 0.],
        };
        let vertices = if foot_bleed {
            vec![vertex(0., 0.01, 0.), vertex(0.6, 1., 0.), vertex(0.8, 0.15, 0.10)]
        } else {
            vec![vertex(0., 1., 0.)]
        };
        model.primitives.push(crate::mesh::MeshPrimitive {
            name: "cape".into(), vertices, indices: vec![], material_index: None, morph_targets: vec![],
        });
        s.sync_working_pose();
        s.execute_rpc("lock_motion_style", &json!({"action":"idle","preset":"noble","floor_y":0.})).unwrap();
        let v = s.execute_rpc("validate_motion", &json!({})).unwrap();
        assert!(v["checks"].as_array().unwrap().iter().any(|c|
            c["code"] == "auxiliary_floor_cm" && c["passed"] == true), "{v}");
        v["measurements"]["auxiliary_bones"][0].clone()
    }

    #[test]
    fn unkeyed_cape_rest_roundoff_does_not_count_as_penetration() {
        let a = rest_cape(false);
        assert_eq!(a["vertex_count"], 1);
        assert_eq!(a["below_floor_frames"], 0);
    }

    #[test]
    fn one_percent_cape_bleed_is_ignored_but_combined_quarter_counts() {
        let a = rest_cape(true);
        assert_eq!(a["vertex_count"], 2);
        assert_eq!(a["below_floor_frames"], 0);
        assert!(a["min_clearance_cm"].as_f64().unwrap() > 59.);
    }

    fn blended_floor(name: &str, code: &str, drop: f32, depth: f64) {
        let mut s = session();
        let model = s.model.as_mut().unwrap();
        let mut bone = model.skeleton.bones[1].clone();
        bone.name = name.into();
        bone.rest_local.translation.y = 0.5;
        bone.inverse_bind = glam::Mat4::from_translation(-Vec3::Y * 0.5);
        let index = model.skeleton.bones.len();
        let rest = bone.rest_local;
        model.skeleton.bones.push(bone);
        let vertex = |y| crate::mesh::SkinnedVertex {
            position: [0., y, 0.],
            normal: [0., 1., 0.],
            uv: [0.; 2],
            joints: [index as u32, 1, 0, 0],
            weights: [0.25, 0.75, 0., 0.],
        };
        model.primitives.push(crate::mesh::MeshPrimitive {
            name: "cane".into(),
            vertices: vec![vertex(0.03), vertex(1.8)],
            indices: vec![],
            material_index: None,
            morph_targets: vec![],
        });
        let mut low = rest;
        low.translation.y -= drop;
        for (t, tf) in [(0., rest), (1., low), (2., rest)] {
            s.stacks[0].base.set_bone_key(index, t, tf, 1e-6);
        }
        s.sync_working_pose();
        s.execute_rpc(
            "lock_motion_style",
            &json!({"action":"idle","preset":"noble","floor_y":0.02}),
        )
        .unwrap();
        let v = s.execute_rpc("validate_motion", &json!({})).unwrap();
        assert_eq!(v["measurements"]["checked_props"], json!([]));
        let issue = v["issues"]
            .as_array()
            .unwrap()
            .iter()
            .find(|x| x["code"] == code)
            .unwrap();
        assert_eq!(issue["blocking"], true);
        assert_eq!(issue["data"]["bone"], name);
        assert_eq!(issue["data"]["frame"], 30);
        assert!((issue["data"]["value"].as_f64().unwrap() - depth).abs() < 1e-4);
    }

    #[test]
    fn paired_foot_lock_lowers_pelvis_and_rejects_impossible_steps_without_edits() {
        let mut s = session();
        let sk = &s.model.as_ref().unwrap().skeleton;
        let plants = [18,22].map(|bone_index| crate::motion_ops::DetectedFootPlant {
            bone_index, bone_name:sk.bones[bone_index].name.clone(), start_time:0., end_time:2., enabled:true,
        });
        let stack = &mut s.stacks[0];
        // 30 cm pelvis travel over two planted feet already exceeds straight-leg reach.
        let mut end = sk.bones[2].rest_local;
        end.translation.z = 0.30;
        stack.base.set_bone_key(2, 2., end, 1e-5);
        let result = bake_detected_foot_plants(sk,stack,&plants,0.05,true).unwrap();
        assert!(result.miss < 0.001);
        for f in 0..=60 {
            let w = sk.compute_world_matrices(&stack.evaluate(sk,f as f64/30.));
            for foot in [18,22] {
                let p = |b:usize|w[b].w_axis.truncate();
                let angle = (p(foot-1)-p(foot-2)).angle_between(p(foot)-p(foot-1)).to_degrees();
                assert!(angle >= 9.9, "{f}: {angle}");
            }
        }
        assert!(stack.evaluate(sk,0.)[2].translation.y < end.translation.y - 0.01);
        let mut s = session();
        let mut tf = sk.bones[2].rest_local;
        tf.translation.z = 4.;
        s.stacks[0].base.set_bone_key(2,2.,tf,1e-5);
        let original = s.stacks[0].clone();
        assert!(bake_detected_foot_plants(sk,&mut s.stacks[0],&plants,0.,true).is_err());
        assert_eq!(original,s.stacks[0]);
    }

    #[test]
    fn only_explicit_walking_posture_restricts_new_gait() {
        for (action, explicit) in [("idle",true), ("walk",false), ("walk",true)] {
            let mut s = session();
            let mut request = json!({"action":action,"preset":"knight"});
            if explicit { request["arm_posture"] = json!("preserve"); }
            s.execute_rpc("lock_motion_style",&request).unwrap();
            let result = s.execute_rpc("make_gait",&json!({"plan":{"arm_posture":"relaxed"}}));
            if action=="walk" && explicit {
                assert!(result.unwrap_err().contains("잠글 때 arm_posture를 relaxed로 지정하세요"));
            } else {
                result.unwrap();
            }
        }
    }

    #[test]
    fn raised_arm_is_only_a_warning_for_relaxed_walking() {
        for posture in ["preserve","relaxed","threat"] {
            let mut s = session();
            let mut arm = s.model.as_ref().unwrap().skeleton.bones[10].rest_local;
            arm.rotation = glam::Quat::from_rotation_z(std::f32::consts::FRAC_PI_2);
            s.stacks[0].base.set_bone_key(10,0.,arm,1e-5);
            s.execute_rpc("lock_motion_style", &json!({"action":"walk","preset":"knight","arm_posture":posture})).unwrap();
            let v = s.execute_rpc("validate_motion", &json!({})).unwrap();
            assert_eq!(v["free_arm_raised_pct"]["left"], 100.);
            let warnings = v["issues"].as_array().unwrap().iter().filter(|x| x["code"] == "arm_posture").count();
            assert_eq!(warnings,usize::from(posture=="relaxed"));
        }
    }

    #[test]
    fn relaxed_gait_protects_shield_and_marked_keys_and_is_undoable() {
        let mut s = session();
        let sk = s.model.as_ref().unwrap().skeleton.clone();
        s.execute_rpc("attach_prop",&json!({"builtin":"shield","bone":"lowerarm_l"})).unwrap();
        s.execute_rpc("lock_motion_style",&json!({"action":"walk","preset":"knight","arm_posture":"relaxed"})).unwrap();
        let before = s.stacks.clone();
        assert!(s.execute_rpc("make_gait",&json!({"plan":{"arm_posture":"threat"}})).is_err());
        s.execute_rpc("make_gait",&json!({"plan":{"speed":0.5}})).unwrap();
        let pose = s.current_stack().unwrap().evaluate(&sk,0.);
        assert!(pose[9].rotation.angle_between(sk.bones[9].rest_local.rotation)<0.001);
        assert!(pose[13].rotation.angle_between(sk.bones[13].rest_local.rotation)>0.5);
        s.execute_rpc("undo",&json!({})).unwrap();
        assert_eq!(s.stacks,before);
        let v = s.execute_rpc("validate_motion", &json!({})).unwrap();
        assert!(v["surface_overlaps"].is_null());
        assert!(v["issues"].as_array().unwrap().iter().any(|i| i["code"] == "surface_unmeasured"));
        assert_eq!(v["free_arm_raised_pct"]["intent"], "relaxed");
        assert!(v["free_arm_raised_pct"]["left"].is_null());
        assert!(v["free_arm_raised_pct"]["right"].is_number());
        s.stacks[0].base.set_bone_key(13,0.,sk.bones[13].rest_local,1e-5);
        s.stacks[0].base.set_key_kind(13,0.,KeyKind::Extreme,1e-5);
        s.execute_rpc("make_gait",&json!({"plan":{"speed":0.5}})).unwrap();
        let pose = s.current_stack().unwrap().evaluate(&sk,0.);
        assert!(pose[13].rotation.angle_between(sk.bones[13].rest_local.rotation)<0.001);
    }

    #[test]
    fn running_uses_the_planted_ball_when_the_ankle_pivots() {
        let mut s = session();
        s.stacks[0].base.tracks.clear();
        for foot in [18, 22] {
            let bones = &s.model.as_ref().unwrap().skeleton.bones;
            let rest = bones[foot].rest_local;
            let ball = bones[foot + 1].rest_local.translation;
            for i in 0..=60 {
                let mut pose = rest;
                pose.rotation = Quat::from_rotation_y(i as f32 * 0.2);
                pose.translation += ball - pose.rotation * ball;
                s.stacks[0]
                    .base
                    .set_bone_key(foot, i as f64 / 30., pose, 1e-6);
            }
        }
        s.execute_rpc(
            "lock_motion_style",
            &json!({"action":"run","preset":"noble","ground_speed_mps":0.}),
        )
        .unwrap();
        let v = s.execute_rpc("validate_motion", &json!({})).unwrap();
        assert!(v["planted_slip"]["median"].as_f64().unwrap() < 0.001);
    }

    #[test]
    fn gait_separates_planted_motion_from_dragging_on_two_and_four_legs() {
        for animal in [false, true] {
            let walks = [(0.7, true), (1.2, true), (0.5, false), (0.8, false)]
                .into_iter()
                .map(|(speed, moving)| ("walk", speed, moving));
            let runs = [2., 3., 5.].into_iter()
                .flat_map(|speed| [("run", speed, true), ("run", speed, false)]);
            for (action, speed, moving) in walks.chain(runs) {
                let mut s = session();
                if animal {
                    s.model.as_mut().unwrap().skeleton =
                        crate::limbs::tests::rig(crate::limbs::tests::HOUND);
                }
                s.stacks[0] = LayerStack::from_base(Clip::new_empty("still", 1., 60.));
                s.sync_working_pose();
                if moving {
                    let mut plan = json!({"name":action,"speed":speed});
                    if action == "run" {
                        plan["period"] = json!(if animal { 0.42 } else { 0.6 });
                        plan["duty"] = json!(0.35);
                        plan["step_height"] = json!(0.2);
                        if animal {
                            plan["pattern"] = json!("gallop");
                        }
                    }
                    s.execute_rpc("make_gait", &json!({"plan":plan})).unwrap();
                }
                let req = json!({"action":action,"preset":if animal {"wolf"} else {"noble"},
                    "rig":if animal {"quadruped"} else {"human"},"ground_speed_mps":speed});
                s.execute_rpc("lock_motion_style", &req).unwrap();
                let v = s.execute_rpc("validate_motion", &json!({})).unwrap();
                let check = v["checks"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|x| x["code"] == "planted_slip_cm_30fps")
                    .unwrap();
                assert_eq!(
                    check["measured"], true,
                    "{animal} {speed} {}",
                    v["planted_slip"]
                );
                assert_eq!(
                    check["passed"], moving,
                    "{action} {animal} {speed} {}",
                    v["planted_slip"]
                );
            }
        }
    }

    #[test]
    fn drift_remains_a_loop_error_for_in_place_gaits_and_idle() {
        for axis in [Vec3::X, Vec3::Z] {
            for action in ["walk", "run", "side_step", "idle"] {
                let mut s = session();
                let mut req = json!({"action":action,"preset":"noble","loop_required":true});
                if action != "idle" {
                    req["ground_speed_mps"] = json!(0.7);
                }
                let mut end = s.model.as_ref().unwrap().skeleton.bones[2].rest_local;
                end.translation += axis * 0.1;
                s.stacks[0].base.set_bone_key(2, 2., end, 1e-6);
                s.execute_rpc("lock_motion_style", &req).unwrap();
                let v = s.execute_rpc("validate_motion", &json!({})).unwrap();
                let lp = v["checks"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|x| x["code"] == "max_pos_diff_m")
                    .unwrap();
                assert_eq!(lp["passed"], false);
                assert!((lp["value"]["value"].as_f64().unwrap() - 0.1).abs() < 1e-5);
                if action != "idle" {
                    let metric = &v["genre_report"]["metrics"][1];
                    assert_eq!(metric["name"], "루프 연속성");
                    assert!((metric["score"].as_f64().unwrap() - 60.).abs() < 0.001);
                }
            }
        }
    }

    #[test]
    fn gait_copies_the_unlocked_source_history_and_rejects_relaxation() {
        let mut s = session();
        let mut q = json!({"action":"walk","preset":"noble","required":["support_knee"]});
        s.execute_rpc("lock_motion_style", &q).unwrap();
        s.execute_rpc("undo", &json!({})).unwrap();
        let history = s.stacks[0].lock_history.clone();
        s.execute_rpc(
            "make_gait",
            &json!({"base_clip":0,"plan":{"name":"new_walk","speed":0.7}}),
        )
        .unwrap();
        assert_eq!(s.stacks[1].lock_history, history);
        q["overrides"] = json!({"support_knee":{"limit":[0,180]}});
        let lock = s.execute_rpc("lock_motion_style", &q).unwrap();
        assert_eq!(lock["relaxed_after_mcp_undo"], true);
        let v = s.execute_rpc("finalize_motion", &json!({})).unwrap();
        assert!(v["issues"]
            .as_array()
            .unwrap()
            .iter()
            .any(|x| x["code"] == "relaxed_lock" && x["blocking"] == true));
    }

    #[test]
    fn head_attachment_can_touch_the_head_without_penalty() {
        let mut s = session();
        s.stacks[0].base.tracks.clear();
        for (bone, prop) in [("hand_r", "sword"), ("head", "shield")] {
            s.execute_rpc("attach_prop", &json!({"bone":bone,"builtin":prop}))
                .unwrap();
        }
        s.execute_rpc(
            "lock_motion_style",
            &json!({"action":"idle","preset":"knight"}),
        )
        .unwrap();
        let v = s.execute_rpc("validate_motion", &json!({})).unwrap();
        assert_eq!(v["measurements"]["checked_props"], json!([0, 1]));
        assert!(!v["issues"]
            .as_array()
            .unwrap()
            .iter()
            .any(|x| x["code"] == "weapon_body_cm"));
        // Some rigs have a chest capsule extending over the head socket.
        let skel = &s.model.as_ref().unwrap().skeleton;
        let chest = skel.find_bone_by_name("spine_03").unwrap();
        s.colliders = Some(vec![BodyCollider {
            bone_index: chest,
            offset: Vec3::ZERO,
            end_offset: Vec3::Y * 0.1,
            radius: 0.3,
            enabled: true,
        }]);
        let v = s.execute_rpc("validate_motion", &json!({})).unwrap();
        assert!(!v["issues"].as_array().unwrap().iter().any(|x| x["code"] == "weapon_body_cm"));
        s.colliders = None;
        s.props[1].local_offset.translation.y -= 0.4;
        let v = s.execute_rpc("validate_motion", &json!({})).unwrap();
        assert!(v["issues"]
            .as_array()
            .unwrap()
            .iter()
            .any(|x| x["code"] == "weapon_body_cm" && x["data"]["prop_index"] == 1));
    }

    #[test]
    fn motion_review_checks_the_second_prop_and_reports_the_peak_frame() {
        let mut s = session();
        for (hand, kind) in [("hand_r", "sword"), ("hand_l", "shield")] {
            s.execute_rpc("attach_prop", &json!({"bone":hand,"builtin":kind})).unwrap();
        }
        s.execute_rpc("lock_motion_style", &json!({"action":"idle","preset":"knight"})).unwrap();
        let mut low = s.props[1].local_offset;
        low.translation.z -= 3.;
        let rest = s.props[1].local_offset;
        s.props[1].tracks.push(crate::motion_ops::PropTrack {clip:0, bone:None, keys:vec![(0.,rest),(1.,low),(2.,rest)]});
        let v = s.execute_rpc("validate_motion",&json!({})).unwrap();
        assert_eq!(v["measurements"]["checked_props"],json!([0,1]));
        let peak = v["issues"].as_array().unwrap().iter().find(|x|x["code"]=="grip_cm").unwrap();
        assert_eq!(peak["data"]["frame"],30);
        assert_eq!(peak["data"]["prop_index"],1);
        s.props[1].visible = false;
        let v = s.execute_rpc("validate_motion",&json!({})).unwrap();
        assert_eq!(v["measurements"]["checked_props"],json!([0]));
        assert!(!v["issues"].as_array().unwrap().iter().any(|x|x["code"]=="grip_cm"));
    }

    #[test]
    fn gait_checks_sliding_and_compensates_only_horizontal_body_travel() {
        let mut s = session();
        let lock = json!({"action":"walk","preset":"noble","travel_m":1.,"loop_required":true});
        s.execute_rpc("lock_motion_style",&lock).unwrap();
        let check = |s:&mut AnimSession, code:&str| {
            let v=s.execute_rpc("validate_motion",&json!({})).unwrap();
            v["checks"].as_array().unwrap().iter().find(|x|x["code"]==code).unwrap().clone()
        };
        assert_eq!(check(&mut s,"max_pos_diff_m")["passed"],true);
        assert_eq!(check(&mut s,"travel_m")["passed"],true);
        let v = s.execute_rpc("validate_motion", &json!({})).unwrap();
        let genre = s.execute_rpc("score_genre", &json!({})).unwrap();
        assert_eq!(genre["metrics"][1]["name"], "루프 연속성");
        assert_eq!(genre["metrics"][1]["score"], 100.);
        assert_eq!(v["genre_report"], genre);
        let mut inferred = session();
        inferred.execute_rpc("lock_motion_style", &json!({"action":"walk","preset":"noble","loop_required":true})).unwrap();
        assert_eq!(inferred.execute_rpc("score_genre", &json!({})).unwrap(), genre);
        assert_eq!(check(&mut s,"planted_slip_cm_30fps")["measured"],true);
        s.stacks[0].base.tracks.clear();
        assert_eq!(check(&mut s,"planted_slip_cm_30fps")["measured"],false);
        let mut end=s.model.as_ref().unwrap().skeleton.bones[2].rest_local;
        s.stacks[0].base.set_bone_key(2,0.,end,1e-6);
        end.translation += Vec3::new(0.,0.05,1.);
        s.stacks[0].base.set_bone_key(2,2.,end,1e-6);
        assert_eq!(check(&mut s,"max_pos_diff_m")["passed"],false);
    }

    // The prop is real. Place only the off hand, in centimetres along and
    // perpendicular to its shaft. Other pose checks are independent of grip.
    fn grip_session(pose: impl Fn(usize) -> (f32, f32)) -> AnimSession {
        grip_session_at(30., 60, pose)
    }

    fn grip_session_at(fps: f32, frames: usize, pose: impl Fn(usize) -> (f32, f32)) -> AnimSession {
        let mut s = session();
        s.stacks[0].base.fps = fps;
        s.stacks[0].base.duration = frames as f64 / fps as f64;
        s.execute_rpc("attach_prop", &json!({"bone":"hand_r","builtin":"sword"})).unwrap();
        let weapon = s.weapon().unwrap().unwrap();
        let sk = &s.model.as_ref().unwrap().skeleton;
        let unit = crate::anatomy::metres_per_unit(sk);
        let w = sk.compute_world_matrices(&sk.rest_pose());
        let left = sk.find_bone_by_name("hand_l").unwrap();
        let base = w[weapon.bone].transform_point3(weapon.butt);
        let axis = w[weapon.bone].transform_vector3(weapon.tip - weapon.butt).normalize();
        let side = axis.any_orthonormal_vector();
        for f in 0..=frames {
            let (along, gap) = pose(f);
            let target = base + (axis * along + side * gap) / (100. * unit);
            let mut tf = sk.bones[left].rest_local;
            tf.translation = w[sk.bones[left].parent.unwrap()].inverse().transform_point3(target);
            s.stacks[0].base.set_bone_key(left, f as f64 / fps as f64, tf, 1e-6);
        }
        s.sync_working_pose();
        s
    }

    fn check_grip(mut s: AnimSession, mut q: Value, blocked: bool) -> Value {
        q["weapon"] = json!("two_hand");
        q["preset"] = json!("knight");
        if matches!(q["action"].as_str(), Some("slash" | "thrust")) {
            q["target"] = json!({"distance":2.});
        }
        s.execute_rpc("lock_motion_style", &q).unwrap();
        let v = s.execute_rpc("validate_motion", &json!({})).unwrap();
        assert_eq!(v["grip"]["observed"], true, "{q} {}", v["status"]);
        let issues = v["issues"].as_array().unwrap().iter().filter(|x|
            matches!(x["code"].as_str(), Some("two_hand_drift" | "secondary_distance_cm" | "secondary_grip_cm" | "grip_hold_frames"))
        ).collect::<Vec<_>>();
        assert_eq!(issues.iter().any(|x| x["blocking"] == true), blocked, "{q} {issues:?}");
        v
    }

    #[test]
    fn grip_needs_one_continuous_tenth_second_in_unwindowed_attacks() {
        for action in ["slash", "thrust", "guard"] {
            let q = json!({"action":action});
            for held in [1, 2, 3, 5, 6] {
                // Two separated brushes must not add up to a valid hold.
                let s = grip_session_at(60., 60, |i| {
                    (10., if (5..5+held).contains(&i) || (35..35+held).contains(&i) { 12. } else { 45. })
                });
                let v = check_grip(s, q.clone(), held < 6);
                let check = v["checks"].as_array().unwrap().iter().find(|x| x["code"] == "grip_hold_frames").unwrap();
                assert_eq!(check["value"]["value"].as_f64(), Some(held as f64));
                assert_eq!(v["issues"].as_array().unwrap().iter().any(|x|
                    x["code"] == "grip_hold_frames" && x["severity"] == "P1" && x["blocking"] == true), held < 6);
            }
        }
        let q = json!({"action":"guard"});
        check_grip(grip_session(|i| (10., if i < 3 { 15. } else { 45. })), q.clone(), false);
        for full in [false, true] {
            let s = grip_session_at(60., 4, |i| (10., if i == 0 && !full { 45. } else { 15. }));
            check_grip(s, q.clone(), !full);
        }
        let s = grip_session_at(60., 60, |i| (10., if i == 30 { 12. } else { 45. }));
        check_grip(s, json!({"action":"guard","grip_window":[0.5,0.5]}), false);
    }

    #[test]
    fn grip_window_added_after_mcp_undo_cannot_hide_slip() {
        for (method, action, key) in [
            ("lock_motion_style","walk","grip_window"),
            ("lock_motion_style","death","grip_window"),
            ("lock_motion_style","slash","grip_window"),
            ("lock_motion_style","slash","hit_window"),
            ("lock_slash","slash","grip_window"),
            ("lock_slash","slash","hit_window"),
        ] {
            let mut s = grip_session(|i| (if i == 15 { 24. } else { 10. }, 12.));
            let mut q = json!({"weapon":"two_hand"});
            if method == "lock_motion_style" {
                q["action"] = json!(action);
                q["preset"] = json!("knight");
            }
            if action == "slash" { q["target"] = json!({"distance":2.}); }
            s.execute_rpc(method, &q).unwrap();
            let v = s.execute_rpc("validate_motion", &json!({})).unwrap();
            let slip = v["issues"].as_array().unwrap().iter().find(|x| x["code"] == "two_hand_drift").unwrap();
            assert_eq!(slip["severity"], "P0");
            assert!((slip["data"]["value"].as_f64().unwrap() - 14.).abs() < 0.01);
            s.execute_rpc("undo", &json!({})).unwrap();
            q[key] = json!([1.,1.1]);
            let lock = s.execute_rpc(method, &q).unwrap();
            assert_eq!(lock["relaxed_after_mcp_undo"], true, "{method} {q}");
            let v = s.execute_rpc("validate_motion", &json!({})).unwrap();
            assert!(v["issues"].as_array().unwrap().iter().any(|x| x["code"] == "relaxed_lock" && x["blocking"] == true));
        }
    }

    #[test]
    fn explicit_grip_query_reports_nearest_miss_within_range() {
        let mut s = grip_session(|i| (10., match i {
            0 => 12., 15 => 25., 16..=20 => 30., _ => 45.,
        }));
        let v = s.execute_rpc("analyze_upper_body", &json!({"two_handed":true,"start_time":0.3,"end_time":1.})).unwrap();
        let miss = v["issues"].as_array().unwrap().iter().find(|x| x["kind"] == "two_hand_drift").unwrap();
        assert_eq!(miss["severity"], "P0");
        assert_eq!(miss["frame"], 15);
        assert!((miss["value"].as_f64().unwrap() - 25.).abs() < 0.01);
    }

    #[test]
    fn grip_release_ramp_is_independent_of_sample_rate() {
        for fps in [30., 60., 240.] {
            let mut s = grip_session_at(fps, (2. * fps) as usize, |i| {
                let t = i as f32 / fps;
                (10., 12. + (t - 0.5).max(0.) * 10.)
            });
            let v = s.execute_rpc("analyze_upper_body", &json!({"two_handed":true})).unwrap();
            assert!(!v["issues"].as_array().unwrap().iter().any(|x| x["kind"] == "two_hand_drift"), "{fps}");
            let v = check_grip(s, json!({"action":"hit"}), false);
            assert_eq!(v["grip"]["checked_frames"], (fps / 2.) as usize + 1);
        }
    }

    #[test]
    fn grip_only_required_during_impact_or_explicit_interval() {
        for action in ["slash", "guard", "thrust"] {
            let q = json!({"action":action,"hit_window":[0.5,1.5]});
            let held = |i| (10., if (15..=45).contains(&i) { 12. } else { 40. });
            let v = check_grip(grip_session(held), q.clone(), false);
            assert_eq!(v["grip"]["checked_frames"], 31);
            check_grip(grip_session(|i| if i == 30 { (10.,40.) } else { held(i) }), q, true);
            check_grip(grip_session(|_| (10.,40.)), json!({"action":action}), true);
            check_grip(grip_session(held), json!({"action":action}), false);
        }
        for action in ["slash", "death"] {
            let mut q = json!({"action":action,"grip_window":[0.8,1.2]});
            if action == "slash" { q["hit_window"] = json!([0.5,1.5]); }
            let held = |i| (10., if (24..=36).contains(&i) { 19. } else { 40. });
            check_grip(grip_session(held), q.clone(), false);
            check_grip(grip_session(|i| if i == 24 { (10.,40.) } else { held(i) }), q.clone(), true);
            q["grip_window"] = json!([0.,2.]);
            check_grip(grip_session(held), q, true);
        }
    }

    #[test]
    fn grip_release_and_regrip_do_not_hide_internal_slip() {
        for action in ["walk", "hit", "death", "idle"] {
            let q = json!({"action":action});
            let pose = |i| match i {
                0..=19 => (10., 12.),
                20..=24 => (10., 12. + 3. * (i-19) as f32),
                25..=44 => (10., 40.),
                _ => (21., 15.),
            };
            check_grip(grip_session(pose), q.clone(), false);
            check_grip(grip_session(|_| (10.,40.)), q.clone(), false);
            let v = check_grip(grip_session(|i| if i == 10 { (21.,12.) } else { pose(i) }), q, true);
            let issue = v["issues"].as_array().unwrap().iter().find(|x| x["code"]=="two_hand_drift").unwrap();
            assert_eq!(issue["data"]["frame"], 10);
            assert!((issue["data"]["value"].as_f64().unwrap()-11.).abs() < 0.01);
        }
    }

    #[test]
    fn standalone_grip_window_is_local_and_cannot_override_locks() {
        let mut s = grip_session(|i| (10., if (15..=45).contains(&i) { 15. } else { 40. }));
        for (window, fail) in [([0.5,1.5],false), ([0.,2.],true)] {
            let v = s.execute_rpc("analyze_upper_body", &json!({"grip_window":window})).unwrap();
            assert_eq!(v["issues"].as_array().unwrap().iter()
                .any(|x| x["kind"]=="secondary_distance_cm"), fail);
        }
        for w in [json!([1,0]),json!([-1,0]),json!([0,1,2])] {
            assert!(s.execute_rpc("lock_motion_style", &json!({"action":"walk","preset":"knight","grip_window":w})).is_err());
            assert!(s.execute_rpc("lock_slash", &json!({"target":{"distance":2.},"grip_window":w})).is_err());
        }
        let q = json!({"action":"death","preset":"knight","grip_window":[0.,2.]});
        s.execute_rpc("lock_motion_style", &q).unwrap();
        assert!(s.execute_rpc("validate_motion", &json!({"grip_window":[0.5,1.5]})).is_err());
        let v = s.execute_rpc("validate_motion", &json!({})).unwrap();
        assert_eq!(v["grip"]["checked_frames"], 61);
    }

    #[test]
    fn grip_window_survives_reload_and_undo_cannot_relax_it() {
        for method in ["lock_motion_style", "lock_slash"] {
            for new in [None, Some([0.6,1.4])] {
                let mut s = grip_session(|_| (10., 12.));
                let mut q = json!({"weapon":"two_hand","grip_window":[0.5,1.5]});
                if method == "lock_slash" { q["target"] = json!({"distance":2.}); }
                else { q["action"] = json!("walk"); q["preset"] = json!("knight"); }
                s.execute_rpc(method, &q).unwrap();
                s.stacks = serde_json::from_slice(&serde_json::to_vec(&s.stacks).unwrap()).unwrap();
                let v = s.execute_rpc("validate_motion",&json!({})).unwrap();
                assert_eq!(v["grip"]["checked_frames"], 31);
                s.execute_rpc("undo",&json!({})).unwrap();
                q.as_object_mut().unwrap().remove("grip_window");
                if let Some(w) = new { q["grip_window"] = json!(w); }
                let lock = s.execute_rpc(method, &q).unwrap();
                assert_eq!(lock["relaxed_after_mcp_undo"], true);
                let v = s.execute_rpc("validate_motion",&json!({})).unwrap();
                assert!(v["issues"].as_array().unwrap().iter().any(|x| x["code"] == "relaxed_lock" && x["blocking"] == true));
            }
        }
    }

    #[test]
    fn undo_then_relaxation_is_audited_after_reopen_and_redo() {
        let mut s=session();
        let original=json!({"action":"walk","preset":"noble","required":["support_knee"]});
        s.execute_rpc("lock_motion_style",&original).unwrap();
        s.execute_rpc("undo",&json!({})).unwrap();
        let mut weaker=original.clone();
        weaker["overrides"]=json!({"support_knee":{"limit":[0,180]}});
        let lock=s.execute_rpc("lock_motion_style",&weaker).unwrap();
        assert_eq!(lock["relaxed_after_mcp_undo"], true);
        s.execute_rpc("undo",&json!({})).unwrap();
        s.execute_rpc("redo",&json!({})).unwrap();
        s.stacks=serde_json::from_slice(&serde_json::to_vec(&s.stacks).unwrap()).unwrap();
        let v=s.execute_rpc("finalize_motion",&json!({})).unwrap();
        assert_eq!(v["lock_history"][1]["event"], "unlock");
        assert_eq!(v["lock_history"][2]["event"], "relock");
        assert!(v["issues"].as_array().unwrap().iter().any(|x|x["code"]=="relaxed_lock" && x["blocking"]==true));
        s.execute_rpc("undo",&json!({})).unwrap();
        assert_eq!(s.execute_rpc("lock_motion_style",&original).unwrap()["relaxed_after_mcp_undo"], false);
    }

    #[test]
    fn motion_style_is_saved_undoable_and_rechecked_on_gait() {
        let mut s = session();
        let request = json!({"preset":"noble","action":"walk","required":["support_knee"]});
        let old = s.stacks[0].clone();
        assert_eq!(s.execute_rpc("finalize_motion", &json!({})).unwrap()["status"], "unverified");
        s.execute_rpc("lock_motion_style",&request).unwrap();
        assert!(s.execute_rpc("lock_motion_style",&request).is_err());
        assert!(s.execute_rpc("lock_slash",&json!({"target":{"distance":2}})).is_err());
        let locked = s.stacks[0].clone();
        assert_eq!(locked.base,old.base);
        s.undo();
        assert_eq!(s.stacks[0].lock_history.last().unwrap()["event"],"unlock");
        assert_eq!(s.stacks[0],LayerStack { lock_history:s.stacks[0].lock_history.clone(), ..old });
        s.redo();
        assert_eq!(s.stacks[0],LayerStack { lock_history:s.stacks[0].lock_history.clone(), ..locked.clone() });
        let round:LayerStack=serde_json::from_str(&serde_json::to_string(&locked).unwrap()).unwrap();
        assert_eq!(round.motion_style,locked.motion_style);
        let made=s.execute_rpc("make_gait",&json!({"base_clip":0,"plan":{"name":"review_walk"}})).unwrap();
        assert!(made["motion_validation"]["status"].is_string());
        assert_eq!(s.current_stack().unwrap().motion_style,locked.motion_style);
        assert!(s.execute_rpc("finalize_motion",&json!({"min_score":0})).is_err());
        let backup=s.stacks.clone();
        let v=s.execute_rpc("validate_motion",&json!({})).unwrap();
        assert_eq!(s.stacks,backup);
        assert_eq!(v["issues"],made["motion_validation"]["issues"]);
        s.current_stack_mut().unwrap().motion_style.as_mut().unwrap()["rules"]["support_knee"]["limit"]=json!([0,180]);
        assert_eq!(s.execute_rpc("finalize_motion",&json!({})).unwrap()["status"],"unverified");
    }

    #[test]
    fn slash_style_cannot_lower_speed_or_skip_combined_review() {
        let mut s=session();
        s.execute_rpc("lock_slash",&json!({"target":{"distance":2.},"min_speed_mps":16.})).unwrap();
        let q=json!({"action":"slash","preset":"knight","power":"strong"});
        assert!(s.execute_rpc("lock_motion_style",&json!({"action":"slash","preset":"knight","min_speed_mps":8.})).is_err());
        s.execute_rpc("lock_motion_style",&q).unwrap();
        let v=s.execute_rpc("finalize_motion",&json!({})).unwrap();
        assert_eq!(v["status"],"unverified");
        assert_eq!(v,s.execute_rpc("finalize_slash",&json!({})).unwrap());
    }

    #[test]
    fn preview_attack_runs_on_a_copy_and_matches_the_next_composition() {
        let mut s = session();
        s.stacks[0].base.tracks.clear();
        s.execute_rpc("attach_prop", &json!({"bone":"hand_r","builtin":"sword"})).unwrap();
        let before = s.history.revision();
        let profile = s.execute_rpc("attack_profile", &json!({"kind":"thrust","variant":"balanced","duration":1.45})).unwrap();
        let plan = &profile["plan"];
        let first = s.execute_rpc("preview_attack", &json!({"base_clip":0,"plan":plan})).unwrap();
        assert_eq!(first["plan"], *plan);
        assert_eq!(first["recovery"]["requested"], false);
        assert_eq!(first["recovery"]["tried"], 0);
        assert!(first["review"]["clip"].is_null());
        for wrong in [
            json!({}), json!({"plan":plan,"base_clip":-1}),
            json!({"plan":plan,"base_clip":1}),json!({"plan":plan,"smooth_recovery":1}),
            json!({"plan":{"duration":1.5,"rhythm":{"hit_time":1.5,"kind":"thrust"}}}),
            json!({"plan":plan,"keep_clear":[{}]})
        ] { assert!(s.execute_rpc("preview_attack", &wrong).is_err()); }
        let probe=s.execute_rpc("preview_attack",&json!({"plan":plan,"smooth_recovery":true})).unwrap();
        assert_eq!(s.history.revision(),before);
        assert_eq!(s.stacks.len(),1);
        assert_eq!(s.active_stack,Some(0));
        let mut actual_plan=probe["plan"].clone();
        actual_plan.as_object_mut().unwrap().remove("rise");
        let mut expected_plan=plan.clone();
        expected_plan.as_object_mut().unwrap().remove("rise");
        assert_eq!(actual_plan,expected_plan);
        let act=s.execute_rpc("compose_motion",&json!({"base_clip":probe["base_clip"],"plan":probe["plan"]})).unwrap();
        assert_eq!(act["report"]["warnings"],probe["report"]["warnings"]);
        let mut result=s.execute_rpc("review_attack",&probe["review_args"]).unwrap();
        result["clip"]=Value::Null;
        assert_eq!(probe["review"],result);
        s.execute_rpc("undo",&json!({})).unwrap();
        assert_eq!(s.stacks.len(),1);
        assert_eq!(s.active_stack,Some(0));
    }

    #[test]
    fn attack_profile_produces_undoable_drafts_and_read_only_measurements() {
        let mut s = session();
        s.stacks[0].base.tracks.clear();
        s.execute_rpc("attach_prop", &json!({"bone":"hand_r","builtin":"sword"})).unwrap();
        for kind in ["sweep", "thrust", "impact"] {
            let rev = s.history.revision();
            let p = s.execute_rpc("attack_profile", &json!({"kind":kind, "duration":2.0})).unwrap();
            assert_eq!(rev, s.history.revision());
            assert!(p["right_arm"].as_f64().unwrap() > 0.);
            assert!(p["tip_from_socket"].as_f64().unwrap() > 0.);
            assert_eq!(p["base_clip"], 0);
            assert_eq!(p["plan"]["aim"], "shoulder");
            assert_eq!(p["plan"]["track_knees"], true);
            assert_eq!(p["plan"]["sole_contact"], true);
            assert_eq!(p["plan"]["rhythm"]["coupled_grip"], true);
            assert_eq!(p["candidates"].as_array().unwrap().len(), 3);
            let picked = p["candidates"].as_array().unwrap().iter().find(|c| c["variant"] == p["variant"]).unwrap();
            assert_eq!(s.stacks.len(), 1);
            assert_eq!(s.active_stack, Some(0));
            let hit = &p["plan"]["rhythm"]["hit_time"];
            let act = s.execute_rpc("compose_motion", &json!({"plan":p["plan"],"base_clip":0})).unwrap();
            assert_eq!(act["clip_index"], 1);
            let rev = s.history.revision();
            let v = s.execute_rpc("review_attack", &p["review_args"]).unwrap();
            assert_eq!(&p["review_args"]["hit_time"], hit);
            assert_eq!(v["axes_at"]["frame"], 0);
            let window = s.execute_rpc("review_attack", &json!({"kind":kind,"hit_time":hit})).unwrap();
            assert_ne!(window["axes_at"]["frame"], v["axes_at"]["frame"]);
            assert_eq!(window["settle"]["lowest"],v["settle"]["lowest"]);
            assert_eq!(window["settle"]["drop_after_hit"],v["settle"]["drop_after_hit"]);
            assert_eq!(v["hit"]["frame"], 61);
            for field in ["peak", "speed_at_hit", "speed_fraction_at_hit", "reach_fraction_at_hit"] {
                assert_eq!(v[field], picked[field], "{kind} {field}");
            }
            if let Some(before) = picked["adjustments"]["strike_phase"]["before_fraction"].as_f64() {
                let after = v["speed_fraction_at_hit"].as_f64().unwrap();
                assert!(before < 0.8 && after >= 0.6 && after > before + 0.10);
                assert_ne!(kind, "sweep");
            }
            assert_eq!(v["fastest_joint"], picked["fastest_joint"]);
            assert_eq!(v["follow_through"], picked["follow_through"]);
            assert_eq!(v["recovery_support"], picked["recovery_support"]);
            let exit=&v["follow_through"];
            assert_eq!(exit["from_frame"],66);
            assert_eq!(exit["until_frame"],82);
            assert_eq!(exit["side_frame"],70);
            assert!(exit["path_m"].as_f64().unwrap() > 0.);
            assert!(exit["below_five_percent_s"].as_f64().unwrap() <= exit["duration_s"].as_f64().unwrap());
            let mut short=p["review_args"].clone();
            short["end_time"]=json!(1.0667);
            assert!(s.execute_rpc("review_attack",&short).unwrap()["follow_through"].is_null());
            short["end_time"]=json!(1.1333);
            let clipped=s.execute_rpc("review_attack",&short).unwrap();
            assert_eq!(clipped["follow_through"]["until_frame"],68);
            assert_eq!(clipped["follow_through"]["side_frame"],68);
            assert_eq!(v["delivery"], picked["delivery"]);
            assert_eq!(v["delivery"]["sample_hz"], 30);
            assert_eq!(v["speed_fraction_at_hit"],picked["speed_fraction_at_hit"]);
            assert_eq!(act["report"]["sole_lift"], picked["sole_lift"]);
            assert_eq!(act["report"]["sole_lift"].as_array().unwrap().len(), 2);
            assert_eq!(v["prop_clearance"], picked["prop_clearance"]);
            assert_eq!(v["settle"], picked["settle"]);
            assert_eq!(v["extension_peak_frames"],picked["extension_peak_frames"]);
            assert_eq!(v["findings"],picked["findings"]);
            let low = &v["settle"]["lowest"];
            assert_eq!(low["frame"].as_u64().unwrap(), 61 + v["settle"]["frames_after_hit"].as_u64().unwrap());
            assert!(v["capture_times"].as_array().unwrap().contains(&low["time"]));
            assert!(v["settle"]["drop_after_hit"].as_f64().unwrap() >= 0.);
            assert!(v["fastest_joint"]["step_deg"].as_f64().unwrap() > 0.);
            let m = s.execute_rpc("review_motion", &json!({"bone":"hand_r","fps":60,"start_time":0})).unwrap();
            assert_eq!(m["current"]["fastest_joint"]["bone"], v["fastest_joint"]["bone"]);
            assert_eq!(v["path"][2]["frame"],61);
            assert_eq!(v["path"][0]["point_from_start"],json!([0.,0.,0.]));
            assert!(s.execute_rpc("review_attack",&json!({"kind":kind,"hit_time":hit,"recovery_end":0.1})).is_err());
            assert!(v["peak_speed"].as_f64().unwrap() > 0.);
            assert_eq!(v["prop"],0);
            assert_eq!(s.active_stack,Some(1));
            assert!(s.execute_rpc("review_attack",&json!({"kind":kind,"hit_time":hit,"prop":200})).is_err());
            assert_eq!(s.history.revision(),rev);
            s.execute_rpc("undo",&json!({})).unwrap();
            assert_eq!(s.stacks.len(),1);
            assert_eq!(s.active_stack,Some(0));
        }
    }

    #[test]
    fn return_step_and_recovery_are_explicit_and_undo_together() {
        let mut s = session();
        s.stacks[0].base.tracks.clear();
        s.execute_rpc("attach_prop", &json!({"bone":"hand_r","builtin":"sword"})).unwrap();
        let rev = s.history.revision();
        let profile = s.execute_rpc("attack_profile", &json!({"kind":"thrust", "duration":3.})).unwrap();
        let mut plan = profile["plan"].clone();
        plan["steps"] = json!([
            {"foot":"right","height":0.045,"lift":1.25,"plant":1.58,"to":[-0.03,0.18]},
            {"foot":"right","height":0.02,"lift":2.1,"plant":2.57,"to":[0,0],"roll":"invalid"}
        ]);
        let run = |s: &mut AnimSession, p: &Value| {
            s.execute_rpc("compose_motion", &json!({"base_clip":0,"plan":p}))
        };
        assert!(run(&mut s, &plan).unwrap_err().to_string().contains("steps.roll"));
        plan["steps"][1]["roll"] = json!("return");
        plan["rise"] = json!({"from":2.5,"until":2.52});
        assert!(run(&mut s, &plan).unwrap_err().to_string().contains("rise"));
        assert_eq!(s.history.revision(),rev);
        assert_eq!(s.stacks.len(),1);
        plan["rise"] = json!({"from":1.92,"until":2.98,"amount":1.0});
        let act = run(&mut s, &plan).unwrap();
        let correction = &act["report"]["rise"];
        assert_eq!(correction["from_frame"],115);
        assert_eq!(correction["until_frame"],179);
        assert!(correction["max_shift_m"].as_f64().unwrap() >= 0.);
        assert_eq!(s.stacks.len(),2);
        let review = s.execute_rpc("review_attack", &profile["review_args"]).unwrap();
        assert_eq!(review["prop"],0);
        assert!(review["surface_contact"].is_null());
        s.execute_rpc("undo",&json!({})).unwrap();
        assert_eq!(s.stacks.len(),1);
        assert_eq!(s.active_stack,Some(0));
        plan["steps"][1].as_object_mut().unwrap().remove("roll");
        plan.as_object_mut().unwrap().remove("rise");
        let base = run(&mut s, &plan).unwrap();
        assert!(base["report"]["rise"].is_null());
        s.execute_rpc("undo",&json!({})).unwrap();
        plan["steps"][1]["roll"] = json!("forward");
        let again = run(&mut s, &plan).unwrap();
        assert_eq!(base["report"],again["report"]);
    }

    #[test]
    fn target_preview_keeps_the_goal_and_never_promises_an_unreachable_hit() {
        let mut s = session();
        s.stacks[0].base.tracks.clear();
        s.execute_rpc("attach_prop", &json!({"bone":"hand_r","builtin":"sword"})).unwrap();
        let rev = s.history.revision();
        let base = json!({"base_clip":0,"variant":"balanced","duration":2.0,"kind":"thrust"});
        let free = s.execute_rpc("attack_profile", &base).unwrap();
        assert!(free["plan"].get("target").is_none());
        assert!(free.get("target_reached_at_speed").is_none());
        let mut request = base.clone();
        request["target"] = json!({"distance":20.,"height":[0.65,1.25],"angle":-15,"radius":0.11});
        let p = s.execute_rpc("attack_profile", &request).unwrap();
        assert_eq!(p["target_reached_at_speed"], false);
        assert_eq!(p["plan"]["target"], request["target"]);
        assert_eq!(p["plan"]["strike"]["time"], free["plan"]["rhythm"]["hit_time"]);
        let candidate = &p["candidates"][0];
        assert_eq!(candidate["strike"]["contact"]["any"], false);
        assert_eq!(p["surface_reached"], false);
        assert_eq!(candidate["surface_contact"], p["surface_contact"]);
        assert_eq!(p["review_args"]["target"], request["target"]);
        assert!(p["surface_contact"]["first_s"].is_null());
        assert!(p["surface_contact"]["min_gap_m"].as_f64().unwrap() > 1.);
        assert_eq!(candidate["strike"]["drive"]["to_axis_m"].as_array().unwrap().len(), 3);
        assert!(candidate["aim_fit"]["step_delta_m"].as_f64().unwrap().abs() < 1.);
        request["target"]["height"] = json!([1.,0.8]);
        assert!(s.execute_rpc("attack_profile", &request).is_err());
        assert_eq!(s.history.revision(), rev);
        assert_eq!(s.stacks.len(), 1);
        let act = s.execute_rpc("compose_motion", &json!({"plan":p["plan"],"base_clip":0})).unwrap();
        assert_eq!(act["report"]["strike"], candidate["strike"]);
        let measured = s.execute_rpc("review_attack",&p["review_args"]).unwrap();
        assert_eq!(measured["surface_contact"],candidate["surface_contact"]);
        s.execute_rpc("undo",&json!({})).unwrap();
        assert_eq!(s.stacks.len(),1);
        assert_eq!(s.active_stack,Some(0));
    }

    #[test]
    fn advance_sets_an_early_foot_plant_before_the_swing_without_retiming_the_marker() {
        let mut s = session();
        s.stacks[0].base.tracks.clear();
        let rev = s.history.revision();
        for kind in ["sweep","thrust","impact"] {
            let mut ask = json!({"kind":kind,"duration":2.1,"variant":"advance","strength":0.0});
            let p = s.execute_rpc("attack_profile",&ask).unwrap();
            let plan = &p["plan"];
            assert_eq!(plan["rhythm"]["strength"],0.);
            assert_eq!(plan["rhythm"]["hit_time"],p["review_args"]["hit_time"]);
            assert_eq!(plan["fps"],60);
            let steps = plan["steps"].as_array().unwrap();
            assert_eq!(steps.len(),3);
            assert_eq!(steps[0]["foot"],"left");
            assert_eq!(steps[1]["foot"],"right");
            assert_eq!(steps[2]["foot"],"left");
            assert!(steps.windows(2).all(|v|v[0]["plant"].as_f64().unwrap()<v[1]["lift"].as_f64().unwrap()));
            assert!(steps[0]["lift"].as_f64().unwrap()>0.15);
            assert!(steps[2]["plant"].as_f64().unwrap()<2.1);
            ask["duration"] = json!(1.9);
            assert!(s.execute_rpc("attack_profile",&ask).is_err());
        }
        assert_eq!(s.history.revision(),rev);
        assert_eq!(s.stacks.len(),1);
    }

    #[test]
    fn attack_profile_checks_inputs_and_keeps_named_drafts_separate() {
        let mut s = session();
        s.stacks[0].base.tracks.clear();
        s.stacks[0].base.name = "Draft_impact".into();
        let query = json!({"kind":"impact","base_clip":0,"variant":"compact"});
        let empty = s.execute_rpc("attack_profile", &query).unwrap();
        assert_eq!(empty["plan"]["name"], "Draft_impact_2");
        assert!(empty["candidates"].is_null() || empty["candidates"] == json!([]));
        s.execute_rpc("attach_prop", &json!({"bone":"hand_r","builtin":"staff"})).unwrap();
        let rev = s.history.revision();
        let p = s.execute_rpc("attack_profile", &query).unwrap();
        assert_eq!(p["candidates"].as_array().unwrap().len(), 1);
        assert_eq!(p["variant"], "compact");
        for bad in [json!({"variant":"huge"}), json!({"base_clip":1}), json!({"duration":0.9}), json!({"strength":1.1})] {
            assert!(s.execute_rpc("attack_profile", &bad).is_err());
        }
        let mut plan = p["plan"].clone();
        plan["track_knees"] = json!("true");
        assert!(s.execute_rpc("compose_motion", &json!({"plan":plan})).is_err());
        plan["track_knees"] = json!(true);
        plan["sole_contact"] = json!(1);
        assert!(s.execute_rpc("compose_motion", &json!({"plan":plan})).is_err());
        plan["sole_contact"] = json!(true);
        plan["rhythm"]["coupled_grip"] = json!(1);
        assert!(s.execute_rpc("compose_motion", &json!({"plan":plan})).is_err());
        assert_eq!(s.history.revision(), rev);
        assert_eq!(s.stacks.len(), 1);
        assert_eq!(s.stacks[0].base.name, "Draft_impact");
    }

    #[test]
    fn an_early_draft_carries_one_marker_through_preview_contact_and_undo() {
        let mut s = session();
        s.stacks[0].base.tracks.clear();
        s.execute_rpc("attach_prop",&json!({"bone":"hand_r","builtin":"staff"})).unwrap();
        let rev = s.history.revision();
        let mut q=json!({"kind":"thrust","duration":2.4,"base_clip":0,"hit_time":0.604});
        let a=s.execute_rpc("attack_profile",&q).unwrap();
        assert_eq!(a["hit_frame"],36);
        assert_eq!(a["candidates"].as_array().unwrap().len(),3);
        assert_eq!(a["review_args"]["hit_time"],0.6);
        assert_eq!(a["plan"]["rhythm"]["hit_time"],0.6);
        assert_eq!(a["plan"]["duration"],2.4);
        let b=s.execute_rpc("preview_attack",&json!({"plan":a["plan"],"base_clip":0})).unwrap();
        assert_eq!(b["review_args"]["hit_time"],0.6);
        assert_eq!(b["review"]["path"][2]["frame"],36);
        q["variant"]=json!("advance");
        assert!(s.execute_rpc("attack_profile",&q).is_err());
        q["variant"]=json!("compact");
        q["target"]=json!({"distance":1.5,"height":[0.7,1.4],"radius":0.15});
        let t=s.execute_rpc("attack_profile",&q).unwrap();
        assert_eq!(t["plan"]["strike"]["time"],0.6);
        assert_eq!(t["review_args"]["target"],q["target"]);
        assert_eq!(s.history.revision(),rev);
        s.execute_rpc("compose_motion",&json!({"base_clip":0,"plan":a["plan"]})).unwrap();
        let review=s.execute_rpc("review_attack",&a["review_args"]).unwrap();
        assert_eq!(review["path"],b["review"]["path"]);
        s.execute_rpc("undo",&json!({})).unwrap();
        assert_eq!(s.stacks.len(),1);
        assert_eq!(s.active_stack,Some(0));
    }

    #[test]
    fn attack_profile_uses_the_requested_base_and_preserves_explicit_timing() {
        let mut s = session();
        s.stacks[0].base.tracks.clear();
        s.execute_rpc("attach_prop", &json!({"bone":"hand_r","builtin":"staff"})).unwrap();
        let q = json!({"kind":"thrust","base_clip":0,"duration":1.,"variant":"balanced"});
        let first = s.execute_rpc("attack_profile", &q).unwrap();
        let mut manual = q.clone();
        manual["strength"] = json!(0.75);
        let custom = s.execute_rpc("attack_profile", &manual).unwrap();
        assert_eq!(custom["plan"]["rhythm"]["strength"], 0.75);
        assert!(first["plan"]["rhythm"]["strength"].as_f64().unwrap() < 0.19);
        s.execute_rpc("compose_motion", &json!({"base_clip":0,"plan":first["plan"]})).unwrap();
        let rev = s.history.revision();
        let p = s.execute_rpc("attack_profile", &q).unwrap();
        assert_eq!(p["base_clip"], 0);
        assert_eq!(p["plan"]["name"], "Draft_thrust_2");
        assert_eq!(first["plan"]["pelvis"], p["plan"]["pelvis"]);
        assert_eq!(first["plan"]["hand"], p["plan"]["hand"]);
        assert_eq!(first["plan"]["weapon"], p["plan"]["weapon"]);
        assert_eq!(s.active_stack, Some(1));
        assert_eq!(s.history.revision(), rev);
    }

    #[test]
    fn fractional_attack_reports_the_same_joint_limits_before_and_after_baking() {
        let mut s = session();
        s.stacks[0].base.tracks.clear();
        s.execute_rpc("attach_prop", &json!({"bone":"hand_r","builtin":"sword"})).unwrap();
        for duration in [2.3877, 2.394] {
            let p = s.execute_rpc("attack_profile", &json!({"kind":"impact","duration":duration,"variant":"balanced"})).unwrap();
            let out = s.execute_rpc("compose_motion", &json!({"base_clip":0,"plan":p["plan"]})).unwrap();
            let checked = s.execute_rpc("check_body_limits", &json!({"show_rig":true})).unwrap();
            let picked = p["candidates"].as_array().unwrap().iter().find(|v| v["variant"] == p["variant"]).unwrap();
            assert!(checked["counts"].is_object());
            assert_eq!(checked["counts"],out["report"]["body"]["counts"]);
            assert_eq!(checked["counts"],picked["limits"]);
            s.execute_rpc("undo", &json!({})).unwrap();
        }
    }

    #[test]
    fn attack_profile_respects_explicit_drive_and_heel_rotation_is_undoable() {
        let mut s = session();
        s.stacks[0].base.tracks.clear();
        s.execute_rpc("attach_prop", &json!({"bone":"hand_r","builtin":"staff"})).unwrap();
        let rev = s.history.revision();
        let mut ask = json!({"kind":"sweep","duration":2.6,"variant":"balanced"});
        for value in [json!(-0.2), json!(1.2), json!("manual")] {
            ask["acceleration"] = value;
            assert!(s.execute_rpc("attack_profile", &ask).is_err());
        }
        for value in [0., 0.375] {
            ask["acceleration"] = json!(value);
            let p = s.execute_rpc("attack_profile", &ask).unwrap();
            assert_eq!(p["plan"]["rhythm"]["acceleration"], value);
            assert!(p["candidates"].as_array().unwrap().iter().all(|c| c.get("adjustments").is_none()));
        }
        ask.as_object_mut().unwrap().remove("acceleration");
        ask["strength"] = json!(0.5);
        let p = s.execute_rpc("attack_profile", &ask).unwrap();
        let mut plan = p["plan"].clone();
        assert_eq!(plan["rhythm"]["strength"], 0.5);
        assert!(plan["rhythm"].get("acceleration").is_none());
        assert!(p["candidates"].as_array().unwrap().iter().all(|c| c.get("adjustments").is_none()));
        assert_eq!(s.history.revision(), rev);
        let run = |s: &mut AnimSession, p: &Value| {
            s.execute_rpc("compose_motion", &json!({"base_clip":0,"plan":p}))
        };
        plan["pivots"] = json!([
            {"foot":"left","from":0.23,"until":0.43,"turn":-10.},
            {"foot":"left","from":0.46,"until":0.68,"turn":0.}
        ]);
        for value in [json!(30.1), json!(-1.), json!("10")] {
            plan["pivots"][0]["heel_deg"] = value;
            assert!(run(&mut s, &plan).unwrap_err().to_string().contains("heel_deg"));
        }
        assert_eq!(s.history.revision(), rev);
        let mut reports = vec![];
        for value in [None, Some(14.), Some(2.5), Some(0.)] {
            let pivot = plan["pivots"][0].as_object_mut().unwrap();
            pivot.remove("heel_deg");
            if let Some(deg) = value {
                pivot.insert("heel_deg".into(), json!(deg));
            }
            reports.push(run(&mut s, &plan).unwrap()["report"].clone());
            assert_eq!(s.stacks.len(), 2);
            s.execute_rpc("undo", &json!({})).unwrap();
            assert_eq!(s.stacks.len(), 1);
            assert_eq!(s.active_stack, Some(0));
        }
        assert_eq!(reports[0], reports[1]);
    }

    #[test]
    fn attack_review_tracks_a_keyed_prop_on_a_quadruped() {
        let mut s = session();
        let skel = crate::limbs::tests::rig(crate::limbs::tests::HOUND);
        let head = skel.find_bone_by_name("head").unwrap();
        s.model.as_mut().unwrap().skeleton = skel;
        s.stacks[0] = LayerStack::from_base(Clip::new_empty("rest", 1., 30.));
        let mut prop = crate::create_builtin_weapon_prop(BuiltinPropKind::Staff, head);
        for time in [0., 1.] {
            let mut offset = Transform::IDENTITY;
            offset.translation.x = time as f32;
            prop.set_local(None, offset, Some((0, time)));
        }
        s.props.push(SavedProp::from(&prop));
        let profile = s.execute_rpc("attack_profile",&json!({})).unwrap();
        assert!(profile["plan"].is_null());
        let r = s.execute_rpc("review_attack", &json!({"kind":"thrust","hit_time":0.5,"prop":0})).unwrap();
        assert!((r["peak_speed"].as_f64().unwrap()-1.).abs()<0.001);
        assert_eq!(r["grip_translation"],1.0);
        let exit=&r["follow_through"];
        assert_eq!(exit["below_five_percent_s"],0.);
        assert!((exit["duration_s"].as_f64().unwrap()-exit["path_m"].as_f64().unwrap()).abs()<0.0002);
        assert!(r["delivery"].is_null());
        assert!(r["settle"]["lean_at_hit_deg"].is_null());
        let tail = s.execute_rpc("review_attack", &json!({"kind":"sweep","hit_time":0.5,"bone":"tail_02"})).unwrap();
        assert!(tail["peak"].is_null());
        assert!(tail["follow_through"].is_null());
        assert!(tail["worst_edge_deg"].is_null());
        assert!(r.get("visibility").is_none());
        let mut request = json!({"kind":"thrust","hit_time":0.5,"prop":0,"view":{}});
        let no_geometry = s.execute_rpc("review_attack", &request).unwrap();
        assert_eq!(no_geometry["visibility"]["available"], false);
        for bad in [json!(true), json!({"yaw":"front"}), json!({"pitch":95.}), json!({"roll":25.})] {
            request["view"]=bad;
            assert!(s.execute_rpc("review_attack", &request).is_err());
        }
        // A rigid face on the hound's head plus a moving staff and an optional second prop.
        let points = [[-0.18,0.2,0.], [0.18,0.2,0.], [0.,0.5,0.]];
        let vertices = points.into_iter().map(|position| crate::mesh::SkinnedVertex {
            position, normal:[0.,0.,1.], uv:[0.;2], joints:[head as u32,0,0,0], weights:[1.,0.,0.,0.]
        }).collect();
        s.model.as_mut().unwrap().primitives.push(crate::mesh::MeshPrimitive {
            name:"face".into(), vertices, indices:vec![0,1,2], material_index:None, morph_targets:vec![]
        });
        let extra = crate::create_builtin_weapon_prop(BuiltinPropKind::Sword, head);
        s.props.push(SavedProp::from(&extra));
        request["view"]=json!({"yaw":180,"pitch":12});
        let rev=s.history.revision();
        let result=s.execute_rpc("review_attack", &request).unwrap();
        let info=&result["visibility"];
        assert_eq!(info["available"], true);
        assert_eq!(info["visible_props"], 2);
        assert_eq!(info["hit_frame"], 15);
        let frames=info["samples"].as_array().unwrap();
        assert!(frames.windows(2).all(|w|w[0]["frame"].as_u64()<w[1]["frame"].as_u64()));
        assert!(frames.iter().any(|v|v["frame"]==15 && v["socket"].is_object() && v["weapon"].is_object()));
        assert_eq!(r["peak_speed"],result["peak_speed"]);
        s.props[1].visible=false;
        assert_eq!(s.execute_rpc("review_attack",&request).unwrap()["visibility"]["visible_props"],1);
        request.as_object_mut().unwrap().remove("prop");
        request["bone"]=json!("head");
        let region=s.execute_rpc("review_attack", &request).unwrap();
        let first=&region["visibility"]["samples"][0];
        assert!(first["socket"].is_object() && first["weapon"].is_null());
        assert_eq!(s.history.revision(),rev);
    }

    #[test]
    fn trim_and_retime_map_prop_and_joint_keys_with_the_active_clip() {
        let mut s = session();
        let mut p = crate::create_builtin_weapon_prop(BuiltinPropKind::Sword, 0);
        for bone in [None, Some(0)] {
            for time in [0., 1., 2.] {
                let mut tf = Transform::IDENTITY;
                tf.translation.x = time as f32;
                p.set_local(bone, tf, Some((0, time)));
            }
        }
        p.set_local(None, Transform::IDENTITY, Some((1, 1.)));
        s.props.push(SavedProp::from(&p));
        let before = s.props.clone();
        let clip = s.stacks[0].clone();
        for (method, args, expected) in [
            ("trim_clip", json!({"start_time":0.5,"end_time":1.5}), vec![(0.,0.5),(0.5,1.),(1.,1.5)]),
            ("retime_segments", json!({"segments":[{"start":0.5,"end":1.5,"speed":2}]}),
                vec![(0.,0.),(0.5,0.5),(0.75,1.),(1.,1.5),(1.5,2.)]),
        ] {
            s.execute_rpc(method, &args).unwrap();
            let edited = s.props.clone();
            for tr in &edited[0].tracks[..2] {
                assert_eq!(tr.keys.iter().map(|(t, tf)| (*t, tf.translation.x)).collect::<Vec<_>>(), expected);
            }
            assert_eq!(edited[0].tracks[2], before[0].tracks[2]);
            let duration = expected.last().unwrap().0;
            assert_eq!(s.stacks[0].duration(), duration);
            s.undo().unwrap();
            assert_eq!(s.props, before);
            assert_eq!(s.stacks[0], clip);
            assert!(s.undo().is_none());
            s.redo().unwrap();
            assert_eq!(s.props, edited);
            assert_eq!(s.stacks[0].duration(), duration);
            s.undo().unwrap();
        }
    }

    #[test]
    fn failed_pose_keeps_bypassed_layers_auto_fix_and_history() {
        let mut s = session();
        let st = &mut s.stacks[0];
        st.add_layer("edit", LayerMode::Override);
        let fix = st.add_layer("fix", LayerMode::Override);
        st.layers[fix].is_auto_fix = true;
        st.auto_fix.enabled = true;
        s.execute_rpc("isolate_items", &json!({"group":"layers","action":"bypass"})).unwrap();
        let before = s.stacks.clone();
        let rev = s.history.revision();
        assert!(s.execute_rpc("set_bone_pose", &json!({"bone":"pelvis","time":1.0,"from":"invalid"})).is_err());
        assert_eq!(s.stacks, before);
        assert_eq!(s.history.revision(), rev);
        assert_eq!(s.play_time, 0.);
        s.execute_rpc("isolate_items", &json!({"group":"layers","action":"restore"})).unwrap();
        assert!(s.stacks[0].layers.iter().all(|l| l.enabled));
    }

    #[test]
    fn prop_bone_pose_honors_session_and_per_call_limits() {
        let mut s = session();
        s.execute_rpc("attach_prop", &json!({"bone":"hand_r","builtin":"sword"})).unwrap();
        s.joint_limits.insert("prop_root".into(), crate::JointLimit {
            min_deg: Vec3::splat(-15.), max_deg: Vec3::splat(15.),
        });
        for (limits, request, clamped) in [
            (true, Value::Null, true), (true, json!(false), false),
            (false, Value::Null, false), (false, json!(true), true),
        ] {
            s.ik_limits = limits;
            let result = s.execute_rpc("set_prop_bone_pose", &json!({
                "index":0, "bone":0, "rotation_deg":[60,0,0], "time":0.5, "apply_limits":request
            })).unwrap();
            assert_eq!(result["clamped"], clamped);
            let rotation = s.props[0].tracks[0].keys[0].1.rotation;
            let expected = if clamped { 15. } else { 60. };
            assert!((rotation.angle_between(Quat::IDENTITY).to_degrees() - expected).abs() < 0.01);
            s.undo().unwrap();
            assert!(s.props[0].tracks.is_empty());
        }
        crate::set_joint_limit_overrides(Default::default());
    }

    #[test]
    fn with_auto_fix_on_a_bone_set_over_mcp_shows_and_undoes() {
        let mut s = session();
        // The hips walk 5 cm too low, so both feet go through the floor and the fix bends the legs.
        let skel = s.model.as_ref().unwrap().skeleton.clone();
        for (t, z) in [(0.0, 0.0), (2.0, 1.0)] {
            let mut tf = skel.bones[2].rest_local;
            tf.translation += Vec3::new(0.0, -0.05, z);
            s.stacks[0].base.set_bone_key(2, t, tf, 1e-4);
        }
        let r = s.execute_rpc("set_auto_fix", &json!({ "enabled": true })).unwrap();
        eprintln!("set_auto_fix: {r}");
        assert_eq!(r["config"]["expert_enabled"], true);
        let layer = s.stacks[0].auto_fix_layer_index().expect("a fix layer");
        assert!(s.stacks[0].layers[layer].bone_mask.contains(&16), "{:?}", s.stacks[0].layers[layer].bone_mask);
        assert_eq!(s.execute_rpc("get_auto_fix", &json!({})).unwrap()["layer_present"], true);
        let thigh = |s: &AnimSession| s.stacks[0].evaluate(&skel, 1.0)[16].rotation;
        let (before, want) = (thigh(&s), Quat::from_rotation_x(-30f32.to_radians()));

        // Swinging the leg forward lifts its foot off the floor, so the fix leaves it alone.
        let r = s
            .execute_rpc("set_bone_pose", &json!({ "bone": "thigh_l", "time": 1.0, "rotation_deg": [-30.0, 0.0, 0.0], "apply_limits": false }))
            .unwrap();
        let after = thigh(&s);
        eprintln!(
            "set_bone_pose: {r}; thigh_l at 1 s is {:.2} deg from the edit (was {:.2})",
            after.angle_between(want).to_degrees(),
            before.angle_between(want).to_degrees()
        );
        assert!(after.angle_between(want) < 1e-3, "the old fix covers the edit");
        assert!(s.stacks[0].layers.iter().all(|l| l.enabled));

        s.execute_rpc("undo", &json!({})).unwrap();
        assert!(thigh(&s).angle_between(before) < 1e-4, "undo brings back the fixed pose");
        assert!(s.stacks[0].layers.iter().all(|l| l.enabled), "undo left the fix hidden");

        let r = s.execute_rpc("set_auto_fix", &json!({ "detach": true })).unwrap();
        assert_eq!(r["detached"], true);
        assert!(s.stacks[0].auto_fix_layer_index().is_none() && !s.stacks[0].auto_fix.enabled);
        assert!(!s.stacks[0].auto_fix.expert_enabled);
        assert_eq!(s.stacks[0].layers[0].name, "자동 보정 (편집용)");
    }

    #[test]
    fn live_expert_rpc_does_not_reapply_simple_fixes() {
        let mut s = session();
        s.stacks[0].auto_fix.enabled = true;
        s.stacks[0].auto_fix.floor_y = 0.25;
        s.refresh_auto_fix_at(0).unwrap();
        assert!(s.stacks[0].auto_fix_layer_index().is_some());
        let args = json!({ "bone": "spine_01", "time": 1.0, "rotation_deg": [0.0, 10.0, 0.0] });
        let r = s.execute_rpc_in_mode("set_bone_pose", &args, true).unwrap();
        assert!(r.get("auto_fix").is_none() && s.stacks[0].auto_fix_layer_index().is_none());
        s.execute_rpc_in_mode("undo", &json!({}), true).unwrap();
        assert!(s.stacks[0].auto_fix_layer_index().is_some());
        s.execute_rpc_in_mode("set_auto_fix", &json!({ "enabled": true }), true).unwrap();
        let r = s.execute_rpc_in_mode("set_bone_pose", &args, true).unwrap();
        assert!(r.get("auto_fix").is_some());
    }

    #[test]
    fn auto_fix_is_off_unless_asked_and_off_changes_nothing() {
        let mut s = session();
        let before = s.stacks[0].clone();
        s.execute_rpc("set_bone_pose", &json!({ "bone": "spine_01", "time": 1.0, "rotation_deg": [0.0, 10.0, 0.0] })).unwrap();
        assert!(!s.stacks[0].auto_fix.enabled && s.stacks[0].layers.is_empty());
        assert_ne!(before, s.stacks[0]);
    }

    #[test]
    fn set_main_joint_undoes_and_redoes_without_a_window() {
        for clip_open in [true, false] {
            let mut s = session();
            if !clip_open {
                s.active_stack = None;
            }
            let name = s.model.as_ref().unwrap().skeleton.bones[2].name.clone();
            s.execute_rpc("set_main_joint", &json!({ "bone": name, "mode": "aux" })).unwrap();
            assert_eq!(s.main_joint_overrides.get(&name), Some(&false));
            // Setting the same mark again changes nothing and leaves no step.
            s.execute_rpc("set_main_joint", &json!({ "bone": name, "mode": "aux" })).unwrap();
            s.execute_rpc("undo", &json!({})).unwrap();
            assert!(s.main_joint_overrides.is_empty(), "clip open: {clip_open}");
            assert!(s.execute_rpc("undo", &json!({})).is_err(), "the repeated mark left a step");
            s.execute_rpc("redo", &json!({})).unwrap();
            assert_eq!(s.main_joint_overrides.get(&name), Some(&false));
        }
    }

    #[test]
    fn main_joints_set_by_hand_are_saved_and_cleared_by_another_model() {
        let _maps = crate::ik::tests::LIMIT_MAPS.lock().unwrap_or_else(|e| e.into_inner());
        let knight = Path::new(r"C:\Users\jin\Documents\DoM_SourceArt\Monster\D1_Knight_v3\out\SK_DOM_KnightV3.fbx");
        if !knight.exists() {
            eprintln!("skipped: {} is not on this machine", knight.display());
            return;
        }
        let mut s = AnimSession::default();
        s.load_model_path(knight).unwrap();
        let skel = s.model.as_ref().unwrap().skeleton.clone();
        let body = read_body(&skel);
        let cloth = (0..skel.bones.len()).find(|&b| body.hangs[b] && !body.is_main_joint(&skel, b)).expect("the knight has cloth bones");
        let cloth_name = skel.bones[cloth].name.clone();
        let twin = body.mirror[cloth].map(|t| skel.bones[t].name.clone());
        let set = s.execute_rpc("set_main_joint", &json!({ "bone": cloth_name, "mode": "main", "mirror": true })).unwrap();
        assert_eq!(set["changed"].as_array().unwrap().len(), 1 + usize::from(twin.is_some()), "{set}");
        let read = s.execute_rpc("get_main_joints", &json!({})).unwrap();
        assert!(read["main_bones"].as_array().unwrap().contains(&json!(cloth_name)));
        let lim = crate::ik::AnatomicalJointLimit {
            bend_deg: 100.0,
            reverse_deg: 0.0,
            swing_deg: 180.0,
            twist_deg: 180.0,
            ..Default::default()
        };
        s.anatomical_joint_limits.insert("calf_l".to_string(), lim);

        let path = std::env::temp_dir().join(format!("animstudio_main_joints_{}.animproj.json", std::process::id()));
        s.save_project_path(&path).unwrap();
        s.execute_rpc("set_main_joint", &json!({ "bone": cloth_name, "mode": "auto" })).unwrap();
        assert!(!s.main_joint_overrides.contains_key(&cloth_name));
        s.anatomical_joint_limits.clear();
        s.open_project_path(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        assert_eq!(s.main_joint_overrides.get(&cloth_name), Some(&true));
        assert_eq!(twin.as_ref().map(|t| s.main_joint_overrides.get(t)), twin.as_ref().map(|_| Some(&true)));
        assert_eq!(crate::ik::anatomical_limit_overrides().get("calf_l"), Some(&lim));

        // Another model starts automatic.
        s.load_model_path(knight).unwrap();
        assert!(s.main_joint_overrides.is_empty() && crate::ik::anatomical_limit_overrides().is_empty());
        eprintln!("knight: cloth {cloth_name} (twin {twin:?}) kept through save and open, cleared by a new model");
        assert!(s.execute_rpc("set_main_joint", &json!({ "bone": cloth_name, "mode": "maybe" })).is_err());
    }

    #[test]
    fn body_limits_are_checked_and_applied_on_a_layer() {
        let mut s = session();
        // The neck thrown 120 degrees back, held for the whole clip.
        let pose = s.execute_rpc("get_bone_pose", &json!({ "bone": "neck_01" })).unwrap();
        assert!(pose.is_object());
        let neck = s.model.as_ref().unwrap().skeleton.find_bone_by_name("neck_01").unwrap();
        let mut tf = s.model.as_ref().unwrap().skeleton.bones[neck].rest_local;
        tf.rotation = Quat::from_rotation_x(-120.0_f32.to_radians());
        s.stacks[0].base.set_bone_key(neck, 0.0, tf, 1e-4);
        s.stacks[0].base.set_bone_key(neck, 2.0, tf, 1e-4);

        let r = s.execute_rpc("check_body_limits", &json!({ "show_limits": true })).unwrap();
        assert_eq!(r["counts"]["range"], 1, "{r}");
        assert_eq!(r["findings"][0]["joint"], "목");
        assert_eq!(r["limits"]["neck"]["swing"][2], 70.0);
        // A wider neck in the request passes it.
        let wide = s.execute_rpc("check_body_limits", &json!({ "limits": { "neck": { "swing": [50, 45, 130, 45] } } })).unwrap();
        assert!(wide["counts"]["range"].is_null(), "{wide}");
        assert!(s.execute_rpc("check_body_limits", &json!({ "limits": { "nek": {} } })).is_err());

        let a = s.execute_rpc("apply_body_limits", &json!({})).unwrap();
        assert_eq!(a["baked"]["layer_index"], 0, "{a}");
        assert!(a["report"]["counts"]["range"].is_null(), "{a}");
        assert_eq!(s.stacks[0].layers.len(), 1);
        // Nothing left to fix: no second layer, and no step that undo would waste.
        let again = s.execute_rpc("apply_body_limits", &json!({})).unwrap();
        assert!(again["baked"].is_null());
        assert_eq!(s.stacks[0].layers.len(), 1);
        assert!(s.execute_rpc("pin_bone_range", &json!({ "bone": "pelvis" })).is_err());
        s.execute_rpc("undo", &json!({})).unwrap();
        assert!(s.stacks[0].layers.is_empty());
    }

    #[test]
    fn unchanged_and_rejected_edits_do_not_consume_redo() {
        let mut s = session();
        s.execute_rpc("add_layer", &json!({"name":"L"})).unwrap();
        for name in ["A", "B"] {
            s.execute_rpc("add_marker", &json!({"name":name,"time":0.2})).unwrap();
        }
        s.execute_rpc("delete_clip", &json!({"index":0})).unwrap();
        assert!(s.stacks.is_empty());
        s.undo().unwrap();
        let before = s.stacks.clone();
        let rev = s.history.revision();
        s.execute_rpc("add_marker", &json!({"name":"A","time":0.2})).unwrap();
        s.execute_rpc("set_layer_weight", &json!({"layer_index":0,"weight":1.0})).unwrap();
        assert!(s.execute_rpc("remove_constraint", &json!({"index":0})).is_err());
        assert_eq!(s.stacks, before);
        assert_eq!(s.history.revision(), rev);
        assert_eq!(s.redo().as_deref(), Some("MCP delete_clip"));
        assert!(s.stacks.is_empty() && s.active_stack.is_none());
        s.undo().unwrap();
        assert_eq!(s.stacks, before);
    }

    #[test]
    fn clips_can_be_selected_duplicated_and_renamed() {
        let mut s = session();
        let r = s.execute_rpc("duplicate_clip", &json!({ "name": "Copy" })).unwrap();
        assert_eq!(r["clip_index"], 1);
        assert_eq!(s.active_stack, Some(1));
        s.execute_rpc("rename_clip", &json!({ "index": 0, "name": "Atk" })).unwrap();
        s.execute_rpc("select_clip", &json!({ "index": 0 })).unwrap();
        assert_eq!(s.active_stack, Some(0));
        assert_eq!(s.stacks[0].base.name, "Atk");
        assert_eq!(s.stacks[1].base.name, "Copy");
        assert!(s.execute_rpc("select_clip", &json!({ "index": 5 })).is_err());
    }

    #[test]
    fn mcp_select_layer_switches_between_layer_and_base() {
        let mut s = session();
        let mut go = |method: &str, params: Value| s.execute_rpc(method, &params);
        go("add_layer", json!({ "name": "Cape" })).unwrap();
        go("add_layer", json!({ "name": "Fix" })).unwrap();
        // The base has the pelvis keys; a new layer has none.
        let mut keys = |layer: Value| {
            let r = go("select_layer", json!({ "layer": layer })).unwrap();
            (r, go("list_keys", json!({})).unwrap().to_string().contains("pelvis"))
        };
        let base = json!({ "active_layer": null, "layer_name": "base" });
        assert_eq!(keys(json!("Cape")), (json!({ "active_layer": 0, "layer_name": "Cape" }), false));
        assert_eq!(keys(Value::Null), (base.clone(), true));
        assert_eq!(keys(json!(1)), (json!({ "active_layer": 1, "layer_name": "Fix" }), false));
        assert_eq!(keys(json!("base")), (base, true));

        assert!(go("select_layer", json!({ "layer": 2 })).is_err());
        assert!(go("select_layer", json!({ "layer": -1 })).is_err());
        assert!(go("select_layer", json!({ "layer": "Nope" })).unwrap_err().contains("Cape"));
        // Picking a layer is no step of its own: undo takes back the last edit, and that edit went to the base.
        let head = |s: &AnimSession| s.stacks[0].base.tracks.iter().any(|t| t.bone_index == 7 && !t.is_empty());
        go("set_bone_pose", json!({ "bone": "head", "rotate_by_deg": [0, 20, 0] })).unwrap();
        go("select_layer", json!({ "layer": "Cape" })).unwrap();
        assert!(head(&s) && s.stacks[0].layers.iter().all(|l| l.clip.tracks.iter().all(|t| t.is_empty())));
        s.execute_rpc("undo", &json!({})).unwrap();
        assert!(!head(&s) && s.stacks[0].layers.len() == 2);

        s.execute_rpc("add_layer", &json!({ "name": "Cape" })).unwrap();
        assert!(s.execute_rpc("select_layer", &json!({ "layer": "Cape" })).unwrap_err().contains("[0, 2]"));
        s.stacks[0].layers[1].is_auto_fix = true;
        assert!(s.execute_rpc("select_layer", &json!({ "layer": 1 })).is_err());
        assert_eq!(s.stacks[0].active_layer, Some(2), "a refused call changes nothing");
    }

    #[test]
    fn ranged_ik_constraint_tracks_pole_across_window() {
        use crate::constraints::ConstraintKind;
        let mut s = session();
        let skel = s.model.as_ref().unwrap().skeleton.clone();
        let bone = |n: &str| skel.find_bone_by_name(n).unwrap();
        let (pelvis, thigh, calf, foot) = (bone("pelvis"), bone("thigh_l"), bone("calf_l"), bone("foot_l"));
        // Knees bent, the body turns 120 degrees around the left foot, which stays where it is.
        let mut crouch = skel.rest_pose();
        crouch[thigh].rotation = Quat::from_rotation_x(-0.6);
        crouch[calf].rotation = Quat::from_rotation_x(1.2);
        let ankle = skel.compute_world_matrices(&crouch)[foot].w_axis.truncate();
        let hips = crouch[pelvis].translation;
        let clip = &mut s.stacks[0].base;
        *clip = Clip::new_empty("Pivot", 2.0, 30.0);
        for f in 0..=60 {
            let turn = Quat::from_rotation_y((f as f32 / 60.0 * 120.0).to_radians());
            let at = Transform { translation: ankle + turn * (hips - ankle), rotation: turn, ..crouch[pelvis] };
            clip.set_bone_key(pelvis, f as f64 / 30.0, at, 1e-5);
            clip.set_bone_key(thigh, f as f64 / 30.0, crouch[thigh], 1e-5);
            clip.set_bone_key(calf, f as f64 / 30.0, crouch[calf], 1e-5);
        }
        let free = s.stacks[0].clone();

        // How far the knee and the ankle are from where the animation has them, at worst, in metres.
        let mut off = |extra: Value| {
            let mut args = json!({ "kind": "ik_target", "bone": "foot_l", "start_time": 0.5, "end_time": 1.5 });
            args.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            s.stacks[0] = free.clone();
            s.execute_rpc("add_constraint", &args).unwrap();
            let ConstraintKind::IkTarget { pole_keys, .. } = &s.stacks[0].constraints[0].kind else { panic!() };
            let mut worst = [0.0_f32; 2];
            for half in 0..=120 {
                let t = half as f64 / 60.0;
                let [a, b] = [&free, &s.stacks[0]].map(|st| skel.compute_world_matrices(&st.evaluate(&skel, t)));
                for (w, bi) in worst.iter_mut().zip([calf, foot]) {
                    *w = w.max(a[bi].w_axis.truncate().distance(b[bi].w_axis.truncate()));
                }
            }
            (pole_keys.clone(), worst)
        };
        let (poles, [knee, foot_off]) = off(json!({}));
        assert!(poles.is_empty() && knee < 2e-3 && foot_off < 2e-3, "{poles:?} knee {knee} ankle {foot_off}");
        // The old way, still there when asked for: the knee stays behind and the ankle jumps as the hold lets go.
        let (poles, [knee, foot_off]) = off(json!({ "auto_pole": false }));
        assert!(poles.len() == 1 && knee > 0.1 && foot_off > 0.02, "{poles:?} knee {knee} ankle {foot_off}");
        let (poles, _) = off(json!({ "pole_world": [0.1, 0.5, 2.0] }));
        assert_eq!(poles, [(0.5, Vec3::new(0.1, 0.5, 2.0))]);
        // Without a window the pole is one key, as before.
        let (poles, _) = off(json!({ "start_time": null, "end_time": null, "time": 0.5 }));
        assert_eq!(poles.len(), 1);
    }

    #[test]
    fn clips_layers_and_keys_can_be_deleted() {
        let mut s = session();
        s.execute_rpc("duplicate_clip", &json!({ "name": "B" })).unwrap();
        s.execute_rpc("duplicate_clip", &json!({ "name": "C" })).unwrap();
        // The active clip stays the active one when an earlier clip goes.
        let r = s.execute_rpc("delete_clip", &json!({ "index": 0 })).unwrap();
        assert_eq!((r["deleted"].as_str(), r["clips"][1]["name"].as_str(), s.active_stack), (Some("Take"), Some("C"), Some(1)));
        s.execute_rpc("delete_clip", &json!({ "index": 1 })).unwrap();
        assert_eq!(s.stacks[s.active_stack.unwrap()].base.name, "B");
        assert!(s.execute_rpc("delete_clip", &json!({ "index": 1 })).is_err());

        assert_eq!(s.execute_rpc("delete_keys", &json!({ "bones": ["head"], "start_time": 0.0, "end_time": 2.0 })).unwrap()["removed_keys"], 0);
        // A key takes its kind with it, so a key made there later starts plain.
        assert!(s.execute_rpc("set_key_kind", &json!({ "time": 2.0, "kind": "extreme" })).unwrap()["keys_marked"].as_u64().unwrap() > 0);
        assert!(s.execute_rpc("list_keys", &json!({})).unwrap().to_string().contains("extreme"));
        assert!(s.execute_rpc("delete_keys", &json!({ "time": 2.0 })).unwrap()["removed_keys"].as_u64().unwrap() > 0);
        assert!(s.stacks[0].base.tracks.iter().all(|tr| tr.key_kinds.is_empty()));
        assert!(s.stacks[0].base.all_key_times().iter().all(|&t| t < 1.0));

        s.execute_rpc("add_layer", &json!({ "name": "L" })).unwrap();
        assert!(s.execute_rpc("delete_layer", &json!({ "layer_index": 1 })).is_err());
        s.execute_rpc("delete_layer", &json!({ "layer_index": 0 })).unwrap();
        assert!(s.stacks[0].layers.is_empty());
        s.execute_rpc("undo", &json!({})).unwrap();
        assert_eq!(s.stacks[0].layers.len(), 1);

        s.execute_rpc("delete_clip", &json!({ "index": 0 })).unwrap();
        assert!(s.active_stack.is_none() && s.stacks.is_empty());
    }

    #[test]
    fn set_bone_pose_stops_a_knee_bent_the_wrong_way_and_says_so() {
        let mut s = session();
        let calf = s.model.as_ref().unwrap().skeleton.find_bone_by_name("calf_l").unwrap();
        // About world +X the shin folds back, so -70 bends the knee the wrong way.
        let wrong = json!({ "bone": "calf_l", "time": 0.5, "rotate_by_deg": [-70, 0, 0], "space": "world" });
        let out = s.execute_rpc("set_bone_pose", &wrong).unwrap();
        let hit = &out["clamped"][0];
        assert_eq!(hit["bone"], "calf_l");
        assert!(hit["reason"].as_str().unwrap().contains("왼 무릎은 반대로 굽지 않습니다"), "{out}");
        assert_eq!(hit["limit_deg"], 5.0);
        let rest = s.model.as_ref().unwrap().skeleton.bones[calf].rest_local.rotation;
        assert!(s.working_pose[calf].rotation.angle_between(rest).to_degrees() < 20.0);
        // Its own way goes through untouched, and limits can be turned off.
        let own = s.execute_rpc("set_bone_pose", &json!({ "bone": "calf_l", "time": 1.0, "rotate_by_deg": [70, 0, 0], "space": "world" })).unwrap();
        assert!(own.get("clamped").is_none(), "{own}");
        s.execute_rpc("set_time", &json!({ "time": 1.5 })).unwrap();
        let before = s.working_pose[calf].rotation;
        let free = s.execute_rpc("set_bone_pose", &json!({ "bone": "calf_l", "time": 1.5, "rotate_by_deg": [-70, 0, 0], "space": "world", "apply_limits": false })).unwrap();
        assert!(free.get("clamped").is_none(), "{free}");
        assert!((s.working_pose[calf].rotation.angle_between(before).to_degrees() - 70.0).abs() < 0.5);
    }

    #[test]
    fn backwards_ranges_are_refused_and_a_key_past_the_end_is_told() {
        let mut s = session();
        assert!(s.execute_rpc("trim_clip", &json!({ "start_time": 1.0, "end_time": 0.5 })).is_err());
        assert!(s.execute_rpc("copy_range", &json!({ "start_time": 1.0, "end_time": 0.5, "insert_at": 0.0 })).is_err());
        assert!(s.execute_rpc("retime_segments", &json!({ "segments": [{ "start": 0.0, "end": 1.0, "speed": 0.0 }] })).is_err());
        assert_eq!(s.stacks[0].duration(), 2.0);
        let inside = s.execute_rpc("set_bone_pose", &json!({ "bone": "head", "time": 1.0, "rotate_by_deg": [5, 0, 0] })).unwrap();
        assert!(inside["clip_extended"].is_null());
        let past = s.execute_rpc("set_bone_pose", &json!({ "bone": "head", "time": 9.0, "rotate_by_deg": [5, 0, 0] })).unwrap();
        assert!(past["clip_extended"].as_str().unwrap().contains("9.00"), "{past}");
    }

    #[test]
    fn an_export_takes_the_clips_it_is_asked_for() {
        let mut s = session();
        s.execute_rpc("duplicate_clip", &json!({ "name": "B" })).unwrap();
        let (all, _) = s.clips_to_export(&json!({})).unwrap();
        assert_eq!(all.len(), 2);
        let (some, told) = s.clips_to_export(&json!({ "clips": ["B", 0] })).unwrap();
        assert_eq!(some.iter().map(|c| c.base.name.as_str()).collect::<Vec<_>>(), ["B", "Take"]);
        assert_eq!(told[0]["name"], "B");
        assert!(s.clips_to_export(&json!({ "clips": ["nope"] })).is_err());
        s.execute_rpc("rename_clip", &json!({ "index": 0, "name": "B" })).unwrap();
        assert!(s.clips_to_export(&json!({ "clips": ["B"] })).unwrap_err().contains("번호"));
        assert!(s.clips_to_export(&json!({ "clips": [] })).is_err());
    }

    #[test]
    fn signed_blade_metadata_survives_attach_undo_and_project_reload() {
        let mut s = session();
        let attach = |edge: Value, double: bool| json!({"bone": "hand_r", "builtin": "sword", "blade_edge": edge, "double_edged": double});
        let a = s.execute_rpc("attach_prop", &attach(json!("-x"), false)).unwrap();
        assert_eq!(a["props"][0]["double_edged"], false);
        let first = s.weapon().unwrap().unwrap();
        assert_eq!(first.edge, Some(-Vec3::X));
        assert!(!first.double_edged);
        let tmp = std::env::temp_dir().join(format!("animstudio_edge_{}.animproj.json", std::process::id()));
        crate::project::save_project(&tmp, &s.to_project().unwrap()).unwrap();
        let loaded = crate::project::load_project(&tmp).unwrap();
        std::fs::remove_file(tmp).unwrap();
        let store = PresetStore::new(PresetStore::default_root_dir());
        let restored = loaded.props[0].rebuild(&store).unwrap();
        assert_eq!(SavedProp::from(&restored), s.props[0]);
        assert_eq!(crate::motion_ops::blade_edge_spec(&restored), Some((-Vec3::X, false)));
        let mut legacy = serde_json::to_value(&loaded.props[0]).unwrap();
        for field in ["double_edged", "blade_edge_local"] {
            legacy.as_object_mut().unwrap().remove(field);
        }
        let old: SavedProp = serde_json::from_value(legacy).unwrap();
        assert_eq!(crate::motion_ops::blade_edge_spec(&old.rebuild(&store).unwrap()), Some((Vec3::X, true)));
        s.execute_rpc("attach_prop", &attach(json!([2, 0, 0]), true)).unwrap();
        let p = &s.execute_rpc("get_scene_info", &json!({})).unwrap()["props"][0];
        assert_eq!(p["blade_edge_local"], json!([1.0, 0.0, 0.0]));
        assert_eq!(p["double_edged"], true);
        assert_eq!(p["grip_edge_side"], "unknown");
        s.execute_rpc("undo", &json!({})).unwrap();
        assert_eq!(s.props[0], loaded.props[0]);
        assert!(s.execute_rpc("attach_prop", &attach(json!([0,0,0]), false)).is_err());
        assert!(s.execute_rpc("attach_prop", &attach(json!("x"), false)).is_err());
    }

    #[test]
    fn a_fingerless_hand_does_not_flip_an_automatic_edge_to_match_a_fallback_axis() {
        let mut s = session();
        s.execute_rpc("attach_prop", &json!({"bone":"hand_r", "builtin":"sword", "offset_rotation_deg":[0,180,0]})).unwrap();
        let scene = s.execute_rpc("get_scene_info", &json!({})).unwrap();
        assert_eq!(scene["props"][0]["grip_edge_side"], "unknown");
        assert!(s.weapon().unwrap().unwrap().edge.unwrap().x < -0.99);
    }

    fn signed_plan(mode: &str) -> Value {
        json!({
            "name": "signed", "duration": 2.0, "life": 0.0, "cut_edge": mode,
            "hips": [[0.0, 0, 0, 0], [0.7, 30, 0, 0], [1.0, -30, 0, 0], [2.0, 0, 0, 0]],
            "chest": [[0.0, 0, 0, 0], [0.7, 70, 0, 0], [1.0, -60, 0, 0], [2.0, 0, 0, 0]]
        })
    }

    fn signed_swing(double: bool, mode: &str) -> (AnimSession, Value) {
        let mut s = session();
        s.stacks[0].base.tracks.clear();
        s.sync_working_pose();
        s.execute_rpc("attach_prop", &json!({"bone":"hand_r", "builtin":"sword", "blade_edge":"+x",
            "double_edged":double, "offset_rotation_deg":[0,90,0]})).unwrap();
        let plan = signed_plan(mode);
        let result = s.execute_rpc("compose_motion", &json!({"plan":plan})).unwrap();
        (s, result["report"].clone())
    }

    #[test]
    fn double_edged_cuts_switch_sides_and_review_rejects_the_opposite() {
        for (wanted, opposite) in [("outer", "inner"), ("inner", "outer")] {
            let (mut s, report) = signed_swing(true, wanted);
            assert_eq!(report["weapon_double_edged"], true);
            assert_eq!(report["cut_edge_used"], wanted, "{report}");
            assert!(report["start_pose"]["blade_edge"].is_array());
            assert_eq!(report["start_pose"]["grip_edge_side"], "unknown");
            let matching = s.execute_rpc("review_intent", &json!({"cut_edge":wanted})).unwrap();
            assert_eq!(matching["numbers"]["edge_off_deg"], report["edge_off_deg"]);
            let review = s.execute_rpc("review_intent", &json!({"cut_edge":opposite})).unwrap();
            assert_eq!(review["numbers"]["cut_edge_used"], wanted, "{review}");
            assert!(review["numbers"]["edge_off_deg"].as_f64().unwrap() > 120.0);
            assert!(review["checks"].as_array().unwrap().iter().any(|v| v["about"] == "칼날" && v["verdict"] == "없음"));
        }
    }

    #[test]
    fn auto_coverage_uses_the_planned_target_instead_of_a_larger_person() {
        let (mut s, _) = signed_swing(true, "outer");
        let mut plan = signed_plan("outer");
        plan["target"] = json!({"distance":0.9, "height":[4.,4.1], "radius":0.03});
        plan["strike"] = json!({"time":0.8,"window":0.12});
        let request = json!({"base_clip":0,"seconds":0.5,"plan":plan});
        let result = s.execute_rpc("refine_motion", &request).unwrap();
        assert_eq!(result["hit_coverage"], json!([0.0]));
        assert_eq!(result["report"]["strike"]["contact"]["any"],false);
        assert_eq!(result["plan"]["target"], plan["target"]);
        assert_eq!(result["plan"]["strike"], plan["strike"]);
    }

    #[test]
    fn refine_motion_keeps_the_requested_reverse_edge_in_the_plan_and_review() {
        let (mut s, _) = signed_swing(true, "inner");
        let mut plan = signed_plan("inner");
        plan["target"] = json!({"distance":5.0});
        let result = s.execute_rpc("refine_motion", &json!({"base_clip":0, "seconds":0.5, "plan":plan})).unwrap();
        assert_eq!(result["plan"]["cut_edge"], "inner");
        let review = s.execute_rpc("review_intent", &json!({"cut_edge":"inner", "target":{"distance":5.0}})).unwrap();
        assert_eq!(result["intent"]["numbers"], review["numbers"]);
        assert_eq!(result["report"]["cut_edge_used"], "inner");
        assert_eq!(result["report"]["edge_off_deg"], review["numbers"]["edge_off_deg"]);
    }

    #[test]
    fn single_edged_reverse_cut_warns_and_optimizes_only_the_front() {
        let (_, outer) = signed_swing(false, "outer");
        let (mut s, report) = signed_swing(false, "inner");
        assert_eq!(report["cut_edge_used"], "outer", "{report}");
        assert_eq!(report["edge_off_deg"], outer["edge_off_deg"]);
        assert!(report["warnings"].to_string().contains("칼등"));
        // Flip only the prop on the baked clip to force a real spine hit without re-optimizing.
        s.execute_rpc("attach_prop", &json!({"bone":"hand_r", "builtin":"sword", "blade_edge":"-x",
            "double_edged":false, "offset_rotation_deg":[0,90,0]})).unwrap();
        for mode in ["inner", "outer", "auto"] {
            let review = s.execute_rpc("review_intent", &json!({"cut_edge":mode})).unwrap();
            assert_eq!(review["numbers"]["cut_edge_used"], "back_spine");
            assert!(review["numbers"]["edge_off_deg"].as_f64().unwrap() > 120.0, "{review}");
            assert!(review["checks"].as_array().unwrap().iter().any(|v| v["about"] == "칼날" && v["verdict"] == "없음" && v["found"].to_string().contains("칼등")));
        }
        assert!(s.execute_rpc("review_intent", &json!({"cut_edge":"bad"})).is_err());
    }

    /// The same swing with a round staff and with a sword: only the sword has an edge to lead with.
    #[test]
    fn a_composed_swing_cuts_with_the_edge_of_the_blade() {
        let plan = json!({
            "name": "cut", "duration": 2.0, "life": 0.0,
            "hips": [[0.0, 0, 0, 0], [0.7, 30, 0, 0], [1.0, -30, 0, 0], [2.0, 0, 0, 0]],
            "chest": [[0.0, 0, 0, 0], [0.7, 70, 0, 0], [1.0, -60, 0, 0], [2.0, 0, 0, 0]]
        });
        let mut s = session();
        steady(&mut s);
        s.execute_rpc("attach_prop", &json!({ "bone": "hand_r", "builtin": "staff" })).unwrap();
        assert!(s.execute_rpc("compose_motion", &json!({ "plan": plan })).unwrap()["report"]["edge_off_deg"].is_null());
        s.execute_rpc("detach_prop", &json!({})).unwrap();
        // However the sword is turned in the fist, the wrist rolls the edge into the swing.
        for turn in [0.0, 90.0] {
            let grip = json!({ "bone": "hand_r", "builtin": "sword", "offset_rotation_deg": [0.0, turn, 0.0] });
            s.execute_rpc("attach_prop", &grip).unwrap();
            let r = s.execute_rpc("compose_motion", &json!({ "base_clip": 0, "plan": plan })).unwrap();
            let off = r["report"]["edge_off_deg"].as_f64().unwrap();
            assert!(off <= 30.0, "{turn}: {off}");
            let seen = s.execute_rpc("review_intent", &json!({})).unwrap();
            assert_eq!(r["report"]["edge_off_deg"], seen["numbers"]["edge_off_deg"]);
            assert_eq!(r["report"]["cut_edge_used"], seen["numbers"]["cut_edge_used"]);
            assert!(seen["checks"].as_array().unwrap().iter().any(|c| c["about"] == "칼날" && c["verdict"] == "좋음"), "{seen}");
        }
    }

    #[test]
    fn bone_curve_samples_world_positions_over_a_range() {
        let mut s = session();
        let r = s
            .execute_rpc("sample_bone_curve", &json!({ "bone": "pelvis", "start_time": 0.0, "end_time": 2.0, "step": 0.5 }))
            .unwrap();
        assert_eq!(r["times"].as_array().unwrap().len(), 5);
        let z: Vec<f64> = r["bones"]["pelvis"]["world_position"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p[2].as_f64().unwrap())
            .collect();
        assert!((z[2] - 0.5).abs() < 1e-3 && (z[4] - 1.0).abs() < 1e-3, "{z:?}");
        // Forward of this rig is +Z.
        assert!((r["character_forward"][0][2].as_f64().unwrap() - 1.0).abs() < 1e-3);
        let only = s.execute_rpc("sample_bone_curve", &json!({ "bone": "pelvis", "include": ["world_position"] })).unwrap();
        assert_eq!(only["bones"]["pelvis"].as_object().unwrap().len(), 1);
        assert!(s.execute_rpc("sample_bone_curve", &json!({ "bone": "pelvis", "include": ["pos"] })).is_err());
    }

    #[test]
    fn character_space_rotation_pitches_about_the_character_right_axis() {
        let mut s = session();
        // Lean the spine forward 30 degrees: the head should move toward +Z (forward) and down.
        let before = s.model.as_ref().unwrap().skeleton.compute_world_matrices(&s.working_pose)[7].w_axis;
        s.execute_rpc(
            "set_bone_pose",
            &json!({ "bone": "spine_01", "time": 0.0, "rotate_by_deg": [30.0, 0.0, 0.0], "space": "character" }),
        )
        .unwrap();
        let after = s.model.as_ref().unwrap().skeleton.compute_world_matrices(&s.working_pose)[7].w_axis;
        assert!(after.z > before.z + 0.2, "head z {} -> {}", before.z, after.z);
        assert!(after.y < before.y);
    }

    #[test]
    fn copy_range_inserts_and_lengthens_the_clip() {
        let mut s = session();
        let r = s
            .execute_rpc("copy_range", &json!({ "start_time": 0.0, "end_time": 1.0, "insert_at": 2.0, "blend_sec": 0.0 }))
            .unwrap();
        assert!((r["duration"].as_f64().unwrap() - 3.0).abs() < 1e-6);
        // After the end the copy replays 0..1: pelvis z back at 0 then 0.5.
        let st = s.current_stack().unwrap();
        let skel = &s.model.as_ref().unwrap().skeleton;
        let z = |t: f64| st.evaluate(skel, t)[2].translation.z;
        assert!((z(1.0) - 0.5).abs() < 1e-3);
        assert!((z(2.0 + 1e-3) - 0.0).abs() < 1e-2);
        assert!((z(3.0) - 0.5).abs() < 1e-3);
    }

    #[test]
    fn ik_can_aim_the_prop_and_the_curve_reports_its_ends() {
        let mut s = session();
        s.execute_rpc("attach_prop", &json!({ "bone": "hand_r", "builtin": "staff" })).unwrap();
        let r = s
            .execute_rpc(
                "solve_ik",
                &json!({ "end_bone": "hand_r", "target_world": [-0.35, 1.2, 0.3], "aim_prop_dir": [0.0, 0.0, 2.0], "time": 0.0 }),
            )
            .unwrap();
        assert!(r["miss_distance"].as_f64().unwrap() < 0.01, "{r}");
        let c = s.execute_rpc("sample_bone_curve", &json!({ "bone": "hand_r", "end_time": 0.0 })).unwrap();
        let p = |k: &str| {
            let a = &c["prop"][k][0];
            Vec3::new(a[0].as_f64().unwrap() as f32, a[1].as_f64().unwrap() as f32, a[2].as_f64().unwrap() as f32)
        };
        let dir = (p("tip") - p("butt")).normalize();
        assert!(dir.dot(Vec3::Z) > 0.999, "{dir}");
        // Not attached to this bone, so there is nothing to aim.
        assert!(s
            .execute_rpc("solve_ik", &json!({ "end_bone": "hand_l", "target_world": [0.3, 1.2, 0.3], "aim_prop_dir": [0, 0, 1] }))
            .is_err());
    }

    #[test]
    fn a_limb_can_be_put_at_a_world_position_and_rotation() {
        let mut s = session();
        s.execute_rpc("set_bone_pose", &json!({ "bone": "pelvis", "time": 0.0, "rotate_by_deg": [0.0, -50.0, 0.0], "space": "world", "move_by_world": [0.0, -0.1, 0.0] }))
            .unwrap();
        let y = s.execute_rpc("get_bone_pose", &json!({ "bone": "pelvis" })).unwrap()["world_position"][1].as_f64().unwrap();
        assert!((y - 0.85).abs() < 1e-4, "{y}");
        let want = Quat::from_rotation_y(0.3);
        let mut args = json!({ "end_bone": "foot_l", "target_world": [0.12, 0.1, 0.05], "world_rotation_quat": want.to_array(), "time": 0.0 });
        let constrained = s.execute_rpc("solve_ik", &args).unwrap();
        assert!(constrained["clamped"].as_array().unwrap().contains(&json!("foot_l")));
        assert!(s.execute_rpc("check_body_limits", &json!({})).unwrap()["counts"]["range"].is_null());
        s.undo().unwrap();
        // Exact world orientation is opt-in when it exceeds the ankle range.
        args["apply_limits"] = json!(false);
        s.execute_rpc("solve_ik", &args).unwrap();
        let p = s.execute_rpc("get_bone_pose", &json!({ "bone": "foot_l" })).unwrap();
        let q = &p["world_rotation_quat"];
        let got = Quat::from_xyzw(
            q[0].as_f64().unwrap() as f32,
            q[1].as_f64().unwrap() as f32,
            q[2].as_f64().unwrap() as f32,
            q[3].as_f64().unwrap() as f32,
        );
        assert!(got.angle_between(want).to_degrees() < 0.2, "{got}");
        assert!((p["world_position"][0].as_f64().unwrap() - 0.12).abs() < 0.01);
    }

    fn steady(s: &mut AnimSession) {
        s.stacks[0].base.tracks.clear();
        s.sync_working_pose();
        s.execute_rpc("attach_prop", &json!({ "bone": "hand_r", "builtin": "staff" })).unwrap();
    }

    #[test]
    fn a_swing_can_keep_its_radius_and_compare_the_same_beat_without_editing() {
        let mut s = session();
        steady(&mut s);
        let mut p = json!({"base_clip":0,"plan":{
            "name":"direct", "duration":1.0, "fps":30, "life":0, "heft":0, "overlap":0,
            "hand":[[0,"start"],[0.3,0.44,0,0.1],[0.7,-0.20,0,0.4],[1,"start"]]
        }});
        s.execute_rpc("compose_motion", &p).unwrap();
        p["plan"]["name"] = json!("swing");
        p["plan"]["hand_arc"] = json!(true);
        p["plan"]["fps"] = json!(60);
        s.execute_rpc("compose_motion", &p).unwrap();
        let (before, rev) = (s.stacks.clone(), s.history.revision());
        let r = s.execute_rpc("review_motion", &json!({
            "bone":"hand_r","relative_to":"spine_03","start_time":0.3,"end_time":0.7,"compare_clip":1
        })).unwrap();
        assert_eq!(r["samples"], 25);
        assert_eq!(r["reference"]["clip_fps"], 30.0);
        assert_eq!(r["current"]["clip_fps"], 60.0);
        assert!(r["reference"]["limb"]["reach_dip"].as_f64().unwrap() > 0.15, "{r}");
        assert!(r["current"]["limb"]["reach_dip"].as_f64().unwrap() < 0.01, "{r}");
        assert!(r["delta"]["angle_at_peak_deg"].as_f64().unwrap() > 20., "{r}");
        assert!(r["reference"]["notes"][0].as_str().unwrap().contains("hand_arc"));
        assert!(r["capture_times"].as_array().unwrap().contains(&r["current"]["peak_s"]));
        for take in ["current", "reference"] {
            let prop = &r[take]["props"][0];
            for key in ["tip_peak_s", "butt_peak_s"] {
                assert!(prop[key].is_number() && r["capture_times"].as_array().unwrap().contains(&prop[key]));
            }
            let lag = prop["tip_peak_s"].as_f64().unwrap() - r[take]["peak_s"].as_f64().unwrap();
            assert!((lag - prop["tip_minus_peak_s"].as_f64().unwrap()).abs() < 0.00016);
        }
        assert_eq!(s.stacks, before);
        assert_eq!(s.active_stack, Some(2));
        assert_eq!(s.history.revision(), rev);
        p["plan"]["aim"] = json!("front");
        assert!(s.execute_rpc("compose_motion", &p).unwrap_err().contains("hand_arc"));
        assert_eq!(s.stacks, before);
        assert_eq!(s.history.revision(), rev);
    }

    #[test]
    fn generated_takes_restore_the_selected_clip_and_prior_edits_in_order() {
        let mut s = session();
        let first = s.stacks.clone();
        s.execute_rpc("set_bone_pose", &json!({"bone":"head","time":0.6,"rotate_by_deg":[0,10,0]})).unwrap();
        let edited = s.stacks.clone();
        assert_ne!(edited, first);
        s.execute_rpc("new_clip", &json!({"name":"standing","duration":1})).unwrap();
        assert_eq!(s.stacks[0].fps(), 30.0);
        assert_eq!(s.stacks[1].fps(), 60.0);
        s.execute_rpc("make_gait", &json!({"base_clip":0,"plan":{"name":"walk"}})).unwrap();
        assert_eq!(s.stacks[2].fps(), 60.0);
        let walk = s.stacks.clone();
        s.execute_rpc("compose_motion", &json!({"base_clip":1,"plan":{"name":"walk","duration":1.5}})).unwrap();
        assert_eq!(s.stacks.len(), 3);
        let replaced = s.stacks.clone();
        assert_ne!(replaced, walk);
        assert_eq!(s.undo().as_deref(), Some("MCP compose_motion"));
        assert_eq!(s.stacks, walk);
        assert_eq!(s.redo().as_deref(), Some("MCP compose_motion"));
        assert_eq!(s.stacks, replaced);
        s.undo().unwrap();
        assert_eq!(s.undo().as_deref(), Some("MCP make_gait"));
        assert_eq!(s.active_stack, Some(1));
        assert_eq!(s.undo().as_deref(), Some("MCP new_clip"));
        assert_eq!(s.stacks, edited);
        assert_eq!(s.active_stack, Some(0));
        s.undo().unwrap();
        assert_eq!(s.stacks, first);
        for _ in 0..4 {
            s.redo().unwrap();
        }
        assert_eq!(s.stacks, replaced);
    }

    #[test]
    fn review_distinguishes_body_translation_from_a_gesture_at_the_same_speed() {
        let mut s = session();
        s.play_time = 0.6;
        s.sync_working_pose();
        let pose = s.working_pose.clone();
        let r = s.execute_rpc("review_motion", &json!({
            "bone":"hand_r","relative_to":2,"start_time":0.2,"end_time":1.25,"fps":20
        })).unwrap();
        let q = &r["current"];
        assert_eq!(r["relative_to"], "pelvis");
        assert_eq!(r["samples"], 22);
        assert!((q["path_m"].as_f64().unwrap() - 0.525).abs() < 1e-4);
        assert!(q["relative_path_m"].as_f64().unwrap() < 1e-4);
        assert_eq!(q["foot_motion"].as_array().unwrap().len(), 2);
        for f in q["foot_motion"].as_array().unwrap() {
            assert!((f["net_xz_m"].as_f64().unwrap() - 0.525).abs() < 1e-4);
            assert_eq!(f["last_fast_s"], 1.25);
        }
        assert_eq!(s.play_time, 0.6);
        assert_eq!(s.working_pose, pose);
    }

    #[test]
    fn refining_a_take_respects_the_base_corrections_and_both_arc_settings() {
        let mut s = session();
        steady(&mut s);
        let mut tf = s.model.as_ref().unwrap().skeleton.bones[2].rest_local;
        tf.translation.y -= 0.05;
        s.stacks[0].base.set_bone_key(2, 0., tf, 1e-4);
        s.execute_rpc("set_auto_fix", &json!({"enabled":true})).unwrap();
        assert!(s.stacks[0].auto_fix_layer_index().is_some());
        s.stacks[0].auto_fix.expert_enabled = false;
        let original = s.stacks.clone();
        let input = json!({"base_clip":0, "seconds":0.5, "seed":17, "plan":{
            "name":"sweep","duration":1.2, "hand_arc":true, "offhand_arc":true,
            "hand":[[0,"start"],[0.35,0.4,0,0.1],[0.75,-0.1,0,0.37],[1.2,"end"]],
            "offhand":[[0,"start"],[0.4,-0.28,0,0.28],[0.8,-0.15,-0.2,0.3],[1.2,"end"]]
        }});
        s.execute_rpc_in_mode("compose_motion", &input, true).unwrap();
        assert_eq!(s.stacks[0], original[0]);
        let generated = s.stacks.clone();
        let saved_props = s.props.clone();
        let result = s.execute_rpc_in_mode("refine_motion", &input, true).unwrap();
        assert_eq!(result["plan"]["hand_arc"], true);
        assert_eq!(result["plan"]["offhand_arc"], true);
        assert_eq!(s.stacks.len(), 2);
        let edited = s.stacks.clone();
        assert_eq!(s.undo().as_deref(), Some("MCP refine_motion"));
        assert_eq!(s.stacks, generated);
        s.undo().unwrap();
        assert_eq!(s.stacks, original);
        s.redo().unwrap();
        s.redo().unwrap();
        assert_eq!(s.stacks, edited);
        assert_eq!(s.props, saved_props);
    }

    #[test]
    fn motion_review_covers_all_paws_and_uses_visible_keyed_prop_offsets() {
        let mut s = session();
        let skel = crate::limbs::tests::rig(crate::limbs::tests::HOUND);
        let head = skel.find_bone_by_name("head").unwrap();
        s.model.as_mut().unwrap().skeleton = skel;
        s.stacks[0] = LayerStack::from_base(Clip::new_empty("rest", 1., 30.));
        let mut prop = crate::create_builtin_weapon_prop(BuiltinPropKind::Sword, head);
        for time in [0., 1.] {
            let mut offset = Transform::IDENTITY;
            offset.translation.x = time as f32;
            prop.set_local(None, offset, Some((0, time)));
        }
        s.props.push(SavedProp::from(&prop));
        prop.visible = false;
        s.props.push(SavedProp::from(&prop));
        prop.visible = true;
        prop.tracks.clear();
        s.props.push(SavedProp::from(&prop));
        let r = s.execute_rpc("review_motion", &json!({"bone":"tail_02","end_time":0.51})).unwrap();
        let take = &r["current"];
        assert_eq!(take["feet"], 4);
        assert_eq!(r["samples"], 17);
        assert_eq!(r["capture_times"].as_array().unwrap().last(), Some(&json!(0.51)));
        assert!(take["limb"].is_null());
        assert!(take["peak_s"].is_null());
        assert_eq!(take["longest_pause"]["seconds"], 0.51);
        assert_eq!(take["props"].as_array().unwrap().len(), 2);
        assert!((take["props"][0]["tip_path_m"].as_f64().unwrap() - 0.51).abs() < 1e-4);
        assert_eq!(take["props"][1]["index"], 2);
        assert_eq!(take["props"][1]["tip_path_m"], 0.0);
    }

    #[test]
    fn motion_review_rejects_invalid_windows_instead_of_comparing_different_times() {
        let mut s = session();
        s.stacks.push(LayerStack::from_base(Clip::new_empty("short", 0.5, 60.)));
        let rev = s.history.revision();
        for bad in [
            json!({}), json!({"bone":"missing"}), json!({"bone":"head","start_time":0.6,"end_time":0.5}),
            json!({"bone":"head","end_time":2.1}), json!({"bone":"head","start_time":-0.1}),
            json!({"bone":"head","compare_clip":1}), json!({"bone":"head","compare_clip":22}),
            json!({"bone":"head","fps":"60"}), json!({"bone":"head","fps":0}),
        ] {
            assert!(s.execute_rpc("review_motion", &bad).is_err(), "{bad}");
        }
        assert_eq!(s.history.revision(), rev);
        assert_eq!(s.active_stack, Some(0));
    }

    #[test]
    fn an_empty_plan_stands_in_the_start_pose() {
        let mut s = session();
        steady(&mut s);
        let want = s.working_pose.clone();
        let skel = s.model.as_ref().unwrap().skeleton.clone();
        s.execute_rpc("compose_motion", &json!({ "plan": { "name": "still", "duration": 1.0, "life": 0.0 } }))
            .unwrap();
        let a = skel.compute_world_matrices(&want);
        for t in [0.0, 0.5, 1.0] {
            let b = skel.compute_world_matrices(&s.current_stack().unwrap().evaluate(&skel, t));
            for (i, (x, y)) in a.iter().zip(&b).enumerate() {
                assert!((x.w_axis - y.w_axis).length() < 0.004, "{} at {t}", skel.bones[i].name);
            }
        }
    }

    #[test]
    fn compose_respects_split_neck_spine_and_free_overrides() {
        for free in [false, true] {
            let mut s = session();
            steady(&mut s);
            for b in ["neck_01", "head", "spine_01"] {
                let args = if free { json!({"bone":b,"mode":"free"}) }
                    else { json!({"bone":b,"twist_deg":10,"reverse_twist_deg":10}) };
                s.execute_rpc("set_joint_limit", &args).unwrap();
            }
            s.execute_rpc("compose_motion", &json!({"plan":{
                "duration":1., "fps":30, "body_limits":true,
                "look":[[0,0,0],[0.5,-110,0],[1,0,0]],
                "chest":[[0,0,0,0],[0.5,85,0,0],[1,0,0,0]]
            }})).unwrap();
            let check = s.execute_rpc("check_body_limits", &json!({})).unwrap();
            for b in ["neck_01", "head", "spine_01"] {
                let peak = check["peaks"][b]["twist"].as_array().unwrap().iter()
                    .map(|v| v.as_f64().unwrap()).fold(0., f64::max);
                assert_eq!(peak > 10., free, "{b}: {peak}");
            }
        }
    }

    #[test]
    fn composed_steps_land_where_planned_and_do_not_slide() {
        let mut s = session();
        steady(&mut s);
        let plan = json!({
            "name": "step", "duration": 2.0,
            "steps": [
                { "foot": "left", "lift": 0.3, "plant": 0.6, "to": [0.0, 0.4] },
                { "foot": "left", "lift": 1.2, "plant": 1.5, "to": [0.0, 0.0] }
            ],
            "weight": [[0.0, "start"], [0.2, 0.9], [0.7, 0.4], [1.1, 0.9], [2.0, "start"]],
            "chest": [[0.0, 0, 0, 0], [0.5, -40, 5, 0], [0.8, 60, 25, 0], [2.0, 0, 0, 0]]
        });
        s.execute_rpc("compose_motion", &json!({ "plan": plan })).unwrap();
        let skel = s.model.as_ref().unwrap().skeleton.clone();
        let at = |t: f64, b: &str| {
            let w = skel.compute_world_matrices(&s.current_stack().unwrap().evaluate(&skel, t));
            w[skel.find_bone_by_name(b).unwrap()].w_axis.truncate()
        };
        let (a, b, c) = (at(0.0, "ball_l"), at(0.8, "ball_l"), at(1.1, "ball_l"));
        assert!((b.z - a.z - 0.4).abs() < 0.02, "{a} {b}");
        assert!((b - c).length() < 0.01, "slides: {b} {c}");
        assert!(at(0.45, "ball_l").y > a.y + 0.06, "foot is lifted");
        assert!((at(0.0, "ball_r") - at(0.8, "ball_r")).length() < 0.02, "the other foot stays");
        // Turning right carries the left shoulder (world +X) forward.
        assert!(at(0.8, "upperarm_l").z > at(0.8, "upperarm_r").z + 0.1);
        assert!((at(2.0, "head") - at(0.0, "head")).length() < 0.01, "ends where it began");
    }

    #[test]
    fn rear_toe_keeps_contact_through_lift_off_and_a_long_finish() {
        for fps in [30, 60] {
            let mut s = session();
            steady(&mut s);
            let plan = json!({
                "duration": 1.8, "fps": fps, "life": 0, "overlap": 0, "body_limits": true,
                "steps": [
                    {"foot":"right","lift":0.3,"plant":0.7,"to":[0,0.68]},
                    {"foot":"left","lift":1.0,"plant":1.3,"to":[0,0.2]}
                ],
                "weight": [[0,"start"],[0.4,0.3],[0.85,0.9],[1.8,0.9]],
                "pelvis": [[0,"start"],[0.82,0,-0.05,0.08],[1.8,0,-0.05,0.08]]
            });
            s.execute_rpc("compose_motion", &json!({"plan":plan})).unwrap();
            let skel = &s.model.as_ref().unwrap().skeleton;
            let toe = |t: f64| {
                let pose = s.current_stack().unwrap().evaluate(skel, t);
                skel.compute_world_matrices(&pose)[skel.find_bone_by_name("ball_l").unwrap()].w_axis.truncate()
            };
            let start = toe(0.0);
            assert!(toe(1.0).distance(start) < 0.003, "{fps} fps lift: {:?}", toe(1.0));
            assert!(toe(1.15).y > start.y + 0.035);
            let landed = start + Vec3::Z * 0.2;
            for frame in 0..=fps / 5 {
                let p = toe(1.8 - frame as f64 / fps as f64);
                assert!(p.distance(landed) < 0.003, "{fps} fps finish: {p:?}");
            }
        }
    }

    #[test]
    fn a_pose_reads_back_in_the_numbers_of_the_plan_that_made_it() {
        let mut s = session();
        steady(&mut s);
        // Held from 0.6 to 1.2, so what the engine adds in passing has died away by 1.0.
        let plan = json!({
            "name": "held", "duration": 2.0, "life": 0.0, "overlap": 0.0, "heft": 0.0,
            "hips": [[0.0, 0, 0, 0], [0.6, 20, 0, 0], [1.2, 20, 0, 0], [2.0, 0, 0, 0]],
            "chest": [[0.0, 0, 0, 0], [0.6, 50, 12, 0], [1.2, 50, 12, 0], [2.0, 0, 0, 0]],
            "look": [[0.0, 0, 0], [0.6, 70, 0], [1.2, 70, 0], [2.0, 0, 0]],
            "steps": [{ "foot": "right", "lift": 0.15, "plant": 0.45, "to": [0.1, 0.2], "turn": 20 }]
        });
        let made = s.execute_rpc("compose_motion", &json!({ "plan": plan })).unwrap();
        let r = s.execute_rpc("read_pose_as_plan", &json!({ "time": 1.0 })).unwrap();
        let near = |name: &str, want: &[f64], by: f64| {
            let got: Vec<f64> = r["pose"][name].as_array().map_or_else(|| vec![r["pose"][name].as_f64().unwrap()], |a| a.iter().map(|x| x.as_f64().unwrap()).collect());
            assert!(got.iter().zip(want).all(|(g, w)| (g - w).abs() <= by), "{name}: {got:?} {want:?}");
        };
        near("hips", &[20.0, 0.0, 0.0], 2.0);
        near("chest", &[50.0, 12.0, 0.0], 2.0);
        near("look", &[70.0, 0.0], 4.0);
        near("right_foot_to", &[0.1, 0.2], 0.02);
        near("right_foot_turn", &[20.0], 2.0);
        near("left_foot_to", &[0.0, 0.0], 0.02);
        // The hand was not planned, so it rides on the chest where it was at the start.
        let start = &made["report"]["start_pose"]["hand"];
        near("hand", &[start[0].as_f64().unwrap(), start[1].as_f64().unwrap(), start[2].as_f64().unwrap()], 0.05);
        // Against itself there is nothing to add, and the pose on screen is read when no time is given.
        let same = s.execute_rpc("read_pose_as_plan", &json!({ "time": 1.0, "compare_clip": made["clip_index"] })).unwrap();
        assert!(same["delta"]["chest"].as_array().unwrap().iter().all(|x| x.as_f64().unwrap().abs() < 0.01), "{same}");
        s.execute_rpc("set_time", &json!({ "time": 1.0 })).unwrap();
        assert_eq!(s.execute_rpc("read_pose_as_plan", &json!({})).unwrap()["pose"], r["pose"]);
    }

    #[test]
    fn rear_slash_rechecks_existing_clip_after_weapon_change() {
        let example = include_str!("../../../docs/공격동작_제작_가이드.md")
            .split("```json").find(|s| s.contains("\"slash_back\"")).unwrap();
        let mut request: Value = serde_json::from_str(example.split("```").next().unwrap()).unwrap();
        for fps in [30, 60] {
            let mut s = session();
            s.stacks[0].base.tracks.clear();
            s.sync_working_pose();
            s.execute_rpc("attach_prop", &json!({"bone":"hand_r","builtin":"sword"})).unwrap();
            request["plan"]["fps"] = json!(fps);
            let result = s.execute_rpc("compose_motion",&request).unwrap();
            assert!(result.get("slash_validation").is_none());
            s.execute_rpc("lock_slash",&json!({"target":request["plan"]["target"]})).unwrap();
            let v=s.execute_rpc("finalize_slash",&json!({})).unwrap();
            let c=&v["contact"];
            assert!(c["any"].is_boolean(),"{v}");
            eprintln!("slash_back {fps}fps status={} speed={} edge={} blockers={} codes={:?}",v["status"],v["speed_mps"],c["edge_error_deg"],v["blocking_count"],
                v["issues"].as_array().unwrap().iter().filter(|i|i["blocking"]==true).map(|i|&i["code"]).collect::<Vec<_>>());
            s.props[0].visible=false;
            let changed=s.execute_rpc("finalize_slash",&json!({})).unwrap();
            assert_eq!(changed["status"],"unverified");
            assert!(changed["speed_mps"].is_null());
        }
    }

    #[test]
    fn front_slash_guide_plan_runs_at_both_frame_rates() {
        let guide = include_str!("../../../docs/공격동작_제작_가이드.md");
        let example = guide.split("```json").find(|s| s.contains("\"slash_front\"")).unwrap();
        let mut request: Value = serde_json::from_str(example.split("```").next().unwrap()).unwrap();
        for fps in [30, 60] {
            let mut s = session();
            s.stacks[0].base.tracks.clear();
            s.sync_working_pose();
            s.execute_rpc("attach_prop", &json!({ "bone": "hand_r", "builtin": "sword" })).unwrap();
            request["plan"]["fps"] = json!(fps);
            let lock = json!({"target":request["plan"]["target"],"min_speed_mps":10.0});
            assert_eq!(s.execute_rpc("finalize_slash",&json!({})).unwrap()["status"],"unverified");
            s.execute_rpc("lock_slash",&lock).unwrap();
            let result = s.execute_rpc("compose_motion", &request).unwrap();
            assert!(s.execute_rpc("lock_slash", &lock).is_err());
            assert!(s.execute_rpc("finalize_slash",&json!({"min_speed_mps":0.1})).is_err());
            let reviewed = s.execute_rpc("validate_slash",&json!({})).unwrap();
            let verdict = s.execute_rpc("finalize_slash",&json!({})).unwrap();
            let c = &verdict["contact"];
            eprintln!("slash_front {fps}fps status={} speed={} edge={} blockers={}", verdict["status"],verdict["speed_mps"],c["edge_error_deg"],verdict["blocking_count"]);
            assert_eq!(result["slash_validation"].as_object().unwrap().len(), 2);
            assert_eq!(result["slash_validation"]["blocking_count"],verdict["blocking_count"]);
            assert_eq!(verdict["status"],"blocked");
            assert!(verdict["issues"].as_array().unwrap().iter().any(|i|i["code"]=="first_speed_m_s" && i["blocking"]==true));
            assert_eq!(verdict["issues"],reviewed["issues"]);
            assert!(verdict["contact"]["any"].is_boolean());
            assert_eq!(verdict["min_speed_mps"],10.0);
            assert_eq!(verdict["status"]=="finalized",verdict["blocking_count"]==0);
            let saved=serde_json::to_string(s.current_stack().unwrap()).unwrap();
            let restored: LayerStack=serde_json::from_str(&saved).unwrap();
            assert_eq!(restored.slash_intent,s.current_stack().unwrap().slash_intent);
            let strike = &result["report"]["strike"];
            assert!(strike["contact_when_planned"].is_boolean(), "{strike}");
            assert!(strike["contact"]["any"].is_boolean());
            assert!(strike["contact"]["samples"].as_u64().unwrap() > 0);
            if strike["contact"]["fast"] == true {
                assert_eq!(strike["contact"]["any"], true);
            }
            if strike["contact_when_planned"] == true {
                assert_eq!(strike["gap_when_planned"].as_f64(), Some(0.0));
            }
            let timing = &result["intent"]["timing"];
            let planned = &timing["plan_check"];
            assert_eq!(planned["windup_apex_s"], 0.5, "{timing}");
            assert_eq!(planned["hand_launch_s"], 0.65);
            assert_eq!(planned["notes"], json!([]));
            assert_eq!(timing["launch_sync"]["foot"], "right");
            assert_eq!(timing["launch_sync"]["verdict"], "좋음", "{timing}");
            for key in ["windup_stop_plant", "strike_plant", "follow_stop_plant"] {
                assert_eq!(timing["plant_sync"][key]["verdict"], "좋음", "{fps} {timing}");
            }
            assert_eq!(timing["kinetic_chain"]["ordered"], true, "{timing}");
            assert!(result["report"]["edge_off_deg"].as_f64().unwrap() <= 30.0);
            let roll = &result["report"]["wrist_roll"];
            let dynamics = s.execute_rpc("analyze_dynamics", &json!({})).unwrap();
            assert!(roll["peak_abs_deg"].is_number() && roll["span_deg"].is_number());
            for w in dynamics["wrist_roll_warnings"].as_array().unwrap().iter().filter(|w| w["bone"] == "hand_r") {
                let key = match w["kind"].as_str() {
                    Some("excessive_roll") => "peak_abs_deg",
                    Some("large_roll_span") => "span_deg",
                    _ => continue,
                };
                assert!((roll[key].as_f64().unwrap() - w["deg"].as_f64().unwrap().abs()).abs() < 0.02, "{roll} {w}");
            }
            for key in ["edge_off_deg", "cut_edge_used"] {
                assert_eq!(result["report"][key], result["intent"]["numbers"][key], "{fps} {key}");
            }
        }
    }

    #[test]
    fn compose_compares_authored_steps_to_hand_keys_separately_from_warnings() {
        let mut s = session();
        steady(&mut s);
        let mut plan = json!({
            "name": "timing", "duration": 1.6, "life": 0.0,
            "target": {"distance": 1.5, "angle": 0, "height": [0.5, 1.5]}, "strike": {"time": 0.9},
            "steps": [{"foot": "left", "lift": 0.2, "plant": 0.5, "to": [0.0, -0.1]},
                      {"foot": "right", "lift": 0.6, "plant": 0.9, "to": [0.0, 0.3]}],
            "hand": [[0, 0, 0, 0.2], [0.5, 0.2, 0.1, -0.2], [0.6, 0.2, 0.1, -0.2], [0.9, 0, 0, 0.55], [1.3, 0, 0, 0.3]],
            "chest": [[0, 0, 0, 0], [0.6, 50, 0, 0], [0.9, -30, 10, 0], [1.2, -45, 0, 0]]
        });
        let mut run = |p: &Value| s.execute_rpc("compose_motion", &json!({"base_clip": 0, "plan": p})).unwrap();
        let good = run(&plan);
        let timing = &good["intent"]["timing"];
        let check = &timing["plan_check"];
        assert_eq!(check["windup_apex_s"], 0.5, "{good}");
        assert_eq!(check["hand_launch_s"], 0.6);
        assert_eq!(check["notes"], json!([]));
        assert!(timing["support_balance"]["stance_width_m"].is_number());
        assert!(timing["kinetic_chain"]["weapon_peak_s"].is_number());
        assert_eq!(timing["launch_sync"]["foot"], "right", "{timing}");
        plan["steps"][0]["plant"] = json!(0.38);
        plan["steps"][1]["lift"] = json!(0.49);
        plan["steps"][1]["plant"] = json!(1.05);
        let late = run(&plan);
        let notes = &late["intent"]["timing"]["plan_check"]["notes"];
        assert_eq!(notes.as_array().unwrap().len(), 3, "{notes}");
        assert!(!late["report"]["warnings"].to_string().contains("ms 차이"));
    }

    #[test]
    fn an_enemy_behind_is_struck_blind_until_the_head_is_sent_there_first() {
        // A quarter turn to the left to wind up, then round to the right: the staff sweeps the back.
        let plan = |look: Value| {
            let mut p = json!({
                "name": "back", "duration": 2.0, "life": 0.0,
                "target": { "distance": 1.2, "angle": 180, "height": [0.4, 1.6] }, "strike": 1.0,
                "hips": [[0.0, 0, 0, 0], [0.7, -30, 0, 0], [0.9, 60, 0, 0], [1.1, 150, 0, 0], [2.0, 180, 0, 0]],
                "chest": [[0.0, 0, 0, 0], [0.7, -70, 0, 0], [0.9, 60, 0, 0], [1.1, 170, 0, 0], [2.0, 180, 0, 0]]
            });
            if !look.is_null() {
                p["look"] = look;
            }
            p
        };
        let run = |look: Value| {
            let mut s = session();
            steady(&mut s);
            let r = s.execute_rpc("compose_motion", &json!({ "plan": plan(look) })).unwrap();
            (r, s)
        };
        let gaze = |r: &Value| r["intent"]["checks"].as_array().unwrap().iter().find(|c| c["about"] == "시선").unwrap().clone();
        let (blind, _) = run(Value::Null);
        assert_eq!(gaze(&blind)["verdict"], "없음", "{}", blind["intent"]);
        assert!(blind["report"]["strike"]["time"].is_number() && blind["report"]["strike"]["planned"] == 1.0, "{}", blind["report"]);

        // The same swing with the head sent to the enemy over the near shoulder, then round with the body.
        let (seen, mut s) = run(json!([[0.0, 0, 0], [0.45, "target"], [0.7, "target"], [0.95, "target"], [1.3, "target"], [2.0, 180, 0]]));
        assert_ne!(gaze(&seen)["verdict"], "없음", "{}", seen["intent"]);
        let off = |r: &Value| r["intent"]["numbers"]["head_off_target_at_hit"].as_f64().unwrap();
        assert!(off(&seen) + 40.0 < off(&blind), "{} {}", off(&seen), off(&blind));

        // The beats go on the timeline as markers, and a second run moves them instead of doubling them.
        let beats = seen["intent"]["beats"].clone();
        s.execute_rpc("add_marker", &json!({ "markers": beats })).unwrap();
        s.execute_rpc("add_marker", &json!({ "markers": beats })).unwrap();
        s.execute_rpc("add_marker", &json!({ "time": 0.8, "name": "손목 이상함" })).unwrap();
        let listed = s.execute_rpc("list_markers", &json!({})).unwrap();
        let names: Vec<&str> = listed["markers"].as_array().unwrap().iter().map(|m| m["name"].as_str().unwrap()).collect();
        assert_eq!(names.len(), beats.as_array().unwrap().len() + 1, "{names:?}");
        assert!(names.contains(&"손목 이상함") && names.contains(&"타격(맞는 순간)"));

        // Without an enemy in the plan there is nothing for a look to be keyed at.
        let mut s = session();
        steady(&mut s);
        let err = s.execute_rpc("compose_motion", &json!({ "plan": { "duration": 1.0, "look": [[0.5, "target"]] } })).unwrap_err();
        assert!(err.contains("target"), "{err}");
        // A search given no hits takes the plan's own.
        let hit = crate::refine::hit_from_plan(&plan(Value::Null)).unwrap().unwrap();
        assert!((hit.from - 0.9).abs() < 1e-6 && (hit.until - 1.1).abs() < 1e-6 && hit.angles == [180.0] && hit.distances == [1.2]);
        assert!(crate::refine::hit_from_plan(&json!({ "duration": 1.0 })).unwrap().is_none());
    }

    #[test]
    fn a_plan_held_to_body_limits_turns_the_hips_with_the_chest() {
        // The chest wound 130 degrees on hips that stay, and the body thrown forward and back in a blink.
        let plan = |on: bool| {
            json!({
                "name": "wind", "duration": 2.0, "life": 0.0, "body_limits": on,
                "chest": [[0.0, 0, 0, 0], [0.8, 130, 0, 0], [1.2, 130, 0, 0], [2.0, 0, 0, 0]],
                "pelvis": [[0.0, 0, 0, 0], [0.85, 0, 0, 0], [1.0, 0, 0, 0.7], [1.15, 0, 0, 0], [2.0, 0, 0, 0]]
            })
        };
        let run = |on: bool| {
            let mut s = session();
            steady(&mut s);
            let r = s.execute_rpc("compose_motion", &json!({ "plan": plan(on) })).unwrap();
            let check = s.execute_rpc("check_body_limits", &json!({})).unwrap();
            let skel = s.model.as_ref().unwrap().skeleton.clone();
            let w = skel.compute_world_matrices(&s.current_stack().unwrap().evaluate(&skel, 1.0));
            let at = |b: &str| w[skel.find_bone_by_name(b).unwrap()].w_axis.truncate();
            (r, check, at("upperarm_l") - at("upperarm_r"), at("ball_l"))
        };
        let waist = |check: &Value| check["findings"].as_array().unwrap().iter().any(|f| f["kind"] == "range" && f["joint"] == "허리");
        let (free, free_check, free_chest, free_foot) = run(false);
        let (held, held_check, held_chest, held_foot) = run(true);
        assert!(free["report"]["body"].is_null() && waist(&free_check), "{free_check}");
        assert!(!waist(&held_check), "{held_check}");
        // Only the jump is taken out: what is left is still several times what a person pushes off with.
        let drive = |check: &Value| check["body_drive_g"].as_f64().unwrap();
        assert!(drive(&free_check) > 1.3 * drive(&held_check) && drive(&held_check) > 2.0, "{} {}", drive(&free_check), drive(&held_check));
        assert_eq!(held["report"]["body"]["sideways_drive_g"], held_check["body_drive_g"]);
        // The chest still faces where the plan sent it, and the feet stay where they stood.
        assert!(free_chest.angle_between(held_chest).to_degrees() < 5.0, "{free_chest} {held_chest}");
        assert!((free_foot - held_foot).length() < 0.02, "{free_foot} {held_foot}");
        let mut s = session();
        steady(&mut s);
        assert!(s.execute_rpc("compose_motion", &json!({ "plan": { "duration": 1.0, "body_limits": { "spin": {} } } })).is_err());
    }

    /// Where the staff points at `t`, in the world.
    fn shaft(s: &mut AnimSession, t: f64) -> Vec3 {
        let c = s.execute_rpc("sample_bone_curve", &json!({ "bone": "hand_r", "start_time": t, "end_time": t })).unwrap();
        let p = |k: &str| Vec3::from_array(std::array::from_fn(|i| c["prop"][k][0][i].as_f64().unwrap() as f32));
        (p("tip") - p("butt")).normalize()
    }

    #[test]
    fn a_rear_attack_ends_facing_the_rear_and_a_heavy_weapon_drags() {
        let mut s = session();
        steady(&mut s);
        let swing = |heft: f32| {
            json!({
                "name": "rear", "duration": 2.0, "life": 0.0, "overlap": 0.0, "heft": heft, "root_motion": true,
                "end": { "turn": 180, "move": [0.0, 0.0] },
                "steps": [
                    { "foot": "left", "lift": 0.3, "plant": 0.7, "to": "end" },
                    { "foot": "right", "lift": 0.8, "plant": 1.2, "to": "end" }
                ],
                "hips": [[0.0, "start"], [0.4, 0, 0, 0], [1.0, 180, 0, 0], [2.0, "end"]],
                "chest": [[0.0, "start"], [0.4, 0, 0, 0], [0.9, 180, 0, 0], [2.0, "end"]],
                "hand": [[0.0, "start"], [0.4, 0.4, -0.1, 0.2], [0.9, 0.4, -0.1, 0.2], [2.0, "end"]],
                "weapon": [[0.0, "start"], [0.4, 60, 0], [0.9, 60, 0], [2.0, "end"]]
            })
        };
        s.execute_rpc("compose_motion", &json!({ "plan": swing(0.0) })).unwrap();
        let light = shaft(&mut s, 0.6);
        s.execute_rpc("compose_motion", &json!({ "plan": swing(1.5) })).unwrap();
        let heavy = shaft(&mut s, 0.6);
        // Turning right goes from +Z to -X; seen from above the heavy one is still behind.
        assert!(light.cross(heavy).y > 0.1, "{light} {heavy}");

        let skel = s.model.as_ref().unwrap().skeleton.clone();
        let at = |t: f64, b: &str| {
            let w = skel.compute_world_matrices(&s.current_stack().unwrap().evaluate(&skel, t));
            w[skel.find_bone_by_name(b).unwrap()].w_axis.truncate()
        };
        let side = |t: f64| (at(t, "upperarm_l") - at(t, "upperarm_r")).normalize();
        assert!(side(0.0).dot(side(2.0)) < -0.99, "{} {}", side(0.0), side(2.0));
        // The same stance, turned round: the way to each foot is mirrored through the pelvis.
        for f in ["ball_l", "ball_r"] {
            let (a, b) = (at(0.0, f) - at(0.0, "pelvis"), at(2.0, f) - at(2.0, "pelvis"));
            assert!((a * Vec3::new(-1.0, 1.0, -1.0) - b).length() < 0.02, "{f}: {a} {b}");
        }
    }

    #[test]
    fn aiming_from_the_front_ignores_the_chest() {
        let mut s = session();
        steady(&mut s);
        let plan = |aim: &str, az: f32| {
            json!({
                "name": "aim", "duration": 1.6, "life": 0.0, "heft": 0.0, "aim": aim,
                "chest": [[0.0, "start"], [0.5, 60, 0, 0], [1.1, 60, 0, 0], [1.6, "start"]],
                "hand": [[0.0, "start"], [0.5, 0.3, -0.3, 0.3], [1.1, 0.3, -0.3, 0.3], [1.6, "start"]],
                "weapon": [[0.0, "start"], [0.5, az, 0], [1.1, az, 0], [1.6, "start"]]
            })
        };
        s.execute_rpc("compose_motion", &json!({ "plan": plan("front", 0.0) })).unwrap();
        assert!(shaft(&mut s, 0.9).dot(Vec3::Z) > 0.99, "{}", shaft(&mut s, 0.9));
        s.execute_rpc("compose_motion", &json!({ "plan": plan("chest", 0.0) })).unwrap();
        assert!(shaft(&mut s, 0.9).dot(Vec3::Z) < 0.7, "{}", shaft(&mut s, 0.9));
        assert!(s.execute_rpc("compose_motion", &json!({ "plan": plan("nose", 0.0) })).is_err());
    }

    #[test]
    fn the_wrist_gives_only_so_far_and_the_report_says_so() {
        let mut s = session();
        steady(&mut s);
        let skel = s.model.as_ref().unwrap().skeleton.clone();
        let fore = |s: &AnimSession, t: f64| {
            let w = skel.compute_world_matrices(&s.current_stack().unwrap().evaluate(&skel, t));
            let p = |b: &str| w[skel.find_bone_by_name(b).unwrap()].w_axis.truncate();
            (p("hand_r") - p("lowerarm_r")).normalize()
        };
        let grip = shaft(&mut s, 0.0).angle_between(fore(&s, 0.0));
        let mut warned = false;
        // Three square directions: the fist cannot reach them all.
        for (az, el) in [(0, 0), (90, 0), (0, 90)] {
            let plan = json!({
                "name": "aim", "duration": 1.0, "life": 0.0, "heft": 0.0, "aim": "front",
                "weapon": [[0.0, "start"], [0.5, az, el], [1.0, "start"]]
            });
            let r = s.execute_rpc("compose_motion", &json!({ "plan": plan })).unwrap();
            let off = (shaft(&mut s, 0.5).angle_between(fore(&s, 0.5)) - grip).abs().to_degrees();
            assert!(off < 31.0, "{az} {el}: {off}");
            warned |= r["report"]["warnings"].as_array().unwrap().iter().any(|w| w.as_str().unwrap().contains("버티는"));
        }
        assert!(warned);
    }

    #[test]
    fn a_weapon_passing_through_a_leg_is_reported() {
        let mut s = session();
        steady(&mut s);
        let skel = s.model.as_ref().unwrap().skeleton.clone();
        let world = skel.compute_world_matrices(&s.working_pose);
        let (thigh, calf) = (skel.find_bone_by_name("thigh_l").unwrap(), skel.find_bone_by_name("calf_l").unwrap());
        let (a, b) = (world[thigh].w_axis.truncate(), world[calf].w_axis.truncate());
        let vertices = (0..60)
            .map(|i| {
                let turn = i as f32 * 0.9;
                let at = a.lerp(b, i as f32 / 59.0) + Vec3::new(turn.cos(), 0.0, turn.sin()) * 0.09;
                let bind = (skel.bones[thigh].inverse_bind.inverse() * world[thigh].inverse()).transform_point3(at);
                crate::mesh::SkinnedVertex {
                    position: bind.to_array(),
                    normal: [0.0; 3],
                    uv: [0.0; 2],
                    joints: [thigh as u32, 0, 0, 0],
                    weights: [1.0, 0.0, 0.0, 0.0],
                }
            })
            .collect();
        s.model.as_mut().unwrap().primitives.push(crate::mesh::MeshPrimitive { name: "leg".into(), vertices, indices: vec![], material_index: None, morph_targets: vec![] });
        let mut warnings = |up: f32, az: f32, el: f32| {
            let plan = json!({
                "name": "cut", "duration": 1.6, "life": 0.0, "heft": 0.0, "aim": "front",
                "hand": [[0.0, "start"], [0.5, 0.25, up, 0.05], [1.1, 0.25, up, 0.05], [1.6, "start"]],
                "weapon": [[0.0, "start"], [0.5, az, el], [1.1, az, el], [1.6, "start"]]
            });
            s.execute_rpc("compose_motion", &json!({ "plan": plan })).unwrap()["report"]["warnings"].to_string()
        };
        assert!(warnings(-0.48, -95.0, -30.0).contains("왼다리"), "{}", warnings(-0.48, -95.0, -30.0));
        assert!(!warnings(-0.48, 0.0, 20.0).contains("왼다리"), "{}", warnings(-0.48, 0.0, 20.0));
    }

    #[test]
    fn refining_lowers_the_cost_and_keeps_the_plan_shape() {
        let mut s = session();
        steady(&mut s);
        let plan = json!({
            "name": "jab", "duration": 1.8,
            "steps": [
                { "foot": "left", "lift": 0.2, "plant": 0.45, "to": [0.0, 0.2] },
                { "foot": "right", "lift": 0.6, "plant": 0.85, "to": [0.0, 0.3] }
            ],
            "chest": [[0.0, 0, 0, 0], [0.55, 45, -4, 0], [0.8, -40, 25, 0], [1.8, 0, 0, 0]],
            "hand": [[0.0, "start"], [0.55, 0.3, -0.2, 0.1], [0.8, 0.0, -0.1, 0.4], [1.8, "start"]],
            "weapon": [[0.0, "start"], [0.55, -45, 0], [0.8, 40, 0], [1.8, "start"]]
        });
        let r = s
            .execute_rpc(
                "refine_motion",
                &json!({ "plan": plan, "seconds": 1.0, "hits": [{ "from": 0.65, "until": 0.85, "distances": [1.2, 1.6] }] }),
            )
            .unwrap();
        assert!(r["cost"].as_f64().unwrap() < r["cost_before"].as_f64().unwrap(), "{r}");
        assert_eq!(r["plan"]["steps"][1]["to"], plan["steps"][1]["to"], "the end stance is fixed");
        assert_eq!(r["plan"]["chest"].as_array().unwrap().len(), 4);
        assert_eq!(r["hit_coverage"].as_array().unwrap().len(), 1);
        // The plan it returns is the clip it made.
        let again = s.execute_rpc("compose_motion", &json!({ "base_clip": 0, "plan": r["plan"] })).unwrap();
        assert_eq!(again["report"]["warnings"], r["report"]["warnings"]);
    }

    #[test]
    fn a_plan_with_a_typo_is_refused() {
        let mut s = session();
        let e = s.execute_rpc("compose_motion", &json!({ "plan": { "duration": 1.0, "hip": [] } })).unwrap_err();
        assert!(e.contains("hip"), "{e}");
        assert!(s
            .execute_rpc("compose_motion", &json!({ "plan": { "duration": 1.0, "hips": [[0.5, 1.0]] } }))
            .is_err());
    }

    #[test]
    fn pin_with_lock_rotation_keeps_the_foot_facing_while_the_body_turns() {
        let mut s = session();
        // Undo the walk so only the turn moves the foot.
        s.stacks[0].base.tracks.clear();
        s.sync_working_pose();
        for (t, yaw) in [(0.0, 0.0), (1.0, 40.0)] {
            s.execute_rpc("set_bone_pose", &json!({ "bone": "pelvis", "time": t, "rotate_by_deg": [0.0, yaw, 0.0], "space": "world" }))
                .unwrap();
        }
        s.execute_rpc(
            "pin_bone_range",
            &json!({ "bone": "foot_l", "start_time": 0.0, "end_time": 1.0, "blend_time": 0.0, "lock_rotation": true }),
        )
        .unwrap();
        let skel = &s.model.as_ref().unwrap().skeleton;
        let at = |t: f64| {
            let w = skel.compute_world_matrices(&s.stacks[0].evaluate(skel, t))[18];
            (w.w_axis.truncate(), w.to_scale_rotation_translation().1)
        };
        let (p0, r0) = at(0.0);
        let (p1, r1) = at(1.0);
        assert!((p0 - p1).length() < 0.01, "{p0} {p1}");
        assert!(r0.angle_between(r1).to_degrees() < 0.5);
    }

    #[test]
    fn builtin_prop_attaches_and_detaches() {
        let mut s = session();
        s.execute_rpc("attach_prop", &json!({ "bone": "hand_r", "builtin": "staff" })).unwrap();
        assert_eq!(s.props[0].socket_bone, 15);
        assert_eq!(s.to_project().unwrap().props[0].socket_bone, 15);
        assert!(s.execute_rpc("attach_prop", &json!({ "bone": "hand_r", "builtin": "axe" })).is_err());
        s.execute_rpc("detach_prop", &json!({})).unwrap();
        assert!(s.props.is_empty());
    }

    #[test]
    fn several_props_hang_together_and_the_right_hand_holds_the_weapon() {
        let mut s = session();
        let left = s.resolve_bone(&json!("hand_l")).unwrap();
        s.execute_rpc("attach_prop", &json!({ "bone": "hand_l", "builtin": "shield" })).unwrap();
        s.execute_rpc("attach_prop", &json!({ "bone": "pelvis", "builtin": "gun" })).unwrap();
        s.execute_rpc("attach_prop", &json!({ "bone": "hand_r", "builtin": "sword" })).unwrap();
        assert_eq!(s.props.iter().map(|p| p.socket_bone).collect::<Vec<_>>(), [left, 2, 15]);
        assert_eq!(s.weapon_ends().unwrap().unwrap().0, 15);

        // Again with another offset: moved, not doubled.
        let r = s
            .execute_rpc("attach_prop", &json!({ "bone": "hand_l", "builtin": "shield", "offset_translation": [0.0, 0.0, 0.1] }))
            .unwrap();
        assert_eq!((r["index"].as_u64(), s.props.len()), (Some(0), 3));
        assert_eq!(s.props[0].local_offset.translation.z, 0.1);
        assert_eq!(s.execute_rpc("get_scene_info", &json!({})).unwrap()["props"][2]["bone"], "hand_r");

        // Each hand aims what it holds itself.
        let aim = json!({ "end_bone": "hand_l", "target_world": [0.3, 1.2, 0.3], "aim_prop_dir": [0.0, 1.0, 0.0] });
        s.execute_rpc("solve_ik", &aim).unwrap();

        assert!(s.execute_rpc("detach_prop", &json!({ "index": 3 })).is_err());
        s.execute_rpc("detach_prop", &json!({ "index": 1 })).unwrap();
        assert_eq!(s.props.iter().map(|p| p.socket_bone).collect::<Vec<_>>(), [left, 15]);
        s.execute_rpc("detach_prop", &json!({})).unwrap();
        assert!(s.props.is_empty());
    }
}
