use anim_core::{clip::Interpolation, Bone, Clip, LayerMode, LayerStack, Skeleton, Transform};
use glam::{Mat4, Vec3};

fn rig() -> (Skeleton, LayerStack) {
    let sk = Skeleton {
        fbx_frames: false,
        bones: vec![Bone {
            name: "root".into(),
            parent: None,
            inverse_bind: Mat4::IDENTITY,
            rest_local: Transform::IDENTITY,
        }],
    };
    let mut base = Clip::new_empty("base", 2.0, 60.0);
    base.set_bone_key(0, 0., tf(0.), 0.001);
    base.set_bone_key(0, 2., tf(2.), 0.001);
    (sk, LayerStack::from_base(base))
}
fn tf(x: f32) -> Transform {
    Transform {
        translation: Vec3::X * x,
        ..Transform::IDENTITY
    }
}
#[test]
fn gui_13_smooth_fence_preserves_outside() {
    let (sk, mut stack) = rig();
    stack.add_layer("edit", LayerMode::Additive);
    let clip = stack.active_clip_mut();
    clip.interpolation = Interpolation::Smooth;
    clip.looping = false;
    clip.set_bone_key(0, 0., tf(0.), 0.001);
    clip.set_bone_key(0, 2., tf(1.), 0.001);
    let old = stack.clone();
    stack.fence_additive_key(0, 1.5, 1., 2., 0.001);
    stack.set_bone_pose_at(&sk, 1.5, 0, tf(2.), 0.001);
    for f in 0..60 {
        let t = f as f64 / 60.;
        assert!(
            stack.evaluate(&sk, t)[0]
                .translation
                .distance(old.evaluate(&sk, t)[0].translation)
                < 1e-5,
            "{t}"
        );
    }
}
#[test]
fn gui_14_covered_empty_override_stays_empty() {
    let (sk, mut stack) = rig();
    stack.add_layer("lower", LayerMode::Override);
    stack.add_layer("upper", LayerMode::Override);
    stack.active_clip_mut().set_bone_key(0, 1., tf(4.), 0.001);
    stack.layers[1].active_range = Some((0.9, 1.1));
    stack.active_layer = Some(0);
    stack.set_bone_pose_at(&sk, 1., 0, tf(4.), 0.001);
    assert!(stack.active_clip().tracks.is_empty());
}

