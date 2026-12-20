//! ElevenLabs Scribe speech-to-text client.

use std::fmt;
use std::io::{self, SeekFrom};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use reqwest::multipart::{Form, Part};
use reqwest::{Body, Client};
use serde::Deserialize;
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio_util::io::ReaderStream;

use super::{AudioUpload, Transcriber};
use crate::audio::wav::pcm_data_range;
use crate::clock::Clock;
use crate::errors::{
    ErrorClass, Stage, StageError, classify_io, classify_transport, retry_after, transport_kind,
};
use crate::http_client::HttpContext;
use crate::jobs::Transcript;
use crate::settings::TranscriptionSettings;

/// The service's own address, used when the settings name none.
pub const DEFAULT_BASE_URL: &str = "https://api.elevenlabs.io";
const PATH: &str = "/v1/speech-to-text";

/// ElevenLabs client configuration. `Debug` redacts the API key.
#[derive(Clone)]
pub struct ElevenLabsConfig {
    /// Empty = [`DEFAULT_BASE_URL`] (`https://api.elevenlabs.io`).
    pub base_url: String,
    /// Secret. Never logged, never in errors; redacted in `Debug`.
    pub api_key: String,
    /// ElevenLabs model id sent as `model_id` (e.g. `scribe_v1`).
    pub model_id: String,
    /// Language code; empty (or whitespace) lets the service auto-detect.
    pub language: String,
    /// Ask the service to tag non-speech audio events such as laughter (`tag_audio_events`).
    pub tag_audio_events: bool,
}

impl ElevenLabsConfig {
    /// THE mapping from the transcription settings (plus the secret key) to a config:
    /// `model` is sent as `model_id`, an empty `base_url` means the default, the others
    /// are copied.
    pub fn from_settings(t: &TranscriptionSettings, api_key: String) -> Self {
        Self {
            base_url: t.base_url.clone(),
            api_key,
            model_id: t.model.clone(),
            language: t.language.clone(),
            tag_audio_events: t.tag_audio_events,
        }
    }
}

impl fmt::Debug for ElevenLabsConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ElevenLabsConfig")
            .field("base_url", &self.base_url)
            .field("api_key", &"<redacted>")
            .field("model_id", &self.model_id)
            .field("language", &self.language)
            .field("tag_audio_events", &self.tag_audio_events)
            .finish()
    }
}

/// Scribe speech-to-text client. Cheap to share behind `Arc<dyn Transcriber>`.
///
/// Secrecy: the key is redacted in `Debug`, never logged, and errors carry only fixed
/// text or a transport kind, never the URL or response body. Transcript text is never
/// logged.
pub struct ElevenLabs {
    cfg: ElevenLabsConfig,
    /// `None` if the HTTP client could not be built (reported as a Config error).
    client: Option<Client>,
    /// Reads `Retry-After` dates.
    clock: Arc<dyn Clock>,
}

impl fmt::Debug for ElevenLabs {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ElevenLabs")
            .field("cfg", &self.cfg)
            .finish_non_exhaustive()
    }
}

impl ElevenLabs {
    /// With clients of its own and the wall clock (for tests; the app shares one
    /// [`HttpContext`]).
    pub fn new(cfg: ElevenLabsConfig) -> Self {
        Self::with_http(cfg, &HttpContext::system())
    }

    /// On the clients and clock of `http`: the client that follows no redirect, so the
    /// API key never goes to another host.
    pub fn with_http(cfg: ElevenLabsConfig, http: &HttpContext) -> Self {
        Self {
            cfg,
            client: http.plain(),
            clock: http.clock(),
        }
    }

    fn url(&self) -> String {
        let base = if self.cfg.base_url.trim().is_empty() {
            DEFAULT_BASE_URL
        } else {
            self.cfg.base_url.trim()
        };
        format!("{}{PATH}", base.trim_end_matches('/'))
    }
}

/// Total request timeout: `max(120 s, 2 x duration + 60 s)`, exact in milliseconds.
fn request_timeout(duration_ms: u64) -> Duration {
    Duration::from_millis(
        duration_ms
            .saturating_mul(2)
            .saturating_add(60_000)
            .max(120_000),
    )
}

fn err(class: ErrorClass, detail: &str) -> StageError {
    StageError::new(Stage::Transcription, class, None, detail)
}

fn io_err(e: &io::Error) -> StageError {
    let detail = match e.kind() {
        io::ErrorKind::NotFound => "audio file missing",
        io::ErrorKind::InvalidData => "invalid audio file",
        _ => "audio file unreadable",
    };
    err(classify_io(e.kind()), detail)
}

