use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};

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
    let candidates = [
        r"C:\Program Files\Blender Foundation\Blender 5.2\blender.exe",
        r"C:\Program Files\Blender Foundation\Blender 4.5\blender.exe",
        r"C:\Program Files\Blender Foundation\Blender 4.3\blender.exe",
    ];
    for c in candidates {
        let p = PathBuf::from(c);
        if p.exists() {
            return Ok(p);
        }
    }
    Err(LoadError::Fbx(
        "Blender 실행 파일을 찾을 수 없습니다(ANIMSTUDIO_BLENDER 환경변수로 지정 가능)."
            .to_string(),
    ))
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

    let pid = std::process::id();
    let tmp_glb = std::env::temp_dir().join(format!("animstudio_fbx_bridge_{pid}.glb"));
    let tmp_tex_dir = std::env::temp_dir().join(format!("animstudio_fbx_tex_{pid}"));
    std::fs::create_dir_all(&tmp_tex_dir)?;
    export_glb(&tmp_glb, model, stacks)?;

    let (axis_fwd, axis_up, scale_opt) = match preset {
        FbxPreset::Unreal => ("-Y", "Z", "FBX_SCALE_ALL"),
        FbxPreset::Unity => ("-Z", "Y", "FBX_SCALE_UNITS"),
    };

    let glb_escaped = tmp_glb.to_string_lossy().replace('\\', "/");
    let tex_dir_escaped = tmp_tex_dir.to_string_lossy().replace('\\', "/");
    let fbx_escaped = path.to_string_lossy().replace('\\', "/");

    let py = format!(
        r#"import bpy
bpy.ops.wm.read_factory_settings(use_empty=True)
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
        let out_fbx = std::env::temp_dir().join("animstudio_m6_roundtrip.fbx");

        export_fbx(&out_fbx, &model, &[stack], FbxPreset::Unreal).expect("export fbx via blender");
        let reloaded = load_model(&out_fbx).expect("reload exported fbx");
        let _ = std::fs::remove_file(&out_fbx);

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
}
