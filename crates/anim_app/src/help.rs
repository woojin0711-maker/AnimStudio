use std::sync::{Arc, OnceLock};

use eframe::egui::{self, collapsing_header::CollapsingState, text::LayoutJob, TextFormat};

use crate::lang::t;
use crate::shortcuts::{Shortcuts, GROUPS};

const TUTORIAL: &str = include_str!("../../../docs/튜토리얼.md");
const EXAMPLES: &str = include_str!("help_examples.md");
/// One file per category, in the order of the tree.
const MANUAL: [&str; 30] = [
    include_str!("../../../docs/설명서/화면.md"),
    include_str!("../../../docs/설명서/본과_포즈.md"),
    include_str!("../../../docs/설명서/표정과_음성.md"),
    include_str!("../../../docs/설명서/타임라인.md"),
    include_str!("../../../docs/설명서/커브.md"),
    include_str!("../../../docs/설명서/클립.md"),
    include_str!("../../../docs/설명서/스테이지.md"),
    include_str!("../../../docs/설명서/레이어.md"),
    include_str!("../../../docs/설명서/다듬기.md"),
    include_str!("../../../docs/설명서/동작품질보정.md"),
    include_str!("../../../docs/설명서/걸음.md"),
    include_str!("../../../docs/설명서/물리.md"),
    include_str!("../../../docs/설명서/소품.md"),
    include_str!("../../../docs/설명서/검수.md"),
    include_str!("../../../docs/설명서/동작스타일.md"),
    include_str!("../../../docs/설명서/완성도.md"),
    include_str!("../../../docs/설명서/매니폴드진단.md"),
    include_str!("../../../docs/설명서/내보내기검사.md"),
    include_str!("../../../docs/설명서/리그.md"),
    include_str!("../../../docs/설명서/프리셋.md"),
    include_str!("../../../docs/설명서/파일.md"),
    include_str!("../../../docs/설명서/설정.md"),
    include_str!("../../../docs/설명서/작업실.md"),
    include_str!("../../../docs/설명서/MCP.md"),
    include_str!("../../../docs/설명서/에이전트채팅.md"),
    include_str!("../../../docs/설명서/상체.md"),
    include_str!("../../../docs/설명서/용어.md"),
    include_str!("../../../docs/설명서/동작시안.md"),
    include_str!("../../../docs/설명서/공격시안.md"),
    include_str!("../../../docs/설명서/전투알림초안.md"),
];
const READING_WIDTH: f32 = 760.0;

/// The number is the page's place among the pages of its kind.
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

struct Page {
    topic: HelpTopic,
    category: &'static str,
    title: &'static str,
    body: &'static str,
    /// The category's own page: the text before the first `## `.
    overview: bool,
    body_lower: String,
}

impl Page {
    fn display_title(&self) -> &'static str {
        if self.topic == HelpTopic::Shortcuts { t(self.title, "Shortcuts") } else { self.title }
    }
}

const SHORTCUTS_EN: &str = "### Pin selected limbs

1. Select one foot, then Shift-click the other. Press `Shift+P` to pin both feet, even if only one was pinned before.
2. Drag the pelvis. To release both feet, select them again and press `Shift+P`. Use `Ctrl+Z` to undo and `Ctrl+Y` to redo. Changing pins stops playback.
3. Pins hold limbs while you pose the character. To keep a foot planted during playback, use the Pin tab in Expert mode. Pressing `P` alone selects the previous clip.

### Assign and clear shortcuts

Choose **Settings > Shortcuts** and click **+** beside **Unset**. Try assigning `Alt+F10` to **Symmetry**. Click a binding to replace it or press `Esc` to cancel. **×** removes one binding. **Clear** removes all bindings for that action, even after a restart.

Assigning a key moves it from the previous action in the same context. Timeline shortcuts are separate. If you already assigned `Shift+P` to another global action, that binding takes priority. The list below shows your current bindings, including 22 actions that start unset.

