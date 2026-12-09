use std::path::{Path, PathBuf};

use glam::{EulerRot, Quat, Vec3};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::cleanup::{
    check_loop_continuity, fix_rotation_flips, retime_clip_segments, smooth_bone_range,
    trim_clip, RetimeSegment,
};
use crate::clip::Clip;
use crate::history::EditHistory;
use crate::ik::{
    auto_detect_chain, auto_detect_two_bone_chain, solve_fabrik, solve_two_bone_ik,
};
use crate::io::{export_fbx, export_glb, load_clips_for_skeleton, load_model, FbxPreset};
use crate::layer::{LayerMode, LayerStack};
use crate::mesh::Model;
use crate::pose_tools::{
    align_bone_with_parent, apply_world_pin_to_range, mirror_pose, snap_bone_to_floor, PoseLibrary,
};
use crate::project::{load_project, save_project, AnimProject, PROJECT_VERSION};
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
    pub play_time: f64,
    pub ik_limits: bool,
    pub history: EditHistory<LayerStack>,
    pub pose_library: PoseLibrary,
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
            play_time: 0.0,
            ik_limits: true,
            history: EditHistory::new(64),
            pose_library: PoseLibrary::default(),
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
        self.history.clear();
        self.model_path = Some(path.to_path_buf());
        self.project_path = None;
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
        let model = load_model(&mpath).map_err(|e| e.to_string())?;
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
        self.history.clear();
        self.model_path = Some(mpath);
        self.project_path = Some(path.to_path_buf());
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
                            "layers": s.layers.iter().enumerate().map(|(li, l)| json!({
                                "index": li,
                                "name": l.name,
                                "mode": format!("{:?}", l.mode),
                                "enabled": l.enabled,
                                "weight": l.weight,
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
                let bi = self.resolve_bone(&params["bone"])?;
                self.selected_bone = Some(bi);
                Ok(json!({ "selected_bone": bi }))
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
                self.ensure_active_stack();
                self.record_history("MCP Solve IK");
                let skel = self
                    .model
                    .as_ref()
                    .ok_or_else(|| "로드된 모델이 없습니다.".to_string())?
                    .skeleton
                    .clone();
                let solved = if let Some((rb, mb, eb)) = auto_detect_two_bone_chain(&skel, bi) {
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
                let skel = self.model.as_ref().unwrap().skeleton.clone();
                let next = snap_bone_to_floor(&skel, &self.working_pose, bi, floor_y, self.ik_limits);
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
            _ => Err(format!("알 수 없는 RPC 메서드입니다: {method}")),
        }
    }
}
