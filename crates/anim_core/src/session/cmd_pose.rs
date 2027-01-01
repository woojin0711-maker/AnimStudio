use super::*;

impl AnimSession {
    pub(super) fn cmd_select_bone(&mut self, params: &Value) -> Result<Value, String> {
        if let Some(arr) = params["bones"].as_array() {
            let mut list = Vec::new();
            for v in arr {
                let bi = self.resolve_bone(v)?;
                if !list.contains(&bi) {
                    list.push(bi);
                }
            }
            self.selected_bone = list.last().copied();
            self.selected_bones = list;
            Ok(json!({
                "selected_bone": self.selected_bone,
                "selected_bones": self.selected_bones,
            }))
        } else {
            let bi = self.resolve_bone(&params["bone"])?;
            if params["add"].as_bool() == Some(true) {
                if !self.selected_bones.contains(&bi) {
                    self.selected_bones.push(bi);
                }
            } else {
                self.selected_bones = vec![bi];
            }
            self.selected_bone = Some(bi);
            Ok(json!({
                "selected_bone": self.selected_bone,
                "selected_bones": self.selected_bones,
            }))
        }
    }

    pub(super) fn cmd_get_bone_pose(&mut self, params: &Value) -> Result<Value, String> {
        let bi = self.resolve_bone(&params["bone"])?;
        let model = self
            .model
            .as_ref()
            .ok_or_else(|| "로드된 모델이 없습니다.".to_string())?;
        let tf = self
            .working_pose
            .get(bi)
            .copied()
            .unwrap_or_else(|| model.skeleton.bones[bi].rest_local);
        let world = model.skeleton.compute_world_matrices(&self.working_pose);
        let wpos = world.get(bi).map(|m| m.transform_point3(Vec3::ZERO)).unwrap_or(Vec3::ZERO);
        let wrot = world.get(bi).map(|m| m.to_scale_rotation_translation().1).unwrap_or(Quat::IDENTITY);
        let (rx, ry, rz) = tf.rotation.to_euler(EulerRot::XYZ);
        Ok(json!({
            "bone_index": bi,
            "name": model.skeleton.bones[bi].name,
            "translation": tf.translation.to_array(),
            "rotation_quat": tf.rotation.to_array(),
            "rotation_deg": [rx.to_degrees(), ry.to_degrees(), rz.to_degrees()],
            "scale": tf.scale.to_array(),
            "world_position": wpos.to_array(),
            "world_rotation_quat": wrot.to_array(),
        }))
    }

