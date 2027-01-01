use eframe::egui;
use serde::{Deserialize, Serialize};

/// Parts of the editor the user can hide in Window > 기능 고르기.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Feature {
    AgentChat,
    Rooms,
    LayersTab,
    PoseTools,
    BodyPicker,
    FingerGrip,
    ChainPoser,
    LiveConstraints,
    FacialAudio,
    MotionAssist,
    StyleAi,
    ClipCleanup,
    Humanize,
    MotionQuality,
    PhysicsTab,
    AutoPhysics,
    TerrainBlocks,
    StudioTab,
    PropGrip,
    FootLock,
    ClipStitch,
    StageTools,
    RigTab,
    GraphEditor,
    WorkRange,
    Markers,
    IntentTrack,
    StretchButtons,
    GenreScore,
    SlashReview,
    MotionReview,
    ManifoldReview,
    NotifyDraft,
    ProductionGate,
}

/// 일반 모드(핵심만 보임) / 전문가 모드(모든 기능, 숨김 목록을 따름).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum UiMode {
    Simple,
    Expert,
}

/// 저장된 값이 없으면: 설정 파일이 이미 있던 사용자는 전문가, 처음 설치한 사용자는 일반.
pub fn resolve_initial_mode(saved: Option<UiMode>, had_existing_prefs_file: bool) -> UiMode {
    saved.unwrap_or(if had_existing_prefs_file { UiMode::Expert } else { UiMode::Simple })
}

impl Feature {
    /// 일반 모드에서 숨기는 기능(설계 문서 "기능 나누기" 표).
    pub fn is_expert_only(self) -> bool {
        !matches!(
            self,
            Feature::Rooms | Feature::AgentChat
                | Feature::PoseTools
                | Feature::LayersTab
                | Feature::WorkRange
                | Feature::Markers
                | Feature::IntentTrack
                | Feature::StretchButtons
                | Feature::StageTools
                | Feature::BodyPicker
                | Feature::FingerGrip
                | Feature::FacialAudio
                | Feature::StudioTab
                | Feature::PropGrip
                | Feature::MotionQuality
                | Feature::SlashReview
                | Feature::MotionReview
                | Feature::ManifoldReview
                | Feature::NotifyDraft
                | Feature::ProductionGate
        )
    }
}

/// 일반 모드는 `hidden_features`를 건드리지 않고 전문가 기능만 가린다.
pub fn is_feature_shown(mode: UiMode, hidden_features: &[Feature], f: Feature) -> bool {
    if f == Feature::AgentChat { return !hidden_features.contains(&f); }
    match mode {
        UiMode::Expert => !hidden_features.contains(&f),
        UiMode::Simple => !f.is_expert_only(),
    }
}

