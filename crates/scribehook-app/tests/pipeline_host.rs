//! The pipeline host: a worker on its own thread, driven by commands.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration as StdDuration;

use async_trait::async_trait;
use chrono::{DateTime, Duration, FixedOffset, TimeZone, Utc};
use crossbeam_channel::Receiver;
use scribehook_app::runtime::pipeline_host::{
    HostDeps, PipelineCommand, PipelineHost, PipelineStatus,
};
use scribehook_core::audio::wav::WavSink;
use scribehook_core::clock::{Clock, FakeClock};
use scribehook_core::destination::{
    AuthMode, Destination, DestinationId, DestinationKind, PayloadFormat,
};
use scribehook_core::errors::{Stage, StageError};
use scribehook_core::jobs::store::JobStore;
use scribehook_core::jobs::{FailureClass, Job, JobState};
use scribehook_core::pipeline::{ConfigFix, WorkerDeps, WorkerEvent};
use scribehook_core::settings::{ArchiveSettings, Quality, Settings};
use scribehook_core::sink::{HttpSink, Sink, SinkResolver};
use scribehook_core::transcribe::Transcriber;
use scribehook_core::transcribe::elevenlabs::{ElevenLabs, ElevenLabsConfig};
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const WAIT: StdDuration = StdDuration::from_secs(20);

fn t0() -> DateTime<Utc> {
    Utc.timestamp_opt(1_800_000_000, 0).unwrap()
}

fn local(now: DateTime<Utc>) -> DateTime<FixedOffset> {
    now.with_timezone(&FixedOffset::east_opt(3600).unwrap())
}

fn dest() -> DestinationId {
    DestinationId::new("a").unwrap()
}

/// Every destination goes to the one test webhook.
struct OneHook(String);

#[async_trait]
impl SinkResolver for OneHook {
    async fn sink_for(&self, _: &Settings, _: &DestinationId) -> Result<Arc<dyn Sink>, StageError> {
        if self.0.is_empty() {
            return Err(StageError::config(Stage::Delivery, "destination not found"));
        }
        Ok(Arc::new(HttpSink::new(
            self.0.clone(),
            PayloadFormat::ScribeHookV1,
            AuthMode::None,
            None,
        )))
    }
}

struct Env {
    dir: tempfile::TempDir,
    clock: Arc<FakeClock>,
    stt: MockServer,
    hook: MockServer,
}

impl Env {
    /// Speech-to-text accepts only the key "good" and rejects the request (422) for the
    /// key "rejected"; the webhook answers `hook_status`.
    async fn new(hook_status: u16) -> Self {
        let stt = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/speech-to-text"))
            .and(header("xi-api-key", "good"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_string(r#"{"text":"hello world","language_code":"pl"}"#),
            )
            .mount(&stt)
            .await;
        Mock::given(method("POST"))
            .and(header("xi-api-key", "rejected"))
            .respond_with(ResponseTemplate::new(422))
            .mount(&stt)
            .await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(401))
            .mount(&stt)
            .await;
        let hook = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(hook_status))
            .mount(&hook)
            .await;
        Self {
            dir: tempfile::tempdir().unwrap(),
            clock: Arc::new(FakeClock::new(t0())),
            stt,
            hook,
        }
    }

    fn jobs_dir(&self) -> PathBuf {
        self.dir.path().join("jobs")
    }

    /// Settings with one destination and the archive in the temp folder.
    fn settings(&self) -> Arc<Settings> {
        let d = Destination::from_preset(dest(), DestinationKind::Generic, "Hook");
        Arc::new(Settings {
            source: "test-src".into(),
            active_destination: d.id.clone(),
            destinations: vec![d],
            archive: ArchiveSettings {
                enabled: true,
                dir: Some(self.dir.path().join("archive")),
                ..ArchiveSettings::default()
            },
            ..Settings::default()
        })
    }

