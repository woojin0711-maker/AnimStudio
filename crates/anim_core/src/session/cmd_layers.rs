use super::*;

impl AnimSession {
    pub(super) fn cmd_set_auto_fix(&mut self, params: &Value) -> Result<Value, String> {
        let idx = self.active_stack.filter(|&i| i < self.stacks.len()).ok_or("활성 클립이 없습니다.")?;
        self.record_history("MCP Auto Fix");
        let stack = &mut self.stacks[idx];
        let c = &mut stack.auto_fix;
        if let Some(enabled) = params["enabled"].as_bool() {
            c.expert_enabled = enabled;
        }
        for (key, flag) in [
            ("enabled", &mut c.enabled),
            ("fix_flips", &mut c.fix_flips),
            ("fix_floor", &mut c.fix_floor),
            ("fix_foot_slide", &mut c.fix_foot_slide),
            ("fix_self_collision", &mut c.fix_self_collision),
        ] {
            if let Some(v) = params[key].as_bool() {
                *flag = v;
            }
        }
        if let Some(y) = params["floor_y"].as_f64() {
            c.floor_y = y as f32;
        }
        if params["detach"].as_bool() == Some(true) {
            let detached = stack.detach_auto_fix_layer();
            let config = stack.auto_fix.clone();
            self.sync_working_pose();
            return Ok(json!({ "detached": detached, "config": config }));
        }
        let report = self.refresh_auto_fix_at(idx).unwrap_or_default();
        Ok(json!({ "report": report, "summary": report.summary_ko(), "config": self.stacks[idx].auto_fix }))
    }

    pub(super) fn cmd_get_auto_fix(&mut self) -> Result<Value, String> {
        let stack = self.current_stack().ok_or("활성 클립이 없습니다.")?;
        Ok(json!({ "config": stack.auto_fix, "layer_present": stack.auto_fix_layer_index().is_some() }))
    }

    pub(super) fn cmd_add_layer(&mut self, params: &Value) -> Result<Value, String> {
        self.ensure_active_stack()
            .ok_or_else(|| "로드된 모델이 없습니다.".to_string())?;
        self.record_history("MCP Add Layer");
        let name = params["name"].as_str().unwrap_or("Layer").to_string();
        let mode = match params["mode"].as_str().unwrap_or("additive").to_ascii_lowercase().as_str() {
            "override" => LayerMode::Override,
            _ => LayerMode::Additive,
        };
        let idx = self
            .current_stack_mut()
            .unwrap()
            .add_layer(name, mode);
        self.sync_working_pose();
        Ok(json!({ "layer_index": idx }))
    }

    pub(super) fn cmd_set_layer_weight(&mut self, params: &Value) -> Result<Value, String> {
        let li = params["layer_index"]
            .as_u64()
            .ok_or_else(|| "layer_index가 필요합니다.".to_string())? as usize;
        let idx = self
            .active_stack
            .filter(|&i| i < self.stacks.len())
            .ok_or_else(|| "활성 클립이 없습니다.".to_string())?;
        if li >= self.stacks[idx].layers.len() {
            return Err(format!("레이어 인덱스 범위 초과: {li}"));
        }
        let new_weight = params["weight"].as_f64().map(|w| (w as f32).clamp(0.0, 1.0));
        let new_enabled = params["enabled"].as_bool();
        let before = self.stacks[idx].clone();
        let mut candidate = before.clone();
        {
            let layer = &mut candidate.layers[li];
            if let Some(w) = new_weight {
                if w.to_bits() != layer.weight.to_bits() {
                    layer.weight = w;
                    layer.detach_managed_quality();
                }
            }
            if let Some(en) = new_enabled {
                layer.enabled = en;
            }
        }
        let skel = self.model.as_ref().map(|m| m.skeleton.clone());
        let rebuilt_props = self.rebuilt_props();
        let colliders = self.colliders.clone().unwrap_or_default();
        crate::motion_quality::sync_affected_quality_layers(
            skel.as_ref(),
            &before,
            &mut candidate,
            &rebuilt_props,
            &colliders,
            self.ik_limits,
            Some(idx),
        )?;
        self.record_history("MCP Set Layer Weight");
        self.stacks[idx] = candidate;
        self.sync_working_pose();
        Ok(json!({ "layer_index": li }))
    }

