//! UI texts in English and Polish (spec §6.8b).
//!
//! Every user-facing string of the app comes from here. Each language implements
//! [`Catalog`]: a fixed text per [`T`] key (an exhaustive `match`, no catch-all arm) and
//! one method per core code family. A key or method missing in either language is a
//! compile error, never an empty string at run time. The language is always passed
//! explicitly; there is no global.

mod en;
mod pl;

use crate::notify::Notice;
use scribehook_core::audio::AudioError;
use scribehook_core::errors::{ErrorClass, Stage, StageError};
use scribehook_core::jobs::{FailureClass, JobState};
use scribehook_core::settings::{MicGroup, UiLanguage};
use scribehook_core::validate::Problem;

/// A UI language with a translation. The default is English (the app's default, §6.8b).
/// A new language is a variant here, in [`Lang::ALL`] and in the tables of its methods,
/// plus its catalog: the settings store any tag already.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[repr(u8)]
pub enum Lang {
    /// English.
    #[default]
    En,
    /// Polish.
    Pl,
}

impl Lang {
    /// Every language, in selector order; the index of each is its `as u8`.
    pub const ALL: [Lang; 2] = [Lang::En, Lang::Pl];

    /// Its BCP-47 tag, as the settings store it.
    pub fn tag(self) -> &'static str {
        match self {
            Lang::En => "en",
            Lang::Pl => "pl",
        }
    }

    /// Its Windows primary language id (`PRIMARYLANGID`: `LANG_ENGLISH`, `LANG_POLISH`).
    fn primary_lang_id(self) -> u16 {
        match self {
            Lang::En => 0x09,
            Lang::Pl => 0x15,
        }
    }

    /// Its name in the language selector.
    pub fn name(self) -> T {
        match self {
            Lang::En => T::LanguageEnglish,
            Lang::Pl => T::LanguagePolish,
        }
    }

    /// The language a BCP-47 tag names, by its primary subtag (`pl-PL` is Polish), if
    /// it has a translation.
    pub fn from_tag(tag: &str) -> Option<Lang> {
        let primary = tag.split(['-', '_']).next().unwrap_or_default();
        Self::ALL
            .into_iter()
            .find(|l| l.tag().eq_ignore_ascii_case(primary))
    }

    /// The language `as u8` gave; English for any other number.
    pub fn from_index(n: u8) -> Lang {
        Self::ALL.get(usize::from(n)).copied().unwrap_or_default()
    }
}

/// `PRIMARYLANGID`: the low 10 bits of a LANGID.
const PRIMARY_LANG_MASK: u16 = 0x3ff;

/// Resolves the settings choice: `system` is the language of the Windows UI language
/// (`PRIMARYLANGID(system_ui_lang_id)`) when it has a translation; a tag without one,
/// or any other Windows language, is English.
pub fn resolve(choice: &UiLanguage, system_ui_lang_id: u16) -> Lang {
    if choice.is_system() {
        let primary = system_ui_lang_id & PRIMARY_LANG_MASK;
        return Lang::ALL
            .into_iter()
            .find(|l| l.primary_lang_id() == primary)
            .unwrap_or_default();
    }
    Lang::from_tag(choice.as_str()).unwrap_or_default()
}

/// [`resolve`] against the current Windows UI language.
pub fn resolve_ui(choice: &UiLanguage) -> Lang {
    resolve(choice, system_ui_lang_id())
}

/// The Windows UI language of the current user (`GetUserDefaultUILanguage`).
pub fn system_ui_lang_id() -> u16 {
    // SAFETY: no preconditions; returns a LANGID.
    unsafe { windows::Win32::Globalization::GetUserDefaultUILanguage() }
}

