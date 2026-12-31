use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;

use glam::{DMat3, DMat4, DQuat, DVec3};
use serde::{Deserialize, Serialize};

use crate::audio::morph_keys_to_write;
use crate::curve::euler_xyz_deg;
use crate::io::fbx_writer::{file_bytes, Node, CREATION_TIME, FILE_ID};
use crate::io::glb_exporter::animated_bones;
use crate::io::LoadError;
use crate::layer::LayerStack;
use crate::mesh::{Model, MorphTarget, SkinnedVertex};
use crate::skeleton::Transform;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FbxPreset {
    Unreal,
    Unity,
}

/// FBX counts time in these per second.
const TICKS: f64 = 46_186_158_000.0;
const APP: &str = "AnimStudio";
// ufbx converts only the scene axes. Older files and rigs already in FBX axes need no local undo.
pub(super) const LOCAL_BASIS: &str = "AnimStudioLocalYToZ";

pub fn export_fbx(
    path: &Path,
    model: &Model,
    stacks: &[LayerStack],
    preset: FbxPreset,
) -> Result<(), LoadError> {
    let rig = Rig::new(model, stacks, preset);
    let mut scene = Scene::default();
    let bones = add_skeleton(&mut scene, model, &rig);
    let channels = add_mesh(&mut scene, model, &rig, &bones);
    let takes = add_clips(&mut scene, model, &rig, &bones, &channels, stacks);

    // One rate for the whole file: the finest, so no clip is thinned out.
    let fps = stacks.iter().map(|s| s.fps()).fold(0.0_f32, f32::max);
    let top = scene.into_file(preset, rig.basis != DQuat::IDENTITY, if fps >= 1.0 { fps as f64 } else { 60.0 }, takes);
    let bytes = file_bytes(&top)
        .ok_or_else(|| LoadError::Fbx("파일이 4GB를 넘어 FBX로 쓸 수 없습니다. 클립을 나눠 내보내세요.".to_string()))?;
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, bytes)?;
    Ok(())
}

/// Bones above one named `root`. Files exported from Unreal wrap the skeleton in a node that the
/// loader turns into a bone, but the Unreal skeleton starts at `root` and rejects an extra parent.
/// Empty when such a bone is skinned or animated: then it is a real part of the rig.
fn unreal_wrapper_bones(model: &Model, stacks: &[LayerStack]) -> Vec<usize> {
    let bones = &model.skeleton.bones;
    let mut cur = bones
        .iter()
        .position(|b| b.name.eq_ignore_ascii_case("root"))
        .and_then(|i| bones[i].parent);
    let mut out = Vec::new();
    while let Some(i) = cur {
        out.push(i);
        cur = bones[i].parent;
    }
    let skinned = model.primitives.iter().flat_map(|p| &p.vertices).any(|v| {
        v.joints.iter().zip(&v.weights).any(|(&j, &w)| w > 0.0 && out.contains(&(j as usize)))
    });
    // Keys that only hold the rest pose do not count.
    let moves = |t: &crate::clip::Track| {
        let rest = bones[t.bone_index].rest_local;
        t.translations.iter().any(|(_, v)| v.distance(rest.translation) > 1e-4)
            || t.rotations.iter().any(|(_, q)| q.angle_between(rest.rotation) > 1e-3)
            || t.scales.iter().any(|(_, v)| v.distance(rest.scale) > 1e-4)
    };
    let animated = stacks.iter().any(|s| {
        std::iter::once(&s.base)
            .chain(s.layers.iter().map(|l| &l.clip))
            .any(|c| c.tracks.iter().any(|t| out.contains(&t.bone_index) && moves(t)))
    });
    if skinned || animated {
        out.clear();
    }
    out
}

// ufbx leaves Z-up locals below an armature that maps +Z to world +Y.
// Keep these frames both on export and when applying a clip to that skeleton.
pub(super) fn z_up_armature(wrap: DMat4) -> bool {
    wrap.transform_vector3(DVec3::Z).normalize_or_zero().distance(DVec3::Y) < 1e-5
}

/// How the model's bones (metres, Y up) lie in the file.
///
/// Change both the scene and the bone frames. Fold uniform rest scale (e.g. Blender's 100 or 0.01)
/// into descendant lengths so the engine gets unit bones.
struct Rig {
    /// Units in a metre.
    unit: f64,
    /// From Y up to the file's up.
    turn: DQuat,
    /// From the model's bone-local axes to the file's, independent of the scene turn.
    basis: DQuat,
    /// Goes in front of the top bones: the turn and the bones that are left out.
    above: DMat4,
    left_out: Vec<usize>,
    /// The even size of each bone at rest, on its own and with its parents'.
    own_size: Vec<f64>,
    size: Vec<f64>,
}

// The exporter folds uniform rest scales into bone lengths. Reapplying a
// converted clip to its source rig must undo the same factors.
pub(super) fn rest_sizes(bones: &[crate::skeleton::Bone]) -> (Vec<f64>, Vec<f64>) {
    let own_size: Vec<f64> = bones
        .iter()
        .map(|b| {
            let s = b.rest_local.scale.as_dvec3();
            let even = s.x > 0.0 && (s - DVec3::splat(s.x)).abs().max_element() < 1e-3 * s.x;
            if even { s.x } else { 1.0 }
        })
        .collect();
    let mut size: Vec<f64> = Vec::with_capacity(bones.len());
    for (b, own) in bones.iter().zip(&own_size) {
        size.push(own * b.parent.map_or(1.0, |p| size[p]));
    }
    (own_size, size)
}

impl Rig {
    fn new(model: &Model, stacks: &[LayerStack], preset: FbxPreset) -> Self {
        let (unit, turn, left_out) = match preset {
            FbxPreset::Unreal => {
                (100.0, DQuat::from_rotation_x(std::f64::consts::FRAC_PI_2), unreal_wrapper_bones(model, stacks))
            }
            FbxPreset::Unity => (1.0, DQuat::IDENTITY, Vec::new()),
        };
        let bones = &model.skeleton.bones;
        let (own_size, size) = rest_sizes(bones);
        let wrap = left_out.first().map_or(DMat4::IDENTITY, |&top| {
            model.skeleton.compute_world_matrices(&model.skeleton.rest_pose())[top].as_dmat4()
        });
        let basis = if model.skeleton.fbx_frames || z_up_armature(wrap) { DQuat::IDENTITY } else { turn };
        Self { unit, turn, basis, above: DMat4::from_quat(turn) * wrap, left_out, own_size, size }
    }

    fn parent(&self, model: &Model, bone: usize) -> Option<usize> {
        model.skeleton.bones[bone].parent.filter(|p| !self.left_out.contains(p))
    }

    /// `tf`, a pose of `bone` against its parent, as the file has it.
    fn local(&self, model: &Model, bone: usize, tf: Transform) -> (DVec3, DQuat, DVec3) {
        let (at, turn) = (tf.translation.as_dvec3(), tf.rotation.as_dquat().normalize());
        let scale = tf.scale.as_dvec3() / self.own_size[bone];
        // Parent frame on the left, inverse bone frame on the right. The top
        // already includes the scene turn and any omitted armature in "above".
        let (at, rotation) = match self.parent(model, bone) {
            Some(p) => (self.basis * at * self.size[p], self.basis * turn),
            None => {
                let (_, above, _) = self.above.to_scale_rotation_translation();
                (self.above.transform_point3(at), above * turn)
            }
        };
        let scale = if self.basis == DQuat::IDENTITY { scale } else { DVec3::new(scale.x, scale.z, scale.y) };
        (at * self.unit, (rotation * self.basis.inverse()).normalize(), scale)
    }

    fn world_at_rest(&self, model: &Model) -> Vec<DMat4> {
        let mut world: Vec<DMat4> = Vec::with_capacity(model.skeleton.bones.len());
        for (i, b) in model.skeleton.bones.iter().enumerate() {
            let (t, r, s) = self.local(model, i, b.rest_local);
            let local = DMat4::from_scale_rotation_translation(s, r, t);
            world.push(self.parent(model, i).map_or(local, |p| world[p] * local));
        }
        world
    }

    /// Where `bone` stood when the skin was bound to it.
    fn world_at_bind(&self, model: &Model, bone: usize) -> DMat4 {
        let bind = model.skeleton.bones[bone].inverse_bind.as_dmat4().inverse();
        let axes = DMat3::from_quat(self.turn) * DMat3::from_mat4(bind)
            * DMat3::from_quat(self.basis.inverse()) * (1.0 / self.size[bone]);
        let mut out = DMat4::from_mat3(axes);
        out.w_axis = (self.turn * bind.w_axis.truncate() * self.unit).extend(1.0);
        out
    }

    fn dir(&self, v: [f32; 3]) -> [f64; 3] {
        let v = v.map(f64::from);
        // `turn` without its rounding.
        if self.turn == DQuat::IDENTITY { v } else { [v[0], -v[2], v[1]] }
    }

    fn point(&self, v: [f32; 3]) -> [f64; 3] {
        self.dir(v).map(|x| x * self.unit)
    }
}

