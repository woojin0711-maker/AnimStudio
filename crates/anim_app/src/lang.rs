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

/// The X, Y, Z degrees to show for a rotation. While `q` is what `keep_euler` last stored, they are
/// the numbers the user set: read back from the rotation, Y would turn round at 90 degrees.
pub fn euler_deg(ui: &egui::Ui, id: egui::Id, q: glam::Quat) -> [f32; 3] {
    if let Some((kept, deg)) = ui.data(|d| d.get_temp::<(glam::Quat, [f32; 3])>(id)) {
        if kept.dot(q).abs() > 1.0 - 1e-6 {
            return deg;
        }
    }
    let (x, y, z) = q.to_euler(glam::EulerRot::XYZ);
    [x.to_degrees(), y.to_degrees(), z.to_degrees()]
}

/// The rotation for degrees the user just set, remembered for `euler_deg`.
pub fn keep_euler(ui: &egui::Ui, id: egui::Id, deg: [f32; 3]) -> glam::Quat {
    let [x, y, z] = deg.map(f32::to_radians);
    let q = glam::Quat::from_euler(glam::EulerRot::XYZ, x, y, z).normalize();
    ui.data_mut(|d| d.insert_temp(id, (q, deg)));
    q
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rotation_box_can_be_dragged_past_90_degrees() {
        egui::__run_test_ui(|ui| {
            let id = egui::Id::unique("rotation test");
            let mut q = glam::Quat::IDENTITY;
            for _ in 0..120 {
                let mut deg = euler_deg(ui, id, q);
                deg[1] += 1.0;
                q = keep_euler(ui, id, deg);
            }
            assert!(q.dot(glam::Quat::from_rotation_y(120f32.to_radians())).abs() > 0.9999);
            // Turned some other way meanwhile, it reads the rotation itself.
            assert!((euler_deg(ui, id, glam::Quat::from_rotation_x(0.5))[0] - 0.5f32.to_degrees()).abs() < 1e-3);
        });
    }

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
