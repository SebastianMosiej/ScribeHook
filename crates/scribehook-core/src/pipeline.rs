//! The durable pipeline worker: transcribe, deliver, archive, with retries and resume.
//!
//! Jobs live in memory (`Worker::jobs`, filled by [`Worker::resume`]). Every transition is
//! built on a copy, saved to `job.json`, and only then applied and announced; a failed save
//! leaves the in-memory job untouched so the job is simply tried again later.

use crate::clock::Clock;
use crate::errors::{ErrorClass, Stage, StageError};
use crate::jobs::store::JobStore;
use crate::jobs::{FailureClass, Job, JobId, JobState};
use crate::payload::build_payload;
use crate::retry::{is_exhausted, next_delay};
use crate::sink::SinkResolver;
use crate::transcribe::{AudioUpload, Transcriber};
use chrono::{DateTime, Utc};
use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::mpsc::UnboundedSender;

/// What the worker tells the UI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkerEvent {
    Delivered {
        id: JobId,
    },
    Retrying {
        id: JobId,
        at: DateTime<Utc>,
    },
    Failed {
        id: JobId,
        class: FailureClass,
    },
    QueueChanged {
        pending: usize,
        failed: usize,
    },
    /// Delivered, but moving it to the archive (or removing it) failed; retried later.
    ArchiveError {
        id: JobId,
    },
}

pub struct WorkerDeps {
    pub store: JobStore,
    pub transcriber: Arc<dyn Transcriber>,
    pub sinks: Arc<dyn SinkResolver>,
    /// Value of the payload's `source` field.
    pub source: String,
    /// `None`: delivered jobs are deleted instead of archived.
    pub archive_root: Option<PathBuf>,
    pub clock: Arc<dyn Clock>,
    pub events: UnboundedSender<WorkerEvent>,
}

pub struct Worker {
    deps: WorkerDeps,
    jobs: Vec<Job>,
}

/// THE job-to-upload mapping.
fn upload_for(store: &JobStore, job: &Job) -> AudioUpload {
    AudioUpload {
        path: store.audio_path(job.id),
        mode: job.upload_mode,
        duration_ms: job.duration_ms,
    }
}

fn is_queued(j: &Job) -> bool {
    matches!(j.state, JobState::Recorded | JobState::Transcribed)
}

/// Leftover of an interrupted directory move: `.<name>.moved` / `.<name>.partial`.
fn is_move_leftover(name: &str) -> bool {
    name.starts_with('.') && (name.ends_with(".moved") || name.ends_with(".partial"))
}

/// Clears everything a failed attempt left behind, so the next stage starts fresh.
fn reset_retry_state(j: &mut Job) {
    j.attempts = 0;
    j.first_failure_at = None;
    j.next_attempt_at = None;
    j.failure = None;
    j.last_error = None;
}

impl Worker {
    pub fn new(deps: WorkerDeps) -> Self {
        Self {
            deps,
            jobs: Vec::new(),
        }
    }

    /// Startup recovery. Returns the number of queued jobs (Recorded + Transcribed).
    pub fn resume(&mut self) -> io::Result<usize> {
        self.sweep_leftovers();
        let loaded = self.deps.store.load_all()?;
        self.jobs.clear();
        for job in loaded {
            match job.state {
                JobState::Recording => self.recover_recording(job),
                JobState::Discarded => self.remove_job_dir(job.id),
                _ => self.jobs.push(job),
            }
        }
        self.retry_archives();
        self.emit_queue_changed();
        Ok(self.jobs.iter().filter(|j| is_queued(j)).count())
    }

    /// Retries archiving (or removing) every `Delivered` job; returns how many are done.
    pub fn retry_archives(&mut self) -> usize {
        let delivered: Vec<Job> = self
            .jobs
            .iter()
            .filter(|j| j.state == JobState::Delivered)
            .cloned()
            .collect();
        delivered
            .iter()
            .filter(|j| self.finish_delivered(j))
            .count()
    }

