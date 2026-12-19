//! The periodic checks of the controller thread: free space on the volumes of the queue
//! and the archive (§6.8a), and the once-a-day reminders (low space, overdue failed
//! jobs, §6.2). The scheduling is pure: the thread passes the time in.

use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use scribehook_core::disk::{DiskStatus, evaluate};
use scribehook_core::retention::is_overdue_failed;

use super::snapshot::JobRow;

/// How often free space is checked while recording (the recorder itself guards the disk
/// every 5 s; this check keeps the tray's warning current).
pub const WHILE_RECORDING: Duration = Duration::from_secs(30);
/// How often free space is checked while recordings wait to be sent.
pub const WHILE_QUEUED: Duration = Duration::from_secs(5 * 60);
/// The shortest time between two reminders of one kind.
pub const REMIND_EVERY: Duration = Duration::from_secs(24 * 60 * 60);

/// When free space is checked next.
#[derive(Debug, Default)]
pub struct DiskSchedule {
    last: Option<Instant>,
}

impl DiskSchedule {
    /// The next check: at once before the first one (startup), then every
    /// [`WHILE_RECORDING`] while recording, every [`WHILE_QUEUED`] while the queue holds
    /// recordings to send, and none otherwise (the check before each recording is the
    /// controller's).
    pub fn next(&self, now: Instant, recording: bool, queue_nonempty: bool) -> Option<Instant> {
        let Some(last) = self.last else {
            return Some(now);
        };
        let every = if recording {
            WHILE_RECORDING
        } else if queue_nonempty {
            WHILE_QUEUED
        } else {
            return None;
        };
        Some(last + every)
    }

    /// A check ran at `now`.
    pub fn checked(&mut self, now: Instant) {
        self.last = Some(now);
    }

    /// Check again at once (the thresholds or the folders changed).
    pub fn check_soon(&mut self) {
        self.last = None;
    }
}

/// Lets something through at most once per [`REMIND_EVERY`] (per run: nothing is stored).
#[derive(Debug, Default)]
pub struct OncePerDay {
    last: Option<Instant>,
}

impl OncePerDay {
    /// Whether to go ahead at `now`; a `true` starts the next wait.
    pub fn allow(&mut self, now: Instant) -> bool {
        let due = self.last.is_none_or(|last| now >= last + REMIND_EVERY);
        if due {
            self.last = Some(now);
        }
        due
    }
}

/// The worst free-space status over the volumes holding `paths`, and the least free space
/// read (the one the status comes from: the thresholds are the same for every volume).
/// A volume whose free space cannot be read counts as fine (logged): the recorder still
/// guards the disk.
pub fn worst_status(
    paths: &[&Path],
    free_bytes: fn(&Path) -> io::Result<u64>,
    warn: u64,
    block: u64,
) -> (DiskStatus, Option<u64>) {
    let least = paths
        .iter()
        .filter_map(|p| match free_bytes(p) {
            Ok(free) => Some(free),
            Err(e) => {
                tracing::warn!(kind = ?e.kind(), "free space unknown");
                None
            }
        })
        .min();
    let status = least.map_or(DiskStatus::Ok, |free| evaluate(free, warn, block));
    (status, least)
}

/// How many failed jobs have waited more than `days` since they first failed. Below one
/// day (only a hand-edited file has that; the window allows 1 and up) counts as one, or
/// every failed job would be overdue at once.
pub fn count_overdue_failed(rows: &[JobRow], now: DateTime<Utc>, days: u32) -> usize {
    let days = days.max(1);
    rows.iter()
        .filter(|r| is_overdue_failed(r.state, r.first_failure_at, now, days))
        .count()
}

#[cfg(test)]
mod tests {
    use super::*;
    use scribehook_core::destination::DestinationId;
    use scribehook_core::jobs::{JobId, JobState};