### Jump between keys and markers

At 60 fps, add hand keys at frames 12, 24 and 36 and markers at frames 18 and 30. From frame 24, use `Shift+←` and `Shift+→` to jump between keys on selected bones, or all bones on the current layer if none are selected. Use `Ctrl+Shift+←` and `Ctrl+Shift+→` to jump between markers. Click outside text fields first.

Finish or cancel a handle drag before hiding controls. Confirm or cancel a timeline key edit before using a solo or bypass shortcut.";

/// Every page in reading order. Pages of one category are next to each other.
fn pages() -> &'static [Page] {
    static P: OnceLock<Vec<Page>> = OnceLock::new();
    P.get_or_init(|| {
        let mut out = Vec::new();
        add_pages(&mut out, &[TUTORIAL], HelpTopic::Tutorial);
        add_pages(&mut out, &[EXAMPLES], HelpTopic::Example);
        add_pages(&mut out, &MANUAL, HelpTopic::Manual);
        // Keep the live key list and its usage example together.
        let navigation = include_str!("../../../docs/설명서/단축키.md").split_once('\n').unwrap().1;
        out.push(Page {
            topic: HelpTopic::Shortcuts,
            category: "단축키",
            title: "단축키",
            body: navigation,
            overview: true,
            body_lower: navigation.to_lowercase(),
        });
        out
    })
}

