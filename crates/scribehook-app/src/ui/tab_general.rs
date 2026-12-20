//! The General tab (§6.6, §6.8b, §10.1): UI language, theme, the shortcut (pressed or
//! typed), the window and startup flags, notifications, the failed-job reminder, `source`
//! and About.

use eframe::egui;
use scribehook_core::settings::{ThemeChoice, ThemeId, UiLanguage};

use crate::hotkey;
use crate::i18n::{self, Lang, T};
use crate::theme::{Theme, palettes};
use crate::ui::draft::Draft;
use crate::ui::widgets::SECTION_GAP;

/// `choice` switched to following Windows (`follow`) or to one fixed theme. A fixed
/// theme becomes the pick for its own mode (the other starts from the built-in theme);
/// following becomes its light-mode pick.
fn with_mode(choice: ThemeChoice, follow: bool) -> ThemeChoice {
    match (choice, follow) {
        (ThemeChoice::Fixed { theme }, true) if theme.is_dark() => ThemeChoice::FollowSystem {
            light: ThemeId::DefaultLight,
            dark: theme,
        },
        (ThemeChoice::Fixed { theme }, true) => ThemeChoice::FollowSystem {
            light: theme,
            dark: ThemeId::DefaultDark,
        },
        (ThemeChoice::FollowSystem { light, .. }, false) => ThemeChoice::Fixed { theme: light },
        (same, _) => same,
    }
}

/// A list of every theme (light ones first), by its proper name.
fn theme_picker(ui: &mut egui::Ui, id: &str, value: &mut ThemeId) {
    egui::ComboBox::from_id_salt(id)
        .selected_text(palettes::name(*value))
        .show_ui(ui, |ui| {
            for theme in ThemeId::ALL {
                ui.selectable_value(value, theme, palettes::name(theme));
            }
        });
}

/// The longest reminder delay the field offers, in days.
const MAX_REMINDER_DAYS: u32 = 365;

/// The tab's state: whether the next key press becomes the shortcut.
#[derive(Default)]
pub struct GeneralTab {
    /// Waiting for the user to press the new combination.
    capturing: bool,
}

impl GeneralTab {
    /// The tab was left (or the window hidden): a capture in progress is given up.
    pub fn leave(&mut self) {
        self.capturing = false;
    }

    /// Draws the tab; edits go to `draft`.
    pub fn draw(&mut self, ui: &mut egui::Ui, draft: &mut Draft, lang: Lang, theme: &Theme) {
        let s = &mut draft.settings;
        egui::Grid::new("general_fields")
            .num_columns(2)
            .show(ui, |ui| {
                ui.label(i18n::t(lang, T::UiLanguageLabel));
                ui.horizontal(|ui| {
                    let choices = Lang::ALL
                        .into_iter()
                        .map(|l| (UiLanguage::tag(l.tag()), l.name()))
                        .chain([(UiLanguage::system(), T::LanguageSystem)]);
                    for (choice, name) in choices {
                        ui.radio_value(&mut s.ui_language, choice, i18n::t(lang, name));
                    }
                });
                ui.end_row();

                ui.label(i18n::t(lang, T::ThemeLabel));
                ui.vertical(|ui| {
                    let follow = matches!(s.theme, ThemeChoice::FollowSystem { .. });
                    ui.horizontal(|ui| {
                        if ui
                            .radio(follow, i18n::t(lang, T::ThemeFollowSystem))
                            .clicked()
                        {
                            s.theme = with_mode(s.theme, true);
                        }
                        if ui.radio(!follow, i18n::t(lang, T::ThemeFixed)).clicked() {
                            s.theme = with_mode(s.theme, false);
                        }
                    });
                    match &mut s.theme {
                        ThemeChoice::FollowSystem { light, dark } => {
                            ui.horizontal(|ui| {
                                ui.label(i18n::t(lang, T::ThemeForLight));
                                theme_picker(ui, "theme_light", light);
                            });
                            ui.horizontal(|ui| {
                                ui.label(i18n::t(lang, T::ThemeForDark));
                                theme_picker(ui, "theme_dark", dark);
                            });
                        }
                        ThemeChoice::Fixed { theme } => theme_picker(ui, "theme_fixed", theme),
                    }
                });
                ui.end_row();

                ui.label(i18n::t(lang, T::HotkeyLabel));
                ui.vertical(|ui| {
                    ui.horizontal(|ui| {
                        ui.add_enabled(!self.capturing, egui::TextEdit::singleline(&mut s.hotkey));
                        let record = egui::Button::new(i18n::t(lang, T::Change));
                        if ui.add_enabled(!self.capturing, record).clicked() {
                            self.capturing = true;
                        }
                    });
                    if self.capturing {
                        ui.colored_label(theme.warning, i18n::t(lang, T::HotkeyPress));
                        if let Some(captured) = self.capture(ui) {
                            s.hotkey = captured;
                        }
                    } else {
                        match hotkey::parse(&s.hotkey) {
                            Err(issue) => {
                                ui.colored_label(theme.error, i18n::hotkey_issue(lang, issue));
                            }
                            Ok(h) => {
                                if let Some(c) = hotkey::altgr_char(&h) {
                                    ui.colored_label(theme.warning, i18n::hotkey_types(lang, c));
                                }
                            }
                        }
                    }
                    ui.label(
                        egui::RichText::new(i18n::t(lang, T::HotkeyHint)).color(theme.muted_text),
                    );
                });
                ui.end_row();

                ui.label(i18n::t(lang, T::FailedReminder));
                ui.add(
                    egui::DragValue::new(&mut s.failed_reminder_days).range(1..=MAX_REMINDER_DAYS),
                );
                ui.end_row();

                ui.label(i18n::t(lang, T::GiveUpAfter));
                ui.add(
                    egui::DragValue::new(&mut s.give_up_after_hours)
                        .range(scribehook_core::retry::GIVE_UP_HOURS_RANGE),
                );
                ui.end_row();

                ui.label(i18n::t(lang, T::SourceLabel));
                ui.vertical(|ui| {
                    ui.text_edit_singleline(&mut s.source);
                    ui.label(
                        egui::RichText::new(i18n::t(lang, T::SourceHint)).color(theme.muted_text),
                    );
                });
                ui.end_row();
            });

        ui.add_space(SECTION_GAP);
        ui.separator();
        ui.checkbox(&mut s.autostart, i18n::t(lang, T::Autostart));
        ui.checkbox(&mut s.start_minimized, i18n::t(lang, T::StartMinimized));
        ui.checkbox(&mut s.close_to_tray, i18n::t(lang, T::CloseToTray));
        ui.checkbox(&mut s.notify_on_success, i18n::t(lang, T::NotifyOnSuccess));
        ui.checkbox(&mut s.notify_on_start, i18n::t(lang, T::NotifyOnStart));

        ui.add_space(SECTION_GAP);
        ui.separator();
        ui.strong(i18n::t(lang, T::AboutHeading));
        ui.label(format!(
            "ScribeHook {} {}",
            i18n::t(lang, T::Version),
            env!("CARGO_PKG_VERSION")
        ));
    }

