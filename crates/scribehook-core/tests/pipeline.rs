use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chrono::{DateTime, Duration, FixedOffset, TimeZone, Utc};
use scribehook_core::archive::{META_FILE, TRANSCRIPT_FILE};
use scribehook_core::audio::wav::WavSink;
use scribehook_core::clock::FakeClock;
use scribehook_core::destination::{
    AuthMode, Destination, DestinationId, DestinationKind, PayloadFormat,
};
use scribehook_core::errors::{ErrorClass, Stage, StageError};
use scribehook_core::jobs::store::JobStore;
use scribehook_core::jobs::{AUDIO_FILE, FailureClass, Job, JobId, JobState, Transcript};
use scribehook_core::pipeline::{ConfigFix, Worker, WorkerDeps, WorkerEvent};
use scribehook_core::retry::GIVE_UP_LATE_FAILURES;
use scribehook_core::settings::{ArchiveSettings, Quality, Settings};
use scribehook_core::sink::{HttpSink, Sink, SinkResolver};
use scribehook_core::transcribe::elevenlabs::{ElevenLabs, ElevenLabsConfig};
use scribehook_core::transcribe::{AudioUpload, Transcriber};
use tokio::sync::mpsc::UnboundedReceiver;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn t0() -> DateTime<Utc> {
    Utc.timestamp_opt(1_800_000_000, 0).unwrap()
}

fn local(now: DateTime<Utc>) -> DateTime<FixedOffset> {
    now.with_timezone(&FixedOffset::east_opt(3600).unwrap())
}

fn dest(s: &str) -> DestinationId {
    DestinationId::new(s).unwrap()
}

/// A settings save that changed the transcription (or not) and the destinations `ids`.
fn save_fixing(transcription: bool, ids: &[&str]) -> ConfigFix {
    ConfigFix {
        transcription,
        destinations: ids.iter().map(|s| dest(s)).collect(),
    }
}

/// Resolver over a mutable table of real `HttpSink`s keyed by destination.
#[derive(Default)]
struct Table(Mutex<HashMap<DestinationId, String>>);

impl Table {
    fn set(&self, id: &DestinationId, url: &str) {
        self.0.lock().unwrap().insert(id.clone(), url.to_owned());
    }
    fn unset(&self, id: &DestinationId) {
        self.0.lock().unwrap().remove(id);
    }
}

#[async_trait]
impl SinkResolver for Table {
    async fn sink_for(
        &self,
        _: &Settings,
        id: &DestinationId,
    ) -> Result<Arc<dyn Sink>, StageError> {
        let url = self.0.lock().unwrap().get(id).cloned();
        match url {
            Some(u) => Ok(Arc::new(HttpSink::new(
                u,
                PayloadFormat::ScribeHookV1,
                AuthMode::None,
                None,
            ))),
            None => Err(StageError::config(Stage::Delivery, "destination not found")),
        }
    }
}

struct Counting {
    calls: Arc<AtomicUsize>,
}

impl Counting {
    fn new(calls: &Arc<AtomicUsize>) -> Arc<Self> {
        Arc::new(Self {
            calls: calls.clone(),
        })
    }
}

#[async_trait]
impl Transcriber for Counting {
    async fn transcribe(&self, _: &AudioUpload) -> Result<Transcript, StageError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(Transcript {
            text: "counted".into(),
            language: None,
        })
    }
}

struct Env {
    dir: tempfile::TempDir,
    clock: Arc<FakeClock>,
    table: Arc<Table>,
    stt: MockServer,
    hook: MockServer,
    archive: std::path::PathBuf,
}

impl Env {
    async fn new() -> Self {
        let stt = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/speech-to-text"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_string(r#"{"text":"hello world","language_code":"pl"}"#),
            )
            .mount(&stt)
            .await;
        let hook = MockServer::start().await;
        let table = Arc::new(Table::default());
        table.set(&dest("a"), &hook.uri());
        let dir = tempfile::tempdir().unwrap();
        let archive = dir.path().join("archive");
        Self {
            dir,
            clock: Arc::new(FakeClock::new(t0())),
            table,
            stt,
            hook,
            archive,
        }
    }

    fn jobs_dir(&self) -> std::path::PathBuf {
        self.dir.path().join("jobs")
    }

    fn store(&self) -> JobStore {
        JobStore::open(&self.jobs_dir()).unwrap()
    }

    fn elevenlabs(&self) -> Arc<dyn Transcriber> {
        Arc::new(ElevenLabs::new(ElevenLabsConfig {
            base_url: self.stt.uri(),
            api_key: "k".into(),
            model_id: "scribe_v1".into(),
            language: "pl".into(),
            tag_audio_events: false,
        }))
    }

    /// Settings with `source` "test-src", destinations "a" and "b", and the archive in
    /// the temp folder, on or off.
    fn settings(&self, archive: bool) -> Arc<Settings> {
        Arc::new(Settings {
            source: "test-src".into(),
            destinations: ["a", "b"]
                .map(|s| Destination::from_preset(dest(s), DestinationKind::Generic, s))
                .to_vec(),
            archive: ArchiveSettings {
                enabled: archive,
                dir: Some(self.archive.clone()),
                ..ArchiveSettings::default()
            },
            ..Settings::default()
        })
    }

    fn worker_with(
        &self,
        transcriber: Arc<dyn Transcriber>,
        archive: bool,
    ) -> (Worker, UnboundedReceiver<WorkerEvent>) {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let w = Worker::new(WorkerDeps {
            store: self.store(),
            transcriber,
            sinks: self.table.clone(),
            settings: self.settings(archive),
            clock: self.clock.clone(),
            events: tx,
        });
        (w, rx)
    }

    fn worker(&self, archive: bool) -> (Worker, UnboundedReceiver<WorkerEvent>) {
        self.worker_with(self.elevenlabs(), archive)
    }

    /// A job with real audio, in state `Recorded`, created `secs` after t0.
    fn recorded(&self, secs: i64, destination: &str) -> Job {
        let store = self.store();
        let now = t0() + Duration::seconds(secs);
        let mut job = store
            .create(now, local(now), Quality::Khz16, "Mic", &dest(destination))
            .unwrap();
        let mut w = WavSink::create(&store.audio_path(job.id), 16_000).unwrap();
        w.write(&vec![0.25f32; 16_000]).unwrap();
        job.duration_ms = w.finish().unwrap();
        job.state = JobState::Recorded;
        store.save(&job).unwrap();
        job
    }

    fn load(&self, id: JobId) -> Option<Job> {
        self.store()
            .load_all()
            .unwrap()
            .into_iter()
            .find(|j| j.id == id)
    }
}

