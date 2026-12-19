use std::collections::HashMap;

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
    /// Shared, so a copy of the model (undo keeps some) does not copy its textures.
    pub rgba: std::sync::Arc<Vec<u8>>,
}

#[derive(Debug, Clone)]
pub struct Material {
    pub name: String,
    pub base_color: [f32; 4],
    pub base_color_texture: Option<TextureData>,
    pub metallic: f32,
    pub roughness: f32,
    pub emissive: [f32; 3],
    pub alpha_cutoff: f32,
}

impl Material {
    pub fn pbr(name: impl Into<String>, base_color: [f32; 4], metallic: f32, roughness: f32) -> Self {
        Self {
            name: name.into(),
            base_color,
            base_color_texture: None,
            metallic,
            roughness,
            emissive: [0.0; 3],
            alpha_cutoff: 0.0,
        }
    }
}

#[derive(Debug, Clone)]
pub struct MorphTarget {
    pub name: String,
    pub position_deltas: Vec<[f32; 3]>,
    pub normal_deltas: Vec<[f32; 3]>,
}

#[derive(Debug, Clone)]
pub struct MeshPrimitive {
    pub name: String,
    pub vertices: Vec<SkinnedVertex>,
    pub indices: Vec<u32>,
    pub material_index: Option<usize>,
    pub morph_targets: Vec<MorphTarget>,
}

impl MeshPrimitive {
    /// The same triangles with equal vertices written once. The FBX loader gives every corner a vertex of its own,
    /// which makes an exported file five times too big.
    pub fn welded(&self) -> Self {
        let mut seen: HashMap<&[u8], u32> = HashMap::with_capacity(self.vertices.len() / 4);
        let mut vertices = Vec::new();
        let place: Vec<u32> = self
            .vertices
            .iter()
            .map(|v| {
                *seen.entry(bytemuck::bytes_of(v)).or_insert_with(|| {
                    vertices.push(*v);
                    vertices.len() as u32 - 1
                })
            })
            .collect();
        let indices = self.indices.iter().map(|&i| place[i as usize]).collect();
        Self {
            name: self.name.clone(),
            vertices,
            indices,
            material_index: self.material_index,
            morph_targets: Vec::new(),
        }
    }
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
    /// All unique morph target (blendshape) names present across this model's mesh primitives.
    pub fn morph_target_names(&self) -> Vec<String> {
        let mut out = Vec::new();
        for p in &self.primitives {
            for mt in &p.morph_targets {
                if !out.contains(&mt.name) {
                    out.push(mt.name.clone());
                }
            }
        }
        out
    }

    /// Returns a copy of `self` with vertex positions & normals deformed by `weights` (0..1 per morph name).
    pub fn with_morph_weights(&self, weights: &std::collections::BTreeMap<String, f32>) -> Self {
        let mut out = self.clone();
        if weights.is_empty() {
            return out;
        }
        for prim in &mut out.primitives {
            if prim.morph_targets.is_empty() {
                continue;
            }
            for mt in &prim.morph_targets {
                let w = weights.get(&mt.name).copied().unwrap_or(0.0);
                if w.abs() < 1e-4 {
                    continue;
                }
                for (vi, v) in prim.vertices.iter_mut().enumerate() {
                    if let Some(&dp) = mt.position_deltas.get(vi) {
                        v.position[0] += dp[0] * w;
                        v.position[1] += dp[1] * w;
                        v.position[2] += dp[2] * w;
                    }
                    if let Some(&dn) = mt.normal_deltas.get(vi) {
                        let n = Vec3::new(
                            v.normal[0] + dn[0] * w,
                            v.normal[1] + dn[1] * w,
                            v.normal[2] + dn[2] * w,
                        )
                        .normalize_or(Vec3::from(v.normal));
                        v.normal = n.to_array();
                    }
                }
            }
        }
        out
    }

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

    /// The skin of each bone, in that bone's space.
    pub fn bone_local_skin(&self) -> Vec<Vec<Vec3>> {
        let bone_count = self.skeleton.bones.len();
        let mut collected: Vec<Vec<Vec3>> = vec![Vec::new(); bone_count];

        for prim in &self.primitives {
            for v in &prim.vertices {
                let mut best_k = 0;
                let mut best_w = v.weights[0];
                for k in 1..4 {
                    if v.weights[k] > best_w {
                        best_w = v.weights[k];
                        best_k = k;
                    }
                }
                if best_w < 0.35 {
                    continue;
                }
                let bi = v.joints[best_k] as usize;
                if bi >= bone_count {
                    continue;
                }
                let p = Vec3::from(v.position);
                if !p.is_finite() {
                    continue;
                }
                let local_p = self.skeleton.bones[bi].inverse_bind.transform_point3(p);
                if local_p.is_finite() {
                    collected[bi].push(local_p);
                }
            }
        }
        collected
    }

    /// The outermost skin of each bone, none for a bone without skin. Empty when the model has no skin at all.
    pub fn compute_bone_local_hulls(&self) -> Vec<Vec<Vec3>> {
        let dirs = [
            Vec3::X,
            Vec3::NEG_X,
            Vec3::Y,
            Vec3::NEG_Y,
            Vec3::Z,
            Vec3::NEG_Z,
            Vec3::new(1.0, 1.0, 1.0),
            Vec3::new(1.0, 1.0, -1.0),
            Vec3::new(1.0, -1.0, 1.0),
            Vec3::new(1.0, -1.0, -1.0),
            Vec3::new(-1.0, 1.0, 1.0),
            Vec3::new(-1.0, 1.0, -1.0),
            Vec3::new(-1.0, -1.0, 1.0),
            Vec3::new(-1.0, -1.0, -1.0),
        ];

        let skin = self.bone_local_skin();
        if skin.iter().all(|pts| pts.is_empty()) {
            return Vec::new();
        }
        skin.into_iter()
            .map(|pts| {
                // The joint itself is inside the body: a dog's hip joint lies by the floor without touching it.
                let mut hull: Vec<Vec3> = Vec::new();
                for dir in dirs {
                    if let Some(&ext) = pts.iter().max_by(|a, b| a.dot(dir).total_cmp(&b.dot(dir)))
                    {
                        if !hull.iter().any(|h| (*h - ext).length_squared() < 1e-6) {
                            hull.push(ext);
                        }
                    }
                }
                hull
            })
            .collect()
    }
}
