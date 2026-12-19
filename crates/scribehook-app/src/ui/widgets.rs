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

/// "Delete?", No and Yes drawn in place of the Delete button that asked, with the full
/// `question` as the hover text of all three: `Some(true)` for Yes, `Some(false)` for No,
/// Escape or a click anywhere else, `None` while open. The caller draws them where that
/// button was, so the row keeps its place. "Delete?" comes first and takes that button's
/// spot, so the second click of a double-click lands on it and leaves the question open;
/// it never lands on Yes.
pub fn confirm_in_place(ui: &mut egui::Ui, question: &str, lang: Lang) -> Option<bool> {
    ConfirmRow::draw(ui, question, lang).answer(ui)
}

/// The widgets of an in-place confirmation.
struct ConfirmRow {
    /// "Delete?".
    label: egui::Response,
    no: egui::Response,
    yes: egui::Response,
}

impl ConfirmRow {
    fn draw(ui: &mut egui::Ui, question: &str, lang: Lang) -> Self {
        Self {
            label: ui
                .label(i18n::t(lang, T::DeleteQuestion))
                .on_hover_text(question),
            no: ui.button(i18n::t(lang, T::No)).on_hover_text(question),
            yes: ui.button(i18n::t(lang, T::Yes)).on_hover_text(question),
        }
    }

    /// The answer given in this pass, if any.
    fn answer(&self, ui: &egui::Ui) -> Option<bool> {
        if self.yes.clicked() {
            return Some(true);
        }
        let escape = ui.input(|i| i.key_pressed(egui::Key::Escape));
        let on_row = [&self.label, &self.no, &self.yes]
            .iter()
            .any(|r| r.contains_pointer());
        let elsewhere = ui.input(|i| i.pointer.any_click()) && !on_row;
        (self.no.clicked() || escape || elsewhere).then_some(false)
    }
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

    /// Where the parts of the question are.
    struct Spots {
        /// "Delete?", in the spot of the button that asked.
        label: egui::Pos2,
        no: egui::Pos2,
        yes: egui::Pos2,
    }

    /// One pass with `events`: the answer, and where the parts are.
    fn pass(ctx: &egui::Context, events: Vec<egui::Event>) -> (Option<bool>, Spots) {
        let mut answer = None;
        let mut spots = None;
        let input = egui::RawInput { events, ..screen() };
        let mut out = ctx.run_ui(input, |ui| {
            ui.horizontal(|ui| {
                let row = ConfirmRow::draw(ui, "Delete it?", Lang::En);
                answer = row.answer(ui);
                spots = Some(Spots {
                    // Its left end: where a Delete button that asked was clicked.
                    label: row.label.rect.left_center() + egui::vec2(4.0, 0.0),
                    no: row.no.rect.center(),
                    yes: row.yes.rect.center(),
                });
            });
        });
        out.textures_delta.clear();
        (answer, spots.expect("drawn"))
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
    fn pressing_escape_answers_no() {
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
    fn the_question_stays_open_until_answered() {
        let ctx = egui::Context::default();
        pass(&ctx, Vec::new());
        assert_eq!(pass(&ctx, Vec::new()).0, None);
    }

    #[test]
    fn a_click_elsewhere_answers_no() {
        let ctx = egui::Context::default();
        pass(&ctx, Vec::new());
        assert_eq!(click_at(&ctx, egui::pos2(350.0, 250.0)), Some(false));
    }

    #[test]
    fn a_click_on_yes_answers_yes() {
        let ctx = egui::Context::default();
        let (_, spots) = pass(&ctx, Vec::new());
        assert_eq!(click_at(&ctx, spots.yes), Some(true));
    }

    #[test]
    fn a_click_on_no_answers_no() {
        let ctx = egui::Context::default();
        let (_, spots) = pass(&ctx, Vec::new());
        assert_eq!(click_at(&ctx, spots.no), Some(false));
    }

    #[test]
    fn a_second_click_where_the_asking_button_was_keeps_the_question_open() {
        let ctx = egui::Context::default();
        let (_, spots) = pass(&ctx, Vec::new());
        assert_eq!(click_at(&ctx, spots.label), None);
    }

    #[test]
    fn the_question_is_shown_left_of_no_and_yes() {
        let ctx = egui::Context::default();
        let (_, spots) = pass(&ctx, Vec::new());
        assert!(spots.label.x < spots.no.x && spots.no.x < spots.yes.x);
    }
}
