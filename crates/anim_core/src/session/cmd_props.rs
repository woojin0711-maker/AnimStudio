use super::*;

impl AnimSession {
    pub(super) fn cmd_prop_pose(&mut self, method: &str, params: &Value) -> Result<Value, String> {
        let index = params["index"].as_u64().map(|n| n as usize)
            .filter(|&i| i < self.props.len()).ok_or("붙인 소품의 index를 확인하세요.")?;
        let mut prop = self.props[index].rebuild(&PresetStore::new(PresetStore::default_root_dir()))?;
        let time = if params["time"].is_null() { None } else {
            Some(params["time"].as_f64().filter(|t| t.is_finite() && *t >= 0.0)
                .ok_or("time은 0 이상의 초 단위 숫자입니다.")?)
        };
        let skel = &prop.model.skeleton;
        if method == "get_prop_bones" {
            let (offset, pose) = prop.evaluated(self.active_stack, time.unwrap_or(self.play_time));
            let bones: Vec<_> = skel.bones.iter().enumerate().map(|(i, b)| json!({
                "index": i, "name": b.name, "parent": b.parent, "local": pose[i], "rest": b.rest_local
            })).collect();
            return Ok(json!({"index":index, "local_offset":offset, "bones":bones}));
        }
        let bone = if method == "set_prop_bone_pose" {
            let b = &params["bone"];
            Some(b.as_str().and_then(|n| skel.find_bone_by_name(n))
                .or_else(|| b.as_u64().map(|n| n as usize).filter(|&i| i < skel.bones.len()))
                .ok_or("소품 본을 찾을 수 없습니다. get_prop_bones로 확인하세요.")?)
        } else { None };
        if params["clear_keys"] == true {
            if time.is_some() || ["translation", "rotation_deg", "scale", "reset"].iter().any(|k| !params[*k].is_null()) {
                return Err("clear_keys는 다른 편집 값과 함께 쓸 수 없습니다.".into());
            }
            let clip = self.active_stack.ok_or("활성 클립이 없습니다.")?;
            let name = bone.map(|i| skel.bones[i].name.as_str());
            let tracks = &mut self.props[index].tracks;
            let before = tracks.len();
            tracks.retain(|tr| tr.clip != clip || tr.bone.as_deref() != name);
            let mut result = json!({"index": index, "cleared": tracks.len() < before});
            if bone.is_some() { result["clamped"] = json!(false); }
            return Ok(result);
        }
        let key = if let Some(time) = time {
            if !self.current_stack().is_some_and(|st| time <= st.duration() + 1e-6) {
                return Err("활성 클립 길이 안에서 time을 지정하세요.".into());
            }
            self.active_stack.map(|i| (i, time))
        } else { None };
        let (offset, pose) = prop.evaluated(key.map(|k| k.0), time.unwrap_or_default());
        let mut value = bone.map_or(offset, |i| pose[i]);
        let reset = params["reset"] == true;
        if reset {
            value = bone.map_or(Transform::IDENTITY, |i| skel.bones[i].rest_local);
        }
        let mut changed = reset;
        for field in ["translation", "rotation_deg", "scale"] {
            if params[field].is_null() { continue; }
            let v = serde_json::from_value::<[f32; 3]>(params[field].clone())
                .map(Vec3::from_array).map_err(|_| format!("{field}: 숫자 3개가 필요합니다."))?;
            if !v.is_finite() || (field == "scale" && v.min_element() <= 0.0) {
                return Err(format!("{field}: 유한한 수를 쓰세요. 크기는 0보다 커야 합니다."));
            }
            match field {
                "translation" => value.translation = v,
                "scale" => value.scale = v,
                _ => value.rotation = Quat::from_euler(EulerRot::XYZ, v.x.to_radians(), v.y.to_radians(), v.z.to_radians()),
            }
            changed = true;
        }
        // Which end strikes belongs to the prop, not to one moment.
        if bone.is_none() && !(params["tip_end"].is_null() && params["grip_range"].is_null()) {
            if let Some(d) = read_axis(&params["tip_end"], "tip_end")? { prop.tip_end = Some(d); }
            if let Some(r) = read_grip_range(&params["grip_range"])? { prop.grip_range = Some(r); }
            if !changed {
                self.props[index].update_from_prop(&prop);
                return Ok(json!({"index": index, "props": self.props_info()}));
            }
        }
        if !changed { return Err("translation, rotation_deg, scale, tip_end, grip_range 또는 reset이 필요합니다.".into()); }
        let mut clamped = false;
        if let Some(b) = bone.filter(|_| params["apply_limits"].as_bool().unwrap_or(self.ik_limits)) {
            let mut next = pose.clone();
            next[b] = value;
            clamped = !crate::anatomy::clamp_pose_to_joint_limits(skel, &pose, &mut next, &[b]).is_empty();
            value = next[b];
        }
        prop.set_local(bone, value, key);
        self.props[index].update_from_prop(&prop);
        let mut result = json!({"index": index, "bone": bone, "local": value, "time":time});
        if bone.is_some() { result["clamped"] = json!(clamped); }
        Ok(result)
    }

