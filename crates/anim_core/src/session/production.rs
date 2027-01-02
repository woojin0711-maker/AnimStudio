//! What an automated caller must hand in and pass before a clip may leave the program.
//!
//! The form says why the clip moves and is checked against its name, its locked style and the rig.
//! Submitting it gives the clip a receipt that lives in this process only, with the motion as it was then: a form
//! typed into a project file has none, a copied clip gets none, and a clip that did not change since has not been
//! made for that intent.
//! The checks then run on exactly the clip that will be written. A pass is remembered in memory under a
//! fingerprint of everything the checks read, so one changed key, prop or limit makes it void. It is never read
//! from a project, a caller or an environment variable, and there is no option to skip it.
use super::{motion_gate::Scope, *};
use crate::motion_style::{self as style, Request};
use std::collections::HashMap;
use std::hash::Hasher;
use std::sync::{Arc, Mutex, Weak};

/// Limits below were set from 280 delivered clips (2026-12-28), see docs/설명서/내보내기검사.md.
const MIN_SLASH_MPS: f32 = 8.;
pub(super) const MIN_THRUST_MPS: f32 = 2.5;
/// How far out on the weapon, or on the sting, a thrust has to land.
pub(super) const MIN_TIP_ALONG: f32 = 0.9;
pub(super) const MIN_STRIKE_MPS: f32 = 2.;
const MIN_QUALITY: f64 = 75.;
const MIN_GENRE: f64 = 45.;
const MIN_MELEE: f64 = 45.;
const MAX_JOINT_DEG_S: f64 = 2400.;
const HIT_WINDOW_S: f64 = 0.1;
/// Closer blows would share one window, and one contact could be counted twice.
const MIN_HIT_GAP_S: f64 = 0.2;
/// Two marks this close, one frame at 60 fps, are one event written twice. Further apart each needs its own check.
const SAME_MOMENT_S: f64 = 0.017;
/// The aim is read at the very time in the form, so that has to be the time of the marker: two frames at most.
const SHOT_MARK_S: f64 = 0.034;
const MAX_AIM_ERROR_DEG: f64 = 15.;
/// The hand of nine delivered throws travels within 50 degrees of the front in the last tenth of a second.
const MAX_THROW_ERROR_DEG: f64 = 60.;
const MIN_THROW_MPS: f64 = 2.;
const THROW_S: f64 = 0.1;
/// Independent production check in addition to the diagnostic hinge checks.
const MAX_REVERSED_KNEE_DEG: f64 = 10.;
/// Raise this when a check or a limit changes: every earlier pass becomes void.
pub(super) const POLICY: u32 = 13;
const MAX_TARGET_RADIUS: f32 = 0.6;
const MAX_TARGET_SPAN: f32 = 2.5;
const MAX_FLOOR_SHIFT_M: f32 = 0.1;
/// A held weapon this fast against the body is a blow, whatever the form calls it. A fall may fling it faster.
const HIDDEN_BLOW_MPS: f64 = 10.;
const FLUNG_WEAPON_MPS: f64 = 14.;
/// Both sides of one blow land within three frames at 60 fps, or they are two blows.
const BOTH_SIDES_S: f64 = 0.05;
/// A pose is one picture. More frames are a motion.
const MAX_POSE_FRAMES: usize = 3;
/// A turn below this is not seen on a needle or a lantern.
const MIN_ACCESSORY_DEG: f32 = 5.;
/// Compare the rest surface and the animated surface in the same coordinate system.
const FLOOR_MM: f64 = 0.;
/// What `made_since` calls no movement either.
const STILL_DEG: f64 = 0.1;
const STILL_MM: f64 = 0.5;

const NO_RECEIPT: &str = "이 프로그램이 접수한 기록이 없는 의도입니다. 파일에 적힌 의도, 다시 연 프로젝트, 복사한 클립은 접수로 치지 않습니다. submit_production_intent로 다시 제출하고 그 뒤에 동작을 만드세요.";
const REMAKE: &str = "검사를 끄거나 기준을 낮추는 방법은 없습니다. 통과할 때까지 다시 제작하세요.";

/// `(id, 한글, English)`
pub const ATTACK_TYPES: &[style::Choice] = &[
    ("none", "공격 아님", "Not an attack"),
    ("slash", "베기", "Slash"),
    ("thrust", "찌르기", "Thrust"),
    ("strike", "몸·둔기 타격", "Body or blunt strike"),
    ("ranged", "원거리 공격", "Ranged attack"),
    ("setup", "공격 준비·조준·마무리", "Attack setup or recovery"),
    ("special", "특수 공격(소환·분사 등)", "Special attack"),
];

/// How a special attack reaches its target without a blow: `(id, 한글, English)`
pub const EFFECTS: &[style::Choice] = &[
    ("beam","지속 광선","Beam"),
    ("summon", "소환", "Summon"),
    ("ground", "땅에서 솟기", "From the ground"),
    ("projectile", "날아가는 공격", "Projectile"),
    ("spray", "분사·소리", "Spray or sound"),
    ("aura", "주변 범위", "Area around it"),
];

/// A word that makes a clip an attack by itself.
const BLOW: &[&str] = &["slash", "stab", "thrust", "strike", "slam", "smash", "maul", "pummel", "punch", "kick", "bite", "claw", "sweep", "swipe",
    "swing", "bash", "jab", "pierce", "lunge", "pounce", "stomp", "cleave", "chop", "headbutt", "uppercut", "spin", "combo",
    "베기", "찌르", "내려치", "휘두르", "휘둘", "강타", "발차기", "주먹", "물기", "할퀴", "박치기", "연타"];
const ATTACK: &[&str] = &["atk", "attack", "charge", "공격", "타격", "돌진"];
/// Words that mean contact only next to an attack word: a character may also push a door.
const CONTACT: &[&str] = &["charge", "shove", "push", "ram", "rush", "butt", "bayonet", "crush", "bump", "rake", "knee", "horn", "rend",
    "flail", "frenzy", "whirl", "lash", "buffet", "tackle", "gore", "trample", "grind", "scrape", "cut", "grab", "phalanx", "돌진", "밀치"];
/// Things that strike in a hand, and that a spell may also raise from the ground.
const WEAPON: &[&str] = &["spear", "blade", "hammer", "club", "hook", "whip", "sword", "lance", "axe"];
const SHOT: &[&str] = &["shot", "shoot", "fire", "volley", "gatling", "snipe", "사격", "발사"];
const LAUNCH: &[&str] = &["throw", "release", "투척"];
const EFFECT: &[&str] = &["spike", "burst", "explosion", "ring", "cone", "circle", "mark", "impact", "summon", "spawn", "projectile",
    "충격", "폭발", "소환", "분사", "원", "판정"];
const REACTION: &[&str] = &["evade", "dodge", "hit", "hurt", "react", "reaction", "stagger", "flinch", "death", "die", "parry",
    "피격", "회피", "사망", "반응"];
/// The part of an attack before or after its blow.
const STAGE: &[&str] = &["windup", "ready", "start", "hold", "aim", "idle", "stop", "end", "recover", "recovery", "prep",
    "reload", "준비", "대기", "조준", "유지", "마무리", "복귀", "장전"];
/// Strength gathered without touching anyone. Only as the whole rest of the name, so no unknown attack hides behind it.
const EMPOWER: &[&str] = &["powerup", "buff", "roar", "enrage", "강화", "포효"];
/// Next to these `Shot` is a dose let out over an area, not a bullet.
const SPREAD: &[&str] = &["spray", "mist", "분사"];

#[derive(Clone, Copy, PartialEq, Debug)]
struct NameSense {
    run: bool,
    attack: bool,
    melee: bool,
    /// It names a weapon but no blow, so it may be a blow or a summoned one.
    armed: bool,
    shot: bool,
    /// `Burst`: rounds from a body that has a gun, an explosion from any other.
    burst: bool,
    /// The part before or after the blow or shot. A stage word in front of the blow (`AimFire`) does not count.
    stage: bool,
    /// How many blows the name announces.
    blows: usize,
    /// `Double` without a combo: two blows, or one that both sides land together.
    pair: bool,
    /// The running part of a charge (`Charge_Loop`): moving, before anything is hit.
    cruise: bool,
    /// Nothing but gathering strength (`Atk_PowerUp`).
    empower: bool,
    /// Nothing but a dose let out over an area (`Atk_SprayShot`).
    spread: bool,
    /// Ends in `Pose`.
    pose: bool,
}

fn matches_word(token: &str, word: &str) -> bool {
    if !word.is_ascii() {
        return token.contains(word);
    }
    let stem = word.strip_suffix('e').unwrap_or(word);
    let Some(rest) = token.strip_prefix(stem) else { return false };
    if token == word || matches!(rest, "s" | "es" | "ing" | "ed") {
        return true;
    }
    // "stabbing", and names written as one word: "slashfinisher". A "striker" is a character.
    let doubled = stem.chars().last().is_some_and(|c| rest.strip_prefix(c).is_some_and(|r| matches!(r, "ing" | "ed")));
    doubled || ((matches!(word, "atk" | "attack") || word.len() >= 5) && token.starts_with(word) && !matches!(&token[word.len()..], "r" | "er" | "ers" | "rs"))
}

fn explicit_move(name: &str) -> bool {
    let name = name.to_ascii_lowercase().replace(['_', '-', ' '], "");
    ["backstep", "jump", "leap", "dash", "evade", "dodge", "retreat",
     "백스텝", "도약", "대시", "회피", "점프", "후퇴"].iter().any(|word| name.contains(word))
}

/// Reads what a clip name promises. The word that comes first decides: `Hit_Slash` is a reaction, `Slash_Hit` a blow.
fn read_name(name: &str, model: Option<&str>) -> NameSense {
    // A character called AttackDrone does not make its idle an attack.
    let mut name = name.to_string();
    if let Some(m) = model.filter(|m| m.is_ascii() && m.len() > 3) {
        if let Some(at) = name.to_ascii_lowercase().find(&m.to_ascii_lowercase()) {
            name.replace_range(at..at + m.len(), "_");
        }
    }
    let tokens = crate::ik::tokenize_bone_name(&name);
    let at = |words: &[&str]| tokens.iter().position(|t| words.iter().any(|w| matches_word(t, w)));
    let (blow, reaction) = (at(BLOW), at(REACTION));
    let attack = at(ATTACK).into_iter().chain(blow).min().is_some_and(|a| reaction.is_none_or(|r| a < r));
    let last = |words: &[&str]| tokens.iter().rposition(|t| words.iter().any(|w| matches_word(t, w)));
    let act = [BLOW, CONTACT, WEAPON, SHOT, LAUNCH].into_iter().filter_map(last).max();
    let melee = attack && (blow.is_some() || at(CONTACT).is_some());
    let combo = at(&["combo", "연타"]).and_then(|i| tokens.get(i + 1)?.parse::<usize>().ok()).filter(|n| (2..=30).contains(n));
    let blows = if at(&["triple", "triad"]).is_some() { 3 }
        else if at(&["double", "twice", "twin"]).is_some() { 2 }
        else { combo.unwrap_or(1 + usize::from(at(&["combo", "연타"]).is_some())) };
    let ends = |words: &[&str]| tokens.iter().rfind(|t| !t.chars().all(|c| c.is_ascii_digit())).is_some_and(|t| words.contains(&t.as_str()));
    // A charge that also names a blow, a weapon or a shot promises more than running.
    let runs = |t: &String| matches!(t.as_str(), "charge" | "rush" | "돌진");
    let strikes = |t: &String| [BLOW, CONTACT, WEAPON, SHOT, LAUNCH].iter().any(|l| l.iter().any(|w| matches_word(t, w)));
    let cruise = ends(&["loop", "루프", "반복"]) && !tokens.iter().any(|t| strikes(t) && !runs(t));
    let rest: Vec<&str> = tokens.iter().skip(at(ATTACK).map_or(tokens.len(), |a| a + 1)).map(String::as_str).filter(|t| !t.chars().all(|c| c.is_ascii_digit())).collect();
    let empower = attack && act.is_none() && rest.join("_").replace("power_up", "powerup").split('_').all(|t| EMPOWER.contains(&t));
    let spread = at(SPREAD).is_some() && rest.iter().all(|t| *t == "shot" || SPREAD.contains(t));
    let pair = blows == 2 && at(&["double", "twin"]).is_some() && at(&["twice", "combo", "연타"]).is_none();
    let run = !attack && tokens.iter().enumerate().any(|(i, w)| reaction.is_none_or(|r| i < r)
        && matches!(w.as_str(), "run" | "running" | "sprint" | "달리기"));
    NameSense { run, pair, cruise, empower, spread, pose: ends(&["pose", "포즈", "자세"]), attack, melee, armed: attack && !melee && at(WEAPON).is_some(), shot: attack && at(SHOT).is_some(), burst: attack && at(&["burst"]).is_some(),
        stage: ends(STAGE) && last(STAGE).is_some_and(|s| act.is_none_or(|a| s > a)), blows }
}

/// What the timeline itself says happens, one entry for each event, in time order.
#[derive(Default)]
struct Events {
    /// `(from, until)` of each window in which a weapon or a body part deals damage by touching.
    traces: Vec<(f64, f64)>,
    /// The traces, and the hits that are only named (`Hit_1`). Special effects must use their own markers.
    blows: Vec<(f64, f64)>,
    shots: Vec<f64>,
    effects: usize,
    // End markers close a damage window without adding a hit, but are still attack evidence.
    combat_end: bool,
}

/// Choose the earliest closing compatible window so later hits can use the others.
fn take_window(open: &mut Vec<(f64, f64)>, t: f64, slack: f64) -> Option<(f64, f64)> {
    let fits = (0..open.len()).filter(|&i| (open[i].0 - slack..=open[i].1 + slack).contains(&t));
    let i = fits.min_by(|&a, &b| open[a].1.total_cmp(&open[b].1))?;
    Some(open.remove(i))
}

/// Gives every window one time of its own and returns the windows left without. A time never answers for two.
fn unanswered(windows: &[(f64, f64)], times: impl Iterator<Item = f64>, slack: f64) -> Vec<f64> {
    let mut open = windows.to_vec();
    let mut times: Vec<f64> = times.collect();
    times.sort_by(f64::total_cmp);
    for t in times {
        take_window(&mut open, t, slack);
    }
    open.into_iter().map(|w| w.0).collect()
}


/// Probe both sides of authored discontinuities in addition to the source grid.
/// This path only adds vetoes. It never awards points for extra samples.
fn grip_probes(st: &LayerStack, w: &HeldWeapon<'_>, a: f64, b: f64) -> Option<Vec<f64>> {
    let intervals = ((b - a) * f64::from(st.fps()) * 2.).ceil() as usize;
    if intervals == 0 || intervals > 200_000 {
        return None;
    }
    let mut times: Vec<_> = (0..=intervals)
        .map(|i| a + (b - a) * i as f64 / intervals as f64)
        .collect();
    let mut add = |t: f64| {
        if t >= a && t <= b {
            if times.len() > 500_000 {
                return None;
            }
            times.extend([(t - 1e-7).max(a), t, (t + 1e-7).min(b)]);
        }
        Some(())
    };
    for layer in &st.layers {
        for &(t, _) in &layer.weight_keys {
            add(t)?
        }
        if let Some((start, end)) = layer.active_range {
            add(start)?;
            add(end)?
        }
    }
    for clip in std::iter::once(&st.base).chain(st.layers.iter().map(|l| &l.clip)) {
        for tr in &clip.tracks {
            for &(t, _) in &tr.rotations {
                add(t)?
            }
            for &(t, _) in tr.translations.iter().chain(&tr.scales) {
                add(t)?
            }
        }
    }
    if let Some(tr) = w.track {
        for &(t, _) in &tr.keys {
            add(t)?
        }
    }
    times.sort_by(f64::total_cmp);
    times.dedup();
    Some(times)
}

impl AnimSession {
    fn grip_proof(&self, start: f64, end: f64, mode: &str) -> Option<bool> {
        let model = self.model.as_ref()?;
        let s = &model.skeleton;
        let st = self.current_stack()?;
        let w = self.held_weapon().ok()??;
        let (r, l) = crate::motion_ops::find_hand_pair(s)?;
        let off = if crate::anatomy::under(s, w.prop.socket_bone, r) {
            l
        } else if crate::anatomy::under(s, w.prop.socket_bone, l) {
            r
        } else {
            return None;
        };
        let main = if off == l { r } else { l };
        let unit = crate::anatomy::physical_metres_per_unit(s);
        let mut origin: Option<Vec3> = None;
        let mut width = None;
        if matches!(mode, "two_hand_close" | "two_hand_split") {
            let bind = s.compute_world_matrices(&s.rest_pose());
            let knuckle = |name: &str| {
                s.bones
                    .iter()
                    .enumerate()
                    .find(|(i, b)| {
                        crate::anatomy::under(s, *i, off) && b.name.to_lowercase().contains(name)
                    })
                    .map(|(i, _)| bind[i].w_axis.truncate())
            };
            let span = knuckle("index")?.distance(knuckle("pinky")?) * unit;
            if span < 0.001 {
                return None;
            }
            width = Some(span);
        }
        for t in grip_probes(st, &w, start, end)? {
            let world = s.compute_world_matrices(&st.evaluate(s, t));
            let [tip, butt] = w.at(&world, t);
            let axis = (tip - butt) * unit;
            if axis.length_squared() < 1e-8 || !axis.is_finite() {
                return None;
            }
            let hand = (world[off].w_axis.truncate() - butt) * unit;
            let projection = hand.dot(axis) / axis.length_squared();
            if hand.distance(axis * projection.clamp(0., 1.))
                > crate::upper_body::OFFHAND_LIMIT_CM / 100.
            {
                return Some(false);
            }
            let offset = w
                .track
                .and_then(|tr| crate::motion_ops::PropTrack::sample_keys(&tr.keys, t))
                .unwrap_or(w.prop.local_offset);
            let matrix = world[w.prop.socket_bone] * offset.to_mat4();
            if matrix.determinant().abs() < 1e-10 {
                return None;
            }
            let local = matrix.inverse().transform_vector3(hand);
            if !local.is_finite() {
                return None;
            }
            if origin.get_or_insert(local).distance(local) > crate::upper_body::GRIP_DRIFT_CM / 100.
            {
                return Some(false);
            }
            if let Some(width) = width {
                let spacing = ((world[main].w_axis.truncate() - world[off].w_axis.truncate())
                    * unit)
                    .dot(axis.normalize())
                    .abs();
                if (spacing <= 2.5 * width) != (mode == "two_hand_close") {
                    return Some(false);
                }
            }
        }
        Some(true)
    }
    fn window_evidence(&self, q: &Request, rows: &mut Vec<Value>) {
        let mut check = |a: f64, b: f64, mode: &str| {
            let state = self.grip_proof(a, b, mode);
            let status = match state {
                None => "unverified",
                Some(false) => "failed",
                Some(true) => "passed",
            };
            let data = json!({"start_s":a,"end_s":b,"grip_mode":mode});
            let errors = if state == Some(true) {
                vec![]
            } else {
                vec![problem(
                    "grip_window",
                    "보조 손 위치, 손 너비와 무기 축을 확인하세요.",
                    &data,
                )]
            };
            rows.push(row(
                "grip_window",
                "연속 파지",
                status,
                data,
                "파지와 손 간격 유지",
                errors,
            ));
        };
        if let Some([a, b]) = q
            .grip_required()
            .filter(|_| self.held_weapon().ok().flatten().is_some())
        {
            check(a as f64, b as f64, "support")
        }
        if let Some(mode @ ("support" | "two_hand_close" | "two_hand_split")) =
            q.detail.get("grip_mode").and_then(Value::as_str)
        {
            if let Some(st) = self.current_stack() {
                check(0., st.duration(), mode)
            }
        }
        for x in ["segments", "windows"]
            .iter()
            .filter_map(|k| q.detail.get(*k)?.as_array())
            .flatten()
        {
            if let Some(mode @ ("support" | "two_hand_close" | "two_hand_split")) =
                x["grip_mode"].as_str()
            {
                check(
                    x["start_s"].as_f64().unwrap_or_default(),
                    x["end_s"].as_f64().unwrap_or_default(),
                    mode,
                );
            }
        }
    }
}

// A between-key contact can freeze only at the following key. Exactly on
// a key, either that key or its immediate successor may start the hold.
fn stop_candidates(t:f64, dt:f64) -> impl Iterator<Item=f64> {
    let tick = t/dt;
    let on_grid = (tick-tick.round()).abs() <= 1e-4;
    std::iter::once(if on_grid {t} else {tick.ceil()*dt})
        .chain(on_grid.then_some(t+dt))
}

// World positions in metres: one approach sample, the hold, one release sample.
fn stop_evidence(points: &[Vec3]) -> bool {
    const MAX_EXCURSION_M: f32 = 0.06;
    if points.len() < 5 || points.iter().any(|p| !p.is_finite()) {
        return false;
    }
    let n = points.len();
    let approach = points[0].distance(points[1]);
    let hold = &points[1..n - 1];
    // Check every sample against the start, including excursions that return.
    if hold.iter().any(|p| p.distance(hold[0]) > MAX_EXCURSION_M) {
        return false;
    }
    let drift = hold.windows(2)
        .map(|w| w[0].distance(w[1])).fold(0., f32::max);
    let release = points[n - 1].distance(points[n - 2]);
    approach > 1e-6 && drift <= approach * 0.2 && release > (approach * 0.01).max(drift)
}

impl LayerStack {
    fn stop_windows(&self, style: &Value) -> Vec<(f64, f64)> {
        let markers = self.markers.iter().filter(|m| {
            let name = m.name.to_ascii_lowercase().replace([' ', '_', '-'], "");
            name.contains("hitstop") || name.contains("히트스톱")
        }).map(|m| (m.time, m.end_time.unwrap_or(m.time)));
        markers.chain(style["windows"].as_array().into_iter().flatten()
            .filter(|w| w["kind"] == "hitstop")
            .filter_map(|w| Some((w["start_s"].as_f64()?, w["end_s"].as_f64()?))))
            .collect()
    }

    fn take_stops(&self, stops: &mut Vec<(f64, f64)>, t: f64) -> Vec<(f64, f64)> {
        let dt = 1. / f64::from(self.fps());
        let mut holds = Vec::new();
        stops.retain(|&(a, b)| {
            let matched = (a - t).abs() <= dt + 1e-9 && b > t;
            if matched {
                holds.push((a, b));
            }
            !matched
        });
        holds
    }

    // Recheck every declared interval against the actual striking end, including
    // entry and release. A marker alone must never suppress a speed sample.
    fn verified_stop(
        &self, t: f64, length: Option<f64>, holds: &[(f64, f64)],
        point: impl Fn(f64) -> Option<Vec3>,
    ) -> Option<(f64, f64)> {
        let dt = 1. / f64::from(self.fps());
        let verifies = |a: f64, b: f64| {
            let count = ((b - a) / dt - 1e-9).ceil() as usize;
            if !(2..=240).contains(&count) || a < dt || b + dt > self.duration() + 1e-9 || b - a < 2. * dt - 1e-9 {
                return false;
            }
            (0..=count + 2).map(|i| point(match i {
                0 => a - dt,
                _ if i == count + 2 => b + dt,
                _ => a + (b - a) * (i - 1) as f64 / count as f64,
            })).collect::<Option<Vec<_>>>().as_deref().is_some_and(stop_evidence)
        };
        let inferred = match length {
            Some(len) => {
                let a = stop_candidates(t, dt).find(|&a| verifies(a, a + len))?;
                Some((a, a + len))
            }
            None => None,
        };
        if !holds.iter().all(|&(a, b)| verifies(a, b)) {
            return None;
        }
        let span = holds.iter().copied().chain(inferred)
            .reduce(|(a, b), (l, r)| (a.min(l), b.max(r)))?;
        if holds.len() + usize::from(length.is_some()) > 1 && !verifies(span.0, span.1) {
            return None;
        }
        Some(span)
    }

