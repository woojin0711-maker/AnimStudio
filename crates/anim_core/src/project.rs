use std::path::Path;

use serde::{Deserialize, Serialize};

use glam::Vec3;

use crate::bone_edit::BoneEdit;
use crate::io::LoadError;
use crate::layer::LayerStack;
use crate::motion_ops::PropSource;
use crate::physics::BodyCollider;
use crate::pose_tools::PoseLibrary;
use crate::skeleton::Transform;

pub const PROJECT_VERSION: u32 = 1;

/// An attached prop without its mesh: enough to rebuild it from `source` on load.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedProp {
    pub source: PropSource,
    pub socket_bone: usize,
    pub local_offset: Transform,
    pub grip_local_pos: Vec3,
    pub visible: bool,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prop: Option<SavedProp>,
    /// Only set in autosave files: the project the user was editing, so recovery saves back there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_project: Option<String>,
    /// Added/removed bones, replayed on the model file at load. `stacks` already use the edited indices.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bone_edits: Vec<BoneEdit>,
}

pub fn save_project(path: &Path, project: &AnimProject) -> Result<(), LoadError> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let json = serde_json::to_string_pretty(project)
        .map_err(|e| LoadError::Gltf(format!("프로젝트 직렬화 실패: {e}")))?;
    // Write then rename, so a crash mid-write never leaves a half-written project behind.
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    std::fs::write(&tmp, json)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

pub fn load_project(path: &Path) -> Result<AnimProject, LoadError> {
    if !path.exists() {
        return Err(LoadError::NotFound(path.display().to_string()));
    }
    let text = std::fs::read_to_string(path)?;
    serde_json::from_str(&text)
        .map_err(|e| LoadError::Gltf(format!("프로젝트 역직렬화 실패: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clip::Clip;
    use crate::layer::LayerMode;
    use crate::skeleton::Transform;
    use glam::{Quat, Vec3};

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
            colliders: Some(vec![BodyCollider {
                bone_index: 2,
                offset: Vec3::ZERO,
                end_offset: Vec3::Y,
                radius: 0.1,
                enabled: true,
            }]),
            prop: Some(SavedProp {
                source: PropSource::File("sword.glb".to_string()),
                socket_bone: 5,
                local_offset: Transform::IDENTITY,
                grip_local_pos: Vec3::new(0.0, -0.1, 0.0),
                visible: false,
            }),
            source_project: None,
            bone_edits: vec![BoneEdit::Remove { name: "twist".into() }],
        };

        let tmp = std::env::temp_dir().join("animstudio_test_roundtrip.animproj.json");
        save_project(&tmp, &proj).expect("save project");
        let loaded = load_project(&tmp).expect("load project");
        let _ = std::fs::remove_file(&tmp);

        let cols = loaded.colliders.expect("colliders saved");
        assert_eq!(cols.len(), 1);
        assert_eq!(cols[0].bone_index, 2);
        let prop = loaded.prop.expect("prop saved");
        assert_eq!(prop.source, PropSource::File("sword.glb".to_string()));
        assert_eq!(prop.socket_bone, 5);
        assert!(!prop.visible);
        assert_eq!(loaded.bone_edits, vec![BoneEdit::Remove { name: "twist".into() }]);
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
        assert!(legacy.colliders.is_none() && legacy.prop.is_none() && legacy.bone_edits.is_empty());
        assert!(legacy.stacks[0].markers.is_empty());
    }
}