    fn stt_with_key(&self, key: &str) -> Arc<dyn Transcriber> {
        Arc::new(ElevenLabs::new(ElevenLabsConfig {
            base_url: self.stt.uri(),
            api_key: key.into(),
            model_id: "scribe_v1".into(),
            language: "pl".into(),
            tag_audio_events: false,
        }))
    }

    /// A host on `jobs_dir`, with a short wait cap so a moved fake clock is seen quickly.
    fn host(&self, key: &str) -> (PipelineHost, Receiver<PipelineStatus>) {
        let (events, events_rx) = tokio::sync::mpsc::unbounded_channel();
        let worker = WorkerDeps {
            store: JobStore::open(&self.jobs_dir()).unwrap(),
            transcriber: self.stt_with_key(key),
            sinks: Arc::new(OneHook(self.hook.uri())),
            settings: self.settings(),
            clock: self.clock.clone(),
            events,
        };
        let (tx, rx) = crossbeam_channel::unbounded();
        let host = PipelineHost::spawn(
            HostDeps {
                worker,
                events: events_rx,
                max_wait: StdDuration::from_millis(20),
            },
            move |s| {
                let _ = tx.send(s);
            },
        );
        (host, rx)
    }

    /// A `Recorded` job with real audio in `root`, as the controller runtime creates it.
    fn recorded_in(&self, root: &Path) -> Job {
        let store = JobStore::open(root).unwrap();
        let now = self.clock.now();
        let mut job = store
            .create(now, local(now), Quality::Khz16, "Mic", &dest())
            .unwrap();
        let mut w = WavSink::create(&store.audio_path(job.id), 16_000).unwrap();
        w.write(&vec![0.25f32; 16_000]).unwrap();
        job.duration_ms = w.finish().unwrap();
        job.state = JobState::Recorded;
        store.save(&job).unwrap();
        job
    }

    fn recorded(&self) -> Job {
        self.recorded_in(&self.jobs_dir())
    }
}

/// Waits for the first status that satisfies `pred`; panics after [`WAIT`].
fn wait_for(
    rx: &Receiver<PipelineStatus>,
    pred: impl Fn(&PipelineStatus) -> bool,
) -> PipelineStatus {
    let deadline = std::time::Instant::now() + WAIT;
    loop {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        match rx.recv_timeout(left) {
            Ok(s) if pred(&s) => return s,
            Ok(_) => {}
            Err(e) => panic!("no matching pipeline status: {e}"),
        }
    }
}

fn has_event(s: &PipelineStatus, f: impl Fn(&WorkerEvent) -> bool) -> bool {
    s.events.iter().any(f)
}

