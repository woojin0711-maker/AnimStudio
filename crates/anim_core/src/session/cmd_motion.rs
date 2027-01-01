use super::*;

impl AnimSession {
    pub(super) fn cmd_extract_root_motion(&mut self) -> Result<Value, String> {
        let skel = self.model.as_ref().ok_or("로드된 모델이 없습니다.")?.skeleton.clone();
        self.record_history("MCP Extract Root Motion");
        let clip = travel_clip(&skel, self.current_stack_mut().ok_or("활성 클립이 없습니다.")?)?;
        let (root, hips) = extract_root_motion(&skel, clip)?;
        self.sync_working_pose();
        Ok(json!({ "root": skel.bones[root].name, "hips": skel.bones[hips].name }))
    }

    pub(super) fn cmd_auto_foot_lock(&mut self, params: &Value) -> Result<Value, String> {
        let model = self.model.as_ref().ok_or_else(|| "로드된 모델이 없습니다.".to_string())?;
        let (skel, skin) = (model.skeleton.clone(), model.bone_local_skin());
        let size = char_scale(&skel) as f64;
        let cfg = AutoFootLockConfig {
            floor_y: params["floor_y"].as_f64().unwrap_or(0.0) as f32,
            height_threshold: params["height_threshold"].as_f64().unwrap_or(0.06 * size) as f32,
            speed_threshold: params["speed_threshold"].as_f64().unwrap_or(0.18 * size) as f32,
            min_duration: params["min_duration"].as_f64().unwrap_or(0.08),
            blend_time: params["blend_time"].as_f64().unwrap_or(0.05),
        };
        let plants = {
            let st = self
                .current_stack()
                .ok_or_else(|| "활성 클립이 없습니다.".to_string())?;
            detect_foot_plants(&skel, st, Some(&skin), &cfg)
        };
        let plant_count = plants.len();
        if plant_count == 0 {
            let why = if read_body(&skel).feet().next().is_none() {
                "이 캐릭터에서 바닥을 딛는 다리를 찾지 못했습니다."
            } else {
                "발이 바닥 가까이에서 멈춘 구간이 없습니다. 제자리 걷기라면 발이 늘 움직이므로 고정할 것이 없습니다. 아니라면 height_threshold나 speed_threshold를 키우세요."
            };
            return Ok(json!({ "detected_plants": 0, "keyed_frames": 0, "reason": why }));
        }
        let mut next = self.current_stack().unwrap().clone();
        let pin = bake_detected_foot_plants(&skel, &mut next, &plants, cfg.blend_time, self.ik_limits)?;
        self.record_history("MCP Auto Foot-Lock");
        *self.current_stack_mut().unwrap() = next;
        self.sync_working_pose();
        Ok(json!({ "detected_plants": plant_count, "keyed_frames": pin.frames, "max_miss_m": pin.miss, "warning": pin.warning() }))
    }

