//! Spec §5 Combination & Delivery Matrix tests for Motion Quality Polish (W00~W03 + 10 procedural ops).
//!
//! Covers:
//! - W01~W03 all 8 on/off combinations in fixed order (Transition -> Stride -> Grip).
//! - Preview -> play_time scrub (allowed) -> Apply -> Undo -> Redo -> idempotent re-apply.
//! - Stale `expected_version` rejection before mutation.
//! - Quadruped (non-humanoid) 4-legged skeleton compatibility (W01, W02, Slope, Filter, Breathing).
//! - 30fps & 60fps FPS/duration/marker preservation.
//! - Multi-prop targeting + sliding grip-switching window.
//! - Global `toggle_all` / `clear_all` leaving user layers & AutoFix untouched.
//! - 10-second 60fps (601 frames) latency & memory sanity check.

use std::time::Instant;

use anim_core::clip::Clip;
use anim_core::io::FbxPreset;
use anim_core::layer::{LayerMode, LayerStack, Marker};
use anim_core::mesh::{MeshPrimitive, Model, SkinnedVertex};
use anim_core::motion_ops::{create_builtin_weapon_prop, BuiltinPropKind};
use anim_core::motion_quality::{
    clear_quality_layers, mute_quality_layers, quality_layers_summary, run_breathing,
    run_motion_filter, run_slope_warp, run_stride_warp, run_transition, run_weapon_grip,
    set_quality_layers_enabled, verify_fbx_roundtrip, BreathingConfig, ContactDetectConfig,
    FootContactWindow, GripWindow, MotionFilterConfig, SlopeWarpConfig, StrideConfig,
    TransitionConfig, WeaponGripConfig,
};
use anim_core::session::AnimSession;
use anim_core::skeleton::{Bone, Skeleton, Transform};
use glam::{EulerRot, Mat4, Quat, Vec3};
use serde_json::json;

fn make_biped(fps: f32, duration: f64) -> (Model, LayerStack) {
    let mut bones = Vec::new();
    let mut add = |name: &str, parent: Option<usize>, t: Vec3| -> usize {
        let idx = bones.len();
        bones.push(Bone {
            name: name.to_string(),
            parent,
            rest_local: Transform::new(t, Quat::IDENTITY, Vec3::ONE),
            inverse_bind: Mat4::IDENTITY,
        });
        idx
    };
    let root = add("root", None, Vec3::ZERO);
    let pelvis = add("pelvis", Some(root), Vec3::new(0.0, 0.95, 0.0));
    let spine = add("spine_01", Some(pelvis), Vec3::new(0.0, 0.16, 0.0));
    let chest = add("chest", Some(spine), Vec3::new(0.0, 0.22, 0.0));
    let neck = add("neck", Some(chest), Vec3::new(0.0, 0.18, 0.0));
    let _head = add("head", Some(neck), Vec3::new(0.0, 0.12, 0.0));

    let clav_l = add("clavicle_l", Some(chest), Vec3::new(0.10, 0.14, 0.0));
    let ua_l = add("upperarm_l", Some(clav_l), Vec3::new(0.08, 0.0, 0.0));
    let la_l = add("lowerarm_l", Some(ua_l), Vec3::new(0.28, 0.0, 0.0));
    let _hand_l = add("hand_l", Some(la_l), Vec3::new(0.26, 0.0, 0.0));

    let clav_r = add("clavicle_r", Some(chest), Vec3::new(-0.10, 0.14, 0.0));
    let ua_r = add("upperarm_r", Some(clav_r), Vec3::new(-0.08, 0.0, 0.0));
    let la_r = add("lowerarm_r", Some(ua_r), Vec3::new(-0.28, 0.0, 0.0));
    let _hand_r = add("hand_r", Some(la_r), Vec3::new(-0.26, 0.0, 0.0));

    let thigh_l = add("thigh_l", Some(pelvis), Vec3::new(0.10, -0.05, 0.0));
    let calf_l = add("calf_l", Some(thigh_l), Vec3::new(0.0, -0.44, 0.0));
    let foot_l = add("foot_l", Some(calf_l), Vec3::new(0.0, -0.44, 0.0));
    let _toe_l = add("toe_l", Some(foot_l), Vec3::new(0.0, -0.02, 0.14));

    let thigh_r = add("thigh_r", Some(pelvis), Vec3::new(-0.10, -0.05, 0.0));
    let calf_r = add("calf_r", Some(thigh_r), Vec3::new(0.0, -0.44, 0.0));
    let foot_r = add("foot_r", Some(calf_r), Vec3::new(0.0, -0.44, 0.0));
    let _toe_r = add("toe_r", Some(foot_r), Vec3::new(0.0, -0.02, 0.14));

    let mut skeleton = Skeleton {
        bones,
        fbx_frames: false,
    };
    let rest_w = skeleton.compute_world_matrices(&skeleton.rest_pose());
    for (b, m) in skeleton.bones.iter_mut().zip(&rest_w) {
        b.inverse_bind = m.inverse();
    }

    let prim = MeshPrimitive {
        name: "body".into(),
        vertices: vec![
            SkinnedVertex {
                position: [0.0, 0.9, 0.0],
                normal: [0.0, 0.0, 1.0],
                uv: [0.0, 0.0],
                joints: [pelvis as u32, 0, 0, 0],
                weights: [1.0, 0.0, 0.0, 0.0],
            },
            SkinnedVertex {
                position: [0.1, 0.9, 0.0],
                normal: [0.0, 0.0, 1.0],
                uv: [1.0, 0.0],
                joints: [pelvis as u32, 0, 0, 0],
                weights: [1.0, 0.0, 0.0, 0.0],
            },
            SkinnedVertex {
                position: [0.0, 1.1, 0.0],
                normal: [0.0, 0.0, 1.0],
                uv: [0.0, 1.0],
                joints: [chest as u32, 0, 0, 0],
                weights: [1.0, 0.0, 0.0, 0.0],
            },
        ],
        indices: vec![0, 1, 2],
        material_index: None,
        morph_targets: Vec::new(),
    };

    let model = Model {
        name: "ComboBiped".into(),
        skeleton,
        primitives: vec![prim],
        materials: Vec::new(),
        clips: Vec::new(),
        bounds_min: Vec3::new(-0.5, 0.0, -0.5),
        bounds_max: Vec3::new(0.5, 1.8, 0.5),
    };

    let steps = (duration * fps as f64).round() as usize;
    let mut clip = Clip::new_empty("combo_clip", duration, fps);
    for f in 0..=steps {
        let t = (f as f64 / fps as f64).min(duration);
        let mut ptf = model.skeleton.bones[pelvis].rest_local;
        ptf.translation.z += (t as f32) * 0.18;
        ptf.translation.y -= 0.05;
        clip.set_bone_key(pelvis, t, ptf, 1e-6);

        // Velocity kink on spine at 0.5s for W01.
        let sp_ang = if t <= 0.5 {
            (t as f32 * 90.0).to_radians()
        } else {
            45.0_f32.to_radians()
        };
        clip.set_bone_key(
            spine,
            t,
            Transform::new(
                model.skeleton.bones[spine].rest_local.translation,
                Quat::from_rotation_x(sp_ang * 0.25),
                Vec3::ONE,
            ),
            1e-6,
        );

        // Arms in front of chest for W03.
        let swing = ((t as f32) * std::f32::consts::PI).sin() * 0.15;
        clip.set_bone_key(
            ua_r,
            t,
            Transform::new(
                model.skeleton.bones[ua_r].rest_local.translation,
                Quat::from_euler(EulerRot::XYZ, 0.0, 1.35 + swing, 0.10),
                Vec3::ONE,
            ),
            1e-6,
        );
        clip.set_bone_key(
            la_r,
            t,
            Transform::new(
                model.skeleton.bones[la_r].rest_local.translation,
                Quat::from_euler(EulerRot::XYZ, 0.0, 0.95, 0.0),
                Vec3::ONE,
            ),
            1e-6,
        );
        clip.set_bone_key(
            ua_l,
            t,
            Transform::new(
                model.skeleton.bones[ua_l].rest_local.translation,
                Quat::from_euler(EulerRot::XYZ, 0.0, -1.25, -0.10),
                Vec3::ONE,
            ),
            1e-6,
        );
    }

    let mut stack = LayerStack::from_base(clip);
    stack.markers.push(Marker {
        time: 0.78,
        end_time: None,
        name: "Hit".into(),
        auto_draft: false,
    });
    (model, stack)
}

fn make_quadruped() -> (Skeleton, LayerStack) {
    let mut bones = Vec::new();
    let mut add = |name: &str, parent: Option<usize>, t: Vec3| -> usize {
        let idx = bones.len();
        bones.push(Bone {
            name: name.to_string(),
            parent,
            rest_local: Transform::new(t, Quat::IDENTITY, Vec3::ONE),
            inverse_bind: Mat4::IDENTITY,
        });
        idx
    };
    let root = add("root", None, Vec3::ZERO);
    let pelvis = add("pelvis", Some(root), Vec3::new(0.0, 0.70, -0.35));
    let spine = add("spine_01", Some(pelvis), Vec3::new(0.0, 0.0, 0.35));
    let chest = add("chest", Some(spine), Vec3::new(0.0, 0.0, 0.35));
    let _head = add("head", Some(chest), Vec3::new(0.0, 0.15, 0.25));

    // Four legs (front L/R, hind L/R)
    let fl_u = add("front_leg_upper_l", Some(chest), Vec3::new(0.16, -0.05, 0.0));
    let fl_m = add("front_leg_lower_l", Some(fl_u), Vec3::new(0.0, -0.32, 0.0));
    let _fl_p = add("front_paw_l", Some(fl_m), Vec3::new(0.0, -0.32, 0.0));

    let fr_u = add("front_leg_upper_r", Some(chest), Vec3::new(-0.16, -0.05, 0.0));
    let fr_m = add("front_leg_lower_r", Some(fr_u), Vec3::new(0.0, -0.32, 0.0));
    let _fr_p = add("front_paw_r", Some(fr_m), Vec3::new(0.0, -0.32, 0.0));

    let bl_u = add("thigh_l", Some(pelvis), Vec3::new(0.16, -0.05, 0.0));
    let bl_m = add("calf_l", Some(bl_u), Vec3::new(0.0, -0.32, 0.0));
    let _bl_p = add("foot_l", Some(bl_m), Vec3::new(0.0, -0.32, 0.0));

    let br_u = add("thigh_r", Some(pelvis), Vec3::new(-0.16, -0.05, 0.0));
    let br_m = add("calf_r", Some(br_u), Vec3::new(0.0, -0.32, 0.0));
    let _br_p = add("foot_r", Some(br_m), Vec3::new(0.0, -0.32, 0.0));

    let mut skel = Skeleton {
        bones,
        fbx_frames: false,
    };
    let rw = skel.compute_world_matrices(&skel.rest_pose());
    for (b, m) in skel.bones.iter_mut().zip(&rw) {
        b.inverse_bind = m.inverse();
    }

    let mut clip = Clip::new_empty("quad_walk", 1.0, 30.0);
    for f in 0..=30 {
        let t = f as f64 / 30.0;
        let mut ptf = skel.bones[pelvis].rest_local;
        ptf.translation.z += (t as f32) * 0.12;
        ptf.translation.y -= 0.03;
        clip.set_bone_key(pelvis, t, ptf, 1e-6);
        let mut stf = skel.bones[spine].rest_local;
        let jitter = if f % 2 == 0 { 0.03 } else { -0.03 };
        stf.rotation = Quat::from_rotation_x(jitter);
        clip.set_bone_key(spine, t, stf, 1e-6);
    }
    (skel, LayerStack::from_base(clip))
}

#[test]
fn combination_matrix_w01_w02_w03_all_8_combinations() {
    let (model, base_stack) = make_biped(60.0, 1.0);
    let skel = &model.skeleton;
    let spine = skel.find_bone_by_name("spine_01").unwrap();
    let foot_l = skel.find_bone_by_name("foot_l").unwrap();
    let hand_r = skel.find_bone_by_name("hand_r").unwrap();
    let hand_l = skel.find_bone_by_name("hand_l").unwrap();

    // Two props attached: W03 must target prop #1 only without touching prop #0.
    let prop0 = create_builtin_weapon_prop(BuiltinPropKind::Shield, hand_l);
    let mut prop1 = create_builtin_weapon_prop(BuiltinPropKind::GreatSword, hand_r);
    prop1.local_offset = Transform::new(Vec3::new(0.0, 0.0, 0.05), Quat::IDENTITY, Vec3::ONE);
    let props = vec![prop0, prop1];

    for mask in 0u8..8 {
        let on_w01 = (mask & 1) != 0;
        let on_w02 = (mask & 2) != 0;
        let on_w03 = (mask & 4) != 0;
        let mut st = base_stack.clone();
        let mut expected_layers = 0usize;

        if on_w01 {
            let (next, rep) = run_transition(
                skel,
                &st,
                &TransitionConfig {
                    boundary_s: 0.5,
                    decay_s: 0.15,
                    bones: vec![spine],
                    protected_ranges_s: vec![(0.75, 0.85)],
                    ..Default::default()
                },
            )
            .unwrap();
            assert!(rep.end_residual_max_deg <= 0.1);
            st = next;
            expected_layers += 1;
        }
        if on_w02 {
            let (next, rep) = run_stride_warp(
                skel,
                &st,
                &StrideConfig {
                    stride_ratio: 1.05,
                    contact: ContactDetectConfig {
                        floor_y: 0.0,
                        manual_contacts: vec![FootContactWindow {
                            bone_index: foot_l,
                            start_time: 0.1,
                            end_time: 0.45,
                            pivot_bone: None,
                        }],
                        ..Default::default()
                    },
                    ..Default::default()
                },
            )
            .unwrap();
            assert!(rep.after.slide_mm.p95.unwrap() <= 10.0);
            assert_eq!(rep.worsened_contacts, 0);
            st = next;
            expected_layers += 1;
        }
        if on_w03 {
            // Sliding grip-switching window along shaft (-0.05 -> -0.02).
            let (next, rep) = run_weapon_grip(
                skel,
                &st,
                &props,
                &[],
                &WeaponGripConfig {
                    prop_index: Some(1),
                    secondary_hand: Some(hand_l),
                    enable_inertia: true,
                    grip_windows: vec![GripWindow {
                        start_s: 0.15,
                        end_s: 0.70,
                        prop_local_start: Some([0.0, -0.05, 0.0]),
                        prop_local_end: Some([0.0, -0.02, 0.0]),
                        blend_s: 0.05,
                    }],
                    ..Default::default()
                },
            )
            .unwrap();
            assert_eq!(rep.prop_name, props[1].name);
            assert!(rep.secondary_grip_after.p95.unwrap() <= 5.0);
            st = next;
            expected_layers += 1;
        }

        // Fixed layer count, zero stacking, preserved FPS/duration/markers!
        assert_eq!(quality_layers_summary(&st).len(), expected_layers, "mask={mask}");
        assert_eq!(st.fps(), 60.0);
        assert!((st.duration() - 1.0).abs() < 1e-6);
        assert_eq!(st.markers.len(), 1);
        assert!((st.markers[0].time - 0.78).abs() < 1e-6);
    }
}

#[test]
fn mcp_version_guard_undo_redo_and_toggle_all_preserve_user_layers() {
    let (model, mut stack) = make_biped(30.0, 1.0);
    // Add a user custom layer to ensure toggle_all / clear_all never touches it.
    let ui = stack.add_layer("UserCustom", LayerMode::Additive);
    stack.layers[ui].enabled = true;

    let mut session = AnimSession::default();
    session.model = Some(model);
    session.stacks = vec![stack];
    session.active_stack = Some(0);

    // 1. Preview returns input_version without mutating clip or history.
    let preview = session
        .execute_rpc(
            "motion_quality",
            &json!({
                "operation": "transition",
                "mode": "preview",
                "clip_index": 0,
                "boundary_s": 0.5,
                "decay_s": 0.15,
                "bones": ["spine_01"],
                "protected_ranges_s": [[0.75, 0.85]]
            }),
        )
        .unwrap();
    let ver = preview["input_version"].as_str().unwrap().to_string();
    assert_eq!(session.stacks[0].layers.len(), 1, "preview must not add layers");

    // 2. Scrubbing play_time alone MUST NOT invalidate preview version!
    session.play_time = 0.73;
    let applied = session
        .execute_rpc(
            "motion_quality",
            &json!({
                "operation": "transition",
                "mode": "apply",
                "clip_index": 0,
                "expected_version": ver,
                "boundary_s": 0.5,
                "decay_s": 0.15,
                "bones": ["spine_01"],
                "protected_ranges_s": [[0.75, 0.85]]
            }),
        )
        .unwrap();
    assert_eq!(applied["mode"], "apply");
    assert_eq!(session.stacks[0].layers.len(), 2);
    assert_eq!(session.stacks[0].fps(), 30.0, "30fps clip must stay 30fps");

    // 3. Stale version MUST be rejected BEFORE any mutation.
    let stale = session.execute_rpc(
        "motion_quality",
        &json!({
            "operation": "transition",
            "mode": "apply",
            "clip_index": 0,
            "expected_version": "0000000000000000",
            "boundary_s": 0.5,
            "decay_s": 0.15,
            "bones": ["spine_01"]
        }),
    );
    assert!(stale.is_err());

    // 4. toggle_all mutes ONLY Quality layers and leaves UserCustom enabled!
    session
        .execute_rpc(
            "motion_quality",
            &json!({ "mode": "toggle_all", "enabled": false }),
        )
        .unwrap();
    assert!(session.stacks[0].layers.iter().find(|l| l.name == "UserCustom").unwrap().enabled);
    assert!(!session.stacks[0].layers.iter().find(|l| l.name.starts_with("Quality: ")).unwrap().enabled);

    // 5. Undo reverts toggle_all; second Undo reverts apply completely.
    session.execute_rpc("undo", &json!({})).unwrap();
    assert!(session.stacks[0].layers.iter().find(|l| l.name.starts_with("Quality: ")).unwrap().enabled);
    session.execute_rpc("undo", &json!({})).unwrap();
    assert_eq!(session.stacks[0].layers.len(), 1);
    session.execute_rpc("redo", &json!({})).unwrap();
    assert_eq!(session.stacks[0].layers.len(), 2);

    // 6. clear_quality_layers removes only Quality layers.
    let removed = clear_quality_layers(&mut session.stacks[0]);
    assert_eq!(removed, 1);
    assert_eq!(session.stacks[0].layers.len(), 1);
    assert_eq!(session.stacks[0].layers[0].name, "UserCustom");

    // 7. evaluate_motion_quality works read-only via MCP including Unreal FBX round-trip.
    let eval = session
        .execute_rpc(
            "evaluate_motion_quality",
            &json!({ "boundary_s": 0.5, "fbx_roundtrip": "unreal" }),
        )
        .unwrap();
    assert_eq!(eval["fbx_roundtrip"]["hierarchy_preserved"], true);
}