#[test]
fn gui_07_shared_pose_staging_failure_keeps_old_file() {
    let dir = std::env::temp_dir().join(format!("pose_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("global_poses.json");
    std::fs::write(&file, b"original").unwrap();
    let legacy = dir.join("global_poses.json.tmp");
    std::fs::create_dir(&legacy).unwrap();
    anim_core::GlobalPoseStore::default().save_to(&file).unwrap();
    assert!(legacy.is_dir());
    // A valid destination whose sibling plus random suffix exceeds the 255-byte
    // filename component limit on NTFS and common Unix file systems.
    let file = dir.join("a".repeat(245));
    std::fs::write(&file, b"original").unwrap();
    assert!(anim_core::GlobalPoseStore::default()
        .save_to(&file)
        .is_err());
    assert_eq!(std::fs::read(&file).unwrap(), b"original");
    std::fs::remove_dir_all(dir).unwrap();
}
#[test]
fn gui_12_arc_key_inverts_additive_at_actual_time() {
    let (sk, mut stack) = rig();
    stack.add_layer("edit", LayerMode::Additive);
    stack.set_bone_pose_at(&sk, 1., 0, tf(1.3), 0.001);
    assert!((stack.active_clip().tracks[0].translations[0].1.x - 0.3).abs() < 1e-5);
}
#[test]
fn gui_17_two_ik_effectors_move() {
    let mut sk = Skeleton { fbx_frames: false, bones: vec![] };
    for side in ["l", "r"] {
        for (i, name) in ["upperarm", "lowerarm", "hand"].iter().enumerate() {
            sk.bones.push(Bone {
                name: format!("{name}_{side}"),
                parent: if i > 0 {
                    Some(sk.bones.len() - 1)
                } else {
                    None
                },
                rest_local: tf(0.3),
                inverse_bind: Mat4::IDENTITY,
            });
        }
    }
    let mut cfg = anim_core::ik::PartKinematicConfig::default();
    cfg.set_all(anim_core::KinematicMode::Ik);
    cfg.full_body_pull = false;
    cfg.apply_limits = false;
    cfg.free_move = false;
    let base = sk.rest_pose();
    let world = sk.compute_world_matrices(&base);
    let delta = Vec3::new(-0.05, 0.05, 0.);
    let next =
        anim_core::solve_viewport_translate_drag(&sk, &base, &world, &[2, 5], 5, delta, &cfg, None);
    let after = sk.compute_world_matrices(&next);
    for i in [2, 5] {
        assert!(
            after[i]
                .transform_point3(Vec3::ZERO)
                .distance(world[i].transform_point3(Vec3::ZERO) + delta)
                < 0.005
        );
    }
}
#[test]
fn gui_19_exact_arc_times_between_samples() {
    let (sk, mut stack) = rig();
    stack.base.duration = 6.;
    for t in [1. / 60., 0.205] {
        stack.base.set_bone_key(0, t, tf(3.), 0.001);
    }
    let keys: Vec<_> = anim_core::motion_assist::sample_bone_motion_arc(&stack, &sk, 0, 180)
        .into_iter()
        .filter(|s| s.is_keyframe)
        .map(|s| s.time)
        .collect();
    assert_eq!(keys, stack.base.bone_key_times(0));
}

#[test]
fn gui_16_fk_swing_honors_limits() {
    let (mut sk, _) = rig();
    sk.bones[0].name = "test_joint".into();
    sk.bones.push(Bone {
        name: "tip".into(),
        parent: Some(0),
        rest_local: tf(1.),
        inverse_bind: Mat4::IDENTITY,
    });
    let base = sk.rest_pose();
    anim_core::ik::set_joint_limit_override(
        "test_joint",
        Some(anim_core::JointLimit {
            min_deg: Vec3::ZERO,
            max_deg: Vec3::ZERO,
        }),
    );
    let free = anim_core::ik::solve_fk_drag_swing(&sk, &base, 1, Vec3::Y, false);
    let held = anim_core::ik::solve_fk_drag_swing(&sk, &base, 1, Vec3::Y, true);
    anim_core::ik::set_joint_limit_override("test_joint", None);
    assert!(!free[0].same_pose(base[0]));
    assert!(held[0].same_pose(base[0]));
}

#[test]
fn gui_13_smooth_split_survives_reload_and_adjacent_keys() {
    let (sk, mut stack) = rig();
    stack.add_layer("edit", LayerMode::Additive);
    let clip = stack.active_clip_mut();
    clip.interpolation = Interpolation::Smooth;
    for (i, t) in [0., 0.3, 0.9, 1.7, 2.].into_iter().enumerate() {
        let x = i as f32;
        let mut pose = tf(x);
        pose.rotation =
            glam::Quat::from_rotation_x(0.11 * x) * glam::Quat::from_rotation_y(x * 0.33);
        pose.scale = Vec3::splat(1. + 0.2 * x);
        clip.set_bone_key(0, t, pose, 0.001);
    }
    let before = stack.clone();
    stack.fence_additive_key(0, 1., 0.6, 1.4, 0.001);
    stack.set_bone_pose_at(&sk, 1., 0, tf(-1.), 0.001);
    let stack: LayerStack = serde_json::from_slice(&serde_json::to_vec(&stack).unwrap()).unwrap();
    for f in (0..=36).chain(84..=120) {
        let t = f as f64 / 60.;
        let a = stack.evaluate(&sk, t)[0];
        let b = before.evaluate(&sk, t)[0];
        assert!(
            a.translation.distance(b.translation) < 1e-5
                && a.scale.distance(b.scale) < 1e-5
                && a.rotation.dot(b.rotation).abs() > 0.999999,
            "{t} {a:?} {b:?}"
        );
    }
}
