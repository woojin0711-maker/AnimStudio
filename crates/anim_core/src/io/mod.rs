pub mod batch_export;
pub mod bvh_io;
pub mod fbx_exporter;
pub mod fbx_loader;
mod fbx_writer;
pub mod glb_exporter;
pub mod gltf_loader;
pub mod staged;
pub mod usd_exporter;

pub use batch_export::{anim_only_model, batch_export_clips, batch_files, model_for_export, BatchExportConfig, BatchExportFormat};
pub use bvh_io::{export_bvh, load_bvh};
pub use fbx_exporter::{export_fbx, FbxPreset};
pub use glb_exporter::export_glb;
pub use usd_exporter::export_usda;

use glam::Vec3;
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
    #[error("그 파일의 본 {theirs}개 중 {shared}개만 이름이 맞아 클립을 넣지 않았습니다. 본 이름 체계가 다른 파일이니 리타게팅(retarget_anim)으로 가져오세요.")]
    OtherNames { theirs: usize, shared: usize },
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

    let mut model = match ext.as_str() {
        "glb" | "gltf" => gltf_loader::load_gltf(path),
        "fbx" => fbx_loader::load_fbx(path),
        "bvh" => bvh_io::load_bvh(path),
        _ => Err(LoadError::UnsupportedFormat(ext)),
    }?;
    name_clips(&mut model.clips, path, false);
    Ok(model)
}

/// Calls a clip by its own name, without the object in front of it (`Armature|Walk`). Many exporters give every clip
/// the same name ("Scene", "mixamo.com"); the file's name says more than that. So it does for a file that is one clip.
pub(crate) fn name_clips(clips: &mut [Clip], path: &Path, clip_file: bool) {
    let file = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let alone = clips.len() == 1;
    for clip in clips {
        let layer = |p: &&str| !matches!(*p, "Layer0" | "BaseLayer" | "Base Layer");
        let own = clip.name.split('|').filter(layer).next_back().unwrap_or(&clip.name).trim().to_string();
        let low = own.to_ascii_lowercase();
        let says_nothing = matches!(low.as_str(), "" | "scene" | "mixamo.com" | "unreal take" | "animation")
            || ["take 0", "take_", "anim_"].iter().any(|p| low.strip_prefix(p).is_some_and(|n| n.parse::<u32>().is_ok()));
        clip.name = if alone && (clip_file || says_nothing) && !file.is_empty() { file.clone() } else { own };
    }
}

/// How many bones the file has, and how many of them `skeleton` knows by name.
fn shared_bones(path: &Path, skeleton: &Skeleton) -> Result<(usize, usize), LoadError> {
    let theirs = load_model(path)?.skeleton.bones;
    Ok((theirs.len(), theirs.iter().filter(|b| skeleton.find_bone_by_name(&b.name).is_some()).count()))
}

/// Set when most bones of the file go by other names here: their keys are left out without a word.
pub fn names_warning(path: &Path, skeleton: &Skeleton) -> Option<String> {
    let (theirs, shared) = shared_bones(path, skeleton).ok()?;
    let other = shared * 2 < theirs;
    other.then(|| format!("그 파일의 본 {theirs}개 중 {shared}개만 이름이 맞았습니다. 본 이름 체계가 다른 파일이면 리타게팅(retarget_anim)으로 가져오세요."))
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
        "bvh" => {
            let bvh_model = bvh_io::load_bvh(path)?;
            crate::motion_ops::retarget_clips_exact_or_auto(&bvh_model, skeleton)
        }
        _ => return Err(LoadError::UnsupportedFormat(ext)),
    };
    // Hardly any bone has a key: either a clip for a few bones, or a file that names its bones
    // another way and shares one by chance ("head"). Only the second is useless.
    let keyed: std::collections::HashSet<usize> = clips.iter().flat_map(|c| &c.tracks).map(|t| t.bone_index).collect();
    // A clip of nothing but expressions needs no bones.
    let face = clips.iter().any(|c| !c.morph_tracks.is_empty());
    if !clips.is_empty() && !face && keyed.len() * 10 < skeleton.bones.len() {
        let (theirs, shared) = shared_bones(path, skeleton)?;
        if shared * 10 < theirs {
            return Err(LoadError::OtherNames { theirs, shared });
        }
    }
    prune_external_track_offsets(&mut clips, skeleton);
    name_clips(&mut clips, path, true);
    Ok(clips)
}

