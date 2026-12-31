//! Automatic Twist / Roll Bone distribution.
//!
//! When an animator rotates a wrist (`hand_l`/`hand_r`), shoulder (`upperarm_*`), or hip (`thigh_*`),
//! anatomical twist bones (`lowerarm_twist_*`, `upperarm_twist_*`, `LeftForeArmRoll`, etc.) should
//! absorb a smooth fraction of the longitudinal roll around the limb axis so the mesh twists cleanly
//! instead of pinching at the joint.

use glam::{Quat, Vec3};

use crate::clip::{Clip, Interpolation};
use crate::layer::{LayerMode, LayerStack};
use crate::skeleton::{Skeleton, Transform};

/// One detected twist relationship between a driver bone and a twist helper bone.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TwistBinding {
    pub twist_bone: usize,
    pub driver_bone: usize,
    /// Fraction of the driver's longitudinal roll applied to `twist_bone`: how far down the limb it
    /// sits (0.15..0.85), or negative for counter-twist on upperarm/thigh.
    pub weight: f32,
    /// Unit axis along the limb segment in `driver_bone`'s local space.
    pub driver_local_axis: Vec3,
    /// The same axis in `twist_bone`'s local space; the two bones may be oriented differently.
    pub twist_local_axis: Vec3,
}

/// Decomposes quaternion `q` into `(swing, twist)` around unit `axis`, such that `q == swing * twist`.
pub fn swing_twist_decompose(q: Quat, axis: Vec3) -> (Quat, Quat) {
    let q = q.normalize();
    let axis = axis.normalize_or(Vec3::Y);
    let r = Vec3::new(q.x, q.y, q.z);
    let proj = axis * r.dot(axis);
    let mut twist = Quat::from_xyzw(proj.x, proj.y, proj.z, q.w);
    if twist.length_squared() < 1e-10 {
        twist = Quat::IDENTITY;
    } else {
        twist = twist.normalize();
    }
    let swing = (q * twist.conjugate()).normalize();
    (swing, twist)
}

/// How far `q` turns about unit `axis`, in radians from -pi to pi.
pub fn signed_twist(q: Quat, axis: Vec3) -> f32 {
    let (_, twist) = swing_twist_decompose(q, axis);
    let along = twist.xyz().dot(axis);
    2.0 * (along * twist.w.signum()).atan2(twist.w.abs())
}

fn is_twist_bone_name(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    low.contains("twist") || low.contains("supinat") || low.contains("pronat") || has_roll_word(name, &low)
}

/// Whether `name` says "roll" as a word of its own (`arm_roll_l`, `ForeArmRoll`, `forearmroll`), not inside
/// another one (`Troll`, `Controller`, `Scroll`).
fn has_roll_word(name: &str, low: &str) -> bool {
    low.match_indices("roll").any(|(i, _)| {
        let (before, word) = (&name[..i], &name[i..]);
        let starts = !before.ends_with(|c: char| c.is_ascii_alphabetic())
            || (before.ends_with(|c: char| c.is_ascii_lowercase()) && word.starts_with('R'))
            || ["arm", "leg", "thigh", "calf", "shin", "wrist"].iter().any(|limb| low[..i].ends_with(limb));
        starts && !word[4..].starts_with(|c: char| c.is_ascii_lowercase())
    })
}

/// A bone other bones hang from is a joint, and its keys are the animator's. Only small helpers may sit under a
/// twist bone: MetaHuman hangs correctives from its own.
fn is_twist_bone(skeleton: &Skeleton, bone: usize) -> bool {
    let name = &skeleton.bones[bone].name;
    let children = |b: usize| skeleton.bones.iter().enumerate().filter(move |(_, c)| c.parent == Some(b)).map(|(i, _)| i);
    is_twist_bone_name(name)
        && children(bone).all(|c| name.to_ascii_lowercase().contains("twist") && children(c).next().is_none())
}

