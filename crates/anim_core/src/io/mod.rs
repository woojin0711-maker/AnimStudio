pub mod fbx_exporter;
pub mod fbx_loader;
pub mod glb_exporter;
pub mod gltf_loader;

pub use fbx_exporter::{export_fbx, FbxPreset};
pub use glb_exporter::export_glb;

use std::path::Path;
use thiserror::Error;

use crate::clip::Clip;
use crate::mesh::Model;
use crate::skeleton::Skeleton;

#[derive(Debug, Error)]
pub enum LoadError {
    #[error("파일을 찾을 수 없습니다: {0}")]
    NotFound(String),
    #[error("지원하지 않는 파일 형식입니다: {0}")]
    UnsupportedFormat(String),
    #[error("glTF/GLB 로드 실패: {0}")]
    Gltf(String),
    #[error("FBX 로드 실패: {0}")]
    Fbx(String),
    #[error("I/O 오류: {0}")]
    Io(#[from] std::io::Error),
}

pub fn load_model(path: &Path) -> Result<Model, LoadError> {
    if !path.exists() {
        return Err(LoadError::NotFound(path.display().to_string()));
    }
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    match ext.as_str() {
        "glb" | "gltf" => gltf_loader::load_gltf(path),
        "fbx" => fbx_loader::load_fbx(path),
        _ => Err(LoadError::UnsupportedFormat(ext)),
    }
}

pub fn load_clips_for_skeleton(path: &Path, skeleton: &Skeleton) -> Result<Vec<Clip>, LoadError> {
    if !path.exists() {
        return Err(LoadError::NotFound(path.display().to_string()));
    }
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    let mut clips = match ext.as_str() {
        "glb" | "gltf" => gltf_loader::load_gltf_clips(path, skeleton)?,
        "fbx" => fbx_loader::load_fbx_clips(path, skeleton)?,
        _ => return Err(LoadError::UnsupportedFormat(ext)),
    };
    prune_external_track_offsets(&mut clips, skeleton);
    Ok(clips)
}

/// Preserves target skeleton bone lengths when applying clips loaded from another file:
/// keeps translations only for root/pelvis bones, and drops child translations/scales.
fn prune_external_track_offsets(clips: &mut [Clip], skeleton: &Skeleton) {
    for clip in clips {
        for track in &mut clip.tracks {
            let Some(bone) = skeleton.bones.get(track.bone_index) else {
                continue;
            };
            let name_l = bone.name.to_ascii_lowercase();
            let is_root_or_pelvis = bone.parent.is_none()
                || (bone.parent.and_then(|p| skeleton.bones.get(p)).is_some_and(|pb| pb.parent.is_none())
                    && (name_l.contains("pelvis") || name_l.contains("hips") || name_l == "root"));
            if !is_root_or_pelvis {
                track.translations.clear();
            }
            track.scales.clear();
        }
    }
}
