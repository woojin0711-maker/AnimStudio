//! Find a continuous elbow path for a held implement. Hand position comes from
//! IK. The remaining degree of freedom is an orbit of the elbow about the
//! shoulder-to-grip axis. Pick the orbit and forearm rotation together, so the
//! wrist need not spin to keep an edge facing the direction of travel.
use crate::compose::{blur, smoothstep, Weapon};
use crate::pose_tools::set_world_rotation;
use crate::skeleton::{Skeleton, Transform};
use glam::{Mat3, Quat, Vec2, Vec3};
use std::f32::consts::TAU;

const N: usize = 48;

/// Carry the initial bend plane with the chest (free arm) or foot (leg).
/// This avoids a cancelling elbow pole and lets a planted thigh shed hip
/// rotation instead of passing that roll to the knee and ankle.
pub(crate) struct Hinge {
    bones: [usize; 3],
    lengths: Vec2,
    along: Vec3,
    normal: Vec3,
    initial_bend: f32,
    roll: f32,
    upper: Quat,
    lower: Quat,
}

impl Hinge {
    pub fn bind(
        world: &[glam::Mat4],
        rest: &[glam::Mat4],
        bones: [usize; 3],
        bend_toward: Vec3,
        rest_bend: Vec3,
    ) -> Option<Self> {
        let [a, b, c] = bones;
        let pv = |i: usize| world[i].w_axis.truncate();
        let rot = |i: usize| world[i].to_scale_rotation_translation().1;
        let upper = pv(b) - pv(a);
        let lower = pv(c) - pv(b);
        let lengths = Vec2::new(upper.length(), lower.length());
        let along = (upper + lower).try_normalize()?;
        let (u, f) = (upper.try_normalize()?, lower.try_normalize()?);
        let cross = u.cross(f);
        let normal = if cross.length_squared() > 1e-7 {
            cross.normalize()
        } else {
            bend_toward.cross(along).try_normalize()?
        };
        // A few degrees of lateral offset in an almost straight imported
        // limb do not reliably indicate the hinge axis. When it folds more,
        // ease the upper segment's roll toward the anatomical plane. Keep
        // the authored roll at the start, and leave bent poses alone.
        let initial_bend = u.angle_between(f);
        let rest_upper = rest[b].w_axis.truncate() - rest[a].w_axis.truncate();
        let basis = rot(a) * rest[a].to_scale_rotation_translation().1.inverse();
        let reference = (basis * rest_bend.cross(rest_upper))
            .reject_from_normalized(u)
            .normalize_or(normal);
        let tilt = u.dot(reference.cross(normal)).atan2(reference.dot(normal));
        let roll = tilt
            * smoothstep((24. - initial_bend.to_degrees()) / 10.)
            * smoothstep((60. - tilt.abs().to_degrees()) / 20.);
        Some(Self {
            bones,
            lengths,
            along,
            normal,
            initial_bend,
            roll,
            upper: frame(u, normal).inverse() * rot(a),
            lower: frame(f, normal).inverse() * rot(b),
        })
    }

    fn plane(&self, body: Quat, along: Vec3) -> Option<Vec3> {
        let start = body * self.along;
        if start.dot(along) < -0.999 {
            return None;
        }
        (Quat::from_rotation_arc(start, along) * (body * self.normal))
            .reject_from_normalized(along)
            .try_normalize()
    }

    pub fn bend_direction(&self, body: Quat, target: Vec3) -> Option<Vec3> {
        let along = target.try_normalize()?;
        Some(along.cross(self.plane(body, along)?))
    }

    pub fn place(&self, skel: &Skeleton, pose: &mut [Transform], body: Quat, target: Vec3) -> bool {
        let Some(along) = target.try_normalize() else {
            return false;
        };
        let Some(normal) = self.plane(body, along) else {
            return false;
        };
        let outward = along.cross(normal);
        let (a, b) = (self.lengths.x, self.lengths.y);
        let d = target
            .length()
            .clamp((a - b).abs().max(1e-6), (a + b).max(1e-6));
        let cos = ((a * a + d * d - b * b) / (2. * a * d)).clamp(-1., 1.);
        let upper = along * cos + outward * (1. - cos * cos).sqrt();
        let lower = (along * d - upper * a).normalize_or(along);
        let [u, f, _] = self.bones;
        let bend = upper.angle_between(lower);
        let roll = self.roll * smoothstep((bend - self.initial_bend).to_degrees() / 55.);
        set_world_rotation(
            skel,
            pose,
            u,
            (Quat::from_axis_angle(upper, roll) * frame(upper, normal) * self.upper).normalize(),
        );
        set_world_rotation(
            skel,
            pose,
            f,
            (frame(lower, normal) * self.lower).normalize(),
        );
        true
    }
}

