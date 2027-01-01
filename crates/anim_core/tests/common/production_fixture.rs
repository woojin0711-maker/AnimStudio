//! Clips that really pass the production checks, shared by the tests of the core, the MCP server and the editor.
use anim_core::{
    rig, AnimSession, Clip, LayerStack, MeshPrimitive, Model, SkinnedVertex, Transform,
};
use glam::{EulerRot, Quat, Vec3};
use serde_json::{json, Value};

/// A body of boxes, one per bone, so contacts and floor checks have a surface to measure.
fn boxes(draft: &rig::RigDraft, name: &str) -> Model {
    let mut vertices = Vec::new();
    let mut indices = Vec::new();
    let height = draft.joints.iter().map(|j| j.pos.y).fold(0f32, f32::max);
    for (i, joint) in draft
        .joints
        .iter()
        .enumerate()
        .skip(1)
        .filter(|(_, j)| !j.name.contains("socket"))
    {
        let from = joint.pos;
        let to = draft
            .joints
            .iter()
            .find(|c| c.parent == Some(i))
            .map_or_else(
                || {
                    let along = joint.parent.map_or(Vec3::Y, |p| {
                        (from - draft.joints[p].pos).normalize_or(Vec3::Y)
                    });
                    from + along * 0.05 * height
                },
                |c| c.pos,
            );
        let axis = (to - from).normalize_or(Vec3::Y);
        let side = axis.any_orthonormal_vector();
        let up = axis.cross(side);
        let r = if joint.name.contains("spine") || joint.name.contains("pelvis") {
            0.05
        } else {
            0.02
        } * height;
        let start = vertices.len() as u32;
        for end in [from, to] {
            for (a, b) in [(-1., -1.), (1., -1.), (1., 1.), (-1., 1.)] {
                let mut p = end + (side * a + up * b) * r;
                p.y = p.y.max(0.);
                vertices.push(SkinnedVertex {
                    position: p.to_array(),
                    normal: (side * a + up * b).normalize().to_array(),
                    uv: [0.; 2],
                    joints: [i as u32, 0, 0, 0],
                    weights: [1., 0., 0., 0.],
                });
            }
        }
        for q in [
            [0, 1, 2, 3],
            [7, 6, 5, 4],
            [0, 4, 5, 1],
            [1, 5, 6, 2],
            [2, 6, 7, 3],
            [3, 7, 4, 0],
        ] {
            indices.extend([q[0], q[1], q[2], q[0], q[2], q[3]].map(|k| k + start));
        }
    }
    let mut model = Model {
        name: name.into(),
        skeleton: anim_core::Skeleton {
            fbx_frames: false,
            bones: vec![],
        },
        primitives: vec![MeshPrimitive {
            name: "Body".into(),
            vertices: vertices.clone(),
            indices,
            material_index: None,
            morph_targets: vec![],
        }],
        materials: vec![],
        clips: vec![],
        bounds_min: Vec3::ZERO,
        bounds_max: Vec3::ONE,
    };
    rig::apply_rig(&mut model, draft).unwrap();
    // `apply_rig` spreads weights by distance. A rigid box follows its own bone only.
    model.primitives[0].vertices = vertices;
    (model.bounds_min, model.bounds_max) = model.compute_bounds();
    model
}

pub fn human() -> Model {
    boxes(
        &rig::humanoid_template(Vec3::new(-0.3, 0., -0.2), Vec3::new(0.3, 1.75, 0.2)),
        "Hero",
    )
}

pub fn beast() -> Model {
    scaled_beast(1.)
}

pub fn scaled_beast(scale: f32) -> Model {
    let mut draft = rig::quadruped_template(Vec3::new(-0.3, 0., -0.7), Vec3::new(0.3, 1.0, 0.7));
    // The template names forelegs like arms, which reads as a person.
    for j in &mut draft.joints {
        j.pos *= scale;
        j.name = j
            .name
            .replace("upperarm", "front_thigh")
            .replace("lowerarm", "front_calf")
            .replace("hand", "front_foot");
    }
    boxes(&draft, "Hound")
}

