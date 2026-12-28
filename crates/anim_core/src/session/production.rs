//! What an automated caller must hand in and pass before a clip may leave the program.
//!
//! The form says why the clip moves and is checked against its name, its locked style and the rig.
//! Submitting it gives the clip a receipt that lives in this process only, with the motion as it was then: a form
//! typed into a project file has none, a copied clip gets none, and a clip that did not change since has not been
//! made for that intent.
//! The checks then run on exactly the clip that will be written. A pass is remembered in memory under a
//! fingerprint of everything the checks read, so one changed key, prop or limit makes it void. It is never read
//! from a project, a caller or an environment variable, and there is no option to skip it.
use super::*;
use crate::motion_style::{self as style, Request};
use std::collections::HashMap;
use std::hash::Hasher;
use std::sync::{Arc, Mutex, Weak};

/// Limits below were set from 280 delivered clips (2026-12-28), see docs/설명서/내보내기검사.md.
const MIN_SLASH_MPS: f32 = 8.;
const MIN_THRUST_MPS: f32 = 2.5;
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
/// Every delivered clip reads 0. The elbow's reading turns with the forearm, so it stays advice.
const MAX_REVERSED_KNEE_DEG: f64 = 10.;
/// Raise this when a check or a limit changes: every earlier pass becomes void.
const POLICY: u32 = 3;
const MAX_TARGET_RADIUS: f32 = 0.6;
const MAX_TARGET_SPAN: f32 = 2.5;
const MAX_FLOOR_SHIFT_M: f32 = 0.1;
/// A held weapon this fast against the body is a blow, whatever the form calls it. A fall may fling it faster.
const HIDDEN_BLOW_MPS: f64 = 10.;
const FLUNG_WEAPON_MPS: f64 = 14.;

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
    ("summon", "소환", "Summon"),
    ("ground", "땅에서 솟기", "From the ground"),
    ("projectile", "날아가는 공격", "Projectile"),
    ("spray", "분사·소리", "Spray or sound"),
    ("aura", "주변 범위", "Area around it"),
];

