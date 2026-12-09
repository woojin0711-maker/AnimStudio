pub mod fbx_loader;
pub mod gltf_loader;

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

    match ext.as_str() {
        "glb" | "gltf" => gltf_loader::load_gltf_clips(path, skeleton),
        "fbx" => fbx_loader::load_fbx_clips(path, skeleton),
        _ => Err(LoadError::UnsupportedFormat(ext)),
    }
}