fn joints(draft: &mut rig::RigDraft, extra: &[(&str, Option<&str>, [f32; 3])]) {
    for (name, parent, pos) in extra {
        let parent = parent.map(|p| draft.joints.iter().position(|j| j.name == p).unwrap());
        draft.joints.push(rig::RigJoint {
            name: (*name).into(),
            parent,
            pos: Vec3::from(*pos),
            deform: true,
        });
    }
}

/// A flower in a pot: no legs, no arms, no pelvis.
pub fn plant() -> Model {
    let mut draft = rig::RigDraft {
        joints: vec![],
        mirror_x: None,
    };
    joints(
        &mut draft,
        &[
            ("root", None, [0.; 3]),
            ("pot", Some("root"), [0., 0.02, 0.]),
            ("stem_01", Some("pot"), [0., 0.5, 0.]),
            ("stem_02", Some("stem_01"), [0., 0.9, 0.]),
            ("bloom", Some("stem_02"), [0., 1.3, 0.]),
        ],
    );
    boxes(&draft, "Potted")
}

/// A drone with two propellers and a gun turret under its hull. No limbs at all.
pub fn drone() -> Model {
    let mut draft = rig::RigDraft {
        joints: vec![],
        mirror_x: None,
    };
    joints(
        &mut draft,
        &[
            ("root", None, [0.; 3]),
            ("body", Some("root"), [0., 1.2, 0.]),
            ("prop_l", Some("body"), [0.4, 1.4, 0.]),
            ("prop_r", Some("body"), [-0.4, 1.4, 0.]),
            ("turret", Some("body"), [0., 1., 0.1]),
            ("barrel", Some("turret"), [0., 1., 0.25]),
            ("barrel_end", Some("barrel"), [0., 1., 0.6]),
        ],
    );
    boxes(&draft, "Drone")
}

/// A person with a valve and a lantern on the back, and an empty socket.
pub fn boiler() -> Model {
    let mut draft = rig::humanoid_template(Vec3::new(-0.3, 0., -0.2), Vec3::new(0.3, 1.75, 0.2));
    joints(
        &mut draft,
        &[
            ("valve", Some("spine_02"), [0., 1.3, -0.25]),
            ("lantern", Some("spine_02"), [0.12, 1.2, -0.25]),
            ("socket_vent", Some("spine_02"), [0., 1.2, -0.2]),
        ],
    );
    boxes(&draft, "Stoker")
}

/// A person with bones of these names from a hand on, with skin. `ends` adds the marks `_a` behind and `_b` in front.
pub fn grown(weapon: &str, hand: &str, ends: bool) -> Model {
    grown_with_length(weapon, hand, ends, 0.4)
}
fn grown_with_length(weapon: &str, hand: &str, ends: bool, length: f32) -> Model {
    let mut draft = rig::humanoid_template(Vec3::new(-0.3, 0., -0.2), Vec3::new(0.3, 1.75, 0.2));
    let at = |z: f32| {
        (draft.joints.iter().find(|j| j.name == hand).unwrap().pos + z * Vec3::Z).to_array()
    };
    let (grip, butt, tip) = (at(0.02), at(-0.15), at(length));
    joints(&mut draft, &[(weapon, Some(hand), grip)]);
    if ends {
        joints(
            &mut draft,
            &[
                (&format!("{weapon}_a"), Some(weapon), butt),
                (&format!("{weapon}_b"), Some(weapon), tip),
            ],
        );
    } else {
        joints(&mut draft, &[("nozzle", Some(weapon), tip)]);
    }
    boxes(&draft, "Armed")
}