/// Defines the key enum and its `ALL` list from one list, so they cannot drift apart.
macro_rules! keys {
    ($($(#[$m:meta])* $k:ident),+ $(,)?) => {
        /// A fixed UI text.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum T { $($(#[$m])* $k),+ }
        impl T {
            /// Every key, in declaration order.
            pub const ALL: &'static [T] = &[$(T::$k),+];
        }
    };
}

keys! {
    // Tray menu
    TrayRecord, TrayStop, TrayRetryAll, TrayOpenFolder, TraySettings, TrayOpenLog,
    TrayResetWidget, TrayQuit,
    // Widget
    WidgetStarting, WidgetRec, WidgetSaved, WidgetStopSend, WidgetDiscard,
    // Main window tabs
    TabStatus, TabMicrophones, TabTranscription, TabDestinations, TabStorage, TabGeneral,
    // Common buttons
    Save, Revert, Close, Cancel, Delete, Retry, RetryAll, Test, Add, Yes, No, DeleteQuestion,
    OpenFolder,
    // Problems banner
    ProblemsHeading, NoProblems, SeverityError, SeverityWarning,
    // Labels
    UnnamedDevice, LanguageSystem, LanguageEnglish, LanguagePolish,
    // Shortcut problems
    HotkeyUnparsable, HotkeyInUse, HotkeyUnavailable,
    // Main window
    GoTo, UnsavedChanges, SaveFailedSecret, SaveFailedFile, SaveCleanupFailed, AutostartFailed,
    SettingsUnreadable, SettingsNewer,
    // Microphones tab
    MicsHint, MicPrefer, MicMakeNeutral, MicBlock, MicUnblock, MoveUp, MoveDown, MicDisconnected,
    // Destinations tab
    KindGeneric, UnnamedDestination, DestActive, DestNewName, DestName, DestKind, WebhookUrl, AuthModeLabel,
    DestTimeout, DestTimeoutHint, MayHaveArrived, FollowRedirects, FollowRedirectsHint,
    AuthNone, AuthHmac, AuthHeaderToken, AuthHeaderName, SigningSecret, AuthToken, SetActive,
    ConfirmDeleteDestination, DeleteActiveRefused, SaveBeforeTest, TestSending, TestDelivered,
    HintN8nNotFound, HintWebhookNotFound, HintWebhookMethod, HintWebhookRefused, HintWebhookRedirect,
    // Transcription tab
    ApiKeyLabel, TranscriptionLanguage, LanguageAutoHint, LanguageDetect, OtherChoice, ModelId,
    TagAudioEvents, AdvancedHeading, ServiceUrl, ServiceUrlHint,
    QualityLabel, Quality16, Quality24, Quality48, QualityHint16, QualityHint24, QualityHint48,
    MaxRecording, Minutes, TestTranscription, TestTranscriptionHint, TestRecording,
    TestTranscribing, TranscriptHeading, TestBusy, TestNoMicrophone, TestNoAudio,
    TestTempFolder, TestCancelled,
    // Storage tab
    WorkFolder, ArchiveFolder, Change, ArchiveEnabled, ArchiveMaxDays, ArchiveMaxEntries,
    NoLimitHint, DiskWarnBelow, BlockModeLabel, BlockFixed, BlockFromLimit,
    BlockComputed, MovingQueue, MoveAfterRecording, MoveFailed, WorkDirRejected,
    WorkDirInUse, NoWorkDir,
    // General tab
    UiLanguageLabel, ThemeLabel, ThemeFollowSystem, ThemeFixed, ThemeForLight, ThemeForDark,
    HotkeyLabel, HotkeyPress, HotkeyHint, FailedReminder, GiveUpAfter,
    SourceLabel, SourceHint, Autostart, StartMinimized, CloseToTray, NotifyOnSuccess, NotifyOnStart,
    AboutHeading, Version,
    // Status tab
    QueueHeading, QueueEmpty, ColRecorded, ColLength, ColState, ColProblem, ColNextAttempt,
    DeleteAllFailed, ArchiveHeading, ArchiveOff, ArchiveEmpty, ArchiveLoading,
    ArchiveUnreadable, ArchiveDeleteFailed, ColDelivered, ClearArchive, Refresh, Newer, Older,
    OpenLog, OpenWorkFolder, Open,
    // Dialog windows
    MissingMicTitle, MissingMicBody, ConnectedMicrophones, NoMicrophones, MicrophoneSettings,
    MakePreferred,
    DiskBlockedTitle,
    // Notifications
    OpenArchive,
    // Secret fields
    SecretSaved, SecretNotSet, SecretWillBeRemoved, SecretRemove, SecretKeep, SecretShow, SecretHide, ShortDeviceNames,
}

/// Everything one language provides. A new key or core code is added to every language
/// or the crate does not compile.
pub trait Catalog {
    /// The fixed text of `key`.
    fn text(&self, key: T) -> &'static str;
    /// One sentence per settings problem, parameters filled in.
    fn problem(&self, p: &Problem) -> String;
    /// The name of a pipeline stage.
    fn stage(&self, s: Stage) -> &'static str;
    /// What an error class means for the user.
    fn error_class(&self, c: ErrorClass) -> &'static str;
    /// Why a job failed.
    fn failure(&self, f: FailureClass) -> &'static str;
    /// An audio failure as one sentence.
    fn audio_error(&self, e: &AudioError) -> String;
    /// A microphone group name.
    fn mic_group(&self, g: MicGroup) -> &'static str;
    /// A job state name.
    fn job_state(&self, s: JobState) -> &'static str;
    /// "Queue (N pending, M errors)" for the tray menu (spec §6.7).
    fn queue_summary(&self, pending: usize, failed: usize) -> String;
    /// `n` (> 0) queued recordings are addressed to a destination about to be deleted.
    fn jobs_of_deleted_destination(&self, n: usize) -> String;
    /// `n` (> 0) job folders could not be read: their notes stay on disk.
    fn unreadable_jobs(&self, n: usize) -> String;
    /// The offer of `name`, a connected device with a preferred microphone's name.
    fn same_name_offer(&self, name: &str) -> String;
    /// The shortcut types `c` on this keyboard (see [`hotkey_types`]).
    fn hotkey_types(&self, c: char) -> String;
    /// Decimal separator for [`format_bytes`].
    fn decimal_separator(&self) -> char;
    /// The question asked before `action`, counts filled in.
    fn confirm(&self, action: ConfirmAction) -> String;
    /// "`n` notes, `size`" for the archive.
    fn archive_summary(&self, n: usize, size: &str) -> String;
    /// Recording did not start: only `free` is left, it needs `block`.
    fn disk_blocked(&self, free: &str, block: &str) -> String;
    /// Free space is low: `free` is left, below `limit` (the warning, or the recording
    /// block when `blocked`).
    fn low_space(&self, free: &str, limit: &str, blocked: bool) -> String;
    /// The title and body of a notification.
    fn notice(&self, n: &Notice) -> (String, String);
}

/// An action that is confirmed first (spec §6.2a: every deletion, and quitting with work
/// left, §6.6).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfirmAction {
    /// Delete one failed recording.
    DeleteOne,
    /// Delete every failed recording (`n` of them).
    DeleteFailed {
        /// How many.
        n: usize,
    },
    /// Delete one archived note.
    DeleteArchived,
    /// Delete every archived note (`n` of them).
    ClearArchive {
        /// How many.
        n: usize,
    },
    /// Quit while a recording runs, recordings wait to be sent or settings are unsaved.
    QuitWithWork {
        /// Recordings waiting to be sent.
        pending: usize,
        /// A recording is in progress.
        recording: bool,
        /// The settings window has unsaved changes.
        unsaved: bool,
    },
}

fn catalog(lang: Lang) -> &'static dyn Catalog {
    match lang {
        Lang::En => &en::En,
        Lang::Pl => &pl::Pl,
    }
}

