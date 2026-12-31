use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use glam::{Mat4, Quat, Vec3, Vec4};

use crate::audio::thin_morph_keys;
use crate::clip::{Clip, Track};
use crate::io::LoadError;
use crate::mesh::{Material, MeshPrimitive, Model, MorphTarget, SkinnedVertex, TextureData};
use crate::skeleton::{Bone, Skeleton, Transform};

pub fn ufbx_mat_to_glam(m: ufbx::Matrix) -> Mat4 {
    Mat4::from_cols(
        [m.m00 as f32, m.m10 as f32, m.m20 as f32, 0.0].into(),
        [m.m01 as f32, m.m11 as f32, m.m21 as f32, 0.0].into(),
        [m.m02 as f32, m.m12 as f32, m.m22 as f32, 0.0].into(),
        [m.m03 as f32, m.m13 as f32, m.m23 as f32, 1.0].into(),
    )
}

fn ufbx_tf_to_transform(tf: ufbx::Transform) -> Transform {
    Transform::new(
        Vec3::new(
            tf.translation.x as f32,
            tf.translation.y as f32,
            tf.translation.z as f32,
        ),
        Quat::from_xyzw(
            tf.rotation.x as f32,
            tf.rotation.y as f32,
            tf.rotation.z as f32,
            tf.rotation.w as f32,
        ),
        Vec3::new(tf.scale.x as f32, tf.scale.y as f32, tf.scale.z as f32),
    )
}

// Only undo a basis change written by AnimStudio. ufbx already turned the world
// (including the top node's translation), but leaves the bone frames in file axes.
fn converted_locals(scene: &ufbx::Scene) -> bool {
    scene.settings.props.find_prop(super::fbx_exporter::LOCAL_BASIS).is_some_and(|p| p.value_int == 1)
}

fn restore_local(mut tf: Transform, top: bool) -> Transform {
    let q = tf.rotation;
    tf.rotation = if top {
        (q * Quat::from_rotation_x(std::f32::consts::FRAC_PI_2)).normalize()
    } else {
        let v = tf.translation;
        tf.translation = Vec3::new(v.x, v.z, -v.y);
        Quat::from_xyzw(q.x, q.z, -q.y, q.w)
    };
    tf.scale = Vec3::new(tf.scale.x, tf.scale.z, tf.scale.y);
    tf
}

thread_local! {
    static EMBEDDED_ONLY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Chat routes synchronous session, project, prop and obstacle loaders through this scope.
/// A manual load on another thread or after this call keeps the normal texture search.
pub fn with_embedded_textures_only<T>(load: impl FnOnce() -> T) -> T {
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) { EMBEDDED_ONLY.set(self.0); }
    }
    let _restore = Restore(EMBEDDED_ONLY.replace(true));
    load()
}

fn default_fbx_opts<'a>() -> ufbx::LoadOpts<'a> {
    let mut opts = ufbx::LoadOpts::default();
    opts.target_axes = ufbx::CoordinateAxes::right_handed_y_up();
    opts.target_unit_meters = 1.0;
    opts.space_conversion = ufbx::SpaceConversion::ModifyGeometry;
    opts.geometry_transform_handling = ufbx::GeometryTransformHandling::Preserve;
    opts.normalize_normals = true;
    opts.generate_missing_normals = true;
    opts.clean_skin_weights = true;
    opts
}

pub fn load_fbx(path: &Path) -> Result<Model, LoadError> {
    read_fbx(path, false)
}

