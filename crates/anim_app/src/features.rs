use eframe::egui;
use serde::{Deserialize, Serialize};

/// Parts of the editor the user can hide in Window > 기능 고르기.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Feature {
    LayersTab,
    PoseTools,
    ClipCleanup,
    Humanize,
    PhysicsTab,
    StudioTab,
    PropGrip,
    FootLock,
    ClipStitch,
    RigTab,
    GraphEditor,
    WorkRange,
    Markers,
    StretchButtons,
}

const GROUPS: &[(&str, &[(Feature, &str)])] = &[
    (
        "오른쪽 패널",
        &[
            (Feature::LayersTab, "Layers & Pose 탭"),
            (Feature::PoseTools, "    Pose Tools (IK · 바닥 · 미러 · 복사)"),
            (Feature::ClipCleanup, "    Clip Cleanup (다듬기 · 루프 · 키 줄이기)"),
            (Feature::Humanize, "    Humanize (자연스럽게)"),
            (Feature::PhysicsTab, "Physics 탭"),
            (Feature::StudioTab, "Studio Tools 탭"),
            (Feature::PropGrip, "    무기 · 양손 그립"),
            (Feature::FootLock, "    자동 발 고정"),
            (Feature::ClipStitch, "    클립 연결"),
            (Feature::RigTab, "Rig 탭 (본 넣기)"),
        ],
    ),
    (
        "타임라인",
        &[
            (Feature::GraphEditor, "Graph Editor 탭"),
            (Feature::WorkRange, "작업 구간 (Range · In · Out)"),
            (Feature::Markers, "마커"),
            (Feature::StretchButtons, "줄이기 · 늘리기 버튼"),
        ],
    ),
];

/// Checkboxes over the hidden list. `locked` cannot be hidden right now. Returns whether it changed.
pub fn feature_checkboxes(ui: &mut egui::Ui, hidden: &mut Vec<Feature>, locked: Option<(Feature, &str)>) -> bool {
    let mut changed = false;
    for (group, items) in GROUPS {
        ui.strong(*group);
        for (f, label) in *items {
            let mut on = !hidden.contains(f);
            let lock = locked.filter(|(l, _)| l == f && on);
            let r = ui.add_enabled(lock.is_none(), egui::Checkbox::new(&mut on, *label));
            if let Some((_, why)) = lock {
                r.on_disabled_hover_text(why);
            } else if r.changed() {
                hidden.retain(|h| h != f);
                if !on {
                    hidden.push(*f);
                }
                changed = true;
            }
        }
    }
    ui.separator();
    if ui.add_enabled(!hidden.is_empty(), egui::Button::new("모두 보이기")).clicked() {
        hidden.clear();
        changed = true;
    }
    changed
}
