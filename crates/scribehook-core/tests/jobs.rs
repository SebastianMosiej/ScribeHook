use chrono::{DateTime, FixedOffset, TimeZone, Utc};
use scribehook_core::destination::DestinationId;
use scribehook_core::errors::ErrorClass;
use scribehook_core::jobs::store::JobStore;
use scribehook_core::jobs::{FailureClass, Job, JobState, Transcript, UploadMode};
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
    assert_eq!(j.upload_mode, UploadMode::RawPcm16k);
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
    assert_eq!(
        store.audio_path(j.id),
        store.job_dir(j.id).join("audio.wav")
    );
}

#[test]
fn upload_mode_follows_quality() {
    let dir = tempfile::tempdir().unwrap();
    let store = JobStore::open(dir.path()).unwrap();
    let j = store
        .create(t(0), local(t(0)), Quality::Khz48, "Mic", &dest())
        .unwrap();
    assert_eq!(j.upload_mode, UploadMode::WavFile);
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
    assert_eq!(names, vec!["job.json".to_string()]);
    assert_eq!(store.load_all().unwrap()[0].attempts, 3);
}

#[test]
fn corrupt_job_json_is_skipped_not_deleted() {
    let dir = tempfile::tempdir().unwrap();
    let store = JobStore::open(dir.path()).unwrap();
    let good = make(&store, 0);
    let bad = make(&store, 1);
    let path = store.job_dir(bad.id).join("job.json");
    std::fs::write(&path, "{ not json").unwrap();
    assert_eq!(store.load_all().unwrap(), vec![good]);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "{ not json");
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
    std::fs::write(orphan.join("audio.wav"), "pcm").unwrap();
    assert_eq!(store.load_all().unwrap(), vec![j]);
    assert!(orphan.join("audio.wav").is_file());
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
