//! The controller thread: effects executed against a fake microphone, a real job store and
//! a pipeline channel without a worker.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use crossbeam_channel::Receiver;
use scribehook_app::controller::{Effect, Input, Notice};
use scribehook_app::runtime::control::{ControlDeps, ControlMsg, ControlThread, UiEvent, channel};
use scribehook_app::runtime::pipeline_host::{PipelineCommand, PipelineStatus};
use scribehook_app::runtime::snapshot::{JobRow, RecPhaseView, UiSnapshot};
use scribehook_app::runtime::test_transcription::{TestError, TestEvent, TestRequest};
use scribehook_core::audio::capture::{CaptureFormat, CaptureSource, ReadOutcome};
use scribehook_core::audio::recorder::spawn_recorder;
use scribehook_core::audio::{AudioError, DeviceInfo};
use scribehook_core::clock::SystemClock;
use scribehook_core::destination::DestinationId;
use scribehook_core::disk::DiskStatus;
use scribehook_core::errors::{Stage, StageError};
use scribehook_core::jobs::Transcript;
use scribehook_core::jobs::store::JobStore;
use scribehook_core::jobs::{JobId, JobState};
use scribehook_core::pipeline::{QueueSummary, WorkerEvent};
use scribehook_core::settings::{BlockMode, MicEntry, MicGroup, Quality, Settings};
use scribehook_core::transcribe::elevenlabs::{ElevenLabs, ElevenLabsConfig};
use scribehook_core::transcribe::{AudioUpload, Transcriber};
use tokio::sync::mpsc::UnboundedReceiver;

const WAIT: Duration = Duration::from_secs(10);

/// A microphone that always has audio: 10 ms of 16 kHz mono per read.
struct AlwaysOn;

impl CaptureSource for AlwaysOn {
    fn open(&mut self, _: &str) -> Result<(), AudioError> {
        Ok(())
    }
    fn start(&mut self) -> Result<CaptureFormat, AudioError> {
        Ok(CaptureFormat {
            sample_rate: 16_000,
            channels: 1,
        })
    }
    fn read(&mut self, out: &mut Vec<f32>) -> Result<ReadOutcome, AudioError> {
        std::thread::sleep(Duration::from_millis(10));
        out.extend(std::iter::repeat_n(0.25, 160));
        Ok(ReadOutcome::Data)
    }
    fn stop(&mut self) {}
    fn device_name(&self) -> String {
        "Fake Mic".into()
    }
}

/// A microphone that delivers `reads` buffers, then makes the recorder thread panic.
struct DiesAfter(usize);

impl CaptureSource for DiesAfter {
    fn open(&mut self, _: &str) -> Result<(), AudioError> {
        Ok(())
    }
    fn start(&mut self) -> Result<CaptureFormat, AudioError> {
        Ok(CaptureFormat {
            sample_rate: 16_000,
            channels: 1,
        })
    }
    fn read(&mut self, out: &mut Vec<f32>) -> Result<ReadOutcome, AudioError> {
        assert!(self.0 > 0, "the recorder thread dies (test)");
        self.0 -= 1;
        std::thread::sleep(Duration::from_millis(10));
        out.extend(std::iter::repeat_n(0.25, 160));
        Ok(ReadOutcome::Data)
    }
    fn stop(&mut self) {}
    fn device_name(&self) -> String {
        "Fake Mic".into()
    }
}

fn devices() -> Result<Vec<DeviceInfo>, AudioError> {
    Ok(vec![DeviceInfo {
        id: "fake".into(),
        name: "Fake Mic".into(),
    }])
}

fn plenty(_: &Path) -> io::Result<u64> {
    Ok(1 << 40)
}

/// Below the default warning (2 GB), above the default block (500 MB).
fn low(_: &Path) -> io::Result<u64> {
    Ok(1_000_000_000)
}

fn settings() -> Settings {
    Settings {
        microphones: vec![MicEntry {
            id: "fake".into(),
            last_name: "Fake Mic".into(),
            group: MicGroup::Preferred,
        }],
        ..Settings::default()
    }
}

struct Rig {
    dir: tempfile::TempDir,
    control: ControlThread,
    ui: Receiver<UiEvent>,
    pipeline: UnboundedReceiver<PipelineCommand>,
    snapshot: Arc<RwLock<UiSnapshot>>,
}

