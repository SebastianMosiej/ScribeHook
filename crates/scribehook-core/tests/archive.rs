use chrono::{DateTime, TimeZone, Utc};
use scribehook_core::archive::{
    META_FILE, TRANSCRIPT_FILE, archive_job, cleanup, delete_entries, list_entries, total_bytes,
};
use scribehook_core::destination::DestinationId;
use scribehook_core::jobs::store::JobStore;
use scribehook_core::jobs::{AUDIO_FILE, JOB_FILE, Job, JobState, Transcript};
use scribehook_core::payload::{Payload, build_payload};
use scribehook_core::settings::Quality;
use std::path::PathBuf;

fn now() -> DateTime<Utc> {
    Utc.timestamp_opt(1_800_000_000, 0).unwrap()
}

fn delivered_job(store: &JobStore, text: &str) -> (Job, Payload) {
    let n = now();
    let mut j = store
        .create(
            n,
            n.with_timezone(&chrono::FixedOffset::east_opt(3600).unwrap()),
            Quality::Khz24,
            "Mic",
            &DestinationId::new("make-1").unwrap(),
        )
        .unwrap();
    std::fs::write(store.audio_path(j.id), b"RIFFfake").unwrap();
    j.state = JobState::Delivered;
    j.delivered_at = Some(n);
    j.transcript = Some(Transcript {
        text: text.to_owned(),
        language: Some("pl".into()),
    });
    store.save(&j).unwrap();
    let p = build_payload(&j, "ScribeHook");
    (j, p)
}

fn setup() -> (tempfile::TempDir, JobStore, std::path::PathBuf) {
    let t = tempfile::tempdir().unwrap();
    let store = JobStore::open(&t.path().join("jobs")).unwrap();
    let root = t.path().join("archive");
    (t, store, root)
}

#[test]
fn archive_layout_and_contents() {
    let (_t, store, root) = setup();
    let (job, payload) = delivered_job(&store, "zażółć gęślą jaźń");
    let src = store.job_dir(job.id);
    let dest = archive_job(&store, &job, &payload, &root).unwrap();

    assert!(!src.exists());
    let local = job.recorded_at_local;
    assert_eq!(
        dest.parent()
            .unwrap()
            .file_name()
            .unwrap()
            .to_str()
            .unwrap(),
        local.format("%Y-%m").to_string()
    );
    assert_eq!(
        dest.file_name().unwrap().to_str().unwrap(),
        format!("{}_{}", local.format("%Y-%m-%d_%H-%M-%S"), job.id)
    );
    assert!(dest.join(AUDIO_FILE).is_file());
    assert!(!dest.join(JOB_FILE).exists());
    assert_eq!(
        std::fs::read(dest.join(TRANSCRIPT_FILE)).unwrap(),
        "zażółć gęślą jaźń".as_bytes()
    );
    let meta: serde_json::Value =
        serde_json::from_slice(&std::fs::read(dest.join(META_FILE)).unwrap()).unwrap();
    assert_eq!(meta["id"], job.id.to_string());
    assert_eq!(meta["text"], "zażółć gęślą jaźń");
    assert_eq!(meta["sample_rate"], 24_000);
    assert_eq!(
        meta["delivered_at"]
            .as_str()
            .unwrap()
            .parse::<DateTime<Utc>>()
            .unwrap(),
        now()
    );
}

#[test]
fn list_entries_reads_delivered_at() {
    let (_t, store, root) = setup();
    let (job, payload) = delivered_job(&store, "hi");
    let dest = archive_job(&store, &job, &payload, &root).unwrap();
    let list = list_entries(&root).unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].dir, dest);
    assert_eq!(list[0].delivered_at, now());
}

#[test]
fn list_entries_missing_root_is_empty() {
    let t = tempfile::tempdir().unwrap();
    assert!(list_entries(&t.path().join("nope")).unwrap().is_empty());
}

