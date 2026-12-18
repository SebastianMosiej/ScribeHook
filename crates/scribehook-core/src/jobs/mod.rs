//! The durable job model: one directory per recording, described by `job.json`.

pub mod store;

use crate::destination::DestinationId;
use crate::errors::{ErrorClass, StageError};
use chrono::{DateTime, FixedOffset, Utc};
use serde::{Deserialize, Serialize};

/// UUID v7: sorting by id is creation order.
pub type JobId = uuid::Uuid;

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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UploadMode {
    RawPcm16k,
    WavFile,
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
    #[serde(default)]
    pub first_failure_at: Option<DateTime<Utc>>,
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
