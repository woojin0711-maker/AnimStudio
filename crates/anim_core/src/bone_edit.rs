use serde::{Deserialize, Serialize};

use crate::clip::{dedup_sorted_times, Clip, Track};
use crate::layer::{LayerMode, LayerStack};
use crate::mesh::{Model, SkinnedVertex};
use crate::skeleton::{Bone, Skeleton, Transform};

/// A skeleton change saved in the project and replayed each time the model file is loaded.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum BoneEdit {
    Add {
        name: String,
        parent: String,
        rest_local: Transform,
    },
    Remove {
        name: String,
    },
}

/// Appends a bone under `parent` and returns its index. Appending keeps every existing
/// index (tracks, masks, colliders) valid. The new bone skins no vertices.
pub fn add_bone(
    model: &mut Model,
    name: &str,
    parent: usize,
    rest_local: Transform,
) -> Result<usize, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("본 이름을 입력하세요.".to_string());
    }
    let skel = &mut model.skeleton;
    if skel.bones.iter().any(|b| b.name == name) {
        return Err(format!("'{name}' 이름의 본이 이미 있습니다."));
    }
    if parent >= skel.bones.len() {
        return Err("부모 본이 없습니다.".to_string());
    }
    let world = skel.compute_world_matrices(&skel.rest_pose())[parent] * rest_local.to_mat4();
    skel.bones.push(Bone {
        name: name.to_string(),
        parent: Some(parent),
        rest_local,
        inverse_bind: world.inverse(),
    });
    Ok(skel.bones.len() - 1)
}

/// Removes bone `idx` like Blender does: its children move up to its parent keeping their rest
/// placement, and its skin weights go to the parent. The children's keys in `stacks` and in
/// `model.clips` are rewritten so the motion matches at every key time.
/// Returns old index -> new index (`None` for the removed bone).
pub fn remove_bone(
    model: &mut Model,
    idx: usize,
    stacks: &mut [LayerStack],
) -> Result<Vec<Option<usize>>, String> {
    let n = model.skeleton.bones.len();
    let parent = match model.skeleton.bones.get(idx).map(|b| b.parent) {
        None => return Err("본이 없습니다.".to_string()),
        Some(None) => return Err("루트 본은 지울 수 없습니다.".to_string()),
        Some(Some(p)) => p,
    };
    let remap: Vec<Option<usize>> = (0..n)
        .map(|i| match i.cmp(&idx) {
            std::cmp::Ordering::Less => Some(i),
            std::cmp::Ordering::Equal => None,
            std::cmp::Ordering::Greater => Some(i - 1),
        })
        .collect();
    let old = model.skeleton.clone();
    let children: Vec<usize> = (0..n).filter(|&i| old.bones[i].parent == Some(idx)).collect();

    for stack in stacks.iter_mut() {
        rewrite_stack(stack, &old, idx, &children, &remap);
    }
    for clip in &mut model.clips {
        let mut st = LayerStack::from_base(clip.clone());
        rewrite_stack(&mut st, &old, idx, &children, &remap);
        *clip = Clip { morph_tracks: st.morph_tracks, ..st.base };
    }

    let removed_rest = old.bones[idx].rest_local.to_mat4();
    model.skeleton.bones = old
        .bones
        .iter()
        .enumerate()
        .filter(|&(i, _)| i != idx)
        .map(|(_, b)| {
            let mut b = b.clone();
            if b.parent == Some(idx) {
                b.parent = Some(parent);
                b.rest_local = Transform::from_mat4_or_identity(removed_rest * b.rest_local.to_mat4());
            }
            b.parent = b.parent.and_then(|p| remap[p]);
            b
        })
        .collect();

    // Parents come before children, so the parent's index does not move.
    for prim in &mut model.primitives {
        for v in &mut prim.vertices {
            move_weights(v, idx, parent as u32);
        }
    }
    Ok(remap)
}

/// Replays saved edits on a freshly loaded model. Saved stacks are already edited, so only the model changes.
pub fn apply_bone_edits(model: &mut Model, edits: &[BoneEdit]) -> Result<(), String> {
    let find = |m: &Model, name: &str| {
        m.skeleton
            .bones
            .iter()
            .position(|b| b.name == name)
            .ok_or_else(|| format!("본 '{name}'을 찾을 수 없습니다."))
    };
    for edit in edits {
        match edit {
            BoneEdit::Add {
                name,
                parent,
                rest_local,
            } => {
                let p = find(model, parent)?;
                add_bone(model, name, p, *rest_local)?;
            }
            BoneEdit::Remove { name } => {
                let i = find(model, name)?;
                remove_bone(model, i, &mut [])?;
            }
        }
    }
    Ok(())
}

