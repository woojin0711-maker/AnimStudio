//! Rigging a mesh from scratch: place joints, then bind the mesh with automatic weights.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};

use glam::{Mat4, Quat, Vec3};

use crate::mesh::Model;
use crate::pose_tools::find_mirror_bone;
use crate::skeleton::{Bone, Skeleton, Transform};

#[derive(Debug, Clone, PartialEq)]
pub struct RigJoint {
    pub name: String,
    /// Invariant: `parent < own index`.
    pub parent: Option<usize>,
    /// Model-space rest position.
    pub pos: Vec3,
    /// Helper bones such as `root` get no skin weights.
    pub deform: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct RigDraft {
    pub joints: Vec<RigJoint>,
    /// Left/right mirror plane, when known better than the bounds centre (a tail skews that).
    pub mirror_x: Option<f32>,
}

impl RigDraft {
    fn push(&mut self, name: &str, parent: Option<usize>, pos: Vec3, deform: bool) -> usize {
        self.joints.push(RigJoint {
            name: name.to_string(),
            parent,
            pos,
            deform,
        });
        self.joints.len() - 1
    }

    /// The model's current bones as a draft, to move the joints of an existing rig.
    pub fn from_model(model: &Model) -> Self {
        let skel = &model.skeleton;
        let world = skel.compute_world_matrices(&skel.rest_pose());
        let mut weighted = vec![false; skel.bones.len()];
        for prim in &model.primitives {
            for v in &prim.vertices {
                for k in 0..4 {
                    if v.weights[k] > 0.0 {
                        if let Some(w) = weighted.get_mut(v.joints[k] as usize) {
                            *w = true;
                        }
                    }
                }
            }
        }
        let joints = skel
            .bones
            .iter()
            .enumerate()
            .map(|(i, b)| RigJoint {
                name: b.name.clone(),
                parent: b.parent,
                pos: world[i].transform_point3(Vec3::ZERO),
                deform: weighted[i],
            })
            .collect();
        Self {
            joints,
            mirror_x: None,
        }
    }

    /// The left/right partner of joint `i`, by name (`_l`/`_r`, `Left`/`Right`, ...).
    pub fn mirror_of(&self, i: usize) -> Option<usize> {
        let names = Skeleton {
            bones: self
                .joints
                .iter()
                .map(|j| Bone {
                    name: j.name.clone(),
                    parent: j.parent,
                    rest_local: Transform::IDENTITY,
                    inverse_bind: Mat4::IDENTITY,
                })
                .collect(),
        };
        find_mirror_bone(&names, i).filter(|&m| m != i)
    }

    /// Moves joint `i`; with `mirror_x`, its left/right partner follows, mirrored across that plane.
    pub fn move_joint(&mut self, i: usize, pos: Vec3, mirror_x: Option<f32>) {
        let Some(j) = self.joints.get_mut(i) else {
            return;
        };
        j.pos = pos;
        if let (Some(mx), Some(m)) = (mirror_x, self.mirror_of(i)) {
            self.joints[m].pos = Vec3::new(2.0 * mx - pos.x, pos.y, pos.z);
        }
    }

    /// Adds `<prefix>_NN` under `parent`, or under joint 0 when `parent` is `None` and the draft is not empty.
    pub fn add_joint(&mut self, prefix: &str, parent: Option<usize>, pos: Vec3) -> usize {
        let prefix = match prefix.trim() {
            "" => "bone",
            p => p,
        };
        let name = (1..)
            .map(|n| format!("{prefix}_{n:02}"))
            .find(|n| !self.joints.iter().any(|j| &j.name == n))
            .unwrap_or_default();
        let parent = if self.joints.is_empty() {
            None
        } else {
            Some(parent.filter(|&p| p < self.joints.len()).unwrap_or(0))
        };
        self.push(&name, parent, pos, true)
    }