fn assert_failed(j: &Job, class: FailureClass) {
    assert_eq!((j.state, j.failure), (JobState::Failed, Some(class)));
}

/// Makes every later `save` of this job fail: `job.json` becomes a directory.
fn break_saves(store: &JobStore, id: JobId) {
    let f = store.job_dir(id).join("job.json");
    std::fs::remove_file(&f).unwrap();
    std::fs::create_dir(&f).unwrap();
}

fn restore_saves(store: &JobStore, id: JobId) {
    std::fs::remove_dir(store.job_dir(id).join("job.json")).unwrap();
}

fn assert_send<T: Send>(_: &T) {}

fn drain(rx: &mut UnboundedReceiver<WorkerEvent>) -> Vec<WorkerEvent> {
    let mut v = Vec::new();
    while let Ok(e) = rx.try_recv() {
        v.push(e);
    }
    v
}

async fn hook_status(env: &Env, status: u16) {
    env.hook.reset().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(status))
        .mount(&env.hook)
        .await;
}

fn archive_entries(root: &Path) -> Vec<std::path::PathBuf> {
    scribehook_core::archive::list_entries(root)
        .unwrap()
        .into_iter()
        .map(|e| e.dir)
        .collect()
}

#[tokio::test]
async fn happy_path_delivers_and_archives() {
    let env = Env::new().await;
    hook_status(&env, 200).await;
    let job = env.recorded(0, "a");
    let (mut w, mut rx) = env.worker(true);
    assert_eq!(w.resume().unwrap(), 1);
    assert_eq!(w.run_once().await, Some(job.id));
    assert_eq!(w.run_once().await, None);
    assert!(env.load(job.id).is_none());
    let entries = archive_entries(&env.archive);
    assert_eq!(entries.len(), 1);
    assert_eq!(
        std::fs::read_to_string(entries[0].join(TRANSCRIPT_FILE)).unwrap(),
        "hello world"
    );
    assert!(entries[0].join(META_FILE).is_file());
    assert!(entries[0].join(AUDIO_FILE).is_file());
    let evs = drain(&mut rx);
    assert!(evs.contains(&WorkerEvent::Delivered { id: job.id }));
    assert_eq!(
        evs.last(),
        Some(&WorkerEvent::QueueChanged {
            pending: 0,
            failed: 0
        })
    );
    let body: serde_json::Value =
        serde_json::from_slice(&env.hook.received_requests().await.unwrap()[0].body).unwrap();
    assert_eq!(body["text"], "hello world");
    assert_eq!(body["source"], "test-src");
}

#[tokio::test]
async fn happy_path_without_archive_removes_job() {
    let env = Env::new().await;
    hook_status(&env, 200).await;
    let job = env.recorded(0, "a");
    let (mut w, _rx) = env.worker(false);
    w.resume().unwrap();
    assert_eq!(w.run_once().await, Some(job.id));
    assert!(!env.store().job_dir(job.id).exists());
    assert!(!env.archive.exists());
}

#[tokio::test]
async fn webhook_500_then_ok_does_not_retranscribe() {
    let env = Env::new().await;
    hook_status(&env, 500).await;
    let calls = Arc::new(AtomicUsize::new(0));
    let job = env.recorded(0, "a");
    let (mut w, mut rx) = env.worker_with(Counting::new(&calls), false);
    w.resume().unwrap();
    assert_eq!(w.run_once().await, Some(job.id));
    let saved = env.load(job.id).unwrap();
    assert_eq!(saved.state, JobState::Transcribed);
    assert_eq!(saved.attempts, 1);
    assert_eq!(saved.transcript.unwrap().text, "counted");
    assert!(
        drain(&mut rx)
            .iter()
            .any(|e| matches!(e, WorkerEvent::Retrying { id, .. } if *id == job.id))
    );
    assert_eq!(w.run_once().await, None, "not due yet");
    hook_status(&env, 200).await;
    env.clock.advance(Duration::seconds(10));
    assert_eq!(w.run_once().await, Some(job.id));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(env.load(job.id).is_none());
}

#[tokio::test]
async fn retry_schedule_applied() {
    let env = Env::new().await;
    hook_status(&env, 503).await;
    let job = env.recorded(0, "a");
    let (mut w, _rx) = env.worker(false);
    w.resume().unwrap();
    w.run_once().await;
    assert_eq!(
        env.load(job.id).unwrap().next_attempt_at,
        Some(t0() + Duration::seconds(10))
    );
    assert_eq!(w.next_due_at(), Some(t0() + Duration::seconds(10)));
    env.clock.advance(Duration::seconds(10));
    w.run_once().await;
    let j = env.load(job.id).unwrap();
    assert_eq!(j.attempts, 2);
    assert_eq!(j.first_failure_at, Some(t0()));
    assert_eq!(j.next_attempt_at, Some(t0() + Duration::seconds(40)));
}

#[tokio::test]
async fn a_retry_waits_as_long_as_the_server_asks() {
    let env = Env::new().await;
    env.hook.reset().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(429).insert_header("retry-after", "300"))
        .mount(&env.hook)
        .await;
    let job = env.recorded(0, "a");
    let (mut w, _rx) = env.worker(false);
    w.resume().unwrap();
    w.run_once().await;
    let j = env.load(job.id).unwrap();
    assert_eq!(j.next_attempt_at, Some(t0() + Duration::seconds(300)));
    assert_eq!(j.last_error.unwrap().retry_after_secs, Some(300));
}

