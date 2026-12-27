//! Offline locomotion review. Topology stays fixed while skinned bounds are refitted.
//! The two independent ray bases reject open seams and grazing triangles.
use super::*;
use crate::motion_ops::AttachedProp;
use glam::{Mat4 as M, Vec3 as V};
type Tri = [usize; 3];
#[derive(Clone, Copy)]
struct Box3 {
    l: V,
    h: V,
}
impl Box3 {
    fn empty() -> Self {
        Self {
            l: V::splat(f32::INFINITY),
            h: V::splat(-f32::INFINITY),
        }
    }
    fn extend(&mut self, x: V) {
        self.l = self.l.min(x);
        self.h = self.h.max(x);
    }
    fn inside(&self, x: V) -> bool {
        x.cmpge(self.l).all() && x.cmple(self.h).all()
    }
    fn intersects(&self, b: Box3) -> bool {
        self.l.cmple(b.h).all() && self.h.cmpge(b.l).all()
    }
    fn entry(&self, p: V, inv: V) -> f32 {
        let a = (self.l - p) * inv;
        let b = (self.h - p) * inv;
        let near = a.min(b).max_element().max(0.);
        if near <= a.max(b).min_element() {
            near
        } else {
            f32::INFINITY
        }
    }
    fn distance_squared(&self, p: V) -> f32 {
        p.clamp(self.l, self.h).distance_squared(p)
    }
}
struct Node {
    bounds: Box3,
    start: usize,
    end: usize,
    children: Option<Box<[Node; 2]>>,
}
impl Node {
    fn build(v: &[V], ts: &mut [Tri], start: usize) -> Self {
        let mut b = Box3::empty();
        for t in ts.iter() {
            for &i in t {
                b.extend(v[i]);
            }
        }
        let n = ts.len();
        let mut children = None;
        if n > 7 {
            let sz = b.h - b.l;
            let axis = if sz.x > sz.y && sz.x > sz.z {
                0
            } else if sz.y > sz.z {
                1
            } else {
                2
            };
            let ctr = |t: &Tri| t.iter().map(|&i| v[i][axis]).sum::<f32>();
            ts.select_nth_unstable_by(n / 2, |a, b| ctr(a).total_cmp(&ctr(b)));
            let (l, r) = ts.split_at_mut(n / 2);
            children = Some(Box::new([
                Self::build(v, l, start),
                Self::build(v, r, start + n / 2),
            ]));
        }
        Self {
            bounds: b,
            start,
            end: start + n,
            children,
        }
    }
    fn refit(&mut self, v: &[V], ts: &[Tri]) -> Box3 {
        let mut b = Box3::empty();
        if let Some(c) = &mut self.children {
            for z in c.iter_mut() {
                let w = z.refit(v, ts);
                b.extend(w.l);
                b.extend(w.h)
            }
        } else {
            for t in &ts[self.start..self.end] {
                for &i in t {
                    b.extend(v[i]);
                }
            }
        }
        self.bounds = b;
        b
    }
    fn cast(&self, v: &[V], ts: &[Tri], p: V, d: V, inv: V, best: &mut (f32, f32, usize)) {
        if let Some(c) = &self.children {
            let t = [c[0].bounds.entry(p, inv), c[1].bounds.entry(p, inv)];
            let near = usize::from(t[1] < t[0]);
            for i in [near, 1 - near] {
                if t[i] <= best.0 {
                    c[i].cast(v, ts, p, d, inv, best);
                }
            }
            return;
        }
        for (j, t) in ts[self.start..self.end].iter().enumerate() {
            let [a, b, c] = t.map(|i| v[i]);
            let e = b - a;
            let f = c - a;
            let h = d.cross(f);
            let det = e.dot(h);
            if det.abs() < 1e-13 {
                continue;
            }
            let s = p - a;
            let u = s.dot(h) / det;
            if u <= 1e-5 || u >= 0.99999 {
                continue;
            }
            let q = s.cross(e);
            let y = d.dot(q) / det;
            if y <= 1e-5 || y + u >= 0.99999 {
                continue;
            }
            let r = f.dot(q) / det;
            if r > 1e-5 && (r < best.0 || (r == best.0 && self.start + j < best.2)) {
                *best = (r, -det, self.start + j)
            }
        }
    }