    pub(super) fn cmd_select_layer(&mut self, params: &Value) -> Result<Value, String> {
        let st = self.current_stack_mut().ok_or("활성 클립이 없습니다.")?;
        let pick = match &params["layer"] {
            Value::Null => None,
            Value::String(s) if s.eq_ignore_ascii_case("base") => None,
            Value::String(s) => {
                let same: Vec<usize> = (0..st.layers.len()).filter(|&i| st.layers[i].name == *s).collect();
                match same[..] {
                    [i] => Some(i),
                    [] => {
                        let names: Vec<&str> = st.layers.iter().map(|l| l.name.as_str()).collect();
                        return Err(format!("레이어 '{s}'이 없습니다. 있는 레이어: base, {}", names.join(", ")));
                    }
                    _ => return Err(format!("이름이 '{s}'인 레이어가 여러 개입니다. 번호로 고르세요: {same:?}")),
                }
            }
            v => Some(v.as_u64().ok_or("layer는 레이어 번호, 이름, \"base\" 중 하나여야 합니다.")? as usize),
        };
        if let Some(i) = pick {
            if i >= st.layers.len() {
                return Err(format!("레이어 인덱스 범위 초과: {i}"));
            }
            if st.is_layer_auto_fix(i) {
                return Err("자동 보정 레이어는 다시 계산될 때 덮어써지므로 고를 수 없습니다.".to_string());
            }
        }
        st.active_layer = pick;
        let name = pick.map_or("base", |i| &st.layers[i].name).to_string();
        self.sync_working_pose();
        Ok(json!({ "active_layer": pick, "layer_name": name }))
    }

    pub(super) fn cmd_delete_layer(&mut self, params: &Value) -> Result<Value, String> {
        let li = params["layer_index"].as_u64().ok_or("layer_index가 필요합니다.")? as usize;
        let idx = self
            .active_stack
            .filter(|&i| i < self.stacks.len())
            .ok_or("활성 클립이 없습니다.")?;
        if li >= self.stacks[idx].layers.len() {
            return Err(format!("레이어 인덱스 범위 초과: {li}"));
        }
        let before = self.stacks[idx].clone();
        let mut candidate = before.clone();
        candidate.remove_layer(li);
        let skel = self.model.as_ref().map(|m| m.skeleton.clone());
        let rebuilt_props = self.rebuilt_props();
        let colliders = self.colliders.clone().unwrap_or_default();
        crate::motion_quality::sync_affected_quality_layers(
            skel.as_ref(),
            &before,
            &mut candidate,
            &rebuilt_props,
            &colliders,
            self.ik_limits,
            Some(idx),
        )?;
        self.record_history("MCP Delete Layer");
        self.stacks[idx] = candidate;
        let st = &self.stacks[idx];
        let out = json!({ "layers": st.layers.iter().map(|l| &l.name).collect::<Vec<_>>(), "active_layer": st.active_layer });
        self.sync_working_pose();
        Ok(out)
    }

    pub(super) fn cmd_bake_layers(&mut self) -> Result<Value, String> {
        let skel = self
            .model
            .as_ref()
            .ok_or_else(|| "로드된 모델이 없습니다.".to_string())?
            .skeleton
            .clone();
        self.record_history("MCP Bake Layers");
        self.current_stack_mut()
            .ok_or_else(|| "활성 클립이 없습니다.".to_string())?
            .bake_to_base(&skel);
        self.sync_working_pose();
        Ok(json!({ "baked": true }))
    }

    pub(super) fn cmd_list_constraints(&mut self) -> Result<Value, String> {
        let st = self.current_stack().ok_or("활성 클립이 없습니다.")?;
        Ok(json!({ "constraints": st.constraints }))
    }

