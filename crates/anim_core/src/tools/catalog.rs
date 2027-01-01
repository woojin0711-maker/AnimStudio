use serde_json::{json, Value};
/// How to make an attack from its intent, for any client to read before it plans one.
const GUIDE: &str = include_str!("../../../../docs/공격동작_제작_가이드.md");
/// The same for a motion that is not an attack: walking, idling, a gesture, or fixing a clip.
const UPPER_GUIDE: &str = include_str!("../../../../docs/상체동작_제작_가이드.md");
const GENERAL_GUIDE: &str = include_str!("../../../../docs/일반동작_제작_가이드.md");
const REVIEW_GUIDE: &str = include_str!("../../../../docs/설명서/동작시안.md");
const QUALITY_GUIDE: &str = include_str!("../../../../docs/동작품질_에이전트_가이드.md");
fn style_schema() -> Value {
    use crate::motion_style::*;
    let options = |items:&[Choice]| json!({"type":"string","enum":items.iter().map(|c|c.0).collect::<Vec<_>>()});
    json!({"type":"object","additionalProperties":false,"required":["action","preset"],"properties":{
        "action":options(ACTIONS),"preset":options(&presets()),"rig":options(RIGS),"build":options(BUILDS),
        "personality":options(TRAITS),"emotion":options(EMOTIONS),"state":options(STATES),
        "weapon":options(WEAPONS),"arm_posture":options(ARM_POSTURES),"power":options(STRENGTHS),
        "required":{"type":"array","items":{"type":"string"},"description":"미측정 또는 limit 위반 시 차단할 규칙 ID. preview_motion_style의 rules 참조."},
        "overrides":{"type":"object","description":"규칙 ID별 ideal, allowed, warning, limit [최소,최대], weight, required. 범위는 안쪽부터 서로 포함해야 합니다."},
        "loop_required":{"type":"boolean"},"duration_s":{"type":"number"},"travel_m":{"type":"number"},
        "travel_angle":{"type":"number","description":"첫 자세 기준 수평 이동 각도. travel_m과 함께 사용."},
        "hit_window":{"type":"array","minItems":2,"maxItems":2,"items":{"type":"number","minimum":0},"description":"첫 접촉 허용 또는 방어 구간 [시작 초, 끝 초]. 양손 무기의 기본 파지 구간입니다."},
        "grip_window":{"type":"array","minItems":2,"maxItems":2,"items":{"type":"number","minimum":0},"description":"두 손으로 잡아야 하는 구간 [시작 초, 끝 초]. 타격 구간보다 우선합니다. 둘 다 없으면 실제로 잡은 구간만 검사합니다."},
        "target":{"type":"object","description":"검격·찌르기·타격 목표 distance(m), angle(도), height, radius(m)"},
        "strike_bone":{"type":"string","description":"action이 strike이거나 다족형(multiped)의 thrust일 때 때리는 본 이름. 날 없는 둔기를 손에 들었으면 prop_tip(strike만). 침·뿔·다리로 찌르면 그 끝 본. 머리·몸통은 strike로 냅니다."},
        "min_score":{"type":"number","minimum":0,"maximum":100},"min_speed_mps":{"type":"number"},
        "direction":{"type":"string","enum":["any","left","right","up","down"]},"cut_edge":{"type":"string","enum":["outer","inner"],"description":"낫은 명시한 blade_edge가 안쪽을 향하는 외날(double_edged=false, grip_edge_side=inner)이면 inner를 씁니다. 칼등은 허용하지 않습니다."},
        "event_s":{"type":"number","description":"피격의 충격 시각(초). 반응 시작 전의 고요한 자세부터 검사용 클립을 잡으세요."},
        "ground_speed_mps":{"type":"number","description":"제자리 이동에 더할 캐릭터 이동 속도(m/s). 루트 이동이 이미 있으면 0. 날개형이 뜬 채 제자리에서 나는 이동은 게임의 실제 속도를 꼭 적으세요."},
        "ground_angle":{"type":"number","description":"추가 이동 방향(도). 정면 0, 오른쪽 90."},
        "floor_y":{"type":"number","description":"바닥 높이(m)"},"view":{"type":"object","description":"검사 카메라 yaw, pitch(도)"}
    }})
}

