//! Screen language: Korean unless English is picked in Settings.

use eframe::egui;
use std::sync::atomic::{AtomicBool, Ordering};

static ENGLISH: AtomicBool = AtomicBool::new(false);

pub fn set_english(on: bool) {
    ENGLISH.store(on, Ordering::Relaxed);
}

pub fn is_english() -> bool {
    ENGLISH.load(Ordering::Relaxed)
}

/// `ko` in Korean mode, `en` in English mode.
pub fn t(ko: &'static str, en: &'static str) -> &'static str {
    if is_english() {
        en
    } else {
        ko
    }
}

/// The end of a long name, which is where clip names differ. Show the whole name on hover.
pub fn name_tail(name: &str, max: usize) -> String {
    let n = name.chars().count();
    if n <= max {
        name.to_string()
    } else {
        format!("…{}", name.chars().skip(n + 1 - max).collect::<String>())
    }
}

/// A time as the timeline shows it: frames first, seconds after.
pub fn frames(t: f64, fps: f64) -> String {
    format!("{}F ({t:.2}s)", (t * fps).round() as i64)
}

/// A number box with its words beside it, so the grey box holds the number alone.
/// Pass "" for a side that has no words.
pub fn num_box(ui: &mut egui::Ui, before: &str, value: egui::DragValue<'_>, after: &str) -> egui::Response {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 3.0;
        if !before.is_empty() {
            ui.label(before);
        }
        let response = ui.add(value);
        if !after.is_empty() {
            ui.label(after);
        }
        response
    })
    .inner
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_the_language_and_counts_frames() {
        set_english(false);
        assert_eq!(t("본", "Bone"), "본");
        set_english(true);
        assert_eq!(t("본", "Bone"), "Bone");
        set_english(false);
        assert_eq!(frames(0.5, 30.0), "15F (0.50s)");
        assert_eq!(name_tail("Atk_Back", 8), "Atk_Back");
        assert_eq!(name_tail("A_Knight_Atk_Back", 8), "…tk_Back");
    }
}
