//! The main window: a tab list, a banner with every problem at once (§6.6) and a
//! Save / Revert bar. Edits go to a [`Draft`]; nothing takes effect before Save.
//!
//! The draft is validated live, off the UI thread (validation reads Credential Manager
//! and probes folders), [`VALIDATE_DELAY`] after the last edit.

use std::sync::Arc;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender};
use eframe::egui::{self, RichText};
use scribehook_core::paths::RealFsProbe;
use scribehook_core::secrets::SecretStore;
use scribehook_core::settings::{MainTab, Settings};
use scribehook_core::validate::{Problem, Severity, validate};

use crate::debounce::Debouncer;
use crate::hotkey::HotkeyIssue;
use crate::i18n::{self, Lang, T};
use crate::runtime::control::ControlMsg;
use crate::runtime::snapshot::JobRow;
use crate::theme::Theme;
use crate::ui::draft::{Draft, DraftSecretView, SecretEdits};
use crate::ui::secret_field::StoredSecrets;
use crate::ui::tab_destinations::{DestinationsTab, DestinationsView};
use crate::ui::tab_general::GeneralTab;
use crate::ui::tab_mics::MicsTab;
use crate::ui::tab_status::{StatusAction, StatusTab, StatusView};
use crate::ui::tab_storage::{self, StorageAction, StorageView};
use crate::ui::tab_transcription::{TranscriptionTab, TranscriptionView};
use crate::win::Hwnd;
use std::collections::BTreeMap;

use scribehook_core::audio::DeviceInfo;
use scribehook_core::destination::DestinationId;
use scribehook_core::disk::DiskStatus;
use scribehook_core::pipeline::QueueSummary;

/// Name of the live-validation thread.
const VALIDATE_THREAD: &str = "validate";

/// Quiet time after the last edit before the draft is validated.
pub const VALIDATE_DELAY: Duration = Duration::from_millis(300);

/// The tabs in display order.
pub const TABS: [MainTab; 6] = [
    MainTab::Status,
    MainTab::Microphones,
    MainTab::Transcription,
    MainTab::Destinations,
    MainTab::Storage,
    MainTab::General,
];

/// A tab's name.
pub fn tab_label(lang: Lang, tab: MainTab) -> &'static str {
    i18n::t(
        lang,
        match tab {
            MainTab::Status => T::TabStatus,
            MainTab::Microphones => T::TabMicrophones,
            MainTab::Transcription => T::TabTranscription,
            MainTab::Destinations => T::TabDestinations,
            MainTab::Storage => T::TabStorage,
            MainTab::General => T::TabGeneral,
        },
    )
}

/// The tab where a problem is fixed.
pub fn problem_tab(p: &Problem) -> MainTab {
    match p {
        // The store holds the API key first of all; the Transcription tab edits it.
        Problem::SecretStoreUnavailable
        | Problem::ApiKeyMissing
        | Problem::TranscriptionLanguageInvalid
        | Problem::TranscriptionUrlInvalid
        | Problem::MaxRecordingOutOfRange => MainTab::Transcription,
        Problem::ActiveDestinationMissing
        | Problem::DuplicateDestinationId
        | Problem::WebhookUrlMissing
        | Problem::WebhookUrlInvalid
        | Problem::WebhookUrlInsecureHttp
        | Problem::DestinationUrlUnexpectedHost
        | Problem::DestinationSecretMissing => MainTab::Destinations,
        Problem::NoPreferredMicrophone => MainTab::Microphones,
        Problem::WorkDirNotWritable
        | Problem::WorkDirNetwork
        | Problem::WorkDirCloudSynced
        | Problem::ArchiveDirNotWritable
        | Problem::ArchiveDirNetwork
        | Problem::ArchiveDirCloudSynced
        | Problem::ArchiveUnbounded
        | Problem::WarnNotAboveBlock { .. } => MainTab::Storage,
    }
}

/// One line of the problem banner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BannerItem {
    /// Blocks recording (otherwise a warning).
    pub error: bool,
    /// The translated sentence.
    pub text: String,
    /// Where to fix it ("Go to").
    pub tab: MainTab,
}