/// The fixed text of `key` in `lang`.
pub fn t(lang: Lang, key: T) -> &'static str {
    catalog(lang).text(key)
}

/// A settings problem as one sentence.
pub fn problem(lang: Lang, p: &Problem) -> String {
    catalog(lang).problem(p)
}

/// A stage failure: stage, class and HTTP status. The free-text `detail` is never shown
/// (it is English and meant for logs).
pub fn stage_error(lang: Lang, e: &StageError) -> String {
    let c = catalog(lang);
    let base = format!("{}: {}", c.stage(e.stage), c.error_class(e.class));
    match e.http_status {
        Some(status) => format!("{base} (HTTP {status})"),
        None if e.may_have_arrived() => format!("{base} — {}", t(lang, T::MayHaveArrived)),
        None => base,
    }
}

/// What to do about a failed delivery to a destination of `kind`, for the statuses that
/// have one clear cause; `None` otherwise (the stage error alone says enough).
pub fn delivery_hint(
    lang: Lang,
    e: &StageError,
    kind: scribehook_core::destination::DestinationKind,
) -> Option<&'static str> {
    use scribehook_core::destination::DestinationKind as K;
    if e.stage != Stage::Delivery {
        return None;
    }
    if e.is_redirect() {
        return Some(t(lang, T::HintWebhookRedirect));
    }
    let key = match (e.http_status?, kind) {
        // n8n answers 404 for a known address called with another method, too.
        (404, K::N8n) => T::HintN8nNotFound,
        (404, _) => T::HintWebhookNotFound,
        (405, _) => T::HintWebhookMethod,
        (401 | 403, _) => T::HintWebhookRefused,
        _ => return None,
    };
    Some(t(lang, key))
}

