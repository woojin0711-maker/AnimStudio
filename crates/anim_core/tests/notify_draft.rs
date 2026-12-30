#[allow(dead_code)]
#[path = "common/production_fixture.rs"]
mod fixture;
use anim_core::AnimSession;
use fixture::*;
use serde_json::{json, Value};

fn read(s: &mut AnimSession) -> Value {
    call(s, "export_notifies", json!({"auto_draft":true})).unwrap()
}
fn pulse(s: &mut AnimSession, bone: &str) {
    shift(
        s,
        bone,
        &[
            (0, [0.; 3]),
            (59, [0.; 3]),
            (60, [0.2, 0., 0.]),
            (160, [0.2, 0., 0.]),
        ],
    )
}

#[test]
fn legacy_points_and_states_are_unchanged_and_static_has_no_suggestions() {
    let mut s = session(human(), "Still", 120, &[]);
    let draft = read(&mut s);
    assert_eq!(draft["clips"][0]["notifies"], json!([]));
    assert!(!draft["clips"][0]["notes"].as_array().unwrap().is_empty());
    s.stacks[0].add_marker(0.5, "A");
    s.stacks[0].add_range_marker(1., 1.5, "B");
    let expected = json!({"format":"UE5_Unity_AnimNotifies_v1","generator":"AnimStudio","clips":[{"clip":"Still","duration":2.0,"fps":60.0,"notifies":[
 {"name":"A","kind":"Notify","start_sec":0.5,"end_sec":0.5,"start_frame":30,"end_frame":30},
 {"name":"B","kind":"NotifyState","start_sec":1.0,"end_sec":1.5,"start_frame":60,"end_frame":90}]}]});
    for args in [json!({}), json!({"auto_draft":false})] {
        assert_eq!(call(&mut s, "export_notifies", args).unwrap(), expected);
    }
    let before = s.stacks.clone();
    for args in [
        json!({"auto_draft":"yes"}),
        json!({"apply_to_clip":true}),
        json!({"auto_draft":true,"preset":"x"}),
        json!({"auto_draft":true,"target_fps":0}),
        json!({"auto_draft":true,"preset":"custom","offsets_ms":{"attack_duration":0}}),
        json!({"auto_draft":true,"preset":"custom","offsets_ms":{"typo":0}}),
        json!({"auto_draft":true,"clips":"all"}),
    ] {
        assert!(call(&mut s, "export_notifies", args).is_err());
    }
    assert_eq!(before, s.stacks);
}

#[test]
fn same_frame_manual_wins_and_replace_clear_undo_redo_are_one_step() {
    let mut s = session(human(), "Pulse", 160, &[]);
    pulse(&mut s, "hand_r");
    s.stacks[0].add_marker(56. / 60., "AttackWindow");
    s.stacks[0].add_marker(0., "Footstep_foot_l");
    let before = s.stacks.clone();
    let args = json!({"auto_draft":true,"apply_to_clip":true});
    let v = call(&mut s, "export_notifies", args.clone()).unwrap();
    assert_eq!(v["clips"][0]["signal"], "extremity");
    let fast = s.stacks.clone();
    assert_eq!(
        fast[0]
            .markers
            .iter()
            .filter(|m| m.name == "AttackWindow")
            .count(),
        1
    );
    assert_eq!(fast[0].markers.iter().filter(|m| !m.auto_draft).count(), 2);
    assert_eq!(
        call(&mut s, "export_notifies", args).unwrap()["changed"],
        false
    );
    call(
        &mut s,
        "export_notifies",
        json!({"auto_draft":true,"apply_to_clip":true,"preset":"heavy_deliberate"}),
    )
    .unwrap();
    let heavy = s.stacks.clone();
    assert_ne!(fast, heavy);
    call(
        &mut s,
        "export_notifies",
        json!({"auto_draft":true,"apply_to_clip":true,"clear_auto_draft":true}),
    )
    .unwrap();
    assert_eq!(s.stacks, before);
    for expected in [&heavy, &fast, &before] {
        s.undo().unwrap();
        assert_eq!(&s.stacks, expected)
    }
    for expected in [&fast, &heavy, &before] {
        s.redo().unwrap();
        assert_eq!(&s.stacks, expected)
    }
}

