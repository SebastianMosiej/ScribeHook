//! THE retention policy table (spec §6.2a). Every deletion/expiry rule lives here.
//!
//! | Situation        | Rule                                                      | Enforced by            |
//! |------------------|-----------------------------------------------------------|------------------------|
//! | Delivered        | job dir moved to the archive (if enabled), else deleted   | worker + `archive`     |
//! | Discarded        | deleted immediately, only by the user                     | worker / CLI           |
//! | Failed           | never deleted automatically (manual only); reminder after [`FAILED_REMINDER_DAYS`] | [`overdue_failed`] (this module) |
//! | Archive          | oldest entries go by the day limit OR the entry limit     | [`expired_archive_entries`] (this module) |
//! | Logs             | deleted after [`LOG_RETENTION_DAYS`]                      | logging setup, using the const here |
//! | App crash        | nothing is deleted; jobs resume on restart                | worker                 |
//! | Out of disk      | nothing is deleted (a warning only)                       | `disk` + UI            |
//! | Test recordings  | deleted right after the test; never queued, archived or sent | UI / CLI               |
//!
//! Deletion is plain deletion, bypassing the Recycle Bin.

use crate::jobs::{Job, JobId, JobState};
use chrono::{DateTime, Duration, Utc};
use std::path::PathBuf;

/// Failed jobs are reminded about (never deleted) after this many days.
pub const FAILED_REMINDER_DAYS: u32 = 7;
/// Log files older than this many days are deleted.
pub const LOG_RETENTION_DAYS: u32 = 14;

/// One archived delivery.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchiveEntry {
    /// The entry directory, `<root>\YYYY-MM\<time>_<id>`.
    pub dir: PathBuf,
    /// Delivery time, read from the entry's `meta.json`.
    pub delivered_at: DateTime<Utc>,
}

impl Ord for ArchiveEntry {
    /// THE ordering: oldest delivery first, ties broken by `dir`.
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        (self.delivered_at, &self.dir).cmp(&(other.delivered_at, &other.dir))
    }
}

impl PartialOrd for ArchiveEntry {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

/// Entries to delete: older than `max_days` (strictly) UNION the oldest beyond
/// `max_entries`. A limit of 0 disables it. Oldest first, ties broken by `dir`, no duplicates.
pub fn expired_archive_entries(
    entries: &[ArchiveEntry],
    now: DateTime<Utc>,
    max_days: u32,
    max_entries: u32,
) -> Vec<PathBuf> {
    let mut sorted: Vec<&ArchiveEntry> = entries.iter().collect();
    sorted.sort();
    // Oldest first, so the entries beyond the cap are exactly the leading ones.
    let over_count = match max_entries {
        0 => 0,
        n => sorted.len().saturating_sub(n as usize),
    };
    sorted
        .into_iter()
        .enumerate()
        .filter(|(i, e)| {
            *i < over_count
                || (max_days > 0 && now - e.delivered_at > Duration::days(max_days.into()))
        })
        .map(|(_, e)| e.dir.clone())
        .collect()
}

/// Failed jobs whose first failure is strictly more than `days` ago (reminder candidates;
/// exactly `days` is not yet overdue). The worker stamps `first_failure_at` on every move to
/// `Failed`; a legacy job without the stamp (written before that rule) is never reported.
pub fn overdue_failed(jobs: &[Job], now: DateTime<Utc>, days: u32) -> Vec<JobId> {
    jobs.iter()
        .filter(|j| is_overdue_failed(j.state, j.first_failure_at, now, days))
        .map(|j| j.id)
        .collect()
}

/// One job's test for [`overdue_failed`], for callers holding job summaries.
pub fn is_overdue_failed(
    state: JobState,
    first_failure_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
    days: u32,
) -> bool {
    state == JobState::Failed
        && first_failure_at.is_some_and(|t| now - t > Duration::days(days.into()))
}