    pub(super) fn cmd_attach_prop(&mut self, params: &Value) -> Result<Value, String> {
        let bone = self.resolve_bone(&params["bone"])?;
        let source = if let Some(p) = params["path"].as_str() {
            let abs = resolve_stored_path(Path::new(p));
            PropSource::File(abs.display().to_string())
        } else {
            match params["builtin"].as_str().unwrap_or("sword").to_ascii_lowercase().as_str() {
                "greatsword" => PropSource::Builtin(BuiltinPropKind::GreatSword),
                "staff" => PropSource::Builtin(BuiltinPropKind::Staff),
                "sword" => PropSource::Builtin(BuiltinPropKind::Sword),
                "shield" => PropSource::Builtin(BuiltinPropKind::Shield),
                "gun" => PropSource::Builtin(BuiltinPropKind::Gun),
                other => return Err(format!("builtin은 sword, greatsword, staff, shield, gun 중 하나입니다: {other}")),
            }
        };
        // Without a place of its own, a built-in goes into the fist the way it is held.
        let placed = ["offset_translation", "offset_rotation_deg", "offset_scale"].iter().any(|k| !params[*k].is_null());
        let grip = match (&source, placed, &self.model) {
            (PropSource::Builtin(kind), false, Some(m)) => crate::motion_ops::fist_grip(&m.skeleton, bone, *kind),
            _ => None,
        };
        let saved = crate::project::SavedProp {
            blade_edge_local: read_axis(&params["blade_edge"], "blade_edge")?,
            double_edged: params.get("double_edged").filter(|v| !v.is_null())
                .map(|v| v.as_bool().ok_or("double_edged는 true 또는 false입니다.")).transpose()?,
            tip_end: read_axis(&params["tip_end"], "tip_end")?,
            grip_range: read_grip_range(&params["grip_range"])?,
            bone_poses: Vec::new(),
            tracks: Vec::new(),
            source,
            socket_bone: bone,
            local_offset: grip.unwrap_or_else(|| prop_offset(params)),
            grip_local_pos: Vec3::new(0.0, -0.15, 0.0),
            visible: params["visible"].as_bool().unwrap_or(true),
            extra_fields: BTreeMap::new(),
        };
        // Fail now rather than at the next capture or project load.
        let prop = saved.rebuild(&PresetStore::new(PresetStore::default_root_dir()))?;
        // The same thing on the same bone again only moves it, so its offset can be tried out.
        let same = self.props.iter().position(|p| p.source == saved.source && p.socket_bone == bone);
        let index = same.unwrap_or(self.props.len());
        match same {
            Some(i) => {
                self.props[i].local_offset = saved.local_offset;
                self.props[i].visible = saved.visible;
                if params.get("blade_edge").is_some() {
                    self.props[i].blade_edge_local = saved.blade_edge_local;
                }
                if params.get("double_edged").is_some() {
                    self.props[i].double_edged = saved.double_edged;
                }
                if params.get("tip_end").is_some() {
                    self.props[i].tip_end = saved.tip_end;
                }
                if params.get("grip_range").is_some() {
                    self.props[i].grip_range = saved.grip_range;
                }
            }
            None => self.props.push(saved),
        }
        Ok(json!({ "attached": prop.name, "socket_bone": bone, "index": index, "props": self.props_info() }))
    }

