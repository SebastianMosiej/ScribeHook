//! The archive of delivered notes (spec §6.8a):
//! `<root>\YYYY-MM\<YYYY-MM-DD_HH-mm-ss>_<id>\{audio.wav, transcript.txt, meta.json}`.

use crate::fs_atomic::write_atomic;
use crate::fs_move::{move_dir, retire_source};
use crate::jobs::store::JobStore;
use crate::jobs::{AUDIO_FILE, JOB_FILE, Job, JobState};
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
///
/// `job.json` inside the archive entry is the completion marker: it is removed only after
/// the source was retired, so "entry has `job.json` AND the job dir exists" means an earlier
/// cross-volume move was interrupted after publishing the entry. That state is resumed (the
/// files are written into the entry, the source retired, `job.json` dropped); any other
/// existing destination is a conflict and is left untouched (`AlreadyExists`).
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
    let local = job.recorded_at_local;
    let month_dir = archive_root.join(local.format("%Y-%m").to_string());
    let dest = month_dir.join(format!("{}_{}", local.format(ENTRY_TIME_FORMAT), job.id));
    let meta = ArchiveMeta {
        payload,
        delivered_at,
        sample_rate: job.sample_rate,
    };
    let meta_json = serde_json::to_vec_pretty(&meta).map_err(io::Error::other)?;

    if dest.try_exists()? {
        if !is_resumable_leftover(&src, &dest, job) {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "archive destination already exists",
            ));
        }
        write_entry_files(&dest, payload, &meta_json)?;
        retire_source(&src)?;
        drop_job_file(&dest);
        return Ok(dest);
    }

    write_entry_files(&src, payload, &meta_json)?;
    std::fs::create_dir_all(&month_dir)?;
    move_dir(&src, &dest)?;
    drop_job_file(&dest);
    Ok(dest)
}

fn write_entry_files(dir: &Path, payload: &Payload, meta_json: &[u8]) -> io::Result<()> {
    write_atomic(&dir.join(TRANSCRIPT_FILE), payload.text.as_bytes())?;
    write_atomic(&dir.join(META_FILE), meta_json)
}

/// meta.json replaces job.json in the archive; failing to drop it is cosmetic.
fn drop_job_file(dest: &Path) {
    if let Err(e) = std::fs::remove_file(dest.join(JOB_FILE)) {
        tracing::warn!(dir = ?dest.file_name(), kind = ?e.kind(), "could not remove job.json from archive entry");
    }
}

/// True when `dest` is the published-but-not-retired copy of this very job.
fn is_resumable_leftover(src: &Path, dest: &Path, job: &Job) -> bool {
    let same_job = std::fs::read(dest.join(JOB_FILE))
        .ok()
        .and_then(|b| serde_json::from_slice::<Job>(&b).ok())
        .is_some_and(|j| j.id == job.id);
    let size = |p: PathBuf| std::fs::metadata(p).ok().map(|m| m.len());
    same_job
        && src.is_dir()
        && size(dest.join(AUDIO_FILE)).is_some()
        && size(dest.join(AUDIO_FILE)) == size(src.join(AUDIO_FILE))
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
    for child in children.filter_map(warn_on_err) {
        let month_dir = child.path();
        let is_month = month_dir
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(is_month_dir_name);
        if !is_month || !is_dir_entry(&child) {
            continue;
        }
        let entries = match std::fs::read_dir(&month_dir) {
            Ok(rd) => rd,
            Err(e) => {
                tracing::warn!(dir = ?month_dir.file_name(), kind = ?e.kind(), "skipping unreadable archive month dir");
                continue;
            }
        };
        for entry in entries.filter_map(warn_on_err) {
            let dir = entry.path();
            if !is_archive_entry_path(&dir) || !is_dir_entry(&entry) {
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

/// Logs and drops a failed directory-iterator item.
fn warn_on_err(r: io::Result<std::fs::DirEntry>) -> Option<std::fs::DirEntry> {
    r.map_err(|e| tracing::warn!(kind = ?e.kind(), "skipping unreadable archive directory item"))
        .ok()
}

fn is_dir_entry(e: &std::fs::DirEntry) -> bool {
    match e.file_type() {
        Ok(t) => t.is_dir(),
        Err(err) => {
            tracing::warn!(dir = ?e.file_name(), kind = ?err.kind(), "skipping archive item with unreadable type");
            false
        }
    }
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

/// Applies the archive limits (spec §6.8a): deletes every entry that
/// [`retention::expired_archive_entries`](crate::retention::expired_archive_entries) selects
/// and returns how many entries were deleted (0 for a missing root). Shared by the CLI and
/// the app.
///
/// # Errors
/// Listing or deleting failed; entries already deleted stay deleted.
pub fn cleanup(
    archive_root: &Path,
    now: DateTime<Utc>,
    max_days: u32,
    max_entries: u32,
) -> io::Result<usize> {
    let entries = list_entries(archive_root)?;
    let expired = crate::retention::expired_archive_entries(&entries, now, max_days, max_entries);
    delete_entries(&expired)?;
    Ok(expired.len())
}

/// Total size in bytes of the files in every well-formed archive entry (for the low-space
/// notice, spec §6.8a). A missing root is 0; unreadable files are skipped, and links are
/// counted by their own size, never followed.
///
/// # Errors
/// The archive root exists but cannot be listed.
pub fn total_bytes(archive_root: &Path) -> io::Result<u64> {
    Ok(entries_bytes(&list_entries(archive_root)?))
}

/// Total size in bytes of the files in `entries` (as [`total_bytes`], for a listing the
/// caller already has).
pub fn entries_bytes(entries: &[ArchiveEntry]) -> u64 {
    entries.iter().map(|e| dir_bytes(&e.dir)).sum()
}

fn dir_bytes(dir: &Path) -> u64 {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return 0;
    };
    rd.filter_map(Result::ok)
        .map(|e| match e.file_type() {
            Ok(t) if t.is_dir() => dir_bytes(&e.path()),
            Ok(_) => e.metadata().map_or(0, |m| m.len()),
            Err(_) => 0,
        })
        .sum()
}