    /// Processes at most one due job (oldest first) through as many stages as succeed.
    pub async fn run_once(&mut self) -> Option<JobId> {
        let now = self.deps.clock.now();
        let mut job = self
            .jobs
            .iter()
            .filter(|j| is_queued(j) && j.next_attempt_at.is_none_or(|t| t <= now))
            .min_by_key(|j| j.id)
            .cloned()?;
        let id = job.id;

        // A Transcribed job without a transcript cannot be delivered; redo the first stage.
        if job.state == JobState::Recorded || job.transcript.is_none() {
            let upload = upload_for(&self.deps.store, &job);
            match self.deps.transcriber.transcribe(&upload).await {
                Ok(t) => {
                    job.transcript = Some(t);
                    job.state = JobState::Transcribed;
                    reset_retry_state(&mut job);
                    if !self.commit(&job) {
                        return Some(id);
                    }
                    tracing::info!(job = %id, "transcribed");
                }
                Err(e) => {
                    self.fail(job, e);
                    return Some(id);
                }
            }
        }

        let sink = match self.deps.sinks.sink_for(&job.destination_id).await {
            Ok(s) => s,
            Err(e) => {
                self.fail(job, e);
                return Some(id);
            }
        };
        // Only Transcribed jobs reach this point.
        let payload = build_payload(&job, &self.deps.source);
        if let Err(e) = sink.deliver(&payload).await {
            self.fail(job, e);
            return Some(id);
        }

        job.state = JobState::Delivered;
        job.delivered_at = Some(self.deps.clock.now());
        reset_retry_state(&mut job);
        if !self.commit(&job) {
            // Delivered but not recorded: the next attempt re-sends (the idempotency key
            // is the job id).
            return Some(id);
        }
        tracing::info!(job = %id, "delivered");
        self.emit(WorkerEvent::Delivered { id });
        self.finish_delivered(&job);
        self.emit_queue_changed();
        Some(id)
    }

    /// Failed/Config jobs go back into the queue (after a settings fix).
    pub fn requeue_config_failures(&mut self) -> io::Result<usize> {
        Ok(self.requeue(|j| j.failure == Some(FailureClass::Config)))
    }

    /// Manual retry of one failed job, or of every failed job for `None`.
    pub fn retry_failed(&mut self, id: Option<JobId>) -> io::Result<usize> {
        Ok(self.requeue(|j| id.is_none_or(|id| id == j.id)))
    }

    /// When the earliest queued job becomes due; a job with no schedule is due now.
    pub fn next_due_at(&self) -> Option<DateTime<Utc>> {
        let now = self.deps.clock.now();
        self.jobs
            .iter()
            .filter(|j| is_queued(j))
            .map(|j| j.next_attempt_at.unwrap_or(now))
            .min()
    }

    /// THE requeue: every `Failed` job matching `pred` goes back to the first stage that
    /// still has work to do, with a clean retry state.
    fn requeue(&mut self, pred: impl Fn(&Job) -> bool) -> usize {
        let targets: Vec<Job> = self
            .jobs
            .iter()
            .filter(|j| j.state == JobState::Failed && pred(j))
            .cloned()
            .collect();
        let mut n = 0;
        for mut job in targets {
            job.state = if job.transcript.is_none() {
                JobState::Recorded
            } else {
                JobState::Transcribed
            };
            reset_retry_state(&mut job);
            if self.commit(&job) {
                n += 1;
            }
        }
        if n > 0 {
            self.emit_queue_changed();
        }
        n
    }

    /// THE failure path for every stage.
    fn fail(&mut self, mut job: Job, err: StageError) {
        let now = self.deps.clock.now();
        let event = match FailureClass::from_terminal(err.class) {
            Some(class) => {
                job.state = JobState::Failed;
                job.failure = Some(class);
                job.next_attempt_at = None;
                WorkerEvent::Failed { id: job.id, class }
            }
            None => {
                job.attempts += 1;
                let first = *job.first_failure_at.get_or_insert(now);
                if is_exhausted(first, now) {
                    job.state = JobState::Failed;
                    job.failure = Some(FailureClass::Exhausted);
                    job.next_attempt_at = None;
                    WorkerEvent::Failed {
                        id: job.id,
                        class: FailureClass::Exhausted,
                    }
                } else {
                    let delay = chrono::Duration::from_std(next_delay(job.attempts))
                        .unwrap_or_else(|_| chrono::Duration::hours(1));
                    let at = now + delay;
                    job.next_attempt_at = Some(at);
                    WorkerEvent::Retrying { id: job.id, at }
                }
            }
        };
        tracing::warn!(
            job = %job.id,
            stage = ?err.stage,
            class = ?err.class,
            status = ?err.http_status,
            attempts = job.attempts,
            "stage failed"
        );
        job.last_error = Some(err);
        if self.commit(&job) {
            self.emit(event);
            self.emit_queue_changed();
        }
    }

