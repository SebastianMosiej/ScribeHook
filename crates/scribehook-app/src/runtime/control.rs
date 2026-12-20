//! The controller thread: owns the [`Controller`], the recorder, the job store for new
//! recordings and the debounced device changes. It executes the controller's effects in
//! order and writes the UI snapshot. Thin glue: every decision is in the controller.

use std::collections::VecDeque;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Select, Sender};
use scribehook_core::audio::recorder::{RecorderCommand, RecorderEvent, RecorderHandle};
use scribehook_core::audio::watch::DeviceChange;
use scribehook_core::audio::{AudioError, DeviceInfo};
use scribehook_core::clock::Clock;
use scribehook_core::disk::{DiskStatus, block_threshold};
use scribehook_core::jobs::store::JobStore;
use scribehook_core::jobs::{Job, JobId, JobState, complete_recording};
use scribehook_core::paths::{FsProbe, RealFsProbe};
use scribehook_core::pipeline::{ConfigFix, WorkerEvent};
use scribehook_core::settings::Settings;
use scribehook_core::transcribe::Transcriber;
use scribehook_core::validate::Problem;
use tokio::sync::mpsc::UnboundedSender;

use super::checks::{self, DiskSchedule, OncePerDay};
use super::join_logged;
use super::pipeline_host::{PipelineCommand, PipelineStatus};
use super::snapshot::{RecPhaseView, UiSnapshot};
use super::test_transcription::{Step, TestError, TestEvent, TestRecording, TestRequest};
use crate::controller::{Controller, Effect, Input, Notice, TestRefusal};
use crate::debounce::{Debouncer, SAVE_DELAY};

/// The first wait before the removal of a discarded job is retried (the recorder may
/// still hold its WAV open for a moment); it doubles with each try, up to
/// [`REMOVE_RETRY_MAX`].
const REMOVE_RETRY: Duration = Duration::from_millis(100);
/// The longest wait between two tries to remove a discarded job.
const REMOVE_RETRY_MAX: Duration = Duration::from_secs(60);
/// Tries before the removal of a discarded job is left to the next start (about 20
/// minutes).
const REMOVE_TRIES: u32 = 30;

/// `first` doubled for each failed try after the first, at most `max`.
fn doubling_delay(first: Duration, max: Duration, tries: u32) -> Duration {
    first
        .saturating_mul(1u32 << tries.saturating_sub(1).min(16))
        .min(max)
}

/// The wait after the `tries`th failed removal of a discarded job, or `None` to stop:
/// the job is marked `Discarded`, so the next start deletes it.
fn removal_delay(tries: u32) -> Option<Duration> {
    (tries < REMOVE_TRIES).then(|| doubling_delay(REMOVE_RETRY, REMOVE_RETRY_MAX, tries))
}

/// A discarded job whose folder could not be removed yet.
struct Removal {
    id: JobId,
    /// Failed tries so far.
    tries: u32,
    /// When it is tried next.
    next: Instant,
}

/// The first wait before a recording whose completion failed (a save or repair error,
/// such as a scanner holding `job.json`) is completed again; it doubles with each try,
/// up to [`COMPLETE_RETRY_MAX`].
const COMPLETE_RETRY: Duration = Duration::from_secs(2);
/// The longest wait between two tries to complete a recording.
const COMPLETE_RETRY_MAX: Duration = Duration::from_secs(5 * 60);
/// Tries before a recording is left to the next start (about an hour).
const COMPLETE_TRIES: u32 = 20;
/// Failed tries after which the user is told that a recording is not queued yet (about
/// 30 seconds: a lock that clears sooner, such as a scanner's, says nothing).
const COMPLETE_TELL_AFTER: u32 = 5;

/// The wait after the `tries`th failed completion with an error of `kind`, or `None` to
/// stop: an unreadable or too large recording (`InvalidData`, `InvalidInput`) cannot get
/// better, and after [`COMPLETE_TRIES`] the next start takes over. The job stays
/// `Recording` on disk either way, so the next start recovers it.
fn completion_delay(tries: u32, kind: io::ErrorKind) -> Option<Duration> {
    let hopeless = matches!(
        kind,
        io::ErrorKind::InvalidData | io::ErrorKind::InvalidInput
    );
    (!hopeless && tries < COMPLETE_TRIES)
        .then(|| doubling_delay(COMPLETE_RETRY, COMPLETE_RETRY_MAX, tries))
}

/// A recording whose completion failed, with its ending.
struct Completion {
    job: Job,
    ended: RecorderEvent,
    /// Failed tries so far.
    tries: u32,
    /// When it is tried next.
    next: Instant,
}

