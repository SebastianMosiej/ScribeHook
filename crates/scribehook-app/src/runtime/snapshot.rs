//! What the UI reads: plain data, never transcript text.

use std::time::Instant;

use chrono::{DateTime, Utc};
use scribehook_core::destination::DestinationId;
use scribehook_core::errors::StageError;
use scribehook_core::jobs::{FailureClass, Job, JobId, JobState};
use scribehook_core::pipeline::QueueSummary;
use scribehook_core::validate::Problem;

use crate::controller::RecPhase;

/// One queue row (status tab, tray submenu). Carries no transcript.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobRow {
    pub id: JobId,
    pub state: JobState,
    pub created_at: DateTime<Utc>,
    pub duration_ms: u64,
    pub failure: Option<FailureClass>,
    pub last_error: Option<StageError>,
    pub next_attempt_at: Option<DateTime<Utc>>,
    pub destination_id: DestinationId,
}

impl From<&Job> for JobRow {
    fn from(j: &Job) -> Self {
        Self {
            id: j.id,
            state: j.state,
            created_at: j.created_at,
            duration_ms: j.duration_ms,
            failure: j.failure,
            last_error: j.last_error.clone(),
            next_attempt_at: j.next_attempt_at,
            destination_id: j.destination_id.clone(),
        }
    }
}

/// The recording phase as the UI draws it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum RecPhaseView {
    /// Nothing shown (also while the hotkey's checks run: the widget is still hidden).
    #[default]
    Idle,
    /// "Starting…": the device is being opened or the first audio is awaited.
    Starting,
    /// `● REC mm:ss`, counting from `since` (the first audio).
    Recording { since: Instant, device_name: String },
    /// Stop was sent; the recording is being finished.
    Finishing,
    /// "Saved – processing".
    Saved,
}

impl From<&RecPhase> for RecPhaseView {
    fn from(p: &RecPhase) -> Self {
        match p {
            RecPhase::Idle | RecPhase::Checking { .. } => Self::Idle,
            RecPhase::Preparing { .. } | RecPhase::Starting { .. } => Self::Starting,
            RecPhase::Live { since, device_name } => Self::Recording {
                since: *since,
                device_name: device_name.clone(),
            },
            RecPhase::Finishing => Self::Finishing,
            RecPhase::Saved { .. } => Self::Saved,
        }
    }
}

/// The one structure the UI reads (behind `Arc<RwLock<_>>`), written only by the
/// controller thread. Later tasks add language, devices, disk and hotkey state.
#[derive(Debug, Clone, Default)]
pub struct UiSnapshot {
    pub phase: RecPhaseView,
    pub queue: QueueSummary,
    pub jobs: Vec<JobRow>,
    pub problems: Vec<Problem>,
}
