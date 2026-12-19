//! The never-lost handoff from a recorder ending to a queued job.

use std::io::{ErrorKind, Seek, SeekFrom, Write};

use chrono::{FixedOffset, TimeZone, Utc};
use scribehook_core::audio::AudioError;
use scribehook_core::audio::recorder::RecorderEvent;
use scribehook_core::audio::wav::WavSink;
use scribehook_core::destination::DestinationId;
use scribehook_core::jobs::store::JobStore;
use scribehook_core::jobs::{Job, JobState, complete_recording};
use scribehook_core::settings::Quality;

fn new_job(store: &JobStore) -> Job {
    let now = Utc.timestamp_opt(1_800_000_000, 0).unwrap();
    let local = now.with_timezone(&FixedOffset::east_opt(3600).unwrap());
    store
        .create(
            now,
            local,
            Quality::Khz16,
            "Mic",
            &DestinationId::new("a").unwrap(),
        )
        .unwrap()
}

/// 1.2 s of finished 16 kHz audio.
fn write_wav(store: &JobStore, job: &Job) {
    let mut s = WavSink::create(&store.audio_path(job.id), 16_000).unwrap();
    s.write(&vec![0.25f32; 19_200]).unwrap();
    s.finish().unwrap();
}

fn on_disk(store: &JobStore, job: &Job) -> Option<Job> {
    store
        .load_all()
        .unwrap()
        .into_iter()
        .find(|j| j.id == job.id)
}

fn read_error() -> AudioError {
    AudioError::Backend {
        op: "read",
        code: 1,
    }
}

fn io_error(op: &'static str) -> AudioError {
    AudioError::Io {
        op,
        kind: ErrorKind::Other,
    }
}

/// Every ending that keeps audio, with the given duration.
fn keeping_endings(duration_ms: u64) -> Vec<RecorderEvent> {
    vec![
        RecorderEvent::Stopped { duration_ms },
        RecorderEvent::DeviceLost { duration_ms },
        RecorderEvent::LimitReached { duration_ms },
        RecorderEvent::DiskBlocked { duration_ms },
        RecorderEvent::Interrupted {
            duration_ms,
            error: read_error(),
        },
        RecorderEvent::Interrupted {
            duration_ms,
            error: io_error("wav_write"),
        },
        RecorderEvent::Interrupted {
            duration_ms,
            error: io_error("wav_finish"),
        },
    ]
}

#[test]
fn ending_with_audio_is_saved_as_recorded() {
    for ended in keeping_endings(1200) {
        let dir = tempfile::tempdir().unwrap();
        let store = JobStore::open(dir.path()).unwrap();
        let job = new_job(&store);
        write_wav(&store, &job);
        let done = complete_recording(&store, job.clone(), &ended)
            .unwrap()
            .unwrap_or_else(|| panic!("{ended:?} must keep the job"));
        assert_eq!((done.state, done.duration_ms), (JobState::Recorded, 1200));
        assert_eq!(on_disk(&store, &job), Some(done), "{ended:?}");
        assert!(store.audio_path(job.id).is_file());
    }
}

#[test]
fn ending_without_audio_removes_the_job() {
    let mut endings = keeping_endings(0);
    endings.push(RecorderEvent::Error(AudioError::MicNotResponding));
    endings.push(RecorderEvent::Error(AudioError::NotPrepared));
    for ended in endings {
        let dir = tempfile::tempdir().unwrap();
        let store = JobStore::open(dir.path()).unwrap();
        let job = new_job(&store);
        assert_eq!(
            complete_recording(&store, job.clone(), &ended).unwrap(),
            None,
            "{ended:?}"
        );
        assert!(!store.job_dir(job.id).exists(), "{ended:?}");
    }
}