pub fn tool_definitions() -> Value {
    let xyz = json!({"type":"array","items":{"type":"number"},"minItems":3,"maxItems":3});
    let motion_plan = json!({"type":"object","additionalProperties":true,"required":["duration"],
        "description":"전체 키 형식은 animation_guide의 attack, 시안 작성과 비교 예시는 review를 참고하세요.","properties":{
        "name":{"type":"string","description":"같은 시작 클립에서 시안을 보관하려면 매번 다른 이름을 쓰세요."},
        "duration":{"type":"number","minimum":0.3,"maximum":30},
        "fps":{"type":"number","default":60,"minimum":10,"maximum":120},
        "hand":{"type":"array","items":{"type":"array","items":{"oneOf":[{"type":"number"},{"type":"string"}]}},"description":"오른손의 [초, 오른쪽, 위, 앞] 또는 [초, start] 키 목록"},
        "offhand":{"type":"array","items":{"type":"array","items":{"oneOf":[{"type":"number"},{"type":"string"}]}},"description":"왼손의 [초, 오른쪽, 위, 앞] 또는 [초, start] 키 목록"},
        "aim":{"type":"string","enum":["chest","front","shoulder"],"description":"chest는 가슴과 함께 돌고, front는 양쪽 어깨 사이에서 시작 정면을 기준으로 뻗습니다. shoulder는 오른쪽 어깨에서 시작 정면을 기준으로 뻗어 체형이 달라도 팔을 펴는 비율이 유지됩니다."},
        "rhythm":{"type":"object","additionalProperties":false,"required":["kind","hit_time"],"description":"선택 사항. 손, 팔꿈치와 무기의 이동을 타격 전후에 집중합니다. attack_profile로 첫 계획을 읽고 review_attack으로 확인하세요.","properties":{"kind":{"type":"string","enum":["sweep","thrust","impact"]},"hit_time":{"type":"number","minimum":0.2},"coupled_grip":{"type":"boolean","default":false,"description":"오른손의 목표에 맞춰 팔꿈치 위치와 아래팔 회전을 함께 정합니다. 새 공격 시안을 만들 때 켭니다."},"grip_blend_s":{"type":"array","minItems":2,"maxItems":2,"items":{"type":"number","minimum":0.05,"maximum":0.25},"description":"coupled_grip을 쓸 때 원래 손 자세와 이어지는 시간 [시작, 복귀]입니다. 초 단위입니다. 한쪽만 짧은 공격에서 씁니다. 생략하면 기존 양쪽 시간을 유지합니다."},"acceleration":{"type":"number","minimum":0,"maximum":1,"default":0,"description":"타격 직전에 팔과 몸통을 함께 가속하고 통과한 뒤 속도를 늦춥니다. 원래 타격 표시와 발 디딜 시간은 유지합니다."},"stabilize_wrist":{"type":"boolean","default":true,"description":"손가락 본이 없는 시안의 손목 굽힘을 줄입니다. 날이 있는 무기의 타격 전후는 유지합니다."},"strength":{"type":"number","minimum":0,"maximum":1,"default":1}}},
        "steps":{"type":"array","items":{"type":"object","additionalProperties":true,"properties":{"roll":{"type":"string","enum":["forward","return"],"default":"forward","description":"기본 forward는 뒤꿈치부터 딛습니다. 찌른 뒤 발을 물리며 앞꿈치부터 내릴 걸음에만 return을 씁니다."}}},"description":"걸음마다 foot, lift, plant, to와 선택 값 height, via, turn, roll을 줍니다. 자세한 예는 animation_guide의 attack을 보세요."},
        "rise":{"type":"object","required":["from","until"],"description":"두 다리로 한 번에 일어설 구간만 지정합니다. 시작과 끝은 그대로 두고 발목과 다리 길이에 맞춰 골반 높이를 바꿉니다. 0.15초 이상, 4프레임 이상이어야 합니다. 생략하면 보정하지 않습니다.","properties":{"from":{"type":"number","minimum":0},"until":{"type":"number","minimum":0},"amount":{"type":"number","minimum":0,"maximum":1,"default":1}}},
        "pivots":{"type":"array","items":{"type":"object","additionalProperties":true,"properties":{"heel_deg":{"type":"number","minimum":0,"maximum":30,"default":14,"description":"발끝을 축으로 돌릴 때 가장 높이 드는 뒤꿈치 각도입니다. 작게 방향만 바꾸는 발은 2~6도부터 확인하세요."}}},"description":"foot, from, until, turn으로 발을 돌립니다. heel_deg를 생략하면 기존처럼 14도까지 듭니다."},
        "sole_contact":{"type":"boolean","default":false,"description":"뒤꿈치를 들 때 실제 신발 앞코가 처음 선 바닥을 뚫지 않도록 발 높이를 보완합니다. 발가락 본과 발바닥 메시가 필요합니다."},
        "track_knees":{"type":"boolean","default":false,"description":"발을 디딜 때 첫 무릎 굽힘 방향을 발과 함께 옮겨 골반을 돌려도 무릎이 옆으로 돌아가지 않게 합니다."},
        "hand_arc":{"type":"boolean","default":false,"description":"크게 휘두를 때 오른손이 어깨를 중심으로 호를 그립니다. 곧은 찌르기와 aim:front에는 끄세요. 오른손 무기는 report.wrist_roll과 report.elbow_peak, report.strike.contact 및 날 방향을 확인하세요."},
        "offhand_arc":{"type":"boolean","default":false,"description":"왼손의 offhand 키를 어깨 중심의 호로 잇습니다. 두 손 파지는 마지막에 따로 맞춥니다."}
    }});
    let arm = json!({"type":"object","properties":{
        "target_world":xyz, "shoulder_offset":xyz,
        "angles":{"type":"object","properties":{"forward_deg":{"type":"number"},"outward_deg":{"type":"number"},"elbow_bend_deg":{"type":"number"}}},
        "elbow_flare":{"type":"number","minimum":-1,"maximum":1},"elbow_roll_deg":{"type":"number"},"pole_world":xyz,
        "auto_clavicle":{"type":"boolean","default":true},"clavicle_shrug_deg":{"type":"number"},"clavicle_forward_deg":{"type":"number"},
        "aim_prop_dir":xyz,"aim_space":{"type":"string","enum":["character","world"]},
        "palm_dir":{"oneOf":[{"type":"string","enum":["in","out","down","up","forward","back"]},xyz]},
        "hand_roll_deg":{"type":"number"},"wrist_relief":{"type":"boolean","default":true}
    }});
    json!([
        {
            "name": "list_rooms",
            "description": "모든 작업실의 이름, 메인·활성 여부, 모델, 클립 수·이름, 재생 시각을 확인합니다.",
            "inputSchema": {"type":"object","properties":{}}
        },
        {
            "name": "create_room",
            "description": "빈 작업실을 만듭니다. clone_from에 main이나 기존 작업실 이름을 넣으면 모델과 설정도 복제합니다. copy_clips가 false면 Stand만 남깁니다.",
            "inputSchema": {"type":"object","required":["name"],"properties":{"name":{"type":"string"},"clone_from":{"type":"string"},"copy_clips":{"type":"boolean","default":true}}}
        },
        {
            "name": "merge_room_clips",
            "description": "다른 작업실의 클립을 이름이나 0부터 시작하는 번호로 골라 가져옵니다. 생략하면 전체입니다. 동명 클립은 접미사를 붙이며 overwrite:true면 교체합니다. 대상에서 한 번에 되돌립니다.",
            "inputSchema": {"type":"object","required":["from_room"],"properties":{"from_room":{"type":"string"},"to_room":{"type":"string","default":"main"},"clips":{"type":"array","items":{"oneOf":[{"type":"string"},{"type":"integer","minimum":0}]}},"overwrite":{"type":"boolean","default":false}}}
        },
        {
            "name": "close_room",
            "description": "보조 작업실을 닫고 메모리를 해제합니다. 저장하지 않은 작업은 사라집니다. 메인은 닫을 수 없습니다.",
            "inputSchema": {"type":"object","required":["name"],"properties":{"name":{"type":"string"}}}
        },
        {
            "name": "get_scene_info",
            "description": "현재 열린 모델, 본 목록, 클립/레이어 상태, 재생 시간, 붙은 소품(props)을 조회합니다. 본 목록은 길고 바뀌지 않으니 처음 한 번만 받고, 그 뒤에는 bones:false로 부르세요.",
            "inputSchema": { "type": "object", "properties": { "bones": { "type": "boolean" } } }
        },
        {
            "name": "load_model",
            "description": "GLB 또는 FBX 캐릭터 모델을 불러옵니다.",
            "inputSchema": {
                "type": "object",
                "properties": { "path": { "type": "string" } },
                "required": ["path"]
            }
        },
        {
            "name": "load_anim",
            "description": "현재 모델 스켈레톤에 외부 FBX/GLB 애니메이션 클립을 추가합니다. 본은 이름으로만 맞추므로 결과의 matched_bones와 warning을 확인하세요. 이름 체계가 다른 파일(Mixamo 등)은 retarget_anim을 쓰세요.",
            "inputSchema": {
                "type": "object",
                "properties": { "path": { "type": "string" } },
                "required": ["path"]
            }
        },
        {
            "name": "open_project",
            "description": ".animproj.json 프로젝트를 불러옵니다.",
            "inputSchema": {
                "type": "object",
                "properties": { "path": { "type": "string" } },
                "required": ["path"]
            }
        },
        {
            "name": "save_project",
            "description": "현재 레이어·클립 상태를 .animproj.json(또는 .json) 프로젝트로 저장합니다. 모델·리그·소품 파일 경로에는 덮어쓸 수 없습니다. 동작 품질 관리 레이어가 있는 프로젝트를 1.6.0 이하 구버전과 공유하려면 legacy_compatible: true로 별도 사본을 저장하세요(제거된 관리 정보가 응답에 표시됩니다).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "legacy_compatible": {
                        "type": "boolean",
                        "default": false,
                        "description": "true면 관리 품질 메타데이터와 상위 확장 필드를 제거한 구버전 호환 사본을 별도 경로에 저장하고 손실 항목을 반환합니다."
                    }
                },
                "required": ["path"]
            }
        },
        {
            "name": "set_time",
            "description": "현재 재생/편집 시간을 초 단위로 이동합니다.",
            "inputSchema": {
                "type": "object",
                "properties": { "time": { "type": "number" } },
                "required": ["time"]
            }
        },
        {
            "name": "select_bone",
            "description": "이름 또는 인덱스로 하나 이상의 본을 선택합니다(bone 단일, bones 배열 다중, add 추가).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "bone": {},
                    "bones": { "type": "array", "items": {"oneOf":[{"type":"string"},{"type":"integer","minimum":0}]} },
                    "add": { "type": "boolean" }
                }
            }
        },
        {
            "name": "get_bone_pose",
            "description": "본의 로컬 T/R/S와 월드 좌표를 조회합니다.",
            "inputSchema": { "type": "object", "properties": { "bone": {} } }
        },
        {
            "name": "set_bone_pose",
            "description": "현재 활성 레이어에 본의 로컬 위치·회전(deg 또는 quat)·스케일 키를 찍습니다. rotate_by_deg는 지금 회전에 더하는 상대 회전이며, space가 character면 캐릭터가 보는 방향 기준으로 x+ 앞으로 숙임, y+ 왼쪽으로 돎, z+ 오른쪽으로 기욺입니다(world, local도 가능). move_by_world는 지금 위치에서 월드 기준으로 옮길 거리(m)입니다. from을 주면 rotate_by_deg와 move_by_world가 지금 자세가 아니라 그 자세에서 잰 값이 됩니다(start: 클립의 0초 자세, rest: 모델의 기준 자세). 같은 값을 두 번 넣어도 더 가지 않으니, 자세를 순서대로 잡는 동작(네발 동물, 쓰러지기, 앉기)은 from:\"start\"와 space:\"character\"로 키마다 \"처음 자세에서 몇 도\"를 적으세요. apply_limits(기본은 화면의 관절 제한 스위치, 처음엔 켜짐)가 켜져 있으면 실제 몸으로 안 되는 쪽으로는 돌지 않습니다: 무릎·팔꿈치는 반대로 5도까지만, 굽힘은 무릎 150도·팔꿈치 160도까지, 목·허리·어깨·고관절·발목·손가락은 사람 범위까지, 손목과 쇄골도 방향별로 제한합니다. get_joint_limit으로 확인하세요. 본에 직접 넣은 관절 각도 제한이 늘 먼저이고, 이미 범위를 넘은 자세는 그대로 두고 더 나빠지지만 않게 합니다. 막혔으면 답의 clamped에 [{bone, reason, limit_deg(멈춘 각도), attempted_deg(돌리려던 각도)}]가 들어 있습니다. 로봇이나 괴물처럼 일부러 반대로 꺾을 때는 apply_limits:false로 쓰세요.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "from": { "type": "string", "enum": ["start", "rest"] },
                    "bone": {},
                    "time": { "type": "number" },
                    "translation": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 },
                    "rotation_deg": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 },
                    "rotation_quat": { "type": "array", "items": { "type": "number" }, "minItems": 4, "maxItems": 4 },
                    "rotate_by_deg": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 },
                    "space": { "type": "string", "enum": ["local", "world", "character"] },
                    "move_by_world": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 },
                    "scale": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 },
                    "apply_limits": { "type": "boolean" }
                },
                "required": ["bone"]
            }
        },
        {
            "name": "pose_upper_body",
            "description": "한 시각에 척추와 고개, 양팔, 양손 파지를 맞춰 한 번에 키를 찍습니다. 팔 위치는 target_world, shoulder_offset(오른쪽·위·앞 m), angles 중 하나를 줍니다. 결과의 miss_m, clamped, warnings를 확인하세요. animation_guide의 upper_body 참고.",
            "inputSchema": {"type":"object","properties":{
                "time":{"type":"number"},"from":{"type":"string","enum":["current","start","rest"]},
                "apply_limits":{"type":"boolean"},"auto_twist":{"type":"boolean","default":false},
                "spine":{"type":"object","properties":{"turn_deg":{"type":"number"},"lean_deg":{"type":"number"},"tilt_deg":{"type":"number"},"c_curve_deg":{"type":"number"}}},
                "head":{"type":"object","properties":{"look_at_world":xyz,"look_dir":xyz,"turn_deg":{"type":"number"},"pitch_deg":{"type":"number"},"tilt_deg":{"type":"number"},"stabilize":{"type":"number","minimum":0,"maximum":1}}},
                "right_arm":arm,"left_arm":arm,
                "two_hand_grip":{"type":"object","properties":{"enabled":{"type":"boolean"},"along_m":{"type":"number"},"offset":xyz,"align_rotation":{"type":"boolean","default":true},"elbow_flare":{"type":"number"}}}
            }}
        },
        {
            "name":"analyze_upper_body",
            "description":"상체 각도와 양손 간격을 읽습니다. two_handed를 생략하면 검사 시작 자세에서 손에 든 무기 축과 보조 손의 거리가 8cm 이내이거나, 축까지 20cm 이내이면서 양손 간격이 35cm 이내일 때 양손 파지로 봅니다. 쇄골 고정·역꺾임, 팔꿈치 잠김, 손목 꼬임, 몸통 관통, 파지 이탈을 진단합니다. time은 단일 자세, 생략하면 구간 전체와 최대 거상 시각을 봅니다. issues는 종류와 부위별 최악 프레임, affected_frames와 time_range를 보여 줍니다. 읽기 전용입니다.",
            "inputSchema":{"type":"object","properties":{"time":{"type":"number"},"start_time":{"type":"number"},"end_time":{"type":"number"},"two_handed":{"type":"boolean"},"grip_window":style_schema()["properties"]["grip_window"]}}
        },
        {
            "name":"polish_upper_body",
            "description":"상체를 다듬어 UpperBody Polish 덮어쓰기 레이어를 만들거나 같은 이름의 레이어를 교체합니다. 손과 무기 방향을 유지하도록 풀고 before_score, after_score, max_hand_shift_m, clamped와 안전하게 고치지 못해 원본을 유지한 skipped_arms를 돌려줍니다. 변경이 없으면 기존 레이어를 보존합니다.",
            "inputSchema":{"type":"object","properties":{
                "clavicle_rhythm":{"type":"boolean","default":true},"clavicle_strength":{"type":"number","default":1},
                "wrist_relief":{"type":"boolean","default":true},"max_wrist_roll_deg":{"type":"number","default":55},
                "soften_elbow_lock":{"type":"boolean","default":true},"min_elbow_bend_deg":{"type":"number","default":6},
                "spine_distribution":{"type":"boolean","default":false},"keep_two_hand_grip":{"type":"boolean","default":false},
                "auto_twist":{"type":"boolean","default":true},"apply_limits":{"type":"boolean"},"layer_name":{"type":"string"},
                "start_time":{"type":"number"},"end_time":{"type":"number"},"blend_sec":{"type":"number","default":0.08}
            }}
        },
        {
            "name": "solve_ik",
            "description": "팔에 auto_clavicle과 wrist_relief를 켜면 쇄골이 따라가고 손목 롤이 분산됩니다. elbow_flare(-1~1)로 팔꿈치를 벌립니다. 2-Bone 또는 FABRIK IK로 끝점 본을 목표 월드 좌표로 맞추고 키를 찍습니다. aim_prop_dir를 주면 그 본에 붙은 무기의 끝(자루→끝)이 그 월드 방향을 향하게 손목을 돌리고, keep_rotation은 손·발의 월드 방향을 풀기 전 그대로 두며, world_rotation_quat은 그 월드 방향을 직접 정합니다. 결과의 miss_distance(못 닿은 거리)와 end_bend_deg(손목·발목 꺾임)를 확인하세요.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "end_bone": {},
                    "target_world": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 },
                    "pole_world": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 },
                    "auto_clavicle":{"type":"boolean","default":false},
                    "wrist_relief":{"type":"boolean","default":false},
                    "elbow_flare":{"type":"number","minimum":-1,"maximum":1},
                    "aim_prop_dir": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 },
                    "keep_rotation": { "type": "boolean" },
                    "world_rotation_quat": { "type": "array", "items": { "type": "number" }, "minItems": 4, "maxItems": 4 },
                    "apply_limits": { "type": "boolean" },
                    "full_body_pull": { "type": "boolean" },
                    "body_pull_strength": { "type": "number" },
                    "time": { "type": "number" }
                },
                "required": ["end_bone", "target_world"]
            }
        },
        {
            "name": "add_layer",
            "description": "비파괴 보정 레이어(additive 또는 override)를 추가하고 활성화합니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": { "type": "string" },
                    "mode": { "type": "string", "enum": ["additive", "override"] }
                }
            }
        },
        {
            "name": "set_layer_weight",
            "description": "레이어 가중치(0..1) 및 활성화 여부를 설정합니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "layer_index": { "type": "integer" },
                    "weight": { "type": "number" },
                    "enabled": { "type": "boolean" }
                },
                "required": ["layer_index"]
            }
        },
        {
            "name": "select_layer",
            "description": "키를 찍고 읽을 레이어를 고릅니다. layer는 번호, 이름, 또는 \"base\"(생략·null도 같음)로 기본 클립입니다. bake_spring_physics·bake_constraints·add_layer 뒤에는 새 레이어가 골라져 있으므로, 원래 키를 list_keys로 보거나 고치기 전에 \"base\"로 돌리세요. 고르기만 하며 되돌리기 단계를 만들지 않습니다.",
            "inputSchema": {
                "type": "object",
                "properties": { "layer": { "description": "레이어 번호(정수), 이름(문자열), \"base\" 또는 null" } }
            }
        },
        {
            "name": "delete_layer",
            "description": "활성 클립의 레이어 하나를 지웁니다. undo로 되돌릴 수 있습니다.",
            "inputSchema": {
                "type": "object",
                "properties": { "layer_index": { "type": "integer" } },
                "required": ["layer_index"]
            }
        },
        {
            "name": "delete_keys",
            "description": "활성 레이어(없으면 기본 클립)에서 start_time~end_time 구간의 키, 또는 time 한 시각의 키를 지웁니다. bones를 안 주면 모든 본입니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "bones": { "type": "array", "items": {"oneOf":[{"type":"string"},{"type":"integer","minimum":0}]} },
                    "time": { "type": "number" },
                    "start_time": { "type": "number" },
                    "end_time": { "type": "number" }
                }
            }
        },
        {
            "name": "reduce_keys",
            "description": "빼도 움직임이 허용 오차 안에서 같은 키를 지워 활성 레이어(없으면 기본 클립)를 손보기 쉽게 만듭니다. 오차 기본값은 0.001m, 0.5도입니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "bones": { "type": "array", "items": {"oneOf":[{"type":"string"},{"type":"integer","minimum":0}]} },
                    "position_tolerance": { "type": "number" },
                    "rotation_tolerance_deg": { "type": "number" }
                }
            }
        },
        {
            "name": "extract_root_motion",
            "description": "골반의 수평 이동을 루트 본(이름이 root인 본, 없으면 맨 위 본)으로 옮깁니다(보이는 자세는 그대로). Unreal의 Enable Root Motion처럼 게임이 루트로 캐릭터를 옮길 때 씁니다.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "bake_layers",
            "description": "레이어 스택을 Base 클립으로 베이크합니다.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "pin_bone_range",
            "description": "지정 시간 구간 동안 손·발 본의 월드 좌표를 IK로 고정(Pin)해 미끄러짐을 없앱니다. lock_rotation은 방향까지 고정합니다(몸을 돌려도 발바닥이 따라 돌지 않게).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "bone": {},
                    "start_time": { "type": "number" },
                    "end_time": { "type": "number" },
                    "blend_time": { "type": "number" },
                    "lock_rotation": { "type": "boolean" }
                },
                "required": ["bone", "start_time", "end_time"]
            }
        },
        {
            "name": "snap_to_floor",
            "description": "선택 본을 바닥 높이(기본 y=0)로 스냅합니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "bone": {},
                    "floor_y": { "type": "number" }
                },
                "required": ["bone"]
            }
        },
        {
            "name": "align_bone",
            "description": "손목 등 자식 본의 축을 부모 방향과 일직선으로 정렬합니다.",
            "inputSchema": {
                "type": "object",
                "properties": { "bone": {}, "apply_limits": { "type": "boolean" } },
                "required": ["bone"]
            }
        },
        {
            "name": "mirror_pose",
            "description": "현재 포즈를 좌우 반전합니다.",
            "inputSchema": { "type": "object", "properties": {
                    "apply_limits": { "type": "boolean" }
                } }
        },
        {
            "name": "smooth_range",
            "description": "지정 구간의 본 회전·위치를 회전 벡터 공간에서 스무딩합니다. radius_frames는 앞뒤로 섞을 프레임 수입니다(생략하면 1/15초. 30FPS 2, 60FPS 4).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "bone": {},
                    "start_time": { "type": "number" },
                    "end_time": { "type": "number" },
                    "radius_frames": { "type": "integer" },
                    "strength": { "type": "number" }
                },
                "required": ["bone", "start_time", "end_time"]
            }
        },
        {
            "name": "fix_flips",
            "description": "쿼터니언 부호 플립을 자동 정리합니다.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "set_auto_fix",
            "description": "활성 클립의 자동 보정을 켜고 끄거나 항목을 고릅니다. 켜면 원본 키는 그대로 두고 맨 위 '자동 보정' 덮어쓰기 레이어에만 회전 튐, 바닥 뚫림, 발 미끄러짐 보정을 넣고, 그 뒤 MCP로 고칠 때마다 다시 계산합니다. 끄면 레이어가 사라져 원래 동작이 그대로 나옵니다. 몸 뚫림은 fix_self_collision을 직접 켜야 인식한 팔다리에 적용됩니다. enabled를 켜면 전문가 모드에서도 계산합니다. 처음 값은 꺼짐이고 프로젝트에 저장됩니다. detach: true면 지금 레이어를 직접 고칠 수 있는 일반 레이어('자동 보정 (편집용)')로 떼어 내고 자동 보정을 끕니다. 답의 summary에 고친 것(예: '바닥 뚫림 5프레임, 발 미끄러짐 2곳')이 나옵니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "enabled": { "type": "boolean" },
                    "fix_flips": { "type": "boolean" },
                    "fix_floor": { "type": "boolean" },
                    "fix_foot_slide": { "type": "boolean" },
                    "fix_self_collision": { "type": "boolean" },
                    "floor_y": { "type": "number", "description": "바닥 높이(m). 기본 0" },
                    "detach": { "type": "boolean" }
                }
            }
        },
        {
            "name": "get_auto_fix",
            "description": "활성 클립의 자동 보정 설정(config)과 '자동 보정' 레이어가 있는지(layer_present)를 돌려줍니다.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "trim_clip",
            "description": "활성 클립을 [start_time, end_time] 구간으로 자릅니다. 레이어와 마커도 함께 잘립니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "start_time": { "type": "number" },
                    "end_time": { "type": "number" }
                },
                "required": ["start_time", "end_time"]
            }
        },
        {
            "name": "edit_curves",
            "description": "보간(smooth, linear, step), 키 기울기(auto, flat, linear, step), 이징(set_key_ease의 preset)을 한 번에 바꿉니다. bones와 times(초)를 생략하면 모든 본과 키, all_layers=true면 바탕과 모든 일반 레이어에 적용합니다. 자동 보정은 제외합니다.",
            "inputSchema": { "type": "object", "properties": {
                "kind": {"type": "string", "enum": ["interpolation", "tangent", "ease"]},
                "mode": {"type": "string"}, "all_layers": {"type": "boolean"},
                "bones": {"type": "array", "items": {"type": ["string", "integer"]}},
                "times": {"type": "array", "items": {"type": "number"}}
            }, "required": ["kind", "mode"] }
        },
        {
            "name": "isolate_items",
            "description": "레이어 또는 제약을 하나만 켜거나 전체를 끄고, 처음 상태로 복원합니다. solo에는 0부터 시작하는 index가 필요합니다. 바탕은 유지합니다.",
            "inputSchema": { "type": "object", "properties": {
                "group": {"type": "string", "enum": ["layers", "constraints"]},
                "action": {"type": "string", "enum": ["solo", "bypass", "restore"]},
                "index": {"type": "integer", "minimum": 0}
            }, "required": ["group", "action"] }
        },
        {
            "name": "set_interpolation",
            "description": "활성 클립(활성 레이어가 있으면 그 레이어)의 키 사이 보간을 정합니다. 재생과 glTF/FBX 내보내기에 반영되고 프로젝트에 저장됩니다. smooth: 처음·끝·방향이 바뀌는 키에서 감속하는 부드러운 곡선(넘침 없음), linear: 일정 속도 직선, step: 다음 키까지 값 유지(블로킹). looping: true면 반복 클립(걷기·달리기 등)으로 보고 smooth 곡선이 끝에서 처음으로 이어질 때 멈추지 않고 같은 속도로 넘어갑니다(make_seamless_loop이 자동으로 켬). 둘 중 하나만 줘도 됩니다. 현재 값은 get_scene_info의 clips[].interpolation, clips[].looping에 있습니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "mode": { "type": "string", "enum": ["smooth", "linear", "step"] },
                    "looping": { "type": "boolean" }
                }
            }
        },
        {
            "name": "list_keys",
            "description": "활성 클립(활성 레이어가 있으면 그 레이어)의 본별 키 시간과 키 종류(key, breakdown, extreme)를 돌려줍니다. bones로 본 이름이나 본 인덱스 목록을 주면 그 본만 봅니다. 이름이 같은 본이 둘 있으면 뒤의 본은 \"이름#인덱스\"로 나오니, 그 본만 보려면 인덱스를 주세요. 키 종류는 재생에 영향이 없고, 동작의 주 포즈(key), 사이 포즈(breakdown), 가장 멀리 간 지점(extreme)을 구분해 읽기 쉽게 합니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "bones": { "type": "array", "items": { "type": ["string", "integer"] } }
                }
            }
        },
        {
            "name": "set_key_kind",
            "description": "time(초)에 있는 키의 종류를 정합니다. bones를 생략하면 그 시간에 키가 있는 모든 본에 적용합니다. key: 보통 키, breakdown: 두 주 포즈 사이 모양을 잡는 사이 키, extreme: 점프 꼭대기나 휘두름 끝처럼 가장 멀리 간 지점. 재생과 내보내기는 바뀌지 않고, 타임라인 색과 list_keys에 보이며 프로젝트에 저장됩니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "time": { "type": "number" },
                    "kind": { "type": "string", "enum": ["key", "breakdown", "extreme"] },
                    "bones": { "type": "array", "items": { "type": ["string", "integer"] } }
                },
                "required": ["time", "kind"]
            }
        },
        {
            "name": "retime_segments",
            "description": "구간별 배속(start, end, speed)을 적용합니다. 레이어와 마커도 함께 옮겨집니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "segments": { "type": "array", "items": { "type": "object" } }
                },
                "required": ["segments"]
            }
        },
        {
            "name": "check_loop",
            "description": "클립 시작과 끝 포즈의 연속성(위치/회전 오차)을 검사합니다(레이어를 모두 합친 결과).",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "make_seamless_loop",
            "description": "클립 마지막 구간을 시작 포즈로 부드럽게 블렌딩해 루프 오차를 제거하고, 클립을 반복 클립(looping)으로 표시합니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "blend_time": { "type": "number" }
                }
            }
        },
        {
            "name": "make_in_place",
            "description": "골반/루트의 수평 이동(X/Z, 선택 시 Y)을 첫 프레임 위치로 고정해 제자리 모션으로 만듭니다. keep_sway:true면 앞으로 나아간 만큼만 빼고 걸을 때 골반이 좌우·앞뒤로 흔들리는 움직임은 남깁니다(걷기·달리기에 자연스러움). 결과의 removed_speed_m_s가 게임에서 캐릭터를 움직일 속도입니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "lock_y": { "type": "boolean" },
                    "keep_sway": { "type": "boolean" }
                }
            }
        },
        {
            "name": "undo",
            "description": "마지막 편집 작업을 실행 취소합니다.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "redo",
            "description": "취소한 편집 작업을 다시 실행합니다.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "capture_viewport",
            "description": "현재 포즈를 PNG로 찍습니다. clip을 주면 선택과 되돌리기 기록을 유지하고 그 번호의 클립을 촬영합니다. path를 주면 파일로 저장하고, 안 주면 그림을 답에 바로 담습니다. path가 .gif로 끝나면 멈춘 그림 대신 움직이는 GIF를 저장합니다: times를 안 주면 촬영할 클립 전체를 fps(기본 15, GIF는 최대 50)로, 주면 그 시각들을 준 간격대로 재생합니다. 사람이 움직임을 직접 보게 하려면 이것을 쓰세요. times를 주면 그 시간들을 한 장의 비교 시트(왼쪽 위부터 행 순서)로 찍으니 여러 번 부르지 말고 한 번에 찍으세요. view는 캐릭터가 보는 방향 기준 카메라이며 yaw보다 우선합니다(top은 위에서, 그림 위쪽이 캐릭터 앞). view는 프레임마다 캐릭터를 따라 돌므로, 돌아서는 동작은 fixed_view:true로 0초 방향에 카메라를 고정해야 도는 것이 보입니다. 직접 정하려면 yaw_deg(0은 +Z쪽에서, 90은 +X쪽에서 봄)와 pitch_deg(위에서 내려다보는 각, 90이 바로 위)를 쓰세요. yaw, pitch는 같은 값의 라디안입니다. 손이나 발을 자세히 보려면 focus에 본 이름을 주세요(focus_radius는 보일 반경 m, 기본 0.3). width, height는 시트 한 칸의 크기입니다. 정지 그림 한 장으로 움직임을 읽으려면: trail에 본 이름이나 \"tip\"·\"butt\"(쥔 무기의 양 끝)를 주면 그 점이 지나는 길이 그려지고 프레임마다 눈금이 찍힙니다(눈금 간격이 넓으면 빠른 구간, 긴 눈금은 5프레임마다, 흐린 쪽이 시작). silhouette:true는 밝은 배경에 캐릭터를 까맣게 칠해 자세가 윤곽만으로 읽히는지 보여 줍니다(bones:false와 함께 쓰세요). trail_range [시작, 끝]으로 구간을 좁힙니다. ghosts에 시각들을 주면 그 순간의 뼈대와 무기가 옅게 겹쳐 그려집니다. target {distance, angle, height:[최저,최고], radius}는 적이 서 있는 자리를 빨간 기둥으로 세웁니다(시작 위치에서 m, 오른쪽 +도, 뒤는 180). 결과의 legend가 색의 뜻입니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "clip": { "type": "integer", "minimum":0, "description":"선택과 되돌리기 기록을 유지하고 촬영할 클립 번호입니다. times를 생략한 한 장은 0초입니다." },
                    "times": { "type": "array", "items": { "type": "number" } },
                    "view": { "type": "string", "enum": ["front", "back", "left", "right", "three_quarter", "top"] },
                    "fixed_view": { "type": "boolean" },
                    "yaw_deg": { "type": "number" },
                    "pitch_deg": { "type": "number" },
                    "yaw": { "type": "number" },
                    "pitch": { "type": "number" },
                    "focus": {},
                    "focus_radius": { "type": "number" },
                    "bones": { "type": "boolean" },
                    "silhouette": { "type": "boolean" },
                    "trail": { "type": "array", "items": { "type": "string" } },
                    "trail_range": { "type": "array", "items": { "type": "number" }, "minItems": 2, "maxItems": 2 },
                    "ghosts": { "type": "array", "items": { "type": "number" } },
                    "target": { "type": "object" },
                    "width": { "type": "integer" },
                    "height": { "type": "integer" },
                    "fps": { "type": "number" }
                }
            }
        },
        {
            "name": "submit_production_intent",
            "description": "활성 클립의 제작 의도를 양식에 맞게 제출하고 동작 스타일을 함께 잠급니다. 키를 만들기 전에 새 클립(new_clip)에서 부르세요. 무기가 있으면 attach_prop을 먼저 합니다. 접수한 뒤에 만든 동작만 내보낼 수 있고, 다시 연 프로젝트와 복사한 클립은 다시 접수한 뒤 고쳐야 합니다. 같은 클립에 다시 제출할 때는 타격·발사·속도·목표를 줄일 수 없습니다. 공격 이름(Atk_, Slash 등)을 회피·피격·몸짓으로 낮추거나, 이름·뼈대·무기와 맞지 않는 의도는 받지 않습니다. 조준 대기·장전·사격·소환처럼 직접 때리지 않는 공격은 ranged, setup, special과 이유로 제출합니다. WeaponTrace 같은 타격 마커가 있으면 이 셋으로 낼 수 없습니다. Atk_Charge_Loop처럼 피해가 없는 돌진·준비 반복은 setup, loop:true와 이유로 냅니다. Atk_PowerUp·Buff·Roar·Enrage처럼 강화만 하는 동작은 마커 없이 setup, loop:false로 냅니다. 손 아래 weapon_r·weapon_l 본의 내장 무기는 그쪽 손(right·left)으로, 팔이나 몸에 달린 barrel·turret 같은 총은 none으로 적고 shots에 fire를 냅니다. 그런 모델의 BurstPin 같은 Burst 이름은 사격입니다. 한 자세만 담은 1~3프레임 클립은 static_pose, 부속만 움직이는 클립은 accessory_only로 냅니다. 다리가 없는 몬스터는 style.rig를 nonhuman으로 적습니다.",
            "inputSchema": {
                "type": "object",
                "additionalProperties": false,
                "required": ["purpose", "attack_type", "loop", "style"],
                "properties": {
                    "purpose": { "type": "string", "description": "누가 왜 무엇을 하는지 10자 이상의 문장. 예: 앞에 선 기사의 목을 노려 오른쪽에서 크게 벤다" },
                    "attack_type": { "type": "string", "enum": crate::session::ATTACK_TYPES.iter().map(|c| c.0).collect::<Vec<_>>(), "description": "slash 날로 베기, thrust 끝으로 찌르기(다족형은 침·뿔·다리 본을 타격마다 strike_bone에 적음, 그 밖의 비사람형은 안 됨), strike 맨손·발·몸통·물기·발톱·둔기, ranged 사격·투척(shots 필수), setup 쏘거나 때리지 않는 예고·조준 대기·장전·마무리, special 소환·분사, none 공격 아님" },
                    "loop": { "type": "boolean", "description": "반복해서 재생할 동작인가. style.loop_required와 같아야 하며, 생략하면 그 값이 자동으로 들어갑니다. true면 접수할 때 클립의 반복 재생도 켜져 저장됩니다." },
                    "hits": { "type": "array", "description": "slash, thrust, strike에 필수. 때리는 순간마다 하나씩 시각 순서로 적습니다. 연타와 사격 뒤 총검은 모든 타격을 적으세요. 타임라인에 WeaponTrace, HitBox, Hit_1 같은 타격 마커가 있으면 마커마다 하나씩 있어야 합니다.", "items": { "type": "object", "properties": {
                        "time_s": { "type": "number", "description": "처음 닿을 시각(초). 앞뒤 0.1초 안에 닿아야 합니다." },
                        "type": { "type": "string", "enum": ["slash", "thrust", "strike"], "description": "생략하면 attack_type" },
                        "target": { "type": "object", "description": "생략하면 style.target" },
                        "strike_bone": { "type": "string", "description": "때리는 본 이름 또는 prop_tip. strike와 다족형의 thrust에 씁니다. 다족형의 thrust는 타격마다 꼭 적습니다" }, "min_speed_mps": { "type": "number" }, "direction": { "type": "string" },
                        "weapon_end": { "type": "string", "enum": ["tip", "butt"], "description": "prop_tip으로 때릴 때 먼저 닿을 쪽. 생략하면 tip, 자루나 개머리판이면 butt. 날 있는 무기는 butt일 때만 strike로 받고, 손보다 뒤쪽이 먼저 닿아야 합니다. 날 쪽은 무기 메시에서 읽으므로 tip_end를 뒤집어도 바뀌지 않고, 서로 다르면 막습니다." },
                        "simultaneous_both": { "type": "boolean", "description": "strike에서 양손이나 양발이 마커 하나 안에서 함께 때릴 때 true. 두 쪽 모두 자기 목표에 정한 속도로 닿아야 하고, 닿는 시각 차이는 0.05초까지입니다." },
                        "other_bone": { "type": "string", "description": "simultaneous_both일 때 반대쪽 본. 생략하면 strike_bone의 좌우 짝" },
                        "other_target": { "type": "object", "description": "simultaneous_both일 때 반대쪽이 닿을 목표. 생략하면 target을 좌우로 뒤집은 자리" } } } },
                    "shots": { "type": "array", "description": "쏘거나 던지는 순간의 time_s와 겨눈 target. ranged와, 사격과 근접 타격을 함께 하는 공격에 필수입니다. 그 순간 총구의 앞쪽이 목표에서 15도 안을 향해야 합니다. Fire, Throw 같은 발사 마커가 있으면 맨손이나 special이어도 마커마다 하나씩, 마커와 같은 시각(2프레임 안)에 적습니다.", "items": { "type": "object", "properties": {
                        "time_s": { "type": "number" }, "target": { "type": "object" },
                        "type": { "type": "string", "enum": ["fire", "throw"], "description": "생략하면 fire(든 무기로 쏨). 손으로 던지면 throw" },
                        "bone": { "type": "string", "description": "throw에 필수. 던지는 손의 본" } } } },
                    "effect": { "type": "string", "enum": crate::session::EFFECTS.iter().map(|c| c.0).collect::<Vec<_>>(), "description": "special의 효과 종류. BloodSpear처럼 이름에 무기가 있지만 손으로 때리지 않는 공격과, SprayShot처럼 총알 없이 뿌리는 공격(ground나 spray)에 필수이며, 효과가 나오는 시각에 GroundSpike나 Burst 같은 마커가 있어야 합니다. Fire, Throw는 효과로 세지 않습니다." },
                    "static_pose": { "type": "boolean", "description": "Death_Pose처럼 이름이 Pose로 끝나는 1~3프레임 정지 자세일 때 true. attack_type none, loop false만 됩니다. 기준 자세에서 실제로 바꾼 자세인지와 바닥 관통을 봅니다." },
                    "accessory_only": { "type": "boolean", "description": "몸은 그대로 두고 등불·밸브 같은 부속만 움직이는 클립(덧씌우는 동작)일 때 true. attack_type은 none이나 special, target_bones 필수. nonhuman에는 쓸 수 없습니다. 적지 않은 본이 0.1° 넘게 움직이면 불합격입니다." },
                    "additive": { "type": "boolean", "description": "accessory_only와 같은 뜻. 둘 중 하나만 적으세요." },
                    "target_bones": { "type": "array", "items": { "type": "string" }, "description": "accessory_only에서 움직이는 부속 본. 몸통·머리·팔다리 본은 받지 않습니다." },
                    "min_turn_deg": { "type": "number", "minimum": 5, "maximum": 36000, "description": "accessory_only에서 부속마다 돌아야 하는 누적 각도(도). 생략하면 5, 밸브 한 바퀴면 360" },
                    "change_reason": { "type": "string", "description": "같은 클립에 조건을 바꿔 다시 제출할 때 필수(10자 이상)" },
                    "reason": { "type": "string", "description": "ranged, setup, special이거나, 대기·이동·Loop 동작을 반복하지 않게 만들 때 필수(10자 이상)" },
                    "style": style_schema()
                }
            }
        },
        {
            "name": "run_production_checks",
            "description": "제출한 의도에 맞는 검사를 한 번에 모두 실행합니다. 공통 검사(동작 완성 판정, 신체 한계, 연속성, 상체, 관절 속도, 장르, 품질 점수)에 더해 반복 동작은 이음매를, 공격은 타격마다 접촉과 속도를 봅니다. 불합격이면 실측값, 기준, 프레임과 다시 만들 방법을 알려 줍니다. 통과한 상태 그대로만 내보낼 수 있고, 키 하나라도 바뀌면 다시 검사해야 합니다. clips를 생략하면 활성 클립만 봅니다.",
            "inputSchema": { "type": "object", "additionalProperties": false, "properties": { "clips": { "type": "array", "items": {"oneOf":[{"type":"string"},{"type":"integer","minimum":0}]} } } }
        },
        {
            "name": "get_production_status",
            "description": "모든 클립의 내보내기 가능 여부를 조회합니다(읽기 전용). no_intent 의도 없음, unverified 접수 기록이 없거나 잴 수 없음, not_checked 검사 안 함 또는 통과 뒤 바뀜, failed 불합격, passed 통과.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "export_glb",
            "description": "현재 모델과 애니메이션(레이어를 합친 결과)을 GLB 파일로 내보냅니다. clips에 번호나 이름을 주면 그 클립만, 안 주면 열려 있는 클립이 모두 들어갑니다. 결과의 clips가 파일에 든 클립입니다. run_production_checks를 통과한 클립만 내보냅니다. 하나라도 통과하지 못하면 아무 파일도 만들지 않습니다.",
            "inputSchema": {
                "type": "object",
                "properties": { "path": { "type": "string" }, "clips": { "type": "array", "items": {"oneOf":[{"type":"string"},{"type":"integer","minimum":0}]} } },
                "required": ["path"]
            }
        },
        {
            "name": "export_fbx",
            "description": "UE/Unity 프리셋 FBX 파일로 내보냅니다. Blender 설치 없이 AnimStudio 자체적으로 FBX 7.4 바이너리를 내보냅니다(보통 1초 안). 메시·재질·본·동작과 함께 모프 타겟(블렌드셰이프)과 그 키(DeformPercent)도 들어갑니다. clips에 번호나 이름을 주면 그 클립만, 안 주면 열려 있는 클립이 모두 들어갑니다. 결과의 clips가 파일에 든 클립이니, 시킨 것만 들었는지 확인하세요. run_production_checks를 통과한 클립만 내보냅니다. 하나라도 통과하지 못하면 아무 파일도 만들지 않습니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "dqs_bake": { "type": "boolean", "default": false, "description": "FBX 전용. 기존 보조 본에 비틀림과 두께 보정을 굽습니다. volume_bones_per_clip은 클립별 두께 보정 본 수입니다." },
                    "clips": { "type": "array", "items": {"oneOf":[{"type":"string"},{"type":"integer","minimum":0}]} },
                    "preset": { "type": "string", "enum": ["unreal", "unity"] }
                },
                "required": ["path"]
            }
        },
        {
            "name": "list_presets",
            "description": "내부 프리셋 라이브러리에 저장된 메시·애니메이션 프리셋 목록을 조회합니다.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "save_mesh_preset",
            "description": "현재 캐릭터 메시(애니메이션 제외)를 내부 프리셋 라이브러리에 저장합니다.",
            "inputSchema": {
                "type": "object",
                "properties": { "name": { "type": "string" } }
            }
        },
        {
            "name": "save_anim_preset",
            "description": "현재 활성 애니메이션 클립(메시 제외)을 내부 프리셋 라이브러리에 저장합니다.",
            "inputSchema": {
                "type": "object",
                "properties": { "name": { "type": "string" } }
            }
        },
        {
            "name": "apply_anim_preset",
            "description": "저장된 애니메이션 프리셋을 현재 캐릭터에 적용합니다(스켈레톤이 다르면 자동 리타게팅, stitch=true 시 크로스페이드 이어붙이기).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": { "type": "string" },
                    "stitch": { "type": "boolean" },
                    "stitch_at_time": { "type": "number" },
                    "crossfade_sec": { "type": "number" },
                    "align_root_xz": { "type": "boolean" },
                    "align_root_yaw": { "type": "boolean" }
                },
                "required": ["id"]
            }
        },
        {
            "name": "auto_foot_lock",
            "description": "활성 클립의 발 접지 구간을 자동 탐지하고 2-Bone IK로 일괄 고정(Foot-Lock)합니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "floor_y": { "type": "number" },
                    "height_threshold": { "type": "number" },
                    "speed_threshold": { "type": "number" },
                    "min_duration": { "type": "number" },
                    "blend_time": { "type": "number" }
                }
            }
        },
        {
            "name": "retarget_anim",
            "description": "외부 FBX/GLB/BVH 애니메이션을 불러와 현재 캐릭터 스켈레톤에 자동 매핑·리타게팅합니다. flat_feet:true는 굽 높은 신발로 만든 원본처럼 뒤꿈치를 든 채 선 동작을 발바닥이 붙게 옮깁니다. ik_blend(0..1)를 주면 체형 비율이 달라도 손·발 목표 위치를 IK로 보정합니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "scale_root_translation": { "type": "boolean" },
                    "preserve_target_bone_lengths": { "type": "boolean" },
                    "root_scale_override": { "type": "number" },
                    "flat_feet": { "type": "boolean" },
                    "ik_blend": { "type": "number" }
                },
                "required": ["path"]
            }
        },
        {
            "name": "select_clip",
            "description": "활성 클립을 인덱스로 바꿉니다. 편집·내보내기 대상이 바뀝니다.",
            "inputSchema": {
                "type": "object",
                "properties": { "index": { "type": "integer" } },
                "required": ["index"]
            }
        },
        {
            "name": "delete_clip",
            "description": "클립 하나를 목록에서 지웁니다. 뒤 번호가 하나씩 당겨지며, AnimStudio 창이 열려 있으면 undo로 되돌릴 수 있지만, 창 없이 작업할 때는 못 되돌립니다. 잘못 불러온 클립이나 시험 삼아 만든 클립을 치울 때 씁니다.",
            "inputSchema": {
                "type": "object",
                "properties": { "index": { "type": "integer" } },
                "required": ["index"]
            }
        },
        {
            "name": "duplicate_clip",
            "description": "클립(기본: 활성 클립)을 복제해 새 활성 클립으로 만듭니다.",
            "inputSchema": {
                "type": "object",
                "properties": { "index": { "type": "integer" }, "name": { "type": "string" } }
            }
        },
        {
            "name": "rename_clip",
            "description": "클립(기본: 활성 클립) 이름을 바꿉니다. 내보낸 파일의 애니메이션 이름이 됩니다.",
            "inputSchema": {
                "type": "object",
                "properties": { "index": { "type": "integer" }, "name": { "type": "string" } },
                "required": ["name"]
            }
        },
        {
            "name": "sample_bone_curve",
            "description": "활성 클립에서 본(들)의 월드 위치와 로컬 회전을 구간 동안 한 번에 뽑습니다. step 기본값은 1프레임입니다. 답이 길어지니 include로 필요한 값만 받고(world_position, world_rotation_quat(x,y,z,w), local_rotation_deg 중), 흐름만 볼 때는 step을 0.1쯤으로 키우세요. 소품이 붙어 있으면 그중 무기(attach_prop 설명 참고)의 끝(tip)과 자루 끝(butt)의 월드 궤적도 prop에 담습니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "bone": {},
                    "bones": { "type": "array", "items": {"oneOf":[{"type":"string"},{"type":"integer","minimum":0}]} },
                    "start_time": { "type": "number" },
                    "end_time": { "type": "number" },
                    "step": { "type": "number" },
                    "include": { "type": "array", "items": { "type": "string", "enum": ["world_position", "world_rotation_quat", "local_rotation_deg"] } }
                }
            }
        },
        {
            "name": "copy_range",
            "description": "활성 클립의 start_time~end_time 구간을 복사해 insert_at 시간에 끼워 넣고, 뒤쪽을 그만큼 밉니다. blend_sec 동안 이어 붙입니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "start_time": { "type": "number" },
                    "end_time": { "type": "number" },
                    "insert_at": { "type": "number" },
                    "blend_sec": { "type": "number" }
                },
                "required": ["start_time", "end_time", "insert_at"]
            }
        },
        {
            "name": "compose_motion",
            "description": "plan.two_handed를 true 또는 {along_m,offset,slide,start_time,end_time,elbow_flare}로 주면 양손 파지를 마지막에 맞춥니다. 계획(plan)으로 전신 공격 동작을 만듭니다. rhythm에 kind와 hit_time을 주면 타격 박자를 조절합니다. coupled_grip을 함께 켜면 오른손 무기에 맞게 팔꿈치와 손목을 같이 풉니다. 생략 시 기존 방식이며 그때의 손목 보완은 stabilize_wrist로 조절합니다. 자세·발 디딤·타이밍만 정하면 곡선, 부위별 시간차, 관성, 발 접지, 착지 충격은 계산됩니다. base_clip(기본 활성 클립)의 start_time 자세에서 출발하고, 같은 name으로 다시 부르면 그 클립을 바꿉니다. 좌표는 시작 자세 기준 오른쪽/위/앞(m), 회전은 도(오른쪽으로 돌 때 +). 키는 [시간, 값...] 또는 [시간, \"start\"](시작 자세 값), [시간, \"end\"](끝 자세 값). 항목: duration, pelvis[t,오른쪽,위,앞] weight와 발이 정한 자리에 더하는 이동, weight[t,w] 체중(0 왼발~1 오른발), hips[t,회전,앞숙임,오른기울기], chest(같은 형식, 월드 기준), look[t,방위,고도], hand·offhand[t,오른쪽,위,앞] 어깨 기준 가슴 방향 좌표, weapon[t,방위,고도] 가슴 기준 방위, weapon_end(tip/butt) 때리는 쪽, cut_edge(auto 기본, outer 앞날 정베기, inner 반대날 역베기). auto는 외날의 칼등 타격을 경고하고 양날은 편한 날을 씁니다. report.start_pose의 blade_edge와 grip_edge_side, report.weapon_double_edged 및 실제 cut_edge_used를 확인하세요.  steps[{foot,lift,plant,to:[오른쪽,앞],turn,height,via:[오른쪽,앞]}] to는 그 발의 시작 위치 기준이거나 \"end\"(끝 자세 자리), via는 거쳐 갈 곳, pivots[{foot,from,until,turn}] 발 회전은 모두 시작 자세 기준 절대값, end{turn,move:[오른쪽,앞]} 끝날 때 몸이 돌아선 각도와 옮겨 간 거리(root_motion을 켜면 루트가 따라감), heft(무기 무게감 1=보통, 끌려오다 뻗어 나가는 정도), aim(\"chest\" 기본, \"front\"는 hand와 weapon을 시작 정면 기준으로 읽어 가슴이 돌아도 찌르는 선이 곧음, \"shoulder\"는 오른쪽 어깨를 기준으로 같은 정면을 사용), root_motion, overlap(겹침 1=보통), life(잔움직임 1=보통), body_limits(true 또는 check_body_limits의 limits와 같은 덮어쓰기. 켜면 허리가 감기는 만큼만 골반이 앞서고 나머지는 골반이 가슴을 따라 돌며, 발목이 꺾이는 만큼만 발바닥이 붙고 뒤꿈치가 들리며, 골반이 확 튀어 옮겨 가는 구간은 완만하게 펴지고, 고개는 목 한계까지만 돕니다. 가슴·손·무기의 키와 박자는 그대로입니다. 엔진이 못 푼 자세는 warnings로, 남은 수치는 report.body의 out_of_range, too_sudden(확 튀는 구간 수, 0이 정상), sideways_drive_g로 돌아옵니다. 근력과 가속은 사람 기준이 아니라 넉넉한 기준(strength 8, friction 4)으로 봅니다), target(적이 서 있는 자리 {distance(시작 위치에서 m), angle(오른쪽 +도, 뒤는 180), height:[최저,최고], radius}. 주면 look에 [시간, \"target\"] 키를 쓸 수 있어 고개가 그쪽을 보고(그 시각에 가슴이 향한 쪽에서 가까운 어깨 너머로 돌아봄. 목이 도는 만큼만 돌므로 뒤쪽이면 chest·hips도 돌려야 보이고, 처음에 고개와 가슴이 보는 방향은 report.start_pose의 head_facing·chest_facing), 결과의 intent로 review_intent의 의도 되읽기가 함께 옵니다), strike(맞히려는 시각 또는 {time, window}. 시각 ±window초, 기본 0.1초). report.strike.contact는 이 구간에서 무기 끝 쪽 35%가 목표에 닿는지 프레임 사이까지 봅니다. any는 접촉, fast는 최고 속도 절반 이상으로 접촉한 경우입니다. any만 참이면 거리를 늘리기 전에 하체와 손의 출발 시점을 조정하세요. gap은 빠른 프레임에서 반올림한 거리입니다. report.elbow_peak에서 급격히 접히는 구간을 찾습니다. 처음이면 animation_guide의 combat을 읽고, 만든 뒤에는 review_attack과 review_intent로 확인하세요. 공격마다 디디는 발과 방향, 어디에서 힘을 받아낼지 먼저 정하세요. 이미 몸을 낮춘 시작 자세에서는 숙임과 무릎 굽힘을 덜 더합니다. 휘두르기는 당기는 동안 날을 맞추고 몸이 돌아가며 상대를 지난 뒤 팔꿈치를 접어 거둡니다. 찌르기는 목표 높이, 내딛는 발, 손과 무기 끝이 가는 선을 같이 봅니다. keep_clear는 몸과 겹치면 안 되는 물건(refine_motion과 같은 형식, 예: 방패)이며 몸, 무기, 팔다리의 겹침은 항상 검사해 경고로 알려 줍니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "base_clip": { "type": "integer" },
                    "plan": motion_plan,
                    "keep_clear": { "type": "array", "items": { "type": "object" } }
                },
                "required": ["plan"]
            }
        },
        {
            "name": "refine_motion",
            "description": "compose_motion의 계획 수치를 조금씩 바꿔 보며 자동으로 다듬습니다(키 개수와 순서는 그대로, 원래 값에서 멀어지면 감점, 의도 되읽기(intent)가 나빠지는 변화는 버림). 같은 name의 클립을 덮어쓰니 seed끼리 견주려면 plan.name을 바꾸세요. 품질 점수와 경고에 더해 목표를 줄 수 있습니다. hits: 판정마다 {from, until(초), distances(시작 위치에서 m), angles(오른쪽 +도, 기본 0), part(때리는 끝에서부터 무기의 몇 할이 판정인지), radius, thrust(찌르기면 true), height:[최저,최고]}. keep_clear: 무기가 닿으면 안 되는 물건 {bone, path, offset_translation, offset_rotation_deg, offset_scale}(예: 방패). seconds(기본 12, 최대 20), keep(의도 유지 강도, 기본 1), seed. hits를 생략하면 plan의 target과 strike에 지정한 반지름·높이·시간으로 hit_coverage를 계산합니다. 닿는 동안의 속도는 report.strike.contact에서 따로 확인합니다. 이미 맞춘 동작에서 접촉이 사라지거나 새로 팔꿈치가 튀는 후보는 버립니다. hits를 직접 줄 때는 시간과 거리를 compose_motion의 report.strike나 무기 궤적(sample_bone_curve의 prop)에서 읽어 맞추세요. 틀린 목표를 주면 점수는 올라도 동작이 망가집니다. 다듬은 plan과 hit_coverage, guard_gap을 돌려주니, 포즈를 capture_viewport로 확인하고 이상하면 계획을 고쳐 다시 부르세요.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "base_clip": { "type": "integer" },
                    "plan": motion_plan,
                    "hits": { "type": "array", "items": { "type": "object" } },
                    "keep_clear": { "type": "array", "items": { "type": "object" } },
                    "seconds": { "type": "number" },
                    "keep": { "type": "number" },
                    "seed": { "type": "integer" }
                },
                "required": ["plan"]
            }
        },
        {
            "name": "attack_profile",
            "description": "새 공격은 여기서 시작합니다. 선택한 시안의 adjustments에서 발 회전, 타격 가속, 목표에 내려칠 때 팔을 뻗고 힘을 받는 동작의 적용 여부를 봅니다. 목표가 없는 시안은 strike_phase에서 타격 박자, butt_clearance에서 뒷자루 경로 조정을 확인합니다. arrival은 표시 순간의 무기 위치, arm_load는 팔을 접고 펴거나 힘을 받는 구간, foot_arc와 late_pivot은 발을 옮기고 돌리는 경로를 다룹니다. 선택한 후보의 path에서 최종 궤적을 확인하세요. weapon_clashes는 닿은 뼈와 자루 위치(0 뒤, 1 앞)를 담습니다. 시작 클립과 오른손 무기가 있으면 체형과 쥐는 각도, 이미 숙인 정도에 맞춰 기본·좁은·넓은 보폭과 2.1초 이상에서는 뒷발을 당겨 전진하는 임시 동작을 만들고 경고와 경로를 비교합니다. target을 주면 목표를 유지하고 공격 방향과 보폭을 조절합니다. 끝쪽 중심선은 target_reached_at_speed, 실제 표면은 surface_reached와 surface_reached_at_speed, surface_contact의 first_offset_ms, first_part, first_side, closing_speed_m_s와 face.edge_fraction으로 확인하세요. 값이 비면 표면을 확인하지 못한 상태입니다. 합성 후 review_args를 그대로 review_attack에 보낼 수 있습니다. candidates의 경고, 무기 최저점과 관절 회전을 확인하고 선택된 plan에 새 이름을 주어 같은 base_clip에서 compose_motion에 넣으세요. 편집하지 않습니다. 사람형 오른손 밖에서는 plan이 null일 수 있습니다. strength 0은 원래 박자입니다. animation_guide의 combat을 먼저 보세요.",
            "inputSchema": {"type":"object","properties":{
                "kind":{"type":"string","enum":["sweep","thrust","impact"]},
                "duration":{"type":"number","minimum":1,"maximum":6},
                "hit_time":{"type":"number","description":"선택 사항. 시작부터 타격까지 걸리는 초입니다. 60fps에서 가장 가까운 프레임에 맞추고 타격 앞뒤로 각각 27프레임 이상 남깁니다. 생략하면 길이의 51%입니다. 예를 들어 2초에서 0.6초면 36f에 치고 회수에 84프레임을 씁니다."},
                "base_clip":{"type":"integer","minimum":0,"description":"첫 자세를 읽을 클립 번호입니다. 생략하면 활성 클립입니다."},
                "target":{"type":"object","description":"선택 사항. 시작 위치에서 적까지의 거리(m), 오른쪽으로 도는 각도, 높이 한 개 또는 [최저,최고], 반지름(m)입니다. 타격 전후 0.1초 안에 검사합니다.","required":["distance"],"properties":{"distance":{"type":"number"},"angle":{"type":"number"},"height":{"oneOf":[{"type":"number"},{"type":"array","items":{"type":"number"},"minItems":2,"maxItems":2}]},"radius":{"type":"number","minimum":0}}},
                "variant":{"type":"string","enum":["auto","balanced","compact","extended","advance"],"default":"auto","description":"auto가 보폭별로 비교합니다. 전체 2.1초 이상, 타격 전 54프레임과 후 45프레임 이상이면 뒷발을 미리 당기는 advance도 비교합니다. 한 걸음만 원하면 balanced, compact, extended 중 하나를 지정하세요."},
                "strength":{"type":"number","minimum":0,"maximum":1,"description":"손과 팔꿈치, 무기의 타격 박자를 조절합니다. 직접 지정하면 최종 자동 조절을 건너뜁니다."},
                "acceleration":{"type":"number","minimum":0,"maximum":1,"description":"몸통과 팔이 함께 가속하는 정도입니다. strength와 함께 생략하면 선택한 시안에서 발 회전, 무거운 날의 진행과 가속을 시험합니다. 직접 지정하면 그 값을 유지합니다."}
            }}
        },
        {
            "name": "preview_attack",
            "description": "저장 전에 compose_motion의 plan을 임시로 만들어 검사합니다. plan.rhythm에 kind와 hit_time이 필요합니다. 원본 클립과 선택·되돌리기 기록을 유지합니다. review는 실제 합성 결과이며 clip은 null입니다. 일어설 때 무릎이 두 번 펴지는 경우에만 smooth_recovery를 true로 주면 plan.rise 구간을 바꾸어 시험합니다. 타격을 유지하며 한 번에 일어서는 안이 나오면 recovery.changed가 true입니다. 연타나 의도한 두 번째 동작에는 끄세요. 채택하려면 반환된 plan과 base_clip, 같은 keep_clear로 compose_motion을 호출하세요.",
            "inputSchema": {"type":"object","additionalProperties":false,"properties":{
                "base_clip":{"type":"integer","minimum":0,"description":"시작 자세를 읽을 클립입니다. 생략하면 활성 클립입니다."},
                "plan":{"type":"object","description":"compose_motion의 계획 전체입니다. attack_profile 결과의 plan 또는 직접 작성한 계획을 넣습니다."},
                "smooth_recovery":{"type":"boolean","default":false,"description":"두 번 일어서면 한 번에 일어서는 복귀 구간을 임시로 시험합니다."},
                "keep_clear":{"type":"array","items":{"type":"object"}}
            },"required":["plan"]}
        },
        {
            "name":"list_motion_styles","description":"모델을 열기 전 스타일, 체형, 성격, 감정, 무기, 동작 ID와 한글·영문 이름을 조회합니다.",
            "inputSchema":{"type":"object","properties":{},"additionalProperties":false}
        },
        {
            "name":"preview_motion_style","description":"제작 전 수치 범위와 보행 힌트를 계산하고 규칙 충돌을 검사합니다. 모델 없이 호출할 수 있습니다.","inputSchema":style_schema()
        },
        {
            "name":"lock_motion_style","description":"편집 전 활성 클립에 스타일과 필수 조건을 고정합니다. 검격은 target 또는 기존 검격 잠금이 필요합니다. 덮어쓸 수 없습니다.","inputSchema":style_schema()
        },
        {
            "name":"analyze_manifold","description":"활성 클립에서 로컬 참고 자료와 차이가 큰 약 0.5초 구간과 전체 움직임의 차이를 찾습니다. 네 조건별 부드러움·관절 움직임 범위와 부수 본 활동 비중도 안내합니다. 읽기 전용이며 제작 판정과 내보내기를 바꾸지 않습니다.",
            "inputSchema":{"type":"object","properties":{},"additionalProperties":false}
        },
        {
            "name":"validate_motion","description":"스타일, 원래 경고, 8영역 점수와 측정 범위, 차단 사유를 함께 재검사합니다.",
            "inputSchema":{"type":"object","properties":{},"additionalProperties":false}
        },
        {
            "name":"finalize_motion","description":"전 항목을 다시 검사합니다. finalized일 때만 완성입니다. 실패 시 batch도 중단합니다.",
            "inputSchema":{"type":"object","properties":{},"additionalProperties":false}
        },
        {
            "name": "lock_slash",
            "description": "활성 클립에 한 번 베기의 목표와 최소 접촉 속도를 고정합니다. 같은 클립의 조건은 덮어쓸 수 없습니다. 합성 전 기준 클립 또는 기존 검격에서 호출하세요.",
            "inputSchema":{"type":"object","required":["target"],"additionalProperties":false,"properties":{
                "target":{"type":"object","required":["distance"],"description":"시작 골반 기준 거리 distance(m), 방향 angle(도), 높이 height(m 또는 두 값), 반경 radius(m)."},
                "weapon":{"type":"string","enum":["two_hand"]},
                "grip_window":style_schema()["properties"]["grip_window"],
                "hit_window":style_schema()["properties"]["hit_window"],
                "min_speed_mps":{"type":"number","minimum":0.1,"maximum":100,"default":10},
                "cut_edge":{"type":"string","enum":["outer","inner"]},
                "direction":{"type":"string","enum":["any","down","up","left","right"]}
            }}
        },
        {
            "name":"validate_slash","description":"잠근 의도와 현재 클립을 재검사합니다. issues의 blocking 항목을 먼저 해결하세요.",
            "inputSchema":{"type":"object","properties":{},"additionalProperties":false}
        },
        {
            "name":"finalize_slash","description":"현재 검격을 다시 검사합니다. status가 finalized일 때만 이번 검격이 완성입니다. 수정 뒤 다시 요청하세요.",
            "inputSchema":{"type":"object","properties":{},"additionalProperties":false}
        },
        {
            "name": "review_attack",
            "description": "활성 클립의 한 타격을 읽습니다. follow_through는 타격이 지난 뒤 무기 끝이 이동한 거리와 거의 멎은 시간입니다. view에 yaw와 pitch를 주면 고정 시점에서 보이는 소품과 본 주변의 면적을 visibility로 알려 줍니다. 속도 대비, 최고속도 구간, 골반과 어깨와 손의 시차, 날 방향, 손목과 자루 회전, 지지 다리와 무기를 거두는 속도를 봅니다. findings는 시각과 수정 제안이며 정답 점수가 아닙니다. fastest_joint는 가장 빠른 관절 회전, prop_clearance는 무기 메시와 바닥의 간격입니다. 목표 target이 있으면 단단한 소품의 실제 표면이 처음 닿은 시점·위치와 속도가 surface_contact에 나옵니다. first_local은 소품 좌표, after_hit은 표시 50~350밀리초 뒤 그 점이 처음 닿은 곳에서 오른쪽·위·앞으로 이동한 거리(m)입니다. first_at_speed는 처음 닿은 점의 속도가 그 점의 구간 최고 속도의 절반 이상인지 표시합니다. extension_peak_frames는 무릎 속도의 봉우리입니다. recovery_support에서 지지한 다리가 계속 펴질 때 뒷발만 내려온 시점을 구분합니다. second_rise가 남으면 발을 물리는 steps의 roll과 plan.rise를 확인하세요. speed_fraction_at_hit은 표시한 순간의 속도를 최고 속도로 나눈 값입니다. delivery는 사람형의 손 속도와 골반 이동을 다리 길이에 맞춰 30fps 기준으로 보여 줍니다. settle은 타격 후 골반이 더 내려간 거리와 최저점까지 걸린 프레임입니다. 소품 번호(prop)나 끝 본(bone) 중 하나를 고릅니다. 생략하면 보이는 무기 또는 오른손입니다. 초 단위이며 연타는 구간별로 호출하세요. null은 측정하지 못한 항목입니다.",
            "inputSchema": {"type":"object","properties":{
                "kind":{"type":"string","enum":["sweep","thrust","impact"]},
                "hit_time":{"type":"number","minimum":0},
                "start_time":{"type":"number","minimum":0},"end_time":{"type":"number","minimum":0},
                "view":{"type":"object","additionalProperties":false,"description":"가려지는 부분을 검사할 때만 사용합니다. 시작 자세의 정면이 0도이고 뒤가 180도입니다. 양수 pitch는 위에서 내려다봅니다. 여러 소품과 몸의 실제 메시를 함께 검사합니다.","properties":{"yaw":{"type":"number","minimum":-360,"maximum":360,"default":180},"pitch":{"type":"number","minimum":-89,"maximum":89,"default":12}}},
                "recovery_start":{"type":"number","minimum":0,"description":"마지막 하중 시각부터 복귀를 검사합니다."},"recovery_end":{"type":"number","minimum":0,"description":"복귀 검사를 끝낼 시각. 기본값은 클립 끝입니다."},
                "prop":{"type":"integer","minimum":0},"bone":{"oneOf":[{"type":"string"},{"type":"integer","minimum":0}]},
                "target":{"type":"object","description":"선택 사항. 시작 위치에서 적까지의 거리(m), 오른쪽으로 도는 각도, 높이 한 개 또는 [최저,최고], 반지름(m)입니다. 타격 전후 0.1초 안에 검사합니다.","required":["distance"],"properties":{"distance":{"type":"number"},"angle":{"type":"number"},"height":{"oneOf":[{"type":"number"},{"type":"array","items":{"type":"number"},"minItems":2,"maxItems":2}]},"radius":{"type":"number","minimum":0}}},
                "weapon_end":{"type":"string","enum":["tip","butt"]},"cut_edge":{"type":"string","enum":["auto","outer","inner"]}
            },"required":["kind","hit_time"]}
        },
        {
            "name": "review_motion",
            "description": "선택한 본의 움직임을 구간별로 읽습니다. 공격·손짓·걷기·동물 모두 가능하며 편집하지 않습니다. compare_clip을 주면 활성 클립과 같은 시각에 비교합니다(delta는 현재−비교). 손의 경로와 몸통 이동을 구별하고, 가장 빠를 때 관절 각도와 팔이 펴진 비율, 골반 최저점, 양발·보이는 소품의 이동을 봅니다. fastest_joint는 선택한 본과 감지한 팔다리 중 가장 빠른 국소 회전입니다. 보행 중 발 이동은 미끄러짐 판정이 아닙니다. capture_times를 capture_viewport의 times로 넘겨 그림으로 확인하세요. 예: {\"bone\":\"hand_r\",\"relative_to\":\"spine_03\",\"start_time\":0.6,\"end_time\":0.95,\"compare_clip\":1}.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "bone": { "description": "추적할 본 이름이나 번호", "oneOf": [{"type":"string"},{"type":"integer","minimum":0}] },
                    "relative_to": { "description": "이동을 뺄 기준 본 이름이나 번호. 기본은 몸의 중심 본입니다.", "oneOf": [{"type":"string"},{"type":"integer","minimum":0}] },
                    "compare_clip": { "type": "integer", "minimum": 0 },
                    "start_time": { "type": "number", "minimum": 0 },
                    "end_time": { "type": "number", "minimum": 0 },
                    "fps": { "type": "number", "minimum": 1, "maximum": 240, "description": "두 클립에 공통으로 쓸 초당 표본 수. 기본은 활성 클립의 FPS입니다." }
                },
                "required": ["bone"]
            }
        },
        {
            "name": "score_motion",
            "description": "활성 클립을 근접 공격 동작으로 보고 0~100점으로 채점합니다. 기준은 상용 액션 게임의 사람형 공격 905개 분포(중앙값 93점, 하위 10%가 76점)입니다. size(크기), weight(체중 이동), flow(흐름), tempo(박자), contact(접지) 묶음 점수와, 기준을 벗어난 지표마다 고칠 방법을 돌려줍니다. weapon_end는 때리는 쪽, hit_start/hit_end(초)는 판정 구간(없으면 무기가 가장 빠른 순간)입니다. 답의 프레임 번호는 클립 FPS와 상관없이 frames_at_fps(30) 기준입니다. 초로 바꾸려면 30으로 나누세요.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "weapon_end": { "type": "string", "enum": ["tip", "butt"] },
                    "hit_start": { "type": "number" },
                    "hit_end": { "type": "number" }
                }
            }
        },
        {
            "name": "animation_guide",
            "description": "동작을 만들기 전에 먼저 읽는 안내서입니다. quality는 AnimStudio 전체 145도구 지도와 동작 품질 자동 보정 15개 도구(W00 평가·전환 관성·보폭·방향·경사·무기 관성/파지·모션 워핑·피격·액티브 래그돌·시선·떨림 제거·균형·호흡)의 JSON 레시피·게이트 차단 복구표, combat은 체형별 공격 시안과 검수 순서, topic이 review이면 손으로 호 그리기, 한 걸음 내디뎌 길을 트는 전체 계획과 두 시안 비교 예시, upper_body이면 상체와 양손 무기, general이면 공격이 아닌 동작(걷기, 대기, 인사, 손짓, 클립 고치기), attack(기본)이면 공격 동작입니다. 공격 안내서는 의도에서 출발해 동작을 짜는 순서(왜 치는가 → 장면 나누기 → 계획 → 그림과 수치로 되읽기), 부위별로 따져야 할 것(시선, 준비와 타격의 박자, 무게 싣기, 힘의 순서, 뻗기, 타격 뒤)과 각각을 plan의 어느 항목으로 만드는지, 어느 도구로 확인하는지를 돌려줍니다. 발·손 동기화, 운동사슬과 review_intent의 timing을 읽는 예도 있습니다. 처음 동작을 만들 때, 동작 품질 자동 보정을 적용할 때, 그리고 review_intent나 품질 게이트가 미달을 알릴 때 읽으세요.",
            "inputSchema": { "type": "object", "properties": { "topic": { "type": "string", "enum": ["attack", "general", "upper_body", "review", "combat", "quality"] } } }
        },
        {
            "name": "review_intent",
            "description": "활성 클립을 공격으로 읽어, 의도가 보이는지 항목별로 돌려줍니다(읽기 전용). target {distance, angle, height:[최저,최고], radius}는 적이 서 있는 자리(시작 위치에서 m, 오른쪽 +도, 뒤는 180)이고, 없으면 무기 끝이 가장 빠른 곳을 적의 자리로 봅니다. 보는 것: 시선(치기 전에 고개가 적을 찾는가), 함께 움직임(고개만 먼저 돌고 몸이 멈춰 있지 않은가, 준비 동안 팔·가슴·골반이 겹쳐 움직이는가), 준비와 타격의 박자(준비는 길고 느리게, 타격은 짧고 빠르게, 반대로 감았다가 치는가), 무게 싣기(무게중심이 적 쪽으로 넘어가며 치는가), 힘의 순서(골반 → 가슴 → 손 → 무기 끝), 뻗기와 닿기(맞는 순간 팔이 펴지고 무기가 적에게 닿는가), 타격 뒤(지나쳐 흐르는가, 친 뒤에도 보는가), 끝 자세, 칼날(날이 있는 무기면 옆면이 아니라 날로 치는가). 결과: summary, checks[{about, verdict(좋음·약함·없음·참고), found(잰 값), fix(plan에서 고칠 곳)}], beats[{time, name}](준비 시작, 가장 깊이 감김, 타격 시작, 타격, 회복 끝 등. add_marker의 markers에 그대로 넘기면 타임라인에 찍힘), numbers, timing. timing의 launch_sync와 plant_sync에서 손 출발과 발 이륙, 타격·최대 뻗기·정지와 착지의 차이(signed_ms)를 읽고 fix에 따라 steps를 옮기세요. kinetic_chain.inversions에서 최고 속도 순서가 뒤집힌 부위를 고치고 support_balance에서 앞발 지지와 반대팔을 확인하세요. 기준값은 경험칙이라, 약함이 나오면 capture_viewport(trail·ghosts·target)로 그 시각을 직접 보고 판단하세요. weapon_end는 때리는 쪽(tip 또는 butt). cut_edge(auto, outer 정베기, inner 역베기)를 계획과 같게 주면 칼등과 반대날 타격을 구분합니다. numbers.cut_edge_used와 칼날 항목을 확인하세요.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "target": { "type": "object" },
                    "cut_edge": { "type": "string", "enum": ["auto", "outer", "inner"] },
                    "weapon_end": { "type": "string", "enum": ["tip", "butt"] }
                }
            }
        },
        {
            "name": "read_pose_as_plan",
            "description": "자세 하나를 compose_motion 계획의 숫자로 읽습니다(읽기 전용). 사람이 앱에서 손으로 고친 자세를 계획에 옮길 때 씁니다. time을 주면 활성 클립의 그 시각, 안 주면 지금 화면의 자세입니다. 기준은 그 클립의 0초 자세입니다. pose: pelvis, weight, hips, chest, look, hand, offhand, weapon, hand_from_front, weapon_from_front(aim이 front인 계획용), 두 발의 to·turn·height. compare_clip(클립 인덱스)을 주면 그 클립의 같은 시각과의 차이 delta도 돌려줍니다. 엔진은 키에 관성과 지연을 더하므로, 고친 클립을 읽고 compare_clip에 고치기 전 클립(같은 계획으로 다시 만든 것)을 주어 나온 delta를 그 시각의 키에 더하는 것이 정확합니다. 회전은 0초부터 이어서 세므로 190도가 -170도로 읽히지 않습니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "time": { "type": "number" },
                    "compare_clip": { "type": "integer" },
                    "weapon_end": { "type": "string", "enum": ["tip", "butt"] }
                }
            }
        },
        {
            "name": "list_markers",
            "description": "활성 클립의 타임라인 마커(시각과 이름)를 읽습니다(읽기 전용). 사람이 앱에서 '0.8초 손목 이상함'처럼 고칠 곳을 마커 이름으로 적어 두면 여기서 읽을 수 있습니다.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "add_marker",
            "description": "활성 클립의 타임라인에 점 또는 구간(end_time) 마커를 찍습니다. time과 name 하나(end_time을 주면 AnimNotifyState 구간 마커), 또는 markers: [{time, end_time?, name}] 여러 개. 이름이 같아도 시각이 다르면 함께 남습니다. 두 번 때리면 WeaponTrace를 타격마다 하나씩 찍으세요. 이름과 시작 시각이 모두 같으면 새 값으로 바꿉니다. 마커를 옮기려면 replace:true로 부르세요.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "time": { "type": "number" },
                    "end_time": { "type": "number" },
                    "name": { "type": "string" },
                    "markers": { "type": "array", "items": { "type": "object" } },
                    "replace": { "type": "boolean", "description": "true면 같은 이름의 기존 마커를 모두 지우고 이번에 준 것만 남깁니다. 기본 false" }
                }
            }
        },
        {
            "name": "check_body_limits",
            "description": "활성 클립이 사람 몸으로 할 수 있는 동작인지 검사합니다. 관절 가동범위(굽힘·벌림·비틀림, 무릎이 펴지면 고관절이 덜 올라가는 것처럼 근육으로 묶인 범위 포함), 관절 속도, 필요한 근력(팔·허리, 무기 무게 포함), 몸 전체 가속(발 마찰), 뼈 길이를 봅니다. findings는 심한 순서이고(kind: range 가동범위, speed, strength, body, bone, 그리고 rig), peaks는 관절별 최댓값입니다(lean: 앞·바깥·뒤·안쪽 도, twist: 안·바깥 도, speed: 꺾기·비틀기 도/초, torque: 굽히기·비틀기 N·m). 관절별 설정과 해제 상태를 반영합니다. missing_roles는 찾지 못한 본입니다. 부분 리그는 본별 각도만 검사하며 전신 하중을 계산하지 않습니다. 붙어 있는 소품(여러 개면 attach_prop 설명의 무기 하나)은 그 손이 쥔 무기로 봅니다. limits로 기본값을 일부만 바꿀 수 있고(예: {\"wrist_grip\":[30,20,30,27], \"strength\":1, \"weapon_kg\":3, \"body_kg\":90, \"slack_deg\":5, \"knee\":{\"swing\":[0,10,150,10]}}), show_limits로 쓰인 값 전체를 봅니다. 가동범위 기본값은 건강한 젊은 성인입니다. 힘 쪽은 일부러 넉넉합니다: strength 기본 8(관절 속도·근력 한계를 사람의 8배로), friction 기본 4(발이 바닥을 미는 힘을 4배로). 게임 공격은 사람보다 몇 배 세게 만드는 것이 보통이라, 확 튀는 구간만 speed·strength·body로 잡습니다. 사람 기준으로 보려면 limits에 {\"strength\":1, \"friction\":1}을 주세요.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "limits": { "type": "object" },
                    "show_limits": { "type": "boolean" },
                    "show_rig": { "type": "boolean" },
                    "start_time": { "type": "number" },
                    "end_time": { "type": "number" }
                }
            }
        },
        {
            "name": "apply_body_limits",
            "description": "가동범위를 벗어난 관절을 한계 안으로 되돌리고 늘어난 뼈를 원래 길이로 맞춰 새 Override 레이어(Body Limits)에 굽습니다. 속도와 근력은 고치지 않습니다(박자를 바꿔야 하는 문제). rig 항목도 건드리지 않습니다. 관절만 돌려놓으므로 손·발 위치가 움직이며, 얼마나 움직였는지 baked.moved(m)로 알려 줍니다. 몇 cm면 그대로 써도 되지만, 수십 cm 이상이면 동작의 뜻(무기 궤적, 디딘 발)이 바뀐 것이니 굽지 말고 동작을 다시 짜세요(허리 대신 골반과 발로 돌기 등). 고칠 곳이 없으면 baked는 null입니다. 인자는 check_body_limits와 같습니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "limits": { "type": "object" },
                    "start_time": { "type": "number" },
                    "end_time": { "type": "number" }
                }
            }
        },
        {
            "name": "get_prop_bones",
            "description": "소품의 로컬 변환과 본 목록, 부모 번호, 기본·현재 자세를 조회합니다. time 생략 시 현재 시각입니다.",
            "inputSchema": {"type": "object", "properties": {
                "index": {"type": "integer", "minimum": 0},
                "time": {"type": "number", "minimum": 0}
            }, "required": ["index"]}
        },
        {
            "name": "set_prop_transform",
            "description": "붙인 본 기준 소품 변환을 바꿉니다. time(초)을 주면 활성 클립에 키를 찍고 생략하면 기본값을 고칩니다. 위치는 m, 회전은 XYZ도, 크기는 배율입니다. reset은 원래 자세로 돌립니다. clear_keys만 주면 이 대상의 활성 클립 키를 삭제합니다. tip_end와 grip_range는 무기의 때리는 끝과 잡는 구간이며 시각과 상관없습니다.",
            "inputSchema": {"type": "object", "properties": {
                "index": {"type": "integer", "minimum": 0},
                "time": {"type": "number", "minimum": 0},
                "reset": {"type": "boolean"},
                "clear_keys": {"type": "boolean"},
                "translation": {"type": "array", "items": {"type": "number"}, "minItems": 3, "maxItems": 3},
                "rotation_deg": {"type": "array", "items": {"type": "number"}, "minItems": 3, "maxItems": 3},
                "scale": {"type": "array", "items": {"type": "number"}, "minItems": 3, "maxItems": 3},
                "tip_end": tip_end_schema(),
                "grip_range": grip_range_schema()
            }, "required": ["index"]}
        },
        {
            "name": "set_prop_bone_pose",
            "description": "소품 내부 본의 부모 기준 자세를 바꿉니다. bone은 이름 또는 번호입니다. apply_limits를 생략하면 현재 관절 제한 설정을 따르고 clamped로 제한 여부를 돌려줍니다. time(초)을 주면 활성 클립에 키를 찍고 생략하면 기본값을 고칩니다. 위치는 m, 회전은 XYZ도, 크기는 배율입니다. reset은 원래 자세로 돌립니다. clear_keys만 주면 이 대상의 활성 클립 키를 삭제합니다.",
            "inputSchema": {"type": "object", "properties": {
                "index": {"type": "integer", "minimum": 0},
                "time": {"type": "number", "minimum": 0},
                "bone": {},
                "apply_limits": {"type": "boolean"},
                "reset": {"type": "boolean"},
                "clear_keys": {"type": "boolean"},
                "translation": {"type": "array", "items": {"type": "number"}, "minItems": 3, "maxItems": 3},
                "rotation_deg": {"type": "array", "items": {"type": "number"}, "minItems": 3, "maxItems": 3},
                "scale": {"type": "array", "items": {"type": "number"}, "minItems": 3, "maxItems": 3}
            }, "required": ["index", "bone"]}
        },
        {
            "name": "attach_prop",
            "description": "무기·소품을 본에 붙입니다. blade_edge는 무기 로컬 앞날 방향([x,y,z] 또는 ±x, ±y, ±z), double_edged는 양날(true) 또는 외날(false)입니다. 생략하면 단면에서 추정합니다. get_scene_info의 props에서 blade_edge_local(무기 기준), blade_edge(손 기준), grip_edge_side와 double_edged를 확인하세요. path(GLB/FBX) 또는 builtin(sword, greatsword, staff, shield, gun). builtin을 offset 없이 손에 붙이면 주먹에 쥔 자리(자루는 손바닥을 가로지르고 칼날은 손가락 쪽)에 놓입니다. 손가락은 curl_fingers로 오므립니다. 부를 때마다 하나씩 더 붙으므로 칼과 방패, 총을 함께 둘 수 있습니다. 같은 물건을 같은 본에 다시 붙이면 늘어나지 않고 위치만 바뀝니다. 다른 무기로 바꿀 때는 먼저 detach_prop으로 떼세요. 여러 개면 보이는 것 중 오른손에 있는 것(없으면 먼저 붙인 것)이 합성·채점·궤적에서 쓰는 무기입니다. 무기가 피해야 할 방패는 compose_motion의 keep_clear로 따로 주세요. 캡처에 보이고 프로젝트에 저장됩니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "bone": {},
                    "path": { "type": "string" },
                    "builtin": { "type": "string", "enum": ["sword", "greatsword", "staff", "shield", "gun"] },
                    "blade_edge": { "oneOf": [
                        { "type": "string", "enum": ["+x", "-x", "+y", "-y", "+z", "-z"] },
                        { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 }
                    ] },
                    "double_edged": { "type": "boolean" },
                    "tip_end": tip_end_schema(),
                    "grip_range": grip_range_schema(),
                    "visible": { "type": "boolean" },
                    "offset_translation": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 },
                    "offset_rotation_deg": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 },
                    "offset_scale": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 }
                },
                "required": ["bone"]
            }
        },
        {
            "name": "curl_fingers",
            "description": "무기를 쥔 것처럼 손가락을 오므립니다. 활성 클립 전체에 걸리고, 그 클립을 base_clip으로 compose_motion한 결과에도 남으니 합성하기 전에 대기 클립에 한 번만 하세요. amount는 0(편 손)~1(주먹), 자루가 굵으면 0.8쯤입니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "apply_limits": { "type": "boolean" },
                    "hand": { "type": "string", "enum": ["right", "left", "both"] },
                    "amount": { "type": "number" }
                }
            }
        },
        {
            "name": "detach_prop",
            "description": "붙어 있는 소품을 뗍니다. index(attach_prop이나 get_scene_info의 props 번호)를 주면 그것만, 안 주면 모두 뗍니다. 하나를 떼면 뒤 번호가 하나씩 당겨집니다.",
            "inputSchema": { "type": "object", "properties": { "index": { "type": "integer" } } }
        },
        {
            "name": "stitch_clips",
            "description": "두 클립(clip_a -> clip_b)을 크로스페이드와 루트 XZ/Yaw 정렬로 이어 새 클립을 생성합니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "clip_a": { "type": "integer" },
                    "clip_b": { "type": "integer" },
                    "crossfade_sec": { "type": "number" },
                    "align_root_xz": { "type": "boolean" },
                    "align_root_yaw": { "type": "boolean" }
                },
                "required": ["clip_a", "clip_b"]
            }
        },
        {
            "name": "bake_spring_physics",
            "description": "선택한 본 체인에 스프링 물리 시뮬레이션을 계산해 비파괴 Override 레이어로 베이크합니다. 망토·앞치마·머리카락·꼬리의 본을 bones에 모두 넣으세요(넣은 본만 흔들립니다). 앞치마나 망토처럼 본 하나가 넓은 천을 끌면 cloth_width_m에 천의 좌우 폭(m)을 넣어야 허벅지나 팔이 천의 가장자리를 뚫지 않습니다. 0이면 본 중심만 검사합니다. floor_y를 null로 주면 바닥 막기를 끕니다. start_time이나 end_time을 주면 그 구간에만 굽고 양끝을 blend_sec만큼 원본과 섞습니다. 답의 layer_name으로 어느 레이어에 들어갔는지 확인하세요.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "bones": { "type": "array", "items": {"oneOf":[{"type":"string"},{"type":"integer","minimum":0}]} },
                    "stiffness": { "type": "number", "description": "원래 자세로 돌아가는 힘. 기본 18. 클수록 뻣뻣합니다." },
                    "tip_stiffness_scale": { "type": "number", "description": "끝 본의 stiffness를 첫 본의 몇 배로 할지. 기본 1. 1보다 작으면 끝자락이 더 흔들립니다." },
                    "damping": { "type": "number", "description": "흔들림이 잦아드는 정도. 기본 0.25. 1이면 출렁이지 않습니다." },
                    "gravity_y": { "type": "number", "description": "중력 m/s². 기본 -9.81." },
                    "gravity_scale": { "type": "number", "description": "중력에 곱하는 값. 기본 1." },
                    "wind_dir": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3, "description": "바람이 불어 가는 방향 [x, y, z]. 기본 [1, 0, 0](캐릭터 왼쪽). wind_strength가 0이면 효과가 없습니다." },
                    "wind_strength": { "type": "number", "description": "바람 세기. 기본 0. 9.8이면 중력만큼 셉니다." },
                    "wind_turbulence": { "type": "number", "description": "바람이 흐트러지는 정도. 기본 0.35." },
                    "use_colliders": { "type": "boolean", "description": "몸의 충돌 캡슐 밖으로 밀어낼지. 기본 true." },
                    "cloth_width_m": { "type": "number", "description": "본 하나가 끄는 천의 좌우 폭(m). 기본 0(본 중심만 검사). use_colliders가 true일 때만 쓰입니다." },
                    "floor_y": { "type": ["number", "null"], "description": "바닥 높이(m). 기본 0. null이면 바닥 막기를 끕니다." },
                    "loop_warmup_passes": { "type": "integer", "description": "굽기 전에 미리 돌려 보는 횟수, 0~8. 기본 1." },
                    "seamless_loop": { "type": "boolean", "description": "반복 동작이면 끝 프레임을 첫 프레임에 맞춥니다. 기본 true. 클립 전체를 구울 때만 쓰입니다." },
                    "start_time": { "type": "number", "description": "구울 구간의 시작(초). 생략하면 0." },
                    "end_time": { "type": "number", "description": "구울 구간의 끝(초). 생략하면 클립 끝." },
                    "blend_sec": { "type": "number", "description": "구간 양끝을 원본과 섞는 시간(초). 기본 0.08. 구간을 줬을 때만 쓰입니다." },
                    "layer_name": { "type": "string", "description": "만들어질 레이어 이름. 기본 \"Physics: Spring Chain\"." }
                }
            }
        },
        {
            "name": "keep_above_floor",
            "description": "클립 전체에서 몸의 어느 부분도 바닥(floor_y, 기본 0) 아래로 내려가지 않게 고칩니다. 살(메시)의 가장 낮은 점으로 재므로 눕거나 쓰러지는 동작에서 등·머리·팔다리가 바닥에 파묻히는 것을 막습니다. limb_slide(기본 켜짐)면 팔다리를 먼저 바닥을 따라 들어 올리고, 그래도 뚫으면 골반을 올립니다. 끄면 골반만 올립니다. 쓰러지는 자세의 키를 다 잡은 뒤 마지막에 한 번 부르고, 답의 corrected_frames(고친 프레임 수)와 그림으로 확인하세요. 떠 있는 것을 내려 주지는 않습니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "floor_y": { "type": "number" },
                    "limb_slide": { "type": "boolean" }
                }
            }
        },
        {
            "name": "make_gait",
            "description": "plan.two_handed를 true 또는 {along_m,offset}으로 주면 보조 손이 무기를 따라갑니다. 걷기·달리기처럼 반복되는 걸음 한 주기를 새 클립으로 만듭니다. 사람(두 다리), 네발 동물, 다리가 더 많은 몸 모두 됩니다. 서 있는 자세(base_clip의 start_time, 기본은 지금 클립 0초)의 몸가짐, 팔과 무기 드는 모양을 그대로 두고 그 위에 걸음을 얹습니다. 몸은 제자리에 있고 디딘 발이 speed로 뒤로 가므로 발이 미끄러지지 않고, 끝 프레임이 첫 프레임과 같아 이음매가 없습니다. plan: name, speed(m/s, 게임에서 움직일 속도), period(한 주기 초: 사람 걷기 0.9~1.2, 달리기 0.6~0.75, 개 걷기 0.6~0.8), direction_deg(0 앞, 180 뒤, 90 오른쪽, -90 왼쪽), duty(발이 땅에 있는 비율: 걷기 0.6~0.65, 달리기 0.3~0.4. 0.5보다 작으면 두 발이 다 뜨는 구간이 생깁니다), step_height(발 드는 높이 m), bob(골반 오르내림 m), sway(디딘 발 쪽으로 쏠림 m), hip_yaw_deg(골반이 내딛는 발 쪽으로 도는 각), hip_roll_deg(든 발 쪽 골반이 처지는 각), chest_yaw_deg(가슴이 골반과 반대로 도는 각), lean_deg(앞으로 숙임), arm_swing_deg와 elbow_swing_deg(팔 흔들기, 숫자 하나 또는 [왼쪽, 오른쪽]: 무기 든 팔은 작게, 두 손 무기는 [0,0]), foot_roll_deg([뒤꿈치 닿을 때 발끝 드는 각, 뗄 때 뒤꿈치 드는 각], 기본 [15,35]), max_stretch(다리가 가장 펴질 때 길이 비율, 기본은 서 있을 때보다 조금 더. 무릎을 더 펴고 걸으려면 0.97~0.985, 웅크려 걸으려면 0.85), cross_m(옆걸음에서 따라오는 발이 앞으로 교차하는 거리 m), 네발은 pattern(walk, trot, pace, canter, gallop, bound)과 head_bob_deg, tail_swing_deg, paw_flick_deg, 발마다 박자를 직접 정하려면 phases({발 본 이름: 0~1}). 답의 report에 한 걸음 길이(step_m), 골반을 낮춘 거리(hips_lowered_m), 다리별 박자와 가장 펴진 비율, warnings가 있습니다. 경고가 걸음이 길다고 하면 period를 줄이세요(같은 속도에서 걸음이 짧아집니다). 만든 뒤 옆과 앞에서 capture_viewport로 꼭 보세요. 옷자락·꼬리의 흔들림은 bake_spring_physics로 더합니다.",
            "inputSchema": {
                "type": "object",
                "required": ["plan"],
                "properties": {
                    "plan": { "type": "object", "additionalProperties": true, "properties": {
                        "arm_posture":{"type":"string","enum":["preserve","relaxed","threat"],"description":"생략하면 잠긴 팔 자세 또는 기존 자세를 따릅니다. relaxed는 물건을 들지 않은 팔을 내리고 threat는 전투 자세를 유지합니다."},
                        "fps": { "type":"number", "minimum":10, "maximum":120, "default":60, "description":"새 걸음 클립의 초당 프레임 수" }
                    } },
                    "base_clip": { "type": "integer" }
                }
            }
        },
        {
            "name": "hold_with_both_hands",
            "description": "거리와 offset을 생략하면 시작 시각의 3차원 파지 위치를 유지합니다. 두 손이 45cm 넘게 떨어져 있으면 25cm를 사용합니다. auto_clavicle과 align_rotation은 기본 켜짐입니다. 시작 시각의 두 손 상대 회전을 유지합니다. sparse_keys는 기존 키와 오차가 큰 시각만 기록합니다. 무기를 쥐지 않은 손을 무기 자루에 붙여, 클립 내내(또는 start_time~end_time) 두 손으로 쥔 것처럼 따라가게 합니다. 도끼, 긴 창, 대검, 장대, 총처럼 두 손으로 드는 무기에 씁니다. along_m은 무기를 쥔 손에서 자루를 따라 얼마나 떨어진 곳을 잡는지입니다(+는 무기 끝 쪽, -는 자루 끝 쪽). 손바닥이 자루에서 뜨거나 파묻히면 offset(무기를 쥔 손 본 기준 [x,y,z] m)으로 조금 옮깁니다. 동작(걷기, 공격)을 다 만든 뒤 마지막에 부르고, 답의 max_miss_m(손이 못 닿은 거리)이 0.02를 넘으면 along_m을 줄이거나 그 구간만 start_time·end_time으로 좁히세요. 찌르기처럼 자루가 앞손 안에서 미끄러지는 동작은 slide:true로 부르세요: 손이 지금 있는 자리에서 가장 가까운 자루 위 점으로 가므로 along_m은 쓰이지 않습니다. 한 손을 떼는 구간이 있으면 그 구간을 빼고 blend_time을 0.1쯤 줍니다. 손가락은 curl_fingers나 apply_finger_grip으로 따로 쥡니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "auto_clavicle":{"type":"boolean","default":true},
                    "align_rotation":{"type":"boolean","default":true},
                    "sparse_keys":{"type":"boolean","default":false},
                    "elbow_flare":{"type":"number","minimum":-1,"maximum":1},
                    "along_m": { "type": "number" },
                    "slide": { "type": "boolean" },
                    "offset": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 },
                    "hand": {},
                    "start_time": { "type": "number" },
                    "end_time": { "type": "number" },
                    "blend_time": { "type": "number" },
                    "apply_limits": { "type": "boolean" }
                }
            }
        },
        {
            "name": "new_clip",
            "description": "한 자세로 멈춰 있는 새 클립을 만들고 그 클립으로 옮겨 갑니다. 열려 있는 클립의 from_time(안 주면 지금 시간) 자세를 그대로 담습니다. 클립이 없거나 rest:true면 모델의 기준 자세를 담습니다. 대기 자세를 정해 두고 거기서 여러 동작을 시작할 때, 또는 모델만 불러와 클립이 없을 때 씁니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": { "type": "string" },
                    "duration": { "type": "number" },
                    "fps": { "type": "number", "default":60, "minimum":1, "maximum":240 },
                    "from_time": { "type": "number" },
                    "rest": { "type": "boolean" }
                }
            }
        },
        {
            "name": "set_key_ease",
            "description": "키프레임별 이징 프리셋(12종) 또는 커스텀 3차 베지어 [x1,y1,x2,y2]를 적용합니다. 이징은 그 키에서 다음 키까지의 빠르기입니다. clear:true는 넣어 둔 이징을 지워 클립 보간으로 되돌립니다. bones·time·start_time/end_time으로 범위를 좁힐 수 있습니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "bones": { "type": "array", "items": {"oneOf":[{"type":"string"},{"type":"integer","minimum":0}]} },
                    "time": { "type": "number" },
                    "start_time": { "type": "number" },
                    "end_time": { "type": "number" },
                    "preset": {
                        "type": "string",
                        "enum": [
                            "auto_smooth", "linear", "step", "ease_in", "ease_out", "ease_in_out",
                            "snappy_strike", "heavy_weight", "overshoot", "anticipate", "bounce", "moving_hold"
                        ]
                    },
                    "bezier": { "type": "array", "items": { "type": "number" }, "minItems": 4, "maxItems": 4 },
                    "clear": { "type": "boolean" }
                }
            }
        },
        {
            "name": "set_key_tangent",
            "description": "키를 지나는 기울기(탄젠트)를 채널별로 정합니다. mode: auto(지움, 자동), flat(그 키에서 멈춤), linear, step, aligned(앞뒤 기울기 같음), free(앞뒤 따로). in_tangent는 키로 들어오는 속도, out_tangent는 나가는 속도이며 숫자 하나 또는 [x,y,z]입니다. 단위는 위치 m/초, 회전 도/초(XYZ 오일러), 크기 1/초(본의 로컬 값). mode 없이 기울기만 주면 free가 됩니다. channels: t, r, s 또는 tx~sz(생략하면 모두). ease·bezier로 같은 키의 이징도 함께 정할 수 있지만, 탄젠트를 준 채널에는 이징이 듣지 않습니다. 클립 보간이 smooth일 때 가장 잘 듣습니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "bone": {},
                    "bones": { "type": "array", "items": {"oneOf":[{"type":"string"},{"type":"integer","minimum":0}]} },
                    "time": { "type": "number" },
                    "start_time": { "type": "number" },
                    "end_time": { "type": "number" },
                    "channels": { "type": "array", "items": { "type": "string", "enum": ["t", "r", "s", "tx", "ty", "tz", "rx", "ry", "rz", "sx", "sy", "sz"] } },
                    "mode": { "type": "string", "enum": ["auto", "aligned", "free", "linear", "step", "flat"] },
                    "in_tangent": {},
                    "out_tangent": {},
                    "in_weight": { "type": "number" },
                    "out_weight": { "type": "number" },
                    "ease": {
                        "type": "string",
                        "enum": [
                            "auto_smooth", "linear", "step", "ease_in", "ease_out", "ease_in_out",
                            "snappy_strike", "heavy_weight", "overshoot", "anticipate", "bounce", "moving_hold"
                        ]
                    },
                    "bezier": { "type": "array", "items": { "type": "number" }, "minItems": 4, "maxItems": 4 }
                }
            }
        },
        {
            "name": "get_key_tangent",
            "description": "키의 탄젠트(channels: 손댄 채널만), 이징(ease), 베지어(bezier)를 조회합니다(읽기 전용). 본도 시각도 주지 않으면 손댄 키만 돌려줍니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "bone": {},
                    "bones": { "type": "array", "items": {"oneOf":[{"type":"string"},{"type":"integer","minimum":0}]} },
                    "time": { "type": "number" },
                    "start_time": { "type": "number" },
                    "end_time": { "type": "number" }
                }
            }
        },
        {
            "name": "fit_speed_bezier",
            "description": "골든 키를 지날 때의 속도를 정하면 키 사이 이징(베지어)을 계산해 넣습니다. 성긴 키 동작의 가속·감속은 프리셋 대신 이것으로 맞추세요. bone은 속도를 잴 본(예: hand_l) 또는 prop_tip(무기 끝), points는 [{time, speed(m/s)}]로 골든 키 시각을 list_keys의 값 그대로 넣습니다. target_bones를 생략하면 그 시각들에 키가 있는 모든 본에 같은 이징을 넣습니다. 답의 capped가 true면 그 구간은 거리가 짧아 원한 속도를 못 냅니다(start_speed·end_speed가 실제 값). skipped는 사이에 다른 키가 있어 건너뛴 본입니다. offset_chain_keys보다 먼저 쓰세요.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "bone": {},
                    "target_bones": { "type": "array", "items": {"oneOf":[{"type":"string"},{"type":"integer","minimum":0}]} },
                    "points": {
                        "type": "array",
                        "minItems": 2,
                        "items": {
                            "type": "object",
                            "properties": { "time": { "type": "number" }, "speed": { "type": "number" } },
                            "required": ["time", "speed"]
                        }
                    },
                    "max_slope": { "type": "number" }
                },
                "required": ["bone", "points"]
            }
        },
        {
            "name": "apply_hitstop",
            "description": "타격 시각(time, 기본 현재 시각)에 역경직(hold_frames, 생략하면 0.1초. 30FPS 3, 60FPS 6)과 감쇠 미세 진동(shake_amplitude), 부피 보존 스쿼시·스트레치(squash_amount)를 넣고 뒤 키·마커·고정 구간을 밀어 줍니다. 멈춘 동안에는 레이어를 합친 자세 그대로입니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "time": { "type": "number" },
                    "hold_frames": { "type": "integer" },
                    "shake_amplitude": { "type": "number" },
                    "squash_amount": { "type": "number" },
                    "bones": { "type": "array", "items": {"oneOf":[{"type":"string"},{"type":"integer","minimum":0}]} }
                }
            }
        },
        {
            "name": "offset_chain_keys",
            "description": "본마다 키 시각을 밀어 팔로우스루·오버래핑 액션을 만듭니다. bones와 frames_per_bone을 주면 몸에서 먼 순서로 한 본에 한 단계씩 더 늦춥니다. 사이에 고르지 않은 본이 있어도 한 단계이고, 손가락처럼 나란한 본은 함께 움직입니다. bone_offsets는 {\"pelvis\": -1.5, \"spine_01\": -1}처럼 본마다 프레임 수를 직접 정합니다(음수는 앞당김). 둘 다 주면 bone_offsets에 적은 본은 그 값을 따릅니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "bones": { "type": "array", "items": {"oneOf":[{"type":"string"},{"type":"integer","minimum":0}]}, "minItems": 2 },
                    "frames_per_bone": { "type": "number" },
                    "bone_offsets": { "type": "object" },
                    "start_time": { "type": "number" },
                    "end_time": { "type": "number" }
                }
            }
        },
        {
            "name": "push_pull_pose",
            "description": "현재(또는 time) 포즈를 기준 포즈(기본 레스트 포즈, reference_time 지정 시 그 시각 포즈) 대비 factor(예: 1.25 과장, 0.7 완화)만큼 과장·완화해 키를 찍습니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "apply_limits": { "type": "boolean" },
                    "factor": { "type": "number" },
                    "time": { "type": "number" },
                    "reference_time": { "type": "number" },
                    "bones": { "type": "array", "items": {"oneOf":[{"type":"string"},{"type":"integer","minimum":0}]} }
                },
                "required": ["factor"]
            }
        },
        {
            "name": "bake_auto_twist",
            "description": "스켈레톤의 트위스트/롤 본(twist, roll)을 자동 감지해, 손목·어깨·고관절·발목의 비틀림을 나눠 활성 클립의 모든 키 시각에 굽습니다. 나누는 비율은 본의 이름이 아니라 팔다리에서 놓인 자리로 정합니다(손목에 가까울수록 손을 많이 따라감). bones로 트위스트 본만 골라 구울 수 있고(예: [\"lowerarm_twist_01_r\"]) 생략하면 전부입니다. 레이어를 고른 채로 불러도 손이 돌아간 정도는 전체를 합친 자세에서 읽습니다. 그 본에 있던 키는 덮어씁니다. 내보내기 도구는 비틀림을 저절로 나누지 않으니 파일에 넣으려면 먼저 구우세요.",
            "inputSchema": { "type": "object", "properties": { "apply_limits": { "type": "boolean" }, "bones": { "type": "array", "items": { "type": "string" } } } }
        },
        {
            "name": "list_constraints",
            "description": "활성 클립에 걸린 실시간 비파괴 컨스트레인트 목록을 조회합니다(읽기 전용).",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "add_constraint",
            "description": "활성 클립에 실시간 비파괴 컨스트레인트(ik_target, foot_roll, aim, space_switch)를 추가합니다. 평가 시 자동으로 적용되며 bake_constraints로 레이어에 구울 수 있습니다. start_time·end_time을 주면 그 구간에서만 걸리고, 앞뒤 blend_frames프레임(생략하면 1/30초. 30FPS 1, 60FPS 2) 동안 서서히 켜지고 꺼집니다. 발을 디딘 구간만 고정하려면 kind:ik_target, lock_rotation:true와 함께 쓰세요. 이때 고정할 자세는 time을 따로 주지 않으면 start_time의 자세입니다. 무릎·팔꿈치 방향은 pole_world를 주면 그 점으로 고정되고, 구간을 주면서 생략하면 구간 내내 원래 동작의 방향을 따라갑니다(auto_pole:false면 첫 자세의 방향으로 고정).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "kind": { "type": "string", "enum": ["ik_target", "foot_roll", "aim", "space_switch"] },
                    "bone": {},
                    "name": { "type": "string" },
                    "time": { "type": "number" },
                    "start_time": { "type": "number" },
                    "end_time": { "type": "number" },
                    "blend_frames": { "type": "number" },
                    "weight": { "type": "number" },
                    "target_world": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 },
                    "pole_world": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 },
                    "auto_pole": { "type": "boolean" },
                    "lock_rotation": { "type": "boolean" },
                    "toe_bone": {},
                    "roll_deg": { "type": "number" },
                    "bank_deg": { "type": "number" },
                    "max_angle_deg": { "type": "number" },
                    "parent_bone": {}
                },
                "required": ["kind", "bone"]
            }
        },
        {
            "name": "remove_constraint",
            "description": "활성 클립의 컨스트레인트를 제거합니다. index를 생략하면 모두 지웁니다.",
            "inputSchema": {
                "type": "object",
                "properties": { "index": { "type": "integer" } }
            }
        },
        {
            "name": "bake_constraints",
            "description": "활성화된 실시간 컨스트레인트를 비파괴 Override 레이어에 베이크합니다(기본으로 원본 컨스트레인트 비활성화).",
            "inputSchema": {
                "type": "object",
                "properties": { "disable_after_bake": { "type": "boolean" } }
            }
        },
        {
            "name": "export_bvh",
            "description": "활성 클립을 표준 모션캡처 BVH(.bvh) 파일로 내보냅니다. run_production_checks를 통과한 클립만 내보냅니다. 하나라도 통과하지 못하면 아무 파일도 만들지 않습니다.",
            "inputSchema": {
                "type": "object",
                "properties": { "path": { "type": "string" } },
                "required": ["path"]
            }
        },
        {
            "name": "export_usda",
            "description": "모델과 활성 클립을 OpenUSD ASCII(.usda) 파일로 내보냅니다. anim_only:true면 메시를 제외하고 뼈대·애니메이션만 담습니다. run_production_checks를 통과한 클립만 내보냅니다. 하나라도 통과하지 못하면 아무 파일도 만들지 않습니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "anim_only": { "type": "boolean" }
                },
                "required": ["path"]
            }
        },
        {
            "name": "batch_export",
            "description": "여러 클립(기본 전체, clips로 선택 가능)을 out_dir에 개별 파일로 일괄 내보냅니다. format: glb, fbx_unreal, fbx_unity, bvh, usda. template은 파일 이름만 정하며 기본값은 {char}_{clip}입니다. 파일 이름이 겹치면 뒤의 것에 _2, _3이 붙습니다. anim_only:true면 뼈대와 동작만 담고, 표정 키가 있는 GLB·FBX에는 표정이 움직이는 얼굴 메시도 남깁니다. run_production_checks를 통과한 클립만 내보냅니다. 하나라도 통과하지 못하면 아무 파일도 만들지 않습니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "out_dir": { "type": "string" },
                    "format": { "type": "string", "enum": ["glb", "fbx_unreal", "fbx_unity", "bvh", "usda"] },
                    "template": { "type": "string", "description": "파일 이름 틀. {char}와 {clip}을 쓸 수 있고 확장자는 붙이지 않습니다. 폴더나 드라이브(/, \\, :, ..)는 쓸 수 없으니 out_dir에 적으세요." },
                    "anim_only": { "type": "boolean" },
                    "dqs_bake": { "type": "boolean", "default": false, "description": "FBX 전용. 기존 보조 본에 비틀림과 두께 보정을 굽습니다. volume_bones_per_clip은 클립별 두께 보정 본 수입니다." },
                    "clips": { "type": "array", "items": {"oneOf":[{"type":"string"},{"type":"integer","minimum":0}]} }
                },
                "required": ["out_dir"]
            }
        },
        {
            "name": "export_notifies",
            "description": "타임라인의 점·구간 마커를 언리얼/유니티용 AnimNotify/AnimationEvent JSON으로 내보냅니다. path를 주면 파일로 저장하고, 생략하면 JSON을 바로 돌려줍니다. auto_draft:true로 60fps 동작을 분석해 수동 마커와 전투 초안(draft:true)을 돌려줍니다. 연타·지연 공격·실제 판정은 육안과 게임 엔진 테스트로 조정하세요. apply_to_clip:true는 path 없이 활성 클립의 자동 초안만 교체합니다(undo 가능). 파일로 저장할 때는 run_production_checks를 통과한 클립만 됩니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "clips": { "type": "array", "items": { "oneOf": [{"type":"integer","minimum":0},{"type":"string"}] } },
                    "auto_draft": { "type":"boolean", "default":false },
                    "preset": { "type":"string", "enum":["fast_pressure","heavy_deliberate","custom"], "default":"fast_pressure" },
                    "apply_to_clip": { "type":"boolean", "default":false },
                    "clear_auto_draft": { "type":"boolean", "description":"apply_to_clip과 함께 자동 초안만 지웁니다." },
                    "target_fps": { "type":"number", "minimum":1, "maximum":240, "description":"출력 프레임 수. 생략하면 클립 FPS, 알 수 없으면 60." },
                    "offsets_ms": { "type":"object", "additionalProperties":false, "description":"custom 전용. attack은 속력 피크, footstep은 접지, 나머지 시점은 판정 시작 기준입니다. duration은 길이입니다. 생략한 값은 쾌속 압박을 따릅니다.",
                        "properties": notify_timing_schema() }
                }
            }
        },
        {
            "name": "list_morphs",
            "description": "모델의 모프 타겟(블렌드셰이프) 이름 목록과 time 시각의 현재 가중치(0~1)를 조회합니다(읽기 전용). FBX·GLB를 열면 파일에 든 모프와 그 애니메이션 키가 함께 들어옵니다.",
            "inputSchema": {
                "type": "object",
                "properties": { "time": { "type": "number" } }
            }
        },
        {
            "name": "set_morph",
            "description": "활성 클립의 모프 타겟(블렌드셰이프) 키를 찍습니다. 단일(morph + weight) 또는 여러 개(weights: {이름: 가중치})를 지원합니다. 가중치는 0~1이고, export_fbx와 export_glb에 그대로 들어갑니다. list_morphs에 없는 이름은 거절합니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "time": { "type": "number" },
                    "morph": { "type": "string" },
                    "weight": { "type": "number" },
                    "weights": { "type": "object" }
                }
            }
        },
        {
            "name": "auto_blink",
            "description": "모델의 눈 깜빡임 모프 타겟(blink 등)에 자연스러운 주기(interval_sec, 기본 3.2초)의 자동 깜빡임 키를 생성합니다.",
            "inputSchema": {
                "type": "object",
                "properties": { "interval_sec": { "type": "number" } }
            }
        },
        {
            "name": "auto_lipsync",
            "description": "WAV 음성 파일(wav_path)을 분석해 입 모양 모프 타겟과 턱(jaw) 본에 자동 립싱크 키를 찍습니다.",
            "inputSchema": {
                "type": "object",
                "properties": { "wav_path": { "type": "string" } },
                "required": ["wav_path"]
            }
        },
        {
            "name":"get_joint_limit",
            "description":"한 본의 현재 제한, 방향 순서, 설정 출처와 스위치 상태를 읽습니다.",
            "inputSchema":{"type":"object","properties":{"bone":{"description":"본 이름 또는 번호"}},"required":["bone"]}
        },
        {
            "name":"set_joint_limit",
            "description":"해당 관절만 수정(edit), 해제(free), 기본 복원(reset)합니다. get_joint_limit의 axes 순서대로 굽힘·바깥·반대·안쪽·돌림·반대 돌림 중 바꿀 값만 줍니다.",
            "inputSchema":{"type":"object","properties":{
                "bone":{"description":"본 이름 또는 번호"},"mode":{"type":"string","enum":["edit","reset","free"]},
                "bend_deg":{"type":"number","minimum":0,"maximum":180},
                "outside_deg":{"type":"number","minimum":0,"maximum":180},
                "reverse_deg":{"type":"number","minimum":0,"maximum":180},
                "inside_deg":{"type":"number","minimum":0,"maximum":180},
                "twist_deg":{"type":"number","minimum":0,"maximum":180},
                "reverse_twist_deg":{"type":"number","minimum":0,"maximum":180}
            },"required":["bone"]}
        },
        {
            "name": "set_main_joint",
            "description": "본의 점을 뷰포트에서 주요 관절로 보일지(main), 보조 본으로 숨길지(aux), 자동 판정으로 돌릴지(auto) 정합니다. 보이기와 고르기만 바뀌고 움직임·IK·관절 제한은 그대로입니다. mirror가 true면 반대쪽 본도 같이 바뀝니다. 프로젝트에 저장됩니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "bones": { "type": "array", "items": {"oneOf":[{"type":"string"},{"type":"integer","minimum":0}]}, "minItems": 1, "description": "본 이름 또는 인덱스 목록" },
                    "bone": { "description": "본 하나(이름 또는 인덱스). bones가 없을 때 씁니다." },
                    "mode": { "type": "string", "enum": ["main", "aux", "auto"] },
                    "mirror": { "type": "boolean" }
                },
                "required": ["mode"]
            }
        },
        {
            "name": "get_main_joints",
            "description": "지금 모델에서 주요 관절로 보이는 본 목록(main_bones)과 사용자가 직접 정한 값(overrides)을 읽습니다. all이 true면 본마다 자동 판정(auto_main)과 최종 판정(effective_main)을 함께 줍니다.",
            "inputSchema": {
                "type": "object",
                "properties": { "all": { "type": "boolean" } }
            }
        },
        {
            "name": "apply_finger_grip",
            "description": "손가락 그립 프리셋(open, relaxed, fist, sword, trigger, point, peace)과 개별 손가락 굽힘·벌림을 활성 레이어에 키로 찍습니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "apply_limits": { "type": "boolean" },
                    "hand": { "type": "string", "enum": ["right", "left", "both"] },
                    "preset": { "type": "string", "enum": ["open", "relaxed", "fist", "sword", "trigger", "point", "peace"] },
                    "time": { "type": "number" },
                    "thumb": { "type": "number" },
                    "index": { "type": "number" },
                    "middle": { "type": "number" },
                    "ring": { "type": "number" },
                    "pinky": { "type": "number" },
                    "spread": { "type": "number" }
                }
            }
        },
        {
            "name": "apply_chain_curve",
            "description": "척추·꼬리·날개·망토 같은 본 체인에 부드러운 C-커브, S-커브, 사인파를 적용해 키를 찍습니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "apply_limits": { "type": "boolean" },
                    "bones": { "type": "array", "items": {"oneOf":[{"type":"string"},{"type":"integer","minimum":0}]}, "minItems": 1 },
                    "time": { "type": "number" },
                    "pitch_deg": { "type": "number" },
                    "yaw_deg": { "type": "number" },
                    "s_curve_deg": { "type": "number" },
                    "wave_phase": { "type": "number" }
                },
                "required": ["bones"]
            }
        },
        {
            "name": "bake_auto_physics",
            "description": "공중 중력 포물선, 접지 지지점 밸런스, 가속 관성 상체 기울기, 무기 질량 보정을 계산해 비파괴 AutoPhysics Override 레이어로 베이크합니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "gravity": { "type": "number" },
                    "blend": { "type": "number" },
                    "lean_strength": { "type": "number" },
                    "balance_strength": { "type": "number" },
                    "weapon_mass_kg": { "type": "number" },
                    "floor_y": { "type": "number" }
                }
            }
        },
        {
            "name": "analyze_dynamics",
            "description": "활성 클립의 움직임을 수치로 잽니다(읽기 전용). strike_bone은 때리는 본(예: hand_l) 또는 prop_tip(무기 끝)이고, reference_clip은 서 있는 키를 잴 클립 이름(예: Stand, 0초 자세. 생략하면 모델의 기준 자세)입니다. _h는 선 골반 높이로 나눈 값, _hs는 초당 골반 높이입니다. standing_pelvis_h(m), strike_rel_peak_hs(골반에서 본 최고 속도), strike_world_peak_hs, strike_peak_frame, accel_1f_ratio(타격 직전 1/30초 사이에 빨라진 배수. 크면 툭 튐), pelvis_peak_frame, pelvis_lead_frames(+면 골반이 손보다 먼저. 클립 FPS와 상관없이 30FPS 프레임 수), pelvis_advance_h(타격까지 앞으로 간 거리), pelvis_drop_pct, stance_width_hit_h(타격 때 발 사이), follow_hold_frames(끝까지 뻗은 뒤 버틴 프레임. 30FPS 프레임 수), ball_min_y_m(발끝 최저 높이), body_keys_median·body_key_density_pct(본마다 찍은 키의 가운데 값과 전체 프레임 대비 비율. 성긴지 확인), isolated_spikes_count(한 프레임만 튄 곳), subframe_spikes_count·subframe_spikes(모든 본을 0.5프레임 간격으로 보아 튀었다 돌아온 곳. 심한 순 8개, value는 position이면 cm, rotation이면 도. 0이어야 정상), one_way_snaps_count·one_way_snaps(때리는 본과 거기 달린 본을 뺀 몸의 본이 한 프레임에 다른 자리로 옮겨 가 그대로 머문 곳. 큰 순 8개, frame은 옮겨 간 첫 프레임, step_cm과 앞뒤 프레임의 prev_cm·next_cm. 0이어야 정상), wrist_roll_warnings(손이 아래팔을 축으로 기준 자세에서 돌아간 각도가 이상한 곳. kind는 excessive_roll=한 프레임에 75도 초과, large_roll_span=클립 안의 최대와 최소 차이 110도 초과, fast_roll_step=한 프레임에 28도(30fps) 넘게 돎), euler_flip_warnings(set_key_tangent로 회전 기울기를 준 구간에서 키 사이의 회전이 두 키를 잇는 가장 짧은 길에서 20도 넘게 벗어난 곳. 빙글 돎), twist_order_warnings(팔뚝 트위스트 본이 손과 반대로 돌거나(opposite_sign) 팔꿈치 쪽이 손목 쪽보다 10도 넘게 더 돈(inverted_order) 곳), 이 세 목록은 각각 최대 8개이고 모두 비어 있어야 합격, pre_hit_speed_dips(타격 직전 3프레임 안에서 속도가 앞 프레임의 75% 밑으로 떨어진 곳. 멈칫함), ball_ground_slip_cm(땅에 닿은 발볼이 1/30초에 밀린 최대 거리), layer_keys_max·constraint_target_keys_max(레이어와 고정 목표점에 숨은 키의 최대 수). 없는 본의 값은 null입니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "strike_bone": {},
                    "reference_clip": { "type": "string" }
                }
            }
        },
        {
            "name": "score_genre",
            "description": "활성 클립을 장르별(locomotion 이동, idle_acting 대기·연기, hit_reaction 피격, quadruped 사족보행) 기준으로 채점하고 개선 조언을 돌려줍니다(읽기 전용).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "genre": { "type": "string", "enum": ["locomotion", "idle_acting", "hit_reaction", "quadruped"] }
                },
                "required": ["genre"]
            }
        },
        {
            "name": "apply_style_transfer",
            "description": "무거움(heavy), 민첩함(agile), 피로·부상(fatigued), 과장도(exaggeration)를 비파괴 StyleTransfer Override 레이어로 적용합니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "heavy": { "type": "number" },
                    "agile": { "type": "number" },
                    "fatigued": { "type": "number" },
                    "exaggeration": { "type": "number" }
                }
            }
        },
        {
            "name": "smart_inbetween",
            "description": "성긴 블로킹 키들 사이에 예비동작(anticipation), 곡선 브레이크다운, 오버슈트(overshoot)를 자동 생성해 비파괴 SmartInbetween Override 레이어로 넣습니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "anticipation": { "type": "number" },
                    "overshoot": { "type": "number" }
                }
            }
        },
        {
            "name": "evaluate_motion_quality",
            "description": "W00 동작 품질 진단 및 전달 왕복 검사기. 전환 경계 각속도 차이(deg/s), 발 밀림(mm·다리길이%), 바닥 관통(mm), 무게중심 지지 다각형 이탈(mm), 무기 파지 오차(mm), 프로젝트·FBX(unreal/unity/both) 왕복 위치·회전 및 1/4프레임 오차를 읽기 전용으로 측정합니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "clip_index": { "type": "integer", "minimum": 0 },
                    "boundary_s": { "type": "number", "minimum": 0.0, "description": "전환 각속도 차이를 잴 경계 시각(초)" },
                    "bones": { "type": "array", "items": { "oneOf": [{ "type": "string" }, { "type": "integer", "minimum": 0 }] } },
                    "floor_y": { "type": "number", "default": 0.0 },
                    "virtual_ground_vel_mps": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3, "description": "제자리 보행의 가상 지면 속도 [x,y,z](m/s)" },
                    "weapon_mass_kg": { "type": "number", "minimum": 0.0, "maximum": 100.0, "default": 0.0 },
                    "prop_index": { "type": "integer", "minimum": 0 },
                    "prop_name": { "type": "string" },
                    "primary_hand": { "oneOf": [{ "type": "string" }, { "type": "integer", "minimum": 0 }] },
                    "secondary_hand": { "oneOf": [{ "type": "string" }, { "type": "integer", "minimum": 0 }] },
                    "primary_hand_local": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 },
                    "secondary_hand_local": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 },
                    "prop_primary_local": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 },
                    "grip_windows": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "required": ["start_s", "end_s"],
                            "properties": {
                                "start_s": { "type": "number", "minimum": 0.0 },
                                "end_s": { "type": "number", "minimum": 0.0 },
                                "prop_local_start": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 },
                                "prop_local_end": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 },
                                "blend_s": { "type": "number", "minimum": 0.0, "maximum": 1.0 }
                            }
                        }
                    },
                    "check_project_roundtrip": { "type": "boolean", "default": true },
                    "fbx_roundtrip": { "type": "string", "enum": ["unreal", "unity", "both"], "description": "실제 FBX 내보내기·재수입 왕복 오차와 뼈대 보존을 함께 검사합니다." },
                    "fbx_anim_only": { "type": "boolean", "default": false }
                }
            }
        },
        {
            "name": "motion_quality",
            "description": "동작 품질 자동 보정 통합 계약(preview/apply/toggle_all/clear_all). 원본 키와 잠근 본을 건드리지 않고 전용 Quality Override 레이어에 기록하며, expected_version으로 미리보기 이후 변경 충돌을 차단합니다. operation: transition, stride, grip, motion_warp, orientation_warp, slope_warp, leaning, hit_reaction, active_ragdoll, look_at, motion_filter, balance, breathing. 작업별 세부 옵션은 최상위(평면) 또는 params 객체(중첩) 어느 쪽에 넣어도 해당 전용 도구 스키마로 동일하게 검증합니다(중복 충돌 금지).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "operation": { "type": "string", "enum": ["transition", "stride", "grip", "motion_warp", "orientation_warp", "slope_warp", "leaning", "hit_reaction", "active_ragdoll", "look_at", "motion_filter", "balance", "breathing"] },
                    "mode": { "type": "string", "enum": ["preview", "apply", "toggle_all", "clear_all"], "default": "preview" },
                    "clip_index": { "type": "integer", "minimum": 0 },
                    "expected_version": { "type": "string", "description": "preview가 반환한 input_version. 일치하지 않으면 적용을 거부합니다." },
                    "enabled": { "type": "boolean", "description": "mode=toggle_all일 때 모든 Quality 레이어를 한 번에 켜거나 끕니다." },
                    "params": { "type": "object", "additionalProperties": true, "description": "작업별 세부 파라미터 객체(최상위 평면 인자와 동일 스키마로 검증)." }
                }
            }
        },
        {
            "name": "inertialize_transition",
            "description": "W01 전환 관성(Inertialization) 및 속도 연결. 경계 시각 전후의 자세·각속도 끊김을 오버슈트 없이 부드럽게 감쇠해 전용 Quality 레이어에 굽습니다. 타격 창·급정지 보호 구간과 접지 발을 보존합니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "mode": { "type": "string", "enum": ["preview", "apply"], "default": "apply" },
                    "clip_index": { "type": "integer", "minimum": 0 },
                    "expected_version": { "type": "string" },
                    "boundary_s": { "type": "number", "minimum": 0.0, "default": 0.5, "description": "전환 경계 시각(초)" },
                    "boundaries_s": { "type": "array", "items": { "type": "number", "minimum": 0.0 }, "description": "여러 경계 시각(초) 목록" },
                    "decay_s": { "type": "number", "minimum": 0.0, "maximum": 5.0, "default": 0.15, "description": "감쇠 시간(초). 0이면 변경 없음." },
                    "bones": { "type": "array", "items": { "oneOf": [{ "type": "string" }, { "type": "integer", "minimum": 0 }] } },
                    "locked_bones": { "type": "array", "items": { "oneOf": [{ "type": "string" }, { "type": "integer", "minimum": 0 }] } },
                    "protected_ranges_s": { "type": "array", "items": { "type": "array", "items": { "type": "number" }, "minItems": 2, "maxItems": 2 }, "description": "타격 창·의도된 급정지 등 보호 구간 [[시작, 끝], ...]" },
                    "include_root": { "type": "boolean", "default": false },
                    "velocity_match": { "type": "boolean", "default": true },
                    "no_overshoot": { "type": "boolean", "default": true },
                    "preserve_contacts": { "type": "boolean", "default": true },
                    "floor_y": { "type": "number", "default": 0.0 },
                    "apply_limits": { "type": "boolean", "default": true }
                }
            }
        },
        {
            "name": "warp_stride",
            "description": "W02 접촉 유지 보폭 보정(Stride Warping + Speed Planting). 수동 마커 우선·히스테리시스 자동 접지 판정으로 지지발을 고정하고 유각기 발 보폭을 비율에 맞게 조절합니다. 사람형·사족 모두 지원합니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "mode": { "type": "string", "enum": ["preview", "apply"], "default": "apply" },
                    "clip_index": { "type": "integer", "minimum": 0 },
                    "expected_version": { "type": "string" },
                    "stride_ratio": { "type": "number", "minimum": 0.3, "maximum": 2.0, "default": 1.0, "description": "목표 보폭 비율(예: 0.9, 1.0, 1.1). 다리 도달 한계를 넘으면 자동 제한 후 보고합니다." },
                    "blend_s": { "type": "number", "minimum": 0.0, "maximum": 1.0, "default": 0.05 },
                    "in_place": { "type": "boolean", "default": false, "description": "제자리 보행 여부. true면 virtual_ground_vel_mps 지정 필요." },
                    "floor_y": { "type": "number", "default": 0.0 },
                    "virtual_ground_vel_mps": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 },
                    "enter_height_m": { "type": "number", "minimum": 0.005, "maximum": 0.5, "default": 0.045 },
                    "exit_height_m": { "type": "number", "minimum": 0.005, "maximum": 0.5, "default": 0.085 },
                    "enter_speed_mps": { "type": "number", "minimum": 0.01, "maximum": 3.0, "default": 0.28 },
                    "exit_speed_mps": { "type": "number", "minimum": 0.01, "maximum": 3.0, "default": 0.50 },
                    "min_stance_s": { "type": "number", "minimum": 0.01, "maximum": 1.0, "default": 0.06 },
                    "foot_bones": { "type": "array", "items": { "oneOf": [{ "type": "string" }, { "type": "integer", "minimum": 0 }] } },
                    "manual_contacts": {
                        "type": "array",
                        "description": "수동 접지 구간 목록(지정된 발은 자동 히스테리시스 대신 이 구간과 피벗 본을 우선 사용).",
                        "items": {
                            "type": "object",
                            "required": ["bone_index", "start_time", "end_time"],
                            "properties": {
                                "bone_index": { "oneOf": [{ "type": "string" }, { "type": "integer", "minimum": 0 }] },
                                "start_time": { "type": "number", "minimum": 0.0 },
                                "end_time": { "type": "number", "minimum": 0.0 },
                                "pivot_bone": { "oneOf": [{ "type": "string" }, { "type": "integer", "minimum": 0 }, { "type": "null" }] }
                            }
                        }
                    },
                    "locked_bones": { "type": "array", "items": { "oneOf": [{ "type": "string" }, { "type": "integer", "minimum": 0 }] } },
                    "apply_limits": { "type": "boolean", "default": true }
                }
            }
        },
        {
            "name": "bake_weapon_grip_inertia",
            "description": "W03 무기 관성 + 양손 파지 복원 및 파지 전환 통합. 주손 관성 계산 후 무기 월드 위치를 갱신하고 지정 구간에서만 보조 손 IK를 손잡이에 다시 맞춥니다(한손 무기에 보조 손 강제 없음, 도달 불가 시 차단).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "mode": { "type": "string", "enum": ["preview", "apply"], "default": "apply" },
                    "clip_index": { "type": "integer", "minimum": 0 },
                    "expected_version": { "type": "string" },
                    "prop_index": { "type": "integer", "minimum": 0 },
                    "prop_name": { "type": "string" },
                    "primary_hand": { "oneOf": [{ "type": "string" }, { "type": "integer", "minimum": 0 }] },
                    "secondary_hand": { "oneOf": [{ "type": "string" }, { "type": "integer", "minimum": 0 }] },
                    "primary_hand_local": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 },
                    "secondary_hand_local": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 },
                    "prop_primary_local": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 },
                    "grip_windows": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "required": ["start_s", "end_s"],
                            "properties": {
                                "start_s": { "type": "number", "minimum": 0.0 },
                                "end_s": { "type": "number", "minimum": 0.0 },
                                "prop_local_start": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 },
                                "prop_local_end": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 },
                                "blend_s": { "type": "number", "minimum": 0.0, "maximum": 1.0, "default": 0.06 }
                            }
                        }
                    },
                    "enable_inertia": { "type": "boolean", "default": true },
                    "mass_kg": { "type": "number", "minimum": 0.1, "maximum": 50.0, "default": 2.5 },
                    "weapon_length_m": { "type": "number", "minimum": 0.15, "maximum": 5.0, "default": 1.2 },
                    "stiffness": { "type": "number", "minimum": 0.5, "maximum": 500.0 },
                    "damping_ratio": { "type": "number", "minimum": 0.02, "maximum": 2.5 },
                    "max_lag_deg": { "type": "number", "minimum": 1.0, "maximum": 90.0 },
                    "hit_times_s": { "type": "array", "items": { "type": "number", "minimum": 0.0 } },
                    "locked_bones": { "type": "array", "items": { "oneOf": [{ "type": "string" }, { "type": "integer", "minimum": 0 }] } },
                    "check_torso_collision": { "type": "boolean", "default": true },
                    "apply_limits": { "type": "boolean", "default": true }
                }
            }
        },
        {
            "name": "warp_motion_target",
            "description": "Motion Warping: 지정 구간 [start_s, end_s] 동안 루트 이동·회전을 부드러운 최소저크 곡선으로 보정해 목표 좌표(target_pos)와 방향(target_yaw_deg)에 정확히 도달하게 합니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "mode": { "type": "string", "enum": ["preview", "apply"], "default": "apply" },
                    "clip_index": { "type": "integer", "minimum": 0 },
                    "expected_version": { "type": "string" },
                    "start_s": { "type": "number", "minimum": 0.0 },
                    "end_s": { "type": "number", "minimum": 0.0 },
                    "target_pos": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 },
                    "warp_translation": { "type": "boolean", "default": true },
                    "warp_y": { "type": "boolean", "default": false },
                    "target_yaw_deg": { "type": "number", "minimum": -180.0, "maximum": 180.0 },
                    "preserve_post_offset": { "type": "boolean", "default": true },
                    "mover_bone": { "oneOf": [{ "type": "string" }, { "type": "integer", "minimum": 0 }] },
                    "locked_bones": { "type": "array", "items": { "oneOf": [{ "type": "string" }, { "type": "integer", "minimum": 0 }] } }
                }
            }
        },
        {
            "name": "warp_orientation",
            "description": "Orientation Warping: 이동 방향에 맞춰 골반과 하체를 회전(예: 옆걸음 20~35°)하고 척추·머리를 반대 방향으로 보정해 전방 시선과 조준을 유지합니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "mode": { "type": "string", "enum": ["preview", "apply"], "default": "apply" },
                    "clip_index": { "type": "integer", "minimum": 0 },
                    "expected_version": { "type": "string" },
                    "yaw_deg": { "type": "number", "minimum": -75.0, "maximum": 75.0, "default": 25.0 },
                    "pelvis_weight": { "type": "number", "minimum": 0.0, "maximum": 1.0, "default": 1.0 },
                    "spine_counter_weight": { "type": "number", "minimum": 0.0, "maximum": 1.0, "default": 0.75 },
                    "head_counter_weight": { "type": "number", "minimum": 0.0, "maximum": 1.0, "default": 1.0 },
                    "lock_feet": { "type": "boolean", "default": true },
                    "floor_y": { "type": "number", "default": 0.0 },
                    "locked_bones": { "type": "array", "items": { "oneOf": [{ "type": "string" }, { "type": "integer", "minimum": 0 }] } },
                    "apply_limits": { "type": "boolean", "default": true }
                }
            }
        },
        {
            "name": "warp_slope",
            "description": "Slope Warping: 오르막·내리막 경사각(slope_deg)에 맞춰 골반 높이, 양다리 IK, 발목 기울기를 자동 보정합니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "mode": { "type": "string", "enum": ["preview", "apply"], "default": "apply" },
                    "clip_index": { "type": "integer", "minimum": 0 },
                    "expected_version": { "type": "string" },
                    "slope_deg": { "type": "number", "minimum": -45.0, "maximum": 45.0, "default": 15.0 },
                    "slope_dir_deg": { "type": "number", "minimum": -180.0, "maximum": 180.0, "default": 0.0 },
                    "pelvis_adapt": { "type": "number", "minimum": 0.0, "maximum": 1.0, "default": 0.85 },
                    "ankle_align": { "type": "number", "minimum": 0.0, "maximum": 1.0, "default": 0.80 },
                    "floor_y": { "type": "number", "default": 0.0 },
                    "locked_bones": { "type": "array", "items": { "oneOf": [{ "type": "string" }, { "type": "integer", "minimum": 0 }] } },
                    "apply_limits": { "type": "boolean", "default": true }
                }
            }
        },
        {
            "name": "apply_procedural_lean",
            "description": "Procedural Leaning: 루트 가감속과 급회전 구심 가속도에서 자연스러운 앞뒤·좌우 몸 기울기를 계산해 척추에 적용합니다(이중 기울기 방지 지원).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "mode": { "type": "string", "enum": ["preview", "apply"], "default": "apply" },
                    "clip_index": { "type": "integer", "minimum": 0 },
                    "expected_version": { "type": "string" },
                    "accel_lean_deg": { "type": "number", "minimum": 0.0, "maximum": 45.0, "default": 18.0 },
                    "turn_lean_deg": { "type": "number", "minimum": 0.0, "maximum": 45.0, "default": 22.0 },
                    "max_lean_deg": { "type": "number", "minimum": 0.0, "maximum": 60.0, "default": 25.0 },
                    "smooth_s": { "type": "number", "minimum": 0.0, "maximum": 0.5, "default": 0.12 },
                    "avoid_double_lean": { "type": "boolean", "default": true },
                    "locked_bones": { "type": "array", "items": { "oneOf": [{ "type": "string" }, { "type": "integer", "minimum": 0 }] } },
                    "apply_limits": { "type": "boolean", "default": true }
                }
            }
        },
        {
            "name": "generate_hit_reaction",
            "description": "Procedural Hit Reaction: 피격 부위(chest/head/shoulder_l/shoulder_r/pelvis 또는 본 이름)와 충격 방향·세기에 따라 연쇄 반동과 감쇠 회복 동작을 레이어에 자동 생성합니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "mode": { "type": "string", "enum": ["preview", "apply"], "default": "apply" },
                    "clip_index": { "type": "integer", "minimum": 0 },
                    "expected_version": { "type": "string" },
                    "hit_region": { "type": "string", "default": "shoulder_r" },
                    "hit_bone": { "oneOf": [{ "type": "string" }, { "type": "integer", "minimum": 0 }] },
                    "direction_world": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 },
                    "hit_time_s": { "type": "number", "minimum": 0.0, "default": 0.2 },
                    "strength": { "type": "number", "minimum": 0.1, "maximum": 3.0, "default": 1.0 },
                    "rise_s": { "type": "number", "minimum": 0.01, "maximum": 1.0, "default": 0.08 },
                    "recovery_s": { "type": "number", "minimum": 0.03, "maximum": 3.0, "default": 0.38 },
                    "cascade_delay_s": { "type": "number", "minimum": 0.0, "maximum": 0.2, "default": 0.02 },
                    "shift_pelvis": { "type": "boolean", "default": true },
                    "locked_bones": { "type": "array", "items": { "oneOf": [{ "type": "string" }, { "type": "integer", "minimum": 0 }] } },
                    "apply_limits": { "type": "boolean", "default": true }
                }
            }
        },
        {
            "name": "bake_active_ragdoll",
            "description": "Active Ragdoll(Physical Animation): PD 스프링·감쇠 제어기로 원본 애니메이션 자세를 유지하려 버티면서 중력과 외부 충격(impulse_world)에 반응하는 물리 동작을 레이어에 굽습니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "mode": { "type": "string", "enum": ["preview", "apply"], "default": "apply" },
                    "clip_index": { "type": "integer", "minimum": 0 },
                    "expected_version": { "type": "string" },
                    "bones": { "type": "array", "items": { "oneOf": [{ "type": "string" }, { "type": "integer", "minimum": 0 }] } },
                    "start_s": { "type": "number", "minimum": 0.0 },
                    "end_s": { "type": "number", "minimum": 0.0 },
                    "stiffness": { "type": "number", "minimum": 2.0, "maximum": 400.0, "default": 65.0 },
                    "damping_ratio": { "type": "number", "minimum": 0.1, "maximum": 3.0, "default": 0.85 },
                    "muscle_strength": { "type": "number", "minimum": 0.05, "maximum": 1.0, "default": 0.75 },
                    "gravity_scale": { "type": "number", "minimum": 0.0, "maximum": 2.5, "default": 0.35 },
                    "impulse_world": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 },
                    "impulse_time_s": { "type": "number", "minimum": 0.0 },
                    "blend_s": { "type": "number", "minimum": 0.0, "maximum": 1.0, "default": 0.08 },
                    "locked_bones": { "type": "array", "items": { "oneOf": [{ "type": "string" }, { "type": "integer", "minimum": 0 }] } },
                    "apply_limits": { "type": "boolean", "default": true }
                }
            }
        },
        {
            "name": "apply_look_at",
            "description": "Look At / Aim Offset: 3D 목표 좌표(target_world) 또는 조준 각도(aim_yaw_deg, aim_pitch_deg)에 맞춰 척추·목·머리·눈에 시선 회전을 분배합니다(후방 표적 급회전 방지 포함).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "mode": { "type": "string", "enum": ["preview", "apply"], "default": "apply" },
                    "clip_index": { "type": "integer", "minimum": 0 },
                    "expected_version": { "type": "string" },
                    "target_world": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 },
                    "aim_yaw_deg": { "type": "number", "minimum": -90.0, "maximum": 90.0, "default": 25.0 },
                    "aim_pitch_deg": { "type": "number", "minimum": -60.0, "maximum": 60.0, "default": 0.0 },
                    "start_s": { "type": "number", "minimum": 0.0 },
                    "end_s": { "type": "number", "minimum": 0.0 },
                    "blend_s": { "type": "number", "minimum": 0.0, "maximum": 1.0, "default": 0.12 },
                    "spine_weight": { "type": "number", "minimum": 0.0, "maximum": 1.0, "default": 0.30 },
                    "neck_weight": { "type": "number", "minimum": 0.0, "maximum": 1.0, "default": 0.25 },
                    "head_weight": { "type": "number", "minimum": 0.0, "maximum": 1.0, "default": 0.45 },
                    "eye_weight": { "type": "number", "minimum": 0.0, "maximum": 1.0, "default": 0.60 },
                    "max_yaw_deg": { "type": "number", "minimum": 10.0, "maximum": 130.0, "default": 85.0 },
                    "max_pitch_deg": { "type": "number", "minimum": 5.0, "maximum": 80.0, "default": 45.0 },
                    "locked_bones": { "type": "array", "items": { "oneOf": [{ "type": "string" }, { "type": "integer", "minimum": 0 }] } },
                    "apply_limits": { "type": "boolean", "default": true }
                }
            }
        },
        {
            "name": "filter_motion_noise",
            "description": "One-Euro 속도 적응형 모션 필터링: 저속 구간의 떨림·노이즈만 강하게 줄이고 고속 타격의 최고 속도는 보존합니다(양방향 zero-phase 지원).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "mode": { "type": "string", "enum": ["preview", "apply"], "default": "apply" },
                    "clip_index": { "type": "integer", "minimum": 0 },
                    "expected_version": { "type": "string" },
                    "min_cutoff_hz": { "type": "number", "minimum": 0.1, "maximum": 30.0, "default": 2.5 },
                    "beta": { "type": "number", "minimum": 0.0, "maximum": 5.0, "default": 0.35 },
                    "d_cutoff_hz": { "type": "number", "minimum": 0.1, "maximum": 20.0, "default": 1.0 },
                    "bones": { "type": "array", "items": { "oneOf": [{ "type": "string" }, { "type": "integer", "minimum": 0 }] } },
                    "locked_bones": { "type": "array", "items": { "oneOf": [{ "type": "string" }, { "type": "integer", "minimum": 0 }] } },
                    "start_s": { "type": "number", "minimum": 0.0 },
                    "end_s": { "type": "number", "minimum": 0.0 },
                    "filter_root": { "type": "boolean", "default": false },
                    "filter_root_translation": { "type": "boolean", "default": false },
                    "zero_phase": { "type": "boolean", "default": true },
                    "apply_limits": { "type": "boolean", "default": true }
                }
            }
        },
        {
            "name": "balance_center_of_mass",
            "description": "지지 다각형 기반 무게중심(CoM) 균형 보정: 디딘 발이 이루는 지지 다각형 밖으로 벗어난 무게중심을 안쪽으로 부드럽게 이동시키고 발을 IK로 고정합니다(공중 프레임 자동 제외).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "mode": { "type": "string", "enum": ["preview", "apply"], "default": "apply" },
                    "clip_index": { "type": "integer", "minimum": 0 },
                    "expected_version": { "type": "string" },
                    "strength": { "type": "number", "minimum": 0.0, "maximum": 1.0, "default": 0.65 },
                    "floor_y": { "type": "number", "default": 0.0 },
                    "weapon_mass_kg": { "type": "number", "minimum": 0.0, "maximum": 100.0, "default": 0.0 },
                    "lock_feet": { "type": "boolean", "default": true },
                    "max_shift_m": { "type": "number", "minimum": 0.01, "maximum": 0.5, "default": 0.18 },
                    "locked_bones": { "type": "array", "items": { "oneOf": [{ "type": "string" }, { "type": "integer", "minimum": 0 }] } },
                    "apply_limits": { "type": "boolean", "default": true }
                }
            }
        },
        {
            "name": "apply_breathing_layer",
            "description": "독립 호흡·미세 흔들림(Procedural Breathing): 흉곽·쇄골·어깨의 위상차 호흡과 미세한 체중 이동을 전용 레이어에 굽습니다. 루프 정수 주기 맞춤 및 발·손 고정 IK를 지원합니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "mode": { "type": "string", "enum": ["preview", "apply"], "default": "apply" },
                    "clip_index": { "type": "integer", "minimum": 0 },
                    "expected_version": { "type": "string" },
                    "breaths_per_min": { "type": "number", "minimum": 2.0, "maximum": 120.0, "default": 15.0 },
                    "chest_deg": { "type": "number", "minimum": 0.0, "maximum": 12.0, "default": 2.8 },
                    "shoulder_deg": { "type": "number", "minimum": 0.0, "maximum": 10.0, "default": 1.8 },
                    "sway_m": { "type": "number", "minimum": 0.0, "maximum": 0.08, "default": 0.008 },
                    "phase_offset": { "type": "number", "minimum": 0.0, "maximum": 6.29, "default": 0.0 },
                    "seamless_loop": { "type": "boolean", "default": true },
                    "lock_feet": { "type": "boolean", "default": true },
                    "lock_hands": { "type": "boolean", "default": false },
                    "locked_bones": { "type": "array", "items": { "oneOf": [{ "type": "string" }, { "type": "integer", "minimum": 0 }] } },
                    "apply_limits": { "type": "boolean", "default": true }
                }
            }
        },
        {
            "name": "batch",
            "description": "여러 도구를 차례로 한 번에 부릅니다. calls: [{name, arguments}]. 다음 호출이 앞의 답을 봐야 정해지는 것이 아니면 하나씩 부르지 말고 묶으세요(예: solve_ik 키 여러 개, 불러오기와 붙이기와 확인). 하나가 실패하면 거기서 멈춥니다. quiet:true면 마지막 결과와 실패만 돌려줍니다. 내보내기는 모든 호출이 성공한 뒤 한꺼번에 파일이 생기고, 하나라도 실패하면 아무 파일도 남지 않습니다. 그래서 내보낸 파일을 읽는 호출은 다음 batch로 나누세요.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "calls": { "type": "array", "items": { "type": "object" }, "minItems": 1 },
                    "quiet": { "type": "boolean" }
                },
                "required": ["calls"]
            }
        }
    ])
}

