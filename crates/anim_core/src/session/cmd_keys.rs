use super::*;

impl AnimSession {
    pub(super) fn cmd_delete_keys(&mut self, params: &Value) -> Result<Value, String> {
        let (s, e) = match &params["time"] {
            Value::Null => time_span(params)?,
            t => t.as_f64().map(|t| (t, t)).ok_or("time은 숫자(초)여야 합니다.")?,
        };
        let bones = params["bones"].as_array().into_iter().flatten().map(|b| self.resolve_bone(b)).collect::<Result<Vec<_>, _>>()?;
        self.record_history("MCP Delete Keys");
        let clip = self.current_stack_mut().ok_or("활성 클립이 없습니다.")?.active_clip_mut();
        let keep = |t: f64| t < s - KEY_EPS || t > e + KEY_EPS;
        let mut removed = 0;
        for tr in clip.tracks.iter_mut().filter(|t| bones.is_empty() || bones.contains(&t.bone_index)) {
            let before = tr.translations.len() + tr.rotations.len() + tr.scales.len();
            tr.translations.retain(|k| keep(k.0));
            tr.rotations.retain(|k| keep(k.0));
            tr.scales.retain(|k| keep(k.0));
            tr.prune_key_kinds(1e-4);
            removed += before - (tr.translations.len() + tr.rotations.len() + tr.scales.len());
        }
        clip.tracks.retain(|t| !t.is_empty());
        self.sync_working_pose();
        Ok(json!({ "removed_keys": removed }))
    }

    pub(super) fn cmd_reduce_keys(&mut self, params: &Value) -> Result<Value, String> {
        let bones = params["bones"].as_array().into_iter().flatten().map(|b| self.resolve_bone(b)).collect::<Result<Vec<_>, _>>()?;
        let pos = params["position_tolerance"].as_f64().unwrap_or(0.001).max(0.0) as f32;
        let rot = params["rotation_tolerance_deg"].as_f64().unwrap_or(0.5).max(0.0) as f32;
        self.record_history("MCP Reduce Keys");
        let clip = self.current_stack_mut().ok_or("활성 클립이 없습니다.")?.active_clip_mut();
        let (before, after) = reduce_keys(clip, &bones, pos, rot);
        self.sync_working_pose();
        Ok(json!({ "keys_before": before, "keys_after": after }))
    }

    pub(super) fn cmd_smooth_range(&mut self, params: &Value) -> Result<Value, String> {
        let bi = self.resolve_bone(&params["bone"])?;
        let s = params["start_time"].as_f64().unwrap_or(0.0);
        let e = params["end_time"].as_f64().unwrap_or(1.0);
        // 1/15 second.
        let default_r = self.current_stack().map_or(2.0, |s| s.fps() / 15.0).round().max(1.0) as usize;
        let r = params["radius_frames"].as_u64().map_or(default_r, |n| n as usize);
        let str_v = params["strength"].as_f64().unwrap_or(0.7) as f32;
        self.record_history("MCP Smooth Range");
        let st = self
            .current_stack_mut()
            .ok_or_else(|| "활성 클립이 없습니다.".to_string())?;
        let ok = smooth_bone_range(st.active_clip_mut(), bi, s, e, r, str_v);
        self.sync_working_pose();
        Ok(json!({ "smoothed": ok }))
    }

    pub(super) fn cmd_fix_flips(&mut self) -> Result<Value, String> {
        self.record_history("MCP Fix Flips");
        let st = self
            .current_stack_mut()
            .ok_or_else(|| "활성 클립이 없습니다.".to_string())?;
        let n = fix_rotation_flips(st.active_clip_mut());
        self.sync_working_pose();
        Ok(json!({ "fixed": n }))
    }