    pub(super) fn cmd_bake_spring_physics(&mut self, params: &Value) -> Result<Value, String> {
        let model = self
            .model
            .as_ref()
            .ok_or_else(|| "로드된 모델이 없습니다.".to_string())?;
        let skel = model.skeleton.clone();
        let skin = model.bone_local_skin();
        // The colliders edited in the Physics tab (or saved in the project) win over fresh ones.
        let colliders = self
            .colliders
            .clone()
            .filter(|c| !c.is_empty())
            .unwrap_or_else(|| auto_generate_colliders(&skel, &skin));
        let bones: Vec<usize> = if let Some(arr) = params["bones"].as_array() {
            let mut list = Vec::new();
            for v in arr {
                let bi = self.resolve_bone(v)?;
                if !list.contains(&bi) {
                    list.push(bi);
                }
            }
            list
        } else if !self.selected_bones.is_empty() {
            self.selected_bones.clone()
        } else if let Some(bi) = self.selected_bone {
            vec![bi]
        } else {
            return Err("bones 파라미터 또는 선택된 본이 필요합니다.".to_string());
        };
        let mut cfg = SpringChainConfig::default();
        if let Some(v) = params["stiffness"].as_f64() {
            cfg.stiffness = v as f32;
        }
        if let Some(v) = params["damping"].as_f64() {
            cfg.damping = v as f32;
        }
        if let Some(v) = params["gravity_y"].as_f64() {
            cfg.gravity_y = v as f32;
        }
        if let Some(v) = params["wind_strength"].as_f64() {
            cfg.wind_strength = v as f32;
        }
        if let Some(v) = params["wind_turbulence"].as_f64() {
            cfg.wind_turbulence = v as f32;
        }
        if !params["wind_dir"].is_null() {
            cfg.wind_dir = serde_json::from_value(params["wind_dir"].clone())
                .map_err(|_| "wind_dir은 [x, y, z] 숫자 세 개여야 합니다.".to_string())?;
        }
        if let Some(v) = params["gravity_scale"].as_f64() {
            cfg.gravity_scale = v as f32;
        }
        if let Some(v) = params["tip_stiffness_scale"].as_f64() {
            cfg.tip_stiffness_scale = v as f32;
        }
        if let Some(v) = params["loop_warmup_passes"].as_u64() {
            cfg.loop_warmup_passes = v.min(8) as u32;
        }
        if let Some(v) = params["seamless_loop"].as_bool() {
            cfg.seamless_loop = v;
        }
        if let Some(v) = params["use_colliders"].as_bool() {
            cfg.use_colliders = v;
        }
        if let Some(v) = params["cloth_width_m"].as_f64() {
            if !(0.0..=100.0).contains(&v) {
                return Err(format!("cloth_width_m은 0 이상의 미터 값이어야 합니다(받은 값 {v})."));
            }
            cfg.cloth_width_m = v as f32;
        }
        // Left out keeps the floor at 0; an explicit null turns it off.
        if let Some(v) = params.get("floor_y") {
            cfg.floor_y = v.as_f64().map(|y| y as f32);
        }
        let layer_name = params["layer_name"].as_str().map(str::trim);
        if layer_name == Some("") {
            return Err("layer_name이 비어 있습니다. 이름을 넣거나 인자를 빼세요.".to_string());
        }
        let use_subrange = params["start_time"].is_number() || params["end_time"].is_number();
        let range = PhysicsRangeConfig {
            use_subrange,
            start_time: params["start_time"].as_f64().unwrap_or(0.0),
            end_time: params["end_time"]
                .as_f64()
                .unwrap_or_else(|| self.current_stack().map(|s| s.duration()).unwrap_or(1.0)),
            blend_sec: params["blend_sec"].as_f64().unwrap_or(0.08),
        };
        self.record_history("MCP Bake Spring Physics");
        let st = self
            .current_stack_mut()
            .ok_or_else(|| "활성 클립이 없습니다.".to_string())?;
        let (layer_idx, frames) =
            bake_spring_chains_to_layer(&skel, st, &bones, &cfg, &colliders, &range)?;
        if let Some(name) = layer_name {
            st.layers[layer_idx].name = name.to_string();
        }
        let layer_name = st.layers[layer_idx].name.clone();
        self.sync_working_pose();
        Ok(json!({ "layer_index": layer_idx, "layer_name": layer_name, "keyed_frames": frames }))
    }

    pub(super) fn cmd_keep_above_floor(&mut self, params: &Value) -> Result<Value, String> {
        let floor_y = params["floor_y"].as_f64().unwrap_or(0.0) as f32;
        let slide = params["limb_slide"].as_bool().unwrap_or(true);
        let model = self.model.as_ref().ok_or_else(|| "로드된 모델이 없습니다.".to_string())?;
        let skel = model.skeleton.clone();
        let hulls = model.compute_bone_local_hulls();
        self.record_history("MCP Keep Above Floor");
        let st = self.current_stack_mut().ok_or_else(|| "활성 클립이 없습니다.".to_string())?;
        let (frames, bones) = crate::pose_tools::bake_floor_collision_to_stack(&skel, st, Some(&hulls), floor_y, slide);
        self.sync_working_pose();
        let names: Vec<&str> = bones.iter().map(|&b| skel.bones[b].name.as_str()).collect();
        Ok(json!({ "corrected_frames": frames, "bones": names }))
    }