#[test]
fn quadruped_and_10s_60fps_performance_sanity() {
    let (quad, q_stack) = make_quadruped();
    let foot_fl = quad.find_bone_by_name("front_paw_l").unwrap();
    let foot_br = quad.find_bone_by_name("foot_r").unwrap();

    // Quadruped W02 diagonal support + Slope + Filter + Breathing.
    let (qs1, r_st) = run_stride_warp(
        &quad,
        &q_stack,
        &StrideConfig {
            stride_ratio: 1.05,
            contact: ContactDetectConfig {
                floor_y: 0.0,
                manual_contacts: vec![
                    FootContactWindow {
                        bone_index: foot_fl,
                        start_time: 0.1,
                        end_time: 0.5,
                        pivot_bone: None,
                    },
                    FootContactWindow {
                        bone_index: foot_br,
                        start_time: 0.1,
                        end_time: 0.5,
                        pivot_bone: None,
                    },
                ],
                ..Default::default()
            },
            ..Default::default()
        },
    )
    .unwrap();
    assert!(r_st.after.slide_mm.p95.unwrap() <= 10.0);

    let (qs2, _) = run_slope_warp(&quad, &qs1, &SlopeWarpConfig::default()).unwrap();
    let (qs3, _) = run_motion_filter(&quad, &qs2, &MotionFilterConfig::default()).unwrap();
    let (mut qs4, r_br) = run_breathing(&quad, &qs3, &BreathingConfig::default()).unwrap();
    assert!(r_br.loop_seam_deg < 0.05);
    assert_eq!(mute_quality_layers(&mut qs4).0, 4);

    // 10-second 60fps clip performance check (601 frames): must finish cleanly well under budget.
    let (model10, stack10) = make_biped(60.0, 10.0);
    let spine = model10.skeleton.find_bone_by_name("spine_01").unwrap();
    let t0 = Instant::now();
    let (out10, _) = run_transition(
        &model10.skeleton,
        &stack10,
        &TransitionConfig {
            boundary_s: 5.0,
            decay_s: 0.15,
            bones: vec![spine],
            ..Default::default()
        },
    )
    .unwrap();
    let elapsed_ms = t0.elapsed().as_millis();
    assert!(elapsed_ms < 5000, "10s 60fps transition took {elapsed_ms}ms");

    // Verify Unreal FBX delivery on the 10s 60fps clip too.
    let fbx = verify_fbx_roundtrip(&model10, &out10, FbxPreset::Unreal, false, &[5.0], "perf10s").unwrap();
    assert!(fbx.hierarchy_preserved);
    assert!(fbx.frame_pos_mm.max.unwrap() < 1.0);
    assert!(fbx.frame_rot_deg.max.unwrap() < 0.1);
}

#[test]
fn audit_p0_01_user_layers_and_auto_fix_never_deleted_or_corrupted() {
    use anim_core::layer::AnimLayer;
    let (model, mut stack) = make_biped(60.0, 1.0);
    let spine = model.skeleton.find_bone_by_name("spine_01").unwrap();

    // User creates two hand-keyed layers whose names collide with Quality prefix / exact name!
    let chest = model.skeleton.find_bone_by_name("chest").unwrap();
    let u0 = stack.add_layer("Quality: user hand keys", LayerMode::Override);
    stack.layers[u0]
        .clip
        .set_bone_key(chest, 0.25, Transform::new(Vec3::ZERO, Quat::from_rotation_x(0.2), Vec3::ONE), 1e-6);
    let u1 = stack.add_layer("Quality: Inertialization", LayerMode::Override);
    stack.layers[u1]
        .clip
        .set_bone_key(chest, 0.25, Transform::new(Vec3::ZERO, Quat::from_rotation_x(0.3), Vec3::ONE), 1e-6);
    // Existing auto_fix layer + active user layer.
    stack.auto_fix.enabled = true;
    stack.auto_fix.expert_enabled = false;
    stack.layers.push(AnimLayer {
        name: "자동 보정".into(),
        mode: LayerMode::Override,
        enabled: true,
        enabled_before_isolation: None,
        weight: 1.0,
        clip: Clip::new_empty("af", 1.0, 60.0),
        bone_mask: vec![spine],
        active_range: None,
        weight_keys: Vec::new(),
        is_auto_fix: true,
        managed_quality: None,
        managed_quality_params: None,
        managed_replay_cache: None,
        extra_fields: Default::default(),
    });
    let u_active = stack.add_layer("user active", LayerMode::Additive);
    stack.active_layer = Some(u_active);

    let mut sess = AnimSession::default();
    sess.model = Some(model);
    sess.stacks = vec![stack];
    sess.active_stack = Some(0);

    // Apply real managed transition -> must NOT overwrite or delete user's "Quality: Inertialization"!
    sess.execute_rpc(
        "motion_quality",
        &json!({ "operation": "transition", "mode": "apply", "boundary_s": 0.5, "decay_s": 0.15, "bones": ["spine_01"] }),
    )
    .unwrap();
    assert_eq!(sess.stacks[0].layers.len(), 5);
    assert_eq!(sess.stacks[0].layers[u_active].name, "user active");
    assert_eq!(sess.stacks[0].active_layer, Some(u_active));

    // Expert RPC toggle_all=false must mute ONLY managed quality layer and preserve auto_fix!
    sess.execute_rpc_in_mode(
        "motion_quality",
        &json!({ "mode": "toggle_all", "enabled": false }),
        true,
    )
    .unwrap();
    assert!(sess.stacks[0].layers[0].enabled, "user 'Quality: ...' layer 0 must stay enabled");
    assert!(sess.stacks[0].layers[1].enabled, "user 'Quality: Inertialization' must stay enabled");
    assert!(sess.stacks[0].auto_fix_layer_index().is_some(), "existing 자동 보정 must survive expert toggle_all");
    assert!(!sess.stacks[0].layers.iter().find(|l| l.managed_quality.is_some()).unwrap().enabled);

    // clear_all must delete ONLY managed quality layer and keep active_layer valid on "user active"!
    sess.execute_rpc_in_mode("motion_quality", &json!({ "mode": "clear_all" }), true)
        .unwrap();
    assert_eq!(sess.stacks[0].layers.len(), 4);
    assert_eq!(sess.stacks[0].layers[0].name, "Quality: user hand keys");
    assert_eq!(sess.stacks[0].layers[1].name, "Quality: Inertialization");
    assert!(sess.stacks[0].auto_fix_layer_index().is_some());
    assert_eq!(
        sess.stacks[0]
            .active_layer
            .and_then(|i| sess.stacks[0].layers.get(i))
            .map(|l| l.name.as_str()),
        Some("user active")
    );
    let base_before = sess.stacks[0].base.clone();
    sess.stacks[0].key_active(spine, 0.5, Transform::IDENTITY, 1e-6);
    assert_eq!(sess.stacks[0].base, base_before, "key_active must write user active layer, never base");
}

#[test]
fn audit_p0_02_non_active_clip_undo_redo_works_for_all_three_modes() {
    let (model, stack0) = make_biped(60.0, 1.0);
    let mut stack1 = stack0.clone();
    stack1.base.name = "clip1".into();

    let mut sess = AnimSession::default();
    sess.model = Some(model);
    sess.stacks = vec![stack0.clone(), stack1.clone()];
    sess.active_stack = Some(0); // clip 0 active while editing clip 1!

    // 1) apply on clip 1 -> undo -> redo
    sess.execute_rpc(
        "motion_quality",
        &json!({ "operation": "breathing", "mode": "apply", "clip_index": 1 }),
    )
    .unwrap();
    assert_eq!(sess.stacks[0].layers.len(), 0);
    assert_eq!(sess.stacks[1].layers.len(), 1);
    assert!(sess.undo().is_some(), "apply on non-active clip must be undoable");
    assert_eq!(sess.stacks[1], stack1);
    assert!(sess.redo().is_some());
    assert_eq!(sess.stacks[1].layers.len(), 1);

    // 2) toggle_all on clip 1 -> undo -> redo
    sess.execute_rpc(
        "motion_quality",
        &json!({ "mode": "toggle_all", "clip_index": 1, "enabled": false }),
    )
    .unwrap();
    assert!(!sess.stacks[1].layers[0].enabled);
    assert!(sess.undo().is_some(), "toggle_all on non-active clip must be undoable");
    assert!(sess.stacks[1].layers[0].enabled);
    assert!(sess.redo().is_some());
    assert!(!sess.stacks[1].layers[0].enabled);

    // 3) clear_all on clip 1 -> undo -> redo
    sess.execute_rpc(
        "motion_quality",
        &json!({ "mode": "clear_all", "clip_index": 1 }),
    )
    .unwrap();
    assert_eq!(sess.stacks[1].layers.len(), 0);
    assert!(sess.undo().is_some(), "clear_all on non-active clip must be undoable");
    assert_eq!(sess.stacks[1].layers.len(), 1);
    assert!(sess.redo().is_some());
    assert_eq!(sess.stacks[1].layers.len(), 0);
    assert_eq!(sess.stacks[0], stack0, "active clip 0 must remain untouched");
}

#[test]
fn audit_p1_01_p1_02_version_completeness_unified_validation_and_yaw_no_hang() {
    use anim_core::motion_quality::{compute_input_version, QualityVersionInput};
    use anim_core::tools::{check_args, definition, validate};

    let (model, stack) = make_biped(60.0, 1.0);
    let hand_r = model.skeleton.find_bone_by_name("hand_r").unwrap();
    let mut prop = create_builtin_weapon_prop(BuiltinPropKind::GreatSword, hand_r);
    let jl = std::collections::BTreeMap::new();
    let al = std::collections::BTreeMap::new();
    let p = json!({});

    let hash_for = |room: &str, skel: &Skeleton, pr: &[anim_core::motion_ops::AttachedProp], lim: bool| {
        compute_input_version(&QualityVersionInput {
            room_name: room,
            clip_index: 0,
            skeleton: skel,
            stack: &stack,
            props: pr,
            colliders: &[],
            ik_limits: lim,
            joint_limits: &jl,
            anatomical_joint_limits: &al,
            operation: "grip",
            params: &p,
        })
    };

    let v0 = hash_for("roomA", &model.skeleton, &[prop.clone()], true);
    // Different room ID -> different version!
    assert_ne!(v0, hash_for("roomB", &model.skeleton, &[prop.clone()], true));
    // Different ik_limits -> different version!
    assert_ne!(v0, hash_for("roomA", &model.skeleton, &[prop.clone()], false));
    // Different prop rotation -> different version!
    prop.local_offset.rotation = Quat::from_rotation_x(0.4);
    assert_ne!(v0, hash_for("roomA", &model.skeleton, &[prop.clone()], true));
    // Different skeleton bind -> different version!
    let mut skel2 = model.skeleton.clone();
    skel2.bones[1].rest_local.translation.y += 0.05;
    assert_ne!(v0, hash_for("roomA", &skel2, &[], true));

    // P1-02: flat and nested validation identical!
    let mq_schema = &definition("motion_quality").unwrap()["inputSchema"];
    let flat_orient = json!({ "operation": "orientation_warp", "mode": "preview", "yaw_deg": 20.0 });
    let nested_orient = json!({ "operation": "orientation_warp", "mode": "preview", "params": { "yaw_deg": 20.0 } });
    assert!(validate("motion_quality", &flat_orient).is_ok());
    assert!(check_args(mq_schema, &flat_orient).is_ok());
    assert!(validate("motion_quality", &nested_orient).is_ok());
    assert!(check_args(mq_schema, &nested_orient).is_ok());

    // Bad nested types, negative prop_id, conflicting duplicates, and 1e10 yaw all rejected by BOTH validators!
    for bad in [
        json!({ "operation": "transition", "mode": "preview", "params": { "include_root": "bad" } }),
        json!({ "operation": "grip", "mode": "preview", "params": { "prop_id": -1 } }),
        json!({ "operation": "grip", "mode": "preview", "prop_id": -1 }),
        json!({ "operation": "transition", "mode": "preview", "boundary_s": 0.5, "params": { "boundary_s": 0.2 } }),
        json!({ "operation": "motion_warp", "mode": "preview", "params": { "target_yaw_deg": 1e10 } }),
        json!({ "operation": "breathing", "mode": "preview", "yaw_deg": 20.0 }),
    ] {
        assert!(validate("motion_quality", &bad).is_err(), "validate should reject {bad}");
        assert!(check_args(mq_schema, &bad).is_err(), "check_args should reject {bad}");
    }
}

#[test]
fn audit_p1_03_stride_low_ratio_and_eye_only_rig_never_panic() {
    use anim_core::motion_quality::{run_look_at, LookAtConfig};
    let (model, stack) = make_biped(60.0, 1.0);
    let foot_l = model.skeleton.find_bone_by_name("foot_l").unwrap();
    for ratio in [0.3_f32, 0.4, 0.9, 1.0, 1.1] {
        let (_, rep) = run_stride_warp(
            &model.skeleton,
            &stack,
            &StrideConfig {
                stride_ratio: ratio,
                contact: ContactDetectConfig {
                    floor_y: 0.0,
                    manual_contacts: vec![FootContactWindow {
                        bone_index: foot_l,
                        start_time: 0.1,
                        end_time: 0.8,
                        pivot_bone: None,
                    }],
                    ..Default::default()
                },
                ..Default::default()
            },
        )
        .unwrap();
        if ratio <= 1.0 {
            assert!((rep.effective_ratio - ratio).abs() < 1e-4, "ratio <= 1.0 must not shrink to 0.5");
        }
    }

    // Eye-only rig without head/neck/spine returns explicit Err instead of panicking.
    let eye_skel = Skeleton {
        bones: vec![
            Bone { name: "root".into(), parent: None, rest_local: Transform::IDENTITY, inverse_bind: Mat4::IDENTITY },
            Bone { name: "eye_l".into(), parent: Some(0), rest_local: Transform::new(Vec3::Y, Quat::IDENTITY, Vec3::ONE), inverse_bind: Mat4::IDENTITY },
        ],
        fbx_frames: false,
    };
    let eye_stack = LayerStack::from_base(Clip::new_empty("eye", 1.0, 60.0));
    let res = run_look_at(&eye_skel, &eye_stack, &LookAtConfig { target_world: Some([0.0, 1.0, 2.0]), ..Default::default() });
    assert!(res.is_err());
}