/// A bird of prey with its wings half open.
pub fn bird() -> Model {
    let mut draft = rig::RigDraft {
        joints: vec![],
        mirror_x: None,
    };
    joints(
        &mut draft,
        &[
            ("root", None, [0.; 3]),
            ("pelvis", Some("root"), [0., 0.6, -0.09]),
            ("spine_01", Some("pelvis"), [0., 0.76, -0.02]),
            ("spine_02", Some("spine_01"), [0., 0.94, 0.05]),
            ("neck_01", Some("spine_02"), [0., 1.11, 0.12]),
            ("head", Some("neck_01"), [0., 1.23, 0.18]),
        ],
    );
    for (side, x) in [("l", 1.), ("r", -1.)] {
        let n = |name: &str| name.replace('*', side);
        joints(
            &mut draft,
            &[
                (&n("wing_*_01"), Some("spine_02"), [0.15 * x, 1.08, 0.04]),
                (&n("wing_*_02"), Some(&n("wing_*_01")), [0.31 * x, 1.05, 0.]),
                (&n("wing_*_03"), Some(&n("wing_*_02")), [0.7 * x, 1.1, 0.]),
                (&n("thigh_*"), Some("pelvis"), [0.12 * x, 0.55, 0.05]),
                (&n("calf_*"), Some(&n("thigh_*")), [0.13 * x, 0.3, 0.02]),
                (&n("foot_*"), Some(&n("calf_*")), [0.14 * x, 0.05, 0.1]),
            ],
        );
    }
    boxes(&draft, "Falcon")
}

/// A spider on eight legs with a needle in front.
pub fn spider() -> Model {
    let mut draft = rig::RigDraft {
        joints: vec![],
        mirror_x: None,
    };
    joints(
        &mut draft,
        &[
            ("root", None, [0.; 3]),
            ("body", Some("root"), [0., 0.3, 0.]),
            ("head", Some("body"), [0., 0.36, 0.22]),
            ("stinger_01", Some("body"), [0., 0.2, 0.26]),
            ("stinger_02", Some("stinger_01"), [0., 0.2, 0.49]),
        ],
    );
    for (side, x) in [("l", 1.), ("r", -1.)] {
        for (k, z, far) in [
            (1, 0.21, 0.51),
            (2, 0.12, 0.24),
            (3, -0.12, -0.24),
            (4, -0.21, -0.51),
        ] {
            let n = |i: usize| format!("leg_{side}{k}_0{i}");
            let wide = if k == 1 || k == 4 { 0.4 } else { 0.57 };
            joints(
                &mut draft,
                &[
                    (&n(1), Some("body"), [0.2 * x, 0.19, z]),
                    (&n(2), Some(&n(1)), [0.7 * wide * x, 0.36, (z + far) / 2.]),
                    (&n(3), Some(&n(2)), [wide * x, 0.03, far]),
                ],
            );
        }
    }
    let mut model = boxes(&draft, "Spider");
    let needle = model.skeleton.find_bone_by_name("stinger_02").unwrap() as u32;
    for v in model.primitives.iter_mut().flat_map(|p| &mut p.vertices) {
        // A needle is long and thin.
        if v.joints[0] == needle && v.position[2] > 0.495 {
            v.position[2] += 0.15;
        }
    }
    (model.bounds_min, model.bounds_max) = model.compute_bounds();
    model
}

/// A bell that walks on two boots: `human` legs and not one arm. `horns` puts a pair out to its sides.
pub fn bell(horns: bool) -> Model {
    let mut draft = rig::RigDraft {
        joints: vec![],
        mirror_x: None,
    };
    joints(
        &mut draft,
        &[
            ("root", None, [0.; 3]),
            ("Hips", Some("root"), [0., 0.8, 0.]),
            ("Bell", Some("Hips"), [0., 0.95, 0.]),
        ],
    );
    for (side, x) in [("L", 1.), ("R", -1.)] {
        let n = |name: &str| format!("{name}_{side}");
        joints(
            &mut draft,
            &[
                (&n("thigh"), Some("Hips"), [0.2 * x, 0.75, 0.]),
                (&n("calf"), Some(&n("thigh")), [0.2 * x, 0.42, 0.03]),
                (&n("foot"), Some(&n("calf")), [0.2 * x, 0.06, 0.]),
            ],
        );
        if horns {
            joints(
                &mut draft,
                &[(&n("horn"), Some("Bell"), [0.5 * x, 1.2, 0.])],
            );
        }
    }
    boxes(&draft, "BellPenitent")
}

