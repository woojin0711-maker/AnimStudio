//! Build short alternatives from one set of proportions and evaluate their
//! baked poses in isolation. Never install a candidate on the user's timeline.
use super::{measure, number, pattern, patterns, pos, Stroke};
use crate::compose::{compose_with_soles, ComposeReport, Soles, Solids, Weapon};
use crate::layer::LayerStack;
use crate::motion_ops::bone_for_role;
use crate::session::AnimSession;
use glam::Mat4;
use serde_json::{json, Value};

#[derive(Clone)]
struct Draft<'a> {
    kind: &'a str,
    stroke: &'a Stroke,
    name: String,
    duration: f32,
    hit: f32,
    strength: f32,
    arm: f32,
    off: f32,
    leg: f32,
    grip: f32,
    lever: f32,
    stance: Stance,
    transfer_scale: f32,
}

#[derive(Clone, Copy, Default)]
struct Stance {
    chest_yaw: f32,
    hip_yaw: f32,
    incline: f32,
    extension: f32,
}

impl Stance {
    // Do not add a second crouch to a guard already leaning onto bent legs.
    fn reserve(self) -> [f32; 2] {
        let lean = (13. - self.incline).clamp(0., 13.);
        let dip = ((self.extension - 0.895) / 0.09)
            .min((16. - self.incline) / 12.)
            .clamp(0., 1.);
        [lean, dip]
    }
}

// The MCP transport rounds plan numbers to four decimals. Preview exactly
// what a client will send back, including the lengths of short forearms.
pub(super) fn q(v: f32) -> f64 {
    (v as f64 * 1e4).round() / 1e4
}

// The two support steps need space on either side of the marker. Work in
// 60 Hz frames throughout so the request, hand curves, foot plants, target
// contact and the review all refer to the same frame.
fn marker(params: &Value, duration: f32) -> Result<f32, String> {
    let time = number(params, "hit_time", 0.51 * duration)?;
    let frame = (time * 60.).round();
    if !time.is_finite() || frame < 27. || (duration * 60.).round() - frame < 27. {
        return Err(
            "hit_time은 초 단위입니다. 60fps에서 타격 앞뒤에 각각 27프레임 이상 남기세요.".into(),
        );
    }
    Ok(frame / 60.)
}

fn permits_approach(duration: f32, hit: f32) -> bool {
    duration >= super::advance::MIN_SECONDS && hit >= 0.9 && duration - hit >= 0.75 - 1e-5
}

// A long recovery doesn't buy the arm extra time to wind up. Keep the
// usual loading amplitude for a centred hit and reduce it when either
// side has been shortened. Quantizing the default doesn't change its plan.
fn stroke_span(duration: f32, hit: f32) -> f32 {
    if (0.51 * duration * 60.).round() == (hit * 60.).round() {
        return duration;
    }
    duration
        .min(hit / 0.51)
        .min((duration - hit) / 0.49)
        .max(1.)
}

