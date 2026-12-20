use chrono::{DateTime, FixedOffset, TimeZone, Utc};
use scribehook_core::destination::DestinationId;
use scribehook_core::errors::ErrorClass;
use scribehook_core::jobs::store::{JobStore, LOCK_FILE, is_work_dir_in_use};
use scribehook_core::jobs::{AUDIO_FILE, FailureClass, JOB_FILE, Job, JobState, Transcript};
use scribehook_core::settings::Quality;

fn t(secs: i64) -> DateTime<Utc> {
    Utc.timestamp_opt(1_800_000_000 + secs, 0).unwrap()
}

fn local(now: DateTime<Utc>) -> DateTime<FixedOffset> {
    now.with_timezone(&FixedOffset::east_opt(3600).unwrap())
}

fn dest() -> DestinationId {
    DestinationId::new("make-1").unwrap()
}

fn make(store: &JobStore, secs: i64) -> Job {
    let now = t(secs);
    store
        .create(now, local(now), Quality::Khz16, "Mic", &dest())
        .unwrap()
}

#[test]
fn create_save_load_roundtrip() {
    let dir = tempfile::tempdir().unwrap();
    let store = JobStore::open(dir.path()).unwrap();
    let mut j = make(&store, 0);
    assert_eq!(j.state, JobState::Recording);
    assert_eq!(j.sample_rate, 16_000);
    assert_eq!(j.attempts, 0);
    assert_eq!(j.destination_id, dest());
    // create persisted job.json already
    assert_eq!(store.load_all().unwrap(), vec![j.clone()]);

    j.state = JobState::Transcribed;
    j.duration_ms = 4200;
    j.transcript = Some(Transcript {
        text: "hello".into(),
        language: Some("pl".into()),
    });
    j.failure = Some(FailureClass::Exhausted);
    j.first_failure_at = Some(t(5));
    store.save(&j).unwrap();
    assert_eq!(store.load_all().unwrap(), vec![j.clone()]);
    assert_eq!(store.audio_path(j.id), store.job_dir(j.id).join(AUDIO_FILE));
}

#[test]
fn sample_rate_follows_quality() {
    let dir = tempfile::tempdir().unwrap();
    let store = JobStore::open(dir.path()).unwrap();
    let j = store
        .create(t(0), local(t(0)), Quality::Khz48, "Mic", &dest())
        .unwrap();
    assert_eq!(j.sample_rate, 48_000);
}

#[test]
fn ids_sort_in_creation_order() {
    let dir = tempfile::tempdir().unwrap();
    let store = JobStore::open(dir.path()).unwrap();
    let ids: Vec<_> = (0..3).map(|i| make(&store, i).id).collect();
    let loaded: Vec<_> = store.load_all().unwrap().iter().map(|j| j.id).collect();
    assert_eq!(loaded, ids);
}

#[test]
fn ids_sort_in_creation_order_with_identical_now() {
    let dir = tempfile::tempdir().unwrap();
    let store = JobStore::open(dir.path()).unwrap();
    let ids: Vec<_> = (0..3).map(|_| make(&store, 0).id).collect();
    let loaded: Vec<_> = store.load_all().unwrap().iter().map(|j| j.id).collect();
    assert_eq!(loaded, ids);
}

#[test]
fn save_is_atomic() {
    let dir = tempfile::tempdir().unwrap();
    let store = JobStore::open(dir.path()).unwrap();
    let mut j = make(&store, 0);
    j.attempts = 3;
    store.save(&j).unwrap();
    let names: Vec<_> = std::fs::read_dir(store.job_dir(j.id))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, vec![JOB_FILE.to_string()]);
    assert_eq!(store.load_all().unwrap()[0].attempts, 3);
}

#[test]
fn a_working_folder_is_used_by_one_locked_store_at_a_time() {
    let dir = tempfile::tempdir().unwrap();
    let first = JobStore::open_locked(dir.path()).unwrap();
    let err = JobStore::open_locked(dir.path()).unwrap_err();
    assert!(is_work_dir_in_use(&err), "{err}");
    // A store without the lock (the pipeline's, in the same process) still opens.
    JobStore::open(dir.path()).unwrap();
    // The lock file is not a job.
    assert!(first.load_all().unwrap().is_empty());
    drop(first);
    assert!(
        !dir.path().join(LOCK_FILE).exists(),
        "removed with the lock"
    );
    JobStore::open_locked(dir.path()).unwrap();
}

