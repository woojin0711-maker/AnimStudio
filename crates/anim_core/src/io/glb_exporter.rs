use std::collections::BTreeSet;
use std::io::Cursor;
use std::path::Path;

use glam::Vec3;
use image::ImageEncoder;
use serde_json::{json, Value};

use crate::io::LoadError;
use crate::layer::LayerStack;
use crate::mesh::Model;

/// The bones a clip moves. A clip that moves none is left out of the file.
pub(super) fn animated_bones(stack: &LayerStack, bone_count: usize) -> BTreeSet<usize> {
    let on = stack.layers.iter().filter(|l| l.enabled && l.weight > 0.0).map(|l| &l.clip);
    std::iter::once(&stack.base)
        .chain(on)
        .flat_map(|c| &c.tracks)
        .map(|tr| tr.bone_index)
        .filter(|&b| b < bone_count)
        .collect()
}

fn push_aligned(bin: &mut Vec<u8>, bytes: &[u8], align: usize) -> (usize, usize) {
    while bin.len() % align != 0 {
        bin.push(0);
    }
    let offset = bin.len();
    bin.extend_from_slice(bytes);
    (offset, bytes.len())
}

fn push_f32_slice(bin: &mut Vec<u8>, floats: &[f32]) -> (usize, usize) {
    push_aligned(bin, bytemuck::cast_slice(floats), 4)
}

fn push_u16_slice(bin: &mut Vec<u8>, vals: &[u16]) -> (usize, usize) {
    push_aligned(bin, bytemuck::cast_slice(vals), 4)
}

fn push_u32_slice(bin: &mut Vec<u8>, vals: &[u32]) -> (usize, usize) {
    push_aligned(bin, bytemuck::cast_slice(vals), 4)
}

