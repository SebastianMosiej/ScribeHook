//! What the UI reads: plain data, never transcript text.

use chrono::{DateTime, Utc};
use scribehook_core::destination::DestinationId;
use scribehook_core::errors::StageError;
use scribehook_core::jobs::{FailureClass, Job, JobId, JobState};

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