#[test]
fn quadruped_and_body_only_and_weapon_bone() {
    let mut s = session(beast(), "Step", 120, &[]);
    shift(
        &mut s,
        "front_foot_l",
        &[
            (0, [0.; 3]),
            (15, [0., 0.2, 0.]),
            (29, [0., 0.2, 0.]),
            (30, [0.; 3]),
            (120, [0.; 3]),
        ],
    );
    let v = read(&mut s);
    let steps: Vec<_> = v["clips"][0]["notifies"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|n| n["category"] == "footstep")
        .collect();
    assert_eq!(steps.len(), 1, "{v}");
    assert_eq!(steps[0]["source_bone"], "front_foot_l");
    assert_eq!(steps[0]["start_frame"], 29);
    let mut s = session(
        plant(),
        "Turn",
        120,
        &[("bloom", 59, [0.; 3]), ("bloom", 60, [90., 0., 0.])],
    );
    assert_eq!(read(&mut s)["clips"][0]["signal"], "body_rms");
    let mut s = session(plant(), "Edge", 160, &[]);
    pulse(&mut s, "bloom");
    s.model
        .as_mut()
        .unwrap()
        .skeleton
        .bones
        .last_mut()
        .unwrap()
        .name = "weapon_tip".into();
    assert_eq!(read(&mut s)["clips"][0]["signal"], "weapon_bone");
}

#[test]
fn prop_tip_and_preset_frames_and_custom_rate() {
    let mut s = session(
        human(),
        "Swing",
        160,
        &[("hand_r", 59, [0.; 3]), ("hand_r", 60, [90., 0., 0.])],
    );
    for (b, k) in [("hand_l", "shield"), ("hand_r", "sword")] {
        call(&mut s, "attach_prop", json!({"bone":b,"builtin":k})).unwrap();
    }
    for (preset, parry, voice, retrack, combo, dodge) in [
        ("fast_pressure", 54, 48, 66, 86, 128),
        ("heavy_deliberate", 56, 46, 80, 85, 130),
    ] {
        let v = call(
            &mut s,
            "export_notifies",
            json!({"auto_draft":true,"preset":preset}),
        )
        .unwrap();
        let clip = &v["clips"][0];
        assert_eq!(clip["signal"], "prop_tip");
        let event = |name: &str| {
            clip["notifies"]
                .as_array()
                .unwrap()
                .iter()
                .find(|e| e["name"] == name)
                .unwrap()
        };
        for (name, f) in [
            ("AttackWindow", 56),
            ("ParryWindow", 52),
            ("Voice", voice),
            ("Swing", 52),
            ("StrikeSound", 58),
            ("LockFacing", 56),
            ("Retrack", retrack),
            ("ComboCancel", combo),
            ("DodgeCancel", dodge),
            ("MoveCancel", dodge),
        ] {
            let e = event(name);
            assert_eq!(e["start_frame"], f, "{e}");
            assert_eq!(e["source_bone"], "hand_r");
        }
        assert_eq!(event("AttackWindow")["end_frame"], 64);
        assert_eq!(event("ParryWindow")["end_frame"], parry);
    }
    let custom=call(&mut s,"export_notifies",json!({"auto_draft":true,"preset":"custom","offsets_ms":{"attack":-100,"attack_duration":200},"target_fps":30})).unwrap();
    let attack = custom["clips"][0]["notifies"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["category"] == "attack")
        .unwrap();
    assert_eq!(attack["start_frame"], 27);
    assert_eq!(attack["end_frame"], 33);
    assert_eq!(s.stacks[0].fps(), 60.);
    s.stacks[0].base.fps = 30.;
    assert_eq!(read(&mut s)["clips"][0]["fps"], 30.);
    s.stacks[0].base.fps = 0.;
    assert_eq!(read(&mut s)["clips"][0]["fps"], 60.);
}