fn add_pages(out: &mut Vec<Page>, files: &[&'static str], topic: fn(usize) -> HelpTopic) {
    let first = out.len();
    for md in files {
        let mut category = "";
        for (i, part) in md.split("\n## ").enumerate() {
            let (head, body) = part.split_once('\n').unwrap_or((part, ""));
            let mut title = head.trim();
            if i == 0 {
                title = title.trim_start_matches("# ").trim_start_matches("AnimStudio ");
                category = title;
                if body.trim().is_empty() {
                    continue;
                }
            }
            let topic = topic(out.len() - first);
            out.push(Page { topic, category, title, body, overview: i == 0, body_lower: body.to_lowercase() });
        }
    }
}

/// Pages whose title has `query`, then pages that only mention it in the text.
fn search(query: &str) -> (Vec<&'static Page>, Vec<&'static Page>) {
    let q = query.to_lowercase();
    let (by_title, rest): (Vec<_>, Vec<_>) = pages().iter().partition(|p| p.display_title().to_lowercase().contains(&q));
    (by_title, rest.into_iter().filter(|p| {
        if p.topic == HelpTopic::Shortcuts && crate::lang::is_english() {
            SHORTCUTS_EN.to_lowercase().contains(&q)
        } else {
            p.body_lower.contains(&q)
        }
    }).collect())
}

/// The page a `[text](#title)` link opens; a page of the same category wins over a namesake.
fn find_page(title: &str, category: &str) -> Option<HelpTopic> {
    let named = || pages().iter().filter(|p| p.title == title);
    named().find(|p| p.category == category).or_else(|| named().next()).map(|p| p.topic)
}

/// What the tree remembers between frames. Kept in egui's memory because app.rs builds `HelpUi` whole.
#[derive(Clone, Default)]
struct TreeState {
    filter: String,
    revealed: Option<HelpTopic>,
}

impl HelpUi {
    pub fn show(&mut self, ctx: &egui::Context, shortcuts: &Shortcuts) {
        let mut open = self.open;
        egui::Window::new(t("도움말", "Help"))
            .id(egui::Id::unique("help_window"))
            .open(&mut open)
            .default_size([1000.0, 660.0])
            .show(ctx, |ui| {
                egui::Panel::left("help_topics").default_size(250.0).show(ui, |ui| self.tree(ui));
                egui::CentralPanel::default().show(ui, |ui| {
                    egui::ScrollArea::vertical()
                        .id_salt(("help_body", format!("{:?}", self.topic)))
                        .auto_shrink([false, false])
                        .show(ui, |ui| self.page(ui, shortcuts));
                });
            });
        self.open = open;
    }

    fn tree(&mut self, ui: &mut egui::Ui) {
        let id = egui::Id::unique("help_tree");
        let mut st: TreeState = ui.data_mut(|d| d.get_temp(id)).unwrap_or_default();
        ui.add_space(4.0);
        ui.add(
            egui::TextEdit::singleline(&mut st.filter)
                .hint_text(t("제목으로 필터링", "Filter by title"))
                .desired_width(f32::INFINITY),
        );
        ui.add_space(4.0);
        egui::ScrollArea::vertical().id_salt("help_topics_scroll").auto_shrink([false, false]).show(ui, |ui| {
            let query = st.filter.trim();
            if query.is_empty() {
                // Opening a page by link, button or menu unfolds its category and scrolls to it.
                let reveal = st.revealed != Some(self.topic);
                st.revealed = Some(self.topic);
                for category in pages().chunk_by(|a, b| a.category == b.category) {
                    self.category(ui, category, reveal);
                }
            } else {
                let (by_title, by_text) = search(query);
                if by_title.is_empty() && by_text.is_empty() {
                    ui.weak(t("찾는 말이 있는 페이지가 없습니다.", "No page mentions this."));
                }
                for p in by_title {
                    self.row(ui, p);
                }
                if !by_text.is_empty() {
                    ui.add_space(6.0);
                    ui.weak(t("내용에 나오는 페이지", "Mentioned in the text"));
                }
                for p in by_text {
                    self.row(ui, p);
                }
                st.revealed = None;
            }
        });
        ui.data_mut(|d| d.insert_temp(id, st));
    }

    fn category(&mut self, ui: &mut egui::Ui, category: &'static [Page], reveal: bool) {
        let first = &category[0];
        if category.len() == 1 {
            let r = self.row(ui, first);
            if reveal && self.topic == first.topic {
                r.scroll_to_me(None);
            }
            return;
        }
        let id = egui::Id::unique(("help_category", first.category));
        let mut fold = CollapsingState::load_with_default_open(ui.ctx(), id, false);
        let here = category.iter().any(|p| p.topic == self.topic);
        if reveal && here {
            fold.set_open(true);
        }
        let mut toggle = false;
        let mut header = fold.show_header(ui, |ui| {
            let on = first.overview && self.topic == first.topic;
            let name = egui::RichText::new(first.category).strong();
            let r = ui.add(egui::Button::selectable(on, name).truncate());
            if r.clicked() {
                // The first click reads the overview; from there on the name folds like the arrow.
                toggle = on || !first.overview;
                if first.overview {
                    self.topic = first.topic;
                }
            }
            if reveal && on {
                r.scroll_to_me(None);
            }
        });
        if toggle {
            header.toggle();
        }
        header.body(|ui| {
            for p in category.iter().filter(|p| !p.overview) {
                let r = ui.add(egui::Button::selectable(self.topic == p.topic, p.title).truncate());
                if reveal && self.topic == p.topic {
                    r.scroll_to_me(None);
                }
                if r.clicked() {
                    self.topic = p.topic;
                }
            }
        });
    }

    fn row(&mut self, ui: &mut egui::Ui, p: &Page) -> egui::Response {
        let category = if p.overview { p.display_title() } else { p.category };
        let r = ui.add(egui::Button::selectable(self.topic == p.topic, p.display_title()).truncate()).on_hover_text(category);
        if r.clicked() {
            self.topic = p.topic;
        }
        r
    }

    fn page(&mut self, ui: &mut egui::Ui, shortcuts: &Shortcuts) {
        let all = pages();
        let at = all.iter().position(|p| p.topic == self.topic).unwrap_or(0);
        let p = &all[at];
        ui.set_max_width(ui.available_width().min(READING_WIDTH));
        ui.add_space(4.0);
        ui.weak(if p.overview { p.display_title().to_string() } else { format!("{}  >  {}", p.category, p.title) });
        ui.add_space(6.0);
        ui.label(egui::RichText::new(p.display_title()).size(26.0).strong());
        ui.add_space(6.0);
        ui.separator();
        let mut link = None;
        if p.topic == HelpTopic::Shortcuts {
            markdown(ui, t(p.body, SHORTCUTS_EN), &mut link);
            shortcut_list(ui, shortcuts);
        } else {
            markdown(ui, p.body, &mut link);
        }
        if let Some(topic) = link.and_then(|title| find_page(&title, p.category)) {
            self.topic = topic;
        }
        ui.add_space(24.0);
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            if let Some(prev) = at.checked_sub(1).map(|i| &all[i]) {
                if ui.button(format!("{}: {}", t("◀ 이전", "◀ Previous"), prev.title)).clicked() {
                    self.topic = prev.topic;
                }
            }
            if let Some(next) = all.get(at + 1) {
                if ui.button(format!("{}: {} ▶", t("다음", "Next"), next.display_title())).clicked() {
                    self.topic = next.topic;
                }
            }
        });
        ui.add_space(12.0);
    }
}