fn tip_end_schema() -> Value {
    json!({ "description": "때리거나 쏘는 끝의 방향(무기 로컬 축). 생략하면 원점에서 더 먼 끝으로 추정하므로, 가운데를 잡는 장대나 활은 지정하세요.", "oneOf": [
        { "type": "string", "enum": ["+x", "-x", "+y", "-y", "+z", "-z"] },
        { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 }
    ] })
}

fn grip_range_schema() -> Value {
    json!({ "description": "손으로 잡는 구간. 무기 긴 축의 로컬 좌표 [시작, 끝](m). 지정하면 이 구간이 먼저 닿은 타격은 불합격입니다.", "type": "array", "items": { "type": "number" }, "minItems": 2, "maxItems": 2 })
}

/// The first thing wrong with `args` against a tool's schema. A misspelt or misshapen argument would
/// otherwise be dropped without a word, and the call would report success for something else.
pub fn check_args(schema: &Value, args: &Value) -> Result<(), String> {
    if schema["properties"].get("operation").is_some()
        && schema["properties"].get("params").is_some()
        && schema["properties"].get("expected_version").is_some()
    {
        return super::policy::validate_motion_quality_args(args);
    }
    let given = args.as_object().ok_or("arguments는 객체여야 합니다.")?;
    for k in schema["required"].as_array().into_iter().flatten().filter_map(Value::as_str) {
        if given.get(k).is_none_or(Value::is_null) {
            return Err(format!("{k} 인자가 필요합니다."));
        }
    }
    for (k, v) in given.iter().filter(|(_, v)| !v.is_null()) {
        let Some(want) = schema["properties"].get(k) else {
            let names: Vec<&str> = schema["properties"].as_object().into_iter().flatten().map(|(n, _)| n.as_str()).collect();
            return Err(format!("모르는 인자입니다: {k}. 쓸 수 있는 인자: {}", if names.is_empty() { "없음".to_string() } else { names.join(", ") }));
        };
        check_value(k, want, v)?;
    }
    Ok(())
}

