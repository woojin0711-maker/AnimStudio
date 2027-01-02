//! Authoring targets, in degrees, seconds and percentage points. These are art
//! direction, not physiological limits. A resolved copy travels with each clip.
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;

pub mod policy;
#[cfg(test)]
mod tests_v13 { use super::policy::*; use super::*; include!("motion_style/tests.rs"); }
pub type Choice = (&'static str, &'static str, &'static str);
pub const ARM_POSTURES: &[Choice] = &[
    ("preserve", "기존 자세 유지", "Preserve"),
    ("relaxed", "자유로운 손 내리기", "Relax free arms"),
    ("threat", "전투·위협 자세", "Threat"),
    ("akimbo", "허리 짚기", "Akimbo"),
    ("folded", "팔짱", "Folded"),
    ("behind_back", "뒷짐", "Behind Back"),
    ("clasped", "앞에 모음", "Clasped"),
    ("guard_high", "얼굴 앞 방어", "Guard High"),
    ("reach_forward", "앞으로 뻗음", "Reach Forward"),
    ("raised", "머리 위", "Raised"),
    ("spread_side", "옆으로 펼침", "Spread Side"),
    ("hand_to_head", "머리에 손", "Hand To Head"),
    ("low_ready", "무기 낮게 들기", "Low Ready"),
    ("aim_level", "눈높이 겨눔", "Aim Level"),
    ("shoulder_rest", "어깨에 걸침", "Shoulder Rest"),
    ("chest_brace", "가슴에 붙임", "Chest Brace"),
];
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all="snake_case")]
pub enum ArmPosture {
    #[default]
    Preserve,
    Relaxed,
    Threat,
    Akimbo,
    Folded,
    BehindBack,
    Clasped,
    GuardHigh,
    ReachForward,
    Raised,
    SpreadSide,
    HandToHead,
    LowReady,
    AimLevel,
    ShoulderRest,
    ChestBrace,

}

pub const ACTIONS: &[Choice] = &[
    ("walk", "걷기", "Walk"),
    ("side_step", "옆걸음", "Side step"),
    ("run", "달리기", "Run"),
    ("idle", "대기", "Idle"),
    ("slash", "검격", "Slash"),
    ("thrust", "찌르기", "Thrust"),
    ("strike", "몸·둔기 타격", "Body or blunt strike"),
    ("jump", "도약과 착지", "Jump and land"),
    ("dodge", "회피", "Dodge"),
    ("guard", "방어", "Guard"),
    ("hit", "피격", "Hit reaction"),
    ("death", "사망", "Fall"),
    ("gesture", "몸짓", "Gesture"),
    ("turn_in_place", "제자리 회전", "Turn In Place"),
    ("sprint", "전력 질주", "Sprint"),
    ("crawl", "기기", "Crawl"),
    ("move_start", "출발", "Move Start"),
    ("move_stop", "정지", "Move Stop"),
    ("pivot_turn", "급선회", "Pivot Turn"),
    ("fall", "낙하", "Fall"),
    ("land", "착지", "Land"),
    ("tumble", "구르기·재주", "Tumble"),
    ("parry", "쳐내기", "Parry"),
    ("kick", "차기", "Kick"),
    ("bite", "물기", "Bite"),
    ("throw", "던지기", "Throw"),
    ("shoot", "쏘기", "Shoot"),
    ("cast", "시전", "Cast"),
    ("grab", "잡기", "Grab"),
    ("stagger", "비틀거림", "Stagger"),
    ("knockdown", "쓰러짐", "Knockdown"),
    ("get_up", "일어나기", "Get Up"),
    ("vault", "짚고 넘기", "Vault"),
    ("mantle", "올라서기", "Mantle"),
    ("climb", "오르기", "Climb"),
    ("hang", "매달리기", "Hang"),
    ("slide", "미끄러지기", "Slide"),
    ("wall_run", "벽 달리기", "Wall Run"),
    ("swim", "헤엄", "Swim"),
    ("takeoff", "이륙", "Takeoff"),
    ("fly", "날갯짓 비행", "Fly"),
    ("glide", "활공", "Glide"),
    ("hover", "제자리 비행", "Hover"),
    ("dive", "급강하", "Dive"),
    ("pick_up", "집기·받기", "Pick Up"),
    ("put_down", "내려놓기·건네기", "Put Down"),
    ("carry", "들고 있기", "Carry"),
    ("push_pull", "밀기·당기기", "Push Pull"),
    ("interact", "만지기·조작", "Interact"),
    ("aim", "겨누기", "Aim"),
    ("reload", "재장전", "Reload"),
    ("equip", "뽑기·넣기", "Equip"),
    ("use_item", "소모품 쓰기", "Use Item"),
    ("stance_change", "자세 바꾸기", "Stance Change"),
    ("mount", "타고 내리기", "Mount"),
    ("ride", "타고 있기", "Ride"),
    ("talk", "말하기", "Talk"),
    ("perform", "리듬 수행", "Perform"),
];
pub const RIGS: &[Choice] = &[
    ("human", "사람형", "Humanoid"),
    ("quadruped", "네발", "Quadruped"),
    ("winged", "날개형 두발", "Winged biped"),
    ("multiped", "다족형", "Multi-legged"),
    ("flying", "비행체", "Flying machine"),
    ("nonhuman", "다리 없는 비사람형", "Legless creature"),
    ("biped_digitigrade", "역관절 이족", "Biped Digitigrade"),
    ("winged_quadruped", "날개 사족", "Winged Quadruped"),
    ("serpentine", "뱀·촉수", "Serpentine"),
    ("aquatic", "수중 유영체", "Aquatic"),
    ("amorphous", "부정형", "Amorphous"),
];
pub const BUILDS: &[Choice] = &[
    ("standard", "보통", "Average"),
    ("tall", "장신", "Tall"),
    ("stocky", "다부짐", "Stocky"),
    ("muscular", "근육질", "Muscular"),
    ("slim", "마름", "Slim"),
    ("giant", "거구", "Giant"),
    ("petite", "작은 체구", "Petite"),
    ("hunched", "굽은 등", "Hunched"),
];
pub const TRAITS: &[Choice] = &[
    ("neutral", "기본", "Default"),
    ("proud", "오만함", "Proud"),
    ("confident", "자신감", "Confident"),
    ("timid", "소심함", "Timid"),
    ("precise", "절도", "Precise"),
    ("relaxed", "여유", "Relaxed"),
    ("restless", "산만함", "Restless"),
    ("stoic", "과묵함", "Stoic"),
];
pub const EMOTIONS: &[Choice] = &[
    ("calm", "침착", "Calm"),
    ("confident", "자신감", "Confident"),
    ("proud", "오만", "Proud"),
    ("angry", "분노", "Angry"),
    ("afraid", "공포", "Afraid"),
    ("tired", "피로", "Tired"),
    ("injured", "부상", "Injured"),
    ("alert", "경계", "Alert"),
    ("sad", "슬픔", "Sad"),
    ("mad", "광기", "Manic"),
    ("indifferent", "무관심", "Indifferent"),
    ("joy", "기쁨", "Joy"),
];
pub const STATES: &[Choice] = &[
    ("normal", "평상", "Normal"),
    ("combat", "전투 준비", "Combat"),
    ("stealth", "잠행", "Stealth"),
    ("exhausted", "탈진", "Exhausted"),
    ("wounded", "부상", "Wounded"),
    ("patrol", "순찰", "Patrol"),
    ("stunned", "그로기", "Stunned"),
    ("drunk", "취함", "Drunk"),
    ("burdened", "무거운 짐", "Burdened"),
];
pub const WEAPONS: &[Choice] = &[
    ("auto", "자동 감지", "Auto"),
    ("none", "맨손", "Unarmed"),
    ("right", "오른손 무기", "Right hand"),
    ("left", "왼손 무기", "Left hand"),
    ("two_hand", "양손 무기", "Two hands"),
    ("greatsword", "오른손 대검", "Right greatsword"),
    ("dual", "양손 따로", "Dual"),
];
pub const STRENGTHS: &[Choice] = &[
    ("custom", "기존 설정", "Use slash setting"),
    ("light", "견제", "Light"),
    ("normal", "일반", "Normal"),
    ("strong", "강공격", "Strong"),
    ("full", "전력", "Full force"),
];
pub fn min_speed(key: &str) -> Option<f32> {
    Some(match key {
        "light" => 8.,
        "normal" => 12.,
        "strong" => 16.,
        "full" => 20.,
        _ => return None,
    })
}

