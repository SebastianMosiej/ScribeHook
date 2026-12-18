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
