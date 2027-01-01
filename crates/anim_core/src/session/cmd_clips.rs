use super::*;

impl AnimSession {
    pub(super) fn cmd_get_scene_info(&mut self, params: &Value) -> Result<Value, String> {
        let with_bones = params["bones"].as_bool() != Some(false);
        let model_info = self.model.as_ref().map(|m| {
            let bones: Vec<Value> = m
                .skeleton
                .bones
                .iter()
                .enumerate()
                .map(|(i, b)| {
                    json!({
                        "index": i,
                        "name": b.name,
                        "parent": b.parent,
                    })
                })
                .collect();
            let mut info = json!({
                "name": m.name,
                "bone_count": m.skeleton.bones.len(),
                "vertices": m.total_vertices(),
                "triangles": m.total_triangles(),
                "morph_targets": m.morph_target_names(),
            });
            if with_bones {
                info["bones"] = json!(bones);
            }
            info
        });
        let clips: Vec<Value> = self
            .stacks
            .iter()
            .enumerate()
            .map(|(i, s)| {
                json!({
                    "index": i,
                    "name": s.base.name,
                    "duration": s.duration(),
                    "fps": s.fps(),
                    "interpolation": s.base.interpolation.as_str(),
                    "looping": s.base.looping,
                    "constraints_count": s.constraints.len(),
                    "morph_tracks_count": s.morph_tracks.len(),
                    "layers": s.layers.iter().enumerate().map(|(li, l)| json!({
                        "index": li,
                        "name": l.name,
                        "mode": format!("{:?}", l.mode),
                        "enabled": l.enabled,
                        "weight": l.weight,
                        "interpolation": l.clip.interpolation.as_str(),
                        "looping": l.clip.looping,
                    })).collect::<Vec<_>>(),
                    "active_layer": s.active_layer,
                })
            })
            .collect();
        Ok(json!({
            "model": model_info,
            "model_path": self.model_path.as_ref().map(|p| p.display().to_string()),
            "project_path": self.project_path.as_ref().map(|p| p.display().to_string()),
            "active_stack": self.active_stack,
            "play_time": self.play_time,
            "selected_bone": self.selected_bone,
            "selected_bones": self.selected_bones,
            "character_forward": self.model.as_ref().map(|m| character_forward(&m.skeleton, &self.working_pose).to_array()),
            "clips": clips,
            "props": self.props_info(),
        }))
    }

    pub(super) fn cmd_set_time(&mut self, params: &Value) -> Result<Value, String> {
        let t = params["time"]
            .as_f64()
            .ok_or_else(|| "time 파라미터가 필요합니다.".to_string())?;
        self.play_time = t.max(0.0);
        self.sync_working_pose();
        Ok(json!({ "time": self.play_time }))
    }

    pub(super) fn cmd_trim_clip(&mut self, params: &Value) -> Result<Value, String> {
        let (s, e) = time_span(params)?;
        self.edit_clip_time("MCP Trim Clip", ClipTimeEdit::Trim(s, e))?;
        self.play_time = 0.0;
        self.sync_working_pose();
        Ok(json!({ "duration": self.current_stack().unwrap().duration() }))
    }

    pub(super) fn cmd_retime_segments(&mut self, params: &Value) -> Result<Value, String> {
        let arr = params["segments"]
            .as_array()
            .ok_or_else(|| "segments 배열이 필요합니다.".to_string())?;
        let segs: Vec<RetimeSegment> = arr
            .iter()
            .filter_map(|v| {
                Some(RetimeSegment {
                    start: v["start"].as_f64()?,
                    end: v["end"].as_f64()?,
                    speed: v["speed"].as_f64()?,
                })
            })
            .collect();
        if segs.len() != arr.len() {
            return Err("segments의 각 항목에는 숫자 start, end, speed가 필요합니다.".to_string());
        }
        if segs.iter().any(|g| g.end <= g.start || g.speed <= 0.0) {
            return Err("segments: end는 start보다, speed는 0보다 커야 합니다.".to_string());
        }
        self.edit_clip_time("MCP Retime", ClipTimeEdit::Retime(&segs))?;
        self.sync_working_pose();
        Ok(json!({ "duration": self.current_stack().unwrap().duration() }))
    }

