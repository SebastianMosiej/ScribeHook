//! The Status tab (§6.2a, §6.6): the queue with its errors and next attempts, Retry and
//! Delete for failed recordings, and the archive (newest first, paged) with Delete and
//! Clear. Every deletion is confirmed, a bulk one with its count.
//!
//! The archive is read on a short-lived helper thread when the tab is opened (it is not in
//! the snapshot: it can be large), and again after a deletion or on Refresh. It is not
//! read through the pipeline host, which may be busy with an upload for minutes.

use std::path::PathBuf;

use chrono::{DateTime, Local, Utc};
use crossbeam_channel::{Receiver, TryRecvError};
use eframe::egui;
use scribehook_core::archive;
use scribehook_core::destination::DestinationKind;
use scribehook_core::jobs::{JobId, JobState};
use scribehook_core::pipeline::QueueSummary;
use scribehook_core::retention::ArchiveEntry;

use crate::i18n::{self, ConfirmAction, Lang, T};
use crate::runtime::snapshot::JobRow;
use crate::theme::Theme;
use crate::ui::widgets::{self, SECTION_GAP};
use crate::win;

/// Name of the archive helper thread.
const ARCHIVE_THREAD: &str = "archive";
/// Archived notes per page.
const PAGE: usize = 20;
/// Job lengths are kept in milliseconds.
const MS_PER_SECOND: u64 = 1_000;
/// How times are shown (local time).
const TIME_FORMAT: &str = "%Y-%m-%d %H:%M";

/// What the tab shows besides its own state.
pub struct StatusView<'a> {
    /// Every job the pipeline holds.
    pub jobs: &'a [JobRow],
    /// Queue counts.
    pub queue: QueueSummary,
    /// The saved archive folder; `None` when the archive is off.
    pub archive_root: Option<PathBuf>,
    /// UI language.
    pub lang: Lang,
    /// Colors.
    pub theme: &'a Theme,
}

/// What the tab asks the app to do (the pipeline and the folders are the app's).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusAction {
    /// Retry one failed recording, or every one for `None`.
    Retry(Option<JobId>),
    /// Delete one failed recording, or every one for `None` (already confirmed).
    DeleteFailed(Option<JobId>),
    /// Open the folder that holds the queue.
    OpenQueueFolder,
    /// Open the log folder.
    OpenLog,
}

/// The archive as last read.
struct ArchiveListing {
    /// Newest first.
    entries: Vec<ArchiveEntry>,
    /// Their total size.
    bytes: u64,
}

/// What one helper-thread run reports.
struct ArchiveOutcome {
    /// The archive after the run.
    listing: Result<ArchiveListing, ()>,
    /// A requested deletion failed (some notes may remain).
    delete_failed: bool,
}

/// Where the archive view stands.
enum ArchiveState {
    /// The helper thread is reading (or deleting, then reading).
    Loading(Receiver<ArchiveOutcome>),
    /// The last outcome.
    Ready(ArchiveOutcome),
}

/// A confirmation on screen: "Delete?", No and Yes in place of the Delete button that asked. It
/// closes on an answer, Escape, a click elsewhere, leaving the tab, hiding the window, or
/// when what it asked about is no longer shown.
#[derive(PartialEq)]
enum Pending {
    /// One failed recording.
    DeleteOne(JobId),
    /// Every failed recording; the count shown.
    DeleteFailed(usize),
    /// One archived note.
    DeleteArchived(PathBuf),
    /// Every archived note listed.
    ClearArchive(Vec<PathBuf>),
}

impl Pending {
    /// The question asked.
    fn action(&self) -> ConfirmAction {
        match self {
            Pending::DeleteOne(_) => ConfirmAction::DeleteOne,
            Pending::DeleteFailed(n) => ConfirmAction::DeleteFailed { n: *n },
            Pending::DeleteArchived(_) => ConfirmAction::DeleteArchived,
            Pending::ClearArchive(dirs) => ConfirmAction::ClearArchive { n: dirs.len() },
        }
    }

    /// Whether it belongs to the archive section (else to the queue's).
    fn is_archive(&self) -> bool {
        matches!(self, Pending::DeleteArchived(_) | Pending::ClearArchive(_))
    }
}

/// The tab's state.
#[derive(Default)]
pub struct StatusTab {
    /// The archive view and the folder it belongs to; `None` until the tab is shown.
    archive: Option<(PathBuf, ArchiveState)>,
    /// The archive page shown (0 = newest).
    page: usize,
    /// The confirmation on screen.
    pending: Option<Pending>,
}