    pub(super) fn cmd_isolate_items(&mut self, params: &Value) -> Result<Value, String> {
        use crate::layer::Isolation;
        let constraints = match params["group"].as_str() {
            Some("layers") => false,
            Some("constraints") => true,
            _ => return Err("group은 layers 또는 constraints입니다.".into()),
        };
        let action = match params["action"].as_str() {
            Some("solo") => Isolation::Solo(params["index"].as_u64().ok_or("solo에는 index가 필요합니다.")? as usize),
            Some("bypass") => Isolation::Bypass,
            Some("restore") => Isolation::Restore,
            _ => return Err("action은 solo, bypass, restore 중 하나입니다.".into()),
        };
        let idx = self
            .active_stack
            .filter(|&i| i < self.stacks.len())
            .ok_or("활성 클립이 없습니다.")?;
        let next = if constraints {
            let mut cand = self.stacks[idx].clone();
            if !cand.isolate(true, action) {
                return Err("변경할 항목이 없습니다. 번호와 현재 상태를 확인하세요.".into());
            }
            cand
        } else {
            let skel = self.model.as_ref().map(|m| m.skeleton.clone());
            let rebuilt_props = self.rebuilt_props();
            let colliders = self.colliders.clone().unwrap_or_default();
            let Some((cand, _)) = crate::motion_quality::isolate_layers_checked(
                skel.as_ref(),
                &self.stacks[idx],
                &rebuilt_props,
                &colliders,
                self.ik_limits,
                Some(idx),
                action,
            )?
            else {
                return Err("변경할 항목이 없습니다. 번호와 현재 상태를 확인하세요.".into());
            };
            cand
        };
        self.record_history("MCP Isolate Items");
        self.stacks[idx] = next;
        self.sync_working_pose();
        Ok(json!({"updated": true}))
    }

    pub(super) fn cmd_edit_curves(&mut self, params: &Value) -> Result<Value, String> {
        use crate::layer::CurveEdit;
        let mode = params["mode"].as_str().ok_or("mode가 필요합니다.")?;
        let edit = match params["kind"].as_str() {
            Some("interpolation") => CurveEdit::Interpolation(Interpolation::parse(mode).ok_or("보간 값을 확인하세요.")?),
            Some("tangent") => CurveEdit::Tangent(TangentMode::parse(mode).filter(|m| !m.has_own_slopes()).ok_or("auto, flat, linear, step 중 하나를 쓰세요.")?),
            Some("ease") => CurveEdit::Ease(EasePreset::parse(mode).ok_or("이징 이름을 확인하세요.")?),
            _ => return Err("kind는 interpolation, tangent, ease 중 하나입니다.".into()),
        };
        if !params["bones"].is_null() && !params["bones"].is_array() { return Err("bones는 배열입니다.".into()); }
        let bones = self.resolve_bone_filter(params)?;
        let times = if params["times"].is_null() { None } else {
            Some(serde_json::from_value::<Vec<f64>>(params["times"].clone()).map_err(|_| "times는 초 단위 숫자 배열입니다.")?)
        };
        let mut next = self.current_stack().ok_or("활성 클립이 없습니다.")?.clone();
        let changed = next.edit_curves(edit, params["all_layers"] == true, bones.as_deref(), times.as_deref());
        if changed {
            self.record_history("MCP Edit Curves");
            *self.current_stack_mut().unwrap() = next;
            self.sync_working_pose();
        }
        Ok(json!({"updated": changed}))
    }

    pub(super) fn cmd_set_interpolation(&mut self, params: &Value) -> Result<Value, String> {
        let mode = match params["mode"].as_str() {
            Some(raw) => Some(Interpolation::parse(raw).ok_or_else(|| {
                format!("알 수 없는 보간 '{raw}'. smooth, linear, step 중 하나를 쓰세요.")
            })?),
            None => None,
        };
        let looping = params["looping"].as_bool();
        if mode.is_none() && looping.is_none() {
            return Err("mode(smooth, linear, step)나 looping(true/false) 중 하나는 필요합니다.".to_string());
        }
        if self.current_stack().is_none() {
            return Err("활성 클립이 없습니다.".to_string());
        }
        self.record_history("MCP Set Interpolation");
        let st = self
            .current_stack_mut()
            .ok_or_else(|| "활성 클립이 없습니다.".to_string())?;
        let target = match st.active_layer {
            Some(i) if i < st.layers.len() => format!("layer {i}"),
            _ => "base".to_string(),
        };
        if let Some(mode) = mode {
            st.edit_curves(crate::layer::CurveEdit::Interpolation(mode), false, None, None);
        }
        let clip = st.active_clip_mut();
        if let Some(looping) = looping {
            clip.looping = looping;
        }
        let (mode, looping) = (clip.interpolation, clip.looping);
        self.sync_working_pose();
        Ok(json!({ "interpolation": mode.as_str(), "looping": looping, "clip": target }))
    }