    pub(super) fn cmd_set_bone_pose(&mut self, params: &Value) -> Result<Value, String> {
        let bi = self.resolve_bone(&params["bone"])?;
        let length = self.current_stack().map(|s| s.duration());
        if let Some(t) = params["time"].as_f64() {
            self.play_time = t.max(0.0);
            self.sync_working_pose();
        }
        let mut tf = self
            .working_pose
            .get(bi)
            .copied()
            .ok_or_else(|| "유효하지 않은 본 인덱스".to_string())?;
        // With `from`, a move or a turn counts from that pose and not from where the bone is now:
        // the key says where the bone is, so a second call does not push it further.
        let mut frame = self.working_pose.clone();
        if let Some(from) = params["from"].as_str() {
            let skel = &self.model.as_ref().unwrap().skeleton;
            frame = match from {
                "start" => self.current_stack().map_or_else(|| skel.rest_pose(), |s| s.evaluate(skel, 0.0)),
                "rest" => skel.rest_pose(),
                other => return Err(format!("from은 start, rest 중 하나입니다: {other}")),
            };
            tf = frame[bi];
        }
        if let Some(arr) = params["translation"].as_array() {
            if arr.len() == 3 {
                tf.translation = Vec3::new(
                    arr[0].as_f64().unwrap_or(0.0) as f32,
                    arr[1].as_f64().unwrap_or(0.0) as f32,
                    arr[2].as_f64().unwrap_or(0.0) as f32,
                );
            }
        }
        if let Some(a) = params["move_by_world"].as_array().filter(|a| a.len() == 3) {
            let d = |i: usize| a[i].as_f64().unwrap_or(0.0) as f32;
            let skel = &self.model.as_ref().unwrap().skeleton;
            let parent = skel.bones[bi]
                .parent
                .map(|p| skel.compute_world_matrices(&frame)[p])
                .unwrap_or(glam::Mat4::IDENTITY);
            tf.translation += parent.inverse().transform_vector3(Vec3::new(d(0), d(1), d(2)));
        }
        if let Some(arr) = params["rotate_by_deg"].as_array().filter(|a| a.len() == 3) {
            let d = |i: usize| (arr[i].as_f64().unwrap_or(0.0) as f32).to_radians();
            let delta = Quat::from_euler(EulerRot::XYZ, d(0), d(1), d(2));
            let model = self.model.as_ref().unwrap();
            let skel = &model.skeleton;
            let parent_rot = skel.bones[bi]
                .parent
                // A parent scaled to zero has no rotation to read; its children turn as if it had none.
                .map(|p| Transform::from_mat4_or_identity(skel.compute_world_matrices(&frame)[p]).rotation)
                .unwrap_or(Quat::IDENTITY);
            let space = params["space"].as_str().unwrap_or("local");
            let world_delta = match space {
                "local" => None,
                "world" => Some(delta),
                "character" => {
                    // Right-handed (left, up, forward): +x leans forward, +y turns left,
                    // +z tilts toward the character's right.
                    let f = character_forward(skel, &frame);
                    let basis = Quat::from_mat3(&glam::Mat3::from_cols(Vec3::Y.cross(f), Vec3::Y, f));
                    Some(basis * delta * basis.inverse())
                }
                other => return Err(format!("space는 local, world, character 중 하나입니다: {other}")),
            };
            tf.rotation = match world_delta {
                None => tf.rotation * delta,
                Some(wd) => parent_rot.inverse() * wd * parent_rot * tf.rotation,
            }
            .normalize();
        } else if let Some(arr) = params["rotation_deg"].as_array() {
            if arr.len() == 3 {
                tf.rotation = Quat::from_euler(
                    EulerRot::XYZ,
                    (arr[0].as_f64().unwrap_or(0.0) as f32).to_radians(),
                    (arr[1].as_f64().unwrap_or(0.0) as f32).to_radians(),
                    (arr[2].as_f64().unwrap_or(0.0) as f32).to_radians(),
                )
                .normalize();
            }
        } else if let Some(arr) = params["rotation_quat"].as_array() {
            if arr.len() == 4 {
                tf.rotation = unit_quat(arr, "rotation_quat")?;
            }
        }
        if let Some(arr) = params["scale"].as_array() {
            if arr.len() == 3 {
                tf.scale = Vec3::new(
                    arr[0].as_f64().unwrap_or(1.0) as f32,
                    arr[1].as_f64().unwrap_or(1.0) as f32,
                    arr[2].as_f64().unwrap_or(1.0) as f32,
                );
            }
        }
        if !(tf.translation.is_finite() && tf.rotation.is_finite() && tf.scale.is_finite()) {
            return Err("자세 값이 너무 크거나 숫자로 계산되지 않아 키를 찍지 않았습니다. 값을 확인하세요.".to_string());
        }
        self.ensure_active_stack();
        self.record_history("MCP Set Bone Pose");
        let mut clamped = Vec::new();
        if params["apply_limits"].as_bool().unwrap_or(self.ik_limits) {
            let skel = &self.model.as_ref().unwrap().skeleton;
            let mut pose = self.working_pose.clone();
            pose[bi] = tf;
            clamped = crate::anatomy::clamp_edit(skel, &self.working_pose, &mut pose, self.grip_bone());
            tf = pose[bi];
        }
        if let Some(slot) = self.working_pose.get_mut(bi) {
            *slot = tf;
        }
        self.key_bone_at_current_time(bi, tf);
        self.sync_working_pose();
        let mut out = json!({ "bone_index": bi, "time": self.play_time });
        if !clamped.is_empty() {
            let round = |v: f32| (v * 10.0).round() / 10.0;
            out["clamped"] = clamped
                .iter()
                .map(|h| json!({ "bone": h.bone_name, "reason": h.reason, "limit_deg": round(h.limit_deg), "attempted_deg": round(h.attempted_deg) }))
                .collect();
        }
        Ok(self.note_longer_clip(length, out))
    }

