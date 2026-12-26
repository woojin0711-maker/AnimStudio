//! Compare alternatives for the selected fresh draft only. Existing clips,
//! explicit timing settings, and poses a user supplied never enter this pass.
use super::draft::{measurements, q};
use crate::compose::{smoothstep, ComposeReport};
use serde_json::{json, Value};

fn read(v: &Value) -> f32 {
    v.as_f64().unwrap_or_default() as f32
}

fn count(info: &Value, key: &str) -> u64 {
    info["limits"][key].as_u64().unwrap_or(0)
}

fn defects(info: &Value) -> bool {
    let limits = ["range", "speed", "body", "stretch"];
    limits.iter().any(|key| count(info, key) != 0)
        || info["findings"]
            .as_array()
            .is_some_and(|a| a.iter().any(|x| x["code"] != "wrist_at_start"))
        || info["warnings"]
            .as_array()
            .is_some_and(|a| a.len() > count(info, "strength").min(2) as usize)
}

// An unwind after contact can perturb the reconstructed hand speed by a
// few parts in 100,000. Only when clearing a rig violation on a free swing,
// compare that ratio at the precision of the authored plan and MCP report.
// Keep joint, clearance, contact and speed limits at full precision.
fn preparation_too_fast(before: &Value, candidate: &Value) -> bool {
    let prior = read(&before["prep_to_peak"]).max(0.17);
    let after = read(&candidate["prep_to_peak"]);
    after > prior
        && !(before["strike"].is_null()
            && before["surface_contact"].is_null()
            && count(candidate, "rig") < count(before, "rig")
            && q(after) == q(prior))
}

// Prefer a one-way shift of support. Do not buy speed with a folding
// elbow, extra shoulder rotation, a second rise or a glancing graze.
fn preserves(before: &Value, candidate: &Value, fraction: f32) -> bool {
    if defects(candidate)
        || ["rig", "strength"]
            .iter()
            .any(|k| count(candidate, k) > count(before, k))
        || read(&candidate["prop_clearance"]["min"]) < 0.
        || read(&candidate["fastest_joint"]["step_deg"])
            > read(&before["fastest_joint"]["step_deg"]).max(21.)
        || preparation_too_fast(before, candidate)
        || read(&candidate["speed_fraction_at_hit"])
            < read(&before["speed_fraction_at_hit"]).min(fraction) - 0.035
        || read(&candidate["worst_edge_deg"]) > (read(&before["worst_edge_deg"]) + 2.5).max(10.)
        || read(&candidate["reach_fraction_at_hit"])
            < read(&before["reach_fraction_at_hit"]).min(0.93) - 0.045
    {
        return false;
    }
    if before["strike"]["contact"]["fast"] == true && candidate["strike"]["contact"]["fast"] != true
    {
        return false;
    }
    let a = &before["surface_contact"];
    let b = &candidate["surface_contact"];
    if !a.is_object() {
        return true;
    }
    if a["any"] != true
        || b["any"] != true
        || b["touching_at_start"] == true
        || b["first_at_speed"] != true
        || (a["first_part"] == "tip" && b["first_part"] != "tip")
        || matches!(b["first_side"].as_str(), Some("flat" | "back_spine"))
        || read(&b["first_offset_ms"]).abs() > read(&a["first_offset_ms"]).abs().max(15.)
        || read(&b["position_along_shaft"]) < read(&a["position_along_shaft"]).min(0.94) - 0.05
        || read(&b["face"]["edge_fraction"]) < read(&a["face"]["edge_fraction"]).min(0.91) - 0.055
    {
        return false;
    }
    let speed = read(&b["first_speed_m_s"]);
    let inward = read(&b["closing_speed_m_s"]);
    let normal = read(&a["closing_speed_m_s"]) / read(&a["first_speed_m_s"]).max(1e-6);
    speed >= read(&a["first_speed_m_s"]) * 0.94
        && inward >= read(&a["closing_speed_m_s"]) * 0.94
        && inward >= speed * (normal - 0.10).max(normal.min(0.55))
}