    pub(super) fn cmd_list_keys(&mut self, params: &Value) -> Result<Value, String> {
        let model = self
            .model
            .as_ref()
            .ok_or_else(|| "로드된 모델이 없습니다.".to_string())?;
        let st = self
            .current_stack()
            .ok_or_else(|| "활성 클립이 없습니다.".to_string())?;
        let mut only = Vec::new();
        if let Some(arr) = params["bones"].as_array() {
            for v in arr {
                only.push(self.resolve_bone(v)?);
            }
        }
        let clip = st.active_clip();
        let mut bones = serde_json::Map::new();
        for tr in &clip.tracks {
            if !only.is_empty() && !only.contains(&tr.bone_index) {
                continue;
            }
            let Some(bone) = model.skeleton.bones.get(tr.bone_index) else {
                continue;
            };
            let keys: Vec<Value> = tr
                .key_times()
                .into_iter()
                .map(|t| {
                    let kind = tr.key_kind_at(t, 1e-4).unwrap_or_default();
                    json!({ "time": t, "kind": kind.as_str() })
                })
                .collect();
            // Two bones can share a name; the second one is listed as "name#index".
            let mut name = bone.name.clone();
            if bones.contains_key(&name) {
                name = format!("{}#{}", bone.name, tr.bone_index);
            }
            bones.insert(name, Value::Array(keys));
        }
        Ok(json!({ "duration": clip.duration, "bones": bones }))
    }

    pub(super) fn cmd_set_key_kind(&mut self, params: &Value) -> Result<Value, String> {
        let raw = params["kind"]
            .as_str()
            .ok_or_else(|| "kind가 필요합니다 (key, breakdown, extreme).".to_string())?;
        let kind = KeyKind::parse(raw).ok_or_else(|| {
            format!("알 수 없는 키 종류 '{raw}'. key, breakdown, extreme 중 하나를 쓰세요.")
        })?;
        let time = params["time"]
            .as_f64()
            .ok_or_else(|| "time(초)이 필요합니다.".to_string())?;
        let mut bones = Vec::new();
        if let Some(arr) = params["bones"].as_array() {
            for v in arr {
                bones.push(self.resolve_bone(v)?);
            }
        }
        let st = self
            .current_stack()
            .ok_or_else(|| "활성 클립이 없습니다.".to_string())?;
        let eps = 0.5 / st.fps().max(1.0) as f64;
        let targets: Vec<usize> = st
            .active_clip()
            .tracks
            .iter()
            .filter(|tr| bones.is_empty() || bones.contains(&tr.bone_index))
            .filter(|tr| tr.has_key_at(time, eps))
            .map(|tr| tr.bone_index)
            .collect();
        if targets.is_empty() {
            return Err(format!("{time:.3}초에 키가 없습니다. list_keys로 키 시간을 확인하세요."));
        }
        self.record_history("MCP Set Key Kind");
        let st = self
            .current_stack_mut()
            .ok_or_else(|| "활성 클립이 없습니다.".to_string())?;
        let clip = st.active_clip_mut();
        let mut marked = 0;
        for bi in targets {
            // Mark the key nearest `time`, so a time a little off the frame still lands.
            let Some(tr) = clip.tracks.iter_mut().find(|tr| tr.bone_index == bi) else {
                continue;
            };
            let nearest = tr
                .key_times()
                .into_iter()
                .min_by(|a, b| (a - time).abs().total_cmp(&(b - time).abs()));
            if let Some(kt) = nearest {
                if tr.set_key_kind(kt, kind, 1e-4) {
                    marked += 1;
                }
            }
        }
        Ok(json!({ "kind": kind.as_str(), "time": time, "keys_marked": marked }))
    }