    pub(crate) fn review_stop(
        &self, t: f64, hit: Option<f64>, point: impl Fn(f64) -> Option<Vec3>,
    ) -> Option<(f64, f64)> {
        let form = &self.production_intent.as_ref().unwrap_or(&Value::Null)["form"];
        let mut stops = self.stop_windows(&form["style"]);
        let holds = self.take_stops(&mut stops, t);
        // Full-clip slash review uses a synthetic midpoint, so associate the
        // actual first contact with its nearest declared blow instead.
        let length = form["hits"].as_array().into_iter().flatten()
            .filter_map(|h| Some((h["time_s"].as_f64()?, h)))
            .filter(|(at, _)| (at - t).abs() <= HIT_WINDOW_S + 1e-6)
            .min_by(|(a, _), (b, _)| {
                let key = hit.unwrap_or(t);
                (a - key).abs().total_cmp(&(b - key).abs())
            }).and_then(|(_, h)| h["hitstop_s"].as_f64());
        self.verified_stop(t, length, &holds, point)
    }
}

fn read_markers(st: &LayerStack) -> Events {
    let mut out = Events::default();
    let mut named: Vec<(f64, f64)> = Vec::new();
    let add = |list: &mut Vec<(f64, f64)>, from: f64, until: f64| match list.last_mut() {
        Some(last) if from - last.0 <= SAME_MOMENT_S => last.1 = last.1.max(until),
        _ => list.push((from, until)),
    };
    let mut marks: Vec<&crate::layer::Marker> = st.markers.iter().collect();
    marks.sort_by(|a, b| a.time.total_cmp(&b.time));
    for m in marks {
        let tokens = crate::ik::tokenize_bone_name(&m.name);
        let has = |words: &[&str]| tokens.iter().any(|t| words.iter().any(|w| matches_word(t, w)));
        let word: String = m.name.to_lowercase().chars().filter(|c| c.is_alphabetic()).collect();
        if word.contains("hitstop")||word.contains("히트스톱"){continue}
        let hit = has(&["피해", "판정"]) || tokens.iter().any(|t| t.starts_with("hit") || t.ends_with("hit"))
            || word.contains("damage") || word.contains("trace");
        if has(&["end", "종료"]) {
            out.combat_end |= hit || word.contains("hitbox") || has(SHOT) || has(LAUNCH);
            continue;
        }
        if word.contains("weapontrace") || word.contains("hitbox") || matches!(word.as_str(), "trace" | "tracestart" | "hitstart" | "hitwindow" | "damagewindow") {
            add(&mut out.traces, m.time, m.end_time.unwrap_or(m.time));
        } else if hit || matches!(word.as_str(), "hit" | "타" | "타격") {
            add(&mut named, m.time, m.end_time.unwrap_or(m.time));
        }
        let fired = has(SHOT) || has(LAUNCH);
        if fired && out.shots.last().is_none_or(|last| m.time - last > SAME_MOMENT_S) {
            out.shots.push(m.time);
        }
        out.effects += usize::from(has(EFFECT));
    }
    // A hit named inside a trace is that trace, once.
    let mut free = out.traces.clone();
    out.blows = out.traces.clone();
    for n in named {
        match free.iter().position(|t| (t.0 - SAME_MOMENT_S..=t.1 + SAME_MOMENT_S).contains(&n.0)) {
            Some(i) => { free.remove(i); }
            None => out.blows.push(n),
        }
    }
    out.blows.sort_by(|a, b| a.0.total_cmp(&b.0));
    out
}

/// One contact of the attack. What is left out comes from the locked style.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Blow {
    #[serde(default,skip_serializing_if="Option::is_none")]
    arc: Option<String>,
    #[serde(default,skip_serializing_if="Option::is_none")]
    side: Option<String>,
    #[serde(default,skip_serializing_if="Option::is_none")]
    initiation: Option<String>,
    #[serde(default,skip_serializing_if="Option::is_none")]
    power: Option<String>,
    #[serde(default,skip_serializing_if="Option::is_none")]
    hitstop_s: Option<f64>,
    time_s: f64,
    #[serde(default, rename = "type", skip_serializing_if = "Option::is_none")]
    kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    target: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    strike_bone: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    min_speed_mps: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    direction: Option<String>,
    /// For `prop_tip`: which half of the weapon lands, `tip` unless it says `butt`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    weapon_end: Option<String>,
    /// One blow of both fists: the other side has to land in the same window, and as hard.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    simultaneous_both: bool,
    /// The bone of the other side, the twin of `strike_bone` unless it is named.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    other_bone: Option<String>,
    /// What the other side hits, the mirrored target unless it is given.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    other_target: Option<Value>,
}
impl Blow {
    /// The bone and the target of the other side.
    fn other_side(&self, s: &crate::skeleton::Skeleton, bone: &str, target: &Value) -> Option<(String, Value)> {
        let twin = || Some(s.bones[(*read_body(s).mirror.get(s.find_bone_by_name(bone)?)?)?].name.clone());
        let mut there = target.clone();
        if let Some(a) = there["angle"].as_f64() {
            there["angle"] = json!(-a);
        }
        Some((self.other_bone.clone().or_else(twin)?, self.other_target.clone().unwrap_or(there)))
    }
}

/// The moment a held gun or bow is fired or a thing leaves the hand, and at what.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Shot {
    time_s: f64,
    target: Value,
    /// `fire` along the held weapon unless it says `throw`.
    #[serde(default, rename = "type", skip_serializing_if = "Option::is_none")]
    kind: Option<String>,
    /// The hand that throws.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    bone: Option<String>,
}
impl Shot {
    fn thrown(&self) -> bool {
        self.kind.as_deref() == Some("throw")
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Form {
    purpose: String,
    attack_type: String,
    #[serde(rename = "loop")]
    looping: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    hits: Option<Vec<Blow>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    shots: Option<Vec<Shot>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    effect: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
    /// Why a form that was accepted before is handed in again with other conditions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    change_reason: Option<String>,
    /// One held pose of one to three frames, never an attack.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    static_pose: bool,
    /// Only the `target_bones` move, on a body that stands still.
    #[serde(default, alias = "additive", skip_serializing_if = "std::ops::Not::not")]
    accessory_only: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    target_bones: Option<Vec<String>>,
    /// Degrees each target turns in all, added up along the way.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    min_turn_deg: Option<f32>,
    style: Value,
}

/// The same value however its numbers are written: a caller's `8` comes back from the lock as `8.0`.
pub(super) fn alike(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Array(x), Value::Array(y)) => x.len() == y.len() && x.iter().zip(y).all(|(x, y)| alike(x, y)),
        (Value::Object(x), Value::Object(y)) => x.len() == y.len() && x.iter().all(|(k, x)| y.get(k).is_some_and(|y| alike(x, y))),
        _ => a == b || a.as_f64().zip(b.as_f64()).is_some_and(|(a, b)| (a - b).abs() < 1e-4),
    }
}

fn says_something(text: &str) -> bool {
    let letters: Vec<char> = text.chars().filter(|c| c.is_alphanumeric()).collect();
    letters.len() >= 10 && letters.iter().collect::<std::collections::BTreeSet<_>>().len() >= 5
}

impl Form {
    fn read(v: &Value) -> Result<Self, String> {
        let map = v.as_object().ok_or("제작 의도는 항목이 있는 객체로 제출하세요.")?;
        let mut missing: Vec<String> = ["purpose", "attack_type", "loop", "style"].iter()
            .filter(|k| map.get(**k).is_none_or(Value::is_null)).map(|k| k.to_string()).collect();
        if let Some(s) = map.get("style").filter(|s| !s.is_null()) {
            missing.extend(["preset", "action", "rig", "weapon"].iter().filter(|k| !s[**k].is_string()).map(|k| format!("style.{k}")));
        }
        if !missing.is_empty() {
            return Err(format!("제작 의도 양식에 빠진 항목이 있습니다: {}", missing.join(", ")));
        }
        serde_json::from_value(v.clone()).map_err(|e| format!("제작 의도 양식 오류: {e}"))
    }

    fn melee(&self) -> bool {
        matches!(self.attack_type.as_str(), "slash" | "thrust" | "strike")
    }

    fn hits(&self) -> &[Blow] {
        self.hits.as_deref().unwrap_or_default()
    }

    fn shots(&self) -> &[Shot] {
        self.shots.as_deref().unwrap_or_default()
    }

    fn targets(&self) -> &[String] {
        self.target_bones.as_deref().unwrap_or_default()
    }

    fn min_turn(&self) -> f32 {
        self.min_turn_deg.unwrap_or(MIN_ACCESSORY_DEG)
    }

    fn scope(&self) -> Scope {
        if self.static_pose { Scope::Still } else if self.accessory_only { Scope::Accessory } else { Scope::Motion }
    }

    fn explained(&self) -> bool {
        self.reason.as_deref().is_some_and(says_something)
    }

    /// Every condition the checks will hold the clip to, with what the style leaves to the defaults filled in.
    fn conditions(&self) -> Value {
        let own = |v: &Option<Value>| v.clone().filter(|v| !v.is_null()).unwrap_or_else(|| self.style["target"].clone());
        let hits: Vec<Value> = self.hits().iter().map(|h| {
            let kind = h.kind.as_deref().unwrap_or(&self.attack_type);
            json!({"arc":h.arc,"side":h.side,"initiation":h.initiation,"power":h.power,"hitstop_s":h.hitstop_s,"time_s":h.time_s,"type":kind,"target":own(&h.target),"direction":h.direction.as_deref().unwrap_or("any"),
                "strike_bone":h.strike_bone.as_deref().map_or_else(|| self.style["strike_bone"].clone(), |b| json!(b)),
                "weapon_end":h.weapon_end.as_deref().unwrap_or("tip"),
                "both":h.simultaneous_both.then(|| json!([h.other_bone, h.other_target])),
                "min_speed_mps":h.min_speed_mps.map(f64::from).or_else(|| self.style["min_speed_mps"].as_f64())})
        }).collect();
        let shots: Vec<Value> = self.shots().iter().map(|s| json!({"time_s":s.time_s,"target":s.target,"type":s.kind.as_deref().unwrap_or("fire"),"bone":s.bone})).collect();
        json!({"attack_type":self.attack_type,"loop":self.looping,"effect":self.effect,"hits":hits,"shots":shots,
            "static_pose":self.static_pose,"accessory":self.accessory_only.then(|| json!([self.targets(), self.min_turn()]))})
    }