impl Rig {
    fn new() -> Self {
        Self::with_free_space(plenty)
    }

    fn with_free_space(free_bytes: fn(&Path) -> io::Result<u64>) -> Self {
        Self::build(free_bytes, Box::new(AlwaysOn))
    }

    fn with_source(source: Box<dyn CaptureSource>) -> Self {
        Self::build(plenty, source)
    }

    fn build(free_bytes: fn(&Path) -> io::Result<u64>, source: Box<dyn CaptureSource>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let (ui_tx, ui) = crossbeam_channel::unbounded();
        let (pipe_tx, pipeline) = tokio::sync::mpsc::unbounded_channel();
        let (_dev_tx, dev_rx) = crossbeam_channel::unbounded();
        let snapshot = Arc::new(RwLock::new(UiSnapshot::default()));
        let control = ControlThread::spawn(
            ControlDeps {
                settings: settings(),
                problems: Vec::new(),
                store: JobStore::open(&dir.path().join("jobs")).unwrap(),
                recorder: spawn_recorder(source),
                device_changes: dev_rx,
                pipeline: pipe_tx,
                clock: Arc::new(SystemClock),
                list_devices: devices,
                free_bytes,
                snapshot: snapshot.clone(),
                ui: Box::new(move |e| {
                    let _ = ui_tx.send(e);
                }),
                repaint: Box::new(|| {}),
            },
            channel(),
        );
        Self {
            dir,
            control,
            ui,
            pipeline,
            snapshot,
        }
    }

    fn input(&self, i: Input) {
        self.control.send(ControlMsg::Input(i));
    }