    pub(super) fn cmd_make_gait(&mut self, method: &str, params: &Value, contracted: bool) -> Result<Value, String> {
        let base = match params["base_clip"].as_u64() {
            Some(i) => i as usize,
            None => self.active_stack.ok_or_else(|| "활성 클립이 없습니다. new_clip으로 서 있는 자세의 클립을 먼저 만드세요.".to_string())?,
        };
        let model = self.model.as_ref().ok_or_else(|| "로드된 모델이 없습니다.".to_string())?;
        let stack = self.stacks.get(base).ok_or_else(|| format!("클립 인덱스 범위 초과: {base}"))?;
        let mut gait_plan = params["plan"].clone();
        let request = stack.motion_style.as_ref().map(|v| &v["request"]);
        if let Some(posture) = request.filter(|r| matches!(r["action"].as_str(),
            Some("walk" | "run" | "side_step"))).and_then(|r| r.get("arm_posture")) {
            if gait_plan.get("arm_posture").is_some_and(|v| v != posture) {
                return Err(format!("잠긴 팔 자세 조건과 걸음 계획이 다릅니다. 잠글 때 arm_posture를 {}로 지정하세요.",
                    gait_plan["arm_posture"].as_str().unwrap_or("preserve")));
            }
            if gait_plan.is_object() { gait_plan["arm_posture"] = posture.clone(); }
        }
        let plan = &gait_plan;
        let mut protected = Vec::new();
        if plan["arm_posture"] == "relaxed" {
            protected.extend(self.props.iter().filter(|p| p.visible).map(|p| p.socket_bone));
            protected.extend(motion_samples::weapon_bones(model));
            for layer in stack.layers.iter().filter(|l| l.enabled && !l.is_auto_fix) {
                protected.extend(layer.clip.tracks.iter().map(|tr|tr.bone_index));
            }
            protected.extend(stack.base.tracks.iter().filter(|tr|
                !tr.key_kinds.is_empty() || !tr.key_tangents.is_empty()).map(|tr|tr.bone_index));
            if let Some(r) = request {
                if let Some((right,left)) = crate::motion_ops::find_hand_pair(&model.skeleton) {
                    match r["weapon"].as_str() {
                        Some("two_hand") => protected.extend([right,left]),
                        Some("right" | "greatsword") => protected.push(right),
                        Some("left") => protected.push(left),
                        _ => {}
                    }
                }
            }
        }
        let start = stack.evaluate(&model.skeleton, plan["start_time"].as_f64().unwrap_or(0.0));
        let fps = plan["fps"].as_f64().unwrap_or(60.0).clamp(10.0, 120.0) as f32;
        let (clip, report) = crate::gait::make_gait_with_weapon(&model.skeleton, &start, plan, fps, &protected, if plan["two_handed"].is_object() || plan["two_handed"] == true { self.weapon()? } else { None })?;
        let (idx, duration) = self.place_generated(base, clip, method, contracted)?;
        Ok(json!({ "clip_index": idx, "base_clip": base, "duration": duration, "fps": fps, "report": report }))
    }

