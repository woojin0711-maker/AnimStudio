use anim_core::{AnimSession, Bone, Clip, LayerStack, Model, Skeleton, Transform};
use glam::{Mat4, Quat, Vec3};
use serde_json::{json, Value};

fn scene() -> AnimSession {
    let mut bones = vec![];
    let mut add = |name: &str, parent, t: Vec3| {
        let i = bones.len();
        bones.push(Bone {
            name: name.into(),
            parent,
            rest_local: Transform::new(t, Quat::IDENTITY, Vec3::ONE),
            inverse_bind: Mat4::IDENTITY,
        });
        i
    };
    let root = add("root", None, Vec3::ZERO);
    let hips = add("pelvis", Some(root), Vec3::Y * 0.95);
    let mut chest = hips;
    for i in 1..=5 {
        chest = add(&format!("spine_0{i}"), Some(chest), Vec3::Y * 0.1)
    }
    let neck = add("neck_01", Some(chest), Vec3::Y * 0.12);
    add("head", Some(neck), Vec3::Y * 0.12);
    for (side, x) in [("r", -1.), ("l", 1.)] {
        let c = add(
            &format!("clavicle_{side}"),
            Some(chest),
            Vec3::new(x * 0.05, 0.07, 0.),
        );
        let u = add(&format!("upperarm_{side}"), Some(c), Vec3::X * x * 0.14);
        let e = add(&format!("lowerarm_{side}"), Some(u), Vec3::NEG_Y * 0.31);
        add(&format!("hand_{side}"), Some(e), Vec3::NEG_Y * 0.29);
        let hip = add(&format!("thigh_{side}"), Some(hips), Vec3::X * x * 0.1);
        let knee = add(
            &format!("calf_{side}"),
            Some(hip),
            Vec3::new(0., -0.45, 0.04),
        );
        let foot = add(
            &format!("foot_{side}"),
            Some(knee),
            Vec3::new(0., -0.45, -0.04),
        );
        add(&format!("ball_{side}"), Some(foot), Vec3::Z * 0.14);
    }
    let mut s = AnimSession {
        model: Some(Model {
            name: "fixture".into(),
            skeleton: Skeleton { fbx_frames: false, bones },
            primitives: vec![],
            materials: vec![],
            clips: vec![],
            bounds_min: Vec3::ZERO,
            bounds_max: Vec3::ONE,
        }),
        stacks: vec![LayerStack::from_base(Clip::new_empty("take", 1., 60.))],
        active_stack: Some(0),
        ..Default::default()
    };
    s.sync_working_pose();
    s
}
fn rpc(s: &mut AnimSession, name: &str, v: Value) -> Value {
    s.execute_rpc(name, &v)
        .unwrap_or_else(|e| panic!("{name}: {e}"))
}
fn idx(s: &AnimSession, b: &str) -> usize {
    s.model
        .as_ref()
        .unwrap()
        .skeleton
        .find_bone_by_name(b)
        .unwrap()
}
fn key(s: &mut AnimSession, b: &str, t: f64, q: Quat) {
    let i = idx(s, b);
    let mut tf = s.model.as_ref().unwrap().skeleton.bones[i].rest_local;
    tf.rotation = q;
    s.stacks[0].base.set_bone_key(i, t, tf, 1e-6);
    s.sync_working_pose()
}
fn world(s: &AnimSession, b: &str, t: f64) -> Mat4 {
    let sk = &s.model.as_ref().unwrap().skeleton;
    let p = s.current_stack().unwrap().evaluate(sk, t);
    sk.compute_world_matrices(&p)[idx(s, b)]
}
fn staff(s: &mut AnimSession) {
    rpc(
        s,
        "attach_prop",
        json!({"bone":"hand_r","builtin":"staff","offset_rotation_deg":[0,0,-90]}),
    );
}
fn number(v: &Value) -> f64 {
    v.as_f64().unwrap()
}
fn rot(m: Mat4) -> Quat {
    m.to_scale_rotation_translation().1
}
fn high(s: &mut AnimSession) {
    key(
        s,
        "upperarm_r",
        0.,
        Quat::from_rotation_x(-140f32.to_radians()),
    );
    key(s, "hand_r", 0., Quat::from_rotation_y(150f32.to_radians()));
}
#[test]
fn raised_arm_tracks_clavicle_and_target() {
    let mut s = scene();
    high(&mut s);
    let target = world(&s, "hand_r", 0.).w_axis.truncate();
    let out = rpc(
        &mut s,
        "solve_ik",
        json!({"end_bone":"hand_r","target_world":target.to_array(),"auto_clavicle":true}),
    );
    assert!(
        (20.0..=32.01).contains(&number(&out["clavicle_applied_deg"])),
        "{out}"
    );
    println!("raised: {out}");
    assert!(number(&out["miss_distance"]) < 0.001, "{out}");
}
#[test]
fn relief_preserves_weapon_direction() {
    let mut s = scene();
    staff(&mut s);
    let args = json!({"end_bone":"hand_r","target_world":[-0.19,0.92,0.0],"aim_prop_dir":[-0.866,0.,0.5]});
    let limited = rpc(&mut s, "solve_ik", args.clone());
    assert!(number(&limited["wrist_roll_deg"]).abs() <= 95.01, "{limited}");
    rpc(&mut s, "undo", json!({}));
    let mut unrestricted = args.clone();
    unrestricted["apply_limits"] = json!(false);
    let raw = rpc(&mut s, "solve_ik", unrestricted);
    rpc(&mut s, "undo", json!({}));
    let mut opt = args;
    opt["wrist_relief"] = json!(true);
    let fixed = rpc(&mut s, "solve_ik", opt);
    assert!(
        number(&raw["wrist_roll_deg"]).abs() > 145.
            && number(&raw["wrist_roll_deg"]).abs() - number(&fixed["wrist_roll_deg"]).abs() > 90.
            && number(&fixed["wrist_roll_deg"]).abs() <= 55.,
        "{raw} {fixed}"
    );
    println!("aim: {raw} -> {fixed}");
    let curve = rpc(
        &mut s,
        "sample_bone_curve",
        json!({"bone":"hand_r","end_time":0.}),
    );
    let v =
        |k: &str| Vec3::from_array(serde_json::from_value(curve["prop"][k][0].clone()).unwrap());
    assert!(
        (v("tip") - v("butt"))
            .normalize()
            .dot(Vec3::new(-0.866, 0., 0.5))
            > 0.999
    );
}
#[test]
fn golden_pose_is_one_edit() {
    let mut s = scene();
    staff(&mut s);
    let original = s.stacks.clone();
    let out = rpc(
        &mut s,
        "pose_upper_body",
        json!({"from":"rest","time":0.5,"spine":{"turn_deg":30,"lean_deg":10},"head":{"stabilize":1},"right_arm":{"shoulder_offset":[-0.10,0.08,0.35],"aim_prop_dir":[1,0,0]},"two_hand_grip":{"along_m":0.2}}),
    );
    assert!(number(&out["two_hand_miss_m"]) < 0.01, "{out}");
    assert!(number(&out["right_arm"]["clavicle_deg"]) > 3., "{out}");
    let read = rpc(&mut s, "analyze_upper_body", json!({"time":0.5}));
    let pose = &read["pose_summary"];
    assert!(number(&pose["head_gaze_deviation_deg"]) < 0.1, "{pose}");
    let spine = &pose["spine"]["bones"];
    assert!(number(&spine[0]["turn_deg"]) < number(&spine[4]["turn_deg"]));
    assert!((number(&pose["spine"]["turn_deg"]) - 30.).abs() < 0.1);
    rpc(&mut s, "undo", json!({}));
    assert_eq!(s.stacks, original);
}
#[test]
fn clean_and_defective_clips_are_distinguished() {
    let mut s = scene();
    for b in ["lowerarm_l", "lowerarm_r"] {
        key(&mut s, b, 0., Quat::from_rotation_x(-0.45))
    }
    let before = s.stacks.clone();
    let healthy = rpc(&mut s, "analyze_upper_body", json!({}));
    assert_eq!(healthy["issues"], json!([]));
    assert_eq!(healthy["upper_body_score"], 100);
    assert_eq!(before, s.stacks);
    staff(&mut s);
    key(&mut s, "lowerarm_r", 0., Quat::IDENTITY);
    key(
        &mut s,
        "upperarm_r",
        0.,
        Quat::from_rotation_x(-130f32.to_radians()),
    );
    key(
        &mut s,
        "hand_r",
        0.,
        Quat::from_rotation_y(150f32.to_radians()),
    );
    for i in 1..=5 {
        key(
            &mut s,
            &format!("spine_0{i}"),
            0.,
            Quat::from_rotation_y(0.12),
        )
    }
    let read = rpc(
        &mut s,
        "analyze_upper_body",
        json!({"time":0.0,"two_handed":true}),
    );
    for kind in [
        "clavicle_frozen",
        "wrist_twist_overload",
        "spine_uniform_robot",
        "elbow_hyper_lock",
        "two_hand_drift",
    ] {
        assert!(
            read["issues"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v["kind"] == kind),
            "{kind}: {read}"
        )
    }
}
#[test]
fn polish_scores_use_the_same_finite_blended_rest_skin_as_analysis() {
    let mut s = scene();
    let mut model = s.model.take().unwrap();
    let sk = &mut model.skeleton;
    for side in ["l", "r"] {
        let i = sk.find_bone_by_name(&format!("clavicle_{side}")).unwrap();
        sk.bones[i].rest_local.translation.y = 0.24;
    }
    let spine = sk.find_bone_by_name("spine_02").unwrap();
    let pelvis = sk.find_bone_by_name("pelvis").unwrap();
    let rest = sk.compute_world_matrices(&sk.rest_pose());
    // Raw vertices are outside the torso. In rest space they blend to x=0.11.
    for (j, x) in [(spine, 0.05), (pelvis, 0.17)] {
        sk.bones[j].inverse_bind =
            rest[j].inverse() * Mat4::from_translation(Vec3::new(x - 0.5, 1.2, 0.));
    }
    let vertex = |x| anim_core::SkinnedVertex {
        position: [x, 0., 0.], normal: [0., 1., 0.], uv: [0.; 2],
        joints: [spine as u32, pelvis as u32, 0, 0], weights: [0.5, 0.5, 0., 0.],
    };
    let mut vertices = vec![vertex(0.5); 8];
    vertices.extend([vertex(f32::NAN), vertex(f32::INFINITY)]);
    model.primitives.push(anim_core::MeshPrimitive {
        name: "torso".into(), vertices, indices: vec![], material_index: None, morph_targets: vec![],
    });
    s.model = Some(model);
    key(&mut s, "upperarm_r", 0., Quat::from_rotation_z(0.15));
    let before = rpc(&mut s, "analyze_upper_body", json!({}));
    let hand = world(&s, "hand_r", 0.).w_axis.x.abs();
    let measured = number(&before["pose_summary"]["right_arm"]["hand_clearance_cm"]);
    assert!((measured - (hand as f64 - 0.11) * 100.).abs() < 0.001, "{before}");
    let bare = anim_core::upper_body::analyze_upper_body(
        &s.model.as_ref().unwrap().skeleton, &s.stacks[0], None, &json!({}),
    ).unwrap();
    assert_ne!(before["upper_body_score"], bare["upper_body_score"]);
    let result = rpc(&mut s, "polish_upper_body", json!({}));
    let after = rpc(&mut s, "analyze_upper_body", json!({}));
    assert_eq!(result["before_score"], before["upper_body_score"]);
    assert_eq!(result["after_score"], after["upper_body_score"]);
}