    fn section(&self, v: &[V], ts: &[Tri], a: Tri, bb: Box3, ct: &mut usize) {
        if !self.bounds.intersects(bb) {
            return;
        }
        if let Some(c) = &self.children {
            for z in c.iter() {
                z.section(v, ts, a, bb, ct)
            }
            return;
        }
        let x = a.map(|i| v[i].as_dvec3());
        let n = (x[1] - x[0]).cross(x[2] - x[0]).normalize_or_zero();
        for &b in &ts[self.start..self.end] {
            if a.iter().any(|i| b.contains(i)) {
                continue;
            }
            let mut bounds = Box3::empty();
            for i in b {
                bounds.extend(v[i]);
            }
            if !bb.intersects(bounds) {
                continue;
            }
            let y = b.map(|i| v[i].as_dvec3());
            let m = (y[1] - y[0]).cross(y[2] - y[0]).normalize_or_zero();
            let dir = n.cross(m).normalize_or_zero();
            let span = |tri: [glam::DVec3; 3], p: glam::DVec3, z: glam::DVec3| {
                let d = tri.map(|a| (a - p).dot(z));
                let mut s = f64::INFINITY;
                let mut t = f64::NEG_INFINITY;
                for i in 0..3 {
                    let j = (i + 1) % 3;
                    if d[i] * d[j] < 0. && d[i].abs().min(d[j].abs()) > 1e-8 {
                        let proj = tri[i].lerp(tri[j], d[i] / (d[i] - d[j])).dot(dir);
                        s = s.min(proj);
                        t = t.max(proj);
                    }
                }
                (s, t)
            };
            let (l, h) = span(x, y[0], m);
            let (u, w) = span(y, x[0], n);
            let delta = 100. * (h.min(w) - l.max(u)) as f32;
            if delta > 0.001 {
                *ct += 1;
            }
        }
    }
    fn closest(&self, v: &[V], ts: &[Tri], p: V, best: &mut (f32, usize)) {
        if let Some(c) = &self.children {
            let d = [
                c[0].bounds.distance_squared(p),
                c[1].bounds.distance_squared(p),
            ];
            let near = usize::from(d[1] < d[0]);
            for i in [near, 1 - near] {
                if d[i] < best.0 {
                    c[i].closest(v, ts, p, best);
                }
            }
            return;
        }
        for (j, t) in ts[self.start..self.end].iter().enumerate() {
            let [a, b, c] = t.map(|i| v[i]);
            let n = (b - a).cross(c - a);
            let q = n.length_squared();
            let e = |a: V, b: V| {
                let u = b - a;
                let f = ((p - a).dot(u) / u.length_squared().max(1e-25)).clamp(0., 1.);
                (a + u * f).distance_squared(p)
            };
            let dist = if q > 1e-22
                && [(a, b), (b, c), (c, a)]
                    .iter()
                    .all(|&(a, b)| n.dot((b - a).cross(p - a)) >= 0.)
            {
                n.dot(p - a).powi(2) / q
            } else {
                e(a, b).min(e(b, c)).min(e(c, a))
            };
            if dist < best.0 {
                *best = (dist, self.start + j)
            }
        }
    }
}
struct Part {
    ts: Vec<Tri>,
    vs: Vec<usize>,
    tree: Node,
}

const NAMES: [&str; 15] = [
    "body", "thigh_L", "thigh_R", "calf_L", "calf_R", "foot_L", "foot_R", "upper_L", "upper_R",
    "fore_L", "fore_R", "hand_L", "hand_R", "head", "gear",
];
const PART_KO: [&str; 15] = [
    "몸통",
    "왼쪽 허벅지",
    "오른쪽 허벅지",
    "왼쪽 종아리",
    "오른쪽 종아리",
    "왼발",
    "오른발",
    "왼쪽 위팔",
    "오른쪽 위팔",
    "왼쪽 아래팔",
    "오른쪽 아래팔",
    "왼손",
    "오른손",
    "머리",
    "장비",
];
const GEAR: usize = 14;
fn relevant(a: usize, b: usize) -> bool {
    // Opposite legs, arms against thighs, forearms/hands against torso, equipment against legs.
    // Adjacent shoulder/hip faces and hand-on-handle contacts are not collision pairs.
    matches!((a,b),(1..=6,1..=6) if a%2!=b%2)
        || matches!((a, b), (1..=2, 7..=12) | (0, 9..=12) | (1..=6, GEAR))
}