    pub(super) fn cmd_compose_motion(&mut self, method: &str, params: &Value, contracted: bool) -> Result<Value, String> {
        let base = match params["base_clip"].as_u64() {
            Some(i) => i as usize,
            None => self.active_stack.ok_or_else(|| "활성 클립이 없습니다.".to_string())?,
        };
        let weapon = self.weapon()?;
        let solids = self.read_solids(params)?;
        let model = self
            .model
            .as_ref()
            .ok_or_else(|| "로드된 모델이 없습니다.".to_string())?;
        let stack = self
            .stacks
            .get(base)
            .ok_or_else(|| format!("클립 인덱스 범위 초과: {base}"))?;
        let plan = &params["plan"];
        let start = stack.evaluate(&model.skeleton, plan["start_time"].as_f64().unwrap_or(0.0));
        let soles = (plan["sole_contact"] == true).then(|| Soles::read(model, &start));
        let (clip, mut report) = compose_with_soles(&model.skeleton, &start, weapon, &solids, soles.as_ref(), plan)?;
        if let Some(w) = weapon {
            let prop = self.props.iter().find(|p| p.socket_bone == w.bone && p.visible);
            report.start_pose["blade_edge_local"] = json!(prop.and_then(|p| local_edge(p, w.edge?)));
        }
        let (idx, duration) = self.place_generated(base, clip, method, contracted)?;
        let quality = self.score_active(&json!({ "weapon_end": plan["weapon_end"] })).ok().map(to_work_on);
        let mut intent = self.read_back(plan);
        if let Some(review) = &mut intent {
            if let Some(check) = report.timing_plan_check.take() {
                review["timing"]["plan_check"] = check;
            }
        }
        Ok(json!({ "clip_index": idx, "base_clip": base, "duration": duration, "report": report, "quality": quality, "intent": intent }))
    }

    pub(super) fn cmd_refine_motion(&mut self, method: &str, params: &Value, contracted: bool) -> Result<Value, String> {
        let base = match params["base_clip"].as_u64() {
            Some(i) => i as usize,
            None => self.active_stack.ok_or_else(|| "활성 클립이 없습니다.".to_string())?,
        };
        let weapon = self.weapon()?;
        let solids = self.read_solids(params)?;
        let goals = self.read_goals(params)?;
        let model = self
            .model
            .as_ref()
            .ok_or_else(|| "로드된 모델이 없습니다.".to_string())?;
        let stack = self
            .stacks
            .get(base)
            .ok_or_else(|| format!("클립 인덱스 범위 초과: {base}"))?;
        let plan = &params["plan"];
        let start = stack.evaluate(&model.skeleton, plan["start_time"].as_f64().unwrap_or(0.0));
        // The app waits 30 s for an answer, so a search has to stay well under that.
        let seconds = params["seconds"].as_f64().unwrap_or(12.0).clamp(0.5, 20.0);
        let soles = (plan["sole_contact"] == true).then(|| Soles::read(model, &start));
        let r = refine_with_soles(
            &model.skeleton,
            &start,
            weapon,
            &solids,
            soles.as_ref(),
            plan,
            &goals,
            &reference(),
            std::time::Duration::from_secs_f64(seconds),
            params["keep"].as_f64().unwrap_or(1.0).clamp(0.0, 10.0),
            params["seed"].as_u64().unwrap_or(1),
        )?;
        let (idx, duration) = self.place_generated(base, r.clip, method, contracted)?;
        let round = |x: f64| (x * 10.0).round() / 10.0;
        let quality = serde_json::to_value(r.quality).ok().filter(|q| !q.is_null()).map(to_work_on);
        let intent = self.read_back(&r.plan);
        Ok(json!({
            "clip_index": idx, "base_clip": base, "duration": duration, "tries": r.tries,
            "cost_before": round(r.cost_before), "cost": round(r.cost),
            "hit_coverage": r.coverage, "guard_gap": r.guard_gap,
            "report": r.report, "quality": quality, "intent": intent, "plan": r.plan,
        }))
    }

