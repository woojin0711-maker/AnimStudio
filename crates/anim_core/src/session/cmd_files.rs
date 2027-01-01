use super::*;

impl AnimSession {
    pub(super) fn cmd_load_model(&mut self, params: &Value) -> Result<Value, String> {
        let p = params["path"]
            .as_str()
            .ok_or_else(|| "path 파라미터가 필요합니다.".to_string())?;
        self.load_model_path(Path::new(p))?;
        Ok(json!({ "loaded": p, "clips": self.clip_list() }))
    }

    pub(super) fn cmd_load_anim(&mut self, params: &Value) -> Result<Value, String> {
        let p = params["path"]
            .as_str()
            .ok_or_else(|| "path 파라미터가 필요합니다.".to_string())?;
        let first_new = self.stacks.len();
        let count = self.load_anim_path(Path::new(p))?;
        let skel = &self.model.as_ref().unwrap().skeleton;
        let mut matched = vec![false; skel.bones.len()];
        for st in &self.stacks[first_new..] {
            for tr in &st.base.tracks {
                if let Some(m) = matched.get_mut(tr.bone_index) {
                    *m = true;
                }
            }
        }
        let matched_count = matched.iter().filter(|&&m| m).count();
        let faces: std::collections::BTreeSet<&str> =
            self.stacks[first_new..].iter().flat_map(|st| st.morph_tracks.keys().map(String::as_str)).collect();
        let missing: Vec<&str> = skel
            .bones
            .iter()
            .zip(&matched)
            .filter(|(_, &m)| !m)
            .map(|(b, _)| b.name.as_str())
            .take(30)
            .collect();
        let mut out = json!({
            "loaded_clips": count,
            "active_stack": self.active_stack,
            "matched_bones": matched_count,
            "skeleton_bones": skel.bones.len(),
            "unmatched_bones_sample": missing,
            "clips": self.clip_list(),
        });
        if !faces.is_empty() {
            out["morphs"] = json!(faces);
            let known = self.model.as_ref().unwrap().morph_target_names();
            let lacking: Vec<_> = faces.iter().filter(|f| !known.iter().any(|k| k == *f)).collect();
            if !lacking.is_empty() {
                out["morphs_not_on_model"] = json!(lacking);
            }
        }
        // Bones are matched by name only; a different naming scheme silently drops most tracks. A clip that
        // was made for a few bones is fine, and so is one of the face alone.
        if matched_count * 2 < skel.bones.len() && (matched_count > 0 || faces.is_empty()) {
            match crate::io::names_warning(Path::new(p), skel) {
                Some(w) => out["warning"] = json!(w),
                None => out["note"] = json!(format!("이 클립은 본 {}개 중 {matched_count}개만 움직입니다. 나머지는 기본 자세로 있습니다.", skel.bones.len())),
            }
        }
        Ok(out)
    }

    pub(super) fn cmd_open_project(&mut self, params: &Value) -> Result<Value, String> {
        let p = params["path"]
            .as_str()
            .ok_or_else(|| "path 파라미터가 필요합니다.".to_string())?;
        let ext = Path::new(p).extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
        if matches!(ext.as_str(), "fbx" | "glb" | "gltf") {
            return Err("프로젝트(.animproj.json)가 아니라 모델 파일입니다. load_model로 여세요.".to_string());
        }
        let unkept = self.open_project_path(Path::new(p))?;
        let mut out = json!({ "opened": p, "clips": self.clip_list() });
        let lost = self.props.iter().filter_map(|p| match &p.source {
            PropSource::File(f) if !Path::new(f).exists() => Some(f.as_str()),
            _ => None,
        });
        let lost: Vec<&str> = lost.collect();
        let unseen = (!lost.is_empty())
            .then(|| format!("소품 파일을 찾지 못해 보이지 않습니다(프로젝트에는 남습니다): {}", lost.join(", ")));
        let warnings: Vec<String> = unkept.into_iter().chain(unseen).collect();
        if !warnings.is_empty() {
            out["warning"] = json!(warnings.join(" "));
        }
        Ok(out)
    }