#[tokio::test]
async fn a_shorter_wait_than_the_schedule_is_not_used() {
    let env = Env::new().await;
    env.hook.reset().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(503).insert_header("retry-after", "1"))
        .mount(&env.hook)
        .await;
    let job = env.recorded(0, "a");
    let (mut w, _rx) = env.worker(false);
    w.resume().unwrap();
    w.run_once().await;
    let j = env.load(job.id).unwrap();
    assert_eq!(j.next_attempt_at, Some(t0() + Duration::seconds(10)));
}

#[tokio::test]
async fn a_note_the_webhook_redirected_is_not_sent_again_by_itself() {
    let env = Env::new().await;
    hook_status(&env, 302).await;
    let job = env.recorded(0, "a");
    let (mut w, _rx) = env.worker(false);
    w.resume().unwrap();
    w.run_once().await;
    assert_failed(&env.load(job.id).unwrap(), FailureClass::Config);
    assert_eq!(w.requeue_after_fix(&save_fixing(true, &["a"])).unwrap(), 0);
    assert_eq!(w.requeue_config_failures_at_start().unwrap(), 0);
    assert_failed(&env.load(job.id).unwrap(), FailureClass::Config);
}

#[tokio::test]
async fn job_due_after_sleep_runs_immediately() {
    let env = Env::new().await;
    hook_status(&env, 503).await;
    let job = env.recorded(0, "a");
    let (mut w, _rx) = env.worker(false);
    w.resume().unwrap();
    w.run_once().await;
    hook_status(&env, 200).await;
    env.clock.advance(Duration::hours(5));
    assert_eq!(w.run_once().await, Some(job.id));
    assert!(env.load(job.id).is_none());
}

#[tokio::test]
async fn the_give_up_window_comes_from_the_settings() {
    let env = Env::new().await;
    hook_status(&env, 503).await;
    let job = env.recorded(0, "a");
    let (mut w, _rx) = env.worker(false);
    let mut s = (**w.settings()).clone();
    s.give_up_after_hours = 2;
    w.reconfigure(env.elevenlabs(), Arc::new(s));
    w.resume().unwrap();
    w.run_once().await;
    env.clock.advance(Duration::hours(3));
    for _ in 0..GIVE_UP_LATE_FAILURES {
        assert_eq!(w.run_once().await, Some(job.id));
        env.clock.advance(Duration::hours(1));
    }
    let j = env.load(job.id).unwrap();
    assert_eq!(
        j.failure,
        Some(FailureClass::Exhausted),
        "past 2 h, not 24 h"
    );
}

#[tokio::test]
async fn exhausted_moves_to_failed() {
    let env = Env::new().await;
    hook_status(&env, 503).await;
    let job = env.recorded(0, "a");
    let (mut w, mut rx) = env.worker(false);
    w.resume().unwrap();
    w.run_once().await;
    env.clock.advance(Duration::hours(25));
    // Past the window, a job still gets its last few attempts.
    for _ in 1..GIVE_UP_LATE_FAILURES {
        assert_eq!(w.run_once().await, Some(job.id));
        assert_eq!(env.load(job.id).unwrap().state, JobState::Transcribed);
        env.clock.advance(Duration::hours(1));
    }
    assert_eq!(w.run_once().await, Some(job.id));
    let j = env.load(job.id).unwrap();
    assert_eq!(j.state, JobState::Failed);
    assert_eq!(j.failure, Some(FailureClass::Exhausted));
    assert_eq!(j.next_attempt_at, None);
    assert!(drain(&mut rx).contains(&WorkerEvent::Failed {
        id: job.id,
        class: FailureClass::Exhausted
    }));
    assert_eq!(w.next_due_at(), None);
    assert_eq!(w.run_once().await, None);
}

#[tokio::test]
async fn config_error_then_requeue_after_settings_fix() {
    let env = Env::new().await;
    hook_status(&env, 401).await;
    let job = env.recorded(0, "a");
    let (mut w, _rx) = env.worker(false);
    w.resume().unwrap();
    w.run_once().await;
    let j = env.load(job.id).unwrap();
    assert_eq!(
        (j.state, j.failure),
        (JobState::Failed, Some(FailureClass::Config))
    );
    assert!(j.transcript.is_some());
    assert_eq!(w.run_once().await, None);

    hook_status(&env, 200).await;
    // A save that changed something else (a theme, the transcription) leaves it failed.
    assert_eq!(w.requeue_after_fix(&ConfigFix::default()).unwrap(), 0);
    assert_eq!(w.requeue_after_fix(&save_fixing(true, &["b"])).unwrap(), 0);
    assert_failed(&env.load(job.id).unwrap(), FailureClass::Config);
    assert_eq!(w.requeue_after_fix(&save_fixing(false, &["a"])).unwrap(), 1);
    let j = env.load(job.id).unwrap();
    assert_eq!(j.state, JobState::Transcribed);
    assert_eq!((j.attempts, j.failure, j.last_error), (0, None, None));
    // The reminder keeps counting from the first failure.
    assert_eq!(j.first_failure_at, Some(t0()));
    assert_eq!(w.run_once().await, Some(job.id));
    assert!(env.load(job.id).is_none());
}

#[tokio::test]
async fn content_error_is_terminal_until_manual_retry() {
    let env = Env::new().await;
    hook_status(&env, 422).await;
    let job = env.recorded(0, "a");
    let (mut w, _rx) = env.worker(false);
    w.resume().unwrap();
    w.run_once().await;
    let j = env.load(job.id).unwrap();
    assert_eq!(j.failure, Some(FailureClass::Content));
    assert_eq!(
        w.requeue_after_fix(&save_fixing(true, &["a"])).unwrap(),
        0,
        "content is manual only"
    );
    assert_eq!(w.run_once().await, None);

    hook_status(&env, 200).await;
    assert_eq!(w.retry_failed(Some(JobId::nil())).unwrap(), 0);
    assert_eq!(w.retry_failed(Some(job.id)).unwrap(), 1);
    assert_eq!(w.run_once().await, Some(job.id));
    assert!(env.load(job.id).is_none());
}