/// A machine on four legs of two bones each, which branch from its chassis.
pub fn chassis() -> Model {
    let mut draft = rig::RigDraft {
        joints: vec![],
        mirror_x: None,
    };
    joints(
        &mut draft,
        &[
            ("root", None, [0.; 3]),
            ("body", Some("root"), [0., 0.46, 0.]),
            ("head", Some("body"), [0., 0.97, 0.]),
        ],
    );
    for (side, x) in [("l", 1.), ("r", -1.)] {
        for (end, z) in [("front", 1.), ("back", -1.)] {
            let n = |i: usize| format!("leg_{end}_{side}_0{i}");
            joints(
                &mut draft,
                &[
                    (&n(1), Some("body"), [0.51 * x, 0.35, 0.39 * z]),
                    (&n(2), Some(&n(1)), [0.92 * x, 0.39, 0.6 * z]),
                ],
            );
        }
    }
    let mut model = boxes(&draft, "Amalgam");
    let bones = model.skeleton.bones.clone();
    for v in model.primitives.iter_mut().flat_map(|p| &mut p.vertices) {
        let name = &bones[v.joints[0] as usize].name;
        let p = &mut v.position;
        if name == "body" {
            // A hull that is wide enough to run a leg into.
            (p[0], p[2]) = (p[0] * 15., p[2] * 15.);
        } else if name.ends_with("_02") && p[0].abs() > 0.94 {
            // The lower leg stands on the floor.
            p[1] = 0.;
        }
    }
    (model.bounds_min, model.bounds_max) = model.compute_bounds();
    model
}

/// `grown` with a knife along the marks: a thick back, and an edge towards `deg` around the blade (0 is up, 90 the left).
pub fn knife(deg: f32) -> Model {
    knife_with_length(deg, 0.4)
}
pub fn knife_with_length(deg: f32, length: f32) -> Model {
    let mut model = grown_with_length("weapon_l", "hand_l", true, length);
    let s = &model.skeleton;
    let world = s.compute_world_matrices(&s.rest_pose());
    let at = |name: &str| {
        (
            s.find_bone_by_name(name).unwrap(),
            world[s.find_bone_by_name(name).unwrap()].w_axis.truncate(),
        )
    };
    let ((bone, _), (_, a), (_, b)) = (at("weapon_l"), at("weapon_l_a"), at("weapon_l_b"));
    let own: Vec<u32> = (0..s.bones.len())
        .filter(|&i| s.bones[i].name.starts_with("weapon_l"))
        .map(|i| i as u32)
        .collect();
    let mesh = &mut model.primitives[0];
    let gone: Vec<bool> = mesh
        .vertices
        .iter()
        .map(|v| own.contains(&v.joints[0]))
        .collect();
    mesh.indices = mesh
        .indices
        .chunks_exact(3)
        .filter(|t| !gone[t[0] as usize])
        .flatten()
        .copied()
        .collect();
    let (long, edge) = (
        (b - a).normalize(),
        Quat::from_axis_angle((a - b).normalize(), deg.to_radians()) * Vec3::Y,
    );
    let across = long.cross(edge);
    let first = mesh.vertices.len() as u32;
    for end in [a, b] {
        for p in [
            edge * 0.03,
            across * 0.01 - edge * 0.03,
            across * -0.01 - edge * 0.03,
        ] {
            mesh.vertices.push(SkinnedVertex {
                position: (end + p).to_array(),
                normal: [0., 1., 0.],
                uv: [0.; 2],
                joints: [bone as _, 0, 0, 0],
                weights: [1., 0., 0., 0.],
            });
        }
    }
    for t in [
        [0, 1, 2],
        [3, 5, 4],
        [0, 3, 4],
        [0, 4, 1],
        [1, 4, 5],
        [1, 5, 2],
        [2, 5, 3],
        [2, 3, 0],
    ] {
        mesh.indices.extend(t.map(|k| first + k));
    }
    model
}