    /// Removes joint `i`; its children move up to its parent.
    pub fn remove_joint(&mut self, i: usize) -> Result<(), String> {
        let Some(j) = self.joints.get(i) else {
            return Err("관절이 없습니다.".to_string());
        };
        let parent = j.parent;
        if parent.is_none() && self.joints.iter().any(|c| c.parent == Some(i)) {
            return Err("자식이 있는 루트 관절은 지울 수 없습니다.".to_string());
        }
        self.joints.remove(i);
        for c in &mut self.joints {
            c.parent = match c.parent {
                Some(p) if p == i => parent,
                Some(p) if p > i => Some(p - 1),
                other => other,
            };
        }
        Ok(())
    }
}

/// A standard humanoid with Unreal mannequin bone names, placed by body proportions in the bounds.
/// Assumes Y up, facing +Z (the character's left on +X). The arm angle comes from how far the
/// bounds reach sideways; `fit_humanoid_template` reads it from the mesh instead.
pub fn humanoid_template(bounds_min: Vec3, bounds_max: Vec3) -> RigDraft {
    let h = (bounds_max.y - bounds_min.y).max(1e-3);
    let reach = ((bounds_max.x - bounds_min.x) * 0.5 / h - 0.11).max(0.0);
    template_at(
        Vec3::new(
            (bounds_min.x + bounds_max.x) * 0.5,
            bounds_min.y,
            (bounds_min.z + bounds_max.z) * 0.5,
        ),
        h,
        (reach / 0.39).clamp(0.3, 1.0),
    )
}

/// `base` is the point on the floor under the body's centre line; `cos_a` the arm's angle below level.
fn template_at(base: Vec3, h: f32, cos_a: f32) -> RigDraft {
    let at = |x: f32, y: f32, z: f32| base + Vec3::new(x, y, z) * h;
    // Body proportions in heights: shoulder joint 0.11 out, shoulder to fingertips 0.39 long
    // (arm span = height).
    let sin_a = (1.0 - cos_a * cos_a).max(0.0).sqrt();

    let mut d = RigDraft {
        joints: Vec::new(),
        mirror_x: Some(base.x),
    };
    let root = d.push("root", None, at(0.0, 0.0, 0.0), false);
    let pelvis = d.push("pelvis", Some(root), at(0.0, 0.53, 0.0), true);
    // Order matters: a bone points at its first child, so the spine goes before the legs
    // and the neck before the clavicles.
    let s1 = d.push("spine_01", Some(pelvis), at(0.0, 0.58, 0.0), true);
    let s2 = d.push("spine_02", Some(s1), at(0.0, 0.65, 0.0), true);
    let s3 = d.push("spine_03", Some(s2), at(0.0, 0.72, 0.0), true);
    let neck = d.push("neck_01", Some(s3), at(0.0, 0.825, 0.0), true);
    d.push("head", Some(neck), at(0.0, 0.87, 0.0), true);
    for (side, sx) in [("l", 1.0), ("r", -1.0)] {
        let clav = d.push(&format!("clavicle_{side}"), Some(s3), at(sx * 0.02, 0.80, 0.0), true);
        let shoulder = at(sx * 0.11, 0.81, 0.0);
        let arm = Vec3::new(sx * cos_a, -sin_a, 0.0) * h;
        let up = d.push(&format!("upperarm_{side}"), Some(clav), shoulder, true);
        // Elbows bend back a little so IK knows which way they fold.
        let low = d.push(
            &format!("lowerarm_{side}"),
            Some(up),
            shoulder + arm * 0.17 - Vec3::Z * (0.01 * h),
            true,
        );
        d.push(&format!("hand_{side}"), Some(low), shoulder + arm * 0.31, true);
    }
    for (side, sx) in [("l", 1.0), ("r", -1.0)] {
        let thigh = d.push(&format!("thigh_{side}"), Some(pelvis), at(sx * 0.055, 0.51, 0.0), true);
        // Knees forward a little, for the same reason as the elbows.
        let calf = d.push(&format!("calf_{side}"), Some(thigh), at(sx * 0.055, 0.28, 0.01), true);
        let foot = d.push(&format!("foot_{side}"), Some(calf), at(sx * 0.055, 0.045, 0.0), true);
        d.push(&format!("ball_{side}"), Some(foot), at(sx * 0.055, 0.01, 0.07), true);
    }
    d
}

/// Where each bone ends: at its first child, or for a leaf, a stub continuing its parent's direction
/// that `surface(from, dir)` can stretch to where the mesh ends (fingertips, top of the head).
fn bone_tails(draft: &RigDraft, size: f32, surface: impl Fn(Vec3, Vec3) -> Option<f32>) -> Vec<Vec3> {
    let joints = &draft.joints;
    let mut tails: Vec<Option<Vec3>> = vec![None; joints.len()];
    for j in joints {
        if let Some(p) = j.parent {
            if tails[p].is_none() && j.pos.distance(joints[p].pos) > size * 1e-4 {
                tails[p] = Some(j.pos);
            }
        }
    }
    tails
        .iter()
        .zip(joints)
        .map(|(t, j)| {
            t.unwrap_or_else(|| {
                let (dir, parent_len) = match j.parent {
                    Some(p) => {
                        let d = j.pos - joints[p].pos;
                        (d.try_normalize().unwrap_or(Vec3::Y), d.length())
                    }
                    None => (Vec3::Y, 0.0),
                };
                let stub = (parent_len * 0.5).max(size * 0.03);
                let len = surface(j.pos, dir).map_or(stub, |t| (t * 0.9).clamp(stub * 0.3, stub * 3.0));
                j.pos + dir * len
            })
        })
        .collect()
}

/// Bones with their head at the joint and local +Y pointing at the tail.
fn build_skeleton(draft: &RigDraft, tails: &[Vec3]) -> Skeleton {
    let rots: Vec<Quat> = draft
        .joints
        .iter()
        .zip(tails)
        .map(|(j, t)| {
            Quat::from_rotation_arc(Vec3::Y, (*t - j.pos).try_normalize().unwrap_or(Vec3::Y))
        })
        .collect();
    let bones = draft
        .joints
        .iter()
        .enumerate()
        .map(|(i, j)| {
            let rest_local = match j.parent {
                Some(p) => {
                    let inv = rots[p].inverse();
                    Transform::new(inv * (j.pos - draft.joints[p].pos), inv * rots[i], Vec3::ONE)
                }
                None => Transform::new(j.pos, rots[i], Vec3::ONE),
            };
            Bone {
                name: j.name.clone(),
                parent: j.parent,
                rest_local,
                inverse_bind: Mat4::from_rotation_translation(rots[i], j.pos).inverse(),
            }
        })
        .collect();
    Skeleton { bones }
}

/// Replaces the model's skeleton with `draft` and binds every vertex with automatic weights.
/// Clips are dropped: they animate the old bones.
pub fn apply_rig(model: &mut Model, draft: &RigDraft) -> Result<(), String> {
    if !draft.joints.iter().any(|j| j.deform) {
        return Err("관절을 먼저 넣으세요.".to_string());
    }
    // Bake the current rest shape into model space, so any old binding is gone.
    let skin = model
        .skeleton
        .compute_skin_matrices(&model.skeleton.rest_pose());
    for prim in &mut model.primitives {
        for v in &mut prim.vertices {
            let (mut p, mut n) = (Vec3::ZERO, Vec3::ZERO);
            for k in 0..4 {
                let w = v.weights[k];
                if w > 0.0 {
                    let m = skin.get(v.joints[k] as usize).copied().unwrap_or(Mat4::IDENTITY);
                    p += m.transform_point3(Vec3::from(v.position)) * w;
                    n += m.transform_vector3(Vec3::from(v.normal)) * w;
                }
            }
            if p.is_finite() && v.weights.iter().sum::<f32>() > 0.0 {
                v.position = p.to_array();
                v.normal = n.try_normalize().unwrap_or(Vec3::Y).to_array();
            }
        }
    }
    let size = (model.bounds_max - model.bounds_min).length().max(1e-6);
    let rest: Vec<Vec<Vec3>> = model
        .primitives
        .iter()
        .map(|p| p.vertices.iter().map(|v| Vec3::from(v.position)).collect())
        .collect();
    let tails = bone_tails(draft, size, |from, dir| {
        ray_hits(model, &rest, from, dir).first().copied()
    });
    model.skeleton = build_skeleton(draft, &tails);
    auto_weights(model, draft, &tails, size);
    model.clips.clear();
    Ok(())
}

/// The humanoid template fitted to the mesh itself, so hair, a tail or a weapon widening the
/// bounds cannot throw it off: the centre line is the median of the torso band, the arm angle is
/// the one whose line the front silhouette covers most, and the legs move into the legs.
pub fn fit_humanoid_template(model: &Model) -> RigDraft {
    let rest = skinned_positions(model, &model.skeleton.compute_skin_matrices(&model.skeleton.rest_pose()));
    let (lo, hi) = rest.iter().flatten().fold(
        (Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY)),
        |(lo, hi), p| (lo.min(*p), hi.max(*p)),
    );
    if !lo.is_finite() || !hi.is_finite() {
        return humanoid_template(model.bounds_min, model.bounds_max);
    }
    let h = (hi.y - lo.y).max(1e-3);
    let band: Vec<Vec3> = rest
        .iter()
        .flatten()
        .copied()
        .filter(|p| p.y > lo.y + 0.5 * h && p.y < lo.y + 0.85 * h)
        .collect();
    let median = |f: fn(&Vec3) -> f32, fallback: f32| {
        let mut v: Vec<f32> = band.iter().map(f).collect();
        v.sort_by(f32::total_cmp);
        v.get(v.len() / 2).copied().unwrap_or(fallback)
    };
    let cx = median(|p| p.x, (lo.x + hi.x) * 0.5);
    let cz = median(|p| p.z, (lo.z + hi.z) * 0.5);

    // Drawn once: casting a ray per sample took seconds on million-triangle scans.
    let sil = Silhouette::new(model, &rest, lo, hi, 0.0025 * h);
    let covered = |x: f32, y: f32| sil.covers(x, y);
    let shoulder_y = lo.y + 0.81 * h;
    let scores: Vec<(f32, usize)> = (0..=8)
        .map(|k| {
            let a = (k as f32 * 10.0).to_radians();
            let n = [1.0f32, -1.0]
                .into_iter()
                .flat_map(|s| (1..=8).map(move |i| (s, 0.05 + 0.34 * i as f32 / 8.0)))
                .filter(|&(s, t)| covered(cx + s * (0.11 + t * a.cos()) * h, shoulder_y - t * a.sin() * h))
                .count();
            (a, n)
        })
        .collect();
    let best = scores.iter().map(|s| s.1).max().unwrap_or(0);
    let tied: Vec<f32> = scores.iter().filter(|s| s.1 == best).map(|s| s.0).collect();
    let angle = tied.iter().sum::<f32>() / tied.len().max(1) as f32;
    let mut d = template_at(Vec3::new(cx, lo.y, cz), h, angle.cos());

    // Legs: the template's fixed stance can put a leg bone between the legs, so slide each leg
    // joint sideways to the middle of the leg as seen from the front. Only a cross-section closed
    // on both sides within the window counts, so the wide hips leave the thigh alone. Arms and
    // depth stay as the template has them: hair, braids or a weapon beside an arm look just like
    // an arm from here, and open or layered meshes make depth from rays unreliable.
    let (n, step) = (24i32, 0.005 * h);
    for side in ["l", "r"] {
        let mut shift = 0.0;
        for part in ["thigh", "calf", "foot", "ball"] {
            let Some(i) = d.joints.iter().position(|j| j.name == format!("{part}_{side}")) else {
                continue;
            };
            let q = d.joints[i].pos;
            if part != "ball" {
                let cover: Vec<bool> = (-n..=n)
                    .map(|k| covered(q.x + k as f32 * step, q.y))
                    .collect();
                if let Some(c) = closed_run_centre(&cover) {
                    shift = (c - n as f32) * step;
                }
            }
            // The toe has no clear outline from the front; it follows its ankle.
            d.joints[i].pos.x += shift;
        }
    }
    d
}