// Compare the displacement of the same material point in each take.
// Allow a rebound in a heavy strike. Keep a take with a faster or more
// direct hit unless reach or timing actually improves on the new one.
fn keeps_direction(before: &Value, after: &Value, leg: f32) -> bool {
    let a = &before["surface_contact"];
    let b = &after["surface_contact"];
    let lag = read(&a["first_offset_ms"]).abs();
    let corrected = read(&b["first_offset_ms"]).abs();
    if corrected > lag.max(3.) + 0.25
        || corrected > 10.
        || read(&after["peak_speed"]) < 0.95 * read(&before["peak_speed"])
        || read(&after["speed_at_hit"]) < 0.93 * read(&before["speed_at_hit"])
        || read(&after["delivery"]["hand_peak_leg_lengths_s"])
            < 0.935 * read(&before["delivery"]["hand_peak_leg_lengths_s"])
        || read(&b["closing_speed_m_s"]) < 0.96 * read(&a["closing_speed_m_s"])
    {
        return false;
    }
    let sample = |touch: &Value, ms: i32| {
        let s = touch["after_hit"]
            .as_array()?
            .iter()
            .find(|v| v["offset_ms"] == ms)?;
        Some((
            s["right_m"].as_f64()?.abs() as f32,
            s["up_m"].as_f64()? as f32,
            s["forward_m"].as_f64()? as f32,
        ))
    };
    let mut support = 0.;
    for ms in [100, 150, 250, 350] {
        let (Some((x, y, z)), Some((side, up, forward))) = (sample(a, ms), sample(b, ms)) else {
            return false;
        };
        if side > x.max(0.14 * leg) + 0.03 * leg
            || forward < z - 0.05 * leg
            || (ms <= 150 && y < -0.15 * leg && up > 0.72 * y)
        {
            return false;
        }
        if ms == 150 || ms == 350 {
            support += forward.min(0.05 * leg) - z.min(0.05 * leg);
        }
    }
    let still = |v: &Value| read(&v["follow_through"]["below_five_percent_s"]);
    support > 0.045 * leg
        || lag - corrected > 1.5
        || (support >= 0. && still(before) - still(after) > 0.05)
}

fn support(plan: &Value, front: bool, factor: f32) -> Option<Value> {
    let mut p = plan.clone();
    let h = read(&p["rhythm"]["hit_time"]);
    // The left shoe must be in support before the turn, and its next
    // step must actually release the pivot. Avoid crossing another pivot.
    let steps = p["steps"].as_array()?;
    if p.get("pivots").is_some()
        || !steps
            .iter()
            .any(|s| s["foot"] == "left" && read(&s["lift"]) >= h + 0.14)
        || steps
            .iter()
            .any(|s| read(&s["lift"]) < h + 0.14 && read(&s["plant"]) > h - 0.075)
    {
        return None;
    }
    let back_down = steps
        .iter()
        .filter(|s| s["foot"] == "left")
        .map(|s| read(&s["plant"]))
        .fold(0., f32::max);
    for row in p["hips"].as_array_mut()? {
        if !row[1].is_number() {
            continue;
        }
        let past = ((read(&row[0]) - h + 0.16) / 0.17).clamp(0., 1.);
        let yaw = read(&row[1]);
        if yaw < -28. && past > 0. {
            row[1] = json!(q(yaw + past * factor * (-28. - yaw)));
        }
    }
    let mut pivots =
        vec![json!({"foot":"left","turn":-18.,"heel_deg":6.,"from":q(h-0.075),"until":q(h+0.14)})];
    if front {
        let room = read(&p["duration"]) - back_down;
        if room < 0.365 {
            return None;
        }
        let start = back_down + 0.024;
        let stop = start + (room - 0.045).min(0.408);
        let heel = if stop - start < 0.39 { 1.5 } else { 2.5 };
        // Turn in the air, while the leading shoe carries no load.
        // Undo the small turnout only after the trailing shoe is down.
        let finish = p["end"]["move"].clone();
        if read(&p["end"]["turn"]).abs() > 0.001 || finish.as_array()?.len() != 2 {
            return None;
        }
        let first = p["steps"]
            .as_array_mut()?
            .iter_mut()
            .find(|s| s["foot"] == "right" && s["to"] == "end")?;
        if read(&first["plant"]) > h {
            return None;
        }
        first["to"] = finish;
        first["turn"] = json!(-10.);
        pivots.push(
            json!({"foot":"right","turn":0.,"heel_deg":heel,"from":q(start),"until":q(stop)}),
        );
    }
    p["pivots"] = json!(pivots);
    Some(p)
}

// The left foot may be a planted approach step. Unwind it only while
// both feet are down, after the right foot has taken the weight.
fn late_turn(plan: &Value) -> Option<Value> {
    if !plan["target"].is_null() || plan.get("pivots").is_some() {
        return None;
    }
    let h = read(&plan["rhythm"]["hit_time"]);
    let (front, back) = match plan["steps"].as_array()?.as_slice() {
        [front, back] => (front, back),
        [approach, front, back]
            if approach["foot"] == "left"
                && approach["plant"].as_f64()? <= front["lift"].as_f64()? =>
        {
            (front, back)
        }
        _ => return None,
    };
    let stop = (h + 0.18).min(read(&back["lift"]) - 0.01);
    if front["foot"] != "right"
        || back["foot"] != "left"
        || !front["plant"].is_number()
        || read(&front["plant"]) > h
        || stop < h + 0.15
    {
        return None;
    }
    let mut p = plan.clone();
    p["pivots"] =
        json!([{"foot":"left","turn":-6.,"heel_deg":3.,"from":q(h+0.04),"until":q(stop)}]);
    Some(p)
}