#[test]
fn polish_preserves_grip_and_replaces_layer() {
    let mut s = scene();
    staff(&mut s);
    high(&mut s);
    let original = s.stacks.clone();
    let hand = world(&s, "hand_r", 0.5);
    let opt = json!({});
    let out = rpc(&mut s, "polish_upper_body", opt.clone());
    assert!(
        number(&out["after_score"]) > number(&out["before_score"]),
        "{out}"
    );
    let m = rpc(&mut s, "analyze_upper_body", json!({"time":0.5}));
    let right = &m["pose_summary"]["right_arm"];
    assert!(
        number(&right["clavicle_deg"]) > 20. && number(&right["forearm_roll_deg"]).abs() < 55.01,
        "{m}"
    );
    let got = world(&s, "hand_r", 0.5);
    assert!(
        rot(hand).angle_between(rot(got)) < 0.001 && hand.w_axis.distance(got.w_axis) < 0.001,
        "{out}"
    );
    println!("polish: {out}, right: {right}");
    let once = s.stacks.clone();
    rpc(&mut s, "polish_upper_body", opt);
    assert_eq!(s.stacks[0].layers.len(), 1);
    assert_eq!(s.stacks, once);
    rpc(&mut s, "undo", json!({}));
    // An identical replacement is a no-op, so undo restores the original.
    assert_eq!(s.stacks, original);
}
fn ready(s: &mut AnimSession) {
    staff(s);
    key(s, "upperarm_r", 0., Quat::from_rotation_x(-0.65));
    key(s, "lowerarm_r", 0., Quat::from_rotation_x(-1.25));
}
#[test]
fn support_hand_follows_rotation_and_position() {
    let mut s = scene();
    ready(&mut s);
    key(&mut s, "hand_r", 0., Quat::IDENTITY);
    key(&mut s, "hand_r", 1., Quat::from_rotation_x(0.6));
    let original = s.stacks.clone();
    let relative = rot(world(&s, "hand_r", 0.)).inverse() * rot(world(&s, "hand_l", 0.));
    let limited = rpc(&mut s, "hold_with_both_hands", json!({"align_rotation":true,"sparse_keys":true}));
    assert!(limited["clamped"].as_array().unwrap().contains(&json!("hand_l")), "{limited}");
    let report = rpc(&mut s, "check_body_limits", json!({}));
    assert!(
        !report["findings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["joint"] == "왼 손목" && v["kind"] == "range"),
        "{report}"
    );
    rpc(&mut s, "undo", json!({}));
    assert_eq!(s.stacks, original);
    let out = rpc(
        &mut s,
        "hold_with_both_hands",
        json!({"align_rotation":true,"sparse_keys":true,"apply_limits":false}),
    );
    assert!(
        number(&out["max_miss_m"]) < 0.01 && number(&out["keyed_frames"]) < 61.,
        "{out}"
    );
    println!("support: {out}");
    let got = rot(world(&s, "hand_r", 1.)).inverse() * rot(world(&s, "hand_l", 1.));
    assert!(relative.angle_between(got) < 0.002);
    assert!(rot(world(&s, "clavicle_l", 0.)).angle_between(Quat::IDENTITY) > 0.01);
    let read = rpc(&mut s, "analyze_upper_body", json!({"time":0.5}));
    assert_eq!(read["two_handed"], true);
    assert!(number(&read["pose_summary"]["offhand_shaft_cm"]) < 0.1);
    rpc(&mut s, "undo", json!({}));
    assert_eq!(s.stacks, original);
}
#[test]
fn compose_and_walk_grip() {
    for tool in ["compose_motion", "make_gait"] {
        let mut s = scene();
        ready(&mut s);
        let out = rpc(
            &mut s,
            tool,
            if tool == "compose_motion" {
                json!({"plan":{"duration":1,"two_handed":true}})
            } else {
                json!({"plan":{"two_handed":true,"arm_swing_deg":5,"speed":0.5}})
            },
        );
        let report = &out["report"]["two_handed"];
        println!("{tool}: {report}");
        assert!(number(&report["keyed_frames"]) > 10., "{out}");
        assert!(number(&report["max_miss_m"]) < 0.01, "{report}");
    }
}
#[test]
fn unsupported_chain_is_transactional() {
    let mut s = scene();
    s.model.as_mut().unwrap().skeleton.bones.truncate(4);
    s.sync_working_pose();
    let before = s.stacks.clone();
    for tool in ["pose_upper_body", "analyze_upper_body", "polish_upper_body"] {
        assert!(s.execute_rpc(tool, &json!({})).is_err());
    }
    assert_eq!(s.stacks, before);
}

#[test]
fn angle_mode_tracks_shoulder_and_explicit_extension() {
    let mut s = scene();
    for bend in [0., 35.] {
        let out = rpc(
            &mut s,
            "pose_upper_body",
            json!({"from":"rest","right_arm":{"angles":{"forward_deg":80,"elbow_bend_deg":bend}}}),
        );
        let arm = &out["right_arm"];
        assert!((number(&arm["elbow_bend_deg"]) - bend).abs() < 0.1, "{out}");
        assert!(number(&arm["miss_m"]) < 0.001, "{out}");
        assert!(
            (number(&arm["shoulder_elevation_deg"]) - 80.).abs() < 0.1,
            "{out}"
        );
    }
}
#[test]
fn range_redistribution_keeps_chest_and_outer_frames() {
    let mut s = scene();
    for i in 1..=5 {
        key(
            &mut s,
            &format!("spine_0{i}"),
            0.,
            Quat::from_rotation_y(0.12),
        )
    }
    let original = s.stacks[0].clone();
    let chest = rot(world(&s, "spine_05", 0.5));
    let out = rpc(
        &mut s,
        "polish_upper_body",
        json!({"spine_distribution":true,"start_time":0.2,"end_time":0.8}),
    );
    assert_eq!(out["keyed_frames"], 37);
    let sk = &s.model.as_ref().unwrap().skeleton;
    for t in [0., 0.1, 0.9, 1.] {
        assert_eq!(original.evaluate(sk, t), s.stacks[0].evaluate(sk, t))
    }
    assert!(chest.angle_between(rot(world(&s, "spine_05", 0.5))) < 0.001);
    assert_eq!(original.base, s.stacks[0].base);
}
#[test]
fn diagnostics_find_inversion_twist_and_intrusion() {
    let mut s = scene();
    key(&mut s, "clavicle_r", 0., Quat::from_rotation_z(0.5));
    key(&mut s, "upperarm_r", 0., Quat::from_rotation_y(2.4));
    key(&mut s, "upperarm_l", 0., Quat::IDENTITY);
    key(&mut s, "upperarm_l", 1., Quat::from_rotation_z(-0.45));
    let out = rpc(
        &mut s,
        "analyze_upper_body",
        json!({"time":1.0,"two_handed":false}),
    );
    for kind in [
        "clavicle_inverted",
        "shoulder_internal_twist",
        "arm_torso_clip",
    ] {
        assert!(
            out["issues"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v["kind"] == kind),
            "{kind}: {out}"
        )
    }
}
#[test]
fn errors_do_not_leave_keys_or_undo_steps() {
    let mut s = scene();
    let old = s.stacks.clone();
    for args in [
        json!({"right_arm":{"target_world":[0,0,1],"angles":{}}}),
        json!({"head":{"look_dir":[0,0,0]}}),
        json!({"spine":{"lean_deg":1e300}}),
        json!({"two_hand_grip":{"enabled":true}}),
    ] {
        assert!(s.execute_rpc("pose_upper_body", &args).is_err());
    }
    assert_eq!(old, s.stacks);
    assert!(!s.history.can_undo());
}

fn issue<'a>(out: &'a Value, kind: &str, part: &str) -> Option<&'a Value> {
    out["issues"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["kind"] == kind && i["part"] == part)
}

