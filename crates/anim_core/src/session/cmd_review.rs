use super::*;

impl AnimSession {
    pub(super) fn cmd_preview_attack(&mut self, params: &Value) -> Result<Value, String> {
        let weapon = self.weapon()?;
        let solids = self.read_solids(params)?;
        crate::attack::preview(self, params, weapon, &solids)
    }

    pub(super) fn cmd_validate_motion(&mut self, params: &Value) -> Result<Value, String> {
        let mut verdict = self.motion_verdict(false, params)?;
        if let Some(summary) = self.manifold_summary() {
            verdict["manifold"] = summary;
        }
        Ok(verdict)
    }

    pub(super) fn cmd_validate_slash(&mut self, method: &str, params: &Value) -> Result<Value, String> {
        let result = self.validate_slash(method, params)?;
        Ok(self.current_stack().unwrap().report_locks(result))
    }

    pub(super) fn cmd_review_intent(&mut self, params: &Value) -> Result<Value, String> {
        let (model, st) = (self.model.as_ref().ok_or("로드된 모델이 없습니다.")?, self.current_stack().ok_or("활성 클립이 없습니다.")?);
        let weapon = self.weapon()?;
        let (times, poses) = sample_stack(&model.skeleton, st, None);
        let target = crate::overlay::Target::read(&params["target"])?;
        crate::intent::review_with_edge(&model.skeleton, &times, &poses, weapon, params["weapon_end"] == "butt", target,
            crate::compose::cut_edge_mode(&params["cut_edge"])?)
    }

    pub(super) fn cmd_read_pose_as_plan(&mut self, params: &Value) -> Result<Value, String> {
        let (model, st) = (self.model.as_ref().ok_or("로드된 모델이 없습니다.")?, self.current_stack().ok_or("활성 클립이 없습니다.")?);
        let skel = &model.skeleton;
        let weapon = self.weapon()?;
        let at = params["time"].as_f64().unwrap_or(self.play_time).clamp(0.0, st.duration());
        // Turns are counted on from the start of the clip, frame by frame, so 190 stays 190.
        let read = |st: &LayerStack, last: Option<&[Transform]>| -> Result<crate::intent::Reading, String> {
            let reader = crate::intent::PoseReader::bind(skel, &st.evaluate(skel, 0.0), weapon, params["weapon_end"] == "butt")?;
            let fps = f64::from(st.fps().max(1.0));
            let mut r = reader.read(&st.evaluate(skel, 0.0));
            for f in 1..=(at * fps).floor() as usize {
                let mut next = reader.read(&st.evaluate(skel, f as f64 / fps));
                next.follow(&r);
                r = next;
            }
            let mut end = reader.read(last.unwrap_or(&st.evaluate(skel, at)));
            end.follow(&r);
            Ok(end)
        };
        // Without a time it is the pose on screen, keyed or not.
        let on_screen = params["time"].is_null() && self.working_pose.len() == skel.bones.len();
        let pose = read(st, on_screen.then_some(&self.working_pose[..]))?;
        let mut out = json!({
            "clip": st.base.name, "time": at, "pose": pose.to_json(),
            "how": "시작 자세(이 클립의 0초) 기준 값이며 plan의 키와 같은 단위입니다. pelvis [오른쪽, 위, 앞] m, hips·chest [회전, 숙임, 옆기울임] 도, look [회전, 올려봄] 도, hand·offhand 어깨에서 [오른쪽, 위, 앞] m(가슴 기준), weapon [방위, 올림] 도(가슴 기준). aim이 front인 계획은 hand_from_front·weapon_from_front를 쓰세요. 엔진이 관성과 지연을 더하므로 키에 그대로 넣지 말고, compare_clip을 주어 나온 delta를 그 시각의 키에 더하세요.",
        });
        if let Some(i) = params["compare_clip"].as_u64() {
            let other = self.stacks.get(i as usize).ok_or_else(|| format!("클립 인덱스 범위 초과: {i}"))?;
            out["compared_with"] = json!(other.base.name);
            out["delta"] = pose.less(&read(other, None)?);
        }
        Ok(out)
    }

    pub(super) fn cmd_analyze_dynamics(&mut self, params: &Value) -> Result<Value, String> {
        let skel = &self.model.as_ref().ok_or("로드된 모델이 없습니다.")?.skeleton;
        let st = self.current_stack().ok_or("활성 클립이 없습니다.")?;
        let strike = match &params["strike_bone"] {
            Value::Null => None,
            b => Some(self.resolve_moving_point(b)?),
        };
        let standing = match params["reference_clip"].as_str() {
            Some(name) => self
                .stacks
                .iter()
                .find(|s| s.base.name == name)
                .ok_or_else(|| {
                    let names: Vec<&str> = self.stacks.iter().map(|s| s.base.name.as_str()).collect();
                    format!("기준 클립 '{name}'이 없습니다. 있는 클립: {}", names.join(", "))
                })?
                .evaluate(skel, 0.0),
            None => skel.rest_pose(),
        };
        let body = read_body(skel);
        let main: Vec<usize> = (0..skel.bones.len())
            .filter(|&b| crate::limbs::is_main_joint_effective(skel, &body, b, &self.main_joint_overrides))
            .collect();
        serde_json::to_value(analyze_dynamics(skel, st, strike, &standing, &main)).map_err(|e| e.to_string())
    }

    pub(super) fn cmd_score_genre(&mut self, params: &Value) -> Result<Value, String> {
        let skel = &self.model.as_ref().ok_or("로드된 모델이 없습니다.")?.skeleton;
        let st = self.current_stack().ok_or("활성 클립이 없습니다.")?;
        let genre = match params["genre"].as_str().unwrap_or("locomotion").to_ascii_lowercase().as_str() {
            "locomotion" => MotionGenre::Locomotion,
            "idle_acting" | "idle" => MotionGenre::IdleActing,
            "hit_reaction" | "hit" => MotionGenre::HitReaction,
            "quadruped" => MotionGenre::Quadruped,
            other => return Err(format!("genre는 locomotion, idle_acting, hit_reaction, quadruped 중 하나입니다: {other}")),
        };
        // For a locked gait without a distance target, the footfall
        // samples distinguish intentional travel from a drifting loop.
        let inferred = st.motion_style.as_ref()
            .filter(|_| matches!(genre, MotionGenre::Locomotion | MotionGenre::Quadruped))
            .and_then(|v| serde_json::from_value::<crate::motion_style::Request>(v["request"].clone()).ok())
            .filter(|q| q.gait() && q.travel_m.is_none() && q.ground_speed_mps.unwrap_or_default() == 0.)
            .and_then(|q| self.motion_samples(&q, None, false).ok().map(|m| motion_gate::carries_travel(&q, &m)));
        let report = match inferred {
            Some(moving) => crate::style_ai::score_motion_genre_with_travel(skel, st, genre, moving),
            None => score_motion_genre(skel, st, genre),
        };
        Ok(serde_json::to_value(report).map_err(|e| e.to_string())?)
    }
}