pub fn export_glb(path: &Path, model: &Model, stacks: &[LayerStack]) -> Result<(), LoadError> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }

    let mut bin: Vec<u8> = Vec::new();
    let mut buffer_views: Vec<Value> = Vec::new();
    let mut accessors: Vec<Value> = Vec::new();
    let mut images_json: Vec<Value> = Vec::new();
    let mut textures_json: Vec<Value> = Vec::new();
    let mut materials_json: Vec<Value> = Vec::new();

    // 1. Materials & PNG textures
    for mat in &model.materials {
        let mut pbr = json!({
            "baseColorFactor": mat.base_color,
            "metallicFactor": 0.05,
            "roughnessFactor": 0.75,
        });
        if let Some(tex) = &mat.base_color_texture {
            let mut png_bytes = Vec::new();
            let encoder = image::codecs::png::PngEncoder::new(Cursor::new(&mut png_bytes));
            if encoder
                .write_image(
                    &tex.rgba,
                    tex.width,
                    tex.height,
                    image::ExtendedColorType::Rgba8,
                )
                .is_ok()
            {
                let (off, len) = push_aligned(&mut bin, &png_bytes, 4);
                let bv_idx = buffer_views.len();
                buffer_views.push(json!({
                    "buffer": 0,
                    "byteOffset": off,
                    "byteLength": len,
                }));
                let img_idx = images_json.len();
                images_json.push(json!({
                    "bufferView": bv_idx,
                    "mimeType": "image/png",
                }));
                let tex_idx = textures_json.len();
                textures_json.push(json!({ "source": img_idx }));
                pbr["baseColorTexture"] = json!({ "index": tex_idx });
            }
        }
        materials_json.push(json!({
            "name": mat.name,
            "pbrMetallicRoughness": pbr,
            "doubleSided": true,
        }));
    }

    // 2. Nodes (bones 0..N, mesh node at N)
    let bone_count = model.skeleton.bones.len();
    let mut bone_children: Vec<Vec<usize>> = vec![Vec::new(); bone_count];
    let mut root_bones = Vec::new();
    for (i, b) in model.skeleton.bones.iter().enumerate() {
        match b.parent {
            Some(p) if p < bone_count => bone_children[p].push(i),
            _ => root_bones.push(i),
        }
    }

    let mut nodes_json: Vec<Value> = Vec::with_capacity(bone_count + 1);
    for (i, b) in model.skeleton.bones.iter().enumerate() {
        let r = b.rest_local.rotation.normalize();
        let mut n = json!({
            "name": b.name,
            "translation": b.rest_local.translation.to_array(),
            "rotation": [r.x, r.y, r.z, r.w],
            "scale": b.rest_local.scale.to_array(),
        });
        if !bone_children[i].is_empty() {
            n["children"] = json!(bone_children[i]);
        }
        nodes_json.push(n);
    }

    let mesh_node_idx = nodes_json.len();
    let mut mesh_node = json!({
        "name": model.name,
        "mesh": 0,
    });
    if bone_count > 0 {
        mesh_node["skin"] = json!(0);
    }
    nodes_json.push(mesh_node);

    let mut scene_nodes = root_bones;
    scene_nodes.push(mesh_node_idx);

    // 3. Skin
    let mut skins_json = Vec::new();
    if bone_count > 0 {
        let mut ibm_floats = Vec::with_capacity(bone_count * 16);
        for b in &model.skeleton.bones {
            ibm_floats.extend_from_slice(&b.inverse_bind.to_cols_array());
        }
        let (off, len) = push_f32_slice(&mut bin, &ibm_floats);
        let bv_ibm = buffer_views.len();
        buffer_views.push(json!({
            "buffer": 0,
            "byteOffset": off,
            "byteLength": len,
        }));
        let acc_ibm = accessors.len();
        accessors.push(json!({
            "bufferView": bv_ibm,
            "componentType": 5126,
            "count": bone_count,
            "type": "MAT4",
        }));
        let joints: Vec<usize> = (0..bone_count).collect();
        skins_json.push(json!({
            "joints": joints,
            "inverseBindMatrices": acc_ibm,
        }));
    }

    // 4. Mesh primitives
    let mut prims_json = Vec::new();
    for prim in &model.primitives {
        if prim.vertices.is_empty() || prim.indices.is_empty() {
            continue;
        }
        let prim = &prim.welded();
        let vcount = prim.vertices.len();
        let mut pos_f = Vec::with_capacity(vcount * 3);
        let mut nrm_f = Vec::with_capacity(vcount * 3);
        let mut uv_f = Vec::with_capacity(vcount * 2);
        let mut j_u16 = Vec::with_capacity(vcount * 4);
        let mut w_f = Vec::with_capacity(vcount * 4);
        let mut vmin = Vec3::splat(f32::INFINITY);
        let mut vmax = Vec3::splat(f32::NEG_INFINITY);

        for v in &prim.vertices {
            let p = Vec3::from(v.position);
            vmin = vmin.min(p);
            vmax = vmax.max(p);
            pos_f.extend_from_slice(&v.position);
            nrm_f.extend_from_slice(&v.normal);
            uv_f.extend_from_slice(&v.uv);
            for k in 0..4 {
                j_u16.push(v.joints[k].min(u16::MAX as u32) as u16);
            }
            w_f.extend_from_slice(&v.weights);
        }

        let acc_pos = push_accessor(
            &mut bin,
            &mut buffer_views,
            &mut accessors,
            bytemuck::cast_slice(&pos_f),
            34962,
            5126,
            vcount,
            "VEC3",
            Some((json!(vmin.to_array()), json!(vmax.to_array()))),
        );
        let acc_nrm = push_accessor(
            &mut bin,
            &mut buffer_views,
            &mut accessors,
            bytemuck::cast_slice(&nrm_f),
            34962,
            5126,
            vcount,
            "VEC3",
            None,
        );
        let acc_uv = push_accessor(
            &mut bin,
            &mut buffer_views,
            &mut accessors,
            bytemuck::cast_slice(&uv_f),
            34962,
            5126,
            vcount,
            "VEC2",
            None,
        );
        let (j_off, j_len) = push_u16_slice(&mut bin, &j_u16);
        let bv_j = buffer_views.len();
        buffer_views.push(json!({
            "buffer": 0,
            "byteOffset": j_off,
            "byteLength": j_len,
            "target": 34962,
        }));
        let acc_j = accessors.len();
        accessors.push(json!({
            "bufferView": bv_j,
            "componentType": 5123,
            "count": vcount,
            "type": "VEC4",
        }));

        let acc_w = push_accessor(
            &mut bin,
            &mut buffer_views,
            &mut accessors,
            bytemuck::cast_slice(&w_f),
            34962,
            5126,
            vcount,
            "VEC4",
            None,
        );

        let (idx_off, idx_len) = push_u32_slice(&mut bin, &prim.indices);
        let bv_idx = buffer_views.len();
        buffer_views.push(json!({
            "buffer": 0,
            "byteOffset": idx_off,
            "byteLength": idx_len,
            "target": 34963,
        }));
        let acc_idx = accessors.len();
        accessors.push(json!({
            "bufferView": bv_idx,
            "componentType": 5125,
            "count": prim.indices.len(),
            "type": "SCALAR",
        }));

        let mut pj = json!({
            "attributes": {
                "POSITION": acc_pos,
                "NORMAL": acc_nrm,
                "TEXCOORD_0": acc_uv,
                "JOINTS_0": acc_j,
                "WEIGHTS_0": acc_w,
            },
            "indices": acc_idx,
            "mode": 4,
        });
        if let Some(mi) = prim.material_index {
            if mi < materials_json.len() {
                pj["material"] = json!(mi);
            }
        }
        prims_json.push(pj);
    }

    // 5. Baked Animations
    let mut anims_json = Vec::new();
    for stack in stacks {
        let animated_bones = animated_bones(stack, bone_count);
        if animated_bones.is_empty() {
            continue;
        }

        let dur = stack.duration().max(1e-3);
        let fps = stack.fps().max(1.0) as f64;
        let num_frames = ((dur * fps).round() as usize).max(1) + 1;
        let mut times_f32 = Vec::with_capacity(num_frames);
        let mut sampled_poses = Vec::with_capacity(num_frames);

        for f in 0..num_frames {
            let t = if f + 1 == num_frames {
                dur
            } else {
                (f as f64) / fps
            };
            times_f32.push(t as f32);
            sampled_poses.push(stack.evaluate(&model.skeleton, t));
        }

        let (t_off, t_len) = push_f32_slice(&mut bin, &times_f32);
        let bv_t = buffer_views.len();
        buffer_views.push(json!({
            "buffer": 0,
            "byteOffset": t_off,
            "byteLength": t_len,
        }));
        let acc_time = accessors.len();
        accessors.push(json!({
            "bufferView": bv_t,
            "componentType": 5126,
            "count": num_frames,
            "type": "SCALAR",
            "min": [0.0],
            "max": [times_f32.last().copied().unwrap_or(0.0)],
        }));

        let mut samplers = Vec::new();
        let mut channels = Vec::new();
        let sampler_interp = if stack.holds_between_keys() { "STEP" } else { "LINEAR" };

        for &bi in &animated_bones {
            let mut t_vals = Vec::with_capacity(num_frames * 3);
            let mut r_vals = Vec::with_capacity(num_frames * 4);
            let mut s_vals = Vec::with_capacity(num_frames * 3);
            let mut prev_q: Option<glam::Quat> = None;

            for pose in &sampled_poses {
                let tf = pose[bi];
                t_vals.extend_from_slice(&tf.translation.to_array());
                let mut q = tf.rotation.normalize();
                if let Some(pq) = prev_q {
                    if pq.dot(q) < 0.0 {
                        q = -q;
                    }
                }
                prev_q = Some(q);
                r_vals.extend_from_slice(&[q.x, q.y, q.z, q.w]);
                s_vals.extend_from_slice(&tf.scale.to_array());
            }

            for (path_name, slice, acc_type) in [
                ("translation", t_vals.as_slice(), "VEC3"),
                ("rotation", r_vals.as_slice(), "VEC4"),
                ("scale", s_vals.as_slice(), "VEC3"),
            ] {
                let (v_off, v_len) = push_f32_slice(&mut bin, slice);
                let bv_v = buffer_views.len();
                buffer_views.push(json!({
                    "buffer": 0,
                    "byteOffset": v_off,
                    "byteLength": v_len,
                }));
                let acc_v = accessors.len();
                accessors.push(json!({
                    "bufferView": bv_v,
                    "componentType": 5126,
                    "count": num_frames,
                    "type": acc_type,
                }));
                let sampler_idx = samplers.len();
                samplers.push(json!({
                    "input": acc_time,
                    "interpolation": sampler_interp,
                    "output": acc_v,
                }));
                channels.push(json!({
                    "sampler": sampler_idx,
                    "target": { "node": bi, "path": path_name },
                }));
            }
        }

        anims_json.push(json!({
            "name": stack.base.name,
            "samplers": samplers,
            "channels": channels,
        }));
    }

    while bin.len() % 4 != 0 {
        bin.push(0);
    }

    let mut root = json!({
        "asset": { "version": "2.0", "generator": "AnimStudio" },
        "scene": 0,
        "scenes": [{ "nodes": scene_nodes }],
        "nodes": nodes_json,
        "meshes": [{ "name": model.name, "primitives": prims_json }],
        "buffers": [{ "byteLength": bin.len() }],
        "bufferViews": buffer_views,
        "accessors": accessors,
    });
    if !skins_json.is_empty() {
        root["skins"] = json!(skins_json);
    }
    if !materials_json.is_empty() {
        root["materials"] = json!(materials_json);
    }
    if !textures_json.is_empty() {
        root["textures"] = json!(textures_json);
    }
    if !images_json.is_empty() {
        root["images"] = json!(images_json);
    }
    if !anims_json.is_empty() {
        root["animations"] = json!(anims_json);
    }

    let mut json_bytes = serde_json::to_vec(&root)
        .map_err(|e| LoadError::Gltf(format!("GLB JSON 직렬화 실패: {e}")))?;
    while json_bytes.len() % 4 != 0 {
        json_bytes.push(b' ');
    }

    let total_len = 12 + 8 + json_bytes.len() + 8 + bin.len();
    let mut out = Vec::with_capacity(total_len);
    out.extend_from_slice(b"glTF");
    out.extend_from_slice(&2_u32.to_le_bytes());
    out.extend_from_slice(&(total_len as u32).to_le_bytes());

    out.extend_from_slice(&(json_bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(&0x4E4F534A_u32.to_le_bytes()); // JSON
    out.extend_from_slice(&json_bytes);

    out.extend_from_slice(&(bin.len() as u32).to_le_bytes());
    out.extend_from_slice(&0x004E4942_u32.to_le_bytes()); // BIN\0
    out.extend_from_slice(&bin);

    std::fs::write(path, out)?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn push_accessor(
    bin: &mut Vec<u8>,
    buffer_views: &mut Vec<Value>,
    accessors: &mut Vec<Value>,
    bytes: &[u8],
    target: u32,
    component_type: u32,
    count: usize,
    acc_type: &str,
    min_max: Option<(Value, Value)>,
) -> usize {
    let (off, len) = push_aligned(bin, bytes, 4);
    let bv_idx = buffer_views.len();
    buffer_views.push(json!({
        "buffer": 0,
        "byteOffset": off,
        "byteLength": len,
        "target": target,
    }));
    let acc_idx = accessors.len();
    let mut acc = json!({
        "bufferView": bv_idx,
        "componentType": component_type,
        "count": count,
        "type": acc_type,
    });
    if let Some((mn, mx)) = min_max {
        acc["min"] = mn;
        acc["max"] = mx;
    }
    accessors.push(acc);
    acc_idx
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clip::sample_pose;
    use crate::io::load_model;
    use crate::layer::LayerMode;
    use crate::skeleton::Transform;
    use glam::Quat;

    #[test]
    fn glb_export_roundtrip_accuracy() {
        let src = Path::new(r"D:\3dmaking\outputs\heavenly_demon_motion\HeavenlyDemon_motions.glb");
        if !src.exists() {
            return;
        }
        let model = load_model(src).expect("load source glb");
        let mut stack = LayerStack::from_base(model.clips[0].clone());
        let arm_idx = model
            .skeleton
            .find_bone_by_name("upperarm_r")
            .expect("upperarm_r");
        stack.add_layer("arm_lift", LayerMode::Additive);
        stack.set_bone_pose_at(
            &model.skeleton,
            0.0,
            arm_idx,
            Transform::new(
                model.skeleton.bones[arm_idx].rest_local.translation,
                (model.skeleton.bones[arm_idx].rest_local.rotation * Quat::from_rotation_z(0.6)).normalize(),
                Vec3::ONE,
            ),
            1e-3,
        );

        let expected_pose = stack.evaluate(&model.skeleton, 0.25);
        let out_path = std::env::temp_dir().join(format!("animstudio_m6_roundtrip_{}.glb", std::process::id()));
        export_glb(&out_path, &model, &[stack.clone()]).expect("export glb");

        let reloaded = load_model(&out_path).expect("reload exported glb");
        let _ = std::fs::remove_file(&out_path);

        assert_eq!(reloaded.skeleton.bones.len(), model.skeleton.bones.len());
        assert_eq!(reloaded.clips.len(), 1);
        assert!((reloaded.clips[0].duration - stack.duration()).abs() < 1e-3);

        let got_pose = sample_pose(&reloaded.skeleton, &reloaded.clips[0], 0.25);
        let mut max_err_deg = 0.0_f32;
        for (a, b) in expected_pose.iter().zip(got_pose.iter()) {
            let dot = a.rotation.normalize().dot(b.rotation.normalize()).abs().clamp(0.0, 1.0);
            let deg = (2.0 * dot.acos()).to_degrees();
            max_err_deg = max_err_deg.max(deg);
        }
        assert!(max_err_deg < 0.2, "roundtrip rot error too high: {max_err_deg} deg");
    }
}
