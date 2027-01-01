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
    // Do not substitute a downsampled estimate when a long advisory window exceeds budget.
    if f.len() > 360 {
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
fn describe(f: &[Frame], height: f32) -> Value {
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
        json!({"path_straightness":path(&hands),"flow":{"half_swing_deg":swing,"stopped_fraction":stop},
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
    let tip = f
        .windows(3)
        .map(|w| Some(w[2].tip_world?.distance(w[0].tip_world?) / (w[2].t - w[0].t)))
        .collect::<Option<Vec<f32>>>()
        .filter(|v| !v.is_empty());
    let slopes: Vec<f32> = tip
        .iter()
        .flat_map(|v| v.windows(2))
        .zip(f[1..].windows(2))
        .map(|(v, t)| (v[1] - v[0]) / (t[1].t - t[0].t))
        .collect();
    let flight = f
        .iter()
        .all(|s| s.side.iter().all(|l| l.sole.is_some()))
        .then(|| {
            let airborne = |s: &Frame| u8::from(!s.side.iter().any(|l| l.planted())) as f32;
            f.windows(2)
                .map(|w| (w[1].t - w[0].t) * (airborne(&w[0]) + airborne(&w[1])) * 0.5)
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
        "tip_speed":tip.and_then(|s|s.into_iter().reduce(f32::max)),
        "tip_accel_brake":{"accel_m_s2":slopes.iter().copied().reduce(f32::max).map(|v|v.max(0.)),
            "brake_m_s2":slopes.iter().copied().reduce(f32::min).map(|v|(-v).max(0.))}})
}
fn bounds(x: &Value) -> (f64, f64) {
    (
        x["start_s"].as_f64().unwrap_or_default(),
        x["end_s"].as_f64().unwrap_or_default(),
    )
}
fn cells(m: &Samples, x: &Value) -> std::ops::RangeInclusive<usize> {
    let (a, b) = bounds(x);
    let fps = m.fps as f64;
    ((a * fps + 0.5).floor() as usize)
        ..=((b * fps + 0.5).ceil() as usize)
            .saturating_sub(1)
            .min((m.duration * m.fps).round() as usize)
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
        let reason = if state.is_none() { "자동 측정 결과가 없어 확인할 수 없습니다." }
            else { "측정 결과가 지정한 조건을 벗어났습니다." };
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
pub(super) fn evaluate(b: &Brief, m: &Samples, e: &mut Evaluation) -> Value {
    let q = &b.request;
    let mut diagnostics =
        json!({"profile":policy::profile(b),"signals":describe(&m.frames,m.height)});
    let list = |key: &str| {
        q.detail
            .get(key)
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default()
    };
    let mut required = std::collections::BTreeMap::<&str, BTreeSet<usize>>::new();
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
    for x in list("segments") {
        let range = cells(m, x);
        if let Some(frames) = m.frames.get(range.clone()) {
            regions.push(json!({"body_mask":x["body_mask"],"start_s":x["start_s"],"end_s":x["end_s"],"signals":describe(frames,m.height)}))
        }
        for id in x["local_required"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            required.entry(id).or_default().extend(range.clone());
        }
    }
    diagnostics["segments"] = json!(regions);
    for (id, indices) in required {
        let rows: Vec<_> = m
            .rows
            .get(id)
            .into_iter()
            .flatten()
            .filter(|(i, _)| indices.contains(i))
            .copied()
            .collect();
        let r = b.rules.get(id);
        let result = r.map(|r| style_result(r, &rows, m.fps, m.duration));
        // A disjoint region without samples may not borrow another region's rows.
        let covered = indices
            .iter()
            .filter(|&&i| i == 0 || !indices.contains(&(i - 1)))
            .all(|&start| {
                let end = indices
                    .range(start..)
                    .copied()
                    .zip(start..)
                    .take_while(|(i, j)| i == j)
                    .last()
                    .map_or(start, |x| x.0);
                rows.iter().any(|(i, _)| (start..=end).contains(i))
            });
        let valid = result
            .as_ref()
            .and_then(|v| v["status"].as_str())
            .filter(|s| covered && *s != "unverified")
            .map(|s| s != "outside");
        obligation(
            e,
            &format!("local.{id}"),
            valid,
            json!({"owner":policy::taxonomy()["rules"][id]["body_mask"],"cells":indices.len(),"result":result}),
        );
    }
    for x in list("contacts") {
        let frames = m.frames.get(cells(m, x));
        let state = frames.and_then(|f| {
            let side = match x["part"].as_str()? {
                "left_foot" => 0,
                "right_foot" => 1,
                _ => return None,
            };
            if x["on"] != "ground" || f.is_empty() || f.iter().any(|s| s.side[side].sole.is_none())
            {
                return None;
            }
            Some(f.iter().all(|s| s.side[side].planted()))
        });
        obligation(e, "contact", state, x.clone());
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
        let info = describe(&f, 2.);
        assert_eq!(info["tip_speed"], json!(1.));
        assert!(info["x_factor_signed"].is_null() && info["flight_fraction"].is_null());
        assert!(info["left"]["flow"]["stopped_fraction"].is_null());
    }
}