fn check_value(name: &str, want: &Value, v: &Value) -> Result<(), String> {
    if let Some(choices) = want["oneOf"].as_array() {
        let ok = choices.iter().filter(|c| check_value(name, c, v).is_ok()).count();
        if ok != 1 {
            return Err(format!("{name}: 허용된 형식 중 하나와 일치해야 합니다(받은 값 {v})."));
        }
        return Ok(());
    }
    // `["number", "null"]`: a null argument never gets here, so the first type decides.
    let kind = want["type"].as_str().or(want["type"][0].as_str()).unwrap_or("");
    let fits = match kind {
        "string" => v.is_string(),
        "number" => v.is_number(),
        "integer" => v.is_u64() || (want["minimum"].as_f64().is_some_and(|m| m < 0.0) && v.is_i64()),
        "boolean" => v.is_boolean(),
        "array" => v.is_array(),
        "object" => v.is_object(),
        _ => true,
    };
    if !fits {
        return Err(format!("{name}: {kind} 형식이어야 합니다(받은 값 {v})."));
    }
    if let Some(num) = v.as_f64() {
        if !num.is_finite() {
            return Err(format!("{name}: 유한한 숫자여야 합니다."));
        }
        if let Some(min) = want["minimum"].as_f64() {
            if num < min {
                return Err(format!("{name}: 최소값 {min} 이상이어야 합니다(받은 값 {v})."));
            }
        }
        if let Some(max) = want["maximum"].as_f64() {
            if num > max {
                return Err(format!("{name}: 최대값 {max} 이하이어야 합니다(받은 값 {v})."));
            }
        }
    }
    if let Some(choices) = want["enum"].as_array().filter(|c| !c.contains(v)) {
        let names: Vec<&str> = choices.iter().filter_map(Value::as_str).collect();
        return Err(format!("{name}에 쓸 수 없는 값입니다: {v}. 쓸 수 있는 값: {}", names.join(", ")));
    }
    for (i, x) in v.as_array().into_iter().flatten().enumerate() {
        check_value(&format!("{name}[{i}]"), &want["items"], x)?;
    }
    let len = v.as_array().map_or(0, Vec::len) as u64;
    match (want["minItems"].as_u64(), want["maxItems"].as_u64()) {
        (Some(a), Some(b)) if len < a || len > b => Err(format!("{name}에는 값이 {a}개 있어야 하는데 {len}개입니다.")),
        (Some(a), None) if len < a => Err(format!("{name}에는 값이 {a}개 이상 있어야 합니다.")),
        _ => Ok(()),
    }
}

