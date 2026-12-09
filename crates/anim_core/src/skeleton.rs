use glam::{Mat4, Quat, Vec3};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Transform {
    pub translation: Vec3,
    pub rotation: Quat,
    pub scale: Vec3,
}

impl Transform {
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
