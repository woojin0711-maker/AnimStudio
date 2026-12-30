//! FK-only editing suggestions. No production scores or approvals are read or written.
use super::{motion_samples, AnimSession, HeldWeapon};
use crate::{layer::Marker, motion_ops::bone_for_role, read_body, LayerStack, Skeleton};
use glam::{Mat4, Vec3};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashSet;

pub const WARNING: &str =
    "초안이므로 연타·지연 공격·실제 판정은 육안과 게임 엔진 테스트로 조정하세요";
const HZ: f64 = 60.;
const HIGH: f32 = 0.43;

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Timing {
    pub attack: f64,
    pub attack_duration: f64,
    pub parry: f64,
    pub parry_duration: f64,
    pub footstep: f64,
    pub swing: f64,
    pub strike: f64,
    pub voice: f64,
    pub lock: f64,
    pub retrack: f64,
    pub combo: f64,
    pub dodge: f64,
    pub movement: f64,
}
impl Default for Timing {
    fn default() -> Self {
        Self {
            attack: -66.7,
            attack_duration: 133.3,
            parry: -66.7,
            parry_duration: 33.3,
            footstep: -33.3,
            swing: -66.7,
            strike: 33.3,
            voice: -133.3,
            lock: 0.,
            retrack: 166.7,
            combo: 500.,
            dodge: 1200.,
            movement: 1200.,
        }
    }
}
impl Timing {
    pub fn heavy() -> Self {
        Self {
            parry_duration: 66.7,
            voice: -166.7,
            retrack: 400.,
            combo: 483.,
            dodge: 1233.,
            movement: 1233.,
            ..Self::default()
        }
    }
    fn parse(params: &Value) -> Result<(&str, Self), String> {
        let name = match params.get("preset") {
            None => "fast_pressure",
            Some(v) => v.as_str().ok_or("preset은 문자열이어야 합니다.")?,
        };
        if name != "custom" && params.get("offsets_ms").is_some() {
            return Err("offsets_ms는 custom에서만 지정하세요.".into());
        }
        let timing = match name {
            "fast_pressure" => Self::default(),
            "heavy_deliberate" => Self::heavy(),
            "custom" => {
                let opts = params.get("offsets_ms").cloned().unwrap_or(json!({}));
                if !opts.is_object() {
                    return Err("offsets_ms는 객체여야 합니다.".into());
                }
                serde_json::from_value(opts).map_err(|e| format!("offsets_ms: {e}"))?
            }
            _ => {
                return Err(
                    "preset: fast_pressure, heavy_deliberate, custom 중 하나를 고르세요.".into(),
                )
            }
        };
        for (key, value) in json!(timing).as_object().unwrap() {
            let min = if key.ends_with("_duration") {
                1.
            } else {
                -5000.
            };
            if !value.as_f64().is_some_and(|v| (min..=5000.).contains(&v)) {
                return Err(format!("{key}: {min}~5000 ms 범위로 지정하세요."));
            }
        }
        Ok((name, timing))
    }
}