fn notify_timing_schema() -> Value {
    let mut fields = json!(crate::session::notify_draft::Timing::default());
    for (name, value) in fields.as_object_mut().unwrap() {
        let min = if name.ends_with("_duration") { 1 } else { -5000 };
        *value = json!({"type":"number", "minimum":min, "maximum":5000, "default":value});
    }
    fields
}

pub fn with_scene(mut tools: Value) -> Value {
    for t in tools.as_array_mut().into_iter().flatten() {
        t["inputSchema"]["properties"]["scene"] = json!({
            "type": "string",
            "description": "여러 작업자가 이 서버를 함께 쓸 때 자기 장면의 이름. 이름마다 모델·클립이 따로 있습니다. 쓰기 시작하면 모든 호출에 같은 이름을 넣으세요. 창이 열려 있으면 해당 이름의 작업실(Room)에서 격리 실행됩니다."
        });
    }
    tools
}

pub fn completion_rejected(name: &str, result: &Value) -> bool {
    match name {
        "finalize_slash" | "finalize_motion" => result["status"] != "finalized",
        "run_production_checks" => result["status"] != "passed",
        _ => false,
    }
}
pub fn guide(args:&Value)->Value {
                // What follows this heading is for people who work on the program.
                let attack = GUIDE.split("## 기준표 다시 만들기").next().unwrap_or(GUIDE);
                json!(match args["topic"].as_str() {
                    Some("upper_body") => UPPER_GUIDE,
                    Some("general") => GENERAL_GUIDE,
                    Some("review") => REVIEW_GUIDE,
                    Some("combat") => include_str!("../../../../docs/설명서/공격시안.md"),
                    Some("quality") => QUALITY_GUIDE,
                    _ => attack,
                })
}
pub fn normalize(args:&Value)->Value {
        let mut args = args.clone();
        for (deg, rad) in [("yaw_deg", "yaw"), ("pitch_deg", "pitch")] {
            if let Some(d) = args[deg].as_f64() {
                args[rad] = json!(d.to_radians());
            }
        }
        // Looking straight down the camera has no up side left, so stop just short of it.
        if let Some(p) = args["pitch"].as_f64() {
            args["pitch"] = json!(p.clamp(-1.55, 1.55));
        }
args
}

/// Tool-aware argument normalization: only `capture_viewport` aliases `yaw_deg`/`pitch_deg` into
/// radian `yaw`/`pitch` camera angles so bone/quality tools with `yaw_deg` never gain spurious `yaw`.
pub fn normalize_for_tool(name: &str, args: &Value) -> Value {
    if name == "capture_viewport" {
        normalize(args)
    } else {
        args.clone()
    }
}
