pub mod camera;
pub mod cleanup;
pub mod clip;
pub mod curve;
pub mod history;
pub mod ik;
pub mod io;
pub mod layer;
pub mod mesh;
pub mod pose_tools;
pub mod project;
pub mod session;
pub mod skeleton;

pub use camera::{pick_bone_2d, project_point, screen_ray, OrbitCamera};
pub use cleanup::{
    check_loop_continuity, fix_rotation_flips, retime_clip_segments, smooth_bone_range,
    trim_clip, LoopReport, RetimeSegment,
};
pub use clip::{sample_pose, sample_quat, sample_vec3, slerp_shortest, Clip, Track};
pub use curve::{
    apply_euler_curves_to_track, eval_curve, extract_euler_curves, CurveKey, TangentMode,
};
pub use history::EditHistory;
pub use ik::{
    auto_detect_chain, auto_detect_two_bone_chain, clamp_local_rotation, infer_joint_limit,
    solve_fabrik, solve_two_bone_ik, JointLimit,
};
pub use io::{export_fbx, export_glb, load_clips_for_skeleton, load_model, FbxPreset, LoadError};
pub use layer::{AnimLayer, LayerMode, LayerStack};
pub use mesh::{Material, MeshPrimitive, Model, SkinnedVertex, TextureData};
pub use pose_tools::{
    align_bone_with_parent, apply_world_pin_to_range, compute_com_and_support, find_mirror_bone,
    mirror_pose, snap_bone_to_floor, tween_pose, ComInfo, PoseAsset, PoseLibrary,
};
pub use project::{load_project, save_project, AnimProject, PROJECT_VERSION};
pub use session::{AnimSession, RpcRequest, RpcResponse};
pub use skeleton::{Bone, Skeleton, Transform};
