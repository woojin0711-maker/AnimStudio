//! Entirely synthetic. Environment-dependent scenarios run in one test process.
#[allow(dead_code)]
#[path = "common/production_fixture.rs"]
mod fixture;
use anim_core::AnimSession;
use fixture::*;
use serde_json::{json, Value};
use std::{
    fs,
    io::{Cursor, Write},
};
fn synthetic() -> Value {
    let scale = |n: usize| json!({"unit":vec![1.;n],"center":vec![0.;n],"scale":vec![1.;n]});
    let inv: Vec<_> = (0..29)
        .map(|i| {
            let mut r = [0.; 29];
            r[i] = 1.;
            r
        })
        .collect();
    json!({"columns":"duration_s root_speed_norm root_accel_peak_g root_jerk_peak pelvis_bob_norm pelvis_yaw_rom_deg spine_rom_deg spine_vel_p95_dps upperarm_rom_max upperarm_vel_p95_dps elbow_rom_max elbow_mean_l elbow_mean_r thigh_rom_max knee_rom_max knee_min_deg hand_speed_norm arm_leg_antiphase_r_mean flight_frac double_stance_slide_m ldlj_mean proximal_distal_lag_ms energy_coupling_ratio torso_to_limb_ratio ballistic_peak_to_mean low_activity_frac stance_foot_slip_p90_cm30 elbow_reverse_min_deg knee_reverse_min_deg".split_whitespace().collect::<Vec<_>>(),
 "window_columns":"root_v_norm_mean root_v_norm_peak root_a_g_p95 pelvis_bob_norm pelvis_yaw_rate_p95 spine_rom spine_vel_p95 upperarm_rom_max upperarm_vel_p95 elbow_rom_max elbow_mean thigh_rom_max knee_rom_max knee_min hand_v_norm_peak ldlj_win stance_slip_cm30 active_joint_frac".split_whitespace().collect::<Vec<_>>(),
 "k":5,"sc":scale(29),"wsc":scale(18),"family":{"idle":{"mu":vec![0.;29],"inv":inv}},
 "thresholds":[1,1,1,1,1,1],"hard":[1,1],"q24":[1,1]})
}
fn archive(names: &[&str], header: &str, x: f32) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for name in names {
        zip.start_file(
            *name,
            zip::write::FileOptions::default().compression_method(zip::CompressionMethod::Deflated),
        )
        .unwrap();
        zip.write_all(b"\x93NUMPY\x01\x00").unwrap();
        zip.write_all(&(header.len() as u16).to_le_bytes()).unwrap();
        zip.write_all(header.as_bytes()).unwrap();
        for _ in 0..90 {
            zip.write_all(&x.to_le_bytes()).unwrap()
        }
    }
    zip.finish().unwrap().into_inner()
}
fn detail(s: &mut AnimSession) -> Value {
    s.execute_rpc("analyze_manifold", &json!({})).unwrap()
}
const HEADER: &str = "{'descr': '<f4', 'fortran_order': False, 'shape': (5, 18), }\n";
// The model directory is process-wide, including in the spawned scoring thread.
static ENV: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn installed(tag: &str) -> Scratch {
    let d = Scratch::new(tag);
    fs::write(d.0.join("gate.json"), synthetic().to_string()).unwrap();
    fs::write(
        d.0.join("windows.npz"),
        archive(&["anchors.npy"], HEADER, 0.),
    )
    .unwrap();
    std::env::set_var("ANIMSTUDIO_MANIFOLD_DIR", &d.0);
    d
}

