fn scenarios() -> Vec<Value> {
    serde_json::from_str(include_str!("scenarios.json")).unwrap()
}
fn test_plan(x: &Value) -> Result<Value, String> {
    let f = prepare_form(x)?;
    validate(&f["style"], &f, 60.)
}
#[test]
fn r1_scenarios_and_counterexamples() {
    let data = scenarios();
    assert_eq!(data.len(), 10);
    for (i, x) in data.iter().enumerate() {
        test_plan(x).unwrap_or_else(|e| panic!("{i}: {e}"));
    }
    let bad = |i: usize, change: fn(&mut Value)| {
        let mut x = data[i].clone();
        change(&mut x);
        assert!(test_plan(&x).is_err(), "{i} {x}")
    };
    bad(0, |d| d["hits"][0]["time_s"] = json!(1.0));
    bad(0, |d| {
        d["segments"].as_array_mut().unwrap().remove(7);
    });
    bad(0, |d| d["segments"][0]["weapon_class"] = json!("sword"));
    bad(1, |d| d["segments"][0]["body_mask"] = json!("full"));
    bad(1, |d| d["segments"][1]["action"] = json!("run"));
    bad(3, |d| d["segments"][2]["footwork"] = json!("planted"));
    bad(5, |d| d["segments"][0]["gait"] = json!("alternate"));
    bad(5, |d| {
        d["segments"].as_array_mut().unwrap().remove(3);
    });
    bad(6, |d| d["segments"][2]["shape"] = json!(["rise", "sink"]));
    bad(7, |d| d["segments"][1]["footwork"] = json!("shuffle"));
    bad(7, |d| d["segments"][1]["gait"] = json!("antalgic"));
    bad(7, |d| {
        d["segments"]
            .as_array_mut()
            .unwrap()
            .push(json!({"start_s":1.0,"end_s":1.2,"body_mask":"full","emotion":"sad"}))
    });
    bad(2, |d| d["shots"][0]["time_s"] = json!(1.2));
}
#[test]
fn registry_and_aliases() {
    let c = taxonomy();
    let axes = c["axes"].as_object().unwrap();
    assert_eq!(axes.len(), 31);
    assert_eq!(axes.keys().map(|k| choices(k).len()).sum::<usize>(), 317);
    let rules = c["rules"].as_object().unwrap();
    assert_eq!(rules.len(), 60);
    for (k, values) in [
        ("time", vec![("F", 22), ("W", 35), ("C", 3)]),
        (
            "body_mask",
            vec![
                ("full", 6),
                ("head_gaze", 7),
                ("lower_body", 20),
                ("upper_body", 16),
                ("weapon_hands", 10),
                ("secondary", 1),
            ],
        ),
    ] {
        for (v, n) in values {
            assert_eq!(rules.values().filter(|r| r[k] == v).count(), n, "{v}")
        }
    }
    let aliases = c["aliases"].as_object().unwrap();
    assert_eq!(aliases.len(), 13);
    for (alias, mapping) in aliases {
        let (k, v) = alias.split_once(':').unwrap();
        let out = normalize(&json!({k:v})).unwrap();
        for m in mapping.as_str().unwrap().split_whitespace() {
            let (axis, id) = m.split_once(':').unwrap();
            assert_eq!(
                if axis == "weapon_class" {
                    &out[axis]["right"]
                } else {
                    &out[axis]
                },
                id
            )
        }
        assert_eq!(normalize(&out).unwrap(), out);
    }
}
fn split(n: usize) -> Value {
    let segments:Vec<_>=(0..n).map(|i|json!({"start_s":i as f64/n as f64,"end_s":(i+1) as f64/n as f64,"body_mask":"full","action":"idle"})).collect();
    json!({"action":"idle","preset":"knight","duration_s":1.0,"segments":segments})
}
#[test]
fn t01_t02_t03_t04_t13_t18_partition_and_endpoints() {
    let base = split(1);
    let same = split(10);
    assert!(!weaker(&base, &same) && !weaker(&same, &base));
    assert_eq!(
        json!(resolve(&base).unwrap().rules),
        json!(resolve(&same).unwrap().rules)
    );
    assert!(resolve(&split(100)).is_err());
    let mut x = split(2);
    x["segments"][0]["body_mask"] = json!("upper_body");
    assert!(resolve(&x).is_err());
    for bad in [json!(0.499999), json!(0.500001), Value::Null, json!(-1.)] {
        let mut x = split(2);
        x["segments"][1]["start_s"] = bad;
        assert!(resolve(&x).is_err());
    }
    for i in 0..=100 {
        let t = i as f64 / 100.;
        assert_eq!(
            same["segments"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|s| owns(s, t, 1.))
                .count(),
            1
        )
    }
    for id in ["cadence", "rhythm_cv", "turn_net", "loop_seam"] {
        let mut x = split(2);
        x["segments"][0]["local_required"] = json!([id]);
        assert!(resolve(&x).is_err());
    }
    let mut x = split(2);
    x["segments"][0]["local_required"] = json!(["lean"]);
    assert!(weaker(&x, &base));
    assert_eq!(margin(1., 0.4, 0.4, 1.), 1. / 30.);
    assert_eq!(margin(1., 0.1, 0.4, 1.), 0.025);
    assert_eq!(margin(1., 0.4, 0.4, 0.), 0.);
}
#[test]
fn t14_weights_and_requirements() {
    let mut x = split(1);
    let before = resolve(&x).unwrap();
    x["overrides"] = json!({"lean":{"weight":100.}});
    assert_eq!(
        before.rules["lean"].weight,
        resolve(&x).unwrap().rules["lean"].weight
    );
    x["required"] = json!(["lean"]);
    x["overrides"]["lean"]["required"] = json!(false);
    assert!(resolve(&x).is_err());
}
#[test]
fn r4_windows() {
    for fps in [30., 60., 120.] {
        let mut x = split(10);
        x["source_fps"] = json!(fps);
        x["cancel_s"] = json!(0.);
        let min = (2.0_f64).max((fps / 30.0_f64).ceil()) / fps;
        x["windows"] = json!([{"kind":"parry","start_s":0.,"end_s":min}]);
        assert!(resolve(&x).is_ok());
        x["windows"][0]["end_s"] = json!(min - 1e-6);
        assert!(resolve(&x).is_err());
    }
    for (k, id) in [
        ("facing", "free"),
        ("space", "direct"),
        ("emotion", "angry"),
        ("state", "combat"),
        ("secondary", "active"),
    ] {
        let mut x = split(10);
        x["segments"][0][k] = json!(id);
        assert!(resolve(&x).is_err());
    }
}