    pub(super) fn cmd_check_loop(&mut self) -> Result<Value, String> {
        let model = self
            .model
            .as_ref()
            .ok_or_else(|| "로드된 모델이 없습니다.".to_string())?;
        let st = self
            .current_stack()
            .ok_or_else(|| "활성 클립이 없습니다.".to_string())?;
        let rep = check_loop_continuity(&model.skeleton, st);
        Ok(json!({
            "max_pos_diff_m": rep.max_pos_diff_m,
            "max_rot_diff_deg": rep.max_rot_diff_deg,
            "worst_bone": rep.worst_bone,
        }))
    }

    pub(super) fn cmd_make_seamless_loop(&mut self, params: &Value) -> Result<Value, String> {
        let blend = params["blend_time"].as_f64().unwrap_or(0.15);
        let skel = self
            .model
            .as_ref()
            .ok_or_else(|| "로드된 모델이 없습니다.".to_string())?
            .skeleton
            .clone();
        self.record_history("MCP Make Seamless Loop");
        let st = self
            .current_stack_mut()
            .ok_or_else(|| "활성 클립이 없습니다.".to_string())?;
        let travel = body_travel(&skel, st).length();
        let n = make_seamless_loop(st, blend);
        let rep = check_loop_continuity(&skel, st);
        self.sync_working_pose();
        let mut out = json!({
            "adjusted_bones": n, "looping": true,
            "max_pos_diff_m": rep.max_pos_diff_m, "max_rot_diff_deg": rep.max_rot_diff_deg,
        });
        if travel > 0.1 * char_scale(&skel) {
            out["warning"] = json!(format!("몸이 {travel:.2}m 나아가는 동작이라 끝에서 그만큼 되돌아옵니다. undo 한 뒤 make_in_place를 먼저 부르세요."));
        }
        Ok(out)
    }

    pub(super) fn cmd_make_in_place(&mut self, params: &Value) -> Result<Value, String> {
        let lock_y = params["lock_y"].as_bool().unwrap_or(false);
        let skel = self
            .model
            .as_ref()
            .ok_or_else(|| "로드된 모델이 없습니다.".to_string())?
            .skeleton
            .clone();
        let keep_sway = params["keep_sway"].as_bool().unwrap_or(false);
        self.record_history("MCP Make In-Place");
        let st = self
            .current_stack_mut()
            .ok_or_else(|| "활성 클립이 없습니다.".to_string())?;
        let before = body_travel(&skel, st);
        let locked = make_in_place(&skel, travel_clip(&skel, st)?, lock_y, keep_sway);
        // The game has to move the character by what was taken out.
        let removed = before - body_travel(&skel, st);
        let speed = removed.length() / (st.duration() as f32).max(1e-3);
        self.sync_working_pose();
        Ok(json!({ "locked_bone": locked, "removed_xz_m": [removed.x, removed.z], "removed_speed_m_s": speed }))
    }

    pub(super) fn cmd_undo(&mut self) -> Result<Value, String> {
        let label = self.undo().ok_or_else(|| "실행 취소할 내역이 없습니다.".to_string())?;
        Ok(json!({ "undone": label }))
    }

    pub(super) fn cmd_redo(&mut self) -> Result<Value, String> {
        let label = self.redo().ok_or_else(|| "다시 실행할 내역이 없습니다.".to_string())?;
        Ok(json!({ "redone": label }))
    }