#[test]
fn conditions_are_optional_and_do_not_change_the_gate() {
    let _guard = ENV.lock().unwrap();
    let d = installed("conditions");
    let mut s = session(human(), "Idle", 120, IDLE);
    let old = detail(&mut s);
    assert_eq!(old["fixed_metrics"]["state"], "no_reference");
    let validate = |s: &mut AnimSession| {
        let mut v = s.execute_rpc("validate_motion", &json!({})).unwrap();
        v.as_object_mut().unwrap().remove("manifold");
        v
    };
    let baseline = validate(&mut s);
    let config = d.0.join("gate.json");
    let mut pack = synthetic();
    pack["conditions_v1"] = json!({"giant_m":100,"duration_s":[1,4],"speed_mps":[10,20],
        "activity_pct":[10,90],"cells":{"biped_humanoid/idle/medium/still":{
            "upperarm_rom_max":{"n":20,"p05":200,"p95":210},
            "knee_rom_max":{"n":19,"p05":200,"p95":210}}}});
    fs::write(&config, pack.to_string()).unwrap();
    let now = detail(&mut s);
    assert_eq!(now["fixed_metrics"]["state"], "matched", "{now}");
    let rows = &now["fixed_metrics"]["axes"];
    assert_eq!(rows[1]["state"], "low");
    assert_eq!(rows[5]["state"], "small_sample");
    assert!(rows[5]["range"].is_null());
    assert_eq!(now["auxiliary_activity"]["reference_pct"], json!([10.,90.]));
    assert_eq!(now["m4"], old["m4"]);
    assert_eq!(now["m2"], old["m2"]);
    assert_eq!(validate(&mut s), baseline);
    pack["conditions_v1"]["speed_mps"] = json!([3,1]);
    fs::write(&config, pack.to_string()).unwrap();
    assert_eq!(detail(&mut s)["reason"], "pack_invalid");
    assert_eq!(validate(&mut s), baseline);
}

#[cfg(windows)]
#[test]
fn transient_locked_pack_retries_without_replacing_files() {
    let _guard = ENV.lock().unwrap();
    let d = installed("manifold_retry");
    let mut s = session(human(), "Idle", 120, IDLE);
    // A Windows byte-range lock allows metadata access but fails the data read.
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(d.0.join("windows.npz"))
        .unwrap();
    file.lock().unwrap();
    let failed = detail(&mut s);
    assert_eq!(failed["state"], "unavailable");
    assert_eq!(failed["reason"], "pack_invalid");
    file.unlock().unwrap();
    assert_eq!(detail(&mut s)["state"], "ready");
}

#[test]
fn missing_hand_in_glb_excludes_that_side_from_antiphase() {
    let _guard = ENV.lock().unwrap();
    let d = installed("manifold_hand");
    // Only the right side has correlated upper-arm and thigh swings.
    // Flex the left elbow to keep a complete, moving hand in the windows.
    let keys = [
        ("upperarm_r", 0, [0.; 3]),
        ("upperarm_r", 60, [30., 0., 0.]),
        ("thigh_r", 0, [0.; 3]),
        ("thigh_r", 60, [-30., 0., 0.]),
        ("lowerarm_l", 0, [0.; 3]),
        ("lowerarm_l", 60, [0., 40., 0.]),
    ];
    for missing in [false, true] {
        let mut model = human();
        if missing {
            let i = model.skeleton.find_bone_by_name("hand_r").unwrap();
            model.skeleton.bones[i].name = "unmapped_tip".into();
        }
        let path = d.0.join(if missing {
            "no_hand_r.glb"
        } else {
            "complete.glb"
        });
        anim_core::io::export_glb(&path, &model, &[]).unwrap();
        let mut s = session(anim_core::io::load_model(&path).unwrap(), "Idle", 60, &keys);
        let result = detail(&mut s);
        assert_eq!(result["state"], "ready", "{result}");
        let mask = result["m2"]["missing"].as_array().unwrap();
        for axis in ["elbow_mean_r", "arm_leg_antiphase_r_mean"] {
            assert_eq!(mask.contains(&json!(axis)), missing, "{result}");
        }
    }
}

