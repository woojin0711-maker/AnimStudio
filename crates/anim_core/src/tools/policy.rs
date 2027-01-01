use super::tool_definitions;
use serde_json::{json, Value};
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolRisk {
    ReadOnly,
    Mutate,
    DestructiveOrExternal,
}
use ToolRisk::*;
pub const RISKS: &[(&str, ToolRisk)] = &[
    ("list_rooms", ReadOnly),
    ("create_room", DestructiveOrExternal),
    ("merge_room_clips", DestructiveOrExternal),
    ("close_room", DestructiveOrExternal),
    ("get_scene_info", ReadOnly),
    ("load_model", DestructiveOrExternal),
    ("load_anim", DestructiveOrExternal),
    ("open_project", DestructiveOrExternal),
    ("save_project", DestructiveOrExternal),
    ("set_time", Mutate),
    ("select_bone", Mutate),
    ("get_bone_pose", ReadOnly),
    ("set_bone_pose", Mutate),
    ("pose_upper_body", Mutate),
    ("analyze_upper_body", ReadOnly),
    ("polish_upper_body", Mutate),
    ("solve_ik", Mutate),
    ("add_layer", Mutate),
    ("set_layer_weight", Mutate),
    ("select_layer", Mutate),
    ("delete_layer", DestructiveOrExternal),
    ("delete_keys", DestructiveOrExternal),
    ("reduce_keys", DestructiveOrExternal),
    ("extract_root_motion", Mutate),
    ("bake_layers", DestructiveOrExternal),
    ("pin_bone_range", Mutate),
    ("snap_to_floor", Mutate),
    ("align_bone", Mutate),
    ("mirror_pose", Mutate),
    ("smooth_range", Mutate),
    ("fix_flips", Mutate),
    ("set_auto_fix", Mutate),
    ("get_auto_fix", ReadOnly),
    ("trim_clip", DestructiveOrExternal),
    ("edit_curves", Mutate),
    ("isolate_items", Mutate),
    ("set_interpolation", Mutate),
    ("list_keys", ReadOnly),
    ("set_key_kind", Mutate),
    ("retime_segments", Mutate),
    ("check_loop", ReadOnly),
    ("make_seamless_loop", Mutate),
    ("make_in_place", Mutate),
    ("undo", DestructiveOrExternal),
    ("redo", DestructiveOrExternal),
    ("capture_viewport", DestructiveOrExternal),
    ("submit_production_intent", DestructiveOrExternal),
    ("run_production_checks", Mutate),
    ("get_production_status", ReadOnly),
    ("export_glb", DestructiveOrExternal),
    ("export_fbx", DestructiveOrExternal),
    ("list_presets", DestructiveOrExternal),
    ("save_mesh_preset", DestructiveOrExternal),
    ("save_anim_preset", DestructiveOrExternal),
    ("apply_anim_preset", DestructiveOrExternal),
    ("auto_foot_lock", Mutate),
    ("retarget_anim", DestructiveOrExternal),
    ("select_clip", Mutate),
    ("delete_clip", DestructiveOrExternal),
    ("duplicate_clip", Mutate),
    ("rename_clip", Mutate),
    ("sample_bone_curve", ReadOnly),
    ("copy_range", Mutate),
    ("compose_motion", DestructiveOrExternal),
    ("refine_motion", DestructiveOrExternal),
    ("attack_profile", ReadOnly),
    ("preview_attack", ReadOnly),
    ("list_motion_styles", ReadOnly),
    ("preview_motion_style", ReadOnly),
    ("lock_motion_style", DestructiveOrExternal),
    ("analyze_manifold", ReadOnly),
    ("validate_motion", ReadOnly),
    ("finalize_motion", ReadOnly),
    ("lock_slash", DestructiveOrExternal),
    ("validate_slash", ReadOnly),
    ("finalize_slash", ReadOnly),
    ("review_attack", ReadOnly),
    ("review_motion", ReadOnly),
    ("score_motion", ReadOnly),
    ("animation_guide", ReadOnly),
    ("review_intent", ReadOnly),
    ("read_pose_as_plan", ReadOnly),
    ("list_markers", ReadOnly),
    ("add_marker", Mutate),
    ("check_body_limits", ReadOnly),
    ("apply_body_limits", Mutate),
    ("get_prop_bones", ReadOnly),
    ("set_prop_transform", Mutate),
    ("set_prop_bone_pose", Mutate),
    ("attach_prop", DestructiveOrExternal),
    ("curl_fingers", Mutate),
    ("detach_prop", DestructiveOrExternal),
    ("stitch_clips", DestructiveOrExternal),
    ("bake_spring_physics", Mutate),
    ("keep_above_floor", Mutate),
    ("make_gait", DestructiveOrExternal),
    ("hold_with_both_hands", Mutate),
    ("new_clip", Mutate),
    ("set_key_ease", Mutate),
    ("set_key_tangent", Mutate),
    ("get_key_tangent", ReadOnly),
    ("fit_speed_bezier", Mutate),
    ("apply_hitstop", Mutate),
    ("offset_chain_keys", Mutate),
    ("push_pull_pose", Mutate),
    ("bake_auto_twist", Mutate),
    ("list_constraints", ReadOnly),
    ("add_constraint", Mutate),
    ("remove_constraint", DestructiveOrExternal),
    ("bake_constraints", Mutate),
    ("export_bvh", DestructiveOrExternal),
    ("export_usda", DestructiveOrExternal),
    ("batch_export", DestructiveOrExternal),
    ("export_notifies", DestructiveOrExternal),
    ("list_morphs", ReadOnly),
    ("set_morph", Mutate),
    ("auto_blink", Mutate),
    ("auto_lipsync", DestructiveOrExternal),
    ("get_joint_limit", ReadOnly),
    ("set_joint_limit", Mutate),
    ("set_main_joint", Mutate),
    ("get_main_joints", ReadOnly),
    ("apply_finger_grip", Mutate),
    ("apply_chain_curve", Mutate),
    ("bake_auto_physics", Mutate),
    ("analyze_dynamics", ReadOnly),
    ("score_genre", ReadOnly),
    ("apply_style_transfer", Mutate),
    ("smart_inbetween", Mutate),
    ("evaluate_motion_quality", ReadOnly),
    ("motion_quality", Mutate),
    ("inertialize_transition", Mutate),
    ("warp_stride", Mutate),
    ("bake_weapon_grip_inertia", Mutate),
    ("warp_motion_target", Mutate),
    ("warp_orientation", Mutate),
    ("warp_slope", Mutate),
    ("apply_procedural_lean", Mutate),
    ("generate_hit_reaction", Mutate),
    ("bake_active_ragdoll", Mutate),
    ("apply_look_at", Mutate),
    ("filter_motion_noise", Mutate),
    ("balance_center_of_mass", Mutate),
    ("apply_breathing_layer", Mutate),
    ("batch", DestructiveOrExternal),
];
pub fn risk(name: &str) -> Option<ToolRisk> {
    RISKS.iter().find(|x| x.0 == name).map(|x| x.1)
}
/// A read-only preview can import obstacles. Keep the base classification
/// for edit/undo semantics, and elevate the permission for this invocation.
pub fn invocation_risk(name: &str, args: &Value) -> Option<ToolRisk> {
    if name == "discover_tools" {
        return Some(ReadOnly);
    }
    let base = risk(name)?;
    if name == "set_joint_limit"
        || ["path", "out_dir", "wav_path", "keep_clear"]
            .iter()
            .any(|k| args.get(*k).is_some())
    {
        Some(DestructiveOrExternal)
    } else {
        Some(base)
    }
}
pub fn tools() -> &'static [Value] {
    static LIST: OnceLock<Value> = OnceLock::new();
    LIST.get_or_init(|| {
        let mut catalog = tool_definitions();
        for tool in catalog.as_array_mut().unwrap() {
            if !crate::session::is_room_tool(tool["name"].as_str().unwrap()) {
                tool["inputSchema"]["properties"]["scene"] = json!({
                    "type":"string","description":"기존 작업실 이름. 생략하면 현재 작업실에서 실행합니다."
                });
            }
        }
        catalog
    }).as_array().unwrap()
}
pub fn definition(name: &str) -> Option<&'static Value> {
    tools().iter().find(|t| t["name"] == name)
}
pub fn discovery() -> Value {
    json!({"name":"discover_tools","description":"Find AnimStudio tools by partial English name or Korean description. Use the returned cursor as offset for the next page.",
       "inputSchema":{"type":"object","properties":{"query":{"type":"string","maxLength":100},"offset":{"type":"integer","minimum":0,"maximum":145}}}})
}
pub fn search(args: &Value) -> Value {
    let q = args["query"].as_str().unwrap_or("").to_lowercase();
    let offset = args["offset"].as_u64().unwrap_or(0) as usize;
    let hits: Vec<_> = tools()
        .iter()
        .filter(|t| {
            ["name", "description"]
                .iter()
                .any(|&k| t[k].as_str().unwrap_or("").to_lowercase().contains(&q))
        })
        .collect();
    let results:Vec<_>=hits.iter().skip(offset).take(8).map(|t|json!({"name":t["name"],"description":t["description"].as_str().unwrap_or("").chars().take(130).collect::<String>(),"required":t["inputSchema"]["required"]})).collect();
    json!({"matches":results,"more":offset+results.len()<hits.len()})
}
/// Normalize declared fields only. Preserve explicit nullable values (floor_y).
pub fn chat_args(name: &str, mut args: Value) -> Result<Value, String> {
    fn clean(s: &Value, v: &mut Value, depth: usize) {
        if depth > 24 {
            return;
        }
        match v {
            Value::Object(o) => o.retain(|k, x| {
                let Some(sub) = s["properties"].get(k) else {
                    return true;
                };
                if x.is_null()
                    && sub["type"].is_string()
                    && sub["type"] != "null"
                    && !s["required"]
                        .as_array()
                        .is_some_and(|r| r.iter().any(|n| n == k))
                {
                    return false;
                }
                clean(sub, x, depth + 1);
                true
            }),
            Value::Array(items) => {
                for item in items {
                    clean(&s["items"], item, depth + 1)
                }
            }
            Value::Number(n)
                if n.is_f64()
                    && (s["type"] == "integer"
                        || s["oneOf"]
                            .as_array()
                            .is_some_and(|a| a.iter().any(|x| x["type"] == "integer"))
                        || s["type"]
                            .as_array()
                            .is_some_and(|a| a.iter().any(|x| x == "integer"))) =>
            {
                if let Some(x) = n.as_f64().filter(|x| x.fract() == 0. && x.abs() <= 1e10) {
                    *v = json!(x as i64)
                }
            }
            _ => {}
        }
    }
    fn canonical(name: &str, args: &mut Value) {
        if let Some(o) = args.as_object_mut() {
            if o.get("scene").is_some_and(|v| v.is_null() || v == "") {
                o.remove("scene");
            }
        }
        if name == "discover_tools" {
            clean(&discovery()["inputSchema"], args, 0)
        } else if let Some(t) = definition(name) {
            clean(&t["inputSchema"], args, 0)
        }
    }
    fn reject_quality_explicit_null(name: &str, v: &Value) -> Result<(), String> {
        if !is_motion_quality_tool(name) {
            return Ok(());
        }
        if !v.is_object() {
            return Err("arguments는 JSON 객체({})여야 합니다(null 불가).".into());
        }
        fn check_nulls(s: &Value, v: &Value, path: &str, depth: usize) -> Result<(), String> {
            if depth > 24 {
                return Ok(());
            }
            match v {
                Value::Object(o) => {
                    for (k, x) in o {
                        if depth == 0 && k == "scene" {
                            continue;
                        }
                        let Some(sub) = s["properties"].get(k) else {
                            continue;
                        };
                        let key_path = if path.is_empty() {
                            k.clone()
                        } else {
                            format!("{path}.{k}")
                        };
                        if x.is_null() && sub["type"].is_string() && sub["type"] != "null" {
                            return Err(format!(
                                "{key_path}에 null을 넣을 수 없습니다(생략하거나 유효한 값을 전달하세요)."
                            ));
                        }
                        check_nulls(sub, x, &key_path, depth + 1)?;
                    }
                }
                Value::Array(items) => {
                    for (idx, item) in items.iter().enumerate() {
                        let elem_path = format!("{path}[{idx}]");
                        if item.is_null()
                            && s["items"]["type"].is_string()
                            && s["items"]["type"] != "null"
                        {
                            return Err(format!(
                                "{elem_path}에 null을 넣을 수 없습니다(유효한 값을 전달하세요)."
                            ));
                        }
                        check_nulls(&s["items"], item, &elem_path, depth + 1)?;
                    }
                }
                _ => {}
            }
            Ok(())
        }
        if name == "motion_quality" {
            if let Some(pv) = v.get("params") {
                if !pv.is_object() {
                    return Err("params는 JSON 객체({})여야 합니다(null 불가).".into());
                }
            }
        }
        if let Some(def) = definition(name) {
            check_nulls(&def["inputSchema"], v, "", 0)?;
        }
        Ok(())
    }
    reject_quality_explicit_null(name, &args)?;
    if name == "batch" {
        if let Some(calls) = args.get("calls").and_then(Value::as_array) {
            for c in calls {
                if let Some(n) = c["name"].as_str() {
                    if let Some(v) = c.get("arguments") {
                        reject_quality_explicit_null(n, v)?;
                    }
                }
            }
        }
    }
    canonical(name, &mut args);
    if name == "batch" {
        if let Some(calls) = args.get_mut("calls").and_then(Value::as_array_mut) {
            for c in calls {
                if let Some(n) = c["name"].as_str().map(str::to_owned) {
                    if let Some(v) = c.get_mut("arguments") {
                        canonical(&n, v)
                    }
                }
            }
        }
    }
    validate(name, &args)?;
    Ok(args)
}
pub fn normalize_and_validate_motion_quality(
    args: &Value,
) -> Result<(String, Option<crate::motion_quality::QualityOp>, Value), String> {
    if args.to_string().len() > 262144 {
        return Err("invalid arguments".into());
    }
    let obj = args.as_object().ok_or("arguments는 객체여야 합니다.")?;
    if let Some(sc) = obj.get("scene") {
        if !sc.is_null() {
            crate::session::room_name(sc.as_str().ok_or("scene은 문자열이어야 합니다.")?)?;
        }
    }
    let mode = match obj.get("mode") {
        None => "preview".to_string(),
        Some(Value::Null) => return Err("mode에 null을 넣을 수 없습니다.".into()),
        Some(v) => v
            .as_str()
            .ok_or("mode는 문자열이어야 합니다.")?
            .to_ascii_lowercase(),
    };
    if !matches!(mode.as_str(), "preview" | "apply" | "toggle_all" | "clear_all") {
        return Err(format!(
            "mode는 preview, apply, toggle_all, clear_all 중 하나여야 합니다: '{mode}'"
        ));
    }
    if let Some(pv) = obj.get("params") {
        if !pv.is_object() {
            return Err("params는 JSON 객체({})여야 합니다(null 불가).".into());
        }
    }

    if matches!(mode.as_str(), "toggle_all" | "clear_all") {
        let mut out = serde_json::Map::new();
        out.insert("mode".into(), json!(mode));
        for (k, v) in obj {
            if k == "mode" || k == "scene" {
                continue;
            }
            if v.is_null() {
                return Err(format!("{mode} 모드에서 '{k}'에 null을 넣을 수 없습니다."));
            }
            match k.as_str() {
                "clip_index" => {
                    if !v.is_u64() {
                        return Err("clip_index는 0 이상의 정수여야 합니다.".into());
                    }
                    out.insert(k.clone(), v.clone());
                }
                "enabled" if mode == "toggle_all" => {
                    if !v.is_boolean() {
                        return Err("enabled는 true 또는 false여야 합니다.".into());
                    }
                    out.insert(k.clone(), v.clone());
                }
                "operation" => {
                    let s = v.as_str().ok_or("operation은 문자열이어야 합니다.")?;
                    crate::motion_quality::QualityOp::parse(s)?;
                }
                _ => {
                    return Err(format!(
                        "{mode} 모드에서는 '{k}' 인자를 사용할 수 없습니다."
                    ));
                }
            }
        }
        return Ok((mode, None, Value::Object(out)));
    }

    let op_str = obj
        .get("operation")
        .and_then(Value::as_str)
        .ok_or_else(|| "operation 파라미터가 필요합니다.".to_string())?;
    let op = crate::motion_quality::QualityOp::parse(op_str)?;

    let mut merged = serde_json::Map::new();
    for (k, v) in obj {
        if k == "operation" || k == "params" || k == "scene" {
            continue;
        }
        merged.insert(k.clone(), v.clone());
    }
    if let Some(nested_val) = obj.get("params") {
        let nested = nested_val
            .as_object()
            .ok_or("params는 JSON 객체({})여야 합니다(null 불가).")?;
        for (k, v) in nested {
            if matches!(
                k.as_str(),
                "mode" | "operation" | "params" | "scene" | "clip_index" | "expected_version" | "enabled"
            ) {
                return Err(format!("params 안에 라우팅 인자 '{k}'를 넣을 수 없습니다."));
            }
            if merged.contains_key(k) {
                return Err(format!(
                    "중복된 인자 '{k}'가 최상위와 params에 모두 지정되었습니다. 한 곳에만 넣으세요."
                ));
            }
            merged.insert(k.clone(), v.clone());
        }
    }

    if let Some(pid) = merged.remove("prop_id") {
        if op != crate::motion_quality::QualityOp::Grip {
            return Err(format!(
                "prop_id는 grip 작업에서만 사용할 수 있습니다(현재 작업: {}).",
                op.as_str()
            ));
        }
        if merged.contains_key("prop_index") || merged.contains_key("prop_name") {
            return Err("prop_id는 prop_index 또는 prop_name과 함께 지정할 수 없습니다.".into());
        }
        if let Some(idx) = pid.as_u64() {
            merged.insert("prop_index".into(), json!(idx));
        } else if let Some(name) = pid.as_str().filter(|s| !s.trim().is_empty()) {
            merged.insert("prop_name".into(), json!(name));
        } else {
            return Err(format!(
                "prop_id는 0 이상의 정수 또는 비어 있지 않은 문자열이어야 합니다(받은 값 {pid})."
            ));
        }
    }
    if merged.contains_key("prop_index") && merged.contains_key("prop_name") {
        return Err("prop_index와 prop_name을 함께 지정할 수 없습니다. 하나만 지정하세요.".into());
    }

    merged.insert("mode".into(), json!(mode));
    let merged_val = Value::Object(merged);
    let typed_schema = &definition(op.tool_name())
        .ok_or_else(|| format!("내부 스키마를 찾지 못했습니다: {}", op.tool_name()))?["inputSchema"];
    strict(typed_schema, &merged_val, 0)?;
    Ok((mode, Some(op), merged_val))
}

