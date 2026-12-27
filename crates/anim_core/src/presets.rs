use std::collections::HashSet;
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use glam::{Mat4, Vec3};
use image::{ExtendedColorType, ImageEncoder, Rgba, RgbaImage};
use serde::{Deserialize, Serialize};

use crate::clip::{sample_pose, Clip};
use crate::io::{export_glb, load_model};
use crate::mesh::Model;
use crate::skeleton::Skeleton;

const THUMB_SIZE: u32 = 96;
const MAX_MESH_PREVIEW_EDGES: usize = 180;
const ANIM_PREVIEW_FRAME_COUNT: usize = 24;

static NEXT_ID_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PresetKind {
    Mesh,
    Anim,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MeshPresetSummary {
    pub id: String,
    pub name: String,
    pub created_unix: u64,
    pub vertex_count: usize,
    pub triangle_count: usize,
    pub bone_count: usize,
    pub preview_segments: Vec<([f32; 3], [f32; 3])>,
    pub has_thumbnail_png: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnimPresetSummary {
    pub id: String,
    pub name: String,
    pub created_unix: u64,
    pub duration: f64,
    pub fps: f32,
    pub bone_count: usize,
    pub track_count: usize,
    pub preview_parents: Vec<Option<usize>>,
    pub preview_frames: Vec<Vec<[f32; 3]>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnimPresetPayload {
    pub id: String,
    pub name: String,
    pub clip: Clip,
    pub source_skeleton: Skeleton,
}

#[derive(Debug, Clone)]
pub struct PresetStore {
    root_dir: PathBuf,
    pub meshes: Vec<MeshPresetSummary>,
    pub anims: Vec<AnimPresetSummary>,
}

impl PresetStore {
    pub fn default_root_dir() -> PathBuf {
        if let Some(appdata) = std::env::var_os("APPDATA") {
            if !appdata.is_empty() {
                return PathBuf::from(appdata).join("AnimStudio").join("presets");
            }
        }
        std::env::temp_dir().join("AnimStudio").join("presets")
    }

    pub fn new(root_dir: PathBuf) -> Self {
        Self {
            root_dir,
            meshes: Vec::new(),
            anims: Vec::new(),
        }
    }

    pub fn root_dir(&self) -> &Path {
        &self.root_dir
    }

    pub fn refresh_index(&mut self) -> Result<(), String> {
        let mut meshes = Vec::new();
        let meshes_dir = self.meshes_dir();
        if meshes_dir.is_dir() {
            let entries = fs::read_dir(&meshes_dir)
                .map_err(|e| format!("Failed to read meshes preset directory: {e}"))?;
            for entry in entries.flatten() {
                let path = entry.path();
                if !is_meta_json(&path) {
                    continue;
                }
                let Ok(bytes) = fs::read(&path) else {
                    continue;
                };
                if let Ok(mut summary) = serde_json::from_slice::<MeshPresetSummary>(&bytes) {
                    summary.has_thumbnail_png = self.mesh_thumb_path(&summary.id).is_file();
                    meshes.push(summary);
                }
            }
        }
        sort_meshes_newest_first(&mut meshes);

        let mut anims = Vec::new();
        let anims_dir = self.anims_dir();
        if anims_dir.is_dir() {
            let entries = fs::read_dir(&anims_dir)
                .map_err(|e| format!("Failed to read anims preset directory: {e}"))?;
            for entry in entries.flatten() {
                let path = entry.path();
                if !is_meta_json(&path) {
                    continue;
                }
                let Ok(bytes) = fs::read(&path) else {
                    continue;
                };
                if let Ok(summary) = serde_json::from_slice::<AnimPresetSummary>(&bytes) {
                    anims.push(summary);
                }
            }
        }
        sort_anims_newest_first(&mut anims);

        self.meshes = meshes;
        self.anims = anims;
        Ok(())
    }

    pub fn clear_memory(&mut self) {
        self.meshes.clear();
        self.meshes.shrink_to_fit();
        self.anims.clear();
        self.anims.shrink_to_fit();
    }

    pub fn save_mesh_preset(
        &mut self,
        name: &str,
        model: &Model,
        thumbnail_png_bytes: Option<&[u8]>,
    ) -> Result<MeshPresetSummary, String> {
        let display_name = resolve_display_name(name, &model.name, "Mesh Preset");
        let (id, created_unix) = generate_preset_id(&display_name);

        let meshes_dir = self.meshes_dir();
        fs::create_dir_all(&meshes_dir)
            .map_err(|e| format!("Failed to create meshes preset directory: {e}"))?;

        let mut clean = model.clone();
        clean.name = display_name.clone();
        clean.clips.clear();

        let glb_path = self.mesh_glb_path(&id);
        export_glb(&glb_path, &clean, &[])
            .map_err(|e| format!("Failed to export mesh preset GLB: {e}"))?;

        let preview_segments = build_mesh_preview_segments(&clean);

        let thumb_path = self.mesh_thumb_path(&id);
        let has_thumbnail_png = match thumbnail_png_bytes {
            Some(bytes) if !bytes.is_empty() => {
                fs::write(&thumb_path, bytes)
                    .map_err(|e| format!("Failed to write mesh preset thumbnail: {e}"))?;
                true
            }
            _ if !clean.primitives.is_empty() => {
                let png = render_mesh_thumbnail_png(&clean)?;
                fs::write(&thumb_path, png)
                    .map_err(|e| format!("Failed to write fallback mesh thumbnail: {e}"))?;
                true
            }
            _ => false,
        };

        let summary = MeshPresetSummary {
            id: id.clone(),
            name: display_name,
            created_unix,
            vertex_count: clean.total_vertices(),
            triangle_count: clean.total_triangles(),
            bone_count: clean.skeleton.bones.len(),
            preview_segments,
            has_thumbnail_png,
        };

        let meta_bytes = serde_json::to_vec_pretty(&summary)
            .map_err(|e| format!("Failed to serialize mesh preset metadata: {e}"))?;
        fs::write(self.mesh_meta_path(&id), meta_bytes)
            .map_err(|e| format!("Failed to write mesh preset metadata: {e}"))?;

        self.meshes.retain(|m| m.id != summary.id);
        self.meshes.push(summary.clone());
        sort_meshes_newest_first(&mut self.meshes);

        Ok(summary)
    }

    pub fn save_anim_preset(
        &mut self,
        name: &str,
        skeleton: &Skeleton,
        clip: &Clip,
    ) -> Result<AnimPresetSummary, String> {
        let display_name = resolve_display_name(name, &clip.name, "Anim Preset");
        let (id, created_unix) = generate_preset_id(&display_name);

        let anims_dir = self.anims_dir();
        fs::create_dir_all(&anims_dir)
            .map_err(|e| format!("Failed to create anims preset directory: {e}"))?;

        let payload = AnimPresetPayload {
            id: id.clone(),
            name: display_name.clone(),
            clip: clip.clone(),
            source_skeleton: skeleton.clone(),
        };
        let payload_bytes = serde_json::to_vec(&payload)
            .map_err(|e| format!("Failed to serialize anim preset payload: {e}"))?;
        fs::write(self.anim_payload_path(&id), payload_bytes)
            .map_err(|e| format!("Failed to write anim preset payload: {e}"))?;

        let preview_parents: Vec<Option<usize>> =
            skeleton.bones.iter().map(|b| b.parent).collect();
        let preview_frames = build_anim_preview_frames(skeleton, clip);

        let summary = AnimPresetSummary {
            id: id.clone(),
            name: display_name,
            created_unix,
            duration: clip.duration,
            fps: clip.fps,
            bone_count: skeleton.bones.len(),
            track_count: clip.tracks.len(),
            preview_parents,
            preview_frames,
        };

        let meta_bytes = serde_json::to_vec_pretty(&summary)
            .map_err(|e| format!("Failed to serialize anim preset metadata: {e}"))?;
        fs::write(self.anim_meta_path(&id), meta_bytes)
            .map_err(|e| format!("Failed to write anim preset metadata: {e}"))?;

        self.anims.retain(|a| a.id != summary.id);
        self.anims.push(summary.clone());
        sort_anims_newest_first(&mut self.anims);

        Ok(summary)
    }

    pub fn load_mesh_preset(&self, id: &str) -> Result<Model, String> {
        validate_id(id)?;
        let glb_path = self.mesh_glb_path(id);
        let mut model =
            load_model(&glb_path).map_err(|e| format!("Failed to load mesh preset '{id}': {e}"))?;
        model.clips.clear();
        Ok(model)
    }

    pub fn load_mesh_thumbnail_rgba(&self, id: &str) -> Option<(u32, u32, Vec<u8>)> {
        validate_id(id).ok()?;
        let bytes = fs::read(self.mesh_thumb_path(id)).ok()?;
        let img = image::load_from_memory(&bytes).ok()?.to_rgba8();
        let (w, h) = img.dimensions();
        Some((w, h, img.into_raw()))
    }

    pub fn load_anim_preset(&self, id: &str) -> Result<AnimPresetPayload, String> {
        validate_id(id)?;
        let bytes = fs::read(self.anim_payload_path(id))
            .map_err(|e| format!("Failed to read anim preset '{id}': {e}"))?;
        let mut preset: AnimPresetPayload = serde_json::from_slice(&bytes)
            .map_err(|e| format!("Failed to parse anim preset '{id}': {e}"))?;
        // Presets from before 0.9 may rest in the frame their FBX was saved at. There a bone without skin was bound where it rested.
        let skel = &mut preset.source_skeleton;
        let at_rest = skel.compute_world_matrices(&skel.rest_pose());
        let moved = skel.bones.iter().enumerate().filter(|(i, b)| !(at_rest[*i] * b.inverse_bind).abs_diff_eq(Mat4::IDENTITY, 1e-3));
        let binds = moved.map(|(i, b)| (i, b.inverse_bind)).collect();
        skel.rest_as_bound(&binds);
        Ok(preset)
    }

    pub fn delete_preset(&mut self, kind: PresetKind, id: &str) -> Result<(), String> {
        validate_id(id)?;
        match kind {
            PresetKind::Mesh => {
                remove_file_if_exists(&self.mesh_glb_path(id))?;
                remove_file_if_exists(&self.mesh_thumb_path(id))?;
                remove_file_if_exists(&self.mesh_meta_path(id))?;
                self.meshes.retain(|m| m.id != id);
            }
            PresetKind::Anim => {
                remove_file_if_exists(&self.anim_payload_path(id))?;
                remove_file_if_exists(&self.anim_meta_path(id))?;
                self.anims.retain(|a| a.id != id);
            }
        }
        Ok(())
    }

    pub fn rename_preset(
        &mut self,
        kind: PresetKind,
        id: &str,
        new_name: &str,
    ) -> Result<(), String> {
        validate_id(id)?;
        let trimmed = new_name.trim();
        if trimmed.is_empty() {
            return Err("Preset name cannot be empty".to_string());
        }

        match kind {
            PresetKind::Mesh => {
                let meta_path = self.mesh_meta_path(id);
                let bytes = fs::read(&meta_path)
                    .map_err(|e| format!("Failed to read mesh preset metadata '{id}': {e}"))?;
                let mut summary: MeshPresetSummary = serde_json::from_slice(&bytes)
                    .map_err(|e| format!("Failed to parse mesh preset metadata '{id}': {e}"))?;
                summary.name = trimmed.to_string();
                let updated = serde_json::to_vec_pretty(&summary)
                    .map_err(|e| format!("Failed to serialize mesh preset metadata: {e}"))?;
                fs::write(&meta_path, updated)
                    .map_err(|e| format!("Failed to write mesh preset metadata: {e}"))?;
                if let Some(item) = self.meshes.iter_mut().find(|m| m.id == id) {
                    item.name = trimmed.to_string();
                }
            }
            PresetKind::Anim => {
                let meta_path = self.anim_meta_path(id);
                let bytes = fs::read(&meta_path)
                    .map_err(|e| format!("Failed to read anim preset metadata '{id}': {e}"))?;
                let mut summary: AnimPresetSummary = serde_json::from_slice(&bytes)
                    .map_err(|e| format!("Failed to parse anim preset metadata '{id}': {e}"))?;
                summary.name = trimmed.to_string();
                let updated = serde_json::to_vec_pretty(&summary)
                    .map_err(|e| format!("Failed to serialize anim preset metadata: {e}"))?;
                fs::write(&meta_path, updated)
                    .map_err(|e| format!("Failed to write anim preset metadata: {e}"))?;

                let payload_path = self.anim_payload_path(id);
                if payload_path.is_file() {
                    if let Ok(pbytes) = fs::read(&payload_path) {
                        if let Ok(mut payload) =
                            serde_json::from_slice::<AnimPresetPayload>(&pbytes)
                        {
                            payload.name = trimmed.to_string();
                            if let Ok(updated_payload) = serde_json::to_vec(&payload) {
                                let _ = fs::write(&payload_path, updated_payload);
                            }
                        }
                    }
                }

                if let Some(item) = self.anims.iter_mut().find(|a| a.id == id) {
                    item.name = trimmed.to_string();
                }
            }
        }
        Ok(())
    }

    fn meshes_dir(&self) -> PathBuf {
        self.root_dir.join("meshes")
    }

    fn anims_dir(&self) -> PathBuf {
        self.root_dir.join("anims")
    }

    /// Where a mesh preset's GLB lives, so a project using it can point there.
    pub fn mesh_glb_path(&self, id: &str) -> PathBuf {
        self.meshes_dir().join(format!("{id}.glb"))
    }

    fn mesh_thumb_path(&self, id: &str) -> PathBuf {
        self.meshes_dir().join(format!("{id}.thumb.png"))
    }

    fn mesh_meta_path(&self, id: &str) -> PathBuf {
        self.meshes_dir().join(format!("{id}.meta.json"))
    }

    fn anim_payload_path(&self, id: &str) -> PathBuf {
        self.anims_dir().join(format!("{id}.asanim.json"))
    }

    fn anim_meta_path(&self, id: &str) -> PathBuf {
        self.anims_dir().join(format!("{id}.meta.json"))
    }
}

fn is_meta_json(path: &Path) -> bool {
    path.file_name()
        .and_then(|s| s.to_str())
        .is_some_and(|name| name.ends_with(".meta.json"))
}

fn validate_id(id: &str) -> Result<(), String> {
    if id.is_empty()
        || id.contains('/')
        || id.contains('\\')
        || id.contains("..")
        || id.contains('\0')
    {
        return Err(format!("Invalid preset id: '{id}'"));
    }
    Ok(())
}

fn resolve_display_name(primary: &str, fallback: &str, default_name: &str) -> String {
    let p = primary.trim();
    if !p.is_empty() {
        return p.to_string();
    }
    let f = fallback.trim();
    if !f.is_empty() {
        return f.to_string();
    }
    default_name.to_string()
}

fn generate_preset_id(name: &str) -> (String, u64) {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let created_unix = now.as_secs();
    let millis = now.as_millis();
    let seq = NEXT_ID_SEQ.fetch_add(1, Ordering::Relaxed);

    let mut slug = String::with_capacity(24);
    let mut prev_underscore = false;
    for ch in name.chars() {
        if slug.len() >= 24 {
            break;
        }
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            prev_underscore = false;
        } else if !prev_underscore && !slug.is_empty() {
            slug.push('_');
            prev_underscore = true;
        }
    }
    let slug = slug.trim_matches('_');
    let slug = if slug.is_empty() { "preset" } else { slug };

    (format!("{millis}_{seq:04}_{slug}"), created_unix)
}

fn sort_meshes_newest_first(meshes: &mut [MeshPresetSummary]) {
    meshes.sort_by(|a, b| {
        b.created_unix
            .cmp(&a.created_unix)
            .then_with(|| b.id.cmp(&a.id))
    });
}

fn sort_anims_newest_first(anims: &mut [AnimPresetSummary]) {
    anims.sort_by(|a, b| {
        b.created_unix
            .cmp(&a.created_unix)
            .then_with(|| b.id.cmp(&a.id))
    });
}

fn remove_file_if_exists(path: &Path) -> Result<(), String> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("Failed to delete '{}': {e}", path.display())),
    }
}