    pub(super) fn cmd_retarget_anim(&mut self, params: &Value) -> Result<Value, String> {
        let p = params["path"]
            .as_str()
            .ok_or_else(|| "path 파라미터가 필요합니다.".to_string())?;
        let skel = self
            .model
            .as_ref()
            .ok_or_else(|| "로드된 모델이 없습니다.".to_string())?
            .skeleton
            .clone();
        let cfg = RetargetConfig {
            scale_root_translation: params["scale_root_translation"].as_bool().unwrap_or(true),
            preserve_target_bone_lengths: params["preserve_target_bone_lengths"]
                .as_bool()
                .unwrap_or(true),
            root_scale_override: params["root_scale_override"].as_f64().map(|v| v as f32),
            flat_feet: params["flat_feet"].as_bool().unwrap_or(false),
        };
        let ik_blend = params["ik_blend"].as_f64().unwrap_or(0.0).clamp(0.0, 1.0) as f32;
        let (clips, mapping, warning) = if ik_blend > 1e-3 {
            let src = load_model(Path::new(p)).map_err(|e| e.to_string())?;
            if src.clips.is_empty() {
                return Err("외부 파일에 애니메이션 클립이 없습니다.".to_string());
            }
            let mapping = auto_map_skeletons(&src.skeleton, &skel);
            let retargeted: Vec<Clip> = src
                .clips
                .iter()
                .map(|c| retarget_clip_with_ik(&src.skeleton, c, &skel, &mapping, &cfg, ik_blend))
                .collect();
            (retargeted, mapping, None)
        } else {
            load_and_retarget_clips(Path::new(p), &skel, &cfg)?
        };
        let first_new = self.stacks.len();
        let count = clips.len();
        self.stacks.extend(clips.into_iter().map(LayerStack::from_base));
        self.active_stack = Some(first_new);
        self.play_time = 0.0;
        self.sync_working_pose();
        let mapped: std::collections::HashSet<usize> = mapping.iter().map(|m| m.dst_bone).collect();
        let left: Vec<&str> = skel.bones.iter().enumerate().filter(|(i, _)| !mapped.contains(i)).map(|(_, b)| b.name.as_str()).take(30).collect();
        let mut out = json!({
            "loaded_clips": count,
            "mapped_bones": mapping.len(),
            "unmapped_bones_sample": left,
            "active_stack": self.active_stack,
            "clips": self.clip_list(),
        });
        if let Some(warning) = warning {
            out["warning"] = json!(warning);
        }
        Ok(out)
    }

    pub(super) fn cmd_stitch_clips(&mut self, params: &Value) -> Result<Value, String> {
        let skel = self
            .model
            .as_ref()
            .ok_or_else(|| "로드된 모델이 없습니다.".to_string())?
            .skeleton
            .clone();
        let a = params["clip_a"]
            .as_u64()
            .ok_or_else(|| "clip_a 인덱스가 필요합니다.".to_string())? as usize;
        let b = params["clip_b"]
            .as_u64()
            .ok_or_else(|| "clip_b 인덱스가 필요합니다.".to_string())? as usize;
        let stack_a = self
            .stacks
            .get(a)
            .cloned()
            .ok_or_else(|| format!("clip_a 인덱스 범위 초과: {a}"))?;
        let stack_b = self
            .stacks
            .get(b)
            .cloned()
            .ok_or_else(|| format!("clip_b 인덱스 범위 초과: {b}"))?;
        let cfg = CrossfadeConfig {
            crossfade_sec: params["crossfade_sec"].as_f64().unwrap_or(0.20),
            align_root_xz: params["align_root_xz"].as_bool().unwrap_or(true),
            align_root_yaw: params["align_root_yaw"].as_bool().unwrap_or(true),
        };
        let stitched = stitch_clips_crossfade(&skel, &stack_a.into_clip(&skel), &stack_b.into_clip(&skel), &cfg);
        let dur = stitched.duration;
        let mut st = LayerStack::from_base(stitched);
        for from in [a, b] {
            st.descend_from(&self.stacks[from]);
        }
        self.stacks.push(st);
        self.active_stack = Some(self.stacks.len() - 1);
        self.play_time = 0.0;
        self.sync_working_pose();
        Ok(json!({ "clip_index": self.active_stack, "duration": dur }))
    }

