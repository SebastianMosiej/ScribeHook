//! English texts (spec §6.8b; wording of the widget and tray from §6.7).

use super::{Catalog, ConfirmAction, Lang, T, format_bytes};
use crate::notify::Notice;
use scribehook_core::audio::AudioError;
use scribehook_core::errors::{ErrorClass, Stage};
use scribehook_core::jobs::{FailureClass, JobState};
use scribehook_core::settings::MicGroup;
use scribehook_core::validate::Problem;

pub(super) struct En;

impl Catalog for En {
    fn text(&self, key: T) -> &'static str {
        match key {
            T::TrayRecord => "Record",
            T::TrayStop => "Stop & send",
            T::TrayRetryAll => "Retry all",
            T::TrayOpenFolder => "Open folder",
            T::TraySettings => "Settings…",
            T::TrayOpenLog => "Open log",
            T::TrayResetWidget => "Reset widget position",
            T::TrayQuit => "Quit",
            T::WidgetStarting => "Starting…",
            T::WidgetRec => "REC",
            T::WidgetSaved => "Saved – processing",
            T::WidgetStopSend => "Stop & send",
            T::WidgetDiscard => "Discard",
            T::TabStatus => "Status",
            T::TabMicrophones => "Microphones",
            T::TabTranscription => "Transcription",
            T::TabDestinations => "Destinations",
            T::TabStorage => "Storage",
            T::TabGeneral => "General",
            T::Save => "Save",
            T::Revert => "Revert",
            T::Close => "Close",
            T::Cancel => "Cancel",
            T::Delete => "Delete",
            T::Retry => "Retry",
            T::RetryAll => "Retry all",
            T::Test => "Test",
            T::Add => "Add",
            T::Yes => "Yes",
            T::No => "No",
            T::DeleteQuestion => "Delete?",
            T::OpenFolder => "Open folder",
            T::ProblemsHeading => "Problems",
            T::NoProblems => "none",
            T::SeverityError => "Error",
            T::SeverityWarning => "Warning",
            T::UnnamedDevice => "Unnamed device",
            T::LanguageSystem => "System",
            T::LanguageEnglish => "English",
            T::LanguagePolish => "Polski",
            T::HotkeyUnparsable => {
                "The shortcut is not valid (e.g. Ctrl+Alt+R: Ctrl, Alt or Win plus one key)"
            }
            T::HotkeyInUse => "The shortcut is already used by another program",
            T::HotkeyUnavailable => "Shortcuts are unavailable; record from the tray menu",
            T::GoTo => "Go to tab",
            T::UnsavedChanges => "Unsaved changes",
            T::SaveFailedSecret => {
                "A secret could not be stored in Windows Credential Manager; the settings were not saved"
            }
            T::SaveFailedFile => {
                "The settings file could not be written; the settings were not saved"
            }
            T::AutostartFailed => {
                "The settings were saved, but the start-with-Windows option could not be updated"
            }
            T::SaveCleanupFailed => {
                "The settings were saved, but a removed secret is still in Windows Credential Manager"
            }
            T::KindGeneric => "Generic webhook",
            T::UnnamedDestination => "Unnamed destination",
            T::DestActive => "active",
            T::DestNewName => "Name of the new destination",
            T::DestName => "Name",
            T::DestKind => "Type",
            T::WebhookUrl => "Webhook URL",
            T::DestTimeout => "Wait for an answer",
            T::FollowRedirects => "Follow redirects",
            T::FollowRedirectsHint => {
                "For a webhook that answers with a redirect after it has taken the note, such as a Google Apps Script web app. The note itself is never sent again to another address, and a token header never leaves the webhook's host."
            }
            T::DestTimeoutHint => {
                "How long a delivery waits for the webhook to answer. A workflow that answers only when it finishes may need minutes; with no answer in time the note is sent again 10 minutes later."
            }
            T::MayHaveArrived => "no answer in time; the webhook may already have run it",
            T::AuthModeLabel => "Authentication",
            T::AuthNone => "None",
            T::AuthHmac => "HMAC signature",
            T::AuthHeaderToken => "Token in a header",
            T::AuthHeaderName => "Header name",
            T::SigningSecret => "Signing secret",
            T::AuthToken => "Token",
            T::SetActive => "Make active",
            T::ConfirmDeleteDestination => "Delete this destination?",
            T::DeleteActiveRefused => {
                "The active destination cannot be deleted; make another one active first"
            }
            T::SaveBeforeTest => "Save the changes first to test them",
            T::TestSending => "Sending…",
            T::TestDelivered => "Delivered (HTTP 2xx)",
            T::HintN8nNotFound => {
                "n8n has no webhook for a POST request at this address. In the Webhook node, set HTTP Method to POST. The Test URL (…/webhook-test/…) works only while \"Listen for test event\" is waiting, for one request; the Production URL (…/webhook/…) works only while the workflow is active."
            }
            T::HintWebhookNotFound => {
                "The service does not know this address. Check that the whole URL was copied, that the receiving workflow or scenario is turned on, and that it accepts POST requests."
            }
            T::HintWebhookMethod => {
                "The address does not accept POST requests. Set the receiving webhook to accept POST."
            }
            T::HintWebhookRefused => {
                "The service refused the request. Check the destination's secret or token here and the authentication set on the receiving side."
            }
            T::HintWebhookRedirect => {
                "The address redirects elsewhere. Use the final URL (often https:// instead of http://, or with a closing /), then Retry the notes shown here. Follow redirects helps only for a webhook that answers from another host, such as Google Apps Script."
            }
            T::ApiKeyLabel => "ElevenLabs API key",
            T::TranscriptionLanguage => "Transcription language",
            T::LanguageAutoHint => "Language code, e.g. sv or ja",
            T::LanguageDetect => "Detect automatically",
            T::OtherChoice => "Other…",
            T::ModelId => "Model",
            T::AdvancedHeading => "Advanced",
            T::ServiceUrl => "Service address",
            T::ServiceUrlHint => {
                "Empty: https://api.elevenlabs.io. Another address (EU data residency, a proxy) must start with https://."
            }
            T::TagAudioEvents => "Mark sounds such as (laughter) in the text",
            T::QualityLabel => "Recording quality",
            T::Quality16 => "16 kHz (recommended)",
            T::Quality24 => "24 kHz",
            T::Quality48 => "48 kHz",
            T::QualityHint16 => {
                "Everything speech recognition needs, and the smallest files (≈ 1.9 MB/min)."
            }
            T::QualityHint24 => {
                "Better for listening back; transcription is not more accurate (≈ 2.9 MB/min)."
            }
            T::QualityHint48 => {
                "Best for listening back or archiving; transcription is not more accurate (≈ 5.8 MB/min)."
            }
            T::MaxRecording => "Maximum recording length",
            T::Minutes => "min",
            T::TestTranscription => "Test ElevenLabs",
            T::TestTranscriptionHint => {
                "Records a few seconds with the preferred microphone and sends them to ElevenLabs to be transcribed; nothing is saved."
            }
            T::TestRecording => "Recording… speak now",
            T::TestTranscribing => "Transcribing…",
            T::TranscriptHeading => "Transcript:",
            T::TestBusy => "A recording is in progress; try again when it has ended",
            T::TestNoMicrophone => "No preferred microphone is connected",
            T::TestNoAudio => "No audio was recorded",
            T::TestTempFolder => "The temporary folder for the test could not be created",
            T::TestCancelled => "Cancelled",
            T::WorkFolder => "Working folder",
            T::ArchiveFolder => "Archive folder",
            T::Change => "Change…",
            T::ArchiveEnabled => "Keep delivered notes in the archive",
            T::ArchiveMaxDays => "Longest kept (days)",
            T::ArchiveMaxEntries => "Most notes kept",
            T::NoLimitHint => {
                "0 = no limit. A note leaves the archive when either limit is reached."
            }
            T::DiskWarnBelow => "Warn when free space is below",
            T::BlockModeLabel => "Block recording when free space is below",
            T::BlockFixed => "A fixed amount",
            T::BlockFromLimit => "Twice the longest recording at this quality",
            T::BlockComputed => "Recording is blocked below",
            T::MovingQueue => "Moving the queue to the new folder…",
            T::MoveAfterRecording => {
                "The queue moves to the new folder when the recording ends; the settings are saved then."
            }
            T::MoveFailed => "The queue could not be moved; the working folder was not changed.",
            T::WorkDirRejected => {
                "This folder cannot hold the queue: it is not writable or it is on a network drive."
            }
            T::WorkDirInUse => {
                "Another ScribeHook (in another Windows account, or the developer tool) uses this folder; choose another one."
            }
            T::NoWorkDir => {
                "ScribeHook cannot start: neither the chosen working folder nor the default one can be used. Another ScribeHook (in another Windows account, or the developer tool) may be using it; the log has the details."
            }
            T::UiLanguageLabel => "Language",
            T::ThemeLabel => "Theme",
            T::ThemeFollowSystem => "Follow Windows",
            T::ThemeFixed => "Always use one theme",
            T::ThemeForLight => "In light mode",
            T::ThemeForDark => "In dark mode",
            T::HotkeyLabel => "Shortcut",
            T::HotkeyPress => "Press the new combination (Esc cancels).",
            T::HotkeyHint => {
                "Ctrl, Alt or Win (Shift may be added) with a letter, a digit or F1–F24; F13–F24 also alone. Shortcuts with Win must be typed in."
            }
            T::FailedReminder => "Remind about failed recordings after (days)",
            T::GiveUpAfter => "Stop retrying a note after (hours)",
            T::SourceLabel => "Source",
            T::SourceHint => "Sent with every note as \"source\".",
            T::Autostart => "Start with Windows",
            T::StartMinimized => "Start minimized to the tray",
            T::CloseToTray => "Closing the window keeps the app running in the tray",
            T::NotifyOnSuccess => "Notify when a note is delivered",
            T::NotifyOnStart => "Notify when started in the tray",
            T::AboutHeading => "About",
            T::Version => "version",
            T::QueueHeading => "Queue",
            T::QueueEmpty => "Nothing waits to be sent.",
            T::ColRecorded => "Recorded",
            T::ColLength => "Length",
            T::ColState => "State",
            T::ColProblem => "Problem",
            T::ColNextAttempt => "Next attempt",
            T::DeleteAllFailed => "Delete all failed",
            T::ArchiveHeading => "Archive",
            T::ArchiveOff => "The archive is off.",
            T::ArchiveEmpty => "The archive is empty.",
            T::ArchiveLoading => "Reading the archive…",
            T::ArchiveUnreadable => "The archive could not be read.",
            T::ArchiveDeleteFailed => "Some archived notes could not be deleted.",
            T::ColDelivered => "Delivered",
            T::ClearArchive => "Clear archive",
            T::Refresh => "Refresh",
            T::Newer => "Newer",
            T::Older => "Older",
            T::OpenLog => "Open log",
            T::OpenWorkFolder => "Open working folder",
            T::Open => "Open",
            T::MissingMicTitle => "No preferred microphone",
            T::MissingMicBody => {
                "None of your preferred microphones is connected, so nothing was recorded. Connect one, or mark a connected microphone as preferred."
            }
            T::ConnectedMicrophones => "Connected microphones",
            T::NoMicrophones => "No microphone is connected.",
            T::MicrophoneSettings => "Microphone settings",
            T::MakePreferred => "Make it preferred",
            T::DiskBlockedTitle => "Not enough free space",
            T::OpenArchive => "Open archive",
            T::SecretSaved => "Saved; type to replace",
            T::SecretNotSet => "Not set",
            T::SecretWillBeRemoved => "Removed when you save",
            T::SecretRemove => "Remove",
            T::SecretShow => "Show",
            T::ShortDeviceNames => "Show only the device name (the part in brackets)",
            T::SecretHide => "Hide",
            T::SecretKeep => "Undo",
            T::MicsHint => {
                "Recording uses the first connected preferred microphone, counting from the top"
            }
            T::MicPrefer => "Prefer",
            T::MicMakeNeutral => "Make neutral",
            T::MicBlock => "Block",
            T::MicUnblock => "Unblock",
            T::MoveUp => "Up",
            T::MoveDown => "Down",
            T::MicDisconnected => "not connected",
            T::SettingsUnreadable => {
                "The settings file could not be read, so it is not overwritten; fix or remove it and restart"
            }
            T::SettingsNewer => {
                "A newer version of ScribeHook wrote the settings, so this one does not overwrite them; use the newer version to change them"
            }
        }
    }

    fn problem(&self, p: &Problem) -> String {
        match p {
            Problem::SecretStoreUnavailable => {
                "Windows Credential Manager cannot be read; secrets are unavailable.".into()
            }
            Problem::ApiKeyMissing => "The ElevenLabs API key is not set.".into(),
            Problem::TranscriptionLanguageInvalid => "The transcription language must be a 2- or 3-letter code such as pl or en, or empty to detect it.".into(),
            Problem::TranscriptionUrlInvalid => "The transcription service address must start with https://, or be empty for the default.".into(),
            Problem::ActiveDestinationMissing => "No active destination is selected.".into(),
            Problem::DuplicateDestinationId => "Two destinations have the same id.".into(),
            Problem::WebhookUrlMissing => "The destination URL is empty.".into(),
            Problem::WebhookUrlInvalid => "The destination URL is not a valid URL.".into(),
            Problem::WebhookUrlInsecureHttp => {
                "The destination URL uses http: transcripts are sent unencrypted.".into()
            }
            Problem::DestinationUrlUnexpectedHost => {
                "The destination URL host does not match the destination type.".into()
            }
            Problem::DestinationSecretMissing => {
                "The destination uses a header token, but no token is set.".into()
            }
            Problem::NoPreferredMicrophone => "No preferred microphone is set.".into(),
            Problem::MaxRecordingOutOfRange => {
                let r = scribehook_core::limits::RECORDING_MINUTES;
                format!("The maximum recording length must be between {} and {} minutes.", r.start(), r.end())
            }
            Problem::WorkDirNotWritable => "The work folder is not writable.".into(),
            Problem::WorkDirNetwork => "The work folder is on a network drive.".into(),
            Problem::WorkDirCloudSynced => "The work folder is in a cloud-synced folder.".into(),
            Problem::ArchiveDirNotWritable => "The archive folder is not writable.".into(),
            Problem::ArchiveDirNetwork => "The archive folder is on a network drive.".into(),
            Problem::ArchiveDirCloudSynced => {
                "The archive folder is in a cloud-synced folder.".into()
            }
            Problem::ArchiveUnbounded => {
                "The archive has no age or entry limit and will keep growing.".into()
            }
            Problem::WarnNotAboveBlock { warn, block } => format!(
                "The low-space warning ({}) must be above the recording block ({}).",
                format_bytes(Lang::En, *warn),
                format_bytes(Lang::En, *block)
            ),
        }
    }

    fn stage(&self, s: Stage) -> &'static str {
        match s {
            Stage::Transcription => "Transcription",
            Stage::Delivery => "Delivery",
        }
    }

    fn error_class(&self, c: ErrorClass) -> &'static str {
        match c {
            ErrorClass::Retryable => "temporary error, will retry",
            ErrorClass::Config => "check the settings",
            ErrorClass::Content => "rejected",
        }
    }

    fn failure(&self, f: FailureClass) -> &'static str {
        match f {
            FailureClass::Config => "Settings problem",
            FailureClass::Content => "Rejected by the service",
            FailureClass::Exhausted => "Retries ran out",
        }
    }

    fn audio_error(&self, e: &AudioError) -> String {
        match e {
            AudioError::DeviceNotFound => "The microphone is not connected.".into(),
            AudioError::Backend { op, code } => {
                format!("Windows audio error ({op}, {code:#010x}).")
            }
            AudioError::MicNotResponding => "The microphone is not delivering audio.".into(),
            AudioError::NotPrepared => "The microphone was not ready.".into(),
            AudioError::Io {
                kind: std::io::ErrorKind::StorageFull,
                ..
            } => "The disk is full.".into(),
            AudioError::Io { op, kind } => format!("File error ({op}, {kind:?})."),
            AudioError::RecorderGone => {
                "Recording stopped working; start ScribeHook again to record.".into()
            }
            // `AudioError` is non-exhaustive; a new variant shows its short code.
            other => format!("Audio error ({other})."),
        }
    }

    fn mic_group(&self, g: MicGroup) -> &'static str {
        match g {
            MicGroup::Preferred => "Preferred",
            MicGroup::Neutral => "Neutral",
            MicGroup::Blocked => "Blocked",
        }
    }

    fn job_state(&self, s: JobState) -> &'static str {
        match s {
            JobState::Recording => "Recording",
            JobState::Recorded => "Waiting for transcription",
            JobState::Transcribed => "Waiting for delivery",
            JobState::Delivered => "Delivered",
            JobState::Failed => "Failed",
            JobState::Discarded => "Discarded",
        }
    }

    fn queue_summary(&self, pending: usize, failed: usize) -> String {
        let noun = if failed == 1 { "error" } else { "errors" };
        format!("Queue ({pending} pending, {failed} {noun})")
    }

    fn hotkey_types(&self, c: char) -> String {
        format!(
            "On your keyboard this shortcut types “{c}”: while ScribeHook runs, no program gets that character. Choose another key, or add Win."
        )
    }

    fn same_name_offer(&self, name: &str) -> String {
        format!(
            "“{name}” has the name of your preferred microphone. If it is the same microphone, make it preferred; other devices often share this name."
        )
    }

    fn unreadable_jobs(&self, n: usize) -> String {
        if n == 1 {
            "1 recording in the working folder could not be read, possibly written by a newer version. It stays there; nothing was deleted.".into()
        } else {
            format!(
                "{n} recordings in the working folder could not be read, possibly written by a newer version. They stay there; nothing was deleted."
            )
        }
    }

    fn jobs_of_deleted_destination(&self, n: usize) -> String {
        if n == 1 {
            "1 queued recording is addressed to it and will fail; delete it on the Status tab."
                .into()
        } else {
            format!(
                "{n} queued recordings are addressed to it and will fail; delete them on the Status tab."
            )
        }
    }

    fn confirm(&self, action: ConfirmAction) -> String {
        let s = |n: usize| if n == 1 { "" } else { "s" };
        match action {
            ConfirmAction::DeleteOne => {
                "Delete this failed recording? It was never delivered and cannot be recovered."
                    .into()
            }
            ConfirmAction::DeleteFailed { n: 1 } => {
                "Delete 1 failed recording? It was never delivered and cannot be recovered.".into()
            }
            ConfirmAction::DeleteFailed { n } => format!(
                "Delete {n} failed recordings? They were never delivered and cannot be recovered."
            ),
            ConfirmAction::DeleteArchived => {
                "Delete this archived note (its audio and transcript)?".into()
            }
            ConfirmAction::ClearArchive { n } => {
                format!("Delete {n} archived note{} (audio and transcripts)?", s(n))
            }
            ConfirmAction::QuitWithWork {
                pending,
                recording,
                unsaved,
            } => {
                let mut text = String::new();
                if recording {
                    text.push_str(
                        "A recording is in progress; it is kept and sent after the next start. ",
                    );
                }
                if pending > 0 {
                    let verb = if pending == 1 { "waits" } else { "wait" };
                    text.push_str(&format!(
                        "{pending} recording{} {verb} to be sent; sending resumes at the next start. ",
                        s(pending)
                    ));
                }
                if unsaved {
                    text.push_str("Unsaved changes to the settings will be lost. ");
                }
                text.push_str("Quit anyway?");
                text
            }
        }
    }

    fn archive_summary(&self, n: usize, size: &str) -> String {
        let noun = if n == 1 { "note" } else { "notes" };
        format!("{n} {noun}, {size}")
    }

    fn notice(&self, n: &Notice) -> (String, String) {
        let (title, body): (&str, String) = match n {
            Notice::Delivered => ("Note delivered", "The note reached its destination.".into()),
            Notice::Failed { class, n: 1 } => (
                "Note not delivered",
                format!(
                    "{}. The recording is kept; see the Status tab.",
                    self.failure(*class)
                ),
            ),
            Notice::Failed { class, n: count } => (
                "Notes not delivered",
                format!(
                    "{count} notes: {}. The recordings are kept; see the Status tab.",
                    self.failure(*class)
                ),
            ),
            Notice::ArchiveFailed { n: 1 } => (
                "Note not archived",
                "The note was delivered but could not be archived. It stays in the working folder and is tried again later.".into(),
            ),
            Notice::ArchiveFailed { n: count } => (
                "Notes not archived",
                format!("{count} notes were delivered but could not be archived. They stay in the working folder and are tried again later."),
            ),
            Notice::DeviceLost => (
                "Microphone disconnected",
                "Recording stopped. What was recorded is kept and will be sent.".into(),
            ),
            Notice::LimitReached => (
                "Recording limit reached",
                "Recording stopped. The note will be sent.".into(),
            ),
            Notice::DiskBlockedStopped => (
                "Not enough free space",
                "Recording stopped to keep the disk from filling up. What was recorded is kept and will be sent.".into(),
            ),
            Notice::DiskLow { archive_bytes: 0 } => (
                "Low disk space",
                "Free space on the drive of the working folder is running low. Recording still works.".into(),
            ),
            Notice::DiskLow { archive_bytes } => (
                "Low disk space",
                format!(
                    "Free space on the drive of the working folder is running low. Recording still works. Archive: {}.",
                    format_bytes(Lang::En, *archive_bytes)
                ),
            ),
            Notice::FailedOverdue { n: 1 } => (
                "A recording is waiting",
                "1 recording could not be delivered and is still waiting. See the Status tab.".into(),
            ),
            Notice::FailedOverdue { n } => (
                "Recordings are waiting",
                format!("{n} recordings could not be delivered and are still waiting. See the Status tab."),
            ),
            Notice::RecordingInterrupted(e) => (
                "Recording interrupted",
                format!("{} What was recorded is kept and will be sent.", self.audio_error(e)),
            ),
            Notice::RecordingFailed(e) => (
                "Recording did not start",
                format!("{} Nothing was recorded.", self.audio_error(e)),
            ),
            Notice::ConfigIncomplete => (
                "Settings need attention",
                "Nothing was recorded. The Status tab shows what to fix.".into(),
            ),
            Notice::QueueMoving => (
                "Not recording",
                "The queue is moving to the new working folder. Recording is possible again in a moment.".into(),
            ),
            Notice::RecordingNotQueued => (
                "Recording not queued yet",
                "The recording is kept on disk but could not be added to the queue. It is queued at the next start at the latest.".into(),
            ),
            Notice::SettingsRecovered => (
                "Settings restored",
                "The settings file was damaged; the last backup was used. Check your settings.".into(),
            ),
            Notice::SettingsPartlyRead { copied: true } => (
                "Some settings were not understood",
                "They keep their defaults, and a copy of the settings file was kept next to it. Check your settings.".into(),
            ),
            Notice::SettingsPartlyRead { copied: false } => (
                "Some settings were not understood",
                "They keep their defaults. No copy of the settings file could be kept, so saving the settings drops them. Check your settings.".into(),
            ),
            Notice::SettingsNewer => (
                "Settings from a newer version",
                "ScribeHook uses what it understands of them and does not change the file. Use the newer version to change settings.".into(),
            ),
            Notice::WorkDirFallback => (
                "Working folder unavailable",
                "The chosen working folder cannot be used, so the default one is used for now. See the Storage tab.".into(),
            ),
            Notice::WorkDirInUse => (
                "Working folder in use",
                "Another ScribeHook (in another Windows account, or the developer tool) uses the chosen working folder, so the default one is used for now. Nothing was moved.".into(),
            ),
            Notice::Started { hotkey } => (
                "ScribeHook is running",
                format!("Press {hotkey} to record a note. ScribeHook waits in the tray."),
            ),
            Notice::Panic => (
                "ScribeHook error",
                "An internal error was written to the log. Recordings are kept; if ScribeHook stops working, start it again.".into(),
            ),
        };
        (title.into(), body)
    }

    fn disk_blocked(&self, free: &str, block: &str) -> String {
        format!(
            "Only {free} is free on the drive of the working folder; recording needs at least {block}. Nothing was recorded and nothing is deleted to make room: free up space or choose another working folder."
        )
    }

    fn low_space(&self, free: &str, limit: &str, blocked: bool) -> String {
        if blocked {
            format!(
                "Not enough disk space to record: {free} free, recording is blocked below {limit}."
            )
        } else {
            format!("Low disk space: {free} free, the warning starts below {limit}.")
        }
    }

    fn decimal_separator(&self) -> char {
        '.'
    }
}
