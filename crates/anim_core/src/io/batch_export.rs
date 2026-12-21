//! Batch per-clip export with naming templates and Anim-Only lightweight mode.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::io::{export_bvh, export_fbx, export_glb, export_usda, FbxPreset, LoadError};
use crate::layer::LayerStack;
use crate::mesh::Model;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BatchExportFormat {
    Glb,
    FbxUnreal,
    FbxUnity,
    Bvh,
    Usda,
}

impl BatchExportFormat {
    pub fn ext(self) -> &'static str {
        match self {
            Self::Glb => "glb",
            Self::FbxUnreal | Self::FbxUnity => "fbx",
            Self::Bvh => "bvh",
            Self::Usda => "usda",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Glb => "GLB",
            Self::FbxUnreal => "FBX (Unreal)",
            Self::FbxUnity => "FBX (Unity)",
            Self::Bvh => "BVH (Mocap)",
            Self::Usda => "USDA (OpenUSD)",
        }
    }
}

#[derive(Debug, Clone)]
pub struct BatchExportConfig {
    pub format: BatchExportFormat,
    /// Filename template supporting `{char}` and `{clip}` (without extension).
    pub template: String,
    /// Strip mesh geometry and textures so output contains skeleton + animation only.
    pub anim_only: bool,
}

impl Default for BatchExportConfig {
    fn default() -> Self {
        Self {
            format: BatchExportFormat::Glb,
            template: "{char}_{clip}".to_string(),
            anim_only: false,
        }
    }
}

pub(super) fn sanitize_filename(s: &str) -> String {
    let cleaned: String = s
        .chars()
        .map(|c| {
            if matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
                '_'
            } else {
                c
            }
        })
        .collect();
    if cleaned.trim().is_empty() {
        "clip".to_string()
    } else {
        cleaned.trim().to_string()
    }
}

/// Returns an animation-only clone of `model` (zero mesh primitives or textures) when `anim_only` is true.
pub fn model_for_export(model: &Model, anim_only: bool) -> Model {
    if !anim_only {
        return model.clone();
    }
    Model {
        name: model.name.clone(),
        skeleton: model.skeleton.clone(),
        primitives: Vec::new(),
        materials: Vec::new(),
        clips: Vec::new(),
        bounds_min: model.bounds_min,
        bounds_max: model.bounds_max,
    }
}

/// Exports each non-empty `LayerStack` as its own individual file inside `out_dir`.
/// Returns the list of written file paths.
pub fn batch_export_clips(
    out_dir: &Path,
    model: &Model,
    stacks: &[LayerStack],
    cfg: &BatchExportConfig,
) -> Result<Vec<PathBuf>, LoadError> {
    std::fs::create_dir_all(out_dir)?;
    let exp_model = model_for_export(model, cfg.anim_only);
    let char_name = sanitize_filename(&model.name);
    let mut written = Vec::new();

    for (idx, st) in stacks.iter().enumerate() {
        let clip_name = sanitize_filename(&st.base.name);
        let stem = cfg
            .template
            .replace("{char}", &char_name)
            .replace("{clip}", &clip_name);
        let stem = if stem.trim().is_empty() {
            format!("clip_{idx}")
        } else {
            stem
        };
        let file = out_dir.join(format!("{stem}.{}", cfg.format.ext()));
        match cfg.format {
            BatchExportFormat::Glb => export_glb(&file, &exp_model, std::slice::from_ref(st))?,
            BatchExportFormat::FbxUnreal => {
                export_fbx(&file, &exp_model, std::slice::from_ref(st), FbxPreset::Unreal)?
            }
            BatchExportFormat::FbxUnity => {
                export_fbx(&file, &exp_model, std::slice::from_ref(st), FbxPreset::Unity)?
            }
            BatchExportFormat::Bvh => export_bvh(&file, &exp_model.skeleton, st)?,
            BatchExportFormat::Usda => export_usda(&file, &exp_model, st, cfg.anim_only)?,
        }
        written.push(file);
    }
    Ok(written)
}
