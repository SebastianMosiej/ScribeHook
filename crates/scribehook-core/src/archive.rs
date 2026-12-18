//! The archive of delivered notes (spec §6.8a):
//! `<root>\YYYY-MM\<YYYY-MM-DD_HH-mm-ss>_<id>\{audio.wav, transcript.txt, meta.json}`.

use crate::fs_atomic::write_atomic;
use crate::fs_move::move_dir;
use crate::jobs::store::JobStore;
use crate::jobs::{JOB_FILE, Job, JobState};
use crate::payload::Payload;
use crate::retention::ArchiveEntry;
use chrono::{DateTime, NaiveDate, NaiveDateTime, Utc};
use serde::{Deserialize, Serialize};
use std::io;
use std::path::{Path, PathBuf};

/// Transcript file name inside an archive entry.
pub const TRANSCRIPT_FILE: &str = "transcript.txt";
/// Metadata file name inside an archive entry.
pub const META_FILE: &str = "meta.json";

const ENTRY_TIME_FORMAT: &str = "%Y-%m-%d_%H-%M-%S";
const ENTRY_TIME_LEN: usize = 19;

/// `meta.json`: the sent payload plus delivery date and quality.
#[derive(Serialize)]
struct ArchiveMeta<'a> {
    #[serde(flatten)]
    payload: &'a Payload,
    delivered_at: DateTime<Utc>,
    sample_rate: u32,
}

/// Read side of `meta.json`; every other field is ignored.
#[derive(Deserialize)]
struct MetaHead {
    delivered_at: DateTime<Utc>,
}

/// Moves a delivered job into the archive and returns the entry dir. The job must be
/// `Delivered` with a delivery time, and `payload.id` must be this job's id (else
/// `InvalidInput`). The destination must not exist (`AlreadyExists`).
///
/// Order: write `transcript.txt` and `meta.json` into the job dir, then move the dir, then
/// drop `job.json` from the entry. On any error before the move completes the job stays
/// intact in the working folder (the caller retries at the next cleanup); the extra files
/// written there are harmless because the job store reads only `job.json`.
pub fn archive_job(
    store: &JobStore,
    job: &Job,
    payload: &Payload,
    archive_root: &Path,
) -> io::Result<PathBuf> {
    let delivered_at = match (job.state, job.delivered_at) {
        (JobState::Delivered, Some(t)) => t,
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "only a delivered job with a delivery time can be archived",
            ));
        }
    };
    if payload.id != job.id.to_string() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "payload belongs to a different job",
        ));
    }
    let src = store.job_dir(job.id);
    write_atomic(&src.join(TRANSCRIPT_FILE), payload.text.as_bytes())?;
    let meta = ArchiveMeta {
        payload,
        delivered_at,
        sample_rate: job.sample_rate,
    };
    let json = serde_json::to_vec_pretty(&meta).map_err(io::Error::other)?;
    write_atomic(&src.join(META_FILE), &json)?;

    let local = job.recorded_at_local;
    let month_dir = archive_root.join(local.format("%Y-%m").to_string());
    std::fs::create_dir_all(&month_dir)?;
    let dest = month_dir.join(format!("{}_{}", local.format(ENTRY_TIME_FORMAT), job.id));
    move_dir(&src, &dest)?;

    // meta.json replaces job.json in the archive; failing to drop it is cosmetic.
    if let Err(e) = std::fs::remove_file(dest.join(JOB_FILE)) {
        tracing::warn!(dir = ?dest.file_name(), kind = ?e.kind(), "could not remove job.json from archive entry");
    }
    Ok(dest)
}

/// `YYYY-MM`.
fn is_month_dir_name(name: &str) -> bool {
    name.len() == 7 && NaiveDate::parse_from_str(&format!("{name}-01"), "%Y-%m-%d").is_ok()
}

/// `<YYYY-MM-DD_HH-mm-ss>_<canonical lowercase hyphenated uuid>`.
fn is_entry_dir_name(name: &str) -> bool {
    let Some((time, id)) = name
        .get(..ENTRY_TIME_LEN)
        .zip(name.get(ENTRY_TIME_LEN + 1..))
        .filter(|_| name.as_bytes().get(ENTRY_TIME_LEN) == Some(&b'_'))
    else {
        return false;
    };
    NaiveDateTime::parse_from_str(time, ENTRY_TIME_FORMAT).is_ok()
        && uuid::Uuid::parse_str(id).is_ok_and(|u| u.to_string() == id)
}

/// The one matcher for archive entry paths: `<anything>\YYYY-MM\<entry name>`.
fn is_archive_entry_path(path: &Path) -> bool {
    let name = path.file_name().and_then(|n| n.to_str());
    let month = path
        .parent()
        .and_then(Path::file_name)
        .and_then(|n| n.to_str());
    matches!((month, name), (Some(m), Some(n)) if is_month_dir_name(m) && is_entry_dir_name(n))
}

/// All well-formed entries with their delivery time, sorted. Entries without a readable
/// `meta.json` are skipped (never deleted). A missing root yields an empty list.
pub fn list_entries(archive_root: &Path) -> io::Result<Vec<ArchiveEntry>> {
    let children = match std::fs::read_dir(archive_root) {
        Ok(rd) => rd,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut out = Vec::new();
    for child in children.filter_map(Result::ok) {
        let month_dir = child.path();
        let is_month = month_dir
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(is_month_dir_name);
        if !is_month || !child.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        let entries = match std::fs::read_dir(&month_dir) {
            Ok(rd) => rd,
            Err(e) => {
                tracing::warn!(dir = ?month_dir.file_name(), kind = ?e.kind(), "skipping unreadable archive month dir");
                continue;
            }
        };
        for entry in entries.filter_map(Result::ok) {
            let dir = entry.path();
            if !is_archive_entry_path(&dir) || !entry.file_type().is_ok_and(|t| t.is_dir()) {
                continue;
            }
            match read_delivered_at(&dir) {
                Ok(delivered_at) => out.push(ArchiveEntry { dir, delivered_at }),
                Err(kind) => {
                    tracing::warn!(dir = ?dir.file_name(), ?kind, "skipping archive entry without readable meta.json");
                }
            }
        }
    }
    out.sort();
    Ok(out)
}

fn read_delivered_at(dir: &Path) -> Result<DateTime<Utc>, io::ErrorKind> {
    let bytes = std::fs::read(dir.join(META_FILE)).map_err(|e| e.kind())?;
    let head: MetaHead = serde_json::from_slice(&bytes).map_err(|_| io::ErrorKind::InvalidData)?;
    Ok(head.delivered_at)
}

/// Deletes archive entries (plain deletion, no Recycle Bin). Caveat: only the last two path
/// components (month dir + entry name) are checked, so callers must pass only paths obtained
/// from [`list_entries`]. Every path is validated
/// before any is deleted; a path that is not an archive entry yields `InvalidInput` and
/// nothing is removed. Already-missing entries are fine; the first real error is returned
/// after every path was attempted.
pub fn delete_entries(paths: &[PathBuf]) -> io::Result<()> {
    if paths.iter().any(|p| !is_archive_entry_path(p)) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "refusing to delete a path that is not an archive entry",
        ));
    }
    let mut first_err = None;
    for p in paths {
        match std::fs::remove_dir_all(p) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => {
                tracing::warn!(dir = ?p.file_name(), kind = ?e.kind(), "could not delete archive entry");
                first_err.get_or_insert(e);
            }
        }
    }
    first_err.map_or(Ok(()), Err)
}
