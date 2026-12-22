use std::collections::BTreeMap;

use eframe::egui::{self, Key};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Action {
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

impl Action {
    pub fn localized_name(self, label: &'static str) -> &'static str {
        use crate::lang::t;
        match self {
            Action::PrevKey => t("이전 키", "Previous key"),
            Action::NextKey => t("다음 키", "Next key"),
            Action::PrevMarker => t("이전 마커", "Previous marker"),
            Action::NextMarker => t("다음 마커", "Next marker"),
            _ => label,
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
            None => entries()
                .filter(|e| e.1 == action)
                .flat_map(|e| e.3)
                .filter_map(|k| Chord::parse(k))
                .collect(),
        }
    }

    /// For tooltips: "R", "Ctrl+Y / Ctrl+Shift+Z", or "없음".
    pub fn text(&self, action: Action) -> String {
        let t: Vec<String> = self.chords(action).into_iter().map(Chord::text).collect();
        if t.is_empty() {
            "없음".to_string()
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

    fn set(&mut self, action: Action, chords: &[Chord]) {
        self.custom.insert(action, chords.iter().map(|c| c.stored()).collect());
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
        old.and_then(|o| entries().find(|e| e.1 == o)).map(|e| e.2)
    }

    /// The editor list. `capture` is the slot waiting for a key. Returns whether a binding changed.
    pub fn editor(&mut self, ui: &mut egui::Ui, capture: &mut Option<(Action, usize)>) -> bool {
        let mut changed = false;
        ui.label("키를 누르면 바꿀 수 있습니다. + 는 키 추가, × 는 삭제입니다.");
        ui.small("드래그 중 취소(Esc)·확정(Enter)과 Unreal 카메라의 WASD/QE는 바꿀 수 없습니다.");
        if ui
            .add_enabled(!self.custom.is_empty(), egui::Button::new("모두 기본값으로"))
            .on_hover_text("직접 바꾼 단축키를 모두 초기 기본값으로 되돌립니다.")
            .on_disabled_hover_text("변경된 단축키가 없습니다.")
            .clicked()
        {
            self.custom.clear();
            *capture = None;
            changed = true;
        }
        for (group, items) in GROUPS {
            ui.add_space(6.0);
            ui.strong(*group);
            egui::Grid::new(("shortcut_editor", *group))
                .num_columns(2)
                .min_col_width(170.0)
                .striped(true)
                .show(ui, |ui| {
                    for (action, label, _) in *items {
                        use crate::lang::t;
                        let name = action.localized_name(label);
                        ui.label(name).on_hover_text(t("오른쪽 키를 눌러 단축키를 바꿉니다.", "Click a binding to change it."));
                        ui.horizontal(|ui| {
                            let chords = self.chords(*action);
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
                            if let Some(i) = remove {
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
        assert_eq!(s.bind(Action::Rotate, 0, g), Some("이동"));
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
