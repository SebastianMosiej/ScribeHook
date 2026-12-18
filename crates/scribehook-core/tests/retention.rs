use chrono::{DateTime, Duration, TimeZone, Utc};
use scribehook_core::destination::DestinationId;
use scribehook_core::jobs::store::JobStore;
use scribehook_core::jobs::{Job, JobState};
use scribehook_core::retention::{ArchiveEntry, expired_archive_entries, overdue_failed};
use scribehook_core::settings::Quality;
use std::path::PathBuf;

fn now() -> DateTime<Utc> {
    Utc.timestamp_opt(1_800_000_000, 0).unwrap()
}

fn entries(ages_days: &[i64]) -> Vec<ArchiveEntry> {
    ages_days
        .iter()
        .map(|d| ArchiveEntry {
            dir: PathBuf::from(format!("e{d}")),
            delivered_at: now() - Duration::days(*d),
        })
        .collect()
}

fn names(v: Vec<PathBuf>) -> Vec<String> {
    v.into_iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect()
}

fn ten() -> Vec<ArchiveEntry> {
    entries(&[2, 3, 4, 5, 10, 15, 20, 31, 35, 40])
}

#[test]
fn days_limit_only() {
    let r = names(expired_archive_entries(&ten(), now(), 30, 0));
    assert_eq!(r, ["e40", "e35", "e31"]);
}

#[test]
fn entries_limit_only() {
    let r = names(expired_archive_entries(
        &entries(&[5, 4, 3, 2, 1]),
        now(),
        0,
        3,
    ));
    assert_eq!(r, ["e5", "e4"]);
}

#[test]
fn whichever_first() {
    let r = names(expired_archive_entries(&ten(), now(), 30, 8));
    assert_eq!(r, ["e40", "e35", "e31"]);
    let r = names(expired_archive_entries(&ten(), now(), 30, 5));
    assert_eq!(r, ["e40", "e35", "e31", "e20", "e15"]);
}

#[test]
fn both_zero_keeps_all() {
    assert!(expired_archive_entries(&ten(), now(), 0, 0).is_empty());
}

#[test]
fn exactly_max_days_is_not_expired() {
    let e = entries(&[30]);
    assert!(expired_archive_entries(&e, now(), 30, 0).is_empty());
    let older = vec![ArchiveEntry {
        dir: PathBuf::from("x"),
        delivered_at: now() - Duration::days(30) - Duration::seconds(1),
    }];
    assert_eq!(expired_archive_entries(&older, now(), 30, 0).len(), 1);
}

#[test]
fn ties_break_by_dir_and_no_duplicates() {
    let t = now() - Duration::days(1);
    let v: Vec<ArchiveEntry> = ["b", "a", "c"]
        .iter()
        .map(|n| ArchiveEntry {
            dir: PathBuf::from(n),
            delivered_at: t,
        })
        .collect();
    assert_eq!(names(expired_archive_entries(&v, now(), 0, 1)), ["a", "b"]);
    // Expired by both rules: listed once.
    let r = expired_archive_entries(&v, now() + Duration::days(40), 30, 1);
    assert_eq!(names(r), ["a", "b", "c"]);
}

fn job(store: &JobStore, state: JobState, failed_days_ago: Option<i64>) -> Job {
    let n = now();
    let mut j = store
        .create(
            n,
            n.fixed_offset(),
            Quality::Khz16,
            "Mic",
            &DestinationId::new("make-1").unwrap(),
        )
        .unwrap();
    j.state = state;
    j.first_failure_at = failed_days_ago.map(|d| n - Duration::days(d));
    j
}

#[test]
fn overdue_failed_only_failed_state() {
    let dir = tempfile::tempdir().unwrap();
    let store = JobStore::open(dir.path()).unwrap();
    let old_failed = job(&store, JobState::Failed, Some(8));
    let recent_failed = job(&store, JobState::Failed, Some(3));
    let boundary = job(&store, JobState::Failed, Some(7));
    // A legacy job written before every move to Failed was stamped: never reported.
    let legacy_no_stamp = job(&store, JobState::Failed, None);
    let old_recorded = job(&store, JobState::Recorded, Some(30));
    let jobs = vec![
        old_failed.clone(),
        recent_failed,
        boundary,
        legacy_no_stamp,
        old_recorded,
    ];
    assert_eq!(overdue_failed(&jobs, now(), 7), vec![old_failed.id]);
}
