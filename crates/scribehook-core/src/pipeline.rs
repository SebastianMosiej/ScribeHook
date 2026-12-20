//! The durable pipeline worker: transcribe, deliver, archive, with retries and resume.
//!
//! The worker owns the queue. Jobs live in memory (`Worker::jobs`, filled by
//! [`Worker::resume`] and [`Worker::enqueue`]) and memory is authoritative within a
//! session: every transition is saved to `job.json` and then applied in memory whether
//! or not the save succeeded, and events are sent after that. A failed save keeps the new
//! state, marks the job dirty and saves it again at the start of the next
//! [`Worker::run_once`]; the retry schedule is always set in memory, so a failing disk
//! never makes the worker spin and the
//! transcript is never fetched twice in one session. After a crash with a lagging disk a
//! stage may be redone once, so delivery is at-least-once (the webhook's `Idempotency-Key`
//! is the job id).

use crate::archive::archive_job;
use crate::audio::wav::{WAV_HEADER_LEN, repair_wav};
use crate::clock::Clock;
use crate::destination::DestinationId;
use crate::errors::{Stage, StageError, UNREPAIRABLE_RECORDING};
use crate::fs_move::sweep_leftovers;
use crate::jobs::store::JobStore;
use crate::jobs::{FailureClass, Job, JobId, JobState, PartsSent, Transcript};
use crate::payload::{Payload, build_payload};
use crate::retry::{GIVE_UP_LATE_FAILURES, TAIL, is_exhausted, next_delay};
use crate::settings::Settings;
use crate::sink::SinkResolver;
use crate::transcribe::{AudioUpload, Transcriber};
use chrono::{DateTime, Utc};
use std::collections::HashSet;
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc::UnboundedSender;

/// What the worker tells the UI. Sent after the transition is applied in memory (normally
/// also saved; see the guarantees on [`Worker`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkerEvent {
    /// The webhook accepted the note.
    Delivered { id: JobId },
    /// A retryable failure; the job will be tried again at `at`.
    Retrying { id: JobId, at: DateTime<Utc> },
    /// The job moved to `Failed` and waits for the user (or a settings fix for `Config`).
    Failed { id: JobId, class: FailureClass },
    /// The queue changed: `pending` is the number of Recorded + Transcribed jobs, `failed`
    /// the number of Failed jobs.
    QueueChanged { pending: usize, failed: usize },
    /// The note was delivered, but archiving (or removing) the job failed. The job stays
    /// `Delivered` and is retried by [`Worker::retry_archives`].
    ArchiveError { id: JobId },
}

/// What a settings save changed that a `Failed/Config` job may have waited for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConfigFix {
    /// The transcription settings or the API key changed: jobs that failed at
    /// transcription may now succeed.
    pub transcription: bool,
    /// Destinations that are new or whose entry, URL or secret changed: their jobs that
    /// failed at delivery may now succeed.
    pub destinations: Vec<DestinationId>,
}

/// Why failed jobs go back into the queue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Requeue {
    /// The user asked (Retry): the failure is forgotten, the reminder starts over.
    Manual,
    /// A settings save may have fixed the cause.
    SettingsFix,
    /// An app start: the settings may have been fixed while the app was closed.
    Start,
}

/// Counts of the queue for the UI (tray, Status tab).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct QueueSummary {
    /// Recorded + Transcribed jobs (including those waiting for a retry).
    pub pending: usize,
    /// Failed jobs.
    pub failed: usize,
    /// Pending jobs with a retry scheduled after a failure.
    pub retrying: usize,
    /// The earliest `first_failure_at` among Failed jobs (drives the reminder).
    pub oldest_failed_at: Option<DateTime<Utc>>,
    /// Job directories whose `job.json` could not be read at the start: notes left on
    /// disk that the queue does not hold.
    pub unreadable: usize,
}

