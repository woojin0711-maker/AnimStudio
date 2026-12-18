use std::sync::OnceLock;

use eframe::egui::{self, text::LayoutJob, TextFormat};

use crate::shortcuts::{Shortcuts, GROUPS};

const TUTORIAL: &str = include_str!("../../../docs/튜토리얼.md");
const EXAMPLES: &str = include_str!("help_examples.md");
const MANUAL: &str = include_str!("../../../README.md");
/// README sections that are not for reading inside the app; the shortcut list is drawn live.
const SKIP: [&str; 3] = ["목차", "단축키", "개발자용"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HelpTopic {
    Shortcuts,
    Tutorial(usize),
    Example(usize),
    Manual(usize),
}

pub struct HelpUi {
    pub open: bool,
    pub topic: HelpTopic,
}

impl Default for HelpUi {
    fn default() -> Self {
        Self { open: false, topic: HelpTopic::Tutorial(0) }
    }
}

type Section = (&'static str, &'static str);

/// Splits a markdown file at its `## ` headings.
fn sections(md: &'static str) -> Vec<Section> {
    md.split("\n## ")
        .skip(1)
        .map(|s| s.split_once('\n').unwrap_or((s, "")))
        .map(|(t, b)| (t.trim(), b))
        .filter(|(t, _)| !SKIP.contains(t))
        .collect()
}

fn tutorial() -> &'static [Section] {
    static S: OnceLock<Vec<Section>> = OnceLock::new();
    S.get_or_init(|| sections(TUTORIAL))
}

fn examples() -> &'static [Section] {
    static S: OnceLock<Vec<Section>> = OnceLock::new();
    S.get_or_init(|| sections(EXAMPLES))
}

fn manual() -> &'static [Section] {
    static S: OnceLock<Vec<Section>> = OnceLock::new();
    S.get_or_init(|| sections(MANUAL))
}

impl HelpUi {
    pub fn show(&mut self, ctx: &egui::Context, shortcuts: &Shortcuts) {
        let mut open = self.open;
        egui::Window::new("도움말")
            .open(&mut open)
            .default_size([780.0, 540.0])
            .show(ctx, |ui| {
                egui::Panel::left("help_topics").default_size(210.0).show(ui, |ui| {
                    egui::ScrollArea::vertical().id_salt("help_topics_scroll").show(ui, |ui| {
                        ui.strong("튜토리얼");
                        for (i, (t, _)) in tutorial().iter().enumerate() {
                            ui.selectable_value(&mut self.topic, HelpTopic::Tutorial(i), *t);
                        }
                        ui.separator();
                        ui.strong("사용 예시");
                        for (i, (t, _)) in examples().iter().enumerate() {
                            ui.selectable_value(&mut self.topic, HelpTopic::Example(i), *t);
                        }
                        ui.separator();
                        ui.strong("설명서");
                        ui.selectable_value(&mut self.topic, HelpTopic::Shortcuts, "단축키");
                        for (i, (t, _)) in manual().iter().enumerate() {
                            ui.selectable_value(&mut self.topic, HelpTopic::Manual(i), *t);
                        }
                    });
                });
                egui::CentralPanel::default().show(ui, |ui| {
                    egui::ScrollArea::vertical()
                        .id_salt(("help_body", format!("{:?}", self.topic)))
                        .auto_shrink([false, false])
                        .show(ui, |ui| match self.topic {
                            HelpTopic::Shortcuts => shortcut_list(ui, shortcuts),
                            HelpTopic::Tutorial(i) => section(ui, tutorial().get(i)),
                            HelpTopic::Example(i) => section(ui, examples().get(i)),
                            HelpTopic::Manual(i) => section(ui, manual().get(i)),
                        });
                });
            });
        self.open = open;
    }
}

fn section(ui: &mut egui::Ui, s: Option<&Section>) {
    if let Some((title, body)) = s {
        ui.heading(*title);
        ui.add_space(4.0);
        markdown(ui, body);
    }
}

fn shortcut_list(ui: &mut egui::Ui, shortcuts: &Shortcuts) {
    ui.heading("단축키");
    ui.label("지금 설정된 키입니다. 설정 > 단축키에서 바꿉니다.");
    for (group, items) in GROUPS {
        ui.add_space(6.0);
        ui.strong(*group);
        egui::Grid::new(("help_shortcuts", *group)).num_columns(2).min_col_width(170.0).striped(true).show(ui, |ui| {
            for (action, label, _) in *items {
                ui.label(*label);
                ui.monospace(shortcuts.text(*action));
                ui.end_row();
            }
        });
    }
    ui.add_space(6.0);
    ui.strong("마우스");
    markdown(
        ui,
        "- **본 선택**: 클릭, Shift/Ctrl+클릭으로 여러 개, 빈 곳 드래그로 박스 선택(Shift 추가, Ctrl 제외)\n\
         - **기즈모**: 드래그 중 우클릭이나 Esc로 취소\n\
         - **타임라인**: 위쪽 눈금 드래그로 시간 이동, 아래 빈 곳 드래그로 키 선택, 휠로 확대, 휠클릭·우클릭 드래그로 좌우 이동\n\
         - **카메라**: 설정 > 카메라에서 고른 방식을 따릅니다(설명서의 카메라 조작)",
    );
}

