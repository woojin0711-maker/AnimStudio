//! Nothing an automated caller exports may leave without an intent and a full pass.
#[path = "common/production_fixture.rs"]
mod fixture;
use anim_core::AnimSession;
use fixture::*;
use serde_json::{json, Value};

fn passed(s: &mut AnimSession) {
    let v = call(s, "run_production_checks", json!({})).unwrap();
    assert_eq!(v["status"], "passed", "{v:#}");
}
fn armed_idle() -> AnimSession {
    let mut s = session(human(), "Idle", 120, &[]);
    call(&mut s, "attach_prop", json!({"bone":"hand_r","builtin":"sword"})).unwrap();
    call(&mut s, "submit_production_intent", idle_form("human", "right")).unwrap();
    key(&mut s, IDLE);
    s
}
fn refused(s: &mut AnimSession, dir: &Scratch) -> String {
    let mut last = String::new();
    for (tool, args, out) in exports(&dir.0) {
        last = call(s, tool, args).expect_err(tool);
        assert!(last.contains("내보내지 않았습니다") && last.contains("다시 제작"), "{tool}: {last}");
        assert!(!out.exists(), "{tool}");
    }
    assert!(dir.empty());
    last
}

#[test]
fn no_export_leaves_without_an_intent_or_before_the_checks() {
    let dir = Scratch::new("none");
    let mut s = session(human(), "Atk_Punch", 90, PUNCH);
    assert!(refused(&mut s, &dir).contains("제작 의도를 제출하지 않았습니다"));
    let mut s = made(human(), "Atk_Punch", 90, PUNCH, punch_form());
    assert!(refused(&mut s, &dir).contains("run_production_checks"));
    // Reading the markers writes nothing.
    call(&mut s, "export_notifies", json!({})).unwrap();
    let old = dir.0.join("a.fbx");
    std::fs::write(&old, b"delivered").unwrap();
    call(&mut s, "export_fbx", json!({"path":old})).unwrap_err();
    assert_eq!(std::fs::read(&old).unwrap(), b"delivered");
}

#[test]
fn good_clips_of_every_kind_are_exported() {
    let mut fixed = made(human(), "Idle", 120, IDLE, idle_form("human", "none"));
    fixed.stacks[0].auto_fix.enabled = true;
    for (name, mut s) in [
        ("auto_fix", fixed),
        ("punch", made(human(), "Atk_Punch", 90, PUNCH, punch_form())),
        ("loop", made(human(), "Idle", 120, IDLE, idle_form("human", "none"))),
        ("beast", made(beast(), "Idle", 120, IDLE, idle_form("quadruped", "none"))),
        ("bite", made(beast(), "Atk_Bite", 90, BITE, bite_form())),
        ("armed", armed_idle()),
    ] {
        let dir = Scratch::new(name);
        passed(&mut s);
        for (tool, args, out) in exports(&dir.0) {
            call(&mut s, tool, args).unwrap_or_else(|e| panic!("{name} {tool}: {e}"));
            assert!(out.exists(), "{name} {tool}");
        }
    }
}

#[test]
fn an_attack_cannot_be_called_something_else() {
    for (action, kind) in [("dodge", "none"), ("gesture", "none"), ("hit", "none"), ("idle", "none"), ("walk", "none"), ("run", "none"), ("death", "none"), ("jump", "none"),
        ("dodge", "special"), ("gesture", "special"), ("gesture", "setup"), ("gesture", "ranged")] {
        for name in ["Atk_GrindSlam", "RetreatStab", "SlashFinisher", "공격_내려치기"] {
            let mut s = session(human(), name, 90, PUNCH);
            let e = call(&mut s, "submit_production_intent", json!({"purpose":"뒤로 물러나며 적을 밀어내는 동작","attack_type":kind,"loop":false,"reason":"직접 때리지 않는다고 주장하는 동작",
                "style":{"preset":"knight","action":action,"rig":"human","weapon":"none"}})).expect_err(name);
            assert!(e.contains("공격 이름"), "{name} {action} {kind}: {e}");
            assert!(s.stacks[0].motion_style.is_none() && s.stacks[0].production_intent.is_none());
        }
    }
    // Taking the word out of the name does not help either, nor does a copy.
    let gesture = json!({"purpose":"손을 앞으로 뻗어 인사를 건네는 몸짓","attack_type":"none","loop":false,
        "style":{"preset":"knight","action":"gesture","rig":"human","weapon":"none"}});
    let mut s = session(human(), "Atk_Punch", 90, PUNCH);
    call(&mut s, "rename_clip", json!({"index":0,"name":"Greeting"})).unwrap();
    assert!(call(&mut s, "submit_production_intent", gesture.clone()).unwrap_err().contains("Atk_Punch"));
    let mut s = session(human(), "Atk_Punch", 90, PUNCH);
    call(&mut s, "duplicate_clip", json!({"index":0,"name":"Greeting"})).unwrap();
    s.active_stack = Some(1);
    assert!(call(&mut s, "submit_production_intent", gesture).unwrap_err().contains("Atk_Punch"));
}

#[test]
fn honest_ranged_and_setup_attacks_pass_the_form() {
    let throw = json!([{"time_s":0.5,"type":"throw","bone":"hand_r","target":{"distance":5}}]);
    let shot = json!([{"time_s":0.5,"target":{"distance":5}}]);
    for (name, kind, gun, shots) in [("Atk_AimHold", "setup", false, Value::Null), ("Atk_Reload", "setup", true, Value::Null), ("Atk_FireReady", "setup", true, Value::Null),
        ("Atk_Volley", "ranged", true, shot), ("Atk_Throw", "ranged", false, throw), ("Atk_Summon", "special", false, Value::Null)] {
        let form = |reason: Option<&str>| {
            let mut f = json!({"purpose":"멀리 있는 적을 겨누며 다음 공격을 준비한다","attack_type":kind,"loop":false,
                "style":{"preset":"knight","action":"gesture","rig":"human","weapon":if gun { "right" } else { "none" }}});
            if let Some(r) = reason { f["reason"] = json!(r) }
            if !shots.is_null() { f["shots"] = shots.clone() }
            f
        };
        let mut s = session(human(), name, 120, IDLE);
        if gun { call(&mut s, "attach_prop", json!({"bone":"hand_r","builtin":"gun"})).unwrap(); }
        assert!(call(&mut s, "submit_production_intent", form(None)).unwrap_err().contains("reason"), "{name}");
        call(&mut s, "submit_production_intent", form(Some("몸으로 때리지 않고 멀리서 쏘는 공격이다"))).unwrap_or_else(|e| panic!("{name}: {e}"));
    }
}