/// How often overdue failed jobs are counted again (they become overdue as time passes,
/// with no queue change).
const OVERDUE_EVERY: Duration = Duration::from_secs(60 * 60);

/// Messages for the controller thread. (No `Debug`: it carries settings and a
/// transcriber, which must never reach a log.)
pub enum ControlMsg {
    /// Hotkey, widget, tray and window inputs.
    Input(Input),
    /// A settings save, in one message so both sides change together: the controller
    /// gets the settings first, then the pipeline gets the transcriber (built by the
    /// caller from the saved settings and the stored key) and the archive settings.
    Settings {
        settings: Box<Settings>,
        problems: Vec<Problem>,
        transcriber: Arc<dyn Transcriber>,
        /// What the save may have fixed for failed jobs.
        fix: ConfigFix,
    },
    /// The saved settings' new validation result (the UI checks them again from time to
    /// time): for the snapshot and the hotkey's check.
    Problems(Vec<Problem>),
    /// Move the job queue to a new working folder. Refused (`ResourceBusy`) unless no
    /// recording is being set up or made; on success new jobs go to the new folder before
    /// the reply is sent.
    Relocate {
        to: PathBuf,
        reply: Sender<io::Result<()>>,
    },
    /// A status from the pipeline host.
    Pipeline(PipelineStatus),
    /// Run a transcription test (refused while recording).
    TestTranscription(TestRequest),
    /// Cancel the running transcription test.
    CancelTest,
    /// End the thread now (process teardown). The recorder finishes and keeps a recording
    /// in progress; its job, still `Recording` on disk, is recovered at the next start.
    Stop,
}

/// What the controller thread hands to the UI side (on the controller thread: the UI
/// closure must only queue it for its own thread).
#[derive(Debug)]
pub enum UiEvent {
    /// A UI effect: widget, windows, notifications, `Exit`.
    Effect(Effect),
    /// Queue events from the pipeline (delivered, failed, retrying), for notifications.
    Queue(Vec<WorkerEvent>),
}

/// The controller thread's channel. Create it first: the pipeline host's `on_change`
/// needs the sender before the controller thread (which needs the host) exists.
pub fn channel() -> (Sender<ControlMsg>, Receiver<ControlMsg>) {
    crossbeam_channel::unbounded()
}

/// What the controller thread runs with.
pub struct ControlDeps {
    /// The saved settings at startup (later ones arrive as [`ControlMsg::Settings`]).
    pub settings: Settings,
    /// Their validation result.
    pub problems: Vec<Problem>,
    /// Where new jobs are created (the pipeline's store root).
    pub store: JobStore,
    /// The recorder thread.
    pub recorder: RecorderHandle,
    /// Raw notifications from a `DeviceWatcher` the caller keeps alive.
    pub device_changes: Receiver<DeviceChange>,
    /// The pipeline host's commands.
    pub pipeline: UnboundedSender<PipelineCommand>,
    /// Time source for job timestamps.
    pub clock: Arc<dyn Clock>,
    /// Lists the capture devices (`list_input_devices` in the app).
    pub list_devices: fn() -> Result<Vec<DeviceInfo>, AudioError>,
    /// Free bytes on a path's volume (`disk::free_bytes` in the app).
    pub free_bytes: fn(&Path) -> io::Result<u64>,
    /// The UI's data; written only by this thread.
    pub snapshot: Arc<RwLock<UiSnapshot>>,
    /// Receives UI effects and queue events. `Effect::Exit` also ends this thread.
    pub ui: Box<dyn Fn(UiEvent) + Send>,
    /// Asks the UI to redraw after the snapshot changed.
    pub repaint: Box<dyn Fn() + Send>,
}

/// Owner of the controller thread. Dropping it stops the thread and waits for it.
pub struct ControlThread {
    tx: Sender<ControlMsg>,
    thread: Option<JoinHandle<()>>,
}

impl ControlThread {
    /// Starts the thread on a [`channel`]; it handles `DeviceChanged` once at startup, so
    /// the preferred microphone is prepared before the first hotkey. Start it after the
    /// pipeline host, whose `spawn` returns only once the queue has been resumed.
    ///
    /// # Panics
    /// The OS refused to create the thread.
    pub fn spawn(deps: ControlDeps, channel: (Sender<ControlMsg>, Receiver<ControlMsg>)) -> Self {
        let (tx, rx) = channel;
        let thread = std::thread::Builder::new()
            .name("controller".into())
            .spawn(move || ControlLoop::new(deps).run(&rx))
            .expect("spawn controller thread");
        Self {
            tx,
            thread: Some(thread),
        }
    }