#[test]
fn list_entries_skips_foreign_and_broken_entries() {
    let (_t, store, root) = setup();
    let (job, payload) = delivered_job(&store, "hi");
    let dest = archive_job(&store, &job, &payload, &root).unwrap();
    // foreign folder, wrong month dir, and an entry without meta.json
    std::fs::create_dir_all(root.join("notes").join("x")).unwrap();
    std::fs::create_dir_all(root.join("2026-12").join("random")).unwrap();
    let broken = root
        .join("2026-12")
        .join(format!("2026-12-18_10-00-00_{}", uuid::Uuid::now_v7()));
    std::fs::create_dir_all(&broken).unwrap();
    let list = list_entries(&root).unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].dir, dest);
    assert!(broken.exists());
}

#[test]
fn archive_failure_keeps_job_in_place() {
    let (_t, store, root) = setup();
    let (job, payload) = delivered_job(&store, "hi");
    let local = job.recorded_at_local;
    let dest = root.join(local.format("%Y-%m").to_string()).join(format!(
        "{}_{}",
        local.format("%Y-%m-%d_%H-%M-%S"),
        job.id
    ));
    std::fs::create_dir_all(&dest).unwrap();
    assert!(archive_job(&store, &job, &payload, &root).is_err());
    assert!(store.job_dir(job.id).is_dir());
    assert!(store.audio_path(job.id).is_file());
    assert!(store.job_dir(job.id).join(JOB_FILE).is_file());
}

#[test]
fn archive_requires_delivered_state() {
    let (_t, store, root) = setup();
    let (mut job, payload) = delivered_job(&store, "hi");
    job.state = JobState::Transcribed;
    let e = archive_job(&store, &job, &payload, &root).unwrap_err();
    assert_eq!(e.kind(), std::io::ErrorKind::InvalidInput);
    job.state = JobState::Delivered;
    job.delivered_at = None;
    let e = archive_job(&store, &job, &payload, &root).unwrap_err();
    assert_eq!(e.kind(), std::io::ErrorKind::InvalidInput);
    assert!(store.job_dir(job.id).is_dir());
    assert!(!root.exists());
}

#[test]
fn delete_entries_removes_entries() {
    let (_t, store, root) = setup();
    let (job, payload) = delivered_job(&store, "hi");
    let dest = archive_job(&store, &job, &payload, &root).unwrap();
    delete_entries(std::slice::from_ref(&dest)).unwrap();
    assert!(!dest.exists());
    // already gone is fine
    delete_entries(&[dest]).unwrap();
}

#[test]
fn delete_entries_refuses_non_archive_paths() {
    let (t, store, root) = setup();
    let (job, payload) = delivered_job(&store, "hi");
    let good = archive_job(&store, &job, &payload, &root).unwrap();
    let normal: PathBuf = t.path().join("Documents");
    std::fs::create_dir_all(&normal).unwrap();
    std::fs::write(normal.join("f.txt"), "keep").unwrap();
    let e = delete_entries(&[good.clone(), normal.clone()]).unwrap_err();
    assert_eq!(e.kind(), std::io::ErrorKind::InvalidInput);
    assert!(normal.join("f.txt").is_file());
    // validate-all-first: the valid entry survived too
    assert!(good.is_dir());
}

#[test]
fn archive_rejects_payload_for_other_job() {
    let (_t, store, root) = setup();
    let (job, mut payload) = delivered_job(&store, "hi");
    payload.id = uuid::Uuid::now_v7().to_string();
    let e = archive_job(&store, &job, &payload, &root).unwrap_err();
    assert_eq!(e.kind(), std::io::ErrorKind::InvalidInput);
    assert!(store.job_dir(job.id).is_dir());
}

#[test]
fn list_entries_ignores_foreign_dirs() {
    let (_t, store, root) = setup();
    let (job, payload) = delivered_job(&store, "hi");
    let dest = archive_job(&store, &job, &payload, &root).unwrap();
    let junk = root.join("notes");
    std::fs::create_dir_all(junk.join("sub")).unwrap();
    std::fs::write(junk.join("f.txt"), "x").unwrap();
    std::fs::write(root.join("stray.txt"), "x").unwrap();
    let list = list_entries(&root).unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].dir, dest);
    assert!(junk.join("f.txt").is_file());
}

