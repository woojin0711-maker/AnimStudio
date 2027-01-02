//! Contact-relative timing, reusable attack sketches and measurements.
//! Profiles are examples, not a score or a human speed limit.
use crate::compose::{cut_edge_mode, Weapon};
use crate::limbs::read_body;
use crate::motion_ops::{bone_for_role, pick_weapon, PropTrack};
use crate::session::{saved_prop_weapon, AnimSession};
use crate::skeleton::Transform;
use glam::{Mat4, Vec3};
use serde_json::{json, Value};

mod advance;
mod aim;
mod clearance;
mod contact;
mod delivery;
mod draft;
mod drive;
mod landing;
mod load;
mod lunge;
mod phase;
mod preview;
pub(crate) use preview::preview;
mod release;
mod surface;
pub(crate) mod view;
#[derive(serde::Deserialize)]
struct Support {
    weight: Vec<[f32; 2]>,
    look: Vec<[f32; 3]>,
}

#[derive(serde::Deserialize)]
struct Stroke {
    intent: String,
    reference: Value,
    step: f32,
    strength: f32,
    // Beats from contact, forward inclination, hip compression in leg
    // lengths and pitch given to the descending striking end in degrees.
    transfer: Vec<[f32; 4]>,
    pelvis: Vec<[f32; 4]>,
    offhand: Vec<[f32; 4]>,
    hips: Vec<[f32; 4]>,
    chest: Vec<[f32; 4]>,
    arm: Vec<[f32; 4]>,
    weapon: Vec<[f32; 3]>,
    #[serde(default)]
    angled_hips: Vec<[f32; 4]>,
    #[serde(default)]
    angled_chest: Vec<[f32; 4]>,
    #[serde(default)]
    angled_arm: Vec<[f32; 4]>,
    #[serde(default)]
    cross_arm: Vec<[f32; 4]>,
    #[serde(default)]
    angled_weapon: Vec<[f32; 3]>,
    #[serde(default)]
    cross_weapon: Vec<[f32; 3]>,
}
#[derive(serde::Deserialize)]
struct Patterns {
    support: Support,
    sweep: Stroke,
    thrust: Stroke,
    impact: Stroke,
}

fn patterns() -> &'static Patterns {
    static ALL: std::sync::OnceLock<Patterns> = std::sync::OnceLock::new();
    ALL.get_or_init(|| {
        serde_json::from_str(include_str!("attack_patterns.json")).expect("attack patterns")
    })
}

fn pattern(kind: &str) -> Result<&'static Stroke, String> {
    let p = patterns();
    match kind {
        "sweep" => Ok(&p.sweep),
        "thrust" => Ok(&p.thrust),
        "impact" => Ok(&p.impact),
        _ => Err("kind는 sweep, thrust, impact 중 하나입니다.".into()),
    }
}
/// A discontinuity warning for review and refinement, not a playback speed cap.
pub(crate) const ELBOW_JUMP_DEG_S: f32 = 1150.;

fn number(p: &Value, key: &str, default: f32) -> Result<f32, String> {
    match p.get(key) {
        None => Ok(default),
        Some(v) => v
            .as_f64()
            .map(|x| x as f32)
            .filter(|x| x.is_finite())
            .ok_or_else(|| format!("{key}에는 유한한 숫자를 넣으세요.")),
    }
}
pub(crate) struct Rhythm {
    pub(crate) at: f32,
    pub(crate) coupled_grip: bool,
    pub(crate) grip_blend_s: Option<[f32; 2]>,
    pub(crate) thrust: bool,
    before: f32,
    after: f32,
    amount: f32,
    acceleration: f32,
    sweep: bool,
    stabilize_wrist: bool,
}
impl Rhythm {
    pub(crate) fn read(v: &Value, duration: f32) -> Result<Option<Self>, String> {
        if v.is_null() {
            return Ok(None);
        }
        let map = v
            .as_object()
            .ok_or("rhythm은 {kind, hit_time, strength}입니다.")?;
        if let Some(k) = map.keys().find(|k| {
            !matches!(
                k.as_str(),
                "kind"
                    | "hit_time"
                    | "strength"
                    | "stabilize_wrist"
                    | "coupled_grip"
                    | "acceleration"
                    | "grip_blend_s"
            )
        }) {
            return Err(format!("rhythm에 알 수 없는 항목이 있습니다. {k}"));
        }
        let kind = v["kind"]
            .as_str()
            .ok_or("rhythm.kind에 공격 종류를 넣으세요.")?;
        pattern(kind)?;
        let at = number(v, "hit_time", -1.)?;
        let amount = number(v, "strength", 1.)?;
        let acceleration = number(v, "acceleration", 0.)?;
        if !(0.0..=1.).contains(&acceleration) {
            return Err("rhythm.acceleration은 0~1입니다.".into());
        }
        if at < 0.2 || duration - at < 0.15 || !(0.0..=1.).contains(&amount) {
            return Err(
                "rhythm은 타격 앞 0.2초, 뒤 0.15초가 필요합니다. strength는 0~1입니다.".into(),
            );
        }
        let coupled_grip = match v.get("coupled_grip") {
            None => false,
            Some(s) => s.as_bool().ok_or("coupled_grip은 true 또는 false입니다.")?,
        };
        let grip_blend_s = if let Some(seconds) = v.get("grip_blend_s") {
            if !coupled_grip {
                return Err("grip_blend_s는 coupled_grip을 켜고 사용하세요.".into());
            }
            let bad="grip_blend_s에 시작과 복귀에서 손을 잇는 시간을 [초, 초]로 넣으세요. 각각 0.05~0.25초이며 타격까지 남은 시간 안에 들어가야 합니다.";
            let [start, end] = seconds.as_array().ok_or(bad)?.as_slice() else {
                return Err(bad.into());
            };
            let read = |x: &Value| {
                x.as_f64()
                    .filter(|x| (0.05..=0.25).contains(x))
                    .map(|x| x as f32)
                    .ok_or(bad)
            };
            let a = read(start)?;
            let b = read(end)?;
            if a > at || b > duration - at + 1e-5 {
                return Err(bad.into());
            }
            Some([a, b])
        } else {
            None
        };
        Ok(Some(Self {
            at,
            before: at.min(0.65),
            after: (duration - at).min(0.4),
            amount,
            acceleration,
            sweep: kind == "sweep",
            thrust: kind == "thrust",
            coupled_grip,
            grip_blend_s,
            stabilize_wrist: match v.get("stabilize_wrist") {
                None => true,
                Some(s) => s
                    .as_bool()
                    .ok_or("stabilize_wrist는 true 또는 false입니다.")?,
            },
        }))
    }
    // When no knuckles are available, spare the wrist in free travel.
    // Fade out the correction near authored boundaries and through an edge strike.
    pub(crate) fn wrist(
        &self,
        q: glam::Quat,
        fingers: Vec3,
        fore: Vec3,
        edge: bool,
        t: f32,
        duration: f32,
    ) -> glam::Quat {
        if !self.stabilize_wrist || t <= 0. || t >= duration {
            return q;
        }
        let forward = (q * fingers).normalize_or(fore);
        let angle = forward.angle_between(fore);
        let free = 12f32.to_radians();
        if angle <= free {
            return q;
        }
        let soft = 7f32.to_radians();
        let excess = angle - free - soft * ((angle - free) / soft).tanh();
        let ease = |v: f32| {
            let u = v.clamp(0., 1.);
            u * u * (3. - 2. * u)
        };
        let amount = ease(t.min(duration - t) / 0.115)
            * if edge {
                ease(((t - self.at).abs() - 0.17) / 0.16)
            } else {
                1.
            };
        let delta = glam::Quat::from_rotation_arc(forward, fore);
        (glam::Quat::IDENTITY.slerp(delta, amount * excess / angle) * q).normalize()
    }
    // Change the spacing of the delivery without trimming the anticipation
    // or duplicating a stop on recovery.  The derivative of u*(1-u²)^3 is
    // bounded below by -32/49. The map stays monotone even at full strength,
    // and position, speed and acceleration match at both window boundaries.
    pub(crate) fn delivery_time(&self, t: f32, coupling: f32) -> f32 {
        let delta = t - self.at;
        if self.acceleration == 0. || delta == 0. {
            return t;
        }
        let span = if delta < 0. {
            self.before.min(0.38)
        } else {
            self.after.min(0.32)
        };
        if delta.abs() >= span {
            return t;
        }
        let u = delta / span;
        t + self.acceleration * coupling * delta * (1. - u * u).powi(3)
    }