/// Preserves target skeleton bone lengths when applying clips loaded from another file: keeps translations only for
/// root/pelvis bones, and drops child translations/scales. A clip made on this very body keeps the ones that move (a
/// tongue that comes out, a belly that breathes).
fn prune_external_track_offsets(clips: &mut [Clip], skeleton: &Skeleton) {
    // The pelvis and everything above it move the whole body, however deep the pelvis sits
    // (Unreal files have armature > root > pelvis).
    let mut body_movers = Vec::new();
    let mut cur = find_pelvis_or_root_bone(skeleton);
    while let Some(b) = cur {
        body_movers.push(b);
        cur = skeleton.bones[b].parent;
    }
    let part = |b: usize| skeleton.bones[b].parent.is_some() && !body_movers.contains(&b);
    let length = |b: usize| skeleton.bones[b].rest_local.translation.length();
    let parts: Vec<usize> = (0..skeleton.bones.len()).filter(|&b| part(b)).collect();
    let mean = parts.iter().map(|&b| length(b)).sum::<f32>() / parts.len().max(1) as f32;
    let off_rest = |b: usize, at: Vec3| at.distance(skeleton.bones[b].rest_local.translation) > 0.005 * length(b).max(mean);
    for clip in clips {
        let starts: Vec<bool> = clip
            .tracks
            .iter()
            .filter(|t| part(t.bone_index))
            .filter_map(|t| Some(!off_rest(t.bone_index, t.translations.first()?.1)))
            .collect();
        let this_body = !starts.is_empty() && starts.iter().filter(|&&s| s).count() * 10 >= starts.len() * 8;
        for track in &mut clip.tracks {
            let b = track.bone_index;
            if part(b) && !(this_body && track.translations.iter().any(|k| off_rest(b, k.1))) {
                track.translations.clear();
            }
            // Above the hips a scale is the file's unit, unless it changes.
            let usual = match track.scales.first() {
                Some(first) if !part(b) => first.1,
                _ => skeleton.bones[b].rest_local.scale,
            };
            if !(this_body && track.scales.iter().any(|k| k.1.distance(usual) > 1e-3)) {
                track.scales.clear();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clip::Track;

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

    #[test]
    fn a_clip_of_the_same_body_keeps_what_stretches() {
        let skel = crate::ik::tests::humanoid_skeleton();
        let head = skel.find_bone_by_name("head").unwrap();
        let mut clip = Clip::new_empty("c", 1.0, 30.0);
        for (b, bone) in skel.bones.iter().enumerate() {
            let at = bone.rest_local.translation;
            let mut t = Track::new(b);
            t.translations = vec![(0.0, at), (1.0, if b == head { at * 1.5 } else { at })];
            t.scales = vec![(0.0, Vec3::ONE), (1.0, Vec3::splat(if b == head { 1.2 } else { 1.0 }))];
            clip.tracks.push(t);
        }
        // The same clip from a body built a tenth bigger: its lengths are not ours.
        let mut other = clip.clone();
        for t in &mut other.tracks {
            t.translations.iter_mut().for_each(|k| k.1 *= 1.1);
        }
        let mut clips = vec![clip, other];
        prune_external_track_offsets(&mut clips, &skel);
        let kept = |c: &Clip| -> Vec<usize> { c.tracks.iter().filter(|t| !t.scales.is_empty()).map(|t| t.bone_index).collect() };
        assert_eq!(kept(&clips[0]), [head]);
        assert_eq!(clips[0].tracks[head].translations.len(), 2);
        assert!(kept(&clips[1]).is_empty() && clips[1].tracks[head].translations.is_empty());
    }

    #[test]
    fn clips_are_called_by_what_tells_them_apart() {
        let named = |names: &[&str], clip_file: bool| -> Vec<String> {
            let mut clips: Vec<Clip> = names.iter().map(|n| Clip::new_empty(*n, 1.0, 30.0)).collect();
            name_clips(&mut clips, Path::new("x/Run_Fast.fbx"), clip_file);
            clips.into_iter().map(|c| c.name).collect()
        };
        assert_eq!(named(&["Armature|mixamo.com|Layer0"], true), ["Run_Fast"]);
        assert_eq!(named(&["Scene"], false), ["Run_Fast"]);
        assert_eq!(named(&["Armature|Walk"], false), ["Walk"]);
        assert_eq!(named(&["Armature|Walk", "Take 001"], true), ["Walk", "Take 001"]);
    }
}