/// The angles FBX wants (X first, then Y, then Z), on the branch closest to `prev` so that no curve jumps by half a turn.
fn fbx_euler(q: DQuat, prev: Option<[f32; 3]>) -> [f32; 3] {
    // Undoing the turn goes through the same angles backwards, which is the order `euler_xyz_deg` knows.
    let back = |deg: [f32; 3]| deg.map(|a| -a);
    back(euler_xyz_deg(q.inverse().as_quat(), prev.map(back)))
}

/// The objects of the file and what hangs on what.
#[derive(Default)]
struct Scene {
    objects: Vec<Node>,
    links: Vec<Node>,
    last_id: i64,
}

struct Take {
    name: String,
    end: i64,
}

impl Scene {
    fn id(&mut self) -> i64 {
        self.last_id += 1;
        1_000_000 + self.last_id
    }

    /// `child` belongs to `parent`; 0 is the scene.
    fn link(&mut self, child: i64, parent: i64) {
        self.links.push(Node::new("C").str("OO").i64(child).i64(parent));
    }

    /// `child` drives the property `prop` of `parent`.
    fn link_prop(&mut self, child: i64, parent: i64, prop: &str) {
        self.links.push(Node::new("C").str("OP").i64(child).i64(parent).str(prop));
    }

    fn into_file(self, preset: FbxPreset, local_z: bool, fps: f64, takes: Vec<Take>) -> Vec<Node> {
        let mut counts: BTreeMap<&str, i32> = BTreeMap::from([("GlobalSettings", 1)]);
        for o in &self.objects {
            *counts.entry(o.name).or_default() += 1;
        }
        let mut definitions = Node::new("Definitions")
            .with(Node::new("Version").i32(100))
            .with(Node::new("Count").i32(counts.values().sum()));
        for (kind, n) in counts {
            definitions.add(Node::new("ObjectType").str(kind).with(Node::new("Count").i32(n)));
        }
        let mut objects = Node::new("Objects");
        self.objects.into_iter().for_each(|o| objects.add(o));
        let mut links = Node::new("Connections");
        self.links.into_iter().for_each(|l| links.add(l));
        let mut take_list = Node::new("Takes").with(Node::new("Current").str(""));
        for t in &takes {
            let span = |name| Node::new(name).i64(0).i64(t.end);
            take_list.add(
                Node::new("Take")
                    .str(&t.name)
                    .with(Node::new("FileName").str(&format!("{}.tak", t.name)))
                    .with(span("LocalTime"))
                    .with(span("ReferenceTime")),
            );
        }
        let document = Node::new("Document")
            .i64(1_000_000)
            .str("Scene")
            .str("Scene")
            .with(props(vec![
                prop("SourceObject", "object", "", ""),
                prop("ActiveAnimStackName", "KString", "", "").str(takes.first().map_or("", |t| &t.name)),
            ]))
            .with(Node::new("RootNode").i64(0));
        vec![
            header(),
            Node::new("FileId").bytes(&FILE_ID),
            Node::new("CreationTime").str(CREATION_TIME),
            Node::new("Creator").str(APP),
            settings(preset, local_z, fps, takes.iter().map(|t| t.end).max().unwrap_or(TICKS as i64)),
            Node::new("Documents").with(Node::new("Count").i32(1)).with(document),
            Node::new("References"),
            definitions,
            objects,
            links,
            take_list,
        ]
    }
}

fn object(kind: &'static str, id: i64, name: &str, class: &str, sub: &str) -> Node {
    Node::new(kind).i64(id).str(&format!("{name}\0\u{1}{class}")).str(sub)
}

fn props(list: Vec<Node>) -> Node {
    let mut out = Node::new("Properties70");
    list.into_iter().for_each(|p| out.add(p));
    out
}

/// A property without its values.
fn prop(name: &str, kind: &str, label: &str, flags: &str) -> Node {
    Node::new("P").str(name).str(kind).str(label).str(flags)
}

fn prop_int(name: &str, v: i32) -> Node {
    prop(name, "int", "Integer", "").i32(v)
}

fn prop_enum(name: &str, v: i32) -> Node {
    prop(name, "enum", "", "").i32(v)
}

fn prop_time(name: &str, v: i64) -> Node {
    prop(name, "KTime", "Time", "").i64(v)
}

fn prop_lcl(name: &str, v: [f64; 3]) -> Node {
    prop(name, name, "", "A").f64(v[0]).f64(v[1]).f64(v[2])
}

fn header() -> Node {
    let mut stamp = Node::new("CreationTimeStamp").with(Node::new("Version").i32(1000));
    for (name, v) in [("Year", 1970), ("Month", 1), ("Day", 1), ("Hour", 10), ("Minute", 0), ("Second", 0), ("Millisecond", 0)] {
        stamp.add(Node::new(name).i32(v));
    }
    let mut meta = Node::new("MetaData").with(Node::new("Version").i32(100));
    for name in ["Title", "Subject", "Author", "Keywords", "Revision", "Comment"] {
        meta.add(Node::new(name).str(""));
    }
    let text = |name: &str, v: &str| prop(name, "KString", "", "").str(v);
    let version = env!("CARGO_PKG_VERSION");
    let info = Node::new("SceneInfo")
        .str("GlobalInfo\0\u{1}SceneInfo")
        .str("UserData")
        .with(Node::new("Type").str("UserData"))
        .with(Node::new("Version").i32(100))
        .with(meta)
        .with(props(vec![
            prop("Original", "Compound", "", ""),
            text("Original|ApplicationVendor", APP),
            text("Original|ApplicationName", APP),
            text("Original|ApplicationVersion", version),
            prop("LastSaved", "Compound", "", ""),
            text("LastSaved|ApplicationVendor", APP),
            text("LastSaved|ApplicationName", APP),
            text("LastSaved|ApplicationVersion", version),
        ]));
    Node::new("FBXHeaderExtension")
        .with(Node::new("FBXHeaderVersion").i32(1003))
        .with(Node::new("FBXVersion").i32(7400))
        .with(Node::new("EncryptionType").i32(0))
        .with(stamp)
        .with(Node::new("Creator").str(APP))
        .with(info)
}

fn settings(preset: FbxPreset, local_z: bool, fps: f64, end: i64) -> Node {
    // Unreal's own exports: Z up, looking along -Y, in centimetres. Unity: Y up, looking along Z, in metres.
    let (up, front, front_sign, unit) = match preset {
        FbxPreset::Unreal => (2, 1, -1, 1.0),
        FbxPreset::Unity => (1, 2, 1, 100.0),
    };
    let modes = [(120.0, 1), (100.0, 2), (60.0, 3), (50.0, 4), (48.0, 5), (30.0, 6), (25.0, 10), (24.0, 11)];
    let mode = modes.iter().find(|(rate, _)| (rate - fps).abs() < 1e-3).map_or(14, |m| m.1);
    let number = |name: &str, v: f64| prop(name, "double", "Number", "").f64(v);
    let mut fields = vec![
        prop_int("UpAxis", up),
        prop_int("UpAxisSign", 1),
        prop_int("FrontAxis", front),
        prop_int("FrontAxisSign", front_sign),
        prop_int("CoordAxis", 0),
        prop_int("CoordAxisSign", 1),
        prop_int("OriginalUpAxis", up),
        prop_int("OriginalUpAxisSign", 1),
        number("UnitScaleFactor", unit),
        number("OriginalUnitScaleFactor", unit),
        prop("AmbientColor", "ColorRGB", "Color", "").f64(0.0).f64(0.0).f64(0.0),
        prop("DefaultCamera", "KString", "", "").str("Producer Perspective"),
        prop_enum("TimeMode", mode),
        prop_time("TimeSpanStart", 0),
        prop_time("TimeSpanStop", end),
        number("CustomFrameRate", fps),
    ];
    if local_z {
        fields.push(prop_int(LOCAL_BASIS, 1));
    }
    Node::new("GlobalSettings").with(Node::new("Version").i32(1000)).with(props(fields))
}

fn model_node(id: i64, name: &str, kind: &str, (t, r, s): (DVec3, DQuat, DVec3)) -> Node {
    object("Model", id, name, "Model", kind)
        .with(Node::new("Version").i32(232))
        .with(props(vec![
            prop_enum("RotationOrder", 0),
            prop_enum("InheritType", 1),
            prop_int("DefaultAttributeIndex", 0),
            prop_lcl("Lcl Translation", t.to_array()),
            prop_lcl("Lcl Rotation", fbx_euler(r, None).map(f64::from)),
            prop_lcl("Lcl Scaling", s.to_array()),
        ]))
        .with(Node::new("Shading").bool(true))
        .with(Node::new("Culling").str("CullingOff"))
}

