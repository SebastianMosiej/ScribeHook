//! On-disk job store: `<root>\<id>\{job.json, audio.wav}`.

use super::{AUDIO_FILE, JOB_FILE, Job, JobId, JobState};
use crate::destination::DestinationId;
use crate::fs_atomic::write_atomic;
use crate::fs_move::{move_dir, retire_source};
use crate::settings::Quality;
use chrono::{DateTime, FixedOffset, Utc};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use uuid::{ContextV7, Timestamp, Uuid};

/// Process-wide v7 context: ids are monotonic even within one millisecond.
static V7_CONTEXT: Mutex<ContextV7> = Mutex::new(ContextV7::new());

fn new_job_id(now: DateTime<Utc>) -> JobId {
    let secs = u64::try_from(now.timestamp()).unwrap_or(0);
    let ctx = V7_CONTEXT.lock().unwrap_or_else(|e| e.into_inner());
    Uuid::new_v7(Timestamp::from_unix(
        &*ctx,
        secs,
        now.timestamp_subsec_nanos(),
    ))
}

/// The lock file in a working folder: held open, unshared, by the one process that uses
/// the folder. Hidden, as the folder may be one of the user's own.
pub const LOCK_FILE: &str = ".scribehook.lock";

/// The working folder is used by another ScribeHook process (another Windows account,
/// or the dev tool): two would send the same notes, and one would "recover" the other's
/// recording in progress.
#[derive(Debug)]
pub struct WorkDirInUse;

impl std::fmt::Display for WorkDirInUse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the working folder is used by another ScribeHook process")
    }
}

impl std::error::Error for WorkDirInUse {}

/// `e` says that the working folder is used by another process ([`WorkDirInUse`]).
pub fn is_work_dir_in_use(e: &io::Error) -> bool {
    e.get_ref().is_some_and(|inner| inner.is::<WorkDirInUse>())
}

/// [`LOCK_FILE`] held open while this lives; closed and removed (when nobody else has
/// it open) when dropped.
#[derive(Debug)]
struct WorkDirLock {
    file: Option<std::fs::File>,
    path: PathBuf,
}

impl WorkDirLock {
    /// Takes the lock of `root`, or [`WorkDirInUse`] when another process holds it. A
    /// lock file left by a process that ended is free. A refusal is tried again for a
    /// moment first: a virus scanner or a sync client may hold the file briefly, and a
    /// file another process is just removing refuses access until it is gone.
    fn acquire(root: &Path) -> io::Result<Self> {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
        const ERROR_ACCESS_DENIED: i32 = 5;
        const ERROR_SHARING_VIOLATION: i32 = 32;
        const TRIES: u32 = 5;
        const PAUSE: std::time::Duration = std::time::Duration::from_millis(100);
        let path = root.join(LOCK_FILE);
        let mut tries = 0;
        loop {
            let file = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .share_mode(0)
                .attributes(FILE_ATTRIBUTE_HIDDEN)
                .open(&path);
            let e = match file {
                Ok(file) => {
                    return Ok(Self {
                        file: Some(file),
                        path,
                    });
                }
                Err(e) => e,
            };
            let code = e.raw_os_error();
            tries += 1;
            let again = matches!(code, Some(ERROR_ACCESS_DENIED | ERROR_SHARING_VIOLATION));
            if !again || tries == TRIES {
                return Err(if code == Some(ERROR_SHARING_VIOLATION) {
                    io::Error::other(WorkDirInUse)
                } else {
                    e
                });
            }
            std::thread::sleep(PAUSE);
        }
    }
}