/// The subset of markdown the help files use: `###`, lists, tables, code blocks, `**` and `` ` ``.
fn markdown(ui: &mut egui::Ui, md: &str) {
    let mut in_code = false;
    let mut header: Option<Vec<&str>> = None;
    for line in md.lines() {
        let text = line.trim();
        if text.starts_with("```") {
            in_code = !in_code;
            continue;
        }
        if in_code {
            ui.monospace(line);
            continue;
        }
        if let Some(row) = text.strip_prefix('|') {
            let cells: Vec<&str> = row.trim_end_matches('|').split('|').map(str::trim).collect();
            let Some(head) = &header else {
                header = Some(cells);
                continue;
            };
            if cells.iter().all(|c| c.chars().all(|ch| "-:".contains(ch))) {
                continue;
            }
            // Cells are long, so a row reads as one wrapped paragraph instead of grid columns.
            let rest: Vec<String> = cells
                .iter()
                .zip(head)
                .skip(1)
                .map(|(c, h)| if head.len() > 2 { format!("{h}: {c}") } else { c.to_string() })
                .collect();
            ui.label(inline(ui, &format!("• **{}**  {}", cells[0].replace("**", ""), rest.join("  ·  "))));
            continue;
        }
        header = None;
        if text.is_empty() {
            ui.add_space(4.0);
        } else if text == "---" {
            ui.separator();
        } else if let Some(t) = text.strip_prefix("### ") {
            ui.strong(t);
        } else if let Some(t) = text.strip_prefix("- ") {
            let indent = " ".repeat((line.len() - line.trim_start().len()) * 2);
            ui.label(inline(ui, &format!("{indent}• {t}")));
        } else {
            ui.label(inline(ui, text));
        }
    }
}

/// Splits into (text, bold, code) runs; `[text](link)` keeps only its text.
fn runs(s: &str) -> Vec<(String, bool, bool)> {
    let mut out: Vec<(String, bool, bool)> = Vec::new();
    let (mut bold, mut code) = (false, false);
    let mut rest = s;
    while let Some(ch) = rest.chars().next() {
        if ch == '`' {
            code = !code;
            rest = &rest[1..];
            continue;
        }
        if !code && rest.starts_with("**") {
            bold = !bold;
            rest = &rest[2..];
            continue;
        }
        if !code && ch == '[' {
            if let Some((text, after)) = rest[1..].split_once("](") {
                if let Some((_, after)) = after.split_once(')').filter(|_| !text.contains(']')) {
                    out.push((text.to_string(), bold, false));
                    rest = after;
                    continue;
                }
            }
        }
        match out.last_mut() {
            Some((t, b, c)) if (*b, *c) == (bold, code) => t.push(ch),
            _ => out.push((ch.to_string(), bold, code)),
        }
        rest = &rest[ch.len_utf8()..];
    }
    out
}

fn inline(ui: &egui::Ui, s: &str) -> LayoutJob {
    let v = ui.visuals();
    let mut job = LayoutJob::default();
    for (text, bold, code) in runs(s) {
        let style = if code { egui::TextStyle::Monospace } else { egui::TextStyle::Body };
        let mut f = TextFormat::simple(
            style.resolve(ui.style()),
            if bold { v.strong_text_color() } else { v.text_color() },
        );
        if code {
            f.background = v.extreme_bg_color;
        }
        job.append(&text, 0.0, f);
    }
    job
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn help_files_split_into_readable_sections() {
        assert!(tutorial().len() >= 5 && examples().len() >= 5);
        assert!(manual().iter().any(|(t, _)| *t == "포즈 잡기"));
        for (t, body) in tutorial().iter().chain(examples()).chain(manual()) {
            assert!(!SKIP.contains(t) && !body.trim().is_empty(), "{t}");
        }
    }

    #[test]
    fn inline_marks_are_removed_and_kept_as_style() {
        let r = runs("a **b** `**c` [d](#e) [x]");
        let text: String = r.iter().map(|(t, _, _)| t.as_str()).collect();
        assert_eq!(text, "a b **c d [x]");
        assert!(r.contains(&("b".into(), true, false)) && r.contains(&("**c".into(), false, true)));
    }
}
