//! Ergonomic Posing Studio core:
//! - Finger Grip Studio (curl, spread, thumb curl, and presets for L/R hands)
//! - Spline / Chain C-Curve, S-Curve, and Sine Wave poser (spine, tail, cape, tentacle)
//! - Global cross-project Pose Library with live 0..100% pose blending

use std::path::PathBuf;

use glam::{Quat, Vec3};
use serde::{Deserialize, Serialize};

use crate::clip::slerp_shortest;
use crate::motion_ops::{bone_for_role, finger_pose};
use crate::pose_tools::{collect_subtree_bones, PoseAsset};
use crate::skeleton::{Skeleton, Transform};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HandSide {
    Left,
    Right,
    Both,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FingerGripParams {
    pub thumb_curl: f32,
    pub index_curl: f32,
    pub middle_curl: f32,
    pub ring_curl: f32,
    pub pinky_curl: f32,
    pub spread: f32,
}

impl Default for FingerGripParams {
    fn default() -> Self {
        Self::relaxed()
    }
}

impl FingerGripParams {
    pub fn open() -> Self {
        Self { thumb_curl: 0.0, index_curl: 0.0, middle_curl: 0.0, ring_curl: 0.0, pinky_curl: 0.0, spread: 0.35 }
    }
    pub fn relaxed() -> Self {
        Self { thumb_curl: 0.2, index_curl: 0.22, middle_curl: 0.28, ring_curl: 0.34, pinky_curl: 0.4, spread: 0.05 }
    }
    pub fn fist() -> Self {
        Self { thumb_curl: 0.85, index_curl: 1.0, middle_curl: 1.0, ring_curl: 1.0, pinky_curl: 1.0, spread: -0.1 }
    }
    pub fn sword_grip() -> Self {
        Self { thumb_curl: 0.72, index_curl: 0.85, middle_curl: 0.90, ring_curl: 0.92, pinky_curl: 0.95, spread: 0.0 }
    }
    pub fn trigger_grip() -> Self {
        Self { thumb_curl: 0.65, index_curl: 0.32, middle_curl: 0.92, ring_curl: 0.95, pinky_curl: 0.95, spread: 0.0 }
    }
    pub fn point() -> Self {
        Self { thumb_curl: 0.7, index_curl: 0.0, middle_curl: 1.0, ring_curl: 1.0, pinky_curl: 1.0, spread: 0.0 }
    }
    pub fn peace() -> Self {
        Self { thumb_curl: 0.8, index_curl: 0.0, middle_curl: 0.0, ring_curl: 1.0, pinky_curl: 1.0, spread: 0.5 }
    }
}

/// Applies finger curl and spread to all detected finger bones on `side`. Returns modified bone indices.
/// Delegates axis detection and per-phalanx bending to `motion_ops::finger_pose` so metacarpal bones
/// stay untouched and any rig axis convention bends toward the palm.
pub fn apply_finger_grip(
    skeleton: &Skeleton,
    pose: &mut [Transform],
    side: HandSide,
    params: &FingerGripParams,
) -> Vec<usize> {
    let hand_roles: &[&str] = match side {
        HandSide::Left => &["Hand_L"],
        HandSide::Right => &["Hand_R"],
        HandSide::Both => &["Hand_L", "Hand_R"],
    };
    let curls = [
        params.thumb_curl.clamp(-0.3, 1.2),
        params.index_curl.clamp(-0.3, 1.2),
        params.middle_curl.clamp(-0.3, 1.2),
        params.ring_curl.clamp(-0.3, 1.2),
        params.pinky_curl.clamp(-0.3, 1.2),
    ];
    let spread = params.spread.clamp(-1.0, 1.0);
    let mut changed = Vec::new();
    for &role in hand_roles {
        let Some(hand) = bone_for_role(skeleton, role) else {
            continue;
        };
        for (bi, rot) in finger_pose(skeleton, hand, curls, spread) {
            if bi < pose.len() {
                pose[bi].rotation = rot;
                changed.push(bi);
            }
        }
    }
    changed
}

/// Applies a smooth C-curve, S-curve, twist, or sine wave across an ordered bone chain
/// (such as spine, tail, wing, cape, or tentacle).
pub fn apply_chain_curve(
    skeleton: &Skeleton,
    pose: &mut [Transform],
    chain: &[usize],
    pitch_deg: f32,
    yaw_deg: f32,
    s_curve_deg: f32,
    wave_phase: f32,
) -> Vec<usize> {
    if chain.is_empty() {
        return Vec::new();
    }
    let n = chain.len().max(1) as f32;
    let mut changed = Vec::new();
    for (i, &bi) in chain.iter().enumerate() {
        if bi >= pose.len() {
            continue;
        }
        let u = (i as f32 + 0.5) / n;
        let s_wave = (u * std::f32::consts::TAU + wave_phase).sin();
        let dp = (pitch_deg / n + s_curve_deg * s_wave / n).to_radians();
        let dy = (yaw_deg / n + s_curve_deg * 0.5 * (u * std::f32::consts::TAU + wave_phase).cos() / n).to_radians();
        let rest = skeleton.bones[bi].rest_local;
        let q = Quat::from_rotation_x(dp) * Quat::from_rotation_y(dy);
        pose[bi].rotation = (rest.rotation * q).normalize();
        changed.push(bi);
    }
    changed
}

/// Blends a saved `PoseAsset` into `base_pose` by `alpha` (`0.0..1.0`), optionally filtered to
/// `filter_root`'s subtree.
pub fn blend_pose_asset(
    skeleton: &Skeleton,
    base_pose: &[Transform],
    asset: &PoseAsset,
    alpha: f32,
    filter_root: Option<usize>,
) -> Vec<Transform> {
    let mut out = base_pose.to_vec();
    let alpha = alpha.clamp(0.0, 1.0);
    let allowed: Option<Vec<usize>> = filter_root.map(|r| collect_subtree_bones(skeleton, r));
    for (bone_name, &target_tf) in &asset.bone_transforms {
        let Some(bi) = skeleton.find_bone_by_name(bone_name) else {
            continue;
        };
        if bi >= out.len() {
            continue;
        }
        if let Some(ref allow) = allowed {
            if !allow.contains(&bi) {
                continue;
            }
        }
        let cur = base_pose[bi];
        out[bi] = Transform {
            translation: cur.translation.lerp(target_tf.translation, alpha),
            rotation: slerp_shortest(cur.rotation, target_tf.rotation, alpha),
            scale: cur.scale.lerp(target_tf.scale, alpha).clamp(Vec3::splat(0.05), Vec3::splat(10.0)),
        };
    }
    out
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GlobalPoseEntry {
    pub id: String,
    pub tag: String,
    pub pose: PoseAsset,
}

/// Cross-project pose library stored under `%APPDATA%\AnimStudio\global_poses.json`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GlobalPoseStore {
    pub entries: Vec<GlobalPoseEntry>,
}

impl GlobalPoseStore {
    pub fn default_path() -> PathBuf {
        if let Some(appdata) = std::env::var_os("APPDATA") {
            PathBuf::from(appdata).join("AnimStudio").join("global_poses.json")
        } else {
            std::env::temp_dir().join("animstudio_global_poses.json")
        }
    }

    pub fn load_default() -> Self {
        let p = Self::default_path();
        std::fs::read_to_string(p)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save_default(&self) -> Result<(), String> {
        self.save_to(&Self::default_path())
    }

    pub fn save_to(&self, p: &std::path::Path) -> Result<(), String> {
        if let Some(parent) = p.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let json = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        crate::project::write_then_rename(p, json.as_bytes()).map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::motion_ops::finger_curl;
    use crate::skeleton::Bone;
    use glam::Mat4;

    fn make_hand_skeleton() -> Skeleton {
        let mut bones = vec![
            Bone { name: "pelvis".into(), parent: None, rest_local: Transform::IDENTITY, inverse_bind: Mat4::IDENTITY },
            Bone {
                name: "hand_l".into(),
                parent: Some(0),
                rest_local: Transform::new(Vec3::new(0.5, 1.0, 0.0), Quat::IDENTITY, Vec3::ONE),
                inverse_bind: Mat4::IDENTITY,
            },
            Bone {
                name: "hand_r".into(),
                parent: Some(0),
                rest_local: Transform::new(Vec3::new(-0.5, 1.0, 0.0), Quat::IDENTITY, Vec3::ONE),
                inverse_bind: Mat4::IDENTITY,
            },
        ];
        // Both hands palm-down (-Y), fingers extending outward (+X for L, -X for R), thumb forward (+Z).
        for (hand_idx, suffix, dir_x) in [(1usize, "l", 1.0_f32), (2usize, "r", -1.0_f32)] {
            for (finger, z) in [("index", 0.03), ("middle", 0.01), ("ring", -0.01), ("pinky", -0.03)] {
                let meta_idx = bones.len();
                bones.push(Bone {
                    name: format!("{finger}_metacarpal_{suffix}"),
                    parent: Some(hand_idx),
                    rest_local: Transform::new(Vec3::new(dir_x * 0.04, 0.0, z * 0.5), Quat::IDENTITY, Vec3::ONE),
                    inverse_bind: Mat4::IDENTITY,
                });
                let mut parent = meta_idx;
                for (n, dx, dz) in [(1, 0.05, z * 0.5), (2, 0.04, 0.0), (3, 0.03, 0.0)] {
                    bones.push(Bone {
                        name: format!("{finger}_0{n}_{suffix}"),
                        parent: Some(parent),
                        rest_local: Transform::new(Vec3::new(dir_x * dx, 0.0, dz), Quat::IDENTITY, Vec3::ONE),
                        inverse_bind: Mat4::IDENTITY,
                    });
                    parent = bones.len() - 1;
                }
            }
            let mut parent = hand_idx;
            for (n, pos) in [
                (1, Vec3::new(dir_x * 0.03, -0.01, 0.04)),
                (2, Vec3::new(dir_x * 0.03, 0.0, 0.03)),
                (3, Vec3::new(dir_x * 0.025, 0.0, 0.015)),
            ] {
                bones.push(Bone {
                    name: format!("thumb_0{n}_{suffix}"),
                    parent: Some(parent),
                    rest_local: Transform::new(pos, Quat::IDENTITY, Vec3::ONE),
                    inverse_bind: Mat4::IDENTITY,
                });
                parent = bones.len() - 1;
            }
        }
        Skeleton { fbx_frames: false, bones }
    }

    #[test]
    fn finger_grip_skips_metacarpals_curls_to_palm_and_respects_hand_side() {
        let skel = make_hand_skeleton();
        let mut pose = skel.rest_pose();
        let rest_world = skel.compute_world_matrices(&pose);

        let changed = apply_finger_grip(&skel, &mut pose, HandSide::Left, &FingerGripParams::fist());
        // 5 fingers * 3 phalanges = 15 bones on left hand; no metacarpals, no right hand bones.
        assert_eq!(changed.len(), 15);
        for &bi in &changed {
            let name = &skel.bones[bi].name;
            assert!(!name.contains("metacarpal"), "metacarpal must never be bent: {name}");
            assert!(name.ends_with("_l"), "only left hand bones should change: {name}");
        }
        // Right hand untouched
        let r_index = skel.find_bone_by_name("index_01_r").unwrap();
        assert!(pose[r_index].rotation.angle_between(skel.bones[r_index].rest_local.rotation) < 1e-5);
        // Metacarpals untouched
        for name in ["index_metacarpal_l", "middle_metacarpal_l", "ring_metacarpal_l", "pinky_metacarpal_l"] {
            let bi = skel.find_bone_by_name(name).unwrap();
            assert!(pose[bi].rotation.angle_between(skel.bones[bi].rest_local.rotation) < 1e-5);
        }
        // Fingertips move toward palm (-Y in hand frame)
        let fist_world = skel.compute_world_matrices(&pose);
        let hand_l = skel.find_bone_by_name("hand_l").unwrap();
        for tip_name in ["index_03_l", "middle_03_l", "ring_03_l", "pinky_03_l"] {
            let tip = skel.find_bone_by_name(tip_name).unwrap();
            let before = rest_world[hand_l].inverse().transform_point3(rest_world[tip].w_axis.truncate());
            let after = fist_world[hand_l].inverse().transform_point3(fist_world[tip].w_axis.truncate());
            assert!(after.y < before.y - 0.04, "{tip_name} must curl toward palm (-Y): {before} -> {after}");
        }
    }

    #[test]
    fn finger_grip_zero_one_zero_returns_to_rest_and_matches_finger_curl() {
        let skel = make_hand_skeleton();
        let rest = skel.rest_pose();
        let mut pose = rest.clone();

        // 0 -> 1 -> 0 round-trip
        let zero = FingerGripParams {
            thumb_curl: 0.0,
            index_curl: 0.0,
            middle_curl: 0.0,
            ring_curl: 0.0,
            pinky_curl: 0.0,
            spread: 0.0,
        };
        apply_finger_grip(&skel, &mut pose, HandSide::Both, &zero);
        apply_finger_grip(&skel, &mut pose, HandSide::Both, &FingerGripParams::fist());
        apply_finger_grip(&skel, &mut pose, HandSide::Both, &zero);
        for (i, (a, b)) in pose.iter().zip(&rest).enumerate() {
            assert!(
                a.rotation.angle_between(b.rotation) < 1e-5,
                "bone {} did not return to rest on 0->1->0",
                skel.bones[i].name
            );
        }

        // Exact parity with finger_curl(amount = 1.0)
        let one_no_spread = FingerGripParams {
            thumb_curl: 1.0,
            index_curl: 1.0,
            middle_curl: 1.0,
            ring_curl: 1.0,
            pinky_curl: 1.0,
            spread: 0.0,
        };
        apply_finger_grip(&skel, &mut pose, HandSide::Right, &one_no_spread);
        let hand_r = skel.find_bone_by_name("hand_r").unwrap();
        for (bi, expected_rot) in finger_curl(&skel, hand_r, 1.0) {
            assert!(
                pose[bi].rotation.angle_between(expected_rot) < 1e-5,
                "bone {} diverged from finger_curl",
                skel.bones[bi].name
            );
        }
    }

    #[test]
    fn blend_pose_asset_interpolates_smoothly() {
        let skel = Skeleton {
            fbx_frames: false,
            bones: vec![Bone { name: "pelvis".into(), parent: None, rest_local: Transform::IDENTITY, inverse_bind: Mat4::IDENTITY }],
        };
        let mut map = std::collections::BTreeMap::new();
        map.insert("pelvis".into(), Transform { translation: Vec3::new(0.0, 2.0, 0.0), ..Transform::IDENTITY });
        let asset = PoseAsset { name: "High".into(), bone_transforms: map };
        let blended = blend_pose_asset(&skel, &skel.rest_pose(), &asset, 0.5, None);
        assert!((blended[0].translation.y - 1.0).abs() < 1e-4);
    }
}
