use super::*;
pub fn label(name: &str) -> &'static str {
    match name {
        "list_rooms" => "작업실 목록 보기",
        "create_room" => "작업실 만들기",
        "merge_room_clips" => "작업실 클립 합치기",
        "close_room" => "작업실 닫기",
        "get_scene_info" => "장면 정보 확인",
        "load_model" => "모델 불러오기",
        "load_anim" => "동작 불러오기",
        "open_project" => "프로젝트 열기",
        "save_project" => "프로젝트 저장",
        "set_time" => "재생 위치 이동",
        "select_bone" => "본 선택",
        "get_bone_pose" => "본 자세 확인",
        "set_bone_pose" => "본 자세 바꾸기",
        "pose_upper_body" => "상체 자세 잡기",
        "analyze_upper_body" => "상체 분석",
        "polish_upper_body" => "상체 다듬기",
        "solve_ik" => "손발 위치 맞추기",
        "add_layer" => "레이어 추가",
        "set_layer_weight" => "레이어 강도 조절",
        "select_layer" => "레이어 선택",
        "delete_layer" => "레이어 삭제",
        "delete_keys" => "키 삭제",
        "reduce_keys" => "키 줄이기",
        "extract_root_motion" => "이동 경로 분리",
        "bake_layers" => "레이어 합치기",
        "pin_bone_range" => "구간 동안 본 고정",
        "snap_to_floor" => "바닥에 맞추기",
        "align_bone" => "본 방향 맞추기",
        "mirror_pose" => "자세 좌우 반전",
        "smooth_range" => "구간 부드럽게 만들기",
        "fix_flips" => "회전 뒤집힘 고치기",
        "set_auto_fix" => "자동 보정 설정",
        "get_auto_fix" => "자동 보정 확인",
        "trim_clip" => "클립 자르기",
        "edit_curves" => "곡선 편집",
        "isolate_items" => "선택 항목 분리",
        "set_interpolation" => "키 사이 움직임 설정",
        "list_keys" => "키 목록 확인",
        "set_key_kind" => "키 종류 바꾸기",
        "retime_segments" => "구간 시간 조절",
        "check_loop" => "반복 연결 검사",
        "make_seamless_loop" => "반복 연결 다듬기",
        "make_in_place" => "제자리 동작 만들기",
        "undo" => "되돌리기",
        "redo" => "다시 실행",
        "capture_viewport" => "화면 캡처",
        "submit_production_intent" => "제작 의도 제출",
        "run_production_checks" => "제작 품질 검사",
        "get_production_status" => "제작 상태 확인",
        "export_glb" => "GLB 내보내기",
        "export_fbx" => "FBX 내보내기",
        "list_presets" => "프리셋 목록 보기",
        "save_mesh_preset" => "메시 프리셋 저장",
        "save_anim_preset" => "동작 프리셋 저장",
        "apply_anim_preset" => "동작 프리셋 적용",
        "auto_foot_lock" => "발 미끄러짐 줄이기",
        "retarget_anim" => "다른 뼈대에 동작 적용",
        "select_clip" => "클립 선택",
        "delete_clip" => "클립 삭제",
        "duplicate_clip" => "클립 복제",
        "rename_clip" => "클립 이름 변경",
        "sample_bone_curve" => "본 움직임 측정",
        "copy_range" => "구간 복사",
        "compose_motion" => "동작 만들기",
        "refine_motion" => "동작 다듬기",
        "attack_profile" => "공격 체형 분석",
        "preview_attack" => "공격 미리 보기",
        "list_motion_styles" => "동작 유형 보기",
        "preview_motion_style" => "동작 유형 미리 보기",
        "lock_motion_style" => "동작 유형 고정",
        "analyze_manifold" => "움직임 분포 분석",
        "validate_motion" => "동작 검증",
        "finalize_motion" => "동작 최종 검사",
        "lock_slash" => "베기 설정 고정",
        "validate_slash" => "베기 검증",
        "finalize_slash" => "베기 최종 검사",
        "review_attack" => "공격 검토",
        "review_motion" => "동작 검토",
        "score_motion" => "동작 점수 확인",
        "animation_guide" => "제작 안내 확인",
        "review_intent" => "제작 의도 검토",
        "read_pose_as_plan" => "자세를 계획으로 읽기",
        "list_markers" => "표시점 확인",
        "add_marker" => "표시점 추가",
        "check_body_limits" => "신체 한계 검사",
        "apply_body_limits" => "신체 한계 적용",
        "get_prop_bones" => "소품 뼈대 확인",
        "set_prop_transform" => "소품 위치 조절",
        "set_prop_bone_pose" => "소품 본 자세 변경",
        "attach_prop" => "소품 붙이기",
        "curl_fingers" => "손가락 굽히기",
        "detach_prop" => "소품 떼기",
        "stitch_clips" => "클립 이어 붙이기",
        "bake_spring_physics" => "흔들림 키 만들기",
        "keep_above_floor" => "바닥 뚫림 방지",
        "make_gait" => "걸음 동작 만들기",
        "hold_with_both_hands" => "양손으로 잡기",
        "new_clip" => "새 클립 만들기",
        "set_key_ease" => "키 가감속 설정",
        "set_key_tangent" => "곡선 기울기 조절",
        "get_key_tangent" => "곡선 기울기 확인",
        "fit_speed_bezier" => "속도 곡선 맞추기",
        "apply_hitstop" => "타격 순간 멈춤",
        "offset_chain_keys" => "본별 시간차 주기",
        "push_pull_pose" => "자세 강조 조절",
        "bake_auto_twist" => "비틀림 키 만들기",
        "list_constraints" => "제약 목록 보기",
        "add_constraint" => "제약 추가",
        "remove_constraint" => "제약 삭제",
        "bake_constraints" => "제약 결과 키 만들기",
        "export_bvh" => "BVH 내보내기",
        "export_usda" => "USDA 내보내기",
        "batch_export" => "여러 클립 내보내기",
        "export_notifies" => "알림 내보내기",
        "list_morphs" => "표정 목록 보기",
        "set_morph" => "표정 강도 조절",
        "auto_blink" => "눈 깜빡임 만들기",
        "auto_lipsync" => "입 모양 맞추기",
        "get_joint_limit" => "관절 제한 확인",
        "set_joint_limit" => "관절 제한 변경",
        "set_main_joint" => "주요 관절 지정",
        "get_main_joints" => "주요 관절 확인",
        "apply_finger_grip" => "손가락 파지 적용",
        "apply_chain_curve" => "본 체인 곡선 적용",
        "bake_auto_physics" => "물리 결과 키 만들기",
        "analyze_dynamics" => "움직임 분석",
        "score_genre" => "장르 점수 확인",
        "apply_style_transfer" => "동작 스타일 적용",
        "smart_inbetween" => "중간 자세 만들기",
        "evaluate_motion_quality" => "동작 품질 정밀 측정",
        "motion_quality" => "동작 품질 자동 보정",
        "inertialize_transition" => "전환 관성 연결",
        "warp_stride" => "접촉 유지 보폭 조절",
        "bake_weapon_grip_inertia" => "무기 관성·양손 파지 복원",
        "warp_motion_target" => "목표 위치 모션 워핑",
        "warp_orientation" => "이동 방향 하체 회전",
        "warp_slope" => "경사면 다리 맞춤",
        "apply_procedural_lean" => "가감속·회전 몸 기울기",
        "generate_hit_reaction" => "피격 반동 자동 생성",
        "bake_active_ragdoll" => "액티브 래그돌 물리 굽기",
        "apply_look_at" => "시선·조준 맞추기",
        "filter_motion_noise" => "속도 맞춤 떨림 제거",
        "balance_center_of_mass" => "무게중심 균형 맞추기",
        "apply_breathing_layer" => "독립 호흡 레이어 적용",
        "batch" => "여러 작업 실행",

        "discover_tools" => "도구 찾기",
        _ => "알 수 없는 도구",
    }
}
// Nested validation errors carry one or more field names before the reason.
fn korean_schema_error(reason: &str) -> String {
    let (prefix, code) = reason.rsplit_once(" · ").unwrap_or(("", reason));
    let prefix = if prefix.is_empty() {
        String::new()
    } else {
        format!("{prefix} · ")
    };
    if let Some(field) = code.strip_prefix("required: ") {
        return format!("{prefix}필수 항목 '{field}'을 입력하세요.");
    }
    let text = match code {
        "oneOf" => "안내된 입력 형식 중 하나에 맞게 값을 입력하세요.",
        "length" => "목록에 넣은 값의 개수가 허용 범위를 벗어났습니다.",
        "range" => "숫자가 허용 범위를 벗어났습니다.",
        "string" => "글자가 너무 많거나 사용할 수 없는 문자가 있습니다.",
        "depth" => "목록이나 항목이 너무 깊게 중첩되어 있습니다.",
        "keep_clear.path" => "장애물 파일의 경로를 입력하세요.",
        "number" => "숫자로 읽을 수 없는 값입니다.",
        "keep_clear" => "장애물 파일을 목록으로 입력하세요.",
        "calls" => "실행할 도구를 목록으로 입력하세요.",
        "name" => "실행할 도구의 이름을 입력하세요.",
        _ => return reason.to_owned(),
    };
    format!("{prefix}{text}")
}
pub fn blocked(name: &str, reason: &str) -> String {
    let name = if label(name) == "알 수 없는 도구" {
        "?"
    } else {
        name
    };
    if crate::lang::is_english() {
        return format!("{name} blocked · {reason}");
    }
    let reason = match reason {
        "blocked path" | "unsafe path" => "허용되지 않은 경로 형식 또는 보호된 위치",
        "target changed" | "project changed" | "asset changed" => "승인 이후 파일이 변경되었습니다",
        "preset id" => "프리셋 이름에는 문자와 숫자, - 또는 _만 사용할 수 있습니다",
        "keep_clear file type" => "장애물 파일은 GLB, FBX, BVH, glTF만 지원합니다",
        "batch size" => "묶음에 도구 1~16개를 넣으세요",
        "invalid batch" => "지원하지 않는 묶음 형식입니다",
        "file type" => "이 도구에서 지원하지 않는 확장자",
        "send separately" => "묶음에서 사용할 수 없습니다. 따로 요청하세요.",
        "unknown room" => "작업실 목록에서 기존 작업실을 고르거나 먼저 만들어 주세요.",
        "main room" => "기본 작업실(main)은 닫을 수 없습니다. 다른 작업실 이름을 고르세요.",
        "active room" => "현재 작업실은 닫을 수 없습니다. 다른 작업실로 전환한 뒤 요청하세요.",
        "invalid arguments" => "인자 형식 또는 크기 확인",
        "unknown tool" => "등록되지 않은 도구",
        x => x,
    };
    format!(
        "{}({name}) 차단 · {}",
        label(name),
        korean_schema_error(reason)
    )
}
fn fields(v: &Value) -> String {
    let mut pieces = Vec::new();
    if let Some(o) = v.as_object() {
        for (key, korean, unit) in [
            ("name", "", ""),
            ("clip", "클립 ", ""),
            ("role", "역할 ", ""),
            ("action", "동작 ", ""),
            ("purpose", "목적 ", ""),
            ("attack_type", "공격 ", ""),
            ("end_bone", "끝 본 ", ""),
            ("target_world", "목표 ", "m"),
            ("rotation_deg", "회전 ", "도"),
            ("rotate_by_deg", "추가 회전 ", "도"),
            ("rotation_quat", "회전 ", ""),
            ("move_by_world", "이동 ", "m"),
            ("radius_frames", "반경 ", "프레임"),
            ("smoothed", "보정 ", ""),
            ("preset", "프리셋 ", ""),
            ("clips", "클립 ", ""),
            ("clip_index", "클립 번호 ", ""),
            ("spine", "척추 ", ""),
            ("left_arm", "왼팔 ", ""),
            ("right_arm", "오른팔 ", ""),
            ("head", "머리 ", ""),
            ("bone", "본 ", ""),
            ("time", "", "초"),
            ("start", "시작 ", "초"),
            ("end", "끝 ", "초"),
            ("start_time", "시작 ", "초"),
            ("end_time", "끝 ", "초"),
            ("fps", "", "fps"),
            ("duration", "", "초"),
            ("speed", "속도 ", "m/s"),
            ("period", "주기 ", "초"),
            ("target", "목표 ", ""),
            ("rotation", "회전 ", ""),
            ("translation", "이동 ", "m"),
            ("strength", "강도 ", ""),
            ("iterations", "반복 ", "회"),
            ("floor_y", "바닥 ", "m"),
            ("frames", "", "프레임"),
            ("status", "상태 ", ""),
            ("passed", "통과 ", ""),
        ] {
            if let Some(x) = o.get(key) {
                pieces.push(format!("{korean}{x}{unit}"))
            }
        }
        if pieces.len() < 2 {
            for (k, x) in o.iter().take(3) {
                if !pieces.iter().any(|s| s.contains(&x.to_string())) {
                    pieces.push(format!("{k} {x}"))
                }
            }
        }
    }
    pieces.join(", ").chars().take(170).collect()
}
pub fn describe_tool_call(v: &Value) -> String {
    if let Some(role) = v["style"]["action"].as_str() {
        return format!("{} · {}", role, v["purpose"].as_str().unwrap_or(""))
            .chars()
            .take(170)
            .collect();
    }
    fields(v.get("plan").or_else(|| v.get("intent")).unwrap_or(v))
}
pub fn summarize_tool_result(name: &str, v: &Value) -> String {
    if name == "get_scene_info" && v.get("model").is_some() {
        return format!(
            "모델 {}개, 클립 {}개, 현재 {:.2}초",
            usize::from(!v["model"].is_null()),
            v["clip_count"]
                .as_u64()
                .unwrap_or_else(|| v["clips"].as_array().map_or(0, Vec::len) as u64),
            v["play_time"].as_f64().unwrap_or_default()
        );
    }
    let count = |key: &str| v[key].as_array().map(Vec::len);
    match name {
        "get_production_status" | "run_production_checks" => {
            let Some(items) = v["clips"].as_array() else {
                return "클립 검사 결과 없음".into();
            };
            let ok = items.iter().filter(|x| x["status"] == "passed").count();
            let mut parts = vec![format!("통과 {ok}/{}", items.len())];
            for (key, label) in [
                ("no_intent", "미인증(접수 필요)"),
                ("not_checked", "검사 필요"),
                ("unverified", "미확인"),
                ("failed", "실패"),
            ] {
                let n = items.iter().filter(|x| x["status"] == key).count();
                if n > 0 {
                    parts.push(format!("{label} {n}개"));
                }
            }
            return parts.join(" · ");
        }
        "validate_motion" => {
            let state = match v["status"].as_str() {
                Some("passed" | "finalized") => "통과",
                Some("blocked" | "failed") => "미통과",
                _ => "미확인",
            };
            let mut line = state.to_owned();
            if let Some(n) = count("issues").or_else(|| count("problems")) {
                line += &format!(" · 지적 {n}건");
            }
            if let Some(n) = v["blocking_count"].as_u64() {
                line += &format!(" · 차단 {n}건");
            }
            return line;
        }
        "score_motion" => {
            let mut parts = Vec::new();
            if let Some(total) = v["total"].as_f64() {
                parts.push(format!("총점 {total:.0}"));
            }
            for (key, label) in [
                ("contact", "접지"),
                ("flow", "흐름"),
                ("size", "크기"),
                ("weight", "무게감"),
                ("tempo", "박자"),
            ] {
                if let Some(x) = v["groups"][key].as_f64() {
                    parts.push(format!("{label} {x:.0}"));
                }
            }
            return if parts.is_empty() {
                "점수 없음".into()
            } else {
                parts.join(" · ")
            };
        }
        "check_body_limits" => {
            let (Some(frames), Some(counts)) = (v["frames"].as_u64(), v["counts"].as_object())
            else {
                return "신체 한계 측정값 없음".into();
            };
            let n: u64 = counts.values().filter_map(Value::as_u64).sum();
            let note = if v["partial_rig"] == true {
                " · 일부 본만 검사"
            } else {
                ""
            };
            return format!("{frames}프레임 · 한계 위반 {n}건{note}");
        }
        "analyze_upper_body" => {
            let mut line = "상체".to_owned();
            if let Some(x) = v["upper_body_score"].as_f64() {
                line += &format!(" {x:.0}점");
            }
            if let Some(n) = count("issues") {
                line += &format!(" · 지적 {n}건");
            }
            return line;
        }
        "sample_bone_curve" => {
            let n = v["bones"]
                .as_object()
                .map(|o| o.len())
                .or_else(|| count("bones"))
                .unwrap_or_default();
            return format!("본 {n}개 궤적 측정 완료");
        }
        "check_loop" => {
            if let (Some(m), Some(deg)) =
                (v["max_pos_diff_m"].as_f64(), v["max_rot_diff_deg"].as_f64())
            {
                return format!(
                    "처음과 끝의 최대 차이 · 위치 {:.2}cm · 회전 {deg:.2}°",
                    m * 100.
                );
            }
            return "반복 연결 측정값 없음".into();
        }
        _ => {}
    }
    fields(v)
}
#[test]
fn all_tools_named_and_summaries() {
    for t in anim_core::tools::tools() {
        assert_ne!(label(t["name"].as_str().unwrap()), "알 수 없는 도구")
    }
    assert!(
        describe_tool_call(&json!({"plan":{"name":"Walk","speed":1.4,"period":1.0}}))
            .contains("1.4m/s")
    );
    assert!(
        summarize_tool_result("get_scene_info", &json!({"model":{},"clips":[1,2]}))
            .contains("클립 2개")
    );
}

