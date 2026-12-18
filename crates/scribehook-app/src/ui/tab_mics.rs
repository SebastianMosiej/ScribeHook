//! The Microphones tab (§6.4): groups, priority order and a live level per connected
//! device. Levels are measured only while the tab is shown.

use std::time::Duration;

use eframe::egui::{self, RichText};
use scribehook_core::audio::level::LevelMonitor;
use scribehook_core::audio::{DeviceInfo, merge_known};
use scribehook_core::settings::MicGroup;

use crate::i18n::{self, Lang, T};
use crate::theme::Theme;
use crate::ui::draft::Draft;
use crate::ui::mic_list::{self, MicRow};

/// How often the level bars redraw.
const LEVEL_REFRESH: Duration = Duration::from_millis(100);
/// The quietest level the bar shows; below it the bar is empty.
const LEVEL_FLOOR_DBFS: f32 = -60.0;
/// Width of a level bar.
const LEVEL_WIDTH: f32 = 120.0;

/// An edit asked for by a row's button.
enum RowAction {
    Group(String, MicGroup),
    Up(String),
    Down(String),
}

/// The tab's state: the level monitor for the devices connected when it started.
#[derive(Default)]
pub struct MicsTab {
    monitor: Option<(Vec<String>, LevelMonitor)>,
}

impl MicsTab {
    /// Stops measuring levels (the tab or the window is hidden).
    pub fn stop(&mut self) {
        self.monitor = None;
    }

    /// Measures `ids`, restarting the monitor when the device set changed (its device
    /// list is fixed at start).
    fn monitor(&mut self, ids: Vec<String>) -> &LevelMonitor {
        if self
            .monitor
            .as_ref()
            .is_none_or(|(watched, _)| *watched != ids)
        {
            self.monitor = None; // the old one closes its devices first
            self.monitor = Some((ids.clone(), LevelMonitor::start(ids)));
        }
        &self.monitor.as_ref().expect("started above").1
    }

    /// Draws the tab for the connected `devices`; edits go to `draft`.
    pub fn draw(
        &mut self,
        ui: &mut egui::Ui,
        draft: &mut Draft,
        devices: &[DeviceInfo],
        lang: Lang,
        theme: &Theme,
    ) {
        // Newly seen devices and new names are known, not edits: record them in the
        // saved and the edited settings alike.
        let mut known = draft.base().microphones.clone();
        merge_known(&mut known, devices);
        if known != draft.base().microphones {
            draft.rebase(|s| merge_known(&mut s.microphones, devices));
        }
        let levels = self
            .monitor(devices.iter().map(|d| d.id.clone()).collect())
            .levels();
        ui.ctx().request_repaint_after(LEVEL_REFRESH);

        ui.label(RichText::new(i18n::t(lang, T::MicsHint)).color(theme.muted_text));
        let mut action = None;
        let mut group = None;
        for mut row in mic_list::rows(&draft.settings.microphones, devices) {
            row.level_dbfs = levels.get(&row.id).copied().flatten();
            if group != Some(row.group) {
                group = Some(row.group);
                ui.add_space(6.0);
                ui.strong(i18n::mic_group(lang, row.group));
            }
            ui.horizontal(|ui| {
                draw_row(ui, &row, lang, theme, &mut action);
            });
        }
        let mics = &mut draft.settings.microphones;
        match action {
            Some(RowAction::Group(id, g)) => mic_list::set_group(mics, &id, g),
            Some(RowAction::Up(id)) => mic_list::move_up(mics, &id),
            Some(RowAction::Down(id)) => mic_list::move_down(mics, &id),
            None => {}
        }
    }
}

/// One device: name, level or "not connected", and the buttons of its group.
fn draw_row(
    ui: &mut egui::Ui,
    row: &MicRow,
    lang: Lang,
    theme: &Theme,
    action: &mut Option<RowAction>,
) {
    let name = if row.name.is_empty() {
        i18n::t(lang, T::UnnamedDevice)
    } else {
        &row.name
    };
    if row.connected {
        ui.label(name);
        // No level yet means the device is still opening: an empty bar, not an error.
        let fill = row.level_dbfs.map_or(0.0, |db| {
            ((db - LEVEL_FLOOR_DBFS) / -LEVEL_FLOOR_DBFS).clamp(0.0, 1.0)
        });
        ui.add(
            egui::ProgressBar::new(fill)
                .desired_width(LEVEL_WIDTH)
                .fill(theme.success),
        );
    } else {
        ui.label(RichText::new(name).color(theme.muted_text));
        ui.label(RichText::new(i18n::t(lang, T::MicDisconnected)).color(theme.muted_text));
    }
    let mut button = |key, a: RowAction| {
        if ui.small_button(i18n::t(lang, key)).clicked() {
            *action = Some(a);
        }
    };
    let id = || row.id.clone();
    match row.group {
        MicGroup::Preferred => {
            button(T::MoveUp, RowAction::Up(id()));
            button(T::MoveDown, RowAction::Down(id()));
            button(T::MicMakeNeutral, RowAction::Group(id(), MicGroup::Neutral));
            button(T::MicBlock, RowAction::Group(id(), MicGroup::Blocked));
        }
        MicGroup::Neutral => {
            button(T::MicPrefer, RowAction::Group(id(), MicGroup::Preferred));
            button(T::MicBlock, RowAction::Group(id(), MicGroup::Blocked));
        }
        MicGroup::Blocked => button(T::MicUnblock, RowAction::Group(id(), MicGroup::Neutral)),
    }
}
