//! On-disk job store: `<root>\<id>\{job.json, audio.wav}`.

use super::{Job, JobId, JobState, UploadMode};
use crate::destination::DestinationId;
use crate::fs_atomic::write_atomic;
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

/// ERROR_NOT_SAME_DEVICE: rename across volumes.
const CROSS_VOLUME: i32 = 17;

#[derive(Debug)]
pub struct JobStore {
    root: PathBuf,
}

impl JobStore {
    /// `root` is the directory that directly contains the job directories.
    pub fn open(root: &Path) -> io::Result<Self> {
        std::fs::create_dir_all(root)?;
        Ok(Self {
            root: root.to_owned(),
        })
    }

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
            upload_mode: match q {
                Quality::Khz16 => UploadMode::RawPcm16k,
                _ => UploadMode::WavFile,
            },
            device_name: device_name.to_owned(),
            attempts: 0,
            first_failure_at: None,
            next_attempt_at: None,
            failure: None,
            last_error: None,
            transcript: None,
            delivered_at: None,
            destination_id: destination.clone(),
        };
        self.save(&job)?;
        Ok(job)
    }

    pub fn job_dir(&self, id: JobId) -> PathBuf {
        self.root.join(id.to_string())
    }

    pub fn audio_path(&self, id: JobId) -> PathBuf {
        self.job_dir(id).join("audio.wav")
    }

    /// Writes `job.json` atomically and durably.
    pub fn save(&self, j: &Job) -> io::Result<()> {
        let json = serde_json::to_vec_pretty(j).map_err(io::Error::other)?;
        write_atomic(&self.job_dir(j.id).join("job.json"), &json)
    }

    /// All readable jobs sorted by id. Anything else is skipped, logged and left on disk.
    pub fn load_all(&self) -> io::Result<Vec<Job>> {
        let mut jobs = Vec::new();
        for (id, dir) in job_dirs(&self.root)? {
            let name = dir_name(&dir);
            let bytes = match std::fs::read(dir.join("job.json")) {
                Ok(b) => b,
                Err(e) => {
                    tracing::warn!(dir = %name, kind = ?e.kind(), "skipping job dir without readable job.json");
                    continue;
                }
            };
            match serde_json::from_slice::<Job>(&bytes) {
                Ok(job) if job.id == id => jobs.push(job),
                Ok(_) => tracing::warn!(dir = %name, "skipping job dir whose job.json id differs"),
                Err(e) => {
                    tracing::warn!(dir = %name, kind = ?e.classify(), "skipping unparsable job.json");
                }
            }
        }
        jobs.sort_by_key(|j| j.id);
        Ok(jobs)
    }

    /// Deletes the whole job directory (not via the Recycle Bin). Idempotent.
    pub fn remove(&self, id: JobId) -> io::Result<()> {
        match std::fs::remove_dir_all(self.job_dir(id)) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            other => other,
        }
    }

    /// Moves every job directory to `to`; the caller guarantees the store is idle.
    /// The root switches only after all jobs moved; on failure the moved jobs go back.
    pub fn relocate(&mut self, to: &Path) -> io::Result<()> {
        if to == self.root {
            return Ok(());
        }
        std::fs::create_dir_all(to)?;
        let jobs = job_dirs(&self.root)?;
        for (id, _) in &jobs {
            if to.join(id.to_string()).exists() {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "target already contains a job with the same id",
                ));
            }
        }
        let mut moved: Vec<(&Path, PathBuf)> = Vec::new();
        for (id, src) in &jobs {
            let dst = to.join(id.to_string());
            if let Err(e) = move_dir(src, &dst) {
                for (orig, moved_to) in moved.iter().rev() {
                    let _ = move_dir(moved_to, orig);
                }
                return Err(e);
            }
            moved.push((src, dst));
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

/// Uuid-named directories directly under `root`, with a warning for anything else.
fn job_dirs(root: &Path) -> io::Result<Vec<(JobId, PathBuf)>> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(root)? {
        let entry = entry?;
        let path = entry.path();
        let name = dir_name(&path);
        let Ok(id) = name.parse::<JobId>() else {
            tracing::warn!(entry = %name, "ignoring non-job entry in jobs dir");
            continue;
        };
        if !entry.file_type()?.is_dir() {
            tracing::warn!(entry = %name, "ignoring non-directory job entry");
            continue;
        }
        out.push((id, path));
    }
    Ok(out)
}

/// Renames `src` to `dst`; across volumes copies, verifies sizes, then removes `src`.
fn move_dir(src: &Path, dst: &Path) -> io::Result<()> {
    match std::fs::rename(src, dst) {
        Err(e) if e.raw_os_error() == Some(CROSS_VOLUME) => copy_then_remove(src, dst),
        other => other,
    }
}

fn copy_then_remove(src: &Path, dst: &Path) -> io::Result<()> {
    let result = copy_tree(src, dst).and_then(|()| verify_tree(src, dst));
    if let Err(e) = result {
        let _ = std::fs::remove_dir_all(dst);
        return Err(e);
    }
    std::fs::remove_dir_all(src)
}

fn copy_tree(src: &Path, dst: &Path) -> io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let to = dst.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_tree(&entry.path(), &to)?;
        } else {
            std::fs::copy(entry.path(), &to)?;
        }
    }
    Ok(())
}

fn verify_tree(src: &Path, dst: &Path) -> io::Result<()> {
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let to = dst.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            verify_tree(&entry.path(), &to)?;
        } else if std::fs::metadata(&to)?.len() != entry.metadata()?.len() {
            return Err(io::Error::other("copied file size mismatch"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copy_fallback_moves_tree_and_removes_source() {
        let t = tempfile::tempdir().unwrap();
        let src = t.path().join("src");
        std::fs::create_dir_all(src.join("sub")).unwrap();
        std::fs::write(src.join("a.bin"), [1u8; 100]).unwrap();
        std::fs::write(src.join("sub").join("b.bin"), [2u8; 7]).unwrap();
        let dst = t.path().join("dst");
        copy_then_remove(&src, &dst).unwrap();
        assert!(!src.exists());
        assert_eq!(std::fs::read(dst.join("a.bin")).unwrap(), vec![1u8; 100]);
        assert_eq!(
            std::fs::read(dst.join("sub").join("b.bin")).unwrap(),
            vec![2u8; 7]
        );
    }

    #[test]
    fn verify_detects_size_mismatch() {
        let t = tempfile::tempdir().unwrap();
        let (a, b) = (t.path().join("a"), t.path().join("b"));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        std::fs::write(a.join("f"), "12345").unwrap();
        std::fs::write(b.join("f"), "123").unwrap();
        assert!(verify_tree(&a, &b).is_err());
    }

    #[test]
    fn failed_copy_keeps_source_and_cleans_destination() {
        let t = tempfile::tempdir().unwrap();
        let src = t.path().join("src");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("a"), "x").unwrap();
        // dst is an existing file, so create_dir_all fails.
        let dst = t.path().join("dst");
        std::fs::write(&dst, "x").unwrap();
        assert!(copy_then_remove(&src, &dst).is_err());
        assert!(src.join("a").is_file());
    }
}