#[test]
fn t07_t11_t23_every_attack_owns_its_event() {
    let mut data = scenarios();
    let mut dual = data.remove(0);
    dual["hits"][0]["time_s"] = json!(0.7);
    dual["hits"][1]["time_s"] = json!(0.9);
    dual["segments"][1]["end_s"] = json!(0.8);
    dual["segments"][2]["start_s"] = json!(0.8);
    dual["segments"][2]["end_s"] = json!(0.9);
    dual["segments"][3]["start_s"] = json!(0.9);
    assert!(test_plan(&dual).is_ok());
    dual["hits"].as_array_mut().unwrap().pop();
    assert!(test_plan(&dual).is_err());
    let mut missing = data.remove(1);
    missing.as_object_mut().unwrap().remove("shots");
    assert!(test_plan(&missing).is_err());
    let mut gesture = split(1);
    gesture["segments"][0]["action"] = json!("strike");
    assert!(test_plan(&json!({"style":gesture,"attack_type":"none"})).is_err());
}
#[test]
fn same_signal_never_receives_two_offsets() {
    let mut obj = json!({"preset":"knight","action":"walk","emotion":"sad","state":"exhausted"});
    let combined = resolve(&obj).unwrap().rules["head_down"].ideal;
    obj.as_object_mut().unwrap().remove("emotion");
    assert_eq!(combined, resolve(&obj).unwrap().rules["head_down"].ideal);
}
#[test]
fn caps_and_source_seconds() {
    let mut x = split(1);
    x["event_s"] = json!(0.00333333333333333);
    let window =
        |i: usize| json!({"kind":"parry","start_s":i as f64*0.05,"end_s":(i+1) as f64*0.05});
    x["duration_s"] = json!(7.);
    x["segments"][0]["end_s"] = json!(7.);
    x["windows"] = json!((0..128).map(window).collect::<Vec<_>>());
    assert_eq!(preview(&x).unwrap()["request"]["event_s"], x["event_s"]);
    x["windows"].as_array_mut().unwrap().push(window(128));
    assert!(resolve(&x).is_err());
    let mut y = split(25);
    y["duration_s"] = json!(25.);
    for (i, s) in y["segments"].as_array_mut().unwrap().iter_mut().enumerate() {
        s["start_s"] = json!(i);
        s["end_s"] = json!(i + 1);
    }
    assert!(resolve(&y).is_err());
    y["duration_s"] = json!(24.);
    y["segments"].as_array_mut().unwrap().pop();
    assert_eq!(
        preview(&y).unwrap()["timeline"]["warnings"][0],
        "segments >16"
    );
}

