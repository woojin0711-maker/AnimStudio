//! Native pure-Rust OpenUSD ASCII (`.usda`) SkelRoot + Skeleton + SkelAnimation exporter.

use std::fmt::Write as _;
use std::path::Path;

use glam::Mat4;

use crate::io::LoadError;
use crate::layer::LayerStack;
use crate::mesh::Model;

/// Exports `model` and `stack` to a self-contained OpenUSD ASCII (`.usda`) file
/// compatible with Unreal Engine, Maya, Blender, and Houdini USD importers.
pub fn export_usda(
    path: &Path,
    model: &Model,
    stack: &LayerStack,
    anim_only: bool,
) -> Result<(), LoadError> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }

    let skel = &model.skeleton;
    let fps = stack.fps().max(1.0) as f64;
    let dur = stack.duration().max(1.0 / fps);
    let end_frame = (dur * fps).round().max(1.0) as usize;

    let mut out = String::with_capacity(64 * 1024);
    let _ = writeln!(out, "#usda 1.0");
    let _ = writeln!(out, "(");
    let _ = writeln!(out, "    defaultPrim = \"Character\"");
    let _ = writeln!(out, "    doc = \"Exported by AnimStudio\"");
    let _ = writeln!(out, "    endTimeCode = {end_frame}");
    let _ = writeln!(out, "    framesPerSecond = {fps}");
    let _ = writeln!(out, "    metersPerUnit = 1");
    let _ = writeln!(out, "    startTimeCode = 0");
    let _ = writeln!(out, "    timeCodesPerSecond = {fps}");
    let _ = writeln!(out, "    upAxis = \"Y\"");
    let _ = writeln!(out, ")\n");

    let idents = usd_joint_idents(skel);
    let joint_paths: Vec<String> = (0..skel.bones.len())
        .map(|i| usd_joint_path(skel, &idents, i))
        .collect();
    let rest = skel.rest_pose();
    let bind_world = skel.compute_world_matrices(&rest);

    let _ = writeln!(out, "def SkelRoot \"Character\"");
    let _ = writeln!(out, "{{");
    let _ = writeln!(out, "    def Skeleton \"Skeleton\"");
    let _ = writeln!(out, "    {{");
    let _ = write!(out, "        uniform token[] joints = [");
    for (i, jp) in joint_paths.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        let _ = write!(out, "\"{jp}\"");
    }
    let _ = writeln!(out, "]");

    let _ = write!(out, "        uniform matrix4d[] bindTransforms = [");
    for (i, m) in bind_world.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        write_usd_mat4(&mut out, *m);
    }
    let _ = writeln!(out, "]");

    let _ = write!(out, "        uniform matrix4d[] restTransforms = [");
    for (i, tf) in rest.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        write_usd_mat4(
            &mut out,
            Mat4::from_scale_rotation_translation(tf.scale, tf.rotation, tf.translation),
        );
    }
    let _ = writeln!(out, "]");
    let _ = writeln!(out, "        rel skel:animationSource = </Character/Skeleton/Anim>");

    // SkelAnimation
    let _ = writeln!(out, "        def SkelAnimation \"Anim\"");
    let _ = writeln!(out, "        {{");
    let _ = write!(out, "            uniform token[] joints = [");
    for (i, jp) in joint_paths.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        let _ = write!(out, "\"{jp}\"");
    }
    let _ = writeln!(out, "]");

    let mut poses = Vec::with_capacity(end_frame + 1);
    for f in 0..=end_frame {
        let t = (f as f64 / fps).min(dur);
        poses.push((f, stack.evaluate(skel, t)));
    }

    let _ = writeln!(out, "            float3[] translations.timeSamples = {{");
    for (f, pose) in &poses {
        let _ = write!(out, "                {f}: [");
        for (i, tf) in pose.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            let _ = write!(out, "({:.5}, {:.5}, {:.5})", tf.translation.x, tf.translation.y, tf.translation.z);
        }
        let _ = writeln!(out, "],");
    }
    let _ = writeln!(out, "            }}");

    let _ = writeln!(out, "            quatf[] rotations.timeSamples = {{");
    for (f, pose) in &poses {
        let _ = write!(out, "                {f}: [");
        for (i, tf) in pose.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            let q = tf.rotation.normalize();
            // USD quatf order is (real, i, j, k) = (w, x, y, z)
            let _ = write!(out, "({:.5}, {:.5}, {:.5}, {:.5})", q.w, q.x, q.y, q.z);
        }
        let _ = writeln!(out, "],");
    }
    let _ = writeln!(out, "            }}");

    let _ = writeln!(out, "            half3[] scales.timeSamples = {{");
    for (f, pose) in &poses {
        let _ = write!(out, "                {f}: [");
        for (i, tf) in pose.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            let _ = write!(out, "({:.4}, {:.4}, {:.4})", tf.scale.x, tf.scale.y, tf.scale.z);
        }
        let _ = writeln!(out, "],");
    }
    let _ = writeln!(out, "            }}");
    let _ = writeln!(out, "        }}");
    let _ = writeln!(out, "    }}");

    // Optional Skinned Mesh primitives
    if !anim_only {
        for (pi, prim) in model.primitives.iter().enumerate() {
            if prim.vertices.is_empty() || prim.indices.is_empty() {
                continue;
            }
            let _ = writeln!(out, "    def Mesh \"Mesh_{pi}\" (prepend apiSchemas = [\"SkelBindingAPI\"])");
            let _ = writeln!(out, "    {{");
            let _ = writeln!(out, "        rel skel:skeleton = </Character/Skeleton>");
            let tri_count = prim.indices.len() / 3;
            let _ = write!(out, "        int[] faceVertexCounts = [");
            for i in 0..tri_count {
                if i > 0 {
                    out.push_str(", ");
                }
                out.push('3');
            }
            let _ = writeln!(out, "]");
            let _ = write!(out, "        int[] faceVertexIndices = [");
            for (i, &idx) in prim.indices.iter().take(tri_count * 3).enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                let _ = write!(out, "{idx}");
            }
            let _ = writeln!(out, "]");
            let _ = write!(out, "        point3f[] points = [");
            for (i, v) in prim.vertices.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                let _ = write!(out, "({:.5}, {:.5}, {:.5})", v.position[0], v.position[1], v.position[2]);
            }
            let _ = writeln!(out, "]");
            let _ = write!(out, "        int[] primvars:skel:jointIndices = [");
            for (i, v) in prim.vertices.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                let _ = write!(out, "{}, {}, {}, {}", v.joints[0], v.joints[1], v.joints[2], v.joints[3]);
            }
            let _ = writeln!(out, "] (elementSize = 4, interpolation = \"vertex\")");
            let _ = write!(out, "        float[] primvars:skel:jointWeights = [");
            for (i, v) in prim.vertices.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                let _ = write!(out, "{:.4}, {:.4}, {:.4}, {:.4}", v.weights[0], v.weights[1], v.weights[2], v.weights[3]);
            }
            let _ = writeln!(out, "] (elementSize = 4, interpolation = \"vertex\")");
            let _ = writeln!(out, "    }}");
        }
    }

    let _ = writeln!(out, "}}");
    std::fs::write(path, out)?;
    Ok(())
}

