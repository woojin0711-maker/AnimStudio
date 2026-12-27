use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

use glam::{Mat3, Mat4, Quat, Vec3};
use gltf::animation::util::ReadOutputs;
use gltf::animation::Interpolation;
use gltf::image::Format;
use gltf::mesh::Mode;

use crate::audio::thin_morph_keys;
use crate::clip::{Clip, Track};
use crate::io::LoadError;
use crate::mesh::{Material, MeshPrimitive, Model, SkinnedVertex, TextureData};
use crate::skeleton::{Bone, Skeleton, Transform};

pub fn load_gltf(path: &Path) -> Result<Model, LoadError> {
    let (doc, buffers, images) =
        gltf::import(path).map_err(|e| LoadError::Gltf(e.to_string()))?;

    let nodes: Vec<gltf::Node> = doc.nodes().collect();
    let mut parent_of: Vec<Option<usize>> = vec![None; nodes.len()];
    for node in &nodes {
        for child in node.children() {
            parent_of[child.index()] = Some(node.index());
        }
    }

    // Collect skin joints and inverse bind matrices
    let mut relevant = vec![false; nodes.len()];
    let mut skin_joint_ibms: HashMap<usize, Mat4> = HashMap::new();

    for skin in doc.skins() {
        let reader = skin.reader(|b| buffers.get(b.index()).map(|d| d.0.as_slice()));
        let ibms: Vec<Mat4> = reader
            .read_inverse_bind_matrices()
            .map(|iter| iter.map(|m| Mat4::from_cols_array_2d(&m)).collect())
            .unwrap_or_default();

        for (slot, joint) in skin.joints().enumerate() {
            mark_with_ancestors(joint.index(), &parent_of, &mut relevant);
            if let Some(&ibm) = ibms.get(slot) {
                skin_joint_ibms.entry(joint.index()).or_insert(ibm);
            }
        }
    }

    // Also include nodes with unskinned meshes so they have a valid bone
    for node in &nodes {
        if node.mesh().is_some() && node.skin().is_none() {
            mark_with_ancestors(node.index(), &parent_of, &mut relevant);
        }
    }

    // Fallback if no skins and no mesh nodes found
    if !relevant.iter().any(|&v| v) && !nodes.is_empty() {
        relevant[0] = true;
    }

    // Build topological order from roots
    let mut children_of: Vec<Vec<usize>> = vec![Vec::new(); nodes.len()];
    let mut roots = Vec::new();
    for (idx, p) in parent_of.iter().enumerate() {
        if !relevant[idx] {
            continue;
        }
        match p {
            Some(pi) if relevant[*pi] => children_of[*pi].push(idx),
            _ => roots.push(idx),
        }
    }

    let mut topo_nodes = Vec::new();
    let mut visited = HashSet::new();
    for r in roots {
        dfs_topo(r, &children_of, &mut visited, &mut topo_nodes);
    }

    let mut node_to_bone: HashMap<usize, usize> = HashMap::new();
    for (bone_idx, &node_idx) in topo_nodes.iter().enumerate() {
        node_to_bone.insert(node_idx, bone_idx);
    }

    let mut bones = Vec::with_capacity(topo_nodes.len());
    let mut rest_world = Vec::with_capacity(topo_nodes.len());

    for (bone_idx, &node_idx) in topo_nodes.iter().enumerate() {
        let node = &nodes[node_idx];
        let (t, r, s) = node.transform().decomposed();
        let rest_local = Transform::new(Vec3::from(t), Quat::from_xyzw(r[0], r[1], r[2], r[3]), Vec3::from(s));
        let parent_bone = parent_of[node_idx].and_then(|p| node_to_bone.get(&p).copied());
        let world = match parent_bone {
            Some(pb) if pb < bone_idx => rest_world[pb] * rest_local.to_mat4(),
            _ => rest_local.to_mat4(),
        };
        rest_world.push(world);

        let name = node
            .name()
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| format!("bone_{node_idx}"));
        let inverse_bind = skin_joint_ibms
            .get(&node_idx)
            .copied()
            .unwrap_or_else(|| world.inverse());

        bones.push(Bone {
            name,
            parent: parent_bone,
            rest_local,
            inverse_bind,
        });
    }

    let skeleton = Skeleton { fbx_frames: false, bones };

    // Decode textures & materials
    let decoded_images: Vec<Option<TextureData>> = images.iter().map(decode_gltf_image).collect();
    let mut materials = Vec::new();
    for mat in doc.materials() {
        let pbr = mat.pbr_metallic_roughness();
        let tex = pbr
            .base_color_texture()
            .and_then(|info| decoded_images.get(info.texture().source().index()).cloned())
            .flatten();
        materials.push(Material {
            name: mat.name().unwrap_or("Material").to_string(),
            base_color: pbr.base_color_factor(),
            base_color_texture: tex,
            metallic: pbr.metallic_factor(),
            roughness: pbr.roughness_factor().clamp(0.08, 1.0),
            emissive: mat.emissive_factor(),
            alpha_cutoff: mat.alpha_cutoff().unwrap_or(0.0),
        });
    }

    // Build mesh primitives
    let mut primitives = Vec::new();
    let per_mesh = nameless_morph_meshes(&doc) > 1;
    for node in &nodes {
        let Some(mesh) = node.mesh() else {
            continue;
        };
        let node_skin_joints: Vec<usize> = node
            .skin()
            .map(|s| s.joints().map(|j| j.index()).collect())
            .unwrap_or_default();
        let is_skinned = !node_skin_joints.is_empty();
        let fallback_bone = node_to_bone.get(&node.index()).copied().unwrap_or(0);
        let unskinned_xform = if is_skinned {
            Mat4::IDENTITY
        } else {
            rest_world.get(fallback_bone).copied().unwrap_or(Mat4::IDENTITY)
        };

        for (pi, prim) in mesh.primitives().enumerate() {
            if prim.mode() != Mode::Triangles {
                continue;
            }
            let reader = prim.reader(|b| buffers.get(b.index()).map(|d| d.0.as_slice()));
            let Some(positions_iter) = reader.read_positions() else {
                continue;
            };
            let positions: Vec<[f32; 3]> = positions_iter.collect();
            let vcount = positions.len();
            if vcount == 0 {
                continue;
            }

            let normals: Vec<[f32; 3]> = reader
                .read_normals()
                .map(|it| it.collect())
                .unwrap_or_else(|| vec![[0.0, 1.0, 0.0]; vcount]);
            let had_normals = reader.read_normals().is_some();

            let uvs: Vec<[f32; 2]> = reader
                .read_tex_coords(0)
                .map(|tc| tc.into_f32().collect())
                .unwrap_or_else(|| vec![[0.0, 0.0]; vcount]);

            let joints_raw: Vec<[u16; 4]> = reader
                .read_joints(0)
                .map(|j| j.into_u16().collect())
                .unwrap_or_default();
            let weights_raw: Vec<[f32; 4]> = reader
                .read_weights(0)
                .map(|w| w.into_f32().collect())
                .unwrap_or_default();

            let mut vertices = Vec::with_capacity(vcount);
            for i in 0..vcount {
                let mut pos = Vec3::from(positions[i]);
                let mut nrm = Vec3::from(*normals.get(i).unwrap_or(&[0.0, 1.0, 0.0]));
                if !is_skinned {
                    pos = unskinned_xform.transform_point3(pos);
                    nrm = unskinned_xform.transform_vector3(nrm).normalize_or_zero();
                }
                let uv = *uvs.get(i).unwrap_or(&[0.0, 0.0]);

                let (joints, weights) = if is_skinned {
                    let jr = joints_raw.get(i).copied().unwrap_or([0; 4]);
                    let wr = weights_raw.get(i).copied().unwrap_or([1.0, 0.0, 0.0, 0.0]);
                    let mut mapped_j = [fallback_bone as u32; 4];
                    let mut mapped_w = [0.0_f32; 4];
                    let mut sum = 0.0_f32;
                    for k in 0..4 {
                        if wr[k] > 0.0 {
                            let bone_idx = node_skin_joints
                                .get(jr[k] as usize)
                                .and_then(|nid| node_to_bone.get(nid).copied())
                                .unwrap_or(fallback_bone);
                            mapped_j[k] = bone_idx as u32;
                            mapped_w[k] = wr[k];
                            sum += wr[k];
                        }
                    }
                    if sum > 1e-6 {
                        for w in &mut mapped_w {
                            *w /= sum;
                        }
                    } else {
                        mapped_j = [fallback_bone as u32, 0, 0, 0];
                        mapped_w = [1.0, 0.0, 0.0, 0.0];
                    }
                    (mapped_j, mapped_w)
                } else {
                    ([fallback_bone as u32, 0, 0, 0], [1.0, 0.0, 0.0, 0.0])
                };

                vertices.push(SkinnedVertex {
                    position: pos.to_array(),
                    normal: nrm.to_array(),
                    uv,
                    joints,
                    weights,
                });
            }

            let mut indices: Vec<u32> = reader
                .read_indices()
                .map(|ind| ind.into_u32().collect())
                .unwrap_or_else(|| (0..vcount as u32).collect());
            // A broken file can point past the vertices: such a triangle would stop drawing and exporting.
            indices = indices.chunks_exact(3).filter(|tri| tri.iter().all(|&i| (i as usize) < vcount)).flatten().copied().collect();

            if !had_normals {
                compute_flat_normals(&mut vertices, &indices);
            }

            let target_names = morph_names(&mesh);
            let mut morph_targets = Vec::new();
            // The vertices were moved by the node, so what a morph adds to them turns and grows with it.
            // The normals are scaled back to 1, so what is added to them has to be as well.
            let turn = Mat3::from_mat4(unskinned_xform);
            let normal_turn = turn * (1.0 / turn.determinant().abs().cbrt().max(1e-12));
            let turned = |d: [f32; 3], m: Mat3| if is_skinned { d } else { (m * Vec3::from(d)).to_array() };
            for (ti, (pos_it, nrm_it, _tan_it)) in reader.read_morph_targets().enumerate() {
                let name = morph_label(&target_names, &mesh, per_mesh, ti);
                let position_deltas: Vec<[f32; 3]> = pos_it.map(|it| it.map(|d| turned(d, turn)).collect()).unwrap_or_default();
                let normal_deltas: Vec<[f32; 3]> = nrm_it.map(|it| it.map(|d| turned(d, normal_turn)).collect()).unwrap_or_default();
                if !position_deltas.is_empty() || !normal_deltas.is_empty() {
                    morph_targets.push(crate::mesh::MorphTarget {
                        name,
                        position_deltas,
                        normal_deltas,
                    });
                }
            }

            let prim_name = format!(
                "{}_{}",
                mesh.name().unwrap_or("mesh"),
                pi
            );
            primitives.push(MeshPrimitive {
                name: prim_name,
                vertices,
                indices,
                material_index: prim.material().index(),
                morph_targets,
            });
        }
    }

    let clips = extract_gltf_clips(&doc, &buffers, &|node_idx| {
        node_to_bone.get(&node_idx).copied()
    });

    let mut model = Model {
        name: path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("Model")
            .to_string(),
        skeleton,
        primitives,
        materials,
        clips,
        bounds_min: Vec3::ZERO,
        bounds_max: Vec3::ZERO,
    };
    let rest_skin = model
        .skeleton
        .compute_skin_matrices(&model.skeleton.rest_pose());
    let (bmin, bmax) = model.compute_posed_bounds(&rest_skin);
    model.bounds_min = bmin;
    model.bounds_max = bmax;
    Ok(model)
}