/// Detects twist/roll bones in `skeleton` and infers their driver bone and roll fraction.
pub fn detect_twist_bindings(skeleton: &Skeleton) -> Vec<TwistBinding> {
    let mut bindings = Vec::new();
    let rest_world = skeleton.compute_world_matrices(&skeleton.rest_pose());

    for (bi, bone) in skeleton.bones.iter().enumerate() {
        if !is_twist_bone(skeleton, bi) {
            continue;
        }
        let Some(parent) = bone.parent else {
            continue;
        };
        let low = bone.name.to_ascii_lowercase();

        // Find sibling non-twist child of `parent` (e.g., `lowerarm_l` has children `hand_l` and `lowerarm_twist_01_l`)
        let distal_sibling = skeleton
            .bones
            .iter()
            .enumerate()
            .find(|&(ci, cb)| ci != bi && cb.parent == Some(parent) && !is_twist_bone(skeleton, ci))
            .map(|(ci, _)| ci);

        // Longitudinal limb axis, and how far along it the twist bone sits (0 = parent, 1 = next joint).
        let p_world = rest_world[parent].transform_point3(Vec3::ZERO);
        let twist_world = rest_world[bi].transform_point3(Vec3::ZERO);
        let target_world = distal_sibling.map_or(twist_world, |s| rest_world[s].transform_point3(Vec3::ZERO));
        let seg = target_world - p_world;
        let seg_len = seg.length();
        let world_dir = seg.normalize_or(Vec3::Y);
        let along = (distal_sibling.is_some() && seg_len >= 1e-4).then(|| (twist_world - p_world).dot(world_dir) / seg_len);

        // Determine driver & roll fraction. Names say nothing about the place: `twist_01` is next to
        // the hand on UE5 rigs and next to the elbow on others.
        // - Lower arm / calf twist: driven by distal child (hand / foot), more the nearer to it
        // - Upper arm / thigh twist: counter-driven by parent itself, more the nearer to the shoulder / hip
        let is_proximal = low.contains("upperarm") || low.contains("thigh") || low.contains("upper_arm");
        let (driver_bone, weight) = if is_proximal {
            (parent, along.map_or(-0.5, |t| -(1.0 - t).clamp(0.15, 0.85)))
        } else if let Some(sib) = distal_sibling {
            let w = match along.filter(|&t| t >= 0.05) {
                Some(t) => t.clamp(0.15, 0.85),
                // All helpers sit on the elbow: only the name is left to go by.
                None if low.contains("02") || low.contains("_2") => 0.75,
                None => 0.5,
            };
            (sib, w)
        } else {
            continue;
        };

        let axis_in = |b: usize| rest_world[b].inverse().transform_vector3(world_dir).normalize_or(Vec3::Y);
        bindings.push(TwistBinding {
            twist_bone: bi,
            driver_bone,
            weight,
            driver_local_axis: axis_in(driver_bone),
            twist_local_axis: axis_in(bi),
        });
    }
    bindings
}

/// Applies automatic twist distribution onto `pose` in place using detected bindings.
pub fn apply_auto_twist_bones(skeleton: &Skeleton, pose: &mut [Transform]) -> usize {
    let bindings = detect_twist_bindings(skeleton);
    apply_twist_bindings(skeleton, pose, &bindings)
}

/// Like `apply_auto_twist_bones`, but a twist bone the playing clip keys itself plays those keys, so
/// the window shows what an export holds. Two rotation keys, or one that is not the rest pose, count.
pub fn apply_auto_twist_bones_unkeyed(skeleton: &Skeleton, stack: Option<&LayerStack>, pose: &mut [Transform]) -> usize {
    let mut bindings = detect_twist_bindings(skeleton);
    if let Some(stack) = stack {
        bindings.retain(|b| !has_own_twist_keys(skeleton, stack, b.twist_bone));
    }
    apply_twist_bindings(skeleton, pose, &bindings)
}

fn has_own_twist_keys(skeleton: &Skeleton, stack: &LayerStack, bone: usize) -> bool {
    let keyed = |clip: &Clip, still: Quat| {
        clip.tracks
            .iter()
            .filter(|t| t.bone_index == bone)
            .any(|t| t.rotations.len() >= 2 || t.rotations.iter().any(|(_, q)| q.angle_between(still) > 0.01))
    };
    let rest = skeleton.bones[bone].rest_local.rotation;
    keyed(&stack.base, rest)
        || stack.layers.iter().filter(|l| l.enabled && (l.bone_mask.is_empty() || l.bone_mask.contains(&bone))).any(|l| {
            keyed(&l.clip, if l.mode == LayerMode::Additive { Quat::IDENTITY } else { rest })
        })
}

