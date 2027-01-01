//! Timeline geometry and key editing in points and seconds. No UI or project state.
use super::KEY_EPS;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ScaleEdge {
    Left,
    Right,
    ModalFromRight,
}

/// `t` moved by `delta` frames. Playback stops between frames; with `snap` the step lands on a whole one.
pub(super) fn step_time(t: f64, fps: f64, delta: i32, snap: bool) -> f64 {
    let f = t * fps;
    let from = match (snap, delta > 0) {
        (false, _) => f,
        (true, true) => (f + 1e-3).floor(),
        (true, false) => (f - 1e-3).ceil(),
    };
    (from + f64::from(delta)) / fps
}

#[derive(Clone, Copy)]
pub(super) struct TimeAxis {
    pub left: f32,
    pub width: f32,
    pub start: f64,
    pub span: f64,
}

impl TimeAxis {
    pub fn new(area_left: f32, area_right: f32, start: f64, end: f64) -> Self {
        let pad = 12.0;
        let left = area_left + pad;
        Self {
            left,
            width: (area_right - pad - left).max(16.0),
            start,
            span: (end - start).max(0.05),
        }
    }

    pub fn x(self, time: f64) -> f32 {
        self.left + ((time - self.start) / self.span) as f32 * self.width
    }

    pub fn time(self, x: f32) -> f64 {
        let frac = ((x - self.left) / self.width) as f64;
        (self.start + frac * self.span).max(0.0)
    }

    pub fn delta(self, dx: f32) -> f64 {
        (dx / self.width) as f64 * self.span
    }

    pub fn zoom(self, hover_x: f32, wheel_y: f32, dur: f64) -> (f64, f64) {
        let anchor_t = self.time(hover_x);
        let factor = (-wheel_y as f64 * 0.0025).exp().clamp(0.5, 2.0);
        let new_span = (self.span * factor).clamp(0.1, (dur * 4.0).max(10.0));
        let frac = ((anchor_t - self.start) / self.span).clamp(0.0, 1.0);
        let mut new_start = anchor_t - frac * new_span;
        if new_start < -0.5 {
            new_start = -0.5;
        }

        (new_start, new_start + new_span)
    }
}

pub(super) fn snap_time(t: f64, fps: f64, enabled: bool, alt_bypass: bool) -> f64 {
    let t = t.max(0.0);
    if enabled && !alt_bypass {
        (t * fps).round() / fps
    } else {
        t
    }
}

pub(super) fn selection_bounds(keys: &[(usize, f64)]) -> Option<(f64, f64)> {
    if keys.len() < 2 {
        return None;
    }
    let mut mn = f64::INFINITY;
    let mut mx = f64::NEG_INFINITY;
    for &(_, kt) in keys {
        mn = mn.min(kt);
        mx = mx.max(kt);
    }
    if mx.is_finite() && mn.is_finite() && mx - mn > KEY_EPS * 2.0 {
        Some((mn, mx))
    } else {
        None
    }
}

pub(super) fn move_delta(
    items: &[(usize, f64)],
    cursor: f64,
    anchor: f64,
    snap_fps: Option<f32>,
) -> f64 {
    let min_orig = items.iter().map(|&(_, t)| t).fold(f64::INFINITY, f64::min);
    let mut dt = (cursor - anchor).max(-min_orig);
    if let Some(sf) = snap_fps {
        let f = sf as f64;
        dt = (dt * f).round() / f;
        // Rounded past the start, the first keys would pile up at 0 and merge.
        if dt < -min_orig - 1e-9 {
            dt += 1.0 / f;
        }
    }

    dt
}

#[derive(Clone, Copy)]
pub(super) struct ScaleRange {
    pub min: f64,
    pub max: f64,
}

impl ScaleRange {
    pub fn span(self) -> f64 {
        (self.max - self.min).max(1e-4)
    }

