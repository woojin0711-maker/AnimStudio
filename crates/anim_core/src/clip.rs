use std::collections::{BTreeMap, BTreeSet};

use glam::{EulerRot, Quat, Vec3};
use serde::{Deserialize, Serialize};

use crate::curve::{
    eval_curve, ChannelTangent, CurveKey, EasePreset, KeyTangentSet,
    TangentMode,
};
use crate::skeleton::{Skeleton, Transform};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Track {
    pub bone_index: usize,
    pub translations: Vec<(f64, Vec3)>,
    pub rotations: Vec<(f64, Quat)>,
    pub scales: Vec<(f64, Vec3)>,
    /// Keys marked as something other than a plain key, by time. Only a mark that sits on one of
    /// this track's keys counts; plain keys are not listed. Older project files have none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub key_kinds: Vec<(f64, KeyKind)>,
    /// Per-key custom Bezier tangents and segment easing presets, keyed by time.
    /// Empty for legacy projects and default auto-interpolated tracks.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub key_tangents: Vec<(f64, KeyTangentSet)>,
}

impl Track {
    pub fn new(bone_index: usize) -> Self {
        Self {
            bone_index,
            translations: Vec::new(),
            rotations: Vec::new(),
            scales: Vec::new(),
            key_kinds: Vec::new(),
            key_tangents: Vec::new(),
        }
    }

    pub fn key_tangent_at(&self, time: f64, eps: f64) -> Option<KeyTangentSet> {
        self.key_tangents
            .iter()
            .find(|(t, _)| (*t - time).abs() <= eps)
            .map(|&(_, ts)| ts)
    }

    pub fn set_key_tangent(&mut self, time: f64, ts: KeyTangentSet, eps: f64) {
        self.key_tangents.retain(|(t, _)| (*t - time).abs() > eps);
        if !ts.is_empty() {
            upsert_key(&mut self.key_tangents, time, ts, eps);
        }
    }

    pub fn set_key_ease(&mut self, time: f64, ease: Option<EasePreset>, eps: f64) {
        let mut ts = self.key_tangent_at(time, eps).unwrap_or_default();
        ts.ease = ease;
        if ease.is_some() {
            ts.custom_bezier = None;
        }
        self.set_key_tangent(time, ts, eps);
    }

    pub fn set_channel_tangent(
        &mut self,
        time: f64,
        group: u8, // 0 = T, 1 = R, 2 = S
        axis: usize,
        tan: Option<ChannelTangent>,
        eps: f64,
    ) {
        let mut ts = self.key_tangent_at(time, eps).unwrap_or_default();
        let slot = match group {
            0 => &mut ts.t[axis.min(2)],
            1 => &mut ts.r[axis.min(2)],
            _ => &mut ts.s[axis.min(2)],
        };
        *slot = tan.filter(|c| !c.is_default_auto());
        self.set_key_tangent(time, ts, eps);
    }

    pub fn has_custom_tangents(&self) -> bool {
        !self.key_tangents.is_empty()
    }

    /// The kind of the key at `time`, or `None` when this track has no key there.
    pub fn key_kind_at(&self, time: f64, eps: f64) -> Option<KeyKind> {
        if !self.has_key_at(time, eps) {
            return None;
        }
        Some(
            self.key_kinds
                .iter()
                .find(|(t, _)| (*t - time).abs() <= eps)
                .map(|&(_, k)| k)
                .unwrap_or_default(),
        )
    }

    /// Marks the key at `time`. Returns `false` when this track has no key there.
    pub fn set_key_kind(&mut self, time: f64, kind: KeyKind, eps: f64) -> bool {
        if !self.has_key_at(time, eps) {
            return false;
        }
        self.key_kinds.retain(|(t, _)| (*t - time).abs() > eps);
        if kind != KeyKind::Key {
            upsert_key(&mut self.key_kinds, time, kind, eps);
        }
        true
    }

    pub fn has_key_at(&self, time: f64, eps: f64) -> bool {
        let at = |t: &f64| (*t - time).abs() <= eps;
        self.translations.iter().any(|(t, _)| at(t))
            || self.rotations.iter().any(|(t, _)| at(t))
            || self.scales.iter().any(|(t, _)| at(t))
    }

    /// Moves every mark through `map` (time to new time, or `None` to drop the mark), then drops
    /// marks that no longer sit on a key.
    pub fn remap_key_kinds(&mut self, map: impl Fn(f64) -> Option<f64>, eps: f64) {
        let old = std::mem::take(&mut self.key_kinds);
        for (t, k) in old {
            if let Some(nt) = map(t) {
                upsert_key(&mut self.key_kinds, nt, k, eps);
            }
        }
        let old_tan = std::mem::take(&mut self.key_tangents);
        for (t, ts) in old_tan {
            if let Some(nt) = map(t) {
                upsert_key(&mut self.key_tangents, nt, ts, eps);
            }
        }
        self.prune_key_kinds(eps);
    }

    /// Drops marks whose key is gone.
    pub fn prune_key_kinds(&mut self, eps: f64) {
        let kinds = std::mem::take(&mut self.key_kinds);
        self.key_kinds = kinds
            .into_iter()
            .filter(|&(t, _)| self.has_key_at(t, eps))
            .collect();
        let tans = std::mem::take(&mut self.key_tangents);
        self.key_tangents = tans
            .into_iter()
            .filter(|&(t, _)| self.has_key_at(t, eps))
            .collect();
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
        self.key_kinds.retain(|(t, _)| (*t - time).abs() > eps);
        self.key_tangents.retain(|(t, _)| (*t - time).abs() > eps);
        removed
    }

    pub fn move_keys(&mut self, old_time: f64, new_time: f64, eps: f64) -> bool {
        let new_t = new_time.max(0.0);
        let mut moved = false;
        moved |= move_channel_keys(&mut self.translations, old_time, new_t, eps);
        moved |= move_channel_keys(&mut self.rotations, old_time, new_t, eps);
        moved |= move_channel_keys(&mut self.scales, old_time, new_t, eps);
        if moved {
            // The moved key keeps its mark and replaces whatever key (and mark) was at the target.
            let kind = self
                .key_kinds
                .iter()
                .find(|(t, _)| (*t - old_time).abs() <= eps)
                .map(|&(_, k)| k);
            self.key_kinds
                .retain(|(t, _)| (*t - old_time).abs() > eps && (*t - new_t).abs() > eps);
            if let Some(k) = kind {
                upsert_key(&mut self.key_kinds, new_t, k, eps);
            }
            let tan = self.key_tangent_at(old_time, eps);
            self.key_tangents
                .retain(|(t, _)| (*t - old_time).abs() > eps && (*t - new_t).abs() > eps);
            if let Some(ts) = tan {
                upsert_key(&mut self.key_tangents, new_t, ts, eps);
            }
        }
        moved
    }

    pub fn copy_keys(&mut self, src_time: f64, dst_time: f64, eps: f64) -> bool {
        let dst_t = dst_time.max(0.0);
        let mut copied = false;
        if let Some(&(_, v)) = self.translations.iter().find(|(t, _)| (*t - src_time).abs() <= eps) {
            self.upsert_translation(dst_t, v, eps);
            copied = true;
        }
        if let Some(&(_, v)) = self.rotations.iter().find(|(t, _)| (*t - src_time).abs() <= eps) {
            self.upsert_rotation(dst_t, v, eps);
            copied = true;
        }
        if let Some(&(_, v)) = self.scales.iter().find(|(t, _)| (*t - src_time).abs() <= eps) {
            self.upsert_scale(dst_t, v, eps);
            copied = true;
        }
        if copied {
            let kind = self
                .key_kinds
                .iter()
                .find(|(t, _)| (*t - src_time).abs() <= eps)
                .map(|&(_, k)| k)
                .unwrap_or_default();
            self.set_key_kind(dst_t, kind, eps);
            if let Some(ts) = self.key_tangent_at(src_time, eps) {
                self.set_key_tangent(dst_t, ts, eps);
            }
        }
        copied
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

/// What a key is for, shown by its colour and size on the timeline (as in Blender's key types).
/// It changes nothing about playback or export; it helps the animator read the motion.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum KeyKind {
    /// An ordinary key.
    #[default]
    Key,
    /// An in-between that shapes the move from one main pose to the next (Tween makes these).
    Breakdown,
    /// The furthest point of a move, such as the top of a jump or the end of a swing.
    Extreme,
}

impl KeyKind {
    pub const ALL: [KeyKind; 3] = [KeyKind::Key, KeyKind::Breakdown, KeyKind::Extreme];

    pub fn label(self) -> &'static str {
        match self {
            KeyKind::Key => "키",
            KeyKind::Breakdown => "브레이크다운",
            KeyKind::Extreme => "익스트림",
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            KeyKind::Key => "key",
            KeyKind::Breakdown => "breakdown",
            KeyKind::Extreme => "extreme",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "key" | "keyframe" | "normal" => Some(KeyKind::Key),
            "breakdown" | "bd" | "inbetween" | "in-between" => Some(KeyKind::Breakdown),
            "extreme" => Some(KeyKind::Extreme),
            _ => None,
        }
    }

    /// Key, then Breakdown, then Extreme, then back to Key.
    pub fn next(self) -> Self {
        match self {
            KeyKind::Key => KeyKind::Breakdown,
            KeyKind::Breakdown => KeyKind::Extreme,
            KeyKind::Extreme => KeyKind::Key,
        }
    }
}

/// How playback and export fill the time between two keys. Saved per clip.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Interpolation {
    /// Straight line at constant speed (what every clip did before this setting existed).
    #[default]
    Linear,
    /// Hold the key's value until the next key (blocking).
    Step,
    /// Auto-clamped curve: eases out of and into the first, last and turning-point keys,
    /// flows through keys in the middle of a motion, and never overshoots a key's value.
    Smooth,
}

impl Interpolation {
    pub const ALL: [Interpolation; 3] = [Interpolation::Smooth, Interpolation::Linear, Interpolation::Step];

