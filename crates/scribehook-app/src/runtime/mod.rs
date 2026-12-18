//! Threads and channels around the pure controller: the controller thread, the pipeline
//! host and the data the UI reads.

use std::thread::JoinHandle;

use scribehook_core::errors::{Stage, StageError};

pub mod checks;
pub mod control;
pub mod pipeline_host;
pub mod snapshot;
pub mod test_transcription;

/// A runtime for one test request (the Test buttons run outside the pipeline host).
pub fn test_runtime(stage: Stage) -> Result<tokio::runtime::Runtime, StageError> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| StageError::config(stage, "test runtime unavailable"))
}

/// The outcome of a test whose thread ended without reporting one.
pub fn no_answer(stage: Stage) -> StageError {
    StageError::config(stage, "test ended without an answer")
}

/// Waits for a thread and logs (never propagates) its panic.
fn join_logged(t: JoinHandle<()>, name: &str) {
    if t.join().is_err() {
        tracing::warn!(thread = name, "thread panicked");
    }
}
