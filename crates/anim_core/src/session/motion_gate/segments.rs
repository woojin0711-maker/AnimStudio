//! Segment overlays are intersected with the existing global sample grid.
//! They cannot remove a global row, change its denominator or award points.
use super::*;
use crate::motion_style::policy;
use std::collections::BTreeSet;

fn path(points: &[Vec3]) -> Option<f32> {
    let length = points.windows(2).map(|w| w[1].distance(w[0])).sum::<f32>();
    (points.len() >= 4 && length.is_finite() && length >= 0.10)
        .then(|| points[0].distance(*points.last().unwrap()) / length)
}
fn signed_turn(frames: &[Frame]) -> f32 {
    frames
        .windows(2)
        .map(|w| (w[1].turn - w[0].turn + 180.).rem_euclid(360.) - 180.)
        .sum()
}
fn extent(values: impl Iterator<Item = f32>) -> Option<f32> {
    let (lo, hi) = values.fold((f32::INFINITY, f32::NEG_INFINITY), |(a, b), v| {
        (a.min(v), b.max(v))
    });
    (hi >= lo).then_some(hi - lo)
}
fn angle_span(values: impl Iterator<Item = Option<f32>>) -> Option<f32> {
    let mut last = None;
    let mut unwrapped = 0.0;
    let mut range = Vec::new();
    for v in values {
        let v = v?;
        if let Some(before) = last {
            let delta: f32 = v - before;
            let step = (delta + 180.).rem_euclid(360.) - 180.;
            if step.abs() >= 180. {
                return None;
            }
            unwrapped += step;
        }
        range.push(unwrapped);
        last = Some(v);
    }
    extent(range.into_iter())
}
fn asym(a: &Value, b: &Value) -> Option<f64> {
    let (a, b) = (a.as_f64()?, b.as_f64()?);
    (a + b > 1e-6).then(|| 100. * (a - b).abs() / (a + b))
}
fn diameter(f: &[Frame], read: impl Fn(&Frame) -> glam::Quat) -> Option<f32> {
    // Exact diameter only. Bound quadratic work without skipping intermediate poses.
    if f.len() > 4096 {
        return None;
    }
    let mut least = 1.0f32;
    for (i, a) in f.iter().enumerate() {
        for b in &f[i + 1..] {
            least = least.min(read(a).dot(read(b)).abs())
        }
    }
    Some((2. * least.acos()).to_degrees())
}
fn ldlj(f: &[Frame], hands: &[Vec3]) -> Option<f64> {
    if hands.len() < 15 || hands.len() != f.len() {
        return None;
    }
    let duration = f64::from(f.last()?.t - f[0].t);
    let h = duration / (hands.len() - 1) as f64;
    if h <= 0.
        || f.windows(2)
            .any(|w| (f64::from(w[1].t - w[0].t) - h).abs() > h * 0.001)
    {
        return None;
    }
    let diff = |x: &[glam::DVec3]| x.windows(2).map(|w| (w[1] - w[0]) / h).collect::<Vec<_>>();
    let v = diff(&hands.iter().map(|p| p.as_dvec3()).collect::<Vec<_>>());
    let peak = v.iter().map(|p| p.length_squared()).reduce(f64::max)?;
    let integral = diff(&diff(&v))
        .iter()
        .map(|p| p.length_squared())
        .sum::<f64>()
        * h;
    let value = -(duration.powi(3) * integral / peak).ln();
    (peak > 1e-14 && value.is_finite()).then_some(value)
}

fn peak_time(f: &[Frame], rotation: impl Fn(&Frame) -> Option<glam::Quat>) -> Option<f32> {
    let mut best = 0.;
    let mut t = None;
    for w in f.windows(2) {
        let speed = rotation(&w[0])?.angle_between(rotation(&w[1])?) / (w[1].t - w[0].t);
        if speed > best {
            best = speed;
            t = Some((w[0].t + w[1].t) * 0.5);
        }
    }
    t
}

fn transitions(f: &[Frame], slot: usize, down: bool) -> Vec<f32> {
    f.windows(2)
        .filter_map(|w| {
            let contact = |s: &Frame| Some(s.ground[slot]? <= 0.03);
            (contact(&w[0])? != down && contact(&w[1])? == down).then_some(w[1].t)
        })
        .collect()
}
fn cycle(f: &[Frame], looping: bool) -> Option<f32> {
    let mut periods = Vec::new();
    for i in [0, 1, 8, 9, 10, 11] {
        for down in [true, false] {
            let mut events = transitions(f, i, down);
            if looping && !events.is_empty() {
                // The last sample closes the loop. Repeat the first event one clip later.
                events.push(events[0] + (f.last()?.t - f.first()?.t));
            }
            periods.extend(events.windows(2).map(|w| w[1] - w[0]).filter(|p| *p > 0.));
        }
    }
    periods.sort_by(f32::total_cmp);
    periods.get(periods.len() / 2).copied()
}

fn quadruped(f: &[Frame], period: f32) -> Option<f32> {
    if period <= 0. || f.last()?.t - f.first()?.t + 1e-5 < period {
        return None;
    }
    let mut phases = Vec::new();
    for side in [0, 1] {
        let front = transitions(f, 8 + side, true);
        let hind = transitions(f, 10 + side, true);
        let mut delta = (*front.first()? - *hind.first()?).rem_euclid(period) / period;
        if delta > 0.9 {
            delta -= 1.;
        }
        phases.push(delta * 100.);
    }
    ((phases[0] - phases[1]).abs() < 50.).then(|| (phases[0] + phases[1]) * 0.5)
}