/// What the mesh covers seen from the front (looking down -Z), on an XY grid of square cells.
struct Silhouette {
    lo: Vec3,
    cell: f32,
    w: usize,
    h: usize,
    bits: Vec<bool>,
}

impl Silhouette {
    fn new(model: &Model, positions: &[Vec<Vec3>], lo: Vec3, hi: Vec3, cell: f32) -> Self {
        let w = ((hi.x - lo.x) / cell) as usize + 1;
        let h = ((hi.y - lo.y) / cell) as usize + 1;
        let mut bits = vec![false; w * h];
        // A cell is covered when its centre lies in some triangle's projection; the triangles
        // tile the surface, so this holds however small they are.
        for (prim, pos) in model.primitives.iter().zip(positions) {
            for t in prim.indices.chunks_exact(3) {
                let [a, b, c] = [t[0], t[1], t[2]].map(|i| {
                    let p = pos[i as usize];
                    glam::Vec2::new((p.x - lo.x) / cell - 0.5, (p.y - lo.y) / cell - 0.5)
                });
                let (mn, mx) = (a.min(b).min(c), a.max(b).max(c));
                let (x0, y0) = (mn.x.ceil().max(0.0) as usize, mn.y.ceil().max(0.0) as usize);
                let (x1, y1) = (mx.x.floor().min(w as f32 - 1.0), mx.y.floor().min(h as f32 - 1.0));
                if x1 < 0.0 || y1 < 0.0 {
                    continue;
                }
                for y in y0..=y1 as usize {
                    for x in x0..=x1 as usize {
                        let p = glam::Vec2::new(x as f32, y as f32);
                        let d = [(b - a).perp_dot(p - a), (c - b).perp_dot(p - b), (a - c).perp_dot(p - c)];
                        if d.iter().all(|&v| v >= 0.0) || d.iter().all(|&v| v <= 0.0) {
                            bits[y * w + x] = true;
                        }
                    }
                }
            }
        }
        Self { lo, cell, w, h, bits }
    }

    fn covers(&self, x: f32, y: f32) -> bool {
        let (i, j) = ((x - self.lo.x) / self.cell, (y - self.lo.y) / self.cell);
        i >= 0.0 && j >= 0.0 && (i as usize) < self.w && (j as usize) < self.h && self.bits[j as usize * self.w + i as usize]
    }
}

/// Middle index of the run of `true` nearest the centre of `cover`, if that run ends inside it.
fn closed_run_centre(cover: &[bool]) -> Option<f32> {
    let mid = cover.len() / 2;
    let c = (0..cover.len()).filter(|&k| cover[k]).min_by_key(|&k| k.abs_diff(mid))?;
    let (mut a, mut b) = (c, c);
    while a > 0 && cover[a - 1] {
        a -= 1;
    }
    while b + 1 < cover.len() && cover[b + 1] {
        b += 1;
    }
    (a > 0 && b + 1 < cover.len()).then(|| (a + b) as f32 * 0.5)
}

fn closest_on_segment(p: Vec3, a: Vec3, b: Vec3) -> Vec3 {
    let ab = b - a;
    let t = ((p - a).dot(ab) / ab.length_squared().max(1e-12)).clamp(0.0, 1.0);
    a + ab * t
}

/// Sorts by weight, keeps the 4 largest and makes them sum to 1. `ws` must hold a positive weight.
fn pack_weights(mut ws: Vec<(u32, f32)>) -> ([u32; 4], [f32; 4]) {
    ws.retain(|w| w.1 > 0.0);
    ws.sort_by(|a, b| b.1.total_cmp(&a.1));
    ws.truncate(4);
    let total: f32 = ws.iter().map(|w| w.1).sum();
    let (mut joints, mut weights) = ([0u32; 4], [0f32; 4]);
    for (k, (j, w)) in ws.into_iter().enumerate() {
        joints[k] = j;
        weights[k] = w / total;
    }
    (joints, weights)
}

/// Each vertex takes the nearest bones it can "see" from the inside (the bone is behind its normal);
/// bones it cannot see are reached by walking along the surface. So an arm resting against the
/// torso does not drag the torso along, as it would with plain straight-line distance.
fn auto_weights(model: &mut Model, draft: &RigDraft, tails: &[Vec3], size: f32) {
    let bones: Vec<usize> = (0..draft.joints.len()).filter(|&i| draft.joints[i].deform).collect();
    let segs: Vec<(Vec3, Vec3)> = bones.iter().map(|&b| (draft.joints[b].pos, tails[b])).collect();

    // Weld by position: UV seams split vertices, but both sides of a seam must get the same weights.
    let cell = size * 1e-5;
    let mut node_of_key: HashMap<[i64; 3], u32> = HashMap::new();
    let mut pos: Vec<Vec3> = Vec::new();
    let mut nrm: Vec<Vec3> = Vec::new();
    let mut node_of: Vec<Vec<u32>> = Vec::with_capacity(model.primitives.len());
    for prim in &model.primitives {
        let mut ids = Vec::with_capacity(prim.vertices.len());
        for v in &prim.vertices {
            let p = Vec3::from(v.position);
            let key = [
                (p.x / cell).round() as i64,
                (p.y / cell).round() as i64,
                (p.z / cell).round() as i64,
            ];
            let id = *node_of_key.entry(key).or_insert_with(|| {
                pos.push(p);
                nrm.push(Vec3::ZERO);
                (pos.len() - 1) as u32
            });
            nrm[id as usize] += Vec3::from(v.normal);
            ids.push(id);
        }
        node_of.push(ids);
    }

    let n = pos.len();
    let mut adj: Vec<Vec<(u32, f32)>> = vec![Vec::new(); n];
    for (prim, ids) in model.primitives.iter().zip(&node_of) {
        for tri in prim.indices.chunks_exact(3) {
            let (Some(&a), Some(&b), Some(&c)) = (
                ids.get(tri[0] as usize),
                ids.get(tri[1] as usize),
                ids.get(tri[2] as usize),
            ) else {
                continue;
            };
            for (x, y) in [(a, b), (b, c), (c, a)] {
                if x != y {
                    let len = pos[x as usize].distance(pos[y as usize]);
                    adj[x as usize].push((y, len));
                    adj[y as usize].push((x, len));
                }
            }
        }
    }

    // Shortest distance from each bone to each vertex: straight where visible, else along the surface.
    let mut dist = vec![vec![f32::INFINITY; n]; segs.len()];
    for (s, &(a, b)) in segs.iter().enumerate() {
        let d = &mut dist[s];
        let floor = size * 1e-4;
        let mut heap = BinaryHeap::new();
        for i in 0..n {
            let off = pos[i] - closest_on_segment(pos[i], a, b);
            // Visible: the bone lies within 45 degrees of straight behind the surface.
            let len = off.length();
            if len < floor || off.dot(nrm[i]) >= 0.707 * len * nrm[i].length() {
                d[i] = len;
                // Non-negative floats order the same as their bit patterns.
                heap.push(Reverse((d[i].to_bits(), i as u32)));
            }
        }
        while let Some(Reverse((bits, i))) = heap.pop() {
            let di = f32::from_bits(bits);
            if di > d[i as usize] {
                continue;
            }
            for &(j, len) in &adj[i as usize] {
                let nd = di + len;
                if nd < d[j as usize] {
                    d[j as usize] = nd;
                    heap.push(Reverse((nd.to_bits(), j)));
                }
            }
        }
    }

    let floor = size * 1e-4;
    let node_w: Vec<([u32; 4], [f32; 4])> = (0..n)
        .map(|i| {
            let mut cand: Vec<(usize, f32)> = (0..segs.len())
                .filter(|&s| dist[s][i].is_finite())
                .map(|s| (s, dist[s][i].max(floor)))
                .collect();
            if cand.is_empty() {
                // A piece that sees no bone at all (inside out, or floating): nearest bone takes it.
                let near = |s: usize| pos[i].distance(closest_on_segment(pos[i], segs[s].0, segs[s].1));
                if let Some(s) = (0..segs.len()).min_by(|&x, &y| near(x).total_cmp(&near(y))) {
                    cand.push((s, floor));
                }
            }
            let dmin = cand.iter().map(|c| c.1).fold(f32::INFINITY, f32::min);
            // (dmin/d)^4 fades to exactly 0 at twice the nearest distance, so far bones get no sliver.
            pack_weights(
                cand.into_iter()
                    .map(|(s, d)| (bones[s] as u32, (dmin / d).powi(4) - 1.0 / 16.0))
                    .collect(),
            )
        })
        .collect();

    for (prim, ids) in model.primitives.iter_mut().zip(&node_of) {
        for (v, &id) in prim.vertices.iter_mut().zip(ids) {
            (v.joints, v.weights) = node_w[id as usize];
        }
    }
}