#[test]
fn local_pack_boundaries_and_read_only_verdict() {
    let _guard = ENV.lock().unwrap();
    let d = Scratch::new("manifold");
    let set = |p: &std::path::Path| std::env::set_var("ANIMSTUDIO_MANIFOLD_DIR", p);
    let mut s = session(human(), "Idle", 120, IDLE);
    let call = |s: &mut AnimSession, n: &str| s.execute_rpc(n, &json!({})).unwrap();
    set(&d.0);
    let before = s.stacks.clone();
    let rev = s.history.revision();
    assert_eq!(detail(&mut s)["reason"], "pack_missing");
    let baseline = call(&mut s, "validate_motion");
    assert!(baseline.get("manifold").is_none());
    let final_before = call(&mut s, "finalize_motion");
    let config = d.0.join("gate.json");
    let npz = d.0.join("windows.npz");
    let names = ["anchors.npy"];
    let good = archive(&names, HEADER, 0.);
    fs::write(&config, synthetic().to_string()).unwrap();
    let invalid = |s: &mut AnimSession| {
        let v = detail(s);
        assert_eq!(v["reason"], "pack_invalid", "{v}");
        assert!(!v.to_string().contains("gate.json"))
    };
    invalid(&mut s);
    for bytes in [
        vec![1, 2],
        archive(&["anchors.npy", "anchors.npy"], HEADER, 0.),
        archive(&["../file.npy"], HEADER, 0.),
        archive(&["compact.npy"], HEADER, 0.),
        archive(&names, &" ".repeat(4097), 0.),
        archive(
            &names,
            &HEADER.replace("5, 18", "18446744073709551616, 18"),
            0.,
        ),
        archive(&names, &HEADER.replace("5, 18", "18, 5"), 0.),
        archive(&names, &HEADER.replace("5, 18", "4, 18"), 0.),
        archive(&names, &HEADER.replace("<f4", ">f4"), 0.),
        archive(&names, HEADER, f32::NAN),
        archive(&names, HEADER, f32::INFINITY),
    ] {
        fs::write(&npz, bytes).unwrap();
        invalid(&mut s)
    }
    fs::write(&npz, &good).unwrap();
    for i in 0..7 {
        let mut v = synthetic();
        match i {
            0 => v["columns"].as_array_mut().unwrap().swap(0, 1),
            1 => v["family"]["idle"]["inv"][0][1] = json!(1),
            2 => v["family"]["idle"]["inv"][0][0] = json!(-1),
            3 => v["k"] = json!(4),
            4 => v["sc"]["unit"][0] = json!(0),
            5 => v["window_columns"].as_array_mut().unwrap().swap(0, 1),
            _ => v["wsc"]["scale"][0] = json!(-1),
        }
        fs::write(&config, v.to_string()).unwrap();
        invalid(&mut s)
    }
    let mut bad = call(&mut s, "validate_motion");
    assert_eq!(bad["manifold"]["reason"], "pack_invalid");
    bad.as_object_mut().unwrap().remove("manifold");
    assert_eq!(bad, baseline);
    fs::write(&config, synthetic().to_string()).unwrap();
    let v = detail(&mut s);
    assert_eq!(v["state"], "ready", "{v}");
    assert_eq!(v["sample_count"], 61);
    let mut verdict = call(&mut s, "validate_motion");
    let summary = verdict.as_object_mut().unwrap().remove("manifold").unwrap();
    assert_eq!(summary["m4"]["score"], v["m4"]["score"]);
    assert_eq!(verdict, baseline);
    assert_eq!(call(&mut s, "finalize_motion"), final_before);
    assert_eq!(s.history.revision(), rev);
    assert_eq!(s.stacks, before);
    assert!(s
        .execute_rpc("analyze_manifold", &json!({"family":"idle"}))
        .is_err());
    fs::write(&npz, archive(&names, HEADER, 1.)).unwrap();
    assert_ne!(detail(&mut s)["pack_id"], v["pack_id"]);
    fs::write(&npz, b"broken").unwrap();
    invalid(&mut s);
    fs::write(&npz, good).unwrap();
    for path in [d.0.join(".."), "relative".into(), r"\\server\share".into()] {
        set(&path);
        invalid(&mut s)
    }
    set(&d.0);
    for (mut session, reason) in [
        (session(beast(), "Idle", 120, &[]), "non_biped"),
        (session(human(), "Idle", 26, &[]), "too_short"),
        (session(human(), "Idle", 120, &[]), "static_candidate"),
    ] {
        assert_eq!(detail(&mut session)["reason"], reason)
    }
    let mut partial = session(human(), "Unclassified", 120, IDLE);
    partial.stacks[0].base.fps = 30.;
    assert_eq!(detail(&mut partial)["state"], "partial");
    let mut no_arms = session(human(), "Idle", 120, IDLE);
    for b in &mut no_arms.model.as_mut().unwrap().skeleton.bones {
        if b.name.starts_with("upperarm") {
            b.name = format!("unmapped_{}", b.name);
        }
    }
    assert_eq!(detail(&mut no_arms)["reason"], "no_complete_window");
    let mut no_window = session(human(), "Idle", 120, &[]);
    shift(&mut no_window, "root", &[(0, [0.; 3]), (120, [0., 0., 1.])]);
    for b in &mut no_window.model.as_mut().unwrap().skeleton.bones {
        if b.name.starts_with("hand") {
            b.name = "missing".into()
        }
    }
    assert_eq!(detail(&mut no_window)["reason"], "no_complete_window");
}