pub fn load_gltf_clips(path: &Path, skeleton: &Skeleton) -> Result<Vec<Clip>, LoadError> {
    let (doc, buffers, _) =
        gltf::import(path).map_err(|e| LoadError::Gltf(e.to_string()))?;
    let node_names: HashMap<usize, String> = doc
        .nodes()
        .filter_map(|n| n.name().map(|name| (n.index(), name.to_string())))
        .collect();
    Ok(extract_gltf_clips(&doc, &buffers, &|node_idx| {
        node_names
            .get(&node_idx)
            .and_then(|name| skeleton.find_bone_by_name(name))
    }))
}

fn morph_names(mesh: &gltf::Mesh) -> Vec<String> {
    mesh.extras()
        .as_ref()
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw.get()).ok())
        .and_then(|v| {
            v.get("targetNames")?
                .as_array()
                .map(|arr| arr.iter().filter_map(|s| s.as_str().map(String::from)).collect())
        })
        .unwrap_or_default()
}

/// How many meshes have morphs the file does not name.
fn nameless_morph_meshes(doc: &gltf::Document) -> usize {
    doc.meshes().filter(|m| morph_names(m).is_empty() && m.primitives().any(|p| p.morph_targets().len() > 0)).count()
}

/// The name of morph `i`. `per_mesh`: several meshes have morphs without names, which must not become one curve.
fn morph_label(names: &[String], mesh: &gltf::Mesh, per_mesh: bool, i: usize) -> String {
    match (names.get(i), mesh.name()) {
        (Some(name), _) => name.clone(),
        (None, _) if !per_mesh => format!("Morph_{i}"),
        (None, Some(mesh_name)) => format!("{mesh_name}_Morph_{i}"),
        (None, None) => format!("mesh{}_Morph_{i}", mesh.index()),
    }
}

