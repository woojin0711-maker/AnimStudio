use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Deserializer, Serialize};

use glam::Vec3;

use crate::bone_edit::BoneEdit;
use crate::ik::JointLimit;
use crate::io::LoadError;
use crate::layer::LayerStack;
use crate::motion_ops::PropSource;
use crate::physics::BodyCollider;
use crate::pose_tools::PoseLibrary;
use crate::skeleton::Transform;

pub const PROJECT_VERSION: u32 = 1;

/// An attached prop without its mesh: enough to rebuild it from `source` on load.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SavedProp {
    pub source: PropSource,
    pub socket_bone: usize,
    pub local_offset: Transform,
    pub grip_local_pos: Vec3,
    pub visible: bool,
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
        prop.socket_bone = self.socket_bone;
        prop.local_offset = self.local_offset;
        prop.grip_local_pos = self.grip_local_pos;
        prop.visible = self.visible;
        Ok(prop)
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
}

pub fn save_project(path: &Path, project: &AnimProject) -> Result<(), LoadError> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let json = serde_json::to_string_pretty(project)
        .map_err(|e| LoadError::Gltf(format!("프로젝트 직렬화 실패: {e}")))?;
    write_then_rename(path, json.as_bytes())
}

/// Gzip-compressed compact JSON, for autosaves: they are written every few minutes and kept
/// ten deep, and baked layers make a project about 14 times smaller compressed.
/// `load_project` reads these as well.
pub fn save_project_compressed(path: &Path, project: &AnimProject) -> Result<(), LoadError> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    serde_json::to_writer(&mut gz, project)
        .map_err(|e| LoadError::Gltf(format!("프로젝트 직렬화 실패: {e}")))?;
    write_then_rename(path, &gz.finish()?)
}

/// Write then rename, so a crash mid-write never leaves a half-written project behind.
fn write_then_rename(path: &Path, bytes: &[u8]) -> Result<(), LoadError> {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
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
    serde_json::from_str(&text)
        .map_err(|e| LoadError::Gltf(format!("프로젝트 역직렬화 실패: {e}")))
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
            props: Vec::new(),
            source_project: Some("work.animproj.json".to_string()),
            bone_edits: Vec::new(),
        };
        let (dir, pid) = (std::env::temp_dir(), std::process::id());
        let (gz, plain) = (
            dir.join(format!("animstudio_test_{pid}.animproj.json.gz")),
            dir.join(format!("animstudio_test_plain_{pid}.animproj.json")),
        );
        save_project_compressed(&gz, &proj).unwrap();
        save_project(&plain, &proj).unwrap();
        let (gz_len, plain_len) = (std::fs::metadata(&gz).unwrap().len(), std::fs::metadata(&plain).unwrap().len());
        let loaded = load_project(&gz).unwrap();
        let _ = (std::fs::remove_file(&gz), std::fs::remove_file(&plain));
        assert!(gz_len * 4 < plain_len, "compressed {gz_len} vs plain {plain_len}");
        assert_eq!(loaded.source_project.as_deref(), Some("work.animproj.json"));
        // Plain JSON also rounds the last digit of some times, so compare the keys, not the text.
        assert_eq!(loaded.stacks[0].base.tracks[0].rotations.len(), 60);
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
            colliders: Some(vec![BodyCollider {
                bone_index: 2,
                offset: Vec3::ZERO,
                end_offset: Vec3::Y,
                radius: 0.1,
                enabled: true,
            }]),
            props: vec![
                SavedProp {
                    source: PropSource::File("sword.glb".to_string()),
                    socket_bone: 5,
                    local_offset: Transform::IDENTITY,
                    grip_local_pos: Vec3::new(0.0, -0.1, 0.0),
                    visible: false,
                },
                SavedProp {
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
        assert_eq!(loaded.props[0].source, PropSource::File("sword.glb".to_string()));
        assert_eq!(loaded.props[0].socket_bone, 5);
        assert!(!loaded.props[0].visible);
        assert_eq!(loaded.props[1].source, PropSource::Builtin(BuiltinPropKind::Shield));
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
        assert!(legacy.colliders.is_none() && legacy.props.is_empty() && legacy.bone_edits.is_empty());
        assert!(legacy.stacks[0].markers.is_empty());

        // Up to 0.3.1 a project held a single prop object.
        let mut old = serde_json::to_value(&proj).unwrap();
        let one = old.as_object_mut().unwrap().remove("props").unwrap()[0].clone();
        old["prop"] = one;
        let old: AnimProject = serde_json::from_value(old).expect("single-prop project loads");
        assert_eq!(old.props.len(), 1);
        assert_eq!(old.props[0].socket_bone, 5);
    }
}
