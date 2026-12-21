//! Native pure-Rust BVH (Biovision Hierarchy) motion-capture exporter and importer.

use std::fmt::Write as _;
use std::path::Path;

use glam::{EulerRot, Mat4, Quat, Vec3};

use crate::clip::{Clip, Track};
use crate::io::LoadError;
use crate::layer::LayerStack;
use crate::mesh::Model;
use crate::skeleton::{Bone, Skeleton, Transform};

/// Exports a single `LayerStack` to standard `.bvh` format (ZXY Euler rotation order, metres).
pub fn export_bvh(path: &Path, skeleton: &Skeleton, stack: &LayerStack) -> Result<(), LoadError> {
    if skeleton.bones.is_empty() {
        return Err(LoadError::Fbx("본이 없어 BVH를 내보낼 수 없습니다.".into()));
    }
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }

    let mut children: Vec<Vec<usize>> = vec![Vec::new(); skeleton.bones.len()];
    let mut roots = Vec::new();
    for (i, b) in skeleton.bones.iter().enumerate() {
        match b.parent {
            Some(p) if p < skeleton.bones.len() => children[p].push(i),
            _ => roots.push(i),
        }
    }
    let root = *roots.first().unwrap_or(&0);

    let mut out = String::with_capacity(64 * 1024);
    out.push_str("HIERARCHY\n");
    let mut order = Vec::new();
    write_bvh_joint(&mut out, skeleton, &children, root, 0, true, &mut order);

    let fps = stack.fps().max(1.0) as f64;
    let dur = stack.duration().max(1.0 / fps);
    let frames = ((dur * fps).round() as usize).max(1) + 1;
    let frame_time = 1.0 / fps;

    let _ = writeln!(out, "MOTION");
    let _ = writeln!(out, "Frames: {frames}");
    let _ = writeln!(out, "Frame Time: {frame_time:.6}");

    for f in 0..frames {
        let t = (f as f64 * frame_time).min(dur);
        let pose = stack.evaluate(skeleton, t);
        let mut first_val = true;
        for (ord_idx, &bi) in order.iter().enumerate() {
            let tf = pose.get(bi).copied().unwrap_or(Transform::IDENTITY);
            let rest = skeleton.bones[bi].rest_local;
            // BVH rotations are relative to rest orientation (offset defines rest translation)
            let rel_q = (rest.rotation.conjugate() * tf.rotation).normalize();
            let (rz, rx, ry) = rel_q.to_euler(EulerRot::ZXY);
            if ord_idx == 0 {
                // Root writes 6 channels: Xpos Ypos Zpos Zrot Xrot Yrot
                let _ = write!(
                    out,
                    "{:.5} {:.5} {:.5} {:.4} {:.4} {:.4}",
                    tf.translation.x,
                    tf.translation.y,
                    tf.translation.z,
                    rz.to_degrees(),
                    rx.to_degrees(),
                    ry.to_degrees()
                );
                first_val = false;
            } else {
                if !first_val {
                    out.push(' ');
                }
                let _ = write!(
                    out,
                    "{:.4} {:.4} {:.4}",
                    rz.to_degrees(),
                    rx.to_degrees(),
                    ry.to_degrees()
                );
                first_val = false;
            }
        }
        out.push('\n');
    }

    std::fs::write(path, out)?;
    Ok(())
}

fn write_bvh_joint(
    out: &mut String,
    skel: &Skeleton,
    children: &[Vec<usize>],
    bi: usize,
    indent: usize,
    is_root: bool,
    order: &mut Vec<usize>,
) {
    order.push(bi);
    let pad = "  ".repeat(indent);
    let name: String = skel.bones[bi]
        .name
        .chars()
        .map(|c| if c.is_whitespace() { '_' } else { c })
        .collect();
    let kw = if is_root { "ROOT" } else { "JOINT" };
    let _ = writeln!(out, "{pad}{kw} {name}");
    let _ = writeln!(out, "{pad}{{");
    let off = skel.bones[bi].rest_local.translation;
    let _ = writeln!(out, "{pad}  OFFSET {:.5} {:.5} {:.5}", off.x, off.y, off.z);
    if is_root {
        let _ = writeln!(
            out,
            "{pad}  CHANNELS 6 Xposition Yposition Zposition Zrotation Xrotation Yrotation"
        );
    } else {
        let _ = writeln!(out, "{pad}  CHANNELS 3 Zrotation Xrotation Yrotation");
    }
    if children[bi].is_empty() {
        let _ = writeln!(out, "{pad}  End Site");
        let _ = writeln!(out, "{pad}  {{");
        let _ = writeln!(out, "{pad}    OFFSET 0.00000 0.08000 0.00000");
        let _ = writeln!(out, "{pad}  }}");
    } else {
        for &c in &children[bi] {
            write_bvh_joint(out, skel, children, c, indent + 1, false, order);
        }
    }
    let _ = writeln!(out, "{pad}}}");
}

