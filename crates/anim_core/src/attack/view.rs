//! Geometric visibility from a fixed game camera. This is an optional
//! diagnostic, never a reason to change a pose or reject a deliberate overlap.
use crate::{mesh::Model, session::AnimSession};
use glam::{Mat3, Vec2, Vec3};
use serde_json::{json, Value};

const N: usize = 640;
const BODY: usize = 0;
const SOCKET: usize = 1;
const WEAPON: usize = 2;
const OTHER: usize = 3;
const EMPTY: f32 = f32::NEG_INFINITY;
const TOO_LARGE: &str = "표시할 삼각형이 너무 많습니다. 가벼운 모델로 검사하세요.";

// +Z faces the viewer at yaw 0. Positive yaw moves the viewer
// toward +X. Larger Z is nearer. Y grows up in this offscreen buffer.
fn camera(front: Vec3, yaw: f32, pitch: f32) -> Mat3 {
    let (s, c) = yaw.to_radians().sin_cos();
    let flat = (front * c + Vec3::Y.cross(front) * s).normalize_or_zero();
    let (s, c) = pitch.to_radians().sin_cos();
    let eye = flat * c + Vec3::Y * s;
    let across = Vec3::Y.cross(flat);
    Mat3::from_cols(across, eye.cross(across), eye).transpose()
}

struct Raster {
    depth: Vec<[f32; 4]>,
    bounds: [[usize; 4]; 4],
    work: usize,
}

impl Raster {
    fn new() -> Self {
        Self {
            depth: vec![[EMPTY; 4]; N * N],
            work: 180_000_000,
            bounds: [[N, 0, N, 0]; 4],
        }
    }

    fn clear(&mut self) {
        self.depth.fill([EMPTY; 4]);
        self.bounds = [[N, 0, N, 0]; 4];
    }

    fn draw(&mut self, slot: usize, [a, b, c]: [Vec3; 3]) -> Result<(), &'static str> {
        let e = b - a;
        let f = c - a;
        let det = e.truncate().perp_dot(f.truncate());
        if det.abs() < 1e-7 {
            return Ok(());
        }
        let lo = a.min(b).min(c);
        let hi = a.max(b).max(c);
        let start = |v: f32| (((v - 0.5).ceil()) as usize).min(N);
        let end = |v: f32| (((v + 0.5).floor()) as usize).min(N);
        let (x0, x1, y0, y1) = (start(lo.x), end(hi.x), start(lo.y), end(hi.y));
        if x1 <= x0 || y1 <= y0 {
            return Ok(());
        }
        self.work = self
            .work
            .checked_sub((x1 - x0) * (y1 - y0))
            .ok_or(TOO_LARGE)?;
        let [l, r, b, t] = self.bounds[slot];
        self.bounds[slot] = [l.min(x0), r.max(x1), b.min(y0), t.max(y1)];
        let de = Vec2::new(f.y, -f.x) / det;
        let df = Vec2::new(-e.y, e.x) / det;
        for y in y0..y1 {
            for x in x0..x1 {
                let d = Vec2::new(x as f32 + 0.5, y as f32 + 0.5) - a.truncate();
                let u = d.dot(de);
                let v = d.dot(df);
                if u >= -1e-5 && v >= -1e-5 && u + v <= 1.00001 {
                    let z = a.z + u * e.z + v * f.z;
                    let old = &mut self.depth[y * N + x][slot];
                    *old = old.max(z);
                }
            }
        }
        Ok(())
    }

    fn read(&self, slot: usize) -> Value {
        let mut projected = 0;
        let mut visible = 0;
        let mut isolated = 0;
        let [x0, x1, y0, y1] = self.bounds[slot];
        for y in y0..y1 {
            for z in &self.depth[y * N + x0..y * N + x1] {
                if z[slot] == EMPTY {
                    continue;
                }
                projected += 1;
                if z.iter().all(|&t| t <= z[slot]) {
                    visible += 1;
                    if z[BODY] == EMPTY && (slot == SOCKET || z[SOCKET] == EMPTY) {
                        isolated += 1;
                    }
                }
            }
        }
        if projected == 0 {
            return Value::Null;
        }
        json!({"projected_px":projected,"visible_px":visible,"small_projection":projected<256,
          "visible_fraction":visible as f32/projected as f32,
          "clear_fraction":isolated as f32/projected as f32})
    }
}

struct Part {
    first: usize,
    corners: [usize; 3],
    slot: usize,
}

