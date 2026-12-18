//! The pipeline host: the [`Worker`] on its own OS thread with a current-thread tokio
//! runtime, driven by [`PipelineCommand`]s. It reports a [`PipelineStatus`] after every
//! change; the controller runtime turns that into the UI snapshot and notifications.
//!
//! Loop: `resume` once → `requeue_config_failures` → archive cleanup → `run_once` until
//! nothing is due → wait for a command, the next due job, the daily archive cleanup or at
//! most `max_wait` (so a wall-clock jump, e.g. after sleep, is noticed).

use std::collections::VecDeque;
use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crossbeam_channel::Sender as ReplySender;
use scribehook_core::archive;
use scribehook_core::clock::Clock;
use scribehook_core::jobs::{Job, JobId};
use scribehook_core::pipeline::{QueueSummary, Worker, WorkerDeps, WorkerEvent};
use scribehook_core::settings::ArchiveSettings;
use scribehook_core::transcribe::Transcriber;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use super::snapshot::JobRow;

/// How often the archive limits are applied while the app runs (§6.8a).
pub const ARCHIVE_CLEANUP_EVERY: Duration = Duration::from_secs(24 * 60 * 60);
/// The default cap on one wait.
pub const MAX_WAIT: Duration = Duration::from_secs(60);

/// What the host can be asked to do.
pub enum PipelineCommand {
    /// Admit a freshly recorded (`Recorded`) job.
    Enqueue(Job),
    /// Manual retry of one failed job, or of every failed job for `None`.
    RetryFailed(Option<JobId>),
    /// Manual delete of one failed job, or of every failed job for `None` (§6.2a).
    DeleteFailed(Option<JobId>),
    /// A settings save: the new transcriber (built by the caller, so the API key never
    /// passes through here) and archive settings; `Failed/Config` jobs are requeued.
    Reconfigure {
        transcriber: Arc<dyn Transcriber>,
        archive: ArchiveSettings,
    },
    /// Move the queue to a new working folder. The caller guarantees no recording is in
    /// progress, and on `Ok` retargets its own `JobStore` at the new root.
    Relocate {
        to: PathBuf,
        reply: ReplySender<io::Result<()>>,
    },
    /// Apply the archive limits now.
    ArchiveCleanup,
    /// Stop: an upload in flight is abandoned (its job stays queued on disk).
    Shutdown,
}

/// The queue as the host sees it, sent after every change.
#[derive(Debug, Clone)]
pub struct PipelineStatus {
    pub summary: QueueSummary,
    /// Every job the worker holds (queued, failed, delivered-not-yet-archived).
    pub jobs: Vec<JobRow>,
    /// Where new jobs must be created (changes after `Relocate`).
    pub store_root: PathBuf,
    /// Worker events since the previous status, oldest first (for notifications).
    pub events: Vec<WorkerEvent>,
}

/// What the host runs with.
pub struct HostDeps {
    /// `archive_root` is replaced by `archive.root()`.
    pub worker: WorkerDeps,
    /// The receiver of `worker.events`.
    pub events: UnboundedReceiver<WorkerEvent>,
    pub archive: ArchiveSettings,
    /// The longest single wait ([`MAX_WAIT`] in the app).
    pub max_wait: Duration,
}

/// Owner of the host thread. Dropping it shuts the host down and waits for it.
pub struct PipelineHost {
    commands: UnboundedSender<PipelineCommand>,
    thread: Option<JoinHandle<()>>,
}

impl PipelineHost {
    /// Starts the host thread; `on_change` runs on it after every change.
    ///
    /// # Panics
    /// The OS refused to create the thread or the tokio runtime.
    pub fn spawn(deps: HostDeps, on_change: impl Fn(PipelineStatus) + Send + 'static) -> Self {
        let (tx, rx) = unbounded_channel();
        let thread = std::thread::Builder::new()
            .name("pipeline".into())
            .spawn(move || {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("pipeline runtime");
                rt.block_on(run(deps, rx, on_change));
            })
            .expect("spawn pipeline thread");
        Self {
            commands: tx,
            thread: Some(thread),
        }
    }

    /// Queues a command; never blocks. Ignored once the host has stopped.
    pub fn send(&self, c: PipelineCommand) {
        if self.commands.send(c).is_err() {
            tracing::warn!("pipeline host is gone; command dropped");
        }
    }

    /// A sender for other threads (the controller runtime, the UI).
    pub fn sender(&self) -> UnboundedSender<PipelineCommand> {
        self.commands.clone()
    }

    /// Stops the host and waits for its thread.
    pub fn shutdown(mut self) {
        self.stop();
    }

    fn stop(&mut self) {
        let _ = self.commands.send(PipelineCommand::Shutdown);
        if let Some(t) = self.thread.take()
            && t.join().is_err()
        {
            tracing::warn!("pipeline thread panicked");
        }
    }
}

impl Drop for PipelineHost {
    fn drop(&mut self) {
        self.stop();
    }
}

struct Host<F> {
    worker: Worker,
    events: UnboundedReceiver<WorkerEvent>,
    archive: ArchiveSettings,
    clock: Arc<dyn Clock>,
    max_wait: Duration,
    next_cleanup: Instant,
    on_change: F,
}