    /// Queues a message; never blocks. Ignored once the thread has ended.
    pub fn send(&self, m: ControlMsg) {
        let _ = self.tx.send(m);
    }

    /// A sender for other threads (hotkey, tray, UI, the pipeline host's `on_change`).
    pub fn sender(&self) -> Sender<ControlMsg> {
        self.tx.clone()
    }

    /// Waits for the thread to end by itself (after `Exit`); sends nothing, so it blocks
    /// until then. Never call it from the `ui` closure (that runs on this thread).
    pub fn join(mut self) {
        if let Some(t) = self.thread.take() {
            join_logged(t, "controller");
        }
    }
}

impl Drop for ControlThread {
    fn drop(&mut self) {
        if let Some(t) = self.thread.take() {
            let _ = self.tx.send(ControlMsg::Stop);
            join_logged(t, "controller");
        }
    }
}

struct ControlLoop {
    controller: Controller,
    deps: ControlDeps,
    debouncer: Debouncer,
    /// The job of the recording in progress (from `CreateJob` to its ending).
    job: Option<Job>,
    /// Discarded jobs whose directory could not be removed yet (the recorder may still
    /// hold the WAV open); retried with a growing wait (see [`removal_delay`]).
    to_remove: Vec<Removal>,
    /// Recordings whose completion failed: retried with a growing wait (see
    /// [`completion_delay`]) until they are queued, or left to the next start.
    to_complete: Vec<Completion>,
    /// The transcription test whose recording runs.
    test: Option<TestRecording>,
    /// Cancels the transcription test's upload, once its recording has ended.
    test_cancel: Option<Arc<tokio::sync::Notify>>,
    exited: bool,
    /// When free space is checked next (§6.8a).
    disk_schedule: DiskSchedule,
    /// The low-space reminder, from the check before a recording or the periodic one.
    disk_notice: OncePerDay,
    /// The overdue failed jobs reminder (§6.2).
    overdue_notice: OncePerDay,
    /// When overdue failed jobs are counted next.
    next_overdue: Instant,
    /// The queue holds recordings to send (from the pipeline's last status).
    queue_nonempty: bool,
    /// The recorder thread ended (it panicked): every Prepare or Start is answered with
    /// [`AudioError::RecorderGone`] here, since no answer would ever come.
    recorder_gone: bool,
    /// A queue move the pipeline is running.
    moving: Option<Move>,
}

/// A queue move in progress: the pipeline's answer, the store for the new folder, and
/// where the result goes.
struct Move {
    answer: Receiver<io::Result<()>>,
    store: JobStore,
    reply: Sender<io::Result<()>>,
}

impl ControlLoop {
    fn new(deps: ControlDeps) -> Self {
        let controller = Controller::new(deps.settings.clone(), deps.problems.clone());
        if let Ok(mut s) = deps.snapshot.write() {
            s.problems = deps.problems.clone();
        }
        Self {
            controller,
            deps,
            debouncer: Debouncer::new(SAVE_DELAY),
            job: None,
            to_remove: Vec::new(),
            to_complete: Vec::new(),
            test: None,
            test_cancel: None,
            exited: false,
            disk_schedule: DiskSchedule::default(),
            disk_notice: OncePerDay::default(),
            overdue_notice: OncePerDay::default(),
            next_overdue: Instant::now() + OVERDUE_EVERY,
            queue_nonempty: false,
            recorder_gone: false,
            moving: None,
        }
    }