#[test]
fn every_blow_and_shot_the_name_promises_is_declared() {
    let ask = |name: &str, change: &dyn Fn(&mut Value)| {
        let mut f = punch_form();
        change(&mut f);
        call(&mut session(human(), name, 90, PUNCH), "submit_production_intent", f)
    };
    assert!(ask("Atk_DoublePunch", &|_| ()).unwrap_err().contains("2번 때리는"));
    ask("Atk_DoublePunch", &|f| f["hits"] = json!([{"time_s":0.4,"min_speed_mps":2},{"time_s":0.9,"min_speed_mps":2}])).unwrap();
    assert!(ask("Atk_VolleyBayonet", &|_| ()).unwrap_err().contains("shots"));
    ask("Atk_VolleyBayonet", &|f| f["shots"] = json!([{"time_s":0.2,"type":"throw","bone":"hand_l","target":{"distance":5}}])).unwrap();
    for (key, value, word) in [("hits", json!([]), "hits"), ("hits", json!([{"time_s":0.47,"min_speed_mps":0.1}]), "min_speed_mps"),
        ("hits", json!([{"time_s":9.0,"min_speed_mps":2}]), "time_s"), ("purpose", json!("때림"), "purpose"), ("loop", json!(true), "loop")] {
        let e = ask("Atk_Punch", &|f| { f["style"]["loop_required"] = json!(false); f[key] = value.clone() }).unwrap_err();
        assert!(e.contains(word), "{key}: {e}");
    }
    // A target as big as a house is always hit.
    assert!(ask("Atk_Punch", &|f| f["style"]["target"] = json!({"distance":3,"radius":2.9})).unwrap_err().contains("target"));
    for key in ["purpose", "attack_type", "loop", "style"] {
        let e = ask("Atk_Punch", &|f| { f.as_object_mut().unwrap().remove(key); }).unwrap_err();
        assert!(e.contains(key), "{e}");
    }
    assert!(ask("Atk_Punch", &|f| f["force"] = json!(true)).unwrap_err().contains("force"));
}