    pub(super) fn cmd_detach_prop(&mut self, params: &Value) -> Result<Value, String> {
        let before = self.props.len();
        match &params["index"] {
            Value::Null => self.props.clear(),
            i => {
                let i = i.as_u64().map(|i| i as usize).filter(|&i| i < before);
                self.props.remove(i.ok_or_else(|| format!("index는 붙어 있는 소품의 번호여야 합니다(소품 {before}개)."))?);
            }
        }
        Ok(json!({ "detached": self.props.len() < before, "props": self.props_info() }))
    }

    pub(super) fn cmd_list_morphs(&mut self, params: &Value) -> Result<Value, String> {
        let model = self.model.as_ref().ok_or("로드된 모델이 없습니다.")?;
        let t = params["time"].as_f64().unwrap_or(self.play_time);
        let weights = self
            .current_stack()
            .map(|st| evaluate_morph_weights(&st.morph_tracks, t))
            .unwrap_or_default();
        Ok(json!({
            "morph_targets": model.morph_target_names(),
            "time": t,
            "weights": weights,
        }))
    }

    pub(super) fn cmd_set_morph(&mut self, params: &Value) -> Result<Value, String> {
        let t = params["time"].as_f64().unwrap_or(self.play_time);
        let mut pairs: Vec<(String, f32)> = Vec::new();
        if let Some(name) = params["morph"].as_str() {
            let w = params["weight"].as_f64().ok_or("weight(0..1)가 필요합니다.")? as f32;
            pairs.push((name.to_string(), w));
        }
        if let Some(map) = params["weights"].as_object() {
            for (k, v) in map {
                let w = v.as_f64().ok_or_else(|| format!("{k}의 가중치는 숫자여야 합니다."))? as f32;
                pairs.push((k.clone(), w));
            }
        }
        if pairs.is_empty() {
            return Err("morph+weight 또는 weights 객체가 필요합니다.".to_string());
        }
        let known = self.model.as_ref().ok_or("로드된 모델이 없습니다.")?.morph_target_names();
        if let Some((name, _)) = pairs.iter().find(|(name, _)| !known.contains(name)) {
            return Err(format!("이 모델에 없는 표정입니다: {name}. list_morphs로 이름을 확인하세요."));
        }
        self.record_history("MCP Set Morph");
        let st = self.current_stack_mut().ok_or("활성 클립이 없습니다.")?;
        for (name, w) in &pairs {
            let tr = st.morph_tracks.entry(name.clone()).or_default();
            upsert_morph_key(tr, t, *w, KEY_EPS);
        }
        Ok(json!({ "time": t, "updated": pairs.len() }))
    }

    pub(super) fn cmd_auto_blink(&mut self, params: &Value) -> Result<Value, String> {
        let morphs = self.model.as_ref().ok_or("로드된 모델이 없습니다.")?.morph_target_names();
        let interval = params["interval_sec"].as_f64().unwrap_or(3.2);
        self.record_history("MCP Auto Blink");
        let st = self.current_stack_mut().ok_or("활성 클립이 없습니다.")?;
        let written = generate_auto_blinks(&morphs, st, interval, KEY_EPS);
        Ok(json!({ "written_keys": written, "interval_sec": interval }))
    }

    pub(super) fn cmd_auto_lipsync(&mut self, params: &Value) -> Result<Value, String> {
        let wav_path = params["wav_path"].as_str().ok_or("wav_path가 필요합니다.")?;
        let audio = load_wav_audio(Path::new(wav_path))?;
        let model = self.model.as_ref().ok_or("로드된 모델이 없습니다.")?;
        let skel = model.skeleton.clone();
        let morphs = model.morph_target_names();
        self.record_history("MCP Auto LipSync");
        let st = self.current_stack_mut().ok_or("활성 클립이 없습니다.")?;
        let written = apply_auto_lipsync(&audio, &skel, &morphs, st, KEY_EPS);
        self.sync_working_pose();
        Ok(json!({ "written_keys": written, "audio_duration": audio.duration_sec() }))
    }
}