/// Keys as `(bone, frame, turn in degrees about world X, Y, Z)` added to the rest pose at 60 fps.
pub fn session(
    model: Model,
    name: &str,
    frames: u32,
    keys: &[(&str, u32, [f32; 3])],
) -> AnimSession {
    let mut s = AnimSession {
        model: Some(model),
        ..Default::default()
    };
    s.stacks = vec![LayerStack::from_base(Clip::new_empty(
        name,
        f64::from(frames) / 60.,
        60.,
    ))];
    s.active_stack = Some(0);
    s.working_pose = s.model.as_ref().unwrap().skeleton.rest_pose();
    key(&mut s, keys);
    s
}

/// Moves a bone off its rest place, along the axes of the world: `(frame, metres)`.
pub fn shift(s: &mut AnimSession, bone: &str, keys: &[(u32, [f32; 3])]) {
    let skeleton = &s.model.as_ref().unwrap().skeleton;
    let b = skeleton.find_bone_by_name(bone).unwrap();
    let rest = skeleton.bones[b].rest_local;
    let world = skeleton.compute_world_matrices(&skeleton.rest_pose());
    let parent = skeleton.bones[b]
        .parent
        .map_or(Quat::IDENTITY, |p| Quat::from_mat4(&world[p]));
    for &(frame, by) in keys {
        s.stacks[0].base.set_bone_key(
            b,
            f64::from(frame) / 60.,
            Transform {
                translation: rest.translation + parent.inverse() * Vec3::from(by),
                ..rest
            },
            1e-4,
        );
    }
}

pub fn key(s: &mut AnimSession, keys: &[(&str, u32, [f32; 3])]) {
    let skeleton = s.model.as_ref().unwrap().skeleton.clone();
    let world = skeleton.compute_world_matrices(&skeleton.rest_pose());
    for (bone, frame, d) in keys {
        let b = skeleton.find_bone_by_name(bone).unwrap();
        let rest = skeleton.bones[b].rest_local;
        let own = Quat::from_mat4(&world[b]);
        let turn = Quat::from_euler(
            EulerRot::YXZ,
            d[1].to_radians(),
            d[0].to_radians(),
            d[2].to_radians(),
        );
        let rotation = (rest.rotation * own.inverse() * turn * own).normalize();
        s.stacks[0].base.set_bone_key(
            b,
            f64::from(*frame) / 60.,
            Transform { rotation, ..rest },
            1e-4,
        );
    }
}

pub fn call(s: &mut AnimSession, method: &str, params: Value) -> Result<Value, String> {
    s.execute_rpc(method, &params)
}

/// The order an automated caller has to follow: an empty clip, its intent, then the motion.
pub fn made(
    model: Model,
    name: &str,
    frames: u32,
    keys: &[(&str, u32, [f32; 3])],
    form: Value,
) -> AnimSession {
    let mut s = session(model, name, frames, &[]);
    let hits: Vec<f64> = form["hits"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|h| h["time_s"].as_f64().unwrap())
        .collect();
    call(&mut s, "submit_production_intent", form).unwrap_or_else(|e| panic!("{name}: {e}"));
    hits.into_iter().for_each(|t| mark(&mut s, t));
    key(&mut s, keys);
    s
}

/// The window in which the game deals the damage of the blow at `time`. Without one no blow passes.
pub fn mark(s: &mut AnimSession, time: f64) {
    call(
        s,
        "add_marker",
        json!({"time":time - 0.05,"end_time":time + 0.05,"name":"WeaponTrace"}),
    )
    .unwrap();
}

pub const IDLE: &[(&str, u32, [f32; 3])] = &[
    ("spine_02", 0, [0., 0., 0.]),
    ("spine_02", 60, [2., 0., 0.]),
    ("spine_02", 120, [0., 0., 0.]),
    ("head", 0, [0., 0., 0.]),
    ("head", 60, [-1., 3., 0.]),
    ("head", 120, [0., 0., 0.]),
];

pub fn idle_form(rig: &str, weapon: &str) -> Value {
    json!({"purpose":"적이 없는 동안 숨을 고르며 주위를 살피는 대기 동작","attack_type":"none","loop":true,
        "style":{"preset":if rig == "human" { "knight" } else { "beast" },"action":"idle","rig":rig,"weapon":weapon}})
}

