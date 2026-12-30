use glam::{Mat4, Quat, Vec3};

use crate::clip::{
    sample_pose, sample_quat_looped, sample_vec3_looped, slerp_shortest, Clip, Interpolation, Track,
};
use crate::constraints::TimeEdit;
use crate::ik::is_strict_descendant;
use crate::layer::{weight_curve_at, AnimLayer, LayerMode, LayerStack};
use crate::pose_tools::find_pelvis_or_root_bone;
use crate::skeleton::Skeleton;
use crate::motion_ops::PropTrack;

#[derive(Debug, Clone, Copy)]
pub struct RetimeSegment {
    pub start: f64,
    pub end: f64,
    pub speed: f64,
}

#[derive(Debug, Clone)]
pub struct LoopReport {
    pub max_pos_diff_m: f32,
    pub max_rot_diff_deg: f32,
    pub worst_bone: Option<String>,
}

/// Aligns consecutive quaternion signs (`dot >= 0`) across every track in `clip`.
pub fn fix_rotation_flips(clip: &mut Clip) -> usize {
    clip.tracks.iter_mut().map(fix_track_flips).sum()
}

pub(crate) fn fix_track_flips(track: &mut Track) -> usize {
    let mut fixed = 0;
    for i in 1..track.rotations.len() {
        let prev = track.rotations[i - 1].1.normalize();
        let mut cur = track.rotations[i].1.normalize();
        if prev.dot(cur) < 0.0 {
            cur = -cur;
            fixed += 1;
        }
        track.rotations[i].1 = cur;
    }
    fixed
}

/// Smooths a bone's keys inside `[t_start, t_end]` without touching keys outside.
/// Rotations are smoothed in local rotation-vector (tangent) space, never by averaging 4D floats.
pub fn smooth_bone_range(
    clip: &mut Clip,
    bone_index: usize,
    t_start: f64,
    t_end: f64,
    radius_frames: usize,
    strength: f32,
) -> bool {
    let Some(track) = clip.tracks.iter_mut().find(|tr| tr.bone_index == bone_index) else {
        return false;
    };
    let (ts, te) = if t_start <= t_end {
        (t_start, t_end)
    } else {
        (t_end, t_start)
    };
    let s = strength.clamp(0.0, 1.0);
    if radius_frames == 0 || s <= 0.0 {
        return false;
    }
    let inside = |t: f64| t >= ts && t <= te;

    if track.translations.len() >= 3 {
        let orig = track.translations.clone();
        let closed = same_place(orig[0].1, orig[orig.len() - 1].1);
        for (i, (t, val)) in track.translations.iter_mut().enumerate() {
            let Some(near) = smoothing_window(i, orig.len(), radius_frames, closed, |k| inside(orig[k].0)) else { continue };
            if !inside(*t) {
                continue;
            }
            let (sum, w_sum) = near.fold((Vec3::ZERO, 0.0), |(sum, n), (j, w)| (sum + orig[j].1 * w, n + w));
            *val = val.lerp(sum / w_sum, s);
        }
    }

    // Rotations in tangent space around each key's reference quaternion
    if track.rotations.len() >= 3 {
        let orig = track.rotations.clone();
        let closed = same_turn(orig[0].1, orig[orig.len() - 1].1);
        for (i, (t, val)) in track.rotations.iter_mut().enumerate() {
            let Some(near) = smoothing_window(i, orig.len(), radius_frames, closed, |k| inside(orig[k].0)) else { continue };
            if !inside(*t) {
                continue;
            }
            let q_ref = orig[i].1.normalize();
            let (sum, w_sum) = near.fold((Vec3::ZERO, 0.0), |(sum, n), (j, w)| {
                let mut dq = (q_ref.inverse() * orig[j].1.normalize()).normalize();
                if dq.w < 0.0 {
                    dq = -dq;
                }
                (sum + dq.to_scaled_axis() * w, n + w)
            });
            *val = (q_ref * Quat::from_scaled_axis(sum / w_sum * s)).normalize();
        }
    }

    true
}

fn same_place(a: Vec3, b: Vec3) -> bool {
    a.distance(b) < 1e-5
}

fn same_turn(a: Quat, b: Quat) -> bool {
    a.normalize().angle_between(b.normalize()) < 1e-3
}

/// The keys around key `i` with their weights. Where the last key repeats the first, the neighbours come from across
/// the seam so that both ends move alike; when only one end is in the range, that end stays (`None`).
fn smoothing_window(
    i: usize,
    n: usize,
    radius: usize,
    closed: bool,
    inside: impl Fn(usize) -> bool,
) -> Option<impl Iterator<Item = (usize, f32)>> {
    if closed && (i == 0 || i == n - 1) && !(inside(0) && inside(n - 1)) {
        return None;
    }
    let (i, n, r) = (i as isize, n as isize, radius as isize);
    Some((-r..=r).filter_map(move |d| {
        let j = if closed { (i + d).rem_euclid(n - 1) } else { i + d };
        let x = d as f32 / (radius as f32 + 0.5);
        (0..n).contains(&j).then(|| (j as usize, (-x * x * 2.0).exp()))
    }))
}

/// Moves every key through `map`, after adding a key at each of `borders`, where the speed changes.
struct MoveKeys<'a, F> {
    borders: &'a [f64],
    map: F,
}

impl<F: Fn(f64) -> f64> TimeEdit for MoveKeys<'_, F> {
    fn edit<T: Copy + PartialEq>(&self, keys: &mut Vec<(f64, T)>, sample: impl Fn(&[(f64, T)], f64) -> Option<T>) {
        add_keys_at(keys, self.borders, sample, |a, b| a == b);
        keys.iter_mut().for_each(|k| k.0 = (self.map)(k.0));
    }
}

/// `splice_channel` without a blend. A channel that never changes only moves its keys.
struct SpliceKeys<F> {
    from: f64,
    to: f64,
    at: f64,
    dur: f64,
    later: F,
}

impl<F: Fn(f64) -> f64> TimeEdit for SpliceKeys<F> {
    fn edit<T: Copy + PartialEq>(&self, keys: &mut Vec<(f64, T)>, sample: impl Fn(&[(f64, T)], f64) -> Option<T>) {
        if keys.windows(2).all(|w| w[0].1 == w[1].1) {
            keys.iter_mut().for_each(|k| k.0 = (self.later)(k.0));
        } else {
            *keys = splice_channel(keys, sample, self.from, self.to, self.at, 0.0, self.dur);
        }
    }
}

/// Stops every channel at `at` for `hold` seconds: what comes later moves back, and a moving value stands still between.
pub(crate) struct HoldKeys {
    pub at: f64,
    pub hold: f64,
}

impl TimeEdit for HoldKeys {
    fn edit<T: Copy + PartialEq>(&self, keys: &mut Vec<(f64, T)>, sample: impl Fn(&[(f64, T)], f64) -> Option<T>) {
        add_keys_at(keys, &[self.at], sample, |a, b| a == b);
        let i = keys.partition_point(|k| k.0 <= self.at + 1e-4);
        keys[i..].iter_mut().for_each(|k| k.0 += self.hold);
        if let (Some(last), Some(next)) = (i.checked_sub(1).map(|i| keys[i]), keys.get(i)) {
            if last.1 != next.1 && last.0 >= self.at - 1e-4 {
                keys.insert(i, (last.0 + self.hold, last.1));
            }
        }
    }
}

/// `insert_clip_range` for a clip with its layers, constraints and markers.
pub fn insert_stack_range(stack: &mut LayerStack, start: f64, end: f64, at: f64, blend: f64) -> f64 {
    let dur = stack.duration();
    let (s, e) = (start.min(end).clamp(0.0, dur), start.max(end).clamp(0.0, dur));
    let (len, at) = (e - s, at.clamp(0.0, dur));
    if len < 1e-3 {
        return dur;
    }
    for clip in every_clip(stack) {
        clip.duration = dur;
        insert_clip_range(clip, s, e, at, blend);
    }
    let later = |t: f64| if t > at + 1e-4 { t + len } else { t };
    for l in &mut stack.layers {
        if l.active_range.is_some_and(|(a, b)| a < e && b > s) {
            range_to_weight_keys(l);
        }
        l.active_range = l.active_range.map(|(a, b)| (later(a), later(b)));
        l.weight_keys = splice_channel(&l.weight_keys, |k, t| Some(weight_curve_at(k, t)), s, e, at, 0.0, dur);
    }
    for keys in stack.morph_tracks.values_mut() {
        *keys = splice_channel(keys, |k, t| Some(weight_curve_at(k, t)), s, e, at, 0.0, dur);
    }
    let splice = SpliceKeys { from: s, to: e, at, dur, later };
    stack.constraints.iter_mut().for_each(|c| c.edit_times(&splice));
    for m in &mut stack.markers {
        m.time = later(m.time);
        m.end_time = m.end_time.map(later);
    }
    stack.duration()
}

/// A layer that is on for one stretch, written as weight keys instead, which can be on for several.
fn range_to_weight_keys(l: &mut AnimLayer) {
    let Some((a, b)) = l.active_range.take().map(|(a, b)| (a.min(b), a.max(b))) else { return };
    let w = |t: f64| if l.weight_keys.is_empty() { 1.0 } else { weight_curve_at(&l.weight_keys, t) };
    let mut keys = vec![(a - 1e-3, 0.0), (a, w(a))];
    keys.extend(l.weight_keys.iter().copied().filter(|k| k.0 > a + 1e-4 && k.0 < b - 1e-4));
    keys.extend([(b, w(b)), (b + 1e-3, 0.0)]);
    keys.retain(|k| k.0 >= 0.0);
    l.weight_keys = keys;
}

fn every_clip(stack: &mut LayerStack) -> impl Iterator<Item = &mut Clip> {
    std::iter::once(&mut stack.base).chain(stack.layers.iter_mut().map(|l| &mut l.clip))
}