    pub(super) fn cmd_save_project(&mut self, params: &Value) -> Result<Value, String> {
        let p = params["path"]
            .as_str()
            .ok_or_else(|| "path 파라미터가 필요합니다.".to_string())?;
        if params["legacy_compatible"].as_bool() == Some(true) {
            let dropped = self.save_project_legacy_copy(Path::new(p))?;
            let mut out = json!({
                "saved": p,
                "legacy_compatible": true,
                "dropped_metadata": dropped,
            });
            if !dropped.is_empty() {
                out["warning"] = json!(format!(
                    "구버전 호환 사본 저장 완료: 관리/확장 정보 {}건이 제거되었습니다. 원본 프로젝트는 유지됩니다.",
                    dropped.len()
                ));
            }
            Ok(out)
        } else {
            let compat_warning = self.save_with_warning(Path::new(p))?;
            let mut out = json!({ "saved": p });
            if let Some(w) = compat_warning {
                out["compatibility_warning"] = json!(w);
            }
            Ok(out)
        }
    }

    pub(super) fn cmd_export_glb(&mut self, params: &Value) -> Result<Value, String> {
        let p = params["path"]
            .as_str()
            .ok_or_else(|| "path 파라미터가 필요합니다.".to_string())?;
        let model = self
            .model
            .as_ref()
            .ok_or_else(|| "로드된 모델이 없습니다.".to_string())?;
        let (stacks, clips) = self.clips_to_export(params)?;
        export_glb(Path::new(p), model, &stacks).map_err(|e| e.to_string())?;
        Ok(json!({ "exported": p, "clips": clips, "left_out": self.props_left_out() }))
    }

    pub(super) fn cmd_export_fbx(&mut self, params: &Value) -> Result<Value, String> {
        let p = params["path"]
            .as_str()
            .ok_or_else(|| "path 파라미터가 필요합니다.".to_string())?;
        let model = self
            .model
            .as_ref()
            .ok_or_else(|| "로드된 모델이 없습니다.".to_string())?;
        let preset = match params["preset"].as_str().unwrap_or("unreal").to_ascii_lowercase().as_str() {
            "unity" => FbxPreset::Unity,
            _ => FbxPreset::Unreal,
        };
        let (mut stacks, clips) = self.clips_to_export(params)?;
        let counts = prepare_fbx_volume(model, &mut stacks, params, true)?;
        export_fbx(Path::new(p), model, &stacks, preset).map_err(|e| e.to_string())?;
        Ok(json!({ "exported": p, "preset": format!("{preset:?}"), "volume_bones_per_clip": counts, "clips": clips, "left_out": self.props_left_out() }))
    }

    pub(super) fn cmd_list_presets(&mut self) -> Result<Value, String> {
        let mut store = PresetStore::new(PresetStore::default_root_dir());
        store.refresh_index()?;
        let meshes: Vec<Value> = store
            .meshes
            .iter()
            .map(|m| {
                json!({
                    "id": m.id,
                    "name": m.name,
                    "vertex_count": m.vertex_count,
                    "triangle_count": m.triangle_count,
                    "bone_count": m.bone_count,
                    "has_thumbnail_png": m.has_thumbnail_png,
                })
            })
            .collect();
        let anims: Vec<Value> = store
            .anims
            .iter()
            .map(|a| {
                json!({
                    "id": a.id,
                    "name": a.name,
                    "duration": a.duration,
                    "fps": a.fps,
                    "bone_count": a.bone_count,
                    "track_count": a.track_count,
                })
            })
            .collect();
        Ok(json!({ "meshes": meshes, "anims": anims }))
    }

