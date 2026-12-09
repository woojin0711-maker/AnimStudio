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

impl Track {
    pub fn new(bone_index: usize) -> Self {
        Self {
            bone_index,
            translations: Vec::new(),
            rotations: Vec::new(),
            scales: Vec::new(),
        }
    }

    pub fn upsert_translation(&mut self, time: f64, val: Vec3, eps: f64) {
        upsert_key(&mut self.translations, time, val, eps);
    }

    pub fn upsert_rotation(&mut self, time: f64, val: Quat, eps: f64) {
        upsert_key(&mut self.rotations, time, val.normalize(), eps);
    }

    pub fn upsert_scale(&mut self, time: f64, val: Vec3, eps: f64) {
        upsert_key(&mut self.scales, time, val, eps);
    }

    pub fn remove_keys_at(&mut self, time: f64, eps: f64) -> bool {
        let mut removed = false;
        let before_t = self.translations.len();
        self.translations.retain(|(t, _)| (*t - time).abs() > eps);
        removed |= self.translations.len() != before_t;

        let before_r = self.rotations.len();
        self.rotations.retain(|(t, _)| (*t - time).abs() > eps);
        removed |= self.rotations.len() != before_r;

        let before_s = self.scales.len();
        self.scales.retain(|(t, _)| (*t - time).abs() > eps);
        removed |= self.scales.len() != before_s;
        removed
    }

    pub fn move_keys(&mut self, old_time: f64, new_time: f64, eps: f64) -> bool {
        let new_t = new_time.max(0.0);
        let mut moved = false;
        moved |= move_channel_keys(&mut self.translations, old_time, new_t, eps);
        moved |= move_channel_keys(&mut self.rotations, old_time, new_t, eps);
        moved |= move_channel_keys(&mut self.scales, old_time, new_t, eps);
        moved
    }

    pub fn key_times(&self) -> Vec<f64> {
        let mut times: Vec<f64> = self
            .translations
            .iter()
            .map(|k| k.0)
            .chain(self.rotations.iter().map(|k| k.0))
            .chain(self.scales.iter().map(|k| k.0))
            .collect();
        dedup_sorted_times(&mut times, 1e-4);
        times
    }

    pub fn is_empty(&self) -> bool {
        self.translations.is_empty() && self.rotations.is_empty() && self.scales.is_empty()
    }
}

fn upsert_key<T>(keys: &mut Vec<(f64, T)>, time: f64, val: T, eps: f64) {
    let time = time.max(0.0);
    if let Some(existing) = keys.iter_mut().find(|(t, _)| (*t - time).abs() <= eps) {
        existing.0 = time;
        existing.1 = val;
        return;
    }
    let pos = keys.partition_point(|(t, _)| *t < time);
    keys.insert(pos, (time, val));
}

fn move_channel_keys<T: Copy>(keys: &mut Vec<(f64, T)>, old_time: f64, new_time: f64, eps: f64) -> bool {
    let Some(idx) = keys.iter().position(|(t, _)| (*t - old_time).abs() <= eps) else {
        return false;
    };
    let val = keys[idx].1;
    keys.remove(idx);
    upsert_key(keys, new_time, val, eps);
    true
}

pub fn dedup_sorted_times(times: &mut Vec<f64>, eps: f64) {
    times.sort_by(|a, b| a.total_cmp(b));
    let mut out: Vec<f64> = Vec::with_capacity(times.len());
    for &t in times.iter() {
        if let Some(&last) = out.last() {
            if (t - last).abs() <= eps {
                continue;
            }
        }
        out.push(t);
    }
    *times = out;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Clip {
    pub name: String,
    pub duration: f64,
    pub fps: f32,
    pub tracks: Vec<Track>,
}

impl Clip {
    pub fn new_empty(name: impl Into<String>, duration: f64, fps: f32) -> Self {
        Self {
            name: name.into(),
            duration: duration.max(0.1),
            fps: fps.max(1.0),
            tracks: Vec::new(),
        }
    }

    pub fn set_bone_key(&mut self, bone_index: usize, time: f64, tf: Transform, eps: f64) {
        self.set_bone_key_channels(
            bone_index,
            time,
            Some(tf.translation),
            Some(tf.rotation),
            Some(tf.scale),
            eps,
        );
    }

    pub fn set_bone_key_channels(
        &mut self,
        bone_index: usize,
        time: f64,
        t: Option<Vec3>,
        r: Option<Quat>,
        s: Option<Vec3>,
        eps: f64,
    ) {
        let time = time.max(0.0);
        if time > self.duration {
            self.duration = time;
        }
        let track = if let Some(pos) = self.tracks.iter().position(|tr| tr.bone_index == bone_index)
        {
            &mut self.tracks[pos]
        } else {
            let pos = self.tracks.partition_point(|tr| tr.bone_index < bone_index);
            self.tracks.insert(pos, Track::new(bone_index));
            &mut self.tracks[pos]
        };
        if let Some(tr) = t {
            track.upsert_translation(time, tr, eps);
        }
        if let Some(rot) = r {
            track.upsert_rotation(time, rot, eps);
        }
        if let Some(sc) = s {
            track.upsert_scale(time, sc, eps);
        }
    }

    pub fn remove_bone_key(&mut self, bone_index: usize, time: f64, eps: f64) -> bool {
        let Some(pos) = self.tracks.iter().position(|tr| tr.bone_index == bone_index) else {
            return false;
        };
        let removed = self.tracks[pos].remove_keys_at(time, eps);
        if self.tracks[pos].is_empty() {
            self.tracks.remove(pos);
        }
        removed
    }

    pub fn move_bone_key(
        &mut self,
        bone_index: usize,
        old_time: f64,
        new_time: f64,
        eps: f64,
    ) -> bool {
        let Some(track) = self.tracks.iter_mut().find(|tr| tr.bone_index == bone_index) else {
            return false;
        };
        let moved = track.move_keys(old_time, new_time, eps);
        if moved && new_time > self.duration {
            self.duration = new_time;
        }
        moved
    }

    pub fn bone_key_times(&self, bone_index: usize) -> Vec<f64> {
        self.tracks
            .iter()
            .find(|tr| tr.bone_index == bone_index)
            .map(Track::key_times)
            .unwrap_or_default()
    }

    pub fn all_key_times(&self) -> Vec<f64> {
        let mut times = Vec::new();
        for tr in &self.tracks {
            times.extend(tr.key_times());
        }
        dedup_sorted_times(&mut times, 1e-4);
        times
    }

    pub fn sample_track_transform(
        &self,
        bone_index: usize,
        time: f64,
    ) -> Option<(Option<Vec3>, Option<Quat>, Option<Vec3>)> {
        let track = self.tracks.iter().find(|tr| tr.bone_index == bone_index)?;
        let t = if self.duration > 0.0 {
            time.clamp(0.0, self.duration)
        } else {
            0.0
        };
        let tr = sample_vec3(&track.translations, t);
        let rot = sample_quat(&track.rotations, t);
        let sc = sample_vec3(&track.scales, t);
        if tr.is_none() && rot.is_none() && sc.is_none() {
            None
        } else {
            Some((tr, rot, sc))
        }
    }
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

pub fn sample_vec3(keys: &[(f64, Vec3)], t: f64) -> Option<Vec3> {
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

pub fn sample_quat(keys: &[(f64, Quat)], t: f64) -> Option<Quat> {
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