/// Whether the draft is validated now: its edits have settled and no text field is being
/// typed in. While one is, the check waits (still pending) until typing ends: a problem
/// line appearing above the field would move it and take its focus, and a half-typed
/// number is not worth judging.
fn validation_due(debounce: &mut Debouncer, now: Instant, typing: bool) -> bool {
    !typing && debounce.due(now)
}

/// The free-space line: an error below the recording block, a warning below the warning
/// threshold, nothing otherwise (or before the space is known). Fixed on the Storage tab.
pub fn disk_item(
    lang: Lang,
    status: DiskStatus,
    free: Option<u64>,
    warn: u64,
    block: u64,
) -> Option<BannerItem> {
    let (limit, error) = match status {
        DiskStatus::Ok => return None,
        DiskStatus::Warn => (warn, false),
        DiskStatus::Block => (block, true),
    };
    Some(BannerItem {
        error,
        text: i18n::low_space(lang, free?, limit, error),
        tab: MainTab::Storage,
    })
}

/// Every problem at once, errors first (each group in its original order); a shortcut
/// that cannot be used is an error of the General tab, low free space one of Storage.
pub fn banner(
    lang: Lang,
    problems: &[Problem],
    hotkey: Option<HotkeyIssue>,
    disk: Option<BannerItem>,
) -> Vec<BannerItem> {
    let hotkey = hotkey.map(|i| BannerItem {
        error: true,
        text: i18n::hotkey_issue(lang, i).to_string(),
        tab: MainTab::General,
    });
    let problems = problems.iter().map(|p| BannerItem {
        error: p.severity() == Severity::Error,
        text: i18n::problem(lang, p),
        tab: problem_tab(p),
    });
    let mut items: Vec<BannerItem> = hotkey.into_iter().chain(disk).chain(problems).collect();
    // Stable: each group keeps its order.
    items.sort_by_key(|i| !i.error);
    items
}

/// What the window shows besides its own state.
pub struct WindowView<'a> {
    /// UI language.
    pub lang: Lang,
    /// Colors.
    pub theme: &'a Theme,
    /// Why the shortcut does not work, if it does not.
    pub hotkey_issue: Option<HotkeyIssue>,
    /// The window is visible and not minimised: things measured live may run.
    pub shown: bool,
    /// A recording is being started, made or saved: the microphones are left to it.
    pub recording: bool,
    /// Queue counts.
    pub queue: QueueSummary,
    /// Connected microphones.
    pub devices: &'a [DeviceInfo],
    /// Queued jobs per destination.
    pub waiting: &'a BTreeMap<DestinationId, usize>,
    /// The controller thread (the transcription test).
    pub to_control: &'a Sender<ControlMsg>,
    /// The window itself, as the owner of the dialogs it opens.
    pub owner: Option<Hwnd>,
    /// A queue move started by a save, if one runs or waits.
    pub moving: Option<MoveState>,
    /// Every job the pipeline holds.
    pub jobs: &'a [JobRow],
    /// The queue moved but the settings were not written: Save stays available.
    pub unsaved_move: bool,
    /// Free space on the queue's and the archive's volumes (not a share), as last checked.
    pub disk: DiskStatus,
    /// The least free space behind `disk`, in bytes.
    pub disk_free: Option<u64>,
}

/// Where a queue move started by a save stands (§6.8a).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MoveState {
    /// The queue is being moved.
    Moving,
    /// Refused during a recording: the move runs when the recording ends.
    AfterRecording,
}

/// What the window asks the app to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowAction {
    /// Save the draft.
    Save,
    /// Give up a queue move that waits for the recording to end.
    CancelMove,
    /// A Status tab request.
    Status(StatusAction),
}

/// A validation request: the draft as it was, numbered.
struct Request {
    id: u64,
    settings: Settings,
    secrets: SecretEdits,
}