fn frame(x: Vec3, z: Vec3) -> Quat {
    Quat::from_mat3(&Mat3::from_cols(x, z.cross(x), z)).normalize()
}

struct Bind {
    upper: Quat,
    lower: Quat,
    hand: Quat,
    shaft: Vec3,
    edge: Option<Vec3>,
}
struct Orbit {
    along: Vec3,
    zero: Vec3,
    preferred: Vec3,
    upper: Vec2,
    lower: Vec2,
    axis: Vec3,
    tangent: Vec3,
    weight: f32,
}

#[derive(Clone, Copy)]
struct Fit {
    upper: Quat,
    lower: Quat,
    hand: Quat,
    twist: f32,
    cost: f32,
}

// Limit the wrist swing after removing pronation. A soft knee leaves
// small corrections alone and lets an unreachable direction yield.
fn soft(a: f32, free: f32, limit: f32) -> f32 {
    if a.abs() <= free {
        return a;
    }
    let span = limit - free;
    a.signum() * (free + span * ((a.abs() - free) / span).tanh())
}

impl Orbit {
    fn fit(&self, bind: &Bind, angle: f32, override_roll: Option<f32>) -> Fit {
        let pole = Quat::from_axis_angle(self.along, angle) * self.zero;
        let normal = pole.cross(self.along).normalize();
        // x and y store cos and sin of the angle against the reach axis.
        let u = self.along * self.upper.x + pole * self.upper.y;
        let f = self.along * self.lower.x - pole * self.lower.y;
        let upper = frame(u, normal) * bind.upper;
        let lower = frame(f, normal);
        let neutral = lower * bind.hand;
        let projected = (neutral * bind.shaft).reject_from_normalized(f);
        let goal = self.axis.reject_from_normalized(f);
        let want = f.dot(projected.cross(goal)).atan2(projected.dot(goal));
        let strength = smoothstep(projected.length() * goal.length() / 0.12);
        let twist = override_roll.unwrap_or_else(|| soft(want * strength, 0.9, 1.36));
        let rolled = Quat::from_axis_angle(f, twist) * neutral;
        let shaft = (rolled * bind.shaft).normalize();
        let swing = Quat::from_rotation_arc(shaft, self.axis);
        let bend = shaft.angle_between(self.axis);
        let give = soft(bend, 0.32, crate::compose::WRIST);
        let correction = Quat::IDENTITY.slerp(swing, give / bend.max(1e-6));
        // Only the swing uses the wrist's bend budget. When the shaft
        // is oblique, part of the angular correction is also pronation.
        let (bend_q, _) = crate::twist::swing_twist_decompose(correction, f);
        let actual = twist + crate::twist::signed_twist(correction, f);
        let total = soft(actual, 1.16, 1.39);
        let hand = (bend_q * Quat::from_axis_angle(f, total) * neutral).normalize();
        let off = bind
            .edge
            .map_or(0., |e| 1. - (hand * e).dot(self.tangent).clamp(-1., 1.));
        let cost = 0.16 * (1. - pole.dot(self.preferred))
            + 0.6 * pole.y.max(0.).powi(2)
            + 0.06 * twist.powi(2)
            + 0.60 * give.powi(2)
            + (7. + 24. * self.weight) * (hand * bind.shaft).distance_squared(self.axis)
            + 7. * self.weight * off;
        Fit {
            upper,
            lower: Quat::from_axis_angle(f, 0.48 * total) * lower * bind.lower,
            hand,
            twist,
            cost,
        }
    }
}

pub(crate) struct Grip<'a> {
    pub bones: [usize; 3],
    pub weapon: &'a Weapon,
    pub blade: Vec3,
    pub end: Vec3,
    pub cut: Option<&'a str>,
    pub hit: f32,
    pub fps: f32,
    pub hold_end: bool,
    pub blend_s: Option<[f32; 2]>,
}

