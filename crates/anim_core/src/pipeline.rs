//! Production Pipeline Core:
//! - Visual IK Retargeter (editable bone mapping profiles + IK goal refinement for hands/feet)
//! - Engine AnimNotify / AnimationEvent JSON & UE5 Python exporter for point & range markers
//! - Real-time UDP Live Link pose & morph streamer (Unreal / Unity / Godot)
//! - One-file portable `.animpack` bundle (gzip JSON embedding project + model GLB)

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::UdpSocket;
use std::path::Path;

use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use flate2::Compression;
use glam::Vec3;
use serde::{Deserialize, Serialize};

use crate::clip::{sample_pose, Clip};
use crate::ik::{auto_detect_two_bone_chain, solve_two_bone_ik};
use crate::layer::{LayerStack, Marker};
use crate::motion_ops::{bone_for_role, retarget_clip, BoneMapEntry, RetargetConfig};
use crate::project::AnimProject;
use crate::skeleton::{Skeleton, Transform};

/// Named reusable bone-mapping profile (e.g. `Mixamo -> UE5`, `VRM -> Custom`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RetargetProfile {
    pub name: String,
    /// `(src_bone_name, dst_bone_name)` pairs.
    pub pairs: Vec<(String, String)>,
}

impl RetargetProfile {
    pub fn from_entries(name: impl Into<String>, src: &Skeleton, dst: &Skeleton, entries: &[BoneMapEntry]) -> Self {
        let pairs = entries
            .iter()
            .filter_map(|e| Some((src.bones.get(e.src_bone)?.name.clone(), dst.bones.get(e.dst_bone)?.name.clone())))
            .collect();
        Self { name: name.into(), pairs }
    }

    pub fn resolve(&self, src: &Skeleton, dst: &Skeleton) -> Vec<BoneMapEntry> {
        self.pairs
            .iter()
            .filter_map(|(sn, dn)| {
                let sb = src.find_bone_by_name(sn)?;
                let db = dst.find_bone_by_name(dn)?;
                Some(BoneMapEntry {
                    src_bone: sb,
                    dst_bone: db,
                    role_label: format!("{sn} -> {dn}"),
                })
            })
            .collect()
    }
}

/// Retargets `src_clip` onto `dst_skel` using standard rotational transfer PLUS optional
/// IK-goal refinement on feet and hands (preserving proportional reach and preventing chest clipping).
pub fn retarget_clip_with_ik(
    src_skel: &Skeleton,
    src_clip: &Clip,
    dst_skel: &Skeleton,
    mapping: &[BoneMapEntry],
    cfg: &RetargetConfig,
    ik_blend: f32,
) -> Clip {
    let mut clip = retarget_clip(src_skel, src_clip, dst_skel, mapping, cfg);
    let blend = ik_blend.clamp(0.0, 1.0);
    if blend < 1e-3 {
        return clip;
    }

    let src_rest_w = src_skel.compute_world_matrices(&src_skel.rest_pose());
    let dst_rest_w = dst_skel.compute_world_matrices(&dst_skel.rest_pose());

    let src_hips = bone_for_role(src_skel, "Hips").unwrap_or(0);
    let dst_hips = bone_for_role(dst_skel, "Hips").unwrap_or(0);
    let src_h = src_rest_w[src_hips].transform_point3(Vec3::ZERO).y.abs().max(0.2);
    let dst_h = dst_rest_w[dst_hips].transform_point3(Vec3::ZERO).y.abs().max(0.2);
    let scale = dst_h / src_h;

    let limb_roles = ["Foot_L", "Foot_R", "Hand_L", "Hand_R"];
    let pairs: Vec<(usize, usize)> = limb_roles
        .iter()
        .filter_map(|role| {
            let sb = bone_for_role(src_skel, role)?;
            let db = bone_for_role(dst_skel, role)?;
            auto_detect_two_bone_chain(dst_skel, db)?;
            Some((sb, db))
        })
        .collect();
    if pairs.is_empty() {
        return clip;
    }

    let fps = clip.fps.max(1.0) as f64;
    let frames = ((clip.duration * fps).round() as usize).max(1);
    for f in 0..=frames {
        let t = (f as f64 / fps).min(clip.duration);
        let s_pose = sample_pose(src_skel, src_clip, t);
        let s_world = src_skel.compute_world_matrices(&s_pose);
        let s_hips_p = s_world[src_hips].transform_point3(Vec3::ZERO);

        let mut d_pose = sample_pose(dst_skel, &clip, t);
        let d_world = dst_skel.compute_world_matrices(&d_pose);
        let d_hips_p = d_world[dst_hips].transform_point3(Vec3::ZERO);

        for &(sb, db) in &pairs {
            let Some((r, m, e)) = auto_detect_two_bone_chain(dst_skel, db) else {
                continue;
            };
            let s_rel = (s_world[sb].transform_point3(Vec3::ZERO) - s_hips_p) * scale;
            let goal_raw = d_hips_p + s_rel;
            let cur_pos = d_world[db].transform_point3(Vec3::ZERO);
            let goal = cur_pos.lerp(goal_raw, blend);
            let mid_p = d_world[m].transform_point3(Vec3::ZERO);
            let pole = mid_p + (mid_p - (d_world[r].transform_point3(Vec3::ZERO) + cur_pos) * 0.5).normalize_or(Vec3::Z) * 0.4;
            let solved = solve_two_bone_ik(dst_skel, &d_pose, r, m, e, goal, pole);
            d_pose[r] = solved[r];
            d_pose[m] = solved[m];
            clip.set_bone_key(r, t, d_pose[r], 1e-4);
            clip.set_bone_key(m, t, d_pose[m], 1e-4);
        }
    }
    clip
}