impl Drop for WorkDirLock {
    fn drop(&mut self) {
        drop(self.file.take());
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Root convention: `root` is the directory that directly holds the `<id>\` dirs, so
/// callers pass `paths::default_work_dir()` and do not append "jobs".
#[derive(Debug)]
pub struct JobStore {
    root: PathBuf,
    /// Held by the store opened with [`JobStore::open_locked`]; it stays on the folder
    /// it was opened on (a [`relocate`](Self::relocate) does not move it).
    lock: Option<WorkDirLock>,
}

impl JobStore {
    /// `root` is the directory that directly contains the job directories.
    pub fn open(root: &Path) -> io::Result<Self> {
        std::fs::create_dir_all(root)?;
        Ok(Self {
            root: root.to_owned(),
            lock: None,
        })
    }

    /// Like [`open`](Self::open), and holds the folder's lock for as long as the store
    /// lives: one store of each process that uses the folder opens it so.
    ///
    /// # Errors
    /// [`WorkDirInUse`] (see [`is_work_dir_in_use`]) when another process holds it.
    pub fn open_locked(root: &Path) -> io::Result<Self> {
        let mut store = Self::open(root)?;
        store.lock = Some(WorkDirLock::acquire(root)?);
        Ok(store)
    }

    /// Creates `<root>\<id>\` (state `Recording`) and saves `job.json` before returning.
    pub fn create(
        &self,
        now: DateTime<Utc>,
        local: DateTime<FixedOffset>,
        q: Quality,
        device_name: &str,
        destination: &DestinationId,
    ) -> io::Result<Job> {
        let id = new_job_id(now);
        std::fs::create_dir_all(self.job_dir(id))?;
        let job = Job {
            id,
            state: JobState::Recording,
            created_at: now,
            recorded_at_local: local,
            duration_ms: 0,
            sample_rate: q.sample_rate(),
            device_name: device_name.to_owned(),
            attempts: 0,
            first_failure_at: None,
            stage_failed_at: None,
            late_failures: 0,
            next_attempt_at: None,
            failure: None,
            last_error: None,
            transcript: None,
            delivered_at: None,
            delivered_parts: Default::default(),
            requeued_at_start: false,
            destination_id: destination.clone(),
        };
        if let Err(e) = self.save(&job) {
            let _ = std::fs::remove_dir(self.job_dir(id));
            return Err(e);
        }
        Ok(job)
    }

    /// The directory that directly holds the job directories.
    pub fn root(&self) -> &Path {
        &self.root
    }

    fn job_file(&self, id: JobId) -> PathBuf {
        self.job_dir(id).join(JOB_FILE)
    }

    /// `<root>\<id>`.
    pub fn job_dir(&self, id: JobId) -> PathBuf {
        self.root.join(id.to_string())
    }

    /// `<root>\<id>\audio.wav`.
    pub fn audio_path(&self, id: JobId) -> PathBuf {
        self.job_dir(id).join(AUDIO_FILE)
    }

    /// Writes `job.json` atomically and durably.
    pub fn save(&self, j: &Job) -> io::Result<()> {
        let json = serde_json::to_vec_pretty(j).map_err(io::Error::other)?;
        write_atomic(&self.job_file(j.id), &json)
    }

    /// All readable jobs sorted by id. Anything else is skipped, logged and left on disk.
    pub fn load_all(&self) -> io::Result<Vec<Job>> {
        self.load_all_counted().map(|(jobs, _)| jobs)
    }

    /// Like [`load_all`](Self::load_all), with the number of job directories skipped
    /// (their `job.json` missing, unreadable or not understood): notes on disk that the
    /// queue does not show.
    pub fn load_all_counted(&self) -> io::Result<(Vec<Job>, usize)> {
        let mut jobs = Vec::new();
        let mut skipped = 0;
        for (id, dir) in job_dirs(&self.root)? {
            let name = dir_name(&dir);
            let bytes = match std::fs::read(self.job_file(id)) {
                Ok(b) => b,
                Err(e) => {
                    tracing::warn!(dir = %name, kind = ?e.kind(), "skipping job dir without readable job.json");
                    skipped += 1;
                    continue;
                }
            };
            match serde_json::from_slice::<Job>(&bytes) {
                Ok(job) if job.id == id => jobs.push(job),
                Ok(_) => {
                    tracing::warn!(dir = %name, "skipping job dir whose job.json id differs");
                    skipped += 1;
                }
                Err(e) => {
                    tracing::warn!(dir = %name, kind = ?e.classify(), "skipping unparsable job.json");
                    skipped += 1;
                }
            }
        }
        jobs.sort_by_key(|j| j.id);
        Ok((jobs, skipped))
    }

    /// Deletes the whole job directory (not via the Recycle Bin). Idempotent.
    ///
    /// The directory is first renamed aside atomically, then deleted, so a crash or a
    /// failed delete never leaves a half-deleted job dir (for example audio without
    /// `job.json`, which `load_all` would skip forever). A leftover aside dir is removed by
    /// the worker's startup sweep. An error means the job dir is still intact.
    pub fn remove(&self, id: JobId) -> io::Result<()> {
        match retire_source(&self.job_dir(id)) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            other => other,
        }
    }

    /// Moves every job directory to `to`; the caller guarantees the store is idle.
    /// The root switches only after all jobs moved; on failure the moved jobs go back.
    pub fn relocate(&mut self, to: &Path) -> io::Result<()> {
        if crate::paths::same_dir(to, &self.root) {
            return Ok(());
        }
        std::fs::create_dir_all(to)?;
        let mut jobs = job_dirs(&self.root)?;
        jobs.sort_by_key(|(id, _)| *id);
        for (id, _) in &jobs {
            if to.join(id.to_string()).try_exists()? {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "target already contains a job with the same id",
                ));
            }
        }
        let mut moved: Vec<(JobId, &Path, PathBuf)> = Vec::new();
        for (id, src) in &jobs {
            let dst = to.join(id.to_string());
            if let Err(e) = move_dir(src, &dst) {
                let mut stuck = Vec::new();
                for (mid, orig, moved_to) in moved.iter().rev() {
                    if let Err(re) = move_dir(moved_to, orig) {
                        tracing::error!(job = %mid, kind = ?re.kind(), "rollback of moved job failed");
                        stuck.push(mid.to_string());
                    }
                }
                if stuck.is_empty() {
                    return Err(e);
                }
                return Err(io::Error::new(
                    e.kind(),
                    format!(
                        "relocate failed ({e}) and rollback was partial; jobs left under the new root: {}",
                        stuck.join(", ")
                    ),
                ));
            }
            moved.push((*id, src, dst));
        }
        self.root = to.to_owned();
        Ok(())
    }
}

fn dir_name(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Canonically named (hyphenated uuid) directories directly under `root`; anything else
/// is skipped. Entries that are not ours are only counted: the work folder may be one of
/// the user's own folders, and their file names must not reach the log.
fn job_dirs(root: &Path) -> io::Result<Vec<(JobId, PathBuf)>> {
    let mut out = Vec::new();
    let mut skipped = 0usize;
    for entry in std::fs::read_dir(root)? {
        let entry = match entry {
            Ok(e) => e,
            Err(e) => {
                tracing::warn!(kind = ?e.kind(), "skipping unreadable jobs dir entry");
                continue;
            }
        };
        let path = entry.path();
        let name = dir_name(&path);
        let Ok(id) = name.parse::<JobId>() else {
            skipped += 1;
            continue;
        };
        if !id.to_string().eq_ignore_ascii_case(&name) {
            tracing::warn!(entry = %name, "ignoring non-canonical job dir name");
            continue;
        }
        match entry.file_type() {
            Ok(t) if t.is_dir() => out.push((id, path)),
            Ok(_) => tracing::warn!(entry = %name, "ignoring non-directory job entry"),
            Err(e) => {
                tracing::warn!(entry = %name, kind = ?e.kind(), "skipping unreadable job entry")
            }
        }
    }
    if skipped > 0 {
        tracing::info!(
            skipped,
            "ignoring entries in the work folder that are not jobs"
        );
    }
    Ok(out)
}
