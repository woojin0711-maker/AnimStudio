//! Batch per-clip export with naming templates and Anim-Only lightweight mode.

use std::borrow::Cow;
use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::io::{export_bvh, export_fbx, export_glb, export_usda, FbxPreset, LoadError};
use crate::layer::LayerStack;
use crate::mesh::{MeshPrimitive, Model};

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
    /// Write skeleton and animation only. Meshes with morphs stay when the clip has face keys.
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

/// Returns an animation-only clone of `model` when `anim_only` is true: no textures, and only the meshes that have
/// morphs, because face keys can be written nowhere else.
pub fn model_for_export(model: &Model, anim_only: bool) -> Model {
    if !anim_only {
        return model.clone();
    }
    Model {
        name: model.name.clone(),
        skeleton: model.skeleton.clone(),
        primitives: model
            .primitives
            .iter()
            .filter(|p| !p.morph_targets.is_empty())
            .map(|p| MeshPrimitive { material_index: None, ..p.clone() })
            .collect(),
        materials: Vec::new(),
        clips: Vec::new(),
        bounds_min: model.bounds_min,
        bounds_max: model.bounds_max,
    }
}

/// The animation-only model for a file with `stacks`: bones alone unless one of them moves the face.
pub fn anim_only_model(model: &Model, stacks: &[LayerStack]) -> Model {
    let mut out = model_for_export(model, true);
    if stacks.iter().all(|s| s.morph_tracks.values().all(|keys| keys.is_empty())) {
        out.primitives.clear();
    }
    out
}

/// Where a batch puts each clip, worked out before anything is written. The template names files and never a place:
/// joined to `out_dir`, an absolute path or a drive would replace it and `..` would climb out of it.
pub fn batch_files<'a>(out_dir: &Path, character: &str, clips: impl Iterator<Item = &'a str>, cfg: &BatchExportConfig) -> Result<Vec<PathBuf>, LoadError> {
    let char_name = sanitize_filename(character);
    let mut used = HashSet::new();
    clips.enumerate().map(|(idx, clip)| {
        let stem = cfg.template.replace("{char}", &char_name).replace("{clip}", &sanitize_filename(clip));
        let stem = if stem.trim().is_empty() { format!("clip_{idx}") } else { stem };
        let mut parts = Path::new(&stem).components();
        if stem.contains(['/', '\\', ':']) || !matches!((parts.next(), parts.next()), (Some(Component::Normal(_)), None)) {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput,
                format!("template에는 파일 이름만 쓸 수 있습니다. 드라이브나 폴더(/, \\, ..)는 out_dir에 적으세요: {stem}")).into());
        }
        // Clips of the same name each get a file. Windows does not tell upper from lower case.
        let mut name = stem.clone();
        let mut n = 2;
        while !used.insert(name.to_lowercase()) {
            name = format!("{stem}_{n}");
            n += 1;
        }
        Ok(out_dir.join(format!("{name}.{}", cfg.format.ext())))
    }).collect()
}

/// Exports each non-empty `LayerStack` as its own individual file inside `out_dir`.
/// Returns the list of written file paths.
pub fn batch_export_clips(
    out_dir: &Path,
    model: &Model,
    stacks: &[LayerStack],
    cfg: &BatchExportConfig,
) -> Result<Vec<PathBuf>, LoadError> {
    let files = batch_files(out_dir, &model.name, stacks.iter().map(|s| s.base.name.as_str()), cfg)?;
    std::fs::create_dir_all(out_dir)?;

    for (st, file) in stacks.iter().zip(&files) {
        let exp_model = match cfg.anim_only {
            true => Cow::Owned(anim_only_model(model, std::slice::from_ref(st))),
            false => Cow::Borrowed(model),
        };
        match cfg.format {
            BatchExportFormat::Glb => export_glb(file, &exp_model, std::slice::from_ref(st))?,
            BatchExportFormat::FbxUnreal => {
                export_fbx(file, &exp_model, std::slice::from_ref(st), FbxPreset::Unreal)?
            }
            BatchExportFormat::FbxUnity => {
                export_fbx(file, &exp_model, std::slice::from_ref(st), FbxPreset::Unity)?
            }
            BatchExportFormat::Bvh => export_bvh(file, &exp_model.skeleton, st)?,
            BatchExportFormat::Usda => export_usda(file, &exp_model, st, cfg.anim_only)?,
        }
    }
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_template_names_a_file_and_never_a_place() {
        let files = |template: &str| batch_files(Path::new("out"), "Hero", ["Idle", "idle", ".."].into_iter(),
            &BatchExportConfig { format: BatchExportFormat::Bvh, template: template.into(), anim_only: false });
        assert_eq!(files("{char}_{clip}").unwrap(), ["Hero_Idle.bvh", "Hero_idle_2.bvh", "Hero_...bvh"].map(|n| Path::new("out").join(n)));
        assert_eq!(files("").unwrap()[2], Path::new("out").join("clip_2.bvh"));
        for bad in ["C:/x/{clip}", "C:\\x\\{clip}", "C:{clip}", "/x", "\\x", "\\\\server\\share\\x", "../{clip}", "a/{clip}", "a\\b", "./a", "a/", "..", ".", "{clip}", "a:b"] {
            assert!(files(bad).unwrap_err().to_string().contains("template"), "{bad}");
        }
    }
}