impl StatusTab {
    /// The tab was left (or the window hidden): the archive is read again next time, and
    /// an open confirmation is dropped.
    pub fn leave(&mut self) {
        self.archive = None;
        self.pending = None;
        self.page = 0;
    }

    /// Draws the tab.
    pub fn draw(&mut self, ui: &mut egui::Ui, view: StatusView<'_>) -> Option<StatusAction> {
        let lang = view.lang;
        self.poll_archive();
        let ctx = ui.ctx().clone();
        // A confirmation never outlives the archive it was asked about.
        match (&view.archive_root, &self.archive) {
            (None, _) => {
                self.archive = None;
                self.pending = self.pending.take().filter(|p| !p.is_archive());
            }
            (Some(root), Some((read, _))) if root == read => {}
            (Some(root), _) => {
                self.page = 0;
                self.pending = self.pending.take().filter(|p| !p.is_archive());
                self.archive = Some((root.clone(), read_archive(root.clone(), Vec::new(), &ctx)));
            }
        }
        let mut action = None;
        egui::ScrollArea::vertical().show(ui, |ui| {
            ui.horizontal(|ui| {
                if ui.button(i18n::t(lang, T::OpenWorkFolder)).clicked() {
                    action = Some(StatusAction::OpenQueueFolder);
                }
                if ui.button(i18n::t(lang, T::OpenLog)).clicked() {
                    action = Some(StatusAction::OpenLog);
                }
            });
            ui.add_space(SECTION_GAP);
            if let Some(a) = self.draw_queue(ui, &view) {
                action = Some(a);
            }
            ui.add_space(SECTION_GAP);
            self.draw_archive(ui, &view);
        });
        action
    }

    /// The queue: counts, bulk buttons, one row per job.
    fn draw_queue(&mut self, ui: &mut egui::Ui, view: &StatusView<'_>) -> Option<StatusAction> {
        let (lang, theme) = (view.lang, view.theme);
        let mut action = None;
        ui.strong(i18n::t(lang, T::QueueHeading));
        ui.label(i18n::queue_summary(
            lang,
            view.queue.pending,
            view.queue.failed,
        ));
        if view.queue.unreadable > 0 {
            ui.label(i18n::unreadable_jobs(lang, view.queue.unreadable));
        }
        let failed = view
            .jobs
            .iter()
            .filter(|j| j.state == JobState::Failed)
            .count();
        // A question about a failed recording that is gone (retried, deleted) closes.
        let shown = |p: &Pending| match p {
            Pending::DeleteOne(id) => view
                .jobs
                .iter()
                .any(|j| j.id == *id && j.state == JobState::Failed),
            Pending::DeleteFailed(_) => failed > 0,
            _ => true,
        };
        self.pending = self.pending.take().filter(shown);
        ui.horizontal(|ui| {
            let retry = egui::Button::new(i18n::t(lang, T::RetryAll));
            if ui.add_enabled(failed > 0, retry).clicked() {
                action = Some(StatusAction::Retry(None));
            }
            if matches!(self.pending, Some(Pending::DeleteFailed(_))) {
                let question = ConfirmAction::DeleteFailed { n: failed };
                if ask(ui, &mut self.pending, question, lang) {
                    action = Some(StatusAction::DeleteFailed(None));
                }
            } else {
                let delete =
                    egui::Button::new(format!("{} ({failed})", i18n::t(lang, T::DeleteAllFailed)));
                if ui.add_enabled(failed > 0, delete).clicked() {
                    self.pending = Some(Pending::DeleteFailed(failed));
                }
            }
        });
        if view.jobs.is_empty() {
            ui.label(egui::RichText::new(i18n::t(lang, T::QueueEmpty)).color(theme.muted_text));
            return action;
        }
        egui::Grid::new("status_queue")
            .num_columns(6)
            .striped(true)
            .show(ui, |ui| {
                for h in [
                    T::ColRecorded,
                    T::ColLength,
                    T::ColState,
                    T::ColProblem,
                    T::ColNextAttempt,
                ] {
                    ui.strong(i18n::t(lang, h));
                }
                ui.label("");
                ui.end_row();
                for job in view.jobs {
                    ui.label(local_time(job.created_at));
                    ui.label(i18n::format_duration(job.duration_ms / MS_PER_SECOND));
                    let failed = job.state == JobState::Failed;
                    let state = i18n::job_state(lang, job.state);
                    if failed {
                        ui.colored_label(theme.error, state);
                    } else {
                        ui.label(state);
                    }
                    ui.label(problem_text(lang, job));
                    let next = job.next_attempt_at.filter(|_| !failed).map(local_time);
                    ui.label(next.unwrap_or_default());
                    ui.horizontal(|ui| {
                        if !failed {
                            return;
                        }
                        if ui.button(i18n::t(lang, T::Retry)).clicked() {
                            action = Some(StatusAction::Retry(Some(job.id)));
                        }
                        let this = Pending::DeleteOne(job.id);
                        if self.pending.as_ref() == Some(&this) {
                            if ask(ui, &mut self.pending, this.action(), lang) {
                                action = Some(StatusAction::DeleteFailed(Some(job.id)));
                            }
                        } else if ui.button(i18n::t(lang, T::Delete)).clicked() {
                            self.pending = Some(this);
                        }
                    });
                    ui.end_row();
                }
            });
        action
    }