/// A word that makes a clip an attack by itself.
const BLOW: &[&str] = &["slash", "stab", "thrust", "strike", "slam", "smash", "punch", "kick", "bite", "claw", "sweep", "swipe",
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

#[derive(Clone, Copy, PartialEq, Debug)]
struct NameSense {
    attack: bool,
    melee: bool,
    /// It names a weapon but no blow, so it may be a blow or a summoned one.
    armed: bool,
    shot: bool,
    /// The part before or after the blow or shot. A stage word in front of the blow (`AimFire`) does not count.
    stage: bool,
    /// How many blows the name announces.
    blows: usize,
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
    NameSense { attack, melee, armed: attack && !melee && at(WEAPON).is_some(), shot: attack && at(SHOT).is_some(),
        stage: last(STAGE).is_some_and(|s| act.is_none_or(|a| s > a)), blows }
}

/// What the timeline itself says happens, one entry for each event, in time order.
#[derive(Default)]
struct Events {
    /// `(from, until)` of each window in which a weapon or a body part deals damage by touching.
    traces: Vec<(f64, f64)>,
    /// The traces, and the hits that are only named (`Hit_1`). A gun or a spray may be marked that way too.
    blows: Vec<(f64, f64)>,
    shots: Vec<f64>,
    effects: usize,
}

/// Gives every window one time of its own and returns the windows left without. A time never answers for two.
fn unanswered(windows: &[(f64, f64)], times: impl Iterator<Item = f64>, slack: f64) -> Vec<f64> {
    let mut open = windows.to_vec();
    let mut times: Vec<f64> = times.collect();
    times.sort_by(f64::total_cmp);
    for t in times {
        // Of the windows it fits, the one that closes first: the others can still wait for a later time.
        let fits = (0..open.len()).filter(|&i| (open[i].0 - slack..=open[i].1 + slack).contains(&t));
        if let Some(i) = fits.min_by(|&a, &b| open[a].1.total_cmp(&open[b].1)) {
            open.remove(i);
        }
    }
    open.into_iter().map(|w| w.0).collect()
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
        if has(&["end", "종료"]) {
            continue;
        }
        let word: String = m.name.to_lowercase().chars().filter(|c| c.is_alphabetic()).collect();
        if word.contains("weapontrace") || word.contains("hitbox") || matches!(word.as_str(), "trace" | "tracestart" | "hitstart" | "hitwindow" | "damagewindow") {
            add(&mut out.traces, m.time, m.end_time.unwrap_or(m.time + 0.3));
        } else if matches!(word.as_str(), "hit" | "타" | "타격") {
            add(&mut named, m.time, m.end_time.unwrap_or(m.time));
        }
        let fired = has(SHOT) || has(LAUNCH);
        if fired && out.shots.last().is_none_or(|last| m.time - last > SAME_MOMENT_S) {
            out.shots.push(m.time);
        }
        out.effects += usize::from(fired || has(EFFECT));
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

    fn explained(&self) -> bool {
        self.reason.as_deref().is_some_and(says_something)
    }

    /// Every condition the checks will hold the clip to, with what the style leaves to the defaults filled in.
    fn conditions(&self) -> Value {
        let own = |v: &Option<Value>| v.clone().filter(|v| !v.is_null()).unwrap_or_else(|| self.style["target"].clone());
        let hits: Vec<Value> = self.hits().iter().map(|h| {
            let kind = h.kind.as_deref().unwrap_or(&self.attack_type);
            json!({"time_s":h.time_s,"type":kind,"target":own(&h.target),"direction":h.direction.as_deref().unwrap_or("any"),
                "strike_bone":h.strike_bone.as_deref().map_or_else(|| self.style["strike_bone"].clone(), |b| json!(b)),
                "weapon_end":h.weapon_end.as_deref().unwrap_or("tip"),
                "min_speed_mps":h.min_speed_mps.map(f64::from).or_else(|| self.style["min_speed_mps"].as_f64())})
        }).collect();
        let shots: Vec<Value> = self.shots().iter().map(|s| json!({"time_s":s.time_s,"target":s.target,"type":s.kind.as_deref().unwrap_or("fire"),"bone":s.bone})).collect();
        json!({"attack_type":self.attack_type,"loop":self.looping,"effect":self.effect,"hits":hits,"shots":shots})
    }

    /// What this form asks less of than one accepted before. A new blow or a higher speed is fine.
    fn relaxes(&self, old: &Self) -> Option<&'static str> {
        let (new, before) = (self.conditions(), old.conditions());
        if motion_gate::weaker(&json!({"request":old.style}), &json!({"request":self.style})) {
            return Some("동작 스타일");
        }
        for (key, word) in [("attack_type", "공격 종류"), ("loop", "반복 여부"), ("effect", "효과 종류")] {
            if !before[key].is_null() && new[key] != before[key] {
                return Some(word);
            }
        }
        let near = |a: &Value, b: &Value| a.as_f64().zip(b.as_f64()).is_some_and(|(a, b)| (a - b).abs() < 1e-3);
        // The same place, no wider and no taller.
        let within = |a: &Value, b: &Value| match (crate::overlay::Target::read(a), crate::overlay::Target::read(b)) {
            (Ok(Some(a)), Ok(Some(b))) => (a.distance - b.distance).abs() < 1e-3 && (a.angle - b.angle).abs() < 1e-3
                && a.radius <= b.radius + 1e-4 && a.height[0] >= b.height[0] - 1e-4 && a.height[1] <= b.height[1] + 1e-4,
            _ => false,
        };
        for (key, word) in [("hits", "타격"), ("shots", "발사")] {
            let kept = |b: &Value| new[key].as_array().into_iter().flatten().any(|a| near(&a["time_s"], &b["time_s"]) && within(&a["target"], &b["target"])
                && ["type", "strike_bone", "weapon_end", "bone"].iter().all(|k| a[*k] == b[*k])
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

        let sense: Vec<NameSense> = names.iter().map(|n| read_name(n, scene.model)).collect();
        // The name that breaks the rule is the one to show, and that may be an older one.
        let named = |rule: &dyn Fn(&NameSense) -> bool| names.iter().zip(&sense).find(|(_, s)| rule(s)).map(|(n, _)| n.as_str()).unwrap_or_default();
        let shown = named(&|s| s.attack);
        let attack = sense.iter().any(|s| s.attack);
        // A name the clip once had counts as much as the one it has now.
        let melee = sense.iter().any(|s| s.melee && !s.stage);
        let armed = sense.iter().any(|s| s.armed && !s.stage);
        let fires = sense.iter().any(|s| s.shot && !s.stage);
        let events = &scene.events;
        no(attack && kind == "none", &format!("'{shown}'은 공격 이름인데 attack_type이 none입니다. 공격 종류를 밝히세요."));
        no(attack && !self.melee() && !matches!(action, "gesture" | "idle"), &format!(
            "'{shown}'은 공격 이름인데 동작을 {action}(으)로 낮췄습니다. 베기는 slash, 찌르기는 thrust, 몸·둔기 타격은 strike로 만드세요."));
        no(melee && !self.melee() && kind != "none", &format!(
            "'{}'은 직접 때리는 공격 이름입니다. {kind}(으)로 분류해 타격 검사를 피할 수 없습니다.", named(&|s| s.melee && !s.stage)));
        no(!events.traces.is_empty() && !self.melee(), &format!(
            "타임라인에 직접 때리는 구간 마커(WeaponTrace 등)가 {}개 있습니다. {kind}(으)로 분류할 수 없습니다. slash, thrust, strike 중 실제 종류로 제출하세요.", events.traces.len()));
        no(armed && !self.melee() && !matches!(kind, "none" | "ranged") && self.effect.is_none(), &format!(
            "effect: '{}'에 무기 이름이 있습니다. 손에 든 무기로 때리면 strike 등으로, 소환하거나 땅에서 솟는 공격이면 special과 effect로 제출하세요.", named(&|s| s.armed && !s.stage)));
        no(self.effect.is_some() && kind != "special", "effect는 special에만 씁니다.");
        no(self.effect.as_deref().is_some_and(|e| !EFFECTS.iter().any(|c| c.0 == e)), "effect: summon, ground, projectile, spray, aura 중 하나입니다.");
        no(made && self.effect.is_some() && events.effects == 0, "effect: 효과가 나오는 시각에 마커가 없습니다. add_marker로 GroundSpike, Burst, Summon처럼 표시하세요.");
        match kind {
            "slash" | "thrust" | "strike" => no(action != kind, &format!("attack_type {kind}에는 style.action도 {kind}이어야 합니다(지금 {action}).")),
            "ranged" | "setup" | "special" => {
                no(!matches!(action, "gesture" | "idle"), "원거리·준비·특수 공격의 style.action은 gesture 또는 idle입니다.");
                no(!self.explained(), "reason: 직접 때리지 않는 공격인 이유를 10자 이상으로 쓰세요.");
            }
            _ => no(matches!(action, "slash" | "thrust" | "strike"), "style.action이 공격인데 attack_type이 none입니다."),
        }

        no(self.looping != (q.loop_required == Some(true)), "loop와 style.loop_required가 다릅니다.");
        no(scene.looping && !self.looping, "loop: 이 클립은 반복 재생으로 설정되어 있습니다. loop를 true로 제출해 이음매 검사를 받으세요.");
        let tokens = names.first().map(|n| crate::ik::tokenize_bone_name(n)).unwrap_or_default();
        let has = |words: &[&str]| tokens.iter().any(|t| words.contains(&t.as_str()));
        no(!self.looping && !self.explained() && (q.gait() || action == "idle" || has(&["loop"])),
            "reason: 대기·이동·Loop 동작을 반복하지 않게 만든 이유를 10자 이상으로 쓰세요.");
        no(!attack && !self.explained() && !q.gait() && scene.rig != "flying" && has(&["walk", "run"]),
            "reason: 걷기·달리기 이름인데 이동 동작으로 만들지 않은 이유를 10자 이상으로 쓰세요.");

        no(q.rig.as_deref().unwrap_or("human") != scene.rig, &format!("style.rig가 실제 뼈대({})와 다릅니다.", scene.rig));
        no(q.weapon() == "auto" && scene.holds, "style.weapon: 손에 무기를 들었으니 auto 대신 어느 손인지 밝히세요.");
        no(q.weapon() == "none" && (scene.holds || scene.built_in), "style.weapon이 none인데 손에 무기가 있습니다.");
        no(!matches!(q.weapon(), "none" | "auto") && !scene.holds && !scene.built_in, &format!(
            "style.weapon이 {}인데 손에 보이는 무기가 없습니다. attach_prop으로 먼저 붙이세요.", q.weapon()));
        no(q.strike_bone.as_deref().is_some_and(|b| !scene.has(b)), "style.strike_bone: 이 모델에 없는 본이거나 붙인 무기가 없습니다.");

        let inside = |t: f64| t.is_finite() && t > 0. && t < scene.duration;
        let small = |v: &Value| crate::overlay::Target::read(v).ok().flatten().is_some_and(|t|
            t.radius > 0. && t.distance > t.radius && t.radius <= MAX_TARGET_RADIUS && t.height[1] - t.height[0] <= MAX_TARGET_SPAN);
        let size = format!("거리는 반지름보다 멀게, 반지름 {MAX_TARGET_RADIUS}m, 높이 폭 {MAX_TARGET_SPAN}m 이하로 잡으세요.");
        if self.melee() {
            let hits = self.hits();
            no(hits.is_empty(), "hits: 때리는 순간마다 time_s(초)를 적으세요.");
            let promised = sense.iter().map(|s| s.blows).max().unwrap_or(1);
            let missed: Vec<String> = unanswered(&events.blows, hits.iter().map(|h| h.time_s), HIT_WINDOW_S).iter().map(|t| format!("{t:.2}초")).collect();
            no(!missed.is_empty(), &format!("hits: 타격 마커는 {}개인데 {}의 타격을 적지 않았습니다. 마커마다 타격을 하나씩 적으세요. 한 타격이 두 마커를 대신할 수 없습니다.", events.blows.len(), missed.join(", ")));
            no(!hits.is_empty() && hits.len() < promised, &format!("hits: 이름은 {promised}번 때리는 공격인데 타격을 {}개만 적었습니다.", hits.len()));
            no(hits.iter().any(|h| !inside(h.time_s)), "hits.time_s: 처음 닿을 시각을 클립 안에서 지정하세요.");
            no(hits.windows(2).any(|w| w[1].time_s - w[0].time_s < MIN_HIT_GAP_S - 1e-6), "hits: 시각 순서로 적고 0.2초 이상 띄우세요. 더 가까우면 한 번 닿은 것을 두 번 셀 수 있습니다.");
            no(!hits.is_empty() && !hits.iter().any(|h| h.kind.as_deref().unwrap_or(kind) == kind), "hits: attack_type과 같은 종류의 타격이 하나 이상 있어야 합니다.");
            for (n, h) in hits.iter().enumerate() {
                let n = n + 1;
                let own = h.kind.as_deref().unwrap_or(kind);
                let same = own == kind;
                no(!matches!(own, "slash" | "thrust" | "strike"), &format!("hits {n}번 type: slash, thrust, strike 중 하나입니다."));
                no(!small(h.target.as_ref().unwrap_or(&json!(q.target))), &format!("hits {n}번 target: {size}"));
                let floor = match own { "slash" => MIN_SLASH_MPS, "thrust" => MIN_THRUST_MPS, _ => MIN_STRIKE_MPS };
                let locked = scene.slash_speed.filter(|_| kind == "slash").or(q.min_speed_mps).or_else(|| q.power.as_deref().and_then(style::min_speed));
                let asked = h.min_speed_mps.or(locked.filter(|_| same));
                no(asked.is_none_or(|v| !(floor..=100.).contains(&v)), &format!("hits {n}번: {own}의 접촉 속도 기준(min_speed_mps)은 {floor} m/s 이상으로 정하세요."));
                let bone = h.strike_bone.as_deref().or(q.strike_bone.as_deref());
                no(own == "strike" && bone.is_none(), &format!("hits {n}번 strike_bone: 때리는 본 이름이나 prop_tip을 쓰세요."));
                no(h.strike_bone.as_deref().is_some_and(|b| !scene.has(b)), &format!("hits {n}번 strike_bone: 이 모델에 없는 본이거나 붙인 무기가 없습니다."));
                no(h.weapon_end.as_deref().is_some_and(|e| !matches!(e, "tip" | "butt") || own != "strike" || bone != Some("prop_tip")),
                    &format!("hits {n}번 weapon_end: strike_bone이 prop_tip인 타격에서 tip이나 butt를 씁니다."));
                no(own != "strike" && h.strike_bone.is_some(), &format!("hits {n}번 strike_bone은 strike에만 씁니다."));
                no(own == "strike" && bone.is_some_and(|b| scene.blade(b)), "날 있는 무기의 공격은 strike가 아니라 slash 또는 thrust로 만드세요.");
                no(h.direction.as_deref().is_some_and(|d| own != "slash" || !matches!(d, "any" | "left" | "right" | "up" | "down")),
                    &format!("hits {n}번 direction은 slash에서 any, left, right, up, down 중 하나입니다."));
            }
        } else {
            no(self.hits.is_some(), "hits는 slash, thrust, strike에만 씁니다.");
        }
        // A mist or a shout leaves no weapon to aim. A character that holds one has to aim it.
        let unaimed = kind == "special" && self.effect.is_some() && !scene.holds && !scene.built_in;
        no(kind == "ranged" && self.shots().is_empty(), "shots: ranged는 쏘거나 던지는 순간을 하나 이상 적으세요. 조준·장전만 하고 쏘지 않는 단계는 setup입니다.");
        no(fires && kind != "ranged" && !unaimed && self.shots().is_empty(), &format!("shots: '{}'은 쏘는 공격 이름입니다. 쏘는 시각과 겨눈 목표를 적으세요.", named(&|s| s.shot && !s.stage)));
        let marked: Vec<(f64, f64)> = events.shots.iter().map(|&t| (t, t)).collect();
        let missed: Vec<String> = unanswered(&marked, self.shots().iter().map(|s| s.time_s), SHOT_MARK_S).iter().map(|t| format!("{t:.2}초")).collect();
        no(!missed.is_empty() && !unaimed, &format!("shots: 타임라인에 발사·투척 마커가 {}개 있는데 {}의 발사를 적지 않았습니다. 마커마다 발사를 하나씩, 마커와 같은 시각에 적으세요.", marked.len(), missed.join(", ")));
        no(self.shots().windows(2).any(|w| w[1].time_s - w[0].time_s <= SAME_MOMENT_S), "shots: 시각 순서로 적고 한 프레임(1/60초) 넘게 띄우세요. 같은 발사를 두 번 적을 수 없습니다.");
        no(!self.shots().is_empty() && matches!(kind, "none" | "setup"), "shots: 쏘거나 던지면 ranged입니다. setup과 공격 아님에는 쓸 수 없습니다.");
        no(self.shots().iter().any(|s| !inside(s.time_s) || !small(&s.target)), &format!("shots: 시각은 클립 안에서, 목표는 {size}"));
        for (n, s) in self.shots().iter().enumerate() {
            let n = n + 1;
            no(s.kind.as_deref().is_some_and(|k| !matches!(k, "fire" | "throw")), &format!("shots {n}번 type: fire 또는 throw입니다."));
            no(!s.thrown() && !scene.holds && !scene.built_in, &format!("shots {n}번: 쏠 무기가 손에 없습니다. attach_prop으로 붙이거나, 손으로 던지면 type을 throw로 적으세요."));
            no(s.thrown() != s.bone.is_some(), &format!("shots {n}번 bone: 던지는 손의 본 이름은 throw에만, 그리고 반드시 적으세요."));
            no(s.bone.as_deref().is_some_and(|b| b == "prop_tip" || !scene.has(b)), &format!("shots {n}번 bone: 이 모델에 없는 본입니다."));
        }
        no(q.floor_y.is_some_and(|y| (y - scene.floor).abs() > MAX_FLOOR_SHIFT_M), "style.floor_y가 모델의 실제 바닥과 10cm 넘게 다릅니다.");
        out
    }
}

struct Scene<'a> {
    model: Option<&'a str>,
    rig: &'static str,
    holds: bool,
    built_in: bool,
    skeleton: &'a crate::skeleton::Skeleton,
    /// Hands that hold a weapon with an edge.
    blades: Vec<usize>,
    slash_speed: Option<f32>,
    duration: f64,
    looping: bool,
    events: Events,
    floor: f32,
}
impl Scene<'_> {
    /// Can this part of the character be measured at all?
    fn has(&self, bone: &str) -> bool {
        if bone == "prop_tip" { self.holds } else { self.skeleton.find_bone_by_name(bone).is_some() }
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
static VERDICTS: Mutex<(Vec<u64>, Option<HashMap<u64, Value>>)> = Mutex::new((Vec::new(), None));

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
static LEDGER: Mutex<(u64, Vec<(u64, Arc<Receipt>)>)> = Mutex::new((0, Vec::new()));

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
    /// Renaming an attack does not turn it into something else, whoever renames it.
    pub fn rename(&mut self, to: &str) {
        let from = std::mem::replace(&mut self.base.name, to.to_string());
        self.note_name(&from);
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
            (!old.melee || s.melee) && (!old.armed || s.armed || s.melee) && (!old.shot || s.shot) && (old.stage || !s.stage) && s.attack && s.blows >= old.blows
        };
        if old.attack && !self.known_names().iter().any(told) {
            self.lock_history.push(json!({"event":"rename","from":from}));
        }
    }

    /// A person may change what was asked for. An automated caller may only ask for more.
    pub fn release_intent(&mut self) {
        let before = json!({"intent":self.production_intent});
        self.lock_history.push(json!({"event":"unlock","mcp":false,"before":before,"after":Value::Null}));
    }

    /// The forms accepted for this clip or the ones it came from, since a person last released them.
    fn accepted_forms(&self) -> Vec<Form> {
        let from = self.lock_history.iter().rposition(|e| e["event"] == "unlock" && e["mcp"] == false).map_or(0, |i| i + 1);
        self.lock_history[from..].iter().filter(|e| e["event"] == "intent").filter_map(|e| Form::read(&e["form"]).ok()).collect()
    }

    /// Does the form in force ask for less than one accepted before? An undo brings an older form back with its receipt,
    /// and that must not take back what was added since.
    fn weakened(&self) -> Option<String> {
        let form = Form::read(&self.production_intent.as_ref()?["form"]).ok()?;
        let word = self.accepted_forms().iter().find_map(|old| form.relaxes(old))?;
        Some(format!("되돌리기로 전에 접수한 의도보다 {word} 조건이 약해졌습니다. redo로 되살리거나, 마지막에 접수한 조건 이상으로 다시 제출하세요."))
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
        "miss" | "strike_gap_m" | "tip" | "surface" | "contact" => "refine_motion의 hits나 steps로 몸을 더 보내고, 타격 시각의 손·발 키가 목표에 닿게 다시 만드세요.",
        "first_speed_m_s" | "strike_speed" | "thrust_speed" | "sustained_m_s" | "closing_speed_m_s" | "follow_m" => "준비 자세를 더 크게 잡고 타격 직전 구간을 짧게 해 닿는 순간의 속도를 높이세요.",
        "cut_edge" | "edge_error_deg" | "back_edge" | "flat_edge" => "당기는 구간에서 손목과 무기 방향을 미리 돌려 앞날이 목표를 향하게 하세요.",
        "weakened" => "마지막에 접수한 조건을 모두 지키는 동작으로 다시 만드세요.",
        "events" => "마커마다 hits나 shots를 하나씩 적어 새로 제출하고 다시 검사하세요.",
        "submission" => "submit_production_intent로 의도를 접수한 다음 동작을 만드세요.",
        "changed" => "다른 작업이 끝난 뒤 run_production_checks를 다시 실행하세요.",
        "weapon_end" | "grip" => "때리는 끝이 먼저 목표에 닿게 손과 무기의 방향을 다시 잡으세요.",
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
        let unit = crate::anatomy::metres_per_unit(s);
        let low = model.compute_bounds().0.y * unit;
        Ok(Scene {
            model: Some(&model.name),
            rig: motion_samples::review_rig(s).kind,
            holds: !armed.is_empty(),
            built_in: motion_samples::weapon_bones(model).into_iter().any(|b| hand_of(b).is_some()),
            blades: armed.iter().filter(|a| a.1).map(|a| a.0).collect(),
            skeleton: s,
            slash_speed: st.slash_intent.as_ref().and_then(|v| v["min_speed_mps"].as_f64()).map(|v| v as f32),
            duration: st.duration(),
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
        serde_json::to_writer(&mut out, &(scene, st.receipt, &st, &props)).map_err(|e| e.to_string())?;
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
        let mut form = Form::read(params)?;
        if form.style.get("loop_required").is_none_or(Value::is_null) {
            form.style["loop_required"] = json!(form.looping);
        }
        let request = style::resolve(&form.style)?.request;
        let st = self.current_stack().ok_or("먼저 클립을 만드세요.")?;
        let mut scene = self.production_scene(st)?;
        // Before the lock a slash is held to the speed in the form; afterwards to the locked one.
        scene.slash_speed = scene.slash_speed.or(request.min_speed_mps);
        let mut wrong = form.conflicts(&request, &st.known_names(), &scene, false);
        wrong.extend(self.lock_differs(st, &form.style));
        let accepted = st.accepted_forms();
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
        let saved = json!({"id":id,"before_edit":before_edit,"hit_ids":hit_ids,"form":form});
        if st.motion_style.is_none() {
            self.lock_motion_style(&form.style)?;
        } else {
            self.record_history("MCP submit_production_intent");
        }
        let clip = self.active_stack.unwrap();
        let mut props = self.props.clone();
        props.iter_mut().for_each(|p| p.tracks.retain(|t| t.clip == clip));
        let st = self.current_stack_mut().unwrap();
        st.production_intent = Some(saved.clone());
        st.lock_history.push(event);
        st.receipt = issue(Arc::new(Receipt { intent: saved.clone(), stack: st.clone(), props }));
        Ok(json!({"status":"submitted","intent":saved,"locked":st.motion_style,
            "next":"이제부터 만든 동작만 내보낼 수 있습니다. 동작을 만든 뒤 run_production_checks를 통과하세요. 통과한 뒤 고치거나 프로젝트를 다시 열면 다시 접수하고 검사하세요."}))
    }

    /// The form may say more than an older lock did, never something else.
    fn lock_differs(&self, st: &LayerStack, asked: &Value) -> Vec<String> {
        let Some(lock) = st.motion_style.as_ref().map(|b| &b["request"]) else { return vec![] };
        let same = |key: &str, a: &Value| {
            let b = &lock[key];
            alike(a, b) || match key {
                "rig" => b.is_null() && a == "human",
                "weapon" => b.is_null() || b == "auto",
                "loop_required" => a.as_bool().unwrap_or_default() == b.as_bool().unwrap_or_default(),
                "min_speed_mps" => b.is_null() && st.slash_intent.as_ref().is_some_and(|s| s[key].as_f64() == a.as_f64()),
                _ => a.is_null(),
            }
        };
        asked.as_object().into_iter().flatten().filter(|(k, v)| !same(k, v))
            .map(|(k, v)| format!("이미 잠긴 {k}({})과 제출한 값({})이 다릅니다. 새 클립에서 의도를 다시 제출하세요.", text_of(&lock[k]), text_of(v))).collect()
    }

    /// The submitted form read again against the clip as it is now.
    fn current_form(&self) -> Result<(Form, Request), Vec<String>> {
        let one = |e: String| vec![e];
        let st = self.current_stack().ok_or_else(|| one("활성 클립이 없습니다.".into()))?;
        let form = Form::read(&st.production_intent.as_ref()
            .ok_or_else(|| one("제작 의도를 제출하지 않았습니다. submit_production_intent로 먼저 제출하세요.".into()))?["form"]).map_err(one)?;
        let lock = st.motion_style.as_ref().ok_or_else(|| one("제작 의도와 함께 잠근 동작 스타일이 없습니다.".into()))?;
        let mut q = style::resolve(&lock["request"]).map_err(one)?.request;
        let asked = style::resolve(&form.style).map_err(one)?.request;
        let scene = self.production_scene(st).map_err(one)?;
        // An older lock may leave the hand open; the form names it.
        if q.weapon() == "auto" {
            q.weapon = asked.weapon;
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
        let held = (0..self.props.len()).filter(|&i| self.props[i].visible && [r, l].iter().any(|&h| crate::anatomy::under(s, self.props[i].socket_bone, h)))
            .map(|i| self.held(i)).collect::<Result<Vec<_>, _>>()?;
        if held.is_empty() {
            return Ok(None);
        }
        let hub = read_body(s).hub.ok_or("골반이나 몸체 중심을 찾지 못했습니다.")?;
        let unit = crate::anatomy::metres_per_unit(s);
        let n = (st.duration() * f64::from(st.fps())).round() as usize;
        let mut last: Option<Vec<Vec3>> = None;
        let mut best = (0f32, 0);
        for i in 0..=n {
            let t = i as f64 / f64::from(st.fps());
            let w = s.compute_world_matrices(&st.evaluate(s, t));
            let ends: Vec<Vec3> = held.iter().flat_map(|h| h.at(&w, t)).map(|p| (p - w[hub].w_axis.truncate()) * unit).collect();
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
        json!({"status":status,"clip_index":self.active_stack,"clip":st.map(|s| &s.base.name),
            "intent":st.and_then(|s| s.production_intent.as_ref()),"score":score,"failed":failed,"checks":rows,"next":next})
    }

    fn fill_rows(&mut self, form: &Form, q: &Request, rows: &mut Vec<Value>, score: &mut Value) -> Result<(), String> {
        let human = !q.animal();
        // `finalize_motion` runs everything `validate_motion` does and, for a slash, `finalize_slash` too.
        let verdict = self.motion_verdict(true, &json!({}))?;
        *score = verdict["score"].clone();
        let blocking: Vec<&Value> = verdict["issues"].as_array().into_iter().flatten().filter(|i| i["blocking"] == true).collect();
        let list = |pick: &dyn Fn(&Value) -> bool| -> Vec<Value> {
            blocking.iter().filter(|i| pick(i)).map(|i| {
                let data = if i["data"].is_object() { i["data"].clone() } else { json!({"value":i["data"]}) };
                problem(i["code"].as_str().unwrap_or_default(), i["message"].as_str().unwrap_or_default(), &data)
            }).collect()
        };
        for (check, label) in [("check_body_limits", "신체 한계"), ("analyze_upper_body", "상체"), ("analyze_dynamics", "연속성·힘 전달")] {
            if !human && check != "analyze_dynamics" {
                rows.push(row(check, label, "not_applicable", Value::Null, "사람형 전용 검사입니다. 비사람형은 finalize_motion의 다리 길이·겹침·바닥 검사를 받습니다.", vec![]));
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
        let names: &[(&str, &str)] = if form.attack_type == "slash" {
            &[("validate_motion", "동작 검사"), ("finalize_motion", "동작 완성 판정"), ("validate_slash", "검격 검사"), ("finalize_slash", "검격 완성 판정")]
        } else {
            &[("validate_motion", "동작 검사"), ("finalize_motion", "동작 완성 판정")]
        };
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

        let s = &self.model.as_ref().unwrap().skeleton;
        let focus = match q.strike_bone.as_deref() {
            Some(b) => self.resolve_moving_point(&json!(b))?.0,
            None => self.grip_bone().or_else(|| crate::motion_ops::find_hand_pair(s).map(|(r, l)| if q.weapon() == "left" { l } else { r }))
                .or_else(|| read_body(s).hub).ok_or("검토할 본을 찾지 못했습니다.")?,
        };
        let review = crate::motion_review::review(self, &json!({"bone":focus}))?;
        // The reading names no joint only when none of them turned at all. Anything else missing was not measured.
        let fastest = match &review["current"] {
            Value::Object(o) => match o.get("fastest_joint") {
                Some(Value::Null) => Some(0.),
                Some(joint) => joint["degrees_per_second"].as_f64().filter(|v| v.is_finite()),
                None => None,
            },
            _ => None,
        };
        rows.push(judged("review_motion", "관절 속도", fastest, |v| v <= MAX_JOINT_DEG_S, "초당 2400° 이하",
            &format!("{}이(가) 한순간에 튑니다.", review["current"]["fastest_joint"]["bone"].as_str().unwrap_or("관절"))));

        let genre = match (q.rig.as_deref().unwrap_or("human"), q.action.as_str()) {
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
            self.attack_rows(form, q, rows)?;
        } else {
            rows.push(row("review_attack", "공격 검사", "not_applicable", Value::Null, "직접 때리는 동작이 아닙니다.", vec![]));
            if let Some((speed, frame)) = self.weapon_speed()? {
                let limit = if matches!(q.action.as_str(), "hit" | "death") { FLUNG_WEAPON_MPS } else { HIDDEN_BLOW_MPS };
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
        let (hits, shots) = (measured("hit_contact", "hit"), measured("aim", "shot"));
        // `conflicts` lets only a melee form have hits, and only an effect without a weapon leave its shots out.
        let blows = if form.melee() { events.blows.len() } else { 0 };
        let fired = if form.shots().is_empty() { 0 } else { events.shots.len() };
        if hits + shots + blows + fired > 0 || form.melee() {
            let ok = hits == form.hits().len() && shots == form.shots().len() && hits >= blows && shots >= fired;
            rows.push(row("events", "마커와 검사 대조", if ok { "passed" } else { "unverified" },
                json!({"hit_markers":blows,"hits":form.hits().len(),"hits_measured":hits,"shot_markers":fired,"shots":form.shots().len(),"shots_measured":shots}), "마커마다 검사 하나",
                if ok { vec![] } else { vec![problem("events", "타격이나 발사 마커 가운데 검사하지 못한 것이 있습니다.", &Value::Null)] }));
        }
        Ok(())
    }

    /// Every blow in the form gets its own window. No blow can stand in for another.
    fn attack_rows(&self, form: &Form, q: &Request, rows: &mut Vec<Value>) -> Result<(), String> {
        let slash = self.current_stack().and_then(|s| s.slash_intent.clone()).unwrap_or_default();
        for (n, h) in form.hits().iter().enumerate() {
            let own = h.kind.as_deref().unwrap_or(&form.attack_type);
            let same = own == form.attack_type;
            let target = h.target.clone().unwrap_or_else(|| json!(q.target));
            let speed = h.min_speed_mps.map(f64::from).or_else(|| slash["min_speed_mps"].as_f64().filter(|_| own == "slash"))
                .or_else(|| q.min_speed_mps.map(f64::from).filter(|_| same)).unwrap_or(f64::from(match own { "slash" => MIN_SLASH_MPS, "thrust" => MIN_THRUST_MPS, _ => MIN_STRIKE_MPS }));
            let kind = match own { "slash" => "sweep", "thrust" => "thrust", _ => "impact" };
            let edge = slash["cut_edge"].as_str().unwrap_or("outer");
            let bone = h.strike_bone.as_deref().or(q.strike_bone.as_deref()).filter(|_| own == "strike");
            let mut ask = json!({"kind":kind,"hit_time":h.time_s,"target":target});
            if own == "slash" {
                ask["cut_edge"] = json!(edge);
            }
            if let Some(b) = bone.filter(|b| *b != "prop_tip") {
                ask["bone"] = json!(b);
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
            let tag = |mut r: Value| { r["hit"] = json!(n + 1); r["time_s"] = json!(h.time_s); r };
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
            if own == "strike" {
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
                        need("tip", Some(if contact["first_part"] == "tip" { contact["position_along_shaft"].as_f64().unwrap_or(0.) } else { 0. }), 0.9, "무기 끝이 먼저 닿아야 합니다.");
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
                let butt = h.weapon_end.as_deref() == Some("butt");
                if own == "strike" && along.is_none_or(|v| if butt { v > 0.5 } else { v < 0.5 }) {
                    bad.push(problem("weapon_end", if butt { "자루 쪽이 먼저 닿아야 하는데 반대쪽이 닿았습니다." } else { "때리는 끝이 아니라 자루 쪽이 먼저 닿았습니다. 끝이 뒤바뀌었으면 소품의 tip_end를 지정하세요." },
                        &json!({"value":along,"limit":if butt { "0.5 이하" } else { "0.5 이상" }})));
                }
                // The place the hands hold cannot be what lands.
                if let Some([from, to]) = w.grip().filter(|g| along.is_none_or(|v| (f64::from(g[0])..=f64::from(g[1])).contains(&v))) {
                    bad.push(problem("grip", "손으로 잡은 구간이 먼저 닿았습니다.", &json!({"value":along,"limit":format!("{from:.2}~{to:.2} 밖")})));
                }
            }
            rows.push(tag(row("hit_contact", "타격 접촉", if bad.is_empty() { "passed" } else { "failed" },
                json!({"first_s":contact["first_s"],"speed_m_s":contact["first_speed_m_s"],"part":contact["first_part"],"min_gap_m":contact["min_gap_m"]}),
                &format!("{}초 ±0.1초, {speed} m/s 이상", h.time_s), bad)));
            if own != "strike" {
                // Each blow is read in its own window: a good first cut does not speak for a bad second one.
                rows.push(tag(match self.score_active(&json!({"hit_start":(h.time_s - HIT_WINDOW_S).max(0.),"hit_end":h.time_s + HIT_WINDOW_S})) {
                    Ok(v) => judged("score_motion", "공격 품질 점수", v["total"].as_f64(), |v| v >= MIN_MELEE, "45점 이상", "전문가 공격과 비교한 점수가 낮습니다."),
                    Err(e) => row("score_motion", "공격 품질 점수", "unverified", Value::Null, "45점 이상", vec![problem("score_motion", &e, &Value::Null)]),
                }));
            }
        }
        Ok(())
    }

    /// The world position of the target's foot, in metres.
    fn shot_target(&self, shot: &Shot) -> Result<(crate::overlay::Target, Vec3), String> {
        let s = &self.model.as_ref().ok_or("로드된 모델이 없습니다.")?.skeleton;
        let st = self.current_stack().ok_or("활성 클립이 없습니다.")?;
        let hub = crate::motion_ops::bone_for_role(s, "Hips").or(read_body(s).hub).ok_or("골반이나 몸체 중심을 찾지 못했습니다.")?;
        let target = crate::overlay::Target::read(&shot.target)?.ok_or("쏠 목표가 필요합니다.")?;
        let start = s.compute_world_matrices(&st.evaluate(s, 0.))[hub].w_axis.truncate() * crate::anatomy::metres_per_unit(s);
        Ok((target, target.foot(s, start)))
    }

    /// Degrees between the barrel and the target when the shot leaves, 180 when it points straight away.
    fn aim_error(&self, shot: &Shot) -> Result<f64, String> {
        let (target, foot) = self.shot_target(shot)?;
        let model = self.model.as_ref().ok_or("로드된 모델이 없습니다.")?;
        let (s, st) = (&model.skeleton, self.current_stack().ok_or("활성 클립이 없습니다.")?);
        let world = s.compute_world_matrices(&st.evaluate(s, shot.time_s));
        let [tip, butt] = match self.held_weapon()? {
            Some(w) if !w.prop.bone_poses.is_empty() || w.prop.tracks.iter().any(|t| Some(t.clip) == self.active_stack && t.bone.is_some()) =>
                return Err("소품 안의 본을 움직인 무기는 겨눈 방향을 잴 수 없습니다.".into()),
            Some(w) => w.at(&world, shot.time_s),
            None => motion_samples::embedded_grip(model).map(|w| [w.tip, w.butt].map(|p| world[w.bone].transform_point3(p)))
                .ok_or("쏘는 무기의 방향을 잴 수 없습니다. 무기를 손에 붙이세요.")?,
        }.map(|p| p * crate::anatomy::metres_per_unit(s));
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
        let at = |t: f64| s.compute_world_matrices(&st.evaluate(s, t))[bone].w_axis.truncate() * crate::anatomy::metres_per_unit(s);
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
        Ok(json!({"status":status,"clips":clips}))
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
                Some(mut report) => {
                    report["clip_index"] = json!(i);
                    report
                }
                None => json!({"clip_index":i,"clip":name,"status":"not_checked","intent":st.production_intent}),
            },
        }
    }

    pub(super) fn production_status(&self) -> Value {
        let scene = self.production_scene_digest();
        let clips: Vec<Value> = (0..self.stacks.len()).map(|i| {
            let r = self.production_state(i, &scene);
            json!({"clip_index":i,"clip":r["clip"],"status":r["status"],"failed":r["failed"],"checks":r["checks"],"intent":r["intent"],"can_export":r["status"] == "passed"})
        }).collect();
        json!({"clips":clips})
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
        s.props[0].tip_end = Some(-Vec3::from(axis.abs().normalize()) * axis.dot(axis.abs()).signum());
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
        let mut codes = |lamp_first: bool, tip: Vec3, kind: &str, end: Option<&str>, grip: Option<[f32; 2]>| {
            let way = if lamp_first { Vec3::Z } else { -Vec3::Z };
            let reach = if lamp_first { 0.9 } else { 1.6 };
            let put = |z: f32| hold(&s, Vec3::Y, way, Vec3::new(0., 1.2, z - reach));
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
        assert_eq!(codes(true, Vec3::Y, "thrust", None, None), none, "lamp first, lamp named");
        assert_eq!(codes(false, Vec3::Y, "thrust", None, None), ["tip"], "shaft first, lamp named");
        assert_eq!(codes(true, -Vec3::Y, "thrust", None, None), ["tip"], "lamp first, shaft named");
        assert_eq!(codes(true, Vec3::Y, "strike", None, None), none);
        assert_eq!(codes(false, Vec3::Y, "strike", None, None), ["weapon_end"]);
        assert_eq!(codes(false, Vec3::Y, "strike", Some("butt"), None), none);
        assert_eq!(codes(true, Vec3::Y, "strike", Some("butt"), None), ["weapon_end"]);
        // What the hands hold is not what strikes.
        assert_eq!(codes(true, Vec3::Y, "strike", None, Some([0.5, 0.95])), ["grip"]);
        assert_eq!(codes(true, Vec3::Y, "thrust", None, Some([0.5, 0.95])), ["grip"]);
        assert_eq!(codes(true, Vec3::Y, "strike", None, Some([-0.7, -0.2])), none);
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
        call(&mut s, "export_fbx", json!({"path":out.join("a.fbx")})).unwrap_err();
        std::fs::write(&path, &bytes).unwrap();
        let v = call(&mut s, "run_production_checks", json!({})).unwrap();
        assert_eq!(v["status"], "passed", "{} {:#}", v["clips"][0]["failed"], v["clips"][0]["checks"].as_array().unwrap().iter().filter(|c| c["status"] == "failed").map(|c| c["problems"].to_string()).collect::<String>());
        // Swapped while the files are being written: they never appear, and the delivered one stays.
        std::fs::write(out.join("a.fbx"), b"delivered").unwrap();
        for (tool, args) in [("export_fbx", json!({"path":out.join("a.fbx")})), ("batch_export", json!({"out_dir":out.join("all"),"format":"glb"}))] {
            let swap = path.clone();
            midway(move || std::fs::write(&swap, b"other").unwrap());
            let e = call(&mut s, tool, args).unwrap_err();
            calm();
            assert!(e.contains("쓰는 동안"), "{tool}: {e}");
            std::fs::write(&path, &bytes).unwrap();
        }
        let left: Vec<_> = std::fs::read_dir(&out).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(left, ["a.fbx"]);
        assert_eq!(std::fs::read(out.join("a.fbx")).unwrap(), b"delivered");
        // A prop file that is gone is an error, not an empty prop.
        std::fs::remove_file(&path).unwrap();
        let status = call(&mut s, "get_production_status", json!({})).unwrap();
        assert_eq!(status["clips"][0]["status"], "unverified");
        assert!(status["clips"][0]["checks"][0]["problems"][0]["message"].as_str().unwrap().contains("pole.glb"), "{status}");
        assert_ne!(call(&mut s, "run_production_checks", json!({})).unwrap()["status"], "passed");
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
