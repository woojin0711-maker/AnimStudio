//! Lines drawn over a capture so that one still shows a movement: the path of a point with a
//! tick at every frame, the weapon at chosen moments, and a stand-in for the enemy.

use glam::Vec3;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::layer::LayerStack;
use crate::limbs::read_body;
use crate::pose_tools::character_forward;
use crate::motion_ops::bone_for_role;
use crate::skeleton::Skeleton;

/// Reading another take for a capture must not select it: selection in a
/// headless session clears the undo history of the working clip.
pub fn capture_clip(params: &Value, active: Option<usize>, stacks: &[LayerStack]) -> Result<Option<usize>, String> {
    match &params["clip"] {
        Value::Null => Ok(active),
        v => v.as_u64().and_then(|n| usize::try_from(n).ok()).filter(|&i| i < stacks.len())
            .map(Some).ok_or_else(|| format!("촬영할 클립 번호가 범위를 벗어났습니다. clip = {v}")),
    }
}

/// The window and the standalone snapshot use the same timeline. An explicit
/// clip starts at 0 unless times were supplied. A plain shot keeps the cursor.
pub fn capture_times(params: &Value, gif: bool, stack: Option<&LayerStack>, cursor: f64) -> Result<Vec<f64>, String> {
    let mut times = Vec::new();
    for t in params["times"].as_array().into_iter().flatten() {
        let t = t.as_f64().filter(|t| t.is_finite()).ok_or("times에는 초 단위 숫자를 넣으세요.")?;
        times.push(t);
    }
    if times.is_empty() {
        if gif {
            let fps = params["fps"].as_f64().unwrap_or(15.0).clamp(1.0, 50.0);
            let len = stack.map_or(0.0, LayerStack::duration);
            // Do not repeat a looping clip's first frame at the very end.
            let frames = ((len * fps - 1e-5).ceil() as usize).max(1);
            if frames > 3600 {
                return Err("GIF가 너무 깁니다. fps를 낮추거나 times에 일부 구간을 넣어 주세요.".into());
            }
            times.extend((0..frames).map(|i| i as f64 / fps));
        } else {
            times.push(if params["clip"].is_null() { cursor } else { 0.0 });
        }
    }
    Ok(times)
}

/// What a capture draws besides the pose.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct CaptureOverlay {
    /// Moments whose skeleton is drawn faintly along with the pose.
    pub ghost_times: Vec<f64>,
    /// Segment ends, two entries a segment: x, y, z, r, g, b, a.
    pub lines: Vec<[f32; 7]>,
    /// What each colour stands for, to read the picture by.
    pub legend: Vec<String>,
}

impl CaptureOverlay {
    pub fn is_empty(&self) -> bool {
        self.ghost_times.is_empty() && self.lines.is_empty()
    }

    fn segment(&mut self, a: Vec3, b: Vec3, color: [f32; 4]) {
        for p in [a, b] {
            self.lines.push([p.x, p.y, p.z, color[0], color[1], color[2], color[3]]);
        }
    }
}

/// Where an enemy stands, in the plan's own terms: metres from where the character starts and
/// degrees to its right of where it faces at rest, as `refine_motion` counts hits.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Target {
    pub distance: f32,
    pub angle: f32,
    pub height: [f32; 2],
    pub radius: f32,
}

impl Target {
    /// `None` when `v` is null.
    pub fn read(v: &Value) -> Result<Option<Self>, String> {
        if v.is_null() {
            return Ok(None);
        }
        let number = |v: &Value, key: &str| {
            v.as_f64().map(|n| n as f32).filter(|x| x.is_finite())
                .ok_or_else(|| format!("target.{key}에는 유한한 숫자를 넣으세요."))
        };
        let distance = number(&v["distance"], "distance")?;
        let angle = match v.get("angle") {
            None | Some(Value::Null) => 0.,
            Some(a) => number(a, "angle")?,
        };
        let radius = match v.get("radius") {
            None | Some(Value::Null) => 0.34,
            Some(r) => number(r, "radius")?,
        };
        let height = match &v["height"] {
            Value::Null => [0.0, 1.7],
            Value::Array(a) if a.len() == 2 => [number(&a[0], "height[0]")?, number(&a[1], "height[1]")?],
            h => [number(h, "height")?; 2],
        };
        if height[0] > height[1] || radius < 0. {
            return Err("target.height는 [최저, 최고] 순서로 쓰고 radius는 0 이상으로 지정하세요.".into());
        }
        Ok(Some(Self { distance, angle, height, radius }))
    }

