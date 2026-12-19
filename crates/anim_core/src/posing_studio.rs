//! Ergonomic Posing Studio core:
//! - Finger Grip Studio (curl, spread, thumb curl, and presets for L/R hands)
//! - Spline / Chain C-Curve, S-Curve, and Sine Wave poser (spine, tail, cape, tentacle)
//! - Global cross-project Pose Library with live 0..100% pose blending

use std::path::PathBuf;

use glam::{Quat, Vec3};
use serde::{Deserialize, Serialize};

use crate::clip::slerp_shortest;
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

fn classify_finger(name: &str) -> Option<(usize, bool)> {
    let l = name.to_ascii_lowercase();
    let finger = if l.contains("thumb") {
        0
    } else if l.contains("index") {
        1
    } else if l.contains("middle") || l.contains("mid_") {
        2
    } else if l.contains("ring") {
        3
    } else if l.contains("pinky") || l.contains("little") {
        4
    } else {
        return None;
    };
    let is_left = l.ends_with("_l")
        || l.ends_with(".l")
        || l.contains("left")
        || l.contains("_l_");
    let is_right = l.ends_with("_r")
        || l.ends_with(".r")
        || l.contains("right")
        || l.contains("_r_");
    if !is_left && !is_right {
        return None;
    }
    Some((finger, is_left))
}

/// Applies finger curl and spread to all detected finger bones on `side`. Returns modified bone indices.
pub fn apply_finger_grip(
    skeleton: &Skeleton,
    pose: &mut [Transform],
    side: HandSide,
    params: &FingerGripParams,
) -> Vec<usize> {
    let mut changed = Vec::new();
    let curls = [
        params.thumb_curl,
        params.index_curl,
        params.middle_curl,
        params.ring_curl,
        params.pinky_curl,
    ];
    let spread_weights = [-0.6_f32, -0.5, 0.0, 0.45, 0.9];

    for (bi, bone) in skeleton.bones.iter().enumerate() {
        if bi >= pose.len() {
            continue;
        }
        let Some((fi, is_left)) = classify_finger(&bone.name) else {
            continue;
        };
        let match_side = match side {
            HandSide::Left => is_left,
            HandSide::Right => !is_left,
            HandSide::Both => true,
        };
        if !match_side {
            continue;
        }
        let rest = bone.rest_local;
        let is_proximal = bone
            .parent
            .and_then(|p| skeleton.bones.get(p))
            .is_none_or(|pb| classify_finger(&pb.name).is_none());
        let curl_deg = curls[fi].clamp(-0.3, 1.2) * if fi == 0 { 42.0 } else { 78.0 };
        let spread_deg: f32 = if is_proximal {
            params.spread.clamp(-1.0, 1.0) * spread_weights[fi] * 18.0 * if is_left { 1.0 } else { -1.0 }
        } else {
            0.0
        };
        let q = Quat::from_rotation_z(curl_deg.to_radians())
            * Quat::from_rotation_y(spread_deg.to_radians());
        pose[bi].rotation = (rest.rotation * q).normalize();
        changed.push(bi);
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
        let p = Self::default_path();
        if let Some(parent) = p.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let json = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        std::fs::write(p, json).map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skeleton::Bone;
    use glam::Mat4;

    #[test]
    fn finger_grip_curls_only_requested_hand() {
        let skel = Skeleton {
            bones: vec![
                Bone { name: "index_01_l".into(), parent: None, rest_local: Transform::IDENTITY, inverse_bind: Mat4::IDENTITY },
                Bone { name: "index_01_r".into(), parent: None, rest_local: Transform::IDENTITY, inverse_bind: Mat4::IDENTITY },
            ],
        };
        let mut pose = skel.rest_pose();
        let changed = apply_finger_grip(&skel, &mut pose, HandSide::Left, &FingerGripParams::fist());
        assert_eq!(changed, vec![0]);
        assert!(pose[0].rotation.angle_between(Quat::IDENTITY) > 0.5);
        assert!(pose[1].rotation.angle_between(Quat::IDENTITY) < 1e-4);
    }

    #[test]
    fn blend_pose_asset_interpolates_smoothly() {
        let skel = Skeleton {
            bones: vec![Bone { name: "pelvis".into(), parent: None, rest_local: Transform::IDENTITY, inverse_bind: Mat4::IDENTITY }],
        };
        let mut map = std::collections::BTreeMap::new();
        map.insert("pelvis".into(), Transform { translation: Vec3::new(0.0, 2.0, 0.0), ..Transform::IDENTITY });
        let asset = PoseAsset { name: "High".into(), bone_transforms: map };
        let blended = blend_pose_asset(&skel, &skel.rest_pose(), &asset, 0.5, None);
        assert!((blended[0].translation.y - 1.0).abs() < 1e-4);
    }
}
