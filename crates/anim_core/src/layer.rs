use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use glam::{Quat, Vec3};
use serde::{Deserialize, Serialize};

use crate::clip::{slerp_shortest, Clip, Interpolation, SampleCache};
use crate::auto_fix::{AutoFixConfig, AUTO_FIX_LAYER_NAME};
use crate::constraints::{apply_constraints, bake_constraints_to_layer, RigConstraint};
use crate::motion_ops::AttachedProp;
use crate::physics::BodyCollider;
use crate::skeleton::{Skeleton, Transform};

/// Runtime-only replay context attached to managed quality layers (e.g. `Quality: Weapon Grip`)
/// so even direct Rust calls (`run_transition` after `run_weapon_grip`) can deterministically
/// replay downstream managed layers in canonical pipeline order. Excluded from serialization and
/// transparent to structural `PartialEq`.
#[derive(Debug, Clone)]
pub struct QualityReplayState {
    pub props: Vec<AttachedProp>,
    pub colliders: Vec<BodyCollider>,
    pub locked_bones: Vec<usize>,
}

#[derive(Debug, Clone)]
pub struct QualityReplayCache(pub Arc<QualityReplayState>);

impl PartialEq for QualityReplayCache {
    fn eq(&self, _other: &Self) -> bool {
        true
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LayerMode {
    Override,
    Additive,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnimLayer {
    pub name: String,
    pub mode: LayerMode,
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled_before_isolation: Option<bool>,
    pub weight: f32,
    pub clip: Clip,
    #[serde(default)]
    pub bone_mask: Vec<usize>,
    /// Seconds `(start, end)` the layer acts in. Outside them it adds nothing, so edits made
    /// later to the layers below show through. `None` means the whole timeline.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_range: Option<(f64, f64)>,
    /// Keys `(time, factor 0..1)` that scale `weight` over time: linear between keys, held
    /// before the first and after the last. Empty means a constant `weight`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub weight_keys: Vec<(f64, f32)>,
    /// The `자동 보정` layer that `refresh_auto_fix` rewrites; not for editing by hand.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_auto_fix: bool,
    /// Non-`None` only for layers created and owned by `motion_quality` (stores the canonical op id).
    /// User-created layers and old project files always default to `None` so name collisions can never
    /// cause user layers to be muted, overwritten, or deleted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub managed_quality: Option<String>,
    /// Normalized parameters used to generate this managed quality layer (enables canonical pipeline replay).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub managed_quality_params: Option<serde_json::Value>,
    /// Runtime-only replay context for direct Rust downstream replay (never serialized).
    #[serde(skip)]
    pub managed_replay_cache: Option<QualityReplayCache>,
    /// Preserves unknown fields written by newer AnimStudio versions across save/load round-trips.
    #[serde(flatten, default, skip_serializing_if = "BTreeMap::is_empty")]
    pub extra_fields: BTreeMap<String, serde_json::Value>,
}

impl AnimLayer {
    /// The layer's blend weight at `time_sec`, with its range and weight keys applied.
    pub fn weight_at(&self, time_sec: f64) -> f32 {
        if let Some((a, b)) = self.active_range {
            if time_sec < a.min(b) - 1e-6 || time_sec > a.max(b) + 1e-6 {
                return 0.0;
            }
        }
        let base = self.weight.clamp(0.0, 1.0);
        if self.weight_keys.is_empty() {
            return base;
        }
        base * weight_curve_at(&self.weight_keys, time_sec)
    }

    /// Detaches managed quality ownership so future quality operations never overwrite or delete
    /// a layer the user customized (keys, weight, weight keys, active range, bone mask, mode, or name).
    pub fn detach_managed_quality(&mut self) {
        if self.managed_quality.is_some() {
            self.managed_quality = None;
            self.managed_quality_params = None;
            self.managed_replay_cache = None;
        }
    }

    /// Adds or replaces the weight key at `time_sec` (keys stay sorted by time).
    pub fn set_weight_key(&mut self, time_sec: f64, factor: f32) {
        self.detach_managed_quality();
        let factor = factor.clamp(0.0, 1.0);
        if let Some(k) = self.weight_keys.iter_mut().find(|k| (k.0 - time_sec).abs() < 1e-4) {
            k.1 = factor;
            return;
        }
        let pos = self.weight_keys.partition_point(|k| k.0 < time_sec);
        self.weight_keys.insert(pos, (time_sec, factor));
    }
}

pub(crate) fn weight_curve_at(keys: &[(f64, f32)], t: f64) -> f32 {
    let first = keys[0];
    if t <= first.0 {
        return first.1.clamp(0.0, 1.0);
    }
    for w in keys.windows(2) {
        let (a, b) = (w[0], w[1]);
        if t <= b.0 {
            let span = b.0 - a.0;
            let u = if span > 1e-9 { ((t - a.0) / span) as f32 } else { 1.0 };
            return (a.1 + (b.1 - a.1) * u).clamp(0.0, 1.0);
        }
    }
    keys[keys.len() - 1].1.clamp(0.0, 1.0)
}

/// A named point (or `[time, end_time]` range / NotifyState) on the timeline, kept sorted by time.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Marker {
    /// Generated suggestions are replaceable. A user-authored marker never needs a reserved name.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub auto_draft: bool,
    pub time: f64,
    pub name: String,
    /// Optional end time for range markers / engine AnimNotifyState (e.g. Hitbox Active window).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_time: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LayerStack {
    pub base: Clip,
    pub layers: Vec<AnimLayer>,
    pub active_layer: Option<usize>,
    #[serde(default)]
    pub markers: Vec<Marker>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub constraints: Vec<RigConstraint>,
    /// Keyframed morph target (blendshape / facial expression) weights by target name.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub morph_tracks: BTreeMap<String, Vec<(f64, f32)>>,
    #[serde(default)]
    pub auto_fix: AutoFixConfig,
    /// Only the brief is persisted. A verdict is valid for one evaluation only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slash_intent: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub motion_style: Option<serde_json::Value>,
    /// The production form an automated caller submitted. Its verdict is never saved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub production_intent: Option<serde_json::Value>,
    /// Which receipt of `session::production` this clip was made under. Never saved or read from a file: a project
    /// that claims an intent has no receipt until the intent is submitted in this process.
    #[serde(skip)]
    pub receipt: u64,
    /// The clip state is undoable. The record of previous lock decisions is not.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lock_history: Vec<serde_json::Value>,
    /// Preserves unknown fields written by newer AnimStudio versions across save/load round-trips.
    #[serde(flatten, default, skip_serializing_if = "BTreeMap::is_empty")]
    pub extra_fields: BTreeMap<String, serde_json::Value>,
}

#[derive(Clone, Copy)]
pub enum CurveEdit {
    Interpolation(Interpolation),
    Tangent(crate::curve::TangentMode),
    Ease(crate::curve::EasePreset),
}

#[derive(Clone, Copy)]
pub enum Isolation {
    Solo(usize),
    Bypass,
    Restore,
}

impl LayerStack {
    /// No filters means the whole active clip, or base + every regular layer.
    pub fn edit_curves(&mut self, edit: CurveEdit, all_layers: bool, bones: Option<&[usize]>, times: Option<&[f64]>) -> bool {
        use crate::curve::{ChannelTangent, EasePreset, TangentMode};
        use crate::session::KEY_EPS;
        let mut changed = false;
        let mut apply = |clip: &mut Clip| {
            if let CurveEdit::Interpolation(mode) = edit {
                if bones.is_none() && times.is_none() {
                    changed |= clip.interpolation != mode;
                    clip.interpolation = mode;
                    for tr in &mut clip.tracks {
                        for (_, ts) in &mut tr.key_tangents {
                            changed |= ts.interpolation.take().is_some();
                        }
                        tr.key_tangents.retain(|(_, ts)| !ts.is_empty());
                    }
                    return;
                }
            }
            for tr in &mut clip.tracks {
                if bones.is_some_and(|b| !b.contains(&tr.bone_index)) { continue; }
                for time in tr.key_times() {
                    if times.is_some_and(|ts| !ts.iter().any(|t| (t - time).abs() <= KEY_EPS)) { continue; }
                    let old = tr.key_tangent_at(time, KEY_EPS).unwrap_or_default();
                    let mut ts = old;
                    match edit {
                        CurveEdit::Interpolation(mode) => ts.interpolation = (mode != clip.interpolation).then_some(mode),
                        CurveEdit::Ease(preset) => {
                            ts.custom_bezier = None;
                            ts.ease = (preset != EasePreset::AutoSmooth).then_some(preset);
                        }
                        CurveEdit::Tangent(mode) => {
                            let value = (mode != TangentMode::Auto).then(|| ChannelTangent::with_mode(mode));
                            let at = |t: f64| (t - time).abs() <= KEY_EPS;
                            if tr.translations.iter().any(|k| at(k.0)) { ts.t = [value; 3]; }
                            if tr.rotations.iter().any(|k| at(k.0)) { ts.r = [value; 3]; }
                            if tr.scales.iter().any(|k| at(k.0)) { ts.s = [value; 3]; }
                        }
                    }
                    if old != ts {
                        tr.set_key_tangent(time, ts, KEY_EPS);
                        changed = true;
                    }
                }
            }
        };
        if all_layers {
            apply(&mut self.base);
            for layer in &mut self.layers {
                if !layer.is_auto_fix { apply(&mut layer.clip); }
            }
        } else if !self.active_layer.is_some_and(|i| self.is_layer_auto_fix(i)) {
            apply(self.active_clip_mut());
            if changed {
                self.detach_active_managed_quality();
            }
        }
        changed
    }

    /// Save each item's original switch once, so reorder and deletion cannot shift the backup.
    pub fn isolate(&mut self, constraints: bool, action: Isolation) -> bool {
        let count = if constraints { self.constraints.len() } else { self.layers.len() };
        if matches!(action, Isolation::Solo(i) if i >= count) { return false; }
        let mut changed = false;
        let mut apply = |i: usize, enabled: &mut bool, saved: &mut Option<bool>| {
            let old = (*enabled, *saved);
            match action {
                Isolation::Restore => {
                    if let Some(was) = saved.take() { *enabled = was; }
                }
                _ => {
                    saved.get_or_insert(*enabled);
                    *enabled = matches!(action, Isolation::Solo(target) if target == i);
                }
            }
            changed |= old != (*enabled, *saved);
        };
        if constraints {
            for (i, c) in self.constraints.iter_mut().enumerate() {
                apply(i, &mut c.enabled, &mut c.enabled_before_isolation);
            }
        } else {
            for (i, l) in self.layers.iter_mut().enumerate() {
                apply(i, &mut l.enabled, &mut l.enabled_before_isolation);
            }
        }
        changed
    }

    pub fn from_base(mut base: Clip) -> Self {
        let morph_tracks = std::mem::take(&mut base.morph_tracks);
        Self {
            base,
            layers: Vec::new(),
            active_layer: None,
            markers: Vec::new(),
            constraints: Vec::new(),
            morph_tracks,
            auto_fix: AutoFixConfig::default(),
            slash_intent: None,
            motion_style: None,
            production_intent: None,
            receipt: 0,
            lock_history: Vec::new(),
            extra_fields: BTreeMap::new(),
        }
    }

    pub fn auto_fix_layer_index(&self) -> Option<usize> {
        self.layers.iter().position(|l| l.is_auto_fix)
    }

    pub fn is_layer_auto_fix(&self, idx: usize) -> bool {
        self.layers.get(idx).is_some_and(|l| l.is_auto_fix)
    }

    /// Turns the `자동 보정` layer into a plain override layer the user can edit, and stops
    /// recomputing it. False when there is no such layer.
    pub fn detach_auto_fix_layer(&mut self) -> bool {
        let Some(i) = self.auto_fix_layer_index() else {
            return false;
        };
        let layer = &mut self.layers[i];
        layer.is_auto_fix = false;
        layer.name = format!("{AUTO_FIX_LAYER_NAME} (편집용)");
        self.auto_fix.enabled = false;
        self.auto_fix.expert_enabled = false;
        true
    }

    /// Hides the `자동 보정` layer while an edit is made, so it does not cover the new keys.
    pub fn set_auto_fix_muted(&mut self, muted: bool) {
        if let Some(i) = self.auto_fix_layer_index() {
            self.layers[i].enabled = !muted;
        }
    }

    /// Inserts a marker keeping time order and returns its index.
    pub fn add_marker(&mut self, time: f64, name: impl Into<String>) -> usize {
        let pos = self.markers.partition_point(|m| m.time <= time);
        self.markers.insert(
            pos,
            Marker {
                auto_draft: false,
                time: time.max(0.0),
                name: name.into(),
                end_time: None,
            },
        );
        pos
    }

    /// Inserts a range marker (NotifyState `[start, end]`) keeping time order.
    pub fn add_range_marker(&mut self, start: f64, end: f64, name: impl Into<String>) -> usize {
        let a = start.min(end).max(0.0);
        let b = start.max(end).max(a);
        let pos = self.markers.partition_point(|m| m.time <= a);
        self.markers.insert(
            pos,
            Marker {
                auto_draft: false,
                time: a,
                name: name.into(),
                end_time: (b > a + 1e-4).then_some(b),
            },
        );
        pos
    }

    pub fn duration(&self) -> f64 {
        let mut dur = self.base.duration;
        for layer in &self.layers {
            if layer.enabled && layer.clip.duration > dur {
                dur = layer.clip.duration;
            }
        }
        // One frame, the shortest clip `new_clip` makes.
        dur.max(1.0 / self.fps() as f64)
    }

    pub fn fps(&self) -> f32 {
        self.base.fps.max(1.0)
    }

    /// Keep the grid and sample the exact endpoint once. A duration derived from
    /// two rounded MCP timestamps can be off by up to two rounding errors.
    pub(crate) fn sample_times(&self) -> Vec<f64> {
        let (end, fps) = (self.duration(), f64::from(self.fps()));
        let tolerance = 2. * crate::motion_review::TIME_ROUNDING;
        (0..=(end * fps).floor() as usize)
            .map(|i| i as f64 / fps)
            .take_while(|&t| (t as f32) < end as f32 && (t == 0. || t + tolerance < end))
            .chain(std::iter::once(end))
            .collect()
    }

    pub fn add_layer(&mut self, name: impl Into<String>, mode: LayerMode) -> usize {
        let layer = AnimLayer {
            name: name.into(),
            mode,
            enabled: true,
            enabled_before_isolation: None,
            weight: 1.0,
            clip: Clip::new_empty("layer", self.base.duration, self.base.fps),
            bone_mask: Vec::new(),
            active_range: None,
            weight_keys: Vec::new(),
            is_auto_fix: false,
            managed_quality: None,
            managed_quality_params: None,
            managed_replay_cache: None,
            extra_fields: BTreeMap::new(),
        };
        self.layers.push(layer);
        let idx = self.layers.len() - 1;
        self.active_layer = Some(idx);
        idx
    }

    /// Writes a tool's result into a new Override layer: `frames` holds `(time, pose without it, pose with it)`.
    /// Only the bones the tool moved are masked in, and those get a key on every frame, because an
    /// Override layer holds a bone at its nearest key wherever it has none. Returns the number of keys;
    /// when nothing moved no layer is made.
    pub(crate) fn add_changed_bones_layer(
        &mut self,
        name: &str,
        frames: &[(f64, Vec<Transform>, Vec<Transform>)],
        eps: f64,
    ) -> usize {
        let moved: BTreeSet<usize> = frames
            .iter()
            .flat_map(|(_, before, after)| before.iter().zip(after).enumerate())
            .filter(|(_, (a, b))| {
                a.translation.distance(b.translation) > 1e-5
                    || rotation_gap(a.rotation, b.rotation) > 1e-4
                    || a.scale.distance(b.scale) > 1e-4
            })
            .map(|(bi, _)| bi)
            .collect();
        if moved.is_empty() {
            return 0;
        }
        let li = self.add_layer(name, LayerMode::Override);
        for (t, _, after) in frames {
            for &bi in &moved {
                self.layers[li].clip.set_bone_key(bi, *t, after[bi], eps);
            }
        }
        let keys = moved.len() * frames.len();
        self.layers[li].bone_mask = moved.into_iter().collect();
        keys
    }

    pub fn remove_layer(&mut self, idx: usize) {
        if idx >= self.layers.len() {
            return;
        }
        self.layers.remove(idx);
        self.active_layer = match self.active_layer {
            Some(a) if a == idx => {
                if self.layers.is_empty() {
                    None
                } else {
                    Some(idx.min(self.layers.len() - 1))
                }
            }
            Some(a) if a > idx => Some(a - 1),
            other => other,
        };
    }

    pub fn active_clip(&self) -> &Clip {
        match self.active_layer.and_then(|i| self.layers.get(i)) {
            Some(l) => &l.clip,
            None => &self.base,
        }
    }

    pub fn active_clip_mut(&mut self) -> &mut Clip {
        match self.active_layer {
            Some(i) if i < self.layers.len() => &mut self.layers[i].clip,
            _ => &mut self.base,
        }
    }

    /// Keys `bone` in the active clip. A layer limited to other bones takes this one in as well, or
    /// the new pose would be written down and never shown.
    pub fn key_active(&mut self, bone: usize, t: f64, tf: Transform, eps: f64) {
        self.detach_active_managed_quality();
        self.let_active_layer_move(bone);
        self.active_clip_mut().set_bone_key(bone, t, tf, eps);
    }

    /// Manual edits on a managed quality layer turn it into a user-owned layer so future
    /// quality operations never overwrite, mute, or delete the user's hand-edited keys.
    pub fn detach_active_managed_quality(&mut self) {
        if let Some(layer) = self.active_layer.and_then(|i| self.layers.get_mut(i)) {
            if layer.managed_quality.is_some() {
                layer.managed_quality = None;
                layer.managed_quality_params = None;
                layer.managed_replay_cache = None;
            }
        }
    }

    /// Compares managed quality layers against a pre-edit snapshot and detaches ownership on any
    /// managed layer whose user-editable data (clip keys/eases/tangents, weight, weight_keys,
    /// active_range, bone_mask, mode, or name) was changed by a non-quality tool or GUI action.
    /// Simple enable/disable mute and isolation toggles do NOT detach ownership.
    pub fn detach_modified_managed_quality(&mut self, before: &LayerStack) {
        for layer in &mut self.layers {
            let Some(op) = layer.managed_quality.as_deref() else {
                continue;
            };
            if let Some(prev) = before
                .layers
                .iter()
                .find(|pl| pl.managed_quality.as_deref() == Some(op))
            {
                let user_modified = layer.clip != prev.clip
                    || layer.weight.to_bits() != prev.weight.to_bits()
                    || layer.weight_keys != prev.weight_keys
                    || layer.active_range != prev.active_range
                    || layer.bone_mask != prev.bone_mask
                    || layer.mode != prev.mode
                    || layer.name != prev.name;
                if user_modified {
                    layer.detach_managed_quality();
                }
            }
        }
    }

    fn let_active_layer_move(&mut self, bone: usize) {
        if let Some(layer) = self.active_layer.and_then(|i| self.layers.get_mut(i)) {
            if !layer.bone_mask.is_empty() && !layer.bone_mask.contains(&bone) {
                layer.bone_mask.push(bone);
            }
        }
    }

    pub fn evaluate_up_to(
        &self,
        skeleton: &Skeleton,
        time_sec: f64,
        max_layer_exclusive: usize,
    ) -> Vec<Transform> {
        self.sample_layers(skeleton, time_sec, max_layer_exclusive, &mut SampleCache::default())
    }

    fn sample_layers<'a>(
        &'a self, skeleton: &Skeleton, time_sec: f64, max_layer_exclusive: usize, cache: &mut SampleCache<'a>,
    ) -> Vec<Transform> {
        let mut pose = cache.pose(skeleton, &self.base, time_sec);
        let limit = max_layer_exclusive.min(self.layers.len());

        for layer in &self.layers[..limit] {
            if !layer.enabled {
                continue;
            }
            let w = layer.weight_at(time_sec);
            if w <= 0.0 {
                continue;
            }
            for track in &layer.clip.tracks {
                let b = track.bone_index;
                if !layer.bone_mask.is_empty() && !layer.bone_mask.contains(&b) {
                    continue;
                }
                let Some(bone_pose) = pose.get_mut(b) else {
                    continue;
                };
                let (ot, or, os) = cache.sample(&layer.clip, track, time_sec);
                match layer.mode {
                    LayerMode::Override => {
                        if let Some(t) = ot {
                            bone_pose.translation = bone_pose.translation.lerp(t, w);
                        }
                        if let Some(r) = or {
                            bone_pose.rotation = slerp_shortest(bone_pose.rotation, r, w);
                        }
                        if let Some(s) = os {
                            bone_pose.scale = bone_pose.scale.lerp(s, w);
                        }
                    }
                    LayerMode::Additive => {
                        if let Some(dt) = ot {
                            bone_pose.translation += dt * w;
                        }
                        if let Some(dr) = or {
                            let weighted_delta = slerp_shortest(Quat::IDENTITY, dr, w);
                            bone_pose.rotation = (bone_pose.rotation * weighted_delta).normalize();
                        }
                        if let Some(ds) = os {
                            let target_s = bone_pose.scale * ds;
                            bone_pose.scale = bone_pose.scale.lerp(target_s, w);
                        }
                    }
                }
            }
        }
        pose
    }

    /// True when every clip that plays holds its keys (Step) and no layer weight fades over time,
    /// so the evaluated pose only ever jumps between held values. Export then writes STEP
    /// samplers instead of LINEAR ones, which would blend across the frame before each change.
    pub fn holds_between_keys(&self) -> bool {
        self.base.interpolation == Interpolation::Step
            && self.layers.iter().filter(|l| l.enabled).all(|l| {
                l.clip.interpolation == Interpolation::Step && l.weight_keys.len() <= 1
            })
    }

    pub fn evaluate_layers_only(&self, skeleton: &Skeleton, time_sec: f64) -> Vec<Transform> {
        self.evaluate_up_to(skeleton, time_sec, self.layers.len())
    }

    pub fn evaluate(&self, skeleton: &Skeleton, time_sec: f64) -> Vec<Transform> {
        self.sampler(skeleton)(time_sec)
    }

    pub(crate) fn sampler<'a>(&'a self, skeleton: &'a Skeleton) -> impl FnMut(f64) -> Vec<Transform> + 'a {
        let mut cache = SampleCache::default();
        move |time_sec| {
            let mut pose = self.sample_layers(skeleton, time_sec, self.layers.len(), &mut cache);
            if !self.constraints.is_empty() {
                apply_constraints(skeleton, &mut pose, &self.constraints, time_sec);
            }
            pose
        }
    }

    /// Keys the active clip so that the whole stack, layers above included, shows `desired_local`.
    pub fn set_bone_pose_at(
        &mut self,
        skeleton: &Skeleton,
        time_sec: f64,
        bone_index: usize,
        desired_local: Transform,
        eps: f64,
    ) {
        let time_sec = time_sec.max(0.0);
        let active = self.active_layer.filter(|&i| i < self.layers.len());
        let (target, hidden) =
            self.remove_upper_layers(time_sec, bone_index, desired_local, active.map_or(0, |i| i + 1));
        let under = self
            .evaluate_up_to(skeleton, time_sec, active.unwrap_or(0))
            .get(bone_index)
            .copied()
            .unwrap_or_else(|| {
                skeleton
                    .bones
                    .get(bone_index)
                    .map(|b| b.rest_local)
                    .unwrap_or(Transform::IDENTITY)
            });
        // Keying a pose as it already is must not widen a layer the user limited to some bones.
        if (!hidden[0] && target.translation.distance(under.translation) > 1e-5)
            || (!hidden[1] && rotation_gap(target.rotation, under.rotation) > 1e-4)
            || (!hidden[2] && target.scale.distance(under.scale) > 1e-4)
        {
            self.let_active_layer_move(bone_index);
        }
        let additive = active.is_some_and(|i| self.layers[i].mode == LayerMode::Additive);
        let mut key = if additive {
            Transform::new(
                target.translation - under.translation,
                (under.rotation.normalize().inverse() * target.rotation.normalize()).normalize(),
                Vec3::new(
                    safe_div(target.scale.x, under.scale.x),
                    safe_div(target.scale.y, under.scale.y),
                    safe_div(target.scale.z, under.scale.z),
                ),
            )
        } else {
            target
        };
        // A layer that is only partly on shows part of its key, so the key has to reach further.
        // shortcut: below 5% weight the pose is not fully reached, to keep the keys sane.
        let w = active
            .filter(|&i| self.layers[i].enabled)
            .map_or(1.0, |i| self.layers[i].weight_at(time_sec));
        if w > 1e-3 && w < 1.0 {
            let reach = 1.0 / w.max(0.05);
            let from = if additive { Transform::IDENTITY } else { under };
            let from_rot = from.rotation.normalize();
            let mut d = (from_rot.inverse() * key.rotation.normalize()).normalize();
            if d.w < 0.0 {
                d = -d;
            }
            let (axis, angle) = d.to_axis_angle();
            // The blend takes the short way, so nothing past half a turn is reachable.
            let angle = (angle * reach).min(std::f32::consts::PI);
            key.translation = from.translation + (key.translation - from.translation) * reach;
            key.rotation = (from_rot * Quat::from_axis_angle(axis, angle)).normalize();
            key.scale = from.scale + (key.scale - from.scale) * reach;
        }

        self.detach_active_managed_quality();
        let clip = self.active_clip_mut();
        // A channel fully covered by a layer above cannot show the edit: keep what the clip has.
        let (t, r, s) = clip
            .sample_track_transform(bone_index, time_sec)
            .unwrap_or_default();
        clip.set_bone_key_channels(bone_index, time_sec,
            if hidden[0] { t } else { Some(key.translation) },
            if hidden[1] { r } else { Some(key.rotation) },
            if hidden[2] { s } else { Some(key.scale) }, eps);
    }

    /// Call before keying `bone` at `time` in an additive layer: keys the layer's present value where
    /// the part of the clip holding `time` ends, so the new key changes nothing past it. `start` and
    /// `end` split the clip into before, inside and after. Base and override layers are left alone.
    pub fn fence_additive_key(&mut self, bone: usize, time: f64, start: f64, end: f64, eps: f64) {
        let (dur, frame) = (self.duration(), 1.0 / self.fps() as f64);
        let Some(layer) = self.active_layer.and_then(|i| self.layers.get_mut(i)) else {
            return;
        };
        if layer.mode != LayerMode::Additive {
            return;
        }
        // An edit on the wall itself belongs inside, so the wall moves one frame out.
        let lo = if (time - start).abs() <= eps { start - frame } else { start };
        let hi = if (time - end).abs() <= eps { end + frame } else { end };
        let walls = if time < start - eps {
            [None, Some(start)]
        } else if time > end + eps {
            [Some(end), None]
        } else {
            [Some(lo), Some(hi)]
        };
        let span = layer.clip.loop_span();
        let old = layer.clip.tracks.iter().find(|tr| tr.bone_index == bone && layer.clip.interpolation == Interpolation::Smooth).cloned();
        let walls: Vec<_> = walls.into_iter().flatten().filter(|t| (-eps..=dur + eps).contains(t)).map(|t| (t,layer.clip.sample_track_transform(bone,t).unwrap_or_default())).collect();
        for &(t,(tr,rot,sc)) in &walls {
            // A key on the existing curve does not bend it, and a layer without keys adds nothing.
            let now = Transform::new(
                tr.unwrap_or(Vec3::ZERO),
                rot.unwrap_or(Quat::IDENTITY),
                sc.unwrap_or(Vec3::ONE),
            );
            layer.clip.set_bone_key(bone, t, now, eps);
        }
        if let (Some(old), Some(track)) = (old, layer.clip.tracks.iter_mut().find(|tr| tr.bone_index == bone)) {
            for (wall,_) in walls {
                track.preserve_smooth_wall(&old,wall,wall < time,span,eps);
            }
        }
    }

    /// Inverse of the blending in `evaluate_up_to` for `layers[first..]`: the pose below them that
    /// makes them output `pose`. The flags mark translation/rotation/scale that a full-weight
    /// override replaces, where no such pose exists.
    fn remove_upper_layers(
        &self,
        time_sec: f64,
        bone: usize,
        mut pose: Transform,
        first: usize,
    ) -> (Transform, [bool; 3]) {
        let mut hidden = [false; 3];
        for layer in self.layers[first..].iter().rev() {
            if !layer.enabled
                || layer.weight_at(time_sec) <= 0.0
                || (!layer.bone_mask.is_empty() && !layer.bone_mask.contains(&bone))
            {
                continue;
            }
            let Some((t, r, s)) = layer.clip.sample_track_transform(bone, time_sec) else {
                continue;
            };
            let w = layer.weight_at(time_sec).min(1.0);
            match layer.mode {
                LayerMode::Override => {
                    let rest = 1.0 - w;
                    if rest < 1e-3 {
                        hidden[0] |= t.is_some();
                        hidden[1] |= r.is_some();
                        hidden[2] |= s.is_some();
                        continue;
                    }
                    if let Some(t) = t {
                        pose.translation = (pose.translation - t * w) / rest;
                    }
                    if let Some(r) = r {
                        let r = r.normalize();
                        let mut d = (r.inverse() * pose.rotation).normalize();
                        if d.w < 0.0 {
                            d = -d;
                        }
                        let (axis, angle) = d.to_axis_angle();
                        // The blend takes the short way, so nothing past half a turn is reachable.
                        let angle = (angle / rest).min(std::f32::consts::PI);
                        pose.rotation = (r * Quat::from_axis_angle(axis, angle)).normalize();
                    }
                    if let Some(s) = s {
                        pose.scale = (pose.scale - s * w) / rest;
                    }
                }
                LayerMode::Additive => {
                    if let Some(dt) = t {
                        pose.translation -= dt * w;
                    }
                    if let Some(dr) = r {
                        let delta = slerp_shortest(Quat::IDENTITY, dr, w);
                        pose.rotation = (pose.rotation * delta.inverse()).normalize();
                    }
                    if let Some(ds) = s {
                        let k = Vec3::ONE.lerp(ds, w);
                        pose.scale = Vec3::new(
                            safe_div(pose.scale.x, k.x),
                            safe_div(pose.scale.y, k.y),
                            safe_div(pose.scale.z, k.z),
                        );
                    }
                }
            }
        }
        (pose, hidden)
    }

    /// Merges the layers into the base clip. The constraints stay live and act on the baked keys as they did on
    /// the layers: baked in as well, a foot roll would turn the foot twice.
    pub fn bake_to_base(&mut self, skeleton: &Skeleton) {
        let dur = self.duration();
        let fps = self.fps() as f64;
        let mut animated_bones = BTreeSet::new();
        for tr in &self.base.tracks {
            animated_bones.insert(tr.bone_index);
        }
        for layer in &self.layers {
            if layer.enabled && layer.weight > 0.0 {
                for tr in &layer.clip.tracks {
                    animated_bones.insert(tr.bone_index);
                }
            }
        }

        let num_frames = ((dur * fps).round() as usize).max(1) + 1;
        let mut baked = Clip::new_empty(self.base.name.clone(), dur, self.fps());
        baked.looping = self.base.looping;
        if self.holds_between_keys() {
            baked.interpolation = Interpolation::Step;
        }
        for f in 0..num_frames {
            let t = if f + 1 == num_frames {
                dur
            } else {
                (f as f64) / fps
            };
            let pose = self.evaluate_layers_only(skeleton, t);
            for &bi in &animated_bones {
                if let Some(&tf) = pose.get(bi) {
                    baked.set_bone_key(bi, t, tf, 1e-6);
                }
            }
        }

        self.base = baked;
        self.layers.clear();
        self.active_layer = None;
    }

    /// The whole stack as one clip, constraints and expression keys included.
    pub fn into_clip(mut self, skeleton: &Skeleton) -> Clip {
        bake_constraints_to_layer(skeleton, &mut self, 1e-6);
        self.bake_to_base(skeleton);
        Clip { morph_tracks: self.morph_tracks, ..self.base }
    }
}

/// Angle between two rotations in radians. `Quat::angle_between` goes through `acos`, which reads
/// two equal 32-bit rotations as up to 7e-4 apart; this stays exact near zero.
fn rotation_gap(a: Quat, b: Quat) -> f32 {
    let (a, b) = (a.normalize(), b.normalize());
    4.0 * (0.5 * (a - b).length().min((a + b).length())).min(1.0).asin()
}

fn safe_div(a: f32, b: f32) -> f32 {
    if b.abs() > 1e-5 {
        a / b
    } else {
        1.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skeleton::Bone;
    use glam::Mat4;

    #[test]
    fn holds_between_keys_only_when_everything_playing_is_step() {
        let mut base = Clip::new_empty("c", 1.0, 30.0);
        base.interpolation = Interpolation::Step;
        let mut stack = LayerStack::from_base(base);
        assert!(stack.holds_between_keys());
        stack.add_layer("l", LayerMode::Additive);
        assert!(!stack.holds_between_keys(), "a Linear layer blends");
        stack.layers[0].clip.interpolation = Interpolation::Step;
        assert!(stack.holds_between_keys());
        stack.layers[0].weight_keys = vec![(0.0, 0.0), (1.0, 1.0)];
        assert!(!stack.holds_between_keys(), "a weight fade blends");
        stack.layers[0].enabled = false;
        assert!(stack.holds_between_keys(), "a muted layer does not play");
        stack.base.interpolation = Interpolation::Smooth;
        assert!(!stack.holds_between_keys());
    }

    #[test]
    fn a_new_pose_shows_even_outside_the_bones_a_layer_is_limited_to() {
        let skel = test_skeleton();
        let mut stack = LayerStack::from_base(Clip::new_empty("c", 1.0, 30.0));
        let li = stack.add_layer("upper", LayerMode::Override);
        stack.layers[li].bone_mask = vec![1];
        let rest = skel.bones[0].rest_local;
        stack.set_bone_pose_at(&skel, 0.5, 0, rest, 1e-4);
        assert_eq!(stack.layers[li].bone_mask, vec![1], "keying a bone as it stands does not widen the layer");
        let moved = Transform { translation: rest.translation + Vec3::X, ..rest };
        stack.set_bone_pose_at(&skel, 0.5, 0, moved, 1e-4);
        assert_eq!(stack.layers[li].bone_mask, vec![1, 0]);
        assert!(stack.evaluate(&skel, 0.5)[0].translation.distance(moved.translation) < 1e-5);
    }

    fn test_skeleton() -> Skeleton {
        Skeleton {
            fbx_frames: false,
            bones: vec![
                Bone {
                    name: "root".into(),
                    parent: None,
                    rest_local: Transform::IDENTITY,
                    inverse_bind: Mat4::IDENTITY,
                },
                Bone {
                    name: "arm".into(),
                    parent: Some(0),
                    rest_local: Transform::new(Vec3::new(0.0, 1.0, 0.0), Quat::IDENTITY, Vec3::ONE),
                    inverse_bind: Mat4::IDENTITY,
                },
            ],
        }
    }

    #[test]
    fn layer_override_and_additive_compose() {
        let skel = test_skeleton();
        let mut base = Clip::new_empty("base", 1.0, 30.0);
        base.set_bone_key(
            1,
            0.0,
            Transform::new(Vec3::new(0.0, 1.0, 0.0), Quat::from_rotation_z(0.5), Vec3::ONE),
            1e-4,
        );

        let mut stack = LayerStack::from_base(base);
        let ovr_idx = stack.add_layer("ovr", LayerMode::Override);
        stack.layers[ovr_idx].weight = 0.5;
        stack.layers[ovr_idx].clip.set_bone_key(
            1,
            0.0,
            Transform::new(Vec3::new(0.0, 1.0, 0.0), Quat::from_rotation_z(1.5), Vec3::ONE),
            1e-4,
        );
        let pose_ovr = stack.evaluate(&skel, 0.0);
        assert!(pose_ovr[1].rotation.dot(Quat::from_rotation_z(1.0)).abs() > 0.9999);

        let add_idx = stack.add_layer("add", LayerMode::Additive);
        stack.layers[add_idx].clip.set_bone_key(
            1,
            0.0,
            Transform::new(Vec3::new(0.2, 0.0, 0.0), Quat::from_rotation_z(0.25), Vec3::ONE),
            1e-4,
        );
        let pose_add = stack.evaluate(&skel, 0.0);
        assert!((pose_add[1].translation.x - 0.2).abs() < 1e-4);
        assert!(pose_add[1].rotation.dot(Quat::from_rotation_z(1.25)).abs() > 0.9999);
    }

    #[test]
    fn layer_set_desired_pose_roundtrip() {
        let skel = test_skeleton();
        let mut base = Clip::new_empty("base", 1.0, 30.0);
        base.set_bone_key(
            1,
            0.5,
            Transform::new(Vec3::new(0.0, 1.0, 0.0), Quat::from_rotation_y(0.4), Vec3::ONE),
            1e-4,
        );
        let mut stack = LayerStack::from_base(base);
        stack.add_layer("fix", LayerMode::Additive);

        let desired = Transform::new(
            Vec3::new(0.1, 1.2, 0.0),
            Quat::from_rotation_y(0.9) * Quat::from_rotation_x(0.3),
            Vec3::new(1.0, 1.5, 1.0),
        );
        stack.set_bone_pose_at(&skel, 0.5, 1, desired, 1e-4);
        let evaluated = stack.evaluate(&skel, 0.5)[1];
        assert!((evaluated.translation - desired.translation).length() < 1e-4);
        assert!(evaluated.rotation.dot(desired.rotation).abs() > 0.9999);
        assert!((evaluated.scale - desired.scale).length() < 1e-4);
    }

    #[test]
    fn keying_below_other_layers_still_shows_the_desired_pose() {
        let skel = test_skeleton();
        let tf = |x: f32, rot: f32, s: f32| {
            Transform::new(Vec3::new(x, 1.0, 0.0), Quat::from_rotation_z(rot), Vec3::splat(s))
        };
        let build = |upper_weight: f32| {
            let mut base = Clip::new_empty("base", 1.0, 30.0);
            base.set_bone_key(1, 0.0, tf(0.0, 0.4, 1.0), 1e-4);
            let mut stack = LayerStack::from_base(base);
            let low = stack.add_layer("low", LayerMode::Additive);
            let over = stack.add_layer("over", LayerMode::Override);
            stack.layers[over].clip.set_bone_key(1, 0.0, tf(0.3, 1.0, 1.5), 1e-4);
            stack.layers[over].weight = upper_weight;
            let add = stack.add_layer("add", LayerMode::Additive);
            let delta = Transform::new(Vec3::X * 0.2, Quat::from_rotation_x(0.5), Vec3::splat(1.2));
            stack.layers[add].clip.set_bone_key(1, 0.0, delta, 1e-4);
            stack.layers[add].weight = 0.5;
            (stack, low)
        };
        let close = |a: Transform, b: Transform| {
            (a.translation - b.translation).length() < 1e-3
                && a.rotation.dot(b.rotation).abs() > 0.9999
                && (a.scale - b.scale).length() < 1e-3
        };

        let (mut stack, low) = build(0.5);
        for active in [None, Some(low)] {
            stack.active_layer = active;
            // Re-keying what is already shown must not move anything.
            let shown = stack.evaluate(&skel, 0.0)[1];
            stack.set_bone_pose_at(&skel, 0.0, 1, shown, 1e-4);
            assert!(close(stack.evaluate(&skel, 0.0)[1], shown), "re-key, active {active:?}");
            let desired = tf(0.4, 0.9, 1.3);
            stack.set_bone_pose_at(&skel, 0.0, 1, desired, 1e-4);
            assert!(close(stack.evaluate(&skel, 0.0)[1], desired), "edit, active {active:?}");
        }

        // Fully covered: the pose of the upper layers must not leak into the clip below.
        let (mut stack, _) = build(1.0);
        stack.active_layer = None;
        let shown = stack.evaluate(&skel, 0.0)[1];
        stack.set_bone_pose_at(&skel, 0.0, 1, shown, 1e-4);
        assert!(close(crate::clip::sample_pose(&skel, &stack.base, 0.0)[1], tf(0.0, 0.4, 1.0)));
    }

    #[test]
    fn fenced_additive_edits_stay_inside_their_section() {
        let skel = test_skeleton();
        let tf = |x: f32, rot: f32| {
            Transform::new(Vec3::new(x, 1.0, 0.0), Quat::from_rotation_z(rot), Vec3::ONE)
        };
        let mut base = Clip::new_empty("base", 4.0, 30.0);
        base.set_bone_key(1, 0.0, tf(0.0, 0.0), 1e-3);
        base.set_bone_key(1, 4.0, tf(1.0, 1.0), 1e-3);
        let mut stack = LayerStack::from_base(base);
        stack.add_layer("fix", LayerMode::Additive);
        let (start, end, frame) = (1.0, 2.0, 1.0 / 30.0);

        // Into an empty layer, again over the first edit, on both walls, then outside the range.
        for (time, lo, hi) in [
            (1.5, start, end),
            (1.3, start, end),
            (start, start - frame, end),
            (end, start, end + frame),
            (3.0, end, 5.0),
            (0.5, -1.0, start),
        ] {
            let before = stack.clone();
            let desired = tf(0.7 + time as f32, 2.0);
            stack.fence_additive_key(1, time, start, end, 1e-3);
            stack.set_bone_pose_at(&skel, time, 1, desired, 1e-3);
            let shown = stack.evaluate(&skel, time)[1];
            assert!((shown.translation - desired.translation).length() < 1e-3, "edit at {time}");
            for f in 0..=120 {
                let t = f as f64 / 30.0;
                if t > lo + 1e-3 && t < hi - 1e-3 {
                    continue;
                }
                let (a, b) = (before.evaluate(&skel, t)[1], stack.evaluate(&skel, t)[1]);
                assert!((a.translation - b.translation).length() < 1e-3, "edit at {time} moved {t}");
                assert!(a.rotation.dot(b.rotation).abs() > 0.9999, "edit at {time} turned {t}");
            }
        }

        // Other layers keep their keys as they are.
        stack.active_layer = None;
        stack.fence_additive_key(1, 1.5, start, end, 1e-3);
        assert_eq!(stack.base.tracks[0].translations.len(), 2);
    }

    #[test]
    fn layer_bake_matches_evaluated_poses() {
        let skel = test_skeleton();
        let mut base = Clip::new_empty("base", 1.0, 30.0);
        base.set_bone_key(
            1,
            0.0,
            Transform::new(Vec3::new(0.0, 1.0, 0.0), Quat::IDENTITY, Vec3::ONE),
            1e-4,
        );
        base.set_bone_key(
            1,
            1.0,
            Transform::new(Vec3::new(0.0, 1.0, 0.0), Quat::from_rotation_z(1.0), Vec3::ONE),
            1e-4,
        );
        let mut stack = LayerStack::from_base(base);
        stack.add_layer("add", LayerMode::Additive);
        stack.set_bone_pose_at(
            &skel,
            0.5,
            1,
            Transform::new(Vec3::new(0.0, 1.0, 0.0), Quat::from_rotation_z(1.2), Vec3::ONE),
            1e-4,
        );

        let before_mid = stack.evaluate(&skel, 0.5)[1];
        stack.bake_to_base(&skel);
        assert!(stack.layers.is_empty());
        assert!(stack.active_layer.is_none());
        let after_mid = stack.evaluate(&skel, 0.5)[1];
        assert!(before_mid.rotation.dot(after_mid.rotation).abs() > 0.999);
    }

    #[test]
    fn layer_range_and_weight_keys_shape_the_blend() {
        let skel = test_skeleton();
        let mut base = Clip::new_empty("base", 2.0, 30.0);
        base.set_bone_key(1, 0.0, Transform::new(Vec3::new(0.0, 1.0, 0.0), Quat::IDENTITY, Vec3::ONE), 1e-4);
        let mut stack = LayerStack::from_base(base);
        let idx = stack.add_layer("ovr", LayerMode::Override);
        stack.layers[idx].clip.set_bone_key(
            1,
            0.0,
            Transform::new(Vec3::new(0.0, 1.0, 0.0), Quat::from_rotation_z(1.0), Vec3::ONE),
            1e-4,
        );
        stack.layers[idx].active_range = Some((0.5, 1.5));
        // Outside the range the layer below shows through untouched.
        assert!(stack.evaluate(&skel, 0.2)[1].rotation.dot(Quat::IDENTITY).abs() > 0.9999);
        assert!(stack.evaluate(&skel, 1.8)[1].rotation.dot(Quat::IDENTITY).abs() > 0.9999);
        assert!(stack.evaluate(&skel, 1.0)[1].rotation.dot(Quat::from_rotation_z(1.0)).abs() > 0.9999);

        // Weight keys ramp the layer in: factor 0 at 0.5 s, 1 at 1.5 s, so half way at 1.0 s.
        stack.layers[idx].set_weight_key(1.5, 1.0);
        stack.layers[idx].set_weight_key(0.5, 0.0);
        assert_eq!(stack.layers[idx].weight_keys[0].0, 0.5);
        assert!((stack.layers[idx].weight_at(1.0) - 0.5).abs() < 1e-5);
        assert!(stack.evaluate(&skel, 1.0)[1].rotation.dot(Quat::from_rotation_z(0.5)).abs() > 0.9999);
        assert!(stack.layers[idx].weight_at(0.4).abs() < 1e-6);
    }

    #[test]
    fn layers_from_older_files_load_without_range_or_keys() {
        let json = r#"{"name":"old","mode":"Override","enabled":true,"weight":0.7,
            "clip":{"name":"c","duration":1.0,"fps":30.0,"tracks":[]}}"#;
        let layer: AnimLayer = serde_json::from_str(json).expect("older layer json loads");
        assert!(layer.active_range.is_none());
        assert!(layer.weight_keys.is_empty());
        assert!((layer.weight_at(0.3) - 0.7).abs() < 1e-6);
    }

    #[test]
    fn bake_keeps_the_loop_mark_and_held_keys() {
        let skel = test_skeleton();
        let mut base = Clip::new_empty("base", 1.0, 30.0);
        base.set_bone_key(1, 0.0, Transform::IDENTITY, 1e-4);
        base.set_bone_key(1, 0.5, Transform::new(Vec3::X, Quat::IDENTITY, Vec3::ONE), 1e-4);
        base.looping = true;
        base.interpolation = Interpolation::Step;
        let mut stack = LayerStack::from_base(base);
        stack.bake_to_base(&skel);
        assert!(stack.base.looping, "baking turned the loop mark off");
        let x = stack.evaluate(&skel, 0.49)[1].translation.x;
        assert!(x < 1e-4, "a held pose slides between keys after baking: {x}");
    }

    #[test]
    fn keying_a_half_weight_layer_still_shows_the_pose_that_was_set() {
        let skel = test_skeleton();
        for mode in [LayerMode::Override, LayerMode::Additive] {
            let mut stack = LayerStack::from_base(Clip::new_empty("base", 1.0, 30.0));
            let li = stack.add_layer("half", mode);
            stack.layers[li].weight = 0.5;
            let want = Transform::new(Vec3::new(0.2, 1.0, 0.0), Quat::from_rotation_z(0.8), Vec3::splat(1.2));
            stack.set_bone_pose_at(&skel, 0.0, 1, want, 1e-4);
            let got = stack.evaluate(&skel, 0.0)[1];
            let turn = got.rotation.angle_between(want.rotation).to_degrees();
            assert!(turn < 0.1, "{mode:?}: the bone springs back by {turn} deg");
            assert!(got.translation.distance(want.translation) < 1e-4, "{mode:?}: {got:?}");
            assert!(got.scale.distance(want.scale) < 1e-4, "{mode:?}: {got:?}");
        }
    }
}

/// Inverse of the actual elapsed time, including the shorter last interval.
/// A first sample has no predecessor. Bound sub-nanosecond rounding noise.
pub(crate) fn sample_rate(times: &[f64], i: usize) -> f64 {
    if i == 0 { 0. } else { (times[i] - times[i - 1]).max(1e-9).recip() }
}

#[test]
fn audit_grid_and_fractional_endpoints_are_strictly_increasing() {
    for (end, count) in [(1., 61), (1. + f64::EPSILON, 61), (1.003, 62), (1.005, 62), (60.5 / 60., 62), (61. / 60., 62)] {
        let st = LayerStack::from_base(Clip::new_empty("test", end, 60.));
        let times = st.sample_times();
        assert_eq!(times.len(), count);
        assert_eq!(times.last(), Some(&end));
        assert_eq!(times[60] as f32, 1.);
        assert!(times.windows(2).all(|pair| pair[1] as f32 > pair[0] as f32));
        assert!(sample_rate(&times, count - 1).is_finite());
        if end == 1.005 {
            assert!((sample_rate(&times, count - 1) - 200.).abs() < 1e-8);
        }
    }
}

#[test]
fn audit_time_rounded_grid_replaces_only_the_last_sample() {
    for fps in [30., 60.] {
        for end in [0.3666667, 0.4666667, 0.5666667, 0.766667, 1.0001, 1.000102] {
            let times = LayerStack::from_base(Clip::new_empty("rounded", end, fps)).sample_times();
            let rate = f64::from(fps);
            assert_eq!(times.len(), (end * rate).round() as usize + 1);
            assert_eq!(times.last(), Some(&end));
            for (i, pair) in times.windows(2).enumerate() {
                assert_eq!(pair[0], i as f64 / rate);
                assert!((pair[1] - pair[0] - 1. / rate).abs() <= 0.000102 + f64::EPSILON);
                assert!((sample_rate(&times, i + 1) - rate).abs() < 0.4);
            }
        }
        for end in [1.00011, 1.003, 1.005] {
            let times = LayerStack::from_base(Clip::new_empty("tail", end, fps)).sample_times();
            assert_eq!(&times[times.len() - 2..], &[1., end]);
        }
    }
}