#[derive(Default)]
struct Signal {
    speeds: Vec<f32>,
    bones: Vec<Option<usize>>,
}
impl Signal {
    fn push(&mut self, speed: f32, bone: Option<usize>) {
        self.speeds.push(speed);
        self.bones.push(bone)
    }
    fn maximum(&self) -> f32 {
        self.speeds.iter().copied().fold(0., f32::max)
    }
    // Local maxima must be separated by a real deceleration. Merge shoulders into the stronger peak.
    fn peaks(&self) -> Vec<usize> {
        let v = &self.speeds;
        let max = self.maximum();
        let mut peaks: Vec<usize> = Vec::new();
        if max < 0.05 || !v[1..].iter().any(|&speed| speed < max * 0.9) {
            return peaks;
        }
        for i in 1..v.len().saturating_sub(1) {
            if v[i] < HIGH * max || v[i] <= v[i - 1] || v[i] < v[i + 1] {
                continue;
            }
            if let Some(last) = peaks.last_mut() {
                // Two attacks need 200 ms of separation and a valley out of the high-speed phase.
                if i - *last < 12 || !v[*last..i].iter().any(|x| *x <= HIGH * max) {
                    if v[i] > v[*last] {
                        *last = i
                    }
                    continue;
                }
            }
            peaks.push(i);
        }
        peaks
    }
    fn sustained_steps(
        &self,
        repeated_steps: bool,
        fastest_foot: f32,
        repeating_paw: bool,
    ) -> bool {
        let max = self.maximum();
        let mean = self.speeds.iter().sum::<f32>() / self.speeds.len() as f32;
        (repeating_paw || (repeated_steps && max < 0.8 * fastest_foot)) && mean > 0.35 * max
    }
    fn rhythm(&self) -> Value {
        let v = &self.speeds;
        let Some((i, &max)) = v
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(b.1))
            .filter(|(_, v)| **v >= 0.05)
        else {
            return Value::Null;
        };
        let mut first = i;
        let mut last = i;
        while first > 1 && v[first - 1] >= HIGH * max {
            first -= 1
        }
        while last + 1 < v.len() && v[last + 1] >= HIGH * max {
            last += 1
        }
        let n = (v.len() - 1) as f64;
        let high = (last - first + 1) as f64;
        json!({"preparation_ratio":(first-1) as f64/n,"high_speed_ratio":high/n,"recovery_ratio":(v.len()-1-last) as f64/n,"high_speed_ms":high*1000./HZ,"threshold_ratio":0.43})
    }
}

fn contacts(y: &[f32]) -> Vec<usize> {
    let mut sorted = y.to_vec();
    sorted.sort_by(f32::total_cmp);
    let floor = sorted[(y.len() - 1) / 20] + 0.05;
    let mut planted = y[0] <= floor;
    let mut run = 0;
    let mut entries = Vec::new();
    for i in 1..y.len() {
        if y[i] > floor {
            planted = false;
            run = 0;
        } else if !planted {
            if (y[i] - y[i - 1]).abs() * HZ as f32 > 0.45 {
                run = 0;
                continue;
            }
            run += 1;
            if run == 2 {
                entries.push(i - 1);
                planted = true;
            }
        }
    }
    entries
}

fn effectors(s: &Skeleton) -> (Vec<usize>, Vec<usize>) {
    let body = read_body(s);
    let mut feet: Vec<_> = body.feet().map(|l| l.end()).collect();
    let mut hands = Vec::new();
    for side in ["L", "R"] {
        feet.extend(bone_for_role(s, &format!("Foot_{side}")));
        hands.extend(bone_for_role(s, &format!("Hand_{side}")));
    }
    for (i, b) in s.bones.iter().enumerate() {
        let name = b.name.to_lowercase();
        let has = |words: &[&str]| words.iter().any(|w| name.contains(w));
        if has(&["ik_", "_ik", "twist", "helper", "socket", "end_"]) {
            continue;
        }
        let foot = has(&["foot", "ankle", "paw", "hoof", "발목"]);
        if foot || has(&["toe", "ball_", "발가락"]) {
            feet.push(i)
        }
        if has(&["hand", "wrist", "forepaw", "앞발"]) || (foot && has(&["front", "fore"])) {
            hands.push(i)
        }
    }
    // Prefer the foot over its toe chain; retain independent toes on toe-only rigs.
    feet.sort_unstable();
    feet.dedup();
    let all = feet.clone();
    feet.retain(|&i| {
        !all.iter()
            .any(|&j| i != j && crate::anatomy::under(s, i, j))
    });
    if body.four_legged {
        hands.extend(
            body.feet()
                .filter(|l| {
                    matches!(
                        l.part,
                        crate::BodyPartGroup::LeftArm | crate::BodyPartGroup::RightArm
                    )
                })
                .map(|l| l.end()),
        )
    }
    hands.sort_unstable();
    hands.dedup();
    (hands, feet)
}

struct Samples {
    signals: [Signal; 4],
    feet: Vec<(usize, Vec<f32>)>,
    fastest_foot: f32,
}