    pub fn drag(
        self,
        edge: ScaleEdge,
        dt_mouse: f64,
        fps: f64,
        snap: bool,
        ripple: bool,
        has_keys_before_min: bool,
    ) -> (f64, f64) {
        let orig_span = self.span();
        let min_span = if snap {
            1.0 / fps
        } else {
            (1.0 / fps).min(0.02)
        };
        match edge {
            ScaleEdge::Right | ScaleEdge::ModalFromRight => {
                let mut ne = (self.max + dt_mouse).max(self.min + min_span);
                if snap {
                    ne = ((ne * fps).round() / fps).max(self.min + min_span);
                }
                (self.min, ne)
            }
            ScaleEdge::Left => {
                if ripple && (has_keys_before_min || self.min <= KEY_EPS) {
                    let desired_span = (orig_span - dt_mouse).max(min_span);
                    let mut ne = self.min + desired_span;
                    if snap {
                        ne = ((ne * fps).round() / fps).max(self.min + min_span);
                    }
                    (self.min, ne)
                } else {
                    let raw_start = self.min + dt_mouse;
                    if raw_start >= 0.0 {
                        let mut ns = raw_start.min(self.max - min_span);
                        if snap {
                            ns = ((ns * fps).round() / fps).min(self.max - min_span).max(0.0);
                        }
                        (ns, self.max)
                    } else {
                        let mut ne = if ripple {
                            self.max - raw_start
                        } else {
                            self.max
                        };
                        if snap {
                            ne = ((ne * fps).round() / fps).max(min_span);
                        }
                        (0.0, ne)
                    }
                }
            }
        }
    }

