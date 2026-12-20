//! Windows notifications (§6.7): what the user is told, and in which words, and the
//! notifier thread that shows them (a toast, or a tray balloon when toasts fail).
//!
//! A notice never carries note content: no transcript, no file path, no job id.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender};
use scribehook_core::archive;
use scribehook_core::audio::AudioError;
use scribehook_core::jobs::FailureClass;
use scribehook_core::pipeline::WorkerEvent;
use scribehook_core::settings::Settings;

use crate::controller;
use crate::i18n::{self, Lang, T};
use crate::win::toast::{self, BalloonTarget};

/// The notifier thread's name.
const NOTIFY_THREAD: &str = "notify";
/// How long a failure notice waits for others of its kind (a shared cause fails many
/// notes at once).
const GROUP_FOR: Duration = Duration::from_secs(3);

/// Everything the app tells the user outside its windows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Notice {
    /// A note reached its destination (shown only with `notify_on_success`).
    Delivered,
    /// `n` notes stopped for the same reason and wait for the user.
    Failed { class: FailureClass, n: usize },
    /// `n` notes were delivered but could not be archived; they are tried again later.
    ArchiveFailed { n: usize },
    /// The microphone disappeared while recording; what was recorded is queued.
    DeviceLost,
    /// The recording limit stopped a recording; it is queued.
    LimitReached,
    /// Free space fell below the block threshold while recording; it is queued.
    DiskBlockedStopped,
    /// Free space is below the warning threshold; `archive_bytes` is what the archive
    /// holds (0: no archive or not known), which the user may decide to clear.
    DiskLow { archive_bytes: u64 },
    /// `n` failed recordings are older than the reminder period.
    FailedOverdue { n: usize },
    /// The recording ended on an error; what was recorded is queued.
    RecordingInterrupted(AudioError),
    /// The recording could not start; nothing was kept.
    RecordingFailed(AudioError),
    /// The hotkey was pressed but the settings have errors (the Status tab opens).
    ConfigIncomplete,
    /// The hotkey was pressed while the job queue moves; nothing was recorded.
    QueueMoving,
    /// A recording could not be queued yet; it is kept and queued by the next start.
    RecordingNotQueued,
    /// The settings file was damaged and a backup was used.
    SettingsRecovered,
    /// Some settings were not understood: they keep their defaults, and a copy of the
    /// file was kept (`copied`), or could not be.
    SettingsPartlyRead { copied: bool },
    /// A newer version wrote the settings: they are used as far as understood and not
    /// saved over.
    SettingsNewer,
    /// The working folder could not be used; the default one is used until it is fixed.
    WorkDirFallback,
    /// Another process uses the chosen working folder; the default one is used.
    WorkDirInUse,
    /// A thread panicked (the app may stop working); recordings on disk are kept.
    Panic,
    /// The app started in the tray (no window) and `hotkey` records.
    Started { hotkey: String },
}

impl From<controller::Notice> for Notice {
    fn from(n: controller::Notice) -> Self {
        use controller::Notice as C;
        match n {
            C::ConfigIncomplete => Notice::ConfigIncomplete,
            // The notifier fills in the archive size (it reads the archive folder).
            C::DiskLow => Notice::DiskLow { archive_bytes: 0 },
            C::MicLost => Notice::DeviceLost,
            C::LimitReached => Notice::LimitReached,
            C::DiskFull => Notice::DiskBlockedStopped,
            C::RecordingInterrupted(e) => Notice::RecordingInterrupted(e),
            C::RecordingFailed(e) => Notice::RecordingFailed(e),
            C::FailedOverdue { n } => Notice::FailedOverdue { n },
            C::QueueMoving => Notice::QueueMoving,
            C::RecordingNotQueued => Notice::RecordingNotQueued,
        }
    }
}