    pub(super) fn cmd_save_mesh_preset(&mut self, params: &Value) -> Result<Value, String> {
        let model = self
            .model
            .as_ref()
            .ok_or_else(|| "로드된 모델이 없습니다.".to_string())?;
        let name = params["name"].as_str().unwrap_or(&model.name);
        let mut store = PresetStore::new(PresetStore::default_root_dir());
        let summary = store.save_mesh_preset(name, model, None)?;
        Ok(json!({
            "id": summary.id,
            "name": summary.name,
            "vertex_count": summary.vertex_count,
            "triangle_count": summary.triangle_count,
            "bone_count": summary.bone_count,
        }))
    }

    pub(super) fn cmd_save_anim_preset(&mut self, params: &Value) -> Result<Value, String> {
        let model = self
            .model
            .as_ref()
            .ok_or_else(|| "로드된 모델이 없습니다.".to_string())?;
        let clip = self
            .current_stack()
            .cloned()
            .ok_or_else(|| "활성 클립이 없습니다.".to_string())?
            .into_clip(&model.skeleton);
        let name = params["name"].as_str().unwrap_or(&clip.name);
        let mut store = PresetStore::new(PresetStore::default_root_dir());
        let summary = store.save_anim_preset(name, &model.skeleton, &clip)?;
        Ok(json!({
            "id": summary.id,
            "name": summary.name,
            "duration": summary.duration,
            "fps": summary.fps,
            "bone_count": summary.bone_count,
        }))
    }

    pub(super) fn cmd_apply_anim_preset(&mut self, params: &Value) -> Result<Value, String> {
        let id = params["id"]
            .as_str()
            .ok_or_else(|| "id 파라미터가 필요합니다.".to_string())?;
        let skel = self
            .model
            .as_ref()
            .ok_or_else(|| "로드된 모델이 없습니다.".to_string())?
            .skeleton
            .clone();
        let store = PresetStore::new(PresetStore::default_root_dir());
        let payload = store.load_anim_preset(id)?;
        let same_skel = payload.source_skeleton.bones.len() == skel.bones.len()
            && payload
                .source_skeleton
                .bones
                .iter()
                .zip(skel.bones.iter())
                .all(|(a, b)| a.name == b.name);
        let clip = if same_skel {
            payload.clip
        } else {
            let mapping = auto_map_skeletons(&payload.source_skeleton, &skel);
            if mapping.is_empty() {
                return Err("프리셋 스켈레톤과 현재 캐릭터 스켈레톤이 호환되지 않습니다.".to_string());
            }
            retarget_clip(
                &payload.source_skeleton,
                &payload.clip,
                &skel,
                &mapping,
                &RetargetConfig::default(),
            )
        };

        let stitch = params["stitch"].as_bool().unwrap_or(false)
            || params["stitch_at_time"].is_number();
        if stitch && self.current_stack().is_some() {
            self.record_history("MCP Stitch Anim Preset");
            let mut cur = self.current_stack().unwrap().clone();
            let (interpolation, auto_fix) = (cur.base.interpolation, cur.auto_fix.clone());
            let mut markers = std::mem::take(&mut cur.markers);
            let cfg = CrossfadeConfig {
                crossfade_sec: params["crossfade_sec"].as_f64().unwrap_or(0.20),
                align_root_xz: params["align_root_xz"].as_bool().unwrap_or(true),
                align_root_yaw: params["align_root_yaw"].as_bool().unwrap_or(true),
            };
            let mut before = cur.into_clip(&skel);
            cut_clip_for_stitch(&mut before, params["stitch_at_time"].as_f64(), cfg.crossfade_sec);
            let stitched = Clip { interpolation, ..stitch_clips_crossfade(&skel, &before, &clip, &cfg) };
            // What came after the cut is gone, and its markers with it.
            markers.retain(|m| m.time <= before.duration + KEY_EPS);
            let dur = stitched.duration;
            if let Some(st) = self.current_stack_mut() {
                *st = LayerStack { extra_fields: st.extra_fields.clone(), markers, auto_fix, slash_intent: st.slash_intent.clone(), motion_style: st.motion_style.clone(), production_intent: st.production_intent.clone(), receipt: st.receipt, lock_history: st.lock_history.clone(), ..LayerStack::from_base(stitched) };
                st.keep_loop();
            }
            self.sync_working_pose();
            Ok(json!({ "applied": id, "stitched": true, "duration": dur, "retargeted": !same_skel }))
        } else {
            let dur = clip.duration;
            self.stacks.push(LayerStack::from_base(clip));
            self.active_stack = Some(self.stacks.len() - 1);
            self.play_time = 0.0;
            self.sync_working_pose();
            Ok(json!({ "applied": id, "stitched": false, "clip_index": self.active_stack, "duration": dur, "retargeted": !same_skel }))
        }
    }

