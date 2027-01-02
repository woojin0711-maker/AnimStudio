//! Compare the same beat of two takes without changing selection or undo history.
//! No attack score: an intentional hold, a thrust and a walk need different readings.

use glam::{Mat4, Vec3};
use serde_json::{json, Value};

use crate::layer::LayerStack;
use crate::limbs::{read_body, Body, Limb};
use crate::motion_ops::PropTrack;
use crate::project::SavedProp;
use crate::session::{saved_prop_weapon, AnimSession};
use crate::skeleton::{Skeleton, Transform};

const MAX_INTERVALS: usize = 3600;
// MCP reports durations and suggested sample times to four decimal places.
pub(crate) const TIME_ROUNDING: f64 = 0.000_051;

struct Window {
    times: Vec<f64>,
    fps: f64,
}

impl Window {
    fn new(
        params: &Value,
        active: &LayerStack,
        reference: Option<&LayerStack>,
    ) -> Result<Self, String> {
        let number = |key: &str, default| match params.get(key) {
            None => Ok(default),
            Some(value) => value
                .as_f64()
                .filter(|v| v.is_finite())
                .ok_or_else(|| format!("{key}에 숫자를 입력하세요.")),
        };
        let start = number("start_time", 0.0)?;
        let end = number("end_time", active.duration())?;
        let fps = number("fps", f64::from(active.fps()))?;
        if !(1.0..=240.0).contains(&fps) {
            return Err("fps는 1~240 사이의 초당 표본 수입니다.".into());
        }
        let available =
            reference.map_or(active.duration(), |r| active.duration().min(r.duration()));
        if start < 0.0 || end > available + TIME_ROUNDING || end.min(available) - start < 1e-5 {
            return Err(format!("0 ≤ start_time < end_time ≤ {available:.5}초로, 비교할 모든 클립 안의 구간을 고르세요."));
        }
        let end = end.min(available);
        // Anchor at the requested start. Include the exact end once, even if
        // it is off the grid. Tiny round-off must not add a false speed peak.
        let count = (((end - start - 2.0 * TIME_ROUNDING) * fps).ceil() as usize).max(1);
        if count > MAX_INTERVALS {
            return Err(format!("한 번에 {MAX_INTERVALS}구간까지 잽니다. start_time과 end_time을 좁히거나 fps를 낮춰 주세요."));
        }
        let mut times: Vec<_> = (0..count).map(|i| start + i as f64 / fps).collect();
        times.push(end);
        Ok(Self { times, fps })
    }

    fn speed(&self, p: &[Vec3]) -> Vec<f32> {
        p.windows(2)
            .zip(self.times.windows(2))
            .map(|(v, t)| v[0].distance(v[1]) / (t[1] - t[0]) as f32)
            .collect()
    }

    fn peak(speeds: &[f32]) -> Option<usize> {
        // Report the end of the fastest sample interval, consistently for all
        // bones and props. Do not invent a peak for a stationary point.
        let mut best = 1e-4;
        let mut peak = None;
        for (i, &speed) in speeds.iter().enumerate() {
            if speed > best {
                best = speed;
                peak = Some(i + 1);
            }
        }
        peak
    }

    fn longest_pause(&self, positions: [&[Vec3]; 3], threshold: f32) -> Value {
        let speeds = positions.map(|p| self.speed(p));
        let (mut start, mut best, mut longest) = (0, None, 0.0);
        for i in 0..self.times.len() - 1 {
            if speeds.iter().any(|s| s[i] > threshold) {
                start = i + 1;
            } else {
                let span = self.times[i + 1] - self.times[start];
                if span > longest {
                    best = Some((self.times[start], self.times[i + 1]));
                    longest = span;
                }
            }
        }
        json!({"seconds": longest, "range_s": best, "threshold_m_s": threshold})
    }
}

struct PropPath<'a> {
    index: usize,
    socket: usize,
    offset: Transform,
    track: Option<&'a PropTrack>,
    tips: [Vec3; 2],
    points: [Vec<Vec3>; 2],
    articulated: bool,
}