    // Re-space only the reaching arm, elbow and weapon before IK. All three
    // anchors are exact. The time derivative stays positive even at strength 1.
    pub(crate) fn sample(&self, t: f32) -> f32 {
        let t = self.delivery_time(t, 1.);
        let x = t - self.at;
        if x <= -self.before || x >= self.after || x == 0.0 || self.amount == 0.0 {
            return t;
        }
        let smooth = |u: f32| {
            let v = u.clamp(0., 1.);
            v * v * v * (10. + v * (-15. + v * 6.))
        };
        let rising = |u: f32| {
            let v = u.clamp(0., 1.);
            v - (v * std::f32::consts::PI).sin() / std::f32::consts::PI
        };
        let delta = if self.sweep {
            let width = if x < 0. { self.before } else { self.after };
            let u = x.abs() / width;
            let span = width.min(0.21 + 0.05 * x.signum()).min(width * 0.45);
            x.signum() * 0.5 * span * (smooth((1. - u) / 0.88) - rising(1. - x.abs() / span))
        } else if x < 0. {
            let u = 1. + x / self.before;
            self.before * 0.212 * (smooth((u - 0.70) / 0.30) - smooth(u / 0.84))
        } else {
            let u = x / self.after;
            self.after * 0.108 * (smooth((u - 0.16) / 0.84) - smooth(u / 0.33))
        };
        t + delta * self.amount
    }
}

fn pos(w: &[Mat4], b: usize) -> Vec3 {
    w[b].w_axis.truncate()
}

/// What a kind of attack is compared with. `profile` also searches for a draft plan, which takes seconds.
pub(crate) fn reference(kind: &str) -> Result<Value, String> {
    Ok(json!(pattern(kind)?.reference))
}