/// The main window's state.
pub struct MainWindow {
    /// The tab shown.
    pub tab: MainTab,
    /// The edits.
    pub draft: Draft,
    /// Problems of the draft (of the saved settings until the first live result).
    problems: Vec<Problem>,
    /// Why the last save failed, until the next edit or save.
    pub save_error: Option<T>,
    /// The draft as last seen, to notice edits.
    seen: (Settings, SecretEdits),
    /// Waits for edits to settle before validating.
    debounce: Debouncer,
    /// To the validation thread.
    requests: Sender<Request>,
    /// From the validation thread: request id and its problems.
    results: Receiver<(u64, Vec<Problem>)>,
    /// Id of the newest request sent.
    last_request: u64,
    /// The Microphones tab (its level monitor).
    mics: MicsTab,
    /// The Destinations tab (selection, pending test).
    dests: DestinationsTab,
    /// The Transcription tab (the last test).
    transcription: TranscriptionTab,
    /// The General tab (shortcut capture).
    general: GeneralTab,
    /// The Status tab (the archive view, confirmations).
    status: StatusTab,
    /// Which secrets are saved, for the secret fields.
    stored: StoredSecrets,
    /// Id of the request `problems` answers (0: none yet, they belong to the saved
    /// settings).
    answered: u64,
}

impl MainWindow {
    /// The window for `saved` settings with their `problems`; live validation reads
    /// `secrets` and asks `ctx` for a repaint when a result arrives.
    pub fn new(
        saved: Settings,
        problems: Vec<Problem>,
        secrets: Arc<dyn SecretStore>,
        ctx: &egui::Context,
    ) -> Self {
        let (requests, request_rx) = crossbeam_channel::unbounded::<Request>();
        let (result_tx, results) = crossbeam_channel::unbounded();
        let stored = StoredSecrets::new(secrets.clone());
        let ctx = ctx.clone();
        let spawned = std::thread::Builder::new()
            .name(VALIDATE_THREAD.into())
            .spawn(move || {
                // Ends when the window (the sender) is gone.
                while let Ok(mut r) = request_rx.recv() {
                    // Only the newest draft matters.
                    while let Ok(newer) = request_rx.try_recv() {
                        r = newer;
                    }
                    let view = DraftSecretView::new(secrets.clone(), r.secrets);
                    let problems = validate(&r.settings, &view, &RealFsProbe);
                    if result_tx.send((r.id, problems)).is_err() {
                        break;
                    }
                    ctx.request_repaint();
                }
            });
        if let Err(e) = spawned {
            tracing::error!(error = ?e, "live validation unavailable");
        }
        Self {
            tab: saved.main_tab,
            seen: (saved.clone(), SecretEdits::default()),
            draft: Draft::new(saved),
            problems,
            save_error: None,
            debounce: Debouncer::new(VALIDATE_DELAY),
            requests,
            results,
            last_request: 0,
            answered: 0,
            mics: MicsTab::default(),
            dests: DestinationsTab::default(),
            transcription: TranscriptionTab::default(),
            general: GeneralTab::default(),
            status: StatusTab::default(),
            stored,
        }
    }

    /// The draft's problems if they are current (no edit since the last validation),
    /// so a save can reuse them instead of validating on the UI thread.
    pub fn fresh_problems(&self) -> Option<&[Problem]> {
        let unchanged = self.seen.0 == self.draft.settings && self.seen.1 == self.draft.secrets;
        (unchanged && self.debounce.deadline().is_none() && self.answered == self.last_request)
            .then_some(self.problems.as_slice())
    }

    /// Text from outside the app it shows: names typed in, last known microphone names
    /// and the test transcript (for [`crate::ui::fonts::Fallbacks`]).
    pub fn shown_texts(&self) -> impl Iterator<Item = &str> {
        let s = &self.draft.settings;
        s.destinations
            .iter()
            .map(|d| d.name.as_str())
            .chain(s.microphones.iter().map(|m| m.last_name.as_str()))
            .chain(self.transcription.transcript())
    }

    /// The window was hidden: stop what only runs while it is seen (level meters).
    pub fn on_hide(&mut self) {
        self.mics.stop();
        self.status.leave();
        self.dests.leave();
        self.general.leave();
    }

    /// A save wrote to the secret store (even if it then failed): which secrets are
    /// saved must be asked again.
    pub fn secrets_written(&mut self) {
        self.stored.forget();
    }

    /// The problems shown: a save stands on them while its own check of the draft runs.
    pub fn problems(&self) -> &[Problem] {
        &self.problems
    }