    fn run(mut self, rx: &Receiver<ControlMsg>) {
        self.handle(Input::DeviceChanged);
        let recorder = self.deps.recorder.events().clone();
        let devices = self.deps.device_changes.clone();
        // A disconnected channel is always ready: stop selecting it.
        let (mut rec_open, mut dev_open) = (true, true);
        while !self.exited {
            // Both retries write in the queue's folder: they wait while it moves.
            let paused = self.moving.is_some();
            let retry = (!paused)
                .then(|| self.to_remove.iter().map(|r| r.next).min())
                .flatten();
            let complete = (!paused)
                .then(|| self.to_complete.iter().map(|c| c.next).min())
                .flatten();
            let deadline = [
                self.controller.next_deadline(),
                self.debouncer.deadline(),
                retry,
                complete,
                self.next_disk_check(Instant::now()),
                Some(self.next_overdue),
            ]
            .into_iter()
            .flatten()
            .min();
            // `i_rec`/`i_dev` are `None` once their channel is closed.
            let mut sel = Select::new();
            let i_msg = sel.recv(rx);
            let i_rec = rec_open.then(|| sel.recv(&recorder));
            let i_dev = dev_open.then(|| sel.recv(&devices));
            let move_answer = self.moving.as_ref().map(|m| m.answer.clone());
            let i_move = move_answer.as_ref().map(|a| sel.recv(a));
            let ready = match deadline {
                Some(d) => sel.ready_deadline(d).ok(),
                None => Some(sel.ready()),
            };
            match ready {
                Some(i) if i == i_msg => match rx.try_recv() {
                    Ok(ControlMsg::Input(input)) => self.handle(input),
                    Ok(ControlMsg::Settings {
                        settings,
                        problems,
                        transcriber,
                        fix,
                    }) => self.on_settings(settings, problems, transcriber, fix),
                    Ok(ControlMsg::Problems(problems)) => self.on_problems(problems),
                    Ok(ControlMsg::Relocate { to, reply }) => self.relocate(&to, reply),
                    Ok(ControlMsg::Pipeline(status)) => self.on_pipeline(status),
                    Ok(ControlMsg::TestTranscription(req)) => self.start_test(req),
                    Ok(ControlMsg::CancelTest) => self.cancel_test(),
                    Ok(ControlMsg::Stop) | Err(crossbeam_channel::TryRecvError::Disconnected) => {
                        break;
                    }
                    Err(crossbeam_channel::TryRecvError::Empty) => {}
                },
                Some(i) if Some(i) == i_rec => match recorder.try_recv() {
                    Ok(ev) => self.on_recorder(ev),
                    Err(e) if e.is_disconnected() => {
                        rec_open = false;
                        self.on_recorder_gone();
                    }
                    Err(_) => {}
                },
                // Every raw device change only touches the debouncer.
                Some(i) if Some(i) == i_dev => match devices.try_recv() {
                    Ok(_) => self.debouncer.touch(Instant::now()),
                    Err(e) => dev_open = !e.is_disconnected(),
                },
                Some(i) if Some(i) == i_move => {
                    if let Some(answer) = move_answer.as_ref() {
                        match answer.try_recv() {
                            Ok(r) => self.move_ended(r),
                            Err(e) if e.is_disconnected() => {
                                self.move_ended(Err(io::Error::other("pipeline gone")));
                            }
                            Err(_) => {}
                        }
                    }
                }
                _ => {}
            }
            if self.moving.is_none() {
                self.retry_removals(Instant::now());
            }
            let now = Instant::now();
            if self.moving.is_none() {
                self.retry_completions(now);
            }
            if self.debouncer.due(now) {
                self.handle(Input::DeviceChanged);
            }
            if self.controller.next_deadline().is_some_and(|d| now >= d) {
                self.handle(Input::Tick);
            }
            if self.next_disk_check(now).is_some_and(|d| now >= d) {
                self.check_disk(now);
            }
            if now >= self.next_overdue {
                self.next_overdue = now + OVERDUE_EVERY;
                self.check_overdue(now);
            }
        }
        self.abort_test();
    }

    /// The recorder thread ended. A recording it was making ends as interrupted (its WAV
    /// is repaired and queued); anything else waiting for it fails.
    fn on_recorder_gone(&mut self) {
        tracing::error!("recorder thread ended; recording needs a restart");
        self.recorder_gone = true;
        let ev = if self.job.is_some() {
            // The length is not known: the repaired WAV gives it.
            RecorderEvent::Interrupted {
                duration_ms: 1,
                error: AudioError::RecorderGone,
            }
        } else {
            RecorderEvent::Error(AudioError::RecorderGone)
        };
        // As every recorder event: a running transcription test takes it first.
        self.on_recorder(ev);
    }

    /// Sends `c` to the recorder, or answers it when the recorder is gone.
    fn send_recorder(&mut self, c: RecorderCommand) -> Option<Input> {
        if !self.recorder_gone {
            self.deps.recorder.send(c);
            return None;
        }
        match c {
            RecorderCommand::Prepare { .. } | RecorderCommand::Start { .. } => Some(
                Input::Recorder(RecorderEvent::Error(AudioError::RecorderGone)),
            ),
            _ => None,
        }
    }

    /// A recording is being started or made.
    fn recording(&self) -> bool {
        RecPhaseView::from(self.controller.phase()).is_active()
    }

