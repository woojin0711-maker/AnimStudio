use std::collections::BTreeMap;

use eframe::egui::{self, Key};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Action {
    ToggleAgentChat,
    Help,
    Save,
    SaveAs,
    Undo,
    Redo,
    CopyPose,
    CopyPoseAll,
    PastePose,
    PastePoseFlipped,
    SelectAll,
    Deselect,
    ParentBone,
    ChildBone,
    MirrorBone,
    Rotate,
    Move,
    Scale,
    ToggleIk,
    ToggleIkPart,
    TogglePinSelected,
    ToggleSymmetry,
    ToggleGizmoSpace,
    ToggleGizmoSnap,
    ToggleJointLimits,
    ToggleFullBodyPull,
    ToggleAutoKey,
    ResetPoseAll,
    PlayReverse,
    TogglePingPong,
    ToggleLoop,
    ToggleWorkRange,
    ToggleLayerSolo,
    ToggleLayersBypass,
    ToggleConstraintsBypass,
    ToggleMesh,
    ToggleBones,
    ToggleControls,
    ToggleCom,
    ToggleGhosts,
    ToggleRoomSync,
    NextRoom,
    PrevRoom,
    ResetRotation,
    ResetLocation,
    ResetScale,
    ResetRotationAll,
    ResetLocationAll,
    ResetScaleAll,
    KeySelected,
    KeyAll,
    DeleteKeys,
    DeleteKeysAll,
    PlayPause,
    PrevKey,
    NextKey,
    PrevMarker,
    NextMarker,
    PrevFrame,
    NextFrame,
    GoStart,
    GoEnd,
    RangeIn,
    RangeOut,
    AddMarker,
    NextClip,
    PrevClip,
    FrameAll,
    FocusBone,
    ViewFront,
    ViewBack,
    ViewSide,
    ViewSideOpposite,
    ViewTop,
    ViewBottom,
    TimelineSelectAll,
    TimelineMove,
    TimelineDuplicate,
    TimelineScale,
    TimelineKeyKind,
}

use Action::*;

/// These win over the others while the mouse is over the timeline, so they may share keys with them.
const TIMELINE: &str = "타임라인 위에서";