#[test]
fn raised_arm_twist_and_dropped_clavicle_block() {
    for (bone, rot, kind) in [
        ("upperarm_r", Quat::from_rotation_z(153f32.to_radians()) * Quat::from_rotation_y(-165.7f32.to_radians()), "shoulder_internal_twist"),
        ("clavicle_r", Quat::from_rotation_z(51.8f32.to_radians()), "clavicle_inverted"),
    ] {
        let mut s = scene();
        key(&mut s,bone,0.,rot);
        let diag = rpc(&mut s,"analyze_upper_body",json!({}));
        assert_eq!(issue(&diag,kind,"right_arm").unwrap()["severity"],"P1");
    }
}

#[test]
fn embedded_hand_with_clear_forearm_is_blocked() {
    let mut s=scene();
    key(&mut s, "lowerarm_r", 0., Quat::from_rotation_z(142f32.to_radians()));
    let diag=rpc(&mut s,"analyze_upper_body",json!({}));
    assert_eq!(issue(&diag,"arm_torso_clip","right_arm").map(|v| v["severity"].as_str()),Some(Some("P0")), "{diag}");
}

#[test]
fn combat_grip_is_advisory_and_real_arm_roll_still_blocks() {
    for (roll, severity) in [(90f32, "P2"), (155., "P1"), (170., "P1")] {
        let mut s = scene();
        key(&mut s, "hand_r", 0., Quat::from_rotation_y(-roll.to_radians()));
        let before = s.stacks.clone();
        let diag = rpc(&mut s, "analyze_upper_body", json!({}));
        let hit = issue(&diag, "wrist_twist_overload", "right_arm").unwrap();
        assert_eq!(hit["severity"], severity, "{hit}");
        assert_eq!(s.stacks, before);
    }
}