    /// What this form asks less of than one accepted before. A new blow or a higher speed is fine.
    fn relaxes(&self, old: &Self) -> Option<&'static str> {
        let (new, before) = (self.conditions(), old.conditions());
        let lock = |f: &Self| json!({"request":f.style,"intent":{"form":{"attack_type":f.attack_type}}});
        if motion_gate::weaker(&lock(old), &lock(self)) {
            return Some("동작 스타일");
        }
        for (key, word) in [("attack_type", "공격 종류"), ("loop", "반복 여부"), ("effect", "효과 종류")] {
            if !before[key].is_null() && new[key] != before[key] {
                return Some(word);
            }
        }
        // Both let a clip off the checks of a moving body, so neither can be added to a form that did not have it.
        if self.static_pose && !old.static_pose {
            return Some("정지 자세");
        }
        if self.accessory_only && (!old.accessory_only || self.min_turn() < old.min_turn() - 1e-3 || !old.targets().iter().all(|b| self.targets().contains(b))) {
            return Some("부속 움직임");
        }
        let near = |a: &Value, b: &Value| a.as_f64().zip(b.as_f64()).is_some_and(|(a,b)|a==b);
        // The same place, no wider and no taller.
        let within = |a: &Value, b: &Value| match (crate::overlay::Target::read(a), crate::overlay::Target::read(b)) {
            (Ok(Some(a)), Ok(Some(b))) => (a.distance - b.distance).abs() < 1e-3 && (a.angle - b.angle).abs() < 1e-3
                && a.radius <= b.radius + 1e-4 && a.height[0] >= b.height[0] - 1e-4 && a.height[1] <= b.height[1] + 1e-4,
            _ => false,
        };
        for (key, word) in [("hits", "타격"), ("shots", "발사")] {
            let kept = |b: &Value| new[key].as_array().into_iter().flatten().any(|a| near(&a["time_s"], &b["time_s"]) && within(&a["target"], &b["target"])
                && ["type", "strike_bone", "weapon_end", "bone","arc","side","initiation","power","hitstop_s"].iter().all(|k| a[*k] == b[*k])
                && (b["both"].is_null() || alike(&a["both"], &b["both"]))
                && (b["direction"].is_null() || b["direction"] == "any" || a["direction"] == b["direction"])
                && b["min_speed_mps"].as_f64().is_none_or(|v| a["min_speed_mps"].as_f64().is_some_and(|w| w >= v - 1e-4)));
            if !before[key].as_array().into_iter().flatten().all(kept) {
                return Some(word);
            }
        }
        None
    }

    /// The names the clip has and had, its markers and what the character holds, against what the form claims.
    /// `made` is false while the clip is still to be made.
    fn conflicts(&self, q: &Request, names: &[String], scene: &Scene, made: bool) -> Vec<String> {
        let mut out = Vec::new();
        let mut no = |bad: bool, why: &str| if bad { out.push(why.to_string()) };
        let kind = self.attack_type.as_str();
        let action = q.action.as_str();
        no(!says_something(&self.purpose), "purpose: 누가 왜 무엇을 하는지 10자 이상의 문장으로 쓰세요.");
        no(!ATTACK_TYPES.iter().any(|c| c.0 == kind), "attack_type: none, slash, thrust, strike, ranged, setup, special 중 하나입니다.");

        let sense: Vec<NameSense> = names.iter().map(|n| {
            let s = read_name(n, scene.model);
            NameSense { shot: s.shot || s.burst && scene.gun, ..s }
        }).collect();
        // The name that breaks the rule is the one to show, and that may be an older one.
        let named = |rule: &dyn Fn(&NameSense) -> bool| names.iter().zip(&sense).find(|(_, s)| rule(s)).map(|(n, _)| n.as_str()).unwrap_or_default();
        let shown = named(&|s| s.attack);
        let attack = sense.iter().any(|s| s.attack);
        no(matches!(action, "hit" | "death") && names.iter().any(|n| explicit_move(n)),
            "백스텝·도약·회피·대시 동작을 hit 또는 death로 접수할 수 없습니다.");
        no(!matches!(action,"run"|"sprint") && !q.animal() && sense.iter().any(|s| s.run), "달리기 이름에는 style.action을 run으로 제출하세요.");
        let events = &scene.events;
        // The run of a charge is no blow yet, as long as nothing on the timeline says that anything lands or flies.
        let quiet = !events.combat_end && events.traces.is_empty() && events.blows.is_empty() && events.shots.is_empty() && events.effects == 0;
        let running = |s: &NameSense| s.cruise && kind == "setup" && self.looping && quiet;
        let hits_by_name = |s: &NameSense| s.melee && !s.stage && !running(s);
        // A name the clip once had counts as much as the one it has now.
        let melee = sense.iter().any(hits_by_name);
        // Earlier names remain binding even if there are no markers.
        let empowers = |s: &NameSense| s.empower && !self.looping && quiet;
        no(kind == "setup" && sense.iter().any(|s| s.attack && !s.stage && !running(s) && !empowers(s)),
            "setup: 공격 이름은 준비·조준·마무리 단계 또는 타격 없는 Loop 반복(loop=true)으로 끝나야 합니다. PowerUp·Buff·Roar·Enrage만 적힌 강화 동작은 마커가 없고 loop가 false일 때 됩니다.");
        no(kind == "setup" && !quiet, "setup: 타격·발사·효과 마커가 있는 구간은 무피해 준비로 제출할 수 없습니다.");
        let armed = sense.iter().any(|s| s.armed && !s.stage);
        let fires = sense.iter().any(|s| s.shot && !s.stage);
        no(attack && kind == "none", &format!("'{shown}'은 공격 이름인데 attack_type이 none입니다. 공격 종류를 밝히세요."));
        no(attack && !self.melee() && !matches!(action, "gesture" | "idle"|"aim"|"reload"|"cast"|"shoot"|"throw"), &format!(
            "'{shown}'은 공격 이름인데 동작을 {action}(으)로 낮췄습니다. 베기는 slash, 찌르기는 thrust, 몸·둔기 타격은 strike로 만드세요."));
        no(melee && !self.melee() && kind != "none", &format!(
            "'{}'은 직접 때리는 공격 이름입니다. {kind}(으)로 분류해 타격 검사를 피할 수 없습니다. 때리기 전의 돌진 반복은 이름이 Charge_Loop로 끝나고, 타격·발사·효과 마커가 없고, loop가 true인 setup만 됩니다.", named(&hits_by_name)));
        no(matches!(kind, "setup" | "special") && !events.blows.is_empty(), &format!(
            "{kind}은 직접 때리지 않는 동작인데 타임라인에 타격 마커가 {}개 있습니다. 실제 공격 종류로 제출하세요.", events.blows.len()));
        no(!events.traces.is_empty() && !self.melee(), &format!(
            "타임라인에 직접 때리는 구간 마커(WeaponTrace 등)가 {}개 있습니다. {kind}(으)로 분류할 수 없습니다. slash, thrust, strike 중 실제 종류로 제출하세요.", events.traces.len()));
        no(armed && !self.melee() && !matches!(kind, "none" | "ranged") && self.effect.is_none(), &format!(
            "effect: '{}'에 무기 이름이 있습니다. 손에 든 무기로 때리면 strike 등으로, 소환하거나 땅에서 솟는 공격이면 special과 effect로 제출하세요.", named(&|s| s.armed && !s.stage)));
        no(self.effect.is_some() && kind != "special", "effect는 special에만 씁니다.");
        no(self.effect.as_deref().is_some_and(|e| !EFFECTS.iter().any(|c| c.0 == e)), "effect: summon, ground, projectile, spray, aura, beam 중 하나입니다.");
        no(made && self.effect.is_some() && events.effects == 0, "effect: 효과가 나오는 시각에 마커가 없습니다. add_marker로 GroundSpike, Burst, Summon처럼 표시하세요.");
        match kind {
            "slash" | "thrust" | "strike" => no(action != kind && !(kind=="strike"&&matches!(action,"kick"|"bite")), &format!("attack_type {kind}에는 style.action도 {kind}이어야 합니다(지금 {action}).")),
            "ranged" | "setup" | "special" => {
                no(!matches!(action, "gesture" | "idle"|"shoot"|"aim"|"throw"|"equip"|"reload"|"cast"), "원거리·준비·특수 공격의 기본 동작(style.action)은 gesture, idle, shoot, aim, throw, equip, reload, cast 중에서 고르세요.");
                no(!self.explained(), "reason: 직접 때리지 않는 공격인 이유를 10자 이상으로 쓰세요.");
            }
            _ => no(q.actions().any(|a| matches!(a, "slash" | "thrust" | "strike"|"kick"|"bite"|"shoot"|"throw"|"cast"|"grab")), "style.action이 공격인데 attack_type이 none입니다."),
        }

        no(self.looping != (q.loop_required == Some(true)), "loop와 style.loop_required가 다릅니다.");
        no(made && self.looping && !scene.looping, "loop: 반복 의도로 접수했는데 클립의 반복 재생이 꺼져 있습니다. make_seamless_loop로 다시 잇거나 set_interpolation의 looping을 true로 되돌리세요.");
        no(scene.looping && !self.looping, "loop: 이 클립은 반복 재생으로 설정되어 있습니다. loop를 true로 제출해 이음매 검사를 받으세요.");
        let tokens = names.first().map(|n| crate::ik::tokenize_bone_name(n)).unwrap_or_default();
        let has = |words: &[&str]| tokens.iter().any(|t| words.contains(&t.as_str()));
        no(!self.looping && !self.explained() && (q.gait() || action == "idle" || has(&["loop"])
            || !self.melee() && q.actions().any(|a| matches!(a,"walk"|"run"|"sprint"|"side_step"|"idle"))),
            "reason: 대기·이동·Loop 동작을 반복하지 않게 만든 이유를 10자 이상으로 쓰세요.");
        no(!attack && !self.explained() && !q.gait() && scene.rig != "flying" && has(&["walk", "run"]),
            "reason: 걷기·달리기 이름인데 이동 동작으로 만들지 않은 이유를 10자 이상으로 쓰세요.");

        match (q.review_family(), motion_samples::leg_bone(scene.skeleton)) {
            ("nonhuman", Some(leg)) => no(true, &format!("style.rig: 이 뼈대에는 다리 뼈({leg})가 있어 다리 없는 비사람형(nonhuman)으로 제출할 수 없습니다. 실제 뼈대는 {}입니다.", scene.rig)),
            (rig, _) => no(rig != scene.rig, &format!("style.rig가 실제 뼈대({})와 다릅니다.", scene.rig)),
        }
        if q.rig.as_deref()==Some("winged_quadruped"){
            let s=scene.skeleton;
            let bind=s.compute_world_matrices(&s.rest_pose());
            no(motion_samples::wing_tips(s,&bind).is_none_or(|(tips,hub)|tips.iter().any(|&i|i==hub||bind[i].w_axis.truncate().distance(bind[hub].w_axis.truncate())<1e-4)),
                "UNVERIFIED: 양쪽 날개와 몸통 연결이 필요합니다.");
        }
        no(q.weapon() == "auto" && scene.holds, "style.weapon: 손에 무기를 들었으니 auto 대신 어느 손인지 밝히세요.");
        no(q.weapon() == "none" && (scene.holds || scene.built_in), "style.weapon이 none인데 손에 무기가 있습니다.");
        no(!matches!(q.weapon(), "none" | "auto") && !scene.holds && !scene.built_in && !(scene.arm_gun && matches!(q.weapon(), "left" | "right")), &format!(
            "style.weapon이 {}인데 손에 보이는 무기가 없습니다. attach_prop으로 먼저 붙이세요.", q.weapon()));
        no(q.strike_bone.as_deref().is_some_and(|b| !scene.has(b)), "style.strike_bone: 이 모델에 없는 본이거나 붙인 무기가 없습니다.");

        let inside = |t: f64| t.is_finite() && t >= 0. && t <= scene.duration;
        let small = |v: &Value| crate::overlay::Target::read(v).ok().flatten().is_some_and(|t|
            t.radius > 0. && t.distance > t.radius && t.radius <= MAX_TARGET_RADIUS && t.height[1] - t.height[0] <= MAX_TARGET_SPAN);
        let size = format!("거리는 반지름보다 멀게, 반지름 {MAX_TARGET_RADIUS}m, 높이 폭 {MAX_TARGET_SPAN}m 이하로 잡으세요.");
        if self.melee() {
            let hits = self.hits();
            no(hits.is_empty(), "hits: 때리는 순간마다 time_s(초)를 적으세요.");
            let both = hits.iter().any(|h| h.simultaneous_both);
            let promised = sense.iter().map(|s| if s.pair && both { 1 } else { s.blows }).max().unwrap_or(1);
            let missed: Vec<String> = unanswered(&events.blows, hits.iter().map(|h| h.time_s), HIT_WINDOW_S).iter().map(|t| format!("{t:.2}초")).collect();
            no(!missed.is_empty(), &format!("hits: 타격 마커는 {}개인데 {}의 타격을 적지 않았습니다. 마커마다 타격을 하나씩 적으세요. 한 타격이 두 마커를 대신할 수 없습니다.", events.blows.len(), missed.join(", ")));
            no(!hits.is_empty() && hits.len() < promised, &format!("hits: 이름은 {promised}번 때리는 공격인데 타격을 {}개만 적었습니다. 양손이 함께 한 번 치면 그 타격에 simultaneous_both를 true로 적으세요.", hits.len()));
            no(hits.iter().any(|h| !inside(h.time_s)), "hits.time_s: 처음 닿을 시각을 클립 안에서 지정하세요.");
            no(hits.windows(2).any(|w| w[1].time_s - w[0].time_s < MIN_HIT_GAP_S - 1e-6), "hits: 시각 순서로 적고 0.2초 이상 띄우세요. 더 가까우면 한 번 닿은 것을 두 번 셀 수 있습니다.");
            no(!hits.is_empty() && !hits.iter().any(|h| h.kind.as_deref().unwrap_or(kind) == kind), "hits: attack_type과 같은 종류의 타격이 하나 이상 있어야 합니다.");
            for (n, h) in hits.iter().enumerate() {
                let n = n + 1;
                let own = h.kind.as_deref().unwrap_or(kind);
                let same = own == kind;
                no(!style::policy::active(&self.style, own, h.time_s),
                    &format!("hits {n}번 타격 시각을 포함하는 활성 구간의 동작이 {own}과 맞지 않습니다."));
                no(!matches!(own, "slash" | "thrust" | "strike"), &format!("hits {n}번 type: slash, thrust, strike 중 하나입니다."));
                no(!small(h.target.as_ref().unwrap_or(&json!(q.target))), &format!("hits {n}번 target: {size}"));
                let floor = match own { "slash" => MIN_SLASH_MPS, "thrust" => MIN_THRUST_MPS, _ => MIN_STRIKE_MPS };
                let locked = scene.slash_speed.filter(|_| kind == "slash").or(q.min_speed_mps).or_else(|| q.power.as_deref().and_then(style::min_speed));
                let asked = h.min_speed_mps.or(locked.filter(|_| same));
                no(asked.is_none_or(|v| !(floor..=100.).contains(&v)), &format!("hits {n}번: {own}의 접촉 속도 기준(min_speed_mps)은 {floor} m/s 이상으로 정하세요."));
                let bone = h.strike_bone.as_deref().or(q.strike_bone.as_deref());
                let sting = own == "thrust" && q.stings();
                no(own == "thrust" && q.animal() && !sting, &format!("hits {n}번: 비사람형의 찌르기는 다족형(multiped)만 됩니다. 머리나 몸으로 들이받으면 strike로 만드세요."));
                no(own == "strike" && bone.is_none(), &format!("hits {n}번 strike_bone: 때리는 본 이름이나 prop_tip을 쓰세요."));
                // Read from the hit alone: the lock holds one bone, and must not lend it to a hit that named none.
                no(sting && h.strike_bone.is_none(), &format!("hits {n}번 strike_bone: 다족형의 찌르기에는 타격마다 찌르는 본을 적으세요."));
                no(sting && h.strike_bone.as_deref().is_some_and(|b| b == "prop_tip" || scene.skeleton.find_bone_by_name(b).is_some_and(|i| !motion_samples::can_sting(scene.skeleton, i))),
                    &format!("hits {n}번 strike_bone: {}", motion_gate::NO_STING));
                no(h.strike_bone.as_deref().is_some_and(|b| !scene.has(b)), &format!("hits {n}번 strike_bone: 이 모델에 없는 본이거나 붙인 무기가 없습니다."));
                no(h.weapon_end.as_deref().is_some_and(|e| !matches!(e, "tip" | "butt") || own != "strike" || bone != Some("prop_tip")),
                    &format!("hits {n}번 weapon_end: strike_bone이 prop_tip인 타격에서 tip이나 butt를 씁니다."));
                no(own != "strike" && !sting && h.strike_bone.is_some(), &format!("hits {n}번 strike_bone은 strike와 다족형의 thrust에만 씁니다."));
                // The butt of a spear has no edge. That it is the butt that lands is measured below the hand.
                no(own == "strike" && h.weapon_end.as_deref() != Some("butt") && bone.is_some_and(|b| scene.blade(b)), "날 있는 무기의 공격은 strike가 아니라 slash 또는 thrust로 만드세요. 자루 끝으로 때리면 weapon_end를 butt로 적으세요.");
                if h.simultaneous_both {
                    no(own != "strike" || bone == Some("prop_tip"), &format!("hits {n}번 simultaneous_both: 두 손이나 두 발로 치는 strike에만 씁니다."));
                    let side = |b: &str| scene.skeleton.find_bone_by_name(b).map(|i| (i, crate::ik::detect_side_from_tokens(&crate::ik::tokenize_bone_name(b))));
                    let ours = bone.and_then(side);
                    let other = bone.and_then(|b| h.other_side(scene.skeleton, b, h.target.as_ref().unwrap_or(&json!(q.target))));
                    let theirs = other.as_ref().and_then(|o| side(&o.0));
                    // A hand pairs with the other hand or what is on it, not with a foot that happens to move. Only a bone
                    // without a twin goes by the side in its name.
                    let twins = ours.zip(theirs).is_some_and(|((a, x), (b, y))| {
                        let under = |a, b| crate::anatomy::under(scene.skeleton, a, b);
                        !under(a, b) && !under(b, a) && match read_body(scene.skeleton).mirror.get(a).copied().flatten() {
                            Some(twin) => under(b, twin),
                            None => x.is_some() && y.is_some() && x != y,
                        }
                    });
                    no(!twins, &format!("hits {n}번 other_bone: strike_bone의 반대쪽 본을 찾지 못했습니다. 왼쪽과 오른쪽의 서로 다른 본을 적으세요."));
                    no(other.as_ref().is_some_and(|o| !small(&o.1)), &format!("hits {n}번 other_target: {size}"));
                    no(other.as_ref().is_some_and(|o| scene.blade(&o.0)), "날 있는 무기의 공격은 strike가 아니라 slash 또는 thrust로 만드세요.");
                }
                no(!h.simultaneous_both && (h.other_bone.is_some() || h.other_target.is_some()), &format!("hits {n}번 other_bone과 other_target은 simultaneous_both가 true일 때만 씁니다."));
                no(h.direction.as_deref().is_some_and(|d| own != "slash" || !matches!(d, "any" | "left" | "right" | "up" | "down")),
                    &format!("hits {n}번 direction은 slash에서 any, left, right, up, down 중 하나입니다."));
            }
        } else {
            no(self.hits.is_some(), "hits는 slash, thrust, strike에만 씁니다.");
        }
        // The name of a mist or a shout alone leaves no weapon to aim. A character that holds one has to aim it.
        let unaimed = kind == "special" && self.effect.is_some() && !scene.holds && !scene.built_in && !scene.gun;
        no(kind == "ranged" && self.shots().is_empty(), "shots: ranged는 쏘거나 던지는 순간을 하나 이상 적으세요. 조준·장전만 하고 쏘지 않는 단계는 setup입니다.");
        // A dose sprayed over the ground is no bullet.
        let sprays = kind == "special" && matches!(self.effect.as_deref(), Some("ground" | "spray"))
            && sense.iter().all(|s| !s.shot || s.stage || s.spread);
        no(fires && kind != "ranged" && !unaimed && !sprays && self.shots().is_empty(), &format!("shots: '{}'은 쏘는 공격 이름입니다. 쏘는 시각과 겨눈 목표를 적으세요.", named(&|s| s.shot && !s.stage)));
        let marked: Vec<(f64, f64)> = events.shots.iter().map(|&t| (t, t)).collect();
        let missed: Vec<String> = unanswered(&marked, self.shots().iter().map(|s| s.time_s), SHOT_MARK_S).iter().map(|t| format!("{t:.2}초")).collect();
        // Whatever is held or not: a marker that says something flies is a shot to be measured.
        no(!missed.is_empty(), &format!("shots: 타임라인에 발사·투척 마커가 {}개 있는데 {}의 발사를 적지 않았습니다. 마커마다 발사를 하나씩, 마커와 같은 시각에 적으세요. 쏘거나 던지지 않는 효과라면 GroundSpike나 Burst 마커를 쓰세요.", marked.len(), missed.join(", ")));
        no(self.shots().windows(2).any(|w| w[1].time_s - w[0].time_s <= SAME_MOMENT_S), "shots: 시각 순서로 적고 한 프레임(1/60초) 넘게 띄우세요. 같은 발사를 두 번 적을 수 없습니다.");
        no(!self.shots().is_empty() && matches!(kind, "none" | "setup"), "shots: 쏘거나 던지면 ranged입니다. setup과 공격 아님에는 쓸 수 없습니다.");
        no(self.shots().iter().any(|s| !inside(s.time_s) || !small(&s.target)), &format!("shots: 시각은 클립 안에서, 목표는 {size}"));
        for (n, s) in self.shots().iter().enumerate() {
            let n = n + 1;
            no(s.kind.as_deref().is_some_and(|k| !matches!(k, "fire" | "throw")), &format!("shots {n}번 type: fire 또는 throw입니다."));
            no(!s.thrown() && !scene.holds && !scene.built_in && !scene.gun, &format!("shots {n}번: 쏠 무기가 손에 없습니다. attach_prop으로 붙이거나, 손으로 던지면 type을 throw로 적으세요."));
            no(s.thrown() != s.bone.is_some(), &format!("shots {n}번 bone: 던지는 손의 본 이름은 throw에만, 그리고 반드시 적으세요."));
            no(s.bone.as_deref().is_some_and(|b| b == "prop_tip" || !scene.has(b)), &format!("shots {n}번 bone: 이 모델에 없는 본입니다."));
        }
        let silent = !events.combat_end && events.traces.is_empty() && events.blows.is_empty() && events.shots.is_empty() && self.hits.is_none() && self.shots.is_none();
        if self.static_pose {
            no(self.accessory_only, "static_pose와 accessory_only는 함께 쓸 수 없습니다.");
            no(kind != "none" || attack || sense.iter().any(|s| s.melee || s.shot || s.armed), "static_pose: 공격에는 쓸 수 없습니다. 이름과 attack_type이 모두 공격이 아니어야 합니다.");
            no(!sense.first().is_some_and(|s| s.pose), "static_pose: 클립 이름이 Pose로 끝나는 정지 자세에만 씁니다.");
            no(!(1. - 1e-6..=MAX_POSE_FRAMES as f64 + 1e-6).contains(&scene.frames) || (scene.frames - scene.frames.round()).abs() > 1e-6, &format!("static_pose: 1~{MAX_POSE_FRAMES}프레임짜리 클립에만 씁니다(지금 {}프레임).", scene.frames));
            no(self.looping, "static_pose: loop는 false로 제출하세요.");
            no(q.gait() || matches!(action, "jump" | "dodge"), "static_pose: 이동 동작에는 쓸 수 없습니다.");
            no(!silent || events.effects > 0, "static_pose: 타격·발사·효과 마커나 hits, shots와 함께 쓸 수 없습니다.");
        }
        if self.accessory_only {
            no(scene.rig == "nonhuman", "accessory_only: 다리 없는 뼈대(nonhuman)는 몸과 부속을 구분할 수 없습니다. 몸 전체의 동작으로 제출하세요.");
            no(!matches!(kind, "none" | "special"), &format!("accessory_only: {kind}에는 쓸 수 없습니다. 몸이 때리거나 쏘지 않는 none과 special에만 씁니다."));
            no(sense.iter().any(|s| s.melee || s.shot || s.armed), "accessory_only: 때리거나 쏘는 이름의 클립에는 쓸 수 없습니다.");
            no(!matches!(action, "gesture" | "idle" | "hit"), "accessory_only: style.action은 gesture, idle, hit 중 하나입니다.");
            no(!silent, "accessory_only: 타격·발사 마커나 hits, shots와 함께 쓸 수 없습니다.");
            no(self.targets().is_empty(), "target_bones: 움직이는 부속 본의 이름을 하나 이상 적으세요.");
            no(!(MIN_ACCESSORY_DEG..=36000.).contains(&self.min_turn()), &format!("min_turn_deg: {MIN_ACCESSORY_DEG}~36000도로 정하세요."));
            for b in self.targets() {
                if let Some(why) = scene.not_an_accessory(b) {
                    no(true, &format!("target_bones: '{b}' {why}"));
                }
            }
        } else {
            no(self.target_bones.is_some() || self.min_turn_deg.is_some(), "target_bones와 min_turn_deg는 accessory_only가 true일 때만 씁니다.");
        }
        no(q.floor_y.is_some_and(|y| y < scene.floor-0.001 || (y - scene.floor).abs() > MAX_FLOOR_SHIFT_M), "style.floor_y가 모델의 실제 바닥보다 낮거나 10cm 넘게 높습니다.");
        out
    }
}

/// The movement of one bone against its parent over a clip.
#[derive(Default)]
struct Turns {
    bone: usize,
    /// Degrees, added up along the way.
    total: f64,
    /// The furthest from the first frame, in degrees, and in millimetres (a change of scale in thousandths).
    away: f64,
    shift_mm: f64,
    /// Degrees per second, reached on `frame`.
    fastest: f64,
    frame: usize,
}

struct Scene<'a> {
    model: Option<&'a str>,
    rig: &'static str,
    holds: bool,
    built_in: bool,
    /// The body itself has a gun, and has it on an arm.
    gun: bool,
    arm_gun: bool,
    skeleton: &'a crate::skeleton::Skeleton,
    meshes: &'a [crate::mesh::MeshPrimitive],
    /// Bones that hold a weapon or a prop, or are one themselves.
    loaded: Vec<usize>,
    /// Hands that hold a weapon with an edge.
    blades: Vec<usize>,
    slash_speed: Option<f32>,
    duration: f64,
    frames: f64,
    looping: bool,
    events: Events,
    floor: f32,
}
impl Scene<'_> {
    /// Can this part of the character be measured at all?
    fn has(&self, bone: &str) -> bool {
        if bone == "prop_tip" { self.holds } else { self.skeleton.find_bone_by_name(bone).is_some() }
    }

    /// Why this bone may not move on a body that is said to stand still.
    fn not_an_accessory(&self, bone: &str) -> Option<&'static str> {
        let s = self.skeleton;
        let Some(b) = s.find_bone_by_name(bone) else { return Some("본이 이 모델에 없습니다.") };
        let below = |i: usize| crate::anatomy::under(s, i, b);
        let body = read_body(s);
        if (0..s.bones.len()).any(|i| below(i) && body.is_flesh(s, i)) {
            return Some("본은 몸통·머리·팔다리·꼬리·날개이거나 그것을 움직입니다. 몸에 매달린 부속만 적으세요.");
        }
        if self.loaded.iter().any(|&w| below(w)) {
            return Some("본에는 무기나 소품이 달려 있습니다. 무기가 움직이면 부속 동작이 아닙니다.");
        }
        let seen = self.meshes.iter().flat_map(|m| &m.vertices).any(|v| (0..4).any(|k| v.weights[k] > 0.1 && below(v.joints[k] as usize)));
        (!seen).then_some("본에는 보이는 표면이 없어 움직여도 화면에서 달라지지 않습니다.")
    }

    /// Does a strike with this bone really use a blade?
    fn blade(&self, bone: &str) -> bool {
        !self.blades.is_empty() && (bone == "prop_tip"
            || self.skeleton.find_bone_by_name(bone).is_some_and(|b| self.blades.iter().any(|&h| crate::anatomy::under(self.skeleton, b, h))))
    }
}

