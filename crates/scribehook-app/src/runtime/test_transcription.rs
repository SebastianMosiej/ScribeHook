//! "Test ElevenLabs" (§6.6, §6.2a): a few seconds recorded with the preferred microphone
//! into a temporary folder outside the work dir, transcribed with the saved settings and
//! then deleted. It never creates a job, is never archived and never reaches a webhook.
//!
//! The controller thread runs it, because it owns the recorder: see
//! [`ControlMsg::TestTranscription`](crate::runtime::control::ControlMsg).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use crossbeam_channel::Sender;
use scribehook_core::audio::AudioError;
use scribehook_core::audio::recorder::{RecorderCommand, RecorderEvent};
use scribehook_core::errors::{Stage, StageError};
use scribehook_core::jobs::UploadMode;
use scribehook_core::settings::Quality;
use scribehook_core::transcribe::{AudioUpload, Transcriber};
use tokio::sync::Notify;

/// How long the test records, in seconds.
pub const TEST_SECONDS: u64 = 5;
/// Name of the thread that transcribes the test recording.
const TRANSCRIBE_THREAD: &str = "transcription-test";
/// Prefix of the temporary folder (in `%TEMP%`) that holds the test recording.
const TEMP_PREFIX: &str = "scribehook-test-";
/// File name of the test recording.
const TEMP_FILE: &str = "test.wav";
/// `block_bytes` that turns the recorder's disk guard off: a few seconds in the temporary
/// folder are not the work dir's recordings it protects.
const NO_DISK_GUARD: u64 = 0;

/// A test to run.
pub struct TestRequest {
    /// Built from the saved settings and the stored API key.
    pub transcriber: Arc<dyn Transcriber>,
    /// Recording quality.
    pub quality: Quality,
    /// Seconds to record.
    pub secs: u64,
    /// Where the progress and the outcome go.
    pub reply: Sender<TestEvent>,
}

/// Progress of a test, in order; `Done` is always the last.
#[derive(Debug, Clone, PartialEq)]
pub enum TestEvent {
    /// Recording has started.
    Recording,
    /// The recording is being transcribed.
    Transcribing,
    /// The transcript's text, or why there is none.
    Done(Result<String, TestError>),
}

/// Why a test gave no transcript.
#[derive(Debug, Clone, PartialEq)]
pub enum TestError {
    /// A recording or another test is in progress.
    Busy,
    /// No preferred microphone is prepared.
    NoMicrophone,
    /// The recording failed.
    Audio(AudioError),
    /// The recording kept no audio.
    NoAudio,
    /// The temporary folder could not be created.
    TempFolder(std::io::ErrorKind),
    /// The transcription failed.
    Transcription(StageError),
    /// Cancelled by the user.
    Cancelled,
}

/// A test while its recording runs; the controller thread owns it and hands it every
/// recorder event until the recording ends.
pub(crate) struct TestRecording {
    /// Holds the recording; deleted with everything in it when the test ends.
    dir: tempfile::TempDir,
    /// The WAV inside `dir`.
    path: PathBuf,
    /// Built from the saved settings and key when the test was asked for.
    transcriber: Arc<dyn Transcriber>,
    /// The recording's quality (decides the upload format).
    quality: Quality,
    /// To the window.
    reply: Sender<TestEvent>,
    /// Cancel was asked while recording: the recording is stopped and thrown away.
    cancelled: bool,
}

/// What a recorder event did to a test.
pub(crate) enum Step {
    /// Still recording.
    Recording(TestRecording),
    /// The recording ended. `reprepare`: it failed and the microphone must be prepared
    /// again. `cancel`: stops the transcription that now runs, if one does.
    Ended {
        reprepare: bool,
        cancel: Option<Arc<Notify>>,
    },
}

impl TestRecording {
    /// Creates the temporary folder and returns the test with the recorder command that
    /// starts it; reports `Recording`. On failure the request is answered.
    pub(crate) fn begin(req: TestRequest) -> Option<(Self, RecorderCommand)> {
        let dir = match tempfile::Builder::new().prefix(TEMP_PREFIX).tempdir() {
            Ok(d) => d,
            Err(e) => {
                let _ = req
                    .reply
                    .send(TestEvent::Done(Err(TestError::TempFolder(e.kind()))));
                return None;
            }
        };
        let path = dir.path().join(TEMP_FILE);
        let start = RecorderCommand::Start {
            path: path.clone(),
            quality: req.quality,
            max_duration: Duration::from_secs(req.secs),
            block_bytes: NO_DISK_GUARD,
        };
        let _ = req.reply.send(TestEvent::Recording);
        let test = Self {
            dir,
            path,
            transcriber: req.transcriber,
            quality: req.quality,
            reply: req.reply,
            cancelled: false,
        };
        Some((test, start))
    }

    /// Asks to cancel; returns whether the recording must be stopped (the first time).
    pub(crate) fn cancel(&mut self) -> bool {
        !std::mem::replace(&mut self.cancelled, true)
    }