    pub(super) fn cmd_sample_bone_curve(&mut self, params: &Value) -> Result<Value, String> {
        let model = self
            .model
            .as_ref()
            .ok_or_else(|| "로드된 모델이 없습니다.".to_string())?;
        let st = self
            .current_stack()
            .ok_or_else(|| "활성 클립이 없습니다.".to_string())?;
        let mut bones = Vec::new();
        if let Some(arr) = params["bones"].as_array() {
            for v in arr {
                bones.push(self.resolve_bone(v)?);
            }
        } else {
            bones.push(self.resolve_bone(&params["bone"])?);
        }
        let dur = st.duration();
        let start = params["start_time"].as_f64().unwrap_or(0.0).clamp(0.0, dur);
        let end = params["end_time"].as_f64().unwrap_or(dur).clamp(start, dur);
        let step = params["step"]
            .as_f64()
            .unwrap_or(1.0 / st.fps().max(1.0) as f64)
            .max(1.0 / 240.0);
        // A clip of 2.3 s is stored a hair short of it, which must not cost the last frame.
        let count = (((end - start) / step + 1e-3).floor() as usize + 1).min(5000);
        const PARTS: [&str; 3] = ["world_position", "world_rotation_quat", "local_rotation_deg"];
        let include: Vec<&str> = match params["include"].as_array() {
            Some(a) => a.iter().filter_map(Value::as_str).collect(),
            None => PARTS.to_vec(),
        };
        if let Some(x) = include.iter().find(|x| !PARTS.contains(x)) {
            return Err(format!("include에 모르는 값이 있습니다: {x}. 쓸 수 있는 값: {}", PARTS.join(", ")));
        }
        let skel = &model.skeleton;
        let mut times = Vec::with_capacity(count);
        let mut pos: Vec<Vec<[f32; 3]>> = vec![Vec::with_capacity(count); bones.len()];
        let mut rot: Vec<Vec<[f32; 3]>> = vec![Vec::with_capacity(count); bones.len()];
        let mut wrot: Vec<Vec<[f32; 4]>> = vec![Vec::with_capacity(count); bones.len()];
        let mut fwd = Vec::with_capacity(count);
        let prop = self.weapon_ends()?;
        let mut tips: Vec<[f32; 3]> = Vec::new();
        let mut butts: Vec<[f32; 3]> = Vec::new();
        let mut sample = st.sampler(skel);
        for k in 0..count {
            let t = (start + k as f64 * step).min(end);
            let pose = sample(t);
            let world = skel.compute_world_matrices(&pose);
            for (j, &bi) in bones.iter().enumerate() {
                pos[j].push(world[bi].w_axis.truncate().to_array());
                wrot[j].push(world[bi].to_scale_rotation_translation().1.to_array());
                let (rx, ry, rz) = pose[bi].rotation.to_euler(EulerRot::XYZ);
                rot[j].push([rx.to_degrees(), ry.to_degrees(), rz.to_degrees()]);
            }
            if let Some((socket, tip, butt)) = prop {
                tips.push(world[socket].transform_point3(tip).to_array());
                butts.push(world[socket].transform_point3(butt).to_array());
            }
            fwd.push(character_forward(skel, &pose).to_array());
            times.push(t);
        }
        let per_bone: serde_json::Map<String, Value> = bones
            .iter()
            .enumerate()
            .map(|(j, &bi)| {
                let mut one = json!({
                    "world_position": pos[j],
                    "world_rotation_quat": wrot[j],
                    "local_rotation_deg": rot[j],
                });
                if let Some(o) = one.as_object_mut() {
                    o.retain(|k, _| include.contains(&k.as_str()));
                }
                (skel.bones[bi].name.clone(), one)
            })
            .collect();
        let mut out = json!({ "times": times, "character_forward": fwd, "bones": per_bone });
        if prop.is_some() {
            out["prop"] = json!({ "tip": tips, "butt": butts });
        }
        Ok(out)
    }

    pub(super) fn cmd_set_key_ease(&mut self, params: &Value) -> Result<Value, String> {
        let bones = self.resolve_bone_filter(params)?;
        let asked = key_time_filter(params);
        let bezier = read_bezier(params)?;
        let preset = read_ease(params, "preset")?;
        let clear = params["clear"].as_bool().unwrap_or(false);
        if clear && (preset.is_some() || bezier.is_some()) {
            return Err("clear:true는 이징을 지우는 값이라 preset, bezier와 함께 쓸 수 없습니다.".to_string());
        }
        if !clear && preset.is_none() && bezier.is_none() {
            return Err("preset, bezier([x1,y1,x2,y2]), clear:true(이징 지우기) 중 하나가 필요합니다.".to_string());
        }
        self.record_history("MCP Set Key Ease");
        let st = self.current_stack_mut().ok_or("활성 클립이 없습니다.")?;
        let clip = st.active_clip_mut();
        let mut updated = 0usize;
        for tr in &mut clip.tracks {
            if bones.as_ref().is_some_and(|only| !only.contains(&tr.bone_index)) {
                continue;
            }
            for kt in tr.key_times().into_iter().filter(|&kt| asked(kt)) {
                let mut ts = tr.key_tangent_at(kt, KEY_EPS).unwrap_or_default();
                if clear && ts.ease.is_none() && ts.custom_bezier.is_none() {
                    continue;
                }
                // A Bezier wins over a preset, as it does in playback; with neither, both are cleared.
                ts.custom_bezier = bezier;
                ts.ease = preset.filter(|_| bezier.is_none());
                tr.set_key_tangent(kt, ts, KEY_EPS);
                updated += 1;
            }
        }
        self.sync_working_pose();
        Ok(json!({ "updated_keys": updated }))
    }