    /// Takes this frame's key presses: Esc stops capturing, a usable combination ends it
    /// and is returned; anything else is ignored. Keeps repainting while it waits.
    fn capture(&mut self, ui: &egui::Ui) -> Option<String> {
        let presses: Vec<(egui::Key, egui::Modifiers)> = ui.input(|i| {
            i.events
                .iter()
                .filter_map(|e| match e {
                    egui::Event::Key {
                        key,
                        pressed: true,
                        modifiers,
                        ..
                    } => Some((*key, *modifiers)),
                    _ => None,
                })
                .collect()
        });
        for (key, modifiers) in presses {
            if key == egui::Key::Escape {
                self.capturing = false;
                return None;
            }
            if let Some(text) = captured(modifiers, key) {
                self.capturing = false;
                return Some(text);
            }
        }
        None
    }
}

/// The shortcut text for `key` pressed with `modifiers`, if [`hotkey::parse`] accepts it
/// (in its canonical form). The Win key is not reported by egui: such shortcuts are typed.
fn captured(modifiers: egui::Modifiers, key: egui::Key) -> Option<String> {
    let mut parts: Vec<&str> = [
        (modifiers.ctrl, "Ctrl"),
        (modifiers.alt, "Alt"),
        (modifiers.shift, "Shift"),
    ]
    .into_iter()
    .filter_map(|(held, name)| held.then_some(name))
    .collect();
    parts.push(key.name());
    let parsed = hotkey::parse(&parts.join("+")).ok()?;
    Some(hotkey::format(&parsed))
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Key, Modifiers};

    #[test]
    fn theme_picker_labels_in_both_languages() {
        let keys = [
            T::ThemeLabel,
            T::ThemeFollowSystem,
            T::ThemeFixed,
            T::ThemeForLight,
            T::ThemeForDark,
        ];
        for k in keys {
            let (en, pl) = (i18n::t(Lang::En, k), i18n::t(Lang::Pl, k));
            assert!(!en.is_empty() && !pl.is_empty(), "{k:?}");
            assert_ne!(en, pl, "{k:?} is not translated");
        }
    }

    #[test]
    fn switching_the_mode_keeps_the_picked_themes() {
        let follow = ThemeChoice::FollowSystem {
            light: ThemeId::GruvboxLight,
            dark: ThemeId::NordPolarNight,
        };
        let fixed = with_mode(follow, false);
        assert_eq!(
            fixed,
            ThemeChoice::Fixed {
                theme: ThemeId::GruvboxLight
            }
        );
        let back = with_mode(fixed, true);
        assert_eq!(
            back,
            ThemeChoice::FollowSystem {
                light: ThemeId::GruvboxLight,
                dark: ThemeId::DefaultDark
            }
        );
        let dark_fixed = ThemeChoice::Fixed {
            theme: ThemeId::TokyoNightNight,
        };
        assert_eq!(
            with_mode(dark_fixed, true),
            ThemeChoice::FollowSystem {
                light: ThemeId::DefaultLight,
                dark: ThemeId::TokyoNightNight
            }
        );
        assert_eq!(with_mode(follow, true), follow, "already following");
    }

    #[test]
    fn a_pressed_combination_becomes_the_shortcut_text() {
        let ctrl_alt = Modifiers::CTRL | Modifiers::ALT;
        assert_eq!(captured(ctrl_alt, Key::R).as_deref(), Some("Ctrl+Alt+R"));
        assert_eq!(
            captured(Modifiers::CTRL | Modifiers::SHIFT, Key::Num5).as_deref(),
            Some("Ctrl+Shift+5")
        );
        assert_eq!(captured(Modifiers::ALT, Key::F9).as_deref(), Some("Alt+F9"));
        assert_eq!(captured(Modifiers::NONE, Key::F13).as_deref(), Some("F13"));
    }

    #[test]
    fn a_combination_the_shortcut_cannot_use_is_ignored() {
        assert_eq!(captured(Modifiers::SHIFT, Key::A), None, "Shift alone");
        assert_eq!(captured(Modifiers::NONE, Key::R), None, "no modifier");
        assert_eq!(
            captured(Modifiers::CTRL, Key::Space),
            None,
            "not a shortcut key"
        );
    }
}
