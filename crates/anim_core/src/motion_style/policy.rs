//! Policy 13. Keep source times in seconds. Only derived spans are sorted and coalesced.
use super::*;
use std::sync::OnceLock;
pub fn taxonomy() -> &'static Value {
    static DATA: OnceLock<Value> = OnceLock::new();
    DATA.get_or_init(|| {
        serde_json::from_str(include_str!("taxonomy.json")).expect("validated taxonomy")
    })
}
fn has(a: &Value, x: &Value) -> bool {
    a.as_array().is_some_and(|v| v.contains(x))
}
pub fn choices(axis: &str) -> Vec<&'static str> {
    taxonomy()["axes"][axis]["values"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v["id"].as_str())
        .collect()
}
fn check(k: &str, x: &Value) -> Result<(), String> {
    if !x.is_string()
        || !taxonomy()["axes"][k]["values"]
            .as_array()
            .is_some_and(|a| a.iter().any(|v| v["id"] == *x))
    {
        return Err(format!("없는 선택 / Invalid {k}: {x}"));
    }
    Ok(())
}
pub fn normalize(input: &Value) -> Result<Value, String> {
    normalize_with_warnings(input).map(|(value, _)| value)
}
pub(super) fn normalize_with_warnings(input: &Value) -> Result<(Value, Vec<String>), String> {
    let mut warnings = Vec::new();
    let mut obj = input.clone();
    if !obj.is_object() {
        return Err("style 객체 필요".into());
    }
    if obj["segments"].as_array().is_some_and(|v| v.len() > 152) {
        return Err(limit_message("segments",152,obj["segments"].as_array().unwrap().len() as u64));
    }
    for key in ["emotion", "weapon", "direction"] {
        if let Some(s) = input[key].as_str() {
            let alias = &taxonomy()["aliases"][format!("{key}:{s}")];
            if let Some(tokens) = alias.as_str() {
                if key != "direction" {
                    obj.as_object_mut().unwrap().remove(key);
                }
                for token in tokens.split_whitespace() {
                    let (k, v) = token.split_once(':').unwrap();
                    if k == "weapon_class" {
                        if !obj[k].is_null() && !obj[k].is_object() {
                            return Err(format!("{k} 항목의 값이 잘못되었습니다."));
                        }
                    }
                    let target = if k == "weapon_class" { &mut obj[k]["right"] } else { &mut obj[k] };
                    if target.is_null() || matches!(target.as_str(), Some("" | "neutral" | "normal" | "calm" | "auto" | "any")) {
                        *target = json!(v);
                    } else if *target != v {
                        let old = match key { "emotion" => "감정", "weapon" => "무기", _ => "방향" };
                        let name = taxonomy()["axes"][k]["ko"].as_str().unwrap_or(k);
                        let chosen = target.as_str().unwrap_or_default();
                        warnings.push(format!("옛 {old}({s})보다 직접 지정한 {name}({chosen})을 우선 적용했습니다."));
                    }
                }
            }
        }
    }
    Ok((obj, warnings))
}
/// These advisory signals have no per-frame rule samples yet.
pub const UNMEASURED_LOCAL: &[&str] = &["x_factor_signed", "x_factor_rom", "chain_lag_ms", "com_bias", "bilateral_asymmetry", "arm_rom_asymmetry", "path_straightness", "hand_ldlj", "quadruped_phase", "flight_fraction", "two_hand_spacing", "hand_surface_rate", "hitstop_hold", "tip_speed", "tip_accel_brake", "windup_active_tail", "spine_rom", "pelvis_rom", "arm_rom", "leg_rom", "gaze_target_error", "secondary_lag"];
pub const TIMELINE: &[&str] = &[
    "segments",
    "contacts",
    "windows",
    "boundary_margin_s",
    "cancel_s",
    "source_fps",
    "cycle_s",
];
pub fn prepare_form(input: &Value) -> Result<Value, String> {
    let mut f = input.clone();
    if !f["style"].is_object() {
        return Err("style 객체 필요".into());
    }
    for k in TIMELINE {
        if let Some(x) = f.as_object_mut().unwrap().remove(*k) {
            if f["style"].get(*k).is_some() || x.is_null() {
                return Err(format!("중복 또는 빈 {k}"));
            }
            f["style"][*k] = x;
        }
    }
    f["style"] = normalize(&f["style"])?;
    if f["loop"].is_boolean()
        && f["style"]["loop_required"].is_null()
        && f["style"]["segments"].is_array()
    {
        f["style"]["loop_required"] = f["loop"].clone();
    }
    if let Some(hits) = f.get_mut("hits").and_then(Value::as_array_mut) {
        for h in hits {
            if !h.is_object() {
                return Err("hit 객체 필요".into());
            }
            *h = normalize(h)?;
            for k in ["arc", "initiation", "side", "power"] {
                if let Some(x) = h.get(k) {
                    check(k, x)?
                }
            }
            if let Some(speed) = h["power"].as_str().and_then(min_speed) {
                if h.get("min_speed_mps").is_none() {
                    h["min_speed_mps"] = json!(speed)
                }
                if h["min_speed_mps"].as_f64().is_none_or(|x| x < speed as f64) {
                    return Err("power / min_speed_mps".into());
                }
            }
        }
    }
    let action = f["style"]["action"].as_str().unwrap_or("");
    if let Some(segments) = f["style"]["segments"].as_array() {
        for x in segments {
            let a = x["action"].as_str().unwrap_or_default();
            let group = match a {
                "slash" | "strike" | "thrust" | "kick" | "bite" => "hits",
                "shoot" | "throw" => "shots",
                "grab" if !f["style"]["contacts"].is_array() => {
                    return Err("grab contacts 필요".into())
                }
                _ => continue,
            };
            if !f[group].as_array().is_some_and(|events| {
                events.iter().any(|h| {
                    let k = if group == "hits" {
                        h["type"]
                            .as_str()
                            .or(f["attack_type"].as_str())
                            .unwrap_or(action)
                    } else {
                        "ranged"
                    };
                    matches_action(a, k)
                        && (x["phase"] != "active"
                            || h["time_s"].as_f64().is_some_and(|t| {
                                owns(x, t, f["style"]["duration_s"].as_f64().unwrap_or_default())
                            }))
                })
            }) {
                return Err(format!("{group}: {a} 구간 사건 누락"));
            }
        }
    }
    let kind = if let Some(k) = f["hits"][0]["type"].as_str() {
        k
    } else if f["effect"].is_string() {
        "special"
    } else if f["shots"][0].is_object() {
        "ranged"
    } else {
        match action {
            "slash" | "thrust" | "strike" => action,
            "kick" | "bite" => "strike",
            "shoot" | "throw" => "ranged",
            "aim" | "reload" | "equip" => "setup",
            "cast" => "special",
            _ => "none",
        }
    };
    if f.get("attack_type").is_none() {
        f["attack_type"] = json!(kind)
    }
    if matches!(
        f["style"]["action"].as_str(),
        Some("slash" | "thrust" | "strike" | "kick" | "bite")
    ) && f["style"].get("target").is_none()
        && f["hits"][0]["target"].is_object()
    {
        f["style"]["target"] = f["hits"][0]["target"].clone();
    }
    Ok(f)
}
pub fn margin(request: f64, left: f64, right: f64, distance: f64) -> f64 {
    request
        .min(1. / 30.)
        .min(left / 4.)
        .min(right / 4.)
        .min(distance)
        .max(0.)
}
pub(crate) fn limit_message(k: &str, max: u64, count: u64) -> String {
    let name = match k.rsplit('.').next().unwrap_or(k) {
        "windows" => "사건창(windows)", "segments" => "구간(segments)",
        "contacts" => "접촉(contacts)", _ => k,
    };
    format!("{name}은 최대 {max}개까지 넣을 수 있습니다(현재 {count}개).")
}
fn num(v: &Value, k: &str) -> Result<f64, String> {
    v[k].as_f64()
        .filter(|x| x.is_finite() && *x >= 0.)
        .ok_or_else(|| format!("{}({k})에 0 이상의 숫자를 입력하세요.", match k {
            "start_s" => "시작 시각", "end_s" => "끝 시각", "time_s" => "사건 시각",
            "duration_s" => "클립 길이", "source_fps" => "원본 초당 프레임 수", _ => "입력값",
        }))
}
fn array<'a>(obj: &'a Value, k: &str, max: usize) -> Result<&'a [Value], String> {
    match obj.get(k) {
        None => Ok(&[]),
        Some(Value::Array(a)) if !a.is_empty() && a.len() <= max => Ok(a),
        Some(Value::Array(a)) if a.len() > max => Err(limit_message(k,max as u64,a.len() as u64)),
        _ => Err(format!("{k} 목록에 항목을 하나 이상 넣거나 이 목록을 지우세요.")),
    }
}
fn span(x: &Value, d: f64, min: f64) -> Result<(f64, f64), String> {
    let a = num(x, "start_s")?;
    let b = num(x, "end_s")?;
    if b > d || b <= a || b - a + 1e-10 < min {
        return Err(format!("시작 {a}초와 끝 {b}초를 클립 안에 두고 최소 {min}초 이상 간격을 두세요."));
    }
    Ok((a, b))
}
pub fn owns(x: &Value, t: f64, d: f64) -> bool {
    x["start_s"]
        .as_f64()
        .zip(x["end_s"].as_f64())
        .is_some_and(|(a, b)| a <= t && (t < b || t == d && b == d))
}
fn matches_action(a: &str, k: &str) -> bool {
    a == k
        || matches!(
            (a, k),
            ("kick" | "bite", "strike") | ("shoot" | "throw", "ranged")
        )
}
pub fn active(style: &Value, k: &str, t: f64) -> bool {
    let d = style["duration_s"].as_f64().unwrap_or_default();
    let seg = style["segments"].as_array();
    let windows = style["windows"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|x| x["kind"] == "active")
        .collect::<Vec<_>>();
    let valid = |x: &Value| x["action"].as_str().is_some_and(|a| matches_action(a, k));
    let window = windows
        .iter()
        .any(|x| owns(x, t, d) && (x.get("action").is_none() || valid(x)));
    (windows.is_empty() || window)
        && seg.is_none_or(|s| {
            s.iter().any(|x| {
                owns(x, t, d)
                    && valid(x)
                    && (x["phase"] == "active" || window && x.get("phase").is_none())
            })
        })
}
fn combinations(x: &Value, rig: &str, action: &str) -> Result<(), String> {
    let moving = has(&taxonomy()["locomotion"], &json!(action));
    let gait = x["gait"].as_str().unwrap_or_default();
    if (!gait.is_empty() && (!moving || !has(&taxonomy()["gait_rigs"][gait], &json!(rig))))
        || (moving && x.get("footwork").is_some())
        || (action == "walk" && matches!(gait, "pronk" | "bound" | "two_foot_hop"))
        || (matches!(action, "walk" | "run" | "sprint" | "side_step")
            && matches!(x["stance"].as_str(), Some("prone" | "supine" | "seated")))
        || (x["phase"] == "flight" && matches!(x["footwork"].as_str(), Some("planted" | "pivot")))
        || ((matches!(gait, "antalgic" | "drag" | "hop") || x["arm_posture"] == "hand_to_head")
            && !matches!(x["side"].as_str(), Some("left" | "right")))
    {
        return Err(format!(
            "동작·걸음·방향 충돌 / incompatible {rig} {action} {gait}"
        ));
    }
    if let Some(v) = x.get("shape") {
        let mut set = std::collections::BTreeSet::new();
        for val in v.as_array().map_or(std::slice::from_ref(v), Vec::as_slice) {
            check("shape", val)?;
            if !set.insert(val.as_str().unwrap()) {
                return Err("몸 모양(shape)을 중복 선택했습니다.".into());
            }
        }
        if set.is_empty()
            || [
                ("rise", "sink"),
                ("advance", "retreat"),
                ("spread", "enclose"),
            ]
            .iter()
            .any(|(a, b)| set.contains(a) && set.contains(b))
        {
            return Err("shape 충돌".into());
        }
    }
    if x.get("emotion_intensity").is_some() && num(x, "emotion_intensity")? > 1. {
        return Err("감정 세기(emotion_intensity)는 0에서 1 사이로 정하세요.".into());
    }
    Ok(())
}
pub const EXTRA: &[&str] = &[
    "weapon_class",
    "gait",
    "stance",
    "footwork",
    "foot_contact",
    "grip_mode",
    "side",
    "emotion_intensity",
    "weight",
    "tempo",
    "flow",
    "space",
    "shape",
    "facing",
    "surface",
    "secondary",
    "phase",
    "arc",
    "initiation",
];
fn local(
    x: &Value,
    mask: &str,
    length: f64,
    action: &str,
    cycle: f64,
    rig: &str,
) -> Result<(), String> {
    for (k, val) in x.as_object().ok_or("구간을 항목이 있는 객체로 넣으세요.")? {
        match k.as_str() {
            "id" | "label" => {
                if !val.is_string() || val.as_str() == Some("") {
                    return Err(format!("{k} 항목의 값과 지정한 부위를 확인하세요."));
                }
                continue;
            }
            "start_s" | "end_s" | "body_mask" => continue,
            "local_required" => {
                let mut declared = std::collections::BTreeSet::new();
                for id in array(x, k, 60)? {
                    let id = id.as_str().ok_or("구간 필수 검사 이름을 문자열로 넣으세요.")?;
                    let rule = &taxonomy()["rules"][id];
                    if !declared.insert(id)
                        || (id == "width"
                            && action == "side_step"
                            && matches!(rig, "human" | "biped_digitigrade"))
                        || rule.is_null()
                        || rule["global_only"] == true
                        || mask != "full" && rule["body_mask"] != mask
                        || length + 1e-10 < minimum(id)
                    {
                        return Err(format!("local_required {id} 관측창 또는 소유자 오류"));
                    }
                }
                continue;
            }
            "ground_speed_mps" | "travel_angle" => {
                if !matches!(mask, "full" | "lower_body")
                    || val.as_f64().is_none_or(|v| {
                        if k == "travel_angle" {
                            v.abs() > 180.
                        } else {
                            !(0.0..=100.).contains(&v)
                        }
                    })
                {
                    return Err(format!("{k} 항목의 값과 지정한 부위를 확인하세요."));
                }
                continue;
            }
            "emotion_intensity" if mask == "full" => continue,
            _ => {}
        }
        let axis = &taxonomy()["axes"][k];
        if axis["scope"] != "S" || !has(&axis["masks"], &json!(mask)) {
            return Err(format!("잘못된 부위 또는 고정축 {mask}.{k}"));
        }
        if k != "shape" {
            check(k, val)?
        }
        let min = match k.as_str() {
            "facing" | "space" => 0.3,
            "emotion" | "state" | "secondary" => 0.5,
            "gait" => cycle,
            "weight" | "tempo" | "flow" if has(&taxonomy()["locomotion"], &json!(action)) => 0.5,
            _ => 0.,
        };
        if length + 1e-10 < min {
            return Err(format!("{k} 항목은 측정하려면 관측창이 최소 {min}초 필요합니다."));
        }
    }
    if mask != "full"
        && x.get("action").is_some()
        && !has(&taxonomy()["action_masks"][mask], &x["action"])
    {
        return Err(format!("{mask} 부위에는 이 동작(action)을 지정할 수 없습니다."));
    }
    combinations(x, rig, action)
}
pub fn minimum(id: &str) -> f64 {
    match id {
        "gaze_target_error" | "path_straightness" | "swing_knee" | "lift" => 0.3,
        "contact_ratio" | "tip_accel_brake" => 0.25,
        "hitstop_hold" | "hand_surface_rate" | "step_length" => 0.,
        "gaze_changes" => 1.,
        _ if taxonomy()["rules"][id]["time"] == "W" => 0.5,
        _ => 0.,
    }
}
/// Classify a segment for both the timeline and the policy's window counts.
pub fn is_event_window(x: &Value) -> bool {
    x.is_object() &&
    (x.get("grip_mode").is_some() || x["phase"] == "active" || x["action"] == "parry")
        && x.as_object().unwrap().keys().all(|k| {
            matches!(
                k.as_str(),
                "start_s"
                    | "end_s"
                    | "body_mask"
                    | "id"
                    | "label"
                    | "action"
                    | "phase"
                    | "side"
                    | "grip_mode"
                    | "local_required"
            )
        })
}