#[test]
fn anatomical_roll_includes_elbow_and_counts_only_one_worst_frame() {
    let mut s = scene();
    key(
        &mut s,
        "lowerarm_r",
        0.,
        Quat::from_rotation_y(-90f32.to_radians()),
    );
    key(
        &mut s,
        "hand_r",
        0.,
        Quat::from_rotation_y(-50f32.to_radians()),
    );
    key(
        &mut s,
        "hand_r",
        1.,
        Quat::from_rotation_y(-65f32.to_radians()),
    );
    let out = rpc(&mut s, "analyze_upper_body", json!({}));
    let hit = issue(&out, "wrist_twist_overload", "right_arm").unwrap();
    assert_eq!(hit["affected_frames"], 61);
    assert_eq!(hit["frame"], 60);
    assert_eq!(hit["time_range"], json!([0., 1.]));
    assert_eq!(out["issues"].as_array().unwrap().len(), 1);
    let body = rpc(&mut s, "check_body_limits", json!({"show_rig":true}));
    let check = number(&body["peaks"]["오른 손목"]["twist"][1]);
    assert!((check - 155.).abs() < 0.1, "{body}");
    let read = rpc(&mut s, "analyze_upper_body", json!({"time":1.}));
    let right = &read["pose_summary"]["right_arm"];
    assert!(
        (number(&right["forearm_roll_deg"]) + check).abs() < 0.01,
        "{right}"
    );
    assert!((number(&right["wrist_roll_deg"]).abs() - 65.).abs() < 0.01);
    println!("anatomical={check} hit={hit}");
}