    pub(super) fn cmd_set_key_tangent(&mut self, params: &Value) -> Result<Value, String> {
        let bones = self.resolve_bone_or_bones(params)?;
        let asked = key_time_filter(params);
        let channels = read_channels(params)?;
        let mode = match params["mode"].as_str() {
            Some(raw) => Some(TangentMode::parse(raw).ok_or_else(|| {
                format!("알 수 없는 탄젠트 '{raw}'. auto, aligned, free, linear, step, flat 중 하나를 쓰세요.")
            })?),
            None => None,
        };
        let ins = read_per_axis(params, "in_tangent")?;
        let outs = read_per_axis(params, "out_tangent")?;
        let sloped = ins.iter().chain(&outs).any(Option::is_some);
        if sloped && mode.is_some_and(|m| !m.has_own_slopes()) {
            return Err("in_tangent와 out_tangent는 mode가 free나 aligned일 때만 쓸 수 있습니다.".to_string());
        }
        if mode == Some(TangentMode::Aligned)
            && ins.iter().zip(&outs).any(|(a, b)| matches!((a, b), (Some(a), Some(b)) if (a - b).abs() > 1e-5))
        {
            return Err("aligned는 들어오고 나가는 기울기가 같아야 합니다. 다르게 두려면 mode:free를 쓰세요.".to_string());
        }
        let weight = |key: &str| match params[key].as_f64() {
            Some(w) if !(0.02..=0.95).contains(&w) => Err(format!("{key}는 0.02에서 0.95 사이여야 합니다(기본 0.333).")),
            w => Ok(w.map(|w| w as f32)),
        };
        let (in_weight, out_weight) = (weight("in_weight")?, weight("out_weight")?);
        let ease = read_ease(params, "ease")?;
        let bezier = read_bezier(params)?;
        let shaped = mode.is_some() || sloped || in_weight.is_some() || out_weight.is_some();
        if !shaped && ease.is_none() && bezier.is_none() {
            return Err("mode, in_tangent/out_tangent, in_weight/out_weight, ease, bezier 중 하나는 필요합니다.".to_string());
        }
        self.record_history("MCP Set Key Tangent");
        let st = self.current_stack_mut().ok_or("활성 클립이 없습니다.")?;
        let clip = st.active_clip_mut();
        let interpolation = clip.interpolation;
        let mut updated = 0usize;
        for tr in &mut clip.tracks {
            if bones.as_ref().is_some_and(|only| !only.contains(&tr.bone_index)) {
                continue;
            }
            let times: Vec<f64> = tr.key_times().into_iter().filter(|&kt| asked(kt)).collect();
            if times.is_empty() {
                continue;
            }
            let curves: Vec<_> = channels.iter().map(|&(_, group, axis)| (group, axis, channel_keys(tr, group, axis))).collect();
            for kt in times {
                let mut ts = tr.key_tangent_at(kt, KEY_EPS).unwrap_or_default();
                for (group, axis, keys) in curves.iter().filter(|_| shaped) {
                    // A key that turns the bone but does not move it has no translation to shape.
                    let Some(at) = keys.iter().position(|k| (k.time - kt).abs() <= KEY_EPS) else { continue };
                    let slot = match group {
                        0 => &mut ts.t[*axis],
                        1 => &mut ts.r[*axis],
                        _ => &mut ts.s[*axis],
                    };
                    let mut ct = slot.unwrap_or_default();
                    let had_slopes = ct.mode.has_own_slopes();
                    ct.mode = mode.unwrap_or(if sloped && !had_slopes { TangentMode::Free } else { ct.mode });
                    if ct.mode.has_own_slopes() {
                        if !had_slopes {
                            // Starts from the slope the key plays now, as dragging a handle does.
                            ct.in_tangent = auto_slope(keys, at);
                            ct.out_tangent = ct.in_tangent;
                        }
                        let (i, o) = (ins[*axis], outs[*axis]);
                        let aligned = ct.mode == TangentMode::Aligned;
                        ct.in_tangent = i.or(o.filter(|_| aligned)).unwrap_or(ct.in_tangent);
                        ct.out_tangent = o.or(i.filter(|_| aligned)).unwrap_or(ct.out_tangent);
                    } else {
                        ct.in_tangent = 0.0;
                        ct.out_tangent = 0.0;
                    }
                    ct.in_weight = in_weight.unwrap_or(ct.in_weight);
                    ct.out_weight = out_weight.unwrap_or(ct.out_weight);
                    // Plain auto is what a key without an entry plays.
                    *slot = Some(ct).filter(|c| !c.is_default_auto());
                }
                if ease.is_some() || bezier.is_some() {
                    ts.custom_bezier = bezier;
                    ts.ease = ease.filter(|_| bezier.is_none());
                }
                tr.set_key_tangent(kt, ts, KEY_EPS);
                updated += 1;
            }
            if shaped && channels.iter().any(|c| c.1 == 1) {
                crate::cleanup::fix_track_flips(tr);
            }
        }
        self.sync_working_pose();
        if updated == 0 {
            return Err("그 본과 시각에 키가 없습니다. list_keys로 키 시간을 확인하세요.".to_string());
        }
        let mut out = json!({ "updated_keys": updated, "channels": channels.iter().map(|c| c.0).collect::<Vec<_>>() });
        if interpolation != Interpolation::Smooth && shaped && mode != Some(TangentMode::Auto) {
            out["warning"] = json!(format!(
                "클립 보간이 {}라서, 앞 키에도 탄젠트를 주지 않으면 이 키로 들어오는 쪽은 바뀌지 않습니다. set_interpolation으로 smooth를 먼저 켜는 편이 좋습니다.",
                interpolation.as_str()
            ));
        }
        Ok(out)
    }