pub fn validate(style: &Value, form: &Value, fps: f64) -> Result<Value, String> {
    let cat = taxonomy();
    let rig = style["rig"].as_str().unwrap_or("human");
    let action = style["action"].as_str().ok_or("기본 동작(action)을 고르세요.")?;
    let fps = if style.get("source_fps").is_some() {
        num(style, "source_fps")?
    } else {
        fps
    };
    if !(1.0..=1000.).contains(&fps) {
        return Err("원본 초당 프레임 수(source_fps)를 1에서 1000 사이로 지정하세요.".into());
    }
    let l1 = (fps / 10.).ceil().max(3.) / fps;
    let l2 = (fps / 30.).ceil().max(2.) / fps;
    let cycle = if style.get("cycle_s").is_some() {
        num(style, "cycle_s")?.max(0.5)
    } else {
        0.5
    };
    let seg = array(style, "segments", 152)?;
    let contacts = array(style, "contacts", 128)?;
    let windows = array(style, "windows", 128)?;
    let timed = !seg.is_empty() || !windows.is_empty() || !contacts.is_empty();
    let d = if timed || style.get("cancel_s").is_some() {
        num(style, "duration_s")?
    } else {
        style["duration_s"].as_f64().unwrap_or(7200.)
    };
    let requested = if style.get("boundary_margin_s").is_some() {
        num(style, "boundary_margin_s")?
    } else {
        0.
    };
    let mut protected = Vec::new();
    for k in ["event_s", "cancel_s"] {
        if style.get(k).is_some_and(|v| !v.is_null()) {
            let t = num(style, k)?;
            if t > d {
                return Err(format!("{k} 항목의 값이 잘못되었습니다."));
            }
            protected.push((t, t))
        }
    }
    let mut base = json!({});
    if let Some(posture) = style.get("arm_posture").filter(|v| v.is_string()) {
        base["arm_posture"] = posture.clone()
    }
    if style.get("emotion_intensity").is_some() && style["emotion"].is_null() {
        return Err("감정 세기(emotion_intensity)를 쓰려면 감정을 먼저 고르세요.".into());
    }
    if style["grip_mode"].is_string() && style["grip_mode"] != "none" && style["weapon"] == "none" {
        return Err("맨손(weapon)에는 무기를 쥐는 방법(grip_mode)을 지정할 수 없습니다.".into());
    }
    for k in EXTRA {
        if let Some(x) = style.get(*k) {
            match *k {
                "weapon_class" => {
                    let map = x
                        .as_object()
                        .filter(|m| !m.is_empty())
                        .ok_or("무기 종류(weapon_class)를 손별로 지정하세요.")?;
                    for (hand, val) in map {
                        if !matches!(hand.as_str(), "left" | "right")
                            || style["weapon"] == "none" && val != "unarmed"
                        {
                            return Err(format!("무기 종류(weapon_class)의 손({hand})이 무기 설정과 맞지 않습니다."));
                        }
                        check(k, val)?
                    }
                }
                "arc" | "initiation" => check(k, x)?,
                _ => base[*k] = x.clone(),
            }
        }
    }
    local(&base, "full", d, action, cycle, rig)?;
    let mut ids = std::collections::BTreeSet::new();
    let mut functional = 0;
    let mut micro = contacts.len() + windows.len();
    let mut grips = Vec::new();
    let mut spans = Vec::new();
    for x in seg {
        let mask = x["body_mask"].as_str().ok_or("구간의 몸 부위(body_mask)를 고르세요.")?;
        check("body_mask", &x["body_mask"])?;
        if let Some(id) = x.get("id") {
            if !ids.insert(id.as_str().ok_or("id")?) {
                return Err("같은 구간 이름(id)을 두 번 쓸 수 없습니다.".into());
            }
        }
        let tiny = is_event_window(x);
        if tiny {
            micro += 1
        } else {
            functional += 1
        }
        let (a, b) = span(x, d, if tiny { l2 } else { l1 })?;
        if x.get("emotion_intensity").is_some()
            && x.get("emotion").is_none()
            && style["emotion"].is_null()
        {
            return Err("감정 세기(emotion_intensity)를 쓰려면 감정을 먼저 고르세요.".into());
        }
        let act = x["action"].as_str().unwrap_or(action);
        local(x, mask, b - a, act, cycle, rig)?;
        if x.get("grip_mode").is_some() {
            grips.push((a, b, &x["grip_mode"]))
        }
        if tiny
            || x["phase"] == "active"
            || x.get("local_required").is_some()
            || x.get("grip_mode").is_some()
        {
            protected.push((a, b))
        }
        for &(l, r, other) in &spans {
            let other: &Value = other;
            if a >= r || b <= l {
                continue;
            }
            if other["body_mask"] == mask
                || ((mask == "full" || other["body_mask"] == "full")
                    && x.as_object().unwrap().keys().any(|k| {
                        !matches!(
                            k.as_str(),
                            "id" | "label" | "body_mask" | "start_s" | "end_s" | "local_required"
                        ) && other.get(k).is_some()
                    }))
            {
                return Err(format!("{a}초에서 {mask} 구간이 다른 구간과 겹칩니다. 같은 부위나 같은 항목을 동시에 지정하지 마세요."));
            }
        }
        spans.push((a, b, x));
    }
    spans.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut cursor = 0.;
    for &(a, b, x) in &spans {
        if x.get("action").is_some()
            && matches!(x["body_mask"].as_str(), Some("full" | "lower_body"))
        {
            if cursor != a {
                return Err(format!("전신 또는 하체 동작(action)에 공백이 있습니다. {cursor}"));
            }
            cursor = b;
        }
    }
    if !seg.is_empty() && cursor != d {
        return Err("전신 또는 하체 동작(action)에 공백이 있습니다.".into());
    }
    let mut seen = Vec::new();
    for x in contacts.iter().chain(windows) {
        let (a, b) = span(x, d, l2)?;
        let contact = x.get("part").is_some();
        let key = if contact { "part" } else { "kind" };
        let allowed = if contact {
            &["part", "on", "start_s", "end_s"][..]
        } else {
            &["kind", "start_s", "end_s", "grip_mode", "action"][..]
        };
        if x.as_object()
            .ok_or("사건창 또는 접촉을 항목이 있는 객체로 넣으세요.")?
            .keys()
            .any(|k| !allowed.contains(&k.as_str()))
        {
            return Err("사건창이나 접촉에 허용되지 않은 항목을 지우세요.".into());
        }
        if contact {
            if !has(&cat["parts"], &x["part"]) || !has(&cat["on"], &x["on"]) {
                return Err("닿는 부위(part)와 닿는 곳(on)을 목록에서 선택하세요.".into());
            }
        } else {
            if !matches!(
                x["kind"].as_str(),
                Some("active" | "hitstop" | "parry" | "grip_mode")
            ) {
                return Err("사건창 종류(kind)는 active, hitstop, parry, grip_mode 중 하나를 고르세요.".into());
            }
            if let Some(act) = x.get("action") {
                check("action", act)?
            }
            if x.get("grip_mode").is_some() && x["kind"] != "grip_mode" {
                return Err("쥐는 방법을 바꾸려면 사건창 종류(kind)를 grip_mode로 고르세요.".into());
            }
            if x["kind"] == "grip_mode" {
                check("grip_mode", &x["grip_mode"])?;
                grips.push((a, b, &x["grip_mode"]))
            }
        }
        if seen.iter().any(|&(l, r, k)| a < r && b > l && k == &x[key]) {
            return Err("같은 사건창이 겹칩니다. 시작과 끝 시각을 확인하세요.".into());
        }
        seen.push((a, b, &x[key]));
        protected.push((a, b));
    }
    if contacts.iter().any(|x| x.get("part").is_none())
        || windows.iter().any(|x| x.get("kind").is_none())
    {
        return Err("접촉에는 닿는 부위(part)를, 사건창에는 종류(kind)를 지정하세요.".into());
    }
    grips.sort_by(|a, b| a.0.total_cmp(&b.0));
    if style["grip_mode"].is_string() && !grips.is_empty() {
        return Err("클립 전체와 구간에 쥐는 방법(grip_mode)을 동시에 지정할 수 없습니다.".into());
    }
    let hands = |x: &Value| match x.as_str() {
        Some("none") => 0,
        Some("one_hand" | "one_hand_reverse") => 1,
        _ => 2,
    };
    if style["weapon"] == "none" && grips.iter().any(|g| *g.2 != "none") {
        return Err("맨손(weapon)에는 무기를 쥐는 방법(grip_mode)을 지정할 수 없습니다.".into());
    }
    if style["loop_required"] == true
        && grips.len() > 1
        && grips[0].0 == 0.
        && grips.last().unwrap().1 == d
        && *grips[0].2 != "regrip"
        && hands(grips.last().unwrap().2) < hands(grips[0].2)
    {
        return Err("반복 시작과 끝의 쥐는 방법(grip_mode)이 다릅니다. 다시 잡는 구간을 넣으세요.".into());
    }
    for w in grips.windows(2) {
        if w[0].1 > w[1].0 || w[1].2 != "regrip" && hands(w[0].2) < hands(w[1].2) {
            return Err("쥐는 방법(grip_mode)을 바꿀 때는 다시 잡는 구간(regrip)을 하나만 넣으세요.".into());
        }
    }
    for k in ["hits", "shots"] {
        for h in form.get(k).map_or(Ok(&[][..]), |_| array(form, k, 128))? {
            let t = num(h, "time_s")?;
            let kind = if k == "shots" {
                "ranged"
            } else {
                h["type"]
                    .as_str()
                    .or(form["attack_type"].as_str())
                    .ok_or("attack_type")?
            };
            if t > d || !active(style, kind, t) {
                return Err(format!("{k}의 시각(time_s)을 같은 동작의 활성 구간(active) 안에 두세요."));
            }
            let stop = if h.get("hitstop_s").is_some() {
                micro += 1;
                let n = num(h, "hitstop_s")?;
                if n + 1e-10 < l2 || n > 0.2 || t + n > d {
                    return Err("타격 뒤 정지(hitstop_s)는 사건창 최소 길이 이상, 0.2초 이하로 클립 안에 두세요.".into());
                }
                n
            } else {
                0.
            };
            protected.push((t, t + stop));
        }
    }
    if functional > 24 || micro > 128 {
        return Err(if functional>24 {limit_message("segments",24,functional as u64)} else {limit_message("windows",128,micro as u64)});
    }
    let mut warnings = Vec::new();
    if functional > 16 {
        warnings.push("segments >16")
    }
    if micro > 64 {
        warnings.push("windows >64")
    }
    let mut boundaries = Vec::new();
    for &(l, b, x) in &spans {
        if let Some(&(_, r, _)) = spans
            .iter()
            .find(|(a, _, y)| *a == b && y["body_mask"] == x["body_mask"])
        {
            let distance = protected
                .iter()
                .map(|&(a, z)| (a - b).max(b - z).max(0.))
                .fold(d, f64::min);
            boundaries.push(json!({"t":b,"body_mask":x["body_mask"],"advisory_s":margin(requested,b-l,r-b,distance),"required_s":0.}));
        }
    }
    Ok(
        json!({"segments":functional,"windows":micro,"warnings":warnings,"minimum_segment_s":l1,"minimum_window_s":l2,"boundaries":boundaries,"protected_margin_s":0.0,"end_pose_s":style["duration_s"]}),
    )
}
pub fn bind(input: &mut Value, duration: f64, fps: f32) -> Result<(), String> {
    if ["segments", "windows", "contacts", "source_fps", "cancel_s"]
        .iter()
        .any(|k| input.get(k).is_some())
    {
        if input.get("source_fps").is_some() && (num(input, "source_fps")? - f64::from(fps)).abs() > 1e-3 {
            return Err("원본 초당 프레임 수(source_fps)가 클립과 다릅니다.".into());
        }
        if input.get("duration_s").is_some() && (num(input, "duration_s")? - duration).abs() > 1e-6
        {
            return Err("클립 길이(duration_s)가 실제 길이와 다릅니다.".into());
        }
        if input.get("duration_s").is_none() {
            input["duration_s"] = json!(duration)
        }
        input["source_fps"] = json!(fps);
    }
    Ok(())
}
/// Require each old condition on every atom in the union of both time lines.
pub fn weaker(a: &Value, b: &Value) -> bool {
    for k in EXTRA
        .iter()
        .chain(TIMELINE)
        .filter(|k| !matches!(**k, "segments" | "contacts" | "windows"))
    {
        if !a[*k].is_null() && a[*k] != b[*k] {
            return true;
        }
    }
    for k in ["segments", "contacts", "windows"] {
        let list = |x: &Value| x[k].as_array().cloned().unwrap_or_default();
        let old = list(a);
        let new = list(b);
        let mut times: Vec<_> = old
            .iter()
            .chain(&new)
            .flat_map(|x| {
                [
                    x["start_s"].as_f64().unwrap_or(0.),
                    x["end_s"].as_f64().unwrap_or(0.),
                ]
            })
            .collect();
        times.sort_by(f64::total_cmp);
        times.dedup();
        for t in times {
            let at = |x: &&Value| owns(x, t, a["duration_s"].as_f64().unwrap_or_default());
            for x in old.iter().filter(at) {
                if !new.iter().filter(at).any(|y| {
                    x.as_object().is_some_and(|map| {
                        map.iter().all(|(id, v)| match id.as_str() {
                            "start_s" | "end_s" | "label" | "id" => true,
                            "local_required" => v
                                .as_array()
                                .is_some_and(|vs| vs.iter().all(|i| has(&y[id], i))),
                            _ => y[id] == *v,
                        })
                    })
                }) {
                    return true;
                }
            }
        }
    }
    false
}
fn move_band(r: &mut Rule, d: f32) {
    for band in [&mut r.ideal, &mut r.allowed, &mut r.warning, &mut r.limit] {
        for x in band {
            *x += d
        }
    }
}
fn mid(r: &Rule) -> f32 {
    (r.ideal[0] + r.ideal[1]) / 2.
}
pub(super) fn compose(input: &Value, kind: &str) -> Result<Brief, String> {
    let mut original = resolve_bands(input, Some(kind), false)?;
    let mut obj = input.clone();
    let clear = |x: &mut Value, k: &str| {
        x.as_object_mut().unwrap().remove(k);
    };
    for k in ["overrides", "personality", "build", "emotion", "state"] {
        // Giant selects a different anatomical width family, not a posture delta.
        if k != "build" || input[k] != "giant" {
            clear(&mut obj, k)
        }
    }
    let mut result = resolve_bands(&obj, Some(kind), false)?;
    let base = result.rules.clone();

    let mut shifts = BTreeMap::<String, f32>::new();
    for k in ["personality", "build", "emotion", "state"] {
        if input[k].is_null() || k == "build" && input[k] == "giant" {
            continue;
        }
        obj[k] = input[k].clone();
        let variant = resolve_bands(&obj, Some(kind), false)?;
        clear(&mut obj, k);
        for (id, r) in &mut result.rules {
            let Some(v) = variant.rules.get(id) else {
                continue;
            };
            let offset = mid(v) - mid(&base[id]);
            if matches!(k, "emotion" | "state") {
                let d = if k == "emotion" {
                    offset * input["emotion_intensity"].as_f64().unwrap_or(1.) as f32
                } else {
                    offset
                };
                let best = shifts.entry(id.clone()).or_default();
                if d.abs() > best.abs() {
                    *best = d
                }
            } else {
                let half = (base[id].ideal[1] - base[id].ideal[0]) / 2.;
                move_band(r, offset.clamp(-half, half));
            }
        }
    }
    for (id, r) in &mut result.rules {
        if let Some(&d) = shifts.get(id) {
            move_band(r, d)
        }
        if id == "support_knee" || id == "pelvis_height" {
            let target = match (input["stance"].as_str(), id.as_str()) {
                (Some("upright"), "support_knee") => Some([0., 25.]),
                (Some("athletic"), "support_knee") => Some([20., 45.]),
                (Some("athletic"), "pelvis_height") => Some([92., 98.]),
                _ => None,
            };
            if let Some([lo, hi]) = target {
                let old = r.ideal;
                for bounds in [&mut r.ideal, &mut r.allowed, &mut r.warning, &mut r.limit] {
                    bounds[0] += lo - old[0];
                    bounds[1] += hi - old[1];
                }
            }
        }
        if let Some(o) = original.request.overrides.get(id) {
            let standard = r.weight;
            r.required = o.required.unwrap_or(r.required);
            r.ideal = o.ideal.unwrap_or(r.ideal);
            r.allowed = o.allowed.unwrap_or(r.allowed);
            r.warning = o.warning.unwrap_or(r.warning);
            r.limit = o.limit.unwrap_or(r.limit);
            r.weight = standard;
            if !r.valid() {
                return Err(format!("override {id}"));
            }
            if o.weight.is_some_and(|w| w <= 0. || !w.is_finite()) {
                return Err("weight".into());
            }
        }
    }

    original.rules = result.rules;
    Ok(original)
}
pub fn profile(b: &Brief) -> Value {
    let targets = &taxonomy()["profile_targets"][&b.request.preset];
    let mut out = json!({});
    for (i, key) in taxonomy()["profile_fields"]
        .as_array()
        .unwrap()
        .iter()
        .enumerate()
    {
        let id = key.as_str().unwrap();
        out[id] = targets
            .get(i)
            .cloned()
            .unwrap_or_else(|| json!(b.rules.get(id).map(mid)));
    }
    // Numeric arm targets are in percent of stature, relative to the pelvis.
    let posture = serde_json::to_value(b.request.arm_posture).unwrap_or_default();
    let arm = match posture.as_str().unwrap_or_default() {
        "relaxed" => Some((0., 4.)),
        "akimbo" => Some((7., 1.)),
        "folded" => Some((16., 9.)),
        "behind_back" => Some((3., -8.)),
        "guard_high" => Some((23.5, 20.)),
        "reach_forward" => Some((21., 33.)),
        "aim_level" => Some((27., 24.)),
        _ => None,
    };
    if let Some((hh, hf)) = arm {
        out["arm_hh"] = json!(hh);
        out["arm_hf"] = json!(hf)
    }
    if b.request.preset == "swagger" {
        out["toe_out"] = json!(23.)
    }
    json!({"advisory":true,"targets":out,"arm_posture":posture,"weapon_class":b.request.detail.get("weapon_class"),"gait":b.request.detail.get("gait")})
}
pub fn schema(properties: &mut Value) {
    let cat = taxonomy();
    let mut segment = json!({"id":{"type":"string","minLength":1},"label":{"type":"string","minLength":1},"local_required":{"type":"array","minItems":1,"maxItems":60,"uniqueItems":true,"items":{"enum":cat["rules"].as_object().unwrap().iter().filter(|(_,r)|r["global_only"]!=true).map(|(id,_)|id).collect::<Vec<_>>()}}});
    let number = json!({"type":"number","minimum":0});
    let choice = |k: &str| json!({"type":"string","enum":choices(k),"description":cat["axes"][k]["description"]});
    for (k, axis) in cat["axes"].as_object().unwrap() {
        let field = match k.as_str() {
            "weapon_class" => {
                json!({"type":"object","minProperties":1,"additionalProperties":false,"properties":{"left":choice(k),"right":choice(k)}})
            }
            "shape" => {
                json!({"oneOf":[choice(k),{"type":"array","minItems":1,"maxItems":3,"uniqueItems":true,"items":choice(k)}]})
            }
            _ => choice(k),
        };
        if axis["scope"] == "S" {
            segment[k] = field.clone()
        }
        if EXTRA.contains(&k.as_str()) {
            properties[k] = field
        }
    }
    for key in ["travel_angle", "ground_speed_mps"] {
        segment[key] = properties[key].clone()
    }
    properties["emotion_intensity"] = json!({"type":"number","minimum":0,"maximum":1});
    segment["emotion_intensity"] = properties["emotion_intensity"].clone();
    let mut contact = json!({"part":{"enum":cat["parts"]},"on":{"enum":cat["on"]}});
    let mut window = json!({"kind":{"enum":["active","parry","hitstop","grip_mode"]},"action":choice("action"),"grip_mode":choice("grip_mode")});
    for key in ["start_s", "end_s"] {
        for obj in [&mut segment, &mut window, &mut contact] {
            obj[key] = number.clone()
        }
    }
    for (k, props, required, max) in [
        (
            "segments",
            segment,
            json!(["start_s", "end_s", "body_mask"]),
            152,
        ),
        ("windows", window, json!(["start_s", "end_s", "kind"]), 128),
        (
            "contacts",
            contact,
            json!(["start_s", "end_s", "part", "on"]),
            128,
        ),
    ] {
        properties[k] = json!({"type":"array","minItems":1,"maxItems":max,"items":{"type":"object","additionalProperties":false,"properties":props,"required":required}})
    }
    properties["source_fps"] = json!({"type":"number","minimum":1,"maximum":1000});
    for k in ["cycle_s", "cancel_s", "boundary_margin_s"] {
        properties[k] = number.clone()
    }
}
pub fn extend_form_schema(schema: &mut Value) {
    schema["required"] = json!(["purpose", "loop", "style"]);
    let p = &mut schema["properties"];
    p["style"]["required"] = json!(["preset", "action", "rig", "weapon"]);
    for k in TIMELINE {
        p[*k] = p["style"]["properties"][*k].clone();
        p["style"]["properties"][*k] = json!({"$ref":format!("#/properties/{k}")});
    }
    // Keep one copy of the timeline schema within the 24 KiB discovery budget.
    for axis in p["segments"]["items"]["properties"]
        .as_object_mut()
        .unwrap()
        .values_mut()
    {
        axis.as_object_mut().unwrap().remove("description");
    }
    for axis in p["style"]["properties"]
        .as_object_mut()
        .unwrap()
        .values_mut()
    {
        axis.as_object_mut().unwrap().remove("description");
    }
    for k in ["hits", "shots"] {
        p[k]["minItems"] = json!(1);
        p[k]["maxItems"] = json!(128);
        p[k]["items"]["additionalProperties"] = json!(false);
        p[k]["items"]["required"] = json!(["time_s"])
    }
    for k in ["side", "power", "arc", "initiation"] {
        p["hits"]["items"]["properties"][k] = json!({"type":"string","enum":choices(k)})
    }
    p["hits"]["items"]["properties"]["hitstop_s"] =
        json!({"type":"number","exclusiveMinimum":0,"maximum":0.2});
    p["effect"]["enum"] = json!(choices("effect"));
}
