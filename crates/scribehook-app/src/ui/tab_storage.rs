//! The Storage tab (§6.8a): the working and archive folders, the archive limits and the two
//! free-space thresholds, with the computed block value shown live.
//!
//! A new working folder is not just a setting: the queue moves there first, and the save
//! completes only after the move (the app runs it; see [`MoveState`]).

use std::path::Path;

use eframe::egui;
use scribehook_core::disk::block_threshold;
use scribehook_core::settings::{BlockMode, DiskSettings, MainTab, Settings};
use scribehook_core::validate::Problem;

use crate::i18n::{self, Lang, T};
use crate::theme::Theme;
use crate::ui::draft::Draft;
use crate::ui::main_window::MoveState;
use crate::ui::widgets;
use crate::win::{self, Hwnd};

/// Thresholds are edited in decimal megabytes, the unit the sizes are shown in.
const MB: u64 = 1_000_000;
/// The largest threshold the fields offer, in MB (1 TB).
const MAX_THRESHOLD_MB: u64 = 1_000_000;
/// The longest archive age the field offers, in days (ten years).
const MAX_ARCHIVE_DAYS: u32 = 3_650;
/// The most archive entries the field offers.
const MAX_ARCHIVE_ENTRIES: u32 = 100_000;
/// Space between sections.
const SECTION_GAP: f32 = 8.0;

/// What the tab uses besides the draft.
pub struct StorageView<'a> {
    /// The draft's problems (this tab's are shown above the fields).
    pub problems: &'a [Problem],
    /// A queue move started by the last save, if one runs or waits.
    pub moving: Option<MoveState>,
    /// The main window, as the folder picker's owner.
    pub owner: Option<Hwnd>,
    /// UI language.
    pub lang: Lang,
    /// Colors.
    pub theme: &'a Theme,
}

/// What the tab asks the window to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StorageAction {
    /// Give up a move that waits for the recording to end.
    CancelMove,
}

/// Draws the tab; edits go to `draft`.
pub fn draw(ui: &mut egui::Ui, draft: &mut Draft, view: StorageView<'_>) -> Option<StorageAction> {
    let (lang, theme) = (view.lang, view.theme);
    widgets::tab_problems(ui, view.problems, MainTab::Storage, lang, theme);
    let mut action = None;
    let s = &mut draft.settings;
    egui::Grid::new("storage_folders")
        .num_columns(2)
        .show(ui, |ui| {
            ui.label(i18n::t(lang, T::WorkFolder));
            let work = s.effective_work_dir();
            // The folder cannot change again while the queue is on its way.
            let picked = folder_row(ui, &work, view.moving.is_none(), view.owner, lang);
            if let Some(dir) = picked {
                s.work_dir = Some(dir);
            }
            ui.end_row();
            ui.label("");
            ui.checkbox(&mut s.archive.enabled, i18n::t(lang, T::ArchiveEnabled));
            ui.end_row();
            ui.label(i18n::t(lang, T::ArchiveFolder));
            let archive = s.archive.effective_dir();
            if let Some(dir) = folder_row(ui, &archive, s.archive.enabled, view.owner, lang) {
                s.archive.dir = Some(dir);
            }
            ui.end_row();
        });
    match view.moving {
        Some(MoveState::Moving) => {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(i18n::t(lang, T::MovingQueue));
            });
        }
        Some(MoveState::AfterRecording) => {
            ui.horizontal(|ui| {
                ui.label(i18n::t(lang, T::MoveAfterRecording));
                if ui.button(i18n::t(lang, T::Cancel)).clicked() {
                    action = Some(StorageAction::CancelMove);
                }
            });
        }
        None => {}
    }

    ui.add_space(SECTION_GAP);
    ui.separator();
    ui.add_enabled_ui(s.archive.enabled, |ui| {
        egui::Grid::new("storage_archive")
            .num_columns(2)
            .show(ui, |ui| {
                let days = format!(" {}", i18n::t(lang, T::Days));
                ui.label(i18n::t(lang, T::ArchiveMaxDays));
                ui.add(
                    egui::DragValue::new(&mut s.archive.max_days)
                        .range(0..=MAX_ARCHIVE_DAYS)
                        .suffix(days),
                );
                ui.end_row();
                let notes = format!(" {}", i18n::t(lang, T::Notes));
                ui.label(i18n::t(lang, T::ArchiveMaxEntries));
                ui.add(
                    egui::DragValue::new(&mut s.archive.max_entries)
                        .range(0..=MAX_ARCHIVE_ENTRIES)
                        .suffix(notes),
                );
                ui.end_row();
            });
        ui.label(egui::RichText::new(i18n::t(lang, T::NoLimitHint)).color(theme.muted_text));
    });

    ui.add_space(SECTION_GAP);
    ui.separator();
    egui::Grid::new("storage_disk")
        .num_columns(2)
        .show(ui, |ui| {
            ui.label(i18n::t(lang, T::DiskWarnBelow));
            megabytes(ui, &mut s.disk.warn_bytes);
            ui.end_row();
            ui.label(i18n::t(lang, T::BlockModeLabel));
            ui.vertical(|ui| {
                let fixed = matches!(s.disk.block, BlockMode::Fixed { .. });
                if ui.radio(fixed, i18n::t(lang, T::BlockFixed)).clicked() && !fixed {
                    s.disk.block = DiskSettings::default().block;
                }
                if let BlockMode::Fixed { bytes } = &mut s.disk.block {
                    megabytes(ui, bytes);
                }
                if ui.radio(!fixed, i18n::t(lang, T::BlockFromLimit)).clicked() && fixed {
                    s.disk.block = BlockMode::FromLimit;
                }
            });
            ui.end_row();
        });
    ui.label(block_value_label(lang, s));
    action
}

