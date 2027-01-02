//! A slash verdict is never cached or trusted from a project or a caller.
use super::*;

pub(super) fn brief(p: &Value) -> Result<Value, String> {
    if !p.is_object()
        || p.as_object().unwrap().keys().any(|k| {
            !matches!(
                k.as_str(),
                "target" | "min_speed_mps" | "cut_edge" | "direction" | "weapon" | "hit_window" | "grip_window"
            )
        })
    {
        return Err("검격 조건의 항목을 확인하세요.".into());
    }
    let t = crate::overlay::Target::read(&p["target"])?.ok_or("검격 목표가 필요합니다.")?;
    if t.distance <= t.radius || t.radius <= 0. {
        return Err("목표 거리와 반경은 양수이고 거리가 반경보다 커야 합니다.".into());
    }
    let speed = p
        .get("min_speed_mps")
        .map_or(Some(10.), Value::as_f64)
        .filter(|x| (0.1..=100.).contains(x))
        .ok_or("최소 속도는 0.1~100 m/s입니다.")?;
    let edge = p
        .get("cut_edge")
        .map_or(Some("outer"), Value::as_str)
        .filter(|e| matches!(*e, "outer" | "inner"))
        .ok_or("사용할 날을 확인하세요.")?;
    let direction = p
        .get("direction")
        .map_or(Some("any"), Value::as_str)
        .filter(|d| matches!(*d, "any" | "left" | "right" | "up" | "down"))
        .ok_or("베는 방향을 확인하세요.")?;
    let mut intent = json!({"target":{"distance":t.distance,"height":t.height,"radius":t.radius,"angle":t.angle},"min_speed_mps":speed,"cut_edge":edge,"direction":direction});
    if p.get("weapon").is_some_and(|v| v != "two_hand") {
        return Err("검격 양손 조건에는 weapon: two_hand를 사용하세요.".into());
    }
    if p.get("weapon").is_some() || p.get("grip_window").is_some() {
        intent["weapon"] = json!("two_hand");
    }
    for key in ["hit_window", "grip_window"] {
        if let Some(value) = p.get(key) {
            let [lo, hi] = serde_json::from_value::<[f32; 2]>(value.clone())
                .map_err(|_| format!("{key} 구간을 확인하세요."))?;
            if !(0.0..=7200.).contains(&hi) || !(0.0..=hi).contains(&lo) {
                return Err(format!("{key} 구간을 확인하세요."));
            }
            intent[key] = json!([lo, hi]);
        }
    }
    Ok(intent)
}

#[derive(Default)]
struct Gate {
    issues: Vec<Value>,
    missing: bool,
    dynamics: Value,
}
impl Gate {
    fn add(&mut self, code: &str, level: &str, message: &str, data: &Value) {
        self.missing |= level == "UNVERIFIED";
        self.issues.push(json!({"code":code,"severity":level,"blocking":matches!(level,"P0"|"P1"|"UNVERIFIED"),"message":message,"data":data}));
    }
    fn measure(&mut self, c: &Value, key: &str, name: &str, limit: f64, min: bool) {
        let Some(x) = c[key].as_f64() else {
            self.add(
                key,
                "UNVERIFIED",
                &format!("{name}을 확인할 수 없습니다."),
                &Value::Null,
            );
            return;
        };
        if if min { x < limit } else { x > limit } {
            let how = if min { "이상" } else { "이하" };
            self.add(
                key,
                "P1",
                &format!("{name} {x:.3} · 기준 {limit:.3} {how}"),
                &json!({"value":x,"limit":limit,"minimum":min}),
            );
        }
    }
    fn contact(&mut self, c: &Value, p: &Value) {
        match c["any"].as_bool() {
            None => {
                self.add(
                    "surface",
                    "UNVERIFIED",
                    "무기 표면을 측정할 수 없습니다. 고정된 검과 목표를 확인하세요.",
                    c,
                );
                return;
            }
            Some(false) => {
                self.add(
                    "miss",
                    "P0",
                    "검이 목표에 닿지 않았습니다.",
                    &c["min_gap_m"],
                );
                return;
            }
            _ => {}
        }
        if c["touching_at_start"] != false {
            self.add(
                "start_overlap",
                "P0",
                "시작할 때 이미 검이 목표에 닿아 있습니다.",
                c,
            );
            return;
        }
        if c["first_side"] != p["cut_edge"] {
            self.add(
                "cut_edge",
                if c["first_side"].is_null() {
                    "UNVERIFIED"
                } else {
                    "P1"
                },
                "지정한 날이 먼저 닿지 않았습니다. 검의 방향과 파지를 확인하세요.",
                &c["first_side"],
            );
        } else {
            self.measure(c, "edge_error_deg", "날 방향 오차(°)", 15., false);
        }
        let speed = p["min_speed_mps"].as_f64().unwrap();
        self.measure(
            c,
            "position_along_shaft",
            "검 전체 길이 중 접촉 위치 비율",
            0.35,
            true,
        );
        self.measure(c, "first_speed_m_s", "첫 접촉 속도(m/s)", speed, true);
        self.measure(
            c,
            "closing_speed_m_s",
            "목표로 접근하는 속도(m/s)",
            0.01,
            true,
        );
        self.measure(
            c,
            "sustained_m_s",
            "접촉 전후 최저 진행 속도(m/s)",
            speed * 0.5,
            true,
        );
        self.measure(c, "follow_m", "검증된 정지를 뺀 접촉 후 50ms 진행 거리(m)", 0.05, true);
        let (axis, sign) = match p["direction"].as_str() {
            Some("left") => (0, -1.),
            Some("right") => (0, 1.),
            Some("up") => (1, 1.),
            Some("down") => (1, -1.),
            _ => return,
        };
        match c["direction_ruf"][axis].as_f64() {
            Some(v) if v * sign >= 0.5 => (),
            v => self.add(
                "direction",
                if v.is_none() { "UNVERIFIED" } else { "P1" },
                "목표 기준으로 지정한 방향에 충분히 진행하지 않습니다.",
                &c["direction_ruf"],
            ),
        }
    }
    fn finish(mut self, finalize: bool, p: &Value, c: &Value) -> Value {
        self.issues.sort_by_key(|i| i["blocking"] != true);
        let n = self.issues.iter().filter(|i| i["blocking"] == true).count();
        let status = if self.missing {
            "unverified"
        } else if n > 0 {
            "blocked"
        } else if finalize {
            "finalized"
        } else {
            "passed"
        };
        json!({"dynamics":self.dynamics,"status":status,"intent":p,"min_speed_mps":p["min_speed_mps"],"speed_mps":c["first_speed_m_s"],"contact":c,"issues":self.issues,"blocking_count":n})
    }
}