/// Feeds serialised bytes straight to the hash, without building the text first.
struct Digest(std::collections::hash_map::DefaultHasher);
impl std::io::Write for Digest {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.write(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Verdicts of this process only, newest last. A restart asks for the checks again.
type VerdictHistory = (Vec<u64>, Option<HashMap<u64, Value>>);
static VERDICTS: Mutex<VerdictHistory> = Mutex::new((Vec::new(), None));

fn remember(key: u64, report: Value) {
    let mut guard = VERDICTS.lock().unwrap_or_else(|e| e.into_inner());
    let (order, map) = &mut *guard;
    let map = map.get_or_insert_with(HashMap::new);
    if map.insert(key, report).is_none() {
        order.push(key);
    }
    if order.len() > 512 {
        map.remove(&order.remove(0));
    }
}

fn recall(key: u64) -> Option<Value> {
    VERDICTS.lock().unwrap_or_else(|e| e.into_inner()).1.as_ref()?.get(&key).cloned()
}

/// The clip as it was when its intent was accepted.
struct Receipt {
    intent: Value,
    stack: LayerStack,
    props: Vec<SavedProp>,
}
/// Receipts of this process only, oldest first, under numbers that are never used again.
type ReceiptLedger = (u64, Vec<(u64, Arc<Receipt>)>);
static LEDGER: Mutex<ReceiptLedger> = Mutex::new((0, Vec::new()));

fn issue(receipt: Arc<Receipt>) -> u64 {
    let mut guard = LEDGER.lock().unwrap_or_else(|e| e.into_inner());
    guard.0 += 1;
    let number = guard.0;
    guard.1.push((number, receipt));
    // shortcut: the 256 newest receipts, a longer session has to submit its oldest clips again.
    if guard.1.len() > 256 {
        guard.1.remove(0);
    }
    number
}

fn receipt_of(st: &LayerStack) -> Option<Arc<Receipt>> {
    let guard = LEDGER.lock().unwrap_or_else(|e| e.into_inner());
    let found = guard.1.iter().find(|(n, _)| *n == st.receipt)?.1.clone();
    (Some(&found.intent) == st.production_intent.as_ref()).then_some(found)
}

/// A take made from a clip under its intent: another clip with another number, held to the same form.
pub(super) fn carry_receipt(number: u64) -> u64 {
    let found = LEDGER.lock().unwrap_or_else(|e| e.into_inner()).1.iter().find(|(n, _)| *n == number).map(|r| r.1.clone());
    found.map_or(0, issue)
}

impl LayerStack {
    /// The live receipt is never restored from a project file or an old model response.
    pub fn has_chat_intent(&self) -> bool {
        receipt_of(self).is_some() && self.production_intent.as_ref().is_some_and(|v| v["before_edit"] == true)
    }

    /// Renaming an attack does not turn it into something else, whoever renames it.
    pub fn rename(&mut self, to: &str) {
        let from = std::mem::replace(&mut self.base.name, to.to_string());
        self.note_name(&from);
    }

    /// A clip accepted as a loop stays marked as one when its motion is replaced.
    pub fn keep_loop(&mut self) {
        if self.production_intent.as_ref().is_some_and(|v| v["form"]["loop"] == true) {
            self.base.looping = true;
        }
    }

    /// A clip made out of `source` keeps what that one was.
    pub(super) fn descend_from(&mut self, source: &Self) {
        for name in source.known_names() {
            self.note_name(&name);
        }
    }

    /// Remembers a name that promises more than those already known.
    fn note_name(&mut self, from: &str) {
        let old = read_name(from, None);
        let told = |n: &String| {
            let s = read_name(n, None);
            (!old.melee || s.melee) && (!old.armed || s.armed || s.melee) && (!old.shot || s.shot) && (!old.burst || s.burst) && (old.stage || !s.stage) && s.attack && s.blows >= old.blows
                && (old.cruise || !s.cruise) && (old.pair || !s.pair) && (old.empower || !s.empower) && (old.spread || !s.spread)
        };
        if old.attack && !self.known_names().iter().any(told) {
            self.lock_history.push(json!({"event":"rename","from":from}));
        }
    }

    /// Records an explicit legacy unlock for history tests. Resubmission never unlocks automatically.
    pub fn release_intent(&mut self) {
        let before = json!({"intent":self.production_intent});
        self.lock_history.push(json!({"event":"unlock","mcp":false,"before":before,"after":Value::Null}));
    }

    /// The forms accepted for this clip or the ones it came from, since a person last released them.
    fn accepted_forms(&self) -> Result<Vec<Form>, String> {
        let from = self.lock_history.iter().rposition(|e| e["event"] == "unlock" && e["mcp"] == false).map_or(0, |i| i + 1);
        self.lock_history[from..].iter().filter(|e| e["event"] == "intent").map(|e| Form::read(&style::policy::prepare_form(&e["form"])?)).collect()
    }

    /// Does the form in force ask for less than one accepted before? An undo brings an older form back with its receipt,
    /// and that must not take back what was added since.
    fn weakened(&self) -> Option<String> {
        let form = Form::read(&style::policy::prepare_form(&self.production_intent.as_ref()?["form"]).ok()?).ok()?;
        let accepted = match self.accepted_forms() {
            Ok(forms) => forms,
            Err(e) => return Some(format!("이전 접수 조건을 확인할 수 없습니다. {e}")),
        };
        let word = accepted.iter().find_map(|old| form.relaxes(old))?;
        Some(format!("되돌리기로 전에 접수한 의도보다 {word} 조건이 약해졌습니다. redo로 되살리거나, 마지막에 접수한 조건 이상으로 다시 제출하세요."))
    }

    pub(super) fn explicit_move(&self) -> bool {
        self.known_names().iter().any(|n| explicit_move(n))
    }

    pub(super) fn named_side_walk(&self) -> bool {
        self.known_names().iter().any(|n| {
            let words = crate::ik::tokenize_bone_name(n);
            words.iter().any(|w| w == "walk") && words.iter().any(|w| matches!(w.as_str(), "left" | "right"))
        })
    }

    fn known_names(&self) -> Vec<String> {
        let old = self.lock_history.iter().filter(|e| e["event"] == "rename").filter_map(|e| e["from"].as_str().map(str::to_string));
        std::iter::once(self.base.name.clone()).chain(old).collect()
    }
}

/// One line of the report. `problems` hold what was measured, the limit and the frame.
fn row(check: &str, label: &str, status: &str, measured: Value, limit: &str, problems: Vec<Value>) -> Value {
    json!({"check":check,"label":label,"status":status,"measured":measured,"limit":limit,"problems":problems})
}
fn problem(code: &str, message: &str, data: &Value) -> Value {
    json!({"code":code,"message":message,"measured":data.get("value").or_else(|| data.get("count")),
        "limit":data.get("range").or_else(|| data.get("limit")),"frame":data.get("frame"),"fix":remake(code)})
}
fn judged(check: &str, label: &str, value: Option<f64>, ok: impl Fn(f64) -> bool, limit: &str, message: &str) -> Value {
    let status = match value { None => "unverified", Some(v) if ok(v) => "passed", _ => "failed" };
    let problems = if status == "passed" { vec![] } else { vec![problem(check, message, &json!({"value":value,"limit":limit}))] };
    row(check, label, status, json!(value), limit, problems)
}

/// What to change in the clip. Never how to change the limit.
fn remake(code: &str) -> &'static str {
    match code {
        "cross" => "매 주기 한 발을 들어 양 발목이 교차한 뒤 다시 벌어지게 하세요.",
        "run_arm" | "run_braced" => "빈 팔꿈치를 굽혀 같은 쪽 다리와 반대로 흔들고, 양손 지지 때는 가슴과 팔로 반동을 받으세요.",
        "frozen_travel" | "propulsion" | "limb_lock" => "무릎을 굽혀 낮춘 뒤 바닥을 밀고 착지한 다리로 충격을 흡수하세요.",
        "double_skate" | "foot_skate" => "디딘 발목과 발볼을 고정하고 옮길 발은 먼저 드세요.",
        "isolated_arm" | "hit_timing" => "몸통부터 당기고 타격 직전에 가속한 뒤 반동을 이어 주세요.",
        "miss" | "strike_gap_m" | "tip" | "surface" | "contact" => "refine_motion의 hits나 steps로 몸을 더 보내고, 타격 시각의 손·발 키가 목표에 닿게 다시 만드세요.",
        "first_speed_m_s" | "strike_speed" | "thrust_speed" | "sustained_m_s" | "closing_speed_m_s" | "follow_m" => "준비 자세를 더 크게 잡고 타격 직전 구간을 짧게 해 닿는 순간의 속도를 높이세요.",
        "cut_edge" | "edge_error_deg" | "back_edge" | "flat_edge" => "당기는 구간에서 손목과 무기 방향을 미리 돌려 앞날이 목표를 향하게 하세요.",
        "weakened" => "마지막에 접수한 조건을 모두 지키는 동작으로 다시 만드세요.",
        "events" => "마커마다 hits나 shots를 하나씩 적어 새로 제출하고 다시 검사하세요.",
        "submission" => "submit_production_intent로 의도를 접수한 다음 동작을 만드세요.",
        "changed" => "다른 작업이 끝난 뒤 run_production_checks를 다시 실행하세요.",
        "weapon_end" | "grip" => "때리는 끝이 먼저 목표에 닿게 손과 무기의 방향을 다시 잡으세요.",
        "simultaneous" => "두 손이나 두 발의 타격 키를 같은 프레임에 두고 양쪽 모두 목표에 닿게 하세요.",
        "accessory_turn" => "target_bones에 적은 부속의 회전 키를 더 크게, 끊기지 않게 나누어 넣으세요.",
        "body_still" => "몸의 키를 지우고 부속만 움직이거나, 몸도 움직이는 동작이면 accessory_only 없이 새 클립에서 제출하세요.",
        "static_pose" => "기준 자세가 아닌 실제 자세를 만들고 모든 프레임에 같은 자세를 두세요.",
        "aim" => "쏘는 순간 총구나 화살촉이 목표를 향하게 손과 가슴 방향을 다시 잡으세요.",
        "hit_window" => "타격 키의 시각을 의도한 시각에 맞추세요.",
        "max_pos_diff_m" | "max_rot_diff_deg" => "make_seamless_loop로 잇거나 마지막 자세를 첫 자세와 같게 다시 만드세요.",
        c if c.contains("floor") => "발·무기 높이를 올리고 keep_above_floor 또는 손 경로를 다시 잡으세요.",
        c if c.starts_with("body.") || c.contains("knee") => "표시된 프레임의 관절이 꺾이는 방향과 각도를 사람이 할 수 있는 범위로 다시 잡으세요.",
        c if c.contains("spike") || c.contains("snap") || c.contains("flip") || c.contains("rapid") || c == "fastest_joint" => "표시된 프레임 앞뒤 키를 고르게 나누고 fix_flips로 회전 반전을 없애세요.",
        c if c.contains("slip") => "디딘 발을 고정하고 걸음 속도와 이동 속도를 맞추세요.",
        "score" | "score_genre" | "score_motion" => "보고서에서 점수가 낮은 항목부터 자세·박자·무게 이동을 다시 만드세요.",
        "intent" | "name" => "새 클립에서 실제 목적에 맞는 의도를 다시 제출하고 처음부터 만드세요.",
        _ => "표시된 프레임의 자세와 앞뒤 키를 고친 뒤 다시 검사하세요.",
    }
}

fn text_of(v: &Value) -> String {
    match v {
        Value::Null => "측정 안 됨".into(),
        Value::Number(n) => n.as_f64().map_or_else(|| n.to_string(), |x| format!("{}", (x * 1000.).round() / 1000.)),
        Value::String(s) => s.clone(),
        Value::Array(a) => a.iter().map(text_of).collect::<Vec<_>>().join("~"),
        other => other.to_string(),
    }
}

/// The failed checks of a report in words, for an error a caller can act on.
fn explain(report: &Value) -> String {
    let mut lines = Vec::new();
    for r in report["checks"].as_array().into_iter().flatten().filter(|r| r["status"] == "failed" || r["status"] == "unverified") {
        for p in r["problems"].as_array().into_iter().flatten().take(3) {
            let mut line = format!("[{} {}] {}", r["check"].as_str().unwrap_or_default(), p["code"].as_str().unwrap_or_default(), p["message"].as_str().unwrap_or_default());
            if !p["measured"].is_null() || !p["limit"].is_null() {
                line += &format!(" (실측 {}, 기준 {})", text_of(&p["measured"]), text_of(&p["limit"]));
            }
            if let Some(f) = p["frame"].as_u64() {
                line += &format!(" {f}프레임");
            }
            if let Some(fix) = p["fix"].as_str() {
                line += &format!(" → {fix}");
            }
            if !lines.contains(&line) {
                lines.push(line);
            }
        }
    }
    let more = lines.len().saturating_sub(6);
    lines.truncate(6);
    if more > 0 {
        lines.push(format!("외 {more}건은 run_production_checks 결과를 보세요."));
    }
    lines.join("\n  ")
}

/// A texture is shared and never changes in place while something else points at it, so it is read once.
fn texture_digest(rgba: &Arc<Vec<u8>>) -> u64 {
    static KNOWN: Mutex<Vec<(Weak<Vec<u8>>, u64)>> = Mutex::new(Vec::new());
    let mut known = KNOWN.lock().unwrap_or_else(|e| e.into_inner());
    known.retain(|(w, _)| w.strong_count() > 0);
    if let Some((_, h)) = known.iter().find(|(w, _)| std::ptr::eq(w.as_ptr(), Arc::as_ptr(rgba))) {
        return *h;
    }
    let mut h = std::collections::hash_map::DefaultHasher::new();
    h.write(rgba);
    known.push((Arc::downgrade(rgba), h.finish()));
    h.finish()
}

impl AnimSession {
    fn production_scene(&self, st: &LayerStack) -> Result<Scene<'_>, String> {
        let model = self.model.as_ref().ok_or("로드된 모델이 없습니다.")?;
        let s = &model.skeleton;
        let hands = crate::motion_ops::find_hand_pair(s).map(|(r, l)| [r, l]);
        let hand_of = |bone: usize| hands.into_iter().flatten().find(|&h| bone < s.bones.len() && crate::anatomy::under(s, bone, h));
        let mut armed = Vec::new();
        for p in self.props.iter().filter(|p| p.visible) {
            if let Some(h) = hand_of(p.socket_bone) {
                armed.push((h, saved_prop_weapon(p, Some(s))?.edge.is_some()));
            }
        }
        // A blade that is part of the skin is one as well.
        let own_blade = self.skinned_weapon().filter(|w| w.0.edge.is_some()).and_then(|w| hand_of(w.0.bone));
        let unit = crate::anatomy::physical_metres_per_unit(s);
        let low = model.compute_bounds().0.y * unit;
        let rig = motion_samples::review_rig(s);
        let weapons = motion_samples::weapon_bones(model);
        let guns = motion_samples::gun_bones(model);
        Ok(Scene {
            model: Some(&model.name),
            rig: if rig.legless { "nonhuman" } else { rig.kind },
            holds: !armed.is_empty(),
            built_in: weapons.iter().any(|&b| hand_of(b).is_some()),
            gun: !guns.is_empty(),
            arm_gun: guns.iter().any(|&b| hand_of(b).is_some()),
            meshes: &model.primitives,
            loaded: weapons.into_iter().chain(self.props.iter().filter(|p| p.visible).map(|p| p.socket_bone)).collect(),
            blades: armed.iter().filter(|a| a.1).map(|a| a.0).chain(own_blade).collect(),
            skeleton: s,
            slash_speed: st.slash_intent.as_ref().and_then(|v| v["min_speed_mps"].as_f64()).map(|v| v as f32),
            duration: st.duration(),
            frames: st.duration() * f64::from(st.fps()),
            looping: st.base.looping,
            events: read_markers(st),
            floor: if low.is_finite() { low } else { 0. },
        })
    }

    /// Everything the checks read that all clips share. A file that cannot be read is an error, not an empty prop.
    fn production_scene_digest(&self) -> Result<u64, String> {
        use std::io::Write;
        let model = self.model.as_ref().ok_or("로드된 모델이 없습니다.")?;
        let mut out = Digest(Default::default());
        let text = |e: serde_json::Error| e.to_string();
        let bytes = |e: std::io::Error| e.to_string();
        serde_json::to_writer(&mut out, &(POLICY, env!("CARGO_PKG_VERSION"), &model.name, &model.skeleton)).map_err(text)?;
        for p in &model.primitives {
            serde_json::to_writer(&mut out, &(&p.name, p.vertices.len(), p.indices.len(), p.material_index)).map_err(text)?;
            out.write_all(bytemuck::cast_slice(&p.vertices)).map_err(bytes)?;
            out.write_all(bytemuck::cast_slice(&p.indices)).map_err(bytes)?;
            for m in &p.morph_targets {
                serde_json::to_writer(&mut out, &(&m.name, m.position_deltas.len(), m.normal_deltas.len())).map_err(text)?;
                out.write_all(bytemuck::cast_slice(&m.position_deltas)).map_err(bytes)?;
                out.write_all(bytemuck::cast_slice(&m.normal_deltas)).map_err(bytes)?;
            }
        }
        for m in &model.materials {
            let picture = m.base_color_texture.as_ref().map(|t| (t.width, t.height, texture_digest(&t.rgba)));
            serde_json::to_writer(&mut out, &(&m.name, m.base_color, m.metallic, m.roughness, m.emissive, m.alpha_cutoff, picture)).map_err(text)?;
        }
        for p in &self.props {
            // The bytes, not the date: a mesh replaced at the same path is another weapon.
            out.write_all(&prop_file(&p.source)?.unwrap_or_default()).map_err(bytes)?;
        }
        serde_json::to_writer(&mut out, &(&self.colliders, self.ik_limits, &self.joint_limits, &self.anatomical_joint_limits, &self.main_joint_overrides)).map_err(text)?;
        Ok(out.0.finish())
    }

    /// Everything the checks read for clip `i`, and nothing that only the editor shows.
    fn production_fingerprint(&self, i: usize, scene: u64) -> Result<u64, String> {
        let mut st = self.stacks.get(i).ok_or("클립을 찾을 수 없습니다.")?.clone();
        st.active_layer = None;
        let mut props = self.props.clone();
        for p in &mut props {
            p.tracks.retain(|t| t.clip == i);
            p.tracks.iter_mut().for_each(|t| t.clip = 0);
        }
        let mut out = Digest(Default::default());
        // Two clips that look the same are still two clips: each has its own receipt.
        serde_json::to_writer(&mut out, &(POLICY, scene, st.receipt, &st, &props)).map_err(|e| e.to_string())?;
        Ok(out.0.finish())
    }

    /// Did the motion of the active clip really change since its intent was accepted? Only what can be seen counts:
    /// a marker, a name, an empty layer, another length or a key that holds the value already there moves nothing.
    fn made_since(&self, then: &Receipt) -> bool {
        let (Some(model), Some(i), Some(now)) = (self.model.as_ref(), self.active_stack, self.current_stack()) else { return false };
        let (s, old) = (&model.skeleton, &then.stack);
        let fps = f64::from(now.fps());
        let faces = model.morph_target_names();
        let face = |st: &LayerStack, t: f64| -> Vec<f32> {
            faces.iter().map(|n| st.morph_tracks.get(n).map_or(0., |keys| crate::audio::sample_morph_track(keys, t))).collect()
        };
        let moved = |a: &Transform, b: &Transform| a.rotation.angle_between(b.rotation) > 0.1f32.to_radians()
            || a.translation.distance(b.translation) > 5e-4 || a.scale.distance(b.scale) > 1e-3;
        let held = |p: &SavedProp, clip: Option<usize>, t: f64| p.tracks.iter().find(|k| k.bone.is_none() && clip.is_none_or(|c| k.clip == c))
            .and_then(|k| crate::motion_ops::PropTrack::sample_keys(&k.keys, t)).unwrap_or(p.local_offset);
        (0..=(now.duration() * fps).round() as usize).any(|f| {
            let t = f as f64 / fps;
            now.evaluate(s, t).iter().zip(&old.evaluate(s, t)).any(|(a, b)| moved(a, b))
                || face(now, t).iter().zip(face(old, t)).any(|(a, b)| (a - b).abs() > 1e-2)
                // Two props of one file on one bone cannot be told apart, so one was moved only when it stands where none of them stood.
                || self.props.iter().filter(|p| p.visible).any(|p| {
                    let mut was = then.props.iter().filter(|o| o.source == p.source && o.socket_bone == p.socket_bone).peekable();
                    was.peek().is_some() && was.all(|o| moved(&held(p, Some(i), t), &held(o, None, t)))
                })
        })
    }

    pub(super) fn submit_production_intent(&mut self, params: &Value) -> Result<Value, String> {
        let mut canonical=style::policy::prepare_form(params)?;
        let source=self.current_stack().ok_or("먼저 클립을 만드세요.")?;
        style::policy::bind(&mut canonical["style"],source.duration(),source.fps())?;
        let timeline=style::policy::validate(&canonical["style"],&canonical,f64::from(source.fps()))?;
        let mut form = Form::read(&canonical)?;
        if form.style.get("loop_required").is_none_or(Value::is_null) {
            form.style["loop_required"] = json!(form.looping);
        }
        // Each hit of a creature names its own sting. The lock keeps the first one.
        if form.style["action"] == "thrust" && form.style["rig"] == "multiped" && form.style.get("strike_bone").is_none_or(Value::is_null) {
            if let Some(b) = form.hits().iter().find_map(|h| h.strike_bone.clone()) {
                form.style["strike_bone"] = json!(b);
            }
        }
        let brief = style::resolve_for(&form.style, &form.attack_type)?;
        let request = &brief.request;
        let st = self.current_stack().ok_or("먼저 클립을 만드세요.")?;
        let mut scene = self.production_scene(st)?;
        // Before the lock a slash is held to the speed in the form; afterwards to the locked one.
        scene.slash_speed = scene.slash_speed.or(request.min_speed_mps);
        let mut wrong = form.conflicts(request, &st.known_names(), &scene, false);
        if !request.animal() && st.named_side_walk() && request.action != "side_step" {
            wrong.push("Walk_Left/Right는 style.action을 side_step으로 제출하세요.".into());
        }
        wrong.extend(self.lock_differs(st, &form.style));
        let accepted = st.accepted_forms()?;
        if let Some(word) = accepted.iter().find_map(|old| form.relaxes(old)) {
            wrong.push(format!("전에 접수한 의도보다 {word} 조건을 낮추거나 바꿨습니다. 되돌리기를 해도 처음 조건은 남습니다. 다른 동작이면 새 클립에서 처음부터 제출하세요."));
        } else if accepted.last().is_some_and(|old| old.conditions() != form.conditions()) && !form.change_reason.as_deref().is_some_and(says_something) {
            wrong.push("change_reason: 전에 접수한 조건을 바꾸는 이유를 10자 이상으로 쓰세요.".into());
        }
        if !wrong.is_empty() {
            return Err(format!("제작 의도를 받지 않았습니다.\n- {}", wrong.join("\n- ")));
        }
        // Says whether the clip was still empty. Whether it was made afterwards is measured from the receipt.
        let before_edit = st.layers.is_empty() && st.base.tracks.iter().all(|t| t.translations.len() <= 1 && t.rotations.len() <= 1 && t.scales.len() <= 1);
        let mut id = Digest(Default::default());
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
        serde_json::to_writer(&mut id, &(&st.base.name, now.to_string(), &form)).map_err(|e| e.to_string())?;
        let id = format!("{:016x}", id.0.finish());
        let hit_ids: Vec<String> = (1..=form.hits().len()).map(|n| format!("{id}-{n}")).collect();
        let previous = st.lock_history.iter().rfind(|e| e["event"] == "intent").map(|e| e["id"].clone());
        let event = json!({"event":"intent","id":id,"previous":previous,"hit_ids":hit_ids,"change_reason":form.change_reason,"form":form});
        let saved = json!({"policy":POLICY,"timeline":timeline,"id":id,"before_edit":before_edit,"hit_ids":hit_ids,"form":form});
        if st.motion_style.is_none() {
            self.lock_resolved_style(&form.style, brief)?;
        } else {
            self.record_history("MCP submit_production_intent");
        }
        let clip = self.active_stack.unwrap();
        let mut props = self.props.clone();
        props.iter_mut().for_each(|p| p.tracks.retain(|t| t.clip == clip));
        let st = self.current_stack_mut().unwrap();
        // Before the receipt remembers the clip: the mark alone is not a motion that was made.
        st.base.looping = form.looping;
        st.production_intent = Some(saved.clone());
        st.lock_history.push(event);
        st.receipt = issue(Arc::new(Receipt { intent: saved.clone(), stack: st.clone(), props }));
        Ok(json!({"status":"submitted","intent":saved,"locked":st.motion_style,
            "next":"이제부터 만든 동작만 내보낼 수 있습니다. 동작을 만든 뒤 run_production_checks를 통과하세요. 통과한 뒤 고치거나 프로젝트를 다시 열면 다시 접수하고 검사하세요."}))
    }

    /// The form may say more than an older lock did, never something else.
    fn lock_differs(&self, st: &LayerStack, asked: &Value) -> Vec<String> {
        let Some(lock) = st.motion_style.as_ref().map(|b| &b["request"]) else { return vec![] };
        let normalized = match style::policy::normalize(lock) {
            Ok(v) => v,
            Err(e) => return vec![e],
        };
        let lock = &normalized;
        let same = |key: &str, a: &Value| {
            let b = &lock[key];
            // A typed lock writes null for omitted optional bands. Compare exact typed values.
            if key == "overrides" {
                let typed = |v: &Value| serde_json::from_value::<std::collections::BTreeMap<String,style::Override>>(v.clone());
                return matches!((typed(a),typed(b)), (Ok(x),Ok(y)) if x==y);
            }
            if matches!(key,"segments"|"contacts"|"windows"){
                return !style::policy::weaker(lock,asked) && !style::policy::weaker(asked,lock);
            }
            alike(a, b) || match key {
                "rig" => b.is_null() && a == "human",
                "weapon" => b.is_null() || b == "auto",
                "loop_required" => a.as_bool().unwrap_or_default() == b.as_bool().unwrap_or_default(),
                "min_speed_mps" => b.is_null() && st.slash_intent.as_ref().is_some_and(|s| s[key].as_f64() == a.as_f64()),
                _ => a.is_null(),
            }
        };
        if style::policy::weaker(lock,asked){return vec!["잠긴 부위 또는 사건창이 누락되었거나 약해졌습니다.".into()]}
        asked.as_object().into_iter().flatten().filter(|(k, v)| !same(k, v))
            .map(|(k, v)| format!("이미 잠긴 {k}({})과 제출한 값({})이 다릅니다. 새 클립에서 의도를 다시 제출하세요.", text_of(&lock[k]), text_of(v))).collect()
    }

    /// The submitted form read again against the clip as it is now.
    fn current_form(&self) -> Result<(Form, Request), Vec<String>> {
        let one = |e: String| vec![e];
        let st = self.current_stack().ok_or_else(|| one("활성 클립이 없습니다.".into()))?;
        let saved = st.production_intent.as_ref()
            .ok_or_else(|| one("제작 의도를 제출하지 않았습니다. submit_production_intent로 먼저 제출하세요.".into()))?;
        let form = Form::read(&style::policy::prepare_form(&saved["form"]).map_err(one)?).map_err(one)?;
        let lock = st.motion_style.as_ref().ok_or_else(|| one("제작 의도와 함께 잠근 동작 스타일이 없습니다.".into()))?;
        style::policy::validate(&form.style,&json!(form),f64::from(st.fps())).map_err(one)?;
        let normalized = style::policy::normalize(&lock["request"]).map_err(one)?;
        let mut q = style::resolve_for(&normalized, &form.attack_type).map_err(one)?.request;
        let asked = style::resolve_for(&form.style, &form.attack_type).map_err(one)?.request;
        let scene = self.production_scene(st).map_err(one)?;
        // An older lock may leave the hand open; the form names it.
        if q.weapon() == "auto" {
            q.weapon = asked.weapon;
        }
        if form.style["segments"].is_array()&&form.style["duration_s"].as_f64().is_none_or(|d|(st.duration()-d).abs()>1e-6){
            return Err(one("잠긴 타임라인 길이 불일치".into()))
        }
        let mut wrong = form.conflicts(&q, &st.known_names(), &scene, true);
        wrong.extend(self.lock_differs(st, &form.style));
        if wrong.is_empty() { Ok((form, q)) } else { Err(wrong) }
    }

    /// The fastest end of anything held, against the body, with the prop keys of each frame.
    fn weapon_speed(&self) -> Result<Option<(f64, usize)>, String> {
        let (Some(model), Some(st)) = (self.model.as_ref(), self.current_stack()) else { return Ok(None) };
        let s = &model.skeleton;
        let Some((r, l)) = crate::motion_ops::find_hand_pair(s) else { return Ok(None) };
        let in_hand = |b: usize| [r, l].iter().any(|&h| crate::anatomy::under(s, b, h));
        let held = (0..self.props.len()).filter(|&i| self.props[i].visible && in_hand(self.props[i].socket_bone))
            .map(|i| self.held(i)).collect::<Result<Vec<_>, _>>()?;
        // A weapon that is part of the skin swings like any other: the joints below it and its surface.
        let hulls = model.compute_bone_local_hulls();
        let skinned: Vec<(usize, Vec3)> = motion_samples::weapon_bones(model).into_iter().filter(|&b| in_hand(b))
            .flat_map(|w| (0..s.bones.len()).filter(move |&b| crate::anatomy::under(s, b, w)))
            .flat_map(|b| hulls.get(b).into_iter().flatten().copied().chain([Vec3::ZERO]).map(move |p| (b, p))).collect();
        if held.is_empty() && skinned.is_empty() {
            return Ok(None);
        }
        let hub = motion_samples::body_center(s).ok_or("골반이나 몸체 중심을 찾지 못했습니다.")?;
        let unit = crate::anatomy::physical_metres_per_unit(s);
        let n = (st.duration() * f64::from(st.fps())).round() as usize;
        let mut last: Option<Vec<Vec3>> = None;
        let mut best = (0f32, 0);
        for i in 0..=n {
            let t = i as f64 / f64::from(st.fps());
            let w = s.compute_world_matrices(&st.evaluate(s, t));
            let ends: Vec<Vec3> = held.iter().flat_map(|h| h.at(&w, t)).chain(skinned.iter().map(|&(b, p)| w[b].transform_point3(p))).map(|p| (p - w[hub].w_axis.truncate()) * unit).collect();
            let fastest = last.iter().flatten().zip(&ends).map(|(a, b)| a.distance(*b) * st.fps()).fold(0., f32::max);
            if !fastest.is_finite() || ends.iter().any(|p| !p.is_finite()) {
                return Err("무기 끝의 위치를 계산할 수 없습니다.".into());
            }
            if fastest > best.0 {
                best = (fastest, i);
            }
            last = Some(ends);
        }
        Ok(Some((f64::from(best.0), best.1)))
    }

