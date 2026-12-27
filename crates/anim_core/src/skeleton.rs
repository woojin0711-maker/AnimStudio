use std::collections::HashMap;

use glam::{Mat4, Quat, Vec3};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Transform {
    pub translation: Vec3,
    pub rotation: Quat,
    pub scale: Vec3,
}

impl Transform {
    pub fn same_pose(self, other: Self) -> bool {
        self.translation.abs_diff_eq(other.translation, 1e-6)
            && self.scale.abs_diff_eq(other.scale, 1e-6)
            && self.rotation.normalize().dot(other.rotation.normalize()).abs() >= 1.0 - 1e-6
    }

    pub const IDENTITY: Self = Self {
        translation: Vec3::ZERO,
        rotation: Quat::IDENTITY,
        scale: Vec3::ONE,
    };

    pub fn new(translation: Vec3, rotation: Quat, scale: Vec3) -> Self {
        Self {
            translation,
            rotation: rotation.normalize(),
            scale,
        }
    }

    pub fn to_mat4(self) -> Mat4 {
        Mat4::from_scale_rotation_translation(self.scale, self.rotation.normalize(), self.translation)
    }

    pub fn from_mat4_or_identity(m: Mat4) -> Self {
        if !m.is_finite() {
            return Self::IDENTITY;
        }
        let (scale, rotation, translation) = m.to_scale_rotation_translation();
        if !scale.is_finite() || !rotation.is_finite() || !translation.is_finite() {
            return Self::IDENTITY;
        }
        Self {
            translation,
            rotation: rotation.normalize(),
            scale,
        }
    }
}