    pub(super) fn cmd_get_key_tangent(&mut self, params: &Value) -> Result<Value, String> {
        let model = self.model.as_ref().ok_or("로드된 모델이 없습니다.")?;
        let only = self.resolve_bone_or_bones(params)?;
        let asked = key_time_filter(params);
        // Asked about nothing in particular, only the keys that were shaped by hand are worth reading.
        let all = only.is_some() || ["time", "start_time", "end_time"].iter().any(|k| params[*k].is_number());
        let clip = self.current_stack().ok_or("활성 클립이 없습니다.")?.active_clip();
        let mut bones = serde_json::Map::new();
        for tr in &clip.tracks {
            let Some(bone) = model.skeleton.bones.get(tr.bone_index) else { continue };
            if only.as_ref().is_some_and(|only| !only.contains(&tr.bone_index)) {
                continue;
            }
            let keys: Vec<Value> = tr
                .key_times()
                .into_iter()
                .filter(|&kt| asked(kt))
                .map(|kt| (kt, tr.key_tangent_at(kt, KEY_EPS)))
                .filter(|(_, ts)| all || ts.is_some())
                .map(|(kt, ts)| {
                    let ts = ts.unwrap_or_default();
                    let mut shaped = serde_json::Map::new();
                    let mut modes = Vec::new();
                    for (name, group, axis) in CHANNELS {
                        if let Some(ct) = [ts.t, ts.r, ts.s][group as usize][axis] {
                            modes.push(ct.mode);
                            shaped.insert(name.to_string(), json!({
                                "mode": ct.mode.as_str(),
                                "in_tangent": ct.in_tangent,
                                "out_tangent": ct.out_tangent,
                                "in_weight": ct.in_weight,
                                "out_weight": ct.out_weight,
                            }));
                        }
                    }
                    let mode = match modes.first() {
                        None => "auto",
                        Some(m) if modes.iter().all(|x| x == m) => m.as_str(),
                        Some(_) => "mixed",
                    };
                    json!({
                        "time": kt,
                        "mode": mode,
                        "channels": shaped,
                        "ease": ts.ease.map(EasePreset::as_str),
                        "bezier": ts.custom_bezier,
                    })
                })
                .collect();
            if keys.is_empty() {
                continue;
            }
            let mut name = bone.name.clone();
            if bones.contains_key(&name) {
                name = format!("{}#{}", bone.name, tr.bone_index);
            }
            bones.insert(name, Value::Array(keys));
        }
        Ok(json!({ "interpolation": clip.interpolation.as_str(), "bones": bones }))
    }