/// Returns how many twist bones are, or were, off their rest rotation.
pub fn apply_twist_bindings(
    skeleton: &Skeleton,
    pose: &mut [Transform],
    bindings: &[TwistBinding],
) -> usize {
    let mut updated = 0usize;
    for b in bindings {
        if b.twist_bone >= pose.len() || b.driver_bone >= pose.len() {
            continue;
        }
        let driver_rest = skeleton.bones[b.driver_bone].rest_local.rotation;
        let driver_delta = (driver_rest.conjugate() * pose[b.driver_bone].rotation).normalize();
        let roll = signed_twist(driver_delta, b.driver_local_axis);
        let share = Quat::from_axis_angle(b.twist_local_axis, roll * b.weight);
        let twist_rest = skeleton.bones[b.twist_bone].rest_local.rotation;
        let was = pose[b.twist_bone].rotation;
        // Written even with no roll, or baking again would leave an old wrong key in place.
        pose[b.twist_bone].rotation = (twist_rest * share).normalize();
        updated += usize::from(roll.abs() > 1e-5 || was.angle_between(twist_rest) > 0.01);
    }
    updated
}

/// Every frame of `stack`, the last one on its end.
fn frame_times(stack: &LayerStack) -> Vec<f64> {
    let (dur, fps) = (stack.duration(), stack.fps() as f64);
    let steps = ((dur * fps).round() as usize).max(1);
    (0..=steps).map(|f| if f == steps { dur } else { f as f64 / fps }).collect()
}

/// `stack` as the window shows it: the twist bones it does not key itself get their share of the roll on a layer
/// of its own. For files, which play only what is keyed.
pub fn with_auto_twist(skeleton: &Skeleton, stack: &LayerStack) -> LayerStack {
    bake_for_export(skeleton, stack, None).0
}

/// Export-only copy. Count the distinct helpers whose thickness actually changed in this clip.
pub fn with_volume_bake(model: &crate::mesh::Model, stack: &LayerStack) -> (LayerStack, usize) {
    bake_for_export(&model.skeleton, stack, Some(model))
}

fn bake_for_export(skeleton: &Skeleton, stack: &LayerStack, model: Option<&crate::mesh::Model>) -> (LayerStack, usize) {
    let mut out = stack.clone();
    let mut bindings = detect_twist_bindings(skeleton);
    bindings.retain(|b| !has_own_twist_keys(skeleton, stack, b.twist_bone));
    if bindings.is_empty() {
        return (out, 0);
    }
    let mut fit = model.map(|m| volume::Fit::new(m, stack, &bindings));
    let frames: Vec<_> = frame_times(stack)
        .into_iter()
        .map(|t| {
            let pose = stack.evaluate(skeleton, t);
            let mut twisted = pose.clone();
            apply_twist_bindings(skeleton, &mut twisted, &bindings);
            if let Some(fit) = &mut fit {
                fit.apply(skeleton, &mut twisted);
            }
            (t, pose, twisted)
        })
        .collect();
    if out.add_changed_bones_layer("Auto Twist", &frames, 1e-6) > 0 && stack.holds_between_keys() {
        out.active_clip_mut().interpolation = Interpolation::Step;
    }
    (out, fit.map_or(0, |f| f.count()))
}

mod volume;

/// Replace only disposable export copies, before animation-only export strips the mesh.
pub fn bake_fbx_volumes(model: &crate::mesh::Model, stacks: &mut [LayerStack]) -> Vec<usize> {
    stacks.iter_mut().map(|s| {
        let (baked, count) = with_volume_bake(model, s);
        *s = baked;
        count
    }).collect()
}

/// Bakes automatic twist bone keys into the active clip of `stack`, wherever a clip that plays has a key; on every
/// frame when a constraint moves the driver between them. The roll is read from the whole stack: a layer alone
/// does not know how the hand is turned. `only` limits it to those twist bones. Where nothing rolls there are no keys.
pub fn bake_auto_twist(skeleton: &Skeleton, stack: &mut LayerStack, only: Option<&[usize]>, eps: f64) -> usize {
    bake_auto_twist_with_limits(skeleton, stack, only, eps, true)
}

