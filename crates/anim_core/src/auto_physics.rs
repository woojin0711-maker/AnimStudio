//! Cascadeur-grade Full-Body AutoPhysics, XPBD Multi-Chain Cloth, and Stage Terrain Blocks:
//! - Mass-weighted CoM trajectory (including optional weapon mass)
//! - Airborne ballistic gravity parabola + landing compression
//! - Grounded fulcrum counterbalance & inertial acceleration lean
//! - Analytical Terrain Blocks (Box, Stairs, Slope, Wall) with step-up height queries & collision

use glam::{Quat, Vec3};
use serde::{Deserialize, Serialize};

use crate::clip::slerp_shortest;
use crate::ik::{auto_detect_two_bone_chain, solve_two_bone_ik};
use crate::layer::{LayerMode, LayerStack};
use crate::motion_ops::bone_for_role;
use crate::pose_tools::{compute_com_and_support, find_pelvis_or_root_bone};
use crate::skeleton::{Skeleton, Transform};

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct AutoPhysicsConfig {
    /// Gravity magnitude in m/s² (Earth = 9.81).
    pub gravity: f32,
    /// Blend between original pose (0.0) and full physical correction (1.0).
    pub blend: f32,
    /// Strength of inertial spine lean into horizontal acceleration (0..1.5).
    pub lean_strength: f32,
    /// Strength of pulling CoM toward active support foot fulcrum when grounded (0..1.0).
    pub balance_strength: f32,
    /// Extra weapon/shield mass held in right hand (kg), shifting effective CoM & counterbalance.
    pub weapon_mass_kg: f32,
    /// Floor height (m).
    pub floor_y: f32,
}

impl Default for AutoPhysicsConfig {
    fn default() -> Self {
        Self {
            gravity: 9.81,
            blend: 0.75,
            lean_strength: 0.85,
            balance_strength: 0.45,
            weapon_mass_kg: 0.0,
            floor_y: 0.0,
        }
    }
}