// After an unusually early sweep the back shoe can stay planted
// while the pelvis is already trying to turn home. Let it pivot on
// the ball of the foot, and start its gathering step sooner. This
// change only runs on an automatically generated two-step plan.
fn gather(plan: &Value, turn: f32, advance: f32) -> Option<Value> {
    if plan.get("pivots").is_some()
        || plan["rhythm"]["kind"] != "sweep"
        || plan["rhythm"].get("grip_blend_s").is_none()
    {
        return None;
    }
    let h = plan["rhythm"]["hit_time"].as_f64()? as f32;
    if h >= 0.75 {
        return None;
    }
    let mut next = plan.clone();
    let [first, back] = next["steps"].as_array_mut()?.as_mut_slice() else {
        return None;
    };
    if first["foot"] != "right" || back["foot"] != "left" || first["plant"].as_f64()? as f32 > h {
        return None;
    }
    let lift = back["lift"].as_f64()? as f32 - advance;
    let plant = back["plant"].as_f64()? as f32 - 0.7 * advance;
    let until = (h + 0.25).min(lift - 0.015);
    if until < h + 0.19 || lift >= plant || plant > read(&plan["duration"]) {
        return None;
    }
    back["lift"] = json!(q(lift));
    back["plant"] = json!(q(plant));
    next["pivots"] =
        json!([{"foot":"left","turn":q(turn),"heel_deg":3.,"from":q(h+0.06),"until":q(until)}]);
    Some(next)
}

// When correcting a support joint, compare the actual incoming
// surface speed and the instant of contact, not just the marker.
fn same_strike(a: &Value, b: &Value) -> bool {
    if a["strike"].is_null() {
        return true;
    }
    let (l, r) = (&a["surface_contact"], &b["surface_contact"]);
    l["first_at_speed"] == true
        && r["first_at_speed"] == true
        && l["first_part"] == r["first_part"]
        && l["first_side"] == r["first_side"]
        && (read(&l["first_offset_ms"]) - read(&r["first_offset_ms"])).abs() <= 0.25
        && read(&r["first_speed_m_s"]) >= read(&l["first_speed_m_s"]) * 0.99
        && read(&r["closing_speed_m_s"]) >= read(&l["closing_speed_m_s"]) * 0.99
}

// Auto can initially favour a stride whose wrist or support is still
// compromised after finishing. Only try another fully baked stride when
// the chosen free attack still has a problem. Never alter a forced style,
// a target contact or a user's explicit acceleration / strength.
pub(super) fn retry(info: &Value) -> bool {
    info["strike"].is_null()
        && info["surface_contact"].is_null()
        && (defects(info) || count(info, "rig") > 0 || read(&info["speed_fraction_at_hit"]) < 0.5)
}
pub(super) fn alternative(before: &Value, next: &Value) -> bool {
    retry(before)
        && !retry(next)
        && preserves(before, next, 0.83)
        && read(&next["speed_at_hit"]) >= read(&before["speed_at_hit"]) * 0.94
        && read(&next["peak_speed"]) >= read(&before["peak_speed"]) * 0.9
        && read(&next["delivery"]["hand_peak_leg_lengths_s"])
            >= read(&before["delivery"]["hand_peak_leg_lengths_s"]) * 0.9
        && read(&next["shaft_alignment_at_peak"])
            >= (read(&before["shaft_alignment_at_peak"]) - 0.035).min(0.93)
}

// Ratio of hand speed to leg length, measured at the same sampling rate
// across rigs. A long lever and a fast lead hand need less reshaping.
fn room(kind: &str, info: &Value) -> f32 {
    let d = &info["delivery"];
    let peak = read(&d["hand_peak_leg_lengths_s"]);
    if !d.is_object() || d["clipped"] == true || peak < 0.2 {
        return 0.;
    }
    let acc = read(&d["accelerate_30f"]);
    let decay = read(&d["decay_30f"]);
    let cap: f32 = match kind {
        "thrust" => 0.58,
        "sweep" => 0.68,
        _ => 0.39,
    };
    let broad = ((acc - 4.).max(0.) + (decay - 3.).max(0.)) * 0.09;
    let wanted = ((18.8 / peak - 1.) * 1.55).max(broad);
    let joint = (20.5 / read(&info["fastest_joint"]["step_deg"]).max(1.) - 1.).max(0.);
    wanted.min(cap).min(joint)
}