fn shortcut_list(ui: &mut egui::Ui, shortcuts: &Shortcuts) {
    ui.label(t("현재 단축키입니다. 설정 > 단축키에서 +로 지정하거나 지우기로 해제합니다.",
        "Current shortcuts. Use + to assign keys or Clear to remove them in Settings > Shortcuts."));
    for (group, items) in GROUPS {
        ui.add_space(6.0);
        ui.strong(crate::shortcuts::group_name(group));
        egui::Grid::new(("help_shortcuts", *group)).num_columns(2).min_col_width(170.0).striped(true).show(ui, |ui| {
            for (action, label, _) in *items {
                ui.label(action.localized_name(label)).on_hover_text(t("설정에서 단축키를 바꿀 수 있습니다.", "Reassign this shortcut in Settings."));
                ui.monospace(shortcuts.text(*action));
                ui.end_row();
            }
        });
    }
    markdown(
        ui,
        t("### 마우스\n\
         - **본 선택**: 클릭, Shift/Ctrl+클릭으로 여러 개, 빈 곳 드래그로 박스 선택(Shift 추가, Ctrl 제외)\n\
         - **기즈모**: 드래그 중 우클릭이나 Esc로 취소\n\
         - **타임라인**: 위쪽 눈금 드래그로 시간 이동, 아래 빈 곳 드래그로 키 선택, 휠로 확대, 휠클릭·우클릭 드래그로 좌우 이동\n\
         - **카메라**: 설정 > 카메라에서 고른 방식을 따릅니다",
        "### Mouse\n\
         - **Bone selection** Click a bone or Shift/Ctrl-click to select several. Drag in empty space to box-select. Shift adds, Ctrl removes.\n\
         - **Gizmo** Right-click or press Esc to cancel a drag.\n\
         - **Timeline** Drag the ruler to scrub or drag in empty space below to select keys. Scroll to zoom. Middle-drag or right-drag to pan.\n\
         - **Camera** Use the navigation mode chosen in Settings > Camera."),
        &mut None,
    );
}

