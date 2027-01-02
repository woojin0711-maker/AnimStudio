//! Exercise the real stdio boundary, including batch and all automatic exporters.
#[allow(dead_code)]
#[path = "../../anim_core/tests/common/production_fixture.rs"]
mod fixture;
use fixture::*;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdout, Command, Stdio};

struct Live {
    child: Child,
    out: BufReader<ChildStdout>,
    batch: bool,
    dir: Scratch,
}

impl Live {
    fn new(tag: &str, batch: bool) -> Self {
        let dir = Scratch::new(tag);
        anim_core::export_glb(&dir.0.join("human.glb"), &human(), &[]).unwrap();
        let mut child = Command::new(env!("CARGO_BIN_EXE_anim_mcp"))
            .current_dir(&dir.0)
            .env("ANIMSTUDIO_RPC_PORT", "1")
            .env("ANIMSTUDIO_MANIFOLD_DIR", dir.0.join("models"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let out = BufReader::new(child.stdout.take().unwrap());
        println!("{} batch={batch} {}", tag, env!("CARGO_BIN_EXE_anim_mcp"));
        Self {
            child,
            out,
            batch,
            dir,
        }
    }
    fn send(&mut self, name: &str, args: Value) -> Result<Value, String> {
        let call = json!({"name":name,"arguments":args});
        let params = if self.batch {
            json!({"name":"batch","arguments":{"calls":[call]}})
        } else {
            call
        };
        let req = json!({"id":1,"method":"tools/call","params":params});
        let stdin = self.child.stdin.as_mut().unwrap();
        writeln!(stdin, "{req}").unwrap();
        stdin.flush().unwrap();
        let mut line = String::new();
        assert!(self.out.read_line(&mut line).unwrap() > 0);
        let v: Value = serde_json::from_str(&line).unwrap();
        let text = v["result"]["content"][0]["text"]
            .as_str()
            .expect("MCP text");
        if v["result"]["isError"] == true {
            // Failed gates still return a structured verdict, wrapped in a batch error for batch.
            if matches!(name, "finalize_motion" | "run_production_checks") {
                if let Some(start) = text.find('{') {
                    if let Some(Ok(report)) = serde_json::Deserializer::from_str(&text[start..])
                        .into_iter::<Value>()
                        .next()
                    {
                        if report["status"].is_string() {
                            return Ok(report);
                        }
                    }
                }
            }
            return Err(text.into());
        }
        let mut response: Value = serde_json::from_str(text).unwrap();
        if self.batch {
            assert_eq!(response["results"][0]["name"], name);
            response = response["results"][0]["result"].take();
        }
        Ok(response)
    }
    fn call(&mut self, name: &str, args: Value) -> Value {
        self.send(name, args)
            .unwrap_or_else(|e| panic!("{name} {e}"))
    }
    fn clip(&mut self, rig: &str, name: &str, duration: f64, fps: f64) {
        self.call(
            "load_model",
            json!({"path":self.dir.0.join(format!("{rig}.glb"))}),
        );
        self.call(
            "new_clip",
            json!({"name":name,"duration":duration,"fps":fps,"rest":true}),
        );
    }
    fn submit(&mut self, form: Value) {
        assert_eq!(
            self.call("submit_production_intent", form)["status"],
            "submitted"
        );
    }
    fn pose(&mut self, bone: &str, t: f64, angles: [f32; 3], y: f32) {
        self.call(
            "set_bone_pose",
            json!({"bone":bone,"time":t,"rotate_by_deg":angles,
            "move_by_world":[0,y,0],"from":"rest","space":"world"}),
        );
    }
    fn blocked(&mut self) {
        assert_ne!(
            self.call("run_production_checks", json!({}))["status"],
            "passed"
        );
        for (name, args, path) in exports(&self.dir.0) {
            let error = self.send(name, args).unwrap_err();
            assert!(
                error.contains("내보내지 않았습니다") && !path.exists(),
                "{name} {error}"
            );
        }
    }
}
impl Drop for Live {
    fn drop(&mut self) {
        drop(self.child.stdin.take());
        let _ = self.child.wait();
    }
}

fn contacts(parts: &[&str], rig: &str) -> Value {
    let mut form = idle_form(rig, "none");
    form["contacts"] = parts
        .iter()
        .map(|p| json!({"part":p,"on":"ground","start_s":0,"end_s":2}))
        .collect();
    form
}

fn check_contacts(v: &Value, pass: usize, fail: usize) {
    let rows: Vec<_> = v["checks"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["code"] == "contact")
        .collect();
    let issues: Vec<_> = v["issues"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["code"] == "contact")
        .collect();
    assert_eq!(rows.len(), pass + fail, "{rows:?}");
    assert_eq!(
        rows.iter().filter(|r| r["passed"] == true).count(),
        pass,
        "{rows:?}"
    );
    assert_eq!(issues.len(), fail);
    assert!(issues.iter().all(|r| r["severity"] == "P1"));
}

#[test]
fn stage6_floor() {
    for batch in [false, true] {
        let mut s = Live::new("s6floor", batch);
        for parts in [
            ["pelvis", "trunk"],
            ["left_knee", "right_knee"],
            ["left_hand", "right_hand"],
        ] {
            for offset in [0., -0.05, -0.076, 0.05, 0.076] {
                s.clip("human", "Idle", 2., 60.);
                s.submit(contacts(&parts, "human"));
                for t in [0., 1., 2.] {
                    let knees = parts[0] == "left_knee";
                    s.pose(
                        "root",
                        t,
                        [if knees { 0. } else { -90. }, 0., 0.],
                        if knees { -0.7 } else { -0.2 },
                    );
                    for side in ["l", "r"] {
                        if knees {
                            s.pose(&format!("calf_{side}"), t, [95., 0., 0.], 0.);
                            s.pose(&format!("foot_{side}"), t, [90., 0., 0.], 0.);
                        } else if parts[0] == "left_hand" {
                            s.pose(&format!("upperarm_{side}"), t, [90., 0., 0.], 0.);
                        }
                    }
                }
                let bake = s.call(
                    "keep_above_floor",
                    json!({"limb_slide":false,"floor_y":offset}),
                );
                println!("{parts:?} floor={offset} {bake}");
                assert!(bake["corrected_frames"].as_u64().unwrap() > 0);
                let v = s.call("finalize_motion", json!({}));
                for row in v["checks"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter(|r| r["code"] == "contact")
                {
                    let range = &row["value"]["surface_range_m"];
                    println!("{} measured={range}", row["value"]["part"]);
                    for y in range.as_array().unwrap() {
                        assert!(
                            (y.as_f64().unwrap() - offset).abs() < 0.005,
                            "{range} vs {offset}"
                        );
                    }
                }
                if offset == 0. {
                    check_contacts(&v, 2, 0)
                } else {
                    check_contacts(&v, 0, 2);
                    s.blocked();
                }
            }
        }
        s.clip("human", "Idle", 2., 60.);
        s.submit(contacts(
            &[
                "left_foot",
                "right_foot",
                "left_knee",
                "right_knee",
                "left_hand",
                "right_hand",
                "pelvis",
                "trunk",
            ],
            "human",
        ));
        for &(bone, frame, r) in IDLE {
            s.pose(bone, frame as f64 / 60., r, 0.);
        }
        check_contacts(&s.call("finalize_motion", json!({})), 2, 6);
        anim_core::export_glb(&s.dir.0.join("quadruped.glb"), &beast(), &[]).unwrap();
        s.clip("quadruped", "Idle", 2., 60.);
        s.submit(contacts(
            &[
                "left_front_foot",
                "right_front_foot",
                "left_hind_foot",
                "right_hind_foot",
            ],
            "quadruped",
        ));
        for &(bone, frame, r) in IDLE {
            s.pose(bone, frame as f64 / 60., r, 0.);
        }
        check_contacts(&s.call("finalize_motion", json!({})), 4, 0);
    }
}

#[test]
fn stage6_gait() {
    for batch in [false, true] {
        let mut s = Live::new("s6gait", batch);
        for hint in [0.05, 0.5, 1.] {
            let half = hint < 1.;
            let rules = [
                "double_support",
                "flight_fraction",
                "leg_rom",
                "bilateral_asymmetry",
            ];
            let mut form = idle_form("human", "none");
            form["style"]["action"] = json!("walk");
            form["style"]["ground_speed_mps"] = json!(1.);
            form["cycle_s"] = json!(hint);
            form["segments"] = json!([{"body_mask":"lower_body","action":"walk","gait":"alternate","start_s":0,"end_s":if half{0.5}else{1.},"local_required":rules}]);
            if half {
                form["segments"].as_array_mut().unwrap().push(
                    json!({"body_mask":"lower_body","action":"walk","start_s":0.5,"end_s":1.}),
                );
            }
            s.clip("human", "Walk", 1., 60.);
            s.submit(form);
            s.call(
                "make_gait",
                json!({"plan":{"name":"Walk_Fwd","speed":1.,"period":1.}}),
            );
            let v = s.call("finalize_motion", json!({}));
            let period = &v["policy13"]["signals"]["cycle_s"];
            println!(
                "hint={hint} period={period} status={} blocked={}",
                v["status"], v["blocking_count"]
            );
            assert_eq!(period, 1.);
            for id in rules {
                let status = &v["policy13"]["segments"][0]["results"][id]["status"];
                assert_eq!(status == "unverified", half, "{id} {status}");
            }
            if half {
                s.blocked()
            } else {
                assert_eq!(
                    s.call("run_production_checks", json!({}))["status"],
                    "passed"
                );
            }
        }
    }
}

#[test]
fn stage6_overrides_and_messages() {
    for batch in [false, true] {
        let mut s = Live::new("s6form", batch);
        s.clip("human", "Idle", 2., 60.);
        let mut form = idle_form("human", "none");
        form["style"]["overrides"] =
            json!({"head_bob":{"ideal":[0,20.5],"allowed":[0,21],"warning":[0,22],"limit":[0,23]}});
        s.submit(form.clone());
        for &(bone, frame, r) in IDLE {
            s.pose(bone, frame as f64 / 60., r, 0.);
        }
        let result = s.call("run_production_checks", json!({}));
        println!("overrides {}", result["status"]);
        assert_eq!(
            result["status"], "passed",
            "{}",
            result["clips"][0]["failed"]
        );
        for (key, value) in [
            ("limit", json!([0, 24])),
            ("weight", json!(0.5)),
            ("required", json!(false)),
        ] {
            let mut changed = form.clone();
            changed["style"]["overrides"]["head_bob"][key] = value;
            let e = s.send("submit_production_intent", changed).unwrap_err();
            assert!(e.contains("overrides"), "{e}");
        }
        s.clip("human", "Idle", 2., 60.);
        let mut speed = punch_form();
        speed["hits"][0]["power"] = json!("strong");
        let mut duplicate = idle_form("human", "none");
        let mut length = duplicate.clone();
        duplicate["segments"] = json!([{"body_mask":"full","action":"idle","start_s":0,"end_s":2}]);
        duplicate["style"]["segments"] = duplicate["segments"].clone();
        length["segments"] = json!([{"body_mask":"full","action":"idle","start_s":0,"end_s":0.1},
            {"body_mask":"full","action":"idle","start_s":0.1,"end_s":0.4,"local_required":["spine_rom"]},
            {"body_mask":"full","action":"idle","start_s":0.4,"end_s":2}]);
        for (f, msg) in [
            (
                speed,
                "타격 세기(power) 기준보다 최소 속도(min_speed_mps)가 낮습니다.",
            ),
            (
                duplicate,
                "segments 항목은 최상위와 style 중 한 곳에만 비어 있지 않게 적으세요.",
            ),
            (length, "현재 0.3초"),
        ] {
            let e = s.send("submit_production_intent", f).unwrap_err();
            println!("{e}");
            assert!(e.contains(msg), "{e}");
        }
    }
}

fn punch(s: &mut Live, fps: f64, marker: bool, delay: f64, mode: &str) {
    let scale = (fps / 60. * 2.).round() / 2.;
    let at = 28. * scale / fps;
    let start = at + delay / fps;
    let length = 6. * scale / fps;
    let mut f = punch_form();
    f["style"]["target"]["radius"] = json!(0.21);
    f["hits"][0]["time_s"] = json!(at);
    f["style"]["required"] = json!(["hitstop_hold"]);
    if !marker {
        f["hits"][0]["hitstop_s"] = json!(length);
    }
    s.clip("human", "Atk_Punch", 90. * scale / fps, fps);
    s.submit(f);
    s.call(
        "add_marker",
        json!({"name":"WeaponTrace","time":at-0.05,"end_time":at+0.05}),
    );
    if marker && mode != "missing" {
        s.call(
            "add_marker",
            json!({"name":"HitStop","time":start,"end_time":start+length}),
        );
    }
    for &(bone, frame, r) in PUNCH {
        if frame == 30 || frame == 36 || (mode == "stuck" && frame == 80) {
            continue;
        }
        s.pose(bone, frame as f64 * scale / fps, r, 0.);
        if frame != 20 {
            continue;
        }
        let key = |n| PUNCH.iter().find(|k| k.0 == bone && k.1 == n).map(|k| k.2);
        let end = key(30).unwrap();
        let freeze = |fraction: f32| std::array::from_fn(|i| r[i] + (end[i] - r[i]) * fraction);
        let stop = freeze(0.8 + (delay / scale) as f32 / 10.);
        s.pose(bone, start, stop, 0.);
        if mode == "moving" {
            s.pose(bone, start + length, r, 0.);
        } else if mode != "fake" {
            s.pose(bone, start + length, stop, 0.);
        }
        if mode != "stuck" {
            if mode != "weak" {
                s.pose(bone, start + length + 4. * scale / fps, freeze(1.1), 0.);
            }
            s.pose(bone, 46. * scale / fps, key(36).unwrap_or(end), 0.);
        }
    }
    let report = s.call("run_production_checks", json!({}));
    let clip = &report["clips"][0];
    let row = clip["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["check"] == "hit_contact")
        .unwrap_or_else(|| panic!("{}", clip["failed"]));
    let evidence = &row["measured"];
    let pass = matches!(mode, "real" | "weak") && delay <= 1.;
    println!(
        "fps={fps} marker={marker} delay={delay} mode={mode} {evidence} failed={}",
        clip["failed"]
    );
    assert!((evidence["first_s"].as_f64().unwrap() - at).abs() < 0.0001);
    assert_eq!(evidence["hitstop_hold"] == true, pass);
    assert_eq!(evidence["hold_end_s"].is_number(), pass);
    assert_eq!(
        report["status"] == "passed",
        pass,
        "{}",
        clip["checks"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|r| r["status"] == "failed")
            .map(|r| r["problems"].to_string())
            .collect::<String>()
    );
    if mode == "missing" {
        assert!(clip.to_string().contains("hit_timing"));
    }
    if pass {
        assert!((evidence["hold_end_s"].as_f64().unwrap() - start - length).abs() < 0.0001);
        assert!(!clip.to_string().contains("hit_timing"));
    }
}
#[test]
fn stage6_hitstop() {
    for batch in [false, true] {
        let mut s = Live::new("s6stop", batch);
        for marker in [false, true] {
            punch(&mut s, 60., marker, 0., "real");
            punch(&mut s, 120., marker, 1., "real");
            for fps in [29.97, 59.94, 30000. / 1001., 60000. / 1001.] {
                for delay in [1., 2.] {
                    punch(&mut s, fps, marker, delay, "real");
                }
            }
            for mode in ["fake", "stuck"] {
                punch(&mut s, 60., marker, 0., mode);
            }
        }
        punch(&mut s, 60., true, 0., "missing");
    }
}

#[test]
fn stage6_no_skin_does_not_use_bone_origins() {
    let mut model = human();
    for v in &mut model.primitives[0].vertices {
        let name = &model.skeleton.bones[v.joints[0] as usize].name;
        if ["pelvis", "spine", "hand", "calf"]
            .iter()
            .any(|prefix| name.starts_with(prefix))
        {
            v.joints[0] = 0;
        }
    }
    let form = contacts(
        &[
            "left_hand",
            "right_hand",
            "left_knee",
            "right_knee",
            "pelvis",
            "trunk",
        ],
        "human",
    );
    let mut s = made(model, "Idle", 120, IDLE, form);
    let v = call(&mut s, "finalize_motion", json!({})).unwrap();
    let issues: Vec<_> = v["issues"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["code"] == "contact")
        .collect();
    assert_eq!(issues.len(), 6);
    assert!(issues.iter().all(|r| r["severity"] == "UNVERIFIED"));
}

#[test]
fn stage6_two_cycles_without_a_hint() {
    let mut form = idle_form("human", "none");
    form["style"]["action"] = json!("walk");
    form["style"]["ground_speed_mps"] = json!(1.);
    form["segments"] = json!([{"body_mask":"lower_body","action":"walk","gait":"alternate","start_s":0,"end_s":2,
        "local_required":["double_support","flight_fraction","leg_rom","bilateral_asymmetry"]}]);
    let mut s = made(human(), "Walk_Fwd", 120, &[], form);
    let skeleton = &s.model.as_ref().unwrap().skeleton;
    let (mut clip, _) = anim_core::gait::make_gait(
        skeleton,
        &skeleton.rest_pose(),
        &json!({"name":"Walk_Fwd","speed":1.,"period":1.}),
        60.,
    )
    .unwrap();
    fn repeat<T: Copy>(keys: &mut Vec<(f64, T)>) {
        let more: Vec<_> = keys
            .iter()
            .filter(|k| k.0 > 0.)
            .map(|&(t, v)| (t + 1., v))
            .collect();
        keys.extend(more);
    }
    for track in &mut clip.tracks {
        repeat(&mut track.translations);
        repeat(&mut track.rotations);
        repeat(&mut track.scales);
    }
    clip.duration = 2.;
    s.stacks[0].base = clip;
    let v = call(&mut s, "finalize_motion", json!({})).unwrap();
    assert!((v["policy13"]["signals"]["cycle_s"].as_f64().unwrap() - 1.).abs() < 1e-5);
    assert_eq!(v["status"], "finalized", "{}", v["issues"]);
    let report = call(&mut s, "run_production_checks", json!({})).unwrap();
    assert_eq!(
        report["status"], "passed",
        "{}",
        report["clips"][0]["failed"]
    );
}

#[test]
fn stage7_delayed_follow() {
    for batch in [false, true] {
        let mut s = Live::new("s7follow", batch);
        for fps in [30., 29.97, 24.] {
            for marker in [false, true] {
                punch(&mut s, fps, marker, 1., "weak");
                punch(&mut s, fps, marker, 1., "moving");
            }
        }
    }
}

#[test]
fn mixed_side_step_gaze() {
    for batch in [false, true] {
        let mut s = Live::new("mixed_gaze", batch);
        let mut form = idle_form("human", "none");
        form["style"]["action"] = json!("walk");
        form["segments"] = json!([
            {"body_mask":"lower_body","action":"side_step","start_s":0,"end_s":1.},
            {"body_mask":"head_gaze","facing":"upper_target","start_s":0,"end_s":1.,
             "local_required":["gaze_target_error"]}
        ]);
        s.clip("human", "Combat_Circle", 1., 60.);
        s.submit(form);
        for yaw in [0., -26., -28.] {
            for t in [0., 1.] {
                s.pose("head", t, [0., yaw, 0.], 0.);
            }
            let v = s.call("validate_motion", json!({}));
            let r = &v["policy13"]["segments"][0]["results"]["gaze_target_error"];
            println!("Combat_Circle batch={batch} yaw={yaw} {r}");
            assert!((r["mean"].as_f64().unwrap() - f64::from(yaw.abs())).abs() < 2.);
            assert_eq!(r["status"], if yaw == 0. { "ideal" } else { "outside" });
            assert_eq!(
                v["issues"].as_array().unwrap().iter().any(|i| {
                    i["code"] == "local.gaze_target_error" && i["severity"] == "P1"
                }),
                yaw != 0.
            );
        }
    }
}

#[test]
fn stage7_gaze() {
    for batch in [false, true] {
        let mut s = Live::new("s7gaze", batch);
        for facing in ["target", "upper_target"] {
            for explicit in [false, true] {
                let mut form = idle_form("human", "none");
                form["style"]["action"] = json!("side_step");
                form["segments"] = json!([
                    {"body_mask":"lower_body","action":"side_step","start_s":0,"end_s":1.},
                    {"body_mask":"head_gaze","facing":facing,"start_s":0,"end_s":1.,"local_required":["gaze_target_error"]}]);
                if explicit {
                    form["style"]["target"] =
                        json!({"distance":4.,"angle":0,"height":[1.2,1.6],"radius":0.3});
                }
                s.clip("human", "Walk_Right", 1., 60.);
                s.submit(form.clone());
                for pelvis in [0., -26., -35.] {
                    for yaw in [0., -26., -45., -60., 60.] {
                        // Counter the pelvic turn in the torso. The head then
                        // faces yaw without exceeding its local turn limit.
                        for t in [0., 1.] {
                            s.pose("pelvis", t, [0., pelvis, 0.], 0.);
                            s.pose("spine_01", t, [0., -pelvis / 2., 0.], 0.);
                            s.pose("spine_02", t, [0., -pelvis / 2., 0.], 0.);
                            s.pose("head", t, [0., yaw, 0.], 0.);
                        }
                        let v = s.call("validate_motion", json!({}));
                        let r = &v["policy13"]["segments"][0]["results"]["gaze_target_error"];
                        println!("{facing} explicit={explicit} pelvis={pelvis} yaw={yaw} {r}");
                        assert_eq!(r["samples"], 1, "{r}");
                        let error = r["mean"].as_f64().unwrap();
                        assert!((error - f64::from(yaw.abs())).abs() < 2., "{r}");
                        assert_eq!(r["status"], if yaw != 0. { "outside" } else { "ideal" });
                        if yaw == 0. {
                            assert_eq!(error > 1., explicit);
                        }
                        assert_eq!(
                            v["issues"]
                                .as_array()
                                .unwrap()
                                .iter()
                                .any(|i| i["code"] == "local.gaze_target_error"
                                    && i["severity"] == "P1"),
                            yaw != 0.,
                            "{}",
                            v["issues"]
                        );
                    }
                }
                if explicit {
                    // An oblique target must use the bind right vector as well.
                    let mut oblique = form.clone();
                    oblique["style"]["target"]["angle"] = json!(35.);
                    s.clip("human", "Walk_Right", 1., 60.);
                    s.submit(oblique);
                    for t in [0., 1.] {
                        s.pose("pelvis", t, [0., -35., 0.], 0.);
                    }
                    let v = s.call("validate_motion", json!({}));
                    let r = &v["policy13"]["segments"][0]["results"]["gaze_target_error"];
                    assert!(r["mean"].as_f64().unwrap() < 2., "{r}");
                }
                for action in ["side_step", "gesture"] {
                    s.clip("human", "Atk_Slash", 1., 60.);
                    let mut down = form.clone();
                    down["style"]["action"] = json!(action);
                    down["segments"][0]["action"] = json!(action);
                    let err = s.send("submit_production_intent", down).unwrap_err();
                    assert!(err.contains("attack_type"), "{err}");
                }
            }
        }
    }
}

#[test]
fn stage7_hold_excursion() {
    for batch in [false, true] {
        let mut s = Live::new("s7drift", batch);
        anim_core::export_glb(&s.dir.0.join("knife.glb"), &knife(90.), &[]).unwrap();
        for (frames, metres) in [(6., 0.22), (8., -0.17), (6., 0.04)] {
            s.clip("knife", "Atk_Slash", 1.5, 60.);
            let target = json!({"distance":0.75,"height":[0.3,1.7],"radius":0.22});
            s.submit(json!({"purpose":"정면 표적을 향해 단검을 가로로 휘두르고 접촉 직후 멈춘다",
                "attack_type":"slash","loop":false,"hits":[{"time_s":0.75,"min_speed_mps":8,"hitstop_s":frames/60.}],
                "style":{"preset":"knight","action":"slash","rig":"human","weapon":"left","min_speed_mps":8,"target":target}}));
            s.call(
                "add_marker",
                json!({"name":"WeaponTrace","time":0.68,"end_time":0.82}),
            );
            // Hold rotation constant. The entire tip moves exactly as far as
            // the root, less than 20% of the approach per frame.
            for (frame, yaw, x) in [
                (0., -138., 0.),
                (41., -138., 0.),
                (45., -42., 0.),
                (45. + frames, -42., metres),
                (50. + frames, 78., metres),
            ] {
                s.call(
                    "set_bone_pose",
                    json!({"bone":"root","time":frame/60.,"from":"rest","space":"world",
                    "rotate_by_deg":[0.,yaw,0.],"move_by_world":[x,0.,0.]}),
                );
            }
            let report = s.call("run_production_checks", json!({}));
            let row = report["clips"][0]["checks"]
                .as_array()
                .unwrap()
                .iter()
                .find(|x| x["check"] == "hit_contact")
                .unwrap();
            println!("drift frames={frames} metres={metres} {row}");
            let m = &row["measured"];
            let valid = metres == 0.04;
            assert_eq!(m["hitstop_hold"], valid, "{row}");
            assert_eq!(m["sustained_m_s"].as_f64().unwrap() >= 4., valid);
            assert_eq!(row["status"] == "passed", valid);
            for code in ["hitstop_hold", "sustained_m_s"] {
                assert_eq!(
                    row["problems"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|x| x["code"] == code),
                    !valid
                );
            }
            let review = s.call(
                "review_attack",
                json!({"kind":"sweep","target":target,"hit_time":0.75}),
            );
            assert_eq!(
                review["surface_contact"]["sustained_m_s"],
                m["sustained_m_s"]
            );
            let slash = s.call("validate_slash", json!({}));
            assert_eq!(
                slash["contact"]["sustained_m_s"].as_f64().unwrap() >= 4.,
                valid
            );
        }
    }
}

#[test]
fn stage7_combo() {
    for batch in [false, true] {
        let mut s = Live::new("s7combo", batch);
        anim_core::export_glb(&s.dir.0.join("knife.glb"), &knife(90.), &[]).unwrap();
        for mode in ["real", "slow", "stuck", "missing", "fake"] {
            s.clip("knife", "Atk_Combo", 2.5, 60.);
            let target = json!({"distance":0.75,"height":[0.3,1.7],"radius":0.22});
            let form = json!({"purpose":"앞에 선 적의 옆구리를 단검으로 두 번 크게 벤다","attack_type":"slash","loop":false,
                "hits":[{"time_s":0.75,"min_speed_mps":8,"hitstop_s":2./60.},{"time_s":1.75,"min_speed_mps":8}],
                "style":{"preset":"knight","action":"slash","rig":"human","weapon":"left","min_speed_mps":8,"target":target}});
            s.submit(form);
            for shift in [0., 60.] {
                let sec = |f: f64| (f + shift) / 60.;
                let len = if shift == 0. { 2. } else { 6. };
                s.call(
                    "add_marker",
                    json!({"name":"WeaponTrace","time":sec(40.),"end_time":sec(49.)}),
                );
                if mode == "fake" || shift > 0. && mode != "missing" {
                    let end = sec(45. + len + if mode == "fake" { 2. } else { 0. });
                    s.call(
                        "add_marker",
                        json!({"name":"HitStop","time":sec(45.),"end_time":end}),
                    );
                }
                let stop = -100. + 160. * 4. / 11.;
                let speed = match mode {
                    "slow" => 1.,
                    "stuck" => 0.,
                    _ => 160. / 11.,
                };
                for (frame, yaw) in [
                    (0., -100.),
                    (41., -100.),
                    (45., stop),
                    (45. + len, stop),
                    (52. + len, stop + 7. * speed),
                ] {
                    s.pose("root", sec(frame), [0., yaw, 0.], 0.);
                }
            }
            let report = s.call("run_production_checks", json!({}));
            let checks = report["clips"][0]["checks"].as_array().unwrap();
            let rows: Vec<_> = checks
                .iter()
                .filter(|r| r["check"] == "hit_contact")
                .collect();
            assert_eq!(rows.len(), 2, "{}", report["clips"][0]["failed"]);
            for (i, row) in rows.iter().enumerate() {
                println!("{mode} {row}");
                let ok = mode == "real" || mode == "missing" && i == 0;
                let m = &row["measured"];
                assert_eq!(m["hitstop_hold"] == true, ok || mode == "slow");
                assert_eq!(m["sustained_m_s"].as_f64().unwrap() >= 4., ok);
                assert_eq!(row["status"] == "passed", ok);
                let r = s.call(
                    "review_attack",
                    json!({"kind":"sweep","target":target,"hit_time":0.75+i as f64}),
                );
                assert_eq!(r["surface_contact"]["sustained_m_s"], m["sustained_m_s"]);
            }
            let v = s.call("validate_slash", json!({}));
            assert_eq!(
                v["contact"]["sustained_m_s"].as_f64().unwrap() >= 4.,
                matches!(mode, "real" | "missing")
            );
        }
    }
}

#[test]
fn stage7_messages_and_legacy_reacceptance() {
    for batch in [false, true] {
        let mut s = Live::new("s7legacy", batch);
        s.clip("human", "Idle", 2., 60.);
        let form = idle_form("human", "none");
        let a = 0.1 + 0.2;
        for (b, end, msg) in [
            (0.5, 2., "0.3초부터"),
            (0.2, 2., "0.2초에서"),
            (a, 0.6, "0.6초부터"),
            (a, a + 0.01, "최소 0.1초"),
        ] {
            let mut bad = form.clone();
            bad["segments"] = json!([{"body_mask":"full","action":"idle","start_s":0,"end_s":a},
                {"body_mask":"full","action":"idle","start_s":b,"end_s":end}]);
            let error = s.send("submit_production_intent", bad).unwrap_err();
            println!("{error}");
            assert!(error.contains(msg) && !error.contains("0000000"), "{error}");
        }
        let mut short = contacts(&["hand_r"], "human");
        short["contacts"][0]["end_s"] = json!(0.01);
        let error = s.send("submit_production_intent", short).unwrap_err();
        println!("{error}");
        assert!(error.contains("최소 0.0333초"), "{error}");
        s.submit(form.clone());
        let path = s.dir.0.join("legacy.json");
        s.call("save_project", json!({"path":path}));
        let mut data: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let intent = &mut data["stacks"][0]["production_intent"];
        assert_eq!(intent["policy"], 13);
        // The policy 12 receipt at 6c3db90 predates both policy and timeline.
        intent
            .as_object_mut()
            .unwrap()
            .retain(|key, _| matches!(key.as_str(), "id" | "before_edit" | "hit_ids" | "form"));
        assert_eq!(intent.as_object().unwrap().len(), 4);
        std::fs::write(&path, serde_json::to_vec(&data).unwrap()).unwrap();
        s.call("open_project", json!({"path":path}));
        assert_ne!(
            s.call("get_production_status", json!({}))["clips"][0]["can_export"],
            true
        );
        s.submit(form);
        for &(bone, frame, r) in IDLE {
            s.pose(bone, frame as f64 / 60., r, 0.);
        }
        let report = s.call("run_production_checks", json!({}));
        assert_eq!(report["policy"], 13);
        assert_eq!(
            report["status"], "passed",
            "{}",
            report["clips"][0]["failed"]
        );
    }
}
