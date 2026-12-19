//! The Microphones tab (§6.4): groups, priority order and a live level per connected
//! device. Levels are measured only while the tab is seen and no recording is running.

use std::collections::HashMap;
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
/// Space above a group's heading.
const GROUP_GAP: f32 = 6.0;
/// Name of the thread that closes a stopped monitor's devices.
const STOP_THREAD: &str = "level-stop";

/// An edit asked for by a row's button: the endpoint id and what to do with it.
enum RowAction {
    Group(String, MicGroup),
    Up(String),
    Down(String),
}

/// The tab's state.
#[derive(Default)]
pub struct MicsTab {
    /// The running monitor and the device ids it measures (sorted, unique).
    monitor: Option<(Vec<String>, LevelMonitor)>,
}

impl MicsTab {
    /// Stops measuring levels (the tab or the window is hidden, or a recording started).
    pub fn stop(&mut self) {
        if let Some((_, m)) = self.monitor.take() {
            retire(m);
        }
    }

    /// Measures `ids`, restarting the monitor when the device set changed (its device
    /// list is fixed at start). The same devices listed in another order are no change.
    fn monitor(&mut self, mut ids: Vec<String>) -> &LevelMonitor {
        ids.sort();
        ids.dedup();
        if self
            .monitor
            .as_ref()
            .is_none_or(|(watched, _)| *watched != ids)
        {
            self.stop();
            self.monitor = Some((ids.clone(), LevelMonitor::start(ids)));
        }
        &self.monitor.as_ref().expect("started above").1
    }

    /// Draws the tab for the connected `devices`; edits go to `draft`. Levels are
    /// measured only when `measure` is set.
    pub fn draw(
        &mut self,
        ui: &mut egui::Ui,
        draft: &mut Draft,
        devices: &[DeviceInfo],
        measure: bool,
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
        let levels = if measure {
            ui.ctx().request_repaint_after(LEVEL_REFRESH);
            self.monitor(devices.iter().map(|d| d.id.clone()).collect())
                .levels()
        } else {
            self.stop();
            HashMap::new()
        };

        ui.label(RichText::new(i18n::t(lang, T::MicsHint)).color(theme.muted_text));
        ui.checkbox(
            &mut draft.settings.short_device_names,
            i18n::t(lang, T::ShortDeviceNames),
        );
        let short = draft.settings.short_device_names;
        let mut action = None;
        let mut group = None;
        for mut row in mic_list::rows(&draft.settings.microphones, devices) {
            row.level_dbfs = levels.get(&row.id).copied().flatten();
            if group != Some(row.group) {
                group = Some(row.group);
                ui.add_space(GROUP_GAP);
                ui.strong(i18n::mic_group(lang, row.group));
            }
            ui.horizontal(|ui| {
                draw_row(ui, &row, short, lang, theme, &mut action);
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

/// One device: name (`short`: its device part only), level or "not connected", and the
/// buttons of its group.
fn draw_row(
    ui: &mut egui::Ui,
    row: &MicRow,
    short: bool,
    lang: Lang,
    theme: &Theme,
    action: &mut Option<RowAction>,
) {
    let name = if row.name.is_empty() {
        i18n::t(lang, T::UnnamedDevice)
    } else {
        mic_list::display_name(&row.name, short)
    };
    if row.connected {
        ui.label(name);
        // No level yet means the device is still opening: an empty bar, not an error.
        // The bar runs linearly from LEVEL_FLOOR_DBFS (empty) to 0 dBFS (full).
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

/// Drops a stopped monitor on its own thread: closing its devices waits for the capture
/// thread, which a slow device could hold for long, and the UI thread must not wait.
fn retire(m: LevelMonitor) {
    if let Err(e) = std::thread::Builder::new()
        .name(STOP_THREAD.into())
        .spawn(move || drop(m))
    {
        // The monitor went down with the failed spawn's closure, on this thread.
        tracing::warn!(kind = ?e.kind(), "could not stop level monitor in the background");
    }
}
