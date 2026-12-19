use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};

use crate::io::glb_exporter::animated_bones;
use crate::io::{export_glb, LoadError};
use crate::layer::LayerStack;
use crate::mesh::Model;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FbxPreset {
    Unreal,
    Unity,
}

fn find_blender_exe() -> Result<PathBuf, LoadError> {
    if let Ok(env_p) = std::env::var("ANIMSTUDIO_BLENDER") {
        let p = PathBuf::from(env_p);
        if p.exists() {
            return Ok(p);
        }
    }
    newest_blender(Path::new(r"C:\Program Files\Blender Foundation")).ok_or_else(|| {
        LoadError::Fbx(
            "Blender 실행 파일을 찾을 수 없습니다(ANIMSTUDIO_BLENDER 환경변수로 지정 가능)."
                .to_string(),
        )
    })
}

/// The newest `Blender X.Y` folder in `dir` that holds a blender.exe.
fn newest_blender(dir: &Path) -> Option<PathBuf> {
    std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            // As numbers: 4.10 is newer than 4.9.
            let version: Vec<u32> =
                name.strip_prefix("Blender ")?.split('.').map(|p| p.parse().ok()).collect::<Option<_>>()?;
            let exe = e.path().join("blender.exe");
            exe.is_file().then_some((version, exe))
        })
        .max()
        .map(|(_, exe)| exe)
}

/// Bones above one named `root`. Files exported from Unreal wrap the skeleton in a node that the
/// loader turns into a bone, but the Unreal skeleton starts at `root` and rejects an extra parent.
/// Empty when such a bone is skinned or animated: then it is a real part of the rig.
fn unreal_wrapper_bones(model: &Model, stacks: &[LayerStack]) -> Vec<usize> {
    let bones = &model.skeleton.bones;
    let mut cur = bones
        .iter()
        .position(|b| b.name.eq_ignore_ascii_case("root"))
        .and_then(|i| bones[i].parent);
    let mut out = Vec::new();
    while let Some(i) = cur {
        out.push(i);
        cur = bones[i].parent;
    }
    let skinned = model.primitives.iter().flat_map(|p| &p.vertices).any(|v| {
        v.joints.iter().zip(&v.weights).any(|(&j, &w)| w > 0.0 && out.contains(&(j as usize)))
    });
    // Keys that only hold the rest pose do not count.
    let moves = |t: &crate::clip::Track| {
        let rest = bones[t.bone_index].rest_local;
        t.translations.iter().any(|(_, v)| v.distance(rest.translation) > 1e-4)
            || t.rotations.iter().any(|(_, q)| q.angle_between(rest.rotation) > 1e-3)
            || t.scales.iter().any(|(_, v)| v.distance(rest.scale) > 1e-4)
    };
    let animated = stacks.iter().any(|s| {
        std::iter::once(&s.base)
            .chain(s.layers.iter().map(|l| &l.clip))
            .any(|c| c.tracks.iter().any(|t| out.contains(&t.bone_index) && moves(t)))
    });
    if skinned || animated {
        out.clear();
    }
    out
}