impl Default for Transform {
    fn default() -> Self {
        Self::IDENTITY
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Bone {
    pub name: String,
    /// Parent bone index. Invariant: if `Some(p)`, then `p < self_index` (topological order).
    pub parent: Option<usize>,
    pub rest_local: Transform,
    pub inverse_bind: Mat4,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Skeleton {
    /// Local axes are still in the source FBX frames, even if its scene was turned to Y-up.
    #[serde(default)]
    pub fbx_frames: bool,
    pub bones: Vec<Bone>,
}

impl Skeleton {
    pub fn rest_pose(&self) -> Vec<Transform> {
        self.bones.iter().map(|b| b.rest_local).collect()
    }

    /// Computes world matrices assuming `bones` are stored in topological order (`parent < i`).
    pub fn compute_world_matrices(&self, local_poses: &[Transform]) -> Vec<Mat4> {
        let mut world = Vec::with_capacity(self.bones.len());
        for (i, bone) in self.bones.iter().enumerate() {
            let local = local_poses.get(i).copied().unwrap_or(bone.rest_local).to_mat4();
            let w = match bone.parent {
                Some(p) if p < i => world[p] * local,
                _ => local,
            };
            world.push(w);
        }
        world
    }

    /// Puts the skeleton at rest in the pose its skin was bound in, if it was saved in another one. Blender, Maya and Max
    /// write the frame they stand at as the bones' own transforms, and only the skin still knows how the character stands.
    /// A bone that is not in `inverse_binds`, such as a weapon, goes along with its parent.
    pub fn rest_as_bound(&mut self, inverse_binds: &HashMap<usize, Mat4>) {
        let bind: Vec<Option<Mat4>> = (0..self.bones.len()).map(|i| inverse_binds.get(&i).map(|m| m.inverse())).collect();
        // Joint against joint, so a character that was moved as a whole after its skin was bound is not taken for a posed one.
        let posed = self.bones.iter().zip(&bind).any(|(bone, at_bind)| {
            let (Some(at_bind), Some(parent)) = (at_bind, bone.parent.and_then(|p| bind[p])) else { return false };
            let saved = parent * bone.rest_local.to_mat4();
            saved.w_axis.distance(at_bind.w_axis) > 1e-3
                || (0..3).any(|k| saved.col(k).distance(at_bind.col(k)) > 0.01 * at_bind.col(k).length())
        });
        if !posed {
            return;
        }
        let mut world: Vec<Mat4> = Vec::with_capacity(self.bones.len());
        for (bone, at_bind) in self.bones.iter_mut().zip(bind) {
            let parent = bone.parent.map_or(Mat4::IDENTITY, |p| world[p]);
            if let Some(at_bind) = at_bind {
                bone.rest_local = Transform::from_mat4_or_identity(parent.inverse() * at_bind);
            }
            let at_rest = parent * bone.rest_local.to_mat4();
            if at_bind.is_none() {
                bone.inverse_bind = at_rest.inverse();
            }
            world.push(at_rest);
        }
    }

    /// Computes `world[i] * inverse_bind[i]` for GPU skinning.
    pub fn compute_skin_matrices(&self, local_poses: &[Transform]) -> Vec<Mat4> {
        let world = self.compute_world_matrices(local_poses);
        world
            .into_iter()
            .zip(self.bones.iter())
            .map(|(w, b)| w * b.inverse_bind)
            .collect()
    }

    pub fn find_bone_by_name(&self, name: &str) -> Option<usize> {
        if let Some(idx) = self.bones.iter().position(|b| b.name == name) {
            return Some(idx);
        }
        let target_norm = strip_bone_namespace(name);
        if let Some(idx) = self
            .bones
            .iter()
            .position(|b| strip_bone_namespace(&b.name) == target_norm)
        {
            return Some(idx);
        }
        let target_lower = target_norm.to_ascii_lowercase();
        self.bones
            .iter()
            .position(|b| strip_bone_namespace(&b.name).to_ascii_lowercase() == target_lower)
    }
}

fn strip_bone_namespace(name: &str) -> &str {
    let after_colon = name.rsplit(':').next().unwrap_or(name);
    after_colon.rsplit('|').next().unwrap_or(after_colon)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_skeleton_saved_in_a_motion_rests_as_its_skin_was_bound() {
        let bone = |name: &str, parent, at: Vec3| Bone {
            name: name.into(),
            parent,
            rest_local: Transform::new(at, Quat::IDENTITY, Vec3::ONE),
            inverse_bind: Mat4::IDENTITY,
        };
        let skel = Skeleton {
            fbx_frames: false,
            bones: vec![bone("root", None, Vec3::ZERO), bone("hip", Some(0), Vec3::Y), bone("hand", Some(1), Vec3::X), bone("sword", Some(2), Vec3::Z)],
        };
        let bound = skel.compute_world_matrices(&skel.rest_pose());
        let binds: HashMap<usize, Mat4> = (0..3).map(|i| (i, bound[i].inverse())).collect();

        let mut posed = skel.clone();
        posed.bones[1].rest_local.rotation = Quat::from_rotation_z(1.0);
        posed.bones[2].rest_local.rotation = Quat::from_rotation_x(0.5);
        posed.rest_as_bound(&binds);
        let world = posed.compute_world_matrices(&posed.rest_pose());
        for (i, (got, want)) in world.iter().zip(&bound).enumerate() {
            assert!(got.abs_diff_eq(*want, 1e-5), "{}: {got} instead of {want}", posed.bones[i].name);
        }
        assert!((world[3] * posed.bones[3].inverse_bind).abs_diff_eq(Mat4::IDENTITY, 1e-5), "the sword has to stay whole in the hand");

        let mut moved = skel.clone();
        moved.bones[0].rest_local.translation = Vec3::X * 3.0;
        let before = moved.rest_pose();
        moved.rest_as_bound(&binds);
        assert_eq!(moved.rest_pose(), before, "a character that only stands elsewhere keeps its place");
    }

    #[test]
    fn skeleton_fk_and_bind_identity() {
        let root_local = Transform::new(Vec3::new(0.0, 1.0, 0.0), Quat::IDENTITY, Vec3::ONE);
        let child_local = Transform::new(
            Vec3::new(0.5, 0.0, 0.0),
            Quat::from_rotation_z(std::f32::consts::FRAC_PI_2),
            Vec3::ONE,
        );
        let leaf_local = Transform::new(Vec3::new(0.0, 0.3, 0.0), Quat::IDENTITY, Vec3::ONE);

        let root_w = root_local.to_mat4();
        let child_w = root_w * child_local.to_mat4();
        let leaf_w = child_w * leaf_local.to_mat4();

        let skel = Skeleton {
            fbx_frames: false,
            bones: vec![
                Bone {
                    name: "root".into(),
                    parent: None,
                    rest_local: root_local,
                    inverse_bind: root_w.inverse(),
                },
                Bone {
                    name: "child".into(),
                    parent: Some(0),
                    rest_local: child_local,
                    inverse_bind: child_w.inverse(),
                },
                Bone {
                    name: "leaf".into(),
                    parent: Some(1),
                    rest_local: leaf_local,
                    inverse_bind: leaf_w.inverse(),
                },
            ],
        };

        let rest = skel.rest_pose();
        let world = skel.compute_world_matrices(&rest);
        assert!((world[2].transform_point3(Vec3::ZERO) - Vec3::new(0.2, 1.0, 0.0)).length() < 1e-5);

        let skin = skel.compute_skin_matrices(&rest);
        for m in skin {
            let diff = (m - Mat4::IDENTITY).to_cols_array().iter().map(|v| v.abs()).fold(0.0_f32, f32::max);
            assert!(diff < 1e-5, "skin matrix not identity: max diff {diff}");
        }
    }
}