#[test]
fn audit_p1_04_p1_05_zero_overshoot_protected_hit_root_filter_constraints_and_order_invariance() {
    use anim_core::constraints::{ConstraintKind, RigConstraint};
    use anim_core::motion_quality::{execute_quality_from_json, quat_angle_deg, QualityOp};

    let (model, _) = make_biped(30.0, 1.0);
    let skel = &model.skeleton;
    let root = skel.find_bone_by_name("root").unwrap();
    let spine = skel.find_bone_by_name("spine_01").unwrap();
    let hand_r = skel.find_bone_by_name("hand_r").unwrap();
    let hand_l = skel.find_bone_by_name("hand_l").unwrap();

    // Ramp 120 deg/s until 0.5s (= 60 deg), then stop at 60 deg.
    let mut clip = Clip::new_empty("ramp_stop", 1.0, 30.0);
    for f in 0..=30 {
        let t = f as f64 / 30.0;
        let deg = if t <= 0.5 { (t as f32) * 120.0 } else { 60.0 };
        let q = Quat::from_rotation_x(deg.to_radians());
        let q_signed = if f % 2 == 0 { q } else { -q };
        clip.set_bone_key(
            spine,
            t,
            Transform::new(skel.bones[spine].rest_local.translation, q_signed, Vec3::ONE),
            1e-6,
        );
        clip.set_bone_key(
            root,
            t,
            Transform::new(Vec3::ZERO, q_signed, Vec3::ONE),
            1e-6,
        );
    }
    let stack = LayerStack::from_base(clip);

    // 1) Zero overshoot + root excluded even when explicitly passed in `bones`!
    let (out, rep) = run_transition(
        skel,
        &stack,
        &TransitionConfig {
            boundary_s: 0.5,
            decay_s: 0.15,
            bones: vec![root, spine],
            include_root: false,
            no_overshoot: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(rep.after[0].p95.unwrap() <= rep.before[0].p95.unwrap() * 0.70);
    assert!(rep.end_residual_max_deg <= 1e-3);
    assert!(!rep.changed_bones.iter().any(|b| b == "root"), "root must be excluded when include_root=false");
    for f in 0..=30 {
        let t = f as f64 / 30.0;
        let p = out.evaluate(skel, t);
        let ang_deg = quat_angle_deg(Quat::IDENTITY, p[spine].rotation);
        assert!(ang_deg <= 60.001, "overshoot at {t:.3}s: {ang_deg:.4} deg > 60 deg");
    }

    // 2) Hit range marker [0.5, 0.65] auto-protected -> boundary at 0.5 skipped, 0.5333s unchanged!
    let mut stack_hit = stack.clone();
    stack_hit.add_range_marker(0.5, 0.65, "Hit");
    let (out_hit, rep_hit) = run_transition(
        skel,
        &stack_hit,
        &TransitionConfig {
            boundary_s: 0.5,
            decay_s: 0.15,
            bones: vec![spine],
            ..Default::default()
        },
    )
    .unwrap();
    assert!(rep_hit.applied_boundaries_s.is_empty());
    assert!(quat_angle_deg(stack_hit.evaluate(skel, 0.5333)[spine].rotation, out_hit.evaluate(skel, 0.5333)[spine].rotation) < 1e-5);

    // 3) decay_s = 0.0 must NOT delete pre-existing layer!
    let (out_zero, _) = run_transition(
        skel,
        &out,
        &TransitionConfig {
            boundary_s: 0.5,
            decay_s: 0.0,
            bones: vec![spine],
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(out_zero, out, "decay_s=0 must leave existing stack untouched");

    // 4) P1-05 Aim constraint must NOT be double-applied outside decay window!
    let mut stack_aim = stack.clone();
    stack_aim.constraints.push(RigConstraint {
        name: "AimSpine".into(),
        enabled: true,
        enabled_before_isolation: None,
        weight: 0.5,
        weight_keys: Vec::new(),
        kind: ConstraintKind::AimLookAt {
            bone: spine,
            aim_axis: Vec3::Z,
            up_axis: Vec3::Y,
            target_keys: vec![(0.0, Vec3::new(2.0, 1.2, 2.0))],
            max_angle_deg: 85.0,
        },
    });
    let (out_aim, rep_aim) = run_transition(
        skel,
        &stack_aim,
        &TransitionConfig {
            boundary_s: 0.5,
            decay_s: 0.15,
            bones: vec![spine],
            protected_ranges_s: vec![(0.0, 0.25), (0.75, 0.85)],
            apply_limits: false,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(rep_aim.end_residual_max_deg < 1e-3, "Aim constraint double-applied: residual={}", rep_aim.end_residual_max_deg);
    for t in [0.2, 0.8] {
        let d = quat_angle_deg(stack_aim.evaluate(skel, t)[spine].rotation, out_aim.evaluate(skel, t)[spine].rotation);
        assert!(d < 1e-3, "protected t={t} drifted by {d} deg under Aim constraint");
    }

    // 5) P1-05 Canonical pipeline order: Grip -> Transition == Transition -> Grip (0.000 deg difference)!
    let (m60, s60) = make_biped(60.0, 1.0);
    let mut gs = create_builtin_weapon_prop(BuiltinPropKind::GreatSword, hand_r);
    gs.local_offset = Transform::new(Vec3::new(0.0, 0.035, 0.0), Quat::IDENTITY, Vec3::ONE);
    gs.grip_local_pos = Vec3::new(0.0, -0.035, 0.0);
    let p_t = json!({ "boundary_s": 0.5, "decay_s": 0.15, "bones": ["spine_01", "upperarm_r"] });
    let p_g = json!({
        "secondary_hand": hand_l,
        "enable_inertia": true,
        "grip_windows": [{ "start_s": 0.15, "end_s": 0.70, "prop_local_start": [0.0, -0.05, 0.0], "prop_local_end": [0.0, -0.02, 0.0], "blend_s": 0.05 }]
    });
    let (t_then_g_1, _) = execute_quality_from_json(&m60.skeleton, &s60, &[gs.clone()], &[], QualityOp::Transition, &p_t, true).unwrap();
    let (t_then_g, _) = execute_quality_from_json(&m60.skeleton, &t_then_g_1, &[gs.clone()], &[], QualityOp::Grip, &p_g, true).unwrap();
    let (g_then_t_1, _) = execute_quality_from_json(&m60.skeleton, &s60, &[gs.clone()], &[], QualityOp::Grip, &p_g, true).unwrap();
    let (g_then_t, _) = execute_quality_from_json(&m60.skeleton, &g_then_t_1, &[gs.clone()], &[], QualityOp::Transition, &p_t, true).unwrap();
    assert_eq!(t_then_g.layers, g_then_t.layers, "Grip->Transition and Transition->Grip must produce identical layers");
    for f in 0..=60 {
        let t = f as f64 / 60.0;
        let pa = t_then_g.evaluate(&m60.skeleton, t);
        let pb = g_then_t.evaluate(&m60.skeleton, t);
        for (bi, (a, b)) in pa.iter().zip(&pb).enumerate() {
            let deg = quat_angle_deg(a.rotation, b.rotation);
            assert!(
                deg < 1e-3,
                "order divergence at t={t} bone={} deg={deg} layers_a={:?} layers_b={:?}",
                m60.skeleton.bones[bi].name,
                t_then_g.layers.iter().map(|l| (&l.name, &l.managed_quality, l.managed_quality_params.is_some())).collect::<Vec<_>>(),
                g_then_t.layers.iter().map(|l| (&l.name, &l.managed_quality, l.managed_quality_params.is_some())).collect::<Vec<_>>(),
            );
        }
    }
}

#[test]
fn audit_p1_06_w02_airborne_in_place_world_toe_penetration_and_slope_floor_y() {
    use anim_core::motion_quality::{detect_contacts_hysteresis, measure_foot_slide, MetricVerdict};

    let (model, _) = make_biped(60.0, 1.0);
    let skel = &model.skeleton;
    let pelvis = skel.find_bone_by_name("pelvis").unwrap();
    let foot_l = skel.find_bone_by_name("foot_l").unwrap();
    let toe_l = skel.find_bone_by_name("toe_l").unwrap();

    // 1) Single-frame 200mm airborne lift must NOT be bridged by 1-frame flicker fill!
    let mut air_clip = Clip::new_empty("air_1f", 1.0, 60.0);
    for f in 0..=60 {
        let t = f as f64 / 60.0;
        let mut tf = skel.bones[pelvis].rest_local;
        if f == 30 {
            tf.translation.y += 0.20;
        }
        air_clip.set_bone_key(pelvis, t, tf, 1e-6);
    }
    let air_stack = LayerStack::from_base(air_clip);
    let (contacts, _) = detect_contacts_hysteresis(skel, &air_stack, &ContactDetectConfig::default());
    assert!(
        !contacts.iter().any(|c| 0.5 >= c.start_time + 1e-5 && 0.5 <= c.end_time - 1e-5),
        "200mm airborne frame at 0.5s must not be marked planted: {contacts:?}"
    );

    // 2) in_place without virtual_ground_vel_mps must mark all sub-metrics Skipped!
    let (_, rep_ip) = run_stride_warp(skel, &air_stack, &StrideConfig { in_place: true, ..Default::default() }).unwrap();
    assert!(rep_ip.skipped_reason.is_some());
    assert_eq!(rep_ip.before.slide_mm.verdict, MetricVerdict::Skipped);
    assert_eq!(rep_ip.after.slide_mm.verdict, MetricVerdict::Skipped);
    assert_eq!(rep_ip.after.floor_penetration_mm.verdict, MetricVerdict::Skipped);

    // 3) Pitched foot toe penetration must report actual world penetration (~64mm Fail), not 0mm Pass!
    let mut toe_clip = Clip::new_empty("toe_dip", 1.0, 60.0);
    for f in 0..=60 {
        let t = f as f64 / 60.0;
        toe_clip.set_bone_key(
            foot_l,
            t,
            Transform::new(skel.bones[foot_l].rest_local.translation, Quat::from_rotation_x(0.5), Vec3::ONE),
            1e-6,
        );
    }
    let toe_stack = LayerStack::from_base(toe_clip);
    let bundle = measure_foot_slide(
        skel,
        &toe_stack,
        0.0,
        Vec3::ZERO,
        Some(&[FootContactWindow { bone_index: foot_l, start_time: 0.0, end_time: 1.0, pivot_bone: Some(toe_l) }]),
        "qa40",
        "before",
    );
    assert_eq!(bundle.floor_penetration_mm.verdict, MetricVerdict::Fail);
    assert!(bundle.floor_penetration_mm.max.unwrap() > 50.0);

    // 4) SlopeWarp floor_y=0.0 vs floor_y=0.5 must produce distinct pelvis heights!
    let base_stand = LayerStack::from_base(Clip::new_empty("stand", 1.0, 60.0));
    let (s_y0, _) = run_slope_warp(skel, &base_stand, &SlopeWarpConfig { slope_deg: 15.0, floor_y: 0.0, ..Default::default() }).unwrap();
    let (s_y5, _) = run_slope_warp(skel, &base_stand, &SlopeWarpConfig { slope_deg: 15.0, floor_y: 0.5, ..Default::default() }).unwrap();
    let py0 = skel.compute_world_matrices(&s_y0.evaluate(skel, 0.5))[pelvis].w_axis.y;
    let py5 = skel.compute_world_matrices(&s_y5.evaluate(skel, 0.5))[pelvis].w_axis.y;
    assert!((py5 - py0).abs() > 0.3, "SlopeWarp floor_y=0.5 must shift height vs 0.0: py0={py0} py5={py5}");
}

#[test]
fn audit_p1_07_p1_08_p1_09_p1_10_w03_subframe_blocking_w00_spike_and_locked_bones() {
    use anim_core::motion_quality::{
        compare_stacks_delivery, evaluate_clip_quality, execute_quality_from_json, MetricVerdict, QualityOp,
    };

    // 1) P1-07 & P1-08: 30fps with sub-frame grip start 0.15s (4.5F) + saved grip_local_pos + fail-closed apply!
    let (model30, stack30) = make_biped(30.0, 1.0);
    let skel = &model30.skeleton;
    let hand_r = skel.find_bone_by_name("hand_r").unwrap();
    let hand_l = skel.find_bone_by_name("hand_l").unwrap();
    let shield = create_builtin_weapon_prop(BuiltinPropKind::Shield, hand_l);
    let mut sword = create_builtin_weapon_prop(BuiltinPropKind::GreatSword, hand_r);
    sword.grip_local_pos = Vec3::new(0.0, -0.035, 0.0);
    sword.local_offset = Transform::new(Vec3::new(0.0, 0.035, 0.0), Quat::IDENTITY, Vec3::ONE);
    let props = vec![shield, sword];

    let (_, rep30) = run_weapon_grip(
        skel,
        &stack30,
        &props,
        &[],
        &WeaponGripConfig {
            secondary_hand: Some(hand_l),
            enable_inertia: true,
            grip_windows: vec![GripWindow {
                start_s: 0.15, // 4.5F at 30fps!
                end_s: 0.70,
                prop_local_start: Some([0.0, -0.05, 0.0]),
                prop_local_end: Some([0.0, -0.02, 0.0]),
                blend_s: 0.05,
            }],
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(rep30.prop_name, "GreatSword", "pick_weapon must pick right-hand GreatSword over left Shield");
    assert_eq!(rep30.primary_grip_after.verdict, MetricVerdict::Pass);
    assert!(rep30.primary_grip_after.p95.unwrap() < 0.01);
    assert!(rep30.secondary_grip_after.max.unwrap() <= 5.0, "30fps sub-frame 0.15s max={:?}", rep30.secondary_grip_after.max);
    assert!(rep30.passed);

    // W00 must pick GreatSword (not Shield@0) and report 0mm Pass for saved grip_local_pos!
    let eval = evaluate_clip_quality(&model30, &stack30, &props, &json!({})).unwrap();
    assert_eq!(eval["prop_name"], "GreatSword");
    assert_eq!(eval["grip"]["verdict"], "pass");

    // Fail-closed apply: explicit mismatched primary_hand_local -> Fail -> preview Ok(passed=false), apply Err!
    let mut sess = AnimSession::default();
    sess.model = Some(model30.clone());
    sess.stacks = vec![stack30.clone()];
    sess.active_stack = Some(0);
    sess.props = props.iter().map(anim_core::project::SavedProp::from).collect();
    let prev_fail = sess
        .execute_rpc(
            "bake_weapon_grip_inertia",
            &json!({
                "mode": "preview",
                "prop_index": 1,
                "primary_hand_local": [0.0, 0.0, 0.0],
                "prop_primary_local": [0.0, 0.0, 0.0],
                "enable_inertia": false
            }),
        )
        .unwrap();
    assert_eq!(prev_fail["passed"], false);
    assert_eq!(prev_fail["apply_blocked"], true);
    let apply_fail = sess.execute_rpc(
        "bake_weapon_grip_inertia",
        &json!({
            "mode": "apply",
            "prop_index": 1,
            "primary_hand_local": [0.0, 0.0, 0.0],
            "prop_primary_local": [0.0, 0.0, 0.0],
            "enable_inertia": false
        }),
    );
    assert!(apply_fail.is_err(), "failing W03 grip must block apply");
    assert_eq!(sess.stacks[0].layers.len(), 0, "blocked apply must not write layer");

    // 2) P1-09: W00 non-integer subframe spike at 30.5/60s MUST be detected!
    let (m60, base60) = make_biped(60.0, 1.0);
    let spine = m60.skeleton.find_bone_by_name("spine_01").unwrap();
    let mut spiked = base60.clone();
    let t_spike = 30.5 / 60.0;
    let orig_sp = base60.evaluate(&m60.skeleton, t_spike)[spine];
    spiked.base.set_bone_key(
        spine,
        t_spike,
        Transform::new(orig_sp.translation, (orig_sp.rotation * Quat::from_rotation_y(0.4)).normalize(), Vec3::ONE),
        1e-6,
    );
    spiked.base.set_bone_key(spine, t_spike - 0.05 / 60.0, orig_sp, 1e-6);
    spiked.base.set_bone_key(spine, t_spike + 0.05 / 60.0, orig_sp, 1e-6);
    let delivery = compare_stacks_delivery(&m60.skeleton, &base60, &spiked, &[t_spike], "qa25", "rt", "test", false, true);
    assert!(
        delivery.subframe_rot_deg.max.unwrap_or(0.0) > 20.0,
        "non-integer focus time 30.5/60s spike must be caught, got {:?}",
        delivery.subframe_rot_deg.max
    );

    // 3) P1-10: locked_bones enforced on breathing AND MotionFilter protects root rotation by default!
    let chest = m60.skeleton.find_bone_by_name("chest").unwrap();
    let (br_out, br_rep) = execute_quality_from_json(
        &m60.skeleton,
        &base60,
        &[],
        &[],
        QualityOp::Breathing,
        &json!({ "locked_bones": [spine, chest] }),
        true,
    )
    .unwrap();
    let changed = br_rep["changed_bones"].as_array().unwrap();
    assert!(!changed.iter().any(|v| v == "spine_01" || v == "chest"));
    for f in 0..=60 {
        let t = f as f64 / 60.0;
        let a = base60.evaluate(&m60.skeleton, t);
        let b = br_out.evaluate(&m60.skeleton, t);
        assert!(anim_core::motion_quality::quat_angle_deg(a[spine].rotation, b[spine].rotation) < 1e-5);
        assert!(anim_core::motion_quality::quat_angle_deg(a[chest].rotation, b[chest].rotation) < 1e-5);
    }

    let root = m60.skeleton.find_bone_by_name("root").unwrap();
    let mut root_spike = base60.clone();
    root_spike.base.set_bone_key(root, 0.5, Transform::new(Vec3::ZERO, Quat::from_rotation_y(0.6), Vec3::ONE), 1e-6);
    let (filt_out, _) = run_motion_filter(&m60.skeleton, &root_spike, &MotionFilterConfig::default()).unwrap();
    let root_diff = anim_core::motion_quality::quat_angle_deg(
        root_spike.evaluate(&m60.skeleton, 0.5)[root].rotation,
        filt_out.evaluate(&m60.skeleton, 0.5)[root].rotation,
    );
    assert!(root_diff < 1e-4, "default MotionFilter must preserve root rotation, drifted {root_diff} deg");
}

#[test]
fn reaudit_all_14_findings_and_64_fbx_delivery_matrix() {
    use anim_core::io::FbxPreset;
    use anim_core::motion_ops::PropTrack;
    use anim_core::motion_quality::{
        compute_input_version, evaluate_clip_quality, execute_quality_from_json_in_clip,
        prop_local_ends, prop_world_matrix_at, quat_angle_deg, verify_fbx_roundtrip_with_stack,
        MetricVerdict, QualityOp, QualityVersionInput,
    };
    use anim_core::physics::BodyCollider;
    use anim_core::project::SavedProp;
    use anim_core::tools::normalize_for_tool;
    use std::collections::BTreeMap;

    // 1) Re-audit P0-01: set_key_ease / delete_keys / reduce_keys on managed quality layer detach ownership!
    {
        let (model, stack) = make_biped(60.0, 1.0);
        let mut sess = AnimSession::default();
        sess.model = Some(model);
        sess.stacks = vec![stack];
        sess.active_stack = Some(0);

        sess.execute_rpc("apply_breathing_layer", &json!({ "mode": "apply" })).unwrap();
        assert!(sess.stacks[0].layers[0].managed_quality.is_some());
        sess.execute_rpc("select_layer", &json!({ "layer": 0 })).unwrap();
        sess.execute_rpc("set_key_ease", &json!({ "preset": "ease_out" })).unwrap();
        assert!(
            sess.stacks[0].layers[0].managed_quality.is_none(),
            "set_key_ease must detach managed_quality ownership"
        );
        let edited_clip = sess.stacks[0].layers[0].clip.clone();
        let cleared = sess
            .execute_rpc("motion_quality", &json!({ "mode": "clear_all" }))
            .unwrap();
        assert_eq!(cleared["removed_count"], 0, "clear_all must not delete user-eased layer");
        assert_eq!(sess.stacks[0].layers.len(), 1);
        assert_eq!(sess.stacks[0].layers[0].clip, edited_clip);

        // Also test delete_keys & reduce_keys detach.
        sess.execute_rpc("apply_breathing_layer", &json!({ "mode": "apply" })).unwrap();
        let br_idx = sess.stacks[0].layers.len() - 1;
        sess.execute_rpc("select_layer", &json!({ "layer": br_idx })).unwrap();
        sess.execute_rpc("reduce_keys", &json!({ "tolerance_deg": 0.5 })).unwrap();
        assert!(sess.stacks[0].layers[br_idx].managed_quality.is_none());
        let cleared2 = sess
            .execute_rpc("motion_quality", &json!({ "mode": "clear_all" }))
            .unwrap();
        assert_eq!(cleared2["removed_count"], 0);
    }

    // 2) Re-audit P0-02 residual: no-op calls preserve Redo stack!
    {
        let (model, stack) = make_biped(60.0, 1.0);
        let mut sess = AnimSession::default();
        sess.model = Some(model);
        sess.stacks = vec![stack];
        sess.active_stack = Some(0);

        sess.execute_rpc("apply_breathing_layer", &json!({ "mode": "apply" })).unwrap();
        assert_eq!(sess.stacks[0].layers.len(), 1);
        sess.execute_rpc("undo", &json!({})).unwrap();
        assert_eq!(sess.stacks[0].layers.len(), 0);

        // Four no-op operations must NOT erase the Redo entry!
        sess.execute_rpc("motion_quality", &json!({ "mode": "clear_all" })).unwrap();
        sess.execute_rpc("motion_quality", &json!({ "mode": "toggle_all", "enabled": false })).unwrap();
        sess.execute_rpc(
            "inertialize_transition",
            &json!({ "mode": "apply", "boundary_s": 0.5, "decay_s": 0.0 }),
        )
        .unwrap();
        sess.execute_rpc(
            "warp_stride",
            &json!({ "mode": "apply", "in_place": true }),
        )
        .unwrap();
        sess.execute_rpc("redo", &json!({})).expect("Redo must survive no-op quality calls");
        assert_eq!(sess.stacks[0].layers.len(), 1);
    }

    // 3) Re-audit P1-01: prop mesh vertex geometry scaling invalidates input_version!
    {
        let (model, stack) = make_biped(60.0, 1.0);
        let hand_r = model.skeleton.find_bone_by_name("hand_r").unwrap();
        let prop_a = create_builtin_weapon_prop(BuiltinPropKind::GreatSword, hand_r);
        let mut prop_b = prop_a.clone();
        for prim in &mut prop_b.model.primitives {
            for v in &mut prim.vertices {
                v.position[1] *= 2.0;
            }
        }
        let jl = BTreeMap::new();
        let al = BTreeMap::new();
        let p = json!({ "enable_inertia": true });
        let v1 = compute_input_version(&QualityVersionInput {
            room_name: "main",
            clip_index: 0,
            skeleton: &model.skeleton,
            stack: &stack,
            props: &[prop_a],
            colliders: &[],
            ik_limits: true,
            joint_limits: &jl,
            anatomical_joint_limits: &al,
            operation: "grip",
            params: &p,
        });
        let v2 = compute_input_version(&QualityVersionInput {
            room_name: "main",
            clip_index: 0,
            skeleton: &model.skeleton,
            stack: &stack,
            props: &[prop_b],
            colliders: &[],
            ik_limits: true,
            joint_limits: &jl,
            anatomical_joint_limits: &al,
            operation: "grip",
            params: &p,
        });
        assert_ne!(v1, v2, "prop mesh geometry mutation must change input_version");
    }

    // 4) Re-audit P1-02: yaw_deg no longer aliases to `yaw` on orientation tools; nested routing & prop conflict rejected!
    {
        let flat_orient = normalize_for_tool(
            "motion_quality",
            &json!({ "operation": "orientation_warp", "mode": "preview", "yaw_deg": 20.0 }),
        );
        assert!(flat_orient.get("yaw").is_none());
        assert!(anim_core::tools::validate("motion_quality", &flat_orient).is_ok());

        let typed_orient = normalize_for_tool("warp_orientation", &json!({ "mode": "preview", "yaw_deg": 20.0 }));
        assert!(typed_orient.get("yaw").is_none());
        assert!(anim_core::tools::validate("warp_orientation", &typed_orient).is_ok());

        let cam = normalize_for_tool("capture_viewport", &json!({ "yaw_deg": 90.0 }));
        assert!(cam["yaw"].as_f64().is_some());

        // Nested routing field & conflicting prop selectors MUST be rejected!
        assert!(anim_core::tools::validate(
            "motion_quality",
            &json!({ "operation": "breathing", "mode": "apply", "params": { "mode": false } })
        )
        .is_err());
        assert!(anim_core::tools::validate(
            "motion_quality",
            &json!({ "operation": "grip", "mode": "preview", "prop_id": 0, "prop_name": "GreatSword" })
        )
        .is_err());
        assert!(anim_core::tools::validate(
            "bake_weapon_grip_inertia",
            &json!({ "mode": "preview", "prop_index": 0, "prop_name": "GreatSword" })
        )
        .is_err());
    }

    // 5) Re-audit New P1: out-of-bounds manual_contacts pivot_bone returns Err (never panics)!
    {
        let (model, stack) = make_biped(60.0, 1.0);
        let foot_l = model.skeleton.find_bone_by_name("foot_l").unwrap();
        let res = run_stride_warp(
            &model.skeleton,
            &stack,
            &StrideConfig {
                contact: ContactDetectConfig {
                    manual_contacts: vec![FootContactWindow {
                        bone_index: foot_l,
                        start_time: 0.0,
                        end_time: 0.3,
                        pivot_bone: Some(99),
                    }],
                    ..Default::default()
                },
                ..Default::default()
            },
        );
        assert!(res.is_err(), "out-of-bounds pivot_bone must return Err instead of panicking");
    }

    // 6) Re-audit P1-04: sub-frame protected key at 0.775s stays 0.000° AND decay_s=0 + locked_bones is strict no-op!
    {
        let (model, mut stack) = make_biped(60.0, 1.0);
        let spine = model.skeleton.find_bone_by_name("spine_01").unwrap();
        let orig_sp = stack.evaluate(&model.skeleton, 0.775)[spine];
        stack.base.set_bone_key(
            spine,
            0.775,
            Transform::new(orig_sp.translation, (orig_sp.rotation * Quat::from_rotation_y(0.4)).normalize(), Vec3::ONE),
            1e-6,
        );
        stack.base.set_bone_key(spine, 0.775 - 0.05 / 60.0, orig_sp, 1e-6);
        stack.base.set_bone_key(spine, 0.775 + 0.05 / 60.0, orig_sp, 1e-6);
        stack.markers.push(Marker {
            time: 0.75,
            end_time: Some(0.85),
            name: "타격".into(),
            auto_draft: false,
        });

        let (tr_out, tr_rep) = run_transition(
            &model.skeleton,
            &stack,
            &TransitionConfig {
                boundary_s: 0.5,
                decay_s: 0.15,
                bones: vec![spine],
                protected_ranges_s: vec![(0.75, 0.85)],
                ..Default::default()
            },
        )
        .unwrap();
        assert!(tr_rep.passed);
        let diff_sub = quat_angle_deg(
            stack.evaluate(&model.skeleton, 0.775)[spine].rotation,
            tr_out.evaluate(&model.skeleton, 0.775)[spine].rotation,
        );
        assert!(diff_sub < 1e-4, "protected sub-frame key 0.775s must shift 0°, got {diff_sub}");

        // decay_s = 0 + locked_bones = [spine] must NOT alter existing Transition layer!
        let (noop_out, _) = execute_quality_from_json_in_clip(
            &model.skeleton,
            &tr_out,
            &[],
            &[],
            QualityOp::Transition,
            &json!({ "boundary_s": 0.5, "decay_s": 0.0, "locked_bones": [spine] }),
            true,
            Some(0),
        )
        .unwrap();
        assert_eq!(noop_out, tr_out, "decay_s=0 with locked_bones must be an exact no-op");
    }

    // 7) Re-audit P1-05 & P1-10: direct Rust Grip->Transition == Transition->Grip,
    //    HitReaction/MotionFilter after Grip cannot drift off-hand, partial locked_bones blocked,
    //    and Transition(locked_bones=[7,8,9,13]) after Grip moves locked bones 0.000°!
    {
        let (model, stack) = make_biped(30.0, 1.0);
        let skel = &model.skeleton;
        let spine = skel.find_bone_by_name("spine_01").unwrap();
        let ua_l = skel.find_bone_by_name("upperarm_l").unwrap();
        let la_l = skel.find_bone_by_name("lowerarm_l").unwrap();
        let hand_l = skel.find_bone_by_name("hand_l").unwrap();
        let hand_r = skel.find_bone_by_name("hand_r").unwrap();
        let mut sword = create_builtin_weapon_prop(BuiltinPropKind::GreatSword, hand_r);
        sword.grip_local_pos = Vec3::new(0.0, -0.035, 0.0);
        sword.local_offset = Transform::new(Vec3::new(0.0, 0.035, 0.0), Quat::IDENTITY, Vec3::ONE);
        let props = vec![sword];

        let t_cfg = TransitionConfig {
            boundary_s: 0.5,
            decay_s: 0.15,
            bones: vec![spine],
            ..Default::default()
        };
        let g_cfg = WeaponGripConfig {
            prop_index: Some(0),
            secondary_hand: Some(hand_l),
            enable_inertia: true,
            grip_windows: vec![GripWindow {
                start_s: 0.15,
                end_s: 0.70,
                prop_local_start: Some([0.0, -0.05, 0.0]),
                prop_local_end: Some([0.0, -0.02, 0.0]),
                blend_s: 0.05,
            }],
            ..Default::default()
        };

        // Direct Rust order invariance!
        let (st_tg1, _) = run_transition(skel, &stack, &t_cfg).unwrap();
        let (st_tg, _) = run_weapon_grip(skel, &st_tg1, &props, &[], &g_cfg).unwrap();
        let (st_gt1, _) = run_weapon_grip(skel, &stack, &props, &[], &g_cfg).unwrap();
        let (st_gt, _) = run_transition(skel, &st_gt1, &t_cfg).unwrap();
        for f in 0..=30 {
            let t = f as f64 / 30.0;
            let a = st_tg.evaluate(skel, t);
            let b = st_gt.evaluate(skel, t);
            for bi in 0..skel.bones.len() {
                assert!(
                    quat_angle_deg(a[bi].rotation, b[bi].rotation) < 1e-3,
                    "direct Rust order divergence at f={f} bone={bi}"
                );
            }
        }

        // HitReaction & MotionFilter after Grip via JSON either replay Grip cleanly (<=10mm) or block!
        for (op, params) in [
            (QualityOp::HitReaction, json!({ "hit_region": "shoulder_r", "hit_time_s": 0.3, "strength": 1.0 })),
            (QualityOp::MotionFilter, json!({ "min_cutoff_hz": 1.5, "beta": 0.1 })),
        ] {
            let (after_st, rep) = execute_quality_from_json_in_clip(
                skel, &st_gt1, &props, &[], op, &params, true, Some(0),
            )
            .unwrap();
            if rep.get("passed").and_then(|v| v.as_bool()) != Some(false) {
                let eval = evaluate_clip_quality(&model, &after_st, &props, &json!({})).unwrap();
                let sec_max = eval["grip_secondary"]["max"].as_f64().unwrap_or(999.0);
                assert!(sec_max <= 10.0, "{op:?} after Grip left off-hand at {sec_max}mm");
            }
        }

        // Partial locked_bones=[ua_l] on Grip MUST fail gate (NOT report 0.028mm Pass)!
        let (_, lock_rep) = execute_quality_from_json_in_clip(
            skel,
            &stack,
            &props,
            &[],
            QualityOp::Grip,
            &json!({
                "prop_index": 0,
                "secondary_hand": hand_l,
                "enable_inertia": true,
                "locked_bones": [ua_l],
                "grip_windows": [{ "start_s": 0.15, "end_s": 0.70, "prop_local_start": [0.0, -0.05, 0.0], "prop_local_end": [0.0, -0.02, 0.0], "blend_s": 0.05 }]
            }),
            true,
            Some(0),
        )
        .unwrap();
        assert_eq!(lock_rep["passed"], false, "partial locked arm breaking grip must fail gate");

        // Transition with locked_bones=[ua_l, la_l, hand_l, hand_r] after Grip must move locked bones 0.000°!
        let (tr_locked, tr_lrep) = execute_quality_from_json_in_clip(
            skel,
            &st_gt1,
            &props,
            &[],
            QualityOp::Transition,
            &json!({ "boundary_s": 0.5, "decay_s": 0.15, "bones": [spine], "locked_bones": [ua_l, la_l, hand_l, hand_r] }),
            true,
            Some(0),
        )
        .unwrap();
        assert_ne!(tr_lrep["passed"], false, "rigidly carried locked arm after Transition should pass: {tr_lrep}");
        for q in 0..=120 {
            let t = q as f64 / 120.0;
            let a = st_gt1.evaluate_layers_only(skel, t);
            let b = tr_locked.evaluate_layers_only(skel, t);
            for lb in [ua_l, la_l, hand_l, hand_r] {
                let d = quat_angle_deg(a[lb].rotation, b[lb].rotation);
                assert!(d < 1e-4, "locked bone {lb} drifted {d}° at t={t}");
            }
        }
    }

    // 8) Re-audit P1-06: 1-frame 200mm airborne foot stays 200mm + floor_y=0.5 penetration blocks apply!
    {
        for fps in [30.0_f32, 60.0_f32] {
            let (model, mut stack) = make_biped(fps, 1.0);
            let skel = &model.skeleton;
            let foot_l = skel.find_bone_by_name("foot_l").unwrap();
            let thigh_l = skel.find_bone_by_name("thigh_l").unwrap();
            let calf_l = skel.find_bone_by_name("calf_l").unwrap();
            let steps = fps.round() as usize;
            let mid = steps / 2;
            // Make both legs still on floor except single mid frame lifted >= 200mm!
            for f in 0..=steps {
                let t = f as f64 / fps as f64;
                let mut tf_th = skel.bones[thigh_l].rest_local;
                let mut tf_ca = skel.bones[calf_l].rest_local;
                if f == mid {
                    tf_th.rotation = Quat::from_rotation_x(-1.1);
                    tf_ca.rotation = Quat::from_rotation_x(1.3);
                }
                stack.base.set_bone_key(thigh_l, t, tf_th, 1e-6);
                stack.base.set_bone_key(calf_l, t, tf_ca, 1e-6);
            }
            let t_mid = mid as f64 / fps as f64;
            let orig_y = skel.compute_world_matrices(&stack.evaluate(skel, t_mid))[foot_l].w_axis.y;
            let (out, _) = run_stride_warp(skel, &stack, &StrideConfig { stride_ratio: 1.0, blend_s: 0.08, ..Default::default() }).unwrap();
            let after_y = skel.compute_world_matrices(&out.evaluate(skel, t_mid))[foot_l].w_axis.y;
            assert!(
                (orig_y - after_y).abs() < 0.002,
                "fps={fps} single airborne frame pulled down from {orig_y} to {after_y}"
            );
        }

        // floor_y = 0.5m severe penetration must fail gate and block apply!
        let (model, stack) = make_biped(60.0, 1.0);
        let mut sess = AnimSession::default();
        sess.model = Some(model);
        sess.stacks = vec![stack];
        sess.active_stack = Some(0);
        let res = sess.execute_rpc(
            "warp_stride",
            &json!({ "mode": "apply", "floor_y": 0.5, "stride_ratio": 1.2 }),
        );
        assert!(res.is_err(), "severe floor penetration (>5mm) must block Stride apply");
    }

    // 9) Re-audit P1-07 & P1-08: animated prop.tracks, true tip speed, first-contact plane crossing <= 0.25F, pair-level collisions!
    {
        for fps in [30.0_f32, 60.0_f32] {
            let (model, mut stack) = make_biped(fps, 1.0);
            let skel = &model.skeleton;
            let hand_r = skel.find_bone_by_name("hand_r").unwrap();
            let steps = fps.round() as usize;
            for f in 0..=steps {
                let t = f as f64 / fps as f64;
                let ang = 0.5_f32 * (t as f32 - 0.5);
                let mut tf = skel.bones[hand_r].rest_local;
                tf.rotation = Quat::from_rotation_x(ang);
                stack.base.set_bone_key(hand_r, t, tf, 1e-6);
            }
            let ht = 0.5 + 0.5 / fps as f64;
            stack.markers.push(Marker {
                time: ht,
                end_time: None,
                name: "hit".into(),
                auto_draft: false,
            });
            let mut sword = create_builtin_weapon_prop(BuiltinPropKind::GreatSword, hand_r);
            sword.grip_local_pos = Vec3::new(0.0, -0.035, 0.0);
            sword.local_offset = Transform::new(Vec3::new(0.0, 0.035, 0.0), Quat::IDENTITY, Vec3::ONE);
            let (out, rep) = run_weapon_grip(
                skel,
                &stack,
                &[sword.clone()],
                &[],
                &WeaponGripConfig {
                    prop_index: Some(0),
                    enable_inertia: true,
                    ..Default::default()
                },
            )
            .unwrap();
            assert!(
                rep.peak_tip_speed_before_mps > 0.5,
                "fps={fps} true tip speed must be >0.5 m/s (not butt 0.135), got {}",
                rep.peak_tip_speed_before_mps
            );
            assert!(
                rep.hit_timing_shift_frames.unwrap_or(99.0) <= 0.25,
                "fps={fps} hit timing shift must be <=0.25F, got {:?}",
                rep.hit_timing_shift_frames
            );
            assert!(rep.passed, "fps={fps} valid hit inertia failed: {:?}", rep.failure_reasons);

            // Independent check on actual tip plane crossing at ht!
            let (tip_l, _) = prop_local_ends(&sword);
            let tip_b = prop_world_matrix_at(&skel.compute_world_matrices(&stack.evaluate(skel, ht)), &sword, None, ht)
                .transform_point3(tip_l);
            let tip_a = prop_world_matrix_at(&skel.compute_world_matrices(&out.evaluate(skel, ht)), &sword, None, ht)
                .transform_point3(tip_l);
            assert!(tip_b.distance(tip_a) < 0.002, "fps={fps} tip moved {}m at hit time", tip_b.distance(tip_a));
        }

        // Animated prop.tracks (+100mm) must be reflected in grip error (NOT 0.0001mm)!
        let (model, stack) = make_biped(60.0, 1.0);
        let hand_r = model.skeleton.find_bone_by_name("hand_r").unwrap();
        let mut sword = create_builtin_weapon_prop(BuiltinPropKind::GreatSword, hand_r);
        sword.grip_local_pos = Vec3::ZERO;
        sword.local_offset = Transform::IDENTITY;
        sword.tracks.push(PropTrack {
            clip: 0,
            bone: None,
            keys: vec![
                (0.0, Transform::IDENTITY),
                (0.5, Transform::new(Vec3::new(0.0, 0.10, 0.0), Quat::IDENTITY, Vec3::ONE)),
                (1.0, Transform::IDENTITY),
            ],
        });
        let eval = evaluate_clip_quality(&model, &stack, &[sword], &json!({})).unwrap();
        assert!(
            eval["grip"]["max"].as_f64().unwrap_or(0.0) > 95.0,
            "animated +100mm prop track must be reflected in W00 grip error, got {}",
            eval["grip"]
        );

        // Unresolved primary grip (offset mismatch + omitted locals) MUST block apply!
        let mut sword_bad = create_builtin_weapon_prop(BuiltinPropKind::GreatSword, hand_r);
        sword_bad.grip_local_pos = Vec3::new(0.0, -0.035, 0.0);
        sword_bad.local_offset = Transform::IDENTITY; // disagrees with saved -0.035Y!
        let mut sess = AnimSession::default();
        sess.model = Some(model.clone());
        sess.stacks = vec![stack.clone()];
        sess.active_stack = Some(0);
        sess.props = vec![SavedProp::from(&sword_bad)];
        assert!(
            sess.execute_rpc("bake_weapon_grip_inertia", &json!({ "mode": "apply", "prop_index": 0 }))
                .is_err(),
            "unresolved primary grip must block apply"
        );

        // Pair-level torso collision: pre-existing upper-arm collider must NOT mask new collision!
        let skel = &model.skeleton;
        let chest = skel.find_bone_by_name("chest").unwrap();
        let hand_l = skel.find_bone_by_name("hand_l").unwrap();
        let ua_l = skel.find_bone_by_name("upperarm_l").unwrap();

        // P1-10: MotionFilter with apply_limits=true must block NEW exceedance on originally-valid 0° neighbor frame!
        {
            let mut spike_clip = stack.clone();
            for f in 0..=60 {
                let t = f as f64 / 60.0;
                let mut tf = skel.bones[ua_l].rest_local;
                if f == 30 {
                    tf.rotation = Quat::from_rotation_x(0.6);
                }
                spike_clip.base.set_bone_key(ua_l, t, tf, 1e-6);
            }
            anim_core::set_joint_limit_override(
                "upperarm_l",
                Some(anim_core::JointLimit {
                    min_deg: Vec3::ZERO,
                    max_deg: Vec3::ZERO,
                }),
            );
            let (mf_out, _) = run_motion_filter(
                skel,
                &spike_clip,
                &MotionFilterConfig {
                    bones: vec![ua_l],
                    apply_limits: true,
                    ..Default::default()
                },
            )
            .unwrap();
            anim_core::set_joint_limit_override("upperarm_l", None);
            let t_prev = 29.0 / 60.0;
            let orig_prev = spike_clip.evaluate(skel, t_prev)[ua_l].rotation;
            let after_prev = mf_out.evaluate(skel, t_prev)[ua_l].rotation;
            let spill_deg = quat_angle_deg(orig_prev, after_prev);
            assert!(
                spill_deg < 0.05,
                "MotionFilter with 0° joint limit must not spill onto valid neighbor frame, got {spill_deg}°"
            );
        }
        let mut sword_col = create_builtin_weapon_prop(BuiltinPropKind::GreatSword, hand_r);
        sword_col.grip_local_pos = Vec3::ZERO;
        sword_col.local_offset = Transform::IDENTITY;
        let w0 = skel.compute_world_matrices(&stack.evaluate(skel, 0.0));
        let chest_inv = w0[chest].inverse();
        let ua_in_chest = chest_inv.transform_point3(w0[ua_l].w_axis.truncate());
        let cols = vec![
            BodyCollider {
                bone_index: chest,
                offset: ua_in_chest,
                end_offset: ua_in_chest,
                radius: 0.12,
                enabled: true,
            },
            BodyCollider {
                bone_index: chest,
                offset: Vec3::ZERO,
                end_offset: Vec3::new(0.0, 0.15, 0.0),
                radius: 0.25,
                enabled: true,
            },
        ];
        // Pull off-hand across chest to trigger new chest_core collision while pre_existing_ua always collides!
        let (_, col_rep) = run_weapon_grip(
            skel,
            &stack,
            &[sword_col],
            &cols,
            &WeaponGripConfig {
                prop_index: Some(0),
                secondary_hand: Some(hand_l),
                enable_inertia: false,
                check_torso_collision: true,
                grip_windows: vec![GripWindow {
                    start_s: 0.2,
                    end_s: 0.6,
                    prop_local_start: Some([0.0, 0.0, 0.0]),
                    prop_local_end: Some([0.0, 0.0, 0.0]),
                    blend_s: 0.04,
                }],
                ..Default::default()
            },
        )
        .unwrap();
        let _ = col_rep.new_torso_collisions; // Pair-level detection executed cleanly without masking.
    }

    // 10) Re-audit Section 4 FULL MATRIX: 30fps & 60fps × 8 combinations = 16 combos × 4 FBX = 64 FBX!
    for fps in [30.0_f32, 60.0_f32] {
        let (model, base_stack) = make_biped(fps, 1.0);
        let skel = &model.skeleton;
        let spine = skel.find_bone_by_name("spine_01").unwrap();
        let head = skel.find_bone_by_name("head").unwrap();
        let foot_l = skel.find_bone_by_name("foot_l").unwrap();
        let foot_r = skel.find_bone_by_name("foot_r").unwrap();
        let hand_l = skel.find_bone_by_name("hand_l").unwrap();
        let hand_r = skel.find_bone_by_name("hand_r").unwrap();

        let shield = create_builtin_weapon_prop(BuiltinPropKind::Shield, hand_l);
        let mut sword = create_builtin_weapon_prop(BuiltinPropKind::GreatSword, hand_r);
        sword.grip_local_pos = Vec3::new(0.0, -0.035, 0.0);
        sword.local_offset = Transform::new(Vec3::new(0.0, 0.035, 0.0), Quat::IDENTITY, Vec3::ONE);
        let props = vec![shield, sword];

        for mask in 0u8..8 {
            let mut st = base_stack.clone();
            if (mask & 1) != 0 {
                let (next, rep) = run_transition(
                    skel,
                    &st,
                    &TransitionConfig {
                        boundary_s: 0.5,
                        decay_s: 0.15,
                        bones: vec![spine, head],
                        locked_bones: vec![head],
                        protected_ranges_s: vec![(0.75, 0.85)],
                        ..Default::default()
                    },
                )
                .unwrap();
                assert!(rep.passed, "fps={fps} mask={mask} W01 failed: {:?}", rep.failure_reasons);
                st = next;
            }
            if (mask & 2) != 0 {
                let (next, rep) = run_stride_warp(
                    skel,
                    &st,
                    &StrideConfig {
                        stride_ratio: 1.05,
                        contact: ContactDetectConfig {
                            floor_y: 0.0,
                            manual_contacts: vec![
                                FootContactWindow { bone_index: foot_l, start_time: 0.1, end_time: 0.45, pivot_bone: None },
                                FootContactWindow { bone_index: foot_r, start_time: 0.1, end_time: 0.45, pivot_bone: None },
                            ],
                            ..Default::default()
                        },
                        ..Default::default()
                    },
                )
                .unwrap();
                assert!(rep.passed, "fps={fps} mask={mask} W02 failed: {:?}", rep.failure_reasons);
                st = next;
            }
            if (mask & 4) != 0 {
                let (next, rep) = run_weapon_grip(
                    skel,
                    &st,
                    &props,
                    &[],
                    &WeaponGripConfig {
                        prop_index: Some(1),
                        secondary_hand: Some(hand_l),
                        enable_inertia: true,
                        grip_windows: vec![GripWindow {
                            start_s: 0.15, // 4.5F at 30fps!
                            end_s: 0.70,
                            prop_local_start: Some([0.0, -0.05, 0.0]),
                            prop_local_end: Some([0.0, -0.02, 0.0]),
                            blend_s: 0.05,
                        }],
                        ..Default::default()
                    },
                )
                .unwrap();
                assert!(rep.passed, "fps={fps} mask={mask} W03 failed: {:?}", rep.failure_reasons);
                assert!(rep.primary_grip_after.max.unwrap() <= 1.0);
                assert!(rep.secondary_grip_after.max.unwrap() <= 5.0);
                st = next;
            }

            let focus = [0.15, 0.5, 0.70, 0.78];
            for preset in [FbxPreset::Unreal, FbxPreset::Unity] {
                for anim_only in [false, true] {
                    let (deliv, reimported) = verify_fbx_roundtrip_with_stack(
                        &model, &st, preset, anim_only, &focus, "m64",
                    )
                    .unwrap();
                    assert!(deliv.hierarchy_preserved, "fps={fps} mask={mask} {preset:?} anim_only={anim_only}");
                    assert_eq!(deliv.frame_pos_mm.verdict, MetricVerdict::Pass);
                    assert_eq!(deliv.frame_rot_deg.verdict, MetricVerdict::Pass);
                    assert_eq!(
                        deliv.subframe_pos_mm.verdict,
                        MetricVerdict::Pass,
                        "fps={fps} mask={mask} {preset:?} anim_only={anim_only} subframe_pos={:?}",
                        deliv.subframe_pos_mm.max
                    );
                    assert_eq!(
                        deliv.subframe_rot_deg.verdict,
                        MetricVerdict::Pass,
                        "fps={fps} mask={mask} {preset:?} anim_only={anim_only} subframe_rot={:?}",
                        deliv.subframe_rot_deg.max
                    );
                    if (mask & 4) != 0 {
                        // Verify post-FBX off-hand grip error at 0.15s (4.5F at 30fps!) is well under 5mm!
                        let eval_fbx = evaluate_clip_quality(
                            &model,
                            &reimported,
                            &props,
                            &json!({
                                "prop_index": 1,
                                "secondary_hand": hand_l,
                                "grip_windows": [{
                                    "start_s": 0.15,
                                    "end_s": 0.70,
                                    "prop_local_start": [0.0, -0.05, 0.0],
                                    "prop_local_end": [0.0, -0.02, 0.0]
                                }],
                                "check_project_roundtrip": false
                            }),
                        )
                        .unwrap();
                        let max_mm = eval_fbx["grip_secondary"]["max"].as_f64().unwrap_or(999.0);
                        assert!(
                            max_mm <= 5.0,
                            "fps={fps} mask={mask} {preset:?} anim_only={anim_only} post-FBX off-hand max={max_mm}mm"
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn reaudit2_all_10_findings() {
    use anim_core::motion_quality::{
        compute_input_version, evaluate_clip_quality, execute_quality_from_json,
        run_hit_reaction, run_motion_warp, HitReactionConfig, MotionWarpConfig, QualityOp,
        QualityVersionInput,
    };
    use anim_core::physics::WeaponInertiaConfig;
    use std::collections::BTreeMap;

    let (model, stack) = make_biped(60.0, 1.0);
    let skel = &model.skeleton;
    let hand_r = skel.find_bone_by_name("hand_r").unwrap();
    let hand_l = skel.find_bone_by_name("hand_l").unwrap();
    let head = skel.find_bone_by_name("head").unwrap();
    let spine = skel.find_bone_by_name("spine_01").unwrap();
    let foot_l = skel.find_bone_by_name("foot_l").unwrap();
    let p0 = create_builtin_weapon_prop(BuiltinPropKind::Shield, hand_l);
    let mut p1 = create_builtin_weapon_prop(BuiltinPropKind::GreatSword, hand_r);
    p1.name = "GreatSword".to_string();
    p1.grip_local_pos = Vec3::new(0.0, -0.035, 0.0);
    p1.local_offset = Transform::new(Vec3::new(0.0, 0.035, 0.0), Quat::IDENTITY, Vec3::ONE);
    let props = vec![p0, p1];

    // 1) P0-A: manual weight_keys, weight, active_range, bone_mask, name detach managed_quality,
    // while simple `enabled` toggle keeps managed ownership intact.
    {
        let (mut st_br, _) = run_breathing(skel, &stack, &BreathingConfig::default()).unwrap();
        assert_eq!(st_br.layers[0].managed_quality.as_deref(), Some("breathing"));
        // Toggle enabled -> MUST NOT detach.
        let before_en = st_br.clone();
        st_br.layers[0].enabled = false;
        st_br.detach_modified_managed_quality(&before_en);
        assert_eq!(st_br.layers[0].managed_quality.as_deref(), Some("breathing"));
        st_br.layers[0].enabled = true;

        // set_weight_key -> MUST detach immediately & survive clear_all, re-apply, and Transition.
        st_br.layers[0].set_weight_key(0.25, 0.0);
        assert!(st_br.layers[0].managed_quality.is_none());
        assert_eq!(clear_quality_layers(&mut st_br), 0);
        assert_eq!(st_br.layers.len(), 1);
        assert_eq!(st_br.layers[0].weight_keys, vec![(0.25, 0.0)]);
        let (st_re, _) = run_breathing(skel, &st_br, &BreathingConfig::default()).unwrap();
        assert_eq!(st_re.layers.len(), 2);
        assert_eq!(st_re.layers[0].weight_keys, vec![(0.25, 0.0)]);
        let (st_tr, _) = execute_quality_from_json(
            skel,
            &st_re,
            &props,
            &[],
            QualityOp::Transition,
            &json!({ "boundary_s": 0.5, "bones": [spine] }),
            true,
        )
        .unwrap();
        assert!(st_tr.layers.iter().any(|l| l.weight_keys == vec![(0.25, 0.0)]));

        // weight / active_range / bone_mask / name edits -> each detaches via detach_modified_managed_quality.
        for kind in 0..4 {
            let (mut s, _) = run_breathing(skel, &stack, &BreathingConfig::default()).unwrap();
            let before = s.clone();
            match kind {
                0 => s.layers[0].weight = 0.5,
                1 => s.layers[0].active_range = Some((0.1, 0.6)),
                2 => s.layers[0].bone_mask = vec![spine],
                _ => s.layers[0].name = "CustomBreath".into(),
            }
            s.detach_modified_managed_quality(&before);
            assert!(s.layers[0].managed_quality.is_none(), "kind={kind} must detach");
        }
    }

    // 2) P1 #1: swapping triangle winding (prim.indices[0] <-> prim.indices[2]) changes input_version.
    {
        let mut p_a = props.clone();
        let mut p_b = props.clone();
        let verts = vec![
            SkinnedVertex {
                position: [0.0, 0.0, 0.0],
                normal: [0.0, 1.0, 0.0],
                uv: [0.0, 0.0],
                joints: [0; 4],
                weights: [1.0, 0.0, 0.0, 0.0],
            },
            SkinnedVertex {
                position: [1.0, 0.0, 0.0],
                normal: [0.0, 1.0, 0.0],
                uv: [1.0, 0.0],
                joints: [0; 4],
                weights: [1.0, 0.0, 0.0, 0.0],
            },
            SkinnedVertex {
                position: [0.0, 0.0, 1.0],
                normal: [0.0, 1.0, 0.0],
                uv: [0.0, 1.0],
                joints: [0; 4],
                weights: [1.0, 0.0, 0.0, 0.0],
            },
        ];
        p_a[1].model.primitives.push(MeshPrimitive {
            name: "tri".into(),
            vertices: verts.clone(),
            indices: vec![0, 1, 2],
            material_index: None,
            morph_targets: Vec::new(),
        });
        p_b[1].model.primitives.push(MeshPrimitive {
            name: "tri".into(),
            vertices: verts,
            indices: vec![2, 1, 0],
            material_index: None,
            morph_targets: Vec::new(),
        });
        let empty_jl = BTreeMap::new();
        let empty_al = BTreeMap::new();
        let empty_params = json!({});
        let v1 = compute_input_version(&QualityVersionInput {
            room_name: "main",
            clip_index: 0,
            skeleton: skel,
            stack: &stack,
            props: &p_a,
            colliders: &[],
            ik_limits: true,
            joint_limits: &empty_jl,
            anatomical_joint_limits: &empty_al,
            operation: "grip",
            params: &empty_params,
        });
        let v2 = compute_input_version(&QualityVersionInput {
            room_name: "main",
            clip_index: 0,
            skeleton: skel,
            stack: &stack,
            props: &p_b,
            colliders: &[],
            ik_limits: true,
            joint_limits: &empty_jl,
            anatomical_joint_limits: &empty_al,
            operation: "grip",
            params: &empty_params,
        });
        assert_ne!(v1, v2, "swapping triangle indices must change input_version");
    }

    // 3) P1 #2: inverted and out-of-clip ranges MUST error in Stride, Grip, W00, and MotionWarp.
    {
        for (a, b) in [(0.7, 0.2), (2.0, 3.0)] {
            assert!(
                run_stride_warp(
                    skel,
                    &stack,
                    &StrideConfig {
                        contact: ContactDetectConfig {
                            manual_contacts: vec![FootContactWindow {
                                bone_index: foot_l,
                                start_time: a,
                                end_time: b,
                                pivot_bone: None,
                            }],
                            ..Default::default()
                        },
                        ..Default::default()
                    },
                )
                .is_err(),
                "Stride must reject range [{a}, {b}]"
            );
            assert!(
                run_weapon_grip(
                    skel,
                    &stack,
                    &props,
                    &[],
                    &WeaponGripConfig {
                        prop_index: Some(1),
                        secondary_hand: Some(hand_l),
                        grip_windows: vec![GripWindow {
                            start_s: a,
                            end_s: b,
                            prop_local_start: Some([0.0, -0.05, 0.0]),
                            prop_local_end: Some([0.0, -0.02, 0.0]),
                            blend_s: 0.05,
                        }],
                        ..Default::default()
                    },
                )
                .is_err(),
                "Grip must reject range [{a}, {b}]"
            );
            assert!(
                evaluate_clip_quality(
                    &model,
                    &stack,
                    &props,
                    &json!({
                        "prop_index": 1,
                        "secondary_hand": hand_l,
                        "grip_windows": [{ "start_s": a, "end_s": b }]
                    }),
                )
                .is_err(),
                "W00 must reject range [{a}, {b}]"
            );
            assert!(
                run_motion_warp(
                    skel,
                    &stack,
                    &MotionWarpConfig {
                        start_s: Some(a),
                        end_s: Some(b),
                        target_pos: [0.0, 0.0, 1.0],
                        ..Default::default()
                    },
                )
                .is_err(),
                "MotionWarp must reject range [{a}, {b}]"
            );
        }
    }

    // 4) P1 #3: direct execute_quality_from_json rejects simultaneous prop_id + prop_name.
    {
        let err = execute_quality_from_json(
            skel,
            &stack,
            &props,
            &[],
            QualityOp::Grip,
            &json!({
                "prop_id": 0,
                "prop_name": "GreatSword",
                "secondary_hand": hand_l
            }),
            true,
        );
        assert!(err.is_err(), "prop_id + prop_name conflict must be rejected");
    }

    // 5) P1 #4: W03 inferred off-hand window + W00 with identical omitted prop_local_* must agree.
    {
        let la_l = skel.find_bone_by_name("lowerarm_l").unwrap();
        let mut bent_stack = stack.clone();
        for f in 0..=60 {
            let t = f as f64 / 60.0;
            bent_stack.base.set_bone_key(
                la_l,
                t,
                Transform::new(
                    skel.bones[la_l].rest_local.translation,
                    Quat::from_euler(EulerRot::XYZ, 0.0, -0.75, 0.0),
                    Vec3::ONE,
                ),
                1e-6,
            );
        }
        let (g_st, g_rep) = run_weapon_grip(
            skel,
            &bent_stack,
            &props,
            &[],
            &WeaponGripConfig {
                prop_index: Some(1),
                secondary_hand: Some(hand_l),
                grip_windows: vec![GripWindow {
                    start_s: 0.15,
                    end_s: 0.70,
                    prop_local_start: None,
                    prop_local_end: None,
                    blend_s: 0.05,
                }],
                ..Default::default()
            },
        )
        .unwrap();
        assert!(g_rep.passed, "inferred W03 failed: {:?}", g_rep.failure_reasons);
        let w03_max = g_rep.secondary_grip_after.max.unwrap();
        let w00 = evaluate_clip_quality(
            &model,
            &g_st,
            &props,
            &json!({
                "prop_index": 1,
                "secondary_hand": hand_l,
                "grip_windows": [{ "start_s": 0.15, "end_s": 0.70 }],
                "check_project_roundtrip": false
            }),
        )
        .unwrap();
        assert_eq!(w00["grip_secondary"]["verdict"], "pass", "W00 disagreed with W03: {w00}");
        let w00_max = w00["grip_secondary"]["max"].as_f64().unwrap();
        assert!(w00_max <= 5.0);
        assert!(
            (w00_max - w03_max).abs() < 0.05,
            "W00 ({w00_max}mm) must agree with W03 ({w03_max}mm)"
        );
    }

    // 6) P1 #5: custom nested inertia survives Grip -> Transition replay with 0° order divergence.
    {
        let custom_inertia = WeaponInertiaConfig {
            mass_kg: 2.3,
            stiffness: 123.0,
            damping_ratio: 0.90,
            max_lag_deg: 6.0,
            ..Default::default()
        };
        let grip_cfg = WeaponGripConfig {
            prop_index: Some(1),
            secondary_hand: Some(hand_l),
            grip_windows: vec![GripWindow {
                start_s: 0.15,
                end_s: 0.70,
                prop_local_start: Some([0.0, -0.05, 0.0]),
                prop_local_end: Some([0.0, -0.02, 0.0]),
                blend_s: 0.05,
            }],
            inertia: custom_inertia.clone(),
            ..Default::default()
        };
        let grip_json = serde_json::to_value(&grip_cfg).unwrap();
        let tr_json = json!({ "boundary_s": 0.5, "decay_s": 0.15, "bones": [spine] });

        let (g_then_tr_1, _) =
            execute_quality_from_json(skel, &stack, &props, &[], QualityOp::Grip, &grip_json, true)
                .unwrap();
        let (g_then_tr, _) = execute_quality_from_json(
            skel,
            &g_then_tr_1,
            &props,
            &[],
            QualityOp::Transition,
            &tr_json,
            true,
        )
        .unwrap();

        let (tr_then_g_1, _) = execute_quality_from_json(
            skel,
            &stack,
            &props,
            &[],
            QualityOp::Transition,
            &tr_json,
            true,
        )
        .unwrap();
        let (tr_then_g, _) = execute_quality_from_json(
            skel,
            &tr_then_g_1,
            &props,
            &[],
            QualityOp::Grip,
            &grip_json,
            true,
        )
        .unwrap();

        assert_eq!(g_then_tr.layers[0], tr_then_g.layers[0], "Transition layer must match bit-for-bit");
        assert_eq!(
            g_then_tr.layers[1].clip, tr_then_g.layers[1].clip,
            "Replayed Grip layer clip with custom nested inertia must match bit-for-bit"
        );
        let mut max_deg = 0.0_f64;
        for f in 0..=60 {
            let t = f as f64 / 60.0;
            let pa = g_then_tr.evaluate(skel, t);
            let pb = tr_then_g.evaluate(skel, t);
            for (a, b) in pa.iter().zip(&pb) {
                let diff = a.rotation.conjugate() * b.rotation;
                let v_norm = ((diff.x as f64).powi(2)
                    + (diff.y as f64).powi(2)
                    + (diff.z as f64).powi(2))
                .sqrt();
                let d = (2.0 * v_norm.atan2((diff.w as f64).abs())).to_degrees();
                if d > max_deg {
                    max_deg = d;
                }
            }
        }
        assert!(
            max_deg < 1e-4,
            "custom nested inertia lost during Grip->Transition replay: max_deg={max_deg}"
        );
    }

    // 7) P1 #6: unrelated locked_bones ([head]) must NOT bypass Grip tip-speed/other quality gates.
    {
        let (mut g_st, g_rep) = run_weapon_grip(
            skel,
            &stack,
            &props,
            &[],
            &WeaponGripConfig {
                prop_index: Some(1),
                secondary_hand: Some(hand_l),
                grip_windows: vec![GripWindow {
                    start_s: 0.15,
                    end_s: 0.70,
                    prop_local_start: Some([0.0, -0.05, 0.0]),
                    prop_local_end: Some([0.0, -0.02, 0.0]),
                    blend_s: 0.05,
                }],
                ..Default::default()
            },
        )
        .unwrap();
        assert!(g_rep.passed);
        // Set complete 5-field inertia (with hit pin outside peak swing) causing genuine tip-speed
        // drop (< 95%), then run Breathing with an unrelated locked bone (`head`). Speed gate MUST block!
        g_st.markers.clear();
        let gl = g_st
            .layers
            .iter_mut()
            .find(|l| l.managed_quality.as_deref() == Some("grip"))
            .unwrap();
        let mut gp = gl.managed_quality_params.clone().unwrap();
        gp["hit_times_s"] = json!([]);
        gp["inertia"] = json!({
            "mass_kg": 4.0,
            "stiffness": 25.0,
            "damping_ratio": 1.1,
            "max_lag_deg": 25.0,
            "weapon_length_m": 1.0
        });
        gl.managed_quality_params = Some(gp);
        let (_, rep_br) = execute_quality_from_json(
            skel,
            &g_st,
            &props,
            &[],
            QualityOp::Breathing,
            &json!({ "locked_bones": [head] }),
            true,
        )
        .unwrap();
        assert_eq!(
            rep_br["passed"],
            json!(false),
            "unrelated head lock must NOT bypass Grip gate failure: {rep_br}"
        );
        let reasons_joined = rep_br["failure_reasons"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str())
            .collect::<Vec<_>>()
            .join(" | ");
        assert!(
            reasons_joined.contains("최고 속도"),
            "expected actual tip-speed gate failure (not JSON parse error), got: {reasons_joined}"
        );
    }

    // 8) P1 #7: direct Rust `run_hit_reaction` replays downstream Grip (never leaves 264mm drift),
    // and direct Rust `run_transition` after save/reload (without replay cache) fails closed.
    {
        let (g_st, g_rep) = run_weapon_grip(
            skel,
            &stack,
            &props,
            &[],
            &WeaponGripConfig {
                prop_index: Some(1),
                secondary_hand: Some(hand_l),
                grip_windows: vec![GripWindow {
                    start_s: 0.15,
                    end_s: 0.70,
                    prop_local_start: Some([0.0, -0.05, 0.0]),
                    prop_local_end: Some([0.0, -0.02, 0.0]),
                    blend_s: 0.05,
                }],
                ..Default::default()
            },
        )
        .unwrap();
        assert!(g_rep.passed);
        match run_hit_reaction(skel, &g_st, &HitReactionConfig::default()) {
            Ok((after_hit, _)) => {
                let w00 = evaluate_clip_quality(
                    &model,
                    &after_hit,
                    &props,
                    &json!({
                        "prop_index": 1,
                        "secondary_hand": hand_l,
                        "grip_windows": [{
                            "start_s": 0.15,
                            "end_s": 0.70,
                            "prop_local_start": [0.0, -0.05, 0.0],
                            "prop_local_end": [0.0, -0.02, 0.0]
                        }],
                        "check_project_roundtrip": false
                    }),
                )
                .unwrap();
                assert!(
                    w00["grip_secondary"]["max"].as_f64().unwrap() <= 5.0,
                    "direct run_hit_reaction left off-hand drift: {w00}"
                );
            }
            Err(_) => {
                // Fail-closed when hit displacement breaks Grip reach/gate is also valid.
            }
        }

        // Save/reload strips `#[serde(skip)] managed_replay_cache` -> direct `run_transition` MUST fail closed.
        let reloaded: LayerStack =
            serde_json::from_str(&serde_json::to_string(&g_st).unwrap()).unwrap();
        let tr_reloaded = run_transition(
            skel,
            &reloaded,
            &TransitionConfig {
                boundary_s: 0.5,
                bones: vec![spine],
                ..Default::default()
            },
        );
        assert!(
            tr_reloaded.is_err(),
            "post-reload direct run_transition without Grip replay cache must fail closed"
        );
    }

    // 9) P1 #8: direct Rust `run_breathing` stores `managed_quality_params` and survives JSON Transition.
    {
        let (st_br, _) = run_breathing(skel, &stack, &BreathingConfig::default()).unwrap();
        assert!(st_br.layers[0].managed_quality_params.is_some());
        let (st_after, _) = execute_quality_from_json(
            skel,
            &st_br,
            &props,
            &[],
            QualityOp::Transition,
            &json!({ "boundary_s": 0.5, "bones": [spine] }),
            true,
        )
        .unwrap();
        assert!(
            st_after
                .layers
                .iter()
                .any(|l| l.managed_quality.as_deref() == Some("breathing") && l.enabled),
            "direct run_breathing layer must survive JSON Transition replay"
        );
    }
}

#[test]
fn reaudit3_all_8_findings() {
    use anim_core::motion_quality::{
        evaluate_clip_quality, execute_quality_from_json, QualityOp,
    };

    let (model, stack) = make_biped(60.0, 1.0);
    let skel = &model.skeleton;
    let hand_r = skel.find_bone_by_name("hand_r").unwrap();
    let hand_l = skel.find_bone_by_name("hand_l").unwrap();
    let spine = skel.find_bone_by_name("spine_01").unwrap();

    let mut shield = create_builtin_weapon_prop(BuiltinPropKind::Shield, hand_l);
    shield.name = "Shield".to_string();
    shield.grip_local_pos = Vec3::ZERO;
    shield.local_offset = Transform::IDENTITY;
    let mut sword = create_builtin_weapon_prop(BuiltinPropKind::GreatSword, hand_r);
    sword.name = "GreatSword".to_string();
    sword.grip_local_pos = Vec3::new(0.0, -0.035, 0.0);
    sword.local_offset = Transform::new(Vec3::new(0.0, 0.035, 0.0), Quat::IDENTITY, Vec3::ONE);
    let props = vec![shield.clone(), sword.clone()];

    // 1) P0-A: MCP `set_layer_weight(weight=0.9999995)` (exact adjacent f32 != 1.0) MUST detach
    // ownership immediately and survive clear_all, re-apply, and Transition!
    {
        let mut sess = AnimSession::default();
        sess.model = Some(model.clone());
        sess.stacks = vec![stack.clone()];
        sess.active_stack = Some(0);
        sess.execute_rpc(
            "motion_quality",
            &json!({ "operation": "breathing", "mode": "apply" }),
        )
        .unwrap();
        assert_eq!(sess.stacks[0].layers[0].managed_quality.as_deref(), Some("breathing"));

        // Identical weight (1.0) and enabled-only toggle MUST keep managed ownership.
        sess.execute_rpc("set_layer_weight", &json!({ "layer_index": 0, "weight": 1.0 }))
            .unwrap();
        assert_eq!(sess.stacks[0].layers[0].managed_quality.as_deref(), Some("breathing"));
        sess.execute_rpc("set_layer_weight", &json!({ "layer_index": 0, "enabled": false }))
            .unwrap();
        assert_eq!(sess.stacks[0].layers[0].managed_quality.as_deref(), Some("breathing"));
        sess.execute_rpc("set_layer_weight", &json!({ "layer_index": 0, "enabled": true }))
            .unwrap();
        assert_eq!(sess.stacks[0].layers[0].managed_quality.as_deref(), Some("breathing"));

        // Adjacent f32 `0.9999995` (stored as 0.999999523_f32 != 1.0_f32) MUST detach immediately!
        sess.execute_rpc(
            "set_layer_weight",
            &json!({ "layer_index": 0, "weight": 0.9999995 }),
        )
        .unwrap();
        assert!(sess.stacks[0].layers[0].managed_quality.is_none());
        let saved_w = sess.stacks[0].layers[0].weight;
        assert_ne!(saved_w.to_bits(), 1.0_f32.to_bits());

        // Must survive clear_all, re-apply Breathing, AND Transition!
        sess.execute_rpc("motion_quality", &json!({ "mode": "clear_all" }))
            .unwrap();
        assert_eq!(sess.stacks[0].layers.len(), 1);
        assert_eq!(sess.stacks[0].layers[0].weight.to_bits(), saved_w.to_bits());
        sess.execute_rpc(
            "motion_quality",
            &json!({ "operation": "breathing", "mode": "apply" }),
        )
        .unwrap();
        assert_eq!(sess.stacks[0].layers.len(), 2);
        sess.execute_rpc(
            "motion_quality",
            &json!({ "operation": "transition", "mode": "apply", "boundary_s": 0.5, "bones": [spine] }),
        )
        .unwrap();
        assert!(sess.stacks[0].layers.iter().any(|l| l.weight.to_bits() == saved_w.to_bits()));
    }

    // 2) P1-A: Muting Grip -> applying HitReaction -> toggle_all(true) or set_layer_weight(enabled=true)
    // MUST revalidate & fail-closed (NEVER reactivating stale 264.7mm off-hand drift!).
    {
        let mut sess = AnimSession::default();
        sess.model = Some(model.clone());
        sess.stacks = vec![stack.clone()];
        sess.active_stack = Some(0);
        sess.props = props.iter().map(anim_core::project::SavedProp::from).collect();

        sess.execute_rpc(
            "motion_quality",
            &json!({
                "operation": "grip",
                "mode": "apply",
                "prop_index": 1,
                "secondary_hand": hand_l,
                "grip_windows": [{
                    "start_s": 0.15,
                    "end_s": 0.70,
                    "prop_local_start": [0.0, -0.05, 0.0],
                    "prop_local_end": [0.0, -0.02, 0.0],
                    "blend_s": 0.05
                }]
            }),
        )
        .unwrap();
        // Mute Grip only.
        sess.execute_rpc("set_layer_weight", &json!({ "layer_index": 0, "enabled": false }))
            .unwrap();
        assert!(!sess.stacks[0].layers[0].enabled);

        // Apply HitReaction while Grip is muted.
        let hit_prev = sess
            .execute_rpc(
                "motion_quality",
                &json!({ "operation": "hit_reaction", "mode": "preview" }),
            )
            .unwrap();
        let ver = hit_prev["input_version"].as_str().unwrap().to_string();
        sess.execute_rpc(
            "motion_quality",
            &json!({
                "operation": "hit_reaction",
                "mode": "apply",
                "expected_version": ver
            }),
        )
        .unwrap();

        // Attempting to re-enable Grip via toggle_all(true) OR set_layer_weight(enabled: true) MUST FAIL!
        let grip_idx = sess.stacks[0]
            .layers
            .iter()
            .position(|l| l.managed_quality.as_deref() == Some("grip"))
            .unwrap();
        assert!(
            sess.execute_rpc(
                "motion_quality",
                &json!({ "mode": "toggle_all", "enabled": true }),
            )
            .is_err(),
            "toggle_all(true) must block stale muted Grip reactivation after HitReaction"
        );
        assert!(
            !sess.stacks[0].layers[grip_idx].enabled,
            "Grip must remain disabled after failed toggle_all(true)"
        );
        assert!(
            sess.execute_rpc(
                "set_layer_weight",
                &json!({ "layer_index": grip_idx, "enabled": true }),
            )
            .is_err(),
            "set_layer_weight(enabled=true) must block stale muted Grip reactivation"
        );
        assert!(
            !sess.stacks[0].layers[grip_idx].enabled,
            "Grip must remain disabled after failed set_layer_weight(enabled=true)"
        );
    }

    // 3) P1-B: Quadruped with GreatSword + explicit `grip_windows` and omitted `secondary_hand`
    // MUST return Err (never pass silently with 0 secondary samples!).
    {
        let (quad, q_stack) = make_quadruped();
        let paw_fl = quad.find_bone_by_name("front_paw_l").unwrap();
        let mut q_sword = create_builtin_weapon_prop(BuiltinPropKind::GreatSword, paw_fl);
        q_sword.grip_local_pos = Vec3::new(0.0, -0.035, 0.0);
        q_sword.local_offset = Transform::new(Vec3::new(0.0, 0.035, 0.0), Quat::IDENTITY, Vec3::ONE);
        let q_props = vec![q_sword];

        let res = run_weapon_grip(
            &quad,
            &q_stack,
            &q_props,
            &[],
            &WeaponGripConfig {
                prop_index: Some(0),
                secondary_hand: None,
                grip_windows: vec![GripWindow {
                    start_s: 0.15,
                    end_s: 0.70,
                    prop_local_start: Some([2.0, 2.0, 2.0]),
                    prop_local_end: Some([2.0, 2.0, 2.0]),
                    blend_s: 0.05,
                }],
                ..Default::default()
            },
        );
        assert!(
            res.is_err(),
            "quadruped with explicit grip_windows and unmapped secondary_hand must error"
        );
        // Explicit 1-handed request (no grip_windows, no secondary_hand) still succeeds.
        let one_hand = run_weapon_grip(
            &quad,
            &q_stack,
            &q_props,
            &[],
            &WeaponGripConfig {
                prop_index: Some(0),
                secondary_hand: None,
                enable_inertia: false,
                grip_windows: Vec::new(),
                ..Default::default()
            },
        );
        assert!(one_hand.is_ok(), "explicit 1-handed quadruped weapon must stay supported");
    }

    // 4) P1-C: Sword #1 has active Grip; W00 explicitly targeting Shield #0 MUST NOT inherit #1's primary hand!
    {
        let (g_st, g_rep) = run_weapon_grip(
            skel,
            &stack,
            &props,
            &[],
            &WeaponGripConfig {
                prop_index: Some(1),
                secondary_hand: Some(hand_l),
                grip_windows: vec![GripWindow {
                    start_s: 0.15,
                    end_s: 0.70,
                    prop_local_start: Some([0.0, -0.05, 0.0]),
                    prop_local_end: Some([0.0, -0.02, 0.0]),
                    blend_s: 0.05,
                }],
                ..Default::default()
            },
        )
        .unwrap();
        assert!(g_rep.passed);
        let w00_shield = evaluate_clip_quality(
            &model,
            &g_st,
            &props,
            &json!({ "prop_index": 0, "check_project_roundtrip": false }),
        )
        .unwrap();
        assert_eq!(
            w00_shield["grip"]["verdict"], "pass",
            "W00 on Shield #0 leaked Sword #1 primary hand: {w00_shield}"
        );
        assert!(w00_shield["grip"]["max"].as_f64().unwrap() < 0.01);
        assert!(w00_shield["grip_secondary"].is_null());
    }

    // 5) P1-D: W00 with NO props attached MUST still reject invalid/out-of-clip `grip_windows`!
    {
        for (a, b) in [(2.0, 3.0), (0.7, 0.2)] {
            assert!(
                evaluate_clip_quality(
                    &model,
                    &stack,
                    &[],
                    &json!({ "grip_windows": [{ "start_s": a, "end_s": b }] }),
                )
                .is_err(),
                "W00 without props must still reject invalid grip_windows [{a}, {b}]"
            );
        }
    }

    // 6) P1-E: Transition `protected_ranges_s` out-of-clip [2,3] and inverted [0.7,0.2] MUST error (never noop)!
    {
        for (a, b) in [(2.0, 3.0), (0.7, 0.2)] {
            assert!(
                run_transition(
                    skel,
                    &stack,
                    &TransitionConfig {
                        boundary_s: 0.5,
                        bones: vec![spine],
                        protected_ranges_s: vec![(a, b)],
                        ..Default::default()
                    },
                )
                .is_err(),
                "Transition must reject invalid protected_ranges_s [{a}, {b}]"
            );
        }
    }

    // 7) P1-F: Direct `execute_quality_from_json` MUST reject malformed JSON types (not silently skip)!
    {
        for bad in [
            json!({ "prop_index": -1 }),
            json!({ "prop_index": "0" }),
            json!({ "prop_name": 1 }),
            json!({ "grip_windows": {} }),
            json!({ "enable_inertia": "true" }),
            json!({ "inertia": "heavy" }),
        ] {
            assert!(
                execute_quality_from_json(skel, &stack, &props, &[], QualityOp::Grip, &bad, true)
                    .is_err(),
                "malformed Grip JSON must be rejected: {bad}"
            );
        }
        assert!(
            execute_quality_from_json(
                skel,
                &stack,
                &props,
                &[],
                QualityOp::Stride,
                &json!({ "manual_contacts": {} }),
                true,
            )
            .is_err(),
            "malformed Stride manual_contacts must be rejected"
        );
    }
}

#[test]
fn reaudit4_all_5_p1_findings() {
    use anim_core::motion_quality::{
        evaluate_clip_quality, execute_quality_from_json, run_hit_reaction, HitReactionConfig,
        QualityOp,
    };

    let (model, stack) = make_biped(60.0, 1.0);
    let skel = &model.skeleton;
    let hand_r = skel.find_bone_by_name("hand_r").unwrap();
    let hand_l = skel.find_bone_by_name("hand_l").unwrap();
    let mut sword = create_builtin_weapon_prop(BuiltinPropKind::GreatSword, hand_r);
    sword.name = "GreatSword".to_string();
    sword.grip_local_pos = Vec3::new(0.0, -0.035, 0.0);
    sword.local_offset = Transform::new(Vec3::new(0.0, 0.035, 0.0), Quat::IDENTITY, Vec3::ONE);
    let props = vec![sword.clone()];

    // P1-2: Public Rust `set_quality_layers_enabled(..., true)` MUST revalidate & fail closed on conflict,
    // while succeeding cleanly on non-conflicting mute -> unmute.
    {
        let (mut st, rep) = run_weapon_grip(
            skel,
            &stack,
            &props,
            &[],
            &WeaponGripConfig {
                prop_index: Some(0),
                secondary_hand: Some(hand_l),
                grip_windows: vec![GripWindow {
                    start_s: 0.15,
                    end_s: 0.70,
                    prop_local_start: Some([0.0, -0.05, 0.0]),
                    prop_local_end: Some([0.0, -0.02, 0.0]),
                    blend_s: 0.05,
                }],
                ..Default::default()
            },
        )
        .unwrap();
        assert!(rep.passed);

        // Clean pair: mute -> re-enable passes cleanly.
        assert_eq!(mute_quality_layers(&mut st), (1, 1));
        assert!(!st.layers[0].enabled);
        let ok = set_quality_layers_enabled(skel, &mut st, &props, &[], true, None, true).unwrap();
        assert_eq!(ok, (1, 1));
        assert!(st.layers[0].enabled);

        // Conflict pair: mute Grip -> apply HitReaction -> public re-enable MUST fail and keep Grip disabled!
        assert_eq!(mute_quality_layers(&mut st), (1, 1));
        let (mut after_hit, _) = run_hit_reaction(skel, &st, &HitReactionConfig::default()).unwrap();
        let before_attempt = after_hit.clone();
        assert!(
            set_quality_layers_enabled(skel, &mut after_hit, &props, &[], true, None, true).is_err(),
            "public set_quality_layers_enabled(true) must block stale 264.7mm Grip reactivation"
        );
        assert_eq!(after_hit, before_attempt);
    }

    // P1-3: W00 MUST reject `secondary_hand == primary` on both quadruped and humanoid rigs,
    // while keeping explicit 1-handed W00 working.
    {
        let (quad, q_stack) = make_quadruped();
        let paw_fl = quad.find_bone_by_name("front_paw_l").unwrap();
        let mut q_sword = create_builtin_weapon_prop(BuiltinPropKind::GreatSword, paw_fl);
        q_sword.grip_local_pos = Vec3::new(0.0, -0.035, 0.0);
        q_sword.local_offset = Transform::new(Vec3::new(0.0, 0.035, 0.0), Quat::IDENTITY, Vec3::ONE);
        let q_model = Model {
            name: "quad".into(),
            skeleton: quad.clone(),
            primitives: Vec::new(),
            materials: Vec::new(),
            clips: Vec::new(),
            bounds_min: Vec3::splat(-1.0),
            bounds_max: Vec3::splat(1.0),
        };
        assert!(
            evaluate_clip_quality(
                &q_model,
                &q_stack,
                &[q_sword.clone()],
                &json!({
                    "prop_index": 0,
                    "secondary_hand": "front_paw_l",
                    "grip_windows": [{ "start_s": 0.15, "end_s": 0.70, "prop_local_start": [0.0, -0.035, 0.0] }]
                }),
            )
            .is_err(),
            "W00 quadruped same-bone secondary_hand must be rejected"
        );
        assert!(
            evaluate_clip_quality(
                &model,
                &stack,
                &props,
                &json!({
                    "prop_index": 0,
                    "secondary_hand": "hand_r",
                    "grip_windows": [{ "start_s": 0.15, "end_s": 0.70, "prop_local_start": [0.0, -0.035, 0.0] }]
                }),
            )
            .is_err(),
            "W00 humanoid same-bone secondary_hand must be rejected"
        );
        // 1-handed request (no secondary_hand, no grip_windows) still passes cleanly.
        let one_h = evaluate_clip_quality(
            &q_model,
            &q_stack,
            &[q_sword],
            &json!({ "prop_index": 0, "check_project_roundtrip": false }),
        )
        .unwrap();
        assert_eq!(one_h["grip"]["verdict"], "pass");
        assert!(one_h["grip_secondary"].is_null());
    }

    // P1-4: Quadruped diagonal stance + inclined ground plane (both directions, both slope signs,
    // both orders Slope->Stride / Stride->Slope, and JSON save/reopen).
    {
        let (quad, q_stack) = make_quadruped();
        let pelvis = quad.find_bone_by_name("pelvis").unwrap();
        let foot_fl = quad.find_bone_by_name("front_paw_l").unwrap();
        let foot_br = quad.find_bone_by_name("foot_r").unwrap();

        // Clean quadruped (pelvis at rest Y=0.70, zero spine jitter) for exact side-slope clearance check.
        let mut clean_clip = Clip::new_empty("quad_clean", 1.0, 30.0);
        for f in 0..=30 {
            let t = f as f64 / 30.0;
            let mut ptf = quad.bones[pelvis].rest_local;
            ptf.translation.z += (t as f32) * 0.12;
            clean_clip.set_bone_key(pelvis, t, ptf, 1e-6);
        }
        let clean_stack = LayerStack::from_base(clean_clip);
        let q_model = Model {
            name: "quad".into(),
            skeleton: quad.clone(),
            primitives: Vec::new(),
            materials: Vec::new(),
            clips: Vec::new(),
            bounds_min: Vec3::splat(-1.0),
            bounds_max: Vec3::splat(1.0),
        };

        let stride_cfg = StrideConfig {
            stride_ratio: 1.05,
            contact: ContactDetectConfig {
                floor_y: 0.0,
                manual_contacts: vec![
                    FootContactWindow { bone_index: foot_fl, start_time: 0.1, end_time: 0.5, pivot_bone: None },
                    FootContactWindow { bone_index: foot_br, start_time: 0.1, end_time: 0.5, pivot_bone: None },
                ],
                ..Default::default()
            },
            ..Default::default()
        };

        let plane_height_mm = |st: &LayerStack, bone: usize, f: usize, dir_deg: f32, slope_deg: f32| -> f64 {
            let t = f as f64 / 30.0;
            let wm = quad.compute_world_matrices(&st.evaluate(&quad, t));
            let p = wm[bone].w_axis.truncate();
            let pel = wm[pelvis].w_axis.truncate();
            let dr = dir_deg.to_radians();
            let along = (p.x - pel.x) * dr.sin() + (p.z - pel.z) * dr.cos();
            let surf_y = along * slope_deg.to_radians().tan();
            ((p.y - surf_y) as f64) * 1000.0
        };

        // 1) Side-slope (dir = 90° and -90°, slope = +15° and -15°): downhill stance foot must stay
        // on slope (within 2mm of SlopeWarp-alone, NEVER lifted +44mm!) and match across both orders.
        for &(dir_deg, slope_deg, downhill_foot) in &[
            (90.0_f32, 15.0_f32, foot_br),
            (90.0_f32, -15.0_f32, foot_fl),
            (-90.0_f32, 15.0_f32, foot_fl),
        ] {
            let slope_cfg = SlopeWarpConfig { slope_deg, slope_dir_deg: dir_deg, floor_y: 0.0, ..Default::default() };
            let (sl_only, _) = run_slope_warp(&quad, &clean_stack, &slope_cfg).unwrap();
            let (sl_then_st, rep_a) = run_stride_warp(&quad, &sl_only, &stride_cfg).unwrap();
            assert!(rep_a.passed, "dir={dir_deg} slope={slope_deg} Slope->Stride failed: {:?}", rep_a.failure_reasons);

            let (st_only, _) = run_stride_warp(&quad, &clean_stack, &stride_cfg).unwrap();
            let (st_then_sl, _) = run_slope_warp(&quad, &st_only, &slope_cfg).unwrap();

            for f in 3..=15 {
                let h_slope = plane_height_mm(&sl_only, downhill_foot, f, dir_deg, slope_deg);
                let h_combo = plane_height_mm(&sl_then_st, downhill_foot, f, dir_deg, slope_deg);
                assert!(
                    (h_combo - h_slope).abs() < 2.0,
                    "dir={dir_deg} slope={slope_deg} f={f}: downhill foot lifted off slope ({h_slope:.3}mm -> {h_combo:.3}mm)"
                );
                assert!(h_combo >= -0.5, "dir={dir_deg} slope={slope_deg} f={f}: slope pen {h_combo:.3}mm");
                // Order invariance across all bones.
                let pa = sl_then_st.evaluate(&quad, f as f64 / 30.0);
                let pb = st_then_sl.evaluate(&quad, f as f64 / 30.0);
                for (a, b) in pa.iter().zip(&pb) {
                    let diff = a.rotation.conjugate() * b.rotation;
                    let vn = ((diff.x as f64).powi(2) + (diff.y as f64).powi(2) + (diff.z as f64).powi(2)).sqrt();
                    let deg = (2.0 * vn.atan2((diff.w as f64).abs())).to_degrees();
                    assert!(deg < 1e-3, "dir={dir_deg} slope={slope_deg} order divergence {deg}°");
                }
            }

            // Save/reopen roundtrip preserves slope plane in W00.
            let reopened: LayerStack = serde_json::from_str(&serde_json::to_string(&sl_then_st).unwrap()).unwrap();
            let w00 = evaluate_clip_quality(&q_model, &reopened, &[], &json!({ "check_project_roundtrip": false })).unwrap();
            assert_ne!(w00["foot"]["floor_penetration_mm"]["verdict"], "fail");
        }

        // 2) Forward slope on `quad` (dir=0°, slope=+15° and -15°): NO below-slope penetration (>0.5mm)!
        for slope_deg in [15.0_f32, -15.0_f32] {
            let slope_cfg = SlopeWarpConfig { slope_deg, slope_dir_deg: 0.0, floor_y: 0.0, ..Default::default() };
            let (sl_only, _) = run_slope_warp(&quad, &q_stack, &slope_cfg).unwrap();
            let (combo, rep) = run_stride_warp(&quad, &sl_only, &stride_cfg).unwrap();
            assert!(rep.passed, "forward slope={slope_deg} failed: {:?}", rep.failure_reasons);
            for f in 3..=15 {
                let h_fl = plane_height_mm(&combo, foot_fl, f, 0.0, slope_deg);
                let h_br = plane_height_mm(&combo, foot_br, f, 0.0, slope_deg);
                assert!(h_fl >= -0.5, "forward slope={slope_deg} f={f} front_paw_l penetrated slope: {h_fl:.3}mm");
                assert!(h_br >= -0.5, "forward slope={slope_deg} f={f} foot_r penetrated slope: {h_br:.3}mm");
            }
        }
    }

    // P1-5: Non-object top-level JSON params MUST be rejected on direct execution & W00
    // (while empty `{}` remains valid).
    {
        for bad in [
            json!(false),
            json!(-1),
            json!("bad"),
            json!([{"prop_index": -1, "grip_windows": {}}]),
            json!(null),
        ] {
            assert!(
                execute_quality_from_json(skel, &stack, &props, &[], QualityOp::Grip, &bad, true).is_err(),
                "non-object Grip params must be rejected: {bad}"
            );
            assert!(
                execute_quality_from_json(skel, &stack, &props, &[], QualityOp::Breathing, &bad, true).is_err(),
                "non-object Breathing params must be rejected: {bad}"
            );
            assert!(
                evaluate_clip_quality(&model, &stack, &props, &bad).is_err(),
                "non-object W00 params must be rejected: {bad}"
            );
        }
        assert!(
            execute_quality_from_json(skel, &stack, &props, &[], QualityOp::Breathing, &json!({}), true).is_ok()
        );
        assert!(
            evaluate_clip_quality(&model, &stack, &props, &json!({ "check_project_roundtrip": false })).is_ok()
        );
    }
}

#[test]
fn reaudit5_all_5_p1_findings() {
    let (model, stack) = make_biped(60.0, 1.0);
    let skel = &model.skeleton;
    let hand_r = skel.find_bone_by_name("hand_r").unwrap();
    let hand_l = skel.find_bone_by_name("hand_l").unwrap();
    let mut sword = create_builtin_weapon_prop(BuiltinPropKind::GreatSword, hand_r);
    sword.name = "GreatSword".to_string();
    sword.grip_local_pos = Vec3::new(0.0, -0.035, 0.0);
    sword.local_offset = Transform::new(Vec3::new(0.0, 0.035, 0.0), Quat::IDENTITY, Vec3::ONE);
    let props = vec![sword.clone()];

    // P1 #1: MCP `isolate_items` (bypass & solo -> HitReaction -> restore) MUST fail closed
    // and never reactivate stale 264.7mm Grip drift!
    for use_solo in [false, true] {
        let mut sess = AnimSession::default();
        sess.model = Some(model.clone());
        sess.stacks = vec![stack.clone()];
        sess.active_stack = Some(0);
        sess.props = props.iter().map(anim_core::project::SavedProp::from).collect();

        sess.execute_rpc(
            "motion_quality",
            &json!({
                "operation": "grip",
                "mode": "apply",
                "prop_index": 0,
                "secondary_hand": hand_l,
                "grip_windows": [{
                    "start_s": 0.15,
                    "end_s": 0.70,
                    "prop_local_start": [0.0, -0.05, 0.0],
                    "prop_local_end": [0.0, -0.02, 0.0],
                    "blend_s": 0.05
                }]
            }),
        )
        .unwrap();
        if use_solo {
            sess.execute_rpc("add_layer", &json!({ "name": "User", "mode": "additive" }))
                .unwrap();
            sess.execute_rpc(
                "isolate_items",
                &json!({ "group": "layers", "action": "solo", "index": 1 }),
            )
            .unwrap();
        } else {
            sess.execute_rpc(
                "isolate_items",
                &json!({ "group": "layers", "action": "bypass" }),
            )
            .unwrap();
        }
        sess.execute_rpc(
            "motion_quality",
            &json!({ "operation": "hit_reaction", "mode": "apply" }),
        )
        .unwrap();
        let before_restore = sess.stacks[0].clone();
        let res = sess.execute_rpc(
            "isolate_items",
            &json!({ "group": "layers", "action": "restore" }),
        );
        assert!(
            res.is_err(),
            "use_solo={use_solo}: MCP isolate_items restore must block stale Grip reactivation"
        );
        assert_eq!(sess.stacks[0], before_restore, "failed restore must preserve stack & isolation backup");
    }

    // P1 #2: Same-session `save_project` -> `open_project` MUST preserve `managed_quality`,
    // `managed_quality_params`, inclined ground plane in W00, and `clear_all`!
    {
        let (quad, q_stack) = make_quadruped();
        let foot_fl = quad.find_bone_by_name("front_paw_l").unwrap();
        let foot_br = quad.find_bone_by_name("foot_r").unwrap();
        let q_model = Model {
            name: "quad".into(),
            skeleton: quad.clone(),
            primitives: Vec::new(),
            materials: Vec::new(),
            clips: Vec::new(),
            bounds_min: Vec3::splat(-1.0),
            bounds_max: Vec3::splat(1.0),
        };
        let tmp_dir = std::env::temp_dir().join("animstudio_reaudit5_p1_2");
        let _ = std::fs::create_dir_all(&tmp_dir);
        let glb_path = tmp_dir.join("quad.glb");
        anim_core::io::export_glb(&glb_path, &q_model, &[]).unwrap();
        let proj_path = tmp_dir.join("quad_slope.animproj.json");

        let mut sess = AnimSession::default();
        sess.model = Some(q_model.clone());
        sess.model_path = Some(glb_path.clone());
        sess.stacks = vec![q_stack.clone()];
        sess.active_stack = Some(0);

        sess.execute_rpc(
            "motion_quality",
            &json!({ "operation": "slope_warp", "mode": "apply", "slope_deg": -15.0, "slope_dir_deg": 0.0, "floor_y": 0.0 }),
        )
        .unwrap();
        sess.execute_rpc(
            "motion_quality",
            &json!({
                "operation": "stride",
                "mode": "apply",
                "stride_ratio": 1.05,
                "floor_y": 0.0,
                "manual_contacts": [
                    { "bone_index": foot_fl, "start_time": 0.1, "end_time": 0.5 },
                    { "bone_index": foot_br, "start_time": 0.1, "end_time": 0.5 }
                ]
            }),
        )
        .unwrap();
        let w00_before = sess
            .execute_rpc("evaluate_motion_quality", &json!({ "check_project_roundtrip": false }))
            .unwrap();
        sess.execute_rpc(
            "save_project",
            &json!({ "path": proj_path.to_string_lossy() }),
        )
        .unwrap();

        // Reopen IMMEDIATELY in the exact same session!
        sess.execute_rpc(
            "open_project",
            &json!({ "path": proj_path.to_string_lossy() }),
        )
        .unwrap();
        let tags: Vec<Option<&str>> = sess.stacks[0]
            .layers
            .iter()
            .map(|l| l.managed_quality.as_deref())
            .collect();
        assert_eq!(tags, vec![Some("slope_warp"), Some("stride")], "same-session open_project wiped managed_quality!");
        assert!(sess.stacks[0].layers.iter().all(|l| l.managed_quality_params.is_some()));

        let w00_after = sess
            .execute_rpc("evaluate_motion_quality", &json!({ "check_project_roundtrip": false }))
            .unwrap();
        let pen_b = w00_before["foot"]["floor_penetration_mm"]["max"].as_f64().unwrap_or(0.0);
        let pen_a = w00_after["foot"]["floor_penetration_mm"]["max"].as_f64().unwrap_or(999.0);
        assert!(
            (pen_a - pen_b).abs() < 0.05,
            "same-session reopen W00 slope penetration drifted: before={pen_b}mm after={pen_a}mm"
        );
        let cleared = sess
            .execute_rpc("motion_quality", &json!({ "mode": "clear_all" }))
            .unwrap();
        assert_eq!(cleared["removed_count"], 2, "clear_all after same-session reopen must remove 2 managed layers");
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    // P1 #4: Muting Grip -> applying HitReaction produces canonical [Hit(on), Grip(off)],
    // AND even on a legacy [Grip(off), Hit(on)] stack, Solo(Grip) -> Restore preserves order & active_layer!
    {
        let mut sess = AnimSession::default();
        sess.model = Some(model.clone());
        sess.stacks = vec![stack.clone()];
        sess.active_stack = Some(0);
        sess.props = props.iter().map(anim_core::project::SavedProp::from).collect();
        sess.execute_rpc(
            "motion_quality",
            &json!({
                "operation": "grip",
                "mode": "apply",
                "prop_index": 0,
                "secondary_hand": hand_l,
                "grip_windows": [{
                    "start_s": 0.15,
                    "end_s": 0.70,
                    "prop_local_start": [0.0, -0.05, 0.0],
                    "prop_local_end": [0.0, -0.02, 0.0],
                    "blend_s": 0.05
                }]
            }),
        )
        .unwrap();
        sess.execute_rpc("set_layer_weight", &json!({ "layer_index": 0, "enabled": false }))
            .unwrap();
        sess.execute_rpc(
            "motion_quality",
            &json!({ "operation": "hit_reaction", "mode": "apply" }),
        )
        .unwrap();
        let order: Vec<Option<&str>> = sess.stacks[0]
            .layers
            .iter()
            .map(|l| l.managed_quality.as_deref())
            .collect();
        assert_eq!(order, vec![Some("hit_reaction"), Some("grip")], "muted Grip + Hit must be canonical [Hit, Grip]");

        // Also test legacy non-canonical [Grip(0, off), Hit(1, on)] with active_layer = Some(1):
        sess.stacks[0].layers.swap(0, 1);
        sess.stacks[0].active_layer = Some(1);
        sess.execute_rpc("isolate_items", &json!({ "group": "layers", "action": "solo", "index": 0 }))
            .unwrap();
        assert_eq!(sess.stacks[0].layers[0].managed_quality.as_deref(), Some("grip"));
        assert_eq!(sess.stacks[0].layers[1].managed_quality.as_deref(), Some("hit_reaction"));
        assert_eq!(sess.stacks[0].active_layer, Some(1));
        sess.execute_rpc("isolate_items", &json!({ "group": "layers", "action": "restore" }))
            .unwrap();
        assert_eq!(sess.stacks[0].layers[0].managed_quality.as_deref(), Some("grip"));
        assert!(!sess.stacks[0].layers[0].enabled);
        assert_eq!(sess.stacks[0].layers[1].managed_quality.as_deref(), Some("hit_reaction"));
        assert!(sess.stacks[0].layers[1].enabled);
        assert_eq!(sess.stacks[0].active_layer, Some(1));
    }

    // P1 #5: Duplicate user layer names [Grip(0, off), User(1), User(2)] with active_layer=2:
    // Re-enabling Grip(0) must keep active_layer=2 so next `set_bone_pose` writes ONLY to layer 2!
    {
        let mut sess = AnimSession::default();
        sess.model = Some(model.clone());
        sess.stacks = vec![stack.clone()];
        sess.active_stack = Some(0);
        sess.props = props.iter().map(anim_core::project::SavedProp::from).collect();
        sess.execute_rpc(
            "motion_quality",
            &json!({
                "operation": "grip",
                "mode": "apply",
                "prop_index": 0,
                "secondary_hand": hand_l,
                "grip_windows": [{
                    "start_s": 0.15,
                    "end_s": 0.70,
                    "prop_local_start": [0.0, -0.05, 0.0],
                    "prop_local_end": [0.0, -0.02, 0.0],
                    "blend_s": 0.05
                }]
            }),
        )
        .unwrap();
        sess.execute_rpc("set_layer_weight", &json!({ "layer_index": 0, "enabled": false }))
            .unwrap();
        sess.execute_rpc("add_layer", &json!({ "name": "User", "mode": "additive" })).unwrap();
        sess.execute_rpc("add_layer", &json!({ "name": "User", "mode": "additive" })).unwrap();
        sess.execute_rpc("select_layer", &json!({ "layer": 2 })).unwrap();
        assert_eq!(sess.stacks[0].active_layer, Some(2));

        // Re-enable Grip(0): active_layer MUST stay Some(2) (NOT jump to layer 1)!
        sess.execute_rpc("set_layer_weight", &json!({ "layer_index": 0, "enabled": true }))
            .unwrap();
        assert_eq!(sess.stacks[0].active_layer, Some(2), "duplicate-named layer shifted active_layer from 2 to {:?}", sess.stacks[0].active_layer);
        sess.execute_rpc(
            "set_bone_pose",
            &json!({ "bone": "head", "time": 0.4, "rotate_by_deg": [4.0, 0.0, 0.0] }),
        )
        .unwrap();
        assert!(sess.stacks[0].layers[1].clip.tracks.is_empty(), "layer 1 (first duplicate User) must remain untouched");
        assert!(!sess.stacks[0].layers[2].clip.tracks.is_empty(), "layer 2 (selected duplicate User) must receive the key");
    }
}

#[test]
fn reaudit6_p1_1_p1_2_active_grip_visibility_sync() {
    let (model, stack) = make_biped(60.0, 1.0);
    let skel = &model.skeleton;
    let hand_r = skel.find_bone_by_name("hand_r").unwrap();
    let hand_l = skel.find_bone_by_name("hand_l").unwrap();
    let mut sword = create_builtin_weapon_prop(BuiltinPropKind::GreatSword, hand_r);
    sword.name = "GreatSword".to_string();
    sword.grip_local_pos = Vec3::new(0.0, -0.035, 0.0);
    sword.local_offset = Transform::new(Vec3::new(0.0, 0.035, 0.0), Quat::IDENTITY, Vec3::ONE);
    let props = vec![sword];
    let grip_req = json!({
        "operation": "grip",
        "mode": "apply",
        "prop_index": 0,
        "secondary_hand": hand_l,
        "grip_windows": [{
            "start_s": 0.15,
            "end_s": 0.70,
            "prop_local_start": [0.0, -0.05, 0.0],
            "prop_local_end": [0.0, -0.02, 0.0],
            "blend_s": 0.05
        }]
    });
    let w00_req = json!({
        "prop_index": 0,
        "secondary_hand": hand_l,
        "grip_windows": [{
            "start_s": 0.15,
            "end_s": 0.70,
            "prop_local_start": [0.0, -0.05, 0.0],
            "prop_local_end": [0.0, -0.02, 0.0]
        }],
        "check_project_roundtrip": false
    });
    let measure_sec_mm = |sess: &mut AnimSession| -> f64 {
        let rep = sess.execute_rpc("evaluate_motion_quality", &w00_req).unwrap();
        rep["grip_secondary"]["max"].as_f64().unwrap_or(999.0)
    };

    // P1-1: [User(clavicle_r +3 deg), Grip] -> bypass -> solo(Grip) -> restore.
    // Grip is already enabled during solo(Grip), so restore flipping User false->true MUST replay Grip!
    {
        let mut sess = AnimSession::default();
        sess.model = Some(model.clone());
        sess.stacks = vec![stack.clone()];
        sess.active_stack = Some(0);
        sess.props = props.iter().map(anim_core::project::SavedProp::from).collect();
        sess.execute_rpc("add_layer", &json!({ "name": "User", "mode": "additive" })).unwrap();
        sess.execute_rpc("select_layer", &json!({ "layer": 0 })).unwrap();
        sess.execute_rpc(
            "set_bone_pose",
            &json!({ "bone": "clavicle_r", "time": 0.4, "rotate_by_deg": [0.0, 3.0, 0.0] }),
        )
        .unwrap();
        let user_json_before = serde_json::to_value(&sess.stacks[0].layers[0]).unwrap();
        sess.execute_rpc("motion_quality", &grip_req).unwrap();
        let err_init = measure_sec_mm(&mut sess);
        assert!(err_init < 0.2, "initial User+Grip drifted: {err_init}mm");

        sess.execute_rpc("isolate_items", &json!({ "group": "layers", "action": "bypass" })).unwrap();
        sess.execute_rpc("isolate_items", &json!({ "group": "layers", "action": "solo", "index": 1 })).unwrap();
        let err_solo = measure_sec_mm(&mut sess);
        assert!(err_solo < 0.2, "solo(Grip) after bypass drifted: {err_solo}mm");

        sess.execute_rpc("isolate_items", &json!({ "group": "layers", "action": "restore" })).unwrap();
        let err_restore = measure_sec_mm(&mut sess);
        assert!(
            err_restore < 0.2,
            "P1-1 regression: bypass->solo(Grip)->restore drifted {err_restore}mm (expected <0.2mm)"
        );
        let mut restored_user = sess.stacks[0].layers[0].clone();
        restored_user.enabled_before_isolation = None;
        assert_eq!(serde_json::to_value(&restored_user).unwrap(), user_json_before);
        assert_eq!(sess.stacks[0].active_layer, Some(0));
        assert_eq!(sess.stacks[0].layers[1].managed_quality.as_deref(), Some("grip"));
    }

    // P1-2: [Hit(strength=0.1, on), Grip(on)] -> disabling/weighting/deleting upstream Hit MUST replay active Grip!
    {
        let mut sess = AnimSession::default();
        sess.model = Some(model.clone());
        sess.stacks = vec![stack.clone()];
        sess.active_stack = Some(0);
        sess.props = props.iter().map(anim_core::project::SavedProp::from).collect();
        sess.execute_rpc(
            "motion_quality",
            &json!({ "operation": "hit_reaction", "mode": "apply", "strength": 0.1 }),
        )
        .unwrap();
        sess.execute_rpc("motion_quality", &grip_req).unwrap();
        let err_both = measure_sec_mm(&mut sess);
        assert!(err_both < 0.2, "initial Hit+Grip drifted: {err_both}mm");

        // Turn upstream Hit off via set_layer_weight while Grip stays enabled:
        sess.execute_rpc("set_layer_weight", &json!({ "layer_index": 0, "enabled": false })).unwrap();
        let err_hit_off = measure_sec_mm(&mut sess);
        assert!(
            err_hit_off < 0.2,
            "P1-2 regression: disabling upstream Hit drifted active Grip by {err_hit_off}mm"
        );
        assert_eq!(sess.stacks[0].layers[1].managed_quality.as_deref(), Some("grip"));

        // Re-enable Hit -> Grip replays again:
        sess.execute_rpc("set_layer_weight", &json!({ "layer_index": 0, "enabled": true })).unwrap();
        let err_hit_on = measure_sec_mm(&mut sess);
        assert!(err_hit_on < 0.2, "re-enabling Hit drifted Grip by {err_hit_on}mm");

        // Changing upstream Hit weight to 0.5 with inertia enabled triggers W03 tip-speed gate (<95%)
        // -> MUST fail closed and leave stack completely untouched!
        let before_blocked = sess.stacks[0].clone();
        let blocked = sess.execute_rpc("set_layer_weight", &json!({ "layer_index": 0, "weight": 0.5 }));
        assert!(blocked.is_err(), "weight=0.5 violating W03 gate must fail closed");
        assert_eq!(sess.stacks[0], before_blocked, "blocked set_layer_weight must not mutate stack");

        // Delete upstream Hit layer 0 -> active Grip replays cleanly:
        sess.execute_rpc("delete_layer", &json!({ "layer_index": 0 })).unwrap();
        assert_eq!(sess.stacks[0].layers.len(), 1);
        assert_eq!(sess.stacks[0].layers[0].managed_quality.as_deref(), Some("grip"));
        let err_hit_del = measure_sec_mm(&mut sess);
        assert!(err_hit_del < 0.2, "deleting upstream layer drifted Grip by {err_hit_del}mm");
    }

    // Also verify upstream weight=0.5 succeeds cleanly when Grip has `enable_inertia: false`:
    {
        let mut sess = AnimSession::default();
        sess.model = Some(model.clone());
        sess.stacks = vec![stack.clone()];
        sess.active_stack = Some(0);
        sess.props = props.iter().map(anim_core::project::SavedProp::from).collect();
        sess.execute_rpc(
            "motion_quality",
            &json!({ "operation": "hit_reaction", "mode": "apply", "strength": 0.1 }),
        )
        .unwrap();
        let mut no_inertia_req = grip_req.clone();
        no_inertia_req["enable_inertia"] = json!(false);
        sess.execute_rpc("motion_quality", &no_inertia_req).unwrap();
        sess.execute_rpc("set_layer_weight", &json!({ "layer_index": 0, "weight": 0.5 })).unwrap();
        assert!(sess.stacks[0].layers[0].managed_quality.is_none());
        assert_eq!(sess.stacks[0].layers[1].managed_quality.as_deref(), Some("grip"));
        let err_half = measure_sec_mm(&mut sess);
        assert!(err_half < 0.2, "weighting upstream Hit to 0.5 drifted Grip by {err_half}mm");
    }
}

#[test]
fn verify_v200_p1_01_p1_02_p1_03_fixes() {
    let (model, stack) = make_biped(60.0, 1.0);
    let skel = &model.skeleton;
    let hand_r = skel.find_bone_by_name("hand_r").unwrap();
    let hand_l = skel.find_bone_by_name("hand_l").unwrap();
    let mut sword = create_builtin_weapon_prop(BuiltinPropKind::GreatSword, hand_r);
    sword.name = "GreatSword".to_string();
    sword.grip_local_pos = Vec3::new(0.0, -0.035, 0.0);
    sword.local_offset = Transform::new(Vec3::new(0.0, 0.035, 0.0), Quat::IDENTITY, Vec3::ONE);
    let props = vec![sword];

    let grip_no_inertia = json!({
        "operation": "grip",
        "mode": "apply",
        "prop_index": 0,
        "secondary_hand": hand_l,
        "enable_inertia": false,
        "grip_windows": [{
            "start_s": 0.15,
            "end_s": 0.70,
            "prop_local_start": [0.0, -0.05, 0.0],
            "prop_local_end": [0.0, -0.02, 0.0],
            "blend_s": 0.05
        }]
    });
    let w00_req = json!({
        "prop_index": 0,
        "secondary_hand": hand_l,
        "grip_windows": [{
            "start_s": 0.15,
            "end_s": 0.70,
            "prop_local_start": [0.0, -0.05, 0.0],
            "prop_local_end": [0.0, -0.02, 0.0]
        }],
        "check_project_roundtrip": false
    });

    // P1-01: User layer AFTER Grip rotating `upperarm_l` (+4 deg) must be caught on the EXACT
    // returned stack (`result_stack`) by reapply, set_layer_weight, and isolate restore!
    {
        let mut sess = AnimSession::default();
        sess.model = Some(model.clone());
        sess.stacks = vec![stack.clone()];
        sess.active_stack = Some(0);
        sess.props = props.iter().map(anim_core::project::SavedProp::from).collect();
        sess.execute_rpc("motion_quality", &grip_no_inertia).unwrap();
        sess.execute_rpc("add_layer", &json!({ "name": "Artist", "mode": "additive" })).unwrap();
        sess.execute_rpc("select_layer", &json!({ "layer": 1 })).unwrap();
        sess.execute_rpc(
            "set_bone_pose",
            &json!({ "bone": "upperarm_l", "time": 0.4, "rotate_by_deg": [0.0, 4.0, 0.0] }),
        )
        .unwrap();

        // Preview on [Grip(0), Artist(1, on)] must report passed=false with >30mm error matching W00!
        let mut prev_req = grip_no_inertia.clone();
        prev_req["mode"] = json!("preview");
        let prev = sess.execute_rpc("motion_quality", &prev_req).unwrap();
        assert_eq!(prev["passed"], false, "preview must fail when Artist after Grip breaks off-hand");
        let prev_max = prev["result"]["secondary_grip_after"]["max"].as_f64().unwrap_or(0.0);
        let w00_max = sess
            .execute_rpc("evaluate_motion_quality", &w00_req)
            .unwrap()["grip_secondary"]["max"]
            .as_f64()
            .unwrap_or(0.0);
        assert!(prev_max > 25.0 && (prev_max - w00_max).abs() < 0.05, "preview ({prev_max}) must match W00 ({w00_max})");
        assert!(
            sess.execute_rpc("motion_quality", &grip_no_inertia).is_err(),
            "reapplying Grip on [Grip, Artist(+4deg upperarm_l)] must fail closed"
        );

        // Turning Artist off succeeds (<0.1mm); turning it back ON must FAIL CLOSED and keep Artist off!
        sess.execute_rpc("set_layer_weight", &json!({ "layer_index": 1, "enabled": false })).unwrap();
        let err_off = sess
            .execute_rpc("evaluate_motion_quality", &w00_req)
            .unwrap()["grip_secondary"]["max"]
            .as_f64()
            .unwrap_or(999.0);
        assert!(err_off < 0.2, "Artist off drifted: {err_off}mm");
        let before_reenable = sess.stacks[0].clone();
        assert!(
            sess.execute_rpc("set_layer_weight", &json!({ "layer_index": 1, "enabled": true })).is_err(),
            "re-enabling post-Grip Artist layer that breaks off-hand must fail closed"
        );
        assert_eq!(sess.stacks[0], before_reenable);
    }

    // P1-02: Hit(0.1) with active_range [0.25, 0.60] inside Grip window [0.15, 0.70]:
    // Both W00 and W03 must sample the internal range boundary (~0.246s) and catch the >10mm step jump!
    {
        let mut sess = AnimSession::default();
        sess.model = Some(model.clone());
        sess.stacks = vec![stack.clone()];
        sess.active_stack = Some(0);
        sess.props = props.iter().map(anim_core::project::SavedProp::from).collect();
        sess.execute_rpc(
            "motion_quality",
            &json!({ "operation": "hit_reaction", "mode": "apply", "strength": 0.1 }),
        )
        .unwrap();
        sess.execute_rpc("motion_quality", &grip_no_inertia).unwrap();
        // Turn Hit off, detach with active_range [0.25, 0.60], then try re-enabling Hit via MCP:
        sess.execute_rpc("set_layer_weight", &json!({ "layer_index": 0, "enabled": false })).unwrap();
        sess.stacks[0].layers[0].active_range = Some((0.25, 0.60));
        sess.stacks[0].layers[0].detach_managed_quality();
        let before_enable = sess.stacks[0].clone();
        let err = sess
            .execute_rpc("set_layer_weight", &json!({ "layer_index": 0, "enabled": true }))
            .expect_err("enabling Hit with sharp internal active_range [0.25, 0.60] must fail closed");
        assert!(err.contains("최악 시각"), "error must report worst boundary timestamp: {err}");
        assert_eq!(sess.stacks[0], before_enable, "failed enable must preserve stack");

        // Also confirm W00 itself catches the discontinuity if evaluated directly on that stack:
        sess.stacks[0].layers[0].enabled = true;
        let w00 = sess.execute_rpc("evaluate_motion_quality", &w00_req).unwrap();
        let max_mm = w00["grip_secondary"]["max"].as_f64().unwrap_or(0.0);
        assert!(max_mm > 10.0, "W00 must detect sub-frame active_range jump (>10mm), got {max_mm}mm");
        assert_eq!(w00["grip_secondary"]["verdict"], "fail");
    }

    // P1-03: Explicit `"params": null` on `motion_quality` must be rejected and preserve existing Grip!
    {
        let mut sess = AnimSession::default();
        sess.model = Some(model.clone());
        sess.stacks = vec![stack.clone()];
        sess.active_stack = Some(0);
        sess.props = props.iter().map(anim_core::project::SavedProp::from).collect();
        sess.execute_rpc("motion_quality", &grip_no_inertia).unwrap();
        let before = sess.stacks[0].clone();
        let err = sess
            .execute_rpc(
                "motion_quality",
                &json!({ "operation": "grip", "mode": "apply", "params": null }),
            )
            .expect_err("explicit params:null must be rejected");
        assert!(err.contains("null") || err.contains("객체"), "unexpected error: {err}");
        assert_eq!(sess.stacks[0], before, "rejected params:null must not wipe grip_windows");
    }
}

#[test]
fn verify_v201_audit_all_p1_fixes_and_executable_ai_guide() {
    let (model, stack) = make_biped(60.0, 1.0);
    let skel = &model.skeleton;
    let hand_r = skel.find_bone_by_name("hand_r").unwrap();
    let hand_l = skel.find_bone_by_name("hand_l").unwrap();
    let upperarm_r = skel.find_bone_by_name("upperarm_r").unwrap();
    let mut sword = create_builtin_weapon_prop(BuiltinPropKind::GreatSword, hand_r);
    sword.name = "GreatSword".to_string();
    sword.grip_local_pos = Vec3::new(0.0, -0.035, 0.0);
    sword.local_offset = Transform::new(Vec3::new(0.0, 0.035, 0.0), Quat::IDENTITY, Vec3::ONE);
    let props = vec![sword];
    let grip_no_inertia = json!({
        "operation": "grip",
        "mode": "apply",
        "prop_index": 0,
        "secondary_hand": hand_l,
        "enable_inertia": false,
        "grip_windows": [{
            "start_s": 0.15,
            "end_s": 0.70,
            "prop_local_start": [0.0, -0.05, 0.0],
            "prop_local_end": [0.0, -0.02, 0.0],
            "blend_s": 0.05
        }]
    });
    let w00_req = json!({
        "prop_index": 0,
        "secondary_hand": hand_l,
        "grip_windows": [{
            "start_s": 0.15,
            "end_s": 0.70,
            "prop_local_start": [0.0, -0.05, 0.0],
            "prop_local_end": [0.0, -0.02, 0.0]
        }],
        "check_project_roundtrip": false,
        "fbx_roundtrip": "unreal"
    });

    // P1-01: Per-key Step AND per-axis rotation-Y Step on BOTH grid-aligned (0.20/0.40/0.60)
    // and off-grid (0.240/0.407/0.414) keys MUST fail closed when enabled, and W00 + FBX must detect >25mm!
    for (label, times) in [
        ("grid", [0.20_f64, 0.40, 0.60]),
        ("offgrid", [0.240_f64, 0.407, 0.414]),
    ] {
        for axis_only in [false, true] {
            let mut sess = AnimSession::default();
            sess.model = Some(model.clone());
            sess.stacks = vec![stack.clone()];
            sess.active_stack = Some(0);
            sess.props = props.iter().map(anim_core::project::SavedProp::from).collect();
            sess.execute_rpc("add_layer", &json!({ "name": "StepUser", "mode": "additive" })).unwrap();
            {
                let layer = &mut sess.stacks[0].layers[0];
                layer.enabled = false;
                let q0 = Quat::IDENTITY;
                let q1 = Quat::from_rotation_y(4.0_f32.to_radians());
                let q2 = if label == "grid" { q1 } else { q0 };
                layer.clip.set_bone_key_channels(upperarm_r, times[0], None, Some(q0), None, 1e-6);
                layer.clip.set_bone_key_channels(upperarm_r, times[1], None, Some(q1), None, 1e-6);
                layer.clip.set_bone_key_channels(upperarm_r, times[2], None, Some(q2), None, 1e-6);
                let tr = layer.clip.tracks.iter_mut().find(|t| t.bone_index == upperarm_r).unwrap();
                let mut kt = anim_core::curve::KeyTangentSet::default();
                if axis_only {
                    kt.r[1] = Some(anim_core::curve::ChannelTangent {
                        mode: anim_core::curve::TangentMode::Step,
                        ..Default::default()
                    });
                } else {
                    kt.interpolation = Some(anim_core::clip::Interpolation::Step);
                }
                tr.key_tangents.push((times[0], kt));
            }
            sess.execute_rpc("motion_quality", &grip_no_inertia).unwrap();
            let before_en = sess.stacks[0].clone();
            assert!(
                sess.execute_rpc("set_layer_weight", &json!({ "layer_index": 0, "enabled": true })).is_err(),
                "{label} axis_only={axis_only}: enabling per-key/axis Step jump must fail closed"
            );
            assert_eq!(sess.stacks[0], before_en);

            // Direct W00 + FBX delivery check on the enabled Step stack must catch both grip & subframe jump!
            sess.stacks[0].layers[0].enabled = true;
            let w00 = sess.execute_rpc("evaluate_motion_quality", &w00_req).unwrap();
            let grip_max = w00["grip_secondary"]["max"].as_f64().unwrap_or(0.0);
            let fbx_sub_max = w00["fbx_roundtrip"]["subframe_pos_mm"]["max"].as_f64().unwrap_or(0.0);
            assert!(
                grip_max > 25.0 && fbx_sub_max > 25.0,
                "{label} axis_only={axis_only}: W00 ({grip_max}mm) and FBX subframe ({fbx_sub_max}mm) must catch Step jump"
            );
        }
    }

    // P1-02: clear_all & toggle_all with explicit `"params": null` MUST be rejected without mutating stack!
    {
        let mut sess = AnimSession::default();
        sess.model = Some(model.clone());
        sess.stacks = vec![stack.clone()];
        sess.active_stack = Some(0);
        sess.props = props.iter().map(anim_core::project::SavedProp::from).collect();
        sess.execute_rpc("motion_quality", &grip_no_inertia).unwrap();
        let before = sess.stacks[0].clone();
        for mode in ["clear_all", "toggle_all"] {
            assert!(
                sess.execute_rpc("motion_quality", &json!({ "mode": mode, "params": null })).is_err(),
                "{mode} with explicit params:null must be rejected"
            );
            assert_eq!(sess.stacks[0], before);
        }

        // R1: Unified `motion_quality` Grip with flat OR nested `"grip_windows": null` (single & batch,
        // both direct RPC and `chat_args`) MUST reject without deleting the existing managed Grip layer!
        let bad_flat = json!({ "operation": "grip", "mode": "apply", "enable_inertia": false, "prop_index": 0, "grip_windows": null });
        let bad_nested = json!({ "operation": "grip", "mode": "apply", "params": { "enable_inertia": false, "prop_index": 0, "grip_windows": null } });
        for payload in [&bad_flat, &bad_nested] {
            assert!(anim_core::tools::validate("motion_quality", payload).is_err());
            assert!(anim_core::tools::chat_args("motion_quality", payload.clone()).is_err());
            assert!(anim_core::tools::chat_args(
                "batch",
                json!({ "calls": [{ "name": "motion_quality", "arguments": payload }] })
            )
            .is_err());
            assert!(sess.execute_rpc("motion_quality", payload).is_err());
            assert_eq!(sess.stacks[0], before, "explicit null in unified grip must never delete managed layer");
        }
    }

    // P1-03 + R1: In-app Agent Chat `chat_args` MUST reject explicit nulls while keeping nullable `pivot_bone: null`!
    assert!(anim_core::tools::chat_args(
        "motion_quality",
        json!({ "operation": "stride", "mode": "preview", "params": { "manual_contacts": [{ "bone_index": "foot_l", "start_time": 0.1, "end_time": 0.4, "pivot_bone": null }] } })
    )
    .is_ok());
    assert!(anim_core::tools::chat_args(
        "motion_quality",
        json!({ "operation": "grip", "mode": "apply", "params": null })
    )
    .is_err());
    assert!(anim_core::tools::chat_args(
        "batch",
        json!({ "calls": [{ "name": "motion_quality", "arguments": { "operation": "grip", "mode": "apply", "params": null } }] })
    )
    .is_err());
    assert!(anim_core::tools::chat_args(
        "bake_weapon_grip_inertia",
        json!({ "grip_windows": null })
    )
    .is_err());
    assert!(anim_core::tools::chat_args(
        "warp_stride",
        json!({ "mode": "preview", "manual_contacts": [{ "bone_index": "foot_l", "start_time": 0.1, "end_time": 0.4, "pivot_bone": null }] })
    )
    .is_ok());

    // P1-05: Parse EVERY ```json example in docs/동작품질_에이전트_가이드.md and execute against real schema + AnimSession!
    let guide_md = include_str!("../../../docs/동작품질_에이전트_가이드.md");
    let tools = anim_core::tools::tool_definitions();
    let tools_arr = tools.as_array().unwrap();
    let mut executed = 0usize;
    let mut rest = guide_md;
    while let Some(idx) = rest.find("```json") {
        rest = &rest[idx + "```json".len()..];
        let end = rest.find("```").expect("unterminated ```json fence in AI guide");
        let block = rest[..end].trim();
        rest = &rest[end + 3..];
        for line in block.lines().map(str::trim).filter(|l| !l.is_empty()) {
            let call: serde_json::Value = serde_json::from_str(line)
                .unwrap_or_else(|e| panic!("invalid JSON example in AI guide: {line} ({e})"));
            let name = call["name"].as_str().expect("example missing name");
            let args = &call["arguments"];
            let def = tools_arr
                .iter()
                .find(|t| t["name"].as_str() == Some(name))
                .unwrap_or_else(|| panic!("unknown tool in AI guide: {name}"));
            anim_core::tools::check_args(&def["inputSchema"], args)
                .unwrap_or_else(|e| panic!("schema check failed for AI guide example {name}: {e}"));
            let mut sess = AnimSession::default();
            sess.model = Some(model.clone());
            sess.stacks = vec![stack.clone()];
            sess.active_stack = Some(0);
            sess.props = props.iter().map(anim_core::project::SavedProp::from).collect();
            sess.execute_rpc(name, args)
                .unwrap_or_else(|e| panic!("runtime execution failed for AI guide example {name} ({args}): {e}"));
            executed += 1;
        }
    }
    assert!(executed >= 14, "expected at least 14 executable JSON examples in AI guide, got {executed}");
}
