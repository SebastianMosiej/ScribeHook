//! The recording widget: status line and the two buttons. Drawn by egui; its window is
//! shown, hidden and kept from taking focus by `win::widget`.

use std::time::Duration;

use eframe::egui::{self, Align, Layout, RichText, Sense, Vec2};

use crate::controller::Input;
use crate::i18n::{self, Lang, T};
use crate::runtime::snapshot::RecPhaseView;
use crate::theme::Theme;
use crate::ui::mic_list;
use crate::win::widget as win_widget;

/// The widget's window title: internal, used to find its HWND (never shown: no caption).
pub const TITLE: &str = "ScribeHook widget";
/// Logical size of the widget window.
pub const SIZE: [f32; 2] = [254.0, 80.0];
/// How often the timer redraws while recording.
pub const TICK: Duration = Duration::from_millis(250);

/// Corner radius of the painted body.
const RADIUS: f32 = 6.0;
/// Inner padding: left and right, and above the status line.
const PAD_X: f32 = 10.0;
const PAD_TOP: f32 = 6.0;
/// Space between the status line and the buttons.
const GAP: f32 = 4.0;
/// The recording dot: its cell and its radius (1 px inside the cell).
const DOT_CELL: f32 = 12.0;
const DOT_RADIUS: f32 = DOT_CELL / 2.0 - 1.0;

/// Draws the widget for `phase`; returns the input a button asks for.
/// `short_names`: show the microphone by its device name only.
pub fn draw(
    ui: &mut egui::Ui,
    phase: &RecPhaseView,
    short_names: bool,
    lang: Lang,
    theme: &Theme,
) -> Option<Input> {
    layout(ui, phase, short_names, lang, theme).0
}

/// [`draw`], also giving where the two buttons went (Stop & send, Discard) when shown.
fn layout(
    ui: &mut egui::Ui,
    phase: &RecPhaseView,
    short_names: bool,
    lang: Lang,
    theme: &Theme,
) -> (Option<Input>, Option<[egui::Rect; 2]>) {
    let rect = ui.max_rect();
    ui.painter().rect_filled(rect, RADIUS, theme.surface);
    let mut action = None;
    let mut over_button = false;
    let mut buttons = None;
    ui.add_space(PAD_TOP);
    ui.horizontal(|ui| {
        ui.add_space(PAD_X);
        status_line(ui, phase, short_names, lang, theme);
    });
    if phase.is_active() {
        ui.add_space(GAP);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.add_space(PAD_X);
            let stop = ui.button(i18n::t(lang, T::WidgetStopSend));
            let discard = ui.button(i18n::t(lang, T::WidgetDiscard));
            over_button = stop.hovered() || discard.hovered();
            buttons = Some([stop.rect, discard.rect]);
            if stop.clicked() {
                action = Some(Input::WidgetStop);
            } else if discard.clicked() {
                action = Some(Input::WidgetDiscard);
            }
        });
    }
    // Dragging starts only on the background, never on a button.
    let over_widget = ui.rect_contains_pointer(rect);
    win_widget::set_drag_allowed(over_widget && !over_button);
    if ui.input(|i| i.pointer.is_moving()) {
        ui.ctx().request_repaint();
    }
    if phase.is_live() {
        ui.ctx().request_repaint_after(TICK);
    }
    (action, buttons)
}

/// What the phase looks like: busy "Starting…", the red dot with the time and the
/// microphone, the busy dot while the recording is finished, or green "Saved".
fn status_line(
    ui: &mut egui::Ui,
    phase: &RecPhaseView,
    short_names: bool,
    lang: Lang,
    theme: &Theme,
) {
    match phase {
        RecPhaseView::Idle => {}
        RecPhaseView::Starting => {
            ui.label(RichText::new(i18n::t(lang, T::WidgetStarting)).color(theme.busy));
        }
        RecPhaseView::Recording { since, device_name } => {
            dot(ui, theme.recording);
            let time = i18n::format_duration(since.elapsed().as_secs());
            ui.label(
                RichText::new(format!("{} {time}", i18n::t(lang, T::WidgetRec)))
                    .color(theme.recording)
                    .strong(),
            );
            // One line, cut with an ellipsis: a long name must not push the buttons out.
            let name = mic_list::display_name(device_name, short_names);
            ui.add(egui::Label::new(RichText::new(name).color(theme.muted_text)).truncate())
                .on_hover_text(device_name.as_str());
        }
        RecPhaseView::Finishing => {
            dot(ui, theme.busy);
            ui.label(RichText::new(i18n::t(lang, T::WidgetRec)).color(theme.busy));
        }
        RecPhaseView::Saved => {
            ui.label(RichText::new(i18n::t(lang, T::WidgetSaved)).color(theme.success));
        }
    }
}

/// The "●": painted, because the default font may lack the glyph.
fn dot(ui: &mut egui::Ui, color: egui::Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(DOT_CELL), Sense::hover());
    ui.painter().circle_filled(rect.center(), DOT_RADIUS, color);
}

#[cfg(test)]
mod tests {
    use super::*;
    use scribehook_core::settings::ThemeId;
    use std::time::Instant;

    /// Lays `phase` out in a widget-sized window; the rects of the two buttons.
    fn button_rects(phase: &RecPhaseView, lang: Lang) -> [egui::Rect; 2] {
        let ctx = egui::Context::default();
        let theme = Theme::of(ThemeId::DefaultDark);
        theme.apply(&ctx);
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, SIZE.into())),
            ..Default::default()
        };
        let mut rects = None;
        // Two passes: egui settles sizes on the second.
        for _ in 0..2 {
            let mut out = ctx.run_ui(input.clone(), |ui| {
                rects = layout(ui, phase, false, lang, &theme).1;
            });
            out.textures_delta.clear();
        }
        rects.expect("an active phase shows the buttons")
    }

    #[test]
    fn buttons_fit_with_a_long_microphone_name() {
        let window = egui::Rect::from_min_size(egui::Pos2::ZERO, SIZE.into());
        for name in [
            "USB mic",
            "Microphone Array (2- USB Audio Device with a very long name)",
        ] {
            let phase = RecPhaseView::Recording {
                since: Instant::now(),
                device_name: name.into(),
            };
            for lang in [Lang::En, Lang::Pl] {
                for r in button_rects(&phase, lang) {
                    assert!(window.contains_rect(r), "{lang:?} {name}: button at {r:?}");
                }
            }
        }
    }
}