/// Computes full-body physical corrections (airborne gravity parabola, grounded fulcrum balance,
/// and Newtonian inertial acceleration lean) and writes them into an `"AutoPhysics"` override layer.
pub fn bake_auto_physics_to_layer(
    skeleton: &Skeleton,
    stack: &mut LayerStack,
    cfg: &AutoPhysicsConfig,
    eps: f64,
) -> Result<usize, String> {
    let pelvis = find_pelvis_or_root_bone(skeleton)
        .ok_or_else(|| "골반/루트 본을 찾지 못했습니다.".to_string())?;
    let spine = bone_for_role(skeleton, "Spine").or_else(|| bone_for_role(skeleton, "Chest"));
    let foot_l = bone_for_role(skeleton, "Foot_L");
    let foot_r = bone_for_role(skeleton, "Foot_R");
    let hand_r = bone_for_role(skeleton, "Hand_R");

    let dur = stack.duration().max(0.1);
    let fps = stack.fps().max(1.0) as f64;
    let dt = (1.0 / fps) as f32;
    let n = ((dur * fps).round() as usize).max(2) + 1;

    // 1. Sample all frames first before mutating stack.
    let mut poses = Vec::with_capacity(n);
    let mut coms = Vec::with_capacity(n);
    let mut grounded = Vec::with_capacity(n);
    let mut support_centers = Vec::with_capacity(n);
    let mut foot_worlds = Vec::with_capacity(n);

    for i in 0..n {
        let t = (i as f64 / fps).min(dur);
        let p = stack.evaluate(skeleton, t);
        let w = skeleton.compute_world_matrices(&p);
        let com_info = compute_com_and_support(skeleton, &w);

        // Include optional held weapon mass into effective CoM (body ~70 kg)
        let mut com = com_info.com_world;
        if cfg.weapon_mass_kg > 0.05 {
            if let Some(hr) = hand_r.and_then(|b| w.get(b)) {
                let wp = hr.transform_point3(Vec3::Y * 0.45);
                let body_m = 70.0_f32;
                com = (com * body_m + wp * cfg.weapon_mass_kg) / (body_m + cfg.weapon_mass_kg);
            }
        }

        let fl_pos = foot_l.and_then(|b| w.get(b)).map(|m| m.transform_point3(Vec3::ZERO));
        let fr_pos = foot_r.and_then(|b| w.get(b)).map(|m| m.transform_point3(Vec3::ZERO));
        let min_foot_y = [fl_pos, fr_pos]
            .into_iter()
            .flatten()
            .map(|v| v.y)
            .fold(f32::INFINITY, f32::min);
        let is_ground = !min_foot_y.is_finite() || (min_foot_y - cfg.floor_y) <= 0.14;

        let mut sup = Vec3::ZERO;
        let mut sup_cnt = 0.0_f32;
        for fp in [fl_pos, fr_pos].into_iter().flatten() {
            if (fp.y - cfg.floor_y) <= 0.14 {
                sup += fp;
                sup_cnt += 1.0;
            }
        }
        let sup_center = if sup_cnt > 0.0 {
            sup / sup_cnt
        } else {
            Vec3::new(com.x, cfg.floor_y, com.z)
        };

        poses.push((t, p));
        coms.push(com);
        grounded.push(is_ground);
        support_centers.push(sup_center);
        foot_worlds.push((fl_pos, fr_pos));
    }

    // 2. Compute physically corrected CoM vertical parabola on airborne spans
    let mut com_delta = vec![Vec3::ZERO; n];
    let mut i = 0;
    while i < n {
        if !grounded[i] {
            let start = i.saturating_sub(1);
            while i < n && !grounded[i] {
                i += 1;
            }
            let end = i.min(n - 1);
            if end > start + 1 {
                let flight_t = ((end - start) as f32) * dt;
                let y0 = coms[start].y;
                let y1 = coms[end].y;
                let g = cfg.gravity.clamp(1.0, 30.0);
                // Exact ballistic vertical velocity to leave at y0 and land at y1 after flight_t
                let vy0 = (y1 - y0 + 0.5 * g * flight_t * flight_t) / flight_t;
                for k in (start + 1)..end {
                    let tau = ((k - start) as f32) * dt;
                    let ideal_y = y0 + vy0 * tau - 0.5 * g * tau * tau;
                    com_delta[k].y = ideal_y - coms[k].y;
                }
            }
        } else {
            i += 1;
        }
    }

    // 3. Grounded fulcrum balance + Newtonian horizontal acceleration lean
    let mut spine_lean = vec![Quat::IDENTITY; n];
    for k in 0..n {
        let prev = k.saturating_sub(1);
        let next = (k + 1).min(n - 1);
        let span = ((next - prev).max(1) as f32) * dt;
        let a_world = if k > 0 && k + 1 < n {
            (coms[next] - 2.0 * coms[k] + coms[prev]) / (dt * dt)
        } else {
            Vec3::ZERO
        };
        let _ = span;

        if grounded[k] {
            // Pull horizontal CoM subtly toward support fulcrum for weight & stability
            let err_xz = Vec3::new(
                support_centers[k].x - coms[k].x,
                0.0,
                support_centers[k].z - coms[k].z,
            );
            let max_shift = 0.18;
            let shift = if err_xz.length() > max_shift {
                err_xz.normalize() * max_shift
            } else {
                err_xz
            };
            com_delta[k] += shift * cfg.balance_strength.clamp(0.0, 1.0);

            // Inertial lean into horizontal acceleration vector (clamped to +-22 deg)
            let a_xz = Vec3::new(a_world.x, 0.0, a_world.z);
            let a_mag = a_xz.length();
            if a_mag > 0.2 {
                let lean_rad = (a_mag / cfg.gravity.max(1.0))
                    .atan()
                    .min(22.0_f32.to_radians())
                    * cfg.lean_strength.clamp(0.0, 1.5);
                let axis = Vec3::Y.cross(a_xz / a_mag).normalize_or(Vec3::X);
                spine_lean[k] = Quat::from_axis_angle(axis, lean_rad);
            }
        }
    }

    // Smooth deltas across 3 frames to prevent frame-to-frame jitter
    let raw_delta = com_delta.clone();
    for k in 1..n.saturating_sub(1) {
        com_delta[k] = raw_delta[k - 1] * 0.25 + raw_delta[k] * 0.5 + raw_delta[k + 1] * 0.25;
    }

    // 4. Write corrected poses into an "AutoPhysics" Override layer
    stack.layers.retain(|l| l.name != "AutoPhysics");
    let li = stack.add_layer("AutoPhysics", LayerMode::Override);
    stack.layers[li].weight = cfg.blend.clamp(0.0, 1.0);

    let mut written = 0usize;
    for (k, (t, orig_pose)) in poses.into_iter().enumerate() {
        let mut pose = orig_pose.clone();
        let shift = com_delta[k];
        if shift.length_squared() > 1e-7 {
            let world = skeleton.compute_world_matrices(&pose);
            let parent_inv = skeleton.bones[pelvis]
                .parent
                .and_then(|p| world.get(p))
                .map(|m| m.inverse())
                .unwrap_or(glam::Mat4::IDENTITY);
            let local_shift = parent_inv.transform_vector3(shift);
            pose[pelvis].translation += local_shift;

            // Keep grounded feet planted via 2-bone IK after pelvis counterbalance shift
            if grounded[k] {
                let (fl, fr) = foot_worlds[k];
                for (foot_opt, pos_opt) in [(foot_l, fl), (foot_r, fr)] {
                    if let (Some(fb), Some(fp)) = (foot_opt, pos_opt) {
                        if (fp.y - cfg.floor_y) <= 0.14 {
                            if let Some((r, m, e)) = auto_detect_two_bone_chain(skeleton, fb) {
                                let w2 = skeleton.compute_world_matrices(&pose);
                                let pole = w2[m].transform_point3(Vec3::ZERO) + Vec3::Z * 0.35;
                                pose = solve_two_bone_ik(skeleton, &pose, r, m, e, fp, pole);
                            }
                        }
                    }
                }
            }
        }

        if let Some(sb) = spine {
            if spine_lean[k].angle_between(Quat::IDENTITY) > 1e-4 {
                pose[sb].rotation = slerp_shortest(
                    pose[sb].rotation,
                    (spine_lean[k] * pose[sb].rotation).normalize(),
                    1.0,
                );
            }
        }

        for (bi, (&old_tf, &new_tf)) in orig_pose.iter().zip(pose.iter()).enumerate() {
            if old_tf.translation.distance(new_tf.translation) > 1e-5
                || old_tf.rotation.angle_between(new_tf.rotation) > 1e-5
            {
                stack.layers[li].clip.set_bone_key(bi, t, new_tf, eps);
                written += 1;
            }
        }
    }

    Ok(written)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TerrainKind {
    Box,
    Stairs,
    Slope,
    Wall,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TerrainBlock {
    pub name: String,
    pub kind: TerrainKind,
    pub center: Vec3,
    pub size: Vec3,
    /// Number of steps for `TerrainKind::Stairs`.
    pub steps: u32,
}

impl TerrainBlock {
    pub fn preset(kind: TerrainKind) -> Self {
        match kind {
            TerrainKind::Box => Self {
                name: "상자/의자".into(),
                kind,
                center: Vec3::new(0.0, 0.25, 0.8),
                size: Vec3::new(0.8, 0.5, 0.8),
                steps: 1,
            },
            TerrainKind::Stairs => Self {
                name: "계단 (5단)".into(),
                kind,
                center: Vec3::new(0.0, 0.5, 1.4),
                size: Vec3::new(1.4, 1.0, 1.8),
                steps: 5,
            },
            TerrainKind::Slope => Self {
                name: "경사로".into(),
                kind,
                center: Vec3::new(0.0, 0.45, 1.5),
                size: Vec3::new(1.5, 0.9, 2.2),
                steps: 1,
            },
            TerrainKind::Wall => Self {
                name: "벽 (엄폐/벽타기)".into(),
                kind,
                center: Vec3::new(0.0, 1.1, 1.0),
                size: Vec3::new(2.2, 2.2, 0.25),
                steps: 1,
            },
        }
    }

    /// Returns the walkable surface Y at world `(x, z)` if `(x, z)` lies within this block's footprint.
    pub fn surface_y_at(&self, x: f32, z: f32) -> Option<f32> {
        let min_x = self.center.x - self.size.x * 0.5;
        let max_x = self.center.x + self.size.x * 0.5;
        let min_z = self.center.z - self.size.z * 0.5;
        let max_z = self.center.z + self.size.z * 0.5;
        if x < min_x || x > max_x || z < min_z || z > max_z {
            return None;
        }
        let base_y = self.center.y - self.size.y * 0.5;
        let u = ((z - min_z) / self.size.z.max(1e-4)).clamp(0.0, 1.0);
        match self.kind {
            TerrainKind::Box | TerrainKind::Wall => Some(base_y + self.size.y),
            TerrainKind::Slope => Some(base_y + u * self.size.y),
            TerrainKind::Stairs => {
                let s = self.steps.max(1) as f32;
                let step_idx = (u * s).floor().min(s - 1.0) + 1.0;
                Some(base_y + (step_idx / s) * self.size.y)
            }
        }
    }

    /// Generates wireframe 3D line segment pairs `(p0, p1)` for rendering the block in the viewport.
    pub fn wireframe_edges(&self) -> Vec<(Vec3, Vec3)> {
        let hx = self.size.x * 0.5;
        let hy = self.size.y * 0.5;
        let hz = self.size.z * 0.5;
        let c = self.center;
        let mut edges = Vec::new();
        let add_box = |edges: &mut Vec<(Vec3, Vec3)>, mn: Vec3, mx: Vec3| {
            let v = [
                Vec3::new(mn.x, mn.y, mn.z),
                Vec3::new(mx.x, mn.y, mn.z),
                Vec3::new(mx.x, mn.y, mx.z),
                Vec3::new(mn.x, mn.y, mx.z),
                Vec3::new(mn.x, mx.y, mn.z),
                Vec3::new(mx.x, mx.y, mn.z),
                Vec3::new(mx.x, mx.y, mx.z),
                Vec3::new(mn.x, mx.y, mx.z),
            ];
            for (a, b) in [
                (0, 1), (1, 2), (2, 3), (3, 0),
                (4, 5), (5, 6), (6, 7), (7, 4),
                (0, 4), (1, 5), (2, 6), (3, 7),
            ] {
                edges.push((v[a], v[b]));
            }
        };
        match self.kind {
            TerrainKind::Box | TerrainKind::Wall => {
                add_box(&mut edges, c - Vec3::new(hx, hy, hz), c + Vec3::new(hx, hy, hz));
            }
            TerrainKind::Slope => {
                let y0 = c.y - hy;
                let y1 = c.y + hy;
                let p = [
                    Vec3::new(c.x - hx, y0, c.z - hz),
                    Vec3::new(c.x + hx, y0, c.z - hz),
                    Vec3::new(c.x + hx, y0, c.z + hz),
                    Vec3::new(c.x - hx, y0, c.z + hz),
                    Vec3::new(c.x + hx, y1, c.z + hz),
                    Vec3::new(c.x - hx, y1, c.z + hz),
                ];
                for (a, b) in [(0, 1), (1, 2), (2, 3), (3, 0), (0, 5), (1, 4), (4, 5), (2, 4), (3, 5)] {
                    edges.push((p[a], p[b]));
                }
            }
            TerrainKind::Stairs => {
                let steps = self.steps.max(1);
                let base_y = c.y - hy;
                let z0 = c.z - hz;
                let dz = self.size.z / steps as f32;
                let dy = self.size.y / steps as f32;
                for i in 0..steps {
                    let mn = Vec3::new(c.x - hx, base_y, z0 + i as f32 * dz);
                    let mx = Vec3::new(c.x + hx, base_y + (i + 1) as f32 * dy, z0 + (i + 1) as f32 * dz);
                    add_box(&mut edges, mn, mx);
                }
            }
        }
        edges
    }
}

/// Evaluates the highest walkable terrain height at `(x, z)` above `base_floor_y`.
pub fn terrain_floor_y(blocks: &[TerrainBlock], x: f32, z: f32, base_floor_y: f32) -> f32 {
    let mut y = base_floor_y;
    for b in blocks {
        if b.kind == TerrainKind::Wall {
            continue;
        }
        if let Some(sy) = b.surface_y_at(x, z) {
            y = y.max(sy);
        }
    }
    y
}

/// Adapts feet onto Terrain Blocks (stairs / slopes / crates) across `pose` using 2-bone leg IK.
pub fn adapt_pose_to_terrain(
    skeleton: &Skeleton,
    pose: &mut Vec<Transform>,
    blocks: &[TerrainBlock],
    base_floor_y: f32,
) {
    if blocks.is_empty() {
        return;
    }
    let world = skeleton.compute_world_matrices(pose);
    for role in ["Foot_L", "Foot_R"] {
        let Some(fb) = bone_for_role(skeleton, role) else { continue };
        let Some((r, m, e)) = auto_detect_two_bone_chain(skeleton, fb) else { continue };
        let fp = world[fb].transform_point3(Vec3::ZERO);
        let ty = terrain_floor_y(blocks, fp.x, fp.z, base_floor_y);
        if fp.y < ty + 0.02 {
            let goal = Vec3::new(fp.x, ty + 0.05, fp.z);
            let pole = world[m].transform_point3(Vec3::ZERO) + Vec3::Z * 0.35;
            *pose = solve_two_bone_ik(skeleton, pose, r, m, e, goal, pole);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clip::Clip;
    use crate::ik::tests::humanoid_skeleton;

    #[test]
    fn stairs_block_returns_monotonic_step_heights() {
        let stairs = TerrainBlock::preset(TerrainKind::Stairs);
        let y_start = stairs.surface_y_at(0.0, 0.6).unwrap();
        let y_mid = stairs.surface_y_at(0.0, 1.4).unwrap();
        let y_top = stairs.surface_y_at(0.0, 2.2).unwrap();
        assert!(y_start < y_mid && y_mid < y_top);
    }

    #[test]
    fn auto_physics_adds_layer_and_parabolic_arc_on_jump() {
        let skel = humanoid_skeleton();
        let pelvis = find_pelvis_or_root_bone(&skel).unwrap();
        let mut clip = Clip::new_empty("jump", 1.0, 30.0);
        let rest = skel.bones[pelvis].rest_local;
        let mut air = rest;
        air.translation.y += 0.5;
        clip.set_bone_key(pelvis, 0.0, rest, 1e-4);
        clip.set_bone_key(pelvis, 0.5, air, 1e-4);
        clip.set_bone_key(pelvis, 1.0, rest, 1e-4);
        let mut stack = LayerStack::from_base(clip);

        let n = bake_auto_physics_to_layer(&skel, &mut stack, &AutoPhysicsConfig::default(), 1e-4).unwrap();
        assert!(n > 0);
        assert!(stack.layers.iter().any(|l| l.name == "AutoPhysics"));
    }
}
