//! Speech-to-text providers.

use std::path::PathBuf;

use async_trait::async_trait;

use crate::errors::StageError;
use crate::jobs::Transcript;

pub mod elevenlabs;

/// One recorded audio file to transcribe: a mono 16-bit WAV file at `sample_rate`. How
/// it is sent (the whole file, the bare samples) is the adapter's choice.
#[derive(Debug, Clone)]
pub struct AudioUpload {
    pub path: PathBuf,
    pub sample_rate: u32,
    pub duration_ms: u64,
}

/// A speech-to-text backend. Errors are classified for the retry policy.
#[async_trait]
pub trait Transcriber: Send + Sync {
    /// Uploads the audio and returns the transcript. Errors are classified for the retry
    /// policy: `Retryable` (network, 408/429/5xx, unreadable file), `Config` (401/403/404,
    /// redirects, unusable client), `Content` (rejected payload, missing/invalid/empty
    /// audio, bad or empty response). Errors never contain secrets, URLs, response bodies
    /// or transcript text.
    async fn transcribe(&self, a: &AudioUpload) -> Result<Transcript, StageError>;
}