// A triangle belongs to the selected region if at least half its skin
// influence comes from the socket bone or any of its descendants.
fn geometry(
    model: &Model,
    pieces: &mut Vec<Part>,
    offset: &mut usize,
    tag: usize,
    subtree: &[bool],
) -> Result<(), &'static str> {
    for p in &model.primitives {
        if *offset + p.vertices.len() > 2_000_000 || pieces.len() + p.indices.len() / 3 > 1_000_000
        {
            return Err(TOO_LARGE);
        }
        let influence: Vec<f32> = if tag == BODY {
            p.vertices
                .iter()
                .map(|v| {
                    v.joints
                        .iter()
                        .zip(v.weights)
                        .filter(|(j, _)| subtree.get(**j as usize).copied().unwrap_or(false))
                        .map(|(_, w)| w)
                        .sum()
                })
                .collect()
        } else {
            Vec::new()
        };
        for tri in p.indices.chunks_exact(3) {
            let corners = [tri[0] as usize, tri[1] as usize, tri[2] as usize];
            if corners.iter().any(|&k| k >= p.vertices.len()) {
                return Err("메시의 삼각형이 잘못된 점을 가리킵니다.");
            }
            let slot = if tag == BODY && corners.iter().map(|&k| influence[k]).sum::<f32>() >= 1.5 {
                SOCKET
            } else {
                tag
            };
            pieces.push(Part {
                first: *offset,
                corners,
                slot,
            });
        }
        *offset += p.vertices.len();
    }
    Ok(())
}

#[derive(Clone, Copy)]
pub(crate) struct View {
    yaw: f32,
    pitch: f32,
}

impl View {
    pub(crate) fn parse(spec: &Value) -> Result<Self, String> {
        let map = spec.as_object().ok_or("view에는 yaw와 pitch를 넣으세요.")?;
        if map.keys().any(|k| !matches!(k.as_str(), "yaw" | "pitch")) {
            return Err("view에는 yaw와 pitch만 넣을 수 있습니다.".into());
        }
        let yaw = super::number(spec, "yaw", 180.)?;
        let pitch = super::number(spec, "pitch", 12.)?;
        if !(-360.0..=360.).contains(&yaw) || !(-89.0..=89.).contains(&pitch) {
            return Err("view.yaw는 −360~360도, view.pitch는 −89~89도입니다.".into());
        }
        Ok(Self { yaw, pitch })
    }

    pub(crate) fn check(
        self,
        session: &AnimSession,
        clip: usize,
        bone: usize,
        prop: Option<usize>,
        times: &[f64],
        window: [usize; 3],
    ) -> Value {
        self.collect(session, clip, bone, prop, times, window)
            .unwrap_or_else(|reason| json!({"available":false,"reason":reason}))
    }