pub fn export_fbx(
    path: &Path,
    model: &Model,
    stacks: &[LayerStack],
    preset: FbxPreset,
) -> Result<(), LoadError> {
    let blender = find_blender_exe()?;
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }

    // Two exports at once must not write over each other's bridge file.
    static SEQ: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let id = format!("{}_{}", std::process::id(), SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
    let tmp_glb = std::env::temp_dir().join(format!("animstudio_fbx_bridge_{id}.glb"));
    let tmp_tex_dir = std::env::temp_dir().join(format!("animstudio_fbx_tex_{id}"));
    std::fs::create_dir_all(&tmp_tex_dir)?;
    let wrappers = match preset {
        FbxPreset::Unreal => unreal_wrapper_bones(model, stacks),
        FbxPreset::Unity => Vec::new(),
    };
    // The wrapper bones are deleted below. A curve left on one no longer resolves, and Blender's FBX
    // exporter then skips that whole action without a word as soon as the file has two or more.
    let mut bridged = stacks.to_vec();
    for st in &mut bridged {
        for clip in std::iter::once(&mut st.base).chain(st.layers.iter_mut().map(|l| &mut l.clip)) {
            clip.tracks.retain(|t| !wrappers.contains(&t.bone_index));
        }
    }
    export_glb(&tmp_glb, model, &bridged)?;
    // Unreal only converts a file's units when an import option is on, so a file in metres can come
    // in 100 times too small. Blender's glTF importer scales to this unit; no data is touched here.
    let unit_metres = match preset {
        FbxPreset::Unreal => 0.01,
        FbxPreset::Unity => 1.0,
    };

    let (axis_fwd, axis_up, scale_opt) = match preset {
        FbxPreset::Unreal => ("-Y", "Z", "FBX_SCALE_ALL"),
        FbxPreset::Unity => ("-Z", "Y", "FBX_SCALE_UNITS"),
    };

    // Blender samples on its scene rate (24 by default), which would thin out a 30 or 60 fps clip.
    let fps = stacks.iter().map(|s| s.fps()).fold(0.0_f32, f32::max);
    let fps = if fps >= 1.0 { fps.round() as u32 } else { 30 };
    let wrapper_names = wrappers
        .iter()
        .map(|&i| serde_json::to_string(&model.skeleton.bones[i].name).unwrap_or_default())
        .collect::<Vec<_>>()
        .join(", ");

    let glb_escaped = tmp_glb.to_string_lossy().replace('\\', "/");
    let tex_dir_escaped = tmp_tex_dir.to_string_lossy().replace('\\', "/");
    let fbx_escaped = path.to_string_lossy().replace('\\', "/");

    let py = format!(
        r#"import bpy
bpy.ops.wm.read_factory_settings(use_empty=True)
bpy.context.scene.render.fps = {fps}
bpy.context.scene.unit_settings.scale_length = {unit_metres}
bpy.ops.import_scene.gltf(filepath=r'{glb_escaped}')
for col in list(bpy.data.collections):
    if col.name == 'glTF_not_exported':
        for obj in list(col.objects):
            bpy.data.objects.remove(obj, do_unlink=True)
        bpy.data.collections.remove(col)
for obj in bpy.data.objects:
    if obj.type == 'ARMATURE' and obj.pose:
        for pb in obj.pose.bones:
            pb.custom_shape = None
        # The exporter writes the pose it finds as the file's default pose, which would be the first
        # frame of a clip. Every clip is still baked from its own action.
        if obj.animation_data:
            obj.animation_data.action = None
        for pb in obj.pose.bones:
            pb.matrix_basis.identity()
bpy.context.view_layer.update()
wrappers = [{wrapper_names}]
if wrappers:
    arm = next(o for o in bpy.data.objects if o.type == 'ARMATURE')
    bpy.context.view_layer.objects.active = arm
    bpy.ops.object.mode_set(mode='EDIT')
    for name in wrappers:
        eb = arm.data.edit_bones.get(name)
        if eb:
            arm.data.edit_bones.remove(eb)
    bpy.ops.object.mode_set(mode='OBJECT')
for i, img in enumerate(bpy.data.images):
    if img.size[0] > 0:
        img.filepath_raw = rf'{tex_dir_escaped}/tex_{{i}}.png'
        img.file_format = 'PNG'
        img.save()
for mat in bpy.data.materials:
    if not mat.use_nodes or not mat.node_tree:
        continue
    nt = mat.node_tree
    bsdf = next((n for n in nt.nodes if n.type == 'BSDF_PRINCIPLED'), None)
    tex = next((n for n in nt.nodes if n.type == 'TEX_IMAGE' and n.image), None)
    if bsdf and tex:
        bc = bsdf.inputs.get('Base Color')
        if bc is not None:
            for lk in list(bc.links):
                nt.links.remove(lk)
            nt.links.new(tex.outputs['Color'], bc)
bpy.ops.export_scene.fbx(
    filepath=r'{fbx_escaped}',
    use_selection=False,
    apply_unit_scale=True,
    apply_scale_options='{scale_opt}',
    axis_forward='{axis_fwd}',
    axis_up='{axis_up}',
    bake_anim=True,
    bake_anim_use_all_actions=True,
    bake_anim_force_startend_keying=True,
    bake_anim_simplify_factor=0.0,
    add_leaf_bones=False,
    path_mode='COPY',
    embed_textures=True
)
"#
    );

    let out = Command::new(&blender)
        .arg("-b")
        .arg("--factory-startup")
        .arg("--python-exit-code")
        .arg("1")
        .arg("--python-expr")
        .arg(py)
        .output();
    let _ = std::fs::remove_file(&tmp_glb);
    let _ = std::fs::remove_dir_all(&tmp_tex_dir);

    let out = out.map_err(|e| LoadError::Fbx(format!("Blender 실행 실패: {e}")))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let stdout = String::from_utf8_lossy(&out.stdout);
        return Err(LoadError::Fbx(format!(
            "Blender FBX 내보내기 실패: {stderr}\n{stdout}"
        )));
    }
    if !path.exists() {
        return Err(LoadError::Fbx(
            "Blender 실행 후 출력 FBX 파일이 생성되지 않았습니다.".to_string(),
        ));
    }
    // Blender reports success even when it left a clip out, so count what is really in the file.
    let written = ufbx::load_file(&path.to_string_lossy(), ufbx::LoadOpts::default())
        .map_err(|e| LoadError::Fbx(format!("내보낸 FBX를 다시 읽지 못했습니다: {}", e.description)))?
        .anim_stacks
        .len();
    // A clip without keys is not in the bridge file either.
    let bones = model.skeleton.bones.len();
    let expected = bridged.iter().filter(|s| !animated_bones(s, bones).is_empty()).count();
    if written < expected {
        return Err(LoadError::Fbx(format!(
            "FBX에 클립 {expected}개 중 {written}개만 들어갔습니다. 클립을 하나씩 내보내거나 GLB로 내보내세요."
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::io::load_model;
    use std::path::Path;

    #[test]
    fn fbx_export_roundtrip_blender() {
        let src = Path::new(r"D:\3dmaking\outputs\heavenly_demon_motion\HeavenlyDemon_motions.glb");
        if !src.exists() || find_blender_exe().is_err() {
            return;
        }
        let model = load_model(src).expect("load source glb");
        let stack = LayerStack::from_base(model.clips[0].clone());
        let out_fbx = std::env::temp_dir().join(format!("animstudio_m6_roundtrip_{}.fbx", std::process::id()));

        export_fbx(&out_fbx, &model, &[stack], FbxPreset::Unreal).expect("export fbx via blender");
        let reloaded = load_model(&out_fbx).expect("reload exported fbx");
        let _ = std::fs::remove_file(&out_fbx);

        // The file opens in the character's own rest pose, not in the clip's first frame.
        let rest = |m: &Model| m.skeleton.compute_world_matrices(&m.skeleton.rest_pose());
        let (before, after) = (rest(&model), rest(&reloaded));
        for (i, b) in model.skeleton.bones.iter().enumerate() {
            let Some(j) = reloaded.skeleton.bones.iter().position(|r| r.name == b.name) else { continue };
            let off = before[i].w_axis.truncate().distance(after[j].w_axis.truncate());
            assert!(off < 2e-3, "{} rests {off} m away", b.name);
        }
        assert!(!reloaded.skeleton.bones.is_empty());
        assert!(!reloaded.clips.is_empty());
        assert_eq!(reloaded.total_triangles(), model.total_triangles());
        let src_tex_count = model
            .materials
            .iter()
            .filter(|m| m.base_color_texture.is_some())
            .count();
        let dst_tex_count = reloaded
            .materials
            .iter()
            .filter(|m| m.base_color_texture.is_some())
            .count();
        assert!(
            dst_tex_count >= src_tex_count,
            "expected >= {src_tex_count} textured materials, got {dst_tex_count}"
        );
        let h = reloaded.bounds_max.y - reloaded.bounds_min.y;
        assert!(h > 0.5 && h < 2.5, "unexpected fbx roundtrip height {h}");
    }

    #[test]
    fn finds_the_newest_installed_blender() {
        let dir = std::env::temp_dir().join(format!("animstudio_blenders_{}", std::process::id()));
        for v in ["Blender 4.9", "Blender 4.10", "Blender 3.6", "Blender Launcher"] {
            std::fs::create_dir_all(dir.join(v)).unwrap();
            std::fs::write(dir.join(v).join("blender.exe"), b"").unwrap();
        }
        // Uninstalling can leave an empty folder behind.
        std::fs::create_dir_all(dir.join("Blender 6.0")).unwrap();
        let found = newest_blender(&dir);
        let none = newest_blender(&dir.join("missing"));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(found, Some(dir.join("Blender 4.10").join("blender.exe")));
        assert_eq!(none, None);
    }

    #[test]
    fn an_empty_clip_does_not_fail_the_export() {
        use crate::clip::Clip;
        use crate::mesh::{MeshPrimitive, SkinnedVertex};
        use glam::Vec3;
        if find_blender_exe().is_err() {
            return;
        }
        let v = |x: f32, y: f32| SkinnedVertex {
            position: [x, y, 0.0],
            normal: [0.0, 0.0, 1.0],
            uv: [0.0; 2],
            joints: [2, 0, 0, 0],
            weights: [1.0, 0.0, 0.0, 0.0],
        };
        let model = Model {
            name: "t".into(),
            skeleton: crate::ik::tests::humanoid_skeleton(),
            primitives: vec![MeshPrimitive {
                name: "p".into(),
                vertices: vec![v(0.0, 0.0), v(1.0, 0.0), v(0.0, 1.0)],
                indices: vec![0, 1, 2],
                material_index: None,
                morph_targets: vec![],
            }],
            materials: vec![],
            clips: vec![],
            bounds_min: Vec3::ZERO,
            bounds_max: Vec3::ONE,
        };
        let mut moving = Clip::new_empty("moving", 1.0, 30.0);
        let mut tf = model.skeleton.bones[2].rest_local;
        moving.set_bone_key(2, 0.0, tf, 1e-4);
        tf.translation.y -= 0.2;
        moving.set_bone_key(2, 1.0, tf, 1e-4);
        let stacks = [LayerStack::from_base(moving), LayerStack::from_base(Clip::new_empty("new", 1.0, 30.0))];
        let out = std::env::temp_dir().join(format!("animstudio_empty_clip_{}.fbx", std::process::id()));
        let res = export_fbx(&out, &model, &stacks, FbxPreset::Unity);
        let _ = std::fs::remove_file(&out);
        res.expect("the clip with keys is in the file");
    }

    /// Blender adds an armature object named like our first bone, so two nodes of the file mean that one bone.
    #[test]
    fn a_unity_fbx_plays_upright_on_the_model_it_came_from() {
        use crate::clip::{sample_pose, Clip};
        use crate::mesh::{MeshPrimitive, SkinnedVertex};
        use glam::{Quat, Vec3};
        let mut skeleton = crate::limbs::tests::rig("
            Armature - 0 0 0
            root Armature 0 0 0
            pelvis root 0 1 0
            spine_01 pelvis 0 1.3 0
        ");
        // As the game's own models come in: the top bone carries the turn from Z up to Y up.
        let turn = Quat::from_rotation_x(-std::f32::consts::FRAC_PI_2);
        skeleton.bones[0].rest_local.rotation = turn;
        skeleton.bones[1].rest_local.rotation = turn.inverse();
        let world = skeleton.compute_world_matrices(&skeleton.rest_pose());
        for (b, w) in skeleton.bones.iter_mut().zip(world) {
            b.inverse_bind = w.inverse();
        }
        let corner = |x: f32, y: f32| SkinnedVertex {
            position: [x, y, 0.0],
            normal: [0.0, 0.0, 1.0],
            uv: [0.0; 2],
            joints: [2, 0, 0, 0],
            weights: [1.0, 0.0, 0.0, 0.0],
        };
        let model = Model {
            name: "t".into(),
            primitives: vec![MeshPrimitive {
                name: "p".into(),
                // Two triangles of one square, with a vertex of its own for every corner as the FBX loader gives them.
                vertices: [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 0.0), (1.0, 1.0), (0.0, 1.0)].map(|(x, y)| corner(x, y)).to_vec(),
                indices: (0..6).collect(),
                material_index: None,
                morph_targets: vec![],
            }],
            skeleton,
            materials: vec![],
            clips: vec![],
            bounds_min: Vec3::ZERO,
            bounds_max: Vec3::ONE,
        };
        let square = model.primitives[0].welded();
        assert_eq!((square.vertices.len(), square.indices), (4, vec![0, 1, 2, 0, 2, 3]));
        if find_blender_exe().is_err() {
            return;
        }
        let mut clip = Clip::new_empty("c", 1.0, 30.0);
        let mut tf = model.skeleton.bones[2].rest_local;
        clip.set_bone_key(2, 0.0, tf, 1e-4);
        tf.translation.y -= 0.3;
        tf.rotation = Quat::from_rotation_x(0.5) * tf.rotation;
        clip.set_bone_key(2, 1.0, tf, 1e-4);
        clip.set_bone_key(0, 0.0, model.skeleton.bones[0].rest_local, 1e-4);
        let out = std::env::temp_dir().join(format!("animstudio_unity_back_{}.fbx", std::process::id()));
        export_fbx(&out, &model, &[LayerStack::from_base(clip.clone())], FbxPreset::Unity).expect("export");
        let back = crate::io::load_clips_for_skeleton(&out, &model.skeleton).expect("read back");
        let again = load_model(&out).expect("the file as a model");
        let _ = std::fs::remove_file(&out);
        let world = |c: &Clip| model.skeleton.compute_world_matrices(&sample_pose(&model.skeleton, c, 1.0));
        let (want, got) = (world(&clip), world(&back[0]));
        for b in 0..model.skeleton.bones.len() {
            let (a, b) = (want[b].transform_point3(Vec3::ONE), got[b].transform_point3(Vec3::ONE));
            assert!(a.distance(b) < 1e-3, "{a} {b}");
        }
        assert_eq!(again.total_triangles(), 2);
    }

    /// What comes out must match what Unreal itself exports: centimetres, the clip's own frame rate,
    /// and `root` as the top bone.
    #[test]
    fn unreal_fbx_has_unreal_units_rate_and_root() {
        use crate::clip::Clip;
        let home = std::env::var("USERPROFILE").unwrap_or_default();
        let src = &Path::new(&home)
            .join(r"Documents\DoM_SourceArt\Monster\_all_monsters_export\09_KnightSpearShield\SK_DOM_KnightV3.fbx");
        if !src.exists() || find_blender_exe().is_err() {
            return;
        }
        let model = load_model(src).expect("load body");
        let pelvis = model.skeleton.find_bone_by_name("pelvis").unwrap();
        let mut clip = Clip::new_empty("c", 1.0, 30.0);
        let mut tf = model.skeleton.bones[pelvis].rest_local;
        clip.set_bone_key(pelvis, 0.0, tf, 1e-4);
        tf.translation.z -= 0.2;
        clip.set_bone_key(pelvis, 1.0, tf, 1e-4);
        // A key that just holds the wrapper at rest must not keep it in the file.
        clip.set_bone_key(0, 0.0, model.skeleton.bones[0].rest_local, 1e-4);
        let out = std::env::temp_dir().join(format!("animstudio_unreal_layout_{}.fbx", std::process::id()));
        // Two clips, because the exporter only drops actions once there is more than one.
        let mut still = Clip::new_empty("still", 1.0, 30.0);
        still.set_bone_key(pelvis, 0.0, model.skeleton.bones[pelvis].rest_local, 1e-4);
        let stacks = [LayerStack::from_base(clip), LayerStack::from_base(still)];
        export_fbx(&out, &model, &stacks, FbxPreset::Unreal).expect("export");
        let scene = ufbx::load_file(out.to_str().unwrap(), ufbx::LoadOpts::default()).expect("read back");
        let _ = std::fs::remove_file(&out);

        assert!((scene.settings.frames_per_second - 30.0).abs() < 1e-6);
        assert!((scene.settings.unit_meters - 0.01).abs() < 1e-9);
        let root = scene.nodes.iter().find(|n| n.element.name.as_ref() == "root").unwrap();
        assert!(root.parent.as_ref().unwrap().bone.is_none(), "root must be the top bone");
        let p = scene.nodes.iter().find(|n| n.element.name.as_ref() == "pelvis").unwrap();
        assert_eq!(scene.anim_stacks.len(), 2);
        let moved = scene.anim_stacks.iter().find(|a| !a.element.name.contains("still")).unwrap();
        let z = |t: f64| p.evaluate_transform(&moved.anim, t).translation.z;
        assert!((z(0.0) - z(1.0) - 20.0).abs() < 0.01, "{} {}", z(0.0), z(1.0));
    }
}