    /// The archive: size, Refresh and Clear, one page of notes.
    fn draw_archive(&mut self, ui: &mut egui::Ui, view: &StatusView<'_>) {
        let (lang, theme) = (view.lang, view.theme);
        ui.strong(i18n::t(lang, T::ArchiveHeading));
        let Some((root, state)) = &self.archive else {
            ui.label(egui::RichText::new(i18n::t(lang, T::ArchiveOff)).color(theme.muted_text));
            return;
        };
        let root = root.clone();
        let outcome = match state {
            ArchiveState::Loading(_) => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(i18n::t(lang, T::ArchiveLoading));
                });
                return;
            }
            ArchiveState::Ready(outcome) => outcome,
        };
        if outcome.delete_failed {
            ui.colored_label(theme.error, i18n::t(lang, T::ArchiveDeleteFailed));
        }
        let listing = match &outcome.listing {
            Ok(listing) => listing,
            Err(_) => {
                ui.colored_label(theme.error, i18n::t(lang, T::ArchiveUnreadable));
                if ui.button(i18n::t(lang, T::Refresh)).clicked() {
                    self.reload(root, Vec::new(), ui.ctx());
                }
                return;
            }
        };
        let entries = &listing.entries;
        let mut reload = false;
        // What to delete once confirmed.
        let mut confirmed: Option<Vec<PathBuf>> = None;
        let pending = &mut self.pending;
        ui.horizontal(|ui| {
            ui.label(i18n::archive_summary(lang, entries.len(), listing.bytes));
            reload = ui.button(i18n::t(lang, T::Refresh)).clicked();
            if let Some(Pending::ClearArchive(dirs)) = pending.as_ref() {
                let dirs = dirs.clone();
                let question = ConfirmAction::ClearArchive { n: dirs.len() };
                if ask(ui, pending, question, lang) {
                    confirmed = Some(dirs);
                }
            } else {
                let clear = egui::Button::new(format!(
                    "{} ({})",
                    i18n::t(lang, T::ClearArchive),
                    entries.len()
                ));
                if ui.add_enabled(!entries.is_empty(), clear).clicked() {
                    let dirs = entries.iter().map(|e| e.dir.clone()).collect();
                    *pending = Some(Pending::ClearArchive(dirs));
                }
            }
        });
        let pages = entries.len().div_ceil(PAGE).max(1);
        let page = self.page.min(pages - 1);
        // A question about a note on another page, or no longer listed, closes.
        let page_dirs: Vec<&PathBuf> = entries
            .iter()
            .skip(page * PAGE)
            .take(PAGE)
            .map(|e| &e.dir)
            .collect();
        if let Some(Pending::DeleteArchived(dir)) = pending.as_ref()
            && !page_dirs.contains(&dir)
        {
            *pending = None;
        }
        let mut turn_page = None;
        if entries.is_empty() {
            ui.label(egui::RichText::new(i18n::t(lang, T::ArchiveEmpty)).color(theme.muted_text));
        } else {
            egui::Grid::new("status_archive")
                .num_columns(2)
                .striped(true)
                .show(ui, |ui| {
                    ui.strong(i18n::t(lang, T::ColDelivered));
                    ui.label("");
                    ui.end_row();
                    for e in entries.iter().skip(page * PAGE).take(PAGE) {
                        ui.label(local_time(e.delivered_at));
                        ui.horizontal(|ui| {
                            if ui.button(i18n::t(lang, T::Open)).clicked() {
                                win::open_folder(&e.dir);
                            }
                            let this = Pending::DeleteArchived(e.dir.clone());
                            if pending.as_ref() == Some(&this) {
                                if ask(ui, pending, this.action(), lang) {
                                    confirmed = Some(vec![e.dir.clone()]);
                                }
                            } else if ui.button(i18n::t(lang, T::Delete)).clicked() {
                                *pending = Some(this);
                            }
                        });
                        ui.end_row();
                    }
                });
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(page > 0, egui::Button::new(i18n::t(lang, T::Newer)))
                    .clicked()
                {
                    turn_page = Some(page - 1);
                }
                ui.label(format!("{} / {pages}", page + 1));
                let older = egui::Button::new(i18n::t(lang, T::Older));
                if ui.add_enabled(page + 1 < pages, older).clicked() {
                    turn_page = Some(page + 1);
                }
            });
        }
        if let Some(p) = turn_page {
            self.page = p;
        }
        if let Some(dirs) = confirmed {
            self.reload(root, dirs, ui.ctx());
        } else if reload {
            self.reload(root, Vec::new(), ui.ctx());
        }
    }

    /// Reads the archive again, deleting `delete` first. An open question about the
    /// archive closes: it was asked about the list as it was.
    fn reload(&mut self, root: PathBuf, delete: Vec<PathBuf>, ctx: &egui::Context) {
        self.pending = self.pending.take().filter(|p| !p.is_archive());
        let state = read_archive(root.clone(), delete, ctx);
        self.archive = Some((root, state));
    }

    /// Takes in a finished read. A helper thread that ended without an answer (it could
    /// not start) counts as an unreadable archive.
    fn poll_archive(&mut self) {
        let Some((_, state)) = &mut self.archive else {
            return;
        };
        let ArchiveState::Loading(rx) = state else {
            return;
        };
        let outcome = match rx.try_recv() {
            Ok(outcome) => outcome,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => ArchiveOutcome {
                listing: Err(()),
                delete_failed: false,
            },
        };
        *state = ArchiveState::Ready(outcome);
    }
}

