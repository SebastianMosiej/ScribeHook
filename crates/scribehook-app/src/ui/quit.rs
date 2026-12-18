//! The question before quitting (§6.6): asked only when quitting would interrupt
//! something the user may care about. Nothing is lost either way (a recording is kept
//! and queued, the queue resumes at the next start), so it is a question, not a warning.

use eframe::egui;

use crate::i18n::{self, ConfirmAction, Lang};
use crate::ui::widgets;

/// The most width the question takes.
const MAX_WIDTH: f32 = 380.0;

/// What quitting now would interrupt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QuitAsk {
    /// Recordings waiting to be sent.
    pub pending: usize,
    /// A recording is being made.
    pub recording: bool,
    /// The settings window has unsaved changes.
    pub unsaved: bool,
}

/// The question to ask before quitting; `None`: quit at once.
pub fn ask(pending: usize, recording: bool, unsaved: bool) -> Option<QuitAsk> {
    (pending > 0 || recording || unsaved).then_some(QuitAsk {
        pending,
        recording,
        unsaved,
    })
}

/// Draws the question over the main window: `Some(true)` quits, `Some(false)` stays
/// (No, Esc or a click beside it).
pub fn draw(ui: &mut egui::Ui, ask: QuitAsk, lang: Lang) -> Option<bool> {
    let text = i18n::confirm_text(
        lang,
        ConfirmAction::QuitWithWork {
            pending: ask.pending,
            recording: ask.recording,
            unsaved: ask.unsaved,
        },
    );
    let modal = egui::Modal::new(egui::Id::unique("scribehook-quit")).show(ui.ctx(), |ui| {
        ui.set_max_width(MAX_WIDTH);
        widgets::confirm(ui, &text, lang)
    });
    if modal.should_close() {
        return Some(false);
    }
    modal.inner
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quit_asks_only_with_work_or_unsaved_changes() {
        assert_eq!(ask(0, false, false), None);
        for (pending, recording, unsaved) in [(2, false, false), (0, true, false), (0, false, true)]
        {
            assert_eq!(
                ask(pending, recording, unsaved),
                Some(QuitAsk {
                    pending,
                    recording,
                    unsaved
                })
            );
        }
    }
}