/// Vertex positions as currently posed, per primitive.
pub fn skinned_positions(model: &Model, skin_mats: &[Mat4]) -> Vec<Vec<Vec3>> {
    model
        .primitives
        .iter()
        .map(|prim| {
            prim.vertices
                .iter()
                .map(|v| {
                    let p = Vec3::from(v.position);
                    (0..4)
                        .filter(|&k| v.weights[k] > 0.0)
                        .map(|k| {
                            let m = skin_mats
                                .get(v.joints[k] as usize)
                                .copied()
                                .unwrap_or(Mat4::IDENTITY);
                            m.transform_point3(p) * v.weights[k]
                        })
                        .sum()
                })
                .collect()
        })
        .collect()
}

/// Möller–Trumbore, both faces.
fn ray_triangle(o: Vec3, d: Vec3, a: Vec3, b: Vec3, c: Vec3) -> Option<f32> {
    let (e1, e2) = (b - a, c - a);
    let p = d.cross(e2);
    let det = e1.dot(p);
    if det.abs() < 1e-12 {
        return None;
    }
    let inv = 1.0 / det;
    let s = o - a;
    let u = s.dot(p) * inv;
    if !(0.0..=1.0).contains(&u) {
        return None;
    }
    let q = s.cross(e1);
    let v = d.dot(q) * inv;
    if v < 0.0 || u + v > 1.0 {
        return None;
    }
    let t = e2.dot(q) * inv;
    (t > 0.0).then_some(t)
}

/// Distances along `dir` to every triangle the ray crosses, nearest first.
pub fn ray_hits(model: &Model, positions: &[Vec<Vec3>], origin: Vec3, dir: Vec3) -> Vec<f32> {
    let mut hits = Vec::new();
    for (prim, ps) in model.primitives.iter().zip(positions) {
        for tri in prim.indices.chunks_exact(3) {
            let (Some(&a), Some(&b), Some(&c)) = (
                ps.get(tri[0] as usize),
                ps.get(tri[1] as usize),
                ps.get(tri[2] as usize),
            ) else {
                continue;
            };
            if let Some(t) = ray_triangle(origin, dir, a, b, c) {
                hits.push(t);
            }
        }
    }
    hits.sort_by(f32::total_cmp);
    hits
}

/// Like [`ray_hits`], with whether the ray goes into the mesh at each crossing (the triangle
/// faces the ray, by its winding). Nearest first.
pub fn ray_crossings(model: &Model, positions: &[Vec<Vec3>], origin: Vec3, dir: Vec3) -> Vec<(f32, bool)> {
    let mut hits = Vec::new();
    for (prim, ps) in model.primitives.iter().zip(positions) {
        for tri in prim.indices.chunks_exact(3) {
            let (Some(&a), Some(&b), Some(&c)) = (
                ps.get(tri[0] as usize),
                ps.get(tri[1] as usize),
                ps.get(tri[2] as usize),
            ) else {
                continue;
            };
            if let Some(t) = ray_triangle(origin, dir, a, b, c) {
                hits.push((t, (b - a).cross(c - a).dot(dir) < 0.0));
            }
        }
    }
    hits.sort_by(|a, b| a.0.total_cmp(&b.0));
    hits
}

/// Halfway between where the ray enters the mesh and where it leaves, so a clicked joint lands
/// inside the body. shortcut: assumes the first two surfaces belong to one closed piece; layered
/// clothing puts the joint between the layers, and the user drags it in from a side view.
pub fn interior_point(hits: &[f32], origin: Vec3, dir: Vec3) -> Option<Vec3> {
    let first = *hits.first()?;
    let exit = hits.iter().copied().find(|&t| t > first + 1e-5).unwrap_or(first);
    Some(origin + dir * ((first + exit) * 0.5))
}

/// Middle of the piece of mesh the ray is inside at distance `near` along it. Crossings into
/// and out of the mesh nest like brackets, so a body inside a coat gives the body's own stretch
/// and the coat's around it. The tightest stretch that holds `near` wins, else the stretch whose
/// middle is closest to it. So a torso joint dragged behind an arm stays in the torso, and a
/// joint in the body stays in the body under a coat. shortcut: where the winding does not add up
/// (open or flipped faces), crossings pair up in order instead.
pub fn interior_point_near(crossings: &[(f32, bool)], origin: Vec3, dir: Vec3, near: f32) -> Option<Vec3> {
    // A ray through a shared edge crosses both triangles; count each wall once.
    let mut walls: Vec<(f32, bool)> = Vec::with_capacity(crossings.len());
    for &(t, into) in crossings {
        if walls.last().map_or(true, |&(last, _)| t > last + 1e-5) {
            walls.push((t, into));
        }
    }
    let mut spans: Vec<(f32, f32)> = Vec::new();
    let mut open: Vec<f32> = Vec::new();
    let mut nested = true;
    for &(t, into) in &walls {
        if into {
            open.push(t);
        } else if let Some(start) = open.pop() {
            spans.push((start, t));
        } else {
            nested = false;
            break;
        }
    }
    if !nested || !open.is_empty() {
        spans = walls
            .chunks(2)
            .map(|c| (c[0].0, c.get(1).map_or(c[0].0, |w| w.0)))
            .collect();
    }
    let mid = |p: &(f32, f32)| (p.0 + p.1) * 0.5;
    let best = spans
        .iter()
        .filter(|p| near >= p.0 && near <= p.1)
        .min_by(|a, b| (a.1 - a.0).total_cmp(&(b.1 - b.0)))
        .or_else(|| {
            spans
                .iter()
                .min_by(|a, b| (mid(a) - near).abs().total_cmp(&(mid(b) - near).abs()))
        })?;
    Some(origin + dir * mid(best))
}

/// One brush dab: vertices within `radius` of `center` move toward `bone` (or away with `subtract`),
/// strongest in the middle. Weight taken from a vertex that only `bone` owns goes to its parent.
/// Returns how many vertices changed.
pub fn paint_weights(
    model: &mut Model,
    positions: &[Vec<Vec3>],
    center: Vec3,
    radius: f32,
    strength: f32,
    bone: usize,
    subtract: bool,
) -> usize {
    let fallback = model.skeleton.bones.get(bone).and_then(|b| b.parent);
    let b = bone as u32;
    let mut changed = 0;
    for (prim, ps) in model.primitives.iter_mut().zip(positions) {
        for (v, p) in prim.vertices.iter_mut().zip(ps) {
            let dist = p.distance(center);
            if dist >= radius {
                continue;
            }
            let f = 1.0 - dist / radius;
            let a = (strength * f * f).clamp(0.0, 1.0);
            let mut ws: Vec<(u32, f32)> = (0..4)
                .filter(|&k| v.weights[k] > 0.0)
                .map(|k| (v.joints[k], v.weights[k]))
                .collect();
            let total: f32 = ws.iter().map(|w| w.1).sum();
            if total <= 0.0 {
                continue;
            }
            let cur = ws.iter().filter(|w| w.0 == b).map(|w| w.1).sum::<f32>() / total;
            let new = if subtract { cur * (1.0 - a) } else { cur + (1.0 - cur) * a };
            let others = 1.0 - cur;
            ws.retain(|w| w.0 != b);
            if others > 1e-6 {
                let k = (1.0 - new) / others;
                for w in &mut ws {
                    w.1 = w.1 / total * k;
                }
            } else if let Some(pb) = fallback.filter(|_| new < 1.0) {
                ws = vec![(pb as u32, 1.0 - new)];
            } else {
                continue;
            }
            ws.push((b, new));
            (v.joints, v.weights) = pack_weights(ws);
            changed += 1;
        }
    }
    changed
}