/// Deletes `delete` (paths from an earlier listing) and lists the archive at `root` on a
/// helper thread; asks `ctx` for a repaint when done.
fn read_archive(root: PathBuf, delete: Vec<PathBuf>, ctx: &egui::Context) -> ArchiveState {
    let (tx, rx) = crossbeam_channel::bounded(1);
    let ctx = ctx.clone();
    let spawned = std::thread::Builder::new()
        .name(ARCHIVE_THREAD.into())
        .spawn(move || {
            let delete_failed = !delete.is_empty()
                && archive::delete_entries(&delete)
                    .inspect_err(|e| tracing::warn!(kind = ?e.kind(), "archived notes not deleted"))
                    .is_err();
            let listing = archive::list_entries(&root)
                .map(|mut entries| {
                    entries.reverse();
                    let bytes = archive::entries_bytes(&entries);
                    ArchiveListing { entries, bytes }
                })
                .map_err(|e| tracing::warn!(kind = ?e.kind(), "archive not read"));
            let _ = tx.send(ArchiveOutcome {
                listing,
                delete_failed,
            });
            ctx.request_repaint();
        });
    if let Err(e) = spawned {
        // The sender went with the closure: the poll sees "no answer".
        tracing::warn!(kind = ?e.kind(), "archive thread not started");
    }
    ArchiveState::Loading(rx)
}

/// "Delete?", No and Yes for `question` in place of the button that asked; any answer closes
/// `pending`. True only for Yes.
fn ask(
    ui: &mut egui::Ui,
    pending: &mut Option<Pending>,
    question: ConfirmAction,
    lang: Lang,
) -> bool {
    let text = i18n::confirm_text(lang, question);
    match widgets::confirm_in_place(ui, &text, lang) {
        Some(yes) => {
            *pending = None;
            yes
        }
        None => false,
    }
}

/// `t` in local time.
fn local_time(t: DateTime<Utc>) -> String {
    t.with_timezone(&Local).format(TIME_FORMAT).to_string()
}