// Each variant starts from a walk/idle family and adjusts posture, pace,
// stance and carriage. Do not multiply names by modifiers to count presets.
type Profile = (Choice, usize, [f32; 6]); // knee, lean, chin down, cadence %, width %, swing %
const PROFILES: &[Profile] = &[
    (("noble", "귀족", "Noble"), 0, [0.; 6]),
    (("knight", "기사", "Knight"), 1, [0.; 6]),
    (("assassin", "암살자", "Assassin"), 2, [0.; 6]),
    (("berserker", "광전사", "Berserker"), 3, [0.; 6]),
    (
        ("civilian", "평민", "Civilian"),
        1,
        [-2., 1., 2., -4., -15., -30.],
    ),
    (
        ("royal", "왕족", "Royal"),
        0,
        [-2., -2., -4., -12., -8., -25.],
    ),
    (
        ("courtier", "궁정 시종", "Courtier"),
        0,
        [2., 4., 7., 8., -5., -35.],
    ),
    (
        ("duelist", "결투가", "Duelist"),
        0,
        [6., 5., -3., 22., 32., 45.],
    ),
    (
        ("dancer", "무희", "Dancer"),
        0,
        [5., -1., -5., 28., -15., 85.],
    ),
    (
        ("priest", "사제", "Priest"),
        0,
        [1., 3., 6., -18., 8., -48.],
    ),
    (("mage", "마법사", "Mage"), 0, [2., 1., -2., -8., 25., -18.]),
    (
        ("marshal", "지휘관", "Marshal"),
        1,
        [-3., -3., -5., -11., 5., -20.],
    ),
    (
        ("soldier", "보병", "Infantry"),
        1,
        [1., 3., 1., 10., -7., 16.],
    ),
    (
        ("guard", "근위병", "Royal guard"),
        1,
        [-4., -2., -2., -6., -8., -12.],
    ),
    (
        ("paladin", "성기사", "Paladin"),
        1,
        [3., -1., -4., -15., 16., -30.],
    ),
    (("lancer", "창병", "Lancer"), 1, [6., 7., 2., 2., 14., -46.]),
    (
        ("ranger", "정찰병", "Ranger"),
        1,
        [8., 9., 4., 13., -4., -20.],
    ),
    (("monk", "무승", "Monk"), 1, [7., 0., 0., -8., 19., -50.]),
    (
        ("thief", "도적", "Thief"),
        2,
        [-5., -5., -3., 22., -10., 40.],
    ),
    (
        ("hunter", "사냥꾼", "Hunter"),
        2,
        [-8., -9., -6., 14., 5., 18.],
    ),
    (("spy", "첩자", "Spy"), 2, [-11., -12., -3., 8., -18., -16.]),
    (
        ("captive", "포로", "Captive"),
        2,
        [-7., -4., 13., -16., -18., -52.],
    ),
    (("elder", "노인", "Elder"), 2, [-9., 2., 8., -14., 9., -12.]),
    (
        ("villain", "폭군", "Tyrant"),
        3,
        [-7., -8., -14., -12., -9., -40.],
    ),
    (
        ("brute", "괴력 전사", "Brute"),
        3,
        [3., 4., -4., -12., 13., 25.],
    ),
    (("ogre", "오우거", "Ogre"), 3, [8., 9., 6., -24., 24., 28.]),
    (
        ("golem", "골렘", "Golem"),
        3,
        [-5., -7., 0., -34., 18., -65.],
    ),
    (
        ("zombie", "좀비", "Zombie"),
        3,
        [6., 9., 15., -30., -12., -50.],
    ),
    (
        ("skeleton", "해골 병사", "Skeleton"),
        1,
        [-5., 4., 6., -2., -10., -36.],
    ),
    (
        ("beast", "웅크린 야수", "Crouched beast"),
        2,
        [15., 21., -9., 10., 55., 80.],
    ),
    (("wolf", "늑대", "Wolf"), 2, [4., 4., 0., 45., -5., 0.]),
    (
        ("warhorse", "군마", "Warhorse"),
        1,
        [0., 0., -7., 22., 0., 0.],
    ),
    (("drill", "의장병", "Drill"), 1, [0.; 6]),
    (("swagger", "건달", "Swagger"), 1, [0.; 6]),
    (("tactical", "전술요원", "Tactical"), 1, [0.; 6]),
    (("automaton", "자동인형", "Automaton"), 1, [0.; 6]),
    (("feline", "고양이과", "Feline"), 1, [0.; 6]),
    (("avian", "새·맹금", "Avian"), 1, [0.; 6]),
    (("ape", "유인원", "Ape"), 1, [0.; 6]),
    (("child", "어린이", "Child"), 1, [0.; 6]),
    (("bear", "곰·중량 맹수", "Bear"), 1, [0.; 6]),
];
pub fn presets() -> Vec<Choice> {
    PROFILES.iter().map(|x| x.0).collect()
}
pub fn catalog() -> Value {
    let mut value=json!({"presets":presets(),"action":ACTIONS,"rig":RIGS,"build":BUILDS,"personality":TRAITS,"emotion":EMOTIONS,"state":STATES,"weapon":WEAPONS,"arm_posture":ARM_POSTURES,"power":STRENGTHS,
 "columns":["id","ko","en"],"units":"degrees, cm, seconds, percent (100 = 1), steps/min",
 "workflow":"preview_motion_style → new_clip → lock_motion_style → make_gait / compose_motion / edit → validate_motion → finalize_motion"});
    value.as_object_mut().unwrap().extend(policy::taxonomy().as_object().unwrap().clone());
    value["policy"]=json!(13);
    value

}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    pub label: String,
    pub english: String,
    pub unit: String,
    pub phase: String,
    pub group: String,
    pub ideal: [f32; 2],
    pub allowed: [f32; 2],
    pub warning: [f32; 2],
    pub limit: [f32; 2],
    pub required: bool,
    pub weight: f32,
    pub hint: String,
}
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Override {
    pub ideal: Option<[f32; 2]>,
    pub allowed: Option<[f32; 2]>,
    pub warning: Option<[f32; 2]>,
    pub limit: Option<[f32; 2]>,
    pub weight: Option<f32>,
    pub required: Option<bool>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Request {
    /// Policy 13 axes and source windows, validated against the shared catalog.
    #[serde(flatten)]
    pub detail: BTreeMap<String,Value>,
    pub preset: String,
    pub action: String,
    pub rig: Option<String>,
    pub build: Option<String>,
    pub personality: Option<String>,
    pub emotion: Option<String>,
    pub state: Option<String>,
    pub weapon: Option<String>,
    #[serde(default)]
    pub arm_posture: ArmPosture,
    pub power: Option<String>,
    #[serde(default)]
    pub required: Vec<String>,
    #[serde(default)]
    pub overrides: BTreeMap<String, Override>,
    pub loop_required: Option<bool>,
    pub duration_s: Option<f32>,
    pub travel_m: Option<f32>,
    pub travel_angle: Option<f32>,
    pub hit_window: Option<[f32; 2]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grip_window: Option<[f32; 2]>,
    pub target: Option<Value>,
    pub min_score: Option<f32>,
    pub event_s: Option<f64>,
    pub ground_speed_mps: Option<f32>,
    pub ground_angle: Option<f32>,
    pub floor_y: Option<f32>,
    pub view: Option<Value>,
    pub min_speed_mps: Option<f32>,
    pub cut_edge: Option<String>,
    pub direction: Option<String>,
    /// The bone that hits, or `prop_tip` for a blunt held weapon. For `strike`, and for the sting, horn or leg of a
    /// `body_thrust`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strike_bone: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Brief {
    pub version: u8,
    pub request: Request,
    pub rules: BTreeMap<String, Rule>,
}
pub(crate) fn review_family(rig: Option<&str>) -> &str {
    match rig.unwrap_or("human") {
        "winged_quadruped" => "quadruped",
        "biped_digitigrade" => "human",
        "aquatic" | "serpentine" | "amorphous" => "nonhuman",
        other => other,
    }
}
impl Request {
    /// Include defaults even if segments cover the entire timeline.
    pub(crate) fn actions(&self) -> impl Iterator<Item = &str> {
        std::iter::once(self.action.as_str()).chain(self.detail.get("segments")
            .and_then(Value::as_array).into_iter().flatten().filter_map(|x| x["action"].as_str()))
    }
    pub(crate) fn has_action(&self, name: &str) -> bool {
        self.actions().any(|a| a == name)
    }
    pub fn review_family(&self) -> &str {
        review_family(self.rig.as_deref())
    }
    pub fn animal(&self) -> bool {
        matches!(self.review_family(), "quadruped" | "winged" | "multiped" | "flying" | "nonhuman")
    }
    /// Stabs with a part of the body. Only creatures on many legs do: a hound or a toad rams with its head, which is a strike.
    pub fn stings(&self) -> bool {
        self.rig.as_deref() == Some("multiped")
    }
    pub fn body_thrust(&self) -> bool {
        self.stings() && self.action == "thrust"
    }
    /// Stands on no leg: nothing about steps, support or balance can be asked of it.
    pub fn footless(&self) -> bool {
        matches!(self.review_family(), "flying" | "nonhuman")
    }
    pub fn gait(&self) -> bool {
        matches!(self.action.as_str(), "walk" | "run" | "sprint" | "side_step")
    }
    pub(crate) fn noble_walk(&self) -> bool {
        !self.animal()
            && matches!(self.preset.as_str(), "noble" | "courtier" | "duelist")
            && matches!(self.action.as_str(), "walk" | "side_step")
    }
    pub(crate) fn needs_crossing(&self) -> bool {
        !self.animal() && self.has_action("side_step")
    }
    pub fn grip_required(&self) -> Option<[f32; 2]> {
        if self.weapon() == "two_hand" { self.grip_window.or(self.hit_window) } else { None }
    }
    pub fn weapon(&self) -> &str {
        self.weapon.as_deref().unwrap_or("auto")
    }
}
fn valid(a: [f32; 2]) -> bool {
    a[0].is_finite() && a[1].is_finite() && a[0] <= a[1]
}
impl Rule {
    pub fn korean_unit(&self) -> &str {
        match self.unit.as_str() {
            "/s" => "회/초",
            "spm" => "걸음/분",
            "%p" => "퍼센트포인트",
            other => other,
        }
    }

    fn valid(&self) -> bool {
        let spans = [self.ideal, self.allowed, self.warning, self.limit];
        (0.01..=100.).contains(&self.weight)
            && spans.iter().all(|s| valid(*s))
            && spans
                .windows(2)
                .all(|p| p[0][0] >= p[1][0] && p[0][1] <= p[1][1])
    }
}
pub fn resolve(input: &Value) -> Result<Brief, String> {
    resolve_for(input, "none")
}

// Ranged and special attacks share their style action with ordinary gestures and idles.
pub(crate) fn resolve_for(input: &Value, attack_type: &str) -> Result<Brief, String> {
    let canonical=policy::normalize(input)?;
    policy::validate(&canonical,&Value::Null,60.)?;
    let mut b=policy::compose(&canonical,attack_type)?;
    b.version=2;
    if b.request.needs_crossing() {
        if b.request.required.iter().any(|s|s=="width") || b.request.overrides.contains_key("width") {
            return Err("교차 걸음에는 width를 지정할 수 없습니다. / Inactive rule: width".into());
        }
        b.rules.remove("width");
    }
    Ok(b)
}

// None reproduces pre-policy-9 locks for integrity checks only, never for scoring.
pub(crate) fn resolve_bands(input: &Value, attack_type: Option<&str>, legacy: bool) -> Result<Brief, String> {
    let mut q: Request = serde_json::from_value(input.clone())
        .map_err(|e| format!("스타일 입력 오류 / Invalid style: {e}"))?;
    for k in q.detail.keys(){
        if !policy::EXTRA.contains(&k.as_str()) && !policy::TIMELINE.contains(&k.as_str()) {
            return Err(format!("동작 스타일에서 지원하지 않는 항목입니다({k})."));
        }
    }
    if q.grip_window.is_some() && q.weapon() == "auto" {
        q.weapon = Some("two_hand".into());
    }
    let (_, family, mut offsets) = *PROFILES
        .iter()
        .find(|p| p.0 .0 == q.preset)
        .ok_or("없는 스타일 / Unknown preset")?;
    for (value, choices) in [
        (Some(&q.action), ACTIONS),
        (q.rig.as_ref(), RIGS),
        (q.build.as_ref(), BUILDS),
        (q.personality.as_ref(), TRAITS),
        (q.emotion.as_ref(), EMOTIONS),
        (q.state.as_ref(), STATES),
        (q.weapon.as_ref(), WEAPONS),
        (q.power.as_ref(), STRENGTHS),
    ] {
        if let Some(v) = value {
            if !choices.iter().any(|x| x.0 == v) {
                return Err(format!("없는 선택 / Unknown option: {v}"));
            }
        }
    }
    if q.duration_s.is_some_and(|v| !(0.001..=7200.).contains(&v))
        || q.min_score.is_some_and(|v| !(0.0..=100.).contains(&v))
        || q.travel_m.is_some_and(|v| !(0.0..=10000.).contains(&v))
        || q.travel_angle
            .is_some_and(|v| !(-180.0..=180.).contains(&v) || q.travel_m.unwrap_or_default() == 0.)
        || [q.hit_window, q.grip_window].into_iter().flatten()
            .any(|w| !valid(w) || w[0] < 0. || w[1] > q.duration_s.unwrap_or(7200.))
        || q.floor_y.is_some_and(|y| !y.is_finite())
    {
        return Err(
            "시간·거리·방향·목표 점수를 확인하세요. / Invalid timing, travel or score.".into(),
        );
    }
    if q.event_s
        .is_some_and(|v| q.action!="hit" && !q.detail.contains_key("segments") || !(0.0..=q.duration_s.unwrap_or(7200.) as f64).contains(&v))
        || q.ground_speed_mps
            .is_some_and(|v| !(0.0..=100.).contains(&v)
                || !(q.gait() || attack_type == Some("setup") && q.loop_required == Some(true)
                    && matches!(q.action.as_str(), "gesture" | "idle") && !q.animal()))
        || q.ground_angle
            .is_some_and(|v| q.ground_speed_mps.is_none() || !(-180.0..=180.).contains(&v))
    {
        return Err(
            "피격 시각 또는 이동 속도 조건 충돌 / Invalid hit time or ground velocity.".into(),
        );
    }
    // A sting has no grip and no edge to read, so it follows the rules of a strike.
    let strike = matches!(q.action.as_str(),"strike"|"kick"|"bite") || q.body_thrust();
    let attack = q.has_action("slash") || (q.action == "thrust" && !strike);
    if q.strike_bone.as_deref().is_some_and(|b| b.trim().is_empty()) || q.strike_bone.is_some() != strike {
        return Err("몸·둔기 타격과 다족형의 찌르기에는 strike_bone(때리는 본 이름, 둔기는 prop_tip)이 필요하고 다른 동작에는 쓸 수 없습니다. / strike_bone belongs to strike and to the thrust of a multiped rig.".into());
    }
    if q.animal() && (attack || q.action == "guard") {
        return Err("검격·방어는 사람형의 손과 무기만, 찌르기는 사람형의 무기와 다족형의 침·다리만 지원합니다. 머리나 몸으로 들이받으면 strike를 고르세요. / Slash and guard require a human rig, thrust a human or multiped one.".into());
    }
    let aims = |v: &Value| matches!(v.as_str(), Some("target" | "upper_target"));
    let gaze = q.detail.get("facing").is_some_and(aims)
        || q.detail.get("segments").and_then(Value::as_array)
            .is_some_and(|xs| xs.iter().any(|x| aims(&x["facing"])))
        || matches!(q.action.as_str(), "aim" | "guard" | "side_step" | "walk" | "idle");
    if (!attack && !strike && (q.target.is_some() && !gaze || q.min_speed_mps.is_some()))
        || (!attack && !strike && q.action != "guard" && q.hit_window.is_some())
        || (q.grip_window.is_some() && q.weapon() != "two_hand")
        || (!q.has_action("slash")
            && (q.cut_edge.is_some()
                || q.direction.is_some()
                || q.power.as_deref().and_then(min_speed).is_some()))
        || (attack && q.weapon() == "none")
        || (q.animal()
            && (attack
                || matches!(q.action.as_str(), "side_step" | "guard")
                || !matches!(q.weapon(), "auto" | "none")))
        || (matches!(q.preset.as_str(), "wolf" | "warhorse")
            && q.rig.as_deref() != Some("quadruped"))
        || (q.footless() && (q.gait() || q.action == "jump"))
    {
        return Err(
            "동작·신체·무기 조건이 충돌합니다. / Incompatible action, rig or weapon.".into(),
        );
    }
    if let Some(v) = &q.target {
        if v.as_object().is_none_or(|o| {
            o.keys()
                .any(|k| !matches!(k.as_str(), "distance" | "angle" | "height" | "radius"))
        }) {
            return Err("목표 항목을 확인하세요. / Invalid target fields.".into());
        }
        let t = crate::overlay::Target::read(v)?.ok_or("target")?;
        if t.radius <= 0. || t.distance <= t.radius {
            return Err("목표 거리와 반경 충돌 / Invalid target".into());
        }
    }
    if let Some(v) = &q.view {
        crate::attack::view::View::parse(v)?;
    }
    if q.action == "thrust" && q.target.is_none() {
        return Err("찌르기 목표 필요 / Thrust target required".into());
    }
    if strike && q.target.is_none() {
        return Err("타격 목표 필요 / Strike target required".into());
    }
    if q.min_speed_mps.is_some_and(|v| !(0.1..=100.).contains(&v))
        || q.cut_edge
            .as_deref()
            .is_some_and(|v| !matches!(v, "inner" | "outer"))
        || q.direction
            .as_deref()
            .is_some_and(|v| !matches!(v, "left" | "right" | "down" | "up" | "any"))
    {
        return Err("타격 조건 오류 / Invalid strike requirements".into());
    }
    if let (Some(v), Some(min)) = (q.min_speed_mps, q.power.as_deref().and_then(min_speed)) {
        if v < min {
            return Err("공격 강도와 최소 속도 충돌 / Power and speed conflict".into());
        }
    }
    // Columns follow the user's walk specification.
    let mut ranges = [
        [
            [5., 15.],
            [30., 45.],
            [0., 5.],
            [0., 5.],
            [30., 70.],
            [0., 10.],
            [25., 35.],
            [1., 2.],
            [1., 2.],
            [5., 15.],
            [3., 8.],
            [0., 3.],
            [70., 95.],
        ],
        [
            [5., 20.],
            [40., 55.],
            [0., 8.],
            [0., 8.],
            [60., 100.],
            [5., 15.],
            [35., 45.],
            [2., 3.],
            [1., 3.],
            [15., 30.],
            [5., 12.],
            [0., 5.],
            [90., 115.],
        ],
        [
            [20., 40.],
            [40., 65.],
            [15., 30.],
            [5., 15.],
            [60., 110.],
            [0., 10.],
            [20., 35.],
            [0.5, 2.],
            [1., 3.],
            [0., 15.],
            [3., 10.],
            [0., 5.],
            [55., 90.],
        ],
        [
            [15., 35.],
            [35., 55.],
            [10., 20.],
            [5., 20.],
            [100., 150.],
            [10., 25.],
            [35., 50.],
            [2., 5.],
            [2., 5.],
            [15., 35.],
            [10., 20.],
            [3., 10.],
            [65., 100.],
        ],
    ][family];
    let mut pelvis = if q.preset == "beast" {
        [55., 80.]
    } else {
        [[97., 100.], [94., 100.], [75., 90.], [85., 95.]][family]
    };
    let mut hands: [[f32; 2]; 5] = if q.preset == "zombie" {
        [[5., 35.], [10., 60.], [15., 40.], [10., 60.], [20., 50.]]
    } else {
        [
            [[3., 10.], [10., 25.], [0., 10.], [15., 35.], [5., 15.]],
            [[5., 15.], [10., 30.], [0., 12.], [40., 70.], [0., 10.]],
            [[5., 20.], [15., 40.], [0., 15.], [20., 60.], [5., 20.]],
            [[15., 30.], [20., 45.], [5., 20.], [80., 100.], [10., 25.]],
        ][family]
    };
    let mut step = 1.;
    let mut lift = 0.;
    let mut gaze = 0.;
    let mut regularity = 5.;
    let mut asym = 0.;
    let shift = |a: &mut [f32; 2], v: f32| {
        for x in a {
            *x += v;
        }
    };
    let scale = |a: &mut [f32; 2], v: f32| {
        for x in a {
            *x *= v;
        }
    };
    for key in [
        q.build.as_deref(),
        q.personality.as_deref(),
        q.emotion.as_deref(),
        q.state.as_deref(),
        Some(q.weapon()),
    ]
    .into_iter()
    .flatten()
    {
        match key {
            "tall" => {
                step *= 1.06;
                offsets[3] -= 5.
            }
            "stocky" => {
                offsets[4] += 15.;
                step *= 0.9
            }
            "muscular" => {
                offsets[4] += 10.;
                shift(&mut hands[0], 4.)
            }
            "slim" => offsets[4] -= 10.,
            "giant" => {
                offsets[3] -= 25.;
                offsets[5] -= 20.;
                step *= 1.1
            }
            "proud" => {
                offsets[2] -= 8.;
                offsets[3] -= 15.;
                offsets[5] -= 20.;
                gaze = 90.
            }
            "confident" => {
                offsets[2] -= 5.;
                offsets[1] -= 5.;
                gaze = 85.
            }
            "timid" => {
                offsets[1] += 10.;
                offsets[2] += 8.;
                step *= 0.8
            }
            "precise" => {
                regularity = 3.;
                scale(&mut ranges[11], 0.7)
            }
            "relaxed" => {
                offsets[5] += 20.;
                regularity = 10.;
                shift(&mut hands[1], -5.)
            }
            "restless" => {
                shift(&mut ranges[11], 4.);
                regularity = 18.;
                offsets[3] += 15.
            }
            "stoic" => {
                offsets[5] -= 25.;
                scale(&mut ranges[11], 0.6);
                gaze = 88.
            }
            "angry" => {
                offsets[1] += 10.;
                shift(&mut hands[3], 30.);
                offsets[3] += 12.
            }
            "afraid" => {
                lift += 10.;
                step *= 0.75;
                offsets[1] += 5.
            }
            "tired" | "exhausted" => {
                offsets[2] += 15.;
                shift(&mut pelvis, -5.);
                offsets[5] -= 25.
            }
            "injured" | "wounded" => {
                asym += 12.;
                regularity = 25.;
                step *= 0.8;
                shift(&mut hands[4], 12.)
            }
            "alert" | "combat" => {
                shift(&mut pelvis, -8.);
                offsets[0] += 10.;
                shift(&mut hands[1], 10.);
                gaze = 75.
            }
            "stealth" => {
                shift(&mut pelvis, -12.);
                offsets[0] += 15.;
                offsets[1] += 12.;
                step *= 0.75
            }
            "patrol" => {
                offsets[3] -= 8.;
                offsets[5] -= 10.
            }
            "sad" => {
                offsets[2] += 15.;
                offsets[1] += 10.;
                offsets[3] -= 12.
            }
            "mad" => {
                shift(&mut hands[4], 15.);
                regularity = 30.;
                shift(&mut ranges[11], 8.)
            }
            "indifferent" => {
                scale(&mut ranges[10], 0.6);
                offsets[3] -= 8.;
                offsets[2] += 3.
            }
            "joy" => {
                offsets[3] += 18.;
                offsets[5] += 30.;
                scale(&mut ranges[7], 1.5);
                offsets[2] -= 4.
            }
            "greatsword" | "two_hand" => {
                offsets[4] += 8.;
                offsets[3] -= 8.;
            }
            _ => {}
        }
    }
    if q.animal() {
        // Count each supporting paw independently, including simultaneous landings.
        if q.rig.as_deref() == Some("quadruped") {
            scale(&mut ranges[12], 2.);
        }
        regularity = 100.;
    }
    if matches!(q.action.as_str(),"run"|"sprint") {
        offsets[0] += 10.;
        offsets[1] += 10.;
        offsets[3] += 65.;
        step *= 1.7;
        scale(&mut ranges[7], 2.);
        scale(&mut ranges[1], 1.6);
        scale(&mut ranges[9], 1.6)
    }
    for i in 0..3 {
        shift(&mut ranges[[0, 2, 3][i]], offsets[i]);
    }
    for (i, k) in [(12, 3), (4, 4), (9, 5)] {
        scale(&mut ranges[i], (1. + offsets[k] / 100.).max(0.1))
    }
    scale(&mut ranges[6], step);
    hands[3] = hands[3].map(|v| v.min(100.));
    let mut rules = BTreeMap::new();
    let mut add = |id: &str,
                   ko: &str,
                   en: &str,
                   unit: &str,
                   phase: &str,
                   group: &str,
                   ideal: [f32; 2],
                   pad: f32,
                   hint: &str| {
        let band = |k: f32| {
            [
                if ideal[0] >= 0. && (legacy || !matches!(id, "head_down" | "lean" | "shoulder_lift" | "toe_out")) {
                    (ideal[0] - pad * k).max(0.)
                } else {
                    ideal[0] - pad * k
                },
                ideal[1] + pad * k,
            ]
        };
        rules.insert(
            id.to_owned(),
            Rule {
                label: ko.into(),
                english: en.into(),
                unit: unit.into(),
                phase: phase.into(),
                group: group.into(),
                ideal,
                allowed: band(1.),
                warning: band(2.),
                limit: band(3.),
                required: false,
                weight: 1.,
                hint: hint.into(),
            },
        );
    };
    let gait = q.gait();
    let animal = q.animal();
    let posture = if gait || q.action == "idle" {
        "all"
    } else {
        "start"
    };
    let head = "고개와 목의 방향을 확인하세요.";
    let legs = "골반 높이와 발을 딛는 위치를 확인하세요.";
    let arm = "팔꿈치, 어깨와 손의 간격을 확인하세요.";
    let beat = "발을 옮기는 시각과 보폭을 확인하세요.";
    add(
        "head_down",
        "고개 하향",
        "Head pitch",
        "°",
        posture,
        "readability",
        ranges[3],
        4.,
        head,
    );
    add(
        "head_tilt",
        "고개 좌우 기울기",
        "Head tilt",
        "°",
        posture,
        "readability",
        ranges[11],
        2.,
        head,
    );
    if q.animal() {
        add(
            "leg_participation",
            "다리 움직임 참여율",
            "Active legs",
            "%",
            "cycle",
            "delivery",
            if gait { [100., 100.] } else { [0., 100.] },
            10.,
            legs,
        );
    }
    if gait && !animal {
        add(
            "shoulder_bob",
            "어깨 상하 진폭",
            "Shoulder bob",
            "%",
            "cycle",
            "delivery",
            if family == 0 { [0.5, 1.5] } else { [1., 3.] },
            1.,
            arm,
        );
    }
    if gait || q.action == "idle" {
        let proud =
            q.personality.as_deref() == Some("proud") || q.emotion.as_deref() == Some("proud");
        let searching = matches!(q.emotion.as_deref(), Some("alert" | "afraid" | "mad"))
            || q.personality.as_deref() == Some("restless");
        add(
            "head_bob",
            "머리 상하 이동 / 신장",
            "Head bob",
            "%",
            "cycle",
            "readability",
            [0., if proud { 1.5 } else { [2., 3., 4., 6.][family] }],
            1.,
            head,
        );
        add(
            "gaze_changes",
            "고개 방향 변경 빈도",
            "Head direction changes",
            "/s",
            "cycle",
            "timing",
            if searching {
                [0.5, 4.]
            } else {
                [0., if proud { 0.5 } else { 2. }]
            },
            1.,
            head,
        );
        add(
            "head_chest",
            "머리와 가슴 방향 차이",
            "Head to chest angle",
            "°",
            "all",
            "readability",
            [0., if searching { 60. } else { 25. }],
            10.,
            head,
        );
    }
    if gaze > 0. {
        add(
            "gaze",
            "정면 주시율",
            "Forward gaze",
            "%",
            posture,
            "readability",
            [gaze, 100.],
            5.,
            head,
        )
    }
    if !animal {
        add(
            "lean",
            "상체 전방 기울기",
            "Forward lean",
            "°",
            posture,
            "readability",
            ranges[2],
            4.,
            "가슴과 골반의 위치를 확인하세요.",
        );
        add(
            "pelvis_height",
            "직립 대비 골반 높이",
            "Standing pelvis height",
            "%",
            posture,
            "balance",
            pelvis,
            3.,
            legs,
        );
        add(
            "shoulder_lift",
            "어깨 들림",
            "Shoulder lift",
            "°",
            posture,
            "readability",
            [lift, lift + 5.],
            4.,
            arm,
        );
        add(
            "shoulder_diff",
            "양쪽 어깨 높이 차",
            "Shoulder difference",
            "%",
            posture,
            "readability",
            [0., [1., 2., 3., 3.][family]],
            1.,
            arm,
        );
        add(
            "chest_tilt",
            "가슴 기울기",
            "Chest tilt",
            "°",
            posture,
            "readability",
            if family == 3 { [3., 10.] } else { [0., 4.] },
            3.,
            arm,
        );
        let old_width = attack_type.is_none() || q.preset == "golem" || q.build.as_deref() == Some("giant");
        if q.action != "side_step" || (!old_width && !q.noble_walk()) {
            let (width, pad) = if old_width {
                (ranges[4], 12.)
            } else if q.noble_walk() {
                ([30., 100.], 12.)
            } else if matches!(q.action.as_str(), "run" | "slash" | "thrust" | "strike" | "dodge")
                || matches!(attack_type, Some("ranged" | "special"))
            {
                ([120., 300.], 20.)
            } else {
                ([110., 225.], 12.)
            };
            add(
                "width",
                "발목 간격 / 고관절 폭",
                "Stance / hip width",
                "%",
                posture,
                "balance",
                width,
                pad,
                legs,
            )
        }
        add(
            "toe_out",
            "발끝 바깥 방향",
            "Toe out",
            "°",
            posture,
            "balance",
            ranges[5],
            5.,
            legs,
        );
        if q.weapon() != "two_hand" {
            for (i, (id, ko, en)) in [
                ("arm_open", "겨드랑이 벌어짐", "Arm opening"),
                ("elbow", "팔꿈치 굽힘", "Elbow bend"),
                ("wrist", "손목 꺾임", "Wrist bend"),
                ("fist", "주먹 쥠 추정", "Finger curl"),
                ("arm_asym", "양팔 비대칭", "Arm asymmetry"),
            ]
            .into_iter()
            .enumerate()
            {
                if i == 4 && q.weapon() != "auto" && q.weapon() != "none" {
                    continue;
                }
                add(
                    id,
                    ko,
                    en,
                    if i == 3 { "%" } else { "°" },
                    posture,
                    "delivery",
                    hands[i],
                    5.,
                    arm,
                );
            }
        }
    }
    if gait {
        if !animal {
            add(
                "double_support",
                "양발 지지 시간 비율",
                "Double support",
                "%",
                "cycle",
                "balance",
                if matches!(q.action.as_str(),"run"|"sprint") {
                    [0., 10.]
                } else {
                    [8., 45.]
                },
                10.,
                legs,
            );
            add(
                "support_knee",
                "지지 무릎 굽힘",
                "Support knee",
                "°",
                "support",
                "balance",
                ranges[0],
                5.,
                legs,
            );
            add(
                "swing_knee",
                "이동 무릎 최대 굽힘",
                "Peak swing knee",
                "°",
                "swing_peak",
                "balance",
                ranges[1],
                6.,
                legs,
            );
            if q.weapon() != "two_hand" {
                add(
                    "arm_swing",
                    "팔 흔들림 진폭",
                    "Arm swing",
                    "°",
                    "cycle",
                    "delivery",
                    ranges[9],
                    5.,
                    arm,
                );
            }
            add(
                "torso_turn",
                "몸통 회전 진폭",
                "Torso turn",
                "°",
                "cycle",
                "delivery",
                ranges[10],
                3.,
                arm,
            );
            add(
                "knee_out",
                "무릎 바깥 휨 / 신장",
                "Knee bow",
                "%",
                "all",
                "balance",
                [0., 2.],
                1.,
                legs,
            );
        }
        add(
            "step_length",
            "한 걸음 길이 / 신장",
            "Step length",
            "%",
            "steps",
            "intent",
            ranges[6],
            6.,
            beat,
        );
        add(
            "bounce",
            "골반 상하 이동",
            "Pelvis bounce",
            "%",
            "cycle",
            "balance",
            ranges[7],
            1.,
            legs,
        );
        add(
            "sway",
            "골반 좌우 이동",
            "Pelvis sway",
            "%",
            "cycle",
            "balance",
            ranges[8],
            1.,
            legs,
        );
        add(
            "cadence",
            "분당 걸음 수",
            "Steps per minute",
            "spm",
            "steps",
            "timing",
            ranges[12],
            10.,
            beat,
        );
        add(
            "rhythm_cv",
            "걸음 시간 편차율",
            "Step time CV",
            "%",
            "steps",
            "timing",
            [0., regularity],
            5.,
            beat,
        );
        add(
            "support_diff",
            "좌우 접지율 차이",
            "Stance asymmetry",
            "%p",
            "cycle",
            "timing",
            [asym, asym + 8.],
            5.,
            beat,
        );
        add(
            "lift",
            "발 들기 / 신장",
            "Foot lift",
            "%",
            "peak",
            "balance",
            if matches!(q.action.as_str(),"run"|"sprint") {
                [5., 25.]
            } else {
                [1., 10.]
            },
            3.,
            legs,
        );
    }
    if matches!(q.personality.as_deref(), Some("precise" | "relaxed"))
        && !gait
        && q.action != "idle"
    {
        let bounds = if q.personality.as_deref() == Some("precise") {
            [10., 25.]
        } else {
            [25., 40.]
        };
        add(
            "accel_pct",
            "가속 구간",
            "Acceleration",
            "%",
            "cycle",
            "timing",
            bounds,
            6.,
            beat,
        );
        add(
            "decel_pct",
            "감속 구간",
            "Deceleration",
            "%",
            "cycle",
            "timing",
            bounds,
            6.,
            beat,
        );
    }
    if attack {
        add(
            "lead_ms",
            "골반 선행 시간",
            "Pelvis lead",
            "ms",
            "strike",
            "delivery",
            [-50., 250.],
            70.,
            "골반과 손의 가속 순서를 확인하세요.",
        );
        add(
            "contact_ratio",
            "접촉 속도 / 최고 속도",
            "Contact / peak",
            "%",
            "strike",
            "timing",
            [70., 100.],
            10.,
            "타격 직전의 감속을 확인하세요.",
        );
    }
    // A per-foot cadence for an unknown number of feet cannot be inferred
    // from a four-foot preset. Do not allow required rules to vanish.
    if q.rig.as_deref() == Some("multiped") {
        rules.remove("cadence");
    }
    if q.footless() {
        rules.retain(|id, _| matches!(id.as_str(), "accel_pct" | "decel_pct"));
    }
    for id in q.required.iter().chain(q.overrides.keys()) {
        if let Some(rule) = policy::sensor_rule(input, id) {
            rules.insert(id.clone(), rule);
        }
    }
    for id in &q.required {
        let r = rules
            .get_mut(id)
            .ok_or_else(|| format!("이 동작에서는 {id} 검사를 쓰지 않습니다. 필수 항목 목록에서 빼거나 기본 동작을 바꾸세요."))?;
        r.required = true;
    }
    for (id, o) in &q.overrides {
        let r = rules
            .get_mut(id)
            .ok_or_else(|| format!("이 동작에서는 {id} 검사를 쓰지 않습니다. 항목 목록에서 빼거나 기본 동작을 바꾸세요."))?;
        if o.required == Some(false) && r.required {
            return Err(format!("필수 조건 충돌 / Conflicting requirement: {id}"));
        }
        r.required = o.required.unwrap_or(r.required);
        r.ideal = o.ideal.unwrap_or(r.ideal);
        r.allowed = o.allowed.unwrap_or(r.allowed);
        r.warning = o.warning.unwrap_or(r.warning);
        r.limit = o.limit.unwrap_or(r.limit);
        r.weight = o.weight.unwrap_or(r.weight);
        if !r.valid() {
            return Err(format!(
                "범위 충돌 / Conflicting bands: {id} (ideal ⊆ allowed ⊆ warning ⊆ limit)"
            ));
        }
    }
    Ok(Brief {
        version: 1,
        request: q,
        rules,
    })
}

pub fn preview(input: &Value) -> Result<Value, String> {
    let b = resolve(input)?;
    let (canonical, warnings) = policy::normalize_with_warnings(input)?;
    let plan=policy::validate(&canonical,&Value::Null,60.)?;
    let mut v = serde_json::to_value(&b).map_err(|e| e.to_string())?;
    v["warnings"]=json!(warnings);
    v["timeline"]=plan;
    v["sensor_targets"]=json!(policy::sensor_targets(&b,&canonical));
    for segment in canonical["segments"].as_array().into_iter().flatten() {
        let axes=policy::segment_input(&b,segment);
        let targets=policy::segment_rules(&b,&axes,segment)?;
        if v["segment_targets"].is_null(){v["segment_targets"]=json!([]);}
        v["segment_targets"].as_array_mut().unwrap().push(json!({"start_s":segment["start_s"],"end_s":segment["end_s"],"body_mask":segment["body_mask"],"targets":targets}));
    }
    v["rule_owners"]=policy::taxonomy()["rules"].clone();
    v["profile"]=policy::profile(&b);
    if b.request.gait() && b.request.rig.as_deref() != Some("multiped") {
        let mid = |key: &str| {
            b.rules
                .get(key)
                .map(|r| (r.ideal[0] + r.ideal[1]) * 0.5)
                .unwrap_or_default()
        };
        if mid("cadence") > 0. {
            v["gait_hint"] = json!({"period":if b.request.rig.as_deref()==Some("quadruped"){240.}else{120.}/mid("cadence"),"speed_in_statures_per_sec":mid("cadence")*mid("step_length")/if b.request.rig.as_deref()==Some("quadruped"){12000.}else{6000.},"step_pct":mid("step_length"),"use":"make_gait.plan: speed = speed_in_statures_per_sec * height_m. For a side step set direction_deg and cross_m."});
        }
    }
    Ok(v)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn crossing_never_drops_required_width() {
        let q=json!({"preset":"knight","action":"side_step","required":["width"]});
        assert!(resolve(&q).is_err());
    }
    #[test]
    fn gait_hint_has_two_strides_per_cycle() {
        for (rig,preset) in [("human","noble"),("quadruped","wolf")] {
            let v = preview(&json!({"rig":rig,"preset":preset,"action":"walk"})).unwrap();
            let h = &v["gait_hint"];
            let distance = h["period"].as_f64().unwrap() * h["speed_in_statures_per_sec"].as_f64().unwrap();
            assert!((distance - 0.02*h["step_pct"].as_f64().unwrap()).abs()<1e-5);
        }
    }
    #[test]
    fn catalog_ids_are_unique_and_resolve_to_real_rules() {
        let mut names = std::collections::BTreeSet::new();
        let mut ranges = std::collections::BTreeSet::new();
        for (id, _, _) in presets() {
            assert!(names.insert(id));
            let animal = matches!(id, "wolf" | "warhorse");
            let b = resolve(
                &json!({"preset":id,"rig":if animal{"quadruped"}else{"human"},"action":"walk"}),
            )
            .unwrap();
            assert!(b.rules.values().all(Rule::valid), "{id}");
            assert!(
                ranges.insert(serde_json::to_string(&(&b.rules,policy::profile(&b))).unwrap()),
                "{id}"
            );
            assert_eq!(b.rules.contains_key("support_knee"), !animal);
        }
        assert_eq!(names.len(), 41);
    }
    #[test]
    fn action_phase_and_expression_layers_change_the_right_targets() {
        let rule = |p: Value| resolve(&p).unwrap().rules;
        let v = rule(json!({"preset":"noble","action":"walk"}));
        assert_eq!(v["support_knee"].ideal, [5., 15.]);
        assert_eq!(v["swing_knee"].ideal, [30., 45.]);
        let proud = rule(
            json!({"preset":"noble","action":"walk","personality":"proud","weapon":"greatsword"}),
        );
        // New personality shifts are capped at half the starting band.
        assert_eq!(proud["head_down"].ideal, [-2.5, 2.5]);
        let old=resolve_bands(&json!({"preset":"noble","action":"walk","personality":"proud","weapon":"greatsword"}),Some("none"),false).unwrap();
        assert_eq!(old.rules["head_down"].ideal,[-8.,-3.]);
        assert!(!proud.contains_key("arm_asym"));
        assert_eq!(
            rule(json!({"preset":"knight","action":"idle"}))["fist"].ideal,
            [40., 70.]
        );
        assert_eq!(
            rule(json!({"preset":"assassin","action":"walk"}))["support_knee"].ideal,
            [20., 40.]
        );
        assert_eq!(
            rule(json!({"preset":"berserker","action":"walk"}))["width"].ideal,
            [110., 225.]
        );
        assert_eq!(
            rule(json!({"preset":"zombie","action":"idle"}))["wrist"].ideal,
            [15., 40.]
        );
    }
    #[test]
    fn reject_conflicts_and_unknown_parameters() {
        for invalid in [
            json!({"required":["missing"]}),
            json!({"overrides":{"support_knee":{"limit":[0,10]}}}),
            json!({"required":["support_knee"],"overrides":{"support_knee":{"required":false}}}),
            json!({"event_s":1.}),
            json!({"ignore_all":true}),
            json!({"min_score":101}),
            json!({"hit_window":[1,0]}),
            json!({"ground_angle":45}),
        ] {
            let mut v = json!({"preset":"noble","action":"walk"});
            v.as_object_mut()
                .unwrap()
                .extend(invalid.as_object().unwrap().clone());
            assert!(resolve(&v).is_err(), "{v}");
        }
    }
}