/// Writes the bones and returns the id of each, none for those left out.
fn add_skeleton(scene: &mut Scene, model: &Model, rig: &Rig) -> Vec<Option<i64>> {
    let mut ids: Vec<Option<i64>> = Vec::with_capacity(model.skeleton.bones.len());
    for (i, b) in model.skeleton.bones.iter().enumerate() {
        if rig.left_out.contains(&i) {
            ids.push(None);
            continue;
        }
        let (id, limb) = (scene.id(), scene.id());
        scene.objects.push(model_node(id, &b.name, "LimbNode", rig.local(model, i, b.rest_local)));
        scene.objects.push(
            object("NodeAttribute", limb, &b.name, "NodeAttribute", "LimbNode").with(Node::new("TypeFlags").str("Skeleton")),
        );
        scene.link(id, rig.parent(model, i).and_then(|p| ids[p]).unwrap_or(0));
        scene.link(limb, id);
        ids.push(Some(id));
    }
    ids
}

/// A vertex of the model: its primitive and its place there.
type VertexRef = (usize, usize);

/// All primitives as one mesh, so that they stay one character with one set of expressions.
struct JoinedMesh<'a> {
    model: &'a Model,
    /// The vertex each control point was taken from.
    points: Vec<VertexRef>,
    /// The control point and the vertex of each corner, three for a triangle.
    corners: Vec<i32>,
    corner_vertices: Vec<VertexRef>,
    /// The material of each triangle.
    materials: Vec<Option<usize>>,
    morph_names: Vec<String>,
    /// The morph of each name in each primitive.
    morphs: Vec<Vec<Option<&'a MorphTarget>>>,
}

impl<'a> JoinedMesh<'a> {
    fn new(model: &'a Model) -> Self {
        let morph_names = model.morph_target_names();
        let morphs: Vec<Vec<Option<&MorphTarget>>> = model
            .primitives
            .iter()
            .map(|p| morph_names.iter().map(|n| p.morph_targets.iter().find(|m| m.name == *n)).collect())
            .collect();
        let mut out = Self {
            model,
            points: Vec::new(),
            corners: Vec::new(),
            corner_vertices: Vec::new(),
            materials: Vec::new(),
            morph_names,
            morphs,
        };
        // Vertices split only by their normal or texture place are one point again, as long as they move together.
        let mut seen: HashMap<[u32; 11], Vec<usize>> = HashMap::new();
        for (pi, prim) in model.primitives.iter().enumerate() {
            let mut place = Vec::with_capacity(prim.vertices.len());
            for (vi, v) in prim.vertices.iter().enumerate() {
                let mut key = [0; 11];
                key[..3].copy_from_slice(&v.position.map(f32::to_bits));
                key[3..7].copy_from_slice(&v.joints);
                key[7..].copy_from_slice(&v.weights.map(f32::to_bits));
                let twins = seen.entry(key).or_default();
                let same = |&k: &usize| (0..out.morph_names.len()).all(|m| out.delta(out.points[k], m) == out.delta((pi, vi), m));
                let twin = twins.iter().copied().find(same);
                let at = twin.unwrap_or_else(|| {
                    twins.push(out.points.len());
                    out.points.push((pi, vi));
                    out.points.len() - 1
                });
                place.push(at as i32);
            }
            for tri in prim.indices.chunks_exact(3).filter(|tri| tri.iter().all(|&i| (i as usize) < place.len())) {
                out.corners.extend(tri.iter().map(|&i| place[i as usize]));
                out.corner_vertices.extend(tri.iter().map(|&i| (pi, i as usize)));
                out.materials.push(prim.material_index.filter(|&m| m < model.materials.len()));
            }
        }
        out
    }

    fn vertex(&self, (prim, vertex): VertexRef) -> &'a SkinnedVertex {
        &self.model.primitives[prim].vertices[vertex]
    }

    fn delta(&self, (prim, vertex): VertexRef, morph: usize) -> [[f32; 3]; 2] {
        self.morphs[prim][morph].map_or(Default::default(), |m| m.delta(vertex))
    }
}

/// Writes mesh, materials, skin and expressions. Returns the id of the channel that drives each expression.
fn add_mesh(scene: &mut Scene, model: &Model, rig: &Rig, bones: &[Option<i64>]) -> HashMap<String, i64> {
    let mesh = JoinedMesh::new(model);
    if mesh.corners.is_empty() {
        return HashMap::new();
    }
    // Clips find their bones by name, so the mesh must not be called like one.
    let mut name = model.name.clone();
    while model.skeleton.find_bone_by_name(&name).is_some() {
        name.push_str("_mesh");
    }
    let (node, geometry) = (scene.id(), scene.id());
    scene.objects.push(model_node(node, &name, "Mesh", (DVec3::ZERO, DQuat::IDENTITY, DVec3::ONE)));
    scene.link(node, 0);

    // Materials in the model's own order; what has none comes last under a name of its own.
    let mut slots: Vec<Option<usize>> = mesh.materials.iter().copied().collect::<HashSet<_>>().into_iter().collect();
    slots.sort_by_key(|m| m.unwrap_or(usize::MAX));
    add_geometry(scene, &mesh, rig, geometry, &name, &slots);
    scene.link(geometry, node);
    if slots != [None] {
        add_materials(scene, model, node, &slots);
    }
    add_skin(scene, &mesh, rig, bones, node, geometry, &name);
    add_morphs(scene, &mesh, rig, geometry, &name)
}

fn add_geometry(scene: &mut Scene, mesh: &JoinedMesh, rig: &Rig, id: i64, name: &str, slots: &[Option<usize>]) {
    let vertices: Vec<f64> = mesh.points.iter().flat_map(|&p| rig.point(mesh.vertex(p).position)).collect();
    // The last corner of a face is written as its bitwise opposite.
    let corners: Vec<i32> = mesh.corners.iter().enumerate().map(|(i, &c)| if i % 3 == 2 { !c } else { c }).collect();
    let normals: Vec<f64> = mesh.corner_vertices.iter().flat_map(|&v| rig.dir(mesh.vertex(v).normal)).collect();
    let mut uvs: Vec<f64> = Vec::new();
    let mut seen: HashMap<[u32; 2], i32> = HashMap::new();
    let uv_index: Vec<i32> = mesh
        .corner_vertices
        .iter()
        .map(|&v| {
            let [x, y] = mesh.vertex(v).uv;
            *seen.entry([x.to_bits(), y.to_bits()]).or_insert_with(|| {
                uvs.extend([x as f64, 1.0 - y as f64]);
                uvs.len() as i32 / 2 - 1
            })
        })
        .collect();
    let slot_of = |m: &Option<usize>| slots.iter().position(|s| s == m).unwrap_or(0) as i32;
    let (material_map, material_index) = match slots {
        [_] => ("AllSame", vec![0]),
        _ => ("ByPolygon", mesh.materials.iter().map(slot_of).collect()),
    };
    let element = |kind: &'static str, name: &str, map: &str, refer: &str| {
        Node::new(kind)
            .i32(0)
            .with(Node::new("Version").i32(101))
            .with(Node::new("Name").str(name))
            .with(Node::new("MappingInformationType").str(map))
            .with(Node::new("ReferenceInformationType").str(refer))
    };
    let mut layer = Node::new("Layer").i32(0).with(Node::new("Version").i32(100));
    for kind in ["LayerElementNormal", "LayerElementMaterial", "LayerElementUV"] {
        layer.add(Node::new("LayerElement").with(Node::new("Type").str(kind)).with(Node::new("TypedIndex").i32(0)));
    }
    scene.objects.push(
        object("Geometry", id, name, "Geometry", "Mesh")
            .with(Node::new("GeometryVersion").i32(124))
            .with(Node::new("Vertices").f64s(&vertices))
            .with(Node::new("PolygonVertexIndex").i32s(&corners))
            .with(element("LayerElementNormal", "", "ByPolygonVertex", "Direct").with(Node::new("Normals").f64s(&normals)))
            .with(
                element("LayerElementUV", "UVMap", "ByPolygonVertex", "IndexToDirect")
                    .with(Node::new("UV").f64s(&uvs))
                    .with(Node::new("UVIndex").i32s(&uv_index)),
            )
            .with(
                element("LayerElementMaterial", "", material_map, "IndexToDirect")
                    .with(Node::new("Materials").i32s(&material_index)),
            )
            .with(layer),
    );
}