    pub fn playhead(self, orig_play_time: f64, new_start: f64, new_end: f64, ripple: bool) -> f64 {
        if orig_play_time < self.min - KEY_EPS {
            orig_play_time
        } else if orig_play_time <= self.max + KEY_EPS {
            let u = ((orig_play_time - self.min) / self.span()).clamp(0.0, 1.0);
            new_start + u * (new_end - new_start)
        } else if ripple {
            (orig_play_time + (new_end - self.max)).max(0.0)
        } else {
            orig_play_time
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn narrow_track_and_zoom_keep_the_time_under_the_cursor() {
        for right in [140., 176., 1200.] {
            let axis = TimeAxis::new(136., right, 0., 4.);
            assert!(axis.width >= 16.);
            assert_eq!(axis.time(axis.left - 10.), 0.);
            let x = axis.x(1.0);
            let (start, end) = axis.zoom(x, 80., 4.);
            let zoom = TimeAxis::new(136., right, start, end);
            assert!(zoom.span < axis.span);
            assert!((zoom.time(x) - 1.).abs() < 1e-6);
        }
    }

    #[test]
    fn snap_bypass_first_key_and_scale_edges_at_both_frame_rates() {
        for fps in [30., 60.] {
            let t = 1.75 / fps;
            assert_eq!(snap_time(t, fps, true, false), 2. / fps);
            assert_eq!(snap_time(t, fps, true, true), t);
            assert_eq!(snap_time(-t, fps, false, false), 0.);
            let keys = [(1, 1.), (2, t)];
            assert_eq!(selection_bounds(&keys), Some((t, 1.)));
            assert_eq!(selection_bounds(&[(1, t), (2, t)]), None);
            let delta = move_delta(&keys, 0., 1., Some(fps as f32));
            assert!((delta + 1. / fps).abs() < 1e-9);
            assert_eq!(move_delta(&keys, 0., 1., None), -t);
            let range = ScaleRange { min: 1., max: 2. };
            assert_eq!(
                range.drag(ScaleEdge::Left, -1.5, fps, true, false, false),
                (0., 2.)
            );
            assert_eq!(
                range.drag(ScaleEdge::Left, -1.5, fps, true, true, false),
                (0., 2.5)
            );
            assert_eq!(
                range.drag(ScaleEdge::Left, -1.5, fps, true, true, true),
                (1., 3.5)
            );
            for edge in [ScaleEdge::Right, ScaleEdge::ModalFromRight] {
                assert_eq!(
                    range.drag(edge, -2., fps, true, false, false),
                    (1., 1. + 1. / fps)
                );
            }
            assert_eq!(range.playhead(0.5, 1., 3., true), 0.5);
            assert_eq!(range.playhead(1.5, 1., 3., false), 2.);
            assert_eq!(range.playhead(2.5, 1., 3., true), 3.5);
            assert_eq!(range.playhead(2.5, 1., 3., false), 2.5);
        }
    }

    // Measure just coordinate, selection, move and ripple-scale arithmetic.
    // Run with --nocapture --test-threads=1. No timing threshold on shared machines.
    #[test]
    fn timeline_drag_1000_samples() {
        use std::{hint::black_box, time::Instant};
        let keys: Vec<_> = (0..180).map(|i| (i % 16, (i + 1) as f64 / 60.)).collect();
        let axis = TimeAxis::new(136., 1200., 0., 4.);
        let mut samples = Vec::with_capacity(1000);
        for i in 0..1100 {
            let x = black_box(200. + (i % 900) as f32);
            let start = Instant::now();
            let (min, max) = selection_bounds(black_box(&keys)).unwrap();
            let range = ScaleRange { min, max };
            let dt = move_delta(&keys, axis.time(x), min, Some(60.));
            let (left, right) = range.drag(
                ScaleEdge::Right,
                axis.delta(x - axis.x(max)),
                60.,
                true,
                true,
                false,
            );
            black_box((dt, left, right, range.playhead(3.2, left, right, true)));
            let elapsed = start.elapsed();
            if i >= 100 {
                samples.push(elapsed.as_secs_f64() * 1e6);
            }
        }
        samples.sort_by(f64::total_cmp);
        assert_eq!(samples.len(), 1000);
        println!(
            "16 bones, 180 keys, 1000 samples: median {:.3} us, P95 {:.3} us",
            (samples[499] + samples[500]) / 2.,
            samples[949]
        );
    }
}

/// Move adjoining L1 edges in original seconds. Independent windows and other regions stay put.
pub(super) fn move_edge(style: &mut serde_json::Value, group: &str, n: usize, key: &str, time: f64) {
    let Some(rows) = style[group].as_array_mut().filter(|r| n < r.len()) else { return };
    let other = if key == "start_s" { "end_s" } else { "start_s" };
    let previous = rows[n][key].clone();
    let mask = rows[n]["body_mask"].clone();
    if !time.is_finite() || time < 0. { return; }
    rows[n][key] = time.into();
    if group == "segments" {
        for (i,row) in rows.iter_mut().enumerate() {
            if i != n && row["body_mask"] == mask && row[other] == previous {
                row[other] = time.into();
            }
        }
    }
}

pub(super) fn split_segment(style: &mut serde_json::Value, n: usize, time: f64) {
    let Some(rows) = style["segments"].as_array_mut().filter(|r| n < r.len()) else { return };
    let mut right = rows[n].clone();
    if !right["start_s"].as_f64().zip(right["end_s"].as_f64()).is_some_and(|(a,b)| a < time && time < b) { return; }
    right.as_object_mut().unwrap().remove("id");
    right["start_s"] = time.into();
    rows[n]["end_s"] = time.into();
    rows.insert(n+1,right);
}

#[test]
fn policy13_source_edges_are_shared_only_within_one_region() {
    use serde_json::json;
    let mut s=json!({"segments":[{"id":"base","body_mask":"full","start_s":0.0,"end_s":1.0},
      {"body_mask":"upper_body","start_s":0.413457,"end_s":0.9}]});
    split_segment(&mut s,0,0.413457);
    assert!(s["segments"][1].get("id").is_none());
    move_edge(&mut s,"segments",0,"end_s",0.510123456789);
    assert_eq!(s["segments"][1]["start_s"],0.510123456789);
    assert_eq!(s["segments"][2]["start_s"],0.413457);
    assert!(anim_core::motion_style::policy::owns(&s["segments"][1],1.,1.));
    assert!(!anim_core::motion_style::policy::owns(&s["segments"][0],0.510123456789,1.));
}
