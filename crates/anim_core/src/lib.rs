pub mod anatomy;
pub mod bone_edit;
pub mod camera;
pub mod cleanup;
pub mod clip;
pub mod compose;
pub mod curve;
pub mod history;
pub mod humanize;
pub mod intent;
pub mod ik;
pub mod io;
pub mod layer;
pub mod mesh;
pub mod motion_ops;
pub mod overlay;
pub mod physics;
pub mod pose_tools;
pub mod presets;
pub mod project;
pub mod quality;
pub mod refine;
pub mod rig;
pub mod session;
pub mod skeleton;

pub use anatomy::{bake_body_limits_to_layer, check_body, sample_stack, BodyLimits, BodyReport, JointLimits};
pub use overlay::{capture_overlay, CaptureOverlay, Target};
pub use bone_edit::{add_bone, apply_bone_edits, remove_bone, BoneEdit};
pub use camera::{
    pick_bone_2d, pick_bones_in_rect_2d, project_point, screen_ray, view_yaw, CameraNavMode, OrbitCamera, TOP_PITCH,
};
pub use cleanup::{
    check_loop_continuity, extract_root_motion, fix_rotation_flips, insert_clip_range, make_in_place,
    make_seamless_loop, reduce_keys, retime_clip_segments, retime_stack, smooth_bone_range, trim_clip, trim_stack,
    LoopReport, RetimeSegment,
};
pub use clip::{
    sample_pose, sample_quat, sample_quat_interp, sample_quat_looped, sample_scalar_smooth,
    sample_scalar_smooth_looped, sample_vec3, sample_vec3_interp, sample_vec3_looped,
    slerp_shortest, Clip, Interpolation, KeyKind, Track,
};
pub use curve::{
    apply_euler_curves_to_track, eval_curve, extract_euler_curves, sample_euler_curves_deg,
    CurveKey, TangentMode,
};
pub use history::EditHistory;
pub use ik::{
    apply_pinned_limbs_ik, auto_detect_chain, auto_detect_two_bone_chain, clamp_local_rotation,
    classify_bone_part, detect_humanoid_chains, infer_joint_limit, joint_limit_for,
    joint_limit_overrides, set_joint_limit_override, set_joint_limit_overrides, solve_fabrik,
    solve_fk_drag_swing, solve_full_body_limb_pull, solve_two_bone_ik,
    solve_viewport_translate_drag, BodyPartGroup, HumanoidRigChains, JointLimit, KinematicMode,
    LimbChain, PartKinematicConfig,
};
pub use io::{export_fbx, export_glb, load_clips_for_skeleton, load_model, FbxPreset, LoadError};
pub use layer::{AnimLayer, LayerMode, LayerStack, Marker};
pub use mesh::{Material, MeshPrimitive, Model, SkinnedVertex, TextureData};
pub use motion_ops::{
    attach_model_as_prop, auto_map_skeletons, bake_detected_foot_plants, bake_two_hand_grip_lock,
    compute_prop_world_matrices, compute_prop_world_matrix, create_builtin_weapon_prop, cut_clip_for_stitch, detect_foot_plants,
    find_hand_pair, pick_weapon, prop_ends,
    load_and_retarget_clips, retarget_clip, stitch_clips_crossfade, AttachedProp,
    AutoFootLockConfig, BoneMapEntry, BuiltinPropKind, CrossfadeConfig, DetectedFootPlant,
    PropSource, RetargetConfig,
};
pub use physics::{
    auto_generate_colliders, bake_ballistic_impact_to_layer, bake_partial_ragdoll_to_layer,
    bake_self_collision_to_layer, bake_spring_chains_to_layer, bake_weapon_inertia_to_layer,
    char_scale, resolve_self_collision_pose, BallisticConfig, BodyCollider, PhysicsRangeConfig,
    PhysicsToolMode, RagdollConfig, SelfCollisionConfig, SpringChainConfig, SpringLiveState,
    WeaponInertiaConfig,
};
pub use pose_tools::{
    align_bone_with_parent, apply_world_pin_to_range, bake_floor_collision_to_stack, character_forward,
    collect_subtree_bones, compute_com_and_support, drop_body_to_floor, enforce_floor_collision,
    filter_leaf_selected_bones, filter_top_selected_bones, find_mirror_bone,
    find_pelvis_or_root_bone, mirror_edit, mirror_pose, paste_copied_pose, plant_feet_to_floor,
    plant_foot_to_floor, snap_bone_to_floor, tween_pose, ComInfo, PoseAsset, PoseLibrary,
};
pub use presets::{
    AnimPresetPayload, AnimPresetSummary, MeshPresetSummary, PresetKind, PresetStore,
};
pub use project::{load_project, save_project, save_project_compressed, AnimProject, SavedProp, PROJECT_VERSION};
pub use session::{AnimSession, RpcRequest, RpcResponse};
pub use skeleton::{Bone, Skeleton, Transform};
