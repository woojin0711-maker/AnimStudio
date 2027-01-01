//! One check for each bug fixed in v1.3.3. The scenes are small ones made here; nothing is read from the user's files.

use anim_core::dynamics::analyze_dynamics;
use anim_core::*;
use glam::{Quat, Vec3};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

/// A folder of its own for each test, empty at the start.
fn scratch(test: &str) -> PathBuf {
    let dir = std::env::temp_dir().join("animstudio_v133_tests").join(test);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// `(name, parent, x, y, z)` in parent space, identity rotations.
fn skeleton(rows: &[(&str, Option<usize>, f32, f32, f32)]) -> Skeleton {
    let mut skel = Skeleton {
        fbx_frames: false,
        bones: rows
            .iter()
            .map(|&(name, parent, x, y, z)| Bone {
                name: name.to_string(),
                parent,
                rest_local: Transform::new(Vec3::new(x, y, z), Quat::IDENTITY, Vec3::ONE),
                inverse_bind: glam::Mat4::IDENTITY,
            })
            .collect(),
    };
    let world = skel.compute_world_matrices(&skel.rest_pose());
    for (b, w) in skel.bones.iter_mut().zip(world) {
        b.inverse_bind = w.inverse();
    }
    skel
}

fn humanoid() -> Skeleton {
    skeleton(&[
        ("root", None, 0.0, 0.0, 0.0),                 // 0
        ("pelvis", Some(0), 0.0, 1.0, 0.0),            // 1
        ("spine_01", Some(1), 0.0, 0.10, 0.0),         // 2
        ("spine_02", Some(2), 0.0, 0.15, 0.0),         // 3
        ("spine_03", Some(3), 0.0, 0.15, 0.0),         // 4
        ("neck_01", Some(4), 0.0, 0.20, 0.0),          // 5
        ("head", Some(5), 0.0, 0.10, 0.0),             // 6
        ("clavicle_l", Some(4), 0.05, 0.15, 0.0),      // 7
        ("upperarm_l", Some(7), 0.15, 0.0, 0.0),       // 8
        ("lowerarm_l", Some(8), 0.28, 0.0, 0.0),       // 9
        ("hand_l", Some(9), 0.26, 0.0, 0.0),           // 10
        ("clavicle_r", Some(4), -0.05, 0.15, 0.0),     // 11
        ("upperarm_r", Some(11), -0.15, 0.0, 0.0),     // 12
        ("lowerarm_r", Some(12), -0.28, 0.0, 0.0),     // 13
        ("hand_r", Some(13), -0.26, 0.0, 0.0),         // 14
        ("thigh_l", Some(1), 0.10, -0.05, 0.0),        // 15
        ("calf_l", Some(15), 0.0, -0.45, 0.0),         // 16
        ("foot_l", Some(16), 0.0, -0.42, 0.0),         // 17
        ("ball_l", Some(17), 0.0, -0.07, 0.12),        // 18
        ("thigh_r", Some(1), -0.10, -0.05, 0.0),       // 19
        ("calf_r", Some(19), 0.0, -0.45, 0.0),         // 20
        ("foot_r", Some(20), 0.0, -0.42, 0.0),     // 21
        ("ball_r", Some(21), 0.0, -0.07, 0.12),        // 22
        ("index_01_r", Some(14), -0.08, 0.0, 0.0),     // 23
        ("lowerarm_twist_01_r", Some(13), -0.13, 0.0, 0.0), // 24
    ])
}

fn vertex(x: f32, y: f32, z: f32, joint: u32) -> SkinnedVertex {
    SkinnedVertex { position: [x, y, z], normal: [0.0, 0.0, 1.0], uv: [x, y], joints: [joint, 0, 0, 0], weights: [1.0, 0.0, 0.0, 0.0] }
}

/// One quad on the head with two expressions.
fn face_model(skeleton: Skeleton) -> Model {
    let head = skeleton.find_bone_by_name("head").unwrap_or(0) as u32;
    let vertices = vec![vertex(-0.1, 1.6, 0.1, head), vertex(0.1, 1.6, 0.1, head), vertex(0.1, 1.8, 0.1, head), vertex(-0.1, 1.8, 0.1, head)];
    let morph = |name: &str, dy: f32| MorphTarget {
        name: name.to_string(),
        position_deltas: vec![[0.0, dy, 0.0], [0.0, dy, 0.0], [0.0; 3], [0.0; 3]],
        normal_deltas: Vec::new(),
    };
    Model {
        name: "face".into(),
        skeleton,
        primitives: vec![MeshPrimitive {
            name: "head_0".into(),
            vertices,
            indices: vec![0, 1, 2, 0, 2, 3],
            material_index: Some(0),
            morph_targets: vec![morph("jawOpen", -0.05), morph("mouthSmileLeft", 0.02)],
        }],
        materials: vec![Material::pbr("Skin", [0.8, 0.5, 0.4, 1.0], 1.0, 0.2)],
        clips: vec![],
        bounds_min: Vec3::ZERO,
        bounds_max: Vec3::ONE,
    }
}

fn session(model: Model, clip: Clip) -> AnimSession {
    let mut s = AnimSession {
        model: Some(model),
        model_path: Some(PathBuf::from("v133_model.glb")),
        stacks: vec![LayerStack::from_base(clip)],
        active_stack: Some(0),
        ..Default::default()
    };
    s.sync_working_pose();
    s
}

/// Keys every bone at rest on frame 0 so tools have something to read.
fn rest_clip(skel: &Skeleton, name: &str, duration: f64, fps: f32) -> Clip {
    let mut clip = Clip::new_empty(name, duration, fps);
    for (i, b) in skel.bones.iter().enumerate() {
        clip.set_bone_key(i, 0.0, b.rest_local, 1e-4);
    }
    clip
}

fn has_nan(stack: &LayerStack) -> bool {
    let clips = std::iter::once(&stack.base).chain(stack.layers.iter().map(|l| &l.clip));
    clips.flat_map(|c| &c.tracks).any(|t| {
        t.translations.iter().any(|k| !k.1.is_finite()) || t.rotations.iter().any(|k| !k.1.is_finite()) || t.scales.iter().any(|k| !k.1.is_finite())
    })
}

fn stand(skel: &Skeleton) -> AnimSession {
    session(face_model(skel.clone()), rest_clip(skel, "Stand", 1.0, 60.0))
}

/// Rest, with the pelvis going to `to` at the end.
fn pelvis_move(skel: &Skeleton, name: &str, duration: f64, fps: f32, to: Vec3) -> LayerStack {
    let mut clip = rest_clip(skel, name, duration, fps);
    clip.set_bone_key(1, duration, Transform { translation: to, ..skel.bones[1].rest_local }, 1e-6);
    LayerStack::from_base(clip)
}

/// Frames held at 30 fps, the pelvis 0.1 m higher on each.
fn held(skel: &Skeleton) -> LayerStack {
    let mut clip = Clip::new_empty("Held", 0.1, 30.0);
    clip.interpolation = Interpolation::Step;
    for f in 0..=3 {
        let y = 1.0 + 0.1 * f as f32;
        clip.set_bone_key(1, f as f64 / 30.0, Transform { translation: Vec3::Y * y, ..skel.bones[1].rest_local }, 1e-5);
    }
    LayerStack::from_base(clip)
}

fn talk() -> Vec<(f64, f32)> {
    vec![(0.0, 0.0), (0.5, 1.0), (1.0, 0.0)]
}

fn glb_json(path: &Path) -> (Vec<u8>, Value, usize) {
    let bytes = std::fs::read(path).unwrap();
    let len = u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
    let doc = serde_json::from_slice(&bytes[20..20 + len]).unwrap();
    (bytes, doc, 20 + len + 8)
}

fn turned_deg(skel: &Skeleton, stack: &LayerStack, bone: usize) -> f32 {
    stack.evaluate(skel, 0.0)[bone].rotation.angle_between(skel.bones[bone].rest_local.rotation).to_degrees()
}

fn close(a: f64, b: f64, eps: f64) -> bool {
    (a - b).abs() <= eps
}

#[test]
fn p0_1_a_broken_rotation_never_reaches_the_file() {
    let skel = humanoid();
    let dir = scratch("p0_1");
    let mut s = stand(&skel);
    assert!(s.execute_rpc("set_bone_pose", &json!({ "bone": "hand_r", "time": 0.0, "rotation_quat": [0, 0, 0, 0], "apply_limits": false })).is_err());
    // A parent of no size has no direction to turn a child in.
    s.execute_rpc("set_bone_pose", &json!({ "bone": "hand_r", "time": 0.0, "scale": [0, 0, 0] })).unwrap();
    let _ = s.execute_rpc("set_bone_pose", &json!({ "bone": "index_01_r", "time": 0.0, "rotate_by_deg": [0, 30, 0], "space": "world" }));
    assert!(!has_nan(&s.stacks[0]));
    let path = dir.join("ok.animproj.json");
    s.execute_rpc("save_project", &json!({ "path": path })).unwrap();
    assert_eq!(load_project(&path).unwrap().stacks.len(), 1);

    // Whatever else puts one in: the good file stays as it is.
    let good = std::fs::read(&path).unwrap();
    let mut proj = load_project(&path).unwrap();
    proj.stacks[0].base.tracks[0].translations[0].1.x = f32::NAN;
    assert!(save_project(&path, &proj).is_err());
    assert_eq!(std::fs::read(&path).unwrap(), good);
}

#[test]
fn p0_2_a_triangle_past_the_last_vertex_is_left_out() {
    let dir = scratch("p0_2");
    let (path, bad) = (dir.join("src.glb"), dir.join("bad.glb"));
    export_glb(&path, &face_model(humanoid()), &[]).unwrap();
    let (mut bytes, doc, bin) = glb_json(&path);
    let acc = doc["meshes"][0]["primitives"][0]["indices"].as_u64().unwrap() as usize;
    let view = doc["accessors"][acc]["bufferView"].as_u64().unwrap() as usize;
    let at = bin + doc["bufferViews"][view]["byteOffset"].as_u64().unwrap() as usize;
    bytes[at..at + 4].copy_from_slice(&9999u32.to_le_bytes());
    std::fs::write(&bad, &bytes).unwrap();
    let mut m = load_model(&bad).unwrap();
    assert_eq!(m.primitives[0].indices, [0, 2, 3]);
    // The writers do not trust a model made elsewhere either.
    m.primitives[0].indices = vec![9999, 1, 2, 0, 2, 3];
    export_fbx(&dir.join("out.fbx"), &m, &[], FbxPreset::Unreal).unwrap();
    export_glb(&dir.join("out.glb"), &m, &[]).unwrap();
}

#[test]
fn p0_3_a_prop_on_a_bone_the_model_lacks_is_dropped() {
    let skel = humanoid();
    let lost = SavedProp {
        tip_end: None,
        grip_range: None,
        blade_edge_local: None,
        double_edged: None,
        bone_poses: Vec::new(),
        tracks: Vec::new(),
        source: PropSource::Builtin(BuiltinPropKind::Sword),
        socket_bone: 999,
        local_offset: Transform::IDENTITY,
        grip_local_pos: Vec3::ZERO,
        visible: true,
        extra_fields: Default::default(),
    };
    let mut s = stand(&skel);
    s.props.push(lost.clone());
    s.execute_rpc("sample_bone_curve", &json!({ "bone": "pelvis" })).unwrap();
    assert!(s.execute_rpc("analyze_dynamics", &json!({ "strike_bone": "prop_tip" })).is_err());

    let dir = scratch("p0_3");
    let glb = dir.join("m.glb");
    export_glb(&glb, &face_model(skel.clone()), &[]).unwrap();
    s.execute_rpc("load_model", &json!({ "path": glb })).unwrap();
    s.props = vec![lost];
    let path = dir.join("p.animproj.json");
    s.execute_rpc("save_project", &json!({ "path": path })).unwrap();
    let mut back = AnimSession::default();
    let said = back.execute_rpc("open_project", &json!({ "path": path })).unwrap();
    assert!(back.props.is_empty());
    assert!(said.to_string().contains("소품") || said.to_string().contains("무기"), "it has to say so: {said}");
}

#[test]
fn p1_1_a_held_key_holds_its_own_pose_in_fbx() {
    let skel = humanoid();
    let path = scratch("p1_1").join("held.fbx");
    let stacks = [held(&skel), pelvis_move(&skel, "Smooth60", 0.1, 60.0, Vec3::new(0.0, 1.0, 0.1))];
    export_fbx(&path, &face_model(skel.clone()), &stacks, FbxPreset::Unity).unwrap();
    let scene = ufbx::load_file(path.to_str().unwrap(), ufbx::LoadOpts::default()).unwrap();
    let pelvis = scene.nodes.iter().find(|n| n.element.name.as_ref() == "pelvis").unwrap();
    let take = scene.anim_stacks.iter().find(|a| a.element.name.as_ref() == "Held").unwrap();
    for f in 0..=6 {
        let t = f as f64 / 60.0;
        let (file, app) = (pelvis.evaluate_transform(&take.anim, t).translation.y, stacks[0].evaluate(&skel, t)[1].translation.y);
        assert!(close(file, app as f64, 1e-3), "frame {f}: file {file}, app {app}");
    }
}

#[test]
fn p1_2_an_anim_only_file_keeps_the_face() {
    let skel = humanoid();
    let model = face_model(skel.clone());
    let mut face_only = LayerStack::from_base(Clip::new_empty("Talk", 1.0, 60.0));
    face_only.morph_tracks.insert("jawOpen".into(), talk());
    let dir = scratch("p1_2");
    let cfg = |format| BatchExportConfig { format, template: "{clip}".into(), anim_only: true };
    let glb = batch_export_clips(&dir, &model, &[face_only.clone()], &cfg(BatchExportFormat::Glb)).unwrap();
    assert_eq!(load_model(&glb[0]).unwrap().clips[0].morph_tracks.keys().collect::<Vec<_>>(), ["jawOpen"]);
    let fbx = batch_export_clips(&dir, &model, &[face_only], &cfg(BatchExportFormat::FbxUnreal)).unwrap();
    let scene = ufbx::load_file(fbx[0].to_str().unwrap(), ufbx::LoadOpts::default()).unwrap();
    assert_eq!((scene.anim_stacks.len(), scene.blend_channels.len()), (1, 2));
    // Without a face key there is no mesh to carry.
    let body = pelvis_move(&skel, "Walk", 1.0, 60.0, Vec3::Y);
    assert!(anim_only_model(&model, &[body]).primitives.is_empty());
}

fn timed_session() -> AnimSession {
    let skel = humanoid();
    let mut s = session(face_model(skel.clone()), pelvis_move(&skel, "Atk", 2.0, 60.0, Vec3::new(0.0, 1.0, 1.0)).base);
    s.execute_rpc("add_marker", &json!({ "name": "HitBox", "time": 1.2, "end_time": 1.5 })).unwrap();
    s.execute_rpc("add_constraint", &json!({ "kind": "ik_target", "bone": "foot_r", "start_time": 1.1, "end_time": 1.6, "blend_frames": 2 })).unwrap();
    s
}

#[test]
fn p1_3_time_edits_move_constraints_and_marker_ends_too() {
    for (method, params, moved) in [
        ("trim_clip", json!({ "start_time": 1.0, "end_time": 2.0 }), -1.0),
        ("retime_segments", json!({ "segments": [{ "start": 0.0, "end": 1.0, "speed": 2.0 }] }), -0.5),
        ("copy_range", json!({ "start_time": 0.0, "end_time": 0.5, "insert_at": 0.5, "blend_sec": 0.0 }), 0.5),
        ("apply_hitstop", json!({ "time": 0.5, "hold_frames": 6 }), 0.1),
    ] {
        let mut s = timed_session();
        s.execute_rpc(method, &params).unwrap();
        let (m, c) = (&s.stacks[0].markers[0], &s.stacks[0].constraints[0]);
        assert!(close(m.time, 1.2 + moved, 1e-6) && close(m.end_time.unwrap(), 1.5 + moved, 1e-6), "{method}: {m:?}");
        let full: Vec<f64> = c.weight_keys.iter().filter(|k| k.1 == 1.0).map(|k| k.0).collect();
        assert!(close(full[0], 1.1 + moved, 1e-6) && close(full[1], 1.6 + moved, 1e-6), "{method}: {full:?}");
        let ConstraintKind::IkTarget { target_keys, .. } = &c.kind else { unreachable!() };
        assert!(target_keys.iter().any(|k| close(k.0, 1.1 + moved, 1e-6)), "{method}: {target_keys:?}");
    }
}

#[test]
fn p1_4_a_hit_stop_on_an_additive_layer_does_not_double_the_pose() {
    let skel = humanoid();
    let mut s = stand(&skel);
    s.execute_rpc("add_layer", &json!({ "name": "fix", "mode": "additive" })).unwrap();
    s.execute_rpc("apply_hitstop", &json!({ "time": 0.5, "hold_frames": 3, "shake_amplitude": 0.0, "squash_amount": 0.0 })).unwrap();
    for (p, b) in s.stacks[0].evaluate(&skel, 0.5 + 1.0 / 60.0).iter().zip(&skel.bones) {
        assert!(p.translation.distance(b.rest_local.translation) < 1e-4, "{}: {:?}", b.name, p.translation);
    }
}

#[test]
fn p1_5_a_baked_sequence_ends_on_its_last_pose_with_its_face() {
    let skel = humanoid();
    let mut run = pelvis_move(&skel, "Run", 1.0, 60.0, Vec3::new(0.0, 1.0, 1.0));
    run.morph_tracks.insert("jawOpen".into(), vec![(0.0, 0.0), (1.0, 1.0)]);
    let strip = NlaStrip { clip_index: 0, start_time: 0.0, speed: 1.0, repeats: 1.0, blend_in: 0.0, blend_out: 0.0, weight: 1.0, bone_mask: vec![] };
    let baked = NlaTimeline { strips: vec![strip] }.bake_to_clip("Seq", &skel, std::slice::from_ref(&run), 60.0);
    assert_eq!(baked.fps, 60.0);
    assert!(close(sample_pose(&skel, &baked, 1.0)[1].translation.z as f64, 1.0, 1e-4));
    assert!(close(sample_morph_track(&baked.morph_tracks["jawOpen"], 1.0) as f64, 1.0, 1e-3));
}

#[test]
fn p1_6_knees_keep_bending_the_way_the_character_faces() {
    for turned in [false, true] {
        let mut skel = humanoid();
        if turned {
            skel.bones[0].rest_local.rotation = Quat::from_rotation_y(std::f32::consts::PI);
        }
        let mut clip = rest_clip(&skel, "Stand", 1.0, 30.0);
        for t in [0.0, 1.0] {
            for (name, deg) in [("thigh_l", -20.0_f32), ("thigh_r", -20.0), ("calf_l", 40.0), ("calf_r", 40.0), ("spine_01", 45.0)] {
                let b = skel.find_bone_by_name(name).unwrap();
                clip.set_bone_key(b, t, Transform { rotation: Quat::from_rotation_x(deg.to_radians()), ..skel.bones[b].rest_local }, 1e-6);
            }
        }
        let mut s = session(face_model(skel.clone()), clip);
        s.execute_rpc("bake_auto_physics", &json!({ "blend": 1.0 })).unwrap();
        let pose = s.stacks[0].evaluate(&skel, 0.5);
        let w = skel.compute_world_matrices(&pose);
        let at = |n: &str| w[skel.find_bone_by_name(n).unwrap()].w_axis.truncate();
        let ahead = (at("calf_l") - (at("thigh_l") + at("foot_l")) * 0.5).dot(character_forward(&skel, &pose));
        assert!(ahead > 0.1, "turned {turned}: the knee is {ahead} m ahead");
    }
}

#[test]
fn p1_7_baking_layers_does_not_roll_the_foot_twice() {
    let skel = humanoid();
    let mut s = stand(&skel);
    s.execute_rpc("add_constraint", &json!({ "kind": "foot_roll", "bone": "foot_r", "toe_bone": "ball_r", "roll_deg": 30.0 })).unwrap();
    let before = s.stacks[0].evaluate(&skel, 0.5);
    s.execute_rpc("bake_layers", &json!({})).unwrap();
    let foot = skel.find_bone_by_name("foot_r").unwrap();
    let turn = |pose: &[Transform]| skel.compute_world_matrices(pose)[foot].to_scale_rotation_translation().1;
    let off = turn(&before).angle_between(turn(&s.stacks[0].evaluate(&skel, 0.5))).to_degrees();
    assert!(off < 0.1, "{off} degrees more");
}

#[test]
fn p1_8_a_plan_looks_the_same_at_30_and_60_fps() {
    let skel = humanoid();
    let head = skel.find_bone_by_name("head").unwrap();
    let yaw = [30.0, 60.0].map(|fps| {
        let mut s = stand(&skel);
        let plan = json!({ "name": "Look", "duration": 2.0, "fps": fps, "life": 0.0, "look": [[0.6, 0.0, 0.0], [1.0, 70.0, 0.0], [2.0, 70.0, 0.0]] });
        let made = s.execute_rpc("compose_motion", &json!({ "plan": plan })).unwrap()["clip_index"].as_u64().unwrap() as usize;
        [0.5, 0.6, 0.7, 0.8].map(|t| {
            let f = skel.compute_world_matrices(&s.stacks[made].evaluate(&skel, t))[head].transform_vector3(Vec3::Z);
            f.x.atan2(f.z).to_degrees() as f64
        })
    });
    assert!(yaw[0].iter().zip(yaw[1]).all(|(a, b)| close(*a, b, 2.0)), "{yaw:?}");
}

#[test]
fn p1_9_and_p1_10_a_move_reads_the_same_at_30_and_60_fps() {
    let skel = humanoid();
    let ease = |x: f64| {
        let x = x.clamp(0.0, 1.0);
        x * x * (3.0 - 2.0 * x)
    };
    let read = [30.0_f32, 60.0].map(|fps| {
        let mut clip = Clip::new_empty("Atk", 1.0, fps);
        let mut swing = rest_clip(&skel, "Swing", 1.0, fps);
        for f in 0..=fps as usize {
            let t = f as f64 / fps as f64;
            let mut pelvis = skel.bones[1].rest_local;
            pelvis.translation.z = (0.2 * ease((t - 0.2) / 0.2)) as f32;
            clip.set_bone_key(1, t, pelvis, 1e-6);
            let mut hand = skel.bones[14].rest_local;
            hand.translation.z = (0.8 * ease((t - 0.3) / 0.2).powi(3)) as f32;
            clip.set_bone_key(14, t, hand, 1e-6);
            let deg = (((t - 0.3) / 0.1).clamp(0.0, 1.0) * 60.0) as f32;
            swing.set_bone_key(12, t, Transform { rotation: Quat::from_rotation_z(deg.to_radians()), ..skel.bones[12].rest_local }, 1e-6);
        }
        let body: Vec<usize> = (0..skel.bones.len()).collect();
        let d = analyze_dynamics(&skel, &LayerStack::from_base(clip), Some((14, Vec3::ZERO)), &skel.rest_pose(), &body);
        let limits = session(face_model(skel.clone()), swing).execute_rpc("check_body_limits", &json!({})).unwrap();
        (d, limits)
    });
    let [(a, slow), (b, fast)] = &read;
    assert_eq!((a.pelvis_lead_frames, a.follow_hold_frames), (b.pelvis_lead_frames, b.follow_hold_frames));
    assert!(close(a.accel_1f_ratio.unwrap() as f64, b.accel_1f_ratio.unwrap() as f64, 0.2), "{:?} {:?}", a.accel_1f_ratio, b.accel_1f_ratio);
    for k in ["body_push_g", "body_drive_g"] {
        assert!(close(slow[k].as_f64().unwrap(), fast[k].as_f64().unwrap(), 0.05), "{k}: {} {}", slow[k], fast[k]);
    }
}

#[test]
fn p1_11_an_exported_clip_can_carry_the_twist_the_window_shows() {
    let skel = humanoid();
    let (hand, twist) = (14, 24);
    let mut clip = rest_clip(&skel, "Roll", 1.0, 60.0);
    clip.tracks.retain(|t| t.bone_index != twist);
    clip.set_bone_key(hand, 0.0, Transform { rotation: Quat::from_rotation_x(1.0), ..skel.bones[hand].rest_local }, 1e-4);
    let stack = LayerStack::from_base(clip);
    let mut shown = stack.evaluate(&skel, 0.0);
    apply_auto_twist_bones_unkeyed(&skel, Some(&stack), &mut shown);
    assert!(turned_deg(&skel, &stack, twist) < 0.1);
    let out = with_auto_twist(&skel, &stack);
    assert!(out.evaluate(&skel, 0.0)[twist].rotation.angle_between(shown[twist].rotation) < 1e-3);
    assert!(turned_deg(&skel, &out, twist) > 20.0);
}

#[test]
fn p1_12_baking_the_twist_with_a_layer_picked_reads_the_whole_clip() {
    let skel = skeleton(&[
        ("root", None, 0.0, 0.0, 0.0),
        ("pelvis", Some(0), 0.0, 1.0, 0.0),
        ("upperarm_r", Some(1), -0.2, 0.4, 0.0),
        ("upperarm_twist_01_r", Some(2), -0.1, 0.0, 0.0),
        ("lowerarm_r", Some(2), -0.28, 0.0, 0.0),
        ("lowerarm_twist_01_r", Some(4), -0.13, 0.0, 0.0),
        ("hand_r", Some(4), -0.26, 0.0, 0.0),
    ]);
    let (twist, hand) = (5, 6);
    let mut clip = rest_clip(&skel, "Roll", 1.0, 60.0);
    clip.set_bone_key(hand, 0.0, Transform { rotation: Quat::from_rotation_x(1.0), ..skel.bones[hand].rest_local }, 1e-4);
    let mut s = session(face_model(skel.clone()), clip);
    s.execute_rpc("bake_auto_twist", &json!({})).unwrap();
    let before = turned_deg(&skel, &s.stacks[0], twist);
    // The hand is rolled in the clip below: a layer read alone would not know.
    s.execute_rpc("add_layer", &json!({ "name": "arm fix", "mode": "override" })).unwrap();
    s.execute_rpc("set_bone_pose", &json!({ "bone": "upperarm_r", "time": 0.0, "rotate_by_deg": [40, 0, 0], "apply_limits": false })).unwrap();
    s.execute_rpc("bake_auto_twist", &json!({})).unwrap();
    let after = turned_deg(&skel, &s.stacks[0], twist);
    assert!(before > 20.0 && (before - after).abs() < 0.5, "{before} -> {after}");
}

#[test]
fn p1_13_bvh_keeps_a_pelvis_under_a_root_bone_moving() {
    let skel = humanoid();
    let path = scratch("p1_13").join("crouch.bvh");
    export_bvh(&path, &skel, &pelvis_move(&skel, "Crouch", 1.0, 60.0, Vec3::Y * 0.6)).unwrap();
    let back = load_bvh(&path).unwrap();
    let pelvis = back.skeleton.find_bone_by_name("pelvis").unwrap();
    let y = back.skeleton.compute_world_matrices(&sample_pose(&back.skeleton, &back.clips[0], 1.0))[pelvis].w_axis.y;
    assert!(close(y as f64, 0.6, 1e-3), "{y}");
}

#[test]
fn p1_14_one_scene_does_not_wipe_the_joint_limits_of_another() {
    let skel = humanoid();
    let dir = scratch("p1_14");
    let glb = dir.join("m.glb");
    export_glb(&glb, &face_model(skel.clone()), &[]).unwrap();
    let mut a = AnimSession::default();
    a.execute_rpc("load_model", &json!({ "path": glb })).unwrap();
    a.joint_limits.insert("calf_l".into(), JointLimit { min_deg: Vec3::splat(-5.0), max_deg: Vec3::splat(5.0) });
    let mut b = AnimSession::default();
    b.execute_rpc("load_model", &json!({ "path": glb })).unwrap();
    let path = dir.join("a.animproj.json");
    a.execute_rpc("save_project", &json!({ "path": path })).unwrap();
    assert!(load_project(&path).unwrap().joint_limits.contains_key("calf_l"));
    assert!(b.to_project().unwrap().joint_limits.is_empty());
}

#[test]
fn p2_1_p2_4_and_p2_5_a_glb_comes_back_as_it_was() {
    let skel = humanoid();
    let model = face_model(skel.clone());
    let path = scratch("p2_1").join("a.glb");
    let mut face = LayerStack::from_base(Clip::new_empty("face", 1.0, 60.0));
    face.morph_tracks.insert("jawOpen".into(), talk());
    export_glb(&path, &model, &[pelvis_move(&skel, "off_grid", 1.01, 60.0, Vec3::Y), face]).unwrap();
    let back = load_model(&path).unwrap();
    assert!(back.clips.iter().all(|c| c.fps == 60.0), "{:?}", back.clips.iter().map(|c| c.fps).collect::<Vec<_>>());
    assert_eq!((back.materials[0].metallic, back.materials[0].roughness), (1.0, 0.2));
    // The format does not allow a mesh with nothing in it.
    export_glb(&path, &anim_only_model(&model, &[]), &[pelvis_move(&skel, "w", 1.0, 60.0, Vec3::Y)]).unwrap();
    assert!(glb_json(&path).1["meshes"].as_array().is_none_or(|m| m.iter().all(|m| m["primitives"].as_array().is_some_and(|p| !p.is_empty()))));
}

/// Writes a `.gltf` whose buffers are `parts`, one accessor for each: `(type, count, numbers)`.
fn write_gltf(path: &Path, parts: &[(&str, usize, &[f32])], mut doc: Value) {
    let (mut bin, mut views, mut accessors) = (Vec::new(), Vec::new(), Vec::new());
    for (i, (kind, count, numbers)) in parts.iter().enumerate() {
        views.push(json!({ "buffer": 0, "byteOffset": bin.len(), "byteLength": numbers.len() * 4 }));
        let mut a = json!({ "bufferView": i, "componentType": 5126, "count": count, "type": kind });
        if *kind == "VEC3" || i == 2 {
            let n = if *kind == "VEC3" { 3 } else { 1 };
            let edge = |f: fn(f32, f32) -> f32| (0..n).map(|k| numbers.iter().skip(k).step_by(n).copied().reduce(f).unwrap()).collect::<Vec<_>>();
            a["min"] = json!(edge(f32::min));
            a["max"] = json!(edge(f32::max));
        }
        accessors.push(a);
        numbers.iter().for_each(|x| bin.extend_from_slice(&x.to_le_bytes()));
    }
    std::fs::write(path.with_extension("bin"), &bin).unwrap();
    let uri = path.with_extension("bin").file_name().unwrap().to_string_lossy().into_owned();
    doc["asset"] = json!({ "version": "2.0" });
    doc["buffers"] = json!([{ "uri": uri, "byteLength": bin.len() }]);
    doc["bufferViews"] = json!(views);
    doc["accessors"] = json!(accessors);
    std::fs::write(path, serde_json::to_vec(&doc).unwrap()).unwrap();
}

const TRIANGLE: [f32; 9] = [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
const LIFT: [f32; 9] = [0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0];

#[test]
fn p2_2_a_face_on_a_turned_node_moves_the_way_it_is_turned() {
    let path = scratch("p2_2").join("m.gltf");
    let h = std::f32::consts::FRAC_1_SQRT_2;
    write_gltf(&path, &[("VEC3", 3, &TRIANGLE), ("VEC3", 3, &LIFT)], json!({
        "scene": 0, "scenes": [{ "nodes": [0] }],
        "nodes": [{ "mesh": 0, "rotation": [0.0, 0.0, h, h], "scale": [2.0, 2.0, 2.0] }],
        "meshes": [{ "primitives": [{ "attributes": { "POSITION": 0 }, "targets": [{ "POSITION": 1 }] }] }],
    }));
    let m = load_model(&path).unwrap();
    let moved = Vec3::from(m.primitives[0].morph_targets[0].position_deltas[0]);
    assert!(moved.distance(Vec3::new(-2.0, 0.0, 0.0)) < 1e-4, "{moved}");
}

#[test]
fn p2_3_two_nameless_faces_keep_a_curve_each() {
    let path = scratch("p2_3").join("two.gltf");
    let prim = json!({ "attributes": { "POSITION": 0 }, "targets": [{ "POSITION": 1 }] });
    let parts: [(&str, usize, &[f32]); 5] =
        [("VEC3", 3, &TRIANGLE), ("VEC3", 3, &LIFT), ("SCALAR", 2, &[0.0, 1.0]), ("SCALAR", 2, &[0.0, 1.0]), ("SCALAR", 2, &[1.0, 0.0])];
    write_gltf(&path, &parts, json!({
        "scene": 0, "scenes": [{ "nodes": [0, 1] }],
        "nodes": [{ "mesh": 0 }, { "mesh": 1 }],
        "meshes": [{ "primitives": [prim.clone()] }, { "primitives": [prim] }],
        "animations": [{ "samplers": [{ "input": 2, "output": 3 }, { "input": 2, "output": 4 }],
            "channels": [{ "sampler": 0, "target": { "node": 0, "path": "weights" } }, { "sampler": 1, "target": { "node": 1, "path": "weights" } }] }],
    }));
    let m = load_model(&path).unwrap();
    let names: Vec<&str> = m.primitives.iter().map(|p| p.morph_targets[0].name.as_str()).collect();
    assert_ne!(names[0], names[1]);
    assert_eq!(m.clips[0].morph_tracks[names[0]], [(0.0, 0.0), (1.0, 1.0)]);
    assert_eq!(m.clips[0].morph_tracks[names[1]], [(0.0, 1.0), (1.0, 0.0)]);
}

#[test]
fn p2_6_lip_sync_leaves_the_cheeks_and_a_jaw_already_open_alone() {
    let skel = skeleton(&[("root", None, 0.0, 0.0, 0.0), ("head", Some(0), 0.0, 1.6, 0.0), ("jaw", Some(1), 0.0, -0.05, 0.05)]);
    let samples = (0..16000).map(|i| (i as f32 / 16000.0 * 220.0 * std::f32::consts::TAU).sin() * 0.8).collect();
    let audio = AudioTrack { name: "a".into(), path: String::new(), sample_rate: 16000, samples, offset_sec: 0.0 };
    let morphs = ["browDownLeft", "cheekPuff", "jawOpen"].map(String::from);
    let mut stack = LayerStack::from_base(Clip::new_empty("Talk", 1.0, 60.0));
    apply_auto_lipsync(&audio, &skel, &morphs, &mut stack, 1e-3);
    assert_eq!(stack.morph_tracks.keys().collect::<Vec<_>>(), ["jawOpen"]);
    assert!(stack.base.tracks.is_empty());
}

#[test]
fn p2_7_scaling_keys_in_time_keeps_their_easing() {
    let skel = humanoid();
    let eased = || {
        let mut clip = Clip::new_empty("c", 1.0, 60.0);
        for t in [0.0, 0.5, 1.0] {
            clip.set_bone_key(1, t, skel.bones[1].rest_local, 1e-4);
        }
        clip.tracks[0].set_key_ease(0.5, Some(EasePreset::EaseIn), 1e-3);
        clip
    };
    let at = |clip: &Clip| clip.tracks[0].key_tangents.iter().map(|k| k.0).collect::<Vec<_>>();
    let mut clip = eased();
    clip.batch_scale_keys(&[(1, 0.5)], 0.0, 1.5, None, 1e-3);
    assert_eq!(at(&clip), [0.75]);
    let mut clip = eased();
    retime_clip_segments(&mut clip, &[RetimeSegment { start: 0.0, end: 1.0, speed: 2.0 }]);
    assert_eq!(at(&clip), [0.25]);
}

#[test]
fn p2_8_a_character_called_troll_has_no_roll_bones() {
    let skel = skeleton(&[
        ("Troll_root", None, 0.0, 0.0, 0.0),
        ("Troll_pelvis", Some(0), 0.0, 1.0, 0.0),
        ("Troll_thigh_l", Some(1), 0.1, -0.05, 0.0),
        ("Troll_calf_l", Some(2), 0.0, -0.45, 0.0),
        ("Troll_foot_l", Some(3), 0.0, -0.42, 0.0),
    ]);
    assert!(detect_twist_bindings(&skel).is_empty());
    assert_eq!(detect_twist_bindings(&humanoid()).len(), 1);
}

#[test]
fn p2_11_two_clips_of_one_name_get_a_file_each() {
    let skel = humanoid();
    let clips = [0.5, 2.0].map(|z| pelvis_move(&skel, "Attack", 1.0, 60.0, Vec3::new(0.0, 1.0, z)));
    let cfg = BatchExportConfig { format: BatchExportFormat::Glb, template: "{clip}".into(), anim_only: true };
    let files = batch_export_clips(&scratch("p2_11"), &face_model(skel.clone()), &clips, &cfg).unwrap();
    assert!(files[0] != files[1] && files.iter().all(|f| f.is_file()), "{files:?}");
}

#[test]
fn p2_12_joining_a_preset_keeps_what_belongs_to_the_clip() {
    // Presets live under this folder; the user's own are not to be touched.
    std::env::set_var("APPDATA", scratch("p2_12"));
    let skel = humanoid();
    let mut s = stand(&skel);
    let id = s.execute_rpc("save_anim_preset", &json!({ "name": "Next" })).unwrap()["id"].clone();
    s.stacks[0].base.interpolation = Interpolation::Step;
    s.stacks[0].auto_fix.enabled = true;
    for (name, time) in [("Kept", 0.3), ("CutAway", 0.9)] {
        s.execute_rpc("add_marker", &json!({ "name": name, "time": time })).unwrap();
    }
    s.execute_rpc("apply_anim_preset", &json!({ "id": id, "stitch_at_time": 0.6 })).unwrap();
    let st = &s.stacks[0];
    assert_eq!(st.markers.iter().map(|m| m.name.as_str()).collect::<Vec<_>>(), ["Kept"]);
    assert!(st.auto_fix.enabled && st.base.interpolation == Interpolation::Step);
}

#[test]
fn p2_13_genre_score_of_a_model_without_bones_is_an_answer() {
    let mut s = session(face_model(Skeleton::default()), Clip::new_empty("e", 1.0, 60.0));
    let _ = s.execute_rpc("score_genre", &json!({}));
}

#[test]
fn p2_16_a_default_stop_is_a_tenth_of_a_second_at_any_rate() {
    let skel = humanoid();
    for fps in [30.0, 60.0] {
        let mut s = session(face_model(skel.clone()), rest_clip(&skel, "Atk", 1.0, fps));
        s.execute_rpc("apply_hitstop", &json!({ "time": 0.5 })).unwrap();
        assert!(close(s.stacks[0].duration(), 1.1, 1e-6), "{fps} fps: {}", s.stacks[0].duration());
    }
}

#[test]
fn p2_18_two_korean_bones_get_two_names_in_usd() {
    let skel = skeleton(&[("root", None, 0.0, 0.0, 0.0), ("머리", Some(0), 0.0, 1.6, 0.0), ("가슴", Some(0), 0.0, 1.3, 0.0)]);
    let path = scratch("p2_18").join("k.usda");
    export_usda(&path, &face_model(skel.clone()), &LayerStack::from_base(rest_clip(&skel, "c", 0.1, 60.0)), true).unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    let line = text.lines().find(|l| l.contains("uniform token[] joints")).unwrap();
    let mut names: Vec<&str> = line.split('"').skip(1).step_by(2).collect();
    names.sort_unstable();
    names.dedup();
    assert_eq!(names.len(), 3, "{line}");
}

#[test]
fn p2_19_a_one_frame_clip_stays_one_frame_long() {
    let skel = humanoid();
    let mut s = stand(&skel);
    s.execute_rpc("new_clip", &json!({ "name": "Pose", "duration": 0.0167, "fps": 60 })).unwrap();
    assert!(close(s.stacks[1].duration(), 1.0 / 60.0, 1e-3));
    s.execute_rpc("add_layer", &json!({ "name": "fix", "mode": "override" })).unwrap();
    assert!(close(s.stacks[1].duration(), 1.0 / 60.0, 1e-3));
}