#[test]
fn corrupt_job_json_is_skipped_not_deleted() {
    let dir = tempfile::tempdir().unwrap();
    let store = JobStore::open(dir.path()).unwrap();
    let good = make(&store, 0);
    let bad = make(&store, 1);
    let path = store.job_dir(bad.id).join(JOB_FILE);
    std::fs::write(&path, "{ not json").unwrap();
    assert_eq!(store.load_all().unwrap(), vec![good.clone()]);
    assert_eq!(store.load_all_counted().unwrap(), (vec![good], 1));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "{ not json");
}

#[test]
fn values_a_newer_build_wrote_are_read_as_a_failed_note() {
    let dir = tempfile::tempdir().unwrap();
    let store = JobStore::open(dir.path()).unwrap();
    let j = make(&store, 0);
    let path = store.job_dir(j.id).join(JOB_FILE);
    let mut v: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    v["state"] = "maybe_delivered".into();
    v["failure"] = "possibly_sent".into();
    v["last_error"] = serde_json::json!({ "stage": "archive", "class": "unknown" });
    std::fs::write(&path, v.to_string()).unwrap();
    let (jobs, skipped) = store.load_all_counted().unwrap();
    assert_eq!(skipped, 0);
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].state, JobState::Failed);
    assert_eq!(jobs[0].failure, None);
    assert_eq!(jobs[0].last_error, None);
    assert_eq!(jobs[0].device_name, j.device_name);
}

#[test]
fn stray_files_and_non_uuid_dirs_are_ignored() {
    let dir = tempfile::tempdir().unwrap();
    let store = JobStore::open(dir.path()).unwrap();
    let j = make(&store, 0);
    std::fs::write(dir.path().join(".scribehook-probe-1"), "x").unwrap();
    std::fs::write(dir.path().join("note.tmp"), "x").unwrap();
    std::fs::create_dir(dir.path().join("not-a-uuid")).unwrap();
    assert_eq!(store.load_all().unwrap(), vec![j]);
    assert!(dir.path().join("not-a-uuid").is_dir());
    assert!(dir.path().join("note.tmp").is_file());
}

#[test]
fn dir_without_job_json_is_skipped_not_deleted() {
    let dir = tempfile::tempdir().unwrap();
    let store = JobStore::open(dir.path()).unwrap();
    let j = make(&store, 0);
    let orphan = store.job_dir(uuid::Uuid::now_v7());
    std::fs::create_dir(&orphan).unwrap();
    std::fs::write(orphan.join(AUDIO_FILE), "pcm").unwrap();
    assert_eq!(store.load_all().unwrap(), vec![j]);
    assert!(orphan.join(AUDIO_FILE).is_file());
}

#[test]
fn remove_deletes_dir_and_is_idempotent() {
    let dir = tempfile::tempdir().unwrap();
    let store = JobStore::open(dir.path()).unwrap();
    let j = make(&store, 0);
    std::fs::write(store.audio_path(j.id), "pcm").unwrap();
    store.remove(j.id).unwrap();
    assert!(!store.job_dir(j.id).exists());
    store.remove(j.id).unwrap();
}

#[test]
fn relocate_moves_all_jobs_and_switches_root() {
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    let new_root = b.path().join("jobs");
    let mut store = JobStore::open(a.path()).unwrap();
    let j1 = make(&store, 0);
    let j2 = make(&store, 1);
    std::fs::write(store.audio_path(j1.id), "pcm").unwrap();
    std::fs::write(a.path().join("keep.txt"), "x").unwrap();
    store.relocate(&new_root).unwrap();
    assert_eq!(store.load_all().unwrap(), vec![j1.clone(), j2.clone()]);
    assert_eq!(std::fs::read(store.audio_path(j1.id)).unwrap(), b"pcm");
    assert!(!a.path().join(j1.id.to_string()).exists());
    assert!(!a.path().join(j2.id.to_string()).exists());
    assert!(a.path().join("keep.txt").is_file());
}

#[test]
fn relocate_to_the_same_folder_spelled_differently_moves_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("jobs");
    let mut store = JobStore::open(&root).unwrap();
    let j = make(&store, 0);
    let upper = std::path::PathBuf::from(root.to_string_lossy().to_uppercase());
    store.relocate(&upper).unwrap();
    assert_eq!(store.load_all().unwrap(), vec![j]);
}

