//! The pipeline host: the [`Worker`] on its own OS thread with a current-thread tokio
//! runtime, driven by [`PipelineCommand`]s. It reports a [`PipelineStatus`] after every
//! change; the controller runtime turns that into the UI snapshot and notifications.
//!
//! Loop: resume once, requeue configuration failures (once each) and report, all before
//! [`PipelineHost::spawn`] returns. Then archive the delivered jobs still waiting and
//! clean the archive (an offline share may hold this thread, never the app's start).
//! Then repeat: apply pending commands; run one due job (commands arriving meanwhile are
//! queued, while `Shutdown` and `Relocate` abort it: its job stays queued on disk and is
//! redone, so a delivery may repeat); clean the archive after a delivery; if nothing was
//! due, sleep until a command, the next due job, the daily archive cleanup, the next
//! quiet retry of notes the archive refused, or at most `max_wait` (so a wall-clock
//! jump, e.g. after sleep, is noticed). A settings save retries those notes at once.

use std::collections::VecDeque;
use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crossbeam_channel::Sender;
use scribehook_core::archive;
use scribehook_core::clock::Clock;
use scribehook_core::jobs::{Job, JobId, JobState};
use scribehook_core::pipeline::{ConfigFix, QueueSummary, Worker, WorkerDeps, WorkerEvent};
use scribehook_core::settings::Settings;
use scribehook_core::transcribe::Transcriber;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use super::join_logged;
use super::snapshot::JobRow;

/// How often the archive limits are applied while the app runs.
pub const ARCHIVE_CLEANUP_EVERY: Duration = Duration::from_secs(24 * 60 * 60);
/// The first quiet retry of a delivered note that could not be archived; each further
/// one waits twice as long, up to [`ARCHIVE_RETRY_MAX`].
pub const ARCHIVE_RETRY_FIRST: Duration = Duration::from_secs(60);
/// The longest wait between two quiet archive retries.
pub const ARCHIVE_RETRY_MAX: Duration = Duration::from_secs(10 * 60);
/// The default cap on one wait.
pub const MAX_WAIT: Duration = Duration::from_secs(60);

/// What the host can be asked to do.
pub enum PipelineCommand {
    /// Admit a freshly recorded (`Recorded`) job.
    Enqueue(Box<Job>),
    /// Manual retry of one failed job, or of every failed job for `None`.
    RetryFailed(Option<JobId>),
    /// Manual delete of one failed job, or of every failed job for `None`. Errors are
    /// logged; the next status shows what is left.
    DeleteFailed(Option<JobId>),
    /// A settings save: the new transcriber (built by the caller, so the API key never
    /// passes through here) and the saved settings, which the queue runs on from now on
    /// (destinations, `source`, archive); the failed jobs `fix` may have fixed are
    /// requeued ([`Worker::requeue_after_fix`]).
    Reconfigure {
        transcriber: Arc<dyn Transcriber>,
        settings: Arc<Settings>,
        fix: ConfigFix,
    },
    /// Move the queue to a new working folder; the caller guarantees no recording is in
    /// progress (the controller thread sends it). The status with the new `store_root` is
    /// sent before the reply.
    Relocate {
        to: PathBuf,
        reply: Sender<io::Result<()>>,
    },
    /// Apply the archive limits now.
    ArchiveCleanup,
    /// Stop: an upload in flight is abandoned (its job stays queued on disk).
    Shutdown,
}

/// The queue as the host sees it, sent after every change.
#[derive(Debug, Clone)]
pub struct PipelineStatus {
    /// Counts for the tray and the status tab.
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
    /// Its `settings` are the queue's (destinations, `source`, archive) until a
    /// [`PipelineCommand::Reconfigure`]; `events` is the sender of
    /// [`events`](Self::events).
    pub worker: WorkerDeps,
    /// The receiver of `worker.events`.
    pub events: UnboundedReceiver<WorkerEvent>,
    /// The longest single wait ([`MAX_WAIT`] in the app).
    pub max_wait: Duration,
}

/// Owner of the host thread. Dropping it shuts the host down and waits for it.
pub struct PipelineHost {
    commands: UnboundedSender<PipelineCommand>,
    thread: Option<JoinHandle<()>>,
}

