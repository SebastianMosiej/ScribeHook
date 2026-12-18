//! The "not enough free space" window (§6.8a): a recording did not start because free
//! space is below the block threshold. Nothing is deleted to make room.

use eframe::egui;

use crate::i18n::{self, Lang, T};
use crate::ui::widgets::SECTION_GAP;

/// The window's fixed internal title (to find its handle); the caption the user reads is
/// drawn in the window, translated.
pub const TITLE: &str = "ScribeHook - disk space";
/// Logical size of the window.
pub const SIZE: [f32; 2] = [440.0, 200.0];

/// What the user chose.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiskBlockedAction {
    /// Open the working folder (the window stays).
    OpenFolder,
    /// Close the window (Close, Esc or the title bar).
    Close,
}

/// Draws the window: `free` bytes are left, recording needs `block`.
pub fn draw(ui: &mut egui::Ui, free: u64, block: u64, lang: Lang) -> Option<DiskBlockedAction> {
    let mut action = None;
    egui::CentralPanel::default().show(ui, |ui| {
        ui.heading(i18n::t(lang, T::DiskBlockedTitle));
        ui.label(i18n::disk_blocked(lang, free, block));
        ui.add_space(SECTION_GAP);
        ui.horizontal(|ui| {
            if ui.button(i18n::t(lang, T::OpenWorkFolder)).clicked() {
                action = Some(DiskBlockedAction::OpenFolder);
            }
            if ui.button(i18n::t(lang, T::Close)).clicked() {
                action = Some(DiskBlockedAction::Close);
            }
        });
    });
    let closing = ui.input(|i| i.key_pressed(egui::Key::Escape) || i.viewport().close_requested());
    action.or(closing.then_some(DiskBlockedAction::Close))
}