fn sample(
    s: &Skeleton,
    st: &LayerStack,
    props: &[HeldWeapon<'_>],
    weapons: &[usize],
) -> Result<Samples, String> {
    let (hands, feet) = effectors(s);
    let n = (st.duration() * HZ + 1e-5).floor() as usize;
    if n > 108000 || n.saturating_mul(s.bones.len()) > 30_000_000 {
        return Err("클립이 너무 깁니다. 구간을 나누어 검사하세요.".into());
    }
    let mut result = Samples {
        signals: Default::default(),
        fastest_foot: 0.,
        feet: feet.into_iter().map(|b| (b, Vec::new())).collect(),
    };
    let unit = crate::anatomy::physical_metres_per_unit(s);
    let mut prev: Vec<Mat4> = Vec::new();
    let mut prev_tips: Vec<Vec3> = Vec::new();
    for i in 0..=n {
        let t = i as f64 / HZ;
        let world = s.compute_world_matrices(&st.evaluate(s, t));
        let tips: Vec<_> = props.iter().map(|p| p.at(&world, t)[0]).collect();
        if world.iter().any(|m| !m.is_finite()) || tips.iter().any(|p| !p.is_finite()) {
            return Err("본이나 소품의 위치를 계산할 수 없습니다.".into());
        }
        for (b, y) in &mut result.feet {
            y.push(world[*b].w_axis.y * unit)
        }
        if i == 0 {
            for sig in &mut result.signals {
                sig.push(0., None)
            }
        } else {
            let linear = |b: usize| {
                (world[b].w_axis - prev[b].w_axis).truncate().length() * unit * HZ as f32
            };
            for (bone, _) in &result.feet {
                result.fastest_foot = result.fastest_foot.max(linear(*bone));
            }
            let strongest = |bones: &[usize]| {
                bones
                    .iter()
                    .map(|&b| (linear(b), Some(b)))
                    .max_by(|a, b| a.0.total_cmp(&b.0))
                    .unwrap_or_default()
            };
            let tip = tips
                .iter()
                .zip(&prev_tips)
                .zip(props)
                .map(|((a, b), p)| (a.distance(*b) * unit * HZ as f32, Some(p.prop.socket_bone)))
                .max_by(|a, b| a.0.total_cmp(&b.0))
                .unwrap_or_default();
            // Convert angular velocity to equivalent speed at a 25 cm radius.
            let mut energy = 0.;
            for b in 0..world.len() {
                let angular = |m: Mat4| m.to_scale_rotation_translation().1.normalize();
                let a = angular(world[b]);
                let z = angular(prev[b]);
                let angle = if a.is_finite() && z.is_finite() {
                    (a * z.inverse()).to_scaled_axis().length()
                } else {
                    0.
                };
                energy += linear(b).powi(2) + (angle * HZ as f32 * 0.25).powi(2);
            }
            let rms = (energy / world.len().max(1) as f32).sqrt();
            for (sig, (v, b)) in result.signals.iter_mut().zip([
                tip,
                strongest(weapons),
                strongest(&hands),
                (rms, None),
            ]) {
                if !v.is_finite() {
                    return Err("속력을 계산할 수 없습니다.".into());
                }
                sig.push(v, b)
            }
        }
        prev = world;
        prev_tips = tips;
    }
    Ok(result)
}

struct Events {
    fps: f64,
    last: i64,
    occupied: HashSet<(String, i64)>,
    markers: Vec<Marker>,
    rows: Vec<Value>,
}
impl Events {
    fn new(st: &LayerStack, fps: f64) -> Self {
        let mut out = Self {
            fps,
            last: (st.duration() * fps + 1e-5).floor() as i64,
            occupied: HashSet::new(),
            markers: vec![],
            rows: vec![],
        };
        for m in st.markers.iter().filter(|m| !m.auto_draft) {
            out.occupied
                .insert((m.name.clone(), (m.time * fps).round() as i64));
            out.add(m.clone(), "manual", None, m.time, 0.);
        }
        out
    }
    fn add(&mut self, m: Marker, category: &str, bone: Option<&str>, anchor: f64, offset: f64) {
        let end = m.end_time.unwrap_or(m.time);
        self.rows.push(json!({
            "name":m.name, "category":category,
            "kind":if m.end_time.is_some(){"state"}else{"instant"},
            "start_time_s":m.time, "end_time_s":end, "duration_s":end-m.time, "fps":self.fps,
            "start_frame":(m.time*self.fps).round() as i64, "end_frame":(end*self.fps).round() as i64,
            "source_bone":bone, "anchor_time_s":anchor, "offset_ms":offset,
            "source":if m.auto_draft{"auto_draft"}else{"manual"}, "draft":m.auto_draft
        }));
        self.markers.push(m)
    }
    fn event(
        &mut self,
        name: &str,
        category: &str,
        bone: Option<&str>,
        anchor: f64,
        offset: f64,
        duration: f64,
    ) {
        let start = ((anchor + offset / 1000.) * self.fps).round() as i64;
        if start > self.last {
            return;
        }
        let start = start.max(0);
        if duration > 0. && start == self.last {
            return;
        }
        if !self.occupied.insert((name.to_owned(), start)) {
            return;
        }
        let end_time = (duration > 0.).then(|| {
            ((start + (duration * self.fps / 1000.).round().max(1.) as i64).min(self.last)) as f64
                / self.fps
        });
        self.add(
            Marker {
                auto_draft: true,
                name: name.into(),
                time: start as f64 / self.fps,
                end_time,
            },
            category,
            bone,
            anchor,
            offset,
        );
    }
    fn attack(&mut self, peak: f64, bone: Option<&str>, t: Timing) {
        let start = ((peak + t.attack / 1000.) * self.fps).round().max(0.) / self.fps;
        if start * self.fps >= self.last as f64 - 1e-6 {
            return;
        }
        self.event(
            "AttackWindow",
            "attack",
            bone,
            peak,
            t.attack,
            t.attack_duration,
        );
        self.event(
            "ParryWindow",
            "parry",
            bone,
            start,
            t.parry,
            t.parry_duration,
        );
        for (name, category, offset) in [
            ("Swing", "sound", t.swing),
            ("StrikeSound", "sound", t.strike),
            ("Voice", "sound", t.voice),
            ("LockFacing", "tracking", t.lock),
            ("Retrack", "tracking", t.retrack),
            ("ComboCancel", "cancel", t.combo),
            ("DodgeCancel", "cancel", t.dodge),
            ("MoveCancel", "cancel", t.movement),
        ] {
            self.event(name, category, bone, start, offset, 0.);
        }
    }
}

impl AnimSession {
    pub(super) fn export_notify_draft(&mut self, p: &Value) -> Result<Value, String> {
        let (preset, timing) = Timing::parse(p)?;
        for (key, valid) in [
            ("apply_to_clip", p["apply_to_clip"].is_boolean()),
            ("clear_auto_draft", p["clear_auto_draft"].is_boolean()),
            (
                "target_fps",
                p["target_fps"]
                    .as_f64()
                    .is_some_and(|v| (1.0..=240.).contains(&v)),
            ),
            ("path", p["path"].is_string()),
            ("clips", p["clips"].is_array()),
        ] {
            if p.get(key).is_some() && !valid {
                return Err(format!("{key} 값을 확인하세요."));
            }
        }
        let apply = p["apply_to_clip"] == true;
        let clear = p["clear_auto_draft"] == true;
        if clear && !apply {
            return Err("초안 정리는 apply_to_clip:true가 필요합니다.".into());
        }
        if apply && p.get("path").is_some() {
            return Err("클립 반영과 파일 저장은 따로 실행하세요.".into());
        }
        let chosen = if apply && p.get("clips").is_none() {
            vec![self.active_stack.ok_or("활성 클립이 없습니다.")?]
        } else {
            self.chosen_clips(p)?
        };
        if chosen.is_empty() {
            return Err("클립이 없습니다.".into());
        }
        if apply && (chosen.len() != 1 || Some(chosen[0]) != self.active_stack) {
            return Err("반영할 때는 활성 클립 하나만 고르세요.".into());
        }
        let model = self.model.as_ref().ok_or("모델을 먼저 여세요.")?;
        let s = &model.skeleton;
        let mut weapons = motion_samples::weapon_bones(model);
        weapons.extend(
            s.bones
                .iter()
                .enumerate()
                .filter(|(_, b)| {
                    let lower = b.name.to_lowercase();
                    [
                        "weapon", "wpn", "sword", "blade", "spear", "axe", "sabre", "무기",
                        "hammer", "mace", "staff", "dagger", "lance", "halberd", "club", "scythe",
                    ]
                    .iter()
                    .any(|k| lower.contains(k))
                })
                .map(|(b, _)| b),
        );
        weapons.sort_unstable();
        weapons.dedup();
        let mut clips = Vec::new();
        let mut replacement = None;
        for index in chosen {
            let st = self.stacks.get(index).ok_or("선택한 클립이 없습니다.")?;
            let fps = p["target_fps"].as_f64().unwrap_or_else(|| {
                if st.base.fps.is_finite() && st.base.fps >= 1. {
                    st.base.fps as f64
                } else {
                    HZ
                }
            });
            let mut out = Events::new(st, fps);
            let mut notes = Vec::new();
            let mut peaks = vec![];
            let mut rhythm = Value::Null;
            let mut source = "none";
            if !clear {
                let mut props = vec![];
                for (i, prop) in self.props.iter().enumerate().filter(|(_, p)| p.visible) {
                    if prop.socket_bone >= s.bones.len() {
                        notes.push(format!("소품 {i}의 부착 본이 없습니다."));
                        continue;
                    }
                    match self.held(i) {
                        Ok(mut held) => {
                            held.track = prop
                                .tracks
                                .iter()
                                .find(|t| t.clip == index && t.bone.is_none());
                            props.push(held)
                        }
                        Err(e) => notes.push(format!("소품 {i} 끝점 생략: {e}")),
                    }
                }
                let samples = sample(s, st, &props, &weapons)?;
                let landings: Vec<_> = samples
                    .feet
                    .iter()
                    .map(|(b, y)| (*b, contacts(y)))
                    .collect();
                let repeated_steps = landings.iter().filter(|(_, x)| x.len() >= 2).count() >= 2;
                for (signal, kind) in
                    samples
                        .signals
                        .iter()
                        .zip(["prop_tip", "weapon_bone", "extremity", "body_rms"])
                {
                    let found = signal.peaks();
                    if found.is_empty() {
                        continue;
                    }
                    source = kind;
                    rhythm = signal.rhythm();
                    // A sustained arm swing below the speed of repeatedly stepping feet
                    // is weak evidence for an attack. Keep the rhythm and the footsteps.
                    // A forepaw can itself be the fastest foot. Never apply this exception
                    // to a prop tip or weapon bone, even when attached to a paw.
                    let repeating_paw = kind == "extremity"
                        && found
                            .iter()
                            .copied()
                            .max_by(|&a, &b| signal.speeds[a].total_cmp(&signal.speeds[b]))
                            .and_then(|i| signal.bones[i])
                            .is_some_and(|bone| {
                                landings.iter().any(|(b, entries)| {
                                    *b == bone
                                        && (entries.len() >= 2
                                            || (repeated_steps && found.len() > 1))
                                })
                            });
                    if signal.sustained_steps(repeated_steps, samples.fastest_foot, repeating_paw) {
                        notes.push(
                            "반복해서 발을 디디는 움직임이어서 공격 표시는 생략했습니다.".into(),
                        );
                        break;
                    }
                    for i in found {
                        let bone = signal.bones[i].map(|b| s.bones[b].name.as_str());
                        peaks.push(json!({"frame_60":i,"time_s":i as f64/HZ,"source_bone":bone,"speed_m_s":signal.speeds[i]}));
                        out.attack(i as f64 / HZ, bone, timing);
                    }
                    break;
                }
                if peaks.is_empty() {
                    notes.push("뚜렷한 공격 피크를 찾지 못했습니다.".into())
                }
                if samples.feet.is_empty() {
                    notes.push("발 본을 찾지 못했습니다.".into())
                }
                for (b, entries) in landings {
                    let bone = &s.bones[b].name;
                    for i in entries {
                        out.event(
                            &format!("Footstep_{bone}"),
                            "footstep",
                            Some(bone),
                            i as f64 / HZ,
                            timing.footstep,
                            0.,
                        )
                    }
                }
            }
            out.rows.sort_by(|a, b| {
                a["start_time_s"]
                    .as_f64()
                    .partial_cmp(&b["start_time_s"].as_f64())
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
            clips.push(json!({"clip":st.base.name,"index":index,"duration":st.duration(),"fps":fps,"signal":source,"peaks":peaks,"rhythm":rhythm,"notes":notes,"notifies":out.rows}));
            if apply {
                out.markers.sort_by(|a, b| a.time.total_cmp(&b.time));
                if out.markers != st.markers {
                    replacement = Some((index, out.markers))
                }
            }
        }
        let changed = replacement.is_some();
        if let Some((i, markers)) = replacement {
            self.record_history("MCP Notify draft");
            self.stacks[i].markers = markers;
        }
        let result = json!({"generator":"AnimStudio","format":"AnimNotifyDraft_v1","draft":true,"warning":WARNING,"analysis_fps":HZ,
 "preset":preset,"offsets_ms":timing,"clips":clips,"changed":changed});
        if let Some(path) = p["path"].as_str() {
            let text = serde_json::to_string_pretty(&result).map_err(|e| e.to_string())?;
            std::fs::write(path, &text).map_err(|e| e.to_string())?;
            return Ok(json!({"exported":path,"bytes":text.len(),"draft":true,"warning":WARNING}));
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn two_stable_frames_exclude_initial_contact() {
        assert_eq!(contacts(&[0., 0., 0.1, 0., 0., 0., 0.1, 0., 0.]), vec![4]);
    }
    #[test]
    fn sustained_arm_swing_needs_repeated_faster_steps_to_suppress_attacks() {
        let mut sig = Signal {
            speeds: vec![0., 1., 1., 1., 1., 1.],
            bones: vec![],
        };
        assert!(sig.peaks().is_empty());
        sig.speeds[3] = 2.;
        assert!(sig.sustained_steps(true, 4., false));
        assert!(!sig.sustained_steps(false, 4., false));
        assert!(!sig.sustained_steps(true, 1., false));
    }
    #[test]
    fn speed_jitter_never_rearms_a_planted_foot() {
        let y = [
            0., 0.02, 0.02, 0.02, 0.12, 0., 0., 0., 0.02, 0.02, 0.02, 0.12, 0., 0., 0.,
        ];
        assert_eq!(contacts(&y), vec![6, 13]);
    }
    #[test]
    fn strikes_require_both_a_valley_and_twelve_frames() {
        let mut sig = Signal {
            speeds: vec![0.65; 16],
            bones: vec![],
        };
        sig.speeds[0] = 0.;
        sig.speeds[1] = 0.94;
        sig.speeds[13] = 1.;
        assert_eq!(sig.peaks(), vec![13]);
        sig.speeds[7] = 0.43;
        assert_eq!(sig.peaks(), vec![1, 13]);
        sig.speeds[12] = 1.;
        assert_eq!(sig.peaks(), vec![12]);
    }
    #[test]
    fn separate_blows_merge_small_shoulders() {
        let sig = Signal {
            speeds: vec![
                0., 1., 0.9, 1.1, 0., 0., 0., 0., 0., 0., 0., 0., 0., 0., 0., 1., 0.,
            ],
            bones: vec![],
        };
        assert_eq!(sig.peaks(), vec![3, 15]);
        assert_eq!(sig.rhythm()["high_speed_ms"], 50.);
    }
}