fn add_materials(scene: &mut Scene, model: &Model, mesh_node: i64, slots: &[Option<usize>]) {
    // Materials often share a picture: each goes into the file once.
    let mut pictures: HashMap<*const Vec<u8>, i64> = HashMap::new();
    for slot in slots {
        let material = slot.map(|m| &model.materials[m]);
        let name = material.map_or("Default", |m| &m.name);
        let [r, g, b, a] = material.map_or([0.8, 0.8, 0.8, 1.0], |m| m.base_color).map(f64::from);
        let id = scene.id();
        let mut list = vec![
            prop("DiffuseColor", "Color", "", "A").f64(r).f64(g).f64(b),
            prop("DiffuseFactor", "Number", "", "A").f64(1.0),
        ];
        if a < 1.0 {
            list.push(prop("TransparencyFactor", "Number", "", "A").f64(1.0 - a));
            list.push(prop("Opacity", "double", "Number", "").f64(a));
        }
        scene.objects.push(
            object("Material", id, name, "Material", "")
                .with(Node::new("Version").i32(102))
                .with(Node::new("ShadingModel").str("Lambert"))
                .with(Node::new("MultiLayer").i32(0))
                .with(props(list)),
        );
        scene.link(id, mesh_node);

        let Some(picture) = material.and_then(|m| m.base_color_texture.as_ref()) else { continue };
        let key = std::sync::Arc::as_ptr(&picture.rgba);
        let texture = match pictures.get(&key) {
            Some(&t) => t,
            None => {
                let Some(png) = picture.to_png() else { continue };
                let texture = add_picture(scene, &format!("tex_{}_{name}", pictures.len()), &png);
                pictures.insert(key, texture);
                texture
            }
        };
        scene.link_prop(texture, id, "DiffuseColor");
    }
}

/// Writes a PNG that lies inside the file and returns the texture that shows it.
fn add_picture(scene: &mut Scene, name: &str, png: &[u8]) -> i64 {
    let file = format!("{}.png", super::batch_export::sanitize_filename(name));
    let (texture, video) = (scene.id(), scene.id());
    scene.objects.push(
        object("Video", video, name, "Video", "Clip")
            .with(Node::new("Type").str("Clip"))
            .with(props(vec![prop("Path", "KString", "XRefUrl", "").str(&file)]))
            .with(Node::new("UseMipMap").i32(0))
            .with(Node::new("Filename").str(&file))
            .with(Node::new("RelativeFilename").str(&file))
            .with(Node::new("Content").bytes(png)),
    );
    scene.objects.push(
        object("Texture", texture, name, "Texture", "")
            .with(Node::new("Type").str("TextureVideoClip"))
            .with(Node::new("Version").i32(202))
            .with(Node::new("TextureName").str(&format!("{name}\0\u{1}Texture")))
            .with(props(vec![
                prop("UVSet", "KString", "", "").str("UVMap"),
                prop("UseMaterial", "bool", "", "").i32(1),
            ]))
            .with(Node::new("Media").str(&format!("{name}\0\u{1}Video")))
            .with(Node::new("FileName").str(&file))
            .with(Node::new("RelativeFilename").str(&file)),
    );
    scene.link(video, texture);
    texture
}

fn add_skin(scene: &mut Scene, mesh: &JoinedMesh, rig: &Rig, bones: &[Option<i64>], node: i64, geometry: i64, name: &str) {
    let mut skinned: BTreeMap<usize, (Vec<i32>, Vec<f64>)> = BTreeMap::new();
    for (i, &p) in mesh.points.iter().enumerate() {
        let v = mesh.vertex(p);
        // One bone can be in two of a vertex's four places.
        let mut by_bone: BTreeMap<usize, f64> = BTreeMap::new();
        for (&bone, &w) in v.joints.iter().zip(&v.weights) {
            if w > 0.0 && bones.get(bone as usize).is_some_and(|b| b.is_some()) {
                *by_bone.entry(bone as usize).or_default() += w as f64;
            }
        }
        for (bone, w) in by_bone {
            let (points, weights) = skinned.entry(bone).or_default();
            points.push(i as i32);
            weights.push(w);
        }
    }
    if skinned.is_empty() {
        return;
    }
    let skin = scene.id();
    scene.objects.push(
        object("Deformer", skin, name, "Deformer", "Skin")
            .with(Node::new("Version").i32(101))
            .with(Node::new("Link_DeformAcuracy").f64(50.0)),
    );
    scene.link(skin, geometry);

    let mut world = rig.world_at_rest(mesh.model);
    for (&bone, (points, weights)) in &skinned {
        let bind = rig.world_at_bind(mesh.model, bone);
        world[bone] = bind;
        let cluster = scene.id();
        scene.objects.push(
            object("Deformer", cluster, &mesh.model.skeleton.bones[bone].name, "SubDeformer", "Cluster")
                .with(Node::new("Version").i32(100))
                .with(Node::new("UserData").str("").str(""))
                .with(Node::new("Indexes").i32s(points))
                .with(Node::new("Weights").f64s(weights))
                // From the mesh into the bone, whatever Autodesk's documents say.
                .with(Node::new("Transform").f64s(&bind.inverse().to_cols_array()))
                .with(Node::new("TransformLink").f64s(&bind.to_cols_array())),
        );
        scene.link(cluster, skin);
        if let Some(id) = bones[bone] {
            scene.link(id, cluster);
        }
    }

    // Unreal takes the pose at rest from here.
    let posed: Vec<(i64, DMat4)> = std::iter::once((node, DMat4::IDENTITY))
        .chain(bones.iter().zip(world).filter_map(|(id, w)| Some(((*id)?, w))))
        .collect();
    let mut bind_pose = object("Pose", scene.id(), name, "Pose", "BindPose")
        .with(Node::new("Type").str("BindPose"))
        .with(Node::new("Version").i32(100))
        .with(Node::new("NbPoseNodes").i32(posed.len() as i32));
    for (id, at) in posed {
        bind_pose.add(Node::new("PoseNode").with(Node::new("Node").i64(id)).with(Node::new("Matrix").f64s(&at.to_cols_array())));
    }
    scene.objects.push(bind_pose);
}

fn add_morphs(scene: &mut Scene, mesh: &JoinedMesh, rig: &Rig, geometry: i64, name: &str) -> HashMap<String, i64> {
    let mut channels = HashMap::new();
    if mesh.morph_names.is_empty() {
        return channels;
    }
    let blend = scene.id();
    scene.objects.push(object("Deformer", blend, name, "Deformer", "BlendShape").with(Node::new("Version").i32(100)));
    scene.link(blend, geometry);
    for (m, morph) in mesh.morph_names.iter().enumerate() {
        let mut index: Vec<i32> = Vec::new();
        let mut points: Vec<f64> = Vec::new();
        let mut normals: Vec<f64> = Vec::new();
        for (i, &p) in mesh.points.iter().enumerate() {
            let [dp, dn] = mesh.delta(p, m);
            // A shape needs at least one point to be read.
            if [dp, dn] != [[0.0; 3]; 2] || (index.is_empty() && i + 1 == mesh.points.len()) {
                index.push(i as i32);
                points.extend(rig.point(dp));
                normals.extend(rig.dir(dn));
            }
        }
        if normals.iter().all(|&n| n == 0.0) {
            // Unity makes up normals of its own for a shape that turns none.
            normals[0] = 1.1e-6;
        }
        let (channel, shape) = (scene.id(), scene.id());
        scene.objects.push(
            object("Geometry", shape, morph, "Geometry", "Shape")
                .with(Node::new("Version").i32(100))
                .with(Node::new("Indexes").i32s(&index))
                .with(Node::new("Vertices").f64s(&points))
                .with(Node::new("Normals").f64s(&normals)),
        );
        scene.objects.push(
            object("Deformer", channel, morph, "SubDeformer", "BlendShapeChannel")
                .with(Node::new("Version").i32(100))
                .with(props(vec![prop("DeformPercent", "Number", "", "A").f64(0.0)]))
                .with(Node::new("DeformPercent").f64(0.0))
                .with(Node::new("FullWeights").f64s(&[100.0])),
        );
        scene.link(channel, blend);
        scene.link(shape, channel);
        channels.insert(morph.clone(), channel);
    }
    channels
}

/// Writes every clip that moves something and returns what there is.
fn add_clips(
    scene: &mut Scene,
    model: &Model,
    rig: &Rig,
    bones: &[Option<i64>],
    channels: &HashMap<String, i64>,
    stacks: &[LayerStack],
) -> Vec<Take> {
    let mut takes: Vec<Take> = Vec::new();
    for stack in stacks {
        let mut moving = animated_bones(stack, bones.len());
        moving.retain(|&b| bones[b].is_some());
        let faces: Vec<(i64, &Vec<(f64, f32)>)> = stack
            .morph_tracks
            .iter()
            .filter(|(_, keys)| !keys.is_empty())
            .filter_map(|(name, keys)| Some((*channels.get(name)?, keys)))
            .collect();
        if moving.is_empty() && faces.is_empty() {
            continue;
        }
        // Readers look clips up by name.
        let mut name = stack.base.name.clone();
        let mut n = 1;
        while takes.iter().any(|t| t.name == name) {
            n += 1;
            name = format!("{}_{n}", stack.base.name);
        }
        let duration = stack.duration();
        let end = ticks(duration);
        let (anim, layer) = (scene.id(), scene.id());
        scene.objects.push(object("AnimationStack", anim, &name, "AnimStack", "").with(props(vec![
            prop_time("LocalStart", 0),
            prop_time("LocalStop", end),
            prop_time("ReferenceStart", 0),
            prop_time("ReferenceStop", end),
        ])));
        scene.objects.push(object("AnimationLayer", layer, &name, "AnimLayer", ""));
        scene.link(anim, 0);
        scene.link(layer, anim);
        add_bone_curves(scene, model, rig, bones, stack, &moving, layer);
        for (channel, keys) in faces {
            let (times, percent): (Vec<i64>, Vec<f32>) =
                morph_keys_to_write(keys, duration).into_iter().map(|(t, w)| (ticks(t), w * 100.0)).unzip();
            add_curves(scene, layer, channel, "DeformPercent", &["DeformPercent"], &times, &[percent], false);
        }
        takes.push(Take { name, end });
    }
    takes
}