fn build_mesh_preview_segments(model: &Model) -> Vec<([f32; 3], [f32; 3])> {
    let mut raw_segments: Vec<(Vec3, Vec3)> = Vec::new();

    // 1. Skeleton rest-pose bone lines
    if !model.skeleton.bones.is_empty() {
        let rest = model.skeleton.rest_pose();
        let worlds = model.skeleton.compute_world_matrices(&rest);
        for (i, bone) in model.skeleton.bones.iter().enumerate() {
            if let Some(p) = bone.parent {
                if p < worlds.len() && i < worlds.len() {
                    let a = worlds[p].transform_point3(Vec3::ZERO);
                    let b = worlds[i].transform_point3(Vec3::ZERO);
                    if a.is_finite() && b.is_finite() && (b - a).length_squared() > 1e-8 {
                        raw_segments.push((a, b));
                    }
                }
            }
        }
    }

    // 2. Sampled mesh silhouette / wireframe edges (up to MAX_MESH_PREVIEW_EDGES)
    let total_tris: usize = model.primitives.iter().map(|p| p.indices.len() / 3).sum();
    if total_tris > 0 {
        // Sample roughly 1 edge per selected triangle, striding evenly across the mesh
        let target_tris = (MAX_MESH_PREVIEW_EDGES / 2).max(1);
        let stride = (total_tris / target_tris).max(1);
        let mut seen_edges: HashSet<(usize, u32, u32)> = HashSet::new();
        let mut mesh_edge_count = 0usize;
        let mut tri_cursor = 0usize;

        'outer: for (pi, prim) in model.primitives.iter().enumerate() {
            let tri_count = prim.indices.len() / 3;
            for t in 0..tri_count {
                let global_t = tri_cursor + t;
                if global_t % stride != 0 {
                    continue;
                }
                let i0 = prim.indices[t * 3];
                let i1 = prim.indices[t * 3 + 1];
                let i2 = prim.indices[t * 3 + 2];
                for (u, v) in [(i0, i1), (i1, i2), (i2, i0)] {
                    if mesh_edge_count >= MAX_MESH_PREVIEW_EDGES {
                        break 'outer;
                    }
                    let (a_idx, b_idx) = if u < v { (u, v) } else { (v, u) };
                    if !seen_edges.insert((pi, a_idx, b_idx)) {
                        continue;
                    }
                    let Some(va) = prim.vertices.get(a_idx as usize) else {
                        continue;
                    };
                    let Some(vb) = prim.vertices.get(b_idx as usize) else {
                        continue;
                    };
                    let pa = Vec3::from(va.position);
                    let pb = Vec3::from(vb.position);
                    if pa.is_finite() && pb.is_finite() && (pb - pa).length_squared() > 1e-8 {
                        raw_segments.push((pa, pb));
                        mesh_edge_count += 1;
                    }
                }
            }
            tri_cursor += tri_count;
        }
    }

    if raw_segments.is_empty() {
        return Vec::new();
    }

    let mut min = Vec3::splat(f32::INFINITY);
    let mut max = Vec3::splat(f32::NEG_INFINITY);
    for &(a, b) in &raw_segments {
        min = min.min(a).min(b);
        max = max.max(a).max(b);
    }
    let center = (min + max) * 0.5;
    let half_extent = ((max - min) * 0.5).max_element().max(1e-4);
    let scale = 0.94 / half_extent;

    raw_segments
        .into_iter()
        .map(|(a, b)| {
            let na = ((a - center) * scale).clamp(Vec3::splat(-1.0), Vec3::splat(1.0));
            let nb = ((b - center) * scale).clamp(Vec3::splat(-1.0), Vec3::splat(1.0));
            (na.to_array(), nb.to_array())
        })
        .collect()
}

