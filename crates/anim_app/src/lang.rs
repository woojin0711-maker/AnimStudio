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

pub fn playback_speed_tip() -> &'static str {
    t(
        "재생 빠르기를 고릅니다. 0.25x·0.5x는 느리게 보며 빠른 동작을 살필 때 씁니다. 파일의 동작 길이는 바뀌지 않습니다.",
        "Choose playback speed. Use 0.25x or 0.5x to inspect fast moves in slow motion. The clip duration stays the same.",
    )
}

pub fn loop_tip() -> &'static str {
    t(
        "동작의 끝과 처음을 부드럽게 이어 되풀이해도 멈칫하지 않게 합니다. 걷기·대기처럼 계속 반복할 동작에 켭니다.",
        "Blend the end into the start for a smooth loop. Use this for repeating motions such as walking or idling.",
    )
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

/// A ComboBox that stays open after clicking an item or editing in the viewport.
/// Closes only when its toggle button is clicked again or Escape is pressed.
pub fn pinned_combo<'a>(
    id_salt: impl std::hash::Hash + std::fmt::Debug,
    selected_text: impl Into<egui::WidgetText>,
    width: f32,
) -> egui::ComboBox<'a> {
    egui::ComboBox::from_id_salt(id_salt)
        .selected_text(selected_text)
        .width(width)
        .close_behavior(egui::PopupCloseBehavior::IgnoreClicks)
}

/// A ComboBox that stays open when picking an item, and closes when clicking outside or pressing Escape.
pub fn sticky_combo<'a>(
    id_salt: impl std::hash::Hash + std::fmt::Debug,
    selected_text: impl Into<egui::WidgetText>,
    width: f32,
) -> egui::ComboBox<'a> {
    egui::ComboBox::from_id_salt(id_salt)
        .selected_text(selected_text)
        .width(width)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
}

/// Builds a slider whose grey number box holds only the number (no prefix/suffix text inside).
pub fn slider_widget<Num: egui::emath::Numeric>(
    value: &mut Num,
    range: std::ops::RangeInclusive<Num>,
    clamping: egui::SliderClamping,
    decimals: Option<usize>,
    logarithmic: bool,
) -> egui::Slider<'_> {
    // Clamp only on edits: egui 0.38 can round values on display and report a false change.
    let mut s = egui::Slider::new(value, range).clamping(clamping);
    if let Some(d) = decimals {
        s = s.fixed_decimals(d);
    }
    if logarithmic {
        s = s.logarithmic(true);
    }
    s
}

#[allow(clippy::too_many_arguments)]
pub fn num_slider_opts<Num: egui::emath::Numeric>(
    ui: &mut egui::Ui,
    before: &str,
    value: &mut Num,
    range: std::ops::RangeInclusive<Num>,
    clamping: egui::SliderClamping,
    decimals: Option<usize>,
    logarithmic: bool,
    after: &str,
) -> egui::Response {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        if !before.is_empty() {
            ui.label(before);
        }
        let response = ui.add(slider_widget(value, range, clamping, decimals, logarithmic));
        if !after.is_empty() {
            ui.label(after);
        }
        response
    })
    .inner
}

/// Unit-free numeric input paired with a slider. Reading the UI must not round stored angles.
pub fn num_box(ui: &mut egui::Ui, v: &mut f32, range: std::ops::RangeInclusive<f32>) -> egui::Response {
    ui.add(
        egui::DragValue::new(v)
            .range(range)
            .clamp_existing_to_range(false)
            .speed(0.25)
            .max_decimals(2),
    )
}

/// Aligned 3-column `egui::Grid` row: `[label] | [slider + number] | [unit]`.
/// Keeps only the number inside the grey box and attaches `tip` to both label and slider.
#[allow(clippy::too_many_arguments)]
pub fn grid_slider<Num: egui::emath::Numeric>(
    ui: &mut egui::Ui,
    label: &str,
    value: &mut Num,
    range: std::ops::RangeInclusive<Num>,
    clamping: egui::SliderClamping,
    decimals: Option<usize>,
    logarithmic: bool,
    unit: &str,
    tip: &str,
) -> egui::Response {
    let lbl = ui.label(label);
    if !tip.is_empty() {
        lbl.on_hover_text(tip);
    }
    let mut r = ui.add(slider_widget(value, range, clamping, decimals, logarithmic));
    if !tip.is_empty() {
        r = r.on_hover_text(tip);
    }
    if !unit.is_empty() {
        ui.label(unit);
    } else {
        ui.label("");
    }
    ui.end_row();
    r
}

