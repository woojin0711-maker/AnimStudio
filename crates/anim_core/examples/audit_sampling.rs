//! Run with cargo run -p anim_core --release --example audit_sampling.
//! Times RPC dispatch and JSON construction, excluding setup, transport and warmup.
use anim_core::curve::{ChannelTangent, KeyTangentSet, TangentMode};
use anim_core::{
    AnimSession, Bone, Clip, LayerMode, LayerStack, Model, Skeleton, Track, Transform,
};
use glam::{Mat4, Quat, Vec3};
use serde_json::json;
use std::{hint::black_box, time::Instant};

fn scene(n: usize, keys: usize, managed: bool) -> AnimSession {
    let mut skeleton = Skeleton::default();
    let mut clip = Clip::new_empty("benchmark", (keys - 1) as f64 / 60., 60.);
    for i in 0..n {
        skeleton.bones.push(Bone {
            name: format!("bone{i}"),
            parent: i.checked_sub(1),
            rest_local: Transform::IDENTITY,
            inverse_bind: Mat4::IDENTITY,
        });
        let mut track = Track::new(i);
        for k in 0..keys {
            let t = k as f64 / 60.;
            track
                .rotations
                .push((t, Quat::from_rotation_y((t * 4.) as f32)));
            if managed {
                track.translations.push((t, Vec3::Y));
                track.scales.push((t, Vec3::ONE));
            } else {
                track.key_tangents.push((
                    t,
                    KeyTangentSet {
                        r: [Some(ChannelTangent::with_mode(TangentMode::Flat)); 3],
                        ..Default::default()
                    },
                ));
            }
        }
        clip.tracks.push(track);
    }
    let mut stack = LayerStack::from_base(clip);
    if managed {
        let i = stack.add_layer("quality", LayerMode::Override);
        stack.layers[i].clip.tracks = stack.base.tracks[..10].to_vec();
        stack.layers[i].managed_quality = Some("weapon_grip".into());
    }
    let mut session = AnimSession {
        model: Some(Model {
            name: "audit".into(),
            skeleton,
            primitives: vec![],
            materials: vec![],
            clips: vec![],
            bounds_min: Vec3::ZERO,
            bounds_max: Vec3::ONE,
        }),
        stacks: vec![stack; if managed { 32 } else { 1 }],
        active_stack: Some(0),
        ..Default::default()
    };
    session.sync_working_pose();
    session
}

fn measure(mut run: impl FnMut()) -> f64 {
    run();
    let mut ms = [0.; 5];
    for m in &mut ms {
        let start = Instant::now();
        run();
        *m = start.elapsed().as_secs_f64() * 1000.;
    }
    ms.sort_by(f64::total_cmp);
    ms[2]
}

fn main() {
    for keys in [61, 121, 241] {
        let mut s = scene(12, keys, false);
        let args = json!({"bones": (0..12).collect::<Vec<_>>()});
        let ms = measure(|| {
            let result = s.execute_rpc("sample_bone_curve", &args).unwrap();
            assert_eq!(result["times"].as_array().unwrap().len(), keys);
            black_box(result);
        });
        println!("sample_bone_curve 12 bones {keys} keys median {ms:.4} ms");
    }
    let mut s = scene(64, 121, true);
    let args = json!({"bone": 63});
    let ms = measure(|| {
        for _ in 0..100 {
            black_box(s.execute_rpc("get_bone_pose", &args).unwrap());
        }
    });
    println!("get_bone_pose x100 32 clips 64+10 bones 121 keys median {ms:.4} ms");
}