    /// When free space is checked next: at startup, then by what is going on.
    fn next_disk_check(&self, now: Instant) -> Option<Instant> {
        self.disk_schedule
            .next(now, self.recording(), self.queue_nonempty)
    }

    /// Checks the volumes of the queue and the archive against the live settings. The
    /// result goes to the snapshot (the tray); the low-space reminder at most once a day.
    /// Never through the controller: it only acts on free space before a recording. A
    /// block while recording is only shown: the recorder ends the recording itself. An
    /// archive spelled as a share is not asked: an offline one would hold this thread
    /// (the shortcut and Stop) for its network timeouts.
    fn check_disk(&mut self, now: Instant) {
        self.disk_schedule.checked(now);
        let s = self.controller.settings();
        let block = block_threshold(&s.disk.block, s.quality, s.recording_limit_min());
        let archive = s
            .archive
            .enabled
            .then(|| s.archive.effective_dir())
            .filter(|a| !RealFsProbe.is_network(a));
        let mut paths = vec![self.deps.store.root()];
        paths.extend(archive.as_deref());
        let (status, free) =
            checks::worst_status(&paths, self.deps.free_bytes, s.disk.warn_bytes, block);
        // The amount is shown in the window: a new one repaints it; only a new status
        // is logged.
        let (status_changed, changed) = self
            .deps
            .snapshot
            .write()
            .map(|mut snap| {
                let status_changed = snap.disk != status;
                let changed = status_changed || snap.disk_free != free;
                snap.disk = status;
                snap.disk_free = free;
                (status_changed, changed)
            })
            .unwrap_or_default();
        if status_changed {
            tracing::info!(?status, "free space");
        }
        if changed {
            (self.deps.repaint)();
        }
        let shown_by_recorder = self.recording() && status == DiskStatus::Block;
        if status != DiskStatus::Ok && !shown_by_recorder {
            self.execute(Effect::Notify(Notice::DiskLow));
        }
    }

    /// Counts the failed jobs waiting longer than the reminder days; reminds at most
    /// once a day while there are any.
    fn check_overdue(&mut self, now: Instant) {
        let days = self.controller.settings().failed_reminder_days;
        let today = self.deps.clock.now();
        let n = match self.deps.snapshot.write() {
            Ok(mut snap) => {
                let n = checks::count_overdue_failed(&snap.jobs, today, days);
                snap.overdue_failed = n;
                n
            }
            Err(_) => return,
        };
        if n > 0 && self.overdue_notice.allow(now) {
            (self.deps.ui)(UiEvent::Effect(Effect::Notify(Notice::FailedOverdue { n })));
        }
    }

    /// A recorder event belongs to the transcription test while its recording runs
    /// (except the answer to a `Prepare`, which is the controller's).
    fn on_recorder(&mut self, ev: RecorderEvent) {
        let Some(test) = self.test.take() else {
            self.handle(Input::Recorder(ev));
            return;
        };
        if matches!(ev, RecorderEvent::Prepared { .. }) {
            self.test = Some(test);
            self.handle(Input::Recorder(ev));
            return;
        }
        match test.on_recorder(ev) {
            Step::Recording(test) => self.test = Some(test),
            Step::Ended { reprepare, cancel } => {
                self.test_cancel = cancel;
                self.handle(Input::TestEnded { reprepare });
            }
        }
    }

    /// Starts a transcription test when the recorder is free; answers at once otherwise.
    fn start_test(&mut self, req: TestRequest) {
        if self.recorder_gone {
            let e = TestError::Audio(AudioError::RecorderGone);
            let _ = req.reply.send(TestEvent::Done(Err(e)));
            return;
        }
        if let Some(refusal) = self.controller.test_refusal() {
            let e = match refusal {
                TestRefusal::Busy => TestError::Busy,
                TestRefusal::NoMicrophone => TestError::NoMicrophone,
            };
            let _ = req.reply.send(TestEvent::Done(Err(e)));
            return;
        }
        if let Some((test, start)) = TestRecording::begin(req) {
            self.deps.recorder.send(start);
            self.test = Some(test);
            self.test_cancel = None;
            self.handle(Input::TestStarted);
        }
    }

    /// At exit: throws away a test recording and cancels a test upload. The recorder
    /// deletes the WAV after it is told to; the folder can only go once the file is
    /// closed, so deleting it here is best effort (startup housekeeping removes leftovers).
    fn abort_test(&mut self) {
        if let Some(test) = self.test.take() {
            self.deps.recorder.send(RecorderCommand::Discard);
            drop(test);
        }
        if let Some(cancel) = self.test_cancel.take() {
            cancel.notify_one();
        }
    }