#[test]
fn korean_schema_reasons_keep_the_field_path() {
    for code in [
        "oneOf",
        "length",
        "range",
        "string",
        "depth",
        "keep_clear.path",
        "number",
    ] {
        let detail = korean_schema_error(&format!("plan · target · {code}"));
        assert!(
            detail.starts_with("plan · target · ") && !detail.contains(code),
            "{detail}"
        );
    }
    let missing = korean_schema_error("plan · required: name");
    assert!(missing.contains("필수") && missing.contains("name") && missing.starts_with("plan"));
    assert_eq!(
        korean_schema_error("알 수 없는 인자 'foo'"),
        "알 수 없는 인자 'foo'"
    );
}

#[test]
fn korean_motion_summaries_use_report_fields() {
    for (name, value, expected) in [
        (
            "get_production_status",
            json!({"clips":[{"status":"passed"},{"status":"no_intent"}]}),
            "통과 1/2 · 미인증(접수 필요) 1개",
        ),
        (
            "run_production_checks",
            json!({"clips":[{"status":"failed"}]}),
            "통과 0/1 · 실패 1개",
        ),
        (
            "validate_motion",
            json!({"status":"blocked","issues":[{}],"blocking_count":1}),
            "미통과 · 지적 1건 · 차단 1건",
        ),
        (
            "score_motion",
            json!({"total":77.1,"groups":{"contact":100,"size":46,"flow":85}}),
            "총점 77 · 접지 100 · 흐름 85 · 크기 46",
        ),
        (
            "check_body_limits",
            json!({"frames":61,"counts":{"range":2,"rig":1}}),
            "61프레임 · 한계 위반 3건",
        ),
        (
            "analyze_upper_body",
            json!({"upper_body_score":90,"issues":[{},{}]}),
            "상체 90점 · 지적 2건",
        ),
        (
            "sample_bone_curve",
            json!({"bones":{"root":{},"neck":{}}}),
            "본 2개 궤적 측정 완료",
        ),
        (
            "check_loop",
            json!({"max_pos_diff_m":0.012,"max_rot_diff_deg":2.5}),
            "처음과 끝의 최대 차이 · 위치 1.20cm · 회전 2.50°",
        ),
    ] {
        assert_eq!(summarize_tool_result(name, &value), expected);
    }
}