#[test]
fn any_change_after_a_pass_needs_a_new_check() {
    type Change = (&'static str, fn(&mut AnimSession));
    let changes: &[Change] = &[
        ("one key", |s| key(s, &[("head", 60, [-1.1, 3., 0.])])),
        ("prop detached", |s| s.props.clear()),
        ("prop hidden", |s| s.props[0].visible = false),
        ("prop moved", |s| s.props[0].local_offset.translation.x += 0.001),
        ("prop socket", |s| s.props[0].socket_bone -= 1),
        ("marker", |s| { call(s, "add_marker", json!({"time":0.5,"name":"Step"})).unwrap(); }),
        ("layer", |s| { call(s, "add_layer", json!({"name":"fix"})).unwrap(); }),
        ("interpolation", |s| { call(s, "set_interpolation", json!({"mode":"step"})).unwrap(); }),
        ("speed", |s| { call(s, "retime_segments", json!({"segments":[{"start":0,"end":2,"speed":0.5}]})).unwrap(); }),
        ("auto fix", |s| s.stacks[0].auto_fix.enabled = !s.stacks[0].auto_fix.enabled),
        ("mesh", |s| s.model.as_mut().unwrap().primitives[0].vertices[0].position[0] += 0.001),
        ("skeleton", |s| s.model.as_mut().unwrap().skeleton.bones[1].rest_local.translation.y += 0.001),
        ("name", |s| { call(s, "rename_clip", json!({"index":0,"name":"Rest"})).unwrap(); }),
    ];
    let dir = Scratch::new("changed");
    let mut s = armed_idle();
    passed(&mut s);
    let (stacks, props, model) = (s.stacks.clone(), s.props.clone(), s.model.clone());
    for (what, change) in changes {
        change(&mut s);
        let e = call(&mut s, "export_fbx", json!({"path":dir.0.join("a.fbx")})).expect_err(what);
        assert!(e.contains("바뀌었습니다"), "{what}: {e}");
        assert!(dir.empty(), "{what}");
        (s.stacks, s.props, s.model, s.active_stack) = (stacks.clone(), props.clone(), model.clone(), Some(0));
    }
    // Moving the playhead or picking a bone is not an edit.
    (s.play_time, s.selected_bone) = (0.7, Some(3));
    call(&mut s, "export_fbx", json!({"path":dir.0.join("a.fbx")})).unwrap();
}

#[test]
fn bad_motion_is_refused_with_the_measurement_and_what_to_remake() {
    let failed = |name: &str, frames, keys: &[(&str, u32, [f32; 3])], form: Value, check: &str| {
        let dir = Scratch::new(check);
        let mut s = made(human(), name, frames, keys, form);
        let v = call(&mut s, "run_production_checks", json!({})).unwrap();
        assert_eq!(v["status"], "failed", "{check} {v:#}");
        let clip = &v["clips"][0];
        assert!(clip["failed"].as_array().unwrap().contains(&json!(check)), "{check}: {}", clip["failed"]);
        let e = call(&mut s, "export_fbx", json!({"path":dir.0.join("a.fbx")})).unwrap_err();
        assert!(e.contains(name) && e.contains("→") && e.contains("실측") && e.contains("다시 제작"), "{e}");
        assert!(dir.empty());
    };
    let mut far = punch_form();
    far["style"]["target"]["distance"] = json!(1.6);
    failed("Atk_Punch", 90, PUNCH, far, "hit_contact");
    let mut fast = punch_form();
    fast["hits"][0]["min_speed_mps"] = json!(20.);
    failed("Atk_Punch", 90, PUNCH, fast, "hit_contact");
    let mut late = punch_form();
    late["hits"][0]["time_s"] = json!(1.2);
    failed("Atk_Punch", 90, PUNCH, late, "hit_contact");
    let open: Vec<_> = IDLE.iter().filter(|k| k.1 != 120).copied().chain([("spine_02", 120, [14., 0., 0.])]).collect();
    failed("Idle", 120, &open, idle_form("human", "none"), "check_loop");
    // The knee folds forwards.
    let mut broken = IDLE.to_vec();
    broken.extend([("calf_l", 0, [-60., 0., 0.]), ("calf_l", 120, [-60., 0., 0.])]);
    failed("Idle", 120, &broken, idle_form("human", "none"), "check_body_limits");
}

#[test]
fn one_failing_clip_stops_the_whole_set() {
    let dir = Scratch::new("set");
    let mut s = made(human(), "Idle", 120, IDLE, idle_form("human", "none"));
    passed(&mut s);
    s.stacks.push(session(human(), "Atk_Punch", 90, PUNCH).stacks.remove(0));
    for (tool, args) in [("export_fbx", json!({"path":dir.0.join("a.fbx")})), ("export_glb", json!({"path":dir.0.join("a.glb"),"clips":[0, 1]})),
        ("batch_export", json!({"out_dir":dir.0.join("all"),"format":"glb"}))] {
        let e = call(&mut s, tool, args).unwrap_err();
        assert!(e.contains("Atk_Punch") && !e.contains("■ Idle"), "{e}");
        assert!(dir.empty(), "{tool}");
    }
    call(&mut s, "export_fbx", json!({"path":dir.0.join("a.fbx"),"clips":["Idle"]})).unwrap();
    // The file name must not claim an attack the intent denies.
    let e = call(&mut s, "export_fbx", json!({"path":dir.0.join("Atk_Slash.fbx"),"clips":["Idle"]})).unwrap_err();
    assert!(e.contains("파일 이름"), "{e}");
}

#[test]
fn a_verdict_written_into_the_project_is_ignored() {
    let mut s = made(human(), "Atk_Punch", 90, PUNCH, punch_form());
    let status = call(&mut s, "get_production_status", json!({})).unwrap();
    assert_eq!(status["clips"][0]["status"], "not_checked");
    let saved = s.stacks[0].production_intent.as_mut().unwrap();
    saved["status"] = json!("passed");
    saved["fingerprint"] = json!("0");
    let status = call(&mut s, "get_production_status", json!({})).unwrap();
    assert_eq!(status["clips"][0]["status"], "unverified");
    assert_eq!(status["clips"][0]["can_export"], false);
    call(&mut s, "export_bvh", json!({"path":std::env::temp_dir().join("animstudio_never.bvh")})).unwrap_err();
    // An intent pasted from another clip is read again against this one.
    let intent = s.stacks[0].production_intent.clone();
    let mut other = session(human(), "Atk_Slash", 90, PUNCH);
    other.stacks[0].production_intent = intent;
    let v = call(&mut other, "run_production_checks", json!({})).unwrap();
    assert_eq!(v["clips"][0]["failed"], json!(["submission", "intent"]));
    assert!(call(&mut s, "run_production_checks", json!({"min_score":1})).is_err());
}

/// Exports of every kind write nothing, and the last refusal is returned.
fn never_leaves(s: &mut AnimSession, name: &str) -> String {
    let dir = Scratch::new(name);
    let _ = call(s, "run_production_checks", json!({}));
    refused(s, &dir)
}
fn gesture_form(kind: &str, weapon: &str) -> Value {
    json!({"purpose":"뒤로 물러나 다음 공격을 준비하며 숨을 고른다","attack_type":kind,"loop":false,"reason":"직접 때리지 않는다고 주장하는 동작이다",
        "style":{"preset":"knight","action":"gesture","rig":"human","weapon":weapon}})
}

#[test]
fn an_attack_stays_an_attack_under_a_stage_name_or_as_special() {
    // Renamed to a stage of an attack, copied, or both.
    for steps in [&["rename_clip"][..], &["duplicate_clip"], &["duplicate_clip", "rename_clip"], &["rename_clip", "duplicate_clip"]] {
        let mut s = session(human(), "Atk_RetreatStab", 90, &[]);
        for (n, step) in steps.iter().enumerate() {
            call(&mut s, step, json!({"name":format!("Atk_Ready{}", if n > 0 { "_2" } else { "" })})).unwrap();
        }
        for kind in ["setup", "special", "ranged", "none"] {
            let e = call(&mut s, "submit_production_intent", gesture_form(kind, "none")).unwrap_err();
            // `none` already falls on the new name, which is an attack as well.
            assert!(e.contains("Atk_RetreatStab") || kind == "none" && e.contains("공격 이름"), "{steps:?} {kind}: {e}");
        }
        never_leaves(&mut s, "stage");
    }
    // The name was honest at first and the marker tells the truth.
    for name in ["Atk_Ready", "Flourish"] {
        for (marker, end) in [("WeaponTrace", Some(0.6)), ("몽타주 · WeaponTrace 2", None), ("Trace1Start", None), ("hit_window", Some(0.6))] {
            let mut s = session(human(), name, 90, &[]);
            s.stacks[0].markers = vec![anim_core::layer::Marker { time: 0.4, name: marker.into(), end_time: end }];
            for kind in ["setup", "special", "none"] {
                let e = call(&mut s, "submit_production_intent", gesture_form(kind, "none")).unwrap_err();
                assert!(e.contains("마커"), "{name} {marker} {kind}: {e}");
            }
        }
    }
    // Added after an honest form was accepted: the checks read it again.
    let mut s = made(human(), "Atk_Ready", 120, IDLE, gesture_form("setup", "none"));
    call(&mut s, "add_marker", json!({"time":0.5,"end_time":0.7,"name":"WeaponTrace"})).unwrap();
    let v = call(&mut s, "run_production_checks", json!({})).unwrap();
    assert!(v["clips"][0]["failed"].as_array().unwrap().contains(&json!("intent")), "{v:#}");
    // Two attacks joined under a harmless name are still attacks.
    let mut s = session(human(), "Atk_Slam", 90, PUNCH);
    call(&mut s, "duplicate_clip", json!({})).unwrap();
    call(&mut s, "stitch_clips", json!({"clip_a":0,"clip_b":1})).unwrap();
    call(&mut s, "rename_clip", json!({"name":"Greeting"})).unwrap();
    assert!(call(&mut s, "submit_production_intent", gesture_form("none", "none")).unwrap_err().contains("Atk_Slam"));
}

#[test]
fn a_summoned_spear_is_not_a_blow_but_a_held_one_is() {
    let ask = |name: &str, change: &dyn Fn(&mut Value)| {
        let mut s = session(human(), name, 120, &[]);
        let mut f = gesture_form("special", "none");
        change(&mut f);
        call(&mut s, "submit_production_intent", f).map(|_| s)
    };
    assert!(ask("Atk_BloodSpearGrand", &|_| ()).err().unwrap().contains("effect"));
    assert!(ask("Atk_BloodSpearGrand", &|f| f["effect"] = json!("magic")).err().unwrap().contains("effect"));
    // A word for the blow itself cannot be explained away.
    assert!(ask("Atk_SpearStab", &|f| f["effect"] = json!("ground")).err().unwrap().contains("직접 때리는"));
    assert!(ask("Atk_BloodSpearGrand", &|f| f["attack_type"] = json!("setup")).err().unwrap().contains("Spear"));
    let mut s = ask("Atk_BloodSpearGrand", &|f| f["effect"] = json!("ground")).unwrap_or_else(|e| panic!("{e}"));
    key(&mut s, IDLE);
    // The clip has to show when the spear appears.
    let v = call(&mut s, "run_production_checks", json!({})).unwrap();
    assert!(v.to_string().contains("GroundSpike"), "{v:#}");
    call(&mut s, "add_marker", json!({"time":1.33,"name":"몽타주 · GroundSpike"})).unwrap();
    let v = call(&mut s, "run_production_checks", json!({})).unwrap();
    assert_eq!(v["clips"][0]["checks"][1]["status"], "passed", "{v:#}");
}

#[test]
fn only_a_receipt_of_this_process_counts() {
    let good = || made(human(), "Atk_Punch", 90, PUNCH, punch_form());
    let mut s = good();
    passed(&mut s);
    // Everything a project file holds, with the accepted form and its number inside.
    let file = serde_json::to_value(&s.stacks[0]).unwrap();
    assert!(file.get("receipt").is_none());
    let mut opened = session(human(), "x", 90, &[]);
    opened.stacks[0] = serde_json::from_value(file).unwrap();
    assert_eq!(opened.stacks[0].production_intent, s.stacks[0].production_intent);
    let v = call(&mut opened, "run_production_checks", json!({})).unwrap();
    assert_eq!((v["status"].as_str(), v["clips"][0]["failed"][0].as_str()), (Some("unverified"), Some("submission")), "{v:#}");
    assert!(never_leaves(&mut opened, "opened").contains("접수한 기록이 없는"));
    // A form typed in by hand, claiming to be early.
    let mut typed = session(human(), "Atk_Punch", 90, PUNCH);
    call(&mut typed, "lock_motion_style", punch_form()["style"].clone()).unwrap();
    typed.stacks[0].production_intent = Some(json!({"id":"0","before_edit":true,"form":punch_form()}));
    assert!(never_leaves(&mut typed, "typed").contains("접수한 기록이 없는"));
    // The copy looks the same and is not the same clip. The original keeps its pass.
    call(&mut s, "duplicate_clip", json!({"name":"Atk_Punch"})).unwrap();
    assert!(refused(&mut s, &Scratch::new("copy")).contains("클립 1"));
    let status = call(&mut s, "get_production_status", json!({})).unwrap();
    assert_eq!(json!([status["clips"][0]["status"], status["clips"][1]["status"]]), json!(["passed", "unverified"]));
    // Going back to the state that passed is not a copy.
    s.active_stack = Some(0);
    call(&mut s, "add_layer", json!({"name":"try"})).unwrap();
    assert_eq!(call(&mut s, "get_production_status", json!({})).unwrap()["clips"][0]["status"], "not_checked");
    call(&mut s, "undo", json!({})).unwrap();
    assert_eq!(call(&mut s, "get_production_status", json!({})).unwrap()["clips"][0]["status"], "passed");
}

#[test]
fn a_finished_clip_cannot_be_given_an_intent_afterwards() {
    let mut s = session(human(), "Atk_Punch", 90, PUNCH);
    call(&mut s, "submit_production_intent", punch_form()).unwrap();
    // Things that move nothing do not make it.
    call(&mut s, "add_marker", json!({"time":0.47,"name":"초점"})).unwrap();
    call(&mut s, "add_layer", json!({"name":"empty"})).unwrap();
    call(&mut s, "rename_clip", json!({"name":"Atk_Punch_B"})).unwrap();
    let v = call(&mut s, "run_production_checks", json!({})).unwrap();
    assert_eq!(v["clips"][0]["failed"], json!(["submission"]), "{v:#}");
    assert!(never_leaves(&mut s, "late").contains("바뀌지 않았습니다"));
    // Reworked under the accepted intent it may leave.
    key(&mut s, &[("head", 40, [0., 3., 0.])]);
    passed(&mut s);
}

#[test]
fn a_clip_set_to_repeat_has_to_close() {
    let open = |angle: f32| -> Vec<(&'static str, u32, [f32; 3])> {
        IDLE.iter().filter(|k| k.1 != 120).copied().chain([("spine_02", 120, [angle, 0., 0.]), ("head", 120, [0.; 3])]).collect()
    };
    let mut once = idle_form("human", "none");
    (once["loop"], once["style"]["loop_required"], once["reason"]) = (json!(false), json!(false), json!("한 번만 재생한다고 주장하는 대기 동작이다"));
    let mut s = session(human(), "Idle", 120, &open(2.5));
    s.stacks[0].base.looping = true;
    assert!(call(&mut s, "submit_production_intent", once.clone()).unwrap_err().contains("반복 재생"));
    never_leaves(&mut s, "loop");
    // Accepted while it did not repeat, then switched on.
    let mut s = made(human(), "Idle", 120, &open(2.5), once);
    call(&mut s, "set_interpolation", json!({"looping":true})).unwrap();
    let v = call(&mut s, "run_production_checks", json!({})).unwrap();
    assert!(v["clips"][0]["failed"].as_array().unwrap().contains(&json!("intent")), "{v:#}");
    never_leaves(&mut s, "switched");
    for (angle, fine) in [(2.5, false), (0., true)] {
        let mut s = made(human(), "Idle", 120, &open(angle), idle_form("human", "none"));
        s.stacks[0].base.looping = true;
        let v = call(&mut s, "run_production_checks", json!({})).unwrap();
        let seam = v["clips"][0]["checks"].as_array().unwrap().iter().find(|c| c["check"] == "check_loop").unwrap();
        assert_eq!(seam["status"] == "passed", fine, "{seam:#}");
    }
}

#[test]
fn a_shot_a_blow_or_a_bone_cannot_be_left_out() {
    let ask = |name: &str, marks: &[(&str, f64)], gun: bool, form: Value| {
        let mut s = session(human(), name, 120, &[]);
        if gun { call(&mut s, "attach_prop", json!({"bone":"hand_r","builtin":"gun"})).unwrap(); }
        for (m, t) in marks { call(&mut s, "add_marker", json!({"time":t,"name":m})).unwrap(); }
        call(&mut s, "submit_production_intent", form)
    };
    let gun = |kind: &str| gesture_form(kind, "right");
    // The shot of a ranged attack, under every other name for it.
    assert!(ask("Atk_Fire", &[], true, gun("ranged")).unwrap_err().contains("shots"));
    for (name, kind) in [("Atk_Fire", "setup"), ("Atk_AimFire", "setup"), ("Atk_Fire", "special")] {
        assert!(ask(name, &[], true, gun(kind)).unwrap_err().contains("쏘는 공격 이름"), "{name} {kind}");
    }
    for kind in ["setup", "none", "special"] {
        let e = ask("Volley_Ready", &[("몽타주 · Throw", 0.05)], true, gun(kind)).unwrap_err();
        assert!(e.contains("발사·투척 마커"), "{kind}: {e}");
    }
    let with = |mut f: Value, shots: Value| { f["shots"] = shots; f };
    let post = json!({"distance":5});
    ask("Atk_Fire", &[("Fire", 0.5)], true, with(gun("ranged"), json!([{"time_s":0.5,"target":post}]))).unwrap();
    assert!(ask("Atk_Fire", &[("Fire", 0.5), ("Fire 2", 1.2)], true, with(gun("ranged"), json!([{"time_s":0.5,"target":post}]))).unwrap_err().contains("1.20초"));
    for shot in [json!({"time_s":0.5,"target":post,"type":"throw"}), json!({"time_s":0.5,"target":post,"type":"throw","bone":"NO_SUCH_BONE"}), json!({"time_s":0.5,"target":post,"type":"beam"})] {
        assert!(ask("Atk_Fire", &[], true, with(gun("ranged"), json!([shot]))).unwrap_err().contains("shots 1번"));
    }
    let bare = with(gesture_form("ranged", "none"), json!([{"time_s":0.5,"target":post}]));
    assert!(ask("Atk_Fire", &[], false, bare).unwrap_err().contains("쏠 무기"));
    assert!(ask("Atk_Punch", &[], false, gun("setup")).unwrap_err().contains("보이는 무기가 없습니다"));

    // The blows a name or the markers count, also under a stage name.
    let hits = |n: usize| {
        let mut f = punch_form();
        f["hits"] = (0..n).map(|i| json!({"time_s":0.15 + 0.2 * i as f64,"min_speed_mps":2.0})).collect();
        f
    };
    assert!(ask("Atk_TripleThrust_Ready", &[], false, hits(1)).unwrap_err().contains("3번"));
    assert!(ask("Atk_Combo8", &[], false, hits(3)).unwrap_err().contains("8번"));
    ask("Atk_Combo8", &[], false, hits(8)).unwrap();
    assert!(ask("Atk_Combo10", &[], false, hits(8)).unwrap_err().contains("10번"));
    let traces = [("WeaponTrace", 0.15), ("WeaponTrace 2", 0.75), ("WeaponTrace 3", 1.5)];
    assert!(ask("Atk_ComboSlash_Turn", &traces, false, hits(2)).unwrap_err().contains("타격 마커는 3개"));
    ask("Atk_ComboSlash_Turn", &traces, false, hits(8)).unwrap();

    // Parts that are not there.
    for (key, bone) in [("style", "NO_SUCH_BONE"), ("hits", "NO_SUCH_BONE"), ("hits", "prop_tip")] {
        let mut f = punch_form();
        if key == "style" { f["style"]["strike_bone"] = json!(bone) } else { f["hits"][0]["strike_bone"] = json!(bone) }
        assert!(ask("Atk_Punch", &[], false, f).unwrap_err().contains("없는 본"), "{key} {bone}");
    }
}

#[test]
fn an_accepted_form_can_only_ask_for_more() {
    let start = || {
        let mut s = session(human(), "Atk_Punch", 90, &[]);
        let mut f = punch_form();
        f["hits"] = json!([{"time_s":0.47,"min_speed_mps":4.0},{"time_s":0.9,"min_speed_mps":4.0}]);
        call(&mut s, "submit_production_intent", f.clone()).unwrap();
        (s, f)
    };
    type Change = fn(&mut Value);
    let weaker: [(&str, Change); 8] = [
        ("fewer", |f| { f["hits"].as_array_mut().unwrap().pop(); }),
        ("slower", |f| f["hits"][1]["min_speed_mps"] = json!(2.0)),
        ("moved", |f| f["hits"][0]["time_s"] = json!(0.55)),
        ("other part", |f| f["hits"][0]["strike_bone"] = json!("hand_l")),
        ("wider", |f| f["hits"][0]["target"] = json!({"distance":0.7,"angle":0,"height":[1.1,1.6],"radius":0.5})),
        ("nearer", |f| f["hits"][0]["target"] = json!({"distance":0.4,"angle":0,"height":[1.1,1.6],"radius":0.2})),
        ("other style", |f| f["style"]["target"]["radius"] = json!(0.5)),
        ("other kind", |f| { f["hits"][0]["type"] = json!("thrust"); f["hits"][0]["min_speed_mps"] = json!(5.0) }),
    ];
    for undone in [false, true] {
        for (what, change) in weaker {
            let (mut s, mut f) = start();
            if undone {
                call(&mut s, "undo", json!({})).unwrap();
                assert!(s.stacks[0].production_intent.is_none());
            }
            change(&mut f);
            f["change_reason"] = json!("더 쉽게 통과하려고 조건을 바꾼다고 적는다");
            let e = call(&mut s, "submit_production_intent", f).expect_err(what);
            assert!(e.contains("낮추거나 바꿨습니다") || e.contains("이미 잠긴"), "{what} {undone}: {e}");
        }
        // The same again is fine. More of it needs a word on why.
        let (mut s, mut f) = start();
        if undone { call(&mut s, "undo", json!({})).unwrap(); }
        call(&mut s, "submit_production_intent", f.clone()).unwrap();
        f["hits"][1]["min_speed_mps"] = json!(5.0);
        assert!(call(&mut s, "submit_production_intent", f.clone()).unwrap_err().contains("change_reason"));
        f["change_reason"] = json!("두 번째 주먹이 더 세게 보여야 한다");
        call(&mut s, "submit_production_intent", f).unwrap();
        let log: Vec<_> = s.stacks[0].lock_history.iter().filter(|e| e["event"] == "intent").collect();
        assert_eq!(log.len(), 3);
        assert!(log[2]["previous"] == log[1]["id"] && log[2]["hit_ids"].as_array().unwrap().len() == 2 && log[2]["change_reason"].is_string() && log[0]["form"]["hits"].is_array());
    }
    // A person at the window may still ask for less.
    let (mut s, mut f) = start();
    s.stacks[0].release_intent();
    f["hits"].as_array_mut().unwrap().pop();
    call(&mut s, "submit_production_intent", f).unwrap();
}

#[test]
fn whole_numbers_in_a_form_match_the_lock_they_made() {
    let mut s = session(human(), "Atk_Slash", 90, &[]);
    call(&mut s, "attach_prop", json!({"bone":"hand_r","builtin":"sword"})).unwrap();
    let form = json!({"purpose":"앞에 선 적의 가슴을 오른손 검으로 벤다","attack_type":"slash","loop":false,"hits":[{"time_s":0.467}],
        "style":{"preset":"knight","action":"slash","rig":"human","weapon":"right","min_speed_mps":8,"target":{"distance":1,"radius":0.3,"height":[1,2]}}});
    call(&mut s, "submit_production_intent", form.clone()).unwrap();
    // The same form once more asks for nothing else.
    call(&mut s, "submit_production_intent", form).unwrap();
    key(&mut s, PUNCH);
    let v = call(&mut s, "run_production_checks", json!({})).unwrap();
    let rows = v["clips"][0]["checks"].as_array().unwrap();
    let state = |check: &str| rows.iter().find(|r| r["check"] == check).map(|r| r["status"].clone());
    assert_eq!((state("intent"), state("submission")), (Some(json!("passed")), Some(json!("passed"))), "{v:#}");
    assert!(state("score_motion").is_some() && state("finalize_slash").is_some(), "{v:#}");
}

#[test]
fn one_blow_or_shot_never_answers_for_two_markers() {
    let ask = |name: &str, marks: &[(&str, f64, f64)], form: Value| {
        let mut s = session(human(), name, 90, &[]);
        if form["style"]["weapon"] == "right" { call(&mut s, "attach_prop", json!({"bone":"hand_r","builtin":"gun"})).unwrap(); }
        for (m, from, until) in marks {
            let mut mark = json!({"time":from,"name":m});
            if until > from { mark["end_time"] = json!(until); }
            call(&mut s, "add_marker", mark).unwrap();
        }
        call(&mut s, "submit_production_intent", form)
    };
    let hits = |times: &[f64]| { let mut f = punch_form(); f["hits"] = times.iter().map(|t| json!({"time_s":t,"min_speed_mps":2.0})).collect(); f };
    // Three windows that all reach the same moment once the slack is added.
    let traces = [("WeaponTrace", 0.39, 0.68), ("WeaponTrace 2", 0.70, 0.71), ("WeaponTrace 3", 0.82, 0.85)];
    for few in [&[0.767][..], &[0.5, 0.767]] {
        assert!(ask("Atk_PoleStab", &traces, hits(few)).unwrap_err().contains("타격 마커는 3개"));
    }
    ask("Atk_PoleStab", &traces, hits(&[0.45, 0.7, 0.92])).unwrap();
    // A long window around a short one: each still finds its own, whichever comes first.
    ask("Atk_PoleStab", &[("WeaponTrace", 0.2, 1.2), ("WeaponTrace 2", 0.5, 0.52)], hits(&[0.5, 0.9])).unwrap();
    // The same event under two names is one. Numbered hits count like traces, and only once inside one.
    ask("Atk_PoleStab", &[("WeaponTrace", 0.4, 0.6), ("HitStart", 0.41, 0.6), ("Hit_1", 0.45, 0.5)], hits(&[0.47])).unwrap();
    assert!(ask("Atk_PoleStab", &[("WeaponTrace", 0.4, 0.6), ("Hit_1", 0.45, 0.5), ("Hit_2", 0.55, 0.6)], hits(&[0.47])).unwrap_err().contains("타격 마커는 2개"));
    assert!(ask("Atk_CleaverFrenzy", &[("Hit_1", 0.3, 0.4), ("Hit_2", 0.6, 0.7), ("3타", 0.9, 1.0)], hits(&[0.35])).unwrap_err().contains("타격 마커는 3개"));

    let shots = |times: &[f64]| { let mut f = gesture_form("ranged", "right"); f["shots"] = times.iter().map(|t| json!({"time_s":t,"target":{"distance":5}})).collect(); f };
    let fires = [("Fire", 0.010, 0.), ("Throw", 0.05033, 0.), ("Fire", 0.148, 0.)];
    // Neither one shot, nor the same one written three times, nor times that belong to no marker.
    for bad in [&[0.05033][..], &[0.05033, 0.05033, 0.05033], &[0.03, 0.05033, 0.09]] {
        assert!(ask("Atk_Fire", &fires, shots(bad)).unwrap_err().contains("shots:"), "{bad:?}");
    }
    ask("Atk_Fire", &fires, shots(&[0.010, 0.05033, 0.148])).unwrap();
    ask("Atk_Fire", &[("Fire", 0.05, 0.), ("Release", 0.055, 0.)], shots(&[0.05033])).unwrap();

    // A marker that turns up after the pass needs a check of its own.
    let mut s = made(human(), "Atk_Punch", 90, PUNCH, punch_form());
    call(&mut s, "add_marker", json!({"time":0.42,"end_time":0.52,"name":"WeaponTrace"})).unwrap();
    let v = call(&mut s, "run_production_checks", json!({})).unwrap();
    let row = v["clips"][0]["checks"].as_array().unwrap().iter().find(|r| r["check"] == "events").unwrap().clone();
    assert_eq!((v["status"].as_str(), row["status"].as_str(), row["measured"]["hits_measured"].as_u64()), (Some("passed"), Some("passed"), Some(1)), "{v:#}");
    call(&mut s, "add_marker", json!({"time":0.54,"end_time":0.56,"name":"WeaponTrace 2"})).unwrap();
    assert!(never_leaves(&mut s, "marker").contains("타격 마커는 2개"));
}

#[test]
fn an_undo_does_not_take_back_what_was_added_to_the_form() {
    let mut s = made(human(), "Atk_Punch", 90, PUNCH, punch_form());
    passed(&mut s);
    let mut more = punch_form();
    more["hits"].as_array_mut().unwrap().push(json!({"time_s":1.0,"min_speed_mps":2.0}));
    more["change_reason"] = json!("두 번째 주먹까지 맞아야 하는 공격이다");
    call(&mut s, "submit_production_intent", more).unwrap();
    key(&mut s, &[("head", 40, [0., 3., 0.])]);
    assert_ne!(call(&mut s, "run_production_checks", json!({})).unwrap()["status"], "passed");
    call(&mut s, "undo", json!({})).unwrap();
    assert_eq!(s.stacks[0].production_intent.as_ref().unwrap()["form"]["hits"].as_array().unwrap().len(), 1);
    // The form with one blow is back, with its receipt and its old pass. None of it counts, before or after a new check.
    let dir = Scratch::new("undone");
    assert_eq!(call(&mut s, "get_production_status", json!({})).unwrap()["clips"][0]["status"], "unverified");
    assert!(refused(&mut s, &dir).contains("약해졌습니다"));
    let v = call(&mut s, "run_production_checks", json!({})).unwrap();
    assert_eq!((v["status"].as_str(), &v["clips"][0]["failed"]), (Some("unverified"), &json!(["accepted"])), "{v:#}");
    assert!(refused(&mut s, &dir).contains("약해졌습니다"));
    // A person may take it back.
    s.stacks[0].release_intent();
    passed(&mut s);
}

#[test]
fn a_key_that_changes_nothing_does_not_make_a_clip() {
    let status = |s: &mut AnimSession| call(s, "run_production_checks", json!({})).unwrap()["clips"][0]["failed"].clone();
    let late = |model| { let mut s = session(model, "Atk_Punch", 90, PUNCH); call(&mut s, "submit_production_intent", punch_form()).unwrap(); s };
    let mut s = late(human());
    for w in [0., 1.] {
        assert!(call(&mut s, "set_morph", json!({"morph":"NO_SUCH_MORPH","weight":w,"time":0.4})).unwrap_err().contains("없는 표정"));
        assert!(call(&mut s, "set_morph", json!({"weights":{"NO_SUCH_MORPH":w},"time":0.4})).unwrap_err().contains("없는 표정"));
    }
    assert!(s.stacks[0].morph_tracks.is_empty());
    // Written past the tool, by a file or another program.
    s.stacks[0].morph_tracks.insert("NO_SUCH_MORPH".into(), vec![(0., 0.), (0.4, 1.)]);
    assert_eq!(status(&mut s), json!(["submission"]));
    // Keys that hold the pose, and a tail that stands still.
    let rest = s.model.as_ref().unwrap().skeleton.clone();
    let toe = rest.find_bone_by_name("ball_l").or_else(|| rest.find_bone_by_name("foot_l")).unwrap();
    s.stacks[0].base.set_bone_key(toe, 0.4, rest.bones[toe].rest_local, 1e-4);
    s.stacks[0].base.duration += 0.5;
    assert_eq!(status(&mut s), json!(["submission"]));
    assert!(never_leaves(&mut s, "dummy").contains("바뀌지 않았습니다"));

    // A face the model has: a zero is nothing, a smile is an edit.
    let mut face = human();
    let n = face.primitives[0].vertices.len();
    face.primitives[0].morph_targets.push(anim_core::MorphTarget { name: "smile".into(), position_deltas: vec![[0., 0.001, 0.]; n], normal_deltas: vec![] });
    let mut s = late(face);
    call(&mut s, "set_morph", json!({"morph":"smile","weight":0.0,"time":0.4})).unwrap();
    assert_eq!(status(&mut s), json!(["submission"]));
    call(&mut s, "set_morph", json!({"morph":"smile","weight":0.6,"time":0.8})).unwrap();
    assert_eq!(status(&mut s), json!([]));
}

/// A finished clip whose intent comes late, with one sword held more than once, as only a project file or the editor
/// can have it: how far each stands aside in mm, and whether it shows.
fn twins(layout: &[(f32, bool)]) -> AnimSession {
    let mut s = session(human(), "Idle", 120, IDLE);
    call(&mut s, "attach_prop", json!({"bone":"hand_r","builtin":"sword"})).unwrap();
    let sword = s.props[0].clone();
    s.props = layout.iter().map(|&(mm, visible)| {
        let mut p = sword.clone();
        p.local_offset.translation.x += mm / 1000.;
        p.visible = visible;
        p
    }).collect();
    call(&mut s, "submit_production_intent", idle_form("human", "right")).unwrap();
    s
}
/// Moves prop `i` aside by `mm`, through the tool, for the whole clip or by a key at one time.
fn aside(s: &mut AnimSession, i: usize, mm: f32, time: Option<f64>) {
    let mut to = s.props[i].local_offset.translation;
    to.x += mm / 1000.;
    call(s, "set_prop_transform", json!({"index":i,"translation":to.to_array(),"time":time})).unwrap();
}
const HIDDEN_FIRST: &[(f32, bool)] = &[(2., false), (0., true)];
const BOTH_SHOWN: &[(f32, bool)] = &[(0., true), (2., true)];

#[test]
fn the_same_prop_twice_is_not_an_edit() {
    for (n, layout) in [HIDDEN_FIRST, BOTH_SHOWN, &[(0., true), (2., false)], &[(2., true), (0., false)], &[(2., true), (0., true)],
        &[(0., false), (0., true)], &[(0., true), (0., false)], &[(0., true), (0., true)], &[(2., false), (0., true), (5., false)]].into_iter().enumerate() {
        let mut s = twins(layout);
        let v = call(&mut s, "run_production_checks", json!({})).unwrap();
        assert_eq!(v["clips"][0]["failed"], json!(["submission"]), "{layout:?} {v:#}");
        assert!(never_leaves(&mut s, &format!("twins{n}")).contains("바뀌지 않았습니다"), "{layout:?}");
        assert_eq!(s.props.len(), layout.len(), "no prop is thrown away");
    }
}

#[test]
fn the_same_props_where_one_of_them_stood_are_not_an_edit() {
    type Change = (&'static str, &'static [(f32, bool)], fn(&mut AnimSession));
    let changes: &[Change] = &[
        ("hidden one shown", HIDDEN_FIRST, |s| s.props[0].visible = true),
        ("hidden one moved", HIDDEN_FIRST, |s| aside(s, 0, 5., None)),
        ("one hidden", BOTH_SHOWN, |s| s.props[0].visible = false),
        ("first taken off", BOTH_SHOWN, |s| drop(call(s, "detach_prop", json!({"index":0})).unwrap())),
        ("second taken off", BOTH_SHOWN, |s| drop(call(s, "detach_prop", json!({"index":1})).unwrap())),
        ("listed the other way", BOTH_SHOWN, |s| s.props.swap(0, 1)),
        ("places traded", BOTH_SHOWN, |s| { aside(s, 0, 2., None); aside(s, 1, -2., None) }),
        ("keys where they stand", BOTH_SHOWN, |s| { aside(s, 0, 0., Some(0.5)); aside(s, 1, 0., Some(0.5)) }),
        ("moved and undone", BOTH_SHOWN, |s| { aside(s, 1, 5., None); call(s, "undo", json!({})).unwrap(); }),
        // It may be the other one that stands there now.
        ("onto the hidden one", HIDDEN_FIRST, |s| aside(s, 1, 2., None)),
        ("onto the other one", BOTH_SHOWN, |s| aside(s, 0, 2., None)),
        ("first taken off, second in its place", BOTH_SHOWN, |s| { call(s, "detach_prop", json!({"index":0})).unwrap(); aside(s, 0, -2., None) }),
        // Attached again it is the hidden one that lands on the shown one: nothing new can be seen.
        ("attached again", HIDDEN_FIRST, |s| drop(call(s, "attach_prop", json!({"bone":"hand_r","builtin":"sword"})).unwrap())),
        ("one hidden one onto another, which is then shown", &[(2., false), (5., false), (0., true)], |s| { aside(s, 1, -3., None); s.props[0].visible = true }),
    ];
    for (name, layout, change) in changes {
        let mut s = twins(layout);
        change(&mut s);
        let v = call(&mut s, "run_production_checks", json!({})).unwrap();
        assert_eq!(v["clips"][0]["failed"], json!(["submission"]), "{name} {v:#}");
    }
}

#[test]
fn a_real_edit_next_to_the_same_prop_twice_is_exported() {
    type Change = (&'static str, &'static [(f32, bool)], fn(&mut AnimSession));
    let changes: &[Change] = &[
        ("bone, first hidden", HIDDEN_FIRST, |s| key(s, &[("head", 60, [-1., 3.5, 0.])])),
        ("bone, both shown", BOTH_SHOWN, |s| key(s, &[("head", 60, [-1., 3.5, 0.])])),
        ("prop, first hidden", HIDDEN_FIRST, |s| aside(s, 1, 5., None)),
        ("prop, both shown", BOTH_SHOWN, |s| aside(s, 1, 5., None)),
        ("one of two in one place", &[(0., true), (0., true)], |s| aside(s, 0, 5., None)),
        ("for a moment only", BOTH_SHOWN, |s| { aside(s, 1, 0., Some(0.)); aside(s, 1, 5., Some(1.)); aside(s, 1, 0., Some(2.)) }),
    ];
    for (n, (name, layout, change)) in changes.iter().enumerate() {
        let mut s = twins(layout);
        change(&mut s);
        let v = call(&mut s, "run_production_checks", json!({})).unwrap();
        assert_eq!((&v["status"], &v["clips"][0]["failed"]), (&json!("passed"), &json!([])), "{name} {v:#}");
        let dir = Scratch::new(&format!("edited_twins{n}"));
        for (tool, args, out) in exports(&dir.0) {
            call(&mut s, tool, args).unwrap_or_else(|e| panic!("{name} {tool}: {e}"));
            assert!(out.exists(), "{name} {tool}");
        }
        assert_eq!(s.props.len(), layout.len(), "{name}");
    }
}

#[test]
fn a_batch_template_cannot_leave_its_folder() {
    let dir = Scratch::new("template");
    let mut s = made(human(), "Idle", 120, IDLE, idle_form("human", "none"));
    passed(&mut s);
    let first = dir.0.join("first.bvh");
    std::fs::write(&first, b"old").unwrap();
    for template in [dir.0.join("first").display().to_string(), "../first".into(), "deep/first".into(), "deep\\first".into()] {
        let e = call(&mut s, "batch_export", json!({"out_dir":dir.0.join("set"),"format":"bvh","template":template})).unwrap_err();
        assert!(e.contains("template"), "{template}: {e}");
        assert_eq!((std::fs::read(&first).unwrap().as_slice(), std::fs::read_dir(&dir.0).unwrap().count()), (&b"old"[..], 1), "{template}");
    }
    call(&mut s, "batch_export", json!({"out_dir":dir.0.join("set"),"format":"bvh","template":"first"})).unwrap();
    assert!(dir.0.join("set/first.bvh").exists() && std::fs::read(&first).unwrap() == b"old");
}