/// Why a job failed.
pub fn failure(lang: Lang, f: FailureClass) -> &'static str {
    catalog(lang).failure(f)
}

/// An audio failure.
pub fn audio_error(lang: Lang, e: &AudioError) -> String {
    catalog(lang).audio_error(e)
}

/// Display name of a destination kind (platform names are not translated).
pub fn destination_kind(
    lang: Lang,
    k: scribehook_core::destination::DestinationKind,
) -> &'static str {
    use scribehook_core::destination::DestinationKind as K;
    match k {
        K::Generic => t(lang, T::KindGeneric),
        K::Make => "Make",
        K::Zapier => "Zapier",
        K::N8n => "n8n",
        K::Discord => "Discord",
        K::Slack => "Slack",
        K::Teams => "Microsoft Teams",
    }
}

/// A microphone group name.
pub fn mic_group(lang: Lang, g: MicGroup) -> &'static str {
    catalog(lang).mic_group(g)
}

/// Why the shortcut cannot be used.
pub fn hotkey_issue(lang: Lang, i: crate::hotkey::HotkeyIssue) -> &'static str {
    t(
        lang,
        match i {
            crate::hotkey::HotkeyIssue::Unparsable => T::HotkeyUnparsable,
            crate::hotkey::HotkeyIssue::InUse => T::HotkeyInUse,
            crate::hotkey::HotkeyIssue::Unavailable => T::HotkeyUnavailable,
        },
    )
}

/// A job state name.
pub fn job_state(lang: Lang, s: JobState) -> &'static str {
    catalog(lang).job_state(s)
}

/// Asks to delete a destination, naming the `waiting` queued recordings addressed to it.
pub fn confirm_delete_destination(lang: Lang, waiting: usize) -> String {
    let ask = t(lang, T::ConfirmDeleteDestination);
    if waiting == 0 {
        ask.to_string()
    } else {
        format!(
            "{ask} {}",
            catalog(lang).jobs_of_deleted_destination(waiting)
        )
    }
}

/// Why a transcription test gave no transcript.
pub fn test_error(lang: Lang, e: &crate::runtime::test_transcription::TestError) -> String {
    use crate::runtime::test_transcription::TestError as E;
    match e {
        E::Busy => t(lang, T::TestBusy).to_string(),
        E::NoMicrophone => t(lang, T::TestNoMicrophone).to_string(),
        E::Audio(a) => audio_error(lang, a),
        E::NoAudio => t(lang, T::TestNoAudio).to_string(),
        E::TempFolder(_) => t(lang, T::TestTempFolder).to_string(),
        E::Transcription(s) => stage_error(lang, s),
        E::Cancelled => t(lang, T::TestCancelled).to_string(),
    }
}