/// Copies `[start, end]` of the clip and inserts it at `at`, pushing later keys back by its length.
/// Original keys within `blend` of `at` are dropped so the cut-in eases over that gap.
/// Returns the new duration.
pub fn insert_clip_range(clip: &mut Clip, start: f64, end: f64, at: f64, blend: f64) -> f64 {
    let dur = clip.duration;
    let s = start.min(end).clamp(0.0, dur);
    let e = start.max(end).clamp(0.0, dur);
    let len = e - s;
    if len < 1e-3 {
        return dur;
    }
    let at = at.clamp(0.0, dur);
    let blend = blend.max(0.0);
    let mode = clip.interpolation;
    let span = clip.loop_span();
    let v3 = |k: &[(f64, Vec3)], t: f64| sample_vec3_looped(k, t, mode, span);
    let q = |k: &[(f64, Quat)], t: f64| sample_quat_looped(k, t, mode, span);
    for track in &mut clip.tracks {
        track.translations = splice_channel(&track.translations, v3, s, e, at, blend, dur);
        track.rotations = splice_channel(&track.rotations, q, s, e, at, blend, dur);
        track.scales = splice_channel(&track.scales, v3, s, e, at, blend, dur);
        track.remap_key_kinds(
            |t| {
                if t < at - blend - 1e-4 {
                    Some(t)
                } else if t > at + blend + 1e-4 {
                    Some(t + len)
                } else {
                    None
                }
            },
            1e-4,
        );
    }
    clip.duration = dur + len;
    clip.duration
}

fn splice_channel<T: Copy>(
    keys: &[(f64, T)],
    sample: impl Fn(&[(f64, T)], f64) -> Option<T>,
    s: f64,
    e: f64,
    at: f64,
    blend: f64,
    dur: f64,
) -> Vec<(f64, T)> {
    if keys.is_empty() {
        return Vec::new();
    }
    let len = e - s;
    let mut out: Vec<(f64, T)> = keys.iter().copied().filter(|&(t, _)| t < at - blend - 1e-4).collect();
    if at - blend > 1e-4 {
        if let Some(v) = sample(keys, at - blend) {
            out.push((at - blend, v));
        }
    }
    let mut seg: Vec<(f64, T)> = sample(keys, s).map(|v| (0.0, v)).into_iter().collect();
    seg.extend(keys.iter().copied().filter(|&(t, _)| t > s + 1e-4 && t < e - 1e-4).map(|(t, v)| (t - s, v)));
    seg.extend(sample(keys, e).map(|v| (len, v)));
    // Keep the segment's own ends; the blend gaps sit outside it.
    let shift_after = len;
    out.extend(seg.into_iter().map(|(t, v)| (at + t, v)));
    if let Some(v) = sample(keys, at + blend).filter(|_| at + blend <= dur) {
        let t = at + blend + shift_after;
        // Without a blend the clip goes on from a second key at the same time: a cut, not a slope to the next key.
        if at + blend < dur - 1e-4 || out.last().is_none_or(|&(lt, _)| t > lt + 1e-4) {
            out.push((t, v));
        }
    }
    out.extend(
        keys.iter()
            .copied()
            .filter(|&(t, _)| t > at + blend + 1e-4)
            .map(|(t, v)| (t + shift_after, v)),
    );
    out
}

pub fn trim_clip(clip: &mut Clip, t_start: f64, t_end: f64) {
    // S and E typed the wrong way round would otherwise cut the clip down to 0.05 s.
    let (t_start, t_end) = (t_start.min(t_end), t_start.max(t_end));
    let ts = t_start.clamp(0.0, clip.duration);
    let te = t_end.clamp(ts + 0.05, clip.duration.max(ts + 0.05));
    let new_dur = (te - ts).max(0.05);

    let mode = clip.interpolation;
    let fps = clip.fps;
    // Values at the cuts come from the curve as it played; the shorter clip is no longer a cycle.
    let span = clip.loop_span();
    clip.looping = false;
    for track in &mut clip.tracks {
        track.translations = trim_vec3_channel(&track.translations, ts, te, mode, fps, span);
        track.rotations = trim_quat_channel(&track.rotations, ts, te, mode, fps, span);
        track.scales = trim_vec3_channel(&track.scales, ts, te, mode, fps, span);
        track.remap_key_kinds(|t| (t > ts - 1e-4 && t < te + 1e-4).then(|| (t - ts).max(0.0)), 1e-4);
    }
    clip.tracks.retain(|tr| !Track::is_empty(tr));
    clip.duration = new_dur;
}

fn trim_vec3_channel(
    keys: &[(f64, Vec3)],
    ts: f64,
    te: f64,
    mode: Interpolation,
    fps: f32,
    span: Option<f64>,
) -> Vec<(f64, Vec3)> {
    trim_channel(keys, ts, te, mode, fps, |k, t| sample_vec3_looped(k, t, mode, span))
}

fn trim_quat_channel(
    keys: &[(f64, Quat)],
    ts: f64,
    te: f64,
    mode: Interpolation,
    fps: f32,
    span: Option<f64>,
) -> Vec<(f64, Quat)> {
    trim_channel(keys, ts, te, mode, fps, |k, t| sample_quat_looped(k, t, mode, span))
}

/// Keeps the keys inside `[ts, te]`, shifted to start at 0, plus a key at each cut with the value
/// that played there. A `Smooth` curve eases to a stop at its first and last key, so when a cut
/// falls inside the motion it also gets a key one frame further in, taken from the original
/// curve: playback then leaves (and reaches) the cut at the speed it had, instead of easing,
/// and stays close to the original shape.
fn trim_channel<T: Copy>(
    keys: &[(f64, T)],
    ts: f64,
    te: f64,
    mode: Interpolation,
    fps: f32,
    sample: impl Fn(&[(f64, T)], f64) -> Option<T>,
) -> Vec<(f64, T)> {
    let (Some(first), Some(last)) = (keys.first(), keys.last()) else {
        return Vec::new();
    };
    let inner: Vec<(f64, T)> = keys
        .iter()
        .filter(|&&(t, _)| t > ts + 1e-4 && t < te - 1e-4)
        .map(|&(t, v)| (t - ts, v))
        .collect();
    let span = te - ts;
    let frame = 1.0 / fps.max(1.0) as f64;
    let cut_inside = |t: f64| mode == Interpolation::Smooth && t > first.0 + 1e-4 && t < last.0 - 1e-4;

    let mut out = Vec::with_capacity(inner.len() + 4);
    if let Some(v0) = sample(keys, ts) {
        out.push((0.0, v0));
    }
    let first_inner = inner.first().map_or(span, |k| k.0);
    let lead = cut_inside(ts) && first_inner > 1.5 * frame && frame < span - 1e-4;
    if lead {
        if let Some(v) = sample(keys, ts + frame) {
            out.push((frame, v));
        }
    }
    out.extend(inner.iter().copied());
    let last_inner = inner.last().map_or(0.0, |k| k.0).max(if lead { frame } else { 0.0 });
    if cut_inside(te) && span - last_inner > 1.5 * frame && span - frame > 1e-4 {
        if let Some(v) = sample(keys, te - frame) {
            out.push((span - frame, v));
        }
    }
    if let Some(v1) = sample(keys, te) {
        out.push((span, v1));
    }
    out
}

/// A prop and its internal joints share the character clip's time mapping.
pub enum ClipTimeEdit<'a> {
    Trim(f64, f64),
    Retime(&'a [RetimeSegment]),
}

impl ClipTimeEdit<'_> {
    pub fn apply<'a>(self, stack: &mut LayerStack, clip: usize, tracks: impl Iterator<Item = &'a mut PropTrack>) {
        let tracks = tracks.filter(|t| t.clip == clip);
        match self {
            Self::Trim(start, end) => trim_with_props(stack, start, end, tracks),
            Self::Retime(segments) => retime_with_props(stack, segments, tracks),
        }
    }
}

/// `trim_clip` for a clip with its layers, constraints and markers, which would otherwise stay at their old times
/// while the motion below them moved.
pub fn trim_stack(stack: &mut LayerStack, t_start: f64, t_end: f64) {
    trim_with_props(stack, t_start, t_end, std::iter::empty());
}

fn trim_with_props<'a>(stack: &mut LayerStack, t_start: f64, t_end: f64, tracks: impl Iterator<Item = &'a mut PropTrack>) {
    let dur = stack.duration();
    let ts = t_start.min(t_end).clamp(0.0, dur);
    let te = t_start.max(t_end).clamp(ts + 0.05, dur.max(ts + 0.05));
    for clip in every_clip(stack) {
        clip.duration = clip.duration.max(dur);
        trim_clip(clip, ts, te);
    }
    for track in tracks {
        let keys = &mut track.keys;
        // Sample before discarding the outside keys so both cut poses stay intact.
        let Some(start) = PropTrack::sample_keys(keys, ts) else { continue };
        let end = PropTrack::sample_keys(keys, te).unwrap();
        keys.retain(|k| k.0 > ts + 1e-4 && k.0 < te - 1e-4);
        keys.iter_mut().for_each(|k| k.0 -= ts);
        keys.insert(0, (0.0, start));
        keys.push((te - ts, end));
    }
    for l in &mut stack.layers {
        l.active_range = l.active_range.map(|(a, b)| (a - ts, b - ts));
        trim_weights(&mut l.weight_keys, ts, te);
    }
    stack.morph_tracks.values_mut().for_each(|keys| trim_weights(keys, ts, te));
    // Like a layer's range, the keys of a constraint may lie outside the clip.
    let shift = MoveKeys { borders: &[], map: |t| t - ts };
    stack.constraints.iter_mut().for_each(|c| c.edit_times(&shift));
    // A range marker stays as long as part of it does.
    stack.markers.retain(|m| m.time < te + 1e-4 && (m.time > ts - 1e-4 || m.end_time.is_some_and(|e| e > ts + 1e-4)));
    for m in &mut stack.markers {
        m.time = (m.time - ts).max(0.0);
        m.end_time = m.end_time.map(|e| e.min(te) - ts).filter(|&e| e > m.time + 1e-4);
    }
}