    fn check_production(&mut self) -> Value {
        let mut rows = Vec::new();
        let mut score = Value::Null;
        if self.current_stack().is_some_and(|s| s.production_intent.is_some()) {
            let receipt = self.current_stack().and_then(receipt_of);
            let (state, why) = match &receipt {
                None => ("unverified", NO_RECEIPT),
                Some(r) if !self.made_since(r) => ("failed", "의도를 접수한 뒤로 동작이 바뀌지 않았습니다. 이미 있던 동작에 의도만 붙일 수 없습니다. 접수한 의도에 맞게 다시 만드세요."),
                _ => ("passed", ""),
            };
            let weakened = self.current_stack().and_then(LayerStack::weakened);
            if let Some(why) = &weakened {
                rows.push(row("accepted", "접수한 조건", "unverified", Value::Null, "전에 접수한 조건 이상", vec![problem("weakened", why, &Value::Null)]));
            }
            rows.push(row("submission", "접수 순서", state, Value::Null, "접수한 뒤 만든 동작",
                if why.is_empty() { vec![] } else { vec![problem("submission", why, &Value::Null)] }));
        }
        match self.current_form() {
            Err(wrong) => rows.push(row("intent", "제작 의도", "failed", Value::Null, "양식 전부",
                wrong.iter().map(|w| problem("intent", w, &Value::Null)).collect())),
            Ok((form, q)) => {
                rows.push(row("intent", "제작 의도", "passed", json!(form.attack_type), "이름·동작·무기와 일치", vec![]));
                if let Err(e) = self.fill_rows(&form, &q, &mut rows, &mut score) {
                    rows.push(row("measurement", "측정", "unverified", Value::Null, "측정 가능", vec![problem("measurement", &e, &Value::Null)]));
                }
            }
        }
        let failed: Vec<&str> = rows.iter().filter(|r| r["status"] == "failed" || r["status"] == "unverified").filter_map(|r| r["check"].as_str()).collect();
        let status = if failed.is_empty() { "passed" } else if rows.iter().any(|r| r["status"] == "failed") { "failed" } else { "unverified" };
        let next = if failed.is_empty() { "이 상태 그대로 내보낼 수 있습니다. 고치면 다시 검사하세요." } else { REMAKE };
        let st = self.current_stack();
        json!({"policy":POLICY,"status":status,"clip_index":self.active_stack,"clip":st.map(|s| &s.base.name),
            "intent":st.and_then(|s| s.production_intent.as_ref()),"score":score,"failed":failed,"checks":rows,"next":next})
    }

    pub(super) fn current_attack_evidence(&self)->Result<Vec<Value>,String>{
        let mut attacks=Vec::new();
        if let Ok((form,q))=self.current_form() {
            if form.melee(){self.attack_rows(&form,&q,&mut attacks)?;}
        }
        Ok(attacks)
    }

    fn fill_rows(&mut self, form: &Form, q: &Request, rows: &mut Vec<Value>, score: &mut Value) -> Result<(), String> {
        let human = !q.animal();
        let armless = motion_samples::review_rig(&self.model.as_ref().ok_or("로드된 모델이 없습니다.")?.skeleton).armless;
        let scope = form.scope();
        // finalize_motion includes validate_slash. Finalize the slash separately below.
        let mut attacks=Vec::new();
        if form.melee() {self.attack_rows(form,q,&mut attacks)?;}
        let verdict = self.motion_verdict_of(true, &json!({}), scope,&attacks)?;
        *score = verdict["score"].clone();
        self.window_evidence(q,rows);
        if verdict["policy13"].is_object(){
            rows.push(row("style_diagnostics","구간별 동작 참고값","advisory",verdict["policy13"].clone(),"점수 제외",vec![]));
        }
        let blocking: Vec<&Value> = verdict["issues"].as_array().into_iter().flatten().filter(|i| i["blocking"] == true).collect();
        let list = |pick: &dyn Fn(&Value) -> bool| -> Vec<Value> {
            blocking.iter().filter(|i| pick(i)).map(|i| {
                let data = if i["data"].is_object() { i["data"].clone() } else { json!({"value":i["data"]}) };
                let mut p = problem(i["code"].as_str().unwrap_or_default(), i["message"].as_str().unwrap_or_default(), &data);
                p["severity"] = i["severity"].clone();
                p["data"] = data;
                p
            }).collect()
        };
        for (check, label) in [("check_body_limits", "신체 한계"), ("analyze_upper_body", "상체"), ("analyze_dynamics", "연속성·힘 전달")] {
            if form.static_pose && check == "analyze_dynamics" {
                rows.push(row(check, label, "not_applicable", Value::Null, "한 자세라 힘의 전달을 재지 않습니다.", vec![]));
                continue;
            }
            if !human && check != "analyze_dynamics" {
                rows.push(row(check, label, "not_applicable", Value::Null, "사람형 전용 검사입니다. 비사람형은 finalize_motion의 다리 길이·겹침·바닥 검사를 받습니다.", vec![]));
                continue;
            }
            if check == "analyze_upper_body" && armless {
                rows.push(row(check, label, "not_applicable", Value::Null, "팔과 손이 없는 두 발 몸입니다. 다리·바닥·반복·튐·타격은 그대로 검사합니다.", vec![]));
                continue;
            }
            let mut bad = list(&|i| i["source"] == check);
            if check == "check_body_limits" {
                // The body check only advises about a knee held the wrong way, since it may be how the rig was built.
                let body = self.run_tool(check, &json!({}))?;
                for (joint, peak) in body["peaks"].as_object().into_iter().flatten().filter(|(j, _)| j.contains("무릎")) {
                    if peak["lean"][0].as_f64().is_some_and(|v| v > MAX_REVERSED_KNEE_DEG) {
                        bad.push(problem("reversed_knee", &format!("{joint}이 앞으로 꺾입니다."), &json!({"value":peak["lean"][0],"limit":MAX_REVERSED_KNEE_DEG})));
                    }
                }
            }
            rows.push(row(check, label, if bad.is_empty() { "passed" } else { "failed" }, json!(bad.len()), if check == "check_body_limits" { "차단 0건, 무릎 역꺾임 10° 이하" } else { "차단 0건" }, bad));
        }
        let state = if verdict["status"] == "finalized" { "passed" } else if verdict["status"] == "unverified" { "unverified" } else { "failed" };
        if form.attack_type == "slash" || q.has_action("slash") {
            let validation = &verdict["validate_slash"];
            let finalized = if validation.is_object() {
                self.validate_slash("finalize_slash", &json!({}))?
            } else { Value::Null };
            for (check, label, result, expected) in [
                ("validate_slash", "검격 검사", validation, "passed"),
                ("finalize_slash", "검격 완성 판정", &finalized, "finalized"),
            ] {
                let status = match result["status"].as_str() {
                    Some(s) if s == expected => "passed",
                    Some("blocked") => "failed",
                    _ => "unverified",
                };
                let mut problems: Vec<_> = result["issues"].as_array().into_iter().flatten()
                    .filter(|v| v["blocking"] == true)
                    .map(|i| problem(i["code"].as_str().unwrap_or(check), i["message"].as_str().unwrap_or_default(), &i["data"]))
                    .collect();
                if !result.is_object() {
                    problems.push(problem(check, "검격 검사를 실행할 수 없습니다. 잠금과 무기를 확인하세요.", &Value::Null));
                }
                rows.push(row(check, label, status, result["blocking_count"].clone(), "차단 0건", problems));
            }
        }
        let names = [("validate_motion", "동작 검사"), ("finalize_motion", "동작 완성 판정")];
        for (n, (check, label)) in names.iter().enumerate() {
            let bad = if n == 1 { list(&|i| i["source"].is_null()) } else { vec![] };
            rows.push(row(check, label, state, verdict["blocking_count"].clone(), "차단 0건", bad));
        }
        rows.push(judged("score", "품질 점수", verdict["score"].as_f64(), |v| v >= MIN_QUALITY, "75점 이상", "완성도 점수가 낮습니다."));

        // An older lock may say `auto`; the form then names the hand, and that has to be true.
        let held = verdict["measurements"]["weapon_hand"].as_str();
        let right = match q.weapon() {
            "right" | "greatsword" => held == Some("right"),
            "left" => held == Some("left"),
            "two_hand" => held.is_some(),
            "none" => held.is_none(),
            _ => true,
        };
        rows.push(row("weapon_hand", "무기를 든 손", if right { "passed" } else { "failed" }, json!(held), q.weapon(),
            if right { vec![] } else { vec![problem("hand", "의도에 적은 손과 무기를 든 손이 다릅니다.", &Value::Null)] }));

        // Loop: the verdict already measured it, with the travel of a moving gait taken out.
        if form.looping {
            let found: Vec<&Value> = verdict["checks"].as_array().into_iter().flatten()
                .filter(|c| c["code"] == "max_pos_diff_m" || c["code"] == "max_rot_diff_deg").collect();
            let ok = found.len() == 2 && found.iter().all(|c| c["passed"] == true);
            let bad = if found.len() < 2 { vec![problem("loop", "반복 연결을 측정하지 못했습니다.", &Value::Null)] }
                else { list(&|i| i["code"] == "max_pos_diff_m" || i["code"] == "max_rot_diff_deg") };
            rows.push(row("check_loop", "반복 연결", if ok { "passed" } else { "failed" },
                json!(found.iter().map(|c| c["value"]["value"].clone()).collect::<Vec<_>>()), "위치 0.01m, 회전 2° 이하", bad));
        } else {
            rows.push(row("check_loop", "반복 연결", "not_applicable", Value::Null, "반복하지 않는 동작", vec![]));
        }

        if q.review_family() == "nonhuman" {
            rows.push(row("support", "지지발", "not_applicable", Value::Null, "디딜 다리가 없는 뼈대입니다. 바닥 관통은 표면 전체를 0mm로 잽니다.", vec![]));
        }
        let airborne = verdict["flight"].is_object();
        if airborne {
            rows.push(row("support", "지지발", "not_applicable", Value::Null, "발이 한 번도 닿지 않는 비행입니다. 떠 있는 높이와 날갯짓을 대신 잽니다.", vec![]));
        }
        if airborne || q.review_family() == "nonhuman" || scope != Scope::Motion {
            let gap = self.floor_gap()?;
            let mut r = judged("floor_contact", "바닥 관통", Some(gap.depth_mm), |v| v <= FLOOR_MM, "0mm", "몸의 표면이 바닥 아래로 내려갑니다.");
            if let Some(p) = r["problems"].get_mut(0) {
                p["frame"] = json!(gap.frame);
            }
            rows.push(r);
        }
        if scope != Scope::Motion {
            self.still_rows(form, rows)?;
        }

        let s = &self.model.as_ref().unwrap().skeleton;
        let focus = match q.strike_bone.as_deref() {
            Some(b) => self.resolve_moving_point(&json!(b))?.0,
            None => self.grip_bone().or_else(|| crate::motion_ops::find_hand_pair(s).map(|(r, l)| if q.weapon() == "left" { l } else { r }))
                .or_else(|| motion_samples::body_center(s)).ok_or("검토할 본을 찾지 못했습니다.")?,
        };
        let mut review = crate::motion_review::review(self, &json!({"bone":focus}))?;
        // That reading follows limbs. Where the parts that move are none, every bone is followed.
        if airborne || armless || scope == Scope::Accessory || q.review_family() == "nonhuman" || crate::limbs::read_body(s).limbs.is_empty() {
            if let Some(t) = self.local_turns()?.into_iter().max_by(|a, b| a.fastest.total_cmp(&b.fastest)).filter(|t| t.fastest > 0.) {
                review["current"]["fastest_joint"] = json!({"bone":s.bones[t.bone].name,"degrees_per_second":t.fastest,"frame":t.frame});
            }
        }
        // The reading names no joint only when none of them turned at all. Anything else missing was not measured.
        let fastest = match &review["current"] {
            Value::Object(o) => match o.get("fastest_joint") {
                Some(Value::Null) => Some(0.),
                Some(joint) => joint["degrees_per_second"].as_f64().filter(|v| v.is_finite()),
                None => None,
            },
            _ => None,
        };
        if form.static_pose {
            rows.push(row("review_motion", "관절 속도", "not_applicable", Value::Null, "정지 자세는 움직임이 없는지 따로 확인합니다.", vec![]));
        } else {
            rows.push(judged("review_motion", "관절 속도", fastest, |v| v <= MAX_JOINT_DEG_S, "초당 2400° 이하",
                &format!("{}이(가) 한순간에 튑니다.", review["current"]["fastest_joint"]["bone"].as_str().unwrap_or("관절"))));
        }
        let genre = match (q.review_family(), q.action.as_str()) {
            ("quadruped", _) => Some("quadruped"),
            ("human", _) if q.gait() => Some("locomotion"),
            ("human", "hit" | "death") => Some("hit_reaction"),
            ("human", _) => Some("idle_acting"),
            _ => None,
        };
        rows.push(match genre {
            Some(g) => judged("score_genre", "장르 점수", self.run_tool("score_genre", &json!({"genre":g}))?["total_score"].as_f64(),
                |v| v >= MIN_GENRE, "45점 이상", "같은 종류의 동작과 비교한 점수가 낮습니다."),
            None => row("score_genre", "장르 점수", "not_applicable", Value::Null, "이 뼈대에 맞는 비교 장르가 없습니다.", vec![]),
        });

        if form.melee() {
            rows.extend(attacks);
        } else {
            rows.push(row("review_attack", "공격 검사", "not_applicable", Value::Null, "직접 때리는 동작이 아닙니다.", vec![]));
            if let Some((speed, frame)) = self.weapon_speed()? {
                let limit = if q.actions().all(|a| matches!(a, "hit" | "death")) { FLUNG_WEAPON_MPS } else { HIDDEN_BLOW_MPS };
                let mut r = judged("hidden_attack", "숨긴 공격", Some(speed), |v| v < limit, &format!("무기 끝 {limit} m/s 미만"),
                    "공격이 아니라고 했지만 무기를 타격 속도로 휘두릅니다. 실제 공격 종류로 다시 제출하세요.");
                if let Some(p) = r["problems"].get_mut(0) {
                    p["frame"] = json!(frame);
                    p["fix"] = json!(remake("intent"));
                }
                rows.push(r);
            }
        }
        for (n, shot) in form.shots().iter().enumerate() {
            let (most, limit, why) = if shot.thrown() { (MAX_THROW_ERROR_DEG, "60° 이하, 손 2 m/s 이상", "던지는 손이 목표 쪽으로 움직이지 않습니다.") }
                else { (MAX_AIM_ERROR_DEG, "15° 이하", "쏘는 순간 무기가 목표를 향하지 않습니다.") };
            let mut r = match if shot.thrown() { self.throw_error(shot) } else { self.aim_error(shot) } {
                Ok(v) => judged("aim", "겨눈 방향", Some(v).filter(|v| v.is_finite()), |v| v <= most, limit, why),
                Err(e) => row("aim", "겨눈 방향", "unverified", Value::Null, limit, vec![problem("aim", &e, &Value::Null)]),
            };
            r["shot"] = json!(n + 1);
            rows.push(r);
        }

        // Every event on the timeline and every line of the form was really measured, each by a row of its own.
        let events = self.current_stack().map(read_markers).unwrap_or_default();
        let measured = |check: &str, key: &str| rows.iter().filter(|r| r["check"] == check).filter_map(|r| r[key].as_u64()).collect::<std::collections::BTreeSet<_>>().len();
        // A blow of both sides counts once both were measured.
        let hits = form.hits().iter().enumerate().filter(|(n, h)|
            rows.iter().filter(|r| r["check"] == "hit_contact" && r["hit"] == json!(n + 1)).count() == 1 + usize::from(h.simultaneous_both)).count();
        let shots = measured("aim", "shot");
        // `conflicts` lets only a melee form have hits.
        let blows = if form.melee() { events.blows.len() } else { 0 };
        let fired = events.shots.len();
        if hits + shots + blows + fired > 0 || form.melee() {
            // Never fewer markers than blows either: the game deals the damage of a blow at its marker.
            let ok = hits == form.hits().len() && shots == form.shots().len() && hits == blows && shots >= fired;
            rows.push(row("events", "마커와 검사 대조", if ok { "passed" } else { "unverified" },
                json!({"hit_markers":blows,"hits":form.hits().len(),"hits_measured":hits,"shot_markers":fired,"shots":form.shots().len(),"shots_measured":shots}), "마커마다 검사 하나",
                if ok { vec![] } else { vec![if blows < form.hits().len() {
                    let mut p = problem("events", "타격 마커가 hits보다 적습니다. 타격마다 마커가 하나씩 있어야 게임에서 피해가 들어갑니다.", &json!({"value":blows,"limit":form.hits().len()}));
                    p["fix"] = json!("add_marker로 hits마다 WeaponTrace 구간을 하나씩 넣으세요. 이름이 같아도 시각이 다르면 함께 남습니다.");
                    p
                } else { problem("events", "타격이나 발사 마커 가운데 검사하지 못한 것이 있습니다.", &Value::Null) }] }));
        }
        Ok(())
    }

    /// How every bone turns against the bone it hangs from, frame by frame.
    fn local_turns(&self) -> Result<Vec<Turns>, String> {
        let s = &self.model.as_ref().ok_or("로드된 모델이 없습니다.")?.skeleton;
        let st = self.current_stack().ok_or("활성 클립이 없습니다.")?;
        let fps = f64::from(st.fps());
        let n = (st.duration() * fps).round() as usize;
        let unit = crate::anatomy::physical_metres_per_unit(s);
        let first = st.evaluate(s, 0.);
        let mut last = first.clone();
        let mut out: Vec<Turns> = (0..s.bones.len()).map(|bone| Turns { bone, ..Default::default() }).collect();
        for i in 1..=n {
            let now = st.evaluate(s, (i as f64 / fps).min(st.duration()));
            for (t, ((a, b), z)) in out.iter_mut().zip(last.iter().zip(&now).zip(&first)) {
                let step = f64::from(crate::motion_review::turn_deg(a.rotation, b.rotation));
                if !step.is_finite() || !b.translation.is_finite() || !b.scale.is_finite() {
                    return Err("본의 회전을 계산할 수 없습니다.".into());
                }
                // Less than this is rounding, and must not add up over a long clip.
                t.total += if step > 1e-3 { step } else { 0. };
                t.away = t.away.max(f64::from(crate::motion_review::turn_deg(z.rotation, b.rotation)));
                t.shift_mm = t.shift_mm.max(f64::from(z.translation.distance(b.translation) * unit * 1000.)).max(f64::from(z.scale.distance(b.scale)) * 1000.);
                if step * fps > t.fastest {
                    (t.fastest, t.frame) = (step * fps, i);
                }
            }
            last = now;
        }
        Ok(out)
    }

    /// The checks that stand in for those of a moving body: a pose that is really made and held, or parts that really
    /// turn on a body that really stands still.
    fn still_rows(&self, form: &Form, rows: &mut Vec<Value>) -> Result<(), String> {
        let model = self.model.as_ref().ok_or("로드된 모델이 없습니다.")?;
        let s = &model.skeleton;
        let st = self.current_stack().ok_or("활성 클립이 없습니다.")?;
        let turns = self.local_turns()?;
        // Evaluate the editor's joint limits on a copy. Never change the authored pose.
        let limiter = crate::anatomy::Limiter::with_grip(s, self.grip_bone());
        let rest = s.rest_pose();
        let bones: Vec<_> = (0..s.bones.len()).collect();
        let fps = f64::from(st.fps());
        let mut violations = Vec::new();
        for i in 0..=(st.duration() * fps).round() as usize {
            let mut pose = st.evaluate(s, (i as f64 / fps).min(st.duration()));
            for hit in limiter.clamp(s, &rest, &mut pose, &bones) {
                violations.push(problem("joint_limits", &format!("{} {}", hit.bone_name, hit.reason),
                    &json!({"frame":i,"value":hit.attempted_deg,"limit":hit.limit_deg})));
            }
            if !violations.is_empty() { break; }
        }
        rows.push(row("joint_limits", "관절 제한", if violations.is_empty() { "passed" } else { "failed" },
            json!(violations.len()), "위반 0건", violations));
        let moves = |t: &&Turns| t.away > STILL_DEG || t.shift_mm > STILL_MM;
        rows.push(row("body_motion", "몸의 속도·역학", "not_applicable", Value::Null,
            if form.static_pose { "한 자세만 담은 클립이라 움직임의 속도와 흐름을 재지 않습니다." } else { "몸은 서 있고 부속만 움직이는 클립입니다. 부속의 회전을 따로 잽니다." }, vec![]));
        if form.static_pose {
            let made = st.evaluate(s, 0.).iter().zip(s.rest_pose()).map(|(a, b)| f64::from(crate::motion_review::turn_deg(a.rotation, b.rotation))).fold(0., f64::max);
            rows.push(judged("static_pose", "편집한 자세", Some(made).filter(|v| v.is_finite()), |v| v >= 1., "기준 자세와 1° 이상", "모델의 기준 자세 그대로입니다."));
            let moving = turns.iter().find(moves);
            rows.push(row("pose_held", "자세 유지", if moving.is_none() { "passed" } else { "failed" }, json!(moving.map(|t| t.away)), "모든 프레임이 같은 자세",
                moving.map(|t| problem("static_pose", &format!("{}이(가) 움직입니다. 정지 자세가 아닙니다.", s.bones[t.bone].name), &json!({"value":t.away,"limit":STILL_DEG,"frame":t.frame}))).into_iter().collect()));
            return Ok(());
        }
        let targets: Vec<usize> = form.targets().iter().filter_map(|b| s.find_bone_by_name(b)).collect();
        let hangs = |b: usize| targets.contains(&b);
        let mut wrong: Vec<Value> = turns.iter().filter(|t| !hangs(t.bone)).filter(moves).take(3).map(|t| problem("body_still",
            &format!("target_bones에 없는 {}이(가) 움직입니다.", s.bones[t.bone].name), &json!({"value":t.away.max(t.shift_mm),"limit":"0.1°, 0.5mm","frame":t.frame}))).collect();
        if self.props.iter().filter(|p| p.visible).flat_map(|p| &p.tracks).any(|t| Some(t.clip) == self.active_stack && t.keys.len() > 1) {
            wrong.push(problem("body_still", "소품에 움직이는 키가 있습니다. 소품이 움직이면 부속 동작이 아닙니다.", &Value::Null));
        }
        rows.push(row("body_still", "본체 정지", if wrong.is_empty() { "passed" } else { "failed" }, json!(wrong.len()), "부속 말고는 움직임 없음", wrong));

        let hulls = model.compute_bone_local_hulls();
        let (fps, unit) = (f64::from(st.fps()), crate::anatomy::physical_metres_per_unit(s));
        let least = f64::from(form.min_turn());
        for &b in &targets {
            let t = &turns[b];
            let mut bad = Vec::new();
            // Allow only floating-point rounding when adding frame-to-frame rotations.
            if t.total + 1e-3 < least || t.away + 1e-3 < f64::from(MIN_ACCESSORY_DEG) {
                bad.push(problem("accessory_turn", "부속이 접수한 만큼 돌지 않습니다.", &json!({"value":t.total,"limit":least})));
            }
            if t.shift_mm > STILL_MM {
                bad.push(problem("accessory_turn", "부속이 달린 자리에서 떨어져 움직입니다. 회전 키만 쓰세요.", &json!({"value":t.shift_mm,"limit":STILL_MM})));
            }
            if t.fastest > MAX_JOINT_DEG_S {
                bad.push(problem("rapid_accessory", "부속이 한순간에 튑니다.", &json!({"value":t.fastest,"limit":MAX_JOINT_DEG_S,"frame":t.frame})));
            }
            // As fast as a weapon it is one, whatever it is called.
            let mut before: Option<Vec<Vec3>> = None;
            let mut tip = (0f64, 0);
            for i in 0..=(st.duration() * fps).round() as usize {
                let world = s.compute_world_matrices(&st.evaluate(s, (i as f64 / fps).min(st.duration())));
                let now: Vec<Vec3> = (0..s.bones.len().min(hulls.len())).filter(|&k| crate::anatomy::under(s, k, b))
                    .flat_map(|k| hulls[k].iter().map(move |&p| (k, p))).map(|(k, p)| world[k].transform_point3(p) * unit).collect();
                let v = before.iter().flatten().zip(&now).map(|(a, b)| f64::from(a.distance(*b)) * fps).fold(0., f64::max);
                if v > tip.0 {
                    tip = (v, i);
                }
                before = Some(now);
            }
            if tip.0 >= HIDDEN_BLOW_MPS {
                bad.push(problem("intent", "부속의 끝이 무기처럼 빠릅니다. 때리는 동작이면 실제 공격 종류로 제출하세요.", &json!({"value":tip.0,"limit":HIDDEN_BLOW_MPS,"frame":tip.1})));
            }
            let mut r = row("accessory", "부속 움직임", if bad.is_empty() { "passed" } else { "failed" },
                json!({"turned_deg":t.total,"away_deg":t.away,"fastest_deg_s":t.fastest,"tip_m_s":tip.0}), &format!("{least}° 이상, 초당 2400° 이하, 끝 10 m/s 미만"), bad);
            r["bone"] = json!(s.bones[b].name);
            rows.push(r);
        }
        Ok(())
    }