#[tokio::test]
async fn retry_failed_all_requeues_every_failed_job() {
    let env = Env::new().await;
    hook_status(&env, 422).await;
    env.recorded(0, "a");
    env.recorded(1, "a");
    let (mut w, _rx) = env.worker(false);
    w.resume().unwrap();
    w.run_once().await;
    w.run_once().await;
    assert_eq!(w.retry_failed(None).unwrap(), 2);
}

#[tokio::test]
async fn fifo_order() {
    let env = Env::new().await;
    hook_status(&env, 200).await;
    let a = env.recorded(0, "a");
    let b = env.recorded(1, "a");
    let c = env.recorded(2, "a");
    let (mut w, _rx) = env.worker(false);
    assert_eq!(w.resume().unwrap(), 3);
    assert_eq!(w.run_once().await, Some(a.id));
    assert_eq!(w.run_once().await, Some(b.id));
    assert_eq!(w.run_once().await, Some(c.id));
    assert_eq!(w.run_once().await, None);
}

#[tokio::test]
async fn resume_turns_recording_into_recorded_and_repairs_wav() {
    let env = Env::new().await;
    let store = env.store();
    let now = t0();
    let job = store
        .create(now, local(now), Quality::Khz16, "Mic", &dest("a"))
        .unwrap();
    assert_eq!(job.state, JobState::Recording);
    let mut sink = WavSink::create(&store.audio_path(job.id), 16_000).unwrap();
    sink.write(&vec![0.1f32; 24_000]).unwrap();
    drop(sink); // simulated crash: never finished
    let (mut w, _rx) = env.worker(false);
    assert_eq!(w.resume().unwrap(), 1);
    let j = env.load(job.id).unwrap();
    assert_eq!(j.state, JobState::Recorded);
    assert_eq!(j.duration_ms, 1500);
}

#[tokio::test]
async fn resume_discards_recording_with_empty_audio() {
    let env = Env::new().await;
    let store = env.store();
    let empty = store
        .create(t0(), local(t0()), Quality::Khz16, "Mic", &dest("a"))
        .unwrap();
    drop(WavSink::create(&store.audio_path(empty.id), 16_000).unwrap());
    let t1 = t0() + Duration::seconds(1);
    let missing = store
        .create(t1, local(t1), Quality::Khz16, "Mic", &dest("a"))
        .unwrap();
    let (mut w, _rx) = env.worker(false);
    assert_eq!(w.resume().unwrap(), 0);
    assert!(!store.job_dir(empty.id).exists());
    assert!(!store.job_dir(missing.id).exists());
}

#[tokio::test]
async fn resume_discards_recording_shorter_than_a_wav_header() {
    let env = Env::new().await;
    let store = env.store();
    let mut ids = Vec::new();
    for (i, len) in [0usize, 20, 43].into_iter().enumerate() {
        let t = t0() + Duration::seconds(i as i64);
        let job = store
            .create(t, local(t), Quality::Khz16, "Mic", &dest("a"))
            .unwrap();
        std::fs::write(store.audio_path(job.id), vec![b'R'; len]).unwrap();
        ids.push(job.id);
    }
    let (mut w, _rx) = env.worker(false);
    assert_eq!(w.resume().unwrap(), 0);
    assert!(w.jobs().is_empty());
    for id in ids {
        assert!(!store.job_dir(id).exists());
    }
}

#[tokio::test]
async fn resume_marks_unreadable_recording_failed_and_keeps_audio() {
    let env = Env::new().await;
    let store = env.store();
    let job = store
        .create(t0(), local(t0()), Quality::Khz16, "Mic", &dest("a"))
        .unwrap();
    // Long enough to hold a header, but not a WAV.
    std::fs::write(store.audio_path(job.id), [b'x'; 64]).unwrap();
    let (mut w, _rx) = env.worker(false);
    assert_eq!(w.resume().unwrap(), 0);
    let j = env.load(job.id).unwrap();
    assert_eq!(
        (j.state, j.failure),
        (JobState::Failed, Some(FailureClass::Content))
    );
    assert_eq!(j.last_error.unwrap().detail, "unreadable recording");
    assert!(store.audio_path(job.id).is_file());
}

#[tokio::test]
async fn job_keeps_its_destination_after_switch() {
    let env = Env::new().await;
    let other = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&other)
        .await;
    hook_status(&env, 200).await;
    env.table.set(&dest("b"), &other.uri());
    let job = env.recorded(0, "a");
    let _active_is_now_b = env.recorded(1, "b");
    let (mut w, _rx) = env.worker(false);
    w.resume().unwrap();
    assert_eq!(w.run_once().await, Some(job.id));
    assert_eq!(env.hook.received_requests().await.unwrap().len(), 1);
    assert_eq!(other.received_requests().await.unwrap().len(), 0);
}

#[tokio::test]
async fn deleted_destination_fails_config_then_requeues() {
    let env = Env::new().await;
    hook_status(&env, 200).await;
    let job = env.recorded(0, "a");
    env.table.unset(&dest("a"));
    let (mut w, _rx) = env.worker(false);
    w.resume().unwrap();
    assert_eq!(w.run_once().await, Some(job.id));
    let j = env.load(job.id).unwrap();
    assert_eq!(
        (j.state, j.failure),
        (JobState::Failed, Some(FailureClass::Config))
    );
    assert_eq!(j.last_error.unwrap().stage, Stage::Delivery);
    assert!(j.transcript.is_some());

    env.table.set(&dest("a"), &env.hook.uri());
    assert_eq!(w.requeue_after_fix(&save_fixing(false, &["a"])).unwrap(), 1);
    assert_eq!(w.run_once().await, Some(job.id));
    assert!(env.load(job.id).is_none());
}

