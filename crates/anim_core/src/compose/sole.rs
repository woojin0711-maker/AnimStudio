//! A toe joint can be stationary while a boot extending past it buries
//! its tip. Measure the support surface, in the starting pose, once per
//! search. A foot and a partially flattened toe have different pitches.
use crate::mesh::{Model, SkinnedVertex};
use crate::motion_ops::bone_for_role;
use crate::skeleton::Transform;
use glam::{Mat4, Vec3, Vec4};

pub(crate) struct Soles([Option<Sole>; 2]);

struct Sole {
    // Heights and forward distances, relative to the toe pivot. The two
    // pairs already contain their skin weights, so mixed vertices work too.
    points: Vec<Vec4>,
    level: f32,
    length: f32,
}

fn project(
    v: &SkinnedVertex,
    bones: [usize; 2],
    skin: [Mat4; 2],
    pivot: Vec3,
    forward: Vec3,
) -> Option<Vec4> {
    let mut weights = [0.; 2];
    for (&j, &w) in v.joints.iter().zip(&v.weights) {
        if w > 0. {
            weights[bones.iter().position(|&b| b == j as usize)?] += w;
        }
    }
    if (weights[0] + weights[1] - 1.).abs() > 0.001 {
        return None;
    }
    let mut point = Vec4::ZERO;
    for i in 0..2 {
        if weights[i] > 0. {
            let p = (skin[i].transform_point3(Vec3::from_array(v.position)) - pivot) * weights[i];
            point[2 * i] = p.y;
            point[2 * i + 1] = -forward.dot(p);
        }
    }
    point.is_finite().then_some(point)
}

impl Soles {
    pub(crate) fn read(model: &Model, start: &[Transform]) -> Self {
        let skel = &model.skeleton;
        let w = skel.compute_world_matrices(start);
        Self(["L", "R"].map(|side| {
            let foot = bone_for_role(skel, &format!("Foot_{side}"))?;
            let toe = bone_for_role(skel, &format!("Toe_{side}"))?;
            let pivot = w[toe].w_axis.truncate();
            let span = super::flat(pivot - w[foot].w_axis.truncate());
            let forward = span.try_normalize()?;
            let skin = [foot, toe].map(|b| w[b] * skel.bones[b].inverse_bind);
            let points: Vec<_> = model
                .primitives
                .iter()
                .flat_map(|p| &p.vertices)
                .filter_map(|v| project(v, [foot, toe], skin, pivot, forward))
                .collect();
            let level = points.iter().map(|p| p.x + p.z).reduce(f32::min)?;
            // Missing sole geometry (e.g. only a shin guard) is not ground.
            (level <= 0. && points.len() >= 3).then_some(Sole {
                points,
                level,
                length: span.length(),
            })
        }))
    }

    pub(super) fn apply(
        &self,
        side: usize,
        path: &mut [super::FootFrame],
        flat: &[f32],
        leg_length: f32,
    ) -> Option<f32> {
        let sole = self.0[side].as_ref()?;
        // No sparse approximation on very dense meshes or long clips.
        if sole.points.len().saturating_mul(path.len()) > 24_000_000 {
            return None;
        }
        let mut peak = 0_f32;
        for (foot, &flatten) in path.iter_mut().zip(flat) {
            let lift = sole.lift(foot.heel, flatten).min(0.16 * leg_length);
            foot.ball.y += lift;
            peak = peak.max(lift);
        }
        Some(peak)
    }
}

impl Sole {
    fn lift(&self, heel: f32, flatten: f32) -> f32 {
        if heel.abs() < 1e-5 {
            return 0.;
        }
        let pitch = heel.to_radians();
        let toe = if heel > 0. {
            pitch * (1. - flatten)
        } else {
            pitch
        };
        let (s, c) = pitch.sin_cos();
        let (st, ct) = toe.sin_cos();
        let axis = Vec4::new(c, s, ct, st);
        let low = self
            .points
            .iter()
            .map(|p| p.dot(axis))
            .fold(f32::INFINITY, f32::min);
        // The ankle solver already lifts the toes on a heel-first landing.
        let existing = (-s).max(0.) * self.length * 1.25;
        (self.level - low - existing).max(0.)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_rigid_boot_rolls_higher_than_a_flexible_toe() {
        let boot = |share: f32| Sole {
            points: vec![Vec4::new(
                -0.04 * share,
                -0.12 * share,
                -0.04 * (1. - share),
                -0.12 * (1. - share),
            )],
            level: -0.04,
            length: 0.18,
        };
        assert_eq!(boot(1.).lift(0., 1.), 0.);
        assert_eq!(boot(0.).lift(30., 1.), 0.);
        let rise = boot(1.).lift(30., 1.);
        assert!((rise - 0.05464).abs() < 1e-5);
        assert!((boot(0.5).lift(30., 1.) - rise * 0.5).abs() < 1e-5);
        assert!((boot(0.).lift(30., 0.) - rise).abs() < 1e-5);
        assert_eq!(boot(1.).lift(-12., 1.), 0.);
    }

    #[test]
    fn contact_is_measured_after_skinning_and_excludes_other_bones() {
        let mut v = SkinnedVertex {
            position: [0.2, 0.3, 0.2],
            normal: [0.; 3],
            uv: [0.; 2],
            joints: [2, 3, 0, 0],
            weights: [0.75, 0.25, 0., 0.],
        };
        let sample = |v: &SkinnedVertex| {
            project(
                v,
                [2, 3],
                [Mat4::from_translation(Vec3::Y), Mat4::IDENTITY],
                Vec3::new(0., 1.4, 0.1),
                Vec3::Z,
            )
        };
        let want = Vec4::new(-0.075, -0.075, -0.275, -0.025);
        assert!((sample(&v).unwrap() - want).length() < 1e-5);
        v.joints[1] = 4;
        assert!(sample(&v).is_none());
    }
}