    pub(super) fn cmd_new_clip(&mut self, method: &str, params: &Value) -> Result<Value, String> {
        let model = self.model.as_ref().ok_or_else(|| "로드된 모델이 없습니다.".to_string())?;
        let skel = &model.skeleton;
        let duration = params["duration"].as_f64().unwrap_or(1.0).max(1.0 / 60.0);
        // The pose it holds: a moment of the clip that is open, or the model as it was made.
        let from = params["from_time"].as_f64().unwrap_or(self.play_time);
        let pose = match self.current_stack() {
            Some(st) if params["rest"] != true => st.evaluate(skel, from),
            _ => skel.rest_pose(),
        };
        let fps = params["fps"]
            .as_f64()
            .map(|v| v.clamp(1.0, 240.0) as f32)
            .unwrap_or(60.0);
        let name = params["name"].as_str().map_or_else(|| format!("Clip_{}", self.stacks.len() + 1), str::to_string);
        let mut clip = Clip::new_empty(name.clone(), duration, fps);
        for (bi, tf) in pose.into_iter().enumerate() {
            clip.set_bone_key(bi, 0.0, tf, KEY_EPS);
        }
        let (idx, _) = self.place_composed(None, clip, method);
        Ok(json!({ "clip_index": idx, "name": name, "duration": duration, "fps": fps }))
    }

    pub(super) fn cmd_select_clip(&mut self, params: &Value) -> Result<Value, String> {
        let i = params["index"]
            .as_u64()
            .ok_or_else(|| "index가 필요합니다.".to_string())? as usize;
        if i >= self.stacks.len() {
            return Err(format!("클립 인덱스 범위 초과: {i}"));
        }
        self.active_stack = Some(i);
        self.play_time = 0.0;
        self.sync_working_pose();
        Ok(json!({ "active_stack": i, "name": self.stacks[i].base.name, "duration": self.stacks[i].duration() }))
    }

    pub(super) fn cmd_delete_clip(&mut self, method: &str, params: &Value) -> Result<Value, String> {
        let i = params["index"].as_u64().ok_or("index가 필요합니다.")? as usize;
        if i >= self.stacks.len() {
            return Err(format!("클립 인덱스 범위 초과: {i}"));
        }
        let previous = self.active_stack;
        let tracks = self.props.iter().map(|p| p.tracks.clone()).collect();
        let deleted = self.stacks.remove(i);
        let name = deleted.base.name.clone();
        for prop in &mut self.props {
            prop.tracks.retain_mut(|t| {
                if t.clip == i { return false; }
                if t.clip > i { t.clip -= 1; }
                true
            });
        }
        self.active_stack = match self.active_stack {
            _ if self.stacks.is_empty() => None,
            Some(a) if a > i => Some(a - 1),
            Some(a) => Some(a.min(self.stacks.len() - 1)),
            None => None,
        };
        self.play_time = 0.0;
        self.record_slots(method, i, 0, vec![deleted], previous, Some(tracks));
        self.sync_working_pose();
        Ok(json!({ "deleted": name, "active_stack": self.active_stack, "clips": self.clip_list() }))
    }

    pub(super) fn cmd_duplicate_clip(&mut self, method: &str, params: &Value) -> Result<Value, String> {
        let i = match params["index"].as_u64() {
            Some(v) => v as usize,
            None => self.active_stack.ok_or_else(|| "활성 클립이 없습니다.".to_string())?,
        };
        let mut st = self
            .stacks
            .get(i)
            .cloned()
            .ok_or_else(|| format!("클립 인덱스 범위 초과: {i}"))?;
        let name = params["name"]
            .as_str()
            .map(str::to_string)
            .unwrap_or_else(|| format!("{}_copy", st.base.name));
        st.rename(&name);
        st.receipt = 0;
        let previous = self.active_stack;
        let tracks = self.props.iter().map(|p| p.tracks.clone()).collect();
        self.stacks.push(st);
        let idx = self.stacks.len() - 1;
        for prop in &mut self.props {
            let copy: Vec<_> = prop.tracks.iter().filter(|t| t.clip == i).cloned().collect();
            prop.tracks.extend(copy.into_iter().map(|mut t| { t.clip = idx; t }));
        }
        self.active_stack = Some(idx);
        self.play_time = 0.0;
        self.record_slots(method, idx, 1, Vec::new(), previous, Some(tracks));
        self.sync_working_pose();
        Ok(json!({ "clip_index": idx, "name": self.stacks[idx].base.name }))
    }