fn build_anim_preview_frames(skeleton: &Skeleton, clip: &Clip) -> Vec<Vec<[f32; 3]>> {
    if skeleton.bones.is_empty() {
        return Vec::new();
    }

    let duration = clip.duration.max(0.01);
    let mut raw_frames: Vec<Vec<Vec3>> = Vec::with_capacity(ANIM_PREVIEW_FRAME_COUNT);
    let mut min = Vec3::splat(f32::INFINITY);
    let mut max = Vec3::splat(f32::NEG_INFINITY);

    for i in 0..ANIM_PREVIEW_FRAME_COUNT {
        let alpha = if ANIM_PREVIEW_FRAME_COUNT > 1 {
            i as f64 / (ANIM_PREVIEW_FRAME_COUNT - 1) as f64
        } else {
            0.0
        };
        let t = duration * alpha;
        let pose = sample_pose(skeleton, clip, t);
        let worlds = skeleton.compute_world_matrices(&pose);
        let mut joints = Vec::with_capacity(worlds.len());
        for m in worlds {
            let p = m.transform_point3(Vec3::ZERO);
            let p = if p.is_finite() { p } else { Vec3::ZERO };
            min = min.min(p);
            max = max.max(p);
            joints.push(p);
        }
        raw_frames.push(joints);
    }

    if !min.is_finite() || !max.is_finite() {
        return raw_frames
            .into_iter()
            .map(|frame| frame.into_iter().map(|_| [0.0, 0.0, 0.0]).collect())
            .collect();
    }

    let center = (min + max) * 0.5;
    let half_extent = ((max - min) * 0.5).max_element().max(1e-4);
    let scale = 0.94 / half_extent;

    raw_frames
        .into_iter()
        .map(|frame| {
            frame
                .into_iter()
                .map(|p| {
                    ((p - center) * scale)
                        .clamp(Vec3::splat(-1.0), Vec3::splat(1.0))
                        .to_array()
                })
                .collect()
        })
        .collect()
}