#[tokio::test]
async fn config_failures_of_a_deleted_destination_are_not_requeued() {
    let env = Env::new().await;
    hook_status(&env, 200).await;
    let job = env.recorded(0, "a");
    env.table.unset(&dest("a"));
    let (mut w, _rx) = env.worker(false);
    w.resume().unwrap();
    w.run_once().await;
    assert_failed(&env.load(job.id).unwrap(), FailureClass::Config);
    // Saves while "a" is gone leave it failed: no retry, no new failure notice.
    w.reconfigure(env.elevenlabs(), Arc::new(Settings::default()));
    assert_eq!(
        w.requeue_after_fix(&save_fixing(true, &["a", "b"]))
            .unwrap(),
        0
    );
    assert_eq!(w.requeue_config_failures_at_start().unwrap(), 0);
    assert_failed(&env.load(job.id).unwrap(), FailureClass::Config);
    // Once "a" exists again (a restored settings file), it is retried.
    env.table.set(&dest("a"), &env.hook.uri());
    w.reconfigure(env.elevenlabs(), env.settings(false));
    assert_eq!(w.requeue_after_fix(&save_fixing(false, &["a"])).unwrap(), 1);
}

#[tokio::test]
async fn restart_resumes_queue() {
    let env = Env::new().await;
    hook_status(&env, 503).await;
    let calls = Arc::new(AtomicUsize::new(0));
    let job = env.recorded(0, "a");
    {
        let (mut w, _rx) = env.worker_with(Counting::new(&calls), false);
        w.resume().unwrap();
        w.run_once().await;
    }
    hook_status(&env, 200).await;
    env.clock.advance(Duration::minutes(1));
    let (mut w2, _rx) = env.worker_with(Counting::new(&calls), false);
    assert_eq!(w2.resume().unwrap(), 1);
    assert_eq!(w2.next_due_at(), Some(t0() + Duration::seconds(10)));
    assert_eq!(w2.run_once().await, Some(job.id));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(env.load(job.id).is_none());
}

#[tokio::test]
async fn empty_transcription_fails_content_and_keeps_audio() {
    let env = Env::new().await;
    env.stt.reset().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"text":"  "}"#))
        .mount(&env.stt)
        .await;
    let job = env.recorded(0, "a");
    let (mut w, _rx) = env.worker(true);
    w.resume().unwrap();
    assert_eq!(w.run_once().await, Some(job.id));
    let j = env.load(job.id).unwrap();
    assert_eq!(
        (j.state, j.failure),
        (JobState::Failed, Some(FailureClass::Content))
    );
    assert_eq!(j.last_error.unwrap().class, ErrorClass::Content);
    assert!(env.store().audio_path(job.id).is_file());
    assert!(env.hook.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn transcription_rejections_requeue_after_a_transcription_settings_change() {
    let env = Env::new().await;
    // Rejected by the webhook: not a transcription setting.
    hook_status(&env, 422).await;
    let by_hook = env.recorded(0, "a");
    let (mut w, _rx) = env.worker(false);
    w.resume().unwrap();
    w.run_once().await;
    assert_failed(&env.load(by_hook.id).unwrap(), FailureClass::Content);
    // Rejected by the transcription service (a wrong language code, for example).
    env.stt.reset().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(422))
        .mount(&env.stt)
        .await;
    let by_stt = env.recorded(1, "a");
    w.resume().unwrap();
    w.run_once().await;
    assert_failed(&env.load(by_stt.id).unwrap(), FailureClass::Content);
    // A recording that cannot be read: no setting helps.
    let store = env.store();
    let unreadable = store
        .create(t0(), local(t0()), Quality::Khz16, "Mic", &dest("a"))
        .unwrap();
    std::fs::write(store.audio_path(unreadable.id), [b'x'; 64]).unwrap();
    w.resume().unwrap();
    assert_failed(&env.load(unreadable.id).unwrap(), FailureClass::Content);

    assert_eq!(w.requeue_after_fix(&ConfigFix::default()).unwrap(), 0);
    assert_eq!(w.requeue_after_fix(&save_fixing(true, &[])).unwrap(), 1);
    assert_eq!(env.load(by_stt.id).unwrap().state, JobState::Recorded);
    assert_eq!(env.load(by_hook.id).unwrap().state, JobState::Failed);
    assert_eq!(env.load(unreadable.id).unwrap().state, JobState::Failed);
}

#[tokio::test]
async fn transcription_retryable_error_backs_off() {
    let env = Env::new().await;
    env.stt.reset().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(429))
        .mount(&env.stt)
        .await;
    let job = env.recorded(0, "a");
    let (mut w, _rx) = env.worker(false);
    w.resume().unwrap();
    w.run_once().await;
    let j = env.load(job.id).unwrap();
    assert_eq!(j.state, JobState::Recorded);
    assert_eq!(j.next_attempt_at, Some(t0() + Duration::seconds(10)));
}

#[tokio::test]
async fn delivered_but_archive_failed_is_retried_after_resume() {
    let env = Env::new().await;
    hook_status(&env, 200).await;
    let job = env.recorded(0, "a");
    // A plain file where the archive root should be makes archiving fail.
    std::fs::write(&env.archive, b"blocker").unwrap();
    let (mut w, mut rx) = env.worker(true);
    w.resume().unwrap();
    assert_eq!(w.run_once().await, Some(job.id));
    assert_eq!(env.load(job.id).unwrap().state, JobState::Delivered);
    assert!(drain(&mut rx).contains(&WorkerEvent::ArchiveError { id: job.id }));
    assert_eq!(w.retry_archives(true), 0);

    std::fs::remove_file(&env.archive).unwrap();
    let (mut w2, _rx) = env.worker(true);
    assert_eq!(w2.resume().unwrap(), 0);
    // Resuming leaves the archive alone (it may be an offline share).
    assert_eq!(env.load(job.id).unwrap().state, JobState::Delivered);
    assert_eq!(w2.retry_archives(true), 1);
    assert!(env.load(job.id).is_none());
    assert_eq!(archive_entries(&env.archive).len(), 1);
    assert_eq!(env.hook.received_requests().await.unwrap().len(), 1);
}