    pub(super) fn cmd_upper_body(&mut self, method: &str, params: &Value) -> Result<Value, String> {
        let skel = &self.model.as_ref().ok_or("로드된 모델이 없습니다.")?.skeleton;
        let weapon = if method == "analyze_upper_body" {
            pick_weapon(skel, self.props.iter().map(|p| (p.socket_bone, p.visible)))
                .filter(|&i| self.props[i].visible)
                .map(|i| saved_prop_weapon(&self.props[i], Some(skel))).transpose()?
                .or_else(|| {
                    if params["two_handed"] == true || params.get("grip_window").is_some() {
                        motion_samples::embedded_grip(self.model.as_ref()?)
                    } else { None }
                })
        } else {
            self.weapon()?
        };
        let st = self.current_stack().ok_or("활성 클립이 없습니다.")?;
        let limits = params["apply_limits"].as_bool().unwrap_or(self.ik_limits);
        if method == "analyze_upper_body" {
            return crate::upper_body::analyze_with_skin(skel, st, weapon, params, self.model.as_ref());
        }
        if method == "polish_upper_body" {
            let mut next = st.clone();
            let report = crate::upper_body::polish_with_skin(skel, &mut next, weapon, params, limits, self.model.as_ref())?;
            self.record_history("MCP Polish Upper Body");
            *self.current_stack_mut().unwrap() = next;
            self.sync_working_pose();
            return Ok(report);
        }
        let time = params["time"].as_f64().unwrap_or(self.play_time).max(0.0);
        let current = if params["time"].is_number() { st.evaluate(skel, time) } else { self.working_pose.clone() };
        let source = match params["from"].as_str().unwrap_or("current") {
            "rest" => skel.rest_pose(),
            "start" => st.evaluate(skel, 0.0),
            "current" => current.clone(),
            _ => return Err("from은 current, start, rest 중 하나입니다.".into()),
        };
        let (next, report) = crate::upper_body::pose_upper_body(skel, &current, &source, weapon, params, limits)?;
        self.record_history("MCP Pose Upper Body");
        self.play_time = time;
        self.working_pose = current;
        self.apply_pose_diff_and_key(&next, true);
        Ok(report)
    }

