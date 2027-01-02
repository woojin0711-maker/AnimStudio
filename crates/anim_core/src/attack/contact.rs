//! Contact with the actual surface of a rigid prop. A line through the
//! handle misses a projecting axe edge and overstates a curved blade's
//! reach. Keep this measurement separate from the centreline check.
use crate::overlay::Target;
use glam::{Mat4, Vec3};
use serde_json::{json, Value};

#[derive(Clone, Copy)]
struct Witness {
    d2: f32,
    point: Vec3,
    axis: Vec3,
}

impl Witness {
    fn empty() -> Self {
        Self {
            d2: f32::INFINITY,
            point: Vec3::ZERO,
            axis: Vec3::ZERO,
        }
    }
    fn test(&mut self, point: Vec3, axis: Vec3) {
        let d2 = point.distance_squared(axis);
        if d2 < self.d2 {
            *self = Self { d2, point, axis };
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Capsule {
    pub target: Target,
    pub foot: Vec3,
    pub forward: Vec3,
}

impl Capsule {
    fn to_axis(self, p: Vec3) -> [f32; 3] {
        let [low, high] = self.target.height;
        let centre = self.foot + Vec3::Y * p.y.clamp(low, high);
        let delta = centre - p;
        [
            delta.dot(self.forward.cross(Vec3::Y)),
            delta.y,
            delta.dot(self.forward),
        ]
    }
    fn ends(self) -> (Vec3, Vec3) {
        let [a, b] = self.target.height;
        (self.foot + Vec3::Y * a, self.foot + Vec3::Y * b)
    }
    // The minimum is on a triangle edge, on the plane below an end
    // cap, or where the segment crosses the triangle. For parallel
    // segments the first two cases cover a whole interval of minima.
    fn triangle(self, best: &mut Witness, [a, b, c]: [Vec3; 3]) {
        let (bottom, top) = self.ends();
        let lo = a.min(b).min(c);
        let hi = a.max(b).max(c);
        let margin = (lo - top).max(bottom - hi).max(Vec3::ZERO);
        if margin.length_squared() >= best.d2 {
            return;
        }
        let n = (b - a).cross(c - a);
        let n2 = n.length_squared();
        if n2 > 1e-22 {
            let da = n.dot(bottom - a);
            let db = n.dot(top - a);
            let t = if (da - db).abs() > f32::MIN_POSITIVE {
                (da / (da - db)).clamp(0., 1.)
            } else {
                0.
            };
            let axis = bottom.lerp(top, t);
            let point = axis - n * (n.dot(axis - a) / n2);
            if (b - a).cross(point - a).dot(n) >= 0.
                && (c - b).cross(point - b).dot(n) >= 0.
                && (a - c).cross(point - c).dot(n) >= 0.
            {
                best.test(point, axis);
                return;
            }
        }
        for (x, y) in [(a, b), (b, c), (c, a)] {
            let (point, axis) = self.target.closest(self.foot, x, y, 1.);
            best.test(point, axis);
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Pose {
    pub mesh_m: Mat4,
    pub tip_m: Vec3,
    pub butt_m: Vec3,
    pub edge: Option<Vec3>,
    pub double: bool,
    /// The marked sharp vector itself points inward in the fitted grip. Its opposite is still the spine.
    pub single_inner: bool,
}

struct Reading {
    t: f64,
    pose: Pose,
    close: Witness,
    gap: f32,
}

impl Reading {
    fn part(&self) -> (f32, &'static str) {
        let main = self.pose.tip_m - self.pose.butt_m;
        let k = (self.close.point - self.pose.butt_m).dot(main) / main.length_squared().max(1e-16);
        (
            k,
            if k >= 0.65 {
                "tip"
            } else if k <= 0.35 {
                "butt"
            } else {
                "shaft"
            },
        )
    }
    // Test the material velocity against the side that actually touched.
    // Project away draw along the blade, but reject a mostly axial thrust.
    fn edge_error(&self, direction: Vec3) -> Option<f32> {
        let axis = (self.pose.tip_m - self.pose.butt_m).try_normalize()?;
        let across = direction.reject_from_normalized(axis);
        if across.length() < 0.5 {
            return None;
        }
        let edge = self.pose.edge?.reject_from_normalized(axis).try_normalize()?;
        let face = match self.facing()? {
            "outer" => edge,
            "inner" if self.pose.double => -edge,
            "inner" if self.pose.single_inner => edge,
            _ => return None,
        };
        Some(face.angle_between(across).to_degrees())
    }

    // Geometric side toward the target, independent of the velocity of
    // the shaft. Do not infer a cutting edge for an unmarked blunt tool.
    fn facing(&self) -> Option<&'static str> {
        let axis = (self.pose.tip_m - self.pose.butt_m).try_normalize()?;
        let direction = (self.close.axis - self.close.point).try_normalize()?;
        let edge = self
            .pose
            .edge?
            .reject_from_normalized(axis)
            .try_normalize()?;
        if direction.dot(axis) > 0.8 {
            return Some("point");
        }
        let toward = direction.reject_from_normalized(axis).try_normalize()?;
        let d = edge.dot(toward);
        Some(if d > 0.5 {
            if self.pose.single_inner { "inner" } else { "outer" }
        } else if d >= -0.5 {
            "flat"
        } else if self.pose.double {
            "inner"
        } else {
            "back_spine"
        })
    }
}

impl super::surface::Surface {
    fn nearest(&self, cap: Capsule, pose: Pose, scratch: &mut Vec<Vec3>) -> Witness {
        scratch.clear();
        scratch.extend(
            self.vertices
                .iter()
                .map(|&x| pose.mesh_m.transform_point3(x)),
        );
        let mut best = Witness::empty();
        for &[a, b, c] in &self.faces {
            cap.triangle(&mut best, [scratch[a], scratch[b], scratch[c]]);
            if best.d2 <= 1e-18 {
                break;
            }
        }
        best
    }

    // Use the strip nearest the outer face, not the AABB centreline.
    // Work in world metres to account for arbitrary socket scale. Curved
    // blades may also cut behind this extreme. Expose the offset as data.
    fn striking_face(&self, x: &Reading, cap: Capsule) -> Option<Value> {
        let main = x.pose.tip_m - x.pose.butt_m;
        let axis = main.try_normalize()?;
        let mut edge = x.pose.edge?.reject_from_normalized(axis).try_normalize()?;
        let origin = x.pose.butt_m;
        let mut lo = f32::INFINITY;
        let mut hi = f32::NEG_INFINITY;
        let threshold = main.length() * 0.40;
        let mut near = Vec3::ZERO;
        let mut far = Vec3::ZERO;
        for &point in &self.vertices {
            let p = x.pose.mesh_m.transform_point3(point);
            if (p - origin).dot(axis) < threshold {
                continue;
            }
            let d = (p - origin).dot(edge);
            if d < lo {
                lo = d;
                near = p;
            }
            if d > hi {
                hi = d;
                far = p;
            }
        }
        let width = hi - lo;
        if width < 1e-5 || !width.is_finite() {
            return None;
        }
        let dir = x.close.axis - x.close.point;
        let reverse = x.pose.double && dir.dot(edge) < 0.;
        let support = if reverse {
            edge = -edge;
            near
        } else {
            far
        };
        let recess = (support - x.close.point).dot(edge);
        // For tied extreme vertices use their centre in the direction
        // across the blade. This keeps the steering independent of which
        // side of a symmetric bevel was indexed first.
        let across = axis.cross(edge);
        let centred = support - across * across.dot(support - origin);
        Some(json!({
            "edge_width_m":width,"edge_recess_m":recess,
            "edge_fraction":1.-recess/width,"opposite":reverse,
            "lead_to_axis_m":cap.to_axis(centred)
        }))
    }

    // Refine the first sampled entry, keeping a known exterior and
    // interior point. This is a sampled surface test, not swept volume CCD.
    pub(super) fn contact(
        &self,
        cap: Capsule,
        hit: f64,
        bounds: (f64, f64, f64),
        pose: impl Fn(f64) -> Pose,
        verified_stop: impl FnOnce(f64) -> Option<(f64, f64)>,
    ) -> Option<Value> {
        let (start, end, review_end) = bounds;
        if self.faces.is_empty() || self.faces.len() > 240_000 || start >= end {
            return None;
        }
        let mut scratch = Vec::with_capacity(self.vertices.len());
        let mut read = |t: f64| {
            let x = pose(t);
            let close = self.nearest(cap, x, &mut scratch);
            Reading {
                t,
                pose: x,
                close,
                gap: (close.d2.sqrt() - cap.target.radius).max(0.),
            }
        };
        let marker = read(hit);
        let mut low = read(start);
        if !marker.gap.is_finite() || !low.gap.is_finite() {
            return None;
        }
        let mut closest = (low.gap, low.t);
        let already = low.gap <= 1e-6;
        let mut first = None;
        if already {
            first = Some(read(start));
        }
        let mut count = 1usize;
        let mut sample_time = start;
        // Keep the intended contact as an exact sample even when the clip
        // frame rate is low. Subdivide faster travel and small targets.
        'spans: for until in [hit, end] {
            if already {
                break;
            }
            let spans = ((until - sample_time) * 60. - 1e-6).ceil().max(1.) as usize;
            let at = sample_time;
            for k in 1..=spans {
                let next = at + (until - at) * k as f64 / spans as f64;
                if next <= sample_time {
                    continue;
                }
                let p = pose(next);
                let travel = p
                    .tip_m
                    .distance(low.pose.tip_m)
                    .max(p.butt_m.distance(low.pose.butt_m));
                let parts = ((travel / (cap.target.radius * 0.38).clamp(0.004, 0.06)).ceil()
                    as usize)
                    .clamp(2, 24);
                for j in 1..=parts {
                    let t = sample_time + (next - sample_time) * (j as f64 / parts as f64);
                    // A full-clip scan can span thousands of frames. Do not
                    // turn an incomplete scan into a report of no contact.
                    if end - start > 0.201
                        && count.saturating_mul(self.vertices.len() + self.faces.len()) > 96_000_000
                    {
                        return None;
                    }
                    let high = read(t);
                    count += 1;
                    if high.gap < closest.0 {
                        closest = (high.gap, t);
                    }
                    if high.gap <= 1e-6 {
                        if first.is_none() {
                            let mut a = low.t;
                            let mut b = t;
                            for _ in 0..7 {
                                let mid = (a + b) * 0.5;
                                if read(mid).gap <= 1e-6 {
                                    b = mid;
                                } else {
                                    a = mid;
                                }
                                count += 1;
                            }
                            let at = read(b);
                            first = Some(at);
                        }
                        // Once inside, later samples cannot reduce a zero gap.
                        if closest.0 == 0. {
                            break 'spans;
                        }
                    }
                    low = high;
                }
                sample_time = next;
            }
        }
        let c = first.as_ref();
        let local = c.and_then(|x| {
            let mesh = x.pose.mesh_m;
            if mesh.determinant().abs() < 1e-19 {
                return None;
            }
            let point = mesh.inverse().transform_point3(x.close.point);
            point.is_finite().then_some(point)
        });
        // Follow a single piece of the mesh, including the time at which
        // it first enters the target. A sliding nearest point is not a
        // material point and its derivative has no physical meaning.
        let speed_at = |t: f64, point: Vec3| {
            let a = (t - 1. / 240.).max(start);
            let b = (t + 1. / 240.).min(end);
            let at = |at| pose(at).mesh_m.transform_point3(point);
            (at(b) - at(a)) / ((b - a) as f32).max(1e-6)
        };
        let velocity = local.zip(c).map(|(p, x)| speed_at(x.t, p));
        // Use the first contact as time zero. Signed projections keep a
        // one-frame spike, sudden stop or reversal from passing as a cut.
        let direction = velocity.filter(|_| !already).and_then(Vec3::try_normalize);
        let passage = c.zip(local).zip(direction);
        let hold = c.and_then(|x| verified_stop(x.t));
        let sustained = passage.and_then(|((x, p), d)| {
            let (a, b) = hold.unwrap_or((x.t, x.t));
            let entry = a.min(x.t);
            let projected = |t| (pose(t).mesh_m.transform_point3(p) - x.close.point).dot(d);
            // Keep the two original approach intervals. For a delayed freeze
            // also check the remaining approach to the stop, then two full
            // intervals from release. Never credit drift during the hold.
            let dt = 1. / 60.;
            if entry - 2. * dt < start || b + 2. * dt > review_end {
                return None;
            }
            let mut slowest = f32::INFINITY;
            let mut sample = |from: f64, to: f64| {
                let speed = (projected(to) - projected(from)) / (to - from) as f32;
                slowest = slowest.min(speed);
                speed.is_finite().then_some(())
            };
            sample(entry - 2. * dt, entry - dt)?;
            sample(entry - dt, entry)?;
            if a - entry > 1e-6 {
                sample(entry, a)?;
            }
            sample(b, b + dt)?;
            sample(b + dt, b + 2. * dt)?;
            Some(slowest)
        });
        let follow = passage.and_then(|((x, p), d)| {
            let point = |t| pose(t).mesh_m.transform_point3(p);
            let (a, b) = hold.unwrap_or((x.t, x.t));
            let t = x.t + 0.05 + (b - a.max(x.t));
            (t <= review_end).then(|| {
                let drift = if hold.is_some() { point(b) - point(a.max(x.t)) } else { Vec3::ZERO };
                (point(t) - x.close.point - drift).dot(d)
            })
        });
        let ratio = local.zip(velocity).and_then(|(p, v)| {
            let steps = ((end - start) * 60.).round().max(1.) as usize;
            let peak = (0..=steps)
                .map(|i| speed_at(start + (end - start) * i as f64 / steps as f64, p).length())
                .fold(v.length(), f32::max);
            (peak > 0.0001 && !already).then(|| v.length() / peak)
        });
        let closing = c.filter(|_| !already).and_then(|x| {
            let normal = (x.close.axis - x.close.point).try_normalize()?;
            Some(velocity?.dot(normal))
        });
        // Tracking the nearest triangle each frame can jump from blade
        // to handle. Carry the original material point through the catch.
        // The time origin is the marker, not the moment of first contact.
        let after_hit = c.zip(local).filter(|_| !already).map(|(x, material)| {
            let right = cap.forward.cross(Vec3::Y);
            [3, 6, 9, 15, 21]
                .into_iter()
                .filter_map(|frames| {
                    let delay = frames as f64 / 60.;
                    let at = hit + delay;
                    if at > review_end + 1e-6 || at < x.t {
                        return None;
                    }
                    let point = pose(at.min(review_end)).mesh_m.transform_point3(material);
                    let shift = point - x.close.point;
                    shift.is_finite().then(|| {
                        json!({
                            "offset_ms": frames * 1000 / 60,
                            "right_m":shift.dot(right), "up_m":shift.y,
                            "forward_m":shift.dot(cap.forward)
                        })
                    })
                })
                .collect::<Vec<_>>()
        });
        Some(json!({
            "after_hit": after_hit,
            "direction_ruf": direction.map(|d| [d.dot(cap.forward.cross(Vec3::Y)), d.y, d.dot(cap.forward)]),
            "edge_error_deg": c.zip(direction).and_then(|(x, d)| x.edge_error(d)),
            "sustained_m_s": sustained, "follow_m": follow,
            "any":c.is_some(), "first_s":c.map(|x|x.t),
            "first_offset_ms":c.map(|x|(x.t-hit)*1000.), "touching_at_start":already,
            "first_part":c.map(|x|x.part().1),"position_along_shaft":c.map(|x|x.part().0),
            "first_side":c.and_then(|x|x.facing()),"first_speed_m_s":velocity.map(Vec3::length),
            "closing_speed_m_s":closing, "speed_fraction_first":ratio,
            "first_at_speed":ratio.map(|r|r>=0.5),
            "first_local":local.map(|q|q.to_array()),"face":c.and_then(|x|self.striking_face(x,cap)),
            "first_to_axis_m":c.map(|x|cap.to_axis(x.close.point)),
            "tip_to_axis_at_hit_m":cap.to_axis(marker.pose.tip_m),
            "at_hit_gap_m":marker.gap,"min_gap_m":closest.0, "closest_s":closest.1,
            "samples":count,"window_s":[start,end],"first_point_m":c.map(|x|x.close.point.to_array()),
            "nearest_at_hit_m":marker.close.point.to_array()
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::attack::surface::Surface;

    fn goal(y0: f32, y1: f32, r: f32) -> Capsule {
        Capsule {
            foot: Vec3::ZERO,
            forward: Vec3::Z,
            target: Target {
                height: [y0, y1],
                radius: r,
                distance: 0.,
                angle: 0.,
            },
        }
    }

    #[test]
    fn inside_a_face_parallel_edges_and_degenerate_triangles() {
        let mut best = Witness::empty();
        let face = [
            Vec3::new(-2., 1., -2.),
            Vec3::new(2., 1., -2.),
            Vec3::new(0., 1., 2.),
        ];
        goal(0., 2., 0.).triangle(&mut best, face);
        assert!(best.d2 < 1e-12);
        let mut best = Witness::empty();
        goal(0., 0.5, 0.).triangle(&mut best, face);
        assert!((best.d2 - 0.25).abs() < 1e-6);
        let mut best = Witness::empty();
        let parallel = [
            Vec3::new(-2., -2., 0.2),
            Vec3::new(2., -2., 0.2),
            Vec3::new(0., 2., 0.2),
        ];
        goal(0., 1., 0.).triangle(&mut best, parallel);
        assert!((best.d2 - 0.04).abs() < 1e-6);
        let mut best = Witness::empty();
        goal(0., 1., 0.).triangle(&mut best, [Vec3::Y * 2.; 3]);
        assert!((best.d2 - 1.).abs() < 1e-6);
    }

    #[test]
    fn moving_flange_contacts_between_keys_while_the_shaft_is_outside() {
        let surface = Surface {
            vertices: vec![
                Vec3::new(0.3, 0., 0.9),
                Vec3::new(0.3, 1., 0.9),
                Vec3::new(0.3, 0.5, 1.1),
            ],
            faces: vec![[0, 1, 2]],
            floor: 0.,
        };
        let cap = goal(0.5, 0.5, 0.01);
        let pose = |t: f64| {
            let origin = Vec3::new(-0.3, 0., -1. + (t as f32 - 0.51) * 12.);
            Pose {
                mesh_m: Mat4::from_translation(origin),
                tip_m: origin + Vec3::Z,
                butt_m: origin,
                edge: None,
                double: false,
                single_inner: false,
            }
        };
        let r = surface.contact(cap, 0.5, (0.4, 0.6, 0.65), pose, |_| None).unwrap();
        let trail = r["after_hit"].as_array().unwrap();
        assert_eq!(trail.len(), 3);
        for (i, point) in trail.iter().enumerate() {
            assert_eq!(point["offset_ms"], (i + 1) * 50);
            assert!(point["right_m"].as_f64().unwrap().abs() < 1e-5);
            assert!(point["up_m"].as_f64().unwrap().abs() < 1e-5);
            let expected = (0.5 + (i + 1) as f64 * 0.05 - r["first_s"].as_f64().unwrap()) * 12.;
            assert!((point["forward_m"].as_f64().unwrap() - expected).abs() < 0.0001);
        }
        // A point moved by a rotated prop stays on the original piece
        // of the mesh even when a different point is nearer the target.
        let swing = |time: f64| {
            let mut p = pose(time);
            if time > 0.6 {
                p.mesh_m = Mat4::from_rotation_y(std::f32::consts::FRAC_PI_2) * p.mesh_m;
            }
            p
        };
        let moved = surface.contact(cap, 0.5, (0.4, 0.6, 0.85), swing, |_| None).unwrap();
        assert_eq!(moved["after_hit"].as_array().unwrap().len(), 5);
        assert!(moved["after_hit"][2]["right_m"].as_f64().unwrap() < -1.);
        assert!(moved["after_hit"][2]["forward_m"].as_f64().unwrap().abs() < 0.02);
        assert_eq!(r["any"], true);
        assert_eq!(r["first_part"], "tip");
        assert!((r["first_s"].as_f64().unwrap() - 0.50083333).abs() < 0.0001);
        assert!((r["first_speed_m_s"].as_f64().unwrap() - 12.).abs() < 0.005);
        assert!((r["closing_speed_m_s"].as_f64().unwrap() - 12.).abs() < 0.005);
        assert!(r["at_hit_gap_m"].as_f64().unwrap() > 0.009);
        let overlap = surface.contact(cap, 0.51, (0.51, 0.53, 0.71), pose, |_| None).unwrap();
        assert!(overlap["after_hit"].is_null());
        assert!(overlap["sustained_m_s"].is_null());
        assert!(overlap["follow_m"].is_null());
        assert_eq!(overlap["touching_at_start"], true);
        assert!(overlap["closing_speed_m_s"].is_null());
        assert!(r["first_side"].is_null());
        let late = surface.contact(cap, 0.55, (0.54, 0.6, 0.9), pose, |_| None).unwrap();
        assert!(late["after_hit"].is_null());
        assert_eq!(late["any"], false);
        assert!(late["first_s"].is_null());
    }

    #[test]
    fn slash_uses_first_entry_not_marker_and_rejects_a_single_fast_step() {
        let blade = Surface {
            vertices: vec![Vec3::Y * 0.5, Vec3::Y, Vec3::new(0., 0.75, -0.05)],
            faces: vec![[0, 1, 2]],
            floor: 0.,
        };
        let cap = goal(0.75, 0.75, 0.1);
        let measure = |spike: bool, end: f64| {
            blade.contact(cap, 0.6, (0., end, end), |t| {
                let dt = if spike { (t - 0.3).clamp(-0.008, 0.008) } else { t - 0.3 };
                let origin = Vec3::Z * (12. * dt as f32 - 0.1);
                Pose {
                    mesh_m: Mat4::from_translation(origin),
                    tip_m: origin + Vec3::Y,
                    butt_m: origin,
                    edge: Some(Vec3::Z),
                    double: false,
                    single_inner: false,
                }
            }, |_| None).unwrap()
        };
        let steady = measure(false, 1.);
        assert_eq!(steady["first_side"], "outer");
        assert!((steady["first_s"].as_f64().unwrap() - 0.3).abs() < 0.001);
        assert!(steady["edge_error_deg"].as_f64().unwrap() < 0.1);
        assert!(steady["direction_ruf"][2].as_f64().unwrap() > 0.999);
        assert!((steady["sustained_m_s"].as_f64().unwrap() - 12.).abs() < 0.01);
        assert!((steady["follow_m"].as_f64().unwrap() - 0.6).abs() < 0.001);
        let spike = measure(true, 1.);
        assert!(spike["first_speed_m_s"].as_f64().unwrap() > 11.9);
        assert!(spike["sustained_m_s"].as_f64().unwrap().abs() < 0.001);
    }

    #[test]
    fn a_wide_head_distinguishes_the_handle_from_the_beak_at_the_same_height() {
        let surface = Surface {
            vertices: vec![
                Vec3::new(-0.15, 0.73, 0.),
                Vec3::new(0.35, 0.73, 0.0),
                Vec3::new(0., 0.8, 0.),
            ],
            faces: vec![[0, 1, 2]],
            floor: 0.,
        };
        let cap = goal(0.7, 0.9, 0.1);
        let mut x = Reading {
            t: 0.4,
            pose: Pose {
                mesh_m: Mat4::IDENTITY,
                tip_m: Vec3::Y,
                butt_m: Vec3::ZERO,
                edge: Some(Vec3::X),
                double: false,
                single_inner: false,
            },
            close: Witness {
                point: Vec3::new(0., 0.73, 0.),
                axis: Vec3::new(0.3, 0.73, 0.),
                d2: 0.09,
            },
            gap: 0.,
        };
        let part = x.part();
        let handle = surface.striking_face(&x, cap).unwrap();
        x.close.point.x = 0.35;
        let beak = surface.striking_face(&x, cap).unwrap();
        assert_eq!(part, x.part());
        assert!(handle["edge_fraction"].as_f64().unwrap() < 0.4);
        assert_eq!(beak["edge_fraction"], 1.);
        x.pose.edge = None;
        assert!(surface.striking_face(&x, cap).is_none());
    }
    #[test]
    fn flat_back_and_tip_are_distinct_from_the_cutting_side() {
        let mut sample = Reading {
            t: 0.,
            pose: Pose {
                mesh_m: Mat4::IDENTITY,
                tip_m: Vec3::Y,
                butt_m: Vec3::ZERO,
                edge: Some(Vec3::X),
                double: false,
                single_inner: false,
            },
            close: Witness {
                point: Vec3::ZERO,
                axis: Vec3::X,
                d2: 1.,
            },
            gap: 0.,
        };
        for (axis, expected) in [
            (Vec3::X, "outer"),
            (Vec3::Z, "flat"),
            (-Vec3::X, "back_spine"),
            (Vec3::Y, "point"),
        ] {
            sample.close.axis = axis;
            assert_eq!(sample.facing(), Some(expected));
        }
        sample.close.axis = -Vec3::X;
        sample.pose.single_inner = true;
        assert_eq!(sample.facing(), Some("back_spine"));
        assert_eq!(sample.edge_error(-Vec3::X), None);
        sample.close.axis = Vec3::X;
        assert_eq!(sample.facing(), Some("inner"));
        assert!(sample.edge_error(Vec3::X).unwrap() < 0.1);
        assert!(sample.edge_error(-Vec3::X).unwrap() > 179.);
        sample.pose.single_inner = false;
        sample.close.axis = -Vec3::X;
        sample.pose.double = true;
        assert_eq!(sample.facing(), Some("inner"));
        assert!(sample.edge_error(-Vec3::X).unwrap() < 0.1);
        assert!(sample.edge_error(Vec3::X).unwrap() > 179.);
        assert!(sample.edge_error(Vec3::Y).is_none());
    }
}