impl Draft<'_> {
    // A late marker leaves little time to gather the rear leg and both
    // arms. Borrow time only from the follow-through before the gather,
    // without changing the incoming strike or a centred draft.
    fn short_return(&self) -> f32 {
        if (0.51 * self.duration * 60.).round() == (self.hit * 60.).round() {
            return 0.;
        }
        let after = (self.duration - self.hit) * 60.;
        crate::compose::smoothstep((44. - after) / 17.)
            * crate::compose::smoothstep((self.duration - 1.) / 0.4)
    }

    fn prepare_guard(&self, plan: &mut Value) {
        use crate::compose::smoothstep;
        let at = self.hit;
        let tail = self.duration - at;
        let standard = (self.duration * 0.07).min(0.175);
        let blend = |side: f32| standard.min(0.14 * side);
        // Four decimals are the actual times that will be composed.
        if (0.51 * self.duration * 60.).round() != (at * 60.).round() && at.min(tail) < 0.75 {
            plan["rhythm"]["grip_blend_s"] = json!([q(blend(at)), q(blend(tail))]);
        }
        // The free fist travels farther than the grip when it returns
        // from behind the shoulder. Bring it back before the last two
        // guard keys. The easing windows vanish at both anchors.
        let short = self.short_return();
        if short <= 0. {
            return;
        }
        let free = if self.kind == "sweep" { 2.4 } else { 1.8 };
        let shoulder = if self.kind == "sweep" { 0. } else { 1.6 };
        for (field, frames) in [
            ("offhand", free),
            ("hand", shoulder),
            ("weapon", shoulder),
            ("chest", shoulder),
        ] {
            if frames <= 0. {
                continue;
            }
            for key in plan[field].as_array_mut().into_iter().flatten() {
                if !key[1].is_number() {
                    continue;
                }
                let Some(t) = key[0].as_f64() else { continue };
                let f = (t as f32 - at) * 60.;
                let w = smoothstep((f - 7.) / 9.) * smoothstep((tail * 60. - f - 2.) / 8.);
                if w > 0. {
                    key[0] = json!(q(t as f32 - frames * short * w / 60.));
                }
            }
        }
    }

    // All source offsets are signed beats at 60 Hz relative to contact.
    // Give extra time to loading and recovery, keeping the strike short.
    fn time(&self, offset: f32) -> f32 {
        let (available, normal) = if offset < 0. {
            (self.hit * 60., 66.)
        } else {
            ((self.duration - self.hit) * 60., 78.)
        };
        let mut contact = 10. * (self.duration / 1.45).min(1.);
        if offset > 0. {
            let reserve = if self.kind == "sweep" { 2.75 } else { 4.5 };
            contact -= reserve * self.short_return();
        }
        let t = offset.abs();
        let local =
            t.min(10.) * contact / 10. + (t - 10.).max(0.) * (available - contact) / (normal - 10.);
        self.hit + offset.signum() * local / 60.
    }

    fn keys<const N: usize>(&self, rows: &[[f32; N]], scale: f32) -> Value {
        let mut out = vec![json!([0, "start"])];
        for row in rows {
            let mut line = vec![q(self.time(row[0]))];
            line.extend(row[1..].iter().map(|v| q(v * scale)));
            out.push(json!(line));
        }
        out.extend([
            json!([q(self.duration - 2. / 60.), "start"]),
            json!([q(self.duration), "start"]),
        ]);
        Value::Array(out)
    }

    /// Angular keys describe a handle pointed forward (35°), on a diagonal
    /// or across the palm (90°). Interpolate time as well as position. Arm
    /// length and step length are applied only after this interpolation.
    fn track<const N: usize>(
        &self,
        forward: &[[f32; N]],
        angled: &[[f32; N]],
        cross: &[[f32; N]],
    ) -> Vec<[f32; N]> {
        let t = ((self.grip - 35.) / 55.).clamp(0., 1.);
        forward
            .iter()
            .enumerate()
            .map(|(i, a)| {
                let b = cross.get(i).unwrap_or(a);
                let m = angled.get(i);
                std::array::from_fn(|k| {
                    let line = a[k] + t * (b[k] - a[k]);
                    match m {
                        None => line,
                        Some(v) => line + 2. * t.min(1. - t) * (v[k] - 0.5 * (a[k] + b[k])),
                    }
                })
            })
            .collect()
    }

    fn transfer(&self, at: f32) -> [f32; 3] {
        let line = &self.stroke.transfer;
        let i = line.partition_point(|v| v[0] < at).clamp(1, line.len() - 1);
        let (a, b) = (line[i - 1], line[i]);
        let t = ((at - a[0]) / (b[0] - a[0])).clamp(0., 1.);
        std::array::from_fn(|j| a[j + 1] + t * (b[j + 1] - a[j + 1]))
    }

    fn plan(&self, variant: &str, lift: f32) -> Value {
        self.build(variant, lift, 0.)
    }

    fn build(&self, variant: &str, lift: f32, opening: f32) -> Value {
        let (reach, step, load, turn): (f32, f32, f32, f32) = match variant {
            "compact" => (0.955, 0.84, 0.87, 0.9),
            "extended" => (1.03, 1.09, 1.07, 1.045),
            _ => (1., 1., 1., 1.),
        };
        let span = stroke_span(self.duration, self.hit);
        let short = ((1.5 - span) / 0.5).clamp(0., 1.);
        let support = &patterns().support;
        let p = self.stroke;
        let mut arm = self.track(&p.arm, &p.angled_arm, &p.cross_arm);
        let mut shaft = self.track(&p.weapon, &p.angled_weapon, &p.cross_weapon);
        let [lean, compression] = self.stance.reserve();
        let room = self.transfer_scale * ((span - 1.15) / 0.82).clamp(0., 1.);
        // A short weapon can follow the absorbed load down. A long one
        // is already close to the ground and needs room to stop.
        let clearance = ((2.5 - self.lever) / 0.8).clamp(0., 1.);
        for row in &mut shaft {
            row[2] -= self.transfer(row[0])[2] * room * clearance;
        }
        // Open the corridor of a long rear handle. With an oblique grip,
        // swing the butt out. With a transverse grip, carry the fist wider.
        if self.kind == "thrust" {
            // A nearly axial grip reaches a straight wrist sooner. Keep
            // the load in front of its limit, even before the lunge.
            let axial = ((35. - self.grip) * 1.1).clamp(0., 24.);
            for row in &mut arm {
                let t = row[0];
                row[1] -= axial * ((-t - 6.) / 2.).clamp(0., 1.);
                // In a short clip move some extension out of the final
                // elbow straightening and into the drive before it.
                let drive = (1. - (t + 6.).abs() / 2.75).clamp(0., 1.);
                let allowance = ((80. - self.grip) / 10.).clamp(0., 1.);
                row[3] *= 1. + short * 0.055 * drive * allowance;
            }
        }
        if self.kind == "thrust" && opening > 0. {
            let split = ((self.grip - 63.) / 22.).clamp(0., 1.);
            let amt = |t| opening * ((self.time(t) - self.hit + 0.18) / 0.16).clamp(0., 1.);
            for row in &mut arm {
                row[1] += amt(row[0]) * split;
            }
            for row in &mut shaft {
                row[1] -= amt(row[0]) * (1. - split);
            }
        }
        for key in &mut arm {
            let [t, yaw, pitch, len] = *key;
            let (sy, cy) = yaw.to_radians().sin_cos();
            let (sp, cp) = pitch.to_radians().sin_cos();
            // Preserve a long line through contact even for a shorter step.
            let outside = ((t.abs() - 3.) / 9.).clamp(0., 1.);
            let reserve = if self.kind == "thrust" {
                0.022 * short
            } else {
                0.
            };
            let r = (len * (1. + outside * (reach - 1.))).min(0.992 - reserve);
            *key = [t, r * cp * sy, r * sp, r * cp * cy];
        }
        if self.kind == "impact" {
            // A longer arm or a longer striking end needs a shallower exit.
            // Apply an optional measured floor correction only near contact.
            let height =
                (6. * (self.lever - 2.4) + 26. * (self.arm / self.leg - 0.71)).clamp(-6., 14.);
            for row in &mut shaft {
                let t = row[0];
                let fall = ((t + 7.) / 7.).clamp(0., 1.);
                let release = ((58. - t) / 35.).clamp(0., 1.);
                row[2] += fall * release * (height + lift);
            }
        }
        let turns = |rows: &[[f32; 4]], angled: &[[f32; 4]], initial: f32, share: f32| {
            let mut v = self.track(rows, angled, &[]);
            for key in &mut v {
                // Resolve the forward line of force into the turning
                // body's own pitch and bank, including on a backhand.
                let heading = key[1] * turn;
                key[1] = heading - initial;
                let (sin, cos) = heading.to_radians().sin_cos();
                let push = lean * room * share * self.transfer(key[0])[0];
                key[2] += cos * push;
                key[3] -= sin * push;
                if self.kind == "impact" && key[2] < 0. {
                    key[2] *= 1. - 0.35 * short;
                }
            }
            self.keys(&v, 1.)
        };
        let pelvis: Vec<_> = p
            .pelvis
            .iter()
            .map(|&[t, x, y, z]| {
                // Let the hips continue to settle after an overhead hit.
                let t = if self.kind == "impact" && (0.0..5.0).contains(&t) {
                    t + (7.25 - t) * room
                } else {
                    t
                };
                let mut dip = y * load - self.transfer(t)[1] * compression * room;
                if self.kind == "thrust" {
                    dip *= 1. - 0.15 * short;
                }
                if self.kind == "impact" && short > 0. {
                    // The compressed upswing already carries the arms and
                    // head up. Start sinking gently before reversing them.
                    let early = (self.time(t) - self.hit + 0.19) / 0.13;
                    dip = dip * (1. - 0.62 * short) - 0.05 * short * (-early * early).exp();
                }
                [t, x, dip, z * step]
            })
            .collect();
        let foot = |side: &str, lift: f32, plant: f32, height: f32| {
            // On a sustained lunge the trailing step should already be in
            // progress when the pelvis rises, not start a second ascent.
            let advance = if self.kind == "thrust" && side == "left" {
                (self.duration - self.hit) * 0.1 * ((self.duration - 2.5) / 0.55).clamp(0., 1.)
            } else {
                0.
            };
            json!({"foot":side,"lift":q(self.time(lift)-advance),"plant":q(self.time(plant)-advance),
                   "height":q(height*self.leg),"to":"end"})
        };
        let mut plan = json!({
            "name":self.name,"duration":q(self.duration),"fps":60,"aim":"shoulder",
            "rhythm":{"kind":self.kind,"hit_time":q(self.hit),"strength":q(self.strength),"coupled_grip":true},
            "hand_arc":true,"track_knees":true,"sole_contact":true,"heft":0,"overlap":0.15,"life":0.115,"root_motion":true,"body_limits":true,
            "end":{"move":[q(0.04*self.leg),q(p.step*self.leg*step)]},
            "steps":[foot("right",-26.,-5.,if self.kind == "impact" {0.09} else {0.09 - 0.0135 * room}),foot("left",19.,46.,0.076)],
            "pelvis":self.keys(&pelvis,self.leg),"weight":self.keys(&support.weight,1.),
            "hips":turns(&p.hips,&p.angled_hips,self.stance.hip_yaw,0.88),
            "chest":turns(&p.chest,&p.angled_chest,self.stance.chest_yaw,1.16),
            "offhand":self.keys(&p.offhand,self.off),"look":self.keys(&support.look,1.),
            "hand":self.keys(&arm,self.arm),"weapon":self.keys(&shaft,1.)
        });
        self.prepare_guard(&mut plan);
        plan
    }
}

