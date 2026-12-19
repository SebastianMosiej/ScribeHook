//! The durable job model: one directory per recording, described by `job.json`.

mod recording;
pub mod store;

pub use recording::complete_recording;

use crate::destination::DestinationId;
use crate::errors::{ErrorClass, StageError};
use crate::settings::Quality;
use chrono::{DateTime, FixedOffset, Utc};
use serde::{Deserialize, Serialize};

/// UUID v7: sorting by id is creation order.
pub type JobId = uuid::Uuid;

/// Per-job metadata file name.
pub const JOB_FILE: &str = "job.json";
/// Per-job audio file name.
pub const AUDIO_FILE: &str = "audio.wav";

/// Lifecycle position of a job.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobState {
    Recording,
    Recorded,
    Transcribed,
    Delivered,
    Failed,
    Discarded,
}

/// Why a job ended in [`JobState::Failed`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureClass {
    Config,
    Content,
    /// Retries ran out; set by the worker, never by [`FailureClass::from_terminal`].
    Exhausted,
}

impl FailureClass {
    /// THE mapping from a terminal [`ErrorClass`]; `Retryable` is not terminal.
    pub fn from_terminal(c: ErrorClass) -> Option<FailureClass> {
        match c {
            ErrorClass::Config => Some(FailureClass::Config),
            ErrorClass::Content => Some(FailureClass::Content),
            ErrorClass::Retryable => None,
        }
    }
}

/// How the audio is sent to the transcription service.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UploadMode {
    RawPcm16k,
    WavFile,
}

impl UploadMode {
    /// THE quality-to-upload-mode table.
    pub fn for_quality(q: Quality) -> UploadMode {
        match q {
            Quality::Khz16 => UploadMode::RawPcm16k,
            Quality::Khz24 => UploadMode::WavFile,
            Quality::Khz48 => UploadMode::WavFile,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Transcript {
    pub text: String,
    #[serde(default)]
    pub language: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Job {
    pub id: JobId,
    pub state: JobState,
    pub created_at: DateTime<Utc>,
    pub recorded_at_local: DateTime<FixedOffset>,
    pub duration_ms: u64,
    pub sample_rate: u32,
    pub upload_mode: UploadMode,
    pub device_name: String,
    pub attempts: u32,
    /// The job's first failure in any stage; drives the Failed reminder.
    #[serde(default)]
    pub first_failure_at: Option<DateTime<Utc>>,
    /// The first failure of the current stage; drives the 24 h give-up.
    #[serde(default)]
    pub stage_failed_at: Option<DateTime<Utc>>,
    /// Failures of the current stage after its give-up window ran out.
    #[serde(default)]
    pub late_failures: u32,
    #[serde(default)]
    pub next_attempt_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub failure: Option<FailureClass>,
    #[serde(default)]
    pub last_error: Option<StageError>,
    #[serde(default)]
    pub transcript: Option<Transcript>,
    #[serde(default)]
    pub delivered_at: Option<DateTime<Utc>>,
    /// Snapshot at creation: switching the active destination never re-routes queued jobs.
    pub destination_id: DestinationId,
}