    pub(super) fn cmd_solve_ik(&mut self, params: &Value) -> Result<Value, String> {
        crate::upper_body::validate(params)?;
        let bi = self.resolve_bone(&params["end_bone"])?;
        let length = self.current_stack().map(|s| s.duration());
        if let Some(t) = params["time"].as_f64() {
            self.play_time = t.max(0.0);
            self.sync_working_pose();
        }
        let arr = params["target_world"]
            .as_array()
            .filter(|a| a.len() == 3)
            .ok_or_else(|| "target_world [x, y, z]가 필요합니다.".to_string())?;
        let target = Vec3::new(
            arr[0].as_f64().unwrap_or(0.0) as f32,
            arr[1].as_f64().unwrap_or(0.0) as f32,
            arr[2].as_f64().unwrap_or(0.0) as f32,
        );
        let pole = params["pole_world"].as_array().and_then(|a| {
            (a.len() == 3).then(|| {
                Vec3::new(
                    a[0].as_f64().unwrap_or(0.0) as f32,
                    a[1].as_f64().unwrap_or(0.0) as f32,
                    a[2].as_f64().unwrap_or(0.0) as f32,
                )
            })
        });
        let limits = params["apply_limits"].as_bool().unwrap_or(self.ik_limits);
        let full_body_pull = params["full_body_pull"].as_bool().unwrap_or(false);
        let body_pull_strength = params["body_pull_strength"]
            .as_f64()
            .map(|v| (v as f32).clamp(0.0, 1.0))
            .unwrap_or(1.0);
        let aim_dir = match params["aim_prop_dir"].as_array() {
            Some(a) if a.len() == 3 => {
                let d = |i: usize| a[i].as_f64().unwrap_or(0.0) as f32;
                let dir = Vec3::new(d(0), d(1), d(2))
                    .try_normalize()
                    .ok_or_else(|| "aim_prop_dir의 길이가 0입니다.".to_string())?;
                let held = self
                    .props
                    .iter()
                    .filter(|p| p.socket_bone == bi)
                    .min_by_key(|p| !p.visible)
                    .ok_or_else(|| "aim_prop_dir에는 end_bone에 붙은 소품이 필요합니다. attach_prop을 먼저 쓰세요.".to_string())?;
                let Weapon { tip, butt, .. } = saved_prop_weapon(held, None)?;
                Some((dir, (tip - butt).normalize_or(Vec3::Y)))
            }
            _ => None,
        };
        let skel = self
            .model
            .as_ref()
            .ok_or_else(|| "로드된 모델이 없습니다.".to_string())?
            .skeleton
            .clone();
        let joints = ik_joints(&skel, bi).unwrap_or_default();
        let part = classify_bone_part(&skel, bi);
        if joints.is_empty() && part != BodyPartGroup::Torso {
            return Err("이 뼈는 몸통에 바로 붙어 있어 IK로 옮길 수 없습니다. set_bone_pose로 돌리거나 더 끝쪽 뼈를 고르세요.".to_string());
        }
        let keep_rotation = params["keep_rotation"].as_bool().unwrap_or(false);
        let world_rot = params["world_rotation_quat"]
            .as_array()
            .filter(|a| a.len() == 4)
            .map(|a| unit_quat(a, "world_rotation_quat"))
            .transpose()?;
        self.ensure_active_stack();

        let mut cfg = PartKinematicConfig::default();
        cfg.set_all(KinematicMode::Ik);
        cfg.apply_limits = limits;
        cfg.grip_bone = self.grip_bone();
        cfg.full_body_pull = full_body_pull;
        cfg.body_pull_strength = body_pull_strength;
        let rot_before = skel.compute_world_matrices(&self.working_pose)[bi]
            .to_scale_rotation_translation()
            .1;
        let mut solved = if part == BodyPartGroup::Torso {
            let base_world = skel.compute_world_matrices(&self.working_pose);
            let cur_pos = base_world
                .get(bi)
                .map(|m| m.transform_point3(Vec3::ZERO))
                .unwrap_or(Vec3::ZERO);
            let delta_world = target - cur_pos;
            solve_viewport_translate_drag(
                &skel,
                &self.working_pose,
                &base_world,
                &[bi],
                bi,
                delta_world,
                &cfg,
                None,
            )
        } else if full_body_pull {
            solve_full_body_limb_pull(&skel, &self.working_pose, bi, target, pole, &cfg)
        } else {
            solve_limb_ik(&skel, &self.working_pose, &joints, target, pole, None, limits)
        };
        let rig = crate::upper_body::Rig::new(&skel).ok();
        let upper = rig.as_ref().and_then(|r| r.side(bi).map(|k| (r,k)));
        let enhanced = params["auto_clavicle"] == true || params["elbow_flare"].is_number() || params["wrist_relief"] == true;
        let mut clamped = Vec::new();
        if let Some((r,k)) = upper.filter(|_| enhanced) {
            let mut opt = params.clone();
            opt["auto_clavicle"] = json!(params["auto_clavicle"] == true);
            opt["wrist_relief"] = json!(params["wrist_relief"] == true);
            if !full_body_pull { solved.clone_from(&self.working_pose); }
            r.solve_arm_pose_with_wrist_relief(&mut solved, k, &opt, target, aim_dir,
                world_rot.or(keep_rotation.then_some(rot_before)), 6.0)?;
        } else if let Some((dir, local_axis)) = aim_dir {
            // The smallest turn that points the prop the right way keeps the grip's roll.
            let now = skel.compute_world_matrices(&solved)[bi].to_scale_rotation_translation().1;
            let swing = Quat::from_rotation_arc(now * local_axis, dir);
            set_world_rotation(&skel, &mut solved, bi, swing * now);
        } else if let Some(rot) = world_rot.or(keep_rotation.then_some(rot_before)) {
            set_world_rotation(&skel, &mut solved, bi, rot);
        }
        if limits && !(enhanced && upper.is_some()) {
            // Legacy solvers apply limits internally. Compare with
            // the identical request without limits for diagnostics.
            let mut free_cfg = cfg.clone();
            free_cfg.apply_limits = false;
            let free = if part == BodyPartGroup::Torso {
                let w = skel.compute_world_matrices(&self.working_pose);
                solve_viewport_translate_drag(&skel, &self.working_pose, &w, &[bi], bi,
                    target - w[bi].w_axis.truncate(), &free_cfg, None)
            } else if full_body_pull {
                solve_full_body_limb_pull(&skel, &self.working_pose, bi, target, pole, &free_cfg)
            } else {
                solve_limb_ik(&skel, &self.working_pose, &joints, target, pole, None, false)
            };
            for (i,(before,after)) in free.iter().zip(&solved).enumerate() {
                if i != bi && before.rotation.angle_between(after.rotation) > 0.001 {
                    clamped.push(skel.bones[i].name.clone());
                }
            }
        }
        if limits {
            // The shaft specifies a direction, not the roll around that direction.
            // Keep the nearest feasible roll when the initial wrist would be clipped.
            let proposed = solved[bi].rotation;
            clamped.extend(
                crate::anatomy::clamp_edit(&skel, &self.working_pose, &mut solved, self.grip_bone())
                    .into_iter()
                    .map(|h| h.bone_name),
            );
            if let Some((dir, local_axis)) = aim_dir.filter(|_| clamped.contains(&skel.bones[bi].name)) {
                let world = skel.compute_world_matrices(&solved);
                let end = world[bi].to_scale_rotation_translation().1;
                let parent = end * solved[bi].rotation.inverse();
                let aimed = parent * proposed;
                let aimed = Quat::from_rotation_arc(aimed * local_axis, dir) * aimed;
                let limiter = crate::anatomy::Limiter::with_weapon(&skel, self.weapon()?);
                let mut trial = solved.clone();
                for i in 1..=90 {
                    let step = (i + 1) / 2 * if i % 2 == 0 { -4 } else { 4 };
                    trial[bi].rotation = (parent.inverse() * Quat::from_axis_angle(dir, (step as f32).to_radians()) * aimed).normalize();
                    if limiter.clamp(&skel, &self.working_pose, &mut trial, &[bi]).is_empty() {
                        solved[bi] = trial[bi];
                        break;
                    }
                }
            }
            clamped.sort();
            clamped.dedup();
        }
        let metrics = upper.map_or(Value::Null, |(r,k)| r.metrics(&solved,k));
        self.record_history("MCP Solve IK");
        self.apply_pose_diff_and_key(&solved, true);
        let world = skel.compute_world_matrices(&self.working_pose);
        let end_pos = world[bi].transform_point3(Vec3::ZERO);
        let bend = skel.bones[bi]
            .rest_local
            .rotation
            .angle_between(self.working_pose[bi].rotation)
            .to_degrees();
        let out = json!({
            "end_bone": bi,
            "end_world": end_pos.to_array(),
            "miss_distance": (end_pos - target).length(),
            // How far the wrist/ankle is turned from its rest pose: large values look broken.
            "end_bend_deg": bend,
            "clamped": clamped,
            "elbow_bend_deg": metrics["elbow_bend_deg"],
            "wrist_roll_deg": metrics["wrist_roll_deg"],
            "clavicle_applied_deg": if params["auto_clavicle"] == true { metrics["clavicle_deg"].clone() } else { json!(0) },
        });
        Ok(self.note_longer_clip(length, out))
    }