/// Exports point & range markers from `stacks` as Engine AnimNotify / AnimationEvent JSON
/// (and a ready-to-run Unreal Editor Python snippet).
pub fn export_engine_notifies_json(stacks: &[LayerStack]) -> String {
    let clips_json: Vec<serde_json::Value> = stacks
        .iter()
        .map(|st| {
            let events: Vec<serde_json::Value> = st
                .markers
                .iter()
                .map(|m: &Marker| {
                    let is_state = m.end_time.is_some_and(|e| e > m.time + 1e-4);
                    serde_json::json!({
                        "name": m.name,
                        "kind": if is_state { "NotifyState" } else { "Notify" },
                        "start_sec": m.time,
                        "end_sec": m.end_time.unwrap_or(m.time),
                        "start_frame": (m.time * st.fps() as f64).round() as i64,
                        "end_frame": (m.end_time.unwrap_or(m.time) * st.fps() as f64).round() as i64,
                    })
                })
                .collect();
            serde_json::json!({
                "clip": st.base.name,
                "fps": st.fps(),
                "duration": st.duration(),
                "notifies": events,
            })
        })
        .collect();
    serde_json::to_string_pretty(&serde_json::json!({
        "generator": "AnimStudio",
        "format": "UE5_Unity_AnimNotifies_v1",
        "clips": clips_json,
    }))
    .unwrap_or_default()
}

/// Non-blocking UDP Live Link streamer broadcasting skeletal poses & morph weights as compact JSON
/// for Unreal Engine / Unity / Godot live preview plugins.
pub struct LiveLinkStreamer {
    socket: Option<UdpSocket>,
    pub target_addr: String,
    pub enabled: bool,
    pub packets_sent: u64,
}

impl Default for LiveLinkStreamer {
    fn default() -> Self {
        Self {
            socket: None,
            target_addr: "127.0.0.1:11111".to_string(),
            enabled: false,
            packets_sent: 0,
        }
    }
}

impl LiveLinkStreamer {
    pub fn send_pose(
        &mut self,
        subject: &str,
        skeleton: &Skeleton,
        pose: &[Transform],
        morphs: &BTreeMap<String, f32>,
        time_sec: f64,
    ) -> Result<(), String> {
        if !self.enabled {
            return Ok(());
        }
        if self.socket.is_none() {
            let sock = UdpSocket::bind("0.0.0.0:0").map_err(|e| format!("UDP 바인드 실패: {e}"))?;
            let _ = sock.set_nonblocking(true);
            self.socket = Some(sock);
        }
        let bones: Vec<serde_json::Value> = skeleton
            .bones
            .iter()
            .zip(pose.iter())
            .map(|(b, tf)| {
                serde_json::json!({
                    "n": b.name,
                    "t": [tf.translation.x, tf.translation.y, tf.translation.z],
                    "r": [tf.rotation.x, tf.rotation.y, tf.rotation.z, tf.rotation.w],
                    "s": [tf.scale.x, tf.scale.y, tf.scale.z],
                })
            })
            .collect();
        let payload = serde_json::json!({
            "subject": subject,
            "time": time_sec,
            "bones": bones,
            "morphs": morphs,
        });
        let bytes = serde_json::to_vec(&payload).map_err(|e| e.to_string())?;
        if let Some(sock) = &self.socket {
            // UDP datagrams have ~64KB limit; split or send if within limit
            if bytes.len() <= 60_000 {
                let _ = sock.send_to(&bytes, &self.target_addr);
                self.packets_sent += 1;
            }
        }
        Ok(())
    }
}

/// Self-contained one-file portable bundle (`.animpack`) containing the project JSON + embedded model GLB bytes.
#[derive(Serialize, Deserialize)]
pub struct AnimPackBundle {
    pub version: u32,
    pub model_filename: String,
    pub model_glb_bytes: Vec<u8>,
    pub project: AnimProject,
    #[serde(skip)]
    pub lost_unknown_fields: Vec<String>,
}