/// Why a job failed or what its last attempt hit (codes translated, never a URL).
fn problem_text(lang: Lang, job: &JobRow) -> String {
    let error = job.last_error.as_ref().map(|e| {
        let said = i18n::stage_error(lang, e);
        // A redirect has one clear fix, whatever the platform.
        match e
            .is_redirect()
            .then(|| i18n::delivery_hint(lang, e, DestinationKind::Generic))
        {
            Some(Some(hint)) => format!("{said}. {hint}"),
            _ => said,
        }
    });
    let failure = job
        .failure
        .filter(|_| job.state == JobState::Failed)
        .map(|f| i18n::failure(lang, f));
    match (failure, error) {
        (Some(f), Some(e)) => format!("{f} — {e}"),
        (Some(f), None) => f.to_string(),
        (None, Some(e)) => e,
        (None, None) => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use scribehook_core::destination::DestinationId;
    use scribehook_core::errors::{Stage, StageError};
    use scribehook_core::jobs::FailureClass;
    use scribehook_core::settings::ThemeId;

    /// Draws the tab once over `jobs`, with the archive off.
    fn draw(tab: &mut StatusTab, ctx: &egui::Context, jobs: &[JobRow]) {
        let theme = Theme::of(ThemeId::DefaultLight);
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let view = StatusView {
                jobs,
                queue: QueueSummary::default(),
                archive_root: None,
                lang: Lang::En,
                theme: &theme,
            };
            tab.draw(ui, view);
        });
        out.textures_delta.clear();
    }

    #[test]
    fn a_question_about_a_recording_that_is_no_longer_failed_closes() {
        let ctx = egui::Context::default();
        let failed = row(JobState::Failed, Some(FailureClass::Exhausted), None);
        let mut tab = StatusTab {
            pending: Some(Pending::DeleteOne(failed.id)),
            ..Default::default()
        };
        draw(&mut tab, &ctx, std::slice::from_ref(&failed));
        assert!(tab.pending.is_some(), "still failed: the question stays");
        let retried = row(JobState::Recorded, None, None);
        draw(&mut tab, &ctx, &[retried]);
        assert!(tab.pending.is_none());
    }

    #[test]
    fn a_question_about_all_failed_recordings_closes_when_none_is_left() {
        let ctx = egui::Context::default();
        let mut tab = StatusTab {
            pending: Some(Pending::DeleteFailed(1)),
            ..Default::default()
        };
        draw(&mut tab, &ctx, &[]);
        assert!(tab.pending.is_none());
    }

    #[test]
    fn reading_the_archive_again_closes_only_a_question_about_the_archive() {
        let ctx = egui::Context::default();
        let root = std::env::temp_dir().join("scribehook-test-no-archive");
        let mut tab = StatusTab {
            pending: Some(Pending::ClearArchive(vec![root.join("a")])),
            ..Default::default()
        };
        tab.reload(root.clone(), Vec::new(), &ctx);
        assert!(tab.pending.is_none());
        tab.pending = Some(Pending::DeleteOne(JobId::nil()));
        tab.reload(root, Vec::new(), &ctx);
        assert!(tab.pending.is_some());
    }

    fn row(state: JobState, failure: Option<FailureClass>, error: Option<StageError>) -> JobRow {
        JobRow {
            id: JobId::nil(),
            state,
            created_at: Utc::now(),
            duration_ms: 0,
            failure,
            last_error: error,
            next_attempt_at: None,
            first_failure_at: None,
            destination_id: DestinationId::default_id(),
        }
    }

    #[test]
    fn failed_rows_say_why_and_waiting_rows_show_their_last_error() {
        let lang = Lang::En;
        let e = StageError::http(Stage::Delivery, 503, "secret detail");
        let failed = row(
            JobState::Failed,
            Some(FailureClass::Exhausted),
            Some(e.clone()),
        );
        let text = problem_text(lang, &failed);
        assert!(
            text.starts_with(i18n::failure(lang, FailureClass::Exhausted)),
            "{text}"
        );
        assert!(text.ends_with(&i18n::stage_error(lang, &e)), "{text}");
        assert!(
            !text.contains("secret detail"),
            "the detail is for logs only"
        );
        let waiting = row(JobState::Transcribed, None, Some(e.clone()));
        assert_eq!(problem_text(lang, &waiting), i18n::stage_error(lang, &e));
        assert_eq!(problem_text(lang, &row(JobState::Recorded, None, None)), "");
    }
}