    /// Shows `problems` (of the settings just saved).
    pub fn set_problems(&mut self, problems: Vec<Problem>) {
        self.problems = problems;
        self.answered = self.last_request;
    }

    /// Validates the draft after edits settle; takes in finished results.
    fn validate_live(&mut self, ctx: &egui::Context) {
        let now = Instant::now();
        if self.seen.0 != self.draft.settings || self.seen.1 != self.draft.secrets {
            self.seen = (self.draft.settings.clone(), self.draft.secrets.clone());
            self.save_error = None;
            self.debounce.touch(now);
        }
        let typing = ctx.egui_wants_keyboard_input();
        if validation_due(&mut self.debounce, now, typing) {
            self.last_request += 1;
            // Fails only if the thread did not start; the banner then keeps its list.
            let _ = self.requests.send(Request {
                id: self.last_request,
                settings: self.draft.settings.clone(),
                secrets: self.draft.secrets.clone(),
            });
        }
        // While typing, the field losing focus brings the next pass; a wake-up at a
        // deadline already past would only spin.
        if let Some(at) = self.debounce.deadline()
            && !typing
        {
            ctx.request_repaint_after(at.saturating_duration_since(now));
        }
        while let Ok((id, problems)) = self.results.try_recv() {
            if id == self.last_request {
                self.problems = problems;
                self.answered = id;
            }
        }
    }

    /// Draws the window; returns what the app must do.
    pub fn draw(&mut self, ui: &mut egui::Ui, view: WindowView<'_>) -> Option<WindowAction> {
        let WindowView {
            lang,
            theme,
            hotkey_issue,
            shown,
            recording,
            queue,
            devices,
            waiting,
            to_control,
            owner,
            moving,
            jobs,
            unsaved_move,
            disk,
            disk_free,
        } = view;
        let mut action = None;
        tab_panel(ui, &mut self.tab, lang);
        egui::Panel::top("main_problems").show(ui, |ui| {
            let base = self.draft.base();
            let block = scribehook_core::disk::block_threshold(
                &base.disk.block,
                base.quality,
                base.recording_limit_min(),
            );
            let disk_line = disk_item(lang, disk, disk_free, base.disk.warn_bytes, block);
            let items = banner(lang, &self.problems, hotkey_issue, disk_line);
            // Nothing wrong: one line, the heading and a green "none".
            ui.horizontal(|ui| {
                ui.strong(i18n::t(lang, T::ProblemsHeading));
                if items.is_empty() {
                    ui.colored_label(theme.success, i18n::t(lang, T::NoProblems));
                }
            });
            for item in items {
                ui.horizontal(|ui| {
                    let color = theme.problem_color(item.error);
                    let severity = if item.error {
                        T::SeverityError
                    } else {
                        T::SeverityWarning
                    };
                    ui.label(RichText::new(i18n::t(lang, severity)).color(color).strong());
                    ui.label(&item.text);
                    if ui.link(i18n::t(lang, T::GoTo)).clicked() {
                        self.tab = item.tab;
                    }
                });
            }
        });
        egui::Panel::bottom("main_save").show(ui, |ui| {
            ui.horizontal(|ui| {
                // While the queue moves, the save it belongs to is not finished.
                let dirty = (self.draft.is_dirty() || unsaved_move) && moving.is_none();
                if ui
                    .add_enabled(dirty, egui::Button::new(i18n::t(lang, T::Save)))
                    .clicked()
                {
                    action = Some(WindowAction::Save);
                }
                if ui
                    .add_enabled(dirty, egui::Button::new(i18n::t(lang, T::Revert)))
                    .clicked()
                {
                    self.draft.revert();
                }
                if let Some(e) = self.save_error {
                    ui.colored_label(theme.error, i18n::t(lang, e));
                } else if dirty {
                    ui.colored_label(theme.muted_text, i18n::t(lang, T::UnsavedChanges));
                }
            });
        });
        egui::CentralPanel::default().show(ui, |ui| {
            ui.heading(tab_label(lang, self.tab));
            // Levels are measured only while this tab is seen.
            if self.tab != MainTab::Microphones {
                self.mics.stop();
            }
            // The archive is read again when the tab is opened again.
            if self.tab != MainTab::Status {
                self.status.leave();
            }
            if self.tab != MainTab::Destinations {
                self.dests.leave();
            }
            if self.tab != MainTab::General {
                self.general.leave();
            }
            match self.tab {
                MainTab::Status => {
                    let view = StatusView {
                        jobs,
                        queue,
                        archive_root: self.draft.base().archive.root(),
                        lang,
                        theme,
                    };
                    if let Some(a) = self.status.draw(ui, view) {
                        action = Some(WindowAction::Status(a));
                    }
                }
                MainTab::Microphones => {
                    let measure = shown && !recording;
                    self.mics
                        .draw(ui, &mut self.draft, devices, measure, lang, theme);
                }
                MainTab::Destinations => {
                    let view = DestinationsView {
                        problems: &self.problems,
                        waiting,
                        lang,
                        theme,
                    };
                    self.dests.draw(ui, &mut self.draft, &mut self.stored, view);
                }
                MainTab::Transcription => {
                    let view = TranscriptionView {
                        problems: &self.problems,
                        to_control,
                        lang,
                        theme,
                    };
                    self.transcription
                        .draw(ui, &mut self.draft, &mut self.stored, view);
                }
                MainTab::Storage => {
                    let view = StorageView {
                        problems: &self.problems,
                        moving,
                        owner,
                        lang,
                        theme,
                    };
                    if tab_storage::draw(ui, &mut self.draft, view)
                        == Some(StorageAction::CancelMove)
                    {
                        action = Some(WindowAction::CancelMove);
                    }
                }
                MainTab::General => self.general.draw(ui, &mut self.draft, lang, theme),
            }
        });
        // After the panels, so this frame's edits are seen now.
        self.validate_live(ui.ctx());
        action
    }
}