const GROUPS: &[(&str, &[(Feature, &str)])] = &[
    (
        "오른쪽 패널",
        &[
            (Feature::PoseTools, "포즈 탭"),
            (Feature::BodyPicker, "포즈 탭: 부위 그림으로 고르기"),
            (Feature::FingerGrip, "포즈 탭: 손 모양"),
            (Feature::ChainPoser, "포즈 탭: 등·꼬리 굽히기"),
            (Feature::MotionReview, "검수 탭: 동작 스타일과 완성도"),
            (Feature::NotifyDraft, "검수 탭: 전투 알림 초안"),
            (Feature::ManifoldReview, "검수 탭: 움직임 비교"),
            (Feature::ProductionGate, "검수 탭: 제작 의도와 전체 검사"),
            (Feature::SlashReview, "검수 탭: 검격 완성 조건"),
            (Feature::GenreScore, "검수 탭: 장르별 품질 진단"),
            (Feature::LiveConstraints, "고정 탭: 실시간 따라가기·고정"),
            (Feature::FacialAudio, "얼굴 탭 (표정·소리·입 모양)"),
            (Feature::ClipCleanup, "다듬기 탭: 클립 정리"),
            (Feature::Humanize, "다듬기 탭: 자연스럽게"),
            (Feature::MotionQuality, "다듬기 탭: 동작 품질 자동 보정"),
            (Feature::MotionAssist, "다듬기·포즈: 과장/완화·늦게 따라오기·타격 멈춤"),
            (Feature::StyleAi, "다듬기 탭: 스타일 바꾸기·사이 동작"),
            (Feature::FootLock, "다듬기 탭: 자동 발 붙이기"),
            (Feature::ClipStitch, "다듬기 탭: 클립 잇기"),
            (Feature::PhysicsTab, "물리 탭"),
            (Feature::AutoPhysics, "물리 탭: 전신 물리 보정"),
            (Feature::TerrainBlocks, "물리 탭: 지형 블록"),
            (Feature::StudioTab, "소품 탭"),
            (Feature::RigTab, "리그 만들기 (파일 메뉴)"),
        ],
    ),
    (
        "뷰포트 · 타임라인",
        &[
            (Feature::AgentChat, "에이전트 채팅"),
            (Feature::Rooms, "작업실 탭"),
            (Feature::StageTools, "뷰포트 위 줄: 펜슬·게임뷰·NLA·참고 이미지"),
            (Feature::LayersTab, "타임라인: 레이어 고르기"),
            (Feature::GraphEditor, "타임라인: 커브 편집 탭"),
            (Feature::WorkRange, "타임라인: 작업 구간"),
            (Feature::IntentTrack, "타임라인: 의도 구간"),
            (Feature::Markers, "타임라인: 마커"),
            (Feature::StretchButtons, "타임라인: 줄이기·늘리기 버튼"),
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
            let label = match *f {
                Feature::AgentChat => crate::lang::t("에이전트 채팅", "Agent chat"),
                Feature::Rooms => crate::lang::t("작업실 탭", "Room tabs"),
                Feature::IntentTrack => crate::lang::t("타임라인: 의도 구간", "Timeline: Intent intervals"),
                Feature::MotionReview => crate::lang::t("검수 탭: 동작 스타일과 완성도", "Review: Style and quality"),
                Feature::NotifyDraft => crate::lang::t("검수 탭: 전투 알림 초안", "Review: Combat notify draft"),
                Feature::ManifoldReview => crate::lang::t("검수 탭: 움직임 비교", "Review: Motion comparison"),
                Feature::ProductionGate => crate::lang::t("검수 탭: 제작 의도와 전체 검사", "Review: Intent and full check"),
                Feature::SlashReview => crate::lang::t("검수 탭: 검격 완성 조건", "Review: Slash requirements"),
                Feature::MotionQuality => crate::lang::t("다듬기 탭: 동작 품질 자동 보정", "Refine: Motion quality polish"),
                _ => *label,
            };
            let mut r = ui.add_enabled(lock.is_none(), egui::Checkbox::new(&mut on, label));
            if *f == Feature::AgentChat {
                r = r.on_hover_text(crate::lang::t("두 모드에서 채팅을 표시합니다. 숨기면 진행 중인 요청도 중지합니다.", "Show chat in both modes. Hiding stops pending requests."));
            }
            if *f == Feature::Rooms {
                r = r.on_hover_text(crate::lang::t("여러 작업을 오갈 때 쓰는 맨 위 작업실 탭 줄을 보이거나 숨깁니다.", "Show or hide the room tabs at the top of the window."));
            }
            if *f == Feature::IntentTrack {
                r = r.on_hover_text(crate::lang::t("타임라인에 동작 구간, 사건과 접촉 시각을 표시합니다.", "Show motion intervals, events and contacts on the timeline."));
            }
            if *f == Feature::MotionReview {
                r = r.on_hover_text(crate::lang::t("스타일을 고르고 동작이 조건을 지켰는지 확인하는 칸을 보이거나 숨깁니다.", "Show or hide style and quality checks."));
            }
            if *f == Feature::NotifyDraft {
                r = r.on_hover_text(crate::lang::t("공격과 발소리 시점을 찾아 표시하는 칸을 보이거나 숨깁니다.", "Show or hide attack and footstep suggestions."));
            }
            if *f == Feature::ManifoldReview {
                r = r.on_hover_text(crate::lang::t("비교 자료와 가장 다른 구간을 찾는 칸과 시간 막대의 띠를 보이거나 숨깁니다.", "Show or hide motion comparison and its timeline band."));
            }
            if *f == Feature::ProductionGate {
                r = r.on_hover_text(crate::lang::t("동작을 만드는 이유를 적고 모든 검사를 한 번에 돌리는 칸과 내보내기 메뉴의 통과 표시를 보이거나 숨깁니다. 숨겨도 AI가 내보낼 때의 검사는 그대로입니다.", "Show or hide the intent form, the full check and the export status. AI exports are still checked when hidden."));
            }
            if *f == Feature::SlashReview {
                r = r.on_hover_text(crate::lang::t("검수 탭에서 검격 완성 조건을 정하고 검사하는 칸을 보이거나 숨깁니다.", "Show or hide slash checks in Review."));
            }
            if *f == Feature::MotionQuality {
                r = r.on_hover_text(crate::lang::t("전환 관성, 보폭·방향·경사 보정, 무기 관성+파지 복원, 모션 워핑, 기울기, 피격 반동, 액티브 래그돌, 시선, 떨림 제거, 균형, 호흡 보정 칸을 보이거나 숨깁니다.", "Show or hide the non-destructive Motion Quality polish tools in Refine."));
            }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comparison_is_independent_of_style_review() {
        let f = Feature::ManifoldReview;
        assert!(GROUPS.iter().any(|(_, items)| items.iter().any(|(id, _)| *id == f)));
        assert!(is_feature_shown(UiMode::Simple, &[f], f));
        assert!(is_feature_shown(UiMode::Expert, &[Feature::MotionReview], f));
        assert!(!is_feature_shown(UiMode::Expert, &[f], f));
    }

    #[test]
    fn motion_review_is_available_in_both_modes_and_optional_in_expert() {
        let f=Feature::MotionReview;
        assert!(GROUPS.iter().any(|(_,items)|items.iter().any(|(id,_)|*id==f)));
        assert!(is_feature_shown(UiMode::Simple,&[],f));
        assert!(is_feature_shown(UiMode::Expert,&[],f));
        assert!(!is_feature_shown(UiMode::Expert,&[f],f));
    }

    #[test]
    fn production_gate_is_shown_in_both_modes_and_optional_in_expert() {
        let f = Feature::ProductionGate;
        assert!(GROUPS.iter().any(|(_, items)| items.iter().any(|(id, _)| *id == f)));
        assert!(is_feature_shown(UiMode::Simple, &[], f));
        assert!(is_feature_shown(UiMode::Expert, &[], f));
        assert!(!is_feature_shown(UiMode::Expert, &[f], f));
    }

    #[test]
    fn slash_checks_visible_in_both_modes_and_optional_in_expert() {
        let f = Feature::SlashReview;
        assert!(is_feature_shown(UiMode::Simple, &[], f));
        assert!(is_feature_shown(UiMode::Expert, &[], f));
        assert!(!is_feature_shown(UiMode::Expert, &[f], f));
        assert!(GROUPS.iter().any(|(_, items)| items.iter().any(|(item, _)| *item == f)));
    }

    #[test]
    fn initial_mode_rules() {
        assert_eq!(resolve_initial_mode(None, false), UiMode::Simple);
        assert_eq!(resolve_initial_mode(None, true), UiMode::Expert);
        assert_eq!(resolve_initial_mode(Some(UiMode::Simple), true), UiMode::Simple);
        assert_eq!(resolve_initial_mode(Some(UiMode::Expert), false), UiMode::Expert);
    }

    #[test]
    fn simple_mode_hides_expert_features_without_touching_hidden_list() {
        let hidden = vec![Feature::PoseTools, Feature::Markers];
        let before = hidden.clone();
        // 일반 모드: 전문가 기능은 숨고, 핵심은 (hidden 목록과 무관하게) 보인다.
        assert!(!is_feature_shown(UiMode::Simple, &hidden, Feature::GenreScore));
        assert!(!is_feature_shown(UiMode::Simple, &hidden, Feature::GraphEditor));
        for feature in [
            Feature::LayersTab,
            Feature::WorkRange,
            Feature::Markers,
            Feature::StretchButtons,
            Feature::StageTools,
        ] {
            assert!(is_feature_shown(UiMode::Simple, &hidden, feature));
        }
        assert!(is_feature_shown(UiMode::Simple, &hidden, Feature::PoseTools));
        assert_eq!(hidden, before);
        // 전문가 모드로 돌아오면 사용자가 숨긴 목록 그대로.
        assert!(!is_feature_shown(UiMode::Expert, &hidden, Feature::PoseTools));
        assert!(!is_feature_shown(UiMode::Expert, &hidden, Feature::Markers));
        assert!(is_feature_shown(UiMode::Expert, &hidden, Feature::GenreScore));
    }

    #[test]
    fn checkboxes_include_genre_score_and_toggle_hidden() {
        assert!(GROUPS.iter().any(|(_, items)| items.iter().any(|(f, _)| *f == Feature::GenreScore)));
        let ctx = egui::Context::default();
        let mut hidden = vec![Feature::Markers];
        let mut changed = true;
        let mut out = ctx.run_ui(Default::default(), |ui| {
            changed = feature_checkboxes(ui, &mut hidden, None);
        });
        out.textures_delta.clear(); // 버리기 전에 비워야 egui가 패닉하지 않는다
        assert!(!changed);
        assert_eq!(hidden, vec![Feature::Markers]);
    }
}