fn trim_weights(keys: &mut Vec<(f64, f32)>, ts: f64, te: f64) {
    if keys.is_empty() {
        return;
    }
    let ends = [(0.0, weight_curve_at(keys, ts)), (te - ts, weight_curve_at(keys, te))];
    keys.retain(|k| k.0 > ts + 1e-4 && k.0 < te - 1e-4);
    keys.iter_mut().for_each(|k| k.0 -= ts);
    keys.insert(0, ends[0]);
    keys.push(ends[1]);
}

/// Changes the speed of parts of a clip, with its layers, constraints and markers.
pub fn retime_stack(stack: &mut LayerStack, segments: &[RetimeSegment]) {
    retime_with_props(stack, segments, std::iter::empty());
}

fn retime_with_props<'a>(stack: &mut LayerStack, segments: &[RetimeSegment], tracks: impl Iterator<Item = &'a mut PropTrack>) {
    let dur = stack.duration();
    let Some((map_t, new_dur, borders)) = retime_map(dur, segments) else {
        return;
    };
    for clip in every_clip(stack) {
        clip.duration = dur;
        retime_clip_segments(clip, segments);
    }
    // A range cut by a trim can reach outside the clip.
    let map_out = |t: f64| if t < 0.0 { t } else { map_t(t) + (t - dur).max(0.0) };
    for l in &mut stack.layers {
        l.active_range = l.active_range.map(|(a, b)| (map_out(a), map_out(b)));
        add_keys_at(&mut l.weight_keys, &borders, |k, t| Some(weight_curve_at(k, t)), |a, b| a == b);
        l.weight_keys.iter_mut().for_each(|k| k.0 = map_out(k.0));
    }
    for keys in stack.morph_tracks.values_mut() {
        add_keys_at(keys, &borders, |k, t| Some(weight_curve_at(k, t)), |a, b| a == b);
        keys.iter_mut().for_each(|k| k.0 = map_out(k.0));
    }
    for track in tracks {
        add_keys_at(&mut track.keys, &borders, PropTrack::sample_keys, |a, b| a == b);
        track.keys.iter_mut().for_each(|k| k.0 = map_out(k.0));
    }
    let retime = MoveKeys { borders: &borders, map: map_out };
    stack.constraints.iter_mut().for_each(|c| c.edit_times(&retime));
    for m in &mut stack.markers {
        m.time = map_t(m.time).min(new_dur);
        m.end_time = m.end_time.map(|e| map_t(e).min(new_dur));
    }
}

/// Where each time of a clip goes when `segments` change speed, the new duration, and the times inside the clip where
/// the speed changes.
fn retime_map(duration: f64, segments: &[RetimeSegment]) -> Option<(impl Fn(f64) -> f64, f64, Vec<f64>)> {
    if duration <= 0.0 {
        return None;
    }
    let mut segs: Vec<RetimeSegment> = segments
        .iter()
        .map(|s| RetimeSegment { start: s.start.min(s.end), end: s.start.max(s.end), speed: s.speed })
        .filter(|s| s.end > s.start && s.speed > 0.01)
        .collect();
    segs.sort_by(|a, b| a.start.total_cmp(&b.start));
    if segs.is_empty() {
        return None;
    }

    // Build piecewise time mapping: (orig_start, orig_end, new_start, speed)
    let mut pieces: Vec<(f64, f64, f64, f64)> = Vec::new();
    let mut orig_cursor = 0.0_f64;
    let mut new_cursor = 0.0_f64;

    for seg in segs {
        let s = seg.start.clamp(orig_cursor, duration);
        let e = seg.end.clamp(s, duration);
        if s > orig_cursor {
            let len = s - orig_cursor;
            pieces.push((orig_cursor, s, new_cursor, 1.0));
            new_cursor += len;
        }
        if e > s {
            let len = (e - s) / seg.speed;
            pieces.push((s, e, new_cursor, seg.speed));
            new_cursor += len;
        }
        orig_cursor = e;
    }
    if orig_cursor < duration {
        let len = duration - orig_cursor;
        pieces.push((orig_cursor, duration, new_cursor, 1.0));
        new_cursor += len;
    }

    let borders = pieces.iter().skip(1).map(|p| p.0).collect();
    let map_t = move |t: f64| -> f64 {
        for &(os, oe, ns, spd) in &pieces {
            if t <= oe || (oe - duration).abs() < 1e-6 {
                let clamped = t.clamp(os, oe);
                return ns + (clamped - os) / spd;
            }
        }
        new_cursor
    };
    Some((map_t, new_cursor.max(0.05), borders))
}

/// Keys a moving channel at `times`, with the value that plays there. Where the speed changes between two keys, moving
/// only those two would spread the change over everything between them.
fn add_keys_at<T: Copy>(
    keys: &mut Vec<(f64, T)>,
    times: &[f64],
    sample: impl Fn(&[(f64, T)], f64) -> Option<T>,
    same: impl Fn(T, T) -> bool,
) {
    let before = keys.clone();
    for &t in times {
        let i = keys.partition_point(|k| k.0 < t);
        let (Some(a), Some(b)) = (i.checked_sub(1).map(|i| keys[i]), keys.get(i).copied()) else { continue };
        if t - a.0 > 1e-4 && b.0 - t > 1e-4 && !same(a.1, b.1) {
            keys.splice(i..i, sample(&before, t).map(|v| (t, v)));
        }
    }
}

pub fn retime_clip_segments(clip: &mut Clip, segments: &[RetimeSegment]) {
    let Some((map_t, new_dur, borders)) = retime_map(clip.duration, segments) else {
        return;
    };
    let (mode, span) = (clip.interpolation, clip.loop_span());
    // How many times longer the stretch from `a` to `b` becomes. Past an end of the clip nothing plays.
    let longer = |a: f64, b: f64| if map_t(b) > map_t(a) { (map_t(b) - map_t(a)) / (b - a) } else { 1.0 };
    for track in &mut clip.tracks {
        add_keys_at(&mut track.translations, &borders, |k, t| sample_vec3_looped(k, t, mode, span), same_place);
        add_keys_at(&mut track.rotations, &borders, |k, t| sample_quat_looped(k, t, mode, span), same_turn);
        add_keys_at(&mut track.scales, &borders, |k, t| sample_vec3_looped(k, t, mode, span), same_place);
        for (t, _) in &mut track.translations {
            *t = map_t(*t);
        }
        for (t, _) in &mut track.rotations {
            *t = map_t(*t);
        }
        for (t, _) in &mut track.scales {
            *t = map_t(*t);
        }
        for (t, _) in &mut track.key_kinds {
            *t = map_t(*t);
        }
        for (t, ts) in &mut track.key_tangents {
            *ts = ts.stretched(longer(*t - 1e-4, *t), longer(*t, *t + 1e-4));
            *t = map_t(*t);
        }
    }
    clip.duration = new_dur;
}

/// How far the first and the last pose of what plays (every layer together) are apart.
pub fn check_loop_continuity(skeleton: &Skeleton, stack: &LayerStack) -> LoopReport {
    loop_report(skeleton, stack, Vec3::ZERO)
}

pub(crate) fn travel_loop(skeleton: &Skeleton, stack: &LayerStack) -> LoopReport {
    loop_report(skeleton, stack, body_travel(skeleton, stack))
}

fn loop_report(skeleton: &Skeleton, stack: &LayerStack, travel: Vec3) -> LoopReport {
    let p0 = stack.evaluate(skeleton, 0.0);
    let p1 = stack.evaluate(skeleton, stack.duration());
    let world = skeleton.compute_world_matrices(&p0);
    let unit = crate::anatomy::physical_metres_per_unit(skeleton);
    // Only the pelvis or an ancestor can carry root motion. Compare in world axes
    // so a rotated or scaled armature cannot turn vertical error into travel.
    let displacement = |i: usize| {
        let d = p1[i].translation - p0[i].translation;
        skeleton.bones[i].parent.map_or(d, |p| world[p].transform_vector3(d))
    };
    let mut carrier = None;
    let mut best = 0.;
    if travel.length_squared() > 1e-12 {
        let mut current = find_pelvis_or_root_bone(skeleton);
        while let Some(i) = current {
            let along = displacement(i).dot(travel);
            if along > best {
                carrier = Some(i);
                best = along;
            }
            current = skeleton.bones[i].parent;
        }
    }
    let mut out = LoopReport { max_pos_diff_m: 0.0, max_rot_diff_deg: 0.0, worst_bone: None };
    let mut worst = 0.0;
    for (i, bone) in skeleton.bones.iter().enumerate() {
        let drift = if carrier == Some(i) { travel } else { Vec3::ZERO };
        let pd = (displacement(i) - drift).length() * unit;
        let dot = p0[i].rotation.normalize().dot(p1[i].rotation.normalize()).abs().clamp(0.0, 1.0);
        let rd = (2.0 * dot.acos()).to_degrees();
        out.max_pos_diff_m = out.max_pos_diff_m.max(pd);
        out.max_rot_diff_deg = out.max_rot_diff_deg.max(rd);
        // 1 cm shows about as much as 2 degrees.
        let gap = (pd / 0.01).max(rd / 2.0);
        if gap > worst {
            worst = gap;
            out.worst_bone = Some(bone.name.clone());
        }
    }
    out
}

/// How far (m, along the ground) the hips end from where they start.
pub fn body_travel(skeleton: &Skeleton, stack: &LayerStack) -> Vec3 {
    let Some(hip) = find_pelvis_or_root_bone(skeleton) else { return Vec3::ZERO };
    let at = |t: f64| skeleton.compute_world_matrices(&stack.evaluate(skeleton, t))[hip].w_axis.truncate();
    (at(stack.duration()) - at(0.0)) * Vec3::new(1.0, 0.0, 1.0)
}

