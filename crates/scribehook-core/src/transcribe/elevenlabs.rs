//! ElevenLabs Scribe speech-to-text client.

use std::fmt;
use std::io::{self, SeekFrom};
use std::time::Duration;

use async_trait::async_trait;
use reqwest::multipart::{Form, Part};
use reqwest::{Body, Client};
use serde::Deserialize;
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio_util::io::ReaderStream;

use super::{AudioUpload, Transcriber};
use crate::audio::wav::pcm_data_range;
use crate::errors::{ErrorClass, Stage, StageError, classify_http, classify_transport};
use crate::jobs::{Transcript, UploadMode};

const DEFAULT_BASE_URL: &str = "https://api.elevenlabs.io";
const PATH: &str = "/v1/speech-to-text";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Clone)]
pub struct ElevenLabsConfig {
    /// Empty means the public API (`https://api.elevenlabs.io`).
    pub base_url: String,
    pub api_key: String,
    pub model_id: String,
    pub language: String,
    pub tag_audio_events: bool,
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

pub struct ElevenLabs {
    cfg: ElevenLabsConfig,
    /// `None` if the HTTP client could not be built (reported as a Config error).
    client: Option<Client>,
}

impl fmt::Debug for ElevenLabs {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ElevenLabs")
            .field("cfg", &self.cfg)
            .finish_non_exhaustive()
    }
}

impl ElevenLabs {
    pub fn new(cfg: ElevenLabsConfig) -> Self {
        let client = Client::builder()
            .connect_timeout(CONNECT_TIMEOUT)
            .build()
            .ok();
        Self { cfg, client }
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

/// Total request timeout: `max(120 s, 2 x duration + 60 s)`.
fn request_timeout(duration_ms: u64) -> Duration {
    let secs = (duration_ms / 1000).saturating_mul(2).saturating_add(60);
    Duration::from_secs(secs.max(120))
}

fn err(class: ErrorClass, http_status: Option<u16>, detail: &str) -> StageError {
    StageError {
        stage: Stage::Transcription,
        class,
        http_status,
        detail: detail.to_string(),
    }
}

fn io_err(e: &io::Error) -> StageError {
    match e.kind() {
        io::ErrorKind::NotFound => err(ErrorClass::Content, None, "audio file missing"),
        io::ErrorKind::InvalidData => err(ErrorClass::Content, None, "invalid audio file"),
        _ => err(ErrorClass::Retryable, None, "audio file unreadable"),
    }
}

fn transport_err(e: reqwest::Error) -> StageError {
    let class = classify_transport(&e);
    let kind = if e.is_timeout() {
        "timeout"
    } else if e.is_connect() {
        "connect"
    } else if e.is_builder() {
        "builder"
    } else if e.is_redirect() {
        "redirect"
    } else if e.is_body() {
        "body"
    } else if e.is_decode() {
        "decode"
    } else {
        "request"
    };
    err(class, None, kind)
}

#[derive(Deserialize)]
struct Response {
    text: Option<String>,
    language_code: Option<String>,
}

#[async_trait]
impl Transcriber for ElevenLabs {
    async fn transcribe(&self, a: &AudioUpload) -> Result<Transcript, StageError> {
        let (offset, len) = match a.mode {
            UploadMode::RawPcm16k => pcm_data_range(&a.path).map_err(|e| io_err(&e))?,
            UploadMode::WavFile => {
                let meta = tokio::fs::metadata(&a.path).await.map_err(|e| io_err(&e))?;
                (0, meta.len())
            }
        };
        if len == 0 {
            return Err(err(ErrorClass::Content, None, "empty audio"));
        }
        let Some(client) = &self.client else {
            return Err(err(ErrorClass::Config, None, "http client unavailable"));
        };

        let mut file = tokio::fs::File::open(&a.path)
            .await
            .map_err(|e| io_err(&e))?;
        if offset > 0 {
            file.seek(SeekFrom::Start(offset))
                .await
                .map_err(|e| io_err(&e))?;
        }
        let body = Body::wrap_stream(ReaderStream::new(file.take(len)));
        let part = Part::stream_with_length(body, len);
        let (part, file_format) = match a.mode {
            UploadMode::RawPcm16k => (part.file_name("audio.pcm"), "pcm_s16le_16"),
            UploadMode::WavFile => (
                part.file_name("audio.wav")
                    .mime_str("audio/wav")
                    .map_err(|_| err(ErrorClass::Config, None, "invalid mime type"))?,
                "other",
            ),
        };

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
        if !self.cfg.language.is_empty() {
            form = form.text("language_code", self.cfg.language.clone());
        }
        form = form.part("file", part);

        let resp = client
            .post(self.url())
            .header("xi-api-key", &self.cfg.api_key)
            .timeout(request_timeout(a.duration_ms))
            .multipart(form)
            .send()
            .await
            .map_err(|e| transport_err(e.without_url()))?;

        let status = resp.status();
        if !status.is_success() {
            let code = status.as_u16();
            return Err(StageError {
                stage: Stage::Transcription,
                class: classify_http(code),
                http_status: Some(code),
                detail: format!("HTTP {code} from ElevenLabs"),
            });
        }
        let bytes = resp
            .bytes()
            .await
            .map_err(|e| transport_err(e.without_url()))?;
        let parsed: Response = serde_json::from_slice(&bytes)
            .map_err(|_| err(ErrorClass::Content, None, "invalid response"))?;
        match parsed.text {
            None => Err(err(ErrorClass::Content, None, "invalid response")),
            Some(t) if t.trim().is_empty() => {
                Err(err(ErrorClass::Content, None, "empty transcript"))
            }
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
    }
}