// The forearm may be long enough for a deeply folded free arm to pull
// its upper arm behind the shoulder. Let it hang a little lower only on
// the way back. Keep the forward reach, strike, timing and both anchors.
fn lower_counter_arm(plan: &Value) -> Option<Value> {
    let mut out = plan.clone();
    let mut changed = false;
    for row in out["offhand"].as_array_mut()? {
        let Some(z) = row[3].as_f64().filter(|z| *z < 0.) else {
            continue;
        };
        let y = row[2].as_f64()?;
        if y < 0. {
            row[2] = json!(q((y * 1.08) as f32));
            row[3] = json!(q((z * 0.8) as f32));
            changed = true;
        }
    }
    changed.then_some(out)
}

// Some rigs reach the free shoulder limit *before* the counter-arm
// swings behind the body. Drop only the last forward hand key, so the
// shoulder can travel back without first lifting over the limit.
fn ease_counter_entry(plan: &Value, off: f32) -> Option<Value> {
    let hit = plan["rhythm"]["hit_time"].as_f64()?;
    let mut p = plan.clone();
    let key =
        p["offhand"].as_array_mut()?.iter_mut().rev().find(|r| {
            r[1].is_number() && r[0].as_f64().is_some_and(|s| s < hit && hit - s < 0.24)
        })?;
    let y = key[2].as_f64()? as f32;
    if key[3].as_f64()? <= 0. || y >= 0. || off <= 0. {
        return None;
    }
    key[2] = json!(q(y - 0.1 * off));
    Some(p)
}

// Adjust exactly one key in a generated plan. Preserve the time, step
// distance, deepest pose, final stance, and independently authored keys.
fn delay_rise(plan: &Value, fraction: f64) -> Option<Value> {
    let rows = plan["pelvis"].as_array()?;
    let (i, low) = rows
        .iter()
        .enumerate()
        .filter_map(|(i, key)| Some((i, key.get(2)?.as_f64()?)))
        .min_by(|a, b| a.1.total_cmp(&b.1))?;
    let next = rows.get(i + 1)?.get(2)?.as_f64()?;
    if next <= low {
        return None;
    }
    let mut changed = plan.clone();
    changed["pelvis"][i + 1][2] = json!(q((next + fraction * (low - next)) as f32));
    Some(changed)
}

// Compare observable defects first. Strength estimates remain visible but
// must not slow down a deliberate animated strike. A second criterion only
// separates candidates with the same number of problems.
fn preference(review: &Value, report: &ComposeReport) -> (usize, f32) {
    let v = |key: &str| review[key].as_f64().unwrap_or(0.) as f32;
    // A twist already present in the immutable input affects every
    // candidate. Keep it visible without retrying the same guard.
    let errors = review["findings"].as_array().map_or(0, |v| {
        v.iter().filter(|f| f["code"] != "wrist_at_start").count()
    });
    let counts = report
        .body
        .as_ref()
        .map(|b| &b["counts"])
        .unwrap_or(&Value::Null);
    let count = |k: &str| counts[k].as_u64().unwrap_or(0) as usize;
    // Compose already lists four range and two speed/strength examples
    // in warnings. Count all physical range and speed findings exactly
    // once. Strength alone is advisory.
    let sudden_examples = (count("strength") + count("speed")).min(2);
    let issues = count("body")
        + count("speed")
        + report.warnings.len().saturating_sub(sudden_examples)
        + errors
        + count("stretch")
        + count("range").saturating_sub(4);
    let edge = (v("worst_edge_deg") - 9.).max(0.) / 40.;
    let thrust = if review["kind"] == "thrust" {
        (0.98 - v("shaft_alignment_at_peak")).max(0.) * 3.
    } else {
        0.
    };
    let short = (0.973 - v("reach_fraction_at_hit")).max(0.) * 2.;
    let timing = (v("prep_to_peak") - 0.15).max(0.) + (v("recovery_to_peak") - 0.6).max(0.);
    let mut issues = issues;
    let mut miss = 0.;
    if let Some(hit) = &report.strike {
        let c = &hit["contact"];
        let gap = c["min_gap_m"].as_f64().unwrap_or(1.) as f32;
        // Separate a target warning from a physical defect. Otherwise an
        // unsafe hit can beat a clean near miss and the arm gets overextended.
        if c["any"] != true {
            issues = issues.saturating_sub(usize::from(gap > 0.02));
            miss = 8. + 10. * gap;
        } else if c["fast"] != true {
            issues = issues.saturating_sub(1);
            miss = 3.;
        }
        miss += 0.8 * (0.82 - c["peak_fraction"].as_f64().unwrap_or(0.) as f32).max(0.);
    }
    (issues, edge + thrust + short + timing + miss)
}

