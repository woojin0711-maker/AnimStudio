#![recursion_limit = "512"]
pub mod tools;
// The tests inside the crate share their fixtures with the ones outside it.
#[cfg(test)]
extern crate self as anim_core;

pub mod anatomy;
pub mod audio;
pub mod auto_fix;
pub mod auto_physics;
pub mod bone_edit;
pub mod camera;
pub mod cleanup;
pub mod clip;
pub mod compose;
pub mod constraints;
pub mod curve;
pub mod dynamics;
pub mod gait;
pub mod hash;
pub mod history;
pub mod humanize;
pub mod intent;
pub mod ik;
pub mod io;
pub mod layer;
pub mod limbs;
pub mod mesh;
pub mod motion_assist;
pub mod motion_quality;
pub mod motion_style;
pub mod motion_ops;
mod motion_review;
mod attack;
mod attack_arm;
pub mod overlay;
pub mod physics;
pub mod pipeline;
pub mod pose_tools;
pub mod posing_studio;
pub mod presets;
pub mod project;
pub mod quality;
pub mod refine;
pub mod rig;
pub mod sequencer;
pub mod session;
pub mod skeleton;
pub mod style_ai;
pub mod twist;
pub mod upper_body;

pub use anatomy::{
    bake_body_limits_to_layer, check_body, clamp_pose_to_joint_limits, joint_limit_info, sample_stack, BodyLimits,
    BodyReport, JointClampHit, JointLimitInfo, JointLimits,
};
pub use audio::{
    analyze_lipsync_frames, apply_auto_lipsync, decode_wav_bytes, evaluate_morph_weights,
    generate_auto_blinks, load_wav_audio, sample_morph_track, upsert_morph_key, AudioTrack,
    LipSyncVisemeFrame,
};
pub use auto_physics::{
    adapt_pose_to_terrain, bake_auto_physics_to_layer, terrain_floor_y, AutoPhysicsConfig,
    TerrainBlock, TerrainKind,
};
pub use auto_fix::{refresh_auto_fix, AutoFixConfig, AutoFixReport, AUTO_FIX_LAYER_NAME};
pub use overlay::{capture_overlay, CaptureOverlay, Target};
pub use bone_edit::{add_bone, apply_bone_edits, remove_bone, BoneEdit};
pub use camera::{
    pick_bone_2d, pick_bones_in_rect_2d, project_point, screen_ray, view_yaw, CameraNavMode, OrbitCamera, TOP_PITCH,
};
pub use cleanup::{
    body_travel, check_loop_continuity, extract_root_motion, fix_rotation_flips, insert_clip_range, insert_stack_range,
    make_in_place, make_seamless_loop, reduce_keys, retime_clip_segments, retime_stack, smooth_bone_range, travel_clip,
    trim_clip, trim_stack,
    LoopReport, RetimeSegment,
};
pub use clip::{
    sample_pose, sample_quat, sample_quat_interp, sample_quat_looped, sample_scalar_smooth,
    sample_scalar_smooth_looped, sample_track_quat, sample_track_vec3, sample_vec3,
    sample_vec3_interp, sample_vec3_looped, slerp_extrapolate, slerp_shortest, Clip,
    Interpolation, KeyKind, Track,
};
pub use constraints::{
    apply_constraints, bake_constraints_to_layer, capture_space_offset, upsert_sorted,
    ConstraintKind, RigConstraint, SpaceSwitchKey,
};
pub use curve::{
    apply_euler_curves_to_track, auto_slope, closest_euler_xyz_deg, euler_xyz_deg, eval_cubic_bezier_easing, eval_curve,
    eval_curve_velocity, extract_euler_curves, sample_euler_curves_deg, ChannelTangent, CurveKey,
    EasePreset, KeyTangentSet, TangentMode,
};
pub use history::EditHistory;
pub use ik::{
    anatomical_limit_overrides, apply_pinned_limbs_ik, auto_detect_two_bone_chain, clear_anatomical_limit_overrides,
    set_anatomical_limit_override, set_anatomical_limit_overrides, AnatomicalJointLimit, clamp_local_rotation, ik_joints,
    classify_bone_part, detect_humanoid_chains, infer_joint_limit, joint_limit_for,
    joint_limit_overrides, set_joint_limit_override, set_joint_limit_overrides, solve_fabrik,
    solve_fk_drag_swing, solve_full_body_limb_pull, solve_limb_ik, solve_two_bone_ik,
    solve_viewport_translate_drag, BodyPartGroup, HumanoidRigChains, JointLimit, KinematicMode,
    LimbChain, PartKinematicConfig,
};
pub use io::{
    anim_only_model, batch_export_clips, export_bvh, export_fbx, export_glb, export_usda, load_bvh,
    load_clips_for_skeleton, load_model, model_for_export, BatchExportConfig, BatchExportFormat,
    FbxPreset, LoadError,
};
pub use limbs::{is_main_joint_effective, read_body, visible_bones_mask, visible_parent_bone, Body, Limb};
pub use layer::{AnimLayer, LayerMode, LayerStack, Marker};
pub use mesh::{Material, MeshPrimitive, Model, MorphTarget, SkinnedVertex, TextureData};
pub use motion_assist::{
    apply_hitstop_impact, chain_offsets, offset_bone_keys, offset_chain_keys, push_pull_pose, sample_bone_motion_arc,
    sort_bones_by_hierarchy_depth, ArcSample, HitstopConfig,
};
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
pub use pipeline::{
    export_engine_notifies_json, load_animpack, retarget_clip_with_ik, save_animpack,
    AnimPackBundle, LiveLinkStreamer, RetargetProfile,
};
pub use pose_tools::{
    align_bone_with_parent, apply_world_pin_to_range, apply_world_pin_with_grip, bake_floor_collision_to_stack, character_forward,
    collect_subtree_bones, compute_com_and_support, drop_body_to_floor, enforce_floor_collision,
    filter_leaf_selected_bones, filter_top_selected_bones, find_mirror_bone,
    find_pelvis_or_root_bone, mirror_edit, mirror_pose, paste_copied_pose, plant_feet_to_floor,
    plant_foot_to_floor, snap_bone_to_floor, sole_heights, tween_pose, ComInfo, PinResult, PoseAsset, PoseLibrary,
};
pub use posing_studio::{
    apply_chain_curve, apply_finger_grip, blend_pose_asset, FingerGripParams, GlobalPoseEntry,
    GlobalPoseStore, HandSide,
};
pub use presets::{
    AnimPresetPayload, AnimPresetSummary, MeshPresetSummary, PresetKind, PresetStore,
};
pub use project::{
    autosave_work, load_project, locate, save_project, save_project_compressed, AnimProject, SavedProp, PROJECT_VERSION,
};
pub use sequencer::{
    BlendSpace2D, BlendSpaceNode, CameraKeyframe, CameraTrack, GameCameraPreset, NlaStrip,
    NlaTimeline,
};
pub use session::{AnimSession, RpcRequest, RpcResponse};
pub use skeleton::{Bone, Skeleton, Transform};
pub use style_ai::{
    apply_style_transfer_layer, generate_smart_inbetweens, score_motion_genre, GenreMetric,
    GenreReport, MotionGenre, StyleTransferConfig,
};
pub use twist::{
    apply_auto_twist_bones, apply_auto_twist_bones_unkeyed, apply_twist_bindings, bake_auto_twist, bake_auto_twist_to_clip,
    detect_twist_bindings, signed_twist, swing_twist_decompose, with_auto_twist, TwistBinding,
};