fn describe(f: &[Frame], height: f32, side: Option<&str>) -> Value {
    if f.len() < 2 || height <= 0. || f.windows(2).any(|w| w[1].t <= w[0].t) {
        return Value::Null;
    }
    let arms = [0, 1].map(|side| {
        let hands:Vec<_>=f.iter().filter_map(|s|s.side[side].hand).collect();
        if hands.len()!=f.len(){return Value::Null}
        let speeds:Vec<_>=hands.windows(2).zip(f.windows(2)).map(|(w,t)|w[0].distance(w[1])/(t[1].t-t[0].t)).collect();
        let peak=speeds.iter().copied().fold(0.,f32::max);
        let stop=(peak>1e-6).then(||speeds.iter().zip(f.windows(2))
            .filter(|(v,_)| **v<0.10*peak).map(|(_,pair)|pair[1].t-pair[0].t).sum::<f32>() / (f.last().unwrap().t-f[0].t));
        let swing=angle_span(f.iter().map(|s|Some(s.side[side].swing))).map(|x|0.5*x);
        let accel=speeds.windows(2).zip(f.windows(3)).map(|(w,t)|(w[1]-w[0]).abs()*2./(t[2].t-t[0].t)/height).reduce(f32::max);
        let elbow=extent(f.iter().map(|s|s.side[side].elbow));
        let arm=diameter(f,|s|s.side[side].arm);
        json!({"hand_ldlj":ldlj(f,&hands),"path_straightness":path(&hands),"flow":{"half_swing_deg":swing,"stopped_fraction":stop},
            "tempo_peak_h_s2":accel,"arm_rom":{"elbow_deg":elbow,"upper_arm_deg":arm}})
    });
    let legs = [0, 1].map(|j| {
        if f.iter().any(|s| s.side[j].sole.is_none()) {
            return Value::Null;
        }
        let thigh = diameter(f, |s| s.side[j].thigh_rotation);
        let knee = extent(f.iter().map(|s| s.side[j].knee));
        json!({"knee_deg":knee,"thigh_deg":thigh})
    });
    let spine = f
        .iter()
        .all(|s| s.measured_spine)
        .then(|| diameter(f, |s| s.chest))
        .flatten();
    // Derive each blade's speeds and slopes independently, then combine
    // extrema. A switch between distant blades must not create a speed spike.
    let tracks: &[Option<usize>] = match (f[0].dual_tips, side) {
        (None, _) => &[None],
        (_, Some("left")) => &[Some(0)],
        (_, Some("right")) => &[Some(1)],
        _ => &[Some(0), Some(1)],
    };
    let mut speeds = Vec::new();
    let mut slopes = Vec::new();
    for &track in tracks {
        let at = |frame: &Frame| match track {
            None => frame.tip_world,
            Some(i) => frame.dual_tips?[i],
        };
        let Some(values) = f.windows(3)
            .map(|w| Some(at(&w[2])?.distance(at(&w[0])?) / (w[2].t - w[0].t)))
            .collect::<Option<Vec<_>>>()
        else {
            if side == Some("both") {
                speeds.clear();
                slopes.clear();
                break;
            }
            continue;
        };
        slopes.extend(values.windows(2).zip(f[1..].windows(2))
            .map(|(v, t)| (v[1] - v[0]) / (t[1].t - t[0].t)));
        speeds.extend(values);
    }
    let slots: &[usize] = if f[0].ground[8].is_some() {
        &[8, 9, 10, 11]
    } else {
        &[0, 1]
    };
    let flight = f
        .iter()
        .all(|s| slots.iter().all(|&j| s.ground[j].is_some()))
        .then(|| {
            let air =
                |s: &Frame| u8::from(slots.iter().all(|&j| s.ground[j].unwrap() > 0.03)) as f32;
            f.windows(2)
                .map(|w| (w[1].t - w[0].t) * (air(&w[0]) + air(&w[1])) * 0.5)
                .sum::<f32>()
                / (f.last().unwrap().t - f[0].t)
        });
    let bounce = f
        .windows(3)
        .map(|w| {
            ((w[2].hip.y - w[1].hip.y) / (w[2].t - w[1].t)
                - (w[1].hip.y - w[0].hip.y) / (w[1].t - w[0].t))
                .abs()
                * 2.
                / (w[2].t - w[0].t)
                / 9.80665
        })
        .reduce(f32::max);
    let turn_abs = f
        .windows(2)
        .map(|w| ((w[1].turn - w[0].turn + 180.).rem_euclid(360.) - 180.).abs())
        .sum::<f32>();
    json!({"advisory":true,"left":arms[0],"right":arms[1],"weight_peak_g":bounce,"turn_net":signed_turn(f),"turn_total_deg":turn_abs,
        "x_factor_rom":angle_span(f.iter().map(|s|s.x_factor)),
        "x_factor_signed":f.iter().map(|s|s.x_factor).collect::<Option<Vec<_>>>().and_then(|a|a.into_iter().max_by(|x,y|x.abs().total_cmp(&y.abs()))),
        "pelvis_rom":{"yaw_deg":angle_span(f.iter().map(|s|s.pelvis_yaw)),"vertical_m":extent(f.iter().map(|s|s.hip.y))},
        "spine_rom":spine,"leg_rom":legs,"flight_fraction":flight,
        "bilateral_asymmetry":asym(&legs[0]["knee_deg"],&legs[1]["knee_deg"]),
        "arm_rom_asymmetry":asym(&arms[0]["arm_rom"]["elbow_deg"],&arms[1]["arm_rom"]["elbow_deg"]),
        "tip_speed":speeds.into_iter().reduce(f32::max),
        "tip_accel_brake":{"accel_m_s2":slopes.iter().copied().reduce(f32::max).map(|v|v.max(0.)),
            "brake_m_s2":slopes.iter().copied().reduce(f32::min).map(|v|(-v).max(0.))}})
}
fn measure(f: &[Frame], m: &Samples, q: &Value, attacks: &[Value], bounds: (f64, f64)) -> Value {
    let mut out = describe(f, m.height, q["side"].as_str());
    if out.is_null() {
        return out;
    }
    let whole_loop = q["loop_required"] == true && f.len() == m.frames.len();
    let period = cycle(f, whole_loop).or_else(|| {
        let times: Vec<_> = m
            .steps
            .iter()
            .filter_map(|&i| m.frames.get(i))
            .filter(|s| s.t >= f[0].t && s.t <= f.last().unwrap().t)
            .map(|s| s.t)
            .collect();
        (m.limbs == 2 && times.len() >= 3 && times.windows(2).all(|w| w[0] < w[1]))
            .then(|| (times.last().unwrap() - times[0]) * 2. / (times.len() - 1) as f32)
    });
    out["cycle_s"] = json!(period);
    let hint = q["cycle_s"].as_f64().map(|x| x as f32);
    out["quadruped_phase"] = json!(period.or(hint).and_then(|p| quadruped(f, p)));
    if q["gait"] != "pace" && q["gait"] != "pronk" {
        if let Some(x) = out["quadruped_phase"].as_f64() {
            out["quadruped_phase"] = json!(x.rem_euclid(100.));
        }
    }
    out["com_bias"] = json!(f
        .iter()
        .filter_map(|s| Some(flat_delta(s.com - s.support_center?).length() * 100. / m.height))
        .reduce(f32::max));
    let distances = f
        .iter()
        .filter_map(|s| {
            let delta = s.side[0].hand? - s.side[1].hand?;
            Some(
                s.weapon_axis
                    .map_or_else(|| delta.length(), |axis| delta.dot(axis).abs())
                    * 100.
                    / m.height,
            )
        })
        .collect::<Vec<_>>();
    out["two_hand_spacing"] = json!(distances.iter().copied().reduce(f32::max));
    out["two_hand_min"] = json!(distances.into_iter().reduce(f32::min));
    let active = match q["side"].as_str().or(q["weapon"].as_str()) {
        Some("left") => 0,
        Some("right") => 1,
        _ => usize::from(
            f[0].side[1].occupied
                || !f[0].side[0].occupied
                    && f.windows(2)
                        .map(|w| {
                            let len = |j: usize| {
                                w[0].side[j]
                                    .hand
                                    .zip(w[1].side[j].hand)
                                    .map_or(0., |(a, b)| a.distance(b))
                            };
                            len(1) - len(0)
                        })
                        .sum::<f32>()
                        > 0.,
        ),
    };
    let arm = if active == 0 { "left" } else { "right" };
    for id in ["path_straightness", "hand_ldlj"] {
        out[id] = out[arm][id].clone();
    }
    out["arm_rom"] = json!([&out["left"]["arm_rom"], &out["right"]["arm_rom"]]);
    let pelvis = peak_time(f, |s| Some(s.pelvis_rotation));
    let chest = peak_time(f, |s| s.chest_rotation);
    let hand = peak_time(f, |s| s.side[active].hand_rotation);
    out["chain_peaks_s"] = json!([pelvis, chest, hand]);
    out["chain_lag_ms"] = json!(pelvis
        .zip(chest)
        .zip(hand)
        .map(|((p, _), h)| (h - p) * 1000.));
    out["secondary_lag"] = json!(peak_time(f, |s| Some(s.secondary?.0))
        .zip(peak_time(f, |s| Some(s.secondary?.1)))
        .map(|(a, b)| (b - a) * 1000.));
    let travel = flat_delta(f.last().unwrap().hip - f[0].hip)
        .try_normalize()
        .or_else(|| m.ground_velocity.try_normalize());
    out["gaze_target_error"] = json!(f
        .iter()
        .filter_map(|s| {
            let (origin, ray) = s.head_ray?;
            let target = s.target.and_then(|p| (p - origin).try_normalize());
            let direction = match q["facing"].as_str() {
                Some("travel") => travel,
                Some("target" | "upper_target") => target.or(m.gaze_forward),
                _ => target.or(travel),
            }?;
            Some(ray.angle_between(direction).to_degrees())
        })
        .reduce(f32::max));
    let (start, end) = bounds;
    let mut events = Vec::new();
    let mut windows = Vec::new();
    let mut holds = Vec::new();
    for row in attacks.iter().filter(|v| v["check"] == "hit_contact") {
        let r = &row["measured"];
        if let Some(t) = r["first_s"].as_f64().filter(|&t| {
            t >= start && (t < end || t == end && (end - m.duration as f64).abs() < 1e-5)
        }) {
            events.push(t);
            if let Some(w) = r["active_window"].as_array() {
                windows.push((t, w));
            }
            if let Some(ok) = r["hitstop_hold"].as_bool() {
                holds.push(ok)
            }
        }
    }
    out["hitstop_hold"] = json!((!holds.is_empty()).then(|| u8::from(holds.iter().all(|&ok| ok))));
    let mut phases = Vec::new();
    events.sort_by(f64::total_cmp);
    events.dedup();
    for (i, &at) in events.iter().enumerate() {
        let left = if i == 0 { start } else { events[i - 1] };
        let right = events.get(i + 1).copied().unwrap_or(end);
        let window = ["segments", "windows"]
            .iter()
            .flat_map(|&k| q[k].as_array().into_iter().flatten())
            .find(|x| {
                (x["phase"] == "active" || x["kind"] == "active")
                    && bounds_of(x).0 <= at
                    && at < bounds_of(x).1
            });
        let declared = windows
            .iter()
            .find(|(t, _)| *t == at)
            .map(|(_, w)| *w)
            .or_else(|| q["hit_window"].as_array());
        let Some((a, b)) = window
            .map(bounds_of)
            .or_else(|| declared.and_then(|w| Some((w.first()?.as_f64()?, w.last()?.as_f64()?))))
        else {
            continue;
        };
        let (a, b) = (a.clamp(left, right), b.clamp(left, right));
        if right > left && a <= at && at <= b {
            phases.push([
                (a - left) / (right - left),
                (b - a) / (right - left),
                (right - b) / (right - left),
            ]);
        }
    }
    out["windup_active_tail"] = json!(phases);
    out
}