impl PipelineHost {
    /// Starts the host thread and returns once the queue has been resumed (the core rule:
    /// `resume` runs before any recording starts, so start the recorder side after this).
    /// `on_change` runs on the host thread after every change, the first time before this
    /// returns.
    ///
    /// # Panics
    /// The OS refused to create the thread or the tokio runtime.
    pub fn spawn(deps: HostDeps, on_change: impl Fn(PipelineStatus) + Send + 'static) -> Self {
        let (tx, rx) = unbounded_channel();
        let (ready_tx, ready) = crossbeam_channel::bounded(1);
        let thread = std::thread::Builder::new()
            .name("pipeline".into())
            .spawn(move || {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("pipeline runtime");
                rt.block_on(run(deps, rx, ready_tx, on_change));
            })
            .expect("spawn pipeline thread");
        // An error means the thread died early; the join in `stop` reports it.
        let _ = ready.recv();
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

    /// Stops the host and waits for its thread (dropping it does the same).
    pub fn shutdown(mut self) {
        self.stop();
    }

    fn stop(&mut self) {
        if let Some(t) = self.thread.take() {
            let _ = self.commands.send(PipelineCommand::Shutdown);
            join_logged(t, "pipeline");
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
    clock: Arc<dyn Clock>,
    max_wait: Duration,
    next_cleanup: Instant,
    /// When delivered notes that could not be archived are tried again, and the wait
    /// after that; `None` while no note waits.
    archive_retry: Option<(Instant, Duration)>,
    on_change: F,
}

async fn run(
    deps: HostDeps,
    mut commands: UnboundedReceiver<PipelineCommand>,
    ready: Sender<()>,
    on_change: impl Fn(PipelineStatus),
) {
    let HostDeps {
        worker,
        events,
        max_wait,
    } = deps;
    let clock = worker.clock.clone();
    let mut host = Host {
        worker: Worker::new(worker),
        events,
        clock,
        max_wait,
        next_cleanup: Instant::now() + ARCHIVE_CLEANUP_EVERY,
        archive_retry: None,
        on_change,
    };
    if let Err(e) = host.worker.resume() {
        tracing::error!(kind = ?e.kind(), "could not load the job queue");
    }
    if let Err(e) = host.worker.requeue_config_failures_at_start() {
        tracing::warn!(kind = ?e.kind(), "could not requeue configuration failures");
    }
    host.report();
    let _ = ready.send(());
    // The archive may be a share that is offline: the app's start does not wait for it.
    host.worker.retry_archives(true);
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
        // One due job, a stage at a time. Commands are applied while a stage's network
        // call runs (a long upload must not hold back new notes or a settings fix): they
        // touch only Failed jobs and new ones. Shutdown and Relocate abort it; the job
        // stays queued as last saved.
        if let Some(mut attempt) = host.worker.next_attempt() {
            let aborted = loop {
                let run = attempt.run();
                tokio::pin!(run);
                let outcome = loop {
                    tokio::select! {
                        biased;
                        o = &mut run => break Some(o),
                        c = commands.recv() => match c {
                            None | Some(PipelineCommand::Shutdown) => return,
                            Some(c @ PipelineCommand::Relocate { .. }) => {
                                backlog.push_front(c);
                                break None;
                            }
                            Some(c) => {
                                if !host.apply(c) {
                                    return;
                                }
                            }
                        },
                    }
                };
                let Some(outcome) = outcome else {
                    break true;
                };
                match host.worker.finish_attempt(outcome) {
                    Some(next) => attempt = next,
                    None => break false,
                }
            };
            if !aborted {
                host.after_step();
            }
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
        if host
            .archive_retry
            .is_some_and(|(at, _)| Instant::now() >= at)
        {
            host.retry_archives();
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
                if let Err(e) = self.worker.enqueue(*job) {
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
                settings,
                fix,
            } => {
                self.worker.reconfigure(transcriber, settings);
                if let Err(e) = self.worker.requeue_after_fix(&fix) {
                    tracing::warn!(kind = ?e.kind(), "could not requeue fixed failures");
                }
                // The archive settings may have been fixed: try now, and soon again.
                self.archive_retry = None;
                self.retry_archives();
            }
            PipelineCommand::Relocate { to, reply } => {
                let r = self.worker.relocate(&to);
                if let Err(e) = &r {
                    tracing::warn!(kind = ?e.kind(), "job queue not moved");
                }
                // The new root is reported before anyone acting on the reply can record.
                self.report();
                let _ = reply.send(r);
                return true;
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
        self.plan_archive_retry();
        self.send_status(events);
    }

    /// Until the next due job, the next archive cleanup or retry, or `max_wait`.
    fn wait(&self) -> Duration {
        let now = Instant::now();
        let mut wait = self
            .max_wait
            .min(self.next_cleanup.saturating_duration_since(now));
        if let Some((at, _)) = self.archive_retry {
            wait = wait.min(at.saturating_duration_since(now));
        }
        if let Some(due) = self.worker.next_due_at() {
            let until_due = (due - self.clock.now()).to_std().unwrap_or_default();
            wait = wait.min(until_due);
        }
        wait
    }

    /// Tries the delivered notes that wait for the archive again, quietly (their failure
    /// was told once), and plans the next try with a doubled wait while any is left.
    fn retry_archives(&mut self) {
        self.worker.retry_archives(false);
        self.plan_archive_retry();
    }

    /// Plans a quiet archive retry while a delivered note waits (the first one
    /// [`ARCHIVE_RETRY_FIRST`] after it began to wait, each later one twice as long after
    /// the last, at most [`ARCHIVE_RETRY_MAX`]); none once no note waits.
    fn plan_archive_retry(&mut self) {
        let waiting = self
            .worker
            .jobs()
            .iter()
            .any(|j| j.state == JobState::Delivered);
        let now = Instant::now();
        self.archive_retry = match (waiting, self.archive_retry) {
            (false, _) => None,
            (true, None) => Some((now + ARCHIVE_RETRY_FIRST, ARCHIVE_RETRY_FIRST)),
            // Planned and not yet due: keep it.
            (true, Some((at, wait))) if at > now => Some((at, wait)),
            (true, Some((_, wait))) => {
                let next = (wait * 2).min(ARCHIVE_RETRY_MAX);
                Some((now + next, next))
            }
        };
    }

    fn cleanup_archive(&mut self) {
        self.next_cleanup = Instant::now() + ARCHIVE_CLEANUP_EVERY;
        let a = &self.worker.settings().archive;
        let Some(root) = a.root() else {
            return;
        };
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
        self.plan_archive_retry();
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