impl Grip<'_> {
    pub fn solve(&self, skel: &Skeleton, poses: &mut [Vec<Transform>], aim: &[Vec3]) -> bool {
        let [upper, lower, hand] = self.bones;
        if poses.len() < 3 || poses.len() != aim.len() {
            return false;
        }
        let rest = skel.rest_pose();
        let bind = skel.compute_world_matrices(&rest);
        let at = |b: usize| bind[b].w_axis.truncate();
        let rot = |b: usize| bind[b].to_scale_rotation_translation().1;
        let Some(u0) = (at(lower) - at(upper)).try_normalize() else {
            return false;
        };
        let Some(f0) = (at(hand) - at(lower)).try_normalize() else {
            return false;
        };
        let forward = crate::pose_tools::character_forward(skel, &rest);
        let Some(normal) = u0
            .cross(forward)
            .try_normalize()
            .or_else(|| u0.cross(f0).try_normalize())
        else {
            return false;
        };
        let from_upper = frame(u0, normal).inverse();
        let from_fore = from_upper * Quat::from_rotation_arc(f0, u0);
        let edge = self
            .cut
            .and(self.weapon.edge)
            .and_then(|v| v.reject_from_normalized(self.blade).try_normalize());
        let mut neutral = Bind {
            upper: from_upper * rot(upper),
            lower: from_fore * rot(lower),
            hand: from_fore * rot(hand),
            shaft: self.blade,
            edge,
        };
        let mut orbits: Vec<Orbit> = Vec::with_capacity(poses.len());
        let mut tips = Vec::with_capacity(poses.len());
        for (p, &axis) in poses.iter().zip(aim) {
            let w = skel.compute_world_matrices(p);
            let at = |b: usize| w[b].w_axis.truncate();
            let Some(along) = (at(hand) - at(upper)).try_normalize() else {
                return false;
            };
            let u = (at(lower) - at(upper)).normalize_or(along);
            let f = (at(hand) - at(lower)).normalize_or(along);
            let out = u.reject_from_normalized(along);
            let pole = out.normalize_or(along.any_orthonormal_vector());
            let zero = orbits.last().map_or(pole, |prev| {
                let spin = Quat::from_rotation_arc(prev.along, along);
                (spin * prev.zero)
                    .reject_from_normalized(along)
                    .normalize_or(pole)
            });
            let distance = w[hand]
                .transform_vector3(self.weapon.tip - self.weapon.butt)
                .length();
            let reach = distance * self.end.dot(self.blade)
                / self.weapon.tip.distance(self.weapon.butt).max(1e-6);
            tips.push(at(hand) + axis * reach);
            orbits.push(Orbit {
                along,
                zero,
                preferred: pole * smoothstep(out.length() / 0.15),
                upper: Vec2::new(u.dot(along), out.length()),
                lower: Vec2::new(f.dot(along), f.cross(along).length()),
                axis,
                tangent: Vec3::ZERO,
                weight: 0.,
            });
        }
        // Select a side of a double-edged blade once, across the entire cut.
        let len = poses.len();
        let mut side = 0.;
        let mut peak = 1e-6_f32;
        for (i, o) in orbits.iter_mut().enumerate() {
            let moved = tips[(i + 1).min(len - 1)] - tips[i.saturating_sub(1)];
            let across = moved.reject_from_normalized(o.axis);
            let near = smoothstep((0.35 - (i as f32 / self.fps - self.hit).abs()) / 0.16);
            o.tangent = across.normalize_or_zero();
            o.weight = near * across.length();
            peak = peak.max(o.weight);
            side += o.weight * o.tangent.dot(o.along);
        }
        if self.weapon.double_edged
            && (self.cut == Some("inner") || (self.cut == Some("auto") && side < 0.))
        {
            neutral.edge = edge.map(|e| -e);
        }
        for o in &mut orbits {
            o.weight = smoothstep(o.weight / (0.55 * peak));
        }

        // A globally continuous path avoids "choose the nearest pose this
        // frame" flips at full extension. Transport the orbit origin along
        // the reach path, so the angular step is relative to the moving arm.
        let mut prev = [0.; N];
        let mut prev_roll = [0.; N];
        let mut via = Vec::with_capacity(len);
        let step = TAU / N as f32;
        let cost_scale = (self.fps / 60.).powi(2);
        let mut best = 0;
        for (i, o) in orbits.iter().enumerate() {
            let mut now = [0.; N];
            let mut rolls = [0.; N];
            let mut parent = [0_u8; N];
            for j in 0..N {
                let fit = o.fit(&neutral, j as f32 * step, None);
                rolls[j] = fit.twist;
                let mut low = f32::INFINITY;
                for k in 0..N {
                    let d = j.abs_diff(k);
                    let da = d.min(N - d) as f32 * step;
                    let v = prev[k]
                        + cost_scale * (4. * da * da + 4. * (prev_roll[k] - fit.twist).powi(2));
                    if v < low {
                        low = v;
                        parent[j] = k as u8;
                    }
                }
                let anchor = if i == 0 || (self.hold_end && i + 1 == len) {
                    6.
                } else {
                    0.
                };
                now[j] = low
                    + fit.cost
                    + anchor
                        * (1.
                            - (Quat::from_axis_angle(o.along, j as f32 * step) * o.zero)
                                .dot(o.preferred));
                if j == 0 || now[j] < now[best] {
                    best = j;
                }
            }
            prev = now;
            prev_roll = rolls;
            via.push(parent);
        }
        let mut angles = vec![0.; len];
        let mut twists = vec![0.; len];
        for i in (0..len).rev() {
            let mut a = best as f32 * step;
            if i + 1 < len {
                a -= TAU * ((a - angles[i + 1]) / TAU).round();
            }
            angles[i] = a;
            twists[i] = orbits[i].fit(&neutral, a, None).twist;
            best = via[i][best] as usize;
        }
        let angles = blur(&angles, 0.027 * self.fps);
        let twists = blur(&twists, 0.026 * self.fps);
        // An explicit end pose is an anchor. With no such pose the last
        // key can be a new guard: fading out the grip would unwind the
        // wrist even while the weapon is supposed to hold still.
        // The lead-in and the return can be very different lengths. Fade
        // the arm into each fixed guard independently. Old plans keep the
        // original symmetric envelope, including its exact floating values.
        let fade_frames = (0.175 * self.fps).min(0.07 * (len - 1) as f32);
        let [lead, tail] = self
            .blend_s
            .map(|s| s.map(|seconds| seconds * self.fps))
            .unwrap_or([fade_frames; 2]);
        for i in 1..len - usize::from(self.hold_end) {
            let o = &orbits[i];
            let fit = o.fit(&neutral, angles[i], Some(twists[i]));
            let p = &mut poses[i];
            let mut ratio = i as f32 / lead;
            if self.hold_end {
                ratio = ratio.min((len - 1 - i) as f32 / tail);
            }
            let fade = smoothstep(ratio);
            let previous = self.bones.map(|b| p[b].rotation);
            for (b, q) in self.bones.into_iter().zip([fit.upper, fit.lower, fit.hand]) {
                set_world_rotation(skel, p, b, q.normalize());
            }
            for (b, q) in self.bones.into_iter().zip(previous) {
                p[b].rotation = q.slerp(p[b].rotation, fade).normalize();
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ik::tests::humanoid_skeleton;

    #[test]
    fn transported_knee_keeps_the_ankle_and_neutral_pose() {
        let skel = humanoid_skeleton();
        let [hip, knee, ankle] =
            ["thigh_r", "calf_r", "foot_r"].map(|n| skel.find_bone_by_name(n).unwrap());
        let pose = skel.rest_pose();
        let w = skel.compute_world_matrices(&pose);
        let v = |i: usize| w[i].w_axis.truncate();
        let limb = Hinge::bind(&w, &w, [hip, knee, ankle], Vec3::Z, Vec3::Z).unwrap();
        let start = v(ankle) - v(hip);
        let mut solved = pose.clone();
        assert!(limb.place(&skel, &mut solved, Quat::IDENTITY, start));
        for b in [hip, knee] {
            assert!(solved[b].rotation.dot(pose[b].rotation).abs() > 0.99999);
        }
        for degrees in [-45_f32, 0., 45.] {
            let q = Quat::from_rotation_y(degrees.to_radians());
            let goal = 0.8 * start;
            let mut bent = pose.clone();
            assert!(limb.place(&skel, &mut bent, q, goal));
            let world = skel.compute_world_matrices(&bent);
            let point = |i: usize| world[i].w_axis.truncate();
            assert!((point(ankle) - point(hip) - goal).length() < 1e-5);
            let outward = (point(knee) - point(hip))
                .reject_from_normalized(goal.normalize())
                .normalize();
            assert!(outward.dot(q * Vec3::Z) > 0.999);
        }
        let mut unchanged = pose.clone();
        assert!(!limb.place(&skel, &mut unchanged, Quat::IDENTITY, Vec3::ZERO));
        assert!(!limb.place(&skel, &mut unchanged, Quat::IDENTITY, -start));
        assert_eq!(unchanged[hip].rotation, pose[hip].rotation);
    }

    #[test]
    fn a_straight_limb_bends_toward_the_chosen_pole() {
        let m = [0., -0.4, -0.85].map(|d| glam::Mat4::from_translation(Vec3::Y * d));
        for guide in [Vec3::Z, -Vec3::Z] {
            let joint = Hinge::bind(&m, &m, [0, 1, 2], guide, guide).unwrap();
            let dir = joint.bend_direction(Quat::IDENTITY, Vec3::NEG_Y).unwrap();
            assert!((dir - guide).length() < 1e-5);
        }
    }
}
