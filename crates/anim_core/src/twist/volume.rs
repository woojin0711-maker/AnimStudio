//! Fit a bounded radial scale on leaf helpers to the viewport dual-quaternion positions.
//! No changes to bind matrices, weights, joint positions, or the source stack.
use super::*;
use crate::mesh::{Model, SkinnedVertex};
use glam::Mat4;

pub(super) struct Fit<'a> {
    axes: Vec<Vec3>,
    vertices: Vec<&'a SkinnedVertex>,
    changed: Vec<bool>,
}

impl<'a> Fit<'a> {
    pub fn new(model: &'a Model, stack: &LayerStack, bindings: &[TwistBinding]) -> Self {
        let bones = &model.skeleton.bones;
        let mut axes = vec![Vec3::ZERO; bones.len()];
        for b in bindings {
            let i = b.twist_bone;
            let authored = |c: &Clip| {
                c.tracks.iter().any(|t| {
                    t.bone_index == i
                        && (t.scales.len() > 1
                            || t.scales
                                .iter()
                                .any(|(_, s)| s.distance(bones[i].rest_local.scale) > 1e-5))
                })
            };
            if bones.iter().any(|c| c.parent == Some(i))
                || authored(&stack.base)
                || stack.layers.iter().any(|l| {
                    l.enabled
                        && l.clip
                            .tracks
                            .iter()
                            .any(|t| t.bone_index == i && !t.scales.is_empty())
                })
            {
                continue;
            }
            // Local diagonal scale cannot represent an arbitrarily tilted cylinder.
            for axis in [Vec3::X, Vec3::Y, Vec3::Z] {
                if axis.dot(b.twist_local_axis).abs() > 0.995 {
                    axes[i] = Vec3::ONE - axis;
                }
            }
        }
        let vertices = model
            .primitives
            .iter()
            .flat_map(|p| &p.vertices)
            .filter(|v| {
                v.weights.iter().all(|w| *w >= 0.0)
                    && (v.weights.iter().sum::<f32>() - 1.0).abs() < 1e-4
                    && v.joints.iter().all(|&j| (j as usize) < bones.len())
                    && v.joints
                        .iter()
                        .zip(v.weights)
                        .any(|(&j, w)| w > 0.0 && axes[j as usize] != Vec3::ZERO)
            })
            .collect();
        Self {
            axes,
            vertices,
            changed: vec![false; bones.len()],
        }
    }

    pub fn count(&self) -> usize {
        self.changed.iter().filter(|&&x| x).count()
    }

    pub fn apply(&mut self, skeleton: &Skeleton, pose: &mut [Transform]) {
        if self.vertices.is_empty() {
            return;
        }
        let world = skeleton.compute_world_matrices(pose);
        let skin: Vec<_> = world
            .iter()
            .zip(&skeleton.bones)
            .map(|(w, b)| *w * b.inverse_bind)
            .collect();
        let dq: Vec<_> = skin.iter().map(|m| rigid_dq(*m)).collect();
        let mut sums = vec![(0.0, 0.0); pose.len()];
        for &v in &self.vertices {
            let p = Vec3::from_array(v.position);
            let joints = v.joints.map(|j| j as usize);
            let mut real = Quat::IDENTITY * 0.0;
            let mut dual = real;
            let mut linear = Vec3::ZERO;
            let mut total = 0.0;
            let reference = dq[joints[0]].map_or(Quat::IDENTITY, |pair| pair.0);
            let mut rigid = true;
            for (j, w) in joints.into_iter().zip(v.weights) {
                if w == 0.0 {
                    continue;
                }
                if self.axes[j] != Vec3::ZERO {
                    total += w;
                }
                linear += skin[j].transform_point3(p) * w;
                if let Some((r, d)) = dq[j] {
                    let signed = if reference.dot(r) < 0.0 { -w } else { w };
                    real = real + r * signed;
                    dual = dual + d * signed;
                } else {
                    rigid = false;
                }
            }
            let error = if rigid && real.length_squared() > 1e-8 {
                let inv = real.length().recip();
                let q = real * inv;
                q * p + ((dual * inv) * q.conjugate()).xyz() * 2.0 - linear
            } else {
                Vec3::ZERO
            };
            // Weighted Cauchy bound on squared displacement keeps the simultaneous
            // diagonal least-squares step conservative when several helpers overlap.
            for (j, w) in joints.into_iter().zip(v.weights) {
                if self.axes[j] == Vec3::ZERO || w == 0.0 {
                    continue;
                }
                let local = skeleton.bones[j].inverse_bind.transform_point3(p);
                let radial = world[j].transform_vector3(local * self.axes[j]);
                sums[j].0 += w * radial.dot(error);
                sums[j].1 += w * total * radial.length_squared();
            }
        }
        for (i, (num, den)) in sums.into_iter().enumerate() {
            if den > 1e-10 && num.is_finite() && num > den * 1e-4 {
                pose[i].scale *= Vec3::ONE + self.axes[i] * (num / den).min(0.20);
                self.changed[i] = true;
            }
        }
    }
}

fn rigid_dq(m: Mat4) -> Option<(Quat, Quat)> {
    if !m.is_finite() || (m.determinant() - 1.0).abs() > 1e-3 {
        return None;
    }
    let (s, r, t) = m.to_scale_rotation_translation();
    if s.distance(Vec3::ONE) > 1e-3 {
        return None;
    }
    let r = r.normalize();
    Some((r, Quat::from_xyzw(t.x, t.y, t.z, 0.0) * r * 0.5))
}