/// The tab list on the left; a click selects a tab. Returns where each tab's label went.
fn tab_panel(ui: &mut egui::Ui, current: &mut MainTab, lang: Lang) -> Vec<egui::Rect> {
    let mut rects = Vec::new();
    egui::Panel::left("main_tabs")
        .resizable(false)
        .show(ui, |ui| {
            // Never wrap a name: the panel then widens to the longest one. (A wrapped name fits
            // the width it got once, e.g. while the window was still tiny, so it would stay narrow.)
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
            for tab in TABS {
                let response = ui.selectable_label(*current == tab, tab_label(lang, tab));
                if response.clicked() {
                    *current = tab;
                }
                rects.push(response.rect);
            }
        });
    rects
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tab_names_stay_on_one_line_after_a_narrow_start_and_a_language_switch() {
        let ctx = egui::Context::default();
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(900.0, 640.0),
            )),
            ..Default::default()
        };
        // The window is first laid out tiny (still hidden or opening), then at its size.
        let narrow = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(40.0, 640.0),
            )),
            ..Default::default()
        };
        for _ in 0..2 {
            let mut tab = MainTab::Status;
            let mut out = ctx.run_ui(narrow.clone(), |ui| {
                tab_panel(ui, &mut tab, Lang::Pl);
            });
            out.textures_delta.clear();
        }
        let mut tab = MainTab::Status;
        let mut pass = |lang| {
            let mut rects = Vec::new();
            let mut out = ctx.run_ui(input.clone(), |ui| rects = tab_panel(ui, &mut tab, lang));
            out.textures_delta.clear();
            rects
        };
        // The panel settles over a few passes; then switch the language.
        for lang in [Lang::Pl, Lang::Pl, Lang::Pl, Lang::En, Lang::En, Lang::En] {
            let rects = pass(lang);
            let line = ctx.global_style().spacing.interact_size.y;
            for (tab, r) in TABS.iter().zip(&rects) {
                assert!(
                    r.height() < line * 1.5,
                    "{lang:?} {tab:?}: {} px tall, one line is {line} px",
                    r.height()
                );
            }
        }
    }

    #[test]
    fn validation_waits_while_typing() {
        let t0 = Instant::now();
        let mut d = Debouncer::new(VALIDATE_DELAY);
        d.touch(t0);
        let later = t0 + VALIDATE_DELAY * 2;
        assert!(!validation_due(&mut d, later, true), "not while typing");
        assert!(d.deadline().is_some(), "still pending");
        assert!(validation_due(&mut d, later, false), "once typing ends");
        assert!(!validation_due(&mut d, later, false), "once");
    }

    #[test]
    fn low_space_shows_in_the_banner() {
        const GB: u64 = 1_000_000_000;
        let (warn, block) = (360 * GB, 300 * GB);
        for lang in [Lang::En, Lang::Pl] {
            let w = disk_item(lang, DiskStatus::Warn, Some(356 * GB), warn, block).expect("warn");
            assert!(!w.error);
            assert_eq!(w.tab, MainTab::Storage);
            assert!(
                w.text.contains("356") && w.text.contains("360"),
                "{}",
                w.text
            );
            let b = disk_item(lang, DiskStatus::Block, Some(200 * GB), warn, block).expect("block");
            assert!(b.error);
            assert!(
                b.text.contains("200") && b.text.contains("300"),
                "{}",
                b.text
            );
            assert_eq!(
                disk_item(lang, DiskStatus::Ok, Some(500 * GB), warn, block),
                None
            );
            assert_eq!(disk_item(lang, DiskStatus::Warn, None, warn, block), None);
            // An error goes first, a warning after the errors.
            let items = banner(lang, &[Problem::ArchiveUnbounded], None, Some(b.clone()));
            assert_eq!(items[0], b);
        }
    }

    #[test]
    fn problems_point_to_the_tab_that_fixes_them() {
        use Problem::*;
        for (p, tab) in [
            (SecretStoreUnavailable, MainTab::Transcription),
            (ApiKeyMissing, MainTab::Transcription),
            (TranscriptionLanguageInvalid, MainTab::Transcription),
            (TranscriptionUrlInvalid, MainTab::Transcription),
            (MaxRecordingOutOfRange, MainTab::Transcription),
            (ActiveDestinationMissing, MainTab::Destinations),
            (DuplicateDestinationId, MainTab::Destinations),
            (WebhookUrlMissing, MainTab::Destinations),
            (WebhookUrlInvalid, MainTab::Destinations),
            (WebhookUrlInsecureHttp, MainTab::Destinations),
            (DestinationUrlUnexpectedHost, MainTab::Destinations),
            (DestinationSecretMissing, MainTab::Destinations),
            (NoPreferredMicrophone, MainTab::Microphones),
            (WorkDirNotWritable, MainTab::Storage),
            (WorkDirNetwork, MainTab::Storage),
            (WorkDirCloudSynced, MainTab::Storage),
            (ArchiveDirNotWritable, MainTab::Storage),
            (ArchiveDirNetwork, MainTab::Storage),
            (ArchiveDirCloudSynced, MainTab::Storage),
            (ArchiveUnbounded, MainTab::Storage),
            (WarnNotAboveBlock { warn: 1, block: 2 }, MainTab::Storage),
        ] {
            assert_eq!(problem_tab(&p), tab, "{p:?}");
        }
    }

    #[test]
    fn banner_lists_errors_first_with_their_tabs() {
        let warning = Problem::ArchiveUnbounded;
        let error = Problem::ApiKeyMissing;
        assert_eq!(warning.severity(), Severity::Warning);
        assert_eq!(error.severity(), Severity::Error);
        let items = banner(
            Lang::En,
            &[warning.clone(), error.clone()],
            Some(HotkeyIssue::InUse),
            None,
        );
        let summary: Vec<(bool, MainTab)> = items.iter().map(|i| (i.error, i.tab)).collect();
        assert_eq!(
            summary,
            [
                (true, MainTab::General),
                (true, MainTab::Transcription),
                (false, MainTab::Storage)
            ]
        );
        assert_eq!(items[1].text, i18n::problem(Lang::En, &error));
        assert_eq!(
            items[0].text,
            i18n::hotkey_issue(Lang::En, HotkeyIssue::InUse)
        );
        assert!(banner(Lang::Pl, &[], None, None).is_empty());
    }

    #[test]
    fn every_tab_has_a_label_in_both_languages() {
        for lang in [Lang::En, Lang::Pl] {
            let labels: std::collections::HashSet<_> =
                TABS.iter().map(|&t| tab_label(lang, t)).collect();
            assert_eq!(labels.len(), TABS.len(), "{lang:?}");
        }
    }
}
