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
use crate::pose_tools::find_pelvis_or_root_bone;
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
    // The pelvis and everything above it move the whole body, however deep the pelvis sits
    // (Unreal files have armature > root > pelvis).
    let mut body_movers = Vec::new();
    let mut cur = find_pelvis_or_root_bone(skeleton);
    while let Some(b) = cur {
        body_movers.push(b);
        cur = skeleton.bones[b].parent;
    }
    for clip in clips {
        for track in &mut clip.tracks {
            let Some(bone) = skeleton.bones.get(track.bone_index) else {
                continue;
            };
            if bone.parent.is_some() && !body_movers.contains(&track.bone_index) {
                track.translations.clear();
            }
            track.scales.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clip::Track;
    use glam::Vec3;

    #[test]
    fn pelvis_below_armature_and_root_keeps_its_translation() {
        let skel = crate::ik::tests::humanoid_skeleton(); // Armature > root > pelvis > spine_01
        let mut clip = Clip::new_empty("c", 1.0, 30.0);
        for b in 0..4 {
            let mut t = Track::new(b);
            t.translations = vec![(0.0, Vec3::Y)];
            clip.tracks.push(t);
        }
        let mut clips = vec![clip];
        prune_external_track_offsets(&mut clips, &skel);
        let kept: Vec<bool> = clips[0].tracks.iter().map(|t| !t.translations.is_empty()).collect();
        assert_eq!(kept, [true, true, true, false]);
    }
}
