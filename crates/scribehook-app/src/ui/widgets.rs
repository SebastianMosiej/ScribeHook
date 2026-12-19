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

/// No and Yes drawn in place of the button that asked, with `question` as the hover text
/// of both: `Some(true)` for Yes, `Some(false)` for No, Escape or a click anywhere else,
/// `None` while open. The caller draws them where that button was, so the row keeps its
/// place. No comes first: it takes the spot of the button that asked, so a double-click
/// on that button lands on No, never on Yes.
pub fn confirm_in_place(ui: &mut egui::Ui, question: &str, lang: Lang) -> Option<bool> {
    let no = ui.button(i18n::t(lang, T::No)).on_hover_text(question);
    let yes = ui.button(i18n::t(lang, T::Yes)).on_hover_text(question);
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

    /// Points inside the two buttons.
    struct Spots {
        /// The first button (No), where the button that asked was.
        first: egui::Pos2,
        /// Yes, the second.
        yes: egui::Pos2,
    }

    /// One pass with `events`: the answer, and where the buttons are.
    fn pass(ctx: &egui::Context, events: Vec<egui::Event>) -> (Option<bool>, Spots) {
        let mut answer = None;
        let mut spots = Spots {
            first: egui::Pos2::ZERO,
            yes: egui::Pos2::ZERO,
        };
        let input = egui::RawInput { events, ..screen() };
        let mut out = ctx.run_ui(input, |ui| {
            ui.horizontal(|ui| {
                let half = egui::vec2(0.0, ui.spacing().interact_size.y / 2.0);
                spots.first = ui.next_widget_position() + half + egui::vec2(6.0, 0.0);
                answer = confirm_in_place(ui, "Delete it?", Lang::En);
                // Just left of the gap after Yes.
                let gap = ui.spacing().item_spacing.x;
                spots.yes = ui.next_widget_position() + half - egui::vec2(gap + 6.0, 0.0);
            });
        });
        out.textures_delta.clear();
        (answer, spots)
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
    fn a_second_click_where_the_asking_button_was_answers_no() {
        let ctx = egui::Context::default();
        let (_, spots) = pass(&ctx, Vec::new());
        assert_eq!(click_at(&ctx, spots.first), Some(false));
    }
}