#[derive(Debug, Clone, Copy)]
enum BvhChan {
    Xpos,
    Ypos,
    Zpos,
    Xrot,
    Yrot,
    Zrot,
}

/// Loads a `.bvh` file into a skeleton-only `Model` containing 1 `Clip` (auto-converts cm -> m if tall > 10).
pub fn load_bvh(path: &Path) -> Result<Model, LoadError> {
    let text = std::fs::read_to_string(path)?;
    let mut lines = text.lines().map(str::trim).filter(|l| !l.is_empty());

    let mut bones: Vec<Bone> = Vec::new();
    let mut bone_channels: Vec<Vec<BvhChan>> = Vec::new();
    let mut stack: Vec<Option<usize>> = Vec::new();
    let mut in_end_site = false;

    while let Some(line) = lines.next() {
        if line.eq_ignore_ascii_case("MOTION") {
            break;
        }
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.is_empty() {
            continue;
        }
        match parts[0].to_ascii_uppercase().as_str() {
            "ROOT" | "JOINT" => {
                let name = parts.get(1).copied().unwrap_or("bone").to_string();
                let parent = stack.last().copied().flatten();
                let idx = bones.len();
                bones.push(Bone {
                    name,
                    parent,
                    rest_local: Transform::IDENTITY,
                    inverse_bind: Mat4::IDENTITY,
                });
                bone_channels.push(Vec::new());
                stack.push(Some(idx));
                in_end_site = false;
            }
            "END" => {
                stack.push(None);
                in_end_site = true;
            }
            "OFFSET" if !in_end_site => {
                if let Some(Some(bi)) = stack.last().copied() {
                    if parts.len() >= 4 {
                        let x: f32 = parts[1].parse().unwrap_or(0.0);
                        let y: f32 = parts[2].parse().unwrap_or(0.0);
                        let z: f32 = parts[3].parse().unwrap_or(0.0);
                        bones[bi].rest_local.translation = Vec3::new(x, y, z);
                    }
                }
            }
            "CHANNELS" if !in_end_site => {
                if let Some(Some(bi)) = stack.last().copied() {
                    let count: usize = parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0);
                    let mut chs = Vec::with_capacity(count);
                    for tok in parts.iter().skip(2).take(count) {
                        let c = match tok.to_ascii_lowercase().as_str() {
                            "xposition" => BvhChan::Xpos,
                            "yposition" => BvhChan::Ypos,
                            "zposition" => BvhChan::Zpos,
                            "xrotation" => BvhChan::Xrot,
                            "yrotation" => BvhChan::Yrot,
                            _ => BvhChan::Zrot,
                        };
                        chs.push(c);
                    }
                    bone_channels[bi] = chs;
                }
            }
            "}" => {
                if let Some(popped) = stack.pop() {
                    if popped.is_none() {
                        in_end_site = false;
                    }
                }
            }
            _ => {}
        }
    }

    if bones.is_empty() {
        return Err(LoadError::Fbx("BVH 파일에서 본 계층을 읽지 못했습니다.".into()));
    }

    // Auto-scale cm -> m when skeleton offsets exceed 10 units.
    let max_off = bones
        .iter()
        .map(|b| b.rest_local.translation.length())
        .fold(0.0_f32, f32::max);
    let unit_scale: f32 = if max_off > 10.0 { 0.01 } else { 1.0 };
    if (unit_scale - 1.0).abs() > 1e-4 {
        for b in &mut bones {
            b.rest_local.translation *= unit_scale;
        }
    }

    let mut skel = Skeleton { bones };
    let rest_world = skel.compute_world_matrices(&skel.rest_pose());
    for (b, w) in skel.bones.iter_mut().zip(&rest_world) {
        b.inverse_bind = w.inverse();
    }

    let mut frame_time = 1.0 / 30.0_f64;
    let mut frame_rows: Vec<Vec<f32>> = Vec::new();
    for line in lines {
        let low = line.to_ascii_lowercase();
        if low.starts_with("frames:") {
            continue;
        }
        if low.starts_with("frame time:") {
            if let Some(val) = line.split(':').nth(1).and_then(|s| s.trim().parse::<f64>().ok()) {
                if val > 1e-5 {
                    frame_time = val;
                }
            }
            continue;
        }
        let vals: Vec<f32> = line
            .split_whitespace()
            .filter_map(|s| s.parse::<f32>().ok())
            .collect();
        if !vals.is_empty() {
            frame_rows.push(vals);
        }
    }

    let fps = (1.0 / frame_time).round().clamp(1.0, 240.0) as f32;
    let duration = ((frame_rows.len().saturating_sub(1)) as f64 * frame_time).max(1.0 / fps as f64);
    let clip_name = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "bvh_clip".to_string());
    let mut tracks: Vec<Track> = (0..skel.bones.len()).map(Track::new).collect();

    for (fi, row) in frame_rows.iter().enumerate() {
        let t = fi as f64 * frame_time;
        let mut cursor = 0usize;
        for (bi, chs) in bone_channels.iter().enumerate() {
            let mut pos = skel.bones[bi].rest_local.translation;
            let mut has_pos = false;
            let mut q = Quat::IDENTITY;
            let mut has_rot = false;
            for &ch in chs {
                let v = row.get(cursor).copied().unwrap_or(0.0);
                cursor += 1;
                match ch {
                    BvhChan::Xpos => {
                        pos.x = v * unit_scale;
                        has_pos = true;
                    }
                    BvhChan::Ypos => {
                        pos.y = v * unit_scale;
                        has_pos = true;
                    }
                    BvhChan::Zpos => {
                        pos.z = v * unit_scale;
                        has_pos = true;
                    }
                    BvhChan::Xrot => {
                        q = q * Quat::from_rotation_x(v.to_radians());
                        has_rot = true;
                    }
                    BvhChan::Yrot => {
                        q = q * Quat::from_rotation_y(v.to_radians());
                        has_rot = true;
                    }
                    BvhChan::Zrot => {
                        q = q * Quat::from_rotation_z(v.to_radians());
                        has_rot = true;
                    }
                }
            }
            if has_pos {
                tracks[bi].translations.push((t, pos));
            }
            if has_rot {
                tracks[bi].rotations.push((t, (skel.bones[bi].rest_local.rotation * q).normalize()));
            }
        }
    }
    tracks.retain(|tr| !tr.is_empty());

    let clip = Clip {
        name: clip_name.clone(),
        duration,
        fps,
        tracks,
        interpolation: crate::clip::Interpolation::Linear,
        looping: false,
        morph_tracks: Default::default(),
    };

    let mut model = Model {
        name: clip_name,
        skeleton: skel,
        primitives: Vec::new(),
        materials: Vec::new(),
        clips: vec![clip],
        bounds_min: Vec3::new(-0.5, 0.0, -0.5),
        bounds_max: Vec3::new(0.5, 1.8, 0.5),
    };
    let (mn, mx) = model.compute_bounds();
    model.bounds_min = mn;
    model.bounds_max = mx;
    Ok(model)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ik::tests::humanoid_skeleton;

    #[test]
    fn bvh_export_and_reload_roundtrips_motion() {
        let skel = humanoid_skeleton();
        let mut clip = Clip::new_empty("wave", 0.5, 30.0);
        let arm = skel.find_bone_by_name("upperarm_r").unwrap();
        let rest = skel.bones[arm].rest_local;
        clip.set_bone_key(arm, 0.0, rest, 1e-4);
        let mut raised = rest;
        raised.rotation = (rest.rotation * Quat::from_rotation_z(1.0)).normalize();
        clip.set_bone_key(arm, 0.5, raised, 1e-4);
        let stack = LayerStack::from_base(clip);

        let tmp = std::env::temp_dir().join(format!("animstudio_bvh_test_{}.bvh", std::process::id()));
        export_bvh(&tmp, &skel, &stack).unwrap();
        let loaded = load_bvh(&tmp).unwrap();
        let _ = std::fs::remove_file(&tmp);

        assert_eq!(loaded.clips.len(), 1);
        assert!(loaded.skeleton.bones.len() >= 10);
        let reloaded_arm = loaded.skeleton.find_bone_by_name("upperarm_r").unwrap();
        let end_pose = crate::clip::sample_pose(&loaded.skeleton, &loaded.clips[0], 0.5);
        // BVH stores rotations relative to bind/rest orientation (rest_local.rotation is IDENTITY in BVH).
        let expected_rel = Quat::from_rotation_z(1.0);
        let angle = end_pose[reloaded_arm].rotation.angle_between(expected_rel);
        assert!(angle < 0.02, "expected BVH roundtrip angle < 0.02 rad, got {angle}");
    }
}