#[derive(Default, Clone, Copy)]
struct Evidence {
    depth: [f32; 2],
    inside: [usize; 2],
    cuts: usize,
}
impl Evidence {
    fn confirmed(&self) -> bool {
        self.cuts >= 20
            && self.depth.iter().all(|&x| x >= 2.)
            && self.inside.iter().all(|&x| x >= 10)
    }
}

fn inside(p: V, b: &Part, v: &[V], axes: [V; 3]) -> bool {
    let mut sign = 0.;
    for axis in axes {
        for d in [axis, -axis] {
            let mut ray = (1e5, 0., 0);
            b.tree.cast(v, &b.ts, p, d, d.recip(), &mut ray);
            if ray.1 == 0. || sign * ray.1 < 0. {
                return false;
            }
            sign = ray.1;
        }
    }
    true
}
type Allowance = BTreeMap<(usize, usize), f32>;
fn inspect(
    v: &[V],
    parts: &[Part],
    pairs: &[(usize, usize)],
    rest: &mut Allowance,
    reference: bool,
) -> Vec<Evidence> {
    let mut totals = vec![Evidence::default(); pairs.len()];
    let mut candidates = Vec::new();
    for (pair, &(a, b)) in pairs.iter().enumerate() {
        let evidence = &mut totals[pair];
        for &tri in &parts[a].ts {
            let mut bounds = Box3::empty();
            for id in tri {
                bounds.extend(v[id]);
            }
            parts[b]
                .tree
                .section(v, &parts[b].ts, tri, bounds, &mut evidence.cuts);
        }
        if evidence.cuts == 0 || (!reference && evidence.cuts < 20) {
            continue;
        }
        // Both directions share a work queue. Keep only vertices inside the other
        // part's box (a seam vertex may not belong to its own triangle bounds).
        for (src, dst) in [(a, b), (b, a)] {
            let bounds = parts[dst].tree.bounds;
            candidates.extend(
                parts[src]
                    .vs
                    .iter()
                    .copied()
                    .filter(|&id| bounds.inside(v[id]))
                    .map(|id| (id, dst, pair)),
            );
        }
    }
    // Workers only read the refitted trees. Maxima and integer counts are
    // independent of job order; the rest map is updated on the caller.
    let next = std::sync::atomic::AtomicUsize::new(0);
    const CHUNK: usize = 96;
    let worker = || {
        let mut local = vec![Evidence::default(); pairs.len()];
        let mut baseline = Vec::new();
        loop {
            let start = next.fetch_add(CHUNK, std::sync::atomic::Ordering::Relaxed);
            if start >= candidates.len() {
                break;
            }
            for &(id, dst, pair) in &candidates[start..(start + CHUNK).min(candidates.len())] {
                let evidence = &mut local[pair];
                let target = &parts[dst];
                let p = v[id];
                let hits = [
                    inside(
                        p,
                        target,
                        v,
                        [
                            V::new(1., 0.0031, -0.0018),
                            V::new(0.0025, 1., 0.0032),
                            V::new(-0.0022, -0.0014, 1.),
                        ],
                    ),
                    inside(
                        p,
                        target,
                        v,
                        [
                            V::new(1., 2., 2.),
                            V::new(2., 1., -2.),
                            V::new(-2., 2., -1.),
                        ],
                    ),
                ];
                if !hits[0] && !hits[1] {
                    continue;
                }
                let mut close = (1e5, 0);
                target.tree.closest(v, &target.ts, p, &mut close);
                let depth = close.0.sqrt() * 100.;
                // Subtract only the resting depth at this same source vertex and target part.
                if reference {
                    baseline.push(((id, dst), depth));
                    continue;
                }
                let net = depth - rest.get(&(id, dst)).copied().unwrap_or_default();
                if net < 0.02 {
                    continue;
                }
                for (i, hit) in hits.into_iter().enumerate() {
                    if hit {
                        evidence.inside[i] += 1;
                        evidence.depth[i] = evidence.depth[i].max(net);
                    }
                }
            }
        }
        (local, baseline)
    };
    let count = if candidates.len() < 1024 {
        1
    } else {
        std::thread::available_parallelism()
            .map_or(1, usize::from)
            .min(20)
            .min(candidates.len().div_ceil(384))
    };
    let results = std::thread::scope(|scope| {
        let mut handles = Vec::new();
        for _ in 1..count {
            if let Ok(h) = std::thread::Builder::new().spawn_scoped(scope, worker) {
                handles.push(h);
            }
        }
        let mut results = vec![worker()];
        for h in handles {
            results.push(h.join().unwrap());
        }
        results
    });
    for (local, baseline) in results {
        rest.extend(baseline);
        for (evidence, local) in totals.iter_mut().zip(local) {
            for i in 0..2 {
                evidence.depth[i] = evidence.depth[i].max(local.depth[i]);
                evidence.inside[i] += local.inside[i];
            }
        }
    }
    totals
}