pub(crate) fn profile(session: &AnimSession, params: &Value) -> Result<Value, String> {
    let skel = &session
        .model
        .as_ref()
        .ok_or("모델을 먼저 여세요.")?
        .skeleton;
    let kind = params
        .get("kind")
        .map_or(Some("sweep"), Value::as_str)
        .ok_or("kind는 문자열입니다.")?;
    let pat = pattern(kind)?;
    let w = skel.compute_world_matrices(&skel.rest_pose());
    let body = read_body(skel);
    let limbs: Vec<_> = body
        .limbs
        .iter()
        .map(|l| {
            let len: f32 = l
                .joints
                .windows(2)
                .map(|a| pos(&w, a[0]).distance(pos(&w, a[1])))
                .sum();
            json!({"end":skel.bones[l.end()].name,"length":len,"support":l.stands})
        })
        .collect();
    let prop = pick_weapon(
        skel,
        session.props.iter().map(|p| (p.socket_bone, p.visible)),
    );
    let weapon = prop
        .map(|i| saved_prop_weapon(&session.props[i], Some(skel)))
        .transpose()?;
    let reach = weapon
        .map(|v| w[v.bone].transform_vector3(v.tip).length())
        .unwrap_or_default();
    let mut result = json!({"kind":kind,"intent":pat.intent,"reference":pat.reference,"limbs":limbs,
        "prop":prop,"tip_from_socket":reach,"edge_known":weapon.is_some_and(|v|v.edge.is_some()),
        "plan":null,"units":"model units; times in seconds"});
    let length = |part: &str, side: &str| -> Option<f32> {
        let p = |s: &str| bone_for_role(skel, &format!("{s}_{side}")).map(|i| pos(&w, i));
        let a = p(&format!("Upper{part}"))?;
        let b = p(&format!("Lower{part}"))?;
        Some(a.distance(b) + b.distance(p(if part == "Arm" { "Hand" } else { "Foot" })?))
    };
    let sizes = length("Arm", "R")
        .zip(length("Arm", "L"))
        .zip(length("Leg", "R"));
    let Some(((arm, off), leg)) = sizes.filter(|_| {
        !body.four_legged
            && ["Neck", "Head", "Hips", "Foot_L", "LowerLeg_L", "UpperLeg_L"]
                .iter()
                .all(|k| bone_for_role(skel, k).is_some())
    }) else {
        result["note"]=json!("사람형 계획은 만들지 않았습니다. 움직일 끝 본을 골라 review_attack의 bone으로 지정하세요.");
        return Ok(result);
    };
    if arm.min(off).min(leg) < 1e-5 {
        return Err("길이가 0인 팔이나 다리의 본 연결을 확인하세요.".into());
    }
    if weapon.is_some_and(|x| Some(x.bone) != bone_for_role(skel, "Hand_R")) {
        result["note"] = json!(
            "오른손 밖에 붙은 무기입니다. 공격할 본 또는 소품을 review_attack으로 검사하세요."
        );
        return Ok(result);
    }
    if let (Some(hand), Some(lower)) = (
        bone_for_role(skel, "Hand_R"),
        bone_for_role(skel, "LowerArm_R"),
    ) {
        if crate::compose::knuckle_axis(skel, hand).is_none() {
            // Suggest a handle across the palm. Do not attach or rotate a user's prop implicitly.
            let inv = w[hand].inverse();
            let axis = (-inv.transform_point3(pos(&w, lower))).normalize_or(Vec3::NEG_Y);
            let front = crate::pose_tools::character_forward(skel, &skel.rest_pose());
            let up = inv
                .transform_vector3(front)
                .reject_from_normalized(axis)
                .normalize_or(axis.any_orthonormal_vector());
            let frame = glam::Mat3::from_cols(axis, up, axis.cross(up));
            let grip = glam::Quat::from_mat3(&frame);
            // Angle the point forward on a thrust, without changing an existing socket.
            let grip = if kind == "thrust" {
                grip * glam::Quat::from_rotation_z((-55.0f32).to_radians())
            } else {
                grip
            };
            let (x, y, z) = grip.to_euler(glam::EulerRot::XYZ);
            result["suggested_grip"] = json!({"bone":skel.bones[hand].name,"offset_translation":(axis*arm*0.085).to_array(),
                "offset_rotation_deg":[x.to_degrees(),y.to_degrees(),z.to_degrees()]});
        }
    }
    draft::select(session, params, &mut result, &w, weapon, [arm, off, leg])?;
    Ok(result)
}

fn speeds(points: &[Vec3], times: &[f64]) -> Vec<Vec3> {
    (0..points.len())
        .map(|i| {
            let a = i.saturating_sub(1);
            let b = (i + 1).min(points.len() - 1);
            (points[b] - points[a]) / (times[b] - times[a]) as f32
        })
        .collect()
}
fn peak(v: &[Vec3], a: usize, b: usize) -> usize {
    (a..=b)
        .max_by(|&i, &j| v[i].length_squared().total_cmp(&v[j].length_squared()))
        .unwrap_or(a)
}
// Find a second rise only when the extension speed falls substantially between bursts.
fn extension_bursts(bend: &[f32], fps: f32) -> Vec<usize> {
    let radius = (fps * 0.033).round().max(1.) as usize;
    let v: Vec<_> = (0..bend.len())
        .map(|i| {
            let a = i.saturating_sub(radius);
            let b = (i + radius).min(bend.len() - 1);
            (bend[a] - bend[b]) * fps / (b - a).max(1) as f32
        })
        .collect();
    let mut peaks: Vec<usize> = Vec::new();
    for i in 1..v.len().saturating_sub(1) {
        if v[i] < 12. || v[i] <= v[i - 1] || v[i] < v[i + 1] {
            continue;
        }
        if let Some(&j) = peaks.last() {
            let low = v[j..i].iter().copied().fold(f32::INFINITY, f32::min);
            if ((i - j) as f32) < fps * 0.08 || low > v[i].min(v[j]) - 8. {
                if v[i] > v[j] {
                    *peaks.last_mut().unwrap() = i
                }
                continue;
            }
        }
        peaks.push(i)
    }
    peaks
}

pub(crate) fn review(session: &AnimSession, p: &Value) -> Result<Value, String> {
    let s = &session
        .model
        .as_ref()
        .ok_or("모델을 먼저 여세요.")?
        .skeleton;
    let clip = session.active_stack.ok_or("클립을 먼저 고르세요.")?;
    let st = session.current_stack().ok_or("클립을 먼저 고르세요.")?;
    measure(session, s, st, clip, p, &std::cell::OnceCell::new())
}