pub(crate) fn bake_auto_twist_with_limits(skeleton: &Skeleton, stack: &mut LayerStack, only: Option<&[usize]>, eps: f64, limits: bool) -> usize {
    let limiter = limits.then(|| crate::anatomy::Limiter::new(skeleton));
    let mut bindings = detect_twist_bindings(skeleton);
    bindings.retain(|b| only.is_none_or(|only| only.contains(&b.twist_bone)));
    let mut times = if stack.constraints.iter().any(|c| c.enabled) { frame_times(stack) } else { stack.base.all_key_times() };
    times.extend(stack.layers.iter().filter(|l| l.enabled).flat_map(|l| l.clip.all_key_times()));
    times.sort_by(f64::total_cmp);
    times.dedup_by(|b, a| *b - *a <= eps);
    let mut turned = 0;
    let poses: Vec<(f64, Vec<Transform>)> = times
        .into_iter()
        .map(|t| {
            let mut pose = stack.evaluate(skeleton, t);
            let before = limits.then(|| pose.clone());
            turned += apply_twist_bindings(skeleton, &mut pose, &bindings);
            if let (Some(l), Some(old)) = (&limiter, before) {
                let changed: Vec<_> = bindings.iter().map(|b| b.twist_bone).filter(|&b| old[b] != pose[b]).collect();
                l.clamp(skeleton, &old, &mut pose, &changed);
            }
            (t, pose)
        })
        .collect();
    if turned == 0 {
        return 0;
    }
    for (t, pose) in &poses {
        for b in &bindings {
            stack.set_bone_pose_at(skeleton, *t, b.twist_bone, pose[b.twist_bone], eps);
        }
    }
    poses.len() * bindings.len()
}

