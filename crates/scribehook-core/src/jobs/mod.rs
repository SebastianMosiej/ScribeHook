//! The durable job model: one directory per recording, described by `job.json`.

mod recording;
pub mod store;

pub use recording::complete_recording;

use crate::destination::DestinationId;
use crate::errors::{ErrorClass, StageError};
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
    Discarded,
    /// Also any state this build does not know (a newer build wrote it): the note shows
    /// up as failed, so the user can retry or delete it. (Last: serde asks it of the
    /// catch-all.)
    #[serde(other)]
    Failed,
}

/// An optional value a newer build may have written in a form this build does not know:
/// read as `None` instead of making the whole `job.json` unreadable.
fn lenient<'de, D, T>(d: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::de::DeserializeOwned,
{
    let value = Option::<serde_json::Value>::deserialize(d)?;
    Ok(value.and_then(|v| serde_json::from_value(v).ok()))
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

/// The messages of a split chat note (see [`crate::payload::chat_parts`]) the webhook
/// accepted: `sent` of `of`. A different count of parts on the next attempt (the
/// destination's format changed) starts the note again from its first part.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartsSent {
    pub sent: u32,
    pub of: u32,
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
    /// The rate of the job's audio, a mono 16-bit WAV file; each transcription adapter
    /// picks its own upload format from it. (Older job files also hold an `upload_mode`,
    /// which is ignored.)
    pub sample_rate: u32,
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
    #[serde(default, deserialize_with = "lenient")]
    pub failure: Option<FailureClass>,
    #[serde(default, deserialize_with = "lenient")]
    pub last_error: Option<StageError>,
    #[serde(default)]
    pub transcript: Option<Transcript>,
    #[serde(default)]
    pub delivered_at: Option<DateTime<Utc>>,
    /// A start already put this `Failed/Config` job back in the queue; the next starts
    /// leave it failed until a settings fix or a manual Retry.
    #[serde(default)]
    pub requeued_at_start: bool,
    /// How far the delivery of a split chat note got; a retry sends only the rest.
    #[serde(default)]
    pub delivered_parts: PartsSent,
    /// Snapshot at creation: switching the active destination never re-routes queued jobs.
    pub destination_id: DestinationId,
}