#[derive(Debug, PartialEq)]
enum Block<'a> {
    Heading(&'a str),
    Text(String),
    Item { depth: usize, marker: &'a str, text: String },
    /// The header row comes first; the `|---|` line is dropped.
    Table(Vec<Vec<&'a str>>),
    Code(String),
    Rule,
}

/// The subset of markdown the help files use: `###`, lists, tables and code blocks.
fn blocks(md: &str) -> Vec<Block<'_>> {
    let mut out = Vec::new();
    let mut in_code = false;
    // Whether this line carries on the paragraph, list item or table of the line before.
    let mut joins = false;
    for line in md.lines() {
        let text = line.trim();
        if text.starts_with("```") {
            in_code = !in_code;
            joins = false;
            if in_code {
                out.push(Block::Code(String::new()));
            }
            continue;
        }
        if in_code {
            if let Some(Block::Code(code)) = out.last_mut() {
                if !code.is_empty() {
                    code.push('\n');
                }
                code.push_str(line);
            }
            continue;
        }
        let joined = std::mem::replace(&mut joins, true);
        if let Some(row) = text.strip_prefix('|') {
            let cells: Vec<&str> = row.trim_end_matches('|').split('|').map(str::trim).collect();
            match out.last_mut() {
                Some(Block::Table(rows)) if joined => {
                    if !cells.iter().all(|c| !c.is_empty() && c.chars().all(|ch| "-:".contains(ch))) {
                        rows.push(cells);
                    }
                }
                _ => out.push(Block::Table(vec![cells])),
            }
        } else if text.is_empty() {
            joins = false;
        } else if text == "---" {
            joins = false;
            out.push(Block::Rule);
        } else if let Some(h) = text.strip_prefix("### ") {
            joins = false;
            out.push(Block::Heading(h));
        } else if let Some((marker, rest)) = list_item(text) {
            let depth = (line.len() - line.trim_start().len()).div_ceil(3);
            out.push(Block::Item { depth, marker, text: rest.to_string() });
        } else {
            match out.last_mut() {
                Some(Block::Text(s) | Block::Item { text: s, .. }) if joined => {
                    s.push(' ');
                    s.push_str(text);
                }
                _ => out.push(Block::Text(text.to_string())),
            }
        }
    }
    out
}

/// `- text` and `12. text`.
fn list_item(s: &str) -> Option<(&str, &str)> {
    if let Some(rest) = s.strip_prefix("- ") {
        return Some(("•", rest));
    }
    let (n, rest) = s.split_once(". ")?;
    (!n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())).then(|| (&s[..n.len() + 1], rest))
}

/// Draws help text. `link` receives the page title of a clicked `[text](#title)`.
fn markdown(ui: &mut egui::Ui, md: &str, link: &mut Option<String>) {
    let size = egui::TextStyle::Body.resolve(ui.style()).size + 1.5;
    for (i, block) in blocks(md).into_iter().enumerate() {
        match block {
            Block::Heading(h) => {
                ui.add_space(if i == 0 { 6.0 } else { 20.0 });
                ui.label(egui::RichText::new(h).size(size + 4.0).strong());
                ui.add_space(2.0);
            }
            Block::Text(s) => {
                ui.add_space(5.0);
                let width = ui.available_width();
                Rich::new(ui, &s, size, width, false).show(ui, link);
            }
            Block::Item { depth, marker, text } => {
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    ui.add_space(6.0 + 20.0 * depth as f32);
                    let mark = Rich::new(ui, marker, size, f32::INFINITY, false);
                    let gap = (22.0 - mark.galley.size().x).max(6.0);
                    mark.show(ui, link);
                    ui.add_space(gap);
                    let width = ui.available_width();
                    Rich::new(ui, &text, size, width, false).show(ui, link);
                });
            }
            Block::Table(rows) => {
                ui.add_space(6.0);
                table(ui, &rows, size - 0.5, link);
                ui.add_space(6.0);
            }
            Block::Code(code) => {
                ui.add_space(4.0);
                egui::Frame::new().fill(ui.visuals().extreme_bg_color).corner_radius(4.0).inner_margin(10.0).show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.monospace(code);
                });
                ui.add_space(4.0);
            }
            Block::Rule => {
                ui.separator();
            }
        }
    }
}

const CELL_PAD: egui::Vec2 = egui::vec2(10.0, 6.0);