/// Everything the worker needs from the outside.
pub struct WorkerDeps {
    /// Job storage; the worker is its only writer of job state.
    pub store: JobStore,
    /// Speech-to-text backend; replaceable with [`Worker::reconfigure`].
    pub transcriber: Arc<dyn Transcriber>,
    /// Resolves each job's own destination.
    pub sinks: Arc<dyn SinkResolver>,
    /// The settings in force: the destinations, the payload's `source` and the archive
    /// (off: delivered jobs are deleted). Replaced with [`Worker::reconfigure`].
    pub settings: Arc<Settings>,
    /// Time source for retry scheduling.
    pub clock: Arc<dyn Clock>,
    /// Receiver of [`WorkerEvent`]s; a closed receiver is ignored.
    pub events: UnboundedSender<WorkerEvent>,
}

/// One stage of one job, detached from the worker so that its owner can apply commands
/// while the network call runs. Take it from [`Worker::next_attempt`], [`run`](Self::run)
/// it and hand the outcome to [`Worker::finish_attempt`]. Dropping it leaves the job
/// queued as last saved.
pub struct Attempt {
    job: Job,
    work: Work,
}

/// The network call an [`Attempt`] makes, with what it needs.
enum Work {
    Transcribe {
        transcriber: Arc<dyn Transcriber>,
        upload: AudioUpload,
    },
    Deliver {
        sinks: Arc<dyn SinkResolver>,
        settings: Arc<Settings>,
        payload: Payload,
    },
}

/// What an [`Attempt`] came back with.
pub struct AttemptOutcome {
    job: Job,
    result: Result<StageDone, StageError>,
}

/// What a stage achieved.
enum StageDone {
    Transcribed(Transcript),
    Delivered,
}

impl Attempt {
    /// The job this attempt works on.
    pub fn job_id(&self) -> JobId {
        self.job.id
    }

    /// Runs the stage's network call; touches no job state.
    pub async fn run(mut self) -> AttemptOutcome {
        let result = match self.work {
            Work::Transcribe {
                transcriber,
                upload,
            } => transcriber
                .transcribe(&upload)
                .await
                .map(StageDone::Transcribed),
            Work::Deliver {
                sinks,
                settings,
                payload,
            } => match sinks.sink_for(&settings, &self.job.destination_id).await {
                Ok(sink) => sink
                    .deliver_from(&payload, &mut self.job.delivered_parts)
                    .await
                    .map(|()| StageDone::Delivered),
                Err(e) => Err(e),
            },
        };
        AttemptOutcome {
            job: self.job,
            result,
        }
    }
}

/// The durable queue processor: one job at a time, oldest first.
///
/// # Driving the worker
/// Call [`resume`](Self::resume) once at startup, before any recording starts. Then loop
/// [`run_once`](Self::run_once) until it returns `None`, and sleep until
/// [`next_due_at`](Self::next_due_at) or until something wakes you: [`enqueue`](Self::enqueue)
/// of a new recording, a settings save ([`reconfigure`](Self::reconfigure) +
/// [`requeue_after_fix`](Self::requeue_after_fix)) or a manual
/// [`retry_failed`](Self::retry_failed). `None` from `next_due_at` means the worker is idle.
///
/// # Guarantees
/// - A transition is saved to `job.json` before its event is sent, within the
///   memory-authoritative rule described in the module docs.
/// - Retrying a delivery never calls the transcriber again.
/// - Delivery is at-least-once.
/// - An [`WorkerEvent::ArchiveError`] keeps the job `Delivered` (never re-sent);
///   [`retry_archives`](Self::retry_archives) is idempotent.
pub struct Worker {
    deps: WorkerDeps,
    jobs: Vec<Job>,
    /// Jobs whose latest state could not be saved yet.
    dirty: HashSet<JobId>,
    /// Job directories the start could not read (see [`QueueSummary::unreadable`]).
    unreadable: usize,
}

/// The upload description of a job's audio.
fn upload_for(store: &JobStore, job: &Job) -> AudioUpload {
    AudioUpload {
        path: store.audio_path(job.id),
        sample_rate: job.sample_rate,
        duration_ms: job.duration_ms,
    }
}

fn is_queued(j: &Job) -> bool {
    matches!(j.state, JobState::Recorded | JobState::Transcribed)
}