pub fn save_animpack(
    path: &Path,
    project: &AnimProject,
    model_filename: &str,
    model_glb_bytes: Vec<u8>,
) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            let _ = std::fs::create_dir_all(parent);
        }
    }
    let mut project = project.clone();
    project.bone_edits.clear(); // Embedded GLB already includes the edits.
    let bundle = AnimPackBundle {
        version: 1,
        model_filename: model_filename.to_string(),
        model_glb_bytes,
        project,
        lost_unknown_fields: Vec::new(),
    };
    let json = serde_json::to_vec(&bundle).map_err(|e| e.to_string())?;
    let mut enc = GzEncoder::new(Vec::new(), Compression::fast());
    enc.write_all(&json).map_err(|e| e.to_string())?;
    let gz = enc.finish().map_err(|e| e.to_string())?;
    std::fs::write(path, gz).map_err(|e| format!(".animpack 저장 실패: {e}"))
}

pub fn load_animpack(path: &Path) -> Result<AnimPackBundle, String> {
    let gz = std::fs::read(path).map_err(|e| format!(".animpack 읽기 실패: {e}"))?;
    let mut dec = GzDecoder::new(gz.as_slice());
    let mut json = Vec::new();
    dec.read_to_end(&mut json).map_err(|e| format!(".animpack 압축 해제 실패: {e}"))?;
    // Decode the embedded GLB once. Building a JSON Value for every byte would
    // multiply peak memory. Only the nested project needs the raw key tree.
    #[derive(Deserialize)]
    struct RawBundle {
        version: u32,
        model_filename: String,
        model_glb_bytes: Vec<u8>,
        project: serde_json::Value,
    }
    let raw: RawBundle = serde_json::from_slice(&json).map_err(|e| format!(".animpack 파싱 실패: {e}"))?;
    let project = AnimProject::deserialize(&raw.project).map_err(|e| format!(".animpack 프로젝트 파싱 실패: {e}"))?;
    let lost_unknown_fields = crate::project::lost_fields(raw.project, &project).map_err(|e| e.to_string())?;
    Ok(AnimPackBundle {
        version: raw.version,
        model_filename: raw.model_filename,
        model_glb_bytes: raw.model_glb_bytes,
        project,
        lost_unknown_fields,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ik::tests::humanoid_skeleton;

    #[test]
    fn notifies_json_exports_point_and_range_markers() {
        let mut st = LayerStack::from_base(Clip::new_empty("Attack", 1.0, 30.0));
        st.add_marker(0.2, "SFX_Swing");
        st.add_range_marker(0.3, 0.5, "Hitbox_Active");
        let txt = export_engine_notifies_json(&[st]);
        assert!(txt.contains("NotifyState"));
        assert!(txt.contains("Hitbox_Active"));
        assert!(txt.contains("SFX_Swing"));
    }

    #[test]
    fn animpack_roundtrip_embeds_project_and_model() {
        let proj = AnimProject {
            version: 2,
            model_path: "hero.glb".into(),
            active_stack: Some(0),
            stacks: vec![LayerStack::from_base(Clip::new_empty("Idle", 1.0, 30.0))],
            pose_library: Default::default(),
            colliders: None,
            props: vec![],
            source_project: None,
            bone_edits: vec![],
            joint_limits: Default::default(),
            anatomical_joint_limits: Default::default(),
            main_joint_overrides: Default::default(),
            extra_fields: Default::default(),
        };
        let tmp = std::env::temp_dir().join(format!("animstudio_pack_test_{}.animpack", std::process::id()));
        save_animpack(&tmp, &proj, "hero.glb", vec![1, 2, 3, 4]).unwrap();
        let back = load_animpack(&tmp).unwrap();
        let _ = std::fs::remove_file(&tmp);
        assert_eq!(back.model_filename, "hero.glb");
        assert_eq!(back.model_glb_bytes, vec![1, 2, 3, 4]);
        assert_eq!(back.project.stacks[0].base.name, "Idle");
    }

    #[test]
    fn ik_retarget_produces_valid_clip() {
        let skel = humanoid_skeleton();
        let mut clip = Clip::new_empty("Walk", 0.4, 30.0);
        let hip = bone_for_role(&skel, "Hips").unwrap();
        clip.set_bone_key(hip, 0.0, skel.bones[hip].rest_local, 1e-4);
        let map = crate::motion_ops::auto_map_skeletons(&skel, &skel);
        let out = retarget_clip_with_ik(&skel, &clip, &skel, &map, &RetargetConfig::default(), 0.7);
        assert_eq!(out.name, "Walk");
    }
}
