//! The recording widget: status line and the two buttons. Drawn by egui; its window is
//! shown, hidden and kept from taking focus by `win::widget`.

use std::time::Duration;

use eframe::egui::{self, Align, Layout, RichText, Sense, Vec2};

use crate::controller::Input;
use crate::i18n::{self, Lang, T};
use crate::runtime::snapshot::RecPhaseView;
use crate::theme::Theme;
use crate::win::widget as win_widget;

/// The widget's window title: internal, used to find its HWND (never shown: no caption).
pub const TITLE: &str = "ScribeHook widget";
/// Logical size of the widget window.
pub const SIZE: [f32; 2] = [254.0, 80.0];
/// How often the timer redraws while recording.
pub const TICK: Duration = Duration::from_millis(250);

/// Draws the widget for `phase`; returns the input a button asks for.
pub fn draw(ui: &mut egui::Ui, phase: &RecPhaseView, lang: Lang, theme: &Theme) -> Option<Input> {
    let rect = ui.max_rect();
    ui.painter().rect_filled(rect, 6.0, theme.surface);
    let mut action = None;
    let mut over_button = false;
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.add_space(10.0);
        status_line(ui, phase, lang, theme);
    });
    if matches!(
        phase,
        RecPhaseView::Starting | RecPhaseView::Recording { .. }
    ) {
        ui.add_space(4.0);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.add_space(10.0);
            let stop = ui.button(i18n::t(lang, T::WidgetStopSend));
            let discard = ui.button(i18n::t(lang, T::WidgetDiscard));
            over_button = stop.hovered() || discard.hovered();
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
    if matches!(phase, RecPhaseView::Recording { .. }) {
        ui.ctx().request_repaint_after(TICK);
    }
    action
}

fn status_line(ui: &mut egui::Ui, phase: &RecPhaseView, lang: Lang, theme: &Theme) {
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
            ui.label(RichText::new(device_name).color(theme.muted_text));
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
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(12.0), Sense::hover());
    ui.painter().circle_filled(rect.center(), 5.0, color);
}