#[test]
fn path_requires_approval_and_preview_preserves_it() {
    let mut s = session(human(), "Idle", 120, &[]);
    let dir = Scratch::new("notify_draft");
    let path = dir.0.join("draft.json");
    let params = json!({"auto_draft":true,"path":path});
    assert!(call(&mut s, "export_notifies", params.clone()).is_err());
    assert!(!path.exists());
    call(
        &mut s,
        "submit_production_intent",
        idle_form("human", "none"),
    )
    .unwrap();
    key(&mut s, IDLE);
    let checks = call(&mut s, "run_production_checks", json!({})).unwrap();
    assert_eq!(checks["status"], "passed", "{checks}");
    let draft = read(&mut s);
    call(&mut s, "export_notifies", params).unwrap();
    let written: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    assert_eq!(written["clips"][0]["signal"], draft["clips"][0]["signal"]);
    assert_eq!(written["draft"], true);
}

#[test]
fn empty_preview_describes_missing_clips() {
    let mut s = AnimSession::default();
    let err = call(
        &mut s,
        "export_notifies",
        json!({"auto_draft":true,"apply_to_clip":false}),
    )
    .unwrap_err();
    assert_eq!(err, "클립이 없습니다.");
}

#[test]
fn repeating_quadruped_steps_do_not_fire_attacks() {
    let mut s = session(beast(), "Cycle", 123, &[]);
    let paws = ["front_foot_l", "front_foot_r", "foot_l", "foot_r"];
    for (bone, phase) in paws.into_iter().zip([0, 15, 15, 0]) {
        let keys: Vec<_> = (0..=123)
            .map(|f| {
                let angle = ((f + phase) % 30) as f32 * std::f32::consts::TAU / 30.;
                (f, [0., 0.12 * angle.sin().max(0.), 0.08 * angle.cos()])
            })
            .collect();
        shift(&mut s, bone, &keys);
    }
    let draft = read(&mut s);
    let clip = &draft["clips"][0];
    assert_eq!(clip["signal"], "extremity");
    let rows = clip["notifies"].as_array().unwrap();
    for paw in paws {
        assert_eq!(
            rows.iter()
                .filter(|e| e["category"] == "footstep" && e["source_bone"] == paw)
                .count(),
            4,
            "{paw}"
        );
    }
    assert_eq!(
        rows.iter().filter(|e| e["name"] == "AttackWindow").count(),
        0
    );
    assert_eq!(rows.len(), 16);
    assert_eq!(clip["peaks"], json!([]));

    // A prop socket can be a paw, but its tip is an independent combat signal.
    call(
        &mut s,
        "attach_prop",
        json!({"bone":"front_foot_l","builtin":"sword"}),
    )
    .unwrap();
    let armed = read(&mut s);
    assert_eq!(armed["clips"][0]["signal"], "prop_tip");
    assert!(!armed["clips"][0]["peaks"].as_array().unwrap().is_empty());
}

#[test]
fn single_raised_forepaw_is_an_attack_candidate() {
    let mut s = session(beast(), "Paw", 120, &[]);
    shift(
        &mut s,
        "front_foot_r",
        &[
            (0, [0.; 3]),
            (40, [0.; 3]),
            (50, [0., 0.55, 0.]),
            (51, [0., 0.55, 0.3]),
            (90, [0.; 3]),
        ],
    );
    let v = read(&mut s);
    let hits: Vec<_> = v["clips"][0]["notifies"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["name"] == "AttackWindow")
        .collect();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0]["source_bone"], "front_foot_r");
}

#[test]
fn polearms_and_blunt_weapons_are_recognized() {
    let mut s = session(plant(), "Arc", 160, &[]);
    pulse(&mut s, "bloom");
    for name in [
        "Hammer", "Mace", "Staff", "Dagger", "Lance", "Halberd", "Club", "Scythe",
    ] {
        s.model
            .as_mut()
            .unwrap()
            .skeleton
            .bones
            .last_mut()
            .unwrap()
            .name = format!("{name}_tip");
        assert_eq!(read(&mut s)["clips"][0]["signal"], "weapon_bone", "{name}");
    }
}