impl<'a> PropPath<'a> {
    fn new(index: usize, prop: &'a SavedProp, clip: usize) -> Result<Self, String> {
        // Measure rigid endpoints once in prop coordinates. Using the static
        // socket offset here would miss keyed movement of the entire prop.
        let mut local = prop.clone();
        local.local_offset = Transform::IDENTITY;
        let weapon = saved_prop_weapon(&local, None)?;
        Ok(Self {
            index,
            socket: prop.socket_bone,
            offset: prop.local_offset,
            track: prop
                .tracks
                .iter()
                .find(|t| t.clip == clip && t.bone.is_none()),
            tips: [weapon.tip, weapon.butt],
            points: Default::default(),
            articulated: !prop.bone_poses.is_empty()
                || prop
                    .tracks
                    .iter()
                    .any(|t| t.clip == clip && t.bone.is_some()),
        })
    }

    fn push(&mut self, world: &[Mat4], time: f64) {
        let offset = self
            .track
            .and_then(|t| PropTrack::sample_keys(&t.keys, time))
            .unwrap_or(self.offset);
        let transform = world[self.socket] * offset.to_mat4();
        for (path, p) in self.points.iter_mut().zip(self.tips) {
            path.push(transform.transform_point3(p));
        }
    }
}

fn distance(p: &[Vec3]) -> f32 {
    p.windows(2).map(|v| v[0].distance(v[1])).sum()
}

fn chain_length(limb: &Limb, world: &[Mat4]) -> f32 {
    limb.joints
        .windows(2)
        .map(|b| {
            world[b[0]]
                .w_axis
                .truncate()
                .distance(world[b[1]].w_axis.truncate())
        })
        .sum()
}

/// Degrees between two rotations, exact for tiny ones too.
pub(crate) fn turn_deg(a: glam::Quat, b: glam::Quat) -> f32 {
    let delta = a.inverse() * b;
    2. * delta.xyz().length().atan2(delta.w.abs()).to_degrees()
}

/// Monitor parent-relative rotation in every recognized limb, including
/// the arm opposite a held prop. Position-only measurements miss a spinning
/// joint above an otherwise stationary hand.
pub(crate) struct JointSteps {
    joints: Vec<(usize, glam::Quat)>,
    previous: Option<f64>,
    peak: Option<(usize, usize, f32, f32)>,
}

impl JointSteps {
    pub fn new(body: &Body, focus: usize) -> Self {
        let mut ids: Vec<_> = body
            .limbs
            .iter()
            .flat_map(|l| l.joints.iter().copied())
            .chain([focus])
            .collect();
        ids.sort_unstable();
        ids.dedup();
        Self {
            joints: ids.into_iter().map(|b| (b, glam::Quat::IDENTITY)).collect(),
            previous: None,
            peak: None,
        }
    }

    pub fn sample(&mut self, pose: &[Transform], index: usize, time: f64) {
        for (bone, prev) in &mut self.joints {
            let next = pose[*bone].rotation;
            if let Some(t) = self.previous.filter(|t| time - *t > 1e-6) {
                let step = turn_deg(*prev, next);
                let speed = step / (time - t) as f32;
                if speed > self.peak.map_or(0., |p| p.3) {
                    self.peak = Some((*bone, index, step, speed));
                }
            }
            *prev = next;
        }
        self.previous = Some(time);
    }

    pub fn reading(&self, skel: &Skeleton, times: &[f64], fps: f32) -> Value {
        let Some((b, i, step, speed)) = self.peak else {
            return Value::Null;
        };
        json!({"bone":skel.bones[b].name, "from_s":times[i-1], "to_s":times[i],
            "frame":(times[i]*f64::from(fps)).round() as usize,
            "step_deg":step, "degrees_per_second":speed})
    }

    pub fn sudden(&self) -> Option<usize> {
        self.peak.filter(|p| p.2 > 14. && p.3 > 1800.).map(|p| p.1)
    }
}

struct Review<'a> {
    skel: &'a Skeleton,
    body: &'a Body,
    window: Window,
    bone: usize,
    relative: Option<usize>,
    props: &'a [SavedProp],
}