fn table(ui: &mut egui::Ui, rows: &[Vec<&str>], size: f32, link: &mut Option<String>) {
    let cols = rows.iter().map(Vec::len).max().unwrap_or(0);
    let mut want = vec![0.0_f32; cols];
    for (r, row) in rows.iter().enumerate() {
        for (c, cell) in row.iter().enumerate() {
            want[c] = want[c].max(Rich::new(ui, cell, size, f32::INFINITY, r == 0).galley.size().x.ceil() + 1.0);
        }
    }
    let widths = fit_columns(&want, ui.available_width() - 2.0 * CELL_PAD.x * cols as f32);
    let total = widths.iter().sum::<f32>() + 2.0 * CELL_PAD.x * cols as f32;
    let (head_fill, line) = (ui.visuals().widgets.noninteractive.bg_stroke.color, ui.visuals().widgets.noninteractive.bg_stroke);
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        for (r, row) in rows.iter().enumerate() {
            let cells: Vec<Rich> = row.iter().zip(&widths).map(|(s, w)| Rich::new(ui, s, size, *w, r == 0)).collect();
            let height = cells.iter().map(|c| c.galley.size().y).fold(0.0, f32::max) + 2.0 * CELL_PAD.y;
            let (rect, _) = ui.allocate_exact_size(egui::vec2(total, height), egui::Sense::hover());
            if r == 0 {
                ui.painter().rect_filled(rect, 0.0, head_fill);
            }
            ui.painter().hline(rect.x_range(), rect.bottom(), line);
            let mut min = rect.min + CELL_PAD;
            for (cell, w) in cells.into_iter().zip(&widths) {
                let area = egui::Rect::from_min_size(min, egui::vec2(*w, height - 2.0 * CELL_PAD.y));
                cell.show(&mut ui.new_child(egui::UiBuilder::new().max_rect(area)), link);
                min.x += w + 2.0 * CELL_PAD.x;
            }
        }
    });
}

/// Short columns keep the width they want; the long ones share what is left and wrap.
fn fit_columns(want: &[f32], room: f32) -> Vec<f32> {
    let mut order: Vec<usize> = (0..want.len()).collect();
    order.sort_by(|&a, &b| want[a].total_cmp(&want[b]));
    let mut out = want.to_vec();
    let mut left = room;
    for (k, &c) in order.iter().enumerate() {
        out[c] = want[c].min(left / (want.len() - k) as f32).max(1.0);
        left -= out[c];
    }
    out
}

#[derive(Debug, Clone, Default, PartialEq)]
struct Run {
    text: String,
    bold: bool,
    code: bool,
    /// Title of the page this text links to.
    link: Option<String>,
}

/// Reads `**bold**`, `` `code` `` and `[text](#page title)`; any other link keeps only its text.
fn runs(s: &str) -> Vec<Run> {
    let mut out: Vec<Run> = Vec::new();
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
                if let Some((target, after)) = after.split_once(')').filter(|_| !text.contains(']')) {
                    let link = target.strip_prefix('#').map(str::to_string);
                    out.push(Run { text: text.to_string(), bold, code: false, link });
                    rest = after;
                    continue;
                }
            }
        }
        match out.last_mut() {
            Some(r) if r.link.is_none() && (r.bold, r.code) == (bold, code) => r.text.push(ch),
            _ => out.push(Run { text: ch.to_string(), bold, code, link: None }),
        }
        rest = &rest[ch.len_utf8()..];
    }
    out
}

/// A laid-out piece of help text that knows where its links are.
struct Rich {
    runs: Vec<Run>,
    galley: Arc<egui::Galley>,
}

impl Rich {
    fn new(ui: &egui::Ui, s: &str, size: f32, width: f32, strong: bool) -> Self {
        let v = ui.visuals();
        let mut runs = runs(s);
        let mut job = LayoutJob::default();
        job.wrap.max_width = width;
        for r in &mut runs {
            r.link = r.link.take().filter(|title| find_page(title, "").is_some());
            let font = if r.code { egui::FontId::monospace(size - 0.5) } else { egui::FontId::proportional(size) };
            let color = match r.link {
                Some(_) => v.hyperlink_color,
                None if r.bold || strong => v.strong_text_color(),
                // A step brighter than labels: this is text to read, not to glance at.
                None => v.widgets.inactive.text_color(),
            };
            let mut f = TextFormat::simple(font, color);
            f.line_height = Some((size * 1.55).round());
            if r.code {
                f.background = v.extreme_bg_color;
            }
            job.append(&r.text, 0.0, f);
        }
        Self { runs, galley: ui.painter().layout_job(job) }
    }