/// Quadruped (dog / wolf / horse / beast) skeleton template sized to `(bounds_min, bounds_max)`.
pub fn quadruped_template(bounds_min: Vec3, bounds_max: Vec3) -> RigDraft {
    let cx = (bounds_min.x + bounds_max.x) * 0.5;
    let cy = bounds_min.y;
    let cz = (bounds_min.z + bounds_max.z) * 0.5;
    let h = (bounds_max.y - bounds_min.y).max(0.2);
    let len = (bounds_max.z - bounds_min.z).max(0.3);
    let wid = (bounds_max.x - bounds_min.x).max(0.2);
    let mut d = RigDraft {
        joints: Vec::new(),
        mirror_x: Some(cx),
    };
    let p = |rx: f32, ry: f32, rz: f32| Vec3::new(cx + rx * wid, cy + ry * h, cz + rz * len);

    let root = d.push("root", None, p(0.0, 0.0, 0.0), false);
    let pelvis = d.push("pelvis", Some(root), p(0.0, 0.62, -0.22), true);
    let spine1 = d.push("spine_01", Some(pelvis), p(0.0, 0.66, -0.02), true);
    let spine2 = d.push("spine_02", Some(spine1), p(0.0, 0.68, 0.16), true);
    let neck = d.push("neck_01", Some(spine2), p(0.0, 0.78, 0.30), true);
    let _head = d.push("head", Some(neck), p(0.0, 0.88, 0.42), true);
    let t1 = d.push("tail_01", Some(pelvis), p(0.0, 0.64, -0.34), true);
    let t2 = d.push("tail_02", Some(t1), p(0.0, 0.60, -0.46), true);
    let _t3 = d.push("tail_03", Some(t2), p(0.0, 0.54, -0.56), true);

    for (side, sx) in [("l", 0.24_f32), ("r", -0.24_f32)] {
        // Foreleg (mapped as upperarm/lowerarm/hand for compatibility)
        let sh = d.push(&format!("upperarm_{side}"), Some(spine2), p(sx, 0.58, 0.22), true);
        let el = d.push(&format!("lowerarm_{side}"), Some(sh), p(sx, 0.32, 0.20), true);
        let _pa = d.push(&format!("hand_{side}"), Some(el), p(sx, 0.05, 0.24), true);
        // Hindleg
        let th = d.push(&format!("thigh_{side}"), Some(pelvis), p(sx, 0.58, -0.24), true);
        let ca = d.push(&format!("calf_{side}"), Some(th), p(sx, 0.30, -0.30), true);
        let _fo = d.push(&format!("foot_{side}"), Some(ca), p(sx, 0.05, -0.22), true);
    }
    d
}

/// Winged humanoid (angel / demon / dragon-kin) template: standard humanoid + 3-segment L/R wings + tail.
pub fn winged_humanoid_template(bounds_min: Vec3, bounds_max: Vec3) -> RigDraft {
    let mut d = humanoid_template(bounds_min, bounds_max);
    let h = (bounds_max.y - bounds_min.y).max(0.2);
    let cx = (bounds_min.x + bounds_max.x) * 0.5;
    let chest = d
        .joints
        .iter()
        .position(|j| j.name == "spine_03")
        .unwrap_or(0);
    let pelvis = d
        .joints
        .iter()
        .position(|j| j.name == "pelvis")
        .unwrap_or(0);
    let cpos = d.joints[chest].pos;
    for (side, dir) in [("l", 1.0_f32), ("r", -1.0_f32)] {
        let w1 = d.push(&format!("wing_01_{side}"), Some(chest), cpos + Vec3::new(dir * 0.14 * h, 0.05 * h, -0.08 * h), true);
        let w2 = d.push(&format!("wing_02_{side}"), Some(w1), cpos + Vec3::new(dir * 0.34 * h, 0.18 * h, -0.14 * h), true);
        let _w3 = d.push(&format!("wing_03_{side}"), Some(w2), cpos + Vec3::new(dir * 0.56 * h, 0.08 * h, -0.18 * h), true);
    }
    let ppos = d.joints[pelvis].pos;
    let t1 = d.push("tail_01", Some(pelvis), ppos + Vec3::new(0.0, -0.05 * h, -0.14 * h), true);
    let _t2 = d.push("tail_02", Some(t1), ppos + Vec3::new(0.0, -0.12 * h, -0.30 * h), true);
    d.mirror_x = Some(cx);
    d
}

/// Arachnid / multi-legged boss template (thorax + abdomen + 8 articulated legs).
pub fn arachnid_template(bounds_min: Vec3, bounds_max: Vec3) -> RigDraft {
    let cx = (bounds_min.x + bounds_max.x) * 0.5;
    let cy = bounds_min.y;
    let cz = (bounds_min.z + bounds_max.z) * 0.5;
    let h = (bounds_max.y - bounds_min.y).max(0.2);
    let len = (bounds_max.z - bounds_min.z).max(0.3);
    let wid = (bounds_max.x - bounds_min.x).max(0.3);
    let mut d = RigDraft {
        joints: Vec::new(),
        mirror_x: Some(cx),
    };
    let p = |rx: f32, ry: f32, rz: f32| Vec3::new(cx + rx * wid, cy + ry * h, cz + rz * len);

    let root = d.push("root", None, p(0.0, 0.0, 0.0), false);
    let thorax = d.push("pelvis", Some(root), p(0.0, 0.45, 0.08), true);
    let _head = d.push("head", Some(thorax), p(0.0, 0.45, 0.32), true);
    let _abd = d.push("tail_01", Some(thorax), p(0.0, 0.55, -0.28), true);

    let z_rows = [0.22_f32, 0.10, -0.04, -0.16];
    for (idx, &zr) in z_rows.iter().enumerate() {
        for (side, sx) in [("l", 1.0_f32), ("r", -1.0_f32)] {
            let coxa = d.push(&format!("leg{}_01_{side}", idx + 1), Some(thorax), p(sx * 0.14, 0.45, zr), true);
            let femur = d.push(&format!("leg{}_02_{side}", idx + 1), Some(coxa), p(sx * 0.34, 0.72, zr * 1.1), true);
            let _tarsus = d.push(&format!("leg{}_03_{side}", idx + 1), Some(femur), p(sx * 0.48, 0.04, zr * 1.25), true);
        }
    }
    d
}

