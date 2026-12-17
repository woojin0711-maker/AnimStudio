use std::path::{Path, PathBuf};

use glam::{EulerRot, Quat, Vec3};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::bone_edit::{apply_bone_edits, BoneEdit};
use crate::cleanup::{
    check_loop_continuity, fix_rotation_flips, make_in_place, make_seamless_loop,
    retime_clip_segments, smooth_bone_range, trim_clip, RetimeSegment,
};
use crate::clip::{Clip, Interpolation};
use crate::history::EditHistory;
use crate::ik::{
    auto_detect_chain, auto_detect_two_bone_chain, classify_bone_part, solve_fabrik,
    solve_full_body_limb_pull, solve_two_bone_ik, solve_viewport_translate_drag, BodyPartGroup,
    KinematicMode, PartKinematicConfig,
};
use crate::io::{export_fbx, export_glb, load_clips_for_skeleton, load_model, FbxPreset};
use crate::layer::{LayerMode, LayerStack};
use crate::mesh::Model;
use crate::motion_ops::{
    auto_map_skeletons, bake_detected_foot_plants, cut_clip_for_stitch, detect_foot_plants,
    load_and_retarget_clips, retarget_clip, stitch_clips_crossfade, AutoFootLockConfig,
    CrossfadeConfig, RetargetConfig,
};
use crate::physics::{
    auto_generate_colliders, bake_spring_chains_to_layer, BodyCollider, PhysicsRangeConfig,
    SpringChainConfig,
};
use crate::pose_tools::{
    align_bone_with_parent, apply_world_pin_to_range, mirror_pose, plant_feet_to_floor,
    PoseLibrary,
};
use crate::presets::PresetStore;
use crate::project::{load_project, save_project, AnimProject, SavedProp, PROJECT_VERSION};
use crate::skeleton::Transform;