/// The same contact rules for one blow of a combo.
pub(super) fn judge_contact(contact: &Value, brief: &Value) -> Vec<Value> {
    let mut g = Gate::default();
    g.contact(contact, brief);
    g.issues
}

impl AnimSession {
    pub(super) fn lock_slash(&mut self, p: &Value) -> Result<Value, String> {
        if self.model.as_ref().is_some_and(|m| motion_samples::review_rig(&m.skeleton).kind != "human") {
            return Err("검격 조건은 현재 사람형의 손과 무기만 지원합니다. / Slash requires a human rig.".into());
        }
        let intent = brief(p)?;
        let st = self.current_stack().ok_or("활성 클립이 없습니다.")?;
        if st.motion_style.is_some() {
            return Err("잠긴 동작 스타일을 바꿀 수 없습니다. / Style already locked.".into());
        }
        if st.slash_intent.is_some() {
            return Err("이미 잠근 검격 조건입니다.".into());
        }
        self.record_history("MCP lock_slash");
        let st = self.current_stack_mut().unwrap();
        st.slash_intent = Some(intent.clone());
        st.record_lock();
        Ok(st.report_locks(json!({"status":"locked","intent":intent})))
    }

    pub(super) fn validate_slash(&mut self, method: &str, args: &Value) -> Result<Value, String> {
        if !args.as_object().is_some_and(|v| v.is_empty()) {
            return Err("검사 시에는 조건을 바꿀 수 없습니다.".into());
        }
        let mut g = Gate::default();
        let st = self.current_stack().ok_or("활성 클립이 없습니다.")?;
        let p = match st
            .slash_intent
            .as_ref()
            .ok_or_else(|| "검격 조건을 먼저 잠그세요.".to_string())
            .and_then(brief)
        {
            Ok(p) => p,
            Err(e) => {
                g.add("intent", "UNVERIFIED", &e, &Value::Null);
                return Ok(g.finish(false, &Value::Null, &Value::Null));
            }
        };
        let d = st.duration();
        let mut contact = Value::Null;
        if !(1.0..=240.).contains(&st.fps()) || !(4.0..=7200.).contains(&(d * st.fps() as f64)) {
            g.add(
                "clip",
                "UNVERIFIED",
                "검사할 동작은 4~7200프레임, 1~240fps여야 합니다.",
                &Value::Null,
            );
            return Ok(g.finish(false, &p, &contact));
        }
        // The preview picker may fall back to a hidden prop. Completion
        // requires a visible blade attached to a hand or one of its children,
        // or without any prop a blade that is part of the skin of a hand.
        let prop = self.model.as_ref().and_then(|m| {
            let s = &m.skeleton;
            let i = pick_weapon(s, self.props.iter().map(|p| (p.socket_bone, p.visible)))?;
            let prop = &self.props[i];
            let (right, left) = crate::motion_ops::find_hand_pair(s)?;
            (prop.visible
                && [right, left]
                    .iter()
                    .any(|&hand| crate::anatomy::under(s, prop.socket_bone, hand)))
            .then_some(i)
        });
        let held = match self.weapon() {
            Ok(None) => self.skinned_weapon().map(|w| w.0),
            Ok(w) => w.filter(|_| prop.is_some()),
            Err(_) => None,
        };
        match held {
            Some(w) if w.edge.is_some() => {
                let request = json!({"kind":"sweep","hit_time":d/2.,"start_time":0.,"end_time":d,"slash_full_contact":true,"target":p["target"],"cut_edge":p["cut_edge"]});
                match crate::attack::review(self, &request) {
                    Ok(r) => {
                        contact = r["surface_contact"].clone();
                        g.contact(&contact, &p);
                        let unit =
                            crate::anatomy::physical_metres_per_unit(&self.model.as_ref().unwrap().skeleton);
                        let grip = r["grip_translation"].as_f64().map(|x| x * f64::from(unit));
                        g.measure(
                            &json!({"grip_m":grip}),
                            "grip_m",
                            "자루 위치 변화(m)",
                            0.01,
                            false,
                        );
                        // Only clip-wide observations apply here. Marker-relative checks at
                        // the provisional midpoint do not describe the first contact.
                        for f in r["findings"].as_array().into_iter().flatten() {
                            let code = f["code"].as_str().unwrap_or_default();
                            if matches!(
                                code,
                                "rapid_joint_turn"
                                    | "wrist_at_start"
                                    | "wrist_roll"
                                    | "prop_below_floor"
                            ) {
                                g.add(code, "P1", f["suggestion"].as_str().unwrap_or_default(), f);
                            }
                        }
                    }
                    Err(e) => g.add("attack", "UNVERIFIED", &e, &Value::Null),
                }
            }
            _ => g.add(
                "weapon",
                "UNVERIFIED",
                "날 방향이 지정된 검을 손에 붙이고 표시하세요.",
                &Value::Null,
            ),
        }
        self.collect_warnings(&mut g);
        Ok(g.finish(method == "finalize_slash", &p, &contact))
    }