#[tokio::test]
async fn resume_sweeps_moved_and_partial_leftovers() {
    let env = Env::new().await;
    let root = env.jobs_dir();
    std::fs::create_dir_all(root.join(".abc.moved")).unwrap();
    std::fs::write(root.join(".abc.moved").join("audio.wav"), b"x").unwrap();
    std::fs::create_dir_all(root.join(".def.partial")).unwrap();
    std::fs::write(root.join(".ghi.partial"), b"x").unwrap();
    std::fs::write(root.join(".keep"), b"x").unwrap();
    std::fs::write(root.join("notes.partial"), b"x").unwrap();
    let (mut w, _rx) = env.worker(false);
    w.resume().unwrap();
    assert!(!root.join(".abc.moved").exists());
    assert!(!root.join(".def.partial").exists());
    assert!(!root.join(".ghi.partial").exists());
    assert!(root.join(".keep").exists());
    assert!(root.join("notes.partial").exists());
}

#[tokio::test]
async fn failed_save_does_not_hot_loop() {
    let env = Env::new().await;
    hook_status(&env, 500).await;
    let calls = Arc::new(AtomicUsize::new(0));
    let job = env.recorded(0, "a");
    let (mut w, mut rx) = env.worker_with(Counting::new(&calls), false);
    w.resume().unwrap();
    break_saves(&env.store(), job.id);
    assert_eq!(w.run_once().await, Some(job.id));
    assert_eq!(w.run_once().await, None, "retry is scheduled in memory");
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(w.jobs()[0].state, JobState::Transcribed);
    assert!(w.jobs()[0].next_attempt_at.is_some());
    assert!(
        drain(&mut rx)
            .iter()
            .any(|e| matches!(e, WorkerEvent::Retrying { .. }))
    );
}

#[tokio::test]
async fn save_failure_after_transcription_does_not_retranscribe() {
    let env = Env::new().await;
    hook_status(&env, 503).await;
    let calls = Arc::new(AtomicUsize::new(0));
    let job = env.recorded(0, "a");
    let (mut w, _rx) = env.worker_with(Counting::new(&calls), false);
    w.resume().unwrap();
    break_saves(&env.store(), job.id);
    w.run_once().await;
    restore_saves(&env.store(), job.id);
    // Not due yet, but run_once first flushes the jobs that failed to save.
    assert_eq!(w.run_once().await, None);
    assert_eq!(env.load(job.id).unwrap().state, JobState::Transcribed);
    hook_status(&env, 200).await;
    env.clock.advance(Duration::seconds(10));
    assert_eq!(w.run_once().await, Some(job.id));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(env.load(job.id).is_none());
}

#[tokio::test]
async fn enqueue_after_resume_is_processed() {
    let env = Env::new().await;
    hook_status(&env, 200).await;
    let (mut w, mut rx) = env.worker(false);
    assert_eq!(w.resume().unwrap(), 0);
    let job = env.recorded(0, "a");
    w.enqueue(job.clone()).unwrap();
    assert_eq!(w.jobs().len(), 1);
    assert!(drain(&mut rx).contains(&WorkerEvent::QueueChanged {
        pending: 1,
        failed: 0
    }));
    assert_eq!(w.run_once().await, Some(job.id));
    assert!(w.jobs().is_empty());
}

#[tokio::test]
async fn enqueue_rejects_non_recorded() {
    let env = Env::new().await;
    let (mut w, _rx) = env.worker(false);
    w.resume().unwrap();
    let mut job = env.recorded(0, "a");
    job.state = JobState::Recording;
    let e = w.enqueue(job.clone()).unwrap_err();
    assert_eq!(e.kind(), std::io::ErrorKind::InvalidInput);
    job.state = JobState::Transcribed;
    assert!(w.enqueue(job.clone()).is_err());
    job.state = JobState::Recorded;
    w.enqueue(job.clone()).unwrap();
    assert_eq!(
        w.enqueue(job).unwrap_err().kind(),
        std::io::ErrorKind::InvalidInput,
        "duplicate id"
    );
    assert_eq!(w.jobs().len(), 1);
}

#[tokio::test]
async fn reconfigure_uses_new_transcriber_on_requeue() {
    let env = Env::new().await;
    hook_status(&env, 200).await;
    env.stt.reset().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(401))
        .mount(&env.stt)
        .await;
    let job = env.recorded(0, "a");
    let (mut w, _rx) = env.worker(false);
    w.resume().unwrap();
    w.run_once().await;
    assert_failed(&env.load(job.id).unwrap(), FailureClass::Config);
    let calls = Arc::new(AtomicUsize::new(0));
    w.reconfigure(Counting::new(&calls), env.settings(true));
    // Another destination's change does not help a note the transcription refused.
    assert_eq!(w.requeue_after_fix(&save_fixing(false, &["b"])).unwrap(), 0);
    assert_eq!(w.requeue_after_fix(&save_fixing(true, &[])).unwrap(), 1);
    assert_eq!(w.run_once().await, Some(job.id));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(env.load(job.id).is_none());
    assert_eq!(
        archive_entries(&env.archive).len(),
        1,
        "new archive root used"
    );
}

#[tokio::test]
async fn a_failure_right_after_a_long_sleep_is_retried() {
    let env = Env::new().await;
    hook_status(&env, 503).await;
    let job = env.recorded(0, "a");
    let (mut w, _rx) = env.worker(false);
    w.resume().unwrap();
    w.run_once().await; // fails on Friday evening
    env.clock.advance(Duration::hours(62)); // the laptop slept until Monday
    w.run_once().await; // the network is not up yet
    let j = env.load(job.id).unwrap();
    assert_eq!(j.state, JobState::Transcribed);
    assert!(j.next_attempt_at.is_some());
    hook_status(&env, 200).await;
    env.clock.advance(Duration::hours(1));
    w.run_once().await;
    assert!(env.load(job.id).is_none(), "delivered");
}