pub const PUNCH: &[(&str, u32, [f32; 3])] = &[
    ("upperarm_r", 0, [0.; 3]),
    ("upperarm_r", 20, [25., 0., 0.]),
    ("upperarm_r", 30, [-80., 0., 0.]),
    ("upperarm_r", 36, [-84., 0., 0.]),
    ("upperarm_r", 80, [0.; 3]),
    ("lowerarm_r", 0, [0.; 3]),
    ("lowerarm_r", 20, [-60., 0., 0.]),
    ("lowerarm_r", 30, [-10., 0., 0.]),
    ("lowerarm_r", 36, [-4., 0., 0.]),
    ("lowerarm_r", 80, [0.; 3]),
    ("clavicle_r", 0, [0.; 3]),
    ("clavicle_r", 20, [0., -4., 0.]),
    ("clavicle_r", 30, [0., 12., 0.]),
    ("clavicle_r", 80, [0.; 3]),
    ("spine_02", 0, [0.; 3]),
    ("spine_02", 20, [0., -15., 0.]),
    ("spine_02", 30, [4., 12., 0.]),
    ("spine_02", 80, [0.; 3]),
    ("head", 0, [0.; 3]),
    ("head", 14, [0., 4., 0.]),
    ("head", 80, [0.; 3]),
];

pub fn punch_form() -> Value {
    json!({"purpose":"앞에 선 적의 가슴을 오른주먹으로 짧게 친다","attack_type":"strike","loop":false,"hits":[{"time_s":0.47,"min_speed_mps":2.0}],
        "style":{"preset":"knight","action":"strike","rig":"human","weapon":"none","strike_bone":"hand_r","target":{"distance":0.7,"angle":0,"height":[1.1,1.6],"radius":0.2}}})
}

/// A side snap of the jaws: the head arrives from the left.
pub const BITE: &[(&str, u32, [f32; 3])] = &[
    ("neck_01", 0, [0.; 3]),
    ("neck_01", 24, [0., 45., 0.]),
    ("neck_01", 33, [4., -25., 0.]),
    ("neck_01", 38, [4., -28., 0.]),
    ("neck_01", 80, [0.; 3]),
    ("spine_02", 0, [0.; 3]),
    ("spine_02", 24, [0., 3., 0.]),
    ("spine_02", 34, [0., -3., 0.]),
    ("spine_02", 80, [0.; 3]),
];

pub fn bite_form() -> Value {
    json!({"purpose":"옆으로 피한 사냥감의 다리를 고개를 꺾어 문다","attack_type":"strike","loop":false,"hits":[{"time_s":0.53,"min_speed_mps":2.0}],
        "style":{"preset":"beast","action":"strike","rig":"quadruped","weapon":"none","strike_bone":"head","target":{"distance":0.98,"angle":12,"height":[0.5,1.1],"radius":0.1}}})
}

/// Every way a file can leave: `(tool, arguments, what it writes)`.
pub fn exports(dir: &std::path::Path) -> Vec<(&'static str, Value, std::path::PathBuf)> {
    let file = |name: &str| dir.join(name);
    let to = |name: &str| json!({"path":file(name)});
    vec![
        ("export_fbx", to("a.fbx"), file("a.fbx")),
        ("export_glb", to("a.glb"), file("a.glb")),
        ("export_bvh", to("a.bvh"), file("a.bvh")),
        ("export_usda", to("a.usda"), file("a.usda")),
        (
            "batch_export",
            json!({"out_dir":file("all"),"format":"fbx_unreal"}),
            file("all"),
        ),
        ("export_notifies", to("a.json"), file("a.json")),
    ]
}

/// An empty folder of its own, removed when the test ends.
pub struct Scratch(pub std::path::PathBuf);
impl Scratch {
    pub fn new(name: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("animstudio_gate_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
    pub fn empty(&self) -> bool {
        std::fs::read_dir(&self.0).unwrap().next().is_none()
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