    /// Foot of the target on the floor of a character that starts at `start_pelvis`.
    pub fn foot(&self, skel: &Skeleton, start_pelvis: Vec3) -> Vec3 {
        let forward = character_forward(skel, &skel.rest_pose());
        let right = forward.cross(Vec3::Y);
        let a = self.angle.to_radians();
        Vec3::new(start_pelvis.x, 0.0, start_pelvis.z) + (forward * a.cos() + right * a.sin()) * self.distance
    }

    /// How far the striking part of a weapon is from touching the target standing on `foot`: the
    /// `part` of it nearest `end`, of a weapon that reaches from `end` to `other`. 0 when it touches.
    pub fn gap(&self, foot: Vec3, end: Vec3, other: Vec3, part: f32) -> f32 {
        let (p, on_axis) = self.closest(foot, end, other, part);
        (p.distance(on_axis) - self.radius).max(0.)
    }

    /// Closest pair on the striking segment and the vertical target axis.
    /// The minimum is at either tip, opposite an end cap, or at the
    /// projection in the horizontal plane. Discrete shaft samples can skip a
    /// small target even while a long blade is passing through its centre.
    pub(crate) fn closest(&self, foot: Vec3, end: Vec3, other: Vec3, part: f32) -> (Vec3, Vec3) {
        let line = (other - end) * part;
        let low = foot + Vec3::Y * self.height[0];
        let high = foot + Vec3::Y * self.height[1];
        let flat = |v: Vec3| Vec3::new(v.x, 0., v.z);
        let project = |v: Vec3, onto: Vec3| {
            (v.dot(onto) / onto.length_squared().max(f32::MIN_POSITIVE)).clamp(0., 1.)
        };
        let times = [
            0., 1., project(low - end, line), project(high - end, line),
            project(flat(foot - end), flat(line)),
        ];
        let mut closest = (end, low);
        let mut best = f32::INFINITY;
        for t in times {
            let p = end + line * t;
            let axis = Vec3::new(foot.x, p.y.clamp(low.y, high.y), foot.z);
            let distance = p.distance_squared(axis);
            if distance < best {
                closest = (p, axis);
                best = distance;
            }
        }
        closest
    }

    /// What brings a weapon that missed onto the target, seen from the character at `from`.
    /// "Reach further" is wrong half the time: the weapon may already pass behind the enemy.
    pub fn miss_advice(&self, foot: Vec3, from: Vec3, end: Vec3, other: Vec3, part: f32) -> &'static str {
        let (p, _) = self.closest(foot, end, other, part);
        let flat = |v: Vec3| Vec3::new(v.x, 0.0, v.z);
        let (to_enemy, to_weapon) = (flat(foot - from), flat(p - from));
        let height = (foot.y + self.height[0] - p.y, p.y - foot.y - self.height[1]);
        let aside = to_enemy.length() * to_enemy.angle_between(to_weapon).sin().abs();
        let depth = to_weapon.length() - to_enemy.length();
        let across = (flat(p - foot).length() - self.radius).max(0.0);
        if height.0 > across {
            "무기가 적보다 낮게 지나니 그 시각의 hand를 올리거나 weapon의 올림각을 키우세요."
        } else if height.1 > across {
            "무기가 적보다 높게 지나니 그 시각의 hand를 내리거나 weapon의 올림각을 줄이세요."
        } else if aside > depth.abs() {
            "무기가 적이 있는 쪽까지 돌아가지 않았으니 그 시각의 chest·hips 회전이나 weapon 방향을 적 쪽으로 돌리세요."
        } else if depth > 0.0 {
            "무기가 적 너머를 지나니 그 시각의 hand를 몸 쪽으로 당기거나 steps·pelvis로 덜 다가가세요."
        } else {
            "무기가 적 앞에서 지나가니 그 시각의 hand를 더 내밀거나 steps·pelvis로 몸을 더 보내세요."
        }
    }

    /// The point a strike is meant for: the middle of the height range, on the axis.
    pub fn point(&self, skel: &Skeleton, start_pelvis: Vec3) -> Vec3 {
        self.foot(skel, start_pelvis) + Vec3::Y * (0.5 * (self.height[0] + self.height[1]))
    }
}