    pub(super) fn cmd_pin_bone_range(&mut self, params: &Value) -> Result<Value, String> {
        let bi = self.resolve_bone(&params["bone"])?;
        let s = params["start_time"].as_f64().unwrap_or(0.0);
        let e = params["end_time"].as_f64().unwrap_or(0.5);
        let b = params["blend_time"].as_f64().unwrap_or(0.05);
        let lock_rotation = params["lock_rotation"].as_bool().unwrap_or(false);
        self.ensure_active_stack();
        self.record_history("MCP Pin Range");
        let skel = self.model.as_ref().unwrap().skeleton.clone();
        let lim = self.ik_limits;
        let grip = self.grip_bone();
        let st = self.current_stack_mut().unwrap();
        let pin = apply_world_pin_with_grip(&skel, st, bi, s, e, b, lim, lock_rotation, grip)?;
        self.sync_working_pose();
        Ok(json!({ "keyed_frames": pin.frames, "max_miss_m": pin.miss, "warning": pin.warning() }))
    }

    pub(super) fn cmd_snap_to_floor(&mut self, params: &Value) -> Result<Value, String> {
        let bi = self.resolve_bone(&params["bone"])?;
        let floor_y = params["floor_y"].as_f64().unwrap_or(0.0) as f32;
        self.ensure_active_stack();
        self.record_history("MCP Snap Floor");
        let model = self
            .model
            .as_ref()
            .ok_or_else(|| "로드된 모델이 없습니다.".to_string())?;
        let skel = model.skeleton.clone();
        let hulls = model.compute_bone_local_hulls();
        let next = plant_feet_to_floor(
            &skel,
            &self.working_pose,
            Some(&hulls),
            &[bi],
            floor_y,
            self.ik_limits,
            true,
        );
        let feet: Vec<Value> = sole_heights(&skel, &next, Some(&hulls), &[bi])
            .into_iter()
            .map(|(foot, y)| json!({ "bone": skel.bones[foot].name, "sole_above_floor_m": y - floor_y }))
            .collect();
        self.apply_pose_diff_and_key(&next, true);
        Ok(json!({ "snapped_bone": bi, "feet": feet }))
    }

    pub(super) fn cmd_align_bone(&mut self, params: &Value) -> Result<Value, String> {
        let bi = self.resolve_bone(&params["bone"])?;
        self.ensure_active_stack();
        self.record_history("MCP Align Bone");
        let skel = self.model.as_ref().unwrap().skeleton.clone();
        let mut next = align_bone_with_parent(&skel, &self.working_pose, bi);
        if params["apply_limits"].as_bool().unwrap_or(self.ik_limits) {
            crate::anatomy::clamp_edit(&skel, &self.working_pose, &mut next, self.grip_bone());
        }
        self.apply_pose_diff_and_key(&next, true);
        Ok(json!({ "aligned_bone": bi }))
    }