// Spread rotation over the approach and the exit, let the elbow deliver
// through the marker. Only applies to the generated overhead arc.
fn carry(plan: &Value, leg: f32, turn: f32, blend: f32) -> Option<Value> {
    let mut p = plan.clone();
    let h = read(&p["rhythm"]["hit_time"]);
    let closest = |rows: &[Value]| {
        rows.iter()
            .enumerate()
            .filter(|(_, k)| k[1].is_number())
            .min_by(|(_, a), (_, b)| (read(&a[0]) - h).abs().total_cmp(&(read(&b[0]) - h).abs()))
            .map(|(i, _)| i)
    };
    let shaft = p["weapon"].as_array_mut()?;
    let w = closest(shaft)?;
    if w < 2 || w + 2 >= shaft.len() || (read(&shaft[w][0]) - h).abs() > 0.045 {
        return None;
    }
    let a = read(&shaft[w - 1][2]) - read(&shaft[w][2]);
    let b = read(&shaft[w][2]) - read(&shaft[w + 1][2]);
    if a < 24. || b < 12. {
        return None;
    }
    let enter = (0.41 * a).min(24.) * blend;
    let exit = (0.53 * b).min(18.) * blend;
    for (key, angle) in shaft[w - 2..=w + 1]
        .iter_mut()
        .zip([-0.56 * enter, -enter, -blend, exit])
    {
        key[2] = json!(q(read(&key[2]) + angle));
    }
    let reach = p["hand"].as_array_mut()?;
    let j = closest(reach)?;
    if j < 2 || j + 2 >= reach.len() || (read(&reach[j][0]) - h).abs() > 0.045 {
        return None;
    }
    for (key, degrees) in reach[j - 2..=j + 2]
        .iter_mut()
        .zip([0.28, 1., 12., -3.5, -1.75])
    {
        let (s, c) = (degrees * blend).to_radians().sin_cos();
        let y = key[2].as_f64()? as f32;
        let z = key[3].as_f64()? as f32;
        key[2] = json!(q(y * c + z * s));
        key[3] = json!(q(z * c - y * s));
    }
    let span = read(&reach[j + 2][0]) - read(&reach[j + 1][0]);
    reach[j + 1][0] = json!(q(read(&reach[j + 1][0]) + blend * (0.055 * span).min(0.009)));
    // Shift the striking plane as one unit, including the weapon. This
    // keeps the edge in line with the hand rather than rolling the grip.
    for field in ["hand", "weapon", "pelvis"] {
        for key in p[field].as_array_mut()? {
            if !key[1].is_number() {
                continue;
            }
            let delta = (read(&key[0]) - h).abs() * 60.;
            let angle = smoothstep((20. - delta) / 12.) * turn;
            if field == "pelvis" {
                key[3] = json!(q(
                    read(&key[3]) - 0.037 * leg * blend * smoothstep((31. - delta) / 22.)
                ));
            } else if field == "weapon" {
                key[1] = json!(q(read(&key[1]) + angle));
            } else {
                let (s, c) = angle.to_radians().sin_cos();
                let (x, z) = (read(&key[1]), read(&key[3]));
                key[1] = json!(q(x * c + z * s));
                key[3] = json!(q(z * c - x * s));
            }
        }
    }
    p["rhythm"]["acceleration"] = json!(q(0.08 * blend));
    Some(p)
}