    pub(super) fn cmd_fit_speed_bezier(&mut self, params: &Value) -> Result<Value, String> {
        let skel = self.model.as_ref().ok_or("로드된 모델이 없습니다.")?.skeleton.clone();
        let (lead, point) = self.resolve_moving_point(&params["bone"])?;
        let targets = match params["target_bones"].as_array() {
            Some(a) => Some(a.iter().map(|b| self.resolve_bone(b)).collect::<Result<Vec<_>, _>>()?),
            None => None,
        };
        let max_slope = params["max_slope"].as_f64().unwrap_or(3.0) as f32;
        if max_slope <= 0.0 {
            return Err("max_slope는 0보다 커야 합니다(기본 3).".to_string());
        }
        let mut points = Vec::new();
        for p in params["points"].as_array().ok_or("points([{time, speed}, ...])가 필요합니다.")? {
            match (p["time"].as_f64(), p["speed"].as_f64()) {
                (Some(t), Some(v)) if v >= 0.0 => points.push((t, v as f32)),
                _ => return Err(format!("points에는 time(초)과 0 이상의 speed(m/s)가 있어야 합니다: {p}")),
            }
        }
        points.sort_by(|a, b| a.0.total_cmp(&b.0));
        let same = |a: f64, b: f64| (a - b).abs() <= KEY_EPS * 10.0;
        if points.len() < 2 || points.windows(2).any(|w| same(w[0].0, w[1].0)) {
            return Err("points에는 서로 다른 시각이 두 개 이상 있어야 합니다.".to_string());
        }

        // The path is measured with every segment played straight: that is what a Bezier plays.
        let mut straight = self.current_stack().ok_or("활성 클립이 없습니다.")?.clone();
        let mut fitted: Vec<(usize, f64, usize)> = Vec::new();
        let mut skipped: BTreeMap<usize, &str> = BTreeMap::new();
        for tr in &mut straight.active_clip_mut().tracks {
            if targets.as_ref().is_some_and(|only| !only.contains(&tr.bone_index)) {
                continue;
            }
            let times = tr.key_times();
            // A bone with one key stands still: nothing to time, nothing to report.
            if targets.is_none() && times.len() < 2 {
                continue;
            }
            for (seg, w) in points.windows(2).enumerate() {
                let (t0, t1) = (w[0].0, w[1].0);
                let shaped = |t: f64| {
                    tr.key_tangent_at(t, KEY_EPS).is_some_and(|ts| ts.t.iter().chain(&ts.r).any(Option::is_some))
                };
                match times.iter().position(|&t| same(t, t0)) {
                    Some(i) if times.get(i + 1).is_some_and(|&t| same(t, t1)) => {
                        if shaped(times[i]) || shaped(times[i + 1]) {
                            skipped.insert(tr.bone_index, "축마다 준 탄젠트가 있어 이징이 듣지 않습니다(set_key_tangent mode:auto로 지우세요)");
                            continue;
                        }
                        tr.set_key_ease(times[i], Some(EasePreset::Linear), KEY_EPS);
                        fitted.push((tr.bone_index, times[i], seg));
                    }
                    None if !times.iter().any(|&t| t > t0 && t < t1) => {}
                    _ => {
                        skipped.insert(tr.bone_index, "두 시각에 이어진 키가 없습니다(사이에 다른 키가 있거나 키 시각이 다릅니다)");
                    }
                }
            }
        }
        if fitted.is_empty() {
            return Err("points의 이웃한 두 시각에 이어진 키를 가진 본이 없습니다. list_keys로 키 시각을 확인하고 그 시각을 그대로 넣으세요.".to_string());
        }
        let at = |t: f64| skel.compute_world_matrices(&straight.evaluate(&skel, t))[lead].transform_point3(point);
        let mut segments = Vec::new();
        for (seg, w) in points.windows(2).enumerate() {
            let ((t0, v0), (t1, v1)) = (w[0], w[1]);
            let steps = (((t1 - t0) * straight.fps() as f64 * 4.0).round() as usize).max(4);
            let path: Vec<Vec3> = (0..=steps).map(|i| at(t0 + (t1 - t0) * i as f64 / steps as f64)).collect();
            let distance: f32 = path.windows(2).map(|p| p[1].distance(p[0])).sum();
            let seconds = (t1 - t0) as f32;
            let bezier = speed_bezier(distance, seconds, v0, v1, max_slope);
            let average = distance / seconds;
            // The path runs slower or faster than its average near a key, and the speed there with it.
            let near = |t: f64, u: f64| at(t).distance(at(u)) / 1e-3;
            segments.push((bezier, json!({
                "start_time": t0,
                "end_time": t1,
                "distance_m": distance,
                "average_speed": average,
                "bezier": bezier,
                // What the segment really starts and ends at, which is not always what was asked for.
                "start_speed": bezier[1] * 3.0 * near(t0, t0 + 1e-3),
                "end_speed": (1.0 - bezier[3]) * 3.0 * near(t1 - 1e-3, t1),
                "capped": v0.max(v1) > max_slope * average + 1e-3,
                "keys": fitted.iter().filter(|f| f.2 == seg).count(),
            })));
        }
        self.record_history("MCP Fit Speed Bezier");
        let st = self.current_stack_mut().ok_or("활성 클립이 없습니다.")?;
        let clip = st.active_clip_mut();
        for &(bone, time, seg) in &fitted {
            if let Some(tr) = clip.tracks.iter_mut().find(|t| t.bone_index == bone) {
                let mut ts = tr.key_tangent_at(time, KEY_EPS).unwrap_or_default();
                ts.ease = None;
                ts.custom_bezier = Some(segments[seg].0);
                tr.set_key_tangent(time, ts, KEY_EPS);
            }
        }
        self.sync_working_pose();
        let skipped: Vec<Value> =
            skipped.iter().map(|(&b, why)| json!({ "bone": skel.bones[b].name, "reason": why })).collect();
        Ok(json!({
            "updated_keys": fitted.len(),
            "segments": segments.into_iter().map(|s| s.1).collect::<Vec<_>>(),
            "skipped": skipped,
        }))
    }