fn after(now: DateTime<Utc>, d: Duration) -> DateTime<Utc> {
    chrono::Duration::from_std(d)
        .ok()
        .and_then(|c| now.checked_add_signed(c))
        .unwrap_or(now)
}

/// When a queued job is due. No schedule, or one further out than the longest backoff
/// (the clock was corrected backwards), means due now.
fn due_at(j: &Job, now: DateTime<Utc>) -> DateTime<Utc> {
    match j.next_attempt_at {
        Some(t) if t <= after(now, TAIL) => t,
        _ => now,
    }
}

/// A stage succeeded: the attempt counters and the give-up window restart; the next
/// stage gets its own 24 h. `first_failure_at` is kept for the Failed reminder.
fn finish_stage(j: &mut Job) {
    j.attempts = 0;
    j.stage_failed_at = None;
    j.late_failures = 0;
    j.next_attempt_at = None;
    j.failure = None;
    j.last_error = None;
    // A new failure of the next stage may be requeued by a start again.
    j.requeued_at_start = false;
}

/// The stage a failed job stopped at; without a recorded error, the one it had reached.
fn failed_stage(j: &Job) -> Stage {
    match &j.last_error {
        Some(e) => e.stage,
        None if j.transcript.is_some() => Stage::Delivery,
        None => Stage::Transcription,
    }
}

/// A `Failed/Config` job of a destination among `destinations` (one deleted can only fail
/// again) that a fix may help. Not one the webhook answered with a redirect: it may have
/// run the note already (a Google Apps Script web app redirects after it has), so only
/// a manual Retry sends it again.
fn is_config_failure_of(j: &Job, destinations: &[DestinationId]) -> bool {
    let redirected = j.last_error.as_ref().is_some_and(StageError::is_redirect);
    j.failure == Some(FailureClass::Config)
        && !redirected
        && destinations.contains(&j.destination_id)
}

/// Classifies `err` and applies it to `job`: a retry schedule, `Failed/Exhausted` or a
/// terminal `Failed/<class>`. Returns the event to announce.
///
/// Every failure stamps `first_failure_at` if it is unset, terminal ones included: the
/// stamp drives the Failed reminder (`retention::overdue_failed`). The give-up counts
/// from the stage's own first failure (`stage_failed_at`) and needs
/// `GIVE_UP_LATE_FAILURES` failures past its window.
fn apply_failure(
    job: &mut Job,
    err: StageError,
    now: DateTime<Utc>,
    give_up_after: Duration,
) -> WorkerEvent {
    let id = job.id;
    job.first_failure_at.get_or_insert(now);
    let stage_first = *job.stage_failed_at.get_or_insert(now);
    let event = match FailureClass::from_terminal(err.class) {
        Some(class) => {
            job.state = JobState::Failed;
            job.failure = Some(class);
            job.next_attempt_at = None;
            WorkerEvent::Failed { id, class }
        }
        None => {
            job.attempts += 1;
            if is_exhausted(stage_first, now, give_up_after) {
                job.late_failures += 1;
            }
            if job.late_failures >= GIVE_UP_LATE_FAILURES {
                job.state = JobState::Failed;
                job.failure = Some(FailureClass::Exhausted);
                job.next_attempt_at = None;
                WorkerEvent::Failed {
                    id,
                    class: FailureClass::Exhausted,
                }
            } else {
                // A server that asked for a longer wait gets it.
                let wait = next_delay(job.attempts).max(err.retry_after().unwrap_or_default());
                let at = after(now, wait);
                job.next_attempt_at = Some(at);
                WorkerEvent::Retrying { id, at }
            }
        }
    };
    tracing::warn!(
        job = %id,
        stage = ?err.stage,
        class = ?err.class,
        status = ?err.http_status,
        attempts = job.attempts,
        "stage failed"
    );
    job.last_error = Some(err);
    event
}

impl Worker {
    /// A worker with an empty queue; call [`resume`](Self::resume) next.
    pub fn new(deps: WorkerDeps) -> Self {
        Self {
            deps,
            jobs: Vec::new(),
            dirty: HashSet::new(),
            unreadable: 0,
        }
    }

