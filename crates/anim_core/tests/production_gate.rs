//! Nothing an automated caller exports may leave without an intent and a full pass.
#[path = "common/production_fixture.rs"]
mod fixture;
use anim_core::AnimSession;
use anim_core::skeleton::Transform;
use fixture::*;
use glam::{Quat, Vec3};
use serde_json::{json, Value};

#[track_caller]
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
        let submitted = call(&mut s, "submit_production_intent", form(Some("몸으로 때리지 않고 멀리서 쏘는 공격이다"))).unwrap_or_else(|e| panic!("{name}: {e}"));
        let width = &submitted["locked"]["rules"]["width"];
        assert_eq!(width["ideal"], if kind == "setup" { json!([110.,225.]) } else { json!([120.,300.]) });
    }
}

#[test]
fn policy_eight_stance_is_verified_but_not_used_for_scoring() {
    let mut s = made(human(), "Idle", 120, IDLE, idle_form("human", "none"));
    let before = call(&mut s, "validate_motion", json!({})).unwrap();
    let width = &mut s.stacks[0].motion_style.as_mut().unwrap()["rules"]["width"];
    for (band, lo, hi) in [("ideal",60.,100.), ("allowed",48.,112.), ("warning",36.,124.), ("limit",24.,136.)] {
        width[band] = json!([lo, hi]);
    }
    let after = call(&mut s, "validate_motion", json!({})).unwrap();
    assert!(after["style_results"]["width"]["score"].is_number());
    assert_eq!(before["style_results"]["width"], after["style_results"]["width"]);
    s.stacks[0].motion_style.as_mut().unwrap()["rules"]["width"]["limit"][1] = json!(137.);
    let corrupt = call(&mut s, "validate_motion", json!({})).unwrap();
    assert_eq!(corrupt["status"], "unverified");
}

#[test]
fn named_and_legacy_walk_cannot_bypass_side_steps() {
    let mut form = idle_form("human", "none");
    form["style"]["action"] = json!("walk");
    form["style"]["ground_speed_mps"] = json!(0.);
    let mut fresh = session(human(), "Walk_Right", 120, &[]);
    assert!(call(&mut fresh, "submit_production_intent", form.clone()).unwrap_err().contains("side_step"));
    let mut old = made(human(), "Walk_Fwd", 120, IDLE, form);
    old.stacks[0].base.name = "Walk_Left".into();
    let report = call(&mut old, "finalize_motion", json!({})).unwrap();
    assert!(report["issues"].as_array().unwrap().iter().any(|i|i["code"]=="cross" && i["blocking"]==true));
    assert!(report["style_results"]["width"].is_null());
}