/// Group, then (action, label, default keys).
#[allow(clippy::type_complexity)]
pub const GROUPS: &[(&str, &[(Action, &str, &[&str])])] = &[
    (
        "파일 · 편집",
        &[
            (Save, "저장", &["Ctrl+S"]),
            (SaveAs, "다른 이름으로 저장", &["Ctrl+Shift+S"]),
            (Undo, "실행 취소", &["Ctrl+Z"]),
            (Redo, "다시 실행", &["Ctrl+Y", "Ctrl+Shift+Z"]),
            (CopyPose, "포즈 복사 (선택 부위)", &["Ctrl+C"]),
            (CopyPoseAll, "포즈 복사 (전신)", &["Ctrl+Shift+C"]),
            (PastePose, "포즈 붙여넣기", &["Ctrl+V"]),
            (PastePoseFlipped, "포즈 대칭 붙여넣기", &["Ctrl+Shift+V"]),
            (ToggleAgentChat, "에이전트 채팅", &["Ctrl+Shift+J"]),
            (Help, "도움말", &["F1"]),
        ],
    ),
    (
        "본 선택",
        &[
            (SelectAll, "전체 본 선택/해제", &["A"]),
            (Deselect, "선택 해제", &["Escape", "Alt+A"]),
            (ParentBone, "부모 본", &["Up"]),
            (ChildBone, "자식 본", &["Down"]),
            (MirrorBone, "좌우 반대쪽 본", &["Backslash"]),
        ],
    ),
    (
        "기즈모 · 포즈",
        &[
            (Rotate, "회전", &["R"]),
            (Move, "이동", &["G"]),
            (Scale, "크기", &["S"]),
            (ToggleIk, "전신 FK/IK 전환", &["K"]),
            (ToggleIkPart, "선택 부위 FK/IK 전환", &["Shift+K"]),
            (TogglePinSelected, "선택 부위 고정/해제", &["Shift+P"]),
            (ToggleSymmetry, "좌우 대칭", &[]),
            (ToggleGizmoSpace, "현재 도구 본 축/월드 축 전환", &[]),
            (ToggleGizmoSnap, "기즈모 스냅 전체 켜기/끄기", &[]),
            (ToggleJointLimits, "관절 제한", &[]),
            (ToggleFullBodyPull, "전신 당김", &[]),
            (ToggleAutoKey, "자동 키", &[]),
            (ResetPoseAll, "전신 기본 자세로", &[]),
            (ResetRotation, "회전 초기화", &["Alt+R"]),
            (ResetLocation, "위치 초기화", &["Alt+G"]),
            (ResetScale, "크기 초기화", &["Alt+S"]),
            (ResetRotationAll, "전신 회전 초기화", &["Alt+Shift+R"]),
            (ResetLocationAll, "전신 위치 초기화", &["Alt+Shift+G"]),
            (ResetScaleAll, "전신 크기 초기화", &["Alt+Shift+S"]),
        ],
    ),
    (
        "키프레임",
        &[
            (KeySelected, "선택 본에 키", &["I"]),
            (KeyAll, "전신에 키", &["Shift+I"]),
            (DeleteKeys, "키 삭제", &["Delete", "Backspace"]),
            (DeleteKeysAll, "현재 시간의 전신 키 삭제", &["Shift+Delete", "Shift+Backspace"]),
        ],
    ),
    (
        "재생 · 클립",
        &[
            (PlayPause, "재생/정지", &["Space"]),
            (PlayReverse, "역재생 시작/정지", &[]),
            (TogglePingPong, "구간 왕복", &[]),
            (ToggleLoop, "반복 재생", &[]),
            (ToggleWorkRange, "작업 구간", &[]),
            (PrevKey, "이전 키", &["Shift+Left"]),
            (NextKey, "다음 키", &["Shift+Right"]),
            (PrevMarker, "이전 마커", &["Ctrl+Shift+Left"]),
            (NextMarker, "다음 마커", &["Ctrl+Shift+Right"]),
            (PrevFrame, "이전 프레임", &["Left", "Comma"]),
            (NextFrame, "다음 프레임", &["Right", "Period"]),
            (GoStart, "처음으로", &["Home"]),
            (GoEnd, "끝으로", &["End"]),
            (RangeIn, "작업 구간 시작", &["OpenBracket"]),
            (RangeOut, "작업 구간 끝", &["CloseBracket"]),
            (AddMarker, "마커 추가", &["M"]),
            (NextClip, "다음 클립", &["PageDown", "N"]),
            (PrevClip, "이전 클립", &["PageUp", "P", "Shift+N"]),
        ],
    ),
    (
        "레이어 · 제약",
        &[
            (ToggleLayerSolo, "현재 레이어 단독 보기/복원", &[]),
            (ToggleLayersBypass, "전체 레이어 우회/복원", &[]),
            (ToggleConstraintsBypass, "전체 제약 우회/복원", &[]),
        ],
    ),
    (
        "보기 · 작업실",
        &[
            (ToggleMesh, "메시 표시", &[]),
            (ToggleBones, "본 표시", &[]),
            (ToggleControls, "조작점 표시", &[]),
            (ToggleCom, "무게중심 표시", &[]),
            (ToggleGhosts, "잔상 표시", &[]),
            (ToggleRoomSync, "작업실 시점·시간 동기화", &[]),
            (NextRoom, "다음 작업실", &[]),
            (PrevRoom, "이전 작업실", &[]),
        ],
    ),
    (
        "카메라",
        &[
            (FrameAll, "전체 맞춤", &["F"]),
            (FocusBone, "선택 본에 맞춤", &["Shift+F"]),
            (ViewFront, "정면", &["1"]),
            (ViewBack, "후면", &["Ctrl+1"]),
            (ViewSide, "측면", &["3"]),
            (ViewSideOpposite, "반대 측면", &["Ctrl+3"]),
            (ViewTop, "위", &["7"]),
            (ViewBottom, "아래", &["Ctrl+7"]),
        ],
    ),
    (
        TIMELINE,
        &[
            (TimelineSelectAll, "전체 키 선택", &["A"]),
            (TimelineMove, "고른 키 이동", &["G"]),
            (TimelineDuplicate, "고른 키 복제", &["Shift+D"]),
            (TimelineScale, "고른 구간 늘리기/줄이기", &["S"]),
            (TimelineKeyKind, "고른 키 종류 바꾸기 (키·브레이크다운·익스트림)", &["R"]),
        ],
    ),
];