    pub(super) fn blow_times(
        &self,
        q: &Request,
        impact: Option<f32>,
    ) -> Result<Vec<(usize, f32, f32)>, String> {
        let st = self.current_stack().ok_or("활성 클립 없음")?;
        let Some(intent) = &st.production_intent else {
            return Ok(impact
                .map(|t| (1, t, t))
                .into_iter()
                .collect());
        };
        let form = Form::read(&intent["form"])?;
        let mut times = vec![];
        for (n, h) in form.hits().iter().enumerate() {
            let own = h.kind.as_deref().unwrap_or(&form.attack_type);
            let target = h.target.clone().unwrap_or_else(|| json!(q.target));
            let contact = if own == "strike" || own == "thrust" && q.stings() {
                self.strike_contact(
                    h.strike_bone
                        .as_deref()
                        .or(q.strike_bone.as_deref())
                        .unwrap_or_default(),
                    &target,
                    Some((h.time_s - HIT_WINDOW_S, h.time_s + HIT_WINDOW_S)),
                )?
            } else {
                let mut ask = json!({"kind":if own=="slash"{"sweep"}else{"thrust"},"hit_time":h.time_s,"target":target});
                if h.weapon_end.as_deref() == Some("butt") {
                    ask["weapon_end"] = json!("butt");
                }
                if own == "slash" {
                    ask["cut_edge"] = json!(st
                        .slash_intent
                        .as_ref()
                        .and_then(|v| v["cut_edge"].as_str())
                        .unwrap_or("outer"));
                }
                crate::attack::review(self, &ask)?["surface_contact"].clone()
            };
            if let Some(t) = contact["first_s"].as_f64() {
                times.push((n + 1, h.time_s as f32, t as f32));
            }
        }
        Ok(times)
    }

    /// Every blow in the form gets its own window. No blow can stand in for another.
    fn attack_rows(&self, form: &Form, q: &Request, rows: &mut Vec<Value>) -> Result<(), String> {
        let slash = self.current_stack().and_then(|s| s.slash_intent.clone()).unwrap_or_default();
        let s = &self.model.as_ref().ok_or("로드된 모델이 없습니다.")?.skeleton;
        let unit = crate::anatomy::physical_metres_per_unit(s);
        // One line for each side that has to land. Both sides are held to everything below.
        let mut sides = Vec::new();
        for (n, h) in form.hits().iter().enumerate() {
            let own = h.kind.as_deref().unwrap_or(&form.attack_type);
            let target = h.target.clone().unwrap_or_else(|| json!(q.target));
            let bone = h.strike_bone.clone().or_else(|| q.strike_bone.clone()).filter(|_| own == "strike" || own == "thrust" && q.stings());
            let other = bone.as_deref().filter(|_| h.simultaneous_both).map(|b|
                h.other_side(s, b, &target).ok_or("simultaneous_both: 반대쪽 본을 찾지 못했습니다.")).transpose()?;
            sides.push((n, h, own, bone, target, h.simultaneous_both.then_some("strike_bone")));
            if let Some((bone, target)) = other {
                sides.push((n, h, own, Some(bone), target, Some("other_bone")));
            }
        }
        let markers=read_markers(self.current_stack().ok_or("활성 클립 없음")?);
        let trace_expected=!markers.blows.is_empty();
        let mut windows=markers.traces;
        let assigned: Vec<_> = form.hits().iter().map(|h| take_window(&mut windows, h.time_s, 0.)).collect();
        let st=self.current_stack().ok_or("활성 클립 없음")?;
        let mut stops = st.stop_windows(&form.style);
        let mut landed: Option<(usize, Option<f64>)> = None;
        for (n, h, own, bone, target, side) in sides {
            let same = own == form.attack_type;
            let bone = bone.as_deref();
            let speed = h.min_speed_mps.map(f64::from).or_else(|| slash["min_speed_mps"].as_f64().filter(|_| own == "slash"))
                .or_else(|| q.min_speed_mps.map(f64::from).filter(|_| same)).unwrap_or(f64::from(match own { "slash" => MIN_SLASH_MPS, "thrust" => MIN_THRUST_MPS, _ => MIN_STRIKE_MPS }));
            let kind = match own { "slash" => "sweep", "thrust" => "thrust", _ => "impact" };
            let edge = slash["cut_edge"].as_str().unwrap_or("outer");
            let mut ask = json!({"kind":kind,"hit_time":h.time_s,"target":target});
            if own == "slash" {
                ask["cut_edge"] = json!(edge);
            }
            if let Some(b) = bone.filter(|b| *b != "prop_tip") {
                ask["bone"] = json!(b);
            }
            let butt = h.weapon_end.as_deref() == Some("butt");
            if butt {
                ask["weapon_end"] = json!("butt");
            }
            let reference = crate::attack::reference(kind)?;
            let (mut bad, mut advice, mut contact, mut measured) = (Vec::new(), Vec::new(), Value::Null, Value::Null);
            match crate::attack::review(self, &ask) {
                Ok(r) => {
                    // Timing and flourish are the animator's choice. These are defects in any style.
                    for f in r["findings"].as_array().into_iter().flatten() {
                        let code = f["code"].as_str().unwrap_or_default();
                        let p = problem(code, f["suggestion"].as_str().unwrap_or_default(), f);
                        let defect = matches!(code, "stationary" | "prop_below_floor" | "rapid_joint_turn" | "wrist_roll" | "back_edge");
                        if defect { bad.push(p) } else { advice.push(p) }
                    }
                    measured = json!({"peak_speed":r["peak_speed"],"fast_seconds":r["fast_seconds"],"peak_time":r["peak"]["time"]});
                    contact = r["surface_contact"].clone();
                }
                Err(e) => bad.push(problem("review_attack", &e, &Value::Null)),
            }
            let tag = |mut r: Value| {
                r["hit"] = json!(n + 1);
                r["time_s"] = json!(h.time_s);
                if let Some(side) = side {
                    r["side"] = json!(side);
                    r["bone"] = json!(bone);
                }
                r
            };
            rows.push(tag(row("attack_profile", "공격 기준", "passed", measured, &format!("참고 {reference}"), vec![])));
            let mut r = row("review_attack", "공격 검사", if bad.is_empty() { "passed" } else { "failed" }, json!(bad.len()), "결함 0건", bad);
            r["advice"] = json!(advice);
            rows.push(tag(r));

            let mut bad = Vec::new();
            let mut need = |code: &str, value: Option<f64>, least: f64, message: &str| {
                if value.is_none_or(|v| v < least) {
                    bad.push(problem(code, message, &json!({"value":value,"limit":least})));
                }
            };
            let weapon = if own != "strike" || bone == Some("prop_tip") { self.held_weapon()? } else { None };
            if own == "strike" || bone.is_some() {
                contact = self.strike_contact(bone.unwrap_or_default(), &target, Some((h.time_s - HIT_WINDOW_S, h.time_s + HIT_WINDOW_S)))?;
            }
            if own != "slash" {
                if contact["any"] != true {
                    bad.push(problem("contact", "의도한 시각 앞뒤 0.1초 안에 목표에 닿지 않습니다.", &json!({"value":contact["min_gap_m"],"limit":0})));
                } else if contact["touching_at_start"] != false {
                    bad.push(problem("start_overlap", "이 타격이 시작되기 전부터 목표에 닿아 있습니다.", &Value::Null));
                } else {
                    need("first_speed_m_s", contact["first_speed_m_s"].as_f64(), speed, "닿는 순간의 속도가 부족합니다.");
                    if own == "thrust" {
                        let along = if bone.is_some() { contact["tip_along"].as_f64() }
                            else { Some(contact["position_along_shaft"].as_f64().filter(|_| contact["first_part"] == "tip").unwrap_or(0.)) };
                        need("tip", along, f64::from(MIN_TIP_ALONG), "찌르는 끝이 먼저 닿아야 합니다.");
                        need("thrust_forward", contact["direction_ruf"][2].as_f64(), 0.5, "목표 쪽으로 뻗지 않습니다.");
                    } else {
                        need("closing_speed_m_s", contact["closing_speed_m_s"].as_f64(), 0.01, "닿는 순간 목표 쪽으로 움직이지 않습니다.");
                    }
                }
            } else {
                let direction = h.direction.as_deref().or(slash["direction"].as_str().filter(|_| same && h.target.is_none())).unwrap_or("any");
                let brief = slash::brief(&json!({"target":target,"min_speed_mps":speed,"cut_edge":edge,"direction":direction}))?;
                bad.extend(slash::judge_contact(&contact, &brief).iter().filter(|i| i["blocking"] == true)
                    .map(|i| problem(i["code"].as_str().unwrap_or_default(), i["message"].as_str().unwrap_or_default(), &i["data"])));
            }
            if let (Some(w), true) = (&weapon, contact["any"] == true) {
                let along = contact["position_along_shaft"].as_f64();
                let first = contact["first_s"].as_f64().unwrap_or(h.time_s);
                // `tip_end` is the caller's word. Which end of an edged weapon has the blade is read from its mesh.
                let edged = own != "slash" && self.weapon()?.is_some_and(|w| w.edge.is_some());
                let blade = if edged && (butt || w.prop.tip_end.is_some()) {
                    crate::motion_ops::blade_span(&w.prop.rebuild(&PresetStore::new(PresetStore::default_root_dir()))?.model)
                } else { None };
                if blade.is_some_and(|(way, _)| (w.tip - w.butt).normalize_or_zero().dot(way) < 0.99) {
                    bad.push(problem("weapon_end", "소품의 tip_end가 원본 메시의 날 끝과 다릅니다. tip_end를 날 쪽으로 고치세요.",
                        &json!({"value":w.prop.tip_end.map(|v| v.to_array()),"limit":blade.map(|b| b.0.to_array())})));
                }
                let mut most = 0.5;
                if butt && edged {
                    match blade.filter(|_| !self.bent(w)) {
                        // Only what is behind both the hand and the blade is the butt.
                        Some((_, begins)) => most = self.hand_along(w, first)?.min(0.5).min(f64::from(begins)),
                        None => bad.push(problem("weapon_end", "원본 메시에서 날이 어느 쪽인지 확인하지 못해 자루 타격으로 인정할 수 없습니다. 지휘자에게 보류로 보고하세요.", &Value::Null)),
                    }
                }
                if own == "strike" && along.is_none_or(|v| if butt { v > most } else { v < 0.5 }) {
                    bad.push(problem("weapon_end", if butt { "자루 쪽이 먼저 닿아야 하는데 반대쪽이 닿았습니다." } else { "때리는 끝이 아니라 자루 쪽이 먼저 닿았습니다. 끝이 뒤바뀌었으면 소품의 tip_end를 지정하세요." },
                        &json!({"value":along,"limit":if butt { format!("{most:.2} 이하") } else { "0.5 이상".into() }})));
                }
                // The place the hands hold cannot be what lands.
                if let Some([from, to]) = w.grip().filter(|g| along.is_none_or(|v| (f64::from(g[0])..=f64::from(g[1])).contains(&v))) {
                    bad.push(problem("grip", "손으로 잡은 구간이 먼저 닿았습니다.", &json!({"value":along,"limit":format!("{from:.2}~{to:.2} 밖")})));
                }
            }
            let mut hold_result = None;
            let mut hold = None;
            if side != Some("other_bone") {
                if let Some(t) = contact["first_s"].as_f64() {
                    let holds = st.take_stops(&mut stops, t);
                    if !holds.is_empty() || h.hitstop_s.is_some() {
                        let embedded = self.model.as_ref().filter(|_| weapon.is_none() && bone.is_none())
                            .and_then(motion_samples::embedded_grip);
                        hold = st.verified_stop(t, h.hitstop_s, &holds, |at| {
                            let w = s.compute_world_matrices(&st.evaluate(s, at));
                            let point = if let Some(held) = &weapon {
                                held.at(&w, at)[usize::from(butt)]
                            } else if let Some(blade) = &embedded {
                                w[blade.bone].transform_point3(if butt { blade.butt } else { blade.tip })
                            } else {
                                w[s.find_bone_by_name(bone?)?].w_axis.truncate()
                            };
                            Some(point * unit)
                        });
                        hold_result = Some(hold.is_some());
                        if hold.is_none() {
                            bad.push(problem("hitstop_hold","접촉 전 움직임과 정지 유지, 해제 후 움직임을 확인할 수 없습니다.",&json!({"time_s":t,"windows":holds,"hitstop_s":h.hitstop_s})));
                        }
                    }
                }
            }
            if !trace_expected && contact["first_s"].as_f64().is_some_and(|t|!style::policy::active(&form.style,own,t)){
                bad.push(problem("active","실제 접촉이 활성 구간 밖입니다.",&contact["first_s"]));
            }
            if (trace_expected || h.simultaneous_both) && !assigned[n].is_some_and(|(start, end)| {
                let inside = |t: f64| start<=t && t<end && style::policy::active(&form.style,own,t);
                inside(h.time_s) && contact["first_s"].as_f64().is_some_and(inside)
            }) {
                bad.push(problem("hit_window", "선언 시각과 실제 접촉 모두 같은 WeaponTrace 및 active 구간 안에 있어야 합니다.",
                    &json!({"value":contact["first_s"],"range":assigned[n]})));
            }
            rows.push(tag(row("hit_contact", "타격 접촉", if bad.is_empty() { "passed" } else { "failed" },
                json!({"hitstop_hold":hold_result,"hold_start_s":hold.map(|v|v.0),"hold_end_s":hold.map(|v|v.1),"sustained_m_s":contact["sustained_m_s"],"active_window":assigned[n],"initiation":h.initiation,"first_s":contact["first_s"],"speed_m_s":contact["first_speed_m_s"],"part":contact["first_part"],"first_side":contact["first_side"],"edge_error_deg":contact["edge_error_deg"],"min_gap_m":contact["min_gap_m"]}),
                &format!("{}초 ±0.1초, {speed} m/s 이상", h.time_s), bad)));
            if side == Some("strike_bone") {
                landed = Some((n, contact["first_s"].as_f64()));
            } else if let Some((_, first)) = landed.filter(|l| side.is_some() && l.0 == n) {
                let apart = first.zip(contact["first_s"].as_f64()).map(|(a, b)| (a - b).abs());
                rows.push(tag(judged("simultaneous", "양쪽 동시 타격", apart, |v| v <= BOTH_SIDES_S + 1e-6, "0.05초 이하", "두 쪽이 함께 닿지 않습니다. 한쪽이 닿지 않거나 늦습니다.")));
            }
            // The expert attacks are swings and thrusts of a hand. Nothing there compares with a sting.
            if own != "strike" && bone.is_none() {
                // Each blow is read in its own window: a good first cut does not speak for a bad second one.
                rows.push(tag(match self.score_active(&json!({"hit_start":(h.time_s - HIT_WINDOW_S).max(0.),"hit_end":h.time_s + HIT_WINDOW_S})) {
                    Ok(v) => judged("score_motion", "공격 품질 점수", v["total"].as_f64(), |v| v >= MIN_MELEE, "45점 이상", "전문가 공격과 비교한 점수가 낮습니다."),
                    Err(e) => row("score_motion", "공격 품질 점수", "unverified", Value::Null, "45점 이상", vec![problem("score_motion", &e, &Value::Null)]),
                }));
            }
        }
        if !stops.is_empty(){
            rows.push(row("hitstop_hold","히트스톱","failed",json!(stops),"실제 접촉과 일치",vec![problem("hitstop_hold","접촉과 일치하지 않는 히트스톱입니다.",&Value::Null)]));
        }
        Ok(())
    }

    /// A bone inside the weapon was moved, so its mesh is not where its ends are measured.
    fn bent(&self, w: &HeldWeapon<'_>) -> bool {
        !w.prop.bone_poses.is_empty() || w.prop.tracks.iter().any(|t| Some(t.clip) == self.active_stack && t.bone.is_some())
    }

    /// Where the hand is along the weapon it holds, from the butt (0) to the tip (1).
    fn hand_along(&self, w: &HeldWeapon<'_>, t: f64) -> Result<f64, String> {
        let s = &self.model.as_ref().ok_or("로드된 모델이 없습니다.")?.skeleton;
        let world = s.compute_world_matrices(&self.current_stack().ok_or("활성 클립이 없습니다.")?.evaluate(s, t));
        let [tip, butt] = w.at(&world, t);
        let line = tip - butt;
        Ok(f64::from((world[w.prop.socket_bone].w_axis.truncate() - butt).dot(line) / line.length_squared().max(1e-12)))
    }

    /// The world position of the target's foot, in metres.
    fn shot_target(&self, shot: &Shot) -> Result<(crate::overlay::Target, Vec3), String> {
        let s = &self.model.as_ref().ok_or("로드된 모델이 없습니다.")?.skeleton;
        let st = self.current_stack().ok_or("활성 클립이 없습니다.")?;
        let hub = motion_samples::body_center(s).ok_or("골반이나 몸체 중심을 찾지 못했습니다.")?;
        let target = crate::overlay::Target::read(&shot.target)?.ok_or("쏠 목표가 필요합니다.")?;
        let start = s.compute_world_matrices(&st.evaluate(s, 0.))[hub].w_axis.truncate() * crate::anatomy::physical_metres_per_unit(s);
        Ok((target, target.foot(s, start)))
    }

    /// Degrees between the barrel and the target when the shot leaves, 180 when it points straight away.
    fn aim_error(&self, shot: &Shot) -> Result<f64, String> {
        let (target, foot) = self.shot_target(shot)?;
        let model = self.model.as_ref().ok_or("로드된 모델이 없습니다.")?;
        let (s, st) = (&model.skeleton, self.current_stack().ok_or("활성 클립이 없습니다.")?);
        let world = s.compute_world_matrices(&st.evaluate(s, shot.time_s));
        let lines = match self.held_weapon()? {
            Some(w) if self.bent(&w) =>
                return Err("소품 안의 본을 움직인 무기는 겨눈 방향을 잴 수 없습니다.".into()),
            Some(w) => vec![w.at(&world, shot.time_s)],
            None => {
                let mut guns = motion_samples::gun_lines(model);
                if guns.is_empty() { guns.extend(motion_samples::embedded_grip(model)); }
                guns.iter().map(|w| [w.tip, w.butt].map(|p| world[w.bone].transform_point3(p))).collect()
            }
        };
        // With several guns on the body, one of them has to point at the target.
        lines.into_iter().map(|line| Self::line_miss(line.map(|p| p * crate::anatomy::physical_metres_per_unit(s)), &target, foot))
            .reduce(|a, b| Ok(a?.min(b?))).ok_or("쏘는 무기의 방향을 잴 수 없습니다. 무기를 손에 붙이세요.")?
    }

    /// Degrees between a line of fire, from its muzzle, and the target.
    fn line_miss([tip, butt]: [Vec3; 2], target: &crate::overlay::Target, foot: Vec3) -> Result<f64, String> {
        let barrel = (tip - butt).try_normalize().ok_or("무기의 앞뒤 끝을 구별할 수 없습니다.")?;
        // The least turn that would bring the line of fire onto the post. A line has two ends, a shot only one.
        let miss = (0..=32).map(|k| {
            let way = foot + Vec3::Y * (target.height[0] + (target.height[1] - target.height[0]) * k as f32 / 32.) - tip;
            let far = way.length();
            if far <= target.radius { 0. } else { (barrel.angle_between(way) - (target.radius / far).asin()).max(0.) }
        }).fold(f32::INFINITY, f32::min);
        Ok(f64::from(miss.to_degrees()))
    }

    /// Degrees, seen from above, between the way the hand travels as it lets go and the target.
    fn throw_error(&self, shot: &Shot) -> Result<f64, String> {
        let (target, foot) = self.shot_target(shot)?;
        let bone = self.resolve_bone(&json!(shot.bone))?;
        let s = &self.model.as_ref().ok_or("로드된 모델이 없습니다.")?.skeleton;
        let st = self.current_stack().ok_or("활성 클립이 없습니다.")?;
        let at = |t: f64| s.compute_world_matrices(&st.evaluate(s, t))[bone].w_axis.truncate() * crate::anatomy::physical_metres_per_unit(s);
        let from = (shot.time_s - THROW_S).max(0.);
        let (hand, flat) = (at(shot.time_s), |v: Vec3| v.with_y(0.));
        let path = hand - at(from);
        let speed = f64::from(path.length()) / (shot.time_s - from).max(1e-6);
        if speed < MIN_THROW_MPS {
            return Err(format!("던지는 손이 거의 움직이지 않아 방향을 잴 수 없습니다({speed:.1} m/s)."));
        }
        let (path, way) = (flat(path), flat(foot - hand));
        if path.length() < 1e-3 {
            return Err("던지는 손이 위아래로만 움직여 방향을 잴 수 없습니다.".into());
        }
        let miss = path.angle_between(way) - (target.radius / way.length().max(target.radius)).asin();
        Ok(f64::from(miss.max(0.).to_degrees()))
    }

