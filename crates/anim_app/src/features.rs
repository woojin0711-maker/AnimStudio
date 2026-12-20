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
            (Feature::PoseTools, "포즈 탭"),
            (Feature::LayersTab, "레이어 탭"),
            (Feature::ClipCleanup, "다듬기 탭: 클립 정리"),
            (Feature::Humanize, "다듬기 탭: 자연스럽게"),
            (Feature::FootLock, "다듬기 탭: 자동 발 붙이기"),
            (Feature::ClipStitch, "다듬기 탭: 클립 잇기"),
            (Feature::PhysicsTab, "물리 탭"),
            (Feature::StudioTab, "소품 탭"),
            (Feature::RigTab, "리그 만들기 (파일 메뉴)"),
        ],
    ),
    (
        "타임라인",
        &[
            (Feature::GraphEditor, "커브 편집 탭"),
            (Feature::WorkRange, "작업 구간"),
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
    if ui
        .add_enabled(!hidden.is_empty(), egui::Button::new("모두 보이기"))
        .on_hover_text("숨겨 둔 모든 기능과 탭을 다시 표시합니다.")
        .on_disabled_hover_text("현재 모든 기능이 표시되어 있습니다.")
        .clicked()
    {
        hidden.clear();
        changed = true;
    }
    changed
}