#[tokio::test]
async fn give_up_window_restarts_with_each_stage() {
    let env = Env::new().await;
    hook_status(&env, 503).await;
    env.stt.reset().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(503))
        .up_to_n_times(1)
        .mount(&env.stt)
        .await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"text":"hi"}"#))
        .mount(&env.stt)
        .await;
    let job = env.recorded(0, "a");
    let (mut w, _rx) = env.worker(false);
    w.resume().unwrap();
    w.run_once().await; // transcription fails, first_failure_at = t0
    env.clock.advance(Duration::seconds(10));
    w.run_once().await; // transcription ok, delivery fails
    let j = env.load(job.id).unwrap();
    assert_eq!((j.state, j.attempts), (JobState::Transcribed, 1));
    // The reminder still counts from the job's first failure; the give-up from the
    // delivery's.
    assert_eq!(j.first_failure_at, Some(t0()));
    assert_eq!(j.stage_failed_at, Some(t0() + Duration::seconds(10)));
    env.clock.advance(Duration::hours(23));
    w.run_once().await;
    assert_eq!(env.load(job.id).unwrap().state, JobState::Transcribed);
}

#[tokio::test]
async fn future_dated_retry_after_clock_correction_is_due() {
    let env = Env::new().await;
    hook_status(&env, 503).await;
    let job = env.recorded(0, "a");
    let (mut w, _rx) = env.worker(false);
    w.resume().unwrap();
    w.run_once().await;
    hook_status(&env, 200).await;
    // The clock was set back far enough that the schedule is beyond the longest backoff.
    env.clock.set(t0() - Duration::hours(3));
    assert_eq!(w.next_due_at(), Some(t0() - Duration::hours(3)));
    assert_eq!(w.run_once().await, Some(job.id));
    assert!(env.load(job.id).is_none());
}

#[tokio::test]
async fn retry_failed_one_leaves_others() {
    let env = Env::new().await;
    hook_status(&env, 422).await;
    let a = env.recorded(0, "a");
    let b = env.recorded(1, "a");
    let (mut w, _rx) = env.worker(false);
    w.resume().unwrap();
    w.run_once().await;
    w.run_once().await;
    assert_eq!(w.retry_failed(Some(b.id)).unwrap(), 1);
    assert_failed(&env.load(a.id).unwrap(), FailureClass::Content);
    assert_eq!(env.load(b.id).unwrap().state, JobState::Transcribed);
}

#[tokio::test]
async fn worker_and_run_once_future_are_send() {
    let env = Env::new().await;
    let (mut w, _rx) = env.worker(false);
    assert_send(&w);
    let fut = w.run_once();
    assert_send(&fut);
}

#[tokio::test]
async fn run_once_returns_some_after_transcription_failure() {
    let env = Env::new().await;
    env.stt.reset().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&env.stt)
        .await;
    let job = env.recorded(0, "a");
    let (mut w, _rx) = env.worker(false);
    w.resume().unwrap();
    assert_eq!(w.run_once().await, Some(job.id));
    assert_eq!(w.run_once().await, None);
}

#[tokio::test]
async fn terminal_failure_is_stamped_for_the_reminder() {
    let env = Env::new().await;
    hook_status(&env, 401).await;
    let job = env.recorded(0, "a");
    let (mut w, _rx) = env.worker(false);
    w.resume().unwrap();
    w.run_once().await;
    let j = env.load(job.id).unwrap();
    assert_failed(&j, FailureClass::Config);
    assert_eq!(j.first_failure_at, Some(t0()));
    let later = t0() + Duration::days(8);
    assert_eq!(
        scribehook_core::retention::overdue_failed(w.jobs(), later, 7),
        vec![job.id]
    );
}

#[tokio::test]
async fn unreadable_recording_is_stamped_for_the_reminder() {
    let env = Env::new().await;
    let store = env.store();
    let job = store
        .create(t0(), local(t0()), Quality::Khz16, "Mic", &dest("a"))
        .unwrap();
    std::fs::write(store.audio_path(job.id), [b'x'; 64]).unwrap();
    let (mut w, _rx) = env.worker(false);
    w.resume().unwrap();
    assert_eq!(env.load(job.id).unwrap().first_failure_at, Some(t0()));
    let later = t0() + Duration::days(8);
    assert_eq!(
        scribehook_core::retention::overdue_failed(w.jobs(), later, 7),
        vec![job.id]
    );
}

/// Three jobs: `failed` (Failed/Content), `retrying` (a retry scheduled), `queued` (Recorded).
async fn three_states(env: &Env, w: &mut Worker) -> (JobId, JobId, JobId) {
    let failed = env.recorded(0, "a").id;
    let retrying = env.recorded(1, "a").id;
    let queued = env.recorded(2, "a").id;
    w.resume().unwrap();
    hook_status(env, 422).await;
    assert_eq!(w.run_once().await, Some(failed));
    hook_status(env, 503).await;
    assert_eq!(w.run_once().await, Some(retrying));
    (failed, retrying, queued)
}

#[tokio::test]
async fn summary_counts_states() {
    let env = Env::new().await;
    let (mut w, _rx) = env.worker(false);
    let empty = w.summary();
    assert_eq!(
        (
            empty.pending,
            empty.failed,
            empty.retrying,
            empty.oldest_failed_at
        ),
        (0, 0, 0, None)
    );
    three_states(&env, &mut w).await;
    let s = w.summary();
    assert_eq!((s.pending, s.failed, s.retrying), (2, 1, 1));
    assert_eq!(s.oldest_failed_at, Some(t0()));
}