/// Laplacian smoothing pass over skin weights across adjacent triangle vertices (`strength` in `0..1`).
pub fn smooth_model_weights(model: &mut Model, strength: f32) -> usize {
    let a = strength.clamp(0.05, 0.9);
    let mut touched = 0usize;
    for prim in &mut model.primitives {
        let n = prim.vertices.len();
        if n == 0 || prim.indices.len() < 3 {
            continue;
        }
        let mut adj: Vec<Vec<usize>> = vec![Vec::new(); n];
        for tri in prim.indices.chunks_exact(3) {
            let (i0, i1, i2) = (tri[0] as usize, tri[1] as usize, tri[2] as usize);
            if i0 < n && i1 < n && i2 < n {
                adj[i0].extend([i1, i2]);
                adj[i1].extend([i0, i2]);
                adj[i2].extend([i0, i1]);
            }
        }
        let orig = prim.vertices.clone();
        for i in 0..n {
            if adj[i].is_empty() {
                continue;
            }
            let mut accum: HashMap<u32, f32> = HashMap::new();
            for k in 0..4 {
                if orig[i].weights[k] > 0.0 {
                    *accum.entry(orig[i].joints[k]).or_insert(0.0) += orig[i].weights[k] * (1.0 - a);
                }
            }
            let inv_deg = a / (adj[i].len() as f32);
            for &nb in &adj[i] {
                for k in 0..4 {
                    if orig[nb].weights[k] > 0.0 {
                        *accum.entry(orig[nb].joints[k]).or_insert(0.0) += orig[nb].weights[k] * inv_deg;
                    }
                }
            }
            let ws: Vec<(u32, f32)> = accum.into_iter().collect();
            (prim.vertices[i].joints, prim.vertices[i].weights) = pack_weights(ws);
            touched += 1;
        }
    }
    touched
}