    pub(super) fn cmd_mirror_pose(&mut self, params: &Value) -> Result<Value, String> {
        let skel = self
            .model
            .as_ref()
            .ok_or_else(|| "로드된 모델이 없습니다.".to_string())?
            .skeleton
            .clone();
        self.ensure_active_stack();
        self.record_history("MCP Mirror Pose");
        let mut next = mirror_pose(&skel, &self.working_pose);
        if params["apply_limits"].as_bool().unwrap_or(self.ik_limits) {
            crate::anatomy::clamp_edit(&skel, &self.working_pose, &mut next, self.grip_bone());
        }
        self.apply_pose_diff_and_key(&next, true);
        let pairs = read_body(&skel).mirror.iter().flatten().count() / 2;
        let mut out = json!({ "mirrored": true, "bone_pairs": pairs });
        if pairs == 0 {
            out["warning"] = json!("좌우 짝이 되는 본을 찾지 못해 본마다 제자리에서 뒤집었습니다. 왼쪽 자세가 오른쪽으로 넘어가지 않습니다.");
        }
        Ok(out)
    }

    pub(super) fn cmd_hold_with_both_hands(&mut self, params: &Value) -> Result<Value, String> {
        let (bone, tip, butt) = self.weapon_ends()?.ok_or_else(|| "손에 붙은 무기가 없습니다. attach_prop으로 먼저 붙이세요.".to_string())?;
        let skel = self.model.as_ref().ok_or_else(|| "로드된 모델이 없습니다.".to_string())?.skeleton.clone();
        let other = if params["hand"].is_null() {
            let (r, l) = crate::motion_ops::find_hand_pair(&skel).ok_or_else(|| "두 손 본을 찾지 못했습니다. hand에 본 이름을 주세요.".to_string())?;
            if r == bone {
                l
            } else {
                r
            }
        } else {
            self.resolve_bone(&params["hand"])?
        };
        let limits = params["apply_limits"].as_bool().unwrap_or(self.ik_limits);
        let mut stack = self.current_stack().ok_or("활성 클립이 없습니다.")?.clone();
        let weapon = Weapon { bone, tip, butt, edge: None, double_edged: false };
        let report = crate::motion_ops::bake_aligned_grip(&skel, &mut stack, weapon, other, params, limits)?;
        self.record_history("MCP Hold With Both Hands");
        *self.current_stack_mut().unwrap() = stack;
        self.sync_working_pose();
        Ok(report)
    }

    pub(super) fn cmd_apply_body_limits(&mut self, params: &Value) -> Result<Value, String> {
        let (lim, weapon, range) = self.body_limit_params(params)?;
        let skel = self
            .model
            .as_ref()
            .ok_or_else(|| "로드된 모델이 없습니다.".to_string())?
            .skeleton
            .clone();
        self.record_history("MCP Body Limits");
        let st = self
            .current_stack_mut()
            .ok_or_else(|| "활성 클립이 없습니다.".to_string())?;
        let baked = bake_body_limits_to_layer(&skel, st, &lim, weapon, range)?;
        self.sync_working_pose();
        Ok(json!({ "baked": baked, "report": self.check_body_active(params)? }))
    }

    pub(super) fn cmd_curl_fingers(&mut self, params: &Value) -> Result<Value, String> {
        let skel = &self.model.as_ref().ok_or_else(|| "로드된 모델이 없습니다.".to_string())?.skeleton;
        let sides: &[&str] = match params["hand"].as_str().unwrap_or("right") {
            "left" => &["Hand_L"],
            "both" => &["Hand_L", "Hand_R"],
            _ => &["Hand_R"],
        };
        let amount = params["amount"].as_f64().unwrap_or(1.0).clamp(0.0, 1.2) as f32;
        let mut curl: Vec<(usize, glam::Quat)> = sides
            .iter()
            .filter_map(|s| crate::motion_ops::bone_for_role(skel, s))
            .flat_map(|hand| crate::motion_ops::finger_curl(skel, hand, amount))
            .collect();
        if curl.is_empty() {
            return Err("손가락 본을 찾지 못했습니다.".to_string());
        }
        if params["apply_limits"].as_bool().unwrap_or(self.ik_limits) {
            let old = self.current_stack().ok_or("활성 클립이 없습니다.")?.evaluate(skel, 0.);
            let mut next = old.clone();
            for &(b, q) in &curl {
                next[b].rotation = q;
            }
            crate::anatomy::clamp_edit(skel, &old, &mut next, self.grip_bone());
            for (b, q) in &mut curl {
                *q = next[*b].rotation;
            }
        }
        self.record_history("MCP Curl Fingers");
        // On the base clip, so that it holds for the whole clip and for what is composed from it.
        let clip = &mut self.current_stack_mut().ok_or_else(|| "활성 클립이 없습니다.".to_string())?.base;
        for &(bone, rotation) in &curl {
            match clip.tracks.iter_mut().find(|t| t.bone_index == bone) {
                Some(tr) => tr.rotations = vec![(0.0, rotation)],
                None => clip.set_bone_key_channels(bone, 0.0, None, Some(rotation), None, 1e-6),
            }
        }
        self.sync_working_pose();
        Ok(json!({ "bones": curl.len(), "amount": amount }))
    }

