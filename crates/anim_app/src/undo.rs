//! What one undo step puts back. Undo covers everything a project file saves.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use anim_core::physics::{
    BallisticConfig, BodyCollider, RagdollConfig, SelfCollisionConfig, SpringChainConfig, WeaponInertiaConfig,
};
use anim_core::project::SavedProp;
use anim_core::rig::RigDraft;
use anim_core::{AnatomicalJointLimit, BoneEdit, JointLimit, KinematicMode, LayerStack, Model, PoseLibrary};

pub type StageLayout = (
    anim_core::sequencer::NlaTimeline,
    anim_core::sequencer::BlendSpace2D,
    Vec<Vec<anim_core::motion_ops::PropTrack>>,
);

/// Applying a step returns the step that reverses it.
#[derive(Clone)]
pub enum UndoStep {
    RoomMerge(anim_core::session::ClipMerge),
    /// Puts `insert` in place of `remove` clips from `at` on. A clip edit swaps one for one.
    Clips {
        at: usize,
        remove: usize,
        insert: Vec<LayerStack>,
        /// None keeps the current selection for an in-place edit. Structural
        /// changes swap the selection, including the empty project (Some(None)).
        active: Option<Option<usize>>,
        layout: Option<Box<StageLayout>>,
    },
    Side(Box<Side>),
    Model(Box<ModelState>),
    /// Joints and weights of the vertices one paint stroke changed: (primitive, vertex, ..).
    Weights(Vec<(usize, usize, [u32; 4], [f32; 4])>),
}

impl UndoStep {
    /// The session supplies the affected range and selection. The editor alone
    /// owns NLA and BlendSpace, captured before remapping the old clip indices.
    pub fn session_slots(change: anim_core::session::ClipMerge, index: Option<usize>, len: usize,
                         layout: impl FnOnce() -> StageLayout) -> Self {
        let (at, remove, insert, active) = change.into_slots(index, len);
        let layout = (!insert.is_empty() && remove != insert.len()).then(|| Box::new(layout()));
        Self::Clips { at, remove, insert, active: Some(active), layout }
    }
}

/// What a project saves beside its clips and skeleton, plus the settings those tools run with.
/// Compared every frame, so any panel or MCP call that changes it becomes a step by itself.
#[derive(Debug, Clone, PartialEq)]
pub struct Side {
    /// Set only for a draft step. Passive status refreshes never create history entries.
    pub(crate) intent: Option<Box<(crate::app::IntentDraft, crate::app::IntentDraft)>>,
    pub colliders: Vec<BodyCollider>,
    pub joint_limits: BTreeMap<String, JointLimit>,
    pub anatomical_joint_limits: BTreeMap<String, AnatomicalJointLimit>,
    /// Bones shown as main joints or hidden as helpers, by name.
    pub main_joint_overrides: BTreeMap<String, bool>,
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
        } else if self.joint_limits != now.joint_limits || self.anatomical_joint_limits != now.anatomical_joint_limits {
            "관절 각도 제한"
        } else if self.main_joint_overrides != now.main_joint_overrides {
            "본 점 표시 변경"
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
#[derive(Clone)]
pub struct ModelState {
    pub model: Model,
    pub model_path: Option<PathBuf>,
    pub bone_edits: Vec<BoneEdit>,
    pub rig_unsaved: bool,
    pub rig_hash: Option<u64>,
    pub layout: StageLayout,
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
            intent: None,
            colliders: vec![],
            joint_limits: BTreeMap::new(),
            anatomical_joint_limits: BTreeMap::new(),
            main_joint_overrides: BTreeMap::new(),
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
        let mut c = b.clone();
        c.main_joint_overrides.insert("skirt_01".into(), true);
        assert_eq!(b.changed(&c), Some("본 점 표시 변경"));
        c.anatomical_joint_limits.insert(
            "calf_l".into(),
            AnatomicalJointLimit {
                bend_deg: 120.0,
                reverse_deg: 0.0,
                swing_deg: 180.0,
                twist_deg: 180.0,
                ..Default::default()
            },
        );
        assert_eq!(b.changed(&c), Some("관절 각도 제한"));
        // One step puts back both the main-joint choice and the joint range, as Ctrl+Z does.
        let mut history = anim_core::EditHistory::new(8);
        history.record(b.changed(&c).unwrap_or_default(), b.clone());
        let (_, back) = history.undo(c.clone()).expect("one step");
        assert!(back.main_joint_overrides.is_empty() && back.anatomical_joint_limits.is_empty());
        assert_eq!(history.redo(back).map(|(_, s)| s), Some(c));
        a.physics.blend_sec = f64::NAN;
        assert_eq!(a.changed(&a.clone()), None);
    }
}
