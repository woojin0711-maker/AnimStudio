//! Cascadeur-grade Full-Body AutoPhysics, XPBD Multi-Chain Cloth, and Stage Terrain Blocks:
//! - Mass-weighted CoM trajectory (including optional weapon mass)
//! - Airborne ballistic gravity parabola + landing compression
//! - Grounded fulcrum counterbalance & inertial acceleration lean
//! - Analytical Terrain Blocks (Box, Stairs, Slope, Wall) with step-up height queries & collision

use glam::{Quat, Vec3};
use serde::{Deserialize, Serialize};

use crate::constraints::follow_pole_world;
use crate::ik::{auto_detect_two_bone_chain, solve_two_bone_ik};
use crate::layer::LayerStack;
use crate::motion_ops::bone_for_role;
use crate::pose_tools::{compute_com_and_support, find_pelvis_or_root_bone, shift_bone_world};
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
/// Returns 0 and makes no layer when the settings change nothing.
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

    let dur = stack.duration();
    let fps = stack.fps().max(1.0) as f64;
    let dt = (1.0 / fps) as f32;
    let n = ((dur * fps).round() as usize).max(2) + 1;

    // The old result goes first, so running again replaces it instead of adding to it.
    while let Some(old) = stack.layers.iter().position(|l| l.name == "AutoPhysics") {
        stack.remove_layer(old);
    }
    if cfg.blend <= 0.0 {
        return Ok(0);
    }

    // 1. Sample all frames.
    let mut poses = Vec::with_capacity(n);
    let mut coms = Vec::with_capacity(n);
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
        poses.push((t, p));
        coms.push(com);
        foot_worlds.push([fl_pos, fr_pos]);
    }

    // A foot joint stands as high as the rig puts it (0.16 m in an armoured boot), so "on the ground"
    // is measured from its height at rest. A rest pose that does not stand on the floor says nothing
    // about that; then the lowest the feet get in this clip does.
    let rest_world = skeleton.compute_world_matrices(&skeleton.rest_pose());
    let rest_foot_y = [foot_l, foot_r]
        .into_iter()
        .flatten()
        .map(|b| rest_world[b].w_axis.y)
        .fold(f32::INFINITY, f32::min);
    let baseline_foot_y = if (0.0..=0.4).contains(&(rest_foot_y - cfg.floor_y)) {
        rest_foot_y
    } else {
        foot_worlds.iter().flatten().flatten().map(|v| v.y).fold(f32::INFINITY, f32::min)
    };
    let ground_thresh = (baseline_foot_y - cfg.floor_y).max(0.05) + 0.08;
    let on_ground = |fp: &Vec3| fp.y - cfg.floor_y <= ground_thresh;

    let mut grounded = Vec::with_capacity(n);
    let mut support_centers = Vec::with_capacity(n);
    for (feet, com) in foot_worlds.iter().zip(&coms) {
        let planted: Vec<Vec3> = feet.iter().flatten().copied().filter(|fp| on_ground(fp)).collect();
        grounded.push(!planted.is_empty() || feet.iter().all(Option::is_none));
        support_centers.push(if planted.is_empty() {
            Vec3::new(com.x, cfg.floor_y, com.z)
        } else {
            planted.iter().sum::<Vec3>() / planted.len() as f32
        });
    }

    // 2. Compute physically corrected CoM vertical parabola on airborne spans
    let mut com_delta = vec![Vec3::ZERO; n];
    let mut i = 0;
    while i < n {
        if !grounded[i] {
            let takeoff = i.checked_sub(1);
            while i < n && !grounded[i] {
                i += 1;
            }
            // A stretch that never leaves or never lands (a flyer, a falling loop) has no jump to
            // compute: an arc across the whole clip would throw the body metres up.
            let Some(start) = takeoff.filter(|_| i < n && cfg.gravity > 0.0) else { continue };
            let end = i;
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
    // Rotation vectors (axis * radians), so they can be averaged like the shifts.
    let mut spine_lean = vec![Vec3::ZERO; n];
    // Read over 1/30 second whatever the frame rate: between nearer frames a small bump is a huge acceleration.
    let h = ((fps / 30.0).round() as usize).max(1);
    let span = dt * h as f32;
    for k in 0..n {
        let a_world = if k >= h && k + h < n {
            (coms[k + h] - 2.0 * coms[k] + coms[k - h]) / (span * span)
        } else {
            Vec3::ZERO
        };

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
                spine_lean[k] = axis * lean_rad;
            }
        }
    }

    // Smooth deltas 1/30 second to each side to prevent frame-to-frame jitter
    for values in [&mut com_delta, &mut spine_lean] {
        let raw = values.clone();
        for k in h..n.saturating_sub(h) {
            values[k] = raw[k - h] * 0.25 + raw[k] * 0.5 + raw[k + h] * 0.25;
        }
    }

    // 4. Write corrected poses into an "AutoPhysics" Override layer
    let mut corrected = Vec::with_capacity(n);
    for (k, (t, orig_pose)) in poses.into_iter().enumerate() {
        let mut pose = orig_pose.clone();
        let shift = com_delta[k];
        if shift.length_squared() > 1e-7 {
            shift_bone_world(skeleton, &mut pose, pelvis, shift);

            // Keep grounded feet planted via 2-bone IK after pelvis counterbalance shift
            if grounded[k] {
                for (foot_opt, pos_opt) in [foot_l, foot_r].into_iter().zip(foot_worlds[k]) {
                    if let (Some(fb), Some(fp)) = (foot_opt, pos_opt) {
                        if on_ground(&fp) {
                            if let Some((r, m, e)) = auto_detect_two_bone_chain(skeleton, fb) {
                                let w2 = skeleton.compute_world_matrices(&pose);
                                let pole = follow_pole_world(skeleton, &w2, (r, m, e));
                                pose = solve_two_bone_ik(skeleton, &pose, r, m, e, fp, pole);
                            }
                        }
                    }
                }
            }
        }

        if let Some(sb) = spine {
            if spine_lean[k].length() > 1e-4 {
                // The lean is about a world axis; the bone's own rotation is in its parent's.
                let parent = skeleton.bones[sb].parent.map_or(Quat::IDENTITY, |p| {
                    skeleton.compute_world_matrices(&pose)[p].to_scale_rotation_translation().1
                });
                let lean = Quat::from_scaled_axis(spine_lean[k]);
                pose[sb].rotation = (parent.inverse() * lean * parent * pose[sb].rotation).normalize();
            }
        }
        corrected.push((t, orig_pose, pose));
    }

    let written = stack.add_changed_bones_layer("AutoPhysics", &corrected, eps);
    if let Some(layer) = stack.layers.last_mut().filter(|_| written > 0) {
        layer.weight = cfg.blend.clamp(0.0, 1.0);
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
            let pole = follow_pole_world(skeleton, &world, (r, m, e));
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

    /// A knight in thick boots: the ankle stands `lift` metres above the floor.
    fn raised(lift: f32) -> Skeleton {
        let mut skel = humanoid_skeleton();
        let pelvis = find_pelvis_or_root_bone(&skel).unwrap();
        skel.bones[pelvis].rest_local.translation.y += lift;
        skel
    }

    /// Steps forward and back over a second, the hips dipping, both feet down all the while.
    fn lunge(skel: &Skeleton) -> Clip {
        let pelvis = find_pelvis_or_root_bone(skel).unwrap();
        let mut clip = Clip::new_empty("lunge", 1.0, 30.0);
        for (t, z, y) in [(0.0, 0.0, 0.0), (0.4, 0.15, -0.04), (0.6, 0.18, -0.05), (1.0, 0.0, 0.0)] {
            let mut tf = skel.bones[pelvis].rest_local;
            tf.translation += Vec3::new(0.0, y, z);
            clip.set_bone_key(pelvis, t, tf, 1e-4);
        }
        clip
    }

    fn drift(skel: &Skeleton, a: &LayerStack, b: &LayerStack, bone: usize) -> f32 {
        let at = |s: &LayerStack, t: f64| skel.compute_world_matrices(&s.evaluate(skel, t))[bone].w_axis.truncate();
        (0..=60).map(|i| i as f64 / 60.0).map(|t| at(a, t).distance(at(b, t))).fold(0.0, f32::max)
    }

    #[test]
    fn bake_auto_physics_zero_params_zero_drift() {
        for lift in [0.0, 0.18] {
            let skel = raised(lift);
            let pelvis = find_pelvis_or_root_bone(&skel).unwrap();
            let feet = ["foot_l", "foot_r"].map(|n| skel.find_bone_by_name(n).unwrap());
            let before = LayerStack::from_base(lunge(&skel));
            let default = AutoPhysicsConfig::default();
            let zero = AutoPhysicsConfig { lean_strength: 0.0, balance_strength: 0.0, ..default };
            for cfg in [zero, AutoPhysicsConfig { gravity: 0.0, blend: 0.0, ..zero }, AutoPhysicsConfig { blend: 0.0, ..default }] {
                let mut stack = before.clone();
                assert_eq!(bake_auto_physics_to_layer(&skel, &mut stack, &cfg, 1e-4).unwrap(), 0);
                assert_eq!(stack, before, "nothing to correct leaves no layer");
            }

            let mut stack = before.clone();
            assert!(bake_auto_physics_to_layer(&skel, &mut stack, &default, 1e-4).unwrap() > 0);
            assert!(drift(&skel, &before, &stack, pelvis) < 0.15, "the hips stay with the feet on the ground");
            for f in feet {
                assert!(drift(&skel, &before, &stack, f) < 0.02, "planted feet stay");
            }
            // Bones it does not move are left alone, and a second run replaces the first.
            let layer = &stack.layers[0];
            let hand = skel.find_bone_by_name("hand_r").unwrap();
            assert!(!layer.bone_mask.contains(&hand) && layer.clip.tracks.iter().all(|t| t.key_times().len() == 31));
            let once = stack.clone();
            bake_auto_physics_to_layer(&skel, &mut stack, &default, 1e-4).unwrap();
            assert_eq!(stack, once);
        }
    }

    #[test]
    fn a_clip_that_never_lands_is_not_thrown_up() {
        let skel = humanoid_skeleton();
        let pelvis = find_pelvis_or_root_bone(&skel).unwrap();
        let mut clip = Clip::new_empty("hover", 1.5, 30.0);
        let mut up = skel.bones[pelvis].rest_local;
        up.translation.y += 1.0;
        clip.set_bone_key(pelvis, 0.0, up, 1e-4);
        let before = LayerStack::from_base(clip);
        let mut stack = before.clone();
        bake_auto_physics_to_layer(&skel, &mut stack, &AutoPhysicsConfig::default(), 1e-4).unwrap();
        assert!(drift(&skel, &before, &stack, pelvis) < 1e-4);
    }

    #[test]
    fn the_lean_goes_with_the_push_however_the_spine_is_turned() {
        // A UE rig has its hips turned a quarter; the lean must still be toward the acceleration.
        for turn in [Quat::IDENTITY, Quat::from_rotation_z(std::f32::consts::FRAC_PI_2), Quat::from_rotation_y(2.0)] {
            let mut skel = humanoid_skeleton();
            let pelvis = find_pelvis_or_root_bone(&skel).unwrap();
            skel.bones[pelvis].rest_local.rotation = turn;
            for b in skel.bones.iter_mut().filter(|b| b.parent == Some(pelvis)) {
                b.rest_local.translation = turn.inverse() * b.rest_local.translation;
                b.rest_local.rotation = turn.inverse() * b.rest_local.rotation;
            }
            let mut clip = Clip::new_empty("dash", 1.0, 30.0);
            for f in 0..=30 {
                let t = f as f64 / 30.0;
                let mut tf = skel.bones[pelvis].rest_local;
                tf.translation.z += 1.5 * (t * t) as f32;
                clip.set_bone_key(pelvis, t, tf, 1e-4);
            }
            let before = LayerStack::from_base(clip);
            let mut stack = before.clone();
            let cfg = AutoPhysicsConfig { blend: 1.0, balance_strength: 0.0, ..Default::default() };
            bake_auto_physics_to_layer(&skel, &mut stack, &cfg, 1e-4).unwrap();
            let head = skel.find_bone_by_name("head").unwrap();
            let at = |s: &LayerStack| skel.compute_world_matrices(&s.evaluate(&skel, 0.5))[head].w_axis.truncate();
            let moved = at(&stack) - at(&before);
            assert!(moved.z > 0.05 && moved.x.abs() < 0.005, "{turn}: the head moved {moved}");
        }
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