    /// Cancels the test: stops its recording (which is then thrown away) or its upload.
    fn cancel_test(&mut self) {
        if let Some(test) = self.test.as_mut() {
            if test.cancel() {
                self.deps.recorder.send(RecorderCommand::Stop);
            }
        } else if let Some(cancel) = self.test_cancel.take() {
            cancel.notify_one();
        }
    }

    fn on_settings(
        &mut self,
        settings: Box<Settings>,
        problems: Vec<Problem>,
        transcriber: Arc<dyn Transcriber>,
        fix: ConfigFix,
    ) {
        if let Ok(mut s) = self.deps.snapshot.write() {
            s.problems = problems.clone();
        }
        self.handle(Input::SettingsApplied(settings, problems));
        // A recording in progress keeps going under the new block (settings take effect at
        // once, §6.6); the recorder checks it straight away.
        if self.recording() {
            let s = self.controller.settings();
            let block_bytes = block_threshold(&s.disk.block, s.quality, s.recording_limit_min());
            self.deps
                .recorder
                .send(RecorderCommand::SetBlock { block_bytes });
        }
        // New thresholds, folders or reminder days: the tray must not wait for the next
        // recording or queued job to show them.
        self.disk_schedule.check_soon();
        self.check_overdue(Instant::now());
        let reconfigure = PipelineCommand::Reconfigure {
            transcriber,
            settings: Arc::new(self.controller.settings().clone()),
            fix,
        };
        if self.deps.pipeline.send(reconfigure).is_err() {
            tracing::warn!("pipeline gone; new settings not applied to the queue");
        }
    }

    fn on_problems(&mut self, problems: Vec<Problem>) {
        if let Ok(mut s) = self.deps.snapshot.write() {
            s.problems = problems.clone();
        }
        self.handle(Input::Revalidated(problems));
    }

    /// Starts moving the queue while nothing is being recorded; `reply` gets the result
    /// once the pipeline has moved it and new jobs point at the new folder. This thread
    /// keeps running meanwhile (a move to another disk can take minutes): the hotkey is
    /// refused until it ends, not kept for later.
    fn relocate(&mut self, to: &Path, reply: Sender<io::Result<()>>) {
        let busy = !self.controller.phase().is_idle_or_saved()
            || self.job.is_some()
            || self.moving.is_some();
        if busy {
            let _ = reply.send(Err(io::Error::new(
                io::ErrorKind::ResourceBusy,
                "a recording or a move is in progress",
            )));
            return;
        }
        if scribehook_core::paths::same_dir(to, self.deps.store.root()) {
            // Nothing to move, and this process holds the folder's lock already.
            let _ = reply.send(Ok(()));
            return;
        }
        // The new folder's lock is taken first: a folder another process uses is refused
        // before anything moves.
        let store = match JobStore::open_locked(to) {
            Ok(s) => s,
            Err(e) => {
                let _ = reply.send(Err(e));
                return;
            }
        };
        let (pipeline_reply, answer) = crossbeam_channel::bounded(1);
        let cmd = PipelineCommand::Relocate {
            to: to.to_path_buf(),
            reply: pipeline_reply,
        };
        if self.deps.pipeline.send(cmd).is_err() {
            let _ = reply.send(Err(io::Error::other("pipeline gone")));
            return;
        }
        self.moving = Some(Move {
            answer,
            store,
            reply,
        });
        self.handle(Input::MoveStarted);
    }

    /// The pipeline answered the move: on success new jobs go to the new folder, then the
    /// one who asked is told.
    fn move_ended(&mut self, result: io::Result<()>) {
        let Some(m) = self.moving.take() else {
            return;
        };
        if result.is_ok() {
            self.deps.store = m.store;
            self.disk_schedule.check_soon();
        }
        self.handle(Input::MoveEnded);
        let _ = m.reply.send(result);
    }

    fn on_pipeline(&mut self, status: PipelineStatus) {
        self.queue_nonempty = status.summary.pending > 0;
        if let Ok(mut s) = self.deps.snapshot.write() {
            s.queue = status.summary;
            s.jobs = status.jobs;
            s.store_root = Some(status.store_root);
        }
        self.check_overdue(Instant::now());
        if !status.events.is_empty() {
            (self.deps.ui)(UiEvent::Queue(status.events));
        }
        (self.deps.repaint)();
    }