    pub(super) fn run_production_checks(&mut self, params: &Value) -> Result<Value, String> {
        if let Some(k) = params.as_object().into_iter().flatten().map(|(k, _)| k).find(|k| *k != "clips") {
            return Err(format!("{k}: 검사 중에는 조건을 바꿀 수 없습니다. clips만 지정하세요."));
        }
        let chosen = if params["clips"].is_null() { vec![self.active_stack.ok_or("활성 클립이 없습니다.")?] } else { self.chosen_clips(params)? };
        if self.model.is_none() || chosen.is_empty() || chosen.iter().any(|&i| i >= self.stacks.len()) {
            return Err("모델과 클립을 먼저 여세요.".into());
        }
        let (active, time) = (self.active_stack, self.play_time);
        let mut clips = Vec::new();
        for i in chosen {
            let key = self.production_scene_digest().and_then(|scene| self.production_fingerprint(i, scene));
            self.active_stack = Some(i);
            self.play_time = 0.;
            self.sync_working_pose();
            let mut report = self.check_production();
            #[cfg(test)]
            tests::MID_CHECK.with_borrow_mut(|f| if let Some(f) = f { f() });
            let after = self.production_scene_digest().and_then(|scene| self.production_fingerprint(i, scene));
            // What was measured is not what is there now, or could not be read: the answer vouches for nothing.
            let doubt = match (&key, &after) {
                (Ok(a), Ok(b)) if a == b => None,
                (Ok(_), Ok(_)) => Some("검사하는 동안 클립이나 소품 파일이 바뀌었습니다. 다시 검사하세요.".to_string()),
                (Err(e), _) | (_, Err(e)) => Some(e.clone()),
            };
            match (doubt, key) {
                (None, Ok(key)) => {
                    report["fingerprint"] = json!(format!("{key:016x}"));
                    remember(key, report.clone());
                }
                (why, _) => {
                    let why = why.unwrap_or_default();
                    report["status"] = json!("unverified");
                    report["next"] = json!(REMAKE);
                    report["checks"].as_array_mut().unwrap().push(row("state", "검사한 상태", "unverified", Value::Null, "검사 전후 같은 상태", vec![problem("changed", &why, &Value::Null)]));
                    report["failed"].as_array_mut().unwrap().push(json!("state"));
                }
            }
            clips.push(report);
        }
        (self.active_stack, self.play_time) = (active, time);
        self.sync_working_pose();
        let has = |state: &str| clips.iter().any(|c| c["status"] == state);
        let status = if has("unverified") { "unverified" } else if has("failed") { "failed" } else { "passed" };
        Ok(json!({"policy":POLICY,"status":status,"clips":clips}))
    }

    /// What the export gate would say about clip `i` now.
    fn production_state(&self, i: usize, scene: &Result<u64, String>) -> Value {
        let Some(st) = self.stacks.get(i) else { return Value::Null };
        let name = &st.base.name;
        if st.production_intent.is_none() {
            return json!({"clip_index":i,"clip":name,"status":"no_intent"});
        }
        let doubt = |why: &str| json!({"clip_index":i,"clip":name,"status":"unverified","intent":st.production_intent,
            "failed":["submission"],"checks":[row("submission", "접수 순서", "unverified", Value::Null, "접수한 뒤 만든 동작", vec![problem("submission", why, &Value::Null)])]});
        if receipt_of(st).is_none() {
            return doubt(NO_RECEIPT);
        }
        // An earlier pass of this form does not come back either.
        if let Some(why) = st.weakened() {
            return doubt(&why);
        }
        match scene.clone().and_then(|scene| self.production_fingerprint(i, scene)) {
            Err(e) => doubt(&e),
            Ok(key) => match recall(key) {
                Some(mut report) if report["policy"]==POLICY && report["fingerprint"]==format!("{key:016x}") => {
                    report["clip_index"] = json!(i);
                    report
                }
                _ => json!({"clip_index":i,"clip":name,"status":"not_checked","intent":st.production_intent}),
            },
        }
    }

    pub(super) fn production_status(&self) -> Value {
        let scene = self.production_scene_digest();
        let clips: Vec<Value> = (0..self.stacks.len()).map(|i| {
            let r = self.production_state(i, &scene);
            json!({"clip_index":i,"clip":r["clip"],"status":r["status"],"failed":r["failed"],"checks":r["checks"],"intent":r["intent"],"can_export":r["status"] == "passed"})
        }).collect();
        json!({"policy":POLICY,"clips":clips})
    }

    /// Runs an automated export: nothing is touched before every clip has passed, and the files appear only when all
    /// of them were written from the very state that passed. `None` when the call writes no export.
    pub(super) fn production_export(&mut self, method: &str, params: &Value) -> Result<Option<Value>, String> {
        let Some(target) = export_target(method, params) else { return Ok(None) };
        let approved = self.production_gate(method, params)?;
        let mut stage = crate::io::staged::Staged::default();
        let mut inside = params.clone();
        inside[target] = json!(stage.place(params[target].as_str().unwrap_or_default()).map_err(|e| format!("내보낼 자리를 준비하지 못했습니다: {e}"))?);
        // Known before the first byte is written: every file lands in the hidden folder, or none is made.
        if let Some(p) = self.export_files(method, &inside)?.iter().find(|p| !stage.holds(p)) {
            return Err(format!("내보내지 않았습니다. 저장할 폴더를 벗어나는 경로입니다: {}", p.display()));
        }
        let mut out = self.run_method(method, &inside)?;
        #[cfg(test)]
        tests::MID_CHECK.with_borrow_mut(|f| if let Some(f) = f { f() });
        if self.approved_state(&approved.iter().map(|a| a.0).collect::<Vec<_>>())? != approved {
            return Err("내보내지 않았습니다. 파일을 쓰는 동안 클립이나 소품 파일이 바뀌었습니다. run_production_checks부터 다시 하세요.".into());
        }
        stage.restore(&mut out);
        stage.commit().map_err(|e| format!("내보내지 않았습니다. 파일을 제자리에 놓지 못해 모두 되돌렸습니다: {e}"))?;
        Ok(Some(out))
    }

    /// Every file the call would write.
    fn export_files(&self, method: &str, params: &Value) -> Result<Vec<PathBuf>, String> {
        if method != "batch_export" {
            return Ok(params["path"].as_str().map(PathBuf::from).into_iter().collect());
        }
        let model = self.model.as_ref().ok_or("로드된 모델이 없습니다.")?;
        let chosen = self.chosen_clips(params)?;
        crate::io::batch_files(Path::new(params["out_dir"].as_str().unwrap_or_default()), &model.name,
            chosen.iter().map(|&i| self.stacks[i].base.name.as_str()), &batch_config(params)?).map_err(|e| e.to_string())
    }

    fn approved_state(&self, clips: &[usize]) -> Result<Vec<(usize, u64)>, String> {
        let scene = self.production_scene_digest()?;
        clips.iter().map(|&i| Ok((i, self.production_fingerprint(i, scene)?))).collect()
    }

    pub(super) fn contract_attack_name(&self, file: &str) -> bool {
        read_name(file, self.model.as_ref().map(|m| m.name.as_str())).attack
    }

    /// Stops an automated export before any file or folder is touched, and says which states it approved.
    fn production_gate(&self, method: &str, params: &Value) -> Result<Vec<(usize, u64)>, String> {
        let chosen = match method {
            "export_bvh" | "export_usda" => self.active_stack.into_iter().collect(),
            _ => self.chosen_clips(params)?,
        };
        let scene = self.production_scene_digest();
        let mut blocked = Vec::new();
        for &i in &chosen {
            let Some(st) = self.stacks.get(i) else { continue };
            let report = self.production_state(i, &scene);
            let why = match report["status"].as_str() {
                Some("passed") => {
                    // The file must not carry a blow under another name either.
                    let label = if method == "batch_export" { params["template"].as_str() }
                        else { params["path"].as_str().and_then(|p| Path::new(p).file_stem()?.to_str()) };
                    let named = label.filter(|_| chosen.len() == 1 || method == "batch_export")
                        .filter(|l| read_name(l, self.model.as_ref().map(|m| m.name.as_str())).attack);
                    match named.filter(|_| report["intent"]["form"]["attack_type"] == "none") {
                        Some(label) => format!("파일 이름 '{label}'은 공격인데 의도는 공격이 아닙니다. → {}", remake("name")),
                        None => continue,
                    }
                }
                Some("no_intent") => "제작 의도를 제출하지 않았습니다. → 새 클립에 submit_production_intent로 의도를 먼저 제출하고 처음부터 만드세요.".into(),
                Some("not_checked") => "지금 상태로 통과한 검사가 없습니다(검사하지 않았거나 통과한 뒤 바뀌었습니다). → run_production_checks를 실행하세요.".into(),
                _ => explain(&report),
            };
            blocked.push(format!("■ {} (클립 {i})\n  {why}", st.base.name));
        }
        if blocked.is_empty() {
            return self.approved_state(&chosen);
        }
        Err(format!("내보내지 않았습니다. 파일을 만들거나 덮어쓰지 않았습니다. 클립 {}개가 의도 맞춤 검사를 통과하지 못했습니다.\n{}\n{REMAKE}",
            blocked.len(), blocked.join("\n")))
    }
}

/// The argument that says where an export writes, `None` when the call writes nothing.
pub fn export_target(method: &str, params: &Value) -> Option<&'static str> {
    let key = if method == "batch_export" { "out_dir" } else if method.starts_with("export_") { "path" } else { return None };
    params[key].is_string().then_some(key)
}

#[cfg(test)]
mod tests {
    use super::*;
    thread_local! {
        /// Runs between a measurement and the look at whether the state is still the same.
        pub(super) static MID_CHECK: std::cell::RefCell<Option<Box<dyn FnMut()>>> = const { std::cell::RefCell::new(None) };
    }

    #[test]
    fn stage5a_p2c_grid_and_late_stop_evidence() {
        let dt=1./60.;
        for delay in [0.,1.,1.55,2.] {
            let t=30.*dt;
            let test=|start:f64|{
                let points:Vec<_>=(-1..=7).map(|i|{
                    let at=(start-t)/dt+f64::from(i)-delay;
                    Vec3::X*(at-at.clamp(0.,6.)) as f32
                }).collect();
                stop_evidence(&points)
            };
            let marker=delay<=1. && test(t+dt*delay);
            assert_eq!(stop_candidates(t,dt).any(test),marker);
            assert_eq!(marker,delay<=1.);
        }
        assert_eq!(stop_candidates(30.45*dt,dt).count(),1);
    }

    #[test]
    fn hold_excursion_is_bounded_in_metres_even_when_the_tip_returns() {
        let check = |hold: &[f32]| {
            let points: Vec<_> = std::iter::once(-0.25)
                .chain(hold.iter().copied())
                .chain([hold.last().unwrap() + 0.25])
                .map(|x| Vec3::X * x)
                .collect();
            stop_evidence(&points)
        };
        for (frames, metres) in [(6, 0.22), (8, -0.17)] {
            let hold: Vec<_> = (0..=frames).map(|i| metres * i as f32 / frames as f32).collect();
            assert!(!check(&hold));
        }
        assert!(check(&[0., 0.03, 0.06, 0.03, 0.]));
        assert!(!check(&[0., 0.03, 0.0601, 0.03, 0.]));
        // Alternating 2-degree shake at a one-metre lever, not path length.
        let shake = 2f32.to_radians().sin();
        assert!(check(&[0., shake, 0., shake, 0., shake, 0.]));
    }

    #[test]
    fn t05_t19_stop_proof_and_discontinuity_grid() {
        assert!(!stop_evidence(&[Vec3::ZERO,Vec3::X,2.*Vec3::X,3.*Vec3::X,4.*Vec3::X]));
        assert!(!stop_evidence(&[Vec3::ZERO,Vec3::X,Vec3::X,Vec3::X,Vec3::X]));
        assert!(stop_evidence(&[Vec3::ZERO,Vec3::X,Vec3::X,Vec3::X,2.*Vec3::X]));
        let dir=Scratch::new("subframe");
        let mut s=session(human(),"Idle",120,&[]);
        call(&mut s,"attach_prop",json!({"bone":"hand_r","path":pole(&dir)})).unwrap();
        call(&mut s,"add_layer",json!({"name":"jump"})).unwrap();
        let key=0.5-0.1/60.;
        s.stacks[0].layers[0].weight_keys=vec![(key,1.)];
        let w=s.held(0).unwrap();
        let probes=grip_probes(&s.stacks[0],&w,0.,1.).unwrap();
        for t in [key-1e-7,key,key+1e-7,0.5]{assert!(probes.contains(&t))}
        let skeleton=&s.model.as_ref().unwrap().skeleton;
        let world=skeleton.compute_world_matrices(&s.stacks[0].evaluate(skeleton,0.));
        let hand=|name:&str|world[skeleton.find_bone_by_name(name).unwrap()].w_axis.truncate();
        let (l,r)=(hand("hand_l"),hand("hand_r"));
        let good=hold(&s,Vec3::Y,(r-l).normalize(),(l+r)*0.5);
        s.props[0].local_offset=good;
        assert_eq!(s.grip_proof(0.,1.,"support"),Some(true));
        let bad=Transform{translation:good.translation+Vec3::Y,..good};
        s.props[0].tracks=vec![at_time(0,&[(0.,good),(key-0.001,good),(key,bad),(key+0.001,good),(1.,good)])];
        assert_eq!(s.grip_proof(0.,1.,"support"),Some(false));
    }

    #[test]
    fn names_tell_blows_from_reactions_stages_and_characters() {
        let read = |n: &str| read_name(n, Some("StrikerBot"));
        for n in ["Atk_GrindSlam", "A_DOM_X_Atk_RetreatStab", "Slash_Hit", "Bite", "TailSwipe", "Stabbing", "slashfinisher", "연타공격_내려치기"] {
            let s = read(n);
            assert!(s.attack && s.melee, "{n}: {s:?}");
        }
        for n in ["Hit_Slash", "Death", "Evade_Back", "Idle", "Walk_Fwd", "StrikerBot_Idle", "Stagger", "PushDoor", "GetUp"] {
            assert!(!read(n).attack, "{n}");
        }
        assert!(read("Atk_AimHold").stage && !read("Atk_AimHold").melee);
        assert!(read("Atk_VolleyBayonet").shot && read("Atk_VolleyBayonet").melee);
        for (n, blows) in [("Atk_Slam", 1), ("Atk_Combo", 2), ("Atk_Combo_3", 3), ("Atk_TripleThrust", 3), ("Atk_DoubleSlash", 2), ("Atk_Combo10", 10)] {
            assert_eq!(read(n).blows, blows, "{n}");
        }
    }

    #[path = "../../../../tests/common/production_fixture.rs"]
    #[allow(dead_code)]
    mod fixture;
    use fixture::*;

    #[test]
    fn combo_checks_each_stop_and_both_sides_of_the_freeze() {
        let form = json!({"purpose":"앞에 선 적의 옆구리를 단검으로 두 번 크게 벤다",
            "attack_type":"slash","loop":false,
            "hits":[{"time_s":0.75,"min_speed_mps":8,"hitstop_s":2./60.},
                    {"time_s":1.75,"min_speed_mps":8,"hitstop_s":6./60.}],
            "style":{"preset":"knight","action":"slash","rig":"human","weapon":"left",
                "min_speed_mps":8,"target":{"distance":0.75,"height":[0.3,1.7],"radius":0.22}}});
        for (entry, exit, verified, fast) in [
            (4, 7, true, true), (12, 7, true, false), (4, 32, true, false), (4, 0, false, false)
        ] {
            let mut s = made(knife(90.), "Atk_Combo", 150, &[], form.clone());
            for (f, len) in [(45, 2), (105, 6)] {
                let stop = -100. + 160. * 4. / 11.;
                let mut keys = vec![(f-entry, -100.), (f-1, stop - 160. / 11.), (f, stop), (f+len, stop)];
                keys.push((f+len+exit.max(7), if exit == 0 { stop } else { 60. }));
                for (frame, yaw) in keys {
                    key(&mut s, &[("root", frame, [0., yaw, 0.])]);
                }
            }
            let (f, q) = s.current_form().unwrap();
            let mut rows = vec![];
            s.attack_rows(&f, &q, &mut rows).unwrap();
            let hits: Vec<_> = rows.iter().filter(|r| r["check"] == "hit_contact").collect();
            assert_eq!(hits.len(), 2);
            for hit in hits {
                let m = &hit["measured"];
                assert_eq!(m["hitstop_hold"], verified, "{entry} {exit} {hit}");
                assert_eq!(m["sustained_m_s"].as_f64().unwrap() >= 4., fast, "{hit}");
            }
        }
        assert!(!stop_evidence(&[0., 1., 1.125, 1.25, 1.375].map(|x| Vec3::X * x)));
    }

    #[test]
    fn quadruped_metres_do_not_depend_on_stature() {
        // The same moving quadruped in metres and centimetres must reach the same 3 m target.
        let measure = |size: f32, raw: f32| {
            let model = scaled_beast(size * raw);
            let (low, high) = model.compute_bounds();
            let unit = crate::anatomy::physical_metres_per_unit(&model.skeleton);
            assert_eq!(unit, 1. / raw);
            let mut s = session(model, "Idle", 60, &[]);
            call(&mut s, "submit_production_intent", idle_form("quadruped", "none")).unwrap();
            let sk = &s.model.as_ref().unwrap().skeleton;
            let root = sk.find_bone_by_name("root").unwrap();
            let rest = sk.bones[root].rest_local;
            let forward = crate::pose_tools::character_forward(sk, &sk.rest_pose());
            s.stacks[0].base.set_bone_key(root, 0., rest, 1e-5);
            s.stacks[0].base.set_bone_key(root, 1., Transform { translation: rest.translation + forward * 4. * raw, ..rest }, 1e-5);
            let v = call(&mut s, "validate_motion", json!({})).unwrap();
            let height = v["measurements"]["height_m"].as_f64().unwrap();
            assert!((height - f64::from((high.y - low.y) / raw)).abs() < 1e-4, "{height}");
            let target = json!({"distance":3.,"radius":0.12,"height":[0.,1.5]});
            let contact = s.strike_contact("head", &target, None).unwrap();
            let speed = contact["first_speed_m_s"].as_f64().unwrap();
            assert!((speed - 4.).abs() < 0.01, "{contact}");
            (height, contact["first_s"].as_f64().unwrap())
        };
        let base = measure(1., 1.);
        for metres in [0.25, 0.5, 0.833865, 1.2] {
            let scale = (metres / base.0) as f32;
            let (height, time) = measure(scale, 1.);
            assert!((height - metres).abs() < 1e-4);
            if metres >= 0.5 {
                let cm = measure(scale, 100.);
                assert!((height - cm.0).abs() < 1e-4 && (time - cm.1).abs() < 1e-4);
            }
        }
    }

    /// Lets `f` run at the next look between a measurement and the state it was made from.
    fn midway(f: impl FnMut() + 'static) {
        MID_CHECK.with_borrow_mut(|m| *m = Some(Box::new(f)));
    }
    fn calm() {
        MID_CHECK.with_borrow_mut(|m| *m = None);
    }
    /// A pole of the lamplighter's shape: 1.6 m of shaft below the origin and 0.9 m with the lamp above it.
    fn pole(dir: &Scratch) -> PathBuf {
        let mut m = crate::motion_ops::create_builtin_weapon_prop(BuiltinPropKind::Staff, 0).model;
        let (lo, hi) = m.compute_bounds();
        for v in m.primitives.iter_mut().flat_map(|p| &mut p.vertices) {
            v.position[1] = -1.6 + (v.position[1] - lo.y) / (hi.y - lo.y) * 2.5;
        }
        (m.bounds_min, m.bounds_max) = m.compute_bounds();
        let path = dir.0.join("pole.glb");
        crate::io::export_glb(&path, &m, &[]).unwrap();
        path
    }
    /// Holds prop 0 so that its local `axis` points along `way` with its origin at `at`, all in the world.
    fn hold(s: &AnimSession, axis: Vec3, way: Vec3, at: Vec3) -> Transform {
        let model = s.model.as_ref().unwrap();
        let hand = model.skeleton.compute_world_matrices(&s.stacks[0].evaluate(&model.skeleton, 0.))[s.props[0].socket_bone];
        let world = glam::Mat4::from_rotation_translation(Quat::from_rotation_arc(axis, way), at);
        let (scale, rotation, translation) = (hand.inverse() * world).to_scale_rotation_translation();
        Transform { translation, rotation, scale }
    }
    fn at_time(clip: usize, keys: &[(f64, Transform)]) -> crate::motion_ops::PropTrack {
        serde_json::from_value(json!({"clip":clip,"keys":keys.iter().map(|k| json!([k.0, k.1])).collect::<Vec<_>>()})).unwrap()
    }

    #[test]
    fn a_muzzle_is_read_at_the_shot_and_has_a_front() {
        let mut s = session(human(), "Atk_Fire", 60, &[]);
        call(&mut s, "attach_prop", json!({"bone":"hand_r","builtin":"gun"})).unwrap();
        let raw = saved_prop_weapon(&SavedProp { local_offset: Transform::IDENTITY, ..s.props[0].clone() }, None).unwrap();
        let axis = (raw.tip - raw.butt).normalize();
        let front = hold(&s, axis, Vec3::Z, Vec3::new(0., 1.2, 0.3));
        let back = hold(&s, axis, -Vec3::Z, Vec3::new(0., 1.2, 0.3));
        let shot = |angle: f32| Shot { time_s: 0.5, target: json!({"distance":15,"angle":angle,"height":[0.3,2.7],"radius":0.3}), kind: None, bone: None };
        s.props[0].local_offset = front;
        let read = |s: &AnimSession, angle: f32| s.aim_error(&shot(angle)).unwrap();
        assert!(read(&s, 0.) < 1., "{}", read(&s, 0.));
        // Beside and behind the shooter. The old measure called all three 44 degrees.
        assert!((read(&s, 90.) - 90.).abs() < 5. && (read(&s, -90.) - 90.).abs() < 5., "{} {}", read(&s, 90.), read(&s, -90.));
        assert!(read(&s, 180.) > 170., "{}", read(&s, 180.));
        // The gun turned about by a key at the moment of the shot, while its resting place still looks right.
        s.props[0].tracks = vec![at_time(0, &[(0., front), (0.4, back)])];
        assert!(read(&s, 0.) > 170. && read(&s, 180.) < 1.);
        // The other end declared as the muzzle turns it round again.
        s.props[0].tip_end = Some(-axis.abs().normalize() * axis.dot(axis.abs()).signum());
        assert!(read(&s, 0.) < 1., "{}", read(&s, 0.));
        s.props.clear();
        assert!(s.aim_error(&shot(0.)).is_err());
    }

    #[test]
    fn a_throw_has_to_go_towards_the_target() {
        let s = session(human(), "Atk_Throw", 60, &[("upperarm_r", 0, [60., 0., 0.]), ("upperarm_r", 24, [60., 0., 0.]), ("upperarm_r", 36, [-100., 0., 0.])]);
        let read = |time_s: f64, angle: f32| s.throw_error(&Shot { time_s, target: json!({"distance":6,"angle":angle}), kind: Some("throw".into()), bone: Some("hand_r".into()) });
        assert!(read(0.52, 0.).unwrap() < 20., "{:?}", read(0.52, 0.));
        assert!(read(0.52, 180.).unwrap() > 120., "{:?}", read(0.52, 180.));
        assert!(read(0.2, 0.).unwrap_err().contains("움직이지 않아"));
    }