    pub(super) fn cmd_rename_clip(&mut self, params: &Value) -> Result<Value, String> {
        let name = params["name"]
            .as_str()
            .filter(|n| !n.trim().is_empty())
            .ok_or_else(|| "name이 필요합니다.".to_string())?;
        let i = match params["index"].as_u64() {
            Some(v) => v as usize,
            None => self.active_stack.ok_or_else(|| "활성 클립이 없습니다.".to_string())?,
        };
        let st = self.stacks.get(i).ok_or_else(|| format!("클립 인덱스 범위 초과: {i}"))?;
        if st.base.name != name {
            self.record_clip_history(i, "MCP rename_clip");
            self.stacks[i].rename(name);
        }
        Ok(json!({ "clip_index": i, "name": name }))
    }

    pub(super) fn cmd_copy_range(&mut self, params: &Value) -> Result<Value, String> {
        let (s, e) = time_span(params)?;
        let at = params["insert_at"]
            .as_f64()
            .ok_or_else(|| "insert_at이 필요합니다.".to_string())?;
        let blend = params["blend_sec"].as_f64().unwrap_or(0.1);
        self.record_history("MCP Copy Range");
        let st = self
            .current_stack_mut()
            .ok_or_else(|| "활성 클립이 없습니다.".to_string())?;
        let dur = insert_stack_range(st, s, e, at, blend);
        self.sync_working_pose();
        Ok(json!({ "duration": dur }))
    }

    pub(super) fn cmd_list_markers(&mut self) -> Result<Value, String> {
        let st = self.current_stack().ok_or("활성 클립이 없습니다.")?;
        Ok(json!({ "clip": st.base.name, "duration": st.duration(), "markers": st.markers }))
    }

    pub(super) fn cmd_add_marker(&mut self, params: &Value) -> Result<Value, String> {
        let one = [params.clone()];
        let list = params["markers"].as_array().map_or(&one[..], Vec::as_slice);
        let mut add = Vec::new();
        for m in list {
            let name = m["name"].as_str().filter(|n| !n.trim().is_empty()).ok_or("마커마다 name이 필요합니다.")?;
            let time = m["time"].as_f64().ok_or("마커마다 time(초)이 필요합니다.")?;
            let end_time = m["end_time"].as_f64();
            if !time.is_finite() || end_time.is_some_and(|t| !t.is_finite()) {
                return Err("마커의 시각은 유한한 숫자여야 합니다.".into());
            }
            add.push((time, end_time, name.to_string()));
        }
        let replace = params["replace"].as_bool().unwrap_or(false);
        self.record_history("MCP Add Marker");
        let st = self.current_stack_mut().ok_or("활성 클립이 없습니다.")?;
        let dur = st.duration();
        if replace {
            st.markers.retain(|m| !add.iter().any(|a| a.2 == m.name));
        }
        for (time, end_time, name) in add {
            let start = time.clamp(0.0, dur);
            // Keep the order of simultaneous events on an identical retry.
            if st.markers.iter().any(|m| !m.auto_draft && m.name == name && m.time == start
                && m.end_time == end_time.map(|end| end.clamp(start, dur))) {
                continue;
            }
            // The same event marked again stays one, so a re-run stays tidy. At another time it is another event:
            // two blows are both called WeaponTrace.
            st.markers.retain(|m| m.name != name || (m.time - start).abs() > KEY_EPS);
            if let Some(et) = end_time {
                st.add_range_marker(start, et.clamp(start, dur), name);
            } else {
                st.add_marker(start, name);
            }
        }
        Ok(json!({ "markers": st.markers }))
    }
}