    pub fn label(self) -> &'static str {
        match self {
            Interpolation::Linear => "Linear",
            Interpolation::Step => "Step",
            Interpolation::Smooth => "Smooth",
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Interpolation::Linear => "linear",
            Interpolation::Step => "step",
            Interpolation::Smooth => "smooth",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "linear" => Some(Interpolation::Linear),
            "step" | "constant" | "hold" => Some(Interpolation::Step),
            "smooth" | "auto" | "bezier" | "cubic" => Some(Interpolation::Smooth),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Clip {
    pub name: String,
    pub duration: f64,
    pub fps: f32,
    pub tracks: Vec<Track>,
    /// Older project files have no such field and keep playing as `Linear`.
    #[serde(default)]
    pub interpolation: Interpolation,
    /// The clip is a cycle (walk, run, idle): its last key leads back into its first. A `Smooth`
    /// curve then keeps its speed through the seam instead of easing to a stop at each end.
    #[serde(default)]
    pub looping: bool,
    /// Expression keys that came with this clip, by morph name. `LayerStack::from_base` takes them over,
    /// so a clip inside a stack has none.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub morph_tracks: BTreeMap<String, Vec<(f64, f32)>>,
}

impl Clip {
    pub fn new_empty(name: impl Into<String>, duration: f64, fps: f32) -> Self {
        Self {
            name: name.into(),
            duration: duration.max(1.0 / fps.max(1.0) as f64),
            fps: fps.max(1.0),
            tracks: Vec::new(),
            interpolation: Interpolation::Linear,
            looping: false,
            morph_tracks: BTreeMap::new(),
        }
    }

    /// The cycle length that `Smooth` sampling wraps across, or `None` when the clip is not a
    /// loop (or is not `Smooth`, where the seam needs no special care).
    pub fn loop_span(&self) -> Option<f64> {
        (self.looping && self.interpolation == Interpolation::Smooth && self.duration > 1e-6)
            .then_some(self.duration)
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
        // A project with a NaN in it is written but cannot be read back, so a broken value is never keyed.
        let t = t.filter(|v| v.is_finite());
        let r = r.filter(|q| q.is_finite() && q.length_squared() > 1e-12);
        let s = s.filter(|v| v.is_finite());
        if !time.is_finite() || (t.is_none() && r.is_none() && s.is_none()) {
            return;
        }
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
        // A key made where none was starts plain, even if an old mark was left at this time.
        if !track.has_key_at(time, eps.max(1e-4)) {
            track.key_kinds.retain(|(kt, _)| (*kt - time).abs() > eps.max(1e-4));
        }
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

    /// The kind of `bone_index`'s key at `time`, or `None` when it has no key there.
    pub fn key_kind(&self, bone_index: usize, time: f64, eps: f64) -> Option<KeyKind> {
        self.tracks
            .iter()
            .find(|tr| tr.bone_index == bone_index)
            .and_then(|tr| tr.key_kind_at(time, eps))
    }

    /// Marks `bone_index`'s key at `time`. Returns `false` when it has no key there.
    pub fn set_key_kind(&mut self, bone_index: usize, time: f64, kind: KeyKind, eps: f64) -> bool {
        self.tracks
            .iter_mut()
            .find(|tr| tr.bone_index == bone_index)
            .is_some_and(|tr| tr.set_key_kind(time, kind, eps))
    }

    /// Drops key marks whose key is gone, after an edit that removed or resampled keys.
    pub fn prune_key_kinds(&mut self, eps: f64) {
        for tr in &mut self.tracks {
            tr.prune_key_kinds(eps);
        }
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

    pub fn copy_bone_key(
        &mut self,
        bone_index: usize,
        src_time: f64,
        dst_time: f64,
        eps: f64,
    ) -> bool {
        let Some(track) = self.tracks.iter_mut().find(|tr| tr.bone_index == bone_index) else {
            return false;
        };
        let copied = track.copy_keys(src_time, dst_time, eps);
        if copied && dst_time > self.duration {
            self.duration = dst_time;
        }
        copied
    }

    /// Collision-free batch move or duplicate for multiple `(bone_index, src_time)` keys shifted by `dt`.
    /// Extracts all source keys before mutating so adjacent frames never overwrite each other.
    pub fn batch_transform_keys(
        &mut self,
        items: &[(usize, f64)],
        dt: f64,
        duplicate: bool,
        eps: f64,
    ) -> usize {
        if items.is_empty() {
            return 0;
        }

        let mut extracted: Vec<(usize, f64, Option<Vec3>, Option<Quat>, Option<Vec3>)> =
            Vec::with_capacity(items.len());
        let mut kinds: Vec<KeyKind> = Vec::with_capacity(items.len());
        let mut tans: Vec<Option<KeyTangentSet>> = Vec::with_capacity(items.len());
        for &(bi, src_t) in items {
            let Some(tr) = self.tracks.iter().find(|t| t.bone_index == bi) else {
                continue;
            };
            let t_val = tr
                .translations
                .iter()
                .find(|(t, _)| (*t - src_t).abs() <= eps)
                .map(|&(_, v)| v);
            let r_val = tr
                .rotations
                .iter()
                .find(|(t, _)| (*t - src_t).abs() <= eps)
                .map(|&(_, v)| v);
            let s_val = tr
                .scales
                .iter()
                .find(|(t, _)| (*t - src_t).abs() <= eps)
                .map(|&(_, v)| v);
            if t_val.is_some() || r_val.is_some() || s_val.is_some() {
                extracted.push((bi, src_t, t_val, r_val, s_val));
                kinds.push(tr.key_kind_at(src_t, eps).unwrap_or_default());
                tans.push(tr.key_tangent_at(src_t, eps));
            }
        }

        if !duplicate {
            for &(bi, src_t, _, _, _) in &extracted {
                self.remove_bone_key(bi, src_t, eps);
            }
        }

        let count = extracted.len();
        for (((bi, src_t, t_val, r_val, s_val), kind), tan) in
            extracted.into_iter().zip(kinds).zip(tans)
        {
            let dst_t = (src_t + dt).max(0.0);
            self.set_bone_key_channels(bi, dst_t, t_val, r_val, s_val, eps);
            self.set_key_kind(bi, dst_t, kind, eps);
            if let Some(ts) = tan {
                if let Some(tr) = self.tracks.iter_mut().find(|t| t.bone_index == bi) {
                    tr.set_key_tangent(dst_t, ts, eps);
                }
            }
        }
        count
    }

    /// Collision-free batch time scaling around `pivot_time`, optionally snapping to `snap_fps`.
    /// Returns the updated `(bone_index, new_time)` pairs.
    pub fn batch_scale_keys(
        &mut self,
        items: &[(usize, f64)],
        pivot_time: f64,
        scale: f64,
        snap_fps: Option<f32>,
        eps: f64,
    ) -> Vec<(usize, f64)> {
        if items.is_empty() {
            return Vec::new();
        }
        let scale = scale.clamp(0.05, 20.0);
        let mut extracted: Vec<(usize, f64, Option<Vec3>, Option<Quat>, Option<Vec3>)> =
            Vec::with_capacity(items.len());
        let mut marks: Vec<(KeyKind, Option<KeyTangentSet>)> = Vec::with_capacity(items.len());
        for &(bi, src_t) in items {
            let Some(tr) = self.tracks.iter().find(|t| t.bone_index == bi) else {
                continue;
            };
            let t_val = tr
                .translations
                .iter()
                .find(|(t, _)| (*t - src_t).abs() <= eps)
                .map(|&(_, v)| v);
            let r_val = tr
                .rotations
                .iter()
                .find(|(t, _)| (*t - src_t).abs() <= eps)
                .map(|&(_, v)| v);
            let s_val = tr
                .scales
                .iter()
                .find(|(t, _)| (*t - src_t).abs() <= eps)
                .map(|&(_, v)| v);
            if t_val.is_some() || r_val.is_some() || s_val.is_some() {
                extracted.push((bi, src_t, t_val, r_val, s_val));
                marks.push((tr.key_kind_at(src_t, eps).unwrap_or_default(), tr.key_tangent_at(src_t, eps)));
            }
        }

        for &(bi, src_t, _, _, _) in &extracted {
            self.remove_bone_key(bi, src_t, eps);
        }

        let mut updated = Vec::with_capacity(extracted.len());
        for ((bi, src_t, t_val, r_val, s_val), (kind, tan)) in extracted.into_iter().zip(marks) {
            let mut dst_t = (pivot_time + (src_t - pivot_time) * scale).max(0.0);
            if let Some(fps) = snap_fps {
                let f = fps.max(1.0) as f64;
                dst_t = (dst_t * f).round() / f;
            }
            self.set_bone_key_channels(bi, dst_t, t_val, r_val, s_val, eps);
            self.set_key_kind(bi, dst_t, kind, eps);
            if let (Some(ts), Some(tr)) = (tan, self.tracks.iter_mut().find(|t| t.bone_index == bi)) {
                tr.set_key_tangent(dst_t, ts.stretched(scale, scale), eps);
            }
            updated.push((bi, dst_t));
        }
        updated
    }

    /// Stretches or shrinks selected keys in `[region_start, region_end]` into
    /// `[new_start, new_end]`, optionally rippling (shifting) unselected keys after
    /// `region_end` on the affected tracks by `new_end - region_end` and updating `duration`.
    /// Dense (baked) channels are smoothly resampled onto integer frames when `snap_fps` is set;
    /// sparse (hand-keyed) channels preserve their exact key count.
    pub fn stretch_key_region(
        &mut self,
        selected_items: &[(usize, f64)],
        new_start: f64,
        new_end: f64,
        ripple: bool,
        snap_fps: Option<f32>,
        eps: f64,
    ) -> Vec<(usize, f64)> {
        if selected_items.is_empty() {
            return Vec::new();
        }
        let mut region_start = f64::INFINITY;
        let mut region_end = f64::NEG_INFINITY;
        let mut affected_bones = BTreeSet::new();
        for &(bi, t) in selected_items {
            region_start = region_start.min(t);
            region_end = region_end.max(t);
            affected_bones.insert(bi);
        }
        if !region_start.is_finite() || !region_end.is_finite() || region_end - region_start <= eps
        {
            return selected_items.to_vec();
        }

        let new_start = new_start.max(0.0);
        let new_end = new_end.max(new_start + 1e-4);
        let orig_span = region_end - region_start;
        let new_span = new_end - new_start;
        let scale = new_span / orig_span;
        let ripple_dt = if ripple { new_end - region_end } else { 0.0 };

        let all_tail_tracks_affected = !self.tracks.is_empty()
            && self.tracks.iter().all(|tr| {
                affected_bones.contains(&tr.bone_index)
                    || tr.key_times().into_iter().all(|t| t <= region_end + eps)
            });
        let orig_duration = self.duration;

        let mode = self.interpolation;
        let loop_span = self.loop_span();
        let mut updated_selected = Vec::new();
        // Only the inside of the region is stretched: a slope that leads out of it stays.
        let stretched = |t: f64, ts: KeyTangentSet| {
            let of = |inside: bool| if inside { scale } else { 1.0 };
            ts.stretched(of(t > region_start + eps), of(t < region_end - eps))
        };
        for tr in &mut self.tracks {
            if !affected_bones.contains(&tr.bone_index) {
                continue;
            }
            let bi = tr.bone_index;
            let track_mid_keys: Vec<f64> = tr
                .key_times()
                .into_iter()
                .filter(|&t| t >= region_start - eps && t <= region_end + eps)
                .collect();
            let contiguous_on_bone = track_mid_keys.iter().all(|&kt| {
                selected_items
                    .iter()
                    .any(|&(sb, st)| sb == bi && (st - kt).abs() <= eps)
            });

            if contiguous_on_bone {
                tr.translations = stretch_vec3_channel(
                    &tr.translations,
                    region_start,
                    region_end,
                    new_start,
                    scale,
                    ripple,
                    ripple_dt,
                    snap_fps,
                    eps,
                    mode,
                    loop_span,
                );
                tr.rotations = stretch_quat_channel(
                    &tr.rotations,
                    region_start,
                    region_end,
                    new_start,
                    scale,
                    ripple,
                    ripple_dt,
                    snap_fps,
                    eps,
                    mode,
                    loop_span,
                );
                tr.scales = stretch_vec3_channel(
                    &tr.scales,
                    region_start,
                    region_end,
                    new_start,
                    scale,
                    ripple,
                    ripple_dt,
                    snap_fps,
                    eps,
                    mode,
                    loop_span,
                );
                for (t, ts) in &mut tr.key_tangents {
                    if *t >= region_start - eps && *t <= region_end + eps {
                        *ts = stretched(*t, *ts);
                    }
                }
                tr.remap_key_kinds(
                    |t| {
                        Some(if t < region_start - eps {
                            t
                        } else if t <= region_end + eps {
                            snap_time((new_start + (t - region_start) * scale).max(0.0), snap_fps)
                        } else if ripple {
                            clean_rippled_time(t, ripple_dt, snap_fps)
                        } else {
                            t
                        })
                    },
                    eps,
                );
                for kt in tr.key_times() {
                    if kt >= new_start - eps && kt <= new_end + eps {
                        updated_selected.push((bi, kt));
                    }
                }
            } else {
                let mut extracted: Vec<(f64, Option<Vec3>, Option<Quat>, Option<Vec3>)> =
                    Vec::new();
                let mut marks: Vec<(KeyKind, Option<KeyTangentSet>)> = Vec::new();
                for &(sb, src_t) in selected_items {
                    if sb != bi {
                        continue;
                    }
                    let t_val = tr
                        .translations
                        .iter()
                        .find(|(t, _)| (*t - src_t).abs() <= eps)
                        .map(|&(_, v)| v);
                    let r_val = tr
                        .rotations
                        .iter()
                        .find(|(t, _)| (*t - src_t).abs() <= eps)
                        .map(|&(_, v)| v);
                    let s_val = tr
                        .scales
                        .iter()
                        .find(|(t, _)| (*t - src_t).abs() <= eps)
                        .map(|&(_, v)| v);
                    if t_val.is_some() || r_val.is_some() || s_val.is_some() {
                        extracted.push((src_t, t_val, r_val, s_val));
                        marks.push((tr.key_kind_at(src_t, eps).unwrap_or_default(), tr.key_tangent_at(src_t, eps)));
                    }
                }
                for &(src_t, _, _, _) in &extracted {
                    tr.remove_keys_at(src_t, eps);
                }
                if ripple && ripple_dt.abs() > 1e-9 {
                    fn shift_tail<T>(
                        keys: &mut [(f64, T)],
                        region_end: f64,
                        eps: f64,
                        ripple_dt: f64,
                        snap_fps: Option<f32>,
                    ) {
                        for (t, _) in keys.iter_mut() {
                            if *t > region_end + eps {
                                *t = clean_rippled_time(*t, ripple_dt, snap_fps);
                            }
                        }
                    }
                    shift_tail(&mut tr.translations, region_end, eps, ripple_dt, snap_fps);
                    shift_tail(&mut tr.rotations, region_end, eps, ripple_dt, snap_fps);
                    shift_tail(&mut tr.scales, region_end, eps, ripple_dt, snap_fps);
                    shift_tail(&mut tr.key_kinds, region_end, eps, ripple_dt, snap_fps);
                    shift_tail(&mut tr.key_tangents, region_end, eps, ripple_dt, snap_fps);
                }
                for ((src_t, t_val, r_val, s_val), (kind, tan)) in extracted.into_iter().zip(marks) {
                    let mut dst_t = (new_start + (src_t - region_start) * scale).max(0.0);
                    if let Some(fps_val) = snap_fps {
                        let f = fps_val.max(1.0) as f64;
                        dst_t = (dst_t * f).round() / f;
                    }
                    if let Some(v) = t_val {
                        tr.upsert_translation(dst_t, v, eps);
                    }
                    if let Some(q) = r_val {
                        tr.upsert_rotation(dst_t, q, eps);
                    }
                    if let Some(v) = s_val {
                        tr.upsert_scale(dst_t, v, eps);
                    }
                    tr.set_key_kind(dst_t, kind, eps);
                    if let Some(ts) = tan {
                        tr.set_key_tangent(dst_t, stretched(src_t, ts), eps);
                    }
                    updated_selected.push((bi, dst_t));
                }
            }
        }

        let max_key_t = self
            .tracks
            .iter()
            .flat_map(Track::key_times)
            .fold(0.0_f64, f64::max);
        if ripple && all_tail_tracks_affected {
            self.duration = (orig_duration + ripple_dt).max(max_key_t).max(0.05);
        } else {
            self.duration = orig_duration.max(max_key_t).max(0.05);
        }
        updated_selected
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

    /// Reuse the tangent index and continuous Euler angles across one immutable track.
    pub fn track_sampler<'a>(&'a self, track: &'a Track)
        -> impl Fn(f64) -> (Option<Vec3>, Option<Quat>, Option<Vec3>) + 'a
    {
        let sampler = TrackSampler::new(track);
        move |time| sampler.sample(self, time)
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
        let mode = self.interpolation;
        let span = self.loop_span();
        let tr = sample_track_vec3(track, true, t, mode, span);
        let rot = sample_track_quat(track, t, mode, span);
        let sc = sample_track_vec3(track, false, t, mode, span);
        if tr.is_none() && rot.is_none() && sc.is_none() {
            None
        } else {
            Some((tr, rot, sc))
        }
    }
}

/// Evaluates `q0 -> q1` at progress `alpha` where `alpha` may be `< 0` (anticipation) or `> 1`
/// (overshoot) by scaling the shortest-arc rotation angle.
pub fn slerp_extrapolate(q0: Quat, mut q1: Quat, alpha: f32) -> Quat {
    let q0 = q0.normalize();
    q1 = q1.normalize();
    if q0.dot(q1) < 0.0 {
        q1 = -q1;
    }
    if (0.0..=1.0).contains(&alpha) {
        return q0.slerp(q1, alpha).normalize();
    }
    let delta = (q0.conjugate() * q1).normalize();
    let (axis, angle) = delta.to_axis_angle();
    if angle.abs() < 1e-6 || !axis.is_finite() {
        return q0;
    }
    (q0 * Quat::from_axis_angle(axis, angle * alpha)).normalize()
}

// Keep the split and its adjacent outside interval. A later edit to either
// endpoint invalidates the saved polynomial automatically.
fn preserved_span(
    sampler: &TrackSampler<'_>,
    group: usize,
    a: (f64, [f32; 4]),
    b: (f64, [f32; 4]),
) -> Option<crate::curve::SmoothSpan> {
    let span = sampler.tangent(a.0, 1e-6)?.smooth[group]?;
    let matches = |(t, value): (f64, [f32; 4])| {
        let v = glam::Vec4::from_array(value);
        let sampled = glam::Vec4::from_array(span.at(t));
        if group == 1 {
            v.normalize().dot(sampled.normalize()).abs() >= 1. - 1e-6
        } else {
            v.abs_diff_eq(sampled, 1e-5)
        }
    };
    (a.0 >= span.times[0] && b.0 <= span.times[1] && matches(a) && matches(b)).then_some(span)
}

impl Track {
    pub(crate) fn preserve_smooth_wall(&mut self, old: &Track, wall: f64, left: bool, span: Option<f64>, eps: f64) {
        for group in 0..3 {
            let packed = |tr: &Track| -> Vec<_> {
                if group == 1 {
                    tr.rotations.iter().map(|&(t, q)| (t, q.normalize().to_array())).collect()
                } else {
                    let keys = if group == 0 { &tr.translations } else { &tr.scales };
                    keys.iter().map(|&(t, v)| (t, v.extend(0.).to_array())).collect()
                }
            };
            let before = packed(old);
            let after = packed(self);
            let Some(idx) = after.iter().position(|k| (k.0 - wall).abs() <= eps) else { continue };
            for j in 0..after.len().saturating_sub(1) {
                let outside = if left { j < idx } else { j >= idx };
                if !outside || (j.abs_diff(idx) > 2 && span.is_none()) {
                    continue;
                }
                let (a, b) = (after[j], after[j + 1]);
                let Some((i, k, _)) = key_segment(&before, (a.0 + b.0) * 0.5) else { continue };
                let (x, y) = (before[i], before[k]);
                let saved = preserved_span(&TrackSampler::new(old), group, x, y).unwrap_or_else(|| {
                    let (prev, next) = segment_neighbours(&before, i, k, span);
                    let align = |mut key: (f64, [f32; 4]), ref_v| {
                        if group == 1 && glam::Vec4::from_array(key.1).dot(glam::Vec4::from_array(ref_v)) < 0. {
                            key.1 = key.1.map(|v| -v);
                        }
                        key
                    };
                    let y = align(y, x.1);
                    let slope = |p: Option<(f64, [f32; 4])>, c: (f64, [f32; 4]), n: Option<(f64, [f32; 4])>| {
                        std::array::from_fn(|axis: usize| {
                            let scalar = |v: (f64, [f32; 4])| (v.0, v.1[axis]);
                            auto_clamped_slope(p.map(scalar), scalar(c), n.map(scalar))
                        })
                    };
                    crate::curve::SmoothSpan {
                        times: [x.0, y.0],
                        values: [x.1, y.1],
                        slopes: [
                            slope(prev.map(|p| align(p, x.1)), x, Some(y)),
                            slope(Some(x), y, next.map(|n| align(n, y.1))),
                        ],
                    }
                });
                let mut ts = self.key_tangent_at(a.0, eps).unwrap_or_default();
                ts.smooth[group] = Some(saved);
                self.set_key_tangent(a.0, ts, eps);
            }
        }
    }
}

// The borrow ties the preprocessed data to immutable keys. No persisted cache,
// revision counter, or stale state when a drag edits a track without an undo step.
pub(crate) struct TrackSampler<'a> {
    track: &'a Track,
    sorted: std::cell::OnceCell<bool>,
    degrees: std::cell::OnceCell<Vec<[f32; 3]>>,
}

impl<'a> TrackSampler<'a> {
    pub(crate) fn new(track: &'a Track) -> Self {
        Self { track, sorted: Default::default(), degrees: Default::default() }
    }

    fn sample(&self, clip: &Clip, time: f64) -> (Option<Vec3>, Option<Quat>, Option<Vec3>) {
        let t = time.clamp(0., clip.duration.max(0.));
        let mode = clip.interpolation;
        let span = clip.loop_span();
        (
            sample_vec_channel(self, true, t, mode, span),
            sample_rotation(self, t, mode, span),
            sample_vec_channel(self, false, t, mode, span),
        )
    }

    pub(crate) fn tangent(&self, time: f64, eps: f64) -> Option<KeyTangentSet> {
        let keys = &self.track.key_tangents;
        if !self.sorted.get_or_init(|| keys.is_sorted_by(|a, b| a.0 <= b.0)) {
            // Older or externally written files may not be sorted. Preserve first match.
            return self.track.key_tangent_at(time, eps);
        }
        let i = keys.partition_point(|k| k.0 - time < -eps);
        keys.get(i).filter(|k| (k.0 - time).abs() <= eps).map(|k| k.1)
    }

    fn euler(&self) -> &[[f32; 3]] {
        self.degrees.get_or_init(|| {
            let mut prev = None;
            self.track.rotations.iter().map(|&(_, q)| {
                let deg = crate::curve::euler_xyz_deg(q, prev);
                prev = Some(deg);
                deg
            }).collect()
        })
    }
}

// eval_curve only needs the segment and the immediate neighbours for auto slopes.
fn eval_segment(i0: usize, i1: usize, len: usize, time: f64, key: impl Fn(usize) -> CurveKey) -> Option<f32> {
    let start = i0.saturating_sub(1);
    let end = (i1 + 2).min(len);
    let mut keys = [key(start); 4];
    for i in start + 1..end {
        keys[i - start] = key(i);
    }
    eval_curve(&keys[..end - start], time, true)
}

pub fn sample_track_vec3(
    track: &Track,
    is_translation: bool,
    t: f64,
    mode: Interpolation,
    loop_span: Option<f64>,
) -> Option<Vec3> {
    sample_vec_channel(&TrackSampler::new(track), is_translation, t, mode, loop_span)
}

fn sample_vec_channel(
    sampler: &TrackSampler<'_>, is_translation: bool, t: f64, mode: Interpolation, loop_span: Option<f64>,
) -> Option<Vec3> {
    let track = sampler.track;
    let keys = if is_translation { &track.translations } else { &track.scales };
    if track.key_tangents.is_empty() {
        return sample_vec3_looped(keys, t, mode, loop_span);
    }
    let first = keys.first()?;
    if keys.len() == 1 || t <= first.0 {
        return Some(first.1);
    }
    let Some((i0, i1, u)) = key_segment(keys, t) else {
        let idx = keys.partition_point(|k| k.0 <= t).saturating_sub(1);
        return Some(keys[idx].1);
    };
    let t0 = keys[i0].0;
    let t1 = keys[i1].0;
    let ts0 = sampler.tangent(t0, 1e-3);
    let ts1 = sampler.tangent(t1, 1e-3);
    let mode = ts0.and_then(|s| s.interpolation).unwrap_or(mode);
    let has_axis_override = |a: usize| {
        let pick = |ts: Option<KeyTangentSet>| {
            ts.and_then(|s| if is_translation { s.t[a] } else { s.s[a] })
        };
        pick(ts0).is_some() || pick(ts1).is_some()
    };
    let default_mode = match mode {
        Interpolation::Linear => TangentMode::Linear,
        Interpolation::Step => TangentMode::Step,
        Interpolation::Smooth => TangentMode::Auto,
    };
    let packed = |i: usize| (keys[i].0,keys[i].1.extend(0.).to_array());
    let saved = (mode == Interpolation::Smooth).then(|| preserved_span(sampler,if is_translation {0} else {2},packed(i0),packed(i1))).flatten();
    let base_vec = if let Some(warped) = ts0.and_then(|s| s.eval_segment_ease(u as f32)) {
        keys[i0].1.lerp(keys[i1].1, warped)
    } else {
        saved.map(|s| glam::Vec4::from_array(s.at(t)).truncate()).unwrap_or_else(|| sample_vec3_looped(keys, t, mode, loop_span).unwrap_or(keys[i0].1))
    };
    let mut out = base_vec.to_array();
    for (a, value) in out.iter_mut().enumerate() {
        if !has_axis_override(a) {
            continue;
        }
        let sampled = eval_segment(i0, i1, keys.len(), t, |i| {
            let (kt, v) = keys[i];
            let ct = sampler.tangent(kt, 1e-3)
                .and_then(|s| if is_translation { s.t[a] } else { s.s[a] });
            match ct {
                Some(c) => CurveKey::from_tangent(kt, v[a], c),
                None => CurveKey::new(kt, v[a], default_mode),
            }
        });
        if let Some(val) = sampled {
            *value = val;
        }
    }
    Some(Vec3::from_array(out))
}

pub fn sample_track_quat(
    track: &Track,
    t: f64,
    mode: Interpolation,
    loop_span: Option<f64>,
) -> Option<Quat> {
    sample_rotation(&TrackSampler::new(track), t, mode, loop_span)
}

fn sample_rotation(
    sampler: &TrackSampler<'_>, t: f64, mode: Interpolation, loop_span: Option<f64>,
) -> Option<Quat> {
    let track = sampler.track;
    let keys = &track.rotations;
    if track.key_tangents.is_empty() {
        return sample_quat_looped(keys, t, mode, loop_span);
    }
    let first = keys.first()?;
    if keys.len() == 1 || t <= first.0 {
        return Some(first.1.normalize());
    }
    let Some((i0, i1, u)) = key_segment(keys, t) else {
        let idx = keys.partition_point(|k| k.0 <= t).saturating_sub(1);
        return Some(keys[idx].1.normalize());
    };
    let t0 = keys[i0].0;
    let t1 = keys[i1].0;
    let ts0 = sampler.tangent(t0, 1e-3);
    let ts1 = sampler.tangent(t1, 1e-3);
    let mode = ts0.and_then(|s| s.interpolation).unwrap_or(mode);
    let has_rot_override = ts0.is_some_and(|s| s.r.iter().any(Option::is_some))
        || ts1.is_some_and(|s| s.r.iter().any(Option::is_some));
    if has_rot_override {
        let default_mode = match mode {
            Interpolation::Linear => TangentMode::Linear,
            Interpolation::Step => TangentMode::Step,
            Interpolation::Smooth => TangentMode::Auto,
        };
        let degrees = sampler.euler();
        let [rx, ry, rz] = [0, 1, 2].map(|axis| {
            eval_segment(i0, i1, keys.len(), t, |i| {
                let time = keys[i].0;
                let value = degrees[i][axis];
                match sampler.tangent(time, 1e-3).and_then(|s| s.r[axis]) {
                    Some(ct) => CurveKey::from_tangent(time, value, ct),
                    None => CurveKey::new(time, value, default_mode),
                }
            }).unwrap_or(0.).to_radians()
        });
        return Some(Quat::from_euler(EulerRot::XYZ, rx, ry, rz).normalize());
    }
    if let Some(warped) = ts0.and_then(|s| s.eval_segment_ease(u as f32)) {
        return Some(slerp_extrapolate(keys[i0].1, keys[i1].1, warped));
    }
    if mode == Interpolation::Smooth {
        let packed = |i: usize| (keys[i].0,keys[i].1.to_array());
        if let Some(saved) = preserved_span(sampler,1,packed(i0),packed(i1)) {
            return Some(Quat::from_array(saved.at(t)).normalize());
        }
    }
    sample_quat_looped(keys, t, mode, loop_span)
}

/// A request can sample multiple layers with the same bone indices. The track
/// address is unique for the duration of the immutable borrow, even across layers.
#[derive(Default)]
pub(crate) struct SampleCache<'a> {
    tracks: std::collections::HashMap<*const Track, TrackSampler<'a>>,
}

impl<'a> SampleCache<'a> {
    pub(crate) fn sample(&mut self, clip: &Clip, track: &'a Track, time: f64)
        -> (Option<Vec3>, Option<Quat>, Option<Vec3>)
    {
        let plain;
        let sampler = if track.key_tangents.is_empty() {
            plain = TrackSampler::new(track);
            &plain
        } else {
            self.tracks.entry(track).or_insert_with(|| TrackSampler::new(track))
        };
        sampler.sample(clip, time)
    }

    pub(crate) fn pose(&mut self, skeleton: &Skeleton, clip: &'a Clip, time: f64) -> Vec<Transform> {
        let mut pose = skeleton.rest_pose();
        for track in &clip.tracks {
            let Some(tf) = pose.get_mut(track.bone_index) else { continue };
            let (tr, rot, sc) = self.sample(clip, track, time);
            if let Some(v) = tr { tf.translation = v; }
            if let Some(v) = rot { tf.rotation = v; }
            if let Some(v) = sc { tf.scale = v; }
        }
        pose
    }
}

pub fn sample_pose(skeleton: &Skeleton, clip: &Clip, time_sec: f64) -> Vec<Transform> {
    SampleCache::default().pose(skeleton, clip, time_sec)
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

/// The key a `Step` clip holds at `t`. The same frame computed two ways can differ in the last
/// digit; without the tolerance the held value would change one frame late.
fn held_key<T>(keys: &[(f64, T)], t: f64) -> usize {
    keys.partition_point(|k| k.0 <= t + 1e-6).saturating_sub(1)
}

/// The key segment `[i0, i1]` that holds `t`, and how far along it `t` is (0..1).
/// `None` when `t` is on or outside the first/last key (callers hold that key's value).
fn key_segment<T>(keys: &[(f64, T)], t: f64) -> Option<(usize, usize, f64)> {
    if keys.len() < 2 || t <= keys[0].0 {
        return None;
    }
    let last = keys.len() - 1;
    if t >= keys[last].0 {
        return None;
    }
    let idx = keys.partition_point(|k| k.0 <= t);
    let i0 = idx.saturating_sub(1);
    let i1 = idx.min(last);
    let dt = keys[i1].0 - keys[i0].0;
    if dt <= 1e-9 {
        return None;
    }
    Some((i0, i1, ((t - keys[i0].0) / dt).clamp(0.0, 1.0)))
}

/// Auto-clamped slope at a key (Blender's "Auto Clamped" handles): flat at the first and last
/// key and at turning points, otherwise the slope of the line through its two neighbours.
/// That slope is limited once, against both segments that meet at the key, to at most three
/// times the shallower one (Fritsch-Butland), so the curve never overshoots either segment and
/// leaves the key at the same speed it arrived.
fn auto_clamped_slope(prev: Option<(f64, f32)>, cur: (f64, f32), next: Option<(f64, f32)>) -> f32 {
    let (Some(p), Some(n)) = (prev, next) else {
        return 0.0;
    };
    let dt_left = (cur.0 - p.0) as f32;
    let dt_right = (n.0 - cur.0) as f32;
    if dt_left <= 1e-9 || dt_right <= 1e-9 {
        return 0.0;
    }
    let d_left = (cur.1 - p.1) / dt_left;
    let d_right = (n.1 - cur.1) / dt_right;
    if d_left * d_right <= 0.0 {
        return 0.0;
    }
    let m = (n.1 - p.1) / (dt_left + dt_right);
    let limit = 3.0 * d_left.abs().min(d_right.abs());
    m.clamp(-limit, limit)
}

/// Cubic Hermite between `k0` and `k1` with auto-clamped slopes. Each key's slope is the same on
/// both sides of it, and small enough that the curve stays within the two key values.
fn smooth_scalar(
    prev: Option<(f64, f32)>,
    k0: (f64, f32),
    k1: (f64, f32),
    next: Option<(f64, f32)>,
    u: f32,
) -> f32 {
    let dt = (k1.0 - k0.0) as f32;
    if dt <= 1e-9 {
        return k0.1;
    }
    let m0 = auto_clamped_slope(prev, k0, Some(k1));
    let m1 = auto_clamped_slope(Some(k0), k1, next);
    let u2 = u * u;
    let u3 = u2 * u;
    let h00 = 2.0 * u3 - 3.0 * u2 + 1.0;
    let h10 = u3 - 2.0 * u2 + u;
    let h01 = -2.0 * u3 + 3.0 * u2;
    let h11 = u3 - u2;
    h00 * k0.1 + h10 * dt * m0 + h01 * k1.1 + h11 * dt * m1
}

/// The keys on either side of segment `[i0, i1]`, which set the `Smooth` slopes at its ends.
/// With `loop_span` (a cycle of that length whose first key is at 0 and last key at the end),
/// the first key's left neighbour is the key before the last, one cycle earlier, and the last
/// key's right neighbour is the second key, one cycle later, so the seam is crossed at speed.
fn segment_neighbours<T: Copy>(
    keys: &[(f64, T)],
    i0: usize,
    i1: usize,
    loop_span: Option<f64>,
) -> (Option<(f64, T)>, Option<(f64, T)>) {
    let n = keys.len();
    let wraps = loop_span.filter(|&span| {
        n >= 3 && keys[0].0.abs() < 1e-3 && (keys[n - 1].0 - span).abs() < 1e-3
    });
    let prev = match i0.checked_sub(1) {
        Some(i) => Some(keys[i]),
        None => wraps.map(|span| (keys[n - 2].0 - span, keys[n - 2].1)),
    };
    let next = match keys.get(i1 + 1) {
        Some(&k) => Some(k),
        None => wraps.map(|span| (keys[1].0 + span, keys[1].1)),
    };
    (prev, next)
}

/// Samples one scalar curve given as `(time, value)` keys with the clip's `Smooth` rule.
/// Used by playback and by the Graph Editor so both draw the same curve.
pub fn sample_scalar_smooth(keys: &[(f64, f32)], t: f64) -> Option<f32> {
    sample_scalar_smooth_looped(keys, t, None)
}

/// `sample_scalar_smooth` for a clip that may loop (see `Clip::loop_span`).
pub fn sample_scalar_smooth_looped(keys: &[(f64, f32)], t: f64, loop_span: Option<f64>) -> Option<f32> {
    let first = keys.first()?;
    if keys.len() == 1 || t <= first.0 {
        return Some(first.1);
    }
    let Some((i0, i1, u)) = key_segment(keys, t) else {
        return Some(keys[keys.len() - 1].1);
    };
    let (prev, next) = segment_neighbours(keys, i0, i1, loop_span);
    Some(smooth_scalar(prev, keys[i0], keys[i1], next, u as f32))
}

/// Like `sample_vec3`, honouring the clip's interpolation mode.
pub fn sample_vec3_interp(keys: &[(f64, Vec3)], t: f64, mode: Interpolation) -> Option<Vec3> {
    sample_vec3_looped(keys, t, mode, None)
}

/// `sample_vec3_interp` for a clip that may loop (see `Clip::loop_span`).
pub fn sample_vec3_looped(
    keys: &[(f64, Vec3)],
    t: f64,
    mode: Interpolation,
    loop_span: Option<f64>,
) -> Option<Vec3> {
    match mode {
        Interpolation::Linear => return sample_vec3(keys, t),
        Interpolation::Step | Interpolation::Smooth => {}
    }
    let first = keys.first()?;
    if keys.len() == 1 || t <= first.0 {
        return Some(first.1);
    }
    if mode == Interpolation::Step {
        return Some(keys[held_key(keys, t)].1);
    }
    let Some((i0, i1, u)) = key_segment(keys, t) else {
        // Past the last key, or two keys at the same time: hold the key at/before `t`.
        let idx = keys.partition_point(|k| k.0 <= t).saturating_sub(1);
        return Some(keys[idx].1);
    };
    let (prev, next) = segment_neighbours(keys, i0, i1, loop_span);
    let (t0, v0) = keys[i0];
    let (t1, v1) = keys[i1];
    let axis = |f: fn(Vec3) -> f32| {
        smooth_scalar(
            prev.map(|(pt, pv)| (pt, f(pv))),
            (t0, f(v0)),
            (t1, f(v1)),
            next.map(|(nt, nv)| (nt, f(nv))),
            u as f32,
        )
    };
    Some(Vec3::new(axis(|v| v.x), axis(|v| v.y), axis(|v| v.z)))
}

/// Like `sample_quat`, honouring the clip's interpolation mode. `Smooth` runs the curve on each
/// quaternion component (on keys flipped into one hemisphere) and normalizes, as glTF's
/// CUBICSPLINE does, so rotations ease in and out the same way positions do.
pub fn sample_quat_interp(keys: &[(f64, Quat)], t: f64, mode: Interpolation) -> Option<Quat> {
    sample_quat_looped(keys, t, mode, None)
}

/// `sample_quat_interp` for a clip that may loop (see `Clip::loop_span`).
pub fn sample_quat_looped(
    keys: &[(f64, Quat)],
    t: f64,
    mode: Interpolation,
    loop_span: Option<f64>,
) -> Option<Quat> {
    match mode {
        Interpolation::Linear => return sample_quat(keys, t),
        Interpolation::Step | Interpolation::Smooth => {}
    }
    let first = keys.first()?;
    if keys.len() == 1 || t <= first.0 {
        return Some(first.1.normalize());
    }
    if mode == Interpolation::Step {
        return Some(keys[held_key(keys, t)].1.normalize());
    }
    let Some((i0, i1, u)) = key_segment(keys, t) else {
        let idx = keys.partition_point(|k| k.0 <= t).saturating_sub(1);
        return Some(keys[idx].1.normalize());
    };
    let same_side = |q: Quat, reference: Quat| if q.dot(reference) < 0.0 { -q } else { q };
    let (t0, q0) = (keys[i0].0, keys[i0].1.normalize());
    let (t1, q1) = (keys[i1].0, same_side(keys[i1].1.normalize(), q0));
    let (prev, next) = segment_neighbours(keys, i0, i1, loop_span);
    let prev = prev.map(|(pt, pq)| (pt, same_side(pq.normalize(), q0)));
    let next = next.map(|(nt, nq)| (nt, same_side(nq.normalize(), q1)));
    let comp = |f: fn(Quat) -> f32| {
        smooth_scalar(
            prev.map(|(pt, pq)| (pt, f(pq))),
            (t0, f(q0)),
            (t1, f(q1)),
            next.map(|(nt, nq)| (nt, f(nq))),
            u as f32,
        )
    };
    let q = Quat::from_xyzw(comp(|q| q.x), comp(|q| q.y), comp(|q| q.z), comp(|q| q.w));
    if q.length_squared() < 1e-12 {
        return Some(slerp_shortest(q0, q1, u as f32));
    }
    Some(q.normalize())
}

fn snap_time(t: f64, snap_fps: Option<f32>) -> f64 {
    match snap_fps {
        Some(fps) => {
            let f = fps.max(1.0) as f64;
            (t * f).round() / f
        }
        None => t,
    }
}

fn clean_rippled_time(t: f64, ripple_dt: f64, snap_fps: Option<f32>) -> f64 {
    let mut dst_t = (t + ripple_dt).max(0.0);
    if let Some(fps_val) = snap_fps {
        let f = fps_val.max(1.0) as f64;
        if (dst_t * f - (dst_t * f).round()).abs() < 1e-3 {
            dst_t = (dst_t * f).round() / f;
        }
    }
    dst_t
}

fn merge_stretched_channel<T: Copy>(
    head: Vec<(f64, T)>,
    mut new_mid: Vec<(f64, T)>,
    new_tail: Vec<(f64, T)>,
    eps: f64,
) -> Vec<(f64, T)> {
    new_mid.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut dedup_mid: Vec<(f64, T)> = Vec::with_capacity(new_mid.len());
    for (t, v) in new_mid {
        if let Some(last) = dedup_mid.last_mut() {
            if (t - last.0).abs() <= eps {
                *last = (t, v);
                continue;
            }
        }
        dedup_mid.push((t, v));
    }

    let mut combined: Vec<(f64, T)> =
        Vec::with_capacity(head.len() + dedup_mid.len() + new_tail.len());
    for (t, v) in head {
        if !dedup_mid.iter().any(|&(mt, _)| (mt - t).abs() <= eps) {
            combined.push((t, v));
        }
    }
    combined.extend(dedup_mid.iter().copied());
    for (t, v) in new_tail {
        if !dedup_mid.iter().any(|&(mt, _)| (mt - t).abs() <= eps) {
            combined.push((t, v));
        }
    }
    combined.sort_by(|a, b| a.0.total_cmp(&b.0));

    let mut out: Vec<(f64, T)> = Vec::with_capacity(combined.len());
    for (t, v) in combined {
        if let Some(last) = out.last_mut() {
            if (t - last.0).abs() <= eps {
                *last = (t, v);
                continue;
            }
        }
        out.push((t, v));
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn stretch_vec3_channel(
    orig_keys: &[(f64, Vec3)],
    region_start: f64,
    region_end: f64,
    new_start: f64,
    scale: f64,
    ripple: bool,
    ripple_dt: f64,
    snap_fps: Option<f32>,
    eps: f64,
    mode: Interpolation,
    loop_span: Option<f64>,
) -> Vec<(f64, Vec3)> {
    if orig_keys.is_empty() {
        return Vec::new();
    }
    let mut head = Vec::new();
    let mut mid = Vec::new();
    let mut tail = Vec::new();
    for &(t, v) in orig_keys {
        if t < region_start - eps {
            head.push((t, v));
        } else if t <= region_end + eps {
            mid.push((t, v));
        } else {
            tail.push((t, v));
        }
    }

    let mut new_mid = Vec::new();
    if !mid.is_empty() {
        if let Some(fps_val) = snap_fps {
            let f = fps_val.max(1.0) as f64;
            let mid_t0 = mid[0].0;
            let mid_t1 = mid[mid.len() - 1].0;
            let mid_orig_frames = ((mid_t1 - mid_t0) * f).round() as usize;
            let is_dense = mid_orig_frames >= 2
                && mid.len() >= 3
                && (mid.len() - 1) * 4 >= mid_orig_frames * 3;
            if is_dense {
                let raw_dst0 = (new_start + (mid_t0 - region_start) * scale).max(0.0);
                let raw_dst1 = (new_start + (mid_t1 - region_start) * scale).max(raw_dst0);
                let f0 = (raw_dst0 * f).round() as i64;
                let f1 = (raw_dst1 * f).round() as i64;
                if f1 <= f0 {
                    new_mid.push(((f0.max(0) as f64) / f, mid[mid.len() - 1].1));
                } else {
                    for fi in f0..=f1 {
                        let u = (fi - f0) as f64 / (f1 - f0) as f64;
                        let sample_t = mid_t0 + u * (mid_t1 - mid_t0);
                        if let Some(val) = sample_vec3_looped(orig_keys, sample_t, mode, loop_span) {
                            new_mid.push(((fi.max(0) as f64) / f, val));
                        }
                    }
                }
            } else {
                for (src_t, v) in mid {
                    let dst_t = (((new_start + (src_t - region_start) * scale).max(0.0)) * f)
                        .round()
                        / f;
                    new_mid.push((dst_t, v));
                }
            }
        } else {
            for (src_t, v) in mid {
                let dst_t = (new_start + (src_t - region_start) * scale).max(0.0);
                new_mid.push((dst_t, v));
            }
        }
    }

    let new_tail: Vec<(f64, Vec3)> = tail
        .into_iter()
        .map(|(t, v)| {
            let dst_t = if ripple {
                clean_rippled_time(t, ripple_dt, snap_fps)
            } else {
                t
            };
            (dst_t, v)
        })
        .collect();

    merge_stretched_channel(head, new_mid, new_tail, eps)
}

#[allow(clippy::too_many_arguments)]
fn stretch_quat_channel(
    orig_keys: &[(f64, Quat)],
    region_start: f64,
    region_end: f64,
    new_start: f64,
    scale: f64,
    ripple: bool,
    ripple_dt: f64,
    snap_fps: Option<f32>,
    eps: f64,
    mode: Interpolation,
    loop_span: Option<f64>,
) -> Vec<(f64, Quat)> {
    if orig_keys.is_empty() {
        return Vec::new();
    }
    let mut head = Vec::new();
    let mut mid = Vec::new();
    let mut tail = Vec::new();
    for &(t, q) in orig_keys {
        if t < region_start - eps {
            head.push((t, q));
        } else if t <= region_end + eps {
            mid.push((t, q));
        } else {
            tail.push((t, q));
        }
    }

    let mut new_mid = Vec::new();
    if !mid.is_empty() {
        if let Some(fps_val) = snap_fps {
            let f = fps_val.max(1.0) as f64;
            let mid_t0 = mid[0].0;
            let mid_t1 = mid[mid.len() - 1].0;
            let mid_orig_frames = ((mid_t1 - mid_t0) * f).round() as usize;
            let is_dense = mid_orig_frames >= 2
                && mid.len() >= 3
                && (mid.len() - 1) * 4 >= mid_orig_frames * 3;
            if is_dense {
                let raw_dst0 = (new_start + (mid_t0 - region_start) * scale).max(0.0);
                let raw_dst1 = (new_start + (mid_t1 - region_start) * scale).max(raw_dst0);
                let f0 = (raw_dst0 * f).round() as i64;
                let f1 = (raw_dst1 * f).round() as i64;
                if f1 <= f0 {
                    new_mid.push(((f0.max(0) as f64) / f, mid[mid.len() - 1].1));
                } else {
                    for fi in f0..=f1 {
                        let u = (fi - f0) as f64 / (f1 - f0) as f64;
                        let sample_t = mid_t0 + u * (mid_t1 - mid_t0);
                        if let Some(q) = sample_quat_looped(orig_keys, sample_t, mode, loop_span) {
                            new_mid.push(((fi.max(0) as f64) / f, q));
                        }
                    }
                }
            } else {
                for (src_t, q) in mid {
                    let dst_t = (((new_start + (src_t - region_start) * scale).max(0.0)) * f)
                        .round()
                        / f;
                    new_mid.push((dst_t, q));
                }
            }
        } else {
            for (src_t, q) in mid {
                let dst_t = (new_start + (src_t - region_start) * scale).max(0.0);
                new_mid.push((dst_t, q));
            }
        }
    }

    let new_tail: Vec<(f64, Quat)> = tail
        .into_iter()
        .map(|(t, q)| {
            let dst_t = if ripple {
                clean_rippled_time(t, ripple_dt, snap_fps)
            } else {
                t
            };
            (dst_t, q)
        })
        .collect();

    let mut out = merge_stretched_channel(head, new_mid, new_tail, eps);
    for i in 1..out.len() {
        let prev = out[i - 1].1.normalize();
        let mut cur = out[i].1.normalize();
        if prev.dot(cur) < 0.0 {
            cur = -cur;
        }
        out[i].1 = cur;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skeleton::Bone;

    fn one_bone() -> Skeleton {
        Skeleton {
            fbx_frames: false,
            bones: vec![Bone {
                name: "root".into(),
                parent: None,
                rest_local: Transform::IDENTITY,
                inverse_bind: glam::Mat4::IDENTITY,
            }],
        }
    }

    fn x_keys(points: &[(f64, f32)]) -> Vec<(f64, Vec3)> {
        points.iter().map(|&(t, x)| (t, Vec3::new(x, 0.0, 0.0))).collect()
    }

    #[test]
    fn interpolation_linear_is_unchanged_default() {
        let keys = x_keys(&[(0.0, 0.0), (1.0, 1.0)]);
        assert_eq!(Clip::new_empty("c", 1.0, 30.0).interpolation, Interpolation::Linear);
        let a = sample_vec3_interp(&keys, 0.25, Interpolation::Linear).unwrap();
        let b = sample_vec3(&keys, 0.25).unwrap();
        assert!((a - b).length() < 1e-6);
        assert!((a.x - 0.25).abs() < 1e-6);
    }

    #[test]
    fn interpolation_step_holds_until_next_key() {
        let keys = x_keys(&[(0.0, 0.0), (0.5, 2.0), (1.0, 5.0)]);
        let at = |t: f64| sample_vec3_interp(&keys, t, Interpolation::Step).unwrap().x;
        assert_eq!(at(0.0), 0.0);
        assert_eq!(at(0.49), 0.0);
        assert_eq!(at(0.5), 2.0);
        assert_eq!(at(0.99), 2.0);
        assert_eq!(at(1.0), 5.0);
        assert_eq!(at(3.0), 5.0);
    }

    #[test]
    fn interpolation_smooth_eases_in_and_out_between_two_keys() {
        let keys = x_keys(&[(0.0, 0.0), (1.0, 1.0)]);
        let at = |t: f64| sample_vec3_interp(&keys, t, Interpolation::Smooth).unwrap().x;
        assert!((at(0.0) - 0.0).abs() < 1e-6);
        assert!((at(1.0) - 1.0).abs() < 1e-6);
        assert!((at(0.5) - 0.5).abs() < 1e-5);
        assert!(at(0.1) < 0.05, "should start slowly, got {}", at(0.1));
        assert!(at(0.9) > 0.95, "should stop slowly, got {}", at(0.9));
    }

    #[test]
    fn interpolation_smooth_never_overshoots_and_flows_through_middle_keys() {
        // Rise, hold, fall: no sample may leave the range of its two keys.
        let keys = x_keys(&[(0.0, 0.0), (0.3, 10.0), (0.6, 10.0), (1.0, 0.0)]);
        for i in 0..=200 {
            let t = i as f64 / 200.0;
            let v = sample_vec3_interp(&keys, t, Interpolation::Smooth).unwrap().x;
            assert!((-1e-4..=10.0 + 1e-4).contains(&v), "overshoot at t={t}: {v}");
            if (0.3..=0.6).contains(&t) {
                assert!((v - 10.0).abs() < 1e-4, "hold drifted at t={t}: {v}");
            }
        }
        // A key in the middle of a steady motion keeps moving instead of stopping.
        let ramp = x_keys(&[(0.0, 0.0), (1.0, 1.0), (2.0, 2.0)]);
        let at = |t: f64| sample_vec3_interp(&ramp, t, Interpolation::Smooth).unwrap().x;
        assert!(at(1.05) - at(0.95) > 0.08, "stalled at the middle key");
    }

    #[test]
    fn interpolation_smooth_keeps_one_speed_through_a_middle_key() {
        // A steep segment into a shallow one: the key between them must be left at the speed it
        // was reached, and neither segment may overshoot.
        let keys = x_keys(&[(0.0, 0.0), (1.0, 1.0), (2.0, 1.1)]);
        let at = |t: f64| sample_vec3_interp(&keys, t, Interpolation::Smooth).unwrap().x;
        let h = 1e-3;
        let left = (at(1.0) - at(1.0 - h)) / h as f32;
        let right = (at(1.0 + h) - at(1.0)) / h as f32;
        assert!((left - right).abs() < 0.02, "speed jumps at the key: {left} vs {right}");
        let mut prev = at(0.0);
        for i in 1..=400 {
            let v = at(i as f64 / 200.0);
            assert!(v >= prev - 1e-5, "went backwards at step {i}");
            assert!(v <= 1.1 + 1e-5, "overshot: {v}");
            prev = v;
        }
    }

    #[test]
    fn stretch_resamples_a_looping_clip_with_its_seam_slope() {
        // Dense keys over one full sine cycle. Resampling between keys must follow the looped
        // curve, so the seam keeps its speed instead of easing out and in again.
        let keys: Vec<(f64, Vec3)> = (0..=10)
            .map(|i| {
                let t = i as f64 / 10.0;
                (t, Vec3::new((t * std::f64::consts::TAU).sin() as f32, 0.0, 0.0))
            })
            .collect();
        let stretch = |span: Option<f64>| {
            stretch_vec3_channel(
                &keys,
                0.0,
                1.0,
                0.0,
                2.0,
                false,
                0.0,
                Some(10.0),
                1e-6,
                Interpolation::Smooth,
                span,
            )
        };
        let at = |out: &[(f64, Vec3)], t: f64| {
            out.iter()
                .find(|(kt, _)| (kt - t).abs() < 1e-6)
                .map(|(_, v)| v.x)
                .unwrap()
        };
        let looped = stretch(Some(1.0));
        let flat = stretch(None);
        let want = sample_vec3_looped(&keys, 0.05, Interpolation::Smooth, Some(1.0))
            .unwrap()
            .x;
        // Stretched to twice its length at 10 fps: the frame at 0.1 s plays source time 0.05 s.
        assert!((at(&looped, 0.1) - want).abs() < 1e-5);
        assert!(at(&looped, 0.1) > at(&flat, 0.1) + 1e-3);
    }

    #[test]
    fn stretch_keeps_step_values_when_resampling_dense_keys() {
        // Dense frame keys with a held jump: resampling at new frame times must only ever give
        // values that a Step clip actually plays, never a blend of two keys.
        let keys: Vec<(f64, Vec3)> = (0..=10)
            .map(|i| (i as f64 / 10.0, Vec3::splat(if i < 5 { 0.0 } else { 1.0 })))
            .collect();
        let out = stretch_vec3_channel(
            &keys,
            0.0,
            1.0,
            0.0,
            1.37,
            false,
            0.0,
            Some(10.0),
            1e-6,
            Interpolation::Step,
            None,
        );
        assert!(out.len() > keys.len());
        for (t, v) in out {
            assert!(v.x == 0.0 || v.x == 1.0, "blended value {} at t={t}", v.x);
        }
    }

    #[test]
    fn interpolation_smooth_rotation_eases_and_stays_normalized() {
        let q0 = Quat::IDENTITY;
        let q1 = Quat::from_rotation_y(std::f32::consts::FRAC_PI_2);
        let keys = vec![(0.0, q0), (1.0, -q1)]; // opposite hemisphere on purpose
        let at = |t: f64| sample_quat_interp(&keys, t, Interpolation::Smooth).unwrap();
        for i in 0..=20 {
            let q = at(i as f64 / 20.0);
            assert!((q.length() - 1.0).abs() < 1e-4);
        }
        assert!(at(0.0).angle_between(q0) < 1e-4);
        assert!(at(1.0).angle_between(q1) < 1e-4);
        let early = at(0.1).angle_between(q0).to_degrees();
        assert!(early < 9.0 * 0.6, "should ease out of the first key, moved {early} deg");
        let mid = at(0.5).angle_between(q0).to_degrees();
        assert!((mid - 45.0).abs() < 2.0, "took the long way or drifted: {mid} deg");
        let step = sample_quat_interp(&keys, 0.7, Interpolation::Step).unwrap();
        assert!(step.angle_between(q0) < 1e-4);
    }

    #[test]
    fn sample_pose_and_track_sampling_follow_clip_interpolation() {
        let skel = one_bone();
        let mut clip = Clip::new_empty("c", 1.0, 30.0);
        clip.set_bone_key_channels(0, 0.0, Some(Vec3::ZERO), None, None, 1e-6);
        clip.set_bone_key_channels(0, 1.0, Some(Vec3::X), None, None, 1e-6);
        let x = |c: &Clip| sample_pose(&skel, c, 0.25)[0].translation.x;
        assert!((x(&clip) - 0.25).abs() < 1e-5);
        clip.interpolation = Interpolation::Step;
        assert!(x(&clip).abs() < 1e-6);
        clip.interpolation = Interpolation::Smooth;
        let smooth = x(&clip);
        assert!(smooth > 0.0 && smooth < 0.25, "smooth start expected, got {smooth}");
        let (t, _, _) = clip.sample_track_transform(0, 0.25).unwrap();
        assert!((t.unwrap().x - smooth).abs() < 1e-6);
    }

    /// One cycle of a sine wave, keyed every quarter: 0, 1, 0, -1, 0.
    fn sine_cycle_clip() -> Clip {
        let mut clip = Clip::new_empty("walk", 1.0, 30.0);
        clip.interpolation = Interpolation::Smooth;
        for (t, x) in [(0.0, 0.0), (0.25, 1.0), (0.5, 0.0), (0.75, -1.0), (1.0, 0.0)] {
            clip.set_bone_key_channels(0, t, Some(Vec3::new(x, 0.0, 0.0)), None, None, 1e-6);
            let q = Quat::from_rotation_z(x * 0.5);
            clip.set_bone_key_channels(0, t, None, Some(q), None, 1e-6);
        }
        clip
    }

    #[test]
    fn looping_smooth_clip_keeps_its_speed_through_the_seam() {
        let skel = one_bone();
        let mut clip = sine_cycle_clip();
        let h = 1e-3;
        let x = |c: &Clip, t: f64| sample_pose(&skel, c, t)[0].translation.x;
        let rot = |c: &Clip, t: f64| sample_pose(&skel, c, t)[0].rotation;

        // Not marked as a cycle: Smooth eases to a stop at both ends.
        let start = (x(&clip, h) - x(&clip, 0.0)) / h as f32;
        assert!(start.abs() < 0.1, "a plain clip should start from rest, got {start}");

        clip.looping = true;
        let start = (x(&clip, h) - x(&clip, 0.0)) / h as f32;
        let end = (x(&clip, 1.0) - x(&clip, 1.0 - h)) / h as f32;
        assert!(start > 3.0, "should leave the first key moving, got {start}");
        assert!((start - end).abs() < 0.05, "speed changes across the seam: {end} then {start}");
        // Rotation crosses the seam at speed too.
        let r_start = rot(&clip, h).angle_between(rot(&clip, 0.0)) / h as f32;
        let r_end = rot(&clip, 1.0).angle_between(rot(&clip, 1.0 - h)) / h as f32;
        assert!(r_start > 1.0, "rotation stalled at the start: {r_start}");
        assert!((r_start - r_end).abs() < 0.05, "rotation speed jumps: {r_end} then {r_start}");
        // Keys are still hit exactly and nothing overshoots.
        assert!((x(&clip, 0.25) - 1.0).abs() < 1e-5);
        for i in 0..=200 {
            let v = x(&clip, i as f64 / 200.0);
            assert!((-1.0 - 1e-4..=1.0 + 1e-4).contains(&v), "overshoot: {v}");
        }
        // Layers sample their clip the same way.
        let tr = clip.sample_track_transform(0, h).unwrap().0.unwrap();
        assert!((tr.x - x(&clip, h)).abs() < 1e-6);
    }

    #[test]
    fn looping_changes_nothing_for_linear_step_or_tracks_that_do_not_span_the_cycle() {
        let skel = one_bone();
        let x = |c: &Clip, t: f64| sample_pose(&skel, c, t)[0].translation.x;
        for mode in [Interpolation::Linear, Interpolation::Step] {
            let mut clip = sine_cycle_clip();
            clip.interpolation = mode;
            let plain = x(&clip, 0.1);
            clip.looping = true;
            assert_eq!(plain, x(&clip, 0.1), "{mode:?} changed");
            assert_eq!(clip.loop_span(), None);
        }
        // Keys that stop before the end of the clip are not a cycle: no wrapping.
        let keys = x_keys(&[(0.0, 0.0), (0.25, 1.0), (0.5, 0.0)]);
        let plain = sample_vec3_looped(&keys, 0.01, Interpolation::Smooth, None).unwrap();
        let looped = sample_vec3_looped(&keys, 0.01, Interpolation::Smooth, Some(1.0)).unwrap();
        assert_eq!(plain, looped);
    }

    #[test]
    fn interpolation_saved_with_clip_and_old_files_load_as_linear() {
        let old = r#"{"name":"old","duration":1.0,"fps":30.0,"tracks":[]}"#;
        let clip: Clip = serde_json::from_str(old).unwrap();
        assert_eq!(clip.interpolation, Interpolation::Linear);
        assert!(!clip.looping, "old files are not cycles");

        let mut clip = Clip::new_empty("new", 1.0, 30.0);
        clip.interpolation = Interpolation::Smooth;
        clip.looping = true;
        let back: Clip = serde_json::from_str(&serde_json::to_string(&clip).unwrap()).unwrap();
        assert_eq!(back.interpolation, Interpolation::Smooth);
        assert!(back.looping);
        assert_eq!(Interpolation::parse("STEP"), Some(Interpolation::Step));
        assert_eq!(Interpolation::parse("wobbly"), None);
    }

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
            fbx_frames: false,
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
                key_kinds: vec![],
                key_tangents: vec![],
            }],
            interpolation: Interpolation::Linear,
            looping: false,
            morph_tracks: BTreeMap::new(),
        };
        let pose = sample_pose(&skel, &clip, 0.5);
        assert!(pose[0].rotation.dot(expected).abs() > 0.9999);
    }

    fn kinds_clip() -> Clip {
        let mut clip = Clip::new_empty("k", 2.0, 10.0);
        for (i, t) in [0.0, 0.5, 1.0, 1.5, 2.0].into_iter().enumerate() {
            let tf = Transform {
                translation: Vec3::splat(i as f32),
                ..Transform::IDENTITY
            };
            clip.set_bone_key(0, t, tf, 1e-6);
        }
        clip.set_key_kind(0, 0.5, KeyKind::Breakdown, 1e-6);
        clip.set_key_kind(0, 1.0, KeyKind::Extreme, 1e-6);
        clip
    }

    #[test]
    fn key_kinds_follow_their_keys_through_edits() {
        let eps = 1e-6;
        let mut clip = kinds_clip();
        assert_eq!(clip.key_kind(0, 0.0, eps), Some(KeyKind::Key));
        assert_eq!(clip.key_kind(0, 0.5, eps), Some(KeyKind::Breakdown));
        assert_eq!(clip.key_kind(0, 0.7, eps), None, "no key, no kind");
        assert!(!clip.set_key_kind(0, 0.7, KeyKind::Extreme, eps), "cannot mark a missing key");

        // Moving one key carries its mark and drops the mark of the key it lands on.
        assert!(clip.move_bone_key(0, 0.5, 1.0, eps));
        assert_eq!(clip.key_kind(0, 1.0, eps), Some(KeyKind::Breakdown));

        // Batch move, copy and delete.
        let mut clip = kinds_clip();
        clip.batch_transform_keys(&[(0, 0.5), (0, 1.0)], 0.2, false, eps);
        assert_eq!(clip.key_kind(0, 0.7, eps), Some(KeyKind::Breakdown));
        assert_eq!(clip.key_kind(0, 1.2, eps), Some(KeyKind::Extreme));
        assert!(clip.copy_bone_key(0, 1.2, 1.8, eps));
        assert_eq!(clip.key_kind(0, 1.8, eps), Some(KeyKind::Extreme));
        clip.remove_bone_key(0, 1.2, eps);
        clip.set_bone_key(0, 1.2, Transform::IDENTITY, eps);
        assert_eq!(clip.key_kind(0, 1.2, eps), Some(KeyKind::Key), "a new key starts plain");

        // Scaling and stretching move the marks with the keys.
        let mut clip = kinds_clip();
        let items: Vec<(usize, f64)> = [0.0, 0.5, 1.0].iter().map(|&t| (0, t)).collect();
        clip.batch_scale_keys(&items, 0.0, 2.0, Some(10.0), eps);
        assert_eq!(clip.key_kind(0, 1.0, eps), Some(KeyKind::Breakdown));
        assert_eq!(clip.key_kind(0, 2.0, eps), Some(KeyKind::Extreme));
        let mut clip = kinds_clip();
        let items: Vec<(usize, f64)> = [0.5, 1.0].iter().map(|&t| (0, t)).collect();
        clip.stretch_key_region(&items, 0.5, 1.5, true, Some(10.0), eps);
        assert_eq!(clip.key_kind(0, 0.5, eps), Some(KeyKind::Breakdown));
        assert_eq!(clip.key_kind(0, 1.5, eps), Some(KeyKind::Extreme));
    }

    #[test]
    fn key_kinds_are_saved_and_old_files_have_none() {
        let clip = kinds_clip();
        let json = serde_json::to_string(&clip).unwrap();
        let back: Clip = serde_json::from_str(&json).unwrap();
        assert_eq!(back.key_kind(0, 1.0, 1e-6), Some(KeyKind::Extreme));
        let plain = Clip::new_empty("p", 1.0, 30.0);
        let mut t = Track::new(0);
        t.upsert_translation(0.0, Vec3::ZERO, 1e-6);
        let mut plain = plain;
        plain.tracks.push(t);
        let json = serde_json::to_string(&plain).unwrap();
        assert!(!json.contains("key_kinds"), "plain clips keep their old file shape");
        assert_eq!(KeyKind::parse("Breakdown"), Some(KeyKind::Breakdown));
        assert_eq!(KeyKind::Extreme.next(), KeyKind::Key);
    }

    #[test]
    fn clip_copy_bone_key_preserves_source_and_creates_target() {
        let mut clip = Clip::new_empty("dup", 1.0, 30.0);
        let tf = Transform::new(Vec3::new(0.2, 0.5, 0.0), Quat::from_rotation_y(0.8), Vec3::ONE);
        clip.set_bone_key(0, 0.25, tf, 1e-4);
        assert!(clip.copy_bone_key(0, 0.25, 0.75, 1e-4));
        let keys = clip.bone_key_times(0);
        assert_eq!(keys.len(), 2);
        assert!((keys[0] - 0.25).abs() < 1e-4);
        assert!((keys[1] - 0.75).abs() < 1e-4);
    }

    #[test]
    fn a_new_key_does_not_pick_up_a_stale_mark() {
        let mut clip = kinds_clip();
        // A rewrite that dropped the key at 1.0 but left its mark behind.
        let tr = &mut clip.tracks[0];
        tr.translations.retain(|(t, _)| (*t - 1.0).abs() > 1e-6);
        tr.rotations.retain(|(t, _)| (*t - 1.0).abs() > 1e-6);
        tr.scales.retain(|(t, _)| (*t - 1.0).abs() > 1e-6);
        assert_eq!(clip.key_kind(0, 1.0, 1e-6), None);
        clip.set_bone_key(0, 1.0, Transform::IDENTITY, 1e-6);
        assert_eq!(clip.key_kind(0, 1.0, 1e-6), Some(KeyKind::Key), "a new key starts plain");
        // Re-keying an existing key keeps its mark.
        clip.set_bone_key(0, 0.5, Transform::IDENTITY, 1e-6);
        assert_eq!(clip.key_kind(0, 0.5, 1e-6), Some(KeyKind::Breakdown));
    }

    #[test]
    fn batch_transform_keys_shifts_adjacent_columns_without_self_clobber() {
        let mut clip = Clip::new_empty("batch", 1.0, 30.0);
        for bi in 0..3 {
            for (k, &t) in [0.1_f64, 0.2, 0.3].iter().enumerate() {
                let tf = Transform::new(
                    Vec3::new((bi * 10 + k) as f32, 0.0, 0.0),
                    Quat::IDENTITY,
                    Vec3::ONE,
                );
                clip.set_bone_key(bi, t, tf, 1e-4);
            }
        }
        let items: Vec<(usize, f64)> = (0..3)
            .flat_map(|bi| [0.1_f64, 0.2, 0.3].into_iter().map(move |t| (bi, t)))
            .collect();

        // Shift forward by +0.1s -> [0.2, 0.3, 0.4] without 0.1->0.2 clobbering 0.2
        let moved = clip.batch_transform_keys(&items, 0.1, false, 1e-4);
        assert_eq!(moved, 9);
        for bi in 0..3 {
            let ks = clip.bone_key_times(bi);
            assert_eq!(ks.len(), 3);
            assert!((ks[0] - 0.2).abs() < 1e-4);
            assert!((ks[1] - 0.3).abs() < 1e-4);
            assert!((ks[2] - 0.4).abs() < 1e-4);
            let tr = clip.tracks.iter().find(|t| t.bone_index == bi).unwrap();
            assert!((tr.translations[0].1.x - (bi * 10) as f32).abs() < 1e-4);
            assert!((tr.translations[2].1.x - (bi * 10 + 2) as f32).abs() < 1e-4);
        }

        // Duplicate shifted back by -0.15s -> 6 keys per bone
        let items2: Vec<(usize, f64)> = (0..3)
            .flat_map(|bi| [0.2_f64, 0.3, 0.4].into_iter().map(move |t| (bi, t)))
            .collect();
        let duped = clip.batch_transform_keys(&items2, -0.15, true, 1e-4);
        assert_eq!(duped, 9);
        for bi in 0..3 {
            assert_eq!(clip.bone_key_times(bi).len(), 6);
        }
    }

    #[test]
    fn batch_scale_keys_stretches_interval_with_frame_snap() {
        let mut clip = Clip::new_empty("scale", 2.0, 30.0);
        for (k, &t) in [0.1_f64, 0.2, 0.3].iter().enumerate() {
            clip.set_bone_key(
                0,
                t,
                Transform::new(Vec3::new(k as f32, 0.0, 0.0), Quat::IDENTITY, Vec3::ONE),
                1e-4,
            );
        }
        let items = vec![(0, 0.1), (0, 0.2), (0, 0.3)];
        let res = clip.batch_scale_keys(&items, 0.1, 2.0, Some(30.0), 1e-4);
        assert_eq!(res.len(), 3);
        let ks = clip.bone_key_times(0);
        assert_eq!(ks.len(), 3);
        assert!((ks[0] - 0.1).abs() < 1e-4);
        assert!((ks[1] - 0.3).abs() < 1e-4);
        assert!((ks[2] - 0.5).abs() < 1e-4);
    }

    #[test]
    fn stretch_key_region_ripples_tail_and_resamples_dense_baked_frames() {
        let fps = 30.0_f64;
        let mut clip = Clip::new_empty("dense", 30.0 / fps, fps as f32);
        for bi in 0..2 {
            for fi in 0..=30 {
                let t = fi as f64 / fps;
                let tf = Transform::new(
                    Vec3::new(fi as f32, bi as f32, 0.0),
                    Quat::from_rotation_y((fi as f32) * 0.05),
                    Vec3::ONE,
                );
                clip.set_bone_key(bi, t, tf, 1e-4);
            }
        }
        // Static bone with only a key at t=0 should not prevent duration updates
        clip.set_bone_key(2, 0.0, Transform::IDENTITY, 1e-4);

        // Select frames 10..=20 on bones 0 and 1, stretch to 10..=28 (+8F)
        let mut sel = Vec::new();
        for bi in 0..2 {
            for fi in 10..=20 {
                sel.push((bi, fi as f64 / fps));
            }
        }
        let updated = clip.stretch_key_region(
            &sel,
            10.0 / fps,
            28.0 / fps,
            true,
            Some(fps as f32),
            1e-4,
        );
        // 19 frames (10..=28) * 2 bones = 38 selected keys
        assert_eq!(updated.len(), 38);
        assert!((clip.duration - 38.0 / fps).abs() < 1e-4);
        let ks0 = clip.bone_key_times(0);
        assert_eq!(ks0.len(), 39);
        assert!((ks0[9] - 9.0 / fps).abs() < 1e-4);
        assert!((ks0[10] - 10.0 / fps).abs() < 1e-4);
        assert!((ks0[28] - 28.0 / fps).abs() < 1e-4);
        assert!((ks0[29] - 29.0 / fps).abs() < 1e-4);
        assert!((ks0[38] - 38.0 / fps).abs() < 1e-4);
        // Frame 19 is the exact midpoint of 10..=28 -> should sample original frame 15.0
        let mid_tr = clip.sample_track_transform(0, 19.0 / fps).unwrap().0.unwrap();
        assert!((mid_tr.x - 15.0).abs() < 1e-3);
        // Tail frame 29 (originally frame 21) preserves value 21.0
        let tail_tr = clip.sample_track_transform(0, 29.0 / fps).unwrap().0.unwrap();
        assert!((tail_tr.x - 21.0).abs() < 1e-3);

        // Now shrink 10..=28 -> 10..=16 (-12F)
        let shrunk = clip.stretch_key_region(
            &updated,
            10.0 / fps,
            16.0 / fps,
            true,
            Some(fps as f32),
            1e-4,
        );
        assert_eq!(shrunk.len(), 14); // 7 frames (10..=16) * 2 bones
        assert!((clip.duration - 26.0 / fps).abs() < 1e-4);
        let ks_after = clip.bone_key_times(0);
        assert_eq!(ks_after.len(), 27);
        assert!((ks_after[26] - 26.0 / fps).abs() < 1e-4);
    }

    #[test]
    fn stretch_key_region_preserves_sparse_hand_keyed_tracks() {
        let mut clip = Clip::new_empty("sparse", 1.0, 30.0);
        for (i, &t) in [0.0_f64, 0.2, 0.5, 1.0].iter().enumerate() {
            clip.set_bone_key(
                0,
                t,
                Transform::new(Vec3::new(i as f32, 0.0, 0.0), Quat::IDENTITY, Vec3::ONE),
                1e-4,
            );
        }
        let sel = vec![(0, 0.2), (0, 0.5)];
        let updated = clip.stretch_key_region(&sel, 0.2, 0.8, true, Some(30.0), 1e-4);
        assert_eq!(updated.len(), 2);
        let ks = clip.bone_key_times(0);
        assert_eq!(ks.len(), 4);
        assert!((ks[0] - 0.0).abs() < 1e-4);
        assert!((ks[1] - 0.2).abs() < 1e-4);
        assert!((ks[2] - 0.8).abs() < 1e-4);
        assert!((ks[3] - 1.3).abs() < 1e-4);
        assert!((clip.duration - 1.3).abs() < 1e-4);
    }

    #[test]
    fn step_key_shows_on_its_own_frame_however_the_time_was_computed() {
        let keys: Vec<(f64, Vec3)> = (0..=60).map(|i| (i as f64 / 30.0, Vec3::X * i as f32)).collect();
        let quats: Vec<(f64, Quat)> = (0..=60).map(|i| (i as f64 / 30.0, Quat::from_rotation_z(i as f32 * 0.02))).collect();
        for i in 0..=48 {
            // As the bakes step through a range: 0.4 s to 2 s in 48 frames.
            let t = 0.4 + 1.6 * (i as f64 / 48.0);
            let frame = (12 + i) as f32;
            assert_eq!(sample_vec3_interp(&keys, t, Interpolation::Step).unwrap().x, frame);
            let q = sample_quat_interp(&quats, t, Interpolation::Step).unwrap();
            assert!(q.angle_between(Quat::from_rotation_z(frame * 0.02)) < 5e-3, "frame {frame}");
        }
    }
}

#[test]
fn audit_tangent_sampler_matches_full_euler_curves_after_direct_edits() {
    let mut track = Track::new(0);
    for i in 0..=24 {
        let t = i as f64 / 12.;
        let q = Quat::from_euler(EulerRot::XYZ, 0.2, (i as f32 * 15.).to_radians(), t as f32);
        track.rotations.push((t, if i % 2 == 0 { q } else { -q }));
        let mut ts = KeyTangentSet::default();
        ts.r[i % 3] = Some(ChannelTangent::with_mode(TangentMode::Flat));
        if i % 4 == 0 { ts.interpolation = Some(Interpolation::Step); }
        track.key_tangents.push((t, ts));
    }
    let mut first = track.key_tangents[0].1;
    first.r[1] = Some(ChannelTangent::with_mode(TangentMode::Linear));
    track.key_tangents.insert(0, (-1e-3, first));
    let mut worst = 0f64;
    for pass in 0..2 {
        if pass == 1 {
            track.rotations[6].1 = Quat::from_rotation_z(2.);
            track.key_tangents.swap(1, 5);
        }
        let sampler = TrackSampler::new(&track);
        for &(time, _) in &track.rotations {
            assert_eq!(sampler.tangent(time, 1e-3), track.key_tangent_at(time, 1e-3));
        }
        for mode in [Interpolation::Linear, Interpolation::Step, Interpolation::Smooth] {
            for frame in 1..120 {
                let time = frame as f64 / 60.;
                let (i, _, _) = key_segment(&track.rotations, time).unwrap();
                let mode_at = track.key_tangent_at(track.rotations[i].0, 1e-3).and_then(|s| s.interpolation).unwrap_or(mode);
                let default_mode = match mode_at {
                    Interpolation::Linear => TangentMode::Linear,
                    Interpolation::Step => TangentMode::Step,
                    Interpolation::Smooth => TangentMode::Auto,
                };
                // Independent full-track reference with a linear first-match scan.
                let mut prev = None;
                let mut curves = [Vec::new(), Vec::new(), Vec::new()];
                for &(t, q) in &track.rotations {
                    let angles = crate::curve::euler_xyz_deg(q, prev);
                    prev = Some(angles);
                    for a in 0..3 {
                        curves[a].push(match track.key_tangent_at(t, 1e-3).and_then(|s| s.r[a]) {
                            Some(c) => CurveKey::from_tangent(t, angles[a], c),
                            None => CurveKey::new(t, angles[a], default_mode),
                        });
                    }
                }
                let [x, y, z] = curves.map(|c| eval_curve(&c, time, true).unwrap().to_radians());
                let old = Quat::from_euler(EulerRot::XYZ, x, y, z).normalize().as_dquat().normalize();
                let new = sample_rotation(&sampler, time, mode, None).unwrap().as_dquat().normalize();
                let error = old.angle_between(new).to_degrees();
                assert!(error.is_finite() && error <= 1e-4, "{time}: {error}");
                worst = worst.max(error);
            }
        }
    }
    eprintln!("maximum tangent rotation difference: {worst:.9} degrees");
}