fn load_all(root: &Path) -> Vec<Job> {
    JobStore::open(root).unwrap().load_all().unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn host_delivers_enqueued_job_and_reports_summary() {
    let env = Env::new(200).await;
    let (host, rx) = env.host("good");
    let job = env.recorded();
    let id = job.id;
    host.send(PipelineCommand::Enqueue(Box::new(job)));
    let s = wait_for(&rx, |s| {
        has_event(s, |e| *e == WorkerEvent::Delivered { id })
    });
    assert_eq!(s.summary.pending, 0);
    assert!(s.jobs.iter().all(|j| j.id != id), "{:?}", s.jobs);
    drop(host);
    assert!(load_all(&env.jobs_dir()).is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn commands_are_applied_while_a_delivery_hangs() {
    let env = Env::new(200).await;
    env.hook.reset().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_delay(StdDuration::from_secs(15)))
        .mount(&env.hook)
        .await;
    let (host, rx) = env.host("good");
    host.send(PipelineCommand::Enqueue(Box::new(env.recorded())));
    let deadline = std::time::Instant::now() + WAIT;
    while env
        .hook
        .received_requests()
        .await
        .unwrap_or_default()
        .is_empty()
    {
        assert!(std::time::Instant::now() < deadline, "no delivery started");
        tokio::time::sleep(StdDuration::from_millis(20)).await;
    }
    // A new note is admitted at once, not after the slow delivery.
    let started = std::time::Instant::now();
    host.send(PipelineCommand::Enqueue(Box::new(env.recorded())));
    wait_for(&rx, |s| s.summary.pending == 2);
    assert!(
        started.elapsed() < StdDuration::from_secs(5),
        "admitted after {:?}",
        started.elapsed()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn host_reconfigure_requeues_config_failures() {
    let env = Env::new(200).await;
    let (host, rx) = env.host("bad");
    let job = env.recorded();
    let id = job.id;
    host.send(PipelineCommand::Enqueue(Box::new(job)));
    let s = wait_for(&rx, |s| s.summary.failed == 1);
    let row = s.jobs.iter().find(|j| j.id == id).unwrap();
    assert_eq!(row.failure, Some(FailureClass::Config));
    host.send(PipelineCommand::Reconfigure {
        transcriber: env.stt_with_key("good"),
        settings: env.settings(),
        fix: ConfigFix {
            transcription: true,
            destinations: Vec::new(),
        },
    });
    wait_for(&rx, |s| {
        has_event(s, |e| *e == WorkerEvent::Delivered { id })
    });
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn host_reconfigure_requeues_rejected_transcriptions_after_a_transcription_change() {
    let env = Env::new(200).await;
    let (host, rx) = env.host("rejected");
    let job = env.recorded();
    let id = job.id;
    host.send(PipelineCommand::Enqueue(Box::new(job)));
    let s = wait_for(&rx, |s| s.summary.failed == 1);
    let row = s.jobs.iter().find(|j| j.id == id).unwrap();
    assert_eq!(row.failure, Some(FailureClass::Content));
    host.send(PipelineCommand::Reconfigure {
        transcriber: env.stt_with_key("good"),
        settings: env.settings(),
        fix: ConfigFix {
            transcription: true,
            destinations: Vec::new(),
        },
    });
    wait_for(&rx, |s| {
        has_event(s, |e| *e == WorkerEvent::Delivered { id })
    });
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn host_reconfigure_archives_a_note_the_archive_refused() {
    let env = Env::new(200).await;
    // A plain file where the archive folder should be makes archiving fail.
    let archive = env.dir.path().join("archive");
    std::fs::write(&archive, b"blocker").unwrap();
    let (host, rx) = env.host("good");
    let job = env.recorded();
    let id = job.id;
    host.send(PipelineCommand::Enqueue(Box::new(job)));
    wait_for(&rx, |s| {
        has_event(s, |e| *e == WorkerEvent::ArchiveError { id })
    });
    std::fs::remove_file(&archive).unwrap();
    host.send(PipelineCommand::Reconfigure {
        transcriber: env.stt_with_key("good"),
        settings: env.settings(),
        fix: ConfigFix::default(),
    });
    wait_for(&rx, |s| s.jobs.is_empty());
    assert!(archive.is_dir());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn host_delete_failed_updates_summary() {
    let env = Env::new(200).await;
    let (host, rx) = env.host("bad");
    let job = env.recorded();
    let id = job.id;
    host.send(PipelineCommand::Enqueue(Box::new(job)));
    wait_for(&rx, |s| s.summary.failed == 1);
    host.send(PipelineCommand::DeleteFailed(Some(id)));
    let s = wait_for(&rx, |s| s.summary.failed == 0);
    assert!(s.jobs.is_empty());
    assert!(
        !JobStore::open(&env.jobs_dir())
            .unwrap()
            .job_dir(id)
            .exists()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn host_relocate_moves_pending_jobs_and_new_jobs_land_in_new_root() {
    // The webhook fails: the job stays queued (Transcribed, retry scheduled).
    let env = Env::new(503).await;
    let (host, rx) = env.host("good");
    let first = env.recorded();
    host.send(PipelineCommand::Enqueue(Box::new(first.clone())));
    wait_for(&rx, |s| {
        has_event(
            s,
            |e| matches!(e, WorkerEvent::Retrying { id, .. } if *id == first.id),
        )
    });
    let new_root = env.dir.path().join("moved");
    let (reply, answer) = crossbeam_channel::bounded(1);
    host.send(PipelineCommand::Relocate {
        to: new_root.clone(),
        reply,
    });
    answer.recv_timeout(WAIT).unwrap().unwrap();
    let s = wait_for(&rx, |s| s.store_root == new_root);
    assert!(s.jobs.iter().any(|j| j.id == first.id));
    assert!(load_all(&env.jobs_dir()).is_empty());
    // The controller retargets its own store at the reported root.
    let second = env.recorded_in(&s.store_root);
    host.send(PipelineCommand::Enqueue(Box::new(second.clone())));
    wait_for(&rx, |s| s.jobs.iter().any(|j| j.id == second.id));
    let ids: Vec<_> = load_all(&new_root).iter().map(|j| j.id).collect();
    assert!(
        ids.contains(&first.id) && ids.contains(&second.id),
        "{ids:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn host_relocate_failure_is_reported_and_keeps_the_root() {
    let env = Env::new(200).await;
    let (host, rx) = env.host("good");
    // A file where the new root should be: the move cannot happen.
    let blocked = env.dir.path().join("blocked");
    std::fs::write(&blocked, b"x").unwrap();
    let (reply, answer) = crossbeam_channel::bounded(1);
    host.send(PipelineCommand::Relocate { to: blocked, reply });
    assert!(answer.recv_timeout(WAIT).unwrap().is_err());
    // The status sent with the failed move (before the reply) keeps the root.
    let last = rx.try_iter().last().expect("a status after the move");
    assert_eq!(last.store_root, env.jobs_dir());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn host_shutdown_keeps_the_job_and_a_new_host_resumes_it() {
    let env = Env::new(200).await;
    // Transcription fails with a retryable status first: the job stays Recorded.
    env.stt.reset().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&env.stt)
        .await;
    let (host, rx) = env.host("good");
    let job = env.recorded();
    let id = job.id;
    host.send(PipelineCommand::Enqueue(Box::new(job)));
    wait_for(&rx, |s| {
        has_event(
            s,
            |e| matches!(e, WorkerEvent::Retrying { id: i, .. } if *i == id),
        )
    });
    host.shutdown();
    let on_disk = load_all(&env.jobs_dir());
    assert_eq!(on_disk.len(), 1);
    assert_eq!(on_disk[0].state, JobState::Recorded);

    // A new host resumes it once the retry is due.
    env.stt.reset().await;
    Mock::given(method("POST"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string(r#"{"text":"hello world","language_code":"pl"}"#),
        )
        .mount(&env.stt)
        .await;
    env.clock.advance(Duration::hours(2));
    let (_host, rx) = env.host("good");
    wait_for(&rx, |s| {
        has_event(s, |e| *e == WorkerEvent::Delivered { id })
    });
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn host_wakes_for_retry_without_commands() {
    let env = Env::new(503).await;
    let (host, rx) = env.host("good");
    let job = env.recorded();
    let id = job.id;
    host.send(PipelineCommand::Enqueue(Box::new(job)));
    wait_for(&rx, |s| {
        has_event(
            s,
            |e| matches!(e, WorkerEvent::Retrying { id: i, .. } if *i == id),
        )
    });
    env.hook.reset().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&env.hook)
        .await;
    // No command: only time passes (seen within the env's 20 ms `max_wait`).
    env.clock.advance(Duration::hours(2));
    wait_for(&rx, |s| {
        has_event(s, |e| *e == WorkerEvent::Delivered { id })
    });
    drop(host);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn host_reports_its_state_at_startup() {
    let env = Env::new(200).await;
    let (_host, rx) = env.host("good");
    let s = wait_for(&rx, |_| true);
    assert_eq!(s.store_root, env.jobs_dir());
    assert_eq!(s.summary.pending, 0);
}