/// A folder's path with "Change…" (when `can_change`) and "Open folder"; returns the folder
/// picked.
fn folder_row(
    ui: &mut egui::Ui,
    dir: &Path,
    can_change: bool,
    owner: Option<Hwnd>,
    lang: Lang,
) -> Option<std::path::PathBuf> {
    ui.vertical(|ui| {
        ui.label(dir.display().to_string());
        ui.horizontal(|ui| {
            let change = egui::Button::new(i18n::t(lang, T::ChangeFolder));
            let picked = if ui.add_enabled(can_change, change).clicked() {
                win::pick_folder(owner, dir)
            } else {
                None
            };
            if ui.button(i18n::t(lang, T::OpenFolder)).clicked() {
                win::open_folder(dir);
            }
            picked
        })
        .inner
    })
    .inner
}

/// A size field in MB over `bytes`; written back only on an edit, so a value that is not a
/// whole number of MB stays as it was until the user changes it.
fn megabytes(ui: &mut egui::Ui, bytes: &mut u64) {
    let mut mb = *bytes / MB;
    let field = egui::DragValue::new(&mut mb)
        .range(0..=MAX_THRESHOLD_MB)
        .suffix(" MB");
    if ui.add(field).changed() {
        *bytes = mb * MB;
    }
}

/// "Recording is blocked below: …", with the value core computes for these settings.
pub fn block_value_label(lang: Lang, s: &Settings) -> String {
    let bytes = block_threshold(&s.disk.block, s.quality, s.max_recording_min);
    format!(
        "{}: {}",
        i18n::t(lang, T::BlockComputed),
        i18n::format_bytes(lang, bytes)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use scribehook_core::settings::Quality;

    #[test]
    fn block_value_shown_matches_core() {
        let mut s = Settings::default();
        for (block, quality, minutes) in [
            (BlockMode::Fixed { bytes: 300 * MB }, Quality::Khz16, 30),
            (BlockMode::FromLimit, Quality::Khz48, 30),
            (BlockMode::FromLimit, Quality::Khz16, 5),
        ] {
            s.disk.block = block;
            s.quality = quality;
            s.max_recording_min = minutes;
            let bytes = block_threshold(&s.disk.block, s.quality, s.max_recording_min);
            for lang in [Lang::En, Lang::Pl] {
                let label = block_value_label(lang, &s);
                assert!(
                    label.ends_with(&i18n::format_bytes(lang, bytes)),
                    "{label:?} for {block:?}"
                );
                assert!(label.starts_with(i18n::t(lang, T::BlockComputed)));
            }
        }
    }
}