/// Splits a `weights` channel, which holds the weights of all morphs time after time, into keys per morph.
fn read_gltf_morph_keys(
    mesh: &gltf::Mesh,
    per_mesh: bool,
    times: &[f64],
    vals: &[f32],
    interp: Interpolation,
    out: &mut BTreeMap<String, Vec<(f64, f32)>>,
) {
    let rows = times.len() * if matches!(interp, Interpolation::CubicSpline) { 3 } else { 1 };
    if rows == 0 || vals.len() < rows {
        return;
    }
    let vals: Vec<&[f32]> = vals.chunks_exact(vals.len() / rows).collect();
    let names = morph_names(mesh);
    for m in 0..vals[0].len() {
        let mut keys = sample_cubic_or_linear(times, &vals, interp, |row| row[m].clamp(0.0, 1.0));
        if matches!(interp, Interpolation::Step) {
            // Face keys are always joined by a line: hold each one up to the next.
            keys = keys.windows(2).flat_map(|w| [w[0], (w[1].0, w[0].1)]).chain(keys.last().copied()).collect();
        }
        if keys.iter().any(|k| k.1 > 1e-4) {
            out.entry(morph_label(&names, mesh, per_mesh, m)).or_insert_with(|| thin_morph_keys(&keys));
        }
    }
}

