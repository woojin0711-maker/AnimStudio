//! First contact of a body part or a blunt weapon with the target, for any rig.
//! Blades keep their own test in `attack::surface`, which also reads the edge.
use super::*;

/// A solid line of the striking part, from its surface to its joint.
struct Line {
    bone: usize,
    ends: [Vec3; 2],
}

impl AnimSession {
    /// `window` limits the test to one blow of a combo, in seconds.
    pub(super) fn strike_contact(&self, bone: &str, target: &Value, window: Option<(f64, f64)>) -> Result<Value, String> {
        let model = self.model.as_ref().ok_or("로드된 모델이 없습니다.")?;
        let s = &model.skeleton;
        let st = self.current_stack().ok_or("활성 클립이 없습니다.")?;
        let name = json!(bone);
        let target = crate::overlay::Target::read(target)?.ok_or("타격 목표가 필요합니다.")?;
        let body = read_body(s);
        let hub = motion_samples::body_center(s).ok_or("골반이나 몸체 중심을 찾지 못했습니다.")?;
        let unit = crate::anatomy::physical_metres_per_unit(s);

        let mut lines = Vec::new();
        let mut prop = None;
        match self.resolve_bone(&name) {
            Ok(root) => {
                let hulls = model.compute_bone_local_hulls();
                // Stay in the same part of the body: a belly slam is not a hit by the legs that hang from it.
                for bone in (0..s.bones.len()).filter(|&b| {
                    crate::anatomy::under(s, b, root) && (b == root || body.parts[b] == body.parts[root] || body.parts[b] == BodyPartGroup::Fingers)
                }) {
                    let hull = hulls.get(bone).map(Vec::as_slice).unwrap_or_default();
                    lines.extend(hull.iter().map(|&p| Line { bone, ends: [p, Vec3::ZERO] }));
                }
                if lines.is_empty() {
                    lines.push(Line { bone: root, ends: [Vec3::ZERO; 2] });
                }
            }
            Err(_) if name == "prop_tip" => {
                let i = pick_weapon(s, self.props.iter().map(|p| (p.socket_bone, p.visible)))
                    .filter(|&i| self.props[i].visible)
                    .ok_or("prop_tip을 쓰려면 보이는 무기를 먼저 붙이세요.")?;
                let w = self.held(i)?;
                lines.push(Line { bone: w.prop.socket_bone, ends: [w.tip, w.butt] });
                prop = Some(w);
            }
            Err(e) => return Err(e),
        }

        let fps = f64::from(st.fps());
        let (from, until) = window.map_or((0., st.duration()), |(a, b)| (a.max(0.), b.min(st.duration())));
        let frames = ((until - from) * fps).round().max(1.) as usize;
        // Between two frames a fast fist can pass through a thin target.
        let steps = frames * if frames > 1200 { 1 } else { 4 };
        let dt = (until - from) / steps as f64;
        let place = |t: f64| -> Vec<[Vec3; 2]> {
            let world = s.compute_world_matrices(&st.evaluate(s, t));
            if let Some(w) = &prop {
                return vec![w.at(&world, t).map(|p| p * unit)];
            }
            lines.iter().map(|l| l.ends.map(|p| world[l.bone].transform_point3(p) * unit)).collect()
        };
        // Where a spike ends: the skin furthest from the joint of the part that was named.
        let rest = s.compute_world_matrices(&s.rest_pose());
        let part = self.resolve_bone(&name).ok().and_then(|root| {
            let far = |l: &Line| rest[l.bone].transform_point3(l.ends[0]).distance(rest[root].w_axis.truncate());
            Some((root, lines.iter().max_by(|a, b| far(a).total_cmp(&far(b)))?))
        });
        let start = s.compute_world_matrices(&st.evaluate(s, 0.))[hub].w_axis.truncate() * unit;
        let foot = target.foot(s, start);

        let mut nearest = f32::INFINITY;
        let mut before: Option<Vec<[Vec3; 2]>> = None;
        for i in 0..=steps {
            let t = if i == steps { until } else { from + i as f64 * dt };
            let now = place(t);
            let (k, gap) = now.iter().map(|[a, b]| target.gap(foot, *a, *b, 1.)).enumerate()
                .min_by(|a, b| a.1.total_cmp(&b.1)).ok_or("때리는 부위를 측정할 수 없습니다.")?;
            if !gap.is_finite() {
                return Err("때리는 부위의 위치를 계산할 수 없습니다.".into());
            }
            nearest = nearest.min(gap);
            if gap <= 0. {
                let Some(old) = before else {
                    return Ok(json!({"any":true,"touching_at_start":true,"first_s":from,"min_gap_m":0.}));
                };
                let ([a, b], [a0, b0]) = (now[k], old[k]);
                let (p, axis) = target.closest(foot, a, b, 1.);
                // The same material point one step earlier.
                let along = ((p - a).dot(b - a) / (b - a).length_squared().max(1e-12)).clamp(0., 1.);
                let v = (p - a0.lerp(b0, along)) / dt as f32;
                let toward = (Vec3::new(foot.x, p.y, foot.z) - start.with_y(p.y)).normalize_or_zero();
                let inward = (axis - p).try_normalize().unwrap_or(toward);
                let way = v.normalize_or_zero();
                let tip_along = part.as_ref().map(|(root, l)| {
                    let world = s.compute_world_matrices(&st.evaluate(s, t));
                    let from = world[*root].w_axis.truncate() * unit;
                    let line = world[l.bone].transform_point3(l.ends[0]) * unit - from;
                    (p - from).dot(line) / line.length_squared().max(1e-12)
                });
                return Ok(json!({
                    "any": true, "touching_at_start": false, "first_s": t, "first_frame": (t * fps).round(), "min_gap_m": 0.,
                    "first_part": s.bones[lines[k].bone].name, "first_speed_m_s": v.length(),
                    // From the butt (0) to the tip (1) of a held weapon.
                    "position_along_shaft": prop.is_some().then_some(1. - along),
                    // From the joint (0) to the furthest skin (1) of the body part, and the way it moves: right, up, forward.
                    "tip_along": tip_along, "direction_ruf": [way.dot(toward.cross(Vec3::Y)), way.y, way.dot(toward)],
                    "closing_speed_m_s": v.dot(inward).max(v.dot(toward)), "point_m": p.to_array(),
                }));
            }
            before = Some(now);
        }
        Ok(json!({"any":false,"touching_at_start":false,"min_gap_m":nearest}))
    }
}