/// Grid row slider centered around the resting value (`center ± half_span`), frozen while dragging
/// or typing so dragging to either end never shifts the range or causes value jumps.
#[allow(clippy::too_many_arguments)]
pub fn grid_slider_around(
    ui: &mut egui::Ui,
    id: egui::Id,
    label: &str,
    value: &mut f32,
    half_span: f32,
    decimals: usize,
    unit: &str,
    tip: &str,
) -> egui::Response {
    let (was_active, saved_center) = ui
        .data(|d| d.get_temp::<(bool, f32)>(id))
        .unwrap_or((false, *value));
    let center = if was_active { saved_center } else { *value };
    let range = (center - half_span)..=(center + half_span);
    let r = grid_slider(
        ui,
        label,
        value,
        range,
        egui::SliderClamping::Never,
        Some(decimals),
        false,
        unit,
        tip,
    );
    let active = r.dragged() || r.has_focus();
    ui.data_mut(|d| d.insert_temp(id, (active, center)));
    r
}

/// The X, Y, Z degrees to show for a rotation. While `q` is what `keep_euler` last stored, they are
/// the numbers the user set: read back from the rotation, Y would turn round at 90 degrees.
pub fn euler_deg(ui: &egui::Ui, id: egui::Id, q: glam::Quat) -> [f32; 3] {
    if let Some((kept, deg)) = ui.data(|d| d.get_temp::<(glam::Quat, [f32; 3])>(id)) {
        if kept.abs_diff_eq(q, 1e-7) || kept.abs_diff_eq(-q, 1e-7) {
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
    fn idle_precision_grid_slider_preserves_bits_and_clamps_drag() {
        let ctx = egui::Context::default();
        let mut value = 0.99999994_f32;
        let mut draw = |events| {
            let mut rect = egui::Rect::NOTHING;
            let mut changed = false;
            ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| {
                egui::Grid::new("scale").show(ui, |ui| {
                    let r = grid_slider(ui, "Y", &mut value, 0.05..=10.0,
                        egui::SliderClamping::Edits, Some(3), true, "x", "");
                    rect = r.rect;
                    changed |= r.changed();
                });
            }).textures_delta.clear();
            (rect, changed, value)
        };
        for _ in 0..3 {
            let (_, changed, v) = draw(vec![]);
            assert!(!changed);
            assert_eq!(v.to_bits(), 0.99999994_f32.to_bits());
        }
        let rect = draw(vec![]).0;
        let pos = rect.left_center() + egui::vec2(20.0, 0.0);
        draw(vec![egui::Event::PointerMoved(pos), egui::Event::PointerButton {
            pos, pressed: true, button: egui::PointerButton::Primary, modifiers: Default::default(),
        }]);
        let (_, changed, v) = draw(vec![egui::Event::PointerMoved(rect.right_center() + egui::vec2(100.0, 0.0))]);
        assert!(changed);
        assert_eq!(v, 10.0);
    }

    #[test]
    fn gui_23_euler_cache_keeps_small_changes() {
        egui::__run_test_ui(|ui| {
            let id = egui::Id::unique("tiny change");
            keep_euler(ui,id,[0.;3]);
            let q = glam::Quat::from_rotation_y(0.1f32.to_radians());
            assert!((euler_deg(ui,id,q)[1] - 0.1).abs() < 1e-5);
        });
    }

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
        assert!(playback_speed_tip().contains("재생 빠르기"));
        assert!(loop_tip().contains("걷기"));
        set_english(true);
        assert_eq!(t("본", "Bone"), "Bone");
        assert!(playback_speed_tip().contains("playback speed"));
        assert!(loop_tip().contains("smooth loop"));
        set_english(false);
        assert_eq!(frames(0.5, 30.0), "15F (0.50s)");
        assert_eq!(name_tail("Atk_Back", 8), "Atk_Back");
        assert_eq!(name_tail("A_Knight_Atk_Back", 8), "…tk_Back");
    }
}
