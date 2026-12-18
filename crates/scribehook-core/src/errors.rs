//! Error classification: the single table mapping HTTP and transport failures
//! to an [`ErrorClass`].

use serde::{Deserialize, Serialize};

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
