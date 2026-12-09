use bytemuck::{Pod, Zeroable};
use glam::{Mat4, Vec3};

use crate::clip::Clip;
use crate::skeleton::Skeleton;

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
pub struct SkinnedVertex {
    pub position: [f32; 3],
    pub normal: [f32; 3],
    pub uv: [f32; 2],
    pub joints: [u32; 4],
    pub weights: [f32; 4],
}

#[derive(Debug, Clone)]
pub struct TextureData {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct Material {
    pub name: String,
    pub base_color: [f32; 4],
    pub base_color_texture: Option<TextureData>,
}

#[derive(Debug, Clone)]
pub struct MeshPrimitive {
    pub name: String,
    pub vertices: Vec<SkinnedVertex>,
    pub indices: Vec<u32>,
    pub material_index: Option<usize>,
}

#[derive(Debug, Clone)]
pub struct Model {
    pub name: String,
    pub skeleton: Skeleton,
    pub primitives: Vec<MeshPrimitive>,
    pub materials: Vec<Material>,
    pub clips: Vec<Clip>,
    pub bounds_min: Vec3,
    pub bounds_max: Vec3,
}

impl Model {
    pub fn total_vertices(&self) -> usize {
        self.primitives.iter().map(|p| p.vertices.len()).sum()
    }

    pub fn total_triangles(&self) -> usize {
        self.primitives.iter().map(|p| p.indices.len() / 3).sum()
    }

    pub fn compute_bounds(&self) -> (Vec3, Vec3) {
        let mut min = Vec3::splat(f32::INFINITY);
        let mut max = Vec3::splat(f32::NEG_INFINITY);
        for prim in &self.primitives {
            for v in &prim.vertices {
                let p = Vec3::from(v.position);
                if p.is_finite() {
                    min = min.min(p);
                    max = max.max(p);
                }
            }
        }
        if !min.is_finite() || !max.is_finite() {
            return (Vec3::new(-0.5, 0.0, -0.5), Vec3::new(0.5, 1.8, 0.5));
        }
        (min, max)
    }

    pub fn compute_posed_bounds(&self, skin_mats: &[Mat4]) -> (Vec3, Vec3) {
        let mut min = Vec3::splat(f32::INFINITY);
        let mut max = Vec3::splat(f32::NEG_INFINITY);
        for prim in &self.primitives {
            for v in &prim.vertices {
                let mut skinned = Vec3::ZERO;
                let p = Vec3::from(v.position);
                for k in 0..4 {
                    let w = v.weights[k];
                    if w > 0.0 {
                        let m = skin_mats
                            .get(v.joints[k] as usize)
                            .copied()
                            .unwrap_or(Mat4::IDENTITY);
                        skinned += m.transform_point3(p) * w;
                    }
                }
                if skinned.is_finite() {
                    min = min.min(skinned);
                    max = max.max(skinned);
                }
            }
        }
        if !min.is_finite() || !max.is_finite() {
            return self.compute_bounds();
        }
        (min, max)
    }
}