fn measure(
    session: &AnimSession,
    s: &crate::skeleton::Skeleton,
    st: &crate::layer::LayerStack,
    clip: usize,
    p: &Value,
    probe: &std::cell::OnceCell<Option<surface::Surface>>,
) -> Result<Value, String> {
    let fps = st.fps();
    let duration = st.duration();
    let kind = p["kind"].as_str().ok_or("kind를 넣으세요.")?;
    let reference = pattern(kind)?;
    let hit = number(p, "hit_time", -1.)?;
    let target = crate::overlay::Target::read(&p["target"])?;
    let view = p.get("view").map(view::View::parse).transpose()?;
    let start = number(p, "start_time", (hit - 0.5).max(0.))?;
    let end = number(p, "end_time", (hit + 0.35).min(duration as f32))?;
    let recovery = number(p, "recovery_start", end)?;
    let recovery_end = number(p, "recovery_end", duration as f32)?;
    if !(1.0..=240.0).contains(&fps)
        || !(0.0..hit).contains(&start)
        || hit >= end
        || end > duration as f32 + 1e-5
        || recovery < hit
        || recovery > recovery_end
        || recovery_end > duration as f32 + 1e-5
        || duration * fps as f64 > 7200.
    {
        return Err("타격을 포함하는 구간과 복귀 시작 시각을 클립 안에 지정하세요. 최대 7200프레임, 1~240fps입니다.".into());
    }
    let last = (duration * fps as f64).round() as usize;
    let frame = |t: f32| ((t * fps).round() as usize).min(last);
    let (a, h, b) = (frame(start), frame(hit), frame(end));
    if a + 2 > h || h + 1 > b {
        return Err("타격 전 최소 두 프레임과 뒤 한 프레임이 필요합니다.".into());
    }
    let times: Vec<_> = (0..=last)
        .map(|i| {
            if i == last {
                duration
            } else {
                i as f64 / fps as f64
            }
        })
        .collect();
    let mode = cut_edge_mode(&p["cut_edge"])?;
    let butt = match p["weapon_end"].as_str() {
        None if p["weapon_end"].is_null() => false,
        Some("tip") => false,
        Some("butt") => true,
        _ => return Err("weapon_end는 tip 또는 butt입니다.".into()),
    };
    if p.get("bone").is_some() && p.get("prop").is_some() {
        return Err("bone과 prop 중 하나만 지정하세요.".into());
    }
    let ix = match p.get("prop") {
        Some(i) => Some(
            i.as_u64()
                .and_then(|x| usize::try_from(x).ok())
                .filter(|&x| x < session.props.len())
                .ok_or("소품 번호를 확인하세요.")?,
        ),
        None if p.get("bone").is_none() => {
            pick_weapon(s, session.props.iter().map(|v| (v.socket_bone, v.visible)))
        }
        _ => None,
    };
    let prop = ix.map(|i| &session.props[i]);
    // A weapon in the skin cuts and thrusts with its own ends and faces. They move with one bone, like a prop.
    let skinned = if matches!(kind, "thrust" | "sweep") && prop.is_none() && p.get("bone").is_none() { session.skinned_weapon() } else { None };
    let bone = if let Some(v) = p.get("bone") {
        session.resolve_bone(v)?
    } else {
        prop.map(|x| x.socket_bone)
            .or(skinned.as_ref().map(|w| w.0.bone))
            .or_else(|| bone_for_role(s, "Hand_R"))
            .ok_or("측정할 bone이나 prop을 지정하세요.")?
    };
    if bone >= s.bones.len() {
        return Err("본 범위를 확인하세요.".into());
    }
    let track = prop.and_then(|pr| {
        pr.tracks
            .iter()
            .find(|t| t.clip == clip && t.bone.is_none())
    });
    let weapon = prop.map(|pr| saved_prop_weapon(pr, Some(s))).transpose()?.or(skinned.as_ref().map(|w| w.0));
    let articulated = prop.is_some_and(|pr| {
        !pr.bone_poses.is_empty() || pr.tracks.iter().any(|t| t.clip == clip && t.bone.is_some())
    });
    let surface = if articulated || prop.is_none() && skinned.is_none() { None } else {
        probe
            .get_or_init(|| {
                let model = session.model.as_ref()?;
                match (prop, skinned) {
                    (Some(pr), _) => surface::Surface::read(model, pr, times.len()),
                    (None, Some((_, vertices, faces))) => surface::Surface::skinned(model, vertices, faces, times.len()),
                    (None, None) => None,
                }
            })
            .as_ref()
    };
    let mut clearances = Vec::new();
    let local = if track.is_some() {
        let mut pr = prop.unwrap().clone();
        pr.local_offset = Transform::IDENTITY;
        Some(saved_prop_weapon(&pr, None)?)
    } else {
        None
    };
    let body = read_body(s);
    let limb = body.limb_with(s, bone);
    let hand = limb.map_or(bone, |l| l.end());
    let hub = body.hub;
    // Unlike the quick centreline preview, a rigid mesh can have a
    // broad striking flange or a curved point. Evaluate the saved joint
    // curves at subframes. A straight chord would shorten a fast swing.
    let surface_contact = target.and_then(|target| {
        let (surface, w) = (surface?, weapon?);
        // The socket, never the requested cut, determines which side is sharp.
        // Use the fitted grip before removing the offset for a tracked weapon.
        let single_inner = prop.is_some_and(|pr| pr.double_edged == Some(false) && pr.blade_edge_local.is_some())
            && w.grip_edge_side(s) == Some("inner");
        let unit = crate::anatomy::physical_metres_per_unit(s);
        let pose0 = st.evaluate(s, 0.);
        let origin = pos(
            &s.compute_world_matrices(&pose0),
            bone_for_role(s, "Hips").or(hub)?,
        ) * unit;
        let foot = target.foot(s, origin);
        let cap = contact::Capsule {
            foot,
            forward: ((foot - origin) * Vec3::new(1., 0., 1.))
                .try_normalize()
                .unwrap_or(Vec3::Z),
            target,
        };
        let pose = |t: f64| {
            let world = s.compute_world_matrices(&st.evaluate(s, t))[bone];
            let joint = Mat4::from_scale(Vec3::splat(unit)) * world;
            let offset = track
                .and_then(|tr| PropTrack::sample_keys(&tr.keys, t))
                .unwrap_or(prop.map_or(Transform::IDENTITY, |pr| pr.local_offset))
                .to_mat4();
            let mesh_m = joint * offset;
            let (x, space) = local.map_or((w, joint), |raw| (raw, mesh_m));
            contact::Pose {
                mesh_m,
                tip_m: space.transform_point3(x.tip),
                butt_m: space.transform_point3(x.butt),
                edge: x
                    .edge
                    .and_then(|u| space.transform_vector3(u).try_normalize()),
                double: x.double_edged,
                single_inner,
            }
        };
        // For final validation the first entry anywhere in the requested
        // interval counts. Ordinary previews keep their marker-local window.
        let (from, until) = if p["slash_full_contact"] == true {
            (start as f64, (end as f64).min(duration))
        } else {
            (start.max(hit - 0.1) as f64, end.min(hit + 0.1) as f64)
        };
        surface.contact(
            cap,
            hit as f64,
            (from, until, (end as f64).min(duration)),
            pose,
            |t| st.review_stop(t, (p["slash_full_contact"] != true).then_some(hit as f64), |at| {
                let sample = pose(at);
                Some(if butt { sample.butt_m } else { sample.tip_m })
            }),
        )
    });
    let mut shoulders = Vec::new();
    let head = (!body.four_legged)
        .then(|| bone_for_role(s, "Head"))
        .flatten();
    let mut head_line = Vec::new();
    let wrist = ["Hand_R", "Hand_L"]
        .iter()
        .any(|r| bone_for_role(s, r) == Some(hand))
        .then(|| crate::compose::Wrist::bind(s, &s.compute_world_matrices(&s.rest_pose()), hand))
        .flatten();
    let mut rolls = Vec::new();
    let mut points = Vec::new();
    let mut grips = Vec::new();
    let mut axes = Vec::new();
    let mut hips = Vec::new();
    let mut radii = Vec::new();
    let mut elbow = Vec::new();
    let mut bend = Vec::new();
    let mut leg_samples = Vec::new();
    let mut grip_drift = 0f32;
    let mut socket0 = None;
    let mut turns_local = crate::motion_review::JointSteps::new(&body, bone);
    for (i, &t) in times.iter().enumerate() {
        let pose = st.evaluate(s, t);
        if i >= a && i <= frame(recovery_end) {
            turns_local.sample(&pose, i, t);
        }
        let w = s.compute_world_matrices(&pose);
        if let Some(wrist) = &wrist {
            rolls.push(wrist.roll(&w));
        }
        let socket = w[bone];
        let mut tool = weapon;
        let mut offset = prop.map(|pr| pr.local_offset.to_mat4()).or(surface.map(|_| Mat4::IDENTITY));
        if let (Some(tr), Some(pr), Some(raw)) = (track, prop, local) {
            let m = PropTrack::sample_keys(&tr.keys, t)
                .unwrap_or(pr.local_offset)
                .to_mat4();
            offset = Some(m);
            let off = m.w_axis.truncate();
            grip_drift = grip_drift.max(off.distance(*socket0.get_or_insert(off)));
            tool = Some(Weapon {
                tip: m.transform_point3(raw.tip),
                butt: m.transform_point3(raw.butt),
                edge: raw
                    .edge
                    .and_then(|e| m.transform_vector3(e).try_normalize()),
                ..raw
            });
        }
        if let (Some(surface), Some(offset)) = (surface, offset) {
            clearances.push(surface.clearance(socket * offset));
        }
        let pt = tool.map_or(pos(&w, bone), |x| {
            socket.transform_point3(if butt { x.butt } else { x.tip })
        });
        let grip = pos(&w, hand);
        points.push(pt);
        grips.push(grip);
        hips.push(hub.map_or(Vec3::ZERO, |j| pos(&w, j)));
        if let (Some(top), Some(base)) = (head, hub) {
            head_line.push(pos(&w, top) - pos(&w, base));
        }
        if let Some(x) = tool {
            let axis = socket.transform_vector3(x.tip - x.butt).normalize_or_zero();
            let e = x.edge.and_then(|v| {
                socket
                    .transform_vector3(v)
                    .reject_from_normalized(axis)
                    .try_normalize()
            });
            axes.push((axis, e));
        }
        if let Some(l) = limb {
            let j = &l.joints;
            let root = pos(&w, j[0]);
            if !l.stands && j.len() == 3 {
                shoulders.push(root);
            }
            let mid = pos(&w, j[1]);
            let len: f32 = j
                .windows(2)
                .map(|k| pos(&w, k[0]).distance(pos(&w, k[1])))
                .sum();
            radii.push((root.distance(grip), len));
            elbow.push((root - mid).angle_between(grip - mid).to_degrees());
        }
        let mut knees = 0.;
        let mut pair = [landing::Leg::default(); 2];
        let mut count = 0;
        for l in body
            .limbs
            .iter()
            .filter(|l| l.stands && l.joints.len() == 3)
        {
            let j = &l.joints;
            let m = pos(&w, j[1]);
            let upper = m - pos(&w, j[0]);
            let ankle = pos(&w, j[2]);
            let lower = ankle - m;
            let angle = upper.angle_between(lower).to_degrees();
            if count < 2 {
                pair[count] = landing::Leg {
                    bone: j[2],
                    ankle,
                    bend: angle,
                    length: upper.length() + lower.length(),
                };
            }
            knees += angle;
            count += 1;
        }
        if count == 2 && hub.is_some() {
            leg_samples.push(pair);
        }
        if count > 0 {
            bend.push(knees / count as f32)
        }
    }
    let v = speeds(&points, &times);
    let vh = speeds(&grips, &times);
    let vp = speeds(&hips, &times);
    let bound = |t: f32| frame(t).clamp(a, b);
    let (lo, hi) = (bound(hit - 0.25), bound(hit + 0.18333));
    let pk = peak(&v, lo, hi);
    let speed = v[pk].length();
    let moving = speed > 1e-4;
    let mut left = pk;
    let mut right = pk;
    while left > a && v[left - 1].length() >= 0.75 * speed && moving {
        left -= 1
    }
    while right < b && v[right + 1].length() >= 0.75 * speed && moving {
        right += 1
    }
    let width = if moving {
        (right + 1 - left) as f32 / fps
    } else {
        0.
    };
    let prep0 = bound(hit - 0.4);
    let prep1 = bound(hit - 0.2);
    let prep = (prep1 > prep0)
        .then(|| v[prep0..prep1].iter().map(|x| x.length()).sum::<f32>() / (prep1 - prep0) as f32);
    let hand_peak = peak(&vh, a, hi);
    let pelvis_peak = peak(&vp, a, hi);
    let mut findings = vec![];
    let mut flag = |code: &str, i: usize, fix: &str| {
        findings.push(json!({"code":code,"frame":i,"time":times[i],"suggestion":fix}));
    };
    if let Some(i) = turns_local.sudden() {
        flag("rapid_joint_turn",i,"갑자기 빠르게 도는 관절이 있습니다. fastest_joint의 본을 앞뒤 프레임과 비교하고, 반대쪽 팔과 다리도 확인하세요.");
    }
    if !moving {
        flag(
            "stationary",
            h,
            "타격할 본과 소품을 다시 지정하고 손과 무기의 경로를 확인하세요.",
        )
    }
    if moving && prep.is_some_and(|v| v > 0.5 * speed) {
        flag(
            "early_speed",
            prep0,
            "들어가기 전에 손을 당기는 구간을 늘리고 타격 직전에 경로를 모으세요.",
        )
    }
    if width > 0.20 {
        flag(
            "wide_peak",
            pk,
            "묵직한 강타라면 고속 구간을 줄이세요. 일정하게 미는 동작은 그대로 둘 수 있습니다.",
        )
    }
    if moving && (pk == lo || pk == hi) {
        flag(
            "peak_at_boundary",
            pk,
            "최고속도가 측정 경계에 있습니다. 주 타격 시각과 구간을 확인하세요.",
        )
    }
    if pk >= a + 3 {
        let mut high = 0f32;
        for (i, u) in v.iter().enumerate().take(pk).skip(lo) {
            if high > speed * 0.40 && u.length() < high * 0.62 {
                flag("pre_hit_brake",i,"타격 전 감속했습니다. 연타라면 구간을 분리하고, 한 번 베기라면 중간 손 키를 확인하세요.");
                break;
            }
            high = high.max(u.length())
        }
    }
    if hub.is_some() && vp[pelvis_peak].length() > 0.1 && pelvis_peak > pk + frame(0.06) && moving {
        flag(
            "late_support",
            pelvis_peak,
            "몸이 타격 뒤에 이동합니다. 지지발과 골반에서 먼저 힘을 전달하는지 확인하세요.",
        )
    }
    if grip_drift > 0.001 {
        flag(
            "moving_grip",
            h,
            "소품의 손 기준 위치가 바뀝니다. 의도한 미끄러짐인지 확인하세요.",
        )
    }
    let alignment = axes
        .get(pk)
        .filter(|(axis, _)| moving && axis.is_normalized())
        .map(|(axis, _)| v[pk].normalize().dot(*axis) * if butt { -1. } else { 1. });
    if kind == "thrust" && alignment.is_some_and(|x| x < 0.5) {
        flag(
            "off_axis",
            pk,
            "최고속도에서 무기 끝이 옆으로 갑니다. 찌르는 방향과 손잡이 각도를 확인하세요.",
        );
    }
    let mut turns = 0f32;
    let mut max_error: Option<(usize, f32)> = None;
    let mut edge_samples = 0;
    if let Some(x) = weapon.filter(|_| kind != "thrust" && !butt && moving) {
        for i in a..=right {
            let (z, edge) = axes[i];
            if i > a
                && i <= pk
                && v[i].length() > 0.18 * speed
                && z.is_normalized()
                && axes[i - 1].0.is_normalized()
            {
                if let (Some(e), Some(prev)) = (edge, axes[i - 1].1) {
                    let transported = glam::Quat::from_rotation_arc(axes[i - 1].0, z) * prev;
                    turns += transported.angle_between(e).to_degrees();
                }
            }
            if i >= left {
                let tool = Weapon {
                    tip: z,
                    butt: Vec3::ZERO,
                    edge,
                    ..x
                };
                if let Some((err, _)) = tool.edge_hit(glam::Quat::IDENTITY, v[i], mode) {
                    edge_samples += 1;
                    if max_error.is_none_or(|(_, u)| u < err) {
                        max_error = Some((i, err))
                    }
                }
            }
        }
        if let Some((i, err)) = max_error.filter(|(_, e)| *e >= 45.) {
            flag(
                if err >= 135. {
                    "back_edge"
                } else {
                    "flat_edge"
                },
                i,
                "당기는 구간에서 날을 미리 맞추고 앞날 축과 양날 설정도 확인하세요.",
            )
        }
        if turns > 75. {
            flag(
                "axial_roll",
                pk,
                "휘두르는 동안 자루가 많이 돌아갑니다. 손목 회전을 준비 구간으로 옮기세요.",
            )
        }
    }
    let recover = frame(recovery);
    let last_check = frame(recovery_end);
    // Use the baked hand, not a planned wrist angle. A stable shaft can
    // still mask a full hand turn between the load and recovery.
    let wrist_roll = (!rolls.is_empty()).then(|| {
        let span = &rolls[a..=last_check];
        let (frame, max, range, step) = crate::compose::roll_summary(span);
        let step30 = step * fps / 30.;
        // Do not silently correct an inherited pose. An interval with an
        // independent over-rotation or jump must still raise wrist_roll.
        let from_start = rolls[0].abs() > 75.
            && max <= rolls[0].abs() + 0.1
            && (a + frame == 0 || (last_check == last && frame + a == last
                && (rolls[last] - rolls[0]).abs() < 0.1))
            && range <= 110. && step30 <= 28.;
        if from_start {
            flag("wrist_at_start", a+frame, "시작 자세에서 이미 손이 비틀려 있습니다. 원본을 보존하고 필요할 때 별도 준비 자세에서 쥐는 방향을 확인하세요.");
        } else if max > 75. || range > 110. || step30 > 28. {
            flag("wrist_roll", a+frame, "손과 아래팔이 지나치게 비틀립니다. 쥐는 각도, 팔꿈치 방향과 회수 경로를 함께 확인하세요.");
        }
        json!({"peak_frame":a+frame, "peak_abs_deg":max, "span_deg":range,
            "start_deg":rolls[0], "end_deg":rolls[last], "peak_from_start":from_start,
            "max_step_30fps_deg":step30, "start_frame":a,"end_frame":last_check})
    });
    let clearance = surface.map(|surface| {
        let low = (a..=last_check)
            .min_by(|&i, &j| clearances[i].total_cmp(&clearances[j]))
            .unwrap_or(a);
        if clearances[low] * crate::anatomy::physical_metres_per_unit(s) < -0.005 {
            flag("prop_below_floor", low, "무기 메시가 추정 지면보다 낮습니다. 표시된 프레임에서 실제 바닥 높이와 날·자루 방향을 확인하세요.");
        }
        json!({"floor_y":surface.floor, "min":clearances[low], "at_hit":clearances[h],
            "frame":low,"time":times[low], "method":"rigid vertices, character rest bounds"})
    });
    let recovery_peak = peak(&v, recover, last_check);
    let recovery_ratio =
        (moving && last_check > recover).then(|| v[recovery_peak].length() / speed);
    if recovery_ratio.is_some_and(|ratio| ratio > 1.05) {
        flag("faster_recovery",recovery_peak,"되돌릴 때 더 빠릅니다. 다음 공격이라면 복귀 구간을 줄이고, 한 번 치는 동작이면 손과 무기 끝의 복귀 경로를 넓게 나누세요.");
    }
    let bursts: Vec<usize> = if bend.len() == times.len() {
        extension_bursts(&bend[recover..=frame(recovery_end)], fps)
            .into_iter()
            .map(|i| recover + i)
            .collect()
    } else {
        vec![]
    };
    let support = landing::distinguish(&bursts, &leg_samples, &hips, fps);
    if let Some(&second) = support.peaks.get(1) {
        flag(
            "second_rise",
            second,
            "복귀 도중 다시 일어납니다. 마지막 발 디딤 이후의 골반 높이와 무릎을 함께 확인하세요.",
        )
    }
    if limb.is_some_and(|l| !l.stands && l.joints.len() == 3) {
        if let Some(i) = (a + 1..=b).find(|&i| {
            let dt = (times[i] - times[i - 1]) as f32;
            dt > 0. && (elbow[i] - elbow[i - 1]).abs() > ELBOW_JUMP_DEG_S * dt
        }) {
            flag(
                "elbow_jump",
                i,
                "팔꿈치 각도가 급변합니다. 어깨 도달 거리와 굽힘 방향을 옆에서 확인하세요.",
            )
        }
    }
    // Keep the direction fixed to the beginning of this beat. A turning
    // pelvis must not turn the measuring axes along with the blade.
    let facing = crate::pose_tools::character_forward(s, &st.evaluate(s, times[a]));
    let right_axis = facing.cross(Vec3::Y);
    let axes_of = |delta: Vec3| [delta.dot(right_axis), delta.y, delta.dot(facing)];
    let follow = bound(hit + 0.15);
    let ready = bound(hit - 0.35);
    let entry = bound(hit - 0.08333);
    let path = [ready, entry, h, follow].map(|i| {
        json!({
            "frame":i, "time":times[i], "point_from_start":axes_of(points[i]-points[ready]),
            "point_from_hub":hub.map(|_|axes_of(points[i]-hips[i])),
            "hub_shift":hub.map(|_|axes_of(hips[i]-hips[ready]))
        })
    });
    // Follow the same material point across the catch, independent of
    // when the hand peaks. End bounds keep a second beat out of this one.
    let coast = bound(hit + 5. / 60.);
    let stop = bound(hit + 0.35);
    let exit = (moving && stop > coast).then(|| {
        let travel = (coast..stop)
            .map(|i| points[i].distance(points[i + 1]))
            .sum::<f32>();
        let quiet = (coast..stop)
            .filter(|&i| v[i].length() < speed * 0.05)
            .map(|i| times[i + 1] - times[i])
            .sum::<f64>();
        json!({"from_frame":coast,"until_frame":stop,"path_m":travel,
               "duration_s":times[stop]-times[coast],"below_five_percent_s":quiet,
               "side_m":hub.map(|_|(points[follow]-hips[follow]).dot(right_axis)),
               "side_frame":follow})
    });
    let shift = axes_of(points[follow] - points[entry]);
    if kind == "sweep" && moving && shift[1].abs() > 0.5 * shift[0].abs() && shift[1].abs() > 0.12 {
        flag("steep_sweep",follow,"가로로 베려면 지나간 뒤의 무기 끝 높이와 손이 몸 반대쪽까지 뻗는지 확인하세요. 의도한 사선은 유지하세요.");
    }
    let at = |i: usize| json!({"frame":i,"time":times[i]});
    let shoulder_peak = if shoulders.len() == times.len() {
        let vel = speeds(&shoulders, &times);
        let j = peak(&vel, a, hi);
        (vel[j].length() > 1e-4).then(|| at(j))
    } else {
        None
    };
    let mut shots = vec![a, ready, entry, left, pk, h, right, follow, b];
    // A sharp swing and an early stop of the body are independent. Report
    // both. The measurement makes no judgement about a deliberately light
    // strike, and never equates a pelvic landmark with centre of mass.
    let settle = hub.map(|_| {
        let low = (h..=b)
            .min_by(|&i, &j| hips[i].y.total_cmp(&hips[j].y))
            .unwrap_or(h);
        shots.push(low);
        let incline = |i: usize| {
            head_line
                .get(i)
                .filter(|v| v.length_squared() > 1e-8)
                .map(|v| v.dot(facing).atan2(v.y).to_degrees())
        };
        json!({
            "lowest":at(low),"frames_after_hit":low-h,"at_window_end":low==b,
            "drop_after_hit":hips[h].y-hips[low].y,
            "forward_after_hit":(hips[low]-hips[h]).dot(facing),
            "lean_at_hit_deg":incline(h),"lean_at_lowest_deg":incline(low)
        })
    });
    shots.extend(
        findings
            .iter()
            .filter_map(|r| r["frame"].as_u64().map(|n| n as usize)),
    );
    shots.sort_unstable();
    shots.dedup();
    // Measure the linked hand even when a long implement amplifies tip speed.
    // A missing hand, pelvis or humanoid leg makes this comparison undefined.
    let delivery =
        if body.four_legged || hub.is_none() || shoulders.len() != times.len() || hand != bone {
            None
        } else {
            delivery::leg_scale(s, hand).and_then(|leg| {
                delivery::Take {
                    times: &times,
                    hand: &grips,
                    hips: &hips,
                    elbow: &elbow,
                    leg,
                }
                .measure(a, h, frame(recovery_end))
            })
        };
    let travel = (a..=h)
        .map(|i| (points[i] - hips[i]).distance(points[h] - hips[h]))
        .fold(0f32, f32::max);
    let mut result = json!({
        "kind":kind,"fps":fps,"clip":clip,"bone":s.bones[bone].name,"prop":ix,"reference":reference.reference,
        "path":path,"axes_at":at(a),"path_axes":["right","up","forward"],"hit":at(h),"peak":moving.then(||at(pk)),"peak_speed":speed,"prep_mean":prep,
        "prep_to_peak":prep.filter(|_|moving).map(|x|x/speed),"fast_seconds":width,
        "hand_peak":(vh[hand_peak].length()>1e-4).then(||at(hand_peak)),
        "shoulder_peak":shoulder_peak, "wrist_roll":wrist_roll, "fastest_joint":turns_local.reading(s,&times,fps),
        "recovery_to_peak":recovery_ratio,"recovery_peak":recovery_ratio.map(|_|at(recovery_peak)),
        "support_lead_frames":(hub.is_some() && moving && vp[pelvis_peak].length()>1e-4).then(||pk as i32 - pelvis_peak as i32),
        "settle":settle,
        "hub_drop":hub.map(|_|hips[ready].y-hips[h..=b].iter().map(|v|v.y).fold(f32::INFINITY,f32::min)),
        "pelvis_peak":(hub.is_some()&&vp[pelvis_peak].length()>1e-4).then(||at(pelvis_peak)),
        "reach_fraction_at_hit":radii.get(h).filter(|r|r.1>1e-5).map(|(x,l)|x/l),
        "bend_angle_at_hit_deg":elbow.get(h),"load_distance_relative_to_hub":hub.map(|_|travel),
        "shaft_alignment_at_peak":alignment,"axial_turn_deg":(edge_samples>0).then_some(turns),"edge_samples":edge_samples,"worst_edge_deg":max_error.map(|v|v.1),
        "grip_translation":grip_drift,"support_joints_measured":!bend.is_empty(),"extension_peak_frames":bursts,
        "recovery_support":{"rise_frames":support.peaks,"landings":support.landings},
        "articulated_prop":articulated, "prop_clearance":clearance,
        "findings":findings,"capture_times":shots.into_iter().map(|i|times[i]).collect::<Vec<_>>(),
        "units":"model units and seconds, frames start at 0; null = not measured"
    });
    if let Some(view) = view {
        result["visibility"] = view.check(session, clip, bone, ix, &times, [a, h, b]);
    }
    result["follow_through"] = json!(exit);
    result["delivery"] = json!(delivery);
    if target.is_some() {
        result["surface_contact"] = json!(surface_contact);
    }
    result["speed_at_hit"] = json!(v[h].length());
    result["speed_fraction_at_hit"] = json!(moving.then(|| v[h].length() / speed));
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn grip_transitions_have_separate_limits_and_require_a_coupled_arm() {
        let mut spec = json!({"kind":"impact","hit_time":0.6,"coupled_grip":true});
        assert_eq!(
            Rhythm::read(&spec, 0.8).unwrap().unwrap().grip_blend_s,
            None
        );
        spec["grip_blend_s"] = json!([0.25, 0.08]);
        assert_eq!(
            Rhythm::read(&spec, 0.8).unwrap().unwrap().grip_blend_s,
            Some([0.25, 0.08])
        );
        for invalid in [
            json!([0.15]),
            json!([0.12, 0.22]),
            json!([0.251, 0.11]),
            json!([0.049, 0.11]),
            json!([0.09, "0.14"]),
            json!(null),
        ] {
            spec["grip_blend_s"] = invalid;
            assert!(Rhythm::read(&spec, 0.8).is_err());
        }
        spec["grip_blend_s"] = json!([0.1, 0.1]);
        spec["coupled_grip"] = json!(false);
        assert!(Rhythm::read(&spec, 0.8).is_err());
    }
    #[test]
    fn rhythm_keeps_contact_and_time_advances_even_in_short_windows() {
        for kind in ["sweep", "impact", "thrust"] {
            for hit in [0.2, 0.4, 0.97, 1.8] {
                for acceleration in [0., 0.38, 1.] {
                    let r = Rhythm::read(
                        &json!({"kind":kind,"hit_time":hit,"strength":1.,"acceleration":acceleration}),
                        2.,
                    ).unwrap().unwrap();
                    for anchor in [0., hit, 2.] {
                        assert_eq!(r.sample(anchor), anchor);
                        assert_eq!(r.delivery_time(anchor, 0.52), anchor);
                    }
                    for i in 1..=2000 {
                        let t = i as f32 / 1000.;
                        assert!(r.sample(t) > r.sample(t - 0.001));
                        assert!(r.delivery_time(t, 1.) > r.delivery_time(t - 0.001, 1.));
                        if acceleration == 0. || t < hit - 0.38 || t > hit + 0.32 {
                            assert_eq!(r.delivery_time(t, 1.), t);
                        }
                    }
                    assert!(r.sample(hit - 0.08) < hit - 0.08);
                }
            }
        }
        for bad in [json!(-0.01), json!(1.01), json!("off")] {
            let spec = json!({"kind":"sweep","hit_time":1.,"acceleration":bad});
            assert!(Rhythm::read(&spec, 2.).is_err());
        }
        assert!(Rhythm::read(&json!({"kind":"impact","hit_time":2.0}), 2.).is_err());
        assert!(Rhythm::read(&json!({"kind":"unknown","hit_time":1.0}), 2.).is_err());
        assert!(Rhythm::read(&json!({"kind":"sweep","hit_time":1,"strength":1.1}), 2.).is_err());
    }
    #[test]
    fn wrist_relief_respects_contact_and_authored_boundaries() {
        let r = Rhythm::read(&json!({"kind":"sweep","hit_time":1.0}), 2.)
            .unwrap()
            .unwrap();
        let q = glam::Quat::from_rotation_z(1.);
        for t in [0., 1., 2.] {
            assert!(r
                .wrist(q, Vec3::X, Vec3::X, true, t, 2.)
                .abs_diff_eq(q, 1e-6));
        }
        for (edge, t) in [(true, 1.6), (false, 1.)] {
            let a = r.wrist(q, Vec3::X, Vec3::X, edge, t, 2.) * Vec3::X;
            assert!(a.angle_between(Vec3::X).to_degrees() <= 19.01);
        }
        assert!(Rhythm::read(
            &json!({"kind":"impact","hit_time":1.,"stabilize_wrist":0}),
            2.
        )
        .is_err());
    }
    #[test]
    fn extension_bursts_use_seconds_not_frame_count() {
        for fps in [30., 60., 120.] {
            let rise = |t: f32| (1. + (20. * t).tanh()) * 10.;
            for (expected, second) in [(1, 0.), (2, 1.)] {
                let bend: Vec<_> = (0..fps as usize)
                    .map(|i| {
                        let t = i as f32 / fps;
                        72. - rise(t - 0.24) - second * rise(t - 0.76)
                    })
                    .collect();
                assert_eq!(extension_bursts(&bend, fps).len(), expected);
            }
        }
    }
}
