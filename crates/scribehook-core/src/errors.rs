//! Error classification: the single table mapping HTTP, transport and local file
//! failures to an [`ErrorClass`].

use serde::{Deserialize, Serialize};
use std::io;

/// How a failure should be handled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorClass {
    /// Transient; retry on the backoff schedule.
    Retryable,
    /// The user must fix settings (key, URL, ...).
    Config,
    /// The payload itself is rejected; retrying will not help.
    Content,
}

/// Pipeline stage in which a failure happened.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    Transcription,
    Delivery,
}

/// A classified failure of one pipeline stage (persisted in job.json).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StageError {
    pub stage: Stage,
    pub class: ErrorClass,
    pub http_status: Option<u16>,
    /// Short description. Never secrets, URLs with credentials, or transcript text.
    pub detail: String,
}

impl StageError {
    pub fn new(
        stage: Stage,
        class: ErrorClass,
        http_status: Option<u16>,
        detail: impl Into<String>,
    ) -> Self {
        Self {
            stage,
            class,
            http_status,
            detail: detail.into(),
        }
    }

    /// A configuration problem the user must fix; `detail` is fixed text without secrets.
    pub fn config(stage: Stage, detail: impl Into<String>) -> Self {
        Self::new(stage, ErrorClass::Config, None, detail)
    }

    /// A transient failure with no HTTP status (`detail` is fixed text).
    pub fn retryable(stage: Stage, detail: impl Into<String>) -> Self {
        Self::new(stage, ErrorClass::Retryable, None, detail)
    }

    /// Non-success HTTP status of `service`, classified by [`classify_http`]. The detail
    /// is fixed text; the response body is never included.
    pub fn http(stage: Stage, status: u16, service: &str) -> Self {
        Self::new(
            stage,
            classify_http(status),
            Some(status),
            format!("HTTP {status} from {service}"),
        )
    }
}

/// THE HTTP status table. Callers pass only non-success statuses; 1xx, 2xx and
/// codes >= 600 are not expected and map to `Content`.
pub fn classify_http(status: u16) -> ErrorClass {
    match status {
        401 | 403 | 404 => ErrorClass::Config,
        408 | 429 | 500..=599 => ErrorClass::Retryable,
        400..=499 => ErrorClass::Content,
        // Redirects: the configured URL needs fixing by the user.
        300..=399 => ErrorClass::Config,
        _ => ErrorClass::Content,
    }
}

/// Classify a transport-level failure. Status errors reuse [`classify_http`].
pub fn classify_transport(e: &reqwest::Error) -> ErrorClass {
    if let Some(status) = e.status() {
        return classify_http(status.as_u16());
    }
    if e.is_builder() || e.is_redirect() {
        return ErrorClass::Config;
    }
    // timeout / connect / request / body / decode / anything else: retry;
    // retries are bounded by the 24 h give-up.
    ErrorClass::Retryable
}

/// THE local-file table: reading a job's audio failed with `kind`. A missing or malformed
/// file will not get better (`Content`); anything else (locked, denied, ...) may.
pub fn classify_io(kind: io::ErrorKind) -> ErrorClass {
    match kind {
        io::ErrorKind::NotFound | io::ErrorKind::InvalidData => ErrorClass::Content,
        _ => ErrorClass::Retryable,
    }
}

/// A crashed recording whose WAV exists but cannot be repaired at startup, whatever the
/// I/O kind. Terminal: the job never entered the queue, so nothing would retry it.
pub const UNREPAIRABLE_RECORDING: ErrorClass = ErrorClass::Content;

/// Short fixed label for a transport failure. Never the URL or the Display text
/// (reqwest errors embed the URL).
pub fn transport_kind(e: &reqwest::Error) -> &'static str {
    if e.is_timeout() {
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
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stage_error_http_classifies_and_hides_body() {
        let e = StageError::http(Stage::Transcription, 401, "ElevenLabs");
        assert_eq!(e.class, ErrorClass::Config);
        assert_eq!(e.http_status, Some(401));
        assert_eq!(e.stage, Stage::Transcription);
        assert_eq!(e.detail, "HTTP 401 from ElevenLabs");
    }

    #[test]
    fn stage_error_new_sets_fields() {
        let e = StageError::new(Stage::Delivery, ErrorClass::Content, None, "x");
        assert_eq!(
            (e.stage, e.class, e.http_status, e.detail.as_str()),
            (Stage::Delivery, ErrorClass::Content, None, "x")
        );
    }

    #[tokio::test]
    async fn transport_kind_is_label_without_url() {
        let e = reqwest::Client::new()
            .get("http://127.0.0.1:1/secret-path")
            .send()
            .await
            .unwrap_err();
        let k = transport_kind(&e);
        assert_eq!(k, "connect");
        let b = reqwest::Client::new()
            .get("not a url")
            .send()
            .await
            .unwrap_err();
        assert_eq!(transport_kind(&b), "builder");
    }
}
