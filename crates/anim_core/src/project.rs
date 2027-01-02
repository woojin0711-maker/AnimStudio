use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Deserializer, Serialize};

use glam::Vec3;

use crate::bone_edit::{apply_bone_edits, BoneEdit};
use crate::ik::{AnatomicalJointLimit, JointLimit};
use crate::io::LoadError;
use crate::layer::LayerStack;
use crate::mesh::Model;
use crate::motion_ops::PropSource;
use crate::physics::BodyCollider;
use crate::pose_tools::PoseLibrary;
use crate::skeleton::Transform;

/// 2: a model file saved in the middle of a motion no longer stands in that pose at rest.
pub const PROJECT_VERSION: u32 = 2;

/// An attached prop without its mesh: enough to rebuild it from `source` on load.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SavedProp {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blade_edge_local: Option<Vec3>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub double_edged: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tip_end: Option<Vec3>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grip_range: Option<[f32; 2]>,
    pub source: PropSource,
    pub socket_bone: usize,
    pub local_offset: Transform,
    pub grip_local_pos: Vec3,
    pub visible: bool,
    #[serde(default)]
    pub bone_poses: Vec<(String, Transform)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tracks: Vec<crate::motion_ops::PropTrack>,
    /// Preserves unknown fields written by newer AnimStudio versions across save/load round-trips.
    #[serde(flatten, default, skip_serializing_if = "BTreeMap::is_empty")]
    pub extra_fields: BTreeMap<String, serde_json::Value>,
}

impl From<&crate::motion_ops::AttachedProp> for SavedProp {
    fn from(prop: &crate::motion_ops::AttachedProp) -> Self {
        let mut bone_poses = prop.unresolved_poses.clone();
        bone_poses.extend(prop.model.skeleton.bones.iter().zip(&prop.bone_poses)
            .filter(|(bone, value)| bone.rest_local != **value)
            .map(|(bone, value)| (bone.name.clone(), *value)));
        Self {
            blade_edge_local: prop.blade_edge_local,
            double_edged: prop.double_edged,
            tip_end: prop.tip_end,
            grip_range: prop.grip_range,
            source: prop.source.clone(),
            socket_bone: prop.socket_bone,
            local_offset: prop.local_offset,
            grip_local_pos: prop.grip_local_pos,
            visible: prop.visible,
            bone_poses,
            tracks: prop.tracks.clone(),
            extra_fields: BTreeMap::new(),
        }
    }
}

impl SavedProp {
    pub fn update_from_prop(&mut self, prop: &crate::motion_ops::AttachedProp) {
        *self = Self { extra_fields: std::mem::take(&mut self.extra_fields), ..Self::from(prop) };
    }

    pub fn normalize_source(&mut self) {
        if let PropSource::File(file) = &mut self.source {
            *file = resolve_stored_path(Path::new(file)).display().to_string();
        }
    }

    /// Loads the prop's mesh again from where it came from.
    pub fn rebuild(&self, store: &crate::presets::PresetStore) -> Result<crate::motion_ops::AttachedProp, String> {
        use crate::motion_ops::{attach_model_as_prop, create_builtin_weapon_prop};
        let mut prop = match &self.source {
            PropSource::Builtin(kind) => create_builtin_weapon_prop(*kind, self.socket_bone),
            PropSource::File(path) => attach_model_as_prop(
                crate::io::load_model(Path::new(path)).map_err(|e| e.to_string())?,
                self.source.clone(),
                self.socket_bone,
            ),
            PropSource::MeshPreset(id) => {
                attach_model_as_prop(store.load_mesh_preset(id)?, self.source.clone(), self.socket_bone)
            }
        };
        self.apply_to(&mut prop);
        Ok(prop)
    }

    pub fn apply_to(&self, prop: &mut crate::motion_ops::AttachedProp) {
        prop.bone_poses = prop.model.skeleton.rest_pose();
        prop.unresolved_poses.clear();
        prop.socket_bone = self.socket_bone;
        prop.blade_edge_local = self.blade_edge_local;
        prop.double_edged = self.double_edged;
        prop.tip_end = self.tip_end;
        prop.grip_range = self.grip_range;
        prop.local_offset = self.local_offset;
        prop.grip_local_pos = self.grip_local_pos;
        prop.visible = self.visible;
        prop.tracks = self.tracks.clone();
        for (name, value) in &self.bone_poses {
            if let Some(i) = prop.model.skeleton.find_bone_by_name(name) {
                prop.bone_poses[i] = *value;
            } else {
                prop.unresolved_poses.push((name.clone(), *value));
            }
        }
    }

    /// The prop without its mesh, for when that cannot be found: the next save must not lose the prop.
    pub fn stand_in(&self) -> crate::motion_ops::AttachedProp {
        let file = match &self.source {
            PropSource::File(path) => Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()),
            _ => None,
        };
        crate::motion_ops::AttachedProp {
            name: format!("{} (못 찾음)", file.unwrap_or_else(|| "프리셋".to_string())),
            blade_edge_local: self.blade_edge_local,
            double_edged: self.double_edged,
            tip_end: self.tip_end,
            grip_range: self.grip_range,
            source: self.source.clone(),
            socket_bone: self.socket_bone,
            local_offset: self.local_offset,
            grip_local_pos: self.grip_local_pos,
            bone_poses: vec![Transform::IDENTITY],
            tracks: self.tracks.clone(),
            unresolved_poses: self.bone_poses.clone(),
            model: crate::mesh::Model {
                name: String::new(),
                skeleton: crate::motion_ops::rigid_prop_skeleton(),
                primitives: Vec::new(),
                materials: Vec::new(),
                clips: Vec::new(),
                bounds_min: Vec3::ZERO,
                bounds_max: Vec3::ZERO,
            },
            visible: self.visible,
        }
    }
}

/// Files from before 0.4 hold one `prop` object where there is now a list.
fn one_or_many_props<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<SavedProp>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Props {
        Many(Vec<SavedProp>),
        One(SavedProp),
    }
    Ok(match Props::deserialize(d)? {
        Props::Many(v) => v,
        Props::One(p) => vec![p],
    })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnimProject {
    pub version: u32,
    pub model_path: String,
    pub active_stack: Option<usize>,
    pub stacks: Vec<LayerStack>,
    #[serde(default)]
    pub pose_library: PoseLibrary,
    /// `None` in older files: the app keeps its auto-generated colliders.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub colliders: Option<Vec<BodyCollider>>,
    #[serde(default, alias = "prop", deserialize_with = "one_or_many_props", skip_serializing_if = "Vec::is_empty")]
    pub props: Vec<SavedProp>,
    /// Only set in autosave files: the project the user was editing, so recovery saves back there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_project: Option<String>,
    /// Added/removed bones, replayed on the model file at load. `stacks` already use the edited indices.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bone_edits: Vec<BoneEdit>,
    /// Joint limits the user set by hand, by bone name (replace the name-based guess).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub joint_limits: BTreeMap<String, JointLimit>,
    /// The user's bend·reverse·side·twist ranges by bone name; they come before `joint_limits`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub anatomical_joint_limits: BTreeMap<String, AnatomicalJointLimit>,
    /// Bones the user showed as main joints (`true`) or hid as helper bones (`false`); the rest are automatic.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub main_joint_overrides: BTreeMap<String, bool>,
    /// Preserves unknown fields written by newer AnimStudio versions across save/load round-trips.
    #[serde(flatten, default, skip_serializing_if = "BTreeMap::is_empty")]
    pub extra_fields: BTreeMap<String, serde_json::Value>,
}

impl AnimProject {
    /// Lists `(clip_name, layer_name, op_id)` for every quality-managed layer in this project.
    pub fn managed_quality_layers(&self) -> Vec<(String, String, String)> {
        let mut out = Vec::new();
        for stack in &self.stacks {
            for layer in &stack.layers {
                if let Some(op) = &layer.managed_quality {
                    out.push((stack.base.name.clone(), layer.name.clone(), op.clone()));
                }
            }
        }
        out
    }

