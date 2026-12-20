//! What the UI reads: plain data, never transcript text.

use std::path::PathBuf;
use std::time::Instant;

use chrono::{DateTime, Utc};
use scribehook_core::audio::DeviceInfo;
use scribehook_core::destination::DestinationId;
use scribehook_core::disk::DiskStatus;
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
    /// When the recording was made.
    pub created_at: DateTime<Utc>,
    pub duration_ms: u64,
    /// Why the job is `Failed`.
    pub failure: Option<FailureClass>,
    /// The last stage error (codes only, never a URL or transcript).
    pub last_error: Option<StageError>,
    /// The scheduled retry.
    pub next_attempt_at: Option<DateTime<Utc>>,
    /// When the job first failed (drives the reminder).
    pub first_failure_at: Option<DateTime<Utc>>,
    /// Where the job is delivered.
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
            first_failure_at: j.first_failure_at,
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
    /// `● REC mm:ss` (the controller's `Live`): the time counts from `since`, the first
    /// audio, recorded on `device_name`.
    Recording { since: Instant, device_name: String },
    /// Stop was sent; the recording is being finished.
    Finishing,
    /// "Saved – processing".
    Saved,
}

impl RecPhaseView {
    /// A recording is being started or made: the widget offers Stop and Discard.
    pub fn is_active(&self) -> bool {
        matches!(self, Self::Starting | Self::Recording { .. })
    }

    /// Audio is being recorded (from `Live` on; not while starting or finishing).
    pub fn is_live(&self) -> bool {
        matches!(self, Self::Recording { .. })
    }

    /// Nothing is being recorded: "Saved" is only the widget's last look, the recording
    /// has ended. (The main window counts "Saved" as recording until it disappears.)
    /// Not the controller's [RecPhase::is_idle_or_saved]: the view shows the
    /// shortcut's checks as idle, so the controller may still refuse what this allows
    /// (a queue move gets ResourceBusy and is tried again).
    pub fn is_quiet(&self) -> bool {
        matches!(self, Self::Idle | Self::Saved)
    }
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
/// controller thread.
#[derive(Debug, Clone, Default)]
pub struct UiSnapshot {
    /// What the widget and tray show.
    pub phase: RecPhaseView,
    /// Queue counts.
    pub queue: QueueSummary,
    /// Every job the pipeline holds.
    pub jobs: Vec<JobRow>,
    /// The current settings' validation result.
    pub problems: Vec<Problem>,
    /// The folder holding the queue (moves with a relocation); `None` until the pipeline
    /// first reports.
    pub store_root: Option<PathBuf>,
    /// Connected microphones, as the controller thread last listed them.
    pub devices: Vec<DeviceInfo>,
    /// A transcription test is recording (the microphone is in use; Record is disabled).
    pub testing: bool,
    /// The job queue is moving to a new working folder (Record is disabled).
    pub moving: bool,
    /// Free space on the volumes of the queue and the archive (not one on a share), as
    /// last checked.
    pub disk: DiskStatus,
    /// The least free space behind `disk`, in bytes (`None`: not read yet or unreadable).
    pub disk_free: Option<u64>,
    /// Failed jobs waiting longer than the reminder days.
    pub overdue_failed: usize,
}