    fn show(self, ui: &mut egui::Ui, link: &mut Option<String>) {
        let has_link = self.runs.iter().any(|r| r.link.is_some());
        let mut label = egui::Label::new(self.galley.clone());
        if has_link {
            label = label.sense(egui::Sense::click());
        }
        let response = ui.add(label);
        if !has_link {
            return;
        }
        let Some(pos) = response.hover_pos() else {
            return;
        };
        let mut left = self.galley.cursor_from_pos(pos - response.rect.min).index.0;
        let under = self.runs.into_iter().find(|r| {
            let n = r.text.chars().count();
            let inside = left < n;
            left = left.saturating_sub(n);
            inside
        });
        if let Some(title) = under.and_then(|r| r.link) {
            ui.set_cursor_icon(egui::CursorIcon::PointingHand);
            if response.clicked() {
                *link = Some(title);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comparison_manual_is_available() {
        assert_eq!(MANUAL.len(), 30);
        let mq_pages: Vec<_> = pages()
            .iter()
            .filter(|p| p.category == "동작 품질 자동 보정" && !p.overview)
            .collect();
        assert_eq!(mq_pages.len(), 14, "expected 14 dedicated per-feature F1 pages for motion quality");
        let titles: std::collections::BTreeSet<&str> = mq_pages.iter().map(|p| p.title).collect();
        assert_eq!(titles.len(), 14, "every motion quality F1 page must have a unique title");
        for p in &mq_pages {
            assert!(p.body.contains("따라 하기"), "missing walkthrough in {}", p.title);
            assert!(p.body.contains("잘 안 될 때"), "missing troubleshooting in {}", p.title);
        }
        assert!(pages().iter().any(|p| p.category == "동작 품질 자동 보정" && p.body.contains("30프레임")));
        assert!(pages().iter().any(|p| p.category=="에이전트 채팅" && p.body.contains("30프레임")));
        assert!(pages().iter().any(|p| p.category == "전투 알림 초안" && p.body.contains("56프레임")));
        assert!(MANUAL.iter().all(|md| !md.trim().is_empty()));
        assert!(pages().iter().any(|page| page.category == "움직임 비교" && page.body.contains("1.00초")));
    }

    #[test]
    fn policy13_is_searchable_in_all_five_manuals() {
        for (category, needle) in [("동작 스타일", "x_factor_rom"), ("제작 의도와 내보내기 검사", "29~35프레임"),
            ("타임라인", "12부위"), ("용어 사전", "실측 보행 주기"), ("AI 에이전트 연동 (MCP)", "segment_targets"),
            ("동작 스타일", "317값"), ("제작 의도와 내보내기 검사", "UNVERIFIED"),
            ("타임라인", "L3"), ("용어 사전", "Hildebrand"), ("AI 에이전트 연동 (MCP)", "boundary_margin_s")] {
            assert!(pages().iter().any(|p| p.category == category && p.title.contains("정책 13") && p.body.contains(needle)), "{category}");
        }
    }

    #[test]
    fn every_help_file_splits_into_readable_pages() {
        let categories: Vec<&[Page]> = pages().chunk_by(|a, b| a.category == b.category).collect();
        // The manual, the tutorial, the examples and the shortcut list, each under its own name.
        assert_eq!(categories.len(), MANUAL.len() + 3);
        assert_eq!(categories.len(), 33);
        for name in ["동작 스타일", "동작 완성도", "제작 의도와 내보내기 검사"] {
            assert!(categories.iter().any(|group| group[0].category == name));
        }
        for c in &categories {
            assert!(!c[0].category.is_empty() && !c[0].category.contains('#'), "{}", c[0].category);
            assert_eq!(categories.iter().filter(|o| o[0].category == c[0].category).count(), 1, "{}", c[0].category);
            assert!(c.len() > 1 || c[0].topic == HelpTopic::Shortcuts, "{} has no pages", c[0].category);
            for p in c.iter().filter(|p| p.topic != HelpTopic::Shortcuts) {
                assert!(!p.title.is_empty() && !p.body.trim().is_empty(), "{} > {}", p.category, p.title);
                let same = c.iter().filter(|o| !o.overview && !p.overview && o.title == p.title).count();
                assert!(same <= 1, "{} > {} appears twice", p.category, p.title);
            }
        }
        // The help menu opens these.
        for topic in [HelpTopic::Tutorial(0), HelpTopic::Example(0), HelpTopic::Manual(0), HelpTopic::Shortcuts] {
            assert!(pages().iter().any(|p| p.topic == topic), "{topic:?}");
        }
    }

    #[test]
    fn help_files_use_only_the_markdown_the_viewer_draws() {
        for p in pages() {
            let at = format!("{} > {}", p.category, p.title);
            for block in blocks(p.body) {
                match block {
                    Block::Table(rows) => {
                        assert!(rows.len() > 1, "{at}: table without rows");
                        for row in &rows {
                            assert_eq!(row.len(), rows[0].len(), "{at}: {row:?}");
                            for link in row.iter().flat_map(|cell| runs(cell)).filter_map(|r| r.link) {
                                assert!(find_page(&link, p.category).is_some(), "{at}: no page called {link}");
                            }
                        }
                    }
                    Block::Text(s) | Block::Item { text: s, .. } => {
                        let bad = s.starts_with('#') || s.starts_with("> ") || s.contains("![");
                        assert!(!bad, "{at}: {s}");
                        for link in runs(&s).into_iter().filter_map(|r| r.link) {
                            assert!(find_page(&link, p.category).is_some(), "{at}: no page called {link}");
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    #[test]
    fn markdown_lines_become_blocks() {
        let md = "a\r\nb\r\n\r\n### h\r\n1. x\r\n   - y\r\n     z\r\n| k | v |\r\n|---|---|\r\n| 1 |  |\r\n```\r\nc\r\n  d\r\n```";
        let item = |depth, marker, text: &str| Block::Item { depth, marker, text: text.into() };
        let want = vec![
            Block::Text("a b".into()),
            Block::Heading("h"),
            item(0, "1.", "x"),
            item(1, "•", "y z"),
            Block::Table(vec![vec!["k", "v"], vec!["1", ""]]),
            Block::Code("c\n  d".into()),
        ];
        assert_eq!(blocks(md), want);
    }

    #[test]
    fn inline_marks_are_removed_and_kept_as_style() {
        let r = runs("a **b** `**c` [d](../e.md) [f](#g h) [x]");
        let text: String = r.iter().map(|r| r.text.as_str()).collect();
        assert_eq!(text, "a b **c d f [x]");
        assert!(r.iter().any(|r| r.text == "b" && r.bold) && r.iter().any(|r| r.text == "**c" && r.code));
        let links: Vec<_> = r.iter().filter_map(|r| r.link.as_deref()).collect();
        assert_eq!(links, ["g h"]);
    }

    #[test]
    fn title_hits_come_before_text_hits() {
        let (by_title, by_text) = search("키 줄이기");
        assert_eq!(by_title.iter().map(|p| p.title).collect::<Vec<_>>(), ["키 줄이기"]);
        assert!(!by_text.is_empty() && by_text.iter().all(|p| !p.title.contains("키 줄이기")));
    }

    #[test]
    fn table_columns_fit_the_width_and_short_ones_are_not_squeezed() {
        assert_eq!(fit_columns(&[50.0, 60.0], 300.0), [50.0, 60.0]);
        assert_eq!(fit_columns(&[900.0, 50.0, 700.0], 450.0), [200.0, 50.0, 200.0]);
    }
}