    fn collect_warnings(&mut self, g: &mut Gate) {
        if let Err(e) = self.read_warnings(g) {
            g.add("diagnostics", "UNVERIFIED", &e, &Value::Null);
        }
    }

    pub(super) fn motion_warnings(&mut self) -> Value {
        let mut g = Gate::default();
        self.collect_warnings(&mut g);
        g.finish(false, &Value::Null, &Value::Null)
    }

    fn read_warnings(&mut self, g: &mut Gate) -> Result<(), String> {
        let (nonhuman, armless) = self.model.as_ref().map_or((false, false), |m| {
            let asked = self.current_stack().and_then(|st| st.motion_style.as_ref()?["request"]["rig"].as_str());
            let rig = motion_samples::review_rig(&m.skeleton).asked(&m.skeleton, asked);
            (rig.kind != "human", rig.armless)
        });
        // Explicit two-hand locks use the animated prop samples in motion_gate.
        // Do not run a second, unwindowed test against the static socket.
        let grip = self.current_stack().and_then(|st| {
            st.motion_style.as_ref().and_then(|v| v["request"]["weapon"].as_str())
                .or_else(|| st.slash_intent.as_ref()?.get("weapon")?.as_str())
        })
            .and_then(|kind| match kind {
                "two_hand" | "right" | "left" | "none" | "greatsword" => Some(false),
                _ => None,
            });
        for tool in [
            "check_body_limits",
            "analyze_upper_body",
            "analyze_dynamics",
        ] {
            if nonhuman && tool != "analyze_dynamics" || armless && tool == "analyze_upper_body" { continue; }
            let args = if tool == "analyze_dynamics" && self.weapon().ok().flatten().is_some() {
                json!({"strike_bone":"prop_tip"})
            } else if tool == "analyze_upper_body" {
                grip.map_or_else(|| json!({}), |both| json!({"two_handed":both}))
            } else { json!({"show_rig":true}) };
            let first = g.issues.len();
            let report = match self.run_tool(tool, &args) {
                Ok(v) => v,
                Err(e) => {
                    g.add(tool, "UNVERIFIED", &e, &Value::Null);
                    g.issues[first]["source"] = json!(tool);
                    continue;
                }
            };
            match tool {
                "check_body_limits" => {
                    // findings is capped at 30. The complete counts are authoritative.
                    for (kind, count) in
                        report["counts"].as_object().ok_or("신체 한계 집계 누락")?
                    {
                        if count.as_u64() == Some(0) {
                            continue;
                        }
                        let split = matches!(kind.as_str(), "body" | "range");
                        let hard = report["blocking_examples"].as_object()
                            .ok_or("신체 파손 한계 집계 누락")?.get(kind);
                        let sample = hard.or_else(|| report["findings"]
                            .as_array()
                            .and_then(|a| a.iter().find(|x| x["kind"] == *kind)));
                        let detail = sample
                            .and_then(|x| x["message"].as_str())
                            .unwrap_or("신체 한계 검사에서 전체 구간을 확인하세요.");
                        g.add(
                            &format!("body.{kind}"),
                            match kind.as_str() {
                                "rig" => "P3",
                                _ if split && hard.is_none() => "P2",
                                "range" => "P0",
                                _ => "P1",
                            },
                            &format!("{detail} ({count}건)"),
                            &json!({"count":count,"example":sample}),
                        );
                    }
                }
                "analyze_upper_body" => {
                    for i in report["issues"].as_array().ok_or("상체 검사 누락")? {
                        g.add(
                            i["kind"].as_str().unwrap_or(tool),
                            i["severity"].as_str().unwrap_or("UNVERIFIED"),
                            i["detail"].as_str().unwrap_or_default(),
                            i,
                        );
                    }
                }
                _ => {
                    g.dynamics = report.clone();
                    for (key, label) in [
                        ("wrist_roll_warnings", "손목 회전"),
                        ("euler_flip_warnings", "관절 회전 반전"),
                        ("twist_order_warnings", "전완 비틀림 순서"),
                    ] {
                        for w in report[key].as_array().ok_or("회전 검사 누락")? {
                            g.add(
                                key,
                                if key == "wrist_roll_warnings" && w["deg"].as_f64().is_some_and(|d| {
                                    w["distributed"] == true || d.abs() < match w["kind"].as_str() {
                                        Some("fast_roll_step") => 95.,
                                        Some("excessive_roll") => f64::from(crate::dynamics::WRIST_STOP),
                                        Some("large_roll_span") => 300.,
                                        _ => 0.,
                                    }
                                }) { "P2" } else { "P1" },
                                &format!(
                                    "{} · {label} 확인",
                                    w["bone"].as_str().unwrap_or_default()
                                ),
                                w,
                            );
                        }
                    }
                }
            }
            for issue in &mut g.issues[first..] {
                issue["source"] = json!(tool);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_inner_edge_never_accepts_the_spine_or_flat() {
        let p = brief(&json!({"target":{"distance":1.5},"cut_edge":"inner"})).unwrap();
        let mut c = json!({"any":true,"touching_at_start":false,"first_side":"inner","edge_error_deg":8,
            "position_along_shaft":0.7,"first_speed_m_s":12,"closing_speed_m_s":3,
            "sustained_m_s":5,"follow_m":0.1,"direction_ruf":[0,-1,0]});
        assert!(judge_contact(&c, &p).is_empty());
        for wrong in ["outer", "back_spine", "flat", "point"] {
            c["first_side"] = json!(wrong);
            assert!(judge_contact(&c, &p).iter().any(|i| i["blocking"] == true && i["code"] == "cut_edge"));
        }
    }

    #[test]
    fn all_required_contact_checks_must_pass_together() {
        let p = brief(&json!({"target":{"distance":1.5},"direction":"down"})).unwrap();
        let valid = json!({"any":true,"touching_at_start":false,"first_side":"outer","edge_error_deg":15,
            "position_along_shaft":0.7,"first_speed_m_s":10,"closing_speed_m_s":3,
            "sustained_m_s":5,"follow_m":0.1,"direction_ruf":[0,-1,0]});
        let evaluate = |c: &Value, finalize| {
            let mut g = Gate::default();
            g.contact(c, &p);
            g.finish(finalize, &p, c)
        };
        assert_eq!(evaluate(&valid, false)["status"], "passed");
        assert_eq!(evaluate(&valid, true)["status"], "finalized");
        for (key, bad) in [
            ("any", json!(false)),
            ("touching_at_start", json!(true)),
            ("first_side", json!("flat")),
            ("edge_error_deg", json!(16)),
            ("position_along_shaft", json!(0.1)),
            ("first_speed_m_s", json!(9.99)),
            ("closing_speed_m_s", json!(-2)),
            ("sustained_m_s", json!(0)),
            ("follow_m", json!(-0.2)),
            ("direction_ruf", json!([0, 1, 0])),
        ] {
            let mut c = valid.clone();
            c[key] = bad;
            assert_eq!(evaluate(&c, true)["status"], "blocked", "{key}");
            c[key] = Value::Null;
            assert_ne!(evaluate(&c, true)["status"], "finalized", "{key}");
        }
    }
}