impl Notice {
    /// The variant's name only, for the log.
    pub fn name(&self) -> &'static str {
        match self {
            Notice::Delivered => "Delivered",
            Notice::Failed { .. } => "Failed",
            Notice::ArchiveFailed { .. } => "ArchiveFailed",
            Notice::DeviceLost => "DeviceLost",
            Notice::LimitReached => "LimitReached",
            Notice::DiskBlockedStopped => "DiskBlockedStopped",
            Notice::DiskLow { .. } => "DiskLow",
            Notice::FailedOverdue { .. } => "FailedOverdue",
            Notice::RecordingInterrupted(_) => "RecordingInterrupted",
            Notice::RecordingFailed(_) => "RecordingFailed",
            Notice::ConfigIncomplete => "ConfigIncomplete",
            Notice::QueueMoving => "QueueMoving",
            Notice::RecordingNotQueued => "RecordingNotQueued",
            Notice::SettingsRecovered => "SettingsRecovered",
            Notice::SettingsPartlyRead { .. } => "SettingsPartlyRead",
            Notice::SettingsNewer => "SettingsNewer",
            Notice::WorkDirFallback => "WorkDirFallback",
            Notice::WorkDirInUse => "WorkDirInUse",
            Notice::Panic => "Panic",
            Notice::Started { .. } => "Started",
        }
    }

    /// The notice for a pipeline event, if it has one. A retry has none: the tray shows
    /// it, and while offline a notice per retry would never stop.
    pub fn from_worker(ev: &WorkerEvent) -> Option<Notice> {
        match ev {
            WorkerEvent::Delivered { .. } => Some(Notice::Delivered),
            WorkerEvent::Failed { class, .. } => Some(Notice::Failed {
                class: *class,
                n: 1,
            }),
            WorkerEvent::ArchiveError { .. } => Some(Notice::ArchiveFailed { n: 1 }),
            WorkerEvent::Retrying { .. } | WorkerEvent::QueueChanged { .. } => None,
        }
    }
}

/// The title and body of `n` in `lang`. Never note content.
pub fn render(lang: Lang, n: &Notice) -> (String, String) {
    i18n::notice(lang, n)
}

/// The notice for a start with the window shown (`window_shown`) or not: none with the
/// window, which shows the app runs, nor when the user turned it off.
pub fn start_notice(window_shown: bool, s: &Settings) -> Option<Notice> {
    (!window_shown && s.notify_on_start).then(|| Notice::Started {
        hotkey: s.hotkey.clone(),
    })
}

/// Whether `n` is shown: a delivery only when the user asked for it.
pub fn should_show(n: &Notice, notify_on_success: bool) -> bool {
    *n != Notice::Delivered || notify_on_success
}

/// One notice to show.
struct Request {
    notice: Notice,
    lang: Lang,
    /// The archive, for the low-space notice (its size and an "Open archive" button).
    archive_root: Option<PathBuf>,
}

/// Shows notices on its own thread: a toast can wait on the shell, and the low-space
/// notice reads the archive's size. Dropping it ends the thread once the queue is empty.
pub struct Notifier {
    requests: Sender<Request>,
    /// Disconnected when the thread ends.
    finished: Receiver<()>,
}

impl Notifier {
    /// Starts the thread; `balloon` is where notices go when toasts fail.
    ///
    /// # Errors
    /// The thread could not be started.
    pub fn spawn(balloon: Option<BalloonTarget>) -> std::io::Result<Notifier> {
        let (requests, rx) = crossbeam_channel::unbounded();
        let (done, finished) = crossbeam_channel::bounded::<()>(0);
        std::thread::Builder::new()
            .name(NOTIFY_THREAD.into())
            .spawn(move || {
                run(&rx, balloon);
                drop(done);
            })?;
        Ok(Notifier { requests, finished })
    }

    /// Lets the thread show what is queued, waiting at most `wait` (the process is about
    /// to exit, which would cut it short).
    pub fn shutdown(self, wait: Duration) {
        let Notifier { requests, finished } = self;
        drop(requests);
        let _ = finished.recv_timeout(wait);
    }

    /// Shows `notice` in `lang`; `archive_root` is the archive (when it is on).
    pub fn show(&self, notice: Notice, lang: Lang, archive_root: Option<PathBuf>) {
        let _ = self.requests.send(Request {
            notice,
            lang,
            archive_root,
        });
    }
}