fn dest_of(root: &std::path::Path, job: &Job) -> PathBuf {
    let local = job.recorded_at_local;
    root.join(local.format("%Y-%m").to_string()).join(format!(
        "{}_{}",
        local.format("%Y-%m-%d_%H-%M-%S"),
        job.id
    ))
}

#[test]
fn archive_resumes_after_dst_published() {
    let (_t, store, root) = setup();
    let (job, payload) = delivered_job(&store, "hi");
    let src = store.job_dir(job.id);
    let dest = dest_of(&root, &job);
    std::fs::create_dir_all(&dest).unwrap();
    for f in [JOB_FILE, AUDIO_FILE] {
        std::fs::copy(src.join(f), dest.join(f)).unwrap();
    }
    let got = archive_job(&store, &job, &payload, &root).unwrap();
    assert_eq!(got, dest);
    assert!(!src.exists());
    assert!(dest.join(TRANSCRIPT_FILE).is_file());
    assert!(dest.join(META_FILE).is_file());
    assert!(dest.join(AUDIO_FILE).is_file());
    assert!(!dest.join(JOB_FILE).exists());
}

#[test]
fn archive_conflict_with_foreign_dest_is_untouched() {
    let (_t, store, root) = setup();
    let (job, payload) = delivered_job(&store, "hi");
    let src = store.job_dir(job.id);
    let dest = dest_of(&root, &job);

    // No job.json in dest.
    std::fs::create_dir_all(&dest).unwrap();
    std::fs::write(dest.join("other.txt"), "o").unwrap();
    let e = archive_job(&store, &job, &payload, &root).unwrap_err();
    assert_eq!(e.kind(), std::io::ErrorKind::AlreadyExists);
    assert!(src.join(AUDIO_FILE).is_file());
    assert!(dest.join("other.txt").is_file());
    assert!(!dest.join(TRANSCRIPT_FILE).exists());

    // job.json of another job.
    let other = store
        .create(
            now(),
            now().fixed_offset(),
            Quality::Khz16,
            "Mic",
            &DestinationId::new("make-1").unwrap(),
        )
        .unwrap();
    std::fs::copy(store.job_dir(other.id).join(JOB_FILE), dest.join(JOB_FILE)).unwrap();
    std::fs::copy(src.join(AUDIO_FILE), dest.join(AUDIO_FILE)).unwrap();
    let e = archive_job(&store, &job, &payload, &root).unwrap_err();
    assert_eq!(e.kind(), std::io::ErrorKind::AlreadyExists);
    assert!(src.join(AUDIO_FILE).is_file());
    assert!(!dest.join(TRANSCRIPT_FILE).exists());
    assert!(!dest.join(META_FILE).exists());
}

#[test]
fn archive_cleanup_applies_both_limits() {
    let (_t, store, root) = setup();
    for text in ["a", "b", "c"] {
        let (job, payload) = delivered_job(&store, text);
        archive_job(&store, &job, &payload, &root).unwrap();
    }
    assert_eq!(
        cleanup(&root, now(), 0, 0).unwrap(),
        0,
        "no limits keep all"
    );
    assert_eq!(cleanup(&root, now(), 0, 1).unwrap(), 2, "entry limit");
    assert_eq!(list_entries(&root).unwrap().len(), 1);
    let later = now() + chrono::Duration::days(31);
    assert_eq!(cleanup(&root, later, 30, 0).unwrap(), 1, "day limit");
    assert!(list_entries(&root).unwrap().is_empty());
}

#[test]
fn archive_cleanup_of_missing_root_is_zero() {
    let t = tempfile::tempdir().unwrap();
    assert_eq!(cleanup(&t.path().join("none"), now(), 1, 1).unwrap(), 0);
}

#[test]
fn archive_total_bytes_sums_entries() {
    let (_t, store, root) = setup();
    assert_eq!(total_bytes(&root).unwrap(), 0, "missing root");
    let (job, payload) = delivered_job(&store, "hello");
    let dest = archive_job(&store, &job, &payload, &root).unwrap();
    let expected: u64 = std::fs::read_dir(&dest)
        .unwrap()
        .map(|e| e.unwrap().metadata().unwrap().len())
        .sum();
    assert!(expected > 0);
    assert_eq!(total_bytes(&root).unwrap(), expected);
}
