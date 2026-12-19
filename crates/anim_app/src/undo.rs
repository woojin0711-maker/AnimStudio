//! What one undo step puts back. Undo covers everything a project file saves.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use anim_core::physics::{
    BallisticConfig, BodyCollider, RagdollConfig, SelfCollisionConfig, SpringChainConfig, WeaponInertiaConfig,
};
use anim_core::project::SavedProp;
use anim_core::rig::RigDraft;
use anim_core::{BoneEdit, JointLimit, KinematicMode, LayerStack, Model, PoseLibrary};

/// Applying a step returns the step that reverses it.
pub enum UndoStep {
    /// Puts `insert` in place of `remove` clips from `at` on. A clip edit swaps one for one.
    Clips {
        at: usize,
        remove: usize,
        insert: Vec<LayerStack>,
        active: Option<usize>,
    },
    Side(Box<Side>),
    Model(Box<ModelState>),
    /// Joints and weights of the vertices one paint stroke changed: (primitive, vertex, ..).
    Weights(Vec<(usize, usize, [u32; 4], [f32; 4])>),
}

/// What a project saves beside its clips and skeleton, plus the settings those tools run with.
/// Compared every frame, so any panel or MCP call that changes it becomes a step by itself.
#[derive(Debug, Clone, PartialEq)]
pub struct Side {
    pub colliders: Vec<BodyCollider>,
    pub joint_limits: BTreeMap<String, JointLimit>,
    pub props: Vec<SavedProp>,
    pub poses: PoseLibrary,
    /// The joints being placed and whether clicking the mesh adds one.
    pub rig: (Option<RigDraft>, bool),
    pub physics: PhysicsSettings,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PhysicsSettings {
    pub blend_sec: f64,
    pub spring: SpringChainConfig,
    pub ballistic: BallisticConfig,
    pub ragdoll: RagdollConfig,
    pub self_collision: SelfCollisionConfig,
    pub weapon: WeaponInertiaConfig,
}

impl Side {
    /// The name of the step from `self` to `now`, or `None` when nothing changed.
    pub fn changed(&self, now: &Side) -> Option<&'static str> {
        // NaN never equals itself: without the text check one bad number would record every frame.
        if self == now || format!("{self:?}") == format!("{now:?}") {
            return None;
        }
        Some(if self.colliders != now.colliders {
            "충돌 캡슐"
        } else if self.joint_limits != now.joint_limits {
            "관절 각도 제한"
        } else if self.props != now.props {
            "소품"
        } else if self.poses != now.poses {
            "포즈 보관함"
        } else if self.rig != now.rig {
            "리그 관절"
        } else {
            "물리 설정"
        })
    }
}

/// The whole character, for edits that change its skeleton.
/// shortcut: holds every clip (the textures are shared), fine for the few bone edits of a session.
pub struct ModelState {
    pub model: Model,
    pub model_path: Option<PathBuf>,
    pub bone_edits: Vec<BoneEdit>,
    pub rig_unsaved: bool,
    pub stacks: Vec<LayerStack>,
    pub active: Option<usize>,
    pub bone_modes: BTreeMap<usize, KinematicMode>,
    pub pinned: BTreeSet<usize>,
    /// The prop bone and the two hands picked in the props tab.
    pub hands: [Option<usize>; 3],
    pub side: Side,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_side_step_is_named_after_what_changed_and_nan_is_no_change() {
        let mut a = Side {
            colliders: vec![],
            joint_limits: BTreeMap::new(),
            props: vec![],
            poses: PoseLibrary::default(),
            rig: (None, false),
            physics: PhysicsSettings {
                blend_sec: 0.12,
                spring: Default::default(),
                ballistic: Default::default(),
                ragdoll: Default::default(),
                self_collision: Default::default(),
                weapon: Default::default(),
            },
        };
        let mut b = a.clone();
        assert_eq!(a.changed(&b), None);
        b.physics.blend_sec = 0.3;
        assert_eq!(a.changed(&b), Some("물리 설정"));
        b.rig.0 = Some(RigDraft::default());
        assert_eq!(a.changed(&b), Some("리그 관절"));
        a.physics.blend_sec = f64::NAN;
        assert_eq!(a.changed(&a.clone()), None);
    }
}