    #[test]
    fn disk_checks_follow_schedule() {
        let t0 = Instant::now();
        let mut s = DiskSchedule::default();
        assert_eq!(s.next(t0, false, false), Some(t0), "startup check");
        s.checked(t0);

        assert_eq!(
            s.next(t0, true, false),
            Some(t0 + WHILE_RECORDING),
            "while recording"
        );
        assert_eq!(
            s.next(t0, true, true),
            Some(t0 + WHILE_RECORDING),
            "recording wins"
        );
        assert_eq!(
            s.next(t0, false, true),
            Some(t0 + WHILE_QUEUED),
            "pending queue"
        );
        assert_eq!(s.next(t0, false, false), None, "idle, empty queue");

        s.checked(t0 + WHILE_RECORDING);
        assert_eq!(s.next(t0, true, false), Some(t0 + WHILE_RECORDING * 2));
    }

    #[test]
    fn failed_reminder_once_per_day() {
        let t0 = Instant::now();
        let mut once = OncePerDay::default();
        assert!(once.allow(t0));
        assert!(!once.allow(t0 + REMIND_EVERY / 24), "an hour later");
        assert!(!once.allow(t0 + REMIND_EVERY - Duration::from_secs(1)));
        assert!(once.allow(t0 + REMIND_EVERY));
        assert!(!once.allow(t0 + REMIND_EVERY + Duration::from_secs(1)));
    }

    fn row(n: u128, state: JobState, failed_days_ago: Option<i64>, now: DateTime<Utc>) -> JobRow {
        JobRow {
            id: JobId::from_u128(n),
            state,
            created_at: now,
            duration_ms: 1_000,
            failure: None,
            last_error: None,
            next_attempt_at: None,
            first_failure_at: failed_days_ago.map(|d| now - chrono::Duration::days(d)),
            destination_id: DestinationId::new("default").unwrap(),
        }
    }

    #[test]
    fn count_overdue_failed_jobs_past_the_reminder_days() {
        let now = Utc::now();
        let rows = [
            row(1, JobState::Failed, Some(8), now),
            row(2, JobState::Failed, Some(7), now),
            row(3, JobState::Failed, Some(2), now),
            row(4, JobState::Failed, None, now),
            row(5, JobState::Recorded, Some(30), now),
        ];
        assert_eq!(
            count_overdue_failed(&rows, now, 7),
            1,
            "exactly 7 days is not yet overdue"
        );
        assert_eq!(count_overdue_failed(&rows, now, 0), 3, "0 counts as 1 day");
    }

    fn free_1gb(_: &Path) -> io::Result<u64> {
        Ok(1_000_000_000)
    }

    fn free_unknown(_: &Path) -> io::Result<u64> {
        Err(io::Error::from(io::ErrorKind::NotFound))
    }

    #[test]
    fn the_worst_volume_decides() {
        let p = [Path::new("a"), Path::new("b")];
        assert_eq!(
            worst_status(&p, free_1gb, 2_000_000_000, 500_000_000).1,
            Some(1_000_000_000),
            "the free space the status comes from"
        );
        assert_eq!(
            worst_status(&p, free_unknown, 2_000_000_000, 500_000_000).1,
            None
        );
        assert_eq!(
            worst_status(&p, free_1gb, 2_000_000_000, 500_000_000).0,
            DiskStatus::Warn
        );
        assert_eq!(
            worst_status(&p, free_1gb, 900_000_000, 500_000_000).0,
            DiskStatus::Ok
        );
        assert_eq!(
            worst_status(&p, free_1gb, 3_000_000_000, 2_000_000_000).0,
            DiskStatus::Block
        );
        assert_eq!(
            worst_status(&p, free_unknown, 2_000_000_000, 500_000_000).0,
            DiskStatus::Ok
        );
        assert_eq!(
            worst_status(&[], free_1gb, 2_000_000_000, 500_000_000).0,
            DiskStatus::Ok
        );
    }
}