async fn run(
    deps: HostDeps,
    mut commands: UnboundedReceiver<PipelineCommand>,
    on_change: impl Fn(PipelineStatus),
) {
    let HostDeps {
        mut worker,
        events,
        archive,
        max_wait,
    } = deps;
    worker.archive_root = archive.root();
    let clock = worker.clock.clone();
    let mut host = Host {
        worker: Worker::new(worker),
        events,
        archive,
        clock,
        max_wait,
        next_cleanup: Instant::now() + ARCHIVE_CLEANUP_EVERY,
        on_change,
    };
    if let Err(e) = host.worker.resume() {
        tracing::error!(kind = ?e.kind(), "could not load the job queue");
    }
    if let Err(e) = host.worker.requeue_config_failures() {
        tracing::warn!(kind = ?e.kind(), "could not requeue configuration failures");
    }
    host.cleanup_archive();
    host.report();

    let mut backlog: VecDeque<PipelineCommand> = VecDeque::new();
    loop {
        // Commands first, so a Shutdown or a settings fix is not held behind the queue.
        while let Some(c) = backlog.pop_front().or_else(|| commands.try_recv().ok()) {
            if !host.apply(c) {
                return;
            }
        }
        // One due job; commands that arrive meanwhile wait, except Shutdown.
        let ran = {
            let step = host.worker.run_once();
            tokio::pin!(step);
            loop {
                tokio::select! {
                    biased;
                    r = &mut step => break r,
                    c = commands.recv() => match c {
                        None | Some(PipelineCommand::Shutdown) => return,
                        Some(c) => backlog.push_back(c),
                    },
                }
            }
        };
        if ran.is_some() {
            host.after_step();
            continue;
        }
        if !backlog.is_empty() {
            continue;
        }
        let wait = host.wait();
        tokio::select! {
            c = commands.recv() => match c {
                None => return,
                Some(c) => backlog.push_back(c),
            },
            () = tokio::time::sleep(wait) => {}
        }
        if Instant::now() >= host.next_cleanup {
            host.cleanup_archive();
            host.report();
        }
    }
}

impl<F: Fn(PipelineStatus)> Host<F> {
    /// Applies one command; `false` means stop.
    fn apply(&mut self, c: PipelineCommand) -> bool {
        match c {
            PipelineCommand::Shutdown => return false,
            PipelineCommand::Enqueue(job) => {
                if let Err(e) = self.worker.enqueue(job) {
                    tracing::warn!(kind = ?e.kind(), "job not admitted");
                }
            }
            PipelineCommand::RetryFailed(id) => {
                if let Err(e) = self.worker.retry_failed(id) {
                    tracing::warn!(kind = ?e.kind(), "retry not saved");
                }
            }
            PipelineCommand::DeleteFailed(id) => {
                if let Err(e) = self.worker.delete_failed(id) {
                    tracing::warn!(kind = ?e.kind(), "failed job not deleted");
                }
            }
            PipelineCommand::Reconfigure {
                transcriber,
                archive,
            } => {
                self.worker.reconfigure(transcriber, archive.root());
                self.archive = archive;
                if let Err(e) = self.worker.requeue_config_failures() {
                    tracing::warn!(kind = ?e.kind(), "could not requeue configuration failures");
                }
            }
            PipelineCommand::Relocate { to, reply } => {
                let r = self.worker.relocate(&to);
                if let Err(e) = &r {
                    tracing::warn!(kind = ?e.kind(), "job queue not moved");
                }
                let _ = reply.send(r);
            }
            PipelineCommand::ArchiveCleanup => self.cleanup_archive(),
        }
        self.report();
        true
    }

    /// After a processed job: archive limits when something was delivered, then report.
    fn after_step(&mut self) {
        let events = self.drain();
        if events
            .iter()
            .any(|e| matches!(e, WorkerEvent::Delivered { .. }))
        {
            self.cleanup_archive();
        }
        self.send_status(events);
    }

    /// Until the next due job, the next archive cleanup, or `max_wait`.
    fn wait(&self) -> Duration {
        let mut wait = self
            .max_wait
            .min(self.next_cleanup.saturating_duration_since(Instant::now()));
        if let Some(due) = self.worker.next_due_at() {
            let until_due = (due - self.clock.now()).to_std().unwrap_or_default();
            wait = wait.min(until_due);
        }
        wait
    }

    fn cleanup_archive(&mut self) {
        self.next_cleanup = Instant::now() + ARCHIVE_CLEANUP_EVERY;
        let Some(root) = self.archive.root() else {
            return;
        };
        let a = &self.archive;
        match archive::cleanup(&root, self.clock.now(), a.max_days, a.max_entries) {
            Ok(0) => {}
            Ok(n) => tracing::info!(deleted = n, "archive limits applied"),
            Err(e) => tracing::warn!(kind = ?e.kind(), "archive cleanup failed"),
        }
    }

    fn drain(&mut self) -> Vec<WorkerEvent> {
        let mut v = Vec::new();
        while let Ok(e) = self.events.try_recv() {
            v.push(e);
        }
        v
    }

    fn report(&mut self) {
        let events = self.drain();
        self.send_status(events);
    }

    fn send_status(&self, events: Vec<WorkerEvent>) {
        (self.on_change)(PipelineStatus {
            summary: self.worker.summary(),
            jobs: self.worker.jobs().iter().map(JobRow::from).collect(),
            store_root: self.worker.store_root().to_path_buf(),
            events,
        });
    }
}