fn ticks(seconds: f64) -> i64 {
    (seconds * TICKS).round() as i64
}

fn add_bone_curves(
    scene: &mut Scene,
    model: &Model,
    rig: &Rig,
    bones: &[Option<i64>],
    stack: &LayerStack,
    moving: &BTreeSet<usize>,
    layer: i64,
) {
    if moving.is_empty() {
        return;
    }
    let (duration, fps) = (stack.duration(), stack.fps() as f64);
    let last = ((duration * fps).round() as usize).max(1);
    let at: Vec<f64> = (0..=last).map(|f| if f == last { duration } else { f as f64 / fps }).collect();
    let poses: Vec<Vec<Transform>> = at.iter().map(|&t| stack.evaluate(&model.skeleton, t)).collect();
    let times: Vec<i64> = at.iter().map(|&t| ticks(t)).collect();
    let hold = stack.holds_between_keys();
    for &bone in moving {
        let Some(id) = bones[bone] else { continue };
        let mut curves: [[Vec<f32>; 3]; 3] = Default::default();
        let mut angles = fbx_euler(rig.local(model, bone, model.skeleton.bones[bone].rest_local).1, None);
        for pose in &poses {
            let (t, r, s) = rig.local(model, bone, pose[bone]);
            angles = fbx_euler(r, Some(angles));
            for (curve, v) in curves.iter_mut().zip([t.as_vec3().to_array(), angles, s.as_vec3().to_array()]) {
                curve.iter_mut().zip(v).for_each(|(c, v)| c.push(v));
            }
        }
        for (prop, curve) in ["Lcl Translation", "Lcl Rotation", "Lcl Scaling"].into_iter().zip(&curves) {
            add_curves(scene, layer, id, prop, &["X", "Y", "Z"], &times, curve, hold);
        }
    }
}