impl Review<'_> {
    fn measure(
        &self,
        stack: &LayerStack,
        clip: usize,
        captures: &mut Vec<usize>,
    ) -> Result<Value, String> {
        let window = &self.window;
        let times = &window.times;
        let at = |i: usize| times[i];
        let mut warnings = Vec::new();
        let mut props = Vec::new();
        for (i, prop) in self.props.iter().enumerate().filter(|(_, p)| p.visible) {
            if prop.socket_bone >= self.skel.bones.len() {
                warnings.push(format!("소품 {i}의 부착 본이 없어 제외했습니다."));
                continue;
            }
            match PropPath::new(i, prop, clip) {
                Ok(path) => props.push(path),
                Err(e) => warnings.push(format!("소품 {i}을 재지 못했습니다. {e}")),
            }
        }

        let limb = self
            .body
            .limb_ending_at(self.bone)
            .filter(|l| l.end() == self.bone);
        let feet: Vec<_> = self.body.feet().collect();
        let rest = self.skel.compute_world_matrices(&self.skel.rest_pose());
        let legs: Vec<_> = feet.iter().map(|l| chain_length(l, &rest)).collect();
        let mut foot_start = vec![Vec3::ZERO; feet.len()];
        let mut previous = vec![[Vec3::ZERO; 2]; feet.len()];
        let mut last_fast = vec![None; feet.len()];
        let mut all_moving = 0.0;
        let (mut focus, mut base, mut center) = (Vec::new(), Vec::new(), Vec::new());
        let (mut spans, mut angles) = (Vec::new(), Vec::new());
        let mut turns = JointSteps::new(self.body, self.bone);
        for (i, &time) in times.iter().enumerate() {
            let pose = stack.evaluate(self.skel, time);
            turns.sample(&pose, i, time);
            let world = self.skel.compute_world_matrices(&pose);
            let pos = |b: usize| world[b].w_axis.truncate();
            focus.push(pos(self.bone));
            base.push(self.relative.map_or(Vec3::ZERO, pos));
            center.push(self.body.hub.map_or(Vec3::ZERO, pos));
            if let Some(l) = limb {
                let start = pos(l.joints[0]);
                let end = pos(l.end());
                spans.push(start.distance(end) / chain_length(l, &world).max(1e-6));
                if l.joints.len() == 3 {
                    let mid = pos(l.joints[1]);
                    let arms = (start - mid)
                        .try_normalize()
                        .zip((end - mid).try_normalize());
                    angles.push(arms.map(|(a, b)| a.angle_between(b).to_degrees()));
                }
            }
            let mut moving = !feet.is_empty() && i > 0;
            for (k, l) in feet.iter().enumerate() {
                let pair = [pos(l.end()), pos(l.tip.unwrap_or(l.end()))];
                if i == 0 {
                    foot_start[k] = pair[0];
                } else {
                    let threshold = 0.5 * legs[k] * (time - times[i - 1]) as f32;
                    if (0..2).all(|j| pair[j].distance(previous[k][j]) > threshold) {
                        last_fast[k] = Some(i);
                    } else {
                        moving = false;
                    }
                }
                previous[k] = pair;
            }
            if moving {
                all_moving += time - times[i - 1];
            }
            for prop in &mut props {
                prop.push(&world, time);
            }
        }
        if focus
            .iter()
            .chain(&base)
            .chain(&center)
            .any(|p| !p.is_finite())
        {
            return Err(
                "구간에 유효하지 않은 본 좌표가 있습니다. 해당 클립의 키와 고정을 확인하세요."
                    .into(),
            );
        }
        let speed = window.speed(&focus);
        let peak = Window::peak(&speed);
        let relative_path: Vec<_> = focus.iter().zip(&base).map(|(p, b)| *p - *b).collect();
        let last = times.len() - 1;
        if let Some(i) = peak {
            captures.extend([i.saturating_sub(1), i, (i + 1).min(last)]);
        }
        let limb_reading = limb.map(|l| {
            let min = (0..=last).min_by(|&a, &b| spans[a].total_cmp(&spans[b])).unwrap();
            captures.push(min);
            let loss = (spans[0].min(spans[last]) - spans[min]).max(0.0);
            if loss >= 0.1 && !l.stands {
                let field = if l.part == crate::ik::BodyPartGroup::LeftArm { "offhand_arc" } else { "hand_arc" };
                warnings.push(format!("{:.3}초에 팔이 양 끝 자세보다 더 접힙니다. 크게 휘두르는 의도라면 compose_motion의 {field}를 true로 시험하고, 일부러 당긴 자세라면 그대로 두세요.", at(min)));
            }
            json!({
                "from_bone": self.skel.bones[l.joints[0]].name,
                "reach_start": spans[0], "reach_end": spans[last],
                "reach_min": spans[min], "reach_min_s": at(min), "reach_dip": loss,
                "reach_at_peak": peak.map(|i| spans[i]),
                "middle_joint": (l.joints.len() == 3).then(|| &self.skel.bones[l.joints[1]].name),
                "angle_at_peak_deg": peak.and_then(|i| angles.get(i)),
            })
        });
        let hub = self.body.hub.map(|b| {
            let min = (0..=last)
                .min_by(|&a, &b| center[a].y.total_cmp(&center[b].y))
                .unwrap();
            captures.push(min);
            json!({"bone": self.skel.bones[b].name, "drop_m": center[0].y - center[min].y,
                "lowest_s": at(min), "lowest_minus_peak_s": peak.map(|p| at(min) - at(p)),
                "travel_m": distance(&center)})
        });
        let foot_motion: Vec<_> = feet
            .iter()
            .enumerate()
            .map(|(k, foot)| {
                let displacement = previous[k][0] - foot_start[k];
                json!({
                    "bone": self.skel.bones[foot.end()].name,
                    "net_xz_m": displacement.with_y(0.0).length(), "threshold_m_s": 0.5 * legs[k],
                    "last_fast_s": last_fast[k].map(at),
                    "last_fast_minus_peak_s": last_fast[k].zip(peak).map(|(i, p)| at(i) - at(p)),
                })
            })
            .collect();
        let visible: Vec<_> = props.iter().map(|p| {
            let tip_peak = Window::peak(&window.speed(&p.points[0]));
            let butt_peak = Window::peak(&window.speed(&p.points[1]));
            captures.extend(tip_peak);
            captures.extend(butt_peak);
            json!({"index": p.index, "socket": self.skel.bones[p.socket].name, "tip_path_m": distance(&p.points[0]),
                "tip_peak_s": tip_peak.map(at), "tip_minus_peak_s": tip_peak.zip(peak).map(|(i, j)| at(i) - at(j)),
                "butt_path_m": distance(&p.points[1]), "butt_peak_s": butt_peak.map(at), "internal_motion_ignored": p.articulated})
        }).collect();
        let scale = legs
            .iter()
            .copied()
            .reduce(f32::max)
            .unwrap_or(1.0)
            .max(1e-3);
        if let Some(i) = turns.sudden() {
            captures.extend([i - 1, i, (i + 1).min(last)]);
            warnings.push(
                "빠르게 돌아간 관절이 있습니다. fastest_joint의 본과 앞뒤 두 자세를 확인하세요."
                    .into(),
            );
        }
        let pause = window.longest_pause([&focus, &base, &center], 0.08 * scale);
        Ok(json!({
            "clip": clip, "name": stack.base.name, "clip_fps": stack.fps(),
            "path_m": distance(&focus), "relative_path_m": self.relative.map(|_| distance(&relative_path)),
            "peak_s": peak.map(at), "peak_speed_m_s": peak.map(|i| speed[i - 1]),
            "peak_frame": peak.map(|i| (at(i) * f64::from(stack.fps())).round() as usize),
            "limb": limb_reading, "hub": hub, "longest_pause": pause,
            "feet": feet.len(), "foot_motion": foot_motion, "all_feet_moving_s": (!feet.is_empty()).then_some(all_moving),
            "props": visible, "notes": warnings, "fastest_joint":turns.reading(self.skel,times,stack.fps()),
        }))
    }
}