pub(super) fn finish(
    kind: &str,
    leg: f32,
    arm: f32,
    plan: &mut Value,
    info: &mut Value,
    preview: impl Fn(&Value) -> Result<(ComposeReport, Value), String>,
) {
    let clean = !defects(info);
    // A delayed approach can also resolve an early shoulder or ankle
    // limit in a fresh draft. Only accept a completely clean replacement.
    let dip = kind == "impact" && count(info, "body") > 0;
    let clear_butt = super::clearance::needed(plan, info);
    // A warning while drawing the weapon back can sometimes be removed by
    // changing the return path. Keep the normal full preview acceptance test.
    let return_path = kind == "thrust"
        && !info["strike"].is_object()
        && read(&info["speed_fraction_at_hit"]) < 0.8
        && count(info, "speed") == 0
        && count(info, "body") == 0
        && count(info, "stretch") == 0;
    if !clean
        && !clear_butt
        && !return_path
        && ((!dip && count(info, "range") == 0) || info["strike"].is_object() || kind == "sweep")
    {
        return;
    }
    let full = clean && read(&plan["duration"]) >= 1.5;
    let original = info["delivery"].clone();
    let start_counts = info["limits"].clone();
    let mut changes = vec![];
    let mut attempts = 0;
    let mut compare = |p: Value, prior: &Value, fraction: f32| -> Option<(Value, Value)> {
        attempts += 1;
        let (report, review) = preview(&p).ok()?;
        let mut next = prior.clone();
        measurements(&mut next, &report, &review);
        preserves(prior, &next, fraction).then_some((p, next))
    };
    let mut consider = |p: Value, prior: &Value| compare(p, prior, 0.83);
    // Look for a change confined to the shoe in an existing problem
    // interval. Do not recast a clean approach, swap feet or move a plant.
    let mut foot = None;
    if info["strike"].is_null() && plan["target"].is_null() {
        let initial = count(info, "range") + count(info, "rig");
        let attempts: &[f32] = match kind {
            "thrust" if count(info, "rig") > 0 => &[-0.10, -0.18],
            "impact" if count(info, "range") > 0 => &[0.10, 0.18],
            "sweep" if count(info, "rig") > 0 => &[0.],
            _ => &[],
        };
        for &amount in attempts {
            let trial = if amount == 0. {
                late_turn(plan)
            } else {
                super::phase::foot_arc(plan, amount)
            };
            let Some((new, check)) = trial.and_then(|candidate| consider(candidate, info)) else {
                continue;
            };
            if count(&check, "range") + count(&check, "rig") >= initial
                || read(&check["peak_speed"]) < read(&info["peak_speed"]) * 0.97
                || read(&check["speed_at_hit"]) < read(&info["speed_at_hit"]) * 0.97
                || read(&check["delivery"]["hand_peak_leg_lengths_s"])
                    < read(&info["delivery"]["hand_peak_leg_lengths_s"]) * 0.97
            {
                continue;
            }
            if amount == 0. {
                changes.push("late_pivot");
            } else {
                foot = Some(json!({"via_stride_fraction":q(amount)}));
                changes.push("foot_arc");
            }
            *plan = new;
            *info = check;
            break;
        }
    }
    let mut clearance = None;
    if clear_butt {
        for pass in 0..3 {
            let wide = pass == 1;
            let trial = if pass == 2 {
                super::clearance::turn_past_body(plan)
            } else {
                super::clearance::route(plan, arm, wide)
            };
            let Some((new, check)) = trial.and_then(|p| consider(p, info)) else {
                continue;
            };
            if check["weapon_clashes"]
                .as_array()
                .is_none_or(|a| !a.is_empty())
                || read(&check["peak_speed"]) < 0.9 * read(&info["peak_speed"])
            {
                continue;
            }
            let mut edit = json!({"before":info["weapon_clashes"],"wide":wide});
            if pass == 2 {
                edit["return_yaw_deg"] = json!(8.);
            }
            clearance = Some(edit);
            *plan = new;
            *info = check;
            changes.push("butt_clearance");
            break;
        }
    }
    if full && kind == "sweep" && count(info, "rig") > 0 {
        let mut best = None;
        let mut remaining = count(info, "rig");
        for (front, release) in [(false, 0.10), (true, 0.10), (true, 0.2)] {
            let Some(next) = support(plan, front, release) else {
                continue;
            };
            if let Some((new, check)) = consider(next, info) {
                let errors = count(&check, "rig");
                if errors < remaining {
                    remaining = errors;
                    best = Some((new, check));
                    if remaining == 0 {
                        break;
                    }
                }
            }
        }
        if let Some((new, check)) = best {
            *plan = new;
            *info = check;
            changes.push("pivot");
        }
    }
    if full && kind == "impact" && count(info, "strength") > 0 {
        let axis = read(&info["surface_contact"]["first_to_axis_m"][0]);
        let aim = if axis.abs() > 0.002 {
            axis.signum() * 4.
        } else {
            0.
        };
        for (turn, blend) in [(aim, 1.), (aim * 0.5, 1.), (0., 0.9)] {
            let Some(mut next) = carry(plan, leg, turn, blend) else {
                continue;
            };
            let hit = read(&next["rhythm"]["hit_time"]);
            let lag = read(&info["surface_contact"]["first_offset_ms"]);
            if lag > 0. {
                let early = (lag * 0.04).min(0.27);
                for (tag, scale) in [
                    ("hips", 0.48),
                    ("chest", 0.84),
                    ("offhand", 0.84),
                    ("hand", 1.),
                    ("weapon", 1.),
                ] {
                    for row in next[tag].as_array_mut().into_iter().flatten() {
                        if row[1].is_number() {
                            let t = read(&row[0]);
                            let w = smoothstep((22. - (t - hit).abs() * 60.) / 14.);
                            row[0] = json!(q(t - scale * early * w / 60.));
                        }
                    }
                }
            }
            if let Some((new, check)) = consider(next, info) {
                if count(&check, "strength") < count(info, "strength")
                    && read(&check["delivery"]["hand_peak_leg_lengths_s"])
                        >= 0.93 * read(&info["delivery"]["hand_peak_leg_lengths_s"])
                {
                    *plan = new;
                    *info = check;
                    changes.push("carry");
                    break;
                }
            }
        }
    }
    if full && count(info, "strength") == 0 && !changes.contains(&"carry") {
        let rate = room(kind, info);
        for factor in [1., 0.64, 0.37] {
            let acceleration = rate * factor;
            if acceleration < 0.10 {
                break;
            }
            let mut next = plan.clone();
            next["rhythm"]["acceleration"] = json!(q(acceleration));
            let Some((new, check)) = consider(next, info) else {
                continue;
            };
            let a = &info["delivery"];
            let b = &check["delivery"];
            if b["clipped"] == true
                || read(&b["hand_peak_leg_lengths_s"]) < read(&a["hand_peak_leg_lengths_s"]) * 1.04
                || read(&b["hand_peak_offset_30f"]).abs()
                    > read(&a["hand_peak_offset_30f"]).abs().max(1.)
                || read(&b["accelerate_30f"]) < 2.
                || read(&b["decay_30f"]) < 1.
                || read(&b["hip_to_hand_30f"]) < 0. && read(&a["hip_to_hand_30f"]) >= 0.
            {
                continue;
            }
            *plan = new;
            *info = check;
            changes.push("acceleration");
            break;
        }
    }
    // A quick first step can force the front foot to twist in the
    // air. Hold back only the airborne part. Keep its two contacts and
    // require the same moving part of the weapon at the actual target.
    if full
        && kind == "thrust"
        && count(info, "rig") > 0
        && info["surface_contact"]["first_at_speed"] == true
        && plan["rhythm"].get("grip_blend_s").is_some()
    {
        for amount in [-0.1, -0.18, -0.24] {
            let Some((new, check)) =
                super::phase::foot_arc(plan, amount).and_then(|p| consider(p, info))
            else {
                continue;
            };
            if count(&check, "rig") >= count(info, "rig") || !same_strike(info, &check) {
                continue;
            }
            *plan = new;
            *info = check;
            foot = Some(json!({"via_stride_fraction":q(amount)}));
            changes.push("foot_arc");
            break;
        }
    }
    if full && kind == "sweep" && count(info, "rig") > 0 {
        for (turn, advance) in [(-16., 0.12), (-24., 0.046)] {
            let Some((new, check)) = gather(plan, turn, advance).and_then(|p| consider(p, info))
            else {
                continue;
            };
            if count(&check, "rig") >= count(info, "rig")
                || !same_strike(info, &check)
                || read(&check["speed_at_hit"]) < read(&info["speed_at_hit"]) * 0.97
                || read(&check["peak_speed"]) < read(&info["peak_speed"]) * 0.97
                || read(&check["delivery"]["hand_peak_leg_lengths_s"])
                    < read(&info["delivery"]["hand_peak_leg_lengths_s"]) * 0.97
            {
                continue;
            }
            *plan = new;
            *info = check;
            changes.push("gather");
            foot = Some(json!({"advance_lift_s":q(advance),"turn_deg":turn}));
            break;
        }
    }
    // The edge that first met the target should continue to carry the
    // force. Screen-space visibility alone is not a reason to turn it.
    if kind == "impact" && count(info, "strength") == 0 && read(&plan["duration"]) >= 1.8 {
        use super::release::{release, Catch};
        let touch = &info["surface_contact"];
        if touch["first_at_speed"] == true && touch["after_hit"].is_array() {
            let lag = read(&touch["first_offset_ms"]);
            let passes = if changes.contains(&"carry") {
                [Catch::Brace, Catch::Lead, Catch::Short, Catch::Hold]
            } else if lag > 3. {
                [Catch::Lead, Catch::Extend, Catch::Short, Catch::Hold]
            } else {
                [Catch::Extend, Catch::Short, Catch::Lead, Catch::Hold]
            };
            for pass in passes {
                let Some(next) = release(plan, pass, lag) else {
                    continue;
                };
                let Some((new, check)) = consider(next, info) else {
                    continue;
                };
                if !keeps_direction(info, &check, leg) {
                    continue;
                }
                *plan = new;
                *info = check;
                changes.push("follow_through");
                break;
            }
        }
    }
    let free = count(info, "range") > 0;
    if kind == "impact" && (free || dip) && !info["strike"].is_object() {
        if let Some((new, check)) =
            super::phase::balance(plan, arm, free, dip).and_then(|p| consider(p, info))
        {
            *plan = new;
            *info = check;
            if free {
                changes.push("free_shoulder");
            }
            if dip {
                changes.push("support_drop");
            }
        }
    }
    let mut phase = None;
    if let Some((new, check, adjustment)) = super::phase::align(plan, info, arm, consider) {
        *plan = new;
        *info = check;
        changes.push("strike_phase");
        phase = Some(adjustment);
    }
    // On a free swing, the fastest frame alone can leave the head high
    // overhead. Reserve speed through the useful portion of the stroke.
    let mut arrival = None;
    if !defects(info) {
        if let Some((new, check, note)) =
            super::phase::arrive(plan, info, leg, arm, |p, before| compare(p, before, 0.715))
        {
            *plan = new;
            *info = check;
            changes.push("arrival");
            arrival = Some(note);
        }
    }
    let mut load = None;
    if !defects(info) {
        if let Some((new, check, note)) =
            super::load::adjust(plan, info, leg, arm, |p, before| compare(p, before, 0.715))
        {
            *plan = new;
            *info = check;
            changes.push("arm_load");
            load = Some(note);
        }
    }
    let mut extended = None;
    if kind == "thrust" && !defects(info) {
        if let Some((new, check, note)) =
            super::lunge::extend(plan, info, arm, |v, prior| compare(v, prior, 0.715))
        {
            *plan = new;
            *info = check;
            changes.push("lunge");
            extended = Some(note);
        }
    }
    let mut suspended = None;
    if kind == "impact" && !defects(info) {
        if let Some((new, check, note)) =
            super::load::suspend(plan, info, leg, |p, before| compare(p, before, 0.83))
        {
            *plan = new;
            *info = check;
            changes.push("head_delay");
            suspended = Some(note);
        }
    }
    if attempts > 0 {
        info["adjustments"] = json!({"tried":attempts,"applied":changes,"before":original,"previous_limits":start_counts});
        if let Some(note) = extended {
            info["adjustments"]["lunge"] = note;
        }
        if let Some(note) = suspended {
            info["adjustments"]["head_delay"] = note;
        }
        if let Some(value) = foot {
            info["adjustments"]["foot_arc"] = value;
        }
        if let Some(value) = load {
            info["adjustments"]["arm_load"] = value;
        }
        if let Some(value) = arrival {
            info["adjustments"]["arrival"] = value;
        }
        if let Some(value) = clearance {
            info["adjustments"]["butt_clearance"] = value;
        }
        if let Some(value) = phase {
            info["adjustments"]["strike_phase"] = value;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_gather_while_supported_and_preserve_an_authored_pivot() {
        let mut p = json!({"duration":2.2,"rhythm":{"hit_time":0.5,"kind":"sweep","grip_blend_s":[0.07,0.154]},"steps":[{"foot":"right","plant":0.42},{"foot":"left","lift":0.87,"plant":1.48}]});
        let next = gather(&p, -16., 0.12).unwrap();
        assert_eq!(next["steps"][1]["lift"], 0.75);
        assert_eq!(next["steps"][1]["plant"], 1.396);
        assert_eq!(next["steps"][0], p["steps"][0]);
        assert!(read(&next["pivots"][0]["until"]) < 0.75);
        assert!(gather(&next, -16., 0.12).is_none());
        p["steps"][1]["lift"] = json!(0.71);
        assert!(gather(&p, -16., 0.12).is_none());
    }
    #[test]
    fn a_support_correction_preserves_the_first_contact() {
        let a = json!({"strike":{},"surface_contact":{"first_at_speed":true,"first_side":"outer","first_part":"tip","closing_speed_m_s":8.,"first_speed_m_s":11.,"first_offset_ms":3.}});
        let mut b = a.clone();
        assert!(same_strike(&a, &b));
        b["surface_contact"]["first_offset_ms"] = json!(3.4);
        assert!(!same_strike(&a, &b));
        b = a.clone();
        b["surface_contact"]["first_side"] = json!("flat");
        assert!(!same_strike(&a, &b));
        b = a.clone();
        b["surface_contact"]["closing_speed_m_s"] = json!(7.8);
        assert!(!same_strike(&a, &b));
    }

    #[test]
    fn try_another_stride_only_when_a_free_strike_actually_improves() {
        let mut a = json!({"speed_at_hit":2.,"speed_fraction_at_hit":0.2,"peak_speed":10.,"shaft_alignment_at_peak":0.95});
        let mut b = json!({"speed_at_hit":8.,"speed_fraction_at_hit":0.8,"peak_speed":10.,"shaft_alignment_at_peak":0.96});
        assert!(alternative(&a, &b));
        assert!(!alternative(&b, &a));
        b["warnings"] = json!(["wrist"]);
        assert!(!alternative(&a, &b));
        b["warnings"] = json!([]);
        a["strike"] = json!({"contact":{"fast":true}});
        assert!(!alternative(&a, &b));
    }
    #[test]
    fn a_sub_precision_ratio_change_only_allows_a_cleaner_free_turn() {
        let mut a = json!({"limits":{"rig":1},"prep_to_peak":0.19062522});
        let mut b = json!({"limits":{},"prep_to_peak":0.19063815});
        assert!(!preparation_too_fast(&a, &b));
        b["limits"]["rig"] = json!(1);
        assert!(preparation_too_fast(&a, &b));
        b["limits"] = json!({});
        a["strike"] = json!({"contact":{"fast":true}});
        assert!(preparation_too_fast(&a, &b));
        a["strike"] = Value::Null;
        b["prep_to_peak"] = json!(0.19071);
        assert!(preparation_too_fast(&a, &b));
    }
    #[test]
    fn short_turn_needs_both_shoes_down_and_no_existing_pivot() {
        let mut p = json!({"rhythm":{"hit_time":0.6},"steps":[{"foot":"right","plant":0.59},{"foot":"left","lift":0.79}]});
        let out = late_turn(&p).unwrap();
        let pivot = &out["pivots"][0];
        assert!(read(&pivot["from"]) > 0.6 && read(&pivot["until"]) < 0.79);
        assert_eq!(p["steps"], out["steps"]);
        assert!(late_turn(&out).is_none());
        p["steps"][1]["lift"] = json!(0.72);
        assert!(late_turn(&p).is_none());
        p["steps"][1]["lift"] = json!(0.9);
        p["target"] = json!({"distance":2.});
        assert!(late_turn(&p).is_none());
    }

    #[test]
    fn approach_foot_unwinds_before_the_following_step_leaves_the_floor() {
        let mut p = json!({"rhythm":{"hit_time":1.38},"steps":[{"foot":"left","plant":0.86},{"foot":"right","lift":0.93,"plant":1.31},{"foot":"left","lift":1.55}]});
        let out = late_turn(&p).unwrap();
        assert_eq!(out["steps"], p["steps"]);
        let pivot = &out["pivots"][0];
        assert_eq!(pivot["foot"], "left");
        assert!(read(&pivot["from"]) > 1.38 && read(&pivot["until"]) <= 1.54);
        p["steps"][0]["plant"] = json!(1.);
        assert!(late_turn(&p).is_none());
        p["steps"][0]["plant"] = json!(0.86);
        p["steps"][0]["foot"] = json!("right");
        assert!(late_turn(&p).is_none());
    }
    fn measured(lag: f32, back: f32, leg: f32) -> Value {
        let trail: Vec<_> = [50, 100, 150, 250, 350].into_iter().map(|ms| {
            json!({"offset_ms":ms, "right_m":-0.02*leg, "up_m":-0.38*leg, "forward_m":-back*leg})
        }).collect();
        json!({
            "surface_contact":{
               "first_offset_ms": lag, "closing_speed_m_s": 15., "after_hit": trail
            },
            "peak_speed": 22., "speed_at_hit": 18., "delivery":{"hand_peak_leg_lengths_s":14.},
            "follow_through":{"below_five_percent_s":0.2}
        })
    }

    #[test]
    fn retain_reach_or_improve_timing_without_turning_away() {
        for leg in [0.5, 1., 2.5] {
            let a = measured(6., 0.32, leg);
            let b = measured(0.5, 0.3, leg);
            assert!(keeps_direction(&a, &b, leg));
            assert!(keeps_direction(&a, &measured(6., 0.2, leg), leg));
            assert!(!keeps_direction(&a, &a, leg));
            assert!(!keeps_direction(&a, &measured(0.3, 0.4, leg), leg));
            assert!(!keeps_direction(&a, &measured(-8., 0.2, leg), leg));
            for (field, number) in [
                ("right_m", 0.21),
                ("right_m", -0.21),
                ("forward_m", -0.42),
                ("up_m", -0.05),
            ] {
                let mut c = b.clone();
                c["surface_contact"]["after_hit"][1][field] = json!(number * leg);
                assert!(!keeps_direction(&a, &c, leg), "{field} = {number}");
            }
        }
    }

    #[test]
    fn keep_a_powerful_cut_if_recovery_cannot_be_compared() {
        let a = measured(4., 0.3, 1.);
        let mut b = measured(0., 0.25, 1.);
        assert!(keeps_direction(&a, &b, 1.));
        b["surface_contact"]["closing_speed_m_s"] = json!(13.);
        assert!(!keeps_direction(&a, &b, 1.));
        b["surface_contact"]["closing_speed_m_s"] = json!(15.);
        b["surface_contact"]["after_hit"]
            .as_array_mut()
            .unwrap()
            .pop();
        assert!(!keeps_direction(&a, &b, 1.));
        assert!(!keeps_direction(&b, &a, 1.));
    }
}