    pub(super) fn cmd_apply_hitstop(&mut self, params: &Value) -> Result<Value, String> {
        let skel = self.model.as_ref().ok_or("로드된 모델이 없습니다.")?.skeleton.clone();
        let impact_time = params["time"].as_f64().unwrap_or(self.play_time);
        let fps = self.current_stack().ok_or("활성 클립이 없습니다.")?.fps();
        let cfg = HitstopConfig {
            // 0.1 second.
            hold_frames: params["hold_frames"].as_u64().map_or((0.1 * fps).round().max(1.0) as u32, |n| n as u32),
            shake_amplitude: params["shake_amplitude"].as_f64().unwrap_or(0.015) as f32,
            squash_amount: params["squash_amount"].as_f64().unwrap_or(0.12) as f32,
        };
        let bones = self.resolve_bone_filter(params)?.unwrap_or_default();
        self.record_history("MCP Hitstop Impact");
        let st = self.current_stack_mut().ok_or("활성 클립이 없습니다.")?;
        let written = apply_hitstop_impact(st, &skel, impact_time, &cfg, &bones, KEY_EPS)?;
        let duration = st.duration();
        self.sync_working_pose();
        Ok(json!({ "written_keys": written, "duration": duration }))
    }

    pub(super) fn cmd_offset_chain_keys(&mut self, params: &Value) -> Result<Value, String> {
        let skel = self.model.as_ref().ok_or("로드된 모델이 없습니다.")?.skeleton.clone();
        let mut own = Vec::new();
        for (name, frames) in params["bone_offsets"].as_object().into_iter().flatten() {
            let frames = frames.as_f64().ok_or_else(|| format!("bone_offsets.{name}은 프레임 수여야 합니다(음수는 앞당김)."))?;
            own.push((self.resolve_bone(&json!(name))?, frames));
        }
        let chain = match (self.resolve_bone_filter(params)?, params["frames_per_bone"].as_f64()) {
            (Some(bones), Some(frames)) => Some((bones, frames)),
            (None, None) if !own.is_empty() => None,
            _ => return Err("bones 배열(2개 이상)과 frames_per_bone, 또는 bone_offsets가 필요합니다.".to_string()),
        };
        let range = match (params["start_time"].as_f64(), params["end_time"].as_f64()) {
            (Some(a), Some(b)) => Some((a, b)),
            _ => None,
        };
        self.record_history("MCP Offset Chain Keys");
        let st = self.current_stack_mut().ok_or("활성 클립이 없습니다.")?;
        let clip = st.active_clip_mut();
        let mut shifted = 0;
        if let Some((bones, frames)) = chain {
            // A bone with an offset of its own keeps its place in the chain but moves by its own.
            let mut offsets = chain_offsets(&skel, &bones, frames);
            offsets.retain(|(b, _)| own.iter().all(|(o, _)| o != b));
            shifted += offset_bone_keys(clip, &offsets, range, KEY_EPS);
        }
        shifted += offset_bone_keys(clip, &own, range, KEY_EPS);
        self.sync_working_pose();
        Ok(json!({ "shifted_keys": shifted }))
    }
}
