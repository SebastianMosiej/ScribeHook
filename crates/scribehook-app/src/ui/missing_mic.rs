//! The missing-microphone window (§6.1): no preferred microphone is connected, so the
//! hotkey did not record. Lists the connected microphones with their groups and leads to
//! the Microphones tab.

use eframe::egui;
use scribehook_core::audio::DeviceInfo;
use scribehook_core::settings::MicGroup;

use crate::i18n::{self, Lang, T};
use crate::theme::Theme;
use crate::ui::mic_list;
use crate::ui::widgets::SECTION_GAP;

/// Logical size of the window.
pub const SIZE: [f32; 2] = [460.0, 340.0];

/// The most height the list of microphones takes before it scrolls.
const LIST_HEIGHT: f32 = 110.0;

/// What the window shows: the connected microphones with their groups, and one that
/// has the name of a preferred microphone, offered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MissingMic {
    pub connected: Vec<(DeviceInfo, MicGroup)>,
    pub same_name: Option<DeviceInfo>,
}

/// What the user chose.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MissingMicAction {
    /// Open the Microphones tab (and close this window).
    OpenSettings,
    /// The offered device is the preferred microphone: make it Preferred in the settings
    /// draft and open the Microphones tab to save it.
    MakePreferred(DeviceInfo),
    /// Close the window (Close, Esc or the title bar).
    Close,
}

/// Draws the window for `mic` (`short_names`: device names only).
pub fn draw(
    ui: &mut egui::Ui,
    mic: &MissingMic,
    short_names: bool,
    lang: Lang,
    theme: &Theme,
) -> Option<MissingMicAction> {
    let mut action = None;
    egui::CentralPanel::default().show(ui, |ui| {
        ui.label(i18n::t(lang, T::MissingMicBody));
        ui.add_space(SECTION_GAP);
        if let Some(d) = &mic.same_name {
            ui.label(i18n::same_name_offer(
                lang,
                mic_list::display_name(&d.name, short_names),
            ));
            if ui.button(i18n::t(lang, T::MakePreferred)).clicked() {
                action = Some(MissingMicAction::MakePreferred(d.clone()));
            }
            ui.add_space(SECTION_GAP);
        }
        ui.strong(i18n::t(lang, T::ConnectedMicrophones));
        let connected = &mic.connected;
        if connected.is_empty() {
            ui.label(egui::RichText::new(i18n::t(lang, T::NoMicrophones)).color(theme.muted_text));
        }
        // Scrolls, so the buttons below stay in the fixed-size window.
        egui::ScrollArea::vertical()
            .max_height(LIST_HEIGHT)
            .show(ui, |ui| {
                for (device, group) in connected {
                    ui.label(format!(
                        "{} ({})",
                        mic_list::display_name(&device.name, short_names),
                        i18n::mic_group(lang, *group)
                    ));
                }
            });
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