    /// The jobs the worker currently holds, oldest first.
    pub fn jobs(&self) -> &[Job] {
        &self.jobs
    }

    /// The queue counts; the one place that counts job states.
    pub fn summary(&self) -> QueueSummary {
        let mut s = QueueSummary {
            unreadable: self.unreadable,
            ..QueueSummary::default()
        };
        for j in &self.jobs {
            if is_queued(j) {
                s.pending += 1;
                if j.next_attempt_at.is_some() {
                    s.retrying += 1;
                }
            } else if j.state == JobState::Failed {
                s.failed += 1;
                if let Some(t) = j.first_failure_at {
                    s.oldest_failed_at = Some(s.oldest_failed_at.map_or(t, |o| o.min(t)));
                }
            }
        }
        s
    }

    /// The directory that holds the job directories.
    pub fn store_root(&self) -> &Path {
        self.deps.store.root()
    }

    /// Manual "Delete" (spec §6.2a): removes one Failed job, or every Failed job for
    /// `None`, with its audio (no Recycle Bin). Other states are never touched; an id that
    /// is not Failed counts 0. Returns how many were removed.
    ///
    /// # Errors
    /// The first removal error, after every target was attempted; a job whose directory
    /// could not be removed stays in the queue as it was.
    pub fn delete_failed(&mut self, id: Option<JobId>) -> io::Result<usize> {
        let targets: Vec<JobId> = self
            .jobs
            .iter()
            .filter(|j| j.state == JobState::Failed && id.is_none_or(|id| id == j.id))
            .map(|j| j.id)
            .collect();
        let mut removed = 0;
        let mut first_err = None;
        for id in targets {
            match self.deps.store.remove(id) {
                Ok(()) => {
                    self.jobs.retain(|j| j.id != id);
                    self.dirty.remove(&id);
                    removed += 1;
                    tracing::info!(job = %id, "failed job deleted by the user");
                }
                Err(e) => {
                    tracing::warn!(job = %id, kind = ?e.kind(), "could not delete failed job");
                    first_err.get_or_insert(e);
                }
            }
        }
        if removed > 0 {
            self.emit_queue_changed();
        }
        first_err.map_or(Ok(removed), Err)
    }

    /// Moves the whole queue (every job directory, Failed included) to `to` and continues
    /// there (spec §6.8a, "the queue is moved only when idle"). Unsaved job state is
    /// saved first. The worker is idle between its calls, because its owner serialises
    /// them. The caller must make sure that no recording is being written into the old
    /// root, and must point any other `JobStore` it uses for new recordings at
    /// [`store_root`](Self::store_root) afterwards.
    ///
    /// # Errors
    /// The move failed; the jobs already moved were moved back (see
    /// [`JobStore::relocate`] for the rare partial rollback) and the worker keeps the old
    /// root.
    pub fn relocate(&mut self, to: &Path) -> io::Result<()> {
        self.flush_dirty();
        self.deps.store.relocate(to)?;
        tracing::info!("job queue moved to a new working folder");
        Ok(())
    }

    /// Replaces the transcriber and the settings after a settings save. Call before
    /// [`requeue_after_fix`](Self::requeue_after_fix).
    pub fn reconfigure(&mut self, transcriber: Arc<dyn Transcriber>, settings: Arc<Settings>) {
        self.deps.transcriber = transcriber;
        self.deps.settings = settings;
    }

    /// The settings in force.
    pub fn settings(&self) -> &Arc<Settings> {
        &self.deps.settings
    }

    /// Startup recovery; call once, before any recording starts. Returns the number of
    /// queued jobs (Recorded + Transcribed). Delivered jobs still waiting for the archive
    /// are left to [`Worker::retry_archives`].
    pub fn resume(&mut self) -> io::Result<usize> {
        sweep_leftovers(self.deps.store.root());
        let (loaded, unreadable) = self.deps.store.load_all_counted()?;
        self.unreadable = unreadable;
        self.jobs.clear();
        self.dirty.clear();
        for job in loaded {
            match job.state {
                JobState::Recording => self.recover_recording(job),
                JobState::Discarded => self.remove_job_dir(job.id),
                _ => self.jobs.push(job),
            }
        }
        self.emit_queue_changed();
        Ok(self.queued_count())
    }