    /// Collects field paths for unknown extension fields preserved from newer versions.
    pub fn unknown_field_keys(&self) -> Vec<String> {
        let mut keys = Vec::new();
        for k in self.extra_fields.keys() {
            keys.push(format!("project.{k}"));
        }
        for (pi, prop) in self.props.iter().enumerate() {
            for k in prop.extra_fields.keys() {
                keys.push(format!("props[{pi}].{k}"));
            }
        }
        for (si, stack) in self.stacks.iter().enumerate() {
            for k in stack.extra_fields.keys() {
                keys.push(format!("stacks[{si}].{k}"));
            }
            for (li, layer) in stack.layers.iter().enumerate() {
                for k in layer.extra_fields.keys() {
                    keys.push(format!("stacks[{si}].layers[{li}].{k}"));
                }
            }
        }
        keys
    }

    /// Warns when this project contains quality-managed layers that pre-2.0 builds drop on re-save.
    pub fn compatibility_warning_for_save(&self) -> Option<String> {
        let managed = self.managed_quality_layers();
        if managed.is_empty() {
            return None;
        }
        let sample: Vec<String> = managed
            .iter()
            .take(4)
            .map(|(c, l, op)| format!("{c}/{l}({op})"))
            .collect();
        let more = managed.len().saturating_sub(sample.len());
        let suffix = if more > 0 {
            format!(" 외 {more}개")
        } else {
            String::new()
        };
        Some(format!(
            "이 프로젝트에는 동작 품질 관리 레이어 {}개({}{})가 들어 있습니다. AnimStudio 1.6.0 이하 구버전에서 열어 다시 저장하면 관리 설정(managed_quality/managed_quality_params)이 유실되어 일괄 전환이 동작하지 않습니다. 구버전과 공유하려면 legacy_compatible: true로 별도 사본을 저장하세요.",
            managed.len(),
            sample.join(", "),
            suffix
        ))
    }

    /// Builds a copy stripped of post-1.6 managed metadata and unknown future fields,
    /// returning explicit loss descriptions for every stripped item.
    pub fn into_legacy_compatible_copy(&self) -> (AnimProject, Vec<String>) {
        let mut copy = self.clone();
        let mut dropped = Vec::new();
        if copy.version > PROJECT_VERSION {
            dropped.push(format!(
                "프로젝트 형식 버전 v{} -> v{} 하향",
                copy.version, PROJECT_VERSION
            ));
            copy.version = PROJECT_VERSION;
        }
        if !copy.extra_fields.is_empty() {
            let names: Vec<_> = copy.extra_fields.keys().cloned().collect();
            dropped.push(format!("프로젝트 확장 필드 제거: {}", names.join(", ")));
            copy.extra_fields.clear();
        }
        for (pi, prop) in copy.props.iter_mut().enumerate() {
            if !prop.extra_fields.is_empty() {
                let names: Vec<_> = prop.extra_fields.keys().cloned().collect();
                dropped.push(format!("소품[{pi}] 확장 필드 제거: {}", names.join(", ")));
                prop.extra_fields.clear();
            }
        }
        for stack in &mut copy.stacks {
            let clip_name = stack.base.name.clone();
            if !stack.extra_fields.is_empty() {
                let names: Vec<_> = stack.extra_fields.keys().cloned().collect();
                dropped.push(format!("클립 '{clip_name}' 확장 필드 제거: {}", names.join(", ")));
                stack.extra_fields.clear();
            }
            for layer in &mut stack.layers {
                if let Some(op) = layer.managed_quality.take() {
                    let had_params = layer.managed_quality_params.take().is_some();
                    layer.managed_replay_cache = None;
                    let fields = if had_params {
                        "managed_quality, managed_quality_params"
                    } else {
                        "managed_quality"
                    };
                    dropped.push(format!(
                        "클립 '{clip_name}' 레이어 '{}'({op}): {fields} 제거(일반 레이어로 고정되며 motion_quality 일괄 제어 불가)",
                        layer.name
                    ));
                } else if layer.managed_quality_params.take().is_some() {
                    dropped.push(format!(
                        "클립 '{clip_name}' 레이어 '{}': managed_quality_params 제거",
                        layer.name
                    ));
                }
                if !layer.extra_fields.is_empty() {
                    let names: Vec<_> = layer.extra_fields.keys().cloned().collect();
                    dropped.push(format!(
                        "클립 '{clip_name}' 레이어 '{}' 확장 필드 제거: {}",
                        layer.name,
                        names.join(", ")
                    ));
                    layer.extra_fields.clear();
                }
            }
        }
        (copy, dropped)
    }
    /// Drops the props that hang on a bone the model does not have (its file was replaced by one with fewer bones),
    /// and says so. `None` when all fit.
    pub fn drop_lost_props(&mut self, bone_count: usize) -> Option<String> {
        let before = self.props.len();
        self.props.retain(|p| p.socket_bone < bone_count);
        let lost = before - self.props.len();
        (lost > 0).then(|| format!("소품 {lost}개는 붙어 있던 본이 지금 모델에 없어 뺐습니다. 다시 붙여 주세요."))
    }

    /// The model this project is about, with the bones added and removed in it. `file` is where it lies now.
    pub fn load_model(&mut self, file: &Path) -> Result<Model, String> {
        let mut model = crate::io::load_model(file).map_err(|e| e.to_string())?;
        apply_bone_edits(&mut model, &self.bone_edits)?;
        let count = model.skeleton.bones.len();
        if self.colliders.iter().flatten().any(|c| c.bone_index >= count) {
            return Err("충돌 캡슐의 본 번호가 모델 범위를 벗어났습니다.".into());
        }
        for stack in &self.stacks {
            use crate::constraints::ConstraintKind;
            if stack.layers.iter().flat_map(|l| &l.bone_mask).any(|&i| i >= count)
                || stack.constraints.iter().any(|c| match &c.kind {
                    ConstraintKind::IkTarget { end_bone,.. } => *end_bone >= count,
                    ConstraintKind::FootRoll { foot_bone,toe_bone,.. } => *foot_bone >= count || toe_bone.is_some_and(|i| i >= count),
                    ConstraintKind::AimLookAt { bone,.. } => *bone >= count,
                    ConstraintKind::SpaceSwitch { child_bone,switches } => *child_bone >= count || switches.iter().any(|s| s.parent_bone.is_some_and(|i| i >= count)),
                })
            {
                return Err(format!("클립 {}의 레이어 또는 제약에 모델 범위를 벗어난 본 번호가 있습니다.",stack.base.name));
            }
            for clip in std::iter::once(&stack.base).chain(stack.layers.iter().map(|l| &l.clip)) {
                if let Some(track) = clip.tracks.iter().find(|tr| tr.bone_index >= model.skeleton.bones.len()) {
                    return Err(format!("클립 {}의 본 번호 {}가 모델 범위를 벗어났습니다. 원래 모델을 확인하세요.", clip.name, track.bone_index));
                }
            }
        }
        let is_fbx = file.extension().is_some_and(|e| e.eq_ignore_ascii_case("fbx"));
        if self.version < 2 && is_fbx {
            let mut was = crate::io::fbx_loader::read_fbx(file, true).map_err(|e| e.to_string())?;
            apply_bone_edits(&mut was, &self.bone_edits)?;
            self.keep_old_rest(&model.skeleton.rest_pose(), &was.skeleton.rest_pose());
        }
        Ok(model)
    }

    /// A bone without keys shows the rest pose. Where that has changed, keys the old one, so the clips look as they did.
    fn keep_old_rest(&mut self, now: &[Transform], was: &[Transform]) {
        for (bone, was) in was.iter().enumerate().filter(|&(i, was)| now[i] != *was) {
            for clip in self.stacks.iter_mut().map(|s| &mut s.base) {
                let track = clip.tracks.iter().find(|t| t.bone_index == bone);
                let (t, r, s) = track.map_or((true, true, true), |t| {
                    (t.translations.is_empty(), t.rotations.is_empty(), t.scales.is_empty())
                });
                if t || r || s {
                    let (t, r, s) = (t.then_some(was.translation), r.then_some(was.rotation), s.then_some(was.scale));
                    clip.set_bone_key_channels(bone, 0.0, t, r, s, 1e-4);
                }
            }
        }
    }
}