pub(super) struct Review {
    props: Vec<AttachedProp>,
    vertices: Vec<V>,
    parts: Vec<Part>,
    rest: Allowance,
    hits: BTreeMap<(usize, usize), Vec<(usize, Evidence)>>,
    unit: f32,
    clip: usize,
}

impl Review {
    pub fn new(
        model: &Model,
        props: &[SavedProp],
        clip: usize,
        hub: usize,
        bind: &[M],
    ) -> Result<Self, String> {
        let store = PresetStore::new(PresetStore::default_root_dir());
        let props = props
            .iter()
            .filter(|p| p.visible)
            .map(|p| p.rebuild(&store))
            .collect::<Result<Vec<_>, _>>()?;
        let mut review = Self {
            props,
            vertices: vec![],
            parts: vec![],
            rest: BTreeMap::new(),
            hits: BTreeMap::new(),
            unit: crate::anatomy::physical_metres_per_unit(&model.skeleton),
            clip,
        };
        review.sample(model, bind, hub, None, 0.)?;
        Ok(review)
    }
    pub fn sample(
        &mut self,
        model: &Model,
        world: &[M],
        hub: usize,
        frame: Option<usize>,
        time: f64,
    ) -> Result<(), String> {
        let v = &mut self.vertices;
        v.clear();
        let reference = frame.is_none();
        let mut groups = vec![Vec::new(); NAMES.len()];
        let mut ids = vec![Vec::new(); NAMES.len()];
        let mapping = reference.then(|| part_map(&model.skeleton));
        let bottom = if reference {
            let (lo, hi) = model.compute_bounds();
            world[hub].w_axis.y - (hi.y - lo.y) * 0.10
        } else {
            0.
        };
        let mut add = |model: &Model, skin: &[M], transform: M, gear: bool| -> Result<(), String> {
            for primitive in &model.primitives {
                let base = v.len();
                let mut labels = Vec::new();
                for vertex in &primitive.vertices {
                    let point = V::from(vertex.position);
                    let mut p = V::ZERO;
                    let mut best = 0.;
                    let mut bone = 0;
                    for (&j, &weight) in vertex.joints.iter().zip(&vertex.weights) {
                        if weight > 0. {
                            let j = j as usize;
                            p += skin
                                .get(j)
                                .ok_or("메시의 연결 본을 확인하세요.")?
                                .transform_point3(point)
                                * weight;
                            if weight > best {
                                best = weight;
                                bone = j;
                            }
                        }
                    }
                    let xyz = transform.transform_point3(if best == 0. { point } else { p });
                    if !xyz.is_finite() {
                        return Err("메시 정점 위치를 확인하세요.".into());
                    }
                    if reference {
                        let label = if gear {
                            GEAR
                        } else if best > 0. {
                            mapping.as_ref().unwrap()[bone]
                        } else {
                            13
                        };
                        let label = if label == 0 && xyz.y < bottom {
                            13
                        } else {
                            label
                        };
                        labels.push(label);
                        if best >= 0.5 || gear {
                            ids[label].push(v.len());
                        }
                    }
                    v.push(xyz * self.unit);
                }
                if reference {
                    for indices in primitive.indices.chunks_exact(3) {
                        let t = [
                            indices[0] as usize,
                            indices[1] as usize,
                            indices[2] as usize,
                        ];
                        if t.iter().any(|&i| i >= labels.len()) {
                            return Err("삼각형 정점 번호를 확인하세요.".into());
                        }
                        let [a, b, c] = t.map(|i| labels[i]);
                        let label = if a == b || a == c {
                            a
                        } else if b == c {
                            b
                        } else {
                            continue;
                        };
                        if label != 13 {
                            groups[label].push(t.map(|i| base + i));
                        }
                    }
                }
            }
            Ok(())
        };
        let skin: Vec<_> = world
            .iter()
            .zip(&model.skeleton.bones)
            .map(|(w, b)| *w * b.inverse_bind)
            .collect();
        add(model, &skin, M::IDENTITY, false)?;
        for prop in &self.props {
            let (offset, pose) = prop.evaluated(frame.map(|_| self.clip), time);
            let socket = world
                .get(prop.socket_bone)
                .ok_or("장비 연결 본을 확인하세요.")?;
            add(
                &prop.model,
                &prop.model.skeleton.compute_skin_matrices(&pose),
                *socket * offset.to_mat4(),
                true,
            )?;
        }
        if reference {
            for (mut ts, vs) in groups.into_iter().zip(ids) {
                let tree = Node::build(v, &mut ts, 0);
                self.parts.push(Part { ts, vs, tree });
            }
        } else {
            for part in &mut self.parts {
                part.tree.refit(v, &part.ts);
            }
        }
        let mut pairs = Vec::new();
        for (a, x) in self
            .parts
            .iter()
            .enumerate()
            .filter(|(_, x)| !x.ts.is_empty())
        {
            for (b, y) in self.parts.iter().enumerate().skip(a + 1) {
                if y.ts.is_empty() || !relevant(a, b) || !x.tree.bounds.intersects(y.tree.bounds) {
                    continue;
                }
                pairs.push((a, b));
            }
        }
        let hits = inspect(v, &self.parts, &pairs, &mut self.rest, reference);
        for (pair, hit) in pairs.into_iter().zip(hits) {
            if let Some(i) = frame.filter(|_| hit.confirmed()) {
                self.hits.entry(pair).or_default().push((i, hit));
            }
        }
        Ok(())
    }
    pub fn mapped(&self) -> bool {
        (1..=12).any(|i| !self.parts[i].ts.is_empty())
            && (0..GEAR).any(|i| {
                !self.parts[i].ts.is_empty()
                    && (i + 1..=GEAR).any(|j| relevant(i, j) && !self.parts[j].ts.is_empty())
            })
    }
    pub fn finish(self) -> Vec<Value> {
        let mut result = Vec::new();
        for ((a, b), hits) in self.hits {
            for run in hits
                .chunk_by(|p, q| p.0 + 1 == q.0)
                .filter(|r| r.len() >= 2)
            {
                let (frame, peak) = run
                    .iter()
                    .max_by(|p, q| p.1.depth[0].total_cmp(&q.1.depth[0]))
                    .unwrap();
                result.push(json!({"parts":[NAMES[a],NAMES[b]],"parts_ko":[PART_KO[a],PART_KO[b]],"frame":frame,"start_frame":run[0].0,"end_frame":run.last().unwrap().0,
 "depth_cm":peak.depth[0],"rotated_depth_cm":peak.depth[1],"inside_vertices":peak.inside,"triangle_pairs":peak.cuts}));
            }
        }
        result
    }
}
// Map the actual chain first. A naming fallback covers twist bones,
// fingers, accessories and other auxiliary joints outside the chain.
fn part_map(skeleton: &crate::skeleton::Skeleton) -> Vec<usize> {
    let mut labels: Vec<_> = skeleton
        .bones
        .iter()
        .map(|bone| auxiliary(&bone.name))
        .collect();
    for limb in &read_body(skeleton).limbs {
        let base = match limb.part {
            BodyPartGroup::LeftLeg => 1,
            BodyPartGroup::RightLeg => 2,
            BodyPartGroup::LeftArm => 7,
            BodyPartGroup::RightArm => 8,
            _ => continue,
        };
        labels[limb.joints[0]] = base;
        for &j in &limb.joints[1..] {
            labels[j] = base + 2;
        }
        labels[limb.end()] = base + 4;
        if let Some(tip) = limb.tip {
            labels[tip] = base + 4;
        }
    }
    labels
}