    /// Archives (or removes) a `Delivered` job and drops it from memory on success.
    /// On failure the job stays `Delivered` and `ArchiveError` is emitted.
    fn finish_delivered(&mut self, job: &Job) -> bool {
        let result = match &self.deps.archive_root {
            Some(root) => {
                let payload = build_payload(job, &self.deps.source);
                crate::archive::archive_job(&self.deps.store, job, &payload, root).map(|_| ())
            }
            None => self.deps.store.remove(job.id),
        };
        match result {
            Ok(()) => {
                self.jobs.retain(|j| j.id != job.id);
                true
            }
            Err(e) => {
                tracing::warn!(job = %job.id, kind = ?e.kind(), "archive step failed; job stays delivered");
                self.emit(WorkerEvent::ArchiveError { id: job.id });
                false
            }
        }
    }

    /// Saves `job`, then replaces the in-memory copy. False (nothing changed) on a save error.
    fn commit(&mut self, job: &Job) -> bool {
        if let Err(e) = self.deps.store.save(job) {
            tracing::error!(job = %job.id, kind = ?e.kind(), "could not save job; state unchanged");
            return false;
        }
        match self.jobs.iter_mut().find(|j| j.id == job.id) {
            Some(slot) => *slot = job.clone(),
            None => self.jobs.push(job.clone()),
        }
        true
    }

    fn recover_recording(&mut self, mut job: Job) {
        let outcome = crate::audio::wav::repair_wav(&self.deps.store.audio_path(job.id));
        match outcome {
            Ok(0) => self.remove_job_dir(job.id),
            Err(e) if e.kind() == io::ErrorKind::NotFound => self.remove_job_dir(job.id),
            Ok(ms) => {
                let original = job.clone();
                job.state = JobState::Recorded;
                job.duration_ms = ms;
                if !self.commit(&job) {
                    self.jobs.push(original);
                }
            }
            Err(e) => {
                tracing::warn!(job = %job.id, kind = ?e.kind(), "unreadable recording");
                let original = job.clone();
                job.state = JobState::Failed;
                job.failure = Some(FailureClass::Content);
                job.last_error = Some(StageError::new(
                    Stage::Transcription,
                    ErrorClass::Content,
                    None,
                    "unreadable recording",
                ));
                if !self.commit(&job) {
                    self.jobs.push(original);
                }
            }
        }
    }

    fn remove_job_dir(&self, id: JobId) {
        if let Err(e) = self.deps.store.remove(id) {
            tracing::warn!(job = %id, kind = ?e.kind(), "could not remove job directory");
        }
    }

    /// Deletes `.*.moved` / `.*.partial` leftovers of interrupted moves (dirs and files).
    fn sweep_leftovers(&self) {
        let Ok(rd) = std::fs::read_dir(self.deps.store.root()) else {
            return;
        };
        for entry in rd.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !is_move_leftover(&name) {
                continue;
            }
            let path = entry.path();
            let removed = if path.is_dir() {
                std::fs::remove_dir_all(&path)
            } else {
                std::fs::remove_file(&path)
            };
            if let Err(e) = removed {
                tracing::warn!(entry = %name, kind = ?e.kind(), "could not remove leftover");
            } else {
                tracing::warn!(entry = %name, "removed leftover of an interrupted move");
            }
        }
    }

    fn emit(&self, ev: WorkerEvent) {
        // A closed receiver means the UI is gone; the worker keeps working.
        let _ = self.deps.events.send(ev);
    }

    fn emit_queue_changed(&self) {
        self.emit(WorkerEvent::QueueChanged {
            pending: self.jobs.iter().filter(|j| is_queued(j)).count(),
            failed: self
                .jobs
                .iter()
                .filter(|j| j.state == JobState::Failed)
                .count(),
        });
    }
}