    pub(super) fn cmd_bake_auto_twist(&mut self, params: &Value) -> Result<Value, String> {
        let skel = self.model.as_ref().ok_or("로드된 모델이 없습니다.")?.skeleton.clone();
        let only = self.resolve_bone_filter(params)?;
        let twists: Vec<usize> = detect_twist_bindings(&skel).iter().map(|b| b.twist_bone).collect();
        if let Some(&b) = only.iter().flatten().find(|b| !twists.contains(b)) {
            let names: Vec<&str> = twists.iter().map(|&b| skel.bones[b].name.as_str()).collect();
            return Err(format!("'{}'은(는) 비틀림을 나눌 수 있는 트위스트 본이 아닙니다. 쓸 수 있는 본: {}", skel.bones[b].name, names.join(", ")));
        }
        let limits = params["apply_limits"].as_bool().unwrap_or(self.ik_limits);
        self.record_history("MCP Bake Auto Twist");
        let st = self.current_stack_mut().ok_or("활성 클립이 없습니다.")?;
        let written = bake_auto_twist_with_limits(&skel, st, only.as_deref(), KEY_EPS, limits);
        self.sync_working_pose();
        Ok(json!({ "written_keys": written }))
    }

    pub(super) fn cmd_bake_auto_physics(&mut self, params: &Value) -> Result<Value, String> {
        let skel = self.model.as_ref().ok_or("로드된 모델이 없습니다.")?.skeleton.clone();
        let mut cfg = AutoPhysicsConfig::default();
        if let Some(v) = params["gravity"].as_f64() { cfg.gravity = v as f32; }
        if let Some(v) = params["blend"].as_f64() { cfg.blend = (v as f32).clamp(0.0, 1.0); }
        if let Some(v) = params["lean_strength"].as_f64() { cfg.lean_strength = v as f32; }
        if let Some(v) = params["balance_strength"].as_f64() { cfg.balance_strength = v as f32; }
        if let Some(v) = params["weapon_mass_kg"].as_f64() { cfg.weapon_mass_kg = v as f32; }
        if let Some(v) = params["floor_y"].as_f64() { cfg.floor_y = v as f32; }
        self.record_history("MCP AutoPhysics");
        let st = self.current_stack_mut().ok_or("활성 클립이 없습니다.")?;
        let written = bake_auto_physics_to_layer(&skel, st, &cfg, KEY_EPS)?;
        self.sync_working_pose();
        Ok(json!({ "written_keys": written }))
    }

    pub(super) fn cmd_apply_style_transfer(&mut self, params: &Value) -> Result<Value, String> {
        let skel = self.model.as_ref().ok_or("로드된 모델이 없습니다.")?.skeleton.clone();
        let cfg = StyleTransferConfig {
            heavy: params["heavy"].as_f64().unwrap_or(0.0).clamp(0.0, 1.0) as f32,
            agile: params["agile"].as_f64().unwrap_or(0.0).clamp(0.0, 1.0) as f32,
            fatigued: params["fatigued"].as_f64().unwrap_or(0.0).clamp(0.0, 1.0) as f32,
            exaggeration: params["exaggeration"].as_f64().unwrap_or(1.0).clamp(0.4, 2.0) as f32,
        };
        self.record_history("MCP Style Transfer");
        let st = self.current_stack_mut().ok_or("활성 클립이 없습니다.")?;
        let written = apply_style_transfer_layer(&skel, st, &cfg, KEY_EPS);
        self.sync_working_pose();
        Ok(json!({ "written_keys": written }))
    }

    pub(super) fn cmd_smart_inbetween(&mut self, params: &Value) -> Result<Value, String> {
        let skel = self.model.as_ref().ok_or("로드된 모델이 없습니다.")?.skeleton.clone();
        let anticipation = params["anticipation"].as_f64().unwrap_or(0.12) as f32;
        let overshoot = params["overshoot"].as_f64().unwrap_or(0.10) as f32;
        self.record_history("MCP Smart In-Between");
        let st = self.current_stack_mut().ok_or("활성 클립이 없습니다.")?;
        let written = generate_smart_inbetweens(&skel, st, anticipation, overshoot, KEY_EPS);
        self.sync_working_pose();
        Ok(json!({ "written_keys": written }))
    }
}