/// Failure notices held for [`GROUP_FOR`], one per kind (a failure class, or the
/// archive), each counting the notes it stands for.
#[derive(Default)]
struct Groups {
    /// Each held notice with when it is shown, in the order they came.
    held: Vec<(Request, Instant)>,
}

impl Groups {
    /// Holds `r` when it is a failure notice, counted into one of its kind already held;
    /// any other notice is given back, to be shown now.
    fn add(&mut self, mut r: Request, now: Instant) -> Option<Request> {
        let Some(&mut more) = count_of(&mut r.notice) else {
            return Some(r);
        };
        let same = |held: &Notice| match (held, &r.notice) {
            (Notice::Failed { class: a, .. }, Notice::Failed { class: b, .. }) => a == b,
            (Notice::ArchiveFailed { .. }, Notice::ArchiveFailed { .. }) => true,
            _ => false,
        };
        match self.held.iter_mut().find(|(h, _)| same(&h.notice)) {
            Some((h, _)) => {
                if let Some(n) = count_of(&mut h.notice) {
                    *n += more;
                }
                // The language of the latest, as for any notice shown now.
                h.lang = r.lang;
            }
            None => self.held.push((r, now + GROUP_FOR)),
        }
        None
    }

    /// When the next held notice is due.
    fn deadline(&self) -> Option<Instant> {
        self.held.iter().map(|(_, due)| *due).min()
    }

    /// The held notices due at `now`, or all of them with `None`.
    fn take_due(&mut self, now: Option<Instant>) -> Vec<Request> {
        let (due, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut self.held)
            .into_iter()
            .partition(|(_, due)| now.is_none_or(|now| *due <= now));
        self.held = kept;
        due.into_iter().map(|(r, _)| r).collect()
    }
}

/// The number of notes a failure notice stands for; `None` for any other notice.
fn count_of(n: &mut Notice) -> Option<&mut usize> {
    match n {
        Notice::Failed { n, .. } | Notice::ArchiveFailed { n } => Some(n),
        _ => None,
    }
}

/// The notifier thread: toasts until one fails, tray balloons from then on (logged once).
/// Failure notices are grouped (see [`Groups`]); the rest are shown as they come.
fn run(requests: &Receiver<Request>, balloon: Option<BalloonTarget>) {
    toast::init_winrt();
    tracing::info!(balloon_fallback = balloon.is_some(), "notifier started");
    let mut toasts = match toast::register_app_id() {
        Ok(()) => true,
        Err(e) => {
            tracing::warn!(
                code = e.code().0,
                "toast app id not registered; using tray balloons"
            );
            false
        }
    };
    let mut groups = Groups::default();
    loop {
        let next = match groups.deadline() {
            Some(due) => match requests.recv_deadline(due) {
                Ok(r) => Some(r),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => break,
            },
            None => match requests.recv() {
                Ok(r) => Some(r),
                Err(_) => break,
            },
        };
        let now = Instant::now();
        let shown_now = next.and_then(|r| groups.add(r, now));
        for r in shown_now.into_iter().chain(groups.take_due(Some(now))) {
            show(r, &mut toasts, balloon);
        }
    }
    // The app is ending: what is held is shown at once.
    for r in groups.take_due(None) {
        show(r, &mut toasts, balloon);
    }
}