fn extract_gltf_clips(
    doc: &gltf::Document,
    buffers: &[gltf::buffer::Data],
    map_node_to_bone: &dyn Fn(usize) -> Option<usize>,
) -> Vec<Clip> {
    let mut clips = Vec::new();
    let per_mesh = nameless_morph_meshes(doc) > 1;
    for (ai, anim) in doc.animations().enumerate() {
        let mut tracks_map: HashMap<usize, Track> = HashMap::new();
        let mut max_time = 0.0_f64;
        // A clip whose every channel is STEP was blocked (or exported) as Step: keep it that way.
        let mut any_channel = false;
        let mut all_step = true;

        let mut morph_tracks = BTreeMap::new();
        let mut gaps: Vec<f64> = Vec::new();

        for channel in anim.channels() {
            let node = channel.target().node();
            let is_morph = channel.target().property() == gltf::animation::Property::MorphTargetWeights;
            let bone = map_node_to_bone(node.index());
            if bone.is_none() && !is_morph {
                continue;
            }
            let sampler = channel.sampler();
            let interp = sampler.interpolation();
            if !is_morph {
                any_channel = true;
                all_step &= matches!(interp, Interpolation::Step);
            }
            let reader = channel.reader(|b| buffers.get(b.index()).map(|d| d.0.as_slice()));

            let times: Vec<f64> = match reader.read_inputs() {
                Some(it) => it.map(|t| t as f64).collect(),
                None => continue,
            };
            if let Some(&last_t) = times.last() {
                max_time = max_time.max(last_t);
            }
            // The last key sits on the end of the clip, which need not be a whole frame.
            let on_frames = &times[..if times.len() > 2 { times.len() - 1 } else { times.len() }];
            gaps.extend(on_frames.windows(2).map(|w| w[1] - w[0]));

            let Some(outputs) = reader.read_outputs() else {
                continue;
            };
            if let ReadOutputs::MorphTargetWeights(weights) = outputs {
                if let Some(mesh) = node.mesh() {
                    let vals: Vec<f32> = weights.into_f32().collect();
                    read_gltf_morph_keys(&mesh, per_mesh, &times, &vals, interp, &mut morph_tracks);
                }
                continue;
            }
            let Some(bone_index) = bone else { continue };
            let track = tracks_map.entry(bone_index).or_insert_with(|| Track {
                bone_index,
                translations: Vec::new(),
                rotations: Vec::new(),
                scales: Vec::new(),
                key_kinds: Vec::new(),
                key_tangents: Vec::new(),
            });

            match outputs {
                ReadOutputs::Translations(iter) => {
                    let vals: Vec<[f32; 3]> = iter.collect();
                    track.translations = sample_cubic_or_linear(&times, &vals, interp, |v| Vec3::from(v));
                }
                ReadOutputs::Rotations(iter) => {
                    let vals: Vec<[f32; 4]> = iter.into_f32().collect();
                    track.rotations = sample_cubic_or_linear(&times, &vals, interp, |v| {
                        Quat::from_xyzw(v[0], v[1], v[2], v[3]).normalize()
                    });
                }
                ReadOutputs::Scales(iter) => {
                    let vals: Vec<[f32; 3]> = iter.collect();
                    track.scales = sample_cubic_or_linear(&times, &vals, interp, |v| Vec3::from(v));
                }
                ReadOutputs::MorphTargetWeights(_) => unreachable!("read above"),
            }
        }

        let mut tracks: Vec<Track> = tracks_map.into_values().collect();
        tracks.sort_by_key(|t| t.bone_index);
        if !tracks.is_empty() || !morph_tracks.is_empty() {
            clips.push(Clip {
                name: anim
                    .name()
                    .map(ToOwned::to_owned)
                    .unwrap_or_else(|| format!("Anim_{ai}")),
                duration: max_time,
                fps: written_rate(&anim).unwrap_or_else(|| key_rate(&gaps)),
                tracks,
                interpolation: if any_channel && all_step {
                    crate::clip::Interpolation::Step
                } else {
                    crate::clip::Interpolation::Linear
                },
                looping: false,
                morph_tracks,
            });
        }
    }
    clips
}