/// Closes the end of the clip and of every layer onto its start over `blend_time` seconds, easing in so that the speed
/// is kept. Channels that close already are left alone. Returns how many bones changed.
pub fn make_seamless_loop(stack: &mut LayerStack, blend_time: f64) -> usize {
    let dur = stack.duration();
    if dur <= 0.05 {
        return 0;
    }
    let fps = stack.fps().max(1.0) as f64;
    let steps = ((blend_time.min(dur * 0.5) * fps).round() as usize).max(1);
    let frames: Vec<(f64, f32)> = (0..=steps)
        .map(|i| {
            let s = i as f32 / steps as f32;
            ((dur - (steps - i) as f64 / fps).max(0.0), s * s * (3.0 - 2.0 * s))
        })
        .collect();
    let mut changed = std::collections::HashSet::new();
    for clip in every_clip(stack) {
        clip.duration = dur;
        let (mode, span) = (clip.interpolation, clip.loop_span());
        let vec = |k: &[(f64, Vec3)], t: f64| sample_vec3_looped(k, t, mode, span);
        let quat = |k: &[(f64, Quat)], t: f64| sample_quat_looped(k, t, mode, span);
        let moved = |v: Vec3, first: Vec3, last: Vec3, u: f32| v + (first - last) * u;
        let turned = |q: Quat, first: Quat, last: Quat, u: f32| {
            (q * slerp_shortest(Quat::IDENTITY, (last.inverse() * first).normalize(), u)).normalize()
        };
        for track in &mut clip.tracks {
            let closed = [
                close_channel(&mut track.translations, &frames, vec, same_place, moved),
                close_channel(&mut track.rotations, &frames, quat, same_turn, turned),
                close_channel(&mut track.scales, &frames, vec, same_place, moved),
            ];
            if closed.contains(&true) {
                changed.insert(track.bone_index);
                track.key_kinds.retain(|k| k.0 < frames[0].0 - 1e-4);
                track.key_tangents.retain(|k| k.0 < frames[0].0 - 1e-4);
            }
        }
        fix_rotation_flips(clip);
        // The end now leads back into the start: mark it a cycle so Smooth keeps speed at the seam.
        clip.looping = true;
    }
    changed.len()
}

/// Leads a channel back to its first value over `frames` (time and how far it has come). False when it closes already.
fn close_channel<T: Copy>(
    keys: &mut Vec<(f64, T)>,
    frames: &[(f64, f32)],
    sample: impl Fn(&[(f64, T)], f64) -> Option<T>,
    same: impl Fn(T, T) -> bool,
    toward: impl Fn(T, T, T, f32) -> T,
) -> bool {
    let (Some(first), Some(last)) = (sample(keys, 0.0), sample(keys, frames[frames.len() - 1].0)) else {
        return false;
    };
    if same(first, last) {
        return false;
    }
    let eased: Vec<(f64, T)> =
        frames.iter().filter_map(|&(t, u)| Some((t, toward(sample(keys, t)?, first, last, u)))).collect();
    keys.retain(|k| k.0 < frames[0].0 - 1e-4);
    keys.extend(eased);
    true
}

/// The clip that carries the body: the base, whatever layer is being edited. Fails when a layer on top puts the body
/// somewhere of its own, where a change to the base would not show.
pub fn travel_clip<'a>(skeleton: &Skeleton, stack: &'a mut LayerStack) -> Result<&'a mut Clip, String> {
    let hip = find_pelvis_or_root_bone(skeleton).ok_or("골반 본을 찾지 못했습니다.")?;
    let above = |b: usize| is_strict_descendant(skeleton, hip, b);
    let carries = |b: usize| b == hip || above(b) || skeleton.bones.get(b).and_then(|b| b.parent).is_some_and(above);
    let covers = |l: &&AnimLayer| {
        l.enabled
            && l.mode == LayerMode::Override
            && l.clip.tracks.iter().any(|t| !t.translations.is_empty() && carries(t.bone_index))
    };
    if let Some(l) = stack.layers.iter().find(covers) {
        return Err(format!("'{}' 레이어가 몸 위치를 덮어쓰고 있어 바꿔도 보이지 않습니다. 레이어를 합친 뒤 다시 하세요.", l.name));
    }
    Ok(&mut stack.base)
}

/// Locks horizontal world-space locomotion (X/Z, and optionally Y) of the hips/root bone to frame 0,
/// preserving vertical bounce and working accurately regardless of FBX/glTF root axis rotation.
/// `keep_sway` takes away only the steady travel and leaves the hips moving side to side.
pub fn make_in_place(skeleton: &Skeleton, clip: &mut Clip, lock_y: bool, keep_sway: bool) -> Option<usize> {
    if clip.duration <= 0.0 || skeleton.bones.is_empty() {
        return None;
    }
    let dur = clip.duration;
    let fps = clip.fps.max(1.0) as f64;
    let steps = ((dur * fps).round() as usize).max(1);

    let hip_idx = find_pelvis_or_root_bone(skeleton)?;

    let p0 = sample_pose(skeleton, clip, 0.0);
    let w0 = skeleton.compute_world_matrices(&p0);
    let anchor_w = w0.get(hip_idx)?.transform_point3(Vec3::ZERO);
    // Read before anything is locked: where the hips were on the way, less the steady travel.
    let hip_at = |t: f64| skeleton.compute_world_matrices(&sample_pose(skeleton, clip, t))[hip_idx].w_axis.truncate();
    let travel = hip_at(dur) - anchor_w;
    let swayed: Vec<Vec3> = if keep_sway {
        (0..=steps).map(|i| (i as f64 / fps).min(dur)).map(|t| hip_at(t) - travel * (t / dur) as f32).collect()
    } else {
        Vec::new()
    };

    // Collect ancestors of hip_idx that have translation animation
    let mut ancestors = Vec::new();
    let mut cur_p = skeleton.bones[hip_idx].parent;
    while let Some(pi) = cur_p {
        ancestors.push(pi);
        cur_p = skeleton.bones[pi].parent;
    }
    ancestors.reverse();

    let mut new_hip_keys: Vec<(f64, Vec3)> = Vec::with_capacity(steps + 1);
    let mut ancestor_anchors: Vec<(usize, Vec3)> = Vec::new();
    for &ai in &ancestors {
        if clip
            .tracks
            .iter()
            .any(|tr| tr.bone_index == ai && !tr.translations.is_empty())
        {
            ancestor_anchors.push((ai, p0[ai].translation));
        }
    }

    // Lock animated ancestors first to frame-0 translation so hip_idx locking is exact
    for &(ai, a_t0) in &ancestor_anchors {
        if let Some(tr) = clip.tracks.iter_mut().find(|t| t.bone_index == ai) {
            for (_, v) in &mut tr.translations {
                *v = a_t0;
            }
        }
    }

    for i in 0..=steps {
        let t = if i == steps {
            dur
        } else {
            (i as f64 / fps).min(dur)
        };
        let pt = sample_pose(skeleton, clip, t);
        let wt = skeleton.compute_world_matrices(&pt);
        let cur_w = wt[hip_idx].transform_point3(Vec3::ZERO);
        let on_the_spot = swayed.get(i).copied().unwrap_or(anchor_w);
        let desired_w = Vec3::new(
            on_the_spot.x,
            if lock_y { anchor_w.y } else { cur_w.y },
            on_the_spot.z,
        );
        let parent_w = skeleton.bones[hip_idx]
            .parent
            .and_then(|pi| wt.get(pi).copied())
            .unwrap_or(glam::Mat4::IDENTITY);
        let inv_pw = if parent_w.determinant().abs() > 1e-8 {
            parent_w.inverse()
        } else {
            glam::Mat4::IDENTITY
        };
        let local_t = inv_pw.transform_point3(desired_w);
        if local_t.is_finite() {
            new_hip_keys.push((t, local_t));
        }
    }

    if let Some(tr) = clip.tracks.iter_mut().find(|t| t.bone_index == hip_idx) {
        tr.translations = new_hip_keys;
    } else {
        for (t, v) in new_hip_keys {
            clip.set_bone_key_channels(hip_idx, t, Some(v), None, None, 1e-5);
        }
    }
    clip.prune_key_kinds(1e-4);

    Some(hip_idx)
}

/// Deletes keys that the remaining keys already reproduce under the clip's interpolation.
/// `pos_tol` is in scene units (used for translation and scale), `rot_tol_deg` in degrees.
/// Empty `bones` means every track. Returns `(keys_before, keys_after)`.
pub fn reduce_keys(clip: &mut Clip, bones: &[usize], pos_tol: f32, rot_tol_deg: f32) -> (usize, usize) {
    let rot_tol = rot_tol_deg.to_radians();
    let mode = clip.interpolation;
    let span = clip.loop_span();
    let (mut before, mut after) = (0, 0);
    for track in &mut clip.tracks {
        if !bones.is_empty() && !bones.contains(&track.bone_index) {
            continue;
        }
        before += track.translations.len() + track.rotations.len() + track.scales.len();
        let vec_dist = |a: Vec3, b: Vec3| a.distance(b);
        let quat_dist = |a: Quat, b: Quat| a.angle_between(b);
        let vec_sample = |k: &[(f64, Vec3)], t: f64| sample_vec3_looped(k, t, mode, span);
        let quat_sample = |k: &[(f64, Quat)], t: f64| sample_quat_looped(k, t, mode, span);
        let lerp = |a: Vec3, b: Vec3, t: f32| a.lerp(b, t);
        reduce_channel_for(&mut track.translations, mode, lerp, vec_sample, vec_dist, pos_tol);
        reduce_channel_for(&mut track.rotations, mode, slerp_shortest, quat_sample, quat_dist, rot_tol);
        reduce_channel_for(&mut track.scales, mode, lerp, vec_sample, vec_dist, pos_tol);
        track.prune_key_kinds(1e-4);
        after += track.translations.len() + track.rotations.len() + track.scales.len();
    }
    (before, after)
}