/// Returns true for all 15 motion-quality tools (`motion_quality`, `evaluate_motion_quality`,
/// and the 13 dedicated per-operation tools). Used by MCP entry points to reject explicit `null`
/// `arguments` instead of coercing them to `{}`.
pub fn is_motion_quality_tool(name: &str) -> bool {
    matches!(name, "motion_quality" | "evaluate_motion_quality")
        || crate::motion_quality::QualityOp::from_tool_name(name).is_some()
}

pub fn validate_motion_quality_args(args: &Value) -> Result<(), String> {
    normalize_and_validate_motion_quality(args).map(|_| ())
}

pub fn validate(name: &str, args: &Value) -> Result<(), String> {
    if args.to_string().len() > 262144 || !args.is_object() {
        return Err("invalid arguments".into());
    }
    if name == "discover_tools" {
        return strict(&discovery()["inputSchema"], args, 0);
    }
    if name == "motion_quality" {
        return validate_motion_quality_args(args);
    }
    let schema = &definition(name).ok_or("unknown tool")?["inputSchema"];
    strict(schema, args, 0)?;
    if matches!(name, "bake_weapon_grip_inertia" | "evaluate_motion_quality")
        && args.get("prop_index").is_some_and(|v| !v.is_null())
        && args.get("prop_name").is_some_and(|v| !v.is_null())
    {
        return Err("prop_index와 prop_name을 함께 지정할 수 없습니다. 하나만 지정하세요.".into());
    }
    if let Some(items) = args.get("keep_clear") {
        for item in items.as_array().ok_or("keep_clear")? {
            if item["path"].as_str().is_none_or(|s| s.trim().is_empty()) {
                return Err("keep_clear.path".into());
            }
        }
    }
    if name == "batch" {
        let calls = args["calls"].as_array().ok_or("calls")?;
        if calls.is_empty() || calls.len() > 16 {
            return Err("batch size".into());
        }
        for c in calls {
            let n = c["name"].as_str().ok_or("name")?;
            if n == "batch"
                || n == "discover_tools"
                || c.as_object()
                    .unwrap()
                    .keys()
                    .any(|k| k != "name" && k != "arguments")
            {
                return Err("invalid batch".into());
            }
            validate(n, c.get("arguments").unwrap_or(&json!({})))?;
        }
    }
    Ok(())
}
fn strict(s: &Value, v: &Value, d: usize) -> Result<(), String> {
    if d > 24 {
        return Err("depth".into());
    }
    if let Some(c) = s["oneOf"].as_array() {
        if c.iter().filter(|x| strict(x, v, d + 1).is_ok()).count() != 1 {
            return Err("oneOf".into());
        }
    }
    let fits = |k: &str| match k {
        "null" => v.is_null(),
        "object" => v.is_object(),
        "array" => v.is_array(),
        "integer" => v.is_u64() || v.is_i64(),
        "string" => v.is_string(),
        "boolean" => v.is_boolean(),
        "number" => v.is_number(),
        _ => false,
    };
    if s["type"].as_str().is_some_and(|k| !fits(k))
        || s["type"]
            .as_array()
            .is_some_and(|a| !a.iter().any(|k| fits(k.as_str().unwrap_or(""))))
        || s["enum"].as_array().is_some_and(|a| !a.contains(v))
    {
        return Err(format!(
            "자료형 또는 허용값 확인 {}",
            s.get("enum").unwrap_or(&s["type"])
        ));
    }
    match v {
        Value::Object(o) => {
            for k in s["required"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
            {
                if v[k].is_null() {
                    return Err(format!("required: {k}"));
                }
            }
            for (k, x) in o {
                if k == "scene" {
                    if d != 0 {
                        return Err("묶음의 작업실은 batch에 지정하세요.".into());
                    }
                    crate::session::room_name(x.as_str().ok_or("scene")?)?;
                }
                // Resource bounds are checked even on open-ended plans.
                if let Some(num) = x.as_f64() {
                    if (matches!(k.as_str(), "width" | "height" | "resolution") && num > 8192.)
                        || (k == "fps" && !(1.0..=240.).contains(&num))
                        || (matches!(k.as_str(), "duration" | "duration_s" | "time" | "end_time")
                            && num.abs() > 3600.)
                        || (matches!(k.as_str(), "samples" | "steps" | "iterations" | "count")
                            && num.abs() > 10000.)
                    {
                        return Err(format!("{k} · 처리 한도 초과"));
                    }
                }
                let sub = s["properties"].get(k);
                if sub.is_none()
                    && (d == 0
                        || s["additionalProperties"] == false
                        || (s["properties"].is_object() && s["additionalProperties"] != true))
                {
                    return Err(format!(
                        "알 수 없는 인자 '{}'",
                        if k.len() <= 48 && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                        {
                            k
                        } else {
                            "?"
                        }
                    ));
                }
                strict(sub.unwrap_or(&Value::Null), x, d + 1).map_err(|reason| {
                    if sub.is_some() {
                        format!("{k} · {reason}")
                    } else {
                        reason
                    }
                })?;
            }
        }
        Value::Array(a) => {
            let n = a.len() as u64;
            if n > 4096
                || n < s["minItems"].as_u64().unwrap_or(0)
                || n > s["maxItems"].as_u64().unwrap_or(4096)
            {
                return Err("length".into());
            }
            for x in a {
                strict(&s["items"], x, d + 1)?
            }
        }
        Value::Number(n) => {
            let x = n.as_f64().ok_or("number")?;
            if !x.is_finite()
                || x.abs() > 1e10
                || s["minimum"].as_f64().is_some_and(|a| x < a)
                || s["maximum"].as_f64().is_some_and(|b| x > b)
            {
                return Err("range".into());
            }
        }
        Value::String(x) => {
            if x.contains('\0')
                || x.len() > 16384
                || x.chars().count() as u64 > s["maxLength"].as_u64().unwrap_or(16384)
            {
                return Err("string".into());
            }
        }
        _ => {}
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn all_registered_tools_have_a_risk_class() {
        let mut names = std::collections::BTreeSet::new();
        let mut counts = [0usize; 3];
        assert_eq!(tools().len(), 145);
        assert_eq!(RISKS.len(), 145);
        for t in tools() {
            let n = t["name"].as_str().unwrap();
            assert!(names.insert(n));
            let r = risk(n).unwrap();
            counts[r as usize] += 1;
            assert!(invocation_risk(n, &json!({})).is_some());
        }
        assert_eq!(counts, [35, 71, 39]);
        assert!(validate("unknown", &json!({})).is_err());
    }
    #[test]
    fn gait_and_complete_array_schemas() {
        validate("make_gait",&json!({"plan":{"name":"walk","speed":1.3,"period":0.85,"direction_deg":20,"cross_m":0.04,"fps":60}})).unwrap();
        fn visit(node: &Value) {
            if node["type"] == "array" {
                assert!(node["items"].is_object(), "{node}")
            }
            match node {
                Value::Object(o) => o.values().for_each(visit),
                Value::Array(a) => a.iter().for_each(visit),
                _ => (),
            }
        }
        for tool in tools() {
            visit(&tool["inputSchema"])
        }
    }
    #[test]
    fn chat_normalization_preserves_security() {
        for scene in [Value::Null, json!("")] {
            assert_eq!(
                chat_args(
                    "capture_viewport",
                    json!({"scene":scene,"path":null,"width":512.0})
                )
                .unwrap(),
                json!({"width":512})
            );
        }
        assert!(chat_args("capture_viewport", json!({"width":512.5})).is_err());
        assert!(chat_args("get_scene_info", json!({"scene":"other"})).is_ok());
        assert!(chat_args("get_scene_info", json!({"scene":"bad\nroom"})).is_err());
        assert!(chat_args("validate_motion", json!({"foo":null}))
            .unwrap_err()
            .contains("foo"));
        assert!(chat_args("export_fbx", json!({"path":null})).is_err());
        assert!(chat_args(
            "batch",
            json!({"calls":[{"name":"get_scene_info","arguments":{"scene":"other"}}]})
        )
        .is_err());
    }
    #[test]
    fn strict_arguments() {
        for (n, a) in [
            ("unknown", json!({})),
            ("get_scene_info", json!({"scene":null})),
            ("get_scene_info", json!({"bones":3})),
            ("batch", json!({"calls":[{"name":"batch"}]})),
            ("merge_room_clips", json!({"from_room":"x","clips":[-1]})),
        ] {
            assert!(validate(n, &a).is_err(), "{n}")
        }
        assert!(validate("get_scene_info", &json!({"bones":false})).is_ok());
        assert_eq!(
            search(&json!({"query":"get_scene_info"}))["matches"][0]["name"],
            "get_scene_info"
        );
    }
}

#[cfg(test)]
#[test]
fn catalog_declared_arguments_are_compatible() {
    fn sample(schema: &Value) -> Value {
        if let Some(v) = schema["enum"].get(0) {
            return v.clone();
        }
        if let Some(v) = schema["oneOf"].get(0) {
            return sample(v);
        }
        let kind = schema["type"]
            .as_str()
            .or_else(|| schema["type"][0].as_str());
        match kind {
            Some("object") => {
                let mut obj = json!({});
                for key in schema["required"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                {
                    obj[key] = sample(&schema["properties"][key]);
                }
                obj
            }
            Some("array") => Value::Array(vec![
                sample(&schema["items"]);
                schema["minItems"].as_u64().unwrap_or(1) as usize
            ]),
            Some("boolean") => json!(true),
            Some("integer" | "number") => schema.get("minimum").cloned().unwrap_or(json!(1)),
            _ => json!("example"),
        }
    }
    let mut count = 0;
    for t in tools() {
        let n = t["name"].as_str().unwrap();
        let schema = &t["inputSchema"];
        let mut args = sample(schema);
        for (k, sub) in schema["properties"].as_object().into_iter().flatten() {
            if (n == "motion_quality" && k == "enabled")
                || (matches!(n, "bake_weapon_grip_inertia" | "evaluate_motion_quality") && k == "prop_name")
            {
                continue;
            }
            args[k] = match k.as_str() {
                "calls" => json!([{"name":"get_scene_info","arguments":{}}]),
                "keep_clear" => json!([{"path":"asset.glb"}]),
                "fps" => json!(60),
                _ => sample(sub),
            };
        }
        let clean = chat_args(n, args.clone()).unwrap_or_else(|e| panic!("{n} {args} {e}"));
        super::check_args(schema, &clean).unwrap_or_else(|e| panic!("{n} {e}"));
        count += 1;
    }
    assert_eq!(count, 145);
}