#[test]
fn local_obligations_and_loop_regrip() {
    let mut x=split(1);
    x["segments"][0]["local_required"]=json!(["lean","lean"]);
    assert!(resolve(&x).is_err());
    x["segments"][0]["action"]=json!("side_step");
    x["segments"][0]["local_required"]=json!(["width"]);
    assert!(resolve(&x).is_err());
    let mut y=split(1);
    y["windows"]=json!([
        {"kind":"grip_mode","grip_mode":"support","start_s":0.,"end_s":0.4},
        {"kind":"grip_mode","grip_mode":"one_hand","start_s":0.4,"end_s":1.}
    ]);
    y["loop_required"]=json!(true);
    assert!(resolve(&y).is_err());
    y["loop_required"]=json!(false);
    assert!(resolve(&y).is_ok());
    y["weapon"]=json!("none");
    assert!(resolve(&y).is_err());
}

#[test]
fn audit_alias_priorities_fps_and_messages() {
    for (emotion, axis, explicit, expected) in [
        ("confident","personality","neutral","confident"),
        ("tired","state","normal","exhausted"),
        ("indifferent","personality","neutral","stoic"),
        ("proud","personality","precise","precise"),
        ("alert","state","normal","combat"),
        ("mad","personality","neutral","neutral"),
    ] {
        let v=preview(&json!({"preset":"knight","action":"idle","emotion":emotion,axis:explicit})).unwrap();
        assert_eq!(v["request"][axis],expected);
        assert_eq!(v["warnings"].as_array().unwrap().len(),usize::from(emotion=="proud"));
        match emotion {
            "proud"=>assert!(v["warnings"][0].as_str().unwrap().contains("precise")),
            "mad"=>assert_eq!(v["request"]["emotion"],"angry"),
            "indifferent"=>assert_eq!(v["request"]["emotion"],"calm"),
            "alert"=>assert_eq!(v["request"]["facing"],"target"),
            _=>{}
        }
    }
    for fps in [29.97,59.94] {
        let mut v=json!({"source_fps":fps});
        bind(&mut v,1.,fps as f32).unwrap();
        assert!(bind(&mut v,1.,fps as f32+0.01).is_err());
    }
    let mut x=split(1);
    x["windows"]=json!(vec![json!({});129]);
    let err=validate(&x,&Value::Null,60.).unwrap_err();
    assert!(err.contains("최대 128개") && err.contains("현재 129개"));
    for (row,field) in [(json!({"start_s":-1}),"시작 시각"),(json!({"start_s":0,"end_s":1,"kind":"oops"}),"사건창 종류")] {
        x["windows"]=json!([row]);
        assert!(validate(&x,&Value::Null,60.).unwrap_err().contains(field));
    }
    x=split(2);
    x["segments"][1]["start_s"]=json!(0.45);
    assert!(validate(&x,&Value::Null,60.).unwrap_err().contains("겹칩니다"));
}
