//! UI texts in English and Polish (spec §6.8b).
//!
//! Every user-facing string of the app comes from here. Each language implements
//! [`Catalog`]: a fixed text per [`T`] key (an exhaustive `match`, no catch-all arm) and
//! one method per core code family. A key or method missing in either language is a
//! compile error, never an empty string at run time. The language is always passed
//! explicitly; there is no global.

mod en;
mod pl;

use scribehook_core::audio::AudioError;
use scribehook_core::errors::{ErrorClass, Stage, StageError};
use scribehook_core::jobs::{FailureClass, JobState};
use scribehook_core::settings::{MicGroup, UiLanguage};
use scribehook_core::validate::Problem;

/// A UI language.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Lang {
    En,
    Pl,
}

/// `LANG_POLISH`, the primary language id of Polish.
const LANG_POLISH: u16 = 0x15;

/// Resolves the settings choice: `System` is Polish when the Windows UI language is
/// Polish (`PRIMARYLANGID(system_ui_lang_id) == LANG_POLISH`), otherwise English.
pub fn resolve(choice: UiLanguage, system_ui_lang_id: u16) -> Lang {
    match choice {
        UiLanguage::En => Lang::En,
        UiLanguage::Pl => Lang::Pl,
        UiLanguage::System if system_ui_lang_id & 0x3ff == LANG_POLISH => Lang::Pl,
        UiLanguage::System => Lang::En,
    }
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
    TrayRecord, TrayStop, TrayRetryAll, TrayOpenQueueFolder, TraySettings, TrayOpenLog,
    TrayResetWidget, TrayQuit,
    // Widget
    WidgetStarting, WidgetRec, WidgetSaved, WidgetStopSend, WidgetDiscard,
    // Main window tabs
    TabStatus, TabMicrophones, TabTranscription, TabDestinations, TabStorage, TabGeneral,
    // Common buttons
    Save, Revert, Close, Cancel, Delete, Retry, RetryAll, Test, Add, Yes, No, OpenFolder,
    // Problems banner
    ProblemsHeading, NoProblems, SeverityError, SeverityWarning,
    // Labels
    UnnamedDevice, LanguageSystem, LanguageEnglish, LanguagePolish,
}

/// Everything one language provides. A new key or core code is added to every language
/// or the crate does not compile.
pub trait Catalog {
    /// The fixed text of `key`.
    fn text(&self, key: T) -> &'static str;
    /// One sentence per settings problem, parameters filled in.
    fn problem(&self, p: &Problem) -> String;
    fn stage(&self, s: Stage) -> &'static str;
    fn error_class(&self, c: ErrorClass) -> &'static str;
    fn failure(&self, f: FailureClass) -> &'static str;
    fn audio_error(&self, e: &AudioError) -> String;
    fn mic_group(&self, g: MicGroup) -> &'static str;
    fn job_state(&self, s: JobState) -> &'static str;
    /// "Queue (N pending, M errors)" for the tray menu.
    fn queue_summary(&self, pending: usize, failed: usize) -> String;
    /// Decimal separator for [`format_bytes`].
    fn decimal_separator(&self) -> char;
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
        None => base,
    }
}

/// Why a job failed.
pub fn failure(lang: Lang, f: FailureClass) -> &'static str {
    catalog(lang).failure(f)
}

/// An audio failure.
pub fn audio_error(lang: Lang, e: &AudioError) -> String {
    catalog(lang).audio_error(e)
}

/// A microphone group name.
pub fn mic_group(lang: Lang, g: MicGroup) -> &'static str {
    catalog(lang).mic_group(g)
}

/// A job state name.
pub fn job_state(lang: Lang, s: JobState) -> &'static str {
    catalog(lang).job_state(s)
}

/// "Queue (N pending, M errors)".
pub fn queue_summary(lang: Lang, pending: usize, failed: usize) -> String {
    catalog(lang).queue_summary(pending, failed)
}

/// A size in decimal units (1 GB = 10^9 bytes, as in the spec): one decimal for GB, whole
/// numbers below; "1.9 GB" in English, "1,9 GB" in Polish; a trailing ".0" is dropped.
pub fn format_bytes(lang: Lang, bytes: u64) -> String {
    const UNITS: [(u64, &str); 3] = [(1_000_000_000, "GB"), (1_000_000, "MB"), (1_000, "kB")];
    for (size, unit) in UNITS {
        if bytes >= size {
            if size == 1_000_000_000 {
                let tenths = (bytes * 10 + size / 2) / size;
                let (whole, frac) = (tenths / 10, tenths % 10);
                return if frac == 0 {
                    format!("{whole} {unit}")
                } else {
                    let sep = catalog(lang).decimal_separator();
                    format!("{whole}{sep}{frac} {unit}")
                };
            }
            return format!("{} {unit}", (bytes + size / 2) / size);
        }
    }
    format!("{bytes} B")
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
    fn resolve_table() {
        assert_eq!(resolve(UiLanguage::System, 0x0415), Lang::Pl);
        assert_eq!(resolve(UiLanguage::System, 0x0409), Lang::En);
        assert_eq!(resolve(UiLanguage::System, 0x0407), Lang::En);
        assert_eq!(resolve(UiLanguage::Pl, 0x0409), Lang::Pl);
        assert_eq!(resolve(UiLanguage::En, 0x0415), Lang::En);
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
        // A few words are the same in both languages ("OK"-like labels); most must differ.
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
            ActiveDestinationMissing,
            DuplicateDestinationId,
            WebhookUrlMissing,
            WebhookUrlInvalid,
            WebhookUrlInsecureHttp,
            DestinationUrlUnexpectedHost,
            DestinationSecretMissing,
            NoPreferredMicrophone,
            MaxRecordingZero,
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
        // Fails to compile when a Problem variant is added and not listed above.
        for p in all_problems() {
            match p {
                Problem::SecretStoreUnavailable
                | Problem::ApiKeyMissing
                | Problem::ActiveDestinationMissing
                | Problem::DuplicateDestinationId
                | Problem::WebhookUrlMissing
                | Problem::WebhookUrlInvalid
                | Problem::WebhookUrlInsecureHttp
                | Problem::DestinationUrlUnexpectedHost
                | Problem::DestinationSecretMissing
                | Problem::NoPreferredMicrophone
                | Problem::MaxRecordingZero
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
        assert_eq!(all_problems().len(), 19);
    }

    #[test]
    fn problem_messages_cover_every_variant_and_fill_params() {
        for lang in LANGS {
            let texts: Vec<String> = all_problems().iter().map(|p| problem(lang, p)).collect();
            for t in &texts {
                assert!(!t.trim().is_empty());
                assert!(!t.contains('{'), "unfilled placeholder: {t}");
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
    fn queue_summary_has_counts() {
        assert_eq!(queue_summary(Lang::En, 2, 1), "Queue (2 pending, 1 errors)");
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
    }

    #[test]
    fn format_duration_cases() {
        assert_eq!(format_duration(5), "00:05");
        assert_eq!(format_duration(65), "01:05");
        assert_eq!(format_duration(3725), "1:02:05");
    }
}
