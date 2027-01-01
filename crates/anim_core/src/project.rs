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
        }
    }
}

impl SavedProp {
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
}

impl AnimProject {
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
    validate_no_asset_collision(path, project, &[])?;
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let json = serde_json::to_vec(project).map_err(|e| LoadError::Gltf(format!("프로젝트 직렬화 실패: {e}")))?;
    check_reads_back(&json)?;
    use std::io::Write;
    let mut gz = flate2::GzBuilder::new()
        .comment(format!("{} {}", work.0, work.1))
        .write(Vec::new(), flate2::Compression::fast());
    gz.write_all(&json)?;
    write_then_rename(path, &gz.finish()?)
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

/// Where a file named in a project is. When the project's folder was moved or copied with everything in it, the
/// written path is gone, but the file lies where it lay as seen from the project.
pub fn locate(project: &Path, file: &str) -> PathBuf {
    let dir = project.parent().unwrap_or(Path::new(""));
    let named = dir.join(file);
    if named.exists() {
        return named;
    }
    let parts: Vec<_> = named.components().collect();
    let last = |n: usize| parts[parts.len().saturating_sub(n)..].iter().collect::<PathBuf>();
    let above = dir.ancestors().take(4).flat_map(|up| [up.join(last(2)), up.join(last(3))]);
    std::iter::once(dir.join(last(1))).chain(above).find(|p| p.is_file()).unwrap_or(named)
}

pub fn load_project(path: &Path) -> Result<AnimProject, LoadError> {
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
    for prop in &mut project.props {
        if let PropSource::File(file) = &mut prop.source {
            let found = locate(path, file);
            if found.exists() {
                *file = found.display().to_string();
            }
        }
    }
    Ok(project)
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
        };
        let (dir, pid) = (std::env::temp_dir(), std::process::id());
        let (gz, plain) = (
            dir.join(format!("animstudio_test_{pid}.animproj.json.gz")),
            dir.join(format!("animstudio_test_plain_{pid}.animproj.json")),
        );
        save_project_compressed(&gz, &proj, (7, r"D:\내 작업\hero.glb")).unwrap();
        save_project(&plain, &proj).unwrap();
        let (gz_len, plain_len) = (std::fs::metadata(&gz).unwrap().len(), std::fs::metadata(&plain).unwrap().len());
        let loaded = load_project(&gz).unwrap();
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
                },
            ],
            source_project: None,
            bone_edits: vec![BoneEdit::Remove { name: "twist".into() }],
        };

        let tmp = std::env::temp_dir().join(format!("animstudio_test_roundtrip_{}.animproj.json", std::process::id()));
        save_project(&tmp, &proj).expect("save project");
        let loaded = load_project(&tmp).expect("load project");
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
        assert_eq!(loaded.props[0].source, PropSource::File("sword.glb".to_string()));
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
            }],
            source_project: None,
            bone_edits: Vec::new(),
            joint_limits: BTreeMap::new(),
            anatomical_joint_limits: BTreeMap::new(),
            main_joint_overrides: BTreeMap::new(),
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
            assert!(load_project(&good).is_ok());
        }
        assert_eq!(std::fs::read(&model).unwrap(), model_bytes);
        assert_eq!(std::fs::read(&prop_file).unwrap(), prop_bytes);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