fn transport_err(e: reqwest::Error) -> StageError {
    let e = e.without_url();
    err(classify_transport(&e), transport_kind(&e))
}

/// Wire values for one upload mode. The filenames are multipart-only labels, not the
/// on-disk name (`jobs::AUDIO_FILE`).
struct UploadSpec {
    file_format: &'static str,
    filename: &'static str,
    mime: Option<&'static str>,
    /// (offset, len) of the bytes to send.
    range: (u64, u64),
}

#[derive(Deserialize)]
struct Response {
    text: Option<String>,
    language_code: Option<String>,
}

/// See [`Transcriber::transcribe`] for the error contract.
#[async_trait]
impl Transcriber for ElevenLabs {
    async fn transcribe(&self, a: &AudioUpload) -> Result<Transcript, StageError> {
        // 16 kHz is the one rate the service takes as bare samples (`pcm_s16le_16`),
        // which skips its decoding; any other is sent as the WAV file.
        let spec = match a.sample_rate {
            16_000 => UploadSpec {
                file_format: "pcm_s16le_16",
                filename: "audio.pcm",
                mime: None,
                range: pcm_data_range(&a.path).map_err(|e| io_err(&e))?,
            },
            _ => UploadSpec {
                file_format: "other",
                filename: "audio.wav",
                mime: Some("audio/wav"),
                range: (
                    0,
                    tokio::fs::metadata(&a.path)
                        .await
                        .map_err(|e| io_err(&e))?
                        .len(),
                ),
            },
        };
        let (offset, len) = spec.range;
        if len == 0 {
            return Err(err(ErrorClass::Content, "empty audio"));
        }
        let Some(client) = &self.client else {
            return Err(err(ErrorClass::Config, "http client unavailable"));
        };
        // Without a key the service can only refuse, after the whole upload.
        if self.cfg.api_key.trim().is_empty() {
            return Err(err(ErrorClass::Config, "api key missing"));
        }

        let mut file = tokio::fs::File::open(&a.path)
            .await
            .map_err(|e| io_err(&e))?;
        if offset > 0 {
            file.seek(SeekFrom::Start(offset))
                .await
                .map_err(|e| io_err(&e))?;
        }
        let body = Body::wrap_stream(ReaderStream::with_capacity(file.take(len), 64 * 1024));
        let mut part = Part::stream_with_length(body, len).file_name(spec.filename);
        if let Some(mime) = spec.mime {
            // Constant, valid MIME string: cannot fail.
            part = part.mime_str(mime).expect("constant MIME type is valid");
        }
        let file_format = spec.file_format;

        let mut form = Form::new()
            .text("model_id", self.cfg.model_id.clone())
            .text("file_format", file_format)
            .text(
                "tag_audio_events",
                if self.cfg.tag_audio_events {
                    "true"
                } else {
                    "false"
                },
            )
            .text("timestamps_granularity", "none");
        let language = self.cfg.language.trim();
        if !language.is_empty() {
            form = form.text("language_code", language.to_string());
        }
        form = form.part("file", part);

        let mut key = reqwest::header::HeaderValue::from_str(&self.cfg.api_key)
            .map_err(|_| err(ErrorClass::Config, "invalid api key"))?;
        key.set_sensitive(true);
        let resp = client
            .post(self.url())
            .header("xi-api-key", key)
            .timeout(request_timeout(a.duration_ms))
            .multipart(form)
            .send()
            .await
            .map_err(|e| transport_err(e.without_url()))?;

        let status = resp.status();
        if !status.is_success() {
            let wait = retry_after(resp.headers(), self.clock.now());
            return Err(
                StageError::http(Stage::Transcription, status.as_u16(), "ElevenLabs")
                    .with_retry_after(wait),
            );
        }
        let bytes = resp
            .bytes()
            .await
            .map_err(|e| err(classify_transport(&e), "body read"))?;
        let parsed: Response = serde_json::from_slice(&bytes)
            .map_err(|_| err(ErrorClass::Content, "invalid response"))?;
        match parsed.text {
            None => Err(err(ErrorClass::Content, "invalid response")),
            Some(t) if t.trim().is_empty() => Err(err(ErrorClass::Content, "empty transcript")),
            Some(text) => Ok(Transcript {
                text,
                language: parsed.language_code,
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timeout_formula() {
        assert_eq!(request_timeout(0), Duration::from_secs(120));
        assert_eq!(
            request_timeout(60 * 60 * 1000),
            Duration::from_secs(2 * 3600 + 60)
        );
        assert_eq!(request_timeout(90_999), Duration::from_millis(241_998));
        assert_eq!(request_timeout(u64::MAX), Duration::from_millis(u64::MAX));
    }
}