/// `as_saved` leaves the bones at rest in the pose the file was saved in.
pub(crate) fn read_fbx(path: &Path, as_saved: bool) -> Result<Model, LoadError> {
    let path_str = path.to_string_lossy();
    let scene = ufbx::load_file(&path_str, default_fbx_opts())
        .map_err(|e| LoadError::Fbx(format!("{e:?}")))?;

    // Collect relevant node element_ids: bones, skin cluster bone nodes, unskinned mesh nodes, and ancestors.
    let mut node_by_id: HashMap<u32, &ufbx::Node> = HashMap::new();
    for node in &scene.nodes {
        node_by_id.insert(node.element.element_id, node);
    }

    let mut relevant_ids: HashSet<u32> = HashSet::new();
    for node in &scene.nodes {
        if node.bone.is_some() {
            mark_node_ancestors(node, &mut relevant_ids);
        }
        if let Some(mesh) = node.mesh.as_ref() {
            if mesh.skin_deformers.is_empty() {
                mark_node_ancestors(node, &mut relevant_ids);
            } else {
                for def in &mesh.skin_deformers {
                    for cluster in &def.clusters {
                        if let Some(bnode) = cluster.bone_node.as_ref() {
                            mark_node_ancestors(bnode, &mut relevant_ids);
                        }
                    }
                }
            }
        }
    }

    // Fallback if scene has nodes but none marked
    if relevant_ids.is_empty() {
        for node in &scene.nodes {
            if !node.is_root {
                relevant_ids.insert(node.element.element_id);
            }
        }
    }

    // Emit topological node list from root_node (skipping the synthetic root_node itself if it has identity)
    let mut topo_nodes: Vec<&ufbx::Node> = Vec::new();
    let mut visited: HashSet<u32> = HashSet::new();
    for child in &scene.root_node.children {
        dfs_fbx_topo(child, &relevant_ids, &mut visited, &mut topo_nodes);
    }

    let mut id_to_bone: HashMap<u32, usize> = HashMap::new();
    for (i, n) in topo_nodes.iter().enumerate() {
        id_to_bone.insert(n.element.element_id, i);
    }

    // Record world-space inverse bind matrices from skin clusters:
    // `cluster.geometry_to_bone` maps mesh-local -> bone-local, so unifying mesh vertices
    // into bind-world space via `geom_to_world` gives `ibm = geometry_to_bone * geom_to_world.inverse()`.
    let local_z = converted_locals(&scene);
    let mut cluster_ibms: HashMap<usize, Mat4> = HashMap::new();
    for node in &scene.nodes {
        let Some(mesh) = node.mesh.as_ref() else {
            continue;
        };
        let geom_to_world = ufbx_mat_to_glam(node.geometry_to_world);
        let geom_world_inv = if geom_to_world.determinant().abs() > 1e-8 {
            geom_to_world.inverse()
        } else {
            Mat4::IDENTITY
        };
        for def in &mesh.skin_deformers {
            for cluster in &def.clusters {
                if let Some(bnode) = cluster.bone_node.as_ref() {
                    if let Some(&bidx) = id_to_bone.get(&bnode.element.element_id) {
                        cluster_ibms.entry(bidx).or_insert_with(|| {
                            let ibm = ufbx_mat_to_glam(cluster.geometry_to_bone) * geom_world_inv;
                            if local_z {
                                Mat4::from_cols(Vec4::X, -Vec4::Z, Vec4::Y, Vec4::W) * ibm
                            } else {
                                ibm
                            }
                        });
                    }
                }
            }
        }
    }

    let mut bones = Vec::with_capacity(topo_nodes.len());
    let mut rest_world = Vec::with_capacity(topo_nodes.len());
    for (i, node) in topo_nodes.iter().enumerate() {
        let parent_bone = node
            .parent
            .as_ref()
            .and_then(|p| id_to_bone.get(&p.element.element_id).copied());

        // When parent is None (direct child of scene.root_node), use node_to_world
        // so any root-level space transform is included; otherwise use local_transform.
        let rest_local = if parent_bone.is_none() {
            Transform::from_mat4_or_identity(ufbx_mat_to_glam(node.node_to_world))
        } else {
            ufbx_tf_to_transform(node.local_transform)
        };

        let rest_local = if local_z { restore_local(rest_local, parent_bone.is_none()) } else { rest_local };
        let world = match parent_bone {
            Some(pb) if pb < i => rest_world[pb] * rest_local.to_mat4(),
            _ => rest_local.to_mat4(),
        };
        rest_world.push(world);

        let inverse_bind = cluster_ibms
            .get(&i)
            .copied()
            .unwrap_or_else(|| world.inverse());

        bones.push(Bone {
            name: node.element.name.to_string(),
            parent: parent_bone,
            rest_local,
            inverse_bind,
        });
    }

    let mut skeleton = Skeleton { bones, fbx_frames: !local_z };
    if !as_saved {
        skeleton.rest_as_bound(&cluster_ibms);
    }

    // Materials
    let mut mat_id_to_idx: HashMap<u32, usize> = HashMap::new();
    let mut materials = Vec::with_capacity(scene.materials.len());
    let base_dir = path.parent().unwrap_or_else(|| Path::new("."));
    let fbm_dir = path
        .file_stem()
        .and_then(|s| s.to_str())
        .map(|s| base_dir.join(format!("{s}.fbm")));
    for mat in &scene.materials {
        let idx = materials.len();
        mat_id_to_idx.insert(mat.element.element_id, idx);
        materials.push(extract_fbx_material(mat, base_dir, fbm_dir.as_deref()));
    }

    // Meshes (unified in bind-world space via node.geometry_to_world)
    let mut primitives = Vec::new();
    for node in &scene.nodes {
        let Some(mesh) = node.mesh.as_ref() else {
            continue;
        };
        let fallback_bone = id_to_bone
            .get(&node.element.element_id)
            .copied()
            .unwrap_or(0);

        let skin = mesh.skin_deformers.first().map(|r| r.as_ref());
        let is_skinned = skin.is_some();
        let geom_to_world = ufbx_mat_to_glam(node.geometry_to_world);
        let geom_world_inv = if geom_to_world.determinant().abs() > 1e-8 {
            geom_to_world.inverse()
        } else {
            Mat4::IDENTITY
        };

        let mut cluster_bones: Vec<usize> = Vec::new();
        if let Some(def) = skin {
            for cluster in &def.clusters {
                let bidx = cluster
                    .bone_node
                    .as_ref()
                    .and_then(|bn| id_to_bone.get(&bn.element.element_id).copied())
                    .unwrap_or(fallback_bone);
                cluster_bones.push(bidx);
            }
        }

        let mesh_xform = if is_skinned {
            geom_to_world
        } else {
            let bone_ib = skeleton
                .bones
                .get(fallback_bone)
                .map(|b| b.inverse_bind)
                .unwrap_or(Mat4::IDENTITY);
            let bone_w = rest_world.get(fallback_bone).copied().unwrap_or(Mat4::IDENTITY);
            // At rest pose: bone_w * bone_ib * (mesh_xform * p_local) == geom_to_world * p_local
            let bw_ib = bone_w * bone_ib;
            if bw_ib.determinant().abs() > 1e-8 {
                bw_ib.inverse() * geom_to_world
            } else {
                geom_to_world
            }
        };
        let _ = geom_world_inv;
        let normal_xform = {
            let m3 = glam::Mat3::from_mat4(mesh_xform);
            if m3.determinant().abs() > 1e-8 {
                m3.inverse().transpose()
            } else {
                m3
            }
        };

        let mut tri_indices_buf: Vec<u32> = Vec::new();

        // Group faces by material_parts if present, else single primitive
        if !mesh.material_parts.is_empty() {
            for part in &mesh.material_parts {
                let mat_idx = mesh
                    .materials
                    .get(part.index as usize)
                    .and_then(|m| mat_id_to_idx.get(&m.element.element_id).copied());
                let prim = build_fbx_primitive(
                    &format!("{}_{}", node.element.name.as_ref(), part.index),
                    mesh,
                    part.face_indices.as_ref(),
                    skin,
                    &cluster_bones,
                    fallback_bone,
                    mesh_xform,
                    normal_xform,
                    mat_idx,
                    &mut tri_indices_buf,
                );
                if !prim.vertices.is_empty() {
                    primitives.push(prim);
                }
            }
        } else {
            let all_faces: Vec<u32> = (0..mesh.faces.len() as u32).collect();
            let mat_idx = mesh
                .materials
                .first()
                .and_then(|m| mat_id_to_idx.get(&m.element.element_id).copied());
            let prim = build_fbx_primitive(
                node.element.name.as_ref(),
                mesh,
                &all_faces,
                skin,
                &cluster_bones,
                fallback_bone,
                mesh_xform,
                normal_xform,
                mat_idx,
                &mut tri_indices_buf,
            );
            if !prim.vertices.is_empty() {
                primitives.push(prim);
            }
        }
    }

    let clips = extract_fbx_clips(
        &scene,
        local_z,
        &|node| id_to_bone.get(&node.element.element_id).copied(),
        &|bidx| skeleton.bones[bidx].parent.is_none(),
    );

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

pub fn load_fbx_clips(path: &Path, skeleton: &Skeleton) -> Result<Vec<Clip>, LoadError> {
    let path_str = path.to_string_lossy();
    let mut opts = default_fbx_opts();
    opts.ignore_geometry = true;
    let scene = ufbx::load_file(&path_str, opts)
        .map_err(|e| LoadError::Fbx(format!("{e:?}")))?;

    // The same file can be applied to its source GLB or directly to the
    // engine skeleton. Only the former needs the local change undone.
    let local_z = converted_locals(&scene) && !skeleton.fbx_frames && !skeleton.bones.iter()
        .find(|b| b.name.eq_ignore_ascii_case("root"))
        .and_then(|b| b.parent)
        .is_some_and(|p| {
            let wrap = skeleton.compute_world_matrices(&skeleton.rest_pose())[p];
            super::fbx_exporter::z_up_armature(wrap.as_dmat4())
        });
    let mut clips = extract_fbx_clips(
        &scene,
        local_z,
        &|node| skeleton.find_bone_by_name(&node.element.name),
        &|bidx| skeleton.bones[bidx].parent.is_none(),
    );
    if local_z {
        restore_target_frames(&scene, skeleton, &mut clips);
    }
    Ok(clips)
}

// Only for a clip applied to an existing Y-up skeleton. Model loading must
// keep the baked lengths and top transform because it has no omitted parent.
fn restore_target_frames(scene: &ufbx::Scene, skeleton: &Skeleton, clips: &mut [Clip]) {
    let (own, size) = super::fbx_exporter::rest_sizes(&skeleton.bones);
    let world = skeleton.compute_world_matrices(&skeleton.rest_pose());
    let mut above = HashMap::new();
    for node in &scene.root_node.children {
        let Some(b) = skeleton.find_bone_by_name(&node.element.name) else { continue };
        let Some(p) = skeleton.bones[b].parent else { continue };
        let wrap = world[p].as_dmat4();
        if wrap.determinant().abs() > 1e-15 {
            let (_, rotation, _) = wrap.to_scale_rotation_translation();
            above.insert(b, (wrap.inverse(), rotation.inverse().as_quat()));
        }
    }
    for track in clips.iter_mut().flat_map(|c| &mut c.tracks) {
        let b = track.bone_index;
        if let Some(&(inv, rotation)) = above.get(&b) {
            for (_, v) in &mut track.translations {
                *v = inv.transform_point3(v.as_dvec3()).as_vec3();
            }
            for (_, q) in &mut track.rotations {
                *q = (rotation * *q).normalize();
            }
        } else if let Some(p) = skeleton.bones[b].parent {
            if size[p].is_finite() && size[p] > 0.0 {
                for (_, v) in &mut track.translations {
                    *v = (v.as_dvec3() / size[p]).as_vec3();
                }
            }
        }
        for (_, scale) in &mut track.scales {
            *scale *= own[b] as f32;
        }
    }
}

fn extract_fbx_clips(
    scene: &ufbx::Scene,
    local_z: bool,
    map_node_to_bone: &dyn Fn(&ufbx::Node) -> Option<usize>,
    is_skeleton_root: &dyn Fn(usize) -> bool,
) -> Vec<Clip> {
    let fps = if scene.settings.frames_per_second > 1.0 {
        scene.settings.frames_per_second.clamp(24.0, 120.0)
    } else {
        30.0
    };

    // Blender puts the bones under an armature object. When that object and the first bone carry the same name
    // ("Armature"), both stand for one bone of the model, which then moves by the two together.
    let mut mapped_nodes: Vec<(Option<&ufbx::Node>, &ufbx::Node, usize)> = Vec::new();
    for node in &scene.nodes {
        if node.is_root {
            continue;
        }
        if let Some(bidx) = map_node_to_bone(node) {
            if node.children.iter().any(|c| map_node_to_bone(c) == Some(bidx)) {
                continue;
            }
            let wrapper = node.parent.as_deref().filter(|p| !p.is_root && map_node_to_bone(p) == Some(bidx));
            mapped_nodes.push((wrapper, node, bidx));
        }
    }

    let mut clips = Vec::new();
    for (si, stack) in scene.anim_stacks.iter().enumerate() {
        let t_begin = stack.time_begin;
        let t_end = stack.time_end;
        let duration = (t_end - t_begin).max(0.0);
        if duration <= 1e-6 || (mapped_nodes.is_empty() && scene.blend_channels.is_empty()) {
            continue;
        }

        let num_frames = ((duration * fps).round() as usize).max(1) + 1;
        let mut tracks: Vec<Track> = mapped_nodes
            .iter()
            .map(|&(_, _, bone_index)| Track {
                bone_index,
                translations: Vec::with_capacity(num_frames),
                rotations: Vec::with_capacity(num_frames),
                scales: Vec::with_capacity(num_frames),
                key_kinds: Vec::new(),
                key_tangents: Vec::new(),
            })
            .collect();
        let mut faces: Vec<Vec<(f64, f32)>> = vec![Vec::with_capacity(num_frames); scene.blend_channels.len()];

        for f in 0..num_frames {
            let local_t = if f + 1 == num_frames {
                duration
            } else {
                (f as f64) / fps
            };
            let eval_t = (t_begin + local_t).min(t_end);

            let local = |node: &ufbx::Node, bidx: usize| {
                let mut tf = ufbx_tf_to_transform(node.evaluate_transform(&stack.anim, eval_t));
                // ufbx bakes the axis conversion into the file's top node. A clip file without the
                // model's armature node puts it on a bone whose skeleton parent already carries it,
                // so take it back out or the body is rotated twice and lies down.
                let top = node.parent.as_ref().is_some_and(|p| p.is_root);
                if local_z {
                    tf = restore_local(tf, top);
                } else if top && !is_skeleton_root(bidx) {
                    let q = node.adjust_pre_rotation;
                    let inv = Quat::from_xyzw(q.x as f32, q.y as f32, q.z as f32, q.w as f32).inverse();
                    tf.rotation = (inv * tf.rotation).normalize();
                    tf.translation = inv * tf.translation;
                }
                // If direct child of scene root_node and root_node has non-identity transform, compose it
                if let Some(parent) = node.parent.as_ref() {
                    if parent.is_root {
                        let root_m = ufbx_mat_to_glam(parent.node_to_world);
                        if !mat4_approx_eq(root_m, Mat4::IDENTITY) {
                            tf = Transform::from_mat4_or_identity(root_m * tf.to_mat4());
                        }
                    }
                }
                tf
            };
            for (ti, &(wrapper, node, bidx)) in mapped_nodes.iter().enumerate() {
                let mut tf = local(node, bidx);
                if let Some(w) = wrapper {
                    tf = Transform::from_mat4_or_identity(local(w, bidx).to_mat4() * tf.to_mat4());
                }
                tracks[ti].translations.push((local_t, tf.translation));
                tracks[ti].rotations.push((local_t, tf.rotation));
                tracks[ti].scales.push((local_t, tf.scale));
            }
            for (keys, channel) in faces.iter_mut().zip(&scene.blend_channels) {
                let w = channel.evaluate_blend_weight(&stack.anim, eval_t) as f32;
                keys.push((local_t, w.clamp(0.0, 1.0)));
            }
        }
        let mut morph_tracks = BTreeMap::new();
        for (keys, channel) in faces.iter().zip(&scene.blend_channels) {
            if keys.iter().any(|k| k.1 > 1e-4) {
                morph_tracks.entry(morph_name(channel)).or_insert_with(|| thin_morph_keys(keys));
            }
        }
        if tracks.is_empty() && morph_tracks.is_empty() {
            continue;
        }

        clips.push(Clip {
            name: if stack.element.name.is_empty() {
                format!("Take_{si}")
            } else {
                stack.element.name.to_string()
            },
            duration,
            fps: fps as f32,
            tracks,
            interpolation: Default::default(),
            looping: false,
            morph_tracks,
        });
    }
    clips
}

fn morph_name(channel: &ufbx::BlendChannel) -> String {
    let shape = channel.target_shape.as_ref().map_or("", |s| s.element.name.as_ref());
    Some(channel.element.name.as_ref()).filter(|n| !n.is_empty()).unwrap_or(shape).to_string()
}

/// The blend shapes of `mesh` for vertices that were copied from its control points `from`.
/// shortcut: a channel with steps in between keeps only its last shape, until a model needs the steps.
fn read_fbx_morphs(mesh: &ufbx::Mesh, from: &[usize], mesh_xform: Mat4, normal_xform: glam::Mat3) -> Vec<MorphTarget> {
    let turn = glam::Mat3::from_mat4(mesh_xform);
    // The normals are scaled back to 1, so what is added to them has to be as well.
    let normal_turn = normal_xform * (1.0 / normal_xform.determinant().abs().cbrt().max(1e-12));
    let spread = |shape: &ufbx::BlendShape, offsets: &[ufbx::Vec3], turn: glam::Mat3| -> Vec<[f32; 3]> {
        let mut moved = vec![Vec3::ZERO; mesh.num_vertices];
        for (&v, d) in shape.offset_vertices.iter().zip(offsets) {
            if let Some(m) = moved.get_mut(v as usize) {
                *m = turn * Vec3::new(d.x as f32, d.y as f32, d.z as f32);
            }
        }
        if from.iter().all(|&v| moved[v] == Vec3::ZERO) {
            return Vec::new();
        }
        from.iter().map(|&v| moved[v].to_array()).collect()
    };
    mesh.blend_deformers
        .iter()
        .flat_map(|d| &d.channels)
        .filter_map(|channel| {
            let shape = channel.target_shape.as_ref()?;
            Some(MorphTarget {
                name: morph_name(channel),
                position_deltas: spread(shape, &shape.position_offsets, turn),
                normal_deltas: spread(shape, &shape.normal_offsets, normal_turn),
            })
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn build_fbx_primitive(
    name: &str,
    mesh: &ufbx::Mesh,
    face_indices: &[u32],
    skin: Option<&ufbx::SkinDeformer>,
    cluster_bones: &[usize],
    fallback_bone: usize,
    mesh_xform: Mat4,
    normal_xform: glam::Mat3,
    material_index: Option<usize>,
    tri_indices_buf: &mut Vec<u32>,
) -> MeshPrimitive {
    let mut vertices = Vec::new();
    let mut from = Vec::new();
    let mut indices = Vec::new();

    for &face_idx in face_indices {
        let Some(&face) = mesh.faces.get(face_idx as usize) else {
            continue;
        };
        let num_tris = ufbx::triangulate_face_vec(tri_indices_buf, mesh, face);
        for &mesh_corner_idx in tri_indices_buf.iter().take(num_tris as usize * 3) {
            let ci = mesh_corner_idx as usize;
            let vi = mesh.vertex_indices[ci] as usize;

            let p_raw = mesh.vertices[vi];
            let pos = mesh_xform.transform_point3(Vec3::new(p_raw.x as f32, p_raw.y as f32, p_raw.z as f32));

            let nrm = if mesh.vertex_normal.exists {
                let nr = mesh.vertex_normal[ci];
                (normal_xform * Vec3::new(nr.x as f32, nr.y as f32, nr.z as f32)).normalize_or(Vec3::Y)
            } else {
                Vec3::Y
            };

            let uv = if mesh.vertex_uv.exists {
                let uvr = mesh.vertex_uv[ci];
                [uvr.x as f32, 1.0 - (uvr.y as f32)]
            } else {
                [0.0, 0.0]
            };

            let (joints, weights) = if let Some(def) = skin {
                if let Some(sv) = def.vertices.get(vi) {
                    let begin = sv.weight_begin as usize;
                    let count = sv.num_weights as usize;
                    let mut top = [(0_usize, 0.0_f32); 4];

                    for w_idx in begin..(begin + count) {
                        let Some(sw) = def.weights.get(w_idx) else {
                            continue;
                        };
                        let w = sw.weight as f32;
                        if w <= 0.0 {
                            continue;
                        }
                        let bidx = cluster_bones
                            .get(sw.cluster_index as usize)
                            .copied()
                            .unwrap_or(fallback_bone);
                        // Insert into top 4
                        if w > top[3].1 {
                            top[3] = (bidx, w);
                            top.sort_by(|a, b| b.1.total_cmp(&a.1));
                        }
                    }

                    let sum: f32 = top.iter().map(|t| t.1).sum();
                    if sum > 1e-6 {
                        (
                            [top[0].0 as u32, top[1].0 as u32, top[2].0 as u32, top[3].0 as u32],
                            [top[0].1 / sum, top[1].1 / sum, top[2].1 / sum, top[3].1 / sum],
                        )
                    } else {
                        ([fallback_bone as u32, 0, 0, 0], [1.0, 0.0, 0.0, 0.0])
                    }
                } else {
                    ([fallback_bone as u32, 0, 0, 0], [1.0, 0.0, 0.0, 0.0])
                }
            } else {
                ([fallback_bone as u32, 0, 0, 0], [1.0, 0.0, 0.0, 0.0])
            };

            let out_idx = vertices.len() as u32;
            from.push(vi);
            vertices.push(SkinnedVertex {
                position: pos.to_array(),
                normal: nrm.to_array(),
                uv,
                joints,
                weights,
            });
            indices.push(out_idx);
        }
    }

    MeshPrimitive {
        name: name.to_string(),
        vertices,
        indices,
        material_index,
        morph_targets: read_fbx_morphs(mesh, &from, mesh_xform, normal_xform),
    }
}

fn extract_fbx_material(
    mat: &ufbx::Material,
    base_dir: &Path,
    fbm_dir: Option<&Path>,
) -> Material {
    let base_color = if mat.pbr.base_color.has_value {
        let v = mat.pbr.base_color.value_vec4;
        [v.x as f32, v.y as f32, v.z as f32, 1.0]
    } else if mat.fbx.diffuse_color.has_value {
        let v = mat.fbx.diffuse_color.value_vec4;
        [v.x as f32, v.y as f32, v.z as f32, 1.0]
    } else {
        [0.8, 0.8, 0.82, 1.0]
    };

    let mut tex_ref = mat
        .pbr
        .base_color
        .texture
        .as_deref()
        .or(mat.fbx.diffuse_color.texture.as_deref());

    if tex_ref.is_none() {
        for mt in &mat.textures {
            let prop = format!("{} {}", mt.material_prop.as_ref(), mt.shader_prop.as_ref())
                .to_ascii_lowercase();
            let is_non_color = prop.contains("normal")
                || prop.contains("bump")
                || prop.contains("rough")
                || prop.contains("metal")
                || prop.contains("spec")
                || prop.contains("ao")
                || prop.contains("occlusion")
                || prop.contains("emiss");
            if !is_non_color {
                tex_ref = Some(mt.texture.as_ref());
                break;
            }
        }
    }

    let tex_data = tex_ref.and_then(|tex| decode_fbx_texture(tex, base_dir, fbm_dir));

    Material {
        name: mat.element.name.to_string(),
        base_color,
        base_color_texture: tex_data,
        metallic: 0.05,
        roughness: 0.58,
        emissive: [0.0; 3],
        alpha_cutoff: 0.0,
    }
}

fn decode_fbx_texture(
    tex: &ufbx::Texture,
    base_dir: &Path,
    fbm_dir: Option<&Path>,
) -> Option<TextureData> {
    if tex.content.size > 0 {
        if let Ok(img) = image::load_from_memory(tex.content.as_ref()) {
            let rgba = img.to_rgba8();
            return Some(TextureData {
                width: rgba.width(),
                height: rgba.height(),
                rgba: rgba.into_raw().into(),
            });
        }
    }

    if EMBEDDED_ONLY.get() { return None; }
    let candidates = [
        tex.relative_filename.as_ref(),
        tex.filename.as_ref(),
        tex.absolute_filename.as_ref(),
    ];
    for c in candidates {
        if c.is_empty() {
            continue;
        }
        let p = Path::new(c);
        let mut tries: Vec<PathBuf> = Vec::new();
        if p.is_absolute() {
            tries.push(p.to_path_buf());
        } else {
            tries.push(base_dir.join(p));
        }
        if let Some(fname) = p.file_name() {
            tries.push(base_dir.join(fname));
            if let Some(fbm) = fbm_dir {
                tries.push(fbm.join(fname));
            }
        }
        for candidate_path in tries {
            if candidate_path.exists() {
                if let Ok(img) = image::open(&candidate_path) {
                    let rgba = img.to_rgba8();
                    return Some(TextureData {
                        width: rgba.width(),
                        height: rgba.height(),
                        rgba: rgba.into_raw().into(),
                    });
                }
            }
        }
    }
    None
}

fn mark_node_ancestors(node: &ufbx::Node, marked: &mut HashSet<u32>) {
    let mut cur: Option<&ufbx::Node> = Some(node);
    while let Some(n) = cur {
        if n.is_root {
            break;
        }
        if !marked.insert(n.element.element_id) {
            break;
        }
        cur = n.parent.as_deref();
    }
}

fn dfs_fbx_topo<'a>(
    node: &'a ufbx::Node,
    relevant: &HashSet<u32>,
    visited: &mut HashSet<u32>,
    out: &mut Vec<&'a ufbx::Node>,
) {
    let id = node.element.element_id;
    if !relevant.contains(&id) || !visited.insert(id) {
        return;
    }
    out.push(node);
    for child in &node.children {
        dfs_fbx_topo(child, relevant, visited, out);
    }
}

fn mat4_approx_eq(a: Mat4, b: Mat4) -> bool {
    a.to_cols_array()
        .iter()
        .zip(b.to_cols_array().iter())
        .all(|(x, y)| (x - y).abs() < 1e-4)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::io::{load_clips_for_skeleton, load_model};
    use std::path::Path;

    #[test]
    fn ufbx_matrix_conversion() {
        let m = ufbx::Matrix {
            m00: 1.0,
            m10: 0.0,
            m20: 0.0,
            m01: 0.0,
            m11: 0.0,
            m21: 1.0,
            m02: 0.0,
            m12: -1.0,
            m22: 0.0,
            m03: 1.5,
            m13: 2.0,
            m23: -3.0,
        };
        let gm = ufbx_mat_to_glam(m);
        let p = gm.transform_point3(Vec3::new(0.0, 1.0, 0.0));
        assert!((p - Vec3::new(1.5, 2.0, -2.0)).length() < 1e-5);
    }

    #[test]
    fn load_sample_glb_heavenly_demon() {
        let p = Path::new(r"D:\3dmaking\outputs\heavenly_demon\HeavenlyDemon.glb");
        if !p.exists() {
            return;
        }
        let model = load_model(p).expect("load HeavenlyDemon.glb");
        assert!(!model.skeleton.bones.is_empty(), "expected bones");
        assert!(model.total_vertices() > 0, "expected vertices");
        let height = model.bounds_max.y - model.bounds_min.y;
        assert!(height > 0.5 && height < 3.0, "unexpected GLB height {height}");
        for prim in &model.primitives {
            for v in &prim.vertices {
                let wsum: f32 = v.weights.iter().sum();
                assert!((wsum - 1.0).abs() < 1e-3, "unnormalized weight {wsum}");
            }
        }
        let skin = model.skeleton.compute_skin_matrices(&model.skeleton.rest_pose());
        assert!(skin.iter().all(|m| m.is_finite()));
    }

    #[test]
    fn load_sample_fbx_and_motion() {
        let sk_path = Path::new(r"D:\3dmaking\outputs\HeavenlyDemon_unreal_20261029\SK_HeavenlyDemon.fbx");
        let anim_path = Path::new(r"D:\3dmaking\outputs\heavenly_demon_motion\fbx\HD_01_Cheonma_Gunrimbo.fbx");
        if !sk_path.exists() || !anim_path.exists() {
            return;
        }
        let model = load_model(sk_path).expect("load SK_HeavenlyDemon.fbx");
        assert!(!model.skeleton.bones.is_empty(), "expected FBX bones");
        assert!(model.total_vertices() > 0, "expected FBX vertices");
        let height = model.bounds_max.y - model.bounds_min.y;
        assert!(height > 0.5 && height < 3.0, "unexpected FBX height {height}");

        let clips = load_clips_for_skeleton(anim_path, &model.skeleton).expect("load FBX clips");
        assert!(!clips.is_empty(), "expected clips from motion FBX");
        let clip = &clips[0];
        assert!(clip.duration > 0.0, "expected clip duration > 0");
        assert!(clip.tracks.len() > 10, "expected >10 matched tracks, got {}", clip.tracks.len());

        let rest = model.skeleton.rest_pose();
        let posed = crate::clip::sample_pose(&model.skeleton, clip, 0.5_f64.min(clip.duration));
        let skin = model.skeleton.compute_skin_matrices(&posed);
        assert!(skin.iter().all(|m| m.is_finite()));

        let any_changed = rest
            .iter()
            .zip(posed.iter())
            .any(|(a, b)| a.rotation.dot(b.rotation).abs() < 0.999);
        assert!(any_changed, "expected animated pose to differ from rest pose");
    }

    #[test]
    fn anim_fbx_without_armature_node_stays_upright() {
        // UE-exported clips lack the mesh FBX's armature node, so their top bone sits under the file root.
        let dir = Path::new(r"C:\Users\jin\Documents\DoM_SourceArt\Monster\_all_monsters_export\09_KnightSpearShield");
        let sk_path = dir.join("SK_DOM_KnightV3.fbx");
        let anim_path = dir.join("anims").join("A_DOM_KnightV3S_Idle.fbx");
        if !sk_path.exists() || !anim_path.exists() {
            return;
        }
        let model = load_model(&sk_path).expect("load knight");
        let clips = load_clips_for_skeleton(&anim_path, &model.skeleton).expect("load idle");
        let posed = crate::clip::sample_pose(&model.skeleton, &clips[0], 0.0);
        let world = model.skeleton.compute_world_matrices(&posed);
        let pelvis = model.skeleton.find_bone_by_name("pelvis").unwrap();
        let y = world[pelvis].w_axis.y;
        assert!(y > 0.8, "pelvis should stay ~1.3 m up (Y-up), got {y}");
    }
}