/// [`bake_auto_twist`] for a clip that stands alone.
pub fn bake_auto_twist_to_clip(skeleton: &Skeleton, clip: &mut Clip, only: Option<&[usize]>, eps: f64) -> usize {
    let mut stack = LayerStack::from_base(clip.clone());
    let written = bake_auto_twist(skeleton, &mut stack, only, eps);
    *clip = Clip { morph_tracks: stack.morph_tracks, ..stack.base };
    written
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skeleton::Bone;
    use glam::Mat4;

    fn arm_with_twist_skeleton() -> Skeleton {
        Skeleton {
            fbx_frames: false,
            bones: vec![
                Bone {
                    name: "lowerarm_l".into(),
                    parent: None,
                    rest_local: Transform::IDENTITY,
                    inverse_bind: Mat4::IDENTITY,
                },
                Bone {
                    name: "hand_l".into(),
                    parent: Some(0),
                    rest_local: Transform {
                        translation: Vec3::new(0.0, 0.3, 0.0),
                        ..Transform::IDENTITY
                    },
                    inverse_bind: Mat4::IDENTITY,
                },
                Bone {
                    name: "lowerarm_twist_01_l".into(),
                    parent: Some(0),
                    rest_local: Transform {
                        translation: Vec3::new(0.0, 0.15, 0.0),
                        ..Transform::IDENTITY
                    },
                    inverse_bind: Mat4::IDENTITY,
                },
            ],
        }
    }

    #[test]
    fn volume_bake_fbx_round_trip() {
        use crate::mesh::{Model, MeshPrimitive, SkinnedVertex};
        use serde_json::json;
        let mut skeleton = arm_with_twist_skeleton();
        for b in &mut skeleton.bones {
            b.inverse_bind = Mat4::from_translation(-b.rest_local.translation);
        }
        let mut vertices = [[0.05,0.15,0.0], [0.0,0.15,0.05], [-0.05,0.15,0.0]].map(|position| SkinnedVertex {
            position, normal: [0.,1.,0.], uv: [0.;2], joints: [0,2,0,0], weights: [0.5,0.5,0.,0.],
        }).to_vec();
        vertices.extend([[0.05,0.0,0.0], [0.0,0.0,0.05], [-0.05,0.0,0.0]].map(|position| SkinnedVertex {
            position, normal: [0.,1.,0.], uv: [0.;2], joints: [0,0,0,0], weights: [1.,0.,0.,0.],
        }));
        let model = Model {
            name: "arm".into(), skeleton, materials: vec![], clips: vec![],
            bounds_min: Vec3::new(-0.05, 0.0, -0.05), bounds_max: Vec3::new(0.05, 0.15, 0.05),
            primitives: vec![MeshPrimitive { name: "ring".into(), vertices, indices: vec![0,1,2,3,4,5],
                morph_targets: vec![], material_index: None }],
        };
        let sk = &model.skeleton;
        let mut clip = Clip::new_empty("turn", 1., 30.);
        let mut hand = sk.bones[1].rest_local;
        clip.set_bone_key(1, 0., hand, 1e-6);
        hand.rotation = Quat::from_rotation_y(std::f32::consts::FRAC_PI_2);
        clip.set_bone_key(1, 1., hand, 1e-6);
        let stack = LayerStack::from_base(clip);
        let mut keyed = stack.clone();
        keyed.base.set_bone_key(2, 1., Transform { scale: Vec3::splat(1.1), ..sk.bones[2].rest_local }, 1e-6);
        assert_eq!(with_volume_bake(&model, &keyed).1, 0);
        keyed.base.set_bone_key(2, 1., hand, 1e-6);
        assert_eq!(with_volume_bake(&model, &keyed).0.layers.len(), 0);
        let mut session = crate::AnimSession::default();
        session.model = Some(model.clone());
        session.stacks.push(LayerStack::from_base(Clip::new_empty("turn", 1., 30.)));
        session.active_stack = Some(0);
        session.execute_rpc("submit_production_intent", &json!({
            "purpose": "손목을 비틀며 보조 본 두께 보정을 확인하는 제스처 동작",
            "attack_type": "none",
            "loop": false,
            "style": { "preset": "beast", "action": "gesture", "rig": "nonhuman", "weapon": "none" }
        })).unwrap();
        session.stacks[0].base = stack.base;
        let check = session.execute_rpc("run_production_checks", &json!({})).unwrap();
        assert_eq!(check["status"], "passed", "{check}");
        let dir = std::env::temp_dir().join(format!("volume_roundtrip_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("arm.fbx");
        assert!(session.execute_rpc("export_fbx", &json!({"path":file,"dqs_bake":"yes"})).is_err());
        for preset in ["unreal","unity"] {
            let info = session.execute_rpc("export_fbx", &json!({"path":file,"preset":preset,"dqs_bake":true})).unwrap();
            assert_eq!(info["volume_bones_per_clip"], json!([1]));
            let back = crate::load_model(&file).unwrap();
            assert_eq!(back.skeleton.bones.len(), 3);
            let helper = back.skeleton.find_bone_by_name("lowerarm_twist_01_l").unwrap();
            let parent = back.skeleton.find_bone_by_name("lowerarm_l").unwrap();
            assert_eq!(back.skeleton.bones[helper].parent, Some(parent));
            let saved = LayerStack::from_base(back.clips[0].clone());
            let pose = saved.evaluate(&back.skeleton, 1.);
            let skin = back.skeleton.compute_skin_matrices(&pose);
            let v = Vec3::from_array(back.primitives[0].vertices[0].position);
            let point = (skin[parent].transform_point3(v) + skin[helper].transform_point3(v)) * 0.5;
            let center = back.skeleton.compute_world_matrices(&pose)[helper].w_axis.truncate();
            let radius = point.distance(center);
            let before = 0.05 * (std::f32::consts::PI / 8.).cos();
            eprintln!("{preset} radius {before} -> {radius}");
            assert!((radius - 0.05).abs() < (0.05 - before) * 0.3);
            assert!(saved.evaluate(&back.skeleton, 0.)[helper].scale.distance(Vec3::ONE) < 1e-4);
        }
        let report = session.execute_rpc("batch_export", &json!({"out_dir":dir, "format":"fbx_unreal",
            "anim_only":true,"dqs_bake":true})).unwrap();
        assert_eq!(report["volume_bones_per_clip"], json!([1]));
        let path = std::path::Path::new(report["files"][0].as_str().unwrap());
        let back = crate::load_model(path).unwrap();
        let helper = back.skeleton.find_bone_by_name("lowerarm_twist_01_l").unwrap();
        assert!(LayerStack::from_base(back.clips[0].clone()).evaluate(&back.skeleton, 1.)[helper].scale.x > 1.1);
        assert!(session.stacks[0].layers.is_empty());
        std::fs::remove_file(path).unwrap();
        std::fs::remove_file(file).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn swing_twist_separates_longitudinal_roll() {
        let twist_in = Quat::from_rotation_y(1.2);
        let swing_in = Quat::from_rotation_x(0.4);
        let combined = (swing_in * twist_in).normalize();
        let (sw, tw) = swing_twist_decompose(combined, Vec3::Y);
        assert!(tw.angle_between(twist_in) < 1e-4);
        assert!(sw.angle_between(swing_in) < 1e-4);
    }

    /// A forearm along +X with its helpers this far down it, then the hand; each bone's rest rotation given.
    fn forearm(helpers: &[(&str, f32, Quat)], hand: Quat) -> Skeleton {
        let at = |name: &str, parent, x: f32, q| Bone {
            name: name.into(),
            parent,
            rest_local: Transform::new(Vec3::new(x, 0.0, 0.0), q, Vec3::ONE),
            inverse_bind: Mat4::IDENTITY,
        };
        let mut bones = vec![at("lowerarm_r", None, 0.0, Quat::IDENTITY)];
        bones.extend(helpers.iter().map(|(name, t, q)| at(name, Some(0), 0.3 * t, *q)));
        bones.push(at("hand_r", Some(0), 0.3, hand));
        Skeleton { fbx_frames: false, bones }
    }

    #[test]
    fn twist_weights_follow_physical_position_along_forearm() {
        let still = Quat::IDENTITY;
        let weights = |helpers: &[(&str, f32, Quat)]| detect_twist_bindings(&forearm(helpers, still)).iter().map(|b| b.weight).collect::<Vec<_>>();
        let near = |got: Vec<f32>, want: &[f32]| assert!(got.len() == want.len() && got.iter().zip(want).all(|(g, w)| (g - w).abs() < 1e-3), "{got:?} instead of {want:?}");
        // UE5: 01 is next to the hand. The other way round follows the place too.
        near(weights(&[("lowerarm_twist_01_r", 0.67, still), ("lowerarm_twist_02_r", 0.33, still)]), &[0.67, 0.33]);
        near(weights(&[("lowerarm_twist_01_r", 0.33, still), ("lowerarm_twist_02_r", 0.67, still)]), &[0.33, 0.67]);
        near(weights(&[("lowerarm_twist_01_r", 0.1, still), ("lowerarm_twist_02_r", 1.0, still)]), &[0.15, 0.85]);
        // All on the elbow: the name decides.
        near(weights(&[("lowerarm_twist_01_r", 0.0, still), ("lowerarm_twist_02_r", 0.0, still)]), &[0.5, 0.75]);

        // An upper arm undoes its own roll, most at the shoulder.
        let mut arm = forearm(&[("upperarm_twist_01_r", 0.0, still), ("upperarm_twist_02_r", 0.67, still)], still);
        arm.bones[0].name = "upperarm_r".into();
        arm.bones[3].name = "lowerarm_r".into();
        let got = detect_twist_bindings(&arm);
        assert!(got.iter().all(|b| b.driver_bone == 0));
        near(got.iter().map(|b| b.weight).collect(), &[-0.85, -0.33]);
    }

    #[test]
    fn twist_respects_distinct_driver_and_twist_local_axes() {
        // The hand's own Y and the helper's own -Z run down the forearm.
        let hand = Quat::from_rotation_z(-std::f32::consts::FRAC_PI_2);
        let helper = Quat::from_rotation_y(-std::f32::consts::FRAC_PI_2);
        let skel = forearm(&[("lowerarm_twist_01_r", 0.67, helper)], hand);
        let b = detect_twist_bindings(&skel)[0];
        assert!(b.driver_local_axis.distance(Vec3::Y) < 1e-5 && b.twist_local_axis.distance(Vec3::NEG_Z) < 1e-5, "{b:?}");
        for deg in [80.0_f32, -80.0, 170.0] {
            // Rolled about the forearm, and bent: the bend must not reach the helper.
            let mut pose = skel.rest_pose();
            pose[2].rotation = Quat::from_rotation_x(deg.to_radians()) * Quat::from_rotation_z(0.4) * hand;
            apply_auto_twist_bones(&skel, &mut pose);
            let turned = pose[1].rotation * helper.inverse();
            assert!(turned.angle_between(Quat::from_rotation_x((deg * 0.67).to_radians())) < 0.01, "{deg}: {turned:?}");
        }
    }

    #[test]
    fn live_twist_leaves_keyed_twist_bones_alone_and_bake_takes_a_filter() {
        let still = Quat::IDENTITY;
        let skel = forearm(&[("lowerarm_twist_01_r", 0.67, still), ("lowerarm_twist_02_r", 0.33, still)], still);
        let roll = |b: usize, deg: f32| Transform { rotation: Quat::from_rotation_x(deg.to_radians()), ..skel.bones[b].rest_local };
        let angle = |pose: &[Transform], b: usize| signed_twist(pose[b].rotation, Vec3::X).to_degrees();
        let mut clip = Clip::new_empty("c", 1.0, 30.0);
        clip.set_bone_key(3, 0.0, roll(3, 0.0), 1e-5);
        clip.set_bone_key(3, 1.0, roll(3, 60.0), 1e-5);
        clip.set_bone_key(2, 0.0, roll(2, 0.0), 1e-5);
        let live = |clip: &Clip| {
            let stack = LayerStack::from_base(clip.clone());
            let mut pose = stack.evaluate(&skel, 1.0);
            apply_auto_twist_bones_unkeyed(&skel, Some(&stack), &mut pose);
            [angle(&pose, 1), angle(&pose, 2)]
        };
        let near = |got: [f32; 2], want: [f32; 2]| assert!((got[0] - want[0]).abs() < 0.1 && (got[1] - want[1]).abs() < 0.1, "{got:?} instead of {want:?}");
        // One key at rest is no choice of the animator's; a second one, or one off rest, is.
        near(live(&clip), [40.2, 19.8]);
        let mut keyed = clip.clone();
        keyed.set_bone_key(2, 1.0, roll(2, 5.0), 1e-5);
        near(live(&keyed), [40.2, 5.0]);
        let mut one = clip.clone();
        one.set_bone_key(2, 0.0, roll(2, 5.0), 1e-5);
        near(live(&one), [40.2, 5.0]);

        // An old wrong key on a frame where the hand is still goes too.
        let mut baked = one.clone();
        assert_eq!(bake_auto_twist_to_clip(&skel, &mut baked, Some(&[2]), 1e-5), 2);
        assert!(baked.tracks.iter().all(|t| t.bone_index != 1));
        let at = |t: f64| angle(&crate::clip::sample_pose(&skel, &baked, t), 2);
        assert!(at(0.0).abs() < 0.1 && (at(1.0) - 19.8).abs() < 0.1, "{} {}", at(0.0), at(1.0));
        assert_eq!(bake_auto_twist_to_clip(&skel, &mut baked, None, 1e-5), 4);
    }

    #[test]
    fn forearm_twist_receives_half_of_hand_roll() {
        let skel = arm_with_twist_skeleton();
        let bindings = detect_twist_bindings(&skel);
        assert_eq!(bindings.len(), 1);
        assert_eq!(bindings[0].twist_bone, 2);
        assert_eq!(bindings[0].driver_bone, 1);

        let mut pose = skel.rest_pose();
        pose[1].rotation = Quat::from_rotation_y(90.0_f32.to_radians());
        apply_auto_twist_bones(&skel, &mut pose);
        let (_, ang) = pose[2].rotation.to_axis_angle();
        assert!(
            (ang.to_degrees() - 45.0).abs() < 0.5,
            "expected ~45 deg forearm twist, got {}",
            ang.to_degrees()
        );
    }
}