    /// Admits a freshly recorded job. The caller created the job directory (with its own
    /// `JobStore` on the same root) and hands over the `Recorded` job.
    ///
    /// # Errors
    /// `InvalidInput` unless the job is `Recorded` and its id is not already known.
    pub fn enqueue(&mut self, job: Job) -> io::Result<()> {
        if job.state != JobState::Recorded || self.jobs.iter().any(|j| j.id == job.id) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "only a new Recorded job can be enqueued",
            ));
        }
        self.commit(job);
        self.emit_queue_changed();
        Ok(())
    }

    /// Retries archiving (or removing, without an archive root) every `Delivered` job;
    /// returns how many are done. Idempotent. With `announce`, each job that still fails
    /// sends [`WorkerEvent::ArchiveError`]; a quiet retry (on a timer) does not repeat it.
    pub fn retry_archives(&mut self, announce: bool) -> usize {
        self.flush_dirty();
        let delivered: Vec<Job> = self
            .jobs
            .iter()
            .filter(|j| j.state == JobState::Delivered)
            .cloned()
            .collect();
        let mut done = 0;
        for job in &delivered {
            if self.finish_delivered(job, announce) {
                done += 1;
            }
        }
        done
    }

    /// Processes at most one due job (oldest first) through as many stages as succeed.
    ///
    /// Returns `Some(id)` when a due job was attempted, whatever the outcome (delivered,
    /// retry scheduled, or `Failed`), and `None` when nothing is due. The same job is never
    /// returned again immediately, because every failure schedules or terminates it.
    pub async fn run_once(&mut self) -> Option<JobId> {
        let mut attempt = self.next_attempt()?;
        let id = attempt.job_id();
        loop {
            let outcome = attempt.run().await;
            match self.finish_attempt(outcome) {
                Some(next) => attempt = next,
                None => return Some(id),
            }
        }
    }

    /// The first stage of the oldest due job, or `None` when nothing is due. The worker
    /// may take commands while it runs: they touch only Failed jobs and new ones, never
    /// a queued job.
    pub fn next_attempt(&mut self) -> Option<Attempt> {
        self.flush_dirty();
        let now = self.deps.clock.now();
        let job = self
            .jobs
            .iter()
            .filter(|j| is_queued(j) && due_at(j, now) <= now)
            .min_by_key(|j| j.id)
            .cloned()?;
        Some(self.attempt(job))
    }

    /// The stage `job` is at. A Transcribed job without a transcript cannot be delivered,
    /// so it redoes the first stage.
    fn attempt(&self, job: Job) -> Attempt {
        let work = match &job.transcript {
            Some(_) if job.state == JobState::Transcribed => Work::Deliver {
                sinks: self.deps.sinks.clone(),
                settings: self.deps.settings.clone(),
                payload: build_payload(&job, &self.deps.settings.source),
            },
            _ => Work::Transcribe {
                transcriber: self.deps.transcriber.clone(),
                upload: upload_for(&self.deps.store, &job),
            },
        };
        Attempt { job, work }
    }

    /// Saves what an attempt achieved. A transcription that succeeded returns the job's
    /// delivery, to run next.
    pub fn finish_attempt(&mut self, outcome: AttemptOutcome) -> Option<Attempt> {
        let AttemptOutcome { mut job, result } = outcome;
        if !self.jobs.iter().any(|j| j.id == job.id && is_queued(j)) {
            // Gone or no longer queued meanwhile (nothing does that today): the
            // worker's own state wins.
            tracing::debug!(job = %job.id, "attempt outcome for a job no longer queued");
            return None;
        }
        match result {
            Err(e) => {
                self.fail(job, e);
                None
            }
            Ok(StageDone::Transcribed(t)) => {
                job.transcript = Some(t);
                job.delivered_parts = PartsSent::default();
                job.state = JobState::Transcribed;
                finish_stage(&mut job);
                self.commit(job.clone());
                tracing::info!(job = %job.id, "transcribed");
                Some(self.attempt(job))
            }
            Ok(StageDone::Delivered) => {
                job.state = JobState::Delivered;
                job.delivered_at = Some(self.deps.clock.now());
                finish_stage(&mut job);
                self.commit(job.clone());
                tracing::info!(job = %job.id, "delivered");
                self.emit(WorkerEvent::Delivered { id: job.id });
                self.finish_delivered(&job, true);
                self.emit_queue_changed();
                None
            }
        }
    }

    /// After a settings save, the failed jobs `fix` may have fixed go back into the queue:
    /// `Config` failures at transcription when it changed and at delivery when their
    /// destination changed, and when the transcription changed, the jobs its service
    /// rejected (an HTTP 4xx, such as for a wrong language code). A save that changed
    /// neither (a theme) requeues nothing. Returns the count.
    pub fn requeue_after_fix(&mut self, fix: &ConfigFix) -> io::Result<usize> {
        let destinations = self.destination_ids();
        let config = self.requeue(Requeue::SettingsFix, |j| {
            is_config_failure_of(j, &destinations)
                && match failed_stage(j) {
                    // A destination added back (it was deleted) helps either stage.
                    Stage::Transcription => {
                        fix.transcription || fix.destinations.contains(&j.destination_id)
                    }
                    Stage::Delivery => fix.destinations.contains(&j.destination_id),
                }
        });
        let rejected = if fix.transcription {
            self.requeue(Requeue::SettingsFix, |j| {
                j.failure == Some(FailureClass::Content)
                    && j.last_error.as_ref().is_some_and(|e| {
                        e.stage == Stage::Transcription
                            && e.http_status.is_some_and(|s| (400..500).contains(&s))
                    })
            })
        } else {
            0
        };
        Ok(config + rejected)
    }

    /// At an app start, each `Failed/Config` failure goes back into the queue once (the
    /// settings may have been fixed while the app was closed), not again at later starts.
    /// Returns the count.
    pub fn requeue_config_failures_at_start(&mut self) -> io::Result<usize> {
        let destinations = self.destination_ids();
        Ok(self.requeue(Requeue::Start, |j| {
            !j.requeued_at_start && is_config_failure_of(j, &destinations)
        }))
    }

    /// Manual retry of one failed job, or of every failed job for `None`. The count
    /// includes jobs whose new state could not be saved yet.
    pub fn retry_failed(&mut self, id: Option<JobId>) -> io::Result<usize> {
        Ok(self.requeue(Requeue::Manual, |j| id.is_none_or(|id| id == j.id)))
    }

    /// The destinations the settings in force hold.
    fn destination_ids(&self) -> Vec<DestinationId> {
        self.deps
            .settings
            .destinations
            .iter()
            .map(|d| d.id.clone())
            .collect()
    }

    /// When the earliest queued job becomes due; a job with no schedule is due now.
    /// `None` means nothing is queued.
    pub fn next_due_at(&self) -> Option<DateTime<Utc>> {
        let now = self.deps.clock.now();
        self.jobs
            .iter()
            .filter(|j| is_queued(j))
            .map(|j| due_at(j, now))
            .min()
    }

    /// Every `Failed` job matching `pred` goes back to the first stage that still has
    /// work to do, with a clean retry state. Only a manual Retry forgets when the job
    /// first failed: an automatic requeue keeps the Failed reminder counting.
    fn requeue(&mut self, why: Requeue, pred: impl Fn(&Job) -> bool) -> usize {
        let targets: Vec<Job> = self
            .jobs
            .iter()
            .filter(|j| j.state == JobState::Failed && pred(j))
            .cloned()
            .collect();
        let n = targets.len();
        for mut job in targets {
            job.state = if job.transcript.is_none() {
                JobState::Recorded
            } else {
                JobState::Transcribed
            };
            finish_stage(&mut job);
            // The destination may have changed since: the note goes there whole.
            job.delivered_parts = PartsSent::default();
            job.requeued_at_start = why == Requeue::Start;
            if why == Requeue::Manual {
                job.first_failure_at = None;
            }
            self.commit(job);
        }
        if n > 0 {
            self.emit_queue_changed();
        }
        n
    }

    /// The failure path of every stage.
    fn fail(&mut self, mut job: Job, err: StageError) {
        let event = apply_failure(
            &mut job,
            err,
            self.deps.clock.now(),
            self.deps.settings.give_up_after(),
        );
        self.commit(job);
        self.emit(event);
        self.emit_queue_changed();
    }

    /// Archives (or removes) a `Delivered` job and drops it from memory on success.
    /// On failure the job stays `Delivered`, and `ArchiveError` is emitted if `announce`.
    fn finish_delivered(&mut self, job: &Job, announce: bool) -> bool {
        let result = match self.deps.settings.archive.root() {
            Some(root) => {
                let payload = build_payload(job, &self.deps.settings.source);
                archive_job(&self.deps.store, job, &payload, &root).map(|_| ())
            }
            None => self.deps.store.remove(job.id),
        };
        match result {
            Ok(()) => {
                self.jobs.retain(|j| j.id != job.id);
                self.dirty.remove(&job.id);
                true
            }
            Err(e) => {
                tracing::warn!(job = %job.id, kind = ?e.kind(), "archive step failed; job stays delivered");
                if announce {
                    self.emit(WorkerEvent::ArchiveError { id: job.id });
                }
                false
            }
        }
    }

    /// Saves `job`, then applies it in memory whether or not the save succeeded. A failed
    /// save keeps the new state and marks the job dirty.
    fn commit(&mut self, job: Job) {
        let id = job.id;
        let saved = self.deps.store.save(&job);
        match self.jobs.iter_mut().find(|j| j.id == id) {
            Some(slot) => *slot = job,
            None => self.jobs.push(job),
        }
        match saved {
            Ok(()) => {
                self.dirty.remove(&id);
            }
            Err(e) => {
                tracing::warn!(job = %id, kind = ?e.kind(), "could not save job; will retry");
                self.dirty.insert(id);
            }
        }
    }

    /// Best-effort save of every job whose last save failed.
    fn flush_dirty(&mut self) {
        let ids: Vec<JobId> = self.dirty.iter().copied().collect();
        for id in ids {
            match self.jobs.iter().find(|j| j.id == id) {
                Some(job) if self.deps.store.save(job).is_err() => {}
                _ => {
                    self.dirty.remove(&id);
                }
            }
        }
    }

    /// A crashed recording: kept as `Recorded` when it holds audio, removed when the audio
    /// is missing, empty or shorter than a WAV header, `Failed/Content` when unreadable.
    fn recover_recording(&mut self, mut job: Job) {
        let audio = self.deps.store.audio_path(job.id);
        let no_audio = std::fs::metadata(&audio).is_ok_and(|m| m.len() < WAV_HEADER_LEN);
        let repaired = if no_audio { Ok(0) } else { repair_wav(&audio) };
        match repaired {
            Ok(0) => self.remove_job_dir(job.id),
            Err(e) if e.kind() == io::ErrorKind::NotFound => self.remove_job_dir(job.id),
            Ok(ms) => {
                job.state = JobState::Recorded;
                job.duration_ms = ms;
                self.commit(job);
            }
            Err(_) => {
                let err = StageError::new(
                    Stage::Transcription,
                    UNREPAIRABLE_RECORDING,
                    None,
                    "unreadable recording",
                );
                apply_failure(
                    &mut job,
                    err,
                    self.deps.clock.now(),
                    self.deps.settings.give_up_after(),
                );
                self.commit(job);
            }
        }
    }

    fn remove_job_dir(&self, id: JobId) {
        if let Err(e) = self.deps.store.remove(id) {
            tracing::warn!(job = %id, kind = ?e.kind(), "could not remove job directory");
        }
    }

    fn queued_count(&self) -> usize {
        self.summary().pending
    }

    fn emit(&self, ev: WorkerEvent) {
        // A closed receiver means the UI is gone; the worker keeps working.
        let _ = self.deps.events.send(ev);
    }

    fn emit_queue_changed(&self) {
        let s = self.summary();
        self.emit(WorkerEvent::QueueChanged {
            pending: s.pending,
            failed: s.failed,
        });
    }
}