fn move_weights(v: &mut SkinnedVertex, idx: usize, parent: u32) {
    for j in &mut v.joints {
        match (*j as usize).cmp(&idx) {
            std::cmp::Ordering::Equal => *j = parent,
            std::cmp::Ordering::Greater => *j -= 1,
            std::cmp::Ordering::Less => {}
        }
    }
    // glTF allows one non-zero weight per joint, so merge the slots that now point at the parent.
    for k in 0..4 {
        for m in (k + 1)..4 {
            if v.joints[m] == v.joints[k] && v.weights[m] != 0.0 {
                v.weights[k] += v.weights[m];
                v.weights[m] = 0.0;
            }
        }
    }
}

fn compose(a: Transform, b: Transform) -> Transform {
    Transform::from_mat4_or_identity(a.to_mat4() * b.to_mat4())
}

/// The additive key that turns `under` into `target` (same formula as `LayerStack::set_bone_pose_at`).
fn additive_delta(under: Transform, target: Transform) -> Transform {
    let div = |a: f32, b: f32| if b.abs() > 1e-5 { a / b } else { 1.0 };
    Transform::new(
        target.translation - under.translation,
        under.rotation.inverse() * target.rotation,
        glam::Vec3::new(
            div(target.scale.x, under.scale.x),
            div(target.scale.y, under.scale.y),
            div(target.scale.z, under.scale.z),
        ),
    )
}

/// Level 0 is the base clip, level `k` is layer `k - 1`.
fn level_tracks(stack: &LayerStack, level: usize, bone: usize) -> Option<&Track> {
    let (clip, mask) = match level {
        0 => (&stack.base, &[][..]),
        _ => {
            let l = &stack.layers[level - 1];
            (&l.clip, &l.bone_mask[..])
        }
    };
    if !mask.is_empty() && !mask.contains(&bone) {
        return None;
    }
    clip.tracks.iter().find(|t| t.bone_index == bone)
}

