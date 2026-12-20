//! Speech-to-text providers.

use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;

use crate::errors::StageError;
use crate::http_client::HttpContext;
use crate::jobs::Transcript;
use crate::secrets::{SecretKey, SecretStore};
use crate::settings::{TranscriptionProvider, TranscriptionSettings};

pub mod elevenlabs;

/// One recorded audio file to transcribe: a mono 16-bit WAV file at `sample_rate`. How
/// it is sent (the whole file, the bare samples) is the adapter's choice.
#[derive(Debug, Clone)]
pub struct AudioUpload {
    pub path: PathBuf,
    pub sample_rate: u32,
    pub duration_ms: u64,
}

/// The stored API key of `provider`, if one is stored, readable and not empty.
pub fn stored_api_key(
    secrets: &dyn SecretStore,
    provider: TranscriptionProvider,
) -> Option<String> {
    secrets
        .get(&SecretKey::ApiKey(provider))
        .ok()
        .flatten()
        .filter(|k| !k.is_empty())
}

/// THE factory: the transcriber `t` describes, with its stored API key (an empty key
/// fails every job with a configuration error, shown as a problem), on the clients and
/// clock of `http`.
pub fn build_transcriber(
    t: &TranscriptionSettings,
    secrets: &dyn SecretStore,
    http: &HttpContext,
) -> Arc<dyn Transcriber> {
    let key = stored_api_key(secrets, t.provider).unwrap_or_default();
    match t.provider {
        TranscriptionProvider::ElevenLabs => Arc::new(elevenlabs::ElevenLabs::with_http(
            elevenlabs::ElevenLabsConfig::from_settings(t, key),
            http,
        )),
    }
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