fn bounds_of(x: &Value) -> (f64, f64) {
    (
        x["start_s"].as_f64().unwrap_or_default(),
        x["end_s"].as_f64().unwrap_or_default(),
    )
}
fn cells(m: &Samples, x: &Value) -> std::ops::RangeInclusive<usize> {
    let (a, b) = bounds_of(x);
    // Intersect the window with sample cells. A tie at the lower boundary
    // belongs to the next cell, a tie at the upper boundary to the previous.
    let at = |t: f32, lower: bool| {
        let i = m.frames.partition_point(|f| f.t < t);
        let Some(frame) = m.frames.get(i) else { return i.saturating_sub(1) };
        // A sample center always belongs to its own cell, even at the clip end.
        if t == frame.t { return i; }
        let edge = cell_edge(&m.frames, i);
        // A midpoint formed from two f32 sample times can round one ulp
        // differently from the same boundary supplied as a decimal.
        let tie = (t - edge).abs() <= f32::EPSILON * edge;
        let right = if tie { lower } else { t > edge };
        if right { i } else { i.saturating_sub(1) }
    };
    at(a as f32, true)..=at(b as f32, false)
}
/// A missing sensor is different from a measured violation.
fn obligation(e: &mut Evaluation, code: &str, state: Option<bool>, data: Value) {
    if state != Some(true) {
        let item = match code {
            "surface_geometry" => format!("surface {}", data["surface"]),
            "contact" => format!("contact {} / {}", data["part"], data["on"]),
            "grip_mode" => format!("grip_mode {}", data["grip_mode"]),
            _ => code.to_owned(),
        };
        let reason = if state.is_none() {
            "자동 측정 결과가 없어 확인할 수 없습니다."
        } else {
            "측정 결과가 지정한 조건을 벗어났습니다."
        };
        e.issues.push(issue(
            code,
            if state.is_none() { "UNVERIFIED" } else { "P1" },
            &format!("{item} 항목은 {reason}"),
            data.clone(),
        ));
    }
    e.checks.push(json!({"code":code,"group":"contract","required":true,"measured":state.is_some(),"passed":state==Some(true),"value":data,"weight":0.0}));
}
fn grip(frame: &Frame, mode: &str, side: &str) -> Option<bool> {
    let occupied = |j: usize| frame.side[j].occupied;
    let near = |j: usize| frame.side[j].support.is_some();
    let hand = match side {
        "left" => Some(0),
        "right" => Some(1),
        _ => None,
    };
    if frame.side.iter().all(|s| s.hand.is_none()) {
        return None;
    }
    Some(match mode {
        "dual" => occupied(0) && occupied(1),
        "one_hand" => (occupied(0) ^ occupied(1)) && hand.is_none_or(occupied),
        // Occupancy alone cannot prove a reversed grip.
        "one_hand_reverse" => return None,
        "two_hand_close" | "two_hand_split" | "support" => {
            (occupied(0) && near(1)) || (occupied(1) && near(0))
        }
        "none" => !occupied(0) && !occupied(1),
        "regrip" => occupied(0) || occupied(1),
        _ => return None,
    })
}
fn sensor_values(id: &str, s: &Value) -> Vec<f32> {
    let mut values = Vec::new();
    let mut add = |v: &Value| {
        if let Some(n) = v.as_f64().filter(|v| v.is_finite()) {
            values.push(n as f32)
        }
    };
    match id {
        "two_hand_spacing" => {
            add(&s["two_hand_min"]);
            add(&s[id]);
        }
        "tip_accel_brake" => {
            add(&s[id]["accel_m_s2"]);
            add(&s[id]["brake_m_s2"]);
        }
        "pelvis_rom" => add(&s[id]["yaw_deg"]),
        "arm_rom" | "leg_rom" => {
            for limb in s[id].as_array().into_iter().flatten() {
                for angle in limb.as_object().into_iter().flat_map(|o| o.values()) {
                    add(angle)
                }
            }
        }
        "windup_active_tail" => {
            for event in s[id].as_array().into_iter().flatten() {
                for fraction in event.as_array().into_iter().flatten() {
                    if let Some(x) = fraction.as_f64() {
                        values.push((100. * x) as f32)
                    }
                }
            }
        }
        _ => add(&s[id]),
    }
    values
}
fn evaluate_rule(
    m: &Samples,
    id: &str,
    r: &Rule,
    s: &Value,
    range: std::ops::RangeInclusive<usize>,
) -> Value {
    let start = *range.start();
    let rows = if policy::SENSORS.contains(&id) {
        sensor_values(id, s)
            .into_iter()
            .map(|x| (start, x))
            .collect::<Vec<_>>()
    } else if let Some(frames) = m.frames.get(range.clone()).filter(|f| !f.is_empty()) {
        let row = |value: f32| vec![(start, value)];
        match id {
            "head_bob" => extent(frames.iter().filter_map(|f| Some(f.head_ray?.0.y)))
                .map_or_else(Vec::new, |x| row(100. * x / m.height)),
            "shoulder_bob" => extent(frames.iter().filter_map(|f| f.shoulder_height))
                .map_or_else(Vec::new, |x| row(50. * x / m.height)),
            "gaze_changes" if frames.len() > 1 && frames[0].head_ray.is_some() => {
                row(frames.iter().filter(|f| f.gaze_change).count() as f32
                    / (frames.last().unwrap().t - frames[0].t))
            }
            "gaze" => {
                let values = m
                    .rows
                    .get("gaze_sample")
                    .into_iter()
                    .flatten()
                    .filter(|(i, _)| range.contains(i))
                    .map(|(_, v)| *v)
                    .collect::<Vec<_>>();
                if values.is_empty() {
                    Vec::new()
                } else {
                    row(values.iter().sum::<f32>() / values.len() as f32)
                }
            }
            "support_diff"
                if frames
                    .iter()
                    .all(|s| s.ground[0].is_some() && s.ground[1].is_some()) =>
            {
                let contacts = |i: usize| {
                    frames
                        .iter()
                        .filter(|f| f.ground[i].unwrap() <= 0.03)
                        .count()
                };
                row(contacts(0).abs_diff(contacts(1)) as f32 * 100. / frames.len() as f32)
            }
            "sway" if frames.len() > 1 => {
                let delta = frames.last().unwrap().hip - frames[0].hip;
                let duration = frames.last().unwrap().t - frames[0].t;
                extent(frames.iter().map(|s| {
                    (s.hip - delta * ((s.t - frames[0].t) / duration)).dot(m.lateral)
                }))
                .map_or_else(Vec::new, |x| row(100. * x / m.height))
            }
            "bounce" => extent(frames.iter().map(|f| f.hip.y))
                .map_or_else(Vec::new, |x| row(100. * x / m.height)),
            "double_support" => row(100.
                * frames
                    .iter()
                    .filter(|f| f.side.iter().all(|l| l.planted()))
                    .count() as f32
                / frames.len() as f32),
            "torso_turn" => angle_span(
                frames
                    .iter()
                    .map(|f| f.measured_spine.then_some(f.torso_yaw)),
            )
            .map_or_else(Vec::new, |x| row(x * 0.5)),
            "arm_swing" => ["left", "right"]
                .iter()
                .filter_map(|&side| {
                    Some((start, s[side]["flow"]["half_swing_deg"].as_f64()? as f32))
                })
                .collect(),
            _ => m
                .rows
                .get(id)
                .into_iter()
                .flatten()
                .filter(|(i, _)| range.contains(i))
                .copied()
                .collect(),
        }
    } else {
        Vec::new()
    };
    style_result(r, &rows, &m.frames)
}
fn state(value: &Value) -> Option<bool> {
    value["status"]
        .as_str()
        .filter(|s| *s != "unverified")
        .map(|s| s != "outside")
}
fn merged(b: &Brief, list: &[Value]) -> Vec<Value> {
    let signature = |x: &Value| {
        let mut key = x.clone();
        key.as_object_mut()
            .unwrap()
            .retain(|k, _| !matches!(k.as_str(), "id" | "label" | "start_s" | "end_s"));
        if let Some(ids) = key["local_required"].as_array_mut() {
            ids.sort_by(|a, b| a.as_str().cmp(&b.as_str()));
        }
        // Identical gaze labels can have different limits across a gait change.
        (key, policy::overlaps_side_step(b, x))
    };
    let mut sorted = list.to_vec();
    sorted.sort_by(|x, y| {
        x["body_mask"]
            .as_str()
            .cmp(&y["body_mask"].as_str())
            .then_with(|| bounds_of(x).0.total_cmp(&bounds_of(y).0))
    });
    let mut out: Vec<Value> = Vec::new();
    for x in sorted {
        if let Some(last) = out
            .last_mut()
            .filter(|last| bounds_of(last).1 == bounds_of(&x).0 && signature(last) == signature(&x))
        {
            last["end_s"] = x["end_s"].clone();
        } else {
            out.push(x)
        }
    }
    out
}
pub(super) fn evaluate(b: &Brief, m: &Samples, e: &mut Evaluation, attacks: &[Value]) -> Value {
    let q = &b.request;
    let mut input = serde_json::to_value(q).unwrap();
    input.as_object_mut().unwrap().retain(|_, v| !v.is_null());
    let list = |key: &str| {
        q.detail
            .get(key)
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default()
    };
    let signals = measure(&m.frames, m, &input, attacks, (0., m.duration as f64));
    let clip_cycle = signals["cycle_s"].as_f64();
    let global = policy::sensor_targets(b, &input);
    let mut diagnostics = json!({"profile":policy::profile(b),"signals":signals,"targets":global,"protected_margin_s":0.});
    for (id, r) in &global {
        let result = evaluate_rule(m, id, r, &signals, 0..=m.frames.len().saturating_sub(1));
        if b.rules.get(id).is_some_and(|r| r.required) {
            obligation(e, &format!("style.{id}"), state(&result), result.clone());
        }
        diagnostics["results"][id] = result;
    }
    let mut regions = Vec::new();
    if q.has_action("grab") {
        obligation(e, "grab", None, Value::Null);
    }
    // An environment label is not proof of wall or fluid contact.
    let surfaces: BTreeSet<_> = q
        .detail
        .get("surface")
        .into_iter()
        .chain(list("segments").iter().map(|s| &s["surface"]))
        .filter_map(Value::as_str)
        .filter(|v| matches!(*v, "water" | "wall" | "cover" | "stairs_up" | "stairs_down"))
        .collect();
    for surface in surfaces {
        obligation(e, "surface_geometry", None, json!({"surface":surface}));
    }
    let plan = policy::validate(&input, &Value::Null, m.fps as f64).unwrap_or_default();
    let mut required = std::collections::BTreeMap::<String, (BTreeSet<usize>, Vec<Value>)>::new();
    for x in merged(b, list("segments")) {
        let range = cells(m, &x);
        let mut axes = policy::segment_input(b, &x);
        if axes["initiation"].is_null() {
            let (start, end) = bounds_of(&x);
            let mut labels = attacks
                .iter()
                .map(|r| &r["measured"])
                .filter(|r| r["first_s"].as_f64().is_some_and(|t| start <= t && t < end))
                .filter_map(|r| r["initiation"].as_str());
            if let Some(first) = labels.next() {
                if labels.all(|l| l == first) {
                    axes["initiation"] = json!(first);
                }
            }
        }
        let targets = policy::segment_rules(b, &axes, &x);
        let error = targets.as_ref().err().cloned();
        let targets = targets.unwrap_or_default();
        for k in ["cycle_s", "segments", "windows", "hit_window"] {
            axes[k] = input[k].clone();
        }
        let frames = m.frames.get(range.clone()).unwrap_or_default();
        let mut signals = measure(frames, m, &axes, attacks, bounds_of(&x));
        // A hint may constrain submission, but cannot prove a complete gait window.
        let period = signals["cycle_s"].as_f64().or(clip_cycle);
        let (start, end) = bounds_of(&x);
        let slots: &[usize] = if m.limbs == 4 { &[8, 9, 10, 11] } else { &[0, 1] };
        let short_hint = period.zip(axes["cycle_s"].as_f64())
            .is_some_and(|(p, hint)| hint + 1. / f64::from(m.fps) < p);
        let full_cycle = period.is_none_or(|p| end - start + 1e-5 >= p)
            && ((period.is_some() && !short_hint) || slots.iter().all(|&j| {
                !transitions(frames, j, true).is_empty() && !transitions(frames, j, false).is_empty()
            }));
        if full_cycle && signals.is_object() && signals["cycle_s"].is_null() {
            signals["cycle_s"] = json!(period);
        }
        let margin = plan["boundaries"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|v| {
                v["body_mask"] == x["body_mask"] && (v["t"] == x["end_s"] || v["t"] == x["start_s"])
            })
            .filter_map(|v| v["advisory_s"].as_f64())
            .fold(0., f64::max);
        let mut results = json!({});
        for (id, rule) in &targets {
            if policy::taxonomy()["rules"][id]["global_only"] != true {
                results[id] = evaluate_rule(m, id, rule, &signals, range.clone());
            }
        }
        for id in x["local_required"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            let entry = required.entry(id.into()).or_default();
            entry.0.extend(range.clone());
            let mut result = results[id].clone();
            if result.is_null() {
                result = json!({"status":"unverified","samples":0});
            }
            if (axes["gait"].is_string() || matches!(axes["action"].as_str(), Some("walk" | "run" | "side_step")))
                && policy::taxonomy()["rules"][id]["body_mask"] == "lower_body"
                && policy::taxonomy()["rules"][id]["time"] == "W"
                && !full_cycle
            {
                result = json!({"status":"unverified","reason":"한 주기의 발 접지 또는 이륙을 확인할 수 없습니다."});
            }
            results[id] = result.clone();
            entry.1.push(result);
        }
        regions.push(json!({"body_mask":x["body_mask"],"start_s":x["start_s"],"end_s":x["end_s"],"signals":signals,"targets":targets,
            "results":results,"composition_error":error,"advisory_margin_s":margin,"protected_margin_s":0.}));
    }
    diagnostics["segments"] = json!(regions);
    for (id, (indices, results)) in required {
        let valid = if results.iter().any(|v| state(v) == Some(false)) {
            Some(false)
        } else if results.iter().any(|v| state(v).is_none()) {
            None
        } else {
            Some(true)
        };
        obligation(
            e,
            &format!("local.{id}"),
            valid,
            json!({"owner":policy::taxonomy()["rules"][&id]["body_mask"],"cells":indices.len(),"results":results}),
        );
    }
    for x in list("contacts") {
        let range = m
            .frames
            .get(cells(m, x))
            .filter(|f| !f.is_empty() && x["on"] == "ground")
            .and_then(|f| {
                let slot = policy::GROUND_CONTACT_PARTS
                    .iter()
                    .position(|&k| x["part"] == k)?;
                f.iter().try_fold([f32::INFINITY, f32::NEG_INFINITY], |[lo, hi], s| {
                    let y = s.ground[slot]?;
                    Some([lo.min(y), hi.max(y)])
                })
            });
        let mut data = x.clone();
        data["surface_range_m"] = json!(range);
        obligation(e, "contact", range.map(|[lo, hi]| lo >= -0.02 && hi <= 0.03), data);
    }
    let global = json!({"start_s":0.,"end_s":m.duration,"grip_mode":q.detail.get("grip_mode"),"side":q.detail.get("side")});
    for x in list("segments")
        .iter()
        .chain(list("windows"))
        .chain(std::iter::once(&global))
    {
        if let Some(mode) = x["grip_mode"].as_str() {
            let side = x["side"].as_str().unwrap_or("");
            let state = m
                .frames
                .get(cells(m, x))
                .filter(|f| !f.is_empty())
                .and_then(|f| {
                    f.iter()
                        .try_fold(true, |ok, s| Some(ok && grip(s, mode, side)?))
                });
            obligation(e, "grip_mode", state, x.clone());
        }
    }
    diagnostics
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn audit_time_cells_split_at_real_midpoints_without_extending_earlier_windows() {
        for (fps, duration, last) in [(30., 0.505, 16), (60., 1.005, 61)] {
            let mut m = Samples { fps, duration, ..Default::default() };
            m.frames = (0..last).map(|i| Frame { t: i as f32 / fps, ..Default::default() }).collect();
            m.frames.push(Frame { t: duration, ..Default::default() });
            let mid = duration - 0.0025;
            let range = |a: f32, b: f32| cells(&m, &json!({"start_s":a, "end_s":b}));
            assert_eq!(range(0., duration), 0..=last);
            assert_eq!(range(0., mid), 0..=last - 1);
            assert_eq!(range(mid, duration), last..=last);
            assert_eq!(range(0., mid + 0.0001), 0..=last);
            assert_eq!(range(0.5 / fps, 1.5 / fps), 1..=1);
        }
    }

    #[test]
    fn t25_t26_short_paths_and_angle_wrap() {
        assert_eq!(path(&[Vec3::ZERO; 4]), None);
        assert_eq!(
            path(&[Vec3::ZERO, Vec3::X * 0.03, Vec3::X * 0.06, Vec3::X * 0.10]),
            Some(1.)
        );
        let f = [179., -179., -175.].map(|turn| Frame {
            turn,
            ..Default::default()
        });
        assert_eq!(signed_turn(&f), 6.);
        assert_eq!(angle_span(f.iter().map(|v| Some(v.turn))), Some(6.));
        assert_eq!(angle_span([Some(1.), None, Some(2.)].into_iter()), None);
        assert_eq!(asym(&json!(0.), &json!(0.)), None);
        assert_eq!(asym(&json!(1.), &json!(3.)), Some(50.));
        let mut f = [0., 0.1, 0.2, 0.3].map(|t| Frame {
            t,
            tip_world: Some(Vec3::X * t),
            ..Default::default()
        });
        for s in &mut f {
            s.side[0].hand = Some(Vec3::ZERO)
        }
        let info = describe(&f, 2., None);
        assert_eq!(info["tip_speed"], json!(1.));
        assert!(info["x_factor_signed"].is_null() && info["flight_fraction"].is_null());
        assert!(info["left"]["flow"]["stopped_fraction"].is_null());
    }

    #[test]
    fn adjacent_gaze_windows_keep_distinct_gait_limits() {
        let spans = json!([
            {"body_mask":"lower_body","action":"side_step","start_s":0,"end_s":1},
            {"body_mask":"lower_body","action":"walk","start_s":1,"end_s":2},
            {"body_mask":"head_gaze","facing":"upper_target","start_s":0,"end_s":1},
            {"body_mask":"head_gaze","facing":"upper_target","start_s":1,"end_s":1.5},
            {"body_mask":"head_gaze","facing":"upper_target","start_s":1.5,"end_s":2}
        ]);
        let brief = crate::motion_style::resolve(&json!({
            "action":"walk","preset":"knight","duration_s":2,"segments":spans
        })).unwrap();
        let regions = merged(&brief, spans.as_array().unwrap());
        assert_eq!(regions.len(), 4);
        assert_eq!(bounds_of(&regions[0]), (0., 1.));
        assert_eq!(bounds_of(&regions[1]), (1., 2.));
    }

    #[test]
    fn forward_gaze_requires_a_head_and_uses_the_initial_heading() {
        let mut m = Samples {
            duration: 1., fps: 60., height: 2., gaze_forward: Some(Vec3::X),
            ..Default::default()
        };
        m.frames = (0..=60).map(|i| Frame {
            t: i as f32 / 60.,
            ..Default::default()
        }).collect();
        let q = json!({"action":"side_step","facing":"target"});
        let error = |m: &Samples| measure(&m.frames, m, &q, &[], (0., 1.))["gaze_target_error"].clone();
        assert!(error(&m).is_null());
        for f in &mut m.frames {
            f.head_ray = Some((Vec3::Y, Vec3::X));
        }
        assert_eq!(error(&m), 0.);
        m.frames[30].target = Some(Vec3::Y + Vec3::Z);
        assert_eq!(error(&m), 90.);
    }

    #[test]
    fn stage5a_all_sensors_read_geometry_and_apply_limits() {
        use glam::Quat;
        let mut m = Samples {
            duration: 2.,
            fps: 60.,
            height: 2.,
            ..Default::default()
        };
        for i in 0..=120 {
            let t = i as f32 / 60.;
            let turn = |lag: f32| Quat::from_rotation_y(((t - lag) * 3.).tanh());
            let mut f = Frame {
                t,
                hip: Vec3::new(t, 1. + t * 0.02, 0.),
                head_ray: Some((Vec3::Y, Vec3::X)),
                support_center: Some(Vec3::ZERO),
                com: Vec3::Y + Vec3::Z * 0.1,
                tip_world: Some(Vec3::Z * t * t),
                pelvis_rotation: turn(0.4),
                chest_rotation: Some(turn(0.5)),
                secondary: Some((turn(0.4), turn(0.6))),
                x_factor: Some(t * 5.),
                pelvis_yaw: Some(t * 10.),
                measured_spine: true,
                chest: turn(0.5),
                ..Default::default()
            };
            for (side, l) in f.side.iter_mut().enumerate() {
                let d = side as f32;
                l.hand = Some(Vec3::X * t + Vec3::Y * (t * t * t * 0.02 + d * 0.15));
                l.hand_rotation = Some(turn(0.6));
                l.arm = turn(0.5);
                l.elbow = t * (20. + d);
                l.knee = t * (10. + d);
                l.thigh_rotation = turn(0.4);
                l.sole = Some(0.);
                for (slot, offset) in [(8 + side, 30), (10 + side, 0)] {
                    f.ground[slot] = Some(if (i + offset + side * 30) % 60 < 30 {
                        0.1
                    } else {
                        0.
                    });
                }
            }
            m.frames.push(f);
        }
        let q = json!({"preset":"knight","action":"idle","initiation":"proximal","facing":"travel","gait":"trot"});
        let hits = [
            json!({"check":"hit_contact","measured":{"first_s":1.,"hitstop_hold":true,"active_window":[0.9,1.1]}}),
        ];
        let signals = measure(&m.frames, &m, &q, &hits, (0., 2.));
        assert_eq!(signals["cycle_s"], 1.);
        assert!((signals["quadruped_phase"].as_f64().unwrap() - 50.).abs() < 0.01);
        assert!((signals["chain_lag_ms"].as_f64().unwrap() - 200.).abs() < 25.);
        assert_eq!(policy::SENSORS.len(), 21);
        for &id in policy::SENSORS {
            let mut r = policy::sensor_rule(&q, id).unwrap();
            let test = |r: &Rule, s: &Value| state(&evaluate_rule(&m, id, r, s, 0..=120));
            assert_eq!(test(&r, &signals), Some(true), "{id} {signals}");
            assert_eq!(test(&r, &Value::Null), None, "{id}");
            r.ideal = [9999., 10000.];
            r.allowed = r.ideal;
            r.warning = r.ideal;
            r.limit = r.ideal;
            assert_eq!(test(&r, &signals), Some(false), "{id}");
        }
        let mut request = json!({"preset":"knight","action":"idle","duration_s":2.,
            "segments":[{"start_s":0.,"end_s":2.,"body_mask":"full","action":"idle","local_required":policy::SENSORS}]});
        let assess = |input: &Value, samples: &Samples| {
            let mut evaluation = Evaluation::default();
            let brief = style::resolve(input).unwrap();
            evaluate(&brief, samples, &mut evaluation, &hits);
            evaluation
        };
        let ok = assess(&request, &m);
        assert_eq!(ok.checks.len(), 21);
        assert!(ok.issues.is_empty(), "{:?}", ok.issues);
        for id in policy::SENSORS {
            request["overrides"][*id] = json!({"ideal":[9999,10000],"allowed":[9999,10000],"warning":[9999,10000],"limit":[9999,10000]});
        }
        let failed = assess(&request, &m);
        assert_eq!(
            failed
                .issues
                .iter()
                .filter(|v| v["severity"] == "P1")
                .count(),
            21
        );
        let missing = assess(
            &request,
            &Samples {
                duration: 2.,
                fps: 60.,
                ..Default::default()
            },
        );
        assert_eq!(
            missing
                .issues
                .iter()
                .filter(|v| v["severity"] == "UNVERIFIED")
                .count(),
            21
        );
        let short = &m.frames[..14];
        assert!(measure(short, &m, &q, &[], (0., 0.2))["hand_ldlj"].is_null());
        assert!(cycle(short, false).is_none());
        let mut long = vec![Frame::default(); 361];
        long[177].chest = Quat::from_rotation_y(1.);
        assert!((diameter(&long, |x| x.chest).unwrap() - 1f32.to_degrees()).abs() < 0.01);
    }
    #[test]
    fn t25_t26_reversal_and_one_bad_frame_survive_rest() {
        let f = [170., 179., -175., 179., 170.].map(|turn| Frame {
            turn,
            ..Default::default()
        });
        assert_eq!(signed_turn(&f), 0.);
        assert_eq!(angle_span(f.iter().map(|s| Some(s.turn))), Some(15.));
        let r = policy::sensor_rule(&json!({"facing":"target"}), "gaze_target_error").unwrap();
        let mut rows = vec![(0, 0.); 600];
        rows[10] = (10, 21.);
        let result = style_result(&r, &rows, &super::super::tests::test_grid(60., 600));
        assert_eq!(result["outside_frames"], 1);
        assert_eq!(state(&result), Some(false));
        assert_eq!(state(&style_result(&r, &[], &[])), None);
    }
}
