//! Threads and channels around the pure controller: the controller thread, the pipeline
//! host and the data the UI reads.

use std::thread::JoinHandle;

pub mod control;
pub mod pipeline_host;
pub mod snapshot;
pub mod test_transcription;

/// Waits for a thread and logs (never propagates) its panic.
fn join_logged(t: JoinHandle<()>, name: &str) {
    if t.join().is_err() {
        tracing::warn!(thread = name, "thread panicked");
    }
}
