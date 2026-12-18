//! The controller thread: owns the [`Controller`], the recorder, the job store for new
//! recordings and the debounced device changes. It executes the controller's effects in
//! order and writes the UI snapshot. Thin glue: every decision is in the controller.

use std::collections::VecDeque;
use std::io;
use std::path::Path;
use std::sync::{Arc, RwLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Select, Sender};
use scribehook_core::audio::recorder::{RecorderCommand, RecorderEvent, RecorderHandle};
use scribehook_core::audio::watch::DeviceChange;
use scribehook_core::audio::{AudioError, DeviceInfo};
use scribehook_core::clock::Clock;
use scribehook_core::disk::block_threshold;
use scribehook_core::jobs::store::JobStore;
use scribehook_core::jobs::{Job, JobId, JobState, complete_recording};
use scribehook_core::settings::Settings;
use scribehook_core::validate::Problem;
use tokio::sync::mpsc::UnboundedSender;

use super::pipeline_host::{PipelineCommand, PipelineStatus};
use super::snapshot::{RecPhaseView, UiSnapshot};
use crate::controller::{Controller, Effect, Input};
use crate::debounce::{Debouncer, SAVE_DELAY};

/// How often the removal of a discarded job is retried.
const REMOVE_RETRY: Duration = Duration::from_millis(100);

/// Messages for the controller thread.
#[derive(Debug)]
pub enum ControlMsg {
    /// Hotkey, widget, tray, settings and window inputs.
    Input(Input),
    /// A status from the pipeline host.
    Pipeline(PipelineStatus),
    /// End the thread now (process teardown; a recording in progress is finished and
    /// kept by the recorder, and its job is recovered at the next start).
    Stop,
}

/// What the controller thread runs with.
pub struct ControlDeps {
    pub settings: Settings,
    pub problems: Vec<Problem>,
    /// Where new jobs are created; retargeted from every [`PipelineStatus`].
    pub store: JobStore,
    pub recorder: RecorderHandle,
    /// Raw notifications from a `DeviceWatcher` the caller keeps alive.
    pub device_changes: Receiver<DeviceChange>,
    pub pipeline: UnboundedSender<PipelineCommand>,
    pub clock: Arc<dyn Clock>,
    pub list_devices: fn() -> Result<Vec<DeviceInfo>, AudioError>,
    pub free_bytes: fn(&Path) -> io::Result<u64>,
    pub snapshot: Arc<RwLock<UiSnapshot>>,
    /// Runs the UI's effects (widget, windows, notifications, `Exit`) on the UI side.
    pub ui: Box<dyn Fn(Effect) + Send>,
    /// Asks the UI to redraw after the snapshot changed.
    pub repaint: Box<dyn Fn() + Send>,
}

/// Owner of the controller thread. Dropping it stops the thread and waits for it.
pub struct ControlThread {
    tx: Sender<ControlMsg>,
    thread: Option<JoinHandle<()>>,
}

impl ControlThread {
    /// Starts the thread; it handles `DeviceChanged` once at startup, so the preferred
    /// microphone is prepared before the first hotkey.
    ///
    /// # Panics
    /// The OS refused to create the thread.
    pub fn spawn(deps: ControlDeps) -> Self {
        let (tx, rx) = crossbeam_channel::unbounded();
        let thread = std::thread::Builder::new()
            .name("controller".into())
            .spawn(move || Runtime::new(deps).run(&rx))
            .expect("spawn controller thread");
        Self {
            tx,
            thread: Some(thread),
        }
    }

    /// Queues a message; never blocks.
    pub fn send(&self, m: ControlMsg) {
        let _ = self.tx.send(m);
    }

    /// A sender for other threads (hotkey, tray, UI, the pipeline host's `on_change`).
    pub fn sender(&self) -> Sender<ControlMsg> {
        self.tx.clone()
    }

    /// Waits for the thread to end by itself (after `Exit`).
    pub fn join(mut self) {
        if let Some(t) = self.thread.take()
            && t.join().is_err()
        {
            tracing::warn!("controller thread panicked");
        }
    }
}

impl Drop for ControlThread {
    fn drop(&mut self) {
        if let Some(t) = self.thread.take() {
            let _ = self.tx.send(ControlMsg::Stop);
            if t.join().is_err() {
                tracing::warn!("controller thread panicked");
            }
        }
    }
}

struct Runtime {
    controller: Controller,
    deps: ControlDeps,
    debouncer: Debouncer,
    /// The job of the recording in progress (from `CreateJob` to its ending).
    job: Option<Job>,
    /// Discarded jobs whose directory could not be removed yet (the recorder may still
    /// hold the WAV open); retried every [`REMOVE_RETRY`].
    to_remove: Vec<JobId>,
    exited: bool,
}