    pub(super) fn cmd_export_bvh(&mut self, params: &Value) -> Result<Value, String> {
        let p = params["path"].as_str().ok_or("path 파라미터가 필요합니다.")?;
        let model = self.model.as_ref().ok_or("로드된 모델이 없습니다.")?;
        let st = self.current_stack().ok_or("활성 클립이 없습니다.")?;
        export_bvh(Path::new(p), &model.skeleton, st).map_err(|e| e.to_string())?;
        Ok(json!({ "exported": p, "clip": st.base.name }))
    }

    pub(super) fn cmd_export_usda(&mut self, params: &Value) -> Result<Value, String> {
        let p = params["path"].as_str().ok_or("path 파라미터가 필요합니다.")?;
        let model = self.model.as_ref().ok_or("로드된 모델이 없습니다.")?;
        let st = self.current_stack().ok_or("활성 클립이 없습니다.")?;
        let anim_only = params["anim_only"].as_bool().unwrap_or(false);
        export_usda(Path::new(p), model, st, anim_only).map_err(|e| e.to_string())?;
        Ok(json!({ "exported": p, "clip": st.base.name, "anim_only": anim_only }))
    }

    pub(super) fn cmd_batch_export(&mut self, params: &Value) -> Result<Value, String> {
        let out_dir = params["out_dir"].as_str().ok_or("out_dir 파라미터가 필요합니다.")?;
        let model = self.model.as_ref().ok_or("로드된 모델이 없습니다.")?;
        let cfg = batch_config(params)?;
        let (mut stacks, clips) = self.clips_to_export(params)?;
        let counts = prepare_fbx_volume(model, &mut stacks, params, matches!(cfg.format, BatchExportFormat::FbxUnreal | BatchExportFormat::FbxUnity))?;
        let paths = batch_export_clips(Path::new(out_dir), model, &stacks, &cfg)
            .map_err(|e| e.to_string())?;
        let files: Vec<String> = paths.iter().map(|p| p.display().to_string()).collect();
        Ok(json!({ "exported_count": files.len(), "volume_bones_per_clip": counts, "clips": clips, "files": files }))
    }

    pub(super) fn cmd_export_notifies(&mut self, params: &Value) -> Result<Value, String> {
        if params.get("auto_draft").is_some_and(|v| !v.is_boolean()) {
            return Err("auto_draft는 true 또는 false로 지정하세요.".into());
        }
        if params["auto_draft"] == true {
            return self.export_notify_draft(params);
        }
        if ["preset", "target_fps", "offsets_ms", "apply_to_clip", "clear_auto_draft"].iter().any(|k| params.get(k).is_some()) {
            return Err("초안 옵션에는 auto_draft:true가 필요합니다.".into());
        }
        let (stacks, _) = self.clips_to_export(params)?;
        let text = export_engine_notifies_json(&stacks);
        if let Some(p) = params["path"].as_str() {
            if let Some(parent) = Path::new(p).parent() {
                if !parent.as_os_str().is_empty() {
                    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                }
            }
            std::fs::write(p, &text).map_err(|e| e.to_string())?;
            Ok(json!({ "exported": p, "bytes": text.len() }))
        } else {
            let parsed: Value = serde_json::from_str(&text).unwrap_or_else(|_| json!(text));
            Ok(parsed)
        }
    }
}