#[test]
fn non_ending_event_is_rejected_and_keeps_the_job() {
    for ev in [
        RecorderEvent::Prepared {
            device_name: "Mic".into(),
        },
        RecorderEvent::Live {
            device_name: "Mic".into(),
        },
    ] {
        let dir = tempfile::tempdir().unwrap();
        let store = JobStore::open(dir.path()).unwrap();
        let job = new_job(&store);
        let e = complete_recording(&store, job.clone(), &ev).unwrap_err();
        assert_eq!(e.kind(), ErrorKind::InvalidInput);
        assert_eq!(on_disk(&store, &job).unwrap().state, JobState::Recording);
    }
}

#[test]
fn save_failure_leaves_the_job_recording_for_resume() {
    let dir = tempfile::tempdir().unwrap();
    let store = JobStore::open(dir.path()).unwrap();
    let job = new_job(&store);
    write_wav(&store, &job);
    // A directory where the atomic save writes its temp file makes every save fail.
    std::fs::create_dir(store.job_dir(job.id).join("job.json.tmp")).unwrap();
    let ended = RecorderEvent::Stopped { duration_ms: 1200 };
    assert!(complete_recording(&store, job.clone(), &ended).is_err());
    assert_eq!(on_disk(&store, &job).unwrap().state, JobState::Recording);
    assert!(store.audio_path(job.id).is_file());
}

#[test]
fn wav_finish_failure_repairs_the_header_first() {
    let dir = tempfile::tempdir().unwrap();
    let store = JobStore::open(dir.path()).unwrap();
    let job = new_job(&store);
    write_wav(&store, &job);
    // A failed finish leaves a stale header: sizes of an empty file.
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .open(store.audio_path(job.id))
        .unwrap();
    f.seek(SeekFrom::Start(4)).unwrap();
    f.write_all(&36u32.to_le_bytes()).unwrap();
    f.seek(SeekFrom::Start(40)).unwrap();
    f.write_all(&0u32.to_le_bytes()).unwrap();
    drop(f);
    let ended = RecorderEvent::Interrupted {
        duration_ms: 1100,
        error: io_error("wav_finish"),
    };
    let done = complete_recording(&store, job, &ended).unwrap().unwrap();
    assert_eq!(done.duration_ms, 1200, "the repaired file is authoritative");
    let r = hound::WavReader::open(store.audio_path(done.id)).unwrap();
    assert_eq!(r.duration(), 19_200);
}

/// A recording whose recorder thread died: the WAV's header was never finished.
fn gone(duration_ms: u64) -> RecorderEvent {
    RecorderEvent::Interrupted {
        duration_ms,
        error: AudioError::RecorderGone,
    }
}

#[test]
fn a_recording_whose_recorder_died_is_repaired_and_kept() {
    let dir = tempfile::tempdir().unwrap();
    let store = JobStore::open(dir.path()).unwrap();
    let job = new_job(&store);
    write_wav(&store, &job);
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .open(store.audio_path(job.id))
        .unwrap();
    f.seek(SeekFrom::Start(40)).unwrap();
    f.write_all(&0u32.to_le_bytes()).unwrap();
    drop(f);
    // The duration is not known: the repaired file gives it.
    let done = complete_recording(&store, job, &gone(1)).unwrap().unwrap();
    assert_eq!(done.duration_ms, 1200);
}

#[test]
fn a_recording_whose_recorder_died_before_any_audio_is_removed() {
    let dir = tempfile::tempdir().unwrap();
    let store = JobStore::open(dir.path()).unwrap();
    let job = new_job(&store);
    assert_eq!(
        complete_recording(&store, job.clone(), &gone(1)).unwrap(),
        None
    );
    assert!(!store.job_dir(job.id).exists());
}

#[test]
fn wav_write_failure_is_recognised_by_op() {
    use scribehook_core::audio::AudioError;
    let io = |op| AudioError::Io {
        op,
        kind: std::io::ErrorKind::Other,
    };
    assert!(io("wav_write").is_wav_write_failure());
    assert!(io("wav_finish").is_wav_write_failure());
    assert!(!io("resampler").is_wav_write_failure());
    assert!(
        !AudioError::Backend {
            op: "read",
            code: -1
        }
        .is_wav_write_failure()
    );
}