#[test]
fn all_normal_sized_side_steps_require_a_crossing() {
    for preset in ["noble", "duelist", "courtier", "civilian", "knight", "assassin", "berserker", "golem"] {
        let mut form = idle_form("human", "none");
        form["style"]["preset"] = json!(preset);
        form["style"]["action"] = json!("side_step");
        form["style"]["ground_speed_mps"] = json!(0.);
        let mut s = made(human(), "Walk_Left", 120, IDLE, form);
        let v = call(&mut s, "validate_motion", json!({})).unwrap();
        let issues = v["issues"].as_array().unwrap();
        let blocked = |code| issues.iter().any(|i| i["code"] == code && i["severity"] == "P1");
        assert!(blocked("cross"), "{preset} {issues:?}");
        assert!(blocked("steps"), "a stationary clip must still fail: {preset}");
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
    let derived = ask("Atk_Punch",&|f|{f.as_object_mut().unwrap().remove("attack_type");}).unwrap();
    assert_eq!(derived["intent"]["form"]["attack_type"],"strike");
    for key in ["purpose", "loop", "style"] {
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
            s.stacks[0].markers = vec![anim_core::layer::Marker { auto_draft: false, time: 0.4, name: marker.into(), end_time: end }];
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
fn a_legless_body_cannot_be_submitted_as_moving_parts() {
    for flag in ["accessory_only", "additive"] {
        let mut s = session(plant(), "Atk_ShortBow", 90, &[]);
        let mut f = valve_form("special", &["stem_01", "stem_02"], 5.);
        f["style"]["rig"] = json!("nonhuman");
        f.as_object_mut().unwrap().remove("accessory_only");
        f[flag] = json!(true);
        let err = call(&mut s, "submit_production_intent", f).unwrap_err();
        assert!(err.contains("accessory_only") && err.contains("nonhuman"), "{err}");
        key(&mut s, &[("stem_01", 48, [25., 0., 0.]), ("stem_02", 48, [20., 0., 0.])]);
        call(&mut s, "add_marker", json!({"time":0.8,"name":"GroundSpike"})).unwrap();
        never_leaves(&mut s, "legless_parts");
    }
}

#[test]
fn special_effects_cannot_cover_up_direct_blows() {
    let mut form = gesture_form("special", "none");
    form["effect"] = json!("ground");
    for name in ["Atk_Maul", "Atk_Pummel"] {
        let mut s = session(human(), name, 120, &[]);
        assert!(call(&mut s, "submit_production_intent", form.clone()).unwrap_err().contains("직접 때리는"));
    }
    for name in ["Atk_BloodSpearGrand", "Atk_FurnaceBreath", "Atk_ChimneyCinders", "Atk_BoilerBurst"] {
        let mut s = made(human(), name, 60, CHARGE, form.clone());
        call(&mut s, "add_marker", json!({"time":0.8,"name":"GroundSpike"})).unwrap();
        passed(&mut s);
        call(&mut s, "add_marker", json!({"time":0.8,"name":"Hit_1"})).unwrap();
        assert!(never_leaves(&mut s, "special_blow").contains("타격 마커"));
    }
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
    mark(&mut s, 0.47);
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
    let late = |model| { let mut s = session(model, "Atk_Punch", 90, PUNCH); call(&mut s, "submit_production_intent", punch_form()).unwrap(); mark(&mut s, 0.47); s };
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

fn check_row(s: &mut AnimSession, check: &str) -> (Value, Value) {
    let v = call(s, "run_production_checks", json!({})).unwrap();
    let row = v["clips"][0]["checks"].as_array().unwrap().iter().find(|r| r["check"] == check).unwrap_or_else(|| panic!("{check} {v:#}")).clone();
    (v["clips"][0].clone(), row)
}
fn failed(s: &mut AnimSession) -> Vec<String> {
    let v = call(s, "run_production_checks", json!({})).unwrap();
    v["clips"][0]["failed"].as_array().unwrap().iter().map(|c| c.as_str().unwrap().to_string()).collect()
}

#[test]
fn markers_of_one_name_live_side_by_side() {
    let mut s = session(human(), "Atk_Punch", 90, &[]);
    let names = |s: &AnimSession| s.stacks[0].markers.iter().map(|m| (m.name.clone(), (m.time * 100.).round() as i32, m.end_time.map(|t| (t * 100.).round() as i32))).collect::<Vec<_>>();
    call(&mut s, "add_marker", json!({"markers":[{"time":0.42,"end_time":0.52,"name":"WeaponTrace"},{"time":0.95,"end_time":1.05,"name":"WeaponTrace"}]})).unwrap();
    call(&mut s, "add_marker", json!({"time":0.7,"name":"WeaponTrace"})).unwrap();
    let w = "WeaponTrace".to_string();
    assert_eq!(names(&s), [(w.clone(), 42, Some(52)), (w.clone(), 70, None), (w.clone(), 95, Some(105))]);
    // Run again it stays the same, and a new end replaces the old one.
    call(&mut s, "add_marker", json!({"time":0.42,"end_time":0.6,"name":"WeaponTrace"})).unwrap();
    assert_eq!(names(&s)[0], (w.clone(), 42, Some(60)));
    assert_eq!(names(&s).len(), 3);
    call(&mut s, "undo", json!({})).unwrap();
    assert_eq!(names(&s)[0].2, Some(52));
    // Moving one is asked for.
    call(&mut s, "add_marker", json!({"time":0.5,"name":"WeaponTrace","replace":true})).unwrap();
    assert_eq!(names(&s), [(w, 50, None)]);
    // Neither one shows in a saved project as less than it was.
    let back: anim_core::LayerStack = serde_json::from_value(serde_json::to_value(&s.stacks[0]).unwrap()).unwrap();
    assert_eq!(back.markers.len(), 1);
}

#[test]
fn a_blow_without_a_marker_of_its_own_never_passes() {
    let mut f = punch_form();
    f["hits"].as_array_mut().unwrap().push(json!({"time_s":1.0,"min_speed_mps":2.0}));
    let mut s = session(human(), "Atk_DoublePunch", 90, &[]);
    call(&mut s, "submit_production_intent", f).unwrap();
    // The second punch is the first one again.
    let again: Vec<_> = PUNCH.iter().map(|&(b, f, r)| (b, if f == 80 { 90 } else { f }, r)).chain(PUNCH.iter().filter(|k| matches!(k.1, 20 | 30 | 36)).map(|&(b, f, r)| (b, f + 32, r))).collect();
    key(&mut s, &again);
    for (marks, state) in [(0, "unverified"), (1, "unverified"), (2, "passed")] {
        if marks > 0 { mark(&mut s, [0.47, 1.0][marks - 1]); }
        let (clip, row) = check_row(&mut s, "events");
        assert_eq!((row["status"].as_str(), row["measured"]["hit_markers"].as_u64(), row["measured"]["hits"].as_u64()), (Some(state), Some(marks as u64), Some(2)), "{row:#}");
        if marks < 2 {
            assert_ne!(clip["status"], "passed");
            never_leaves(&mut s, "no_marker");
        }
    }
    // One blow with no marker at all is no better.
    let mut s = made(human(), "Atk_Punch", 90, PUNCH, punch_form());
    s.stacks[0].markers.clear();
    assert_eq!(failed(&mut s), ["events"]);
    mark(&mut s, 0.47);
    passed(&mut s);
}

#[test]
fn a_clip_accepted_as_a_loop_is_one_and_stays_one() {
    let mut s = session(human(), "Idle", 120, &[]);
    assert!(!s.stacks[0].base.looping);
    call(&mut s, "submit_production_intent", idle_form("human", "none")).unwrap();
    assert!(s.stacks[0].base.looping);
    call(&mut s, "undo", json!({})).unwrap();
    assert!(!s.stacks[0].base.looping && s.stacks[0].production_intent.is_none());
    call(&mut s, "redo", json!({})).unwrap();
    assert!(s.stacks[0].base.looping);
    // The mark is no motion: a clip that was finished before is still late.
    let mut late = session(human(), "Idle", 120, IDLE);
    call(&mut late, "submit_production_intent", idle_form("human", "none")).unwrap();
    assert_eq!(failed(&mut late), ["submission"]);

    key(&mut s, IDLE);
    passed(&mut s);
    // What a project file holds of it.
    assert_eq!(serde_json::to_value(&s.stacks[0]).unwrap()["base"]["looping"], true);
    // Switched off afterwards it is not what was accepted.
    call(&mut s, "set_interpolation", json!({"looping":false})).unwrap();
    assert!(never_leaves(&mut s, "unlooped").contains("반복 재생이 꺼져"));
    call(&mut s, "set_interpolation", json!({"looping":true})).unwrap();
    passed(&mut s);
    // The other way round stays blocked.
    let mut once = made(human(), "Atk_Punch", 90, PUNCH, punch_form());
    assert!(!once.stacks[0].base.looping);
    once.stacks[0].base.looping = true;
    assert!(never_leaves(&mut once, "looped").contains("반복 재생으로 설정"));
}

const POT_SWAY: &[(&str, u32, [f32; 3])] = &[
    ("pot", 0, [0.; 3]), ("pot", 60, [0., 6., 0.]), ("pot", 120, [0.; 3]),
    ("stem_01", 0, [0.; 3]), ("stem_01", 40, [0., 0., 8.]), ("stem_01", 85, [0., 0., -7.]), ("stem_01", 120, [0.; 3]),
    ("bloom", 0, [0.; 3]), ("bloom", 50, [6., 0., 5.]), ("bloom", 90, [-3., 0., -5.]), ("bloom", 120, [0.; 3]),
];
/// The stem leans back and whips the bloom forwards over the rim.
const POT_LASH: &[(&str, u32, [f32; 3])] = &[
    ("stem_01", 0, [0.; 3]), ("stem_01", 24, [-25., 0., 0.]), ("stem_01", 36, [50., 0., 0.]), ("stem_01", 42, [54., 0., 0.]), ("stem_01", 90, [0.; 3]),
    ("stem_02", 0, [0.; 3]), ("stem_02", 26, [-15., 0., 0.]), ("stem_02", 37, [25., 0., 0.]), ("stem_02", 43, [27., 0., 0.]), ("stem_02", 90, [0.; 3]),
];
fn lash_form() -> Value {
    json!({"purpose":"가까이 온 침입자를 꽃봉오리로 앞으로 후려친다","attack_type":"strike","loop":false,"hits":[{"time_s":0.55,"min_speed_mps":2.0}],
        "style":{"preset":"beast","action":"strike","rig":"nonhuman","weapon":"none","strike_bone":"bloom","target":{"distance":1.0,"angle":0,"height":[0.4,1.6],"radius":0.3}}})
}

#[test]
fn a_creature_without_legs_is_checked_without_its_feet() {
    let mut s = made(plant(), "Idle", 120, POT_SWAY, idle_form("nonhuman", "none"));
    let (_, feet) = check_row(&mut s, "support");
    assert_eq!(feet["status"], "not_applicable");
    let v = call(&mut s, "run_production_checks", json!({})).unwrap();
    assert_eq!(v["status"], "passed", "{:#}", v["clips"][0]["checks"]);
    for check in ["floor_contact", "check_loop", "review_motion", "analyze_dynamics"] {
        assert_eq!(check_row(&mut s, check).1["status"], "passed", "{check}");
    }
    // Every bone counts as a joint. This one is on no limb.
    key(&mut s, &[("bloom", 50, [6., 0., 5.]), ("bloom", 51, [6., 0., 70.]), ("bloom", 52, [6., 0., 5.])]);
    let (_, spin) = check_row(&mut s, "review_motion");
    assert_eq!(spin["status"], "failed", "{spin:#}");
    assert!(spin["problems"][0]["message"].as_str().unwrap().contains("bloom"));
    never_leaves(&mut s, "spin");
    // A millimetre under the floor is under the floor.
    let mut s = made(plant(), "Idle", 120, POT_SWAY, idle_form("nonhuman", "none"));
    let pot = s.model.as_ref().unwrap().skeleton.find_bone_by_name("pot").unwrap();
    let rest = s.model.as_ref().unwrap().skeleton.bones[pot].rest_local;
    s.stacks[0].base.set_bone_key(pot, 1.0, anim_core::Transform { translation: rest.translation - glam::Vec3::Y * 0.001, ..rest }, 1e-4);
    let (_, floor) = check_row(&mut s, "floor_contact");
    assert_eq!(floor["status"], "failed", "{floor:#}");
    never_leaves(&mut s, "sunk");
    // An open loop is still an open loop.
    let mut s = made(plant(), "Idle", 120, &[POT_SWAY, &[("stem_01", 120, [0., 0., 9.])]].concat(), idle_form("nonhuman", "none"));
    assert!(failed(&mut s).contains(&"check_loop".to_string()));

    // It strikes with the end it names, and has to reach.
    let mut s = made(plant(), "Atk_Lash", 100, POT_LASH, lash_form());
    let v = call(&mut s, "run_production_checks", json!({})).unwrap();
    assert_eq!(v["status"], "passed", "{:#}", v["clips"][0]["checks"]);
    key(&mut s, &[("stem_01", 36, [5., 0., 0.]), ("stem_01", 42, [5., 0., 0.]), ("stem_02", 37, [0.; 3]), ("stem_02", 43, [0.; 3])]);
    assert!(failed(&mut s).contains(&"hit_contact".to_string()));
    never_leaves(&mut s, "short");
}

#[test]
fn a_rig_with_legs_is_never_called_legless() {
    let mut ask = idle_form("nonhuman", "none");
    for (model, word) in [(human(), "thigh"), (beast(), "thigh")] {
        let e = call(&mut session(model, "Idle", 120, &[]), "submit_production_intent", ask.clone()).unwrap_err();
        assert!(e.contains("다리 뼈") && e.contains(word), "{e}");
    }
    // A single leg bone under another tool's name is enough, and so are legs whose names say nothing.
    for (from, to) in [("stem_02", "RightUpLeg"), ("bloom", "Foot_L"), ("stem_01", "calf")] {
        let mut m = plant();
        m.skeleton.bones.iter_mut().find(|b| b.name == from).unwrap().name = to.into();
        assert!(call(&mut session(m, "Idle", 120, &[]), "submit_production_intent", ask.clone()).unwrap_err().contains(to), "{to}");
    }
    let mut m = human();
    for (i, b) in m.skeleton.bones.iter_mut().enumerate().filter(|(_, b)| ["thigh", "calf", "foot", "ball"].iter().any(|w| b.name.contains(w))) {
        b.name = format!("bone_{i}");
    }
    assert!(call(&mut session(m, "Idle", 120, &[]), "submit_production_intent", ask.clone()).unwrap_err().contains("style.rig"));
    // Nor does a legless one pass as a person, or walk.
    assert!(call(&mut session(plant(), "Idle", 120, &[]), "submit_production_intent", idle_form("human", "none")).unwrap_err().contains("nonhuman"));
    ask["style"]["action"] = json!("walk");
    assert!(call(&mut session(plant(), "Walk", 120, &[]), "submit_production_intent", ask).is_err());
}

#[test]
fn piston_barrage_checks_a_stomp_after_two_hand_strikes() {
    // Two preceding strikes must never answer for a missing foot on the third marker.
    for bone in ["foot_r", "calf_r"] {
        let mut f = punch_form();
        f["purpose"] = json!("두 차례 주먹을 뻗고 세 번째에 오른발을 들어 바닥을 구른다");
        f["hits"] = json!([
            {"time_s":0.47,"min_speed_mps":2.0},
            {"time_s":1.97,"min_speed_mps":2.0},
            {"time_s":3.35,"min_speed_mps":2.0,"strike_bone":bone,
             "target":{"distance":0.14,"angle":50,"height":[0.0,0.05],"radius":0.09}}
        ]);
        let mut keys = PUNCH.to_vec();
        keys.extend(PUNCH.iter().map(|&(b,i,r)| (b,i+90,r)));
        let mut miss = made(human(), "Atk_PistonBarrage", 230, &keys, f.clone());
        assert!(failed(&mut miss).contains(&"hit_contact".to_string()));
        never_leaves(&mut miss, "missing_stomp");
        for (b, bend) in [("thigh_r", -55.), ("calf_r", 110.), ("foot_r", -40.)] {
            keys.extend([(b,170,[0.;3]),(b,195,[bend,0.,0.]),(b,204,[0.;3]),(b,230,[0.;3])]);
        }
        let mut s = made(human(), "Atk_PistonBarrage", 230, &keys, f);
        let v = call(&mut s, "run_production_checks", json!({})).unwrap();
        let c = &v["clips"][0];
        let rows: Vec<_> = c["checks"].as_array().unwrap().iter().filter(|r| r["check"]=="hit_contact" || r["status"]=="failed").collect();
        assert_eq!(c["status"], "passed", "{bone} {rows:?}");
        assert_eq!(rows.len(), 3);
        assert!(rows.iter().all(|r| r["status"] == "passed"));
        assert!(rows[2]["measured"]["speed_m_s"].as_f64().unwrap() >= 2.);
        assert!(matches!(rows[2]["measured"]["part"].as_str(), Some("foot_r" | "ball_r" | "calf_r")));
    }
}

fn both_arms(right: f32, left: f32, late: u32) -> Vec<(&'static str, u32, [f32; 3])> {
    let mut out = Vec::new();
    for (upper, lower, clavicle, reach, wait) in [("upperarm_r", "lowerarm_r", "clavicle_r", right, 0), ("upperarm_l", "lowerarm_l", "clavicle_l", left, late)] {
        let forward = if clavicle == "clavicle_r" { 12. } else { -12. };
        out.extend([(clavicle, 0, [0.; 3]), (clavicle, 20, [0.; 3]), (clavicle, 30 + wait, [0., forward * reach, 0.]), (clavicle, 80, [0.; 3]),
            (upper, 0, [0.; 3]), (upper, 20, [25. * reach, 0., 0.]), (upper, 30 + wait, [-80. * reach, 0., 0.]), (upper, 36 + wait, [-84. * reach, 0., 0.]), (upper, 80, [0.; 3]),
            (lower, 0, [0.; 3]), (lower, 20, [-60. * reach, 0., 0.]), (lower, 30 + wait, [-10. * reach, 0., 0.]), (lower, 36 + wait, [-4. * reach, 0., 0.]), (lower, 80, [0.; 3])]);
    }
    out.extend([("spine_02", 0, [0.; 3]), ("spine_02", 20, [-6., 0., 0.]), ("spine_02", 30, [8., 0., 0.]), ("spine_02", 80, [0.; 3])]);
    out
}
fn both_form() -> Value {
    let mut f = punch_form();
    f["purpose"] = json!("앞에 선 적의 가슴을 두 주먹으로 동시에 밀어 친다");
    f["style"]["target"] = json!({"distance":0.65,"angle":14,"height":[1.0,1.6],"radius":0.2});
    f["hits"] = json!([{"time_s":0.47,"min_speed_mps":2.0,"simultaneous_both":true}]);
    f
}

#[test]
fn one_blow_of_both_fists_needs_both_of_them() {
    let run = |right: f32, left: f32, late: u32| {
        let mut s = made(human(), "Atk_DoublePunch", 90, &both_arms(right, left, late), both_form());
        let v = call(&mut s, "run_production_checks", json!({})).unwrap()["clips"][0].clone();
        (s, v)
    };
    let (mut s, v) = run(1., 1., 0);
    assert_eq!(v["status"], "passed", "{:#}", v["checks"]);
    let sides: Vec<_> = v["checks"].as_array().unwrap().iter().filter(|r| r["check"] == "hit_contact").map(|r| (r["side"].clone(), r["bone"].clone())).collect();
    assert_eq!(sides, [(json!("strike_bone"), json!("hand_r")), (json!("other_bone"), json!("hand_l"))]);
    let dir = Scratch::new("both");
    call(&mut s, "export_fbx", json!({"path":dir.0.join("a.fbx")})).unwrap();
    // The intent window alone is insufficient. The damage marker must contain the actual contacts.
    s.stacks[0].markers[0].time = 0.51;
    s.stacks[0].markers[0].end_time = Some(0.54);
    assert!(failed(&mut s).contains(&"hit_contact".to_string()));
    never_leaves(&mut s, "outside_marker");
    // A reachable target with insufficient speed cannot borrow speed from the other hand.
    let mut slower = both_form();
    slower["hits"][0]["min_speed_mps"] = json!(4.4);
    // The opposite arm takes two extra frames to cover the same arc.
    let mut short = made(human(), "Atk_DoublePunch", 90, &both_arms(1., 1., 2), slower);
    let check = call(&mut short, "run_production_checks", json!({})).unwrap();
    let contacts: Vec<_> = check["clips"][0]["checks"].as_array().unwrap().iter().filter(|r| r["check"] == "hit_contact").collect();
    assert_eq!(contacts[0]["status"], "passed", "{contacts:?}");
    assert!(contacts[1]["problems"].as_array().unwrap().iter().any(|p| p["code"] == "first_speed_m_s"), "{contacts:?}");
    assert_eq!(contacts[1]["problems"].as_array().unwrap().len(), 1);
    never_leaves(&mut short, "slow_hand");
    // One hand only, whichever: the clip stays inside.
    for (right, left, late, what) in [(1., 0., 0, "right"), (0., 1., 0, "left"), (1., 0.55, 0, "short"), (1., 1., 12, "late")] {
        let (mut s, v) = run(right, left, late);
        let failed = v["failed"].as_array().unwrap();
        assert!(failed.contains(&json!("hit_contact")) || failed.contains(&json!("simultaneous")), "{what}: {failed:?}");
        if left == 0. || right == 0. {
            assert!(failed.contains(&json!("hit_contact")) && failed.contains(&json!("simultaneous")), "{what}: {failed:?}");
        }
        never_leaves(&mut s, what);
    }
    // Both arrive, one of them slower than asked.
    let mut hard = both_form();
    hard["hits"][0]["min_speed_mps"] = json!(30.);
    let mut s = made(human(), "Atk_DoublePunch", 90, &both_arms(1., 1., 0), hard);
    let v = call(&mut s, "run_production_checks", json!({})).unwrap();
    let slow = v["clips"][0]["checks"].as_array().unwrap().iter().filter(|r| r["check"] == "hit_contact" && r["status"] == "failed").count();
    assert_eq!(slow, 2);

    let ask = |name: &str, change: &dyn Fn(&mut Value)| { let mut f = both_form(); change(&mut f); call(&mut session(human(), name, 90, &[]), "submit_production_intent", f) };
    // The name still counts blows, and only a pair can be one blow.
    assert!(ask("Atk_DoublePunch", &|f| { f["hits"][0].as_object_mut().unwrap().remove("simultaneous_both"); }).unwrap_err().contains("2번 때리는"));
    for name in ["Atk_TriplePunch", "Atk_DoubleCombo", "Atk_Combo_3", "Atk_PunchTwice"] {
        assert!(ask(name, &|_| ()).unwrap_err().contains("번 때리는"), "{name}");
    }
    for bone in ["hand_r", "lowerarm_r", "upperarm_r", "spine_02", "head", "nothing"] {
        assert!(ask("Atk_DoublePunch", &|f| f["hits"][0]["other_bone"] = json!(bone)).unwrap_err().contains("other_bone"), "{bone}");
    }
    assert!(ask("Atk_DoublePunch", &|f| f["hits"][0]["other_target"] = json!({"distance":3,"radius":2.5})).unwrap_err().contains("other_target"));
    assert!(ask("Atk_DoublePunch", &|f| f["style"]["strike_bone"] = json!("head")).unwrap_err().contains("other_bone"));
    assert!(ask("Atk_Punch", &|f| { f["hits"][0] = json!({"time_s":0.47,"min_speed_mps":2,"other_bone":"hand_l"}); }).unwrap_err().contains("simultaneous_both"));
    // Accepted for both hands, it is not taken back to one.
    let mut s = session(human(), "Atk_Punch", 90, &[]);
    call(&mut s, "submit_production_intent", both_form()).unwrap();
    let mut one = both_form();
    one["hits"][0].as_object_mut().unwrap().remove("simultaneous_both");
    one["change_reason"] = json!("한 손으로만 때리도록 조건을 바꾸고 싶다");
    assert!(call(&mut s, "submit_production_intent", one).unwrap_err().contains("타격 조건을 낮추"));
}

fn setup_form(looping: bool) -> Value {
    json!({"purpose":"적에게 닿기 전까지 어깨를 앞세우고 달려드는 반복 이동","attack_type":"setup","loop":looping,"reason":"부딪치는 순간은 End 클립에 따로 있고 여기서는 피해가 없다",
        "style":{"preset":"golem","action":"gesture","rig":"human","weapon":"none","loop_required":looping}})
}
const CHARGE: &[(&str, u32, [f32; 3])] = &[
    ("upperarm_r", 0, [10., 0., 0.]), ("upperarm_r", 30, [-14., 0., 0.]), ("upperarm_r", 60, [10., 0., 0.]),
    ("upperarm_l", 0, [-14., 0., 0.]), ("upperarm_l", 30, [10., 0., 0.]), ("upperarm_l", 60, [-14., 0., 0.]),
    ("spine_02", 0, [12., 0., 0.]), ("spine_02", 30, [16., 0., 0.]), ("spine_02", 60, [12., 0., 0.]),
];

#[test]
fn only_the_quiet_run_of_a_charge_is_a_setup() {
    for name in ["Atk_Move_Loop", "Atk_BoilerCharge_Loop", "Atk_Rush_Loop", "돌진_반복", "Atk_Charge_Ready", "Atk_BowAimIdle"] {
        let mut s = made(human(), name, 60, CHARGE, setup_form(true));
        let v = call(&mut s, "run_production_checks", json!({})).unwrap();
        assert_eq!(v["status"], "passed", "{name} {:#}", v["clips"][0]["checks"]);
    }
    let ask = |name: &str, looping: bool, marks: &[&str]| {
        let mut s = session(human(), name, 60, &[]);
        for m in marks { call(&mut s, "add_marker", json!({"time":0.4,"name":m})).unwrap(); }
        call(&mut s, "submit_production_intent", setup_form(looping))
    };
    // Not a loop, or a blow, a weapon or a shot in the name.
    assert!(ask("Atk_BoilerCharge_Loop", false, &[]).is_err());
    for name in ["Atk_Mystery", "Atk_Ready_Mystery", "Atk_Chargeattack_Loop", "Atk_BoilerCharge", "Atk_Charge_Hit", "Atk_Charge_End_Slam", "Atk_Slam_Loop", "Atk_ChargeSlash_Loop", "Atk_Combo_Loop", "Atk_HammerCharge_Loop", "Atk_ChargeRam_Loop", "Atk_Shove_Loop", "Atk_Charge_LoopSlam"] {
        assert!(ask(name, true, &[]).unwrap_err().contains("공격 이름"), "{name}");
    }
    for mark in ["WeaponTrace", "Hit", "Hit_1", "Throw", "Fire", "GroundSpike", "WeaponTrace_End", "Fire_End",
        "Damage", "AttackHit", "H_i_t", "MeleeTrace", "피해 구간", "공격 판정", "AttackHit_End", "Damage_End", "MeleeTrace_End"] {
        assert!(ask("Atk_BoilerCharge_Loop", true, &[mark]).is_err(), "{mark}");
        // Written after the form it stops the export.
        let mut s = made(human(), "Atk_BoilerCharge_Loop", 60, CHARGE, setup_form(true));
        call(&mut s, "add_marker", json!({"time":0.4,"name":mark})).unwrap();
        never_leaves(&mut s, "charge_mark");
    }
    // Under a name it got for the purpose.
    let mut s = session(human(), "Atk_BoilerCharge", 60, &[]);
    call(&mut s, "rename_clip", json!({"index":0,"name":"Atk_BoilerCharge_Loop"})).unwrap();
    assert!(call(&mut s, "submit_production_intent", setup_form(true)).unwrap_err().contains("Atk_BoilerCharge"));
    // A plain preparation with a hit on its timeline.
    assert!(ask("Atk_Charge_Ready", true, &["Hit"]).unwrap_err().contains("타격 마커"));
}

fn pose_form(name_action: &str) -> Value {
    json!({"purpose":"쓰러진 뒤 그대로 누워 있는 마지막 자세를 담는다","attack_type":"none","loop":false,"static_pose":true,
        "style":{"preset":"knight","action":name_action,"rig":"human","weapon":"none"}})
}
const SLUMP: &[(&str, u32, [f32; 3])] = &[("spine_02", 0, [18., 0., 0.]), ("head", 0, [20., 5., 0.]), ("upperarm_r", 0, [-12., 0., 0.])];

#[test]
fn a_held_pose_is_one_picture_and_nothing_else() {
    for frames in [1, 3] {
        let mut s = made(human(), "Death_Pose", frames, SLUMP, pose_form("death"));
        let v = call(&mut s, "run_production_checks", json!({})).unwrap();
        assert_eq!(v["status"], "passed", "{frames} {:#}", v["clips"][0]["checks"]);
        let state = |c: &str| v["clips"][0]["checks"].as_array().unwrap().iter().find(|r| r["check"] == c).unwrap()["status"].clone();
        assert_eq!([state("joint_limits"), state("review_motion"), state("analyze_dynamics")], ["passed", "not_applicable", "not_applicable"]);
        assert_eq!([state("body_motion"), state("floor_contact"), state("check_body_limits"), state("static_pose")], ["not_applicable", "passed", "passed", "passed"]);
        let dir = Scratch::new("pose");
        call(&mut s, "export_fbx", json!({"path":dir.0.join("a.fbx")})).unwrap();
    }
    // Only a short clip that says it is a pose, is no attack and fires nothing.
    let ask = |name: &str, frames: u32, change: &dyn Fn(&mut Value)| { let mut f = pose_form("death"); change(&mut f); call(&mut session(human(), name, frames, &[]), "submit_production_intent", f) };
    ask("Death_Pose", 1, &|_| ()).unwrap();
    for (name, frames) in [("Death", 1), ("Pose_Death", 1), ("Death_Pose", 4), ("Death_Pose", 60), ("Atk_Slam_Pose", 1), ("Atk_Pose", 1), ("Death_Poser", 1)] {
        assert!(ask(name, frames, &|_| ()).unwrap_err().contains("static_pose"), "{name} {frames}");
    }
    for (key, value) in [("loop", json!(true)), ("accessory_only", json!(true)), ("shots", json!([])), ("hits", json!([]))] {
        assert!(ask("Death_Pose", 1, &|f| f[key] = value.clone()).is_err(), "{key}");
    }
    for action in ["walk", "jump", "dodge"] {
        assert!(ask("Death_Pose", 1, &|f| f["style"]["action"] = json!(action)).is_err(), "{action}");
    }
    let mut strike = punch_form();
    strike["static_pose"] = json!(true);
    assert!(call(&mut session(human(), "Atk_Punch", 3, &[]), "submit_production_intent", strike).unwrap_err().contains("static_pose"));
    // Without the flag one frame is still too short to check.
    let mut plain = pose_form("death");
    plain.as_object_mut().unwrap().remove("static_pose");
    let mut s = made(human(), "Death_Pose", 1, SLUMP, plain);
    never_leaves(&mut s, "unflagged");
    // Not a pose that was made, one that moves, one that sinks, one no body can hold.
    let mut s = made(human(), "Death_Pose", 1, &[], pose_form("death"));
    assert!(failed(&mut s).contains(&"submission".to_string()));
    let mut s = made(human(), "Death_Pose", 1, &[("head", 0, [0.3, 0., 0.])], pose_form("death"));
    assert!(failed(&mut s).contains(&"static_pose".to_string()));
    never_leaves(&mut s, "rest");
    let mut s = made(human(), "Death_Pose", 3, &[SLUMP, &[("spine_02", 3, [40., 0., 0.])]].concat(), pose_form("death"));
    assert!(failed(&mut s).contains(&"pose_held".to_string()));
    let mut s = made(human(), "Death_Pose", 1, SLUMP, pose_form("death"));
    let hip = s.model.as_ref().unwrap().skeleton.find_bone_by_name("pelvis").unwrap();
    let rest = s.model.as_ref().unwrap().skeleton.bones[hip].rest_local;
    s.stacks[0].base.set_bone_key(hip, 0., anim_core::Transform { translation: rest.translation - glam::Vec3::Y * 0.004, ..rest }, 1e-4);
    assert!(failed(&mut s).contains(&"floor_contact".to_string()));
    let mut s = made(human(), "Death_Pose", 1, &[SLUMP, &[("lowerarm_r", 0, [80., 0., 0.]), ("calf_l", 0, [-70., 0., 0.])]].concat(), pose_form("death"));
    assert!(failed(&mut s).contains(&"check_body_limits".to_string()), "{:?}", failed(&mut s));
    assert!(failed(&mut s).contains(&"joint_limits".to_string()));
    let mut fractional = session(human(), "Death_Pose", 3, &[]);
    fractional.stacks[0].base.duration = 3.2 / 60.;
    assert!(call(&mut fractional, "submit_production_intent", pose_form("death")).is_err());
    // Made longer after it was accepted.
    let mut s = made(human(), "Death_Pose", 1, SLUMP, pose_form("death"));
    s.stacks[0].base.duration = 0.5;
    assert!(never_leaves(&mut s, "longer").contains("프레임"));
}

fn valve_form(kind: &str, bones: &[&str], turn: f32) -> Value {
    let mut f = json!({"purpose":"몸은 그대로 서 있고 등의 밸브만 돌아가는 덧붙임 동작","attack_type":kind,"loop":false,"accessory_only":true,"target_bones":bones,"min_turn_deg":turn,
        "style":{"preset":"golem","action":if kind == "special" { "gesture" } else { "hit" },"rig":"human","weapon":"none"}});
    if kind == "special" { (f["effect"], f["reason"]) = (json!("ground"), json!("몸으로 때리지 않고 땅에서 증기가 솟는 공격이다")); }
    f
}
const VALVE: &[(&str, u32, [f32; 3])] = &[("valve", 0, [0.; 3]), ("valve", 30, [0.; 3]), ("valve", 45, [0., 90., 0.]), ("valve", 60, [0., 180., 0.]), ("valve", 75, [0., -90., 0.]), ("valve", 90, [0.; 3]), ("valve", 120, [0.; 3])];
const LANTERN: &[(&str, u32, [f32; 3])] = &[("lantern", 0, [0.; 3]), ("lantern", 5, [14., 0., 0.]), ("lantern", 15, [-8., 0., 0.]), ("lantern", 24, [0.; 3])];

#[test]
fn parts_that_hang_from_a_still_body_are_measured_themselves() {
    let burst = |s: &mut AnimSession| { call(s, "add_marker", json!({"time":1.5,"name":"GroundSpike"})).unwrap(); };
    let mut s = made(boiler(), "Atk_RearVent", 120, VALVE, valve_form("special", &["valve"], 360.));
    burst(&mut s);
    let v = call(&mut s, "run_production_checks", json!({})).unwrap();
    assert_eq!(v["status"], "passed", "{:#}", v["clips"][0]["checks"]);
    let (_, turn) = check_row(&mut s, "accessory");
    assert!((turn["measured"]["turned_deg"].as_f64().unwrap() - 360.).abs() < 1., "{turn:#}");
    let mut s = made(boiler(), "Hit_Add", 24, LANTERN, valve_form("none", &["lantern"], 20.));
    let v = call(&mut s, "run_production_checks", json!({})).unwrap();
    assert_eq!(v["status"], "passed", "{:#}", v["clips"][0]["checks"]);
    let dir = Scratch::new("accessory");
    call(&mut s, "export_fbx", json!({"path":dir.0.join("a.fbx")})).unwrap();

    // Not a way out for an attack, and not for the body.
    let ask = |name: &str, f: Value| call(&mut session(boiler(), name, 120, &[]), "submit_production_intent", f);
    for name in ["Atk_LowSlash", "Atk_DoubleSlam", "Atk_BoilerCharge", "Atk_Shoot"] {
        for kind in ["special", "none"] {
            ask(name, valve_form(kind, &["valve"], 90.)).expect_err(name);
        }
    }
    for kind in ["slash", "thrust", "strike"] {
        let mut f = punch_form();
        (f["attack_type"], f["accessory_only"], f["target_bones"]) = (json!(kind), json!(true), json!(["valve"]));
        assert!(ask("Atk_LowSlash", f).unwrap_err().contains("accessory_only"), "{kind}");
    }
    for kind in ["ranged", "setup"] {
        let mut f = valve_form("special", &["valve"], 90.);
        f["attack_type"] = json!(kind);
        f.as_object_mut().unwrap().remove("effect");
        assert!(ask("Atk_RearVent", f).unwrap_err().contains("accessory_only"), "{kind}");
    }
    for bone in ["hand_r", "head", "spine_02", "pelvis", "lowerarm_l", "foot_l", "root", "clavicle_r", "nothing", "socket_vent"] {
        assert!(ask("Hit_Add", valve_form("none", &[bone], 20.)).unwrap_err().contains("target_bones"), "{bone}");
    }
    for change in [json!({"target_bones":[]}), json!({"target_bones":null}), json!({"min_turn_deg":1.0}), json!({"hits":[]}), json!({"style":{"preset":"golem","action":"walk","rig":"human","weapon":"none"}})] {
        let mut f = valve_form("none", &["lantern"], 20.);
        for (k, v) in change.as_object().unwrap() { f[k] = v.clone(); }
        assert!(ask("Hit_Add", f).is_err(), "{change}");
    }
    let mut loose = valve_form("none", &["lantern"], 20.);
    loose.as_object_mut().unwrap().remove("accessory_only");
    assert!(ask("Hit_Add", loose).unwrap_err().contains("accessory_only"));
    // The other word for it.
    let mut f = valve_form("none", &["lantern"], 20.);
    f.as_object_mut().unwrap().remove("accessory_only");
    f["additive"] = json!(true);
    ask("Hit_Add", f).unwrap();
    // A sword that hangs on the part.
    let mut s = session(boiler(), "Hit_Add", 24, &[]);
    call(&mut s, "attach_prop", json!({"bone":"lantern","builtin":"sword"})).unwrap();
    assert!(call(&mut s, "submit_production_intent", valve_form("none", &["lantern"], 20.)).unwrap_err().contains("무기나 소품"));

    // The body moves, the part does not, jumps, sweeps like a weapon, or a blow is marked.
    let spoilt = |frames: u32, keys: &[(&str, u32, [f32; 3])], turn: f32| failed(&mut made(boiler(), "Hit_Add", frames, keys, valve_form("none", &["lantern"], turn)));
    assert!(spoilt(24, &[LANTERN, &[("head", 0, [0.; 3]), ("head", 12, [3., 0., 0.])]].concat(), 20.).contains(&"body_still".to_string()));
    assert!(spoilt(24, &[LANTERN, &[("valve", 0, [0.; 3]), ("valve", 12, [0., 9., 0.])]].concat(), 20.).contains(&"body_still".to_string()));
    assert!(spoilt(24, LANTERN, 90.).contains(&"accessory".to_string()));
    assert!(spoilt(24, &[("lantern", 0, [0.; 3]), ("lantern", 12, [2., 0., 0.]), ("lantern", 24, [0.; 3])], 5.).contains(&"accessory".to_string()));
    assert!(spoilt(24, &[("lantern", 0, [0.; 3]), ("lantern", 12, [0.; 3]), ("lantern", 13, [60., 0., 0.]), ("lantern", 14, [0.; 3]), ("lantern", 24, [0.; 3])], 20.).contains(&"accessory".to_string()));
    let mut s = made(boiler(), "Hit_Add", 24, LANTERN, valve_form("none", &["lantern"], 20.));
    mark(&mut s, 0.2);
    assert!(never_leaves(&mut s, "accessory_blow").contains("WeaponTrace"));
    // A form that was accepted for the whole body does not turn into one for a part, nor does a part drop out.
    let mut s = session(boiler(), "Hit_Add", 24, &[]);
    let mut f = valve_form("none", &["lantern", "valve"], 20.);
    call(&mut s, "submit_production_intent", f.clone()).unwrap();
    (f["target_bones"], f["change_reason"]) = (json!(["lantern"]), json!("밸브는 움직이지 않기로 해서 뺀다"));
    assert!(call(&mut s, "submit_production_intent", f.clone()).unwrap_err().contains("부속 움직임"));
    let mut s = session(boiler(), "Hit_Add", 24, &[]);
    for k in ["accessory_only", "target_bones", "min_turn_deg"] { f.as_object_mut().unwrap().remove(k); }
    call(&mut s, "submit_production_intent", f).unwrap();
    let mut f = valve_form("none", &["lantern"], 20.);
    f["change_reason"] = json!("몸은 움직이지 않는 것으로 바꾼다");
    assert!(call(&mut s, "submit_production_intent", f).unwrap_err().contains("부속 움직임"));
}

/// Both arms and the back tighten and come to rest again by frame 80.
const GATHER: &[(&str, u32, [f32; 3])] = &[
    ("upperarm_r", 0, [0.; 3]), ("upperarm_r", 40, [-24., 0., 0.]), ("upperarm_r", 80, [0.; 3]),
    ("upperarm_l", 0, [0.; 3]), ("upperarm_l", 40, [-24., 0., 0.]), ("upperarm_l", 80, [0.; 3]),
    ("spine_02", 0, [0.; 3]), ("spine_02", 40, [6., 0., 0.]), ("spine_02", 80, [0.; 3]),
];

fn ask(model: anim_core::Model, name: &str, form: Value) -> Result<AnimSession, String> {
    let mut s = session(model, name, 120, &[]);
    call(&mut s, "submit_production_intent", form).map(|_| s)
}

#[test]
fn a_weapon_in_the_skin_is_held_by_the_hand_it_grows_from() {
    for (bone, hand, side, other) in [("weapon_r", "hand_r", "right", "left"), ("weapon_l", "hand_l", "left", "right")] {
        // The marks at its ends are not needed for one hand.
        for ends in [true, false] {
            passed(&mut made(grown(bone, hand, ends), "Idle", 120, IDLE, idle_form("human", side)));
            let mut s = made(grown(bone, hand, ends), "Idle", 120, IDLE, idle_form("human", other));
            assert!(failed(&mut s).iter().any(|c| c == "weapon_hand" || c == "validate_motion"), "{bone} as {other}: {:?}", failed(&mut s));
            never_leaves(&mut s, "wrong_hand");
        }
        assert!(ask(human(), "Idle", idle_form("human", side)).err().unwrap().contains("무기가 없습니다"));
        assert!(ask(grown(bone, hand, true), "Idle", idle_form("human", "none")).err().unwrap().contains("none"));
    }
    // It lands blows, and a clip called a gesture cannot swing it.
    let mut f = punch_form();
    f["style"]["weapon"] = json!("right");
    passed(&mut made(grown("weapon_r", "hand_r", true), "Atk_Punch", 90, PUNCH, f));
    let mut s = made(grown("weapon_r", "hand_r", true), "Greeting", 90, &[("upperarm_r", 0, [0.; 3]), ("upperarm_r", 24, [25., 0., 0.]), ("upperarm_r", 30, [-80., 0., 0.]), ("upperarm_r", 80, [0.; 3])], gesture_form("none", "right"));
    assert!(failed(&mut s).contains(&"hidden_attack".into()), "{:?}", failed(&mut s));
    never_leaves(&mut s, "hidden_swing");
}

#[test]
fn gathering_strength_is_a_setup_until_anything_says_blow() {
    let form = |looping: bool| { let mut f = setup_form(looping); f["style"]["loop_required"] = json!(looping); f };
    for name in ["Atk_PowerUp", "Atk_Power_Up", "Atk_Buff", "Atk_Roar_02", "Atk_Enrage", "공격_포효"] {
        let mut s = made(human(), name, 120, GATHER, form(false));
        passed(&mut s);
        for m in ["WeaponTrace", "Damage", "Fire"] {
            let mut s = made(human(), name, 120, GATHER, form(false));
            call(&mut s, "add_marker", json!({"time":0.5,"name":m})).unwrap();
            never_leaves(&mut s, "power_mark");
            let mut s = session(human(), name, 120, &[]);
            call(&mut s, "add_marker", json!({"time":0.5,"name":m})).unwrap();
            assert!(call(&mut s, "submit_production_intent", form(false)).is_err(), "{name} {m}");
        }
        assert!(ask(human(), name, form(true)).is_err(), "{name} loop");
    }
    for name in ["Atk_PowerSlash", "Atk_PowerUpSlam", "Atk_RoarStab", "Atk_BuffThrust", "Atk_EnrageShot", "Atk_RoarSwing", "Atk_PowerUp_Mystery", "Atk_Mystery_Roar", "Atk_LowSlash", "Atk_Power"] {
        assert!(ask(human(), name, form(false)).err().unwrap().contains("공격 이름"), "{name}");
    }
    // A name it got for the purpose.
    let mut s = session(human(), "Atk_LowSlash", 120, &[]);
    call(&mut s, "rename_clip", json!({"index":0,"name":"Atk_PowerUp"})).unwrap();
    assert!(call(&mut s, "submit_production_intent", form(false)).unwrap_err().contains("Atk_LowSlash"));
}

#[test]
fn a_dose_sprayed_over_the_ground_is_no_bullet() {
    let form = |effect: Value, weapon: &str| { let mut f = gesture_form("special", weapon); f["effect"] = effect; f };
    let body = || grown("weapon_r", "hand_r", true);
    let mut s = made(body(), "Atk_SprayShot", 60, CHARGE, form(json!("ground"), "right"));
    call(&mut s, "add_marker", json!({"time":0.8,"name":"GroundSpike"})).unwrap();
    passed(&mut s);
    for m in ["Fire", "Throw", "Hit_1"] {
        let mut s = made(body(), "Atk_SprayShot", 60, CHARGE, form(json!("ground"), "right"));
        call(&mut s, "add_marker", json!({"time":0.8,"name":m})).unwrap();
        never_leaves(&mut s, "spray_mark");
    }
    ask(body(), "Atk_SprayShot", form(json!("spray"), "right")).map(|_| ()).unwrap();
    for effect in [Value::Null, json!("aura"), json!("projectile"), json!("summon")] {
        assert!(ask(body(), "Atk_SprayShot", form(effect.clone(), "right")).err().unwrap().contains("shots"), "{effect}");
    }
    for name in ["Atk_AimFire", "Atk_GunShot", "Atk_Shot", "Atk_Volley", "Atk_SprayFire", "Atk_SprayGunShot"] {
        assert!(ask(body(), name, form(json!("ground"), "right")).err().unwrap_or_else(|| panic!("{name}")).contains("shots"), "{name}");
    }
    let mut ranged = gesture_form("ranged", "right");
    assert!(ask(body(), "Atk_SprayShot", ranged.clone()).err().unwrap().contains("shots"));
    ranged["shots"] = json!([{"time_s":0.5,"target":{"distance":5}}]);
    ask(body(), "Atk_SprayShot", ranged).map(|_| ()).unwrap();
    let mut s = session(body(), "Atk_AimFire", 120, &[]);
    call(&mut s, "rename_clip", json!({"index":0,"name":"Atk_SprayShot"})).unwrap();
    assert!(call(&mut s, "submit_production_intent", form(json!("ground"), "right")).unwrap_err().contains("shots"));
}

#[test]
fn a_gun_that_is_part_of_the_body_fires_where_it_points() {
    let fire = |weapon: &str, angle: f32| {
        let mut f = gesture_form("ranged", weapon);
        f["shots"] = json!([1.4, 1.55, 1.7].map(|t| json!({"time_s":t,"type":"fire","target":{"distance":8,"angle":angle,"height":[0.7,1.7],"radius":0.3}})));
        f
    };
    let shoot = |bone: &str, ends: bool, weapon: &str, angle: f32| {
        let mut s = made(grown(bone, "hand_l", ends), "Atk_BurstPin", 120, GATHER, fire(weapon, angle));
        for t in [1.4, 1.55, 1.7] { call(&mut s, "add_marker", json!({"time":t,"name":"Fire"})).unwrap(); }
        s
    };
    for (bone, ends) in [("barrel_l", true), ("cannon_l", true), ("Gatling_L", true), ("turret", true), ("barrel_l", false)] {
        // The hand itself is empty, so both ways to say it are honest.
        for weapon in ["none", "left"] { passed(&mut shoot(bone, ends, weapon, 0.)); }
        for angle in [90., 180.] { never_leaves(&mut shoot(bone, ends, "none", angle), "gun_aside"); }
        never_leaves(&mut shoot(bone, ends, "right", 0.), "gun_other_hand");
        // Blows of the same body stay as they were.
        passed(&mut made(grown(bone, "hand_l", ends), "Atk_Punch", 90, PUNCH, punch_form()));
        // A real shot cannot become an effect.
        let mut f = gesture_form("special", "none");
        f["effect"] = json!("ground");
        for name in ["Atk_Gatling", "Atk_BurstPin", "Atk_TurretBurst", "Atk_Burst"] {
            assert!(ask(grown(bone, "hand_l", ends), name, f.clone()).err().unwrap().contains("shots"), "{bone} {name}");
        }
        f.as_object_mut().unwrap().remove("effect");
        assert!(ask(grown(bone, "hand_l", ends), "Atk_BurstPin", f.clone()).err().unwrap().contains("shots"), "{bone}");
        ask(grown(bone, "hand_l", ends), "Atk_Burst_Ready", gesture_form("setup", "none")).map(|_| ()).unwrap();
    }
    // A turret under a hull, without marks at its ends, on a body without a pelvis.
    let mut turret = fire("none", 0.);
    (turret["style"]["rig"], turret["style"]["preset"]) = (json!("flying"), json!("beast"));
    let tilt = |deg: f32| [("body", 0, [0.; 3]), ("body", 40, [-6., 0., 0.]), ("body", 80, [0.; 3]), ("turret", 0, [0., deg, 0.])];
    for (deg, hits) in [(0., true), (120., false)] {
        let mut s = made(drone(), "Atk_TurretFire", 120, &tilt(deg), turret.clone());
        for t in [1.4, 1.55, 1.7] { call(&mut s, "add_marker", json!({"time":t,"name":"Fire"})).unwrap(); }
        if hits { passed(&mut s) } else { assert_eq!(failed(&mut s), ["aim"; 3]) }
    }
    // Nothing to shoot with: no gun at all, a word inside another word, or the snout of an animal.
    for model in [human(), grown("begun_l", "hand_l", true), grown("valve_l", "hand_l", true), grown("muzzle_l", "head", true)] {
        assert!(ask(model, "Atk_BurstPin", fire("none", 0.)).err().unwrap().contains("쏠 무기가"));
    }
}

#[test]
fn a_burst_of_a_gun_stays_one_under_another_name() {
    let gun = || grown("barrel_l", "hand_l", true);
    let vent = |effect: Value| { let mut f = gesture_form("special", "none"); if !effect.is_null() { f["effect"] = effect; } f };
    let bursts = |s: &mut AnimSession| for t in [1.4, 1.55, 1.7] { call(s, "add_marker", json!({"time":t,"name":"Burst"})).unwrap(); };
    for effect in [Value::Null, json!("ground")] {
        // Before or after the first name was refused, and by way of a copy.
        for (refused_first, step) in [(true, "rename_clip"), (false, "rename_clip"), (false, "duplicate_clip")] {
            let mut s = session(gun(), "Atk_BurstPin", 120, &[]);
            if refused_first { assert!(call(&mut s, "submit_production_intent", vent(effect.clone())).unwrap_err().contains("shots")); }
            call(&mut s, step, json!({"index":0,"name":"Atk_SteamVent"})).unwrap();
            let e = call(&mut s, "submit_production_intent", vent(effect.clone())).unwrap_err();
            assert!(e.contains("Atk_BurstPin") && e.contains("shots"), "{effect} {step}: {e}");
            key(&mut s, GATHER);
            if !effect.is_null() { bursts(&mut s); }
            never_leaves(&mut s, "burst_renamed");
        }
    }
    // The three shots, aimed and declared, pass under the new name. Without a gun it was only an explosion.
    let mut s = session(gun(), "Atk_BurstPin", 120, &[]);
    call(&mut s, "rename_clip", json!({"index":0,"name":"Atk_SteamVent"})).unwrap();
    let mut f = gesture_form("ranged", "none");
    f["shots"] = json!([1.4, 1.55, 1.7].map(|t| json!({"time_s":t,"type":"fire","target":{"distance":8,"angle":0,"height":[0.7,1.7],"radius":0.3}})));
    call(&mut s, "submit_production_intent", f).unwrap();
    key(&mut s, GATHER);
    for t in [1.4, 1.55, 1.7] { call(&mut s, "add_marker", json!({"time":t,"name":"Fire"})).unwrap(); }
    passed(&mut s);
    let mut s = session(human(), "Atk_BoilerBurst", 120, &[]);
    call(&mut s, "rename_clip", json!({"index":0,"name":"Atk_SteamVent"})).unwrap();
    call(&mut s, "submit_production_intent", vent(json!("ground"))).unwrap();
    key(&mut s, GATHER);
    bursts(&mut s);
    passed(&mut s);
}

#[test]
fn a_shot_marker_is_a_shot_even_from_empty_hands() {
    let form = || { let mut f = gesture_form("special", "none"); f["effect"] = json!("ground"); f };
    for (name, mark) in [("Atk_Fire", "Fire"), ("Atk_Throw", "Throw"), ("Atk_FurnaceBreath", "Fire"), ("Atk_ChimneyCinders", "Release")] {
        let mut s = made(human(), name, 120, GATHER, form());
        call(&mut s, "add_marker", json!({"time":1.0,"name":mark})).unwrap();
        assert!(never_leaves(&mut s, "bare_shot").contains("발사·투척 마커"), "{name}");
        // A real effect beside it does not answer for the shot.
        call(&mut s, "add_marker", json!({"time":1.3,"name":"Burst"})).unwrap();
        assert!(never_leaves(&mut s, "bare_shot_burst").contains("발사·투척 마커"), "{name}");
    }
    // Nor does a shot, even a measured one, answer for the effect.
    let mut f = form();
    f["shots"] = json!([{"time_s":1.0,"type":"throw","bone":"hand_r","target":{"distance":5}}]);
    let mut s = made(human(), "Atk_Throw", 120, GATHER, f);
    call(&mut s, "add_marker", json!({"time":1.0,"name":"Throw"})).unwrap();
    assert!(never_leaves(&mut s, "shot_for_effect").contains("effect"));
    // Effects without anything that flies stay as they were, also under the name of a burst or a fire.
    for (name, mark) in [("Atk_BoilerBurst", "Burst"), ("Atk_SelfBurst", "Burst_1"), ("Atk_Fire", "GroundSpike"), ("Atk_Summon", "Summon")] {
        let mut s = made(human(), name, 120, GATHER, form());
        call(&mut s, "add_marker", json!({"time":1.0,"name":mark})).unwrap();
        passed(&mut s);
    }
}

/// A person with a prop in the right hand.
fn holder(name: &str, prop: &str) -> AnimSession {
    let mut s = session(human(), name, 120, &[]);
    call(&mut s, "attach_prop", json!({"bone":"hand_r","builtin":prop})).unwrap();
    s
}

#[test]
fn an_edged_weapon_strikes_with_its_butt_only() {
    let form = |end: Value| {
        let mut f = punch_form();
        (f["style"]["weapon"], f["style"]["strike_bone"], f["hits"][0]["weapon_end"]) = (json!("right"), json!("prop_tip"), end);
        f
    };
    for prop in ["sword", "greatsword"] {
        for end in [Value::Null, json!("tip")] {
            assert!(call(&mut holder("Atk_Punch", prop), "submit_production_intent", form(end)).unwrap_err().contains("slash"), "{prop}");
        }
        // Accepted as a butt, the blade that arrives first is found out.
        let mut s = holder("Atk_Punch", prop);
        call(&mut s, "submit_production_intent", form(json!("butt"))).unwrap();
        mark(&mut s, 0.47);
        key(&mut s, PUNCH);
        never_leaves(&mut s, "false_butt");
    }
    // The whole body carries the weapon into the post, one end first.
    let lunge = |butt_first: bool, tip_end: Value, kind: &str| {
        let mut s = holder("Atk_ButtSweep", "greatsword");
        let sk = &s.model.as_ref().unwrap().skeleton;
        let (root, hand) = (sk.find_bone_by_name("root").unwrap(), sk.find_bone_by_name("hand_r").unwrap());
        let (at, grip) = (sk.bones[root].rest_local, sk.compute_world_matrices(&sk.rest_pose())[hand]);
        let turn = Quat::from_rotation_x(if butt_first { -90f32 } else { 90. }.to_radians());
        s.props[0].local_offset = Transform { translation: Vec3::ZERO, rotation: Quat::from_mat4(&grip).inverse() * turn, scale: Vec3::ONE };
        if !tip_end.is_null() { call(&mut s, "set_prop_transform", json!({"index":0,"tip_end":tip_end})).unwrap(); }
        let from = grip.w_axis.truncate();
        // Measured across its width, the weapon is a short line in the middle of its length.
        let reach = if tip_end.as_str().is_some_and(|t| t.ends_with('x')) { 0.48 } else if butt_first { 0.34 } else { 1.3 };
        let post = from.z + reach + 0.8 + 0.15;
        let mut f = punch_form();
        (f["attack_type"], f["style"]["action"], f["style"]["weapon"]) = (json!(kind), json!(kind), json!("right"));
        f["style"]["target"] = json!({"distance":from.x.hypot(post),"angle":(-from.x).atan2(post).to_degrees(),"height":[from.y - 0.2, from.y + 0.2],"radius":0.15});
        f["hits"] = json!([{"time_s":1.0,"min_speed_mps":2.5}]);
        f["style"].as_object_mut().unwrap().remove("strike_bone");
        if kind == "strike" { (f["style"]["strike_bone"], f["hits"][0]["weapon_end"]) = (json!("prop_tip"), json!("butt")); }
        call(&mut s, "submit_production_intent", f).unwrap();
        for frame in (0..=120).step_by(2) {
            let z = 0.8 - 0.8 * (std::f32::consts::PI * ((frame as f32 - 40.) / 40.).clamp(0., 1.)).cos();
            s.stacks[0].base.set_bone_key(root, f64::from(frame) / 60., Transform { translation: at.translation + Vec3::Z * z, ..at }, 1e-5);
        }
        key(&mut s, &[("upperarm_l", 78, [0.; 3]), ("upperarm_l", 120, [6., 0., 0.])]);
        mark(&mut s, 1.0);
        s
    };
    let codes = |s: &mut AnimSession| -> Vec<String> {
        let v = call(s, "run_production_checks", json!({})).unwrap();
        let row = v["clips"][0]["checks"].as_array().unwrap().iter().find(|r| r["check"] == "hit_contact").unwrap().clone();
        row["problems"].as_array().unwrap().iter().map(|p| p["code"].as_str().unwrap().to_string()).collect()
    };
    // Correct butt contact still passes. This fixture translates a frozen, planted body 1.6 m.
    for tip_end in [Value::Null, json!("+y")] {
        let mut s = lunge(true, tip_end, "strike");
        let v = call(&mut s, "run_production_checks", json!({})).unwrap();
        let rows = v["clips"][0]["checks"].as_array().unwrap();
        assert!(rows.iter().any(|r| r["check"] == "hit_contact" && r["status"] == "passed"));
        let bad: Vec<_> = rows.iter().flat_map(|r| r["problems"].as_array().unwrap()).collect();
        for code in ["frozen_travel", "double_skate"] {
            assert!(bad.iter().any(|p| p["code"] == code && p["severity"] == "P0"));
        }
        assert!(bad.iter().all(|p| matches!(p["code"].as_str(),
            Some("frozen_travel" | "double_skate" | "foot_skate" | "propulsion" | "limb_lock"))), "{bad:?}");
        never_leaves(&mut s, "planted_butt_lunge");
    }
    // The same blow with the blade. Calling the blade the butt, or the width of the weapon its length, changes nothing.
    for tip_end in [Value::Null, json!("+y"), json!("-y"), json!("+x"), json!("-x")] {
        let mut s = lunge(false, tip_end.clone(), "strike");
        let c = codes(&mut s);
        assert!(!c.is_empty() && c.iter().all(|c| c == "weapon_end"), "{tip_end}: {c:?}");
        never_leaves(&mut s, "blade_named_butt");
    }
    // Nor does a butt become the point of a thrust.
    let mut s = lunge(true, json!("-y"), "thrust");
    assert_eq!(codes(&mut s), ["weapon_end"]);
    // A staff has no edge, and either end is a club.
    for end in [Value::Null, json!("butt")] { call(&mut holder("Atk_Punch", "staff"), "submit_production_intent", form(end)).unwrap(); }
}

fn codes(s: &mut AnimSession, check: &str) -> Vec<String> {
    check_row(s, check).1["problems"].as_array().unwrap().iter().map(|p| p["code"].as_str().unwrap().to_string()).collect()
}

/// A bird held `up` metres off the ground, whose wings sweep `beat` degrees either way twice in two seconds.
fn flight(action: &str, speed: Option<f32>, up: f32, beat: f32) -> AnimSession {
    let mut form = idle_form("winged", "none");
    form["style"]["action"] = json!(action);
    if let Some(v) = speed { form["style"]["ground_speed_mps"] = json!(v); }
    let mut s = made(bird(), if action == "idle" { "Idle" } else { "Walk_Fwd" }, 120, &[("head", 0, [0.; 3]), ("head", 60, [0., 4., 0.]), ("head", 120, [0.; 3])], form);
    for f in (0..=120).step_by(5) {
        let a = beat * (f as f32 / 60. * std::f32::consts::TAU).sin();
        key(&mut s, &[("wing_l_01", f, [0., 0., a]), ("wing_r_01", f, [0., 0., -a])]);
    }
    shift(&mut s, "pelvis", &[(0, [0., up, 0.]), (30, [0., up + 0.02, 0.]), (60, [0., up, 0.]), (90, [0., up + 0.02, 0.]), (120, [0., up, 0.])]);
    s
}

#[test]
fn a_bird_in_the_air_is_held_to_its_flight_instead_of_its_feet() {
    for (action, speed) in [("idle", None), ("walk", Some(2.2))] {
        let mut s = flight(action, speed, 0.5, 35.);
        passed(&mut s);
        assert_eq!(check_row(&mut s, "support").1["status"], "not_applicable");
        assert_eq!(check_row(&mut s, "floor_contact").1["status"], "passed");
    }
    let refuse = |name: &str, mut s: AnimSession, code: &str| {
        let c = codes(&mut s, "finalize_motion");
        assert!(c.iter().any(|c| c == code), "{name}: {c:?}");
        never_leaves(&mut s, name);
    };
    refuse("stiff_wings", flight("idle", None, 0.5, 0.), "wing_beat_deg");
    refuse("too_low", flight("idle", None, 0.1, 35.), "flight_clearance_pct");
    refuse("no_speed", flight("walk", None, 0.5, 35.), "flight_speed_mps");
    refuse("standing_still", flight("walk", Some(0.), 0.5, 35.), "flight_speed_mps");
    let mut one_wing = flight("idle", None, 0.5, 35.);
    key(&mut one_wing, &(0..=120).step_by(5).map(|f| ("wing_r_01", f, [0.; 3])).collect::<Vec<_>>());
    refuse("one_wing", one_wing, "wing_beat_deg");
    // Through the floor.
    let mut sunk = flight("idle", None, 0.5, 35.);
    shift(&mut sunk, "pelvis", &[(60, [0., -0.2, 0.])]);
    assert!(failed(&mut sunk).contains(&"finalize_motion".to_string()));
    never_leaves(&mut sunk, "sunk_bird");
}

#[test]
fn nothing_that_walks_gets_off_the_ground_by_hovering() {
    for (rig, model, hip) in [("human", human(), "pelvis"), ("quadruped", beast(), "pelvis"), ("multiped", spider(), "body"), ("quadruped", chassis(), "body")] {
        let name = model.name.clone();
        for (action, clip) in [("idle", "Idle"), ("walk", "Walk_Fwd")] {
            let mut form = idle_form(rig, "none");
            form["style"]["action"] = json!(action);
            if action == "walk" { form["style"]["ground_speed_mps"] = json!(1.); }
            let mut s = made(model.clone(), clip, 120, &[], form);
            shift(&mut s, hip, &[(0, [0., 0.5, 0.]), (60, [0., 0.52, 0.]), (120, [0., 0.5, 0.])]);
            let (clip, row) = check_row(&mut s, "finalize_motion");
            assert!(clip["status"] != "passed" && row["status"] != "passed", "{name} {action}: {row:#}");
            never_leaves(&mut s, &format!("hover_{name}_{action}"));
        }
        // Nor by calling itself a bird.
        assert!(call(&mut session(model, "Idle", 120, &[]), "submit_production_intent", idle_form("winged", "none")).unwrap_err().contains("style.rig"), "{name}");
    }
}

#[test]
fn a_leg_run_into_the_body_is_measured_on_every_rig() {
    const SWAY: &[(&str, u32, [f32; 3])] = &[("head", 0, [0.; 3]), ("head", 60, [2., 3., 0.]), ("head", 120, [0.; 3])];
    passed(&mut made(chassis(), "Idle", 120, SWAY, idle_form("quadruped", "none")));
    let leg = [("leg_front_l_01", 0, [0.; 3]), ("leg_front_l_01", 50, [-50., -150., 0.]), ("leg_front_l_01", 70, [-50., -150., 0.]), ("leg_front_l_01", 120, [0.; 3])];
    let mut s = made(chassis(), "Idle", 120, &[SWAY, &leg].concat(), idle_form("quadruped", "none"));
    let c = codes(&mut s, "finalize_motion");
    assert!(c.contains(&"penetration_cm".to_string()), "{c:?}");
    never_leaves(&mut s, "leg_in_hull");
    // A person keeps the limits of a person.
    let arm = [("upperarm_r", 0, [0.; 3]), ("upperarm_r", 60, [-35., 0., 40.]), ("upperarm_r", 120, [0.; 3]),
        ("lowerarm_r", 0, [0.; 3]), ("lowerarm_r", 60, [-20., 115., 0.]), ("lowerarm_r", 120, [0.; 3])];
    let mut s = made(human(), "Idle", 120, &[IDLE, &arm].concat(), idle_form("human", "none"));
    shift(&mut s, "lowerarm_r", &[(60, [0.3, 0., 0.])]);
    let c = codes(&mut s, "finalize_motion");
    assert!(c.contains(&"penetration_cm".to_string()), "{c:?}");
    never_leaves(&mut s, "arm_in_chest");
}

fn sting_form(rig: &str) -> Value {
    json!({"purpose":"앞에 선 적의 몸통에 침을 깊이 찔러 넣는다","attack_type":"thrust","loop":false,"hits":[{"time_s":0.6,"strike_bone":"stinger_02","min_speed_mps":2.5}],
        "style":{"preset":"civilian","action":"thrust","rig":rig,"weapon":"none","target":{"distance":1.1,"angle":0,"height":[0.05,1.0],"radius":0.2}}})
}
/// The needle goes back, then `reach` metres out of the body between frames 30 and `until`.
fn sting(reach: f32, until: u32, form: Value) -> AnimSession {
    let mut s = made(spider(), "Atk_Inject", 90, &[("head", 0, [0.; 3]), ("head", 24, [-6., 0., 0.]), ("head", 38, [5., 0., 0.]), ("head", 90, [0.; 3])], form);
    shift(&mut s, "stinger_01", &[(0, [0.; 3]), (24, [0., 0., -0.1]), (30, [0., 0., -0.1]), (until, [0., 0., reach]), (until + 6, [0., 0., reach]), (88, [0.; 3])]);
    s
}

#[test]
fn a_creature_stings_with_the_part_it_names() {
    let mut s = sting(0.36, 39, sting_form("multiped"));
    let v = call(&mut s, "run_production_checks", json!({})).unwrap();
    assert_eq!(v["status"], "passed", "{:#}", v["clips"][0]["checks"]);
    for (name, reach, until, code) in [("sting_short", 0.1, 39, "contact"), ("sting_slow", 0.36, 60, "contact")] {
        let mut s = sting(reach, until, sting_form("multiped"));
        assert!(codes(&mut s, "hit_contact").contains(&code.to_string()), "{name}");
        never_leaves(&mut s, name);
    }
    // In time, but pushed rather than stabbed.
    let mut s = sting(0.26, 39, sting_form("multiped"));
    shift(&mut s, "stinger_01", &[(30, [0., 0., 0.18]), (39, [0., 0., 0.3])]);
    assert!(codes(&mut s, "hit_contact").contains(&"first_speed_m_s".to_string()));
    never_leaves(&mut s, "pushed");
    // The needle lies across the way it goes: its flank lands, not its end.
    let mut s = sting(0.5, 39, sting_form("multiped"));
    key(&mut s, &[("stinger_02", 0, [0.; 3]), ("stinger_02", 24, [0., 90., 0.]), ("stinger_02", 60, [0., 90., 0.]), ("stinger_02", 90, [0.; 3])]);
    assert!(codes(&mut s, "hit_contact").contains(&"tip".to_string()));
    never_leaves(&mut s, "flat_needle");

    let refuse = |model: anim_core::Model, form: Value, word: &str| {
        let e = ask(model, "Atk_Inject", form).err().unwrap();
        assert!(e.contains(word), "{word}: {e}");
    };
    let mut open = sting_form("multiped");
    open["hits"][0].as_object_mut().unwrap().remove("strike_bone");
    refuse(spider(), open, "strike_bone");
    // A person needs a weapon to thrust, and cannot borrow the rule of the beasts.
    let mut hand = sting_form("human");
    hand["hits"][0]["strike_bone"] = json!("hand_r");
    refuse(human(), hand.clone(), "충돌");
    hand["hits"][0].as_object_mut().unwrap().remove("strike_bone");
    refuse(human(), hand, "충돌");
    let mut beast = sting_form("multiped");
    beast["hits"][0]["strike_bone"] = json!("hand_r");
    refuse(human(), beast, "style.rig");
}

#[test]
fn only_a_many_legged_creature_stabs_and_not_with_its_head_or_body() {
    let refuse = |model: anim_core::Model, form: Value, word: &str| {
        let e = ask(model, "Atk_Inject", form.clone()).err().unwrap_or_else(|| panic!("taken: {form}"));
        assert!(e.contains(word), "{word}: {e}");
    };
    // A hound, a hawk and a drone ram. Naming the bone in the style, or only the hit a thrust, opens no side door.
    for (model, rig, bone) in [(beast as fn() -> anim_core::Model, "quadruped", "head"), (beast, "quadruped", "neck_01"), (bird, "winged", "head"), (drone, "flying", "turret"), (plant, "nonhuman", "bloom")] {
        let mut form = sting_form(rig);
        form["hits"][0]["strike_bone"] = json!(bone);
        refuse(model(), form.clone(), "다족형");
        form["style"]["strike_bone"] = json!(bone);
        refuse(model(), form.clone(), "다족형");
        (form["attack_type"], form["style"]["action"], form["hits"][0]["type"]) = (json!("strike"), json!("strike"), json!("thrust"));
        refuse(model(), form.clone(), "다족형(multiped)만");
        (form["attack_type"], form["style"]["action"], form["style"]["rig"]) = (json!("thrust"), json!("thrust"), json!("multiped"));
        form["hits"][0].as_object_mut().unwrap().remove("type");
        refuse(model(), form, "style.rig");
        let mut s = session(model(), "Atk_Inject", 90, &[]);
        let mut style = sting_form(rig)["style"].clone();
        style["strike_bone"] = json!(bone);
        assert!(call(&mut s, "lock_motion_style", style).unwrap_err().contains("다족형"), "{rig}");
    }
    for bone in ["head", "body", "root", "prop_tip"] {
        let mut form = sting_form("multiped");
        form["hits"][0]["strike_bone"] = json!(bone);
        refuse(spider(), form, "뻗어 나온 본");
    }
    let mut style = sting_form("multiped")["style"].clone();
    style["strike_bone"] = json!("head");
    assert!(call(&mut session(spider(), "Atk_Inject", 90, &[]), "lock_motion_style", style).unwrap_err().contains("뻗어 나온 본"));
    let mut leg = sting_form("multiped");
    leg["hits"][0]["strike_bone"] = json!("leg_l1_03");
    ask(spider(), "Atk_Inject", leg).unwrap();
}

#[test]
fn every_sting_names_its_own_part() {
    let mut form = sting_form("multiped");
    form["hits"] = json!([{"time_s":0.6,"strike_bone":"stinger_02","min_speed_mps":2.5}, {"time_s":1.6,"strike_bone":"stinger_02","min_speed_mps":2.5}]);
    let twice = |form: Value| {
        let mut s = made(spider(), "Atk_Jab2", 150, &[("head", 0, [0.; 3]), ("head", 24, [-6., 0., 0.]), ("head", 38, [5., 0., 0.]), ("head", 84, [-6., 0., 0.]), ("head", 98, [5., 0., 0.]), ("head", 150, [0.; 3])], form);
        shift(&mut s, "stinger_01", &[(0, [0.; 3]), (24, [0., 0., -0.1]), (30, [0., 0., -0.1]), (39, [0., 0., 0.36]), (45, [0., 0., 0.36]),
            (84, [0., 0., -0.1]), (90, [0., 0., -0.1]), (99, [0., 0., 0.36]), (105, [0., 0., 0.36]), (148, [0.; 3])]);
        s
    };
    let mut s = twice(form.clone());
    let v = call(&mut s, "run_production_checks", json!({})).unwrap();
    assert_eq!(v["status"], "passed", "{:#}", v["clips"][0]["checks"]);
    for k in 0..2 {
        let mut open = form.clone();
        open["hits"][k].as_object_mut().unwrap().remove("strike_bone");
        let word = format!("hits {}번 strike_bone", k + 1);
        // The bone of the other blow, or of the style, is not lent to this one.
        for lent in [Value::Null, json!("stinger_02")] {
            open["style"]["strike_bone"] = lent;
            let e = ask(spider(), "Atk_Jab2", open.clone()).err().unwrap();
            assert!(e.contains(&word) && !e.contains(&format!("hits {}번", 2 - k)), "{e}");
        }
        // Nor after the intent was taken.
        let mut s = twice(form.clone());
        s.stacks[0].production_intent.as_mut().unwrap()["form"]["hits"][k].as_object_mut().unwrap().remove("strike_bone");
        let v = call(&mut s, "run_production_checks", json!({})).unwrap();
        assert!(v["clips"][0]["failed"].as_array().unwrap().contains(&json!("intent")) && v.to_string().contains(&word), "{v:#}");
        never_leaves(&mut s, &format!("sting_unnamed_{k}"));
    }
}

/// A turn of the whole body from right to left with the arm out, so that a knife whose edge looks left cuts.
fn cut(deg: f32) -> AnimSession {
    let form = json!({"purpose":"앞에 선 적의 옆구리를 단검으로 크게 벤다","attack_type":"slash","loop":false,"hits":[{"time_s":0.8,"min_speed_mps":8}],
        "style":{"preset":"knight","action":"slash","rig":"human","weapon":"left","min_speed_mps":8,"target":{"distance":0.75,"height":[0.3,1.7],"radius":0.22}}});
    let mut s=made(knife(deg), "Atk_Finisher", 90, &[("root", 0, [0.; 3]), ("root", 41, [0., -100., 0.]), ("root", 52, [0., 60., 0.]), ("root", 90, [0., 60., 0.])], form);
    // The blade touches at 0.737 s. Keep the edge test independent of the trace regression.
    s.stacks[0].markers[0].time=0.70;
    s
}

#[test]
fn a_knife_in_the_skin_cuts_with_its_edge_and_is_no_club() {
    let mut s = cut(90.);
    let row = check_row(&mut s, "hit_contact").1;
    assert_eq!(row["status"], "passed", "{row:#}");
    assert!(row["measured"]["first_side"] == "outer" && row["measured"]["edge_error_deg"].as_f64().unwrap() < 15., "{row:#}");
    for (name, deg, side) in [("flat_up", 0., "flat"), ("flat_down", 180., "flat"), ("back", 270., "back_spine")] {
        let mut s = cut(deg);
        let row = check_row(&mut s, "hit_contact").1;
        assert_eq!((&row["status"], &row["measured"]["first_side"]), (&json!("failed"), &json!(side)), "{name} {row:#}");
        never_leaves(&mut s, name);
    }
    let mut s = cut(65.);
    assert_eq!(codes(&mut s, "hit_contact"), ["edge_error_deg"]);
    never_leaves(&mut s, "leaning_edge");

    let mut club = punch_form();
    club["style"]["weapon"] = json!("left");
    for bone in ["weapon_l", "weapon_l_b", "hand_l"] {
        club["style"]["strike_bone"] = json!(bone);
        assert!(ask(knife(90.), "Atk_Punch", club.clone()).err().unwrap().contains("날 있는 무기"), "{bone}");
    }
    // A square stick is a club, and a bare hand cuts nothing.
    club["style"]["strike_bone"] = json!("weapon_l");
    ask(grown("weapon_l", "hand_l", true), "Atk_Punch", club).unwrap();
    let mut slash = json!({"purpose":"앞에 선 적의 옆구리를 막대로 크게 벤다","attack_type":"slash","loop":false,"hits":[{"time_s":0.8,"min_speed_mps":8}],
        "style":{"preset":"knight","action":"slash","rig":"human","weapon":"left","min_speed_mps":8,"target":{"distance":0.75,"height":[0.3,1.7],"radius":0.22}}});
    let mut s = made(grown("weapon_l", "hand_l", true), "Atk_Finisher", 90, &[("root", 0, [0.; 3]), ("root", 41, [0., -100., 0.]), ("root", 52, [0., 60., 0.])], slash.clone());
    assert!(codes(&mut s, "finalize_motion").contains(&"weapon".to_string()));
    never_leaves(&mut s, "stick_as_knife");
    slash["style"]["weapon"] = json!("none");
    ask(human(), "Atk_Finisher", slash).err().unwrap();
}

const SWING: &[(&str, u32, [f32; 3])] = &[("Bell", 0, [0.; 3]), ("Bell", 45, [0., 0., 3.]), ("Bell", 90, [0.; 3]), ("Bell", 135, [0., 0., -3.]), ("Bell", 180, [0.; 3])];

#[test]
fn a_body_built_without_arms_owes_only_what_it_has() {
    let idle = |extra: &[(&str, u32, [f32; 3])]| made(bell(false), "Idle", 180, &[SWING, extra].concat(), idle_form("human", "none"));
    let mut s = idle(&[]);
    passed(&mut s);
    assert_eq!(check_row(&mut s, "analyze_upper_body").1["status"], "not_applicable");
    assert_eq!(check_row(&mut s, "check_body_limits").1["status"], "passed");
    let refuse = |name: &str, mut s: AnimSession, code: &str| {
        let c = codes(&mut s, "finalize_motion");
        assert!(c.iter().any(|c| c == code), "{name}: {c:?}");
        never_leaves(&mut s, name);
    };
    // Everything below and around the missing arms is still owed.
    let mut hover = idle(&[]);
    shift(&mut hover, "Hips", &[(0, [0., 0.3, 0.]), (180, [0., 0.3, 0.])]);
    refuse("bell_hover", hover, "support_pct");
    let mut slide = idle(&[]);
    shift(&mut slide, "Hips", &[(0, [0.; 3]), (20, [0.6, 0., 0.]), (180, [0.; 3])]);
    refuse("bell_slide", slide, "slip_cm_30fps");
    let mut pop = idle(&[("Bell", 60, [0., 60., 0.]), ("Bell", 61, [0.; 3])]);
    assert!(failed(&mut pop).contains(&"review_motion".to_string()));
    never_leaves(&mut pop, "bell_pop");
    refuse("bell_open_loop", idle(&[("Bell", 180, [0., 0., 12.])]), "max_rot_diff_deg");
    let mut sunk = idle(&[]);
    shift(&mut sunk, "Hips", &[(0, [0.; 3]), (90, [0., -0.1, 0.]), (180, [0.; 3])]);
    refuse("bell_sunk", sunk, "floor_cm");
}

#[test]
fn arms_nobody_named_are_still_arms() {
    // The same arms under names that say nothing, and a pair of horns that could be some.
    let mut nameless = human();
    for (i, b) in nameless.skeleton.bones.iter_mut().enumerate() {
        if ["clavicle", "arm", "hand"].iter().any(|k| b.name.contains(k)) { b.name = format!("part_{i}"); }
    }
    for (name, model, top) in [("nameless", nameless, "head"), ("horned", bell(true), "Bell")] {
        let mut s = made(model, "Idle", 120, &[(top, 0, [0.; 3]), (top, 60, [0., 3., 0.]), (top, 120, [0.; 3])], idle_form("human", "none"));
        assert_ne!(check_row(&mut s, "analyze_upper_body").1["status"], "not_applicable", "{name}");
    }
    let mut s = made(human(), "Idle", 120, IDLE, idle_form("human", "none"));
    assert_eq!(check_row(&mut s, "analyze_upper_body").1["status"], "passed");
}

#[test]
fn reactions_cannot_hide_evasion_and_walking_cannot_hide_a_run() {
    for action in ["hit", "death"] {
        for name in ["Evade_BackStep", "Dodge", "Leap", "Dash", "Retreat", "Jump", "백스텝"] {
            let mut s = session(human(), name, 60, &[]);
            let mut f = gesture_form("none", "none");
            f["style"]["action"] = json!(action);
            assert!(call(&mut s, "submit_production_intent", f).unwrap_err().contains("hit 또는 death"), "{name}");
        }
    }
    let mut s = session(human(), "Run_Fwd", 60, &[]);
    let mut f = idle_form("human", "none");
    f["style"]["action"] = json!("walk");
    f["style"]["ground_speed_mps"] = json!(1.8);
    assert!(call(&mut s, "submit_production_intent", f.clone()).unwrap_err().contains("run으로"));
    f["style"]["action"] = json!("run");
    call(&mut s, "submit_production_intent", f).unwrap();
}

#[test]
fn setup_loop_cannot_declare_motion_over_stationary_feet() {
    let mut f = setup_form(true);
    f["style"]["ground_speed_mps"] = json!(3.6);
    let mut s = made(human(), "Atk_BoilerCharge_Loop", 60, CHARGE, f.clone());
    let v = call(&mut s, "run_production_checks", json!({})).unwrap();
    assert_ne!(v["status"], "passed");
    assert!(v.to_string().contains("planted_slip_cm_30fps"), "{v}");
    f["loop"] = json!(false);
    f["style"]["loop_required"] = json!(false);
    let mut s = session(human(), "Atk_Ready", 60, &[]);
    assert!(call(&mut s, "submit_production_intent", f).is_err());
}

#[test]
fn t05_t06_t12_t27_real_contact_evidence_is_mandatory() {
    let punch = || made(human(), "Atk_Punch", 90, PUNCH, punch_form());
    let mut early = cut(90.);
    early.stacks[0].markers[0].time = 0.75;
    assert_eq!(codes(&mut early, "hit_contact"), ["hit_window"]);
    let mut control = punch();
    passed(&mut control);
    let actual = check_row(&mut control, "hit_contact").1["measured"]["first_s"]
        .as_f64()
        .unwrap();
    for (i, start) in [actual - 0.09, actual - 0.06, actual - 0.03, actual]
        .into_iter()
        .enumerate()
    {
        let mut s = punch();
        call(
            &mut s,
            "add_marker",
            json!({"name":"히트스톱","time":start,"end_time":start+0.04}),
        )
        .unwrap();
        let report = call(&mut s, "run_production_checks", json!({})).unwrap();
        assert_ne!(report["status"], "passed", "{i}");
        assert!(report.to_string().contains("hitstop_hold"));
        never_leaves(&mut s, "false_stop");
    }
    for i in 0..3 {
        let mut s = punch();
        let m = &mut s.stacks[0].markers[0];
        match i {
            0 => m.time = actual + 0.06,
            1 => m.end_time = None,
            _ => m.name = "Hit".into(),
        }
        assert!(codes(&mut s, "hit_contact").contains(&"hit_window".into()));
        never_leaves(&mut s, "trace");
    }
}
#[test]
fn t03_t08_t09_t10_t16_t20_t21_t22_t28_segment_obligations_and_export() {
    let mut form = idle_form("human", "none");
    form["segments"] = json!([{"body_mask":"full","start_s":0.0,"end_s":2.0,"action":"idle"}]);
    let mut s = made(human(), "Idle", 120, IDLE, form.clone());
    passed(&mut s);
    assert_eq!(
        call(&mut s, "get_production_status", json!({})).unwrap()["policy"],
        13
    );
    let before = check_row(&mut s, "finalize_motion").0;
    form["segments"] = json!([{"body_mask":"full","start_s":0.0,"end_s":1.0,"action":"idle"},{"body_mask":"full","start_s":1.0,"end_s":2.0,"action":"idle"}]);
    let mut split = made(human(), "Idle", 120, IDLE, form.clone());
    let after = check_row(&mut split, "finalize_motion").0;
    assert_eq!(before["score"], after["score"]);
    assert_eq!(before["status"], after["status"]);
    for (k, change) in [
        (
            "contacts",
            json!([{"part":"left_hand","on":"surface","start_s":0.0,"end_s":0.5}]),
        ),
        (
            "windows",
            json!([{"kind":"grip_mode","grip_mode":"two_hand_split","start_s":0.1,"end_s":0.3}]),
        ),
    ] {
        let mut next = form.clone();
        next[k] = change;
        let mut bad = session(human(), "Idle", 120, &[]);
        if k == "windows" {
            // Empty hands already contradict the proposed two-hand grip at submission.
            assert!(call(&mut bad, "submit_production_intent", next.clone()).unwrap_err().contains("grip_mode"));
            call(&mut bad, "attach_prop", json!({"bone":"hand_r","builtin":"sword"})).unwrap();
            next["style"]["weapon"] = json!("right");
        }
        call(&mut bad, "submit_production_intent", next).unwrap();
        key(&mut bad, IDLE);
        assert_ne!(
            call(&mut bad, "run_production_checks", json!({})).unwrap()["status"],
            "passed"
        );
        never_leaves(&mut bad, "missing_evidence");
    }
    let mut fake = form.clone();
    fake["style"]["rig"] = json!("winged_quadruped");
    let mut bare = session(human(), "Idle", 120, &[]);
    assert!(call(&mut bare, "submit_production_intent", fake).is_err());
    form["style"]["state"] = json!("wounded");
    for action in ["slide", "tumble", "walk"] {
        let mut v = form.clone();
        v["style"]["action"] = json!(action);
        v["segments"][0]["surface"] = json!("water");
        v["segments"][0]["ignore_floor"] = json!(true);
        assert!(call(&mut bare, "submit_production_intent", v).is_err());
    }
}

#[test]
fn t08_surface_declarations_alone_do_not_establish_geometry() {
    for surface in ["water", "wall", "cover", "stairs_up", "stairs_down"] {
        let mut form=idle_form("human", "none");
        form["style"]["surface"]=json!(surface);
        let mut s=made(human(),"Idle",120,IDLE,form);
        let result=call(&mut s,"run_production_checks",json!({})).unwrap();
        assert_ne!(result["status"],"passed","{surface}");
        assert!(result.to_string().contains("surface_geometry"),"{surface} {result}");
        never_leaves(&mut s, "unknown_surface");
    }
}

#[test]
fn t01_t03_t04_partition_cannot_cover_a_floor_failure() {
    let mut results = vec![];
    for n in [1, 2, 20] {
        let mut form=idle_form("human", "none");
        form["boundary_margin_s"]=json!(1.);
        form["segments"]=json!((0..n).rev().map(|i|json!({
            "start_s":2.*i as f64/n as f64,"end_s":2.*(i+1) as f64/n as f64,
            "body_mask":"full","action":"idle"})).collect::<Vec<_>>());
        let mut s=made(human(),"Idle",120,IDLE,form);
        shift(&mut s,"pelvis",&[(59,[0.;3]), (60,[0.,-0.4,0.]), (61,[0.;3])]);
        let (report,row)=check_row(&mut s,"finalize_motion");
        assert_ne!(report["status"],"passed");
        assert!(row.to_string().contains("floor"),"{row}");
        results.push((report["score"].clone(),row["problems"].clone(),row["measured"].clone()));
        never_leaves(&mut s,"floor_partition");
    }
    assert!(results.windows(2).all(|w|w[0]==w[1]));
}

#[test]
fn audit_side_step_and_slash_segments_keep_clip_obligations() {
    let mut f=idle_form("human","none");
    f["style"]["action"]=json!("walk");
    f["style"]["ground_speed_mps"]=json!(0.);
    f["segments"]=json!([{"body_mask":"full","start_s":0,"end_s":2,"action":"side_step"}]);
    let mut s=made(human(),"Walk",120,IDLE,f);
    let v=call(&mut s,"finalize_motion",json!({})).unwrap();
    assert!(v["issues"].as_array().unwrap().iter().any(|i|i["code"]=="cross" && i["blocking"]==true));
    never_leaves(&mut s,"cross");
    let mut s=session(knife(90.),"Atk_Finisher",90,&[]);
    let input=json!({"preset":"knight","action":"gesture","rig":"human","weapon":"left",
        "segments":[{"body_mask":"full","start_s":0,"end_s":1.5,"action":"slash"}]});
    let mut input=input;
    input["target"]=json!({"distance":0.75,"height":[0.3,1.7],"radius":0.22});
    call(&mut s,"lock_motion_style",input).unwrap();
    assert!(s.stacks[0].slash_intent.is_some());
    let mut s=cut(90.);
    let (_,row)=check_row(&mut s,"finalize_slash");
    assert_eq!(row["status"],"failed");
    assert!(row["problems"].as_array().unwrap().iter().any(|p|p["code"]=="cut_edge"));
    s.stacks[0].slash_intent=None;
    assert_ne!(check_row(&mut s,"validate_slash").1["status"],"passed");
    never_leaves(&mut s,"no_slash");
}

#[test]
fn audit_new_rigs_require_floor_and_bipeds_keep_genre() {
    for rig in ["serpentine","aquatic","amorphous"] {
        let mut s=made(plant(),"Idle",120,POT_SWAY,idle_form(rig,"none"));
        passed(&mut s);
        assert_eq!(check_row(&mut s,"floor_contact").1["status"],"passed");
        let dir=Scratch::new(rig);
        call(&mut s,"export_glb",json!({"path":dir.0.join("plant.glb")})).unwrap();
        for depth in [0.1,0.4] {
            shift(&mut s,"pot",&[(60,[0.,-depth,0.])]);
            assert_eq!(check_row(&mut s,"floor_contact").1["status"],"failed");
            never_leaves(&mut s,"floor");
        }
    }
    let mut f=idle_form("human","none");
    f["style"]["rig"]=json!("biped_digitigrade");
    let mut s=made(human(),"Idle",120,IDLE,f);
    assert!(check_row(&mut s,"score_genre").1["measured"].is_number());
}

#[test]
fn audit_subframe_hitstop_holds_and_releases() {
    let mut f=punch_form();
    f["hits"][0]["hitstop_s"]=json!(0.1);
    let mut keys=vec![];
    for &(bone,frame,start) in PUNCH {
        if matches!(frame,30|36) { continue; }
        keys.push((bone,frame,start));
        if frame!=20 {continue;}
        let at=|n|PUNCH.iter().find(|k|k.0==bone&&k.1==n).map(|k|k.2);
        let end=at(30).unwrap();
        for i in 28..=34 {
            let mut r=std::array::from_fn(|j|start[j]+(end[j]-start[j])*8./9.);
            r[0]+=0.6*(i%2) as f32;
            keys.push((bone,i,r));
        }
        keys.extend([(bone,36,end),(bone,42,at(36).unwrap_or(end))]);
    }
    let mut s=made(human(),"Atk_Punch",90,&keys,f.clone());
    let (report,contact)=check_row(&mut s,"hit_contact");
    assert!((contact["measured"]["first_s"].as_f64().unwrap()-0.4575).abs()<1e-5,"{contact}");
    assert_eq!(report["status"],"passed","{} {contact}",report["failed"]);
    for (a,b) in [(29.,35.),(22.,27.)] {
        let mut delayed=made(human(),"Atk_Punch",90,&keys,f.clone());
        call(&mut delayed,"add_marker",json!({"name":"HitStop","time":a/60.,"end_time":b/60.})).unwrap();
        assert!(failed(&mut delayed).contains(&"hitstop_hold".into()));
    }
    let mut fake=made(human(),"Atk_Punch",90,PUNCH,f);
    assert!(codes(&mut fake,"hit_contact").contains(&"hitstop_hold".into()));
}

#[test]
fn audit_fast_weapon_uses_strictest_segment_limit() {
    for action in ["hit","death"] {
        let mut f=idle_form("human","left");
        f["loop"]=json!(false);
        f["style"]["action"]=json!(action);
        f["segments"]=json!([{"body_mask":"full","start_s":0,"end_s":1.5,"action":"gesture"}]);
        let mut s=made(knife(90.),"Test",90,&[("root",0,[0.;3]),("root",41,[0.;3]),
            ("root",49,[0.,140.69272,0.]),("root",90,[0.,140.69272,0.])],f);
        let (_,r)=check_row(&mut s,"hidden_attack");
        assert_eq!(r["status"],"failed","{r}");
        assert!((r["measured"].as_f64().unwrap()-11.2405).abs()<0.01,"{r}");
        never_leaves(&mut s,"hidden_attack");
    }
}

#[test]
fn stage5a_required_local_global_and_ground() {
    let mut form=idle_form("human","none");
    form["style"]["required"]=json!(["spine_rom","two_hand_spacing"]);
    form["segments"]=json!([
        {"body_mask":"full","start_s":0.,"end_s":1.,"action":"idle","stance":"upright","local_required":["pelvis_height","spine_rom"]},
        {"body_mask":"full","start_s":1.,"end_s":2.,"action":"idle","stance":"crouched","local_required":["pelvis_height","quadruped_phase"]}]);
    let mut s=made(human(),"Idle",120,IDLE,form.clone());
    let result=call(&mut s,"finalize_motion",json!({})).unwrap();
    let segments=&result["policy13"]["segments"];
    assert_eq!(segments[0]["results"]["pelvis_height"]["status"],"ideal","{segments}");
    assert_eq!(segments[1]["results"]["pelvis_height"]["status"],"outside");
    assert_eq!(segments[0]["protected_margin_s"],0.);
    let issues=result["issues"].as_array().unwrap();
    assert!(issues.iter().any(|x|x["code"]=="local.pelvis_height"&&x["severity"]=="P1"));
    assert!(issues.iter().any(|x|x["code"]=="local.quadruped_phase"&&x["severity"]=="UNVERIFIED"));
    assert!(!issues.iter().any(|x|x["code"]=="style.spine_rom"||x["code"]=="style.two_hand_spacing"));
    form["segments"][1]["stance"]=json!("upright");
    form["segments"][1]["local_required"]=form["segments"][0]["local_required"].clone();
    let mut split=made(human(),"Idle",120,IDLE,form.clone());
    form["segments"].as_array_mut().unwrap().pop();
    form["segments"][0]["end_s"]=json!(2.);
    let mut whole=made(human(),"Idle",120,IDLE,form);
    let a=call(&mut split,"finalize_motion",json!({})).unwrap();
    let b=call(&mut whole,"finalize_motion",json!({})).unwrap();
    for k in ["score","required","coverage","issues","policy13"]{assert_eq!(a[k],b[k],"{k}");}
    for (rig,model,parts) in [
        ("human",human(),vec!["left_hand","right_hand","left_knee","right_knee","pelvis","trunk"]),
        ("quadruped",beast(),vec!["left_front_foot","right_front_foot","left_hind_foot","right_hind_foot"])]{
        let mut form=idle_form(rig,"none");
        form["contacts"]=parts.iter().map(|p|json!({"part":p,"on":"ground","start_s":0.,"end_s":0.5})).collect();
        let mut s=made(model,"Idle",120,IDLE,form);
        let v=call(&mut s,"finalize_motion",json!({})).unwrap();
        let failures:Vec<_>=v["issues"].as_array().unwrap().iter().filter(|i|i["code"]=="contact").collect();
        assert!(failures.iter().all(|i|i["severity"]=="P1"),"{failures:?}");
        assert_eq!(failures.len(),if rig=="human"{6}else{0},"{failures:?}");
    }
}
#[test]
fn stage5a_t02_t09_t10_t15_t17_still_legs_cannot_borrow_upper_body_motion(){
    for (action,gait) in [("side_step","alternate"),("walk","antalgic"),("run","alternate")] {
        let mut form=idle_form("human","none");
        form["style"]["action"]=json!(action);
        form["style"]["ground_speed_mps"]=json!(if action=="run"{100.}else{0.});
        if action=="side_step"{form["style"]["preset"]=json!("golem");}
        if action=="walk"{form["style"]["state"]=json!("wounded");}
        form["segments"]=json!([
            {"body_mask":"lower_body","start_s":0.,"end_s":2.,"action":action,"side":"left","gait":gait,"local_required":["flight_fraction"]},
            {"body_mask":"upper_body","start_s":0.,"end_s":2.,"arm_posture":"relaxed"}]);
        let mut s=made(human(),"Move",120,IDLE,form);
        let v=call(&mut s,"finalize_motion",json!({})).unwrap();
        let issues=v["issues"].as_array().unwrap();
        assert!(issues.iter().any(|i|i["code"]=="local.flight_fraction"&&i["severity"]=="UNVERIFIED"),"{issues:?}");
        assert!(issues.iter().any(|i|i["blocking"]==true&&i["code"]=="steps"),"{issues:?}");
        if action=="side_step"{assert!(issues.iter().any(|i|i["code"]=="cross"));}
    }
}
#[test]
fn stage5a_t06_t07_t11_t27_each_hit_has_its_own_contact_and_speed(){
    let mut form=punch_form();
    form["hits"]=json!([{"time_s":0.47,"min_speed_mps":2.},{"time_s":0.67,"min_speed_mps":2.}]);
    let mut s=made(human(),"Atk_Punch",90,PUNCH,form.clone());
    let report=call(&mut s,"run_production_checks",json!({})).unwrap();
    let hits:Vec<_>=report["clips"][0]["checks"].as_array().unwrap().iter().filter(|r|r["check"]=="hit_contact").collect();
    assert_eq!(hits.len(),2);
    assert_eq!(hits[0]["status"],"passed");
    assert_eq!(hits[1]["status"],"failed");
    assert_ne!(hits[0]["measured"]["speed_m_s"],hits[1]["measured"]["speed_m_s"]);
    for invalid in ["charge_hold","feint","counter","mixed","grab"]{
        let mut bad=form.clone();
        bad["segments"]=json!([{"body_mask":"full","start_s":0.,"end_s":1.5,"action":invalid}]);
        assert!(call(&mut session(human(),"Atk_Punch",90,&[]),"submit_production_intent",bad).is_err(),"{invalid}");
    }
}
#[test]
fn stage5a_t16_t21_t24_new_receipt_and_equipment_cannot_reuse_pass(){
    let mut s=armed_idle();
    passed(&mut s);
    s.props[0].visible=false;
    never_leaves(&mut s,"hidden");
    s.props[0].visible=true;
    let left=s.model.as_ref().unwrap().skeleton.find_bone_by_name("hand_l").unwrap();
    s.props[0].socket_bone=left;
    never_leaves(&mut s,"swapped");
    let mut s=session(human(),"Atk_Punch",90,PUNCH);
    call(&mut s,"submit_production_intent",punch_form()).unwrap();
    mark(&mut s,0.47);
    key(&mut s,&[("head",14,[0.,4.0001,0.])]);
    assert!(failed(&mut s).contains(&"submission".into()));
    call(&mut s,"duplicate_clip",json!({"name":"Atk_Punch_Copy"})).unwrap();
    s.active_stack=Some(1);
    assert!(!s.stacks[1].has_chat_intent());
    never_leaves(&mut s,"tiny_edit_copy");
}

#[test]
fn stage5a_contact_boundary(){
    let mut f=punch_form();
    f["hits"][0]["time_s"]=json!(0.5);
    f["hits"][0]["hitstop_s"]=json!(0.1);
    f["style"]["required"]=json!(["hitstop_hold"]);
    let mut keys=vec![];
    for &(bone,frame,start) in PUNCH {
        if matches!(frame,30|36) { continue; }
        keys.push((bone,frame,start));
        if frame!=20 {continue;}
        let at=|n|PUNCH.iter().find(|k|k.0==bone&&k.1==n).map(|k|k.2);
        let end=at(30).unwrap();
        for i in 29..=35 {
            let mut r=std::array::from_fn(|j|start[j]+(end[j]-start[j])*9./10.);
            r[0]+=0.02*(i%2) as f32;
            keys.push((bone,i,r));
        }
        keys.extend([(bone,37,end),(bone,42,at(36).unwrap_or(end))]);
    }


    f["style"]["target"]["radius"]=json!(0.21);
    let mut s=made(human(),"Atk_Punch",90,&keys,f.clone());
    let (report,contact)=check_row(&mut s,"hit_contact");
    assert!((contact["measured"]["first_s"].as_f64().unwrap()*60.-28.).abs()<1e-8);
    assert_eq!(contact["measured"]["hitstop_hold"],true);
    assert_eq!(report["status"],"passed","{}",report["failed"]);
    f["hits"][0].as_object_mut().unwrap().remove("hitstop_s");
    for delay in [1.,1.55,2.] {
        let mut s=made(human(),"Atk_Punch",90,&keys,f.clone());
        call(&mut s,"add_marker",json!({"name":"HitStop","time":(28.+delay)/60.,"end_time":(34.+delay)/60.})).unwrap();
        assert_eq!(failed(&mut s).is_empty(),delay==1.);
    }
}
#[test]
fn stage5a_t09_t17_slide_and_lower_floor_cannot_hide_drag(){
    let mut form=idle_form("human","none");
    form["style"]["floor_y"]=json!(-0.099);
    let mut s=session(human(),"Idle",120,&[]);
    assert!(call(&mut s,"submit_production_intent",form).unwrap_err().contains("floor_y"));
    let mut form=idle_form("human","none");
    form["style"]["action"]=json!("slide");
    form["loop"]=json!(false);
    let mut s=made(human(),"Slide",120,IDLE,form);
    shift(&mut s,"pelvis",&[(0,[0.;3]),(120,[0.,0.,1.])]);
    let v=call(&mut s,"finalize_motion",json!({})).unwrap();
    assert!(v["issues"].as_array().unwrap().iter().any(|i|i["blocking"]==true && matches!(i["code"].as_str(),Some("double_skate"|"frozen_travel"|"foot_skate"|"propulsion"))),"{}",v["issues"]);
}

#[test]
fn stage5b_strike_segment_uses_the_clip_or_hit_target() {
    for per_hit in [false, true] {
        let mut form = punch_form();
        form["style"]["segments"] = json!([{"start_s":0,"end_s":1.5,"body_mask":"full",
            "action":"strike","phase":"active","local_required":["tip_speed"]}]);
        if per_hit {
            form["hits"][0]["target"] = form["style"].as_object_mut().unwrap().remove("target").unwrap();
        }
        let mut s = made(human(), "Atk_Punch", 90, PUNCH, form);
        let v = call(&mut s, "validate_motion", json!({})).unwrap();
        let row = &v["policy13"]["segments"][0];
        assert!(row["composition_error"].is_null(), "{}", row["composition_error"]);
        assert_eq!(v["status"], "passed", "{}", v["issues"]);
        assert!(row["signals"]["tip_speed"].as_f64().unwrap() > 5.);
        assert_eq!(row["results"]["tip_speed"]["status"], "ideal");
    }
}

#[test]
fn stage5b_tip_follows_the_selected_weapon_and_never_switches_hands() {
    let sample = |model, weapon: &str, side: &str, prop: bool| {
        let mut s = session(model, "Idle", 120, &[]);
        if prop {
            call(&mut s, "attach_prop", json!({"bone":"hand_r","builtin":"sword"})).unwrap();
        }
        let mut style = idle_form("human",weapon)["style"].clone();
        style["segments"] = json!([{"start_s":0,"end_s":2,"body_mask":"full","action":"idle",
            "side":side,"local_required":["tip_speed","tip_accel_brake"]}]);
        call(&mut s, "lock_motion_style", style).unwrap();
        key(&mut s, &[("hand_l",0,[0.;3]),("hand_l",60,[55.,0.,0.]),("hand_l",120,[0.;3]),
                       ("hand_r",0,[0.;3]),("hand_r",60,[15.,0.,0.]),("hand_r",120,[0.;3])]);
        let v = call(&mut s, "validate_motion", json!({})).unwrap();
        let row = &v["policy13"]["segments"][0];
        assert!(row["composition_error"].is_null(), "{}", row["composition_error"]);
        for id in ["tip_speed", "tip_accel_brake"] {
            assert_eq!(row["results"][id]["status"], "ideal", "{weapon} {side} {id}");
        }
        for k in ["accel_m_s2","brake_m_s2"] {
            assert!(row["signals"]["tip_accel_brake"][k].as_f64().unwrap() > 0.);
        }
        row["signals"]["tip_speed"].as_f64().unwrap()
    };
    let l = sample(knife(90.), "left", "left", false);
    let r = sample(grown("weapon_r", "hand_r", true), "right", "right", false);
    assert!(l > r && r > 0.);
    // Copy the left knife's joints and rigid blade onto the other hand.
    // The right blade comes last, so always picking the first shaft cannot pass.
    let pair = || {
        let mut model = knife(90.);
        let s = &mut model.skeleton;
        let left = s.find_bone_by_name("weapon_l").unwrap();
        let right = s.bones.len();
        let hand = s.find_bone_by_name("hand_r").unwrap();
        for suffix in ["", "_a", "_b"] {
            let src = s.find_bone_by_name(&format!("weapon_l{suffix}")).unwrap();
            let mut bone = s.bones[src].clone();
            bone.name = format!("weapon_r{suffix}");
            // Match the single-knife controls in world space, including the
            // different bind rotations of the left and right hands.
            let parent = if suffix.is_empty() {
                let left_hand = s.bones[left].parent.unwrap();
                let basis = s.bones[hand].inverse_bind * s.bones[left_hand].inverse_bind.inverse();
                bone.rest_local.translation = basis.transform_vector3(bone.rest_local.translation);
                bone.rest_local.rotation = Quat::from_mat4(&basis) * bone.rest_local.rotation;
                hand
            } else { right };
            bone.parent = Some(parent);
            bone.inverse_bind = bone.rest_local.to_mat4().inverse() * s.bones[parent].inverse_bind;
            s.bones.push(bone);
        }
        let shift = s.bones[right].inverse_bind.inverse() * s.bones[left].inverse_bind;
        let mesh = &mut model.primitives[0];
        let base = mesh.vertices.len();
        // The fixture's final six vertices and eight triangles are the blade.
        for i in base-6..base {
            let mut v = mesh.vertices[i];
            assert_eq!(v.joints[0] as usize, left);
            v.joints[0] = right as u32;
            v.position = shift.transform_point3(Vec3::from(v.position)).to_array();
            mesh.vertices.push(v);
        }
        for i in mesh.indices.len()-24..mesh.indices.len() {
            mesh.indices.push(mesh.indices[i] + 6);
        }
        model
    };
    for (hand, expected) in [("left",l),("right",r)] {
        for weapon in [hand, "dual"] {
            let value = sample(pair(), weapon, hand, false);
            assert!((value - expected).abs() < 1e-5, "{weapon} {hand} {value} vs {expected}");
        }
    }
    assert!((sample(pair(), "dual", "both", false) - l).abs() < 1e-5);
    assert!(sample(grown("weapon_l", "hand_l", false), "left", "left", false) > 0.);

    assert!((sample(knife(90.), "two_hand", "left", false) - l).abs() < 1e-5);
    // If an axis cannot be determined, a blade on the opposite hand must
    // not supply the missing evidence.
    let mut ambiguous = pair();
    for suffix in ["a","b"] {
        let sk = &mut ambiguous.skeleton;
        let index = sk.find_bone_by_name(&format!("weapon_r_{suffix}")).unwrap();
        sk.bones[index].name = format!("helper_{suffix}");
    }
    let right = ambiguous.skeleton.find_bone_by_name("weapon_r").unwrap();
    let origin = ambiguous.skeleton.bones[right].inverse_bind.inverse().w_axis.truncate();
    for v in &mut ambiguous.primitives[0].vertices {
        if v.joints[0] as usize == right {
            v.position = origin.to_array();
        }
    }
    let mut s = session(ambiguous, "Idle", 120, &[]);
    let mut style = idle_form("human", "dual")["style"].clone();
    style["segments"] = json!([{"start_s":0,"end_s":2,"body_mask":"full","action":"idle",
        "side":"right","local_required":["tip_speed"]}]);
    call(&mut s, "lock_motion_style", style).unwrap();
    key(&mut s, IDLE);
    let v = call(&mut s, "validate_motion", json!({})).unwrap();
    assert_eq!(v["policy13"]["segments"][0]["results"]["tip_speed"]["status"], "unverified");
    assert!(v["issues"].as_array().unwrap().iter().any(|i|
        i["code"]=="local.tip_speed" && i["severity"]=="UNVERIFIED" && i["blocking"]==true));
    let attached = sample(human(), "right", "right", true);
    assert!(attached > 0.);
    assert!((sample(knife(90.), "left", "left", true) - l).abs() < 1e-5);
    for (side, expected) in [("left",l),("right",attached),("both",l.max(attached))] {
        assert!((sample(knife(90.), "dual", side, true) - expected).abs() < 1e-5);
    }
}

#[test]
fn audit_fractional_end_is_checked_once_at_sixty_fps() {
    let check = |duration, y| {
        let mut s = session(plant(), "Idle", 60, &[]);
        s.stacks[0].base.duration = duration;
        call(&mut s, "submit_production_intent", idle_form("nonhuman", "none")).unwrap();
        let root = s.model.as_ref().unwrap().skeleton.bones[0].rest_local;
        let clip = &mut s.stacks[0].base;
        clip.set_bone_key(0, 1., root, 1e-6);
        clip.set_bone_key(0, duration, Transform { translation: root.translation + Vec3::Y * y, ..root }, 1e-6);
        let result = call(&mut s, "run_production_checks", json!({})).unwrap();
        let floor = result["clips"][0]["checks"].as_array().unwrap().iter()
            .find(|r| r["check"] == "floor_contact").unwrap_or_else(|| panic!("{}", result["clips"][0]["failed"]));
        if y < 0. {
            assert_eq!(floor["status"], "failed", "{duration} {floor}");
            assert_eq!(floor["problems"][0]["frame"], 61);
            assert_eq!(call(&mut s, "get_production_status", json!({})).unwrap()["clips"][0]["can_export"], false);
        } else {
            assert_eq!(floor["status"], "passed", "{duration} {floor}");
        }
        result["clips"][0]["failed"].clone()
    };
    for duration in [1.003, 1.005] {
        check(duration, -0.010);
    }
    assert_eq!(check(1.005, 0.010), check(1.012, 0.010));
}

#[test]
fn audit_constraint_only_arm_round_trips_in_both_formats() {
    use anim_core::{export_fbx, export_glb, load_clips_for_skeleton, Clip, ConstraintKind, FbxPreset, LayerStack, RigConstraint};
    let dir = Scratch::new("aim_roundtrip");
    let mut model = plant();
    model.skeleton.bones[2].name = "Arm1".into();
    let origin = model.skeleton.compute_world_matrices(&model.skeleton.rest_pose())[2].w_axis.truncate();
    let mut aim = RigConstraint::new_aim("Aim", 2, origin + Vec3::Z, 0.);
    if let ConstraintKind::AimLookAt { target_keys, .. } = &mut aim.kind {
        target_keys.push((1., origin + Vec3::Z + Vec3::X));
    }
    let mut stack = LayerStack::from_base(Clip::new_empty("Aim", 1., 60.));
    stack.constraints.push(aim);
    assert!(stack.base.tracks.is_empty());
    for ext in ["fbx", "glb"] {
        let path = dir.0.join(format!("arm.{ext}"));
        let stacks = std::slice::from_ref(&stack);
        if ext == "glb" {
            export_glb(&path, &model, stacks).unwrap();
        } else {
            export_fbx(&path, &model, stacks, FbxPreset::Unreal).unwrap();
        }
        let clips = load_clips_for_skeleton(&path, &model.skeleton).unwrap();
        let arm = clips[0].tracks.iter().find(|t| t.bone_index == 2).unwrap();
        assert!(arm.rotations.len() >= 3);
        assert!(arm.rotations.windows(2).all(|w| w[0].1.dot(w[1].1) >= 0.));
        for (time, expected) in [(0., 0.), (0.5, 26.5651), (1., 45.)] {
            let q = clips[0].sample_track_transform(2, time).unwrap().1.unwrap();
            let deg = (q * Vec3::Z).x.asin().to_degrees();
            assert!((deg - expected).abs() < 0.002, "{ext} {time}: {deg}");
        }
    }
}

#[test]
fn audit_time_contact_rejects_a_lift_only_at_the_fractional_endpoint() {
    for (fps, end, lift) in [(30., 0.505, 0.06), (60., 1.005, 0.10)] {
        for dy in [0., lift] {
            let mut s = session(human(), "Greeting", 60, &[]);
            s.stacks[0].base.fps = fps;
            s.stacks[0].base.duration = end;
            let mut form = gesture_form("none", "none");
            form["contacts"] = json!([{"part":"left_foot","on":"ground","start_s":0.,"end_s":end}]);
            call(&mut s, "submit_production_intent", form).unwrap();
            for arm in ["upperarm_l", "upperarm_r"] {
                key(&mut s, &[(arm, 0, [0.; 3]), (arm, 15, [0., 0., 10.]), (arm, 30, [0.; 3])]);
            }
            let root = s.model.as_ref().unwrap().skeleton.bones[0].rest_local;
            let clip = &mut s.stacks[0].base;
            clip.set_bone_key(0, end - 0.005, root, 1e-6);
            clip.set_bone_key(0, end, Transform { translation: root.translation + Vec3::Y * dy, ..root }, 1e-6);
            let v = call(&mut s, "validate_motion", json!({})).unwrap();
            let contact = v["checks"].as_array().unwrap().iter().find(|c| c["code"] == "contact").unwrap();
            let range = &contact["value"]["surface_range_m"];
            eprintln!("contact {fps}fps {end}s +{dy}m {} {range}", v["status"]);
            assert_eq!(v["status"], if dy == 0. { "passed" } else { "blocked" }, "{}", v["issues"]);
            assert_eq!(contact["passed"], dy == 0.);
            assert!((range[1].as_f64().unwrap() - range[0].as_f64().unwrap() - f64::from(dy)).abs() < 0.0002);
            assert_eq!(v["issues"].as_array().unwrap().iter().any(|i| i["code"] == "contact" && i["blocking"] == true), dy > 0.);
        }
    }
}

#[test]
fn audit_time_rounded_duration_does_not_amplify_foot_noise_or_shift_acceleration() {
    for fps in [30., 60.] {
        for end in [0.3666667, 0.4666667, 0.5666667, 0.766667] {
            let grid = (end * f64::from(fps)).round() / f64::from(fps);
            let measure = |duration| {
                let mut s = session(human(), "Idle", 60, &[]);
                s.stacks[0].base.fps = fps;
                s.stacks[0].base.duration = duration;
                call(&mut s, "submit_production_intent", idle_form("human", "none")).unwrap();
                key(&mut s, &[("spine_02", 0, [0.; 3]), ("spine_02", 4, [3., 0., 0.]), ("spine_02", 20, [0.; 3])]);
                // One micrometre of position noise around a rounded frame boundary.
                // The control merges the two keys at the exact frame. The rounded
                // copy keeps both so an extra grid sample would magnify that noise.
                let skel = &s.model.as_ref().unwrap().skeleton;
                let root = skel.bones[0].rest_local;
                let clip = &mut s.stacks[0].base;
                clip.set_bone_key(0, 0., root, 1e-10);
                clip.set_bone_key(0, grid, root, 1e-10);
                clip.set_bone_key(0, duration, Transform { translation: root.translation + Vec3::X * 1e-6, ..root }, 1e-10);
                let d = anim_core::dynamics::analyze_dynamics(skel, &s.stacks[0], None, &skel.rest_pose(), &[0]);
                let v = call(&mut s, "validate_motion", json!({})).unwrap();
                let value = |code| v["checks"].as_array().unwrap().iter().find(|c| c["code"] == code)
                    .unwrap()["value"]["value"].as_f64().unwrap();
                (d.frames, value("slip_cm_30fps"), d.ball_ground_slip_cm.unwrap(), value("accel_pct"))
            };
            let control = measure(grid);
            let rounded = measure(end);
            eprintln!("rounded {fps}fps {end}s (frames, slip, ball, accel) {control:?} -> {rounded:?}");
            assert_eq!(rounded.0, control.0);
            assert!(rounded.1 < 0.001 && rounded.2 < 0.001);
            assert!((rounded.1 - control.1).abs() < 0.001 && (rounded.2 - control.2).abs() < 0.001);
            assert!((rounded.3 - control.3).abs() < 0.001 && rounded.3 < 50.);
        }
    }
}