#[test]
fn relief_never_twists_the_elbow_or_introduces_a_roll_step() {
    let mut s = scene();
    key(&mut s, "lowerarm_r", 0., Quat::from_rotation_x(-0.5));
    key(
        &mut s,
        "hand_r",
        0.,
        Quat::from_rotation_y(-125f32.to_radians()),
    );
    key(
        &mut s,
        "hand_r",
        1.,
        Quat::from_rotation_y(-115f32.to_radians()),
    );
    let before = s.stacks[0].clone();
    let out = rpc(
        &mut s,
        "polish_upper_body",
        json!({"clavicle_rhythm":false,"soften_elbow_lock":false,"auto_twist":false}),
    );
    let sk = &s.model.as_ref().unwrap().skeleton;
    let e = idx(&s, "lowerarm_r");
    for i in 0..=60 {
        let t = i as f64 / 60.;
        let old = before.evaluate(sk, t);
        let new = s.stacks[0].evaluate(sk, t);
        assert_eq!(old[e], new[e]);
        let original = sk.compute_world_matrices(&old)[idx(&s, "hand_r")];
        let got = world(&s, "hand_r", t);
        assert!(original.w_axis.distance(got.w_axis) < 0.001);
        assert!(rot(original).angle_between(rot(got)) < 0.002);
    }
    let dynamics = rpc(&mut s, "analyze_dynamics", json!({}));
    assert!(
        !dynamics["wrist_roll_warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w["kind"] == "fast_roll_step"),
        "{dynamics}"
    );
    let read = rpc(&mut s, "analyze_upper_body", json!({"time":0.5}));
    let r = &read["pose_summary"]["right_arm"];
    assert!(
        number(&r["shoulder_twist_deg"]) < 0.1 && number(&r["elbow_lateral_deg"]) < 0.1,
        "{r}"
    );
    assert!(number(&r["forearm_roll_deg"]).abs() < 118., "{out} {r}");
}

fn relative_grip(s: &AnimSession, t: f64) -> Mat4 {
    world(s, "hand_r", t).inverse() * world(s, "hand_l", t)
}

#[test]
fn preserve_subrange_grip_even_when_projection_is_short() {
    for tool in ["hold_with_both_hands", "polish_upper_body"] {
        let mut s = scene();
        ready(&mut s);
        rpc(
            &mut s,
            "hold_with_both_hands",
            json!({"along_m":0.04,"offset":[0,0.028,0],"apply_limits":false}),
        );
        key(&mut s, "hand_l", 0., Quat::from_rotation_z(0.7));
        key(&mut s, "upperarm_l", 0., Quat::IDENTITY);
        key(&mut s, "hand_r", 0.25, Quat::IDENTITY);
        key(&mut s, "hand_r", 0.75, Quat::from_rotation_y(0.15));
        let wanted = relative_grip(&s, 0.25);
        assert!(
            (wanted.w_axis.x - 0.04).abs() < 0.001 && (wanted.w_axis.y - 0.028).abs() < 0.001,
            "{wanted}"
        );
        let out = rpc(
            &mut s,
            tool,
            json!({"start_time":0.25,"end_time":0.75,"blend_sec":0,"keep_two_hand_grip":true,"clavicle_rhythm":false,"wrist_relief":false,"soften_elbow_lock":false,"apply_limits":false}),
        );
        for i in 15..=45 {
            let got = relative_grip(&s, i as f64 / 60.);
            assert!(
                wanted.w_axis.distance(got.w_axis) < 0.001
                    && rot(wanted).angle_between(rot(got)) < 0.002,
                "{tool} {i}: {wanted} {got} {out}"
            );
        }
        let diag = rpc(
            &mut s,
            "analyze_upper_body",
            json!({"start_time":0.25,"end_time":0.75,"two_handed":true}),
        );
        assert!(
            issue(&diag, "two_hand_drift", "two_hand_grip").is_none(),
            "{diag}"
        );
        println!("{tool} section grip={:?}", wanted.w_axis);
    }
}

#[test]
fn ordinary_walk_has_no_torso_clip_and_replacement_undo_is_exact() {
    let mut s = scene();
    rpc(
        &mut s,
        "make_gait",
        json!({"base_clip":0,"plan":{"name":"walk","speed":0.6}}),
    );
    let read = rpc(&mut s, "analyze_upper_body", json!({}));
    for side in ["left_arm", "right_arm"] {
        assert!(issue(&read, "arm_torso_clip", side).is_none(), "{read}");
    }
    let old = s.stacks.clone();
    rpc(&mut s, "select_clip", json!({"index":0}));
    let replaced = rpc(
        &mut s,
        "make_gait",
        json!({"base_clip":0,"plan":{"name":"walk","speed":0.9}}),
    );
    assert_eq!(replaced["clip_index"], 1);
    let new = s.stacks.clone();
    assert_ne!(old, new);
    rpc(&mut s, "undo", json!({}));
    assert_eq!(s.stacks, old);
    rpc(&mut s, "redo", json!({}));
    assert_eq!(s.stacks, new);
}

#[test]
fn disabled_polish_preserves_existing_layer_and_history() {
    let mut s = scene();
    high(&mut s);
    let old = s.stacks.clone();
    rpc(&mut s, "polish_upper_body", json!({}));
    let fixed = s.stacks.clone();
    assert_eq!(fixed[0].layers.len(), 1);
    let none = rpc(
        &mut s,
        "polish_upper_body",
        json!({"clavicle_rhythm":false,"soften_elbow_lock":false,"wrist_relief":false,"auto_twist":false}),
    );
    assert_eq!(none["keyed_frames"], 0);
    assert_eq!(s.stacks, fixed);
    rpc(&mut s, "undo", json!({}));
    assert_eq!(s.stacks, old);
}

#[test]
fn constrained_tools_report_stopped_bones() {
    for tool in ["polish_upper_body", "solve_ik", "hold_with_both_hands"] {
        let mut s = scene();
        ready(&mut s);
        let bone = if tool == "hold_with_both_hands" {
            "clavicle_l"
        } else {
            "clavicle_r"
        };
        s.joint_limits.insert(
            bone.into(),
            anim_core::JointLimit {
                min_deg: Vec3::ZERO,
                max_deg: Vec3::ZERO,
            },
        );
        let out = rpc(
            &mut s,
            tool,
            json!({"apply_limits":true,"auto_clavicle":true,"end_bone":"hand_r","target_world":[-0.2,1.8,0.3]}),
        );
        assert!(
            out["clamped"].as_array().unwrap().iter().any(|v| v == bone),
            "{tool} {out}"
        );
    }
}

#[test]
fn compose_reports_unreachable_grip() {
    let mut s = scene();
    ready(&mut s);
    let out = rpc(
        &mut s,
        "compose_motion",
        json!({"plan":{"duration":0.5,"two_handed":{"along_m":2.0}}}),
    );
    let report = &out["report"];
    let warning = &report["two_handed"]["warning"];
    assert!(
        warning.is_string() && report["warnings"].as_array().unwrap().contains(warning),
        "{report}"
    );
}

#[test]
fn compose_starts_at_authored_twist_and_retains_the_original_grip() {
    let mut s = scene();
    let elbow = idx(&s, "lowerarm_l");
    s.model.as_mut().unwrap().skeleton.bones.push(Bone {
        name: "lowerarm_twist_01_l".into(),
        parent: Some(elbow),
        rest_local: Transform::new(Vec3::NEG_Y * 0.14, Quat::IDENTITY, Vec3::ONE),
        inverse_bind: Mat4::IDENTITY,
    });
    s.sync_working_pose();
    ready(&mut s);
    rpc(
        &mut s,
        "hold_with_both_hands",
        json!({"along_m":0.16,"offset":[0,0.028,0],"apply_limits":false}),
    );
    let authored = Quat::from_rotation_y(0.4);
    key(&mut s, "lowerarm_twist_01_l", 0., authored);
    let wanted = relative_grip(&s, 0.);
    let info = rpc(
        &mut s,
        "compose_motion",
        json!({"plan":{"duration":1.,"life":0.,"two_handed":true}}),
    );
    let sk = &s.model.as_ref().unwrap().skeleton;
    let pose = s.current_stack().unwrap().evaluate(sk, 0.);
    let angle = authored.angle_between(pose[idx(&s, "lowerarm_twist_01_l")].rotation);
    assert!(angle < 0.001, "twist changed by {angle} radians");
    for t in [0., 0.5, 1.] {
        let got = relative_grip(&s, t);
        assert!(
            wanted.w_axis.distance(got.w_axis) < 0.001,
            "{wanted} {got} {info}"
        );
    }
    let diag = rpc(&mut s, "analyze_upper_body", json!({"two_handed":true}));
    assert!(
        issue(&diag, "two_hand_drift", "two_hand_grip").is_none(),
        "{diag}"
    );
    for side in ["left_arm", "right_arm"] {
        assert!(issue(&diag, "arm_torso_clip", side).is_none(), "{diag}");
    }
}

#[test]
fn rest_palm_offset_matches_anatomy_and_roll_is_not_wrapped_at_180() {
    let mut s = scene();
    let h = idx(&s, "hand_r");
    let sk = &mut s.model.as_mut().unwrap().skeleton;
    sk.bones[h].rest_local.translation = Vec3::NEG_X * 0.29;
    sk.bones.push(Bone {
        name: "thumb_01_r".into(),
        parent: Some(h),
        rest_local: Transform::new(Vec3::Y * 0.04, Quat::IDENTITY, Vec3::ONE),
        inverse_bind: Mat4::IDENTITY,
    });
    s.sync_working_pose();
    key(
        &mut s,
        "hand_r",
        0.,
        Quat::from_rotation_x(-115f32.to_radians()),
    );
    let diag = rpc(&mut s, "analyze_upper_body", json!({"time":0.}));
    let body = rpc(&mut s, "check_body_limits", json!({"show_rig":true}));
    let peak = &body["peaks"]["오른 손목"]["twist"];
    let value = number(&peak[0]) - number(&peak[1]);
    let arm = &diag["pose_summary"]["right_arm"];
    assert!(
        (number(&arm["forearm_roll_deg"]) - value).abs() < 0.01,
        "{arm} {peak}"
    );
    assert!(value.abs() > 180., "{arm} {peak}");
    let relative = &body["peaks"]["오른 손목"]["relative_twist"];
    let delta = number(&relative[0]) - number(&relative[1]);
    assert!((delta.abs() - 115.).abs() < 0.01);
    assert!((number(&arm["relative_roll_deg"]) - delta).abs() < 0.01);
    assert!(issue(&diag, "wrist_twist_overload", "right_arm").is_some());
}

#[test]
fn combined_correction_cannot_create_a_fast_roll_step() {
    let mut s = scene();
    for (t, lift) in [(0., 40f32), (0.5, 140.), (1., 50.)] {
        key(
            &mut s,
            "upperarm_r",
            t,
            Quat::from_rotation_x(-lift.to_radians()),
        );
    }
    key(&mut s, "lowerarm_r", 0., Quat::from_rotation_x(-0.4));
    key(&mut s, "hand_r", 0., Quat::from_rotation_y(0.4));
    let before = rpc(&mut s, "analyze_dynamics", json!({}));
    assert!(before["wrist_roll_warnings"].as_array().unwrap().is_empty());
    let out = rpc(&mut s, "polish_upper_body", json!({}));
    let after = rpc(&mut s, "analyze_dynamics", json!({}));
    assert!(
        after["wrist_roll_warnings"].as_array().unwrap().is_empty(),
        "{out} {after}"
    );
    println!("moving arm: {out}");
}

#[test]
fn fractional_grip_replaces_dense_and_off_grid_free_arm_keys() {
    for sparse in [false, true] {
        let mut s = scene();
        ready(&mut s);
        for i in 0..=60 {
            key(&mut s, "upperarm_l", i as f64 / 60., Quat::IDENTITY);
        }
        key(&mut s, "upperarm_l", 0.454, Quat::from_rotation_y(0.3));
        let out = rpc(
            &mut s,
            "hold_with_both_hands",
            json!({
                "start_time": 0.213, "end_time": 0.813, "along_m": 0.16,
                "align_rotation": false, "apply_limits": false, "sparse_keys": sparse
            }),
        );
        let expected = Vec3::X * 0.16;
        for i in 0..=180 {
            let t = 0.213 + i as f64 / 300.;
            let offset = relative_grip(&s, t).w_axis.truncate();
            assert!(offset.distance(expected) < 0.001, "{t}: {offset} {out}");
        }
    }
}

#[test]
fn composed_contact_has_a_continuous_approach_and_release() {
    let mut s = scene();
    ready(&mut s);
    rpc(
        &mut s,
        "compose_motion",
        json!({"plan":{
            "duration": 1., "fps": 60., "life": 0., "heft": 0.,
            "two_handed": {"start_time": 0.313, "end_time": 0.713, "along_m": 0.16, "align_rotation": false}
        }}),
    );
    for t in [0.313, 0.713] {
        let contact = world(&s, "hand_l", t).w_axis;
        for delta in [-1. / 60., 1. / 60.] {
            let near = world(&s, "hand_l", t + delta).w_axis;
            assert!(near.distance(contact) < 0.05, "{t}: {near} -> {contact}");
        }
    }
}

#[test]
fn grip_clears_near_duplicate_keys_at_clip_precision() {
    for sparse in [false, true] {
        let mut s = scene();
        ready(&mut s);
        key(&mut s, "upperarm_l", 0.5, Quat::IDENTITY);
        key(&mut s, "upperarm_l", 0.50005, Quat::from_rotation_z(1.));
        key(&mut s, "lowerarm_l", 0.50005, Quat::from_rotation_z(1.));
        rpc(
            &mut s,
            "hold_with_both_hands",
            json!({"along_m":0.16,"align_rotation":false,
            "apply_limits":false,"sparse_keys":sparse}),
        );
        for name in ["upperarm_l", "lowerarm_l"] {
            let track = s.stacks[0]
                .base
                .tracks
                .iter()
                .find(|tr| tr.bone_index == idx(&s, name))
                .unwrap();
            assert_eq!(
                track
                    .rotations
                    .iter()
                    .filter(|(t, _)| (*t - 0.5).abs() <= 1e-4)
                    .count(),
                1
            );
        }
        assert!(
            relative_grip(&s, 0.50005)
                .w_axis
                .truncate()
                .distance(Vec3::X * 0.16)
                < 0.001
        );
    }
}

#[test]
fn gait_wraps_partial_grips_through_either_end_of_the_loop() {
    for (a, b) in [(0., 0.4), (0.6, 1.)] {
        let mut s = scene();
        ready(&mut s);
        rpc(
            &mut s,
            "make_gait",
            json!({"plan":{"period":1.,"speed":0.5,"arm_swing_deg":5.,
            "two_handed":{"start_time":a,"end_time":b,"along_m":0.16}}}),
        );
        for bone in ["clavicle_l", "upperarm_l", "lowerarm_l", "hand_l"] {
            let at = |t| world(&s, bone, t);
            assert!(at(0.).abs_diff_eq(at(1.), 1e-5), "{a} {b} {bone}");
        }
        let seam = world(&s, "hand_l", 0.).w_axis;
        for t in [1. / 60., 1. - 1. / 60.] {
            assert!(
                world(&s, "hand_l", t).w_axis.distance(seam) < 0.06,
                "{a} {b} {t}"
            );
        }
    }
}

#[test]
fn composition_checks_contact_and_body_on_the_baked_grip() {
    use anim_core::{
        anatomy::{check_body, sample_stack, BodyLimits},
        compose::{compose, Guard, Solids, Weapon},
    };
    let mut s = scene();
    ready(&mut s);
    let sk = &s.model.as_ref().unwrap().skeleton;
    let start = s.stacks[0].evaluate(sk, 0.);
    let w = Weapon {
        bone: idx(&s, "hand_r"),
        tip: Vec3::X,
        butt: Vec3::ZERO,
        edge: None,
        double_edged: false,
    };
    let mut plan = json!({"duration":1.,"life":0.,"heft":0.,"body_limits":true,
        "two_handed":{"along_m":0.16,"start_time":0.3,"end_time":0.7}});
    let (clip, _) = compose(sk, &start, Some(w), &Solids::default(), &plan).unwrap();
    let at = sk.compute_world_matrices(&anim_core::clip::sample_pose(sk, &clip, 0.5));
    let chest = idx(&s, "spine_05");
    let center = at[chest]
        .inverse()
        .transform_point3(at[idx(&s, "hand_l")].w_axis.truncate());
    let guard = Guard {
        bone: chest,
        local: Mat4::from_translation(center),
        min: Vec3::splat(-0.06),
        max: Vec3::splat(0.06),
    };
    let solids = Solids {
        body: vec![guard],
        held: vec![],
    };
    let (clip, report) = compose(sk, &start, Some(w), &solids, &plan).unwrap();
    let (times, poses) = sample_stack(sk, &LayerStack::from_base(clip), None);
    let findings = check_body(sk, &times, &poses, &BodyLimits::default(), Some(w)).unwrap();
    assert_eq!(
        report.body.unwrap()["out_of_range"],
        findings.counts.get("range").copied().unwrap_or(0)
    );
    let hits = |warnings: &[String]| {
        warnings
            .iter()
            .any(|v| v.contains("왼팔뚝") && v.contains("몸통"))
    };
    assert!(hits(&report.warnings), "{:?}", report.warnings);
    plan["two_handed"] = json!(false);
    let (_, free) = compose(sk, &start, Some(w), &solids, &plan).unwrap();
    assert!(!hits(&free.warnings));
}