/// Animates `prop_name` of `target`: one curve for each of its `parts`, all with keys at `times`.
#[allow(clippy::too_many_arguments)]
fn add_curves(
    scene: &mut Scene,
    layer: i64,
    target: i64,
    prop_name: &str,
    parts: &[&str],
    times: &[i64],
    curves: &[Vec<f32>],
    hold: bool,
) {
    let node = scene.id();
    let short = match prop_name {
        "Lcl Translation" => "T",
        "Lcl Rotation" => "R",
        "Lcl Scaling" => "S",
        other => other,
    };
    let start = parts.iter().zip(curves).map(|(part, c)| prop(&format!("d|{part}"), "Number", "", "A").f64(c[0] as f64));
    scene.objects.push(object("AnimationCurveNode", node, short, "AnimCurveNode", "").with(props(start.collect())));
    scene.link(node, layer);
    scene.link_prop(node, target, prop_name);
    // 0x2 holds a key until the next. On such a key 0x100 would mean "already take the next key's value", so it
    // stands alone. 0x4 draws a line to the next key; the rest is how its handles would be made.
    let flags = if hold { 0x2 } else { 0x6104 };
    for (part, values) in parts.iter().zip(curves) {
        let curve = scene.id();
        scene.objects.push(
            object("AnimationCurve", curve, "", "AnimCurve", "")
                .with(Node::new("Default").f64(values[0] as f64))
                .with(Node::new("KeyVer").i32(4009))
                .with(Node::new("KeyTime").i64s(times))
                .with(Node::new("KeyValueFloat").f32s(values))
                .with(Node::new("KeyAttrFlags").i32s(&[flags]))
                .with(Node::new("KeyAttrDataFloat").f32s(&[0.0; 4]))
                .with(Node::new("KeyAttrRefCount").i32s(&[times.len() as i32])),
        );
        scene.link_prop(curve, node, &format!("d|{part}"));
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::io::load_model;
    use std::path::Path;

    #[test]
    fn unreal_changes_bone_frames_and_restores_them_on_import() {
        use crate::clip::{sample_pose, Clip};
        use glam::{Quat, Vec3};

        let mut model = talking_body(1.0);
        let bones = &mut model.skeleton.bones;
        bones[0].rest_local.rotation = Quat::IDENTITY;
        bones[1].rest_local.rotation = Quat::from_rotation_y(0.4);
        bones[2].rest_local.translation = Vec3::new(0.0, 0.0, -0.37129);
        bones[2].rest_local.rotation = Quat::from_rotation_z(0.3);
        let world = model.skeleton.compute_world_matrices(&model.skeleton.rest_pose());
        for (bone, w) in model.skeleton.bones.iter_mut().zip(world) {
            bone.inverse_bind = w.inverse();
        }
        let mut clip = Clip::new_empty("Walk_Left", 1.0, 60.0);
        for b in [1, 2] {
            let mut tf = model.skeleton.bones[b].rest_local;
            clip.set_bone_key(b, 0.0, tf, 1e-4);
            tf.translation = Vec3::new(0.1, 0.2, -0.3);
            tf.rotation = Quat::from_rotation_y(0.6);
            tf.scale = Vec3::new(1.1, 1.2, 1.3);
            clip.set_bone_key(b, 1.0, tf, 1e-4);
        }
        let path = std::env::temp_dir().join(format!("animstudio_local_z_{}.fbx", std::process::id()));
        let stack = LayerStack::from_base(clip.clone());
        export_fbx(&path, &model, std::slice::from_ref(&stack), FbxPreset::Unreal).unwrap();
        let raw = ufbx::load_file(path.to_str().unwrap(), ufbx::LoadOpts::default()).unwrap();
        let back = load_model(&path).unwrap();
        let motion = crate::io::load_clips_for_skeleton(&path, &model.skeleton).unwrap();
        let native = talking_body(1.0);
        let on_native = crate::io::load_clips_for_skeleton(&path, &native.skeleton).unwrap();
        std::fs::remove_file(path).unwrap();

        let native_pose = sample_pose(&native.skeleton, &on_native[0], 1.0);
        assert!(native_pose[2].translation.abs_diff_eq(Vec3::new(0.1, 0.3, 0.2), 1e-5));
        let take = &raw.anim_stacks[0];
        assert_eq!(take.element.name.as_ref(), "Walk_Left");
        assert_eq!(take.layers[0].element.name.as_ref(), "Walk_Left");
        let pelvis = ufbx::find_node(&raw, "pelvis").unwrap();
        let rest = pelvis.local_transform;
        assert!((rest.translation.y - 37.129).abs() < 1e-4);
        assert!((rest.rotation.y + 0.15_f64.sin()).abs() < 1e-6);
        for name in ["root", "pelvis"] {
            let node = ufbx::find_node(&raw, name).unwrap();
            let tf = node.evaluate_transform(&take.anim, 1.0);
            assert!((tf.translation.y - 30.0).abs() < 1e-4 && (tf.translation.z - 20.0).abs() < 1e-4);
            assert!((tf.rotation.z - 0.3_f64.sin()).abs() < 1e-6);
            assert!((tf.scale.y - 1.3).abs() < 1e-6 && (tf.scale.z - 1.2).abs() < 1e-6);
        }
        for (skel, c) in [(&back.skeleton, &back.clips[0]), (&model.skeleton, &motion[0])] {
            for f in 0..=60 {
                let t = f as f64 / 60.0;
                let expected = sample_pose(&model.skeleton, &clip, t);
                let got = sample_pose(skel, c, t);
                for b in [1, 2] {
                    let j = skel.find_bone_by_name(&model.skeleton.bones[b].name).unwrap();
                    assert!(expected[b].to_mat4().abs_diff_eq(got[j].to_mat4(), 1e-5));
                }
            }
        }
        let again = LayerStack::from_base(back.clips[0].clone());
        for (a, b) in corners(&model, &stack, 1.0).iter().zip(corners(&back, &again, 1.0)) {
            assert!(a.distance(b) < 1e-5);
        }
    }

    fn check_native_reexport(case: &str, hips: bool, keyed: bool) {
        let mut src = talking_body(1.0);
        src.skeleton.fbx_frames = true;
        if hips {
            src.skeleton.bones[0].name = "Hips".into();
            src.skeleton.bones[1].name = "Spine".into();
        }
        let mut motion = turning_clip(&src);
        if keyed {
            let mut tf = src.skeleton.bones[0].rest_local;
            motion.base.set_bone_key(0, 0.0, tf, 1e-5);
            tf.translation.x += 0.45;
            motion.base.set_bone_key(0, 1.0, tf, 1e-5);
        }
        let path = std::env::temp_dir().join(format!("native_{case}_{}.fbx", std::process::id()));
        let read = || ufbx::load_file(path.to_str().unwrap(), ufbx::LoadOpts::default()).unwrap();
        export_fbx(&path, &src, &[motion], FbxPreset::Unreal).unwrap();
        let original = read();
        let model = load_model(&path).unwrap();
        assert!(model.skeleton.fbx_frames);
        let stack = LayerStack::from_base(model.clips[0].clone());
        export_fbx(&path, &model, &[stack], FbxPreset::Unreal).unwrap();
        let again = read();
        std::fs::remove_file(path).unwrap();
        assert!(again.settings.props.find_prop(LOCAL_BASIS).is_none());
        assert_eq!(again.nodes.len(), original.nodes.len());
        let top = if hips { "Hips" } else if keyed { "Armature" } else { "root" };
        assert!(ufbx::find_node(&again, top).unwrap().parent.as_ref().unwrap().is_root);
        for a in original.nodes.iter().filter(|n| n.bone.is_some()) {
            let b = ufbx::find_node(&again, &a.element.name).unwrap();
            let matrix = super::super::fbx_loader::ufbx_mat_to_glam;
            assert!(matrix(a.node_to_parent).abs_diff_eq(matrix(b.node_to_parent), 0.0001));
            for t in [0.0, 0.5, 1.0] {
                let x = a.evaluate_transform(&original.anim_stacks[0].anim, t);
                let y = b.evaluate_transform(&again.anim_stacks[0].anim, t);
                let pos = |v: ufbx::Vec3| DVec3::new(v.x, v.y, v.z);
                let rot = |q: ufbx::Quat| DQuat::from_xyzw(q.x, q.y, q.z, q.w).normalize();
                assert!(pos(x.translation).distance(pos(y.translation)) < 0.001);
                assert!(rot(x.rotation).angle_between(rot(y.rotation)) < 1e-5);
            }
        }
    }

    #[test]
    fn native_fbx_root_at_top() {
        check_native_reexport("top", false, false);
    }

    #[test]
    fn native_fbx_without_named_root() {
        check_native_reexport("hips", true, false);
    }

    #[test]
    fn native_fbx_animated_armature() {
        check_native_reexport("keyed", false, true);
    }

    #[test]
    fn converted_motion_restores_omitted_parent_and_root_travel() {
        use crate::clip::{sample_pose, Clip};
        use glam::{Quat, Vec3};
        let old: crate::skeleton::Skeleton = serde_json::from_str(r#"{"bones":[]}"#).unwrap();
        assert!(!old.fbx_frames);
        let mut model = talking_body(1.0);
        let sk = &mut model.skeleton;
        sk.bones[0].rest_local = Transform::new(
            Vec3::new(0.3, 0.2, 0.1), Quat::from_rotation_y(std::f32::consts::PI), Vec3::splat(0.01),
        );
        sk.bones[1].rest_local = Transform::IDENTITY;
        for b in &mut sk.bones[2..] {
            b.rest_local.translation *= 100.0;
        }
        let world = sk.compute_world_matrices(&sk.rest_pose());
        for (b, w) in sk.bones.iter_mut().zip(world) {
            b.inverse_bind = w.inverse();
        }
        let mut clip = Clip::new_empty("Travel", 1.0, 60.0);
        clip.set_bone_key(1, 0.0, Transform::IDENTITY, 1e-5);
        let end = Transform::new(Vec3::new(90.0, 0.0, 120.0), Quat::from_rotation_y(0.7), Vec3::ONE);
        clip.set_bone_key(1, 1.0, end, 1e-5);
        let path = std::env::temp_dir().join(format!("wrapped_motion_{}.fbx", std::process::id()));
        export_fbx(&path, &model, &[LayerStack::from_base(clip.clone())], FbxPreset::Unreal).unwrap();
        let sk = &model.skeleton;
        let motion = crate::io::load_clips_for_skeleton(&path, sk).unwrap();
        let loaded = load_model(&path).unwrap();
        std::fs::remove_file(path).unwrap();
        assert!(!loaded.skeleton.fbx_frames);
        for f in 0..=60 {
            let t = f as f64 / 60.0;
            let expected = sk.compute_world_matrices(&sample_pose(sk, &clip, t));
            for (target, c) in [(sk, &motion[0]), (&loaded.skeleton, &loaded.clips[0])] {
                let got = target.compute_world_matrices(&sample_pose(target, c, t));
                for (i, b) in sk.bones.iter().enumerate().skip(1) {
                    let w = got[target.find_bone_by_name(&b.name).unwrap()];
                    assert!(expected[i].w_axis.distance(w.w_axis) < 0.0001, "{} at {t}", b.name);
                    let rot = |m: glam::Mat4| m.to_scale_rotation_translation().1.as_dquat().normalize();
                    assert!(rot(expected[i]).angle_between(rot(w)).to_degrees() < 0.01);
                }
            }
        }
    }

    #[test]
    fn fbx_export_roundtrip() {
        let src = Path::new(r"D:\3dmaking\outputs\heavenly_demon_motion\HeavenlyDemon_motions.glb");
        if !src.exists() {
            return;
        }
        let model = load_model(src).expect("load source glb");
        let stack = LayerStack::from_base(model.clips[0].clone());
        let out_fbx = std::env::temp_dir().join(format!("animstudio_m6_roundtrip_{}.fbx", std::process::id()));

        export_fbx(&out_fbx, &model, &[stack], FbxPreset::Unreal).expect("export fbx");
        let reloaded = load_model(&out_fbx).expect("reload exported fbx");
        let _ = std::fs::remove_file(&out_fbx);

        // The file opens in the character's own rest pose, not in the clip's first frame.
        let rest = |m: &Model| m.skeleton.compute_world_matrices(&m.skeleton.rest_pose());
        let (before, after) = (rest(&model), rest(&reloaded));
        for (i, b) in model.skeleton.bones.iter().enumerate() {
            let Some(j) = reloaded.skeleton.bones.iter().position(|r| r.name == b.name) else { continue };
            let off = before[i].w_axis.truncate().distance(after[j].w_axis.truncate());
            assert!(off < 2e-3, "{} rests {off} m away", b.name);
        }
        assert!(!reloaded.skeleton.bones.is_empty());
        assert!(!reloaded.clips.is_empty());
        assert_eq!(reloaded.total_triangles(), model.total_triangles());
        let src_tex_count = model
            .materials
            .iter()
            .filter(|m| m.base_color_texture.is_some())
            .count();
        let dst_tex_count = reloaded
            .materials
            .iter()
            .filter(|m| m.base_color_texture.is_some())
            .count();
        assert!(
            dst_tex_count >= src_tex_count,
            "expected >= {src_tex_count} textured materials, got {dst_tex_count}"
        );
        let h = reloaded.bounds_max.y - reloaded.bounds_min.y;
        assert!(h > 0.5 && h < 2.5, "unexpected fbx roundtrip height {h}");
    }

    /// A body of two materials (one with a picture), some of its skin shared by two bones, under an armature as Blender
    /// makes it: turned to Z up and `size` times as big.
    pub(crate) fn talking_body(size: f32) -> Model {
        use crate::mesh::{Material, MeshPrimitive, TextureData};
        use glam::{Quat, Vec3};
        let mut skeleton = crate::limbs::tests::rig("
            Armature - 0 0 0
            root Armature 0 0 0
            pelvis root 0.1 1 0
            spine_01 pelvis 0 1.3 0.05
            head spine_01 0 1.6 0
        ");
        let turn = Quat::from_rotation_x(-std::f32::consts::FRAC_PI_2);
        skeleton.bones[0].rest_local.rotation = turn;
        skeleton.bones[0].rest_local.scale = Vec3::splat(size);
        skeleton.bones[1].rest_local.rotation = turn.inverse();
        for b in &mut skeleton.bones[1..] {
            b.rest_local.translation /= size;
        }
        skeleton.bones[3].rest_local.rotation = Quat::from_rotation_y(0.7);
        let world = skeleton.compute_world_matrices(&skeleton.rest_pose());
        for (b, w) in skeleton.bones.iter_mut().zip(world) {
            b.inverse_bind = w.inverse();
        }
        let vertex = |x: f32, y: f32, z: f32| SkinnedVertex {
            position: [x, y, z],
            normal: Vec3::new(x, 0.3, 1.0).normalize().to_array(),
            uv: [x + 0.5, y * 0.4],
            joints: [3, 4, 0, 0],
            weights: [0.25, 0.75, 0.0, 0.0],
        };
        let square = |y: f32| [(-0.1, 0.0), (0.1, 0.0), (0.1, 0.2), (-0.1, 0.2)].map(|(x, up)| vertex(x, y + up, x * 0.3)).to_vec();
        let morph = |name: &str, d: [[f32; 3]; 4]| MorphTarget {
            name: name.into(),
            position_deltas: d.to_vec(),
            normal_deltas: d.map(|v| [v[1], 0.0, v[0]]).to_vec(),
        };
        let part = |material: usize, y: f32, morph_targets: Vec<MorphTarget>| MeshPrimitive {
            name: format!("part{material}"),
            vertices: square(y),
            indices: vec![0, 1, 2, 0, 2, 3],
            material_index: Some(material),
            morph_targets,
        };
        let z = [0.0; 3];
        let mut skin = Material::pbr("Skin", [0.8, 0.4, 0.2, 1.0], 0.0, 0.5);
        let rgba: Vec<u8> = (0..64).map(|i| if i % 4 == 3 { 255 } else { i * 3 }).collect();
        skin.base_color_texture = Some(TextureData { width: 4, height: 4, rgba: rgba.into() });
        Model {
            name: "head".into(),
            skeleton,
            primitives: vec![
                part(0, 1.6, vec![
                    morph("jawOpen", [[0.0, -0.05, 0.01], [0.0, -0.05, 0.01], z, z]),
                    morph("eyeBlinkLeft", [z, z, [0.0, -0.02, 0.0], z]),
                ]),
                part(1, 1.4, vec![morph("jawOpen", [z, z, [0.0, -0.05, 0.01], z]), morph("mouthSmile", [z, [0.02, 0.01, 0.0], z, z])]),
            ],
            materials: vec![skin, Material::pbr("Cloth 천", [0.1, 0.2, 0.9, 1.0], 0.0, 0.5)],
            clips: vec![],
            bounds_min: Vec3::ZERO,
            bounds_max: Vec3::ONE,
        }
    }

    #[test]
    fn chat_uses_embedded_fbx_textures_only() {
        use crate::io::fbx_loader::with_embedded_textures_only;
        let root = std::env::temp_dir().join(format!("chat_fbx_{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let path = root.join("body.fbx");
        let model = talking_body(1.0);
        export_fbx(&path, &model, &[turning_clip(&model)], FbxPreset::Unity).unwrap();
        let textured = || load_model(&path).unwrap().materials[0].base_color_texture.is_some();
        assert!(with_embedded_textures_only(textured));
        let mut data = std::fs::read(&path).unwrap();
        let pos = data.windows(7).position(|s| s == b"Content").unwrap();
        data[pos] = b'X'; // Same-length unknown property, leaving the external reference intact.
        std::fs::write(&path, data).unwrap();
        assert!(!textured());
        let png = model.materials[0].base_color_texture.as_ref().unwrap().to_png().unwrap();
        std::fs::write(root.join("tex_0_Skin.png"), png).unwrap();
        assert!(!with_embedded_textures_only(textured));
        assert!(textured());
        std::fs::remove_dir_all(root).unwrap();
    }

    /// Where every corner of every triangle is at `t`, face included.
    pub(crate) fn corners(model: &Model, stack: &LayerStack, t: f64) -> Vec<glam::Vec3> {
        let skin = model.skeleton.compute_skin_matrices(&stack.evaluate(&model.skeleton, t));
        let face = crate::audio::evaluate_morph_weights(&stack.morph_tracks, t);
        let mut out = Vec::new();
        for p in &model.primitives {
            let vertices = p.morphed_vertices(&face);
            for &i in &p.indices {
                let v = &vertices[i as usize];
                out.push((0..4).map(|k| skin[v.joints[k] as usize].transform_point3(v.position.into()) * v.weights[k]).sum());
            }
        }
        out
    }

    /// Turns two bones, one of them past half a turn and through the pole of its angles.
    fn turning_clip(model: &Model) -> LayerStack {
        use glam::Quat;
        let mut clip = crate::clip::Clip::new_empty("Turn", 1.0, 30.0);
        for (t, a) in [(0.0, 0.0), (0.25, 1.2), (0.5, 2.4), (0.75, 3.6), (1.0, 4.8)] {
            let mut pelvis = model.skeleton.bones[2].rest_local;
            pelvis.translation *= 1.0 + a * 0.1;
            pelvis.rotation = Quat::from_rotation_y(a) * pelvis.rotation;
            clip.set_bone_key(2, t, pelvis, 1e-4);
            let mut head = model.skeleton.bones[4].rest_local;
            head.rotation = Quat::from_rotation_z(a * 0.5) * Quat::from_rotation_x(a);
            clip.set_bone_key(4, t, head, 1e-4);
        }
        LayerStack::from_base(clip)
    }

    fn reload(name: &str, model: &Model, stacks: &[LayerStack], preset: FbxPreset) -> Model {
        let out = std::env::temp_dir().join(format!("animstudio_{name}_{preset:?}_{}.fbx", std::process::id()));
        export_fbx(&out, model, stacks, preset).expect("export");
        let back = load_model(&out);
        let _ = std::fs::remove_file(&out);
        back.expect("read back")
    }

    #[test]
    fn a_body_comes_back_from_fbx_where_it_was() {
        for preset in [FbxPreset::Unreal, FbxPreset::Unity] {
            for size in [1.0, 100.0] {
                let model = talking_body(size);
                let mut second = turning_clip(&model);
                second.base.duration = 0.5;
                let stacks = [turning_clip(&model), second];
                let back = reload("body", &model, &stacks, preset);
                assert_eq!(back.clips.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["Turn", "Turn_2"]);
                assert!((back.clips[1].duration - 0.5).abs() < 1e-6);
                let again = LayerStack::from_base(back.clips[0].clone());
                for f in 0..=30 {
                    let t = f as f64 / 30.0;
                    for (a, b) in corners(&model, &stacks[0], t).iter().zip(corners(&back, &again, t)) {
                        assert!(a.distance(b) < 2e-4, "{preset:?} x{size} at {t}: {a} came back as {b}");
                    }
                }
                let top = back.skeleton.bones.iter().find(|b| b.parent.is_none()).unwrap();
                assert_eq!(top.name, if preset == FbxPreset::Unreal { "root" } else { "Armature" });
                assert!(back.skeleton.bones.iter().all(|b| b.rest_local.scale.distance(glam::Vec3::ONE) < 1e-4), "bones of size 1");
                assert_eq!(back.materials.iter().map(|m| m.name.as_str()).collect::<Vec<_>>(), ["Skin", "Cloth 천"]);
                assert!((back.materials[0].base_color[1] - 0.4).abs() < 1e-6);
                let picture = |m: &Model| m.materials[0].base_color_texture.clone().unwrap().rgba;
                assert_eq!(picture(&back), picture(&model));
                for (a, b) in model.primitives.iter().zip(&back.primitives) {
                    for (&i, &j) in a.indices.iter().zip(&b.indices) {
                        let (a, b) = (&a.vertices[i as usize], &b.vertices[j as usize]);
                        let off = |a: &[f32], b: &[f32]| a.iter().zip(b).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
                        assert!(off(&a.normal, &b.normal) < 1e-5 && off(&a.uv, &b.uv) < 1e-6 && off(&a.weights, &b.weights[..]) .min(off(&a.weights, &[b.weights[1], b.weights[0], 0.0, 0.0])) < 1e-6);
                    }
                }
            }
        }
    }

    /// The names, how far each point moves, and the keys, in the model and in the clip file read onto it.
    pub(crate) fn assert_same_face(model: &Model, face: &LayerStack, back: &Model, clips: &[crate::clip::Clip], hint: &str) {
        let mut names = back.morph_target_names();
        names.sort();
        assert_eq!(names, ["eyeBlinkLeft", "jawOpen", "mouthSmile"], "{hint}");
        for name in &names {
            let deltas = |m: &Model| -> Vec<[glam::Vec3; 2]> {
                m.primitives
                    .iter()
                    .flat_map(|p| {
                        let morph = p.morph_targets.iter().find(|m| m.name == *name);
                        p.indices.iter().map(move |&i| morph.map_or(Default::default(), |m| m.delta(i as usize)).map(Into::into))
                    })
                    .collect()
            };
            for (a, b) in deltas(model).iter().zip(deltas(back)) {
                assert!(a[0].distance(b[0]) < 1e-5 && a[1].distance(b[1]) < 1e-4, "{hint} {name}: {a:?} came back as {b:?}");
            }
        }
        for from in [&back.clips[..], clips] {
            assert_eq!(from.len(), 1, "{hint}");
            for f in 0..=90 {
                let t = f as f64 / 60.0;
                let (a, b) = [&face.morph_tracks, &from[0].morph_tracks].map(|m| crate::audio::evaluate_morph_weights(m, t)).into();
                for name in &names {
                    let (a, b) = (a.get(name).copied().unwrap_or(0.0), b.get(name).copied().unwrap_or(0.0));
                    assert!((a - b).abs() < 2e-3, "{hint} {name} at {t}: {a} came back as {b}");
                }
            }
        }
    }

    pub(crate) fn talking_clip(body: Option<LayerStack>) -> LayerStack {
        let mut st = body.unwrap_or_else(|| LayerStack::from_base(crate::clip::Clip::new_empty("Talk", 1.0, 30.0)));
        st.base.duration = 1.5;
        st.morph_tracks.insert("jawOpen".into(), vec![(0.2, 0.0), (0.5, 0.75), (1.1, 0.1), (1.5, 0.4)]);
        st.morph_tracks.insert("mouthSmile".into(), vec![(0.0, 1.0), (1.0, 0.25)]);
        st.morph_tracks.insert("notOnThisFace".into(), vec![(0.0, 1.0)]);
        st
    }

    /// With and without keys on the bones: a clip that is only a face counts as well.
    #[test]
    fn a_face_comes_back_from_fbx_with_its_keys() {
        for preset in [FbxPreset::Unreal, FbxPreset::Unity] {
            for size in [1.0, 100.0] {
                let model = talking_body(size);
                for body in [Some(turning_clip(&model)), None] {
                    let stack = talking_clip(body);
                    let out = std::env::temp_dir().join(format!("animstudio_face_{preset:?}_{}.fbx", std::process::id()));
                    export_fbx(&out, &model, std::slice::from_ref(&stack), preset).expect("export");
                    let (back, clips) = (load_model(&out), crate::io::load_clips_for_skeleton(&out, &model.skeleton));
                    let _ = std::fs::remove_file(&out);
                    assert_same_face(&model, &stack, &back.unwrap(), &clips.unwrap(), &format!("{preset:?} x{size}"));
                }
            }
        }
    }

    #[test]
    fn an_empty_clip_does_not_fail_the_export() {
        use crate::clip::Clip;
        use crate::mesh::{MeshPrimitive, SkinnedVertex};
        use glam::Vec3;
        let v = |x: f32, y: f32| SkinnedVertex {
            position: [x, y, 0.0],
            normal: [0.0, 0.0, 1.0],
            uv: [0.0; 2],
            joints: [2, 0, 0, 0],
            weights: [1.0, 0.0, 0.0, 0.0],
        };
        let model = Model {
            name: "t".into(),
            skeleton: crate::ik::tests::humanoid_skeleton(),
            primitives: vec![MeshPrimitive {
                name: "p".into(),
                vertices: vec![v(0.0, 0.0), v(1.0, 0.0), v(0.0, 1.0)],
                indices: vec![0, 1, 2],
                material_index: None,
                morph_targets: vec![],
            }],
            materials: vec![],
            clips: vec![],
            bounds_min: Vec3::ZERO,
            bounds_max: Vec3::ONE,
        };
        let mut moving = Clip::new_empty("moving", 1.0, 30.0);
        let mut tf = model.skeleton.bones[2].rest_local;
        moving.set_bone_key(2, 0.0, tf, 1e-4);
        tf.translation.y -= 0.2;
        moving.set_bone_key(2, 1.0, tf, 1e-4);
        let stacks = [LayerStack::from_base(moving), LayerStack::from_base(Clip::new_empty("new", 1.0, 30.0))];
        let out = std::env::temp_dir().join(format!("animstudio_empty_clip_{}.fbx", std::process::id()));
        let res = export_fbx(&out, &model, &stacks, FbxPreset::Unity);
        let _ = std::fs::remove_file(&out);
        res.expect("the clip with keys is in the file");
    }

    #[test]
    fn a_unity_fbx_plays_upright_on_the_model_it_came_from() {
        use crate::clip::{sample_pose, Clip};
        use crate::mesh::{MeshPrimitive, SkinnedVertex};
        use glam::{Quat, Vec3};
        let mut skeleton = crate::limbs::tests::rig("
            Armature - 0 0 0
            root Armature 0 0 0
            pelvis root 0 1 0
            spine_01 pelvis 0 1.3 0
        ");
        // As the game's own models come in: the top bone carries the turn from Z up to Y up.
        let turn = Quat::from_rotation_x(-std::f32::consts::FRAC_PI_2);
        skeleton.bones[0].rest_local.rotation = turn;
        skeleton.bones[1].rest_local.rotation = turn.inverse();
        let world = skeleton.compute_world_matrices(&skeleton.rest_pose());
        for (b, w) in skeleton.bones.iter_mut().zip(world) {
            b.inverse_bind = w.inverse();
        }
        let corner = |x: f32, y: f32| SkinnedVertex {
            position: [x, y, 0.0],
            normal: [0.0, 0.0, 1.0],
            uv: [0.0; 2],
            joints: [2, 0, 0, 0],
            weights: [1.0, 0.0, 0.0, 0.0],
        };
        let model = Model {
            name: "t".into(),
            primitives: vec![MeshPrimitive {
                name: "p".into(),
                // Two triangles of one square, with a vertex of its own for every corner as the FBX loader gives them.
                vertices: [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 0.0), (1.0, 1.0), (0.0, 1.0)].map(|(x, y)| corner(x, y)).to_vec(),
                indices: (0..6).collect(),
                material_index: None,
                morph_targets: vec![],
            }],
            skeleton,
            materials: vec![],
            clips: vec![],
            bounds_min: Vec3::ZERO,
            bounds_max: Vec3::ONE,
        };
        let square = model.primitives[0].welded();
        assert_eq!((square.vertices.len(), square.indices), (4, vec![0, 1, 2, 0, 2, 3]));
        let mut clip = Clip::new_empty("c", 1.0, 30.0);
        let mut tf = model.skeleton.bones[2].rest_local;
        clip.set_bone_key(2, 0.0, tf, 1e-4);
        tf.translation.y -= 0.3;
        tf.rotation = Quat::from_rotation_x(0.5) * tf.rotation;
        clip.set_bone_key(2, 1.0, tf, 1e-4);
        clip.set_bone_key(0, 0.0, model.skeleton.bones[0].rest_local, 1e-4);
        let out = std::env::temp_dir().join(format!("animstudio_unity_back_{}.fbx", std::process::id()));
        export_fbx(&out, &model, &[LayerStack::from_base(clip.clone())], FbxPreset::Unity).expect("export");
        let back = crate::io::load_clips_for_skeleton(&out, &model.skeleton).expect("read back");
        let again = load_model(&out).expect("the file as a model");
        let _ = std::fs::remove_file(&out);
        let world = |c: &Clip| model.skeleton.compute_world_matrices(&sample_pose(&model.skeleton, c, 1.0));
        let (want, got) = (world(&clip), world(&back[0]));
        for b in 0..model.skeleton.bones.len() {
            let (a, b) = (want[b].transform_point3(Vec3::ONE), got[b].transform_point3(Vec3::ONE));
            assert!(a.distance(b) < 1e-3, "{a} {b}");
        }
        assert_eq!(again.total_triangles(), 2);
    }

    /// What comes out must match what Unreal itself exports: centimetres, the clip's own frame rate,
    /// and `root` as the top bone.
    #[test]
    fn unreal_fbx_has_unreal_units_rate_and_root() {
        use crate::clip::Clip;
        let home = std::env::var("USERPROFILE").unwrap_or_default();
        let src = &Path::new(&home)
            .join(r"Documents\DoM_SourceArt\Monster\_all_monsters_export\09_KnightSpearShield\SK_DOM_KnightV3.fbx");
        if !src.exists() {
            return;
        }
        let model = load_model(src).expect("load body");
        let pelvis = model.skeleton.find_bone_by_name("pelvis").unwrap();
        let mut clip = Clip::new_empty("c", 1.0, 30.0);
        let mut tf = model.skeleton.bones[pelvis].rest_local;
        clip.set_bone_key(pelvis, 0.0, tf, 1e-4);
        tf.translation.z -= 0.2;
        clip.set_bone_key(pelvis, 1.0, tf, 1e-4);
        // A key that just holds the wrapper at rest must not keep it in the file.
        clip.set_bone_key(0, 0.0, model.skeleton.bones[0].rest_local, 1e-4);
        let out = std::env::temp_dir().join(format!("animstudio_unreal_layout_{}.fbx", std::process::id()));
        let mut still = Clip::new_empty("still", 1.0, 30.0);
        still.set_bone_key(pelvis, 0.0, model.skeleton.bones[pelvis].rest_local, 1e-4);
        let stacks = [LayerStack::from_base(clip), LayerStack::from_base(still)];
        export_fbx(&out, &model, &stacks, FbxPreset::Unreal).expect("export");
        let scene = ufbx::load_file(out.to_str().unwrap(), ufbx::LoadOpts::default()).expect("read back");
        let _ = std::fs::remove_file(&out);

        assert!((scene.settings.frames_per_second - 30.0).abs() < 1e-6);
        assert!((scene.settings.unit_meters - 0.01).abs() < 1e-9);
        let root = scene.nodes.iter().find(|n| n.element.name.as_ref() == "root").unwrap();
        assert!(root.parent.as_ref().unwrap().bone.is_none(), "root must be the top bone");
        let p = scene.nodes.iter().find(|n| n.element.name.as_ref() == "pelvis").unwrap();
        assert_eq!(scene.anim_stacks.len(), 2);
        let moved = scene.anim_stacks.iter().find(|a| !a.element.name.contains("still")).unwrap();
        let z = |t: f64| p.evaluate_transform(&moved.anim, t).translation.z;
        assert!((z(0.0) - z(1.0) - 20.0).abs() < 0.01, "{} {}", z(0.0), z(1.0));
    }
}