    /// Runs one input and every input its effects produce, in order.
    fn handle(&mut self, first: Input) {
        let mut inputs = VecDeque::from([first]);
        while let Some(input) = inputs.pop_front() {
            let effects = self.controller.handle(Instant::now(), input);
            for e in effects {
                if let Some(next) = self.execute(e) {
                    inputs.push_back(next);
                }
            }
        }
        if let Ok(mut s) = self.deps.snapshot.write() {
            s.phase = RecPhaseView::from(self.controller.phase());
            s.testing = self.controller.is_testing();
            s.moving = self.controller.is_moving();
        }
        (self.deps.repaint)();
    }

    /// Executes one effect; returns the controller's answer when there is one.
    fn execute(&mut self, e: Effect) -> Option<Input> {
        match e {
            Effect::Recorder(c) => return self.send_recorder(c),
            Effect::CreateJob { device_name } => return self.create_job(&device_name),
            Effect::CompleteJob(ev) => self.complete_job(&ev),
            Effect::RemoveJob => {
                if let Some(job) = self.job.take() {
                    self.discard(job);
                }
            }
            Effect::ListDevices => {
                let listed = (self.deps.list_devices)();
                // The Microphones tab reads this list instead of listing devices on the
                // UI thread. A failed listing keeps the last one there: showing every
                // microphone as unplugged would be wrong.
                if let Ok(devices) = &listed
                    && let Ok(mut s) = self.deps.snapshot.write()
                {
                    s.devices = devices.clone();
                }
                (self.deps.repaint)();
                let devices = listed.unwrap_or_else(|e| {
                    tracing::warn!(error = ?e, "could not list microphones");
                    Vec::new()
                });
                return Some(Input::DevicesListed(devices));
            }
            Effect::CheckFreeSpace => {
                // A failed probe must not block a note: the recorder still guards the disk.
                let free = (self.deps.free_bytes)(self.deps.store.root()).unwrap_or_else(|e| {
                    tracing::warn!(kind = ?e.kind(), "free space unknown");
                    u64::MAX
                });
                return Some(Input::FreeBytes(free));
            }
            Effect::Notify(Notice::DiskLow) => {
                if self.disk_notice.allow(Instant::now()) {
                    (self.deps.ui)(UiEvent::Effect(Effect::Notify(Notice::DiskLow)));
                }
            }
            Effect::Exit => {
                // The app may end the process right after this effect.
                self.abort_test();
                self.exited = true;
                (self.deps.ui)(UiEvent::Effect(Effect::Exit));
            }
            ui => (self.deps.ui)(UiEvent::Effect(ui)),
        }
        None
    }

    /// Creates the job and starts the recorder into it; a failure is reported to the
    /// controller as a failed start.
    fn create_job(&mut self, device_name: &str) -> Option<Input> {
        let s = self.controller.settings();
        let now = self.deps.clock.now();
        let local = now.with_timezone(&chrono::Local).fixed_offset();
        match self
            .deps
            .store
            .create(now, local, s.quality, device_name, &s.active_destination)
        {
            Ok(job) => {
                let start = RecorderCommand::Start {
                    path: self.deps.store.audio_path(job.id),
                    quality: s.quality,
                    max_duration: Duration::from_secs(u64::from(s.recording_limit_min()) * 60),
                    block_bytes: block_threshold(&s.disk.block, s.quality, s.recording_limit_min()),
                };
                self.job = Some(job);
                self.deps.recorder.send(start);
                None
            }
            Err(e) => {
                tracing::warn!(kind = ?e.kind(), "job not created");
                Some(Input::Recorder(RecorderEvent::Error(AudioError::Io {
                    op: "job_create",
                    kind: e.kind(),
                })))
            }
        }
    }

    /// Removes a discarded job. It is marked `Discarded` first, so if the removal keeps
    /// failing until the app ends, the next start's `resume` deletes it instead of
    /// recovering the audio.
    fn discard(&mut self, mut job: Job) {
        job.state = JobState::Discarded;
        if let Err(e) = self.deps.store.save(&job) {
            tracing::warn!(job = %job.id, kind = ?e.kind(), "discard not saved");
        }
        if let Err(e) = self.deps.store.remove(job.id) {
            tracing::debug!(job = %job.id, kind = ?e.kind(), "discarded job busy; retrying");
            let delay = removal_delay(1).unwrap_or(REMOVE_RETRY);
            self.to_remove.push(Removal {
                id: job.id,
                tries: 1,
                next: Instant::now() + delay,
            });
        }
    }