    pub(super) fn cmd_add_constraint(&mut self, params: &Value) -> Result<Value, String> {
        let skel = self.model.as_ref().ok_or("로드된 모델이 없습니다.")?.skeleton.clone();
        let kind = params["kind"].as_str().ok_or("kind(ik_target, foot_roll, aim, space_switch)가 필요합니다.")?;
        let bone = self.resolve_bone(&params["bone"])?;
        let window = match (params["start_time"].as_f64(), params["end_time"].as_f64()) {
            (None, None) => None,
            (start, end) => {
                let st = self.current_stack().ok_or("활성 클립이 없습니다.")?;
                let dur = st.duration();
                let (start, end) = (start.unwrap_or(0.0).max(0.0), end.unwrap_or(dur).min(dur));
                if end <= start {
                    return Err(format!("end_time({end:.3})은 start_time({start:.3})보다 커야 하고, 둘 다 클립 길이({dur:.3}초) 안이어야 합니다."));
                }
                // Never quite 0: two weights at one time would leave the first frame off.
                let blend = (params["blend_frames"].as_f64().map_or(1.0 / 30.0, |f| f.max(0.0) / st.fps() as f64)).max(1e-4);
                // A window that reaches the clip's end is on there; fading to 0 at the same time would switch it off.
                let mut keys = vec![(start, 1.0), (end, 1.0)];
                if start > 1e-6 {
                    keys.insert(0, ((start - blend).max(0.0), 0.0));
                }
                if end < dur - 1e-6 {
                    keys.push(((end + blend).min(dur), 0.0));
                }
                Some(keys)
            }
        };
        // The pose to hold is the one at the start of the window, wherever the playhead is.
        let held = window.as_ref().and(Some(params["start_time"].as_f64().unwrap_or(0.0).max(0.0)));
        let t = params["time"].as_f64().or(held).unwrap_or(self.play_time);
        let name = params["name"]
            .as_str()
            .map(|s| s.to_string())
            .unwrap_or_else(|| format!("{kind}_{}", skel.bones[bone].name));
        let cur_pose = self
            .current_stack()
            .map(|st| st.evaluate(&skel, t))
            .unwrap_or_else(|| skel.rest_pose());
        let parse_v3 = |key: &str| -> Option<Vec3> {
            let a = params[key].as_array()?;
            if a.len() == 3 {
                Some(Vec3::new(a[0].as_f64()? as f32, a[1].as_f64()? as f32, a[2].as_f64()? as f32))
            } else {
                None
            }
        };
        let mut c = match kind {
            "ik_target" => {
                let mut c = RigConstraint::new_ik_from_pose(name, &skel, &cur_pose, bone, t);
                if let crate::constraints::ConstraintKind::IkTarget {
                    ref mut target_keys,
                    ref mut pole_keys,
                    ref mut lock_rotation,
                    ..
                } = c.kind
                {
                    if let Some(pos) = parse_v3("target_world") {
                        *target_keys = vec![(t, pos)];
                    }
                    if let Some(pole) = parse_v3("pole_world") {
                        *pole_keys = vec![(t, pole)];
                    } else if params["auto_pole"].as_bool().unwrap_or(window.is_some()) {
                        // One pole from the first frame would twist the leg as the body turns above it.
                        pole_keys.clear();
                    }
                    if let Some(lr) = params["lock_rotation"].as_bool() {
                        *lock_rotation = lr;
                    }
                }
                c
            }
            "foot_roll" => {
                let toe = if params["toe_bone"].is_null() {
                    None
                } else {
                    Some(self.resolve_bone(&params["toe_bone"])?)
                };
                let mut c = RigConstraint::new_foot_roll(name, bone, toe, t);
                if let crate::constraints::ConstraintKind::FootRoll {
                    ref mut roll_keys,
                    ref mut bank_keys,
                    ..
                } = c.kind
                {
                    if let Some(roll) = params["roll_deg"].as_f64() {
                        *roll_keys = vec![(t, roll as f32)];
                    }
                    if let Some(bank) = params["bank_deg"].as_f64() {
                        *bank_keys = vec![(t, bank as f32)];
                    }
                }
                c
            }
            "aim" => {
                let target = parse_v3("target_world").ok_or("aim 컨스트레인트에는 target_world가 필요합니다.")?;
                let mut c = RigConstraint::new_aim(name, bone, target, t);
                if let crate::constraints::ConstraintKind::AimLookAt { ref mut max_angle_deg, .. } = c.kind {
                    if let Some(max_a) = params["max_angle_deg"].as_f64() {
                        *max_angle_deg = max_a as f32;
                    }
                }
                c
            }
            "space_switch" => {
                let parent = if params["parent_bone"].is_null() {
                    None
                } else {
                    Some(self.resolve_bone(&params["parent_bone"])?)
                };
                RigConstraint::new_space_switch(name, &skel, &cur_pose, bone, parent, t)
            }
            other => return Err(format!("지원하지 않는 컨스트레인트 종류입니다: {other}")),
        };
        if let Some(w) = params["weight"].as_f64() {
            c.weight = (w as f32).clamp(0.0, 1.0);
        }
        c.weight_keys = window.unwrap_or_default();
        let weight_keys = c.weight_keys.clone();
        self.record_history("MCP Add Constraint");
        let st = self.current_stack_mut().ok_or("활성 클립이 없습니다.")?;
        st.constraints.push(c);
        let count = st.constraints.len();
        let index = count - 1;
        self.sync_working_pose();
        Ok(json!({ "index": index, "count": count, "weight_keys": weight_keys }))
    }

    pub(super) fn cmd_remove_constraint(&mut self, params: &Value) -> Result<Value, String> {
        self.record_history("MCP Remove Constraint");
        let st = self.current_stack_mut().ok_or("활성 클립이 없습니다.")?;
        let before = st.constraints.len();
        match &params["index"] {
            Value::Null => st.constraints.clear(),
            v => {
                let idx = v
                    .as_u64()
                    .map(|i| i as usize)
                    .filter(|&i| i < before)
                    .ok_or_else(|| format!("컨스트레인트 인덱스 범위 초과({before}개)"))?;
                st.constraints.remove(idx);
            }
        }
        let remaining = st.constraints.len();
        self.sync_working_pose();
        Ok(json!({ "removed": before - remaining, "remaining": remaining }))
    }

    pub(super) fn cmd_bake_constraints(&mut self, params: &Value) -> Result<Value, String> {
        let skel = self.model.as_ref().ok_or("로드된 모델이 없습니다.")?.skeleton.clone();
        let disable = params["disable_after_bake"].as_bool().unwrap_or(true);
        self.record_history("MCP Bake Constraints");
        let st = self.current_stack_mut().ok_or("활성 클립이 없습니다.")?;
        let written = bake_constraints_to_layer(&skel, st, KEY_EPS);
        if disable && written > 0 {
            for c in &mut st.constraints {
                c.enabled = false;
            }
        }
        self.sync_working_pose();
        Ok(json!({ "written_keys": written, "disabled": disable && written > 0 }))
    }
}