/// The question asked before `action`.
pub fn confirm_text(lang: Lang, action: ConfirmAction) -> String {
    catalog(lang).confirm(action)
}

/// "`n` notes, `size`" for the archive.
pub fn archive_summary(lang: Lang, n: usize, bytes: u64) -> String {
    catalog(lang).archive_summary(n, &format_bytes(lang, bytes))
}

/// The title and body of notification `n`.
pub fn notice(lang: Lang, n: &Notice) -> (String, String) {
    catalog(lang).notice(n)
}

/// Why recording did not start: `free` bytes are left, it needs `block`.
pub fn disk_blocked(lang: Lang, free: u64, block: u64) -> String {
    catalog(lang).disk_blocked(&format_bytes(lang, free), &format_bytes(lang, block))
}

/// "Queue (N pending, M errors)".
pub fn queue_summary(lang: Lang, pending: usize, failed: usize) -> String {
    catalog(lang).queue_summary(pending, failed)
}

/// The warning that the shortcut types `c` with the keyboard layout in use (Ctrl+Alt is
/// AltGr), so other programs would not get it.
pub fn hotkey_types(lang: Lang, c: char) -> String {
    catalog(lang).hotkey_types(c)
}

/// The missing-microphone window's offer of `name`, a device with a preferred
/// microphone's name.
pub fn same_name_offer(lang: Lang, name: &str) -> String {
    catalog(lang).same_name_offer(name)
}

/// `n` (> 0) job folders in the working folder could not be read.
pub fn unreadable_jobs(lang: Lang, n: usize) -> String {
    catalog(lang).unreadable_jobs(n)
}

/// A size in decimal units (1 GB = 10^9 bytes, as in the spec): one decimal for GB, whole
/// numbers below; "1.9 GB" in English, "1,9 GB" in Polish; a trailing ".0" is dropped. The
/// unit is picked after rounding, so a value never shows as "1000 MB".
/// The problem line for low free space (see [`Catalog::low_space`]).
pub fn low_space(lang: Lang, free: u64, limit: u64, blocked: bool) -> String {
    catalog(lang).low_space(
        &format_bytes(lang, free),
        &format_bytes(lang, limit),
        blocked,
    )
}