pub const KEY_EPS: f64 = 1e-3;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RpcRequest {
    pub id: u64,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RpcResponse {
    pub id: u64,
    pub ok: bool,
    pub result: Value,
    pub error: Option<String>,
}

pub struct AnimSession {
    pub model: Option<Model>,
    pub model_path: Option<PathBuf>,
    pub project_path: Option<PathBuf>,
    pub stacks: Vec<LayerStack>,
    pub active_stack: Option<usize>,
    pub working_pose: Vec<Transform>,
    pub selected_bone: Option<usize>,
    pub selected_bones: Vec<usize>,
    pub play_time: f64,
    pub ik_limits: bool,
    pub history: EditHistory<LayerStack>,
    pub pose_library: PoseLibrary,
    /// Carried through untouched so saving a project from the MCP session keeps them.
    pub colliders: Option<Vec<BodyCollider>>,
    pub prop: Option<SavedProp>,
    pub bone_edits: Vec<BoneEdit>,
}

impl Default for AnimSession {
    fn default() -> Self {
        Self {
            model: None,
            model_path: None,
            project_path: None,
            stacks: Vec::new(),
            active_stack: None,
            working_pose: Vec::new(),
            selected_bone: None,
            selected_bones: Vec::new(),
            play_time: 0.0,
            ik_limits: true,
            history: EditHistory::new(64),
            pose_library: PoseLibrary::default(),
            colliders: None,
            prop: None,
            bone_edits: Vec::new(),
        }
    }
}

impl AnimSession {
    pub fn current_stack(&self) -> Option<&LayerStack> {
        self.active_stack.and_then(|i| self.stacks.get(i))
    }

    pub fn current_stack_mut(&mut self) -> Option<&mut LayerStack> {
        self.active_stack.and_then(|i| self.stacks.get_mut(i))
    }

    pub fn ensure_active_stack(&mut self) -> Option<usize> {
        self.model.as_ref()?;
        if let Some(idx) = self.active_stack {
            if idx < self.stacks.len() {
                return Some(idx);
            }
        }
        let name = format!("Clip_{}", self.stacks.len() + 1);
        self.stacks
            .push(LayerStack::from_base(Clip::new_empty(name, 2.0, 30.0)));
        let idx = self.stacks.len() - 1;
        self.active_stack = Some(idx);
        self.play_time = 0.0;
        Some(idx)
    }

    pub fn sync_working_pose(&mut self) {
        let Some(model) = &self.model else {
            self.working_pose.clear();
            return;
        };
        self.working_pose = match self.active_stack.and_then(|i| self.stacks.get(i)) {
            Some(stack) => stack.evaluate(&model.skeleton, self.play_time),
            None => model.skeleton.rest_pose(),
        };
    }

    pub fn record_history(&mut self, label: impl Into<String>) {
        if let Some(st) = self.current_stack().cloned() {
            self.history.record(label, st);
        }
    }

    pub fn key_bone_at_current_time(&mut self, bone_index: usize, desired_local: Transform) {
        let Some(stack_idx) = self.ensure_active_stack() else {
            return;
        };
        let Some(model) = &self.model else {
            return;
        };
        self.stacks[stack_idx].set_bone_pose_at(
            &model.skeleton,
            self.play_time,
            bone_index,
            desired_local,
            KEY_EPS,
        );
    }

    pub fn apply_pose_diff_and_key(&mut self, next: &[Transform], key_all_diff: bool) {
        let Some(skel) = self.model.as_ref().map(|m| m.skeleton.clone()) else {
            return;
        };
        let prev = self.working_pose.clone();
        self.working_pose = next.to_vec();
        if key_all_diff {
            for (bi, &tf) in next.iter().enumerate() {
                if bi < skel.bones.len() && prev.get(bi).copied() != Some(tf) {
                    self.key_bone_at_current_time(bi, tf);
                }
            }
        }
    }

    pub fn load_model_path(&mut self, path: &Path) -> Result<(), String> {
        let model = load_model(path).map_err(|e| e.to_string())?;
        crate::ik::set_joint_limit_overrides(Default::default());
        self.stacks = model
            .clips
            .iter()
            .cloned()
            .map(LayerStack::from_base)
            .collect();
        self.active_stack = if self.stacks.is_empty() {
            None
        } else {
            Some(0)
        };
        self.play_time = 0.0;
        self.selected_bone = None;
        self.selected_bones.clear();
        self.history.clear();
        self.model_path = Some(path.to_path_buf());
        self.project_path = None;
        self.colliders = None;
        self.prop = None;
        self.bone_edits.clear();
        self.model = Some(model);
        self.sync_working_pose();
        Ok(())
    }

    pub fn load_anim_path(&mut self, path: &Path) -> Result<usize, String> {
        let model = self
            .model
            .as_ref()
            .ok_or_else(|| "먼저 모델을 불러오세요.".to_string())?;
        let new_clips = load_clips_for_skeleton(path, &model.skeleton).map_err(|e| e.to_string())?;
        if new_clips.is_empty() {
            return Err("일치하는 본 트랙이 있는 클립이 없습니다.".to_string());
        }
        let first_new = self.stacks.len();
        let count = new_clips.len();
        self.stacks
            .extend(new_clips.into_iter().map(LayerStack::from_base));
        self.active_stack = Some(first_new);
        self.play_time = 0.0;
        self.history.clear();
        self.sync_working_pose();
        Ok(count)
    }

    pub fn open_project_path(&mut self, path: &Path) -> Result<(), String> {
        let proj = load_project(path).map_err(|e| e.to_string())?;
        let mut mpath = PathBuf::from(&proj.model_path);
        if mpath.is_relative() {
            if let Some(dir) = path.parent() {
                mpath = dir.join(&mpath);
            }
        }
        let mut model = load_model(&mpath).map_err(|e| e.to_string())?;
        apply_bone_edits(&mut model, &proj.bone_edits)?;
        self.bone_edits = proj.bone_edits;
        self.stacks = proj.stacks;
        self.active_stack = proj
            .active_stack
            .filter(|&i| i < self.stacks.len())
            .or_else(|| {
                if self.stacks.is_empty() {
                    None
                } else {
                    Some(0)
                }
            });
        self.play_time = 0.0;
        self.selected_bone = None;
        self.selected_bones.clear();
        self.history.clear();
        self.model_path = Some(mpath);
        self.project_path = Some(path.to_path_buf());
        self.pose_library = proj.pose_library;
        self.colliders = proj.colliders;
        self.prop = proj.prop;
        crate::ik::set_joint_limit_overrides(proj.joint_limits);
        self.model = Some(model);
        self.sync_working_pose();
        Ok(())
    }

    pub fn to_project(&self) -> Result<AnimProject, String> {
        let model_path = self
            .model_path
            .as_ref()
            .ok_or_else(|| "로드된 모델이 없습니다.".to_string())?;
        Ok(AnimProject {
            version: PROJECT_VERSION,
            model_path: model_path.display().to_string(),
            active_stack: self.active_stack,
            stacks: self.stacks.clone(),
            pose_library: self.pose_library.clone(),
            colliders: self.colliders.clone(),
            prop: self.prop.clone(),
            source_project: None,
            bone_edits: self.bone_edits.clone(),
            joint_limits: crate::ik::joint_limit_overrides(),
        })
    }

    pub fn save_project_path(&mut self, path: &Path) -> Result<(), String> {
        let proj = self.to_project()?;
        save_project(path, &proj).map_err(|e| e.to_string())?;
        self.project_path = Some(path.to_path_buf());
        Ok(())
    }

    pub fn undo(&mut self) -> Option<String> {
        let idx = self.active_stack?;
        let cur = self.stacks.get(idx)?.clone();
        let (label, prev) = self.history.undo(cur)?;
        self.stacks[idx] = prev;
        self.sync_working_pose();
        Some(label)
    }

    pub fn redo(&mut self) -> Option<String> {
        let idx = self.active_stack?;
        let cur = self.stacks.get(idx)?.clone();
        let (label, next) = self.history.redo(cur)?;
        self.stacks[idx] = next;
        self.sync_working_pose();
        Some(label)
    }

    pub fn resolve_bone(&self, val: &Value) -> Result<usize, String> {
        let model = self
            .model
            .as_ref()
            .ok_or_else(|| "로드된 모델이 없습니다.".to_string())?;
        if let Some(i) = val.as_u64() {
            let idx = i as usize;
            if idx < model.skeleton.bones.len() {
                return Ok(idx);
            }
            return Err(format!("범위를 벗어난 본 인덱스: {idx}"));
        }
        if let Some(s) = val.as_str() {
            return model
                .skeleton
                .find_bone_by_name(s)
                .ok_or_else(|| format!("본을 찾을 수 없습니다: {s}"));
        }
        self.selected_bone
            .ok_or_else(|| "본 이름/인덱스가 없고 선택된 본도 없습니다.".to_string())
    }

    pub fn execute_rpc(&mut self, method: &str, params: &Value) -> Result<Value, String> {
        match method {
            "get_scene_info" => {
                let model_info = self.model.as_ref().map(|m| {
                    let bones: Vec<Value> = m
                        .skeleton
                        .bones
                        .iter()
                        .enumerate()
                        .map(|(i, b)| {
                            json!({
                                "index": i,
                                "name": b.name,
                                "parent": b.parent,
                            })
                        })
                        .collect();
                    json!({
                        "name": m.name,
                        "bone_count": m.skeleton.bones.len(),
                        "vertices": m.total_vertices(),
                        "triangles": m.total_triangles(),
                        "bones": bones,
                    })
                });
                let clips: Vec<Value> = self
                    .stacks
                    .iter()
                    .enumerate()
                    .map(|(i, s)| {
                        json!({
                            "index": i,
                            "name": s.base.name,
                            "duration": s.duration(),
                            "fps": s.fps(),
                            "interpolation": s.base.interpolation.as_str(),
                            "looping": s.base.looping,
                            "layers": s.layers.iter().enumerate().map(|(li, l)| json!({
                                "index": li,
                                "name": l.name,
                                "mode": format!("{:?}", l.mode),
                                "enabled": l.enabled,
                                "weight": l.weight,
                                "interpolation": l.clip.interpolation.as_str(),
                                "looping": l.clip.looping,
                            })).collect::<Vec<_>>(),
                            "active_layer": s.active_layer,
                        })
                    })
                    .collect();
                Ok(json!({
                    "model": model_info,
                    "model_path": self.model_path.as_ref().map(|p| p.display().to_string()),
                    "project_path": self.project_path.as_ref().map(|p| p.display().to_string()),
                    "active_stack": self.active_stack,
                    "play_time": self.play_time,
                    "selected_bone": self.selected_bone,
                    "selected_bones": self.selected_bones,
                    "clips": clips,
                }))
            }
            "load_model" => {
                let p = params["path"]
                    .as_str()
                    .ok_or_else(|| "path 파라미터가 필요합니다.".to_string())?;
                self.load_model_path(Path::new(p))?;
                Ok(json!({ "loaded": p }))
            }
            "load_anim" => {
                let p = params["path"]
                    .as_str()
                    .ok_or_else(|| "path 파라미터가 필요합니다.".to_string())?;
                let count = self.load_anim_path(Path::new(p))?;
                Ok(json!({ "loaded_clips": count }))
            }
            "open_project" => {
                let p = params["path"]
                    .as_str()
                    .ok_or_else(|| "path 파라미터가 필요합니다.".to_string())?;
                self.open_project_path(Path::new(p))?;
                Ok(json!({ "opened": p }))
            }
            "save_project" => {
                let p = params["path"]
                    .as_str()
                    .ok_or_else(|| "path 파라미터가 필요합니다.".to_string())?;
                self.save_project_path(Path::new(p))?;
                Ok(json!({ "saved": p }))
            }
            "set_time" => {
                let t = params["time"]
                    .as_f64()
                    .ok_or_else(|| "time 파라미터가 필요합니다.".to_string())?;
                self.play_time = t.max(0.0);
                self.sync_working_pose();
                Ok(json!({ "time": self.play_time }))
            }
            "select_bone" => {
                if let Some(arr) = params["bones"].as_array() {
                    let mut list = Vec::new();
                    for v in arr {
                        let bi = self.resolve_bone(v)?;
                        if !list.contains(&bi) {
                            list.push(bi);
                        }
                    }
                    self.selected_bone = list.last().copied();
                    self.selected_bones = list;
                    Ok(json!({
                        "selected_bone": self.selected_bone,
                        "selected_bones": self.selected_bones,
                    }))
                } else {
                    let bi = self.resolve_bone(&params["bone"])?;
                    if params["add"].as_bool() == Some(true) {
                        if !self.selected_bones.contains(&bi) {
                            self.selected_bones.push(bi);
                        }
                    } else {
                        self.selected_bones = vec![bi];
                    }
                    self.selected_bone = Some(bi);
                    Ok(json!({
                        "selected_bone": self.selected_bone,
                        "selected_bones": self.selected_bones,
                    }))
                }
            }
            "get_bone_pose" => {
                let bi = self.resolve_bone(&params["bone"])?;
                let model = self
                    .model
                    .as_ref()
                    .ok_or_else(|| "로드된 모델이 없습니다.".to_string())?;
                let tf = self
                    .working_pose
                    .get(bi)
                    .copied()
                    .unwrap_or_else(|| model.skeleton.bones[bi].rest_local);
                let world = model.skeleton.compute_world_matrices(&self.working_pose);
                let wpos = world.get(bi).map(|m| m.transform_point3(Vec3::ZERO)).unwrap_or(Vec3::ZERO);
                let (rx, ry, rz) = tf.rotation.to_euler(EulerRot::XYZ);
                Ok(json!({
                    "bone_index": bi,
                    "name": model.skeleton.bones[bi].name,
                    "translation": tf.translation.to_array(),
                    "rotation_quat": tf.rotation.to_array(),
                    "rotation_deg": [rx.to_degrees(), ry.to_degrees(), rz.to_degrees()],
                    "scale": tf.scale.to_array(),
                    "world_position": wpos.to_array(),
                }))
            }
            "set_bone_pose" => {
                let bi = self.resolve_bone(&params["bone"])?;
                if let Some(t) = params["time"].as_f64() {
                    self.play_time = t.max(0.0);
                    self.sync_working_pose();
                }
                self.ensure_active_stack();
                self.record_history("MCP Set Bone Pose");
                let mut tf = self
                    .working_pose
                    .get(bi)
                    .copied()
                    .ok_or_else(|| "유효하지 않은 본 인덱스".to_string())?;
                if let Some(arr) = params["translation"].as_array() {
                    if arr.len() == 3 {
                        tf.translation = Vec3::new(
                            arr[0].as_f64().unwrap_or(0.0) as f32,
                            arr[1].as_f64().unwrap_or(0.0) as f32,
                            arr[2].as_f64().unwrap_or(0.0) as f32,
                        );
                    }
                }
                if let Some(arr) = params["rotation_deg"].as_array() {
                    if arr.len() == 3 {
                        tf.rotation = Quat::from_euler(
                            EulerRot::XYZ,
                            (arr[0].as_f64().unwrap_or(0.0) as f32).to_radians(),
                            (arr[1].as_f64().unwrap_or(0.0) as f32).to_radians(),
                            (arr[2].as_f64().unwrap_or(0.0) as f32).to_radians(),
                        )
                        .normalize();
                    }
                } else if let Some(arr) = params["rotation_quat"].as_array() {
                    if arr.len() == 4 {
                        tf.rotation = Quat::from_xyzw(
                            arr[0].as_f64().unwrap_or(0.0) as f32,
                            arr[1].as_f64().unwrap_or(0.0) as f32,
                            arr[2].as_f64().unwrap_or(0.0) as f32,
                            arr[3].as_f64().unwrap_or(1.0) as f32,
                        )
                        .normalize();
                    }
                }
                if let Some(arr) = params["scale"].as_array() {
                    if arr.len() == 3 {
                        tf.scale = Vec3::new(
                            arr[0].as_f64().unwrap_or(1.0) as f32,
                            arr[1].as_f64().unwrap_or(1.0) as f32,
                            arr[2].as_f64().unwrap_or(1.0) as f32,
                        );
                    }
                }
                if let Some(slot) = self.working_pose.get_mut(bi) {
                    *slot = tf;
                }
                self.key_bone_at_current_time(bi, tf);
                self.sync_working_pose();
                Ok(json!({ "bone_index": bi, "time": self.play_time }))
            }
            "solve_ik" => {
                let bi = self.resolve_bone(&params["end_bone"])?;
                if let Some(t) = params["time"].as_f64() {
                    self.play_time = t.max(0.0);
                    self.sync_working_pose();
                }
                let arr = params["target_world"]
                    .as_array()
                    .filter(|a| a.len() == 3)
                    .ok_or_else(|| "target_world [x, y, z]가 필요합니다.".to_string())?;
                let target = Vec3::new(
                    arr[0].as_f64().unwrap_or(0.0) as f32,
                    arr[1].as_f64().unwrap_or(0.0) as f32,
                    arr[2].as_f64().unwrap_or(0.0) as f32,
                );
                let pole = params["pole_world"].as_array().and_then(|a| {
                    (a.len() == 3).then(|| {
                        Vec3::new(
                            a[0].as_f64().unwrap_or(0.0) as f32,
                            a[1].as_f64().unwrap_or(0.0) as f32,
                            a[2].as_f64().unwrap_or(0.0) as f32,
                        )
                    })
                });
                let limits = params["apply_limits"].as_bool().unwrap_or(self.ik_limits);
                let full_body_pull = params["full_body_pull"].as_bool().unwrap_or(false);
                let body_pull_strength = params["body_pull_strength"]
                    .as_f64()
                    .map(|v| (v as f32).clamp(0.0, 1.0))
                    .unwrap_or(1.0);
                self.ensure_active_stack();
                self.record_history("MCP Solve IK");
                let skel = self
                    .model
                    .as_ref()
                    .ok_or_else(|| "로드된 모델이 없습니다.".to_string())?
                    .skeleton
                    .clone();
                let mut cfg = PartKinematicConfig::default();
                cfg.set_all(KinematicMode::Ik);
                cfg.apply_limits = limits;
                cfg.full_body_pull = full_body_pull;
                cfg.body_pull_strength = body_pull_strength;
                let part = classify_bone_part(&skel, bi);
                let solved = if part == BodyPartGroup::Torso {
                    let base_world = skel.compute_world_matrices(&self.working_pose);
                    let cur_pos = base_world
                        .get(bi)
                        .map(|m| m.transform_point3(Vec3::ZERO))
                        .unwrap_or(Vec3::ZERO);
                    let delta_world = target - cur_pos;
                    solve_viewport_translate_drag(
                        &skel,
                        &self.working_pose,
                        &base_world,
                        &[bi],
                        bi,
                        delta_world,
                        &cfg,
                        None,
                    )
                } else if full_body_pull {
                    solve_full_body_limb_pull(&skel, &self.working_pose, bi, target, pole, &cfg)
                } else if let Some((rb, mb, eb)) = auto_detect_two_bone_chain(&skel, bi) {
                    solve_two_bone_ik(&skel, &self.working_pose, rb, mb, eb, target, pole, limits)
                } else {
                    let chain = auto_detect_chain(&skel, bi, 4);
                    solve_fabrik(&skel, &self.working_pose, &chain, target, 16, 1e-4, limits)
                };
                self.apply_pose_diff_and_key(&solved, true);
                let world = skel.compute_world_matrices(&self.working_pose);
                let end_pos = world[bi].transform_point3(Vec3::ZERO);
                Ok(json!({ "end_bone": bi, "end_world": end_pos.to_array() }))
            }
            "add_layer" => {
                self.ensure_active_stack()
                    .ok_or_else(|| "로드된 모델이 없습니다.".to_string())?;
                self.record_history("MCP Add Layer");
                let name = params["name"].as_str().unwrap_or("Layer").to_string();
                let mode = match params["mode"].as_str().unwrap_or("additive").to_ascii_lowercase().as_str() {
                    "override" => LayerMode::Override,
                    _ => LayerMode::Additive,
                };
                let idx = self
                    .current_stack_mut()
                    .unwrap()
                    .add_layer(name, mode);
                self.sync_working_pose();
                Ok(json!({ "layer_index": idx }))
            }
            "set_layer_weight" => {
                let li = params["layer_index"]
                    .as_u64()
                    .ok_or_else(|| "layer_index가 필요합니다.".to_string())? as usize;
                self.record_history("MCP Set Layer Weight");
                let st = self
                    .current_stack_mut()
                    .ok_or_else(|| "활성 클립이 없습니다.".to_string())?;
                let layer = st
                    .layers
                    .get_mut(li)
                    .ok_or_else(|| format!("레이어 인덱스 범위 초과: {li}"))?;
                if let Some(w) = params["weight"].as_f64() {
                    layer.weight = (w as f32).clamp(0.0, 1.0);
                }
                if let Some(en) = params["enabled"].as_bool() {
                    layer.enabled = en;
                }
                self.sync_working_pose();
                Ok(json!({ "layer_index": li }))
            }
            "bake_layers" => {
                let skel = self
                    .model
                    .as_ref()
                    .ok_or_else(|| "로드된 모델이 없습니다.".to_string())?
                    .skeleton
                    .clone();
                self.record_history("MCP Bake Layers");
                self.current_stack_mut()
                    .ok_or_else(|| "활성 클립이 없습니다.".to_string())?
                    .bake_to_base(&skel);
                self.sync_working_pose();
                Ok(json!({ "baked": true }))
            }
            "pin_bone_range" => {
                let bi = self.resolve_bone(&params["bone"])?;
                let s = params["start_time"].as_f64().unwrap_or(0.0);
                let e = params["end_time"].as_f64().unwrap_or(0.5);
                let b = params["blend_time"].as_f64().unwrap_or(0.05);
                self.ensure_active_stack();
                self.record_history("MCP Pin Range");
                let skel = self.model.as_ref().unwrap().skeleton.clone();
                let lim = self.ik_limits;
                let st = self.current_stack_mut().unwrap();
                let n = apply_world_pin_to_range(&skel, st, bi, s, e, b, lim)?;
                self.sync_working_pose();
                Ok(json!({ "keyed_frames": n }))
            }
            "snap_to_floor" => {
                let bi = self.resolve_bone(&params["bone"])?;
                let floor_y = params["floor_y"].as_f64().unwrap_or(0.0) as f32;
                self.ensure_active_stack();
                self.record_history("MCP Snap Floor");
                let model = self
                    .model
                    .as_ref()
                    .ok_or_else(|| "로드된 모델이 없습니다.".to_string())?;
                let skel = model.skeleton.clone();
                let hulls = model.compute_bone_local_hulls();
                let next = plant_feet_to_floor(
                    &skel,
                    &self.working_pose,
                    Some(&hulls),
                    &[bi],
                    floor_y,
                    self.ik_limits,
                    true,
                );
                self.apply_pose_diff_and_key(&next, true);
                Ok(json!({ "snapped_bone": bi }))
            }
            "align_bone" => {
                let bi = self.resolve_bone(&params["bone"])?;
                self.ensure_active_stack();
                self.record_history("MCP Align Bone");
                let skel = self.model.as_ref().unwrap().skeleton.clone();
                let next = align_bone_with_parent(&skel, &self.working_pose, bi);
                self.apply_pose_diff_and_key(&next, true);
                Ok(json!({ "aligned_bone": bi }))
            }
            "mirror_pose" => {
                let skel = self
                    .model
                    .as_ref()
                    .ok_or_else(|| "로드된 모델이 없습니다.".to_string())?
                    .skeleton
                    .clone();
                self.ensure_active_stack();
                self.record_history("MCP Mirror Pose");
                let next = mirror_pose(&skel, &self.working_pose);
                self.apply_pose_diff_and_key(&next, true);
                Ok(json!({ "mirrored": true }))
            }
            "smooth_range" => {
                let bi = self.resolve_bone(&params["bone"])?;
                let s = params["start_time"].as_f64().unwrap_or(0.0);
                let e = params["end_time"].as_f64().unwrap_or(1.0);
                let r = params["radius_frames"].as_u64().unwrap_or(2) as usize;
                let str_v = params["strength"].as_f64().unwrap_or(0.7) as f32;
                self.record_history("MCP Smooth Range");
                let st = self
                    .current_stack_mut()
                    .ok_or_else(|| "활성 클립이 없습니다.".to_string())?;
                let ok = smooth_bone_range(st.active_clip_mut(), bi, s, e, r, str_v);
                self.sync_working_pose();
                Ok(json!({ "smoothed": ok }))
            }
            "fix_flips" => {
                self.record_history("MCP Fix Flips");
                let st = self
                    .current_stack_mut()
                    .ok_or_else(|| "활성 클립이 없습니다.".to_string())?;
                let n = fix_rotation_flips(st.active_clip_mut());
                self.sync_working_pose();
                Ok(json!({ "fixed": n }))
            }
            "trim_clip" => {
                let s = params["start_time"].as_f64().unwrap_or(0.0);
                let e = params["end_time"].as_f64().unwrap_or(1.0);
                self.record_history("MCP Trim Clip");
                let st = self
                    .current_stack_mut()
                    .ok_or_else(|| "활성 클립이 없습니다.".to_string())?;
                trim_clip(st.active_clip_mut(), s, e);
                self.play_time = 0.0;
                self.sync_working_pose();
                Ok(json!({ "duration": self.current_stack().unwrap().duration() }))
            }
            "set_interpolation" => {
                let mode = match params["mode"].as_str() {
                    Some(raw) => Some(Interpolation::parse(raw).ok_or_else(|| {
                        format!("알 수 없는 보간 '{raw}'. smooth, linear, step 중 하나를 쓰세요.")
                    })?),
                    None => None,
                };
                let looping = params["looping"].as_bool();
                if mode.is_none() && looping.is_none() {
                    return Err("mode(smooth, linear, step)나 looping(true/false) 중 하나는 필요합니다.".to_string());
                }
                if self.current_stack().is_none() {
                    return Err("활성 클립이 없습니다.".to_string());
                }
                self.record_history("MCP Set Interpolation");
                let st = self
                    .current_stack_mut()
                    .ok_or_else(|| "활성 클립이 없습니다.".to_string())?;
                let target = match st.active_layer {
                    Some(i) if i < st.layers.len() => format!("layer {i}"),
                    _ => "base".to_string(),
                };
                let clip = st.active_clip_mut();
                if let Some(mode) = mode {
                    clip.interpolation = mode;
                }
                if let Some(looping) = looping {
                    clip.looping = looping;
                }
                let (mode, looping) = (clip.interpolation, clip.looping);
                self.sync_working_pose();
                Ok(json!({ "interpolation": mode.as_str(), "looping": looping, "clip": target }))
            }
            "retime_segments" => {
                let arr = params["segments"]
                    .as_array()
                    .ok_or_else(|| "segments 배열이 필요합니다.".to_string())?;
                let segs: Vec<RetimeSegment> = arr
                    .iter()
                    .filter_map(|v| {
                        Some(RetimeSegment {
                            start: v["start"].as_f64()?,
                            end: v["end"].as_f64()?,
                            speed: v["speed"].as_f64()?,
                        })
                    })
                    .collect();
                if segs.len() != arr.len() {
                    return Err("segments의 각 항목에는 숫자 start, end, speed가 필요합니다.".to_string());
                }
                self.record_history("MCP Retime");
                let st = self
                    .current_stack_mut()
                    .ok_or_else(|| "활성 클립이 없습니다.".to_string())?;
                retime_clip_segments(st.active_clip_mut(), &segs);
                self.sync_working_pose();
                Ok(json!({ "duration": self.current_stack().unwrap().duration() }))
            }
            "check_loop" => {
                let model = self
                    .model
                    .as_ref()
                    .ok_or_else(|| "로드된 모델이 없습니다.".to_string())?;
                let st = self
                    .current_stack()
                    .ok_or_else(|| "활성 클립이 없습니다.".to_string())?;
                let rep = check_loop_continuity(&model.skeleton, st.active_clip());
                Ok(json!({
                    "max_pos_diff_m": rep.max_pos_diff_m,
                    "max_rot_diff_deg": rep.max_rot_diff_deg,
                    "worst_bone": rep.worst_bone,
                }))
            }
            "make_seamless_loop" => {
                let blend = params["blend_time"].as_f64().unwrap_or(0.15);
                let skel = self
                    .model
                    .as_ref()
                    .ok_or_else(|| "로드된 모델이 없습니다.".to_string())?
                    .skeleton
                    .clone();
                self.record_history("MCP Make Seamless Loop");
                let st = self
                    .current_stack_mut()
                    .ok_or_else(|| "활성 클립이 없습니다.".to_string())?;
                let n = make_seamless_loop(&skel, st.active_clip_mut(), blend);
                let looping = st.active_clip().looping;
                self.sync_working_pose();
                Ok(json!({ "adjusted_bones": n, "looping": looping }))
            }
            "make_in_place" => {
                let lock_y = params["lock_y"].as_bool().unwrap_or(false);
                let skel = self
                    .model
                    .as_ref()
                    .ok_or_else(|| "로드된 모델이 없습니다.".to_string())?
                    .skeleton
                    .clone();
                self.record_history("MCP Make In-Place");
                let st = self
                    .current_stack_mut()
                    .ok_or_else(|| "활성 클립이 없습니다.".to_string())?;
                let locked = make_in_place(&skel, st.active_clip_mut(), lock_y);
                self.sync_working_pose();
                Ok(json!({ "locked_bone": locked }))
            }
            "undo" => {
                let label = self.undo().ok_or_else(|| "실행 취소할 내역이 없습니다.".to_string())?;
                Ok(json!({ "undone": label }))
            }
            "redo" => {
                let label = self.redo().ok_or_else(|| "다시 실행할 내역이 없습니다.".to_string())?;
                Ok(json!({ "redone": label }))
            }
            "export_glb" => {
                let p = params["path"]
                    .as_str()
                    .ok_or_else(|| "path 파라미터가 필요합니다.".to_string())?;
                let model = self
                    .model
                    .as_ref()
                    .ok_or_else(|| "로드된 모델이 없습니다.".to_string())?;
                export_glb(Path::new(p), model, &self.stacks).map_err(|e| e.to_string())?;
                Ok(json!({ "exported": p }))
            }
            "export_fbx" => {
                let p = params["path"]
                    .as_str()
                    .ok_or_else(|| "path 파라미터가 필요합니다.".to_string())?;
                let model = self
                    .model
                    .as_ref()
                    .ok_or_else(|| "로드된 모델이 없습니다.".to_string())?;
                let preset = match params["preset"].as_str().unwrap_or("unreal").to_ascii_lowercase().as_str() {
                    "unity" => FbxPreset::Unity,
                    _ => FbxPreset::Unreal,
                };
                export_fbx(Path::new(p), model, &self.stacks, preset).map_err(|e| e.to_string())?;
                Ok(json!({ "exported": p, "preset": format!("{preset:?}") }))
            }
            "list_presets" => {
                let mut store = PresetStore::new(PresetStore::default_root_dir());
                store.refresh_index()?;
                let meshes: Vec<Value> = store
                    .meshes
                    .iter()
                    .map(|m| {
                        json!({
                            "id": m.id,
                            "name": m.name,
                            "vertex_count": m.vertex_count,
                            "triangle_count": m.triangle_count,
                            "bone_count": m.bone_count,
                            "has_thumbnail_png": m.has_thumbnail_png,
                        })
                    })
                    .collect();
                let anims: Vec<Value> = store
                    .anims
                    .iter()
                    .map(|a| {
                        json!({
                            "id": a.id,
                            "name": a.name,
                            "duration": a.duration,
                            "fps": a.fps,
                            "bone_count": a.bone_count,
                            "track_count": a.track_count,
                        })
                    })
                    .collect();
                Ok(json!({ "meshes": meshes, "anims": anims }))
            }
            "save_mesh_preset" => {
                let model = self
                    .model
                    .as_ref()
                    .ok_or_else(|| "로드된 모델이 없습니다.".to_string())?;
                let name = params["name"].as_str().unwrap_or(&model.name);
                let mut store = PresetStore::new(PresetStore::default_root_dir());
                let summary = store.save_mesh_preset(name, model, None)?;
                Ok(json!({
                    "id": summary.id,
                    "name": summary.name,
                    "vertex_count": summary.vertex_count,
                    "triangle_count": summary.triangle_count,
                    "bone_count": summary.bone_count,
                }))
            }
            "save_anim_preset" => {
                let model = self
                    .model
                    .as_ref()
                    .ok_or_else(|| "로드된 모델이 없습니다.".to_string())?;
                let mut tmp = self
                    .current_stack()
                    .cloned()
                    .ok_or_else(|| "활성 클립이 없습니다.".to_string())?;
                tmp.bake_to_base(&model.skeleton);
                let name = params["name"].as_str().unwrap_or(&tmp.base.name);
                let mut store = PresetStore::new(PresetStore::default_root_dir());
                let summary = store.save_anim_preset(name, &model.skeleton, &tmp.base)?;
                Ok(json!({
                    "id": summary.id,
                    "name": summary.name,
                    "duration": summary.duration,
                    "fps": summary.fps,
                    "bone_count": summary.bone_count,
                }))
            }
            "apply_anim_preset" => {
                let id = params["id"]
                    .as_str()
                    .ok_or_else(|| "id 파라미터가 필요합니다.".to_string())?;
                let skel = self
                    .model
                    .as_ref()
                    .ok_or_else(|| "로드된 모델이 없습니다.".to_string())?
                    .skeleton
                    .clone();
                let store = PresetStore::new(PresetStore::default_root_dir());
                let payload = store.load_anim_preset(id)?;
                let same_skel = payload.source_skeleton.bones.len() == skel.bones.len()
                    && payload
                        .source_skeleton
                        .bones
                        .iter()
                        .zip(skel.bones.iter())
                        .all(|(a, b)| a.name == b.name);
                let clip = if same_skel {
                    payload.clip
                } else {
                    let mapping = auto_map_skeletons(&payload.source_skeleton, &skel);
                    if mapping.is_empty() {
                        return Err("프리셋 스켈레톤과 현재 캐릭터 스켈레톤이 호환되지 않습니다.".to_string());
                    }
                    retarget_clip(
                        &payload.source_skeleton,
                        &payload.clip,
                        &skel,
                        &mapping,
                        &RetargetConfig::default(),
                    )
                };

                let stitch = params["stitch"].as_bool().unwrap_or(false)
                    || params["stitch_at_time"].is_number();
                if stitch && self.current_stack().is_some() {
                    self.record_history("MCP Stitch Anim Preset");
                    let mut cur = self.current_stack().unwrap().clone();
                    cur.bake_to_base(&skel);
                    let cfg = CrossfadeConfig {
                        crossfade_sec: params["crossfade_sec"].as_f64().unwrap_or(0.20),
                        align_root_xz: params["align_root_xz"].as_bool().unwrap_or(true),
                        align_root_yaw: params["align_root_yaw"].as_bool().unwrap_or(true),
                    };
                    let stitched = {
                        let mut a = cur.base;
                        cut_clip_for_stitch(&mut a, params["stitch_at_time"].as_f64(), cfg.crossfade_sec);
                        stitch_clips_crossfade(&skel, &a, &clip, &cfg)
                    };
                    let dur = stitched.duration;
                    if let Some(st) = self.current_stack_mut() {
                        *st = LayerStack::from_base(stitched);
                    }
                    self.sync_working_pose();
                    Ok(json!({ "applied": id, "stitched": true, "duration": dur, "retargeted": !same_skel }))
                } else {
                    let dur = clip.duration;
                    self.stacks.push(LayerStack::from_base(clip));
                    self.active_stack = Some(self.stacks.len() - 1);
                    self.play_time = 0.0;
                    self.history.clear();
                    self.sync_working_pose();
                    Ok(json!({ "applied": id, "stitched": false, "clip_index": self.active_stack, "duration": dur, "retargeted": !same_skel }))
                }
            }
            "auto_foot_lock" => {
                let skel = self
                    .model
                    .as_ref()
                    .ok_or_else(|| "로드된 모델이 없습니다.".to_string())?
                    .skeleton
                    .clone();
                let cfg = AutoFootLockConfig {
                    floor_y: params["floor_y"].as_f64().unwrap_or(0.0) as f32,
                    height_threshold: params["height_threshold"].as_f64().unwrap_or(0.06) as f32,
                    speed_threshold: params["speed_threshold"].as_f64().unwrap_or(0.18) as f32,
                    min_duration: params["min_duration"].as_f64().unwrap_or(0.08),
                    blend_time: params["blend_time"].as_f64().unwrap_or(0.05),
                };
                let plants = {
                    let st = self
                        .current_stack()
                        .ok_or_else(|| "활성 클립이 없습니다.".to_string())?;
                    detect_foot_plants(&skel, st, &cfg)
                };
                let plant_count = plants.len();
                if plant_count == 0 {
                    return Ok(json!({ "detected_plants": 0, "keyed_frames": 0 }));
                }
                self.record_history("MCP Auto Foot-Lock");
                let lim = self.ik_limits;
                let st = self.current_stack_mut().unwrap();
                let keyed = bake_detected_foot_plants(&skel, st, &plants, cfg.blend_time, lim)?;
                self.sync_working_pose();
                Ok(json!({ "detected_plants": plant_count, "keyed_frames": keyed }))
            }
            "retarget_anim" => {
                let p = params["path"]
                    .as_str()
                    .ok_or_else(|| "path 파라미터가 필요합니다.".to_string())?;
                let skel = self
                    .model
                    .as_ref()
                    .ok_or_else(|| "로드된 모델이 없습니다.".to_string())?
                    .skeleton
                    .clone();
                let cfg = RetargetConfig {
                    scale_root_translation: params["scale_root_translation"].as_bool().unwrap_or(true),
                    preserve_target_bone_lengths: params["preserve_target_bone_lengths"]
                        .as_bool()
                        .unwrap_or(true),
                    root_scale_override: params["root_scale_override"].as_f64().map(|v| v as f32),
                };
                let (clips, mapping) = load_and_retarget_clips(Path::new(p), &skel, &cfg)?;
                let first_new = self.stacks.len();
                let count = clips.len();
                self.stacks.extend(clips.into_iter().map(LayerStack::from_base));
                self.active_stack = Some(first_new);
                self.play_time = 0.0;
                self.history.clear();
                self.sync_working_pose();
                Ok(json!({
                    "loaded_clips": count,
                    "mapped_bones": mapping.len(),
                    "active_stack": self.active_stack,
                }))
            }
            "stitch_clips" => {
                let skel = self
                    .model
                    .as_ref()
                    .ok_or_else(|| "로드된 모델이 없습니다.".to_string())?
                    .skeleton
                    .clone();
                let a = params["clip_a"]
                    .as_u64()
                    .ok_or_else(|| "clip_a 인덱스가 필요합니다.".to_string())? as usize;
                let b = params["clip_b"]
                    .as_u64()
                    .ok_or_else(|| "clip_b 인덱스가 필요합니다.".to_string())? as usize;
                let mut stack_a = self
                    .stacks
                    .get(a)
                    .cloned()
                    .ok_or_else(|| format!("clip_a 인덱스 범위 초과: {a}"))?;
                let mut stack_b = self
                    .stacks
                    .get(b)
                    .cloned()
                    .ok_or_else(|| format!("clip_b 인덱스 범위 초과: {b}"))?;
                stack_a.bake_to_base(&skel);
                stack_b.bake_to_base(&skel);
                let cfg = CrossfadeConfig {
                    crossfade_sec: params["crossfade_sec"].as_f64().unwrap_or(0.20),
                    align_root_xz: params["align_root_xz"].as_bool().unwrap_or(true),
                    align_root_yaw: params["align_root_yaw"].as_bool().unwrap_or(true),
                };
                let stitched = stitch_clips_crossfade(&skel, &stack_a.base, &stack_b.base, &cfg);
                let dur = stitched.duration;
                self.stacks.push(LayerStack::from_base(stitched));
                self.active_stack = Some(self.stacks.len() - 1);
                self.play_time = 0.0;
                self.history.clear();
                self.sync_working_pose();
                Ok(json!({ "clip_index": self.active_stack, "duration": dur }))
            }
            "bake_spring_physics" => {
                let model = self
                    .model
                    .as_ref()
                    .ok_or_else(|| "로드된 모델이 없습니다.".to_string())?;
                let skel = model.skeleton.clone();
                let hulls = model.compute_bone_local_hulls();
                // The colliders edited in the Physics tab (or saved in the project) win over fresh ones.
                let colliders = self
                    .colliders
                    .clone()
                    .filter(|c| !c.is_empty())
                    .unwrap_or_else(|| auto_generate_colliders(&skel, &hulls));
                let bones: Vec<usize> = if let Some(arr) = params["bones"].as_array() {
                    let mut list = Vec::new();
                    for v in arr {
                        let bi = self.resolve_bone(v)?;
                        if !list.contains(&bi) {
                            list.push(bi);
                        }
                    }
                    list
                } else if !self.selected_bones.is_empty() {
                    self.selected_bones.clone()
                } else if let Some(bi) = self.selected_bone {
                    vec![bi]
                } else {
                    return Err("bones 파라미터 또는 선택된 본이 필요합니다.".to_string());
                };
                let mut cfg = SpringChainConfig::default();
                if let Some(v) = params["stiffness"].as_f64() {
                    cfg.stiffness = v as f32;
                }
                if let Some(v) = params["damping"].as_f64() {
                    cfg.damping = v as f32;
                }
                if let Some(v) = params["gravity_y"].as_f64() {
                    cfg.gravity_y = v as f32;
                }
                if let Some(v) = params["wind_strength"].as_f64() {
                    cfg.wind_strength = v as f32;
                }
                let use_subrange = params["start_time"].is_number() || params["end_time"].is_number();
                let range = PhysicsRangeConfig {
                    use_subrange,
                    start_time: params["start_time"].as_f64().unwrap_or(0.0),
                    end_time: params["end_time"]
                        .as_f64()
                        .unwrap_or_else(|| self.current_stack().map(|s| s.duration()).unwrap_or(1.0)),
                    blend_sec: params["blend_sec"].as_f64().unwrap_or(0.08),
                };
                self.record_history("MCP Bake Spring Physics");
                let st = self
                    .current_stack_mut()
                    .ok_or_else(|| "활성 클립이 없습니다.".to_string())?;
                let (layer_idx, frames) =
                    bake_spring_chains_to_layer(&skel, st, &bones, &cfg, &colliders, &range)?;
                self.sync_working_pose();
                Ok(json!({ "layer_index": layer_idx, "keyed_frames": frames }))
            }
            _ => Err(format!("알 수 없는 RPC 메서드입니다: {method}")),
        }
    }
}
