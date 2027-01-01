//! Run the actual stdio server, including fresh processes and the on-disk verifier.
#[allow(dead_code)]
#[path = "../../anim_core/tests/common/production_fixture.rs"]
mod fixture;
use anim_core::hash::{md5, sha256};
use fixture::*;
use serde_json::{json, Value};
use std::{
    fs,
    io::Write,
    path::Path,
    process::{Command, Stdio},
};

const EXE: &str = env!("CARGO_BIN_EXE_anim_mcp");
fn fixture(tag: &str, prop: bool) -> (Scratch, Value) {
    let dir = Scratch::new(tag);
    let model = dir.0.join("body.glb");
    anim_core::io::export_glb(&model, &human(), &[]).unwrap();
    let mut plan = json!({"schema":"anim-contract/1","contract_id":"test","revision":1,
        "model":{"path":"body.glb","sha256":sha256(&fs::read(model).unwrap())},"props":[],
        "clips":[{"name":"Idle","fbx":"Idle.fbx","fps":60,"frames":120,"markers":[{"name":"Breath","time":1.0}],
        "form":idle_form("human",if prop{"right"}else{"none"})}]});
    if prop {
        let file = dir.0.join("knife.glb");
        anim_core::io::export_glb(&file, &knife(0.), &[]).unwrap();
        plan["props"] = json!([{"args":{"path":"knife.glb","bone":"hand_r"},"sha256":sha256(&fs::read(file).unwrap())}]);
    }
    save(&dir, "C.json", &plan);
    (dir, plan)
}
fn save(dir: &Scratch, name: &str, v: &Value) {
    fs::write(dir.0.join(name), v.to_string()).unwrap();
}
fn hash(dir: &Scratch) -> String {
    sha256(&fs::read(dir.0.join("C.json")).unwrap())
}
fn invoke(dir: &Scratch, args: &[&str], requests: Vec<Value>, code: i32) -> Vec<Value> {
    let mut child = Command::new(EXE)
        .current_dir(&dir.0)
        .env("ANIMSTUDIO_RPC_PORT", "1")
        .env("ANIMSTUDIO_MANIFOLD_DIR", dir.0.join("model-pack"))
        .args(["--contract", "C.json"])
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let input = requests
        .iter()
        .map(|r| format!("{r}\n"))
        .collect::<String>();
    let mut stdin = child.stdin.take().unwrap();
    let writer = std::thread::spawn(move || stdin.write_all(input.as_bytes()).unwrap());
    let out = child.wait_with_output().unwrap();
    writer.join().unwrap();
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert_eq!(
        out.status.code(),
        Some(code),
        "{} {}",
        stdout,
        String::from_utf8_lossy(&out.stderr)
    );
    let values: Vec<Value> = stdout
        .lines()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect();
    assert_eq!(values.len(), requests.len().max(1));
    values
}
fn rpc(name: &str, args: Value) -> Value {
    json!({"id":1,"method":"tools/call","params":{"name":name,"arguments":args}})
}
fn author(dir: &Scratch, msg: Vec<Value>) -> Vec<Value> {
    invoke(dir, &["--contract-sha256", &hash(dir)], msg, 0)
}
fn verify(dir: &Scratch, code: i32) -> Value {
    let v = invoke(
        dir,
        &[
            "--verify",
            "--contract-sha256",
            &hash(dir),
            "--project",
            "P.json",
            "--out",
            "out",
        ],
        vec![],
        code,
    );
    if code != 0 {
        assert!(!dir.0.join("out").exists());
    }
    v[0].clone()
}
fn project(dir: &Scratch) -> Value {
    serde_json::from_slice(&fs::read(dir.0.join("P.json")).unwrap()).unwrap()
}
fn store() -> Value {
    rpc("save_project", json!({"path":"P.json"}))
}
fn key_at(b: &str, f: u32, r: [f32; 3]) -> Value {
    rpc(
        "set_bone_pose",
        json!({"bone":b,"time":f as f64/60.,"rotate_by_deg":r,"from":"rest","space":"world"}),
    )
}
fn ok(v: &Value) -> Value {
    assert_eq!(v["result"]["isError"], false, "{v}");
    serde_json::from_str(v["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
}

#[test]
fn tools_hidden_and_refused_directly_and_in_batch() {
    let (dir, _) = fixture("contract_tools", false);
    let blocked = [
        "submit_production_intent",
        "lock_motion_style",
        "lock_slash",
        "new_clip",
        "rename_clip",
        "delete_clip",
        "duplicate_clip",
        "trim_clip",
        "load_model",
        "open_project",
        "create_room",
        "merge_room_clips",
        "close_room",
        "attach_prop",
        "detach_prop",
        "set_prop_transform",
        "set_joint_limit",
        "set_main_joint",
        "add_marker",
        "load_anim",
        "retarget_anim",
        "export_fbx",
        "export_glb",
        "export_bvh",
        "export_usda",
        "export_notifies",
        "batch_export",
        "apply_anim_preset",
        "save_anim_preset",
        "save_mesh_preset",
        "stitch_clips",
        "copy_range",
        "retime_segments",
    ];
    assert_eq!(blocked.len(), 33);
    let mut msg = vec![
        json!({"id":1,"method":"tools/list"}),
        rpc("get_scene_info", json!({})),
        rpc("get_production_status", json!({})),
    ];
    for n in blocked {
        msg.push(rpc(n, json!({})));
        msg.push(rpc("batch", json!({"calls":[{"name":n,"arguments":{}}]})));
    }
    for name in ["make_gait", "compose_motion", "refine_motion"] {
        msg.push(rpc(name, json!({"plan":{"name":"Other","duration":2}})));
    }
    let r = author(&dir, msg);
    let allowed: Vec<Value> = include_str!("fixtures/catalog_24cc216.jsonl")
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .filter(|row| row["forbidden"] == false)
        .map(|mut row| row["tool"].take())
        .collect();
    assert_eq!(allowed.len(), 112);
    let listed = r[0]["result"]["tools"].as_array().unwrap();
    assert_eq!(listed.len(), allowed.len());
    for (actual, expected) in listed.iter().zip(&allowed) {
        assert_eq!(actual, expected, "{}", expected["name"]);
    }
    let names: Vec<_> = r[0]["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["name"].as_str().unwrap())
        .collect();
    assert!(!names
        .iter()
        .any(|n| blocked.contains(n) || n.starts_with("export_")));
    for n in [
        "save_project",
        "set_bone_pose",
        "set_prop_bone_pose",
        "solve_ik",
        "make_gait",
        "compose_motion",
        "refine_motion",
        "capture_viewport",
        "run_production_checks",
        "analyze_manifold",
    ] {
        assert!(names.contains(&n));
    }
    for v in &r[1..3] {
        let scene = ok(v);
        assert_eq!(scene["contract_mode"], true);
        assert_eq!(scene["contract_sha256"], hash(&dir));
        assert_eq!(scene["revision"], 1);
        assert_eq!(scene["contract_id"], "test");
    }
    for v in &r[3..] {
        assert_eq!(v["result"]["isError"], true, "{v}");
        assert!(v.to_string().contains("지휘자"), "{v}");
    }
}

#[test]
fn undo_and_regeneration_keep_planner_inputs() {
    let (dir, mut plan) = fixture("contract_undo", true);
    plan["clips"][0]["form"]["segments"]=json!([{"start_s":0.,"end_s":2.,"body_mask":"full","action":"idle","phase":"cycle"}]);
    save(&dir,"C.json",&plan);
    let r = author(
        &dir,
        vec![
            key_at("head", 20, [1., 2., 0.]),
            rpc("undo", json!({})),
            rpc("undo", json!({})),
            rpc("undo", json!({})),
            store(),
            rpc(
                "compose_motion",
                json!({"plan":{"name":"Idle","duration":2,"fps":60}}),
            ),
            rpc("save_project", json!({"path":"after.json"})),
            key_at("head", 121, [2., 1., 0.]),
            rpc("undo", json!({})),
            store(),
        ],
    );
    ok(&r[0]);
    ok(&r[4]);
    ok(&r[5]);
    ok(&r[6]);
    assert_eq!(r[7]["result"]["isError"], true);
    ok(&r[9]);
    let original = project(&dir);
    let after: Value =
        serde_json::from_slice(&fs::read(dir.0.join("after.json")).unwrap()).unwrap();
    for v in [&original, &after] {
        assert_eq!(v["props"].as_array().unwrap().len(), 1);
        assert_eq!(v["stacks"].as_array().unwrap().len(), 1);
        let st = &v["stacks"][0];
        assert_eq!(st["base"]["duration"], 2.0);
        assert_eq!(st["markers"][0]["name"], "Breath");
        assert_eq!(st["production_intent"]["form"]["style"]["action"], "idle");
        assert_eq!(st["motion_style"]["request"]["segments"],plan["clips"][0]["form"]["segments"]);
        assert_eq!(
            st["production_intent"],
            original["stacks"][0]["production_intent"]
        );
    }
}

#[test]
fn forged_metadata_cannot_clear_a_failure() {
    let (dir, _) = fixture("contract_forge", false);
    ok(&author(&dir, vec![store()])[0]);
    let baseline = verify(&dir, 4);
    let mut p = project(&dir);
    let st = &mut p["stacks"][0];
    st["production_intent"]["form"]["style"]["action"] = json!("gesture");
    st["motion_style"] = json!(false);
    st["markers"] = json!("bad");
    st["lock_history"] = json!(123);
    p["joint_limits"] = json!("bad");
    p["main_joint_overrides"] = json!(0);
    p["colliders"] = json!("bad");
    save(&dir, "P.json", &p);
    let forged = verify(&dir, 4);
    assert_eq!(baseline["clips"][0]["checks"], forged["clips"][0]["checks"]);
    assert!(forged["clips"][0]["failed"]
        .to_string()
        .contains("submission"));
}

#[test]
fn files_and_plan_are_pinned() {
    let (dir, plan) = fixture("contract_pin", true);
    invoke(&dir, &[], vec![], 3);
    let digest = hash(&dir);
    let args = [
        "--verify",
        "--contract-sha256",
        &digest,
        "--project",
        "P.json",
        "--out",
        "out",
    ];
    fs::OpenOptions::new()
        .append(true)
        .open(dir.0.join("C.json"))
        .unwrap()
        .write_all(b" ")
        .unwrap();
    invoke(&dir, &args, vec![], 3);
    save(&dir, "C.json", &plan);
    fs::write(dir.0.join("knife.glb"), b"changed").unwrap();
    invoke(&dir, &args, vec![], 3);
    assert!(!dir.0.join("out").exists());
}

#[test]
fn speed_schema_and_preflight() {
    let (dir, mut plan) = fixture("contract_speed", false);
    let bp = json!({"monsters":{"Laborer":{"clips":{"Walk_Fwd":{"ground_speed_mps":1.22,"confidence":"exact_bs"}}}}});
    save(&dir, "bp_speeds.json", &bp);
    plan["sources"] = json!([{"path":"bp_speeds.json","sha256":sha256(bp.to_string().as_bytes())}]);
    let c = &mut plan["clips"][0];
    c["name"] = json!("Walk_Fwd");
    c["fbx"] = json!("Walk_Fwd.fbx");
    c["speed_source"] = json!({"monster":"Laborer","slot":"Walk_Fwd","confidence":"exact_bs"});
    c["form"]["style"]["action"] = json!("walk");
    c["form"]["style"]["ground_angle"] = json!(0);
    c["form"]["style"]["ground_speed_mps"] = json!(1.24);
    let check = |p: &Value, code| {
        save(&dir, "C.json", p);
        invoke(&dir, &["--verify"], vec![], code);
    };
    check(&plan, 2);
    plan["clips"][0]["speed_override_reason"] = json!("보폭에 맞춘 시안");
    check(&plan, 0);
    plan["clips"][0]["speed_override_reason"] = Value::Null;
    plan["clips"][0]["form"]["style"]["ground_speed_mps"] = json!(1.2322);
    check(&plan, 0);
    for path in [
        "/clips/0/markers/0",
        "/clips/0/form",
        "/clips/0/speed_source",
        "/clips/0",
        "/model",
        "",
    ] {
        let mut p = plan.clone();
        p.pointer_mut(path).unwrap()["unknown"] = json!(true);
        check(&p, 2);
    }
    fs::write(dir.0.join("bp_speeds.json"), b"{}").unwrap();
    check(&plan, 3);
}

fn check_digest(path: &Path, alg: &str, expected: &Value) {
    let bytes = fs::read(path).unwrap();
    let digest = if alg == "SHA256" {
        sha256(&bytes)
    } else {
        md5(&bytes)
    };
    assert_eq!(*expected, digest);
    #[cfg(windows)]
    {
        // Use certutil instead of powershell.exe so pwsh's PSModulePath on CI does not break Get-FileHash.
        let out = Command::new("certutil")
            .arg("-hashfile")
            .arg(path)
            .arg(alg)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "certutil failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let text = String::from_utf8_lossy(&out.stdout);
        let native = text
            .lines()
            .nth(1)
            .expect("certutil hash line")
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect::<String>()
            .to_ascii_lowercase();
        assert_eq!(native, digest);
    }
}

#[test]
fn resume_export_receipt_and_native_hashes() {
    let (dir, _) = fixture("contract_resume", false);
    let pre = invoke(&dir, &["--verify"], vec![], 0);
    assert_eq!(pre[0]["contract_sha256"], hash(&dir));
    for (i, part) in IDLE.chunks(3).enumerate() {
        let mut msg = part
            .iter()
            .map(|&(bone, f, r)| key_at(bone, f, r))
            .collect::<Vec<_>>();
        msg.push(store());
        let digest = hash(&dir);
        let mut args = vec!["--contract-sha256", &digest];
        if i > 0 {
            args.extend(["--project", "P.json"]);
        }
        for v in invoke(&dir, &args, msg, 0) {
            ok(&v);
        }
    }
    verify(&dir, 0);
    let out = dir.0.join("out");
    assert_eq!(out.read_dir().unwrap().count(), 2);
    let receipt: Value =
        serde_json::from_slice(&fs::read(out.join("Idle.fbx.receipt.json")).unwrap()).unwrap();
    check_advisory_independence(&dir, &receipt);
    assert_eq!(receipt["schema"], "anim-receipt/1");
    assert_eq!(receipt["status"], "passed");
    assert_eq!(receipt["policy"], 13);
    assert_eq!(receipt["contract_sha256"], hash(&dir));
    assert!(!receipt["checks"].as_array().unwrap().is_empty());
    assert!(receipt["clip_fingerprint"].is_string());
    check_digest(&out.join("Idle.fbx"), "SHA256", &receipt["fbx_sha256"]);
    check_digest(&out.join("Idle.fbx"), "MD5", &receipt["fbx_md5"]);
    check_digest(Path::new(EXE), "SHA256", &receipt["binary_sha256"]);
    assert_eq!(
        receipt["project_sha256"],
        sha256(&fs::read(dir.0.join("P.json")).unwrap())
    );
}

#[test]
fn missing_duplicate_or_wrong_timing_is_six() {
    let (dir, _) = fixture("contract_invalid", false);
    verify(&dir, 6);
    ok(&author(&dir, vec![store()])[0]);
    let p = project(&dir);
    let st = p["stacks"][0].clone();
    for bad in [json!([]), json!([st, st])] {
        save(&dir, "P.json", &json!({"stacks":bad}));
        verify(&dir, 6);
    }
    for key in ["fps", "duration"] {
        let mut bad = p.clone();
        bad["stacks"][0]["base"][key] = json!(30);
        save(&dir, "P.json", &bad);
        verify(&dir, 6);
    }
}

#[test]
fn unverified_sibling_blocks_the_group_but_single_clip_can_ship() {
    let (dir, mut plan) = fixture("contract_group", false);
    plan["clips"]
        .as_array_mut()
        .unwrap()
        .push(json!({"name":"Atk_Punch","fbx":"Punch.fbx",
        "fps":60,"frames":90,"markers":[],"form":punch_form()}));
    save(&dir, "C.json", &plan);
    let mut msg = IDLE
        .iter()
        .map(|&(bone, f, r)| key_at(bone, f, r))
        .collect::<Vec<_>>();
    msg.push(store());
    for r in author(&dir, msg) {
        ok(&r);
    }
    let report = verify(&dir, 5);
    assert_eq!(report["status"], "unverified");
    assert_eq!(report["clips"][0]["status"], "passed");
    assert!(report["clips"][1]["checks"]
        .as_array()
        .unwrap()
        .iter()
        .any(|r| r["status"] == "unverified"));
    let digest = hash(&dir);
    let args = [
        "--verify",
        "--contract-sha256",
        &digest,
        "--project",
        "P.json",
        "--out",
        "out",
        "--clip",
        "Idle",
    ];
    invoke(&dir, &args, vec![], 0);
    let out = dir.0.join("out");
    assert_eq!(out.read_dir().unwrap().count(), 2);
    assert!(out.join("Idle.fbx.receipt.json").is_file());
    // A collision on the second file during commit must restore the prior FBX.
    let sidecar = out.join("Idle.fbx.receipt.json");
    fs::remove_file(&sidecar).unwrap();
    fs::create_dir(&sidecar).unwrap();
    fs::write(out.join("Idle.fbx"), b"previous").unwrap();
    invoke(&dir, &args, vec![], 5);
    assert_eq!(fs::read(out.join("Idle.fbx")).unwrap(), b"previous");
    assert_eq!(out.read_dir().unwrap().count(), 2);
}

#[test]
fn quadruped_preflight_uses_the_loaded_rig() {
    let (dir, mut plan) = fixture("contract_quadruped", false);
    let body = dir.0.join("body.glb");
    anim_core::io::export_glb(&body, &beast(), &[]).unwrap();
    plan["model"]["sha256"] = json!(sha256(&fs::read(&body).unwrap()));
    save(&dir, "C.json", &plan);
    invoke(&dir, &["--verify"], vec![], 2);
    plan["clips"][0]["form"] = idle_form("quadruped", "none");
    save(&dir, "C.json", &plan);
    invoke(&dir, &["--verify"], vec![], 0);
}

#[test]
fn invalid_options_never_start_an_unlocked_server() {
    for args in [
        vec!["--contract=C.json"],
        vec!["--Contract", "C.json"],
        vec!["--project", "P.json"],
        vec!["--project", "P.json", "--out", "out"],
        vec!["--unknown"],
    ] {
        let out = Command::new(EXE)
            .env("ANIMSTUDIO_RPC_PORT", "1")
            .args(&args)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        let result: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(result["code"], 2);
    }
}

#[test]
fn revisions_require_a_reason_and_fps_matches_generation_limit() {
    let (dir, mut plan) = fixture("contract_revision", false);
    let check = |p: &Value, code| {
        save(&dir, "C.json", p);
        invoke(&dir, &["--verify"], vec![], code);
    };
    plan["revision"] = json!(2);
    check(&plan, 2);
    plan["change_reason"] = json!("  \t\n ");
    check(&plan, 2);
    plan["change_reason"] = json!("상체 전환 구간을 더 촘촘하게 확인합니다.");
    plan["clips"][0]["fps"] = json!(120);
    check(&plan, 0);
    for fps in [121, 144, 240] {
        plan["clips"][0]["fps"] = json!(fps);
        check(&plan, 2);
    }
}

#[test]
fn gltf_models_and_props_are_rejected_before_loading() {
    let (dir, original) = fixture("contract_gltf", true);
    for (key, file) in [
        ("/model/path", "body.gltf"),
        ("/props/0/args/path", "knife.GlTf"),
    ] {
        let mut plan = original.clone();
        *plan.pointer_mut(key).unwrap() = json!(file);
        save(&dir, "C.json", &plan);
        let result = invoke(&dir, &["--verify"], vec![], 2);
        assert!(result[0]["error"].as_str().unwrap().contains(".gltf"));
    }
}

fn rejected_on_resume_and_verify(dir: &Scratch, project: &Value, reason: &str) {
    save(dir, "P.json", project);
    let result = invoke(
        dir,
        &["--contract-sha256", &hash(dir), "--project", "P.json"],
        vec![],
        6,
    );
    let check = verify(dir, 6);
    for r in [&result[0], &check] {
        assert!(r["error"].as_str().unwrap().contains(reason), "{r}");
    }
}

#[test]
fn reject_body_scale_in_base_and_layers() {
    let (dir, _) = fixture("contract_scale", false);
    ok(&author(&dir, vec![store()])[0]);
    let mut p = project(&dir);
    let base = &mut p["stacks"][0]["base"];
    base["tracks"][0]["scales"] = json!([[0, [1.0001, 0.9999, 1]]]);
    save(&dir, "P.json", &p);
    ok(&invoke(
        &dir,
        &["--contract-sha256", &hash(&dir), "--project", "P.json"],
        vec![rpc("get_scene_info", json!({}))],
        0,
    )[0]);
    let mut scaled = p.clone();
    scaled["stacks"][0]["base"]["tracks"][0]["scales"] = json!([[0, [1, 1.9, 1]]]);
    rejected_on_resume_and_verify(&dir, &scaled, "크기");
    p["stacks"][0]["layers"] = json!([{"name":"Scale","mode":"Override","enabled":true,"weight":1,"clip":scaled["stacks"][0]["base"]}]);
    rejected_on_resume_and_verify(&dir, &p, "크기");
}

#[test]
fn unreachable_attack_cannot_move_or_extend_the_entire_prop() {
    let (dir, mut plan) = fixture("contract_prop_root", true);
    plan["clips"][0] = json!({"name":"Atk_Slash","fbx":"Slash.fbx","fps":60,"frames":90,
        "markers":[{"name":"WeaponTrace","time":0.42,"end_time":0.52}],
        "form":{"purpose":"멀리 있는 적을 향해 오른손에 든 검을 휘두른다","attack_type":"slash","loop":false,
        "hits":[{"time_s":0.47,"min_speed_mps":10}],
        "style":{"action":"slash","preset":"knight","rig":"human","weapon":"right","min_speed_mps":10,
            "target":{"distance":5.0,"angle":0,"height":[1.1,1.6],"radius":0.2}}}});
    save(&dir, "C.json", &plan);
    let r = author(
        &dir,
        vec![
            key_at("upperarm_r", 22, [0., 0., 0.]),
            key_at("upperarm_r", 32, [-40., 0., 0.]),
            store(),
        ],
    );
    for result in &r {
        ok(result);
    }
    let baseline = verify(&dir, 4);
    assert!(
        baseline["clips"][0]["checks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["check"] == "hit_contact"
                && row["problems"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|p| p["code"] == "miss")),
        "{baseline}"
    );
    let mut p = project(&dir);
    for (translation, scale) in [([0., 0., 0.], [1., 1.35, 1.]), ([0., 0., 2.], [1., 1., 1.])] {
        p["props"][0]["tracks"] = json!([{"clip":0,"bone":null,"keys":[[0.0,{"translation":translation,"rotation":[0,0,0,1],"scale":scale}]]}]);
        rejected_on_resume_and_verify(&dir, &p, "소품 전체");
    }
}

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

// Five rows of 18 zeros in a single stored ZIP member, built here so
// the stdio tests need no archive crate or installed model.
fn install_synthetic(dir: &Scratch) {
    let d = dir.0.join("model-pack");
    fs::create_dir(&d).unwrap();
    fs::write(d.join("gate.json"), synthetic().to_string()).unwrap();
    let mut a =
        b"\x93NUMPY\x01\x00\x76\x00{'descr': '<f4', 'fortran_order': False, 'shape': (5, 18), }"
            .to_vec();
    a.resize(127, b' ');
    a.push(b'\n');
    a.resize(128 + 5 * 18 * 4, 0);
    let mut crc = !0u32;
    for &x in &a {
        crc ^= x as u32;
        for _ in 0..8 {
            crc = (crc >> 1) ^ if crc & 1 == 1 { 0xedb88320 } else { 0 }
        }
    }
    let mut fields = vec![20, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    for x in [!crc, a.len() as u32, a.len() as u32, 11] {
        fields.extend(x.to_le_bytes())
    }
    let name = b"anchors.npy";
    let mut buf = b"PK\x03\x04".to_vec();
    buf.extend(&fields);
    buf.extend(name);
    buf.extend(a);
    let start = buf.len() as u32;
    buf.extend(b"PK\x01\x02\x14\x00");
    buf.extend(fields);
    buf.extend([0; 14]);
    buf.extend(name);
    let size = buf.len() as u32 - start;
    buf.extend(b"PK\x05\x06\0\0\0\0\x01\0\x01\0");
    buf.extend(size.to_le_bytes());
    buf.extend(start.to_le_bytes());
    buf.extend([0; 2]);
    fs::write(d.join("windows.npz"), buf).unwrap();
}
fn check_advisory_independence(dir: &Scratch, receipt: &Value) {
    use std::io::{BufRead, BufReader};
    // A fresh contract process assigns a new lock history ID. Keep the
    // same session so the pack is the only variable, including in history.
    let mut child = Command::new(EXE)
        .current_dir(&dir.0)
        .env("ANIMSTUDIO_RPC_PORT", "1")
        .env("ANIMSTUDIO_MANIFOLD_DIR", dir.0.join("model-pack"))
        .args([
            "--contract",
            "C.json",
            "--contract-sha256",
            &hash(dir),
            "--project",
            "P.json",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap());
    let mut run = || {
        let calls = [
            rpc("analyze_manifold", json!({})),
            rpc(
                "batch",
                json!({"calls":[{"name":"analyze_manifold","arguments":{}}]}),
            ),
            rpc("validate_motion", json!({})),
            rpc("finalize_motion", json!({})),
            rpc("run_production_checks", json!({})),
        ];
        let r = calls.map(|request| {
            writeln!(input, "{request}").unwrap();
            let mut line = String::new();
            output.read_line(&mut line).unwrap();
            serde_json::from_str::<Value>(&line).unwrap()
        });
        let detail = ok(&r[0]);
        assert_eq!(ok(&r[1])["results"][0]["result"], detail);
        (detail, ok(&r[2]), r[3].clone(), ok(&r[4]))
    };
    let (absent, baseline, final_before, checks_before) = run();
    assert_eq!(absent["reason"], "pack_missing");
    assert!(baseline.get("manifold").is_none());
    install_synthetic(dir);
    let (detail, mut after, final_after, checks_after) = run();
    drop(input);
    assert!(child.wait().unwrap().success());
    assert_eq!(detail["state"], "ready", "{detail}");
    assert_eq!(
        after.as_object_mut().unwrap().remove("manifold").unwrap()["state"],
        "ready"
    );
    assert_eq!(after, baseline);
    assert_eq!(final_after, final_before);
    assert!(checks_before["clips"][0]["fingerprint"].is_string());
    assert_eq!(checks_before, checks_after);
    fs::rename(dir.0.join("out"), dir.0.join("first")).unwrap();
    verify(dir, 0);
    let file = |folder: &str, name: &str| fs::read(dir.0.join(folder).join(name)).unwrap();
    assert_eq!(
        sha256(&file("first", "Idle.fbx")),
        sha256(&file("out", "Idle.fbx"))
    );
    let raw = file("out", "Idle.fbx.receipt.json");
    let mut second: Value = serde_json::from_slice(&raw).unwrap();
    // --verify reloads the contract, issuing a nanosecond-based intent ID
    // included in clip_fingerprint. Compare it in the live checks above.
    // Compare the remaining bytes without parsing floats back through JSON.
    let mut comparable = String::from_utf8(raw).unwrap();
    for key in ["verified_at", "clip_fingerprint"] {
        assert!(second[key].is_string() && receipt[key].is_string());
        comparable = comparable.replace(&second[key].to_string(), &receipt[key].to_string());
        second[key] = receipt[key].clone();
    }
    assert_eq!(&second, receipt);
    assert_eq!(
        sha256(comparable.as_bytes()),
        sha256(&file("first", "Idle.fbx.receipt.json"))
    );
}

#[test]
fn cx_contract_refusal_and_redo() {
    let (dir, _) = fixture("cx_redo", false);
    let run = |reject| {
        let mut cmds = vec![key_at("head", 10, [5., 0., 0.]), rpc("undo", json!({}))];
        if reject {
            cmds.push(key_at("head", 200, [5., 0., 0.]));
        }
        cmds.push(rpc("redo", json!({})));
        let r = author(&dir, cmds);
        assert_eq!(r.len(), if reject { 4 } else { 3 });
        for (i, v) in r.iter().enumerate() {
            assert_eq!(v["result"]["isError"], reject && i == 2, "{v}");
        }
        if reject {
            assert!(r[2].to_string().contains("고정된 길이"));
        }
        r.last().unwrap()["result"].clone()
    };
    assert_eq!(run(false), run(true));
}

#[test]
fn policy13_segment_contract_and_stdio_smoke() {
    let (dir, mut plan) = fixture("policy13", false);
    let form = &mut plan["clips"][0]["form"];
    form["segments"] =
        json!([{"start_s":0.0,"end_s":2.0,"body_mask":"full","action":"idle","phase":"cycle"}]);
    let args = form.clone();
    save(&dir, "C.json", &plan);
    let pre = invoke(&dir, &["--verify"], vec![], 0);
    assert_eq!(pre[0]["contract_sha256"], hash(&dir));
    let mut style = args["style"].clone();
    style["segments"] = args["segments"].clone();
    style["duration_s"] = json!(2.);
    let requests = [
        rpc("list_motion_styles", json!({})),
        rpc("preview_motion_style", style),
        rpc("load_model", json!({"path":dir.0.join("body.glb")})),
        rpc(
            "new_clip",
            json!({"name":"Idle","duration":2.,"rest":true,"fps":60}),
        ),
        rpc("submit_production_intent", args),
        rpc("get_production_status", json!({})),
        rpc("save_project", json!({"path":dir.0.join("P.json")})),
        rpc("open_project", json!({"path":dir.0.join("P.json")})),
        rpc("save_project", json!({"path":dir.0.join("compat.json"),"legacy_compatible":true})),
    ];
    let mut child = Command::new(EXE)
        .current_dir(&dir.0)
        .env("ANIMSTUDIO_RPC_PORT", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    for r in requests {
        writeln!(stdin, "{r}").unwrap()
    }
    drop(stdin);
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    let rows: Vec<Value> = String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(|line| ok(&serde_json::from_str(line).unwrap()))
        .collect();
    assert_eq!(rows.len(), 9);
    let compat:Value=serde_json::from_slice(&fs::read(dir.0.join("compat.json")).unwrap()).unwrap();
    for state in [project(&dir),compat] {
        let stack=&state["stacks"][0];
        let expected=&plan["clips"][0]["form"]["segments"];
        assert_eq!(stack["production_intent"]["form"]["style"]["segments"],*expected);
        assert_eq!(stack["motion_style"]["request"]["segments"],*expected);
    }
    assert_eq!(rows[0]["axes"].as_object().unwrap().len(), 31);
    assert_eq!(rows[1]["rule_owners"].as_object().unwrap().len(), 60);
    assert_eq!(rows[4]["status"], "submitted");
    assert_eq!(rows[5]["policy"], 13);
}

/// Read each response before constructing the next input. A scripted list of
/// original requests would miss precision loss at the stdio boundary.
#[test]
fn policy13_direct_and_batch_replay_source_seconds() {
    use std::io::{BufRead, BufReader};

    let (dir, _) = fixture("policy13-replay", false);
    let edge = 0.713456789;
    let span = 2.0 / 60.0;
    let margin = 0.016123456789;
    let style = json!({
        "action":"idle","preset":"knight","rig":"human","weapon":"none",
        "duration_s":2.0,"source_fps":60,"loop_required":true,"boundary_margin_s":margin,
        "segments":[
            {"body_mask":"full","action":"idle","start_s":0.0,"end_s":edge},
            {"body_mask":"full","action":"idle","start_s":edge,"end_s":2.0}
        ],
        "windows":[{"kind":"parry","start_s":0.0,"end_s":span}]
    });
    for batch in [false, true] {
        let mut child = Command::new(EXE)
            .current_dir(&dir.0)
            .env("ANIMSTUDIO_RPC_PORT", "1")
            .env("ANIMSTUDIO_MANIFOLD_DIR", dir.0.join("model-pack"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut out = BufReader::new(child.stdout.take().unwrap());
        let mut call = |name: &str, args: Value| {
            let req = if batch {
                rpc("batch", json!({"calls":[{"name":name,"arguments":args}]}))
            } else {
                rpc(name, args)
            };
            let stdin = child.stdin.as_mut().unwrap();
            writeln!(stdin, "{req}").unwrap();
            stdin.flush().unwrap();
            let mut line = String::new();
            assert!(out.read_line(&mut line).unwrap() > 0, "{name}, batch={batch}");
            let mut response = ok(&serde_json::from_str(&line).unwrap());
            if batch {
                assert_eq!(response["results"][0]["name"], name);
                response["results"][0]["result"].take()
            } else {
                response
            }
        };
        let preview = call("preview_motion_style", style.clone());
        call("load_model", json!({"path":dir.0.join("body.glb")}));
        call("new_clip", json!({"name":"Idle","duration":2.0,"rest":true,"fps":60}));
        let lock = call("lock_motion_style", preview["request"].clone());
        let mut form = idle_form("human", "none");
        form["style"] = lock["style"]["request"].clone();
        let submit = call("submit_production_intent", form);
        assert_eq!(submit["status"], "submitted");
        let status = call("get_production_status", json!({}));
        for &(bone, frame, rotation) in IDLE {
            call("set_bone_pose", key_at(bone, frame, rotation)["params"]["arguments"].clone());
        }
        let checks = call("run_production_checks", json!({"clips":[0]}));
        assert_eq!(checks["status"], "passed");
        let cached = call("get_production_status", json!({}));
        assert_eq!(cached["clips"][0]["can_export"], true);
        for intent in [
            &submit["intent"],
            &status["clips"][0]["intent"],
            &checks["clips"][0]["intent"],
            &cached["clips"][0]["intent"],
        ] {
            let timeline = &intent["timeline"];
            assert_eq!(timeline["minimum_window_s"], span);
            assert_eq!(timeline["boundaries"][0]["t"], edge);
            assert_eq!(timeline["boundaries"][0]["advisory_s"], margin);
            assert_eq!(timeline["boundaries"][0]["required_s"], 0.0);
        }
        for returned in [
            &preview["request"],
            &lock["style"]["request"],
            &submit["intent"]["form"]["style"],
            &status["clips"][0]["intent"]["form"]["style"],
            &checks["clips"][0]["intent"]["form"]["style"],
            &cached["clips"][0]["intent"]["form"]["style"],
        ] {
            let replay = call("preview_motion_style", returned.clone());
            for key in ["segments", "windows", "boundary_margin_s"] {
                assert_eq!(returned[key], style[key], "{key}, batch={batch}");
                assert_eq!(replay["request"][key], style[key], "{key}, batch={batch}");
            }
        }
        assert!(child.wait().unwrap().success());
    }
}

#[test]
fn audit_segments_cannot_downgrade_direct_or_batch_or_export() {
    use std::io::{BufRead, BufReader};
    let (dir,_)=fixture("audit-segments",false);
    anim_core::export_glb(&dir.0.join("knife.glb"),&knife(90.),&[]).unwrap();
    for batch in [false,true] {
        let mut child=Command::new(EXE).current_dir(&dir.0).env("ANIMSTUDIO_RPC_PORT","1")
            .stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        let mut out=BufReader::new(child.stdout.take().unwrap());
        let mut call=|name:&str,args:Value| {
            let req=if batch {rpc("batch",json!({"calls":[{"name":name,"arguments":args}]}))}else{rpc(name,args)};
            let stdin=child.stdin.as_mut().unwrap();
            writeln!(stdin,"{req}").unwrap();
            stdin.flush().unwrap();
            let mut line=String::new();
            assert!(out.read_line(&mut line).unwrap()>0);
            serde_json::from_str::<Value>(&line).unwrap()["result"].clone()
        };
        for action in ["gesture","talk","hit","idle","walk"] {
            let attack=matches!(action,"gesture"|"talk");
            let armed=attack || action=="hit";
            let file=if armed {"knife.glb"}else{"body.glb"};
            let name=if attack {"Atk_Finisher"}else{"Test"};
            assert_eq!(call("load_model",json!({"path":dir.0.join(file)}))["isError"],false);
            assert_eq!(call("new_clip",json!({"name":name,"duration":1.5,"fps":60,"rest":true}))["isError"],false);
            let mut form=idle_form("human",if armed {"left"}else{"none"});
            form["loop"]=json!(action=="walk");
            form["style"]["action"]=json!(action);
            let reason=if attack {
                form["attack_type"]=json!("slash");
                form["hits"]=json!([{"time_s":0.74,"min_speed_mps":8,"target":{"distance":0.75,"height":[0.3,1.7],"radius":0.22}}]);
                form["style"]["segments"]=json!([
                    {"body_mask":"full","start_s":0,"end_s":0.6,"action":"slash","phase":"anticipation"},
                    {"body_mask":"full","start_s":0.6,"end_s":0.9,"action":"slash","phase":"active"},
                    {"body_mask":"full","start_s":0.9,"end_s":1.5,"action":"slash","phase":"recovery"}]);
                "style.action"
            } else {
                let segment=match action {
                    "hit"=>{form["attack_type"]=json!("special");form["effect"]=json!("ground");"cast"},
                    "walk"=>{form["style"]["required"]=json!(["width"]);"side_step"},
                    _=>"idle",
                };
                form["style"]["segments"]=json!([{"body_mask":"full","start_s":0,"end_s":1.5,"action":segment}]);
                if action=="walk" {"width"} else {"reason"}
            };
            let result=call("submit_production_intent",form);
            assert!(result["isError"]==true && result.to_string().contains(reason),"{action} batch={batch}: {result}");
            for (method,args,path) in exports(&dir.0) {
                let result=call(method,args);
                assert!(result["isError"]==true && result.to_string().contains("내보내지 않았습니다"),"{method}: {result}");
                assert!(!path.exists(),"{path:?}");
            }
        }
        drop(child.stdin.take());
        assert!(child.wait().unwrap().success());
    }
}

#[test]
fn stage5a_t21_policy13_sibling_rig_and_copy_guards(){
    let (dir,_)=fixture("stage5a-rig",false);
    let rig=dir.0.join("test.rig.glb");
    fs::copy(dir.0.join("body.glb"),&rig).unwrap();
    let original=fs::read(&rig).unwrap();
    let mut s=anim_core::AnimSession::default();
    call(&mut s,"load_model",json!({"path":rig})).unwrap();
    call(&mut s,"new_clip",json!({"name":"Idle","duration":2.,"fps":60,"rest":true})).unwrap();
    let mut form=idle_form("human","none");
    form["segments"]=json!([{"body_mask":"full","action":"idle","start_s":0.,"end_s":2.,"local_required":["spine_rom"]}]);
    call(&mut s,"submit_production_intent",form.clone()).unwrap();
    key(&mut s,IDLE);
    let path=dir.0.join("test.animproj.json");
    let copy=dir.0.join("copy.animproj.json");
    for _ in 0..2{
        s.save_project_path(&path).unwrap();
        let bytes=fs::read(&path).unwrap();
        assert!(s.save_project_legacy_copy(&path).is_err());
        assert!(s.save_project_legacy_copy(&rig).is_err());
        assert!(s.save_project_path(&rig).is_err());
        s.save_project_legacy_copy(&copy).unwrap();
        assert_eq!(fs::read(&path).unwrap(),bytes);
        assert_eq!(fs::read(&rig).unwrap(),original);
        call(&mut s,"open_project",json!({"path":path})).unwrap();
        assert!(!s.stacks[0].has_chat_intent());
        assert_eq!(s.stacks[0].motion_style.as_ref().unwrap()["request"]["segments"],form["segments"]);
        assert_eq!(call(&mut s,"get_production_status",json!({})).unwrap()["policy"],13);
    }
}