fn starting_stance(
    skel: &crate::skeleton::Skeleton,
    pose: &[crate::skeleton::Transform],
) -> Stance {
    let w = skel.compute_world_matrices(pose);
    let f = crate::pose_tools::character_forward(skel, &skel.rest_pose());
    let r = f.cross(glam::Vec3::Y);
    let yaw = |a: &str, b: &str| {
        let side = pos(&w, bone_for_role(skel, a)?) - pos(&w, bone_for_role(skel, b)?);
        Some((-side.dot(f)).atan2(side.dot(r)).to_degrees())
    };
    let point = |role: &str| bone_for_role(skel, role).map(|i| pos(&w, i));
    let incline = point("Head").zip(point("Hips")).map(|(head, hip)| {
        let axis = head - hip;
        axis.dot(f).atan2(axis.y).to_degrees()
    });
    let extension = ["L", "R"]
        .into_iter()
        .filter_map(|side| {
            let hip = point(&format!("UpperLeg_{side}"))?;
            let knee = point(&format!("LowerLeg_{side}"))?;
            let foot = point(&format!("Foot_{side}"))?;
            let length = hip.distance(knee) + knee.distance(foot);
            (length > 1e-5).then(|| (hip.y - foot.y) / length)
        })
        .reduce(f32::min);
    Stance {
        chest_yaw: yaw("UpperArm_R", "UpperArm_L").unwrap_or(0.),
        hip_yaw: yaw("UpperLeg_R", "UpperLeg_L").unwrap_or(0.),
        incline: incline.unwrap_or(0.),
        extension: extension.unwrap_or(0.),
    }
}

pub(super) fn measurements(info: &mut Value, report: &ComposeReport, review: &Value) {
    for key in [
        "settle",
        "extension_peak_frames",
        "recovery_support",
        "findings",
        "prop_clearance",
        "fastest_joint",
        "follow_through",
        "peak_speed",
        "path",
        "speed_at_hit",
        "delivery",
        "speed_fraction_at_hit",
        "peak",
        "prep_to_peak",
        "support_lead_frames",
        "reach_fraction_at_hit",
        "worst_edge_deg",
        "shaft_alignment_at_peak",
        "recovery_to_peak",
    ] {
        info[key] = review[key].clone();
    }
    info["warnings"] = json!(report.warnings);
    info["weapon_clashes"] = json!(report.weapon_clashes);
    info["limits"] = json!(report.body.as_ref().map(|a| &a["counts"]));
    info["sole_lift"] = json!(report.sole_lift);
    info["wrist_roll"] = json!(report.wrist_roll);
    if report.strike.is_some() {
        info["strike"] = json!(report.strike);
        info["surface_contact"] = review["surface_contact"].clone();
    }
}

