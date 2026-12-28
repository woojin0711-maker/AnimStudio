//! A wide head can pass through the floor while both shaft endpoints clear
//! it. For a rigid prop sample the actual geometry with the socket transform
//! on the baked timeline. Cache vertices only for the duration of one query.
use crate::{mesh::Model, project::SavedProp};
use glam::{Mat4, Vec3};

pub(super) struct Surface {
    pub(super) vertices: Vec<Vec3>,
    pub(super) faces: Vec<[usize; 3]>,
    pub floor: f32,
}

impl Surface {
    pub fn read(model: &Model, saved: &SavedProp, frames: usize) -> Option<Self> {
        if !saved.bone_poses.is_empty() {
            return None;
        }
        let store =
            crate::presets::PresetStore::new(crate::presets::PresetStore::default_root_dir());
        let prop = saved.rebuild(&store).ok()?;
        let count: usize = prop.model.primitives.iter().map(|p| p.vertices.len()).sum();
        // Bound an interactive request for a long clip and a very dense mesh.
        // Return no reading, never a misleading pass from sparse sampling.
        if count.saturating_mul(frames) > 48_000_000 {
            return None;
        }
        let mut vertices = Vec::with_capacity(count);
        let mut faces = Vec::new();
        for mesh in &prop.model.primitives {
            let first = vertices.len();
            for v in &mesh.vertices {
                let p = Vec3::from_array(v.position);
                if !p.is_finite() {
                    return None;
                }
                vertices.push(p);
            }
            for triple in mesh.indices.chunks_exact(3) {
                let ids = [triple[0], triple[1], triple[2]].map(|i| i as usize);
                if ids.iter().any(|i| *i >= mesh.vertices.len()) {
                    return None;
                }
                faces.push(ids.map(|i| first + i));
            }
        }
        (!vertices.is_empty()).then(|| Self {
            vertices,
            faces,
            floor: model.compute_bounds().0.y,
        })
    }

    /// The faces of a weapon that is part of the skin, in the space of its bone.
    pub fn skinned(model: &Model, vertices: Vec<Vec3>, faces: Vec<[usize; 3]>, frames: usize) -> Option<Self> {
        if vertices.len().saturating_mul(frames) > 48_000_000 || faces.is_empty() || vertices.iter().any(|p| !p.is_finite()) {
            return None;
        }
        Some(Self { vertices, faces, floor: model.compute_bounds().0.y })
    }

    pub fn clearance(&self, world: Mat4) -> f32 {
        let y = world.row(1);
        let normal = y.truncate();
        self.vertices
            .iter()
            .map(|p| normal.dot(*p))
            .fold(f32::INFINITY, f32::min)
            + y.w
            - self.floor
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn includes_the_side_of_the_head_and_scaled_offsets() {
        let probe = Surface {
            vertices: vec![Vec3::X, Vec3::NEG_X, Vec3::new(0.8, -0.2, 0.)],
            faces: vec![[0, 1, 2]],
            floor: 0.1,
        };
        let offset = Mat4::from_scale_rotation_translation(
            Vec3::new(1., 2., 1.),
            glam::Quat::IDENTITY,
            Vec3::Y * 0.35,
        );
        assert!((probe.clearance(offset) + 0.15).abs() < 1e-5);
        let flipped = Mat4::from_rotation_x(std::f32::consts::PI);
        assert!((probe.clearance(offset * flipped) - 0.25).abs() < 1e-5);
    }
}