pub fn group_name(group: &'static str) -> &'static str {
    use crate::lang::t;
    let english = match group {
        "파일 · 편집" => "File & edit",
        "본 선택" => "Bone selection",
        "기즈모 · 포즈" => "Gizmo & pose",
        "키프레임" => "Keyframes",
        "재생 · 클립" => "Playback & clips",
        "레이어 · 제약" => "Layers & constraints",
        "보기 · 작업실" => "View & rooms",
        "카메라" => "Camera",
        TIMELINE => "Over the timeline",
        _ => group,
    };
    t(group, english)
}

impl Action {
    // Holding a toggle key must not generate a stream of alternating changes and undo entries.
    fn allows_repeat(self) -> bool {
        !matches!(self, ToggleAgentChat | TogglePinSelected | ToggleSymmetry | ToggleGizmoSpace | ToggleGizmoSnap
            | ToggleJointLimits | ToggleFullBodyPull | ToggleAutoKey | ResetPoseAll | PlayReverse
            | TogglePingPong | ToggleLoop | ToggleWorkRange | ToggleLayerSolo | ToggleLayersBypass
            | ToggleConstraintsBypass | ToggleMesh | ToggleBones | ToggleControls | ToggleCom
            | ToggleGhosts | ToggleRoomSync | NextRoom | PrevRoom)
    }

    pub fn localized_name(self, label: &'static str) -> &'static str {
        crate::lang::t(label, self.english_name())
    }

    fn english_name(self) -> &'static str {
        match self {
            Self::Save => "Save",
            Self::SaveAs => "Save as",
            Self::Undo => "Undo",
            Self::Redo => "Redo",
            Self::CopyPose => "Copy selected pose",
            Self::CopyPoseAll => "Copy full pose",
            Self::PastePose => "Paste pose",
            Self::PastePoseFlipped => "Paste mirrored pose",
            Self::ToggleAgentChat => "Agent chat",
            Self::Help => "Help",
            Self::SelectAll => "Select/deselect all bones",
            Self::Deselect => "Deselect",
            Self::ParentBone => "Parent bone",
            Self::ChildBone => "Child bone",
            Self::MirrorBone => "Opposite bone",
            Self::Rotate => "Rotate",
            Self::Move => "Move",
            Self::Scale => "Scale",
            Self::ToggleIk => "Toggle full-body FK/IK",
            Self::ToggleIkPart => "Toggle FK/IK for selected part",
            Self::TogglePinSelected => "Pin/unpin selected limbs",
            Self::ToggleSymmetry => "Symmetry",
            Self::ToggleGizmoSpace => "Switch local/world axes",
            Self::ToggleGizmoSnap => "Toggle all gizmo snaps",
            Self::ToggleJointLimits => "Joint limits",
            Self::ToggleFullBodyPull => "Full-body pull",
            Self::ToggleAutoKey => "Auto-key",
            Self::ResetPoseAll => "Reset entire pose",
            Self::ResetRotation => "Reset rotation",
            Self::ResetLocation => "Reset position",
            Self::ResetScale => "Reset scale",
            Self::ResetRotationAll => "Reset all rotations",
            Self::ResetLocationAll => "Reset all positions",
            Self::ResetScaleAll => "Reset all scales",
            Self::KeySelected => "Key selected bones",
            Self::KeyAll => "Key all bones",
            Self::DeleteKeys => "Delete keys",
            Self::DeleteKeysAll => "Delete all bone keys at current time",
            Self::PlayPause => "Play/pause",
            Self::PlayReverse => "Play/pause in reverse",
            Self::TogglePingPong => "Ping-pong",
            Self::ToggleLoop => "Loop playback",
            Self::ToggleWorkRange => "Work range",
            Self::PrevKey => "Previous key",
            Self::NextKey => "Next key",
            Self::PrevMarker => "Previous marker",
            Self::NextMarker => "Next marker",
            Self::PrevFrame => "Previous frame",
            Self::NextFrame => "Next frame",
            Self::GoStart => "Go to start",
            Self::GoEnd => "Go to end",
            Self::RangeIn => "Set work range start",
            Self::RangeOut => "Set work range end",
            Self::AddMarker => "Add marker",
            Self::NextClip => "Next clip",
            Self::PrevClip => "Previous clip",
            Self::ToggleLayerSolo => "Solo/restore current layer",
            Self::ToggleLayersBypass => "Bypass/restore all layers",
            Self::ToggleConstraintsBypass => "Bypass/restore all constraints",
            Self::ToggleMesh => "Show mesh",
            Self::ToggleBones => "Show bones",
            Self::ToggleControls => "Show controls",
            Self::ToggleCom => "Show center of mass",
            Self::ToggleGhosts => "Show ghosts",
            Self::ToggleRoomSync => "Sync room view and time",
            Self::NextRoom => "Next room",
            Self::PrevRoom => "Previous room",
            Self::FrameAll => "Frame all",
            Self::FocusBone => "Frame selected bone",
            Self::ViewFront => "Front view",
            Self::ViewBack => "Back view",
            Self::ViewSide => "Side view",
            Self::ViewSideOpposite => "Opposite side view",
            Self::ViewTop => "Top view",
            Self::ViewBottom => "Bottom view",
            Self::TimelineSelectAll => "Select all keys",
            Self::TimelineMove => "Move selected keys",
            Self::TimelineDuplicate => "Duplicate selected keys",
            Self::TimelineScale => "Stretch/shrink selected range",
            Self::TimelineKeyKind => "Cycle key type (key, breakdown, extreme)",
        }
    }
}

fn entries() -> impl Iterator<Item = (bool, Action, &'static str, &'static [&'static str])> {
    GROUPS
        .iter()
        .flat_map(|(g, items)| items.iter().map(move |(a, l, d)| (*g == TIMELINE, *a, *l, *d)))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Chord {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub key: Key,
}

impl Chord {
    fn parse(s: &str) -> Option<Self> {
        let mut c = Self { ctrl: false, alt: false, shift: false, key: Key::A };
        let (mods, key) = s.rsplit_once('+').unwrap_or(("", s));
        for m in mods.split('+').filter(|m| !m.is_empty()) {
            match m {
                "Ctrl" => c.ctrl = true,
                "Alt" => c.alt = true,
                "Shift" => c.shift = true,
                _ => return None,
            }
        }
        c.key = Key::from_name(key)?;
        Some(c)
    }

    fn with_key(self, key: &str) -> String {
        let mut s = String::new();
        for (on, name) in [(self.ctrl, "Ctrl+"), (self.alt, "Alt+"), (self.shift, "Shift+")] {
            if on {
                s += name;
            }
        }
        s + key
    }

    fn stored(self) -> String {
        self.with_key(self.key.name())
    }

    pub fn text(self) -> String {
        self.with_key(match self.key {
            Key::ArrowLeft => "←",
            Key::ArrowRight => "→",
            Key::ArrowUp => "↑",
            Key::ArrowDown => "↓",
            Key::Escape => "Esc",
            k => k.symbol_or_name(),
        })
    }

    /// A letter without Ctrl/Alt: the fly camera uses these while the right button is held.
    pub fn is_plain_letter(self) -> bool {
        let n = self.key.name();
        !self.ctrl && !self.alt && n.len() == 1 && n.as_bytes()[0].is_ascii_alphabetic()
    }
}

/// Keys pressed this frame. egui turns the clipboard keys into events of their own.
pub fn pressed_chords(i: &egui::InputState) -> Vec<Chord> {
    let chord = |m: egui::Modifiers, key| Chord {
        ctrl: m.ctrl || m.command,
        alt: m.alt,
        shift: m.shift,
        key,
    };
    let ctrl = |key| Chord { ctrl: true, alt: false, shift: false, key };
    i.events
        .iter()
        .filter_map(|e| match e {
            egui::Event::Key { key, pressed: true, modifiers, .. } => Some(chord(*modifiers, *key)),
            egui::Event::Copy => Some(ctrl(Key::C)),
            egui::Event::Paste(_) | egui::Event::PasteImage(_) => Some(ctrl(Key::V)),
            // On Windows Shift+Delete arrives as Cut.
            egui::Event::Cut if i.modifiers.shift => Some(chord(i.modifiers, Key::Delete)),
            egui::Event::Cut => Some(ctrl(Key::X)),
            _ => None,
        })
        .collect()
}

/// While a text field has focus, leave navigation and selection keys with the field.
pub fn command_chord(ctx: &egui::Context, flying: bool) -> Option<Chord> {
    if ctx.egui_wants_keyboard_input() { return None; }
    ctx.input(pressed_chords).into_iter().find(|c| !(flying && c.is_plain_letter()))
}

/// Only the actions the user changed; the rest follow the defaults.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Shortcuts {
    custom: BTreeMap<Action, Vec<String>>,
}

impl Shortcuts {
    pub fn chords(&self, action: Action) -> Vec<Chord> {
        match self.custom.get(&action) {
            Some(keys) => keys.iter().filter_map(|k| Chord::parse(k)).collect(),
            // A user may already have assigned Shift+P before the pin shortcut existed.
            None if action == TogglePinSelected && self.custom.iter().any(|(a, keys)| {
                keys.iter().any(|s| s == "Shift+P") && entries().any(|e| !e.0 && e.1 == *a)
            }) => Vec::new(),
            None => entries()
                .filter(|e| e.1 == action)
                .flat_map(|e| e.3)
                .filter_map(|k| Chord::parse(k))
                .collect(),
        }
    }

    /// For tooltips: "R", "Ctrl+Y / Ctrl+Shift+Z", or the localized unset label.
    pub fn text(&self, action: Action) -> String {
        let t: Vec<String> = self.chords(action).into_iter().map(Chord::text).collect();
        if t.is_empty() {
            crate::lang::t("미지정", "Unset").to_string()
        } else {
            t.join(" / ")
        }
    }

    pub fn find(&self, chord: Chord, timeline: bool) -> Option<Action> {
        entries()
            .filter(|e| e.0 == timeline)
            .map(|e| e.1)
            .find(|a| self.chords(*a).contains(&chord))
    }

    pub fn command(&self, ctx: &egui::Context, chord: Chord) -> Option<Action> {
        let action = self.find(chord, false)?;
        if !action.allows_repeat() && ctx.input(|i| i.events.iter().any(|event| {
            matches!(event, egui::Event::Key { key, pressed: true, repeat: true, .. } if *key == chord.key)
        })) {
            return None;
        }
        Some(action)
    }

    fn set(&mut self, action: Action, chords: &[Chord]) {
        self.custom.insert(action, chords.iter().map(|c| c.stored()).collect());
    }

    pub fn clear(&mut self, action: Action) {
        // An explicit empty list survives reload even if the action has a default.
        self.set(action, &[]);
    }

    /// Puts `chord` in place of the key at `slot` (past the end adds one) and takes it away from
    /// the action that had it, whose label is returned.
    pub fn bind(&mut self, action: Action, slot: usize, chord: Chord) -> Option<&'static str> {
        let timeline = entries().any(|e| e.1 == action && e.0);
        let old = self.find(chord, timeline).filter(|a| *a != action);
        if let Some(o) = old {
            let mut c = self.chords(o);
            c.retain(|x| *x != chord);
            self.set(o, &c);
        }
        let mut c = self.chords(action);
        if !c.contains(&chord) {
            match c.get_mut(slot) {
                Some(s) => *s = chord,
                None => c.push(chord),
            }
            self.set(action, &c);
        }
        old.and_then(|o| entries().find(|e| e.1 == o)).map(|e| e.1.localized_name(e.2))
    }

    /// The editor list. `capture` is the slot waiting for a key. Returns whether a binding changed.
    pub fn editor(&mut self, ui: &mut egui::Ui, capture: &mut Option<(Action, usize)>) -> bool {
        let mut changed = false;
        use crate::lang::t;
        ui.label(t("키를 눌러 바꿉니다. +는 추가, ×는 한 키 삭제, 지우기는 한 줄 전체 삭제입니다.",
            "Click a key to replace it. + adds a key, × removes one, and Clear removes the entire row."));
        ui.small(t("키 입력은 Esc로 취소합니다. 끌기 중 Esc·Enter와 Unreal 카메라의 WASD/QE는 고정입니다.",
            "Esc cancels key capture. Esc/Enter during drags and WASD/QE in Unreal camera mode are fixed."));
        if ui
            .add_enabled(!self.custom.is_empty(), egui::Button::new(t("모두 기본값으로", "Reset all")))
            .on_hover_text(t("직접 바꾼 단축키를 모두 초기 기본값으로 되돌립니다.", "Restore all default shortcuts."))
            .on_disabled_hover_text(t("변경된 단축키가 없습니다.", "No shortcuts have changed."))
            .clicked()
        {
            self.custom.clear();
            *capture = None;
            changed = true;
        }
        for (group, items) in GROUPS {
            ui.add_space(6.0);
            ui.strong(group_name(group));
            egui::Grid::new(("shortcut_editor", *group))
                .num_columns(2)
                .min_col_width(170.0)
                .striped(true)
                .show(ui, |ui| {
                    for (action, label, _) in *items {
                        let name = action.localized_name(label);
                        ui.label(name).on_hover_text(t("오른쪽 키를 눌러 단축키를 바꿉니다.", "Click a binding to change it."));
                        ui.horizontal_wrapped(|ui| {
                            let chords = self.chords(*action);
                            if chords.is_empty() && *capture != Some((*action, 0)) {
                                ui.weak(t("미지정", "Unset"));
                            }
                            let mut remove = None;
                            for (i, c) in chords.iter().enumerate() {
                                let waiting = *capture == Some((*action, i));
                                let text = if waiting { t("키를 누르세요…", "Press a key…").to_string() } else { c.text() };
                                if ui.add(egui::Button::new(text).selected(waiting)).on_hover_text(t("누른 뒤 새 단축키를 입력하세요.", "Click and press a new shortcut.")).clicked() {
                                    *capture = Some((*action, i));
                                }
                                if ui.small_button("×").on_hover_text(t("이 키 삭제", "Remove this binding.")).clicked() {
                                    remove = Some(i);
                                }
                            }
                            let adding = *capture == Some((*action, chords.len()));
                            let text = if adding { t("키를 누르세요… (Esc 취소)", "Press a key… (Esc cancels)") } else { "+" };
                            if ui.add(egui::Button::new(text).selected(adding)).on_hover_text(t("단축키를 하나 더 지정합니다.", "Add another shortcut.")).clicked() {
                                *capture = Some((*action, chords.len()));
                            }
                            if ui.add_enabled(!chords.is_empty(), egui::Button::new(t("지우기", "Clear")).small())
                                .on_hover_text(t("이 동작의 키를 모두 지웁니다. 다시 열어도 미지정으로 남습니다.", "Remove all bindings for this action, including after restart."))
                                .on_disabled_hover_text(t("지정된 키가 없습니다.", "No keys assigned.")).clicked()
                            {
                                self.clear(*action);
                                *capture = None;
                                changed = true;
                            } else if let Some(i) = remove {
                                let mut c = chords;
                                c.remove(i);
                                self.set(*action, &c);
                                *capture = None;
                                changed = true;
                            }
                            if self.custom.contains_key(action) && ui.small_button(t("기본값", "Reset")).on_hover_text(t("이 동작의 기본 단축키를 복원합니다.", "Restore default keys for this action.")).clicked() {
                                changed |= self.reset(*action);
                                *capture = None;
                            }
                        });
                        ui.end_row();
                    }
                });
        }
        changed
    }

    /// Back to the defaults, except keys that another action uses by now.
    fn reset(&mut self, action: Action) -> bool {
        let timeline = entries().any(|e| e.1 == action && e.0);
        self.custom.remove(&action);
        let all = self.chords(action);
        let free: Vec<Chord> = all
            .iter()
            .copied()
            .filter(|c| {
                !entries().any(|e| e.0 == timeline && e.1 != action && self.chords(e.1).contains(c))
            })
            .collect();
        if free.len() != all.len() {
            self.set(action, &free);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agent_chat_does_not_repeat() {
        assert!(!Action::ToggleAgentChat.allows_repeat());
    }

    #[test]
    fn unset_actions_are_inert_and_rebindable_and_legacy_pin_chords_are_respected() {
        let defaults = Shortcuts::default();
        let mut count = 0;
        for (_, action, _, keys) in entries().filter(|e| e.3.is_empty()) {
            count += 1;
            assert!(keys.is_empty() && defaults.chords(action).is_empty());
            let mut bindings = defaults.clone();
            let chord = Chord::parse("Alt+F10").unwrap();
            assert_eq!(bindings.find(chord, false), None);
            bindings.bind(action, 0, chord);
            assert_eq!(bindings.find(chord, false), Some(action));
            bindings.clear(action);
            assert_eq!(bindings.find(chord, false), None);
        }
        assert_eq!(count, 22);
        let old: Shortcuts = serde_json::from_str(r#"{"Save":["Shift+P"]}"#).unwrap();
        assert_eq!(old.find(Chord::parse("Shift+P").unwrap(), false), Some(Save));
        assert!(old.chords(TogglePinSelected).is_empty());
    }

    #[test]
    fn every_shortcut_has_an_english_label() {
        for (_, action, _, _) in entries() {
            let english = action.english_name();
            assert!(!english.is_empty() && english.is_ascii(), "{action:?}: {english}");
        }
    }

    #[test]
    fn defaults_parse_survive_saving_and_do_not_clash() {
        let mut seen: Vec<(bool, Chord)> = Vec::new();
        for (timeline, action, _, keys) in entries() {
            for k in keys {
                let c = Chord::parse(k).unwrap_or_else(|| panic!("{k}"));
                assert_eq!(Chord::parse(&c.stored()), Some(c));
                assert!(!seen.contains(&(timeline, c)), "{k} is used twice");
                seen.push((timeline, c));
                assert_eq!(Shortcuts::default().find(c, timeline), Some(action));
            }
        }
        for key in Key::ALL {
            let c = Chord { ctrl: true, alt: false, shift: true, key: *key };
            assert_eq!(Chord::parse(&c.stored()), Some(c), "{key:?}");
        }
    }

    #[test]
    fn holding_pin_shortcut_toggles_only_once_and_leaves_text_fields_alone() {
        let ctx = egui::Context::default();
        let keys = Shortcuts::default();
        for (focused, repeat, expected) in [(false, false, Some(TogglePinSelected)), (false, true, None), (true, false, None)] {
            let event = egui::Event::Key {
                key: Key::P, physical_key: None, pressed: true, repeat,
                modifiers: egui::Modifiers::SHIFT,
            };
            ctx.run_ui(egui::RawInput { events: vec![event], ..Default::default() }, |ui| {
                if focused { ui.text_edit_singleline(&mut String::new()).request_focus(); }
                let command = command_chord(&ctx, false).and_then(|c| keys.command(&ctx, c));
                assert_eq!(command, expected);
            }).textures_delta.clear();
        }
    }

    #[test]
    fn text_input_keeps_navigation_chords() {
        for ctrl in [false, true] {
            for key in [Key::ArrowLeft, Key::ArrowRight] {
                let ctx = egui::Context::default();
                let event = egui::Event::Key {
                    key, physical_key: None, pressed: true, repeat: false,
                    modifiers: egui::Modifiers { shift: true, ctrl, ..Default::default() },
                };
                let input = egui::RawInput { events: vec![event], ..Default::default() };
                ctx.run_ui(input, |ui| {
                    ui.text_edit_singleline(&mut String::new()).request_focus();
                    assert_eq!(command_chord(&ctx, false), None);
                    assert_eq!(ctx.input(pressed_chords).len(), 1);
                }).textures_delta.clear();
            }
        }
    }

    #[test]
    fn navigation_bindings_are_global_and_reassignable() {
        let mut keys = Shortcuts::default();
        for (name, action) in [
            ("Shift+Left", Action::PrevKey), ("Shift+Right", Action::NextKey),
            ("Ctrl+Shift+Left", Action::PrevMarker), ("Ctrl+Shift+Right", Action::NextMarker),
        ] {
            assert_eq!(keys.find(Chord::parse(name).unwrap(), false), Some(action));
            let replacement = Chord::parse("Alt+F10").unwrap();
            keys.bind(action, 0, replacement);
            assert_eq!(keys.find(replacement, false), Some(action));
            assert_eq!(keys.find(Chord::parse(name).unwrap(), false), None);
        }
    }

    #[test]
    fn rebinding_takes_the_key_from_its_old_action_only_in_the_same_place() {
        let mut s = Shortcuts::default();
        let g = Chord::parse("G").unwrap();
        assert_eq!(s.bind(Action::Rotate, 0, g), Some(Action::Move.localized_name("이동")));
        assert_eq!(s.find(g, false), Some(Action::Rotate));
        assert!(s.chords(Action::Move).is_empty());
        assert_eq!(s.find(g, true), Some(Action::TimelineMove), "timeline keys are separate");

        // The default of Move is taken, so resetting it must not create a double binding.
        s.reset(Action::Move);
        assert_eq!(s.find(g, false), Some(Action::Rotate));
        assert!(s.chords(Action::Move).is_empty());

        let json = serde_json::to_string(&s).unwrap();
        let back: Shortcuts = serde_json::from_str(&json).unwrap();
        assert_eq!(back.find(g, false), Some(Action::Rotate));
    }
}
