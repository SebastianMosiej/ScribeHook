//! The handoff from the recorder to the queue: which recordings are kept.
//!
//! # Recording sequence (the orchestrator's side)
//! 1. Check free space: `disk::block_threshold`, `disk::free_bytes` on the work dir, then
//!    `disk::evaluate`. `Block` refuses to record; `Warn` records with a warning.
//! 2. Choose the microphone with `audio::select_device`. `NoPreferred` refuses to record
//!    and shows the connected devices.
//! 3. Send `RecorderCommand::Prepare` and wait for `RecorderEvent::Prepared` (an `Error`
//!    ends the attempt; no job exists yet).
//! 4. `JobStore::create` the job (`Recording`, `job.json` saved before any audio exists),
//!    then send `RecorderCommand::Start` with `JobStore::audio_path`.
//! 5. Pass the ending event to [`complete_recording`]. `Some(job)` goes to
//!    `pipeline::Worker::enqueue`; `None` means nothing was kept.
//!
//! A crash anywhere after step 4 leaves a `Recording` job that `Worker::resume` recovers.

use std::io;

use super::store::JobStore;
use super::{Job, JobState};
use crate::audio::AudioError;
use crate::audio::recorder::RecorderEvent;
use crate::audio::wav::repair_wav;

/// What the recorder's ending means for the job.
enum Outcome {
    /// Audio was kept; `repair` means its header may be stale.
    Keep { duration_ms: u64, repair: bool },
    /// Nothing was kept.
    Remove,
}

/// THE mapping from a recorder event to the fate of its job.
fn outcome(ended: &RecorderEvent) -> Option<Outcome> {
    let keep = |duration_ms: u64, repair: bool| match duration_ms {
        0 => Outcome::Remove,
        _ => Outcome::Keep {
            duration_ms,
            repair,
        },
    };
    match ended {
        RecorderEvent::Stopped { duration_ms }
        | RecorderEvent::DeviceLost { duration_ms }
        | RecorderEvent::LimitReached { duration_ms }
        | RecorderEvent::DiskBlocked { duration_ms } => Some(keep(*duration_ms, false)),
        RecorderEvent::Interrupted { duration_ms, error } => {
            // A failed write or finish, or a recorder that died, can leave the header
            // behind the audio on disk.
            let repair = error.is_wav_write_failure() || *error == AudioError::RecorderGone;
            Some(keep(*duration_ms, repair))
        }
        RecorderEvent::Error(_) => Some(Outcome::Remove),
        RecorderEvent::Prepared { .. } | RecorderEvent::Live { .. } => None,
    }
}

/// Applies the recorder's ending `ended` to `job` (state `Recording`, created by `store`).
///
/// - An ending with `duration_ms > 0` sets `Recorded` and the duration and saves the job:
///   `Ok(Some(job))`, for the caller to enqueue. After a WAV write or finish failure the
///   file is repaired first, and the repaired duration wins (also after the recorder
///   thread died, [`AudioError::RecorderGone`]); a recording without its WAV is removed.
/// - `duration_ms == 0`, or a plain `Error`: the recording kept nothing, so the job
///   directory is removed: `Ok(None)`.
///
/// # Errors
/// - `InvalidInput` if `ended` is not an ending (`Prepared`, `Live`); nothing changes.
/// - A failed repair, save or removal. The job then stays `Recording` on disk and
///   `Worker::resume` recovers it at the next start; the audio is never deleted here.
pub fn complete_recording(
    store: &JobStore,
    mut job: Job,
    ended: &RecorderEvent,
) -> io::Result<Option<Job>> {
    let Some(outcome) = outcome(ended) else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not a recording ending",
        ));
    };
    let duration_ms = match outcome {
        Outcome::Remove => {
            store.remove(job.id)?;
            return Ok(None);
        }
        Outcome::Keep {
            duration_ms,
            repair: false,
        } => duration_ms,
        Outcome::Keep { repair: true, .. } => match repair_wav(&store.audio_path(job.id)) {
            // No audio file: the recording ended before it was created.
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                store.remove(job.id)?;
                return Ok(None);
            }
            Err(e) => return Err(e),
            Ok(0) => {
                store.remove(job.id)?;
                return Ok(None);
            }
            Ok(ms) => ms,
        },
    };
    job.state = JobState::Recorded;
    job.duration_ms = duration_ms;
    store.save(&job)?;
    Ok(Some(job))
}