impl Runtime {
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
            exited: false,
        }
    }

    fn run(mut self, rx: &Receiver<ControlMsg>) {
        self.handle(Input::DeviceChanged);
        let recorder = self.deps.recorder.events().clone();
        let devices = self.deps.device_changes.clone();
        // A disconnected channel is always ready: stop selecting it.
        let (mut rec_open, mut dev_open) = (true, true);
        while !self.exited {
            let retry = (!self.to_remove.is_empty()).then(|| Instant::now() + REMOVE_RETRY);
            let deadline = [
                self.controller.next_deadline(),
                self.debouncer.deadline(),
                retry,
            ]
            .into_iter()
            .flatten()
            .min();
            let mut sel = Select::new();
            let i_msg = sel.recv(rx);
            let i_rec = rec_open.then(|| sel.recv(&recorder));
            let i_dev = dev_open.then(|| sel.recv(&devices));
            let ready = match deadline {
                Some(d) => sel.ready_deadline(d).ok(),
                None => Some(sel.ready()),
            };
            match ready {
                Some(i) if i == i_msg => match rx.try_recv() {
                    Ok(ControlMsg::Input(input)) => self.on_input(input),
                    Ok(ControlMsg::Pipeline(status)) => self.on_pipeline(status),
                    Ok(ControlMsg::Stop) | Err(crossbeam_channel::TryRecvError::Disconnected) => {
                        return;
                    }
                    Err(crossbeam_channel::TryRecvError::Empty) => {}
                },
                Some(i) if Some(i) == i_rec => match recorder.try_recv() {
                    Ok(ev) => self.handle(Input::Recorder(ev)),
                    Err(e) => rec_open = !e.is_disconnected(),
                },
                // Every raw device change only touches the debouncer.
                Some(i) if Some(i) == i_dev => match devices.try_recv() {
                    Ok(_) => self.debouncer.touch(Instant::now()),
                    Err(e) => dev_open = !e.is_disconnected(),
                },
                _ => {}
            }
            self.retry_removals();
            let now = Instant::now();
            if self.debouncer.due(now) {
                self.handle(Input::DeviceChanged);
            }
            if self.controller.next_deadline().is_some_and(|d| now >= d) {
                self.handle(Input::Tick);
            }
        }
    }

    fn on_input(&mut self, input: Input) {
        if let Input::SettingsApplied(_, problems) = &input
            && let Ok(mut s) = self.deps.snapshot.write()
        {
            s.problems = problems.clone();
        }
        self.handle(input);
    }

    fn on_pipeline(&mut self, status: PipelineStatus) {
        if status.store_root != self.deps.store.root() {
            match JobStore::open(&status.store_root) {
                Ok(store) => self.deps.store = store,
                Err(e) => tracing::warn!(kind = ?e.kind(), "new working folder not usable"),
            }
        }
        if let Ok(mut s) = self.deps.snapshot.write() {
            s.queue = status.summary;
            s.jobs = status.jobs;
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
        }
        (self.deps.repaint)();
    }

    /// Executes one effect; returns the controller's answer when there is one.
    fn execute(&mut self, e: Effect) -> Option<Input> {
        match e {
            Effect::Recorder(c) => self.deps.recorder.send(c),
            Effect::CreateJob { device_name } => return self.create_job(&device_name),
            Effect::CompleteJob(ev) => self.complete_job(&ev),
            Effect::RemoveJob => {
                if let Some(job) = self.job.take() {
                    self.discard(job);
                }
            }
            Effect::ListDevices => {
                let devices = (self.deps.list_devices)().unwrap_or_else(|e| {
                    tracing::warn!(error = %e, "could not list microphones");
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
            Effect::Exit => {
                self.exited = true;
                (self.deps.ui)(Effect::Exit);
            }
            ui => (self.deps.ui)(ui),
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
                    max_duration: Duration::from_secs(u64::from(s.max_recording_min) * 60),
                    block_bytes: block_threshold(&s.disk.block, s.quality, s.max_recording_min),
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
        if self.deps.store.remove(job.id).is_err() {
            self.to_remove.push(job.id);
        }
    }

    fn retry_removals(&mut self) {
        let store = &self.deps.store;
        self.to_remove.retain(|id| store.remove(*id).is_err());
    }

    fn complete_job(&mut self, ended: &RecorderEvent) {
        let Some(job) = self.job.take() else {
            return;
        };
        let id = job.id;
        match complete_recording(&self.deps.store, job, ended) {
            Ok(Some(job)) => {
                if self
                    .deps
                    .pipeline
                    .send(PipelineCommand::Enqueue(job))
                    .is_err()
                {
                    // Still Recorded on disk: the next start's resume picks it up.
                    tracing::warn!(job = %id, "pipeline gone; job stays queued on disk");
                }
            }
            Ok(None) => {}
            Err(e) => tracing::warn!(job = %id, kind = ?e.kind(), "recording not completed"),
        }
    }
}
