use glam::{Quat, Vec3};
use serde::{Deserialize, Serialize};

use crate::skeleton::{Skeleton, Transform};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Track {
    pub bone_index: usize,
    pub translations: Vec<(f64, Vec3)>,
    pub rotations: Vec<(f64, Quat)>,
    pub scales: Vec<(f64, Vec3)>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Clip {
    pub name: String,
    pub duration: f64,
    pub fps: f32,
    pub tracks: Vec<Track>,
}

pub fn sample_pose(skeleton: &Skeleton, clip: &Clip, time_sec: f64) -> Vec<Transform> {
    let mut pose = skeleton.rest_pose();
    let t = if clip.duration > 0.0 {
        time_sec.clamp(0.0, clip.duration)
    } else {
        0.0
    };

    for track in &clip.tracks {
        let Some(bone_tf) = pose.get_mut(track.bone_index) else {
            continue;
        };
        if let Some(tr) = sample_vec3(&track.translations, t) {
            bone_tf.translation = tr;
        }
        if let Some(rot) = sample_quat(&track.rotations, t) {
            bone_tf.rotation = rot;
        }
        if let Some(sc) = sample_vec3(&track.scales, t) {
            bone_tf.scale = sc;
        }
    }
    pose
}

fn sample_vec3(keys: &[(f64, Vec3)], t: f64) -> Option<Vec3> {
    if keys.is_empty() {
        return None;
    }
    if keys.len() == 1 || t <= keys[0].0 {
        return Some(keys[0].1);
    }
    let last = keys.len() - 1;
    if t >= keys[last].0 {
        return Some(keys[last].1);
    }
    let idx = keys.partition_point(|k| k.0 <= t);
    let i0 = idx.saturating_sub(1);
    let i1 = idx.min(last);
    let (t0, v0) = keys[i0];
    let (t1, v1) = keys[i1];
    let dt = t1 - t0;
    if dt <= 1e-9 {
        return Some(v0);
    }
    let alpha = ((t - t0) / dt) as f32;
    Some(v0.lerp(v1, alpha))
}

pub fn slerp_shortest(q0: Quat, mut q1: Quat, alpha: f32) -> Quat {
    let q0 = q0.normalize();
    q1 = q1.normalize();
    if q0.dot(q1) < 0.0 {
        q1 = -q1;
    }
    q0.slerp(q1, alpha).normalize()
}

fn sample_quat(keys: &[(f64, Quat)], t: f64) -> Option<Quat> {
    if keys.is_empty() {
        return None;
    }
    if keys.len() == 1 || t <= keys[0].0 {
        return Some(keys[0].1.normalize());
    }
    let last = keys.len() - 1;
    if t >= keys[last].0 {
        return Some(keys[last].1.normalize());
    }
    let idx = keys.partition_point(|k| k.0 <= t);
    let i0 = idx.saturating_sub(1);
    let i1 = idx.min(last);
    let (t0, q0) = keys[i0];
    let (t1, q1) = keys[i1];
    let dt = t1 - t0;
    if dt <= 1e-9 {
        return Some(q0.normalize());
    }
    let alpha = ((t - t0) / dt) as f32;
    Some(slerp_shortest(q0, q1, alpha))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skeleton::Bone;

    #[test]
    fn clip_slerp_shortest_arc() {
        let q0 = Quat::from_rotation_y(0.2);
        let q1 = -Quat::from_rotation_y(0.4); // opposite hemisphere representation of +0.4 rad
        let mid = slerp_shortest(q0, q1, 0.5);
        let expected = Quat::from_rotation_y(0.3);
        let dot = mid.dot(expected).abs();
        assert!(dot > 0.9999, "slerp took long arc: dot={dot}");

        // Also test via Track sampling
        let skel = Skeleton {
            bones: vec![Bone {
                name: "root".into(),
                parent: None,
                rest_local: Transform::IDENTITY,
                inverse_bind: glam::Mat4::IDENTITY,
            }],
        };
        let clip = Clip {
            name: "test".into(),
            duration: 1.0,
            fps: 30.0,
            tracks: vec![Track {
                bone_index: 0,
                translations: vec![],
                rotations: vec![(0.0, q0), (1.0, q1)],
                scales: vec![],
            }],
        };
        let pose = sample_pose(&skel, &clip, 0.5);
        assert!(pose[0].rotation.dot(expected).abs() > 0.9999);
    }
}
