//! Small pieces several tabs draw the same way.

use eframe::egui;
use scribehook_core::settings::MainTab;
use scribehook_core::validate::{Problem, Severity};

use crate::i18n::{self, Lang, T};
use crate::theme::Theme;
use crate::ui::main_window::problem_tab;

/// Space between the sections of a tab.
pub const SECTION_GAP: f32 = 8.0;

/// The problems fixed on `tab`, one line each, colored by severity (the banner lists them
/// all; a tab repeats its own next to the fields).
pub fn tab_problems(
    ui: &mut egui::Ui,
    problems: &[Problem],
    tab: MainTab,
    lang: Lang,
    theme: &Theme,
) {
    for p in problems.iter().filter(|p| problem_tab(p) == tab) {
        let color = theme.problem_color(p.severity() == Severity::Error);
        ui.colored_label(color, i18n::problem(lang, p));
    }
}

/// `question` with Yes and No buttons: `Some(true)` for Yes, `Some(false)` for No, `None`
/// while unanswered.
pub fn confirm(ui: &mut egui::Ui, question: &str, lang: Lang) -> Option<bool> {
    ui.label(question);
    ui.horizontal(|ui| {
        if ui.button(i18n::t(lang, T::Yes)).clicked() {
            Some(true)
        } else if ui.button(i18n::t(lang, T::No)).clicked() {
            Some(false)
        } else {
            None
        }
    })
    .inner
}

/// Yes and No drawn in place of the button that asked, with `question` as the hover text
/// of both: `Some(true)` for Yes, `Some(false)` for No, Escape or a click anywhere else,
/// `None` while open. The caller draws them where that button was, so the row keeps its
/// place.
pub fn confirm_in_place(ui: &mut egui::Ui, question: &str, lang: Lang) -> Option<bool> {
    let yes = ui.button(i18n::t(lang, T::Yes)).on_hover_text(question);
    let no = ui.button(i18n::t(lang, T::No)).on_hover_text(question);
    if yes.clicked() {
        return Some(true);
    }
    let escape = ui.input(|i| i.key_pressed(egui::Key::Escape));
    let elsewhere =
        ui.input(|i| i.pointer.any_click()) && !yes.contains_pointer() && !no.contains_pointer();
    (no.clicked() || escape || elsewhere).then_some(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen() -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(400.0, 300.0),
            )),
            ..Default::default()
        }
    }

    /// One pass with `events`: the answer, and a point inside Yes (the first button,
    /// drawn where the row's next widget goes).
    fn pass(ctx: &egui::Context, events: Vec<egui::Event>) -> (Option<bool>, egui::Pos2) {
        let mut answer = None;
        let mut yes = egui::Pos2::ZERO;
        let input = egui::RawInput { events, ..screen() };
        let mut out = ctx.run_ui(input, |ui| {
            ui.horizontal(|ui| {
                let half = ui.spacing().interact_size.y / 2.0;
                yes = ui.next_widget_position() + egui::vec2(6.0, half);
                answer = confirm_in_place(ui, "Delete it?", Lang::En);
            });
        });
        out.textures_delta.clear();
        (answer, yes)
    }

    fn click_at(ctx: &egui::Context, pos: egui::Pos2) -> Option<bool> {
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::default(),
        };
        pass(ctx, vec![egui::Event::PointerMoved(pos), button(true)]);
        pass(ctx, vec![button(false)]).0
    }

    #[test]
    fn escape_answers_no() {
        let ctx = egui::Context::default();
        pass(&ctx, Vec::new());
        let escape = egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::default(),
        };
        assert_eq!(pass(&ctx, vec![escape]).0, Some(false));
    }

    #[test]
    fn a_click_elsewhere_answers_no_and_a_click_on_yes_answers_yes() {
        let ctx = egui::Context::default();
        let (answer, yes) = pass(&ctx, Vec::new());
        assert_eq!(answer, None, "open until answered");
        assert_eq!(click_at(&ctx, egui::pos2(350.0, 250.0)), Some(false));
        assert_eq!(click_at(&ctx, yes), Some(true));
    }
}