    fn wait_ui(&self, want: &Effect) {
        let deadline = Instant::now() + WAIT;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.ui.recv_timeout(left) {
                Ok(UiEvent::Effect(e)) if &e == want => return,
                Ok(_) => {}
                Err(_) => panic!("no {want:?}"),
            }
        }
    }

    fn wait_snapshot(&self, pred: impl Fn(&UiSnapshot) -> bool) {
        let deadline = Instant::now() + WAIT;
        while !pred(&self.snapshot.read().unwrap()) {
            assert!(Instant::now() < deadline, "snapshot never matched");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn next_command(&mut self) -> PipelineCommand {
        let deadline = Instant::now() + WAIT;
        loop {
            if let Ok(c) = self.pipeline.try_recv() {
                return c;
            }
            assert!(Instant::now() < deadline, "no pipeline command");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn jobs_in(&self, root: &Path) -> usize {
        JobStore::open(root).unwrap().load_all().unwrap().len()
    }
}

fn recording(s: &UiSnapshot) -> bool {
    matches!(s.phase, RecPhaseView::Recording { .. })
}

#[test]
fn hotkey_records_and_enqueues_the_job() {
    let mut rig = Rig::new();
    rig.input(Input::Hotkey);
    rig.wait_ui(&Effect::ShowWidget);
    rig.wait_snapshot(recording);
    std::thread::sleep(Duration::from_millis(200));
    rig.input(Input::Hotkey);
    let PipelineCommand::Enqueue(job) = rig.next_command() else {
        panic!("expected Enqueue");
    };
    assert_eq!(job.state, JobState::Recorded);
    assert!(job.duration_ms > 0);
    assert_eq!(job.device_name, "Fake Mic");
    let store = JobStore::open(&rig.dir.path().join("jobs")).unwrap();
    assert!(store.audio_path(job.id).exists());
    rig.wait_snapshot(|s| s.phase == RecPhaseView::Saved);
}

#[test]
fn listed_devices_reach_the_snapshot() {
    let rig = Rig::new();
    rig.input(Input::DeviceChanged);
    let want = devices().unwrap();
    rig.wait_snapshot(|s| s.devices == want);
}

#[test]
fn discard_removes_the_job_directory() {
    let rig = Rig::new();
    rig.input(Input::Hotkey);
    rig.wait_snapshot(recording);
    rig.input(Input::WidgetDiscard);
    rig.wait_ui(&Effect::HideWidget);
    rig.wait_snapshot(|s| s.phase == RecPhaseView::Idle);
    // The recorder deletes its WAV on its own thread; the directory follows.
    let jobs = rig.dir.path().join("jobs");
    let deadline = Instant::now() + WAIT;
    while std::fs::read_dir(&jobs).unwrap().next().is_some() {
        assert!(Instant::now() < deadline, "job directory never removed");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn startup_disk_check_fills_the_snapshot_and_warns() {
    let rig = Rig::with_free_space(low);
    rig.wait_snapshot(|s| s.disk == DiskStatus::Warn);
    rig.wait_ui(&Effect::Notify(Notice::DiskLow));
}

/// No `DiskLow` notice reaches the UI within a short wait.
fn assert_no_disk_low(rig: &Rig) {
    let deadline = Instant::now() + Duration::from_millis(300);
    while let Ok(e) = rig.ui.recv_deadline(deadline) {
        assert!(
            !matches!(e, UiEvent::Effect(Effect::Notify(Notice::DiskLow))),
            "an unexpected low-space notice"
        );
    }
}

#[test]
fn plenty_of_space_is_ok_and_silent() {
    let rig = Rig::new();
    rig.input(Input::Hotkey);
    rig.wait_snapshot(recording);
    assert_eq!(rig.snapshot.read().unwrap().disk, DiskStatus::Ok);
    assert_no_disk_low(&rig);
}

#[test]
fn low_space_is_reminded_once_across_both_checks() {
    let rig = Rig::with_free_space(low);
    rig.wait_ui(&Effect::Notify(Notice::DiskLow));
    rig.input(Input::Hotkey);
    rig.wait_snapshot(recording);
    assert_no_disk_low(&rig);
}

#[test]
fn overdue_failed_jobs_fill_the_snapshot_and_remind_once() {
    let rig = Rig::new();
    let now = chrono::Utc::now();
    let failed = |n: u128, days: i64| JobRow {
        id: JobId::from_u128(n),
        state: JobState::Failed,
        created_at: now,
        duration_ms: 1_000,
        failure: None,
        last_error: None,
        next_attempt_at: None,
        first_failure_at: Some(now - chrono::Duration::days(days)),
        destination_id: DestinationId::new("default").unwrap(),
    };
    let status = |jobs: Vec<JobRow>| PipelineStatus {
        summary: QueueSummary {
            failed: jobs.len(),
            ..QueueSummary::default()
        },
        jobs,
        store_root: rig.dir.path().join("jobs"),
        events: Vec::new(),
    };
    rig.control.send(ControlMsg::Pipeline(status(vec![
        failed(1, 10),
        failed(2, 1),
    ])));
    rig.wait_snapshot(|s| s.overdue_failed == 1);
    rig.wait_ui(&Effect::Notify(Notice::FailedOverdue { n: 1 }));

    rig.control.send(ControlMsg::Pipeline(status(vec![
        failed(1, 10),
        failed(3, 9),
    ])));
    rig.wait_snapshot(|s| s.overdue_failed == 2);
    let deadline = Instant::now() + Duration::from_millis(300);
    while let Ok(e) = rig.ui.recv_deadline(deadline) {
        assert!(
            !matches!(
                e,
                UiEvent::Effect(Effect::Notify(Notice::FailedOverdue { .. }))
            ),
            "a second reminder on the same day"
        );
    }
}

#[test]
fn pipeline_status_fills_the_snapshot_and_forwards_queue_events() {
    let rig = Rig::new();
    let delivered = WorkerEvent::QueueChanged {
        pending: 2,
        failed: 0,
    };
    rig.control.send(ControlMsg::Pipeline(PipelineStatus {
        summary: QueueSummary {
            pending: 2,
            ..QueueSummary::default()
        },
        jobs: Vec::new(),
        store_root: rig.dir.path().join("jobs"),
        events: vec![delivered.clone()],
    }));
    rig.wait_snapshot(|s| s.queue.pending == 2);
    let deadline = Instant::now() + WAIT;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        match rig.ui.recv_timeout(left) {
            Ok(UiEvent::Queue(events)) => {
                assert_eq!(events, vec![delivered]);
                break;
            }
            Ok(_) => {}
            Err(_) => panic!("queue events not forwarded"),
        }
    }
}

#[test]
fn relocate_moves_new_jobs_to_the_new_folder_before_answering() {
    let mut rig = Rig::new();
    let moved: PathBuf = rig.dir.path().join("moved");
    let (reply, answer) = crossbeam_channel::bounded(1);
    rig.control.send(ControlMsg::Relocate {
        to: moved.clone(),
        reply,
    });
    // The pipeline (played by the test) moves the queue and confirms.
    let PipelineCommand::Relocate { to, reply: pipe } = rig.next_command() else {
        panic!("expected Relocate");
    };
    assert_eq!(to, moved);
    pipe.send(Ok(())).unwrap();
    answer.recv_timeout(WAIT).unwrap().unwrap();
    rig.input(Input::Hotkey);
    rig.wait_snapshot(recording);
    assert_eq!(rig.jobs_in(&moved), 1);
    rig.input(Input::Hotkey);
    assert!(matches!(rig.next_command(), PipelineCommand::Enqueue(_)));
}

#[test]
fn a_block_raised_while_recording_stops_it() {
    let mut rig = Rig::new();
    rig.input(Input::Hotkey);
    rig.wait_snapshot(recording);
    std::thread::sleep(Duration::from_millis(200));
    // Saved settings with a block no disk can meet.
    let mut s = settings();
    s.disk.block = BlockMode::Fixed { bytes: u64::MAX };
    let archive = s.archive.clone();
    rig.control.send(ControlMsg::Settings {
        settings: Box::new(s),
        problems: Vec::new(),
        transcriber: FakeTranscriber::new(Answer::Text),
        archive,
        transcription_changed: false,
    });
    // The new settings reach the queue first, then the stopped recording.
    let job = loop {
        match rig.next_command() {
            PipelineCommand::Enqueue(job) => break job,
            PipelineCommand::Reconfigure { .. } => {}
            _ => panic!("unexpected pipeline command"),
        }
    };
    assert!(job.duration_ms > 0, "the recording so far is kept");
    rig.wait_ui(&Effect::Notify(Notice::DiskFull));
}

#[test]
fn a_recorder_that_dies_keeps_the_recording_and_refuses_the_next() {
    let mut rig = Rig::with_source(Box::new(DiesAfter(40)));
    rig.input(Input::Hotkey);
    rig.wait_snapshot(recording);
    // The recording so far is repaired and queued, and the user is told.
    let PipelineCommand::Enqueue(job) = rig.next_command() else {
        panic!("expected Enqueue");
    };
    assert!(job.duration_ms > 0, "the audio so far is kept");
    rig.wait_ui(&Effect::Notify(Notice::RecordingInterrupted(
        AudioError::RecorderGone,
    )));
    // The next press fails at once instead of waiting for a recorder that is gone.
    rig.wait_snapshot(|s| !recording(s));
    rig.input(Input::Hotkey);
    rig.wait_ui(&Effect::Notify(Notice::RecordingFailed(
        AudioError::RecorderGone,
    )));
    rig.wait_snapshot(|s| !recording(s));
}

#[test]
fn a_recording_whose_completion_fails_is_queued_once_it_works() {
    let mut rig = Rig::new();
    rig.input(Input::Hotkey);
    rig.wait_snapshot(recording);
    std::thread::sleep(Duration::from_millis(200));
    // A folder where the atomic save writes its temp file makes every save fail, as a
    // scanner holding job.json would.
    let jobs = rig.dir.path().join("jobs");
    let job_dir = std::fs::read_dir(&jobs)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let blocker = job_dir.join("job.json.tmp");
    std::fs::create_dir(&blocker).unwrap();
    rig.input(Input::Hotkey);
    std::thread::sleep(Duration::from_millis(500));
    assert!(
        rig.pipeline.try_recv().is_err(),
        "not queued while the save fails"
    );
    std::fs::remove_dir(&blocker).unwrap();
    let PipelineCommand::Enqueue(job) = rig.next_command() else {
        panic!("expected Enqueue");
    };
    assert_eq!(job.state, JobState::Recorded);
    assert!(job.duration_ms > 0);
}

#[test]
fn a_recorder_that_dies_during_a_test_ends_the_test() {
    let rig = Rig::with_source(Box::new(DiesAfter(40)));
    let t = FakeTranscriber::new(Answer::Text);
    let events = rig.start_test(&t);
    let deadline = Instant::now() + WAIT;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if let TestEvent::Done(r) = events.recv_timeout(left).expect("the test ends") {
            assert_eq!(r.err(), Some(TestError::Audio(AudioError::RecorderGone)));
            break;
        }
    }
    // A new test is refused at once rather than sent to the dead recorder.
    let (reply, again) = crossbeam_channel::unbounded();
    rig.control.send(ControlMsg::TestTranscription(TestRequest {
        transcriber: t.clone(),
        quality: Quality::Khz16,
        secs: 1,
        reply,
    }));
    assert!(matches!(
        again.recv_timeout(WAIT).unwrap(),
        TestEvent::Done(Err(TestError::Audio(AudioError::RecorderGone)))
    ));
    // Not stuck in the test: the next press is answered.
    rig.input(Input::Hotkey);
    rig.wait_ui(&Effect::Notify(Notice::RecordingFailed(
        AudioError::RecorderGone,
    )));
}

#[test]
fn relocate_is_refused_while_recording() {
    let mut rig = Rig::new();
    rig.input(Input::Hotkey);
    rig.wait_snapshot(recording);
    let (reply, answer) = crossbeam_channel::bounded(1);
    rig.control.send(ControlMsg::Relocate {
        to: rig.dir.path().join("moved"),
        reply,
    });
    let err = answer.recv_timeout(WAIT).unwrap().unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::ResourceBusy);
    assert!(
        rig.pipeline.try_recv().is_err(),
        "nothing sent to the pipeline"
    );
}

#[test]
fn quit_when_idle_exits_and_ends_the_thread() {
    let rig = Rig::new();
    rig.input(Input::Quit);
    rig.wait_ui(&Effect::Exit);
    rig.control.join();
}

/// How a fake transcriber answers.
enum Answer {
    Text,
    Unauthorized,
    Never,
    /// Hands the upload to this transcriber (the real client against a mock server).
    Via(Box<dyn Transcriber>),
}

/// Records the uploaded file's path (and that it existed) and answers as told.
struct FakeTranscriber {
    answer: Answer,
    seen: Mutex<Option<(PathBuf, bool)>>,
}

impl FakeTranscriber {
    fn new(answer: Answer) -> Arc<Self> {
        Arc::new(Self {
            answer,
            seen: Mutex::new(None),
        })
    }

    fn uploaded(&self) -> PathBuf {
        let (path, existed) = self.seen.lock().unwrap().clone().expect("no upload");
        assert!(existed, "the recording existed while it was transcribed");
        path
    }

    /// The test recording and its temporary folder are gone.
    fn assert_deleted(&self) {
        let path = self.uploaded();
        assert!(!path.exists(), "the test recording is deleted");
        let dir = path.parent().expect("the recording is in a folder");
        assert!(!dir.exists(), "its temporary folder is deleted");
    }
}

#[async_trait::async_trait]
impl Transcriber for FakeTranscriber {
    async fn transcribe(&self, a: &AudioUpload) -> Result<Transcript, StageError> {
        *self.seen.lock().unwrap() = Some((a.path.clone(), a.path.exists()));
        match &self.answer {
            Answer::Text => Ok(Transcript {
                text: "hello".into(),
                language: None,
            }),
            Answer::Unauthorized => Err(StageError::http(Stage::Transcription, 401, "test")),
            Answer::Never => std::future::pending().await,
            Answer::Via(real) => real.transcribe(a).await,
        }
    }
}

impl Rig {
    /// Starts a 1 s test; retries while the microphone is still being prepared.
    fn start_test(&self, t: &Arc<FakeTranscriber>) -> Receiver<TestEvent> {
        let deadline = Instant::now() + WAIT;
        loop {
            let (reply, events) = crossbeam_channel::unbounded();
            self.control
                .send(ControlMsg::TestTranscription(TestRequest {
                    transcriber: t.clone(),
                    quality: Quality::Khz16,
                    secs: 1,
                    reply,
                }));
            match events.recv_timeout(WAIT).unwrap() {
                TestEvent::Done(Err(TestError::NoMicrophone)) => {
                    assert!(
                        Instant::now() < deadline,
                        "the microphone was never prepared"
                    );
                    std::thread::sleep(Duration::from_millis(20));
                }
                TestEvent::Recording => return events,
                _ => panic!("unexpected pipeline command"),
            }
        }
    }

    /// The test's last event.
    fn test_result(events: &Receiver<TestEvent>) -> Result<String, TestError> {
        loop {
            if let TestEvent::Done(r) = events.recv_timeout(WAIT).unwrap() {
                return r;
            }
        }
    }

    /// Nothing reached the pipeline and no job exists.
    fn assert_no_job(&mut self) {
        std::thread::sleep(Duration::from_millis(100));
        assert!(
            self.pipeline.try_recv().is_err(),
            "a test must never be enqueued"
        );
        assert_eq!(self.jobs_in(&self.dir.path().join("jobs")), 0);
    }
}

#[test]
fn test_recording_is_deleted_and_never_enqueued() {
    let mut rig = Rig::new();
    let t = FakeTranscriber::new(Answer::Text);
    let events = rig.start_test(&t);
    assert_eq!(Rig::test_result(&events), Ok("hello".into()));
    t.assert_deleted();
    rig.assert_no_job();
}

#[test]
fn test_recording_deleted_on_transcription_error() {
    let mut rig = Rig::new();
    let t = FakeTranscriber::new(Answer::Unauthorized);
    let events = rig.start_test(&t);
    assert!(matches!(
        Rig::test_result(&events),
        Err(TestError::Transcription(e)) if e.http_status == Some(401)
    ));
    t.assert_deleted();
    rig.assert_no_job();
}

#[test]
fn test_recording_deleted_when_elevenlabs_refuses_the_key() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    // The mock server runs on its own thread; `rt` only has to outlive it.
    let server = rt.block_on(async {
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .respond_with(wiremock::ResponseTemplate::new(401))
            .expect(1)
            .mount(&server)
            .await;
        server
    });
    let config = ElevenLabsConfig {
        base_url: server.uri(),
        ..ElevenLabsConfig::from_settings(&Settings::default(), "test-key".into())
    };
    let mut rig = Rig::new();
    let t = FakeTranscriber::new(Answer::Via(Box::new(ElevenLabs::new(config))));
    let events = rig.start_test(&t);
    assert!(matches!(
        Rig::test_result(&events),
        Err(TestError::Transcription(e)) if e.http_status == Some(401)
    ));
    t.assert_deleted();
    rig.assert_no_job();
    rt.block_on(server.verify());
}

#[test]
fn test_recording_deleted_on_cancel() {
    let mut rig = Rig::new();
    let t = FakeTranscriber::new(Answer::Never);
    let events = rig.start_test(&t);
    loop {
        if let TestEvent::Transcribing = events.recv_timeout(WAIT).unwrap() {
            break;
        }
    }
    // Cancel once the upload runs (an earlier cancel skips the upload altogether).
    let deadline = Instant::now() + WAIT;
    while t.seen.lock().unwrap().is_none() {
        assert!(Instant::now() < deadline, "the upload never started");
        std::thread::sleep(Duration::from_millis(10));
    }
    rig.control.send(ControlMsg::CancelTest);
    assert_eq!(Rig::test_result(&events), Err(TestError::Cancelled));
    t.assert_deleted();
    rig.assert_no_job();
}

#[test]
fn a_test_cancelled_while_recording_uploads_nothing() {
    let mut rig = Rig::new();
    let t = FakeTranscriber::new(Answer::Text);
    let events = rig.start_test(&t);
    rig.control.send(ControlMsg::CancelTest);
    assert_eq!(Rig::test_result(&events), Err(TestError::Cancelled));
    assert!(t.seen.lock().unwrap().is_none());
    rig.assert_no_job();
}

#[test]
fn hotkey_is_refused_while_a_test_records() {
    let mut rig = Rig::new();
    let t = FakeTranscriber::new(Answer::Text);
    let events = rig.start_test(&t);
    rig.input(Input::Hotkey);
    assert_eq!(Rig::test_result(&events), Ok("hello".into()));
    assert_eq!(rig.snapshot.read().unwrap().phase, RecPhaseView::Idle);
    rig.assert_no_job();
    // Afterwards the hotkey records again.
    rig.input(Input::Hotkey);
    rig.wait_snapshot(recording);
}