/// `bytes` for people.
pub fn format_bytes(lang: Lang, bytes: u64) -> String {
    const K: u128 = 1_000;
    const M: u128 = 1_000_000;
    const G: u128 = 1_000_000_000;
    // u128: no overflow for any u64 input.
    let b = u128::from(bytes);
    if b >= G - M / 2 {
        let tenths = (b * 10 + G / 2) / G;
        let (whole, frac) = (tenths / 10, tenths % 10);
        if frac == 0 {
            format!("{whole} GB")
        } else {
            let sep = catalog(lang).decimal_separator();
            format!("{whole}{sep}{frac} GB")
        }
    } else if b >= M - K / 2 {
        format!("{} MB", (b + M / 2) / M)
    } else if b >= K {
        format!("{} kB", (b + K / 2) / K)
    } else {
        format!("{bytes} B")
    }
}
/// A duration as "mm:ss", or "h:mm:ss" from one hour on.
pub fn format_duration(secs: u64) -> String {
    let (h, m, s) = (secs / 3600, secs / 60 % 60, secs % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LANGS: [Lang; 2] = [Lang::En, Lang::Pl];

    #[test]
    fn confirm_texts_include_counts() {
        for lang in LANGS {
            for n in [1, 3, 12, 22, 25] {
                for action in [
                    ConfirmAction::DeleteFailed { n },
                    ConfirmAction::ClearArchive { n },
                    ConfirmAction::QuitWithWork {
                        pending: n,
                        recording: false,
                        unsaved: false,
                    },
                ] {
                    let text = confirm_text(lang, action);
                    assert!(text.contains(&n.to_string()), "{lang:?} {action:?}: {text}");
                }
            }
            let one = confirm_text(lang, ConfirmAction::DeleteOne);
            let archived = confirm_text(lang, ConfirmAction::DeleteArchived);
            assert!(!one.is_empty() && !archived.is_empty() && one != archived);
            let recording = confirm_text(
                lang,
                ConfirmAction::QuitWithWork {
                    pending: 0,
                    recording: true,
                    unsaved: false,
                },
            );
            let both = confirm_text(
                lang,
                ConfirmAction::QuitWithWork {
                    pending: 2,
                    recording: true,
                    unsaved: false,
                },
            );
            assert!(both.len() > recording.len(), "{lang:?}: {both}");
            let unsaved = confirm_text(
                lang,
                ConfirmAction::QuitWithWork {
                    pending: 2,
                    recording: true,
                    unsaved: true,
                },
            );
            assert!(unsaved.len() > both.len(), "{lang:?}: {unsaved}");
            assert!(archive_summary(lang, 7, 1_900_000_000).contains('7'));
        }
    }

    #[test]
    fn resolve_table() {
        assert_eq!(resolve(&UiLanguage::system(), 0x0415), Lang::Pl);
        assert_eq!(resolve(&UiLanguage::system(), 0x0409), Lang::En);
        assert_eq!(resolve(&UiLanguage::system(), 0x0407), Lang::En);
        assert_eq!(resolve(&UiLanguage::tag("pl"), 0x0409), Lang::Pl);
        assert_eq!(resolve(&UiLanguage::tag("en"), 0x0415), Lang::En);
        assert_eq!(resolve(&UiLanguage::tag("pl-PL"), 0x0409), Lang::Pl);
        // A language a newer version added: English until this one has it.
        assert_eq!(resolve(&UiLanguage::tag("de"), 0x0415), Lang::En);
    }

    #[test]
    fn every_language_comes_back_from_its_tag_and_its_number() {
        for (i, l) in Lang::ALL.into_iter().enumerate() {
            assert_eq!(Lang::from_tag(l.tag()), Some(l));
            assert_eq!(l as usize, i);
            assert_eq!(Lang::from_index(l as u8), l);
        }
        assert_eq!(Lang::from_index(200), Lang::En);
    }

    #[test]
    fn every_key_non_empty_in_both() {
        for lang in LANGS {
            for &k in T::ALL {
                assert!(!t(lang, k).trim().is_empty(), "{lang:?} {k:?}");
            }
        }
    }

    #[test]
    fn languages_differ_for_most_keys() {
        let same = T::ALL
            .iter()
            .filter(|&&k| t(Lang::En, k) == t(Lang::Pl, k))
            .count();
        // Language names are identical by design; most other keys must differ.
        assert!(
            same * 10 < T::ALL.len(),
            "{same} of {} identical",
            T::ALL.len()
        );
    }

    fn all_problems() -> Vec<Problem> {
        use Problem::*;
        // Written as a match-free list; `problem_list_is_complete` keeps it complete.
        vec![
            SecretStoreUnavailable,
            ApiKeyMissing,
            TranscriptionLanguageInvalid,
            TranscriptionUrlInvalid,
            ActiveDestinationMissing,
            DuplicateDestinationId,
            WebhookUrlMissing,
            WebhookUrlInvalid,
            WebhookUrlInsecureHttp,
            DestinationUrlUnexpectedHost,
            DestinationSecretMissing,
            NoPreferredMicrophone,
            MaxRecordingOutOfRange,
            WorkDirNotWritable,
            WorkDirNetwork,
            WorkDirCloudSynced,
            ArchiveDirNotWritable,
            ArchiveDirNetwork,
            ArchiveDirCloudSynced,
            ArchiveUnbounded,
            WarnNotAboveBlock {
                warn: 300_000_000,
                block: 500_000_000,
            },
        ]
    }

    #[test]
    fn problem_list_is_complete() {
        // A new Problem variant breaks this match: a reminder to add it to all_problems().
        // The compile-time guarantee itself is the exhaustive match in each Catalog::problem.
        for p in all_problems() {
            match p {
                Problem::SecretStoreUnavailable
                | Problem::ApiKeyMissing
                | Problem::TranscriptionLanguageInvalid
                | Problem::TranscriptionUrlInvalid
                | Problem::ActiveDestinationMissing
                | Problem::DuplicateDestinationId
                | Problem::WebhookUrlMissing
                | Problem::WebhookUrlInvalid
                | Problem::WebhookUrlInsecureHttp
                | Problem::DestinationUrlUnexpectedHost
                | Problem::DestinationSecretMissing
                | Problem::NoPreferredMicrophone
                | Problem::MaxRecordingOutOfRange
                | Problem::WorkDirNotWritable
                | Problem::WorkDirNetwork
                | Problem::WorkDirCloudSynced
                | Problem::ArchiveDirNotWritable
                | Problem::ArchiveDirNetwork
                | Problem::ArchiveDirCloudSynced
                | Problem::ArchiveUnbounded
                | Problem::WarnNotAboveBlock { .. } => {}
            }
        }
    }

    #[test]
    fn problem_messages_cover_every_variant_and_fill_params() {
        for lang in LANGS {
            let texts: Vec<String> = all_problems().iter().map(|p| problem(lang, p)).collect();
            for text in &texts {
                assert!(!text.trim().is_empty());
                assert!(!text.contains('{'), "unfilled placeholder: {text}");
            }
            let unique: std::collections::HashSet<_> = texts.iter().collect();
            assert_eq!(
                unique.len(),
                texts.len(),
                "{lang:?}: two problems share a text"
            );
            let warn = problem(
                lang,
                &Problem::WarnNotAboveBlock {
                    warn: 300_000_000,
                    block: 500_000_000,
                },
            );
            assert!(warn.contains("300 MB") && warn.contains("500 MB"), "{warn}");
        }
    }

    #[test]
    fn stage_error_shows_stage_class_and_status_but_not_detail() {
        let e = StageError::new(
            Stage::Delivery,
            ErrorClass::Config,
            Some(404),
            "HTTP 404 from webhook",
        );
        for lang in LANGS {
            let s = stage_error(lang, &e);
            assert!(s.contains("404"));
            assert!(!s.contains("from webhook"), "{s}");
        }
        assert!(stage_error(Lang::Pl, &e).starts_with("Wysyłanie"));
    }

    #[test]
    fn delivery_hints_explain_the_common_statuses() {
        use scribehook_core::destination::DestinationKind as K;
        let at = |stage, status| StageError::new(stage, ErrorClass::Config, Some(status), "x");
        for lang in LANGS {
            let n8n = delivery_hint(lang, &at(Stage::Delivery, 404), K::N8n).expect("n8n 404");
            assert!(
                n8n.contains("POST") && n8n.contains("webhook-test"),
                "{n8n}"
            );
            let generic = delivery_hint(lang, &at(Stage::Delivery, 404), K::Generic);
            assert!(generic.is_some_and(|h| h != n8n));
            for status in [401, 403, 405, 301, 308] {
                assert!(
                    delivery_hint(lang, &at(Stage::Delivery, status), K::Make).is_some(),
                    "{status}"
                );
            }
            assert_eq!(delivery_hint(lang, &at(Stage::Delivery, 500), K::N8n), None);
            assert_eq!(
                delivery_hint(lang, &at(Stage::Transcription, 404), K::N8n),
                None
            );
        }
    }

    #[test]
    fn audio_errors_are_translated() {
        let all = [
            AudioError::DeviceNotFound,
            AudioError::Backend {
                op: "start",
                code: 0x8889_0004_u32 as i32,
            },
            AudioError::MicNotResponding,
            AudioError::NotPrepared,
            AudioError::Io {
                op: "wav_write",
                kind: std::io::ErrorKind::StorageFull,
            },
        ];
        for lang in LANGS {
            for e in &all {
                assert!(!audio_error(lang, e).trim().is_empty());
            }
        }
        assert!(audio_error(Lang::En, &all[1]).contains("0x88890004"));
    }

    #[test]
    fn a_delivery_with_no_answer_says_it_may_have_arrived() {
        use scribehook_core::errors::{Stage, StageError};
        for lang in [Lang::En, Lang::Pl] {
            let said = stage_error(lang, &StageError::no_answer());
            assert!(said.contains(t(lang, T::MayHaveArrived)), "{said}");
            let other = stage_error(lang, &StageError::retryable(Stage::Delivery, "timeout"));
            assert!(!other.contains(t(lang, T::MayHaveArrived)), "{other}");
        }
    }

    #[test]
    fn test_errors_are_translated() {
        use crate::runtime::test_transcription::TestError as E;
        use scribehook_core::errors::{Stage, StageError};
        let all = [
            E::Busy,
            E::NoMicrophone,
            E::Audio(AudioError::MicNotResponding),
            E::NoAudio,
            E::TempFolder(std::io::ErrorKind::PermissionDenied),
            E::Transcription(StageError::http(Stage::Transcription, 401, "x")),
            E::Cancelled,
        ];
        for lang in [Lang::En, Lang::Pl] {
            for e in &all {
                assert!(!test_error(lang, e).trim().is_empty());
            }
        }
        assert_ne!(
            test_error(Lang::En, &E::Busy),
            test_error(Lang::Pl, &E::Busy)
        );
    }

    #[test]
    fn delete_confirmation_counts_waiting_jobs_with_polish_plurals() {
        assert_eq!(
            confirm_delete_destination(Lang::En, 0),
            t(Lang::En, T::ConfirmDeleteDestination)
        );
        assert!(confirm_delete_destination(Lang::En, 1).contains("1 queued recording is"));
        assert!(confirm_delete_destination(Lang::En, 3).contains("3 queued recordings are"));
        let pl = |n| confirm_delete_destination(Lang::Pl, n);
        assert!(pl(1).contains("1 nagranie "));
        assert!(pl(3).contains("3 nagrania "));
        assert!(pl(22).contains("22 nagrania "));
        assert!(pl(5).contains("5 nagrań "));
        assert!(pl(12).contains("12 nagrań "));
    }

    #[test]
    fn queue_summary_has_counts() {
        assert_eq!(queue_summary(Lang::En, 2, 1), "Queue (2 pending, 1 error)");
        assert_eq!(queue_summary(Lang::En, 0, 3), "Queue (0 pending, 3 errors)");
        assert!(queue_summary(Lang::Pl, 2, 1).contains('2'));
    }

    #[test]
    fn format_bytes_decimal() {
        assert_eq!(format_bytes(Lang::En, 1_900_000_000), "1.9 GB");
        assert_eq!(format_bytes(Lang::Pl, 1_900_000_000), "1,9 GB");
        assert_eq!(format_bytes(Lang::En, 2_000_000_000), "2 GB");
        assert_eq!(format_bytes(Lang::En, 500_000_000), "500 MB");
        assert_eq!(format_bytes(Lang::En, 1_500), "2 kB");
        assert_eq!(format_bytes(Lang::En, 999), "999 B");
        assert_eq!(format_bytes(Lang::En, 0), "0 B");
        // The unit is chosen after rounding: never "1000 kB" or "1000 MB".
        assert_eq!(format_bytes(Lang::En, 999_499), "999 kB");
        assert_eq!(format_bytes(Lang::En, 999_500), "1 MB");
        assert_eq!(format_bytes(Lang::En, 999_499_999), "999 MB");
        assert_eq!(format_bytes(Lang::En, 999_500_000), "1 GB");
        assert_eq!(format_bytes(Lang::En, 1_950_000_000), "2 GB");
        assert!(
            format_bytes(Lang::En, u64::MAX).ends_with(" GB"),
            "no overflow"
        );
    }

    #[test]
    fn format_duration_cases() {
        assert_eq!(format_duration(5), "00:05");
        assert_eq!(format_duration(65), "01:05");
        assert_eq!(format_duration(3725), "1:02:05");
    }
}