    /// Tries the removals that are due; one that keeps failing is left to the next start.
    fn retry_removals(&mut self, now: Instant) {
        let store = &self.deps.store;
        self.to_remove.retain_mut(|r| {
            if now < r.next {
                return true;
            }
            let Err(e) = store.remove(r.id) else {
                return false;
            };
            r.tries += 1;
            match removal_delay(r.tries) {
                Some(delay) => {
                    r.next = now + delay;
                    true
                }
                None => {
                    tracing::warn!(
                        job = %r.id,
                        kind = ?e.kind(),
                        "discarded job not removed; the next start removes it"
                    );
                    false
                }
            }
        });
    }

    fn complete_job(&mut self, ended: &RecorderEvent) {
        let Some(job) = self.job.take() else {
            return;
        };
        if let Err(e) = self.try_complete(job.clone(), ended) {
            tracing::warn!(job = %job.id, kind = ?e.kind(), "recording not completed; retrying");
            self.completion_failed(
                Completion {
                    job,
                    ended: ended.clone(),
                    tries: 0,
                    next: Instant::now(),
                },
                e.kind(),
            );
        }
    }

    /// Counts a failed completion: plans the next try, or leaves the recording to the next
    /// start. The user hears of it once, after a few tries or when it is left.
    fn completion_failed(&mut self, mut c: Completion, kind: io::ErrorKind) {
        c.tries += 1;
        let delay = completion_delay(c.tries, kind);
        if c.tries == COMPLETE_TELL_AFTER || (delay.is_none() && c.tries < COMPLETE_TELL_AFTER) {
            self.execute(Effect::Notify(Notice::RecordingNotQueued));
        }
        match delay {
            Some(d) => {
                c.next = Instant::now() + d;
                self.to_complete.push(c);
            }
            None => tracing::warn!(
                job = %c.job.id,
                ?kind,
                tries = c.tries,
                "recording not completed; the next start recovers it"
            ),
        }
    }

    /// Completes `job` and queues it when it kept audio. An error leaves it `Recording`
    /// on disk, unchanged.
    fn try_complete(&self, job: Job, ended: &RecorderEvent) -> io::Result<()> {
        let id = job.id;
        if let Some(job) = complete_recording(&self.deps.store, job, ended)?
            && self
                .deps
                .pipeline
                .send(PipelineCommand::Enqueue(Box::new(job)))
                .is_err()
        {
            // Still Recorded on disk: the next start's resume picks it up.
            tracing::warn!(job = %id, "pipeline gone; job stays queued on disk");
        }
        Ok(())
    }

    /// Completes again the recordings whose completion failed and whose try is due.
    fn retry_completions(&mut self, now: Instant) {
        let (due, later): (Vec<_>, Vec<_>) = std::mem::take(&mut self.to_complete)
            .into_iter()
            .partition(|c| c.next <= now);
        self.to_complete = later;
        for c in due {
            match self.try_complete(c.job.clone(), &c.ended) {
                Ok(()) => tracing::info!(job = %c.job.id, "recording completed on a retry"),
                Err(e) => self.completion_failed(c, e.kind()),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_recording_that_cannot_be_completed_is_tried_less_often_then_left_to_the_next_start() {
        use io::ErrorKind::{InvalidData, InvalidInput, PermissionDenied};
        assert_eq!(completion_delay(1, PermissionDenied), Some(COMPLETE_RETRY));
        assert_eq!(
            completion_delay(2, PermissionDenied),
            Some(COMPLETE_RETRY * 2)
        );
        assert_eq!(
            completion_delay(12, PermissionDenied),
            Some(COMPLETE_RETRY_MAX)
        );
        assert_eq!(completion_delay(COMPLETE_TRIES, PermissionDenied), None);
        // A damaged or too large file cannot get better: left to the next start at once.
        assert_eq!(completion_delay(1, InvalidData), None);
        assert_eq!(completion_delay(1, InvalidInput), None);
    }

    #[test]
    fn an_undeletable_discarded_job_is_tried_less_often_then_left_to_the_next_start() {
        assert_eq!(removal_delay(1), Some(REMOVE_RETRY));
        assert_eq!(removal_delay(2), Some(REMOVE_RETRY * 2));
        assert_eq!(removal_delay(3), Some(REMOVE_RETRY * 4));
        assert_eq!(removal_delay(REMOVE_TRIES - 1), Some(REMOVE_RETRY_MAX));
        assert_eq!(removal_delay(REMOVE_TRIES), None);
        let total: Duration = (1..REMOVE_TRIES).filter_map(removal_delay).sum();
        assert!(total < Duration::from_secs(30 * 60), "{total:?}");
    }
}