/// Douglas-Peucker against straight lines, then, for `Step` and `Smooth` clips (where the
/// straight line is not what plays back), checks the reduced curve against the original at every
/// original key and at points between keys, and puts back the dropped key nearest the worst miss,
/// one at a time, until the whole curve is within `tol` again.
fn reduce_channel_for<T: Copy>(
    keys: &mut Vec<(f64, T)>,
    mode: Interpolation,
    interp: impl Fn(T, T, f32) -> T,
    sample: impl Fn(&[(f64, T)], f64) -> Option<T>,
    err: impl Fn(T, T) -> f32,
    tol: f32,
) {
    if mode == Interpolation::Linear || keys.len() <= 2 {
        reduce_channel(keys, interp, err, tol);
        return;
    }
    let original = keys.clone();
    reduce_channel(keys, interp, &err, tol);
    let mut keep: Vec<bool> = {
        let mut kept = keys.iter().map(|k| k.0).peekable();
        original
            .iter()
            .map(|k| {
                if kept.peek().is_some_and(|&t| t == k.0) {
                    kept.next();
                    true
                } else {
                    false
                }
            })
            .collect()
    };
    // Where to compare: every original key, plus quarter points inside each key gap, since a
    // smooth curve can bulge away from the original between keys while still matching at them.
    let mut checks: Vec<(f64, T)> = Vec::with_capacity(original.len() * 4);
    for (i, &(t, v)) in original.iter().enumerate() {
        checks.push((t, v));
        if let Some(&(t1, _)) = original.get(i + 1) {
            if t1 - t > 1e-6 {
                for frac in [0.25, 0.5, 0.75] {
                    let tc = t + (t1 - t) * frac;
                    if let Some(vc) = sample(&original, tc) {
                        checks.push((tc, vc));
                    }
                }
            }
        }
    }
    loop {
        let kept: Vec<(f64, T)> = original
            .iter()
            .zip(keep.iter())
            .filter(|(_, kept_flag)| **kept_flag)
            .map(|(k, _)| *k)
            .collect();
        let mut worst: Option<(f64, f32)> = None;
        for &(t, v) in &checks {
            let Some(got) = sample(&kept, t) else {
                continue;
            };
            let e = err(got, v);
            if e > tol && worst.is_none_or(|(_, w)| e > w) {
                worst = Some((t, e));
            }
        }
        let Some((t_bad, _)) = worst else {
            *keys = kept;
            return;
        };
        // Put back the dropped key closest to the miss (the key itself when the miss is on one).
        let restore = original
            .iter()
            .enumerate()
            .filter(|(i, _)| !keep[*i])
            .min_by(|(_, a), (_, b)| (a.0 - t_bad).abs().total_cmp(&(b.0 - t_bad).abs()))
            .map(|(i, _)| i);
        match restore {
            Some(i) => keep[i] = true,
            None => {
                *keys = kept;
                return;
            }
        }
    }
}

/// Douglas-Peucker on one channel: keeps the endpoints, then splits at the worst key until every
/// dropped key is within `tol` of the line between its kept neighbours.
fn reduce_channel<T: Copy>(
    keys: &mut Vec<(f64, T)>,
    interp: impl Fn(T, T, f32) -> T,
    err: impl Fn(T, T) -> f32,
    tol: f32,
) {
    let n = keys.len();
    if n <= 2 {
        return;
    }
    let mut keep = vec![false; n];
    keep[0] = true;
    keep[n - 1] = true;
    let mut spans = vec![(0, n - 1)];
    while let Some((lo, hi)) = spans.pop() {
        if hi <= lo + 1 {
            continue;
        }
        let (t0, v0) = keys[lo];
        let (t1, v1) = keys[hi];
        let span = t1 - t0;
        let (mut worst_i, mut worst_e) = (lo, -1.0_f32);
        for (i, &(t, v)) in keys.iter().enumerate().take(hi).skip(lo + 1) {
            let a = if span > 1e-9 { ((t - t0) / span) as f32 } else { 0.0 };
            let e = err(interp(v0, v1, a), v);
            if e > worst_e {
                worst_i = i;
                worst_e = e;
            }
        }
        if worst_e > tol {
            keep[worst_i] = true;
            spans.push((lo, worst_i));
            spans.push((worst_i, hi));
        }
    }
    let mut i = 0;
    keys.retain(|_| {
        i += 1;
        keep[i - 1]
    });
}

/// Moves the hips' horizontal (X/Z) travel onto the top-level root bone while keeping every bone's
/// world pose unchanged, so engines (e.g. Unreal "Enable Root Motion") can move the character
/// from the root. Needs a root bone above the hips. Returns `(root, hips)`.
pub fn extract_root_motion(skeleton: &Skeleton, clip: &mut Clip) -> Result<(usize, usize), String> {
    let hip = find_pelvis_or_root_bone(skeleton)
        .ok_or_else(|| "골반 본을 찾지 못했습니다.".to_string())?;
    let mut root = hip;
    while let Some(p) = skeleton.bones[root].parent {
        root = p;
        // Anything above a bone named `root` only wraps the file's skeleton; the engine starts at `root`.
        if skeleton.bones[root].name.eq_ignore_ascii_case("root") {
            break;
        }
    }
    if root == hip {
        return Err(format!(
            "'{}' 위에 루트 본이 없습니다. 골반의 부모로 루트 본이 있는 스켈레톤이 필요합니다.",
            skeleton.bones[hip].name
        ));
    }

    let fps = clip.fps.max(1.0) as f64;
    let dur = clip.duration.max(0.0);
    let steps = ((dur * fps).round() as usize).max(1);
    let times: Vec<f64> = (0..=steps)
        .map(|i| if i == steps { dur } else { i as f64 / fps })
        .collect();

    // World poses before the change; the result must reproduce them.
    let orig_world: Vec<Vec<Mat4>> = times
        .iter()
        .map(|&t| skeleton.compute_world_matrices(&sample_pose(skeleton, clip, t)))
        .collect();
    let hip0 = orig_world[0][hip].transform_point3(Vec3::ZERO);
    let root0 = orig_world[0][root].transform_point3(Vec3::ZERO);

    // Pass 1: the root goes where the hips go from where it stood. What it travelled by itself is in there already.
    let root_keys: Vec<(f64, Vec3)> = times
        .iter()
        .enumerate()
        .map(|(i, &t)| {
            let hip_w = orig_world[i][hip].transform_point3(Vec3::ZERO);
            let height = orig_world[i][root].transform_point3(Vec3::ZERO).y;
            let world = Vec3::new(root0.x + hip_w.x - hip0.x, height, root0.z + hip_w.z - hip0.z);
            (t, skeleton.bones[root].parent.map_or(world, |p| orig_world[i][p].inverse().transform_point3(world)))
        })
        .collect();
    set_translation_keys(clip, root, root_keys);

    // Pass 2: every direct child of the root moves back by the same amount, so nothing moves in world.
    let children: Vec<usize> = (0..skeleton.bones.len())
        .filter(|&b| skeleton.bones[b].parent == Some(root))
        .collect();
    let mut child_keys: Vec<Vec<(f64, Vec3)>> = vec![Vec::with_capacity(times.len()); children.len()];
    for (i, &t) in times.iter().enumerate() {
        let root_w = skeleton.compute_world_matrices(&sample_pose(skeleton, clip, t))[root];
        let inv_root = root_w.inverse();
        for (ci, &c) in children.iter().enumerate() {
            let want_w = orig_world[i][c].transform_point3(Vec3::ZERO);
            child_keys[ci].push((t, inv_root.transform_point3(want_w)));
        }
    }
    for (c, keys) in children.into_iter().zip(child_keys) {
        set_translation_keys(clip, c, keys);
    }
    Ok((root, hip))
}