fn auxiliary(name: &str) -> usize {
    let name = name
        .rsplit([':', '|'])
        .next()
        .unwrap_or(name)
        .to_ascii_lowercase();
    let s = name.as_str();
    let r = usize::from(s.ends_with("_r") || s.ends_with(".r") || s.starts_with("right"));
    let s = s.trim_start_matches("left").trim_start_matches("right");
    if s.starts_with("thigh") || s.starts_with("upleg") {
        1 + r
    } else if s.starts_with("calf") || s == "leg" {
        3 + r
    } else if s.starts_with("foot") || s.starts_with("ball") {
        5 + r
    } else if s.starts_with("upperarm") || s == "arm" {
        7 + r
    } else if s.starts_with("lowerarm") || s.starts_with("forearm") {
        9 + r
    } else if ["hand", "thumb", "middle", "pinky", "ring", "index"]
        .iter()
        .any(|p| s.starts_with(p))
    {
        11 + r
    } else if s.starts_with("head") || s.starts_with("neck") {
        13
    } else if s.starts_with("weapon") {
        14
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn limb_roles_survive_alternate_rig_names() {
        for thigh in ["thigh.R", "Bip01 R Thigh", "r_thigh", "UpperLeg_R"] {
            let mut s = crate::ik::tests::humanoid_skeleton();
            s.bones[20].name = thigh.to_string();
            s.bones[21].name = "shin.R".into();
            let map = part_map(&s);
            assert_eq!((map[20], map[21], map[22]), (2, 4, 6), "{thigh}");
        }
    }
    // Two dense, closed spheres exercise actual cuts, containment and rest subtraction.
    fn sphere(v: &mut Vec<V>, center: V) -> Part {
        let start = v.len();
        let mut ts = vec![];
        let at = |i: usize, j: usize| start + i * 24 + j % 24;
        for i in 0..=16 {
            let phi = std::f32::consts::PI * i as f32 / 16.;
            for j in 0..24 {
                let theta = std::f32::consts::TAU * j as f32 / 24.;
                v.push(
                    center
                        + V::new(phi.sin() * theta.cos(), phi.cos(), phi.sin() * theta.sin()) * 0.2,
                );
                if i < 16 {
                    ts.push([at(i, j), at(i + 1, j), at(i, j + 1)]);
                    ts.push([at(i + 1, j), at(i + 1, j + 1), at(i, j + 1)]);
                }
            }
        }
        Part {
            tree: Node::build(v, &mut ts, 0),
            ts,
            vs: (start..v.len()).collect(),
        }
    }
    #[test]
    fn only_consecutive_hits_on_the_same_pair_survive() {
        let hit = Evidence {
            cuts: 21,
            depth: [2.; 2],
            inside: [10; 2],
        };
        let report = Review {
            props: vec![],
            vertices: vec![],
            parts: vec![],
            rest: Allowance::new(),
            hits: BTreeMap::from([
                ((3, 4), vec![(1, hit), (3, hit), (4, hit)]),
                ((1, 9), vec![(2, hit)]),
            ]),
            unit: 1.,
            clip: 0,
        }
        .finish();
        assert_eq!(report.len(), 1);
        assert_eq!(report[0]["start_frame"], 3);
        assert_eq!(report[0]["end_frame"], 4);
    }

    #[test]
    fn surface_intersection_requires_area_depth_and_new_contact() {
        let mut v = vec![];
        let mut parts = [
            sphere(&mut v, V::ZERO),
            sphere(&mut v, V::new(0.27, 0.01, 0.02)),
        ];
        let mut rest = Allowance::new();
        assert!(inspect(&v, &parts, &[(0, 1)], &mut rest, false)[0].confirmed());
        inspect(&v, &parts, &[(0, 1)], &mut rest, true);
        assert!(!inspect(&v, &parts, &[(0, 1)], &mut rest, false)[0].confirmed());
        for &id in &parts[1].vs {
            v[id].x += 0.14;
        }
        let p = &mut parts[1];
        p.tree.refit(&v, &p.ts);
        assert_eq!(inspect(&v, &parts, &[(0, 1)], &mut rest, false)[0].cuts, 0);
        assert!(!Evidence {
            cuts: 1,
            inside: [50, 50],
            depth: [5., 5.]
        }
        .confirmed());
        assert!(!Evidence {
            cuts: 30,
            inside: [50, 50],
            depth: [5., 0.]
        }
        .confirmed());
        assert!(!relevant(11, GEAR));
        assert!(!relevant(1, 3));
        assert!(relevant(3, 4) && relevant(1, 9) && relevant(2, GEAR));
    }
}