fn render_mesh_thumbnail_png(model: &Model) -> Result<Vec<u8>, String> {
    let w = THUMB_SIZE;
    let h = THUMB_SIZE;
    let mut img = RgbaImage::new(w, h);

    // Subtle dark studio gradient background
    for y in 0..h {
        let v = y as f32 / (h.saturating_sub(1).max(1)) as f32;
        let r = (34.0 - 14.0 * v).round() as u8;
        let g = (38.0 - 15.0 * v).round() as u8;
        let b = (48.0 - 18.0 * v).round() as u8;
        for x in 0..w {
            img.put_pixel(x, y, Rgba([r, g, b, 255]));
        }
    }

    let (bmin, bmax) = model.compute_bounds();
    let center = (bmin + bmax) * 0.5;
    let half_ext = ((bmax - bmin) * 0.5).max_element().max(1e-4);
    let inv_scale = 0.86 / half_ext;

    // 3/4 view camera basis (azimuth ~26 deg, elevation ~15 deg)
    let az = 0.45_f32;
    let el = 0.26_f32;
    let view_dir = Vec3::new(az.sin() * el.cos(), el.sin(), az.cos() * el.cos()).normalize();
    let right = Vec3::Y.cross(view_dir).normalize_or_zero();
    let right = if right.length_squared() < 1e-6 {
        Vec3::X
    } else {
        right
    };
    let up = view_dir.cross(right).normalize();

    let key_light = Vec3::new(0.55, 0.82, 0.62).normalize();
    let rim_light = Vec3::new(-0.72, 0.25, -0.52).normalize();

    let mut zbuf = vec![f32::NEG_INFINITY; (w * h) as usize];
    let total_tris = model.total_triangles();
    let stride = (total_tris / 24_000).max(1);
    let mut tri_cursor = 0usize;

    let project = |p: Vec3| -> Vec3 {
        let rel = (p - center) * inv_scale;
        let vx = rel.dot(right);
        let vy = rel.dot(up);
        let vz = rel.dot(view_dir);
        let sx = (vx * 0.5 + 0.5) * (w as f32 - 1.0);
        let sy = (0.5 - vy * 0.5) * (h as f32 - 1.0);
        Vec3::new(sx, sy, vz)
    };

    for prim in &model.primitives {
        let base_rgb = prim
            .material_index
            .and_then(|mi| model.materials.get(mi))
            .map(|m| [m.base_color[0], m.base_color[1], m.base_color[2]])
            .unwrap_or([0.74, 0.79, 0.86]);

        let tri_count = prim.indices.len() / 3;
        for t in 0..tri_count {
            let global_t = tri_cursor + t;
            if global_t % stride != 0 {
                continue;
            }
            let Some(v0) = prim.vertices.get(prim.indices[t * 3] as usize) else {
                continue;
            };
            let Some(v1) = prim.vertices.get(prim.indices[t * 3 + 1] as usize) else {
                continue;
            };
            let Some(v2) = prim.vertices.get(prim.indices[t * 3 + 2] as usize) else {
                continue;
            };

            let p0 = Vec3::from(v0.position);
            let p1 = Vec3::from(v1.position);
            let p2 = Vec3::from(v2.position);
            if !p0.is_finite() || !p1.is_finite() || !p2.is_finite() {
                continue;
            }

            let face_n = (p1 - p0).cross(p2 - p0);
            let n = if face_n.length_squared() > 1e-12 {
                face_n.normalize()
            } else {
                (Vec3::from(v0.normal) + Vec3::from(v1.normal) + Vec3::from(v2.normal))
                    .normalize_or_zero()
            };
            let n = if n.length_squared() < 1e-6 {
                view_dir
            } else {
                n
            };
            // Double-sided lighting so backfaces or reversed winding still render cleanly
            let shade_n = if n.dot(view_dir) < 0.0 { -n } else { n };

            let s0 = project(p0);
            let s1 = project(p1);
            let s2 = project(p2);

            let area = edge_fn(s0.x, s0.y, s1.x, s1.y, s2.x, s2.y);
            if area.abs() < 1e-4 {
                continue;
            }

            let min_x = s0.x.min(s1.x).min(s2.x).floor().max(0.0) as u32;
            let max_x = s0.x.max(s1.x).max(s2.x).ceil().min((w - 1) as f32) as u32;
            let min_y = s0.y.min(s1.y).min(s2.y).floor().max(0.0) as u32;
            let max_y = s0.y.max(s1.y).max(s2.y).ceil().min((h - 1) as f32) as u32;

            let diff = shade_n.dot(key_light).max(0.0);
            let rim = shade_n.dot(rim_light).max(0.0) * 0.35;
            let hemi = (shade_n.y * 0.5 + 0.5) * 0.18;
            let ndotv = shade_n.dot(view_dir).clamp(0.0, 1.0);
            let fresnel = (1.0 - ndotv).powf(2.5) * 0.18;

            let inv_area = 1.0 / area;

            for py in min_y..=max_y {
                let fy = py as f32 + 0.5;
                for px in min_x..=max_x {
                    let fx = px as f32 + 0.5;
                    let w0 = edge_fn(s1.x, s1.y, s2.x, s2.y, fx, fy) * inv_area;
                    let w1 = edge_fn(s2.x, s2.y, s0.x, s0.y, fx, fy) * inv_area;
                    let w2 = edge_fn(s0.x, s0.y, s1.x, s1.y, fx, fy) * inv_area;
                    if w0 < -1e-4 || w1 < -1e-4 || w2 < -1e-4 {
                        continue;
                    }
                    let z = w0 * s0.z + w1 * s1.z + w2 * s2.z;
                    let idx = (py * w + px) as usize;
                    if z <= zbuf[idx] {
                        continue;
                    }
                    zbuf[idx] = z;

                    let depth_tint = (0.82 + 0.18 * (z * 0.5 + 0.5)).clamp(0.72, 1.08);
                    let lit = (0.20 + hemi + diff * 0.72) * depth_tint;
                    let r = ((base_rgb[0] * lit + rim * 0.35 + fresnel * 0.45).clamp(0.0, 1.0)
                        * 255.0) as u8;
                    let g = ((base_rgb[1] * lit + rim * 0.42 + fresnel * 0.55).clamp(0.0, 1.0)
                        * 255.0) as u8;
                    let b = ((base_rgb[2] * lit + rim * 0.60 + fresnel * 0.72).clamp(0.0, 1.0)
                        * 255.0) as u8;
                    img.put_pixel(px, py, Rgba([r, g, b, 255]));
                }
            }
        }
        tri_cursor += tri_count;
    }

    let mut png_bytes = Vec::new();
    let encoder = image::codecs::png::PngEncoder::new(Cursor::new(&mut png_bytes));
    encoder
        .write_image(img.as_raw(), w, h, ExtendedColorType::Rgba8)
        .map_err(|e| format!("Failed to encode mesh thumbnail PNG: {e}"))?;
    Ok(png_bytes)
}