fn set_translation_keys(clip: &mut Clip, bone: usize, keys: Vec<(f64, Vec3)>) {
    if let Some(tr) = clip.tracks.iter_mut().find(|t| t.bone_index == bone) {
        tr.translations = keys;
    } else {
        let mut tr = Track::new(bone);
        tr.translations = keys;
        clip.tracks.push(tr);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clip::{sample_quat, sample_quat_interp, sample_vec3, sample_vec3_interp};
    use crate::skeleton::{Bone, Transform};
    use glam::Mat4;

    #[test]
    fn fix_rotation_flips_aligns_hemispheres() {
        let mut clip = Clip::new_empty("test", 1.0, 30.0);
        let q0 = Quat::from_rotation_y(0.1);
        let q1 = -Quat::from_rotation_y(0.2);
        clip.tracks.push(Track {
            bone_index: 0,
            translations: vec![],
            rotations: vec![(0.0, q0), (0.5, q1)],
            scales: vec![],
            key_kinds: vec![],
            key_tangents: vec![],
        });
        let fixed = fix_rotation_flips(&mut clip);
        assert_eq!(fixed, 1);
        assert!(clip.tracks[0].rotations[0].1.dot(clip.tracks[0].rotations[1].1) > 0.0);
    }

    #[test]
    fn smooth_bone_range_reduces_jitter_and_preserves_outside() {
        let mut clip = Clip::new_empty("jitter", 1.0, 30.0);
        let mut rots = Vec::new();
        for i in 0..=10 {
            let t = i as f64 * 0.1;
            let ang = if i <= 5 {
                if i % 2 == 0 { 0.1 } else { -0.1 }
            } else if i == 8 {
                1.5 // impact keyframe outside [0.0, 0.5]
            } else {
                0.0
            };
            rots.push((t, Quat::from_rotation_z(ang)));
        }
        clip.tracks.push(Track {
            bone_index: 0,
            translations: vec![],
            rotations: rots,
            scales: vec![],
            key_kinds: vec![],
            key_tangents: vec![],
        });

        smooth_bone_range(&mut clip, 0, 0.0, 0.5, 2, 1.0);
        // Key inside [0.0, 0.5] got smoothed closer to 0
        let (_, mid_q) = clip.tracks[0].rotations[3];
        let (_, mid_ang) = mid_q.to_axis_angle();
        assert!(mid_ang.abs() < 0.08, "expected smoothing, got {mid_ang}");

        // Key outside [0.0, 0.5] (i == 8, t=0.8) stayed exact
        let (_, impact_q) = clip.tracks[0].rotations[8];
        assert!(impact_q.dot(Quat::from_rotation_z(1.5)).abs() > 0.9999);
    }

    #[test]
    fn trim_and_retime_take_layers_and_markers_along() {
        use crate::layer::{LayerMode, Marker};
        let mut clip = Clip::new_empty("c", 2.0, 30.0);
        let mut layer_clip = Clip::new_empty("l", 2.0, 30.0);
        for (c, at) in [(&mut clip, 1.0), (&mut layer_clip, 1.2)] {
            let mut tr = Track::new(0);
            tr.translations = vec![(0.0, Vec3::ZERO), (at, Vec3::X), (2.0, Vec3::ZERO)];
            c.tracks.push(tr);
        }
        let mut st = LayerStack::from_base(clip);
        st.add_layer("l", LayerMode::Override);
        st.layers[0].clip = layer_clip;
        st.layers[0].active_range = Some((1.0, 1.4));
        st.layers[0].weight_keys = vec![(0.0, 0.0), (2.0, 1.0)];
        st.markers = [0.2, 1.2].map(|time| Marker { auto_draft: false, time, name: "m".into(), end_time: None }).to_vec();
        st.active_layer = Some(0);
        st.morph_tracks.insert("jawOpen".into(), vec![(0.0, 0.0), (1.2, 1.0), (2.0, 0.0)]);
        let near = |a: f64, b: f64| assert!((a - b).abs() < 1e-6, "{a} != {b}");
        let jaw = |st: &LayerStack| st.morph_tracks["jawOpen"].iter().copied().max_by(|a, b| a.1.total_cmp(&b.1)).unwrap();
        let peak = |c: &Clip| c.tracks[0].translations.iter().max_by(|a, b| a.1.x.total_cmp(&b.1.x)).unwrap().0;

        trim_stack(&mut st, 0.5, 1.5);
        near(st.duration(), 1.0);
        near(peak(&st.base), 0.5);
        near(peak(&st.layers[0].clip), 0.7);
        assert_eq!(st.layers[0].active_range.map(|r| (r.0 * 10.0).round()), Some(5.0));
        assert!((st.layers[0].weight_at(0.7) - 0.6).abs() < 1e-4, "{}", st.layers[0].weight_at(0.7));
        assert_eq!(st.markers.len(), 1);
        near(st.markers[0].time, 0.7);
        near(jaw(&st).0, 0.7);

        retime_stack(&mut st, &[RetimeSegment { start: 0.0, end: 1.0, speed: 2.0 }]);
        near(st.duration(), 0.5);
        near(peak(&st.base), 0.25);
        near(peak(&st.layers[0].clip), 0.35);
        near(st.markers[0].time, 0.35);
        near(jaw(&st).0, 0.35);
        assert!((st.layers[0].weight_at(0.35) - 0.6).abs() < 1e-4 && st.layers[0].weight_at(0.1) == 0.0);
    }

    #[test]
    fn trim_and_retime_segments_exact_duration_and_boundaries() {
        let mut clip = Clip::new_empty("atk", 2.0, 30.0);
        clip.set_bone_key(0, 0.0, Transform::new(Vec3::ZERO, Quat::IDENTITY, Vec3::ONE), 1e-4);
        clip.set_bone_key(0, 1.0, Transform::new(Vec3::new(1.0, 0.0, 0.0), Quat::IDENTITY, Vec3::ONE), 1e-4);
        clip.set_bone_key(0, 2.0, Transform::new(Vec3::new(2.0, 0.0, 0.0), Quat::IDENTITY, Vec3::ONE), 1e-4);

        trim_clip(&mut clip, 0.5, 1.5);
        assert!((clip.duration - 1.0).abs() < 1e-5);
        let mut swapped = clip.clone();
        trim_clip(&mut swapped, 0.75, 0.25);
        assert!((swapped.duration - 0.5).abs() < 1e-5, "S > E trims the same span, not 0.05 s");
        let skel = Skeleton {
            fbx_frames: false,
            bones: vec![Bone {
                name: "root".into(),
                parent: None,
                rest_local: Transform::IDENTITY,
                inverse_bind: Mat4::IDENTITY,
            }],
        };
        assert!((sample_pose(&skel, &clip, 0.0)[0].translation.x - 0.5).abs() < 1e-4);
        assert!((sample_pose(&skel, &clip, 1.0)[0].translation.x - 1.5).abs() < 1e-4);

        // Retime first half (0.0..0.5) at 2.0x speed -> 0.25s + 0.5s = 0.75s total
        retime_clip_segments(&mut clip, &[RetimeSegment { start: 0.0, end: 0.5, speed: 2.0 }]);
        assert!((clip.duration - 0.75).abs() < 1e-4, "dur={}", clip.duration);

        // Two keys far apart: only the half that is slowed down gets slower.
        let mut sparse = Clip::new_empty("s", 1.0, 30.0);
        sparse.interpolation = Interpolation::Linear;
        sparse.set_bone_key_channels(0, 0.0, Some(Vec3::ZERO), None, None, 1e-4);
        sparse.set_bone_key_channels(0, 1.0, Some(Vec3::X), None, None, 1e-4);
        retime_clip_segments(&mut sparse, &[RetimeSegment { start: 0.5, end: 1.0, speed: 0.5 }]);
        assert!((sample_pose(&skel, &sparse, 0.5)[0].translation.x - 0.5).abs() < 1e-4);
        assert!((sample_pose(&skel, &sparse, 1.0)[0].translation.x - 0.75).abs() < 1e-4);
    }

    #[test]
    fn smoothing_a_loop_keeps_it_closed() {
        let wave = |i: usize| (i as f32 / 10.0 * std::f32::consts::TAU).sin() + if i % 2 == 1 { 0.2 } else { 0.0 };
        let mut clip = Clip::new_empty("loop", 1.0, 10.0);
        for i in 0..=10 {
            let w = wave(i % 10);
            clip.set_bone_key(0, i as f64 / 10.0, Transform::new(Vec3::X * w, Quat::from_rotation_y(w), Vec3::ONE), 1e-6);
        }
        let start = clip.tracks[0].translations[0].1;
        let ends = |c: &Clip| (c.tracks[0].translations[0].1, c.tracks[0].translations[10].1, c.tracks[0].rotations[0].1, c.tracks[0].rotations[10].1);
        // Only the end is in the range: it stays with the start it has to meet.
        let mut tail = clip.clone();
        assert!(smooth_bone_range(&mut tail, 0, 0.6, 1.0, 2, 1.0));
        assert_eq!(ends(&tail), ends(&clip));
        assert!(tail.tracks[0].translations[8].1 != clip.tracks[0].translations[8].1);
        assert!(smooth_bone_range(&mut clip, 0, 0.0, 1.0, 2, 1.0));
        let (a, b, p, q) = ends(&clip);
        assert!(a.distance(b) < 1e-5 && p.angle_between(q) < 1e-3, "{a} {b}");
        assert!(a != start);
    }

    #[test]
    fn the_body_moves_in_the_base_clip_whatever_layer_is_open() {
        let skel = crate::ik::tests::humanoid_skeleton();
        let pelvis = skel.find_bone_by_name("pelvis").unwrap();
        let mut st = LayerStack::from_base(Clip::new_empty("walk", 1.0, 30.0));
        let rest = skel.bones[pelvis].rest_local.translation;
        st.base.set_bone_key_channels(pelvis, 0.0, Some(rest), None, None, 1e-5);
        st.base.set_bone_key_channels(pelvis, 1.0, Some(rest + Vec3::Z * 2.0), None, None, 1e-5);
        st.add_layer("lean", LayerMode::Additive);
        assert!((body_travel(&skel, &st).length() - 2.0).abs() < 1e-3);
        let height = |st: &LayerStack| skel.compute_world_matrices(&st.evaluate(&skel, 0.5))[pelvis].w_axis.y;
        let y = height(&st);
        make_in_place(&skel, travel_clip(&skel, &mut st).unwrap(), false, false).unwrap();
        assert!(body_travel(&skel, &st).length() < 1e-3 && (height(&st) - y).abs() < 1e-4);
        st.add_layer("pin", LayerMode::Override);
        st.layers[1].clip.set_bone_key_channels(pelvis, 0.0, Some(rest), None, None, 1e-5);
        assert!(travel_clip(&skel, &mut st).unwrap_err().contains("pin"));
    }

    #[test]
    fn loop_error_uses_metres_for_giants_and_centimetres_for_raw_rigs() {
        for (factor, units) in [
            (2.5, 1.),
            (40., 100.),
            (100., 100.),
            (190., 100.),
            (250., 100.),
        ] {
            let mut s = crate::ik::tests::humanoid_skeleton();
            for b in &mut s.bones {
                b.rest_local.translation *= factor;
            }
            let mut clip = crate::Clip::new_empty("drift", 1., 60.);
            let mut tf = s.bones[2].rest_local;
            clip.set_bone_key(2, 0., tf, 1e-6);
            tf.translation.x += 0.02 * units;
            clip.set_bone_key(2, 1., tf, 1e-6);
            let err = check_loop_continuity(&s, &LayerStack::from_base(clip)).max_pos_diff_m;
            assert!((err - 0.02).abs() < 1e-5, "scale {factor}: {err}");
            if units == 100. {
                assert_eq!(crate::anatomy::metres_per_unit(&s), 0.01);
            }
        }
    }

    #[test]
    fn loop_continuity_detects_mismatch_and_zero_on_loop() {
        let skel = Skeleton {
            fbx_frames: false,
            bones: vec![Bone {
                name: "root".into(),
                parent: None,
                rest_local: Transform::IDENTITY,
                inverse_bind: Mat4::IDENTITY,
            }],
        };
        let mut clip = Clip::new_empty("loop", 1.0, 30.0);
        clip.set_bone_key(0, 0.0, Transform::new(Vec3::ZERO, Quat::IDENTITY, Vec3::ONE), 1e-4);
        clip.set_bone_key(0, 1.0, Transform::new(Vec3::ZERO, Quat::from_rotation_y(0.5), Vec3::ONE), 1e-4);
        let rep = check_loop_continuity(&skel, &LayerStack::from_base(clip.clone()));
        assert!(rep.max_rot_diff_deg > 25.0);

        clip.set_bone_key(0, 1.0, Transform::new(Vec3::ZERO, Quat::IDENTITY, Vec3::ONE), 1e-4);
        let rep_ok = check_loop_continuity(&skel, &LayerStack::from_base(clip));
        assert!(rep_ok.max_rot_diff_deg < 0.01);
    }

    #[test]
    fn make_seamless_loop_closes_gap_to_zero() {
        let skel = Skeleton {
            fbx_frames: false,
            bones: vec![Bone {
                name: "pelvis".into(),
                parent: None,
                rest_local: Transform::IDENTITY,
                inverse_bind: Mat4::IDENTITY,
            }],
        };
        let mut clip = Clip::new_empty("walk", 1.0, 30.0);
        clip.set_bone_key(
            0,
            0.0,
            Transform::new(Vec3::new(0.0, 0.9, 0.0), Quat::from_rotation_y(0.0), Vec3::ONE),
            1e-4,
        );
        clip.set_bone_key(
            0,
            0.5,
            Transform::new(Vec3::new(0.0, 1.0, 0.2), Quat::from_rotation_y(0.4), Vec3::ONE),
            1e-4,
        );
        clip.set_bone_key(
            0,
            1.0,
            Transform::new(Vec3::new(0.1, 0.92, 0.4), Quat::from_rotation_y(0.6), Vec3::ONE),
            1e-4,
        );
        assert!(!clip.looping);
        clip.set_bone_key(
            0,
            0.9,
            Transform::new(Vec3::new(0.05, 0.95, 0.35), Quat::from_rotation_y(0.5), Vec3::ONE),
            1e-4,
        );
        assert!(clip.set_key_kind(0, 0.9, crate::clip::KeyKind::Extreme, 1e-4));
        let mut st = LayerStack::from_base(clip);
        // A layer that turns the body 0.2 m aside, with no place of its own: it must not gain one.
        st.add_layer("turn", LayerMode::Additive);
        let turn = [(0.0, 0.0), (1.0, 0.3)].map(|(t, a)| (t, Quat::from_rotation_x(a)));
        st.layers[0].clip.tracks.push(Track { rotations: turn.to_vec(), ..Track::new(0) });
        let n = make_seamless_loop(&mut st, 0.2);
        assert_eq!(n, 1);
        assert!(st.layers[0].clip.tracks[0].translations.is_empty());
        let clip = &st.base;
        assert!(
            clip.tracks[0].key_kinds.is_empty(),
            "the rewritten tail drops the mark of the key it removed"
        );
        assert!(clip.looping, "Make Loop marks the clip as a cycle");
        let rep = check_loop_continuity(&skel, &st);
        assert!(rep.max_pos_diff_m < 1e-4, "pos diff {}", rep.max_pos_diff_m);
        assert!(rep.max_rot_diff_deg < 0.02, "rot diff {}", rep.max_rot_diff_deg);
    }

    #[test]
    fn make_in_place_locks_world_xz_under_rotated_fbx_root() {
        // Armature rotated -90 deg X so Hips local Y is world +Z and local Z is world +Y
        let skel = Skeleton {
            fbx_frames: false,
            bones: vec![
                Bone {
                    name: "Armature".into(),
                    parent: None,
                    rest_local: Transform::new(
                        Vec3::ZERO,
                        Quat::from_rotation_x(-std::f32::consts::FRAC_PI_2),
                        Vec3::ONE,
                    ),
                    inverse_bind: Mat4::IDENTITY,
                },
                Bone {
                    name: "Hips".into(),
                    parent: Some(0),
                    rest_local: Transform::new(Vec3::new(0.0, 0.0, 0.9), Quat::IDENTITY, Vec3::ONE),
                    inverse_bind: Mat4::IDENTITY,
                },
            ],
        };
        let mut clip = Clip::new_empty("run", 1.0, 30.0);
        // Move forward in world +Z (local -Y under -90 deg X) and bounce in world +Y (local +Z)
        clip.set_bone_key(1, 0.0, Transform::new(Vec3::new(0.0, 0.0, 0.9), Quat::IDENTITY, Vec3::ONE), 1e-4);
        clip.set_bone_key(1, 0.5, Transform::new(Vec3::new(0.2, -1.0, 1.05), Quat::IDENTITY, Vec3::ONE), 1e-4);
        clip.set_bone_key(1, 1.0, Transform::new(Vec3::new(0.4, -2.0, 0.9), Quat::IDENTITY, Vec3::ONE), 1e-4);

        let mut swaying = clip.clone();
        let locked = make_in_place(&skel, &mut clip, false, false);
        assert_eq!(locked, Some(1));

        // Half way it was 0.2 of 0.4 m along x and 1 of 2 m along z: all steady travel. Make it sway.
        swaying.set_bone_key(1, 0.5, Transform::new(Vec3::new(0.25, -1.0, 1.05), Quat::IDENTITY, Vec3::ONE), 1e-4);
        make_in_place(&skel, &mut swaying, false, true);
        let at = |t: f64| skel.compute_world_matrices(&sample_pose(&skel, &swaying, t))[1].w_axis.truncate();
        assert!((at(0.5).x - 0.05).abs() < 2e-3 && at(0.5).z.abs() < 2e-3, "sway lost: {}", at(0.5));
        assert!(at(1.0).distance(at(0.0)) < 1e-3, "it must end where it began: {}", at(1.0));

        let mid = sample_pose(&skel, &clip, 0.5);
        let wm = skel.compute_world_matrices(&mid);
        let pos = wm[1].transform_point3(Vec3::ZERO);
        assert!(pos.x.abs() < 1e-3, "expected x~0, got {}", pos.x);
        assert!(pos.z.abs() < 1e-3, "expected z~0, got {}", pos.z);
        assert!((pos.y - 1.05).abs() < 0.02, "vertical bounce lost: y={}", pos.y);
    }

    #[test]
    fn reduce_keys_collapses_linear_and_keeps_curves_within_tolerance() {
        let mut clip = Clip::new_empty("dense", 1.0, 30.0);
        let mut tr = Track::new(0);
        for i in 0..=30 {
            let t = i as f64 / 30.0;
            tr.translations.push((t, Vec3::new(t as f32 * 2.0, 0.0, 0.0)));
            tr.rotations.push((t, Quat::from_rotation_z((t as f32 * 6.0).sin())));
        }
        clip.tracks.push(tr);
        let original = clip.clone();

        let (before, after) = reduce_keys(&mut clip, &[], 0.001, 0.5);
        assert_eq!(before, 62);
        assert_eq!(clip.tracks[0].translations.len(), 2, "straight line needs only its ends");
        let rot_keys = clip.tracks[0].rotations.len();
        assert!(rot_keys > 2 && rot_keys < 31, "curve should keep some keys, kept {rot_keys}");
        assert_eq!(after, 2 + rot_keys);

        for i in 0..=300 {
            let t = i as f64 / 300.0;
            let a = sample_quat(&original.tracks[0].rotations, t).unwrap();
            let b = sample_quat(&clip.tracks[0].rotations, t).unwrap();
            assert!(a.angle_between(b).to_degrees() < 0.5 + 1e-3, "t={t} drifted");
            let pa = sample_vec3(&original.tracks[0].translations, t).unwrap();
            let pb = sample_vec3(&clip.tracks[0].translations, t).unwrap();
            assert!(pa.distance(pb) < 0.001 + 1e-5);
        }
    }

    #[test]
    fn reduce_keys_respects_smooth_and_step_playback() {
        for mode in [Interpolation::Smooth, Interpolation::Step] {
            let mut clip = Clip::new_empty("dense", 1.0, 30.0);
            clip.interpolation = mode;
            let mut tr = Track::new(0);
            for i in 0..=30 {
                let t = i as f64 / 30.0;
                tr.translations.push((t, Vec3::new((t as f32 * 5.0).sin(), 0.0, 0.0)));
                tr.rotations.push((t, Quat::from_rotation_z((t as f32 * 6.0).sin())));
            }
            clip.tracks.push(tr);
            let original = clip.clone();
            reduce_keys(&mut clip, &[], 0.01, 1.0);
            for &(t, v) in &original.tracks[0].translations {
                let got = sample_vec3_interp(&clip.tracks[0].translations, t, mode).unwrap();
                assert!(got.distance(v) <= 0.01 + 1e-5, "{mode:?} position drifted at t={t}");
            }
            for &(t, q) in &original.tracks[0].rotations {
                let got = sample_quat_interp(&clip.tracks[0].rotations, t, mode).unwrap();
                assert!(got.angle_between(q).to_degrees() <= 1.0 + 1e-3, "{mode:?} rotation drifted at t={t}");
            }
            // Between keys too: a smooth curve can bulge away there while matching at the keys.
            for w in original.tracks[0].translations.windows(2) {
                let t = (w[0].0 + w[1].0) * 0.5;
                let want = sample_vec3_interp(&original.tracks[0].translations, t, mode).unwrap();
                let got = sample_vec3_interp(&clip.tracks[0].translations, t, mode).unwrap();
                assert!(got.distance(want) <= 0.01 + 1e-5, "{mode:?} position bulged at t={t}");
            }
        }
    }

    #[test]
    fn trim_inside_a_smooth_motion_keeps_its_speed_at_the_cut() {
        let skel = Skeleton {
            fbx_frames: false,
            bones: vec![Bone {
                name: "root".into(),
                parent: None,
                rest_local: Transform::IDENTITY,
                inverse_bind: Mat4::IDENTITY,
            }],
        };
        // A steady move at one unit per second; cut in the middle of it.
        let mut clip = Clip::new_empty("c", 3.0, 30.0);
        clip.interpolation = Interpolation::Smooth;
        for i in 0..=3 {
            let x = i as f32;
            clip.set_bone_key_channels(0, i as f64, Some(Vec3::new(x, 0.0, 0.0)), None, None, 1e-6);
        }
        clip.looping = true;
        let original = clip.clone();
        trim_clip(&mut clip, 1.5, 2.5);
        assert!(!clip.looping, "a trimmed piece is no longer a cycle");
        let frame = 1.0 / 30.0;
        let x = |c: &Clip, t: f64| sample_pose(&skel, c, t)[0].translation.x;
        // Frames stay close to what they showed before the cut (the keys next to the cut get new
        // neighbours, so their slopes shift a little), and the first frame keeps moving.
        for f in 0..=30 {
            let t = f as f64 * frame;
            let want = x(&original, 1.5 + t);
            let got = x(&clip, t);
            assert!((want - got).abs() < 0.02, "frame {f}: {got} vs {want}");
        }
        let first_frame_speed = (x(&clip, frame) - x(&clip, 0.0)) / frame as f32;
        assert!((first_frame_speed - 1.0).abs() < 0.01, "eased at the cut: {first_frame_speed}");
    }

    #[test]
    fn trim_keeps_smooth_value_at_the_cut() {
        let skel = Skeleton {
            fbx_frames: false,
            bones: vec![Bone {
                name: "root".into(),
                parent: None,
                rest_local: Transform::IDENTITY,
                inverse_bind: Mat4::IDENTITY,
            }],
        };
        let mut clip = Clip::new_empty("c", 1.0, 30.0);
        clip.interpolation = Interpolation::Smooth;
        clip.set_bone_key_channels(0, 0.0, Some(Vec3::ZERO), None, None, 1e-6);
        clip.set_bone_key_channels(0, 1.0, Some(Vec3::X), None, None, 1e-6);
        let before = sample_pose(&skel, &clip, 0.25)[0].translation.x;
        trim_clip(&mut clip, 0.25, 1.0);
        let after = sample_pose(&skel, &clip, 0.0)[0].translation.x;
        assert!((before - after).abs() < 1e-5, "cut moved: {before} vs {after}");
    }

    #[test]
    fn extract_root_motion_moves_travel_to_root_and_keeps_world_pose() {
        let bone = |name: &str, parent: Option<usize>, at: Vec3| Bone {
            name: name.into(),
            parent,
            rest_local: Transform::new(at, Quat::IDENTITY, Vec3::ONE),
            inverse_bind: Mat4::IDENTITY,
        };
        let skel = Skeleton {
            fbx_frames: false,
            bones: vec![
                bone("root", None, Vec3::ZERO),
                bone("pelvis", Some(0), Vec3::new(0.0, 1.0, 0.0)),
                bone("ik_foot_root", Some(0), Vec3::new(0.2, 0.0, 0.0)),
            ],
        };
        let mut clip = Clip::new_empty("walk", 1.0, 30.0);
        clip.set_bone_key_channels(1, 0.0, Some(Vec3::new(0.0, 1.0, 0.0)), None, None, 1e-5);
        clip.set_bone_key_channels(1, 1.0, Some(Vec3::new(2.0, 1.1, 0.5)), None, None, 1e-5);
        let world_at = |c: &Clip, t: f64| skel.compute_world_matrices(&sample_pose(&skel, c, t));
        let before: Vec<_> = [0.0, 0.5, 1.0].iter().map(|&t| world_at(&clip, t)).collect();

        assert_eq!(extract_root_motion(&skel, &mut clip), Ok((0, 1)));
        // Done once more, nothing is left to take over.
        let once = clip.clone();
        assert_eq!(extract_root_motion(&skel, &mut clip), Ok((0, 1)));
        assert!(world_at(&once, 1.0)[0].abs_diff_eq(world_at(&clip, 1.0)[0], 1e-4));

        let root_end = world_at(&clip, 1.0)[0].transform_point3(Vec3::ZERO);
        assert!(root_end.distance(Vec3::new(2.0, 0.0, 0.5)) < 1e-4, "root got {root_end}");
        for (k, &t) in [0.0, 0.5, 1.0].iter().enumerate() {
            let after = world_at(&clip, t);
            for b in 1..3 {
                let p0 = before[k][b].transform_point3(Vec3::ZERO);
                let p1 = after[b].transform_point3(Vec3::ZERO);
                assert!(p0.distance(p1) < 1e-4, "bone {b} moved at t={t}: {p0} -> {p1}");
            }
        }

        // A file's wrapper above `root` is left alone, whatever its own scale and place.
        let mut wrapped = Skeleton {
            fbx_frames: false,
            bones: vec![bone("Armature", None, Vec3::X), bone("root", Some(0), Vec3::ZERO), bone("pelvis", Some(1), Vec3::Y)],
        };
        wrapped.bones[0].rest_local.scale = Vec3::splat(0.5);
        let mut clip = Clip::new_empty("walk", 1.0, 30.0);
        clip.set_bone_key_channels(2, 1.0, Some(Vec3::new(4.0, 1.0, 0.0)), None, None, 1e-5);
        clip.set_bone_key_channels(2, 0.0, Some(Vec3::Y), None, None, 1e-5);
        assert_eq!(extract_root_motion(&wrapped, &mut clip), Ok((1, 2)));
        let end = wrapped.compute_world_matrices(&sample_pose(&wrapped, &clip, 1.0));
        assert!(end[1].transform_point3(Vec3::ZERO).distance(Vec3::new(3.0, 0.0, 0.0)) < 1e-4, "{end:?}");
        assert!(end[2].transform_point3(Vec3::ZERO).distance(Vec3::new(3.0, 0.5, 0.0)) < 1e-4, "{end:?}");

        let no_root = Skeleton {
            fbx_frames: false,
            bones: vec![bone("Hips", None, Vec3::ZERO)],
        };
        assert!(extract_root_motion(&no_root, &mut Clip::new_empty("x", 1.0, 30.0)).is_err());
    }
}

#[cfg(test)]
mod insert_range_tests {
    use super::*;
    use crate::clip::sample_vec3_interp;

    #[test]
    fn inserting_mid_clip_shifts_later_keys_and_blends_the_joins() {
        let mut clip = Clip::new_empty("c", 3.0, 30.0);
        let mut tr = Track::new(0);
        tr.translations = vec![(0.0, Vec3::ZERO), (1.0, Vec3::X), (2.0, Vec3::Y), (3.0, Vec3::Z)];
        clip.tracks.push(tr);
        let d = insert_clip_range(&mut clip, 0.0, 1.0, 2.0, 0.1);
        assert!((d - 4.0).abs() < 1e-9);
        let k = &clip.tracks[0].translations;
        assert!(k.windows(2).all(|w| w[0].0 < w[1].0), "{k:?}");
        let at = |t: f64| sample_vec3_interp(k, t, Interpolation::Linear).unwrap();
        assert!((at(2.0) - Vec3::ZERO).length() < 1e-4);
        assert!((at(3.0) - Vec3::X).length() < 1e-4);
        assert!((at(4.0) - Vec3::Z).length() < 1e-4);
        assert!((at(1.0) - Vec3::X).length() < 1e-4);
    }

    #[test]
    fn copying_a_range_takes_the_layers_along() {
        let slide = |scale: f32| {
            let mut c = Clip::new_empty("c", 2.0, 30.0);
            c.tracks.push(Track { translations: vec![(0.0, Vec3::ZERO), (1.0, Vec3::X * scale), (2.0, Vec3::ZERO)], ..Track::new(0) });
            c
        };
        let mut st = LayerStack::from_base(slide(1.0));
        st.add_layer("l", LayerMode::Additive);
        st.layers[0].clip = slide(0.5);
        st.layers[0].active_range = Some((0.5, 1.2));
        st.markers = vec![crate::layer::Marker { auto_draft: false, time: 1.8, name: "m".into(), end_time: None }];
        st.morph_tracks.insert("jawOpen".into(), vec![(0.0, 0.0), (0.8, 1.0), (2.0, 0.0)]);
        let skel = Skeleton {
            fbx_frames: false,
            bones: vec![crate::skeleton::Bone {
                name: "root".into(),
                parent: None,
                rest_local: crate::skeleton::Transform::IDENTITY,
                inverse_bind: Mat4::IDENTITY,
            }],
        };
        let before = st.clone();
        assert!((insert_stack_range(&mut st, 0.6, 1.0, 1.5, 0.0) - 2.4).abs() < 1e-9);
        let x = |st: &LayerStack, t: f64| st.evaluate(&skel, t)[0].translation.x;
        for (new, old) in [(0.3, 0.3), (0.8, 0.8), (1.4, 1.4), (1.7, 0.8), (2.2, 1.8)] {
            assert!((x(&st, new) - x(&before, old)).abs() < 1e-3, "{new}: {} != {}", x(&st, new), x(&before, old));
            let jaw = |st: &LayerStack, t: f64| weight_curve_at(&st.morph_tracks["jawOpen"], t);
            assert!((jaw(&st, new) - jaw(&before, old)).abs() < 1e-3, "jaw at {new}");
        }
        assert!((st.markers[0].time - 2.2).abs() < 1e-9);
    }
}