    #[test]
    fn the_end_that_strikes_is_the_one_the_prop_names() {
        let dir = Scratch::new("pole");
        let path = pole(&dir);
        let mut s = session(human(), "Atk_PoleStab", 60, &[]);
        call(&mut s, "attach_prop", json!({"bone":"hand_r","path":path})).unwrap();
        // Guessed from the origin the longer shaft is the tip. The lamp has to be named.
        let ends = |s: &AnimSession| { let w = s.held(0).unwrap(); (w.tip.y, w.butt.y) };
        assert!((ends(&s).0 + 1.6).abs() < 0.01, "{:?}", ends(&s));
        call(&mut s, "set_prop_transform", json!({"index":0,"tip_end":"+y","grip_range":[-0.7,-0.2]})).unwrap();
        assert!((ends(&s).0 - 0.9).abs() < 0.01 && (ends(&s).1 + 1.6).abs() < 0.01, "{:?}", ends(&s));
        assert_eq!(call(&mut s, "get_scene_info", json!({})).unwrap()["props"][0]["grip_range"], json!([-0.7f32, -0.2f32]));
        call(&mut s, "undo", json!({})).unwrap();
        assert!(s.props[0].tip_end.is_none());
        assert!(call(&mut s, "set_prop_transform", json!({"index":0,"tip_end":"up"})).is_err());
        assert!(call(&mut s, "set_prop_transform", json!({"index":0,"grip_range":[1,0]})).is_err());

        // The pole thrust 2 m forwards by its keys, lamp first or shaft first, at the same post.
        let codes = |s: &mut AnimSession, lamp_first: bool, tip: Vec3, kind: &str, end: Option<&str>, grip: Option<[f32; 2]>| {
            let way = if lamp_first { Vec3::Z } else { -Vec3::Z };
            let reach = if lamp_first { 0.9 } else { 1.6 };
            let put = |z: f32| hold(s, Vec3::Y, way, Vec3::new(0., 1.2, z - reach));
            let keys = [(0., put(0.8)), (0.4, put(0.8)), (0.6, put(3.2)), (1., put(3.2))];
            s.props[0].tracks = vec![at_time(0, &keys)];
            (s.props[0].tip_end, s.props[0].grip_range) = (Some(tip), grip);
            let mut hit = json!({"time_s":0.5,"min_speed_mps":2.5});
            if kind == "strike" { hit["strike_bone"] = json!("prop_tip"); }
            if let Some(e) = end { hit["weapon_end"] = json!(e); }
            let form: Form = serde_json::from_value(json!({"purpose":"","attack_type":kind,"loop":false,"hits":[hit],"style":{}})).unwrap();
            let q: Request = style::resolve(&json!({"preset":"knight","action":kind,"rig":"human","weapon":"right","strike_bone":if kind == "strike" { json!("prop_tip") } else { Value::Null },
                "target":{"distance":2,"height":[0.2,2],"radius":0.3}})).unwrap().request;
            let mut rows = Vec::new();
            s.attack_rows(&form, &q, &mut rows).unwrap();
            let r = rows.iter().find(|r| r["check"] == "hit_contact").unwrap();
            r["problems"].as_array().unwrap().iter().map(|p| p["code"].as_str().unwrap().to_string()).collect::<Vec<_>>()
        };
        let none: Vec<String> = vec![];
        assert_eq!(codes(&mut s, true, Vec3::Y, "thrust", None, None), none, "lamp first, lamp named");
        assert_eq!(codes(&mut s, false, Vec3::Y, "thrust", None, None), ["tip"], "shaft first, lamp named");
        assert_eq!(codes(&mut s, true, -Vec3::Y, "thrust", None, None), ["tip"], "lamp first, shaft named");
        assert_eq!(codes(&mut s, true, Vec3::Y, "strike", None, None), none);
        assert_eq!(codes(&mut s, false, Vec3::Y, "strike", None, None), ["weapon_end"]);
        assert_eq!(codes(&mut s, false, Vec3::Y, "strike", Some("butt"), None), none);
        assert_eq!(codes(&mut s, true, Vec3::Y, "strike", Some("butt"), None), ["weapon_end"]);
        // An edge that is only declared, on a mesh that shows no blade: nothing proves which end is the butt.
        s.props[0].blade_edge_local = Some(Vec3::X);
        assert_eq!(codes(&mut s, false, Vec3::Y, "strike", Some("butt"), None), ["weapon_end"]);
        assert_eq!(codes(&mut s, true, -Vec3::Y, "strike", Some("butt"), None), ["weapon_end"]);
        s.props[0].blade_edge_local = None;
        // What the hands hold is not what strikes.
        assert_eq!(codes(&mut s, true, Vec3::Y, "strike", None, Some([0.5, 0.95])), ["grip"]);
        assert_eq!(codes(&mut s, true, Vec3::Y, "thrust", None, Some([0.5, 0.95])), ["grip"]);
        assert_eq!(codes(&mut s, true, Vec3::Y, "strike", None, Some([-0.7, -0.2])), none);
    }

    #[test]
    fn a_weapon_in_the_skin_thrusts_with_its_own_tip() {
        // The body slides 2 m forwards with the weapon ahead of the hand. `_b` is the tip, so turned about the butt leads.
        let read = |ends: bool, turn: f32, travel: f32| {
            let mut s = session(grown("weapon_r", "hand_r", ends), "Atk_Stab", 60, &[]);
            let sk = &s.model.as_ref().unwrap().skeleton;
            let (root, hand) = (sk.find_bone_by_name("root").unwrap(), sk.find_bone_by_name("weapon_r").unwrap());
            let (at, held) = (sk.bones[root].rest_local, sk.bones[hand].rest_local);
            let grip = sk.compute_world_matrices(&sk.rest_pose())[hand];
            let (side, own) = (grip.w_axis.x, Quat::from_mat4(&grip));
            for (t, z) in [(0., 0.), (0.4, 0.), (0.6, travel), (1., travel)] {
                s.stacks[0].base.set_bone_key(root, t, Transform { translation: at.translation + Vec3::Z * z, ..at }, 1e-5);
            }
            s.stacks[0].base.set_bone_key(hand, 0., Transform { rotation: held.rotation * own.inverse() * Quat::from_rotation_y(turn.to_radians()) * own, ..held }, 1e-5);
            let distance = side.hypot(1.6);
            let form: Form = serde_json::from_value(json!({"purpose":"","attack_type":"thrust","loop":false,"hits":[{"time_s":0.5,"min_speed_mps":2.5}],"style":{}})).unwrap();
            let q: Request = style::resolve(&json!({"preset":"knight","action":"thrust","rig":"human","weapon":"right",
                "target":{"distance":distance,"angle":(-side).atan2(1.6).to_degrees(),"height":[0.2,2],"radius":0.2}})).unwrap().request;
            let mut rows = Vec::new();
            s.attack_rows(&form, &q, &mut rows).unwrap();
            let r = rows.iter().find(|r| r["check"] == "hit_contact").unwrap();
            r["problems"].as_array().unwrap().iter().map(|p| p["code"].as_str().unwrap().to_string()).collect::<Vec<_>>()
        };
        assert_eq!(read(true, 0., 2.), Vec::<String>::new());
        assert_eq!(read(true, 180., 2.), ["tip"], "butt first");
        assert_eq!(read(true, 0., 0.3), ["contact"], "too short");
        // Without marks nothing says which end is the tip.
        assert_eq!(read(false, 0., 2.), ["contact"]);
    }

    #[test]
    fn the_second_hand_may_hold_a_long_pole_ahead_of_its_middle_but_not_the_air() {
        let dir = Scratch::new("long_pole");
        let path = pole(&dir);
        // The 2.5 m pole lies across both hands: the right one at `right` on its long axis, the left one 1.1 m or so ahead of it.
        let read = |right: f32, raised: f32, edge: bool| {
            let mut s = session(human(), "Idle", 120, &[]);
            call(&mut s, "attach_prop", json!({"bone":"hand_r","path":path,"tip_end":"+y"})).unwrap();
            let sk = &s.model.as_ref().unwrap().skeleton;
            let world = sk.compute_world_matrices(&sk.rest_pose());
            let [r, l] = ["hand_r", "hand_l"].map(|b| world[sk.find_bone_by_name(b).unwrap()].w_axis.truncate());
            let way = (l - r).normalize();
            s.props[0].local_offset = hold(&s, Vec3::Y, way, r - way * right);
            if edge { s.props[0].blade_edge_local = Some(Vec3::X); }
            let mut form = idle_form("human", "two_hand");
            form["style"]["grip_window"] = json!([0, 2]);
            call(&mut s, "submit_production_intent", form).unwrap();
            key(&mut s, IDLE);
            key(&mut s, &[("upperarm_l", 0, [0., 0., raised]), ("upperarm_l", 120, [0., 0., raised])]);
            let v = call(&mut s, "validate_motion", json!({})).unwrap();
            let row = v["checks"].as_array().unwrap().iter().find(|c| c["code"] == "secondary_distance_cm").unwrap_or_else(|| panic!("{v:#}")).clone();
            (row["passed"].as_bool().unwrap(), row["value"]["value"].as_f64().unwrap_or(f64::NAN))
        };
        for right in [-1.5, -1.1, -0.9] {
            let (ok, cm) = read(right, 0., false);
            assert!(ok && cm < 1., "{right}: {cm}");
            // The same hand in the air, and the same place on a blade.
            let (ok, cm) = read(right, 40., false);
            assert!(!ok && cm > 20., "{right} raised: {cm}");
        }
        let (ok, cm) = read(-0.9, 0., true);
        assert!(!ok && cm > 20., "on the blade: {cm}");
    }

    #[test]
    fn a_state_that_changes_during_the_check_or_the_writing_is_not_vouched_for() {
        let dir = Scratch::new("midway");
        let path = pole(&dir);
        let mut s = session(human(), "Idle", 120, &[]);
        call(&mut s, "attach_prop", json!({"bone":"hand_r","path":path})).unwrap();
        call(&mut s, "submit_production_intent", idle_form("human", "right")).unwrap();
        key(&mut s, IDLE);
        let out = dir.0.join("out");
        std::fs::create_dir(&out).unwrap();
        let (bytes, swap) = (std::fs::read(&path).unwrap(), path.clone());
        let longer = [bytes.clone(), vec![0; 4]].concat();
        midway(move || std::fs::write(&swap, &longer).unwrap());
        let v = call(&mut s, "run_production_checks", json!({})).unwrap();
        calm();
        assert_eq!((v["status"].as_str(), v["clips"][0]["status"].as_str()), (Some("unverified"), Some("unverified")), "{v:#}");
        assert!(v["clips"][0]["failed"].as_array().unwrap().contains(&json!("state")));
        // Approval precedes even staging: an empty destination would fail in Staged::place.
        let blocked = call(&mut s, "export_fbx", json!({"path":""})).unwrap_err();
        assert!(blocked.contains("파일을 만들거나 덮어쓰지 않았습니다"), "{blocked}");
        call(&mut s, "export_fbx", json!({"path":out.join("a.fbx")})).unwrap_err();
        assert_eq!(std::fs::read_dir(&out).unwrap().count(), 0);
        std::fs::write(&path, &bytes).unwrap();
        let v = call(&mut s, "run_production_checks", json!({})).unwrap();
        assert_eq!(v["status"], "passed", "{} {:#}", v["clips"][0]["failed"], v["clips"][0]["checks"].as_array().unwrap().iter().filter(|c| c["status"] == "failed").map(|c| c["problems"].to_string()).collect::<String>());
        // Swapped while the files are being written: they never appear, and the delivered one stays.
        std::fs::write(out.join("a.fbx"), b"delivered").unwrap();
        for (tool, args) in [("export_fbx", json!({"path":out.join("a.fbx")})), ("batch_export", json!({"out_dir":out.join("all"),"format":"glb"}))] {
            let swap = path.clone();
            let destination = out.clone();
            midway(move || {
                // The writer finished, but the previous delivery must still be visible until revalidation.
                assert_eq!(std::fs::read(destination.join("a.fbx")).unwrap(), b"delivered");
                assert!(!destination.join("all").exists());
                let staged = std::fs::read_dir(&destination).unwrap()
                    .map(|entry| entry.unwrap().path()).find(|p| p.is_dir()).unwrap();
                if tool == "export_fbx" {
                    assert!(staged.join("a.fbx").metadata().unwrap().len() > 0);
                } else {
                    assert!(std::fs::read_dir(staged.join("all")).unwrap().next().is_some());
                }
                std::fs::write(&swap, b"other").unwrap();
            });
            let e = call(&mut s, tool, args).unwrap_err();
            calm();
            assert!(e.contains("쓰는 동안"), "{tool}: {e}");
            std::fs::write(&path, &bytes).unwrap();
        }
        let left: Vec<_> = std::fs::read_dir(&out).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(left, ["a.fbx"]);
        assert_eq!(std::fs::read(out.join("a.fbx")).unwrap(), b"delivered");
        let delivered = call(&mut s, "export_fbx", json!({"path":out.join("a.fbx")})).unwrap();
        assert_eq!(delivered["exported"], json!(out.join("a.fbx")));
        assert!(std::fs::metadata(out.join("a.fbx")).unwrap().len() > b"delivered".len() as u64);
        assert_eq!(std::fs::read_dir(&out).unwrap().count(), 1);
        // A prop file that is gone is an error, not an empty prop.
        std::fs::remove_file(&path).unwrap();
        let status = call(&mut s, "get_production_status", json!({})).unwrap();
        assert_eq!(status["clips"][0]["status"], "unverified");
        assert!(status["clips"][0]["checks"][0]["problems"][0]["message"].as_str().unwrap().contains("pole.glb"), "{status}");
        assert_ne!(call(&mut s, "run_production_checks", json!({})).unwrap()["status"], "passed");
    }

    #[test]
    fn policy_nine_side_step_requires_an_exact_rule_match() {
        let mut form = idle_form("human", "none");
        form["style"]["preset"] = json!("civilian");
        form["style"]["action"] = json!("side_step");
        form["style"]["ground_speed_mps"] = json!(0.);
        let mut s = made(human(), "Walk_Left", 120, IDLE, form);
        let lock = s.stacks[0].motion_style.as_mut().unwrap();
        let b = style::resolve_bands(&lock["request"], Some("none"), false).unwrap();
        assert!(b.rules.contains_key("width"));
        lock["rules"] = json!(b.rules);
        let v = call(&mut s, "validate_motion", json!({})).unwrap();
        assert!(v["style_results"]["width"].is_null());
        assert!(v["issues"].as_array().unwrap().iter().any(|x| x["code"] == "cross"));
        s.stacks[0].motion_style.as_mut().unwrap()["rules"]["width"]["limit"][1] = json!(262.);
        assert_eq!(call(&mut s, "validate_motion", json!({})).unwrap()["status"], "unverified");
    }

    // Simulate a version-one project without invoking a legacy binary in the suite.
    // Keep its original bands and history, lose the process-local receipt on reopen.
    fn reopen_legacy(s: &mut AnimSession, form: &Value) {
        let req=&form["style"];
        let old=style::resolve_bands(req,form["attack_type"].as_str(),false).unwrap();
        assert_eq!(old.version,1);
        let stack=&mut s.stacks[0];
        stack.motion_style=Some(json!(old));
        stack.lock_history.push(json!({"event":"intent","form":form}));
        stack.production_intent=Some(json!({"form":form,"id":"legacy"}));
        stack.base.looping=form["loop"]==true;
        *stack=serde_json::from_value(json!(stack)).unwrap();
        assert_ne!(s.production_status()["clips"][0]["can_export"],true);
        call(s,"submit_production_intent",form.clone()).unwrap();
        assert_eq!(s.stacks[0].motion_style.as_ref().unwrap()["rules"],json!(old.rules));
    }

    #[test]
    fn audit_legacy_emotions_and_greatsword_reopen_and_export() {
        for name in ["alert","confident","indifferent","injured","mad","proud","tired","greatsword"] {
            let mut s=session(human(),"Idle",120,&[]);
            let mut f=idle_form("human","none");
            f["style"]["loop_required"]=json!(true);
            if name=="greatsword" {
                call(&mut s,"attach_prop",json!({"bone":"hand_r","builtin":"sword"})).unwrap();
                f["style"]["weapon"]=json!(name);
            } else { f["style"]["emotion"]=json!(name); }
            reopen_legacy(&mut s,&f);
            key(&mut s,IDLE);
            let v=call(&mut s,"run_production_checks",json!({})).unwrap();
            assert_eq!(v["status"],"passed","{name}: {}",v["clips"][0]["failed"]);
            let dir=Scratch::new(name);
            call(&mut s,"export_glb",json!({"path":dir.0.join("idle.glb")})).unwrap();
        }
    }

    #[test]
    fn audit_legacy_slash_directions_reopen_and_export() {
        for (direction,edge,length) in [("left",90.,0.4),("right",270.,0.85),("up",0.,0.85),("down",180.,0.85)] {
            let vertical=matches!(direction,"up"|"down");
            let target=match direction {
                "left"=>json!({"distance":0.75,"height":[0.3,1.7],"radius":0.22}),
                "right"=>json!({"distance":0.9,"height":[0.3,1.7],"radius":0.16}),
                _=>json!({"distance":1.0,"angle":-21,"height":if direction=="up" {[1.07,1.4]}else{[0.4,0.73]},"radius":0.135}),
            };
            let mut s=session(knife_with_length(edge,length),"Atk_Finisher",90,&[]);
            let f=json!({"purpose":"앞에 선 적에게 검날을 향해 크게 한 번 벤다","attack_type":"slash","loop":false,
                "hits":[{"time_s":0.74,"min_speed_mps":8,"target":target,"direction":direction}],
                "style":{"preset":"knight","action":"slash","rig":"human","weapon":"left","loop_required":false,
                    "target":target,"min_speed_mps":8,"direction":direction}});
            s.stacks[0].slash_intent=Some(slash::brief(&json!({"target":target,"direction":direction,"min_speed_mps":8})).unwrap());
            reopen_legacy(&mut s,&f);
            call(&mut s,"add_marker",json!({"name":"WeaponTrace","time":0.69,"end_time":0.82})).unwrap();
            let mut keys: Vec<(&str,u32,[f32;3])>=vec![];
            if vertical {
                let sign=if direction=="up"{1.}else{-1.};
                for (i,r) in [(0,70.),(41,70.),(48,-90.),(90,-90.)] {keys.push(("hand_l",i,[r*sign,0.,0.]));}
                for (i,r) in [(0,-15.),(41,-5.),(48,5.),(90,10.)] {keys.push(("root",i,[0.,r,0.]));}
            } else {
                let (a,b)=if direction=="left"{(-100.,60.)}else{(38.,-122.)};
                for (i,r) in [(0,a),(41,a),(52,b),(90,b)] {keys.push(("root",i,[0.,r,0.]));}
            }
            for bone in ["spine_02","head","upperarm_r","lowerarm_r","clavicle_l"] {
                for (i,r) in [(0,0.),(25,5.),(55,-3.),(90,0.)] {keys.push((bone,i,[0.,0.,r]));}
            }
            // Use the editor path, including its joint limits, for the wrist swing.
            for (bone,frame,rotation) in keys {
                call(&mut s,"set_bone_pose",json!({"bone":bone,"time":frame as f64/60.,
                    "from":"rest","space":"world","rotate_by_deg":rotation})).unwrap();
            }
            let v=call(&mut s,"run_production_checks",json!({})).unwrap();
            let clip=&v["clips"][0];
            assert_eq!(v["status"],"passed","{direction}: {}",explain(clip));
            for name in ["validate_slash","finalize_slash"] {
                assert!(clip["checks"].as_array().unwrap().iter().any(|r| r["check"]==name && r["status"]=="passed"));
            }
            let dir=Scratch::new(direction);
            call(&mut s,"export_glb",json!({"path":dir.0.join("cut.glb")})).unwrap();
        }
    }

    #[test]
    fn policy_thirteen_rejects_a_previously_cached_clip_digest() {
        assert_eq!(POLICY, 13);
        let s = session(human(), "Idle", 60, IDLE);
        let scene = s.production_scene_digest().unwrap();
        let mut old = Digest(Default::default());
        let mut st = s.stacks[0].clone();
        st.active_layer = None;
        serde_json::to_writer(&mut old, &(12u32, scene, st.receipt, &st, &s.props)).unwrap();
        let previous = old.0.finish();
        remember(previous, json!({"status":"passed"}));
        assert_ne!(s.production_fingerprint(0, scene).unwrap(), previous);
        assert_ne!(s.production_status()["clips"][0]["can_export"], true);
    }

    #[test]
    fn the_fingerprint_covers_faces_and_materials() {
        let mut s = session(human(), "Idle", 60, IDLE);
        let print = |s: &AnimSession| s.production_scene_digest().unwrap();
        let mut seen = vec![print(&s)];
        type Change = fn(&mut crate::mesh::Model);
        let changes: [Change; 7] = [
            |m| m.primitives[0].morph_targets.push(crate::mesh::MorphTarget { name: "smile".into(), position_deltas: vec![[0.; 3]; 4], normal_deltas: vec![] }),
            |m| m.primitives[0].morph_targets[0].position_deltas[2][1] = 0.01,
            |m| m.materials.push(crate::mesh::Material::pbr("skin", [1.; 4], 0., 0.5)),
            |m| m.materials[0].roughness = 0.6,
            |m| m.primitives[0].material_index = Some(0),
            |m| m.materials[0].base_color_texture = Some(crate::mesh::TextureData { width: 1, height: 1, rgba: Arc::new(vec![1, 2, 3, 4]) }),
            |m| Arc::make_mut(&mut m.materials[0].base_color_texture.as_mut().unwrap().rgba)[0] = 9,
        ];
        for (n, change) in changes.iter().enumerate() {
            change(s.model.as_mut().unwrap());
            let now = print(&s);
            assert!(!seen.contains(&now), "change {n}");
            seen.push(now);
        }
    }

    #[test]
    fn a_blow_that_cannot_be_scored_is_not_waved_through() {
        // Too short in front of the blow for the scorer to read.
        let mut s = session(human(), "Atk_Slash", 30, &[]);
        call(&mut s, "attach_prop", json!({"bone":"hand_r","builtin":"sword"})).unwrap();
        let form: Form = serde_json::from_value(json!({"purpose":"","attack_type":"strike","loop":false,"style":{},
            "hits":[{"time_s":0.05,"type":"slash","min_speed_mps":8},{"time_s":0.3,"strike_bone":"hand_r","min_speed_mps":2}]})).unwrap();
        let q = style::resolve(&json!({"preset":"knight","action":"strike","rig":"human","weapon":"right","strike_bone":"hand_r","target":{"distance":1,"radius":0.2}})).unwrap().request;
        let mut rows = Vec::new();
        s.attack_rows(&form, &q, &mut rows).unwrap();
        let scores: Vec<_> = rows.iter().filter(|r| r["check"] == "score_motion").map(|r| (r["hit"].clone(), r["status"].clone())).collect();
        // The slash inside a strike combo is scored on its own, and an error is not `not_applicable`.
        assert_eq!(scores, [(json!(1), json!("unverified"))]);
    }
}