/// Shows one notice: a toast while they work, a tray balloon once one failed.
fn show(r: Request, toasts: &mut bool, balloon: Option<BalloonTarget>) {
    let Request {
        mut notice,
        lang,
        archive_root,
    } = r;
    let open_archive = match (&mut notice, &archive_root) {
        (Notice::DiskLow { archive_bytes }, Some(root)) => {
            // A missing archive holds nothing; an unreadable one is left out.
            *archive_bytes = archive::total_bytes(root).unwrap_or(0);
            Some(toast::file_uri(root))
        }
        _ => None,
    };
    let (title, body) = render(lang, &notice);
    let button = open_archive
        .as_deref()
        .map(|uri| (i18n::t(lang, T::OpenArchive), uri));
    if let Some(e) = toast::show_notice(&title, &body, button, *toasts, balloon) {
        tracing::warn!(code = e.code().0, "toast failed; using tray balloons");
        *toasts = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use scribehook_core::jobs::JobId;

    fn request(notice: Notice) -> Request {
        Request {
            notice,
            lang: Lang::En,
            archive_root: None,
        }
    }

    fn notices(rs: Vec<Request>) -> Vec<Notice> {
        rs.into_iter().map(|r| r.notice).collect()
    }

    #[test]
    fn failures_of_one_kind_are_shown_as_one_counted_notice_and_others_at_once() {
        let t = Instant::now();
        let failed = |class| Notice::Failed { class, n: 1 };
        let mut g = Groups::default();
        assert!(g.add(request(failed(FailureClass::Config)), t).is_none());
        assert!(g.add(request(Notice::ArchiveFailed { n: 1 }), t).is_none());
        assert!(g.add(request(failed(FailureClass::Content)), t).is_none());
        let later = t + Duration::from_secs(1);
        assert!(
            g.add(request(failed(FailureClass::Config)), later)
                .is_none()
        );
        assert!(
            g.add(request(failed(FailureClass::Config)), later)
                .is_none()
        );
        assert!(
            g.add(request(Notice::ArchiveFailed { n: 1 }), later)
                .is_none()
        );
        // Anything else is not held.
        let now = g.add(request(Notice::Panic), later).map(|r| r.notice);
        assert_eq!(now, Some(Notice::Panic));

        assert_eq!(g.deadline(), Some(t + GROUP_FOR));
        assert!(g.take_due(Some(t + GROUP_FOR / 2)).is_empty());
        assert_eq!(
            notices(g.take_due(Some(t + GROUP_FOR))),
            vec![
                Notice::Failed {
                    class: FailureClass::Config,
                    n: 3
                },
                Notice::ArchiveFailed { n: 2 },
                failed(FailureClass::Content),
            ]
        );
        assert_eq!(g.deadline(), None);
    }

    #[test]
    fn held_failures_are_all_shown_when_the_app_ends() {
        let t = Instant::now();
        let mut g = Groups::default();
        g.add(request(Notice::ArchiveFailed { n: 1 }), t);
        assert_eq!(
            notices(g.take_due(None)),
            vec![Notice::ArchiveFailed { n: 1 }]
        );
    }

    /// One of every notice; the match makes a new variant fail to compile until it is
    /// listed here.
    fn every_notice() -> Vec<Notice> {
        let all = vec![
            Notice::Delivered,
            Notice::Failed {
                class: FailureClass::Config,
                n: 1,
            },
            Notice::Failed {
                class: FailureClass::Content,
                n: 1,
            },
            Notice::Failed {
                class: FailureClass::Exhausted,
                n: 1,
            },
            Notice::Failed {
                class: FailureClass::Config,
                n: 3,
            },
            Notice::Failed {
                class: FailureClass::Content,
                n: 5,
            },
            Notice::ArchiveFailed { n: 1 },
            Notice::ArchiveFailed { n: 2 },
            Notice::ArchiveFailed { n: 12 },
            Notice::DeviceLost,
            Notice::LimitReached,
            Notice::DiskBlockedStopped,
            Notice::DiskLow { archive_bytes: 0 },
            Notice::DiskLow {
                archive_bytes: 3_400_000_000,
            },
            Notice::FailedOverdue { n: 1 },
            Notice::FailedOverdue { n: 5 },
            Notice::RecordingInterrupted(AudioError::MicNotResponding),
            Notice::RecordingFailed(AudioError::DeviceNotFound),
            Notice::ConfigIncomplete,
            Notice::QueueMoving,
            Notice::RecordingNotQueued,
            Notice::SettingsRecovered,
            Notice::SettingsPartlyRead { copied: true },
            Notice::SettingsPartlyRead { copied: false },
            Notice::SettingsNewer,
            Notice::WorkDirFallback,
            Notice::WorkDirInUse,
            Notice::Panic,
            Notice::Started {
                hotkey: "Ctrl+Alt+R".into(),
            },
        ];
        for n in &all {
            match n {
                Notice::Delivered
                | Notice::Failed { .. }
                | Notice::ArchiveFailed { .. }
                | Notice::DeviceLost
                | Notice::LimitReached
                | Notice::DiskBlockedStopped
                | Notice::DiskLow { .. }
                | Notice::FailedOverdue { .. }
                | Notice::RecordingInterrupted(_)
                | Notice::RecordingFailed(_)
                | Notice::ConfigIncomplete
                | Notice::QueueMoving
                | Notice::RecordingNotQueued
                | Notice::SettingsRecovered
                | Notice::SettingsPartlyRead { .. }
                | Notice::SettingsNewer
                | Notice::WorkDirFallback
                | Notice::WorkDirInUse
                | Notice::Panic
                | Notice::Started { .. } => {}
            }
        }
        all
    }

    #[test]
    fn start_notice_only_without_a_window_and_when_wanted() {
        let mut s = Settings {
            hotkey: "Ctrl+Alt+R".into(),
            ..Settings::default()
        };
        let want = Some(Notice::Started {
            hotkey: "Ctrl+Alt+R".into(),
        });
        assert_eq!(start_notice(false, &s), want);
        assert_eq!(start_notice(true, &s), None, "the window shows it runs");
        s.notify_on_start = false;
        assert_eq!(start_notice(false, &s), None, "turned off");
    }

    #[test]
    fn success_notice_respects_flag() {
        assert!(!should_show(&Notice::Delivered, false));
        assert!(should_show(&Notice::Delivered, true));
        for n in every_notice().iter().filter(|n| **n != Notice::Delivered) {
            assert!(should_show(n, false), "{n:?}");
        }
    }

    #[test]
    fn notices_never_contain_transcript() {
        // What a job carries: its id and its transcript. Neither may reach a notice built
        // from that job's events.
        let id = JobId::from_u128(0x0123_4567_89ab_cdef_0123_4567_89ab_cdef);
        let transcript = "SENTINEL-TRANSCRIPT-7f3a";
        let events = [
            WorkerEvent::Delivered { id },
            WorkerEvent::Failed {
                id,
                class: FailureClass::Content,
            },
            WorkerEvent::ArchiveError { id },
            WorkerEvent::Retrying { id, at: Utc::now() },
        ];
        let notices = events.iter().filter_map(Notice::from_worker);
        for n in notices.chain(every_notice()) {
            for lang in [Lang::En, Lang::Pl] {
                let (title, body) = render(lang, &n);
                for text in [&title, &body] {
                    assert!(!text.contains(transcript), "{n:?}");
                    assert!(!text.contains(&id.to_string()), "{n:?}");
                }
            }
        }
    }

    #[test]
    fn render_covers_every_notice_in_both_languages() {
        for n in every_notice() {
            let (en_title, en_body) = render(Lang::En, &n);
            let (pl_title, pl_body) = render(Lang::Pl, &n);
            for text in [&en_title, &en_body, &pl_title, &pl_body] {
                assert!(!text.trim().is_empty(), "{n:?}");
            }
            assert_ne!(
                (en_title, en_body),
                (pl_title, pl_body),
                "{n:?} not translated"
            );
        }
        // The archive size is given when known, and the count of overdue recordings.
        let (_, body) = render(
            Lang::En,
            &Notice::DiskLow {
                archive_bytes: 3_400_000_000,
            },
        );
        assert!(body.contains("3.4 GB"), "{body}");
        let (_, body) = render(Lang::Pl, &Notice::FailedOverdue { n: 5 });
        assert!(body.contains('5'), "{body}");
        // The start notice names the shortcut to press.
        for lang in [Lang::En, Lang::Pl] {
            let (_, body) = render(
                lang,
                &Notice::Started {
                    hotkey: "Ctrl+Alt+R".into(),
                },
            );
            assert!(body.contains("Ctrl+Alt+R"), "{body}");
        }
    }
}