    fn collect(
        self,
        session: &AnimSession,
        clip: usize,
        bone: usize,
        prop: Option<usize>,
        times: &[f64],
        [a, h, b]: [usize; 3],
    ) -> Result<Value, &'static str> {
        let model = session.model.as_ref().ok_or("모델이 없습니다.")?;
        let s = &model.skeleton;
        let st = &session.stacks[clip];
        if prop.is_some_and(|i| !session.props[i].visible) {
            return Err("선택한 소품을 숨긴 상태입니다.");
        }
        let mut subtree = vec![false; s.bones.len()];
        subtree[bone] = true;
        // The hierarchy used by compute_world_matrices is parent-first.
        for (i, joint) in s.bones.iter().enumerate() {
            if joint.parent.is_some_and(|p| subtree.get(p) == Some(&true)) {
                subtree[i] = true;
            }
        }
        let mut pieces = Vec::new();
        let mut total = 0;
        geometry(model, &mut pieces, &mut total, BODY, &subtree)?;
        if pieces.is_empty() {
            return Err("몸의 메시가 없어 가려지는 면적을 잴 수 없습니다.");
        }
        let store =
            crate::presets::PresetStore::new(crate::presets::PresetStore::default_root_dir());
        let mut props = Vec::new();
        for (i, saved) in session.props.iter().enumerate().filter(|(_, p)| p.visible) {
            if saved.socket_bone >= s.bones.len() {
                return Err("부착한 소품의 본을 찾지 못했습니다.");
            }
            let item = saved
                .rebuild(&store)
                .map_err(|_| "보이는 소품을 다시 불러오지 못했습니다.")?;
            if item.model.primitives.iter().all(|p| p.indices.len() < 3) {
                return Err("표시 중인 소품의 메시가 비어 있습니다.");
            }
            let tag = if Some(i) == prop { WEAPON } else { OTHER };
            geometry(&item.model, &mut pieces, &mut total, tag, &[])?;
            props.push(item);
        }
        let eye = camera(
            crate::pose_tools::character_forward(s, &st.evaluate(s, 0.)),
            self.yaw,
            self.pitch,
        );
        let mut raster = Raster::new();
        let mut samples = Vec::new();
        let mut points = Vec::with_capacity(total);
        let mut frames = Vec::new();
        for dt in [-24, -18, -12, -9, -6, -4, -2, -1, 0, 1, 2, 4, 6, 9, 12, 18] {
            let step = (dt as f32 * st.fps() / 60.).round() as isize;
            let frame = h.saturating_add_signed(step).clamp(a, b);
            frames.push(frame);
        }
        frames.extend([h.saturating_sub(1).max(a), (h + 1).min(b)]);
        frames.sort_unstable();
        frames.dedup();
        for frame in frames {
            let t = times[frame];
            let pose = st.evaluate(s, t);
            let world = s.compute_world_matrices(&pose);
            points.clear();
            let mut append = |m: &Model, skin: &[glam::Mat4]| {
                points.extend(
                    crate::rig::skinned_positions(m, skin)
                        .into_iter()
                        .flatten()
                        .map(|p| eye * p),
                );
            };
            append(model, &s.compute_skin_matrices(&pose));
            for item in &props {
                append(&item.model, &item.world_skin(&world, Some(clip), t));
            }
            let mut lo = Vec2::splat(f32::INFINITY);
            let mut hi = Vec2::splat(f32::NEG_INFINITY);
            for q in &points {
                if !q.is_finite() {
                    return Err("유효하지 않은 메시 좌표입니다.");
                }
                lo = lo.min(q.truncate());
                hi = hi.max(q.truncate());
            }
            let span = (hi - lo).max_element();
            if !span.is_finite() || span < 1e-6 {
                return Err("모델 크기를 잴 수 없습니다.");
            }
            let scale = (N as f32 - 8.) / span;
            let shift = Vec2::splat(N as f32 * 0.5) - (lo + (hi - lo) * 0.5) * scale;
            for q in &mut points {
                q.x = q.x * scale + shift.x;
                q.y = q.y * scale + shift.y;
            }
            raster.clear();
            for piece in &pieces {
                raster.draw(piece.slot, piece.corners.map(|i| points[piece.first + i]))?;
            }
            let weapon = if prop.is_some() {
                raster.read(WEAPON)
            } else {
                Value::Null
            };
            samples
                .push(json!({"frame":frame,"time":t,"socket":raster.read(SOCKET),"weapon":weapon}));
        }
        let lowest = |role: &str| {
            samples
                .iter()
                .filter_map(|row| {
                    row[role]["visible_fraction"]
                        .as_f64()
                        .map(|v| (v, row["frame"].as_u64()))
                })
                .min_by(|a, b| a.0.total_cmp(&b.0))
                .and_then(|(_, f)| f)
        };
        let weapon_min = lowest("weapon");
        let socket_min = lowest("socket");
        if weapon_min.is_none() && socket_min.is_none() {
            return Err("선택한 본이나 소품이 화면에서 차지하는 면적을 찾지 못했습니다.");
        }
        Ok(json!({"available":true,"yaw":self.yaw,"pitch":self.pitch,
             "axis":eye.row(2).to_array(),"size_px":N,"hit_frame":h,
             "bone":s.bones[bone].name,"prop":prop,"visible_props":props.len(),
             "least_visible_frame":{"weapon":weapon_min,"socket":socket_min},
             "samples":samples}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn front_and_rear_swap_depth_but_not_the_projected_area() {
        let mut r = Raster::new();
        for yaw in [0., 180.] {
            r.clear();
            let view = camera(Vec3::Z, yaw, 0.);
            let face = |z: f32| {
                [
                    Vec3::new(-5., -5., z),
                    Vec3::new(5., -5., z),
                    Vec3::new(-5., 5., z),
                ]
                .map(|v| view * v + Vec3::new(10., 10.25, 0.))
            };
            r.draw(WEAPON, face(1.)).unwrap();
            r.draw(BODY, face(0.)).unwrap();
            let info = r.read(WEAPON);
            assert_eq!(info["projected_px"], 55);
            assert_eq!(info["visible_fraction"], if yaw == 0. { 1. } else { 0. });
            assert_eq!(info["clear_fraction"], 0.);
            assert!(r.read(SOCKET).is_null());
            // With a fractional horizontal offset the mirrored hypotenuse
            // can fall on either side of an entire diagonal of pixel centers.
            let shifted = face(1.).map(|p| p + Vec3::new(0.2, -0.15, 0.));
            r.draw(OTHER, shifted).unwrap();
            assert_eq!(
                r.read(OTHER)["projected_px"],
                if yaw == 0. { 55 } else { 45 }
            );
        }
        assert!(camera(Vec3::Z, 90., 0.).row(2).distance(Vec3::X) < 1e-5);
        assert!(camera(Vec3::Z, 180., 12.).row(2).y > 0.);
    }

    #[test]
    fn winding_partial_cover_and_another_prop_change_what_the_viewer_sees() {
        let mut r = Raster::new();
        let face = |s: f32, z: f32| {
            [
                Vec3::new(0., 0., z),
                Vec3::new(s, 0., z),
                Vec3::new(0., s, z),
            ]
        };
        let mut blade = face(10.25, 1.);
        blade.reverse();
        r.draw(WEAPON, blade).unwrap();
        r.draw(BODY, face(5.25, 2.)).unwrap();
        r.draw(OTHER, face(8.25, 3.)).unwrap();
        r.draw(SOCKET, [Vec3::ZERO; 3]).unwrap();
        let info = r.read(WEAPON);
        assert_eq!(info["projected_px"], 55);
        assert_eq!(info["visible_px"], 19);
        assert_eq!(info["small_projection"], true);
        assert!(r.read(SOCKET).is_null());
        r.work = 0;
        assert_eq!(r.draw(WEAPON, blade), Err(TOO_LARGE));
    }
}