/// Returns true when `path` is a valid filename for saving a regular AnimStudio project
/// (`*.animproj.json` or `*.json`, case-insensitive, with a non-empty file stem).
pub fn is_valid_project_save_name(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    let lower = name.to_ascii_lowercase();
    if let Some(stem) = lower.strip_suffix(".animproj.json") {
        !stem.trim().is_empty()
    } else if let Some(stem) = lower.strip_suffix(".json") {
        !stem.trim().is_empty()
    } else {
        false
    }
}

/// Lexically cleans `.` and `..` components without requiring the path to exist on disk.
fn normalize_lexical(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if !matches!(
                    out.components().next_back(),
                    None | Some(Component::RootDir | Component::Prefix(_) | Component::ParentDir)
                ) {
                    out.pop();
                } else if out.as_os_str().is_empty() {
                    out.push(comp.as_os_str());
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Strips Windows extended-length verbatim prefixes (`\\?\` / `\\?\UNC\`) for uniform comparison.
fn strip_verbatim(path: &Path) -> PathBuf {
    let s = path.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path.to_path_buf()
    }
}

/// Canonicalizes the longest existing ancestor and appends remaining components lexically.
fn resolve_best_effort(path: &Path) -> PathBuf {
    let abs = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let clean = normalize_lexical(&abs);
    if let Ok(canon) = std::fs::canonicalize(&clean) {
        return strip_verbatim(&canon);
    }
    let mut tail = Vec::new();
    let mut cur = clean.as_path();
    loop {
        if let Ok(canon) = std::fs::canonicalize(cur) {
            let mut joined = strip_verbatim(&canon);
            for part in tail.into_iter().rev() {
                joined.push(part);
            }
            return normalize_lexical(&joined);
        }
        let Some(name) = cur.file_name() else {
            return strip_verbatim(&clean);
        };
        tail.push(name.to_os_string());
        let Some(parent) = cur.parent() else {
            return strip_verbatim(&clean);
        };
        cur = parent;
    }
}

fn path_key(path: &Path) -> String {
    let s = strip_verbatim(path).to_string_lossy().into_owned();
    if cfg!(windows) {
        s.replace('/', "\\").to_lowercase()
    } else {
        s
    }
}

#[cfg(windows)]
fn same_file_id(a: &Path, b: &Path) -> bool {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::raw::HANDLE;

    #[repr(C)]
    #[derive(Default)]
    struct FileTime {
        low: u32,
        high: u32,
    }
    #[repr(C)]
    #[derive(Default)]
    struct ByHandleFileInformation {
        file_attributes: u32,
        creation_time: FileTime,
        last_access_time: FileTime,
        last_write_time: FileTime,
        volume_serial_number: u32,
        file_size_high: u32,
        file_size_low: u32,
        number_of_links: u32,
        file_index_high: u32,
        file_index_low: u32,
    }

    const FILE_SHARE_READ: u32 = 0x0000_0001;
    const FILE_SHARE_WRITE: u32 = 0x0000_0002;
    const FILE_SHARE_DELETE: u32 = 0x0000_0004;
    const OPEN_EXISTING: u32 = 3;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const INVALID_HANDLE_VALUE: HANDLE = (-1isize) as HANDLE;

    extern "system" {
        fn CreateFileW(
            lp_file_name: *const u16,
            dw_desired_access: u32,
            dw_share_mode: u32,
            lp_security_attributes: *mut std::ffi::c_void,
            dw_creation_disposition: u32,
            dw_flags_and_attributes: u32,
            h_template_file: HANDLE,
        ) -> HANDLE;
        fn GetFileInformationByHandle(
            h_file: HANDLE,
            lp_file_information: *mut ByHandleFileInformation,
        ) -> i32;
        fn CloseHandle(h_object: HANDLE) -> i32;
    }

    fn file_id(p: &Path) -> Option<(u32, u32, u32)> {
        let wide: Vec<u16> = OsStr::new(p).encode_wide().chain(std::iter::once(0)).collect();
        // SAFETY: `wide` is NUL-terminated UTF-16 and `info` is valid for writes.
        // Desired access 0 queries metadata only so read-locked files still report their ID.
        unsafe {
            let h = CreateFileW(
                wide.as_ptr(),
                0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                std::ptr::null_mut(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS,
                std::ptr::null_mut(),
            );
            if h == INVALID_HANDLE_VALUE || h.is_null() {
                return None;
            }
            let mut info = ByHandleFileInformation::default();
            let ok = GetFileInformationByHandle(h, &mut info);
            CloseHandle(h);
            (ok != 0).then_some((info.volume_serial_number, info.file_index_high, info.file_index_low))
        }
    }

    matches!((file_id(a), file_id(b)), (Some(x), Some(y)) if x == y)
}

#[cfg(unix)]
fn same_file_id(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    match (std::fs::metadata(a), std::fs::metadata(b)) {
        (Ok(ma), Ok(mb)) => ma.dev() == mb.dev() && ma.ino() == mb.ino(),
        _ => false,
    }
}

#[cfg(not(any(windows, unix)))]
fn same_file_id(_a: &Path, _b: &Path) -> bool {
    false
}

/// Returns true when `a` and `b` refer to the same file path or underlying OS file
/// (accounting for relative paths, case differences on Windows, symlinks, and hard links).
pub fn same_file_path(a: &Path, b: &Path) -> bool {
    if a.as_os_str().is_empty() || b.as_os_str().is_empty() {
        return false;
    }
    let ra = resolve_best_effort(a);
    let rb = resolve_best_effort(b);
    if path_key(&ra) == path_key(&rb) {
        return true;
    }
    same_file_id(&ra, &rb) || same_file_id(a, b)
}

/// Rejects saving over a directory or any referenced model, rig, or prop file.
pub fn validate_no_asset_collision(
    target: &Path,
    project: &AnimProject,
    extra_protected: &[&Path],
) -> Result<(), LoadError> {
    if target.as_os_str().is_empty() || target.file_name().is_none() {
        return Err(LoadError::Gltf("저장할 프로젝트 파일 경로가 비어 있습니다.".into()));
    }
    if target.is_dir() {
        return Err(LoadError::Gltf(format!(
            "폴더 경로에는 프로젝트를 저장할 수 없습니다: {}",
            target.display()
        )));
    }
    let base_dir = target.parent().filter(|p| !p.as_os_str().is_empty());
    let mut protected: Vec<PathBuf> = Vec::new();
    let mut add_ref = |raw: &Path| {
        if raw.as_os_str().is_empty() {
            return;
        }
        protected.push(raw.to_path_buf());
        if raw.is_relative() {
            if let Some(dir) = base_dir {
                protected.push(dir.join(raw));
            }
        }
    };
    if !project.model_path.trim().is_empty() {
        add_ref(Path::new(&project.model_path));
    }
    for prop in &project.props {
        if let PropSource::File(file) = &prop.source {
            add_ref(Path::new(file));
        }
    }
    for p in extra_protected {
        add_ref(p);
    }
    for asset in &protected {
        if same_file_path(target, asset) {
            return Err(LoadError::Gltf(format!(
                "원본 모델·리그·소품 파일에는 프로젝트를 저장할 수 없습니다(.animproj.json 같은 별도 파일 이름을 지정하세요): {}",
                target.display()
            )));
        }
    }
    Ok(())
}

/// Validates a regular project save destination before creating any directory or temporary file.
pub fn validate_save_target(
    target: &Path,
    project: &AnimProject,
    extra_protected: &[&Path],
) -> Result<(), LoadError> {
    if target.as_os_str().is_empty() || target.file_name().is_none() {
        return Err(LoadError::Gltf("저장할 프로젝트 파일 경로가 비어 있습니다.".into()));
    }
    if target.is_dir() {
        return Err(LoadError::Gltf(format!(
            "폴더 경로에는 프로젝트를 저장할 수 없습니다: {}",
            target.display()
        )));
    }
    if !is_valid_project_save_name(target) {
        return Err(LoadError::Gltf(format!(
            "프로젝트 파일은 .animproj.json 또는 .json 형식으로 저장해야 합니다(모델·내보내기 파일에는 저장할 수 없습니다): {}",
            target.display()
        )));
    }
    validate_no_asset_collision(target, project, extra_protected)
}

pub fn save_project(path: &Path, project: &AnimProject) -> Result<(), LoadError> {
    validate_save_target(path, project, &[])?;
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let json = serde_json::to_string_pretty(project)
        .map_err(|e| LoadError::Gltf(format!("프로젝트 직렬화 실패: {e}")))?;
    check_reads_back(json.as_bytes())?;
    write_then_rename(path, json.as_bytes())
}

/// JSON writes a NaN or an infinity as `null`, which no number reads back from: such a project would be lost.
/// Reading it is the one check that covers every number in it.
fn check_reads_back(json: &[u8]) -> Result<(), LoadError> {
    serde_json::from_slice::<AnimProject>(json).map(drop).map_err(|e| {
        LoadError::Gltf(format!(
            "프로젝트에 깨진 숫자(NaN)가 있어 저장하지 않았습니다. 원래 파일은 그대로입니다. 되돌리기(Ctrl+Z)로 마지막 편집을 취소한 뒤 다시 저장하세요. ({e})"
        ))
    })
}

/// Gzip-compressed compact JSON, for autosaves: they are written every few minutes and kept
/// ten deep, and baked layers make a project about 14 times smaller compressed.
/// `load_project` reads these as well. `work` is a number for the work being saved and what it is about; they go into
/// the file's header, where `autosave_work` finds them without unpacking the rest.
pub fn save_project_compressed(path: &Path, project: &AnimProject, work: (u64, &str)) -> Result<(), LoadError> {
    CompressedProject::prepare(path, project, work)?.commit()
}

/// A verified recovery image. Compression runs before the editor takes its
/// per-room commit lock. The destination is fixed when checking asset collisions.
pub struct CompressedProject {
    path: PathBuf,
    bytes: Vec<u8>,
    pub json_hash: u64,
}

impl CompressedProject {
    pub fn prepare(path: &Path, project: &AnimProject, work: (u64, &str)) -> Result<Self, LoadError> {
        use std::hash::{DefaultHasher, Hash, Hasher};
        use std::io::Write;

        validate_no_asset_collision(path, project, &[])?;
        let json = serde_json::to_vec(project)
            .map_err(|e| LoadError::Gltf(format!("프로젝트 직렬화 실패: {e}")))?;
        let mut hasher = DefaultHasher::new();
        json.hash(&mut hasher);
        let json_hash = hasher.finish();
        check_reads_back(&json)?;
        let mut gz = flate2::GzBuilder::new()
            .comment(format!("{} {}", work.0, work.1))
            .write(Vec::new(), flate2::Compression::fast());
        gz.write_all(&json)?;
        Ok(Self { path: path.to_owned(), bytes: gz.finish()?, json_hash })
    }

    pub fn commit(self) -> Result<(), LoadError> {
        if let Some(parent) = self.path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent)?;
        }
        write_then_rename(&self.path, &self.bytes)
    }
}

/// Reserve a sibling without opening any pre-existing file, including a link.
pub fn create_sibling(path: &Path, suffix: &str) -> std::io::Result<(std::path::PathBuf, std::fs::File)> {
    use std::hash::{BuildHasher, RandomState};
    for attempt in 0..32 {
        let id = RandomState::new().hash_one(attempt);
        let tmp = path.with_added_extension(format!("{id:016x}.{suffix}"));
        match std::fs::File::create_new(&tmp) {
            Ok(file) => return Ok((tmp, file)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(std::io::ErrorKind::AlreadyExists.into())
}

/// Write then rename, so a crash mid-write never leaves a half-written project behind.
pub(crate) fn write_then_rename(path: &Path, bytes: &[u8]) -> Result<(), LoadError> {
    use std::io::Write;
    let (tmp, mut file) = create_sibling(path, "tmp")?;
    let result = file.write_all(bytes);
    drop(file);
    if let Err(e) = result.and_then(|_| std::fs::rename(&tmp, path)) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.into());
    }
    Ok(())
}

/// The `work` a file was given by `save_project_compressed`. `None` for one from before 0.9.
pub fn autosave_work(path: &Path) -> Option<(u64, String)> {
    let gz = flate2::read::GzDecoder::new(std::fs::File::open(path).ok()?);
    let (id, about) = std::str::from_utf8(gz.header()?.comment()?).ok()?.split_once(' ')?;
    Some((id.parse().ok()?, about.to_string()))
}

/// Normalizes an input or stored path to a clean absolute path without `\\?\` verbatim prefixes.
pub fn resolve_stored_path(path: &Path) -> PathBuf {
    if path.as_os_str().is_empty() {
        return PathBuf::new();
    }
    let abs = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    strip_verbatim(&normalize_lexical(&abs))
}

/// Result of resolving an asset path referenced by a project file.
#[derive(Debug, Clone)]
pub struct LocateResult {
    pub path: PathBuf,
    pub moved: bool,
    pub ambiguous: Vec<PathBuf>,
}

impl LocateResult {
    pub fn ambiguity_warning(&self, kind: &str, original: &str) -> Option<String> {
        if self.ambiguous.len() < 2 {
            return None;
        }
        let list: Vec<String> = self.ambiguous.iter().map(|p| p.display().to_string()).collect();
        Some(format!(
            "원래 {kind} 경로({original})를 찾지 못해 후보 {}개를 발견했습니다({}). 먼저 찾은 {}을(를) 사용했으니 원래 파일이 맞는지 확인하세요.",
            self.ambiguous.len(),
            list.join(", "),
            self.path.display()
        ))
    }
}

/// Resolves an asset referenced by `project`, preserving moved-folder search while reporting
/// when multiple distinct candidate files match after a move.
pub fn locate_detailed(project: &Path, file: &str) -> LocateResult {
    let project_abs = resolve_stored_path(project);
    let dir = project_abs.parent().unwrap_or(Path::new(""));
    let raw_dir = project.parent().unwrap_or(Path::new(""));
    let named_raw = raw_dir.join(file);
    let named = normalize_lexical(&dir.join(file));
    if named.is_file() {
        return LocateResult {
            path: named,
            moved: false,
            ambiguous: Vec::new(),
        };
    }
    if named_raw.is_file() {
        return LocateResult {
            path: resolve_stored_path(&named_raw),
            moved: false,
            ambiguous: Vec::new(),
        };
    }
    let parts: Vec<_> = named_raw.components().collect();
    let last = |n: usize| parts[parts.len().saturating_sub(n)..].iter().collect::<PathBuf>();
    let above = raw_dir
        .ancestors()
        .take(4)
        .flat_map(|up| [up.join(last(2)), up.join(last(3))]);
    let mut candidates: Vec<PathBuf> = Vec::new();
    for cand in std::iter::once(raw_dir.join(last(1))).chain(above) {
        if cand.is_file() && !candidates.iter().any(|existing| same_file_path(existing, &cand)) {
            candidates.push(cand);
        }
    }
    if let Some(first) = candidates.first().cloned() {
        let ambiguous = if candidates.len() > 1 { candidates } else { Vec::new() };
        LocateResult {
            path: first,
            moved: true,
            ambiguous,
        }
    } else {
        LocateResult {
            path: named_raw,
            moved: false,
            ambiguous: Vec::new(),
        }
    }
}

/// Where a file named in a project is. When the project's folder was moved or copied with everything in it, the
/// written path is gone, but the file lies where it lay as seen from the project.
pub fn locate(project: &Path, file: &str) -> PathBuf {
    locate_detailed(project, file).path
}

/// Load-only diagnostics must never be serialized as project extensions.
pub struct ProjectLoad {
    pub project: AnimProject,
    pub warnings: Vec<String>,
    pub lost_unknown_fields: Vec<String>,
}

// The input was already accepted by serde. A known key missing on output at
// its specific schema location was skipped by its skip_serializing_if predicate.
// Never suppress a future key just because its value is false, null or empty.
fn omitted_default(parent: &str, key: &str) -> bool {
    match parent {
        "" => matches!(
            key,
            "colliders"
                | "props"
                | "source_project"
                | "bone_edits"
                | "joint_limits"
                | "anatomical_joint_limits"
                | "main_joint_overrides"
        ),
        "props[]" => matches!(
            key,
            "blade_edge_local" | "double_edged" | "tip_end" | "grip_range" | "tracks"
        ),
        "stacks[]" => matches!(
            key,
            "constraints"
                | "morph_tracks"
                | "slash_intent"
                | "motion_style"
                | "production_intent"
                | "lock_history"
        ),
        "stacks[].markers[]" => matches!(key, "auto_draft" | "end_time"),
        "stacks[].constraints[]" => matches!(key, "enabled_before_isolation" | "weight_keys"),
        "stacks[].layers[]" => matches!(
            key,
            "enabled_before_isolation"
                | "active_range"
                | "weight_keys"
                | "is_auto_fix"
                | "managed_quality"
                | "managed_quality_params"
        ),
        "stacks[].base" | "stacks[].layers[].clip" => key == "morph_tracks",
        "stacks[].base.tracks[]" | "stacks[].layers[].clip.tracks[]" => {
            matches!(key, "key_kinds" | "key_tangents")
        }
        "stacks[].base.tracks[].key_tangents[][]" | "stacks[].layers[].clip.tracks[].key_tangents[][]" => {
            matches!(
                key,
                "interpolation" | "smooth" | "t" | "r" | "s" | "ease" | "custom_bezier"
            )
        }
        _ => false,
    }
}

fn missing_keys(
    raw: &serde_json::Value,
    saved: &serde_json::Value,
    path: &str,
    schema: &str,
    lost: &mut Vec<String>,
) {
    use serde_json::Value;
    if raw == saved {
        return;
    }
    match raw {
        Value::Object(fields) => {
            for (key, value) in fields {
                let dot = if path.is_empty() { "" } else { "." };
                let child = format!("{path}{dot}{key}");
                if let Some(out) = saved.get(key) {
                    missing_keys(value, out, &child, &format!("{schema}{dot}{key}"), lost);
                } else if !omitted_default(schema, key) {
                    lost.push(child);
                }
            }
        }
        Value::Array(items) => {
            for (i, item) in items.iter().enumerate() {
                if item.is_object() || item.is_array() {
                    missing_keys(item, &saved[i], &format!("{path}[{i}]"), &format!("{schema}[]"), lost);
                }
            }
        }
        _ => {}
    }
}

pub(crate) fn lost_fields(mut raw: serde_json::Value, project: &AnimProject) -> Result<Vec<String>, LoadError> {
    use serde_json::Value;
    // Old projects used either a single prop object or a list under either spelling.
    if let Some(root) = raw.as_object_mut() {
        if let Some(mut props) = root.remove("prop").or_else(|| root.remove("props")) {
            if props.is_object() {
                props = Value::Array(vec![props]);
            }
            root.insert("props".into(), props);
        }
    }
    let saved = serde_json::to_value(project)
        .map_err(|e| LoadError::Gltf(format!("프로젝트 확장 필드 검사 실패: {e}")))?;
    let mut lost = Vec::new();
    missing_keys(&raw, &saved, "", "", &mut lost);
    Ok(lost)
}

fn field_summary(fields: &[String]) -> String {
    let shown = fields.len().min(6);
    let mut summary = fields[..shown].join(", ");
    if fields.len() > shown {
        summary.push_str(&format!(" 외 {}개", fields.len() - shown));
    }
    summary
}

pub fn loss_warning(lost: &[String]) -> String {
    format!("다시 저장하면 다음 내부 확장 필드가 사라집니다. {}. 원본 덮어쓰기는 차단됩니다. 다른 파일로 저장하거나 legacy_compatible: true 사본을 사용하세요.", field_summary(lost))
}

pub fn protect_original(open: Option<&Path>, to: &Path, lost: &[String]) -> Result<(), String> {
    if !lost.is_empty() && open.is_some_and(|p| same_file_path(p, to)) {
        return Err(loss_warning(lost));
    }
    Ok(())
}
impl AnimProject {
    pub fn save_warning(&self, lost: &[String]) -> Option<String> {
        let mut warning = self.compatibility_warning_for_save();
        if !lost.is_empty() {
            let detail = format!(
                "저장본에서 빠진 내부 확장 필드 목록은 다음과 같습니다. {}",
                field_summary(lost)
            );
            warning = Some(match warning {
                Some(w) => format!("{w} {detail}"),
                None => detail,
            });
        }
        warning
    }
}

pub fn load_project_with_warnings(path: &Path) -> Result<(AnimProject, Vec<String>), LoadError> {
    load_project_detailed(path).map(|load| (load.project, load.warnings))
}

pub fn load_project_detailed(path: &Path) -> Result<ProjectLoad, LoadError> {
    use std::io::Read;
    if !path.exists() {
        return Err(LoadError::NotFound(path.display().to_string()));
    }
    let bytes = std::fs::read(path)?;
    let text = if bytes.starts_with(&[0x1f, 0x8b]) {
        let mut s = String::new();
        flate2::read::GzDecoder::new(&bytes[..]).read_to_string(&mut s)?;
        s
    } else {
        String::from_utf8(bytes).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?
    };
    let mut project: AnimProject = serde_json::from_str(&text)
        .map_err(|e| LoadError::Gltf(format!("프로젝트 역직렬화 실패: {e}")))?;
    let raw = serde_json::from_str(&text)
        .map_err(|e| LoadError::Gltf(format!("프로젝트 JSON 검사 실패: {e}")))?;
    let lost_unknown_fields = lost_fields(raw, &project)?;
    let mut warnings = Vec::new();
    if project.version > PROJECT_VERSION {
        warnings.push(format!(
            "이 프로젝트는 현재 형식(v{PROJECT_VERSION})보다 상위 버전(v{})으로 저장되었습니다. 일부 기능은 반영되지 않을 수 있습니다.",
            project.version
        ));
    }
    let unknown = project.unknown_field_keys();
    if !unknown.is_empty() {
        warnings.push(format!(
            "현재 버전에서 해석하지 않는 확장 필드({})가 들어 있습니다. 일반 저장 시 여기에 표시한 확장 필드는 보존됩니다.",
            field_summary(&unknown)
        ));
    }
    if !lost_unknown_fields.is_empty() {
        warnings.push(loss_warning(&lost_unknown_fields));
    }
    for prop in &mut project.props {
        if let PropSource::File(file) = &mut prop.source {
            let found = locate_detailed(path, file);
            if let Some(w) = found.ambiguity_warning("소품", file) {
                warnings.push(w);
            }
            // Missing references are still relative to this project, never to the process.
            *file = resolve_stored_path(&found.path).display().to_string();
        }
    }
    Ok(ProjectLoad { project, warnings, lost_unknown_fields })
}

pub fn load_project(path: &Path) -> Result<AnimProject, LoadError> {
    load_project_with_warnings(path).map(|(project, _)| project)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clip::Clip;
    use crate::layer::LayerMode;
    use crate::motion_ops::BuiltinPropKind;
    use crate::skeleton::Transform;
    use glam::{Quat, Vec3};

    #[test]
    fn an_old_project_keeps_its_look_where_the_rest_pose_changed() {
        let at = |x: f32, turn: f32| Transform::new(Vec3::X * x, Quat::from_rotation_y(turn), Vec3::ONE);
        // Bone 0 rests as before, bone 1 has no keys, bone 2 only turns.
        let (was, now) = ([at(0.0, 0.0), at(1.0, 0.5), at(2.0, 0.5)], [at(0.0, 0.0), at(5.0, 0.0), at(6.0, 0.0)]);
        let mut walk = Clip::new_empty("walk", 1.0, 30.0);
        walk.set_bone_key_channels(2, 0.5, None, Some(Quat::from_rotation_y(0.9)), None, 1e-4);
        let mut proj: AnimProject = serde_json::from_str(r#"{"version":1,"model_path":"m.fbx","active_stack":0,"stacks":[],"pose_library":{"poses":[]}}"#).unwrap();
        proj.stacks = vec![LayerStack::from_base(walk)];
        proj.keep_old_rest(&now, &was);
        let clip = &proj.stacks[0].base;
        let track = |bone: usize| clip.tracks.iter().find(|t| t.bone_index == bone);
        assert!(track(0).is_none(), "a bone that rests as before was keyed");
        let still = track(1).unwrap();
        assert_eq!((still.translations[0].1, still.rotations[0].1), (was[1].translation, was[1].rotation));
        let turning = track(2).unwrap();
        assert_eq!((turning.translations[0].1, turning.rotations.len()), (was[2].translation, 1), "its own keys stay as they are");
        assert!(turning.rotations[0].1.angle_between(Quat::from_rotation_y(0.9)) < 1e-5);
    }

    fn load_known_project(path: &Path) -> Result<AnimProject, LoadError> {
        let load = load_project_detailed(path)?;
        assert!(load.lost_unknown_fields.is_empty(), "{:?}", load.lost_unknown_fields);
        Ok(load.project)
    }

    #[test]
    fn r2_p2_b_loss_warnings_show_six_paths_and_count() {
        let p: AnimProject =
            serde_json::from_value(serde_json::json!({"version":3,"model_path":"m.glb","stacks":[]})).unwrap();
        let keys: Vec<_> = (0..20).map(|i| format!("stacks[0].base.tracks[{i}].unknown")).collect();
        for warning in [loss_warning(&keys), p.save_warning(&keys).unwrap()] {
            assert!(warning.contains("외 14개"), "{warning}");
            for (i, key) in keys.iter().enumerate() {
                assert_eq!(warning.contains(key), i < 6);
            }
        }
        assert!(!loss_warning(&keys[..6]).contains(" 외 "));
    }

    #[test]
    fn legacy_alias_and_explicit_defaults_are_not_lost_extensions() {
        use serde_json::json;
        let mut raw = json!({
            "version": 1, "model_path": "test.glb", "active_stack": 0,
            "colliders": null, "source_project": null, "bone_edits": [], "joint_limits": {},
            "main_joint_overrides": {}, "anatomical_joint_limits": {},
            "prop": {
                "source": {"File": "sword.glb"}, "socket_bone": 0, "local_offset": Transform::IDENTITY,
                "grip_local_pos": [0,0,0], "visible": true, "tracks": [], "double_edged": null
            },
            "stacks": [{
                "base": {
                    "name": "A", "fps": 30, "duration": 1, "morph_tracks": {},
                    "tracks": [{
                        "bone_index": 0, "translations": [], "rotations": [], "scales": [], "key_kinds": [],
                        "key_tangents": [[0, {"t": [null,null,null], "smooth": [null,null,null], "ease": null}]]
                    }]
                },
                "layers": [{
                    "name": "B", "mode": "Additive", "enabled": true, "weight": 1,
                    "clip": {"name": "B", "fps": 30, "duration": 1, "tracks": [], "morph_tracks": {}},
                    "is_auto_fix": false, "weight_keys": [], "managed_quality": null
                }],
                "active_layer": null, "markers": [{"name": "M", "time": 0, "auto_draft": false, "end_time": null}],
                "constraints": [], "morph_tracks": {}, "production_intent": null, "lock_history": []
            }]
        });
        let check =
            |v: &serde_json::Value| lost_fields(v.clone(), &serde_json::from_value(v.clone()).unwrap()).unwrap();
        assert_eq!(check(&raw), Vec::<String>::new());
        raw["version"] = json!(2);
        raw["props"] = json!([raw.as_object_mut().unwrap().remove("prop").unwrap()]);
        assert_eq!(check(&raw), Vec::<String>::new());
        // Unknown values identical to omitted defaults still need protection.
        raw["stacks"][0]["base"]["auto_draft"] = json!(false);
        raw["stacks"][0]["base"]["tracks"][0]["future"] = json!([]);
        raw["stacks"][0]["markers"][0]["unknown"] = json!(null);
        raw["stacks"][0]["layers"][0]["clip"]["other"] = json!({});
        let mut keys = check(&raw);
        keys.sort();
        assert_eq!(
            keys,
            [
                "stacks[0].base.auto_draft",
                "stacks[0].base.tracks[0].future",
                "stacks[0].layers[0].clip.other",
                "stacks[0].markers[0].unknown"
            ]
        );
    }

    #[test]
    fn compressed_project_loads_back_and_is_smaller() {
        let mut stack = LayerStack::from_base(Clip::new_empty("walk", 2.0, 30.0));
        for f in 0..60 {
            stack.active_clip_mut().set_bone_key(
                1,
                f as f64 / 30.0,
                Transform::new(Vec3::ZERO, Quat::from_rotation_y(f as f32 * 0.01), Vec3::ONE),
                1e-6,
            );
        }
        let proj = AnimProject {
            version: PROJECT_VERSION,
            model_path: "m.glb".to_string(),
            active_stack: Some(0),
            stacks: vec![stack],
            pose_library: PoseLibrary::default(),
            colliders: None,
            joint_limits: BTreeMap::new(),
            anatomical_joint_limits: BTreeMap::new(),
            main_joint_overrides: BTreeMap::new(),
            props: Vec::new(),
            source_project: Some("work.animproj.json".to_string()),
            bone_edits: Vec::new(),
            extra_fields: BTreeMap::new(),
        };
        let (dir, pid) = (std::env::temp_dir(), std::process::id());
        let (gz, plain) = (
            dir.join(format!("animstudio_test_{pid}.animproj.json.gz")),
            dir.join(format!("animstudio_test_plain_{pid}.animproj.json")),
        );
        save_project_compressed(&gz, &proj, (7, r"D:\내 작업\hero.glb")).unwrap();
        save_project(&plain, &proj).unwrap();
        let (gz_len, plain_len) = (std::fs::metadata(&gz).unwrap().len(), std::fs::metadata(&plain).unwrap().len());
        let loaded = load_known_project(&gz).unwrap();
        assert_eq!(autosave_work(&gz), Some((7, r"D:\내 작업\hero.glb".to_string())));
        assert_eq!(autosave_work(&plain), None);
        let _ = (std::fs::remove_file(&gz), std::fs::remove_file(&plain));
        assert!(gz_len * 4 < plain_len, "compressed {gz_len} vs plain {plain_len}");
        assert_eq!(loaded.source_project.as_deref(), Some("work.animproj.json"));
        // Plain JSON also rounds the last digit of some times, so compare the keys, not the text.
        assert_eq!(loaded.stacks[0].base.tracks[0].rotations.len(), 60);
    }

    #[test]
    fn a_moved_project_finds_its_files_and_keeps_a_prop_it_cannot_find() {
        let dir = std::env::temp_dir().join(format!("animstudio_test_moved_{}", std::process::id()));
        std::fs::create_dir_all(dir.join("work")).unwrap();
        std::fs::create_dir_all(dir.join("models")).unwrap();
        for f in ["work/beside.glb", "models/hero.glb"] {
            std::fs::write(dir.join(f), "x").unwrap();
        }
        let project = dir.join("work/a.animproj.json");
        let found = [r"Q:\old\work\beside.glb", r"Q:\old\models\hero.glb", "beside.glb"].map(|f| locate(&project, f));
        let lost = locate(&project, r"Q:\old\models\other.glb");
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(found, [dir.join("work/beside.glb"), dir.join("models/hero.glb"), dir.join("work/beside.glb")]);
        assert_eq!(lost, Path::new(r"Q:\old\models\other.glb"));

        let saved = SavedProp {
            blade_edge_local: None,
            double_edged: None,
            tip_end: None,
            grip_range: None,
            bone_poses: Vec::new(),
            tracks: Vec::new(),
            source: PropSource::File("gone.glb".into()),
            socket_bone: 4,
            local_offset: Transform::IDENTITY,
            grip_local_pos: Vec3::Y,
            visible: true,
            extra_fields: BTreeMap::new(),
        };
        let kept = saved.stand_in();
        assert_eq!((&kept.source, kept.socket_bone, kept.grip_local_pos, kept.visible), (&saved.source, 4, Vec3::Y, true));
    }

    #[test]
    fn project_json_save_load_roundtrip() {
        let mut stack = LayerStack::from_base(Clip::new_empty("idle", 2.0, 30.0));
        stack.add_layer("arm_fix", LayerMode::Additive);
        stack.active_clip_mut().set_bone_key(
            3,
            0.5,
            Transform::new(Vec3::ZERO, Quat::from_rotation_x(0.5), Vec3::ONE),
            1e-4,
        );
        let proj = AnimProject {
            version: PROJECT_VERSION,
            model_path: "test_model.fbx".to_string(),
            active_stack: Some(0),
            stacks: vec![stack],
            pose_library: PoseLibrary::default(),
            joint_limits: BTreeMap::new(),
            anatomical_joint_limits: BTreeMap::from([(
                "calf_l".into(),
                AnatomicalJointLimit {
                    bend_deg: 120.0,
                    reverse_deg: 0.0,
                    swing_deg: 180.0,
                    twist_deg: 180.0,
                    ..Default::default()
                },
            )]),
            main_joint_overrides: BTreeMap::from([("skirt_01".into(), true), ("lowerarm_twist_01_l".into(), false)]),
            colliders: Some(vec![BodyCollider {
                bone_index: 2,
                offset: Vec3::ZERO,
                end_offset: Vec3::Y,
                radius: 0.1,
                enabled: true,
            }]),
            props: vec![
                SavedProp {
                    blade_edge_local: None,
                    double_edged: None,
                    tip_end: None,
                    grip_range: None,
                    bone_poses: Vec::new(),
                    tracks: Vec::new(),
                    source: PropSource::File("sword.glb".to_string()),
                    socket_bone: 5,
                    local_offset: Transform::IDENTITY,
                    grip_local_pos: Vec3::new(0.0, -0.1, 0.0),
                    visible: false,
                    extra_fields: BTreeMap::new(),
                },
                SavedProp {
                    blade_edge_local: None,
                    double_edged: None,
                    tip_end: None,
                    grip_range: None,
                    bone_poses: vec![("prop_root".into(), Transform { translation: Vec3::X, ..Transform::IDENTITY })],
                    tracks: vec![crate::motion_ops::PropTrack {
                        clip: 0, bone: None, keys: vec![(0.25, Transform::IDENTITY)],
                    }],
                    source: PropSource::Builtin(BuiltinPropKind::Shield),
                    socket_bone: 3,
                    local_offset: Transform::IDENTITY,
                    grip_local_pos: Vec3::ZERO,
                    visible: true,
                    extra_fields: BTreeMap::new(),
                },
            ],
            source_project: None,
            bone_edits: vec![BoneEdit::Remove { name: "twist".into() }],
            extra_fields: BTreeMap::new(),
        };

        let tmp = std::env::temp_dir().join(format!("animstudio_test_roundtrip_{}.animproj.json", std::process::id()));
        let prepared = CompressedProject::prepare(&tmp, &proj, (42, "single pass")).unwrap();
        let mut raw = Vec::new();
        std::io::Read::read_to_end(&mut flate2::read::GzDecoder::new(&prepared.bytes[..]), &mut raw).unwrap();
        assert_eq!(raw, serde_json::to_vec(&proj).unwrap());
        use std::hash::{DefaultHasher, Hash, Hasher};
        let mut hasher = DefaultHasher::new();
        raw.hash(&mut hasher);
        assert_eq!(hasher.finish(), prepared.json_hash);
        save_project(&tmp, &proj).expect("save project");
        let loaded = load_known_project(&tmp).expect("load project");
        let _ = std::fs::remove_file(&tmp);

        let cols = loaded.colliders.expect("colliders saved");
        assert_eq!(cols.len(), 1);
        assert_eq!(cols[0].bone_index, 2);
        assert_eq!(loaded.props.len(), 2);
        assert_eq!(loaded.props[1], proj.props[1]);
        let store = crate::presets::PresetStore::new(crate::presets::PresetStore::default_root_dir());
        let prop = loaded.props[1].rebuild(&store).unwrap();
        assert_eq!(prop.bone_poses[0].translation, Vec3::X);
        assert_eq!(SavedProp::from(&prop), proj.props[1]);
        let mut legacy = serde_json::to_value(&proj).unwrap();
        let old_prop = legacy["props"][1].as_object_mut().unwrap();
        old_prop.remove("bone_poses");
        old_prop.remove("tracks");
        let legacy: AnimProject = serde_json::from_value(legacy).unwrap();
        let prop = legacy.props[1].rebuild(&store).unwrap();
        assert_eq!(prop.bone_poses, prop.model.skeleton.rest_pose());
        assert!(prop.tracks.is_empty());
        assert_eq!(loaded.props[0].source, PropSource::File(tmp.with_file_name("sword.glb").display().to_string()));
        assert_eq!(loaded.props[0].socket_bone, 5);
        assert!(!loaded.props[0].visible);
        assert_eq!(loaded.props[1].source, PropSource::Builtin(BuiltinPropKind::Shield));
        assert_eq!(loaded.bone_edits, vec![BoneEdit::Remove { name: "twist".into() }]);
        assert_eq!((&loaded.anatomical_joint_limits, &loaded.main_joint_overrides), (&proj.anatomical_joint_limits, &proj.main_joint_overrides));
        assert_eq!(loaded.version, PROJECT_VERSION);
        assert_eq!(loaded.model_path, "test_model.fbx");
        assert_eq!(loaded.stacks.len(), 1);
        assert_eq!(loaded.stacks[0].layers.len(), 1);
        assert_eq!(loaded.stacks[0].layers[0].name, "arm_fix");
        assert!(loaded.stacks[0].layers[0].bone_mask.is_empty());

        // Verify backward compatibility with legacy JSON missing pose_library & bone_mask
        let legacy_json = r#"{"version":1,"model_path":"old.glb","active_stack":0,"stacks":[{"base":{"name":"idle","duration":1.0,"fps":30.0,"tracks":[]},"layers":[{"name":"fix","mode":"Additive","enabled":true,"weight":1.0,"clip":{"name":"layer","duration":1.0,"fps":30.0,"tracks":[]}}],"active_layer":0}]}"#;
        let legacy: AnimProject = serde_json::from_str(legacy_json).expect("legacy json loads");
        assert!(legacy.pose_library.poses.is_empty());
        assert!(legacy.stacks[0].layers[0].bone_mask.is_empty());
        assert!(legacy.colliders.is_none() && legacy.props.is_empty() && legacy.bone_edits.is_empty());
        assert!(legacy.stacks[0].markers.is_empty());
        assert!(legacy.main_joint_overrides.is_empty() && legacy.anatomical_joint_limits.is_empty() && legacy.joint_limits.is_empty());
        // A file with only the older X·Y·Z ranges still reads them.
        let xyz: AnimProject = serde_json::from_str(r#"{"version":2,"model_path":"old.glb","active_stack":null,"stacks":[],"joint_limits":{"calf_l":{"min_deg":[-5,0,0],"max_deg":[140,0,0]}}}"#).expect("xyz json loads");
        assert_eq!(xyz.joint_limits["calf_l"].max_deg, Vec3::new(140.0, 0.0, 0.0));
        assert!(xyz.main_joint_overrides.is_empty() && xyz.anatomical_joint_limits.is_empty());
        // Empty maps are not written, so older versions read new files as before.
        let text = serde_json::to_string(&xyz).unwrap();
        assert!(!text.contains("main_joint_overrides") && !text.contains("anatomical_joint_limits"));

        // Up to 0.3.1 a project held a single prop object.
        let mut old = serde_json::to_value(&proj).unwrap();
        let one = old.as_object_mut().unwrap().remove("props").unwrap()[0].clone();
        old["prop"] = one;
        let old: AnimProject = serde_json::from_value(old).expect("single-prop project loads");
        assert_eq!(old.props.len(), 1);
        assert_eq!(old.props[0].socket_bone, 5);
    }

    #[test]
    fn save_project_rejects_model_prop_case_relative_and_hardlink_targets() {
        let dir = std::env::temp_dir().join(format!(
            "animstudio_save_guard_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let sub = dir.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        let model = dir.join("copy.glb");
        let prop_file = dir.join("sword.glb");
        let model_bytes = b"glTF-model-original-bytes".to_vec();
        let prop_bytes = b"glTF-prop-original-bytes".to_vec();
        std::fs::write(&model, &model_bytes).unwrap();
        std::fs::write(&prop_file, &prop_bytes).unwrap();

        let hardlink_json = dir.join("model_alias.json");
        let hardlink_ok = std::fs::hard_link(&model, &hardlink_json).is_ok();
        let prop_hardlink_json = dir.join("prop_alias.json");
        let prop_hardlink_ok = std::fs::hard_link(&prop_file, &prop_hardlink_json).is_ok();

        let proj = AnimProject {
            version: PROJECT_VERSION,
            model_path: model.display().to_string(),
            active_stack: Some(0),
            stacks: vec![LayerStack::from_base(Clip::new_empty("A", 1.0, 60.0))],
            pose_library: PoseLibrary::default(),
            colliders: None,
            props: vec![SavedProp {
                blade_edge_local: None,
                double_edged: None,
                tip_end: None,
                grip_range: None,
                source: PropSource::File(prop_file.display().to_string()),
                socket_bone: 0,
                local_offset: Transform::IDENTITY,
                grip_local_pos: Vec3::ZERO,
                visible: true,
                bone_poses: Vec::new(),
                tracks: Vec::new(),
                extra_fields: BTreeMap::new(),
            }],
            source_project: None,
            bone_edits: Vec::new(),
            joint_limits: BTreeMap::new(),
            anatomical_joint_limits: BTreeMap::new(),
            main_joint_overrides: BTreeMap::new(),
            extra_fields: BTreeMap::new(),
        };

        let rejected = [
            model.clone(),
            dir.join("COPY.GLB"),
            sub.join("..").join("copy.glb"),
            prop_file.clone(),
            dir.join("out.fbx"),
            dir.join("notes.txt"),
            dir.join(".json"),
            dir.join(".animproj.json"),
            dir.clone(),
        ];
        for bad in &rejected {
            assert!(
                save_project(bad, &proj).is_err(),
                "expected rejection for {}",
                bad.display()
            );
        }
        if hardlink_ok {
            assert!(
                save_project(&hardlink_json, &proj).is_err(),
                "hard link to model with .json extension must be rejected"
            );
        }
        if prop_hardlink_ok {
            assert!(
                save_project(&prop_hardlink_json, &proj).is_err(),
                "hard link to prop with .json extension must be rejected"
            );
        }
        assert_eq!(std::fs::read(&model).unwrap(), model_bytes);
        assert_eq!(std::fs::read(&prop_file).unwrap(), prop_bytes);
        // No temporary files were created during rejected saves.
        for entry in std::fs::read_dir(&dir).unwrap() {
            let name = entry.unwrap().file_name().to_string_lossy().into_owned();
            assert!(!name.ends_with(".tmp"), "unexpected temp file: {name}");
        }

        // Valid project names (including overwrite and compound .glb.animproj.json) succeed.
        for good in [
            dir.join("work.animproj.json"),
            dir.join("work.json"),
            dir.join("copy.glb.animproj.json"),
        ] {
            save_project(&good, &proj).expect("valid project save");
            save_project(&good, &proj).expect("valid project overwrite");
            assert!(load_known_project(&good).is_ok());
        }
        assert_eq!(std::fs::read(&model).unwrap(), model_bytes);
        assert_eq!(std::fs::read(&prop_file).unwrap(), prop_bytes);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn moved_korean_paths_ambiguity_warnings_and_unknown_field_roundtrip() {
        let dir = std::env::temp_dir().join(format!(
            "animstudio_stage2_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let work = dir.join("작업폴더").join("하위");
        let models = dir.join("작업폴더").join("모델");
        std::fs::create_dir_all(&work).unwrap();
        std::fs::create_dir_all(&models).unwrap();
        // Ambiguous candidates: same filename in both sibling folder and moved folder structure.
        let beside = work.join("영웅.glb");
        let in_models = models.join("영웅.glb");
        std::fs::write(&beside, b"beside").unwrap();
        std::fs::write(&in_models, b"models").unwrap();

        let proj_path = work.join("검수.animproj.json");
        let loc = locate_detailed(&proj_path, r"Q:\예전\모델\영웅.glb");
        assert!(loc.moved);
        assert_eq!(loc.ambiguous.len(), 2, "expected both candidates: {:?}", loc.ambiguous);
        assert!(loc.ambiguity_warning("모델", r"Q:\예전\모델\영웅.glb").is_some());

        // Unknown future fields on root, stack, layer, and prop survive load -> save -> load.
        let future_json = serde_json::json!({
            "version": PROJECT_VERSION + 1,
            "model_path": beside.display().to_string(),
            "active_stack": 0,
            "future_root_flag": {"enabled": true, "level": 3},
            "props": [{
                "source": {"File": "없는소품.glb"},
                "socket_bone": 0,
                "local_offset": {"translation": [0.0,0.0,0.0], "rotation": [0.0,0.0,0.0,1.0], "scale": [1.0,1.0,1.0]},
                "grip_local_pos": [0.0,0.0,0.0],
                "visible": true,
                "future_prop_tag": "rune"
            }],
            "stacks": [{
                "base": {"name": "Attack", "duration": 1.0, "fps": 60.0, "tracks": []},
                "layers": [{
                    "name": "Quality: Inertialization",
                    "mode": "Additive",
                    "enabled": true,
                    "weight": 1.0,
                    "clip": {"name": "layer", "duration": 1.0, "fps": 60.0, "tracks": []},
                    "managed_quality": "transition",
                    "managed_quality_params": {"boundary_s": 0.5},
                    "future_layer_meta": {"policy": 99}
                }],
                "active_layer": 0,
                "future_stack_note": "keep-me"
            }]
        });
        std::fs::write(&proj_path, serde_json::to_string_pretty(&future_json).unwrap()).unwrap();

        let load = load_project_detailed(&proj_path).unwrap();
        assert!(load.lost_unknown_fields.is_empty());
        let (loaded, warnings) = (load.project, load.warnings);
        assert!(warnings.iter().any(|w| w.contains("상위 버전")), "{warnings:?}");
        assert!(warnings.iter().any(|w| w.contains("future_root_flag")), "{warnings:?}");
        assert!(loaded.compatibility_warning_for_save().is_some());

        let resaved = work.join("다시저장.animproj.json");
        save_project(&resaved, &loaded).unwrap();
        let raw: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&resaved).unwrap()).unwrap();
        assert_eq!(raw["version"], PROJECT_VERSION + 1);
        assert_eq!(raw["future_root_flag"]["level"], 3);
        assert_eq!(raw["props"][0]["future_prop_tag"], "rune");
        assert_eq!(raw["stacks"][0]["future_stack_note"], "keep-me");
        assert_eq!(raw["stacks"][0]["layers"][0]["future_layer_meta"]["policy"], 99);
        assert_eq!(raw["stacks"][0]["layers"][0]["managed_quality"], "transition");

        // Legacy-compatible copy explicitly strips managed/future fields and reports every loss.
        let (legacy, dropped) = loaded.into_legacy_compatible_copy();
        assert_eq!(legacy.version, PROJECT_VERSION);
        assert!(legacy.extra_fields.is_empty());
        assert!(legacy.stacks[0].layers[0].managed_quality.is_none());
        assert!(legacy.stacks[0].layers[0].managed_quality_params.is_none());
        assert!(dropped.iter().any(|d| d.contains("managed_quality")));
        assert!(dropped.iter().any(|d| d.contains("future_root_flag")));
        assert!(dropped.iter().any(|d| d.contains("future_layer_meta")));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