#[tokio::test]
async fn delete_failed_one_and_all() {
    let env = Env::new().await;
    let (mut w, mut rx) = env.worker(false);
    let (failed, retrying, queued) = three_states(&env, &mut w).await;
    drain(&mut rx);

    assert_eq!(w.delete_failed(Some(queued)).unwrap(), 0, "not Failed");
    assert_eq!(w.delete_failed(Some(retrying)).unwrap(), 0, "not Failed");
    assert!(env.load(queued).is_some() && env.load(retrying).is_some());
    assert!(
        drain(&mut rx).is_empty(),
        "nothing changed, nothing announced"
    );

    assert_eq!(w.delete_failed(Some(failed)).unwrap(), 1);
    assert!(!env.store().job_dir(failed).exists());
    assert!(w.jobs().iter().all(|j| j.id != failed));
    assert_eq!(
        drain(&mut rx).last(),
        Some(&WorkerEvent::QueueChanged {
            pending: 2,
            failed: 0
        })
    );
}

#[tokio::test]
async fn delete_all_failed_keeps_other_jobs() {
    let env = Env::new().await;
    hook_status(&env, 422).await;
    let a = env.recorded(0, "a").id;
    let b = env.recorded(1, "a").id;
    let (mut w, _rx) = env.worker(false);
    w.resume().unwrap();
    w.run_once().await;
    w.run_once().await;
    let c = env.recorded(2, "a");
    w.enqueue(c.clone()).unwrap();
    assert_eq!(w.delete_failed(None).unwrap(), 2);
    assert!(env.load(a).is_none() && env.load(b).is_none());
    assert_eq!(env.load(c.id).unwrap().state, JobState::Recorded);
    assert_eq!(w.summary().failed, 0);
}

#[tokio::test]
async fn relocate_moves_queue_and_keeps_processing() {
    let env = Env::new().await;
    let (mut w, _rx) = env.worker(false);
    let (failed, retrying, queued) = three_states(&env, &mut w).await;
    let to = env.dir.path().join("moved");
    w.relocate(&to).unwrap();
    assert_eq!(w.store_root(), to.as_path());
    for id in [failed, retrying, queued] {
        assert!(to.join(id.to_string()).join("job.json").is_file());
        assert!(!env.jobs_dir().join(id.to_string()).exists());
    }
    hook_status(&env, 200).await;
    assert_eq!(
        w.run_once().await,
        Some(queued),
        "processing reads the new root"
    );
    assert!(
        !to.join(queued.to_string()).exists(),
        "delivered and removed there"
    );
}

/// Resolves every destination to a Discord webhook at one URL.
struct DiscordAt(String);

#[async_trait]
impl SinkResolver for DiscordAt {
    async fn sink_for(&self, _: &Settings, _: &DestinationId) -> Result<Arc<dyn Sink>, StageError> {
        Ok(Arc::new(HttpSink::new(
            self.0.clone(),
            PayloadFormat::DiscordV1,
            AuthMode::None,
            None,
        )))
    }
}

/// A transcriber whose note is too long for one Discord message (four parts).
struct LongNote;

#[async_trait]
impl Transcriber for LongNote {
    async fn transcribe(&self, _: &AudioUpload) -> Result<Transcript, StageError> {
        Ok(Transcript {
            text: "słowo ".repeat(1000),
            language: None,
        })
    }
}

#[tokio::test]
async fn a_split_chat_note_resumes_after_the_parts_already_delivered() {
    let env = Env::new().await;
    let hook = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(204))
        .up_to_n_times(1)
        .mount(&hook)
        .await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&hook)
        .await;
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let mut w = Worker::new(WorkerDeps {
        store: env.store(),
        transcriber: Arc::new(LongNote),
        sinks: Arc::new(DiscordAt(hook.uri())),
        settings: env.settings(false),
        clock: env.clock.clone(),
        events: tx,
    });
    let job = env.recorded(0, "a");
    w.resume().unwrap();
    w.run_once().await.unwrap();

    // The first part arrived, the second was refused: the job remembers it on disk.
    let saved = env.load(job.id).unwrap();
    assert_eq!(saved.state, JobState::Transcribed);
    assert_eq!(saved.delivered_parts.sent, 1);

    hook.reset().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(204))
        .mount(&hook)
        .await;
    env.clock.advance(Duration::hours(1));
    w.run_once().await.unwrap();

    // Only parts 2 to 4 were sent again, and the delivered job is gone (archive off).
    let got = hook.received_requests().await.unwrap();
    assert_eq!(got.len(), 3);
    let first: serde_json::Value = serde_json::from_slice(&got[0].body).unwrap();
    assert!(first["content"].as_str().unwrap().starts_with("(2/4) "));
    assert!(env.load(job.id).is_none());
}
#[tokio::test]
async fn a_start_requeues_a_configuration_failure_once() {
    let env = Env::new().await;
    hook_status(&env, 401).await;
    let job = env.recorded(0, "a");
    let (mut w, _rx) = env.worker(false);
    w.resume().unwrap();
    w.run_once().await;
    assert_failed(&env.load(job.id).unwrap(), FailureClass::Config);

    // The first start tries it again; it fails again, and later starts leave it.
    env.clock.advance(Duration::hours(1));
    assert_eq!(w.requeue_config_failures_at_start().unwrap(), 1);
    w.run_once().await;
    let j = env.load(job.id).unwrap();
    assert_failed(&j, FailureClass::Config);
    assert_eq!(j.first_failure_at, Some(t0()));
    let (mut w, _rx) = env.worker(false);
    w.resume().unwrap();
    assert_eq!(w.requeue_config_failures_at_start().unwrap(), 0);

    // A manual Retry starts over: the next start may try it once more.
    assert_eq!(w.retry_failed(Some(job.id)).unwrap(), 1);
    let j = env.load(job.id).unwrap();
    assert_eq!((j.first_failure_at, j.requeued_at_start), (None, false));
    w.run_once().await;
    assert_eq!(w.requeue_config_failures_at_start().unwrap(), 1);
}