// Not the blue the bones are drawn in, nor the white of the other moments.
const COLORS: [(&str, [f32; 3]); 5] = [
    ("노랑", [1.0, 0.85, 0.15]),
    ("주황", [1.0, 0.5, 0.1]),
    ("연두", [0.5, 1.0, 0.35]),
    ("분홍", [1.0, 0.45, 0.85]),
    ("보라", [0.7, 0.5, 1.0]),
];

/// Builds the overlay a capture asked for with `trail` (names of bones, or "tip" and "butt" of
/// the held weapon), `trail_range` ([from, until] seconds), `ghosts` (times) and `target`.
/// `weapon` is `(bone, tip, butt)` in that bone's space.
pub fn capture_overlay(skel: &Skeleton, stack: &LayerStack, weapon: Option<(usize, Vec3, Vec3)>, params: &Value) -> Result<CaptureOverlay, String> {
    let mut out = CaptureOverlay::default();
    let dur = stack.duration();
    let world_at = |t: f64| skel.compute_world_matrices(&stack.evaluate(skel, t));
    let scale = crate::physics::char_scale(skel).max(1e-3);

    // ---- paths
    let mut points: Vec<(String, Box<dyn Fn(&[glam::Mat4]) -> Vec3>)> = Vec::new();
    for name in params["trail"].as_array().into_iter().flatten() {
        let name = name.as_str().ok_or("trail: 본 이름이나 \"tip\", \"butt\"의 배열입니다.")?;
        match (name, weapon) {
            ("tip", Some((b, tip, _))) => points.push(("무기 끝(tip)".into(), Box::new(move |w| w[b].transform_point3(tip)))),
            ("butt", Some((b, _, butt))) => points.push(("무기 자루 끝(butt)".into(), Box::new(move |w| w[b].transform_point3(butt)))),
            ("tip" | "butt", None) => return Err("trail: 붙어 있는 무기가 없습니다(attach_prop).".to_string()),
            _ => {
                let b = skel.find_bone_by_name(name).ok_or_else(|| format!("trail: 본을 찾을 수 없습니다: {name}"))?;
                points.push((name.to_string(), Box::new(move |w| w[b].w_axis.truncate())));
            }
        }
    }
    if !points.is_empty() {
        let fps = f64::from(stack.fps().max(1.0));
        let (from, until) = match params["trail_range"].as_array() {
            Some(a) if a.len() == 2 => (a[0].as_f64().unwrap_or(0.0).clamp(0.0, dur), a[1].as_f64().unwrap_or(dur).clamp(0.0, dur)),
            Some(_) => return Err("trail_range는 [시작, 끝] 초입니다.".to_string()),
            None => (0.0, dur),
        };
        let (first, last) = ((from * fps).round() as usize, (until * fps).round() as usize);
        let frames: Vec<Vec<glam::Mat4>> = (first..=last.max(first)).map(|f| world_at(f as f64 / fps)).collect();
        let n = frames.len().max(2) as f32 - 1.0;
        for (k, (name, at)) in points.iter().enumerate() {
            let (word, rgb) = COLORS[k % COLORS.len()];
            out.legend.push(format!("{word}: {name}의 경로"));
            let path: Vec<Vec3> = frames.iter().map(|w| at(w)).collect();
            for (i, p) in path.iter().enumerate() {
                // Faint where it starts, full where it ends: the way it travels.
                let color = [rgb[0], rgb[1], rgb[2], 0.35 + 0.65 * i as f32 / n];
                if let Some(next) = path.get(i + 1) {
                    out.segment(*p, *next, color);
                }
                // One tick a frame, so wide gaps are fast; a long one every fifth frame.
                let half = scale * if (first + i) % 5 == 0 { 0.05 } else { 0.018 };
                for axis in [Vec3::X, Vec3::Y, Vec3::Z] {
                    out.segment(*p - axis * half, *p + axis * half, color);
                }
            }
        }
        out.legend.push(format!("눈금 하나가 1프레임(1/{fps:.0}초), 긴 눈금은 5프레임마다. 흐린 쪽이 시작, 진한 쪽이 끝."));
    }

    // ---- ghosts: the skeleton is drawn by the renderer, the weapon here
    let (ghost_word, ghost_color) = if params["silhouette"] == true {
        ("회색", [0.35, 0.35, 0.4, 0.8]) // white would vanish on a silhouette's light background
    } else {
        ("흰", [0.95, 0.95, 0.95, 0.7])
    };
    for t in params["ghosts"].as_array().into_iter().flatten() {
        let t = t.as_f64().ok_or("ghosts는 시간(초)의 배열입니다.")?.clamp(0.0, dur);
        out.ghost_times.push(t);
        if let Some((b, tip, butt)) = weapon {
            let w = world_at(t);
            out.segment(w[b].transform_point3(butt), w[b].transform_point3(tip), ghost_color);
        }
    }
    if !out.ghost_times.is_empty() {
        out.legend.push(format!("{ghost_word} 뼈대와 {ghost_word} 선: ghosts에 준 시각의 자세와 무기."));
    }

    // ---- the enemy
    if let Some(target) = Target::read(&params["target"])? {
        let pelvis = bone_for_role(skel, "Hips").or(read_body(skel).hub).ok_or("골반 본을 찾을 수 없습니다.")?;
        let foot = target.foot(skel, world_at(0.0)[pelvis].w_axis.truncate());
        let red = [1.0, 0.25, 0.25, 0.95];
        let ring = |y: f32, k: usize| {
            let a = k as f32 / 16.0 * std::f32::consts::TAU;
            foot + Vec3::new(a.cos() * target.radius, y, a.sin() * target.radius)
        };
        // A person-sized post, and bright bands around the part that is to be hit.
        for k in 0..16 {
            for y in [0.0, 1.7_f32.max(target.height[1])] {
                out.segment(ring(y, k), ring(y, k + 1), [1.0, 0.25, 0.25, 0.45]);
            }
            for y in target.height {
                out.segment(ring(y, k), ring(y, k + 1), red);
            }
            if k % 4 == 0 {
                out.segment(ring(0.0, k), ring(1.7_f32.max(target.height[1]), k), [1.0, 0.25, 0.25, 0.45]);
            }
        }
        out.legend.push("빨간 기둥: 적이 서 있는 자리. 진한 띠 사이가 맞힐 높이.".to_string());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clip::Clip;
    use crate::ik::tests::humanoid_skeleton;
    use serde_json::json;

    #[test]
    fn capture_uses_the_requested_take_without_changing_the_cursor() {
        let clips = [LayerStack::from_base(Clip::new_empty("view", 2.0, 30.0)),
                     LayerStack::from_base(Clip::new_empty("other", 1.0, 60.0))];
        let req = json!({"clip":1, "fps":20});
        let i = capture_clip(&req, Some(0), &clips).unwrap().unwrap();
        assert_eq!(i, 1);
        assert!(capture_clip(&json!({"clip":9}), Some(0), &clips).is_err());
        assert_eq!(capture_times(&json!({}), false, Some(&clips[0]), 1.4).unwrap(), [1.4]);
        assert_eq!(capture_times(&req, false, Some(&clips[i]), 1.4).unwrap(), [0.0]);
        let times = capture_times(&req, true, Some(&clips[i]), 1.4).unwrap();
        assert_eq!(times.len(), 20);
        assert_eq!(times[19], 0.95);
        let req = json!({"clip":1, "times":[0.0,0.5,0.55]});
        assert_eq!(capture_times(&req, true, Some(&clips[i]), 1.4).unwrap(), [0.0, 0.5, 0.55]);
    }

    #[test]
    fn target_checks_the_whole_segment_and_both_end_caps() {
        let t = Target { distance: 2., angle: 0., height: [0.8, 1.2], radius: 0.01 };
        let foot = Vec3::new(1., -0.5, 2.);
        let point = |x, y| foot + Vec3::new(x, y, 0.);
        // The closest point lies between two of the old nine samples.
        assert_eq!(t.gap(foot, point(-0.061, 1.), point(2.8, 1.), 0.35), 0.);
        assert!((t.gap(foot, point(-1., 1.4), point(1., 1.4), 1.) - 0.19).abs() < 1e-5);
        assert!((t.gap(foot, point(0., 0.3), point(0., 0.5), 1.) - 0.29).abs() < 1e-5);
        assert!((t.gap(foot, point(0.02, 1.), point(0.02, 1.), 0.) - 0.01).abs() < 1e-5);
        assert_eq!(t.gap(foot, point(0., 0.), point(0., 2.), 1.), 0.);
        assert!(t.gap(foot, point(-0.6, 1.), point(0.4, 1.), 0.35) > 0.23);
        let point_target = Target { height: [1.; 2], ..t };
        assert!(point_target.gap(foot, point(-1., 0.1), point(1., 1.9), 1.) <= 0.);
    }

    #[test]
    fn malformed_targets_return_errors_instead_of_panicking_on_clamp() {
        for t in [
            json!({"distance":2,"height":[1.8,0.8]}),
            json!({"distance":2,"height":[0,"oops"]}),
            json!({"distance":2,"radius":-0.1}),
            json!({"distance":1e200}),
        ] {
            assert!(Target::read(&t).is_err(), "{t}");
        }
    }

    #[test]
    fn a_trail_has_a_tick_per_frame_and_the_target_stands_behind_when_asked() {
        let skel = humanoid_skeleton();
        let mut clip = Clip::new_empty("t", 1.0, 30.0);
        let pelvis = bone_for_role(&skel, "Hips").unwrap();
        for (t, z) in [(0.0, 0.0), (1.0, 1.0)] {
            let mut tf = skel.bones[pelvis].rest_local;
            tf.translation.z += z;
            clip.set_bone_key(pelvis, t, tf, 1e-4);
        }
        let stack = LayerStack::from_base(clip);
        let o = capture_overlay(&skel, &stack, None, &json!({ "trail": ["head"], "ghosts": [0.5], "target": { "distance": 2.0, "angle": 180 } })).unwrap();
        assert_eq!(o.ghost_times, vec![0.5]);
        // 31 frames: 30 path segments and 3 tick segments a frame, then the post.
        let trail = 2 * (30 + 31 * 3);
        assert!(o.lines.len() > trail, "{}", o.lines.len());
        // The head travels a metre forward with the pelvis.
        let (first, last) = (o.lines[0], o.lines[trail - 6]);
        assert!((last[2] - first[2] - 1.0).abs() < 0.05, "{first:?} {last:?}");
        // Angle 180 puts the enemy two metres behind the start, whichever way the rig faces.
        let forward = character_forward(&skel, &skel.rest_pose());
        let post = Vec3::new(o.lines[trail][0], 0.0, o.lines[trail][2]);
        assert!((post.dot(forward) + 2.0).abs() < 0.35, "{post} {forward}");
        assert!(capture_overlay(&skel, &stack, None, &json!({ "trail": ["tip"] })).is_err());
        assert!(capture_overlay(&skel, &stack, None, &json!({})).unwrap().is_empty());
    }
}