    pub(super) fn cmd_push_pull_pose(&mut self, params: &Value) -> Result<Value, String> {
        let skel = self.model.as_ref().ok_or("로드된 모델이 없습니다.")?.skeleton.clone();
        let factor = params["factor"].as_f64().ok_or("factor(예: 1.25 과장, 0.7 완화)가 필요합니다.")? as f32;
        let t = params["time"].as_f64().unwrap_or(self.play_time);
        let bones = self.resolve_bone_filter(params)?;
        let st_ro = self.current_stack().ok_or("활성 클립이 없습니다.")?;
        let cur = st_ro.evaluate(&skel, t);
        let reference = match params["reference_time"].as_f64() {
            Some(rt) => st_ro.evaluate(&skel, rt),
            None => skel.rest_pose(),
        };
        let mut pushed = push_pull_pose(&cur, &reference, factor, bones.as_deref());
        if params["apply_limits"].as_bool().unwrap_or(self.ik_limits) {
            crate::anatomy::clamp_edit(&skel, &cur, &mut pushed, self.grip_bone());
        }
        self.record_history("MCP Push/Pull Pose");
        let st = self.current_stack_mut().ok_or("활성 클립이 없습니다.")?;
        let mut written = 0usize;
        for (bi, (&old_tf, &new_tf)) in cur.iter().zip(&pushed).enumerate() {
            if old_tf.translation.distance(new_tf.translation) > 1e-5
                || old_tf.rotation.angle_between(new_tf.rotation) > 1e-5
                || old_tf.scale.distance(new_tf.scale) > 1e-5
            {
                st.set_bone_pose_at(&skel, t, bi, new_tf, KEY_EPS);
                written += 1;
            }
        }
        self.play_time = t;
        self.sync_working_pose();
        Ok(json!({ "time": t, "factor": factor, "keyed_bones": written }))
    }

    pub(super) fn cmd_set_main_joint(&mut self, params: &Value) -> Result<Value, String> {
        let skel = &self.model.as_ref().ok_or("로드된 모델이 없습니다.")?.skeleton;
        let mode = params["mode"].as_str().ok_or("mode는 main, aux, auto 중 하나입니다.")?;
        let value = match mode {
            "main" => Some(true),
            "aux" => Some(false),
            "auto" => None,
            other => return Err(format!("mode는 main, aux, auto 중 하나입니다: {other}")),
        };
        let mut bones = match self.resolve_bone_filter(params)? {
            Some(b) => b,
            None => vec![self.resolve_bone(&params["bone"])?],
        };
        if params["mirror"].as_bool().unwrap_or(false) {
            let body = read_body(skel);
            let twins: Vec<usize> = bones.iter().filter_map(|&b| body.mirror.get(b).copied().flatten()).collect();
            bones.extend(twins);
        }
        bones.sort_unstable();
        bones.dedup();
        let names: Vec<String> = bones.iter().map(|&b| skel.bones[b].name.clone()).collect();
        // execute_rpc drops this step again when nothing changed.
        self.record_history("MCP Set Main Joint");
        for name in &names {
            match value {
                Some(v) => self.main_joint_overrides.insert(name.clone(), v),
                None => self.main_joint_overrides.remove(name),
            };
        }
        Ok(json!({ "changed": names, "mode": mode, "overrides": self.main_joint_overrides }))
    }

    pub(super) fn cmd_get_main_joints(&mut self, params: &Value) -> Result<Value, String> {
        let skel = &self.model.as_ref().ok_or("로드된 모델이 없습니다.")?.skeleton;
        let body = read_body(skel);
        let bones: Vec<Value> = (0..skel.bones.len())
            .map(|bi| {
                let name = &skel.bones[bi].name;
                json!({
                    "bone": name,
                    "effective_main": crate::limbs::is_main_joint_effective(skel, &body, bi, &self.main_joint_overrides),
                    "auto_main": body.is_main_joint(skel, bi),
                    "override": self.main_joint_overrides.get(name),
                })
            })
            .collect();
        let main_bones: Vec<&Value> = bones.iter().filter(|b| b["effective_main"] == true).map(|b| &b["bone"]).collect();
        let mut out = json!({ "main_bones": main_bones, "overrides": self.main_joint_overrides, "all_shown_without_limbs": body.limbs.is_empty() });
        if params["all"].as_bool().unwrap_or(false) {
            out["bones"] = json!(bones);
        }
        Ok(out)
    }