    /// Handles a recorder event of the test's recording.
    pub(crate) fn on_recorder(self, ev: RecorderEvent) -> Step {
        let (duration_ms, error) = match ev {
            RecorderEvent::Prepared { .. } | RecorderEvent::Live { .. } => {
                return Step::Recording(self);
            }
            RecorderEvent::Stopped { duration_ms }
            | RecorderEvent::LimitReached { duration_ms }
            | RecorderEvent::DiskBlocked { duration_ms } => (duration_ms, None),
            RecorderEvent::DeviceLost { .. } => (0, Some(AudioError::DeviceNotFound)),
            RecorderEvent::Interrupted { error, .. } | RecorderEvent::Error(error) => {
                (0, Some(error))
            }
        };
        // A failed device must be prepared again; a failed WAV write leaves it usable.
        let reprepare = error.as_ref().is_some_and(|e| !e.is_wav_write_failure());
        if self.cancelled {
            self.finish(Err(TestError::Cancelled));
        } else if let Some(e) = error {
            self.finish(Err(TestError::Audio(e)));
        } else if duration_ms == 0 {
            self.finish(Err(TestError::NoAudio));
        } else {
            let cancel = self.transcribe(duration_ms);
            return Step::Ended { reprepare, cancel };
        }
        Step::Ended {
            reprepare,
            cancel: None,
        }
    }

    /// Deletes the recording, then reports `result`.
    fn finish(self, result: Result<String, TestError>) {
        remove(self.dir);
        let _ = self.reply.send(TestEvent::Done(result));
    }

    /// Transcribes the recording on its own thread, which deletes it and reports the
    /// outcome; returns the handle that cancels it.
    fn transcribe(self, duration_ms: u64) -> Option<Arc<Notify>> {
        let cancel = Arc::new(Notify::new());
        let cancelled = cancel.clone();
        let _ = self.reply.send(TestEvent::Transcribing);
        let Self {
            dir,
            path,
            transcriber,
            quality,
            reply,
            ..
        } = self;
        let spawned = std::thread::Builder::new()
            .name(TRANSCRIBE_THREAD.into())
            .spawn(move || {
                let upload = AudioUpload {
                    path,
                    mode: UploadMode::for_quality(quality),
                    duration_ms,
                };
                let result = transcribe_or_cancel(&*transcriber, &upload, &cancelled);
                remove(dir);
                let _ = reply.send(TestEvent::Done(result));
            });
        match spawned {
            Ok(_) => Some(cancel),
            Err(e) => {
                // The closure, with the folder and the reply, was dropped: the folder is
                // deleted and the window sees the test end without an answer.
                tracing::error!(kind = ?e.kind(), "could not start the transcription test");
                None
            }
        }
    }
}

/// Transcribes `upload` unless `cancel` is notified first.
fn transcribe_or_cancel(
    transcriber: &dyn Transcriber,
    upload: &AudioUpload,
    cancel: &Notify,
) -> Result<String, TestError> {
    let rt = super::test_runtime(Stage::Transcription).map_err(TestError::Transcription)?;
    rt.block_on(async {
        tokio::select! {
            r = transcriber.transcribe(upload) => {
                r.map(|t| t.text).map_err(TestError::Transcription)
            }
            () = cancel.notified() => Err(TestError::Cancelled),
        }
    })
}

/// Deletes test folders left in `temp` by a quit or crash during a transcription test.
/// Call it at startup, in the first instance only (a running test's folder looks the
/// same). Returns how many were deleted; failures are logged.
pub fn remove_leftovers(temp: &Path) -> usize {
    let Ok(entries) = std::fs::read_dir(temp) else {
        return 0;
    };
    let mut removed = 0;
    for entry in entries.flatten() {
        let ours = entry.file_name().to_string_lossy().starts_with(TEMP_PREFIX);
        if !ours || !entry.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        match std::fs::remove_dir_all(entry.path()) {
            Ok(()) => removed += 1,
            Err(e) => tracing::warn!(kind = ?e.kind(), "leftover test recording not deleted"),
        }
    }
    removed
}

/// Deletes the test's folder; a failure is logged (the folder is in `%TEMP%`).
fn remove(dir: tempfile::TempDir) {
    if let Err(e) = dir.close() {
        tracing::warn!(kind = ?e.kind(), "test recording not deleted");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leftover_test_folders_are_removed_and_nothing_else() {
        let temp = tempfile::tempdir().unwrap();
        let left = temp.path().join(format!("{TEMP_PREFIX}abc123"));
        std::fs::create_dir(&left).unwrap();
        std::fs::write(left.join("test.wav"), b"RIFF").unwrap();
        let other = temp.path().join("other-app-folder");
        std::fs::create_dir(&other).unwrap();
        let file = temp.path().join(format!("{TEMP_PREFIX}not-a-folder.txt"));
        std::fs::write(&file, b"x").unwrap();

        assert_eq!(remove_leftovers(temp.path()), 1);
        assert!(!left.exists());
        assert!(other.exists());
        assert!(file.exists(), "only folders are ours");
    }
}
