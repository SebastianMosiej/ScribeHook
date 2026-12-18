//! The missing-microphone window (§6.1): no preferred microphone is connected, so the
//! hotkey did not record. Lists the connected microphones with their groups and leads to
//! the Microphones tab.

use eframe::egui;
use scribehook_core::audio::DeviceInfo;
use scribehook_core::settings::MicGroup;

use crate::i18n::{self, Lang, T};
use crate::theme::Theme;
use crate::ui::widgets::SECTION_GAP;

/// The window's fixed internal title (to find its handle); the caption the user reads is
/// drawn in the window, translated.
pub const TITLE: &str = "ScribeHook - missing microphone";
/// Logical size of the window.
pub const SIZE: [f32; 2] = [440.0, 280.0];

/// What the user chose.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MissingMicAction {
    /// Open the Microphones tab (and close this window).
    OpenSettings,
    /// Close the window (Close, Esc or the title bar).
    Close,
}

/// Draws the window for the `connected` microphones.
pub fn draw(
    ui: &mut egui::Ui,
    connected: &[(DeviceInfo, MicGroup)],
    lang: Lang,
    theme: &Theme,
) -> Option<MissingMicAction> {
    let mut action = None;
    egui::CentralPanel::default().show(ui, |ui| {
        ui.heading(i18n::t(lang, T::MissingMicTitle));
        ui.label(i18n::t(lang, T::MissingMicBody));
        ui.add_space(SECTION_GAP);
        ui.strong(i18n::t(lang, T::ConnectedMicrophones));
        if connected.is_empty() {
            ui.label(egui::RichText::new(i18n::t(lang, T::NoMicrophones)).color(theme.muted_text));
        }
        for (device, group) in connected {
            ui.label(format!(
                "{} ({})",
                device.name,
                i18n::mic_group(lang, *group)
            ));
        }
        ui.add_space(SECTION_GAP);
        ui.horizontal(|ui| {
            if ui.button(i18n::t(lang, T::MicrophoneSettings)).clicked() {
                action = Some(MissingMicAction::OpenSettings);
            }
            if ui.button(i18n::t(lang, T::Close)).clicked() {
                action = Some(MissingMicAction::Close);
            }
        });
    });
    let closing = ui.input(|i| i.key_pressed(egui::Key::Escape) || i.viewport().close_requested());
    action.or(closing.then_some(MissingMicAction::Close))
}