#[test]
fn relocate_refuses_when_target_has_same_id() {
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    let mut store = JobStore::open(a.path()).unwrap();
    let j = make(&store, 0);
    std::fs::create_dir(b.path().join(j.id.to_string())).unwrap();
    assert!(store.relocate(b.path()).is_err());
    assert_eq!(store.load_all().unwrap(), vec![j]);
}

#[test]
fn relocate_failure_keeps_old_root() {
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    let target_file = b.path().join("file");
    std::fs::write(&target_file, "x").unwrap();
    let mut store = JobStore::open(a.path()).unwrap();
    let j = make(&store, 0);
    assert!(store.relocate(&target_file).is_err());
    assert_eq!(store.load_all().unwrap(), vec![j]);
}

#[test]
fn failure_class_from_terminal() {
    assert_eq!(
        FailureClass::from_terminal(ErrorClass::Config),
        Some(FailureClass::Config)
    );
    assert_eq!(
        FailureClass::from_terminal(ErrorClass::Content),
        Some(FailureClass::Content)
    );
    assert_eq!(FailureClass::from_terminal(ErrorClass::Retryable), None);
}

#[test]
fn simple_form_uuid_dir_is_ignored() {
    let dir = tempfile::tempdir().unwrap();
    let store = JobStore::open(dir.path()).unwrap();
    let j = make(&store, 0);
    let simple = dir.path().join(uuid::Uuid::now_v7().simple().to_string());
    std::fs::create_dir(&simple).unwrap();
    assert_eq!(store.load_all().unwrap(), vec![j]);
    assert!(simple.is_dir());
}

#[test]
fn a_job_file_from_before_the_upload_mode_went_still_loads() {
    let dir = tempfile::tempdir().unwrap();
    let store = JobStore::open(dir.path()).unwrap();
    let j = make(&store, 0);
    let path = store.job_dir(j.id).join(JOB_FILE);
    let mut v: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    v["upload_mode"] = "raw_pcm16k".into();
    std::fs::write(&path, serde_json::to_vec(&v).unwrap()).unwrap();
    assert_eq!(store.load_all().unwrap(), vec![j]);
}

#[cfg(windows)]
#[test]
fn relocate_mid_move_failure_rolls_back() {
    use std::os::windows::fs::OpenOptionsExt;
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    let new_root = b.path().join("new");
    let mut store = JobStore::open(a.path()).unwrap();
    let j1 = make(&store, 0);
    let j2 = make(&store, 1);
    let locked = store.audio_path(j2.id);
    std::fs::write(&locked, "pcm").unwrap();
    let _hold = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(&locked)
        .unwrap();
    assert!(store.relocate(&new_root).is_err());
    assert_eq!(store.load_all().unwrap(), vec![j1, j2]);
    assert_eq!(std::fs::read_dir(&new_root).unwrap().count(), 0);
}

/// A removal that fails half-way never leaves an audio-only job dir that `load_all` would
/// skip forever: either the job is still whole or its dir is gone (any aside leftover is
/// swept at the next resume).
#[test]
fn interrupted_remove_never_leaves_audio_without_job_json() {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_SHARE_READ: u32 = 1;
    let dir = tempfile::tempdir().unwrap();
    let store = JobStore::open(dir.path()).unwrap();
    let j = make(&store, 0);
    let audio = store.audio_path(j.id);
    std::fs::write(&audio, b"RIFF").unwrap();
    // Held open without delete sharing: deleting the audio file fails.
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(&audio)
        .unwrap();
    let _ = store.remove(j.id);
    let job_dir = store.job_dir(j.id);
    assert!(
        !job_dir.exists() || job_dir.join(JOB_FILE).is_file(),
        "audio-only job dir left behind"
    );
    drop(lock);
    store.remove(j.id).unwrap();
    assert!(!job_dir.exists());
}

#[test]
fn remove_leaves_nothing_behind_and_is_idempotent() {
    let dir = tempfile::tempdir().unwrap();
    let store = JobStore::open(dir.path()).unwrap();
    let j = make(&store, 0);
    std::fs::write(store.audio_path(j.id), b"RIFF").unwrap();
    store.remove(j.id).unwrap();
    store.remove(j.id).unwrap();
    assert_eq!(
        std::fs::read_dir(dir.path()).unwrap().count(),
        0,
        "no aside dir left"
    );
}