#[inline]
fn edge_fn(ax: f32, ay: f32, bx: f32, by: f32, cx: f32, cy: f32) -> f32 {
    (cx - ax) * (by - ay) - (cy - ay) * (bx - ax)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mesh::{Material, MeshPrimitive, SkinnedVertex};
    use crate::skeleton::{Bone, Transform};
    use glam::Quat;

    struct TempDirGuard {
        path: PathBuf,
    }

    impl TempDirGuard {
        fn new(tag: &str) -> Self {
            let seq = NEXT_ID_SEQ.fetch_add(1, Ordering::Relaxed);
            let pid = std::process::id();
            let path = std::env::temp_dir().join(format!("animstudio_presets_{tag}_{pid}_{seq}"));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).expect("create temp test dir");
            Self { path }
        }
    }

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn make_test_skeleton() -> Skeleton {
        let root_local = Transform::new(Vec3::new(0.0, 0.0, 0.0), Quat::IDENTITY, Vec3::ONE);
        let spine_local = Transform::new(Vec3::new(0.0, 1.0, 0.0), Quat::IDENTITY, Vec3::ONE);
        let head_local = Transform::new(Vec3::new(0.0, 0.8, 0.0), Quat::IDENTITY, Vec3::ONE);

        let root_w = root_local.to_mat4();
        let spine_w = root_w * spine_local.to_mat4();
        let head_w = spine_w * head_local.to_mat4();

        Skeleton {
            fbx_frames: false,
            bones: vec![
                Bone {
                    name: "root".to_string(),
                    parent: None,
                    rest_local: root_local,
                    inverse_bind: root_w.inverse(),
                },
                Bone {
                    name: "spine".to_string(),
                    parent: Some(0),
                    rest_local: spine_local,
                    inverse_bind: spine_w.inverse(),
                },
                Bone {
                    name: "head".to_string(),
                    parent: Some(1),
                    rest_local: head_local,
                    inverse_bind: head_w.inverse(),
                },
            ],
        }
    }

    #[test]
    fn a_preset_saved_from_a_posed_file_loads_with_its_real_rest_pose() {
        let tmp = TempDirGuard::new("posed_rest");
        let mut store = PresetStore::new(tmp.path.clone());
        let skel = make_test_skeleton();
        let mut posed = skel.clone();
        posed.bones[1].rest_local.rotation = Quat::from_rotation_x(0.7);
        posed.bones[2].rest_local.rotation = Quat::from_rotation_z(0.7);
        let id = store.save_anim_preset("Wave", &posed, &make_test_clip()).unwrap().id;
        let loaded = store.load_anim_preset(&id).unwrap().source_skeleton;
        let at = |s: &Skeleton| s.compute_world_matrices(&s.rest_pose());
        assert!(at(&loaded).iter().zip(at(&skel)).all(|(a, b)| a.abs_diff_eq(b, 1e-5)), "{:?}", loaded.rest_pose());
    }

    fn make_test_clip() -> Clip {
        let mut clip = Clip::new_empty("Wave", 1.0, 30.0);
        clip.set_bone_key(
            1,
            0.0,
            Transform::new(Vec3::new(0.0, 1.0, 0.0), Quat::IDENTITY, Vec3::ONE),
            1e-4,
        );
        clip.set_bone_key(
            1,
            0.5,
            Transform::new(
                Vec3::new(0.0, 1.0, 0.0),
                Quat::from_rotation_z(0.8),
                Vec3::ONE,
            ),
            1e-4,
        );
        clip.set_bone_key(
            1,
            1.0,
            Transform::new(Vec3::new(0.0, 1.0, 0.0), Quat::IDENTITY, Vec3::ONE),
            1e-4,
        );
        clip
    }

    fn make_test_model() -> Model {
        let skeleton = make_test_skeleton();
        let verts = vec![
            SkinnedVertex {
                position: [-0.4, 0.0, -0.4],
                normal: [0.0, 0.0, 1.0],
                uv: [0.0, 0.0],
                joints: [0, 0, 0, 0],
                weights: [1.0, 0.0, 0.0, 0.0],
            },
            SkinnedVertex {
                position: [0.4, 0.0, -0.4],
                normal: [0.0, 0.0, 1.0],
                uv: [1.0, 0.0],
                joints: [0, 0, 0, 0],
                weights: [1.0, 0.0, 0.0, 0.0],
            },
            SkinnedVertex {
                position: [0.0, 1.8, 0.0],
                normal: [0.0, 1.0, 0.0],
                uv: [0.5, 1.0],
                joints: [2, 0, 0, 0],
                weights: [1.0, 0.0, 0.0, 0.0],
            },
            SkinnedVertex {
                position: [0.0, 0.0, 0.5],
                normal: [0.0, 0.0, 1.0],
                uv: [0.5, 0.5],
                joints: [1, 0, 0, 0],
                weights: [1.0, 0.0, 0.0, 0.0],
            },
        ];
        let indices = vec![0, 1, 2, 1, 3, 2, 3, 0, 2, 0, 3, 1];
        let mut model = Model {
            name: "TestCharacter".to_string(),
            skeleton,
            primitives: vec![MeshPrimitive {
                name: "Body".to_string(),
                vertices: verts,
                indices,
                material_index: Some(0),
                morph_targets: vec![],
            }],
            materials: vec![Material::pbr("DefaultMat", [0.8, 0.7, 0.6, 1.0], 0.0, 0.55)],
            clips: vec![make_test_clip()],
            bounds_min: Vec3::new(-0.4, 0.0, -0.4),
            bounds_max: Vec3::new(0.4, 1.8, 0.5),
        };
        let (bmin, bmax) = model.compute_bounds();
        model.bounds_min = bmin;
        model.bounds_max = bmax;
        model
    }

    #[test]
    fn mesh_preset_strips_clips_and_roundtrips() {
        let guard = TempDirGuard::new("mesh_roundtrip");
        let mut store = PresetStore::new(guard.path.clone());
        let model = make_test_model();
        assert_eq!(model.clips.len(), 1);

        let summary = store
            .save_mesh_preset("Hero Mesh", &model, None)
            .expect("save mesh preset");
        assert_eq!(summary.name, "Hero Mesh");
        assert_eq!(summary.vertex_count, 4);
        assert_eq!(summary.triangle_count, 4);
        assert_eq!(summary.bone_count, 3);
        assert!(summary.has_thumbnail_png);
        assert!(!summary.preview_segments.is_empty());
        for (a, b) in &summary.preview_segments {
            for c in a.iter().chain(b.iter()) {
                assert!(
                    *c >= -1.0001 && *c <= 1.0001,
                    "preview segment coord out of [-1, 1]: {c}"
                );
            }
        }

        let (tw, th, rgba) = store
            .load_mesh_thumbnail_rgba(&summary.id)
            .expect("load fallback thumbnail");
        assert_eq!((tw, th), (THUMB_SIZE, THUMB_SIZE));
        assert_eq!(rgba.len(), (THUMB_SIZE * THUMB_SIZE * 4) as usize);

        let loaded = store
            .load_mesh_preset(&summary.id)
            .expect("load mesh preset");
        assert!(loaded.clips.is_empty(), "mesh preset must strip clips");
        assert_eq!(loaded.total_vertices(), model.total_vertices());
        assert_eq!(loaded.total_triangles(), model.total_triangles());
        assert_eq!(loaded.skeleton.bones.len(), model.skeleton.bones.len());
    }

    #[test]
    fn anim_preset_stores_zero_mesh_and_builds_24_normalized_frames() {
        let guard = TempDirGuard::new("anim_roundtrip");
        let mut store = PresetStore::new(guard.path.clone());
        let skeleton = make_test_skeleton();
        let clip = make_test_clip();

        let summary = store
            .save_anim_preset("Wave Anim", &skeleton, &clip)
            .expect("save anim preset");
        assert_eq!(summary.name, "Wave Anim");
        assert_eq!(summary.bone_count, 3);
        assert_eq!(summary.track_count, 1);
        assert_eq!(summary.preview_parents, vec![None, Some(0), Some(1)]);
        assert_eq!(summary.preview_frames.len(), ANIM_PREVIEW_FRAME_COUNT);

        for frame in &summary.preview_frames {
            assert_eq!(frame.len(), 3);
            for joint in frame {
                for c in joint {
                    assert!(
                        *c >= -1.0001 && *c <= 1.0001,
                        "anim preview joint out of [-1, 1]: {c}"
                    );
                }
            }
        }

        // Verify animation actually moves the head bone between frame 0 and mid-clip
        let head_start = Vec3::from(summary.preview_frames[0][2]);
        let head_mid = Vec3::from(summary.preview_frames[12][2]);
        assert!(
            (head_mid - head_start).length() > 0.05,
            "expected head bone motion in preview frames"
        );

        // Verify zero mesh files were written under anims/
        assert!(!guard.path.join("meshes").exists());
        let anim_files: Vec<String> = fs::read_dir(guard.path.join("anims"))
            .expect("read anims dir")
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .collect();
        assert!(anim_files.iter().all(|f| !f.ends_with(".glb")));
        assert!(anim_files.iter().any(|f| f.ends_with(".asanim.json")));
        assert!(anim_files.iter().any(|f| f.ends_with(".meta.json")));

        let payload = store
            .load_anim_preset(&summary.id)
            .expect("load anim preset");
        assert_eq!(payload.id, summary.id);
        assert_eq!(payload.name, "Wave Anim");
        assert_eq!(payload.source_skeleton.bones.len(), 3);
        assert_eq!(payload.clip.tracks.len(), 1);
    }

    #[test]
    fn clear_memory_refresh_rename_and_delete() {
        let guard = TempDirGuard::new("lifecycle");
        let mut store = PresetStore::new(guard.path.clone());
        let model = make_test_model();
        let clip = make_test_clip();

        let mesh_sum = store
            .save_mesh_preset("Mesh One", &model, None)
            .expect("save mesh");
        let anim_sum = store
            .save_anim_preset("Anim One", &model.skeleton, &clip)
            .expect("save anim");
        assert_eq!(store.meshes.len(), 1);
        assert_eq!(store.anims.len(), 1);

        store.clear_memory();
        assert!(store.meshes.is_empty());
        assert!(store.anims.is_empty());
        assert_eq!(store.meshes.capacity(), 0);
        assert_eq!(store.anims.capacity(), 0);

        store.refresh_index().expect("refresh index");
        assert_eq!(store.meshes.len(), 1);
        assert_eq!(store.anims.len(), 1);
        assert_eq!(store.meshes[0].id, mesh_sum.id);
        assert_eq!(store.anims[0].id, anim_sum.id);

        store
            .rename_preset(PresetKind::Mesh, &mesh_sum.id, "Mesh Renamed")
            .expect("rename mesh");
        store
            .rename_preset(PresetKind::Anim, &anim_sum.id, "Anim Renamed")
            .expect("rename anim");
        assert_eq!(store.meshes[0].name, "Mesh Renamed");
        assert_eq!(store.anims[0].name, "Anim Renamed");

        store.clear_memory();
        store.refresh_index().expect("refresh after rename");
        assert_eq!(store.meshes[0].name, "Mesh Renamed");
        assert_eq!(store.anims[0].name, "Anim Renamed");
        let anim_payload = store
            .load_anim_preset(&anim_sum.id)
            .expect("load renamed anim");
        assert_eq!(anim_payload.name, "Anim Renamed");

        store
            .delete_preset(PresetKind::Mesh, &mesh_sum.id)
            .expect("delete mesh");
        store
            .delete_preset(PresetKind::Anim, &anim_sum.id)
            .expect("delete anim");
        assert!(store.meshes.is_empty());
        assert!(store.anims.is_empty());

        store.refresh_index().expect("refresh after delete");
        assert!(store.meshes.is_empty());
        assert!(store.anims.is_empty());
    }
}