fn usd_ident(name: &str) -> String {
    let mut s: String = name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' })
        .collect();
    if s.is_empty() || s.as_bytes()[0].is_ascii_digit() {
        s.insert(0, '_');
    }
    s
}

/// The name of every joint. Names outside ASCII all become `_`, so one its sibling already has gets the bone's number.
fn usd_joint_idents(skel: &crate::skeleton::Skeleton) -> Vec<String> {
    let mut used = std::collections::HashSet::new();
    skel.bones
        .iter()
        .enumerate()
        .map(|(i, b)| {
            let mut ident = usd_ident(&b.name);
            while !used.insert((b.parent, ident.clone())) {
                ident = format!("{ident}_{i}");
            }
            ident
        })
        .collect()
}

fn usd_joint_path(skel: &crate::skeleton::Skeleton, idents: &[String], mut idx: usize) -> String {
    let mut parts = Vec::new();
    let mut guard = 0usize;
    loop {
        parts.push(idents[idx].as_str());
        match skel.bones[idx].parent {
            Some(p) if p < skel.bones.len() && guard < skel.bones.len() => {
                idx = p;
                guard += 1;
            }
            _ => break,
        }
    }
    parts.reverse();
    parts.join("/")
}

fn write_usd_mat4(out: &mut String, m: Mat4) {
    // USD uses row-vector multiplication (transpose of column-major glam Mat4)
    let c = m.to_cols_array_2d();
    let _ = write!(
        out,
        "( ({:.5}, {:.5}, {:.5}, {:.5}), ({:.5}, {:.5}, {:.5}, {:.5}), ({:.5}, {:.5}, {:.5}, {:.5}), ({:.5}, {:.5}, {:.5}, {:.5}) )",
        c[0][0], c[0][1], c[0][2], c[0][3],
        c[1][0], c[1][1], c[1][2], c[1][3],
        c[2][0], c[2][1], c[2][2], c[2][3],
        c[3][0], c[3][1], c[3][2], c[3][3],
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clip::Clip;
    use crate::ik::tests::humanoid_skeleton;

    #[test]
    fn usda_export_writes_valid_skel_animation() {
        let skel = humanoid_skeleton();
        let mut clip = Clip::new_empty("idle", 0.2, 30.0);
        clip.set_bone_key(0, 0.0, crate::skeleton::Transform::IDENTITY, 1e-4);
        let stack = LayerStack::from_base(clip);
        let model = Model {
            name: "Hero".into(),
            skeleton: skel,
            primitives: vec![],
            materials: vec![],
            clips: vec![],
            bounds_min: glam::Vec3::ZERO,
            bounds_max: glam::Vec3::ONE,
        };
        let tmp = std::env::temp_dir().join(format!("animstudio_usd_test_{}.usda", std::process::id()));
        export_usda(&tmp, &model, &stack, true).unwrap();
        let content = std::fs::read_to_string(&tmp).unwrap();
        let _ = std::fs::remove_file(&tmp);
        assert!(content.starts_with("#usda 1.0"));
        assert!(content.contains("def SkelAnimation \"Anim\""));
        assert!(content.contains("rotations.timeSamples"));
    }
}