pub(crate) fn review(session: &AnimSession, params: &Value) -> Result<Value, String> {
    let skel = &session
        .model
        .as_ref()
        .ok_or("로드된 모델이 없습니다.")?
        .skeleton;
    let index = session.active_stack.ok_or("활성 클립이 없습니다.")?;
    let active = session.current_stack().ok_or("활성 클립이 없습니다.")?;
    let reference = params
        .get("compare_clip")
        .map(|v| {
            let i = v
                .as_u64()
                .and_then(|n| usize::try_from(n).ok())
                .ok_or("compare_clip은 클립 번호입니다.")?;
            session
                .stacks
                .get(i)
                .map(|s| (i, s))
                .ok_or("compare_clip 번호에 해당하는 클립이 없습니다.")
        })
        .transpose()?;
    let body = read_body(skel);
    let resolve = |v: &Value| {
        if !v.is_string() && !v.is_u64() {
            return Err("본 이름 또는 번호를 입력하세요.".to_string());
        }
        session.resolve_bone(v)
    };
    let bone = resolve(&params["bone"])?;
    let relative = match params.get("relative_to") {
        Some(v) => Some(resolve(v)?),
        None => body.hub.filter(|b| *b != bone),
    };
    let window = Window::new(params, active, reference.map(|(_, s)| s))?;
    let review = Review {
        skel,
        body: &body,
        bone,
        relative,
        window,
        props: &session.props,
    };
    let last = review.window.times.len() - 1;
    let mut captures = vec![0, last / 2, last];
    let current = review.measure(active, index, &mut captures)?;
    let mut result = json!({
        "bone": skel.bones[bone].name, "relative_to": relative.map(|b| &skel.bones[b].name),
        "start_time": review.window.times[0], "end_time": review.window.times[last],
        "fps": review.window.fps, "samples": last + 1, "current": current,
    });
    if let Some((i, stack)) = reference {
        let before = review.measure(stack, i, &mut captures)?;
        let diff = |pointer: &str| {
            Some(current.pointer(pointer)?.as_f64()? - before.pointer(pointer)?.as_f64()?)
        };
        result["delta"] = json!({
            "path_m": diff("/path_m"), "relative_path_m": diff("/relative_path_m"),
            "peak_s": diff("/peak_s"), "peak_speed_m_s": diff("/peak_speed_m_s"),
            "reach_at_peak": diff("/limb/reach_at_peak"), "angle_at_peak_deg": diff("/limb/angle_at_peak_deg"),
            "reach_dip": diff("/limb/reach_dip"), "hub_drop_m": diff("/hub/drop_m"),
            "all_feet_moving_s": diff("/all_feet_moving_s"), "longest_pause_s": diff("/longest_pause/seconds"),
        });
        result["reference"] = before;
    }
    captures.sort_unstable();
    captures.dedup();
    result["capture_times"] = json!(captures
        .iter()
        .map(|&i| review.window.times[i])
        .collect::<Vec<_>>());
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clip::Clip;

    #[test]
    fn rounded_clip_times_do_not_create_a_spurious_final_velocity_sample() {
        let clip = LayerStack::from_base(Clip::new_empty("clip", 55.0 / 60.0, 60.0));
        let w = Window::new(&json!({"start_time":0.8333,"end_time":0.9167}), &clip, None).unwrap();
        assert_eq!(w.times.len(), 6);
        assert_eq!(w.times.last(), Some(&clip.duration()));
        let w = Window::new(&json!({"start_time":0.3166,"end_time":0.4167}), &clip, None).unwrap();
        assert_eq!(w.times.len(), 7);
        assert_eq!(w.times.last(), Some(&0.4167));
        assert!(Window::new(&json!({"end_time":0.9168}), &clip, None).is_err());
    }

    #[test]
    fn end_between_two_frames_uses_real_elapsed_time_and_the_window_is_bounded() {
        let clip = LayerStack::from_base(Clip::new_empty("long", 61.0, 60.0));
        assert!(Window::new(&json!({}), &clip, None).is_err());
        let w = Window::new(&json!({"fps":10,"end_time":0.125}), &clip, None).unwrap();
        assert_eq!(w.times, [0.0, 0.1, 0.125]);
        assert_eq!(
            w.speed(&[Vec3::ZERO, Vec3::X, Vec3::X * 1.25]),
            [10.0, 10.0]
        );
        assert_eq!(Window::peak(&[0.0, 0.0]), None);
    }
}

#[cfg(test)]
mod joint_tests {
    use super::*;
    #[test]
    fn detects_fast_rotation_in_the_other_arm_but_not_quaternion_sign_changes() {
        let skel = crate::ik::tests::humanoid_skeleton();
        let right = skel.find_bone_by_name("hand_r").unwrap();
        let left = skel.find_bone_by_name("lowerarm_l").unwrap();
        let mut steps = JointSteps::new(&read_body(&skel), right);
        let mut pose = skel.rest_pose();
        let times = [0., 1. / 60., 2. / 60.];
        steps.sample(&pose, 0, times[0]);
        pose[left].rotation = -pose[left].rotation;
        steps.sample(&pose, 1, times[1]);
        assert!(steps.sudden().is_none());
        pose[left].rotation *= glam::Quat::from_rotation_x(55_f32.to_radians());
        steps.sample(&pose, 2, times[2]);
        assert_eq!(steps.sudden(), Some(2));
        let measured = steps.reading(&skel, &times, 30.);
        assert_eq!(measured["frame"], 1);
        assert_eq!(measured["bone"], "lowerarm_l");
        assert!((measured["step_deg"].as_f64().unwrap() - 55.).abs() < 0.01);
    }
}