/// Mirrors skin weights from the `+X` (left) half of `model` onto the `-X` (right) half,
/// swapping `_l`/`_r` mirror bone indices automatically.
pub fn mirror_model_weights_lr(model: &mut Model) -> usize {
    let mirror_bone: Vec<usize> = (0..model.skeleton.bones.len())
        .map(|i| find_mirror_bone(&model.skeleton, i).unwrap_or(i))
        .collect();
    let cx = (model.bounds_min.x + model.bounds_max.x) * 0.5;
    let mut mirrored = 0usize;

    for prim in &mut model.primitives {
        let left_verts: Vec<(Vec3, [u32; 4], [f32; 4])> = prim
            .vertices
            .iter()
            .filter(|v| v.position[0] >= cx - 1e-3)
            .map(|v| (Vec3::from(v.position), v.joints, v.weights))
            .collect();
        if left_verts.is_empty() {
            continue;
        }
        for v in &mut prim.vertices {
            if v.position[0] >= cx - 1e-3 {
                continue;
            }
            let query = Vec3::new(2.0 * cx - v.position[0], v.position[1], v.position[2]);
            if let Some((_, lj, lw)) = left_verts
                .iter()
                .min_by(|a, b| a.0.distance_squared(query).total_cmp(&b.0.distance_squared(query)))
            {
                let mut nj = *lj;
                for j in &mut nj {
                    if let Some(&mb) = mirror_bone.get(*j as usize) {
                        *j = mb as u32;
                    }
                }
                v.joints = nj;
                v.weights = *lw;
                mirrored += 1;
            }
        }
    }
    mirrored
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ik::detect_humanoid_chains;
    use crate::mesh::{MeshPrimitive, SkinnedVertex};

    /// Closed tube around the segment `a`..`b`, outward normals.
    fn tube(a: Vec3, b: Vec3, r: f32) -> MeshPrimitive {
        let (rings, segs) = (21, 16);
        let axis = (b - a).normalize();
        let side = axis.any_orthonormal_vector();
        let mut vertices = Vec::new();
        for i in 0..rings {
            let c = a + (b - a) * (i as f32 / (rings - 1) as f32);
            for k in 0..segs {
                let ang = k as f32 / segs as f32 * std::f32::consts::TAU;
                let n = Quat::from_axis_angle(axis, ang) * side;
                vertices.push(SkinnedVertex {
                    position: (c + n * r).to_array(),
                    normal: n.to_array(),
                    uv: [0.0, 0.0],
                    joints: [0; 4],
                    weights: [1.0, 0.0, 0.0, 0.0],
                });
            }
        }
        let mut indices = Vec::new();
        for i in 0..rings - 1 {
            for k in 0..segs {
                let (p, q) = ((i * segs + k) as u32, (i * segs + (k + 1) % segs) as u32);
                let (p2, q2) = (p + segs as u32, q + segs as u32);
                indices.extend([p, q, p2, q, q2, p2]);
            }
        }
        for (center, n, ring) in [(a, -axis, 0), (b, axis, rings - 1)] {
            let c = vertices.len() as u32;
            vertices.push(SkinnedVertex {
                position: center.to_array(),
                normal: n.to_array(),
                uv: [0.0, 0.0],
                joints: [0; 4],
                weights: [1.0, 0.0, 0.0, 0.0],
            });
            for k in 0..segs {
                indices.extend([c, (ring * segs + k) as u32, (ring * segs + (k + 1) % segs) as u32]);
            }
        }
        MeshPrimitive {
            name: "tube".into(),
            vertices,
            indices,
            material_index: None,
            morph_targets: Vec::new(),
        }
    }

    /// Loaded like an unrigged mesh: one node bone, vertices already in model space.
    fn unrigged(primitives: Vec<MeshPrimitive>) -> Model {
        let mut m = Model {
            name: "mesh".into(),
            skeleton: Skeleton {
                bones: vec![Bone {
                    name: "mesh".into(),
                    parent: None,
                    rest_local: Transform::IDENTITY,
                    inverse_bind: Mat4::IDENTITY,
                }],
            },
            primitives,
            materials: Vec::new(),
            clips: Vec::new(),
            bounds_min: Vec3::ZERO,
            bounds_max: Vec3::ZERO,
        };
        (m.bounds_min, m.bounds_max) = m.compute_bounds();
        m
    }

    fn weight_of(v: &SkinnedVertex, bone: u32) -> f32 {
        (0..4).filter(|&k| v.joints[k] == bone).map(|k| v.weights[k]).sum()
    }

    fn limb() -> (Model, RigDraft) {
        let model = unrigged(vec![tube(Vec3::ZERO, Vec3::X * 2.0, 0.1)]);
        let mut d = RigDraft::default();
        let a = d.add_joint("arm", None, Vec3::ZERO);
        d.add_joint("arm", Some(a), Vec3::X);
        (model, d)
    }

    #[test]
    fn template_fits_the_bounds_and_is_found_as_a_humanoid() {
        let (lo, hi) = (Vec3::new(-0.9, 0.0, -0.15), Vec3::new(0.9, 1.8, 0.15));
        let t_pose = humanoid_template(lo, hi);
        let find = |d: &RigDraft, n: &str| d.joints.iter().position(|j| j.name == n).unwrap();
        let (up, hand) = (find(&t_pose, "upperarm_l"), find(&t_pose, "hand_l"));
        assert!((t_pose.joints[hand].pos.y - t_pose.joints[up].pos.y).abs() < 1e-4, "T-pose arm is level");
        assert!(t_pose.joints[hand].pos.x > 0.5, "left hand on +X");

        let a_pose = humanoid_template(Vec3::new(-0.6, 0.0, -0.15), Vec3::new(0.6, 1.8, 0.15));
        let (up, hand) = (find(&a_pose, "upperarm_l"), find(&a_pose, "hand_l"));
        assert!(a_pose.joints[hand].pos.y < a_pose.joints[up].pos.y - 0.2, "narrow mesh: arms angle down");

        let skel = build_skeleton(&t_pose, &bone_tails(&t_pose, 2.5, |_, _| None));
        let chains = detect_humanoid_chains(&skel);
        assert_eq!(chains.pelvis, Some(find(&t_pose, "pelvis")));
        assert_eq!(chains.spine_chain.len(), 3);
        for limb in [&chains.left_arm, &chains.right_arm, &chains.left_leg, &chains.right_leg] {
            assert!(limb.is_some(), "every limb is detected for IK");
        }
        assert_eq!(chains.left_arm.as_ref().unwrap().end, find(&t_pose, "hand_l"));
        assert_eq!(t_pose.mirror_of(find(&t_pose, "calf_l")), Some(find(&t_pose, "calf_r")));
        assert_eq!(t_pose.mirror_of(find(&t_pose, "head")), None);
    }

    #[test]
    fn fitted_template_ignores_a_tail_and_reads_the_arm_angle() {
        // A-pose body (arms 45° down) with a tail sticking out to +X: the bounds centre sits
        // 0.3 off the body, which is what threw the plain template off on real meshes. The legs
        // stand wider than the template's, so its leg bones start out in the gap between them.
        let mut parts = vec![
            tube(Vec3::new(0.0, 0.9, 0.0), Vec3::new(0.0, 1.45, 0.0), 0.15),
            tube(Vec3::new(0.0, 1.5, 0.0), Vec3::new(0.0, 1.75, 0.0), 0.1),
            tube(Vec3::new(0.1, 0.9, 0.0), Vec3::new(1.2, 0.6, -0.3), 0.05),
        ];
        for s in [1.0f32, -1.0] {
            parts.push(tube(Vec3::new(s * 0.17, 0.05, 0.0), Vec3::new(s * 0.17, 0.9, 0.0), 0.06));
            let shoulder = Vec3::new(s * 0.2, 1.43, 0.0);
            parts.push(tube(shoulder, shoulder + Vec3::new(s, -1.0, 0.0).normalize() * 0.55, 0.05));
        }
        let model = unrigged(parts);
        assert!((model.bounds_min.x + model.bounds_max.x) * 0.5 > 0.25, "the tail skews the bounds");

        let d = fit_humanoid_template(&model);
        let at = |n: &str| d.joints.iter().find(|j| j.name == n).unwrap().pos;
        assert!(at("pelvis").x.abs() < 0.03 && at("spine_02").x.abs() < 0.03, "centre line on the body");
        assert!(d.mirror_x.unwrap().abs() < 0.03);
        let arm = at("hand_l") - at("upperarm_l");
        let angle = (-arm.y).atan2(arm.x).to_degrees();
        assert!((30.0..=60.0).contains(&angle), "A-pose arm angle read from the mesh: {angle}");
        assert!(at("hand_r").x < -0.3 && at("thigh_l").x > 0.0, "sides stay apart");
        for n in ["calf_l", "foot_l", "calf_r"] {
            assert!((at(n).x.abs() - 0.17).abs() < 0.02, "{n} moved into the leg: {}", at(n).x);
        }
    }

    #[test]
    fn skeleton_reproduces_the_joint_positions_and_binds_to_identity() {
        let d = humanoid_template(Vec3::new(-0.9, 0.0, -0.15), Vec3::new(0.9, 1.8, 0.15));
        let skel = build_skeleton(&d, &bone_tails(&d, 2.5, |_, _| None));
        let world = skel.compute_world_matrices(&skel.rest_pose());
        for (i, j) in d.joints.iter().enumerate() {
            assert!(world[i].transform_point3(Vec3::ZERO).distance(j.pos) < 1e-4, "{}", j.name);
        }
        for m in skel.compute_skin_matrices(&skel.rest_pose()) {
            assert!(m.abs_diff_eq(Mat4::IDENTITY, 1e-4));
        }
    }

    #[test]
    fn limb_weights_split_at_the_joint_and_follow_the_bone() {
        let (mut model, d) = limb();
        apply_rig(&mut model, &d).unwrap();
        let verts = &model.primitives[0].vertices;
        for v in verts {
            assert!((v.weights.iter().sum::<f32>() - 1.0).abs() < 1e-5);
            let x = v.position[0];
            if x < 0.7 {
                assert!(weight_of(v, 0) > 0.99, "upper part follows bone 0 at x={x}");
            } else if x > 1.3 {
                assert!(weight_of(v, 1) > 0.99, "lower part follows bone 1 at x={x}");
            } else if (x - 1.0).abs() < 1e-3 {
                assert!(weight_of(v, 0) > 0.3 && weight_of(v, 1) > 0.3, "blend at the joint");
            }
        }
        // Bend the second bone 90 degrees: the tip swings up.
        let mut pose = model.skeleton.rest_pose();
        pose[1].rotation = Quat::from_rotation_z(std::f32::consts::FRAC_PI_2) * pose[1].rotation;
        let posed = skinned_positions(&model, &model.skeleton.compute_skin_matrices(&pose));
        let tip = verts
            .iter()
            .zip(&posed[0])
            .find(|(v, _)| v.position[0] > 1.99)
            .map(|(_, p)| *p)
            .unwrap();
        assert!((tip.x - 1.0).abs() < 0.12 && (tip.y - 1.0).abs() < 0.12, "tip moved to {tip}");
    }

    #[test]
    fn a_bone_behind_a_gap_does_not_grab_the_neighbouring_piece() {
        // Thick body A and thin arm B, side by side with a gap. A's facing side is closer to B's
        // bone than to its own, so straight-line distance alone would hand it to B.
        let mut model = unrigged(vec![
            tube(Vec3::ZERO, Vec3::Y, 0.1),
            tube(Vec3::new(0.16, 0.0, 0.0), Vec3::new(0.16, 1.0, 0.0), 0.02),
        ]);
        let mut d = RigDraft::default();
        let root = d.add_joint("root", None, Vec3::new(0.08, -0.2, 0.0));
        d.joints[root].deform = false;
        let a = d.add_joint("a", Some(root), Vec3::ZERO);
        let a_tip = d.add_joint("a_tip", Some(a), Vec3::Y);
        let b = d.add_joint("b", Some(root), Vec3::new(0.16, 0.0, 0.0));
        let b_tip = d.add_joint("b_tip", Some(b), Vec3::new(0.16, 1.0, 0.0));
        d.joints[a_tip].deform = false;
        d.joints[b_tip].deform = false;
        apply_rig(&mut model, &d).unwrap();
        for v in &model.primitives[0].vertices {
            assert!(weight_of(v, a as u32) > 0.999, "body vertex {:?} leaks to b", v.position);
        }
        for v in &model.primitives[1].vertices {
            assert!(weight_of(v, b as u32) > 0.999, "arm vertex {:?} leaks to a", v.position);
        }
    }

    #[test]
    fn painting_moves_weight_and_keeps_the_sum_at_one() {
        let (mut model, d) = limb();
        apply_rig(&mut model, &d).unwrap();
        let rest = skinned_positions(&model, &model.skeleton.compute_skin_matrices(&model.skeleton.rest_pose()));
        let center = Vec3::new(0.3, 0.1, 0.0);
        let n = paint_weights(&mut model, &rest, center, 0.2, 0.5, 1, false);
        assert!(n > 0);
        let near = |m: &Model| {
            m.primitives[0]
                .vertices
                .iter()
                .min_by(|a, b| {
                    Vec3::from(a.position).distance(center).total_cmp(&Vec3::from(b.position).distance(center))
                })
                .copied()
                .unwrap()
        };
        let v = near(&model);
        assert!(weight_of(&v, 1) > 0.4, "added to bone 1");
        for v in &model.primitives[0].vertices {
            assert!((v.weights.iter().sum::<f32>() - 1.0).abs() < 1e-5);
        }
        // Taking weight from a vertex only bone 1 owns hands it to its parent, bone 0.
        let tip = Vec3::new(1.9, 0.1, 0.0);
        paint_weights(&mut model, &rest, tip, 0.15, 1.0, 1, true);
        let v = model.primitives[0]
            .vertices
            .iter()
            .find(|v| Vec3::from(v.position).distance(tip) < 0.03)
            .unwrap();
        assert!(weight_of(v, 0) > 0.9, "parent took the weight");
        // The root has no parent: subtracting from a vertex only it owns changes nothing.
        let root_only = Vec3::new(1.0, 0.1, 0.0) - Vec3::X * 0.9;
        let w = |m: &Model| {
            m.primitives[0]
                .vertices
                .iter()
                .find(|v| Vec3::from(v.position).distance(root_only) < 0.03)
                .map(|v| weight_of(v, 0))
                .unwrap()
        };
        let before = w(&model);
        assert!(before > 0.99);
        paint_weights(&mut model, &rest, root_only, 0.05, 1.0, 0, true);
        assert_eq!(w(&model), before);
    }

    #[test]
    fn a_click_lands_inside_the_tube() {
        let (model, _) = limb();
        let rest = skinned_positions(&model, &[Mat4::IDENTITY]);
        // Off the ring and seam lines, so no ray grazes a shared edge.
        let origin = Vec3::new(0.55, 0.013, 5.0);
        let hits = ray_hits(&model, &rest, origin, -Vec3::Z);
        assert_eq!(hits.len(), 2, "front and back wall");
        let p = interior_point(&hits, origin, -Vec3::Z).unwrap();
        assert!(p.distance(Vec3::new(0.55, 0.013, 0.0)) < 0.01, "{p}");
        assert!(ray_hits(&model, &rest, origin, Vec3::Z).is_empty());
    }

    #[test]
    fn interior_point_near_keeps_the_piece_the_joint_is_in() {
        let o = Vec3::ZERO;
        let d = Vec3::Z;
        // An arm from 1 to 2, the torso from 3 to 7 behind it.
        let side_by_side = [(1.0, true), (2.0, false), (3.0, true), (7.0, false)];
        let at = |c: &[(f32, bool)], near: f32| interior_point_near(c, o, d, near).unwrap().z;
        assert_eq!(at(&side_by_side, 1.4), 1.5, "inside the arm: middle of the arm");
        assert_eq!(at(&side_by_side, 6.0), 5.0, "inside the torso: middle of the torso, not the arm");
        assert_eq!(at(&side_by_side, 0.0), 1.5, "in front of everything: the nearest piece");
        assert_eq!(at(&side_by_side, 2.6), 1.5, "between pieces: the piece whose middle is closer");
        assert_eq!(at(&side_by_side, 9.0), 5.0);
        // A coat from 1 to 6 around a body from 2 to 5.
        let nested = [(1.0, true), (2.0, true), (5.0, false), (6.0, false)];
        assert_eq!(at(&nested, 3.0), 3.5, "inside the body: middle of the body, not the coat");
        assert_eq!(at(&nested, 1.5), 3.5, "between coat and body: the coat's middle");
        // Flipped faces: crossings pair up in order.
        let flipped = [(1.0, false), (2.0, true), (3.0, false), (7.0, true)];
        assert_eq!(at(&flipped, 6.0), 5.0);
        // A grazed shared edge gives the same wall twice; it counts once.
        assert_eq!(at(&[(1.0, true), (1.0, true), (2.0, false)], 1.5), 1.5);
        assert!(interior_point_near(&[], o, d, 1.0).is_none());
    }

    #[test]
    fn a_dragged_joint_lands_in_the_middle_of_the_tube() {
        let (model, _) = limb();
        let rest = skinned_positions(&model, &[Mat4::IDENTITY]);
        let origin = Vec3::new(0.55, 0.013, 5.0);
        let crossings = ray_crossings(&model, &rest, origin, -Vec3::Z);
        assert_eq!(
            crossings.iter().map(|c| c.1).collect::<Vec<_>>(),
            [true, false],
            "into the front wall, out of the back"
        );
        // The joint was left near the front wall, as a drag from the front view leaves it.
        let near = crossings[0].0 + 0.001;
        let p = interior_point_near(&crossings, origin, -Vec3::Z, near).unwrap();
        assert!(p.distance(Vec3::new(0.55, 0.013, 0.0)) < 0.01, "{p}");
    }

    #[test]
    fn draft_edits_keep_names_unique_and_parents_valid() {
        let mut d = RigDraft::default();
        let a = d.add_joint("tail", Some(5), Vec3::ZERO);
        assert_eq!(d.joints[a].parent, None, "first joint is the root");
        let b = d.add_joint("tail", None, Vec3::Y);
        let c = d.add_joint("tail", Some(b), Vec3::Y * 2.0);
        assert_eq!(d.joints[b].parent, Some(a), "no parent given: hangs off the root");
        assert_eq!(
            d.joints.iter().map(|j| j.name.as_str()).collect::<Vec<_>>(),
            ["tail_01", "tail_02", "tail_03"]
        );
        assert!(d.remove_joint(a).is_err(), "root with children stays");
        d.remove_joint(b).unwrap();
        assert_eq!(d.joints[c - 1].parent, Some(a), "child moved up to the grandparent");
        assert_eq!(d.add_joint(" ", None, Vec3::ZERO), 2);
        assert_eq!(d.joints[2].name, "bone_01");

        let mut t = humanoid_template(Vec3::new(-0.9, 0.0, -0.15), Vec3::new(0.9, 1.8, 0.15));
        let l = t.joints.iter().position(|j| j.name == "hand_l").unwrap();
        let r = t.mirror_of(l).unwrap();
        t.move_joint(l, Vec3::new(0.7, 1.2, 0.1), Some(0.0));
        assert_eq!(t.joints[r].pos, Vec3::new(-0.7, 1.2, 0.1));
    }

    #[test]
    fn rigged_mesh_survives_a_glb_round_trip() {
        let (mut model, d) = limb();
        apply_rig(&mut model, &d).unwrap();
        let path = std::env::temp_dir().join(format!("animstudio_rig_{}.glb", std::process::id()));
        crate::io::export_glb(&path, &model, &[]).unwrap();
        let back = crate::io::load_model(&path);
        let _ = std::fs::remove_file(&path);
        let back = back.unwrap();
        let names = |m: &Model| m.skeleton.bones.iter().map(|b| b.name.clone()).collect::<Vec<_>>();
        assert_eq!(names(&back), names(&model));
        let posed = |m: &Model| {
            let mut pose = m.skeleton.rest_pose();
            pose[1].rotation = Quat::from_rotation_z(1.0) * pose[1].rotation;
            skinned_positions(m, &m.skeleton.compute_skin_matrices(&pose))
        };
        let (a, b) = (posed(&model), posed(&back));
        assert_eq!(a[0].len(), b[0].len());
        for (p, q) in a[0].iter().zip(&b[0]) {
            assert!(p.distance(*q) < 1e-3, "{p} vs {q}");
        }
    }

    #[test]
    fn real_character_auto_weights_agree_with_the_artist_and_keep_sides_apart() {
        let path = std::path::Path::new(r"D:\3dmaking\outputs\heavenly_demon_motion\HeavenlyDemon_motions.glb");
        if !path.exists() {
            eprintln!("skipped: {} missing", path.display());
            return;
        }
        let artist = crate::io::load_model(path).unwrap();
        let mut model = artist.clone();
        let started = std::time::Instant::now();
        apply_rig(&mut model, &RigDraft::from_model(&artist)).unwrap();
        let dominant = |v: &SkinnedVertex| v.joints[(0..4).max_by(|&a, &b| v.weights[a].total_cmp(&v.weights[b])).unwrap()];
        let (lo, hi) = (model.bounds_min, model.bounds_max);
        let (cx, h) = ((lo.x + hi.x) * 0.5, hi.y - lo.y);
        let names = &model.skeleton.bones;
        let (mut same, mut total, mut leaks) = (0, 0, 0);
        for (pa, pm) in artist.primitives.iter().zip(&model.primitives) {
            for (va, vm) in pa.vertices.iter().zip(&pm.vertices) {
                assert!((vm.weights.iter().sum::<f32>() - 1.0).abs() < 1e-4);
                total += 1;
                same += (dominant(va) == dominant(vm)) as usize;
                // Clearly on the character's right: no weight from any left bone.
                if vm.position[0] < cx - 0.1 * h {
                    leaks += (0..4)
                        .filter(|&k| vm.weights[k] > 0.0 && names[vm.joints[k] as usize].name.ends_with("_l"))
                        .count();
                }
            }
        }
        let agree = same as f32 / total as f32;
        eprintln!("{total} vertices, {} bones: {:?}, same main bone as the artist {:.0}%", names.len(), started.elapsed(), agree * 100.0);
        assert_eq!(leaks, 0, "right-side vertices weighted to left bones");
        // Measured 82% on this model (the artist also uses twist bones, which split the same limb).
        assert!(agree > 0.75, "auto weights far from the artist's: {agree}");
    }
}