pub(super) fn select(
    session: &AnimSession,
    params: &Value,
    result: &mut Value,
    rest: &[Mat4],
    weapon: Option<Weapon>,
    lengths: [f32; 3],
) -> Result<(), String> {
    let model = session.model.as_ref().ok_or("모델을 먼저 여세요.")?;
    let skel = &model.skeleton;
    let [arm, off, leg] = lengths;
    let kind = result["kind"].as_str().unwrap_or("sweep").to_owned();
    let stroke = pattern(&kind)?;
    let grip = weapon.and_then(|w| {
        let elbow = bone_for_role(skel, "LowerArm_R")?;
        let fore = (pos(rest, w.bone) - pos(rest, elbow)).try_normalize()?;
        let axis = rest[w.bone]
            .transform_vector3(w.tip - w.butt)
            .try_normalize()?;
        Some(fore.angle_between(axis).to_degrees())
    });
    let lever = result["tip_from_socket"].as_f64().unwrap_or(0.) as f32 / arm;
    let duration = number(params, "duration", 2.2 + 0.12 * lever.min(4.))?;
    if !(1.0..=6.).contains(&duration) {
        return Err("시안 길이는 1~6초입니다.".into());
    }
    let hit = marker(params, duration)?;
    let approach = permits_approach(duration, hit);
    if params.get("hit_time").is_some() {
        result["hit_frame"] = json!((hit * 60.).round() as u32);
    }
    let variant = params.get("variant").map_or(Some("auto"), Value::as_str);
    let variants = match variant {
        Some("auto") if approach => {
            &["balanced", "compact", "extended", "advance"][..]
        }
        Some("auto") => &["balanced", "compact", "extended"][..],
        Some("advance") if approach => &["advance"][..],
        Some("advance") => {
            return Err("advance는 뒷발을 미리 당기고 다시 모을 수 있게 전체 2.1초 이상, 타격 전 54프레임과 타격 후 45프레임 이상이 필요합니다. 한 걸음은 balanced를 쓰세요.".into())
        }
        Some("compact") => &["compact"][..],
        Some("balanced") => &["balanced"][..],
        Some("extended") => &["extended"][..],
        _ => {
            return Err(
                "variant는 auto, balanced, compact, extended, advance 중 하나입니다.".into(),
            )
        }
    };
    let base = match params.get("base_clip") {
        Some(v) => Some(
            v.as_u64()
                .and_then(|n| usize::try_from(n).ok())
                .filter(|&i| i < session.stacks.len())
                .ok_or("base_clip 번호를 확인하세요.")?,
        ),
        None => session.active_stack,
    };
    let prefix = format!("Draft_{kind}");
    let mut name = prefix.clone();
    let mut suffix = 1;
    while session.stacks.iter().any(|s| s.base.name == name) {
        suffix += 1;
        name = format!("{prefix}_{suffix}");
    }
    // On a one-second thrust the short clip is itself accelerating the
    // extension. Keep user-specified timing authoritative.
    let short_lunge = if kind == "thrust" {
        ((1.4 - stroke_span(duration, hit)) / 0.4).clamp(0., 1.)
    } else {
        0.
    };
    let strength = number(
        params,
        "strength",
        stroke.strength * (1. - 0.80 * short_lunge),
    )?;
    if !(0.0..=1.).contains(&strength) {
        return Err("strength는 0~1입니다.".into());
    }
    let start = base.map(|i| session.stacks[i].evaluate(skel, 0.));
    let stance = start
        .as_deref()
        .map(|p| starting_stance(skel, p))
        .unwrap_or_default();
    if start.is_some() {
        result["starting_stance"] =
            json!({"lean_deg":stance.incline,"vertical_leg_fraction":stance.extension});
    }
    let draft = Draft {
        kind: &kind,
        stroke,
        name,
        duration,
        hit,
        strength,
        arm,
        off,
        leg,
        lever,
        grip: grip.unwrap_or(if kind == "thrust" { 35. } else { 90. }),
        stance,
        transfer_scale: 1.,
    };
    result["right_arm"] = json!(arm);
    result["leg"] = json!(leg);
    result["grip_angle_deg"] = json!(grip);
    result["base_clip"] = json!(base);
    result["variant"] = json!(variants[0]);
    let requested = number(params, "acceleration", 0.)?;
    if !(0.0..=1.).contains(&requested) {
        return Err("acceleration은 0~1입니다.".into());
    }
    let aiming = super::aim::Aim::read(params, draft.hit, duration)?;
    let aimed = |mut plan: Value, style: &str| {
        if style == "advance" {
            super::advance::apply(&mut plan, &kind, arm, leg, params.get("strength").is_none());
        }
        if params.get("acceleration").is_some() {
            plan["rhythm"]["acceleration"] = json!(requested);
        }
        if let Some(aim) = &aiming {
            aim.prepare(&mut plan);
        }
        plan
    };
    result["plan"] = aimed(draft.plan(variants[0], 0.), variants[0]);
    // The front direction depends on the pose at start_time. Send the
    // exact window back so a client can compare the preview and the bake.
    let mut review_args = json!({"kind":kind,"start_time":0.,"hit_time":q(draft.hit),
                             "recovery_start":q(draft.hit + 0.13)});
    if aiming.is_some() {
        review_args["target"] = params["target"].clone();
    }
    result["review_args"] = review_args.clone();
    let mut candidates = Vec::new();
    let mut plans = Vec::new();
    let Some((start, w)) = start.zip(weapon) else {
        result["candidates"] = json!([]);
        result["note"]=json!("첫 계획만 만들었습니다. 시작 클립과 오른손 무기를 준비한 뒤 다시 호출하면 후보를 비교합니다.");
        return Ok(());
    };
    let solids = Solids::from_model(model);
    let soles = Soles::read(model, &start);
    let probe = std::cell::OnceCell::new();
    let preview = |plan: &Value| -> Result<_, String> {
        let (clip, report) =
            compose_with_soles(skel, &start, Some(w), &solids, Some(&soles), plan)?;
        let stack = LayerStack::from_base(clip);
        // A preview is a fresh clip, without the base's animated prop track.
        let review = measure(
            session,
            skel,
            &stack,
            session.stacks.len(),
            &review_args,
            &probe,
        )?;
        Ok((report, review))
    };
    let solve = |draft: &Draft, style: &str| -> Result<_, String> {
        let mut plan = aimed(draft.plan(style, 0.), style);
        let (mut report, mut review) = preview(&plan)?;
        let mut lift = 0.;
        // A tip-only calculation misses a projecting hammer face or a long
        // curved edge. Re-solve a limited pitch correction on the draft only.
        if kind == "impact" && lever > 0.1 {
            for _ in 0..4 {
                let surface = &review["prop_clearance"];
                let Some(min) = surface["min"].as_f64() else {
                    break;
                };
                let at = surface["time"].as_f64().unwrap_or_default() as f32;
                if min >= 0. || at < draft.time(-5.) || at > draft.time(36.) {
                    break;
                }
                let delta = ((0.015 * leg - min as f32) / (arm * lever)).clamp(0., 0.34);
                let next = (lift + 1.1 * delta.asin().to_degrees()).min(24.);
                let corrected = aimed(draft.plan(style, next), style);
                let Ok((new_report, new_review)) = preview(&corrected) else {
                    break;
                };
                if new_review["prop_clearance"]["min"].as_f64().unwrap_or(min) <= min {
                    break;
                }
                lift = next;
                plan = corrected;
                report = new_report;
                review = new_review;
            }
        }
        // Check the combined centre of mass, not only the pelvis. For an
        // overhead strike the falling arm can add to the falling trunk.
        // Move the start of the dip forward without re-timing the strike.
        let mut lead = 0.;
        let mut rank = preference(&review, &report);
        let falling = |r: &ComposeReport| {
            r.body
                .as_ref()
                .and_then(|v| v["counts"]["body"].as_u64())
                .unwrap_or(0)
                > 0
        };
        if kind == "impact" && falling(&report) {
            for advance in [5., 7.] {
                let shift = advance * (stroke_span(duration, hit) / 2.).min(1.);
                let mut earlier = aimed(draft.plan(style, lift), style);
                for (i, key) in stroke.pelvis.iter().enumerate() {
                    let t = key[0];
                    let amount = ((t + 42.) / 20.).min((20. - t) / 30.).clamp(0., 1.);
                    let time = earlier["pelvis"][i + 1][0].as_f64().unwrap() as f32;
                    earlier["pelvis"][i + 1][0] = json!(q(time - shift * amount / 60.));
                }
                let Ok((candidate, check)) = preview(&earlier) else {
                    continue;
                };
                let candidate_rank = preference(&check, &candidate);
                if candidate_rank < rank
                    && !falling(&candidate)
                    && check["prop_clearance"]["min"]
                        .as_f64()
                        .is_none_or(|y| y >= 0.)
                {
                    lead = shift;
                    report = candidate;
                    plan = earlier;
                    review = check;
                    rank = candidate_rank;
                    break;
                }
            }
        }
        let mut opening = 0.;
        if kind == "thrust" && rank.0 != 0 {
            let angle = (10. + (draft.grip - 90.).max(0.)).min(22.);
            let wider = aimed(draft.build(style, 0., angle), style);
            if let Ok((candidate, check)) = preview(&wider) {
                let candidate_rank = preference(&check, &candidate);
                if candidate_rank < rank
                    && check["shaft_alignment_at_peak"]
                        .as_f64()
                        .is_some_and(|a| a > 0.9)
                {
                    opening = angle;
                    report = candidate;
                    plan = wider;
                    review = check;
                    rank = candidate_rank;
                }
            }
        }
        let mut hold = 0.;
        // Do not start standing up while the trailing leg still needs to
        // fold for its step. Compare the actual knee motion again; a change
        // in the pelvic keys can also put an axe head below the floor.
        if review["recovery_support"]["rise_frames"]
            .as_array()
            .is_some_and(|v| v.len() > 1)
        {
            for fraction in [0.68, 0.88] {
                let Some(delayed) = delay_rise(&plan, fraction) else {
                    break;
                };
                let Ok((candidate, check)) = preview(&delayed) else {
                    continue;
                };
                let candidate_rank = preference(&check, &candidate);
                if candidate_rank.0 < rank.0
                    && check["recovery_support"]["rise_frames"]
                        .as_array()
                        .is_some_and(|v| v.len() < 2)
                    && check["prop_clearance"]["min"]
                        .as_f64()
                        .is_none_or(|v| v >= 0.)
                {
                    hold = fraction;
                    report = candidate;
                    plan = delayed;
                    review = check;
                    rank = candidate_rank;
                    break;
                }
            }
        }
        let mut lowered_counter_arm = false;
        if report
            .body
            .as_ref()
            .is_some_and(|b| b["counts"]["range"].as_u64().unwrap_or(0) > 0)
        {
            if let Some(lower) = lower_counter_arm(&plan) {
                if let Ok((candidate, check)) = preview(&lower) {
                    let next_rank = preference(&check, &candidate);
                    if next_rank.0 < rank.0 && next_rank.1 <= rank.1 + 1e-3 {
                        lowered_counter_arm = true;
                        (plan, report, review, rank) = (lower, candidate, check, next_rank);
                    }
                }
            }
        }
        let range = |r: &ComposeReport| {
            r.body
                .as_ref()
                .and_then(|b| b["counts"]["range"].as_u64())
                .unwrap_or(0)
        };
        let mut counter_entry = false;
        if kind == "impact" && range(&report) > 0 {
            if let Some(next) = ease_counter_entry(&plan, draft.off) {
                if let Ok((candidate, check)) = preview(&next) {
                    let next_rank = preference(&check, &candidate);
                    if next_rank.0 < rank.0
                        && range(&candidate) < range(&report)
                        && next_rank.1 <= rank.1 + 1e-3
                        && check["prop_clearance"]["min"]
                            .as_f64()
                            .is_none_or(|v| v >= 0.)
                    {
                        counter_entry = true;
                        (plan, report, review, rank) = (next, candidate, check, next_rank);
                    }
                }
            }
        }
        let mut reduced_dip = false;
        let mut adjustment = super::aim::Adjustment::default();
        if let Some(aim) = &aiming {
            if rank.0 != 0
                || report
                    .strike
                    .as_ref()
                    .is_some_and(|r| r["contact"]["fast"] != true)
            {
                let initial = plan.clone();
                let unit = crate::anatomy::metres_per_unit(skel);
                for mut change in aim.propose(&report, leg * unit, arm * lever * unit) {
                    change.advance /= unit;
                    let next = aim.amend(&initial, change);
                    let Ok((candidate, check)) = preview(&next) else {
                        continue;
                    };
                    let next_rank = preference(&check, &candidate);
                    if next_rank < rank {
                        (plan, report, review, rank, adjustment) =
                            (next, candidate, check, next_rank, change);
                    }
                    if rank.0 == 0
                        && report
                            .strike
                            .as_ref()
                            .is_some_and(|r| r["contact"]["fast"] == true)
                    {
                        break;
                    }
                }
            }
            let score = |r: &Value, f: &ComposeReport| {
                let mut pair = preference(r, f);
                pair.1 += super::aim::contact_cost(r);
                pair
            };
            rank = score(&review, &report);
            // Re-evaluate the real geometry after adjusting timing or reach.
            // An earlier contact does not justify a new knee rebound, a
            // buried head, a grazing slow stroke or a joint-range error.
            for pass in 0..3 {
                if rank.0 != 0
                    || report
                        .strike
                        .as_ref()
                        .is_none_or(|r| r["contact"]["fast"] != true)
                {
                    break;
                }
                let prior = plan.clone();
                let previous = adjustment;
                let prior_hold = hold;
                let mut realign = false;
                let changes = if pass == 0 {
                    aim.alignment(&review, leg, arm * lever)
                } else if pass == 1 {
                    aim.steer(
                        &review,
                        previous,
                        crate::anatomy::metres_per_unit(skel),
                        leg,
                        arm * lever,
                    )
                } else {
                    let lag = (-0.06
                        * review["surface_contact"]["first_offset_ms"]
                            .as_f64()
                            .unwrap_or_default() as f32)
                        .clamp(-3.5 - previous.delay_frames, 6.6 - previous.delay_frames)
                        .clamp(-2.1, 2.1);
                    if lag.abs() < 0.28 {
                        break;
                    }
                    vec![super::aim::Adjustment {
                        delay_frames: lag,
                        ..Default::default()
                    }]
                };
                for change in changes {
                    let mut next = aim.amend(&prior, change);
                    let Ok((mut candidate, mut check)) = preview(&next) else {
                        continue;
                    };
                    // Delaying the heavy head can put its downward
                    // acceleration on top of the falling torso. Re-test
                    // a smaller dip before discarding this aligned hit.
                    let mut shallower = false;
                    if kind == "impact"
                        && change.delay_frames != 0.
                        && !reduced_dip
                        && falling(&candidate)
                    {
                        if let Some(ready) = super::phase::balance(&next, arm, false, true) {
                            if let Ok((support, measured)) = preview(&ready) {
                                if !falling(&support)
                                    && score(&measured, &support) < score(&check, &candidate)
                                {
                                    (next, candidate, check) = (ready, support, measured);
                                    shallower = true;
                                }
                            }
                        }
                    }
                    let mut held = prior_hold;
                    if change.advance < 0.
                        && check["recovery_support"]["rise_frames"]
                            .as_array()
                            .is_some_and(|a| a.len() > 1)
                    {
                        if let Some(ready) = delay_rise(&next, 0.68) {
                            if let Ok((new_report, new_review)) = preview(&ready) {
                                (next, candidate, check) = (ready, new_report, new_review);
                                held = 1. - (1. - held) * 0.32;
                            }
                        }
                    }
                    let next_rank = score(&check, &candidate);
                    if next_rank < rank
                        && candidate
                            .strike
                            .as_ref()
                            .is_some_and(|r| r["contact"]["fast"] == true)
                        && check["surface_contact"]["any"] == true
                        && check["prop_clearance"]["min"]
                            .as_f64()
                            .is_none_or(|v| v >= 0.)
                    {
                        realign = change.yaw != 0.;
                        reduced_dip |= shallower;
                        (plan, report, review, rank, adjustment, hold) = (
                            next,
                            candidate,
                            check,
                            next_rank,
                            previous.combined(change),
                            held,
                        );
                    }
                }
                if pass == 1
                    && !realign
                    && review["surface_contact"]["first_offset_ms"]
                        .as_f64()
                        .is_none_or(|ms| ms.abs() <= 12.)
                {
                    break;
                }
            }
        }
        let mut info = json!({
            "lowered_counter_arm":lowered_counter_arm,
            "transfer_scale":draft.transfer_scale,"hold_fraction":hold,
            "variant":style,"opening_deg":opening,
            "floor_lift_deg":lift,"earlier_dip_frames":lead
        });
        if counter_entry {
            info["counter_entry_arm_fraction"] = json!(0.1);
        }
        if reduced_dip {
            info["dip_reduction_fraction"] = json!(0.22);
        }
        measurements(&mut info, &report, &review);
        if let Some(aim) = &aiming {
            info["aim_fit"] = aim.description(adjustment, crate::anatomy::metres_per_unit(skel));
        }
        Ok((rank, plan, info))
    };
    let mut best = None;
    let mut failure = None;
    for &style in variants {
        let (mut rank, mut plan, mut info) = match solve(&draft, style) {
            Ok(candidate) => candidate,
            Err(e) => {
                candidates.push(json!({"variant":style,"error":e}));
                failure = Some(e);
                continue;
            }
        };
        // More forward inclination can close the space for the off hand
        // or exceed ankle range. Reduce only the *additional* transfer,
        // retaining the chosen stride, grip, duration and time of contact.
        for transfer_scale in [0.5, 0.] {
            if rank.0 == 0 || duration <= 1.15 {
                break;
            }
            let softer = Draft {
                transfer_scale,
                ..draft.clone()
            };
            if let Ok(candidate) = solve(&softer, style) {
                if candidate.0 < rank {
                    (rank, plan, info) = candidate;
                }
            }
        }
        if variants.contains(&"advance") {
            rank.1 += super::advance::contact_cost(&info);
        }
        plans.push((candidates.len(), plan.clone()));
        candidates.push(info);
        if best.is_none_or(|prev| rank < prev) {
            best = Some(rank);
            result["variant"] = json!(style);
            result["plan"] = plan;
        }
    }
    if best.is_none() {
        result["preview_error"] = json!(failure);
        result["plan"] = Value::Null;
    } else if params.get("acceleration").is_none() && params.get("strength").is_none() {
        if let Some(index) = candidates
            .iter()
            .position(|c| c["variant"] == result["variant"])
        {
            super::drive::finish(
                &kind,
                leg,
                arm,
                &mut result["plan"],
                &mut candidates[index],
                preview,
            );
            if aiming.is_none()
                && variant == Some("auto")
                && super::drive::retry(&candidates[index])
            {
                let mut replacement = None;
                for (other, mut trial) in plans {
                    if other == index {
                        continue;
                    }
                    super::drive::finish(
                        &kind,
                        leg,
                        arm,
                        &mut trial,
                        &mut candidates[other],
                        preview,
                    );
                    if super::drive::alternative(&candidates[index], &candidates[other]) {
                        let speed = candidates[other]["speed_at_hit"]
                            .as_f64()
                            .unwrap_or_default();
                        if replacement.as_ref().is_none_or(|(s, _, _)| speed > *s) {
                            replacement = Some((speed, other, trial));
                        }
                    }
                }
                if let Some((_, new, plan)) = replacement {
                    result["before_retry"] = result["variant"].clone();
                    result["variant"] = candidates[new]["variant"].clone();
                    result["plan"] = plan;
                }
            }
        }
    }
    if aiming.is_some() {
        let chosen = candidates
            .iter()
            .find(|c| c["variant"] == result["variant"]);
        let reached = chosen.is_some_and(|c| c["strike"]["contact"]["fast"] == true);
        let surface = chosen.map_or(&Value::Null, |c| &c["surface_contact"]);
        let contact = surface["any"].as_bool();
        result["surface_reached"] = json!(contact);
        result["surface_reached_at_speed"] = surface["first_at_speed"].clone();
        result["surface_contact"] = surface.clone();
        result["target_reached_at_speed"] = json!(reached);
        result["candidates"] = Value::Array(candidates);
        result["note"] = json!(if !reached && contact != Some(true) {
            "끝쪽 중심선이 충분한 속도로 목표에 닿는 자세를 찾지 못했습니다. 실제 무기 표면의 접촉 결과와 남은 경고를 확인하세요."
        } else if contact.is_none() {
            "끝쪽 중심선이 목표를 지납니다. 무기 표면은 측정할 수 없어 실제 타격면은 별도로 확인해야 합니다."
        } else if contact == Some(false) {
            "끝쪽 중심선은 목표를 지나지만 실제 무기 표면의 접촉을 찾지 못했습니다. 휘어진 부분과 목표 위치를 확인하세요."
        } else if result["surface_contact"]["touching_at_start"] == true {
            "측정 구간이 시작될 때 이미 목표와 겹칩니다. 앞쪽 시점부터 다시 확인하세요."
        } else if result["surface_contact"]["first_part"] != "tip"
            || matches!(
                result["surface_contact"]["first_side"].as_str(),
                Some("flat" | "back_spine")
            )
        {
            "무기의 중간이나 손잡이 쪽, 또는 표시한 날 바깥으로 먼저 닿았습니다. 타격 의도와 맞는지 확인하세요."
        } else if result["surface_reached_at_speed"] == false {
            "끝쪽 표면이 처음 닿을 때 그 점의 속도가 구간 최고 속도의 절반에 못 미칩니다. 몸을 싣기 전이나 속도가 줄어든 뒤에 닿는지 확인하세요."
        } else if kind == "impact"
            && result["surface_contact"]["face"]["edge_fraction"]
                .as_f64()
                .is_some_and(|v| v < 0.72)
        {
            "먼저 닿은 위치가 표시한 날의 가장 튀어나온 부분에서 떨어져 있습니다. 무기 머리의 어느 곳이 닿았는지 first_local과 옆모습을 확인하세요."
        } else if !reached && result["surface_reached_at_speed"] == true {
            "끝쪽 중심선과 달리 실제 무기 표면은 속도가 실릴 때 닿습니다. 튀어나온 부분의 위치와 목표 안쪽을 향한 속도를 확인하세요."
        } else {
            "무기 끝쪽 표면이 먼저 닿습니다. 처음 닿은 시각과 속도, 타격면, 남은 경고를 확인하세요."
        });
        return Ok(());
    }
    result["candidates"] = Value::Array(candidates);
    result["note"]=json!("오른손 공격 시안입니다. 선택한 안의 남은 경고, 무기 끝의 목표 높이와 지면을 확인하고 같은 base_clip에서 합성하세요.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counter_adjustment_leaves_active_hand_and_forward_reach_alone() {
        let p = json!({"hand":[[0.1,0.,0.,0.3]],"offhand":[[0,"start"],[0.1,0.,-0.4,0.8],[0.6,-0.3,-0.5,-0.4],[1,"start"]]});
        let r = lower_counter_arm(&p).unwrap();
        assert_eq!(r["hand"], p["hand"]);
        for i in [0, 1, 3] {
            assert_eq!(r["offhand"][i], p["offhand"][i]);
        }
        assert_eq!(r["offhand"][2], json!([0.6, -0.3, -0.54, -0.32]));
    }

    #[test]
    fn lower_only_the_last_forward_counter_key_before_the_hit() {
        let p = json!({"rhythm":{"hit_time":0.5},"offhand":[[0,"start"],[0.3,-0.1,-0.2,0.5],[0.39,-0.2,-0.3,0.4],[0.54,-0.3,-0.4,-0.1],[1,"start"]]});
        let x = ease_counter_entry(&p, 0.8).unwrap();
        for i in [0, 1, 3, 4] {
            assert_eq!(x["offhand"][i], p["offhand"][i]);
        }
        assert_eq!(x["offhand"][2], json!([0.39, -0.2, -0.38, 0.4]));
        assert_eq!(p["offhand"][2][2], -0.3);
    }

    #[test]
    fn already_loaded_guards_do_not_receive_a_second_crouch() {
        let low = Stance {
            incline: 18.,
            extension: 0.85,
            ..Stance::default()
        };
        let high = Stance {
            incline: 1.,
            extension: 0.99,
            ..Stance::default()
        };
        assert_eq!(low.reserve(), [0., 0.]);
        assert_eq!(high.reserve(), [12., 1.]);
    }

    #[test]
    fn delaying_a_rise_only_changes_one_height_on_a_copy() {
        let src = json!({"pelvis":[[0,"start"],[0.4,-0.2,-0.3,0.3],[0.7,0.,-0.2,0.6],[1,"start"]],"aim":"shoulder"});
        let mut adjusted = delay_rise(&src, 0.5).unwrap();
        assert_eq!(adjusted["pelvis"][2][2], -0.25);
        assert_eq!(src["pelvis"][2][2], -0.2);
        adjusted["pelvis"][2][2] = json!(-0.2);
        assert_eq!(adjusted, src);
        assert!(delay_rise(
            &json!({"pelvis":[[0,"start"],[0.6,0.,-0.2,0.3],[1,"start"]]}),
            0.5
        )
        .is_none());
    }

    #[test]
    fn marker_is_shared_and_the_gather_step_has_room() {
        for duration in [1., 1.15, 1.5, 1.99, 2., 2.1, 2.5, 3., 6.] {
            let h = marker(&json!({}), duration).unwrap();
            assert_eq!(h, (0.51 * duration * 60.).round() / 60.);
            assert_eq!(duration, stroke_span(duration, h));
            assert_eq!(permits_approach(duration, h), duration >= 2.1);
            assert_eq!(marker(&json!({"hit_time":q(h)}), duration).unwrap(), h);
        }
        assert_eq!(marker(&json!({"hit_time":0.598}), 2.).unwrap(), 0.6);
        assert!(!permits_approach(2.5, 0.6));
        assert!(!permits_approach(2.5, 1.8));
        assert!(permits_approach(2.5, 0.9));
        assert!(permits_approach(2.5, 1.75));
        for x in [
            json!(-2.),
            json!(0.42),
            json!(1.57),
            json!(null),
            json!("0.7"),
        ] {
            assert!(marker(&json!({"hit_time":x}), 2.).is_err());
        }
    }
    #[test]
    fn all_grip_interpolations_and_duration_bounds_keep_a_valid_timeline() {
        for kind in ["sweep", "thrust", "impact"] {
            let stroke = pattern(kind).unwrap();
            for grip in [0., 35., 48., 62.5, 72., 90., 120.] {
                for (duration, requested) in [1.0_f32, 1.45, 2., 2.1, 2.34, 3.8, 6.]
                    .map(|d| (d, 0.51 * d))
                    .into_iter()
                    .chain([
                        (1., 0.45),
                        (1.02, 0.57),
                        (2.1, 0.9),
                        (2.1, 1.35),
                        (2.4, 0.5),
                        (2.4, 1.95),
                        (6., 0.45),
                        (6., 0.9),
                        (6., 5.25),
                        (6., 5.55),
                    ])
                {
                    let hit = marker(&json!({"hit_time":requested}), duration).unwrap();
                    let draft = Draft {
                        kind,
                        stroke,
                        name: "timing".into(),
                        duration,
                        hit,
                        strength: stroke.strength,
                        arm: 0.69,
                        off: 0.47,
                        leg: 0.85,
                        grip,
                        lever: 1.25,
                        transfer_scale: 1.,
                        stance: Stance {
                            chest_yaw: 15.,
                            hip_yaw: 9.,
                            incline: 1.,
                            extension: 0.98,
                        },
                    };
                    let plan = draft.plan("compact", 0.);
                    if hit == marker(&json!({}), duration).unwrap() {
                        assert!(plan["rhythm"].get("grip_blend_s").is_none());
                    }
                    if duration == 2.4 && requested == 1.95 {
                        assert_eq!(plan["rhythm"]["grip_blend_s"], json!([0.168, 0.063]));
                    }
                    if duration == 2.4 && requested == 0.5 {
                        assert_eq!(plan["rhythm"]["grip_blend_s"], json!([0.07, 0.168]));
                    }
                    let mut long = draft.plan("advance", 0.);
                    if permits_approach(duration, hit) {
                        super::super::advance::apply(&mut long, kind, draft.arm, draft.leg, true);
                        assert!(long["steps"][0]["lift"].as_f64().unwrap() > 0.);
                        assert!(long["steps"][2]["plant"].as_f64().unwrap() < q(duration));
                    }
                    for p in [&plan, &long] {
                        for field in [
                            "hand", "offhand", "weapon", "weight", "pelvis", "hips", "chest",
                            "look",
                        ] {
                            let rows = p[field].as_array().unwrap();
                            let times: Vec<_> =
                                rows.iter().map(|v| v[0].as_f64().unwrap()).collect();
                            assert_eq!(times.first(), Some(&0.));
                            assert_eq!(times.last(), Some(&q(duration)));
                            assert!(
                                times.windows(2).all(|p| p[0] < p[1]),
                                "{kind} {grip} {duration} {field} {times:?}"
                            );
                        }
                    }
                    let plant = |n: usize| plan["steps"][n]["plant"].as_f64().unwrap();
                    assert!(
                        plant(0) < q(draft.hit)
                            && plant(1) > q(draft.hit)
                            && plant(1) < q(duration)
                    );
                }
            }
        }
    }

    #[test]
    fn floor_clearance_adjustment_is_local_to_downward_strokes() {
        let draft = Draft {
            kind: "impact",
            stroke: pattern("impact").unwrap(),
            name: "height".into(),
            duration: 2.,
            hit: 1.,
            strength: 0.2,
            arm: 0.54,
            off: 0.6,
            leg: 0.86,
            grip: 54.,
            lever: 2.4,
            transfer_scale: 1.,
            stance: Stance::default(),
        };
        let original = draft.plan("extended", 0.);
        let mut adjusted = draft.plan("extended", 5.);
        assert_eq!(original["weapon"][2], adjusted["weapon"][2]);
        assert!(
            original["weapon"][7][2].as_f64().unwrap() < adjusted["weapon"][7][2].as_f64().unwrap()
        );
        adjusted["weapon"] = original["weapon"].clone();
        assert_eq!(original, adjusted);
        let sweep = Draft {
            kind: "sweep",
            stroke: pattern("sweep").unwrap(),
            ..draft
        };
        assert_eq!(sweep.plan("compact", 0.), sweep.plan("compact", 12.));
    }
}