/// The frames a second AnimStudio wrote next to the animation.
fn written_rate(anim: &gltf::Animation) -> Option<f32> {
    let extras: serde_json::Value = serde_json::from_str(anim.extras().as_ref()?.get()).ok()?;
    extras.get("fps")?.as_f64().filter(|fps| (1.0..=240.0).contains(fps)).map(|fps| fps as f32)
}

/// glTF does not say how many frames a second a clip has, but its keys lie on them: the rate most of the
/// `gaps` between keys fit. 30 when they do not tell.
fn key_rate(gaps: &[f64]) -> f32 {
    [24.0, 25.0, 30.0, 48.0, 50.0, 60.0, 120.0]
        .into_iter()
        .map(|fps| (gaps.iter().filter(|&d| (d * fps - 1.0).abs() < 0.02).count(), fps))
        .filter(|&(hits, _)| hits > 0)
        .max_by_key(|&(hits, _)| hits)
        .map_or(30.0, |(_, fps)| fps as f32)
}

fn sample_cubic_or_linear<T: Copy, U>(
    times: &[f64],
    vals: &[T],
    interp: Interpolation,
    convert: impl Fn(T) -> U,
) -> Vec<(f64, U)> {
    let is_cubic = matches!(interp, Interpolation::CubicSpline);
    let mut out = Vec::with_capacity(times.len());
    for (k, &t) in times.iter().enumerate() {
        let v_idx = if is_cubic { k * 3 + 1 } else { k };
        if let Some(&v) = vals.get(v_idx) {
            out.push((t, convert(v)));
        }
    }
    out
}

fn mark_with_ancestors(mut idx: usize, parent_of: &[Option<usize>], marked: &mut [bool]) {
    while !marked[idx] {
        marked[idx] = true;
        match parent_of[idx] {
            Some(p) => idx = p,
            None => break,
        }
    }
}

fn dfs_topo(
    idx: usize,
    children_of: &[Vec<usize>],
    visited: &mut HashSet<usize>,
    out: &mut Vec<usize>,
) {
    if !visited.insert(idx) {
        return;
    }
    out.push(idx);
    for &c in &children_of[idx] {
        dfs_topo(c, children_of, visited, out);
    }
}

fn compute_flat_normals(vertices: &mut [SkinnedVertex], indices: &[u32]) {
    let mut acc = vec![Vec3::ZERO; vertices.len()];
    for tri in indices.chunks_exact(3) {
        let (i0, i1, i2) = (tri[0] as usize, tri[1] as usize, tri[2] as usize);
        if i0 >= vertices.len() || i1 >= vertices.len() || i2 >= vertices.len() {
            continue;
        }
        let p0 = Vec3::from(vertices[i0].position);
        let p1 = Vec3::from(vertices[i1].position);
        let p2 = Vec3::from(vertices[i2].position);
        let n = (p1 - p0).cross(p2 - p0);
        acc[i0] += n;
        acc[i1] += n;
        acc[i2] += n;
    }
    for (v, n) in vertices.iter_mut().zip(acc.into_iter()) {
        v.normal = n.normalize_or(Vec3::Y).to_array();
    }
}

fn decode_gltf_image(img: &gltf::image::Data) -> Option<TextureData> {
    let (w, h) = (img.width, img.height);
    if w == 0 || h == 0 {
        return None;
    }
    let rgba = match img.format {
        Format::R8G8B8A8 => img.pixels.clone(),
        Format::R8G8B8 => img
            .pixels
            .chunks_exact(3)
            .flat_map(|c| [c[0], c[1], c[2], 255])
            .collect(),
        Format::R8G8 => img
            .pixels
            .chunks_exact(2)
            .flat_map(|c| [c[0], c[0], c[0], c[1]])
            .collect(),
        Format::R8 => img
            .pixels
            .iter()
            .flat_map(|&g| [g, g, g, 255])
            .collect(),
        _ => return None,
    };
    Some(TextureData {
        width: w,
        height: h,
        rgba: rgba.into(),
    })
}