    pub(super) fn cmd_apply_finger_grip(&mut self, params: &Value) -> Result<Value, String> {
        let skel = self.model.as_ref().ok_or("로드된 모델이 없습니다.")?.skeleton.clone();
        let t = params["time"].as_f64().unwrap_or(self.play_time);
        let side = match params["hand"].as_str().unwrap_or("right").to_ascii_lowercase().as_str() {
            "left" => HandSide::Left,
            "both" => HandSide::Both,
            _ => HandSide::Right,
        };
        let mut grip = match params["preset"].as_str().unwrap_or("relaxed").to_ascii_lowercase().as_str() {
            "open" => FingerGripParams::open(),
            "relaxed" => FingerGripParams::relaxed(),
            "fist" => FingerGripParams::fist(),
            "sword" | "sword_grip" => FingerGripParams::sword_grip(),
            "trigger" | "trigger_grip" => FingerGripParams::trigger_grip(),
            "point" => FingerGripParams::point(),
            "peace" => FingerGripParams::peace(),
            other => return Err(format!("알 수 없는 손가락 그립 프리셋입니다: {other}")),
        };
        if let Some(v) = params["thumb"].as_f64() { grip.thumb_curl = v as f32; }
        if let Some(v) = params["index"].as_f64() { grip.index_curl = v as f32; }
        if let Some(v) = params["middle"].as_f64() { grip.middle_curl = v as f32; }
        if let Some(v) = params["ring"].as_f64() { grip.ring_curl = v as f32; }
        if let Some(v) = params["pinky"].as_f64() { grip.pinky_curl = v as f32; }
        if let Some(v) = params["spread"].as_f64() { grip.spread = v as f32; }
        let mut pose = self.current_stack().ok_or("활성 클립이 없습니다.")?.evaluate(&skel, t);
        let before = pose.clone();
        let changed = apply_finger_grip(&skel, &mut pose, side, &grip);
        if params["apply_limits"].as_bool().unwrap_or(self.ik_limits) {
            crate::anatomy::clamp_edit(&skel, &before, &mut pose, self.grip_bone());
        }
        self.record_history("MCP Finger Grip");
        let st = self.current_stack_mut().ok_or("활성 클립이 없습니다.")?;
        for &bi in &changed {
            st.set_bone_pose_at(&skel, t, bi, pose[bi], KEY_EPS);
        }
        self.play_time = t;
        self.sync_working_pose();
        Ok(json!({ "time": t, "keyed_bones": changed.len() }))
    }

    pub(super) fn cmd_apply_chain_curve(&mut self, params: &Value) -> Result<Value, String> {
        let skel = self.model.as_ref().ok_or("로드된 모델이 없습니다.")?.skeleton.clone();
        let t = params["time"].as_f64().unwrap_or(self.play_time);
        let chain = self
            .resolve_bone_filter(params)?
            .ok_or("bones 배열이 필요합니다.")?;
        let pitch = params["pitch_deg"].as_f64().unwrap_or(0.0) as f32;
        let yaw = params["yaw_deg"].as_f64().unwrap_or(0.0) as f32;
        let s_curve = params["s_curve_deg"].as_f64().unwrap_or(0.0) as f32;
        let phase = params["wave_phase"].as_f64().unwrap_or(0.0) as f32;
        let mut pose = self.current_stack().ok_or("활성 클립이 없습니다.")?.evaluate(&skel, t);
        let before = pose.clone();
        let changed = apply_chain_curve(&skel, &mut pose, &chain, pitch, yaw, s_curve, phase);
        if params["apply_limits"].as_bool().unwrap_or(self.ik_limits) {
            crate::anatomy::clamp_edit(&skel, &before, &mut pose, self.grip_bone());
        }
        self.record_history("MCP Chain Curve");
        let st = self.current_stack_mut().ok_or("활성 클립이 없습니다.")?;
        for &bi in &changed {
            st.set_bone_pose_at(&skel, t, bi, pose[bi], KEY_EPS);
        }
        self.play_time = t;
        self.sync_working_pose();
        Ok(json!({ "time": t, "keyed_bones": changed.len() }))
    }
}