fn rewrite_stack(
    stack: &mut LayerStack,
    old: &Skeleton,
    r: usize,
    children: &[usize],
    remap: &[Option<usize>],
) {
    let levels = stack.layers.len() + 1;
    // New child tracks per level, computed from the untouched stack before anything changes.
    let mut new_tracks: Vec<Vec<Track>> = vec![Vec::new(); levels];
    let mut times: Vec<Vec<f64>> = vec![Vec::new(); children.len()];
    for level in 0..levels {
        let mut forced = stack.clone();
        let additive = level > 0 && {
            let l = &mut forced.layers[level - 1];
            l.enabled = true;
            l.weight = 1.0;
            l.weight_keys.clear();
            l.active_range = None;
            l.mode == LayerMode::Additive
        };
        let tr_r = level_tracks(stack, level, r);
        for (ci, &c) in children.iter().enumerate() {
            let tr_c = level_tracks(stack, level, c);
            if tr_r.is_none() && tr_c.is_none() {
                continue;
            }
            // Keys from lower levels too: the child's new value depends on them.
            times[ci].extend(tr_r.iter().chain(tr_c.iter()).flat_map(|t| t.key_times()));
            dedup_sorted_times(&mut times[ci], 1e-4);
            let has = |f: fn(&Track) -> bool| tr_r.is_some_and(f) || tr_c.is_some_and(f);
            let write_t = tr_r.is_some_and(|t| !t.is_empty()) || tr_c.is_some_and(|t| !t.translations.is_empty());
            let write_r = has(|t| !t.rotations.is_empty());
            let write_s = has(|t| !t.scales.is_empty());
            let mut track = Track::new(c);
            for &t in &times[ci] {
                let up = forced.evaluate_up_to(old, t, level);
                let mut val = compose(up[r], up[c]);
                if additive {
                    let low = forced.evaluate_up_to(old, t, level - 1);
                    val = additive_delta(compose(low[r], low[c]), val);
                }
                if write_t {
                    track.translations.push((t, val.translation));
                }
                if write_r {
                    track.rotations.push((t, val.rotation));
                }
                if write_s {
                    track.scales.push((t, val.scale));
                }
            }
            if !track.is_empty() {
                new_tracks[level].push(track);
            }
        }
    }

    for (level, written) in new_tracks.into_iter().enumerate() {
        let (clip, mask) = match level {
            0 => (&mut stack.base, None),
            _ => {
                let l = &mut stack.layers[level - 1];
                (&mut l.clip, Some(&mut l.bone_mask))
            }
        };
        clip.tracks
            .retain(|t| t.bone_index != r && !written.iter().any(|w| w.bone_index == t.bone_index));
        for t in &mut clip.tracks {
            t.bone_index = remap.get(t.bone_index).copied().flatten().unwrap_or(t.bone_index);
        }
        if let Some(mask) = mask {
            if !mask.is_empty() {
                let mut m: Vec<usize> = mask.iter().filter_map(|&b| remap.get(b).copied().flatten()).collect();
                m.extend(written.iter().filter_map(|w| remap[w.bone_index]));
                m.sort_unstable();
                m.dedup();
                *mask = m;
            }
        }
        for mut t in written {
            t.bone_index = remap[t.bone_index].unwrap_or(t.bone_index);
            let pos = clip.tracks.partition_point(|x| x.bone_index < t.bone_index);
            clip.tracks.insert(pos, t);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clip::Clip;
    use crate::ik::tests::humanoid_skeleton;
    use crate::mesh::MeshPrimitive;
    use glam::{Quat, Vec3};

    fn model() -> Model {
        let v = |joints: [u32; 4], weights: [f32; 4]| SkinnedVertex {
            position: [0.0; 3],
            normal: [0.0, 1.0, 0.0],
            uv: [0.0; 2],
            joints,
            weights,
        };
        Model {
            name: "t".into(),
            skeleton: humanoid_skeleton(),
            primitives: vec![MeshPrimitive {
                name: "p".into(),
                // spine_02 (4) and spine_03 (5), then one that already lists the parent spine_01 (3).
                vertices: vec![v([4, 5, 0, 0], [0.7, 0.3, 0.0, 0.0]), v([3, 4, 9, 0], [0.2, 0.5, 0.3, 0.0])],
                indices: vec![],
                material_index: None,
                morph_targets: vec![],
            }],
            materials: vec![],
            clips: vec![],
            bounds_min: Vec3::ZERO,
            bounds_max: Vec3::ONE,
        }
    }

    fn rot(axis: Vec3, deg: f32) -> Quat {
        Quat::from_axis_angle(axis, deg.to_radians())
    }

    /// spine_02 (4) and its children are animated in the base, an override layer and an additive layer.
    fn stack(skel: &Skeleton) -> LayerStack {
        let rest = |i: usize| skel.bones[i].rest_local;
        let with_rot = |i: usize, q: Quat| Transform { rotation: rest(i).rotation * q, ..rest(i) };
        let mut st = LayerStack::from_base(Clip::new_empty("c", 1.0, 30.0));
        st.base.set_bone_key(4, 0.0, with_rot(4, rot(Vec3::X, 10.0)), 1e-4);
        st.base.set_bone_key(4, 1.0, with_rot(4, rot(Vec3::Z, 30.0)), 1e-4);
        st.base.set_bone_key_channels(5, 0.5, None, Some(rot(Vec3::Y, 20.0)), None, 1e-4);
        let li = st.add_layer("ovr", LayerMode::Override);
        st.layers[li].clip.set_bone_key_channels(4, 0.3, None, Some(rot(Vec3::Y, -25.0)), None, 1e-4);
        st.layers[li].bone_mask = vec![4];
        let li = st.add_layer("add", LayerMode::Additive);
        st.layers[li].clip.set_bone_key_channels(8, 0.7, None, Some(rot(Vec3::X, 15.0)), None, 1e-4);
        st
    }

    #[test]
    fn removing_a_middle_bone_keeps_the_world_motion_and_moves_weights_to_the_parent() {
        let mut m = model();
        let mut stacks = vec![stack(&m.skeleton)];
        let before: Vec<_> = [0.0, 0.3, 0.5, 0.7, 1.0]
            .iter()
            .map(|&t| m.skeleton.compute_world_matrices(&stacks[0].evaluate(&m.skeleton, t)))
            .collect();

        let remap = remove_bone(&mut m, 4, &mut stacks).unwrap();
        assert_eq!(m.skeleton.bones.len(), 23);
        assert_eq!(m.skeleton.bones[4].name, "spine_03");
        assert_eq!(m.skeleton.bones[4].parent, Some(3));
        assert_eq!(m.skeleton.bones[7].parent, Some(4), "clavicle_l follows spine_03 to its new index");
        assert_eq!(stacks[0].layers[0].bone_mask, vec![4], "override mask now names spine_03");

        for (k, &t) in [0.0, 0.3, 0.5, 0.7, 1.0].iter().enumerate() {
            let after = m.skeleton.compute_world_matrices(&stacks[0].evaluate(&m.skeleton, t));
            for (old_i, new_i) in remap.iter().enumerate() {
                let Some(new_i) = *new_i else { continue };
                let (a, b) = (before[k][old_i].w_axis, after[new_i].w_axis);
                assert!((a - b).length() < 1e-4, "t={t} bone {old_i}: {a} vs {b}");
                let (qa, qb) = (
                    before[k][old_i].to_scale_rotation_translation().1,
                    after[new_i].to_scale_rotation_translation().1,
                );
                assert!(qa.angle_between(qb) < 1e-3, "t={t} bone {old_i} rotation");
            }
        }

        let v = &m.primitives[0].vertices;
        assert_eq!((v[0].joints, v[0].weights), ([3, 4, 0, 0], [0.7, 0.3, 0.0, 0.0]));
        assert_eq!(v[1].joints[0], 3);
        assert!((v[1].weights[0] - 0.7).abs() < 1e-6 && v[1].weights[1] == 0.0, "{:?}", v[1]);
        assert_eq!(v[1].joints[2], 8, "upperarm_l shifted down one");
    }

    #[test]
    fn real_glb_spine_removal_keeps_world_motion_at_keys() {
        let path = std::path::Path::new(r"D:\3dmaking\outputs\heavenly_demon_motion\HeavenlyDemon_motions.glb");
        if !path.exists() {
            eprintln!("skipped: {} missing", path.display());
            return;
        }
        let mut m = crate::io::load_model(path).unwrap();
        let skel = &m.skeleton;
        let has_child = |i: usize| skel.bones.iter().any(|b| b.parent == Some(i));
        let idx = (0..skel.bones.len())
            .filter(|&i| skel.bones[i].parent.is_some() && has_child(i))
            .find(|&i| skel.bones[i].name.to_ascii_lowercase().contains("spine"))
            .expect("a spine bone with children");
        let mut stacks: Vec<LayerStack> = m.clips.iter().take(2).cloned().map(LayerStack::from_base).collect();
        let times = stacks[0].base.all_key_times();
        let before: Vec<_> = times.iter().map(|&t| m.skeleton.compute_world_matrices(&stacks[0].evaluate(&m.skeleton, t))).collect();
        let name = m.skeleton.bones[idx].name.clone();

        let remap = remove_bone(&mut m, idx, &mut stacks).unwrap();
        let mut worst = 0.0_f32;
        for (k, &t) in times.iter().enumerate() {
            let after = m.skeleton.compute_world_matrices(&stacks[0].evaluate(&m.skeleton, t));
            for (old_i, new_i) in remap.iter().enumerate() {
                if let Some(new_i) = *new_i {
                    worst = worst.max((before[k][old_i].w_axis - after[new_i].w_axis).length());
                }
            }
        }
        eprintln!("removed {name}: {} key times, worst joint drift {worst}", times.len());
        assert!(worst < 1e-3, "joint drift {worst}");
    }

    #[test]
    fn root_cannot_be_removed_and_added_bones_keep_existing_indices() {
        let mut m = model();
        assert!(remove_bone(&mut m, 0, &mut []).is_err());
        let rest = Transform::new(Vec3::new(0.0, 0.1, 0.0), Quat::IDENTITY, Vec3::ONE);
        let i = add_bone(&mut m, "weapon", 15, rest).unwrap();
        assert_eq!(i, 24);
        assert_eq!(m.skeleton.bones[15].name, "hand_r");
        assert!(add_bone(&mut m, "weapon", 15, rest).is_err(), "duplicate name");
        let world = m.skeleton.compute_world_matrices(&m.skeleton.rest_pose());
        assert!((world[24] * m.skeleton.bones[24].inverse_bind).abs_diff_eq(glam::Mat4::IDENTITY, 1e-5));
    }

    #[test]
    fn replaying_saved_edits_rebuilds_the_same_skeleton() {
        let rest = Transform::new(Vec3::new(0.0, 0.1, 0.0), Quat::IDENTITY, Vec3::ONE);
        let mut direct = model();
        add_bone(&mut direct, "weapon", 15, rest).unwrap();
        remove_bone(&mut direct, 4, &mut []).unwrap();

        let mut replayed = model();
        let edits = vec![
            BoneEdit::Add { name: "weapon".into(), parent: "hand_r".into(), rest_local: rest },
            BoneEdit::Remove { name: "spine_02".into() },
        ];
        apply_bone_edits(&mut replayed, &edits).unwrap();
        let names = |m: &Model| m.skeleton.bones.iter().map(|b| (b.name.clone(), b.parent)).collect::<Vec<_>>();
        assert_eq!(names(&direct), names(&replayed));
        assert_eq!(replayed.skeleton.bones[23].name, "weapon");
        assert_eq!(replayed.skeleton.bones[23].parent, Some(14));
        assert!(apply_bone_edits(&mut replayed, &[BoneEdit::Remove { name: "nope".into() }]).is_err());
    }
}
